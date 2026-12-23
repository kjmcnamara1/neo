use ropey::Rope;

use crate::core::buffer::LineEnding;
use crate::core::changeset::{Assoc, ChangeSet};
use crate::core::selection::{Range, Selection};
use crate::core::text::{CharClass, char_class, first_non_ws, last_line, line_end, line_start};
use crate::core::visual::char_col;

/// One replacement of `from..to` by `ins`.
pub(crate) type Edit = (usize, usize, String);

/// Build a changeset from edits in any order. Overlapping edits (and
/// identical insertions) are merged. Returns the changeset and, for each
/// input edit, its `(start, end)` of inserted text in post-edit coordinates.
pub(crate) fn build(len: usize, edits: &[Edit]) -> (ChangeSet, Vec<(usize, usize)>) {
    let mut order: Vec<usize> = (0..edits.len()).collect();
    order.sort_by_key(|&i| (edits[i].0, edits[i].1));
    let mut merged: Vec<Edit> = Vec::new();
    let mut group = vec![0; edits.len()];
    for i in order {
        let e = &edits[i];
        match merged.last_mut() {
            Some(cur) if e.0 < cur.1 || (*e == *cur && e.0 == e.1) => {
                cur.1 = cur.1.max(e.1);
            }
            _ => merged.push(e.clone()),
        }
        group[i] = merged.len() - 1;
    }
    let mut placed = Vec::with_capacity(merged.len());
    let mut delta = 0isize;
    for (from, to, ins) in &merged {
        let start = (*from as isize + delta) as usize;
        let n = ins.chars().count();
        placed.push((start, start + n));
        delta += n as isize - (to - from) as isize;
    }
    let cs = ChangeSet::from_changes(
        len,
        merged.into_iter().map(|(f, t, s)| {
            let s = if s.is_empty() { None } else { Some(s) };
            (f, t, s)
        }),
    );
    (cs, group.into_iter().map(|g| placed[g]).collect())
}

fn selection_from(ranges: Vec<Range>, sel: &Selection) -> Selection {
    Selection::new(ranges, sel.primary_index())
}

pub fn insert_text(text: &Rope, sel: &Selection, s: &str) -> (ChangeSet, Selection) {
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .map(|r| (r.head, r.head, s.to_string()))
        .collect();
    let (cs, placed) = build(text.len_chars(), &edits);
    let ranges = placed.iter().map(|&(_, e)| Range::new(e, e)).collect();
    (cs, selection_from(ranges, sel))
}

/// Inserts spaces up to the next `indent_width` tab stop when `expandtab`
/// is on, else a literal `\t`.
pub fn insert_tab(
    text: &Rope,
    sel: &Selection,
    tab_width: usize,
    indent_width: usize,
    expandtab: bool,
) -> (ChangeSet, Selection) {
    if !expandtab {
        return insert_text(text, sel, "\t");
    }
    let step = indent_width.max(1);
    let tw = tab_width.max(1);
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .map(|r| {
            let line = text.char_to_line(r.head);
            let ls = line_start(text, line);
            let le = line_end(text, line);
            let line_str = text.slice(ls..le).to_string();
            let col = char_col(&line_str, r.head - ls, tw);
            let n = step - (col % step);
            (r.head, r.head, " ".repeat(n))
        })
        .collect();
    let (cs, placed) = build(text.len_chars(), &edits);
    let ranges = placed.iter().map(|&(_, e)| Range::new(e, e)).collect();
    (cs, selection_from(ranges, sel))
}

/// Leading blanks of `line`, limited to chars before `limit`.
fn indent_of(text: &Rope, line: usize, limit: usize) -> String {
    let end = line_end(text, line).min(limit);
    (line_start(text, line)..end)
        .map(|i| text.char(i))
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect()
}

/// Enter. With `pair_indent` (autopairs), Enter between brackets (`{|}`)
/// opens an empty line indented one more level, the closer on its own line.
pub fn insert_newline(
    text: &Rope,
    sel: &Selection,
    le: LineEnding,
    pair_indent: Option<&str>,
    indent_override: Option<&str>,
) -> (ChangeSet, Selection) {
    let mut offsets = Vec::with_capacity(sel.ranges().len());
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .map(|r| {
            let pos = r.head;
            let pair = pair_indent.filter(|_| pair_around(text, pos, true));
            // A bracket-pair split ({|}) keeps its own indent; an
            // `indents.scm` override (computed from the primary range)
            // replaces the copied indent everywhere else.
            let indent = match pair {
                Some(_) => indent_of(text, text.char_to_line(pos), pos),
                None => indent_override.map_or_else(
                    || indent_of(text, text.char_to_line(pos), pos),
                    str::to_string,
                ),
            };
            let first = format!("{}{}", le.as_str(), indent);
            match pair {
                Some(unit) => {
                    let open = format!("{first}{unit}");
                    offsets.push(Some(open.chars().count()));
                    (pos, pos, format!("{open}{first}"))
                }
                None => {
                    offsets.push(None);
                    (pos, pos, first)
                }
            }
        })
        .collect();
    let (cs, placed) = build(text.len_chars(), &edits);
    let ranges = placed
        .iter()
        .zip(offsets)
        .map(|(&(s, e), off)| {
            let at = off.map_or(e, |o| s + o);
            Range::new(at, at)
        })
        .collect();
    (cs, selection_from(ranges, sel))
}

/// Autopairs' pairs (nvim-autopairs' defaults).
const PAIRS: [(char, char); 6] = [
    ('(', ')'),
    ('[', ']'),
    ('{', '}'),
    ('"', '"'),
    ('\'', '\''),
    ('`', '`'),
];

/// Whether `pos` sits between an opener and its closer (`(|)`, `"|"`);
/// `brackets` leaves quotes out.
fn pair_around(t: &Rope, pos: usize, brackets: bool) -> bool {
    if pos == 0 || pos >= t.len_chars() {
        return false;
    }
    let (p, n) = (t.char(pos - 1), t.char(pos));
    PAIRS[..if brackets { 3 } else { 6 }].contains(&(p, n))
}

/// Typing `c` in Insert mode with autopairs, or `None` when `c` is not a
/// pair char. Per cursor: a closer (or quote) equal to the next char steps
/// over it; an opener inserts its closer too unless the next char is a word
/// char or one of `%'["`.$` (nvim-autopairs' `ignored_next_char`); a quote
/// doesn't pair after a word char or where `inert` (inside a string or
/// comment) says so.
pub fn autopair_insert(
    text: &Rope,
    sel: &Selection,
    c: char,
    inert: impl Fn(usize) -> bool,
) -> Option<(ChangeSet, Selection)> {
    let &(open, close) = PAIRS.iter().find(|&&(o, cl)| o == c || cl == c)?;
    let word = |ch: char| ch.is_alphanumeric() || ch == '_';
    let len = text.len_chars();
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .map(|r| {
            let h = r.head;
            let next = (h < len).then(|| text.char(h));
            let prev = (h > 0).then(|| text.char(h - 1));
            if c == close && next == Some(c) {
                return (h, h, String::new());
            }
            let quote = open == close;
            let pairs = c == open
                && !next.is_some_and(|n| word(n) || "%'[\".`$".contains(n))
                && !(quote && (prev.is_some_and(word) || inert(h)));
            let ins = if pairs {
                format!("{open}{close}")
            } else {
                c.to_string()
            };
            (h, h, ins)
        })
        .collect();
    let (cs, placed) = build(len, &edits);
    let ranges = placed
        .iter()
        .map(|&(s, _)| Range::new(s + 1, s + 1))
        .collect();
    Some((cs, selection_from(ranges, sel)))
}

fn delete_gaps(
    text: &Rope,
    sel: &Selection,
    span: impl Fn(&Rope, usize) -> (usize, usize),
) -> (ChangeSet, Selection) {
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .map(|r| {
            let (from, to) = span(text, r.head);
            (from, to, String::new())
        })
        .collect();
    let (cs, placed) = build(text.len_chars(), &edits);
    let ranges = placed.iter().map(|&(s, _)| Range::new(s, s)).collect();
    (cs, selection_from(ranges, sel))
}

/// The char (or CRLF) before `pos`.
fn char_before(t: &Rope, pos: usize) -> (usize, usize) {
    if pos >= 2 && t.char(pos - 2) == '\r' && t.char(pos - 1) == '\n' {
        (pos - 2, pos)
    } else {
        (pos.saturating_sub(1), pos)
    }
}

pub fn delete_backward(text: &Rope, sel: &Selection) -> (ChangeSet, Selection) {
    delete_gaps(text, sel, char_before)
}

/// Like `delete_backward`, except that inside a line's leading spaces it
/// deletes back to the previous multiple of `width` (a whole level).
pub fn delete_indent_backward(
    text: &Rope,
    sel: &Selection,
    width: usize,
) -> (ChangeSet, Selection) {
    delete_gaps(text, sel, |t, pos| indent_before(t, pos, width))
}

fn indent_before(t: &Rope, pos: usize, width: usize) -> (usize, usize) {
    let width = width.max(1);
    let start = line_start(t, t.char_to_line(pos));
    let col = pos - start;
    if col == 0 || (start..pos).any(|i| t.char(i) != ' ') {
        return char_before(t, pos);
    }
    (start + (col - 1) / width * width, pos)
}

/// Backspace with autopairs: between an empty pair (`(|)`) it deletes both
/// halves; elsewhere it is `delete_indent_backward` with `indent`, else
/// `delete_backward`.
pub fn delete_pair_backward(
    text: &Rope,
    sel: &Selection,
    indent: Option<usize>,
) -> (ChangeSet, Selection) {
    delete_gaps(text, sel, |t, pos| {
        if pair_around(t, pos, false) {
            (pos - 1, pos + 1)
        } else if let Some(w) = indent {
            indent_before(t, pos, w)
        } else {
            char_before(t, pos)
        }
    })
}

pub fn delete_forward(text: &Rope, sel: &Selection) -> (ChangeSet, Selection) {
    delete_gaps(text, sel, |t, pos| {
        let len = t.len_chars();
        if pos + 1 < len && t.char(pos) == '\r' && t.char(pos + 1) == '\n' {
            (pos, pos + 2)
        } else {
            (pos, (pos + 1).min(len))
        }
    })
}

/// Insert `ctrl-w`: back over blanks, then over one class of chars (word
/// or punctuation); at a line start, the line break.
pub fn delete_word_backward(text: &Rope, sel: &Selection) -> (ChangeSet, Selection) {
    delete_gaps(text, sel, |t, pos| {
        let line_start = line_start(t, t.char_to_line(pos));
        if pos == line_start {
            let back = if pos >= 2 && t.char(pos - 2) == '\r' && t.char(pos - 1) == '\n' {
                2
            } else {
                usize::from(pos > 0)
            };
            return (pos - back, pos);
        }
        let mut a = pos;
        while a > line_start && matches!(t.char(a - 1), ' ' | '\t') {
            a -= 1;
        }
        if a > line_start {
            let class = char_class(t.char(a - 1));
            while a > line_start && char_class(t.char(a - 1)) == class {
                a -= 1;
            }
        }
        (a, pos)
    })
}

/// Insert `ctrl-u`: back to the line's start.
pub fn delete_to_line_start(text: &Rope, sel: &Selection) -> (ChangeSet, Selection) {
    delete_gaps(text, sel, |t, pos| {
        (line_start(t, t.char_to_line(pos)), pos)
    })
}

/// Insert `ctrl-k`: to the line's end (not its line break).
pub fn delete_to_line_end(text: &Rope, sel: &Selection) -> (ChangeSet, Selection) {
    delete_gaps(text, sel, |t, pos| {
        let end = line_end(t, t.char_to_line(pos));
        (pos, end.max(pos))
    })
}

fn range_bounds(len: usize, r: Range, split: Option<usize>) -> (usize, usize) {
    match split {
        Some(cs) if cs > 0 => {
            if r.from() < cs && r.to() > cs {
                (0, len)
            } else if r.from() >= cs {
                (cs, len)
            } else {
                (0, cs)
            }
        }
        _ => (0, len),
    }
}

/// `X`: each selection grows by one step over the lines it touches: their
/// text from the first non-blank, then from the line starts, then with the
/// line ending. Whole lines stay as they are. A backward selection stays
/// backward.
pub fn extend_to_line_bounds(text: &Rope, sel: &Selection) -> Selection {
    extend_to_line_bounds_inner(text, sel, None)
}

/// `X` inside a terminal buffer split at `split`: ranges stay inside
/// `[0, split)` or `[split, len)` unless they already cross `split`.
pub fn extend_to_line_bounds_in_bounds(text: &Rope, sel: &Selection, split: usize) -> Selection {
    extend_to_line_bounds_inner(text, sel, Some(split))
}

fn extend_to_line_bounds_inner(text: &Rope, sel: &Selection, split: Option<usize>) -> Selection {
    let len = text.len_chars();
    sel.clone().transform(|r| {
        let (min, max) = range_bounds(len, r, split);
        if min == max {
            return r;
        }
        let first = text.char_to_line(r.from().clamp(min, max));
        let last = text.char_to_line(r.to().saturating_sub(1).max(r.from()).clamp(min, max));
        let start = line_start(text, first).max(min);
        let end_no_nl = line_end(text, last).min(max);
        let end_with_nl = line_start(text, last + 1).min(max);
        let non_ws = if min == 0 {
            first_non_ws(text, first).min(max)
        } else {
            let le = line_end(text, first).min(max);
            (start..le)
                .find(|&i| char_class(text.char(i)) != CharClass::Whitespace)
                .unwrap_or(le)
        };
        let stages = [
            (non_ws, end_no_nl),
            (start, end_no_nl),
            (start, end_with_nl),
        ];
        let covered = |&(a, b): &(usize, usize)| a >= b || (r.from() <= a && b <= r.to());
        let (a, b) = stages
            .into_iter()
            .find(|s| !covered(s))
            .unwrap_or(stages[2]);
        if a >= b {
            r
        } else if r.head < r.anchor {
            Range::new(b, a)
        } else {
            Range::new(a, b)
        }
    })
}

/// `alt-x`: each selection shrunk to the whole lines inside it; one that
/// holds no whole line is kept.
pub fn shrink_to_line_bounds(text: &Rope, sel: &Selection) -> Selection {
    let len = text.len_chars();
    sel.clone().transform(|r| {
        let first = text.char_to_line(r.from().min(len));
        let a = if line_start(text, first) == r.from() {
            r.from()
        } else {
            line_start(text, first + 1)
        };
        let last = text.char_to_line(r.to().min(len));
        let b = if line_start(text, last) == r.to() || r.to() == len {
            r.to()
        } else {
            line_start(text, last)
        };
        if b > a { Range::new(a, b) } else { r }
    })
}

/// `ctrl-a`/`ctrl-x`: the decimal number at or after each cursor on its
/// line, plus `delta` (saturating). Selections without a number keep
/// theirs; the others cover the new number. `None` when no selection has
/// a number.
pub fn increment(text: &Rope, sel: &Selection, delta: i64) -> Option<(ChangeSet, Selection)> {
    let len = text.len_chars();
    let mut edits: Vec<Edit> = Vec::new();
    let mut which: Vec<Option<usize>> = Vec::new();
    for r in sel.ranges() {
        let c = r.cursor().min(len);
        let line = text.char_to_line(c);
        let (ls, le) = (line_start(text, line), line_end(text, line));
        let digit = |i: usize| i < le && text.char(i).is_ascii_digit();
        // The number under the cursor, else the next one on the line.
        let mut a = c;
        while a > ls && digit(a - 1) {
            a -= 1;
        }
        if !digit(a) {
            a = (c..le).find(|&i| digit(i)).unwrap_or(le);
            if a == le {
                which.push(None);
                continue;
            }
        }
        let mut b = a;
        while digit(b) {
            b += 1;
        }
        let neg = a > ls && text.char(a - 1) == '-';
        let start = if neg { a - 1 } else { a };
        let digits: String = text.slice(a..b).chars().collect();
        // Too big for an i64: leave it alone rather than invent a value.
        let Ok(n) = digits.parse::<i64>() else {
            which.push(None);
            continue;
        };
        let n = if neg { -n } else { n };
        which.push(Some(edits.len()));
        edits.push((start, b, n.saturating_add(delta).to_string()));
    }
    if edits.is_empty() {
        return None;
    }
    let (cs, placed) = build(len, &edits);
    let ranges = sel
        .ranges()
        .iter()
        .zip(&which)
        .map(|(&r, w)| match w {
            Some(i) => Range::new(placed[*i].0, placed[*i].1),
            None => cs.map_selection(&Selection::single(r)).primary(),
        })
        .collect();
    Some((cs, Selection::new(ranges, sel.primary_index())))
}

fn delete_ranges(text: &Rope, sel: &Selection) -> (ChangeSet, Vec<(usize, usize)>) {
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .map(|r| (r.from(), r.to(), String::new()))
        .collect();
    build(text.len_chars(), &edits)
}

pub fn delete_selection(text: &Rope, sel: &Selection) -> (ChangeSet, Selection) {
    let (cs, placed) = delete_ranges(text, sel);
    let new_len = cs.len_after();
    // Deleting the last line(s) leaves a cursor past the final line break:
    // put it on the start of the new last line instead.
    let last_line = (placed.iter().any(|&(s, _)| s >= new_len) && new_len > 0)
        .then(|| {
            let mut after = text.clone();
            cs.apply(&mut after);
            let last = after.char(new_len - 1);
            (last == '\n' || last == '\r')
                .then(|| line_start(&after, after.char_to_line(new_len - 1)))
        })
        .flatten();
    let ranges = placed
        .iter()
        .map(|&(s, _)| match last_line {
            Some(start) if s >= new_len => Range::point(start, new_len),
            _ => Range::point(s, new_len),
        })
        .collect();
    (cs, selection_from(ranges, sel))
}

pub fn delete_selection_to_gaps(text: &Rope, sel: &Selection) -> (ChangeSet, Selection) {
    let (cs, placed) = delete_ranges(text, sel);
    let ranges = placed.iter().map(|&(s, _)| Range::new(s, s)).collect();
    (cs, selection_from(ranges, sel))
}

pub fn paste(
    text: &Rope,
    sel: &Selection,
    values: &[String],
    before: bool,
    count: usize,
    le: LineEnding,
) -> (ChangeSet, Selection) {
    if values.is_empty() {
        return (ChangeSet::new(text.len_chars()), sel.clone());
    }
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let raw = values[i.min(values.len() - 1)]
                .replace("\r\n", "\n")
                .replace('\n', le.as_str());
            let mut value = raw.repeat(count);
            let pos = if value.ends_with('\n') {
                if before {
                    line_start(text, text.char_to_line(r.from()))
                } else {
                    let last = if r.is_empty() { r.to() } else { r.to() - 1 };
                    let pos = line_start(text, text.char_to_line(last) + 1);
                    if pos == text.len_chars()
                        && pos > 0
                        && !matches!(text.char(pos - 1), '\n' | '\r')
                    {
                        // No line ending to land after: start a new line
                        // instead, without leaving a trailing blank line.
                        value.truncate(value.len() - le.as_str().len());
                        value.insert_str(0, le.as_str());
                    }
                    pos
                }
            } else if before {
                r.from()
            } else {
                r.to()
            };
            (pos, pos, value)
        })
        .collect();
    let (cs, placed) = build(text.len_chars(), &edits);
    let ranges = placed.iter().map(|&(s, e)| Range::new(s, e)).collect();
    (cs, selection_from(ranges, sel))
}

/// Inserts `values` at each selection's `head` (collapsing cursors to the
/// end of each inserted text, for Insert-mode clipboard paste).
pub fn insert_values(
    text: &Rope,
    sel: &Selection,
    values: &[String],
    count: usize,
    le: LineEnding,
) -> (ChangeSet, Selection) {
    if values.is_empty() {
        return (ChangeSet::new(text.len_chars()), sel.clone());
    }
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let raw = values[i.min(values.len() - 1)]
                .replace("\r\n", "\n")
                .replace('\n', le.as_str());
            (r.head, r.head, raw.repeat(count))
        })
        .collect();
    let (cs, placed) = build(text.len_chars(), &edits);
    let ranges = placed.iter().map(|&(_, e)| Range::new(e, e)).collect();
    (cs, selection_from(ranges, sel))
}

/// Replaces each selection's span with `values[i]` (clamped to the last value),
/// keeping all edits as one ChangeSet and selecting each replacement.
pub fn replace_selections(
    text: &Rope,
    sel: &Selection,
    values: &[String],
    le: LineEnding,
) -> (ChangeSet, Selection) {
    if values.is_empty() {
        return (ChangeSet::new(text.len_chars()), sel.clone());
    }
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let val = values[i.min(values.len() - 1)]
                .replace("\r\n", "\n")
                .replace('\n', le.as_str());
            (r.from(), r.to(), val)
        })
        .collect();
    let (cs, placed) = build(text.len_chars(), &edits);
    let ranges = placed.iter().map(|&(s, e)| Range::new(s, e)).collect();
    (cs, selection_from(ranges, sel))
}

pub fn replace(text: &Rope, sel: &Selection, ch: char) -> (ChangeSet, Selection) {
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .filter(|r| !r.is_empty())
        .map(|r| {
            let s: String = (r.from()..r.to())
                .map(|i| match text.char(i) {
                    c @ ('\n' | '\r') => c,
                    _ => ch,
                })
                .collect();
            (r.from(), r.to(), s)
        })
        .collect();
    let (cs, _) = build(text.len_chars(), &edits);
    (cs, sel.clone())
}

/// Distinct non-empty lines touched by any range, ascending.
fn touched_lines(text: &Rope, sel: &Selection) -> Vec<usize> {
    let mut lines = Vec::new();
    for r in sel.ranges() {
        let last = if r.is_empty() { r.from() } else { r.to() - 1 };
        for l in text.char_to_line(r.from())..=text.char_to_line(last) {
            if line_start(text, l) < line_end(text, l) {
                lines.push(l);
            }
        }
    }
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// Map a selection through a line-start edit so that text inserted at a
/// range boundary stays inside the range.
fn map_inclusive(cs: &ChangeSet, sel: &Selection) -> Selection {
    let ranges = sel
        .ranges()
        .iter()
        .map(|r| {
            let a = cs.map_pos(r.anchor, Assoc::Before);
            let h = cs.map_pos(r.head, Assoc::Before);
            Range::new(a, h)
        })
        .collect();
    selection_from(ranges, sel)
}

pub fn indent(text: &Rope, sel: &Selection, width: usize) -> (ChangeSet, Selection) {
    indent_opts(text, sel, width, width, true, false)
}

pub fn indent_opts(
    text: &Rope,
    sel: &Selection,
    width: usize,
    tab_width: usize,
    expandtab: bool,
    shiftround: bool,
) -> (ChangeSet, Selection) {
    let w = width.max(1);
    let tw = tab_width.max(1);
    let edits: Vec<Edit> = touched_lines(text, sel)
        .into_iter()
        .map(|l| {
            let s = line_start(text, l);
            let ins = if !expandtab {
                "\t".to_string()
            } else if shiftround {
                let end = line_end(text, l);
                let ws_end = (s..end)
                    .find(|&i| !matches!(text.char(i), ' ' | '\t'))
                    .unwrap_or(end);
                let mut col = 0usize;
                for i in s..ws_end {
                    col += if text.char(i) == '\t' {
                        tw - col % tw
                    } else {
                        1
                    };
                }
                " ".repeat(w - (col % w))
            } else {
                " ".repeat(w)
            };
            (s, s, ins)
        })
        .collect();
    let (cs, _) = build(text.len_chars(), &edits);
    let new_sel = map_inclusive(&cs, sel);
    (cs, new_sel)
}

pub fn unindent(text: &Rope, sel: &Selection, width: usize) -> (ChangeSet, Selection) {
    unindent_opts(text, sel, width, width, false)
}

pub fn unindent_opts(
    text: &Rope,
    sel: &Selection,
    width: usize,
    tab_width: usize,
    shiftround: bool,
) -> (ChangeSet, Selection) {
    let w = width.max(1);
    let tw = tab_width.max(1);
    let edits: Vec<Edit> = touched_lines(text, sel)
        .into_iter()
        .filter_map(|l| {
            let s = line_start(text, l);
            let end = line_end(text, l);
            if !shiftround {
                let spaces = (s..end.min(s + w))
                    .take_while(|&i| text.char(i) == ' ')
                    .count();
                let n = if spaces > 0 {
                    spaces
                } else if s < end && text.char(s) == '\t' {
                    1
                } else {
                    return None;
                };
                return Some((s, s + n, String::new()));
            }
            let ws_end = (s..end)
                .find(|&i| !matches!(text.char(i), ' ' | '\t'))
                .unwrap_or(end);
            let mut lead_col = 0usize;
            for i in s..ws_end {
                lead_col += if text.char(i) == '\t' {
                    tw - lead_col % tw
                } else {
                    1
                };
            }
            if lead_col == 0 {
                return None;
            }
            let target = ((lead_col - 1) / w) * w;
            let mut pos = s;
            let mut col = 0usize;
            while pos < ws_end {
                let step = if text.char(pos) == '\t' {
                    tw - col % tw
                } else {
                    1
                };
                if col + step > target {
                    return Some((pos, ws_end, " ".repeat(target - col)));
                }
                col += step;
                pos += 1;
                if col == target {
                    return Some((pos, ws_end, String::new()));
                }
            }
            None
        })
        .collect();
    let (cs, _) = build(text.len_chars(), &edits);
    let new_sel = cs.map_selection(sel);
    (cs, new_sel)
}

pub fn open_line(
    text: &Rope,
    sel: &Selection,
    below: bool,
    le: LineEnding,
) -> (ChangeSet, Selection) {
    let mut indent_lens = Vec::new();
    let edits: Vec<Edit> = sel
        .ranges()
        .iter()
        .map(|r| {
            // `o` opens after the selection's last line, `O` before its first.
            let at = match below {
                true if !r.is_empty() => r.to() - 1,
                true => r.to(),
                false => r.from(),
            };
            let line = text.char_to_line(at.min(text.len_chars()));
            let indent = indent_of(text, line, usize::MAX);
            indent_lens.push(indent.chars().count());
            if below {
                let p = line_end(text, line);
                (p, p, format!("{}{}", le.as_str(), indent))
            } else {
                let p = line_start(text, line);
                (p, p, format!("{}{}", indent, le.as_str()))
            }
        })
        .collect();
    let (cs, placed) = build(text.len_chars(), &edits);
    let ranges = placed
        .iter()
        .zip(&indent_lens)
        .map(|(&(s, e), &n)| {
            let p = if below { e } else { s + n };
            Range::new(p, p)
        })
        .collect();
    (cs, selection_from(ranges, sel))
}

/// `x` (Helix's `extend_line`): each selection grows to whole lines, then
/// by `count` more lines below it, or above it when it is backward.
pub fn select_line(text: &Rope, sel: &Selection, count: usize) -> Selection {
    select_line_inner(text, sel, count, None)
}

/// `x` inside a terminal buffer split at `split`: ranges stay inside
/// `[0, split)` or `[split, len)` unless they already cross `split`.
pub fn select_line_in_bounds(
    text: &Rope,
    sel: &Selection,
    count: usize,
    split: usize,
) -> Selection {
    select_line_inner(text, sel, count, Some(split))
}

fn select_line_inner(
    text: &Rope,
    sel: &Selection,
    count: usize,
    split: Option<usize>,
) -> Selection {
    let count = count.max(1);
    let len = text.len_chars();
    sel.clone().transform(|r| {
        let (min, max) = range_bounds(len, r, split);
        if split.is_some() && min == max {
            return Range::new(min, max);
        }
        let first = text.char_to_line(r.from().clamp(min, max));
        let last = text.char_to_line(r.to().saturating_sub(1).max(r.from()).clamp(min, max));
        let line_lo = |l: usize| line_start(text, l).max(min);
        let line_hi = |l: usize| line_start(text, l + 1).min(max);
        let (start, end) = (line_lo(first), line_hi(last));
        let n = if r.from() == start && r.to() == end {
            count
        } else {
            count - 1
        };
        if split.is_some() {
            let min_line = text.char_to_line(min);
            let max_line = text.char_to_line(max.saturating_sub(1).max(min));
            if r.head < r.anchor {
                Range::new(end, line_lo(first.saturating_sub(n).max(min_line)))
            } else {
                Range::new(start, line_hi((last + n).min(max_line)))
            }
        } else if r.head < r.anchor {
            Range::new(end, line_start(text, first.saturating_sub(n)))
        } else {
            Range::new(start, line_start(text, last + 1 + n))
        }
    })
}

pub fn copy_selection_below(text: &Rope, sel: &Selection) -> Selection {
    let p = sel.primary();
    let first = p.from();
    let last = if p.is_empty() { first } else { p.to() - 1 };
    let last_l = text.char_to_line(last);
    if last_l + 1 > last_line(text) {
        return sel.clone();
    }
    let shift = |pos: usize| {
        let l = text.char_to_line(pos);
        let col = pos - line_start(text, l);
        (line_start(text, l + 1) + col).min(line_end(text, l + 1))
    };
    let (nf, nl) = (shift(first), shift(last));
    // The exclusive end may land past EOF when the next line is the final,
    // unterminated line; clamp like `Range::point` does for the EOF cell.
    let end = (nl + 1).min(text.len_chars());
    let copy = match (p.is_empty(), p.head < p.anchor) {
        (true, _) => Range::new(nf, nf),
        (false, false) => Range::new(nf, end),
        (false, true) => Range::new(end, nf),
    };
    sel.clone().push(copy)
}

pub fn gaps_at(sel: &Selection, pos_of: impl Fn(Range) -> usize) -> Selection {
    sel.clone().transform(|r| {
        let p = pos_of(r);
        Range::new(p, p)
    })
}

pub fn gaps_to_points(text: &Rope, sel: &Selection) -> Selection {
    let len = text.len_chars();
    sel.clone().transform(|r| Range::point(r.head, len))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gaps(p: &[usize]) -> Selection {
        let r = p.iter().map(|&p| Range::new(p, p)).collect::<Vec<_>>();
        let n = r.len() - 1;
        Selection::new(r, n)
    }
    fn sel(p: &[(usize, usize)]) -> Selection {
        let r = p.iter().map(|&(a, h)| Range::new(a, h)).collect::<Vec<_>>();
        let n = r.len() - 1;
        Selection::new(r, n)
    }
    fn apply(t: &Rope, cs: &ChangeSet) -> String {
        let mut t = t.clone();
        cs.apply(&mut t);
        t.to_string()
    }

    #[test]
    fn insert_at_multiple_gaps() {
        let t = Rope::from("ab\ncd");
        let (cs, s) = insert_text(&t, &gaps(&[1, 4]), "X");
        assert_eq!(apply(&t, &cs), "aXb\ncXd");
        assert_eq!(s.ranges(), &[Range::new(2, 2), Range::new(6, 6)]);
    }
    #[test]
    fn newline_copies_indent() {
        let t = Rope::from("    ab");
        let (cs, s) = insert_newline(&t, &gaps(&[6]), LineEnding::Lf, None, None);
        assert_eq!(apply(&t, &cs), "    ab\n    ");
        assert_eq!(s.primary(), Range::new(11, 11));
        let (cs2, _) = insert_newline(&t, &gaps(&[2]), LineEnding::Crlf, None, None);
        assert_eq!(apply(&t, &cs2), "  \r\n    ab");
    }
    #[test]
    fn autopairs_insert_skip_and_delete() {
        // Each case: text, cursor, typed char → text, cursor.
        let typed = |t: &str, at: usize, c: char, inert: bool| {
            let t = Rope::from(t);
            let (cs, s) = autopair_insert(&t, &gaps(&[at]), c, |_| inert).unwrap();
            (apply(&t, &cs), s.primary().head)
        };
        assert_eq!(typed("", 0, '(', false), ("()".into(), 1));
        assert_eq!(typed("()", 1, ')', false), ("()".into(), 2));
        assert_eq!(typed("a b", 2, '(', false), ("a (b".into(), 3));
        assert_eq!(typed("a  ", 2, '{', false), ("a {} ".into(), 3));
        assert_eq!(typed("x)", 1, '"', false), ("x\")".into(), 2));
        assert_eq!(typed(" )", 1, '"', false), (" \"\")".into(), 2));
        assert_eq!(typed("\"\"", 1, '"', false), ("\"\"".into(), 2));
        assert_eq!(typed("", 0, '\'', true), ("'".into(), 1));
        assert_eq!(typed("", 0, '(', true), ("()".into(), 1));
        assert!(autopair_insert(&Rope::from(""), &gaps(&[0]), 'x', |_| false).is_none());

        let t = Rope::from("a(){}x");
        let (cs, s) = delete_pair_backward(&t, &gaps(&[2, 4, 6]), None);
        assert_eq!(apply(&t, &cs), "a");
        assert!(s.ranges().iter().all(|r| *r == Range::new(1, 1)));
        let t = Rope::from("    ");
        assert_eq!(
            apply(&t, &delete_pair_backward(&t, &gaps(&[4]), Some(2)).0),
            "  "
        );

        let t = Rope::from("  f{}");
        let (cs, s) = insert_newline(&t, &gaps(&[4]), LineEnding::Lf, Some("  "), None);
        assert_eq!(apply(&t, &cs), "  f{\n    \n  }");
        assert_eq!(s.primary(), Range::new(9, 9));
        let t = Rope::from("\"\"");
        let (cs, _) = insert_newline(&t, &gaps(&[1]), LineEnding::Lf, Some("  "), None);
        assert_eq!(apply(&t, &cs), "\"\n\"");
    }
    #[test]
    fn backspace_crlf_and_zero() {
        let t = Rope::from("a\r\nb");
        assert_eq!(apply(&t, &delete_backward(&t, &gaps(&[3])).0), "ab");
        assert!(delete_backward(&t, &gaps(&[0])).0.is_identity());
    }
    #[test]
    fn backspace_in_indentation_takes_a_level() {
        let t = Rope::from("x\n    a\n   b\n  c d");
        let del = |at: usize| apply(&t, &delete_indent_backward(&t, &gaps(&[at]), 2).0);
        assert_eq!(del(6), "x\n  a\n   b\n  c d", "at the name: one level");
        assert_eq!(del(11), "x\n    a\n  b\n  c d", "odd: back to even");
        assert_eq!(del(17), "x\n    a\n   b\n  cd", "after the name: one char");
        assert_eq!(del(2), "x    a\n   b\n  c d", "line start: the break");
    }
    #[test]
    fn delete_selection_points() {
        let t = Rope::from("hello world");
        let (cs, s) = delete_selection(&t, &sel(&[(0, 6)]));
        assert_eq!(apply(&t, &cs), "world");
        assert_eq!(s.primary(), Range::new(0, 1));
    }
    #[test]
    fn paste_linewise_and_charwise() {
        let t = Rope::from("ab\ncd\n");
        assert_eq!(
            apply(
                &t,
                &paste(
                    &t,
                    &sel(&[(0, 1)]),
                    &["X\n".into()],
                    false,
                    1,
                    LineEnding::Lf
                )
                .0
            ),
            "ab\nX\ncd\n"
        );
        assert_eq!(
            apply(
                &t,
                &paste(&t, &sel(&[(0, 1)]), &["X".into()], false, 2, LineEnding::Lf).0
            ),
            "aXXb\ncd\n"
        );
        assert_eq!(
            apply(
                &t,
                &paste(&t, &sel(&[(3, 4)]), &["Y".into()], true, 1, LineEnding::Lf).0
            ),
            "ab\nYcd\n"
        );
    }
    #[test]
    fn paste_linewise_at_eof_without_trailing_newline() {
        let t = Rope::from("ab");
        let (cs, _) = paste(
            &t,
            &sel(&[(1, 2)]),
            &["X\n".into()],
            false,
            1,
            LineEnding::Lf,
        );
        assert_eq!(apply(&t, &cs), "ab\nX");
    }
    #[test]
    fn paste_normalizes_line_endings() {
        let t = Rope::from("a\r\nb");
        let (cs, _) = paste(
            &t,
            &sel(&[(0, 1)]),
            &["x\ny".into()],
            false,
            1,
            LineEnding::Crlf,
        );
        assert_eq!(apply(&t, &cs), "ax\r\ny\r\nb");
    }
    #[test]
    fn paste_pairs_values_with_ranges() {
        let t = Rope::from("a b");
        let (cs, _) = paste(
            &t,
            &sel(&[(0, 1), (2, 3)]),
            &["1".into(), "2".into()],
            false,
            1,
            LineEnding::Lf,
        );
        assert_eq!(apply(&t, &cs), "a1 b2");
    }
    #[test]
    fn replace_skips_newlines() {
        let t = Rope::from("ab\ncd");
        assert_eq!(apply(&t, &replace(&t, &sel(&[(1, 4)]), 'x').0), "ax\nxd");
    }
    #[test]
    fn indent_unindent() {
        let t = Rope::from("a\n\n\tb");
        let (cs, _) = indent(&t, &sel(&[(0, 5)]), 4);
        assert_eq!(apply(&t, &cs), "    a\n\n    \tb");
        let u = Rope::from("      a\n\tb");
        assert_eq!(apply(&u, &unindent(&u, &sel(&[(0, 10)]), 4).0), "  a\nb");
    }
    #[test]
    fn indent_unindent_width() {
        let t = Rope::from("a");
        assert_eq!(apply(&t, &indent(&t, &sel(&[(0, 1)]), 2).0), "  a");
        let u = Rope::from("    a");
        assert_eq!(apply(&u, &unindent(&u, &sel(&[(0, 5)]), 2).0), "  a");
    }
    #[test]
    fn open_line_below_above() {
        let t = Rope::from("  ab\ncd");
        let (cs, s) = open_line(&t, &sel(&[(2, 3)]), true, LineEnding::Lf);
        assert_eq!(apply(&t, &cs), "  ab\n  \ncd");
        assert_eq!(s.primary(), Range::new(7, 7));
        let (cs2, s2) = open_line(&t, &sel(&[(2, 3)]), false, LineEnding::Lf);
        assert_eq!(apply(&t, &cs2), "  \n  ab\ncd");
        assert_eq!(s2.primary(), Range::new(2, 2));
    }
    #[test]
    fn open_line_spans_whole_selection() {
        let t = Rope::from("ab\ncd\nef");
        // Forward and backward selections over lines 0..=1, cursor on either end.
        for r in [(1, 4), (4, 1), (0, 6), (6, 0)] {
            let (cs, _) = open_line(&t, &sel(&[r]), true, LineEnding::Lf);
            assert_eq!(apply(&t, &cs), "ab\ncd\n\nef", "o on {r:?}");
            let (cs, _) = open_line(&t, &sel(&[r]), false, LineEnding::Lf);
            assert_eq!(apply(&t, &cs), "\nab\ncd\nef", "O on {r:?}");
        }
    }
    #[test]
    fn x_selects_and_extends_lines() {
        let t = Rope::from("ab\ncd\nef");
        let s1 = select_line(&t, &sel(&[(1, 2)]), 1);
        assert_eq!(s1.primary(), Range::new(0, 3));
        assert_eq!(select_line(&t, &s1, 1).primary(), Range::new(0, 6));
        assert_eq!(
            select_line(&t, &sel(&[(7, 8)]), 1).primary(),
            Range::new(6, 8)
        );
        // Backward: grows upward.
        let up = select_line(&t, &sel(&[(5, 4)]), 1);
        assert_eq!(up.primary(), Range::new(6, 3));
        assert_eq!(select_line(&t, &up, 1).primary(), Range::new(6, 0));
    }
    #[test]
    fn copy_below_clamps() {
        let t = Rope::from("abcd\nx\n");
        let s = copy_selection_below(&t, &sel(&[(2, 3)]));
        assert_eq!(s.ranges().len(), 2);
        assert_eq!(s.primary(), Range::new(6, 7));
    }
    #[test]
    fn copy_below_stays_in_bounds_without_trailing_newline() {
        let t = Rope::from("abcd\nx");
        let s = copy_selection_below(&t, &sel(&[(2, 3)]));
        assert_eq!(s.primary(), Range::new(6, 6));
        assert!(s.ranges().iter().all(|r| r.to() <= t.len_chars()));
    }
    #[test]
    fn copy_below_skips_empty_line_after_trailing_newline() {
        let t = Rope::from("ab\n");
        for r in [(0, 1), (1, 0)] {
            let s = copy_selection_below(&t, &sel(&[r]));
            assert_eq!(s.ranges(), &[Range::new(r.0, r.1)]);
        }
    }
    #[test]
    fn merged_duplicate_edit_keeps_primary_on_original_primary() {
        // "a\nb b\nc": ranges 1 and 2 share a line, so open_line merges them.
        let t = Rope::from("a\nb b\nc");
        let ranges = vec![
            Range::new(0, 0),
            Range::new(2, 2),
            Range::new(4, 4),
            Range::new(6, 6),
        ];
        let s = Selection::new(ranges, 2);
        assert_eq!(s.primary_index(), 2);
        let (_, out) = open_line(&t, &s, true, LineEnding::Lf);
        assert_eq!(out.ranges().len(), 3);
        assert_eq!(out.primary_index(), 1);
    }
    #[test]
    fn edits_at_boundaries() {
        let e = Rope::new();
        assert!(delete_selection(&e, &sel(&[(0, 0)])).0.is_identity());
        assert!(delete_forward(&e, &gaps(&[0])).0.is_identity());
        let t = Rope::from("ab");
        let (cs, s) = delete_selection(&t, &sel(&[(1, 2)]));
        assert_eq!(apply(&t, &cs), "a");
        assert_eq!(s.primary(), Range::new(1, 1));
        assert_eq!(apply(&e, &insert_text(&e, &gaps(&[0]), "z").0), "z");
    }
    #[test]
    fn indent_dedups_lines_and_keeps_selection() {
        let t = Rope::from("ab\ncd");
        let (cs, s) = indent(&t, &gaps(&[0, 1]), 4);
        assert_eq!(apply(&t, &cs), "    ab\ncd");
        assert_eq!(s.ranges(), &[Range::new(0, 0), Range::new(5, 5)]);
        let (cs, s) = indent(&t, &sel(&[(0, 5)]), 4);
        assert_eq!(apply(&t, &cs), "    ab\n    cd");
        assert_eq!(s.primary(), Range::new(0, 13));
    }
    #[test]
    fn adjacent_backspace_and_crlf_overlap() {
        let t = Rope::from("abc");
        let (cs, s) = delete_backward(&t, &gaps(&[1, 2]));
        assert_eq!(apply(&t, &cs), "c");
        assert_eq!(s.ranges(), &[Range::new(0, 0)]);
        let t = Rope::from("a\r\nb");
        let (cs, _) = delete_backward(&t, &gaps(&[2, 3]));
        assert_eq!(apply(&t, &cs), "ab");
    }
    #[test]
    fn delete_forward_crlf_and_to_gaps() {
        let t = Rope::from("a\r\nb");
        assert_eq!(apply(&t, &delete_forward(&t, &gaps(&[1])).0), "ab");
        let (cs, s) = delete_selection_to_gaps(&t, &sel(&[(0, 1), (3, 4)]));
        assert_eq!(apply(&t, &cs), "\r\n");
        assert_eq!(s.ranges(), &[Range::new(0, 0), Range::new(2, 2)]);
    }
    #[test]
    fn gap_helpers() {
        let t = Rope::from("abc");
        let s = gaps_at(&sel(&[(0, 2)]), |r| r.to());
        assert_eq!(s.primary(), Range::new(2, 2));
        assert_eq!(
            gaps_to_points(&t, &gaps(&[1, 3])).ranges(),
            &[Range::new(1, 2), Range::new(3, 3)]
        );
    }

    #[test]
    fn insert_deletes_back_by_word_and_to_line_edges() {
        let t = Rope::from("let foo.bar  \nx");
        // Gap after the two blanks: blanks, then "bar".
        let (cs, after) = delete_word_backward(&t, &gaps(&[13]));
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(n.to_string(), "let foo.\nx");
        assert_eq!(after.primary(), Range::new(8, 8));
        // At a line start: the line break.
        let (cs, _) = delete_word_backward(&t, &gaps(&[14]));
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(n.to_string(), "let foo.bar  x");
        let (cs, _) = delete_to_line_start(&t, &gaps(&[8]));
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(n.to_string(), "bar  \nx");
        let (cs, _) = delete_to_line_end(&t, &gaps(&[4]));
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(n.to_string(), "let \nx");
    }

    #[test]
    fn line_bounds_grow_and_shrink() {
        let t = Rope::from("ab\ncd\nef\n");
        let grown = extend_to_line_bounds(&t, &sel(&[(1, 4)]));
        assert_eq!(grown.primary(), Range::new(0, 5));
        let shrunk = shrink_to_line_bounds(&t, &sel(&[(1, 8)]));
        assert_eq!(shrunk.primary(), Range::new(3, 6));
        // No whole line inside: unchanged.
        assert_eq!(
            shrink_to_line_bounds(&t, &sel(&[(1, 2)])).primary(),
            Range::new(1, 2)
        );
        let t = Rope::from("  ab \ncd\n");
        let x = |r: (usize, usize)| extend_to_line_bounds(&t, &sel(&[r])).primary();
        // Forward (or a cursor): first non-blank, line start, line ending.
        assert_eq!(x((3, 4)), Range::new(2, 5));
        assert_eq!(x((2, 5)), Range::new(0, 5));
        assert_eq!(x((0, 5)), Range::new(0, 6));
        assert_eq!(x((0, 6)), Range::new(0, 6));
        // Backward stays backward.
        assert_eq!(x((4, 3)), Range::new(5, 2));
        assert_eq!(x((5, 2)), Range::new(5, 0));
        assert_eq!(x((5, 0)), Range::new(6, 0));
        // A blank line skips the empty first step.
        let t = Rope::from("  \nx");
        let x = |r: (usize, usize)| extend_to_line_bounds(&t, &sel(&[r])).primary();
        assert_eq!(x((0, 1)), Range::new(0, 2));
        assert_eq!(x((0, 2)), Range::new(0, 3));
    }

    #[test]
    fn increment_finds_the_number_at_or_after_the_cursor() {
        let t = Rope::from("x = 9, y = -3\nnone");
        let (cs, after) = increment(&t, &sel(&[(0, 1), (12, 13)]), 2).unwrap();
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(n.to_string(), "x = 11, y = -1\nnone");
        assert_eq!(after.ranges()[0], Range::new(4, 6));
        assert!(increment(&t, &sel(&[(16, 17)]), 1).is_none());
        // Too big for an i64: left alone, never replaced by i64::MAX.
        let t = Rope::from("12345678901234567890123 -9223372036854775809 7");
        let (cs, after) = increment(&t, &sel(&[(0, 1), (25, 26), (46, 47)]), 1).unwrap();
        let mut n = t.clone();
        cs.apply(&mut n);
        assert_eq!(
            n.to_string(),
            "12345678901234567890123 -9223372036854775809 8"
        );
        assert_eq!(after.ranges()[0], Range::new(0, 1));
        let t = Rope::from("12345678901234567890123");
        assert!(increment(&t, &sel(&[(0, 1)]), 1).is_none());
    }

    #[test]
    fn insert_tab_and_shiftround_indent() {
        let t = Rope::from("a\n  b\n\t c");
        let (cs, s) = insert_tab(&t, &gaps(&[0, 8]), 4, 4, true);
        assert_eq!(apply(&t, &cs), "    a\n  b\n\t    c");
        assert_eq!(s.ranges(), &[Range::new(4, 4), Range::new(15, 15)]);

        let (cs_raw, _) = insert_tab(&t, &gaps(&[0]), 4, 4, false);
        assert_eq!(apply(&t, &cs_raw), "\ta\n  b\n\t c");

        let t2 = Rope::from("  x\n    y\n      z");
        let (cs_i, _) = indent_opts(&t2, &sel(&[(0, 15)]), 4, 4, true, true);
        assert_eq!(apply(&t2, &cs_i), "    x\n        y\n        z");
        let (cs_u, _) = unindent_opts(&t2, &sel(&[(0, 15)]), 4, 4, true);
        assert_eq!(apply(&t2, &cs_u), "x\ny\n    z");

        let t_tab = Rope::from("\tx");
        let (cs_ut, _) = unindent_opts(&t_tab, &sel(&[(0, 2)]), 2, 4, true);
        assert_eq!(apply(&t_tab, &cs_ut), "  x");
        let (cs_it, _) = indent_opts(&Rope::from("x"), &sel(&[(0, 1)]), 4, 4, false, true);
        assert_eq!(apply(&Rope::from("x"), &cs_it), "\tx");
    }

    #[test]
    fn deleting_the_last_line_moves_to_the_new_last_line() {
        let text = Rope::from_str("one\ntwo\nthree\n");
        let (cs, sel) = delete_selection(&text, &Selection::single(Range::new(8, 14)));
        let mut after = text.clone();
        cs.apply(&mut after);
        assert_eq!(after, "one\ntwo\n");
        assert_eq!(sel.primary(), Range::new(4, 5));
        // CRLF.
        let text = Rope::from_str("a\r\nb\r\n");
        let (_, sel) = delete_selection(&text, &Selection::single(Range::new(3, 6)));
        assert_eq!(sel.primary(), Range::new(0, 1));
        // Deleting inside a line keeps the cursor there.
        let text = Rope::from_str("abc\n");
        let (_, sel) = delete_selection(&text, &Selection::single(Range::new(1, 2)));
        assert_eq!(sel.primary(), Range::new(1, 2));
    }
}
