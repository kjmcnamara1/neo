//! Edit representation: a sequence of retain/delete/insert operations over a
//! rope. All counts are in chars.

use std::collections::VecDeque;

use ropey::Rope;
use serde::{Deserialize, Serialize};

use crate::core::selection::{Range, Selection};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    Retain(usize),
    Delete(usize),
    Insert(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Assoc {
    Before,
    After,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChangeSet {
    ops: Vec<Operation>,
    len: usize,
    len_after: usize,
}

/// Append `op`, merging with the previous op. Inserts are canonically placed
/// before a trailing delete so equal edits have equal representations.
fn push_op(ops: &mut Vec<Operation>, op: Operation) {
    match op {
        Operation::Retain(0) | Operation::Delete(0) => {}
        Operation::Insert(ref s) if s.is_empty() => {}
        Operation::Retain(n) => {
            if let Some(Operation::Retain(m)) = ops.last_mut() {
                *m += n;
            } else {
                ops.push(Operation::Retain(n));
            }
        }
        Operation::Delete(n) => {
            if let Some(Operation::Delete(m)) = ops.last_mut() {
                *m += n;
            } else {
                ops.push(Operation::Delete(n));
            }
        }
        Operation::Insert(s) => {
            let at_delete = matches!(ops.last(), Some(Operation::Delete(_)));
            let idx = if at_delete { ops.len() - 1 } else { ops.len() };
            if let Some(Operation::Insert(prev)) = idx.checked_sub(1).and_then(|i| ops.get_mut(i)) {
                prev.push_str(&s);
                return;
            }
            ops.insert(idx, Operation::Insert(s));
        }
    }
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

fn split_chars(s: &str, n: usize) -> (&str, &str) {
    let idx = s.char_indices().nth(n).map_or(s.len(), |(i, _)| i);
    s.split_at(idx)
}

impl ChangeSet {
    pub fn new(len: usize) -> ChangeSet {
        let mut ops = Vec::new();
        push_op(&mut ops, Operation::Retain(len));
        ChangeSet {
            ops,
            len,
            len_after: len,
        }
    }

    fn from_ops(ops: Vec<Operation>, len: usize) -> ChangeSet {
        let len_after = ops
            .iter()
            .map(|op| match op {
                Operation::Retain(n) => *n,
                Operation::Delete(_) => 0,
                Operation::Insert(s) => char_len(s),
            })
            .sum();
        ChangeSet {
            ops,
            len,
            len_after,
        }
    }

    /// Changes are `(from, to, replacement)`, sorted and non-overlapping.
    pub fn from_changes(
        len: usize,
        changes: impl IntoIterator<Item = (usize, usize, Option<String>)>,
    ) -> ChangeSet {
        let mut ops = Vec::new();
        let mut pos = 0;
        for (from, to, text) in changes {
            debug_assert!(from >= pos, "changes must be sorted and non-overlapping");
            debug_assert!(from <= to && to <= len, "change out of bounds");
            push_op(&mut ops, Operation::Retain(from - pos));
            if let Some(text) = text {
                push_op(&mut ops, Operation::Insert(text));
            }
            push_op(&mut ops, Operation::Delete(to - from));
            pos = to;
        }
        push_op(&mut ops, Operation::Retain(len - pos));
        ChangeSet::from_ops(ops, len)
    }

    pub fn len_before(&self) -> usize {
        self.len
    }

    pub fn ops_valid(&self) -> bool {
        let mut before = 0usize;
        let mut after = 0usize;
        for op in &self.ops {
            match op {
                Operation::Retain(n) => {
                    before = match before.checked_add(*n) {
                        Some(v) => v,
                        None => return false,
                    };
                    after = match after.checked_add(*n) {
                        Some(v) => v,
                        None => return false,
                    };
                }
                Operation::Delete(n) => {
                    before = match before.checked_add(*n) {
                        Some(v) => v,
                        None => return false,
                    };
                }
                Operation::Insert(s) => {
                    after = match after.checked_add(char_len(s)) {
                        Some(v) => v,
                        None => return false,
                    };
                }
            }
        }
        before == self.len && after == self.len_after
    }

    /// The changes as `(from, to, inserted)` in the old text's positions,
    /// sorted and non-overlapping (the inverse of `from_changes`).
    pub fn changes(&self) -> Vec<(usize, usize, String)> {
        let mut out: Vec<(usize, usize, String)> = Vec::new();
        let mut pos = 0;
        let mut open = false;
        for op in &self.ops {
            match op {
                Operation::Retain(n) => {
                    pos += n;
                    open = false;
                }
                Operation::Insert(s) => {
                    if !open {
                        out.push((pos, pos, String::new()));
                        open = true;
                    }
                    out.last_mut().expect("just pushed").2.push_str(s);
                }
                Operation::Delete(n) => {
                    if !open {
                        out.push((pos, pos, String::new()));
                        open = true;
                    }
                    pos += n;
                    out.last_mut().expect("just pushed").1 = pos;
                }
            }
        }
        out
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn len_after(&self) -> usize {
        self.len_after
    }

    pub fn ops(&self) -> &[Operation] {
        &self.ops
    }

    pub fn is_identity(&self) -> bool {
        self.ops.iter().all(|op| matches!(op, Operation::Retain(_)))
    }

    pub fn apply(&self, text: &mut Rope) {
        debug_assert_eq!(text.len_chars(), self.len, "changeset length mismatch");
        let mut pos = 0;
        for op in &self.ops {
            match op {
                Operation::Retain(n) => pos += n,
                Operation::Delete(n) => text.remove(pos..pos + n),
                Operation::Insert(s) => {
                    text.insert(pos, s);
                    pos += char_len(s);
                }
            }
        }
    }

    pub fn invert(&self, original: &Rope) -> ChangeSet {
        debug_assert_eq!(original.len_chars(), self.len, "changeset length mismatch");
        let mut ops = Vec::new();
        let mut pos = 0;
        for op in &self.ops {
            match op {
                Operation::Retain(n) => {
                    push_op(&mut ops, Operation::Retain(*n));
                    pos += n;
                }
                Operation::Delete(n) => {
                    push_op(
                        &mut ops,
                        Operation::Insert(original.slice(pos..pos + n).to_string()),
                    );
                    pos += n;
                }
                Operation::Insert(s) => push_op(&mut ops, Operation::Delete(char_len(s))),
            }
        }
        ChangeSet::from_ops(ops, self.len_after)
    }

    /// Equivalent to applying `self` then `other`.
    pub fn compose(self, other: ChangeSet) -> ChangeSet {
        debug_assert_eq!(self.len_after, other.len, "compose length mismatch");
        let len = self.len;
        let mut a: VecDeque<Operation> = self.ops.into();
        let mut b: VecDeque<Operation> = other.ops.into();
        let mut ops = Vec::new();
        loop {
            match (a.front().cloned(), b.front().cloned()) {
                (None, None) => break,
                (Some(Operation::Delete(n)), _) => {
                    push_op(&mut ops, Operation::Delete(n));
                    a.pop_front();
                }
                (_, Some(Operation::Insert(s))) => {
                    push_op(&mut ops, Operation::Insert(s));
                    b.pop_front();
                }
                (Some(x), Some(y)) => {
                    a.pop_front();
                    b.pop_front();
                    match (x, y) {
                        (Operation::Retain(n), Operation::Retain(m)) => {
                            let k = n.min(m);
                            push_op(&mut ops, Operation::Retain(k));
                            if n > k {
                                a.push_front(Operation::Retain(n - k));
                            }
                            if m > k {
                                b.push_front(Operation::Retain(m - k));
                            }
                        }
                        (Operation::Retain(n), Operation::Delete(m)) => {
                            let k = n.min(m);
                            push_op(&mut ops, Operation::Delete(k));
                            if n > k {
                                a.push_front(Operation::Retain(n - k));
                            }
                            if m > k {
                                b.push_front(Operation::Delete(m - k));
                            }
                        }
                        (Operation::Insert(s), Operation::Retain(m)) => {
                            let k = char_len(&s).min(m);
                            let (head, tail) = split_chars(&s, k);
                            push_op(&mut ops, Operation::Insert(head.to_string()));
                            if !tail.is_empty() {
                                a.push_front(Operation::Insert(tail.to_string()));
                            }
                            if m > k {
                                b.push_front(Operation::Retain(m - k));
                            }
                        }
                        (Operation::Insert(s), Operation::Delete(m)) => {
                            let k = char_len(&s).min(m);
                            let (_, tail) = split_chars(&s, k);
                            if !tail.is_empty() {
                                a.push_front(Operation::Insert(tail.to_string()));
                            }
                            if m > k {
                                b.push_front(Operation::Delete(m - k));
                            }
                        }
                        _ => unreachable!("handled by earlier arms"),
                    }
                }
                (Some(_), None) | (None, Some(_)) => {
                    unreachable!("compose length mismatch")
                }
            }
        }
        ChangeSet::from_ops(ops, len)
    }

    pub fn map_pos(&self, pos: usize, assoc: Assoc) -> usize {
        let (mut old, mut new) = (0, 0);
        for op in &self.ops {
            match op {
                Operation::Retain(n) => {
                    if pos < old + n {
                        return new + (pos - old);
                    }
                    old += n;
                    new += n;
                }
                Operation::Delete(n) => {
                    if pos < old + n {
                        return new;
                    }
                    old += n;
                }
                Operation::Insert(s) => {
                    if pos == old && assoc == Assoc::Before {
                        return new;
                    }
                    new += char_len(s);
                }
            }
        }
        new + pos.saturating_sub(old)
    }

    /// Map every range. A non-collapsed range maps `from()` with `After` and
    /// `to()` with `Before`, so text inserted exactly at a boundary is not
    /// absorbed; direction is preserved. A collapsed range maps with `After`.
    pub fn map_selection(&self, sel: &Selection) -> Selection {
        let ranges = sel
            .ranges()
            .iter()
            .map(|r| {
                if r.is_empty() {
                    let p = self.map_pos(r.head, Assoc::After);
                    return Range::new(p, p);
                }
                let from = self.map_pos(r.from(), Assoc::After);
                let to = self.map_pos(r.to(), Assoc::Before).max(from);
                if r.anchor <= r.head {
                    Range::new(from, to)
                } else {
                    Range::new(to, from)
                }
            })
            .collect();
        Selection::new(ranges, sel.primary_index())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apply_insert_delete() {
        let mut t = Rope::from("hello world");
        let cs = ChangeSet::from_changes(
            11,
            [(0, 5, Some("bye".into())), (6, 6, Some("big ".into()))],
        );
        cs.apply(&mut t);
        assert_eq!(t.to_string(), "bye big world");
        assert_eq!(cs.len_after(), 13);
    }
    #[test]
    fn invert_roundtrips() {
        let orig = Rope::from("abc\ndef");
        let cs = ChangeSet::from_changes(7, [(1, 2, None), (4, 4, Some("XY".into()))]);
        let mut t = orig.clone();
        cs.apply(&mut t);
        cs.invert(&orig).apply(&mut t);
        assert_eq!(t, orig);
    }
    #[test]
    fn compose_equals_sequential() {
        let mut a = Rope::from("abcdef");
        let mut b = a.clone();
        let c1 = ChangeSet::from_changes(6, [(1, 3, Some("Z".into()))]);
        let c2 = ChangeSet::from_changes(5, [(0, 0, Some(">".into())), (4, 5, None)]);
        c1.apply(&mut a);
        c2.apply(&mut a);
        c1.compose(c2).apply(&mut b);
        assert_eq!(a, b);
    }
    #[test]
    fn changes_round_trip() {
        let list = vec![
            (0, 0, "ab".to_string()),
            (2, 4, String::new()),
            (6, 7, "é".to_string()),
        ];
        let cs = ChangeSet::from_changes(
            9,
            list.iter()
                .map(|(a, b, t)| (*a, *b, (!t.is_empty()).then(|| t.clone()))),
        );
        assert_eq!(cs.changes(), list);
        assert!(ChangeSet::new(5).changes().is_empty());
    }

    #[test]
    fn map_pos_assoc() {
        let cs = ChangeSet::from_changes(5, [(2, 2, Some("xx".into()))]);
        assert_eq!(cs.map_pos(2, Assoc::Before), 2);
        assert_eq!(cs.map_pos(2, Assoc::After), 4);
        assert_eq!(cs.map_pos(4, Assoc::Before), 6);
    }
    #[test]
    fn map_pos_inside_deletion() {
        let cs = ChangeSet::from_changes(10, [(2, 6, None)]);
        assert_eq!(cs.map_pos(4, Assoc::After), 2);
        assert_eq!(cs.map_pos(8, Assoc::After), 4);
    }
    #[test]
    fn map_selection_through_insert_before() {
        let cs = ChangeSet::from_changes(10, [(0, 0, Some("abc".into()))]);
        let s = cs.map_selection(&Selection::single(Range::new(4, 6)));
        assert_eq!(s.primary(), Range::new(7, 9));
    }
    #[test]
    fn multibyte_chars_counted_as_chars() {
        let mut t = Rope::from("ä界x");
        ChangeSet::from_changes(3, [(1, 2, None)]).apply(&mut t);
        assert_eq!(t.to_string(), "äx");
    }

    #[test]
    fn map_selection_boundary_insert_not_absorbed() {
        let cs =
            ChangeSet::from_changes(10, [(2, 2, Some("ab".into())), (6, 6, Some("cd".into()))]);
        let s = cs.map_selection(&Selection::single(Range::new(2, 6)));
        assert_eq!(s.primary(), Range::new(4, 8));
        let s = cs.map_selection(&Selection::single(Range::new(6, 2)));
        assert_eq!(s.primary(), Range::new(8, 4));
    }

    #[test]
    fn identity_and_compose_with_multibyte_inserts() {
        assert!(ChangeSet::new(3).is_identity());
        let mut a = Rope::from("xyz");
        let mut b = a.clone();
        let c1 = ChangeSet::from_changes(3, [(1, 1, Some("ä界".into()))]);
        let c2 = ChangeSet::from_changes(5, [(2, 4, Some("Q".into()))]);
        c1.apply(&mut a);
        c2.apply(&mut a);
        c1.compose(c2).apply(&mut b);
        assert_eq!(a, b);
        assert_eq!(a.to_string(), "xäQz");
    }
}
