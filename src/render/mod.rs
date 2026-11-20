pub mod grid;
pub mod style;

pub use grid::{Cell, CellUpdate, Grid};
pub use style::{Color, Style};

use crate::core::buffer::Buffer;
use crate::core::ids::WindowId;
use crate::core::layout::{Axis, Rect};
use crate::core::mode::Mode;
use crate::core::session::{Pane, Session};
use crate::core::text::inside_crlf;
use crate::core::visual::{char_col, layout_line};
use crate::highlight::Highlights;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CursorShape {
    #[default]
    Block,
    Bar,
    Underline,
}

pub struct Frame {
    pub grid: Grid,
    pub cursor: Option<(u16, u16)>,
    pub cursor_shape: CursorShape,
}

fn empty_frame() -> Frame {
    Frame {
        grid: Grid::new(0, 0),
        cursor: None,
        cursor_shape: CursorShape::default(),
    }
}

pub fn render_window(session: &Session, w: WindowId) -> Frame {
    let Some(win) = session.window(w) else {
        return empty_frame();
    };
    let mut grid = Grid::new(win.width, win.height);
    let mut cursor = None;
    let area = win.area();
    let mode = win.mode;
    let tab_width = win.options.tab_width;

    for (pane_id, rect) in win.layout.rects(area) {
        if rect.width == 0 || rect.height == 0 {
            continue;
        }
        let Some(pane) = session.pane(pane_id) else {
            continue;
        };
        let Some(buffer) = session.buffer(pane.buffer) else {
            continue;
        };
        let focused = pane_id == win.focus;
        if let Some(pos) = render_pane(
            &mut grid,
            rect,
            pane,
            buffer,
            mode,
            focused,
            tab_width,
            &session.highlights,
        ) {
            cursor = Some(pos);
        }
    }

    let sep_style = session.highlights.ui("WinSeparator");
    for (rect, axis) in win.layout.separators(area) {
        let sym = match axis {
            Axis::Row => "│",
            Axis::Column => "─",
        };
        for dy in 0..rect.height {
            for dx in 0..rect.width {
                grid.put(
                    rect.x.saturating_add(dx),
                    rect.y.saturating_add(dy),
                    sym,
                    sep_style,
                );
            }
        }
    }

    let mut cursor_shape = match mode {
        Mode::Normal => CursorShape::Block,
        Mode::Insert => CursorShape::Bar,
        Mode::Extend => CursorShape::Underline,
    };

    if win.height >= 1 {
        let y = win.height - 1;
        if let Some(prompt) = &win.prompt {
            let text = format!("{}{}", prompt.prefix(), prompt.line);
            grid.put_line(0, y, win.width, &text, Style::default(), tab_width);
            let col = 1 + char_col(&prompt.line, prompt.cursor, tab_width);
            let col = col.min(win.width.saturating_sub(1) as usize) as u16;
            cursor = (win.width > 0).then_some((col, y));
            cursor_shape = CursorShape::Bar;
        } else if let Some(msg) = &win.message {
            let style = if msg.error {
                session.highlights.ui("ErrorMsg")
            } else {
                Style::default()
            };
            grid.put_line(0, y, win.width, &msg.text, style, tab_width);
        }
    }

    Frame {
        grid,
        cursor,
        cursor_shape,
    }
}

/// Draws one pane; returns the terminal cursor position when `focused` and
/// the primary cursor is visible.
#[allow(clippy::too_many_arguments)]
fn render_pane(
    grid: &mut Grid,
    rect: Rect,
    pane: &Pane,
    buffer: &Buffer,
    mode: Mode,
    focused: bool,
    tab_width: usize,
    hl: &Highlights,
) -> Option<(u16, u16)> {
    let normal = hl.resolve(pane.hl_ns, "Normal");
    let selection = hl.resolve(pane.hl_ns, "Selection");
    let cursor_style = hl.resolve(pane.hl_ns, "Cursor");
    let ranges = pane.selection.ranges();
    let primary = pane.selection.primary_index();
    let mut terminal_cursor = None;
    let hscroll = pane.hscroll;
    let width = rect.width as usize;

    for row in 0..rect.height {
        let idx = pane.scroll.saturating_add(row as usize);
        let y = rect.y + row;
        if idx >= buffer.line_count() {
            grid.put_line(rect.x, y, rect.width, "", normal, tab_width);
            continue;
        }
        let line = buffer.line(idx);
        let line_start = buffer.text.line_to_char(idx);
        let line_end = line_start + line.chars().count();
        let glyphs = layout_line(&line, tab_width);
        grid.put_line(rect.x, y, rect.width, "", normal, tab_width);

        for g in &glyphs {
            if g.col + g.width <= hscroll {
                continue;
            }
            let (abs_start, abs_end) = (line_start + g.char_start, line_start + g.char_end);
            let selected = ranges
                .iter()
                .any(|r| !r.is_empty() && r.from() < abs_end && abs_start < r.to());
            let style = if selected {
                normal.overlaid(selection)
            } else {
                normal
            };
            if g.col < hscroll {
                // Cut by the left edge: the visible part is blank.
                for c in hscroll..(g.col + g.width).min(hscroll + width) {
                    grid.put(rect.x + (c - hscroll) as u16, y, " ", style);
                }
                continue;
            }
            let off = g.col - hscroll;
            if off + g.width > width {
                break;
            }
            let blank = g.symbol.chars().all(|c| c == ' ');
            for c in 0..g.width {
                let sym = if blank {
                    " "
                } else if c == 0 {
                    g.symbol.as_str()
                } else {
                    ""
                };
                grid.put(rect.x + (off + c) as u16, y, sym, style);
            }
        }

        for (i, r) in ranges.iter().enumerate() {
            let mut pos = if mode == Mode::Insert {
                r.head
            } else {
                r.cursor()
            };
            if inside_crlf(&buffer.text, pos) {
                pos -= 1;
            }
            if pos < line_start || pos > line_end {
                continue;
            }
            let rel = pos - line_start;
            let (col, cw) = glyphs
                .iter()
                .find(|g| g.char_start <= rel && rel < g.char_end)
                .map_or_else(
                    || (char_col(&line, rel, tab_width), 1),
                    |g| (g.col, g.width),
                );
            if col < hscroll || col - hscroll >= width {
                continue;
            }
            let x = rect.x + (col - hscroll) as u16;
            if focused && i == primary {
                terminal_cursor = Some((x, y));
                continue;
            }
            for c in 0..cw {
                let cx = x + c as u16;
                if cx >= rect.x + rect.width {
                    break;
                }
                let style = grid.get(cx, y).style.overlaid(cursor_style);
                grid.set_style(cx, y, style);
            }
        }
    }
    terminal_cursor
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
        s.apply(
            w,
            Action::OpenFile {
                path: p,
                force: false,
            },
        )
        .unwrap();
        Fx { _tmp: tmp, s, w }
    }

    use crate::core::action::InsertPos;
    use crate::core::prompt::{Prompt, PromptKind};
    use crate::core::selection::{Range, Selection};
    use crate::render::style::Color;

    fn set_sel(f: &mut Fx, ranges: Vec<Range>, primary: usize) {
        let focus = f.s.window(f.w).unwrap().focus;
        f.s.pane_mut(focus).unwrap().selection = Selection::new(ranges, primary);
    }

    fn frame(f: &Fx) -> Frame {
        render_window(&f.s, f.w)
    }

    #[test]
    fn selection_aligns_with_wide_and_tab() {
        let mut f = fx(20, 3, "\tä界x");
        set_sel(&mut f, vec![Range::new(2, 3)], 0);
        let fr = frame(&f);
        for x in 5..7 {
            assert_eq!(fr.grid.get(x, 0).style.bg, Color::Indexed(8));
        }
        assert_eq!(fr.grid.get(4, 0).style.bg, Color::Reset);
        assert_eq!(fr.grid.get(7, 0).style.bg, Color::Reset);
    }

    #[test]
    fn pane_namespace_styles_selection() {
        use crate::highlight::{Groups, HlAttrs};
        let mut f = fx(21, 3, "abc");
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        let focus = f.s.window(f.w).unwrap().focus;
        // Select "ab" in both panes.
        let ids: Vec<_> =
            f.s.window(f.w)
                .unwrap()
                .layout
                .rects(f.s.window(f.w).unwrap().area())
                .into_iter()
                .map(|(id, _)| id)
                .collect();
        for id in &ids {
            f.s.pane_mut(*id).unwrap().selection = Selection::single(Range::new(0, 2));
        }
        f.s.pane_mut(focus).unwrap().hl_ns = 7;
        let mut g = Groups::new();
        g.insert(
            "Selection".into(),
            HlAttrs {
                bg: Some(Color::Indexed(2)),
                ..HlAttrs::default()
            },
        );
        f.s.lua_layer.highlights.insert(7, g);
        f.s.rebuild_highlights().unwrap();
        let fr = frame(&f);
        let rects =
            f.s.window(f.w)
                .unwrap()
                .layout
                .rects(f.s.window(f.w).unwrap().area());
        for (id, rect) in rects {
            let want = if id == focus { 2 } else { 8 };
            assert_eq!(fr.grid.get(rect.x, 0).style.bg, Color::Indexed(want));
        }
    }

    #[test]
    fn selection_fg_and_attrs_overlay() {
        let mut f = fx(20, 3, "abc");
        set_sel(&mut f, vec![Range::new(0, 2)], 0);
        f.s.config.highlight.insert(
            "Selection".into(),
            crate::highlight::HlAttrs {
                fg: Some(Color::Indexed(1)),
                bold: Some(true),
                ..Default::default()
            },
        );
        f.s.rebuild_highlights().unwrap();
        let st = frame(&f).grid.get(0, 0).style;
        assert_eq!(st.fg, Color::Indexed(1));
        assert!(st.bold);
    }

    #[test]
    fn cursor_shape_per_mode() {
        let mut f = fx(20, 3, "abc");
        assert_eq!(frame(&f).cursor_shape, CursorShape::Block);
        f.s.apply(f.w, Action::EnterInsert(InsertPos::Before))
            .unwrap();
        assert_eq!(frame(&f).cursor_shape, CursorShape::Bar);
        f.s.apply(f.w, Action::ExitInsert).unwrap();
        f.s.apply(f.w, Action::ToggleExtend).unwrap();
        assert_eq!(frame(&f).cursor_shape, CursorShape::Underline);
    }

    #[test]
    fn secondary_cursor_is_reverse_primary_is_terminal_cursor() {
        let mut f = fx(20, 3, "ab\ncd");
        f.s.apply(f.w, Action::CopySelectionBelow).unwrap();
        let fr = frame(&f);
        assert_eq!(fr.cursor, Some((0, 1)));
        assert!(fr.grid.get(0, 0).style.reverse);
        assert!(!fr.grid.get(0, 1).style.reverse);
    }

    #[test]
    fn unfocused_pane_cursor_is_reverse() {
        let mut f = fx(11, 3, "ab");
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        let fr = frame(&f);
        assert!(fr.grid.get(0, 0).style.reverse);
        assert_eq!(fr.grid.get(0, 0).style.bg, Color::Indexed(8));
        assert_eq!(fr.cursor, Some((6, 0)));
    }

    #[test]
    fn crlf_line_end_cursor_is_drawn() {
        let mut f = fx(20, 3, "abc\r\ndef\r\n");
        f.s.apply_with(
            f.w,
            Action::Move(crate::core::motion::Motion::CharRight),
            crate::core::action::Ctx {
                count: 5,
                register: '"',
            },
        )
        .unwrap();
        assert_eq!(frame(&f).cursor, Some((3, 0)));
    }

    #[test]
    fn eof_virtual_cursor() {
        let mut f = fx(20, 3, "ab");
        set_sel(&mut f, vec![Range::new(2, 2)], 0);
        assert_eq!(frame(&f).cursor, Some((2, 0)));
    }

    #[test]
    fn hscroll_renders_offset() {
        let content = format!("{}Z", "a".repeat(40));
        let mut f = fx(10, 3, &content);
        set_sel(&mut f, vec![Range::new(40, 41)], 0);
        let focus = f.s.window(f.w).unwrap().focus;
        f.s.pane_mut(focus).unwrap().hscroll = 31;
        let fr = frame(&f);
        assert_eq!(fr.grid.lines()[0].trim_end().chars().last(), Some('Z'));
        assert_eq!(fr.cursor, Some((9, 0)));
    }

    #[test]
    fn wide_glyph_cut_by_left_edge_is_blank() {
        let mut f = fx(10, 3, "界x");
        let focus = f.s.window(f.w).unwrap().focus;
        f.s.pane_mut(focus).unwrap().hscroll = 1;
        assert_eq!(frame(&f).grid.lines()[0], " x        ");
    }

    #[test]
    fn prompt_overlay() {
        let mut f = fx(20, 4, "abc");
        f.s.window_mut(f.w).unwrap().prompt = Some(Prompt {
            kind: PromptKind::Command,
            line: "wq".into(),
            cursor: 2,
        });
        let fr = frame(&f);
        assert!(fr.grid.lines()[3].starts_with(":wq"));
        assert_eq!(fr.cursor, Some((3, 3)));
        assert_eq!(fr.cursor_shape, CursorShape::Bar);
    }

    #[test]
    fn error_message_overlay_styled() {
        let mut f = fx(20, 4, "abc\nd\ne\nf");
        f.s.set_message(f.w, "boom", true);
        let fr = frame(&f);
        assert!(fr.grid.lines()[3].starts_with("boom"));
        assert_eq!(fr.grid.get(0, 3).style.fg, Color::Indexed(1));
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
        // scrolloff keeps the cursor one line inside the viewport
        assert_eq!(frame.cursor, Some((0, 1)));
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
