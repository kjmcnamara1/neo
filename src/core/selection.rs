use serde::{Deserialize, Serialize};

/// A selection range over char indices. `end` bound is exclusive; a range
/// with `head > anchor` is forward, `head < anchor` backward.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Range {
    pub anchor: usize,
    pub head: usize,
}

impl Range {
    pub fn new(anchor: usize, head: usize) -> Range {
        Range { anchor, head }
    }

    pub fn from(&self) -> usize {
        self.anchor.min(self.head)
    }

    pub fn to(&self) -> usize {
        self.anchor.max(self.head)
    }

    pub fn len(&self) -> usize {
        self.to() - self.from()
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// The char index the cursor sits on.
    pub fn cursor(&self) -> usize {
        if self.head > self.anchor {
            self.head - 1
        } else {
            self.head
        }
    }

    /// A one-char range at `pos`, or the virtual EOF cell past the end.
    pub fn point(pos: usize, len_chars: usize) -> Range {
        if pos < len_chars {
            Range::new(pos, pos + 1)
        } else {
            Range::new(len_chars, len_chars)
        }
    }

    pub fn put_cursor(self, pos: usize, len_chars: usize, extend: bool) -> Range {
        if !extend {
            return Range::point(pos, len_chars);
        }
        let mut anchor = self.anchor;
        if self.anchor < self.head && pos < self.anchor {
            // forward -> backward: keep the old anchor char selected
            anchor += 1;
        } else if self.anchor > self.head && pos >= self.anchor {
            // backward -> forward
            anchor -= 1;
        }
        let head = if pos >= anchor {
            (pos + 1).min(len_chars)
        } else {
            pos
        };
        Range::new(anchor, head)
    }

    pub fn flip(self) -> Range {
        Range::new(self.head, self.anchor)
    }
}

/// One or more ranges, one of which is primary. Always non-empty, sorted
/// and non-overlapping.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    ranges: Vec<Range>,
    primary: usize,
}

impl Selection {
    pub fn single(range: Range) -> Selection {
        Selection {
            ranges: vec![range],
            primary: 0,
        }
    }

    pub fn new(ranges: Vec<Range>, primary: usize) -> Selection {
        if ranges.is_empty() {
            return Selection::single(Range::new(0, 0));
        }
        let primary = primary.min(ranges.len() - 1);
        Selection::normalize(ranges, primary)
    }

    pub fn ranges(&self) -> &[Range] {
        &self.ranges
    }

    pub fn primary(&self) -> Range {
        self.ranges[self.primary]
    }

    pub fn primary_index(&self) -> usize {
        self.primary
    }

    pub fn transform(self, mut f: impl FnMut(Range) -> Range) -> Selection {
        let primary = self.primary;
        let ranges = self.ranges.into_iter().map(&mut f).collect();
        Selection::normalize(ranges, primary)
    }

    pub fn push(mut self, range: Range) -> Selection {
        self.ranges.push(range);
        let primary = self.ranges.len() - 1;
        Selection::normalize(self.ranges, primary)
    }

    /// The primary range swapped for `range`; the others stay.
    pub fn replace_primary(mut self, range: Range) -> Selection {
        let primary = self.primary;
        self.ranges[primary] = range;
        Selection::normalize(self.ranges, primary)
    }

    pub fn remove(mut self, idx: usize) -> Selection {
        if self.ranges.len() <= 1 || idx >= self.ranges.len() {
            return self;
        }
        self.ranges.remove(idx);
        if idx < self.primary {
            self.primary -= 1;
        }
        self.primary = self.primary.min(self.ranges.len() - 1);
        self
    }

    pub fn keep_primary(self) -> Selection {
        Selection::single(self.primary())
    }

    pub fn clamp(self, len_chars: usize) -> Selection {
        self.transform(|r| Range::new(r.anchor.min(len_chars), r.head.min(len_chars)))
    }

    fn normalize(ranges: Vec<Range>, primary: usize) -> Selection {
        let mut order: Vec<usize> = (0..ranges.len()).collect();
        order.sort_by_key(|&i| ranges[i].from()); // stable
        // (from, to, backward, contains_primary)
        let mut groups: Vec<(usize, usize, bool, bool)> = Vec::new();
        for i in order {
            let r = ranges[i];
            let backward = r.head < r.anchor;
            if let Some(g) = groups.last_mut() {
                let identical_collapsed = r.is_empty() && g.0 == g.1 && g.0 == r.from();
                if g.1 > r.from() || identical_collapsed {
                    g.1 = g.1.max(r.to());
                    if i == primary {
                        g.2 = backward;
                        g.3 = true;
                    }
                    continue;
                }
            }
            groups.push((r.from(), r.to(), backward, i == primary));
        }
        let primary = groups.iter().position(|g| g.3).unwrap_or(0);
        let ranges = groups
            .into_iter()
            .map(|(from, to, backward, _)| {
                if backward {
                    Range::new(to, from)
                } else {
                    Range::new(from, to)
                }
            })
            .collect();
        Selection { ranges, primary }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursor_of_forward_and_backward() {
        assert_eq!(Range::new(2, 5).cursor(), 4);
        assert_eq!(Range::new(5, 2).cursor(), 2);
        assert_eq!(Range::new(3, 3).cursor(), 3);
    }
    #[test]
    fn point_clamps_to_virtual_eof() {
        assert_eq!(Range::point(2, 5), Range::new(2, 3));
        assert_eq!(Range::point(9, 5), Range::new(5, 5));
        assert_eq!(Range::point(0, 0), Range::new(0, 0));
    }
    #[test]
    fn put_cursor_extend_flips_keep_anchor_char() {
        assert_eq!(Range::new(4, 7).put_cursor(1, 10, true), Range::new(5, 1));
        assert_eq!(Range::new(5, 1).put_cursor(8, 10, true), Range::new(4, 9));
        assert_eq!(Range::new(4, 7).put_cursor(9, 10, true), Range::new(4, 10));
    }
    #[test]
    fn normalize_merges_overlaps_and_tracks_primary() {
        let s = Selection::new(
            vec![Range::new(5, 8), Range::new(0, 2), Range::new(7, 9)],
            2,
        );
        assert_eq!(s.ranges(), &[Range::new(0, 2), Range::new(5, 9)]);
        assert_eq!(s.primary(), Range::new(5, 9));
    }
    #[test]
    fn adjacent_ranges_do_not_merge() {
        assert_eq!(
            Selection::new(vec![Range::new(0, 2), Range::new(2, 4)], 0)
                .ranges()
                .len(),
            2
        );
    }
    #[test]
    fn remove_last_range_is_noop() {
        let s = Selection::single(Range::new(0, 1)).remove(0);
        assert_eq!(s.ranges().len(), 1);
    }
}
