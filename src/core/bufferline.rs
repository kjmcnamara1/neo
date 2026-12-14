//! The bufferline: one tab per file buffer of a window's space and per
//! terminal buffer, on the window's top row.

use crate::core::ids::{BufferId, WindowId};
use crate::core::layout::Rect;
use crate::core::session::Session;
use crate::core::visual::char_col;

/// One tab as drawn: its buffer, text, first column and width.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub buf: BufferId,
    pub text: String,
    pub x: u16,
    pub width: u16,
    pub current: bool,
}

impl Session {
    /// The buffers with a tab in window `w`, oldest first.
    fn tab_buffers(&self, w: WindowId) -> Vec<BufferId> {
        let Some(win) = self.window(w) else {
            return Vec::new();
        };
        let space = self.space(win.space).map_or(&[][..], |sp| &sp.buffers[..]);
        self.buffers_iter()
            .filter(|b| {
                b.term.is_some()
                    || (space.contains(&b.id)
                        && b.items.is_none()
                        && b.multi.is_none()
                        && b.explorer.is_none())
            })
            .map(|b| b.id)
            .collect()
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
                let dirty = if b.modified() { "[+] " } else { "" };
                let text = format!(" {name} {dirty}");
                let width = char_col(&text, usize::MAX, tw).min(u16::MAX as usize) as u16;
                Tab {
                    buf: b.id,
                    text,
                    x: 0,
                    width,
                    current: focused == Some(b.id),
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
