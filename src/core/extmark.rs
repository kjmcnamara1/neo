//! Extmarks: char ranges in a buffer tagged with a highlight namespace,
//! mapped through edits, carrying decorations for render (a highlight,
//! a sign, number/line highlights, end-of-line virtual text).

use crate::core::changeset::{Assoc, ChangeSet};

/// nvim's default extmark priority.
pub const DEFAULT_PRIORITY: u32 = 4096;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extmark {
    pub id: u32,
    pub ns: u32,
    /// Chars; `end >= start`.
    pub start: usize,
    pub end: usize,
    pub priority: u32,
    pub hl: Option<String>,
    pub sign: Option<String>,
    pub sign_hl: Option<String>,
    /// The sign goes in the 1-cell column right of the line numbers
    /// (`sign_pos = "right"`, gitsigns) instead of the sign column left
    /// of them.
    pub sign_right: bool,
    pub number_hl: Option<String>,
    pub line_hl: Option<String>,
    /// `(text, group)` chunks drawn after the line's end.
    pub virt_text: Vec<(String, Option<String>)>,
    /// Where `virt_text` goes: `Eol` (default), `Inline` (at `start`,
    /// pushing following text right) or `Overlay` (replacing the text
    /// at `start`).
    pub virt_text_pos: VirtTextPos,
    /// Whole virtual lines drawn below the line holding `start`: each
    /// inner vec is one row of `(text, group)` chunks.
    pub virt_lines: Vec<Vec<(String, Option<String>)>>,
}

/// Where an extmark's virtual text is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VirtTextPos {
    #[default]
    Eol,
    Inline,
    Overlay,
}

impl VirtTextPos {
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "eol" => Ok(VirtTextPos::Eol),
            "inline" => Ok(VirtTextPos::Inline),
            "overlay" => Ok(VirtTextPos::Overlay),
            other => Err(format!(
                "virt_text_pos must be eol, inline or overlay, got {other:?}"
            )),
        }
    }
}

/// A buffer's marks, sorted by `start`, with the next free id.
#[derive(Clone, Debug, Default)]
pub struct Extmarks {
    marks: Vec<Extmark>,
    next: u32,
    rev: u64,
    /// Marks with `virt_lines`, marks with a left and a right `sign`, and
    /// the longest `end - start`: kept by [`Extmarks::changed`] so render
    /// can skip work when there are none.
    virt: usize,
    signs: usize,
    right_signs: usize,
    max_len: usize,
}

impl Extmarks {
    pub fn all(&self) -> &[Extmark] {
        &self.marks
    }

    pub fn revision(&self) -> u64 {
        self.rev
    }

    /// Bumps the revision and recounts after any change to `marks`
    /// (every change is already O(n)).
    fn changed(&mut self) {
        self.rev = self.rev.wrapping_add(1);
        self.virt = self
            .marks
            .iter()
            .filter(|m| !m.virt_lines.is_empty())
            .count();
        let signs = || self.marks.iter().filter(|m| m.sign.is_some());
        self.right_signs = signs().filter(|m| m.sign_right).count();
        self.signs = signs().count() - self.right_signs;
        self.max_len = self
            .marks
            .iter()
            .map(|m| m.end - m.start)
            .max()
            .unwrap_or(0);
    }

    /// Whether any mark has `virt_lines`.
    pub fn has_virt_lines(&self) -> bool {
        self.virt > 0
    }

    /// Adds `mark`, or replaces the one with its (`ns`, `id`) when `id`
    /// isn't 0. Returns the id.
    pub fn set(&mut self, mut mark: Extmark) -> u32 {
        if mark.id == 0 {
            self.next += 1;
            mark.id = self.next;
        } else {
            self.next = self.next.max(mark.id);
            self.del(mark.ns, mark.id);
        }
        mark.end = mark.end.max(mark.start);
        let at = self.marks.partition_point(|m| m.start <= mark.start);
        let id = mark.id;
        self.marks.insert(at, mark);
        self.changed();
        id
    }

    pub fn del(&mut self, ns: u32, id: u32) -> bool {
        let before = self.marks.len();
        self.marks.retain(|m| !(m.ns == ns && m.id == id));
        let removed = self.marks.len() != before;
        if removed {
            self.changed();
        }
        removed
    }

    /// Drops `ns`'s marks (every namespace's for 0) starting in `chars`.
    pub fn clear(&mut self, ns: u32, chars: std::ops::Range<usize>) {
        let before = self.marks.len();
        self.marks
            .retain(|m| !((ns == 0 || m.ns == ns) && chars.contains(&m.start)));
        if self.marks.len() != before {
            self.changed();
        }
    }

    /// Replaces namespace `ns`'s marks with `marks` (ids assigned).
    pub fn replace_ns(&mut self, ns: u32, marks: Vec<Extmark>) {
        let had = self.marks.iter().any(|m| m.ns == ns);
        let added = !marks.is_empty();
        self.marks.retain(|m| m.ns != ns);
        for mut m in marks {
            self.next += 1;
            m.id = self.next;
            m.ns = ns;
            m.end = m.end.max(m.start);
            self.marks.push(m);
        }
        self.marks.sort_by_key(|m| m.start);
        if had || added {
            self.changed();
        }
    }

    pub fn clear_all(&mut self) {
        if !self.marks.is_empty() {
            self.marks.clear();
            self.changed();
        }
    }

    /// Whether any mark has a sign for the column left of the numbers.
    pub fn has_sign(&self) -> bool {
        self.signs > 0
    }

    /// Whether any mark has a sign for the column right of the numbers.
    pub fn has_right_sign(&self) -> bool {
        self.right_signs > 0
    }

    /// Marks whose `start` falls in `chars` (`O(log M)` seek).
    pub fn starting_in(&self, chars: std::ops::Range<usize>) -> &[Extmark] {
        let lo = self.marks.partition_point(|m| m.start < chars.start);
        let hi = self.marks[lo..].partition_point(|m| m.start < chars.end) + lo;
        &self.marks[lo..hi]
    }

    /// Marks that overlap `chars` (or start in it, for empty ones).
    pub fn overlapping(&self, chars: std::ops::Range<usize>) -> impl Iterator<Item = &Extmark> {
        // A mark starting more than `max_len` before `chars` ends before it.
        let skip = self
            .marks
            .partition_point(|m| m.start + self.max_len < chars.start);
        self.marks[skip..]
            .iter()
            .take_while(move |m| m.start < chars.end)
            .filter(move |m| m.end > chars.start || m.start >= chars.start)
    }

    /// Moves every mark through `cs`, about to be applied: a start stays
    /// after text inserted at it, an end before.
    pub fn map(&mut self, cs: &ChangeSet) {
        if self.marks.is_empty() {
            return;
        }
        // Starts are sorted; ends mostly are (a mapper per side).
        let (mut starts, mut ends) = (cs.map_sorted(), cs.map_sorted());
        for m in &mut self.marks {
            m.start = starts.map(m.start, Assoc::After);
            m.end = ends.map(m.end, Assoc::Before).max(m.start);
        }
        self.marks.sort_by_key(|m| m.start);
        self.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mark(ns: u32, start: usize, end: usize) -> Extmark {
        Extmark {
            ns,
            start,
            end,
            ..Default::default()
        }
    }

    #[test]
    fn set_replace_delete_clear() {
        let mut m = Extmarks::default();
        let a = m.set(mark(1, 5, 7));
        let b = m.set(mark(1, 1, 2));
        let c = m.set(mark(2, 3, 3));
        assert_eq!((a, b, c), (1, 2, 3));
        let starts = |m: &Extmarks| m.all().iter().map(|x| x.start).collect::<Vec<_>>();
        assert_eq!(starts(&m), [1, 3, 5]);
        // Replacing keeps the id and moves the mark.
        assert_eq!(
            m.set(Extmark {
                id: a,
                ..mark(1, 0, 1)
            }),
            a
        );
        assert_eq!(starts(&m), [0, 1, 3]);
        assert_eq!(m.set(mark(1, 9, 9)), 4);
        assert!(m.del(1, b));
        assert!(!m.del(2, b));
        m.clear(1, 0..5);
        assert_eq!(starts(&m), [3, 9]);
        assert!(!m.has_sign());
        m.set(Extmark {
            sign: Some("!".into()),
            ..mark(1, 0, 0)
        });
        assert!(m.has_sign() && !m.has_right_sign());
        m.set(Extmark {
            sign: Some("|".into()),
            sign_right: true,
            ..mark(1, 2, 2)
        });
        assert!(m.has_sign() && m.has_right_sign());
        m.clear(0, 0..usize::MAX);
        assert!(m.all().is_empty());
        assert!(!m.has_sign() && !m.has_right_sign());
    }

    #[test]
    fn overlapping_includes_empty_marks_inside() {
        let mut m = Extmarks::default();
        m.set(mark(1, 0, 3));
        m.set(mark(1, 4, 4));
        m.set(mark(1, 6, 9));
        let hit = |r| m.overlapping(r).map(|x| x.start).collect::<Vec<_>>();
        assert_eq!(hit(2..5), [0, 4]);
        assert_eq!(hit(3..4), Vec::<usize>::new());
        assert_eq!(hit(5..20), [6]);
    }

    /// The virt-line and sign counters and the longest-mark bound follow
    /// set, delete, map, clear and replace.
    #[test]
    fn counters_follow_every_change() {
        let virt = |s, e| Extmark {
            virt_lines: vec![vec![("v".into(), None)]],
            ..mark(1, s, e)
        };
        let sign = |s| Extmark {
            sign: Some("!".into()),
            ..mark(2, s, s)
        };
        let mut m = Extmarks::default();
        assert!(!m.has_virt_lines() && !m.has_sign());
        let v = m.set(virt(0, 50));
        let g = m.set(sign(10));
        assert!(m.has_virt_lines() && m.has_sign());
        // The long mark still overlaps a range far past its start.
        assert_eq!(
            m.overlapping(40..45).map(|x| x.start).collect::<Vec<_>>(),
            [0]
        );
        assert!(m.del(1, v));
        assert!(!m.has_virt_lines() && m.has_sign());
        assert_eq!(m.overlapping(40..45).count(), 0);
        m.set(virt(5, 6));
        // Deleting over both marks keeps them (collapsed), counted once.
        m.map(&ChangeSet::from_changes(60, [(0, 20, None)]));
        assert!(m.has_virt_lines() && m.has_sign());
        m.clear(2, 0..usize::MAX);
        assert!(m.has_virt_lines() && !m.has_sign());
        m.replace_ns(1, vec![]);
        assert!(!m.has_virt_lines());
        m.set(sign(3));
        m.clear_all();
        assert!(!m.has_sign());
        assert!(!m.del(2, g));
    }

    #[test]
    fn map_follows_edits_with_gravity() {
        let cs = |len, from, to, ins: &str| {
            ChangeSet::from_changes(len, [(from, to, Some(ins.to_string()))])
        };
        let mut m = Extmarks::default();
        m.set(mark(1, 2, 4));
        // Insert at the start: the mark moves right; at the end: it doesn't grow.
        m.map(&cs(6, 2, 2, "XY"));
        assert_eq!((m.all()[0].start, m.all()[0].end), (4, 6));
        m.map(&cs(8, 6, 6, "Z"));
        assert_eq!((m.all()[0].start, m.all()[0].end), (4, 6));
        // Deleting over it collapses it.
        m.map(&cs(9, 3, 8, ""));
        assert_eq!((m.all()[0].start, m.all()[0].end), (3, 3));
    }
}
