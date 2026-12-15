use ropey::Rope;
use serde::{Deserialize, Serialize};

use crate::core::selection::{Range, Selection};
use crate::core::text::{
    CharClass, char_class, first_non_ws, inside_crlf, last_line, line_end, line_start, long_class,
};
use crate::core::visual::{char_col, layout_line};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindKind {
    To,
    Till,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Motion {
    CharLeft,
    CharRight,
    LineUp,
    LineDown,
    /// One display row down (`gj`): within a wrapped line when wrap is
    /// on, else the next line. Needs the pane width, so `Session`
    /// intercepts it before this module's pure motions run.
    DisplayLineDown,
    DisplayLineUp,
    NextWordStart,
    PrevWordStart,
    NextWordEnd,
    NextLongWordStart,
    PrevLongWordStart,
    NextLongWordEnd,
    Find {
        ch: char,
        kind: FindKind,
        forward: bool,
    },
    FileStart,
    FileEnd,
    LineStart,
    LineEnd,
    FirstNonWhitespace,
}

/// Apply `motion` to every range, repeating it `count` times.
pub fn apply_motion(
    text: &Rope,
    sel: &Selection,
    motion: Motion,
    count: usize,
    extend: bool,
) -> Selection {
    if text.len_chars() == 0 {
        return sel.clone();
    }
    let count = count.max(1);
    sel.clone().transform(|range| match motion {
        Motion::FileStart => {
            let line = count.saturating_sub(1);
            goto(
                text,
                range,
                line_start(text, line.min(last_line(text))),
                extend,
            )
        }
        Motion::Find { ch, kind, forward } => {
            find_char(text, range, ch, kind, forward, count, extend)
        }
        _ => {
            let mut r = range;
            for _ in 0..count {
                let next = step(text, r, motion, extend);
                if next == r {
                    break;
                }
                r = next;
            }
            r
        }
    })
}

/// The bracket matching the one at `pos` (`()`, `[]`, `{}`, `<>`),
/// counting nesting of that kind only.
pub fn matching_bracket(text: &Rope, pos: usize) -> Option<usize> {
    matching_bracket_in(text, pos, 0..text.len_chars())
}

/// `matching_bracket`, searching only within `bound`.
pub fn matching_bracket_in(
    text: &Rope,
    pos: usize,
    bound: std::ops::Range<usize>,
) -> Option<usize> {
    const PAIRS: [(char, char); 4] = [('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')];
    if !bound.contains(&pos) {
        return None;
    }
    let c = text.get_char(pos)?;
    if let Some(&(open, close)) = PAIRS.iter().find(|(o, _)| *o == c) {
        let mut depth = 0usize;
        for (i, ch) in text.chars_at(pos).take(bound.end - pos).enumerate() {
            if ch == open {
                depth += 1;
            } else if ch == close {
                depth -= 1;
                if depth == 0 {
                    return Some(pos + i);
                }
            }
        }
        return None;
    }
    let &(open, close) = PAIRS.iter().find(|(_, cl)| *cl == c)?;
    let mut depth = 0usize;
    let mut chars = text.chars_at(pos + 1);
    let mut i = pos + 1;
    while i > bound.start
        && let Some(ch) = chars.prev()
    {
        i -= 1;
        if ch == close {
            depth += 1;
        } else if ch == open {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// The display column of each range's cursor, the columns vertical
/// moves aim for.
pub fn cursor_cols(text: &Rope, sel: &Selection, tab_width: usize) -> Vec<usize> {
    let len = text.len_chars();
    sel.ranges()
        .iter()
        .map(|r| {
            let mut c = r.cursor().min(len);
            if inside_crlf(text, c) {
                c -= 1;
            }
            let line = text.char_to_line(c);
            let (ls, le) = (line_start(text, line), line_end(text, line));
            char_col(&text.slice(ls..le).to_string(), c - ls, tab_width)
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
/// Moves every range `count` visible lines up or down, onto the char
/// under display column `cols[i]` (the line's end when it is shorter),
/// so a column survives short lines in between. Lines hidden inside
/// `closed` folds are skipped, one visible step at a time.
pub fn apply_vertical(
    text: &Rope,
    sel: &Selection,
    up: bool,
    count: usize,
    extend: bool,
    cols: &[usize],
    tab_width: usize,
    closed: &[(usize, usize)],
) -> Selection {
    if text.len_chars() == 0 {
        return sel.clone();
    }
    let len = text.len_chars();
    let count = count.max(1);
    let ranges = sel
        .ranges()
        .iter()
        .enumerate()
        .map(|(i, &range)| {
            let mut c = range.cursor().min(len);
            if inside_crlf(text, c) {
                c -= 1;
            }
            let line = text.char_to_line(c);
            let mut target = line;
            for _ in 0..count {
                target = crate::core::fold::step_visible(closed, target, !up);
            }
            let target = target.min(last_line(text));
            let (ts, te) = (line_start(text, target), line_end(text, target));
            let col = cols.get(i).copied().unwrap_or(0);
            let pos = layout_line(&text.slice(ts..te).to_string(), tab_width)
                .iter()
                .find(|g| g.col + g.width > col)
                .map_or(te, |g| ts + g.char_start);
            goto(text, range, pos, extend)
        })
        .collect();
    Selection::new(ranges, sel.primary_index())
}

/// `g h` / `g s` / `g l` on a line split at `split` (a terminal's prompt
/// and its command line): each part acts as a line of its own. From the
/// command, `g h`/`g s` go to its start, then to the prompt's; from the
/// prompt, `g l` goes to its end, then to the command's.
pub fn split_line_motion(
    text: &Rope,
    sel: &Selection,
    m: Motion,
    extend: bool,
    split: usize,
) -> Selection {
    sel.clone().transform(|r| {
        let c = r.cursor().min(text.len_chars());
        let line = text.char_to_line(c);
        let (ls, le) = (line_start(text, line), line_end(text, line));
        if !(ls < split && split <= le) {
            return step(text, r, m, extend);
        }
        let target = match m {
            Motion::LineStart | Motion::FirstNonWhitespace if c > split => split,
            Motion::LineStart => ls,
            Motion::FirstNonWhitespace => first_non_ws(text, line).min(split - 1),
            Motion::LineEnd if c + 1 < split => split - 1,
            Motion::LineEnd => le.saturating_sub(1).max(split),
            _ => return step(text, r, m, extend),
        };
        goto(text, r, target, extend)
    })
}

/// Moves a cursor sitting on a non-empty line's ending back onto the
/// line's last char (Normal/Extend `l`, `j`, `k` never land on the EOL).
pub fn off_line_end(text: &Rope, range: Range, extend: bool) -> Range {
    let c = range.cursor().min(text.len_chars());
    let line = text.char_to_line(c);
    let (ls, le) = (line_start(text, line), line_end(text, line));
    if c >= le && le > ls {
        goto(text, range, le - 1, extend)
    } else {
        range
    }
}

fn goto(text: &Rope, range: Range, target: usize, extend: bool) -> Range {
    range.put_cursor(target, text.len_chars(), extend)
}

fn step(text: &Rope, range: Range, motion: Motion, extend: bool) -> Range {
    let len = text.len_chars();
    let mut c = range.cursor();
    if inside_crlf(text, c) {
        // A cursor on the `\n` of a CRLF pair acts as the `\r`.
        c -= 1;
    }
    let line = text.char_to_line(c.min(len));
    match motion {
        Motion::CharLeft => goto(
            text,
            range,
            c.saturating_sub(1).max(line_start(text, line)),
            extend,
        ),
        Motion::CharRight => goto(text, range, (c + 1).min(line_end(text, line)), extend),
        Motion::LineUp | Motion::LineDown | Motion::DisplayLineUp | Motion::DisplayLineDown => {
            let ls = line_start(text, line);
            let col = c.saturating_sub(ls);
            let target = if matches!(motion, Motion::LineUp | Motion::DisplayLineUp) {
                line.saturating_sub(1)
            } else {
                (line + 1).min(last_line(text))
            };
            let ts = line_start(text, target);
            let width = line_end(text, target) - ts;
            goto(text, range, ts + col.min(width), extend)
        }
        Motion::NextWordStart => next_word_start(text, range, char_class, extend),
        Motion::NextLongWordStart => next_word_start(text, range, long_class, extend),
        Motion::NextWordEnd => next_word_end(text, range, char_class, extend),
        Motion::NextLongWordEnd => next_word_end(text, range, long_class, extend),
        Motion::PrevWordStart => prev_word_start(text, range, char_class, extend),
        Motion::PrevLongWordStart => prev_word_start(text, range, long_class, extend),
        Motion::FileEnd => {
            // The file's last char: the final line ending, if any.
            let p = len.saturating_sub(1);
            goto(text, range, p - usize::from(inside_crlf(text, p)), extend)
        }
        Motion::LineStart => goto(text, range, line_start(text, line), extend),
        Motion::LineEnd => {
            let (ls, le) = (line_start(text, line), line_end(text, line));
            goto(text, range, if le > ls { le - 1 } else { ls }, extend)
        }
        Motion::FirstNonWhitespace => goto(text, range, first_non_ws(text, line), extend),
        Motion::FileStart | Motion::Find { .. } => range,
    }
}

fn word_result(range: Range, anchor: usize, head: usize, extend: bool) -> Range {
    if extend {
        Range::new(range.anchor, head)
    } else {
        Range::new(anchor, head)
    }
}

fn next_word_start(text: &Rope, range: Range, class: fn(char) -> CharClass, extend: bool) -> Range {
    let len = text.len_chars();
    let cl = |i: usize| class(text.char(i));
    let mut pos = range.cursor();
    if pos + 1 < len && cl(pos + 1) == CharClass::Eol {
        pos += 1;
        while pos < len && cl(pos) == CharClass::Eol {
            pos += 1;
        }
    } else if pos + 1 < len && cl(pos) != cl(pos + 1) {
        pos += 1;
    }
    if pos >= len {
        return range;
    }
    let start = pos;
    let first = cl(start);
    let mut end = start;
    while end < len && cl(end) == first && cl(end) != CharClass::Eol {
        end += 1;
    }
    while end < len && cl(end) == CharClass::Whitespace {
        end += 1;
    }
    word_result(range, start, end, extend)
}

fn next_word_end(text: &Rope, range: Range, class: fn(char) -> CharClass, extend: bool) -> Range {
    let len = text.len_chars();
    let cl = |i: usize| class(text.char(i));
    let mut pos = range.cursor();
    if pos + 1 < len && cl(pos) != cl(pos + 1) {
        pos += 1;
    }
    if pos >= len {
        return range;
    }
    let start = pos;
    let mut end = start;
    while end < len && matches!(cl(end), CharClass::Whitespace | CharClass::Eol) {
        end += 1;
    }
    if end < len {
        let found = cl(end);
        while end < len && cl(end) == found {
            end += 1;
        }
    }
    word_result(range, start, end, extend)
}

fn prev_word_start(text: &Rope, range: Range, class: fn(char) -> CharClass, extend: bool) -> Range {
    let len = text.len_chars();
    let cl = |i: usize| class(text.char(i));
    let c = range.cursor().min(len - 1);
    let mut pos = c;
    if pos > 0 && cl(pos - 1) != cl(pos) {
        pos -= 1;
    }
    // Scan left from just past `pos`: skip whitespace/eol, then one class run.
    let mut head = pos + 1;
    while head > 0 && matches!(cl(head - 1), CharClass::Whitespace | CharClass::Eol) {
        head -= 1;
    }
    if head > 0 {
        let found = cl(head - 1);
        while head > 0 && cl(head - 1) == found {
            head -= 1;
        }
    }
    word_result(range, pos + 1, head, extend)
}

fn find_char(
    text: &Rope,
    range: Range,
    ch: char,
    kind: FindKind,
    forward: bool,
    count: usize,
    extend: bool,
) -> Range {
    let len = text.len_chars();
    let c = range.cursor();
    let line = text.char_to_line(c.min(len));
    let (ls, le) = (line_start(text, line), line_end(text, line));
    let hit = |&i: &usize| text.char(i) == ch;
    let t = if forward {
        ((c + 1)..le).filter(hit).nth(count - 1)
    } else {
        (ls..c).rev().filter(hit).nth(count - 1)
    };
    let Some(t) = t else { return range };
    if extend {
        let target = match (kind, forward) {
            (FindKind::To, _) => t,
            (FindKind::Till, true) => t - 1,
            (FindKind::Till, false) => t + 1,
        };
        return goto(text, range, target, true);
    }
    match (kind, forward) {
        (FindKind::To, true) => Range::new(c, t + 1),
        (FindKind::Till, true) => Range::new(c, if t == c + 1 { c + 1 } else { t }),
        (FindKind::To, false) => Range::new(c + 1, t),
        (FindKind::Till, false) => Range::new(c + 1, t + 1),
    }
}

#[cfg(test)]
mod tests {
    use super::Motion::*;
    use super::*;

    fn s(a: usize, h: usize) -> Selection {
        Selection::single(Range::new(a, h))
    }
    fn m(text: &Rope, sel: &Selection, motion: Motion) -> Selection {
        apply_motion(text, sel, motion, 1, false)
    }

    #[test]
    fn w_sequence() {
        let t = Rope::from("foo bar baz");
        assert_eq!(m(&t, &s(0, 1), NextWordStart).primary(), Range::new(0, 4));
        assert_eq!(m(&t, &s(0, 4), NextWordStart).primary(), Range::new(4, 8));
        assert_eq!(m(&t, &s(4, 8), NextWordStart).primary(), Range::new(8, 11));
    }

    #[test]
    fn w_punct_and_lines_and_ws() {
        let t = Rope::from("foo.bar");
        assert_eq!(m(&t, &s(0, 1), NextWordStart).primary(), Range::new(0, 3));
        assert_eq!(m(&t, &s(0, 3), NextWordStart).primary(), Range::new(3, 4));
        let t2 = Rope::from("ab\ncd");
        assert_eq!(m(&t2, &s(0, 1), NextWordStart).primary(), Range::new(0, 2));
        assert_eq!(m(&t2, &s(0, 2), NextWordStart).primary(), Range::new(3, 5));
        assert_eq!(
            m(&Rope::from("a  b"), &s(1, 2), NextWordStart).primary(),
            Range::new(1, 3)
        );
    }

    #[test]
    fn e_and_b() {
        let t = Rope::from("foo bar baz");
        assert_eq!(m(&t, &s(0, 1), NextWordEnd).primary(), Range::new(0, 3));
        assert_eq!(m(&t, &s(0, 3), NextWordEnd).primary(), Range::new(3, 7));
        assert_eq!(m(&t, &s(8, 9), PrevWordStart).primary(), Range::new(8, 4));
        assert_eq!(m(&t, &s(8, 4), PrevWordStart).primary(), Range::new(4, 0));
    }

    #[test]
    fn prev_word_start_mid_word_and_eof() {
        assert_eq!(
            m(&Rope::from("foo bar"), &s(2, 3), PrevWordStart).primary(),
            Range::new(3, 0)
        );
        assert_eq!(
            m(&Rope::from("ab"), &s(2, 2), PrevWordStart).primary(),
            Range::new(2, 0)
        );
    }

    #[test]
    fn long_word() {
        assert_eq!(
            m(&Rope::from("foo.bar baz"), &s(0, 1), NextLongWordStart).primary(),
            Range::new(0, 8)
        );
    }

    #[test]
    fn extend_keeps_anchor() {
        let t = Rope::from("foo bar baz");
        assert_eq!(
            apply_motion(&t, &s(0, 4), NextWordStart, 1, true).primary(),
            Range::new(0, 8)
        );
    }

    #[test]
    fn count_repeats() {
        assert_eq!(
            apply_motion(&Rope::from("a b c d"), &s(0, 1), NextWordStart, 3, false).primary(),
            Range::new(4, 6)
        );
    }

    #[test]
    fn hjkl_clamp_within_lines() {
        let t = Rope::from("abcd\nxy\n");
        assert_eq!(m(&t, &s(3, 4), LineDown).primary(), Range::new(7, 8));
        assert_eq!(m(&t, &s(7, 8), CharRight).primary(), Range::new(7, 8));
        assert_eq!(m(&t, &s(5, 6), CharLeft).primary(), Range::new(5, 6));
        assert_eq!(m(&t, &s(5, 6), LineDown).primary(), Range::new(5, 6));
    }

    #[test]
    fn find_to_till() {
        let t = Rope::from("a,b,c\nx,");
        let f = |k, fw, sel| {
            m(
                &t,
                &sel,
                Find {
                    ch: ',',
                    kind: k,
                    forward: fw,
                },
            )
            .primary()
        };
        assert_eq!(f(FindKind::To, true, s(0, 1)), Range::new(0, 2));
        assert_eq!(f(FindKind::Till, true, s(0, 1)), Range::new(0, 1));
        assert_eq!(f(FindKind::To, true, s(4, 5)), Range::new(4, 5));
        assert_eq!(f(FindKind::To, false, s(4, 5)), Range::new(5, 3));
    }

    #[test]
    fn goto_motions() {
        let t = Rope::from("  ab\ncd\n");
        assert_eq!(m(&t, &s(6, 7), FileStart).primary(), Range::new(0, 1));
        assert_eq!(m(&t, &s(0, 1), FileEnd).primary(), Range::new(7, 8));
        assert_eq!(
            m(&Rope::from("a\r\nb\r\n"), &s(0, 1), FileEnd).primary(),
            Range::new(4, 5) // the session widens it over the CRLF
        );
        assert_eq!(
            m(&Rope::from("a\nbc"), &s(0, 1), FileEnd).primary(),
            Range::new(3, 4)
        );
        assert_eq!(m(&t, &s(0, 1), LineEnd).primary(), Range::new(3, 4));
        assert_eq!(
            m(&t, &s(3, 4), FirstNonWhitespace).primary(),
            Range::new(2, 3)
        );
        assert_eq!(
            apply_motion(&t, &s(0, 1), FileStart, 2, false).primary(),
            Range::new(5, 6)
        );
    }

    #[test]
    fn split_line_parts_act_as_lines() {
        // "$ " prompt, "ls -a" command starting at 2.
        let t = Rope::from("out\n$ ls -a");
        let go = |c: usize, mo| {
            split_line_motion(&t, &s(c, c + 1), mo, false, 6)
                .primary()
                .cursor()
        };
        assert_eq!(go(9, LineStart), 6);
        assert_eq!(go(6, LineStart), 4);
        assert_eq!(go(9, FirstNonWhitespace), 6);
        assert_eq!(go(6, FirstNonWhitespace), 4);
        assert_eq!(go(4, LineEnd), 5);
        assert_eq!(go(5, LineEnd), 10);
        assert_eq!(go(7, LineEnd), 10);
        // Other lines move as usual.
        assert_eq!(go(1, LineEnd), 2);
    }

    #[test]
    fn motions_on_empty_and_eof() {
        let e = Rope::new();
        for mo in [
            CharLeft,
            CharRight,
            LineUp,
            LineDown,
            NextWordStart,
            PrevWordStart,
            NextWordEnd,
            FileEnd,
            LineEnd,
        ] {
            assert_eq!(m(&e, &s(0, 0), mo).primary(), Range::new(0, 0));
        }
        let t = Rope::from("ab");
        assert_eq!(m(&t, &s(2, 2), CharLeft).primary(), Range::new(1, 2));
        assert_eq!(m(&t, &s(1, 2), CharRight).primary(), Range::new(2, 2));
        assert_eq!(m(&t, &s(1, 2), NextWordStart).primary(), Range::new(1, 2));
    }

    #[test]
    fn matching_brackets_nest() {
        let t = Rope::from("f(a[1], (b)) <x>");
        assert_eq!(matching_bracket(&t, 1), Some(11));
        assert_eq!(matching_bracket(&t, 11), Some(1));
        assert_eq!(matching_bracket(&t, 3), Some(5));
        assert_eq!(matching_bracket(&t, 13), Some(15));
        assert_eq!(matching_bracket(&t, 0), None);
        assert_eq!(matching_bracket(&Rope::from("(("), 0), None);
        assert_eq!(matching_bracket_in(&t, 1, 0..11), None);
        assert_eq!(matching_bracket_in(&t, 11, 2..12), None);
        assert_eq!(matching_bracket_in(&t, 8, 2..12), Some(10));
    }
}
