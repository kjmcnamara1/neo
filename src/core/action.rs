use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::core::buffer::OpenError;
use crate::core::ids::WindowId;
use crate::core::layout::{Axis, Direction, Rect};
use crate::core::session::{Session, Window};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    SplitPane(Axis),
    ClosePane,
    FocusPane(Direction),
    ScrollLines(isize),
    ScrollHalfPage { down: bool },
    OpenFile(PathBuf),
    CloseWindow,
    CloseSpace,
    QuitSession,
}

#[derive(thiserror::Error, Debug)]
pub enum ActionError {
    #[error("no such window")]
    NoSuchWindow,
    #[error("open failed: {0}")]
    Open(#[from] OpenError),
}

impl Window {
    pub fn area(&self) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        }
    }
}

impl Session {
    pub fn apply(&mut self, w: WindowId, action: Action) -> Result<(), ActionError> {
        let win = self.window(w).ok_or(ActionError::NoSuchWindow)?;
        let (focus, area, space) = (win.focus, win.area(), win.space);
        match action {
            Action::SplitPane(axis) => {
                let pane = self.pane(focus).expect("focused pane exists");
                let (buffer, scroll) = (pane.buffer, pane.scroll);
                let new = self.new_pane(buffer);
                self.pane_mut(new).expect("new pane exists").scroll = scroll;
                let win = self.window_mut(w).expect("window exists");
                win.layout.split(focus, new, axis);
                win.focus = new;
            }
            Action::ClosePane => {
                let panes = win.layout.panes();
                if panes.len() <= 1 {
                    self.close_window(w);
                    return Ok(());
                }
                let idx = panes.iter().position(|p| *p == focus).unwrap_or(0);
                let win = self.window_mut(w).expect("window exists");
                if win.layout.remove(focus) {
                    let remaining = win.layout.panes();
                    win.focus = remaining[idx.saturating_sub(1).min(remaining.len() - 1)];
                    self.drop_pane(focus);
                }
            }
            Action::FocusPane(dir) => {
                if let Some(next) = win.layout.neighbor(area, focus, dir) {
                    self.window_mut(w).expect("window exists").focus = next;
                }
            }
            Action::ScrollLines(n) => self.scroll_focused(w, n),
            Action::ScrollHalfPage { down } => {
                let height = win
                    .layout
                    .rects(area)
                    .into_iter()
                    .find(|(p, _)| *p == focus)
                    .map_or(0, |(_, r)| r.height);
                let n = (height / 2).max(1) as isize;
                self.scroll_focused(w, if down { n } else { -n });
            }
            Action::OpenFile(path) => {
                self.open_file(w, &path)?;
            }
            Action::CloseWindow => self.close_window(w),
            Action::CloseSpace => self.close_space(space),
            Action::QuitSession => self.quit(),
        }
        Ok(())
    }

    fn scroll_focused(&mut self, w: WindowId, delta: isize) {
        let focus = self.window(w).expect("window exists").focus;
        let pane = self.pane(focus).expect("focused pane exists");
        let last = self
            .buffer(pane.buffer)
            .map_or(0, |b| b.line_count().saturating_sub(1));
        let next = pane.scroll.saturating_add_signed(delta).min(last);
        self.pane_mut(focus).expect("focused pane exists").scroll = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ids::PaneId;
    use crate::core::session::SpaceRequest;
    use Action::*;

    struct Fx {
        _tmp: tempfile::TempDir,
        s: Session,
        w: WindowId,
    }

    fn fx(width: u16, height: u16) -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let mut s = Session::new("t");
        let w = s.attach(&root, &SpaceRequest::Auto, width, height);
        Fx { _tmp: tmp, s, w }
    }

    impl Fx {
        fn win(&self) -> &Window {
            self.s.window(self.w).unwrap()
        }
        fn focus(&self) -> PaneId {
            self.win().focus
        }
        fn buffer_of(&self, p: PaneId) -> crate::core::ids::BufferId {
            self.s.pane(p).unwrap().buffer
        }
        fn scroll(&self) -> usize {
            self.s.pane(self.focus()).unwrap().scroll
        }
        fn open_lines(&mut self, n: usize) {
            let body = (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join("\n");
            let p = self._tmp.path().join("f.txt");
            std::fs::write(&p, body).unwrap();
            self.s.apply(self.w, OpenFile(p)).unwrap();
        }
    }

    #[test]
    fn split_focuses_new_pane_same_buffer() {
        let mut f = fx(80, 24);
        let old = f.focus();
        f.s.apply(f.w, SplitPane(Axis::Row)).unwrap();
        assert_eq!(f.win().layout.panes().len(), 2);
        assert_ne!(f.focus(), old);
        assert_eq!(f.buffer_of(f.focus()), f.buffer_of(old));
    }

    #[test]
    fn split_copies_scroll() {
        let mut f = fx(80, 24);
        f.open_lines(50);
        f.s.apply(f.w, ScrollLines(7)).unwrap();
        f.s.apply(f.w, SplitPane(Axis::Column)).unwrap();
        assert_eq!(f.scroll(), 7);
    }

    #[test]
    fn close_pane_refocuses_previous() {
        let mut f = fx(80, 24);
        f.s.apply(f.w, SplitPane(Axis::Row)).unwrap();
        f.s.apply(f.w, SplitPane(Axis::Row)).unwrap();
        let panes = f.win().layout.panes();
        assert_eq!(f.focus(), panes[2]);
        f.s.apply(f.w, ClosePane).unwrap();
        assert_eq!(f.focus(), panes[1]);
        assert_eq!(f.win().layout.panes(), vec![panes[0], panes[1]]);
        assert!(f.s.pane(panes[2]).is_none());
    }

    #[test]
    fn close_first_pane_focuses_new_first() {
        let mut f = fx(80, 24);
        f.s.apply(f.w, SplitPane(Axis::Row)).unwrap();
        f.s.apply(f.w, FocusPane(Direction::Left)).unwrap();
        let panes = f.win().layout.panes();
        f.s.apply(f.w, ClosePane).unwrap();
        assert_eq!(f.focus(), panes[1]);
    }

    #[test]
    fn close_last_pane_closes_window() {
        let mut f = fx(80, 24);
        f.s.apply(f.w, ClosePane).unwrap();
        assert!(f.s.window(f.w).is_none());
    }

    #[test]
    fn focus_moves_by_direction() {
        let mut f = fx(80, 24);
        let p1 = f.focus();
        f.s.apply(f.w, SplitPane(Axis::Row)).unwrap();
        f.s.apply(f.w, FocusPane(Direction::Left)).unwrap();
        assert_eq!(f.focus(), p1);
        f.s.apply(f.w, FocusPane(Direction::Left)).unwrap();
        assert_eq!(f.focus(), p1);
    }

    #[test]
    fn scroll_clamps() {
        let mut f = fx(80, 24);
        f.open_lines(10);
        f.s.apply(f.w, ScrollLines(-5)).unwrap();
        assert_eq!(f.scroll(), 0);
        f.s.apply(f.w, ScrollLines(100)).unwrap();
        assert_eq!(f.scroll(), 9);
        f.s.apply(f.w, ScrollLines(-3)).unwrap();
        assert_eq!(f.scroll(), 6);
    }

    #[test]
    fn half_page_uses_pane_height() {
        let mut f = fx(80, 21);
        f.open_lines(100);
        f.s.apply(f.w, ScrollHalfPage { down: true }).unwrap();
        assert_eq!(f.scroll(), 10);
        f.s.apply(f.w, ScrollHalfPage { down: false }).unwrap();
        assert_eq!(f.scroll(), 0);
    }

    #[test]
    fn open_file_action_and_error() {
        let mut f = fx(80, 24);
        f.open_lines(3);
        let b = f.buffer_of(f.focus());
        assert!(f.s.buffer(b).unwrap().path.is_some());
        let dir = f._tmp.path().to_path_buf();
        let r = f.s.apply(f.w, OpenFile(dir));
        assert!(matches!(r, Err(ActionError::Open(OpenError::IsDirectory))));
    }

    #[test]
    fn close_window_action() {
        let mut f = fx(80, 24);
        f.s.apply(f.w, CloseWindow).unwrap();
        assert!(f.s.window(f.w).is_none());
    }

    #[test]
    fn close_space_via_action_removes_sibling_windows() {
        let mut f = fx(80, 24);
        let root = f._tmp.path().join("proj");
        let w2 = f.s.attach(&root, &SpaceRequest::Auto, 80, 24);
        assert_ne!(f.w, w2);
        f.s.apply(f.w, CloseSpace).unwrap();
        assert!(f.s.window(w2).is_none());
        assert!(f.s.window(f.w).is_none());
    }

    #[test]
    fn quit_session_action() {
        let mut f = fx(80, 24);
        f.s.apply(f.w, QuitSession).unwrap();
        assert!(f.s.is_finished());
    }

    #[test]
    fn apply_unknown_window_errors() {
        let mut f = fx(80, 24);
        let r = f.s.apply(WindowId(999), ClosePane);
        assert!(matches!(r, Err(ActionError::NoSuchWindow)));
        let r = f.s.apply(WindowId(999), OpenFile(PathBuf::from("/x")));
        assert!(matches!(r, Err(ActionError::NoSuchWindow)));
    }
}
