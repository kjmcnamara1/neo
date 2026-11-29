#![cfg_attr(not(test), allow(dead_code))] // TODO(7a task 8): used by neo.items
//! The session side of item buffers: setting items, the query, and
//! keeping every pane on an item buffer at a sensible row.

use crate::core::ids::{BufferId, PaneId, WindowId};
use crate::core::items::{Item, ItemLayer};
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;
use crate::core::text::last_line;

impl Session {
    /// Replaces `buf`'s items (making it an item buffer); panes go to the
    /// first row.
    pub(crate) fn set_items(&mut self, buf: BufferId, items: Vec<Item>) {
        let Some(b) = self.buffer_mut(buf) else {
            return;
        };
        b.items.get_or_insert_with(ItemLayer::new).set_items(items);
        self.refresh_items(buf, true);
    }

    /// Adds items to `buf`'s; panes keep their row.
    pub(crate) fn push_items(&mut self, buf: BufferId, items: Vec<Item>) {
        let Some(layer) = self.buffer_mut(buf).and_then(|b| b.items.as_mut()) else {
            return;
        };
        layer.push_items(items);
        self.refresh_items(buf, false);
    }

    /// Sets `buf`'s query and refilters; panes go to the first row.
    pub(crate) fn set_item_query(
        &mut self,
        _w: WindowId,
        buf: BufferId,
        query: &str,
    ) -> Result<(), String> {
        let Some(layer) = self.buffer_mut(buf).and_then(|b| b.items.as_mut()) else {
            return Err("not an item buffer".to_string());
        };
        layer.set_query(query);
        self.refresh_items(buf, true);
        Ok(())
    }

    /// The rows of `pane`'s item buffer touched by any of its selections,
    /// ascending.
    pub(crate) fn item_rows(&self, pane: PaneId) -> Vec<usize> {
        let Some(p) = self.pane(pane) else {
            return Vec::new();
        };
        let Some(b) = self.buffer(p.buffer).filter(|b| b.items.is_some()) else {
            return Vec::new();
        };
        let len = b.text.len_chars();
        let mut rows: Vec<usize> = p
            .selection
            .ranges()
            .iter()
            .flat_map(|r| {
                let first = b.text.char_to_line(r.from().min(len));
                let last = b
                    .text
                    .char_to_line(r.to().saturating_sub(1).max(r.from()).min(len));
                first..=last
            })
            .collect();
        rows.sort_unstable();
        rows.dedup();
        let shown = b.items.as_ref().map_or(0, |l| l.shown_len());
        rows.retain(|r| *r < shown);
        rows
    }

    /// The item under `pane`'s primary cursor.
    pub(crate) fn item_under_cursor(&self, pane: PaneId) -> Option<&Item> {
        let p = self.pane(pane)?;
        let b = self.buffer(p.buffer)?;
        let layer = b.items.as_ref()?;
        let cursor = p.selection.primary().cursor().min(b.text.len_chars());
        layer.item_at_row(b.text.char_to_line(cursor))
    }

    /// Rewrites `buf`'s text from its shown items. Each pane on it keeps
    /// its row (clamped), or with `reset` goes to the first row.
    fn refresh_items(&mut self, buf: BufferId, reset: bool) {
        let Some(b) = self.buffer(buf) else { return };
        let old = b.text.clone();
        let rows: Vec<(PaneId, usize)> = self
            .panes_on(buf)
            .into_iter()
            .map(|p| {
                let cursor = self
                    .pane(p)
                    .expect("pane exists")
                    .selection
                    .primary()
                    .cursor();
                (p, old.char_to_line(cursor.min(old.len_chars())))
            })
            .collect();
        let b = self.buffer_mut(buf).expect("buffer exists");
        let text = b.items.as_ref().map(|l| l.text()).unwrap_or_default();
        b.set_text_untracked(&text);
        let new = b.text.clone();
        let last = last_line(&new);
        for (p, row) in rows {
            let row = if reset { 0 } else { row.min(last) };
            let at = new.line_to_char(row);
            let pane = self.pane_mut(p).expect("pane exists");
            pane.selection = Selection::single(Range::point(at, new.len_chars()));
            pane.sticky = None;
            if reset {
                pane.scroll = 0;
            }
            pane.scroll = pane.scroll.min(last);
        }
    }

    /// The panes showing `buf`.
    pub(crate) fn panes_on(&self, buf: BufferId) -> Vec<PaneId> {
        self.windows_iter()
            .flat_map(|w| w.layout.panes())
            .filter(|p| self.pane(*p).is_some_and(|x| x.buffer == buf))
            .collect()
    }
}
