//! Undo tree: every buffer's revision history. Revision 0 is the root.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::core::changeset::ChangeSet;
use crate::core::selection::{Range, Selection};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Revision {
    parent: usize,
    last_child: Option<usize>,
    changes: ChangeSet,
    inversion: ChangeSet,
    selection_before: Selection,
    selection_after: Selection,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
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

    pub fn len(&self) -> usize {
        self.revisions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.revisions.is_empty()
    }

    /// Structural validation of an untrusted/loaded history tree against the
    /// current document char length.
    pub fn validate(&self, current_text_len: usize) -> bool {
        let Some(root) = self.revisions.first() else {
            return false;
        };
        if self.current >= self.revisions.len() || root.parent != 0 {
            return false;
        }
        if !root.changes.ops_valid() || !root.inversion.ops_valid() {
            return false;
        }
        if self.revisions.len() == 1 {
            return self.current == 0 && root.last_child.is_none();
        }
        for (i, r) in self.revisions.iter().enumerate() {
            if let Some(c) = r.last_child
                && (c <= i || c >= self.revisions.len() || self.revisions[c].parent != i)
            {
                return false;
            }
            if i == 0 {
                continue;
            }
            if r.parent >= i
                || !r.changes.ops_valid()
                || !r.inversion.ops_valid()
                || r.changes.len_before() != r.inversion.len_after()
                || r.changes.len_after() != r.inversion.len_before()
            {
                return false;
            }
            if r.parent > 0
                && r.changes.len_before() != self.revisions[r.parent].changes.len_after()
            {
                return false;
            }
        }
        self.current == 0 || self.revisions[self.current].changes.len_after() == current_text_len
    }

    /// Caps stored revisions (excluding root) at `max_revisions`, promoting a
    /// safe ancestor on the current chain to root so tree invariants hold.
    pub fn trim_to(&mut self, max_revisions: usize, saved: &mut usize) {
        if max_revisions == 0 {
            *saved = if *saved == self.current {
                0
            } else {
                usize::MAX
            };
            *self = History::new();
            return;
        }
        if self.revisions.len() <= max_revisions + 1 {
            return;
        }
        let mut chain = Vec::new();
        let mut idx = self.current;
        loop {
            chain.push(idx);
            if idx == 0 {
                break;
            }
            idx = self.revisions[idx].parent;
        }
        chain.reverse();
        let cut = chain.len().saturating_sub(max_revisions + 1);
        let new_root = chain[cut];

        let n = self.revisions.len();
        let mut in_subtree = vec![false; n];
        in_subtree[new_root] = true;
        for i in (new_root + 1)..n {
            let p = self.revisions[i].parent;
            in_subtree[i] = in_subtree[p];
        }

        let mut kept = vec![false; n];
        let mut kept_count = 0usize;
        for &c in &chain[cut..] {
            if !kept[c] {
                kept[c] = true;
                kept_count += 1;
            }
        }
        let limit = max_revisions + 1;
        for i in (new_root + 1..n).rev() {
            if kept_count >= limit {
                break;
            }
            if !in_subtree[i] || kept[i] {
                continue;
            }
            // Count missing ancestors up to the already-kept subtree.
            let mut missing = Vec::new();
            let mut cur = i;
            while !kept[cur] {
                missing.push(cur);
                cur = self.revisions[cur].parent;
            }
            if kept_count + missing.len() <= limit {
                for m in missing {
                    kept[m] = true;
                    kept_count += 1;
                }
            }
        }

        let mut map = HashMap::with_capacity(kept_count);
        let mut out = Vec::with_capacity(kept_count);
        for (old_idx, rev) in self.revisions.iter().enumerate() {
            if !kept[old_idx] {
                continue;
            }
            let new_idx = out.len();
            map.insert(old_idx, new_idx);
            if old_idx == new_root {
                let sel = rev.selection_after.clone();
                out.push(Revision {
                    parent: 0,
                    last_child: None,
                    changes: ChangeSet::default(),
                    inversion: ChangeSet::default(),
                    selection_before: sel.clone(),
                    selection_after: sel,
                });
            } else {
                out.push(Revision {
                    parent: map[&rev.parent],
                    last_child: None,
                    changes: rev.changes.clone(),
                    inversion: rev.inversion.clone(),
                    selection_before: rev.selection_before.clone(),
                    selection_after: rev.selection_after.clone(),
                });
            }
        }
        for (old_idx, &new_idx) in &map {
            if let Some(c) = self.revisions[*old_idx].last_child
                && let Some(&nc) = map.get(&c)
            {
                out[new_idx].last_child = Some(nc);
            }
        }
        self.revisions = out;
        self.current = map[&self.current];
        *saved = if *saved == usize::MAX {
            usize::MAX
        } else {
            map.get(saved).copied().unwrap_or(usize::MAX)
        };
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

    /// Revision ids from the root down the current chain, then on along
    /// `last_child` (the redoable future): the undo picker's rows.
    pub fn chain(&self) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut idx = self.current;
        loop {
            chain.push(idx);
            if idx == 0 {
                break;
            }
            idx = self.revisions[idx].parent;
        }
        chain.reverse();
        let mut idx = self.current;
        while let Some(c) = self.revisions[idx].last_child {
            chain.push(c);
            idx = c;
        }
        chain
    }

    pub fn parent(&self, idx: usize) -> Option<usize> {
        self.revisions.get(idx).map(|r| r.parent)
    }

    /// The changeset revision `idx` committed (root: empty).
    pub fn changes_of(&self, idx: usize) -> Option<&ChangeSet> {
        self.revisions.get(idx).map(|r| &r.changes)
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

    #[test]
    fn validate_and_trim_preserve_tree_invariants() {
        let mut h = History::new();
        let mut t = Rope::from("x");
        for c in ["a", "b", "c", "d", "e"] {
            let n = t.len_chars();
            edit(&mut h, &mut t, n, n, c);
        }
        assert_eq!(t.to_string(), "xabcde");
        assert!(h.validate(t.len_chars()));
        assert!(!h.validate(999));

        let mut saved = 4; // "xabcd"
        h.trim_to(2, &mut saved);
        assert_eq!(h.len(), 3);
        assert_eq!(saved, 1);
        assert!(h.validate(t.len_chars()));

        // Undo 2 levels back to new root ("xabc"), then redo to "xabcde".
        undo_apply(&mut h, &mut t);
        undo_apply(&mut h, &mut t);
        assert_eq!(t.to_string(), "xabc");
        assert!(h.undo().is_none());
        redo_apply(&mut h, &mut t);
        redo_apply(&mut h, &mut t);
        assert_eq!(t.to_string(), "xabcde");

        // Zero undolevels clears history.
        h.trim_to(0, &mut saved);
        assert_eq!(h.len(), 1);
        assert!(h.undo().is_none());
        assert!(h.validate(t.len_chars()));
    }
}
