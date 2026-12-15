//! A pane's jumplist: positions left by long jumps, for `ctrl-b` /
//! `ctrl-f`.

use crate::core::changeset::ChangeSet;
use crate::core::ids::BufferId;
use crate::core::selection::Selection;

pub const MAX_JUMPS: usize = 50;

pub type Jump = (BufferId, Selection);

/// `entries[..idx]` are behind the current position, `entries[idx..]`
/// ahead of it (after jumping back).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Jumplist {
    entries: Vec<Jump>,
    idx: usize,
    /// Where `' '` goes: the position the last jump left (swapped by it).
    alternate: Option<Jump>,
}

impl Jumplist {
    /// Records the position a jump leaves. Anything ahead is dropped.
    pub fn push(&mut self, jump: Jump) {
        self.alternate = Some(jump.clone());
        self.entries.truncate(self.idx);
        if self.entries.last() != Some(&jump) {
            self.entries.push(jump);
        }
        if self.entries.len() > MAX_JUMPS {
            self.entries.remove(0);
        }
        self.idx = self.entries.len();
    }

    /// The position before the current one. At the newest end, `current`
    /// is recorded first so `forward` can return to it.
    pub fn back(&mut self, current: Jump) -> Option<Jump> {
        if self.idx == 0 {
            return None;
        }
        if self.idx == self.entries.len() {
            self.entries.push(current);
        }
        self.idx -= 1;
        Some(self.entries[self.idx].clone())
    }

    pub fn alternate(&self) -> Option<&Jump> {
        self.alternate.as_ref()
    }

    pub fn set_alternate(&mut self, jump: Jump) {
        self.alternate = Some(jump);
    }

    /// All entries, oldest first (after a jump back, the ahead ones follow).
    pub fn entries(&self) -> &[Jump] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn forward(&mut self) -> Option<Jump> {
        if self.idx + 1 >= self.entries.len() {
            return None;
        }
        self.idx += 1;
        Some(self.entries[self.idx].clone())
    }

    /// Maps the selections of `buf`'s entries through `cs`.
    pub fn map(&mut self, buf: BufferId, cs: &ChangeSet) {
        for (b, sel) in self.entries.iter_mut().chain(&mut self.alternate) {
            if *b == buf {
                *sel = cs.map_selection(sel);
            }
        }
    }

    /// Whether an entry is in `buf`.
    pub fn contains(&self, buf: BufferId) -> bool {
        self.entries.iter().any(|(b, _)| *b == buf)
    }

    /// Drops the entries whose buffer `keep` rejects.
    pub fn retain(&mut self, keep: impl Fn(BufferId) -> bool) {
        let before = self.entries[..self.idx]
            .iter()
            .filter(|(b, _)| keep(*b))
            .count();
        self.entries.retain(|(b, _)| keep(*b));
        self.idx = before;
        if self.alternate.as_ref().is_some_and(|(b, _)| !keep(*b)) {
            self.alternate = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::selection::Range;

    fn j(b: u64, at: usize) -> Jump {
        (BufferId(b), Selection::single(Range::new(at, at + 1)))
    }

    #[test]
    fn back_and_forward() {
        let mut l = Jumplist::default();
        assert_eq!(l.back(j(1, 0)), None);
        l.push(j(1, 0));
        l.push(j(1, 5));
        assert_eq!(l.back(j(2, 3)), Some(j(1, 5)));
        assert_eq!(l.back(j(1, 5)), Some(j(1, 0)));
        assert_eq!(l.back(j(1, 0)), None);
        assert_eq!(l.forward(), Some(j(1, 5)));
        assert_eq!(l.forward(), Some(j(2, 3)));
        assert_eq!(l.forward(), None);
    }

    #[test]
    fn a_new_jump_drops_what_is_ahead() {
        let mut l = Jumplist::default();
        l.push(j(1, 0));
        l.push(j(1, 5));
        l.back(j(1, 9));
        l.back(j(1, 5));
        l.push(j(1, 0));
        assert_eq!(l.forward(), None);
        assert_eq!(l.back(j(1, 7)), Some(j(1, 0)));
    }

    #[test]
    fn capped_and_deduplicated() {
        let mut l = Jumplist::default();
        for i in 0..60 {
            l.push(j(1, i));
            l.push(j(1, i));
        }
        assert_eq!(l.entries.len(), MAX_JUMPS);
        assert_eq!(l.entries[0], j(1, 10));
    }

    #[test]
    fn map_and_retain() {
        let mut l = Jumplist::default();
        l.push(j(1, 4));
        l.push(j(2, 4));
        l.push(j(1, 8));
        let cs = ChangeSet::from_changes(20, [(0, 0, Some("ab".into()))]);
        l.map(BufferId(1), &cs);
        assert_eq!(l.entries[0], j(1, 6));
        assert_eq!(l.entries[1], j(2, 4));
        l.retain(|b| b != BufferId(2));
        assert_eq!(l.entries, vec![j(1, 6), j(1, 10)]);
        assert_eq!(l.idx, 2);
    }
}
