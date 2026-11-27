//! Selection manipulation by regex and by line, and the text transforms
//! that act on selections (join, case, trim, replace). Pure functions
//! over a rope and a selection, like `edit.rs`.

use regex::Regex;
use ropey::Rope;

use crate::core::changeset::ChangeSet;
use crate::core::edit::{Edit, build};
use crate::core::selection::{Range, Selection};
use crate::core::text::{first_non_ws, last_line, line_end, line_start};

fn regex(pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|e| crate::config::one_line(&e.to_string()))
}

/// The non-empty matches of `re` inside `r`, as absolute char ranges.
fn matches(text: &Rope, r: Range, re: &Regex) -> Vec<(usize, usize)> {
    let from = r.from();
    let s = text.slice(from..r.to()).to_string();
    let (mut byte, mut ch) = (0, from);
    let mut at = |b: usize| {
        ch += s[byte..b].chars().count();
        byte = b;
        ch
    };
    re.find_iter(&s)
        .filter(|m| !m.is_empty())
        .map(|m| (at(m.start()), at(m.end())))
        .collect()
}

/// Keeps a range's direction for its new bounds.
fn like(r: Range, a: usize, b: usize) -> Range {
    if r.head < r.anchor {
        Range::new(b, a)
    } else {
        Range::new(a, b)
    }
}

/// `s`: every match inside each selection. The primary is the first match
/// inside the old primary.
pub fn select_matches(text: &Rope, sel: &Selection, pattern: &str) -> Result<Selection, String> {
    let re = regex(pattern)?;
    let mut out = Vec::new();
    let mut primary = None;
    for (i, &r) in sel.ranges().iter().enumerate() {
        for (a, b) in matches(text, r, &re) {
            if i == sel.primary_index() && primary.is_none() {
                primary = Some(out.len());
            }
            out.push(Range::new(a, b));
        }
    }
    if out.is_empty() {
        return Err("no matches".to_string());
    }
    Ok(Selection::new(out, primary.unwrap_or(0)))
}

/// `S`: the non-empty pieces of each selection between the matches.
pub fn split_on_matches(text: &Rope, sel: &Selection, pattern: &str) -> Result<Selection, String> {
    let re = regex(pattern)?;
    let mut out = Vec::new();
    let mut primary = None;
    for (i, &r) in sel.ranges().iter().enumerate() {
        let mut pos = r.from();
        let mut pieces: Vec<(usize, usize)> = Vec::new();
        for (a, b) in matches(text, r, &re) {
            pieces.push((pos, a));
            pos = b;
        }
        pieces.push((pos, r.to()));
        for (a, b) in pieces.into_iter().filter(|(a, b)| b > a) {
            if i == sel.primary_index() && primary.is_none() {
                primary = Some(out.len());
            }
            out.push(Range::new(a, b));
        }
    }
    if out.is_empty() {
        return Err("no selections left".to_string());
    }
    Ok(Selection::new(out, primary.unwrap_or(0)))
}

/// `K` (`keep`) / `alt-K`: the selections whose text matches / doesn't.
pub fn keep_matching(
    text: &Rope,
    sel: &Selection,
    pattern: &str,
    keep: bool,
) -> Result<Selection, String> {
    let re = regex(pattern)?;
    let mut out = Vec::new();
    let mut primary = 0;
    for (i, &r) in sel.ranges().iter().enumerate() {
        let hit = re.is_match(&text.slice(r.from()..r.to()).to_string());
        if hit == keep {
            if i == sel.primary_index() {
                primary = out.len();
            }
            out.push(r);
        }
    }
    if out.is_empty() {
        return Err("no selections left".to_string());
    }
    Ok(Selection::new(out, primary))
}

/// `alt-s`: each selection split at its line breaks, each piece without
/// its line break; an empty line becomes a point on its line break.
pub fn split_lines(text: &Rope, sel: &Selection) -> Selection {
    let len = text.len_chars();
    let mut out = Vec::new();
    let mut primary = 0;
    for (i, &r) in sel.ranges().iter().enumerate() {
        let (from, to) = (r.from(), r.to().max(r.from() + 1).min(len.max(1)));
        let first = text.char_to_line(from.min(len));
        let last = text.char_to_line(to.saturating_sub(1).min(len));
        if i == sel.primary_index() {
            primary = out.len();
        }
        for line in first..=last {
            let a = from.max(line_start(text, line));
            let b = to.min(line_end(text, line));
            out.push(if b > a {
                Range::new(a, b)
            } else {
                Range::point(a.min(len), len)
            });
        }
    }
    Selection::new(out, primary)
}

/// `J`: the lines each selection covers (at least two) joined. A line
/// break and the next line's leading whitespace become one space, or
/// nothing before an empty line or a closing `)`/`]`/`}`.
pub fn join_lines(text: &Rope, sel: &Selection) -> (ChangeSet, Selection) {
    let len = text.len_chars();
    let mut lines: Vec<usize> = Vec::new();
    for r in sel.ranges() {
        let first = text.char_to_line(r.from().min(len));
        let last = text.char_to_line(r.to().saturating_sub(1).max(r.from()).min(len));
        let last = last.max(first + 1).min(last_line(text));
        lines.extend(first..last);
    }
    lines.sort_unstable();
    lines.dedup();
    let edits: Vec<Edit> = lines
        .into_iter()
        .map(|line| {
            let start = line_end(text, line);
            let next = line + 1;
            let end = first_non_ws(text, next);
            let empty_next = end == line_end(text, next);
            let closer = end < len && matches!(text.char(end), ')' | ']' | '}');
            let join = if empty_next || closer { "" } else { " " };
            (start, end, join.to_string())
        })
        .collect();
    let (cs, _) = build(len, &edits);
    let after = cs.map_selection(sel);
    (cs, after)
}

/// `~`, `` ` ``, `` alt-` ``: each selection's text mapped char by char.
pub fn change_case(text: &Rope, sel: &Selection, f: fn(char) -> String) -> (ChangeSet, Selection) {
    let ranges: Vec<Range> = sel
        .ranges()
        .iter()
        .copied()
        .filter(|r| !r.is_empty())
        .collect();
    let edits: Vec<Edit> = ranges
        .iter()
        .map(|r| {
            let s: String = text.slice(r.from()..r.to()).chars().map(f).collect();
            (r.from(), r.to(), s)
        })
        .collect();
    let (cs, placed) = build(text.len_chars(), &edits);
    let out = ranges
        .iter()
        .zip(placed)
        .map(|(&r, (a, b))| like(r, a, b))
        .collect();
    (
        cs,
        Selection::new(out, sel.primary_index().min(ranges.len().saturating_sub(1))),
    )
}

pub fn switch_case(c: char) -> String {
    if c.is_uppercase() {
        c.to_lowercase().collect()
    } else {
        c.to_uppercase().collect()
    }
}

pub fn lower(c: char) -> String {
    c.to_lowercase().collect()
}

pub fn upper(c: char) -> String {
    c.to_uppercase().collect()
}

/// `_`: each selection without leading and trailing whitespace; an
/// all-whitespace one becomes a point at its start.
pub fn trim(text: &Rope, sel: &Selection) -> Selection {
    let len = text.len_chars();
    sel.clone().transform(|r| {
        let (mut a, mut b) = (r.from(), r.to());
        while a < b && text.char(a).is_whitespace() {
            a += 1;
        }
        while b > a && text.char(b - 1).is_whitespace() {
            b -= 1;
        }
        if a == b {
            Range::point(r.from().min(len), len)
        } else {
            like(r, a, b)
        }
    })
}

/// `R`: each selection's text replaced by `values[i]` (the last value for
/// any selection past the end); the selections cover the new text.
pub fn replace_with(text: &Rope, sel: &Selection, values: &[String]) -> (ChangeSet, Selection) {
    let last = values.len().saturating_sub(1);
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .enumerate()
        .map(|(i, r)| (r.from(), r.to(), values[i.min(last)].clone()))
        .collect();
    let (cs, placed) = build(text.len_chars(), &edits);
    let len = cs.len_after();
    let out = sel
        .ranges()
        .iter()
        .zip(placed)
        .map(|(&r, (a, b))| {
            if b > a {
                like(r, a, b)
            } else {
                Range::point(a, len)
            }
        })
        .collect();
    (cs, Selection::new(out, sel.primary_index()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sel(rs: &[(usize, usize)], primary: usize) -> Selection {
        Selection::new(rs.iter().map(|&(a, h)| Range::new(a, h)).collect(), primary)
    }

    fn texts(t: &Rope, s: &Selection) -> Vec<String> {
        s.ranges()
            .iter()
            .map(|r| t.slice(r.from()..r.to()).to_string())
            .collect()
    }

    fn applied(t: &Rope, cs: &ChangeSet) -> String {
        let mut t = t.clone();
        cs.apply(&mut t);
        t.to_string()
    }

    #[test]
    fn select_matches_inside_selections() {
        let t = Rope::from("é foo bar\nbaz foo");
        let s = select_matches(&t, &sel(&[(0, 9), (10, 17)], 1), r"\w+").unwrap();
        assert_eq!(texts(&t, &s), ["é", "foo", "bar", "baz", "foo"]);
        assert_eq!(s.primary_index(), 3);
        assert_eq!(
            select_matches(&t, &sel(&[(0, 3)], 0), "z").unwrap_err(),
            "no matches"
        );
        assert!(select_matches(&t, &sel(&[(0, 3)], 0), "(").is_err());
    }

    #[test]
    fn split_drops_separators_and_empty_pieces() {
        let t = Rope::from("a, b,,c");
        let s = split_on_matches(&t, &sel(&[(0, 7)], 0), r",\s*").unwrap();
        assert_eq!(texts(&t, &s), ["a", "b", "c"]);
    }

    #[test]
    fn keep_and_remove() {
        let t = Rope::from("ab cd ae");
        let s = sel(&[(0, 2), (3, 5), (6, 8)], 2);
        let kept = keep_matching(&t, &s, "a", true).unwrap();
        assert_eq!(texts(&t, &kept), ["ab", "ae"]);
        assert_eq!(kept.primary_index(), 1);
        let rest = keep_matching(&t, &s, "a", false).unwrap();
        assert_eq!(texts(&t, &rest), ["cd"]);
        assert!(keep_matching(&t, &s, ".", false).is_err());
    }

    #[test]
    fn split_lines_skips_line_breaks() {
        let t = Rope::from("ab\r\n\r\ncd\n");
        let s = split_lines(&t, &sel(&[(1, 8)], 0));
        assert_eq!(texts(&t, &s), ["b", "\r", "cd"]);
    }

    #[test]
    fn join_lines_trims_and_spaces() {
        let t = Rope::from("f(\n    a,\n    b\n)\nnext\n");
        let (cs, _) = join_lines(&t, &sel(&[(0, 17)], 0));
        assert_eq!(applied(&t, &cs), "f( a, b)\nnext\n");
        // A single cursor joins its line with the next.
        let t = Rope::from("one\n  two\nthree");
        let (cs, after) = join_lines(&t, &sel(&[(1, 2)], 0));
        assert_eq!(applied(&t, &cs), "one two\nthree");
        assert_eq!(after.primary(), Range::new(1, 2));
        // The last line has nothing to join.
        let (cs, _) = join_lines(&t, &sel(&[(11, 12)], 0));
        assert!(cs.is_identity());
    }

    #[test]
    fn case_changes_keep_selections_on_the_text() {
        let t = Rope::from("aBc straße");
        let s = sel(&[(0, 3), (4, 10)], 0);
        let (cs, after) = change_case(&t, &s, switch_case);
        assert_eq!(applied(&t, &cs), "AbC STRASSE");
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(texts(&n, &after), ["AbC", "STRASSE"]);
        let (cs, _) = change_case(&t, &s, lower);
        assert_eq!(applied(&t, &cs), "abc straße");
    }

    #[test]
    fn trim_and_replace() {
        let t = Rope::from("  ab \n   \nx");
        let s = trim(&t, &sel(&[(0, 6), (6, 9)], 0));
        assert_eq!(texts(&t, &s), ["ab", " "]);
        let t = Rope::from("one two three");
        let s = sel(&[(0, 3), (4, 7), (8, 13)], 0);
        let (cs, after) = replace_with(&t, &s, &["1".into(), "2".into()]);
        assert_eq!(applied(&t, &cs), "1 2 2");
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(texts(&n, &after), ["1", "2", "2"]);
    }
}
