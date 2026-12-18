use ropey::Rope;

use crate::core::selection::{Range, Selection};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CharClass {
    Eol,
    Whitespace,
    Word,
    Punctuation,
}

pub fn char_class(c: char) -> CharClass {
    if c == '\n' || c == '\r' {
        CharClass::Eol
    } else if c.is_whitespace() {
        CharClass::Whitespace
    } else if c.is_alphanumeric() || c == '_' {
        CharClass::Word
    } else {
        CharClass::Punctuation
    }
}

/// Like `char_class`, but punctuation counts as word (WORD motions).
pub fn long_class(c: char) -> CharClass {
    match char_class(c) {
        CharClass::Punctuation => CharClass::Word,
        other => other,
    }
}

/// Lines break at LF, CR and CRLF only (ropey's `cr_lines`), as in LSP.
fn is_line_break(c: char) -> bool {
    matches!(c, '\n' | '\r')
}

pub fn line_start(text: &Rope, line: usize) -> usize {
    if line >= text.len_lines() {
        text.len_chars()
    } else {
        text.line_to_char(line)
    }
}

/// Char index of the first line-ending char of `line`, or `len_chars` for a
/// last line without an ending.
pub fn line_end(text: &Rope, line: usize) -> usize {
    if line + 1 >= text.len_lines() {
        return text.len_chars();
    }
    let mut end = text.line_to_char(line + 1);
    let start = text.line_to_char(line);
    if end > start && text.char(end - 1) == '\n' {
        end -= 1;
        if end > start && text.char(end - 1) == '\r' {
            end -= 1;
        }
    } else if end > start && is_line_break(text.char(end - 1)) {
        end -= 1;
    }
    end
}

/// First non-whitespace char of `line`, or its line end if all blank.
pub fn first_non_ws(text: &Rope, line: usize) -> usize {
    let end = line_end(text, line);
    (line_start(text, line)..end)
        .find(|&i| char_class(text.char(i)) != CharClass::Whitespace)
        .unwrap_or(end)
}

/// Index of the last real line (ignores the empty line after a trailing
/// line ending, unless it is the only line).
pub fn last_line(text: &Rope) -> usize {
    let n = text.len_lines();
    if n > 1 && text.line_to_char(n - 1) == text.len_chars() {
        n - 2
    } else {
        n - 1
    }
}

/// True when `pos` lies strictly between the `\r` and `\n` of a CRLF pair.
pub fn inside_crlf(text: &Rope, pos: usize) -> bool {
    pos > 0 && pos < text.len_chars() && text.char(pos - 1) == '\r' && text.char(pos) == '\n'
}

/// Char index of 0-based `row` and byte column `col` (excluding the line
/// ending). The row clamps to the last line, the column to the line text.
pub fn pos_to_char(text: &Rope, row: usize, col: usize) -> Result<usize, String> {
    let (ch, exact) = col_char(text, row, col);
    if !exact {
        let row = row.min(text.len_lines() - 1);
        return Err(format!("column {col} is inside a character on row {row}"));
    }
    Ok(ch)
}

/// `pos_to_char`, but a column inside a character rounds up to the next
/// character instead of failing.
pub fn pos_to_char_round_up(text: &Rope, row: usize, col: usize) -> usize {
    let (ch, exact) = col_char(text, row, col);
    if exact { ch } else { ch + 1 }
}

/// The char holding byte column `col` of `row` (both clamped), and whether
/// `col` is that char's first byte.
fn col_char(text: &Rope, row: usize, col: usize) -> (usize, bool) {
    let row = row.min(text.len_lines() - 1);
    let start_byte = text.char_to_byte(line_start(text, row));
    let byte = start_byte + col.min(text.char_to_byte(line_end(text, row)) - start_byte);
    let ch = text.byte_to_char(byte);
    (ch, text.char_to_byte(ch) == byte)
}

/// Line `row` without its line ending; out of range gives "".
pub fn line_without_eol(text: &Rope, row: usize) -> String {
    if row >= text.len_lines() {
        return String::new();
    }
    text.slice(line_start(text, row)..line_end(text, row))
        .to_string()
}

/// `(row, byte column)` of a char index. A char inside a line ending maps to
/// the end of the line text.
pub fn char_to_pos(text: &Rope, ch: usize) -> (usize, usize) {
    let ch = ch.min(text.len_chars());
    let row = text.char_to_line(ch);
    let start = line_start(text, row);
    let at = ch.min(line_end(text, row));
    (row, text.char_to_byte(at) - text.char_to_byte(start))
}

/// Treats every CRLF pair as one unit: no range edge or gap may fall between
/// `\r` and `\n`. Range starts and gaps snap before the `\r`, range ends
/// snap past the `\n`.
pub fn crlf_safe(text: &Rope, sel: Selection) -> Selection {
    sel.transform(|r| {
        if r.is_empty() {
            let p = r.head - usize::from(inside_crlf(text, r.head));
            return Range::new(p, p);
        }
        let from = r.from() - usize::from(inside_crlf(text, r.from()));
        let to = r.to() + usize::from(inside_crlf(text, r.to()));
        if r.head > r.anchor {
            Range::new(from, to)
        } else {
            Range::new(to, from)
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ropey::Rope;
    #[test]
    fn pos_roundtrip_multibyte_crlf() {
        let r = Rope::from("aé\r\nxy");
        assert_eq!(pos_to_char(&r, 0, 3), Ok(2));
        assert!(pos_to_char(&r, 0, 2).is_err());
        assert_eq!(pos_to_char(&r, 1, 0), Ok(4));
        assert_eq!(pos_to_char(&r, 0, 99), Ok(2));
        assert_eq!(pos_to_char_round_up(&r, 0, 2), 2);
        assert_eq!(pos_to_char_round_up(&r, 0, 1), 1);
        assert_eq!(pos_to_char_round_up(&r, 9, 99), 6);
        let l = Rope::from("a\rb\r\nc");
        let lines: Vec<_> = (0..4).map(|i| line_without_eol(&l, i)).collect();
        assert_eq!(lines, ["a", "b", "c", ""]);
        assert_eq!(char_to_pos(&r, 3), (0, 3));
        assert_eq!(char_to_pos(&r, 5), (1, 1));
    }
    #[test]
    fn char_classes() {
        assert_eq!(char_class('a'), CharClass::Word);
        assert_eq!(char_class('_'), CharClass::Word);
        assert_eq!(char_class('.'), CharClass::Punctuation);
        assert_eq!(char_class(' '), CharClass::Whitespace);
        assert_eq!(char_class('\n'), CharClass::Eol);
        assert_eq!(long_class('.'), CharClass::Word);
    }
    #[test]
    fn crlf_safe_snaps_edges() {
        let t = Rope::from("ab\r\ncd");
        let one = |a, h| crlf_safe(&t, Selection::single(Range::new(a, h))).primary();
        assert_eq!(one(2, 3), Range::new(2, 4));
        assert_eq!(one(3, 4), Range::new(2, 4));
        assert_eq!(one(4, 2), Range::new(4, 2));
        assert_eq!(one(3, 3), Range::new(2, 2));
        assert_eq!(one(0, 1), Range::new(0, 1));
    }
    #[test]
    fn line_helpers() {
        let t = Rope::from("ab\n  cd\r\nx");
        assert_eq!(line_end(&t, 0), 2);
        assert_eq!(line_end(&t, 1), 7);
        assert_eq!(line_end(&t, 2), 10);
        assert_eq!(first_non_ws(&t, 1), 5);
        assert_eq!(last_line(&t), 2);
        assert_eq!(last_line(&Rope::from("a\nb\n")), 1);
    }
    #[test]
    fn form_feed_does_not_break_line() {
        let t = Rope::from("a\x0Cb\u{2028}c\n");
        assert_eq!(t.len_lines(), 2);
        assert_eq!(line_end(&t, 0), 5);
    }
    #[test]
    fn lone_cr_breaks_line() {
        let t = Rope::from("a\rb");
        assert_eq!(t.len_lines(), 2);
        assert_eq!(line_end(&t, 0), 1);
    }
}
