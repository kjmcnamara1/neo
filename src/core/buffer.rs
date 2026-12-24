use std::io::Write;
use std::path::{Path, PathBuf};

use super::bindings::Keymaps;
use super::changeset::ChangeSet;
use super::diagnostic::{self, Diagnostic};
use super::history::History;
use super::ids::{BufferId, WindowId};
use super::options::OptionsLayer;
use super::selection::Selection;
use crate::syntax::Syntax;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineEnding {
    Lf,
    Crlf,
}

impl LineEnding {
    pub fn as_str(self) -> &'static str {
        match self {
            LineEnding::Lf => "\n",
            LineEnding::Crlf => "\r\n",
        }
    }
}

#[derive(thiserror::Error, Debug)]
pub enum WriteError {
    #[error("no file name")]
    NoPath,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

struct Pending {
    owner: WindowId,
    changes: ChangeSet,
    inversion: ChangeSet,
    before: Selection,
    after: Selection,
}

#[derive(thiserror::Error, Debug)]
pub enum OpenError {
    #[error("is a directory")]
    IsDirectory,
    #[error("not a regular file")]
    NotRegular,
    #[error("not valid UTF-8")]
    InvalidUtf8,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// Unreadable: a sudo password prompt is open for it.
    #[error("waiting for the sudo password")]
    SudoPending,
    #[error("{0}")]
    Sudo(String),
}

/// What `Buffer::reload_change` found.
pub enum ReloadChange {
    Unchanged,
    Changed(ChangeSet),
    /// No path, or the file is gone.
    Missing,
}

pub struct Buffer {
    pub id: BufferId,
    pub path: Option<PathBuf>,
    pub text: ropey::Rope,
    pub line_ending: LineEnding,
    history: History,
    /// History revision at the last load or write (`usize::MAX`: none,
    /// when the write happened mid insert session and it went on).
    saved: usize,
    /// `version` at the last load or write.
    saved_version: i32,
    /// The last write happened while an insert session was pending, so
    /// the saved text has no revision until that session commits.
    saved_in_pending: bool,
    pending: Option<Pending>,
    /// Syntax trees, when the buffer's language is known.
    pub syntax: Option<Syntax>,
    /// Bumped by every text change; the LSP document version.
    pub version: i32,
    /// `version` at the last `TextChanged` autocmd emission.
    pub(crate) last_text_changed_version: i32,
    /// Bumped by every successful write (drives `didSave`).
    pub save_count: u32,
    /// The text at the last LSP sync and the change made since, composed;
    /// taken by `Session::update_lsp`.
    pub lsp_sync: Option<(ropey::Rope, ChangeSet)>,
    /// From language servers, sorted by start; mapped through edits.
    /// Private so every change bumps `diag_rev` (`diagnostics_mut`).
    diagnostics: Vec<Diagnostic>,
    /// Bumped on every change to `diagnostics`; render keys on it.
    diag_rev: u64,
    pub extmarks: crate::core::extmark::Extmarks,
    /// Where recent changes left the selections (`g;` / `g,`).
    pub changelist: crate::core::changelist::Changelist,
    /// The snippet being filled in (Tab / Shift-Tab jump between stops).
    pub snippet: Option<crate::core::snippet::Active>,
    /// Shown for a pathless buffer instead of `[scratch]`.
    pub name: Option<String>,
    /// Never counts as modified and is never written (`neo.buf.create`).
    pub nofile: bool,
    /// Edits are refused.
    pub readonly: bool,
    /// Read or written through sudo (the statusline shows it unlocked).
    pub sudo: bool,
    /// A pathless buffer that stays when no pane shows it, until
    /// `neo.buf.delete`.
    pub keep: bool,
    /// A pathless buffer the user marked to drop, even with text, once no
    /// pane shows it (`neo.bo.ephemeral`).
    pub ephemeral: bool,
    /// Shown in the bufferline and the buffers picker (`neo.bo.listed`).
    pub listed: bool,
    /// Loaded only to preview it: no language server, dropped once no
    /// pane shows it, until something shows it for real.
    pub transient: bool,
    /// Key bindings tried before the session's while this buffer is
    /// focused.
    pub keymaps: Keymaps,
    /// Buffer-local option overrides (`neo.bo` / `neo.buf.set_option`).
    pub options: OptionsLayer,
    /// Indentation detected from the file when it was read
    /// (`detect_indent`): beats the global and filetype options, loses to
    /// buffer-local and `:set` ones.
    pub detected: OptionsLayer,
    /// Explicit filetype override (`neo.bo.filetype`), overriding path detection.
    pub filetype_override: Option<String>,
    /// Last language reported via `FileType` autocmd.
    pub(crate) last_filetype: Option<String>,
    /// File mtime & byte length seen on open/save/reload (for `autoreload`).
    pub disk_meta: Option<(std::time::SystemTime, u64)>,
    /// File metadata for which we already warned while the buffer had local edits.
    pub disk_warned_meta: Option<(std::time::SystemTime, u64)>,
    /// Set for an item buffer (a picker list): its text is the shown items.
    pub items: Option<crate::core::items::ItemLayer>,
    /// Set for an explorer buffer (an editable file tree).
    pub explorer: Option<crate::core::explorer::Explorer>,
    /// Set for a multibuffer: its text is excerpts of file buffers.
    pub multi: Option<crate::core::multi::Multi>,
    /// Set for a terminal buffer backed by a PTY process.
    pub term: Option<crate::term::Terminal>,
    /// Fold ranges derived on demand (`Session::all_fold_ranges`).
    pub folds: std::cell::RefCell<crate::core::fold::FoldCache>,
}

/// File modification time & byte length, if readable.
pub(crate) fn file_meta(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl Buffer {
    pub fn scratch(id: BufferId) -> Buffer {
        Buffer {
            id,
            path: None,
            text: ropey::Rope::new(),
            line_ending: LineEnding::Lf,
            history: History::new(),
            saved: 0,
            saved_version: 0,
            saved_in_pending: false,
            pending: None,
            syntax: None,
            version: 0,
            last_text_changed_version: 0,
            save_count: 0,
            lsp_sync: None,
            diagnostics: Vec::new(),
            diag_rev: 0,
            extmarks: Default::default(),
            changelist: Default::default(),
            snippet: None,
            name: None,
            nofile: false,
            readonly: false,
            sudo: false,
            keep: false,
            ephemeral: false,
            listed: true,
            transient: false,
            keymaps: Keymaps::default(),
            options: OptionsLayer::default(),
            detected: OptionsLayer::default(),
            filetype_override: None,
            last_filetype: None,
            disk_meta: None,
            disk_warned_meta: None,
            items: None,
            explorer: None,
            multi: None,
            term: None,
            folds: Default::default(),
        }
    }

    /// `path` must already be normalized. A missing file yields an empty
    /// buffer carrying that path.
    pub fn open(id: BufferId, path: &Path) -> Result<Buffer, OpenError> {
        Ok(Buffer::open_text(id, path, read_file(path)?))
    }

    /// A buffer for `path` holding `text` (read elsewhere, e.g. via sudo).
    pub fn open_text(id: BufferId, path: &Path, text: Option<String>) -> Buffer {
        let text = text.map(|s| ropey::Rope::from_str(&s)).unwrap_or_default();
        let line_ending = detect_line_ending(&text);
        let disk_meta = file_meta(path);
        let detected = detect_indent(&text);
        Buffer {
            id,
            path: Some(path.to_path_buf()),
            text,
            line_ending,
            history: History::new(),
            saved: 0,
            saved_version: 0,
            saved_in_pending: false,
            pending: None,
            syntax: None,
            version: 0,
            last_text_changed_version: 0,
            save_count: 0,
            lsp_sync: None,
            diagnostics: Vec::new(),
            diag_rev: 0,
            extmarks: Default::default(),
            changelist: Default::default(),
            snippet: None,
            name: None,
            nofile: false,
            readonly: false,
            sudo: false,
            keep: false,
            ephemeral: false,
            listed: true,
            transient: false,
            keymaps: Keymaps::default(),
            options: OptionsLayer::default(),
            detected,
            filetype_override: None,
            last_filetype: None,
            disk_meta,
            disk_warned_meta: None,
            items: None,
            explorer: None,
            multi: None,
            term: None,
            folds: Default::default(),
        }
    }

    /// Dropped from the session once no pane shows it: a pathless buffer
    /// not kept, a transient one, a clean explorer no window owns (a
    /// window's sidebar tree stays while the window does), or an exited
    /// terminal that isn't kept.
    pub fn droppable(&self) -> bool {
        match (&self.explorer, &self.term) {
            (Some(ex), _) => !self.modified() && ex.owner.is_none(),
            (_, Some(term)) => term.exited && !self.keep,
            // A user's scratch with text stays unless marked ephemeral.
            (None, None) => {
                self.transient
                    || (self.path.is_none()
                        && !self.keep
                        && (self.nofile || self.ephemeral || self.text.len_chars() == 0))
            }
        }
    }

    pub fn line_count(&self) -> usize {
        self.text.len_lines()
    }

    /// Line `idx` without its trailing `\n` or `\r\n`; out of range gives "".
    pub fn line(&self, idx: usize) -> String {
        crate::core::text::line_without_eol(&self.text, idx)
    }

    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// The diagnostics for changing; counts as a change (`diag_rev`).
    pub fn diagnostics_mut(&mut self) -> &mut Vec<Diagnostic> {
        self.diag_rev = self.diag_rev.wrapping_add(1);
        &mut self.diagnostics
    }

    pub fn diag_rev(&self) -> u64 {
        self.diag_rev
    }

    pub fn modified(&self) -> bool {
        if self.nofile {
            return false;
        }
        match &self.pending {
            Some(_) if self.saved_in_pending => self.version != self.saved_version,
            Some(_) => true,
            None => self.history.current() != self.saved,
        }
    }

    pub fn display_name(&self) -> String {
        if let Some(term) = &self.term {
            return term.display_name();
        }
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .or_else(|| self.name.clone())
            .unwrap_or_else(|| "[scratch]".to_string())
    }

    /// Replaces the whole text outside history: nothing to undo, the
    /// buffer counts as saved, and the version moves on.
    pub fn set_text_untracked(&mut self, text: &str) {
        self.text = ropey::Rope::from_str(text);
        self.history = History::new();
        self.pending = None;
        self.saved = 0;
        self.saved_in_pending = false;
        self.version += 1;
        self.saved_version = self.version;
        self.syntax = None;
        self.lsp_sync = None;
        self.diagnostics_mut().clear();
        self.extmarks.clear_all();
        self.changelist = Default::default();
        self.snippet = None;
    }

    /// Clears undo/redo history and pending insert state (e.g. when a
    /// terminal prompt finishes or enters/leaves alternate screen).
    pub fn clear_history(&mut self) {
        self.history = History::new();
        self.pending = None;
        self.saved = 0;
        self.saved_version = self.version;
        self.saved_in_pending = false;
    }

    /// Apply `changes`. With `group == Some(w)` consecutive edits by `w` merge
    /// into one pending revision (an insert session); otherwise any pending
    /// group is committed first and this edit becomes its own revision.
    pub fn edit(
        &mut self,
        changes: ChangeSet,
        before: &Selection,
        after: &Selection,
        group: Option<WindowId>,
    ) {
        let inversion = changes.invert(&self.text);
        self.note_change(&changes);
        changes.apply(&mut self.text);
        self.changelist.push(&self.text, after.clone());
        if let (Some(w), Some(p)) = (group, self.pending.as_mut())
            && p.owner == w
        {
            let old = std::mem::take(&mut p.changes);
            p.changes = old.compose(changes);
            let old_inv = std::mem::take(&mut p.inversion);
            p.inversion = inversion.compose(old_inv);
            p.after = after.clone();
            return;
        }
        self.commit_pending();
        match group {
            Some(owner) => {
                self.pending = Some(Pending {
                    owner,
                    changes,
                    inversion,
                    before: before.clone(),
                    after: after.clone(),
                });
            }
            None => self
                .history
                .commit(changes, inversion, before.clone(), after.clone()),
        }
    }

    /// Applies `cs` outside history (a multibuffer following its files).
    pub fn apply_untracked(&mut self, cs: &ChangeSet) {
        self.note_change(cs);
        cs.apply(&mut self.text);
    }

    /// Records `cs`, which is about to be applied: the syntax trees, the
    /// version and the pending LSP sync all learn of it.
    fn note_change(&mut self, cs: &ChangeSet) {
        if let Some(syntax) = self.syntax.as_mut() {
            syntax.edit(&self.text, cs);
        }
        if !self.diagnostics.is_empty() {
            diagnostic::map(self.diagnostics_mut(), cs);
        }
        self.extmarks.map(cs);
        self.changelist.map(cs);
        if let Some(f) = self.folds.get_mut().indent.as_mut() {
            f.note(&self.text, cs, self.version);
        }
        if let Some(sn) = self.snippet.as_mut() {
            sn.map(cs);
        }
        self.version = self.version.wrapping_add(1);
        self.lsp_sync = Some(match self.lsp_sync.take() {
            Some((old, prev)) => (old, prev.compose(cs.clone())),
            None => (self.text.clone(), cs.clone()),
        });
    }

    /// The window whose insert session is pending, if any.
    pub fn pending_owner(&self) -> Option<WindowId> {
        self.pending.as_ref().map(|p| p.owner)
    }

    pub fn commit_pending(&mut self) {
        if let Some(p) = self.pending.take() {
            self.history
                .commit(p.changes, p.inversion, p.before, p.after);
            if self.saved_in_pending {
                // The saved text is this revision only if nothing was
                // typed after the write.
                self.saved = if self.version == self.saved_version {
                    self.history.current()
                } else {
                    usize::MAX
                };
                self.saved_in_pending = false;
            }
        }
    }

    /// Applies an undo/redo step; vim's changelist records those too.
    fn apply_step(&mut self, step: (ChangeSet, Selection)) -> (ChangeSet, Selection) {
        self.note_change(&step.0);
        step.0.apply(&mut self.text);
        self.changelist.push(&self.text, step.1.clone());
        step
    }

    pub fn undo(&mut self) -> Option<(ChangeSet, Selection)> {
        self.commit_pending();
        let step = self.history.undo()?;
        Some(self.apply_step(step))
    }

    pub fn redo(&mut self) -> Option<(ChangeSet, Selection)> {
        self.commit_pending();
        let step = self.history.redo()?;
        Some(self.apply_step(step))
    }

    pub fn earlier(&mut self, n: usize) -> Option<(ChangeSet, Selection)> {
        self.commit_pending();
        let step = self.history.earlier(n)?;
        Some(self.apply_step(step))
    }

    pub fn later(&mut self, n: usize) -> Option<(ChangeSet, Selection)> {
        self.commit_pending();
        let step = self.history.later(n)?;
        Some(self.apply_step(step))
    }

    /// What reloading from disk would change: the one span between the
    /// common prefix and suffix of the text and the file.
    pub fn reload_change(&self) -> Result<ReloadChange, OpenError> {
        let Some(new) = self.path.as_deref().map(read_file).transpose()?.flatten() else {
            return Ok(ReloadChange::Missing);
        };
        let new: Vec<char> = new.chars().collect();
        let len = self.text.len_chars();
        let prefix = self
            .text
            .chars()
            .zip(&new)
            .take_while(|(a, b)| a == *b)
            .count();
        let room = len.min(new.len()) - prefix;
        let suffix = self
            .text
            .chars_at(len)
            .reversed()
            .zip(new.iter().rev())
            .take(room)
            .take_while(|(a, b)| a == *b)
            .count();
        if prefix == len && prefix == new.len() {
            return Ok(ReloadChange::Unchanged);
        }
        let middle: String = new[prefix..new.len() - suffix].iter().collect();
        Ok(ReloadChange::Changed(ChangeSet::from_changes(
            len,
            [(prefix, len - suffix, Some(middle))],
        )))
    }

    /// The text now matches the file: the current revision is the saved
    /// one, and the line ending is detected again.
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn trim_history(&mut self, max_revisions: usize) {
        self.history.trim_to(max_revisions, &mut self.saved);
    }

    pub(crate) fn set_history(&mut self, history: History, saved: usize) {
        self.history = history;
        self.saved = saved;
        self.saved_in_pending = false;
    }

    pub(crate) fn history_for_save(&self) -> (&History, usize) {
        (&self.history, self.saved)
    }

    pub fn mark_saved(&mut self) {
        self.commit_pending();
        self.saved = self.history.current();
        self.saved_version = self.version;
        self.saved_in_pending = false;
        self.line_ending = detect_line_ending(&self.text);
        self.detected = detect_indent(&self.text);
        if let Some(m) = self.path.as_deref().and_then(file_meta) {
            self.disk_meta = Some(m);
        }
        self.disk_warned_meta = None;
    }

    /// Records that the text was just written to `path` (by `write` or
    /// through sudo).
    pub fn mark_written(&mut self, path: &Path) {
        self.path = Some(path.to_path_buf());
        // A pending insert session (maybe another window's) stays whole.
        self.saved_version = self.version;
        self.saved_in_pending = self.pending.is_some();
        if !self.saved_in_pending {
            self.saved = self.history.current();
        }
        self.save_count = self.save_count.wrapping_add(1);
        self.disk_meta = self.path.as_deref().and_then(file_meta);
        self.disk_warned_meta = None;
    }

    /// Atomically write the buffer; returns `(lines, bytes)`.
    pub fn write(&mut self, path: Option<&Path>) -> Result<(usize, usize), WriteError> {
        let candidate = match path {
            Some(p) => p.to_path_buf(),
            None => self.path.clone().ok_or(WriteError::NoPath)?,
        };

        // Write through symlinks, even to a dangling one's target.
        let target = write_target(&candidate);
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let name = target
            .file_name()
            .ok_or(WriteError::NoPath)?
            .to_string_lossy()
            .into_owned();
        let tmp = target.with_file_name(format!(".{name}.neo-{}.tmp", std::process::id()));
        self.write_atomic(&target, &tmp)?;
        self.mark_written(&candidate);
        let ends_nl =
            self.text.len_chars() > 0 && self.text.char(self.text.len_chars() - 1) == '\n';
        let lines = self.text.len_lines() - usize::from(ends_nl);
        Ok((lines, self.text.len_bytes()))
    }

    fn write_atomic(&self, target: &Path, tmp: &Path) -> std::io::Result<()> {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let meta = std::fs::metadata(target).ok();
        let mode = meta.as_ref().map_or(0o666, |m| m.permissions().mode());
        // create_new: never truncate a stale file; only a file we created is
        // cleaned up on failure.
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(tmp)?;
        let res = (|| {
            for chunk in self.text.chunks() {
                f.write_all(chunk.as_bytes())?;
            }
            if let Some(m) = &meta {
                keep_owner_and_xattrs(&f, target, m);
            }
            f.sync_all()?;
            if let Some(m) = &meta {
                std::fs::set_permissions(tmp, m.permissions())?;
            }
            std::fs::rename(tmp, target)
        })();
        if res.is_err() {
            let _ = std::fs::remove_file(tmp);
            return res;
        }
        // Make the rename itself durable; a failure here loses nothing.
        if let Some(dir) = target.parent().filter(|d| !d.as_os_str().is_empty())
            && let Ok(d) = std::fs::File::open(dir)
        {
            let _ = d.sync_all();
        }
        res
    }
}

/// The file's text; `None` when it doesn't exist.
fn read_file(path: &Path) -> Result<Option<String>, OpenError> {
    match std::fs::metadata(path) {
        Ok(meta) if meta.is_dir() => Err(OpenError::IsDirectory),
        Ok(meta) if !meta.is_file() => Err(OpenError::NotRegular),
        Ok(_) => {
            let bytes = std::fs::read(path)?;
            String::from_utf8(bytes)
                .map(Some)
                .map_err(|_| OpenError::InvalidUtf8)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The file a write to `path` replaces: the canonical path when it
/// exists, else `path` with its symlinks followed by hand, so a dangling
/// link's target is created rather than the link replaced.
pub(crate) fn write_target(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return c;
    }
    let mut p = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::symlink_metadata(&p) {
            Ok(m) if m.file_type().is_symlink() => {
                let Ok(t) = std::fs::read_link(&p) else { break };
                p = if t.is_absolute() {
                    t
                } else {
                    p.parent().unwrap_or(Path::new("/")).join(t)
                };
            }
            _ => break,
        }
    }
    p
}

/// Gives the new file `f` the replaced file's owner, group and extended
/// attributes, as far as allowed (a file we can't chown becomes ours).
fn keep_owner_and_xattrs(f: &std::fs::File, original: &Path, meta: &std::fs::Metadata) {
    use rustix::fs::{Gid, Uid, XattrFlags};
    use std::os::unix::fs::MetadataExt;
    let _ = rustix::fs::fchown(
        f,
        Some(Uid::from_raw(meta.uid())),
        Some(Gid::from_raw(meta.gid())),
    );
    let Ok(n) = rustix::fs::listxattr_query(original) else {
        return;
    };
    let mut names = vec![0u8; n];
    let Ok(n) = rustix::fs::listxattr(original, &mut names[..]) else {
        return;
    };
    for name in names[..n].split(|&b| b == 0).filter(|n| !n.is_empty()) {
        let Ok(name) = std::ffi::CString::new(name) else {
            continue;
        };
        let Ok(len) = rustix::fs::getxattr_query(original, name.as_c_str()) else {
            continue;
        };
        let mut value = vec![0u8; len];
        if let Ok(len) = rustix::fs::getxattr(original, name.as_c_str(), &mut value[..]) {
            let _ = rustix::fs::fsetxattr(f, name.as_c_str(), &value[..len], XattrFlags::empty());
        }
    }
}

/// The file's indentation, like vim-sleuth: tabs or spaces by which starts
/// more indented lines, and for spaces the most common step between a line
/// and a deeper next one (2, 3, 4 or 8), used for `indent_width` and
/// `tab_width`. Empty when the file has too little indentation to tell.
pub fn detect_indent(text: &ropey::Rope) -> OptionsLayer {
    const MAX_LINES: usize = 1000;
    let (mut tabs, mut spaces) = (0usize, 0usize);
    let mut steps = [0usize; 9];
    let mut prev: Option<usize> = None;
    for line in text.lines().take(MAX_LINES) {
        let mut chars = line.chars().peekable();
        let first = chars.peek().copied();
        let width = line.chars().take_while(|&c| c == ' ').count();
        let blank = line.chars().all(char::is_whitespace);
        if blank {
            continue;
        }
        match first {
            Some('\t') => {
                tabs += 1;
                prev = None;
                continue;
            }
            Some(' ') => spaces += 1,
            _ => {}
        }
        if let Some(p) = prev
            && width > p
            && let Some(n) = steps.get_mut(width - p)
        {
            *n += 1;
        }
        prev = Some(width);
    }
    let mut layer = OptionsLayer::default();
    if tabs + spaces < 3 {
        return layer;
    }
    if tabs > spaces {
        layer.expandtab = Some(false);
        return layer;
    }
    layer.expandtab = Some(true);
    // Prefer the larger of near-tied steps (a 4-space file has some 2-space
    // continuation lines, not the other way round).
    let best = [2, 3, 4, 8]
        .into_iter()
        .filter(|&w| steps[w] > 0)
        .max_by_key(|&w| (steps[w] * 10 / steps[2..].iter().sum::<usize>().max(1), w));
    if let Some(w) = best {
        layer.indent_width = Some(w);
        layer.tab_width = Some(w);
    }
    layer
}

fn detect_line_ending(text: &ropey::Rope) -> LineEnding {
    let mut prev_cr = false;
    for c in text.chars() {
        if c == '\n' {
            return if prev_cr {
                LineEnding::Crlf
            } else {
                LineEnding::Lf
            };
        }
        prev_cr = c == '\r';
    }
    LineEnding::Lf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_strips_line_endings() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.txt");
        std::fs::write(&p, "a\r\nb\n").unwrap();
        let buf = Buffer::open(BufferId(1), &p).unwrap();
        assert_eq!(buf.line(0), "a");
        assert_eq!(buf.line(1), "b");
        assert_eq!(buf.line(9), "");
    }

    #[test]
    fn open_missing_file_is_empty_with_path() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("missing.txt");
        let buf = Buffer::open(BufferId(1), &p).unwrap();
        assert_eq!(buf.path.as_deref(), Some(p.as_path()));
        assert_eq!(buf.text.len_chars(), 0);
    }

    #[test]
    fn open_directory_errors() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            Buffer::open(BufferId(1), dir.path()),
            Err(OpenError::IsDirectory)
        ));
    }

    #[test]
    fn open_invalid_utf8_errors() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("bin");
        std::fs::write(&p, [0xff, 0xfe]).unwrap();
        assert!(matches!(
            Buffer::open(BufferId(1), &p),
            Err(OpenError::InvalidUtf8)
        ));
    }

    #[test]
    fn scratch_has_one_empty_line() {
        let b = Buffer::scratch(BufferId(2));
        assert!(b.path.is_none());
        assert_eq!(b.line_count(), 1);
        assert_eq!(b.line(0), "");
    }

    #[test]
    fn open_rejects_fifo_without_blocking() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("pipe");
        rustix::fs::mknodat(
            rustix::fs::CWD,
            &p,
            rustix::fs::FileType::Fifo,
            rustix::fs::Mode::from_raw_mode(0o600),
            0,
        )
        .unwrap();
        assert!(matches!(
            Buffer::open(BufferId(1), &p),
            Err(OpenError::NotRegular)
        ));
    }

    fn sel0() -> Selection {
        Selection::single(crate::core::selection::Range::new(0, 0))
    }

    fn ins(len: usize, at: usize, s: &str) -> ChangeSet {
        ChangeSet::from_changes(len, [(at, at, Some(s.to_string()))])
    }

    fn open_with(content: &str) -> (tempfile::TempDir, PathBuf, Buffer) {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f.txt");
        std::fs::write(&p, content).unwrap();
        let b = Buffer::open(BufferId(1), &p).unwrap();
        (dir, p, b)
    }

    #[test]
    fn detects_crlf() {
        let (_d, _p, b) = open_with("a\r\nb");
        assert_eq!(b.line_ending, LineEnding::Crlf);
        let (_d, _p, b) = open_with("a\nb\r\n");
        assert_eq!(b.line_ending, LineEnding::Lf);
    }

    #[test]
    fn edit_marks_modified_and_undo_clears() {
        let mut b = Buffer::scratch(BufferId(1));
        let s = sel0();
        b.edit(ins(0, 0, "a"), &s, &s, None);
        assert!(b.modified());
        b.undo().unwrap();
        assert!(!b.modified());
        assert_eq!(b.text.to_string(), "");
    }

    #[test]
    fn insert_group_is_one_revision() {
        let mut b = Buffer::scratch(BufferId(1));
        let s = sel0();
        b.edit(ins(0, 0, "a"), &s, &s, Some(WindowId(1)));
        b.edit(ins(1, 1, "b"), &s, &s, Some(WindowId(1)));
        assert!(b.modified());
        b.commit_pending();
        b.undo();
        assert_eq!(b.text.to_string(), "");
    }

    #[test]
    fn write_through_dangling_symlink_creates_target() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink("sub/real.txt", &link).unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        let mut b = Buffer::open(BufferId(1), &link).unwrap();
        b.edit(ins(0, 0, "hi"), &sel0(), &sel0(), None);
        b.write(None).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("sub/real.txt")).unwrap(),
            "hi"
        );
    }

    #[test]
    fn write_keeps_owner_and_xattrs() {
        use std::os::unix::fs::MetadataExt;
        let (_d, p, mut b) = open_with("x");
        let xattr = rustix::fs::setxattr(&p, "user.neo", b"kept", rustix::fs::XattrFlags::empty());
        let before = std::fs::metadata(&p).unwrap();
        b.edit(ins(1, 1, "y"), &sel0(), &sel0(), None);
        b.write(None).unwrap();
        let after = std::fs::metadata(&p).unwrap();
        assert_eq!((after.uid(), after.gid()), (before.uid(), before.gid()));
        if xattr.is_ok() {
            let mut v = [0u8; 8];
            let n = rustix::fs::getxattr(&p, "user.neo", &mut v[..]).unwrap();
            assert_eq!(&v[..n], b"kept");
        } else {
            eprintln!("note: filesystem refuses user xattrs; xattr copy not checked");
        }
    }

    #[test]
    fn write_keeps_a_pending_group_whole() {
        let (_d, p, mut b) = open_with("");
        let s = sel0();
        let w1 = Some(WindowId(1));
        b.edit(ins(0, 0, "a"), &s, &s, w1);
        b.write(None).unwrap();
        assert_eq!(b.pending_owner(), Some(WindowId(1)));
        assert!(!b.modified());
        b.edit(ins(1, 1, "b"), &s, &s, w1);
        assert!(b.modified());
        b.commit_pending();
        assert!(b.modified());
        // One revision: one undo removes both chars, and the disk ("a")
        // matches no revision, so it stays modified.
        b.undo();
        assert_eq!(b.text.to_string(), "");
        assert!(b.modified());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a");
    }

    #[test]
    fn write_at_the_end_of_a_group_is_clean_after_commit() {
        let (_d, _p, mut b) = open_with("");
        let s = sel0();
        b.edit(ins(0, 0, "a"), &s, &s, Some(WindowId(1)));
        b.write(None).unwrap();
        b.commit_pending();
        assert!(!b.modified());
        b.undo();
        assert!(b.modified());
        b.redo();
        assert!(!b.modified());
    }

    #[test]
    fn other_window_edit_flushes_group() {
        let mut b = Buffer::scratch(BufferId(1));
        let s = sel0();
        b.edit(ins(0, 0, "a"), &s, &s, Some(WindowId(1)));
        b.edit(ins(1, 1, "Z"), &s, &s, None);
        b.undo();
        assert_eq!(b.text.to_string(), "a");
        b.undo();
        assert_eq!(b.text.to_string(), "");
    }

    #[test]
    fn write_preserves_crlf_and_clears_modified() {
        let (_d, p, mut b) = open_with("a\r\nb\r\n");
        let s = sel0();
        b.edit(ins(b.text.len_chars(), 0, "x"), &s, &s, None);
        b.write(None).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"xa\r\nb\r\n");
        assert!(!b.modified());
    }

    #[test]
    fn write_failure_keeps_original() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let p = sub.join("f.txt");
        std::fs::write(&p, "orig").unwrap();
        let mut b = Buffer::open(BufferId(1), &p).unwrap();
        let s = sel0();
        b.edit(ins(4, 0, "x"), &s, &s, None);
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o500)).unwrap();
        let res = b.write(None);
        std::fs::set_permissions(&sub, std::fs::Permissions::from_mode(0o700)).unwrap();
        if !rustix::process::geteuid().is_root() {
            assert!(res.is_err());
            assert_eq!(std::fs::read(&p).unwrap(), b"orig");
            assert!(b.modified());
        }
        let leftovers = std::fs::read_dir(&sub).unwrap().count();
        if res.is_err() {
            assert_eq!(leftovers, 1);
        }
    }

    #[test]
    fn write_scratch_needs_path() {
        assert!(matches!(
            Buffer::scratch(BufferId(1)).write(None),
            Err(WriteError::NoPath)
        ));
    }

    #[test]
    fn write_reports_lines_and_bytes() {
        let (_d, p, mut b) = open_with("ab\ncd\n");
        assert_eq!(b.write(Some(&p)).unwrap(), (2, 6));
    }

    #[test]
    fn write_keeps_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, p, mut b) = open_with("a");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o640)).unwrap();
        b.write(None).unwrap();
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o640);
    }

    #[test]
    fn write_through_symlink_keeps_link() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.txt");
        let link = dir.path().join("link.txt");
        std::fs::write(&real, "old").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut b = Buffer::open(BufferId(1), &link).unwrap();
        let s = sel0();
        b.edit(ins(3, 3, "!"), &s, &s, None);
        b.write(None).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "old!");
        assert_eq!(b.path.as_deref(), Some(link.as_path()));
    }

    #[test]
    fn failed_write_keeps_path_and_modified() {
        let dir = tempfile::tempdir().unwrap();
        let mut b = Buffer::scratch(BufferId(1));
        let s = sel0();
        b.edit(ins(0, 0, "a"), &s, &s, None);
        let blocker = dir.path().join("blocker");
        std::fs::write(&blocker, "").unwrap();
        let bad = blocker.join("x");
        assert!(b.write(Some(&bad)).is_err());
        assert!(b.path.is_none());
        assert!(b.modified());
        assert!(blocker.is_file());

        let nested = dir.path().join("a").join("b").join("c.txt");
        b.write(Some(&nested)).unwrap();
        assert_eq!(std::fs::read_to_string(&nested).unwrap(), "a");
        assert!(!b.modified());
    }

    #[test]
    fn write_keeps_private_mode() {
        use std::os::unix::fs::PermissionsExt;
        let (_d, p, mut b) = open_with("a");
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        b.write(None).unwrap();
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn write_does_not_clobber_stale_temp() {
        let (d, p, mut b) = open_with("a");
        let tmp = d
            .path()
            .join(format!(".f.txt.neo-{}.tmp", std::process::id()));
        std::fs::write(&tmp, "stale").unwrap();
        assert!(b.write(None).is_err());
        assert_eq!(std::fs::read_to_string(&tmp).unwrap(), "stale");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a");
    }

    #[test]
    fn detects_indentation() {
        let d = |t: &str| detect_indent(&ropey::Rope::from_str(t));
        let two = d("a {\n  b {\n    c\n  }\n  d\n}\n");
        assert_eq!(
            (two.expandtab, two.indent_width, two.tab_width),
            (Some(true), Some(2), Some(2))
        );
        let four = d("def f():\n    if x:\n        y(1,\n          2)\n    z\n    w\n");
        assert_eq!(four.indent_width, Some(4));
        let tabs = d("a\n\tb\n\t\tc\n\td\n");
        assert_eq!((tabs.expandtab, tabs.indent_width), (Some(false), None));
        assert!(d("no\nindent\nhere\n").is_empty());
    }
}
