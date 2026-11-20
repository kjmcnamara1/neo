# neo Options, config.toml and Keymaps (Plan 3) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace neo's fixed values and hardcoded keymap with layered options and a `config.toml` that rebinds keys using zed-style key strings (`"ctrl-S g"`). Add `neo --kill-server`.

**Architecture:** One name table (`core/bindings.rs`) maps snake_case action names to `Binding`s. The built-in keymap is data in that table, and config bindings go through the same parser, so Plan 4's Lua can reuse the table. Options are three typed fields resolved from layers. `config.toml` is the server-wide base layer. Env vars and `--set` flags are sent in the client's Hello and apply to that terminal's window only, as does `:set`. The server reloads config on `:reload-config` and rebuilds keymaps and options.

**Tech Stack:** Rust 2024, plus `toml` (new, parse only, via `cargo add toml`). No other new dependencies.

**Spec:** This conversation. The roadmap item is Plan 1's "Context & Decisions" list, item 3. The decisions confirmed with the user are in Global Constraints. Deferred-item sources are in the memory file `neo-plan3-entry-criteria.md`.

## Global Constraints

- Options and ranges (all integers):
  - `tab_width`: 1–16, default 4.
  - `indent_width`: 1–16, default 4 (spaces per `>`/`<` step).
  - `scrolloff`: 0–50, default 5 (still clamped to `(pane_height - 1) / 2` at use).
- Layer precedence, lowest to highest: built-in default < `config.toml` (server-wide) < *(Lua, Plan 4)* < env < `--set` flags < `:set`. Env, flags and `:set` are per window. `config.toml` is per session.
- Env var names are `NEO_` + uppercased option name (`NEO_TAB_WIDTH`). Unknown `NEO_*` vars are ignored. A bad value for a known one is an error message. `--set name=value` is repeatable. An unknown name is an error.
- Config path: `$XDG_CONFIG_HOME/neo/config.toml` (only if absolute), else `$HOME/.config/neo/config.toml`. A missing file means defaults.
- Config schema:

```toml
[options]
tab_width = 2
[keys.normal]            # applies to Normal and Extend
"ctrl-s" = "write"
"space w" = ":w"         # ":" prefix = a typed command that yields exactly one action
"g d" = false            # remove a default binding (TOML has no null; `false` is the null stand-in)
[keys.extend]            # Extend only, applied after [keys.normal]
[keys.insert]
```

- Unknown top-level or option keys, unknown action names, unparsable key strings and invalid values reject the **whole** file. On reload the previous config stays active. At server start, defaults apply. The error shows as an error message on attach (startup) or on the reloading window.
- Key strings: whitespace-separated sequence. Each token is optional `ctrl-`/`alt-`/`shift-` prefixes (case-insensitive, any order) plus a single char or a name. Names, case-insensitive: `enter esc backspace tab backtab delete up down left right home end pageup pagedown space f1`…`f24`. `shift-<letter>` becomes the uppercase char (the `Key` invariant: `Char` never has `shift`). `shift-` on a non-letter char is an error. `shift-tab` and `backtab` both mean `KeyCode::BackTab`.
- `Key` for BackTab always has `shift: false` (the client clears it). This settles the Plan 1 carry-over.
- `PROTOCOL_VERSION`: 2 → 3 in Task 5, 3 → 4 in Task 6. Each bump updates `wire_format_snapshot`.
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` must pass at every commit. Commit messages end with the repo's usual `Co-Authored-By` trailer.

## Review Focus

1. `tab_width = 0` anywhere (config, env, flag, `:set`) must be rejected. `col % 0` would panic the server. *(Task 1 tests.)*
2. A broken `config.toml` at server start must not stop the server. Defaults apply and the first window shows the error. *(Task 4.)*
3. Reload while a window holds pending prefix keys (`g` typed, then `:reload-config` from another window) must not panic or misroute. *(Task 4.)*
4. `NEO_TAB_WIDTH=abc neo` or `--set bogus=1` must still open the editor, with an error message and other valid layers applied. *(Task 5.)*
5. Rebinding a default prefix key (`"g"`) or extending a leaf into a prefix (`"g g x"` when `g g` is bound) must replace cleanly via `Keymap::bind`. *(Task 3.)*

## Note for Plan 4 (Lua unbind)

Lua can't store `nil` in a table, so `keys.normal["g d"] = nil` on a plain table does nothing. Plan 4 should expose the keymap as a proxy table whose `__newindex` metamethod treats a `nil` assignment as unbind. `__newindex` fires on assignment to an absent key, `nil` included. That maps onto the same `Keymaps::bind(.., None)`.

## Deferred (not in this plan)

A separate small "fixes" plan will take the other items from `neo-plan3-entry-criteria.md`: the server write timeout, `:w` and `commit_pending`, canonical-path checks, fsync and ownership in `Buffer::write`, `char_class`/`line_end` Eol mismatch, undo messages, prompt h-scroll, selection render cost, and the thin-test list. This plan does only BackTab, the mode-index dedupe and `--kill-server` from that list.

## File Structure

- Create `src/core/options.rs`: `Options`, `OptionsLayer`, validation and resolve.
- Create `src/core/keyparse.rs`: `parse_keys`.
- Create `src/core/bindings.rs`: name table, `DEFAULT_KEYS`, `Scope`.
- Create `src/config.rs`: `Config` parse (TOML → options layer and key bindings).
- Modify `src/core/keymap.rs`: `Keymaps`, `Keymap::unbind`; `default_keymap` goes away.
- Modify `src/core/session.rs`, `action.rs`, `input.rs`, `typed.rs`, `visual.rs`, `edit.rs`, `render/*`, `protocol.rs`, `server/mod.rs`, `client.rs`, `main.rs`, `paths.rs`, `README.md`, `CLAUDE.md`.

---

### Task 1: Options type and window options (defaults only)

**Files:**
- Create: `src/core/options.rs`; register in `src/core/mod.rs`
- Modify: `src/core/visual.rs`, `src/render/grid.rs`, `src/render/mod.rs`, `src/core/edit.rs`, `src/core/action.rs`, `src/core/session.rs`

**Interfaces:**
- Produces:
  - `pub struct Options { pub tab_width: usize, pub indent_width: usize, pub scrolloff: usize }`, with `Default` = 4/4/5.
  - `#[derive(Default, Clone, Debug, PartialEq, Eq, Deserialize)] #[serde(deny_unknown_fields)] pub struct OptionsLayer { pub tab_width: Option<usize>, pub indent_width: Option<usize>, pub scrolloff: Option<usize> }`.
  - `OptionsLayer::set(&mut self, name: &str, value: &str) -> Result<(), String>`.
  - `OptionsLayer::validate(&self) -> Result<(), String>`.
  - `Options::resolve(layers: &[&OptionsLayer]) -> Options` (later layers win).
  - `Window.options: Options` (pub field), set to default on window creation.
  - `layout_line(line: &str, tab_width: usize)`, `char_col(line: &str, idx: usize, tab_width: usize)`, `Grid::put_line(.., text, style, tab_width: usize)`.
  - `edit::indent(text, sel, width: usize)`, `edit::unindent(text, sel, width: usize)`.
- Error copy:
  - `unknown option: <name>`
  - `<name> must be <min>-<max>`
  - `invalid value for <name>: <value>`

- [ ] **Step 1: Write failing tests** in `options.rs`:
  - `set("tab_width","2")` then `resolve(&[&layer])` gives `tab_width == 2`, and the other fields are default.
  - Later layer wins: `resolve(&[&a, &b])` with both setting `scrolloff`.
  - `set("tab_width","0")` and `set("tab_width","17")` are `Err("tab_width must be 1-16")`. `set("scrolloff","51")` is `Err("scrolloff must be 0-50")`. `set("tab_width","x")` is `Err("invalid value for tab_width: x")`. `set("nope","1")` is `Err("unknown option: nope")`. A failed `set` leaves the layer unchanged.
  - `validate()` rejects a layer built by struct literal with `tab_width: Some(0)`.
  - In `visual.rs`: `layout_line("\ta", 2)[1].col == 2`.
  - In `edit.rs`: `indent(.., 2)` inserts two spaces. `unindent(.., 2)` removes at most two leading spaces.
  - In `action.rs`, with a window whose `options.scrolloff = 0`, scrolling with the cursor at the viewport edge does not keep a margin. Reuse an existing scrolloff test as the template.
- [ ] **Step 2: Run** `cargo test options visual edit scroll` — FAIL (missing items).
- [ ] **Step 3: Implement.** Remove `TAB_WIDTH`/`SCROLLOFF` consts. Callers read `self.window(w).options`:
  - `render_window` passes `win.options.tab_width` to `layout_line`, `char_col` and `put_line`. The prompt and message lines use the same value.
  - `session.rs` scroll-follow and `action.rs::scroll_lines` use `options.scrolloff`.
  - `Action::Indent`/`Unindent` pass `options.indent_width`. `repeat_edit` takes a `&dyn Fn(&Rope, &Selection) -> (ChangeSet, Selection)` instead of a `fn` pointer.
  - `InsertTab` still inserts `\t`.
  - Tab-width of 0 can never reach `layout_line`; keep `debug_assert!(tab_width >= 1)` there.
- [ ] **Step 4: Run** `cargo test` — PASS (all existing tests unchanged in behavior).
- [ ] **Step 5: Commit** `feat: typed options replace fixed tab width, indent and scrolloff`.

---

### Task 2: Zed-style key string parser and BackTab

**Files:**
- Create: `src/core/keyparse.rs`; register in `src/core/mod.rs`
- Modify: `src/client.rs` (`key_from_crossterm`)

**Interfaces:**
- Consumes: `Key`, `KeyCode`, `Modifiers` (`core/key.rs`).
- Produces: `pub fn parse_keys(s: &str) -> Result<Vec<Key>, String>`.

- [ ] **Step 1: Write failing tests** in `keyparse.rs`:
  - `"g g"` is `[Key::char('g'), Key::char('g')]`.
  - `"ctrl-S"` is `[Key::ctrl('S')]`. `"ctrl-shift-s"` equals it. `"CTRL-s"` is `Key::ctrl('s')`.
  - `"alt-;"` has `alt` and `Char(';')`.
  - `"ctrl--"` is ctrl plus `'-'`. `"-"` is the plain `'-'` key.
  - `"space w"` is `[Char(' '), Char('w')]`.
  - `"shift-tab"` and `"backtab"` are `Key { code: BackTab, mods: default }`.
  - `"shift-up"` has `KeyCode::Up` and `shift: true`.
  - `"f12"` is `F(12)`. `"Enter"` is `Enter`.
  - Errors: `""` → `Err("empty key sequence")`. `"shift-1"` → `Err("shift only applies to letters: shift-1")`. `"frob"` → `Err("unknown key: frob")`. `"ctrl-"` → `Err("unknown key: ctrl-")`. `"f0"` and `"f25"` → `Err("unknown key: f0")`/`Err("unknown key: f25")`.
  - In `client.rs`: `key_from_crossterm` of `BackTab` with SHIFT modifier gives `shift == false`. The existing `shift_kept_for_non_char_and_alt_mapped` test still passes.
- [ ] **Step 2: Run** `cargo test keyparse key_from` — FAIL.
- [ ] **Step 3: Implement** `parse_keys` (split on whitespace; strip modifier prefixes in a loop while the remainder is non-empty; then map the remainder). In `key_from_crossterm`, clear `shift` when the code is `BackTab`.
- [ ] **Step 4: Run** `cargo test` — PASS.
- [ ] **Step 5: Commit** `feat: zed-style key string parser; BackTab carries no shift`.

---

### Task 3: Action name table, `Keymaps`, defaults as data

**Files:**
- Create: `src/core/bindings.rs`; register in `src/core/mod.rs`
- Modify: `src/core/keymap.rs`, `src/core/session.rs`, `src/core/input.rs`

**Interfaces:**
- Consumes: `parse_keys`, `typed::parse` (`pub fn parse(&str) -> Result<Vec<Action>, String>`), `Binding`, `Keymap`.
- Produces:
  - `pub fn binding_by_name(name: &str) -> Result<Binding, String>`.
  - `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Scope { Normal, Extend, Insert }` (`Normal` applies to Normal and Extend).
  - `pub const DEFAULT_KEYS: &[(Scope, &str, &str)]` (scope, key string, name).
  - `Keymap::unbind(&mut self, keys: &[Key])` removes the leaf. Empty prefixes may remain.
  - `pub struct Keymaps { normal: Keymap, insert: Keymap, extend: Keymap }` with `Keymaps::defaults() -> Keymaps`, `Keymaps::bind(&mut self, scope: Scope, keys: &[Key], b: Option<Binding>)` (`None` = unbind; `Scope::Normal` binds both normal and extend), and `Keymaps::mode(&self, Mode) -> &Keymap`.
  - `Session.keymaps: Keymaps` replaces `[Keymap; 3]`. `mode_index` is deleted.
- Names, all snake_case. Each maps to the Action (or `Binding::Char`) the current `default_keymap` uses for that key:
  - Move: `move_char_left move_char_right move_line_down move_line_up move_next_word_start move_prev_word_start move_next_word_end move_next_long_word_start move_prev_long_word_start move_next_long_word_end move_line_start move_line_end move_file_start move_file_end move_first_non_whitespace`.
  - Char-awaiting: `find_to_forward find_till_forward find_to_backward find_till_backward replace_char select_register`.
  - Insert and edit: `insert_before insert_after insert_line_start insert_line_end open_line_below open_line_above exit_insert insert_newline insert_tab delete_backward delete_forward delete change yank paste_after paste_before indent unindent`.
  - Selection: `toggle_extend select_line select_all collapse_selection flip_selection keep_primary remove_primary copy_selection_below`.
  - History: `undo redo earlier later`.
  - Search and prompt: `search_forward search_backward search_next search_prev search_selection command_prompt`.
  - Scroll: `scroll_half_page_down scroll_half_page_up`.
  - Panes: `split_vertical split_horizontal focus_left focus_down focus_up focus_right close_pane close_window close_space quit_session`.
  - Session: `write write_quit detach`. `reload_config` is added in Task 4.
  - A name starting with `:` is parsed with `typed::parse` and must yield exactly one action, else `Err("binds more than one action: <name>")`. An unknown name is `Err("unknown action: <name>")`.
  - `unbind` is not a name here. Config handles it.

- [ ] **Step 1: Write failing tests:**
  - `bindings.rs`: every entry of `DEFAULT_KEYS` has a parseable key string and a resolvable name. `binding_by_name("undo")` is `Binding::Action(Action::Undo)`. `":w"` is `Binding::Action(Write{path:None})`. `":vs x"` is `Err("binds more than one action: :vs x")`. `"nope"` is `Err("unknown action: nope")`.
  - `bindings.rs` regression: for each of these keys, `Keymaps::defaults()` resolves in Normal to the same binding as before: `h`, `g g`, `ctrl-w v`, `f`, `"` and `alt-u`. Insert resolves `esc` to ExitInsert. Extend resolves `esc` to ToggleExtend and `h` to the same as Normal.
  - `keymap.rs`: binding `"g"` over the default g-prefix replaces it (`g g` no longer bound). Binding `[g, g, x]` after `[g, g]` makes `g g` a prefix. `Keymaps::bind(Scope::Normal, ..)` is visible in the Extend map. `bind(.., None)` unbinds `x`.
  - All existing `input.rs` and `action.rs` tests still pass unchanged.
- [ ] **Step 2: Run** `cargo test bindings keymap` — FAIL.
- [ ] **Step 3: Implement.** Port every row of the current `default_keymap` into `DEFAULT_KEYS` verbatim (same keys, same actions) and delete the function. `Keymaps::defaults()` folds `DEFAULT_KEYS` through `parse_keys` and `binding_by_name`, and panics on a bad row, which the test catches. Extend gets the Normal rows first, then `esc → toggle_extend`. Update `input.rs` and `Session::new` to use `keymaps.mode(mode)`.
- [ ] **Step 4: Run** `cargo test` — PASS.
- [ ] **Step 5: Commit** `refactor: action name table and data-driven default keymap`.

---

### Task 4: `config.toml`, session config, `:reload-config`

**Files:**
- Create: `src/config.rs`; register in `src/lib.rs`
- Modify: `Cargo.toml` (`cargo add toml`), `src/paths.rs`, `src/core/session.rs`, `src/core/action.rs`, `src/core/bindings.rs`, `src/core/typed.rs`, `src/main.rs`, `src/core/input.rs` (test only)

**Interfaces:**
- Consumes: `OptionsLayer`, `Keymaps::bind`, `Scope`, `binding_by_name`, `parse_keys`.
- Produces:
  - `pub struct Config { pub options: OptionsLayer, pub keys: Vec<(Scope, Vec<Key>, Option<Binding>)> }`. `Default` is empty.
  - `Config::parse(text: &str) -> Result<Config, String>`. Errors name the table and key, e.g. `keys.normal."ctrl-x": unknown action: foo`.
  - `Config::load(path: &Path) -> Result<Config, String>`. A missing file gives `Ok(Config::default())`. A read or UTF-8 failure gives `Err("<path>: <io error>")`.
  - `paths::config_path() -> Option<PathBuf>`, per Global Constraints. It is `None` only if there is no HOME and no absolute XDG var.
  - `Action::ReloadConfig`, typed `:reload-config`, name `reload_config`.
  - `Session::load_config(&mut self, path: PathBuf)`: stores the path, loads and applies. On error it keeps the defaults and sets `config_error`.
  - `Session::attach`: if `config_error` is set, the new or reattached window gets that text as an error message (copy: `config: <error>`).
  - `ReloadConfig` on success applies, recomputes every window's `options`, and sets the message `config reloaded` (not error style). On failure it keeps the old config and sets an error message `config: <error>`. With no path set (tests) it fails with `no config file path`.
  - `Session.config: Config` is the base options layer. `Window.options = Options::resolve(&[&session.config.options])` for now. Task 5 adds window layers.
  - On apply, `Session.keymaps = Keymaps::defaults()` with each config binding applied in file order. Pending keys (`KeyState.pending`/`awaiting`) on all windows are cleared.

- [ ] **Step 1: Write failing tests:**
  - `config.rs`: parse of the Global Constraints example sets `tab_width` to 2, three key entries, and `false` yields `None`. Errors for: `[keys.normal] "x" = true` (`keys.normal."x": expected an action name or false`), `[options] bogus = 1` (rejected via `deny_unknown_fields`), `[options] tab_width = 0` (`tab_width must be 1-16`), `[keys.normal] "x" = "nope"`, `[keys.normal] "" = "undo"`, `[keys.bogus]`, top-level `[theme]`, invalid TOML syntax.
  - `Config::load` on a missing path gives the default. On a non-UTF-8 file gives `Err`.
  - Session level (in `action.rs` tests with a tempdir config file):
    - A file with `[keys.normal] "ctrl-s" = ":w"` and `[options] tab_width = 2` is applied by `load_config`: `handle_key(ctrl-s)` writes, and `window.options.tab_width == 2`.
    - `[keys.insert] "ctrl-c" = "exit_insert"` works in Insert.
    - Overwriting the file with a broken one and applying `ReloadConfig` leaves the old binding working and sets an error message starting `config: `.
    - Overwriting with a valid one and `ReloadConfig` changes behavior, with message `config reloaded`.
    - Startup with a broken file (`load_config`) still gives default keys, and a window attached afterwards has the `config: …` error message.
    - Review Focus 3: type `g` in window A (pending), reload from window B, then press `g` in A. It must not panic, and it must act as a fresh first key (`gg` needs two more presses).
- [ ] **Step 2: Run** `cargo test config` — FAIL.
- [ ] **Step 3: Implement.** `Config::parse` deserializes with serde into a private struct: `options: OptionsLayer`, `keys: BTreeMap<String, BTreeMap<String, toml::Value>>`, `deny_unknown_fields`. Validate the layer. Map `normal/extend/insert` to `Scope`. A value `Boolean(false)` gives `None`; any non-string other than `false` is the "expected an action name or false" error. Otherwise it goes through `binding_by_name`. In `main.rs::run_server`, call `session.load_config(path)` before `run` if `config_path()` is `Some`; `Server` needs a `pub fn session_mut(&mut self) -> &mut Session` (or `bind` takes the path). Keep `Session::new` pure (no file access), so tests never read the real config.
- [ ] **Step 4: Run** `cargo test` — PASS; also `cargo clippy --all-targets -- -D warnings`.
- [ ] **Step 5: Commit** `feat: config.toml with options and keymap overrides, :reload-config`.

---

### Task 5: Per-terminal options: env, `--set`, `:set` (protocol v3)

**Files:**
- Modify: `src/protocol.rs`, `src/client.rs`, `src/main.rs`, `src/server/mod.rs`, `src/core/session.rs`, `src/core/action.rs`, `src/core/typed.rs`, `tests/multiplexer.rs`

**Interfaces:**
- Consumes: `OptionsLayer::set`, `Options::resolve`.
- Produces:
  - `ClientMsg::Hello` gains `env: Vec<(String, String)>` and `cli: Vec<(String, String)>`. `PROTOCOL_VERSION = 3`.
  - `ClientArgs` gains `set: Vec<String>` (raw `name=value`). `Cli` gets repeatable `--set <name=value>`. The client splits on the first `=`. A flag with no `=` is a startup error printed before the terminal is touched. It sends `env` as every `NEO_*` var (UTF-8 only) whose name minus the prefix, lowercased, is a known option name.
  - `Window.layers: WindowLayers { env: OptionsLayer, cli: OptionsLayer, set: OptionsLayer }`.
  - `Session::set_overrides(&mut self, w: WindowId, env: &[(String,String)], cli: &[(String,String)]) -> Vec<String>`. It replaces the env and cli layers (keeping `set`), recomputes `options`, and returns the per-entry errors. Each error is `NEO_TAB_WIDTH: <err>` for env, or `--set <name>: <err>` for cli. Valid entries still apply.
  - `Action::SetOption { name: String, value: String }` sets the window's `set` layer. On error nothing changes and the error shows as an error message. Typed `:set <name> <value>` and `:set <name>=<value>`. Anything else gives `usage: :set <option> <value>`.
  - Recompute order: `resolve(&[&session.config.options, &env, &cli, &set])`. Task 4's reload also recomputes through this path.
  - The server calls `set_overrides` right after `attach` in Hello handling. If there are errors, it joins them with `; ` into one error message on that window.

- [ ] **Step 1: Write failing tests:**
  - Session level: window A with env `tab_width=2` and window B without: A resolves 2, B resolves 4. Config `tab_width = 8` plus env 2 plus cli 3 plus `:set tab_width 5` resolves 8, 2, 3, 5 as each is applied in precedence order (assert each step).
  - `:set tab_width 0` is an error message `tab_width must be 1-16` and the value is unchanged. `:set scrolloff=0` works. `:set` alone gives the usage message.
  - Review Focus 4: `set_overrides` with env `[("tab_width","abc")]` and cli `[("bogus","1"), ("scrolloff","2")]` returns two errors and `scrolloff == 2`.
  - Reattach: after `set_overrides` and `:set indent_width 2`, detach and reattach with new overrides. The old env layer is gone and the `set` layer is kept.
  - `typed.rs`: parse table for `set`.
  - `tests/multiplexer.rs`: a Hello with `cli: [("tab_width","2")]` draws a `\t` line two columns wide. A Hello with an invalid `env` still gets a Draw whose bottom row contains the error text.
  - `wire_format_snapshot` updated for version 3 and the new Hello bytes.
  - `client.rs`: unit test for the env collection (known names only, non-UTF-8 skipped) and for the `--set` split, factoring them as pure functions taking the var list or flag list.
- [ ] **Step 2: Run** `cargo test set_ overrides wire_format multiplexer` — FAIL.
- [ ] **Step 3: Implement** as specified. Keep env and flag parsing in the client, and all validation in the session.
- [ ] **Step 4: Run** `cargo test` — PASS; clippy clean.
- [ ] **Step 5: Commit** `feat: per-terminal options from env, --set flags and :set (protocol v3)`.

---

### Task 6: `neo --kill-server` (protocol v4)

**Files:**
- Modify: `src/protocol.rs`, `src/server/mod.rs`, `src/client.rs`, `src/main.rs`, `src/core/session.rs`, `tests/multiplexer.rs`

**Interfaces:**
- Consumes: `Session::unsaved_lost_by(Closing::Session)`, the buffer-name helper behind the existing `unsaved changes: <names>; add ! to override` message.
- Produces:
  - `ClientMsg::Shutdown { force: bool }`. `PROTOCOL_VERSION = 4`. It may be the first and only message on a connection (no Hello).
  - `Session::try_shutdown(&mut self, force: bool) -> Result<(), String>`. If a modified buffer would be lost and `!force`, it returns `Err("unsaved changes: <names>; use --force to override")`. Otherwise it calls `quit()`.
  - Server: on `Shutdown`, it calls `try_shutdown`. On error it replies `ServerMsg::Exit { error: Some(msg) }` and keeps running. On success it replies `Exit { error: None }`, and the normal reconcile path ends the server and exits attached clients.
  - CLI: `neo --kill-server [--session NAME] [--force]`. It connects without auto-spawning. No server gives the message `no neo server running for session <name>` and exit code 1. It prints a server error and exits 1, or exits 0 on success. `--kill-server` conflicts with `files`, `--space` and `--new-space`.

- [ ] **Step 1: Write failing tests:**
  - `Session::try_shutdown` with a modified buffer: `Err` containing `unsaved changes:` and `use --force`; the session is not finished. With `force = true`, or with no modified buffers: `Ok` and `is_finished()`.
  - `tests/multiplexer.rs`: a client sending only `Shutdown { force: false }` on a clean server receives `Exit { error: None }`, and the server thread's `run` returns `Ok`. With an unsaved edit made by another client, the reply carries the error and the server keeps serving.
  - `wire_format_snapshot` updated for version 4.
  - `main.rs`/client: `--kill-server` against a missing socket returns the `no neo server running` error (test through a client function that takes the socket path).
- [ ] **Step 2: Run** `cargo test shutdown kill_server wire_format` — FAIL.
- [ ] **Step 3: Implement.** The kill path lives in `client.rs` as `pub fn kill_server(session: &str, force: bool) -> anyhow::Result<()>`, reusing `socket_path`, `handshake` and the mismatch hint.
- [ ] **Step 4: Run** `cargo test` — PASS; clippy and fmt clean.
- [ ] **Step 5: Commit** `feat: neo --kill-server (protocol v4)`.

---

### Task 7: Docs and bookkeeping

**Files:**
- Modify: `README.md`, `CLAUDE.md`, memory file `neo-plan3-entry-criteria.md`

- [ ] **Step 1: README.** Replace the "No config file" limitation. Add a "Configuration" section with the schema from Global Constraints, the option table, the env/`--set`/`:set` precedence, the key-string syntax and the full action-name list. Add `:set` and `:reload-config` to the commands table and `--set`/`--kill-server` to the argument table. Update the "server gets stuck" paragraph to use `neo --kill-server`.
- [ ] **Step 2: CLAUDE.md.** Update the architecture notes: the `Keymaps`/`bindings.rs` single source of truth, the options layers, the protocol version, and the roadmap line (plan 3 done). Remove the "duplicated mode index" and "fixed values" notes.
- [ ] **Step 3: Memory.** Remove the three items this plan resolved (BackTab, `--kill-server`, mode-index dup) from `neo-plan3-entry-criteria.md`. Keep the rest, noting they belong to the follow-up fixes plan.
- [ ] **Step 4: Verify** `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check` — all pass.
- [ ] **Step 5: Commit** `docs: configuration guide and plan 3 bookkeeping`.

## Self-review notes

- Spec coverage: options (T1, T5), layering and precedence (T4, T5), `config.toml` (T4), zed-style keymaps (T2, T3, T4), action-name table for Lua (T3), BackTab (T2), mode-index dedupe (T3), `--kill-server` (T6), reload (T4). The Lua layer is left as a gap in the precedence list for Plan 4.
- Type consistency: `Options`/`OptionsLayer` (T1) are used unchanged in T4 and T5. `Keymaps::bind(Scope, &[Key], Option<Binding>)` (T3) is what `Config` produces in T4. `Window.options` (T1) is recomputed through the one resolve path in T5.
