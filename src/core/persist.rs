//! What survives a server restart (`kill-server`, a reboot): each space, its
//! windows' tiled layouts, what every pane shows and where its cursor is,
//! the text of unsaved buffers, and marks. Terminals restart their shell or
//! command in their last directory. Panels, `:set` options and terminal
//! scrollback are not kept. Undo history is not in the snapshot: with
//! `undofile` (default on) each file's history goes to its own undo file
//! under `<state_dir>/undo/`, reloaded only while the file's text still
//! matches the saved hash.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::changeset::ChangeSet;
use crate::core::history::History;
use crate::core::ids::{BufferId, PaneId, SpaceId};
use crate::core::layout::{Layout, Tree};
use crate::core::selection::{Range, Selection};
use crate::core::session::{Session, Window};

pub(crate) const MAX_LAST_POSITIONS: usize = 500;

#[derive(Serialize, Deserialize, Debug, PartialEq, Default)]
pub struct Snapshot {
    pub spaces: Vec<SpaceSnap>,
    #[serde(default)]
    pub last_positions: Vec<(PathBuf, usize, usize)>,
    #[serde(default)]
    pub marks: Vec<crate::core::marks::Mark>,
    /// Least recently shown first, like `last_positions`.
    #[serde(default)]
    pub recent_files: Vec<PathBuf>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct SpaceSnap {
    pub name: String,
    pub root: PathBuf,
    /// Least recently used first, so the last one is reattached first.
    pub windows: Vec<WindowSnap>,
    /// Unsaved files of this space that no tiled pane shows (bufferline
    /// tabs, panels); one in no space is kept with the first space.
    #[serde(default)]
    pub hidden: Vec<HiddenSnap>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
pub struct HiddenSnap {
    pub path: PathBuf,
    pub unsaved: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct WindowSnap {
    pub width: u16,
    pub height: u16,
    pub layout: Tree,
    pub focus: PaneId,
    pub panes: Vec<PaneSnap>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct PaneSnap {
    /// The pane's id when saved; only links `layout` and `focus` to it.
    pub id: PaneId,
    pub shows: Shows,
    pub anchor: usize,
    pub head: usize,
    pub scroll: usize,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub enum Shows {
    File {
        path: PathBuf,
        unsaved: Option<String>,
    },
    Dir(PathBuf),
    Term {
        cwd: PathBuf,
        cmd: Option<String>,
    },
    /// A scratch buffer's text; pickers and other generated buffers come
    /// back as an empty scratch.
    Text(String),
}

impl Session {
    pub fn snapshot(&self) -> Snapshot {
        let mut last_positions = self.last_positions.clone();
        let shown: std::collections::HashSet<BufferId> = self
            .windows_iter()
            .flat_map(|w| w.layout.tiled_tree().panes())
            .filter_map(|p| self.pane(p).map(|p| p.buffer))
            .collect();
        let mut hidden: Vec<(BufferId, HiddenSnap)> = self
            .buffers_iter()
            .filter(|b| !shown.contains(&b.id) && b.modified() && !b.nofile)
            .filter_map(|b| {
                let path = b.path.clone()?;
                let unsaved = b.text.to_string();
                Some((b.id, HiddenSnap { path, unsaved }))
            })
            .collect();
        hidden.sort_by(|a, b| a.1.path.cmp(&b.1.path));
        let mut spaces: Vec<SpaceSnap> = self
            .spaces()
            .map(|sp| {
                let mut wins: Vec<&Window> =
                    sp.windows.iter().filter_map(|w| self.window(*w)).collect();
                wins.sort_by_key(|w| w.detached_at.unwrap_or(u64::MAX));
                for w in &wins {
                    for pid in w.layout.tiled_tree().panes() {
                        if let Some(p) = self.pane(pid)
                            && let Some((path, line, col)) =
                                self.pane_file_position(p.buffer, &p.selection)
                        {
                            push_last_position(&mut last_positions, path, line, col);
                        }
                    }
                }
                SpaceSnap {
                    name: sp.name.clone(),
                    root: sp.root.clone(),
                    windows: wins.into_iter().map(|w| self.window_snap(w)).collect(),
                    hidden: Vec::new(),
                }
            })
            .collect();
        for (sp, snap) in self.spaces().zip(&mut spaces) {
            snap.hidden = hidden
                .iter()
                .filter(|(b, _)| sp.buffers.contains(b))
                .map(|(_, h)| h.clone())
                .collect();
        }
        let homeless = hidden
            .into_iter()
            .filter(|(b, _)| !self.spaces().any(|sp| sp.buffers.contains(b)));
        if let Some(first) = spaces.first_mut() {
            first.hidden.extend(homeless.map(|(_, h)| h));
        }
        Snapshot {
            spaces,
            last_positions,
            marks: self.marks.clone(),
            recent_files: self.recent_files.clone(),
        }
    }

    fn window_snap(&self, w: &Window) -> WindowSnap {
        let layout = w.layout.tiled_tree();
        let ids = layout.panes();
        let panes = ids.iter().filter_map(|p| self.pane(*p)).map(|p| {
            let r = p.selection.primary();
            PaneSnap {
                id: p.id,
                shows: self.shows(p.buffer),
                anchor: r.anchor,
                head: r.head,
                scroll: p.scroll,
            }
        });
        WindowSnap {
            width: w.width,
            height: w.height,
            // Focus in a panel falls back to the first tiled pane.
            focus: if ids.contains(&w.focus) {
                w.focus
            } else {
                ids[0]
            },
            panes: panes.collect(),
            layout,
        }
    }

    fn shows(&self, b: BufferId) -> Shows {
        let Some(buf) = self.buffer(b) else {
            return Shows::Text(String::new());
        };
        if let Some(t) = &buf.term {
            let cwd = t.screen.cwd().unwrap_or(&t.cwd).clone();
            return Shows::Term {
                cwd,
                cmd: t.cmd.clone(),
            };
        }
        if let Some(ex) = &buf.explorer {
            return Shows::Dir(ex.root.clone());
        }
        match &buf.path {
            _ if buf.nofile => Shows::Text(String::new()),
            Some(path) => Shows::File {
                path: path.clone(),
                unsaved: buf.modified().then(|| buf.text.to_string()),
            },
            None => Shows::Text(buf.text.to_string()),
        }
    }

    /// Recreates the snapshot's spaces with every window detached, so the
    /// next `neo` in a project reattaches its most recent window.
    pub fn restore(&mut self, snap: Snapshot) {
        self.last_positions = snap.last_positions;
        self.marks = snap.marks;
        self.recent_files = snap.recent_files;
        if self.recent_files.len() > MAX_LAST_POSITIONS {
            let drop_n = self.recent_files.len() - MAX_LAST_POSITIONS;
            self.recent_files.drain(..drop_n);
        }
        if self.last_positions.len() > MAX_LAST_POSITIONS {
            let drop_n = self.last_positions.len() - MAX_LAST_POSITIONS;
            self.last_positions.drain(..drop_n);
        }
        for sp in snap.spaces {
            let space = self.create_space(Some(&sp.name), sp.root);
            for w in sp.windows {
                self.restore_window(space, w);
            }
            for h in sp.hidden {
                let shows = Shows::File {
                    path: h.path,
                    unsaved: Some(h.unsaved),
                };
                let buf = self.restore_buffer(space, shows);
                let sp = self.space_mut(space).expect("space exists");
                if !sp.buffers.contains(&buf) {
                    sp.buffers.push(buf);
                }
            }
        }
        // Restored files are opened like any other: plugins that decorate
        // on `BufOpen` (pattern syntax, todo comments, …) see them too.
        let files: Vec<BufferId> = self
            .buffers_iter()
            .filter(|b| b.path.is_some() && b.items.is_none() && b.explorer.is_none())
            .map(|b| b.id)
            .collect();
        for buf in files {
            self.emit_event("BufOpen", None, Some(buf), None);
        }
    }

    fn restore_window(&mut self, space: SpaceId, snap: WindowSnap) {
        let mut panes: HashMap<PaneId, PaneSnap> =
            snap.panes.into_iter().map(|p| (p.id, p)).collect();
        let mut ids = HashMap::new();
        let tree = snap.layout.map(&mut |old| {
            let new = self.restore_pane(space, panes.remove(&old));
            ids.insert(old, new);
            new
        });
        let Some(layout) = Layout::from_tree(tree) else {
            return;
        };
        let focus = ids
            .get(&snap.focus)
            .copied()
            .unwrap_or_else(|| layout.tiled_panes()[0]);
        let w = self.new_window(space, layout, focus, snap.width, snap.height);
        self.detach(w);
    }

    fn restore_pane(&mut self, space: SpaceId, snap: Option<PaneSnap>) -> PaneId {
        let (shows, anchor, head, scroll) = match snap {
            Some(p) => (p.shows, p.anchor, p.head, p.scroll),
            None => (Shows::Text(String::new()), 0, 0, 0),
        };
        let buf = self.restore_buffer(space, shows);
        let sp = self.space_mut(space).expect("space exists");
        if !sp.buffers.contains(&buf) {
            sp.buffers.push(buf);
        }
        let pane = self.new_pane(buf);
        let len = self.buffer(buf).map_or(0, |b| b.text.len_chars());
        let p = self.pane_mut(pane).expect("just made");
        p.selection = Selection::single(Range::new(anchor, head)).clamp(len);
        p.scroll = scroll;
        pane
    }

    fn restore_buffer(&mut self, space: SpaceId, shows: Shows) -> BufferId {
        let root = self
            .space(space)
            .map(|s| s.root.clone())
            .unwrap_or_default();
        let (buf, text) = match shows {
            Shows::File { path, unsaved } => match self.load_buffer(&path, Some(space)) {
                Ok(b) => (b, unsaved),
                // Keep unsaved text of a file that can't be read any more.
                Err(_) => (self.add_scratch(), unsaved),
            },
            Shows::Dir(path) => match self.open_explorer(&path) {
                Ok(b) => (b, None),
                Err(_) => (self.add_scratch(), None),
            },
            Shows::Term { cwd, cmd } => {
                let cwd = if cwd.is_dir() { cwd } else { root };
                (self.create_terminal(cwd, cmd, None, 80, 24), None)
            }
            Shows::Text(text) => (self.add_scratch(), Some(text)),
        };
        if let Some(text) = text
            && let Some(b) = self.buffer_mut(buf)
            && !b.modified()
            && b.text != text.as_str()
        {
            // An edit, not a load: the buffer shows as modified and `u` undoes it.
            let len = b.text.len_chars();
            let sel = Selection::single(Range::point(0, len));
            let after = Selection::single(Range::point(0, len));
            b.edit(
                ChangeSet::from_changes(len, [(0, len, Some(text))]),
                &sel,
                &after,
                None,
            );
        }
        buf
    }
}

pub(crate) fn push_last_position(
    list: &mut Vec<(PathBuf, usize, usize)>,
    path: PathBuf,
    line: usize,
    col: usize,
) {
    list.retain(|(p, _, _)| p != &path);
    list.push((path, line, col));
    if list.len() > MAX_LAST_POSITIONS {
        let extra = list.len() - MAX_LAST_POSITIONS;
        list.drain(..extra);
    }
}

/// Records `path` as most recently shown, deduped and capped.
pub(crate) fn push_recent(list: &mut Vec<PathBuf>, path: PathBuf) {
    list.retain(|p| p != &path);
    list.push(path);
    if list.len() > MAX_LAST_POSITIONS {
        let extra = list.len() - MAX_LAST_POSITIONS;
        list.drain(..extra);
    }
}

pub(crate) fn fnv1a_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

pub(crate) fn fnv1a_rope(rope: &ropey::Rope) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for chunk in rope.chunks() {
        for &b in chunk.as_bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

#[derive(Serialize, Deserialize)]
struct UndoFile {
    version: u8,
    path: PathBuf,
    content_hash: u64,
    saved: usize,
    history: History,
}

const UNDO_FILE_VERSION: u8 = 1;

fn undo_file_path(state_dir: &Path, path: &Path) -> PathBuf {
    let key = fnv1a_bytes(path.as_os_str().as_encoded_bytes());
    state_dir.join("undo").join(format!("{key:016x}.bin"))
}

pub(crate) fn save_undo_file(
    state_dir: &Path,
    path: &Path,
    text: &ropey::Rope,
    history: &History,
    saved: usize,
) {
    let target = undo_file_path(state_dir, path);
    if history.len() <= 1 {
        let _ = std::fs::remove_file(&target);
        return;
    }
    let Some(dir) = target.parent() else {
        return;
    };
    if let Err(e) = std::fs::create_dir_all(dir) {
        eprintln!("undo: {}: {e}", dir.display());
        return;
    }
    let payload = UndoFile {
        version: UNDO_FILE_VERSION,
        path: path.to_path_buf(),
        content_hash: fnv1a_rope(text),
        saved,
        history: history.clone(),
    };
    let Ok(bytes) = postcard::to_allocvec(&payload) else {
        return;
    };
    let tmp = target.with_extension(format!("neo-{}.tmp", std::process::id()));
    if let Err(e) = write_private(&tmp, &target, &bytes) {
        eprintln!("undo: {}: {e}", target.display());
    }
}

/// Writes `bytes` to `target` via `tmp` (temp-and-rename) as a 0600 file.
/// A leftover `tmp` (or a symlink planted there) is removed, never reused:
/// `mode` only applies to a file this call creates.
pub(crate) fn write_private(tmp: &Path, target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let _ = std::fs::remove_file(tmp);
    let res = (|| {
        let mut f = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(tmp, target)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    res
}

pub(crate) fn load_undo_file(
    state_dir: &Path,
    path: &Path,
    text: &ropey::Rope,
) -> Option<(History, usize)> {
    let file = undo_file_path(state_dir, path);
    let bytes = match std::fs::read(&file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => {
            eprintln!("undo: {}: {e}", file.display());
            return None;
        }
    };
    let Ok(data) = postcard::from_bytes::<UndoFile>(&bytes) else {
        eprintln!("undo: ignoring corrupt undo file {}", file.display());
        return None;
    };
    if data.version != UNDO_FILE_VERSION
        || data.path != path
        || data.content_hash != fnv1a_rope(text)
        || !data.history.validate(text.len_chars())
    {
        eprintln!("undo: ignoring stale undo file for {}", path.display());
        return None;
    }
    Some((data.history, data.saved))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::Action::*;
    use crate::core::action::tests::fx;
    use crate::core::layout::Axis;
    use crate::core::session::SpaceRequest;

    #[test]
    fn snapshot_round_trips_layout_files_and_unsaved_text() {
        let mut f = fx(80, 24);
        f.dirty_file(f.w, "f.txt");
        std::fs::write(f.root().join("g.txt"), "gee\n").unwrap();
        f.do_(SplitPane(Axis::Row));
        f.s.apply(
            f.w,
            OpenFile {
                path: f.root().join("g.txt"),
                force: false,
            },
        )
        .unwrap();
        f.do_(SplitPane(Axis::Column));
        f.do_(RenameSpace(Some("backend".into())));
        let term =
            f.s.create_terminal(f.root(), Some("top".into()), None, 80, 24);
        f.s.show_buffer(f.w, term);
        let snap = f.s.snapshot();
        let json = serde_json::to_vec(&snap).unwrap();

        let mut s = Session::new("t");
        s.restore(serde_json::from_slice(&json).unwrap());
        assert_eq!(s.snapshot(), snap.renumbered(&s.snapshot()));
        let w = s.attach(&f.root(), &SpaceRequest::Auto, 80, 24);
        let win = s.window(w).unwrap();
        assert_eq!(s.space(win.space).unwrap().name, "backend");
        assert_eq!(win.layout.tiled_panes().len(), 3);
        let first = s.pane(win.layout.tiled_panes()[0]).unwrap().buffer;
        assert!(s.buffer(first).unwrap().modified(), "unsaved edit restored");
        assert_eq!(s.term_spawns.len(), 1);
        assert_eq!(s.term_spawns[0].cmd.as_deref(), Some("top"));
    }

    #[test]
    fn snapshot_keeps_unsaved_buffers_no_pane_shows() {
        let mut f = fx(80, 24);
        f.dirty_file(f.w, "a.txt");
        for name in ["c.txt", "b.txt"] {
            let path = f.root().join(name);
            std::fs::write(&path, "clean\n").unwrap();
            f.s.apply(f.w, OpenFile { path, force: false }).unwrap();
        }
        let snap = f.s.snapshot();

        let mut s = Session::new("t");
        s.restore(serde_json::from_slice(&serde_json::to_vec(&snap).unwrap()).unwrap());
        let a = s
            .buffer_for_file(&f.root().join("a.txt"))
            .expect("a restored");
        let buf = s.buffer(a).unwrap();
        assert!(buf.modified());
        assert_eq!(buf.text.to_string(), "xa\n");
        assert!(s.buffer_for_file(&f.root().join("c.txt")).is_none());
        let w = s.attach(&f.root(), &SpaceRequest::Auto, 80, 24);
        assert!(s.tab_buffers(w).contains(&a), "a is in the bufferline");
    }

    #[test]
    fn undo_file_is_private_even_over_a_stale_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("f.txt");
        let target = undo_file_path(tmp.path(), &path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        let stale = target.with_extension(format!("neo-{}.tmp", std::process::id()));
        std::fs::write(&stale, "old").unwrap();
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut buf = crate::core::buffer::Buffer::scratch(BufferId(1));
        let len = buf.text.len_chars();
        let sel = Selection::single(Range::point(0, len));
        buf.edit(
            ChangeSet::from_changes(len, [(0, len, Some("x".into()))]),
            &sel,
            &sel,
            None,
        );
        buf.commit_pending();
        let (hist, saved) = buf.history_for_save();
        save_undo_file(tmp.path(), &path, &buf.text, hist, saved);
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    impl Snapshot {
        /// `self` with pane ids taken from `other`, which has the same shape.
        fn renumbered(mut self, other: &Snapshot) -> Snapshot {
            for (a, b) in self.spaces.iter_mut().zip(&other.spaces) {
                for (wa, wb) in a.windows.iter_mut().zip(&b.windows) {
                    let map: HashMap<PaneId, PaneId> = wa
                        .panes
                        .iter()
                        .zip(&wb.panes)
                        .map(|(x, y)| (x.id, y.id))
                        .collect();
                    wa.layout = wa.layout.clone().map(&mut |p| map[&p]);
                    wa.focus = map[&wa.focus];
                    for p in &mut wa.panes {
                        p.id = map[&p.id];
                    }
                }
            }
            self
        }
    }

    #[test]
    fn restores_last_cursor_position_and_skips_commit_msg() {
        let mut f = fx(80, 24);
        let root = f.root();
        let p = root.join("notes.txt");
        let other = root.join("other.txt");
        let commit = root.join("COMMIT_EDITMSG");
        std::fs::write(&p, "aaa\nbbbbb\nccc\n").unwrap();
        std::fs::write(&other, "hello\n").unwrap();
        std::fs::write(&commit, "msg\n").unwrap();

        f.s.open_file(f.w, &p).unwrap();
        // Move to line 1, col 3 (`bbb|bb`).
        f.do_(Move(crate::core::motion::Motion::LineDown));
        f.with(Move(crate::core::motion::Motion::CharRight), 3, '"')
            .unwrap();
        assert_eq!(f.sel().primary(), Range::new(7, 8));

        // Switch away to record `p`'s cursor, then open `COMMIT_EDITMSG` at line 0 col 2.
        f.s.open_file(f.w, &other).unwrap();
        f.s.open_file(f.w, &commit).unwrap();
        f.with(Move(crate::core::motion::Motion::CharRight), 2, '"')
            .unwrap();
        let snap = f.s.snapshot();

        // Snapshot into a fresh session preserves cursor position for `p`, skips `COMMIT_EDITMSG`.
        let mut s = Session::new("t");
        s.restore(serde_json::from_slice(&serde_json::to_vec(&snap).unwrap()).unwrap());
        let w = s.attach(&root, &SpaceRequest::Auto, 80, 24);
        s.open_file(w, &p).unwrap();
        let pane = s.window(w).unwrap().focus;
        assert_eq!(s.pane(pane).unwrap().selection.primary(), Range::new(7, 8));
        s.open_file(w, &commit).unwrap();
        let pane = s.window(w).unwrap().focus;
        assert_eq!(s.pane(pane).unwrap().selection.primary(), Range::new(0, 1));

        // Cap evicts oldest entry beyond MAX_LAST_POSITIONS (500).
        let mut list = Vec::new();
        for i in 0..505 {
            push_last_position(&mut list, root.join(format!("f{i}.txt")), i, 0);
        }
        assert_eq!(list.len(), MAX_LAST_POSITIONS);
        assert_eq!(list[0].0, root.join("f5.txt"));
    }

    #[test]
    fn persistent_undo_survives_restart_and_rejects_external_edit() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        let state = tmp.path().join("state");
        std::fs::create_dir_all(&root).unwrap();
        let file_path = root.join("work.txt");
        std::fs::write(&file_path, "first\n").unwrap();

        {
            let mut s = Session::new("t1");
            s.set_state_dir(state.clone());
            let w = s.attach(&root, &SpaceRequest::Auto, 80, 24);
            s.open_file(w, &file_path).unwrap();
            s.apply(w, EnterInsert(crate::core::action::InsertPos::LineEnd))
                .unwrap();
            for c in " second".chars() {
                s.apply(w, InsertChar(c)).unwrap();
            }
            s.apply(w, ExitInsert).unwrap();
            s.apply(w, crate::core::action::Action::Write { path: None })
                .unwrap();
            assert_eq!(
                std::fs::read_to_string(&file_path).unwrap(),
                "first second\n"
            );
            s.try_shutdown(false).unwrap();
        }

        // Reopen in fresh session: undo restores pre-save text ("first\n").
        {
            let mut s = Session::new("t2");
            s.set_state_dir(state.clone());
            let w = s.attach(&root, &SpaceRequest::Auto, 80, 24);
            s.open_file(w, &file_path).unwrap();
            let b = s.pane(s.window(w).unwrap().focus).unwrap().buffer;
            assert_eq!(s.buffer(b).unwrap().text.to_string(), "first second\n");
            s.apply(w, Undo).unwrap();
            assert_eq!(s.buffer(b).unwrap().text.to_string(), "first\n");
        }

        // External edit on disk invalidates stale undo file cleanly.
        std::fs::write(&file_path, "external\n").unwrap();
        {
            let mut s = Session::new("t3");
            s.set_state_dir(state);
            let w = s.attach(&root, &SpaceRequest::Auto, 80, 24);
            s.open_file(w, &file_path).unwrap();
            let b = s.pane(s.window(w).unwrap().focus).unwrap().buffer;
            assert_eq!(s.buffer(b).unwrap().text.to_string(), "external\n");
            s.apply(w, Undo).unwrap();
            assert_eq!(s.buffer(b).unwrap().text.to_string(), "external\n");
            let msg = s.window(w).unwrap().message.as_ref().unwrap().text.clone();
            assert!(msg.contains("already at oldest change"), "{msg}");
        }
    }
}
