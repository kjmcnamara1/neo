# Explorer Polish (7b, round 2) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the 7b explorer look and behave like snacks.explorer: tree connectors, devicons, eza classify marks, collapsed single-child directories, git status, gray hidden/ignored entries, a filter box with toggles and match highlights, a file preview, a cursorline, and per-terminal sidebars.

**Architecture:** All drawing is computed from `Buffer.explorer` (pure `core/explorer.rs` decides what each row shows: `decor_rows`), so `render_pane` stays `&Session`-only. Facts about entries (link, executable, ignored) are recorded at listing time in `Entry`; git status arrives from a background job like the finders (`src/git.rs`, `Event::Git`). Each explorer carries its own options (`Explorer.opts`), seeded from session defaults. Explorer chrome (a 2-cell left gutter, a 3-row filter box) is one function, `Session::text_rect`, used by render, scrolling and page moves. Previews are reconciled before each render (`update_explorer_previews`), like `update_items`.

**Tech Stack:** Rust, ropey, nucleo-matcher, regex, `ignore`, the `git` CLI, LuaJIT runtime.

**Spec:** The user's request of 2026-11-30 (below), on top of `docs/superpowers/plans/2026-11-29-neo-explorer.md`.

## Context & Decisions

User asks (verbatim intent):
1. Indent guides intersect like snacks: `├╴` per entry, `│` continuing, rounded `╰╴` for the last child.
2. Cursorline enabled. **Decision (asked):** a general `:set cursorline` option (default off); explorer panes always draw it.
3. Entries formatted like eza `-F`: executables end in `*`, links in `@`; an option (`classify`, default on).
4. Collapse single-child directory chains onto one line (`lua/neo/`), an option (`collapse`, default on).
5. Icons and colours of nvim-web-devicons.
6. Git status colours the name and puts an icon at the right edge, as snacks does.
7. Gitignored entries gray; hidden (dot) entries a different gray.
8. Filter toggles: fuzzy/regex, hidden, ignored.
9. A filter box at the top of the tree (only while typing or filtered) with the result count, titled `Explorer` plus active flags.
10. Filter matches highlighted in each entry.
11. Preview of the file under the primary cursor. **Decision (asked):** both modes, by option `preview = "main" | "float" | false`, default `"main"`.
12. Each terminal window has its own sidebar. **Decision (asked):** fully separate: each sidebar has its own (private) explorer buffer; `:e <dir>` still shares one per folder.

Design decisions:
- **Row layout.** Text stays `"  "×depth + name`. The pane draws a 2-cell gutter left of the text; drawn columns for an entry at depth d: per ancestor level `│ ` or `  `, own level `├╴`/`╰╴`, icon, space, name (name at column `2d+2`). Root: icon at 0, name at 2. Cursors and hscroll shift by the gutter.
- **Classify** marks and the git icon are drawn, never text, so edits never see them. Directories keep the real `/` in text.
- **Collapse.** A collapsed line carries the deepest directory's id; `Explorer.chains[deepest] = [top, …]` (intermediate ids). `diff` spreads a collapsed line with the same component count over the chain (each component its own virtual line, so renames of any component and deletes work through the existing rules); with a different count only the deepest moves and the intermediates count as absent (deleted). Filtered views never collapse.
- **Ignored marking** comes from listing twice (with and without ignore rules) so gray means exactly what `alt-i` hides; children of an ignored dir are ignored.
- **Git:** `git -C <root> rev-parse --show-toplevel` then `git status --porcelain=v1 -z --untracked-files=normal`; untracked dirs (`dir/`) cover their contents; a dir's status is its most important descendant's (unmerged > deleted > modified > renamed > added > staged > untracked). Refreshed on open, apply, `:reload`, and writes of files under the root. Icons (snacks): staged `●`, added ``, deleted ``, modified `○`, renamed ``, unmerged ``, untracked `?`.
- **Regex mode** lives in `ItemLayer` (`set_regex`): items match by `Regex::find` on their text, source order, hits are the first match's chars.
- **Filter toggles in the prompt:** keys bound in the explorer keymap to `explorer_toggle_hidden`/`_ignored`/`_regex` (defaults `alt-h`/`alt-i`/`alt-r`) work inside the filter prompt; hidden/ignored restart the walk keeping the query.
- **Preview main:** while the explorer pane is focused and its cursor is on a file, the panel's return pane shows it (fresh loads transient); the window remembers that pane's buffer, selection and scroll and restores them when focus leaves, the cursor leaves files, or the panel closes. `enter` on the previewed file keeps it. **Preview float:** a borderless-titled float beside the explorer pane (right if ≥ 20 cells free, else over the right half), opened/closed by the same reconcile. An explorer not in a panel uses float.
- **Per-window:** `neo.window()` returns the terminal window's id; the runtime keys its panel state by it; `neo.explorer.open(dir, { private = true })` makes a buffer `open_explorer` never hands out again.

## Global Constraints

- `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check`, `cargo test` pass at every commit; commits on `feat/plan-7b-file-tree`; no merge to main.
- `cargo test` never touches the network (git tests use local repos via the `git` binary, skipped with a note when absent).
- The default theme stays ANSI-only (`default_theme_is_ansi_only`); devicon colours are icon data, drawn as RGB.
- No `PROTOCOL_VERSION` change (no wire type changes).
- nvim-web-devicons data is MIT: the generated file carries its copyright and permission notice and the source commit.

## Review Focus

1. A collapsed line edited to a different depth (`lua/neo/` → `neo/`): one move plus the intermediate's delete, shown in the box — test in Task 5.
2. Preview "main" while the main pane holds an unsaved scratch: restored intact after preview — test in Task 8.
3. A cursor on indentation/gutter: drawn at the right column, `ensure_cursor_visible` uses the narrower text width — test in Task 4.
4. Not a git repo / git missing: no status, no error message — test in Task 6.
5. Regex filter with an invalid pattern: shows nothing matched, no crash, no error spam — test in Task 7.

---

### Task 1: `cursorline` option and CursorLine drawing

**Files:** `src/core/options.rs`, `src/core/typed.rs`, `src/render/mod.rs`, `src/highlight/default.toml`

**Interfaces:** Produces `Options.cursorline: bool`; `OPTION_NAMES` gains `"cursorline"`; `:set cursorline` (no value) means `true`; bool values `true/false/on/off/1/0`.

- [ ] Tests: `options::bool_option_parses` (`set("cursorline","on")` → `Some(true)`; `set("cursorline","2")` → `Err("invalid value for cursorline: 2")`; `Options::get("cursorline") == Some(1)`), `typed` `:set cursorline` → `SetOption{value:"true"}`, render `cursorline_paints_the_primary_row` (row of the primary cursor has `CursorLine` bg across the pane width; off by default; explorer pane always).
- [ ] Implement; `[CursorLine] bg = "black"`. Commit `feat: cursorline option`.

### Task 2: devicons

**Files:** Create `src/core/devicons.rs` (generated), `scripts/gen-devicons.py`; modify `src/core/explorer.rs`.

**Interfaces:** `pub fn devicon(name: &str) -> (&'static str, u32)` — lowercased exact name, then compound extensions (`a.test.ts` → `test.ts`, `ts`), else default `("", 0x6d8086)`.

- [ ] Tests: `devicon("Cargo.toml")`, `devicon("x.RS")` = rust icon `#DEA584`, `devicon("a.test.ts")` hits `test.ts`, unknown → default.
- [ ] Generate from nvim-web-devicons `0dc0cfb` (`icons_by_filename`, `icons_by_file_extension`, filename wins). Commit `feat: devicons table`.

### Task 3: entry facts, per-explorer options, classify, gray entries

**Files:** `src/finder/mod.rs`, `src/core/explorer.rs`, `src/core/explorer_buffers.rs`, `src/core/session.rs`, `src/lua/ui.rs`, `src/highlight/default.toml`

**Interfaces:**
- `pub struct Listed { pub name: String, pub dir: bool, pub link: bool, pub exec: bool, pub ignored: bool }`; `list_dir(dir, hidden, ignored) -> io::Result<Vec<Listed>>` (ignored marks entries the rules would hide; only set when `ignored` is true).
- `Entry { path, dir, link, exec, ignored }`; `Node` gains `link, exec, ignored`.
- `ExplorerOpts { hidden, ignored, classify: bool, collapse: bool, preview: Preview }`, `enum Preview { Main, Float, Off }`; `Explorer.opts`; `Session.explorer_opts` = defaults for new explorers; `neo.explorer.options{}` sets defaults and applies them to every explorer; toggles change one explorer.
- Groups `ExplorerExec` (green bold), `ExplorerLink` (cyan), `ExplorerHidden` (white), `ExplorerIgnored` (bright_black).
- [ ] Tests: `list_dir_marks_links_execs_and_ignored`; explorer_buffers `toggles_are_per_explorer`; render checked in Task 4.
- [ ] Commit `feat: explorer entry facts and per-explorer options`.

### Task 4: tree connectors, gutter, row decor

**Files:** `src/core/explorer.rs`, `src/core/explorer_buffers.rs`, `src/core/session.rs`, `src/core/action.rs`, `src/core/item_buffers.rs`, `src/render/mod.rs`

**Interfaces:**
- `pub enum Paint { Group(&'static str), Rgb(u32) }`
- `pub struct RowDecor { pub visible: usize, pub prefix: Vec<(char, Paint)>, pub name: Range<usize>, pub name_paint: Vec<Paint>, pub mark: Option<(char, Paint)>, pub right: Option<(char, Paint)>, pub hits: Vec<usize> }`
- `pub fn decor_rows(text: &Rope, ex: &Explorer, rows: Range<usize>) -> Vec<RowDecor>`; `pub const GUTTER: u16 = 2`.
- `Session::text_rect(&self, w: WindowId, pane: PaneId) -> Option<Rect>` (layout rect minus gutter, minus filter box from Task 7).
- [ ] Tests: `decor_draws_connectors_and_last_child_corner` (fixture rows → prefixes `├╴`, `│ ├╴`, `╰╴`), render `explorer_rows_draw_guides_icons_and_hide_ids` updated, `cursor_in_explorer_is_shifted_by_the_gutter`.
- [ ] Commit `feat: explorer tree connectors`.

### Task 5: collapse single-child directories

**Files:** `src/core/explorer.rs`, `src/core/explorer_buffers.rs`

**Interfaces:** `Node.chain: Vec<PathBuf>` (intermediates, top first); `Explorer.chains: HashMap<u64, Vec<u64>>`.
- [ ] Tests: render `a/b/c/` as one line when `a`,`b` hold one dir each; diff: unchanged → no ops; rename middle → `Move(a/b, a/x)`; delete line → `Delete(a)`; `a/b/c` → `c` → `Move(a/b/c, c)` + `Delete(a)`; toggle opens the deepest; filtered views don't collapse.
- [ ] Commit `feat: collapse single-child directories`.

### Task 6: git status

**Files:** Create `src/git.rs`; modify `src/lib.rs`, `src/server/mod.rs`, `src/core/session.rs`, `src/core/explorer.rs`, `src/core/explorer_buffers.rs`, `src/core/action.rs`, `src/highlight/default.toml`

**Interfaces:** `pub enum GitStatus { Unmerged, Deleted, Modified, Renamed, Added, Staged, Untracked }` (that priority order); `pub fn parse_porcelain(top: &Path, out: &[u8]) -> HashMap<PathBuf, GitStatus>`; `pub fn status(dir: &Path) -> Result<HashMap<PathBuf, GitStatus>, String>`; `Session::take_git_spawns() -> Vec<GitJob { id: u64, dir: PathBuf }>`, `Session::git_done(id, result)`; `Explorer.git: HashMap<PathBuf, GitStatus>`; `Explorer::git_of(&self, path) -> Option<GitStatus>` (own, covering untracked dir, or most important descendant for dirs).
- [ ] Tests: parse (`" M a"`, `"A  b"`, `"?? d/"`, rename with `-z` second path, `"UU c"`), `status` on a temp repo, not-a-repo → `Ok(empty)`, decor paints name and right icon.
- [ ] Commit `feat: git status in the explorer`.

### Task 7: filter box, regex, toggles in the prompt, match highlights

**Files:** `src/core/items.rs`, `src/core/explorer_buffers.rs`, `src/core/input.rs`, `src/core/bindings.rs`, `src/core/action.rs`, `src/render/mod.rs`

**Interfaces:** `ItemLayer::set_regex(bool)`, `ItemLayer::regex() -> bool`, `ItemLayer::match_indices(&self, text: &str, m: &mut Matcher) -> Vec<u32>`; action `explorer_toggle_regex` (`alt-r`); `Session::explorer_box(w, pane) -> bool`.
- [ ] Tests: `regex_mode_filters_in_source_order` (bad pattern → nothing shown), `alt_h_in_the_filter_prompt_restarts_the_walk`, render `filter_box_shows_title_flags_query_and_count`, `filtered_names_highlight_matches`.
- [ ] Commit `feat: explorer filter box and toggles`.

### Task 8: preview

**Files:** `src/core/explorer_buffers.rs`, `src/core/session.rs` (Window field), `src/server/mod.rs`, `src/core/item_buffers.rs`

**Interfaces:** `Window.explorer_preview: Option<ExplorerPreview>`; `Session::update_explorer_previews()` run in `reconcile` after `update_items`.
- [ ] Tests: main mode shows file under cursor in return pane and restores the scratch (with text) on focus leave; dirs restore; `enter` keeps; float mode opens a float beside and closes on focus leave.
- [ ] Commit `feat: explorer preview`.

### Task 9: per-window sidebars, Lua options, docs

**Files:** `src/lua/ui.rs`, `src/lua/mod.rs` (if `neo.window` belongs there), `runtime/lua/neo/explorer.lua`, `src/explorer_tests.rs`, `README.md`, `CLAUDE.md`
- [ ] Tests: `two_windows_have_their_own_sidebars` (toggle in window 2 leaves window 1's panel), `neo.explorer.options{ classify=false, collapse=false, preview="float" }` round trip.
- [ ] Commit `feat: per-window explorer sidebars` and `docs: explorer polish`.

## Known omissions

- Git status isn't refreshed by changes made outside neo (no watcher).
- Collapse isn't applied to filtered views.
- Hidden is "name starts with `.`"; Windows hidden attributes aren't read.
- Devicon colours are RGB; terminals without truecolor get the nearest the terminal does.

## Changes made while building

- `Paint`/`RowDecor` cover everything a row draws (prefix, name paints, mark, right icon, filter hits); the old per-line `Decor`/`decor`/`icon_for` are gone.
- `git::status` spells paths from the directory it was given (`rev-parse --show-prefix`), not git's resolved top level, so symlinked roots still match.
- The filtered view stats each shown file for link/exec marks, but doesn't know which are ignored (no gray there).
- In-prompt toggles use the explorer keymap's bindings (so rebinding `alt-h`/`alt-i`/`alt-r` carries over).
- `explorer_open` ends a main preview before opening, so jumps and unsaved checks see the pane's real buffer.
- `tests/multiplexer.rs::focus_pane_moves_cursor_and_sends_draw` flakes about 1 run in 30 on `1f29b3f` too (an extra draw is taken as the reply); untouched.
