use ropey::Rope;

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

fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r' | '\u{0B}' | '\u{0C}' | '\u{85}' | '\u{2028}' | '\u{2029}'
    )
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

#[cfg(test)]
mod tests {
    use super::*;
    use ropey::Rope;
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
    fn line_helpers() {
        let t = Rope::from("ab\n  cd\r\nx");
        assert_eq!(line_end(&t, 0), 2);
        assert_eq!(line_end(&t, 1), 7);
        assert_eq!(line_end(&t, 2), 10);
        assert_eq!(first_non_ws(&t, 1), 5);
        assert_eq!(last_line(&t), 2);
        assert_eq!(last_line(&Rope::from("a\nb\n")), 1);
    }
}
