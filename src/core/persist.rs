//! What survives a server restart (`kill-server`, a reboot): each space, its
//! windows' tiled layouts, what every pane shows and where its cursor is,
//! and the text of unsaved buffers. Terminals restart their shell or
//! command in their last directory. Panels, undo history, `:set` options
//! and terminal scrollback are not kept.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::changeset::ChangeSet;
use crate::core::ids::{BufferId, PaneId, SpaceId};
use crate::core::layout::{Layout, Tree};
use crate::core::selection::{Range, Selection};
use crate::core::session::{Session, Window};

#[derive(Serialize, Deserialize, Debug, PartialEq, Default)]
pub struct Snapshot {
    pub spaces: Vec<SpaceSnap>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct SpaceSnap {
    pub name: String,
    pub root: PathBuf,
    /// Least recently used first, so the last one is reattached first.
    pub windows: Vec<WindowSnap>,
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
        let spaces = self.spaces().map(|sp| {
            let mut wins: Vec<&Window> =
                sp.windows.iter().filter_map(|w| self.window(*w)).collect();
            wins.sort_by_key(|w| w.detached_at.unwrap_or(u64::MAX));
            SpaceSnap {
                name: sp.name.clone(),
                root: sp.root.clone(),
                windows: wins.into_iter().map(|w| self.window_snap(w)).collect(),
            }
        });
        Snapshot {
            spaces: spaces.collect(),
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
        for sp in snap.spaces {
            let space = self.create_space(Some(&sp.name), sp.root);
            for w in sp.windows {
                self.restore_window(space, w);
            }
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
}
