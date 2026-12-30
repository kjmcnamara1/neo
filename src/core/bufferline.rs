//! The bufferline: one tab per file buffer of a window's space, on the
//! window's top row (unlisted buffers, like the toggle terminal, have no tab). Pinned tabs come
//! first, then the order tabs were moved into (`tab_order`), then the
//! rest oldest first. A tab is the file's name, after its fish-style
//! directory when another tab has the same name; icons and diagnostics are
//! left to a bufferline plugin.

use std::collections::HashMap;
use std::path::{Component, Path};

use crate::core::ids::{BufferId, WindowId};
use crate::core::layout::Rect;
use crate::core::session::Session;
use crate::core::visual::char_col;

/// One tab as drawn: its buffer, text, first column and width. `dir` is the
/// column offset and width of the directory before the file name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub buf: BufferId,
    pub text: String,
    pub x: u16,
    pub width: u16,
    pub dir: (u16, u16),
    pub current: bool,
}

/// `path` as a tab shows it, in full: relative to `root` when inside it, else
/// absolute (`~` for `home`). Returns what it starts with and its components.
fn shown_parts(path: &Path, root: &Path, home: Option<&Path>) -> (&'static str, Vec<String>) {
    let (prefix, rest) = match path.strip_prefix(root) {
        Ok(rel) => ("", rel),
        Err(_) => match home.and_then(|h| path.strip_prefix(h).ok()) {
            Some(rel) => ("~/", rel),
            None => ("/", path.strip_prefix("/").unwrap_or(path)),
        },
    };
    let parts = rest
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    (prefix, parts)
}

/// `path` as fish's prompt shows a directory: every directory but the file
/// cut to its first character (two for a dotted one), or to as many as tell
/// it from the paths in `others`.
pub fn fish_path(path: &Path, root: &Path, home: Option<&Path>, others: &[&Path]) -> String {
    let (prefix, parts) = shown_parts(path, root, home);
    let others: Vec<Vec<String>> = others
        .iter()
        .map(|o| shown_parts(o, root, home))
        .filter(|(p, _)| *p == prefix)
        .map(|(_, parts)| parts)
        .collect();
    let last = parts.len().saturating_sub(1);
    let short: Vec<String> = parts
        .iter()
        .enumerate()
        .map(|(i, p)| {
            if i == last {
                return p.clone();
            }
            // Two paths need telling apart only where they first differ.
            let n = others
                .iter()
                .filter(|o| o.len() > i && o[..i] == parts[..i] && o[i] != *p)
                .map(|o| {
                    1 + p
                        .chars()
                        .zip(o[i].chars())
                        .take_while(|(a, b)| a == b)
                        .count()
                })
                .max()
                .unwrap_or(1)
                .max(if p.starts_with('.') { 2 } else { 1 });
            p.chars().take(n).collect()
        })
        .collect();
    format!("{prefix}{}", short.join("/"))
}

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

    /// Whether window `w` draws its bufferline (inside the top statusline when
    /// `global_statusline()` is on, else on its own row 0).
    pub fn bufferline_shown(&self, w: WindowId) -> bool {
        let Some(win) = self.window(w) else {
            return false;
        };
        let o = &win.options;
        if win.global_statusline() {
            return o.bufferline && win.height > 0 && !self.tab_buffers(w).is_empty();
        }
        o.bufferline
            && win.area().height > 1
            && (!o.bufferline_auto_hide || self.tab_buffers(w).len() > 1)
    }

    /// The panes' area of window `w`: below the top bar (the global statusline,
    /// which embeds the bufferline, or a standalone bufferline).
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
        if win.global_statusline() {
            return area;
        }
        let top = u16::from(self.bufferline_shown(w)).min(area.height);
        Rect {
            x: area.x,
            y: area.y + top,
            width: area.width,
            height: area.height - top,
        }
    }

    /// The tabs window `w` shows, dropped from the left until the focused
    /// buffer's tab ends inside its slot. Empty when the bufferline is hidden
    /// (or replaced by a Lua statusline in the combined top bar).
    pub fn bufferline(&self, w: WindowId) -> Vec<Tab> {
        let Some(win) = self.window(w).filter(|_| self.bufferline_shown(w)) else {
            return Vec::new();
        };
        let (x_start, room) = if win.global_statusline() {
            if self.has_lua_statusline() {
                return Vec::new();
            }
            let Some(info) = self.status_info(w, win.focus) else {
                return Vec::new();
            };
            info.tabs_slot(win.width)
        } else {
            (0, win.width)
        };
        if room == 0 {
            return Vec::new();
        }
        let focused = self.pane(win.focus).map(|p| p.buffer);
        let tw = win.options.tab_width;
        let root = self
            .space(win.space)
            .map(|sp| sp.root.clone())
            .unwrap_or_default();
        let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
        let col = |t: &str| char_col(t, usize::MAX, tw).min(u16::MAX as usize) as u16;
        let shown: Vec<_> = self
            .tab_buffers(w)
            .into_iter()
            .filter_map(|id| self.buffer(id))
            .map(|b| (b, b.display_name()))
            .collect();
        let mut same_name: HashMap<&str, Vec<&Path>> = HashMap::new();
        for (b, name) in &shown {
            if let (Some(p), None) = (&b.path, &b.term) {
                same_name.entry(name).or_default().push(p);
            }
        }
        let tabs: Vec<Tab> = shown
            .iter()
            .map(|(b, name)| {
                let dir = match (&b.path, &b.term) {
                    (Some(p), None) if same_name[name.as_str()].len() > 1 => {
                        let others = &same_name[name.as_str()];
                        let path = fish_path(p, &root, home.as_deref(), others);
                        path.strip_suffix(name.as_str()).unwrap_or("").to_string()
                    }
                    _ => String::new(),
                };
                let mut text = String::from(" ");
                if self.pinned.contains(&b.id) {
                    text.push_str(crate::core::icons::PIN.get(win.options.nerd_font));
                    text.push(' ');
                }
                let dir_x = col(&text);
                text.push_str(&dir);
                let dir = (dir_x, col(&text) - dir_x);
                text.push_str(name);
                text.push(' ');
                if b.modified() {
                    text.push_str("[+] ");
                }
                if crate::core::statusline::buffer_readonly(b) {
                    text.push_str(crate::core::icons::READONLY.get(win.options.nerd_font));
                    text.push(' ');
                } else if b.sudo {
                    text.push_str(crate::core::icons::SUDO.get(win.options.nerd_font));
                    text.push(' ');
                }
                let width = col(&text);
                Tab {
                    buf: b.id,
                    text,
                    x: 0,
                    width,
                    dir,
                    current: focused == Some(b.id),
                }
            })
            .collect();
        let gap = usize::from(win.global_statusline());
        let (end, cur) = match tabs.iter().position(|t| t.current) {
            Some(i) => (
                tabs[..=i].iter().map(|t| t.width as usize).sum::<usize>() + gap * i,
                i,
            ),
            None => (0, 0),
        };
        let mut skip = 0;
        let mut shown = end;
        while shown > room as usize && skip < cur {
            shown -= tabs[skip].width as usize + gap;
            skip += 1;
        }
        let mut x = x_start as usize;
        let limit = x_start as usize + room as usize;
        let mut out = Vec::new();
        for (idx, mut t) in tabs.into_iter().skip(skip).enumerate() {
            if idx > 0 {
                x += gap;
            }
            if x >= limit {
                break;
            }
            t.x = x as u16;
            t.width = t.width.min((limit - x) as u16);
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
    fn pin_reorder_and_middle_click_close() {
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
        assert!(
            f.s.bufferline(f.w)[0].text.starts_with(" ^ "),
            "{:?}",
            f.s.bufferline(f.w)[0]
        );
        let a = f.s.bufferline(f.w)[2].clone();
        f.s.handle_mouse(
            f.w,
            Mouse {
                kind: MouseKind::Middle,
                x: a.x + 1,
                y: 0,
            },
        );
        assert_eq!(names(&f), ["b.rs", "c.txt"]);
    }

    #[test]
    fn directories_show_only_for_shared_names() {
        let mut f = fx(120, 10);
        let root = f.root();
        for n in ["src/core/mod.rs", "src/main.rs", "lib/mod.rs"] {
            std::fs::create_dir_all(root.join(n).parent().unwrap()).unwrap();
            std::fs::write(root.join(n), "x\n").unwrap();
        }
        let open = |f: &mut crate::core::action::tests::Fx, n: &str| {
            f.do_(Action::OpenFile {
                path: root.join(n),
                force: false,
            });
        };
        let tabs = |f: &crate::core::action::tests::Fx| -> Vec<(String, (u16, u16))> {
            f.s.bufferline(f.w)
                .into_iter()
                .map(|t| (t.text, t.dir))
                .collect()
        };
        open(&mut f, "src/core/mod.rs");
        open(&mut f, "src/main.rs");
        assert_eq!(
            tabs(&f),
            [(" mod.rs ".into(), (1, 0)), (" main.rs ".into(), (1, 0))]
        );
        open(&mut f, "lib/mod.rs");
        f.do_(Action::TogglePin);
        assert_eq!(
            tabs(&f),
            [
                (" ^ l/mod.rs ".into(), (3, 2)),
                (" s/c/mod.rs ".into(), (1, 4)),
                (" main.rs ".into(), (1, 0)),
            ]
        );
    }

    #[test]
    fn fish_paths() {
        use std::path::Path;
        let (root, home) = (Path::new("/home/u/proj"), Some(Path::new("/home/u")));
        let fp = |p: &str| super::fish_path(Path::new(p), root, home, &[]);
        assert_eq!(fp("/home/u/proj/main.rs"), "main.rs");
        assert_eq!(fp("/home/u/proj/src/core/session.rs"), "s/c/session.rs");
        assert_eq!(fp("/home/u/proj/.config/neo/a.lua"), ".c/n/a.lua");
        assert_eq!(fp("/home/u/notes/todo.md"), "~/n/todo.md");
        assert_eq!(fp("/etc/nginx/nginx.conf"), "/e/n/nginx.conf");
        assert_eq!(
            super::fish_path(Path::new("/etc/x"), root, None, &[]),
            "/e/x"
        );
    }

    #[test]
    fn fish_paths_that_collide_grow_until_they_differ() {
        use std::path::Path;
        let (root, home) = (Path::new("/home/u/proj"), Some(Path::new("/home/u")));
        let check = |cases: &[(&str, &str)]| {
            let all: Vec<&Path> = cases.iter().map(|(p, _)| Path::new(*p)).collect();
            for (p, want) in cases {
                assert_eq!(super::fish_path(Path::new(p), root, home, &all), *want);
            }
        };
        // Only the directory that differs grows; `render` needs no more.
        check(&[
            ("/home/u/proj/src/lsp/mod.rs", "s/ls/mod.rs"),
            ("/home/u/proj/src/lua/mod.rs", "s/lu/mod.rs"),
            ("/home/u/proj/src/render/mod.rs", "s/r/mod.rs"),
        ]);
        // One name starting another, dotted names, and a parent that differs.
        check(&[
            ("/home/u/proj/co/a", "co/a"),
            ("/home/u/proj/core/a", "cor/a"),
        ]);
        check(&[
            ("/home/u/proj/.config/a", ".co/a"),
            ("/home/u/proj/.cache/a", ".ca/a"),
        ]);
        check(&[
            ("/home/u/proj/apps/web/a", "ap/w/a"),
            ("/home/u/proj/assets/web/a", "as/w/a"),
        ]);
        // Different starts already tell paths apart.
        check(&[("/home/u/proj/src/a", "s/a"), ("/home/u/src/a", "~/s/a")]);
    }
}
