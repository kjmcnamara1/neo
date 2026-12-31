use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::core::action::{Action, ActionError};
use crate::core::bindings::Keymaps;
use crate::core::buffer::{Buffer, OpenError};
use crate::core::changeset::ChangeSet;
use crate::core::explorer_buffers::ExplorerPreview;
use crate::core::fold::Folds;
use crate::core::ids::{BufferId, PaneId, PanelId, SpaceId, WindowId};
use crate::core::jumplist::Jumplist;
use crate::core::keymap::{Binding, KeyState};
use crate::core::layout::{Layout, PanelSpec};
use crate::core::menu::Menu;
use crate::core::mode::Mode;
use crate::core::options::{Options, OptionsLayer};
use crate::core::popup::Popup;
use crate::core::prompt::Prompt;
use crate::core::registers::Registers;
use crate::core::selection::{Range, Selection};
use crate::core::text::crlf_safe;
use crate::core::text::last_line;
use crate::highlight::{Groups, Highlights, find_theme};
use crate::lua::LuaLayer;
use crate::paths::project_root;
use crate::syntax::filetype::Filetypes;
use crate::syntax::predicates::MatchEnv;
use crate::syntax::{Syntax, SyntaxLoader, TsMatch};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Closing {
    Pane(WindowId, PaneId),
    Window(WindowId),
    Space(SpaceId),
    Session,
    /// The pane's buffer is swapped for another file.
    Replace(PaneId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    pub error: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpaceRequest {
    Auto,
    Named(String),
    New,
}

fn should_skip_last_pos(path: &Path, lang: Option<&str>) -> bool {
    if lang == Some("gitcommit") {
        return true;
    }
    matches!(
        path.file_name().and_then(|n| n.to_str()),
        Some("COMMIT_EDITMSG" | "MERGE_MSG" | "REBASE_EDITMSG" | "SQUASH_MSG" | "TAG_EDITMSG")
    )
}

/// What a git query is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GitTarget {
    Explorer(BufferId),
    Space(SpaceId),
}

pub struct Space {
    pub id: SpaceId,
    pub name: String,
    pub root: PathBuf,
    pub windows: Vec<WindowId>,
    pub buffers: Vec<BufferId>,
    /// The root's work tree, for the statusline; `None` outside one or
    /// until the first query ends.
    pub git: Option<crate::git::RepoInfo>,
    /// Last seen `.git` metadata (`index`, `HEAD`, active ref, `packed-refs`)
    /// so external git changes refresh status and gitsigns.
    git_stamp: GitStamp,
}

/// Per-window option layers above the session-wide `config.toml` layer.
#[derive(Default)]
pub struct WindowLayers {
    pub env: OptionsLayer,
    pub cli: OptionsLayer,
    pub set: OptionsLayer,
}

/// A change `.` repeats: a command's keys after its count/register prefix.
#[derive(Clone, Debug, Default)]
pub struct Change {
    pub keys: Vec<crate::core::key::Key>,
    pub count: Option<usize>,
    pub register: Option<char>,
}

/// The command being typed: `edited` once a key of it changed text, `skip`
/// when it can't be a change (a `:` command, or a key that replayed keys).
#[derive(Debug, Default)]
pub struct ChangeRec {
    pub change: Change,
    pub edited: bool,
    pub skip: bool,
}

pub struct Window {
    pub id: WindowId,
    pub space: SpaceId,
    pub layout: Layout,
    pub focus: PaneId,
    pub width: u16,
    pub height: u16,
    pub detached_at: Option<u64>,
    pub mode: Mode,
    pub message: Option<Message>,
    pub keys: KeyState,
    pub prompt: Option<Prompt>,
    /// Hover docs near the cursor; the next key closes it.
    pub popup: Option<Popup>,
    /// Completion items or code actions to pick from.
    pub menu: Option<Menu>,
    /// Signature help; stays while typing, closes with Insert mode.
    pub signature: Option<Popup>,
    /// A macro being recorded: its register and the keys so far.
    pub recording: Option<(char, Vec<crate::core::key::Key>)>,
    /// The command being typed, and the last one that edited text, for `.`.
    pub change: Option<ChangeRec>,
    pub last_change: Option<Change>,
    /// The last `f`/`t`/`F`/`T`, for `alt-.`.
    pub last_find: Option<crate::core::motion::Motion>,
    /// Register `/` matches are highlighted (set by a search, cleared by
    /// `esc` or `:noh`).
    pub hlsearch: bool,
    /// Flash matches awaiting a label key (see `neo.flash.show`).
    pub flash: Option<Flash>,
    /// The which-key popup opened by `?` / `ctrl-?`, until the next key.
    pub which_key: Option<WhichKey>,
    /// The which-key popup's first shown row (`ctrl-d`/`ctrl-u`); reset by
    /// any other key.
    pub which_key_scroll: usize,
    /// Search prompts label their matches (flash's search mode); `alt-s`
    /// in a search prompt flips it.
    pub search_labels: bool,
    /// The live `:s` preview while the command prompt holds one.
    pub subst_preview: Option<crate::core::substitute::Preview>,
    /// The ranges just yanked, drawn with `IncSearch` until `until`
    /// (nvim's `vim.hl.on_yank`).
    pub yank_flash: Option<YankFlash>,
    /// `(buffer, version, cursor)` LSP references were last asked for.
    pub references_at: Option<(BufferId, i32, usize)>,
    /// Toasts shown in the top-right corner, newest first.
    pub toasts: Vec<crate::core::notify::Toast>,
    /// While a search prompt is open: the pane, selection and scroll it
    /// started from, restored by Esc and before each incremental search.
    pub search_origin: Option<(PaneId, Selection, usize)>,
    /// Confirmation waiting on `y`/`n`/`c` (`Window.confirm`).
    pub confirm: Option<Confirm>,
    /// What the open sudo password prompt is for.
    pub sudo: Option<crate::core::sudo::SudoOp>,
    /// Pending write + follow-up action after a `PromptKind::SaveAs` submit.
    pub after_save: Option<(BufferId, crate::core::action::Action)>,
    /// Pane groups whose scrolls are kept in sync (`neo.win.sync_scroll`).
    pub scroll_sync: Vec<Vec<PaneId>>,
    /// The focused pane's `(buffer, row)` last reported by `CursorMoved`.
    pub cursor_seen: Option<(BufferId, usize)>,
    /// The last left press as `(when, x, y, clicks)`, for double and
    /// triple clicks.
    pub last_click: Option<(std::time::Instant, u16, u16, u8)>,
    /// The explorer's preview of the file under its cursor.
    pub explorer_preview: Option<crate::core::explorer_buffers::ExplorerPreview>,
    /// The preview the cursor last asked for, and when it asked.
    pub preview_wanted: Option<crate::core::explorer_buffers::PreviewWanted>,
    /// True after `ctrl-\` in terminal Insert mode, awaiting `ctrl-n`/`n`.
    pub term_escape_pending: bool,
    /// When this window last got a key (delays the which-key popup).
    pub last_key_at: Option<std::time::Instant>,
    /// The client terminal answered the Kitty graphics query.
    pub graphics: bool,
    /// The client terminal supports DECLRMM / DECSLRM left/right scroll margins.
    pub scroll_margins: bool,
    /// The client runs inside tmux or GNU screen (scroll ops suppressed).
    pub nested_mux: bool,
    /// The client terminal draws extra cursors (Kitty's multiple cursors protocol).
    pub multi_cursors: bool,
    /// Placed images (Kitty graphics), drawn over the cells.
    pub images: Vec<crate::graphics::ImagePlacement>,
    /// Preview pane -> image id placed over it (picker/explorer).
    pub image_previews: BTreeMap<PaneId, u32>,
    /// Preview pane -> image still converting off-thread for it.
    pub image_wanted: BTreeMap<PaneId, PathBuf>,
    /// When viewed through a hub proxy, the hub's alias for this server.
    pub peer_label: Option<String>,
    /// When viewed through a hub proxy, the spaces visible on sibling peers.
    pub peer_spaces: Vec<crate::core::remote::PeerSpace>,
    pub options: Options,
    pub layers: WindowLayers,
}

/// Confirmation overlay in a window: explorer fs ops or unsaved buffer save prompt.
#[derive(Clone, Debug)]
pub enum Confirm {
    Explorer(crate::core::explorer_buffers::Confirm),
    Unsaved(UnsavedConfirm),
}

/// Modified buffers waiting on `[y]es / [n]o / [c]ancel` when `confirm` is enabled.
#[derive(Clone, Debug)]
pub struct UnsavedConfirm {
    pub bufs: Vec<BufferId>,
    pub names: Vec<String>,
    pub action: crate::core::action::Action,
}

/// Flash's label alphabet (home row first, then uppercase). The Lua
/// plugin uses the same string.
pub const FLASH_LABELS: &str = "asdfghjklqwertyuiopzxcvbnmASDFGHJKLQWERTYUIOPZXCVBNM";

/// A flash match awaiting its label key: a char range of `pane`'s buffer,
/// drawn with `label` over the char just after it (a virtual cell at the
/// line end) when it has one. A zero-width match draws only its label.
/// The current (first) match is drawn with `FlashCurrent` and has no label
/// (`label.current = false`). `rainbow` paints the label with
/// `FlashRainbow<n % 6 + 1>` instead of `FlashLabel`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlashMatch {
    pub pane: PaneId,
    pub start: usize,
    pub end: usize,
    pub label: Option<char>,
    pub current: bool,
    pub rainbow: Option<u8>,
}

/// What the which-key popup lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WhichKey {
    /// The keys of the focused pane's mode and buffer, one level deep.
    Context,
    /// Every bound sequence of every keymap scope.
    All,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flash {
    /// The panes searched and the buffer each showed: a pane showing
    /// another buffer since draws no matches.
    pub panes: Vec<(PaneId, BufferId)>,
    /// Dim everything that is not a match (`FlashBackdrop`) in `panes`.
    pub backdrop: bool,
    pub matches: Vec<FlashMatch>,
}

/// How long a yank stays highlighted.
pub const YANK_FLASH: std::time::Duration = std::time::Duration::from_millis(200);

/// Char ranges of `buffer` at `version` yanked in `pane`; drawn until
/// `until` while the buffer is unchanged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YankFlash {
    pub pane: PaneId,
    pub buffer: BufferId,
    pub version: i32,
    pub ranges: Vec<(usize, usize)>,
    pub until: std::time::Instant,
}

impl Window {
    pub fn is_attached(&self) -> bool {
        self.detached_at.is_none()
    }
}

pub struct Pane {
    pub id: PaneId,
    pub buffer: BufferId,
    pub scroll: usize,
    pub hscroll: usize,
    pub selection: Selection,
    /// Highlight namespace for this pane's styles (0 is global).
    pub hl_ns: u32,
    pub jumps: Jumplist,
    /// The buffer shown before the current one (`ga`).
    pub previous: Option<BufferId>,
    /// The display columns the last vertical move aimed for, valid while
    /// the selection is still the one it left.
    pub sticky: Option<(Selection, Vec<usize>)>,
    /// Drawn on a float's top border above the pane.
    pub title: Option<String>,
    /// True just after `%` selected one half of a split terminal buffer
    /// (readonly or editable), so a second `%` selects both.
    pub(crate) select_all_split: bool,
    /// The selection `i`/`a` started from, which undo restores, until the
    /// insert session's first edit records it.
    pub(crate) insert_origin: Option<Selection>,
    /// Freeze mode (`tab`): the frozen selections of `BufferId`, kept in
    /// place (mapped through edits) while `selection` moves alone. Stale
    /// once the pane shows another buffer; see `Pane::frozen`.
    pub(crate) frozen: Option<(BufferId, Selection)>,
    /// This pane's closed fold ranges `(start, end)` inclusive line
    /// pairs, sorted; initialised from `foldlevel` when the pane first
    /// shows `fold_init_for`'s buffer.
    pub folded: Vec<(usize, usize)>,
    pub fold_init_for: Option<crate::core::ids::BufferId>,
    /// The selections `alt-o` expanded from, newest last, for `alt-i`.
    pub(crate) node_history: Vec<(BufferId, Selection)>,
}

impl Pane {
    /// The frozen selections, if freeze mode is on for the shown buffer.
    pub fn frozen(&self) -> Option<&Selection> {
        self.frozen
            .as_ref()
            .filter(|(b, _)| *b == self.buffer)
            .map(|(_, s)| s)
    }

    /// The frozen and live selections together, the live primary primary:
    /// what render draws.
    pub fn shown_selection(&self) -> Selection {
        match self.frozen() {
            None => self.selection.clone(),
            Some(f) => {
                let mut ranges = f.ranges().to_vec();
                let primary = ranges.len() + self.selection.primary_index();
                ranges.extend_from_slice(self.selection.ranges());
                Selection::new(ranges, primary)
            }
        }
    }
}

/// A `neo.defer_fn` callback due at `at` in window `w` (`id` is its
/// pending-callback registry id).
#[derive(Clone, Debug)]
pub(crate) struct Timer {
    pub at: std::time::Instant,
    pub w: WindowId,
    pub id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobStream {
    Stdout,
    Stderr,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobOut {
    Write { id: u64, bytes: Vec<u8> },
    CloseStdin(u64),
}

#[derive(Clone, Debug)]
pub struct JobRequest {
    pub id: u64,
    pub cmd: Vec<String>,
    pub cwd: Option<PathBuf>,
    pub stdin: Option<Vec<u8>>,
    pub stdin_open: bool,
    pub stream_stdout: bool,
    pub stream_stderr: bool,
    pub env: Vec<(String, String)>,
    pub timeout: Option<std::time::Duration>,
    pub cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone, Debug)]
pub(crate) struct PendingWrite {
    pub(crate) buf: BufferId,
    pub(crate) w: WindowId,
    pub(crate) path: Option<PathBuf>,
    pub(crate) close: Option<bool>,
    pub(crate) parked: bool,
}

pub(crate) struct JobEntry {
    pub(crate) w: WindowId,
    pub(crate) on_exit: Option<u32>,
    pub(crate) on_stdout: Option<u32>,
    pub(crate) on_stderr: Option<u32>,
    pub(crate) cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobResult {
    pub status: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub error: Option<String>,
}

/// Supported `neo.on(event, ...)` autocmd events.
pub const AUTOCMD_EVENTS: &[&str] = &[
    "BufOpen",
    "BufWritePre",
    "BufWritePost",
    "FileType",
    "ModeChanged",
    "PaneEnter",
    "LspAttach",
    "TermExit",
    "TextChanged",
    "WinScrolled",
    "CursorMoved",
    "GitChanged",
];

#[derive(Clone, Debug)]
pub(crate) struct AutocmdEvent {
    pub event: &'static str,
    pub w: Option<WindowId>,
    pub buf: Option<BufferId>,
    pub detail: Option<String>,
}

/// A grammar the server should install in the background. It carries every
/// user grammar entry, so the child resolves `requires` too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallRequest {
    pub lang: String,
    pub specs: Vec<(String, crate::config::GrammarSpec)>,
}

/// How a background grammar install ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed,
    /// No source knows the language (exit 3): not reported.
    Unknown,
    /// The last line of the installer's stderr, or why it didn't start.
    Failed(String),
    /// `git` or `tree-sitter` is missing (exit 4): `"git not found"`.
    /// Reported once; no auto-install runs until the config is read again.
    ToolMissing(String),
}

/// The server moves the session into its thread.
const _: () = {
    const fn assert_send<T: Send>() {}
    assert_send::<Session>()
};

pub struct Session {
    pub name: String,
    pub(crate) spaces: BTreeMap<SpaceId, Space>,
    windows: BTreeMap<WindowId, Window>,
    panes: BTreeMap<PaneId, Pane>,
    buffers: BTreeMap<BufferId, Buffer>,
    pub(crate) registers: Registers,
    /// The sudo command (tests swap in a fake).
    pub(crate) sudo_cmd: Vec<String>,
    /// `` ` ``/`'` marks (`core/marks.rs`), mapped through edits, persisted.
    pub marks: Vec<crate::core::marks::Mark>,
    pub(crate) keymaps: Keymaps,
    /// Base options layer and keys from `config.toml`.
    pub config: Config,
    /// Options and keys set by Lua (`init.lua` or later calls).
    pub(crate) lua_layer: LuaLayer,
    /// The Lua state, created by `init.lua` or the first Lua call.
    pub(crate) lua: Option<mlua::Lua>,
    /// True while Lua code runs, so Lua can't re-enter Lua.
    pub(crate) in_lua: bool,
    /// Resolved highlight stack: default theme, theme, config, Lua.
    pub(crate) highlights: Highlights,
    /// Highlight namespace names; id = index + 1. Never cleared.
    pub(crate) hl_namespaces: Vec<String>,
    /// Languages, queries and the parser shared by every buffer's syntax.
    pub(crate) syntax: SyntaxLoader,
    config_dir: Option<PathBuf>,
    /// The config files as they were at the last read (`config_stamp`): a
    /// different stamp reloads the config (`check_config_changes`).
    config_stamp: Vec<(PathBuf, Option<(std::time::SystemTime, u64)>)>,
    /// The files `config.toml` included at the last read, as stamped then:
    /// part of what `check_config_changes` compares.
    config_includes: crate::config::Includes,
    site_dir: Option<PathBuf>,
    /// Where the plugin manager clones git plugins (`neo.plugins` root).
    plugins_dir: Option<PathBuf>,
    pub(crate) state_dir: Option<PathBuf>,
    pub(crate) last_positions: Vec<(PathBuf, usize, usize)>,
    /// Files shown in a pane, least recently first (the `recent` picker).
    pub(crate) recent_files: Vec<PathBuf>,
    /// Bufferline tab order set by moving tabs (others follow, oldest first).
    pub(crate) tab_order: Vec<BufferId>,
    /// Every toast shown, oldest first (bounded).
    pub toast_history: std::collections::VecDeque<crate::core::notify::Toast>,
    /// `:` (`':'`) and `/`/`?` (`'/'`) lines entered, oldest first.
    pub(crate) prompt_history: HashMap<char, Vec<String>>,
    /// Snippet definitions loaded per language, until `:reload-config`.
    pub(crate) snippet_defs: HashMap<String, Vec<crate::core::snippet::Def>>,
    /// Pinned buffers: their tabs come first.
    pub(crate) pinned: BTreeSet<BufferId>,
    /// Grammars being installed in the background.
    installing: BTreeSet<String>,
    /// Buffers waiting on each install (beyond those of that language),
    /// such as ones that inject it.
    install_buffers: BTreeMap<String, BTreeSet<BufferId>>,
    /// Grammars whose install failed: not retried until `read_config`.
    install_failed: BTreeSet<String>,
    /// Grammars installed since `read_config`: not installed again even if
    /// they still look missing or outdated, so a bad install can't loop.
    installed: BTreeSet<String>,
    /// An install found a tool missing: no auto-install until `read_config`.
    install_tool_missing: bool,
    /// Requests not yet taken by the server.
    install_requests: Vec<InstallRequest>,
    /// Running finders: the item buffer each fills and its cancel flag.
    pub(crate) finders: BTreeMap<
        crate::finder::FinderId,
        (BufferId, std::sync::Arc<std::sync::atomic::AtomicBool>),
    >,
    /// Finders not yet taken by the server.
    pub(crate) finder_spawns: Vec<crate::finder::FinderJob>,
    config_error: Option<String>,
    init_error: Option<String>,
    /// Plugin failures from the last `load_config`/`reload_config`, each
    /// already prefixed `runtime: `.
    pub(crate) runtime_errors: Vec<String>,
    /// Set by `note_missing_runtime`; shown with the config errors.
    runtime_missing: bool,
    system_runtime: Option<PathBuf>,
    /// Language server clients and what they wait to send.
    pub(crate) lsp: crate::lsp::Lsp,
    /// Nonzero while a macro replays (keys aren't recorded then, and a
    /// macro can't replay another).
    pub(crate) replaying: usize,
    /// `.` is replaying a change (its keys aren't recorded as a new one).
    pub(crate) repeating: bool,
    /// Bumped by every tracked edit (not undo/redo), so a key can tell
    /// whether it changed text.
    pub(crate) change_tick: u64,
    /// The options new explorers start with.
    pub(crate) explorer_opts: crate::core::explorer::ExplorerOpts,
    /// Git queries not yet taken by the server, and what each one is for.
    pub(crate) git_spawns: Vec<crate::git::GitJob>,
    pub(crate) git_jobs: HashMap<u64, GitTarget>,
    /// Terminal processes queued to spawn, and writes/resizes/stops queued
    /// for the server PTY manager.
    pub(crate) term_spawns: Vec<crate::term::TermSpawn>,
    pub(crate) term_outbox: Vec<crate::term::TermOut>,
    /// Client window reassignments queued by space switches (`(from, to)`).
    pub(crate) window_switches: Vec<(WindowId, WindowId)>,
    /// Known remote `neo` servers (configured or ad-hoc).
    pub(crate) remotes: BTreeMap<String, crate::core::remote::RemoteEntry>,
    /// Transport commands queued for the server's remote manager.
    pub(crate) remote_outbox: Vec<crate::core::remote::RemoteOut>,
    /// Peer-switch requests queued for the server proxy (`(from, target)`).
    pub(crate) peer_switches: Vec<(WindowId, crate::core::remote::PeerTarget)>,
    clipboard_backend: crate::clipboard::ClipboardBackend,
    clipboard_outbox: Vec<(WindowId, bool, String)>,
    last_system_clipboard: HashMap<char, String>,
    /// Uploaded images by id, with when they were stored (see
    /// `Session::prune_images`).
    pub(crate) image_store: HashMap<u32, (std::sync::Arc<Vec<u8>>, std::time::Instant)>,
    /// path -> (mtime nanos, size, image id) for `image_load` caching.
    pub(crate) image_paths: HashMap<PathBuf, (u128, u64, u32)>,
    pub(crate) next_image_id: u32,
    /// Image conversions for the server to run off-thread
    /// (`take_image_loads` → `image_loaded`), and the paths in flight.
    pub(crate) image_loads: Vec<crate::graphics::ImageLoad>,
    pub(crate) image_loading: std::collections::HashSet<PathBuf>,
    /// Pending `neo.defer_fn` callbacks.
    pub(crate) timers: Vec<Timer>,
    /// How long a pending prefix waits before its which-key popup shows.
    pub which_key_delay: std::time::Duration,
    pub(crate) pending_events: std::collections::VecDeque<AutocmdEvent>,
    pub(crate) autocmd_depth: usize,
    pub(crate) jobs: BTreeMap<u64, JobEntry>,
    pub(crate) job_spawns: Vec<JobRequest>,
    pub(crate) job_outbox: Vec<JobOut>,
    pub(crate) write_in_progress: Option<PendingWrite>,
    /// Minimum buffer byte length whose cold initial syntax parse runs off the server thread.
    pub async_parse_threshold: usize,
    pub(crate) parsing: BTreeMap<BufferId, (i32, String)>,
    pub(crate) parse_spawns: Vec<crate::syntax::ParseRequest>,
    next_id: u64,
    detach_seq: u64,
    finished: bool,
    /// Set by `:restart`: the server tells local clients to re-run `neo`.
    restarting: bool,
}

impl Session {
    pub fn new(name: impl Into<String>) -> Session {
        Session {
            name: name.into(),
            spaces: BTreeMap::new(),
            windows: BTreeMap::new(),
            panes: BTreeMap::new(),
            buffers: BTreeMap::new(),
            registers: Registers::default(),
            sudo_cmd: vec!["sudo".into()],
            marks: Default::default(),
            keymaps: Keymaps::defaults(),
            config: Config::default(),
            lua_layer: LuaLayer::default(),
            lua: None,
            in_lua: false,
            highlights: Highlights::new(None, Groups::new(), &BTreeMap::new())
                .expect("default highlights are valid"),
            hl_namespaces: Vec::new(),
            syntax: SyntaxLoader::new(),
            config_dir: None,
            config_stamp: Vec::new(),
            config_includes: Default::default(),
            site_dir: None,
            plugins_dir: None,
            state_dir: None,
            last_positions: Vec::new(),
            recent_files: Vec::new(),
            tab_order: Vec::new(),
            toast_history: std::collections::VecDeque::new(),
            pinned: BTreeSet::new(),
            prompt_history: HashMap::new(),
            snippet_defs: HashMap::new(),
            installing: BTreeSet::new(),
            install_buffers: BTreeMap::new(),
            install_failed: BTreeSet::new(),
            installed: BTreeSet::new(),
            install_tool_missing: false,
            install_requests: Vec::new(),
            finders: BTreeMap::new(),
            finder_spawns: Vec::new(),
            config_error: None,
            init_error: None,
            runtime_errors: Vec::new(),
            runtime_missing: false,
            system_runtime: None,
            lsp: crate::lsp::Lsp::default(),
            replaying: 0,
            repeating: false,
            change_tick: 0,
            explorer_opts: Default::default(),
            git_spawns: Vec::new(),
            git_jobs: HashMap::new(),
            term_spawns: Vec::new(),
            term_outbox: Vec::new(),
            window_switches: Vec::new(),
            remotes: BTreeMap::new(),
            remote_outbox: Vec::new(),
            peer_switches: Vec::new(),
            clipboard_backend: crate::clipboard::ClipboardBackend::Memory,
            clipboard_outbox: Vec::new(),
            last_system_clipboard: HashMap::new(),
            image_store: HashMap::new(),
            image_paths: HashMap::new(),
            next_image_id: 1,
            image_loads: Vec::new(),
            image_loading: std::collections::HashSet::new(),
            timers: Vec::new(),
            which_key_delay: std::time::Duration::from_millis(500),
            pending_events: std::collections::VecDeque::new(),
            autocmd_depth: 0,
            jobs: BTreeMap::new(),
            job_spawns: Vec::new(),
            job_outbox: Vec::new(),
            write_in_progress: None,
            async_parse_threshold: 32 * 1024,
            parsing: BTreeMap::new(),
            parse_spawns: Vec::new(),
            next_id: 1,
            detach_seq: 0,
            finished: false,
            restarting: false,
        }
    }

    pub(crate) fn alloc(&mut self) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    /// A new `[scratch]` buffer in no space.
    pub(crate) fn add_scratch(&mut self) -> BufferId {
        let id = BufferId(self.alloc());
        self.buffers.insert(id, Buffer::scratch(id));
        id
    }

    pub(crate) fn new_pane(&mut self, buffer: BufferId) -> PaneId {
        let id = PaneId(self.alloc());
        let len = self.buffers.get(&buffer).map_or(0, |b| b.text.len_chars());
        self.panes.insert(
            id,
            Pane {
                id,
                buffer,
                scroll: 0,
                hscroll: 0,
                selection: Selection::single(Range::point(0, len)),
                hl_ns: 0,
                jumps: Jumplist::default(),
                previous: None,
                sticky: None,
                title: None,
                select_all_split: false,
                insert_origin: None,
                frozen: None,
                folded: Vec::new(),
                fold_init_for: None,
                node_history: Vec::new(),
            },
        );
        id
    }

    /// Adds a panel to the window and focuses `focus`; closing it later
    /// refocuses the pane focused now.
    pub(crate) fn open_panel(&mut self, w: WindowId, spec: PanelSpec, focus: PaneId) -> PanelId {
        let id = PanelId(self.alloc());
        let win = self.windows.get_mut(&w).expect("window exists");
        let back = win.focus;
        win.layout.add_panel(id, spec, Some(back));
        if win.layout.panes().contains(&focus) {
            self.focus_pane(w, focus);
        }
        id
    }

    /// Removes the panel and its panes; focus returns where it was before
    /// the panel opened when it was inside.
    pub(crate) fn close_panel(&mut self, w: WindowId, id: PanelId) {
        let Some(win) = self.windows.get_mut(&w) else {
            return;
        };
        let Some(panel) = win.layout.remove_panel(id) else {
            return;
        };
        let panes = panel.panes();
        let next = if panes.contains(&win.focus) {
            Some(Self::fallback_focus(&win.layout, panel.return_focus))
        } else {
            None
        };
        for p in panes {
            self.drop_pane(p);
        }
        if let Some(next) = next {
            self.focus_pane(w, next);
        }
    }

    /// Focuses `next` in `w` and emits `PaneEnter` if focus changed.
    pub(crate) fn focus_pane(&mut self, w: WindowId, next: PaneId) {
        let Some(win) = self.windows.get_mut(&w) else {
            return;
        };
        let changed = win.focus != next;
        win.focus = next;
        // Focusing a tiled pane hidden by the zoom shows them all again.
        if win.layout.zoomed().is_some_and(|z| z != next)
            && win.layout.tiled_panes().contains(&next)
        {
            win.layout.set_zoom(None);
        }
        win.term_escape_pending = false;
        if changed {
            let buf = self.panes.get(&next).map(|p| p.buffer);
            self.emit_event("PaneEnter", Some(w), buf, None);
        }
    }

    /// Any attached window currently displaying `buf`, or any window if none.
    pub(crate) fn window_for_buffer(&self, buf: BufferId) -> Option<WindowId> {
        let shows = |win: &Window| {
            win.layout
                .panes()
                .into_iter()
                .any(|pid| self.pane(pid).is_some_and(|p| p.buffer == buf))
        };
        self.windows
            .values()
            .filter(|win| win.is_attached())
            .find(|win| shows(win))
            .or_else(|| self.windows.values().find(|win| shows(win)))
            .or_else(|| self.windows.values().find(|win| win.is_attached()))
            .or_else(|| self.windows.values().next())
            .map(|win| win.id)
    }

    /// Queues an autocmd event and flushes immediately unless already inside Lua.
    pub(crate) fn emit_event(
        &mut self,
        event: &'static str,
        w: Option<WindowId>,
        buf: Option<BufferId>,
        detail: Option<String>,
    ) {
        if self.lua.is_none() {
            return;
        }
        self.pending_events.push_back(AutocmdEvent {
            event,
            w,
            buf,
            detail,
        });
        if !self.in_lua {
            crate::lua::flush_events(self);
        }
    }

    /// `want` if the layout still holds it, else the first tiled pane.
    pub(crate) fn fallback_focus(layout: &Layout, want: Option<PaneId>) -> PaneId {
        let panes = layout.panes();
        want.filter(|p| panes.contains(p))
            .unwrap_or_else(|| layout.tiled_panes()[0])
    }

    fn default_space_name(root: &Path) -> String {
        root.file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| "root".to_string())
    }

    fn unique_space_name(&self, base: &str, exclude: Option<SpaceId>) -> String {
        let taken = |n: &str| {
            self.spaces
                .values()
                .any(|s| Some(s.id) != exclude && s.name == n)
        };
        if !taken(base) {
            return base.to_string();
        }
        (2..)
            .map(|i| format!("{base}-{i}"))
            .find(|n| !taken(n))
            .expect("unbounded range")
    }

    pub(crate) fn rename_space(
        &mut self,
        space: SpaceId,
        name: Option<&str>,
    ) -> Result<(), String> {
        let root = self
            .spaces
            .get(&space)
            .ok_or_else(|| "no space".to_string())?
            .root
            .clone();
        let next = match name {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err("space name cannot be empty".into());
                }
                if trimmed.chars().any(char::is_control) {
                    return Err("space name cannot contain control characters".into());
                }
                if self
                    .spaces
                    .values()
                    .any(|s| s.id != space && s.name == trimmed)
                {
                    return Err(format!("space \"{trimmed}\" already exists"));
                }
                trimmed.to_string()
            }
            None => self.unique_space_name(&Self::default_space_name(&root), Some(space)),
        };
        if let Some(sp) = self.spaces.get_mut(&space) {
            sp.name = next;
        }
        Ok(())
    }

    pub(crate) fn create_space(&mut self, name: Option<&str>, root: PathBuf) -> SpaceId {
        let base = match name {
            Some(n) => n.to_string(),
            None => Self::default_space_name(&root),
        };
        let name = self.unique_space_name(&base, None);
        let id = SpaceId(self.alloc());
        let git_stamp = git_stamp(&root);
        self.spaces.insert(
            id,
            Space {
                id,
                name,
                root,
                windows: Vec::new(),
                buffers: Vec::new(),
                git: None,
                git_stamp,
            },
        );
        self.space_refresh_git(id);
        id
    }

    pub fn attach(&mut self, cwd: &Path, req: &SpaceRequest, width: u16, height: u16) -> WindowId {
        self.attach_inner(cwd, req, width, height, false).0
    }

    /// Attaches to `req`, sharing (mirroring) an already-attached window in
    /// the space when one exists. Returns `(window_id, joined_existing)`.
    pub fn attach_shared(
        &mut self,
        cwd: &Path,
        req: &SpaceRequest,
        width: u16,
        height: u16,
    ) -> (WindowId, bool) {
        self.attach_inner(cwd, req, width, height, true)
    }

    fn attach_inner(
        &mut self,
        cwd: &Path,
        req: &SpaceRequest,
        width: u16,
        height: u16,
        share: bool,
    ) -> (WindowId, bool) {
        let home_or_root = || {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .unwrap_or_else(|| PathBuf::from("/"))
        };
        let (root, existing) = if cwd.as_os_str().is_empty() {
            let existing = match req {
                SpaceRequest::Auto => self
                    .spaces
                    .values()
                    .max_by_key(|s| {
                        let attached = s
                            .windows
                            .iter()
                            .any(|w| self.windows.get(w).is_some_and(|win| win.is_attached()));
                        (attached, self.space_last_used(s), std::cmp::Reverse(s.id))
                    })
                    .map(|s| s.id),
                SpaceRequest::Named(n) => self.spaces.values().find(|s| &s.name == n).map(|s| s.id),
                SpaceRequest::New => None,
            };
            (home_or_root(), existing)
        } else {
            let root = project_root(cwd);
            let existing = match req {
                SpaceRequest::Auto => self.spaces.values().find(|s| s.root == root).map(|s| s.id),
                SpaceRequest::Named(n) => self.spaces.values().find(|s| &s.name == n).map(|s| s.id),
                SpaceRequest::New => None,
            };
            (root, existing)
        };
        let space = existing.unwrap_or_else(|| {
            let name = match req {
                SpaceRequest::Named(n) => Some(n.as_str()),
                _ => None,
            };
            self.create_space(name, root)
        });
        self.attach_space_inner(space, width, height, share)
    }

    fn attach_space(&mut self, space: SpaceId, width: u16, height: u16) -> WindowId {
        self.attach_space_inner(space, width, height, false).0
    }

    fn attach_space_inner(
        &mut self,
        space: SpaceId,
        width: u16,
        height: u16,
        share: bool,
    ) -> (WindowId, bool) {
        if share
            && let Some(id) = self.spaces[&space]
                .windows
                .iter()
                .copied()
                .find(|w| self.windows.get(w).is_some_and(|win| win.is_attached()))
        {
            return (id, true);
        }
        let reuse = self.spaces[&space]
            .windows
            .iter()
            .filter_map(|w| self.windows.get(w))
            .filter_map(|w| w.detached_at.map(|at| (at, w.id)))
            .max()
            .map(|(_, id)| id);
        if let Some(id) = reuse {
            let win = self.windows.get_mut(&id).expect("window exists");
            win.detached_at = None;
            win.width = width;
            win.height = height;
            self.show_config_error(id);
            return (id, false);
        }

        let buffer = self.add_scratch();
        let pane = self.new_pane(buffer);
        let id = self.new_window(space, Layout::new(pane), pane, width, height);
        self.show_config_error(id);
        self.spaces
            .get_mut(&space)
            .expect("space exists")
            .buffers
            .push(buffer);
        (id, false)
    }

    /// An attached window of `space` showing `layout`.
    pub(crate) fn new_window(
        &mut self,
        space: SpaceId,
        layout: Layout,
        focus: PaneId,
        width: u16,
        height: u16,
    ) -> WindowId {
        let id = WindowId(self.alloc());
        self.windows.insert(
            id,
            Window {
                id,
                space,
                layout,
                focus,
                width,
                height,
                detached_at: None,
                mode: Mode::default(),
                message: None,
                keys: KeyState::default(),
                prompt: None,
                popup: None,
                menu: None,
                signature: None,
                recording: None,
                change: None,
                last_change: None,
                last_find: None,
                hlsearch: false,
                search_labels: true,
                subst_preview: None,
                flash: None,
                which_key: None,
                which_key_scroll: 0,
                yank_flash: None,
                toasts: Vec::new(),
                references_at: None,
                search_origin: None,
                confirm: None,
                after_save: None,
                sudo: None,
                explorer_preview: None,
                preview_wanted: None,
                term_escape_pending: false,
                last_key_at: None,
                graphics: false,
                scroll_margins: false,
                nested_mux: false,
                multi_cursors: false,
                images: Vec::new(),
                image_previews: BTreeMap::new(),
                image_wanted: BTreeMap::new(),
                scroll_sync: Vec::new(),
                cursor_seen: None,
                last_click: None,
                peer_label: None,
                peer_spaces: Vec::new(),
                options: Options::default(),
                layers: WindowLayers::default(),
            },
        );
        self.recompute_options(id);
        let sp = self.spaces.get_mut(&space).expect("space exists");
        sp.windows.push(id);
        id
    }

    fn show_config_error(&mut self, w: WindowId) {
        let errors = self.config_errors();
        if !errors.is_empty() {
            self.set_message(w, errors.join("; "), true);
        }
    }

    fn config_errors(&self) -> Vec<String> {
        let toml = self.config_error.iter().map(|e| format!("config: {e}"));
        let lua = self.init_error.iter().map(|e| format!("init.lua: {e}"));
        toml.chain(lua).chain(self.runtime_messages()).collect()
    }

    fn runtime_messages(&self) -> impl Iterator<Item = String> + '_ {
        let missing = self
            .runtime_missing
            .then(|| "runtime: no runtime directory found (set NEO_RUNTIME)".to_string());
        self.runtime_errors.iter().cloned().chain(missing)
    }

    /// Rebuilds the keymaps from the defaults, `config.toml` keys and Lua
    /// keys, recomputes every window's options and drops pending key state.
    /// Returns errors from building the highlight stack; then nothing
    /// changes (keymaps, options and the previous stack stay).
    pub(crate) fn rebuild_config(&mut self) -> Vec<String> {
        // Config and init.lua are each validated whole when read, so a
        // failure here is not attributable to the Lua layer.
        match self.rebuild_config_raw() {
            Ok(()) => Vec::new(),
            Err(e) => vec![format!("config: {e}")],
        }
    }

    /// The first `config.toml` key naming an action that is neither built
    /// in nor added by `init.lua` (`Config` takes those on trust).
    fn unknown_config_action(&self) -> Option<String> {
        self.config
            .keys
            .iter()
            .find_map(|(scope, keys, b)| match b {
                Some(Binding::Action(Action::Custom(n)))
                    if !self.lua_layer.actions.contains_key(n) =>
                {
                    let table = crate::core::bindings::SCOPES
                        .iter()
                        .find(|(_, s)| s == scope)
                        .map_or("", |(t, _)| t);
                    let keys: Vec<String> =
                        keys.iter().map(crate::core::keyparse::key_name).collect();
                    Some(format!(
                        "keys.{table}.\"{}\": unknown action: {n}",
                        keys.join(" ")
                    ))
                }
                _ => None,
            })
    }

    /// `rebuild_config` with the highlight error unlabeled.
    /// Highlights are built and validated first: on error nothing changes.
    pub(crate) fn rebuild_config_raw(&mut self) -> Result<(), String> {
        let highlights = self.build_highlights(&self.config, &self.lua_layer)?;
        self.highlights = highlights;
        for d in self.lsp.deco.values_mut() {
            d.semantic.version = None;
        }
        let mut keymaps = Keymaps::defaults();
        for (scope, keys, binding) in self.config.keys.iter().chain(&self.lua_layer.keys) {
            keymaps.bind(*scope, keys, binding.clone());
        }
        for (scope, keys, label) in self.config.labels.iter().chain(&self.lua_layer.labels) {
            keymaps.set_label(*scope, keys, label.clone());
        }
        self.keymaps = keymaps;
        let ids: Vec<WindowId> = self.windows.keys().copied().collect();
        for id in ids {
            self.recompute_options(id);
            if let Some(win) = self.windows.get_mut(&id) {
                win.keys = KeyState::default();
            }
        }
        Ok(())
    }

    pub fn set_site_dir(&mut self, dir: PathBuf) {
        self.site_dir = Some(dir);
    }

    /// The plugin manager's root: git plugins live in its subdirectories,
    /// and each installed one joins the runtime path.
    pub fn set_plugins_dir(&mut self, dir: PathBuf) {
        self.plugins_dir = Some(dir);
    }

    pub fn plugins_dir(&self) -> Option<&Path> {
        self.plugins_dir.as_deref()
    }

    pub(crate) fn config_dir_path(&self) -> Option<&Path> {
        self.config_dir.as_deref()
    }

    /// The cache dir: a parser reinstalled at a path already loaded is
    /// loaded from a copy under `<dir>/parsers`.
    pub fn set_cache_dir(&mut self, dir: PathBuf) {
        self.syntax.languages.set_copy_dir(dir.join("parsers"));
    }

    pub fn set_state_dir(&mut self, dir: PathBuf) {
        self.state_dir = Some(dir);
    }

    /// The system runtime: its `lua/` is on `package.path` and its
    /// `plugin/*.lua` run before `init.lua`.
    pub fn set_system_runtime(&mut self, dir: PathBuf) {
        self.system_runtime = Some(dir);
    }

    pub fn system_runtime(&self) -> Option<&Path> {
        self.system_runtime.as_deref()
    }

    /// Records that no system runtime was found; shown like a config error.
    pub fn note_missing_runtime(&mut self) {
        self.runtime_missing = true;
    }

    /// Config dir, site dir, `config.runtimepath`, every installed plugin
    /// under the plugins dir (sorted), then the system runtime; missing
    /// ones skipped. Plugin dirs contribute `lua/`, `plugin/` sources are
    /// the manager's job, and `queries/`/`parser/`/`themes/` work as in
    /// any runtime dir.
    pub fn runtime_dirs(&self) -> Vec<PathBuf> {
        self.runtime_dirs_for(&self.config)
    }

    fn runtime_dirs_for(&self, config: &Config) -> Vec<PathBuf> {
        let mut dirs = crate::syntax::runtime::runtime_dirs(
            self.config_dir.as_deref(),
            self.site_dir.as_deref(),
            &config.runtimepath,
            None,
        );
        if let Some(root) = &self.plugins_dir
            && let Ok(rd) = std::fs::read_dir(root)
        {
            let mut subs: Vec<PathBuf> = rd
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .map(|e| e.path())
                .collect();
            subs.sort();
            dirs.extend(subs);
        }
        if let Some(system) = &self.system_runtime
            && system.is_dir()
        {
            dirs.push(system.clone());
        }
        dirs
    }

    /// The highlight stack for `config` with `lua` on top: the Lua theme,
    /// else the config theme, plus `config.highlight` and the Lua groups.
    pub(crate) fn build_highlights(
        &self,
        config: &Config,
        lua: &LuaLayer,
    ) -> Result<Highlights, String> {
        let theme = match lua.theme.as_ref().or(config.theme.as_ref()) {
            Some(n) => Some(find_theme(&self.runtime_dirs_for(config), n)?),
            None => None,
        };
        Highlights::new(theme, config.highlight.clone(), &lua.highlights)
    }

    /// Effective detected or overridden language for `buf`.
    pub fn buffer_language(&self, buf: BufferId) -> Option<String> {
        let b = self.buffers.get(&buf)?;
        if let Some(ft) = &b.filetype_override {
            return Some(ft.clone());
        }
        if let Some(s) = &b.syntax {
            return Some(s.lang.clone());
        }
        let ft = Filetypes::merged(&self.config.filetype, &self.lua_layer.filetype);
        b.path
            .as_deref()
            .and_then(|p| ft.detect(p, Some(&b.line(0))))
    }

    /// The `indents.scm` indent override for an Enter split at
    /// `head_line` of `buf`, if a capture covers it.
    pub fn indents_override(&self, buf: BufferId, head_line: usize, unit: &str) -> Option<String> {
        let b = self.buffers.get(&buf)?;
        // Captures covering `head_line` reach into the next line's first
        // byte, so these two lines' bytes are enough.
        let bytes = b.text.line_to_byte(head_line.min(b.text.len_lines()))
            ..b.text.line_to_byte((head_line + 2).min(b.text.len_lines()));
        let captures = b
            .syntax
            .as_ref()?
            .indent_captures(&b.text, &self.syntax, bytes);
        crate::core::fold::indents_indent(
            &captures,
            head_line,
            &|l| {
                b.line(l)
                    .chars()
                    .take_while(|&c| c == ' ' || c == '\t')
                    .collect()
            },
            unit,
        )
    }

    /// `:inspect` / `:inspect-tree`: the highlight captures (or the node
    /// path) at the cursor, in the window's popup.
    pub fn do_inspect(&mut self, w: WindowId, tree: bool) {
        let buf = self.focused_buffer(w);
        let (byte, row, path) = {
            let Some(b) = self.buffer(buf) else {
                return;
            };
            let Some(syntax) = &b.syntax else {
                self.set_message(w, "inspect: no syntax for this buffer", true);
                return;
            };
            let win = self.window(w);
            let pane = win.and_then(|win| self.pane(win.focus));
            let insert = win.is_some_and(|x| x.mode == Mode::Insert);
            let pos = pane.map_or(0, |p| {
                let r = p.selection.primary();
                (if insert { r.head } else { r.cursor() }).min(b.text.len_chars())
            });
            let byte = b.text.char_to_byte(pos);
            let row = b.text.char_to_line(pos);
            let path = syntax.node_path(byte);
            (byte, row, path)
        };
        let lines = if tree {
            if path.is_empty() {
                self.set_message(w, "inspect: no node at cursor", true);
                return;
            }
            path.iter()
                .enumerate()
                .map(|(i, (kind, lang, (sr, sc, er, ec)))| {
                    format!("{}{kind} ({lang}) {sr}:{sc}-{er}:{ec}", "  ".repeat(i))
                })
                .collect::<Vec<_>>()
        } else {
            let text = self.buffer(buf).map(|b| b.text.clone()).unwrap_or_default();
            let pos_of = |byte: usize| {
                let l = text.byte_to_line(byte.min(text.len_bytes()));
                let c = text.byte_to_char(byte.min(text.len_bytes())) - text.line_to_char(l);
                (l, c)
            };
            match self.buffer_matches(buf, "highlights", row..row + 1) {
                Ok(Some(matches)) => {
                    let mut out = Vec::new();
                    for m in &matches {
                        for (name, r) in &m.captures {
                            if r.start <= byte && byte < r.end.max(r.start + 1) {
                                let (sr, sc) = pos_of(r.start);
                                let (er, ec) = pos_of(r.end);
                                out.push(format!("@{name}.{} {sr}:{sc}-{er}:{ec}", m.lang));
                            }
                        }
                    }
                    if out.is_empty() {
                        out.push("no highlights at cursor".to_string());
                    }
                    out
                }
                Ok(None) => {
                    self.set_message(w, "inspect: query timed out", true);
                    return;
                }
                Err(e) => {
                    self.set_message(w, format!("inspect: {e}"), true);
                    return;
                }
            }
        };
        if let Some(win) = self.window_mut(w) {
            win.popup = Some(Popup {
                groups: !tree && lines.first().is_some_and(|l| l.starts_with('@')),
                ..Popup::new(lines)
            });
        }
    }

    /// The `highlights.scm` `:edit-query` would open for `w`'s buffer.
    pub fn edit_query_path(&self, w: WindowId) -> Result<std::path::PathBuf, String> {
        let buf = self.focused_buffer(w);
        let lang = self
            .buffer_language(buf)
            .ok_or("edit-query: no language for this buffer")?;
        for dir in self.runtime_dirs() {
            let p = dir.join("queries").join(&lang).join("highlights.scm");
            if p.is_file() {
                return Ok(p);
            }
        }
        Err(format!(
            "edit-query: no highlights.scm for {lang} in the runtime path"
        ))
    }

    /// Effective options for `buf` viewed from `w`:
    /// `default < config < init.lua < [filetype.options.<lang>] < buffer.options < env/cli/:set`.
    /// Preserves direct `win.options` mutations when neither filetype nor
    /// buffer-local layers override anything.
    pub fn buffer_options(&self, w: WindowId, buf: BufferId) -> Options {
        let mut opts = self
            .windows
            .get(&w)
            .map_or_else(Options::default, |win| win.options.clone());
        let lang = self.buffer_language(buf);
        let cfg_ft = lang
            .as_deref()
            .and_then(|l| self.config.filetype_options.get(l));
        let lua_ft = lang
            .as_deref()
            .and_then(|l| self.lua_layer.filetype_options.get(l));
        let buf_opts = self.buffers.get(&buf).map(|b| &b.options);
        let detected = self
            .buffers
            .get(&buf)
            .map(|b| &b.detected)
            .filter(|_| opts.detect_indent);
        let has_local = cfg_ft.is_some()
            || lua_ft.is_some()
            || buf_opts.is_some_and(|o| !o.is_empty())
            || detected.is_some_and(|o| !o.is_empty());
        if has_local {
            if let Some(l) = cfg_ft {
                opts.apply(l);
            }
            if let Some(l) = lua_ft {
                opts.apply(l);
            }
            // The file's own indentation beats the language's defaults.
            if let Some(l) = detected {
                opts.apply(l);
            }
            if let Some(l) = buf_opts {
                opts.apply(l);
            }
            if let Some(win) = self.windows.get(&w) {
                opts.apply(&win.layers.env);
                opts.apply(&win.layers.cli);
                opts.apply(&win.layers.set);
            }
        }
        opts
    }

    /// Recomputes a window's options from `[config, lua, env, cli, set]`.
    pub(crate) fn recompute_options(&mut self, w: WindowId) {
        if let Some(win) = self.windows.get_mut(&w) {
            win.options = Options::resolve(&[
                &self.config.options,
                &self.lua_layer.options,
                &win.layers.env,
                &win.layers.cli,
                &win.layers.set,
            ]);
        }
    }

    /// Replaces the window's env and cli layers (keeping the `:set` layer)
    /// and recomputes its options. Returns one error per bad entry; valid
    /// entries still apply. Errors are also appended to the window message.
    pub fn set_overrides(
        &mut self,
        w: WindowId,
        env: &[(String, String)],
        cli: &[(String, String)],
    ) -> Vec<String> {
        let mut errors = Vec::new();
        let mut build = |entries: &[(String, String)], label: &dyn Fn(&str) -> String| {
            let mut layer = OptionsLayer::default();
            for (name, value) in entries {
                if let Err(e) = layer.set(name, value) {
                    errors.push(format!("{}: {e}", label(name)));
                }
            }
            layer
        };
        let env_layer = build(env, &|n| format!("NEO_{}", n.to_uppercase()));
        let cli_layer = build(cli, &|n| format!("--set {n}"));
        let Some(win) = self.windows.get_mut(&w) else {
            return errors;
        };
        win.layers.env = env_layer;
        win.layers.cli = cli_layer;
        self.recompute_options(w);
        if !errors.is_empty() {
            self.push_error(w, errors.join("; "));
        }
        errors
    }

    /// `:set`: updates the window's `set` layer. An invalid value changes
    /// nothing.
    pub(crate) fn set_option(
        &mut self,
        w: WindowId,
        name: &str,
        value: &str,
    ) -> Result<(), ActionError> {
        let win = self.windows.get_mut(&w).ok_or(ActionError::NoSuchWindow)?;
        win.layers
            .set
            .set(name, value)
            .map_err(ActionError::Failed)?;
        self.recompute_options(w);
        Ok(())
    }

    /// Grammar installs queued by [`Session::update_syntax`], for the
    /// server to run.
    pub fn take_install_requests(&mut self) -> Vec<InstallRequest> {
        std::mem::take(&mut self.install_requests)
    }

    /// A background install of `lang` ended. On success its language and
    /// queries are forgotten and every buffer using it is re-detected and
    /// parsed afresh (old trees belong to the old parser). A failure is not
    /// retried until the config is read again; `Unknown` fails silently.
    pub fn install_finished(&mut self, lang: &str, outcome: InstallOutcome) {
        let windows = self.windows_showing(lang);
        self.installing.remove(lang);
        let waiting = self.install_buffers.remove(lang).unwrap_or_default();
        let tool = matches!(outcome, InstallOutcome::ToolMissing(_));
        match outcome {
            InstallOutcome::Installed => {
                eprintln!("grammar {lang} installed");
                self.installed.insert(lang.to_string());
                self.syntax.forget(lang);
                for b in self.buffers.values_mut() {
                    let uses = b.syntax.as_ref().is_some_and(|syn| {
                        syn.lang == lang || syn.layers.iter().any(|l| l.lang == lang)
                    });
                    if uses || waiting.contains(&b.id) {
                        b.syntax = None;
                    }
                }
                for w in windows {
                    self.set_message(w, format!("grammar {lang} installed"), false);
                }
            }
            InstallOutcome::Unknown => {
                self.install_failed.insert(lang.to_string());
                self.clear_installing_message(&windows, lang);
            }
            // Only the first missing tool since the config was read is
            // reported, so installs already in flight don't flood.
            InstallOutcome::ToolMissing(_) if self.install_tool_missing => {
                self.install_failed.insert(lang.to_string());
                self.clear_installing_message(&windows, lang);
            }
            InstallOutcome::Failed(m) | InstallOutcome::ToolMissing(m) => {
                self.install_tool_missing |= tool;
                self.install_failed.insert(lang.to_string());
                let e = format!("treesitter: install {lang} failed: {m}");
                eprintln!("{e}");
                for w in windows {
                    self.push_error(w, e.clone());
                }
            }
        }
    }

    /// Clears `installing grammar <lang>…` where it is still shown.
    fn clear_installing_message(&mut self, windows: &[WindowId], lang: &str) {
        let text = format!("installing grammar {lang}…");
        for w in windows {
            if let Some(win) = self.windows.get_mut(w)
                && win.message.as_ref().is_some_and(|m| m.text == text)
            {
                win.message = None;
            }
        }
    }

    /// Whether `lang` (freshly resolved) should be installed: auto-install
    /// is on, there is a site dir, no install found a tool missing and no
    /// install of it ran or runs since the config was read, and its parser
    /// is missing from the runtime path or is neo's own copy built from a
    /// different source.
    fn needs_install(&self, lang: &str) -> bool {
        let Some(site) = &self.site_dir else {
            return false;
        };
        if !self.auto_install()
            || self.install_tool_missing
            || self.installing.contains(lang)
            || self.install_failed.contains(lang)
            || self.installed.contains(lang)
        {
            return false;
        }
        let Some(found) = crate::syntax::language::find_parser(self.syntax.dirs(), lang) else {
            return true;
        };
        if found != site.join("parser").join(format!("{lang}.so")) {
            return false;
        }
        let Ok(recorded) =
            std::fs::read_to_string(site.join("parser-info").join(format!("{lang}.source")))
        else {
            return false;
        };
        let specs = self.grammar_specs();
        recorded.trim_end()
            != crate::install::source_key(
                specs.get(lang),
                crate::install::NVIM_TREESITTER_REV,
                crate::install::NVIM_TS_TEXTOBJECTS_REV,
            )
    }

    /// Attached windows with a pane showing a buffer of `lang`, or one
    /// waiting on its install.
    fn windows_showing(&self, lang: &str) -> Vec<WindowId> {
        let waiting = self.install_buffers.get(lang);
        let wants = |b: BufferId| {
            waiting.is_some_and(|set| set.contains(&b))
                || self
                    .buffers
                    .get(&b)
                    .and_then(|b| b.syntax.as_ref())
                    .is_some_and(|syn| syn.lang == lang)
        };
        self.windows
            .values()
            .filter(|w| w.is_attached())
            .filter(|w| {
                w.layout
                    .panes()
                    .iter()
                    .any(|p| self.panes.get(p).is_some_and(|p| wants(p.buffer)))
            })
            .map(|w| w.id)
            .collect()
    }

    /// Queues installs for the languages `wants` lists (buffer, language)
    /// that need one, and tells the windows showing them.
    fn queue_installs(&mut self, wants: Vec<(BufferId, String)>) {
        let mut announce = BTreeSet::new();
        for (b, lang) in wants {
            if !self.installing.contains(&lang) {
                if !self.needs_install(&lang) {
                    continue;
                }
                self.installing.insert(lang.clone());
                self.install_requests.push(InstallRequest {
                    lang: lang.clone(),
                    specs: self.grammar_specs().into_iter().collect(),
                });
            }
            self.install_buffers
                .entry(lang.clone())
                .or_default()
                .insert(b);
            announce.insert(lang);
        }
        for lang in announce {
            for w in self.windows_showing(&lang) {
                // An error showing (e.g. `config:` from attach) stays.
                let error = self
                    .windows
                    .get(&w)
                    .and_then(|win| win.message.as_ref())
                    .is_some_and(|m| m.error);
                if !error {
                    self.set_message(w, format!("installing grammar {lang}…"), false);
                }
            }
        }
    }

    /// Grammar entries: Lua over `config.toml`, by name.
    pub fn grammar_specs(&self) -> std::collections::BTreeMap<String, crate::config::GrammarSpec> {
        let mut out = self.config.grammar.clone();
        out.extend(self.lua_layer.grammar.clone());
        out
    }

    /// Whether missing grammars install automatically (Lua, then TOML, then on).
    pub fn auto_install(&self) -> bool {
        self.lua_layer
            .auto_install
            .or(self.config.auto_install)
            .unwrap_or(true)
    }

    /// Remembers the config directory and loads `config.toml` and
    /// `init.lua` from it. A file that fails keeps the defaults for its
    /// layer, and its error is shown on every attach.
    pub fn load_config(&mut self, dir: PathBuf) {
        self.config_dir = Some(dir);
        self.read_config(true);
        self.update_syntax();
    }

    /// Whether the server should poll the disk: file buffers to reload, a
    /// config directory to watch, or spaces with git repos to monitor.
    pub fn wants_disk_check(&self) -> bool {
        self.config_dir.is_some()
            || self.has_file_buffers()
            || self.spaces.values().any(|s| !s.git_stamp.is_empty())
    }

    /// Reloads the config, as `:reload-config` does, when `config.toml`,
    /// `init.lua` or a file under `lua/` or `themes/` changed (or appeared
    /// or went away) since the last read. Every attached window gets the
    /// outcome on its message line.
    pub fn check_config_changes(&mut self) {
        let Some(dir) = self.config_dir.as_deref() else {
            return;
        };
        if self.in_lua
            || (config_stamp(dir) == self.config_stamp && !self.config_includes.changed())
        {
            return;
        }
        let errors = self.read_config(false);
        let (text, error) = match errors.is_empty() {
            true => ("config reloaded (changed on disk)".to_string(), false),
            false => (errors.join("; "), true),
        };
        let windows: Vec<WindowId> = self
            .windows
            .values()
            .filter(|w| w.detached_at.is_none())
            .map(|w| w.id)
            .collect();
        for w in windows {
            self.set_message(w, text.clone(), error);
        }
        self.update_syntax();
    }

    pub(crate) fn reload_config(&mut self, w: WindowId) {
        let errors = self.read_config(false);
        if errors.is_empty() {
            self.set_message(w, "config reloaded", false);
        } else {
            self.set_message(w, errors.join("; "), true);
        }
        // After the message, so syntax errors are appended to it. Not
        // inside Lua (`neo.cmd("reload-config")`): custom predicates would
        // re-enter it; the server's reconcile reparses before rendering.
        if !self.in_lua {
            self.update_syntax();
        }
    }

    /// Reads both config files; a file that fails keeps its previous layer.
    /// At startup its error is remembered for attach. Later, a failure only
    /// replaces an error that is already remembered: the layer in use is
    /// still the last good one. Returns this read's errors.
    fn read_config(&mut self, startup: bool) -> Vec<String> {
        self.snippet_defs.clear();
        let Some(dir) = self.config_dir.clone() else {
            return vec!["config: no config directory".to_string()];
        };
        // Taken before reading, so a write during the read reloads again.
        self.config_stamp = config_stamp(&dir);
        let mut errors = Vec::new();
        let mut remember =
            |slot: &mut Option<String>, label: &str, result: Result<(), String>| match result {
                Ok(()) => *slot = None,
                Err(e) => {
                    errors.push(format!("{label}: {e}"));
                    if startup || slot.is_some() {
                        *slot = Some(e);
                    }
                }
            };
        // A bad theme or highlight rejects the whole file, judged without
        // the Lua layer.
        let (loaded, includes) = Config::load_tree(&dir.join("config.toml"));
        self.config_includes = includes;
        let prev = self.config.clone();
        let toml = loaded.and_then(|c| {
            self.build_highlights(&c, &LuaLayer::default())?;
            self.config = c;
            Ok(())
        });
        let lua = crate::lua::load_init(self, &dir);
        // So does a key naming an action `init.lua` didn't add, judged once it ran.
        let toml = toml.and_then(|()| match self.unknown_config_action() {
            Some(e) => {
                self.config = prev;
                Err(e)
            }
            None => Ok(()),
        });
        self.sync_config_remotes();
        remember(&mut self.config_error, "config", toml);
        remember(&mut self.init_error, "init.lua", lua);
        errors.extend(self.runtime_messages());
        let rebuild = self.rebuild_config();
        errors.extend(rebuild);
        // Parsers, queries, filetypes or predicates may have changed:
        // forget them all and re-detect and reparse every buffer.
        self.syntax.clear();
        self.install_failed.clear();
        self.installed.clear();
        self.install_tool_missing = false;
        self.lsp.reset();
        if let Some(lua) = &self.lua {
            self.syntax
                .queries
                .set_custom_predicates(crate::lua::predicate_names(lua));
        }
        for b in self.buffers.values_mut() {
            b.syntax = None;
        }
        errors
    }

    /// Fires `TextChanged` once per file buffer whose `version` moved since
    /// the last emission. Called before `update_syntax` in server reconcile.
    pub fn fire_text_changed(&mut self) {
        if self.lua.is_none() {
            return;
        }
        let mut changed: Vec<BufferId> = self
            .buffers
            .values()
            .filter(|b| {
                !b.nofile
                    && b.items.is_none()
                    && b.explorer.is_none()
                    && b.multi.is_none()
                    && b.term.is_none()
                    && b.version != b.last_text_changed_version
            })
            .map(|b| b.id)
            .collect();
        changed.sort_by_key(|b| b.0);
        for bid in changed {
            if let Some(b) = self.buffers.get_mut(&bid) {
                b.last_text_changed_version = b.version;
            }
            let win = self.window_for_buffer(bid);
            self.emit_event("TextChanged", win, Some(bid), None);
        }
    }

    /// Fires `CursorMoved` once per window whose focused pane's primary
    /// cursor row (or buffer) moved since the last emission.
    pub fn fire_cursor_moved(&mut self) {
        if self.lua.is_none() {
            return;
        }
        let wins: Vec<WindowId> = self.windows.keys().copied().collect();
        for w in wins {
            let Some(win) = self.windows.get(&w) else {
                continue;
            };
            let Some(pane) = self.panes.get(&win.focus) else {
                continue;
            };
            let buf = pane.buffer;
            let at = pane.selection.primary().cursor();
            let row = self
                .buffers
                .get(&buf)
                .map_or(0, |b| b.text.char_to_line(at.min(b.text.len_chars())));
            if win.cursor_seen == Some((buf, row)) {
                continue;
            }
            if let Some(win) = self.windows.get_mut(&w) {
                win.cursor_seen = Some((buf, row));
            }
            self.emit_event("CursorMoved", Some(w), Some(buf), None);
        }
    }

    /// Keeps each `scroll_sync` group's panes at the master pane's scroll
    /// (the focused pane when grouped, else the first): prunes panes that
    /// are gone and clamps to each buffer's last line. A no-op without
    /// groups.
    pub fn sync_scrolled_panes(&mut self) {
        let wins: Vec<WindowId> = self.windows.keys().copied().collect();
        for w in wins {
            let Some(groups) = self.windows.get(&w).map(|x| x.scroll_sync.clone()) else {
                continue;
            };
            if groups.is_empty() {
                continue;
            }
            let focus = self.windows.get(&w).map(|x| x.focus);
            let mut cleaned = Vec::new();
            for group in groups {
                let group: Vec<PaneId> = group
                    .into_iter()
                    .filter(|p| self.panes.contains_key(p))
                    .collect();
                if group.len() < 2 {
                    continue;
                }
                let master = group
                    .iter()
                    .copied()
                    .find(|p| Some(*p) == focus)
                    .unwrap_or(group[0]);
                let (scroll, hscroll) = self
                    .panes
                    .get(&master)
                    .map_or((0, 0), |p| (p.scroll, p.hscroll));
                // The leader's cursor as (line, column), mirrored too.
                let cursor = self.panes.get(&master).and_then(|p| {
                    let text = &self.buffers.get(&p.buffer)?.text;
                    let c = p.selection.primary().cursor().min(text.len_chars());
                    let line = text.char_to_line(c);
                    Some((line, c - text.line_to_char(line)))
                });
                for p in &group {
                    if *p == master {
                        continue;
                    }
                    let Some(pane) = self.panes.get_mut(p) else {
                        continue;
                    };
                    let Some(text) = self.buffers.get(&pane.buffer).map(|b| &b.text) else {
                        continue;
                    };
                    let last = crate::core::text::last_line(text);
                    pane.scroll = scroll.min(last);
                    pane.hscroll = hscroll;
                    if let Some((line, col)) = cursor {
                        let line = line.min(last);
                        let start = text.line_to_char(line);
                        let c = (start + col).min(crate::core::text::line_end(text, line));
                        let range = crate::core::selection::Range::point(c, text.len_chars());
                        pane.selection = crate::core::selection::Selection::single(range);
                    }
                }
                cleaned.push(group);
            }
            if let Some(win) = self.windows.get_mut(&w) {
                win.scroll_sync = cleaned;
            }
        }
    }

    /// Brings every buffer's syntax up to date: (re)detects its language
    /// from its path (so `:w <newpath>` and filetype changes apply), then
    /// reparses the dirty ones. New syntax errors are logged and shown once
    /// on every attached window. Called before rendering.
    pub fn take_parse_spawns(&mut self) -> Vec<crate::syntax::ParseRequest> {
        std::mem::take(&mut self.parse_spawns)
    }

    pub fn parse_finished(&mut self, outcome: crate::syntax::ParseOutcome) {
        if self
            .parsing
            .get(&outcome.buf)
            .is_some_and(|(v, l)| *v == outcome.version && l == &outcome.lang)
        {
            self.parsing.remove(&outcome.buf);
        }
        let filetypes = Filetypes::merged(&self.config.filetype, &self.lua_layer.filetype);
        let big_threshold = self.bigfile_threshold();
        let mut wants = Vec::new();
        let Some(b) = self.buffers.get_mut(&outcome.buf) else {
            return;
        };
        if b.version != outcome.version
            || b.last_filetype.as_deref() != Some(&outcome.lang)
            || b.text.len_bytes() > big_threshold
        {
            return;
        }
        if let Some(err) = outcome.error {
            self.syntax.report(err);
            return;
        }
        if outcome.timed_out {
            self.syntax.report_timeout(&outcome.lang, b.path.as_deref());
            b.syntax = Some(Syntax::timed_out(outcome.lang, b.text.len_bytes()));
        } else if let Some(tree) = outcome.tree {
            let mut syn = Syntax::new(outcome.lang);
            if let Err(e) = syn.finish_root_update(
                tree,
                &b.text,
                b.path.as_deref(),
                &mut self.syntax,
                self.lua.as_ref(),
                &filetypes,
            ) {
                self.syntax.report(e);
            }
            wants.extend(self.syntax.take_resolved().into_iter().map(|l| (b.id, l)));
            b.syntax = Some(syn);
        }
        if !wants.is_empty() {
            self.queue_installs(wants);
        }
    }

    pub fn update_syntax(&mut self) {
        if self.syntax.set_dirs(self.runtime_dirs()) {
            // The caches were cleared: re-detect and reparse every buffer,
            // which also re-warms the queries rendering relies on.
            self.parsing.clear();
            for b in self.buffers.values_mut() {
                b.syntax = None;
            }
        }
        if let Some(lua) = &self.lua {
            self.syntax
                .queries
                .set_custom_predicates(crate::lua::predicate_names(lua));
        }
        let filetypes = Filetypes::merged(&self.config.filetype, &self.lua_layer.filetype);
        let big_threshold = self.bigfile_threshold();
        let async_threshold = self.async_parse_threshold;
        // (buffer, language) pairs that may need an install.
        let mut wants = Vec::new();
        let mut ft_events = Vec::new();
        for b in self.buffers.values_mut() {
            if let Some(lang) = Self::refresh_syntax(
                b,
                &mut self.syntax,
                self.lua.as_ref(),
                &filetypes,
                &self.installing,
                &mut wants,
                b.text.len_bytes() > big_threshold,
                Some((async_threshold, &mut self.parsing, &mut self.parse_spawns)),
            ) {
                ft_events.push((b.id, lang));
            }
        }
        if !wants.is_empty() {
            self.queue_installs(wants);
        }
        let errors = self.syntax.take_errors();
        if !errors.is_empty() {
            for e in &errors {
                eprintln!("{e}");
            }
            let attached: Vec<WindowId> = self
                .windows
                .values()
                .filter(|w| w.is_attached())
                .map(|w| w.id)
                .collect();
            for w in attached {
                for e in &errors {
                    self.push_error(w, e.clone());
                }
            }
        }
        for (bid, lang) in ft_events {
            let win = self.window_for_buffer(bid);
            self.emit_event("FileType", win, Some(bid), Some(lang));
        }
    }

    /// One buffer's step of [`Session::update_syntax`]: re-detects its
    /// language, then reparses it if dirty. Languages that may need an
    /// install are added to `wants`.
    /// The smallest `bigfile_threshold` over attached(=all) windows:
    /// a buffer bigger than every window's threshold skips syntax.
    pub fn bigfile_threshold(&self) -> usize {
        self.windows
            .values()
            .map(|w| w.options.bigfile_threshold)
            .min()
            .unwrap_or(1_500_000)
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn refresh_syntax(
        b: &mut Buffer,
        loader: &mut SyntaxLoader,
        lua: Option<&mlua::Lua>,
        filetypes: &Filetypes,
        installing: &BTreeSet<String>,
        wants: &mut Vec<(BufferId, String)>,
        big: bool,
        async_ctx: Option<(
            usize,
            &mut BTreeMap<BufferId, (i32, String)>,
            &mut Vec<crate::syntax::ParseRequest>,
        )>,
    ) -> Option<String> {
        let lang = b.filetype_override.clone().or_else(|| {
            b.path
                .as_deref()
                .and_then(|p| filetypes.detect(p, Some(&b.line(0))))
        });
        let changed_ft = if b.last_filetype != lang {
            b.last_filetype = lang.clone();
            lang.clone()
        } else {
            None
        };
        if big {
            // Bigfile: language still detected (FileType fires), but no
            // parse is kept.
            b.syntax = None;
            if let Some((_, parsing, _)) = async_ctx {
                parsing.remove(&b.id);
            }
            return changed_ft;
        }
        let needs_cold = match (&b.syntax, &lang) {
            (Some(s), Some(l)) if &s.lang == l => false,
            (_, Some(_)) => true,
            (_, None) => false,
        };
        if needs_cold
            && async_ctx
                .as_ref()
                .is_some_and(|(threshold, _, _)| b.text.len_bytes() >= *threshold)
            && let Some(lang) = lang
        {
            let (_, parsing, spawns) = async_ctx.expect("checked");
            b.syntax = None;
            if installing.contains(&lang) {
                wants.push((b.id, lang.clone()));
            }
            let language = loader.language(&lang);
            wants.extend(loader.take_resolved().into_iter().map(|l| (b.id, l)));
            if let Some(language) = language
                && parsing.get(&b.id) != Some(&(b.version, lang.clone()))
            {
                parsing.insert(b.id, (b.version, lang.clone()));
                spawns.push(crate::syntax::ParseRequest {
                    buf: b.id,
                    version: b.version,
                    lang,
                    text: b.text.clone(),
                    language,
                    budget: loader.parse_budget(),
                });
            }
            return changed_ft;
        }
        match (&b.syntax, lang) {
            (Some(s), Some(lang)) if s.lang == lang => {}
            (_, Some(lang)) => {
                // A new buffer of a language being installed waits too.
                if installing.contains(&lang) {
                    wants.push((b.id, lang.clone()));
                }
                b.syntax = Some(Syntax::new(lang));
            }
            (_, None) => {
                b.syntax = None;
                if let Some((_, parsing, _)) = async_ctx {
                    parsing.remove(&b.id);
                }
            }
        }
        if let Some(syntax) = b.syntax.as_mut()
            && let Err(e) = syntax.update(&b.text, b.path.as_deref(), loader, lua, filetypes)
        {
            loader.report(e);
        }
        wants.extend(loader.take_resolved().into_iter().map(|l| (b.id, l)));
        changed_ft
    }

    /// The `kind` query's matches (e.g. `textobjects`) over lines `rows`
    /// (end exclusive) of `buf`, after bringing that buffer's syntax up to
    /// date. `Ok(Some(vec![]))` without syntax, parser or query; `Ok(None)`
    /// when the query timed out.
    pub fn buffer_matches(
        &mut self,
        buf: BufferId,
        kind: &str,
        rows: std::ops::Range<usize>,
    ) -> Result<Option<Vec<TsMatch>>, String> {
        if kind.is_empty() || !kind.bytes().all(|c| c.is_ascii_lowercase() || c == b'_') {
            return Err(format!("invalid query kind \"{kind}\""));
        }
        let filetypes = Filetypes::merged(&self.config.filetype, &self.lua_layer.filetype);
        let big_threshold = self.bigfile_threshold();
        let Some(b) = self.buffers.get_mut(&buf) else {
            return Ok(Some(Vec::new()));
        };
        let mut wants = Vec::new();
        Self::refresh_syntax(
            b,
            &mut self.syntax,
            self.lua.as_ref(),
            &filetypes,
            &self.installing,
            &mut wants,
            b.text.len_bytes() > big_threshold,
            None,
        );
        if !wants.is_empty() {
            self.queue_installs(wants);
        }
        let Some(b) = self.buffers.get(&buf) else {
            return Ok(Some(Vec::new()));
        };
        let Some(syntax) = &b.syntax else {
            return Ok(Some(Vec::new()));
        };
        let t = &b.text;
        let first = t.char_to_byte(crate::core::text::line_start(t, rows.start));
        let last = t.char_to_byte(crate::core::text::line_start(t, rows.end));
        // `Lua` is a handle: cloning ends the borrow of the loader.
        let patterns_lua = self.syntax.patterns_lua.clone();
        let env = MatchEnv {
            text: t,
            path: b.path.as_deref(),
            patterns_lua: &patterns_lua,
            user_lua: self.lua.as_ref(),
        };
        Ok(syntax.matches(t, first..last, kind, &mut self.syntax, &env))
    }

    pub fn detach(&mut self, w: WindowId) {
        if let Some(win) = self.windows.get_mut(&w) {
            self.detach_seq += 1;
            win.detached_at = Some(self.detach_seq);
        }
    }

    pub fn take_window_switches(&mut self) -> Vec<(WindowId, WindowId)> {
        std::mem::take(&mut self.window_switches)
    }

    pub fn remotes(&self) -> impl Iterator<Item = &crate::core::remote::RemoteEntry> {
        self.remotes.values()
    }

    pub fn remote(&self, name: &str) -> Option<&crate::core::remote::RemoteEntry> {
        self.remotes.get(name)
    }

    pub fn local_space_infos(&self) -> Vec<crate::core::remote::RemoteSpaceInfo> {
        self.spaces
            .values()
            .map(|sp| crate::core::remote::RemoteSpaceInfo {
                id: sp.id.0,
                name: sp.name.clone(),
                root: sp.root.display().to_string(),
                modified: sp
                    .buffers
                    .iter()
                    .any(|id| self.buffer(*id).is_some_and(|b| b.modified())),
                windows: sp.windows.len(),
                attached: sp
                    .windows
                    .iter()
                    .filter(|wid| self.window(**wid).is_some_and(|x| x.is_attached()))
                    .count(),
                buffers: sp
                    .buffers
                    .iter()
                    .filter(|id| self.buffer(**id).is_some_and(|b| b.items.is_none()))
                    .count(),
                branch: sp.git.as_ref().map(|g| g.branch.clone()),
                last_used: self.space_last_used(sp),
            })
            .collect()
    }

    pub fn peer_spaces_for_remote(
        &self,
        target_remote: &str,
    ) -> Vec<crate::core::remote::PeerSpace> {
        use crate::core::remote::{PeerHost, PeerSpace};
        let mut out = Vec::new();
        for sp in self.local_space_infos() {
            out.push(PeerSpace {
                host: PeerHost::Local,
                session: self.name.clone(),
                space: sp,
            });
        }
        for (name, entry) in &self.remotes {
            if name == target_remote {
                continue;
            }
            let session = entry
                .remote_session
                .clone()
                .unwrap_or_else(|| entry.spec.session.clone());
            for sp in &entry.spaces {
                out.push(PeerSpace {
                    host: PeerHost::Remote(name.clone()),
                    session: session.clone(),
                    space: sp.clone(),
                });
            }
        }
        out
    }

    pub fn visible_peer_spaces(&self, w: WindowId) -> Vec<crate::core::remote::PeerSpace> {
        use crate::core::remote::{PeerHost, PeerSpace};
        if let Some(win) = self.window(w)
            && win.peer_label.is_some()
        {
            return win.peer_spaces.clone();
        }
        let mut out = Vec::new();
        for (name, entry) in &self.remotes {
            let session = entry
                .remote_session
                .clone()
                .unwrap_or_else(|| entry.spec.session.clone());
            for sp in &entry.spaces {
                out.push(PeerSpace {
                    host: PeerHost::Remote(name.clone()),
                    session: session.clone(),
                    space: sp.clone(),
                });
            }
        }
        out
    }

    pub fn set_window_peer_context(
        &mut self,
        w: WindowId,
        label: Option<String>,
        peers: Vec<crate::core::remote::PeerSpace>,
    ) {
        if let Some(win) = self.windows.get_mut(&w) {
            win.peer_label = label;
            win.peer_spaces = peers;
        }
    }

    pub fn swap_window_peer_context(
        &mut self,
        w: WindowId,
        label: Option<String>,
        peers: Vec<crate::core::remote::PeerSpace>,
    ) -> (Option<String>, Vec<crate::core::remote::PeerSpace>) {
        if let Some(win) = self.windows.get_mut(&w) {
            (
                std::mem::replace(&mut win.peer_label, label),
                std::mem::replace(&mut win.peer_spaces, peers),
            )
        } else {
            (None, Vec::new())
        }
    }

    pub fn take_remote_outbox(&mut self) -> Vec<crate::core::remote::RemoteOut> {
        std::mem::take(&mut self.remote_outbox)
    }

    pub fn take_peer_switches(&mut self) -> Vec<(WindowId, crate::core::remote::PeerTarget)> {
        std::mem::take(&mut self.peer_switches)
    }

    pub(crate) fn sync_config_remotes(&mut self) {
        use crate::core::remote::{RemoteEntry, RemoteState};
        for (name, spec) in &self.config.remote {
            match self.remotes.get_mut(name) {
                Some(entry) => {
                    if matches!(
                        entry.state,
                        RemoteState::Disconnected | RemoteState::Error(_)
                    ) {
                        entry.spec = spec.clone();
                    }
                }
                None => {
                    self.remotes.insert(
                        name.clone(),
                        RemoteEntry {
                            name: name.clone(),
                            spec: spec.clone(),
                            state: RemoteState::Disconnected,
                            remote_session: None,
                            spaces: Vec::new(),
                        },
                    );
                }
            }
        }
    }

    pub fn remote_input(&mut self, input: crate::core::remote::RemoteIn) {
        use crate::core::remote::{RemoteIn, RemoteState};
        match input {
            RemoteIn::Connected { name, session } => {
                if let Some(entry) = self.remotes.get_mut(&name) {
                    entry.state = RemoteState::Connected;
                    entry.remote_session = Some(session);
                }
            }
            RemoteIn::Spaces {
                name,
                session,
                spaces,
            } => {
                if let Some(entry) = self.remotes.get_mut(&name) {
                    entry.state = RemoteState::Connected;
                    entry.remote_session = Some(session);
                    entry.spaces = spaces;
                }
            }
            RemoteIn::Error { name, error } => {
                if let Some(entry) = self.remotes.get_mut(&name) {
                    entry.state = RemoteState::Error(error);
                    entry.spaces.clear();
                }
            }
            RemoteIn::Disconnected(name) => {
                if let Some(entry) = self.remotes.get_mut(&name) {
                    entry.state = RemoteState::Disconnected;
                    entry.spaces.clear();
                }
            }
        }
    }

    pub fn connect_remote(
        &mut self,
        target: &str,
        session: Option<&str>,
        command: Option<String>,
    ) -> Result<String, String> {
        use crate::core::remote::{
            RemoteEntry, RemoteOut, RemoteSpec, RemoteState, sanitize_remote_name,
        };
        let target = target.trim();
        if target.is_empty() {
            return Err("usage: :connect <host> [session]".to_string());
        }
        let (name, mut spec) = if let Some(entry) = self.remotes.get(target) {
            (entry.name.clone(), entry.spec.clone())
        } else {
            let name = sanitize_remote_name(target);
            (name, RemoteSpec::new(target))
        };
        if let Some(s) = session {
            spec.session = s.to_string();
        }
        if let Some(c) = command {
            spec.command = Some(c);
        }
        spec.validate(&name)?;
        match self.remotes.get_mut(&name) {
            Some(entry) => {
                entry.spec = spec.clone();
                if !matches!(entry.state, RemoteState::Connected) {
                    entry.state = RemoteState::Connecting;
                }
            }
            None => {
                self.remotes.insert(
                    name.clone(),
                    RemoteEntry {
                        name: name.clone(),
                        spec: spec.clone(),
                        state: RemoteState::Connecting,
                        remote_session: None,
                        spaces: Vec::new(),
                    },
                );
            }
        }
        self.remote_outbox.push(RemoteOut::Connect { name, spec });
        let ret = self
            .remote_outbox
            .last()
            .and_then(|o| match o {
                RemoteOut::Connect { name, .. } => Some(name.clone()),
                _ => None,
            })
            .unwrap();
        Ok(ret)
    }

    pub fn disconnect_remote(&mut self, name: &str) -> Result<(), String> {
        use crate::core::remote::{RemoteOut, RemoteState};
        let name = name.trim();
        let Some(entry) = self.remotes.get_mut(name) else {
            return Err(format!("unknown remote: {name}"));
        };
        entry.state = RemoteState::Disconnected;
        entry.spaces.clear();
        self.remote_outbox
            .push(RemoteOut::Disconnect(name.to_string()));
        Ok(())
    }

    pub fn refresh_remotes(&mut self, name: Option<&str>) {
        use crate::core::remote::{RemoteOut, RemoteState};
        match name {
            Some(n) => {
                let Some(entry) = self.remotes.get_mut(n) else {
                    return;
                };
                match entry.state {
                    RemoteState::Connected => {
                        self.remote_outbox.push(RemoteOut::Refresh(n.to_string()));
                    }
                    RemoteState::Connecting => {}
                    RemoteState::Disconnected | RemoteState::Error(_) => {
                        entry.state = RemoteState::Connecting;
                        self.remote_outbox.push(RemoteOut::Connect {
                            name: n.to_string(),
                            spec: entry.spec.clone(),
                        });
                    }
                }
            }
            None => {
                let actions: Vec<RemoteOut> = self
                    .remotes
                    .values_mut()
                    .filter_map(|entry| match entry.state {
                        RemoteState::Connected => Some(RemoteOut::Refresh(entry.name.clone())),
                        RemoteState::Connecting => None,
                        RemoteState::Disconnected | RemoteState::Error(_) => {
                            entry.state = RemoteState::Connecting;
                            Some(RemoteOut::Connect {
                                name: entry.name.clone(),
                                spec: entry.spec.clone(),
                            })
                        }
                    })
                    .collect();
                self.remote_outbox.extend(actions);
            }
        }
    }

    pub fn request_peer_switch(
        &mut self,
        from: WindowId,
        target: crate::core::remote::PeerTarget,
    ) -> Result<(), String> {
        use crate::core::remote::PeerHost;
        let is_remote = self
            .window(from)
            .ok_or_else(|| "window closed".to_string())?
            .peer_label
            .is_some();
        if !is_remote {
            match &target.host {
                PeerHost::Local => {
                    if let Some(sp) = target.space {
                        self.switch_space_target(from, &sp)?;
                    }
                    return Ok(());
                }
                PeerHost::Remote(name) => {
                    if !self.remotes.contains_key(name) {
                        return Err(format!("unknown remote: {name}"));
                    }
                }
            }
        }
        self.peer_switches.push((from, target));
        Ok(())
    }

    pub(crate) fn window_after(&self, mut w: WindowId, since: usize) -> WindowId {
        for &(from, to) in &self.window_switches[since..] {
            if from == w {
                w = to;
            }
        }
        w
    }

    pub(crate) fn space_last_used(&self, sp: &Space) -> Option<u64> {
        sp.windows
            .iter()
            .filter_map(|w| self.windows.get(w)?.detached_at)
            .max()
    }

    fn most_recent_other_space(&self, exclude: SpaceId) -> Option<SpaceId> {
        self.spaces
            .values()
            .filter(|s| s.id != exclude)
            .max_by_key(|s| (self.space_last_used(s), std::cmp::Reverse(s.id)))
            .map(|s| s.id)
    }

    /// Switches an attached client from window `from` to `target`, detaching
    /// `from` and attaching to `target`'s most recently detached window (or a
    /// fresh one). Returns the new window id.
    pub fn switch_space(&mut self, from: WindowId, target: SpaceId) -> Result<WindowId, String> {
        if !self.spaces.contains_key(&target) {
            return Err("no such space".to_string());
        }
        let Some(win) = self.windows.get(&from) else {
            return Err("window closed".to_string());
        };
        if win.space == target {
            return Ok(from);
        }
        let (width, height, env, cli) = (
            win.width,
            win.height,
            win.layers.env.clone(),
            win.layers.cli.clone(),
        );
        self.end_explorer_preview(from);
        let win = self.windows.get_mut(&from).expect("window exists");
        win.keys = KeyState::default();
        win.popup = None;
        win.menu = None;
        win.flash = None;
        win.confirm = None;
        self.detach(from);
        let to = self.attach_space(target, width, height);
        if let Some(w_to) = self.windows.get_mut(&to) {
            w_to.layers.env = env;
            w_to.layers.cli = cli;
        }
        self.recompute_options(to);
        self.ensure_cursor_visible(to);
        self.space_refresh_git(target);
        self.window_switches.push((from, to));
        Ok(to)
    }

    /// Opens (or finds) the space for directory `path` and switches `from` to
    /// it.
    pub fn open_space(
        &mut self,
        from: WindowId,
        path: &Path,
        name: Option<&str>,
    ) -> Result<WindowId, String> {
        let cur_root = self
            .windows
            .get(&from)
            .and_then(|w| self.spaces.get(&w.space))
            .map(|s| s.root.clone())
            .ok_or_else(|| "window closed".to_string())?;
        let expanded = crate::paths::expand_tilde(path);
        let dir = crate::paths::normalize_path(&cur_root, &expanded);
        if !dir.is_dir() {
            return Err(format!("{}: not a directory", dir.display()));
        }
        let root = project_root(&dir);
        let space = match name {
            Some(n) => {
                let n = n.trim();
                if n.is_empty() {
                    return Err("space name cannot be empty".to_string());
                }
                self.spaces
                    .values()
                    .find(|s| s.name == n && s.root == root)
                    .map(|s| s.id)
                    .unwrap_or_else(|| self.create_space(Some(n), root))
            }
            None => self
                .spaces
                .values()
                .find(|s| s.root == root)
                .map(|s| s.id)
                .unwrap_or_else(|| self.create_space(None, root)),
        };
        self.switch_space(from, space)
    }

    /// Deletes `target` space. If `from` is inside `target`, switches `from`
    /// to the most recently used other space first (refusing if `target` is
    /// the only space).
    pub fn delete_space(
        &mut self,
        from: WindowId,
        target: SpaceId,
        force: bool,
    ) -> Result<WindowId, String> {
        if !self.spaces.contains_key(&target) {
            return Err("no such space".to_string());
        }
        if !force && let Some(names) = self.unsaved_names(Closing::Space(target)) {
            return Err(format!("unsaved changes: {names}; add ! to override"));
        }
        let cur_space = self
            .windows
            .get(&from)
            .map(|w| w.space)
            .ok_or_else(|| "window closed".to_string())?;
        if cur_space == target {
            let Some(other) = self.most_recent_other_space(target) else {
                return Err("cannot close the only space".to_string());
            };
            let to = self.switch_space(from, other)?;
            self.close_space(target);
            Ok(to)
        } else {
            self.close_space(target);
            Ok(from)
        }
    }

    /// Resolves `:space <name-or-path>` and switches `w` there.
    pub(crate) fn switch_space_target(
        &mut self,
        w: WindowId,
        arg: &str,
    ) -> Result<WindowId, String> {
        let arg = arg.trim();
        if arg.is_empty() {
            return Err("usage: :space <name-or-path>".to_string());
        }
        if let Some(id) = self.spaces.values().find(|s| s.name == arg).map(|s| s.id) {
            return self.switch_space(w, id);
        }
        if let Ok(n) = arg.parse::<u64>()
            && self.spaces.contains_key(&SpaceId(n))
        {
            return self.switch_space(w, SpaceId(n));
        }
        let is_remote = self.window(w).is_some_and(|win| win.peer_label.is_some());
        if let Some((prefix, space)) = crate::core::remote::parse_peer_target(arg) {
            if prefix == "local" && is_remote {
                self.request_peer_switch(
                    w,
                    crate::core::remote::PeerTarget {
                        host: crate::core::remote::PeerHost::Local,
                        space,
                    },
                )?;
                return Ok(w);
            }
            let known_peer = (!is_remote && self.remotes.contains_key(&prefix))
                || self
                    .visible_peer_spaces(w)
                    .iter()
                    .any(|p| p.host.label() == prefix);
            if known_peer {
                self.request_peer_switch(
                    w,
                    crate::core::remote::PeerTarget {
                        host: crate::core::remote::PeerHost::Remote(prefix),
                        space,
                    },
                )?;
                return Ok(w);
            }
        }
        if arg == "local" && is_remote {
            self.request_peer_switch(
                w,
                crate::core::remote::PeerTarget {
                    host: crate::core::remote::PeerHost::Local,
                    space: None,
                },
            )?;
            return Ok(w);
        }
        let bare_peer = (!is_remote && self.remotes.contains_key(arg))
            || self
                .visible_peer_spaces(w)
                .iter()
                .any(|p| p.host.label() == arg);
        if bare_peer {
            self.request_peer_switch(
                w,
                crate::core::remote::PeerTarget {
                    host: crate::core::remote::PeerHost::Remote(arg.to_string()),
                    space: None,
                },
            )?;
            return Ok(w);
        }
        let cur_root = self
            .windows
            .get(&w)
            .and_then(|win| self.spaces.get(&win.space))
            .map(|s| s.root.clone())
            .ok_or_else(|| "window closed".to_string())?;
        let expanded = crate::paths::expand_tilde(Path::new(arg));
        let dir = crate::paths::normalize_path(&cur_root, &expanded);
        if dir.is_dir() {
            return self.open_space(w, Path::new(arg), None);
        }
        if let Some(id) = self.spaces.values().find(|s| s.root == dir).map(|s| s.id) {
            return self.switch_space(w, id);
        }
        Err(format!("no space or directory: {arg}"))
    }

    pub fn resize(&mut self, w: WindowId, width: u16, height: u16) {
        if let Some(win) = self.windows.get_mut(&w) {
            win.width = width;
            win.height = height;
        }
        self.ensure_cursor_visible(w);
    }

    /// Handles a `neo` CLI invocation from inside a neo terminal buffer,
    /// reusing the existing session/space instead of launching a nested
    /// client.
    pub fn open_from_terminal(
        &mut self,
        term_buf: Option<BufferId>,
        cwd: &Path,
        space: &SpaceRequest,
        files: &[PathBuf],
    ) -> Result<(), String> {
        let mut w = match term_buf {
            Some(buf) => self.window_for_buffer(buf),
            None => self
                .windows
                .values()
                .find(|win| win.is_attached())
                .or_else(|| self.windows.values().next())
                .map(|win| win.id),
        }
        .ok_or_else(|| "no active window in neo session".to_string())?;

        match space {
            SpaceRequest::Auto => {}
            SpaceRequest::Named(name) => {
                let target = self
                    .spaces
                    .values()
                    .find(|s| s.name == *name)
                    .map(|s| s.id)
                    .unwrap_or_else(|| self.create_space(Some(name), project_root(cwd)));
                w = self.switch_space(w, target)?;
            }
            SpaceRequest::New => {
                let target = self.create_space(None, project_root(cwd));
                w = self.switch_space(w, target)?;
            }
        }

        // If the terminal is focused inside a panel (e.g. the floating/docked
        // toggle terminal), close that panel so files open in the tiled pane
        // behind it while the shell keeps running.
        let mut closed_panel = false;
        if let Some(buf) = term_buf {
            let panel = self.window(w).and_then(|win| {
                win.layout.panels().iter().find_map(|p| {
                    let panes = p.panes();
                    let has_focus = panes.contains(&win.focus);
                    let has_buf = panes
                        .iter()
                        .any(|pid| self.pane(*pid).is_some_and(|pane| pane.buffer == buf));
                    (has_focus && has_buf).then_some(p.id)
                })
            });
            if let Some(panel_id) = panel {
                self.close_panel(w, panel_id);
                closed_panel = true;
            }
        }

        if (closed_panel || !files.is_empty())
            && let Some(win) = self.window_mut(w)
            && win.mode == Mode::Insert
        {
            win.mode = Mode::Normal;
            win.term_escape_pending = false;
        }

        let mut errors = Vec::new();
        for f in files {
            let path = crate::paths::normalize_path(cwd, f);
            if let Err(e) = self.apply(
                w,
                crate::core::action::Action::OpenFile { path, force: false },
            ) {
                let msg = format!("open {}: {e}", f.display());
                self.push_error(w, msg.clone());
                errors.push(msg);
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// Shows the file at `path` in the focused pane; a directory shows its
    /// explorer.
    pub fn open_file(&mut self, w: WindowId, path: &Path) -> Result<BufferId, OpenError> {
        assert!(self.windows.contains_key(&w), "open_file: unknown window");
        let is_new = !path.is_dir() && self.buffer_for_file(path).is_none();
        let buf = if path.is_dir() {
            self.open_explorer(path)?
        } else {
            match self.load_buffer(path, None) {
                Err(OpenError::Io(e)) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                    let op = crate::core::sudo::SudoOp::Open(path.to_path_buf());
                    return match self.sudo_start(w, op) {
                        Ok(true) => Ok(self.focused_buffer(w)),
                        Ok(false) => Err(OpenError::SudoPending),
                        Err(e) => Err(OpenError::Sudo(e)),
                    };
                }
                r => r?,
            }
        };
        self.show_buffer(w, buf);
        if is_new {
            self.emit_event("BufOpen", Some(w), Some(buf), None);
        }
        Ok(buf)
    }

    /// The buffer of `path` (normalized), opened without a pane if it
    /// isn't loaded, and recorded in `space` when given.
    pub(crate) fn load_buffer(
        &mut self,
        path: &Path,
        space: Option<SpaceId>,
    ) -> Result<BufferId, OpenError> {
        self.load_buffer_with(path, space, None)
    }

    /// `load_buffer`, with the file's `text` already read (via sudo).
    pub(crate) fn load_buffer_with(
        &mut self,
        path: &Path,
        space: Option<SpaceId>,
        text: Option<String>,
    ) -> Result<BufferId, OpenError> {
        let buf = match self.buffer_for_file(path) {
            Some(b) => b,
            None => {
                let id = BufferId(self.next_id);
                let mut buffer = match text {
                    Some(t) => Buffer::open_text(id, path, Some(t)),
                    None => Buffer::open(id, path)?,
                };
                if let Some(dir) = &self.state_dir {
                    let first_line = buffer.line(0);
                    let lang = self
                        .config
                        .filetype
                        .detect(path, Some(&first_line))
                        .or_else(|| {
                            crate::syntax::filetype::Filetypes::merged(
                                &self.config.filetype,
                                &self.lua_layer.filetype,
                            )
                            .detect(path, Some(&first_line))
                        });
                    let mut opts =
                        Options::resolve(&[&self.config.options, &self.lua_layer.options]);
                    if let Some(l) = lang.as_deref() {
                        if let Some(fl) = self.config.filetype_options.get(l) {
                            opts.apply(fl);
                        }
                        if let Some(fl) = self.lua_layer.filetype_options.get(l) {
                            opts.apply(fl);
                        }
                    }
                    if opts.undofile
                        && let Some((mut hist, saved)) =
                            crate::core::persist::load_undo_file(dir, path, &buffer.text)
                    {
                        let mut saved = saved;
                        hist.trim_to(opts.undolevels, &mut saved);
                        buffer.set_history(hist, saved);
                    }
                }
                self.next_id += 1;
                self.buffers.insert(id, buffer);
                id
            }
        };
        if let Some(sp) = space.and_then(|s| self.spaces.get_mut(&s))
            && !sp.buffers.contains(&buf)
        {
            sp.buffers.push(buf);
        }
        Ok(buf)
    }

    /// Shows `buf` in the window's focused pane with the cursor at the
    /// start (or restored last position for file buffers), and adds it to
    /// the window's space. A scratch buffer it replaces is dropped if no
    /// other pane shows it.
    pub(crate) fn show_buffer(&mut self, w: WindowId, buf: BufferId) {
        let Some(win) = self.windows.get(&w) else {
            return;
        };
        let (space, focus) = (win.space, win.focus);
        let old = self.panes.get(&focus).map(|p| p.buffer);
        if old.is_some_and(|o| o != buf) {
            self.record_pane_position(focus);
        }
        let len = self.buffers.get(&buf).map_or(0, |b| b.text.len_chars());
        let pane = self.panes.get_mut(&focus).expect("focused pane exists");
        let old = pane.buffer;
        if old != buf {
            pane.previous = Some(old);
        }
        pane.buffer = buf;
        pane.scroll = 0;
        pane.hscroll = 0;
        pane.selection = Selection::single(Range::point(0, len));
        let sp = self.spaces.get_mut(&space).expect("space exists");
        if !sp.buffers.contains(&buf) {
            sp.buffers.push(buf);
        }
        if let Some(b) = self.buffers.get_mut(&buf) {
            b.transient = false;
        }
        if let Some(path) = self.buffers.get(&buf).and_then(|b| b.path.clone()) {
            crate::core::persist::push_recent(&mut self.recent_files, path);
        }
        if old != buf {
            self.restore_last_position(w, buf);
            self.drop_if_orphan(old);
        }
    }

    pub fn close_window(&mut self, w: WindowId) {
        let Some(win) = self.windows.remove(&w) else {
            return;
        };
        let mut shown = Vec::new();
        for p in win.layout.panes() {
            if let Some(pane) = self.panes.remove(&p) {
                self.record_position(pane.buffer, &pane.selection);
                shown.push(pane.buffer);
            }
        }
        // The window's own explorers go with it (a modified one stays,
        // shared, like any modified explorer).
        for b in self.buffers.values_mut() {
            if let Some(ex) = b.explorer.as_mut().filter(|e| e.owner == Some(w)) {
                ex.owner = None;
                shown.push(b.id);
            }
        }
        for b in shown {
            self.drop_if_orphan(b);
        }
        let empty = match self.spaces.get_mut(&win.space) {
            Some(sp) => {
                sp.windows.retain(|x| *x != w);
                sp.windows.is_empty()
            }
            None => false,
        };
        if empty {
            self.close_space(win.space);
        }
    }

    /// Removes a pathless or transient buffer that no pane shows anymore
    /// (a multibuffer stays while a jumplist can go back to it).
    pub(crate) fn drop_if_orphan(&mut self, b: BufferId) {
        let Some(x) = self.buffers.get(&b).filter(|x| x.droppable()) else {
            return;
        };
        let multi = x.multi.is_some();
        if !self
            .panes
            .values()
            .any(|p| p.buffer == b || (multi && p.jumps.contains(b)))
        {
            self.remove_buffer(b);
        }
    }

    /// The one way a buffer leaves the session.
    pub(crate) fn remove_buffer(&mut self, b: BufferId) {
        if self
            .buffers
            .get(&b)
            .is_some_and(|buf| !buf.modified() && !buf.has_pending())
        {
            self.save_buffer_undo(None, b);
        }
        let Some(removed) = self.buffers.remove(&b) else {
            return;
        };
        self.tab_order.retain(|x| *x != b);
        self.pinned.remove(&b);
        if removed.term.is_some() {
            self.term_outbox.push(crate::term::TermOut::Stop(b));
        }
        self.cancel_finder(b);
        if let Some(lua) = &self.lua {
            crate::lua::drop_items(lua, b);
        }
        for s in self.spaces.values_mut() {
            s.buffers.retain(|x| *x != b);
        }
        self.multi_source_reset(b);
    }

    /// A `nofile` buffer in no space (`neo.buf.create`).
    pub(crate) fn create_scratch(&mut self, name: Option<String>, readonly: bool) -> BufferId {
        let id = BufferId(self.alloc());
        let mut b = Buffer::scratch(id);
        b.name = name;
        b.nofile = true;
        b.readonly = readonly;
        self.buffers.insert(id, b);
        id
    }

    /// A regular unnamed scratch buffer added to `space`.
    pub(crate) fn create_empty_scratch(&mut self, space: SpaceId) -> BufferId {
        let id = BufferId(self.alloc());
        self.buffers.insert(id, Buffer::scratch(id));
        if let Some(sp) = self.spaces.get_mut(&space) {
            sp.buffers.push(id);
        }
        id
    }

    /// Replaces `pid`'s `buf` with `pane.previous`, the most recent other
    /// non-item buffer in `space`, or a fresh `[scratch]` buffer.
    pub(crate) fn replace_pane_with_fallback(
        &mut self,
        pid: PaneId,
        space: SpaceId,
        buf: BufferId,
    ) {
        let valid_other = |s: &Session, id: BufferId| {
            id != buf && s.buffer(id).is_some_and(|b| b.items.is_none())
        };
        let prev = self
            .pane(pid)
            .and_then(|p| p.previous)
            .filter(|&id| valid_other(self, id));
        let fallback = prev
            .or_else(|| {
                self.space(space).and_then(|sp| {
                    sp.buffers
                        .iter()
                        .rev()
                        .copied()
                        .find(|&id| valid_other(self, id))
                })
            })
            .unwrap_or_else(|| self.create_empty_scratch(space));
        let fallback_len = self.buffer(fallback).map_or(0, |b| b.text.len_chars());
        if let Some(pane) = self.pane_mut(pid) {
            pane.buffer = fallback;
            pane.previous = None;
            pane.scroll = 0;
            pane.hscroll = 0;
            pane.sticky = None;
            pane.selection = Selection::single(Range::point(0, fallback_len));
        }
        if let Some(sp) = self.space_mut(space)
            && !sp.buffers.contains(&fallback)
        {
            sp.buffers.push(fallback);
        }
        if let Some(b) = self.buffer_mut(fallback) {
            b.transient = false;
        }
    }

    /// Deletes any buffer (file, scratch, keep, explorer, multibuffer, or
    /// running terminal), closing panels that show it and swapping tiled
    /// panes to a fallback buffer while keeping splits and windows open.
    pub(crate) fn delete_buffer(&mut self, buf: BufferId, force: bool) -> Result<(), String> {
        let Some(b) = self.buffers.get(&buf) else {
            return Err("no such buffer".to_string());
        };
        if !force && b.modified() {
            return Err(format!(
                "unsaved changes: {}; add ! to override",
                b.display_name()
            ));
        }
        let is_explorer = b.explorer.is_some();

        // 1. End explorer previews referencing this explorer, previewed buffer,
        //    or float preview pane.
        let win_ids: Vec<WindowId> = self.windows.keys().copied().collect();
        for w in win_ids {
            let end_preview = self.window(w).is_some_and(|win| {
                let shows_buf = win
                    .layout
                    .panes()
                    .into_iter()
                    .any(|p| self.pane(p).is_some_and(|pane| pane.buffer == buf));
                (is_explorer && shows_buf)
                    || match win.explorer_preview.as_ref() {
                        Some(ExplorerPreview::Float { pane, .. }) => {
                            self.pane(*pane).is_some_and(|p| p.buffer == buf)
                        }
                        Some(ExplorerPreview::Main { buffer, pane, .. }) => {
                            *buffer == buf || self.pane(*pane).is_some_and(|p| p.buffer == buf)
                        }
                        None => false,
                    }
            });
            if end_preview {
                self.end_explorer_preview(w);
            }
        }

        // 2. Clear picker preview panes showing `buf` without closing their picker panel.
        let preview_panes: Vec<(BufferId, PaneId)> = self
            .buffers
            .values()
            .filter_map(|b| b.items.as_ref()?.preview.map(|p| (b.id, p)))
            .filter(|(_, p)| self.pane(*p).is_some_and(|pane| pane.buffer == buf))
            .collect();
        for (list_buf, preview_pane) in preview_panes {
            let placeholder = self.create_scratch(None, true);
            if let Some(p) = self.pane_mut(preview_pane) {
                p.buffer = placeholder;
                p.previous = None;
                p.selection = Selection::single(Range::point(0, 0));
                p.scroll = 0;
                p.hscroll = 0;
                p.sticky = None;
                p.title = None;
            }
            if let Some(layer) = self.buffer_mut(list_buf).and_then(|b| b.items.as_mut()) {
                layer.previewed = None;
            }
        }

        // 3. Close panels displaying `buf` and swap tiled panes showing `buf` to
        //    a fallback buffer while keeping splits and windows intact.
        let win_ids: Vec<WindowId> = self.windows.keys().copied().collect();
        for w in win_ids {
            let Some((space, cur_focus, panel_ids, tiled_panes)) = self.window(w).map(|win| {
                let panel_ids: Vec<(PanelId, bool)> = win
                    .layout
                    .panels()
                    .iter()
                    .filter(|panel| {
                        panel
                            .panes()
                            .into_iter()
                            .any(|pid| self.pane(pid).is_some_and(|p| p.buffer == buf))
                    })
                    .map(|panel| (panel.id, panel.panes().contains(&win.focus)))
                    .collect();
                let tiled_panes: Vec<PaneId> = win
                    .layout
                    .tiled_panes()
                    .into_iter()
                    .filter(|pid| self.pane(*pid).is_some_and(|p| p.buffer == buf))
                    .collect();
                (win.space, win.focus, panel_ids, tiled_panes)
            }) else {
                continue;
            };
            let mut focus_affected = self.pane(cur_focus).is_some_and(|p| p.buffer == buf);
            for (panel_id, had_focus) in panel_ids {
                if had_focus {
                    focus_affected = true;
                }
                self.close_panel(w, panel_id);
            }
            for pid in tiled_panes {
                if pid == cur_focus {
                    focus_affected = true;
                }
                self.replace_pane_with_fallback(pid, space, buf);
            }
            if focus_affected && let Some(win) = self.window_mut(w) {
                win.mode = Mode::Normal;
                win.term_escape_pending = false;
            }
        }

        for pane in self.panes.values_mut() {
            if pane.previous == Some(buf) {
                pane.previous = None;
            }
        }

        // 4. Remove the buffer unconditionally (stops PTY, cancels finders,
        //    drops Lua items, cleans space lists, resets multibuffers).
        self.remove_buffer(buf);
        Ok(())
    }

    /// Resolves a buffer target string (numeric id, normalized path, display
    /// name, or unique path suffix) in `w`.
    pub(crate) fn resolve_buffer_target(&self, w: WindowId, arg: &str) -> Result<BufferId, String> {
        let arg = arg.trim();
        if let Ok(n) = arg.parse::<u64>()
            && self.buffers.contains_key(&BufferId(n))
        {
            return Ok(BufferId(n));
        }
        let win = self.window(w).ok_or_else(|| "window closed".to_string())?;
        let root = self
            .space(win.space)
            .map(|s| s.root.clone())
            .unwrap_or_else(|| PathBuf::from("."));
        let mut candidates: Vec<BufferId> = self
            .space(win.space)
            .map(|sp| sp.buffers.clone())
            .unwrap_or_default();
        for pid in win.layout.panes() {
            if let Some(p) = self.pane(pid)
                && !candidates.contains(&p.buffer)
            {
                candidates.push(p.buffer);
            }
        }
        candidates.retain(|id| self.buffers.contains_key(id));

        let normalized = crate::paths::normalize_path(&root, Path::new(arg));
        if let Some(&id) = candidates.iter().find(|&&id| {
            self.buffer(id)
                .and_then(|b| b.path.as_deref())
                .is_some_and(|p| p == normalized || same_file(p, &normalized))
        }) {
            return Ok(id);
        }

        let name_matches: Vec<BufferId> = candidates
            .iter()
            .copied()
            .filter(|&id| self.buffer(id).is_some_and(|b| b.display_name() == arg))
            .collect();
        if name_matches.len() == 1 {
            return Ok(name_matches[0]);
        }
        if name_matches.len() > 1 {
            return Err(format!("ambiguous buffer: {arg}"));
        }

        let suffix_matches: Vec<BufferId> = candidates
            .iter()
            .copied()
            .filter(|&id| {
                self.buffer(id)
                    .and_then(|b| b.path.as_deref())
                    .is_some_and(|p| p.ends_with(arg))
            })
            .collect();
        if suffix_matches.len() == 1 {
            return Ok(suffix_matches[0]);
        }
        if suffix_matches.len() > 1 {
            return Err(format!("ambiguous buffer: {arg}"));
        }

        Err(format!("no matching buffer: {arg}"))
    }

    /// Whether an exited terminal not shown in any pane should drop automatically.
    pub(crate) fn auto_close_hidden_terminal(&self, buf: BufferId) -> bool {
        let space_wins: Vec<&Window> = self
            .spaces
            .values()
            .filter(|sp| sp.buffers.contains(&buf))
            .flat_map(|sp| sp.windows.iter().filter_map(|wid| self.windows.get(wid)))
            .collect();
        if !space_wins.is_empty() {
            return space_wins.iter().all(|w| w.options.auto_close_terminal);
        }
        if !self.windows.is_empty() {
            return self.windows.values().all(|w| w.options.auto_close_terminal);
        }
        Options::resolve(&[&self.config.options, &self.lua_layer.options]).auto_close_terminal
    }

    /// The Lua state was replaced: Lua functions bound to keys or panels
    /// belonged to the old one, so every panel closes and buffer keymaps
    /// empty.
    pub(crate) fn lua_state_replaced(&mut self) {
        self.timers.clear();
        self.write_in_progress = None;
        self.lsp.parked.retain(|_, p| p.client != crate::lsp::LOCAL);
        let ws: Vec<WindowId> = self.windows.keys().copied().collect();
        for w in ws {
            if let Some(win) = self.windows.get_mut(&w) {
                win.flash = None;
            }
            let ids: Vec<PanelId> = self.windows[&w]
                .layout
                .panels()
                .iter()
                .map(|p| p.id)
                .collect();
            for id in ids {
                self.close_panel(w, id);
            }
        }
        for b in self.buffers.values_mut() {
            b.keymaps = Keymaps::default();
            b.keep = false;
        }
        let ids: Vec<BufferId> = self.buffers.keys().copied().collect();
        for b in ids {
            self.drop_if_orphan(b);
        }
        for entry in std::mem::take(&mut self.jobs).into_values() {
            entry
                .cancel
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Queues an external child process job (called from Lua `neo.job`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_job(
        &mut self,
        w: WindowId,
        on_exit: Option<u32>,
        on_stdout: Option<u32>,
        on_stderr: Option<u32>,
        cmd: Vec<String>,
        cwd: Option<PathBuf>,
        stdin: Option<Vec<u8>>,
        stdin_open: bool,
        env: Vec<(String, String)>,
        timeout: Option<std::time::Duration>,
    ) -> u64 {
        let id = self.alloc();
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.jobs.insert(
            id,
            JobEntry {
                w,
                on_exit,
                on_stdout,
                on_stderr,
                cancel: cancel.clone(),
            },
        );
        self.job_spawns.push(JobRequest {
            id,
            cmd,
            cwd,
            stdin,
            stdin_open,
            stream_stdout: on_stdout.is_some(),
            stream_stderr: on_stderr.is_some(),
            env,
            timeout,
            cancel,
        });
        id
    }

    pub fn take_job_spawns(&mut self) -> Vec<JobRequest> {
        std::mem::take(&mut self.job_spawns)
    }

    pub fn take_job_outbox(&mut self) -> Vec<JobOut> {
        std::mem::take(&mut self.job_outbox)
    }

    pub fn job_write(&mut self, id: u64, bytes: Vec<u8>) -> bool {
        if !self.jobs.contains_key(&id) {
            return false;
        }
        self.job_outbox.push(JobOut::Write { id, bytes });
        true
    }

    pub fn job_close_stdin(&mut self, id: u64) -> bool {
        if !self.jobs.contains_key(&id) {
            return false;
        }
        self.job_outbox.push(JobOut::CloseStdin(id));
        true
    }

    pub fn cancel_job(&mut self, id: u64) -> bool {
        let Some(entry) = self.jobs.remove(&id) else {
            return false;
        };
        entry
            .cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.job_outbox.push(JobOut::CloseStdin(id));
        for cb in [entry.on_exit, entry.on_stdout, entry.on_stderr]
            .into_iter()
            .flatten()
        {
            self.drop_pending(cb);
        }
        true
    }

    pub fn job_output(&mut self, id: u64, stream: JobStream, bytes: Vec<u8>) {
        if bytes.is_empty() {
            return;
        }
        let Some(entry) = self.jobs.get(&id) else {
            return;
        };
        let Some(cb_id) = (match stream {
            JobStream::Stdout => entry.on_stdout,
            JobStream::Stderr => entry.on_stderr,
        }) else {
            return;
        };
        let Some(w) = self
            .windows
            .contains_key(&entry.w)
            .then_some(entry.w)
            .or_else(|| self.windows.keys().next().copied())
        else {
            return;
        };
        crate::lua::deliver_job_output(self, w, cb_id, bytes);
    }

    pub fn job_done(&mut self, id: u64, result: JobResult) {
        let Some(entry) = self.jobs.remove(&id) else {
            return;
        };
        for cb in [entry.on_stdout, entry.on_stderr].into_iter().flatten() {
            self.drop_pending(cb);
        }
        let Some(cb_id) = entry.on_exit else {
            return;
        };
        let Some(w) = self
            .windows
            .contains_key(&entry.w)
            .then_some(entry.w)
            .or_else(|| self.windows.keys().next().copied())
        else {
            self.drop_pending(cb_id);
            return;
        };
        crate::lua::finish_job(self, w, cb_id, result);
    }

    pub(crate) fn lua_park_write(&mut self, buf: BufferId) -> bool {
        let Some(pw) = self.write_in_progress.as_mut().filter(|p| p.buf == buf) else {
            return false;
        };
        if self.lsp.parked.contains_key(&buf) {
            return false;
        }
        pw.parked = true;
        let w = pw.w;
        self.lsp.parked.insert(
            buf,
            crate::lsp::ParkedWrite {
                w,
                path: pw.path.clone(),
                close: pw.close,
                client: crate::lsp::LOCAL,
            },
        );
        self.set_message(w, "formatting…", false);
        true
    }

    pub(crate) fn lua_finish_write(&mut self, buf: BufferId) -> bool {
        let Some(p) = self.lsp.parked.get(&buf) else {
            return false;
        };
        if p.client != crate::lsp::LOCAL {
            return false;
        }
        let p = self.lsp.parked.remove(&buf).expect("checked");
        let w = self.window(p.w).map(|_| p.w);
        if let Err(e) = self.write_buffer_inner(w, buf, p.path, None, false, false) {
            if let Some(w) = w {
                self.push_error(w, e.to_string());
            }
            return true;
        }
        if let (Some(w), Some(force)) = (w, p.close)
            && self.focused_buffer(w) == buf
            && let Err(e) = self.apply(w, crate::core::action::Action::ClosePane { force })
        {
            self.push_error(w, e.to_string());
        }
        true
    }

    pub(crate) fn has_file_buffers(&self) -> bool {
        self.buffers
            .values()
            .any(|b| b.path.is_some() && !b.nofile && b.explorer.is_none() && b.term.is_none())
    }

    /// Checks file-backed buffers against on-disk mtime/size when `autoreload` is
    /// enabled: clean buffers reload silently (undoable), modified ones warn once.
    pub fn check_disk_changes(&mut self) {
        let ids: Vec<BufferId> = self
            .buffers
            .values()
            .filter(|b| b.path.is_some() && !b.nofile && b.explorer.is_none() && b.term.is_none())
            .map(|b| b.id)
            .collect();
        for buf_id in ids {
            let win = self.window_for_buffer(buf_id);
            let autoreload = match win {
                Some(w) => self.buffer_options(w, buf_id).autoreload,
                None => {
                    Options::resolve(&[&self.config.options, &self.lua_layer.options]).autoreload
                }
            };
            if !autoreload {
                continue;
            }
            let Some(b) = self.buffers.get(&buf_id) else {
                continue;
            };
            let Some(path) = b.path.as_deref() else {
                continue;
            };
            let cur_meta = crate::core::buffer::file_meta(path);
            let Some(cur) = cur_meta else {
                continue;
            };
            if b.disk_meta == Some(cur) {
                continue;
            }
            let name = b.display_name();
            let clean = !b.modified() && !b.has_pending();
            if clean {
                let change = match b.reload_change() {
                    Ok(c) => c,
                    Err(_) => continue,
                };
                match change {
                    crate::core::buffer::ReloadChange::Missing => continue,
                    crate::core::buffer::ReloadChange::Unchanged => {
                        if let Some(b) = self.buffers.get_mut(&buf_id) {
                            b.disk_meta = Some(cur);
                            b.disk_warned_meta = None;
                        }
                        continue;
                    }
                    crate::core::buffer::ReloadChange::Changed(cs) => {
                        self.edit_buffer(buf_id, cs);
                        if let Some(b) = self.buffers.get_mut(&buf_id) {
                            b.mark_saved();
                            b.disk_meta = Some(cur);
                        }
                        self.notify_buffer_windows(
                            buf_id,
                            format!("reloaded \"{name}\" (changed on disk)"),
                            false,
                        );
                    }
                }
            } else if b.disk_warned_meta != Some(cur) {
                if let Some(b) = self.buffers.get_mut(&buf_id) {
                    b.disk_warned_meta = Some(cur);
                }
                self.notify_buffer_windows(
                    buf_id,
                    format!(
                        "warning: \"{name}\" changed on disk (:reload! to discard local edits)"
                    ),
                    true,
                );
            }
        }
    }

    /// Checks each space's `.git` state (`index`, `HEAD`, active ref,
    /// `packed-refs`) against the last seen stamp; when it changes outside
    /// neo, refreshes the space's and its explorers' git status and emits
    /// `GitChanged`.
    pub fn check_git_changes(&mut self) {
        let mut changed = Vec::new();
        for sp in self.spaces.values_mut() {
            let cur = git_stamp(&sp.root);
            if cur != sp.git_stamp {
                sp.git_stamp = cur;
                changed.push(sp.id);
            }
        }
        for sp_id in changed {
            self.space_refresh_git(sp_id);
            let ex_bufs: Vec<BufferId> = self
                .spaces
                .get(&sp_id)
                .map(|sp| {
                    sp.buffers
                        .iter()
                        .copied()
                        .filter(|b| self.buffer(*b).is_some_and(|b| b.explorer.is_some()))
                        .collect()
                })
                .unwrap_or_default();
            for b in ex_bufs {
                self.explorer_refresh_git(b);
            }
            let win = self
                .windows
                .values()
                .find(|w| w.space == sp_id && w.is_attached())
                .or_else(|| self.windows.values().find(|w| w.space == sp_id))
                .map(|w| w.id);
            if let Some(w) = win {
                self.emit_event("GitChanged", Some(w), None, None);
            }
        }
    }

    fn notify_buffer_windows(&mut self, buf: BufferId, text: String, error: bool) {
        let mut wins: Vec<WindowId> = self
            .windows
            .values()
            .filter(|win| {
                win.is_attached()
                    && win
                        .layout
                        .panes()
                        .into_iter()
                        .any(|pid| self.pane(pid).is_some_and(|p| p.buffer == buf))
            })
            .map(|win| win.id)
            .collect();
        if wins.is_empty()
            && let Some(w) = self.window_for_buffer(buf)
        {
            wins.push(w);
        }
        for w in wins {
            self.set_message(w, text.clone(), error);
        }
    }

    /// The buffer of the file at `path`: the same normalized path, or else
    /// the same file reached through symlinks.
    pub(crate) fn buffer_for_file(&self, path: &Path) -> Option<BufferId> {
        let exact = self
            .buffers
            .values()
            .find(|b| b.path.as_deref() == Some(path));
        exact
            .or_else(|| {
                self.buffers
                    .values()
                    .find(|b| b.path.as_deref().is_some_and(|p| same_file(p, path)))
            })
            .map(|b| b.id)
    }

    /// Whether any pane shows `buf`.
    pub(crate) fn buffer_shown(&self, buf: BufferId) -> bool {
        self.panes.values().any(|p| p.buffer == buf)
    }

    pub(crate) fn windows_iter(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }

    pub(crate) fn buffers_iter(&self) -> impl Iterator<Item = &Buffer> {
        self.buffers.values()
    }

    /// Modified buffers that closing `closing` would drop from the session.
    pub(crate) fn unsaved_lost_by(&self, closing: Closing) -> Vec<BufferId> {
        let modified = |id: &BufferId| self.buffers.get(id).is_some_and(|b| b.modified());
        // Lost when no pane shows it (a modified explorer survives).
        let pathless = |id: &BufferId| self.buffers.get(id).is_some_and(|b| b.droppable());
        match closing {
            Closing::Session => self
                .buffers
                .values()
                .filter(|b| b.modified())
                .map(|b| b.id)
                .collect(),
            Closing::Space(s) => {
                let Some(space) = self.spaces.get(&s) else {
                    return Vec::new();
                };
                space
                    .buffers
                    .iter()
                    .filter(|b| {
                        modified(b)
                            && !self
                                .spaces
                                .values()
                                .any(|o| o.id != s && o.buffers.contains(b))
                    })
                    .copied()
                    .collect()
            }
            Closing::Window(w) => {
                let Some(win) = self.windows.get(&w) else {
                    return Vec::new();
                };
                let last = self
                    .spaces
                    .get(&win.space)
                    .is_none_or(|sp| sp.windows.iter().all(|x| *x == w));
                if last {
                    return self.unsaved_lost_by(Closing::Space(win.space));
                }
                let mine = win.layout.panes();
                let mut out: Vec<BufferId> = Vec::new();
                for p in &mine {
                    let Some(pane) = self.panes.get(p) else {
                        continue;
                    };
                    let b = pane.buffer;
                    let elsewhere = self
                        .panes
                        .values()
                        .any(|o| o.buffer == b && !mine.contains(&o.id));
                    if modified(&b) && pathless(&b) && !elsewhere && !out.contains(&b) {
                        out.push(b);
                    }
                }
                out
            }
            Closing::Replace(p) => {
                let Some(pane) = self.panes.get(&p) else {
                    return Vec::new();
                };
                let b = pane.buffer;
                let shared = self.panes.values().any(|o| o.id != p && o.buffer == b);
                if modified(&b) && pathless(&b) && !shared {
                    vec![b]
                } else {
                    Vec::new()
                }
            }
            Closing::Pane(w, p) => {
                let Some(win) = self.windows.get(&w) else {
                    return Vec::new();
                };
                if win.layout.panel_of(p).is_none() && win.layout.tiled_panes().len() <= 1 {
                    return self.unsaved_lost_by(Closing::Window(w));
                }
                let Some(pane) = self.panes.get(&p) else {
                    return Vec::new();
                };
                let b = pane.buffer;
                let shared = self.panes.values().any(|o| o.id != p && o.buffer == b);
                if modified(&b) && pathless(&b) && !shared {
                    vec![b]
                } else {
                    Vec::new()
                }
            }
        }
    }

    pub fn close_space(&mut self, s: SpaceId) {
        let Some(space) = self.spaces.remove(&s) else {
            return;
        };
        for w in space.windows {
            if let Some(win) = self.windows.remove(&w) {
                for p in win.layout.panes() {
                    self.panes.remove(&p);
                }
            }
        }
        let keep: BTreeSet<BufferId> = self
            .spaces
            .values()
            .flat_map(|s| s.buffers.iter().copied())
            .chain(self.panes.values().map(|p| p.buffer))
            .collect();
        let gone: Vec<BufferId> = self
            .buffers
            .keys()
            .filter(|id| !keep.contains(id))
            .copied()
            .collect();
        for b in gone {
            self.remove_buffer(b);
        }
        if self.spaces.is_empty() {
            self.finished = true;
        }
    }

    /// Comma-joined display names of the modified buffers `closing` would
    /// lose, or `None` when nothing would be lost.
    pub(crate) fn unsaved_names(&self, closing: Closing) -> Option<String> {
        let lost = self.unsaved_lost_by(closing);
        if lost.is_empty() {
            return None;
        }
        let names: Vec<String> = lost
            .iter()
            .filter_map(|b| self.buffer(*b))
            .map(|b| b.display_name())
            .collect();
        Some(names.join(", "))
    }

    /// Stops the session for `neo --kill-server`; refuses (unless `force`)
    /// when a modified buffer would be lost.
    pub fn try_shutdown(&mut self, force: bool) -> Result<(), String> {
        if !force && let Some(names) = self.unsaved_names(Closing::Session) {
            return Err(format!("unsaved changes: {names}; use --force to override"));
        }
        let clean: Vec<BufferId> = self
            .buffers
            .values()
            .filter(|b| !b.modified() && !b.has_pending())
            .map(|b| b.id)
            .collect();
        for b in clean {
            self.save_buffer_undo(None, b);
        }
        self.quit();
        Ok(())
    }

    /// Stops the server for a restart: no unsaved-changes check, since the
    /// snapshot keeps unsaved text, and clean buffers keep their undo files.
    pub fn restart(&mut self) {
        let _ = self.try_shutdown(true);
        self.restarting = true;
    }

    pub fn is_restarting(&self) -> bool {
        self.restarting
    }

    pub fn quit(&mut self) {
        self.finished = true;
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn space(&self, id: SpaceId) -> Option<&Space> {
        self.spaces.get(&id)
    }

    pub fn window(&self, id: WindowId) -> Option<&Window> {
        self.windows.get(&id)
    }

    pub fn pane(&self, id: PaneId) -> Option<&Pane> {
        self.panes.get(&id)
    }

    pub fn buffer(&self, id: BufferId) -> Option<&Buffer> {
        self.buffers.get(&id)
    }

    pub fn spaces(&self) -> impl Iterator<Item = &Space> {
        self.spaces.values()
    }

    pub fn registers(&self) -> &Registers {
        &self.registers
    }

    pub(crate) fn registers_mut(&mut self) -> &mut Registers {
        &mut self.registers
    }

    pub(crate) fn buffer_mut(&mut self, id: BufferId) -> Option<&mut Buffer> {
        self.buffers.get_mut(&id)
    }

    /// Shows an error, appending (`; `) to an error message already shown.
    pub fn push_error(&mut self, w: WindowId, text: impl Into<String>) {
        let text = text.into();
        let text = match self.windows.get(&w).and_then(|win| win.message.as_ref()) {
            Some(m) if m.error => format!("{}; {text}", m.text),
            _ => text,
        };
        self.set_message(w, text, true);
    }

    pub fn set_message(&mut self, w: WindowId, text: impl Into<String>, error: bool) {
        if let Some(win) = self.windows.get_mut(&w) {
            win.message = Some(Message {
                text: text.into(),
                error,
            });
        }
    }

    /// Applies `changes` to the focused pane's buffer and updates every pane
    /// showing it: the focused pane takes `after`, the others have their
    /// selections mapped through the change. A multibuffer passes the
    /// change on to its files; a terminal buffer refuses edits outside the
    /// active command line. Returns whether the edit was accepted.
    pub(crate) fn edit(
        &mut self,
        w: WindowId,
        changes: ChangeSet,
        after: Selection,
        group: Option<WindowId>,
    ) -> bool {
        let Some(focus) = self.windows.get(&w).map(|x| x.focus) else {
            return false;
        };
        let Some(pane) = self.panes.get_mut(&focus) else {
            return false;
        };
        let before = pane
            .insert_origin
            .take()
            .unwrap_or_else(|| pane.selection.clone());
        let buf = pane.buffer;
        if self.buffers.get(&buf).is_some_and(|b| b.readonly) {
            self.set_message(w, "buffer is read-only", true);
            return false;
        }
        if self.buffers.get(&buf).is_some_and(|b| b.multi.is_some()) {
            return self.multi_edit(w, buf, changes, after, group);
        }
        if self.buffers.get(&buf).is_some_and(|b| b.term.is_some()) {
            return self.term_edit(w, buf, changes, after, group);
        }
        if !changes.is_identity()
            && let Some(b) = self.buffers.get_mut(&buf)
        {
            b.edit(changes.clone(), &before, &after, group);
            self.change_tick += 1;
        }
        self.trim_buffer_history(Some(w), buf);
        self.sync_panes(Some((focus, after)), buf, &changes);
        true
    }

    /// Applies `changes` to `buf` outside any window (a server's edits):
    /// every pane on it maps its selection, and history records the first
    /// such pane's selection (or the start) around the change.
    pub(crate) fn edit_buffer(&mut self, buf: BufferId, changes: ChangeSet) {
        self.edit_source(buf, changes, None);
    }

    /// `edit_buffer`, merging into `group`'s insert session like `edit`.
    pub(crate) fn edit_source(
        &mut self,
        buf: BufferId,
        changes: ChangeSet,
        group: Option<WindowId>,
    ) {
        if changes.is_identity() {
            return;
        }
        let Some(b) = self.buffers.get(&buf).filter(|b| !b.readonly) else {
            return;
        };
        let before = self.panes.values().find(|p| p.buffer == buf).map_or_else(
            || Selection::single(Range::point(0, b.text.len_chars())),
            |p| p.selection.clone(),
        );
        let after = changes.map_selection(&before);
        if let Some(b) = self.buffers.get_mut(&buf) {
            b.edit(changes.clone(), &before, &after, group);
            self.change_tick += 1;
        }
        self.trim_buffer_history(None, buf);
        self.sync_panes(None, buf, &changes);
    }

    pub(crate) fn trim_buffer_history(&mut self, w: Option<WindowId>, buf: BufferId) {
        let Some(b) = self.buffers.get(&buf) else {
            return;
        };
        if b.has_pending() {
            return;
        }
        let w = w.or_else(|| self.window_for_buffer(buf));
        let max_levels = match w {
            Some(w) => self.buffer_options(w, buf).undolevels,
            None => Options::resolve(&[&self.config.options, &self.lua_layer.options]).undolevels,
        };
        if let Some(b) = self.buffers.get_mut(&buf) {
            b.trim_history(max_levels);
        }
    }

    pub(crate) fn save_buffer_undo(&mut self, w: Option<WindowId>, buf: BufferId) {
        let Some(dir) = self.state_dir.clone() else {
            return;
        };
        let w = w.or_else(|| self.window_for_buffer(buf));
        let opts = match w {
            Some(w) => self.buffer_options(w, buf),
            None => Options::resolve(&[&self.config.options, &self.lua_layer.options]),
        };
        if !opts.undofile {
            return;
        }
        if let Some(b) = self.buffers.get_mut(&buf) {
            if b.nofile || b.explorer.is_some() || b.term.is_some() || b.multi.is_some() {
                return;
            }
            if b.has_pending() {
                return;
            }
            let Some(path) = b.path.clone() else {
                return;
            };
            b.trim_history(opts.undolevels);
            let (hist, saved) = b.history_for_save();
            crate::core::persist::save_undo_file(&dir, &path, &b.text, hist, saved);
        }
    }

    /// After `changes` landed in `buf`: the pane in `focus` takes its
    /// selection; other panes on the buffer map their selection and clamp
    /// their scroll, and multibuffers showing `buf` follow.
    pub(crate) fn sync_panes(
        &mut self,
        focus: Option<(PaneId, Selection)>,
        buf: BufferId,
        changes: &ChangeSet,
    ) {
        self.map_marks(buf, changes);
        let Some(b) = self.buffers.get(&buf) else {
            return;
        };
        let (len, last) = (b.text.len_chars(), last_line(&b.text));
        for pane in self.panes.values_mut() {
            pane.jumps.map(buf, changes);
        }
        for pane in self.panes.values_mut().filter(|p| p.buffer == buf) {
            if let Some((_, f)) = pane.frozen.as_mut().filter(|(fb, _)| *fb == buf) {
                *f = crlf_safe(&b.text, changes.map_selection(f).clamp(len));
            }
            match &focus {
                Some((id, after)) if *id == pane.id => {
                    pane.selection = crlf_safe(&b.text, after.clone().clamp(len));
                    pane.select_all_split = false;
                }
                _ => {
                    pane.selection =
                        crlf_safe(&b.text, changes.map_selection(&pane.selection).clamp(len));
                    pane.scroll = pane.scroll.min(last);
                    pane.select_all_split = false;
                }
            }
        }
        self.multi_follow(buf, changes);
    }

    /// Keeps the focused pane's primary cursor inside the scrolloff band
    /// vertically and inside the viewport horizontally.
    pub(crate) fn ensure_cursor_visible(&mut self, w: WindowId) {
        let Some(focus) = self.windows.get(&w).map(|win| win.focus) else {
            return;
        };
        let Some(u) = self
            .focused_viewport(w)
            .map(|vp| vp.drive(crate::core::viewport::ViewIntent::EnsureCursor))
        else {
            return;
        };
        if let Some(line) = u.unfold_line
            && let Some(buf) = self.panes.get(&focus).map(|p| p.buffer)
        {
            let options = self.buffer_options(w, buf);
            self.materialize_folds(focus, &options);
            if let Some(pane) = self.panes.get_mut(&focus) {
                pane.folded.retain(|&(s, e)| !(s < line && line <= e));
            }
        }
        if let Some(pane) = self.panes.get_mut(&focus) {
            pane.scroll = u.scroll;
            pane.hscroll = u.hscroll;
        }
    }

    /// All fold ranges of a buffer under `options`: its `folds.scm`
    /// ranges or indent folds at `options.tab_width`, cached on the
    /// buffer (indent folds rescan only the lines edited since).
    pub(crate) fn all_fold_ranges(&self, buffer: BufferId, options: &Options) -> Arc<Folds> {
        let Some(buf) = self.buffers.get(&buffer) else {
            return Arc::default();
        };
        let mut cache = buf.folds.borrow_mut();
        match options.foldmethod {
            crate::core::options::FoldMethod::Syntax => {
                let key = (buf.version, buf.syntax.as_ref().map_or(0, |s| s.rev()));
                match &cache.syntax {
                    Some((k, f)) if *k == key => f.clone(),
                    _ => {
                        let ranges = buf
                            .syntax
                            .as_ref()
                            .map_or_else(Vec::new, |s| s.fold_ranges(&buf.text, &self.syntax));
                        let f = Arc::new(Folds::new(ranges));
                        cache.syntax = Some((key, f.clone()));
                        f
                    }
                }
            }
            crate::core::options::FoldMethod::Indent => match &mut cache.indent {
                Some(c) if c.tab_width == options.tab_width => {
                    c.update(&buf.text, buf.version);
                    c.folds.clone()
                }
                slot => {
                    let c = crate::core::fold::IndentFolds::new(
                        &buf.text,
                        options.tab_width,
                        buf.version,
                    );
                    let f = c.folds.clone();
                    *slot = Some(c);
                    f
                }
            },
        }
    }

    /// The closed folds a pane shows: its materialised set once a
    /// fold command touched it for the shown buffer, else every fold
    /// deeper than `foldlevel`.
    pub(crate) fn effective_closed_folds(
        &self,
        pane_id: PaneId,
        options: &Options,
    ) -> Vec<(usize, usize)> {
        if !options.foldenable {
            return Vec::new();
        }
        let Some(pane) = self.panes.get(&pane_id) else {
            return Vec::new();
        };
        if self.buffers.get(&pane.buffer).is_some_and(|b| {
            b.items.is_some() || b.multi.is_some() || b.term.is_some() || b.explorer.is_some()
        }) {
            return Vec::new();
        }
        if pane.fold_init_for == Some(pane.buffer) {
            return pane.folded.clone();
        }
        self.all_fold_ranges(pane.buffer, options)
            .deeper_than(options.foldlevel)
    }

    /// Freezes a pane's derived folds into its own set (fold commands
    /// and cursor-driven opening start here).
    pub(crate) fn materialize_folds(&mut self, pane_id: PaneId, options: &Options) {
        let folded = self.effective_closed_folds(pane_id, options);
        if let Some(pane) = self.panes.get_mut(&pane_id) {
            pane.folded = folded;
            pane.fold_init_for = Some(pane.buffer);
        }
    }

    pub(crate) fn space_mut(&mut self, id: SpaceId) -> Option<&mut Space> {
        self.spaces.get_mut(&id)
    }

    pub(crate) fn window_mut(&mut self, id: WindowId) -> Option<&mut Window> {
        self.windows.get_mut(&id)
    }

    pub(crate) fn pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        self.panes.get_mut(&id)
    }

    /// Drops a pane from the arena, and its buffer too if that buffer is a
    /// scratch buffer no other pane shows.
    pub(crate) fn drop_pane(&mut self, id: PaneId) {
        let Some(pane) = self.panes.remove(&id) else {
            return;
        };
        self.record_position(pane.buffer, &pane.selection);
        self.drop_if_orphan(pane.buffer);
    }

    pub(crate) fn pane_file_position(
        &self,
        buf: BufferId,
        sel: &Selection,
    ) -> Option<(PathBuf, usize, usize)> {
        let b = self.buffers.get(&buf)?;
        let path = b.path.as_ref()?;
        if b.nofile || b.explorer.is_some() || b.term.is_some() || b.multi.is_some() {
            return None;
        }
        if should_skip_last_pos(path, self.buffer_language(buf).as_deref()) {
            return None;
        }
        let pos = sel.primary().cursor().min(b.text.len_chars());
        let line = b.text.char_to_line(pos);
        let col = pos - crate::core::text::line_start(&b.text, line);
        Some((path.clone(), line, col))
    }

    pub(crate) fn record_position(&mut self, buf: BufferId, sel: &Selection) {
        if let Some((path, line, col)) = self.pane_file_position(buf, sel) {
            crate::core::persist::push_last_position(&mut self.last_positions, path, line, col);
        }
    }

    fn record_pane_position(&mut self, pid: PaneId) {
        if let Some(p) = self.panes.get(&pid) {
            let (buf, sel) = (p.buffer, p.selection.clone());
            self.record_position(buf, &sel);
        }
    }

    fn restore_last_position(&mut self, w: WindowId, buf: BufferId) {
        let Some(b) = self.buffers.get(&buf) else {
            return;
        };
        let Some(path) = b.path.as_ref() else {
            return;
        };
        if b.nofile || b.explorer.is_some() || b.term.is_some() || b.multi.is_some() {
            return;
        }
        if should_skip_last_pos(path, self.buffer_language(buf).as_deref()) {
            return;
        }
        let Some(&(_, line, col)) = self.last_positions.iter().rfind(|(p, _, _)| p == path) else {
            return;
        };
        let focus = self.focused_pane_id(w);
        let len = b.text.len_chars();
        let line = line.min(last_line(&b.text));
        let start = crate::core::text::line_start(&b.text, line);
        let end = crate::core::text::line_end(&b.text, line);
        let pos = (start + col).min(end);
        let sel = crate::core::text::crlf_safe(&b.text, Selection::single(Range::point(pos, len)));
        if let Some(pane) = self.panes.get_mut(&focus) {
            pane.selection = sel;
        }
        self.ensure_cursor_visible(w);
    }

    pub fn enable_system_clipboard(&mut self) {
        self.clipboard_backend = crate::clipboard::ClipboardBackend::System;
    }

    pub fn take_clipboard_outbox(&mut self) -> Vec<(WindowId, bool, String)> {
        std::mem::take(&mut self.clipboard_outbox)
    }

    pub(crate) fn write_clipboard(
        &mut self,
        w: WindowId,
        reg: char,
        values: Vec<String>,
    ) -> Result<(), char> {
        self.registers.set(reg, values.clone())?;
        if matches!(reg, '+' | '*') {
            let joined = values.join("\n");
            self.last_system_clipboard.insert(reg, joined.clone());
            if self.clipboard_backend == crate::clipboard::ClipboardBackend::System {
                crate::clipboard::write_system(reg == '*', &joined);
                self.clipboard_outbox.push((w, reg == '*', joined));
            }
        }
        Ok(())
    }

    pub(crate) fn read_register(&self, w: WindowId, reg: char) -> Option<Vec<String>> {
        if reg == '%' {
            return self
                .buffer(self.focused_buffer(w))
                .and_then(|b| b.path.as_ref())
                .map(|p| vec![p.display().to_string()]);
        }
        let mode = self
            .window(w)
            .map_or(crate::core::options::ClipboardMode::None, |win| {
                win.options.clipboard
            });
        let target = if reg == '"' && mode == crate::core::options::ClipboardMode::UnnamedPlus {
            '+'
        } else {
            reg
        };
        if matches!(target, '+' | '*') {
            if self.clipboard_backend == crate::clipboard::ClipboardBackend::System
                && let Some(sys) = crate::clipboard::read_system(target == '*')
                && self.last_system_clipboard.get(&target) != Some(&sys)
            {
                return Some(vec![sys]);
            }
            if let Some(v) = self.registers.get(target) {
                return Some(v.to_vec());
            }
            if reg == '"' {
                return self.registers.get('"').map(|v| v.to_vec());
            }
            return None;
        }
        self.registers.get(reg).map(|v| v.to_vec())
    }
}

/// Whether `a` and `b` name the same file: equal paths, or equal
/// canonical paths when both exist.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    a == b
        || matches!(
            (std::fs::canonicalize(a), std::fs::canonicalize(b)),
            (Ok(x), Ok(y)) if x == y
        )
}

/// What `check_config_changes` compares: each config file's mtime and size,
/// `None` for a missing `config.toml`/`init.lua`. Files under `lua/` and
/// `themes/` are listed in path order, so one added or removed changes it.
fn config_stamp(dir: &Path) -> Vec<(PathBuf, Option<(std::time::SystemTime, u64)>)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            match e.file_type() {
                Ok(t) if t.is_dir() && depth < 8 => walk(&p, out, depth + 1),
                Ok(_) => out.push(p),
                Err(_) => {}
            }
        }
    }
    let mut paths = vec![dir.join("config.toml"), dir.join("init.lua")];
    let mut nested = Vec::new();
    walk(&dir.join("lua"), &mut nested, 0);
    walk(&dir.join("themes"), &mut nested, 0);
    nested.sort();
    paths.extend(nested);
    paths
        .into_iter()
        .map(|p| {
            let meta = crate::core::buffer::file_meta(&p);
            (p, meta)
        })
        .collect()
}

type FileStamp = (std::time::SystemTime, u64, u64);

/// What `check_git_changes` compares for one space: `(mtime, size, ino)` for
/// `index` and `packed-refs`, plus the tiny contents of `HEAD` and the branch
/// ref it points to (so even same-tick commits or branch switches are caught).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct GitStamp {
    meta: Vec<(PathBuf, Option<FileStamp>)>,
    head: Option<Vec<u8>>,
    head_ref: Option<(PathBuf, Option<Vec<u8>>)>,
}

impl GitStamp {
    fn is_empty(&self) -> bool {
        self.meta.is_empty() && self.head.is_none() && self.head_ref.is_none()
    }
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len(), meta.ino()))
}

fn read_small(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > 4096 {
        return None;
    }
    std::fs::read(path).ok()
}

fn git_dirs(root: &Path) -> Option<(PathBuf, PathBuf)> {
    let top = root.ancestors().find(|d| d.join(".git").exists())?;
    let dot_git = top.join(".git");
    let git_dir = if dot_git.is_file() {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let rest = text.trim().strip_prefix("gitdir:")?.trim();
        let p = Path::new(rest);
        if p.is_absolute() {
            p.to_path_buf()
        } else {
            top.join(p)
        }
    } else {
        dot_git
    };
    let common_dir = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|s| {
            let p = Path::new(s.trim());
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                git_dir.join(p)
            }
        })
        .unwrap_or_else(|| git_dir.clone());
    Some((git_dir, common_dir))
}

fn git_stamp(root: &Path) -> GitStamp {
    let Some((git_dir, common_dir)) = git_dirs(root) else {
        return GitStamp::default();
    };
    let index = git_dir.join("index");
    let packed = common_dir.join("packed-refs");
    let head = read_small(&git_dir.join("HEAD"));
    let head_ref = head.as_deref().and_then(|bytes| {
        let s = std::str::from_utf8(bytes).ok()?.trim();
        let r = s.strip_prefix("ref:")?.trim();
        if !r.starts_with("refs/")
            || Path::new(r)
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return None;
        }
        let p = common_dir.join(r);
        let content = read_small(&p);
        Some((p, content))
    });
    GitStamp {
        meta: vec![
            (index.clone(), file_stamp(&index)),
            (packed.clone(), file_stamp(&packed)),
        ],
        head,
        head_ref,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use SpaceRequest::*;
    use std::path::PathBuf;

    fn project(tmp: &tempfile::TempDir, name: &str) -> PathBuf {
        let p = tmp.path().join(name);
        std::fs::create_dir_all(p.join(".git")).unwrap();
        p
    }

    fn space_of(s: &Session, w: WindowId) -> SpaceId {
        s.window(w).unwrap().space
    }

    fn focused_buffer(s: &Session, w: WindowId) -> BufferId {
        s.pane(s.window(w).unwrap().focus).unwrap().buffer
    }

    fn file(dir: &Path, name: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, "hello\n").unwrap();
        p
    }

    #[test]
    fn fresh_session_not_finished() {
        assert!(!Session::new("t").is_finished());
    }

    #[test]
    fn auto_attach_same_root_shares_space() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        std::fs::create_dir(root.join("sub")).unwrap();
        let mut s = Session::new("t");
        let w1 = s.attach(&root.join("sub"), &Auto, 80, 24);
        let w2 = s.attach(&root, &Auto, 80, 24);
        assert_ne!(w1, w2);
        assert_eq!(space_of(&s, w1), space_of(&s, w2));
        assert_eq!(s.spaces().count(), 1);
        assert_eq!(s.space(space_of(&s, w1)).unwrap().windows.len(), 2);
    }

    #[test]
    fn different_roots_make_different_spaces() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (project(&tmp, "a"), project(&tmp, "b"));
        let mut s = Session::new("t");
        let wa = s.attach(&a, &Auto, 80, 24);
        let wb = s.attach(&b, &Auto, 80, 24);
        assert_ne!(space_of(&s, wa), space_of(&s, wb));
    }

    #[test]
    fn new_space_dedupes_name() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "proj");
        let mut s = Session::new("t");
        s.attach(&root, &Auto, 80, 24);
        let w = s.attach(&root, &New, 80, 24);
        assert_eq!(s.space(space_of(&s, w)).unwrap().name, "proj-2");
        let w = s.attach(&root, &New, 80, 24);
        assert_eq!(s.space(space_of(&s, w)).unwrap().name, "proj-3");
    }

    #[test]
    fn named_space_joined_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (project(&tmp, "a"), project(&tmp, "b"));
        let mut s = Session::new("t");
        let w1 = s.attach(&a, &Named("x".into()), 80, 24);
        let w2 = s.attach(&b, &Named("x".into()), 80, 24);
        assert_eq!(space_of(&s, w1), space_of(&s, w2));
        let sp = s.space(space_of(&s, w1)).unwrap();
        assert_eq!(sp.name, "x");
        assert_eq!(sp.root, a);
    }

    #[test]
    fn rename_space_validates_uniqueness_and_restores_default() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "proj");
        let mut s = Session::new("t");
        let w1 = s.attach(&root, &Auto, 80, 24);
        let w2 = s.attach(&root, &New, 80, 24);
        let sp1 = space_of(&s, w1);
        let sp2 = space_of(&s, w2);
        assert_eq!(s.space(sp1).unwrap().name, "proj");
        assert_eq!(s.space(sp2).unwrap().name, "proj-2");

        // Renaming to own name succeeds as a no-op.
        s.rename_space(sp1, Some("  proj  ")).unwrap();
        assert_eq!(s.space(sp1).unwrap().name, "proj");

        // Empty or control names are rejected.
        assert!(s.rename_space(sp1, Some("   ")).is_err());
        assert!(s.rename_space(sp1, Some("a\nb")).is_err());

        // Renaming to another space's name is rejected.
        assert_eq!(
            s.rename_space(sp2, Some("proj")).unwrap_err(),
            "space \"proj\" already exists"
        );

        // Renaming to a free name updates lookup by Named.
        s.rename_space(sp1, Some("backend")).unwrap();
        assert_eq!(s.space(sp1).unwrap().name, "backend");
        let w3 = s.attach(&tmp.path().join("other"), &Named("backend".into()), 80, 24);
        assert_eq!(space_of(&s, w3), sp1);

        // Restoring default name for sp2 picks "proj" now that it is free;
        // restoring sp1 then dedupes to "proj-2".
        s.rename_space(sp2, None).unwrap();
        assert_eq!(s.space(sp2).unwrap().name, "proj");
        s.rename_space(sp1, None).unwrap();
        assert_eq!(s.space(sp1).unwrap().name, "proj-2");
    }

    #[test]
    fn detach_then_attach_reuses_window() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let mut s = Session::new("t");
        let w = s.attach(&root, &Auto, 80, 24);
        s.detach(w);
        assert!(!s.window(w).unwrap().is_attached());
        let w2 = s.attach(&root, &Auto, 100, 30);
        assert_eq!(w, w2);
        let win = s.window(w).unwrap();
        assert_eq!((win.width, win.height), (100, 30));
        assert!(win.is_attached());
    }

    #[test]
    fn reattach_picks_most_recently_detached() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let mut s = Session::new("t");
        let w1 = s.attach(&root, &Auto, 80, 24);
        let w2 = s.attach(&root, &Auto, 80, 24);
        s.detach(w1);
        s.detach(w2);
        assert_eq!(s.attach(&root, &Auto, 80, 24), w2);
        assert_eq!(s.attach(&root, &Auto, 80, 24), w1);
    }

    #[test]
    fn resize_updates_window() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let mut s = Session::new("t");
        let w = s.attach(&root, &Auto, 80, 24);
        s.resize(w, 50, 10);
        let win = s.window(w).unwrap();
        assert_eq!((win.width, win.height), (50, 10));
    }

    #[test]
    fn open_file_dedupes_by_path_across_spaces() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (project(&tmp, "a"), project(&tmp, "b"));
        let p = file(tmp.path(), "f.txt");
        let mut s = Session::new("t");
        let wa = s.attach(&a, &Auto, 80, 24);
        let wb = s.attach(&b, &Auto, 80, 24);
        let b1 = s.open_file(wa, &p).unwrap();
        let b2 = s.open_file(wb, &p).unwrap();
        assert_eq!(b1, b2);
        assert!(s.space(space_of(&s, wa)).unwrap().buffers.contains(&b1));
        assert!(s.space(space_of(&s, wb)).unwrap().buffers.contains(&b1));
        assert_eq!(focused_buffer(&s, wa), b1);
    }

    #[test]
    fn open_file_resets_scroll() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let p = file(tmp.path(), "f.txt");
        let mut s = Session::new("t");
        let w = s.attach(&root, &Auto, 80, 24);
        let pane = s.window(w).unwrap().focus;
        s.panes.get_mut(&pane).unwrap().scroll = 7;
        s.open_file(w, &p).unwrap();
        assert_eq!(s.pane(pane).unwrap().scroll, 0);
    }

    #[test]
    fn open_file_drops_replaced_scratch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let p = file(tmp.path(), "f.txt");
        let mut s = Session::new("t");
        let w = s.attach(&root, &Auto, 80, 24);
        let scratch = focused_buffer(&s, w);
        s.open_file(w, &p).unwrap();
        assert!(s.buffer(scratch).is_none());
        assert!(!s.space(space_of(&s, w)).unwrap().buffers.contains(&scratch));
    }

    #[test]
    fn open_file_keeps_scratch_shown_elsewhere() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let p = file(tmp.path(), "f.txt");
        let mut s = Session::new("t");
        let w = s.attach(&root, &Auto, 80, 24);
        let scratch = focused_buffer(&s, w);
        let extra = s.new_pane(scratch);
        let focus = s.window(w).unwrap().focus;
        s.windows
            .get_mut(&w)
            .unwrap()
            .layout
            .split(focus, extra, crate::core::layout::Axis::Row);
        s.open_file(w, &p).unwrap();
        assert!(s.buffer(scratch).is_some());
    }

    #[test]
    fn open_file_error_leaves_pane_unchanged() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let mut s = Session::new("t");
        let w = s.attach(&root, &Auto, 80, 24);
        let before = focused_buffer(&s, w);
        let bad = tmp.path().join("bad");
        std::fs::write(&bad, b"\xff\xfe").unwrap();
        assert!(s.open_file(w, &bad).is_err());
        assert_eq!(focused_buffer(&s, w), before);
        assert!(s.buffer(before).is_some());
    }

    #[test]
    fn closing_last_window_closes_space_and_finishes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let mut s = Session::new("t");
        let w = s.attach(&root, &Auto, 80, 24);
        let pane = s.window(w).unwrap().focus;
        s.close_window(w);
        assert_eq!(s.spaces().count(), 0);
        assert!(s.window(w).is_none());
        assert!(s.pane(pane).is_none());
        assert!(s.is_finished());
    }

    #[test]
    fn closing_one_of_two_windows_keeps_space() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let mut s = Session::new("t");
        let w1 = s.attach(&root, &Auto, 80, 24);
        let w2 = s.attach(&root, &Auto, 80, 24);
        s.close_window(w1);
        assert_eq!(s.spaces().count(), 1);
        assert_eq!(s.space(space_of(&s, w2)).unwrap().windows, vec![w2]);
        assert!(!s.is_finished());
    }

    #[test]
    fn close_space_removes_detached_windows_and_unshared_buffers() {
        let tmp = tempfile::tempdir().unwrap();
        let (ra, rb) = (project(&tmp, "a"), project(&tmp, "b"));
        let shared_p = file(tmp.path(), "shared.txt");
        let only_p = file(tmp.path(), "only.txt");
        let mut s = Session::new("t");
        let w1 = s.attach(&ra, &Auto, 80, 24);
        let w2 = s.attach(&ra, &Auto, 80, 24);
        let wb = s.attach(&rb, &Auto, 80, 24);
        let shared = s.open_file(w1, &shared_p).unwrap();
        s.open_file(wb, &shared_p).unwrap();
        let only_a = s.open_file(w2, &only_p).unwrap();
        s.detach(w2);
        let a = space_of(&s, w1);
        s.close_space(a);
        assert!(s.window(w1).is_none() && s.window(w2).is_none());
        assert!(s.space(a).is_none());
        assert!(s.buffer(shared).is_some());
        assert!(s.buffer(only_a).is_none());
        assert!(!s.is_finished());
    }

    #[test]
    fn closing_last_space_finishes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let mut s = Session::new("t");
        let w = s.attach(&root, &Auto, 80, 24);
        let sp = space_of(&s, w);
        s.close_space(sp);
        assert!(s.is_finished());
    }

    fn type_char(s: &mut Session, w: WindowId, c: char) {
        use crate::core::action::{Action, InsertPos};
        s.apply(w, Action::EnterInsert(InsertPos::Before)).unwrap();
        s.apply(w, Action::InsertChar(c)).unwrap();
        s.apply(w, Action::ExitInsert).unwrap();
    }

    #[test]
    fn a_buffer_another_space_holds_is_not_lost() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (project(&tmp, "a"), project(&tmp, "b"));
        let p = file(tmp.path(), "f.txt");
        let mut s = Session::new("t");
        let wa = s.attach(&a, &Auto, 80, 24);
        let wb = s.attach(&b, &Auto, 80, 24);
        let buf = s.open_file(wa, &p).unwrap();
        s.open_file(wb, &p).unwrap();
        type_char(&mut s, wa, 'x');
        assert!(
            s.unsaved_lost_by(Closing::Space(space_of(&s, wa)))
                .is_empty()
        );
        assert!(s.unsaved_lost_by(Closing::Window(wa)).is_empty());
        assert_eq!(s.unsaved_lost_by(Closing::Session), [buf]);
        // Once only one space holds it, closing that space loses it.
        s.close_space(space_of(&s, wb));
        assert_eq!(s.unsaved_lost_by(Closing::Space(space_of(&s, wa))), [buf]);
    }

    #[test]
    fn a_shared_scratch_is_lost_only_with_its_last_pane() {
        let tmp = tempfile::tempdir().unwrap();
        let root = project(&tmp, "p");
        let mut s = Session::new("t");
        let w1 = s.attach(&root, &Auto, 80, 24);
        let w2 = s.attach(&root, &New, 80, 24);
        let scratch = focused_buffer(&s, w1);
        type_char(&mut s, w1, 'x');
        s.buffer_mut(scratch).unwrap().ephemeral = true;
        // Show the scratch in a pane of the other window too.
        let p2 = s.window(w2).unwrap().focus;
        s.panes.get_mut(&p2).unwrap().buffer = scratch;
        let p1 = s.window(w1).unwrap().focus;
        assert!(s.unsaved_lost_by(Closing::Replace(p1)).is_empty());
        s.panes.get_mut(&p2).unwrap().buffer = BufferId(u64::MAX);
        assert_eq!(s.unsaved_lost_by(Closing::Replace(p1)), [scratch]);
    }

    #[test]
    fn shutdown_refuses_unsaved_unless_forced() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("p");
        std::fs::create_dir_all(root.join(".git")).unwrap();
        let root = root.canonicalize().unwrap();
        std::fs::write(root.join("f.txt"), "abc").unwrap();
        let mut s = Session::new("t");
        let w = s.attach(&root, &Auto, 80, 24);
        s.apply(
            w,
            crate::core::action::Action::OpenFile {
                path: "f.txt".into(),
                force: false,
            },
        )
        .unwrap();
        s.handle_key(w, crate::core::key::Key::char('i'));
        s.handle_key(w, crate::core::key::Key::char('Z'));
        let err = s.try_shutdown(false).unwrap_err();
        assert!(err.contains("unsaved changes:") && err.contains("use --force"));
        assert!(!s.is_finished());
        s.try_shutdown(true).unwrap();
        assert!(s.is_finished());
    }

    #[test]
    fn shutdown_clean_session_finishes() {
        let mut s = Session::new("t");
        s.try_shutdown(false).unwrap();
        assert!(s.is_finished());
    }

    #[test]
    fn quit_finishes() {
        let mut s = Session::new("t");
        s.quit();
        assert!(s.is_finished());
    }

    fn theme_cfg(tmp: &tempfile::TempDir, config: &str) -> PathBuf {
        let dir = tmp.path().join("cfg");
        std::fs::create_dir_all(dir.join("themes")).unwrap();
        std::fs::write(
            dir.join("themes/s.toml"),
            "name = \"S\"\n[Selection]\nbg = \"#010203\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("config.toml"), config).unwrap();
        dir
    }

    #[test]
    fn theme_selected_by_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = theme_cfg(&tmp, "theme = \"S\"\n");
        let mut s = Session::new("t");
        s.load_config(dir);
        assert_eq!(
            s.highlights.ui("Selection").bg,
            crate::render::Color::Rgb(1, 2, 3)
        );
    }

    #[test]
    fn missing_theme_keeps_previous_config() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = theme_cfg(&tmp, "theme = \"S\"\n");
        let mut s = Session::new("t");
        let root = project(&tmp, "p");
        let w = s.attach(&root, &Auto, 80, 24);
        s.load_config(dir.clone());
        std::fs::write(dir.join("config.toml"), "theme = \"Nope\"\n").unwrap();
        s.apply(w, crate::core::action::Action::ReloadConfig)
            .unwrap();
        let msg = s.window(w).unwrap().message.as_ref().unwrap().text.clone();
        assert!(msg.contains("config: theme \"Nope\" not found"), "{msg}");
        assert_eq!(s.config.theme.as_deref(), Some("S"));
        assert_eq!(
            s.highlights.ui("Selection").bg,
            crate::render::Color::Rgb(1, 2, 3)
        );
    }

    #[test]
    fn config_highlight_overrides_theme() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = theme_cfg(
            &tmp,
            "theme = \"S\"\n[highlight.Selection]\nbg = \"#040506\"\n",
        );
        let mut s = Session::new("t");
        s.load_config(dir);
        assert_eq!(
            s.highlights.ui("Selection").bg,
            crate::render::Color::Rgb(4, 5, 6)
        );
    }

    #[test]
    fn runtime_dirs_order_and_skip_missing() {
        let tmp = tempfile::tempdir().unwrap();
        let (cfg, site, extra) = (
            tmp.path().join("c"),
            tmp.path().join("s"),
            tmp.path().join("x"),
        );
        for d in [&cfg, &site] {
            std::fs::create_dir_all(d).unwrap();
        }
        let mut s = Session::new("t");
        s.config.runtimepath = vec![extra.clone(), tmp.path().join("gone")];
        std::fs::create_dir_all(&extra).unwrap();
        s.set_site_dir(site.clone());
        s.config_dir = Some(cfg.clone());
        assert_eq!(s.runtime_dirs(), [cfg, site, extra]);
    }

    /// An `Fx` whose config maps `*.nt` to the fixture grammar, with the
    /// fixture parser and queries on the runtime path. `None` without `cc`.
    fn syntax_fx() -> Option<crate::core::action::tests::Fx> {
        let rt = crate::test_support::fixture_runtime()?;
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest");
        let mut f = crate::core::action::tests::fx(80, 24);
        let cfg = f._tmp.path().join("cfg");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::write(
            cfg.join("config.toml"),
            format!(
                "runtimepath = [{:?}, {:?}]\n[filetype.extension]\nnt = \"neotest\"\n",
                rt.display().to_string(),
                fixture.display().to_string()
            ),
        )
        .unwrap();
        f.s.load_config(cfg);
        assert!(f.s.config_errors().is_empty(), "{:?}", f.s.config_errors());
        Some(f)
    }

    fn sexps(b: &Buffer) -> Vec<String> {
        b.syntax
            .as_ref()
            .expect("buffer has syntax")
            .layers
            .iter()
            .map(|l| l.tree.root_node().to_sexp())
            .collect()
    }

    fn fresh_sexps(s: &mut Session, b: &Buffer) -> Vec<String> {
        let mut fresh = crate::syntax::Syntax::new("neotest".into());
        fresh
            .update(
                &b.text,
                b.path.as_deref(),
                &mut s.syntax,
                None,
                &Default::default(),
            )
            .unwrap();
        fresh
            .layers
            .iter()
            .map(|l| l.tree.root_node().to_sexp())
            .collect()
    }

    fn assert_in_sync(f: &mut crate::core::action::tests::Fx) {
        f.s.update_syntax();
        let b = focused_buffer(&f.s, f.w);
        let buf = f.s.buffers.remove(&b).unwrap();
        let (got, want) = (sexps(&buf), fresh_sexps(&mut f.s, &buf));
        let text = buf.text.to_string();
        f.s.buffers.insert(b, buf);
        assert!(!got.is_empty());
        assert_eq!(got, want, "{text:?}");
    }

    #[test]
    fn undo_redo_keep_tree_in_sync() {
        use crate::core::action::Action::*;
        use crate::core::action::InsertPos;
        let Some(mut f) = syntax_fx() else { return };
        let p = f._tmp.path().join("proj/f.nt");
        std::fs::write(&p, "(let x 1)\n(neo \"(if y 2)\")\n").unwrap();
        f.do_(OpenFile {
            path: p,
            force: false,
        });
        assert_in_sync(&mut f);
        f.do_(EnterInsert(InsertPos::Before));
        for c in "(neo \"(é".chars() {
            f.do_(InsertChar(c));
            assert_in_sync(&mut f);
        }
        f.do_(InsertNewline);
        f.do_(ExitInsert);
        assert_in_sync(&mut f);
        f.do_(Undo);
        assert_in_sync(&mut f);
        f.do_(Redo);
        assert_in_sync(&mut f);
        f.do_(Earlier(1));
        assert_in_sync(&mut f);
        assert_eq!(f.text(), "(let x 1)\n(neo \"(if y 2)\")\n");
    }

    /// Opens `body` as `f.nt` (parsed) with the cursor on char `at`.
    fn open_nodes(f: &mut crate::core::action::tests::Fx, body: &str, at: usize) {
        let p = f._tmp.path().join("proj/f.nt");
        std::fs::write(&p, body).unwrap();
        f.do_(crate::core::action::Action::OpenFile {
            path: p,
            force: false,
        });
        f.s.update_syntax();
        f.set_sel(Range::point(at, body.chars().count()));
    }

    /// Feeds `keys` and returns each selection's `(anchor, head)`.
    fn node_keys(f: &mut crate::core::action::tests::Fx, keys: &str) -> Vec<(usize, usize)> {
        for k in crate::core::keyparse::parse_keys(keys).unwrap() {
            f.s.handle_key(f.w, k);
        }
        f.sel()
            .ranges()
            .iter()
            .map(|r| (r.anchor, r.head))
            .collect()
    }

    // `é` is two bytes, so char and byte offsets differ after it.
    const NODES: &str = "(let \"é\" (x 1))\n(neo \"(if y 2)\")\n";

    #[test]
    fn expand_and_shrink_selection_walk_the_tree() {
        let Some(mut f) = syntax_fx() else { return };
        open_nodes(&mut f, NODES, 10); // `x`
        assert_eq!(node_keys(&mut f, "alt-o"), [(9, 14)]); // (x 1)
        assert_eq!(node_keys(&mut f, "alt-o"), [(0, 15)]); // the outer list
        assert_eq!(node_keys(&mut f, "alt-i"), [(9, 14)]); // history
        assert_eq!(node_keys(&mut f, "alt-i"), [(10, 11)]);
        assert_eq!(node_keys(&mut f, "alt-i"), [(10, 11)]); // a leaf: stays
        // Without history, shrink selects the first named child.
        f.set_sel(Range::new(0, 15));
        assert_eq!(node_keys(&mut f, "alt-i"), [(1, 4)]); // let
        // A count expands that many times; a backward range stays backward.
        f.set_sel(Range::new(11, 10));
        assert_eq!(node_keys(&mut f, "2 alt-o"), [(15, 0)]);
        // Moving away drops the history: shrink falls back to the child.
        f.set_sel(Range::new(16, 32));
        assert_eq!(node_keys(&mut f, "alt-i"), [(17, 20)]); // neo
    }

    #[test]
    fn select_siblings_climb_to_the_parent() {
        let Some(mut f) = syntax_fx() else { return };
        open_nodes(&mut f, NODES, 1); // `let`
        assert_eq!(node_keys(&mut f, "alt-n"), [(5, 8)]); // "é"
        assert_eq!(node_keys(&mut f, "alt-n"), [(9, 14)]); // (x 1)
        // The last child: the parent's next sibling, the second line.
        assert_eq!(node_keys(&mut f, "alt-n"), [(16, 32)]);
        assert_eq!(node_keys(&mut f, "alt-n"), [(16, 32)]); // no more
        assert_eq!(node_keys(&mut f, "alt-p"), [(15, 0)]); // backward
        // Extend mode binds them too.
        f.set_sel(Range::point(1, NODES.chars().count()));
        assert_eq!(node_keys(&mut f, "v alt-n"), [(5, 8)]);
    }

    #[test]
    fn select_node_moves_every_range_and_crosses_injections() {
        let Some(mut f) = syntax_fx() else { return };
        open_nodes(&mut f, NODES, 26); // `y`, inside the injected string
        f.s.set_selection(
            f.w,
            Selection::new(vec![Range::new(1, 2), Range::new(26, 27)], 1),
        );
        assert_eq!(node_keys(&mut f, "alt-o"), [(1, 4), (22, 30)]);
        // Out of the injected root into the host's string node.
        assert_eq!(node_keys(&mut f, "alt-o"), [(0, 15), (21, 31)]);
        assert_eq!(node_keys(&mut f, "alt-i alt-i"), [(1, 2), (26, 27)]);
        assert_eq!(node_keys(&mut f, "alt-n"), [(5, 8), (28, 29)]);
    }

    #[test]
    fn select_node_without_syntax_reports_it() {
        let mut f = crate::core::action::tests::fx(40, 10);
        f.open_text("(a b)\n");
        assert_eq!(node_keys(&mut f, "alt-o"), [(0, 1)]);
        let m = f.message().unwrap();
        assert!(m.error && m.text.contains("no syntax tree"), "{m:?}");
    }

    /// Plan 17.5 timing: `update_syntax` per keystroke and one frame on
    /// a 200k-line buffer, once with the fixture grammar and once as a
    /// bigfile (no syntax). Run with
    /// `cargo test --release -- --ignored perf_update_syntax --nocapture`.
    /// Fold ranges are computed by the first frame that needs them:
    /// default options never run `folds.scm`, and switching
    /// `foldmethod` to `syntax` fills the syntax folds on the next frame.
    #[test]
    fn syntax_folds_only_when_foldmethod_syntax() {
        use crate::core::action::Action::*;
        let Some(mut f) = syntax_fx() else { return };
        let q = f._tmp.path().join("cfg/queries/neotest");
        std::fs::create_dir_all(&q).unwrap();
        std::fs::write(q.join("folds.scm"), "((list) @fold)\n").unwrap();
        let p = f._tmp.path().join("f.nt");
        std::fs::write(&p, "(a\n  b\n  c)\n").unwrap();
        f.do_(OpenFile {
            path: p,
            force: false,
        });
        let b = focused_buffer(&f.s, f.w);
        let frame = |f: &mut crate::core::action::tests::Fx| {
            f.s.update_syntax();
            crate::render::render_window(&f.s, f.w);
        };
        frame(&mut f);
        f.do_(EnterInsert(crate::core::action::InsertPos::Before));
        f.do_(InsertChar('x'));
        f.do_(ExitInsert);
        frame(&mut f);
        let cache = |f: &crate::core::action::tests::Fx| {
            let c = f.s.buffer(b).unwrap().folds.borrow();
            (
                c.indent.as_ref().map(|c| c.folds.ranges.clone()),
                c.syntax.as_ref().map(|(_, f)| f.ranges.clone()),
            )
        };
        assert_eq!(cache(&f), (Some(vec![(0, 2)]), None));
        f.do_(SetOption {
            name: "foldmethod".into(),
            value: "syntax".into(),
        });
        frame(&mut f);
        assert_eq!(cache(&f).1, Some(vec![(0, 2)]));
    }

    /// `indents.scm` captures come from the current tree at Enter time,
    /// so an edit that shifts lines still indents the right line.
    #[test]
    fn enter_indents_after_an_edit() {
        use crate::core::action::Action::*;
        let Some(mut f) = syntax_fx() else { return };
        let p = f._tmp.path().join("e.nt");
        std::fs::write(&p, "(a\nb)\n").unwrap();
        f.do_(OpenFile {
            path: p,
            force: false,
        });
        f.s.update_syntax();
        // Two lines above shift `(a` to line 2, with no reparse before Enter.
        f.set_sel(Range::new(0, 1));
        f.do_(EnterInsert(crate::core::action::InsertPos::Before));
        for c in "x\ny\n".chars() {
            f.do_(InsertChar(c));
        }
        f.do_(ExitInsert);
        f.set_sel(Range::new(6, 7));
        f.do_(EnterInsert(crate::core::action::InsertPos::Before));
        f.do_(InsertNewline);
        assert_eq!(f.text(), "x\ny\n(a\n    \nb)\n");
    }

    #[test]
    #[ignore]
    fn perf_update_syntax_200k_lines() {
        use crate::core::action::Action::*;
        use crate::core::action::InsertPos;
        let Some(mut f) = syntax_fx() else { return };
        f.s.async_parse_threshold = usize::MAX;
        let body = "(a\n  (b c)\n  d)\n".repeat(200_000 / 3);
        let wrapped = "(a b c d e f g h i j k l m n o p q r s t u v w x y z) ".repeat(6) + "\n";
        for (name, ext) in [
            ("syntax", "nt"),
            ("bigfile", "txt"),
            ("decorated", "nt"),
            ("wrapped", "txt"),
        ] {
            let p = f._tmp.path().join(format!("{name}.{ext}"));
            let body = match name {
                "bigfile" => body.repeat(2),
                // 200k lines of 330 chars, soft-wrapped at 80 columns.
                "wrapped" => wrapped.repeat(200_000),
                _ => body.clone(),
            };
            f.do_(SetOption {
                name: "wrap".into(),
                value: (name == "wrapped").to_string(),
            });
            std::fs::write(&p, &body).unwrap();
            f.do_(OpenFile {
                path: p,
                force: false,
            });
            f.s.update_syntax();
            if name == "decorated" {
                // 20k diagnostics and 20k highlight extmarks, one per 10 lines.
                let buf = f.s.buffer_mut(focused_buffer(&f.s, f.w)).unwrap();
                let starts: Vec<usize> =
                    (0..20_000).map(|i| buf.text.line_to_char(i * 10)).collect();
                *buf.diagnostics_mut() = starts
                    .iter()
                    .map(|&c| crate::core::diagnostic::Diagnostic {
                        range: c..c + 2,
                        severity: crate::core::diagnostic::Severity::Warn,
                        message: "a fairly long diagnostic message for hashing".into(),
                        source: None,
                        code: None,
                        client: crate::lsp::ClientId(0),
                    })
                    .collect();
                for &c in &starts {
                    buf.extmarks.set(crate::core::extmark::Extmark {
                        ns: 1,
                        id: 0,
                        start: c,
                        end: c + 2,
                        hl: Some("Search".into()),
                        ..Default::default()
                    });
                }
            }
            let at =
                f.s.buffer(focused_buffer(&f.s, f.w))
                    .unwrap()
                    .text
                    .line_to_char(100_000);
            f.set_sel(crate::core::selection::Range::new(at, at + 1));
            f.do_(EnterInsert(InsertPos::Before));
            let n = 50;
            let (mut key, mut upd, mut draw) = (
                std::time::Duration::ZERO,
                std::time::Duration::ZERO,
                std::time::Duration::ZERO,
            );
            for _ in 0..n {
                let t = std::time::Instant::now();
                f.do_(InsertChar('x'));
                key += t.elapsed();
                let t = std::time::Instant::now();
                f.s.update_syntax();
                upd += t.elapsed();
                let t = std::time::Instant::now();
                std::hint::black_box(crate::render::render_window(&f.s, f.w));
                draw += t.elapsed();
            }
            f.do_(ExitInsert);
            // Frames with no edit: the cursor moves within the viewport.
            let mut idle = std::time::Duration::ZERO;
            for i in 0..n as usize {
                let at = f.sel().primary().head;
                f.set_sel(crate::core::selection::Range::new(
                    at + i % 2,
                    at + i % 2 + 1,
                ));
                let t = std::time::Instant::now();
                std::hint::black_box(crate::render::render_window(&f.s, f.w));
                idle += t.elapsed();
            }
            let b = f.s.buffer(focused_buffer(&f.s, f.w)).unwrap();
            eprintln!(
                "perf {name} ({} lines, syntax {}): action {:?}/key, update_syntax {:?}/key, render {:?}/frame after an edit, {:?}/frame without",
                b.line_count(),
                b.syntax.is_some(),
                key / n,
                upd / n,
                draw / n,
                idle / n
            );
        }
    }

    #[test]
    fn write_as_redetects_language() {
        use crate::core::action::Action::*;
        let Some(mut f) = syntax_fx() else { return };
        f.s.update_syntax();
        let b = focused_buffer(&f.s, f.w);
        assert!(f.s.buffer(b).unwrap().syntax.is_none());
        f.do_(Write {
            path: Some("g.nt".into()),
        });
        f.s.update_syntax();
        let syn = f.s.buffer(b).unwrap().syntax.as_ref().expect("re-detected");
        assert_eq!(syn.lang, "neotest");
        assert!(!syn.dirty && !syn.layers.is_empty());
    }

    #[test]
    fn autopairs_leave_quotes_alone_in_comments() {
        use crate::core::action::Action::*;
        use crate::core::action::InsertPos;
        let Some(mut f) = syntax_fx() else { return };
        let p = f._tmp.path().join("proj/f.nt");
        std::fs::write(&p, "(x)  ; a  b\n").unwrap();
        f.do_(OpenFile {
            path: p,
            force: false,
        });
        f.s.update_syntax();
        let at = |f: &mut crate::core::action::tests::Fx, c: usize| {
            let pane = f.s.window(f.w).unwrap().focus;
            f.s.pane_mut(pane).unwrap().selection = Selection::single(Range::new(c, c));
        };
        f.do_(EnterInsert(InsertPos::Before));
        at(&mut f, 9);
        f.do_(InsertChar('"'));
        at(&mut f, 4);
        f.do_(InsertChar('"'));
        assert_eq!(f.text(), "(x) \"\" ; a \" b\n");
    }

    #[test]
    fn lua_lang_at_names_the_deepest_layer() {
        let Some(mut f) = syntax_fx() else { return };
        let p = f._tmp.path().join("proj/f.nt");
        std::fs::write(&p, "(neo \"(if y 2)\")\n").unwrap();
        f.do_(crate::core::action::Action::OpenFile {
            path: p,
            force: false,
        });
        f.s.update_syntax();
        let layers =
            f.s.buffer(f.buffer_of(f.focus()))
                .unwrap()
                .syntax
                .as_ref()
                .unwrap()
                .layers
                .len();
        assert_eq!(layers, 2, "an injection layer");
        f.do_(crate::core::action::Action::EvalLua(
            "assert(neo.treesitter.lang_at(0, 0) == 'neotest')\n\
             assert(neo.treesitter.lang_at(0, 8) == 'neotest')"
                .into(),
        ));
    }

    #[test]
    fn query_errors_pushed_once_to_attached_windows() {
        use crate::core::action::Action::*;
        let Some(mut f) = syntax_fx() else { return };
        let user = f._tmp.path().join("cfg/queries/neotest");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::write(user.join("highlights.scm"), "(nosuchnode) @x\n").unwrap();
        let p = f._tmp.path().join("proj/f.nt");
        std::fs::write(&p, "(a)").unwrap();
        f.do_(OpenFile {
            path: p,
            force: false,
        });
        f.s.update_syntax();
        let m = f.message().expect("error shown");
        assert!(
            m.error && m.text.starts_with("query: neotest/highlights: "),
            "{m:?}"
        );
        f.s.set_message(f.w, "", false);
        f.do_(InsertChar('x'));
        f.s.update_syntax();
        assert_eq!(f.message().map(|m| m.error), Some(false));
        // A reload forgets what was reported, so it shows again.
        f.s.reload_config(f.w);
        let m = f.message().unwrap();
        assert!(
            m.error && m.text.contains("query: neotest/highlights: "),
            "{m:?}"
        );
    }

    fn span_count(s: &Session, b: BufferId) -> usize {
        let buf = s.buffer(b).unwrap();
        let env = crate::syntax::predicates::MatchEnv {
            text: &buf.text,
            path: buf.path.as_deref(),
            patterns_lua: &s.syntax.patterns_lua,
            user_lua: None,
        };
        buf.syntax.as_ref().map_or(0, |syn| {
            syn.spans(&buf.text, 0..buf.text.len_chars(), &s.syntax, &env)
                .len()
        })
    }

    #[test]
    fn runtime_dir_appearing_keeps_clean_buffers_highlighted() {
        let Some(mut f) = syntax_fx() else { return };
        let site = f._tmp.path().join("site");
        f.s.set_site_dir(site.clone());
        let p = f._tmp.path().join("proj/f.nt");
        std::fs::write(&p, "(if 1)").unwrap();
        f.do_(crate::core::action::Action::OpenFile {
            path: p,
            force: false,
        });
        f.s.update_syntax();
        let b = focused_buffer(&f.s, f.w);
        assert!(span_count(&f.s, b) > 0);
        // The runtime path changes (clearing the query cache) while the
        // buffer is clean.
        std::fs::create_dir_all(&site).unwrap();
        f.s.update_syntax();
        assert!(span_count(&f.s, b) > 0);
    }

    #[test]
    fn reload_config_inside_lua_defers_reparse() {
        let Some(mut f) = syntax_fx() else { return };
        let p = f._tmp.path().join("proj/f.nt");
        std::fs::write(&p, "(a)").unwrap();
        f.do_(crate::core::action::Action::OpenFile {
            path: p,
            force: false,
        });
        f.s.update_syntax();
        let b = focused_buffer(&f.s, f.w);
        // As under `neo.cmd("reload-config")`: custom predicates must not
        // run while Lua is active, so the reparse waits for `reconcile`.
        f.s.in_lua = true;
        f.s.reload_config(f.w);
        f.s.in_lua = false;
        assert!(f.s.buffer(b).unwrap().syntax.is_none());
        f.s.update_syntax();
        let syn = f.s.buffer(b).unwrap().syntax.as_ref().unwrap();
        assert!(!syn.dirty && !syn.layers.is_empty());
    }

    #[test]
    fn reload_config_reparses() {
        let Some(mut f) = syntax_fx() else { return };
        let p = f._tmp.path().join("proj/f.nt");
        std::fs::write(&p, "(a)").unwrap();
        f.do_(crate::core::action::Action::OpenFile {
            path: p,
            force: false,
        });
        f.s.update_syntax();
        let b = focused_buffer(&f.s, f.w);
        assert!(!f.s.buffer(b).unwrap().syntax.as_ref().unwrap().dirty);
        f.s.reload_config(f.w);
        let syn = f.s.buffer(b).unwrap().syntax.as_ref().unwrap();
        assert!(!syn.dirty && !syn.layers.is_empty());
    }

    /// An `Fx` with an (empty) site dir, `*.nt` mapped to `neotest` and the
    /// fixture queries on the runtime path, but no parser anywhere. `extra`
    /// is appended to `config.toml`. `None` without `cc`.
    fn install_fx(extra: &str) -> Option<(crate::core::action::tests::Fx, PathBuf)> {
        crate::test_support::fixture_runtime()?;
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest");
        let mut f = crate::core::action::tests::fx(80, 24);
        let cfg = f._tmp.path().join("cfg");
        let site = f._tmp.path().join("site");
        std::fs::create_dir_all(&cfg).unwrap();
        std::fs::create_dir_all(&site).unwrap();
        std::fs::write(
            cfg.join("config.toml"),
            format!(
                "runtimepath = [{:?}]\n{extra}\n[filetype.extension]\nnt = \"neotest\"\nnu = \"neounknown\"\n",
                fixture.display().to_string(),
            ),
        )
        .unwrap();
        f.s.set_site_dir(site.clone());
        f.s.load_config(cfg);
        assert!(f.s.config_errors().is_empty(), "{:?}", f.s.config_errors());
        Some((f, site))
    }

    fn open_nt(f: &mut crate::core::action::tests::Fx, name: &str) -> BufferId {
        let p = f._tmp.path().join("proj").join(name);
        std::fs::write(&p, "(if 1)").unwrap();
        f.do_(crate::core::action::Action::OpenFile {
            path: p,
            force: false,
        });
        focused_buffer(&f.s, f.w)
    }

    fn requested(s: &mut Session) -> Vec<String> {
        s.take_install_requests()
            .into_iter()
            .map(|r| r.lang)
            .collect()
    }

    fn install_fixture_parser(site: &Path) {
        let rt = crate::test_support::fixture_runtime().unwrap();
        std::fs::create_dir_all(site.join("parser")).unwrap();
        std::fs::copy(rt.join("parser/neotest.so"), site.join("parser/neotest.so")).unwrap();
    }

    #[test]
    fn installing_message_keeps_an_error() {
        let Some((mut f, _site)) = install_fx("") else {
            return;
        };
        f.s.set_message(f.w, "config: boom", true);
        open_nt(&mut f, "a.nt");
        f.s.update_syntax();
        assert_eq!(requested(&mut f.s), ["neotest"]);
        let m = f.message().unwrap();
        assert_eq!((m.text.as_str(), m.error), ("config: boom", true));
    }

    #[test]
    fn missing_parser_queues_one_install() {
        let Some((mut f, _site)) = install_fx("") else {
            return;
        };
        open_nt(&mut f, "a.nt");
        open_nt(&mut f, "b.nt");
        f.s.update_syntax();
        let reqs = f.s.take_install_requests();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].lang, "neotest");
        let m = f.message().unwrap();
        assert_eq!(m.text, "installing grammar neotest…");
        assert!(!m.error);
        // In flight: not queued again.
        f.s.update_syntax();
        assert!(requested(&mut f.s).is_empty());
    }

    #[test]
    fn install_request_carries_every_user_spec() {
        let Some((mut f, _site)) = install_fx(
            "[grammar.neotest]\nurl = \"https://example.invalid/n\"\nrequires = [\"base\"]\n\
             [grammar.base]\nurl = \"https://example.invalid/b\"\n",
        ) else {
            return;
        };
        open_nt(&mut f, "a.nt");
        f.s.update_syntax();
        let reqs = f.s.take_install_requests();
        assert_eq!(reqs.len(), 1);
        let names: Vec<&str> = reqs[0].specs.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(names, ["base", "neotest"]);
    }

    #[test]
    fn install_success_loads_and_highlights() {
        let Some((mut f, site)) = install_fx("") else {
            return;
        };
        let b = open_nt(&mut f, "a.nt");
        f.s.update_syntax();
        assert_eq!(requested(&mut f.s), ["neotest"]);
        assert!(
            f.s.buffer(b)
                .unwrap()
                .syntax
                .as_ref()
                .unwrap()
                .layers
                .is_empty()
        );
        install_fixture_parser(&site);
        f.s.install_finished("neotest", InstallOutcome::Installed);
        let m = f.message().unwrap();
        assert_eq!(m.text, "grammar neotest installed");
        assert!(!m.error);
        f.s.update_syntax();
        assert!(
            !f.s.buffer(b)
                .unwrap()
                .syntax
                .as_ref()
                .unwrap()
                .layers
                .is_empty()
        );
        assert!(span_count(&f.s, b) > 0);
        assert!(requested(&mut f.s).is_empty());
    }

    #[test]
    fn install_failure_not_retried_until_reload() {
        use crate::core::action::Action::*;
        let Some((mut f, _site)) = install_fx("") else {
            return;
        };
        open_nt(&mut f, "a.nt");
        f.s.update_syntax();
        assert_eq!(requested(&mut f.s), ["neotest"]);
        f.s.install_finished("neotest", InstallOutcome::Failed("git not found".into()));
        let m = f.message().unwrap();
        assert_eq!(m.text, "treesitter: install neotest failed: git not found");
        assert!(m.error);
        f.s.update_syntax();
        open_nt(&mut f, "b.nt");
        f.s.update_syntax();
        assert!(requested(&mut f.s).is_empty());
        f.do_(ReloadConfig);
        f.s.update_syntax();
        assert_eq!(requested(&mut f.s), ["neotest"]);
    }

    #[test]
    fn unknown_language_is_silent() {
        let Some((mut f, _site)) = install_fx("") else {
            return;
        };
        open_nt(&mut f, "a.nt");
        f.s.update_syntax();
        assert_eq!(requested(&mut f.s), ["neotest"]);
        assert_eq!(f.message().unwrap().text, "installing grammar neotest…");
        f.s.install_finished("neotest", InstallOutcome::Unknown);
        assert!(f.message().is_none(), "{:?}", f.message());
        open_nt(&mut f, "b.nt");
        f.s.update_syntax();
        assert!(requested(&mut f.s).is_empty());
    }

    #[test]
    fn unknown_keeps_an_unrelated_message() {
        let Some((mut f, _site)) = install_fx("") else {
            return;
        };
        open_nt(&mut f, "a.nt");
        f.s.update_syntax();
        assert_eq!(requested(&mut f.s), ["neotest"]);
        f.s.set_message(f.w, "written", false);
        f.s.install_finished("neotest", InstallOutcome::Unknown);
        assert_eq!(f.message().unwrap().text, "written");
    }

    #[test]
    fn missing_tool_reported_once_and_stops_auto_install() {
        use crate::core::action::Action::*;
        let Some((mut f, _site)) = install_fx("") else {
            return;
        };
        open_nt(&mut f, "a.nt");
        f.do_(SplitPane(crate::core::layout::Axis::Row));
        open_nt(&mut f, "b.nu");
        f.s.update_syntax();
        let mut langs = requested(&mut f.s);
        langs.sort();
        assert_eq!(langs, ["neotest", "neounknown"]);
        f.s.install_finished(
            "neotest",
            InstallOutcome::ToolMissing("git not found".into()),
        );
        let m = f.message().unwrap();
        assert_eq!(m.text, "treesitter: install neotest failed: git not found");
        assert!(m.error);
        // The second, still in flight, fails the same way: silent.
        f.s.install_finished(
            "neounknown",
            InstallOutcome::ToolMissing("git not found".into()),
        );
        assert_eq!(f.message().unwrap().text, m.text);
        // No language is auto-installed again until the config is read.
        open_nt(&mut f, "c.nt");
        f.s.update_syntax();
        assert!(requested(&mut f.s).is_empty());
        f.do_(ReloadConfig);
        f.s.update_syntax();
        let mut langs = requested(&mut f.s);
        langs.sort();
        assert_eq!(langs, ["neotest", "neounknown"]);
    }

    #[test]
    fn auto_install_off_queues_nothing() {
        let Some((mut f, _site)) = install_fx("auto_install = false") else {
            return;
        };
        open_nt(&mut f, "a.nt");
        f.s.update_syntax();
        assert!(requested(&mut f.s).is_empty());
        assert!(f.message().is_none_or(|m| !m.text.contains("installing")));
    }

    #[test]
    fn outdated_source_reinstalls() {
        let Some((mut f, site)) = install_fx("") else {
            return;
        };
        install_fixture_parser(&site);
        std::fs::create_dir_all(site.join("parser-info")).unwrap();
        std::fs::write(
            site.join("parser-info/neotest.source"),
            "nvim-treesitter@old",
        )
        .unwrap();
        let b = open_nt(&mut f, "a.nt");
        f.s.update_syntax();
        assert_eq!(requested(&mut f.s), ["neotest"]);
        // The outdated parser stays in use meanwhile.
        assert!(
            !f.s.buffer(b)
                .unwrap()
                .syntax
                .as_ref()
                .unwrap()
                .layers
                .is_empty()
        );
    }

    #[test]
    fn current_source_is_not_reinstalled() {
        let Some((mut f, site)) = install_fx("") else {
            return;
        };
        install_fixture_parser(&site);
        std::fs::create_dir_all(site.join("parser-info")).unwrap();
        let key = crate::install::source_key(
            None,
            crate::install::NVIM_TREESITTER_REV,
            crate::install::NVIM_TS_TEXTOBJECTS_REV,
        );
        std::fs::write(site.join("parser-info/neotest.source"), key).unwrap();
        open_nt(&mut f, "a.nt");
        f.s.update_syntax();
        assert!(requested(&mut f.s).is_empty());
    }

    #[test]
    fn parser_outside_site_is_never_replaced() {
        // The fixture parser on `runtimepath`, plus a stale site record.
        let Some(rt) = crate::test_support::fixture_runtime() else {
            return;
        };
        let Some((mut f, site)) = install_fx("") else {
            return;
        };
        let cfg = f._tmp.path().join("cfg");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest");
        std::fs::write(
            cfg.join("config.toml"),
            format!(
                "runtimepath = [{:?}, {:?}]\n[filetype.extension]\nnt = \"neotest\"\n",
                rt.display().to_string(),
                fixture.display().to_string(),
            ),
        )
        .unwrap();
        f.do_(crate::core::action::Action::ReloadConfig);
        std::fs::create_dir_all(site.join("parser-info")).unwrap();
        std::fs::write(
            site.join("parser-info/neotest.source"),
            "nvim-treesitter@old",
        )
        .unwrap();
        open_nt(&mut f, "a.nt");
        f.s.update_syntax();
        assert!(requested(&mut f.s).is_empty());
    }

    #[test]
    fn no_site_dir_queues_nothing() {
        let Some(mut f) = syntax_fx() else { return };
        let p = f._tmp.path().join("proj/a.rs");
        std::fs::write(&p, "fn main() {}").unwrap();
        f.do_(crate::core::action::Action::OpenFile {
            path: p,
            force: false,
        });
        f.s.update_syntax();
        assert!(requested(&mut f.s).is_empty());
    }

    #[test]
    fn switch_space_reuses_detached_and_transfers_layers() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (project(&tmp, "a"), project(&tmp, "b"));
        let mut s = Session::new("t");
        let wa = s.attach(&a, &Auto, 90, 30);
        let wb = s.attach(&b, &Auto, 80, 24);
        let sa = space_of(&s, wa);
        let sb = space_of(&s, wb);
        s.set_option(wb, "tab_width", "2").unwrap();
        s.detach(wb);

        s.set_overrides(
            wa,
            &[("scrolloff".into(), "9".into())],
            &[("cursorline".into(), "true".into())],
        );

        // No-op when switching to current space.
        assert_eq!(s.switch_space(wa, sa).unwrap(), wa);
        assert!(s.take_window_switches().is_empty());
        assert!(s.window(wa).unwrap().is_attached());

        let to = s.switch_space(wa, sb).unwrap();
        assert_eq!(to, wb);
        assert_eq!(s.take_window_switches(), [(wa, wb)]);
        assert!(!s.window(wa).unwrap().is_attached());
        let win_b = s.window(wb).unwrap();
        assert!(win_b.is_attached());
        assert_eq!((win_b.width, win_b.height), (90, 30));
        assert_eq!(win_b.options.scrolloff, 9);
        assert!(win_b.options.cursorline);
        // Preserves target window's own `:set` layer.
        assert_eq!(win_b.options.tab_width, 2);

        // Switching back reuses `wa`.
        let back = s.switch_space(wb, sa).unwrap();
        assert_eq!(back, wa);
        assert_eq!(s.take_window_switches(), [(wb, wa)]);
        assert!(s.window(wa).unwrap().is_attached());
        assert!(!s.window(wb).unwrap().is_attached());
    }

    #[test]
    fn switch_space_opens_fresh_window_when_target_is_occupied() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (project(&tmp, "a"), project(&tmp, "b"));
        let mut s = Session::new("t");
        let wa = s.attach(&a, &Auto, 80, 24);
        let wb = s.attach(&b, &Auto, 80, 24);
        let sb = space_of(&s, wb);

        let w_new = s.switch_space(wa, sb).unwrap();
        assert_ne!(w_new, wb);
        assert_ne!(w_new, wa);
        assert_eq!(space_of(&s, w_new), sb);
        assert!(s.window(wb).unwrap().is_attached());
        assert!(s.window(w_new).unwrap().is_attached());
        assert!(!s.window(wa).unwrap().is_attached());
        assert_eq!(
            s.switch_space(wa, SpaceId(999)).unwrap_err(),
            "no such space"
        );
    }

    #[test]
    fn open_space_and_switch_space_target_resolve_paths_and_names() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b) = (project(&tmp, "a"), project(&tmp, "b"));
        let plain = tmp.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        let sub = b.join("sub");
        std::fs::create_dir(&sub).unwrap();

        let mut s = Session::new("t");
        let w = s.attach(&a, &Auto, 80, 24);
        let sa = space_of(&s, w);

        // Open `b` via subdirectory `../b/sub` -> resolves project root `b`.
        let w2 = s.open_space(w, Path::new("../b/sub"), None).unwrap();
        let sb = space_of(&s, w2);
        assert_eq!(s.space(sb).unwrap().root, b.canonicalize().unwrap());

        // Opening again without name reuses existing space for `b`.
        let w2_again = s.open_space(w2, &b, None).unwrap();
        assert_eq!(w2_again, w2);

        // Open `plain` with explicit name.
        let w3 = s.open_space(w2, &plain, Some("notes")).unwrap();
        let sc = space_of(&s, w3);
        assert_eq!(s.space(sc).unwrap().name, "notes");

        // Error cases for open_space.
        assert!(s.open_space(w3, Path::new("missing"), None).is_err());
        assert_eq!(
            s.open_space(w3, &plain, Some("   ")).unwrap_err(),
            "space name cannot be empty"
        );

        // `:space` by name, numeric id, and path.
        let w4 = s.switch_space_target(w3, "a").unwrap();
        assert_eq!(space_of(&s, w4), sa);
        let w5 = s.switch_space_target(w4, &sb.0.to_string()).unwrap();
        assert_eq!(space_of(&s, w5), sb);
        let w6 = s.switch_space_target(w5, "../plain").unwrap();
        assert_eq!(space_of(&s, w6), sc);
        assert_eq!(
            s.switch_space_target(w6, "   ").unwrap_err(),
            "usage: :space <name-or-path>"
        );
        assert!(
            s.switch_space_target(w6, "no-such-space")
                .unwrap_err()
                .contains("no space or directory")
        );
    }

    #[test]
    fn delete_space_switches_current_to_mru_and_protects_unsaved_or_only() {
        let tmp = tempfile::tempdir().unwrap();
        let (a, b, c) = (project(&tmp, "a"), project(&tmp, "b"), project(&tmp, "c"));
        let fb = file(&b, "b.txt");
        let mut s = Session::new("t");
        let wa = s.attach(&a, &Auto, 80, 24);
        let wb = s.attach(&b, &Auto, 80, 24);
        let wc = s.attach(&c, &Auto, 80, 24);
        let (sa, sb, sc) = (space_of(&s, wa), space_of(&s, wb), space_of(&s, wc));

        // Open and dirty a file in `b`, then detach `b` and `c` (`c` detached after `b`).
        s.open_file(wb, &fb).unwrap();
        type_char(&mut s, wb, 'x');
        s.detach(wb);
        s.detach(wc);

        // Refuses deleting dirty space `b` without force.
        assert!(
            s.delete_space(wa, sb, false)
                .unwrap_err()
                .contains("unsaved changes: b.txt")
        );
        assert!(s.space(sb).is_some());

        // Force deletes non-current dirty space `b`, keeping `wa`.
        assert_eq!(s.delete_space(wa, sb, true).unwrap(), wa);
        assert!(s.space(sb).is_none());

        // Deleting current space `a` switches `wa` to MRU space `c` (`wc`) and closes `a`.
        let to = s.delete_space(wa, sa, false).unwrap();
        assert_eq!(to, wc);
        assert!(s.space(sa).is_none());
        assert!(s.window(wc).unwrap().is_attached());
        assert!(!s.is_finished());

        // Cannot delete the last remaining space.
        assert_eq!(
            s.delete_space(to, sc, false).unwrap_err(),
            "cannot close the only space"
        );
        assert!(s.space(sc).is_some());
        assert!(!s.is_finished());
    }

    #[test]
    fn open_from_terminal_panel_closes_panel_opens_file_and_keeps_shell() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = project(&tmp, "proj");
        let other = project(&tmp, "other");
        let f1 = file(&proj, "a.txt");
        let f2 = file(&other, "b.txt");
        let mut s = Session::new("t");
        let w = s.attach(&proj, &Auto, 80, 24);
        let sp = space_of(&s, w);
        let tiled = s.window(w).unwrap().focus;

        // Open a floating terminal panel and focus it in Insert mode.
        let tbuf = s.create_terminal(proj.clone(), None, None, 80, 12);
        let tpane = s.new_pane(tbuf);
        let panel_id = s.open_panel(
            w,
            PanelSpec {
                place: crate::core::layout::Place::Float {
                    width: crate::core::layout::Dim::Cells(40),
                    height: crate::core::layout::Dim::Cells(10),
                    row: None,
                    col: None,
                },
                border: false,
                title: None,
                input: None,
                tree: crate::core::layout::Tree::Pane(tpane),
            },
            tpane,
        );
        s.window_mut(w).unwrap().mode = Mode::Insert;

        // Opening a file from another project stays in the current space,
        // closes the panel, exits Insert mode, and keeps the shell alive.
        s.open_from_terminal(Some(tbuf), &other, &Auto, &[PathBuf::from("b.txt")])
            .unwrap();
        assert_eq!(space_of(&s, w), sp);
        assert!(
            s.window(w)
                .unwrap()
                .layout
                .panels()
                .iter()
                .all(|p| p.id != panel_id)
        );
        assert_eq!(s.window(w).unwrap().focus, tiled);
        assert_eq!(s.window(w).unwrap().mode, Mode::Normal);
        assert_eq!(
            s.buffer(s.focused_buffer(w)).unwrap().path.as_deref(),
            Some(f2.as_path())
        );
        assert!(s.buffer(tbuf).is_some());

        // Relative path resolves against the provided cwd.
        s.open_from_terminal(Some(tbuf), &proj, &Auto, &[PathBuf::from("a.txt")])
            .unwrap();
        assert_eq!(
            s.buffer(s.focused_buffer(w)).unwrap().path.as_deref(),
            Some(f1.as_path())
        );
        assert_eq!(space_of(&s, w), sp);
    }

    #[test]
    fn open_from_terminal_tiled_and_space_requests() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = project(&tmp, "proj");
        let other = project(&tmp, "other");
        let fa = file(&proj, "a.txt");
        let fb = file(&other, "b.txt");
        let mut s = Session::new("t");
        let w = s.attach(&proj, &Auto, 80, 24);
        let orig_space = space_of(&s, w);

        // Tiled terminal pane in Insert mode: file replaces it and exits Insert.
        let tbuf = s.open_terminal(w, None).unwrap();
        assert_eq!(s.window(w).unwrap().mode, Mode::Insert);
        s.open_from_terminal(Some(tbuf), &proj, &Auto, &[PathBuf::from("a.txt")])
            .unwrap();
        assert_eq!(space_of(&s, w), orig_space);
        assert_eq!(s.window(w).unwrap().mode, Mode::Normal);
        assert_eq!(
            s.buffer(s.focused_buffer(w)).unwrap().path.as_deref(),
            Some(fa.as_path())
        );
        assert!(s.buffer(tbuf).is_some());

        // `--space feat` creates/switches to space "feat" and opens file there.
        s.open_from_terminal(
            Some(tbuf),
            &other,
            &SpaceRequest::Named("feat".into()),
            &[PathBuf::from("b.txt")],
        )
        .unwrap();
        let switches = s.take_window_switches();
        assert_eq!(switches.len(), 1);
        let w2 = switches[0].1;
        assert_eq!(s.space(space_of(&s, w2)).unwrap().name, "feat");
        assert_eq!(
            s.buffer(s.focused_buffer(w2)).unwrap().path.as_deref(),
            Some(fb.as_path())
        );

        // `--new-space` creates a fresh space.
        s.open_from_terminal(Some(tbuf), &proj, &SpaceRequest::New, &[])
            .unwrap();
        let switches2 = s.take_window_switches();
        assert_eq!(switches2.len(), 1);
        let w3 = switches2[0].1;
        assert_ne!(space_of(&s, w3), orig_space);
        assert_ne!(space_of(&s, w3), space_of(&s, w2));

        // Empty session reports an error.
        let mut empty = Session::new("empty");
        assert_eq!(
            empty
                .open_from_terminal(None, &proj, &Auto, &[fa])
                .unwrap_err(),
            "no active window in neo session"
        );
    }
}
