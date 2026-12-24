//! A buffer's changelist: the selections its recent changes left, for
//! `g;` / `g,` (vim's changelist, kept per buffer).

use ropey::Rope;

use crate::core::changeset::ChangeSet;
use crate::core::selection::Selection;

pub const MAX_CHANGES: usize = 100;

/// vim's merge distance: a change on the newest entry's line within this
/// many columns replaces it instead of adding one.
const MERGE_COLUMNS: usize = 80;

#[derive(Clone, Debug, Default)]
pub struct Changelist {
    entries: Vec<Selection>,
    /// The entry `g;`/`g,` last went to; `entries.len()` after a change.
    idx: usize,
}

impl Changelist {
    /// Records the selection a change left in `text` (the text after it).
    pub fn push(&mut self, text: &Rope, sel: Selection) {
        let at = sel.primary().cursor().min(text.len_chars());
        let merge = self.entries.last().is_some_and(|last| {
            let prev = last.primary().cursor().min(text.len_chars());
            text.char_to_line(prev) == text.char_to_line(at) && prev.abs_diff(at) < MERGE_COLUMNS
        });
        if merge {
            *self.entries.last_mut().expect("checked") = sel;
        } else {
            self.entries.push(sel);
            if self.entries.len() > MAX_CHANGES {
                self.entries.remove(0);
            }
        }
        self.idx = self.entries.len();
    }

    /// Maps every entry through `cs`.
    pub fn map(&mut self, cs: &ChangeSet) {
        for sel in &mut self.entries {
            *sel = cs.map_selection(sel);
        }
    }

    /// `count` entries older (`g;`) or newer (`g,`), stopping at the ends;
    /// `None` when already at that end.
    pub fn step(&mut self, older: bool, count: usize) -> Option<Selection> {
        let n = self.entries.len();
        self.idx = if older {
            if self.idx == 0 {
                return None;
            }
            self.idx.saturating_sub(count)
        } else {
            if self.idx + 1 >= n {
                return None;
            }
            (self.idx + count).min(n - 1)
        };
        self.entries.get(self.idx).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::selection::Range;

    fn at(pos: usize) -> Selection {
        Selection::single(Range::new(pos, pos + 1))
    }

    #[test]
    fn merges_on_a_line_and_steps_with_counts() {
        let text = Rope::from_str("aaaa\nbbbb\ncccc\n");
        let mut c = Changelist::default();
        c.push(&text, at(0));
        c.push(&text, at(2)); // same line: replaces the first
        c.push(&text, at(5));
        c.push(&text, at(10));
        assert_eq!(c.entries.len(), 3);
        assert_eq!(c.step(true, 1), Some(at(10)));
        assert_eq!(c.step(true, 5), Some(at(2)));
        assert_eq!(c.step(true, 1), None);
        assert_eq!(c.step(false, 1), Some(at(5)));
        assert_eq!(c.step(false, 9), Some(at(10)));
        assert_eq!(c.step(false, 1), None);
    }

    #[test]
    fn caps_and_maps() {
        let mut text = Rope::from_str(&"x\n".repeat(200));
        let mut c = Changelist::default();
        for line in 0..150 {
            c.push(&text, at(line * 2));
        }
        assert_eq!(c.entries.len(), MAX_CHANGES);
        assert_eq!(c.entries[0], at(100));
        let cs = ChangeSet::from_changes(text.len_chars(), [(0, 0, Some("yy".into()))]);
        c.map(&cs);
        cs.apply(&mut text);
        assert_eq!(c.entries[0], at(102));
    }
}
