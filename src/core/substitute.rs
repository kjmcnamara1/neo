//! `:[%]s/pat/repl/[flags]`: parsing the command and computing its
//! changes. Pure: a rope and line ranges in, char-indexed changes out.

use std::ops::Range as Span;

use regex::Regex;
use ropey::Rope;
use serde::{Deserialize, Serialize};

use crate::core::ids::{BufferId, PaneId};
use crate::core::selection::Selection;
use crate::core::text;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subst {
    /// `%`: the whole buffer, else the lines the selections touch.
    pub whole: bool,
    /// Empty: register `/`.
    pub pattern: String,
    pub repl: String,
    /// `g`: every match on a line, else the first.
    pub global: bool,
    /// `i` (true) / `I` (false) override `ignorecase`/`smartcase`.
    pub insensitive: Option<bool>,
}

/// `None` when `line` is not a substitution, else the parsed command.
pub fn parse(line: &str) -> Option<Result<Subst, String>> {
    let line = line.trim_start();
    let (whole, rest) = match line.strip_prefix('%') {
        Some(r) => (true, r),
        None => (false, line),
    };
    let rest = rest
        .strip_prefix("substitute")
        .or_else(|| rest.strip_prefix('s'))?;
    let delim = rest.chars().next()?;
    if delim.is_alphanumeric() || delim.is_whitespace() || delim == '\\' || delim == '"' {
        return None;
    }
    let mut fields = split(&rest[delim.len_utf8()..], delim).into_iter();
    let pattern = fields.next().unwrap_or_default();
    let repl = fields.next().unwrap_or_default();
    let flags = fields.next().unwrap_or_default();
    let mut s = Subst {
        whole,
        pattern,
        repl,
        global: false,
        insensitive: None,
    };
    for c in flags.trim_end().chars() {
        match c {
            'g' => s.global = true,
            'i' => s.insensitive = Some(true),
            'I' => s.insensitive = Some(false),
            _ => return Some(Err(format!("unknown flag: {c}"))),
        }
    }
    Some(Ok(s))
}

/// Up to three fields split at unescaped `delim`; `\<delim>` becomes
/// `delim`, other escapes stay for the regex and `expand`.
fn split(s: &str, delim: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == delim && out.len() < 3 {
            out.push(String::new());
            continue;
        }
        let cur = out.last_mut().expect("one field");
        if c == '\\' {
            match chars.next() {
                Some(n) if n == delim => cur.push(n),
                Some(n) => {
                    cur.push('\\');
                    cur.push(n);
                }
                None => cur.push('\\'),
            }
        } else {
            cur.push(c);
        }
    }
    out
}

/// The replacement for one match: `&`/`\0` the match, `\1`..`\9` groups,
/// `\n` a line break (`eol`), `\t` a tab, `\<c>` a literal `c`.
pub fn expand(repl: &str, caps: &regex::Captures, eol: &str) -> String {
    let mut out = String::new();
    let mut chars = repl.chars();
    while let Some(c) = chars.next() {
        match c {
            '&' => out.push_str(&caps[0]),
            '\\' => match chars.next() {
                Some(d @ '0'..='9') => {
                    let i = d as usize - '0' as usize;
                    out.push_str(caps.get(i).map_or("", |m| m.as_str()));
                }
                Some('n') => out.push_str(eol),
                Some('t') => out.push('\t'),
                Some(n) => out.push(n),
                None => out.push('\\'),
            },
            c => out.push(c),
        }
    }
    out
}

/// The lines the selections touch, as merged `[first, last)` row ranges.
pub fn selection_rows(t: &Rope, sel: &Selection) -> Vec<Span<usize>> {
    let mut rows: Vec<Span<usize>> = sel
        .ranges()
        .iter()
        .map(|r| {
            let first = t.char_to_line(r.from());
            let last = t.char_to_line(r.to().saturating_sub(1).max(r.from()));
            first..last + 1
        })
        .collect();
    rows.sort_by_key(|r| r.start);
    let mut out: Vec<Span<usize>> = Vec::new();
    for r in rows {
        match out.last_mut() {
            Some(l) if r.start <= l.end => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

/// One replaced match: chars `from..to` of the text become `text`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub row: usize,
    pub from: usize,
    pub to: usize,
    pub text: String,
}

/// Every replacement over `rows`, in order. Matches stay within a line
/// (its break excluded); an empty match replaces too (`s/^/# /`).
pub fn changes(t: &Rope, rows: &[Span<usize>], s: &Subst, re: &Regex, eol: &str) -> Vec<Change> {
    let mut out = Vec::new();
    // The empty row after a final line break is not a line: never edit it.
    let end = text::last_line(t) + 1;
    for row in rows.iter().flat_map(|r| r.start..r.end.min(end)) {
        let start = text::line_start(t, row);
        let line = t.slice(start..text::line_end(t, row));
        let hay = line.to_string();
        for caps in re.captures_iter(&hay) {
            let m = caps.get(0).expect("group 0");
            out.push(Change {
                row,
                from: start + line.byte_to_char(m.start()),
                to: start + line.byte_to_char(m.end()),
                text: expand(&s.repl, &caps, eol),
            });
            if !s.global {
                break;
            }
        }
    }
    out
}

/// The live `:s` preview (`inccommand=split`) for one pane: the matched
/// char ranges, painted in the pane, and the changed lines after
/// replacement, shown in a box below.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub pane: PaneId,
    pub buffer: BufferId,
    pub matches: Vec<Span<usize>>,
    pub lines: Vec<PreviewLine>,
}

/// One display row of the preview box: `row` (0-based) on the first row
/// of a changed line, `None` on rows a replacement's line break started;
/// `replaced` holds char ranges of `text` that came from the replacement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewLine {
    pub row: Option<usize>,
    pub text: String,
    pub replaced: Vec<Span<usize>>,
}

/// The changed lines of `t` after `changes` (in order, as `changes` gives).
pub fn preview_lines(t: &Rope, changes: &[Change]) -> Vec<PreviewLine> {
    let mut out: Vec<PreviewLine> = Vec::new();
    let mut i = 0;
    while i < changes.len() {
        let row = changes[i].row;
        let (start, end) = (text::line_start(t, row), text::line_end(t, row));
        let mut cur = PreviewLine {
            row: Some(row),
            text: String::new(),
            replaced: Vec::new(),
        };
        let mut len = 0; // chars in `cur.text`
        let mut push = |cur: &mut PreviewLine, len: &mut usize, s: &str, repl: bool| {
            for c in s.chars() {
                if c == '\n' {
                    let done = std::mem::replace(
                        cur,
                        PreviewLine {
                            row: None,
                            text: String::new(),
                            replaced: Vec::new(),
                        },
                    );
                    out.push(done);
                    *len = 0;
                    continue;
                }
                cur.text.push(c);
                if repl {
                    match cur.replaced.last_mut() {
                        Some(r) if r.end == *len => r.end += 1,
                        _ => cur.replaced.push(*len..*len + 1),
                    }
                }
                *len += 1;
            }
        };
        let mut at = start;
        while i < changes.len() && changes[i].row == row {
            let c = &changes[i];
            push(&mut cur, &mut len, &t.slice(at..c.from).to_string(), false);
            push(&mut cur, &mut len, &c.text, true);
            at = c.to;
            i += 1;
        }
        push(&mut cur, &mut len, &t.slice(at..end).to_string(), false);
        out.push(cur);
    }
    out
}

#[cfg(test)]
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;

    fn p(line: &str) -> Subst {
        parse(line).unwrap().unwrap()
    }

    #[test]
    fn parses_forms() {
        assert!(parse("sp").is_none());
        assert!(parse("set x").is_none());
        assert!(parse("s").is_none());
        let s = p("%s/a\\/b/c/gi");
        assert!(s.whole && s.global);
        assert_eq!((s.pattern.as_str(), s.repl.as_str()), ("a/b", "c"));
        assert_eq!(s.insensitive, Some(true));
        let s = p("substitute#x#y");
        assert!(!s.whole && !s.global);
        assert_eq!((s.pattern.as_str(), s.repl.as_str()), ("x", "y"));
        assert_eq!(p("s/x").repl, "");
        assert_eq!(p("s/a\\.b/c").pattern, "a\\.b");
        assert!(parse("s/a/b/z").unwrap().is_err());
    }

    #[test]
    fn preview_shows_changed_lines() {
        let t = Rope::from_str("a1a\nb\nxa\n");
        let re = Regex::new("a").unwrap();
        let cs = changes(&t, &[0..3], &p("s/a/<&>/g"), &re, "\n");
        let ls = preview_lines(&t, &cs);
        assert_eq!(ls.len(), 2);
        assert_eq!((ls[0].row, ls[0].text.as_str()), (Some(0), "<a>1<a>"));
        assert_eq!(ls[0].replaced, vec![0..3, 4..7]);
        assert_eq!((ls[1].row, ls[1].text.as_str()), (Some(2), "x<a>"));
        let re = Regex::new("1").unwrap();
        let cs = changes(&t, &[0..1], &p("s/1/\\n/"), &re, "\n");
        let ls = preview_lines(&t, &cs);
        assert_eq!(
            ls.iter()
                .map(|l| (l.row, l.text.as_str()))
                .collect::<Vec<_>>(),
            vec![(Some(0), "a"), (None, "a")]
        );
    }

    #[test]
    fn expands_replacements() {
        let re = Regex::new("(a)(b)").unwrap();
        let caps = re.captures("ab").unwrap();
        assert_eq!(
            expand("[&|\\0|\\2\\1|\\&|\\\\|\\n]", &caps, "\n"),
            "[ab|ab|ba|&|\\|\n]"
        );
    }

    #[test]
    fn changes_first_or_every_match_per_line() {
        let t = Rope::from("aa\nba\nc");
        let re = Regex::new("a").unwrap();
        let mut s = p("s/a/x/");
        let n = |s: &Subst| changes(&t, &[0..3], s, &re, "\n").len();
        assert_eq!(n(&s), 2);
        s.global = true;
        assert_eq!(n(&s), 3);
        let c = changes(&t, &[1..2], &s, &re, "\n");
        assert_eq!((c[0].row, c[0].from, c[0].to), (1, 4, 5));
        // Empty matches replace too.
        let re = Regex::new("^").unwrap();
        assert_eq!(changes(&t, &[0..3], &p("s/^/#/"), &re, "\n").len(), 3);
    }

    #[test]
    fn changes_skip_the_row_after_a_final_newline() {
        use crate::core::selection::Range;
        let apply = |src: &str, cmd: &str, pat: &str| {
            let mut t = Rope::from(src);
            let re = Regex::new(pat).unwrap();
            let rows = [0..t.len_lines()];
            for c in changes(&t, &rows, &p(cmd), &re, "\n").iter().rev() {
                t.remove(c.from..c.to);
                t.insert(c.from, &c.text);
            }
            t.to_string()
        };
        assert_eq!(apply("a\nb\n", "s/^/# /", "^"), "# a\n# b\n");
        assert_eq!(apply("a\nb\n", "s/$/;/", "$"), "a;\nb;\n");
        assert_eq!(apply("a\nb", "s/^/# /", "^"), "# a\n# b");
        assert_eq!(apply("", "s/^/# /", "^"), "# ");
        // A cursor on the phantom last line touches nothing.
        let t = Rope::from("a\nb\n");
        let rows = selection_rows(&t, &Selection::new(vec![Range::new(4, 4)], 0));
        let re = Regex::new("^").unwrap();
        assert!(changes(&t, &rows, &p("s/^/#/"), &re, "\n").is_empty());
    }

    #[test]
    fn selection_rows_merge() {
        use crate::core::selection::Range;
        let t = Rope::from("a\nb\nc\nd\n");
        let sel = Selection::new(
            vec![Range::new(0, 3), Range::new(2, 3), Range::new(6, 7)],
            0,
        );
        assert_eq!(selection_rows(&t, &sel), [0..2, 3..4]);
    }
}
