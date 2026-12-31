use std::path::{Path, PathBuf};

use ropey::Rope;
use serde::{Deserialize, Serialize};

use crate::core::buffer::{LineEnding, OpenError, ReloadChange};
use crate::core::changeset::ChangeSet;
use crate::core::edit;
use crate::core::ids::{BufferId, PaneId, WindowId};
use crate::core::keyparse::{key_name, parse_keys};
use crate::core::layout::{Axis, Direction, Rect};
use crate::core::mode::Mode;
use crate::core::motion::{Motion, apply_motion, apply_vertical, cursor_cols, matching_bracket};
use crate::core::multi_buffers::MultiHist;
use crate::core::options::Options;
use crate::core::prompt::{Prompt, PromptKind, RegexOp};
use crate::core::search::{find, matches_in};
use crate::core::select;
use crate::core::selection::{Range, Selection};
use crate::core::session::{Closing, FLASH_LABELS, Flash, FlashMatch, Session, Window};
use crate::core::shell::ShellOp;
use crate::core::text::{crlf_safe, first_non_ws, line_end};
use crate::lua::LuaCall;

/// Upper bound on how often a count repeats a paste or indent.
const MAX_EDIT_REPEAT: usize = 10_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InsertPos {
    Before,
    After,
    LineStart,
    LineEnd,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    SplitPane(Axis),
    ClosePane {
        force: bool,
    },
    FocusPane(Direction),
    /// Exchanges the focused pane with its neighbor; focus follows it.
    SwapPane(Direction),
    /// Grows the focused pane along the axis by `count × n` cells.
    ResizePane(Axis, i32),
    EqualizePanes,
    /// `alt-k` (Insert): shows or hides LSP signature help.
    ToggleSignature,
    /// `:cd [dir]`: sets the space root (home without an argument).
    ChangeDir(Option<PathBuf>),
    /// `:pwd`: shows the space root.
    Pwd,
    /// `:version`: shows the current version.
    Version,
    /// `:move`: moves the focused buffer's file (servers told).
    MoveFile(PathBuf),
    /// `] ]` / `[ [`: the next or previous highlighted LSP reference.
    GotoReference(bool),
    /// Clears the window's toasts.
    DismissToasts,
    /// Pins or unpins the focused buffer's bufferline tab.
    TogglePin,
    /// Moves the focused buffer's tab by `count × n` places.
    MoveTab(isize),
    /// Toggles showing the focused tiled pane alone.
    ZoomPane,
    ScrollLines(isize),
    ScrollHalfPage {
        down: bool,
    },
    /// A full page, the cursor moving with it.
    ScrollPage {
        down: bool,
    },
    /// `zz`/`zt`/`zb`: scroll so the cursor's line is centred, at the top
    /// or at the bottom.
    AlignView(Align),
    /// `za`/`zc`/`zo`/`zC`/`zO`/`zM`/`zR`: fold operations.
    Fold(FoldOp),
    /// `alt-o`/`alt-i`/`alt-n`/`alt-p`: each selection moved over the
    /// syntax tree.
    SelectNode(NodeOp),
    /// `gt`/`gc`/`gb`: the cursor to the top, middle or bottom visible line.
    GotoWindow(Align),
    /// `G`: go to absolute line `count`, or the last line without a count.
    GotoLine,
    /// `X`: selections grown to whole lines.
    ExtendToLineBounds,
    /// `alt-x`: selections shrunk to the whole lines inside them.
    ShrinkToLineBounds,
    /// `ctrl-a`/`ctrl-x`: the number at or after each cursor, plus this
    /// (times the count).
    Increment(i64),
    /// `ctrl-s`: record the position in the jumplist.
    SaveSelection,
    /// In a multibuffer: the file of the excerpt under the cursor, at the
    /// same place.
    OpenExcerpt,
    /// `gn`/`gp`, `:bnext`/`:bprev`: the next/previous buffer of the
    /// space in the focused pane.
    CycleBuffer {
        forward: bool,
    },
    /// `)`/`(`: the next/previous selection becomes primary.
    RotatePrimary {
        forward: bool,
    },
    /// `mm`: each cursor to the bracket matching the one under it.
    MatchBracket,
    /// `alt-.`: the last `f`/`t`/`F`/`T` again.
    RepeatFind,
    /// `ga`: the pane's previously shown buffer.
    GotoPreviousBuffer,
    /// `alt-:`: every selection faces forward.
    EnsureForward,
    /// `alt-d`: delete without yanking.
    DeleteNoYank,
    /// `alt-c`: change without yanking.
    ChangeNoYank,
    /// `Q`: start recording a macro (into the register, `@` by default),
    /// or stop.
    RecordMacro,
    /// `q`: replay a macro (count times).
    ReplayMacro,
    /// `.`: repeat the last change. A count replaces the change's own, or
    /// repeats one that had none.
    RepeatChange,
    /// Insert `ctrl-w`.
    DeleteWordBackward,
    /// Insert `ctrl-u`.
    DeleteToLineStart,
    /// Insert `ctrl-k`.
    DeleteToLineEnd,
    OpenFile {
        path: PathBuf,
        force: bool,
    },
    DeleteBuffer {
        target: Option<String>,
        force: bool,
    },
    CloseWindow {
        force: bool,
    },
    CloseSpace {
        force: bool,
    },
    /// `:space <name-or-path>` / `:workspace <name-or-path>`.
    SwitchSpace(String),
    /// `:connect <host> [session]`.
    ConnectRemote {
        target: String,
        session: Option<String>,
        command: Option<String>,
    },
    /// `:disconnect <name>`.
    DisconnectRemote(String),
    RefreshRemotes,
    Detach,
    /// `:kill-server`: stops the session server (refuses unsaved buffers unless forced).
    KillServer {
        force: bool,
    },
    /// `:restart`: stops the server after saving the session snapshot
    /// (unsaved text included); each local client re-runs `neo`, which
    /// starts a fresh server and reattaches to its space.
    RestartServer,
    ReloadConfig,
    /// Calls the Lua function registered at this index, passing the count.
    CallLua(usize),
    /// A custom action (`neo.api.add_action`), looked up by name when run,
    /// so a `config.toml` key can name one that `init.lua` defines.
    Custom(String),
    /// Runs a Lua chunk (`:lua <code>`).
    EvalLua(String),
    /// `:Name args` with a capitalised name no built-in claims: the Lua
    /// plugin manager (`neo.plugins`) dispatches it to a plugin command.
    PluginCommand {
        name: String,
        args: String,
    },
    SetOption {
        name: String,
        value: String,
    },
    Write {
        path: Option<PathBuf>,
    },
    /// `:w --no-format` / `:write-raw`: write immediately without LSP format-on-save.
    WriteRaw {
        path: Option<PathBuf>,
    },
    WriteQuit {
        force: bool,
    },
    /// `:write-all`: every modified buffer with a path.
    WriteAll,
    /// `:enew`: replace focused pane's buffer with a fresh scratch buffer.
    NewBuffer {
        force: bool,
    },
    /// `:reload`: the focused buffer from its file.
    Reload {
        force: bool,
    },
    /// `:reload-all`: every buffer with a path (modified ones only when
    /// forced).
    ReloadAll {
        force: bool,
    },
    Move(Motion),
    EnterInsert(InsertPos),
    OpenLine {
        below: bool,
    },
    ExitInsert,
    ToggleExtend,
    InsertChar(char),
    InsertNewline,
    InsertTab,
    DeleteBackward,
    DeleteForward,
    Delete,
    Change,
    Yank,
    Paste {
        before: bool,
    },
    /// Insert-mode / explicit clipboard paste from register `+`.
    PasteClipboard,
    Replace(char),
    Indent,
    Unindent,
    Undo,
    Redo,
    Earlier(usize),
    Later(usize),
    SelectAll,
    SelectLine,
    CollapseSelection,
    FlipSelection,
    KeepPrimary,
    RemovePrimary,
    CopySelectionBelow,
    Search {
        pattern: String,
        forward: bool,
    },
    SearchNext,
    SearchPrev,
    SearchSelection,
    /// `:noh`: stop highlighting register `/` matches.
    ClearSearchHighlight,
    /// `?` / `ctrl-?`: the which-key popup for the current context, or for
    /// every mode.
    WhichKey {
        all: bool,
    },
    /// `tab`: enter freeze mode (every selection frozen, the primary moves
    /// on alone), or, already frozen, add the live selections to the frozen.
    Freeze,
    /// Leave freeze mode: drop the live selections, the frozen come back.
    Unfreeze,
    /// Normal-mode `esc`: `Unfreeze` when frozen, else `ClearSearchHighlight`.
    NormalEscape,
    /// Edit the focused item buffer's query in the filter prompt.
    FilterItems,
    /// Explorer `enter`: opens the selected files, else folds or unfolds
    /// the selected directories.
    ExplorerOpen,
    /// Explorer `alt-enter`: the selected files, whole, in a multibuffer.
    ExplorerMultibuffer,
    /// The explorer's root moves up a directory.
    ExplorerParent,
    ExplorerToggleHidden,
    ExplorerToggleIgnored,
    /// The explorer's filter switches between fuzzy and regex.
    ExplorerToggleRegex,
    /// Single-directory chains on one line, or not.
    ExplorerToggleCollapse,
    /// The explorer's preview off, or back on.
    ExplorerTogglePreview,
    OpenPrompt(PromptKind),
    /// `ctrl-b`: back to where the last long jump left.
    JumpBackward,
    /// `` ` `` + name: saves the selections as a mark (and a jump);
    /// `` ` ` `` only records a jump.
    SetMark(char),
    /// `'` + name: restores a mark's selections, recording a jump.
    GotoMark(char),
    /// `' '`: swaps the current position with where the last jump left
    /// (the jumplist is untouched).
    JumpAlternate,
    /// `ctrl-f`: forward again after `JumpBackward`.
    JumpForward,
    /// `g;` / `g,`: to an older / newer entry of the buffer's changelist.
    GotoChange {
        older: bool,
    },
    /// Asks a language server where the symbol at the cursor is defined
    /// (declared, typed, implemented) and goes there.
    LspGoto(crate::lsp::GotoKind),
    /// Shows a language server's hover docs for the cursor.
    Hover,
    /// `:format`: a language server formats the buffer.
    Format,
    /// `|`, `alt-|`, `!`, `alt-!` or `:sh` once the command is entered.
    Shell {
        op: ShellOp,
        cmd: String,
    },
    /// `s`/`S`/`K`/`alt-K` once the regex is entered (empty: the `/`
    /// register).
    SelectRegex {
        op: RegexOp,
        pattern: String,
    },
    /// `:[%]s/pat/repl/[flags]`.
    Substitute(crate::core::substitute::Subst),
    /// `alt-s`: each selection split into its lines.
    SplitLines,
    /// `J`: join the lines of each selection.
    JoinLines,
    /// `~`, `g u`, `g U` / `` alt-` ``.
    ChangeCase(Case),
    /// `_`: selections without surrounding whitespace.
    TrimSelections,
    /// `&`: align selections vertically by inserting spaces.
    AlignSelections,
    /// `R`: selections replaced by the register's values.
    ReplaceWithYanked,
    /// `=`: a language server formats the selection.
    FormatSelections,
    /// `ctrl-x` in Insert mode: ask for completions now.
    Complete,
    /// `space r`: prompts for a new name for the symbol under the cursor.
    RenamePrompt,
    /// Renames the symbol under the cursor everywhere (`:rename <name>`).
    LspRename(String),
    /// Prompts for a new name for the current space (`rename_space`).
    RenameSpacePrompt,
    /// Renames the current space; `None` restores the default name
    /// derived from its root (`:rename-space [name]`).
    RenameSpace(Option<String>),
    /// Names the focused terminal buffer; `None` restores the default
    /// `<cwd>: <process>` name (`:rename-terminal [name]`).
    RenameTerminal(Option<String>),
    /// `space a`: the language servers' code actions for the selection.
    CodeAction,
    /// `space h`: selects every reference to the symbol in the buffer.
    SelectReferences,
    /// Selects a diagnostic (next, previous, first, last).
    GotoDiagnostic(crate::core::diagnostic::DiagJump),
    /// `:lsp-info`
    LspInfo,
    /// `:inspect`: highlight captures at the cursor, in a popup.
    Inspect {
        tree: bool,
    },
    /// `:edit-query`: open the buffer language's `highlights.scm`.
    EditQuery,
    /// `:lsp-stop [name]`
    LspStop(Option<String>),
    /// `:lsp-restart [name]`
    LspRestart(Option<String>),
    /// `:term [cmd]` / `:terminal [cmd]`
    OpenTerminal {
        cmd: Option<String>,
        force: bool,
    },
    /// Terminal Normal-mode `enter`: flush draft or send `\r`.
    TerminalEnter,
    /// Terminal Normal-mode `ctrl-c`: discard draft and send `\x03`.
    TerminalInterrupt,
    /// `[ p` / `] p`: jump to previous/next shell prompt.
    TerminalGotoPrompt {
        next: bool,
    },
    /// `[ o` / `] o`: jump to previous/next command output.
    TerminalGotoOutput {
        next: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Top,
    Center,
    Bottom,
}

/// A `z*` fold operation (`za` toggle … `zR` open all).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FoldOp {
    Toggle,
    Close,
    Open,
    CloseSubtree,
    OpenSubtree,
    CloseAll,
    OpenAll,
    /// `zm`: close the deepest open level.
    More,
    /// `zr`: open the shallowest closed level.
    Less,
}

/// A syntax-tree selection move (Helix's `expand_selection` …).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeOp {
    /// The smallest node strictly containing the selection.
    Expand,
    /// Back through the expand history, else the first named child.
    Shrink,
    /// The next named sibling.
    Next,
    /// The previous named sibling.
    Prev,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Case {
    Switch,
    Lower,
    Upper,
}

#[derive(thiserror::Error, Debug)]
pub enum ActionError {
    #[error("no such window")]
    NoSuchWindow,
    #[error("open failed: {0}")]
    Open(#[from] OpenError),
    #[error("{0}")]
    Failed(String),
}

fn failed(msg: impl Into<String>) -> ActionError {
    ActionError::Failed(msg.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ctx {
    pub count: usize,
    pub register: char,
    pub has_count: bool,
}

impl Default for Ctx {
    fn default() -> Ctx {
        Ctx {
            count: 1,
            register: '"',
            has_count: false,
        }
    }
}

impl Window {
    /// The panes' area: the whole window but the global statusline's row (row 0).
    pub fn area(&self) -> Rect {
        let top = u16::from(self.global_statusline() && self.height > 0);
        Rect {
            x: 0,
            y: top,
            width: self.width,
            height: self.height - top,
        }
    }

    /// The row the prompt and messages draw on while there is one: the
    /// window's bottom row, drawn over the panes so the layout never moves.
    pub fn message_row(&self) -> u16 {
        self.height.saturating_sub(1)
    }

    /// Whether one statusline spans the top row.
    pub fn global_statusline(&self) -> bool {
        self.options.statusline && !self.options.pane_statusline
    }
}
/// Snapshot of what editing actions read from the focused pane.
pub(crate) struct View {
    pub(crate) text: Rope,
    pub(crate) sel: Selection,
    pub(crate) mode: Mode,
    pub(crate) le: LineEnding,
}

enum Hist {
    Undo,
    Redo,
    Earlier,
    Later,
}

impl Session {
    pub fn apply(&mut self, w: WindowId, action: Action) -> Result<(), ActionError> {
        self.apply_with(w, action, Ctx::default())
    }

    pub fn apply_with(&mut self, w: WindowId, action: Action, ctx: Ctx) -> Result<(), ActionError> {
        // Scroll actions position the viewport first and pull the cursor
        // into it, so they must not be undone by cursor-follows-scroll.
        let follow = !matches!(
            action,
            Action::ScrollLines(_)
                | Action::ScrollHalfPage { .. }
                | Action::ScrollPage { .. }
                | Action::AlignView(_)
        );
        let sw = self.window_switches.len();
        let result = self.dispatch(w, action, ctx);
        let w = self.window_after(w, sw);
        if follow && self.window(w).is_some() {
            self.ensure_cursor_visible(w);
        }
        result
    }

    fn dispatch(&mut self, w: WindowId, action: Action, ctx: Ctx) -> Result<(), ActionError> {
        let win = self.window(w).ok_or(ActionError::NoSuchWindow)?;
        let (focus, area, space) = (win.focus, self.window_area(w), win.space);
        let count = ctx.count.max(1);
        match action {
            Action::SplitPane(axis) => {
                let pane = self.pane(focus).expect("focused pane exists");
                let (buffer, scroll, hscroll, selection, jumps) = (
                    pane.buffer,
                    pane.scroll,
                    pane.hscroll,
                    pane.selection.clone(),
                    pane.jumps.clone(),
                );
                let new = self.new_pane(buffer);
                let p = self.pane_mut(new).expect("new pane exists");
                p.scroll = scroll;
                p.hscroll = hscroll;
                p.selection = selection;
                p.jumps = jumps;
                let win = self.window_mut(w).expect("window exists");
                win.layout.split(focus, new, axis);
                self.focus_pane(w, new);
            }
            Action::ClosePane { force } => {
                let panel = win.layout.panel_of(focus);
                // Quitting the last pane detaches, like tmux: the window,
                // its layout and its terminals stay for the next `neo`.
                if panel.is_none() && win.layout.tiled_panes().len() <= 1 {
                    self.detach(w);
                    return Ok(());
                }
                if !force
                    && self.check_unsaved_or_confirm(
                        w,
                        Closing::Pane(w, focus),
                        Action::ClosePane { force: true },
                    )?
                {
                    return Ok(());
                }
                // A panel is one unit: closing any of its panes closes it.
                if let Some(id) = panel {
                    self.close_panel(w, id);
                    return Ok(());
                }
                let closed_buf = self.pane(focus).map(|p| p.buffer);
                let win = self.window_mut(w).expect("window exists");
                // Focus moves to the previous pane.
                let siblings = win.layout.tiled_panes();
                let idx = siblings.iter().position(|p| *p == focus).unwrap_or(0);
                if win.layout.remove(focus) {
                    let remaining = win.layout.tiled_panes();
                    let next = remaining[idx.saturating_sub(1).min(remaining.len() - 1)];
                    self.focus_pane(w, next);
                    self.drop_pane(focus);
                }
                if force
                    && let Some(buf) = closed_buf
                    && self.buffer(buf).is_some_and(|b| b.term.is_some())
                    && !self.buffer_shown(buf)
                {
                    self.remove_buffer(buf);
                }
            }
            Action::FocusPane(dir) => {
                let zoomed = win.layout.zoomed().is_some();
                let win = self.window_mut(w).expect("window exists");
                win.layout.set_zoom(None);
                match win.layout.neighbor(area, focus, dir) {
                    Some(next) => self.focus_pane(w, next),
                    None if zoomed => win.layout.set_zoom(Some(focus)),
                    None => {}
                }
            }
            Action::SwapPane(dir) => {
                let win = self.window_mut(w).expect("window exists");
                win.layout.set_zoom(None);
                if let Some(next) = win.layout.neighbor(area, focus, dir) {
                    win.layout.swap(focus, next);
                }
            }
            Action::ResizePane(axis, n) => {
                let cells = n.saturating_mul(count.min(i32::MAX as usize) as i32);
                let win = self.window_mut(w).expect("window exists");
                if !win.layout.resize(area, focus, axis, cells) {
                    self.set_message(w, "no split to resize", false);
                }
            }
            Action::TogglePin => self.toggle_pin(w),
            Action::DismissToasts => self.dismiss_toasts(w),
            Action::ToggleSignature => self.signature_toggle(w).map_err(ActionError::Failed)?,
            Action::ChangeDir(dir) => {
                let dir = dir
                    .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
                    .ok_or_else(|| failed("cd: no HOME".to_string()))?;
                let dir = self.resolve_path(w, &dir);
                if !dir.is_dir() {
                    return Err(failed(format!("cd: not a directory: {}", dir.display())));
                }
                let sp = self.window(w).ok_or(ActionError::NoSuchWindow)?.space;
                if let Some(space) = self.spaces.get_mut(&sp) {
                    space.root = dir.clone();
                }
                self.space_refresh_git(sp);
                self.set_message(w, dir.display().to_string(), false);
            }
            Action::Pwd => {
                let root = self.resolve_path(w, Path::new("."));
                self.set_message(w, root.display().to_string(), false);
            }
            Action::Version => {
                self.set_message(
                    w,
                    format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION")),
                    false,
                );
            }
            Action::MoveFile(to) => self.move_file(w, &to).map_err(ActionError::Failed)?,
            Action::GotoReference(fwd) => {
                self.goto_reference(w, fwd).map_err(ActionError::Failed)?
            }
            Action::MoveTab(n) => self.move_tab(w, n.saturating_mul(count as isize)),
            Action::EqualizePanes => {
                self.window_mut(w).expect("window exists").layout.equalize();
            }
            Action::ZoomPane => {
                let win = self.window_mut(w).expect("window exists");
                let next = match win.layout.zoomed() {
                    Some(_) => None,
                    None => Some(focus),
                };
                win.layout.set_zoom(next);
                if next.is_some() && win.layout.zoomed().is_none() {
                    self.set_message(w, "zoom: only tiled panes zoom", false);
                }
            }
            Action::ScrollLines(n) => {
                let Some(u) = self.focused_viewport(w).map(|vp| {
                    vp.drive(crate::core::viewport::ViewIntent::Scroll {
                        delta: crate::core::viewport::ScrollDelta::Rows(n),
                        cursor: crate::core::viewport::ScrollCursor::IntoBand,
                    })
                }) else {
                    return Ok(());
                };
                self.apply_view_update(w, focus, u);
            }
            Action::ScrollHalfPage { down } => {
                let k = if down { 1 } else { -1 };
                self.scroll_page(w, focus, crate::core::viewport::ScrollDelta::HalfPage(k));
            }
            Action::ScrollPage { down } => {
                let k = count as isize;
                let k = if down { k } else { -k };
                self.scroll_page(w, focus, crate::core::viewport::ScrollDelta::Page(k));
                self.ensure_cursor_visible(w);
            }
            Action::AlignView(align) => {
                let Some(u) = self
                    .focused_viewport(w)
                    .map(|vp| vp.drive(crate::core::viewport::ViewIntent::Align(align)))
                else {
                    return Ok(());
                };
                self.apply_view_update(w, focus, u);
            }
            Action::SelectNode(op) => self.select_node(w, op, count)?,
            Action::Fold(op) => self.fold_op(w, op).map_err(failed)?,
            Action::GotoWindow(align) => {
                let Some(u) = self
                    .focused_viewport(w)
                    .map(|vp| vp.drive(crate::core::viewport::ViewIntent::GotoWindow(align)))
                else {
                    return Ok(());
                };
                self.apply_view_update(w, focus, u);
            }
            Action::ExtendToLineBounds => {
                let v = self.view(w);
                let sel = match self.term_cmd_start(w).filter(|&cs| cs > 0) {
                    Some(cs) => edit::extend_to_line_bounds_in_bounds(&v.text, &v.sel, cs),
                    None => edit::extend_to_line_bounds(&v.text, &v.sel),
                };
                self.set_selection(w, sel);
            }
            Action::ShrinkToLineBounds => {
                let v = self.view(w);
                self.set_selection(w, edit::shrink_to_line_bounds(&v.text, &v.sel));
            }
            Action::Increment(n) => {
                let v = self.view(w);
                let delta = n.saturating_mul(count as i64);
                let (cs, after) = edit::increment(&v.text, &v.sel, delta)
                    .ok_or_else(|| failed("no number to change"))?;
                self.edit(w, cs, after, None);
            }
            Action::SaveSelection => self.push_jump(w),
            Action::OpenExcerpt => {
                let (buf, sel) = self
                    .excerpt_target(w)
                    .ok_or_else(|| failed("not a multibuffer"))?;
                self.push_jump(w);
                self.go_to(w, buf, sel);
                self.ensure_cursor_visible(w);
            }
            Action::CycleBuffer { forward } => {
                let buf = self.focused_buffer(w);
                // The bufferline's tab order (unlisted buffers, like the
                // toggle terminal, have no tab and are skipped).
                let list = self.tab_buffers(w);
                if list.iter().all(|b| *b == buf) {
                    return Err(failed("no other buffer"));
                }
                let n = list.len();
                let next = match list.iter().position(|b| *b == buf) {
                    Some(i) if forward => list[(i + count) % n],
                    Some(i) => list[(i + n - count % n) % n],
                    None => list[0],
                };
                if next != buf {
                    self.maybe_autowrite(w, buf)?;
                }
                self.push_jump(w);
                self.show_buffer(w, next);
            }
            Action::RotatePrimary { forward } => {
                let sel = self.view(w).sel;
                let n = sel.ranges().len();
                let i = sel.primary_index();
                let k = count % n;
                let j = if forward {
                    (i + k) % n
                } else {
                    (i + n - k) % n
                };
                self.set_selection(w, Selection::new(sel.ranges().to_vec(), j));
            }
            Action::MatchBracket => {
                let v = self.view(w);
                let len = v.text.len_chars();
                let extend = v.mode == Mode::Extend;
                let mut any = false;
                let sel = v
                    .sel
                    .transform(|r| match matching_bracket(&v.text, r.cursor()) {
                        Some(m) => {
                            any = true;
                            r.put_cursor(m, len, extend)
                        }
                        None => r,
                    });
                if !any {
                    return Err(failed("no bracket pair under the cursor"));
                }
                self.set_selection(w, sel);
            }
            Action::RepeatFind => {
                let m = self
                    .window(w)
                    .and_then(|x| x.last_find)
                    .ok_or_else(|| failed("no find to repeat"))?;
                self.do_move(w, m, count);
            }
            Action::GotoPreviousBuffer => {
                let prev = self
                    .pane(focus)
                    .and_then(|p| p.previous)
                    .filter(|b| self.buffer(*b).is_some())
                    .ok_or_else(|| failed("no previous buffer"))?;
                let cur = self.focused_buffer(w);
                if prev != cur {
                    self.maybe_autowrite(w, cur)?;
                }
                self.push_jump(w);
                self.show_buffer(w, prev);
            }
            Action::EnsureForward => {
                let sel = self.view(w).sel.transform(|r| Range::new(r.from(), r.to()));
                self.set_selection(w, sel);
            }
            Action::DeleteNoYank => {
                return self.dispatch(
                    w,
                    Action::Delete,
                    Ctx {
                        register: '_',
                        ..ctx
                    },
                );
            }
            Action::ChangeNoYank => {
                return self.dispatch(
                    w,
                    Action::Change,
                    Ctx {
                        register: '_',
                        ..ctx
                    },
                );
            }
            Action::RecordMacro => {
                let reg = if ctx.register == '"' {
                    '@'
                } else {
                    ctx.register
                };
                let win = self.window_mut(w).expect("window exists");
                match win.recording.take() {
                    Some((reg, keys)) => {
                        let text = keys.iter().map(key_name).collect::<Vec<_>>().join(" ");
                        self.registers_mut()
                            .set(reg, vec![text])
                            .map_err(|c| failed(format!("invalid register: {c}")))?;
                        self.set_message(w, format!("recorded @{reg}"), false);
                    }
                    None => {
                        win.recording = Some((reg, Vec::new()));
                        self.set_message(w, format!("recording @{reg}"), false);
                    }
                }
            }
            Action::ReplayMacro => {
                if self.replaying > 0 {
                    return Err(failed("a macro can't replay a macro"));
                }
                let reg = if ctx.register == '"' {
                    '@'
                } else {
                    ctx.register
                };
                let text = match self.registers().get(reg) {
                    Some([text, ..]) => text.clone(),
                    _ => return Err(failed(format!("register @{reg} is empty"))),
                };
                let keys = parse_keys(&text).map_err(|e| failed(format!("macro @{reg}: {e}")))?;
                self.replay_keys(w, &keys, count);
            }
            Action::RepeatChange => {
                if self.repeating {
                    return Err(failed("`.` can't repeat itself"));
                }
                let win = self.window_mut(w).expect("window exists");
                let Some(change) = win.last_change.as_mut() else {
                    return Err(failed("nothing to repeat"));
                };
                // `ctx` can't tell `1.` from `.`: a count of 1 keeps the change's.
                let times = match change.count {
                    Some(_) if count > 1 => {
                        change.count = Some(count);
                        1
                    }
                    Some(_) => 1,
                    None => count,
                };
                let change = change.clone();
                self.repeating = true;
                for _ in 0..times.min(MAX_EDIT_REPEAT) {
                    let Some(win) = self.window_mut(w) else { break };
                    win.keys.count = change.count;
                    win.keys.register = change.register;
                    self.replay_keys(w, &change.keys, 1);
                }
                self.repeating = false;
            }
            Action::DeleteWordBackward => {
                let v = self.view(w);
                let (cs, after) = edit::delete_word_backward(&v.text, &v.sel);
                let (cs, after) = self.clamp_term_edit(w, cs, after);
                self.edit(w, cs, after, Some(w));
            }
            Action::DeleteToLineStart => {
                let v = self.view(w);
                let (cs, after) = edit::delete_to_line_start(&v.text, &v.sel);
                let (cs, after) = self.clamp_term_edit(w, cs, after);
                self.edit(w, cs, after, Some(w));
            }
            Action::DeleteToLineEnd => {
                let v = self.view(w);
                let (cs, after) = edit::delete_to_line_end(&v.text, &v.sel);
                self.edit(w, cs, after, Some(w));
            }
            Action::OpenFile { path, force } => {
                if !force {
                    let cur = self.focused_buffer(w);
                    self.maybe_autowrite(w, cur)?;
                    if self.check_unsaved_or_confirm(
                        w,
                        Closing::Replace(focus),
                        Action::OpenFile {
                            path: path.clone(),
                            force: true,
                        },
                    )? {
                        return Ok(());
                    }
                }
                let full = self.resolve_path(w, &path);
                match self.open_file(w, &full) {
                    Err(crate::core::buffer::OpenError::SudoPending) => {}
                    r => {
                        r?;
                    }
                }
            }
            Action::NewBuffer { force } => {
                if !force {
                    let cur = self.focused_buffer(w);
                    self.maybe_autowrite(w, cur)?;
                    if self.check_unsaved_or_confirm(
                        w,
                        Closing::Replace(focus),
                        Action::NewBuffer { force: true },
                    )? {
                        return Ok(());
                    }
                }
                let scratch = self.add_scratch();
                self.show_buffer(w, scratch);
            }
            Action::DeleteBuffer { target, force } => {
                let buf = match target {
                    Some(arg) => self.resolve_buffer_target(w, &arg).map_err(failed)?,
                    None => self.focused_buffer(w),
                };
                if !force
                    && self.buffer(buf).is_some_and(|b| b.modified())
                    && self.buffer_options(w, buf).confirm
                {
                    let name = self
                        .buffer(buf)
                        .map(|b| b.display_name())
                        .unwrap_or_default();
                    self.window_mut(w).expect("window exists").confirm =
                        Some(crate::core::session::Confirm::Unsaved(
                            crate::core::session::UnsavedConfirm {
                                bufs: vec![buf],
                                names: vec![name],
                                action: Action::DeleteBuffer {
                                    target: Some(buf.0.to_string()),
                                    force: true,
                                },
                            },
                        ));
                    return Ok(());
                }
                self.delete_buffer(buf, force).map_err(failed)?;
            }
            Action::CloseWindow { force } => {
                if !force
                    && self.check_unsaved_or_confirm(
                        w,
                        Closing::Window(w),
                        Action::CloseWindow { force: true },
                    )?
                {
                    return Ok(());
                }
                self.close_window(w);
            }
            Action::CloseSpace { force } => {
                if !force
                    && self.check_unsaved_or_confirm(
                        w,
                        Closing::Space(space),
                        Action::CloseSpace { force: true },
                    )?
                {
                    return Ok(());
                }
                self.close_space(space);
            }
            Action::SwitchSpace(target) => {
                self.switch_space_target(w, &target).map_err(failed)?;
            }
            Action::ConnectRemote {
                target,
                session,
                command,
            } => {
                let name = self
                    .connect_remote(&target, session.as_deref(), command)
                    .map_err(failed)?;
                self.request_peer_switch(
                    w,
                    crate::core::remote::PeerTarget {
                        host: crate::core::remote::PeerHost::Remote(name.clone()),
                        space: None,
                    },
                )
                .map_err(failed)?;
                self.set_message(w, format!("connecting to {name}…"), false);
            }
            Action::DisconnectRemote(name) => {
                self.disconnect_remote(&name).map_err(failed)?;
            }
            Action::RefreshRemotes => {
                self.refresh_remotes(None);
            }
            Action::Detach => self.detach(w),
            Action::KillServer { force } => {
                if !force
                    && self.check_unsaved_or_confirm(
                        w,
                        Closing::Session,
                        Action::KillServer { force: true },
                    )?
                {
                    return Ok(());
                }
                self.try_shutdown(true).map_err(failed)?;
            }
            Action::RestartServer => self.restart(),
            Action::ReloadConfig => self.reload_config(w),
            Action::CallLua(f) => self.run_lua(w, LuaCall::Function(f, count))?,
            Action::Custom(name) => {
                let Some(a) = self.lua_layer.actions.get(&name) else {
                    return Err(ActionError::Failed(format!("unknown action: {name}")));
                };
                self.run_lua(w, LuaCall::Function(a.func, count))?
            }
            Action::EvalLua(code) => self.run_lua(w, LuaCall::Chunk(code))?,
            Action::PluginCommand { name, args } => self.run_lua(
                w,
                LuaCall::Chunk(format!(
                    "require(\"neo.plugins\").run_command({name:?}, {args:?})"
                )),
            )?,
            Action::SetOption { name, value } => self.set_option(w, &name, &value)?,
            Action::Write { path } => {
                self.save_with(w, path, None, false)?;
            }
            Action::WriteRaw { path } => {
                self.save_with(w, path, None, true)?;
            }
            Action::WriteQuit { force } => {
                if !self.save(w, None, Some(force))? {
                    return self.dispatch(w, Action::ClosePane { force }, ctx);
                }
            }
            Action::Format => self.lsp_format(w).map_err(failed)?,
            Action::Complete => self.lsp_complete(w).map_err(failed)?,
            Action::FormatSelections => self.lsp_format_selection(w).map_err(failed)?,
            Action::SelectRegex { op, pattern } => {
                let pattern = if pattern.is_empty() {
                    self.search_pattern()?
                } else {
                    pattern
                };
                let v = self.view(w);
                let sel = match op {
                    RegexOp::Select => select::select_matches(&v.text, &v.sel, &pattern),
                    RegexOp::Split => select::split_on_matches(&v.text, &v.sel, &pattern),
                    RegexOp::Keep => select::keep_matching(&v.text, &v.sel, &pattern, true),
                    RegexOp::Remove => select::keep_matching(&v.text, &v.sel, &pattern, false),
                }
                .map_err(failed)?;
                self.set_selection(w, sel);
            }
            Action::Substitute(sub) => self.substitute(w, &sub)?,
            Action::SplitLines => {
                let v = self.view(w);
                self.set_selection(w, select::split_lines(&v.text, &v.sel));
            }
            Action::JoinLines => {
                let v = self.view(w);
                let (cs, after) = select::join_lines(&v.text, &v.sel);
                self.edit(w, cs, after, None);
            }
            Action::ChangeCase(case) => {
                let f = match case {
                    Case::Switch => select::switch_case,
                    Case::Lower => select::lower,
                    Case::Upper => select::upper,
                };
                let v = self.view(w);
                let (cs, after) = select::change_case(&v.text, &v.sel, f);
                self.edit(w, cs, after, None);
            }
            Action::TrimSelections => {
                let v = self.view(w);
                self.set_selection(w, select::trim(&v.text, &v.sel));
            }
            Action::AlignSelections => {
                let b = self.focused_buffer(w);
                let tab_width = self.buffer_options(w, b).tab_width;
                let v = self.view(w);
                let (cs, after) = select::align_selections(&v.text, &v.sel, tab_width);
                if !cs.is_identity() {
                    self.edit(w, cs, after, None);
                }
            }
            Action::Shell { op, cmd } => self.shell(w, op, &cmd).map_err(failed)?,
            Action::ReplaceWithYanked => {
                let values = match self.read_register(w, ctx.register) {
                    Some(v) if !v.is_empty() => v,
                    _ => return Err(failed("register is empty")),
                };
                let v = self.view(w);
                let (cs, after) = select::replace_with(&v.text, &v.sel, &values);
                self.edit(w, cs, after, None);
            }
            Action::Reload { force } => {
                let buf = self.focused_buffer(w);
                let name = self
                    .buffer(buf)
                    .map(|b| b.display_name())
                    .unwrap_or_default();
                if !force && self.buffer(buf).is_some_and(|b| b.modified()) {
                    return Err(failed(format!(
                        "unsaved changes: {name}; add ! to override"
                    )));
                }
                if self.buffer(buf).is_some_and(|b| b.explorer.is_some()) {
                    self.explorer_drop_walk(buf);
                    self.explorer_render(buf);
                    self.explorer_refresh_git(buf);
                } else {
                    self.reload_buffer(buf).map_err(failed)?;
                }
                self.set_message(w, format!("reloaded \"{name}\""), false);
            }
            Action::ReloadAll { force } => {
                let bufs: Vec<(BufferId, String, bool)> = self
                    .buffers_iter()
                    .filter(|b| b.path.is_some())
                    .map(|b| (b.id, b.display_name(), b.modified()))
                    .collect();
                let (mut done, mut skipped, mut errors) = (0, Vec::new(), Vec::new());
                for (b, name, modified) in bufs {
                    if modified && !force {
                        skipped.push(name);
                        continue;
                    }
                    match self.reload_buffer(b) {
                        Ok(()) => done += 1,
                        Err(e) => errors.push(e),
                    }
                }
                let mut msg = format!("reloaded {done}");
                if !skipped.is_empty() {
                    msg.push_str(&format!("; skipped modified: {}", skipped.join(", ")));
                }
                if errors.is_empty() {
                    self.set_message(w, msg, false);
                } else {
                    self.set_message(w, format!("{msg}; {}", errors.join("; ")), true);
                }
            }
            Action::RenamePrompt => self.rename_prompt(w).map_err(failed)?,
            Action::LspRename(name) => self.lsp_rename(w, &name).map_err(failed)?,
            Action::RenameSpacePrompt => {
                let cur = self
                    .space(space)
                    .map(|s| s.name.clone())
                    .unwrap_or_default();
                let mut prompt = Prompt::new(PromptKind::RenameSpace);
                prompt.label = "rename space: ".to_string();
                prompt.cursor = cur.chars().count();
                prompt.line = cur;
                self.window_mut(w).expect("window exists").prompt = Some(prompt);
            }
            Action::RenameSpace(name) => {
                self.rename_space(space, name.as_deref()).map_err(failed)?;
            }
            Action::RenameTerminal(name) => {
                let buf = self.focused_buffer(w);
                let term = self.buffer_mut(buf).and_then(|b| b.term.as_mut());
                term.ok_or_else(|| failed("not a terminal buffer"))?.rename = name;
            }
            Action::CodeAction => self.lsp_code_action(w).map_err(failed)?,
            Action::SelectReferences => self.lsp_select_references(w).map_err(failed)?,
            Action::WriteAll => self.write_modified(w, |_| true)?,

            Action::Move(m) => self.do_move(w, m, count),
            Action::GotoLine => {
                let m = if ctx.has_count {
                    Motion::FileStart
                } else {
                    Motion::FileEnd
                };
                self.do_move(w, m, count);
            }
            Action::EnterInsert(pos) => {
                let buf = self.focused_buffer(w);
                if self.buffer(buf).is_some_and(|b| b.term.is_some()) {
                    self.term_enter_insert(w, pos);
                } else {
                    let v = self.view(w);
                    let sel = edit::gaps_at(&v.sel, |r| match pos {
                        InsertPos::Before => r.from(),
                        InsertPos::After => r.to(),
                        InsertPos::LineStart => {
                            first_non_ws(&v.text, v.text.char_to_line(r.cursor()))
                        }
                        InsertPos::LineEnd => line_end(&v.text, v.text.char_to_line(r.cursor())),
                    });
                    let origin = v.sel.clone();
                    self.set_selection(w, sel);
                    let focus = self.focused_pane_id(w);
                    self.pane_mut(focus)
                        .expect("focused pane exists")
                        .insert_origin = Some(origin);
                    self.set_mode(w, Mode::Insert);
                }
            }
            Action::OpenLine { below } => {
                let v = self.view(w);
                let children = match below {
                    true => self.explorer_open_dirs(self.focused_buffer(w), &v.sel),
                    false => Vec::new(),
                };
                let (cs, after) = edit::open_line(&v.text, &v.sel, below, v.le);
                if self.edit(w, cs, after.clone(), Some(w)) {
                    if children.contains(&true) {
                        // A new line under an open explorer directory is its child.
                        let len = self.view(w).text.len_chars();
                        let changes = after
                            .ranges()
                            .iter()
                            .zip(&children)
                            .filter(|(_, c)| **c)
                            .map(|(r, _)| (r.head, r.head, Some("  ".to_string())));
                        let cs = ChangeSet::from_changes(len, changes);
                        let after = cs.map_selection(&after);
                        self.edit(w, cs, after, Some(w));
                    }
                    let buf = self.focused_buffer(w);
                    if let Some(t) = self.buffer_mut(buf).and_then(|b| b.term.as_mut()) {
                        t.local_insert = true;
                    }
                    self.set_mode(w, Mode::Insert);
                }
            }
            Action::ExitInsert => {
                let buf = self.focused_buffer(w);
                if self.buffer(buf).is_some_and(|b| b.term.is_some()) {
                    self.term_exit_insert(w);
                } else {
                    let v = self.view(w);
                    if v.mode == Mode::Insert {
                        if let Some(b) = self.buffer_mut(buf)
                            && b.pending_owner() == Some(w)
                        {
                            b.commit_pending();
                            self.trim_buffer_history(Some(w), buf);
                        }
                        self.multi_exit_insert(w, buf);
                        self.set_selection(w, edit::gaps_to_points(&v.text, &v.sel));
                    }
                    self.set_mode(w, Mode::Normal);
                }
            }
            Action::ToggleExtend => {
                let mode = match self.view(w).mode {
                    Mode::Extend => Mode::Normal,
                    _ => Mode::Extend,
                };
                self.set_mode(w, mode);
            }
            Action::InsertChar(c) => {
                let v = self.view(w);
                let buf = self.focused_buffer(w);
                let paired = self.autopairs_on(w).then(|| {
                    edit::autopair_insert(&v.text, &v.sel, c, |at| {
                        self.in_string_or_comment(buf, at)
                    })
                });
                let (cs, after) = paired
                    .flatten()
                    .unwrap_or_else(|| edit::insert_text(&v.text, &v.sel, &c.to_string()));
                self.edit(w, cs, after, Some(w));
            }
            Action::InsertTab => {
                let v = self.view(w);
                let opts = self.window_options(w);
                let (cs, after) = edit::insert_tab(
                    &v.text,
                    &v.sel,
                    opts.tab_width,
                    opts.indent_width,
                    opts.expandtab,
                );
                self.edit(w, cs, after, Some(w));
            }
            Action::InsertNewline => {
                let v = self.view(w);
                let sel = self.explorer_newline_sel(self.focused_buffer(w), &v.sel);
                let opts = self.window_options(w);
                let unit = if opts.expandtab {
                    " ".repeat(opts.indent_width.max(1))
                } else {
                    "\t".to_string()
                };
                let pair_indent = self.autopairs_on(w).then_some(unit.as_str());
                let head_line = v
                    .text
                    .char_to_line(sel.primary().head.min(v.text.len_chars()));
                let override_indent =
                    self.indents_override(self.focused_buffer(w), head_line, &unit);
                let (cs, after) = edit::insert_newline(
                    &v.text,
                    &sel,
                    v.le,
                    pair_indent,
                    override_indent.as_deref(),
                );
                self.edit(w, cs, after, Some(w));
            }
            Action::DeleteBackward => {
                let v = self.view(w);
                let explorer = self
                    .buffer(self.focused_buffer(w))
                    .is_some_and(|b| b.explorer.is_some());
                let opts = self.window_options(w);
                // An explorer's indentation is its tree: one level at a time.
                let indent = if explorer {
                    Some(2)
                } else {
                    opts.expandtab.then_some(opts.indent_width)
                };
                let (cs, after) = match indent {
                    _ if self.autopairs_on(w) => {
                        edit::delete_pair_backward(&v.text, &v.sel, indent)
                    }
                    Some(width) => edit::delete_indent_backward(&v.text, &v.sel, width),
                    None => edit::delete_backward(&v.text, &v.sel),
                };
                let (cs, after) = self.clamp_term_edit(w, cs, after);
                self.edit(w, cs, after, Some(w));
            }
            Action::DeleteForward => {
                let v = self.view(w);
                let (cs, after) = edit::delete_forward(&v.text, &v.sel);
                self.edit(w, cs, after, Some(w));
            }
            Action::Delete => {
                let values = self.collect_yank(w, ctx.register)?;
                let v = self.view(w);
                let (cs, after) = edit::delete_selection(&v.text, &v.sel);
                if self.edit(w, cs, after, None) {
                    self.store_yank(w, ctx.register, values, false)?;
                }
            }
            Action::Change => {
                let values = self.collect_yank(w, ctx.register)?;
                let v = self.view(w);
                let (cs, after) = edit::delete_selection_to_gaps(&v.text, &v.sel);
                if self.edit(w, cs, after, Some(w)) {
                    self.store_yank(w, ctx.register, values, false)?;
                    let buf = self.focused_buffer(w);
                    if let Some(t) = self.buffer_mut(buf).and_then(|b| b.term.as_mut()) {
                        t.local_insert = true;
                    }
                    self.set_mode(w, Mode::Insert);
                }
            }
            Action::Yank => {
                self.yank(w, ctx.register)?;
                self.flash_yank(w);
            }
            Action::Paste { before } => {
                let values = match self.read_register(w, ctx.register) {
                    Some(v) if !v.is_empty() => v,
                    _ => return Err(failed("register is empty")),
                };
                let v = self.view(w);
                let count = count.min(MAX_EDIT_REPEAT);
                let (cs, after) = edit::paste(&v.text, &v.sel, &values, before, count, v.le);
                self.edit(w, cs, after, None);
            }
            Action::PasteClipboard => {
                let values = match self.read_register(w, '+') {
                    Some(v) if !v.is_empty() => v,
                    _ => return Err(failed("clipboard is empty")),
                };
                let v = self.view(w);
                let count = count.min(MAX_EDIT_REPEAT);
                if v.mode == Mode::Insert {
                    let (cs, after) = edit::insert_values(&v.text, &v.sel, &values, count, v.le);
                    self.edit(w, cs, after, Some(w));
                } else {
                    let (cs, after) = edit::paste(&v.text, &v.sel, &values, false, count, v.le);
                    self.edit(w, cs, after, None);
                }
            }
            Action::Replace(c) => {
                let v = self.view(w);
                let (cs, after) = edit::replace(&v.text, &v.sel, c);
                self.edit(w, cs, after, None);
            }
            Action::Indent => {
                let explorer = self
                    .buffer(self.focused_buffer(w))
                    .is_some_and(|b| b.explorer.is_some());
                if explorer {
                    self.repeat_edit(w, count.min(MAX_EDIT_REPEAT), &|t, s| edit::indent(t, s, 2));
                } else {
                    let opts = self.window_options(w);
                    self.repeat_edit(w, count.min(MAX_EDIT_REPEAT), &|t, s| {
                        edit::indent_opts(
                            t,
                            s,
                            opts.indent_width,
                            opts.tab_width,
                            opts.expandtab,
                            opts.shiftround,
                        )
                    });
                }
            }
            Action::Unindent => {
                let explorer = self
                    .buffer(self.focused_buffer(w))
                    .is_some_and(|b| b.explorer.is_some());
                if explorer {
                    self.repeat_edit(w, count.min(MAX_EDIT_REPEAT), &|t, s| {
                        edit::unindent(t, s, 2)
                    });
                } else {
                    let opts = self.window_options(w);
                    self.repeat_edit(w, count.min(MAX_EDIT_REPEAT), &|t, s| {
                        edit::unindent_opts(
                            t,
                            s,
                            opts.indent_width,
                            opts.tab_width,
                            opts.shiftround,
                        )
                    });
                }
            }
            Action::Undo => self.step_history(w, Hist::Undo, count)?,
            Action::Redo => self.step_history(w, Hist::Redo, count)?,
            Action::Earlier(n) => self.step_history(w, Hist::Earlier, n.saturating_mul(count))?,
            Action::Later(n) => self.step_history(w, Hist::Later, n.saturating_mul(count))?,

            Action::SelectAll => {
                let v = self.view(w);
                let len = v.text.len_chars();
                if let Some(cs) = self.term_cmd_start(w).filter(|&cs| cs > 0) {
                    let half = if v.sel.primary().from() < cs {
                        Range::new(0, cs)
                    } else {
                        Range::new(cs, len)
                    };
                    let was_split = self.pane(focus).is_some_and(|p| p.select_all_split);
                    if was_split && v.sel.ranges() == [half] {
                        self.set_selection_raw(w, Selection::single(Range::new(0, len)));
                    } else {
                        self.set_selection(w, Selection::single(half));
                        self.pane_mut(focus)
                            .expect("focused pane exists")
                            .select_all_split = true;
                    }
                } else {
                    self.set_selection(w, Selection::single(Range::new(0, len)));
                }
            }
            Action::SelectLine => {
                let v = self.view(w);
                let sel = match self.term_cmd_start(w).filter(|&cs| cs > 0) {
                    Some(cs) => edit::select_line_in_bounds(&v.text, &v.sel, count, cs),
                    None => edit::select_line(&v.text, &v.sel, count),
                };
                self.set_selection(w, sel);
            }
            Action::CollapseSelection => {
                let v = self.view(w);
                let len = v.text.len_chars();
                let sel = v.sel.transform(|r| Range::point(r.cursor(), len));
                self.set_selection(w, sel);
            }
            Action::FlipSelection => {
                let sel = self.view(w).sel.transform(Range::flip);
                self.set_selection_raw(w, sel);
            }
            Action::KeepPrimary => {
                let sel = self.view(w).sel.keep_primary();
                self.set_selection(w, sel);
            }
            Action::RemovePrimary => {
                let sel = self.view(w).sel;
                let idx = sel.primary_index();
                self.set_selection(w, sel.remove(idx));
            }
            Action::CopySelectionBelow => {
                let v = self.view(w);
                self.set_selection(w, edit::copy_selection_below(&v.text, &v.sel));
            }

            Action::Search { pattern, forward } => {
                self.registers_mut()
                    .set('/', vec![pattern.clone()])
                    .map_err(|c| failed(format!("invalid register: {c}")))?;
                self.window_mut(w).expect("window exists").hlsearch = true;
                self.search(w, &pattern, forward)?;
            }
            Action::SearchNext => {
                let pattern = self.search_pattern()?;
                self.window_mut(w).expect("window exists").hlsearch = true;
                self.search(w, &pattern, true)?;
            }
            Action::SearchPrev => {
                let pattern = self.search_pattern()?;
                self.window_mut(w).expect("window exists").hlsearch = true;
                self.search(w, &pattern, false)?;
            }
            Action::ExplorerOpen => self.explorer_open(w, false).map_err(failed)?,
            Action::ExplorerMultibuffer => self.explorer_open(w, true).map_err(failed)?,
            Action::ExplorerParent => self.explorer_parent(w).map_err(failed)?,
            Action::ExplorerToggleHidden => self.explorer_toggle_opt(w, true).map_err(failed)?,
            Action::ExplorerToggleIgnored => self.explorer_toggle_opt(w, false).map_err(failed)?,
            Action::ExplorerToggleRegex => self.explorer_toggle_regex(w),
            Action::ExplorerToggleCollapse => self.explorer_toggle_collapse(w).map_err(failed)?,
            Action::ExplorerTogglePreview => self.explorer_toggle_preview(w),
            Action::FilterItems => {
                let buf = self.focused_buffer(w);
                let query = self
                    .filter_query(buf)
                    .ok_or_else(|| failed("not an item buffer"))?;
                if self
                    .buffer(buf)
                    .is_some_and(|b| b.explorer.is_some() && b.modified())
                {
                    return Err(failed(crate::core::explorer_buffers::DIRTY));
                }
                let mut prompt = Prompt::new(PromptKind::Filter);
                prompt.cursor = query.chars().count();
                prompt.line = query;
                self.window_mut(w).expect("window exists").prompt = Some(prompt);
            }
            Action::ClearSearchHighlight => {
                self.window_mut(w).expect("window exists").hlsearch = false;
            }
            Action::Freeze => {
                let pane = self.pane_mut(focus).expect("focused pane exists");
                let frozen = match pane.frozen() {
                    None => pane.selection.clone(),
                    Some(f) => pane
                        .selection
                        .ranges()
                        .iter()
                        .fold(f.clone(), |acc, r| acc.push(*r)),
                };
                if pane.frozen().is_none() {
                    pane.selection = pane.selection.clone().keep_primary();
                }
                pane.frozen = Some((pane.buffer, frozen));
            }
            Action::Unfreeze => self.unfreeze(focus),
            Action::WhichKey { all } => {
                use crate::core::session::WhichKey;
                self.window_mut(w).expect("window exists").which_key = Some(if all {
                    WhichKey::All
                } else {
                    WhichKey::Context
                });
            }
            Action::NormalEscape => {
                if self.pane(focus).is_some_and(|p| p.frozen().is_some()) {
                    self.unfreeze(focus);
                } else {
                    self.window_mut(w).expect("window exists").hlsearch = false;
                }
            }
            Action::OpenPrompt(kind) => {
                let origin = matches!(kind, PromptKind::Search { .. }).then(|| {
                    let pane = self.pane(focus).expect("focused pane exists");
                    (focus, pane.selection.clone(), pane.scroll)
                });
                let win = self.window_mut(w).expect("window exists");
                win.prompt = Some(Prompt::new(kind));
                win.search_origin = origin;
            }
            Action::GotoDiagnostic(j) => self.goto_diagnostic(w, j)?,
            Action::JumpBackward => self.jump(w, true)?,
            Action::SetMark(c) => self.set_mark(w, c).map_err(failed)?,
            Action::GotoMark(c) => self.goto_mark(w, c).map_err(failed)?,
            Action::JumpAlternate => self.jump_alternate(w).map_err(failed)?,
            Action::GotoChange { older } => {
                let buf = self.focused_buffer(w);
                let sel = self
                    .buffer_mut(buf)
                    .and_then(|b| b.changelist.step(older, count))
                    .ok_or_else(|| {
                        failed(if older {
                            "at start of changelist"
                        } else {
                            "at end of changelist"
                        })
                    })?;
                self.go_to(w, buf, sel);
            }
            Action::JumpForward => self.jump(w, false)?,
            Action::LspGoto(kind) => self.lsp_goto(w, kind).map_err(failed)?,
            Action::Hover => self.lsp_hover(w).map_err(failed)?,
            Action::LspInfo => self.lsp_info(w),
            Action::Inspect { tree } => self.do_inspect(w, tree),
            Action::EditQuery => match self.edit_query_path(w) {
                Ok(path) => self.apply(w, Action::OpenFile { path, force: false })?,
                Err(e) => self.set_message(w, e, true),
            },
            Action::LspStop(name) => self.lsp_stop_cmd(w, name.as_deref()).map_err(failed)?,
            Action::LspRestart(name) => self.lsp_restart_cmd(w, name.as_deref()).map_err(failed)?,
            Action::OpenTerminal { cmd, force } => {
                if !force {
                    self.check_unsaved(Closing::Replace(focus))?;
                }
                self.open_terminal(w, cmd)?;
            }
            Action::TerminalEnter => self.terminal_enter(w)?,
            Action::TerminalInterrupt => self.terminal_interrupt(w)?,
            Action::TerminalGotoPrompt { next } => {
                self.terminal_goto_zone(w, false, next, count)?;
            }
            Action::TerminalGotoOutput { next } => {
                self.terminal_goto_zone(w, true, next, count)?;
            }
            Action::SearchSelection => {
                let v = self.view(w);
                let r = v.sel.primary();
                let text = v.text.slice(r.from()..r.to()).to_string();
                self.registers_mut()
                    .set('/', vec![regex::escape(&text)])
                    .map_err(|c| failed(format!("invalid register: {c}")))?;
                self.window_mut(w).expect("window exists").hlsearch = true;
            }
        }
        Ok(())
    }

    /// Feeds `keys` to the window `count` times, as a macro does (not
    /// recorded, and not able to replay more). They start a new command for
    /// `.`, and the key that replayed them is none.
    fn replay_keys(&mut self, w: WindowId, keys: &[crate::core::key::Key], count: usize) {
        if let Some(win) = self.window_mut(w) {
            win.change = None;
        }
        self.replaying += 1;
        for _ in 0..count.min(MAX_EDIT_REPEAT) {
            for k in keys {
                if self.window(w).is_none() {
                    break;
                }
                self.handle_key(w, *k);
            }
        }
        self.replaying -= 1;
        if let Some(win) = self.window_mut(w) {
            win.change = Some(crate::core::session::ChangeRec {
                skip: true,
                ..Default::default()
            });
        }
    }

    /// Moves the focused pane through its jumplist.
    fn jump(&mut self, w: WindowId, back: bool) -> Result<(), ActionError> {
        let focus = self.focused_pane_id(w);
        let exists: std::collections::BTreeSet<BufferId> =
            self.buffers_iter().map(|b| b.id).collect();
        let pane = self.pane_mut(focus).expect("focused pane exists");
        pane.jumps.retain(|b| exists.contains(&b));
        let current = (pane.buffer, pane.selection.clone());
        let target = if back {
            pane.jumps.back(current)
        } else {
            pane.jumps.forward()
        };
        let Some((buf, sel)) = target else {
            return Err(failed(if back {
                "no older jump"
            } else {
                "no newer jump"
            }));
        };
        self.go_to(w, buf, sel);
        Ok(())
    }

    /// Shows `buf` in the focused pane with `sel` (clamped).
    pub(crate) fn go_to(&mut self, w: WindowId, buf: BufferId, sel: Selection) {
        let focus = self.focused_pane_id(w);
        if self.pane(focus).is_some_and(|p| p.buffer != buf) {
            self.show_buffer(w, buf);
        }
        let Some(b) = self.buffer(buf) else { return };
        let sel = crlf_safe(&b.text, sel.clamp(b.text.len_chars()));
        self.pane_mut(focus).expect("focused pane exists").selection = sel;
    }

    /// Records the focused pane's position in its jumplist.
    pub(crate) fn push_jump(&mut self, w: WindowId) {
        let focus = self.focused_pane_id(w);
        let pane = self.pane_mut(focus).expect("focused pane exists");
        let here = (pane.buffer, pane.selection.clone());
        pane.jumps.push(here);
    }

    fn check_unsaved(&self, closing: Closing) -> Result<(), ActionError> {
        match self.unsaved_names(closing) {
            Some(names) => Err(failed(format!(
                "unsaved changes: {names}; add ! to override"
            ))),
            None => Ok(()),
        }
    }

    pub(crate) fn maybe_autowrite(
        &mut self,
        w: WindowId,
        buf: BufferId,
    ) -> Result<(), ActionError> {
        if !self.buffer_options(w, buf).autowrite {
            return Ok(());
        }
        let save = self.buffer(buf).is_some_and(|b| {
            b.modified() && b.path.is_some() && b.explorer.is_none() && b.term.is_none()
        });
        if save {
            self.write_buffer(Some(w), buf, None)?;
        }
        Ok(())
    }

    fn check_unsaved_or_confirm(
        &mut self,
        w: WindowId,
        closing: Closing,
        action: Action,
    ) -> Result<bool, ActionError> {
        let lost = self.unsaved_lost_by(closing);
        if lost.is_empty() {
            return Ok(false);
        }
        let names: Vec<String> = lost
            .iter()
            .filter_map(|b| self.buffer(*b))
            .map(|b| b.display_name())
            .collect();
        if !self.window_options(w).confirm {
            return Err(failed(format!(
                "unsaved changes: {}; add ! to override",
                names.join(", ")
            )));
        }
        self.window_mut(w).expect("window exists").confirm = Some(
            crate::core::session::Confirm::Unsaved(crate::core::session::UnsavedConfirm {
                bufs: lost,
                names,
                action,
            }),
        );
        Ok(true)
    }

    pub(crate) fn confirm_unsaved_key(
        &mut self,
        w: WindowId,
        u: crate::core::session::UnsavedConfirm,
        key: crate::core::key::Key,
    ) {
        use crate::core::key::Key;
        if key == Key::char('y') || key == Key::char('Y') {
            let mut unnamed = None;
            for b in &u.bufs {
                let Some(buf) = self.buffer(*b) else {
                    continue;
                };
                if !buf.modified() || buf.explorer.is_some() {
                    continue;
                }
                if buf.path.is_none() {
                    unnamed = Some(*b);
                    continue;
                }
                if let Err(e) = self.write_buffer(Some(w), *b, None) {
                    self.set_message(w, e.to_string(), true);
                    return;
                }
            }
            if let Some(buf) = unnamed {
                if let Some(win) = self.window_mut(w) {
                    win.after_save = Some((buf, u.action));
                    win.prompt = Some(Prompt::save_as());
                }
                return;
            }
            if let Err(e) = self.apply(w, u.action) {
                self.set_message(w, e.to_string(), true);
            }
        } else if key == Key::char('n') || key == Key::char('N') {
            if let Err(e) = self.apply(w, u.action) {
                self.set_message(w, e.to_string(), true);
            }
        } else {
            self.set_message(w, "cancelled", false);
        }
    }

    /// Makes `p` absolute against the window's space root.
    pub(crate) fn resolve_path(&self, w: WindowId, p: &Path) -> PathBuf {
        let space = self.window(w).expect("window exists").space;
        let root = &self.space(space).expect("space exists").root;
        crate::paths::normalize_path(root, p)
    }

    /// Replaces `buf`'s text with its file's, as one undoable change, and
    /// marks it saved.
    fn reload_buffer(&mut self, buf: BufferId) -> Result<(), String> {
        let b = self.buffer(buf).ok_or("buffer is gone")?;
        let name = b.display_name();
        match b.reload_change().map_err(|e| format!("{name}: {e}"))? {
            ReloadChange::Missing => return Err(format!("{name}: file not found")),
            ReloadChange::Unchanged => {}
            ReloadChange::Changed(cs) => self.edit_buffer(buf, cs),
        }
        if let Some(b) = self.buffer_mut(buf) {
            b.mark_saved();
        }
        Ok(())
    }

    /// Writes the focused buffer, unless format on save parks the write
    /// until the formatting reply; `close` (with its force) then closes
    /// the pane after the write. Returns whether the write was parked. A
    /// second save while one is parked writes at once.
    fn save(
        &mut self,
        w: WindowId,
        path: Option<PathBuf>,
        close: Option<bool>,
    ) -> Result<bool, ActionError> {
        self.save_with(w, path, close, false)
    }

    fn save_with(
        &mut self,
        w: WindowId,
        path: Option<PathBuf>,
        close: Option<bool>,
        no_format: bool,
    ) -> Result<bool, ActionError> {
        let buf = self.focused_buffer(w);
        if self.buffer(buf).is_some_and(|b| b.explorer.is_some()) {
            return self.explorer_write(w, buf, close).map_err(failed);
        }
        if self.buffer(buf).is_some_and(|b| b.multi.is_some()) {
            if path.is_some() {
                return Err(failed("a multibuffer is written to its files"));
            }
            let srcs: Vec<BufferId> = self
                .buffer(buf)
                .and_then(|b| b.multi.as_ref())
                .map(|m| m.excerpts.iter().map(|e| e.buf).collect())
                .unwrap_or_default();
            self.write_modified(w, |b| srcs.contains(&b.id))?;
            return Ok(false);
        }
        let path = self.write_path(w, buf, path)?;
        if self.lsp.parked.remove(&buf).is_some() {
            return self.write_buffer_inner(Some(w), buf, path, close, false, false);
        }
        if !no_format && self.park_write(w, buf, path.clone(), close) {
            return Ok(true);
        }
        self.write_buffer_inner(Some(w), buf, path, close, true, !no_format)
    }

    /// Writes every modified file buffer `which` accepts, and says how
    /// many on `w`.
    fn write_modified(
        &mut self,
        w: WindowId,
        which: impl Fn(&crate::core::buffer::Buffer) -> bool,
    ) -> Result<(), ActionError> {
        let bufs: Vec<(BufferId, String)> = self
            .buffers_iter()
            .filter(|b| b.modified() && b.path.is_some() && which(b))
            .map(|b| (b.id, b.display_name()))
            .collect();
        for (b, name) in &bufs {
            self.write_buffer(None, *b, None)
                .map_err(|e| failed(format!("{name}: {e}")))?;
        }
        self.set_message(w, format!("wrote {} buffer(s)", bufs.len()), false);
        Ok(())
    }

    /// `p` resolved against the window's directory, refused if another
    /// buffer has that file.
    fn write_path(
        &self,
        w: WindowId,
        buf: BufferId,
        p: Option<PathBuf>,
    ) -> Result<Option<PathBuf>, ActionError> {
        let Some(p) = p else { return Ok(None) };
        let full = self.resolve_path(w, &p);
        if self.buffers_iter().any(|b| {
            b.id != buf
                && b.path
                    .as_deref()
                    .is_some_and(|p| crate::core::session::same_file(p, &full))
        }) {
            return Err(failed(format!("buffer already open: {}", full.display())));
        }
        Ok(Some(full))
    }

    /// Writes `buf` (to `path`, already resolved), reporting on `w`.
    pub(crate) fn write_buffer(
        &mut self,
        w: Option<WindowId>,
        buf: BufferId,
        path: Option<PathBuf>,
    ) -> Result<(), ActionError> {
        self.write_buffer_inner(w, buf, path, None, true, false)?;
        Ok(())
    }

    pub(crate) fn write_buffer_inner(
        &mut self,
        w: Option<WindowId>,
        buf: BufferId,
        path: Option<PathBuf>,
        close: Option<bool>,
        run_pre: bool,
        allow_park: bool,
    ) -> Result<bool, ActionError> {
        let target = {
            let b = self.buffer(buf).ok_or_else(|| failed("buffer is gone"))?;
            path.clone().or_else(|| b.path.clone())
        };
        let detail = target.as_ref().map(|p| p.display().to_string());
        if run_pre {
            let track = if allow_park && let Some(win) = w {
                self.write_in_progress = Some(crate::core::session::PendingWrite {
                    buf,
                    w: win,
                    path: path.clone(),
                    close,
                    parked: false,
                });
                true
            } else {
                false
            };
            self.emit_event("BufWritePre", w, Some(buf), detail.clone());
            if track && self.write_in_progress.take().is_some_and(|p| p.parked) {
                return Ok(true);
            }
        }
        // A file this process can't write saves through sudo.
        if let (Some(w), Some(p)) = (w, &target)
            && !crate::core::sudo::writable(&crate::core::buffer::write_target(p))
        {
            let op = crate::core::sudo::SudoOp::Write {
                buf,
                path: crate::core::buffer::write_target(p),
            };
            self.sudo_start(w, op).map_err(failed)?;
            return Ok(false);
        }
        let b = self
            .buffer_mut(buf)
            .ok_or_else(|| failed("buffer is gone"))?;
        let fresh = target.as_deref().is_some_and(|p| !p.exists());
        let (lines, bytes) = b
            .write(path.as_deref())
            .map_err(|e| failed(e.to_string()))?;
        let name = b.display_name();
        if let Some(p) = &target {
            self.path_changed(p);
        }
        if fresh && let Some(p) = target {
            self.explorer_file_created(&p);
        }
        if let Some(w) = w {
            self.set_message(w, format!("written \"{name}\" {lines}L {bytes}B"), false);
        }
        self.save_buffer_undo(w, buf);
        self.emit_event("BufWritePost", w, Some(buf), detail);
        Ok(false)
    }

    pub(crate) fn focused_pane_id(&self, w: WindowId) -> PaneId {
        self.window(w).expect("window exists").focus
    }

    pub(crate) fn focused_buffer(&self, w: WindowId) -> BufferId {
        self.pane(self.focused_pane_id(w))
            .expect("focused pane exists")
            .buffer
    }

    /// Every selection moved over the focused buffer's syntax tree,
    /// `count` times. Expanding records the selection it left, which
    /// shrinking restores while the selection still contains it (Helix).
    /// A range with no such node stays put.
    fn select_node(&mut self, w: WindowId, op: NodeOp, count: usize) -> Result<(), ActionError> {
        let focus = self.window(w).expect("window exists").focus;
        let buf = self.focused_buffer(w);
        for _ in 0..count {
            let v = self.view(w);
            if op == NodeOp::Shrink {
                let hist = &mut self
                    .pane_mut(focus)
                    .expect("focused pane exists")
                    .node_history;
                match hist.pop() {
                    Some((b, prev))
                        if b == buf
                            && prev.ranges().iter().all(|p| {
                                v.sel
                                    .ranges()
                                    .iter()
                                    .any(|c| c.from() <= p.from() && p.to() <= c.to())
                            }) =>
                    {
                        self.set_selection(w, prev);
                        continue;
                    }
                    Some(_) => hist.clear(),
                    None => {}
                }
            }
            let syn = self
                .buffer(buf)
                .and_then(|b| b.syntax.as_ref())
                .filter(|s| !s.layers.is_empty())
                .ok_or_else(|| failed("no syntax tree"))?;
            let t = &v.text;
            let sel = v.sel.clone().transform(|r| {
                let (from, to) = (t.char_to_byte(r.from()), t.char_to_byte(r.to()));
                let node = match op {
                    NodeOp::Expand => syn.expand_node(from, to),
                    NodeOp::Shrink => syn.shrink_node(from, to),
                    NodeOp::Next => syn.sibling_node(from, to, true),
                    NodeOp::Prev => syn.sibling_node(from, to, false),
                };
                let Some(n) = node else {
                    return r;
                };
                // The tree may lag the text until the next reparse.
                let char_at = |b: usize| t.byte_to_char(b.min(t.len_bytes()));
                let (start, end) = (char_at(n.start), char_at(n.end));
                let forward = match op {
                    NodeOp::Next => true,
                    NodeOp::Prev => false,
                    _ => r.head >= r.anchor,
                };
                if forward {
                    Range::new(start, end)
                } else {
                    Range::new(end, start)
                }
            });
            let sel = crlf_safe(t, sel);
            if sel == v.sel {
                break;
            }
            if op == NodeOp::Expand {
                let pane = self.pane_mut(focus).expect("focused pane exists");
                pane.node_history.push((buf, v.sel));
            }
            self.set_selection(w, sel);
        }
        Ok(())
    }

    pub(crate) fn view(&self, w: WindowId) -> View {
        let win = self.window(w).expect("window exists");
        let pane = self.pane(win.focus).expect("focused pane exists");
        let buf = self.buffer(pane.buffer).expect("pane buffer exists");
        View {
            text: buf.text.clone(),
            sel: pane.selection.clone(),
            mode: win.mode,
            le: buf.line_ending,
        }
    }

    pub(crate) fn set_mode(&mut self, w: WindowId, mode: Mode) {
        let prev = self.window(w).map(|win| win.mode);
        self.window_mut(w).expect("window exists").mode = mode;
        if let Some(old) = prev.filter(|&o| o != mode) {
            let buf = Some(self.focused_buffer(w));
            let detail = format!("{old:?}:{mode:?}").to_lowercase();
            self.emit_event("ModeChanged", Some(w), buf, Some(detail));
        }
    }

    pub(crate) fn set_selection(&mut self, w: WindowId, sel: Selection) {
        let mut sel = sel;
        if self.window(w).is_some_and(|win| win.mode != Mode::Extend)
            && let Some(cs) = self.term_cmd_start(w).filter(|&cs| cs > 0)
        {
            sel = sel.transform(|r| {
                if r.from() < cs && r.to() > cs {
                    Range::new(cs, r.head)
                } else {
                    r
                }
            });
        }
        self.set_selection_raw(w, sel);
    }

    fn set_selection_raw(&mut self, w: WindowId, sel: Selection) {
        let focus = self.focused_pane_id(w);
        let text = self.view(w).text;
        let sel = crlf_safe(&text, sel.clamp(text.len_chars()));
        let pane = self.pane_mut(focus).expect("focused pane exists");
        pane.selection = sel;
        pane.select_all_split = false;
        pane.insert_origin = None;
    }

    #[cfg(test)]
    pub(crate) fn focused_height_for_test(&self, w: WindowId) -> usize {
        let focus = self.window(w).expect("window exists").focus;
        self.text_rect(w, focus).map_or(0, |r| r.height as usize)
    }

    pub(crate) fn apply_view_update(
        &mut self,
        w: WindowId,
        pane_id: PaneId,
        u: crate::core::viewport::ViewUpdate,
    ) {
        if let Some(pane) = self.pane_mut(pane_id) {
            pane.scroll = u.scroll;
            pane.hscroll = u.hscroll;
        }
        if let Some(pos) = u.cursor {
            let v = self.view(w);
            let len = v.text.len_chars();
            let extend = v.mode == Mode::Extend;
            let insert = v.mode == Mode::Insert;
            let sel = if insert {
                Selection::single(Range::point(pos.min(len), len))
            } else {
                let r = v.sel.primary().put_cursor(pos, len, extend);
                let r = crate::core::motion::off_line_end(&v.text, r, extend);
                let mut ranges = v.sel.ranges().to_vec();
                let pi = v.sel.primary_index();
                ranges[pi] = r;
                Selection::new(ranges, pi)
            };
            self.set_selection(w, sel);
        }
    }

    fn scroll_page(
        &mut self,
        w: WindowId,
        focus: PaneId,
        delta: crate::core::viewport::ScrollDelta,
    ) {
        use crate::core::viewport::{ScrollCursor, ScrollDelta, ViewIntent};
        let (u, sec_cursors) = {
            let Some(vp) = self.focused_viewport(w) else {
                return;
            };
            let u = vp.drive(ViewIntent::Scroll {
                delta,
                cursor: ScrollCursor::Follow,
            });
            let v = self.view(w);
            let sec = if v.sel.ranges().len() > 1 {
                let main_h = vp
                    .chrome()
                    .text
                    .height
                    .saturating_sub(vp.sticky_headers().len() as u16)
                    .max(1) as usize;
                let rows_delta = match delta {
                    ScrollDelta::Rows(n) => n,
                    ScrollDelta::HalfPage(k) => k.saturating_mul((main_h / 2).max(1) as isize),
                    ScrollDelta::Page(k) => k.saturating_mul(main_h as isize),
                };
                let pi = v.sel.primary_index();
                let tab_width = self.window_options(w).tab_width;
                let cols = cursor_cols(&v.text, &v.sel, tab_width);
                let mut out = Vec::with_capacity(v.sel.ranges().len());
                for (i, r) in v.sel.ranges().iter().enumerate() {
                    if i == pi {
                        out.push(u.cursor.unwrap_or_else(|| r.cursor()));
                    } else {
                        let su = vp.drive(ViewIntent::StepCursor {
                            pos: r.cursor(),
                            delta: rows_delta,
                            goal_col: cols.get(i).copied(),
                        });
                        out.push(su.cursor.unwrap_or_else(|| r.cursor()));
                    }
                }
                Some(out)
            } else {
                None
            };
            (u, sec)
        };
        if let Some(pane) = self.pane_mut(focus) {
            pane.scroll = u.scroll;
            pane.hscroll = u.hscroll;
        }
        if let Some(targets) = sec_cursors {
            let v = self.view(w);
            let len = v.text.len_chars();
            let extend = v.mode == Mode::Extend;
            let insert = v.mode == Mode::Insert;
            let ranges = v
                .sel
                .ranges()
                .iter()
                .zip(targets)
                .map(|(r, pos)| {
                    if insert {
                        Range::point(pos.min(len), len)
                    } else {
                        crate::core::motion::off_line_end(
                            &v.text,
                            r.put_cursor(pos, len, extend),
                            extend,
                        )
                    }
                })
                .collect();
            self.set_selection(w, Selection::new(ranges, v.sel.primary_index()));
        } else if let Some(pos) = u.cursor {
            self.apply_view_update(w, focus, u);
            let _ = pos;
        }
    }

    fn do_move(&mut self, w: WindowId, m: Motion, count: usize) {
        let v = self.view(w);
        let len = v.text.len_chars();
        let insert = v.mode == Mode::Insert;
        let extend = v.mode == Mode::Extend;
        // Insert mode moves gaps as one-char points.
        let base = if insert {
            v.sel.clone().transform(|r| Range::point(r.head, len))
        } else {
            v.sel.clone()
        };
        let focus = self.focused_pane_id(w);
        // `gj`/`gk` move by display row when the pane wraps; without
        // wrap they are plain line moves.
        let display = matches!(m, Motion::DisplayLineDown | Motion::DisplayLineUp);
        let wrapping = display
            && self.pane(focus).is_some_and(|p| {
                let o = self.buffer_options(w, p.buffer);
                o.wrap
                    && self.buffer(p.buffer).is_some_and(|b| {
                        b.items.is_none()
                            && b.multi.is_none()
                            && b.term.is_none()
                            && b.explorer.is_none()
                    })
            });
        let vertical = matches!(m, Motion::LineUp | Motion::LineDown) || (display && !wrapping);
        let mut cols = None;
        let sel = if vertical {
            let tab_width = self.window_options(w).tab_width;
            let sticky = self.pane(focus).and_then(|p| match &p.sticky {
                Some((s, c)) if *s == v.sel && c.len() == base.ranges().len() => Some(c.clone()),
                _ => None,
            });
            let c = sticky.unwrap_or_else(|| cursor_cols(&v.text, &base, tab_width));
            let closed_folds = self.pane(focus).map_or_else(Vec::new, |p| {
                let o = self.buffer_options(w, p.buffer);
                self.effective_closed_folds(focus, &o)
            });
            let moved = apply_vertical(
                &v.text,
                &base,
                matches!(m, Motion::LineUp | Motion::DisplayLineUp),
                count,
                extend,
                &c,
                tab_width,
                &closed_folds,
            );
            cols = Some(c);
            moved
        } else if display {
            self.display_line_move(w, m == Motion::DisplayLineDown, count, &base, extend)
        } else if let Some(split) = self.term_split(w, m) {
            crate::core::motion::split_line_motion(&v.text, &base, m, extend, split)
        } else {
            apply_motion(&v.text, &base, m, count, extend)
        };
        let sel = if insert {
            sel.transform(|r| {
                let c = r.cursor();
                Range::new(c, c)
            })
        } else if vertical || display || m == Motion::CharRight {
            sel.transform(|r| crate::core::motion::off_line_end(&v.text, r, extend))
        } else {
            sel
        };
        self.set_selection(w, sel);
        if let Some(pane) = self.pane_mut(focus) {
            pane.sticky = cols.map(|c| (pane.selection.clone(), c));
        }
    }

    /// A `z*` fold operation on the focused pane. Materialises the
    /// pane's derived folds first; closing a fold the cursor sits
    /// inside moves the cursor to the fold's start line.
    fn fold_op(&mut self, w: WindowId, op: FoldOp) -> Result<(), String> {
        let focus = self.focused_pane_id(w);
        let Some(pane_buf) = self.pane(focus).map(|p| p.buffer) else {
            return Ok(());
        };
        if self.buffer(pane_buf).is_some_and(|b| b.explorer.is_some()) {
            return self.explorer_fold(w, op);
        }
        let options = self.buffer_options(w, pane_buf);
        let folds = self.all_fold_ranges(pane_buf, &options);
        let ranges = &folds.ranges;
        if ranges.is_empty() {
            return Ok(());
        }
        self.materialize_folds(focus, &options);
        let v = self.view(w);
        let len = v.text.len_chars();
        let primary = v.sel.primary();
        let cpos = if v.mode == Mode::Insert {
            primary.head
        } else {
            primary.cursor()
        }
        .min(len);
        let line = v.text.char_to_line(cpos);
        {
            let pane = self.pane_mut(focus).expect("focused pane exists");
            match op {
                FoldOp::CloseAll => pane.folded = ranges.to_vec(),
                FoldOp::OpenAll => pane.folded.clear(),
                FoldOp::More | FoldOp::Less => {
                    // The level shown now: just above the shallowest closed fold.
                    let level = folds
                        .levels
                        .iter()
                        .zip(ranges)
                        .filter(|(_, r)| pane.folded.contains(r))
                        .map(|(l, _)| l - 1)
                        .min()
                        .unwrap_or(folds.depth);
                    let level = if op == FoldOp::More {
                        level.saturating_sub(1)
                    } else {
                        (level + 1).min(folds.depth)
                    };
                    pane.folded = folds.deeper_than(level);
                }
                FoldOp::Toggle | FoldOp::Close | FoldOp::Open => {
                    if let Some(target) = crate::core::fold::innermost_at(ranges, line) {
                        let closed = pane.folded.contains(&target);
                        let close = match op {
                            FoldOp::Toggle => !closed,
                            FoldOp::Close => true,
                            _ => false,
                        };
                        if close {
                            if !closed {
                                pane.folded.push(target);
                            }
                        } else {
                            pane.folded.retain(|&r| r != target);
                        }
                    }
                }
                FoldOp::CloseSubtree | FoldOp::OpenSubtree => {
                    if let Some(target) = crate::core::fold::innermost_at(ranges, line) {
                        let subtree = |r: &(usize, usize)| r.0 >= target.0 && r.1 <= target.1;
                        if op == FoldOp::CloseSubtree {
                            for r in ranges.iter().filter(|r| subtree(r)) {
                                if !pane.folded.contains(r) {
                                    pane.folded.push(*r);
                                }
                            }
                        } else {
                            pane.folded.retain(|r| !subtree(r));
                        }
                    }
                }
            }
            pane.folded = crate::core::fold::normalize(pane.folded.clone());
        }
        // Cursors a freshly closed fold hides move to its start line.
        let folded = self.effective_closed_folds(focus, &options);
        if folded.is_empty() {
            return Ok(());
        }
        let pane = self.pane_mut(focus).expect("focused pane exists");
        let sel = pane.selection.clone();
        let primary_idx = sel.primary_index();
        let mut ranges_out = Vec::with_capacity(sel.ranges().len());
        let mut moved = false;
        for r in sel.ranges() {
            let pos = if v.mode == Mode::Insert {
                r.head
            } else {
                r.cursor()
            }
            .min(len);
            let l = v.text.char_to_line(pos);
            match crate::core::fold::containing_closed(&folded, l) {
                Some((s, _)) => {
                    let ls = crate::core::text::line_start(&v.text, s);
                    let rel = pos - crate::core::text::line_start(&v.text, l);
                    let le = crate::core::text::line_end(&v.text, s);
                    moved = true;
                    ranges_out.push(r.put_cursor(ls + rel.min(le - ls), len, true));
                }
                None => ranges_out.push(*r),
            }
        }
        if moved {
            pane.selection = Selection::new(ranges_out, primary_idx);
        }
        Ok(())
    }

    /// `gj`/`gk` with wrap on: each range steps `count` Display Rows
    /// through `Viewport`.
    fn display_line_move(
        &mut self,
        w: WindowId,
        down: bool,
        count: usize,
        base: &Selection,
        extend: bool,
    ) -> Selection {
        let delta = if down {
            count.max(1) as isize
        } else {
            -(count.max(1) as isize)
        };
        let Some(vp) = self.focused_viewport(w) else {
            return base.clone();
        };
        let v = self.view(w);
        let len = v.text.len_chars();
        let mut ranges = Vec::with_capacity(base.ranges().len());
        for range in base.ranges() {
            let u = vp.drive(crate::core::viewport::ViewIntent::StepCursor {
                pos: range.cursor().min(len),
                delta,
                goal_col: None,
            });
            let pos = u.cursor.unwrap_or_else(|| range.cursor().min(len));
            ranges.push(range.put_cursor(pos, len, extend));
        }
        Selection::new(ranges, base.primary_index())
    }

    /// Where the focused terminal's command line starts, for the line
    /// motions that treat it as a line of its own.
    fn term_split(&self, w: WindowId, m: Motion) -> Option<usize> {
        if !matches!(
            m,
            Motion::LineStart | Motion::LineEnd | Motion::FirstNonWhitespace
        ) {
            return None;
        }
        self.term_cmd_start(w)
    }

    pub(crate) fn term_cmd_start(&self, w: WindowId) -> Option<usize> {
        let b = self.buffer(self.focused_buffer(w))?;
        b.term.as_ref()?.editable_start(&b.text)
    }

    /// Autopairs apply: the option is on and the focused buffer is plain
    /// text (not an explorer, item list, multibuffer or terminal).
    fn autopairs_on(&self, w: WindowId) -> bool {
        self.window_options(w).autopairs
            && self.buffer(self.focused_buffer(w)).is_some_and(|b| {
                b.explorer.is_none() && b.items.is_none() && b.multi.is_none() && b.term.is_none()
            })
    }

    /// Whether char `at` of `buf` lies strictly inside a string or comment
    /// node of any syntax layer (nvim-autopairs' `check_ts`).
    fn in_string_or_comment(&self, buf: BufferId, at: usize) -> bool {
        let Some(b) = self.buffer(buf) else {
            return false;
        };
        let Some(syn) = &b.syntax else {
            return false;
        };
        let byte = b.text.char_to_byte(at.min(b.text.len_chars()));
        syn.layers.iter().any(|l| {
            let mut node = l.tree.root_node().descendant_for_byte_range(byte, byte);
            while let Some(n) = node {
                let kind = n.kind();
                if (kind.contains("string") || kind.contains("comment"))
                    && n.start_byte() < byte
                    && byte < n.end_byte()
                {
                    return true;
                }
                node = n.parent();
            }
            false
        })
    }

    fn window_options(&self, w: WindowId) -> Options {
        let Some(win) = self.window(w) else {
            return Options::default();
        };
        match self.pane(win.focus) {
            Some(p) => self.buffer_options(w, p.buffer),
            None => win.options.clone(),
        }
    }

    /// Highlights window `w`'s selection for `YANK_FLASH`.
    fn flash_yank(&mut self, w: WindowId) {
        let v = self.view(w);
        let ranges = v.sel.ranges().iter().map(|r| (r.from(), r.to())).collect();
        self.flash_ranges(w, ranges, crate::core::session::YANK_FLASH);
    }

    /// Draws char `ranges` of the focused buffer with `IncSearch` for `dur`
    /// (or until the buffer changes): the yank flash, also `neo.highlight`.
    pub(crate) fn flash_ranges(
        &mut self,
        w: WindowId,
        ranges: Vec<(usize, usize)>,
        dur: std::time::Duration,
    ) {
        let pane = self.focused_pane_id(w);
        let buffer = self.focused_buffer(w);
        let Some(version) = self.buffer(buffer).map(|b| b.version) else {
            return;
        };
        self.window_mut(w).expect("window exists").yank_flash =
            Some(crate::core::session::YankFlash {
                pane,
                buffer,
                version,
                ranges,
                until: std::time::Instant::now() + dur,
            });
    }

    fn clamp_term_edit(
        &self,
        w: WindowId,
        cs: ChangeSet,
        after: Selection,
    ) -> (ChangeSet, Selection) {
        let buf = self.focused_buffer(w);
        if let Some(b) = self.buffer(buf)
            && let Some(t) = &b.term
            && let Some(cmd_start) = t.editable_start(&b.text)
        {
            return crate::core::term_buffers::clamp_term_delete(&cs, cmd_start, &after);
        }
        (cs, after)
    }

    fn collect_yank(&self, w: WindowId, register: char) -> Result<Vec<String>, ActionError> {
        // Validate register name before applying the edit (matches Registers::set).
        if !matches!(register, '_' | '"' | '/' | '@' | '+' | '*' | 'a'..='z' | '0'..='9') {
            return Err(failed(format!("invalid register: {register}")));
        }
        let v = self.view(w);
        Ok(v.sel
            .ranges()
            .iter()
            .map(|r| v.text.slice(r.from()..r.to()).to_string())
            .collect())
    }

    fn store_yank(
        &mut self,
        w: WindowId,
        register: char,
        values: Vec<String>,
        is_yank: bool,
    ) -> Result<(), ActionError> {
        // vim: an unnamed yank also lands in `0`; every delete or change
        // (to any register but the black hole) shifts into `1`-`9`.
        if is_yank && register == '"' {
            let _ = self.registers_mut().set('0', values.clone());
        } else if !is_yank && register != '_' {
            self.registers_mut().push_delete(values.clone());
        }
        self.write_clipboard(w, register, values.clone())
            .map_err(|c| failed(format!("invalid register: {c}")))?;
        if register == '"' {
            let mode = self.window_options(w).clipboard;
            let mirror = match mode {
                crate::core::options::ClipboardMode::None => false,
                crate::core::options::ClipboardMode::UnnamedPlus => true,
                crate::core::options::ClipboardMode::YankOnly => is_yank,
            };
            if mirror {
                self.write_clipboard(w, '+', values)
                    .map_err(|c| failed(format!("invalid register: {c}")))?;
            }
        }
        Ok(())
    }

    fn yank(&mut self, w: WindowId, register: char) -> Result<(), ActionError> {
        let values = self.collect_yank(w, register)?;
        self.store_yank(w, register, values, true)
    }

    /// Runs an edit builder `count` times as a single revision.
    fn repeat_edit(
        &mut self,
        w: WindowId,
        count: usize,
        build: &dyn Fn(&Rope, &Selection) -> (ChangeSet, Selection),
    ) {
        let v = self.view(w);
        let (mut text, mut sel) = (v.text.clone(), v.sel);
        let mut all = ChangeSet::new(text.len_chars());
        for _ in 0..count {
            let (cs, next) = build(&text, &sel);
            cs.apply(&mut text);
            all = all.compose(cs);
            sel = next;
        }
        self.edit(w, all, sel, None);
    }

    fn step_history(&mut self, w: WindowId, kind: Hist, n: usize) -> Result<(), ActionError> {
        let focus = self.focused_pane_id(w);
        let buf = self.focused_buffer(w);
        if self.buffer(buf).is_some_and(|b| b.multi.is_some()) {
            let kind = match kind {
                Hist::Undo => MultiHist::Undo,
                Hist::Redo => MultiHist::Redo,
                Hist::Earlier | Hist::Later => {
                    return Err(failed("time travel isn't available in a multibuffer"));
                }
            };
            self.multi_history(w, buf, kind, n);
            return Ok(());
        }
        let steps = match kind {
            Hist::Undo | Hist::Redo => n.max(1),
            Hist::Earlier | Hist::Later => 1,
        };
        let insert = self.window(w).is_some_and(|win| win.mode == Mode::Insert);
        let mut done = 0;
        for _ in 0..steps {
            let Some(b) = self.buffer_mut(buf) else {
                return Ok(());
            };
            let step = match kind {
                Hist::Undo => b.undo(),
                Hist::Redo => b.redo(),
                Hist::Earlier => b.earlier(n),
                Hist::Later => b.later(n),
            };
            let Some((cs, sel)) = step else { break };
            // Insert mode works on gaps, Normal on one-char selections.
            let sel = if insert {
                edit::gaps_at(&sel, |r| r.cursor())
            } else {
                let text = &self.buffer(buf).expect("buffer exists").text;
                sel.transform(|r| {
                    if r.is_empty() {
                        Range::point(r.head, text.len_chars())
                    } else {
                        r
                    }
                })
            };
            self.sync_panes(Some((focus, sel)), buf, &cs);
            if let Some(b) = self.buffer_mut(buf)
                && let Some(t) = b.term.as_mut()
            {
                t.draft_dirty = true;
            }
            done += 1;
        }
        if done < steps {
            let msg = match kind {
                Hist::Undo | Hist::Earlier => "already at oldest change",
                Hist::Redo | Hist::Later => "already at newest change",
            };
            self.set_message(w, msg, false);
        }
        Ok(())
    }

    /// Puts the pane a search prompt started from back to its selection
    /// and scroll.
    pub(crate) fn restore_search_origin(&mut self, w: WindowId) {
        let Some((pane, sel, scroll)) = self.window(w).and_then(|x| x.search_origin.clone()) else {
            return;
        };
        if let Some(p) = self.pane_mut(pane) {
            p.selection = sel;
            p.scroll = scroll;
        }
    }

    /// While a search prompt is open: searches for its line from where
    /// the prompt started and selects the match. No match, or a regex
    /// that doesn't compile yet, leaves the starting selection.
    pub(crate) fn incsearch(&mut self, w: WindowId) {
        self.restore_search_origin(w);
        let Some(win) = self.window(w) else { return };
        let (Some((pane, sel, _)), Some(prompt)) = (&win.search_origin, &win.prompt) else {
            return;
        };
        let PromptKind::Search { forward } = prompt.kind else {
            return;
        };
        if prompt.line.is_empty() || *pane != win.focus {
            return;
        }
        let v = self.view(w);
        let primary = sel.primary();
        let from = if forward {
            primary.cursor()
        } else {
            primary.from()
        };
        let opts = self.window_options(w);
        let Ok(Some((range, _))) = find(
            &v.text,
            &prompt.line,
            from,
            forward,
            opts.ignorecase,
            opts.smartcase,
        ) else {
            return;
        };
        let next = if v.mode == Mode::Extend {
            sel.clone().push(range)
        } else {
            sel.clone().replace_primary(range)
        };
        self.set_selection(w, next);
        self.ensure_cursor_visible(w);
    }

    /// While a search prompt is open (flash's search mode): label its
    /// matches for the render, nearest first, with no backdrop. A label
    /// is only given to a character that cannot continue the pattern
    /// (the pattern plus it matches nothing), so typing a pattern
    /// character is never mistaken for a label. The match at the cursor
    /// stays unlabeled.
    pub(crate) fn update_search_flash(&mut self, w: WindowId) {
        let win = self.window(w).expect("window exists");
        let Some(prompt) = &win.prompt else { return };
        if !matches!(prompt.kind, PromptKind::Search { .. }) {
            return;
        }
        let pattern = prompt.line.clone();
        let pane_id = win.focus;
        let labels = win.search_labels;
        let opts = self.window_options(w);
        if pattern.is_empty() || !labels {
            self.window_mut(w).expect("window exists").flash = None;
            return;
        }
        let vis_lines = self
            .focused_viewport(w)
            .map_or(0..0, |vp| vp.visible_lines());
        let v = self.view(w);
        let cur = v.sel.primary().cursor();
        let text = &v.text;
        let vis_start = text.line_to_char(vis_lines.start.min(text.len_lines()));
        let vis_end = text.line_to_char(vis_lines.end.min(text.len_lines()));
        let buf = self.focused_buffer(w);
        let clear = |s: &mut Session| {
            if let Some(win) = s.window_mut(w) {
                win.flash = None;
            }
        };
        let ins = crate::core::search::insensitive(&pattern, opts.ignorecase, opts.smartcase);
        let Ok(re) = crate::core::search::build(&pattern, ins) else {
            clear(self);
            return;
        };
        let mut ms = matches_in(text, &re, vis_start..vis_end);
        if ms.is_empty() {
            clear(self);
            return;
        }
        ms.sort_by_key(|r| (r.from().abs_diff(cur), r.from()));
        let mut matches = Vec::with_capacity(ms.len());
        let mut cand = FLASH_LABELS.chars();
        for r in ms {
            let current = r.from() <= cur && cur < r.to();
            let label = if current {
                None
            } else {
                let mut found = None;
                for c in cand.by_ref() {
                    let cont = crate::core::search::build(&format!("{pattern}{c}"), ins)
                        .is_ok_and(|re2| !matches_in(text, &re2, vis_start..vis_end).is_empty());
                    if !cont {
                        found = Some(c);
                        break;
                    }
                }
                found
            };
            matches.push(FlashMatch {
                pane: pane_id,
                start: r.from(),
                end: r.to(),
                label,
                current,
                rainbow: None,
            });
        }
        self.window_mut(w).expect("window exists").flash = Some(Flash {
            panes: vec![(pane_id, buf)],
            backdrop: false,
            matches,
        });
    }

    /// A label key while a search prompt is open: jump to its match as
    /// submitting the search there would. True when `ch` is a label.
    pub(crate) fn search_label_jump(&mut self, w: WindowId, ch: char) -> bool {
        let win = self.window(w).expect("window exists");
        let Some(flash) = &win.flash else {
            return false;
        };
        let Some(m) = flash.matches.iter().find(|m| m.label == Some(ch)) else {
            return false;
        };
        let target = Range::new(m.start, m.end);
        let pattern = win
            .prompt
            .as_ref()
            .map_or_else(String::new, |p| p.line.clone());
        self.restore_search_origin(w);
        let win = self.window_mut(w).expect("window exists");
        win.prompt = None;
        win.flash = None;
        win.search_origin = None;
        let _ = self.registers_mut().set('/', vec![pattern]);
        self.window_mut(w).expect("window exists").hlsearch = true;
        let v = self.view(w);
        let sel = if v.mode == Mode::Extend {
            v.sel.push(target)
        } else {
            v.sel.replace_primary(target)
        };
        self.set_selection(w, sel);
        self.ensure_cursor_visible(w);
        true
    }

    /// The `:s` regex and its changes in the focused pane, before any edit
    /// (also the live preview's source).
    pub(crate) fn substitute_changes(
        &self,
        w: WindowId,
        sub: &crate::core::substitute::Subst,
    ) -> Result<(String, Vec<crate::core::substitute::Change>), ActionError> {
        use crate::core::substitute;
        let pattern = if sub.pattern.is_empty() {
            self.search_pattern()?
        } else {
            sub.pattern.clone()
        };
        let opts = self.window_options(w);
        let ins = sub.insensitive.unwrap_or_else(|| {
            crate::core::search::insensitive(&pattern, opts.ignorecase, opts.smartcase)
        });
        let re = crate::core::search::build(&pattern, ins).map_err(|e| failed(e.to_string()))?;
        let v = self.view(w);
        let rows = if sub.whole {
            std::iter::once(0..v.text.len_lines()).collect()
        } else {
            substitute::selection_rows(&v.text, &v.sel)
        };
        Ok((
            pattern,
            substitute::changes(&v.text, &rows, sub, &re, v.le.as_str()),
        ))
    }

    /// Recomputes the `:s` preview from the open command prompt (none
    /// when it is not a valid `:s` or matches nothing).
    pub(crate) fn update_subst_preview(&mut self, w: WindowId) {
        let line = self
            .window(w)
            .and_then(|win| win.prompt.as_ref())
            .filter(|p| p.kind == PromptKind::Command)
            .map(|p| p.line.clone());
        let preview = line
            .and_then(|l| crate::core::substitute::parse(l.trim()))
            .and_then(Result::ok)
            .and_then(|sub| self.substitute_changes(w, &sub).ok())
            .filter(|(_, cs)| !cs.is_empty())
            .map(|(_, cs)| {
                let v = self.view(w);
                crate::core::substitute::Preview {
                    pane: self.window(w).expect("window exists").focus,
                    buffer: self.focused_buffer(w),
                    matches: cs.iter().map(|c| c.from..c.to).collect(),
                    lines: crate::core::substitute::preview_lines(&v.text, &cs),
                }
            });
        if let Some(win) = self.window_mut(w) {
            win.subst_preview = preview;
        }
    }

    fn substitute(
        &mut self,
        w: WindowId,
        sub: &crate::core::substitute::Subst,
    ) -> Result<(), ActionError> {
        let (pattern, changes) = self.substitute_changes(w, sub)?;
        if changes.is_empty() {
            return Err(failed("pattern not found"));
        }
        let v = self.view(w);
        let n = changes.len();
        let mut lines: Vec<usize> = changes.iter().map(|c| c.row).collect();
        lines.dedup();
        let cs = ChangeSet::from_changes(
            v.text.len_chars(),
            changes.into_iter().map(|c| (c.from, c.to, Some(c.text))),
        );
        let after = cs.map_selection(&v.sel);
        let _ = self.registers_mut().set('/', vec![pattern]);
        if self.edit(w, cs, after, None) {
            let s = |k: usize| if k == 1 { "" } else { "s" };
            let msg = format!(
                "{n} substitution{} on {} line{}",
                s(n),
                lines.len(),
                s(lines.len())
            );
            self.set_message(w, msg, false);
        }
        Ok(())
    }

    fn search_pattern(&self) -> Result<String, ActionError> {
        self.registers()
            .get('/')
            .and_then(|v| v.first().cloned())
            .ok_or_else(|| failed("pattern not found"))
    }

    fn unfreeze(&mut self, pane: PaneId) {
        let Some(p) = self.pane_mut(pane) else { return };
        if let Some(f) = p.frozen().cloned() {
            p.selection = f;
        }
        p.frozen = None;
    }

    fn search(&mut self, w: WindowId, pattern: &str, forward: bool) -> Result<(), ActionError> {
        let v = self.view(w);
        let opts = self.window_options(w);
        let primary = v.sel.primary();
        let from = if forward {
            primary.cursor()
        } else {
            primary.from()
        };
        let found = find(
            &v.text,
            pattern,
            from,
            forward,
            opts.ignorecase,
            opts.smartcase,
        )
        .map_err(|e| failed(format!("invalid pattern: {e}")))?;
        let Some((range, wrapped)) = found else {
            return Err(failed("pattern not found"));
        };
        // Helix: Extend adds the match, Normal moves only the primary.
        let sel = if v.mode == Mode::Extend {
            v.sel.push(range)
        } else {
            v.sel.replace_primary(range)
        };
        self.set_selection(w, sel);
        if wrapped {
            self.set_message(w, "search wrapped", false);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::core::ids::PaneId;
    use crate::core::key::{Key, KeyCode};
    use crate::core::session::{Pane, SpaceRequest};
    use Action::*;

    pub(crate) struct Fx {
        pub(crate) _tmp: tempfile::TempDir,
        pub(crate) s: Session,
        pub(crate) w: WindowId,
    }

    pub(crate) fn fx(width: u16, height: u16) -> Fx {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("proj");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let mut s = Session::new("t");
        // Screen-exact tests use every row; statusline tests turn it on.
        s.config.options.statusline = Some(false);
        s.which_key_delay = std::time::Duration::ZERO;
        let w = s.attach(&root, &SpaceRequest::Auto, width, height);
        Fx { _tmp: tmp, s, w }
    }

    impl Fx {
        pub(crate) fn win(&self) -> &crate::core::session::Window {
            self.s.window(self.w).unwrap()
        }
        pub(crate) fn focus(&self) -> PaneId {
            self.win().focus
        }
        pub(crate) fn buffer_of(&self, p: PaneId) -> crate::core::ids::BufferId {
            self.s.pane(p).unwrap().buffer
        }
        pub(crate) fn scroll(&self) -> usize {
            self.s.pane(self.focus()).unwrap().scroll
        }
        pub(crate) fn open_text(&mut self, body: &str) {
            let p = self._tmp.path().join("f.txt");
            std::fs::write(&p, body).unwrap();
            self.s
                .apply(
                    self.w,
                    OpenFile {
                        path: p,
                        force: false,
                    },
                )
                .unwrap();
        }
        pub(crate) fn do_(&mut self, a: Action) {
            self.s.apply(self.w, a).unwrap();
        }
        pub(crate) fn do_err(&mut self, a: Action) -> ActionError {
            self.s.apply(self.w, a).unwrap_err()
        }
        pub(crate) fn with(
            &mut self,
            a: Action,
            count: usize,
            register: char,
        ) -> Result<(), ActionError> {
            self.s.apply_with(
                self.w,
                a,
                Ctx {
                    count,
                    register,
                    has_count: true,
                },
            )
        }
        pub(crate) fn text(&self) -> String {
            let b = self.buffer_of(self.focus());
            self.s.buffer(b).unwrap().text.to_string()
        }
        pub(crate) fn sel(&self) -> Selection {
            self.selection_of(self.focus())
        }
        pub(crate) fn set_sel(&mut self, r: Range) {
            let p = self.focus();
            self.s.pane_mut(p).unwrap().selection = Selection::single(r);
        }
        pub(crate) fn mode(&self) -> Mode {
            self.win().mode
        }
        pub(crate) fn message(&self) -> Option<crate::core::session::Message> {
            self.win().message.clone()
        }
        pub(crate) fn focused_pane(&self) -> &Pane {
            self.s.pane(self.focus()).unwrap()
        }
        pub(crate) fn selection_of(&self, p: PaneId) -> Selection {
            self.s.pane(p).unwrap().selection.clone()
        }
        pub(crate) fn open_lines(&mut self, n: usize) {
            let body = (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join("\n");
            let p = self._tmp.path().join("f.txt");
            std::fs::write(&p, body).unwrap();
            self.s
                .apply(
                    self.w,
                    OpenFile {
                        path: p,
                        force: false,
                    },
                )
                .unwrap();
        }
    }

    #[test]
    fn split_focuses_new_pane_same_buffer() {
        let mut f = fx(80, 24);
        let old = f.focus();
        f.s.apply(f.w, SplitPane(Axis::Row)).unwrap();
        assert_eq!(f.win().layout.panes().len(), 2);
        assert_ne!(f.focus(), old);
        assert_eq!(f.buffer_of(f.focus()), f.buffer_of(old));
    }

    #[test]
    fn split_copies_scroll() {
        let mut f = fx(80, 24);
        f.open_lines(50);
        f.s.apply(f.w, ScrollLines(7)).unwrap();
        f.s.apply(f.w, SplitPane(Axis::Column)).unwrap();
        assert_eq!(f.scroll(), 7);
    }

    #[test]
    fn file_indentation_beats_global_but_not_set() {
        let mut f = fx(40, 10);
        f.open_text("a\n  b\n    c\n  d\n");
        let opts = |f: &Fx| f.s.buffer_options(f.w, f.s.focused_buffer(f.w));
        assert_eq!((opts(&f).indent_width, opts(&f).tab_width), (2, 2));
        for a in crate::core::typed::parse("set indent_width=8").unwrap() {
            f.do_(a);
        }
        assert_eq!(opts(&f).indent_width, 8);
        for a in crate::core::typed::parse("set detect_indent=false").unwrap() {
            f.do_(a);
        }
        assert_eq!(opts(&f).tab_width, 4);
    }

    #[test]
    fn cd_and_pwd() {
        let mut f = fx(40, 10);
        let root = f.root();
        std::fs::create_dir(root.join("sub")).unwrap();
        let msg = |f: &Fx| {
            f.s.window(f.w)
                .unwrap()
                .message
                .as_ref()
                .unwrap()
                .text
                .clone()
        };
        for a in crate::core::typed::parse("cd sub").unwrap() {
            f.do_(a);
        }
        assert_eq!(f.s.resolve_path(f.w, Path::new("x")), root.join("sub/x"));
        for a in crate::core::typed::parse("pwd").unwrap() {
            f.do_(a);
        }
        assert_eq!(msg(&f), root.join("sub").display().to_string());
        assert!(
            f.s.apply(f.w, Action::ChangeDir(Some("nope".into())))
                .is_err()
        );
    }

    #[test]
    fn version_command() {
        let mut f = fx(40, 10);
        for a in crate::core::typed::parse("version").unwrap() {
            f.do_(a);
        }
        let msg = f.s.window(f.w).unwrap().message.as_ref().unwrap();
        assert!(!msg.error);
        assert_eq!(
            msg.text,
            format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn kill_server_command() {
        let mut f = fx(40, 10);
        assert!(!f.s.is_finished());
        for a in crate::core::typed::parse("kill-server").unwrap() {
            f.do_(a);
        }
        assert!(f.s.is_finished());

        // Dirty buffer refuses without force when `confirm` is off, and
        // prompts when `confirm` is on; `:kill-server!` forces shutdown.
        let mut f = fx(40, 10);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dirty.txt");
        std::fs::write(&path, "hi\n").unwrap();
        f.do_(OpenFile { path, force: false });
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('!'));
        f.do_(ExitInsert);

        assert!(f.s.apply(f.w, Action::KillServer { force: false }).is_err());
        assert!(!f.s.is_finished());

        f.do_(SetOption {
            name: "confirm".into(),
            value: "true".into(),
        });
        f.do_(Action::KillServer { force: false });
        assert!(f.win().confirm.is_some());
        assert!(!f.s.is_finished());

        for a in crate::core::typed::parse("kill-server!").unwrap() {
            f.do_(a);
        }
        assert!(f.s.is_finished());
    }

    #[test]
    fn pane_swap_resize_zoom() {
        let mut f = fx(81, 24);
        let a = f.focus();
        f.do_(SplitPane(Axis::Row));
        let b = f.focus();
        f.do_(SwapPane(Direction::Left));
        assert_eq!(f.win().layout.tiled_panes(), vec![b, a]);
        assert_eq!(f.focus(), b);
        f.with(ResizePane(Axis::Row, 1), 5, '"').unwrap();
        let width = |f: &Fx, p| {
            let area = f.s.window_area(f.w);
            f.win()
                .layout
                .rects(area)
                .into_iter()
                .find(|r| r.0 == p)
                .unwrap()
                .1
                .width
        };
        assert_eq!((width(&f, b), width(&f, a)), (45, 35));
        f.do_(EqualizePanes);
        assert_eq!(width(&f, b), 40);
        f.do_(ZoomPane);
        assert_eq!(f.win().layout.zoomed(), Some(b));
        // Moving focus unzooms.
        f.do_(FocusPane(Direction::Right));
        assert_eq!((f.focus(), f.win().layout.zoomed()), (a, None));
        f.do_(ResizePane(Axis::Column, 1));
        assert!(f.message().is_some());
    }

    /// A centred float holding two new panes on the focused buffer.
    fn open_float(f: &mut Fx) -> (crate::core::ids::PanelId, PaneId, PaneId) {
        use crate::core::layout::{Dim, PanelSpec, Place, Tree};
        let buf = f.buffer_of(f.focus());
        let (a, b) = (f.s.new_pane(buf), f.s.new_pane(buf));
        let spec = PanelSpec {
            place: Place::Float {
                width: Dim::Frac(0.8),
                height: Dim::Frac(0.8),
                row: None,
                col: None,
            },
            border: true,
            title: Some("T".into()),
            input: None,
            tree: crate::core::layout::Tree::Split(Axis::Row, vec![Tree::Pane(a), Tree::Pane(b)]),
        };
        let id = f.s.open_panel(f.w, spec, a);
        (id, a, b)
    }

    #[test]
    fn closing_float_panes_refocuses_origin() {
        let mut f = fx(80, 24);
        let origin = f.focus();
        let (id, a, b) = open_float(&mut f);
        assert_eq!(f.focus(), a);
        f.s.apply(f.w, FocusPane(Direction::Right)).unwrap();
        assert_eq!(f.focus(), b);
        f.s.apply(f.w, FocusPane(Direction::Right)).unwrap();
        assert_eq!(f.focus(), b);
        // Closing one pane closes the whole panel.
        f.s.apply(f.w, ClosePane { force: false }).unwrap();
        assert_eq!(f.focus(), origin);
        assert!(f.win().layout.panel(id).is_none());
        assert!(f.s.pane(a).is_none() && f.s.pane(b).is_none());
        assert!(f.s.window(f.w).is_some());
    }

    #[test]
    fn close_panel_drops_panes_and_refocuses() {
        let mut f = fx(80, 24);
        let origin = f.focus();
        let (id, a, _) = open_float(&mut f);
        // The float's pane rect drives scrolling.
        assert_eq!(f.s.focused_height_for_test(f.w), 17);
        f.s.close_panel(f.w, id);
        assert_eq!(f.focus(), origin);
        assert!(f.s.pane(a).is_none());
        assert_eq!(f.win().layout.panes(), vec![origin]);
    }

    #[test]
    fn last_tiled_pane_detaches_despite_panel() {
        let mut f = fx(80, 24);
        let origin = f.focus();
        open_float(&mut f);
        f.s.window_mut(f.w).unwrap().focus = origin;
        f.s.apply(f.w, ClosePane { force: false }).unwrap();
        assert!(!f.s.window(f.w).unwrap().is_attached());
    }

    #[test]
    fn close_pane_refocuses_previous() {
        let mut f = fx(80, 24);
        f.s.apply(f.w, SplitPane(Axis::Row)).unwrap();
        f.s.apply(f.w, SplitPane(Axis::Row)).unwrap();
        let panes = f.win().layout.panes();
        assert_eq!(f.focus(), panes[2]);
        f.s.apply(f.w, ClosePane { force: false }).unwrap();
        assert_eq!(f.focus(), panes[1]);
        assert_eq!(f.win().layout.panes(), vec![panes[0], panes[1]]);
        assert!(f.s.pane(panes[2]).is_none());
    }

    #[test]
    fn close_first_pane_focuses_new_first() {
        let mut f = fx(80, 24);
        f.s.apply(f.w, SplitPane(Axis::Row)).unwrap();
        f.s.apply(f.w, FocusPane(Direction::Left)).unwrap();
        let panes = f.win().layout.panes();
        f.s.apply(f.w, ClosePane { force: false }).unwrap();
        assert_eq!(f.focus(), panes[1]);
    }

    #[test]
    fn close_last_pane_detaches() {
        let mut f = fx(80, 24);
        f.s.apply(f.w, ClosePane { force: false }).unwrap();
        assert!(!f.s.window(f.w).unwrap().is_attached());
    }

    #[test]
    fn focus_moves_by_direction() {
        let mut f = fx(80, 24);
        let p1 = f.focus();
        f.s.apply(f.w, SplitPane(Axis::Row)).unwrap();
        f.s.apply(f.w, FocusPane(Direction::Left)).unwrap();
        assert_eq!(f.focus(), p1);
        f.s.apply(f.w, FocusPane(Direction::Left)).unwrap();
        assert_eq!(f.focus(), p1);
    }

    #[test]
    fn scroll_clamps() {
        let mut f = fx(80, 24);
        f.open_lines(10);
        f.s.apply(f.w, ScrollLines(-5)).unwrap();
        assert_eq!(f.scroll(), 0);
        f.s.apply(f.w, ScrollLines(100)).unwrap();
        assert_eq!(f.scroll(), 9);
        f.s.apply(f.w, ScrollLines(-3)).unwrap();
        assert_eq!(f.scroll(), 6);
    }

    #[test]
    fn half_page_uses_pane_height() {
        let mut f = fx(80, 21);
        f.open_lines(100);
        f.s.apply(f.w, ScrollHalfPage { down: true }).unwrap();
        assert_eq!(f.scroll(), 10);
        f.s.apply(f.w, ScrollHalfPage { down: false }).unwrap();
        assert_eq!(f.scroll(), 0);
    }

    #[test]
    fn open_file_action_and_error() {
        let mut f = fx(80, 24);
        f.open_lines(3);
        let b = f.buffer_of(f.focus());
        assert!(f.s.buffer(b).unwrap().path.is_some());
        let bad = f._tmp.path().join("bad");
        std::fs::write(&bad, b"\xff\xfe").unwrap();
        let r = f.s.apply(
            f.w,
            OpenFile {
                path: bad,
                force: false,
            },
        );
        assert!(matches!(r, Err(ActionError::Open(OpenError::InvalidUtf8))));
        // A directory opens its explorer.
        let dir = f._tmp.path().to_path_buf();
        f.do_(OpenFile {
            path: dir,
            force: false,
        });
        let b = f.buffer_of(f.focus());
        assert!(f.s.buffer(b).unwrap().explorer.is_some());
    }

    #[test]
    fn close_window_action() {
        let mut f = fx(80, 24);
        f.s.apply(f.w, CloseWindow { force: false }).unwrap();
        assert!(f.s.window(f.w).is_none());
    }

    #[test]
    fn close_space_via_action_removes_sibling_windows() {
        let mut f = fx(80, 24);
        let root = f._tmp.path().join("proj");
        let w2 = f.s.attach(&root, &SpaceRequest::Auto, 80, 24);
        assert_ne!(f.w, w2);
        f.s.apply(f.w, CloseSpace { force: false }).unwrap();
        assert!(f.s.window(w2).is_none());
        assert!(f.s.window(f.w).is_none());
    }

    #[test]
    fn rename_space_command_and_prompt() {
        let mut f = fx(80, 24);
        let space = f.win().space;
        assert_eq!(f.s.space(space).unwrap().name, "proj");

        let key = |code| Key {
            code,
            mods: Default::default(),
        };
        let type_str = |f: &mut Fx, s: &str| {
            for c in s.chars() {
                f.s.handle_key(f.w, Key::char(c));
            }
        };

        // `:rename-space backend` via command prompt.
        f.s.handle_key(f.w, Key::char(':'));
        type_str(&mut f, "rename-space backend");
        f.s.handle_key(f.w, key(KeyCode::Enter));
        assert_eq!(f.s.space(space).unwrap().name, "backend");

        // `:rename-space` alone restores the directory name.
        f.s.handle_key(f.w, Key::char(':'));
        type_str(&mut f, "rename-space");
        f.s.handle_key(f.w, key(KeyCode::Enter));
        assert_eq!(f.s.space(space).unwrap().name, "proj");

        // `RenameSpacePrompt` prefills the current name; Esc cancels.
        f.do_(RenameSpacePrompt);
        let p = f.win().prompt.as_ref().unwrap();
        assert_eq!(p.kind, PromptKind::RenameSpace);
        assert_eq!(p.prefix_text(), "rename space: ");
        assert_eq!(p.line, "proj");
        f.s.handle_key(f.w, key(KeyCode::Esc));
        assert!(f.win().prompt.is_none());
        assert_eq!(f.s.space(space).unwrap().name, "proj");

        // Submitting a new name from the prompt renames the space.
        f.do_(RenameSpacePrompt);
        f.s.handle_key(f.w, Key::ctrl('u'));
        type_str(&mut f, "api");
        f.s.handle_key(f.w, key(KeyCode::Enter));
        assert_eq!(f.s.space(space).unwrap().name, "api");

        // Submitting an empty name from the prompt reports an error.
        f.do_(RenameSpacePrompt);
        f.s.handle_key(f.w, Key::ctrl('u'));
        f.s.handle_key(f.w, key(KeyCode::Enter));
        assert_eq!(
            f.win().message.as_ref().unwrap().text,
            "space name cannot be empty"
        );
        assert!(f.win().message.as_ref().unwrap().error);
        assert_eq!(f.s.space(space).unwrap().name, "api");

        // Renaming to another space's name shows an error.
        let other = f._tmp.path().join("other");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        f.s.attach(&other, &SpaceRequest::Auto, 80, 24);
        let err =
            f.s.apply(f.w, RenameSpace(Some("other".into())))
                .unwrap_err();
        assert_eq!(err.to_string(), "space \"other\" already exists");
        assert_eq!(f.s.space(space).unwrap().name, "api");
    }

    #[test]
    fn apply_unknown_window_errors() {
        let mut f = fx(80, 24);
        let r = f.s.apply(WindowId(999), ClosePane { force: false });
        assert!(matches!(r, Err(ActionError::NoSuchWindow)));
        let r = f.s.apply(
            WindowId(999),
            OpenFile {
                path: PathBuf::from("/x"),
                force: false,
            },
        );
        assert!(matches!(r, Err(ActionError::NoSuchWindow)));
    }

    #[test]
    fn insert_session_is_one_undo_step() {
        let mut f = fx(80, 24);
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('a'));
        f.do_(InsertChar('b'));
        f.do_(ExitInsert);
        assert_eq!(f.text(), "ab");
        assert_eq!(f.mode(), Mode::Normal);
        f.do_(Undo);
        assert_eq!(f.text(), "");
    }

    #[test]
    fn change_plus_typing_one_step() {
        let mut f = fx(80, 24);
        f.open_text("foo bar");
        f.do_(Move(Motion::NextWordStart));
        f.do_(Change);
        f.do_(InsertChar('X'));
        f.do_(ExitInsert);
        assert_eq!(f.text(), "Xbar");
        f.do_(Undo);
        assert_eq!(f.text(), "foo bar");
    }

    #[test]
    fn yank_named_register_and_paste() {
        let mut f = fx(80, 24);
        f.open_text("ab");
        f.set_sel(Range::new(0, 1));
        f.with(Yank, 1, 'a').unwrap();
        f.with(Paste { before: false }, 1, 'a').unwrap();
        assert_eq!(f.text(), "aab");
        assert_eq!(f.s.registers().get('a').unwrap(), ["a"]);
    }

    #[test]
    fn paste_empty_register_fails() {
        let mut f = fx(80, 24);
        let r = f.with(Paste { before: false }, 1, 'q');
        assert!(matches!(r, Err(ActionError::Failed(m)) if m == "register is empty"));
    }

    #[test]
    fn invalid_register_fails() {
        let mut f = fx(80, 24);
        f.open_text("ab");
        let r = f.with(Yank, 1, '!');
        assert!(matches!(r, Err(ActionError::Failed(m)) if m == "invalid register: !"));
    }

    #[test]
    fn extend_mode_motion_extends() {
        let mut f = fx(80, 24);
        f.open_text("foo bar baz");
        f.do_(ToggleExtend);
        f.do_(Move(Motion::NextWordStart));
        f.do_(Move(Motion::NextWordStart));
        assert_eq!(f.sel().primary(), Range::new(0, 8));
    }

    #[test]
    fn concurrent_edit_maps_other_pane() {
        let mut f = fx(80, 24);
        f.open_text("hello world");
        let a = f.focus();
        f.do_(SplitPane(Axis::Row));
        let b = f.focus();
        f.set_sel(Range::new(6, 11));
        f.do_(FocusPane(Direction::Left));
        assert_eq!(f.focus(), a);
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('X'));
        f.do_(InsertChar('Y'));
        assert_eq!(f.text(), "XYhello world");
        assert_eq!(f.selection_of(b).primary(), Range::new(8, 13));
    }

    #[test]
    fn vertical_moves_keep_their_column_across_short_lines() {
        let mut f = fx(80, 24);
        f.open_text("abcdef\nab\nabcdef\n");
        f.set_sel(Range::new(4, 5));
        f.do_(Move(Motion::LineDown));
        assert_eq!(f.sel().primary().cursor(), 8); // the last char of "ab", not its EOL
        f.do_(Move(Motion::LineDown));
        assert_eq!(f.sel().primary().cursor(), 14); // column 4 again
        // Any other selection change forgets the column.
        f.do_(Move(Motion::LineUp));
        f.do_(Move(Motion::CharLeft));
        f.do_(Move(Motion::LineDown));
        assert_eq!(f.sel().primary().cursor(), 10); // "a" of line 1 is column 0
    }

    #[test]
    fn vertical_moves_use_display_columns() {
        let mut f = fx(80, 24);
        f.open_text("\tx\n    y\n");
        f.set_sel(Range::new(1, 2)); // "x", at display column 4
        f.do_(Move(Motion::LineDown));
        assert_eq!(f.sel().primary().cursor(), 7); // "y"
    }

    #[test]
    fn reload_takes_the_file_as_one_undo_step() {
        let mut f = fx(80, 24);
        f.open_text("one\ntwo\nthree\n");
        f.do_(SplitPane(Axis::Row));
        f.set_sel(Range::new(10, 11)); // "h" of "three", in the new pane
        let p = f._tmp.path().join("f.txt");
        std::fs::write(&p, "one\n2\nthree\n").unwrap();
        f.do_(Reload { force: false });
        assert_eq!(f.text(), "one\n2\nthree\n");
        assert_eq!(f.sel().primary(), Range::new(8, 9));
        let b = f.buffer_of(f.focus());
        assert!(!f.s.buffer(b).unwrap().modified());
        assert_eq!(f.message().unwrap().text, "reloaded \"f.txt\"");
        f.do_(Undo);
        assert_eq!(f.text(), "one\ntwo\nthree\n");
        assert!(f.s.buffer(b).unwrap().modified());
        // Modified: refused without `!`.
        let e = f.do_err(Reload { force: false });
        assert_eq!(e.to_string(), "unsaved changes: f.txt; add ! to override");
        f.do_(Reload { force: true });
        assert_eq!(f.text(), "one\n2\nthree\n");
        std::fs::remove_file(&p).unwrap();
        let e = f.do_err(Reload { force: true });
        assert_eq!(e.to_string(), "f.txt: file not found");
    }

    #[test]
    fn reload_all_skips_modified_buffers() {
        let mut f = fx(80, 24);
        let (a, b) = (f._tmp.path().join("a.txt"), f._tmp.path().join("b.txt"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        f.do_(OpenFile {
            path: a.clone(),
            force: false,
        });
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('x'));
        f.do_(ExitInsert);
        f.do_(OpenFile {
            path: b.clone(),
            force: false,
        });
        std::fs::write(&a, "A").unwrap();
        std::fs::write(&b, "B").unwrap();
        f.do_(ReloadAll { force: false });
        assert_eq!(
            f.message().unwrap().text,
            "reloaded 1; skipped modified: a.txt"
        );
        assert_eq!(f.text(), "B");
        f.do_(ReloadAll { force: true });
        f.do_(OpenFile {
            path: a,
            force: false,
        });
        assert_eq!(f.text(), "A");
    }

    #[test]
    fn earlier_and_later_cross_undo_branches() {
        let mut f = fx(80, 24);
        f.open_text("");
        let typed = |f: &mut Fx, c| {
            f.do_(EnterInsert(InsertPos::Before));
            f.do_(InsertChar(c));
            f.do_(ExitInsert);
        };
        typed(&mut f, 'a');
        let t1 = f.text();
        typed(&mut f, 'b');
        let t2 = f.text();
        f.do_(Undo);
        typed(&mut f, 'c'); // a branch: "b" is now off the main line
        let t3 = f.text();
        assert_ne!(t3, t2);
        f.do_(Earlier(1));
        assert_eq!(f.text(), t2);
        f.do_(Earlier(1));
        assert_eq!(f.text(), t1);
        f.do_(Later(2));
        assert_eq!(f.text(), t3);
        f.do_(Later(1));
        assert_eq!(f.message().unwrap().text, "already at newest change");
    }

    #[test]
    fn counted_undo_running_out_says_so() {
        let mut f = fx(80, 24);
        f.open_text("");
        for c in ['a', 'b'] {
            f.do_(EnterInsert(InsertPos::Before));
            f.do_(InsertChar(c));
            f.do_(ExitInsert);
        }
        f.with(Undo, 5, '"').unwrap();
        assert_eq!(f.text(), "");
        assert_eq!(f.message().unwrap().text, "already at oldest change");
    }

    #[test]
    fn undo_in_insert_mode_keeps_gaps() {
        let mut f = fx(80, 24);
        f.open_text("xy");
        f.do_(Delete);
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(Undo);
        assert_eq!(f.text(), "xy");
        assert!(
            f.sel().ranges().iter().all(|r| r.is_empty()),
            "{:?}",
            f.sel()
        );
    }

    #[test]
    fn a_symlinked_path_is_the_same_buffer() {
        let mut f = fx(80, 24);
        let real = f._tmp.path().join("real.txt");
        std::fs::write(&real, "x").unwrap();
        let link = f._tmp.path().join("link.txt");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        f.do_(OpenFile {
            path: real.clone(),
            force: false,
        });
        let b = f.buffer_of(f.focus());
        f.do_(OpenFile {
            path: link.clone(),
            force: false,
        });
        assert_eq!(f.buffer_of(f.focus()), b);
        // `:w link` from another buffer is refused.
        f.open_text("other");
        let e = f.do_err(Write { path: Some(link) });
        assert!(e.to_string().starts_with("buffer already open"), "{e}");
    }

    #[test]
    fn another_windows_write_keeps_my_insert_session_whole() {
        let mut f = fx(80, 24);
        f.open_text("");
        let root = f._tmp.path().join("proj");
        let w2 = f.s.attach(&root, &SpaceRequest::Auto, 80, 24);
        let p = f._tmp.path().join("f.txt");
        f.s.apply(
            w2,
            OpenFile {
                path: p,
                force: false,
            },
        )
        .unwrap();
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('a'));
        f.s.apply(w2, Write { path: None }).unwrap();
        f.do_(InsertChar('b'));
        f.do_(ExitInsert);
        assert_eq!(f.text(), "ab");
        f.do_(Undo);
        assert_eq!(f.text(), "");
    }

    #[test]
    fn concurrent_insert_groups_stay_separate() {
        let mut f = fx(80, 24);
        f.open_text("xyz");
        let root = f._tmp.path().join("proj");
        let w1 = f.w;
        let w2 = f.s.attach(&root, &SpaceRequest::Auto, 80, 24);
        let p = f._tmp.path().join("f.txt");
        f.s.apply(
            w2,
            OpenFile {
                path: p,
                force: false,
            },
        )
        .unwrap();
        let text = |f: &Fx| f.text();
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('a'));
        f.do_(InsertChar('b'));
        assert_eq!(text(&f), "abxyz");
        // w2 selects the trailing "z" and deletes it, committing w1's group.
        let w2_pane = f.s.window(w2).unwrap().focus;
        f.s.pane_mut(w2_pane).unwrap().selection = Selection::single(Range::new(4, 5));
        f.s.apply(w2, Delete).unwrap();
        assert_eq!(text(&f), "abxy");
        f.s.apply(w1, ExitInsert).unwrap();
        f.s.apply(w1, Undo).unwrap();
        assert_eq!(text(&f), "abxyz");
        f.s.apply(w1, Undo).unwrap();
        assert_eq!(text(&f), "xyz");
    }

    #[test]
    fn search_next_wraps_with_message() {
        let mut f = fx(80, 24);
        f.open_text("ab x ab");
        f.set_sel(Range::point(5, 7));
        f.do_(Search {
            pattern: "ab".into(),
            forward: true,
        });
        assert_eq!(f.sel().primary(), Range::new(0, 2));
        assert_eq!(f.message().unwrap().text, "search wrapped");
        assert_eq!(f.s.registers().get('/').unwrap(), ["ab"]);
    }

    #[test]
    fn invalid_search_pattern() {
        let mut f = fx(80, 24);
        let e = f.do_err(Search {
            pattern: "(".into(),
            forward: true,
        });
        assert!(matches!(e, ActionError::Failed(m) if m.starts_with("invalid pattern: ")));
    }

    #[test]
    fn search_next_moves_only_the_primary() {
        let mut f = fx(80, 24);
        f.open_text("ab ab ab x");
        let focus = f.focus();
        f.s.pane_mut(focus).unwrap().selection =
            Selection::new(vec![Range::new(9, 10), Range::new(0, 1)], 1);
        f.do_(Search {
            pattern: "ab".into(),
            forward: true,
        });
        assert_eq!(f.sel().ranges(), &[Range::new(3, 5), Range::new(9, 10)]);
        assert_eq!(f.sel().primary(), Range::new(3, 5));
    }

    #[test]
    fn search_missing_register_and_no_match() {
        let mut f = fx(80, 24);
        f.open_text("abc");
        let e = f.do_err(SearchNext);
        assert!(matches!(e, ActionError::Failed(m) if m == "pattern not found"));
        let e = f.do_err(Search {
            pattern: "zz".into(),
            forward: true,
        });
        assert!(matches!(e, ActionError::Failed(m) if m == "pattern not found"));
    }

    #[test]
    fn search_selection_escapes() {
        let mut f = fx(80, 24);
        f.open_text("a.b");
        f.set_sel(Range::new(0, 3));
        f.do_(SearchSelection);
        assert_eq!(f.s.registers().get('/').unwrap(), ["a\\.b"]);
        assert_eq!(f.sel().primary(), Range::new(0, 3));
    }

    #[test]
    fn undo_at_oldest_sets_message() {
        let mut f = fx(80, 24);
        f.do_(Undo);
        assert_eq!(f.message().unwrap().text, "already at oldest change");
        f.do_(Redo);
        assert_eq!(f.message().unwrap().text, "already at newest change");
    }

    #[test]
    fn indent_count_is_one_revision() {
        let mut f = fx(80, 24);
        f.open_text("a");
        f.with(Indent, 2, '"').unwrap();
        assert_eq!(f.text(), "        a");
        f.do_(Undo);
        assert_eq!(f.text(), "a");
    }

    #[test]
    fn scroll_follows_cursor() {
        let mut f = fx(80, 20);
        f.open_lines(100);
        f.with(Move(Motion::LineDown), 30, '"').unwrap();
        let p = f.focused_pane();
        assert!(p.scroll <= 30 && 30 <= p.scroll + 19 - 5);
    }

    #[test]
    fn scroll_lines_pulls_cursor_into_band() {
        let mut f = fx(80, 20);
        f.open_lines(100);
        f.do_(ScrollLines(40));
        assert_eq!(f.scroll(), 40);
        let line =
            f.s.buffer(f.buffer_of(f.focus()))
                .unwrap()
                .text
                .char_to_line(f.sel().primary().cursor());
        assert_eq!(line, 45);
    }

    #[test]
    fn scroll_lines_without_scrolloff_keeps_cursor_at_edge() {
        let mut f = fx(80, 20);
        f.open_lines(100);
        f.s.window_mut(f.w).unwrap().options.scrolloff = 0;
        f.do_(ScrollLines(40));
        let line =
            f.s.buffer(f.buffer_of(f.focus()))
                .unwrap()
                .text
                .char_to_line(f.sel().primary().cursor());
        assert_eq!(line, 40);
    }

    #[test]
    fn hscroll_follows_cursor() {
        let mut f = fx(10, 5);
        f.open_text(&"a".repeat(40));
        f.do_(Move(Motion::LineEnd));
        // A 10-wide window with a 2-cell number gutter shows 8 columns.
        assert_eq!(f.focused_pane().hscroll, 32);
        f.do_(Move(Motion::LineStart));
        assert_eq!(f.focused_pane().hscroll, 0);
    }

    #[test]
    fn split_copies_selection() {
        let mut f = fx(80, 24);
        f.open_text("abcdef");
        f.set_sel(Range::new(2, 4));
        f.do_(SplitPane(Axis::Row));
        assert_eq!(f.sel().primary(), Range::new(2, 4));
    }

    impl Fx {
        pub(crate) fn root(&self) -> PathBuf {
            self._tmp.path().join("proj")
        }
        fn focused_buffer(&self, w: WindowId) -> crate::core::ids::BufferId {
            let focus = self.s.window(w).unwrap().focus;
            self.s.pane(focus).unwrap().buffer
        }
        /// Opens a file in window `w` and types `x` into it, leaving it modified.
        pub(crate) fn dirty_file(&mut self, w: WindowId, name: &str) {
            let p = self.root().join(name);
            std::fs::write(&p, "a\n").unwrap();
            self.s
                .apply(
                    w,
                    OpenFile {
                        path: p,
                        force: false,
                    },
                )
                .unwrap();
            self.s.apply(w, EnterInsert(InsertPos::Before)).unwrap();
            self.s.apply(w, InsertChar('x')).unwrap();
            self.s.apply(w, ExitInsert).unwrap();
        }
        fn type_in(&mut self, w: WindowId, c: char) {
            self.s.apply(w, EnterInsert(InsertPos::Before)).unwrap();
            self.s.apply(w, InsertChar(c)).unwrap();
            self.s.apply(w, ExitInsert).unwrap();
        }
        fn second_window(&mut self) -> WindowId {
            let root = self.root();
            self.s.attach(&root, &SpaceRequest::Auto, 80, 24)
        }
    }

    #[test]
    fn dirty_close_refused_unless_forced() {
        let mut f = fx(80, 24);
        f.dirty_file(f.w, "f.txt");
        assert_eq!(
            f.s.try_shutdown(false),
            Err("unsaved changes: f.txt; use --force to override".to_string())
        );
        assert!(!f.s.is_finished());
        f.s.try_shutdown(true).unwrap();
        assert!(f.s.is_finished());
    }

    #[test]
    fn close_space_from_second_window_refused() {
        let mut f = fx(80, 24);
        let w1 = f.w;
        f.dirty_file(w1, "f.txt");
        let w2 = f.second_window();
        assert!(f.s.apply(w2, CloseSpace { force: false }).is_err());
        assert!(f.s.window(w1).is_some());
    }

    #[test]
    fn closing_one_of_two_panes_on_modified_file_allowed() {
        let mut f = fx(80, 24);
        f.dirty_file(f.w, "f.txt");
        f.do_(SplitPane(Axis::Row));
        assert!(f.s.apply(f.w, ClosePane { force: false }).is_ok());
        assert!(f.s.window(f.w).is_some());
    }

    #[test]
    fn quitting_last_pane_keeps_modified_file() {
        let mut f = fx(80, 24);
        f.dirty_file(f.w, "f.txt");
        f.s.apply(f.w, ClosePane { force: false }).unwrap();
        let b = f.focused_buffer(f.w);
        assert!(f.s.buffer(b).unwrap().modified());
        // Reattaching in the same project gets the same window back.
        let root = f.root();
        assert_eq!(f.s.attach(&root, &SpaceRequest::Auto, 80, 24), f.w);
    }

    #[test]
    fn modified_scratch_counts_as_unsaved() {
        let mut f = fx(80, 24);
        let w2 = f.second_window();
        f.type_in(w2, 'x');
        let scratch = f.focused_buffer(w2);
        f.s.buffer_mut(scratch).unwrap().ephemeral = true;
        assert!(matches!(
            f.s.apply(w2, CloseWindow { force: false }),
            Err(ActionError::Failed(m)) if m.contains("[scratch]")
        ));
        // Unmarked, it outlives its window in the space.
        f.s.buffer_mut(scratch).unwrap().ephemeral = false;
        f.s.apply(w2, CloseWindow { force: false }).unwrap();
        assert!(f.s.buffer(scratch).is_some());
    }

    #[test]
    fn scratch_dropped_on_window_close() {
        let mut f = fx(80, 24);
        let w2 = f.second_window();
        let scratch = f.focused_buffer(w2);
        f.s.apply(w2, CloseWindow { force: false }).unwrap();
        assert!(f.s.buffer(scratch).is_none());
        assert!(f.s.spaces().all(|sp| !sp.buffers.contains(&scratch)));
    }

    #[test]
    fn detach_keeps_window() {
        let mut f = fx(80, 24);
        f.do_(Detach);
        assert!(!f.s.window(f.w).unwrap().is_attached());
    }

    #[test]
    fn write_message_and_relative_path() {
        let mut f = fx(80, 24);
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('h'));
        f.do_(InsertChar('i'));
        f.do_(InsertNewline);
        f.do_(ExitInsert);
        f.do_(Write {
            path: Some("out.txt".into()),
        });
        assert_eq!(
            std::fs::read_to_string(f.root().join("out.txt")).unwrap(),
            "hi\n"
        );
        assert_eq!(f.message().unwrap().text, "written \"out.txt\" 1L 3B");
    }

    #[test]
    fn write_to_path_of_other_buffer_refused() {
        let mut f = fx(80, 24);
        let w1 = f.w;
        let p = f.root().join("a.txt");
        std::fs::write(&p, "a\n").unwrap();
        f.s.apply(
            w1,
            OpenFile {
                path: p,
                force: false,
            },
        )
        .unwrap();
        let w2 = f.second_window();
        let r = f.s.apply(
            w2,
            Write {
                path: Some("a.txt".into()),
            },
        );
        assert!(matches!(
            r,
            Err(ActionError::Failed(m)) if m.starts_with("buffer already open: ")
        ));
    }

    #[test]
    fn write_quit_detaches_after_save() {
        let mut f = fx(80, 24);
        f.dirty_file(f.w, "f.txt");
        f.do_(WriteQuit { force: false });
        assert!(!f.s.window(f.w).unwrap().is_attached());
        assert_eq!(
            std::fs::read_to_string(f.root().join("f.txt")).unwrap(),
            "xa\n"
        );
    }

    fn type_into_scratch(f: &mut Fx) {
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('x'));
        f.do_(ExitInsert);
    }

    fn other_file(f: &Fx) -> PathBuf {
        let p = f._tmp.path().join("g.txt");
        std::fs::write(&p, "g\n").unwrap();
        p
    }

    #[test]
    fn open_file_refuses_modified_scratch_unless_forced() {
        let mut f = fx(80, 24);
        type_into_scratch(&mut f);
        let scratch = f.buffer_of(f.focus());
        f.s.buffer_mut(scratch).unwrap().ephemeral = true;
        let p = other_file(&f);
        let e = f.do_err(OpenFile {
            path: p.clone(),
            force: false,
        });
        assert_eq!(
            e.to_string(),
            "unsaved changes: [scratch]; add ! to override"
        );
        assert!(f.s.buffer(scratch).is_some());
        assert_eq!(f.buffer_of(f.focus()), scratch);
        f.do_(OpenFile {
            path: p,
            force: true,
        });
        assert!(f.s.buffer(scratch).is_none());
    }

    #[test]
    fn split_open_from_modified_scratch_is_allowed() {
        let mut f = fx(80, 24);
        type_into_scratch(&mut f);
        let scratch = f.buffer_of(f.focus());
        let p = other_file(&f);
        f.do_(SplitPane(Axis::Row));
        f.do_(OpenFile {
            path: p,
            force: false,
        });
        assert!(f.s.buffer(scratch).is_some());
    }

    #[test]
    fn paste_count_is_clamped() {
        let mut f = fx(80, 24);
        f.open_text("a");
        f.set_sel(Range::new(0, 1));
        f.with(Yank, 1, '"').unwrap();
        f.with(Paste { before: false }, 1_000_000, '"').unwrap();
        assert_eq!(f.text(), format!("a{}", "a".repeat(10_000)));
    }

    #[test]
    fn cycle_buffer_skips_unlisted_buffers() {
        let mut f = fx(80, 24);
        let mut ids = Vec::new();
        for n in ["a", "b", "c"] {
            let p = f._tmp.path().join(format!("proj/{n}.txt"));
            std::fs::write(&p, n).unwrap();
            f.s.open_file(f.w, &p).unwrap();
            ids.push(f.s.focused_buffer(f.w));
        }
        let [a, b, c] = ids[..] else { unreachable!() };
        f.s.show_buffer(f.w, a);
        f.s.buffer_mut(b).unwrap().listed = false;
        f.do_(CycleBuffer { forward: true });
        assert_eq!(f.s.focused_buffer(f.w), c, "skips b");
        f.do_(CycleBuffer { forward: true });
        assert_eq!(f.s.focused_buffer(f.w), a);
    }

    #[test]
    fn cycle_buffer_follows_the_bufferline_order() {
        let mut f = fx(80, 24);
        let mut ids = Vec::new();
        for n in ["a", "b", "c"] {
            let p = f._tmp.path().join(format!("proj/{n}.txt"));
            std::fs::write(&p, n).unwrap();
            f.s.open_file(f.w, &p).unwrap();
            ids.push(f.s.focused_buffer(f.w));
        }
        let [a, b, c] = ids[..] else { unreachable!() };
        // c moves to the front: c a b.
        f.s.move_tab(f.w, -2);
        assert_eq!(f.s.tab_buffers(f.w), vec![c, a, b]);
        f.do_(CycleBuffer { forward: true });
        assert_eq!(f.s.focused_buffer(f.w), a);
        f.do_(CycleBuffer { forward: false });
        f.do_(CycleBuffer { forward: false });
        assert_eq!(f.s.focused_buffer(f.w), b, "wraps from the first tab");
    }

    #[test]
    fn normal_moves_never_land_on_the_line_end() {
        let mut f = fx(80, 24);
        f.open_text("ab\n\nabcd\n");
        f.set_sel(Range::new(0, 1));
        f.with(Move(Motion::CharRight), 5, '"').unwrap();
        assert_eq!(f.sel().primary().cursor(), 1, "`l` stops on `b`");
        f.do_(Move(Motion::LineDown));
        assert_eq!(f.sel().primary().cursor(), 3, "an empty line's only char");
        f.set_sel(Range::new(0, 1));
        f.do_(EnterInsert(InsertPos::Before));
        f.with(Move(Motion::CharRight), 5, '"').unwrap();
        assert_eq!(f.sel().primary().cursor(), 2, "Insert reaches the end");
    }

    #[test]
    fn crlf_line_end_cursor_then_append() {
        let mut f = fx(80, 24);
        f.open_text("abc\r\ndef\r\n");
        f.set_sel(Range::new(3, 5)); // on the line end (`l` stops before it)
        f.do_(EnterInsert(InsertPos::After));
        f.do_(InsertChar('X'));
        f.do_(ExitInsert);
        assert_eq!(f.text(), "abc\r\nXdef\r\n");
    }

    #[test]
    fn crlf_delete_on_line_end_joins_lines() {
        let mut f = fx(80, 24);
        f.open_text("abc\r\ndef\r\n");
        f.set_sel(Range::new(3, 5)); // on the line end (`l` stops before it)
        f.do_(Delete);
        assert_eq!(f.text(), "abcdef\r\n");
    }

    #[test]
    fn crlf_change_on_line_end() {
        let mut f = fx(80, 24);
        f.open_text("abc\r\ndef\r\n");
        f.set_sel(Range::new(3, 5)); // on the line end (`l` stops before it)
        f.do_(Change);
        f.do_(InsertChar('X'));
        f.do_(ExitInsert);
        assert_eq!(f.text(), "abcXdef\r\n");
    }

    #[test]
    fn crlf_cursor_can_move_back_off_line_end() {
        let mut f = fx(80, 24);
        f.open_text("abc\r\ndef\r\n");
        f.set_sel(Range::new(3, 5)); // on the line end (`l` stops before it)
        f.do_(Move(Motion::CharLeft));
        assert_eq!(f.sel().primary().cursor(), 2);
    }

    /// Writes `name` into the fixture's config directory.
    fn cfg_file(f: &Fx, name: &str, body: &str) -> std::path::PathBuf {
        let dir = cfg_dir(f);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        p
    }

    fn cfg_dir(f: &Fx) -> std::path::PathBuf {
        f._tmp.path().join("cfg")
    }

    fn msg(f: &Fx) -> Option<(String, bool)> {
        f.win().message.as_ref().map(|m| (m.text.clone(), m.error))
    }

    #[test]
    fn config_binds_keys_and_options() {
        let mut f = fx(80, 24);
        f.open_text("abc\n");
        cfg_file(
            &f,
            "config.toml",
            "[options]\ntab_width = 2\n[keys.normal]\n\"ctrl-s\" = \":w\"\n[keys.insert]\n\"ctrl-c\" = \"exit_insert\"\n",
        );
        f.s.load_config(cfg_dir(&f));
        assert_eq!(f.win().options.tab_width, 2);
        f.do_(EnterInsert(InsertPos::Before));
        f.s.handle_key(f.w, Key::ctrl('c'));
        assert_eq!(f.win().mode, Mode::Normal);
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('X'));
        f.do_(ExitInsert);
        f.s.handle_key(f.w, Key::ctrl('s'));
        let file = f._tmp.path().join("f.txt");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "Xabc\n");
    }

    #[test]
    fn config_reloads_when_its_files_change_on_disk() {
        let mut f = fx(80, 24);
        let p = cfg_file(&f, "config.toml", "[options]\ntab_width = 2\n");
        f.s.load_config(cfg_dir(&f));
        f.s.check_config_changes();
        assert!(msg(&f).is_none(), "unchanged files don't reload");
        // Sizes differ, so the stamp changes even within one mtime tick.
        std::fs::write(&p, "[options]\ntab_width = 3 # x\n").unwrap();
        f.s.check_config_changes();
        assert_eq!(f.win().options.tab_width, 3);
        assert_eq!(
            msg(&f).unwrap(),
            ("config reloaded (changed on disk)".into(), false)
        );
        // So does a file `config.toml` includes, optional ones before they exist.
        std::fs::write(&p, "[include.optional]\nfiles = [\"local.toml\"]\n").unwrap();
        f.s.check_config_changes();
        let local = cfg_file(&f, "local.toml", "[options]\ntab_width = 5\n");
        f.s.check_config_changes();
        assert_eq!(f.win().options.tab_width, 5);
        std::fs::write(&local, "[options]\ntab_width = 6 # x\n").unwrap();
        f.s.check_config_changes();
        assert_eq!(f.win().options.tab_width, 6);
        // A new theme file counts too.
        cfg_file(&f, "themes/x.toml", "");
        f.s.set_message(f.w, "", false);
        f.s.check_config_changes();
        assert_eq!(msg(&f).unwrap().0, "config reloaded (changed on disk)");
    }

    #[test]
    fn reload_failure_keeps_old_config() {
        let mut f = fx(80, 24);
        f.open_text("abc\n");
        let p = cfg_file(&f, "config.toml", "[keys.normal]\n\"ctrl-s\" = \":w\"\n");
        f.s.load_config(cfg_dir(&f));
        std::fs::write(&p, "[keys.normal]\n\"x\" = \"nope\"\n").unwrap();
        f.do_(ReloadConfig);
        let (text, error) = msg(&f).unwrap();
        assert!(error && text.starts_with("config: "), "{text}");
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('X'));
        f.do_(ExitInsert);
        f.s.handle_key(f.w, Key::ctrl('s'));
        let file = f._tmp.path().join("f.txt");
        assert_eq!(std::fs::read_to_string(file).unwrap(), "Xabc\n");
    }

    #[test]
    fn failed_reload_replaces_startup_config_error() {
        let mut f = fx(80, 24);
        let p = cfg_file(&f, "config.toml", "[bogus]\n");
        f.s.load_config(cfg_dir(&f));
        std::fs::write(&p, "[options]\nscrolloff = 99\n").unwrap();
        f.do_(ReloadConfig);
        let root = f._tmp.path().join("proj");
        let w2 = f.s.attach(&root, &SpaceRequest::New, 80, 24);
        let m = f.s.window(w2).unwrap().message.clone().unwrap();
        assert_eq!(m.text, "config: scrolloff must be 0-50");
    }

    #[test]
    fn push_error_appends_to_existing_error() {
        let mut f = fx(80, 24);
        f.s.push_error(f.w, "one");
        f.s.push_error(f.w, "two");
        assert_eq!(msg(&f), Some(("one; two".to_string(), true)));
        f.s.set_message(f.w, "info", false);
        f.s.push_error(f.w, "three");
        assert_eq!(msg(&f), Some(("three".to_string(), true)));
    }

    #[test]
    fn reload_success_changes_behavior() {
        let mut f = fx(80, 24);
        f.open_text("abc\n");
        let p = cfg_file(&f, "config.toml", "");
        f.s.load_config(cfg_dir(&f));
        std::fs::write(
            &p,
            "[options]\nscrolloff = 1\n[keys.normal]\n\"q\" = \"delete\"\n",
        )
        .unwrap();
        f.do_(ReloadConfig);
        assert_eq!(msg(&f), Some(("config reloaded".to_string(), false)));
        assert_eq!(f.win().options.scrolloff, 1);
        f.s.handle_key(f.w, Key::char('q'));
        assert_eq!(f.text(), "bc\n");
    }

    fn pair(n: &str, v: &str) -> Vec<(String, String)> {
        vec![(n.to_string(), v.to_string())]
    }

    #[test]
    fn set_overrides_are_per_window() {
        let mut f = fx(80, 24);
        let root = f._tmp.path().join("proj");
        let b = f.s.attach(&root, &SpaceRequest::New, 80, 24);
        let errs = f.s.set_overrides(f.w, &pair("tab_width", "2"), &[]);
        assert!(errs.is_empty());
        assert_eq!(f.win().options.tab_width, 2);
        assert_eq!(f.s.window(b).unwrap().options.tab_width, 4);
    }

    #[test]
    fn layers_resolve_in_precedence_order() {
        let mut f = fx(80, 24);
        cfg_file(&f, "config.toml", "[options]\ntab_width = 8\n");
        f.s.load_config(cfg_dir(&f));
        assert_eq!(f.win().options.tab_width, 8);
        f.s.set_overrides(f.w, &pair("tab_width", "2"), &[]);
        assert_eq!(f.win().options.tab_width, 2);
        f.s.set_overrides(f.w, &pair("tab_width", "2"), &pair("tab_width", "3"));
        assert_eq!(f.win().options.tab_width, 3);
        f.do_(SetOption {
            name: "tab_width".into(),
            value: "5".into(),
        });
        assert_eq!(f.win().options.tab_width, 5);
        // Reload keeps the per-window layers on top.
        f.do_(ReloadConfig);
        assert_eq!(f.win().options.tab_width, 5);
    }

    #[test]
    fn set_command_errors_and_forms() {
        let mut f = fx(80, 24);
        f.s.handle_key(f.w, Key::char(':'));
        for c in "set tab_width 0".chars() {
            f.s.handle_key(f.w, Key::char(c));
        }
        f.s.handle_key(
            f.w,
            Key {
                code: KeyCode::Enter,
                mods: Default::default(),
            },
        );
        assert_eq!(msg(&f), Some(("tab_width must be 1-16".to_string(), true)));
        assert_eq!(f.win().options.tab_width, 4);
        for a in crate::core::typed::parse("set scrolloff=0").unwrap() {
            f.s.apply(f.w, a).unwrap();
        }
        assert_eq!(f.win().options.scrolloff, 0);
        let e = f.s.apply(
            f.w,
            SetOption {
                name: "nope".into(),
                value: "1".into(),
            },
        );
        assert_eq!(e.unwrap_err().to_string(), "unknown option: nope");
    }

    #[test]
    fn set_overrides_reports_each_bad_entry() {
        let mut f = fx(80, 24);
        let errs = f.s.set_overrides(
            f.w,
            &pair("tab_width", "abc"),
            &[
                ("bogus".into(), "1".into()),
                ("scrolloff".into(), "2".into()),
            ],
        );
        assert_eq!(
            errs,
            vec![
                "NEO_TAB_WIDTH: invalid value for tab_width: abc".to_string(),
                "--set bogus: unknown option: bogus".to_string(),
            ]
        );
        assert_eq!(f.win().options.scrolloff, 2);
    }

    #[test]
    fn reattach_replaces_env_and_cli_keeps_set() {
        let mut f = fx(80, 24);
        let root = f._tmp.path().join("proj");
        f.s.set_overrides(f.w, &pair("tab_width", "2"), &[]);
        f.do_(SetOption {
            name: "indent_width".into(),
            value: "2".into(),
        });
        f.s.detach(f.w);
        let w2 = f.s.attach(&root, &SpaceRequest::Auto, 80, 24);
        assert_eq!(w2, f.w);
        f.s.set_overrides(w2, &[], &pair("scrolloff", "1"));
        let o = f.win().options.clone();
        assert_eq!((o.tab_width, o.indent_width, o.scrolloff), (4, 2, 1));
    }

    #[test]
    fn override_errors_append_to_config_error() {
        let mut f = fx(80, 24);
        cfg_file(&f, "config.toml", "[bogus]\n");
        f.s.load_config(cfg_dir(&f));
        let root = f._tmp.path().join("proj");
        let w2 = f.s.attach(&root, &SpaceRequest::New, 80, 24);
        f.s.set_overrides(w2, &pair("tab_width", "x"), &[]);
        let m = f.s.window(w2).unwrap().message.clone().unwrap();
        assert!(m.error);
        assert!(m.text.starts_with("config: "), "{}", m.text);
        assert!(
            m.text
                .ends_with("; NEO_TAB_WIDTH: invalid value for tab_width: x"),
            "{}",
            m.text
        );
    }

    #[test]
    fn reload_without_path_fails() {
        let mut f = fx(80, 24);
        f.do_(ReloadConfig);
        assert_eq!(
            msg(&f),
            Some(("config: no config directory".to_string(), true))
        );
    }

    #[test]
    fn broken_startup_config_shows_on_attach() {
        let mut f = fx(80, 24);
        cfg_file(&f, "config.toml", "[bogus]\n");
        f.s.load_config(cfg_dir(&f));
        let root = f._tmp.path().join("proj");
        let w2 = f.s.attach(&root, &SpaceRequest::New, 80, 24);
        let m = f.s.window(w2).unwrap().message.clone().unwrap();
        assert!(m.error && m.text.starts_with("config: "), "{}", m.text);
        // Defaults still apply.
        f.open_text("abc\n");
        f.s.handle_key(f.w, Key::char('x'));
        assert_eq!(f.sel().primary().len(), 4);
    }

    #[test]
    fn reload_clears_pending_keys_on_all_windows() {
        let mut f = fx(80, 24);
        f.open_text("a\nb\nc\n");
        f.do_(Move(Motion::LineDown));
        let root = f._tmp.path().join("proj");
        let b = f.s.attach(&root, &SpaceRequest::New, 80, 24);
        cfg_file(&f, "config.toml", "");
        f.s.load_config(cfg_dir(&f));
        f.s.handle_key(f.w, Key::char('g'));
        f.s.apply(b, ReloadConfig).unwrap();
        assert!(f.win().keys.pending.is_empty());
        f.s.handle_key(f.w, Key::char('g'));
        assert_eq!(f.win().keys.pending.len(), 1);
        f.s.handle_key(f.w, Key::char('g'));
        assert_eq!(f.sel().primary().cursor(), 0);
    }

    #[test]
    fn bdelete_removes_any_buffer_and_preserves_layout() {
        // 1. Clean file in a split falls back to `previous` / space buffer while keeping split open;
        //    deleting the last buffer creates a fresh `[scratch]`.
        let mut f = fx(80, 24);
        let root = f._tmp.path().join("proj");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let a = root.join("a.rs");
        let b = root.join("b.rs");
        std::fs::write(&a, "a\n").unwrap();
        std::fs::write(&b, "b\n").unwrap();

        f.do_(OpenFile {
            path: a.clone(),
            force: false,
        });
        let buf_a = f.buffer_of(f.focus());
        f.do_(SplitPane(crate::core::layout::Axis::Row));
        f.do_(OpenFile {
            path: b.clone(),
            force: false,
        });
        let buf_b = f.buffer_of(f.focus());
        let right = f.focus();
        assert_eq!(f.win().layout.tiled_panes().len(), 2);

        // `:bd` on clean `b.rs` removes `buf_b`, keeps both splits, and swaps right pane to `a.rs`.
        f.do_(DeleteBuffer {
            target: None,
            force: false,
        });
        assert!(f.s.buffer(buf_b).is_none());
        assert_eq!(f.win().layout.tiled_panes().len(), 2);
        assert_eq!(f.buffer_of(right), buf_a);

        // `:bd` on `a.rs` (shown in both splits) removes `buf_a` and switches both splits to one `[scratch]`.
        f.do_(DeleteBuffer {
            target: None,
            force: false,
        });
        assert!(f.s.buffer(buf_a).is_none());
        let panes = f.win().layout.tiled_panes();
        assert_eq!(panes.len(), 2);
        let s0 = f.buffer_of(panes[0]);
        let s1 = f.buffer_of(panes[1]);
        assert_eq!(s0, s1);
        assert_eq!(f.s.buffer(s0).unwrap().display_name(), "[scratch]");

        // 2. Modified file refuses `:bd`, succeeds with `:bd!`.
        let mut f = fx(80, 24);
        let a = f._tmp.path().join("proj/m.rs");
        std::fs::write(&a, "clean\n").unwrap();
        f.do_(OpenFile {
            path: a,
            force: false,
        });
        let m_buf = f.buffer_of(f.focus());
        f.do_(EnterInsert(InsertPos::After));
        f.s.handle_key(f.w, Key::char('!'));
        assert!(f.s.buffer(m_buf).unwrap().modified());
        let err = f.do_err(DeleteBuffer {
            target: None,
            force: false,
        });
        assert!(err.to_string().contains("unsaved changes: m.rs"));
        assert!(f.s.buffer(m_buf).is_some());
        f.do_(DeleteBuffer {
            target: None,
            force: true,
        });
        assert!(f.s.buffer(m_buf).is_none());
        assert_eq!(f.mode(), Mode::Normal);

        // 3. Target resolution by path, name, id, plus ambiguity & missing errors.
        let mut f = fx(80, 24);
        let root = f._tmp.path().join("proj");
        std::fs::create_dir_all(root.join("d1")).unwrap();
        std::fs::create_dir_all(root.join("d2")).unwrap();
        let d1 = root.join("d1/mod.rs");
        let d2 = root.join("d2/mod.rs");
        let uni = root.join("u.rs");
        std::fs::write(&d1, "1").unwrap();
        std::fs::write(&d2, "2").unwrap();
        std::fs::write(&uni, "u").unwrap();
        f.do_(OpenFile {
            path: d1,
            force: false,
        });
        let b1 = f.buffer_of(f.focus());
        f.do_(OpenFile {
            path: d2,
            force: false,
        });
        let b2 = f.buffer_of(f.focus());
        f.do_(OpenFile {
            path: uni,
            force: false,
        });
        let bu = f.buffer_of(f.focus());

        let amb = f.do_err(DeleteBuffer {
            target: Some("mod.rs".into()),
            force: false,
        });
        assert!(amb.to_string().contains("ambiguous buffer"));
        let miss = f.do_err(DeleteBuffer {
            target: Some("missing.rs".into()),
            force: false,
        });
        assert!(miss.to_string().contains("no matching buffer"));

        // Unique suffix resolves `d1/mod.rs`, numeric id resolves `b2`, name resolves `u.rs`.
        f.do_(DeleteBuffer {
            target: Some("d1/mod.rs".into()),
            force: false,
        });
        assert!(f.s.buffer(b1).is_none());
        f.do_(DeleteBuffer {
            target: Some(b2.0.to_string()),
            force: false,
        });
        assert!(f.s.buffer(b2).is_none());
        f.do_(DeleteBuffer {
            target: Some("u.rs".into()),
            force: false,
        });
        assert!(f.s.buffer(bu).is_none());

        // 4. Modified scratch buffer refuses `:bd`, deletes with `:bd!`.
        let mut f = fx(80, 24);
        f.do_(EnterInsert(InsertPos::After));
        f.s.handle_key(f.w, Key::char('x'));
        let sb = f.buffer_of(f.focus());
        assert!(
            f.do_err(DeleteBuffer {
                target: None,
                force: false,
            })
            .to_string()
            .contains("unsaved changes")
        );
        f.do_(DeleteBuffer {
            target: None,
            force: true,
        });
        assert!(f.s.buffer(sb).is_none());

        // 5. Explorer and multibuffer delete cleanly.
        let mut f = fx(80, 24);
        let root = f._tmp.path().join("proj");
        std::fs::write(root.join("x.rs"), "fn main() {}\n").unwrap();
        let ex_id = f.s.open_explorer(&root).unwrap();
        f.s.show_buffer(f.w, ex_id);
        f.do_(DeleteBuffer {
            target: None,
            force: false,
        });
        assert!(f.s.buffer(ex_id).is_none());

        let mb_id =
            f.s.open_multi(
                f.w,
                Some("Search".into()),
                &[crate::core::multi_buffers::Location {
                    target: crate::core::items::Target::Path(root.join("x.rs")),
                    rows: Some((0, 0)),
                }],
                0,
            )
            .unwrap();
        assert_eq!(f.buffer_of(f.focus()), mb_id);
        f.do_(DeleteBuffer {
            target: None,
            force: false,
        });
        assert!(f.s.buffer(mb_id).is_none());
    }

    #[test]
    fn clipboard_modes_and_paste_clipboard() {
        // 1. Default (`none`): y/d/c leave `+` untouched; explicit `"+` works.
        let mut f = fx(80, 24);
        f.open_text("alpha beta gamma");
        f.do_(Move(Motion::NextWordEnd));
        f.do_(Yank);
        assert!(f.s.registers().get('+').is_none());
        f.with(Yank, 1, '+').unwrap();
        assert_eq!(f.s.registers().get('+').unwrap(), ["alpha"]);

        // 2. `yank_only`: Yank mirrors to `+`; Delete/Change/Paste do not touch or read `+`.
        let mut f = fx(80, 24);
        f.open_text("one two three");
        f.do_(SetOption {
            name: "clipboard".into(),
            value: "yank_only".into(),
        });
        f.do_(Move(Motion::NextWordEnd));
        f.do_(Yank);
        assert_eq!(f.s.registers().get('+').unwrap(), ["one"]);
        assert_eq!(f.s.registers().get('"').unwrap(), ["one"]);

        // Move to "two" and delete it: `"` updates, `+` stays "one".
        f.do_(Move(Motion::NextWordStart));
        f.do_(Move(Motion::NextWordEnd));
        f.do_(Delete);
        assert_eq!(f.s.registers().get('"').unwrap(), ["two"]);
        assert_eq!(f.s.registers().get('+').unwrap(), ["one"]);

        // Change "three": `"` updates, `+` still stays "one".
        f.do_(Move(Motion::NextWordEnd));
        f.do_(Change);
        f.do_(ExitInsert);
        assert_eq!(f.s.registers().get('"').unwrap(), ["three"]);
        assert_eq!(f.s.registers().get('+').unwrap(), ["one"]);

        // Default Paste uses `"` (not `+`); explicit `"+p` and PasteClipboard use `+`.
        let p2 = f._tmp.path().join("f2.txt");
        std::fs::write(&p2, "a").unwrap();
        f.do_(OpenFile {
            path: p2,
            force: true,
        });
        f.s.registers_mut().set('"', vec!["Q".into()]).unwrap();
        f.do_(Paste { before: false });
        assert_eq!(f.text(), "aQ");
        f.with(Paste { before: false }, 1, '+').unwrap();
        assert_eq!(f.text(), "aQone");

        // 3. `unnamedplus`: Yank/Delete/Change mirror to `+`; default Paste reads `+`.
        let mut f = fx(80, 24);
        f.open_text("hi bye");
        f.do_(SetOption {
            name: "clipboard".into(),
            value: "unnamedplus".into(),
        });
        f.do_(Move(Motion::NextWordEnd));
        f.do_(Delete);
        assert_eq!(f.s.registers().get('+').unwrap(), ["hi"]);
        f.s.registers_mut().set('+', vec!["X".into()]).unwrap();
        f.do_(Paste { before: true });
        assert_eq!(f.text(), "X bye");

        // 4. `PasteClipboard` in Insert mode (multi-cursor) stays in Insert and advances cursors.
        let mut f = fx(80, 24);
        f.open_text("aa\nbb");
        f.do_(CopySelectionBelow);
        f.do_(EnterInsert(InsertPos::After));
        f.s.registers_mut().set('+', vec!["!".into()]).unwrap();
        f.do_(PasteClipboard);
        assert_eq!(f.win().mode, Mode::Insert);
        assert_eq!(f.text(), "a!a\nb!b");
        assert_eq!(f.sel().ranges(), &[Range::new(2, 2), Range::new(6, 6)]);
    }

    #[test]
    fn expandtab_backspace_shiftround_and_sidescrolloff() {
        let mut f = fx(20, 10);
        f.open_text("abc");
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertTab);
        assert_eq!(f.text(), "    abc");
        f.do_(DeleteBackward);
        assert_eq!(f.text(), "abc");

        // `expandtab = false` inserts raw tab and deletes 1 char on backspace.
        f.do_(SetOption {
            name: "expandtab".into(),
            value: "false".into(),
        });
        f.do_(InsertTab);
        assert_eq!(f.text(), "\tabc");
        f.do_(DeleteBackward);
        assert_eq!(f.text(), "abc");

        // `shiftround` rounds indent to multiple of indent_width.
        let mut f = fx(20, 10);
        f.open_text("  foo");
        f.do_(Indent);
        assert_eq!(f.text(), "    foo");

        // `sidescrolloff` keeps horizontal margin around cursor.
        let mut f = fx(20, 10);
        f.open_text(&"x".repeat(40));
        f.do_(SetOption {
            name: "sidescrolloff".into(),
            value: "3".into(),
        });
        f.with(Move(Motion::CharRight), 17, '"').unwrap();
        assert_eq!(f.focused_pane().hscroll, 3);
    }

    #[test]
    fn autoreload_clean_modified_and_unchanged() {
        let mut f = fx(80, 24);
        f.open_text("hello\n");
        let buf = f.s.focused_buffer(f.w);
        let p = f.s.buffer(buf).unwrap().path.clone().unwrap();
        let v0 = f.s.buffer(buf).unwrap().version;

        // Unchanged disk file leaves version and message untouched.
        f.s.check_disk_changes();
        assert_eq!(f.s.buffer(buf).unwrap().version, v0);
        assert_eq!(msg(&f), None);

        // External edit on clean buffer reloads cleanly and supports Undo.
        std::fs::write(&p, "hello world!\n").unwrap();
        f.s.check_disk_changes();
        assert_eq!(f.text(), "hello world!\n");
        assert!(!f.s.buffer(buf).unwrap().modified());
        assert!(msg(&f).unwrap().0.contains("reloaded"));

        f.do_(Undo);
        assert_eq!(f.text(), "hello\n");

        // Reload clean, then edit locally; external change warns once without overwriting edits.
        f.do_(Redo);
        assert!(!f.s.buffer(buf).unwrap().modified());
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('X'));
        f.do_(ExitInsert);
        assert!(f.s.buffer(buf).unwrap().modified());

        std::fs::write(&p, "external longer content\n").unwrap();
        f.s.check_disk_changes();
        assert_eq!(f.text(), "Xhello world!\n");
        let warn = msg(&f).unwrap();
        assert!(warn.1 && warn.0.contains("changed on disk"), "{warn:?}");

        // Second check on same mtime/size does not repeat the warning.
        f.s.window_mut(f.w).unwrap().message = None;
        f.s.check_disk_changes();
        assert_eq!(msg(&f), None);
    }

    #[test]
    fn save_mkdir_enew_autowrite_and_confirm() {
        // 1. `:enew` refuses when replacing an unnamed modified scratch unless `!`.
        let mut f = fx(80, 24);
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('a'));
        f.do_(ExitInsert);
        let b = f.buffer_of(f.focus());
        f.s.buffer_mut(b).unwrap().ephemeral = true;
        let err = f.s.apply(f.w, NewBuffer { force: false }).unwrap_err();
        assert!(err.to_string().contains("unsaved changes"), "{err}");
        f.do_(NewBuffer { force: true });
        assert_eq!(
            f.s.buffer(f.s.focused_buffer(f.w)).unwrap().display_name(),
            "[scratch]"
        );
        assert_eq!(f.text(), "");

        // 2. `:w nested/dir/file.txt` creates missing parent dirs.
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('z'));
        f.do_(ExitInsert);
        f.do_(Write {
            path: Some("nested/sub/out.txt".into()),
        });
        assert!(f._tmp.path().join("proj/nested/sub/out.txt").exists());

        // 3. `autowrite` saves modified file automatically on `:bn` (`CycleBuffer`).
        let mut f = fx(80, 24);
        f.do_(SetOption {
            name: "autowrite".into(),
            value: "true".into(),
        });
        let p1 = f._tmp.path().join("proj/one.txt");
        let p2 = f._tmp.path().join("proj/two.txt");
        std::fs::write(&p1, "1\n").unwrap();
        std::fs::write(&p2, "2\n").unwrap();
        f.s.open_file(f.w, &p1).unwrap();
        f.s.open_file(f.w, &p2).unwrap();
        f.do_(GotoPreviousBuffer); // now at one.txt
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('!'));
        f.do_(ExitInsert);
        f.do_(CycleBuffer { forward: true });
        assert_eq!(std::fs::read_to_string(&p1).unwrap(), "!1\n");

        // 4. `confirm` handles c/cancel, n/discard, y/save, and SaveAs on unnamed buffer.
        let mut f = fx(80, 24);
        f.do_(SetOption {
            name: "confirm".into(),
            value: "true".into(),
        });
        f.open_text("base\n");
        let p =
            f.s.buffer(f.s.focused_buffer(f.w))
                .unwrap()
                .path
                .clone()
                .unwrap();
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('M'));
        f.do_(ExitInsert);

        // Cancel leaves modified buffer open (`:bd`).
        f.do_(DeleteBuffer {
            target: None,
            force: false,
        });
        assert!(f.win().confirm.is_some());
        f.s.handle_key(f.w, Key::char('c'));
        assert!(f.win().confirm.is_none());
        assert_eq!(f.text(), "Mbase\n");

        // `y` writes file and finishes `:bd`.
        f.do_(DeleteBuffer {
            target: None,
            force: false,
        });
        f.s.handle_key(f.w, Key::char('y'));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "Mbase\n");
        assert_eq!(
            f.s.buffer(f.s.focused_buffer(f.w)).unwrap().display_name(),
            "[scratch]"
        );

        // `n` discards unnamed modified buffer on `:enew`.
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('D'));
        f.do_(ExitInsert);
        let b = f.buffer_of(f.focus());
        f.s.buffer_mut(b).unwrap().ephemeral = true;
        f.do_(NewBuffer { force: false });
        f.s.handle_key(f.w, Key::char('n'));
        assert_eq!(f.text(), "");

        // `y` on unnamed modified buffer opens SaveAs prompt and runs action on submit.
        f.do_(EnterInsert(InsertPos::Before));
        f.do_(InsertChar('S'));
        f.do_(ExitInsert);
        let b = f.buffer_of(f.focus());
        f.s.buffer_mut(b).unwrap().ephemeral = true;
        f.do_(NewBuffer { force: false });
        f.s.handle_key(f.w, Key::char('y'));
        assert!(f.win().prompt.is_some());
        for c in "saved_as.txt".chars() {
            f.s.handle_key(f.w, Key::char(c));
        }
        f.s.handle_key(
            f.w,
            Key {
                code: KeyCode::Enter,
                mods: Default::default(),
            },
        );
        assert_eq!(
            std::fs::read_to_string(f._tmp.path().join("proj/saved_as.txt")).unwrap(),
            "S"
        );
        assert_eq!(f.text(), "");
    }

    #[test]
    fn align_selections_key_and_undo() {
        let mut f = fx(80, 24);
        f.open_text("x = 1\nlongname = 2\n");
        f.s.set_selection(
            f.w,
            crate::core::selection::Selection::new(vec![Range::new(2, 3), Range::new(15, 16)], 0),
        );
        f.s.handle_key(f.w, Key::char('&'));
        assert_eq!(f.text(), "x        = 1\nlongname = 2\n");
        f.s.handle_key(f.w, Key::char('u'));
        assert_eq!(f.text(), "x = 1\nlongname = 2\n");
    }
}
