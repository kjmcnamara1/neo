//! A floating box of text near the cursor (hover docs). Any key closes it.

use crate::core::visual::layout_line;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Popup {
    pub lines: Vec<String>,
    /// Chars of one line drawn emphasized (the active parameter).
    pub emphasis: Option<(usize, std::ops::Range<usize>)>,
    /// Each line starts with a highlight group name, drawn in that group
    /// (`:inspect`).
    pub groups: bool,
}

impl Popup {
    pub fn new(lines: Vec<String>) -> Popup {
        Popup {
            lines,
            emphasis: None,
            groups: false,
        }
    }
}

/// Markdown as plain lines: code fence lines go, heading markers
/// (`### `) go, a rule (`---`, `***`, `___`) becomes a blank line,
/// backslash escapes of punctuation are undone, runs of blank lines become
/// one, and blank lines at either end are dropped. Inline code and
/// emphasis stay as typed.
pub fn markdown_to_lines(md: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut in_code = false;
    for line in md.lines() {
        let line = line.trim_end();
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_code = !in_code;
            continue;
        }
        let line = if in_code {
            line.to_string()
        } else if is_rule(trimmed) {
            String::new()
        } else {
            unescape(strip_heading(line))
        };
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

/// `---`, `***` or `___` (three or more, spaces allowed).
fn is_rule(line: &str) -> bool {
    let chars: Vec<char> = line.chars().filter(|c| *c != ' ').collect();
    chars.len() >= 3 && ['-', '*', '_'].iter().any(|r| chars.iter().all(|c| c == r))
}

/// `## Title` → `Title` (an ATX heading: 1–6 `#` then a space).
fn strip_heading(line: &str) -> &str {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    match line[hashes..].strip_prefix(' ') {
        Some(rest) if (1..=6).contains(&hashes) => rest,
        _ => line,
    }
}

/// `\_` → `_` for ASCII punctuation, as markdown renders it.
fn unescape(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\'
            && let Some(&n) = chars.peek()
            && n.is_ascii_punctuation()
        {
            out.push(n);
            chars.next();
            continue;
        }
        out.push(c);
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
            ["fn foo(x: i32)", "", "Does    things."]
        );
    }

    #[test]
    fn headings_rules_and_escapes() {
        let md = "### function `add`\n\n---\n→ `int`\n\nsnake\\_case \\# not a heading\n```c\n# define X\n---\n```\n#nospace";
        assert_eq!(
            markdown_to_lines(md),
            [
                "function `add`",
                "",
                "→ `int`",
                "",
                "snake_case # not a heading",
                "# define X",
                "---",
                "#nospace"
            ]
        );
    }

    #[test]
    fn wrap_by_cell_width() {
        assert_eq!(wrap("abcdef", 4), ["abcd", "ef"]);
        assert_eq!(wrap("a界b", 2), ["a", "界", "b"]);
        assert_eq!(wrap("", 4), [""]);
    }
}
