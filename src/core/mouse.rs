//! Mouse input: a click on a bufferline tab shows that buffer, a click in a
//! pane focuses it and puts the cursor there, a drag extends the selection
//! and the wheel scrolls the pane under the pointer.

use serde::{Deserialize, Serialize};

use crate::core::action::Action;
use crate::core::ids::{PaneId, WindowId};
use crate::core::mode::Mode;
use crate::core::selection::Selection;
use crate::core::session::Session;
use crate::core::text::{crlf_safe, last_line, line_end};
use crate::core::visual::layout_line;
use crate::term::keys::encode_mouse;

/// Left-button events, the wheel, and middle/right presses, in window cells.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Down,
    Drag,
    ScrollUp,
    ScrollDown,
    /// A middle- or right-button press: closes a bufferline tab.
    Close,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mouse {
    pub kind: MouseKind,
    pub x: u16,
    pub y: u16,
}

/// Lines one wheel notch scrolls.
const WHEEL_LINES: usize = 3;

impl Session {
    pub fn handle_mouse(&mut self, w: WindowId, m: Mouse) {
        let Some(win) = self.window(w) else { return };
        // A prompt or confirmation owns the input until it ends.
        if win.prompt.is_some() || win.confirm.is_some() {
            return;
        }
        let focus = win.focus;
        let insert = win.mode == Mode::Insert;
        if m.y == 0 && self.bufferline_shown(w) {
            match m.kind {
                MouseKind::Down => self.click_tab(w, m.x),
                MouseKind::Close => self.close_tab(w, m.x),
                _ => {}
            }
            return;
        }
        if m.kind == MouseKind::Close {
            return;
        }
        let target = match m.kind {
            MouseKind::Drag => Some(focus),
            _ => self.pane_at(w, m.x, m.y),
        };
        // A terminal app that asked for mouse reporting (htop, vim, ...)
        // gets the event instead of neo's own click handling, in Insert
        // mode (live PTY). The client sends no button-up, so a press is
        // followed by a synthesized release.
        if insert
            && let Some(pane) = target
            && let Some((buf, bytes)) = self.term_mouse_bytes(w, pane, m)
        {
            if pane != focus {
                self.focus_pane(w, pane);
            }
            self.term_send(buf, bytes);
            return;
        }
        let Some(pane) = target else { return };
        if let Some(win) = self.window_mut(w) {
            win.popup = None;
        }
        match m.kind {
            MouseKind::ScrollUp | MouseKind::ScrollDown => {
                let n = WHEEL_LINES as isize;
                let n = if m.kind == MouseKind::ScrollUp { -n } else { n };
                if pane == focus {
                    let _ = self.apply(w, Action::ScrollLines(n));
                } else if let Some(last) = self
                    .pane(pane)
                    .and_then(|p| self.buffer(p.buffer))
                    .map(|b| last_line(&b.text))
                {
                    let p = self.pane_mut(pane).expect("pane exists");
                    p.scroll = p.scroll.saturating_add_signed(n).min(last);
                }
            }
            MouseKind::Down => {
                let term = self
                    .pane(focus)
                    .and_then(|p| self.buffer(p.buffer))
                    .is_some_and(|b| b.term.is_some());
                if insert && (pane != focus || term) {
                    let _ = self.apply(w, Action::ExitInsert);
                }
                self.focus_pane(w, pane);
                self.click_cursor(w, pane, m.x, m.y, false);
            }
            MouseKind::Drag => self.click_cursor(w, pane, m.x, m.y, true),
            MouseKind::Close => {}
        }
        self.clamp_explorer_cursors(w);
        self.ensure_cursor_visible(w);
    }

    /// The bytes to forward `m` to `pane`'s terminal when its app asked
    /// for mouse reporting, as `(buffer, bytes)`; a drag needs mode
    /// 1002/1003, a press-release pair is synthesized for a click.
    fn term_mouse_bytes(
        &self,
        w: WindowId,
        pane: PaneId,
        m: Mouse,
    ) -> Option<(crate::core::ids::BufferId, Vec<u8>)> {
        let p = self.pane(pane)?;
        let b = self.buffer(p.buffer)?;
        let term = b.term.as_ref()?;
        if term.exited {
            return None;
        }
        let mode = term.screen.mouse_mode();
        if mode == 0 {
            return None;
        }
        let rect = self.text_rect(w, pane)?;
        if m.x < rect.x || m.y < rect.y || m.x >= rect.x + rect.width || m.y >= rect.y + rect.height
        {
            return None;
        }
        let (x, y) = (m.x - rect.x + 1, m.y - rect.y + 1);
        let sgr = term.screen.mouse_sgr();
        let bytes = match m.kind {
            MouseKind::Down => {
                let mut v = encode_mouse(sgr, 0, x, y, true);
                v.extend(encode_mouse(sgr, 0, x, y, false));
                v
            }
            MouseKind::Drag if mode >= 1002 => encode_mouse(sgr, 32, x, y, true),
            MouseKind::ScrollUp => encode_mouse(sgr, 64, x, y, true),
            MouseKind::ScrollDown => encode_mouse(sgr, 65, x, y, true),
            _ => return None,
        };
        Some((p.buffer, bytes))
    }

    /// The topmost pane drawn at (`x`, `y`).
    fn pane_at(&self, w: WindowId, x: u16, y: u16) -> Option<PaneId> {
        let win = self.window(w)?;
        let rects = win.layout.rects(self.window_area(w));
        rects.into_iter().rev().find_map(|(p, r)| {
            (x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height).then_some(p)
        })
    }

    /// `:bd` on the tab at column `x` (refused, with a message, if modified).
    fn close_tab(&mut self, w: WindowId, x: u16) {
        let Some(tab) = self
            .bufferline(w)
            .into_iter()
            .find(|t| x >= t.x && x < t.x + t.width)
        else {
            return;
        };
        let close = Action::DeleteBuffer {
            target: Some(tab.buf.0.to_string()),
            force: false,
        };
        if let Err(e) = self.apply(w, close) {
            self.set_message(w, e.to_string(), true);
        }
    }

    fn click_tab(&mut self, w: WindowId, x: u16) {
        let Some(tab) = self
            .bufferline(w)
            .into_iter()
            .find(|t| x >= t.x && x < t.x + t.width)
        else {
            return;
        };
        if tab.current {
            return;
        }
        if self.window(w).is_some_and(|win| win.mode == Mode::Insert) {
            let _ = self.apply(w, Action::ExitInsert);
        }
        // A panel's pane keeps its buffer: the tab opens in the pane the
        // panel returns to, or the first tiled pane.
        let win = self.window_mut(w).expect("window exists");
        if let Some(panel) = win.layout.panel_of(win.focus) {
            let back = win.layout.panel(panel).and_then(|p| p.return_focus);
            let tiled = win.layout.tiled_panes();
            if let Some(p) = back
                .filter(|p| tiled.contains(p))
                .or(tiled.first().copied())
            {
                win.focus = p;
            }
        }
        self.push_jump(w);
        self.show_buffer(w, tab.buf);
    }

    /// Puts pane `pane`'s cursor on the char drawn at (`x`, `y`), clamped
    /// to its text; `extend` keeps the primary range's anchor.
    fn click_cursor(&mut self, w: WindowId, pane: PaneId, x: u16, y: u16, extend: bool) {
        let Some(rect) = self.text_rect(w, pane) else {
            return;
        };
        let Some(p) = self.pane(pane) else { return };
        let tw = self.buffer_options(w, p.buffer).tab_width;
        let Some(b) = self.buffer(p.buffer) else {
            return;
        };
        let text = &b.text;
        let len = text.len_chars();
        let top = p.scroll;
        let row = (top + y.saturating_sub(rect.y) as usize).min(last_line(text));
        let max_y = rect.y + rect.height.saturating_sub(1);
        let row = if y > max_y && rect.height > 0 {
            (top + rect.height as usize - 1).min(last_line(text))
        } else {
            row
        };
        let indent = b.term.as_ref().map_or(0, |t| t.continuation_indent(row));
        let col = (p.hscroll + x.saturating_sub(rect.x) as usize).saturating_sub(indent);
        let start = text.line_to_char(row);
        let end = line_end(text, row);
        let line: String = text.slice(start..end).chars().collect();
        let pos = layout_line(&line, tw)
            .into_iter()
            .find(|g| g.col + g.width > col)
            .map_or(end, |g| start + g.char_start);
        let primary = p.selection.primary();
        let range = primary.put_cursor(pos, len, extend);
        let sel = crlf_safe(text, Selection::single(range));
        self.pane_mut(pane).expect("pane exists").selection = sel;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::tests::fx;
    use crate::core::layout::Axis;
    use crate::core::selection::Range;

    fn click(kind: MouseKind, x: u16, y: u16) -> Mouse {
        Mouse { kind, x, y }
    }

    #[test]
    fn click_moves_cursor_drag_extends_and_switches_panes() {
        let mut f = fx(40, 10);
        f.open_text("hello world\nsecond line\n");
        let o = &mut f.s.window_mut(f.w).unwrap().options;
        (o.number, o.relativenumber) = (false, false);
        f.s.handle_mouse(f.w, click(MouseKind::Down, 6, 1));
        assert_eq!(f.sel().primary(), Range::new(12 + 6, 12 + 7));
        f.s.handle_mouse(f.w, click(MouseKind::Drag, 9, 0));
        let r = f.sel().primary();
        assert_eq!((r.from(), r.to()), (9, 19));
        // Past the line's end lands on its line break.
        f.s.handle_mouse(f.w, click(MouseKind::Down, 30, 0));
        assert_eq!(f.sel().primary().cursor(), 11);

        let first = f.focus();
        f.s.apply(f.w, Action::SplitPane(Axis::Row)).unwrap();
        assert_ne!(f.focus(), first);
        f.s.handle_mouse(f.w, click(MouseKind::Down, 0, 0));
        assert_eq!(f.focus(), first);
    }

    #[test]
    fn wheel_scrolls_up_from_the_bottom_of_a_file() {
        let mut f = fx(80, 20);
        f.open_lines(100);
        f.s.apply(f.w, Action::Move(crate::core::motion::Motion::FileEnd))
            .unwrap();
        let bottom = f.scroll();
        assert!(bottom > 0);
        f.s.handle_mouse(f.w, click(MouseKind::ScrollUp, 2, 5));
        assert!(f.scroll() < bottom, "{} !< {bottom}", f.scroll());
        f.s.handle_mouse(f.w, click(MouseKind::ScrollUp, 2, 5));
        assert!(f.scroll() < bottom - WHEEL_LINES);
    }

    #[test]
    fn forwards_mouse_to_apps_reporting_it() {
        use crate::core::action::InsertPos;
        use crate::term::{TermIn, TermOut};

        let mut f = fx(40, 10);
        let buf = f.s.create_terminal(f.root(), None, None, 40, 10);
        f.s.show_buffer(f.w, buf);
        f.s.apply(f.w, Action::EnterInsert(InsertPos::LineEnd))
            .unwrap();
        let rect = f.s.text_rect(f.w, f.focus()).unwrap();
        let click = Mouse {
            kind: MouseKind::Down,
            x: rect.x + 2,
            y: rect.y + 1,
        };
        let sent = |f: &mut crate::core::action::tests::Fx| -> Vec<u8> {
            f.s.take_term_outbox()
                .into_iter()
                .filter_map(|o| match o {
                    TermOut::Write(_, b) => Some(b),
                    _ => None,
                })
                .flatten()
                .collect()
        };
        // No mouse reporting yet: neo keeps the click.
        f.s.handle_mouse(f.w, click);
        assert!(sent(&mut f).is_empty());
        // 1000 + SGR: press + synthesized release, 1-based pane coords.
        f.s.term_input(buf, TermIn::Output(b"\x1b[?1000h\x1b[?1006h".to_vec()));
        // The reporting-less click above took neo out of Insert.
        f.s.apply(f.w, Action::EnterInsert(InsertPos::LineEnd))
            .unwrap();
        f.s.handle_mouse(f.w, click);
        assert_eq!(sent(&mut f), b"\x1b[<0;3;2M\x1b[<0;3;2m".to_vec());
        // A drag needs 1002; the wheel forwards as button 65.
        f.s.handle_mouse(
            f.w,
            Mouse {
                kind: MouseKind::Drag,
                x: rect.x + 3,
                y: rect.y + 1,
            },
        );
        assert!(sent(&mut f).is_empty());
        f.s.handle_mouse(
            f.w,
            Mouse {
                kind: MouseKind::ScrollDown,
                x: rect.x + 2,
                y: rect.y + 1,
            },
        );
        assert_eq!(sent(&mut f), b"\x1b[<65;3;2M".to_vec());
        f.s.term_input(buf, TermIn::Output(b"\x1b[?1002h".to_vec()));
        f.s.handle_mouse(
            f.w,
            Mouse {
                kind: MouseKind::Drag,
                x: rect.x + 3,
                y: rect.y + 1,
            },
        );
        assert_eq!(sent(&mut f), b"\x1b[<32;4;2M".to_vec());
    }
}
