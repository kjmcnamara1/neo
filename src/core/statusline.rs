//! What a statusline shows: the facts about one pane that the default bar
//! (`render::statusline`) and a Lua one (`neo.api.set_statusline`) draw.

use std::path::Path;

use crate::core::buffer::{Buffer, write_target};
use crate::core::icons;
use crate::core::ids::{PaneId, SpaceId, WindowId};
use crate::core::mode::Mode;
use crate::core::session::{GitTarget, Session};
use crate::core::sudo;
use crate::core::visual::layout_line;
use crate::git::{GitQuery, RepoInfo};

/// The registry key of the Lua statusline function.
pub const STATUSLINE: &str = "neo.statusline";

/// A segment list of `(text, highlight_group_name)` pairs.
pub type RawSegments = Vec<(String, &'static str)>;

/// The built-in statusline broken into its regions so a combined top bar can
/// place bufferline tabs in the filename area.
pub struct BuiltinBar {
    pub left: RawSegments,
    pub file: RawSegments,
    pub diff: RawSegments,
    pub right: RawSegments,
}

/// The mode's label and highlight group suffix (`Mode<suffix>`), shared by
/// the mode indicator and the terminal cursor (`Cursor<Mode>` links to
/// `Mode<Mode>` by default). Normal mode in a frozen pane is `FRZ`/`Freeze`.
pub fn mode_name(mode: Mode, frozen: bool, term: bool) -> (&'static str, &'static str) {
    match mode {
        Mode::Normal if frozen => ("FRZ", "Freeze"),
        Mode::Insert if term => ("TRM", "Terminal"),
        Mode::Normal => ("NOR", "Normal"),
        Mode::Insert => ("INS", "Insert"),
        Mode::Extend => ("EXT", "Extend"),
    }
}

/// Display width of `segs` (in cells, with tab width 1).
pub fn segs_width(segs: &[(String, &str)]) -> u16 {
    segs.iter()
        .map(|(s, _)| layout_line(s, 1).iter().map(|g| g.width).sum::<usize>())
        .sum::<usize>()
        .min(u16::MAX as usize) as u16
}

/// Whether `b` refuses edits or points at a file this process can't write
/// (and sudo hasn't unlocked).
pub(crate) fn buffer_readonly(b: &Buffer) -> bool {
    b.readonly
        || (!b.sudo
            && b.path
                .as_deref()
                .is_some_and(|p| !sudo::writable(&write_target(p))))
}

/// One pane's statusline facts.
#[derive(Debug, PartialEq)]
pub struct StatusInfo<'a> {
    pub mode: Mode,
    /// The pane is in freeze mode (`tab`).
    pub frozen: bool,
    /// The window's focused pane.
    pub focused: bool,
    /// A terminal buffer (Insert mode there labels `TRM`, not `INS`).
    pub term: bool,
    /// The remote alias when viewed through a hub proxy.
    pub remote: Option<&'a str>,
    /// The session's and the space's names.
    pub session: &'a str,
    pub space: &'a str,
    /// The space root's basename.
    pub cwd: String,
    /// The file's basename, else the buffer's name.
    pub name: String,
    pub modified: bool,
    /// Edits refused, or a file this process can't write (and sudo
    /// hasn't unlocked).
    pub readonly: bool,
    /// Read or written through sudo: saves go through sudo too.
    pub sudo: bool,
    pub filetype: String,
    pub selections: usize,
    /// 1-based: the primary selection's index.
    pub primary: usize,
    /// 1-based line and column (in chars) of the primary cursor.
    pub line: usize,
    pub col: usize,
    pub lines: usize,
    /// The space's work tree.
    pub git: Option<&'a RepoInfo>,
    /// Lines added and deleted in this file against `HEAD`.
    pub diff: Option<(u32, u32)>,
    /// Draw Nerd Font icons (the `nerd_font` option).
    pub nerd_font: bool,
}

impl StatusInfo<'_> {
    /// How far down the file the cursor is: `Top`, `Bot`, `All` or `N%`.
    pub fn progress(&self) -> String {
        match (self.lines <= 1, self.line <= 1, self.line >= self.lines) {
            (true, ..) => "All".into(),
            (_, true, _) => "Top".into(),
            (_, _, true) => "Bot".into(),
            _ => format!("{}%", self.line * 100 / self.lines),
        }
    }

    /// The built-in segments: mode, session, space (cwd), branch, git status;
    /// file (name, modified, readonly/sudo); diff; and right (filetype,
    /// selections, progress, position).
    pub fn builtin_bar(&self) -> BuiltinBar {
        let mut left = Vec::new();
        if self.focused {
            let (label, mode) = mode_name(self.mode, self.frozen, self.term);
            let group = match mode {
                "Normal" => "ModeNormal",
                "Insert" => "ModeInsert",
                "Extend" => "ModeExtend",
                "Freeze" => "ModeFreeze",
                "Terminal" => "ModeTerminal",
                _ => "ModeNormal",
            };
            left.push((format!(" {label} "), group));
        }
        if let Some(r) = self.remote {
            let label = if self.session != "default" {
                format!(" {r}/{}:", self.session)
            } else {
                format!(" {r}:")
            };
            left.push((label, "StatusLineSession"));
        } else if self.session != "default" {
            left.push((format!(" {}:", self.session), "StatusLineSession"));
        }
        left.push((format!(" {}", self.space), "StatusLineSpace"));
        if self.cwd != self.space {
            left.push((format!(" ({})", self.cwd), "StatusLine"));
        }
        if let Some(g) = self.git {
            let mut branch = format!(" {}{}", icons::BRANCH.get(self.nerd_font), g.branch);
            if g.ahead > 0 {
                branch.push_str(&format!(" ⇡{}", g.ahead));
            }
            if g.behind > 0 {
                branch.push_str(&format!(" ⇣{}", g.behind));
            }
            left.push((branch, "StatusLineBranch"));
            let counts = [
                (g.conflicts, '=', "StatusLineRemoved"),
                (g.staged, '+', "StatusLineAdded"),
                (g.modified, '!', "StatusLineChanged"),
                (g.untracked, '?', "StatusLineChanged"),
            ];
            for (n, mark, grp) in counts.into_iter().filter(|(n, ..)| *n > 0) {
                left.push((format!(" {mark}{n}"), grp));
            }
        }

        let mut file = vec![(format!("  {}", self.name), "StatusLine")];
        if self.modified {
            file.push((" [+]".into(), "StatusLine"));
        }
        if self.readonly {
            file.push((
                format!(" {}", icons::READONLY.get(self.nerd_font)),
                "StatusLine",
            ));
        } else if self.sudo {
            file.push((
                format!(" {}", icons::SUDO.get(self.nerd_font)),
                "StatusLine",
            ));
        }

        let mut diff = Vec::new();
        if let Some((added, removed)) = self.diff {
            if added > 0 {
                diff.push((format!(" +{added}"), "StatusLineAdded"));
            }
            if removed > 0 {
                diff.push((format!(" -{removed}"), "StatusLineRemoved"));
            }
        }

        let sels = if self.selections == 1 {
            "1 sel".to_string()
        } else {
            format!("{}/{} sels", self.primary, self.selections)
        };
        let right = vec![(
            format!(
                " {}  {sels}  {}  {}:{} ",
                self.filetype,
                self.progress(),
                self.line,
                self.col
            ),
            "StatusLine",
        )];
        BuiltinBar {
            left,
            file,
            diff,
            right,
        }
    }

    /// The `(x, width)` slot for embedded bufferline tabs in a combined bar of
    /// `width` cells.
    pub fn tabs_slot(&self, width: u16) -> (u16, u16) {
        let bar = self.builtin_bar();
        let left_w = segs_width(&bar.left);
        let right_w = segs_width(&bar.right);
        let diff_w = segs_width(&bar.diff);
        let tabs_x = left_w.saturating_add(1);
        if tabs_x.saturating_add(right_w).saturating_add(1) > width {
            return (tabs_x, 0);
        }
        let avail = width - tabs_x - right_w - 1;
        (tabs_x, avail.saturating_sub(diff_w))
    }
}

impl Session {
    /// Whether Lua replaced the built-in statusline via `neo.api.set_statusline`.
    pub(crate) fn has_lua_statusline(&self) -> bool {
        self.lua.as_ref().is_some_and(|lua| {
            lua.named_registry_value::<mlua::Function>(STATUSLINE)
                .is_ok()
        })
    }
    /// Queues a query of space `sp`'s work tree (replacing a pending one).
    pub(crate) fn space_refresh_git(&mut self, sp: SpaceId) {
        if let Some(root) = self.spaces.get(&sp).map(|s| s.root.clone()) {
            self.queue_git(GitTarget::Space(sp), root, GitQuery::Repo);
        }
    }

    /// The statusline facts of `pane` in window `w`.
    pub fn status_info(&self, w: WindowId, pane: PaneId) -> Option<StatusInfo<'_>> {
        let win = self.window(w)?;
        let p = self.pane(pane)?;
        let b = self.buffer(p.buffer)?;
        let space = self.spaces.get(&win.space)?;
        let ranges = p.selection.ranges();
        let primary = p.selection.primary_index();
        let r = &ranges[primary];
        let focused = win.focus == pane;
        let pos = if focused && win.mode == Mode::Insert {
            r.head
        } else {
            r.cursor()
        }
        .min(b.text.len_chars());
        let line = b.text.char_to_line(pos);
        let filetype = self.buffer_language(b.id).unwrap_or_else(|| {
            match () {
                _ if b.term.is_some() => "terminal",
                _ if b.explorer.is_some() => "explorer",
                _ if b.multi.is_some() => "multibuffer",
                _ if b.items.is_some() => "items",
                _ => "text",
            }
            .into()
        });
        Some(StatusInfo {
            mode: win.mode,
            frozen: p.frozen().is_some(),
            focused,
            term: b.term.is_some(),
            remote: win.peer_label.as_deref(),
            session: &self.name,
            space: &space.name,
            cwd: basename(&space.root),
            name: b
                .path
                .as_deref()
                .map(basename)
                .unwrap_or_else(|| b.display_name()),
            modified: b.modified(),
            readonly: buffer_readonly(b),
            sudo: b.sudo,
            filetype,
            selections: ranges.len(),
            primary: primary + 1,
            line: line + 1,
            col: pos - b.text.line_to_char(line) + 1,
            lines: b.text.len_lines(),
            git: space.git.as_ref(),
            diff: b
                .path
                .as_ref()
                .and_then(|path| space.git.as_ref()?.diff.get(path).copied()),
            nerd_font: win.options.nerd_font,
        })
    }
}

/// `path`'s last component (`/` for the root).
fn basename(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

#[cfg(test)]
mod tests {
    use crate::core::action::Action;
    use crate::core::action::tests::fx;
    use crate::core::selection::{Range, Selection};
    use crate::git::{GitQuery, GitReply, RepoInfo};

    #[test]
    fn info_of_a_file_pane() {
        let mut f = fx(40, 10);
        let root = f.s.spaces.values().next().unwrap().root.clone();
        std::fs::create_dir_all(root.join("src")).unwrap();
        let path = root.join("src/a.rs");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        f.s.apply(
            f.w,
            Action::OpenFile {
                path: path.clone(),
                force: false,
            },
        )
        .unwrap();
        let focus = f.focus();
        f.s.pane_mut(focus).unwrap().selection =
            Selection::new(vec![Range::new(0, 1), Range::new(6, 7)], 1);
        let jobs = f.s.take_git_spawns();
        let job = jobs.iter().find(|j| j.query == GitQuery::Repo).unwrap();
        let repo = RepoInfo {
            branch: "main".into(),
            diff: [(path.clone(), (2, 1))].into(),
            ..Default::default()
        };
        f.s.git_done(job.id, GitReply::Repo(Ok(Some(repo))));
        let i = f.s.status_info(f.w, focus).unwrap();
        assert_eq!(i.name, "a.rs");
        assert_eq!(i.filetype, "rust");
        assert_eq!((i.selections, i.primary), (2, 2));
        assert_eq!((i.line, i.col, i.lines), (2, 3, 4));
        assert_eq!(i.progress(), "50%");
        assert_eq!(i.git.unwrap().branch, "main");
        assert_eq!(i.diff, Some((2, 1)));
        assert!(i.focused && !i.modified);
    }
}
