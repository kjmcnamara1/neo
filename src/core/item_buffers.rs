//! The session side of item buffers: setting items, the query, and
//! keeping every pane on an item buffer at a sensible row.

use crate::core::ids::{BufferId, PaneId, WindowId};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::core::items::{Item, ItemLayer, ItemPos, Live, Target};
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;
use crate::core::text::{last_line, pos_to_char_round_up};
use crate::finder::{FinderId, FinderJob, FinderMsg, FinderSpec};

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
        w: WindowId,
        buf: BufferId,
        query: &str,
    ) -> Result<(), String> {
        let Some(layer) = self.buffer_mut(buf).and_then(|b| b.items.as_mut()) else {
            return Err("not an item buffer".to_string());
        };
        match layer.live.clone() {
            None => layer.set_query(query),
            Some(Live::Grep(walk)) => {
                layer.set_live_query(query);
                layer.set_items(Vec::new());
                self.cancel_finder(buf);
                if !query.is_empty() {
                    let pattern = query.to_string();
                    self.start_finder(buf, FinderSpec::Grep { walk, pattern });
                }
            }
            Some(Live::WorkspaceSymbols(client)) => {
                layer.set_live_query(query);
                self.lsp_workspace_symbols(w, buf, client, query);
            }
        }
        self.refresh_items(buf, true);
        Ok(())
    }

    /// Queues `spec` to fill `buf` (an item buffer), cancelling the finder
    /// already filling it.
    pub(crate) fn start_finder(&mut self, buf: BufferId, spec: FinderSpec) {
        self.cancel_finder(buf);
        let Some(layer) = self.finder_layer(buf) else {
            return;
        };
        layer.running = true;
        layer.truncated = false;
        let id = FinderId(self.alloc());
        let cancel = Arc::new(AtomicBool::new(false));
        self.finders.insert(id, (buf, cancel.clone()));
        self.finder_spawns.push(FinderJob { id, spec, cancel });
    }

    /// Stops the finder filling `buf`, if any.
    pub(crate) fn cancel_finder(&mut self, buf: BufferId) {
        self.finders.retain(|_, (b, cancel)| {
            let mine = *b == buf;
            if mine {
                cancel.store(true, Ordering::Relaxed);
            }
            !mine
        });
        self.finder_spawns
            .retain(|j| !j.cancel.load(Ordering::Relaxed));
        if let Some(layer) = self.finder_layer(buf) {
            layer.running = false;
        }
    }

    /// The layer a finder fills for `buf`: its items, or an explorer's
    /// walk.
    fn finder_layer(&mut self, buf: BufferId) -> Option<&mut ItemLayer> {
        let b = self.buffer_mut(buf)?;
        match &mut b.explorer {
            Some(ex) => ex.walk.as_mut(),
            None => b.items.as_mut(),
        }
    }

    /// The query of `buf`'s filter: an item buffer's, or an explorer's.
    pub(crate) fn filter_query(&self, buf: BufferId) -> Option<String> {
        let b = self.buffer(buf)?;
        match &b.explorer {
            Some(ex) => Some(ex.walk.as_ref().map_or("", |l| l.query()).to_string()),
            None => b.items.as_ref().map(|l| l.query().to_string()),
        }
    }

    /// Sets the filter query of an item buffer or an explorer.
    pub(crate) fn set_filter_query(
        &mut self,
        w: WindowId,
        buf: BufferId,
        query: &str,
    ) -> Result<(), String> {
        if self.buffer(buf).is_some_and(|b| b.explorer.is_some()) {
            return self.explorer_set_query(buf, query);
        }
        self.set_item_query(w, buf, query)
    }

    /// Shows what nucleo matched since the last look, for every item
    /// buffer and explorer filter still matching.
    fn tick_matches(&mut self) {
        let busy: Vec<BufferId> = self
            .buffers_iter()
            .filter(|b| self.match_layer(b).is_some_and(ItemLayer::busy))
            .map(|b| b.id)
            .collect();
        for buf in busy {
            let Some(layer) = self.finder_layer(buf) else {
                continue;
            };
            if !layer.tick(0) {
                continue;
            }
            let b = self.buffer(buf).expect("buffer exists");
            if b.explorer.is_none() {
                self.refresh_items(buf, false);
            } else if !b.modified() {
                self.explorer_render(buf);
            }
        }
    }

    /// Puts more shown items in an item buffer's text when a pane's cursor
    /// or view gets within a screen of its end.
    fn grow_item_text(&mut self) {
        let mut grow = Vec::new();
        for win in self.windows_iter() {
            let area = self.window_area(win.id);
            for (pane, rect) in win.layout.rects(area) {
                let Some(p) = self.pane(pane) else { continue };
                let Some(b) = self.buffer(p.buffer).filter(|b| b.items.is_some()) else {
                    continue;
                };
                let len = b.text.len_chars();
                let row = b.text.char_to_line(p.selection.primary().cursor().min(len));
                let h = rect.height as usize;
                grow.push((b.id, row.max(p.scroll + h) + 2 * h));
            }
        }
        for (buf, rows) in grow {
            let grew = self
                .buffer_mut(buf)
                .and_then(|b| b.items.as_mut())
                .is_some_and(|l| l.want_rows(rows));
            if grew {
                self.refresh_items(buf, false);
            }
        }
    }

    /// The layer whose query filters `b`: its items or an explorer's walk.
    fn match_layer<'a>(&self, b: &'a crate::core::buffer::Buffer) -> Option<&'a ItemLayer> {
        match &b.explorer {
            Some(ex) => ex.walk.as_ref(),
            None => b.items.as_ref(),
        }
    }

    /// Whether any fuzzy match is still running (the server loop wakes
    /// soon to show more).
    pub(crate) fn matching_items(&self) -> bool {
        self.buffers_iter()
            .any(|b| self.match_layer(b).is_some_and(ItemLayer::busy))
    }

    /// Finders for the server to run.
    pub fn take_finder_spawns(&mut self) -> Vec<FinderJob> {
        std::mem::take(&mut self.finder_spawns)
    }

    /// What a finder sent. Messages of a finder that was cancelled are
    /// dropped.
    pub fn finder_input(&mut self, id: FinderId, msg: FinderMsg) {
        let Some(&(buf, _)) = self.finders.get(&id) else {
            return;
        };
        match msg {
            FinderMsg::Items(items) if self.buffer(buf).is_some_and(|b| b.explorer.is_some()) => {
                self.explorer_walked(buf, items)
            }
            FinderMsg::Items(items) => self.push_items(buf, items),
            FinderMsg::Done(result) => {
                self.finders.remove(&id);
                if let Some(layer) = self.finder_layer(buf) {
                    layer.running = false;
                    layer.truncated = result == Ok(true);
                }
                if let Err(e) = result {
                    let ws: Vec<WindowId> = self
                        .windows_iter()
                        .filter(|w| {
                            w.layout
                                .panes()
                                .iter()
                                .any(|p| self.pane(*p).is_some_and(|p| p.buffer == buf))
                        })
                        .map(|w| w.id)
                        .collect();
                    for w in ws {
                        self.set_message(w, e.clone(), true);
                    }
                }
            }
        }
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
        if !reset && b.text == text.as_str() {
            return;
        }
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
        self.tick_matches();
        self.grow_item_text();
        let mut jobs = Vec::new();
        for win in self.windows_iter() {
            let panes = win.layout.panes();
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
                let height = self
                    .text_rect(win.id, preview)
                    .map_or(0, |r| r.height as usize);
                jobs.push((win.id, b.id, list, preview, height));
            }
        }
        for (w, buf, list, preview, height) in jobs {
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
            self.show_preview(w, preview, want, end, height);
        }
    }

    /// Shows `target` in the preview pane with the cursor at `pos` (up to
    /// `end`) and its line centred; nothing, or an open error, shows a
    /// scratch buffer. An image target is placed over the pane (Kitty
    /// graphics) with a placeholder buffer under it.
    fn show_preview(
        &mut self,
        w: WindowId,
        pane: PaneId,
        want: Option<(Target, Option<ItemPos>)>,
        end: Option<ItemPos>,
        height: usize,
    ) {
        self.clear_image_preview(w, pane);
        let message = |s: &mut Session, text: &str| {
            let b = s.create_scratch(None, true);
            s.buffer_mut(b).expect("just made").set_text_untracked(text);
            b
        };
        let image_path = match &want {
            Some((Target::Path(p), _)) if crate::graphics::is_image_path(p) => Some(p.clone()),
            Some((Target::Buffer(b), _)) => self
                .buffer(*b)
                .and_then(|x| x.path.clone())
                .filter(|p| crate::graphics::is_image_path(p)),
            _ => None,
        };
        let (buf, pos) = if let Some(path) = &image_path {
            let name = path.file_name().map_or_else(
                || path.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            );
            let enabled = self.window(w).is_some_and(|win| win.options.image_preview);
            let text = if enabled {
                match self.show_image_in_pane(w, pane, path) {
                    Ok(_) => format!("[image: {name}]"),
                    Err(e) => format!("[image: {name}]\n{e}"),
                }
            } else {
                format!("[image: {name}]")
            };
            (self.image_placeholder(&text), None)
        } else {
            match want {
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
            }
        };
        let b = self.buffer(buf).expect("preview buffer exists");
        let (text, title) = (b.text.clone(), b.display_name());
        let len = text.len_chars();
        let at = pos.map_or(0, |p| pos_to_char_round_up(&text, p.row, p.col));
        let range = match end.map(|e| pos_to_char_round_up(&text, e.row, e.col)) {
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
    fn long_lists_grow_their_text_as_the_cursor_nears_the_end() {
        use crate::core::items::TEXT_ROWS;
        let mut f = fx(80, 24);
        let items = (0..500).map(|i| Item::plain(&format!("i{i}"))).collect();
        let (_, lp, _) = picker(&mut f, items);
        let lines = |f: &Fx| {
            f.s.buffer(f.s.pane(lp).unwrap().buffer)
                .unwrap()
                .text
                .len_lines()
        };
        assert_eq!(lines(&f), TEXT_ROWS);
        f.do_(crate::core::action::Action::Move(
            crate::core::motion::Motion::FileEnd,
        ));
        f.s.update_items();
        assert!(lines(&f) > TEXT_ROWS);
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
    fn preview_places_images_and_falls_back_without_graphics() {
        let mut f = fx(80, 24);
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
        png.extend_from_slice(b"\0\0\0\rIHDR\0\0\0\x04\0\0\0\x02payload");
        let img_path = f._tmp.path().join("proj").join("tiny.png");
        std::fs::write(&img_path, &png).unwrap();
        let mut img = Item::plain("tiny.png");
        img.target = Some(Target::Path(img_path));
        let txt = file_item(&f, "b.txt", "body\n", 0, 0);
        let (_, _lp, pp) = picker(&mut f, vec![img, txt]);
        // No graphics yet: placeholder text, no placement, binary unread.
        f.s.update_items();
        assert!(f.win().image_previews.is_empty());
        assert!(crate::render::render_window(&f.s, f.w).images.is_empty());
        assert!(shown(&f, pp).0.contains("[image: tiny.png]"));
        // With graphics, moving away and back binds the preview image.
        f.s.set_window_graphics(f.w, true);
        f.do_(crate::core::action::Action::Move(
            crate::core::motion::Motion::LineDown,
        ));
        f.s.update_items();
        assert!(f.win().image_previews.is_empty());
        assert_eq!(shown(&f, pp).0, "body\n");
        f.do_(crate::core::action::Action::Move(
            crate::core::motion::Motion::LineUp,
        ));
        f.s.update_items();
        // Converted off-thread: nothing bound until the load lands.
        assert!(f.win().image_previews.is_empty());
        let loads = f.s.take_image_loads();
        assert_eq!(loads.len(), 1);
        for load in loads {
            let r = load.run();
            f.s.image_loaded(load, r);
        }
        assert_eq!(f.win().image_previews.len(), 1);
        let fr = crate::render::render_window(&f.s, f.w);
        assert_eq!(fr.images.len(), 1);
        let rect = f.s.text_rect(f.w, pp).unwrap();
        let placed = fr.images[0];
        assert_eq!(
            (placed.x, placed.y, placed.cols, placed.rows),
            (rect.x, rect.y, rect.width, rect.height)
        );
        assert!(shown(&f, pp).0.contains("[image: tiny.png]"));
        // Resizing updates the rendered placement rect dynamically.
        f.s.resize(f.w, 120, 40);
        let rect2 = f.s.text_rect(f.w, pp).unwrap();
        let fr2 = crate::render::render_window(&f.s, f.w);
        assert_eq!(fr2.images.len(), 1);
        let placed2 = fr2.images[0];
        assert_eq!(
            (placed2.x, placed2.y, placed2.cols, placed2.rows),
            (rect2.x, rect2.y, rect2.width, rect2.height)
        );
        assert_ne!(rect, rect2);
        // Closing the panel (via its list pane) prunes the preview image.
        f.do_(crate::core::action::Action::ClosePane { force: false });
        f.s.prune_images();
        assert!(f.win().image_previews.is_empty());
        assert!(crate::render::render_window(&f.s, f.w).images.is_empty());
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

    fn walk(f: &Fx) -> crate::finder::WalkOpts {
        crate::finder::WalkOpts {
            cwd: f._tmp.path().join("proj"),
            hidden: false,
            ignored: false,
            exclude: Vec::new(),
            filename_first: false,
            icons: false,
        }
    }

    #[test]
    fn finders_queue_append_cancel_and_report() {
        use crate::finder::{FinderMsg, FinderSpec};
        use std::sync::atomic::Ordering;
        let mut f = fx(80, 24);
        let (list, _, _) = picker(&mut f, Vec::new());
        f.s.start_finder(list, FinderSpec::Files(walk(&f)));
        f.s.start_finder(list, FinderSpec::Files(walk(&f)));
        let jobs = f.s.take_finder_spawns();
        assert_eq!(jobs.len(), 1, "the first, cancelled job was dropped");
        let job = &jobs[0];
        f.s.finder_input(
            job.id,
            FinderMsg::Items(vec![Item::plain("a"), Item::plain("b")]),
        );
        assert_eq!(f.text(), "a\nb");
        assert!(f.s.buffer(list).unwrap().items.as_ref().unwrap().running);
        f.s.finder_input(job.id, FinderMsg::Done(Err("grep: bad".into())));
        assert_eq!(f.message().unwrap().text, "grep: bad");
        assert!(!f.s.buffer(list).unwrap().items.as_ref().unwrap().running);
        // Late messages of an ended finder are dropped.
        f.s.finder_input(job.id, FinderMsg::Items(vec![Item::plain("c")]));
        assert_eq!(f.text(), "a\nb");
        // A finder that hit its cap says so in the count.
        f.s.start_finder(list, FinderSpec::Files(walk(&f)));
        let capped = f.s.take_finder_spawns().pop().unwrap();
        f.s.finder_input(capped.id, FinderMsg::Done(Ok(true)));
        let layer = f.s.buffer(list).unwrap().items.as_ref().unwrap();
        assert_eq!(layer.count_label(), "2/2+");
        f.s.start_finder(list, FinderSpec::Files(walk(&f)));
        let layer = f.s.buffer(list).unwrap().items.as_ref().unwrap();
        assert_eq!(layer.count_label(), "2/2…", "a new run clears it");
        f.s.take_finder_spawns();
        // Removing the buffer cancels its finder.
        f.s.start_finder(list, FinderSpec::Files(walk(&f)));
        let job = f.s.take_finder_spawns().pop().unwrap();
        let id = f.win().layout.panel_of(f.focus()).unwrap();
        f.s.close_panel(f.w, id);
        assert!(job.cancel.load(Ordering::Relaxed));
        assert!(f.s.finders.is_empty());
    }

    #[test]
    fn live_grep_reruns_with_each_query() {
        use crate::core::items::Live;
        use crate::finder::{FinderMsg, FinderSpec};
        use std::sync::atomic::Ordering;
        let mut f = fx(80, 24);
        let (list, _, _) = picker(&mut f, Vec::new());
        f.s.buffer_mut(list).unwrap().items.as_mut().unwrap().live = Some(Live::Grep(walk(&f)));
        f.s.set_item_query(f.w, list, "ne").unwrap();
        let first = f.s.take_finder_spawns().pop().unwrap();
        assert_eq!(
            first.spec,
            FinderSpec::Grep {
                walk: walk(&f),
                pattern: "ne".into()
            }
        );
        f.s.finder_input(first.id, FinderMsg::Items(vec![Item::plain("x:1:1: ne")]));
        assert_eq!(f.text(), "x:1:1: ne");
        f.s.set_item_query(f.w, list, "nee").unwrap();
        assert!(first.cancel.load(Ordering::Relaxed));
        assert_eq!(f.text(), "", "items cleared for the new query");
        let second = f.s.take_finder_spawns().pop().unwrap();
        // Live items aren't filtered by the query text.
        f.s.finder_input(second.id, FinderMsg::Items(vec![Item::plain("zzz")]));
        assert_eq!(f.text(), "zzz");
        f.s.set_item_query(f.w, list, "").unwrap();
        assert!(f.s.take_finder_spawns().is_empty());
        assert_eq!(f.text(), "");
    }
}
