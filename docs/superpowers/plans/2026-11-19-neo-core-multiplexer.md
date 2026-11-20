# neo Core Multiplexer (Plan 1) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build the first piece of the `neo` terminal editor: a long-lived session server that owns spaces, windows, layouts, panes, and buffers, plus thin terminal clients. Running `neo` in any terminal attaches to that server. Buffers are shown read-only.

**Architecture:** Works like tmux. One server process per named session owns all state in a single `Session` value and renders a cell grid for each window. Each client (one terminal = one window) forwards keys and resize events over a Unix socket and paints the cell diffs it gets back. Every state change goes through `Session::apply(window, Action)`. The server compares state after each event to decide which clients exit.

**Tech Stack:** Rust (edition 2024, rustc 1.100), ropey, crossterm, serde + postcard, clap (derive), unicode-segmentation, unicode-width, rustix, thiserror, anyhow; dev: tempfile. The server uses std threads and `std::sync::mpsc`, not tokio. Later plans (e.g. LSP) can feed the same event channel from their own runtime.

**Spec:** The user's request in this conversation plus the decisions below. Execution step 0 copies this file to `docs/superpowers/plans/2026-11-19-neo-core-multiplexer.md`.

## Context & Decisions

The user wants a Helix-like modal editor in Rust. It will have mlua/LuaJIT scripting, TOML then `init.lua` config, zed-style keymaps, layered options, tree-sitter, an LSP client, and builtin Lua plugins (statusline, pickers, file tree as item buffers). The user asked for the core panes/windows/layouts/spaces/sessions API first. That full spec covers about eight subsystems, so it is split into sequential plans:

1. **This plan:** core multiplexer and layout, read-only buffers.
2. Editing core: Helix selection model, normal/insert/extend modes, text-changing actions, undo, `:` command line.
3. Options (precedence: `:set` > cmdline > env > lua > toml) + `config.toml` + zed-style keymap parser (`"ctrl-S g"`).
4. mlua/LuaJIT runtime, `init.lua`, Lua API over `Session`/`Action`, builtin plugin loading.
5. Tree-sitter highlights/injections/textobjects (adds styles to `Cell`).
6. LSP client and formatting.
7. Item buffers: `/` incsearch and filter (picker, menu, file tree, multi-file buffer).

Decisions confirmed with the user:
- **Server renders.** Clients are thin.
- **Space selection:** project root = nearest ancestor containing `.git` (file or dir), otherwise cwd. `neo` joins the space with that root or creates one. `--space NAME` joins or creates by name. `--new-space` always creates.
- **Lifetime:** when a client disconnects (terminal closed), its window detaches and the server keeps running. The next `neo` that joins that space reattaches the most recently detached window, with its layout intact. Only explicit closes cascade: last pane → window, last window → space, last space or quit → session ends and the server exits.
- **Closing a space:** every client attached to that space exits cleanly. neo never kills the parent shell.
- **Buffers are session-global:** one buffer per normalized path. Each space records which buffers it has opened.
- **Named sessions:** `neo` uses session `default`, and `--session NAME` picks another. One server and one socket per session.
- **Plan 1 is core only.** No editing, cursor, config, Lua, statusline, or command line. A temporary hardcoded key table (Task 7) drives the actions until Plan 3 replaces it.

Vocabulary (used exactly in code): **Buffer** (text in memory, optional path) · **Pane** (shows one buffer) · **Layout** (pane arrangement in a window) · **Window** (one terminal client) · **Space** (project: windows + opened buffers + root) · **Session** (server holding spaces).

## Global Constraints

- Crate: a single package named `neo`, with `src/lib.rs` (library) and `src/main.rs` (binary). Edition 2024.
- Add dependencies with `cargo add` (latest versions): `ropey crossterm serde --features derive postcard --features use-std clap --features derive unicode-segmentation unicode-width rustix --features process,fs thiserror anyhow`; dev: `cargo add --dev tempfile`.
- Socket: `$XDG_RUNTIME_DIR/neo/<session>.sock`, falling back to `/tmp/neo-<uid>/<session>.sock`. The directory is created with mode `0700`. If it exists with a different owner or with group/other permission bits, refuse to use it.
- Server log: `$XDG_STATE_HOME/neo/<session>.log`, falling back to `~/.local/state/neo/<session>.log`. The server's stderr is appended there, and errors with no UI to show them go to stderr.
- Session names match `^[A-Za-z0-9_-]{1,64}$`.
- Wire format: a 4-byte little-endian `PROTOCOL_VERSION` exchange right after connecting, then frames of `u32` little-endian length + postcard body. Max frame 16 MiB. Bump `PROTOCOL_VERSION` whenever `ClientMsg`/`ServerMsg`/`Cell` change.
- Tab width is fixed at 4 (it becomes an option in Plan 3).
- Rendered text never passes C0 controls (except tab, which is expanded), DEL, or C1 controls to the terminal. They render as `�` (U+FFFD).
- `Axis::Row` = children laid out left→right (`vsplit`). `Axis::Column` = children laid out top→bottom (`hsplit`).
- Every test command is `cargo test` from the repo root. `cargo clippy --all-targets -- -D warnings` must pass at each commit.

## Review Focus

1. **Stale socket after a server crash.** The next `neo` must remove the dead socket and start a fresh server, not fail with "address in use". A live socket is never removed. (Task 7 test `bind_replaces_stale_socket`, `bind_refuses_live_socket`.)
2. **Binary rebuilt while an old server runs.** A protocol version mismatch must give a clear client error, not garbage or a hang. (Task 7 test `version_mismatch_rejected`.)
3. **Files containing terminal escape/control bytes.** They must render sanitized and never be written raw to the user's terminal. (Task 5 test `control_chars_sanitized`.)
4. **Tiny or zero-size terminals and deep splits.** No u16 underflow panic. (Task 2 test `rects_zero_area_no_panic`, Task 5 test `render_zero_size_window`.)
5. **Terminal closed or client killed mid-session.** The server keeps running, the window detaches, and a reattach restores the layout. (Task 7 test `disconnect_detaches_and_reattach_restores_layout`.)

## File Structure

```
Cargo.toml
src/main.rs            CLI (clap) → client::run or server mode
src/lib.rs             pub mod core, render, protocol, paths, server, client (each task adds its module line)
src/core/mod.rs        re-exports
src/core/ids.rs        BufferId, PaneId, WindowId, SpaceId
src/core/key.rs        Key, KeyCode, Modifiers (neo-owned, serializable)
src/core/buffer.rs     Buffer, OpenError
src/core/layout.rs     Rect, Axis, Direction, Layout tree
src/core/session.rs    Session, Space, Window, Pane, SpaceRequest, lifecycle
src/core/action.rs     Action, ActionError, Session::apply
src/render/mod.rs      Frame, render_window
src/render/grid.rs     Cell, Grid, CellUpdate, diff
src/paths.rs           session-name validation, socket/log paths, project_root, normalize_path
src/protocol.rs        PROTOCOL_VERSION, ClientMsg, ServerMsg, handshake, framing
src/server/mod.rs      Server::bind/run, event loop, reconcile
src/server/keys.rs     temporary hardcoded key → Action table
src/client.rs          terminal client, connect_or_spawn, painting
tests/multiplexer.rs   in-process server integration tests
tests/spawn.rs         binary spawns server end-to-end
```

---

## Tasks

### Task 0: Save plan

- [ ] Copy this file to `docs/superpowers/plans/2026-11-19-neo-core-multiplexer.md`. Commit it together with Task 1.

### Task 1: Scaffold, ids, keys, paths, Buffer

**Files:**
- Create: `Cargo.toml`, `.gitignore` (`/target`), `src/lib.rs`, `src/main.rs` (temporary `fn main() {}`), `src/core/{mod,ids,key,buffer}.rs`, `src/paths.rs`
- Test: inline `#[cfg(test)]` modules

**Interfaces:**
- Produces:
  - `ids.rs`: `pub struct BufferId(pub u64)`, `PaneId`, `WindowId`, `SpaceId`. All derive `Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize`. One `macro_rules!` defines all four.
  - `key.rs`: `pub struct Key { pub code: KeyCode, pub mods: Modifiers }`; `pub enum KeyCode { Char(char), Enter, Esc, Backspace, Tab, BackTab, Delete, Up, Down, Left, Right, Home, End, PageUp, PageDown, F(u8) }`; `pub struct Modifiers { pub ctrl: bool, pub alt: bool, pub shift: bool }` (Default). All `Copy, Eq, Hash, Debug, Serialize, Deserialize`. Constructors: `Key::char(c: char) -> Key`, `Key::ctrl(c: char) -> Key`. **Invariant:** a `Char` key never has `shift` set; shift is encoded as the uppercase char (`ctrl-S` = `Key::ctrl('S')`).
  - `buffer.rs`: `pub struct Buffer { pub id: BufferId, pub path: Option<PathBuf>, pub text: ropey::Rope }`; `Buffer::scratch(id) -> Buffer`; `Buffer::open(id, path: &Path) -> Result<Buffer, OpenError>` (path already normalized; a missing file gives an empty buffer with that path); `Buffer::line_count(&self) -> usize` (= `text.len_lines()`); `Buffer::line(&self, idx: usize) -> String` (without the trailing `\n` or `\r\n`; out of range gives `""`).
  - `#[derive(thiserror::Error, Debug)] pub enum OpenError { #[error("is a directory")] IsDirectory, #[error("not valid UTF-8")] InvalidUtf8, #[error(transparent)] Io(#[from] std::io::Error) }`
  - `paths.rs`: `validate_session_name(name: &str) -> Result<(), String>`; `runtime_dir_in(xdg_runtime: Option<&Path>, uid: u32) -> io::Result<PathBuf>` (creates the dir with 0700 and checks the owner and that `mode & 0o077 == 0`); `socket_path(session: &str) -> io::Result<PathBuf>` (reads env, calls `runtime_dir_in`); `log_path(session: &str) -> io::Result<PathBuf>` (creates the parent dir); `project_root(cwd: &Path) -> PathBuf`; `normalize_path(cwd: &Path, p: &Path) -> PathBuf` (absolute; `canonicalize` if it exists, else canonicalize the parent + file name, else a lexical absolute path).

- [ ] **Step 1: `cargo init --lib --name neo`, add deps per Global Constraints, create the module files, write the failing tests**

```rust
// buffer.rs
#[test] fn open_strips_line_endings() { /* file "a\r\nb\n" */ assert_eq!(buf.line(0), "a"); assert_eq!(buf.line(1), "b"); assert_eq!(buf.line(9), ""); }
#[test] fn open_missing_file_is_empty_with_path() { assert_eq!(buf.path.as_deref(), Some(p)); assert_eq!(buf.text.len_chars(), 0); }
#[test] fn open_directory_errors() { assert!(matches!(Buffer::open(id, dir), Err(OpenError::IsDirectory))); }
#[test] fn open_invalid_utf8_errors() { /* bytes [0xff,0xfe] */ assert!(matches!(r, Err(OpenError::InvalidUtf8))); }
// paths.rs
#[test] fn session_names() { assert!(validate_session_name("work_2-a").is_ok()); for bad in ["", "a/b", "..", "a b", &"x".repeat(65)] { assert!(validate_session_name(bad).is_err()); } }
#[test] fn runtime_dir_created_private() { let d = runtime_dir_in(Some(tmp), uid).unwrap(); assert_eq!(d, tmp.join("neo")); assert_eq!(mode(&d) & 0o777, 0o700); }
#[test] fn runtime_dir_rejects_group_writable() { /* pre-create tmp/neo with 0o770 */ assert!(runtime_dir_in(Some(tmp), uid).is_err()); }
#[test] fn project_root_finds_git_ancestor() { /* tmp/.git/, tmp/a/b */ assert_eq!(project_root(&tmp.join("a/b")), tmp); }
#[test] fn project_root_falls_back_to_cwd() { assert_eq!(project_root(&no_git_dir), no_git_dir); }
#[test] fn normalize_resolves_relative_and_symlink() { assert_eq!(normalize_path(&tmp, Path::new("./f.txt")), normalize_path(&tmp, &link_to_f)); }
#[test] fn normalize_nonexistent_is_absolute() { assert_eq!(normalize_path(&tmp_canon, Path::new("new.rs")), tmp_canon.join("new.rs")); }
```

- [ ] **Step 2:** `cargo test`. Expected: FAIL (unimplemented / compile errors).
- [ ] **Step 3:** Implement the interfaces above. Get uid via `rustix::process::getuid().as_raw()`. `Buffer::open` checks `metadata.is_dir()` first, maps `NotFound` to an empty buffer, and uses `String::from_utf8` failure → `InvalidUtf8`.
- [ ] **Step 4:** `cargo test && cargo clippy --all-targets -- -D warnings`. Expected: PASS.
- [ ] **Step 5:** `git add -A && git commit -m "feat: scaffold neo crate with ids, keys, paths, buffers"`

### Task 2: Layout tree

**Files:**
- Create: `src/core/layout.rs`

**Interfaces:**
- Consumes: `PaneId`.
- Produces:
  - `pub struct Rect { pub x: u16, pub y: u16, pub width: u16, pub height: u16 }` (Copy, Eq, Debug)
  - `pub enum Axis { Row, Column }`, `pub enum Direction { Left, Right, Up, Down }` (Copy, Eq, Debug, Serialize, Deserialize)
  - `pub struct Layout` (private `enum Node { Leaf(PaneId), Split { axis: Axis, children: Vec<Node> } }`, Clone, Debug)
  - `Layout::new(pane) -> Layout`
  - `Layout::split(&mut self, target: PaneId, new: PaneId, axis: Axis)`: if target's parent split has the same axis, insert `new` right after target. Otherwise replace the target leaf with `Split{axis, [target, new]}`.
  - `Layout::remove(&mut self, pane: PaneId) -> bool`: returns false (unchanged) when `pane` is the only leaf or is absent. Collapses any split left with one child into that child.
  - `Layout::panes(&self) -> Vec<PaneId>`: in-order (left→right, top→bottom).
  - `Layout::rects(&self, area: Rect) -> Vec<(PaneId, Rect)>`: one entry per pane, zero-size rects allowed.
  - `Layout::separators(&self, area: Rect) -> Vec<(Rect, Axis)>`: 1-column rects between `Row` children and 1-row rects between `Column` children, tagged with the parent split's axis.
  - `Layout::neighbor(&self, area: Rect, from: PaneId, dir: Direction) -> Option<PaneId>`

Size algorithm (pinned): for a split with `n` children along a span `S`, `avail = S.saturating_sub(n-1)`. Each child gets `avail / n`, and the first `avail % n` children get +1. One separator cell sits between consecutive children.

Neighbor algorithm (pinned): candidates are panes with non-zero rects lying wholly beyond `from`'s edge in `dir` whose perpendicular span overlaps `from`'s. Pick the minimum of `(gap along dir, |candidate.perp_start − from.perp_start|)`.

- [ ] **Step 1: Write failing tests**

```rust
const A: Rect = Rect { x: 0, y: 0, width: 81, height: 24 };
#[test] fn split_row_divides_width_with_separator() { l.split(p1, p2, Axis::Row); assert_eq!(l.rects(A), vec![(p1, Rect{x:0,y:0,width:40,height:24}), (p2, Rect{x:41,y:0,width:40,height:24})]); assert_eq!(l.separators(A), vec![(Rect{x:40,y:0,width:1,height:24}, Axis::Row)]); }
#[test] fn split_same_axis_flattens() { l.split(p1,p2,Row); l.split(p1,p3,Row); assert_eq!(l.panes(), vec![p1,p3,p2]); /* 3 children, widths 27,26,26 for width 81 */ }
#[test] fn split_cross_axis_nests() { l.split(p1,p2,Row); l.split(p2,p3,Column); assert_eq!(l.panes(), vec![p1,p2,p3]); assert_eq!(rect_of(p3), Rect{x:41,y:12,width:40,height:12}); }
#[test] fn remove_collapses_single_child_split() { /* after nest above */ assert!(l.remove(p3)); assert_eq!(l.rects(A).len(), 2); assert_eq!(rect_of(p2).height, 24); }
#[test] fn remove_last_pane_refused() { assert!(!Layout::new(p1).remove(p1)); }
#[test] fn neighbor_directions() { /* p1 | (p2 / p3) */ assert_eq!(l.neighbor(A,p1,Right), Some(p2)); assert_eq!(l.neighbor(A,p3,Left), Some(p1)); assert_eq!(l.neighbor(A,p2,Down), Some(p3)); assert_eq!(l.neighbor(A,p1,Left), None); }
#[test] fn rects_zero_area_no_panic() { for w in [0,1,2] { for h in [0,1] { /* 4-way Row split + nested Column */ let _ = l.rects(Rect{x:0,y:0,width:w,height:h}); let _ = l.separators(..); let _ = l.neighbor(.., p1, Right); } } }
```

- [ ] **Step 2:** `cargo test layout`. Expected: FAIL.
- [ ] **Step 3:** Implement with recursive helpers on `Node`. Use only saturating arithmetic.
- [ ] **Step 4:** `cargo test layout`. Expected: PASS. Clippy clean.
- [ ] **Step 5:** `git commit -am "feat: layout tree with splits, rects, neighbors"` (git add the new file first)

### Task 3: Session model and lifecycle

**Files:**
- Create: `src/core/session.rs`

**Interfaces:**
- Consumes: ids, `Buffer`, `OpenError`, `Layout`, `paths::project_root`.
- Produces:
  - `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub enum SpaceRequest { Auto, Named(String), New }`
  - `pub struct Space { pub id: SpaceId, pub name: String, pub root: PathBuf, pub windows: Vec<WindowId>, pub buffers: Vec<BufferId> }`
  - `pub struct Window { pub id: WindowId, pub space: SpaceId, pub layout: Layout, pub focus: PaneId, pub width: u16, pub height: u16, pub detached_at: Option<u64> }`. `Window::is_attached(&self) -> bool`.
  - `pub struct Pane { pub id: PaneId, pub buffer: BufferId, pub scroll: usize }`
  - `pub struct Session { pub name: String, /* private: BTreeMap arenas for spaces/windows/panes/buffers, next_id: u64, detach_seq: u64, finished: bool */ }`
  - `Session::new(name: impl Into<String>) -> Session`
  - `attach(&mut self, cwd: &Path, req: &SpaceRequest, width: u16, height: u16) -> WindowId`
  - `detach(&mut self, w: WindowId)`: sets `detached_at = Some(next detach_seq)`.
  - `resize(&mut self, w: WindowId, width: u16, height: u16)`
  - `open_file(&mut self, w: WindowId, path: &Path) -> Result<BufferId, OpenError>`
  - `close_window(&mut self, w: WindowId)`, `close_space(&mut self, s: SpaceId)`, `quit(&mut self)`, `is_finished(&self) -> bool`
  - Readers: `space(SpaceId) -> Option<&Space>`, `window(WindowId) -> Option<&Window>`, `pane(PaneId) -> Option<&Pane>`, `buffer(BufferId) -> Option<&Buffer>`, `spaces() -> impl Iterator<Item=&Space>`. Crate-private `window_mut`, `pane_mut`, `new_pane(buffer) -> PaneId` for `action.rs`.

Rules (pinned):
- **attach:** `root = project_root(cwd)`. `Auto` picks the space whose `root == root`. `Named(n)` picks the space named `n`. `New` always creates. A new space is named the root's file name (`"root"` for `/`), or `n` for `Named`, deduped as `name-2`, `name-3`… For `Named`, the root is still `project_root(cwd)`. In the chosen space, reattach the detached window with the highest `detached_at` (set `detached_at = None` and apply the new size). Otherwise create a window with one pane on a new scratch buffer, added to `space.buffers`.
- **open_file:** reuse an existing buffer whose `path == Some(path)`, otherwise `Buffer::open`. Set the focused pane's buffer and reset `scroll = 0`. Add the buffer to the space's `buffers` if absent. If the replaced buffer was a scratch buffer (no path) that no pane in the session still shows, drop it from the arena and from `space.buffers`.
- **close_window:** drop its panes and remove it from its space. If the space then has no windows → `close_space`.
- **close_space:** drop its windows (attached and detached) and their panes. Drop buffers that appear in no remaining space's `buffers`. If no spaces remain → `finished = true`.
- **quit:** `finished = true`.
- **is_finished:** returns `finished`. A fresh session with no spaces is **not** finished.

- [ ] **Step 1: Write failing tests** (tempdir fixtures; `cwd` = a tempdir containing `.git/`)

```rust
#[test] fn fresh_session_not_finished() { assert!(!Session::new("t").is_finished()); }
#[test] fn auto_attach_same_root_shares_space() { let w1 = s.attach(&root.join("sub"), &Auto, 80, 24); let w2 = s.attach(&root, &Auto, 80, 24); assert_ne!(w1, w2); assert_eq!(space_of(w1), space_of(w2)); assert_eq!(s.spaces().count(), 1); }
#[test] fn different_roots_make_different_spaces() { assert_ne!(space_of(w_a), space_of(w_b)); }
#[test] fn new_space_dedupes_name() { s.attach(&root,&Auto,..); let w = s.attach(&root,&New,..); assert_eq!(s.space(space_of(w)).unwrap().name, format!("{}-2", root_name)); }
#[test] fn named_space_joined_by_name() { let w1 = s.attach(&dir_a,&Named("x".into()),..); let w2 = s.attach(&dir_b,&Named("x".into()),..); assert_eq!(space_of(w1), space_of(w2)); }
#[test] fn detach_then_attach_reuses_window() { let w = s.attach(..); s.detach(w); let w2 = s.attach(&root,&Auto,100,30); assert_eq!(w, w2); assert_eq!(s.window(w).unwrap().width, 100); assert!(s.window(w).unwrap().is_attached()); }
#[test] fn open_file_dedupes_by_path_across_spaces() { let b1 = s.open_file(w_a, &p).unwrap(); let b2 = s.open_file(w_b, &p).unwrap(); assert_eq!(b1, b2); }
#[test] fn open_file_drops_replaced_scratch() { let scratch = focused_buffer(w); s.open_file(w,&p).unwrap(); assert!(s.buffer(scratch).is_none()); }
#[test] fn open_file_error_leaves_pane_unchanged() { let before = focused_buffer(w); assert!(s.open_file(w, &dir).is_err()); assert_eq!(focused_buffer(w), before); }
#[test] fn closing_last_window_closes_space_and_finishes() { s.close_window(w); assert_eq!(s.spaces().count(), 0); assert!(s.is_finished()); }
#[test] fn close_space_removes_detached_windows_and_unshared_buffers() { /* w1 attached, w2 detached in space A; shared buffer also opened in space B */ s.close_space(a); assert!(s.window(w1).is_none() && s.window(w2).is_none()); assert!(s.buffer(shared).is_some()); assert!(s.buffer(only_a).is_none()); assert!(!s.is_finished()); }
```

- [ ] **Step 2:** `cargo test session`. Expected: FAIL.
- [ ] **Step 3:** Implement per the rules. Ids come from one shared `next_id` counter.
- [ ] **Step 4:** `cargo test session`. Expected: PASS. Clippy clean.
- [ ] **Step 5:** `git add -A && git commit -m "feat: session model with spaces, windows, panes, buffer lifecycle"`

### Task 4: Actions

**Files:**
- Create: `src/core/action.rs`

**Interfaces:**
- Consumes: Task 2 `Layout`/`Axis`/`Direction`/`Rect`, Task 3 `Session` (including crate-private mutators).
- Produces:
  - `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub enum Action { SplitPane(Axis), ClosePane, FocusPane(Direction), ScrollLines(isize), ScrollHalfPage { down: bool }, OpenFile(PathBuf), CloseWindow, CloseSpace, QuitSession }`
  - `#[derive(thiserror::Error, Debug)] pub enum ActionError { #[error("no such window")] NoSuchWindow, #[error("open failed: {0}")] Open(#[from] OpenError) }`
  - `impl Session { pub fn apply(&mut self, w: WindowId, action: Action) -> Result<(), ActionError> }`
  - `impl Window { pub fn area(&self) -> Rect }` (`Rect{0,0,width,height}`)

Semantics (pinned):
- `SplitPane(axis)`: the new pane copies the focused pane's buffer and scroll, then `layout.split(focus, new, axis)`, and focus moves to the new pane.
- `ClosePane`: if it is the only pane → `close_window`. Otherwise remove it, and focus moves to the pane that preceded it in the old `panes()` order (or the new first pane if it was first).
- `FocusPane(dir)`: `layout.neighbor(area, focus, dir)`. None → Ok no-op.
- `ScrollLines(n)`: `scroll = clamp(scroll + n, 0, line_count − 1)`.
- `ScrollHalfPage{down}`: `n = max(1, focused_rect.height / 2)`, negated when `!down`.
- `OpenFile(p)`: `open_file` (p must already be normalized).
- `CloseWindow` / `CloseSpace` (the window's space) / `QuitSession`: delegate to the Task 3 methods.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn split_focuses_new_pane_same_buffer() { s.apply(w, SplitPane(Axis::Row)).unwrap(); let win = s.window(w).unwrap(); assert_eq!(win.layout.panes().len(), 2); assert_ne!(win.focus, old_focus); assert_eq!(buffer_of(win.focus), buffer_of(old_focus)); }
#[test] fn close_pane_refocuses_previous() { /* panes [p1,p2,p3], focus p3 */ s.apply(w, ClosePane).unwrap(); assert_eq!(focus(w), p2); }
#[test] fn close_last_pane_closes_window() { s.apply(w, ClosePane).unwrap(); assert!(s.window(w).is_none()); }
#[test] fn focus_moves_by_direction() { s.apply(w, SplitPane(Row)).unwrap(); s.apply(w, FocusPane(Left)).unwrap(); assert_eq!(focus(w), p1); s.apply(w, FocusPane(Left)).unwrap(); assert_eq!(focus(w), p1); }
#[test] fn scroll_clamps() { /* 10-line file "0\n..9" (no trailing newline) */ s.apply(w, ScrollLines(-5)).unwrap(); assert_eq!(scroll(w), 0); s.apply(w, ScrollLines(100)).unwrap(); assert_eq!(scroll(w), 9); }
#[test] fn half_page_uses_pane_height() { /* window 80x21, 100-line buffer */ s.apply(w, ScrollHalfPage{down:true}).unwrap(); assert_eq!(scroll(w), 10); }
#[test] fn close_space_via_action_removes_sibling_windows() { s.apply(w1, CloseSpace).unwrap(); assert!(s.window(w2).is_none()); }
#[test] fn apply_unknown_window_errors() { assert!(matches!(s.apply(WindowId(999), ClosePane), Err(ActionError::NoSuchWindow))); }
```

- [ ] **Step 2:** `cargo test action`. Expected: FAIL.
- [ ] **Step 3:** Implement `apply`.
- [ ] **Step 4:** `cargo test action`. Expected: PASS. Clippy clean.
- [ ] **Step 5:** `git add -A && git commit -m "feat: action dispatch for panes, scrolling, lifecycle"`

### Task 5: Grid and window rendering

**Files:**
- Create: `src/render/mod.rs`, `src/render/grid.rs`

**Interfaces:**
- Consumes: `Session` readers, `Window::area`, `Layout::rects/separators`, `Buffer::line/line_count`.
- Produces:
  - `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct Cell { pub symbol: String }`: `""` marks the continuation cell to the right of a wide grapheme.
  - `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct CellUpdate { pub x: u16, pub y: u16, pub cell: Cell }`
  - `pub struct Grid { pub width: u16, pub height: u16, /* cells: Vec<Cell> */ }`. Methods: `Grid::new(w, h)` (all `" "`), `get(&self, x, y) -> &Cell`, `put_line(&mut self, x: u16, y: u16, max_width: u16, text: &str)`, `set(&mut self, x, y, symbol: &str)`, `diff(&self, prev: &Grid) -> Vec<CellUpdate>` (every cell when sizes differ), `lines(&self) -> Vec<String>` (rows joined, skipping `""` cells; for tests).
  - `pub struct Frame { pub grid: Grid, pub cursor: Option<(u16, u16)> }`
  - `pub fn render_window(session: &Session, w: WindowId) -> Frame`

`put_line` rules (pinned): iterate graphemes (unicode-segmentation). A tab advances to the next multiple of 4 *relative to x* with spaces. A grapheme containing any char in `'\0'..='\x1f'`, `'\x7f'`, or `'\u{80}'..='\u{9f}'` renders as `"�"` with width 1. Width = `unicode_width::UnicodeWidthStr::width(g).max(1)`. A grapheme that would cross `max_width` fills the remaining columns with `" "` and stops.

`render_window` (pinned): a blank grid of the window size. Each pane rect with non-zero area draws buffer lines `scroll..` one per row. Separators use `│` for `Axis::Row` and `─` for `Axis::Column`. `cursor = Some((rect.x, rect.y))` of the focused pane (None if zero-area). The terminal cursor is the focus indicator until Plan 2 adds selections.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn renders_buffer_lines_from_scroll() { /* 10x3 window, file "a\nb\nc\nd", scroll 1 */ assert_eq!(frame.grid.lines(), vec!["b         ","c         ","d         "]); assert_eq!(frame.cursor, Some((0,0))); }
#[test] fn row_split_draws_separator() { /* 5x2, vsplit, buffer "xy" */ assert_eq!(frame.grid.lines(), vec!["xy│xy", "  │  "]); assert_eq!(frame.cursor, Some((3,0))); }
#[test] fn column_split_draws_separator() { /* 3x3, hsplit */ assert_eq!(frame.grid.lines()[1], "───"); }
#[test] fn tabs_expand_to_four() { g.put_line(0,0,8,"\tx"); assert_eq!(g.lines()[0], "    x   "); }
#[test] fn control_chars_sanitized() { g.put_line(0,0,6,"a\x1b[2Jb"); assert_eq!(g.lines()[0], "a�[2Jb"); assert!(all_symbols(&g).all(|s| !s.chars().any(|c| c.is_control()))); }
#[test] fn wide_char_truncated_at_edge() { g.put_line(0,0,3,"ab界"); assert_eq!(g.lines()[0], "ab "); }
#[test] fn wide_char_has_continuation() { g.put_line(0,0,4,"界x"); assert_eq!(g.get(1,0).symbol, ""); assert_eq!(g.lines()[0], "界x "); }
#[test] fn diff_reports_only_changes() { let mut b = a.clone(); b.set(2,1,"z"); assert_eq!(b.diff(&a), vec![CellUpdate{x:2,y:1,cell:Cell{symbol:"z".into()}}]); }
#[test] fn diff_size_change_is_full() { assert_eq!(Grid::new(3,2).diff(&Grid::new(2,2)).len(), 6); }
#[test] fn render_zero_size_window() { for (w,h) in [(0,0),(1,1),(2,1)] { /* resize, 3 splits */ let f = render_window(&s, win); assert_eq!(f.grid.width, w); } }
```

- [ ] **Step 2:** `cargo test render`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `cargo test render`. Expected: PASS. Clippy clean.
- [ ] **Step 5:** `git add -A && git commit -m "feat: grid rendering with diffing and sanitized text"`

### Task 6: Protocol

**Files:**
- Create: `src/protocol.rs`

**Interfaces:**
- Consumes: `Key`, `SpaceRequest`, `CellUpdate`.
- Produces:
  - `pub const PROTOCOL_VERSION: u32 = 1;` (doc comment: bump on any wire-type change)
  - `pub const MAX_FRAME: u32 = 16 * 1024 * 1024;`
  - `#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)] pub enum ClientMsg { Hello { cwd: PathBuf, space: SpaceRequest, files: Vec<PathBuf>, width: u16, height: u16 }, Key(Key), Resize { width: u16, height: u16 } }`. `files` are absolute (normalized by the client with `normalize_path`).
  - `#[derive(..)] pub enum ServerMsg { Draw { clear: bool, cells: Vec<CellUpdate>, cursor: Option<(u16, u16)> }, Exit { error: Option<String> } }`
  - `pub fn handshake(stream: &mut (impl Read + Write)) -> io::Result<()>`: writes our version, reads the peer's. A mismatch gives `io::ErrorKind::InvalidData` with the message `"protocol mismatch: peer {peer}, ours {PROTOCOL_VERSION}; quit the running neo session and retry"`.
  - `pub fn write_msg<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()>`
  - `pub fn read_msg<T: DeserializeOwned>(r: &mut impl Read) -> io::Result<Option<T>>`: `Ok(None)` on clean EOF before a length prefix. A length > `MAX_FRAME` or a decode error gives `InvalidData`.

- [ ] **Step 1: Write failing tests** (using `UnixStream::pair()` and `Cursor`)

```rust
#[test] fn roundtrip_messages() { write_msg(&mut buf, &ClientMsg::Key(Key::ctrl('w'))).unwrap(); assert_eq!(read_msg::<ClientMsg>(&mut cur).unwrap(), Some(ClientMsg::Key(Key::ctrl('w')))); }
#[test] fn clean_eof_is_none() { assert_eq!(read_msg::<ClientMsg>(&mut Cursor::new(vec![])).unwrap(), None); }
#[test] fn oversize_frame_rejected() { /* prefix (MAX_FRAME+1).to_le_bytes() */ assert_eq!(err.kind(), ErrorKind::InvalidData); }
#[test] fn garbage_body_rejected() { /* prefix 3, body [0xff;3] */ assert_eq!(err.kind(), ErrorKind::InvalidData); }
#[test] fn handshake_matching_ok() { /* both ends of pair in two threads */ assert!(a.is_ok() && b.is_ok()); }
#[test] fn handshake_mismatch_errors() { /* peer writes 999u32 */ assert!(err.to_string().contains("protocol mismatch")); }
```

- [ ] **Step 2:** `cargo test protocol`. Expected: FAIL.
- [ ] **Step 3:** Implement with `postcard::to_stdvec` / `postcard::from_bytes`.
- [ ] **Step 4:** `cargo test protocol`. Expected: PASS. Clippy clean.
- [ ] **Step 5:** `git add -A && git commit -m "feat: wire protocol with handshake and framing"`

### Task 7: Server and temporary key table

**Files:**
- Create: `src/server/mod.rs`, `src/server/keys.rs`
- Test: `tests/multiplexer.rs` (plus inline unit tests in `keys.rs`)

**Interfaces:**
- Consumes: `Session` (attach/detach/resize/apply/is_finished/window), `render_window`, `Grid::diff`, protocol (all of Task 6).
- Produces:
  - `pub struct Server` with `Server::bind(socket: &Path, session_name: &str) -> io::Result<Server>` and `Server::run(self) -> io::Result<()>` (returns after the session finishes, once every client has been sent `Exit` and the socket file is removed).
  - `keys.rs`: `#[derive(Default)] pub struct KeyState { pending: Option<Key> }`, `pub fn translate(state: &mut KeyState, key: Key) -> Option<Action>`

**bind (pinned):** if `socket` exists, try `UnixStream::connect`. If that succeeds, return `AddrInUse` (a live server; never remove it). If it fails, remove the stale file. Then `UnixListener::bind`. Callers of `--server` treat `AddrInUse` as a quiet exit(0), which covers two `neo`s launched at once.

**run (pinned):** an accept thread, plus per client a reader thread (does `handshake`, then `read_msg` loop) and a writer thread (`mpsc::Receiver<ServerMsg>` → `write_msg`). All send `enum Event { Connected(ClientId, Sender<ServerMsg>), Msg(ClientId, ClientMsg), Gone(ClientId) }` to one channel. The main loop owns `Session` and `HashMap<ClientId, Client { window: Option<WindowId>, tx, last: Option<Grid>, keys: KeyState }>`. A handshake failure closes only that connection.
- `Hello`: `attach`, then `apply(OpenFile(f))` for each file. Errors go to `eprintln!` (log) and don't abort the attach. Set `last = None`.
- `Key` → `translate`, then `apply`. Errors → `eprintln!`.
- `Resize` → `resize`, set `last = None`.
- `Gone` → `detach(window)` if the window still exists, then drop the client.
- **After every event, reconcile:** (1) if `is_finished()`: send `Exit{error:None}` to all clients, drop the senders, join the writers, remove the socket, return. (2) For each client whose window no longer exists: send `Exit{error:None}` and drop it. (3) For each remaining client: `render_window`, then send `Draw{clear: last.is_none(), cells: diff against last (or full), cursor}` only if the cells changed or `clear`. Store `last`.

**Temporary key table (pinned; replaced in Plan 3):** `j`/`Down` → `ScrollLines(1)`; `k`/`Up` → `ScrollLines(-1)`; `ctrl-d`/`ctrl-u` → `ScrollHalfPage{down: true/false}`. `ctrl-w` sets the pending prefix, and the next key maps as: `v` → `SplitPane(Row)`, `s` → `SplitPane(Column)`, `h/j/k/l` → `FocusPane(Left/Down/Up/Right)`, `q` → `ClosePane`, `Q` → `CloseWindow`, `X` → `CloseSpace`, `Z` → `QuitSession`. Any other second key clears the prefix and returns None.

- [ ] **Step 1: Write failing tests**

`keys.rs` unit tests:
```rust
#[test] fn prefix_sequence() { assert_eq!(translate(&mut st, Key::ctrl('w')), None); assert_eq!(translate(&mut st, Key::char('v')), Some(Action::SplitPane(Axis::Row))); assert_eq!(translate(&mut st, Key::char('j')), Some(Action::ScrollLines(1))); }
#[test] fn unknown_second_key_cancels_prefix() { translate(&mut st, Key::ctrl('w')); assert_eq!(translate(&mut st, Key::char('?')), None); assert_eq!(translate(&mut st, Key::char('k')), Some(Action::ScrollLines(-1))); }
```

`tests/multiplexer.rs`: the helper `start(dir) -> PathBuf` binds a `Server` on `dir/s.sock` and runs it in a thread. The helper `TestClient::connect(sock, cwd, SpaceRequest, files)` does handshake + Hello (80×24) with `send_key(Key)` and `recv() -> ServerMsg` (5 s read timeout). `expect_draw()` returns the accumulated cells applied to a local `Grid`.
```rust
#[test] fn first_message_is_full_clear_draw() { assert!(matches!(c.recv(), ServerMsg::Draw{clear:true, ..})); }
#[test] fn close_space_exits_all_clients_in_space_only() { /* c1,c2 Auto in proj_a; c3 in proj_b */ c1.send_key(ctrl w); c1.send_key(char 'X'); for c in [&mut c1,&mut c2] { assert!(c.recv_until_exit().is_ok()); } c3.send_key(char 'j'); assert!(matches!(c3.recv(), ServerMsg::Draw{..}) || c3.still_open()); }
#[test] fn quit_session_exits_everyone_and_removes_socket() { c1.send(ctrl w, 'Z'); /* c1 and c2 get Exit */ server_thread.join().unwrap().unwrap(); assert!(!sock.exists()); }
#[test] fn disconnect_detaches_and_reattach_restores_layout() { c1.send(ctrl w, 'v'); c1.expect_draw(); drop(c1); let mut c2 = TestClient::connect(.., Auto, ..); let g = c2.expect_draw(); assert!(g.lines()[0].contains('│')); }
#[test] fn open_file_from_hello() { /* file "hello" */ assert!(c.expect_draw().lines()[0].starts_with("hello")); }
#[test] fn version_mismatch_rejected() { /* raw stream writes 999u32 LE, reads server's u32 */ assert_eq!(server_version, PROTOCOL_VERSION); /* the connection then closes: read returns 0 */ /* the server still accepts a good client afterwards */ }
#[test] fn bind_replaces_stale_socket() { /* bind a std UnixListener at sock, drop it (file remains) */ assert!(Server::bind(&sock, "t").is_ok()); }
#[test] fn bind_refuses_live_socket() { let _live = start(dir); assert_eq!(Server::bind(&sock, "t").err().unwrap().kind(), ErrorKind::AddrInUse); assert!(sock.exists()); }
```

- [ ] **Step 2:** `cargo test --test multiplexer && cargo test keys`. Expected: FAIL.
- [ ] **Step 3:** Implement `keys.rs`, then `server/mod.rs`.
- [ ] **Step 4:** `cargo test`. Expected: all PASS. Clippy clean.
- [ ] **Step 5:** `git add -A && git commit -m "feat: session server with multi-client attach and reconcile"`

### Task 8: Terminal client and CLI

**Files:**
- Create: `src/client.rs`
- Modify: `src/main.rs`
- Test: inline unit tests in `client.rs`; `tests/spawn.rs`

**Interfaces:**
- Consumes: `paths::{validate_session_name, socket_path, log_path, normalize_path}`, protocol, `Server`, `Key`.
- Produces:
  - `main.rs`: `#[derive(clap::Parser)] struct Cli { files: Vec<PathBuf>, #[arg(long, default_value = "default")] session: String, #[arg(long, conflicts_with = "new_space")] space: Option<String>, #[arg(long)] new_space: bool, #[arg(long, hide = true)] server: bool }`. With `--server`: `Server::bind(socket_path)`; `AddrInUse` → exit 0; otherwise `run`. Without it: `client::run`. Validate the session name first (error → stderr, exit 2).
  - `pub struct ClientArgs { pub session: String, pub space: SpaceRequest, pub files: Vec<PathBuf> }`
  - `pub fn run(args: ClientArgs) -> anyhow::Result<()>`
  - `pub fn connect_or_spawn(session: &str, socket: &Path) -> anyhow::Result<UnixStream>`: try connect. On failure, spawn `current_exe() --server --session <s>` with stdin/stdout null, stderr appended to `log_path`, and `pre_exec` calling `rustix::process::setsid()`. Poll connect every 25 ms for up to 2 s. On timeout, error `"neo server failed to start; see <log path>"`.
  - `pub(crate) fn key_from_crossterm(ev: crossterm::event::KeyEvent) -> Option<Key>`: `Press`/`Repeat` only. For `Char`, drop `SHIFT` (the char is already uppercase). Unmapped codes → None.

**run (pinned):** `connect_or_spawn`, then `handshake`. Errors print to stderr *before* the terminal is touched. Send Hello with the cwd, files normalized against the cwd, and `crossterm::terminal::size()`. Enter raw mode + alternate screen through a guard whose `Drop` restores the terminal. Install a panic hook that restores the terminal before the default hook runs. An input thread loops on `crossterm::event::read()` → `ClientMsg::Key`/`Resize`. The main thread loops on `read_msg::<ServerMsg>`: `Draw` → (`clear` → `Clear(All)`), `MoveTo`+`Print` for each non-`""` cell, show/hide + move the cursor, flush. `Exit{error}` → restore, print the error if any, return. EOF or read error → restore, `"lost connection to neo server"`.

- [ ] **Step 1: Write failing tests**

```rust
// client.rs
#[test] fn shifted_char_normalized() { let ev = KeyEvent::new(KeyCode::Char('Q'), KeyModifiers::SHIFT); assert_eq!(key_from_crossterm(ev), Some(Key::char('Q'))); }
#[test] fn ctrl_shift_char() { let ev = KeyEvent::new(KeyCode::Char('S'), KeyModifiers::CONTROL | KeyModifiers::SHIFT); assert_eq!(key_from_crossterm(ev), Some(Key::ctrl('S'))); }
#[test] fn release_ignored() { /* kind = Release */ assert_eq!(key_from_crossterm(ev), None); }
// tests/spawn.rs: env!("CARGO_BIN_EXE_neo"); XDG_RUNTIME_DIR and XDG_STATE_HOME = tempdirs, passed via Command::env, never set_var
#[test] fn binary_server_mode_serves_and_quits() { /* spawn `neo --server --session t`; poll for socket; connect+handshake+Hello; recv Draw; send ctrl-w Z; recv Exit; child.wait() success; socket gone */ }
#[test] fn second_server_exits_quietly() { /* with first running, `neo --server --session t` exits 0 promptly */ }
#[test] fn bad_session_name_exits_2() { assert_eq!(Command::new(bin).args(["--session","a/b"]).status().unwrap().code(), Some(2)); }
```

- [ ] **Step 2:** `cargo test`. Expected: the new tests FAIL.
- [ ] **Step 3:** Implement `client.rs` and `main.rs`.
- [ ] **Step 4:** `cargo test && cargo clippy --all-targets -- -D warnings`. Expected: PASS.
- [ ] **Step 5:** Manual end-to-end check (see Verification). Then `git add -A && git commit -m "feat: terminal client with auto-spawned session server"`

---

## Verification (end-to-end, after Task 8)

`cargo build`, then in a git repo `~/p/a` and a non-repo dir `~/p/b`:
1. Terminal 1 in `~/p/a`: `target/debug/neo Cargo.toml`. The file shows. `j`/`k`/`ctrl-d`/`ctrl-u` scroll. `ctrl-w v`, `ctrl-w s`, and `ctrl-w h/j/k/l` move the terminal cursor between panes. `ctrl-w q` closes a pane.
2. Terminal 2 in `~/p/a/src`: `neo` joins the same space (shared root) as a second window with its own layout.
3. Terminal 3 in `~/p/b`: `neo` → a different space.
4. Close terminal 2's emulator window, then run `neo` again in `~/p/a`: the previous layout is restored.
5. In terminal 1, `ctrl-w X`: terminals 1 and 2 exit to their shells, and terminal 3 is unaffected.
6. In terminal 3, `ctrl-w Z`: it exits, the server process is gone (`pgrep -f 'neo --server'` is empty), and the socket is removed.
7. `kill -9` a running server, then run `neo`: a fresh server starts (stale socket replaced).
8. `printf 'a\x1b[2Jb\n' > /tmp/esc.txt; neo /tmp/esc.txt`: it shows `a�[2Jb` and the screen is not cleared.
9. Resize a terminal window: it redraws correctly. Shrink to 1 column: no crash (check the log at `~/.local/state/neo/default.log`).

## Execution

Recommended: **subagent-driven** (superpowers:subagent-driven-development). The 8 tasks chain through exact interfaces (Session → apply → render → protocol → server → client), and a mistake in the session/lifecycle rules would carry into every later plan. A reviewer after each task catches that early. The alternative is **native** (superpowers:executing-plans): I implement every task in this session and one reviewer checks the whole branch at the end, which is cheaper.

## Known omissions (deferred, intentional)
- Pane resizing/weights, swapping, zoom: later layout follow-up.
- Errors (e.g. a file failing to open) go only to the server log until a message area exists (Plan 2 command line / Plan 4 statusline).
- No cursor, selections, editing, or `:` commands (Plan 2). Keys are hardcoded (Plan 3). No styles in `Cell` (Plan 5).

