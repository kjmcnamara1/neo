//! Mouse input: a click on a bufferline tab shows that buffer, a click in a
//! pane focuses it and puts the cursor there (a double click selects the
//! word, a triple click the line), a drag extends the selection, a middle
//! click pastes the primary selection there and the wheel scrolls the pane
//! under the pointer (sideways for the horizontal wheel or shift + wheel).

use std::time::{Duration, Instant};

use ropey::Rope;
use serde::{Deserialize, Serialize};

use crate::core::action::{Action, Ctx};
use crate::core::ids::{PaneId, WindowId};
use crate::core::mode::Mode;
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;
use crate::core::text::{CharClass, char_class, crlf_safe, line_start};
use crate::core::viewport::{ScrollCursor, ScrollDelta, ViewIntent, WindowHit};
use crate::term::keys::encode_mouse;

/// Left-button events, the wheel, and middle/right presses, in window cells.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseKind {
    Down,
    Drag,
    ScrollUp,
    ScrollDown,
    /// Middle and right presses both close a bufferline tab; in a pane
    /// the middle one pastes the primary selection.
    Middle,
    Right,
    /// The horizontal wheel (tilt or thumb wheel), or shift + the wheel.
    ScrollLeft,
    ScrollRight,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mouse {
    pub kind: MouseKind,
    pub x: u16,
    pub y: u16,
}

/// Lines one wheel notch scrolls.
const WHEEL_LINES: usize = 3;

/// Columns one horizontal wheel notch scrolls.
const WHEEL_COLS: isize = 6;

/// Presses on one cell this close together make a double or triple click.
const MULTI_CLICK: Duration = Duration::from_millis(400);

impl Session {
    pub fn handle_mouse(&mut self, w: WindowId, m: Mouse) {
        self.handle_mouse_at(w, m, Instant::now());
    }

    /// [`Session::handle_mouse`] with the press time given, for tests.
    pub(crate) fn handle_mouse_at(&mut self, w: WindowId, m: Mouse, now: Instant) {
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
                MouseKind::Middle | MouseKind::Right => self.close_tab(w, m.x),
                _ => {}
            }
            return;
        }
        let target = match m.kind {
            MouseKind::Drag => WindowHit::Pane {
                pane: focus,
                rect: crate::core::layout::Rect {
                    x: 0,
                    y: 0,
                    width: 0,
                    height: 0,
                },
            },
            _ => self.hit_test_window(w, m.x, m.y),
        };
        let (pane, rect) = match target {
            WindowHit::None => return,
            WindowHit::FloatChrome { focus_pane, .. } => {
                if matches!(m.kind, MouseKind::Down | MouseKind::Middle)
                    && let Some(p) = focus_pane
                {
                    if insert && p != focus {
                        let _ = self.apply(w, Action::ExitInsert);
                    }
                    self.focus_pane(w, p);
                }
                return;
            }
            WindowHit::Pane { pane, rect } => (pane, rect),
        };
        // A terminal app that asked for mouse reporting (htop, vim, ...)
        // gets the event instead of neo's own click handling, in Insert
        // mode (live PTY). The client sends no button-up, so a press is
        // followed by a synthesized release.
        if insert && let Some((buf, bytes)) = self.term_mouse_bytes(w, pane, m) {
            if pane != focus {
                self.focus_pane(w, pane);
            }
            self.term_send(buf, bytes);
            return;
        }
        if m.kind == MouseKind::Right {
            return;
        }
        if let Some(win) = self.window_mut(w) {
            win.popup = None;
        }
        match m.kind {
            MouseKind::ScrollUp | MouseKind::ScrollDown => {
                let n = WHEEL_LINES as isize;
                let n = if m.kind == MouseKind::ScrollUp { -n } else { n };
                if pane == focus {
                    let _ = self.apply(w, Action::ScrollLines(n));
                } else if let Some(u) = self.viewport_in(w, pane, rect).map(|vp| {
                    vp.drive(ViewIntent::Scroll {
                        delta: ScrollDelta::Rows(n),
                        cursor: ScrollCursor::Keep,
                    })
                }) {
                    self.pane_mut(pane).expect("pane exists").scroll = u.scroll;
                }
            }
            MouseKind::ScrollLeft | MouseKind::ScrollRight => {
                let delta = if m.kind == MouseKind::ScrollLeft {
                    -WHEEL_COLS
                } else {
                    WHEEL_COLS
                };
                let cursor = if pane == focus {
                    ScrollCursor::IntoBand
                } else {
                    ScrollCursor::Keep
                };
                if let Some(u) = self
                    .viewport_in(w, pane, rect)
                    .map(|vp| vp.drive(ViewIntent::ScrollCols { delta, cursor }))
                {
                    self.apply_view_update(w, pane, u);
                }
                // No ensure_cursor_visible: on a short line the cursor can't
                // follow, and the view must not snap back to it.
                self.clamp_explorer_cursors(w);
                return;
            }
            MouseKind::Down | MouseKind::Middle => {
                let term = self
                    .pane(focus)
                    .and_then(|p| self.buffer(p.buffer))
                    .is_some_and(|b| b.term.is_some());
                if insert && (pane != focus || term) {
                    let _ = self.apply(w, Action::ExitInsert);
                }
                self.focus_pane(w, pane);
                if !self.click_cursor(w, pane, Some(rect), m.x, m.y, false) {
                    // Chrome: focused, cursor untouched.
                } else if m.kind == MouseKind::Middle {
                    // Helix's `middle_click_paste`: the primary selection
                    // goes in before the clicked cell.
                    let ctx = Ctx {
                        count: 1,
                        register: '*',
                        has_count: false,
                    };
                    if let Err(e) = self.apply_with(w, Action::Paste { before: true }, ctx) {
                        self.set_message(w, e.to_string(), true);
                    }
                } else {
                    let clicks = self.click_count(w, m, now);
                    self.select_clicked(pane, clicks);
                }
            }
            MouseKind::Drag => {
                self.click_cursor(w, pane, None, m.x, m.y, true);
            }
            MouseKind::Right => unreachable!("returned above"),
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
            MouseKind::Down | MouseKind::Middle | MouseKind::Right => {
                let b = match m.kind {
                    MouseKind::Middle => 1,
                    MouseKind::Right => 2,
                    _ => 0,
                };
                let mut v = encode_mouse(sgr, b, x, y, true);
                v.extend(encode_mouse(sgr, b, x, y, false));
                v
            }
            MouseKind::Drag if mode >= 1002 => encode_mouse(sgr, 32, x, y, true),
            MouseKind::ScrollUp => encode_mouse(sgr, 64, x, y, true),
            MouseKind::ScrollDown => encode_mouse(sgr, 65, x, y, true),
            MouseKind::ScrollLeft => encode_mouse(sgr, 66, x, y, true),
            MouseKind::ScrollRight => encode_mouse(sgr, 67, x, y, true),
            MouseKind::Drag => return None,
        };
        Some((p.buffer, bytes))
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
    /// to its text when `extend` is true; `extend` keeps the primary range's
    /// anchor. Clicking Chrome focuses without moving the cursor.
    fn click_cursor(
        &mut self,
        w: WindowId,
        pane: PaneId,
        rect: Option<crate::core::layout::Rect>,
        x: u16,
        y: u16,
        extend: bool,
    ) -> bool {
        let pos = {
            let vp = match rect {
                Some(r) => self.viewport_in(w, pane, r),
                None => self.viewport(w, pane),
            };
            let Some(vp) = vp else { return false };
            let Some(pos) = vp.hit(x, y, extend).cursor_pos() else {
                return false;
            };
            pos
        };
        let Some(p) = self.pane(pane) else {
            return false;
        };
        let primary = p.selection.primary();
        let Some(text) = self.buffer(p.buffer).map(|b| &b.text) else {
            return false;
        };
        let range = primary.put_cursor(pos, text.len_chars(), extend);
        let sel = crlf_safe(text, Selection::single(range));
        self.pane_mut(pane).expect("pane exists").selection = sel;
        true
    }

    /// 1, 2 or 3 for a single, double or triple left press at `m`'s cell
    /// (a fourth starts over).
    fn click_count(&mut self, w: WindowId, m: Mouse, now: Instant) -> u8 {
        let Some(win) = self.window_mut(w) else {
            return 1;
        };
        let clicks = match win.last_click {
            Some((t, x, y, n))
                if (x, y) == (m.x, m.y) && now.saturating_duration_since(t) < MULTI_CLICK =>
            {
                n % 3 + 1
            }
            _ => 1,
        };
        win.last_click = Some((now, m.x, m.y, clicks));
        clicks
    }

    /// Grows `pane`'s just-placed cursor to the word (2 clicks) or the
    /// line (3 clicks) under it.
    fn select_clicked(&mut self, pane: PaneId, clicks: u8) {
        let Some(p) = self.pane(pane) else { return };
        let Some(text) = self.buffer(p.buffer).map(|b| &b.text) else {
            return;
        };
        let pos = p.selection.primary().cursor();
        let range = match clicks {
            2 => word_at(text, pos),
            3 => {
                let line = text.char_to_line(pos);
                Range::new(line_start(text, line), line_start(text, line + 1))
            }
            _ => return,
        };
        let sel = crlf_safe(text, Selection::single(range));
        self.pane_mut(pane).expect("pane exists").selection = sel;
    }
}

/// `miw` at `pos`: the run of word, punctuation or whitespace chars around
/// it. A line end or EOF stays a one-cell cursor.
fn word_at(text: &Rope, pos: usize) -> Range {
    let len = text.len_chars();
    let class = (pos < len).then(|| char_class(text.char(pos)));
    let Some(class) = class.filter(|&c| c != CharClass::Eol) else {
        return Range::point(pos, len);
    };
    let same = |i: &usize| char_class(text.char(*i)) == class;
    let start = (0..pos).rev().take_while(same).last().unwrap_or(pos);
    let end = (pos + 1..len).take_while(same).last().unwrap_or(pos) + 1;
    Range::new(start, end)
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

    /// With every gutter column shown (`signs | number | git | fold`), a
    /// click lands on the text cell under the pointer and one in the
    /// gutter (the fold column here) moves nothing.
    #[test]
    fn click_maps_past_the_sign_number_git_and_fold_columns() {
        let mut f = fx(40, 10);
        f.open_text("hello world\nsecond line\n");
        let o = &mut f.s.window_mut(f.w).unwrap().options;
        (o.number, o.relativenumber) = (true, false);
        o.signcolumn = crate::core::options::SignColumn::Yes;
        o.bufferline = false;
        let c = f.s.pane_chrome_of(f.w, f.focus()).unwrap();
        // signs 2 + "1 " + git 1 + fold 2.
        assert_eq!(c.text.x, 7);
        f.s.handle_mouse(f.w, click(MouseKind::Down, 7 + 3, 1));
        assert_eq!(f.sel().primary().cursor(), 12 + 3);
        f.s.handle_mouse(f.w, click(MouseKind::Down, 7, 0));
        assert_eq!(f.sel().primary().cursor(), 0);
        f.s.handle_mouse(f.w, click(MouseKind::Down, 6, 1));
        assert_eq!(f.sel().primary().cursor(), 0);
    }

    #[test]
    fn double_click_selects_the_word_triple_click_the_line() {
        let mut f = fx(40, 10);
        f.open_text("foo bar.baz  x\nnext\n");
        let o = &mut f.s.window_mut(f.w).unwrap().options;
        (o.number, o.relativenumber) = (false, false);
        let t0 = Instant::now();
        let press = |f: &mut crate::core::action::tests::Fx, x, ms| {
            let at = t0 + Duration::from_millis(ms);
            f.s.handle_mouse_at(f.w, click(MouseKind::Down, x, 0), at);
            f.sel().primary()
        };
        assert_eq!(press(&mut f, 5, 0), Range::new(5, 6));
        assert_eq!(press(&mut f, 5, 100), Range::new(4, 7), "bar");
        assert_eq!(press(&mut f, 5, 200), Range::new(0, 15), "line + break");
        assert_eq!(press(&mut f, 5, 300), Range::new(5, 6), "a 4th starts over");
        // Too slow, or another cell: no double click.
        assert_eq!(press(&mut f, 9, 1000), Range::new(9, 10));
        assert_eq!(press(&mut f, 9, 1500), Range::new(9, 10));
        assert_eq!(press(&mut f, 9, 1600), Range::new(8, 11), "baz");
        assert_eq!(press(&mut f, 10, 1700), Range::new(10, 11));
        // Whitespace and punctuation runs, like `miw`; a line end stays put.
        press(&mut f, 12, 3000);
        assert_eq!(press(&mut f, 12, 3100), Range::new(11, 13));
        press(&mut f, 7, 4000);
        assert_eq!(press(&mut f, 7, 4100), Range::new(7, 8));
        press(&mut f, 30, 5000);
        assert_eq!(press(&mut f, 30, 5100), Range::new(14, 15));
    }

    #[test]
    fn middle_click_pastes_the_primary_selection_right_click_does_nothing() {
        let mut f = fx(40, 10);
        f.open_text("one\ntwo\n");
        let o = &mut f.s.window_mut(f.w).unwrap().options;
        (o.number, o.relativenumber) = (false, false);
        f.s.handle_mouse(f.w, click(MouseKind::Middle, 1, 1));
        assert!(f.s.window(f.w).unwrap().message.is_some(), "empty `*`");
        assert_eq!(f.text(), "one\ntwo\n");
        f.s.registers.set('*', vec!["XY".into()]).unwrap();
        f.s.handle_mouse(f.w, click(MouseKind::Middle, 1, 1));
        assert_eq!(f.text(), "one\ntXYwo\n");
        assert_eq!(f.sel().primary(), Range::new(5, 7));
        f.s.handle_mouse(f.w, click(MouseKind::Right, 0, 0));
        assert_eq!(f.text(), "one\ntXYwo\n");
        assert_eq!(f.sel().primary(), Range::new(5, 7));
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
    fn horizontal_wheel_scrolls_sideways_and_pulls_the_cursor_along() {
        let mut f = fx(20, 10);
        f.open_text(&format!("{}\nshort\n", "a".repeat(100)));
        let o = &mut f.s.window_mut(f.w).unwrap().options;
        (o.number, o.relativenumber, o.wrap) = (false, false, false);
        let hs = |f: &crate::core::action::tests::Fx| f.focused_pane().hscroll;
        f.s.handle_mouse(f.w, click(MouseKind::ScrollRight, 2, 2));
        assert_eq!(hs(&f), WHEEL_COLS as usize);
        let head = f.sel().primary().head;
        assert!(head >= WHEEL_COLS as usize, "cursor followed: {head}");
        f.s.handle_mouse(f.w, click(MouseKind::ScrollLeft, 2, 2));
        f.s.handle_mouse(f.w, click(MouseKind::ScrollLeft, 2, 2));
        assert_eq!(hs(&f), 0, "clamped at the left edge");
        for _ in 0..100 {
            f.s.handle_mouse(f.w, click(MouseKind::ScrollRight, 2, 2));
        }
        assert!(hs(&f) <= 100, "bounded by the widest line: {}", hs(&f));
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
        // Middle and right buttons are 1 and 2; no paste into the app.
        f.s.handle_mouse(
            f.w,
            Mouse {
                kind: MouseKind::Middle,
                ..click
            },
        );
        assert_eq!(sent(&mut f), b"\x1b[<1;3;2M\x1b[<1;3;2m".to_vec());
        f.s.handle_mouse(
            f.w,
            Mouse {
                kind: MouseKind::Right,
                ..click
            },
        );
        assert_eq!(sent(&mut f), b"\x1b[<2;3;2M\x1b[<2;3;2m".to_vec());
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

    #[test]
    fn clicks_handle_wrapped_rows_folds_virt_sticky_and_float_chrome() {
        use crate::core::extmark::Extmark;
        use crate::core::layout::{Dim, PanelSpec, Place, Tree};

        let mut f = fx(20, 10);
        f.open_text("fn outer() {\n    0123456789abcdefghij\n    fold_head\n    hidden1\n    hidden2\n    after\n}\n");
        let buf = f.buffer_of(f.focus());
        {
            let o = &mut f.s.window_mut(f.w).unwrap().options;
            o.number = false;
            o.relativenumber = false;
            o.signcolumn = crate::core::options::SignColumn::No;
            o.wrap = true;
            o.sticky_context = 1;
            o.scrolloff = 0;
        }
        // Close fold (2, 4) and attach 1 virtual line below line 5.
        let p = f.focus();
        f.s.pane_mut(p).unwrap().folded = vec![(2, 4)];
        f.s.pane_mut(p).unwrap().fold_init_for = Some(buf);
        let l5 = f.s.buffer(buf).unwrap().text.line_to_char(5);
        f.s.buffer_mut(buf).unwrap().extmarks.set(Extmark {
            ns: 1,
            start: l5,
            end: l5,
            virt_lines: vec![vec![("virt".into(), None)]],
            ..Default::default()
        });
        let text = f.s.buffer(buf).unwrap().text.clone();
        let p_mut = f.s.pane_mut(p).unwrap();
        p_mut.scroll = 1;
        p_mut.selection = Selection::single(Range::point(text.line_to_char(5), text.len_chars()));
        // Row 0 = sticky header (line 0); rows 1..2 = wrapped line 1; row 3 = fold(2..=4); row 4 = line 5; row 5 = virt(line 5).
        f.s.handle_mouse(f.w, click(MouseKind::Down, 0, 0));
        assert_eq!(f.sel().primary().cursor(), 0);
        // Reset scroll to 1 with cursor back inside outer block so sticky header returns.
        let p_mut = f.s.pane_mut(p).unwrap();
        p_mut.scroll = 1;
        p_mut.selection = Selection::single(Range::point(text.line_to_char(5), text.len_chars()));
        // Click on wrapped continuation row (row 2) lands past col 19 on line 1.
        f.s.handle_mouse(f.w, click(MouseKind::Down, 0, 2));
        assert!(f.sel().primary().cursor() > text.line_to_char(1) + 15);
        // Click on closed fold row (row 3) lands on fold start line 2 without opening fold.
        let p_mut = f.s.pane_mut(p).unwrap();
        p_mut.scroll = 1;
        p_mut.selection = Selection::single(Range::point(text.line_to_char(5), text.len_chars()));
        f.s.handle_mouse(f.w, click(MouseKind::Down, 0, 3));
        assert_eq!(
            text.char_to_line(f.sel().primary().cursor()),
            2,
            "click on closed fold must land on fold start"
        );
        assert_eq!(
            f.s.pane(p).unwrap().folded,
            vec![(2, 4)],
            "fold must stay closed"
        );
        // Click on virtual line (row 5) snaps to anchor line 5.
        let p_mut = f.s.pane_mut(p).unwrap();
        p_mut.scroll = 1;
        p_mut.selection = Selection::single(Range::point(text.line_to_char(5), text.len_chars()));
        f.s.handle_mouse(f.w, click(MouseKind::Down, 0, 5));
        assert_eq!(text.char_to_line(f.sel().primary().cursor()), 5);

        // Float border click focuses the float and does not leak to tiled pane or move its cursor.
        let tiled = f.focus();
        let before_sel = f.sel().clone();
        let float_buf = f.s.create_scratch(None, false);
        let float_pane = f.s.new_pane(float_buf);
        let panel = f.s.open_panel(
            f.w,
            PanelSpec {
                place: Place::Float {
                    width: Dim::Cells(20),
                    height: Dim::Cells(8),
                    row: None,
                    col: None,
                },
                border: true,
                title: None,
                input: None,
                tree: Tree::Pane(float_pane),
            },
            float_pane,
        );
        let frame =
            f.s.window(f.w)
                .unwrap()
                .layout
                .frames(f.s.window_area(f.w))
                .into_iter()
                .find(|fr| fr.panel == panel)
                .unwrap();
        f.s.focus_pane(f.w, tiled);
        f.s.handle_mouse(f.w, click(MouseKind::Down, frame.outer.x, frame.outer.y));
        assert_eq!(f.focus(), float_pane);
        assert_eq!(f.s.pane(tiled).unwrap().selection, before_sel);
    }
}
