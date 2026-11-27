//! LSP positions (line, column in the negotiated encoding) and char
//! indices. ropey's lines (LF, CR, CRLF) are exactly LSP's lines.

use ropey::Rope;
use serde::{Deserialize, Serialize};

use crate::core::changeset::{ChangeSet, Operation};
use crate::core::text::line_end;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    #[default]
    Utf16,
    Utf32,
}

impl Encoding {
    /// The server's `positionEncoding`; anything unknown is UTF-16, the
    /// protocol's default.
    pub fn from_name(name: Option<&str>) -> Encoding {
        match name {
            Some("utf-8") => Encoding::Utf8,
            Some("utf-32") => Encoding::Utf32,
            _ => Encoding::Utf16,
        }
    }

    fn units(self, c: char) -> u32 {
        match self {
            Encoding::Utf8 => c.len_utf8() as u32,
            Encoding::Utf16 => c.len_utf16() as u32,
            Encoding::Utf32 => 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Position {
    pub line: u32,
    pub character: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LspRange {
    pub start: Position,
    pub end: Position,
}

/// One `TextDocumentContentChangeEvent`: a range edit, or the whole text
/// when `range` is `None`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ContentChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub range: Option<LspRange>,
    pub text: String,
}

/// The position of char `ch`. A char inside a line break maps to the
/// line's end.
pub fn char_to_position(text: &Rope, ch: usize, enc: Encoding) -> Position {
    let ch = ch.min(text.len_chars());
    let line = text.char_to_line(ch);
    let start = text.line_to_char(line);
    let at = ch.min(line_end(text, line));
    let character = text.slice(start..at).chars().map(|c| enc.units(c)).sum();
    Position {
        line: line as u32,
        character,
    }
}

/// The char at `pos`, clamped: a line past the end is the text's end, a
/// column past the line's end is the line's end, and a column inside a
/// char is that char's start.
pub fn position_to_char(text: &Rope, pos: Position, enc: Encoding) -> usize {
    let line = pos.line as usize;
    if line >= text.len_lines() {
        return text.len_chars();
    }
    let start = text.line_to_char(line);
    let end = line_end(text, line);
    let mut units = 0;
    for (i, c) in text.slice(start..end).chars().enumerate() {
        let next = units + enc.units(c);
        if next > pos.character {
            return start + i;
        }
        units = next;
    }
    end
}

pub fn range_to_chars(text: &Rope, r: LspRange, enc: Encoding) -> std::ops::Range<usize> {
    let a = position_to_char(text, r.start, enc);
    let b = position_to_char(text, r.end, enc);
    a.min(b)..a.max(b)
}

pub fn chars_to_range(text: &Rope, r: std::ops::Range<usize>, enc: Encoding) -> LspRange {
    LspRange {
        start: char_to_position(text, r.start, enc),
        end: char_to_position(text, r.end, enc),
    }
}

/// The incremental changes `cs` makes to `old`, in order: each change's
/// range is in the text left by the changes before it. An insert followed
/// by a delete (a replacement) is one change.
pub fn content_changes(old: &Rope, cs: &ChangeSet, enc: Encoding) -> Vec<ContentChange> {
    let mut text = old.clone();
    let mut out = Vec::new();
    let mut pos = 0;
    let mut ops = cs.ops().iter().peekable();
    while let Some(op) = ops.next() {
        match op {
            Operation::Retain(n) => pos += n,
            Operation::Insert(s) => {
                let deleted = match ops.peek() {
                    Some(Operation::Delete(n)) => {
                        let n = *n;
                        ops.next();
                        n
                    }
                    _ => 0,
                };
                out.push(ContentChange {
                    range: Some(chars_to_range(&text, pos..pos + deleted, enc)),
                    text: s.clone(),
                });
                text.remove(pos..pos + deleted);
                text.insert(pos, s);
                pos += s.chars().count();
            }
            Operation::Delete(n) => {
                out.push(ContentChange {
                    range: Some(chars_to_range(&text, pos..pos + n, enc)),
                    text: String::new(),
                });
                text.remove(pos..pos + n);
            }
        }
    }
    out
}

/// A server's `TextEdit[]` as one change to `text`. Edits are applied
/// in start order (equal starts keep the server's order); overlapping
/// edits are an error.
pub fn text_edits(
    text: &Rope,
    edits: &serde_json::Value,
    enc: Encoding,
) -> Result<ChangeSet, String> {
    let list = match edits {
        serde_json::Value::Null => return Ok(ChangeSet::new(text.len_chars())),
        serde_json::Value::Array(list) => list,
        _ => return Err("edits are not a list".to_string()),
    };
    let mut changes: Vec<(usize, usize, String)> = Vec::with_capacity(list.len());
    for e in list {
        let range: LspRange = e
            .get("range")
            .cloned()
            .and_then(|r| serde_json::from_value(r).ok())
            .ok_or("edit without a range")?;
        let new = e
            .get("newText")
            .and_then(serde_json::Value::as_str)
            .ok_or("edit without newText")?;
        let r = range_to_chars(text, range, enc);
        changes.push((r.start, r.end, new.to_string()));
    }
    changes.sort_by_key(|c| c.0);
    if changes.windows(2).any(|w| w[0].1 > w[1].0) {
        return Err("overlapping edits".to_string());
    }
    Ok(ChangeSet::from_changes(
        text.len_chars(),
        changes.into_iter().map(|(a, b, t)| (a, b, Some(t))),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(line: u32, character: u32) -> Position {
        Position { line, character }
    }

    #[test]
    fn columns_in_each_encoding() {
        let t = Rope::from("aé😀b\nx");
        // a=1 char, é=2 bytes/1 unit, 😀=4 bytes/2 units/1 scalar.
        let b = 3; // char index of `b`
        assert_eq!(char_to_position(&t, b, Encoding::Utf8), p(0, 7));
        assert_eq!(char_to_position(&t, b, Encoding::Utf16), p(0, 4));
        assert_eq!(char_to_position(&t, b, Encoding::Utf32), p(0, 3));
        for enc in [Encoding::Utf8, Encoding::Utf16, Encoding::Utf32] {
            let pos = char_to_position(&t, b, enc);
            assert_eq!(position_to_char(&t, pos, enc), b);
        }
        // Inside the surrogate pair: the emoji's start.
        assert_eq!(position_to_char(&t, p(0, 3), Encoding::Utf16), 2);
    }

    #[test]
    fn crlf_and_past_end_clamp() {
        let t = Rope::from("ab\r\ncd");
        assert_eq!(position_to_char(&t, p(0, 99), Encoding::Utf16), 2);
        assert_eq!(char_to_position(&t, 3, Encoding::Utf16), p(0, 2));
        assert_eq!(position_to_char(&t, p(1, 1), Encoding::Utf16), 5);
        assert_eq!(position_to_char(&t, p(9, 0), Encoding::Utf16), 6);
        assert_eq!(char_to_position(&t, 6, Encoding::Utf16), p(1, 2));
    }

    #[test]
    fn lone_cr_is_a_line_break() {
        let t = Rope::from("a\rb");
        assert_eq!(char_to_position(&t, 2, Encoding::Utf16), p(1, 0));
    }

    /// Applies `changes` to `s` the way a server does.
    fn replay(s: &str, changes: &[ContentChange]) -> String {
        let mut t = Rope::from(s);
        for c in changes {
            let r = range_to_chars(&t, c.range.unwrap(), Encoding::Utf16);
            t.remove(r.clone());
            t.insert(r.start, &c.text);
        }
        t.to_string()
    }

    #[test]
    fn changes_replay_to_the_new_text() {
        let old = Rope::from("fn é() {\r\n    x\n}\n");
        let cs = ChangeSet::from_changes(
            old.len_chars(),
            [
                (0, 2, Some("pub fn".to_string())),
                (3, 3, Some("😀".to_string())),
                (10, 15, None),
                (17, 17, Some("// end\n".to_string())),
            ],
        );
        let changes = content_changes(&old, &cs, Encoding::Utf16);
        let mut new = old.clone();
        cs.apply(&mut new);
        assert_eq!(replay(&old.to_string(), &changes), new.to_string());
        // The first is one replacement, not an insert plus a delete.
        assert_eq!(changes[0].text, "pub fn");
        assert_eq!(changes[0].range.unwrap().end, p(0, 2));
    }

    #[test]
    fn text_edits_apply_in_order() {
        let t = Rope::from("fn  a(){\n}\n");
        let edits = serde_json::json!([
            {"range": {"start": {"line": 0, "character": 8}, "end": {"line": 1, "character": 0}}, "newText": "\n    x\n"},
            {"range": {"start": {"line": 0, "character": 2}, "end": {"line": 0, "character": 4}}, "newText": " "},
        ]);
        let cs = text_edits(&t, &edits, Encoding::Utf16).unwrap();
        let mut new = t.clone();
        cs.apply(&mut new);
        assert_eq!(new.to_string(), "fn a(){\n    x\n}\n");
        let overlap = serde_json::json!([
            {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}}, "newText": ""},
            {"range": {"start": {"line": 0, "character": 2}, "end": {"line": 0, "character": 4}}, "newText": ""},
        ]);
        assert!(text_edits(&t, &overlap, Encoding::Utf16).is_err());
        assert!(
            text_edits(&t, &serde_json::Value::Null, Encoding::Utf16)
                .unwrap()
                .is_identity()
        );
    }
}
