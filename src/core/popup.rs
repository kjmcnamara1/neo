//! A floating box of text near the cursor (hover docs). Any key closes it.

use crate::core::visual::layout_line;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Popup {
    pub lines: Vec<String>,
    /// Chars of one line drawn emphasized (the active parameter).
    pub emphasis: Option<(usize, std::ops::Range<usize>)>,
}

impl Popup {
    pub fn new(lines: Vec<String>) -> Popup {
        Popup {
            lines,
            emphasis: None,
        }
    }
}

/// Markdown as plain lines: code fence lines go, runs of blank lines
/// become one, and blank lines at either end are dropped.
pub fn markdown_to_lines(md: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in md.lines() {
        let line = line.trim_end();
        if line.trim_start().starts_with("```") {
            continue;
        }
        if line.is_empty() && out.last().is_none_or(|l| l.is_empty()) {
            continue;
        }
        out.push(line.replace('\t', "    "));
    }
    while out.last().is_some_and(|l| l.is_empty()) {
        out.pop();
    }
    out
}

/// `line` cut into pieces at most `width` cells wide (by glyph).
pub fn wrap(line: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    let (mut cur, mut cur_w) = (String::new(), 0);
    let chars: Vec<char> = line.chars().collect();
    for g in layout_line(line, 1) {
        if cur_w + g.width > width && !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
            cur_w = 0;
        }
        cur.extend(&chars[g.char_start..g.char_end]);
        cur_w += g.width;
    }
    out.push(cur);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_becomes_plain_lines() {
        let md = "\n```rust\nfn foo(x: i32)\n```\n\n\n---\n\nDoes\tthings.\n\n";
        assert_eq!(
            markdown_to_lines(md),
            ["fn foo(x: i32)", "", "---", "", "Does    things."]
        );
    }

    #[test]
    fn wrap_by_cell_width() {
        assert_eq!(wrap("abcdef", 4), ["abcd", "ef"]);
        assert_eq!(wrap("a界b", 2), ["a", "界", "b"]);
        assert_eq!(wrap("", 4), [""]);
    }
}
