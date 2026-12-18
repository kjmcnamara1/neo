//! The bufferline: one tab per file buffer of a window's space, on the
//! window's top row (unlisted buffers, like the toggle terminal, have no tab). Pinned tabs come
//! first, then the order tabs were moved into (`tab_order`), then the
//! rest oldest first.

use crate::core::diagnostic::Severity;
use crate::core::ids::{BufferId, WindowId};
use crate::core::layout::Rect;
use crate::core::session::Session;
use crate::core::visual::char_col;

/// How a span of a tab is coloured over the tab's own style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabPaint {
    /// A devicon's colour.
    Rgb(u32),
    /// A highlight group's foreground (`DiagnosticSignError`, …).
    Group(&'static str),
}

/// One tab as drawn: its buffer, text, first column and width, plus
/// `(column offset, width, paint)` spans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub buf: BufferId,
    pub text: String,
    pub x: u16,
    pub width: u16,
    pub current: bool,
    pub paints: Vec<(u16, u16, TabPaint)>,
}

const PIN: &str = "\u{f0403}";

impl Session {
    /// The buffers with a tab in window `w`, oldest first.
    pub(crate) fn tab_buffers(&self, w: WindowId) -> Vec<BufferId> {
        let Some(win) = self.window(w) else {
            return Vec::new();
        };
        let space = self.space(win.space).map_or(&[][..], |sp| &sp.buffers[..]);
        self.buffers_iter()
            .filter(|b| {
                b.listed
                    && space.contains(&b.id)
                    && b.items.is_none()
                    && b.multi.is_none()
                    && b.explorer.is_none()
            })
            .map(|b| b.id)
            .collect::<Vec<_>>()
            .into_iter()
            .enumerate()
            .map(|(i, id)| {
                let pos = self.tab_order.iter().position(|x| *x == id);
                (
                    !self.pinned.contains(&id),
                    pos.is_none(),
                    pos.unwrap_or(i),
                    id,
                )
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|(_, _, _, id)| id)
            .collect()
    }

    /// Toggles whether the focused buffer is pinned.
    pub(crate) fn toggle_pin(&mut self, w: WindowId) {
        let b = self.focused_buffer(w);
        if !self.pinned.remove(&b) {
            self.pinned.insert(b);
        }
    }

    /// Moves the focused buffer's tab `by` places (staying among pinned
    /// tabs if pinned, among the others if not).
    pub(crate) fn move_tab(&mut self, w: WindowId, by: isize) {
        let b = self.focused_buffer(w);
        let mut tabs = self.tab_buffers(w);
        let Some(i) = tabs.iter().position(|x| *x == b) else {
            return;
        };
        let pinned = self.pinned.contains(&b);
        let group: Vec<usize> = (0..tabs.len())
            .filter(|j| self.pinned.contains(&tabs[*j]) == pinned)
            .collect();
        let at = group.iter().position(|j| *j == i).expect("own group");
        let to = at.saturating_add_signed(by).min(group.len() - 1);
        let item = tabs.remove(i);
        tabs.insert(group[to], item);
        // Tabs not in this window's list keep their relative place after.
        self.tab_order.retain(|x| !tabs.contains(x));
        tabs.append(&mut self.tab_order);
        self.tab_order = tabs;
    }

    /// Whether window `w` draws its bufferline (on row 0).
    pub fn bufferline_shown(&self, w: WindowId) -> bool {
        let Some(win) = self.window(w) else {
            return false;
        };
        let o = &win.options;
        o.bufferline
            && win.area().height > 1
            && (!o.bufferline_auto_hide || self.tab_buffers(w).len() > 1)
    }

    /// The panes' area of window `w`: between the bufferline (if shown) and
    /// the statusline/message rows.
    pub fn window_area(&self, w: WindowId) -> Rect {
        let Some(win) = self.window(w) else {
            return Rect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            };
        };
        let area = win.area();
        let top = u16::from(self.bufferline_shown(w)).min(area.height);
        Rect {
            x: area.x,
            y: area.y + top,
            width: area.width,
            height: area.height - top,
        }
    }

    /// The tabs window `w` shows, dropped from the left until the focused
    /// buffer's tab ends on screen. Empty when the bufferline is hidden.
    pub fn bufferline(&self, w: WindowId) -> Vec<Tab> {
        let Some(win) = self.window(w).filter(|_| self.bufferline_shown(w)) else {
            return Vec::new();
        };
        let focused = self.pane(win.focus).map(|p| p.buffer);
        let tw = win.options.tab_width;
        let tabs: Vec<Tab> = self
            .tab_buffers(w)
            .into_iter()
            .filter_map(|id| self.buffer(id))
            .map(|b| {
                let name = match (&b.path, &b.term) {
                    (Some(p), None) => p
                        .file_name()
                        .map_or_else(|| b.display_name(), |n| n.to_string_lossy().into_owned()),
                    _ => b.display_name(),
                };
                let mut text = String::from(" ");
                let mut paints = Vec::new();
                let col = |t: &str| char_col(t, usize::MAX, tw).min(u16::MAX as usize) as u16;
                let mut paint = |text: &mut String, s: &str, p: TabPaint| {
                    let x = col(text);
                    text.push_str(s);
                    paints.push((x, col(text) - x, p));
                };
                if let (Some(p), None) = (&b.path, &b.term) {
                    let file = p.file_name().map(|n| n.to_string_lossy());
                    let (icon, rgb) = crate::core::explorer::devicon(file.as_deref().unwrap_or(""));
                    paint(&mut text, icon, TabPaint::Rgb(rgb));
                    text.push(' ');
                } else if b.term.is_some() {
                    // nf-dev-terminal in nvim-web-devicons' terminal green.
                    paint(&mut text, "\u{e795}", TabPaint::Rgb(0x31b53e));
                    text.push(' ');
                }
                if self.pinned.contains(&b.id) {
                    text.push_str(PIN);
                    text.push(' ');
                }
                text.push_str(&name);
                text.push(' ');
                for (sev, sign, group) in [
                    (Severity::Error, "E", "DiagnosticSignError"),
                    (Severity::Warn, "W", "DiagnosticSignWarn"),
                ] {
                    let n = b.diagnostics().iter().filter(|d| d.severity == sev).count();
                    if n > 0 {
                        paint(&mut text, &format!("{sign}{n}"), TabPaint::Group(group));
                        text.push(' ');
                    }
                }
                if b.modified() {
                    text.push_str("[+] ");
                }
                let width = col(&text);
                Tab {
                    buf: b.id,
                    text,
                    x: 0,
                    width,
                    current: focused == Some(b.id),
                    paints,
                }
            })
            .collect();
        let end: usize = match tabs.iter().position(|t| t.current) {
            Some(i) => tabs[..=i].iter().map(|t| t.width as usize).sum(),
            None => 0,
        };
        let mut skip = 0;
        let mut shown = end;
        while shown > win.width as usize && skip < tabs.len() {
            shown -= tabs[skip].width as usize;
            skip += 1;
        }
        let mut x = 0usize;
        let mut out = Vec::new();
        for mut t in tabs.into_iter().skip(skip) {
            if x >= win.width as usize {
                break;
            }
            t.x = x as u16;
            t.width = t.width.min(win.width - t.x);
            x += t.width as usize;
            out.push(t);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use crate::core::action::Action;
    use crate::core::action::tests::fx;
    use crate::core::mouse::{Mouse, MouseKind};

    #[test]
    fn unlisted_buffers_have_no_tab() {
        let mut f = fx(120, 10);
        f.s.window_mut(f.w).unwrap().options.bufferline = true;
        f.s.window_mut(f.w).unwrap().options.bufferline_auto_hide = false;
        let t = f.s.open_terminal(f.w, None).unwrap();
        assert!(f.s.bufferline(f.w).iter().any(|tab| tab.buf == t));
        f.s.buffer_mut(t).unwrap().listed = false;
        assert!(f.s.bufferline(f.w).iter().all(|tab| tab.buf != t));
    }

    #[test]
    fn scroll_sync_follows_the_focused_pane() {
        let mut f = fx(40, 10);
        let text: String = (0..30).map(|i| format!("l{i}\n")).collect();
        f.open_text(&text);
        f.do_(Action::SplitPane(crate::core::layout::Axis::Column));
        let panes = f.s.window(f.w).unwrap().layout.tiled_panes();
        let (a, b) = (panes[0], panes[1]);
        f.s.window_mut(f.w).unwrap().scroll_sync.push(vec![a, b]);
        f.s.focus_pane(f.w, a);
        f.s.pane_mut(a).unwrap().scroll = 4;
        f.s.pane_mut(a).unwrap().selection =
            crate::core::selection::Selection::single(crate::core::selection::Range::new(16, 17));
        f.s.sync_scrolled_panes();
        assert_eq!(f.s.pane(b).unwrap().scroll, 4);
        let cursor = f.s.pane(b).unwrap().selection.primary().cursor();
        assert_eq!(cursor, 16, "the cursor follows too");
        f.s.focus_pane(f.w, b);
        f.s.pane_mut(b).unwrap().scroll = 2;
        f.s.sync_scrolled_panes();
        assert_eq!(f.s.pane(a).unwrap().scroll, 2);
    }

    #[test]
    fn pin_reorder_icons_and_middle_click_close() {
        let mut f = fx(120, 10);
        let root = f.root();
        for n in ["a.rs", "b.rs", "c.txt"] {
            std::fs::write(root.join(n), "x\n").unwrap();
            f.do_(Action::OpenFile {
                path: root.join(n),
                force: false,
            });
        }
        let names = |f: &crate::core::action::tests::Fx| -> Vec<String> {
            f.s.bufferline(f.w)
                .iter()
                .map(|t| t.text.split_whitespace().last().unwrap().to_string())
                .collect()
        };
        assert_eq!(names(&f), ["a.rs", "b.rs", "c.txt"]);
        // An icon with its colour leads each file tab.
        let tab = &f.s.bufferline(f.w)[0];
        assert!(matches!(tab.paints[0], (1, 1, super::TabPaint::Rgb(_))));
        f.do_(Action::MoveTab(-1));
        assert_eq!(names(&f), ["a.rs", "c.txt", "b.rs"]);
        f.do_(Action::MoveTab(-5));
        assert_eq!(names(&f), ["c.txt", "a.rs", "b.rs"]);
        // Pinning b.rs puts it first.
        f.do_(Action::OpenFile {
            path: root.join("b.rs"),
            force: false,
        });
        f.do_(Action::TogglePin);
        assert_eq!(names(&f), ["b.rs", "c.txt", "a.rs"]);
        assert!(f.s.bufferline(f.w)[0].text.contains(super::PIN));
        let a = f.s.bufferline(f.w)[2].clone();
        f.s.handle_mouse(
            f.w,
            Mouse {
                kind: MouseKind::Close,
                x: a.x + 1,
                y: 0,
            },
        );
        assert_eq!(names(&f), ["b.rs", "c.txt"]);
    }
}
