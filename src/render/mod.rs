pub mod grid;

pub use grid::{Cell, CellUpdate, Grid};

use crate::core::ids::WindowId;
use crate::core::layout::Axis;
use crate::core::session::Session;

pub struct Frame {
    pub grid: Grid,
    pub cursor: Option<(u16, u16)>,
}

pub fn render_window(session: &Session, w: WindowId) -> Frame {
    let Some(win) = session.window(w) else {
        return Frame {
            grid: Grid::new(0, 0),
            cursor: None,
        };
    };
    let mut grid = Grid::new(win.width, win.height);
    let mut cursor = None;
    let area = win.area();

    for (pane_id, rect) in win.layout.rects(area) {
        if rect.width == 0 || rect.height == 0 {
            continue;
        }
        if pane_id == win.focus {
            cursor = Some((rect.x, rect.y));
        }
        let Some(pane) = session.pane(pane_id) else {
            continue;
        };
        let Some(buffer) = session.buffer(pane.buffer) else {
            continue;
        };
        for row in 0..rect.height {
            let idx = pane.scroll.saturating_add(row as usize);
            if idx >= buffer.line_count() {
                break;
            }
            grid.put_line(rect.x, rect.y + row, rect.width, &buffer.line(idx));
        }
    }

    for (rect, axis) in win.layout.separators(area) {
        let sym = match axis {
            Axis::Row => "│",
            Axis::Column => "─",
        };
        for dy in 0..rect.height {
            for dx in 0..rect.width {
                grid.set(rect.x.saturating_add(dx), rect.y.saturating_add(dy), sym);
            }
        }
    }

    Frame { grid, cursor }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::Action;
    use crate::core::layout::Axis;
    use crate::core::session::SpaceRequest;

    struct Fx {
        _tmp: tempfile::TempDir,
        s: Session,
        w: WindowId,
    }

    fn fx(width: u16, height: u16, content: &str) -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let mut s = Session::new("t");
        let w = s.attach(&root, &SpaceRequest::Auto, width, height);
        let p = tmp.path().join("f.txt");
        std::fs::write(&p, content).unwrap();
        s.apply(w, Action::OpenFile(p)).unwrap();
        Fx { _tmp: tmp, s, w }
    }

    #[test]
    fn renders_buffer_lines_from_scroll() {
        let mut f = fx(10, 3, "a\nb\nc\nd");
        f.s.apply(f.w, Action::ScrollLines(1)).unwrap();
        let frame = render_window(&f.s, f.w);
        assert_eq!(
            frame.grid.lines(),
            vec!["b         ", "c         ", "d         "]
        );
        assert_eq!(frame.cursor, Some((0, 0)));
    }

    #[test]
    fn row_split_draws_separator() {
        let mut f = fx(5, 2, "xy");
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        let frame = render_window(&f.s, f.w);
        assert_eq!(frame.grid.lines(), vec!["xy│xy", "  │  "]);
        assert_eq!(frame.cursor, Some((3, 0)));
    }

    #[test]
    fn column_split_draws_separator() {
        let mut f = fx(3, 3, "xy");
        f.s.apply(f.w, Action::SplitPane(Axis::Column)).unwrap();
        let frame = render_window(&f.s, f.w);
        assert_eq!(frame.grid.lines()[1], "───");
    }

    #[test]
    fn render_zero_size_window() {
        for (w, h) in [(0u16, 0u16), (1, 1), (2, 1)] {
            let mut f = fx(10, 10, "xy\nz");
            f.s.resize(f.w, w, h);
            for _ in 0..3 {
                f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
                f.s.apply(f.w, Action::SplitPane(Axis::Column)).unwrap();
            }
            let frame = render_window(&f.s, f.w);
            assert_eq!(frame.grid.width, w);
            assert_eq!(frame.grid.height, h);
        }
    }

    #[test]
    fn unknown_window_is_empty() {
        let f = fx(4, 2, "x");
        let mut other = Session::new("o");
        let _ = &f;
        let w2 = other.attach(f._tmp.path(), &SpaceRequest::Auto, 1, 1);
        other.close_window(w2);
        let frame = render_window(&other, w2);
        assert_eq!(frame.grid.width, 0);
        assert_eq!(frame.cursor, None);
    }
}
