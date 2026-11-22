# neo Plan 5b: Textobjects Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** mini.ai-style textobjects (`a`/`i`, counts, next/last,
edge jumps, custom objects in Lua). They come from a built-in Lua plugin
loaded from a system runtime directory, on top of a few general Lua API
bones in Rust.

**Architecture:**
- **Rust adds only general bones:**
  - a system runtime directory (like `$VIMRUNTIME`) on the runtime path,
    whose `plugin/*.lua` run before `init.lua`
  - window-bound Lua calls for lines and selections
  - `neo.getkey` / `neo.prompt` callbacks
  - `neo.treesitter.matches`
  - textobjects queries in the grammar installer
- **Everything textobject-specific is Lua** under
  `runtime/lua/neo/textobjects/`:
  - the definition format
  - candidate generation
  - mini.ai's ranking
  - key handling
  - built-ins

**Tech Stack:** Rust (existing crates only: mlua/LuaJIT, tree-sitter,
ropey), Lua 5.1/LuaJIT for the plugin, and mise for the install task.

**Spec:** `docs/superpowers/specs/2026-11-22-neo-textobjects-design.md`
(approved). Read it alongside this plan. Its decisions are not repeated
here except where a task needs an exact value.

## Global Constraints

- **Lua positions:** 0-based row and 0-based **byte** column, with exclusive
  ends.
  - `RANGE = { start_row, start_col, end_row, end_col }` (array, 4
    numbers).
  - Columns index the line text without its line ending. Line splitting
    follows ropey, with `text::line_end` for where the text ends.
  - `(row + 1, 0)` includes a line break. Selections set from Lua pass
    through `text::crlf_safe`.
- **System runtime directory**, first existing wins:
  1. `$NEO_RUNTIME`
  2. `<exe dir>/../share/neo/runtime`
  3. `concat!(env!("CARGO_MANIFEST_DIR"), "/runtime")`
- **Runtime path order:** config dir → site dir → `runtimepath` entries →
  system runtime. `package.path` gets each dir's `lua/?.lua;lua/?/init.lua`
  in that order, ahead of LuaJIT's defaults.
- **Plugins:** only the system runtime's `plugin/*.lua` are sourced, sorted
  by file name, before `init.lua`, in every new Lua state.
- **Error copy:**
  - `runtime: <file>: <error>` (a plugin file failed; its layer changes
    are rolled back, and loading continues)
  - `runtime: no runtime directory found (set NEO_RUNTIME)`, once
  - plugin messages: `no <id> textobject found`, `empty <id> textobject`,
    `no textobject <id>`, `textobject search timed out`
- **Default keys** (bound by the plugin in Normal and Extend):
  - `m a`, `m i`, `g [`, `g ]`, then `<id>` read via `neo.getkey`
  - `n` / `l` after the prefix select next/last
  - `esc` cancels
- **Pinned nvim-treesitter-textobjects:**
  `5c7b0263797dfd1bd6202f2b219f3b53a80b2187`, URL
  `https://github.com/nvim-treesitter/nvim-treesitter-textobjects`.
- **Config defaults:** `to.config.n_lines = 500`,
  `to.config.search_method = "cover_or_next"`.
- **No wire changes.** `PROTOCOL_VERSION` stays 5.
- **Checks:** `cargo test` offline. `cargo clippy --all-targets -- -D
  warnings` and `cargo fmt --check` at every commit. Tests needing a
  compiled grammar use `test_support::fixture_runtime()` and skip without
  `cc`.
- **Test plugin path:** tests point the session at the repo's `runtime/` with
  `set_system_runtime(PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime")))`.

## Review Focus

1. **Multibyte and CRLF text under textobjects.** A selection must land on
   the same chars Lua meant, never split `\r\n` or a UTF-8 sequence.
   (Task 2: `set_selections_multibyte_crlf`; Task 6:
   `select_pair_multibyte_crlf`.)
2. **A broken or missing installed runtime.** neo starts, `init.lua` still
   applies, and one message explains it. (Task 1:
   `broken_plugin_file_keeps_init`, `missing_runtime_warns_once`.)
3. **`m a` / `g [` followed by a non-char key or a reload.** No stuck
   awaiting state, no panic, and the next key works normally. (Task 3:
   `getkey_survives_reload`, `getkey_esc_and_ctrl_keys`.)
4. **Several selections where some find nothing.** Those keep their range,
   the others move, and the message appears only when none matched.
   (Task 6: `multi_cursor_partial_match`.)
5. **Textobjects in a file over the time budget, or one without a parser or
   query.** A message rather than a hang or a Lua error. (Task 4:
   `matches_without_parser_is_empty`, `matches_timeout_returns_nil`;
   Task 6: `query_object_without_query_reports_not_found`.)

## File Structure

```
src/paths.rs                      system_runtime_dir() resolution
src/syntax/runtime.rs             runtime_dirs gains the system dir (last)
src/core/session.rs               system_runtime field, set_system_runtime, runtime_dirs
src/core/text.rs                  pos_to_char / char_to_pos (row, byte col) <-> char index
src/core/keyparse.rs              key_name(&Key) -> String (inverse of parse_keys for one key)
src/core/keymap.rs                CharAction::Lua(u32)
src/core/prompt.rs                PromptKind::Lua(u32)
src/core/input.rs                 dispatch the two new variants to Lua
src/lua.rs                        package.path, plugin sourcing, new window calls, LuaCall variants
src/syntax/mod.rs                 Syntax::matches, TsMatch
src/install.rs                    textobjects checkout + copy
src/main.rs                       set_system_runtime at server start
src/textobjects_tests.rs          #[cfg(test)] plugin tests (Fx + real runtime)
runtime/plugin/textobjects.lua    require("neo.textobjects").setup_keys()
runtime/lua/neo/textobjects/init.lua     public API: add, config, select, goto, around/inside/goto_left/goto_right
runtime/lua/neo/textobjects/engine.lua   window, candidate ranking, counts
runtime/lua/neo/textobjects/matchers.lua query / pattern / pair / find -> candidates
runtime/lua/neo/textobjects/builtin.lua  mini.ai default objects + fallback
runtime/lua/neo/textobjects/extra.lua    indent, line, number, buffer, call
tests/fixtures/neotest/queries/neotest/textobjects.scm
mise.toml                         install task
README.md, CLAUDE.md
```

---

### Task 1: System runtime directory, plugin loading, install task

**Files:**
- Modify: `src/paths.rs`, `src/syntax/runtime.rs`, `src/core/session.rs`,
  `src/lua.rs` (`new_state`, `load_config`'s Lua part, `run_lua`'s lazy
  state), `src/main.rs`
- Create: `runtime/plugin/.gitkeep` (removed in Task 6), `mise.toml`
- Test: `src/paths.rs` tests, `src/lua.rs` tests

**Interfaces:**
- Produces:
  - `pub fn system_runtime_dir() -> Option<PathBuf>` and the testable
    `fn system_runtime_dir_in(env: Option<OsString>, exe: Option<PathBuf>, built_in: &Path) -> Option<PathBuf>`
    in `paths.rs`
  - `Session::set_system_runtime(&mut self, dir: PathBuf)` and
    `Session::system_runtime(&self) -> Option<&Path>`
  - `runtime_dirs(config, site, extra, system: Option<&Path>)`
  - `new_state(dirs: &[PathBuf])`, which puts every dir's `lua/` on
    `package.path`
  - `fn source_plugins(lua: &Lua, host: Host, system: Option<&Path>) -> Vec<String>`,
    which returns the error messages

- [ ] **Step 1: Write the failing tests**

`paths.rs`:
```rust
#[test]
fn system_runtime_order() {
    let t = tempfile::tempdir().unwrap();
    let env = t.path().join("env"); let built = t.path().join("built");
    let prefix = t.path().join("prefix");
    let installed = prefix.join("share/neo/runtime");
    for d in [&env, &built, &installed] { std::fs::create_dir_all(d).unwrap(); }
    let exe = Some(prefix.join("bin/neo"));
    assert_eq!(system_runtime_dir_in(Some(env.clone().into()), exe.clone(), &built), Some(env));
    assert_eq!(system_runtime_dir_in(None, exe.clone(), &built), Some(installed));
    assert_eq!(system_runtime_dir_in(None, None, &built), Some(built.clone()));
    assert_eq!(system_runtime_dir_in(None, None, &t.path().join("nope")), None);
}
```

`lua.rs` tests (each uses an `Fx`, a temp system runtime with
`plugin/*.lua`, and `init()`):
- `plugins_run_before_init_lua`: `plugin/a.lua` sets
  `neo.keys.normal["Z"] = ":vsplit"`. `init.lua` sets
  `neo.keys.normal["Z"] = nil`. Pressing `Z` doesn't split (the pane count
  stays 1).
- `plugins_run_in_sorted_order`: `b.lua` sets `neo.o.tab_width = 4`, and
  `a.lua` sets it to `2`. Expect 4.
- `runtime_lua_dir_on_package_path`: the system runtime has
  `lua/sysmod.lua` returning `{v=1}`, and the config dir has
  `lua/shadow.lua`. The system runtime also has `lua/shadow.lua` returning
  `{v="sys"}`, and the config one returns `{v="user"}`. In `init.lua`,
  `assert(require("sysmod").v == 1)` and
  `assert(require("shadow").v == "user")`. No init error.
- `broken_plugin_file_keeps_init`: `plugin/a.lua` is
  `neo.o.tab_width = 3; error("boom")`, and `init.lua` sets
  `neo.o.indent_width = 6`.
  - The message is
    `runtime: <system>/plugin/a.lua: … boom` (prefix `runtime: `,
    contains `a.lua` and `boom`).
  - `indent_width` is 6.
  - `tab_width` is the default (the failed file's layer changes are
    rolled back).
- `missing_runtime_warns_once`: no `set_system_runtime`. After
  `load_config`, the startup error shows
  `runtime: no runtime directory found (set NEO_RUNTIME)`. A second
  `reload_config` shows it again but doesn't duplicate it in one message.
- `plugins_load_without_init_lua`: no `init.lua`, and `plugin/a.lua` binds
  `Z`. `Z` works.

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib system_runtime plugins_ runtime_lua broken_plugin missing_runtime`
Expected: FAIL (functions and behaviour missing).

- [ ] **Step 3: Implement**

- `paths.rs`: resolution exactly per Global Constraints. `exe` is
  `std::env::current_exe()` canonicalized, and its `../share/neo/runtime`
  is relative to the exe's parent dir. Ignore a relative `$NEO_RUNTIME`
  (reuse `absolute_env_dir`).
- `Session`: a new `system_runtime: Option<PathBuf>` field, included last
  in `runtime_dirs_for`.
- `load_config` now always builds a Lua state, even without `init.lua`.
  Plugin files and `init.lua` run inside the one `with_host(Host::Init)`
  sequence, against the same `LuaLayer`:
  - Snapshot the layer (`clone`) before each plugin file and restore it if
    that file errors.
  - A plugin error is collected as `runtime: {path}: {flatten(e)}`
    alongside, not instead of, `init_error`. It shows through the existing
    startup-message path that shows `init.lua: …`.
  - An `init.lua` error still rejects the whole new state, as today.
  - Add a `runtime_errors: Vec<String>` field next to `init_error`, and
    show both.
- The missing-runtime message comes from the same place, when
  `system_runtime` is `None`.
- `run_lua`'s lazily created state (no `load_config` ran) uses
  `new_state(&self.runtime_dirs())` but doesn't source plugins. Only
  `load_config`/`reload_config` do.
- `main.rs`: in `run_server`, `if let Some(d) = neo::paths::system_runtime_dir() { set_system_runtime(d) }`
  before `load_config`. If it's `None`, log the message too.
- `mise.toml`:
  ```toml
  [env]
  PREFIX = "{{env.HOME}}/.local"

  [tasks.install]
  description = "Install neo and its runtime to $PREFIX"
  run = [
    "cargo install --locked --path . --root \"$PREFIX\"",
    "rm -rf \"$PREFIX/share/neo/runtime.new\" && mkdir -p \"$PREFIX/share/neo\" && cp -R runtime \"$PREFIX/share/neo/runtime.new\"",
    "rm -rf \"$PREFIX/share/neo/runtime\" && mv \"$PREFIX/share/neo/runtime.new\" \"$PREFIX/share/neo/runtime\"",
  ]
  ```
  Don't let `[env]` override a `PREFIX` the caller already set: use
  `PREFIX = "{{ get_env(name='PREFIX', default=env.HOME ~ '/.local') }}"`
  if the mise version supports `get_env`, else drop `[env]` and use
  `${PREFIX:-$HOME/.local}` inline. Verify with
  `PREFIX=$(mktemp -d) mise run install` (Step 4).

- [ ] **Step 4: Run the tests and the install task**

Run: `cargo test --lib && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
Expected: PASS.

Run: `P=$(mktemp -d) && PREFIX=$P mise run install && ls $P/bin/neo $P/share/neo/runtime/plugin`
Expected: both paths listed.

- [ ] **Step 5: Commit**

```bash
git add -A src runtime mise.toml
git commit -m "feat: system runtime directory with plugin/*.lua loaded before init.lua"
```

---

### Task 2: Lines and selections from Lua

**Files:**
- Modify: `src/core/text.rs`, `src/lua.rs`
- Test: `src/core/text.rs` tests, `src/lua.rs` tests

**Interfaces:**
- Produces:
  - In `text.rs`:
    - `pub fn pos_to_char(text: &Rope, row: usize, col: usize) -> Result<usize, String>`:
      clamps the row to the last line and the col to the line text's byte
      length. A col inside a multibyte char →
      `Err("column {col} is inside a character on row {row}")`.
    - `pub fn char_to_pos(text: &Rope, ch: usize) -> (usize, usize)`.
      A char inside a line ending maps to `(row, text_len)`.
  - Lua calls, window-bound like `neo.text`:
    - `neo.line_count() -> integer`
    - `neo.lines(first, last) -> {string...}`
    - `neo.selections() -> { {anchor={r,c}, head={r,c}}..., primary=i }`
    - `neo.set_selections(list, primary)`. An entry is either
      `{anchor={r,c}, head={r,c}}` or `{cursor={r,c}}`. A `cursor` entry
      means `Range::put_cursor(pos, len, extend)` on that index's current
      range, with `extend = mode == Extend`. `primary` is 1-based and
      defaults to 1. An empty list errors with
      `set_selections: empty list`.
  - Both read and write the focused pane's selection. The result goes
    through `Selection::new(...).clamp(len)` and then `crlf_safe`.

- [ ] **Step 1: Write the failing tests**

`text.rs`:
```rust
#[test]
fn pos_roundtrip_multibyte_crlf() {
    let r = Rope::from("aé\r\nxy");
    assert_eq!(pos_to_char(&r, 0, 3), Ok(2));          // after é
    assert!(pos_to_char(&r, 0, 2).is_err());           // inside é
    assert_eq!(pos_to_char(&r, 1, 0), Ok(4));
    assert_eq!(pos_to_char(&r, 0, 99), Ok(2));         // clamps to text end
    assert_eq!(char_to_pos(&r, 3), (0, 3));            // inside \r\n
    assert_eq!(char_to_pos(&r, 5), (1, 1));
}
```

`lua.rs`, using `lua(&mut f, …)` on text `"aé\r\nxy\n"`:
- `lines_and_count`:
  `assert(neo.line_count()==3); local l=neo.lines(0,5); assert(#l==3 and l[1]=="aé" and l[2]=="xy" and l[3]=="")`.
- `selections_roundtrip`: select chars 1..2 (`é`) with `f.s` directly.
  Then
  `local s=neo.selections(); assert(s.primary==1 and s[1].anchor[2]==1 and s[1].head[2]==3)`.
- `set_selections_multibyte_crlf`:
  `neo.set_selections({{anchor={0,0},head={1,0}}})` → `f.sel()` is the
  range 0..4, which covers `\r\n` whole.
  `neo.set_selections({{anchor={0,0},head={0,2}}})` → `Err` containing
  `inside a character`.
- `set_selections_cursor_extend`: in Extend mode with the selection 0..1,
  `neo.set_selections({{cursor={1,1}}})` keeps anchor 0, and the head
  reaches past `y`. In Normal mode the same call gives a one-char range
  at `y`.
- `set_selections_multiple_primary`: two entries with `primary=2` →
  `f.s` pane selection has two ranges, and `primary_index()==1`.

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib pos_roundtrip lines_and_count selections_roundtrip set_selections`
Expected: FAIL.

- [ ] **Step 3: Implement** in `text.rs` (using `line_start`/`line_end`) and in
`with_host` next to `neo.text`. Add a `focused_pane_mut` helper beside
`focused_buffer`.

- [ ] **Step 4: Run them to verify they pass** (same command, then the full lib
tests, clippy and fmt). Expected: PASS.

- [ ] **Step 5: Commit** — `git commit -m "feat: neo.lines and neo.selections / set_selections"`

---

### Task 3: `neo.getkey` and `neo.prompt`

**Files:**
- Modify: `src/core/keyparse.rs`, `src/core/keymap.rs`,
  `src/core/prompt.rs`, `src/core/input.rs`, `src/lua.rs`,
  `src/core/action.rs` (only if `run_lua` dispatch needs it)
- Test: `src/core/keyparse.rs`, `src/lua.rs`

**Interfaces:**
- Produces:
  - `pub fn key_name(k: &Key) -> String`. `parse_keys(&key_name(k)) == Ok(vec![k])`
    for every key `parse_keys` accepts. Names follow `parse_keys`' own
    spelling (`"a"`, `"A"`, `"esc"`, `"ctrl-x"`, `"alt-;"`, `"space"`).
  - `CharAction::Lua(u32)` and `PromptKind::Lua(u32)`.
  - `LuaCall::Key(u32, String)` and `LuaCall::Prompt(u32, String)`.
  - The registry table `"neo.pending"` maps id → function. Ids come from a
    per-state counter. An entry is removed when it is called.
  - `neo.getkey(fn)` sets the focused window's
    `keys.awaiting = Some(CharAction::Lua(id))`, keeping the window's
    count and register.
  - `neo.prompt(label, fn)` opens `Prompt` with `PromptKind::Lua(id)`,
    showing `label` as its prefix.
- Behaviour:
  - `awaiting_key` takes the key, resets `win.keys`, and runs
    `run_lua(w, LuaCall::Key(id, key_name(&key)))`. For `Lua`, **every**
    key is passed, not only plain chars.
  - Prompt submit runs `LuaCall::Prompt(id, text)`. Cancel drops the
    entry.
  - An id missing from `neo.pending` (state rebuilt) is a silent no-op.
  - `fn` runs with `Host::Run`, so it can call `getkey`/`prompt` again.

- [ ] **Step 1: Write the failing tests**

- `keyparse.rs`: `key_name_roundtrip` over
  `["a","A","esc","ctrl-x","ctrl-S","alt-;","space","enter","tab","backtab","%"]`.
  Each parses, `key_name` gives back the same string, and that string
  parses to the same key.
- `lua.rs`:
  - `getkey_receives_next_key`: `init` binds
    `neo.keys.normal["m x"] = function(c) neo.getkey(function(k) neo.notify(k .. c) end) end`.
    Keys `3`, `m`, `x`, `_` → message `"_3"`. Then `j` moves normally
    (awaiting cleared).
  - `getkey_esc_and_ctrl_keys`: same binding, then the `esc` key →
    message `"esc1"`. Again with `ctrl-x` → `"ctrl-x1"`.
  - `getkey_chain`: the callback calls `neo.getkey` again. `m x a b` →
    message `"ab"`.
  - `getkey_survives_reload`: `m x`, then `f.s.reload_config()`, then `_`
    → no message, no panic. The next `j` moves.
  - `prompt_submits_text`: bound fn
    `neo.prompt("Left: ", function(t) neo.notify(t) end)`. Type `(`,
    `enter` → message `"("`. With `esc` instead of `enter`, no message.

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib key_name_roundtrip getkey_ prompt_submits`
Expected: FAIL.

- [ ] **Step 3: Implement** as specified. The prompt renderer must show the
label for `PromptKind::Lua`. Store the label in `Prompt` if it has no
prefix field, and follow how `Command`/`Search` choose `:`/`/`.

- [ ] **Step 4: Run them to verify they pass**, plus `cargo test` (the
multiplexer tests touch prompts), clippy and fmt. Expected: PASS.

- [ ] **Step 5: Commit** — `git commit -m "feat: neo.getkey and neo.prompt"`

---

### Task 4: `neo.treesitter.matches`

**Files:**
- Modify: `src/syntax/mod.rs`, `src/core/session.rs`, `src/lua.rs`
- Create: `tests/fixtures/neotest/queries/neotest/textobjects.scm`
- Test: `src/syntax/mod.rs`, `src/lua.rs`

**Interfaces:**
- Produces:
  - `pub struct TsMatch { pub lang: String, pub captures: Vec<(String, std::ops::Range<usize>)> }`,
    with byte ranges.
  - `Syntax::matches(&self, text: &Rope, bytes: Range<usize>, kind: &str, loader: &mut SyntaxLoader, env: &MatchEnv) -> Option<Vec<TsMatch>>`.
    It returns `None` on timeout (`SPANS_BUDGET`). It visits layers that
    intersect `bytes`, using `cursor.set_byte_range`. It calls
    `loader.query(lang, kind)`, compiling on demand. Predicates and
    directives are applied through `predicates::eval`. Ranges come from
    `MatchMeta.ranges`, and **all ranges of the same capture index in one
    match are merged into their spanning range**. Captures are listed by
    name without `@`.
  - `Session::buffer_matches(&mut self, buf: BufferId, kind: &str, rows: Range<usize>) -> Result<Option<Vec<TsMatch>>, String>`.
    It first brings that buffer's syntax up to date (the same per-buffer
    step `update_syntax` uses: detect, reparse if dirty). It returns
    `Ok(Some(vec![]))` with no syntax, parser or query. `kind` must match
    `[a-z_]+`, else `Err("invalid query kind \"{kind}\"")`.
  - Lua: `neo.treesitter.matches(kind, first_row, last_row)` →
    `{ {lang=…, captures={ [name]=RANGE }}… }`, or `nil, "timeout"`.
    Ranges are converted with `text::char_to_pos` after `byte_to_char`.

- [ ] **Step 1: Write the fixture query and failing tests**

`textobjects.scm`:
```scheme
(list) @list.outer
(list (_) @list.inner (_)* @list.inner)
((comment) @comment.outer @comment.inner (#offset! @comment.inner 0 1 0 0))
(string (string_content) @string.inner) @string.outer
```

Tests (skip without `cc` through `fixture_runtime()`):
- `matches_merge_multi_node_capture` (`syntax/mod.rs`): text
  `"(a b c)"` → one match with `list.inner` = bytes 1..6 and `list.outer`
  = 0..7.
- `matches_apply_offset` → `comment.inner` for `"; hi"` starts at byte 1.
- `matches_in_injection_layer`: reuse the injection fixture setup from the
  existing injection tests. A match whose `lang` is the injected language
  appears.
- `matches_without_parser_is_empty` (`lua.rs`): a `.txt` buffer →
  `#neo.treesitter.matches("textobjects",0,10)==0`.
- `matches_timeout_returns_nil`: with `loader.set_budget(Duration::ZERO)`
  (or the spans budget made settable the same way for tests), the Lua call
  returns `nil, "timeout"`.
- `matches_after_edit_in_same_call`: on `"(a)"`, the Lua chunk calls
  `neo.action("delete")` with the selection on `(` (set from
  the test), then `neo.treesitter.matches`. No `update_syntax` runs in
  between, and no `list.outer` match remains.
- `matches_rejects_bad_kind` → `Err` containing `invalid query kind`.

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib matches_`
Expected: FAIL.

- [ ] **Step 3: Implement** by sharing the cursor/progress/timeout code with
`spans` where it falls out naturally (a private helper that runs one
layer's query with a deadline). Don't change `spans`' behaviour.

- [ ] **Step 4: Run them to verify they pass**, plus full tests, clippy and
fmt. Expected: PASS.

- [ ] **Step 5: Commit** — `git commit -m "feat: neo.treesitter.matches"`

---

### Task 5: Textobjects queries in the installer

**Files:**
- Modify: `src/install.rs`, `src/main.rs` (Installer construction)
- Test: `src/install.rs` tests

**Interfaces:**
- Produces:
  - `pub const NVIM_TS_TEXTOBJECTS_URL` and `NVIM_TS_TEXTOBJECTS_REV`,
    with values per Global Constraints.
  - `Installer` fields `textobjects_url: String` and
    `textobjects_rev: String`.
  - The checkout lives at `cache/nvim-treesitter-textobjects`, fetched
    like `ensure_nvim` (only when HEAD differs) and at most once per run.
  - `copy_queries(lang, files: &[PathBuf])` and
    `install_inherits(lang, files: &[PathBuf])` now take file lists.
  - `fn query_files(&mut self, lang, dir: Option<&Path>) -> Result<Vec<PathBuf>, InstallError>`
    returns `scm_files(dir)`. If those lack a `textobjects.scm`, it also
    adds the checkout's `queries/<lang>/textobjects.scm` when that file
    exists. It fetches the checkout only when needed.
  - `source_key` for nvim sources becomes
    `nvim-treesitter@{rev}+textobjects@{rev}`. The user form is unchanged.

- [ ] **Step 1: Write the failing tests** (extend the fake checkouts with a
`fake_textobjects(e, &[("python/textobjects.scm", "; inherits: ecma\n(x) @function.outer")])`
helper):
- `installs_textobjects_query`: after installing `python`,
  `site/queries/python/textobjects.scm` exists, next to its
  `highlights.scm`.
- `textobjects_inherits_installs_dep`: `ecma` is installed first.
- `user_textobjects_wins`: a user grammar whose `queries` dir has its own
  `textobjects.scm` keeps that file's content.
- `textobjects_fetched_once_per_run`: install two languages and count
  `git` fetches of the textobjects repo through the existing fake-git log
  → 1.
- `source_key_records_both_pins`.

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib install`
Expected: the new tests FAIL.

- [ ] **Step 3: Implement.**

- [ ] **Step 4: Run them to verify they pass**, plus full tests, clippy and
fmt.

- [ ] **Step 5: Commit** — `git commit -m "feat: install nvim-treesitter-textobjects queries"`

---

### Task 6: The textobjects plugin: definitions, engine, select

**Files:**
- Create:
  - `runtime/plugin/textobjects.lua`
  - `runtime/lua/neo/textobjects/{init,engine,matchers}.lua`
  - `src/textobjects_tests.rs` (`#[cfg(test)] mod textobjects_tests;` in
    `lib.rs`)
- Delete: `runtime/plugin/.gitkeep`
- Test: `src/textobjects_tests.rs`

**Interfaces:**
- Consumes:
  - Task 1 (plugin loading)
  - Task 2 (`neo.lines`, `neo.line_count`, `neo.selections`,
    `neo.set_selections`)
  - Task 3 (`neo.getkey`, `neo.prompt`)
  - Task 4 (`neo.treesitter.matches`)
- Produces (Lua, `local to = require("neo.textobjects")`):
  - `to.add(defs)`. Values are definition tables or `false`. Errors:
    - `textobject "<id>": expected exactly one of query, pattern, pair, find`
    - `textobject "<id>": inner needs pattern`
    - `textobject "<id>": inner needs exactly two () positions`
  - `to.config = { n_lines = 500, search_method = "cover_or_next" }`.
  - `to.select(ai, id, { count = n, search = method })` returns a boolean
    (whether anything was found).
  - `to.around(count)` and `to.inside(count)`. Each calls `neo.getkey`.
    A key `n`/`l` sets the search to `next`/`prev` and reads one more key.
    `esc` cancels. Any other key is the id.
  - `to.setup_keys()`: called by `plugin/textobjects.lua`. It binds
    `neo.keys.normal["m a"] = to.around` and `["m i"] = to.inside`.
    `[keys.normal]` binds Extend too.
  - `to.goto_*` comes in Task 7.
- Candidate model, internal to `engine.lua`:
  - `{ a = {s, e}?, i = {s, e}? }`, where `s`/`e` are **byte offsets into
    the window text**: lines `first..last` joined with `"\n"`.
  - Window `first = max(0, ref_row - n_lines)` and
    `last = min(line_count, ref_end_row + n_lines + 1)`.
  - Convert to and from RANGE through a line-start offset table.

- [ ] **Step 1: Write the failing tests** (`src/textobjects_tests.rs`)

Helper `tx(text) -> Fx`: `fx(80, 24)`, `set_system_runtime(repo runtime)`,
`load_config(empty temp config dir)`, `open_text(text)`. Then `keys(&mut f, "m a (")`
feeds keys by `keyparse` names separated by spaces. Assert with
`f.sel()` ranges (char indices), using the Task 2 helpers for expected
values. Each test uses a definition added through
`lua(&mut f, "require('neo.textobjects').add{…}")`, so this task doesn't
depend on Task 7's built-ins. The fixture: `(` = `{pair={"(",")"}}`,
`q` = `{pair={{'"','"'},{"'","'"}}}`.

- `select_pair_around_inside`: `"f(a, b)"`, cursor on `a` → `m a (`
  selects 1..7, and `m i (` selects 2..6.
- `count_grows_to_enclosing`: `"((x))"`, cursor on `x` → `2 m a (` = 0..5.
  `m a (` twice = 1..4 then 0..5 (a candidate equal to the reference
  isn't covering).
- `next_and_last`: `"(a) x (b) (c)"`, cursor on `x` → `m a n (` = `(b)`,
  `m a l (` = `(a)`, and `2 m a n (` = `(c)`.
- `cover_or_next_default`: cursor on `x` with no covering pair →
  `m a (` selects `(b)`.
- `search_methods`: set `to.config.search_method` to each of
  `cover`, `cover_or_prev`, `cover_or_nearest`, `next`, `prev` and
  `nearest` on `"(a)  x   (b)"`. Expected:
  - `cover` → not found, message `no ( textobject found`
  - `cover_or_prev` → `(a)`
  - `cover_or_nearest` → `(a)`, since its distance (2) is smaller than 3
  - `next` → `(b)`
  - `prev` → `(a)`
  - `nearest` → `(a)`
- `identical_delims_pair_consecutive`: `'a "b" c "d"'`, cursor on `c` →
  `m i q` selects ` c ` (between the 2nd and 3rd quote), per mini.ai.
- `pattern_with_inner`: add
  `Q={pattern=[[(["'])%1%1.-%1%1%1]], inner="^...().-()...$"}` on
  `'x = """doc"""'`, cursor in `doc` → `m i Q` = `doc` and `m a Q` = the
  whole literal.
- `pattern_alternatives_multiline`: `{pattern={"<<.->>", "%[%[.-%]%]"}}`
  over `"[[a\nb]]"` → `m a <id>` spans both lines.
- `query_object`: with `fixture_runtime()` (skip without `cc`), add
  `L={query={a="@list.outer", i="@list.inner"}}` on `"(a (b c) d)"`,
  cursor on `b` → `m a L` = `(b c)` and `m i L` = `b c`.
- `query_object_without_query_reports_not_found`: the same definition on
  a `.txt` buffer → message `no L textobject found`, and the selection is
  unchanged.
- `find_object_and_error`: `B={find=function(ctx) return {{a=ctx.buffer_range}} end}`
  selects everything. A `find` that errors → the message starts with
  `lua:`, and the selection is unchanged.
- `input_object`: `{input={"L: ","R: "}, pair={"%1","%2"}}` → keys
  `m a ?`, then type `<`, `enter`, `>`, `enter` on `"x <y> z"` → `<y>`.
  `esc` at the first prompt → unchanged, no message.
- `empty_object`: `"()"`, cursor on `(` → `m i (` keeps the selection,
  and the message is `empty ( textobject`.
- `multi_cursor_partial_match`: cursors on `a` in `"(a) b"` and on `b` →
  `m a (` with `search_method="cover"` → the first becomes `(a)`, the
  second is unchanged, and there's no message.
- `select_pair_multibyte_crlf`: `"(é\r\nx)"` → `m i (` = chars 1..5, with
  the CRLF whole.
- `unknown_id`: `m a Z` (undefined, alphanumeric) → message
  `no textobject Z`.
- `add_validation`: `to.add{x={pair={"(",")"},find=print}}` errors with
  `textobject "x": expected exactly one of query, pattern, pair, find`.
  `to.add{x=false}` removes `x`.
- `extend_mode_replaces`: in Extend mode, `m a (` replaces the selection
  (doesn't union it).
- `user_can_unbind_default_keys`: `init.lua` sets
  `neo.keys.normal["m a"] = nil`. `m a (` does nothing.

- [ ] **Step 2: Run them to verify they fail**

Run: `cargo test --lib textobjects_tests`
Expected: FAIL (no plugin).

- [ ] **Step 3: Implement `matchers.lua`**: `candidates(def, ai, win, ctx) -> {cand...}`.
- **query:** `neo.treesitter.matches("textobjects", win.first, win.last)`.
  For each match and each name in `def.query[ai]` (string or list, `@`
  stripped), add `{[ai] = range}`. A `nil, "timeout"` result raises the
  sentinel error that `select` turns into `textobject search timed out`.
- **pattern:** for each alternative, `init = 1`. Loop
  `s, e = text:find(pat, init)` and record `{a = {s-1, e}}`, adding `i`
  from `text:sub(s, e):match(def.inner)` positions when `inner` is set
  (`i` = `a` otherwise). Continue with `init = s + 1`.
- **pair:**
  - **Single-char, distinct open/close:** pattern `"%b" .. open .. close`
    (escaped), with `i` = inside the delimiters.
  - **Identical delimiters:** consecutive occurrences on the same line.
    Each adjacent pair of occurrences is a candidate.
  - **Multi-char delimiters:** lazy `open .. ".-" .. close`, each escaped.
- **find:** call it with `ctx`. Convert RANGEs to window offsets, and drop
  regions outside the window.
- **input:** answers substitute `%1`… into `pair` strings literally and
  into `pattern` strings escaped (`%p` → `%%p`).

- [ ] **Step 4: Implement `engine.lua`**: `pick(cands, ai, ref, method, count)`.

```
covers(c, ref): c.s <= ref.s and c.e >= ref.e and not (c.s == ref.s and c.e == ref.e)
next:  c.s >= ref.e   -- strictly after, no overlap
prev:  c.e <= ref.s
best cover: smallest (e - s), then smallest s
best next:  smallest s, then smallest (e - s)
best prev:  largest e, then smallest (e - s)
nearest among next/prev: smaller gap (next: c.s - ref.e, prev: ref.s - c.e); tie -> next
cover_or_X: cover if any, else X
count N: repeat N times with ref := previous result; stop (not found) if a step finds nothing
```

Candidates with no region of the requested type are skipped. An empty
region (`s == e`) found as the result reports `empty <id> textobject`.

- [ ] **Step 5: Implement `init.lua`**:
- `select` runs once per selection from `neo.selections()`. The reference
  is the selection's `{from, to}`.
- It builds the window, candidates and pick for each, then calls
  `neo.set_selections` once with the results. Unmatched selections are
  kept.
- A forward `{anchor = start, head = end}` is set for each match.
- `input` prompts are asked once, before searching, through chained
  `neo.prompt` calls.
- Messages: only when no selection matched (or for empty/unknown/timeout),
  through `neo.notify(msg, true)` for errors.

- [ ] **Step 6: Run them to verify they pass**

Run: `cargo test --lib textobjects_tests && cargo clippy --all-targets -- -D warnings && cargo fmt --check`
Expected: PASS.

- [ ] **Step 7: Commit** — `git commit -m "feat: textobjects plugin (definitions, mini.ai search, m a / m i)"`

---

### Task 7: Goto, built-in objects and `extra`

**Files:**
- Create: `runtime/lua/neo/textobjects/{builtin,extra}.lua`
- Modify: `runtime/lua/neo/textobjects/init.lua`
- Test: `src/textobjects_tests.rs`

**Interfaces:**
- Produces:
  - `to.goto(side, ai, id, opts)` with `side ∈ {"left","right"}`.
  - `to.goto_left(count)` and `to.goto_right(count)` are bound to `g [` and
    `g ]`, and read `[n|l] <id>` like `around`.
  - `require("neo.textobjects.extra")` returns
    `{ indent, line, number, buffer, call }` definition tables.
- **Goto:** finds the `a` region (mini.ai's goto uses `around`) and sets `{cursor = start}` for left and `{cursor = last char}` for
  right. `last char` is the position of the char before `e`. The
  `cursor` entries make Extend mode extend (Task 2).
- **Built-ins** (registered with `to.add` when `neo.textobjects` loads):

| id | definition |
|---|---|
| `)` `]` `}` `>` | `pair = {open, close}` |
| `(` `[` `{` `<` | `pattern = "%b()"` (per bracket), `inner = "^.%s*().-()%s*.$"` |
| `b` | `pair = { {"(",")"}, {"[","]"}, {"{","}"} }` |
| `"` `'` `` ` `` | `pair = {q, q}` |
| `q` | `pair` of all three quotes |
| `?` | `input = {"Left edge: ", "Right edge: "}, pair = {"%1", "%2"}` |
| `t` | `pattern = "<([%p%w]-)%f[^<%w][^<>]->.-</%1>", inner = "^<.->().*()</[^/]->$"` |
| `f` | `pattern = "%f[%w_%.][%w_%.]+%b()", inner = "^.-%(().*()%)$"` |
| `a` | `find`: argument (below) |
| fallback | an undefined id matching `^[%p%s]$` behaves as `pair = {id, id}` |

- **Argument `find`:**
  - For each `%b()`/`%b[]`/`%b{}` match in the window, split its inside at
    top-level commas, skipping nested brackets and quoted strings.
  - Each piece's `i` is the piece with surrounding whitespace trimmed.
  - Its `a` is `i` plus the following comma and whitespace. For the last
    piece of several, it is `i` plus the preceding comma and whitespace.
    A sole argument's `a` equals `i`.
- **`extra`:**
  - `line`: `a` is the line text, and `i` is the line text without leading
    whitespace. `count` lines aren't special: count iterates as usual.
  - `buffer`: `a` is the whole buffer, and `i` drops leading/trailing
    blank lines.
  - `number`: `pattern = "%-?%d+%.?%d*"` with `inner = "^%-?()%d+()"`.
  - `indent`: a `find` that, for the reference row with indent `k`, takes
    the maximal block of rows around it with indent `>= k`, blank rows
    included but trimmed at the ends. `i` is that block. `a` adds the
    nearest less-indented line above and below, when present.
  - `call`: the `f` pattern without dots,
    `"%f[%w_][%w_]+%b()"`.

- [ ] **Step 1: Write the failing tests** (these use the built-ins with no
`to.add` in the test):
- `goto_left_right`: `"x (a b) y"`, cursor on `a` → `g [ (` puts the
  cursor on `(`, and `g ] (` puts it on `)`. In Extend mode from `a`,
  `g ] (` selects `a b)`.
- `goto_next`: `g ] n (` jumps to the next pair's end.
- `open_bracket_trims_whitespace`: `"( a )"` → `m i (` = `a`, and
  `m i )` = ` a `.
- `b_and_q_aliases`, `tag_object` (`"<p>hi</p>"` → `m i t` = `hi`),
  `function_call` (`"x = foo.bar(1, 2)"` → `m a f` = `foo.bar(1, 2)` and
  `m i f` = `1, 2`).
- `argument_object`: `"f(a, g(b, c), d)"`, cursor on `b` →
  `m i a` = `b`, `m a a` = `b, `. Cursor on `d` → `m a a` = `, d`.
- `punctuation_fallback`: `"x_y_z"`, cursor on `y` → `m i _` = `y`.
- `prompt_object`: `m a ?` with `<` and `>` (covered in Task 6 through
  `input`; here only check that `?` is bound by default).
- `extra_objects`: `to.add{ i = extra.indent, l = extra.line, N = extra.number, B = extra.buffer }`,
  then one assertion each:
  - `indent` on a nested block selects the block's body
  - `line` on `"  ab"` (`m i l`) = `ab`
  - `number` on `"x -12.5 y"` (`m a N`) = `-12.5` and `m i N` = `12`
  - `buffer` on `"\n a\n\n"` (`m i B`) = ` a`
- `user_nvim_config_ports`: `init.lua` holds the user's nvim
  `custom_textobjects` translated (the README block from Task 8, minus
  `d`). It loads without error, and `m a e` on `"fooBar"`, cursor on `B`,
  selects `Bar`.

- [ ] **Step 2: Run them to verify they fail.** Run: `cargo test --lib textobjects_tests`.
- [ ] **Step 3: Implement** `builtin.lua`, `extra.lua` and goto.
- [ ] **Step 4: Run them to verify they pass**, plus full tests, clippy and
  fmt.
- [ ] **Step 5: Commit** — `git commit -m "feat: built-in textobjects, goto, neo.textobjects.extra"`

---

### Task 8: Docs and acceptance

**Files:**
- Modify: `README.md`, `CLAUDE.md`, this plan (Known omissions)

- [ ] **Step 1: README**
  - **Build and run:** `mise run install` (`PREFIX`), `NEO_RUNTIME`, and
    running from a checkout.
  - **A new "Textobjects" section:**
    - the key table
    - the built-ins
    - the definition format, with all four matchers plus `inner`/`input`
      and `false`
    - search methods and `n_lines`
    - `extra`
    - the user's nvim config translated
    - the note that grammars installed before this need
      `neo --install-grammar <lang>` again
  - **Lua API:** `neo.lines`, `neo.line_count`, `neo.selections`,
    `neo.set_selections`, `neo.getkey`, `neo.prompt`,
    `neo.treesitter.matches`, with positions explained once.
  - **Runtime path:** the system runtime added last, and `plugin/` loading.
  - **Limitations:** remove "No textobjects". Add "no diagnostic textobject
    until LSP".

  Translated config block for the README (the `user_nvim_config_ports`
  test uses it):
  ```lua
  local to = require("neo.textobjects")
  local extra = require("neo.textobjects.extra")
  to.config.n_lines = 500
  to.add {
    o = { query = { a = { "@block.outer", "@conditional.outer", "@loop.outer" },
                    i = { "@block.inner", "@conditional.inner", "@loop.inner" } } },
    A = { query = { a = "@assignment.outer", i = "@assignment.inner" } },
    m = { query = { a = "@function.outer",   i = "@function.inner" } },
    c = { query = { a = "@comment.outer",    i = "@comment.inner" } },
    C = { query = { a = "@class.outer",      i = "@class.inner" } },
    Q = { pattern = [[(["'])%1%1.-%1%1%1]], inner = "^...().-()...$" },
    e = { pattern = { "%u[%l%d]+%f[^%l%d]", "%f[%S][%l%d]+%f[^%l%d]",
                      "%f[%P][%l%d]+%f[^%l%d]", "^[%l%d]+%f[^%l%d]" } },
    i = extra.indent, l = extra.line, N = extra.number, B = extra.buffer,
    f = extra.call,   -- no dots in the name; the built-in f allows dots
    F = { pattern = "%f[%w_%.][%w_%.]+%b()", inner = "^.-%(().*()%)$" },
  }
  ```
- [ ] **Step 2: CLAUDE.md:** in Architecture, add the system runtime
  directory, plugin loading and the new Lua bones (one bullet each). Mark
  5b done in the roadmap.
- [ ] **Step 3: Known omissions** (below). Check them against what was built.
- [ ] **Step 4: Manual acceptance:**
  1. `cargo run -- --install-grammar python`, then open a Python file.
  2. With the translated config in `~/.config/neo/init.lua`, check
     `m a m`, `m i m`, `m a n m` and `g ] m`.
  3. Run `neo --kill-server` first.
- [ ] **Step 5: Run** `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`. Expected: PASS.
- [ ] **Step 6: Commit** — `git commit -m "docs: textobjects, runtime directory, Lua API"`

## Known omissions (5b)

- No diagnostic textobject (`d`) until LSP (Plan 6).
- No surround, dot-repeat or jumplist.
- `pair` doesn't skip escaped delimiters, and identical delimiters pair only
  within one line (mini.ai's behaviour).
- `pattern` and `pair` searches cover only the search window (`n_lines`
  around each selection; selections whose windows overlap share their
  union). `query` and `find` objects larger than it are found.
- Because overlapping selections share a window, one cursor's `next`/`prev`
  or count result can reach objects up to `n_lines` past its own window when
  another cursor is nearby.
- A `query`/`find` object that grows the window is re-read per selection
  group: one huge object (say a class spanning a 200k-line file) with many
  far-apart cursors costs one whole-file read per group.
- Only the system runtime directory's `plugin/` is sourced, not other
  runtime dirs'.
