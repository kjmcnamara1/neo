//! The which-key popup: what it lists (a pending prefix's keys, `?`'s
//! context keys, `ctrl-?`'s every binding), laid out in rows of columns
//! within a bounded box, scrolled with `ctrl-d`/`ctrl-u`.

use crate::core::bindings::binding_label;
use crate::core::ids::WindowId;
use crate::core::keymap::{Binding, CharAction, Keymap};
use crate::core::keyparse::key_name;
use crate::core::mode::Mode;
use crate::core::session::{Session, WhichKey};

/// An optional title, then `(keys, label)` rows.
type Sections = Vec<(Option<String>, Vec<(String, String)>)>;

/// The popup as drawn: `rows[scroll..scroll + height]` of `total`, each a
/// line of text and whether it is a section title.
#[derive(Debug, PartialEq, Eq)]
pub struct Popup {
    pub rows: Vec<(String, bool)>,
    pub width: u16,
    pub height: u16,
    pub scroll: usize,
}

impl Popup {
    pub fn total(&self) -> usize {
        self.rows.len()
    }

    /// Rows past the visible ones (the footer says so).
    pub fn scrollable(&self) -> bool {
        self.rows.len() > self.height as usize
    }
}

/// The popup's largest size in a `width`×`height` window: two thirds of
/// the width (at least 40) and half the height (at least 8), above the
/// window's last row.
pub fn max_size(width: u16, height: u16) -> (u16, u16) {
    let avail = height.saturating_sub(1);
    (
        (width * 2 / 3).max(40).min(width),
        (height / 2).max(8).min(avail),
    )
}

fn rows_of(map: &Keymap) -> Vec<(String, String)> {
    let mut rows: Vec<(String, String)> = map
        .entries()
        .map(|(k, b)| {
            let label = map
                .label(k)
                .map_or_else(|| binding_label(b), str::to_string);
            (key_name(k), label)
        })
        .collect();
    rows.sort();
    rows
}

/// The `:` / `/` prompt's built-in keys.
const PROMPT_KEYS: &[(&str, &str)] = &[
    ("enter", "run (or accept the picked match)"),
    ("esc", "cancel (or close the match menu)"),
    ("tab / shift-tab", "pick the next / previous match"),
    ("ctrl-n / ctrl-p", "pick the next / previous match"),
    ("ctrl-y", "accept the picked or first match"),
    ("ctrl-e", "close the match menu"),
    ("up / down", "history (matching what's typed)"),
    ("ctrl-u", "clear the line"),
    ("left / right / home / end", "move"),
    ("alt-s", "flash labels (in /)"),
];

fn all(session: &Session, w: WindowId) -> Sections {
    let k = &session.keymaps;
    let prompt = session.window(w).is_some_and(|win| win.prompt.is_some());
    let prompt = prompt.then(|| {
        let rows = PROMPT_KEYS
            .iter()
            .map(|(k, l)| (k.to_string(), l.to_string()))
            .collect();
        (Some("Prompt".to_string()), rows)
    });
    prompt
        .into_iter()
        .chain(
            [
                ("Normal", k.mode(Mode::Normal)),
                ("Extend", k.mode(Mode::Extend)),
                ("Insert", k.mode(Mode::Insert)),
                ("Explorer", k.explorer()),
                ("Terminal", k.terminal()),
            ]
            .into_iter()
            .map(|(name, map)| {
                let rows = map
                    .leaves()
                    .into_iter()
                    .map(|(ks, b)| {
                        let keys: Vec<String> = ks.iter().map(key_name).collect();
                        let label = map
                            .label_at(&ks)
                            .map_or_else(|| binding_label(b), str::to_string);
                        (keys.join(" "), label)
                    })
                    .collect();
                (Some(name.to_string()), rows)
            }),
        )
        .collect()
}

/// `sections` as lines of `cells` columns, each cell `cell_w` wide; titles
/// take a line of their own. At most `max_cols` columns (0: no limit).
fn layout(sections: &Sections, max_w: usize, max_cols: usize) -> (Vec<(String, bool)>, usize) {
    let cells: Vec<Vec<String>> = sections
        .iter()
        .map(|(_, rows)| {
            let key_w = rows
                .iter()
                .map(|(k, _)| k.chars().count())
                .max()
                .unwrap_or(0);
            rows.iter()
                .map(|(k, l)| format!(" {k:<key_w$}  {l} "))
                .collect()
        })
        .collect();
    let cell_w = cells
        .iter()
        .flatten()
        .map(|c| c.chars().count())
        .max()
        .unwrap_or(0)
        .clamp(1, max_w);
    let fit = (max_w / cell_w).max(1);
    let cols = if max_cols == 0 {
        fit
    } else {
        fit.min(max_cols)
    };
    let mut lines = Vec::new();
    for ((title, _), cells) in sections.iter().zip(&cells) {
        if let Some(t) = title {
            lines.push((format!(" {t} "), true));
        }
        for chunk in cells.chunks(cols) {
            let line: String = chunk.iter().map(|c| format!("{c:<cell_w$}")).collect();
            lines.push((line, false));
        }
    }
    let width = lines
        .iter()
        .map(|(l, _)| l.chars().count())
        .max()
        .unwrap_or(0)
        .min(max_w);
    (lines, width)
}

impl Session {
    /// The which-key popup window `w` shows now, if any.
    pub fn which_key_popup(&self, w: WindowId) -> Option<Popup> {
        let win = self.window(w)?;
        let mode = win.mode;
        // The automatic popups (a pending prefix, marks, registers) wait
        // for `which_key_delay` after the last key; `next_wake` redraws.
        let rested = win
            .last_key_at
            .is_none_or(|t| t.elapsed() >= self.which_key_delay);
        let sections = match win.which_key {
            Some(WhichKey::All) => all(self, w),
            Some(WhichKey::Context) => {
                vec![(
                    Some(format!("{mode:?}")),
                    rows_of(&self.context_keymap(w, mode)),
                )]
            }
            None if rested
                && win.prompt.is_none()
                && matches!(
                    win.keys.awaiting,
                    Some(CharAction::SetMark | CharAction::GotoMark)
                ) =>
            {
                vec![(Some("Marks".into()), self.mark_rows(w))]
            }
            None if rested
                && win.prompt.is_none()
                && win.keys.awaiting == Some(CharAction::SelectRegister) =>
            {
                vec![(Some("Registers".into()), self.register_rows(w))]
            }
            None if rested && win.prompt.is_none() && win.keys.awaiting.is_none() => {
                match self.binding_for(w, mode, &win.keys.pending) {
                    Some(Binding::Prefix(map)) => {
                        // A named prefix (`{ group = "…" }`) titles its keys.
                        let group = self
                            .context_keymap(w, mode)
                            .label_at(&win.keys.pending)
                            .map(str::to_string);
                        vec![(group, rows_of(&map))]
                    }
                    _ => return None,
                }
            }
            None => return None,
        };
        let (max_w, max_h) = max_size(win.width, win.height);
        let (rows, width) = layout(&sections, max_w as usize, win.options.which_key_columns);
        if rows.is_empty() || max_h == 0 {
            return None;
        }
        let height = (rows.len().min(max_h as usize)) as u16;
        // A scrollable popup gives its last row to the footer.
        let page = if rows.len() > max_h as usize {
            height as usize - 1
        } else {
            height as usize
        };
        let scroll = win
            .which_key_scroll
            .min(rows.len().saturating_sub(page.max(1)));
        Some(Popup {
            rows,
            width: width as u16,
            height,
            scroll,
        })
    }

    /// Which-key rows for the registers: name, description, then the
    /// first value's first line (`+N` more values). `%` (the focused
    /// buffer's absolute path) and `_` (the black hole) always list.
    fn register_rows(&self, w: WindowId) -> Vec<(String, String)> {
        fn describe(c: char) -> &'static str {
            match c {
                '"' => "unnamed (last yank/delete)",
                '_' => "black hole (discarded)",
                '%' => "current file",
                '/' => "last search",
                '@' => "last macro",
                '+' => "system clipboard",
                '*' => "primary selection",
                'a'..='z' => "named register",
                '0' => "last yank",
                '1'..='9' => "recent delete (1 newest)",
                '=' => "expression (Lua)",
                _ => "register",
            }
        }
        let contents = |_c: char, v: &[String]| {
            let first: String = v
                .first()
                .and_then(|s| s.lines().next())
                .unwrap_or("")
                .chars()
                .take(40)
                .collect();
            let more = if v.len() > 1 {
                format!(" +{}", v.len() - 1)
            } else {
                String::new()
            };
            format!("{first}{more}")
        };
        let mut rows: Vec<(String, String)> = self
            .registers
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(c, v)| {
                (
                    c.to_string(),
                    format!("{}: {}", describe(c), contents(c, v)),
                )
            })
            .collect();
        let here = self
            .buffer(self.focused_buffer(w))
            .and_then(|b| b.path.as_ref())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        rows.push(("%".into(), format!("current file: {here}")));
        rows.push(("_".into(), "black hole (discarded): (nothing)".into()));
        if self.registers.get('=').is_none() {
            rows.push(("=".into(), "expression (Lua): (prompt)".into()));
        }
        rows.sort();
        rows
    }

    /// `ctrl-d` / `ctrl-u` while the popup shows: half a page down or up.
    pub(crate) fn which_key_scroll(&mut self, w: WindowId, down: bool) {
        let Some(p) = self.which_key_popup(w) else {
            return;
        };
        let half = (p.height as usize / 2).max(1);
        let page = p.height as usize - usize::from(p.scrollable());
        let max = p.total().saturating_sub(page.max(1));
        let next = if down {
            (p.scroll + half).min(max)
        } else {
            p.scroll.saturating_sub(half)
        };
        if let Some(win) = self.window_mut(w) {
            win.which_key_scroll = next;
        }
    }
}
