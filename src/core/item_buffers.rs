#![cfg_attr(not(test), allow(dead_code))] // TODO(7a task 8): used by neo.items
//! The session side of item buffers: setting items, the query, and
//! keeping every pane on an item buffer at a sensible row.

use crate::core::ids::{BufferId, PaneId, WindowId};
use crate::core::items::{Item, ItemLayer, ItemPos, Target, pos_char};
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

    /// Points every item buffer's preview pane at the item under its list
    /// pane's cursor. Run before rendering.
    pub fn update_items(&mut self) {
        let mut jobs = Vec::new();
        for win in self.windows_iter() {
            let panes = win.layout.panes();
            let area = win.area();
            for &list in &panes {
                let Some(b) = self.pane(list).and_then(|p| self.buffer(p.buffer)) else {
                    continue;
                };
                let Some(preview) = b.items.as_ref().and_then(|l| l.preview) else {
                    continue;
                };
                if !panes.contains(&preview) {
                    continue;
                }
                let height = win
                    .layout
                    .rects(area)
                    .iter()
                    .find(|(p, _)| *p == preview)
                    .map_or(0, |(_, r)| r.height as usize);
                jobs.push((b.id, list, preview, height));
            }
        }
        for (buf, list, preview, height) in jobs {
            let item = self.item_under_cursor(list);
            let want = item.and_then(|i| Some((i.target.clone()?, i.pos)));
            let end = item.and_then(|i| i.end);
            let layer = self.buffer(buf).and_then(|b| b.items.as_ref());
            if layer.is_some_and(|l| l.previewed.as_ref() == Some(&want)) {
                continue;
            }
            if let Some(l) = self.buffer_mut(buf).and_then(|b| b.items.as_mut()) {
                l.previewed = Some(want.clone());
            }
            self.show_preview(preview, want, end, height);
        }
    }

    /// Shows `target` in the preview pane with the cursor at `pos` (up to
    /// `end`) and its line centred; nothing, or an open error, shows a
    /// scratch buffer.
    fn show_preview(
        &mut self,
        pane: PaneId,
        want: Option<(Target, Option<ItemPos>)>,
        end: Option<ItemPos>,
        height: usize,
    ) {
        let message = |s: &mut Session, text: &str| {
            let b = s.create_scratch(None, true);
            s.buffer_mut(b).expect("just made").set_text_untracked(text);
            b
        };
        let (buf, pos) = match want {
            None => (message(self, ""), None),
            Some((Target::Buffer(b), pos)) if self.buffer(b).is_some() => (b, pos),
            Some((Target::Buffer(_), _)) => (message(self, "buffer is gone"), None),
            Some((Target::Path(path), pos)) => {
                let fresh = self.buffer_for_file(&path).is_none();
                match self.load_buffer(&path, None) {
                    Ok(b) => {
                        if fresh {
                            self.buffer_mut(b).expect("just loaded").transient = true;
                        }
                        (b, pos)
                    }
                    Err(e) => (message(self, &e.to_string()), None),
                }
            }
        };
        let b = self.buffer(buf).expect("preview buffer exists");
        let (text, title) = (b.text.clone(), b.display_name());
        let len = text.len_chars();
        let at = pos.map_or(0, |p| pos_char(&text, p));
        let range = match end.map(|e| pos_char(&text, e)) {
            Some(e) if pos.is_some() && e > at => Range::new(at, e),
            _ => Range::point(at, len),
        };
        let line = text.char_to_line(at.min(len));
        let Some(p) = self.pane_mut(pane) else { return };
        let old = p.buffer;
        p.buffer = buf;
        p.selection = Selection::single(range);
        p.sticky = None;
        p.hscroll = 0;
        p.scroll = line.saturating_sub(height / 2);
        p.title = Some(title);
        if old != buf {
            self.drop_if_orphan(old);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::core::action::tests::{Fx, fx};
    use crate::core::ids::{BufferId, PaneId};
    use crate::core::items::{Item, ItemPos, Target};
    use crate::core::layout::{Axis, Dim, PanelSpec, Place, Tree};
    use crate::core::selection::Range;

    /// A float with a read-only list and a preview pane.
    fn picker(f: &mut Fx, items: Vec<Item>) -> (BufferId, PaneId, PaneId) {
        let list = f.s.create_scratch(None, true);
        f.s.set_items(list, items);
        let empty = f.s.create_scratch(None, true);
        let (lp, pp) = (f.s.new_pane(list), f.s.new_pane(empty));
        f.s.buffer_mut(list)
            .unwrap()
            .items
            .as_mut()
            .unwrap()
            .preview = Some(pp);
        let spec = PanelSpec {
            place: Place::Float {
                width: Dim::Frac(1.0),
                height: Dim::Cells(12),
                row: None,
                col: None,
            },
            border: true,
            title: None,
            input: Some(lp),
            tree: Tree::Split(Axis::Row, vec![Tree::Pane(lp), Tree::Pane(pp)]),
        };
        f.s.open_panel(f.w, spec, lp);
        (list, lp, pp)
    }

    fn file_item(f: &Fx, name: &str, body: &str, row: usize, col: usize) -> Item {
        let p = f._tmp.path().join("proj").join(name);
        std::fs::write(&p, body).unwrap();
        let mut i = Item::plain(name);
        i.target = Some(Target::Path(p));
        i.pos = Some(ItemPos { row, col });
        i
    }

    fn shown(f: &Fx, pane: PaneId) -> (String, Range, usize, Option<String>) {
        let p = f.s.pane(pane).unwrap();
        let b = f.s.buffer(p.buffer).unwrap();
        (
            b.text.to_string(),
            p.selection.primary(),
            p.scroll,
            p.title.clone(),
        )
    }

    #[test]
    fn preview_follows_the_cursor_and_drops_transient_files() {
        let mut f = fx(80, 24);
        let body: String = (0..40).map(|i| format!("l{i}\n")).collect();
        let a = file_item(&f, "a.txt", &body, 30, 1);
        let b = file_item(&f, "b.txt", "ä x\n", 0, 3);
        let (_, lp, pp) = picker(&mut f, vec![a, b]);
        f.s.update_items();
        let (text, sel, scroll, title) = shown(&f, pp);
        assert_eq!(text, body);
        let at =
            f.s.buffer(f.s.pane(pp).unwrap().buffer)
                .unwrap()
                .text
                .line_to_char(30)
                + 1;
        assert_eq!(sel, Range::new(at, at + 1));
        // The pane is 9 rows high (12 - border - input rows).
        assert_eq!(scroll, 30 - 4);
        assert_eq!(title.as_deref(), Some("a.txt"));
        let a_buf = f.s.pane(pp).unwrap().buffer;
        assert!(f.s.buffer(a_buf).unwrap().transient);
        // Next item: a.txt is dropped; the byte column 3 is char 2.
        assert_eq!(f.focus(), lp);
        f.do_(crate::core::action::Action::Move(
            crate::core::motion::Motion::LineDown,
        ));
        f.s.update_items();
        assert!(f.s.buffer(a_buf).is_none());
        assert_eq!(shown(&f, pp).1, Range::new(2, 3));
    }

    #[test]
    fn preview_shows_open_buffers_and_errors() {
        let mut f = fx(80, 24);
        f.open_text("open");
        let open = f.buffer_of(f.focus());
        let mut by_buf = Item::plain("buf");
        by_buf.target = Some(Target::Buffer(open));
        let mut dir = Item::plain("dir");
        dir.target = Some(Target::Path(f._tmp.path().to_path_buf()));
        let (_, _, pp) = picker(&mut f, vec![by_buf, dir]);
        f.s.update_items();
        assert_eq!(f.s.pane(pp).unwrap().buffer, open);
        f.do_(crate::core::action::Action::Move(
            crate::core::motion::Motion::LineDown,
        ));
        f.s.update_items();
        assert_eq!(shown(&f, pp).0, "is a directory");
        assert!(f.s.buffer(open).is_some());
    }

    #[test]
    fn closing_the_picker_drops_list_preview_and_transient() {
        let mut f = fx(80, 24);
        let origin = f.focus();
        let a = file_item(&f, "a.txt", "x", 0, 0);
        let (list, _, pp) = picker(&mut f, vec![a]);
        f.s.update_items();
        let a_buf = f.s.pane(pp).unwrap().buffer;
        f.do_(crate::core::action::Action::ClosePane { force: false });
        f.do_(crate::core::action::Action::ClosePane { force: false });
        assert_eq!(f.focus(), origin);
        assert!(f.s.buffer(list).is_none());
        assert!(f.s.buffer(a_buf).is_none());
    }

    #[test]
    fn showing_a_previewed_file_keeps_it() {
        let mut f = fx(80, 24);
        let origin = f.focus();
        let a = file_item(&f, "a.txt", "x", 0, 0);
        let (_, _, pp) = picker(&mut f, vec![a]);
        f.s.update_items();
        let a_buf = f.s.pane(pp).unwrap().buffer;
        f.s.window_mut(f.w).unwrap().focus = origin;
        f.s.show_buffer(f.w, a_buf);
        assert!(!f.s.buffer(a_buf).unwrap().transient);
        let id = f.win().layout.panel_of(pp).unwrap();
        f.s.close_panel(f.w, id);
        assert!(f.s.buffer(a_buf).is_some());
    }
}
