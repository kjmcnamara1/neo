use regex::{Regex, RegexBuilder};
use ropey::Rope;

use crate::core::selection::Range;

/// Whether `pattern` matches case-insensitively under `ignorecase` /
/// `smartcase`: always when `ignorecase` is off it's sensitive, and
/// with `smartcase` an uppercase letter in the pattern forces sensitive.
pub fn insensitive(pattern: &str, ignorecase: bool, smartcase: bool) -> bool {
    ignorecase && (!smartcase || !pattern.chars().any(char::is_uppercase))
}

/// Compile `pattern` with the given case sensitivity.
pub fn build(pattern: &str, insensitive: bool) -> Result<Regex, regex::Error> {
    RegexBuilder::new(pattern)
        .case_insensitive(insensitive)
        .build()
}

/// Compile `pattern` under `ignorecase` / `smartcase`.
pub fn regex(pattern: &str, ignorecase: bool, smartcase: bool) -> Result<Regex, regex::Error> {
    build(pattern, insensitive(pattern, ignorecase, smartcase))
}

/// Regex search over the buffer. Returns the match (char indices) and whether
/// the search wrapped around. Forward finds the first match starting after
/// `from`; backward the last match starting before `from`. Empty matches are
/// skipped.
pub fn find(
    text: &Rope,
    pattern: &str,
    from: usize,
    forward: bool,
    ignorecase: bool,
    smartcase: bool,
) -> Result<Option<(Range, bool)>, regex::Error> {
    let re = regex(pattern, ignorecase, smartcase)?;
    let haystack = text.to_string();
    let mut matches = re
        .find_iter(&haystack)
        .filter(|m| m.start() != m.end())
        .map(|m| (m.start(), m.end()));
    let to_range = |(s, e): (usize, usize)| Range::new(text.byte_to_char(s), text.byte_to_char(e));
    if forward {
        let mut first = None;
        for m in matches {
            let r = to_range(m);
            if r.anchor > from {
                return Ok(Some((r, false)));
            }
            first.get_or_insert(r);
        }
        Ok(first.map(|r| (r, true)))
    } else {
        let mut last = None;
        let mut before = None;
        for m in matches.by_ref() {
            let r = to_range(m);
            if r.anchor < from {
                before = Some(r);
            }
            last = Some(r);
        }
        Ok(match before {
            Some(r) => Some((r, false)),
            None => last.map(|r| (r, true)),
        })
    }
}

/// The non-empty matches of `re` overlapping the chars `chars` (char
/// indices). Only the lines holding `chars` are searched, so `^` also
/// matches at the first of them.
pub fn matches_in(text: &Rope, re: &Regex, chars: std::ops::Range<usize>) -> Vec<Range> {
    let len = text.len_chars();
    let (start, end) = (chars.start.min(len), chars.end.min(len));
    let first = text.char_to_line(start);
    let last = text.char_to_line(end);
    let from = text.line_to_char(first);
    let to = if last + 1 < text.len_lines() {
        text.line_to_char(last + 1)
    } else {
        len
    };
    let slice = text.slice(from..to);
    let hay = slice.to_string();
    re.find_iter(&hay)
        .filter(|m| m.start() != m.end())
        .map(|m| {
            Range::new(
                from + slice.byte_to_char(m.start()),
                from + slice.byte_to_char(m.end()),
            )
        })
        .filter(|r| r.from() < end.max(start + 1) && r.to() > start)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_in_overlapping_range_only() {
        let t = Rope::from("ab x\nab äab\nab");
        let re = Regex::new("ab|x*").unwrap();
        // Line 1 is chars 5..12: "ab äab".
        assert_eq!(
            matches_in(&t, &re, 5..12),
            vec![Range::new(5, 7), Range::new(9, 11)]
        );
        assert_eq!(matches_in(&t, &re, 6..8), vec![Range::new(5, 7)]);
    }

    #[test]
    fn search_forward_backward_wrap() {
        let t = Rope::from("x ab ab");
        assert_eq!(
            find(&t, "ab", 0, true, false, false).unwrap(),
            Some((Range::new(2, 4), false))
        );
        assert_eq!(
            find(&t, "ab", 5, true, false, false).unwrap(),
            Some((Range::new(2, 4), true))
        );
        assert_eq!(
            find(&t, "ab", 5, false, false, false).unwrap(),
            Some((Range::new(2, 4), false))
        );
        assert_eq!(find(&t, "zz", 0, true, false, false).unwrap(), None);
        assert!(find(&t, "(", 0, true, false, false).is_err());
    }

    #[test]
    fn search_multibyte_char_offsets() {
        assert_eq!(
            find(&Rope::from("ä界 ab"), "ab", 0, true, false, false)
                .unwrap()
                .unwrap()
                .0,
            Range::new(3, 5)
        );
    }

    #[test]
    fn smart_case() {
        let t = Rope::from("Ab aB ab AB");
        let all = |p: &str, ic: bool, sc: bool| {
            matches_in(&t, &regex(p, ic, sc).unwrap(), 0..t.len_chars()).len()
        };
        assert_eq!(all("ab", true, true), 4);
        assert_eq!(all("Ab", true, true), 1);
        assert_eq!(all("ab", true, false), 4);
        assert_eq!(all("ab", false, true), 1);
        assert_eq!(all("Ab", false, false), 1);
    }
}
