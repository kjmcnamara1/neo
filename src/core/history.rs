//! Undo tree: every buffer's revision history. Revision 0 is the root.

use crate::core::changeset::ChangeSet;
use crate::core::selection::{Range, Selection};

struct Revision {
    parent: usize,
    last_child: Option<usize>,
    changes: ChangeSet,
    inversion: ChangeSet,
    selection_before: Selection,
    selection_after: Selection,
}

pub struct History {
    revisions: Vec<Revision>,
    current: usize,
}

impl Default for History {
    fn default() -> Self {
        Self::new()
    }
}

impl History {
    pub fn new() -> History {
        let sel = Selection::single(Range::new(0, 0));
        History {
            revisions: vec![Revision {
                parent: 0,
                last_child: None,
                changes: ChangeSet::default(),
                inversion: ChangeSet::default(),
                selection_before: sel.clone(),
                selection_after: sel,
            }],
            current: 0,
        }
    }

    pub fn current(&self) -> usize {
        self.current
    }

    pub fn commit(
        &mut self,
        changes: ChangeSet,
        inversion: ChangeSet,
        selection_before: Selection,
        selection_after: Selection,
    ) {
        let idx = self.revisions.len();
        self.revisions.push(Revision {
            parent: self.current,
            last_child: None,
            changes,
            inversion,
            selection_before,
            selection_after,
        });
        self.revisions[self.current].last_child = Some(idx);
        self.current = idx;
    }

    pub fn undo(&mut self) -> Option<(ChangeSet, Selection)> {
        if self.current == 0 {
            return None;
        }
        let rev = &self.revisions[self.current];
        let out = (rev.inversion.clone(), rev.selection_before.clone());
        self.current = rev.parent;
        Some(out)
    }

    pub fn redo(&mut self) -> Option<(ChangeSet, Selection)> {
        let child = self.revisions[self.current].last_child?;
        let rev = &self.revisions[child];
        let out = (rev.changes.clone(), rev.selection_after.clone());
        self.current = child;
        Some(out)
    }

    pub fn earlier(&mut self, n: usize) -> Option<(ChangeSet, Selection)> {
        self.jump(self.current.saturating_sub(n))
    }

    pub fn later(&mut self, n: usize) -> Option<(ChangeSet, Selection)> {
        let max = self.revisions.len() - 1;
        self.jump(self.current.saturating_add(n).min(max))
    }

    /// Walk from `current` up to the lowest common ancestor with `target`,
    /// then down to `target`, composing into one changeset. The root's empty
    /// changesets are never used: the walk never undoes or redoes into
    /// revision 0 as a step source/destination, so every composed step
    /// carries a correct document length.
    fn jump(&mut self, target: usize) -> Option<(ChangeSet, Selection)> {
        if target == self.current {
            return None;
        }
        let depth = |mut i: usize| {
            let mut d = 0;
            while i != 0 {
                i = self.revisions[i].parent;
                d += 1;
            }
            d
        };
        let (mut a, mut b) = (self.current, target);
        let (mut da, mut db) = (depth(a), depth(b));
        let mut up = Vec::new();
        let mut down = Vec::new();
        while da > db {
            up.push(a);
            a = self.revisions[a].parent;
            da -= 1;
        }
        while db > da {
            down.push(b);
            b = self.revisions[b].parent;
            db -= 1;
        }
        while a != b {
            up.push(a);
            down.push(b);
            a = self.revisions[a].parent;
            b = self.revisions[b].parent;
        }
        down.reverse();

        let mut composed: Option<ChangeSet> = None;
        let mut sel = None;
        let steps = up
            .iter()
            .map(|&i| {
                (
                    &self.revisions[i].inversion,
                    &self.revisions[i].selection_before,
                )
            })
            .chain(down.iter().map(|&i| {
                (
                    &self.revisions[i].changes,
                    &self.revisions[i].selection_after,
                )
            }));
        for (cs, s) in steps {
            composed = Some(match composed {
                None => cs.clone(),
                Some(c) => c.compose(cs.clone()),
            });
            sel = Some(s.clone());
        }
        self.current = target;
        Some((composed?, sel?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ropey::Rope;

    fn edit(h: &mut History, t: &mut Rope, from: usize, to: usize, text: &str) {
        let cs = ChangeSet::from_changes(t.len_chars(), [(from, to, Some(text.to_string()))]);
        let inv = cs.invert(t);
        cs.apply(t);
        let sel = Selection::single(Range::new(0, 0));
        h.commit(cs, inv, sel.clone(), sel);
    }

    fn undo_apply(h: &mut History, t: &mut Rope) {
        h.undo().unwrap().0.apply(t);
    }
    fn redo_apply(h: &mut History, t: &mut Rope) {
        h.redo().unwrap().0.apply(t);
    }

    fn branched() -> (History, Rope) {
        let mut h = History::new();
        let mut t = Rope::from("x");
        edit(&mut h, &mut t, 1, 1, "A");
        undo_apply(&mut h, &mut t);
        edit(&mut h, &mut t, 1, 1, "B");
        (h, t)
    }

    #[test]
    fn undo_redo_linear() {
        let mut h = History::new();
        let mut t = Rope::from("a");
        edit(&mut h, &mut t, 1, 1, "b");
        edit(&mut h, &mut t, 2, 2, "c");
        let (cs, _) = h.undo().unwrap();
        cs.apply(&mut t);
        assert_eq!(t.to_string(), "ab");
        let (cs, _) = h.redo().unwrap();
        cs.apply(&mut t);
        assert_eq!(t.to_string(), "abc");
        assert!(h.redo().is_none());
    }

    #[test]
    fn undo_at_root_is_none() {
        assert!(History::new().undo().is_none());
    }

    #[test]
    fn branch_redo_follows_last_child() {
        let (mut h, mut t) = branched();
        undo_apply(&mut h, &mut t);
        assert_eq!(t.to_string(), "x");
        redo_apply(&mut h, &mut t);
        assert_eq!(t.to_string(), "xB");
    }

    #[test]
    fn earlier_later_cross_branches() {
        let (mut h, mut t) = branched();
        let (cs, _) = h.earlier(1).unwrap();
        cs.apply(&mut t);
        assert_eq!(t.to_string(), "xA");
        assert_eq!(h.current(), 1);
        let (cs, _) = h.later(1).unwrap();
        cs.apply(&mut t);
        assert_eq!(t.to_string(), "xB");
        assert!(h.later(5).is_none());
    }

    #[test]
    fn earlier_clamps_to_root_and_composes_many() {
        let mut h = History::new();
        let mut t = Rope::from("a");
        edit(&mut h, &mut t, 1, 1, "b");
        edit(&mut h, &mut t, 2, 2, "c");
        h.earlier(10).unwrap().0.apply(&mut t);
        assert_eq!(t.to_string(), "a");
        assert_eq!(h.current(), 0);
        h.later(10).unwrap().0.apply(&mut t);
        assert_eq!(t.to_string(), "abc");
    }

    #[test]
    fn undo_restores_selection_before() {
        let mut h = History::new();
        let mut t = Rope::from("a");
        let cs = ChangeSet::from_changes(1, [(1, 1, Some("b".to_string()))]);
        let inv = cs.invert(&t);
        cs.apply(&mut t);
        h.commit(
            cs,
            inv,
            Selection::single(Range::new(3, 4)),
            Selection::single(Range::new(0, 0)),
        );
        assert_eq!(h.undo().unwrap().1.primary(), Range::new(3, 4));
    }
}
