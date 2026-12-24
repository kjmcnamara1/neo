//! Selection manipulation by regex and by line, and the text transforms
//! that act on selections (join, case, trim, replace). Pure functions
//! over a rope and a selection, like `edit.rs`.

use std::collections::HashMap;

use regex::Regex;
use ropey::Rope;

use crate::core::changeset::ChangeSet;
use crate::core::edit::{Edit, build};
use crate::core::selection::{Range, Selection};
use crate::core::text::{first_non_ws, last_line, line_end, line_start};
use crate::core::visual::char_col;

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
    place(text, sel, &edits)
}

/// Applies `edits[i]` for each selection `i` as one change; each selection
/// then covers its inserted text (a point when it is empty), keeping its
/// direction.
pub(crate) fn place(text: &Rope, sel: &Selection, edits: &[Edit]) -> (ChangeSet, Selection) {
    let (cs, placed) = build(text.len_chars(), edits);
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

/// `&`: lines up the cursors of each column of selections (the nth selection
/// on each line) by inserting the fewest spaces before each selection. Cursors
/// on the left left-align the selected text; cursors on the right right-align it.
pub fn align_selections(text: &Rope, sel: &Selection, tab_width: usize) -> (ChangeSet, Selection) {
    let ranges = sel.ranges();
    if ranges.len() <= 1 {
        let (cs, _) = build(text.len_chars(), &[]);
        return (cs, sel.clone());
    }

    let mut columns: Vec<Vec<usize>> = Vec::new();
    let mut prev_line = usize::MAX;
    let mut col_idx = 0;
    for (idx, r) in ranges.iter().enumerate() {
        let line = text.char_to_line(r.from().min(text.len_chars()));
        if line == prev_line {
            col_idx += 1;
        } else {
            col_idx = 0;
            prev_line = line;
        }
        if columns.len() <= col_idx {
            columns.push(Vec::new());
        }
        columns[col_idx].push(idx);
    }

    struct LineState {
        text: String,
        added: usize,
    }

    let mut line_states: HashMap<usize, LineState> = HashMap::new();
    let mut insertions: Vec<(usize, usize)> = Vec::new();
    let tab_width = tab_width.max(1);

    for col in columns {
        if col.len() <= 1 {
            continue;
        }
        let mut positions = Vec::with_capacity(col.len());
        let mut max_visual_col = 0;
        for &idx in &col {
            let from = ranges[idx].from().min(text.len_chars());
            let line = text.char_to_line(from);
            let line_start_char = text.line_to_char(line);
            let state = line_states.entry(line).or_insert_with(|| LineState {
                text: text.line(line).to_string(),
                added: 0,
            });
            let line_char = (from - line_start_char) + state.added;
            // A cursor on another line (multi-line selection) can't move; measure `from` then.
            let cursor = ranges[idx].cursor().min(text.len_chars());
            let at = if text.char_to_line(cursor) == line {
                cursor
            } else {
                from
            };
            let visual_col = char_col(&state.text, (at - line_start_char) + state.added, tab_width);
            max_visual_col = max_visual_col.max(visual_col);
            positions.push((from, line, line_char, visual_col));
        }

        for (from, line, line_char, visual_col) in positions {
            let pad = max_visual_col - visual_col;
            if pad == 0 {
                continue;
            }
            let state = line_states.get_mut(&line).expect("line seeded");
            let byte_idx = state
                .text
                .char_indices()
                .nth(line_char)
                .map_or(state.text.len(), |(b, _)| b);
            let spaces = " ".repeat(pad);
            state.text.insert_str(byte_idx, &spaces);
            state.added += pad;
            insertions.push((from, pad));
        }
    }

    if insertions.is_empty() {
        let (cs, _) = build(text.len_chars(), &[]);
        return (cs, sel.clone());
    }

    insertions.sort_by_key(|&(pos, _)| pos);
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(insertions.len());
    for (pos, pad) in insertions {
        if let Some(last) = merged.last_mut()
            && last.0 == pos
        {
            last.1 += pad;
        } else {
            merged.push((pos, pad));
        }
    }

    let edits: Vec<Edit> = merged
        .iter()
        .map(|&(pos, pad)| (pos, pos, " ".repeat(pad)))
        .collect();
    let (cs, _) = build(text.len_chars(), &edits);

    let shift_after = |p: usize| -> usize {
        let mut delta = 0;
        for &(pos, pad) in &merged {
            if pos <= p {
                delta += pad;
            } else {
                break;
            }
        }
        p + delta
    };
    let shift_before = |p: usize| -> usize {
        let mut delta = 0;
        for &(pos, pad) in &merged {
            if pos < p {
                delta += pad;
            } else {
                break;
            }
        }
        p + delta
    };
    let out: Vec<Range> = ranges
        .iter()
        .map(|r| {
            if r.anchor == r.head {
                let p = shift_after(r.anchor);
                Range::new(p, p)
            } else {
                let a = shift_after(r.from());
                let b = shift_before(r.to());
                if r.anchor <= r.head {
                    Range::new(a, b)
                } else {
                    Range::new(b, a)
                }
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

    #[test]
    fn align_selections_columns_tabs_wide_and_direction() {
        // Basic single-column alignment across lines + selection preservation.
        let t = Rope::from("a = 1\nfoobar = 2\n");
        let s = sel(&[(2, 3), (13, 14)], 1);
        let (cs, after) = align_selections(&t, &s, 4);
        assert_eq!(applied(&t, &cs), "a      = 1\nfoobar = 2\n");
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(texts(&n, &after), ["=", "="]);
        assert_eq!(after.primary_index(), 1);

        // Multiple columns per line with a tab between column 0 and column 1:
        // padding column 0 on line 1 shifts `=` on line 1 across the tab stop cleanly.
        let t = Rope::from("  a\t= 1\nb\t= 2\n");
        // col 0: 'a' at 2..3 (vis 2) and 'b' at 8..9 (vis 0) -> 'b' padded with 2 spaces -> "  b\t= 2\n"
        // col 1: '=' at 4..5 (after "  a\t", vis 4) and '=' at 10..11 (after "  b\t", vis 4) -> already aligned!
        let s = sel(&[(2, 3), (4, 5), (8, 9), (10, 11)], 0);
        let (cs, after) = align_selections(&t, &s, 4);
        assert_eq!(applied(&t, &cs), "  a\t= 1\n  b\t= 2\n");
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(texts(&n, &after), ["a", "=", "b", "="]);

        // Cursor on the right of "bb" (col 1) lines up with 'a' (col 2): one space.
        // Column 1 then sits after a tab on both lines (col 4) and needs nothing.
        let t = Rope::from("  a\t= 1\nbb\t= 2\n");
        let s = sel(&[(2, 3), (4, 5), (8, 10), (11, 12)], 0);
        let (cs, after) = align_selections(&t, &s, 4);
        assert_eq!(applied(&t, &cs), "  a\t= 1\n bb\t= 2\n");
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(texts(&n, &after), ["a", "=", "bb", "="]);

        // Wide CJK chars (width 2) + backward selection preserved.
        let t = Rope::from("界a\nbb\n");
        // 'a' at char 1 (vis col 2), second 'b' backward (5, 4) -> from()=4 (vis col 1)
        let s = sel(&[(1, 2), (5, 4)], 0);
        let (cs, after) = align_selections(&t, &s, 4);
        assert_eq!(applied(&t, &cs), "界a\nb b\n");
        assert_eq!(after.ranges()[1], Range::new(6, 5));

        // Adjacent selections on the same line: inserting spaces before column 1
        // must not expand column 0's exclusive end into the newly inserted spaces.
        let t = Rope::from("foo=1\nlongbar=2\n");
        let s = sel(&[(0, 3), (3, 4), (6, 13), (13, 14)], 0);
        let (cs, after) = align_selections(&t, &s, 4);
        assert_eq!(applied(&t, &cs), "    foo=1\nlongbar=2\n");
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(texts(&n, &after), ["foo", "=", "longbar", "="]);
        assert_eq!(after.ranges()[0], Range::new(4, 7));

        // Cursors on the left left-align the words; on the right, right-align them.
        let t = Rope::from("x ab\ny abcd\n");
        let fwd = sel(&[(2, 4), (7, 11)], 0);
        assert_eq!(
            applied(&t, &align_selections(&t, &fwd, 4).0),
            "x   ab\ny abcd\n"
        );
        let back = sel(&[(4, 2), (11, 7)], 0);
        assert!(align_selections(&t, &back, 4).0.is_identity());
        let t = Rope::from("x ab\nyy abcd\n");
        let back = sel(&[(4, 2), (12, 8)], 0);
        assert_eq!(
            applied(&t, &align_selections(&t, &back, 4).0),
            "x  ab\nyy abcd\n"
        );

        // Single selection or already aligned returns identity.
        let (cs, after) = align_selections(&t, &sel(&[(1, 2)], 0), 4);
        assert!(cs.is_identity());
        assert_eq!(after, sel(&[(1, 2)], 0));
    }
}
