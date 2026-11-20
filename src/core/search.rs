use regex::Regex;
use ropey::Rope;

use crate::core::selection::Range;

/// Regex search over the buffer. Returns the match (char indices) and whether
/// the search wrapped around. Forward finds the first match starting after
/// `from`; backward the last match starting before `from`. Empty matches are
/// skipped.
pub fn find(
    text: &Rope,
    pattern: &str,
    from: usize,
    forward: bool,
) -> Result<Option<(Range, bool)>, regex::Error> {
    let re = Regex::new(pattern)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_forward_backward_wrap() {
        let t = Rope::from("x ab ab");
        assert_eq!(
            find(&t, "ab", 0, true).unwrap(),
            Some((Range::new(2, 4), false))
        );
        assert_eq!(
            find(&t, "ab", 5, true).unwrap(),
            Some((Range::new(2, 4), true))
        );
        assert_eq!(
            find(&t, "ab", 5, false).unwrap(),
            Some((Range::new(2, 4), false))
        );
        assert_eq!(find(&t, "zz", 0, true).unwrap(), None);
        assert!(find(&t, "(", 0, true).is_err());
    }

    #[test]
    fn search_multibyte_char_offsets() {
        assert_eq!(
            find(&Rope::from("ä界 ab"), "ab", 0, true)
                .unwrap()
                .unwrap()
                .0,
            Range::new(3, 5)
        );
    }
}
