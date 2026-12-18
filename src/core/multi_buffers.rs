//! The session side of multibuffers (`core/multi.rs`): making one,
//! passing its edits on to the files, following the files' changes,
//! undo, writing and opening an excerpt's file.

use std::collections::HashMap;

use ropey::Rope;

use crate::core::buffer::{Buffer, LineEnding};
use crate::core::changeset::ChangeSet;
use crate::core::ids::{BufferId, WindowId};
use crate::core::items::Target;
use crate::core::multi::{self, Excerpt, Multi, Step, StepBuf};
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;
use crate::core::text::{crlf_safe, last_line};

/// Lines of context around each location, by default.
pub const CONTEXT: usize = 2;

/// Rows `(first, last)` (0-based, inclusive), or the whole file.
pub type Rows = Option<(usize, usize)>;

/// Where an excerpt should come from: a file or buffer, and its rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub target: Target,
    pub rows: Rows,
}

/// Which way `multi_history` steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultiHist {
    Undo,
    Redo,
}

impl Session {
    /// Makes a multibuffer of `locs` (each grown by `context` lines, merged
    /// per file) and shows it in `w`'s focused pane as a jump.
    pub(crate) fn open_multi(
        &mut self,
        w: WindowId,
        title: Option<String>,
        locs: &[Location],
        context: usize,
    ) -> Result<BufferId, String> {
        let space = self.window(w).ok_or("no window")?.space;
        let root = self.space(space).ok_or("no space")?.root.clone();
        let mut groups: Vec<(BufferId, Vec<Rows>)> = Vec::new();
        for loc in locs {
            let buf = match &loc.target {
                Target::Path(p) => self
                    .load_buffer(p, Some(space))
                    .map_err(|e| format!("{}: {e}", p.display()))?,
                Target::Buffer(b) => *b,
            };
            // Only file buffers: a picker's other items are left out.
            let Some(b) = self.buffer_mut(buf).filter(|b| {
                b.path.is_some() && b.items.is_none() && b.explorer.is_none() && b.multi.is_none()
            }) else {
                continue;
            };
            b.transient = false;
            match groups.iter_mut().find(|(x, _)| *x == buf) {
                Some((_, rows)) => rows.push(loc.rows),
                None => groups.push((buf, vec![loc.rows])),
            }
        }
        if groups.is_empty() {
            return Err("nothing to show".into());
        }
        let mut excerpts = Vec::new();
        for (buf, rows) in groups {
            let b = self.buffer(buf).expect("loaded above");
            let text = &b.text;
            let last = last_line(text);
            let mut ranges: Vec<(usize, usize)> = rows
                .iter()
                .map(|r| match r {
                    Some((a, z)) => (
                        (*a).min(last).saturating_sub(context),
                        (*z).max(*a).saturating_add(context).min(last),
                    ),
                    None => (0, last),
                })
                .collect();
            ranges.sort_unstable();
            let mut merged: Vec<(usize, usize)> = Vec::new();
            for (a, z) in ranges {
                match merged.last_mut() {
                    Some(m) if a <= m.1 + 1 => m.1 = m.1.max(z),
                    _ => merged.push((a, z)),
                }
            }
            let path = b.path.as_deref().expect("checked above");
            let label = path
                .strip_prefix(&root)
                .unwrap_or(path)
                .display()
                .to_string();
            for (i, (a, z)) in merged.into_iter().enumerate() {
                excerpts.push(Excerpt {
                    buf,
                    start: text.line_to_char(a),
                    end: text.line_to_char((z + 1).min(text.len_lines())),
                    synthetic: false,
                    label: if i == 0 { label.clone() } else { String::new() },
                });
            }
        }
        let mut m = Multi::new(excerpts);
        let text = {
            let srcs = self.source_texts(&m);
            m.render(|b| srcs.get(&b))
        };
        let id = self.create_scratch(Some(title.unwrap_or_else(|| "multibuffer".into())), false);
        let b = self.buffer_mut(id).expect("just made");
        b.set_text_untracked(&text);
        b.multi = Some(m);
        self.push_jump(w);
        self.show_buffer(w, id);
        Ok(id)
    }

    /// Drops the multibuffers no pane shows and no jumplist holds (run
    /// before every render: jumplists forget entries silently).
    pub fn drop_stale_multis(&mut self) {
        let ids: Vec<BufferId> = self
            .buffers_iter()
            .filter(|b| b.multi.is_some())
            .map(|b| b.id)
            .collect();
        for m in ids {
            self.drop_if_orphan(m);
        }
    }

    /// The text of every source of `m`.
    fn source_texts(&self, m: &Multi) -> HashMap<BufferId, Rope> {
        m.excerpts
            .iter()
            .filter_map(|e| Some((e.buf, self.buffer(e.buf)?.text.clone())))
            .collect()
    }

    /// The multibuffers with an excerpt of `src`.
    fn multis_of(&self, src: BufferId) -> Vec<BufferId> {
        self.buffers_iter()
            .filter(|b| {
                b.multi
                    .as_ref()
                    .is_some_and(|m| m.excerpts.iter().any(|e| e.buf == src))
            })
            .map(|b| b.id)
            .collect()
    }

    /// `changes` landed in `src`: every multibuffer showing it moves its
    /// excerpts and re-renders the ones whose text changed.
    pub(crate) fn multi_follow(&mut self, src: BufferId, changes: &ChangeSet) {
        for m in self.multis_of(src) {
            let new = self
                .buffer(src)
                .expect("changed buffer exists")
                .text
                .clone();
            let b = self.buffer_mut(m).expect("multibuffer exists");
            let Buffer { text, multi, .. } = b;
            let multi = multi.as_mut().expect("is a multibuffer");
            let places = multi.places();
            let mut out = Vec::new();
            for (e, p) in multi.excerpts.iter_mut().zip(&places) {
                if e.buf != src {
                    continue;
                }
                let (start, end) = multi::follow(e, changes, &new);
                let fresh = multi::content(&new, start, end);
                let old = text.slice(p.ms..p.end).to_string();
                (e.start, e.end) = (start, end);
                e.synthetic = multi::needs_break(&new, start, end);
                if let Some((a, z, t)) = multi::trimmed(&old, &fresh) {
                    out.push((p.ms + a, p.ms + z, Some(t)));
                }
            }
            self.multi_apply(m, out);
        }
    }

    /// Applies `changes` (sorted spans of `m`'s text) outside history.
    fn multi_apply(&mut self, m: BufferId, changes: Vec<(usize, usize, Option<String>)>) {
        if changes.is_empty() {
            return;
        }
        let b = self.buffer_mut(m).expect("multibuffer exists");
        let cs = ChangeSet::from_changes(b.text.len_chars(), changes);
        b.apply_untracked(&cs);
        self.sync_panes(None, m, &cs);
    }

    /// Re-renders `m` whole from its sources (after a source vanished or
    /// was replaced outside history).
    pub(crate) fn multi_rebuild(&mut self, m: BufferId) {
        let Some(mut multi) = self.buffer_mut(m).and_then(|b| b.multi.take()) else {
            return;
        };
        let srcs = self.source_texts(&multi);
        multi.excerpts.retain(|e| srcs.contains_key(&e.buf));
        let new = multi.render(|b| srcs.get(&b));
        let b = self.buffer_mut(m).expect("multibuffer exists");
        b.multi = Some(multi);
        let old = b.text.to_string();
        if let Some((a, z, t)) = multi::trimmed(&old, &new) {
            self.multi_apply(m, vec![(a, z, Some(t))]);
        }
    }

    /// `src` left the session (its excerpts go) or its text was replaced
    /// outside history: its multibuffers re-render whole.
    pub(crate) fn multi_source_reset(&mut self, src: BufferId) {
        for m in self.multis_of(src) {
            self.multi_rebuild(m);
        }
    }

    /// An edit of multibuffer `m` in window `w`: passed on to the files,
    /// whose changes come back through `multi_follow`; the focused pane
    /// then takes `after`.
    pub(crate) fn multi_edit(
        &mut self,
        w: WindowId,
        m: BufferId,
        changes: ChangeSet,
        after: Selection,
        group: Option<WindowId>,
    ) -> bool {
        if changes.is_identity() {
            self.set_focused_selection(w, m, after);
            return true;
        }
        let multi = self
            .buffer(m)
            .and_then(|b| b.multi.as_ref())
            .expect("multi");
        let crlf = |b: BufferId| {
            self.buffer(b)
                .is_some_and(|x| x.line_ending == LineEnding::Crlf)
        };
        let edits = match multi.translate(&changes, crlf) {
            Ok(e) => e,
            Err(e) => {
                self.set_message(w, e, true);
                return false;
            }
        };
        if let Some(b) = edits
            .iter()
            .filter_map(|(b, _)| self.buffer(*b))
            .find(|b| b.readonly)
        {
            let msg = format!("{} is read-only", b.display_name());
            self.set_message(w, msg, true);
            return false;
        }
        if edits.is_empty() {
            return true;
        }
        let mut done = Vec::new();
        for (buf, list) in edits {
            let Some(b) = self.buffer(buf) else { continue };
            let continues = group.is_some() && b.pending_owner() == group;
            let cs = ChangeSet::from_changes(
                b.text.len_chars(),
                list.into_iter()
                    .map(|(a, z, t)| (a, z, (!t.is_empty()).then_some(t))),
            );
            self.edit_source(buf, cs, group);
            let version = self.buffer(buf).map_or(0, |b| b.version);
            done.push(StepBuf {
                buf,
                revs: usize::from(!continues),
                version,
            });
        }
        let multi = self
            .buffer_mut(m)
            .and_then(|b| b.multi.as_mut())
            .expect("multi");
        multi.redo.clear();
        match multi.undo.last_mut() {
            Some(top) if group.is_some() && top.open == group => {
                for d in done {
                    match top.bufs.iter_mut().find(|x| x.buf == d.buf) {
                        Some(x) => {
                            x.revs += d.revs;
                            x.version = d.version;
                        }
                        None => top.bufs.push(StepBuf {
                            revs: d.revs.max(1),
                            ..d
                        }),
                    }
                }
            }
            top => {
                if let Some(top) = top {
                    top.open = None;
                }
                let bufs = done
                    .into_iter()
                    .map(|d| StepBuf {
                        revs: d.revs.max(1),
                        ..d
                    })
                    .collect();
                multi.undo.push(Step { bufs, open: group });
            }
        }
        self.set_focused_selection(w, m, after);
        true
    }

    /// The focused pane, showing `buf`, takes `sel` (clamped).
    fn set_focused_selection(&mut self, w: WindowId, buf: BufferId, sel: Selection) {
        let Some(focus) = self.window(w).map(|x| x.focus) else {
            return;
        };
        let Some(b) = self.buffer(buf) else { return };
        let sel = crlf_safe(&b.text, sel.clamp(b.text.len_chars()));
        if let Some(p) = self.pane_mut(focus).filter(|p| p.buffer == buf) {
            p.selection = sel;
        }
    }

    /// Insert mode ended in `w` on multibuffer `m`: the files' insert
    /// sessions commit and the open undo step closes.
    pub(crate) fn multi_exit_insert(&mut self, w: WindowId, m: BufferId) {
        let Some(multi) = self.buffer_mut(m).and_then(|b| b.multi.as_mut()) else {
            return;
        };
        if let Some(top) = multi.undo.last_mut().filter(|t| t.open == Some(w)) {
            top.open = None;
        }
        let srcs: Vec<BufferId> = multi.excerpts.iter().map(|e| e.buf).collect();
        for s in srcs {
            if let Some(b) = self.buffer_mut(s)
                && b.pending_owner() == Some(w)
            {
                b.commit_pending();
            }
        }
    }

    /// Undoes or redoes `n` of multibuffer `m`'s steps in its files; a
    /// step whose files changed since is dropped with an error.
    pub(crate) fn multi_history(&mut self, w: WindowId, m: BufferId, kind: MultiHist, n: usize) {
        for _ in 0..n.max(1) {
            let multi = self
                .buffer_mut(m)
                .and_then(|b| b.multi.as_mut())
                .expect("multi");
            let stack = match kind {
                MultiHist::Undo => &mut multi.undo,
                MultiHist::Redo => &mut multi.redo,
            };
            let Some(step) = stack.pop() else {
                let msg = match kind {
                    MultiHist::Undo => "already at oldest change",
                    MultiHist::Redo => "already at newest change",
                };
                self.set_message(w, msg, false);
                return;
            };
            if let Some(changed) = step
                .bufs
                .iter()
                .find(|s| self.buffer(s.buf).is_none_or(|b| b.version != s.version))
            {
                let name = self
                    .buffer(changed.buf)
                    .map_or_else(|| "a file".into(), |b| b.display_name());
                let what = match kind {
                    MultiHist::Undo => "undo",
                    MultiHist::Redo => "redo",
                };
                self.set_message(w, format!("{name} changed since; {what} it there"), true);
                return;
            }
            let mut back = Step::default();
            for s in step.bufs {
                for _ in 0..s.revs {
                    let Some(b) = self.buffer_mut(s.buf) else {
                        break;
                    };
                    let step = match kind {
                        MultiHist::Undo => b.undo(),
                        MultiHist::Redo => b.redo(),
                    };
                    let Some((cs, _)) = step else { break };
                    self.sync_panes(None, s.buf, &cs);
                }
                let version = self.buffer(s.buf).map_or(0, |b| b.version);
                back.bufs.push(StepBuf { version, ..s });
            }
            let multi = self
                .buffer_mut(m)
                .and_then(|b| b.multi.as_mut())
                .expect("multi");
            match kind {
                MultiHist::Undo => multi.redo.push(back),
                MultiHist::Redo => multi.undo.push(back),
            }
        }
    }

    /// The source buffer and selection under `w`'s focused multibuffer
    /// pane: the primary cursor's file, with every range that falls in it.
    pub(crate) fn excerpt_target(&self, w: WindowId) -> Option<(BufferId, Selection)> {
        let pane = self.pane(self.window(w)?.focus)?;
        let multi = self.buffer(pane.buffer)?.multi.as_ref()?;
        let sel = &pane.selection;
        let (i, at) = multi.locate(sel.primary().cursor())?;
        let buf = multi.excerpts[i].buf;
        let map = |pos: usize| {
            multi
                .locate(pos)
                .filter(|(j, _)| multi.excerpts[*j].buf == buf)
                .map(|(_, p)| p)
        };
        // A range maps by its first and last chars (its end is exclusive).
        let range = |r: &Range| {
            let from = map(r.from())?;
            let to = match r.is_empty() {
                true => from,
                false => map(r.to() - 1)? + 1,
            };
            Some(match r.head < r.anchor {
                true => Range::new(to, from),
                false => Range::new(from, to),
            })
        };
        let mut ranges = Vec::new();
        let mut primary = 0;
        for (k, r) in sel.ranges().iter().enumerate() {
            let mapped = match k == sel.primary_index() {
                true => {
                    primary = ranges.len();
                    range(r).or(Some(Range::new(at, at + 1)))
                }
                false => range(r),
            };
            ranges.extend(mapped);
        }
        Some((buf, Selection::new(ranges, primary)))
    }

    /// The width of multibuffer `buf`'s line-number gutter (the widest
    /// number and a space), or 0 for other buffers.
    pub fn multi_gutter(&self, buf: BufferId) -> u16 {
        let Some(m) = self.buffer(buf).and_then(|b| b.multi.as_ref()) else {
            return 0;
        };
        let widest = m
            .excerpts
            .iter()
            .filter_map(|e| {
                let t = &self.buffer(e.buf)?.text;
                let last = e.end.saturating_sub(1).max(e.start).min(t.len_chars());
                Some(t.char_to_line(last) + 1)
            })
            .max()
            .unwrap_or(1);
        widest.to_string().len() as u16 + 1
    }

    /// The sources' diagnostics within `visible` chars of multibuffer
    /// `buf`, in its positions, sorted by start.
    pub fn multi_diagnostics(
        &self,
        buf: BufferId,
        visible: std::ops::Range<usize>,
    ) -> Vec<crate::core::diagnostic::Diagnostic> {
        let Some(m) = self.buffer(buf).and_then(|b| b.multi.as_ref()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (e, p) in m.excerpts.iter().zip(m.places()) {
            if p.me < visible.start || p.ms > visible.end {
                continue;
            }
            let Some(src) = self.buffer(e.buf) else {
                continue;
            };
            for d in src.diagnostics() {
                let r = &d.range;
                let inside = match r.is_empty() {
                    true => (e.start..e.end).contains(&r.start),
                    false => r.start < e.end && r.end > e.start,
                };
                if !inside {
                    continue;
                }
                let (a, z) = (r.start.max(e.start), r.end.min(e.end));
                let mut d = d.clone();
                d.range = p.ms + a - e.start..p.ms + z - e.start;
                out.push(d);
            }
        }
        out.sort_by_key(|d| d.range.start);
        out
    }
}
