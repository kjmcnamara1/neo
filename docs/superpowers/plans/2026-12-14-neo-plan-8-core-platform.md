# neo Phase 0 + Plan 8: Core Platform & Session Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Wire everything from `~/.config/nvim` that already works in `neo` today (Phase 0), and build the foundational platform primitives (Plan 8: checklist items `1.1`–`1.12`) that unlock the rest of the parity roadmap: system clipboard (`+`/`*` with `yank_only`), `expandtab`/`shiftround`/`sidescrolloff`, buffer-local & filetype options, Lua autocmds + undoable edit API, async jobs + icon lookup, LuaLS stubs, external file auto-reload, save QoL (`++p`, `--no-format`, `:enew`, `autowrite`, `confirm`), `:suda-write`/`:suda-read`, persistent last cursor positions, and persistent undo history.

**Architecture:** Rust owns every core buffer/window/session invariant, pure edit primitive, protocol change, and background I/O thread (`Event::Job`, disk metadata checks, undo persistence). Lua gets clean composable hooks (`neo.bo`, `neo.on`, `neo.job`, `neo.icons`, `neo.replace_selections`, `neo.buf.edit`, secret `neo.prompt`) so workflows like `vim-suda` and save prompts sit in `runtime/lua/neo/` without bloating core.

**Tech Stack:** Rust (edition 2024) + LuaJIT (`mlua`), zero new Cargo dependencies.

**Roadmap:** `docs/superpowers/plans/2026-12-14-neo-nvim-parity-roadmap.md`

---

## Context & Decisions

- **Protocol bump (8 → 9):** Batched in Task 1 for `ServerMsg::ClipboardSet { primary, text }`. `wire_format_snapshot` in `src/protocol.rs` must be updated once for Plan 8.
- **Buffer-local vs window options:** `OptionsLayer` stays the shared schema across built-in defaults → `config.toml` → `init.lua` → `[filetype.options.<lang>]` → `Buffer.options` (`neo.bo`) → per-window env/cli/`:set`. Adding `String` / enum option fields (`clipboard`, `commentstring`) requires splitting `Options::get` or adding typed accessors (`get_str`, `get_bool`, `get_usize`) while keeping `OptionsLayer::set` / `:set` uniform.
- **Undo & cursor persistence paths stay hermetic:** `Session::new` never touches XDG paths; `main.rs` wires `state_dir()` (`undo/` and `positions.json`) onto `Session` alongside `Server::persist_to`, so `cargo test` stays isolated in tempdirs.
- **No external base64 crate:** Task 1 uses a small 25-line base64 encoder in `src/clipboard.rs` for OSC 52.
- **Re-entrancy & async safety:** `neo.on` autocmds respect `Session.in_lua` (or emit safely outside nested `with_host` borrows, queueing nested events or running after the current host exits) and isolate errors (`lua: autocmd <event>: <err>`). `neo.job` mirrors the `finder`/`git` thread-spawn + `Event` pattern in `src/server/mod.rs`.

---

## Tasks

### Task 0: Phase 0 — `~/.config/neo/` Config Port (`0.1`–`0.5`)

Wire everything from `~/.config/nvim` that `neo` already supports natively without modifying Rust source code.

- [ ] **0.1 (`init.lua` textobjects):** Port the `mini.ai` custom textobject specs (`o`, `A`, `m`, `c`, `C`, `Q`, `t`, `e`, `i`, `d`, `l`, `N`, `B`, `f`, `F`) from `~/.config/nvim/lua/plugins/cursor.lua` into `~/.config/neo/init.lua` using `require("neo.textobjects")` and `require("neo.textobjects.extra")`.
- [ ] **0.2 (`queries/` + predicate):** Copy `~/.config/nvim/after/queries/python/{highlights,injections}.scm`, `toml/injections.scm`, and `xonsh/highlights.scm` into `~/.config/neo/queries/`. Register `neo.api.add_predicate("is-mise?", ...)` in `~/.config/neo/init.lua` matching `ctx.path` against `.*mise.*%.toml$`. *(Skip `tera/injections.scm` until Plan 10 item `3.14` adds custom directives.)*
- [ ] **0.3 (`config.toml` grammars & filetypes):** Add `[filetype.extension]` (`xsh = "xonsh"`, `gabc = "gabc"`), `[filetype.filename]` (`".xonshrc" = "xonsh"`, `"mimeapps.list" = "dosini"`), `[grammar.mojo]` (`url = "https://github.com/lsh/tree-sitter-mojo"`, `revision = "03966fb3f209bea86844aab3bd0f2158a5a8bb8d"`, `queries = "queries"`), and `[grammar.xonsh]` (`url = "https://github.com/FoamScience/tree-sitter-xonsh"`, `revision = "8dbee2b1946e00492167f5c3f68a948343b57e48"`, `queries = "queries"`) to `~/.config/neo/config.toml`.
- [ ] **0.4 (`config.toml` / `init.lua` LSP servers):** Configure the servers from `~/.config/mise/conf.d/neovim/mise.neovim.toml` and `~/.config/nvim/after/lsp/*` (`basedpyright`, `ruff`, `ty`, `taplo`, `marksman`, `jsonls`, `cssls`, `yamlls`, `gh_actions_ls`, `fish_lsp`, `ts_query_ls`, `jinja_lsp`, `hyprls`, `nil_ls`, `nixd`, `qmlls`, `ruby_lsp`, `mojo`, plus `rust-analyzer` clippy and `lua-language-server` format settings).
- [ ] **0.5 (`config.toml` / `init.lua` options & keys):** Keep `theme = "onenord"`, add `[options]` (`scrolloff = 10`, `cursorline = true`), and bind supported personal keys (`"alt-backspace" = "close_pane"`, `"space '" = "goto_last_accessed_file"`, `"g r n" = "rename_symbol"`, `"g ." = "code_action"`, `"g r r" = "select_references"` / picker, etc.) in `~/.config/neo/`.
- [ ] **Verify:** Run `cargo run -- --kill-server` (if running) and launch `neo` on a `.py`, `.toml`, and `.rs` file; verify zero `config:` / `init.lua:` / `query:` startup errors and check `:lsp-info`.

---

### Task 1: System Clipboard (`+` / `*`, OSC 52, `yank_only`, `<c-v>`) (`1.1`)

- [ ] Add `ClipboardMode` (`None`, `UnnamedPlus`, `YankOnly`) to `src/core/options.rs` under option `"clipboard"` (`"none"`, `"unnamedplus"`, `"yank_only"`, default `"none"`). Update `OPTION_NAMES` and option parsing/validation.
- [ ] Update `Registers::set` in `src/core/registers.rs` to accept `'+'` and `'*'` alongside `'"'`, `'/'`, `'@'`, `'_'`, `'a'..='z'`.
- [ ] Create `src/clipboard.rs` with:
  - Native clipboard backend detection (`wl-copy`/`wl-paste`, `xclip`, `xsel`, `pbcopy`/`pbpaste`) with short spawn/IO timeouts so headless sessions never hang.
  - Inline base64 encoder + OSC 52 sequence builder (`\x1b]52;c;<b64>\x07` / `;p;` for `*`).
- [ ] Extend `ServerMsg` in `src/protocol.rs` with `ClipboardSet { primary: bool, text: String }`; bump `PROTOCOL_VERSION` from `8` to `9` and update `wire_format_snapshot`. Update `src/client.rs` to write OSC 52 sequences to stdout when receiving `ServerMsg::ClipboardSet`.
- [ ] Wire `Session` & `src/core/action.rs` / `src/server/mod.rs`:
  - `Action::Yank` mirrors to `'+'` and queues clipboard copy when `clipboard` is `UnnamedPlus` or `YankOnly` (or when explicit `"+y` / `"*y` register is used).
  - `Action::Delete` and `Action::Change` mirror to `'+'` **only** when `clipboard == UnnamedPlus` (never for `YankOnly`, fixing the Neovim TODO).
  - `Action::Paste` reads from system clipboard when `ctx.register == '"'` and `clipboard == UnnamedPlus`, or when `ctx.register` is `'+'` / `'*'`.
  - Add `Action::PasteClipboard` (`paste_clipboard` in `src/core/bindings.rs`), bound in Insert mode (`<c-v>` or configurable) to paste `'+'` directly without leaving Insert mode.
- [ ] **Tests:**
  - `registers`: `'+'` and `'*'` allowed, invalid register chars still rejected.
  - `options`: `clipboard` parses `none` / `unnamedplus` / `yank_only` and rejects invalid strings.
  - `action` (`Fx`): `Yank` writes system clipboard under `yank_only`, while `Delete`/`Change`/`Paste` leave it untouched; `unnamedplus` mirrors all four; `Action::PasteClipboard` inserts at Insert cursors.
  - `protocol`: updated `wire_format_snapshot` passes.
- [ ] **Commit:** `feat: system clipboard (+/*, OSC 52, yank_only mode)`

---

### Task 2: `expandtab`, `shiftround`, & `sidescrolloff` (`1.2`)

- [ ] Add `expandtab: bool` (default `true`), `shiftround: bool` (default `true`), and `sidescrolloff: usize` (range `0..=50`, default `0`) to `src/core/options.rs`.
- [ ] Update `Action::InsertTab` in `src/core/action.rs`: when `expandtab` is true, insert `width - (col % width)` spaces per cursor (using `tab_width` / `indent_width`); when false, insert `"\t"`.
- [ ] Update `Action::DeleteBackward` in `src/core/action.rs`: when `expandtab` is true (or in explorer), call `edit::delete_indent_backward(&v.text, &v.sel, width)` so leading-space backspace removes a soft-tab level.
- [ ] Update `edit::indent` and `edit::unindent` in `src/core/edit.rs` (and callers in `src/core/action.rs`) to accept `(expandtab: bool, tab_width: usize, indent_width: usize, shiftround: bool)` and round to multiples of `indent_width` when `shiftround` is true (preserving explorer's hardcoded `2`-space indent).
- [ ] Update `Session::ensure_cursor_visible` in `src/core/session.rs` to apply `options.sidescrolloff.min((width - 1) / 2)` symmetrically to `hscroll`, matching how `scrolloff` clamps vertical `scroll`.
- [ ] **Tests:** `InsertTab` alignment across non-zero columns with `expandtab` on/off; `DeleteBackward` soft-tab unindent; `indent`/`unindent` with `shiftround`; `hscroll_follows_cursor` with `sidescrolloff > 0`.
- [ ] **Commit:** `feat: expandtab, shiftround, and sidescrolloff options`

---

### Task 3: Buffer-Local Options & `[filetype.options.<lang>]` (`1.3`)

- [ ] Add `commentstring: String` (default `""`) and `indent_guides: bool` (default `true`) to `Options` and `OptionsLayer` in `src/core/options.rs`.
- [ ] Add `pub options: OptionsLayer` and `pub filetype_override: Option<String>` to `Buffer` in `src/core/buffer.rs`.
- [ ] Extend `Config` / `RawFiletype` in `src/config.rs` with `[filetype.options.<lang>]` (`BTreeMap<String, OptionsLayer>`), validated on load; add matching `lua_layer.filetype_options` if set via Lua.
- [ ] Add `Session::buffer_options(&self, w: WindowId, buf: BufferId) -> Options` (and route `window_options(w)` / `ensure_cursor_visible` / `indent_width` / `Action::InsertTab` / `render` per-pane options through it):
  - Layer order: built-in default → `config.toml` → `init.lua` → `[filetype.options.<lang>]` → `buffer.options` → window `env` / `cli` / `:set`.
- [ ] Expose `neo.bo` proxy (reading/writing focused `Buffer.options` and `filetype` via `filetype_override`) in `src/lua/mod.rs`, plus `neo.buf.option(buf, name)` / `neo.buf.set_option(buf, name, val)` in `src/lua/ui.rs` (accepting `buf = 0` as focused buffer).
- [ ] **Tests:** precedence order between `[options]`, `[filetype.options.kdl]`, `neo.bo.tab_width`, and `:set`; filetype override triggers re-detection on `update_syntax`.
- [ ] **Commit:** `feat: buffer-local options (neo.bo) and filetype options`

---

### Task 4: Lua Autocmds (`neo.on`) & Undoable Buffer Edit API (`1.4`)

- [ ] Add registry table `"neo.autocmds"` in `src/lua/mod.rs` storing `{ id, event, pattern?, fn }` entries. Expose `neo.on(event, fn_or_opts)` returning an integer id, and `neo.off(id)` to unregister.
- [ ] Supported events: `"BufOpen"`, `"BufWritePre"`, `"BufWritePost"`, `"FileType"`, `"ModeChanged"`, `"PaneEnter"`, `"LspAttach"`, `"TermExit"`.
- [ ] Implement `Session::emit_event(&mut self, event: &str, w: Option<WindowId>, buf: Option<BufferId>, detail: Option<&str>)` in `src/core/session.rs` / `src/lua/mod.rs`:
  - Runs each matching callback passing `{ event, buf, path, filetype, mode, win }`.
  - Guards against recursive Lua re-entry cleanly; formats callback errors as `lua: autocmd <event>: <err>` without crashing the server or aborting other callbacks.
  - Hook emissions at `load_buffer`/`open_file`, `write_buffer` (before/after), `refresh_syntax` (when detected language changes), mode changes, `focus` pane changes, LSP attach, and `TermIn::Exited`.
- [ ] Add undoable Lua editing APIs in `src/lua/mod.rs` & `src/lua/ui.rs`:
  - `neo.replace_selections(values)` — replaces each selection in the focused pane (reusing `edit::build` semantics so multi-cursor edits compose into a single undoable `ChangeSet` and update selections).
  - `neo.buf.edit(buf, edits)` — applies `{{ start_row, start_col, end_row, end_col, text }, ...}` as one undoable `ChangeSet` on any modifiable buffer (`Session::edit` / `edit_buffer`).
- [ ] **Tests:** `neo.on` firing order for `BufOpen`/`FileType`/`BufWritePre`/`BufWritePost`, `neo.off`, failing callback isolation, `neo.replace_selections` single undo step & selection mapping.
- [ ] **Commit:** `feat: Lua autocmds (neo.on) and undoable edit API`

---

### Task 5: Lua Async Job Runner (`neo.job`) & Icon Lookup (`neo.icons`) (`1.5`)

- [ ] Add `JobId`, `JobRequest { id, cmd, cwd, stdin, timeout }`, `JobResult { status, stdout, stderr, timed_out }` to `src/core/session.rs` (`take_job_spawns()`, `job_done(id, result)`), matching the `FinderJob`/`GitJob` queue pattern.
- [ ] Add `Event::Job(u64, JobResult)` in `src/server/mod.rs`: spawns worker threads executing `Command` without a shell, piping optional `stdin`, capturing up to 16 MiB of `stdout`/`stderr`, enforcing optional `timeout_ms` via wait loop/kill, and sending `Event::Job`.
- [ ] Expose `neo.job(cmd, opts, on_exit)` in `src/lua/ui.rs`:
  - `cmd`: `string[]` argv (`opts`: `{ cwd?, stdin?, env?, timeout_ms? }`).
  - `on_exit`: stored in `"neo.pending"` (cleared safely on reload); returns `job_id` + cancel handle (`neo.job_cancel(id)`).
- [ ] Expose `neo.icons.get(name, kind?)` and `neo.icons.add(overrides)` in `src/lua/ui.rs`, wrapping `crate::core::explorer::devicon` and custom Lua overrides (`{ glyph, color }`) for files, extensions, and filetypes.
- [ ] **Tests:** session tests drive `take_job_spawns()` + `job_done()` synchronously; integration/unit test verifies real child output + stdin + timeout; `neo.icons.get("init.lua")` and user overrides.
- [ ] **Commit:** `feat: async neo.job runner and neo.icons API`

---

### Task 6: LuaLS Type Stubs (`runtime/lua/meta/neo.lua`) (`1.6`)

- [ ] Create `runtime/lua/meta/neo.lua` with `---@meta` LuaLS annotations covering:
  - `neo.o`, `neo.bo`, `neo.keys`, `neo.api.*`, `neo.buf.*`, `neo.win.*`, `neo.items.*`, `neo.explorer.*`, `neo.multibuffer.*`, `neo.terminal.*`, `neo.treesitter.*`, `neo.flash.*`, `neo.icons.*`
  - `neo.on`, `neo.off`, `neo.job`, `neo.replace_selections`, `neo.lines`, `neo.line_count`, `neo.selections`, `neo.set_selections`, `neo.diagnostics`, `neo.prompt`, `neo.getkey`, `neo.cmd`, `neo.action`, `neo.notify`, `neo.open`, `neo.buffers`, `neo.cwd`, `neo.window`.
  - Standard runtime modules (`neo.textobjects`, `neo.picker`, `neo.explorer`, `neo.terminal`, `neo.win`, `neo.flash`).
- [ ] Document pointing `Lua.workspace.library` (or `.luarc.json`) at `$NEO_RUNTIME/lua` in README / Plan notes.
- [ ] **Verify:** Run `lua-language-server --check` if available, or smoke-check syntax with `luajit -bl`.
- [ ] **Commit:** `docs(lua): add LuaLS ---@meta stubs for neo API`

---

### Task 7: Live Auto-Reload on External Disk Changes (`1.7`)

- [ ] Add `pub disk_meta: Option<(std::time::SystemTime, u64)>` (mtime + byte len) to `Buffer` in `src/core/buffer.rs`, populated on `Buffer::open`, `Buffer::write`, and `Buffer::reload_change`.
- [ ] Add `Option` `autoreload: bool` (default `true`) to `src/core/options.rs` and `DISK_CHECK_INTERVAL = Duration::from_millis(500)` in `src/core/session.rs`.
- [ ] Integrate into `Session::next_wake()` and add `Session::check_disk_changes(&mut self)` (called from `server::reconcile` when due):
  - For each file-backed buffer where `autoreload` is true and current `fs::metadata` differs from `disk_meta` (or file disappeared):
  - If `!buf.modified()` and no pending insert session: call `Buffer::reload_change()`, apply via `edit_buffer` (single undoable change) + `mark_saved()` + update `disk_meta`, update syntax/LSP, and notify `"reloaded <name> (changed on disk)"` on attached windows showing it.
  - If `buf.modified()`: warn once per mtime change `"warning: <name> changed on disk (:reload! to discard local edits)"`.
- [ ] **Tests:** clean buffer auto-reloads when disk file changes and `Action::Undo` restores previous version; dirty buffer warns once without losing edits; unchanged mtime does not touch `Buffer.version`.
- [ ] **Commit:** `feat: auto-reload clean buffers changed on disk`

---

### Task 8: Save QoL (`++p`, `--no-format`, `:enew`) & `autowrite` / `confirm` (`1.8`, `1.9`)

- [ ] Auto-create missing parent directories in `Buffer::write` (`src/core/buffer.rs`) before `write_atomic` (`if let Some(p) = target.parent() { std::fs::create_dir_all(p)?; }`).
- [ ] Extend `Action::Write` in `src/core/action.rs` to `{ path: Option<PathBuf>, no_format: bool }` (`typed.rs` parses `:w --no-format` / `:write-raw [path]`). When `no_format` is true, skip `park_write` (`format_on_save`) and write immediately. Add `binding_by_name("write_no_format")`.
- [ ] Add `Action::NewBuffer` (`new_buffer`, `:enew`) creating a fresh scratch buffer in the focused pane (refusing if replacing the only view of a modified unnamed scratch unless forced).
- [ ] Add `autowrite: bool` (default `false`) and `confirm: bool` (default `false`) to `Options` (`src/core/options.rs`).
  - `autowrite`: when switching buffers (`open_file`, `show_buffer`, `CycleBuffer`, `GotoPreviousBuffer`) away from a modified file-backed buffer, auto-save it first if `autowrite` is on.
  - `confirm`: generalize `Window.confirm` (`ConfirmKind::Explorer(ExplorerConfirm)` vs `ConfirmKind::Unsaved { bufs, pending_action }` in `src/core/session.rs` & `render/mod.rs`). When `confirm` is true and closing a pane/window/space (`!force`) hits modified buffers, show `[y]es / [n]o / [c]ancel`: `y` writes modified files (or prompts for unnamed) and runs the action, `n` discards (`force = true`), anything else cancels.
- [ ] Add `runtime/lua/neo/save.lua` helper (`save_or_prompt({ no_format? })`) for `<c-s>` / `<c-s-s>` (calls `neo.prompt("Save as: ", ...)` on pathless buffers, else `:write` / `:write --no-format`).
- [ ] **Tests:** `:w nested/dir/file.txt` creates parent dirs; `:w --no-format` skips LSP format-on-save; `:enew` opens scratch; `autowrite` writes on `:bn`; `confirm` handles `y`, `n`, and cancel keys.
- [ ] **Commit:** `feat: save auto-mkdir, --no-format, :enew, autowrite, and confirm`

---

### Task 9: `vim-suda` (`:suda-write` / `:suda-read`) (`1.10`)

- [ ] Add `pub secret: bool` to `Prompt` (`src/core/prompt.rs`) and `neo.prompt(label_or_opts, fn)` (`{ label, secret? }`) in `src/lua/mod.rs`. When `secret` is true, `render/mod.rs` draws `*` per character instead of plaintext and clears the line buffer immediately on submit/cancel without saving to prompt history.
- [ ] Create `runtime/lua/neo/suda.lua` and `runtime/plugin/suda.lua`:
  - `M.read(path?)`: reads privileged file via `sudo -n cat <path>`, prompting once via `neo.prompt({ label = "Password: ", secret = true }, ...)` + `sudo -S -p '' cat <path>` if needed, loading content into buffer.
  - `M.write(path?)`: writes current buffer text via `stdin` using `sudo -S -p '' tee <path> >/dev/null` (and marks buffer clean/reloaded on success).
  - Auto-wire `:suda-read` / `:suda-write` commands (or typed actions invoking Lua) and optional `BufWritePre` / permission-denied suggestion.
- [ ] **Tests:** masked prompt renders `*` characters instead of password text; `suda.lua` unit test with mocked `neo.job` validates stdin write and error handling.
- [ ] **Commit:** `feat: secret prompts and :suda-read/:suda-write`

---

### Task 10: Last Cursor Position & Persistent Undo (`1.11`, `1.12`)

- [ ] Add `last_positions: BTreeMap<PathBuf, (usize, usize)>` (char offset or `(line, col)` clamped on restore, capped at 500 entries LRU) to `Snapshot` in `src/core/persist.rs` and tracked live on `Session` (`set_state_dir` wired in `main.rs`).
  - Record primary cursor position when leaving/closing a file buffer and in `Session::snapshot`.
  - Skip git commit files (`COMMIT_EDITMSG`, `MERGE_MSG`, `gitcommit`).
  - Restore cursor in `Session::open_file` / `show_buffer` when opening a file without an explicit target position.
- [ ] Add `undofile: bool` (default `true`) and `undolevels: usize` (range `0..=100_000`, default `10_000`) to `src/core/options.rs`.
- [ ] Derive `Serialize, Deserialize` on `Operation`, `ChangeSet` (`src/core/changeset.rs`), `Range` (already derived), `Selection` (`src/core/selection.rs`), and `History` (`src/core/history.rs`); enforce `undolevels` cap during `History::commit`.
- [ ] Persist per-file undo history in `<state_dir>/undo/<path-hash>.bin` (postcard encoded, mode `0600`, temp-and-rename) keyed by canonical path and gated on an FNV-1a / 64-bit hash of the on-disk text at save/unload time:
  - Load matching undo file in `Session::load_buffer` when `undofile` is enabled and file content hash matches (if modified externally on disk, skip stale undo with a log note).
  - Save undo file on `Buffer::write` and when a file buffer leaves the session (`remove_buffer` / shutdown). Only active when `Session.state_dir` is set (tests stay hermetic unless configured).
- [ ] **Tests:**
  - `persist`: reopening a file restores last cursor position; `COMMIT_EDITMSG` opens at `0:0`; cap evicts oldest entry.
  - `history` / `session`: serialized undo tree reloads across a fresh `Session` with `state_dir` and `u` restores pre-save text; external file modification invalidates stale undo file cleanly.
- [ ] **Commit:** `feat: restore last cursor position and persistent undofile`

---

## Known Omissions (Plan 8 Scope)

- **Keymap defaults untouched:** `neo` retains its Helix-aligned built-in defaults (`README.md`); personal nvim muscle-memory keymaps (`<c-s>`, `<c-s-s>`, `<c-n>`, `<c-v>`) live in `~/.config/neo/` or user opt-in config.
- **Unchecked items stay deferred:** `2.4`, `2.6`, `2.7`, `2.8`, `2.10`, `4.3`, `4.5`, `5.13`, `6.8`, `6.9`, `7.1`–`7.4`, `7.6`, `7.8`–`7.10` remain excluded per `2026-12-14-neo-nvim-parity-roadmap.md`.
- **Tera template injections (`tera/injections.scm`):** Deferred from Task 0 to Plan 10 (`3.14` custom directives).
