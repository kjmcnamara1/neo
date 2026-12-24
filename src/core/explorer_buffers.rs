//! The session side of the explorer: listing, folding, opening files and
//! keeping cursors out of the hidden suffixes.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::core::action::FoldOp;
use crate::core::changeset::ChangeSet;
use crate::core::explorer::{
    Explorer, ExplorerOpts, Node, diff, parse_line, root_label, visible_len,
};
use crate::core::ids::{BufferId, PaneId, SpaceId, WindowId};
use crate::core::items::Target;
use crate::core::layout::{Place, Rect};
use crate::core::mode::Mode;
use crate::core::multi_buffers::Location;
use crate::core::selection::{Range, Selection};
use crate::core::session::{Closing, GitTarget, Session};
use crate::core::text::{first_non_ws, last_line, line_without_eol};

pub(crate) const DIRTY: &str = "explorer: write or undo changes first";

/// Rows of an explorer's filter box (a bordered input row).
pub const BOX_ROWS: u16 = 3;

/// The row whose line carries `id`.
fn row_of_id(text: &ropey::Rope, id: u64) -> Option<usize> {
    (0..text.len_lines()).find(|&r| parse_line(&line_without_eol(text, r)).id == Some(id))
}

/// The leading spaces of a line, as a depth (two per level).
fn indent(line: &str) -> usize {
    line.len() - line.trim_start_matches(' ').len()
}

/// The directory row holding `row` (0, the root, for top-level entries).
fn enclosing_row(text: &ropey::Rope, row: usize) -> usize {
    let depth = indent(&line_without_eol(text, row));
    (0..row)
        .rev()
        .find(|&r| indent(&line_without_eol(text, r)) < depth)
        .unwrap_or(0)
}

/// Adds every directory under `dir` to `open`, listed as the explorer
/// lists them.
// shortcut: stops after MAX_OPEN_ALL directories so `zR` on a huge tree
// can't stall the server; upgrade to an async walk if that bites.
fn open_dirs_under(
    opts: &ExplorerOpts,
    dir: &Path,
    open: &mut BTreeSet<PathBuf>,
    budget: &mut usize,
) {
    let entries =
        crate::finder::list_dir(dir, opts.hidden, opts.ignored, &opts.exclude).unwrap_or_default();
    for l in entries.into_iter().filter(|l| l.dir && !l.link) {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let path = dir.join(&l.name);
        open_dirs_under(opts, &path, open, budget);
        open.insert(path);
    }
}

const MAX_OPEN_ALL: usize = 2000;

impl Session {
    /// The shared explorer buffer rooted at `root`, made (and listed) if
    /// none is.
    pub(crate) fn open_explorer(&mut self, root: &Path) -> std::io::Result<BufferId> {
        self.open_explorer_for(root, None)
    }

    /// The explorer rooted at `root` that `owner` has (`None`: the shared
    /// one), made if there is none.
    pub(crate) fn open_explorer_for(
        &mut self,
        root: &Path,
        owner: Option<WindowId>,
    ) -> std::io::Result<BufferId> {
        if !std::fs::metadata(root).is_ok_and(|m| m.is_dir()) {
            return Err(std::io::Error::other(format!(
                "not a directory: {}",
                root.display()
            )));
        }
        if let Some(b) = self.buffers_iter().find(|b| {
            b.explorer
                .as_ref()
                .is_some_and(|e| e.root == root && e.owner == owner)
        }) {
            return Ok(b.id);
        }
        if owner.is_some() {
            // A window keeps one sidebar tree: an older one at another
            // root goes, unless it is shown or has changes.
            let old: Vec<BufferId> = self
                .buffers_iter()
                .filter(|b| b.explorer.as_ref().is_some_and(|e| e.owner == owner))
                .filter(|b| !b.modified())
                .map(|b| b.id)
                .collect();
            for b in old {
                if let Some(ex) = self.buffer_mut(b).and_then(|b| b.explorer.as_mut()) {
                    ex.owner = None;
                }
                self.drop_if_orphan(b);
            }
        }
        let id = self.create_scratch(Some(root_label(root)), false);
        let opts = self.explorer_opts.clone();
        let mut ex = Explorer::new(root.to_path_buf(), opts, &mut || self.alloc());
        ex.owner = owner;
        let b = self.buffer_mut(id).expect("just made");
        b.nofile = false;
        b.explorer = Some(ex);
        self.explorer_render(id);
        self.explorer_refresh_git(id);
        Ok(id)
    }

    /// `dir`'s entries, with the directories in `open` listed inside.
    /// Everything inside an ignored directory is ignored. With
    /// `opts.collapse`, a directory holding only a directory becomes one
    /// line with it.
    fn explorer_nodes(
        opts: ExplorerOpts,
        dir: &Path,
        open: &BTreeSet<PathBuf>,
        ignored: bool,
    ) -> std::io::Result<Vec<Node>> {
        let entries = crate::finder::list_dir(dir, opts.hidden, opts.ignored, &opts.exclude)?;
        Ok(Self::nodes_of(opts, dir, entries, open, ignored))
    }

    /// The nodes of `dir`, which holds `entries`.
    fn nodes_of(
        opts: ExplorerOpts,
        dir: &Path,
        entries: Vec<crate::finder::Listed>,
        open: &BTreeSet<PathBuf>,
        ignored: bool,
    ) -> Vec<Node> {
        let (hidden, ignored_opt, exclude) = (opts.hidden, opts.ignored, opts.exclude.clone());
        let list = |d: &Path| {
            crate::finder::list_dir(d, hidden, ignored_opt, &exclude).unwrap_or_default()
        };
        let mut out = Vec::new();
        for mut l in entries {
            let mut path = dir.join(&l.name);
            let mut ignored = ignored || l.ignored;
            let mut chain = Vec::new();
            let mut inside = None;
            if l.dir && (opts.collapse || open.contains(&path)) {
                let mut entries = list(&path);
                while opts.collapse && entries.len() == 1 && entries[0].dir {
                    let next = entries.pop().expect("one entry");
                    let deeper = path.join(&next.name);
                    chain.push(std::mem::replace(&mut path, deeper));
                    ignored |= next.ignored;
                    l = next;
                    entries = list(&path);
                }
                inside = Some(entries);
            }
            let children = match inside {
                Some(entries) if open.contains(&path) => {
                    Some(Self::nodes_of(opts.clone(), &path, entries, open, ignored))
                }
                _ => None,
            };
            out.push(Node {
                path,
                dir: l.dir,
                link: l.link,
                exec: l.exec,
                ignored,
                children,
                chain,
            });
        }
        out
    }

    /// The tree an explorer shows now: the listing, or while filtered the
    /// matching files inside their (open) directories.
    fn explorer_tree(&self, ex: &Explorer) -> Vec<Node> {
        match ex.walk.as_ref().filter(|l| !l.query().is_empty()) {
            // The best matches only (`text_rows`): a whole huge repo's
            // matches would cost every keystroke.
            Some(walk) => {
                let paths =
                    (0..walk.text_rows()).filter_map(|r| match &walk.item_at_row(r)?.target {
                        Some(crate::core::items::Target::Path(p)) => Some(p.clone()),
                        _ => None,
                    });
                filtered_tree(&ex.root, paths)
            }
            None => {
                Self::explorer_nodes(ex.opts.clone(), &ex.root, &ex.open, false).unwrap_or_default()
            }
        }
    }

    /// Sets an explorer's filter query (clean only). The first non-empty
    /// query walks the whole tree in the background.
    pub(crate) fn explorer_set_query(&mut self, buf: BufferId, query: &str) -> Result<(), String> {
        let Some(b) = self.buffer(buf) else {
            return Ok(());
        };
        if b.modified() {
            return Err(DIRTY.into());
        }
        let ex = self
            .buffer_mut(buf)
            .and_then(|b| b.explorer.as_mut())
            .expect("explorer");
        let opts = ex.opts.clone();
        let start = ex.walk.is_none() && !query.is_empty();
        if start {
            let mut walk = crate::core::items::ItemLayer::new();
            walk.set_regex(ex.regex);
            ex.walk = Some(walk);
        }
        let cwd = ex.root.clone();
        if let Some(walk) = ex.walk.as_mut() {
            walk.set_query(query);
        }
        if start {
            let walk = crate::finder::WalkOpts {
                cwd,
                hidden: opts.hidden,
                ignored: opts.ignored,
                exclude: opts.exclude.clone(),
                filename_first: false,
                icons: false,
            };
            self.start_finder(buf, crate::finder::FinderSpec::Files(walk));
        }
        self.explorer_render(buf);
        Ok(())
    }

    /// Files the filter's walk found; a clean, filtered explorer re-lists.
    pub(crate) fn explorer_walked(&mut self, buf: BufferId, items: Vec<crate::core::items::Item>) {
        let Some(b) = self.buffer_mut(buf) else {
            return;
        };
        let clean = !b.modified();
        let Some(walk) = b.explorer.as_mut().and_then(|e| e.walk.as_mut()) else {
            return;
        };
        walk.push_items(items);
        if clean && !walk.query().is_empty() {
            self.explorer_render(buf);
        }
    }

    /// Forgets an explorer's filter (and stops its walk).
    pub(crate) fn explorer_drop_walk(&mut self, buf: BufferId) {
        self.cancel_finder(buf);
        if let Some(ex) = self.buffer_mut(buf).and_then(|b| b.explorer.as_mut()) {
            ex.walk = None;
        }
    }

    /// Lists `buf` from disk, replacing its text and history. Each pane
    /// keeps its cursor on the same entry, else the same row.
    pub(crate) fn explorer_render(&mut self, buf: BufferId) {
        let Some(b) = self.buffer(buf) else { return };
        let Some(ex) = b.explorer.as_ref() else {
            return;
        };
        let tree = self.explorer_tree(ex);
        let old = b.text.clone();
        let marks: Vec<_> = self
            .panes_on(buf)
            .into_iter()
            .map(|p| {
                let cursor = self
                    .pane(p)
                    .expect("pane exists")
                    .selection
                    .primary()
                    .cursor();
                let row = old.char_to_line(cursor.min(old.len_chars()));
                let id = parse_line(&line_without_eol(&old, row)).id;
                let path = id
                    .and_then(|id| ex.entries.get(&id))
                    .map(|e| e.path.clone());
                (p, row, id, path)
            })
            .collect();
        let mut ex = self
            .buffer_mut(buf)
            .and_then(|b| b.explorer.take())
            .expect("explorer");
        let text = ex.render_text(&tree, &mut || self.alloc());
        let b = self.buffer_mut(buf).expect("buffer exists");
        b.name = Some(root_label(&ex.root));
        b.explorer = Some(ex);
        b.set_text_untracked(&text);
        let new = b.text.clone();
        let ex = b.explorer.as_ref().expect("explorer");
        let marks: Vec<(PaneId, usize)> = marks
            .into_iter()
            .map(|(p, row, id, path)| {
                // A line folded away leaves its cursor on the closed ancestor.
                let ancestor = || {
                    path.as_deref()?
                        .ancestors()
                        .skip(1)
                        .find_map(|a| row_of_id(&new, *ex.by_path.get(a)?))
                };
                let row = id
                    .and_then(|id| row_of_id(&new, id))
                    .or_else(ancestor)
                    .unwrap_or(row.min(last_line(&new)));
                (p, row)
            })
            .collect();
        for (p, row) in marks {
            self.explorer_place(p, row);
        }
    }

    /// Puts `pane`'s cursor on the first char of `row`'s name.
    fn explorer_place(&mut self, pane: PaneId, row: usize) {
        let Some(p) = self.pane(pane) else { return };
        let Some(b) = self.buffer(p.buffer) else {
            return;
        };
        let text = b.text.clone();
        let row = row.min(last_line(&text));
        let at = first_non_ws(&text, row);
        let p = self.pane_mut(pane).expect("pane exists");
        p.selection = Selection::single(Range::point(at, text.len_chars()));
        p.sticky = None;
        p.scroll = p.scroll.min(last_line(&text));
    }

    /// Re-lists every clean explorer buffer.
    fn explorer_render_clean(&mut self) {
        let bufs: Vec<BufferId> = self
            .buffers_iter()
            .filter(|b| b.explorer.is_some() && !b.modified())
            .map(|b| b.id)
            .collect();
        for b in bufs {
            self.explorer_render(b);
        }
    }

    /// Whether explorer `pane` shows its filter box: while window `w`
    /// types its filter there, or while it is filtered.
    pub fn explorer_box(&self, w: WindowId, pane: PaneId) -> bool {
        let Some(ex) = self
            .pane(pane)
            .and_then(|p| self.buffer(p.buffer))
            .and_then(|b| b.explorer.as_ref())
        else {
            return false;
        };
        let typing = self.window(w).is_some_and(|win| {
            win.focus == pane
                && win
                    .prompt
                    .as_ref()
                    .is_some_and(|p| p.kind == crate::core::prompt::PromptKind::Filter)
        });
        typing || ex.walk.as_ref().is_some_and(|l| !l.query().is_empty())
    }

    /// Queues a `git status` for explorer `buf`'s root (replacing a
    /// pending one).
    pub(crate) fn explorer_refresh_git(&mut self, buf: BufferId) {
        let Some(root) = self
            .buffer(buf)
            .and_then(|b| b.explorer.as_ref())
            .map(|e| e.root.clone())
        else {
            return;
        };
        self.queue_git(GitTarget::Explorer(buf), root, crate::git::GitQuery::Status);
    }

    /// Queues a git query for `target` (replacing a pending one).
    pub(crate) fn queue_git(
        &mut self,
        target: GitTarget,
        dir: PathBuf,
        query: crate::git::GitQuery,
    ) {
        self.git_jobs.retain(|_, t| *t != target);
        let id = self.alloc();
        self.git_jobs.insert(id, target);
        self.git_spawns.push(crate::git::GitJob { id, dir, query });
    }

    /// Git queries for the server to run.
    pub fn take_git_spawns(&mut self) -> Vec<crate::git::GitJob> {
        let jobs = std::mem::take(&mut self.git_spawns);
        jobs.into_iter()
            .filter(|j| self.git_jobs.contains_key(&j.id))
            .collect()
    }

    /// A git query ended; a failure keeps the old result.
    pub fn git_done(&mut self, id: u64, reply: crate::git::GitReply) {
        use crate::git::GitReply;
        match (self.git_jobs.remove(&id), reply) {
            (Some(GitTarget::Explorer(buf)), GitReply::Status(Ok(map))) => {
                if let Some(ex) = self.buffer_mut(buf).and_then(|b| b.explorer.as_mut()) {
                    ex.git = map;
                }
            }
            (Some(GitTarget::Space(sp)), GitReply::Repo(Ok(info))) => {
                if let Some(space) = self.spaces.get_mut(&sp) {
                    space.git = info;
                }
            }
            _ => {}
        }
    }

    /// Refreshes the git status of every explorer and space whose root
    /// holds `path`.
    pub(crate) fn path_changed(&mut self, path: &Path) {
        let spaces: Vec<SpaceId> = self
            .spaces
            .values()
            .filter(|s| path.starts_with(&s.root))
            .map(|s| s.id)
            .collect();
        for sp in spaces {
            self.space_refresh_git(sp);
        }
        let bufs: Vec<BufferId> = self
            .buffers_iter()
            .filter(|b| {
                b.explorer
                    .as_ref()
                    .is_some_and(|e| path.starts_with(&e.root))
            })
            .map(|b| b.id)
            .collect();
        for b in bufs {
            self.explorer_refresh_git(b);
        }
    }

    /// The focused buffer, if it is an explorer.
    fn focused_explorer(&self, w: WindowId) -> Option<BufferId> {
        let b = self.focused_buffer(w);
        self.buffer(b)?.explorer.as_ref()?;
        Some(b)
    }

    /// Unfolds or folds the directory on `row` of the focused explorer.
    /// A clean buffer re-lists; a dirty one changes its text as an edit.
    pub(crate) fn explorer_toggle(&mut self, w: WindowId, row: usize) -> Result<(), String> {
        let Some(buf) = self.focused_explorer(w) else {
            return Ok(());
        };
        let b = self.buffer(buf).expect("explorer exists");
        let ex = b.explorer.as_ref().expect("explorer");
        let line = line_without_eol(&b.text, row);
        let pl = parse_line(&line);
        if row == 0 || !pl.dir {
            return Ok(());
        }
        let Some(id) = pl.id else {
            return Err(format!("explorer: {} isn't created yet; :w first", pl.name));
        };
        let Some(path) = ex.entries.get(&id).map(|e| e.path.clone()) else {
            return Ok(());
        };
        if !b.modified() {
            let filtered = ex.walk.as_ref().is_some_and(|l| !l.query().is_empty());
            if filtered {
                // Back to the tree, with this directory unfolded.
                self.explorer_drop_walk(buf);
            }
            let ex = self
                .buffer_mut(buf)
                .and_then(|b| b.explorer.as_mut())
                .expect("explorer");
            if filtered {
                let root = ex.root.clone();
                for a in path.ancestors().take_while(|a| *a != root) {
                    ex.open.insert(a.to_path_buf());
                }
            } else if !ex.open.remove(&path) {
                ex.open.insert(path);
            }
            self.explorer_render(buf);
            if filtered && let Some(r) = row_of_id(&self.buffer(buf).expect("explorer").text, id) {
                let pane = self.focused_pane_id(w);
                self.explorer_place(pane, r);
            }
            return Ok(());
        }
        let text = b.text.clone();
        let start = text.line_to_char(row);
        let end = start + line.chars().count();
        let depth = indent(&line) / 2;
        let change = if pl.open {
            let ops = diff(&text, ex).map_err(|e| format!("explorer: {e}"))?;
            if ops.iter().any(|op| op_touches(op, &path)) {
                return Err(format!("explorer: {} has unsaved changes", pl.name));
            }
            let mut last = row;
            for r in row + 1..text.len_lines() {
                let l = line_without_eol(&text, r);
                if !l.trim().is_empty() && indent(&l) <= indent(&line) {
                    break;
                }
                last = r;
            }
            let to = text.line_to_char(last) + line_without_eol(&text, last).chars().count();
            (end - 1, to, None)
        } else {
            let ignored = ex.entries.get(&id).is_some_and(|e| e.ignored);
            let children = Self::explorer_nodes(ex.opts.clone(), &path, &ex.open, ignored)
                .map_err(|e| format!("explorer: {e}"))?;
            let mut ex = self
                .buffer_mut(buf)
                .and_then(|b| b.explorer.take())
                .expect("explorer");
            let mut lines = String::from("+");
            ex.render_nodes(&children, depth + 1, &mut || self.alloc(), &mut lines);
            self.buffer_mut(buf).expect("buffer exists").explorer = Some(ex);
            (end, end, Some(lines))
        };
        let ex = self
            .buffer_mut(buf)
            .and_then(|b| b.explorer.as_mut())
            .expect("explorer");
        if pl.open {
            ex.open.remove(&path);
        } else {
            ex.open.insert(path);
        }
        let cs = ChangeSet::from_changes(text.len_chars(), [change]);
        let pane = self.focused_pane_id(w);
        let sel = self.pane(pane).expect("pane exists").selection.clone();
        let after = cs.map_selection(&sel);
        self.edit(w, cs, after, None);
        Ok(())
    }

    /// `z*` folds in the focused explorer: directories are the folds.
    /// `za`/`zc`/`zo` go through [`Self::explorer_toggle`] (so a dirty
    /// buffer folds as an edit); the others re-list and need a clean one.
    pub(crate) fn explorer_fold(&mut self, w: WindowId, op: FoldOp) -> Result<(), String> {
        let Some(buf) = self.focused_explorer(w) else {
            return Ok(());
        };
        let pane = self.focused_pane_id(w);
        let b = self.buffer(buf).expect("explorer exists");
        let text = b.text.clone();
        let cursor = self
            .pane(pane)
            .expect("pane exists")
            .selection
            .primary()
            .cursor();
        let row = text.char_to_line(cursor.min(text.len_chars()));
        let line = line_without_eol(&text, row);
        let pl = parse_line(&line);
        let (is_dir, is_open) = (row > 0 && pl.dir, pl.open);
        // The fold the cursor is in: its own directory, else the enclosing one.
        let here = if is_dir {
            row
        } else {
            enclosing_row(&text, row)
        };
        let close_here = |s: &mut Session, r: usize| -> Result<(), String> {
            if r == 0 {
                return Ok(());
            }
            s.explorer_toggle(w, r)?;
            s.explorer_place(pane, r);
            Ok(())
        };
        match op {
            FoldOp::Toggle if is_dir => return self.explorer_toggle(w, row),
            FoldOp::Open if is_dir && !is_open => return self.explorer_toggle(w, row),
            FoldOp::Toggle | FoldOp::Close if is_dir && is_open => {
                return self.explorer_toggle(w, row);
            }
            FoldOp::Toggle | FoldOp::Close => return close_here(self, enclosing_row(&text, row)),
            FoldOp::Open => return Ok(()),
            _ => {}
        }
        if b.modified() {
            return Err(DIRTY.into());
        }
        let ex = b.explorer.as_ref().expect("explorer");
        let path_of = |r: usize| {
            let id = parse_line(&line_without_eol(&text, r)).id?;
            ex.entries.get(&id).map(|e| e.path.clone())
        };
        let subtree = (here > 0).then(|| path_of(here)).flatten();
        // Directory lines with their depth, path and open state.
        let dirs: Vec<(usize, PathBuf, bool)> = (1..text.len_lines())
            .filter_map(|r| {
                let line = line_without_eol(&text, r);
                let pl = parse_line(&line);
                let path = pl.dir.then(|| path_of(r)).flatten()?;
                Some((indent(&line), path, pl.open))
            })
            .collect();
        let (opts, root) = (ex.opts.clone(), ex.root.clone());
        let mut open = ex.open.clone();
        match op {
            FoldOp::CloseSubtree => match &subtree {
                Some(d) => open.retain(|p| !p.starts_with(d)),
                None => return Ok(()),
            },
            FoldOp::OpenSubtree => match &subtree {
                Some(d) => {
                    open_dirs_under(&opts, d, &mut open, &mut MAX_OPEN_ALL.clone());
                    open.insert(d.clone());
                }
                None => return Ok(()),
            },
            FoldOp::CloseAll => open.clear(),
            FoldOp::OpenAll => open_dirs_under(&opts, &root, &mut open, &mut MAX_OPEN_ALL.clone()),
            FoldOp::More => {
                let deepest = dirs.iter().filter(|d| d.2).map(|d| d.0).max();
                for (depth, path, _) in &dirs {
                    if Some(*depth) == deepest {
                        open.remove(path);
                    }
                }
            }
            FoldOp::Less => {
                let shallowest = dirs.iter().filter(|d| !d.2).map(|d| d.0).min();
                for (depth, path, _) in &dirs {
                    if Some(*depth) == shallowest {
                        open.insert(path.clone());
                    }
                }
            }
            FoldOp::Toggle | FoldOp::Close | FoldOp::Open => unreachable!("handled above"),
        }
        if ex.walk.as_ref().is_some_and(|l| !l.query().is_empty()) {
            self.explorer_drop_walk(buf);
        }
        let ex = self
            .buffer_mut(buf)
            .and_then(|b| b.explorer.as_mut())
            .expect("explorer");
        ex.open = open;
        self.explorer_render(buf);
        Ok(())
    }

    /// The rows of `pane`'s buffer touched by any selection, ascending.
    fn selected_rows(&self, pane: PaneId) -> Vec<usize> {
        let p = self.pane(pane).expect("pane exists");
        let text = &self.buffer(p.buffer).expect("buffer exists").text;
        let len = text.len_chars();
        let mut rows: Vec<usize> = p
            .selection
            .ranges()
            .iter()
            .flat_map(|r| {
                let first = text.char_to_line(r.from().min(len));
                let last = text.char_to_line(r.to().saturating_sub(1).max(r.from()).min(len));
                first..=last
            })
            .collect();
        rows.sort_unstable();
        rows.dedup();
        rows
    }

    /// `enter`: opens the selected files (the primary one shown), else
    /// folds or unfolds the selected directories. With `multi`
    /// (`alt-enter`), the selected files open whole in a multibuffer
    /// instead, and directories are left alone.
    pub(crate) fn explorer_open(&mut self, w: WindowId, multi: bool) -> Result<(), String> {
        let Some(buf) = self.focused_explorer(w) else {
            return Ok(());
        };
        let pane = self.focused_pane_id(w);
        let rows = self.selected_rows(pane);
        let b = self.buffer(buf).expect("explorer exists");
        let ex = b.explorer.as_ref().expect("explorer");
        let primary_row = {
            let c = self.pane(pane).expect("pane").selection.primary().cursor();
            b.text.char_to_line(c.min(b.text.len_chars()))
        };
        let (mut files, mut dirs, mut new) = (Vec::new(), Vec::new(), Vec::new());
        for &row in rows.iter().filter(|r| **r > 0) {
            let line = line_without_eol(&b.text, row);
            let pl = parse_line(&line);
            match pl.id.and_then(|id| ex.entries.get(&id)) {
                Some(e) if e.dir => dirs.push(row),
                Some(e) => files.push((row, e.path.clone())),
                None if !pl.name.is_empty() => new.push(pl.name.to_string()),
                None => {}
            }
        }
        if files.is_empty() && multi {
            return Err("explorer: no files selected".into());
        }
        if files.is_empty() {
            if dirs.is_empty()
                && let Some(name) = new.first()
            {
                return Err(format!("explorer: {name} isn't created yet; :w first"));
            }
            for row in dirs.into_iter().rev() {
                self.explorer_toggle(w, row)?;
            }
            return Ok(());
        }
        let primary = files
            .iter()
            .find(|(r, _)| *r == primary_row)
            .unwrap_or(&files[0])
            .1
            .clone();
        let win = self.window(w).expect("window exists");
        let (target, float) = match win.layout.panel_of(pane) {
            Some(id) => {
                let panel = win.layout.panel(id).expect("panel exists");
                let float = matches!(panel.place, Place::Float { .. });
                let back = panel
                    .return_focus
                    .filter(|p| win.layout.panel_of(*p).is_none());
                let target = back.unwrap_or_else(|| win.layout.tiled_panes()[0]);
                (target, float.then_some(id))
            }
            None => (pane, None),
        };
        // What a preview put in the target goes back before the file
        // opens there (so jumps and unsaved checks see the real buffer).
        self.end_explorer_preview(w);
        if let Some(names) = self.unsaved_names(Closing::Replace(target)) {
            return Err(format!("unsaved changes: {names}; add ! to override"));
        }
        if let Some(id) = float {
            self.close_panel(w, id);
        }
        self.window_mut(w).expect("window exists").focus = target;
        if multi {
            let locs: Vec<Location> = files
                .into_iter()
                .map(|(_, path)| Location {
                    target: Target::Path(path),
                    rows: None,
                })
                .collect();
            self.open_multi(w, None, &locs, 0)?;
            return Ok(());
        }
        let space = self.window(w).expect("window exists").space;
        for (_, path) in &files {
            if *path != primary {
                self.load_buffer(path, Some(space))
                    .map_err(|e| format!("{}: {e}", path.display()))?;
            }
        }
        self.push_jump(w);
        self.open_file(w, &primary)
            .map_err(|e| format!("{}: {e}", primary.display()))?;
        if files.len() > 1 {
            self.set_message(w, format!("opened {} files", files.len()), false);
        }
        Ok(())
    }

    /// `backspace`: the root moves up a directory, the old root unfolded
    /// under it with the cursor on it.
    pub(crate) fn explorer_parent(&mut self, w: WindowId) -> Result<(), String> {
        let Some(buf) = self.focused_explorer(w) else {
            return Ok(());
        };
        let b = self.buffer(buf).expect("explorer exists");
        if b.modified() {
            return Err(DIRTY.into());
        }
        let ex = b.explorer.as_ref().expect("explorer");
        let old = ex.root.clone();
        let Some(parent) = old.parent().map(Path::to_path_buf) else {
            return Ok(());
        };
        self.explorer_drop_walk(buf);
        let mut ex = self
            .buffer_mut(buf)
            .and_then(|b| b.explorer.take())
            .expect("explorer");
        ex.root_id = ex.id_for(&parent, true, &mut || self.alloc());
        ex.root = parent;
        ex.open.insert(old.clone());
        let old_id = ex.by_path.get(&old).copied();
        self.buffer_mut(buf).expect("buffer exists").explorer = Some(ex);
        self.explorer_render(buf);
        self.explorer_refresh_git(buf);
        let text = self.buffer(buf).expect("buffer exists").text.clone();
        if let Some(row) = old_id.and_then(|id| row_of_id(&text, id)) {
            let pane = self.focused_pane_id(w);
            self.explorer_place(pane, row);
        }
        Ok(())
    }

    /// Puts `pane`'s cursor on `path` in its explorer. A clean explorer
    /// unfolds the directories leading there first.
    pub(crate) fn explorer_reveal(&mut self, pane: PaneId, path: &Path) {
        let Some(buf) = self.pane(pane).map(|p| p.buffer) else {
            return;
        };
        let Some(b) = self.buffer(buf) else { return };
        let Some(ex) = b.explorer.as_ref() else {
            return;
        };
        let root = ex.root.clone();
        let path = crate::paths::normalize_path(&root, path);
        if !path.starts_with(&root) || path == root {
            return;
        }
        if !b.modified() {
            if ex.walk.is_some() {
                self.explorer_drop_walk(buf);
            }
            let ex = self
                .buffer_mut(buf)
                .and_then(|b| b.explorer.as_mut())
                .expect("explorer");
            for a in path.ancestors().skip(1).take_while(|a| *a != root) {
                ex.open.insert(a.to_path_buf());
            }
            self.explorer_render(buf);
            if path.exists() {
                let is_listed = |this: &Self| {
                    let b = this.buffer(buf).expect("explorer exists");
                    let ex = b.explorer.as_ref().expect("explorer");
                    ex.by_path
                        .get(&path)
                        .and_then(|id| row_of_id(&b.text, *id))
                        .is_some()
                };
                if !is_listed(self) {
                    let dot = path.strip_prefix(&root).ok().is_some_and(|rel| {
                        rel.components()
                            .any(|c| c.as_os_str().to_string_lossy().starts_with('.'))
                    });
                    if dot
                        && let Some(ex) = self.buffer_mut(buf).and_then(|b| b.explorer.as_mut())
                        && !ex.opts.hidden
                    {
                        ex.opts.hidden = true;
                        self.explorer_render(buf);
                    }
                    if !is_listed(self)
                        && let Some(ex) = self.buffer_mut(buf).and_then(|b| b.explorer.as_mut())
                        && !ex.opts.ignored
                    {
                        ex.opts.ignored = true;
                        self.explorer_render(buf);
                    }
                }
            }
        }
        let b = self.buffer(buf).expect("explorer exists");
        let ex = b.explorer.as_ref().expect("explorer");
        if let Some(row) = ex.by_path.get(&path).and_then(|id| row_of_id(&b.text, *id)) {
            self.explorer_place(pane, row);
        }
    }

    /// Sets the options of new explorers and of every explorer; clean
    /// explorers re-list.
    pub(crate) fn explorer_set_opts(&mut self, opts: ExplorerOpts) {
        self.explorer_opts = opts.clone();
        let bufs: Vec<BufferId> = self
            .buffers_iter()
            .filter(|b| b.explorer.is_some())
            .map(|b| b.id)
            .collect();
        for b in bufs {
            self.explorer_set_buffer_opts(b, opts.clone());
        }
    }

    /// Sets one explorer's options. A clean one re-lists (its filter
    /// walks again when what it lists changed).
    fn explorer_set_buffer_opts(&mut self, buf: BufferId, opts: ExplorerOpts) {
        let Some(b) = self.buffer_mut(buf) else {
            return;
        };
        let clean = !b.modified();
        let Some(ex) = b.explorer.as_mut() else {
            return;
        };
        let relist = ex.opts.hidden != opts.hidden
            || ex.opts.ignored != opts.ignored
            || ex.opts.exclude != opts.exclude;
        ex.opts = opts;
        let query = ex.walk.as_ref().map(|l| l.query().to_string());
        if !clean {
            return;
        }
        if relist && query.is_some() {
            self.explorer_drop_walk(buf);
            let q = query.unwrap_or_default();
            if !q.is_empty() {
                let _ = self.explorer_set_query(buf, &q);
                return;
            }
        }
        self.explorer_render(buf);
    }

    /// `alt-h` / `alt-i`: flips showing dotfiles or ignored entries in the
    /// focused explorer.
    pub(crate) fn explorer_toggle_opt(&mut self, w: WindowId, hidden: bool) -> Result<(), String> {
        self.explorer_relist_with(w, |o| match hidden {
            true => o.hidden = !o.hidden,
            false => o.ignored = !o.ignored,
        })
    }

    /// `alt-z`: flips putting single-directory chains on one line in the
    /// focused explorer.
    pub(crate) fn explorer_toggle_collapse(&mut self, w: WindowId) -> Result<(), String> {
        self.explorer_relist_with(w, |o| o.collapse = !o.collapse)
    }

    /// Changes the focused explorer's options with `change` and re-lists
    /// it (clean only: the listing replaces the text).
    fn explorer_relist_with(
        &mut self,
        w: WindowId,
        change: impl FnOnce(&mut ExplorerOpts),
    ) -> Result<(), String> {
        let Some(buf) = self.focused_explorer(w) else {
            return Ok(());
        };
        let b = self.buffer(buf).expect("explorer exists");
        if b.modified() {
            return Err(DIRTY.into());
        }
        let mut opts = b.explorer.as_ref().expect("explorer").opts.clone();
        change(&mut opts);
        self.explorer_set_buffer_opts(buf, opts);
        Ok(())
    }

    /// `alt-p`: turns the focused explorer's preview off, or back on where
    /// new explorers preview (the main pane if that is off too).
    pub(crate) fn explorer_toggle_preview(&mut self, w: WindowId) {
        use crate::core::explorer::Preview;
        let Some(buf) = self.focused_explorer(w) else {
            return;
        };
        let on = match self.explorer_opts.preview {
            Preview::Off => Preview::Main,
            p => p,
        };
        let ex = self
            .buffer_mut(buf)
            .and_then(|b| b.explorer.as_mut())
            .expect("explorer");
        ex.opts.preview = match ex.opts.preview {
            Preview::Off => on,
            _ => Preview::Off,
        };
    }

    /// `alt-r`: the focused explorer's filter switches between fuzzy and
    /// regex matching.
    pub(crate) fn explorer_toggle_regex(&mut self, w: WindowId) {
        let Some(buf) = self.focused_explorer(w) else {
            return;
        };
        let b = self.buffer_mut(buf).expect("explorer exists");
        let clean = !b.modified();
        let ex = b.explorer.as_mut().expect("explorer");
        ex.regex = !ex.regex;
        let on = ex.regex;
        if let Some(walk) = ex.walk.as_mut() {
            walk.set_regex(on);
            if clean {
                self.explorer_render(buf);
            }
        }
    }

    /// Moves the focused explorer pane's cursors (ranges of at most one
    /// char) onto names: one past a line's visible end goes to its last
    /// visible char (in Insert mode to its end), one in the indentation
    /// (drawn as the tree) to the name's first char.
    pub(crate) fn clamp_explorer_cursors(&mut self, w: WindowId) {
        let Some(win) = self.window(w) else { return };
        let mode = win.mode;
        let Some(buf) = self.focused_explorer(w) else {
            return;
        };
        let pane = win.focus;
        let text = self.buffer(buf).expect("explorer exists").text.clone();
        let sel = self.pane(pane).expect("pane exists").selection.clone();
        let len = text.len_chars();
        let mut changed = false;
        let ranges: Vec<Range> = sel
            .ranges()
            .iter()
            .map(|&r| {
                if r.len() > 1 {
                    return r;
                }
                let pos = if mode == Mode::Insert {
                    r.head
                } else {
                    r.cursor()
                };
                let row = text.char_to_line(pos.min(len));
                let line = line_without_eol(&text, row);
                let (start, visible) = (text.line_to_char(row), visible_len(&line));
                let suffix = visible < line.chars().count();
                let end = start + visible;
                // A blank line's spaces are all it has.
                let name = (start + indent(&line)).min(end);
                let fixed = match mode {
                    Mode::Insert if suffix && r.head > end => Range::new(end, end),
                    Mode::Insert if r.head < name && name < end => Range::new(name, name),
                    Mode::Normal | Mode::Extend if suffix && pos >= end && end > start => {
                        Range::point(end - 1, len)
                    }
                    Mode::Normal | Mode::Extend if pos < name && name < end => {
                        Range::point(name, len)
                    }
                    _ => r,
                };
                changed |= fixed != r;
                fixed
            })
            .collect();
        if changed {
            let p = self.pane_mut(pane).expect("pane exists");
            p.selection = Selection::new(ranges, sel.primary_index());
        }
    }

    /// For insert `enter` in an explorer: a cursor at a name's visible
    /// end moves past the hidden suffix, so the suffix stays on its line.
    pub(crate) fn explorer_newline_sel(&self, buf: BufferId, sel: &Selection) -> Selection {
        let Some(b) = self.buffer(buf).filter(|b| b.explorer.is_some()) else {
            return sel.clone();
        };
        let text = &b.text;
        let ranges = sel
            .ranges()
            .iter()
            .map(|&r| {
                let row = text.char_to_line(r.head.min(text.len_chars()));
                let line = line_without_eol(text, row);
                let start = text.line_to_char(row);
                let (visible, all) = (visible_len(&line), line.chars().count());
                if r.is_empty() && visible < all && r.head == start + visible {
                    Range::new(start + all, start + all)
                } else {
                    r
                }
            })
            .collect();
        Selection::new(ranges, sel.primary_index())
    }

    /// For `o` in an explorer: whether each range's line is an open
    /// directory, whose new line below becomes a child.
    pub(crate) fn explorer_open_dirs(&self, buf: BufferId, sel: &Selection) -> Vec<bool> {
        let Some(b) = self.buffer(buf).filter(|b| b.explorer.is_some()) else {
            return vec![false; sel.ranges().len()];
        };
        sel.ranges()
            .iter()
            .map(|r| {
                // The selection's last line: where `o` opens.
                let last = if r.is_empty() { r.to() } else { r.to() - 1 };
                let row = b.text.char_to_line(last.min(b.text.len_chars()));
                let line = line_without_eol(&b.text, row);
                let pl = parse_line(&line);
                pl.dir && pl.open
            })
            .collect()
    }
}

/// `paths` (files under `root`) as a tree of open directories.
fn filtered_tree(root: &Path, paths: impl Iterator<Item = PathBuf>) -> Vec<Node> {
    #[derive(Default)]
    struct Dir {
        dirs: std::collections::BTreeMap<PathBuf, Dir>,
        files: Vec<PathBuf>,
    }
    fn nodes(d: Dir) -> Vec<Node> {
        let mut out: Vec<Node> = d
            .dirs
            .into_iter()
            .map(|(path, sub)| Node {
                link: std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_symlink()),
                path,
                dir: true,
                children: Some(nodes(sub)),
                ..Node::default()
            })
            .collect();
        out.extend(d.files.into_iter().map(|path| {
            let l = crate::finder::list_entry(&path);
            Node {
                path,
                link: l.link,
                exec: l.exec,
                ..Node::default()
            }
        }));
        out
    }
    let mut top = Dir::default();
    for path in paths {
        let Ok(rel) = path.strip_prefix(root) else {
            continue;
        };
        let parts: Vec<_> = rel.components().collect();
        let Some((_, parents)) = parts.split_last() else {
            continue;
        };
        let mut at = &mut top;
        let mut dir = root.to_path_buf();
        for c in parents {
            dir.push(c);
            at = at.dirs.entry(dir.clone()).or_default();
        }
        at.files.push(path);
    }
    nodes(top)
}

/// File operations waiting for `y` (`Window.confirm`).
#[derive(Clone, Debug)]
pub struct Confirm {
    pub buf: BufferId,
    pub ops: Vec<crate::fsops::Op>,
    /// One row per operation, as the box shows them.
    pub lines: Vec<String>,
    /// `:wq`: close the pane (with this force) after applying.
    pub close: Option<bool>,
}

/// `n change` / `n changes`.
pub fn changes(n: usize) -> String {
    format!("{n} change{}", if n == 1 { "" } else { "s" })
}

/// The confirmation rows of `ops`: paths relative to `root`,
/// directories ending in `/`.
fn confirm_lines(root: &Path, ops: &[crate::fsops::Op]) -> Vec<String> {
    use crate::fsops::Op;
    let rel = |p: &Path, dir: bool| {
        let r = p.strip_prefix(root).unwrap_or(p).display().to_string();
        if dir { format!("{r}/") } else { r }
    };
    let is_dir = |p: &Path| std::fs::metadata(p).is_ok_and(|m| m.is_dir());
    ops.iter()
        .map(|op| match op {
            Op::Create { path, dir } => format!("CREATE  {}", rel(path, *dir)),
            Op::Delete(p) => format!("DELETE  {}", rel(p, is_dir(p))),
            Op::Move(a, b) => format!("MOVE    {} → {}", rel(a, is_dir(a)), rel(b, is_dir(a))),
            Op::Copy(a, b) => format!("COPY    {} → {}", rel(a, is_dir(a)), rel(b, is_dir(a))),
        })
        .collect()
}

impl Session {
    /// `:w` in an explorer: the file operations its edits mean, held for
    /// confirmation. Returns whether something waits (no `:wq` close yet).
    pub(crate) fn explorer_write(
        &mut self,
        w: WindowId,
        buf: BufferId,
        close: Option<bool>,
    ) -> Result<bool, String> {
        let b = self.buffer(buf).expect("explorer exists");
        let ex = b.explorer.as_ref().expect("explorer");
        let ops = diff(&b.text, ex).map_err(|e| format!("explorer: {e}"))?;
        if ops.is_empty() {
            self.explorer_render(buf);
            self.set_message(w, "explorer: no changes", false);
            return Ok(false);
        }
        let lines = confirm_lines(&ex.root, &ops);
        let win = self.window_mut(w).expect("window exists");
        win.confirm = Some(crate::core::session::Confirm::Explorer(Confirm {
            buf,
            ops,
            lines,
            close,
        }));
        Ok(true)
    }

    /// `y` on a confirmation: applies the operations, points open buffers
    /// at moved files, and re-lists from disk.
    pub(crate) fn explorer_apply(&mut self, w: WindowId, c: Confirm) {
        use crate::fsops::Op;
        let Some(root) = self
            .buffer(c.buf)
            .and_then(|b| b.explorer.as_ref())
            .map(|e| e.root.clone())
        else {
            return;
        };
        let result = crate::fsops::apply(&root, &c.ops);
        let exists = |p: &Path| std::fs::symlink_metadata(p).is_ok();
        let moved: Vec<(PathBuf, PathBuf)> = c
            .ops
            .iter()
            .filter_map(|op| match op {
                Op::Move(a, b) if !exists(a) && exists(b) => Some((a.clone(), b.clone())),
                _ => None,
            })
            .collect();
        let follow = |p: &Path| {
            moved.iter().find_map(|(a, b)| {
                p.strip_prefix(a).ok().map(|rest| {
                    if rest.as_os_str().is_empty() {
                        b.clone()
                    } else {
                        b.join(rest)
                    }
                })
            })
        };
        let bufs: Vec<(BufferId, PathBuf)> = self
            .buffers_iter()
            .filter_map(|b| Some((b.id, follow(b.path.as_deref()?)?)))
            .collect();
        for (b, path) in bufs {
            self.buffer_mut(b).expect("buffer exists").path = Some(path);
        }
        if let Some(ex) = self.buffer_mut(c.buf).and_then(|b| b.explorer.as_mut()) {
            ex.open = ex
                .open
                .iter()
                .map(|p| follow(p).unwrap_or_else(|| p.clone()))
                .collect();
        }
        self.lsp_files_renamed(w, &moved);
        self.explorer_drop_walk(c.buf);
        self.explorer_render(c.buf);
        self.explorer_render_clean();
        self.path_changed(&root);
        match result {
            Ok(()) => {
                let n = c.ops.len();
                self.set_message(w, format!("explorer: applied {}", changes(n)), false);
                if let Some(force) = c.close
                    && let Err(e) = self.apply(w, crate::core::action::Action::ClosePane { force })
                {
                    self.set_message(w, e.to_string(), true);
                }
            }
            Err(e) => self.set_message(w, format!("explorer: {e}"), true),
        }
    }

    /// A file was written to `path` for the first time: clean explorers
    /// showing its directory re-list.
    pub(crate) fn explorer_file_created(&mut self, path: &Path) {
        let Some(dir) = path.parent() else { return };
        let bufs: Vec<BufferId> = self
            .buffers_iter()
            .filter(|b| !b.modified())
            .filter(|b| {
                b.explorer
                    .as_ref()
                    .is_some_and(|e| e.root == dir || e.open.contains(dir))
            })
            .map(|b| b.id)
            .collect();
        for b in bufs {
            self.explorer_render(b);
        }
    }
}

/// Whether `op` touches `dir` or anything inside it.
fn op_touches(op: &crate::fsops::Op, dir: &Path) -> bool {
    use crate::fsops::Op;
    match op {
        Op::Create { path, .. } | Op::Delete(path) => path.starts_with(dir),
        Op::Move(a, b) | Op::Copy(a, b) => a.starts_with(dir) || b.starts_with(dir),
    }
}

#[cfg(test)]
mod tests {
    use crate::core::action::Action::*;
    use crate::core::action::tests::{Fx, fx};
    use crate::core::explorer::parse_line;
    use crate::core::ids::{BufferId, PaneId};
    use crate::core::keyparse::parse_keys;
    use crate::core::layout::{Dim, Edge, PanelSpec, Place, Tree};
    use crate::core::mode::Mode;
    use crate::core::selection::{Range, Selection};
    use std::path::PathBuf;

    fn root(f: &Fx) -> PathBuf {
        f._tmp.path().join("proj")
    }

    /// A project: `docs/a.md`, `src/{main,lib}.rs`, `README.md`,
    /// `.hidden`, and the explorer on it in the focused pane.
    fn setup() -> (Fx, BufferId) {
        let f = fx(80, 24);
        let r = root(&f);
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::create_dir_all(r.join("docs")).unwrap();
        std::fs::write(r.join("src/main.rs"), "fn main() {}\n").unwrap();
        std::fs::write(r.join("src/lib.rs"), "").unwrap();
        std::fs::write(r.join("docs/a.md"), "").unwrap();
        std::fs::write(r.join("README.md"), "hi\n").unwrap();
        std::fs::write(r.join(".hidden"), "").unwrap();
        let mut f = f;
        f.do_(OpenFile {
            path: r,
            force: false,
        });
        let b = f.buffer_of(f.focus());
        (f, b)
    }

    fn keys(f: &mut Fx, s: &str) {
        for k in parse_keys(s).unwrap() {
            f.s.handle_key(f.w, k);
        }
    }

    fn typ(f: &mut Fx, s: &str) {
        for c in s.chars() {
            f.s.handle_key(f.w, crate::core::key::Key::char(c));
        }
    }

    /// The text as the user sees it: suffixes cut, root line dropped.
    fn shown(f: &Fx, b: BufferId) -> String {
        let text = f.s.buffer(b).unwrap().text.to_string();
        let lines: Vec<String> = text
            .lines()
            .skip(1)
            .map(|l| l.chars().take(parse_line(l).visible).collect())
            .collect();
        lines.join("\n")
    }

    fn row_of(f: &Fx, b: BufferId, name: &str) -> usize {
        let text = f.s.buffer(b).unwrap().text.to_string();
        text.lines()
            .position(|l| parse_line(l).name == name)
            .unwrap_or_else(|| panic!("no {name} in {text}"))
    }

    /// Puts the focused pane's cursor on `name`'s first char.
    fn goto(f: &mut Fx, b: BufferId, name: &str) {
        let row = row_of(f, b, name);
        let t = f.s.buffer(b).unwrap().text.clone();
        let line = t.line(row).to_string();
        let at = t.line_to_char(row) + line.len() - line.trim_start().len();
        f.set_sel(Range::point(at, t.len_chars()));
    }

    /// Updates the previews as if the cursor had rested.
    fn settle(f: &mut Fx) {
        f.s.window_mut(f.w).unwrap().preview_wanted = None;
        f.s.update_explorer_previews();
    }

    fn modified(f: &Fx, b: BufferId) -> bool {
        f.s.buffer(b).unwrap().modified()
    }

    fn cursor_col(f: &Fx) -> (usize, usize) {
        let b = f.buffer_of(f.focus());
        let t = &f.s.buffer(b).unwrap().text;
        let c = f.sel().primary().cursor();
        let row = t.char_to_line(c);
        (row, c - t.line_to_char(row))
    }

    #[test]
    fn open_folds_and_unfolds() {
        let (mut f, b) = setup();
        assert_eq!(shown(&f, b), "  docs/\n  src/\n  README.md");
        assert!(!modified(&f, b));
        goto(&mut f, b, "src");
        keys(&mut f, "enter");
        assert_eq!(
            shown(&f, b),
            "  docs/\n  src/\n    lib.rs\n    main.rs\n  README.md"
        );
        assert!(!modified(&f, b));
        assert_eq!(cursor_col(&f).0, row_of(&f, b, "src"));
        keys(&mut f, "enter");
        assert_eq!(shown(&f, b), "  docs/\n  src/\n  README.md");
    }

    #[test]
    fn z_keys_fold_directories() {
        let (mut f, b) = setup();
        std::fs::create_dir_all(root(&f).join("src/deep")).unwrap();
        std::fs::write(root(&f).join("src/deep/x.rs"), "").unwrap();
        goto(&mut f, b, "src");
        keys(&mut f, "z O");
        let all = "  docs/\n  src/\n    deep/\n      x.rs\n    lib.rs\n    main.rs\n  README.md";
        assert_eq!(shown(&f, b), all);
        goto(&mut f, b, "x.rs");
        keys(&mut f, "z c");
        assert_eq!(
            shown(&f, b),
            "  docs/\n  src/\n    deep/\n    lib.rs\n    main.rs\n  README.md"
        );
        assert_eq!(cursor_col(&f).0, row_of(&f, b, "deep"));
        goto(&mut f, b, "lib.rs");
        keys(&mut f, "z C");
        assert_eq!(shown(&f, b), "  docs/\n  src/\n  README.md");
        assert_eq!(cursor_col(&f).0, row_of(&f, b, "src"), "zC from inside src");
        keys(&mut f, "z o");
        assert_eq!(
            shown(&f, b),
            "  docs/\n  src/\n    deep/\n    lib.rs\n    main.rs\n  README.md"
        );
        keys(&mut f, "z R");
        assert!(shown(&f, b).contains("    a.md") && shown(&f, b).contains("      x.rs"));
        keys(&mut f, "z m");
        assert!(shown(&f, b).contains("    a.md") && !shown(&f, b).contains("x.rs"));
        keys(&mut f, "z m");
        assert_eq!(shown(&f, b), "  docs/\n  src/\n  README.md");
        keys(&mut f, "z r z r");
        assert!(shown(&f, b).contains("      x.rs"));
        keys(&mut f, "z M");
        assert_eq!(shown(&f, b), "  docs/\n  src/\n  README.md");
        assert!(!modified(&f, b));
    }

    #[test]
    fn exclude_globs_are_never_listed() {
        let (mut f, b) = setup();
        let r = root(&f);
        std::fs::create_dir_all(r.join(".jj")).unwrap();
        std::fs::write(r.join(".jj/HEAD"), "x").unwrap();
        std::fs::write(r.join("skip.me"), "").unwrap();
        // Dotfiles shown, the default excludes still hidden.
        let mut o = f.s.explorer_opts.clone();
        o.hidden = true;
        f.s.explorer_set_opts(o);
        let text = shown(&f, b);
        assert!(text.contains(".hidden"), "{text}");
        assert!(!text.contains(".jj"), "{text}");
        assert!(text.contains("skip.me"), "{text}");
        // A user glob relists without the match.
        let mut o = f.s.explorer_opts.clone();
        o.exclude.push("*.me".into());
        f.s.explorer_set_opts(o);
        let text = shown(&f, b);
        assert!(
            !text.contains("skip.me") && text.contains("README.md"),
            "{text}"
        );
    }

    /// The explorer in a 30-cell left dock, the file pane as origin.
    fn docked(f: &mut Fx, b: BufferId) -> (PaneId, PaneId) {
        let origin = f.focus();
        let p = f.s.new_pane(b);
        let scratch = f.s.create_scratch(None, false);
        f.s.show_buffer(f.w, scratch);
        let spec = PanelSpec {
            place: Place::Dock {
                edge: Edge::Left,
                size: Dim::Cells(30),
            },
            border: false,
            title: None,
            input: None,
            tree: Tree::Pane(p),
        };
        f.s.open_panel(f.w, spec, p);
        (origin, p)
    }

    #[test]
    fn main_preview_shows_the_file_and_restores_the_pane() {
        let (mut f, b) = setup();
        let (origin, p) = docked(&mut f, b);
        // The main pane holds an unsaved scratch.
        let scratch = f.buffer_of(origin);
        f.s.buffer_mut(scratch).unwrap().set_text_untracked("notes");
        f.s.pane_mut(origin).unwrap().scroll = 0;
        goto(&mut f, b, "README.md");
        settle(&mut f);
        let shown = f.buffer_of(origin);
        assert_ne!(shown, scratch);
        let sb = f.s.buffer(shown).unwrap();
        assert_eq!(sb.text.to_string(), "hi\n");
        assert!(sb.transient);
        assert_eq!(f.focus(), p, "focus stays in the explorer");
        // A directory ends it; the scratch comes back intact.
        goto(&mut f, b, "src");
        settle(&mut f);
        assert_eq!(f.buffer_of(origin), scratch);
        assert_eq!(f.s.buffer(scratch).unwrap().text.to_string(), "notes");
        assert!(
            f.s.buffer(shown).is_none(),
            "the transient preview is dropped"
        );
        // Leaving the explorer ends it too.
        goto(&mut f, b, "README.md");
        settle(&mut f);
        assert_ne!(f.buffer_of(origin), scratch);
        f.s.window_mut(f.w).unwrap().focus = origin;
        settle(&mut f);
        assert_eq!(f.buffer_of(origin), scratch);
        // `enter` on the previewed file keeps it open.
        f.s.window_mut(f.w).unwrap().focus = p;
        goto(&mut f, b, "README.md");
        settle(&mut f);
        keys(&mut f, "enter");
        settle(&mut f);
        assert_eq!(f.focus(), origin);
        let opened = f.s.buffer(f.buffer_of(origin)).unwrap();
        assert!(opened.path.as_ref().unwrap().ends_with("README.md"));
        assert!(!opened.transient);
        assert!(f.win().explorer_preview.is_none());
    }

    #[test]
    fn float_preview_opens_beside_and_closes_on_leave() {
        let (mut f, b) = setup();
        let mut o = f.s.explorer_opts.clone();
        o.preview = crate::core::explorer::Preview::Float;
        f.s.explorer_set_opts(o);
        let (origin, p) = docked(&mut f, b);
        goto(&mut f, b, "README.md");
        settle(&mut f);
        let Some(super::ExplorerPreview::Float { panel, pane, .. }) =
            f.win().explorer_preview.clone()
        else {
            panic!("no float preview");
        };
        assert_eq!(f.focus(), p);
        let fr = f.win().layout.frames(f.s.window_area(f.w));
        let outer = fr.iter().find(|x| x.panel == panel).unwrap().outer;
        assert_eq!(outer.x, 31, "right of the 30-cell dock and its separator");
        let pb = f.buffer_of(pane);
        assert_eq!(f.s.buffer(pb).unwrap().text.to_string(), "hi\n");
        assert_eq!(f.s.pane(pane).unwrap().title.as_deref(), Some("README.md"));
        // Another file reuses the float.
        goto(&mut f, b, "README.md");
        settle(&mut f);
        assert!(f.win().layout.panel(panel).is_some());
        f.s.window_mut(f.w).unwrap().focus = origin;
        settle(&mut f);
        assert!(f.win().layout.panel(panel).is_none());
        assert_eq!(f.focus(), origin);
        // Off: nothing.
        let mut o = f.s.explorer_opts.clone();
        o.preview = crate::core::explorer::Preview::Off;
        f.s.explorer_set_opts(o);
        f.s.window_mut(f.w).unwrap().focus = p;
        settle(&mut f);
        assert!(f.win().explorer_preview.is_none());
    }

    #[test]
    fn alt_enter_opens_the_selected_files_in_a_multibuffer() {
        let (mut f, b) = setup();
        goto(&mut f, b, "src");
        keys(&mut f, "enter");
        let (origin, p) = docked(&mut f, b);
        let t = f.s.buffer(b).unwrap().text.clone();
        let readme = row_of(&f, b, "README.md");
        let main = row_of(&f, b, "main.rs");
        let src = row_of(&f, b, "src");
        let at = |r: usize| t.line_to_char(r) + 2;
        // A directory is left alone; only files go in.
        f.s.pane_mut(p).unwrap().selection = Selection::new(
            vec![
                Range::point(at(src), t.len_chars()),
                Range::point(at(main) + 2, t.len_chars()),
                Range::point(at(readme), t.len_chars()),
            ],
            0,
        );
        keys(&mut f, "alt-enter");
        assert_eq!(f.message().map(|m| m.text), None);
        assert_eq!(f.focus(), origin);
        let m = f.buffer_of(origin);
        assert!(f.s.buffer(m).unwrap().multi.is_some());
        assert_eq!(f.text(), "src/main.rs\nfn main() {}\nREADME.md\nhi\n");
        assert!(f.win().layout.panel_of(p).is_some(), "the dock stays");
        // Nothing but directories: refused.
        f.s.window_mut(f.w).unwrap().focus = p;
        f.s.pane_mut(p).unwrap().selection =
            Selection::new(vec![Range::point(at(src), t.len_chars())], 0);
        keys(&mut f, "alt-enter");
        assert_eq!(f.message().unwrap().text, "explorer: no files selected");
    }

    #[test]
    fn enter_opens_every_selected_file() {
        let (mut f, b) = setup();
        goto(&mut f, b, "src");
        keys(&mut f, "enter");
        let (origin, p) = docked(&mut f, b);
        let t = f.s.buffer(b).unwrap().text.clone();
        let (lib, main) = (row_of(&f, b, "lib.rs"), row_of(&f, b, "main.rs"));
        let at = |r: usize| t.line_to_char(r) + 4;
        f.s.pane_mut(p).unwrap().selection = Selection::new(
            vec![
                Range::point(at(lib), t.len_chars()),
                Range::point(at(main), t.len_chars()),
            ],
            1,
        );
        keys(&mut f, "enter");
        assert_eq!(f.focus(), origin);
        let shownb = f.buffer_of(origin);
        assert!(
            f.s.buffer(shownb)
                .unwrap()
                .path
                .as_ref()
                .unwrap()
                .ends_with("src/main.rs")
        );
        assert!(
            f.s.buffers_iter()
                .any(|x| x.path.as_ref().is_some_and(|p| p.ends_with("src/lib.rs")))
        );
        assert!(f.win().layout.panel_of(p).is_some(), "the dock stays");
        assert_eq!(f.message().unwrap().text, "opened 2 files");
    }

    #[test]
    fn enter_from_a_float_closes_it() {
        let (mut f, b) = setup();
        let origin = f.focus();
        let p = f.s.new_pane(b);
        let scratch = f.s.create_scratch(None, false);
        f.s.show_buffer(f.w, scratch);
        let spec = PanelSpec {
            place: Place::Float {
                width: Dim::Frac(0.5),
                height: Dim::Frac(0.5),
                row: None,
                col: None,
            },
            border: true,
            title: None,
            input: None,
            tree: Tree::Pane(p),
        };
        f.s.open_panel(f.w, spec, p);
        goto(&mut f, b, "README.md");
        keys(&mut f, "enter");
        assert!(f.win().layout.panels().is_empty());
        assert_eq!(f.focus(), origin);
        let shownb = f.buffer_of(origin);
        assert!(
            f.s.buffer(shownb)
                .unwrap()
                .path
                .as_ref()
                .unwrap()
                .ends_with("README.md")
        );
    }

    #[test]
    fn backspace_moves_the_root_up() {
        let (mut f, b) = setup();
        goto(&mut f, b, "src");
        keys(&mut f, "enter");
        goto(&mut f, b, "main.rs");
        keys(&mut f, "enter");
        // Now in main.rs; back to the explorer on src/.
        f.do_(OpenFile {
            path: root(&f).join("src"),
            force: false,
        });
        let s = f.buffer_of(f.focus());
        assert_eq!(shown(&f, s), "  lib.rs\n  main.rs");
        keys(&mut f, "backspace");
        assert_eq!(
            shown(&f, s),
            "  docs/\n  src/\n    lib.rs\n    main.rs\n  README.md"
        );
        assert_eq!(cursor_col(&f).0, row_of(&f, s, "src"));
        // Dirty: refused.
        goto(&mut f, s, "README.md");
        keys(&mut f, "x d");
        keys(&mut f, "backspace");
        assert_eq!(
            f.message().unwrap().text,
            "explorer: write or undo changes first"
        );
    }

    #[test]
    fn dirty_expand_is_undoable_and_deletes_nothing() {
        let (mut f, b) = setup();
        goto(&mut f, b, "README.md");
        keys(&mut f, "x d");
        assert!(modified(&f, b));
        goto(&mut f, b, "src");
        keys(&mut f, "enter");
        assert_eq!(shown(&f, b), "  docs/\n  src/\n    lib.rs\n    main.rs");
        keys(&mut f, "u");
        assert_eq!(shown(&f, b), "  docs/\n  src/");
        let ex = f.s.buffer(b).unwrap().explorer.as_ref().unwrap();
        let ops = crate::core::explorer::diff(&f.s.buffer(b).unwrap().text, ex).unwrap();
        assert_eq!(
            ops,
            vec![crate::fsops::Op::Delete(root(&f).join("README.md"))]
        );
        // Folding a subtree with a renamed child is refused.
        keys(&mut f, "U");
        goto(&mut f, b, "lib.rs");
        keys(&mut f, "A");
        typ(&mut f, "x");
        keys(&mut f, "esc");
        goto(&mut f, b, "src");
        keys(&mut f, "enter");
        assert_eq!(
            f.message().unwrap().text,
            "explorer: src has unsaved changes"
        );
        assert!(shown(&f, b).contains("lib.rsx"));
    }

    #[test]
    fn open_line_newline_and_indent_respect_the_tree() {
        let (mut f, b) = setup();
        goto(&mut f, b, "src");
        keys(&mut f, "enter");
        // A dirty buffer for the rest: `o` on the open dir adds a child.
        goto(&mut f, b, "src");
        keys(&mut f, "o");
        typ(&mut f, "new.rs");
        keys(&mut f, "esc");
        assert_eq!(
            shown(&f, b),
            "  docs/\n  src/\n    new.rs\n    lib.rs\n    main.rs\n  README.md"
        );
        goto(&mut f, b, "README.md");
        keys(&mut f, "o");
        typ(&mut f, "b.txt");
        keys(&mut f, "esc");
        assert!(shown(&f, b).ends_with("  README.md\n  b.txt"));
        // Insert enter at a name's end keeps the suffix on its line.
        goto(&mut f, b, "docs");
        keys(&mut f, "A enter");
        typ(&mut f, "c.txt");
        keys(&mut f, "esc");
        let docs = row_of(&f, b, "docs");
        let text = f.s.buffer(b).unwrap().text.to_string();
        let line = text.lines().nth(docs).unwrap();
        assert!(parse_line(line).id.is_some(), "{line}");
        assert_eq!(text.lines().nth(docs + 1).unwrap(), "  c.txt");
        // `>` indents one level.
        goto(&mut f, b, "c.txt");
        keys(&mut f, ">");
        let text = f.s.buffer(b).unwrap().text.to_string();
        assert_eq!(text.lines().nth(docs + 1).unwrap(), "    c.txt");
    }

    #[test]
    fn cursors_stay_out_of_the_suffix() {
        let (mut f, b) = setup();
        goto(&mut f, b, "README.md");
        keys(&mut f, "g l");
        assert_eq!(cursor_col(&f).1, "  README.md".len() - 1);
        keys(&mut f, "A");
        assert_eq!(f.mode(), Mode::Insert);
        assert_eq!(
            f.sel().primary().head
                - f.s
                    .buffer(b)
                    .unwrap()
                    .text
                    .line_to_char(row_of(&f, b, "README.md")),
            11
        );
        keys(&mut f, "esc");
        keys(&mut f, "x");
        let r = f.sel().primary();
        let t = &f.s.buffer(b).unwrap().text;
        let row = row_of(&f, b, "README.md");
        assert_eq!((r.from(), r.to()), (t.line_to_char(row), t.len_chars()));
    }

    #[test]
    fn cursors_stay_out_of_the_tree_and_backspace_takes_a_level() {
        let (mut f, b) = setup();
        goto(&mut f, b, "src");
        keys(&mut f, "enter");
        goto(&mut f, b, "main.rs");
        keys(&mut f, "h");
        assert_eq!(cursor_col(&f).1, 4, "the icon isn't a place");
        keys(&mut f, "g h");
        assert_eq!(cursor_col(&f).1, 4);
        keys(&mut f, "i left");
        let t = f.s.buffer(b).unwrap().text.clone();
        let row = row_of(&f, b, "main.rs");
        assert_eq!(f.sel().primary().head - t.line_to_char(row), 4);
        // Backspace at the name drops a whole level.
        keys(&mut f, "backspace esc");
        assert_eq!(
            shown(&f, b),
            "  docs/\n  src/\n    lib.rs\n  main.rs\n  README.md"
        );
        // A whole line still selects whole.
        goto(&mut f, b, "lib.rs");
        keys(&mut f, "x");
        let t = f.s.buffer(b).unwrap().text.clone();
        let row = row_of(&f, b, "lib.rs");
        assert_eq!(f.sel().primary().from(), t.line_to_char(row));
    }

    #[test]
    fn collapse_and_preview_toggle_live() {
        let (mut f, b) = setup();
        let r = root(&f);
        std::fs::create_dir_all(r.join("deep/one")).unwrap();
        f.s.explorer_render(b);
        assert!(shown(&f, b).starts_with("  deep/one/\n"));
        keys(&mut f, "alt-z");
        assert!(
            shown(&f, b).starts_with("  deep/\n  docs/"),
            "{}",
            shown(&f, b)
        );
        keys(&mut f, "alt-z");
        assert!(shown(&f, b).starts_with("  deep/one/\n"));
        // The preview turns off at once and comes back.
        let (_, p) = docked(&mut f, b);
        goto(&mut f, b, "README.md");
        settle(&mut f);
        assert!(f.win().explorer_preview.is_some());
        keys(&mut f, "alt-p");
        f.s.update_explorer_previews();
        assert!(f.win().explorer_preview.is_none());
        assert_eq!(f.focus(), p);
        keys(&mut f, "alt-p");
        settle(&mut f);
        assert!(f.win().explorer_preview.is_some());
    }

    #[test]
    fn the_preview_waits_for_a_moving_cursor_to_rest() {
        use std::time::Duration;
        let (mut f, b) = setup();
        let (origin, _) = docked(&mut f, b);
        goto(&mut f, b, "src");
        keys(&mut f, "enter");
        let ms = |n: u64| Duration::from_millis(n);
        let t0 = std::time::Instant::now() + Duration::from_secs(60);
        let previewed = |f: &Fx| {
            let pb = f.buffer_of(origin);
            let path = f.s.buffer(pb).unwrap().path.clone().unwrap_or_default();
            path.file_name().unwrap().to_string_lossy().into_owned()
        };
        // From rest, the first move shows at once.
        goto(&mut f, b, "lib.rs");
        f.s.update_explorer_previews_at(t0);
        assert_eq!(previewed(&f), "lib.rs");
        // The next one, soon after, waits until the cursor rests.
        goto(&mut f, b, "main.rs");
        f.s.update_explorer_previews_at(t0 + ms(10));
        assert_eq!(previewed(&f), "lib.rs");
        assert_eq!(f.s.next_wake(), Some(t0 + ms(10) + super::PREVIEW_REST));
        f.s.update_explorer_previews_at(t0 + ms(50));
        assert_eq!(previewed(&f), "lib.rs");
        f.s.update_explorer_previews_at(t0 + ms(10) + super::PREVIEW_REST);
        assert_eq!(previewed(&f), "main.rs");
        assert_eq!(f.s.next_wake(), None);
    }

    #[test]
    fn explorer_keys_bind_only_in_explorer_buffers() {
        let (mut f, b) = setup();
        f.do_(EvalLua(r#"neo.keys.explorer["g x"] = "select_all""#.into()));
        goto(&mut f, b, "src");
        keys(&mut f, "g x");
        assert_eq!(
            f.sel().primary().len(),
            f.s.buffer(b).unwrap().text.len_chars()
        );
        f.open_text("abc\ndef");
        keys(&mut f, "g x");
        assert_eq!(f.sel().primary().len(), 1);
    }

    #[test]
    fn hidden_toggle_relists_clean_explorers() {
        let (mut f, b) = setup();
        keys(&mut f, "alt-h");
        assert_eq!(
            shown(&f, b),
            "  .git/\n  docs/\n  src/\n  .hidden\n  README.md"
        );
        keys(&mut f, "alt-h");
        assert_eq!(shown(&f, b), "  docs/\n  src/\n  README.md");
    }

    #[test]
    fn toggles_are_per_explorer_and_options_reach_all() {
        let (mut f, b) = setup();
        let other = f.s.open_explorer(&root(&f).join("src")).unwrap();
        let opts = |f: &Fx, b: BufferId| {
            f.s.buffer(b)
                .unwrap()
                .explorer
                .as_ref()
                .unwrap()
                .opts
                .clone()
        };
        keys(&mut f, "alt-h");
        assert!(opts(&f, b).hidden);
        assert!(!opts(&f, other).hidden);
        let mut o = f.s.explorer_opts.clone();
        o.classify = false;
        f.s.explorer_set_opts(o);
        assert!(!opts(&f, b).classify && !opts(&f, other).classify);
        assert!(!opts(&f, b).hidden, "options reset the toggles too");
    }

    #[test]
    fn scrolling_counts_the_tree_gutter() {
        let (mut f, b) = setup();
        let name = "a".repeat(78);
        std::fs::write(root(&f).join(&name), "").unwrap();
        f.s.explorer_render(b);
        goto(&mut f, b, &name);
        let at = f.sel().primary().cursor() + 77;
        let len = f.s.buffer(b).unwrap().text.len_chars();
        f.set_sel(Range::point(at, len));
        f.s.ensure_cursor_visible(f.w);
        let text = f.s.text_rect(f.w, f.focus()).unwrap();
        assert_eq!(text.width, 78);
        assert_eq!(f.s.pane(f.focus()).unwrap().hscroll, 2);
    }

    #[test]
    fn modified_explorers_survive_their_panel() {
        let (mut f, b) = setup();
        docked(&mut f, b);
        // The tiled pane shows a scratch now; the explorer is only docked.
        goto(&mut f, b, "README.md");
        keys(&mut f, "x d");
        f.do_(ClosePane { force: false });
        assert!(f.s.buffer(b).is_some(), "kept with its edits");
        let again = f.s.open_explorer(&root(&f)).unwrap();
        assert_eq!(again, b);
        assert!(!shown(&f, b).contains("README"));
    }

    #[test]
    fn clean_explorers_are_dropped_with_their_pane() {
        let (mut f, b) = setup();
        f.open_text("x");
        assert!(f.s.buffer(b).is_none());
    }

    #[test]
    fn reload_relists_and_needs_force_when_modified() {
        let (mut f, b) = setup();
        std::fs::write(root(&f).join("new.txt"), "").unwrap();
        f.do_(Reload { force: false });
        assert!(shown(&f, b).ends_with("  new.txt\n  README.md"));
        goto(&mut f, b, "new.txt");
        keys(&mut f, "x d");
        assert!(
            f.do_err(Reload { force: false })
                .to_string()
                .contains("unsaved")
        );
        f.do_(Reload { force: true });
        assert!(shown(&f, b).contains("new.txt"));
        assert!(!modified(&f, b));
    }

    fn confirm_lines(f: &Fx) -> Option<Vec<String>> {
        match f.win().confirm.as_ref()? {
            crate::core::session::Confirm::Explorer(c) => Some(c.lines.clone()),
            _ => None,
        }
    }

    fn rename_readme(f: &mut Fx, b: BufferId) {
        goto(f, b, "README.md");
        keys(f, "A");
        for _ in 0.."ME.md".len() {
            keys(f, "backspace");
        }
        typ(f, ".md");
        keys(f, "esc");
        assert!(shown(f, b).ends_with("  READ.md"), "{}", shown(f, b));
    }

    #[test]
    fn write_confirms_then_applies() {
        let (mut f, b) = setup();
        let r = root(&f);
        let open = f.s.load_buffer(&r.join("README.md"), None).unwrap();
        rename_readme(&mut f, b);
        f.do_(Write { path: None });
        assert_eq!(confirm_lines(&f).unwrap(), ["MOVE    README.md → READ.md"]);
        keys(&mut f, "n");
        assert!(f.win().confirm.is_none());
        assert_eq!(f.message().unwrap().text, "explorer: changes not applied");
        assert!(r.join("README.md").exists());
        assert!(modified(&f, b));
        f.do_(Write { path: None });
        keys(&mut f, "y");
        assert!(r.join("READ.md").exists() && !r.join("README.md").exists());
        assert_eq!(f.message().unwrap().text, "explorer: applied 1 change");
        assert!(!modified(&f, b));
        assert_eq!(shown(&f, b), "  docs/\n  src/\n  READ.md");
        // The open buffer follows the move.
        assert_eq!(
            f.s.buffer(open).unwrap().path.as_deref(),
            Some(r.join("READ.md").as_path())
        );
    }

    #[test]
    fn single_child_dirs_collapse_unfold_and_flatten() {
        let (mut f, b) = setup();
        let r = root(&f);
        std::fs::create_dir_all(r.join("deep/one/two")).unwrap();
        std::fs::write(r.join("deep/one/two/x.rs"), "").unwrap();
        f.s.explorer_render(b);
        assert_eq!(
            shown(&f, b),
            "  deep/one/two/\n  docs/\n  src/\n  README.md"
        );
        goto(&mut f, b, "deep/one/two");
        f.do_(ExplorerOpen);
        assert_eq!(
            shown(&f, b),
            "  deep/one/two/\n    x.rs\n  docs/\n  src/\n  README.md"
        );
        // Renamed to its last part: the file moves up, `deep/` goes.
        goto(&mut f, b, "deep/one/two");
        let at = f.sel().primary().cursor();
        f.set_sel(Range::new(at, at + "deep/one/".len()));
        keys(&mut f, "d");
        assert!(shown(&f, b).starts_with("  two/\n"), "{}", shown(&f, b));
        f.do_(Write { path: None });
        assert_eq!(
            confirm_lines(&f).unwrap(),
            ["DELETE  deep/", "MOVE    deep/one/two/ → two/"]
        );
        keys(&mut f, "y");
        assert!(r.join("two/x.rs").exists() && !r.join("deep").exists());
        let mut o = f.s.explorer_opts.clone();
        o.collapse = false;
        std::fs::create_dir_all(r.join("p/q")).unwrap();
        f.s.explorer_set_opts(o);
        assert!(shown(&f, b).contains("  p/\n  src/"), "{}", shown(&f, b));
    }

    #[test]
    fn git_status_is_queued_and_the_latest_kept() {
        use crate::git::{GitQuery, GitReply, GitStatus};
        let (mut f, b) = setup();
        let r = root(&f);
        let status = |f: &mut Fx| -> Vec<_> {
            let jobs = f.s.take_git_spawns();
            jobs.into_iter()
                .filter(|j| j.query == GitQuery::Status)
                .collect()
        };
        let jobs = status(&mut f);
        assert_eq!(jobs.len(), 1, "opening queues one");
        assert_eq!(jobs[0].dir, r);
        // A write under the root asks again; the older result is dropped.
        f.s.path_changed(&r.join("src/main.rs"));
        let newer = status(&mut f);
        assert_eq!(newer.len(), 1);
        let map = |s| {
            GitReply::Status(Ok(std::collections::HashMap::from([(
                r.join("README.md"),
                s,
            )])))
        };
        f.s.git_done(jobs[0].id, map(GitStatus::Added));
        let ex = |f: &Fx| {
            f.s.buffer(b)
                .unwrap()
                .explorer
                .as_ref()
                .unwrap()
                .git
                .clone()
        };
        assert!(ex(&f).is_empty());
        f.s.git_done(newer[0].id, map(GitStatus::Modified));
        assert_eq!(ex(&f)[&r.join("README.md")], GitStatus::Modified);
        // A failure keeps what was known.
        f.s.explorer_refresh_git(b);
        let j = status(&mut f);
        f.s.git_done(j[0].id, GitReply::Status(Err("git: boom".into())));
        assert_eq!(ex(&f).len(), 1);
        assert!(f.message().is_none());
        // Paths outside the root ask nothing.
        f.s.path_changed(std::path::Path::new("/elsewhere/x"));
        assert!(f.s.take_git_spawns().is_empty());
    }

    #[test]
    fn write_without_changes_or_with_errors() {
        let (mut f, b) = setup();
        goto(&mut f, b, "README.md");
        keys(&mut f, "A");
        typ(&mut f, "x");
        keys(&mut f, "esc A backspace esc");
        assert!(modified(&f, b));
        f.do_(Write { path: None });
        assert_eq!(f.message().unwrap().text, "explorer: no changes");
        assert!(!modified(&f, b));
        goto(&mut f, b, "README.md");
        keys(&mut f, "O");
        typ(&mut f, "README.md");
        keys(&mut f, "esc");
        let e = f.do_err(Write { path: None });
        assert_eq!(e.to_string(), "explorer: line 5: duplicate name");
        assert!(f.win().confirm.is_none());
    }

    #[test]
    fn write_quit_closes_after_yes_only() {
        let (mut f, b) = setup();
        let (_, p) = docked(&mut f, b);
        goto(&mut f, b, "README.md");
        keys(&mut f, "x d");
        f.do_(WriteQuit { force: false });
        keys(&mut f, "n");
        assert!(f.win().layout.panel_of(p).is_some());
        f.do_(WriteQuit { force: false });
        assert_eq!(confirm_lines(&f).unwrap(), ["DELETE  README.md"]);
        keys(&mut f, "y");
        assert!(f.win().layout.panels().is_empty());
        assert!(!root(&f).join("README.md").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_apply_reports_and_relists() {
        use std::os::unix::fs::PermissionsExt;
        let (mut f, b) = setup();
        let r = root(&f);
        goto(&mut f, b, "docs");
        keys(&mut f, "enter");
        let docs = r.join("docs");
        std::fs::set_permissions(&docs, std::fs::Permissions::from_mode(0o555)).unwrap();
        if std::fs::write(docs.join("probe"), "").is_ok() {
            eprintln!("note: running with permission overrides; skipping");
            return;
        }
        goto(&mut f, b, "a.md");
        keys(&mut f, "x d");
        f.do_(Write { path: None });
        keys(&mut f, "y");
        std::fs::set_permissions(&docs, std::fs::Permissions::from_mode(0o755)).unwrap();
        let m = f.message().unwrap();
        assert!(
            m.error && m.text.ends_with("(0 of 1 applied)"),
            "{}",
            m.text
        );
        assert!(shown(&f, b).contains("a.md"));
        assert!(!modified(&f, b));
    }

    #[test]
    fn writing_a_new_file_shows_it_in_clean_explorers() {
        let (mut f, b) = setup();
        docked(&mut f, b);
        let origin = f.win().layout.tiled_panes()[0];
        f.s.window_mut(f.w).unwrap().focus = origin;
        f.do_(Write {
            path: Some("new.txt".into()),
        });
        assert!(shown(&f, b).contains("  new.txt"), "{}", shown(&f, b));
    }

    /// Closes the filter box keeping the filter, as `enter` does before it
    /// acts on the cursor's line.
    fn close_filter(f: &mut Fx) {
        f.s.window_mut(f.w).unwrap().prompt = None;
    }

    fn run_finders(f: &mut Fx) {
        use crate::finder::FinderMsg;
        for job in f.s.take_finder_spawns() {
            let mut batches = Vec::new();
            let r = crate::finder::run(&job.spec, &job.cancel, &mut |b| batches.push(b));
            for b in batches {
                f.s.finder_input(job.id, FinderMsg::Items(b));
            }
            f.s.finder_input(job.id, FinderMsg::Done(r));
        }
    }

    #[test]
    fn filter_shows_matches_with_their_dirs() {
        let (mut f, b) = setup();
        keys(&mut f, "F");
        typ(&mut f, "main");
        run_finders(&mut f);
        assert_eq!(shown(&f, b), "  src/\n    main.rs");
        close_filter(&mut f);
        // Deleting the shown match deletes only it.
        goto(&mut f, b, "main.rs");
        keys(&mut f, "x d");
        f.do_(Write { path: None });
        assert_eq!(confirm_lines(&f).unwrap(), ["DELETE  src/main.rs"]);
        keys(&mut f, "y");
        let r = root(&f);
        assert!(!r.join("src/main.rs").exists() && r.join("src/lib.rs").exists());
        // An empty query restores the tree.
        keys(&mut f, "F");
        typ(&mut f, "lib");
        run_finders(&mut f);
        assert_eq!(shown(&f, b), "  src/\n    lib.rs");
        keys(&mut f, "backspace backspace backspace");
        assert_eq!(shown(&f, b), "  docs/\n  src/\n  README.md");
    }

    #[test]
    fn toggles_work_inside_the_filter_prompt() {
        let (mut f, b) = setup();
        keys(&mut f, "F");
        typ(&mut f, "d.n");
        run_finders(&mut f);
        assert_eq!(shown(&f, b), "");
        keys(&mut f, "alt-r");
        assert!(f.win().prompt.is_some(), "still typing");
        assert_eq!(shown(&f, b), "", ".hidden isn't walked yet");
        keys(&mut f, "alt-h");
        run_finders(&mut f);
        assert_eq!(shown(&f, b), "  .hidden");
        let ex = f.s.buffer(b).unwrap().explorer.as_ref().unwrap();
        assert!(ex.regex && ex.opts.hidden);
        assert_eq!(ex.walk.as_ref().unwrap().query(), "d.n");
        keys(&mut f, "alt-r");
        assert_eq!(shown(&f, b), "");
    }

    #[test]
    fn esc_clears_the_filter_and_enter_keeps_it() {
        let (mut f, b) = setup();
        keys(&mut f, "F");
        typ(&mut f, "main");
        run_finders(&mut f);
        keys(&mut f, "esc");
        assert!(f.win().prompt.is_none());
        assert_eq!(shown(&f, b), "  docs/\n  src/\n  README.md");
        assert!(!f.s.explorer_box(f.w, f.focus()));
        // `enter` keeps it (on the root line it opens nothing).
        keys(&mut f, "F");
        typ(&mut f, "main");
        run_finders(&mut f);
        f.set_sel(Range::point(0, f.s.buffer(b).unwrap().text.len_chars()));
        keys(&mut f, "enter");
        assert!(f.win().prompt.is_none());
        assert_eq!(shown(&f, b), "  src/\n    main.rs");
        assert!(f.s.explorer_box(f.w, f.focus()));
    }

    #[test]
    fn filter_is_refused_when_dirty() {
        let (mut f, b) = setup();
        goto(&mut f, b, "README.md");
        keys(&mut f, "x d");
        keys(&mut f, "F");
        assert!(f.win().prompt.is_none());
        assert_eq!(
            f.message().unwrap().text,
            "explorer: write or undo changes first"
        );
    }

    #[test]
    fn enter_on_a_dir_while_filtered_clears_the_query() {
        let (mut f, b) = setup();
        keys(&mut f, "F");
        typ(&mut f, "docs/a");
        run_finders(&mut f);
        assert_eq!(shown(&f, b), "  docs/\n    a.md");
        close_filter(&mut f);
        goto(&mut f, b, "docs");
        keys(&mut f, "enter");
        assert_eq!(shown(&f, b), "  docs/\n    a.md\n  src/\n  README.md");
        assert_eq!(cursor_col(&f).0, row_of(&f, b, "docs"));
    }

    #[test]
    fn explorer_f_runs_flash_while_capital_f_filters() {
        let (mut f, b) = setup();
        f.s.set_system_runtime(std::path::PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/runtime"
        )));
        let cfg = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        f.s.load_config(cfg);

        // `f` activates flash jump (shows `⚡`), leaving filter inactive.
        keys(&mut f, "f");
        assert!(f.win().prompt.is_none());
        assert!(f.message().is_some_and(|m| m.text.contains("⚡")));
        typ(&mut f, "README");
        keys(&mut f, "enter");
        assert_eq!(cursor_col(&f).0, row_of(&f, b, "README.md"));

        // `F` opens the explorer filter prompt.
        keys(&mut f, "F");
        assert!(f.win().prompt.is_some());
    }
}

/// What an explorer's preview changed, to undo when it ends.
#[derive(Clone, Debug)]
pub enum ExplorerPreview {
    /// The panel's return pane shows the file; it showed `buffer` with
    /// this selection and scroll before.
    Main {
        pane: PaneId,
        buffer: BufferId,
        selection: Selection,
        scroll: usize,
        hscroll: usize,
        shown: PathBuf,
    },
    /// A float of its own beside the explorer.
    Float {
        panel: crate::core::ids::PanelId,
        pane: PaneId,
        shown: PathBuf,
    },
}

/// Where a window's preview should be.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PreviewWant {
    Main(PaneId, PathBuf),
    Float(Rect, PathBuf),
}

/// The preview a window's cursor last asked for (`None`: none), since
/// `at`.
#[derive(Clone, Debug)]
pub struct PreviewWanted {
    want: Option<PreviewWant>,
    at: std::time::Instant,
}

/// How long the cursor rests before the preview follows it, when it moved
/// less than this after the last change: a held key loads one file, not
/// each one passed.
pub const PREVIEW_REST: std::time::Duration = std::time::Duration::from_millis(80);

/// Whether `have` already is the preview `want` asks for.
fn preview_shown(want: Option<&PreviewWant>, have: Option<&ExplorerPreview>) -> bool {
    match (want, have) {
        (None, None) => true,
        (Some(PreviewWant::Main(t, path)), Some(ExplorerPreview::Main { pane, shown, .. })) => {
            t == pane && path == shown
        }
        (Some(PreviewWant::Float(_, path)), Some(ExplorerPreview::Float { shown, .. })) => {
            path == shown
        }
        _ => false,
    }
}

impl Session {
    /// Points each window's explorer preview at the file under the focused
    /// explorer's cursor, or ends it. Run before rendering.
    pub fn update_explorer_previews(&mut self) {
        self.update_explorer_previews_at(std::time::Instant::now());
    }

    /// `update_explorer_previews` at `now`. A change follows at once when
    /// the cursor had rested `PREVIEW_REST`, else once it rests that long
    /// (`next_wake` says when). Leaving the explorer, or turning its
    /// preview off, ends the preview at once.
    pub fn update_explorer_previews_at(&mut self, now: std::time::Instant) {
        let ws: Vec<WindowId> = self.windows_iter().map(|w| w.id).collect();
        for w in ws {
            let want = self.preview_want(w);
            let have = self.window(w).and_then(|x| x.explorer_preview.clone());
            let shown = preview_shown(want.as_ref(), have.as_ref());
            let win = self.window_mut(w).expect("window exists");
            let rested = |since: Option<&PreviewWanted>| {
                since.is_none_or(|s| now.saturating_duration_since(s.at) >= PREVIEW_REST)
            };
            let ready = match win.preview_wanted.as_ref() {
                Some(s) if s.want == want => rested(Some(s)),
                last => {
                    let ready = rested(last);
                    win.preview_wanted = Some(PreviewWanted {
                        want: want.clone(),
                        at: now,
                    });
                    ready
                }
            };
            // Leaving the explorer (or turning its preview off) can't wait.
            let leaving = want.is_none() && !self.previewing_explorer(w);
            if shown || !(ready || leaving) {
                continue;
            }
            self.show_preview_want(w, want, have);
        }
    }

    /// Ends yank highlights whose time is up. Run before rendering.
    pub fn expire_yank_flashes(&mut self) {
        let now = std::time::Instant::now();
        let ws: Vec<WindowId> = self.windows_iter().map(|w| w.id).collect();
        for w in ws {
            let win = self.window_mut(w).expect("window exists");
            if win.yank_flash.as_ref().is_some_and(|f| f.until <= now) {
                win.yank_flash = None;
            }
        }
    }

    /// When a waiting preview change or a yank highlight's end is due, if
    /// one is. Only future times:
    /// a change already due was tried by the last update.
    pub fn next_wake(&self) -> Option<std::time::Instant> {
        let now = std::time::Instant::now();
        self.windows_iter()
            .filter_map(|w| {
                let s = w.preview_wanted.as_ref()?;
                let shown = preview_shown(s.want.as_ref(), w.explorer_preview.as_ref());
                let due = s.at + PREVIEW_REST;
                (!shown && due > now).then_some(due)
            })
            .chain(
                self.windows_iter()
                    .filter_map(|w| Some(w.yank_flash.as_ref()?.until)),
            )
            .chain(
                self.windows_iter()
                    .flat_map(|w| w.toasts.iter().map(|t| t.until)),
            )
            .chain(self.windows_iter().filter_map(|w| {
                let waiting = !w.keys.pending.is_empty() || w.keys.awaiting.is_some();
                let due = w.last_key_at? + self.which_key_delay;
                (waiting && due > now).then_some(due)
            }))
            .chain(
                // shortcut: polls nucleo every 15 ms while it matches; use its
                // notify callback to post a server event if that shows up in profiles.
                self.matching_items()
                    .then(|| now + std::time::Duration::from_millis(15)),
            )
            .filter(|&t| t > now)
            // Include all scheduled `defer_fn` timers (even `defer_fn(0)` whose
            // `at <= now`) so the server wakes on the next loop pass.
            .chain(self.timers.iter().map(|t| t.at))
            .min()
    }

    /// Whether window `w`'s focus is an explorer with its preview on.
    fn previewing_explorer(&self, w: WindowId) -> bool {
        self.focused_explorer(w)
            .and_then(|b| self.buffer(b)?.explorer.as_ref())
            .is_some_and(|ex| ex.opts.preview != crate::core::explorer::Preview::Off)
    }

    /// Makes window `w`'s preview `want` (it shows `have`).
    fn show_preview_want(
        &mut self,
        w: WindowId,
        want: Option<PreviewWant>,
        have: Option<ExplorerPreview>,
    ) {
        match (&want, &have) {
            (Some(PreviewWant::Main(t, path)), Some(ExplorerPreview::Main { pane, .. }))
                if t == pane =>
            {
                let keep = self.preview_original(w);
                self.preview_show(w, *t, path, keep, false);
                self.set_preview_shown(w, path);
            }
            (Some(PreviewWant::Float(_, path)), Some(ExplorerPreview::Float { pane, .. })) => {
                self.preview_show(w, *pane, path, None, true);
                self.set_preview_shown(w, path);
            }
            _ => {
                self.end_explorer_preview(w);
                match want {
                    Some(PreviewWant::Main(t, path)) => self.start_main_preview(w, t, path),
                    Some(PreviewWant::Float(rect, path)) => self.start_float_preview(w, rect, path),
                    None => {}
                }
            }
        }
    }

    /// The preview window `w` should show: its focused explorer's file
    /// under the primary cursor, where its options say.
    fn preview_want(&self, w: WindowId) -> Option<PreviewWant> {
        let win = self.window(w)?;
        let pane = win.focus;
        let p = self.pane(pane)?;
        let b = self.buffer(p.buffer)?;
        let ex = b.explorer.as_ref()?;
        if ex.opts.preview == crate::core::explorer::Preview::Off {
            return None;
        }
        let cursor = p.selection.primary().cursor().min(b.text.len_chars());
        let row = b.text.char_to_line(cursor);
        let id = parse_line(&line_without_eol(&b.text, row)).id?;
        let e = ex.entries.get(&id).filter(|e| !e.dir && row > 0)?;
        let path = e.path.clone();
        let main = (ex.opts.preview == crate::core::explorer::Preview::Main)
            .then(|| win.layout.panel_of(pane))
            .flatten()
            .and_then(|id| win.layout.panel(id))
            .and_then(|panel| panel.return_focus)
            .filter(|t| win.layout.panel_of(*t).is_none() && win.layout.panes().contains(t));
        if let Some(t) = main {
            return Some(PreviewWant::Main(t, path));
        }
        let area = self.window_area(win.id);
        let (_, r) = win
            .layout
            .rects(area)
            .into_iter()
            .find(|(p, _)| *p == pane)?;
        let right = (area.x + area.width).saturating_sub(r.x + r.width);
        let rect = if right >= 21 {
            Rect {
                x: r.x + r.width + 1,
                y: r.y,
                width: right - 1,
                height: r.height,
            }
        } else {
            let half = r.width / 2;
            Rect {
                x: r.x + half,
                y: r.y,
                width: r.width - half,
                height: r.height,
            }
        };
        (rect.width >= 3 && rect.height >= 3).then_some(PreviewWant::Float(
            Rect {
                x: rect.x - area.x,
                y: rect.y - area.y,
                ..rect
            },
            path,
        ))
    }

    fn preview_original(&self, w: WindowId) -> Option<BufferId> {
        match self.window(w)?.explorer_preview.as_ref()? {
            ExplorerPreview::Main { buffer, .. } => Some(*buffer),
            ExplorerPreview::Float { .. } => None,
        }
    }

    fn set_preview_shown(&mut self, w: WindowId, path: &Path) {
        if let Some(ExplorerPreview::Main { shown, .. } | ExplorerPreview::Float { shown, .. }) =
            self.window_mut(w).and_then(|x| x.explorer_preview.as_mut())
        {
            *shown = path.to_path_buf();
        }
    }

    /// Shows `path` in `pane` from its top (a file loaded for it is
    /// transient; one that can't load shows its error). The buffer it
    /// replaces is dropped if orphaned, unless it is `keep`.
    fn preview_show(
        &mut self,
        w: WindowId,
        pane: PaneId,
        path: &Path,
        keep: Option<BufferId>,
        titled: bool,
    ) {
        self.clear_image_preview(w, pane);
        // An image is placed over the pane; the buffer under it is a
        // placeholder (also what a terminal without graphics shows).
        if crate::graphics::is_image_path(path) {
            let enabled = self.window(w).is_some_and(|win| win.options.image_preview);
            let text = if enabled {
                match self.show_image_in_pane(w, pane, path) {
                    Ok(_) => format!("[image: {}]", path.display()),
                    Err(e) => format!("[image: {}]\n{e}", path.display()),
                }
            } else {
                format!("[image: {}]", path.display())
            };
            let buf = self.image_placeholder(&text);
            let title = self.buffer(buf).map(|b| b.display_name());
            let Some(p) = self.pane_mut(pane) else { return };
            let old = std::mem::replace(&mut p.buffer, buf);
            p.selection = Selection::single(Range::point(0, 0));
            p.sticky = None;
            p.scroll = 0;
            p.hscroll = 0;
            if titled {
                p.title = title;
            }
            if old != buf && Some(old) != keep {
                self.drop_if_orphan(old);
            }
            return;
        }
        let fresh = self.buffer_for_file(path).is_none();
        let buf = match self.load_buffer(path, None) {
            Ok(b) => {
                if fresh {
                    self.buffer_mut(b).expect("just loaded").transient = true;
                }
                b
            }
            Err(e) => {
                let b = self.create_scratch(None, true);
                self.buffer_mut(b)
                    .expect("just made")
                    .set_text_untracked(&format!("{}: {e}", path.display()));
                b
            }
        };
        let title = self.buffer(buf).map(|b| b.display_name());
        let len = self.buffer(buf).map_or(0, |b| b.text.len_chars());
        let Some(p) = self.pane_mut(pane) else { return };
        let old = std::mem::replace(&mut p.buffer, buf);
        p.selection = Selection::single(Range::point(0, len));
        p.sticky = None;
        p.scroll = 0;
        p.hscroll = 0;
        if titled {
            p.title = title;
        }
        if old != buf && Some(old) != keep {
            self.drop_if_orphan(old);
        }
    }

    fn start_main_preview(&mut self, w: WindowId, pane: PaneId, path: PathBuf) {
        let Some(p) = self.pane(pane) else { return };
        let saved = ExplorerPreview::Main {
            pane,
            buffer: p.buffer,
            selection: p.selection.clone(),
            scroll: p.scroll,
            hscroll: p.hscroll,
            shown: path.clone(),
        };
        let keep = Some(p.buffer);
        self.window_mut(w).expect("window exists").explorer_preview = Some(saved);
        self.preview_show(w, pane, &path, keep, false);
    }

    fn start_float_preview(&mut self, w: WindowId, r: Rect, path: PathBuf) {
        let scratch = self.create_scratch(None, true);
        let pane = self.new_pane(scratch);
        let focus = self.window(w).expect("window exists").focus;
        let spec = crate::core::layout::PanelSpec {
            place: Place::Float {
                width: crate::core::layout::Dim::Cells(r.width),
                height: crate::core::layout::Dim::Cells(r.height),
                row: Some(crate::core::layout::Dim::Cells(r.y)),
                col: Some(crate::core::layout::Dim::Cells(r.x)),
            },
            border: true,
            title: None,
            input: None,
            tree: crate::core::layout::Tree::Pane(pane),
        };
        let panel = self.open_panel(w, spec, focus);
        self.window_mut(w).expect("window exists").explorer_preview =
            Some(ExplorerPreview::Float {
                panel,
                pane,
                shown: path.clone(),
            });
        self.preview_show(w, pane, &path, None, true);
    }

    /// Ends window `w`'s explorer preview: the main pane gets back what it
    /// showed (unless something else replaced the preview there), a float
    /// closes.
    pub(crate) fn end_explorer_preview(&mut self, w: WindowId) {
        let Some(prev) = self.window_mut(w).and_then(|x| x.explorer_preview.take()) else {
            return;
        };
        match prev {
            ExplorerPreview::Main {
                pane,
                buffer,
                selection,
                scroll,
                hscroll,
                ..
            } => {
                self.clear_image_preview(w, pane);
                if self.buffer(buffer).is_none() {
                    return;
                }
                let Some(p) = self.pane_mut(pane) else { return };
                let cur = std::mem::replace(&mut p.buffer, buffer);
                p.selection = selection;
                p.scroll = scroll;
                p.hscroll = hscroll;
                p.sticky = None;
                if cur != buffer {
                    self.drop_if_orphan(cur);
                }
            }
            ExplorerPreview::Float { panel, pane, .. } => {
                self.clear_image_preview(w, pane);
                self.close_panel(w, panel);
            }
        }
    }
}
