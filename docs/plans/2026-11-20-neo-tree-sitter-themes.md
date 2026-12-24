# neo Plan 5a: Tree-sitter Highlighting and Themes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Syntax highlighting from tree-sitter grammars loaded at runtime, following Neovim's conventions:
- nvim-treesitter's queries, capture names, predicates and `; extends`/`; inherits:` rules
- user query overrides in `~/.config/neo/queries`
- themes as TOML files plus Lua highlight groups with per-pane namespaces
- a grammar installer, with auto-install

**Architecture:**
- **New top-level modules:**
  - `src/highlight/` holds the pure highlight-group model: attributes, theme files, layer stack, namespaces and resolution.
  - `src/syntax/` holds runtime-path lookup, filetypes, language loading (`libloading`), query resolution, predicates, parsing with injections, and the highlighter.
  - `src/install.rs` is the grammar installer. It runs in the client process.
- **Ownership:**
  - `Session` owns a `SyntaxLoader` (caches) and a `Highlights` stack.
  - Each `Buffer` owns an `Option<Syntax>`. Buffer mutations apply tree edits, and `Session::update_syntax` reparses dirty buffers once per server event, before rendering.
- **Rendering and auto-install:**
  - Rendering asks the buffer's `Syntax` for spans over the visible range and resolves them to styles through the pane's namespace.
  - Auto-install is a request queue on `Session`. The server drains it, spawns `neo --install-grammar` children, and feeds completions back through the existing `mpsc` event channel.

**Tech Stack:**
- `tree-sitter` (0.27), `libloading`, `streaming-iterator`: add each with `cargo add`.
- Existing: `mlua` (LuaJIT, used for Lua patterns and custom predicates) and `toml`.
- External tools at install time only: `git` and the `tree-sitter` CLI. Tests use a C compiler (`cc`) when present.

**Spec:** `docs/superpowers/specs/2026-11-20-neo-tree-sitter-themes-design.md` (approved). Read it alongside this plan. Its decisions are not repeated here except where a task needs an exact value.

## Global Constraints

- Vocabulary: a split inside a terminal window is a **pane**. A **Window** is one terminal client. nvim "window" APIs map to panes (`neo.api.pane_set_hl_ns`).
- Runtime path, in order:
  1. config dir (`$XDG_CONFIG_HOME/neo`)
  2. site dir (`$XDG_DATA_HOME/neo/site`, else `~/.local/share/neo/site`)
  3. `config.toml` `runtimepath = [...]` entries, with `~` expanded
- Cache dir: `$XDG_CACHE_HOME/neo`, else `~/.cache/neo`.
- `Session::new` reads no files. Paths come from `main.rs` (`set_site_dir`, `load_config`).
- Global highlight stack, lowest to highest:
  1. built-in default theme: its UI groups always, its `@` groups only when no theme is selected
  2. selected theme file
  3. `config.toml` `[highlight.*]`
  4. Lua layer (`set_hl(0, …)` from `init.lua` and at runtime)

  A higher layer replaces a whole group. Namespaced groups (`ns ≠ 0`) live only in the Lua layer.
- `link = "X"`: start from X's fully resolved style, then the group's own keys override it.
- Name fallback: `@a.b.lang` → `@a.b` → `@a` → none. Each step checks the pane's namespace before the global groups.
- Colors:
  - `"#rrggbb"` → `Color::Rgb`
  - integer 0–255 → `Color::Indexed`
  - ANSI names → `Indexed(0..=15)`: `black red green yellow blue magenta cyan white`, then `bright_` + each
  - `"none"` → `Color::Reset`
- The built-in default theme uses only ANSI names, `Reset` and attributes.
- Top-level `config.toml` keys added: `theme`, `runtimepath`, `auto_install` (default `true`), plus the tables `[highlight.<group>]`, `[filetype.extension]`, `[filetype.filename]` and `[grammar.<lang>]`. `[options]` and `[keys.*]` are unchanged.
- Protocol bumps to **5**.
- Error copy, on the message line and in the log:

  | Prefix | Shape |
  |---|---|
  | `config:` | `config: theme "X" not found` |
  | `theme:` | `theme: <file>: <msg>` |
  | `query:` | `query: <lang>/<kind>: <file>:<line>: <msg>` |
  | `treesitter:` | `treesitter: <lang>: parser ABI N unsupported (neo supports A-B)`<br>`treesitter: install <lang> failed: <msg>` |
- Pinned nvim-treesitter commit: `9a168f6357ed21c3a636e1727bc7d382abc451b8`. URL: `https://github.com/nvim-treesitter/nvim-treesitter`.
- `cargo test` must pass offline. Tests needing a compiled grammar build the fixture grammar with `cc` and **skip with an `eprintln!` note** when `cc` is missing.
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check` pass at every commit.

## Review Focus

1. **Editing a highlighted buffer with multibyte or CRLF text.** The incremental tree must equal a fresh parse, or highlights drift onto the wrong characters. (Task 8: `incremental_matches_fresh_parse`.)
2. **Undo/redo/earlier/later in a highlighted buffer.** These mutate text outside `Buffer::edit`, and the tree must follow. (Task 8: `undo_redo_keep_tree_in_sync`.)
3. **nvim-treesitter queries using things neo lacks** (an unknown predicate, a vim regex Rust can't compile). The language must still highlight, with one warning, instead of failing entirely. (Task 7: `unknown_predicate_degrades`, `untranslatable_regex_disables_pattern_only`.)
4. **Pathologically large or deep files.** Parsing and querying give up within the budget, and the text draws unstyled. The server never hangs. (Task 8: `parse_budget_exceeded_leaves_unhighlighted`.)
5. **Auto-install with `git` missing or for a language nobody provides.** One message per language at most (none for unknown languages), no retry loop, and `:reload-config` resets it. (Task 12: `install_failure_not_retried_until_reload`, `unknown_language_is_silent`.)

## File Structure

```
src/highlight/mod.rs      HlAttrs, Color parsing, Highlights stack, namespaces, resolve
src/highlight/theme.rs    Theme file parse and runtime-path scan
src/highlight/default.toml built-in default theme (ANSI only)
src/syntax/mod.rs         SyntaxLoader (runtime path, caches), Syntax (layers), update, spans
src/syntax/runtime.rs     runtime path helpers (`~` expansion, dir list)
src/syntax/filetype.rs    built-in + user filetype tables, injection-language aliases
src/syntax/language.rs    libloading, ABI check, load cache
src/syntax/queries.rs     query file resolution (modelines, extends, inherits), compile, cache
src/syntax/predicates.rs  predicate + directive evaluation, vim-regex translation, Lua patterns
src/syntax/edit.rs        ChangeSet → tree_sitter::InputEdit conversion
src/install.rs            grammar installer (git, tree-sitter CLI, parsers.lua, queries)
tests/fixtures/neotest/   fixture grammar: grammar.js, generated src/, queries/
tests/support/grammar.rs  builds the fixture .so once (OnceLock), or None when no `cc`
```

Modify:
- `src/render/{style,mod}.rs`, `src/client.rs`, `src/protocol.rs`
- `src/config.rs`, `src/paths.rs`, `src/main.rs`, `src/server/mod.rs`, `src/lua.rs`
- `src/core/{session,buffer,action}.rs`
- `README.md`, `CLAUDE.md`

---

### Task 1: Truecolor and text attributes on the wire

**Files:**
- Modify: `src/render/style.rs`, `src/client.rs` (`to_ct_color`, `queue_style`), `src/protocol.rs` (version and snapshot)

**Interfaces:**
- Produces:
  - `Color::Rgb(u8, u8, u8)`.
  - `Style { fg, bg, reverse, bold, italic: bool, underline: bool, strikethrough: bool }`.
  - `PROTOCOL_VERSION = 5`.

- [ ] **Step 1: Write failing tests.**
  - `client.rs`: `paint_emits_rgb_and_italic`: a cell with `fg: Color::Rgb(1,2,3), italic: true` paints a string containing `"\x1b[38;2;1;2;3m"` and `"\x1b[3m"`.
  - `protocol.rs`: update `wire_format_snapshot` to assert `PROTOCOL_VERSION == 5`, and add an `Rgb` fg cell to the snapshot value. Regenerate the expected bytes.
- [ ] **Step 2: Run** `cargo test paint_ wire_format` and expect FAIL.
- [ ] **Step 3: Implement.** `Rgb` maps to `CtColor::Rgb{r,g,b}`. `queue_style` emits `Italic`, `Underlined` and `CrossedOut` when set. Keep `CURSOR_STYLE` etc. compiling: new fields default to false.
- [ ] **Step 4: Run** `cargo test` and expect PASS.
- [ ] **Step 5: Commit** `feat: truecolor and italic/underline/strikethrough styles (protocol v5)`.

---

### Task 2: Highlight-group model and theme files (pure)

**Files:**
- Create: `src/highlight/mod.rs`, `src/highlight/theme.rs`, `src/highlight/default.toml`; register `pub mod highlight` in `src/lib.rs`

**Interfaces:**
- Consumes: `Color`, `Style` (Task 1).
- Produces:
  - `#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)] pub struct HlAttrs { fg: Option<Color>, bg: Option<Color>, bold: Option<bool>, italic: Option<bool>, underline: Option<bool>, strikethrough: Option<bool>, reverse: Option<bool>, link: Option<String> }`. All fields are pub.
  - `pub fn parse_color(v: &toml::Value) -> Result<Color, String>`, and `HlAttrs::from_toml(t: &toml::Table) -> Result<HlAttrs, String>`. Unknown key: `unknown key <k>`.
  - `HlAttrs::overlay(&self, base: Style) -> Style`. Applies only the `Some` fields. `link` is not handled here.
  - `pub type Groups = BTreeMap<String, HlAttrs>`.
  - `pub struct Theme { pub name: String, pub groups: Groups }`, and `Theme::parse(text: &str) -> Result<Theme, String>`. Top-level `name` is a required string. Every other top-level key must be a table and is one flat group name.
  - `pub fn find_theme(dirs: &[PathBuf], name: &str) -> Result<Theme, String>`. It scans `dir/themes/*.toml` in dir order, then file-name order, and the first `name` match wins. A file whose `name` can't be read is skipped and contributes `theme: <file>: <msg>` to the not-found error.
  - `pub fn default_theme() -> Theme` parses the embedded `default.toml`. It panics only if the embedded file is invalid, and a unit test guards that.
  - `pub struct Highlights { … }` with:
    - `Highlights::new(theme: Option<Theme>, config: Groups, lua: &BTreeMap<u32, Groups>) -> Result<Highlights, String>`. It validates link cycles: `link cycle: A -> B -> A`.
    - `Highlights::resolve(&self, ns: u32, name: &str) -> Style`.
    - `Highlights::ui(&self, name: &str) -> Style`, equivalent to `resolve(0, name)`.
  - Resolution starts from `Style::default()`, and missing groups resolve to it.

- [ ] **Step 1: Write failing tests** (in `highlight/mod.rs` and `theme.rs`):
  - `colors`: `"#c678dd"` → `Rgb(0xc6,0x78,0xdd)`, `238` → `Indexed(238)`, `"bright_black"` → `Indexed(8)`, `"red"` → `Indexed(1)`, `"none"` → `Reset`. `"#12345"`, `256` and `"pink"` are errors.
  - `theme_parse_flat_names`: the spec's sample theme. `groups["@keyword.function.python"].bold == Some(true)`. There are exactly 4 groups, and `name == "Sample Dark"`. A theme with no `name` is an error, and `["@keyword"] foo = 1` errors containing `@keyword: unknown key foo`.
  - `link_then_override`: `@string { fg=green, italic=true }`, `@string.prefix { link="@string", fg=red }` → `fg=Indexed(1)`, `italic=true`.
  - `fallback_chain`: `resolve(0, "@keyword.function.python")` with only `@keyword` defined returns `@keyword`'s style.
  - `layers_replace_whole_group`: theme `@keyword {fg=red, bold=true}`, config `@keyword {italic=true}` → `bold == false`, `italic == true`, `fg == Reset`.
  - `default_ui_under_theme_but_not_syntax`: theme without `Selection` → `ui("Selection").bg == Indexed(8)`. Theme without `@string` → `resolve(0,"@string") == Style::default()`. With no theme, `@string` has the default theme's fg.
  - `namespace_overrides_global`: Lua ns 2 has `@keyword {fg=blue}` and global has `@keyword {fg=red}`. Then `resolve(2, "@keyword.lua").fg == Indexed(4)` and `resolve(0, …) == red`. The pane namespace wins at every fallback step before global: ns 2 `@keyword`, global `@keyword.function`, query `@keyword.function` → global's wins, because the fallback step comes first.
  - `link_cycle_rejected`: `A link B`, `B link A` → `Err` containing `link cycle`.
  - `find_theme_first_dir_wins`: two temp dirs, both `themes/x.toml` with `name="T"` and different fg. The first is returned. Unknown name → `Err("theme \"Nope\" not found")`.
  - `default_theme_is_ansi_only`: every color in `default_theme()` is `Reset` or `Indexed(0..=15)`. Groups `Selection`, `ErrorMsg`, `Cursor` exist with the spec's values (`bright_black` bg, `red` fg, `reverse=true`).
- [ ] **Step 2: Run** `cargo test --lib highlight` and expect FAIL.
- [ ] **Step 3: Implement.** Resolve `link` recursively with the same `ns`, with a depth guard of 32 (cycles are already rejected). In `default.toml`, the UI groups are those not starting with `@`. Fill in the syntax colors from the spec's list (`@keyword` magenta, `@string` green, `@comment` bright_black italic, `@function` blue, `@type` yellow, `@constant`/`@number` cyan) plus any others you judge useful.
- [ ] **Step 4: Run** `cargo test --lib highlight` and expect PASS.
- [ ] **Step 5: Commit** `feat: highlight groups, theme files and namespaces model`.

---

### Task 3: Themes in config, session and rendering

**Files:**
- Modify: `src/config.rs`, `src/paths.rs`, `src/main.rs`, `src/core/session.rs`, `src/render/mod.rs`, `src/render/style.rs`
- Create: `src/syntax/mod.rs` (module root with only `runtime.rs` for now), `src/syntax/runtime.rs`

**Interfaces:**
- Consumes: Task 2.
- Produces:
  - `Config` gains `pub theme: Option<String>`, `pub highlight: Groups` and `pub runtimepath: Vec<PathBuf>` (with `~` expanded at parse; a relative path is an error: `runtimepath: <p>: must be absolute or start with ~`).
  - `paths::site_dir() -> Option<PathBuf>` and `paths::cache_dir() -> Option<PathBuf>`, with the same XDG/HOME pattern as `config_dir`.
  - `Session::set_site_dir(&mut self, dir: PathBuf)`, called by `main.rs` before `load_config`.
  - `Session::runtime_dirs(&self) -> Vec<PathBuf>`: config dir, site dir, then `config.runtimepath`. Missing entries are skipped. In `syntax/runtime.rs`, `pub fn runtime_dirs(config: Option<&Path>, site: Option<&Path>, extra: &[PathBuf]) -> Vec<PathBuf>`.
  - `Session.highlights: Highlights` (pub(crate)), rebuilt by `Session::rebuild_highlights(&mut self) -> Result<(), String>` from `lua_layer.theme`, else `config.theme`, plus `config.highlight` and `lua_layer.highlights`.
  - `Pane.hl_ns: u32` (default 0).
  - `render/style.rs` loses `SELECTION_BG`, `ERROR_FG` and `CURSOR_STYLE`. Rendering uses `highlights.resolve(pane.hl_ns, "Normal" | "Selection" | "Cursor")` and `highlights.ui("ErrorMsg" | "WinSeparator")`.

- [ ] **Step 1: Write failing tests.**
  - `config.rs`:
    - `theme = "Sample Dark"` plus `[highlight.Selection] fg="red"` parses.
    - `[highlight."@comment"] italic = true` parses.
    - `runtimepath = ["~/x"]` expands with `HOME`.
    - `runtimepath = ["rel"]` errors.
    - Replace the old `[theme]` rejection test: `[theme]\nname = 1` now errors on the type of `theme` (expected a string).
  - `session.rs` (Fx with a temp config dir, using `load_config`):
    - `theme_selected_by_name`: write `themes/s.toml` (`name="S"`, `[Selection] bg="#010203"`) and `config.toml` `theme="S"`. Then `s.highlights.ui("Selection").bg == Rgb(1,2,3)`.
    - `missing_theme_keeps_previous_config`: after a good load, rewrite `config.toml` with `theme="Nope"` and `ReloadConfig`. The message contains `config: theme "Nope" not found`, and `Selection` is still `Rgb(1,2,3)`.
    - `config_highlight_overrides_theme`.
  - `render/mod.rs`: update `selection_aligns_with_wide_and_tab` and `error_message_overlay_styled` to compare against `Indexed(8)` (`bright_black`) and `Indexed(1)`. New `pane_namespace_styles_selection`: set `pane.hl_ns = 7` and give the Lua layer ns 7 `Selection {bg=Indexed(2)}` (set `lua_layer.highlights` directly, then `rebuild_highlights`). The selected cell bg is `Indexed(2)`, and a second pane without ns keeps `Indexed(8)`.
- [ ] **Step 2: Run** `cargo test config session render` and expect FAIL.
- [ ] **Step 3: Implement.**
  - `LuaLayer` gains `pub theme: Option<String>` and `pub highlights: BTreeMap<u32, Groups>`. Both are empty in this task; Task 4 fills them.
  - In `read_config`, after parsing TOML, call `rebuild_highlights`. A theme-not-found error makes the TOML layer fail as a whole: restore the previous `Config` and report `config: …`.
  - In `rebuild_config`, call `rebuild_highlights` too, and push its errors to the config errors.
  - Each cell's base style is the `Normal` style, and the separator uses `WinSeparator`.
  - Selected glyphs overlay the `Selection` style's set fields. Use `HlAttrs`-like overlay semantics: a field equal to the default is not applied. Simplest is to keep the resolved `Style` and apply `bg` only when it isn't `Reset`. The cursor uses `Cursor`.
- [ ] **Step 4: Run** `cargo test` and expect PASS.
- [ ] **Step 5: Commit** `feat: themes and [highlight] in config.toml; UI colors from highlight groups`.

---

### Task 4: Lua highlight API

**Files:**
- Modify: `src/lua.rs`, `src/core/session.rs`

**Interfaces:**
- Consumes: `LuaLayer.theme/highlights`, `rebuild_highlights`, `Pane.hl_ns`, `find_theme`.
- Produces (Lua):
  - `neo.api.create_namespace(name) -> integer`. Names map to ids ≥ 1 via `Session.hl_namespaces: Vec<String>`, which survives reload. It works in `init.lua` as well.
  - `neo.api.set_hl(ns, name, attrs)`: `attrs` is a table with the theme keys, converted via `HlAttrs::from_toml` after mapping each Lua value to a `toml::Value` (string/integer/boolean only). An empty table removes the group from that ns in the Lua layer.
  - `neo.api.pane_set_hl_ns(ns)` sets `hl_ns` on the focused pane. It errors in init (`no window while init.lua runs`). An unknown id errors with `unknown namespace <id>`.
  - `neo.api.set_theme(name)` validates immediately with `find_theme` (Lua error on failure), then sets `lua_layer.theme`.
  - At runtime, every setter calls `h.changed()`, which must now also run `rebuild_highlights` and surface its error as a Lua error.

- [ ] **Step 1: Write failing tests** in `lua.rs` (style of `init_sets_options_between_toml_and_set`):
  - `set_hl_from_init_overrides_config`: TOML `[highlight.Selection] bg="red"`, init `neo.api.set_hl(0,"Selection",{bg="#000001"})` → `ui("Selection").bg == Rgb(0,0,1)`. After the init line is removed and the config reloaded, it is `red` again.
  - `namespaces_are_stable_and_per_pane`: `create_namespace("dim")` twice returns the same id. `:lua neo.api.pane_set_hl_ns(neo.api.create_namespace("dim"))` sets the focused pane's `hl_ns` and leaves the other pane's alone. The id survives `ReloadConfig`.
  - `set_theme_unknown_errors`: `neo.api.set_theme("Nope")` → `lua: theme "Nope" not found`.
  - `set_hl_bad_attr_errors`: `{fg="pink"}` → an error mentioning `pink`. `{wat=1}` → `unknown key wat`.
- [ ] **Step 2: Run** `cargo test --lib lua` and expect FAIL.
- [ ] **Step 3: Implement.** Create `neo.api` in `new_state` as a plain table, and fill its functions in `with_host` as scoped functions, like `neo.cmd`. `Host::Init` needs read access to the runtime dirs for `set_theme`, so add `dirs: &'a [PathBuf]` to `Host::Init`. Namespace creation needs the session's name list during init, so pass `&mut Vec<String>` into `Host::Init` as well.
- [ ] **Step 4: Run** `cargo test` and expect PASS.
- [ ] **Step 5: Commit** `feat: neo.api.set_hl, namespaces, pane_set_hl_ns and set_theme`.

---

### Task 5: Fixture grammar and runtime language loading

**Files:**
- Create:
  - `tests/fixtures/neotest/grammar.js`
  - `tests/fixtures/neotest/src/` (output of `tree-sitter generate --abi 15`, committed)
  - `tests/fixtures/neotest/README.md` (how to regenerate)
  - `src/syntax/language.rs`
  - `src/test_support.rs` (`#[cfg(test)]`, registered in `lib.rs`)
- Modify: `Cargo.toml` (`cargo add tree-sitter libloading streaming-iterator`)

**Fixture grammar** (`neotest`). It is tiny, and we control its node names:

```js
module.exports = grammar({
  name: 'neotest',
  extras: $ => [/\s/, $.comment],
  rules: {
    document: $ => repeat($._item),
    _item: $ => choice($.list, $.word, $.number, $.string),
    list: $ => seq('(', repeat($._item), ')'),
    word: $ => /[A-Za-z_][A-Za-z0-9_-]*/,
    number: $ => /\d+/,
    string: $ => seq('"', optional($.string_content), '"'),
    string_content: $ => /[^"]+/,
    comment: $ => /;[^\n]*/,
  },
});
```

**Interfaces:**
- Produces:
  - `test_support::fixture_runtime() -> Option<PathBuf>`. A `OnceLock` builds `parser/neotest.so` with `cc -shared -fPIC -O1 -I src src/parser.c -o <tmp>/parser/neotest.so` in a process-lifetime temp dir. It returns that dir, or `None` with an `eprintln!("skipping: no cc")` when `cc` is missing. Tests start with `let Some(rt) = fixture_runtime() else { return };`.
  - `pub struct Languages { … }`, and `Languages::get(&mut self, dirs: &[PathBuf], lang: &str) -> LangResult`.
  - `pub enum LangResult { Ready(tree_sitter::Language), Missing, Failed(String) }`.
  - `Languages::clear(&mut self)`. Results are cached per name, and libraries are kept for the process lifetime (store `libloading::Library` in a `Vec` that is never dropped; document why).
  - `pub fn find_parser(dirs: &[PathBuf], lang: &str) -> Option<PathBuf>` returns the first `dir/parser/<lang>.so`.

- [ ] **Step 1: Write failing tests** in `language.rs`:
  - `loads_fixture_parser`: `get(&[rt], "neotest")` is `Ready`, and parsing `(a "b") ; c` gives the root kind `document`.
  - `missing_parser_is_missing`: `get(&[rt], "nope")` → `Missing`.
  - `bad_library_fails_cleanly`: write garbage to `parser/bad.so` → `Failed(msg)`, where `msg` starts with `treesitter: bad:`.
  - `results_are_cached_until_clear`: delete the `.so` after a `Ready`; `get` is still `Ready`. After `clear()`, `get` returns `Missing`. Use a copied `.so` in a fresh temp dir.
- [ ] **Step 2: Run** `cargo test --lib syntax::language` and expect FAIL.
- [ ] **Step 3: Implement.**
  - Look up the symbol `tree_sitter_<lang>` (`-` replaced by `_`) as `unsafe extern "C" fn() -> *const ()`, and build the `Language` via `tree_sitter_language::LanguageFn` (re-exported by `tree-sitter`), or whatever the 0.27 API offers for raw pointers.
  - ABI check: `lang.abi_version()` must be within `MIN_COMPATIBLE_LANGUAGE_VERSION..=LANGUAGE_VERSION`. Otherwise return `Failed("treesitter: <lang>: parser ABI N unsupported (neo supports A-B)")`.
  - Every `unsafe` block gets a `// SAFETY:` comment.
- [ ] **Step 4: Run** `cargo test` and expect PASS.
- [ ] **Step 5: Commit** `feat: load tree-sitter parsers at runtime; neotest fixture grammar`.

---

### Task 6: Filetypes and query file resolution

**Files:**
- Create: `src/syntax/filetype.rs`, `src/syntax/queries.rs`, `tests/fixtures/neotest/queries/neotest/{highlights,injections}.scm`
- Modify: `src/config.rs` (`[filetype.extension]`, `[filetype.filename]`), `src/lua.rs` (`neo.api.filetype_add`)

**Interfaces:**
- Produces:
  - `pub struct Filetypes { pub extension: BTreeMap<String,String>, pub filename: BTreeMap<String,String> }`.
  - `Filetypes::detect(&self, path: &Path) -> Option<String>`. Precedence is user filename, built-in filename, user extension, then built-in extension. The user tables are `Config.filetype` merged with `LuaLayer.filetype`, Lua winning.
  - `pub fn lang_for_injection(name: &str, user: &Filetypes) -> String`. Try `name` as a user extension key, then the built-in alias table (`sh`→`bash`, `js`→`javascript`, `py`→`python`, `ts`→`typescript`, `yml`→`yaml`, `md`→`markdown`, `rs`→`rust`), else `name`.
  - Built-in tables: an extension table covering at least `rs py lua toml json js ts tsx md c h cpp go sh bash fish zsh yaml yml html css nix rb` and the file names `Makefile`, `Dockerfile` and `.bashrc`.
  - `pub fn resolve_query(dirs: &[PathBuf], lang: &str, kind: &str) -> Result<Option<QuerySource>, String>`.
  - `pub struct QuerySource { pub text: String, pub segments: Vec<(usize /*first line in text*/, PathBuf)> }`. Segments let a compile error map back to `file:line`.
  - **Modelines** are the leading lines that start with `;`. The recognized ones are `; extends` and `; inherits: a,b,(c)`; a doubled `;;` is also accepted.
  - **Algorithm:** base = the first file in dir order without `extends`. `extends` files are appended in dir order. Each `inherits` language's resolved `<kind>` text is prepended. A parenthesized language is included only when resolving on behalf of an inheriting query. A cycle gives `Err("query: <lang>/<kind>: inherits cycle: a -> b -> a")`.

- [ ] **Step 1: Write failing tests** in `filetype.rs` and `queries.rs` (temp dirs with hand-written `.scm` files; no parser needed):
  - `detect_precedence`: `foo.xsh` with user `xsh→xonsh` gives `xonsh`. `Makefile` gives `make`. A user `rs→notrust` beats the built-in.
  - `user_file_without_extends_replaces`: dir A (config) has `queries/x/highlights.scm` = `(a) @A`, and dir B (site) has `(b) @B`. The text is just `(a) @A`.
  - `extends_appends_in_order`: A has `; extends\n(a) @A` and B has `(b) @B`. The text has `(b) @B` before `(a) @A`.
  - `inherits_prepends`: `x` inherits `y`, so `y`'s text comes before `x`'s.
  - `optional_inherit_only_when_inherited`: `x` has `; inherits: (y)` and `z` has `; inherits: x`. `y` is absent from `resolve_query(x)` and present in `resolve_query(z)`.
  - `inherits_cycle_errors`.
  - `segments_map_lines`: the second file's first line maps to its own path.
- [ ] **Step 2: Run** `cargo test --lib syntax::filetype syntax::queries` and expect FAIL.
- [ ] **Step 3: Implement.** Also add `Config.filetype: Filetypes` (TOML `[filetype.extension]`/`[filetype.filename]`, `deny_unknown_fields`), `LuaLayer.filetype: Filetypes`, and `neo.api.filetype_add({extension={…}, filename={…}})`. Write the fixture queries:

```scheme
; highlights.scm
(comment) @comment
(number) @number
(string) @string
(word) @variable
((word) @keyword (#any-of? @keyword "if" "let"))
((word) @constant (#lua-match? @constant "^[A-Z][A-Z_]+$"))
; injections.scm
((list (word) @_w (string (string_content) @injection.content))
  (#eq? @_w "neo")
  (#set! injection.language "neotest"))
```

- [ ] **Step 4: Run** `cargo test` and expect PASS.
- [ ] **Step 5: Commit** `feat: filetype detection and nvim-style query resolution`.

---

### Task 7: Predicates, directives and custom Lua predicates

**Files:**
- Create: `src/syntax/predicates.rs`
- Modify: `src/syntax/queries.rs` (compile and cache), `src/lua.rs` (`neo.api.add_predicate`)

**Interfaces:**
- Consumes: `Languages`, `resolve_query`, `fixture_runtime`.
- Produces:
  - `pub struct CompiledQuery { pub query: tree_sitter::Query, pub patterns: Vec<PatternInfo> }`.
  - `PatternInfo { disabled: bool, priority: Option<u32>, props: Vec<(String, Option<String>)> /* set! key, value */, preds: Vec<Pred> }`.
  - `pub fn compile(lang: &tree_sitter::Language, src: &QuerySource, ctx: &str /*"<lang>/<kind>"*/) -> Result<(CompiledQuery, Vec<String> /*warnings*/), String>`.
  - `Queries::get(&mut self, dirs, languages, lang, kind) -> Option<Rc<CompiledQuery>>` caches per (lang, kind) until `clear()`. A compile error is stored and returned once through `take_errors()`.
  - `pub struct MatchEnv<'a> { pub text: &'a ropey::Rope, pub path: Option<&'a Path>, pub patterns_lua: &'a mlua::Lua, pub user_lua: Option<&'a mlua::Lua> }`.
  - `pub fn eval(info: &PatternInfo, m: &tree_sitter::QueryMatch, q: &tree_sitter::Query, env: &MatchEnv) -> Option<MatchMeta>`.
  - `pub struct MatchMeta { pub priority: u32 /*default 100*/, pub props: Vec<(String, Option<String>)>, pub ranges: Vec<(u32 /*capture idx*/, std::ops::Range<usize> /*bytes*/)> }`. `ranges` is after `offset!` and `trim!`. `gsub!` results go in `pub texts: Vec<(u32, String)>`, used for `injection.language` from a capture.
  - Lua: `neo.api.add_predicate(name, fn)`. `name` is given without `#` and with its trailing `?`, e.g. `"is-mise?"`. Functions are stored in the user Lua state's registry table `neo.predicates`. A predicate is called as `fn(ctx, args)`, where `ctx` has `ctx.path`, `ctx.text(capture_name)`, `ctx.kind(capture_name)` and `ctx.range(capture_name)` (returning `{start_row, start_col, end_row, end_col}`, bytes), and `args` holds the predicate's remaining arguments as strings. It is called **outside** `with_host`.

**Rules:**
- Before `Query::new`, rewrite the predicate names `match?`, `not-match?`, `any-match?` and `vim-match?` to `neo-vim-match?`, `neo-not-vim-match?`, … in the source text. The crate then passes them through as general predicates, and its own Rust-regex compilation can't reject the whole query.
- Translate vim regex to Rust regex for the subset nvim-treesitter uses: `\v`-less magic mode, `\(\)` → `()`, `\|` → `|`, `\{n,m}` → `{n,m}`, `\<`/`\>` → `\b`. A pattern whose regex fails to translate or compile is `disabled`, with warning `query: <ctx>: pattern <i>: <msg>`.
- The crate itself evaluates `eq?`, `not-eq?`, `any-of?` and `not-any-of?`.
- neo implements `lua-match?`/`not-lua-match?` (`string.find(text, pat) ~= nil` in `patterns_lua`), `contains?`, `has-ancestor?`, `has-parent?`, `kind-eq?` and their `not-` forms.
- Directives: `set!` (`priority` parsed as u32; others kept), `offset!`, `gsub!` (`string.gsub`), `trim!`.
- An unknown predicate makes the pattern never match, with a single warning per name. An unknown directive is ignored.
- `patterns_lua` is a `Lua::new_with(StdLib::STRING, LuaOptions::default())` owned by `SyntaxLoader` (Task 8). Create it in tests directly.

- [ ] **Step 1: Write failing tests** in `predicates.rs` (needs `fixture_runtime`):
  - `lua_match_and_any_of`: the fixture highlights over `if FOO bar` match `@keyword` on `if` and `@constant` on `FOO`, and give no `@constant` on `bar`.
  - `vim_regex_translated`: `((word) @x (#match? @x "^\\(ab\\|cd\\)$"))` matches `ab` and `cd`, not `abc`.
  - `untranslatable_regex_disables_pattern_only`: the source has a pattern with `(#match? @x "\\%[abc]")` and a second, plain `(number) @n` pattern. The first is `disabled` with one warning, and `@n` still matches.
  - `unknown_predicate_degrades`: `((word) @x (#frob? @x))` never matches. There is one warning containing `frob?`, and other patterns work.
  - `offset_and_trim`: `((string) @s (#offset! @s 0 1 0 -1))` gives a range excluding the quotes.
  - `gsub_text`: `(#gsub! @s "^(%a+).*" "%1")` on `"abc def"`'s content yields `abc`.
  - `priority_default_and_set`: the default is 100, and `(#set! priority 110)` gives 110.
  - `custom_predicate_from_lua` (in `lua.rs`): `neo.api.add_predicate("is-x?", function(ctx, args) return ctx.path ~= nil and ctx.path:match("x$") ~= nil end)`. `((word) @w (#is-x?))` matches only when `MatchEnv.path` ends in `x`. A predicate calling `neo.notify` raises an error. The match fails, and the error is logged once rather than panicking.
  - `query_compile_error_maps_file_line`: the second file has a syntax error on its line 2. The error string is `query: neotest/highlights: <path2>:2: …`.
- [ ] **Step 2: Run** `cargo test --lib syntax::predicates lua` and expect FAIL.
- [ ] **Step 3: Implement** per the rules above.
- [ ] **Step 4: Run** `cargo test` and expect PASS.
- [ ] **Step 5: Commit** `feat: nvim query predicates and directives; custom predicates from Lua`.

---

### Task 8: Syntax trees, injections and incremental edits

**Files:**
- Create: `src/syntax/edit.rs`
- Modify: `src/syntax/mod.rs`, `src/core/buffer.rs`, `src/core/session.rs`, `src/server/mod.rs`

**Interfaces:**
- Consumes: Tasks 5–7.
- Produces:
  - `pub fn input_edits(old: &Rope, cs: &ChangeSet) -> Vec<tree_sitter::InputEdit>`. Positions are bytes and `Point{row, column: byte column}`, computed against the text as each op is applied in sequence. Builder's choice: compute against `old` while tracking the shift, as long as `incremental_matches_fresh_parse` holds.
  - `pub struct SyntaxLoader { pub languages: Languages, pub queries: Queries, pub patterns_lua: mlua::Lua, … }`, a `Session` field. `SyntaxLoader::clear()` is called from `read_config`.
  - `pub struct Syntax { lang: String, layers: Vec<Layer>, dirty: bool }`. A `Layer` holds `{ lang, tree: Tree, ranges: Vec<tree_sitter::Range>, depth: u32 }`.
  - `Syntax::new(lang: String) -> Syntax` starts dirty.
  - `Syntax::edit(&mut self, old: &Rope, cs: &ChangeSet)` applies `InputEdit`s to every layer's tree and marks it dirty.
  - `Syntax::update(&mut self, text: &Rope, path: Option<&Path>, loader: &mut SyntaxLoader, user_lua: Option<&mlua::Lua>, filetypes: &Filetypes) -> Result<(), String>`. It reparses the root incrementally, then runs the root's `injections` and recursively creates layers:
    - `injection.combined` makes one layer per language with all ranges.
    - Otherwise each match gets its own layer.
    - `include-children` controls whether child-node ranges are excluded.
    - `injection.language` comes from `set!` or from the `@injection.language` capture text (after `gsub!`).
    - Recursion is limited to depth 8.
  - **Budget:** `PARSE_BUDGET = Duration::from_millis(200)` per `update`, through `ParseOptions` progress callbacks. When it is exceeded, the layers are dropped and `Syntax.failed = true`, so it is not retried until the next edit. The failure is logged once.
  - `Buffer.syntax: Option<Syntax>`. `Buffer::edit`, `undo`, `redo`, `earlier` and `later` call `syntax.edit(&old_text, &cs)` before applying. They clone the rope, which is cheap with ropey.
  - `Session::update_syntax(&mut self)` creates or drops each buffer's `Syntax` from `filetypes.detect(path)` when the language changed (buffer open, `:w <newpath>`), then `update`s every dirty one. It is called by the server in `reconcile` before rendering, and after `rebuild_config`.

- [ ] **Step 1: Write failing tests.**
  - `edit.rs`, pure: `input_edits_multibyte`: inserting `"é"` after `"aé\r\n"` in `"aé\r\nb"` gives `start_byte == 5`, `start_position == Point{row:1, column:0}` and `new_end_byte == 7`. Also `deletion_across_lines`.
  - `syntax/mod.rs` (fixture):
    - `incremental_matches_fresh_parse`: apply 20 scripted edits (multibyte, CRLF, deletes across lines) through `Syntax::edit` + `update`. After each one, `root.to_sexp()` equals a fresh `Syntax::new` + `update` on the same text.
    - `injection_layer_created`: `(neo "(x 1)")` gives 2 layers, and the second has depth 1 and spans the string content.
    - `injection_depth_limited`.
    - `parse_budget_exceeded_leaves_unhighlighted`: set the budget to zero through a `#[cfg(test)]` setter. `update` returns `Ok` with `failed == true`, and it doesn't hang on a 1 MB input.
  - `session.rs` (Fx + fixture rt + `config.toml` `[filetype.extension] nt = "neotest"`):
    - `undo_redo_keep_tree_in_sync`: open `f.nt`, type with `InsertText`, `Undo`, `Redo` and `Earlier(1)`, running `update_syntax` after each. The root sexp equals a fresh parse.
    - `write_as_redetects_language`: `:w g.nt` on a scratch buffer gives `syntax.is_some()`.
- [ ] **Step 2: Run** `cargo test --lib syntax session` and expect FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` and expect PASS.
- [ ] **Step 5: Commit** `feat: incremental tree-sitter parsing with injection layers`.

---

### Task 9: Highlighting in the renderer

**Files:**
- Modify: `src/syntax/mod.rs` (spans), `src/render/mod.rs`

**Interfaces:**
- Consumes: Tasks 3, 7 and 8.
- Produces:
  - `pub struct HlSpan { pub start: usize, pub end: usize /*chars*/, pub group: Rc<str> /* "@keyword.lua" */, pub priority: u32, pub depth: u32, pub order: u32 }`.
  - `Syntax::spans(&self, text: &Rope, chars: Range<usize>, loader: &SyntaxLoader, env: &MatchEnv) -> Vec<HlSpan>`. It runs each layer's `highlights` query restricted to the byte range, with `QUERY_MATCH_LIMIT = 256` and a 50 ms progress-callback budget. `order` is the pattern index. Captures whose name starts with `_` are skipped.
  - The renderer resolves each span's style once per frame with `highlights.resolve(pane.hl_ns, &group)`. For each glyph, the covering span with max `(priority, depth, order)` wins. The style stacks as Normal → syntax → Selection (bg only, so syntax fg survives) → Cursor.
  - `render_pane` gains `&SyntaxLoader`, `&Highlights` and `Option<&mlua::Lua>`. Pass `&Session` pieces; `queries.get` needs `&mut` access, so `spans` uses only already-compiled queries that `update_syntax` warmed. Document this invariant.

- [ ] **Step 1: Write failing tests** in `render/mod.rs` (fixture rt, filetype `nt`):
  - `syntax_colors_drawn`: the text `if 12 ; c`. `i` gets the `@keyword` style (default theme magenta = `Indexed(5)`), `1` gets `@number` (`Indexed(6)`), and `;` gets `@comment` (`Indexed(8)`, italic).
  - `priority_wins`: an extra user query (`; extends`, `((word) @string (#set! priority 110))`) recolors `if` to `@string`'s fg.
  - `injected_layer_beats_parent`: inside `(neo "if")` the `if` is `@keyword`, not `@string`.
  - `selection_keeps_syntax_fg`: a selected `if` has `fg == Indexed(5)` and `bg == Indexed(8)`.
  - `pane_namespace_recolors_syntax`: a pane with ns `@keyword {fg="#010203"}` draws `if` in Rgb while the other pane stays magenta.
  - `fallback_lang_suffix`: group `@keyword.neotest` with only `@keyword` defined resolves.
- [ ] **Step 2: Run** `cargo test --lib render` and expect FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` and expect PASS. Then do a manual check: `cargo run -- tests/fixtures/neotest/sample.nt` with a temporary `config.toml` `[filetype.extension] nt="neotest"` and `runtimepath` pointing at a dir holding the built `.so`. Note what you saw in the commit message.
- [ ] **Step 5: Commit** `feat: syntax highlighting in the renderer`.

---

### Task 10: Grammar entries in config

**Files:**
- Modify: `src/config.rs`, `src/lua.rs`

**Interfaces:**
- Produces:
  - `#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)] #[serde(deny_unknown_fields)] pub struct GrammarSpec { pub url: String, pub revision: Option<String>, pub branch: Option<String>, pub location: Option<String>, #[serde(default)] pub generate: bool, pub generate_from_json: Option<bool>, #[serde(default)] pub requires: Vec<String>, pub queries: Option<String> }`.
  - `Config.grammar: BTreeMap<String, GrammarSpec>` and `Config.auto_install: Option<bool>`.
  - `LuaLayer.grammar: BTreeMap<String, GrammarSpec>` and `LuaLayer.auto_install: Option<bool>`.
  - `neo.api.add_grammar(lang, tbl)`, using the same keys; an unknown key errors. `neo.api.set_auto_install(bool)`.
  - `Session::grammar_specs(&self) -> BTreeMap<String, GrammarSpec>` (Lua over TOML), and `Session::auto_install(&self) -> bool` (Lua, then TOML, then `true`).

- [ ] **Step 1: Write failing tests.** In `config.rs`, the spec's xonsh example parses, `[grammar.x] bogus=1` errors, and `auto_install = false` parses. In `lua.rs`, `add_grammar` overrides a TOML entry with the same name, and `set_auto_install(false)` makes `auto_install()` false.
- [ ] **Step 2: Run** and expect FAIL. **Step 3: Implement.** **Step 4: Run** `cargo test` and expect PASS.
- [ ] **Step 5: Commit** `feat: [grammar.*] entries and auto_install in config and Lua`.

---

### Task 11: `neo --install-grammar`

**Files:**
- Create: `src/install.rs`, registered in `lib.rs`
- Modify: `src/main.rs`

**Interfaces:**
- Consumes: `GrammarSpec`, `Config::load`, `paths::{config_dir, site_dir, cache_dir}`.
- Produces:
  - `pub struct Tools { pub git: OsString, pub tree_sitter: OsString }`, with `Default` = `"git"`, `"tree-sitter"`.
  - `pub struct Installer { pub site: PathBuf, pub cache: PathBuf, pub tools: Tools, pub user: BTreeMap<String, GrammarSpec>, pub nvim_ts_url: String, pub nvim_ts_rev: String }`.
  - `pub const NVIM_TREESITTER_REV: &str = "9a168f6357ed21c3a636e1727bc7d382abc451b8";`
  - `Installer::install(&self, langs: &[String], out: &mut dyn Write) -> Result<(), InstallError>`.
  - `pub enum InstallError { Unknown(String) /*no source for lang*/, Tool(String) /*"git not found"*/, Failed(String) }`. `Display` prints the message.
  - `Installer::installed(&self) -> Vec<String>` lists `site/parser/*.so` stems.
  - `pub fn source_key(spec: Option<&GrammarSpec>, nvim_rev: &str) -> String` is `"user:<url>@<revision|branch|HEAD>"` or `"nvim-treesitter@<rev>"`. It is written to `site/parser-info/<lang>.source` alongside nvim's `<lang>.revision` (resolved commit from `git rev-parse HEAD`).
  - CLI:
    - `neo --install-grammar [LANG...]` (`conflicts_with` files, space, `kill_server`). It exits 0 on success, 3 when every failure is `Unknown`, and 1 otherwise.
    - The hidden `--grammar-spec LANG=TOML` (repeatable) is merged over the config's `[grammar.*]`.
    - With no `LANG`, it reinstalls `installed()`.

**Steps of `install` per language** (with `requires` and non-parenthesized `inherits` targets from the copied queries installed first, each once):
1. Ensure the nvim-treesitter checkout: `cache/nvim-treesitter` at `nvim_ts_rev`. Fetch only when `git -C … rev-parse HEAD` ≠ rev.
2. Find the source: the user spec, else nvim-treesitter's `parsers.lua`, evaluated in a `Lua::new_with(StdLib::NONE, …)` state and converted to `GrammarSpec`. Neither gives `Unknown`.
3. Fetch the repo into `cache/grammars/<lang>`: `git init`, `git fetch --depth 1 <url> <revision|branch|HEAD>`, `git checkout --force FETCH_HEAD`.
4. In `location`: if `generate`, run `tree-sitter generate --abi <tree_sitter::LANGUAGE_VERSION> [src/grammar.json]`, using `src/grammar.json` unless `generate_from_json == Some(false)`. Then run `tree-sitter build -o <site>/parser/.<lang>.so.tmp`, and rename it to `<lang>.so`.
5. Queries: for a user spec, copy from `queries` if set. Otherwise copy from `cache/nvim-treesitter/runtime/queries/<lang>/`. Replace `site/queries/<lang>/` wholesale.
6. Write the `parser-info` files and print `installed <lang> (<short rev>)`.

A tool that is not found when spawned gives `InstallError::Tool("<tool> not found")`. A non-zero exit gives `Failed("<step>: <last stderr line>")`. Full stderr goes to `out`.

- [ ] **Step 1: Write failing tests** in `install.rs`. Use local repos made with real `git` in temp dirs; skip if `git` is missing. Use a fake `tree-sitter`: a shell script on a temp path passed via `Tools` that writes a file at the `-o` path and records its args.
  - `installs_user_grammar_from_git`: a user spec pointing at a local repo with `queries/highlights.scm`. Afterwards `site/parser/x.so` exists, `site/queries/x/highlights.scm` matches, and `parser-info/x.source == "user:<url>@HEAD"`.
  - `installs_nvim_treesitter_language`: a fake nvim-treesitter repo with `lua/nvim-treesitter/parsers.lua` returning `{ y = { install_info = { url = <local>, revision = <sha> }, requires = { 'z' } }, z = {...} }` and `runtime/queries/{y,z}/`. Installing `y` installs `z` too, and its queries are copied.
  - `generate_flag_runs_generate`: the fake script's log shows `generate --abi <N>` before `build`.
  - `unknown_language`: `Err(InstallError::Unknown(_))`.
  - `missing_tool`: `Tools{ tree_sitter: "/nonexistent" }` → `Tool("/nonexistent not found")`.
  - `replace_is_atomic_rename`: install twice. The inode of `x.so` changes, and no `.tmp` is left.
- [ ] **Step 2: Run** `cargo test --lib install` and expect FAIL.
- [ ] **Step 3: Implement**, plus the `main.rs` flag wiring. The installer runs without contacting the server.
- [ ] **Step 4: Run** `cargo test` and expect PASS. Then do a manual check: `cargo run -- --install-grammar lua` installs into `~/.local/share/neo/site`.
- [ ] **Step 5: Commit** `feat: neo --install-grammar (git + tree-sitter CLI, nvim-treesitter pins)`.

---

### Task 12: Auto-install

**Files:**
- Modify: `src/core/session.rs`, `src/syntax/mod.rs`, `src/server/mod.rs`

**Interfaces:**
- Consumes: `Session::auto_install`, `grammar_specs`, `source_key`, `find_parser`, `LangResult::Missing`.
- Produces:
  - `pub struct InstallRequest { pub lang: String, pub specs: Vec<(String, GrammarSpec)> }`. It carries every user spec, so the child resolves `requires`.
  - `Session::take_install_requests(&mut self) -> Vec<InstallRequest>`.
  - `pub enum InstallOutcome { Installed, Unknown, Failed(String) }`.
  - `Session::install_finished(&mut self, lang: &str, outcome: InstallOutcome)`.
  - Session state: `installing: BTreeSet<String>` and `install_failed: BTreeSet<String>`. `read_config` clears `install_failed`.
  - `update_syntax` queues a request when `auto_install()` is on, the language is not in either set, and one of these holds:
    - `languages.get` is `Missing`, or
    - neo's `site/parser-info/<lang>.source` exists and differs from `source_key(spec, NVIM_TREESITTER_REV)`.

    It doesn't queue when the parser was found in a non-site dir. While installing, each window with a pane showing that language gets the message `installing grammar <lang>…`.
  - On `install_finished`:
    - `Installed` sets `grammar <lang> installed`, clears that language from `Languages`/`Queries`, and marks buffers of that language dirty.
    - `Unknown` adds the language to `install_failed` silently.
    - `Failed(m)` adds it to `install_failed` and sets the error `treesitter: install <lang> failed: <m>`.
  - Server:
    - `Event::InstallDone(String, InstallOutcome)`.
    - After each event, `reconcile` drains `take_install_requests()` and spawns `current_exe() --install-grammar <lang> --grammar-spec <lang>=<toml>…`, with stdout and stderr to the server's stderr (the log).
    - A thread `wait`s on the child and maps exit 0/3/other plus the last stderr line to the outcome. To capture the last line, pipe stderr through the thread, which also copies it to the log.
    - The server sends the outcome on `events`.

- [ ] **Step 1: Write failing tests** in `session.rs` (Fx, `[filetype.extension] nt="neotest"`, no parser on the runtime path):
  - `missing_parser_queues_one_install`: open `a.nt` and `b.nt`, then `update_syntax`. `take_install_requests()` has exactly one `neotest` request, and the window message is `installing grammar neotest…`.
  - `install_success_loads_and_highlights`: after the request, copy the fixture `.so` into the site dir and call `install_finished("neotest", Installed)`. Then `update_syntax` gives `syntax` layers, and the message is `grammar neotest installed`.
  - `install_failure_not_retried_until_reload`: `Failed("git not found")` gives the message `treesitter: install neotest failed: git not found`. Further `update_syntax` calls queue nothing. After `ReloadConfig`, one request is queued again.
  - `unknown_language_is_silent`: `Unknown` sets no message and queues nothing afterwards.
  - `auto_install_off_queues_nothing`: `auto_install = false` in `config.toml`.
  - `outdated_source_reinstalls`: `site/parser/neotest.so` is present and `parser-info/neotest.source` says `nvim-treesitter@old` → one request.
  - `tests/multiplexer.rs`: `auto_install_event_reaches_session` is optional. Skip it if spawning the real binary in tests is impractical, and say so in the commit.
- [ ] **Step 2: Run** `cargo test --lib session` and expect FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4: Run** `cargo test` and expect PASS.
- [ ] **Step 5: Commit** `feat: auto-install grammars in the background`.

---

### Task 13: Docs and acceptance

**Files:**
- Modify: `README.md` (status line, a "Syntax highlighting and themes" section, Limitations), `CLAUDE.md` (architecture: `highlight/`, `syntax/`, `install.rs`, the update-before-render invariant, protocol 5, the fixture grammar in Tests)
- Modify: the spec's Known omissions, only if something shipped differently

- [ ] **Step 1: Write docs.** Cover:
  - the runtime path
  - `neo --install-grammar`
  - `auto_install`
  - `[grammar.*]`
  - `[filetype.*]`
  - query overrides (`; extends`)
  - the theme file format
  - `theme =` and `[highlight.*]`
  - the `neo.api` functions
  - the `link` semantics difference from nvim
- [ ] **Step 2: Acceptance run (manual).**
  1. Copy the user's `~/.config/nvim/after/queries/{python,toml,xonsh}` into a temporary `XDG_CONFIG_HOME/neo/queries`.
  2. Add `init.lua` with `neo.api.add_predicate("is-mise?", function(ctx) return ctx.path ~= nil and ctx.path:match("mise") ~= nil end)` and `[grammar.xonsh]` (the spec's URL), plus `[filetype.extension] xsh="xonsh"`.
  3. Open a Python file with `r"..."` and `f"..."` strings, a `mise.toml` with a `run = """#!/usr/bin/env bash …"""` task, and a `.xsh` file.

  Record in the PR description:
  - whether python, toml, bash, regex and xonsh auto-installed
  - whether `@string.prefix` and the injections apply
  - whether any query warnings appeared
- [ ] **Step 3: Run** `cargo test`, `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check`. All must pass.
- [ ] **Step 4: Commit** `docs: tree-sitter highlighting, themes and grammar install`.

---

## Known omissions (5a)

These are the spec's omissions, plus:
- `#set! conceal`, `url` and other metadata are ignored.
- `injection.self` and `injection.parent` resolve as the current language and the parent layer's language.
- Spans use only queries already compiled by `update_syntax`. A query first needed by a pane that scrolls into new injected content is compiled on the next event.
- The vim-regex translation covers nvim-treesitter's usage, not all of vim regex.
