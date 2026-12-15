# neo Plan 10a: Extmarks, Signs, Style Polish, Listchars & Todo Comments

> **For agentic workers:** Steps use checkbox (`- [ ]`) syntax for tracking. Implement task by task, committing each.

**Goal:** the first third of Plan 10 (`2026-12-14-neo-nvim-parity-roadmap.md`): the decoration items that paint cells without changing which text lands on which screen row. `3.1` extmarks (highlights, signs, number/line highlights, end-of-line virtual text), `3.2` undercurl + `sp`, `NormalNC`, focus/Insert-aware `CursorLine`, `MatchParen`, `3.3` `list`/`listchars`, `3.5` the sign column, `3.11` todo comments.

**Tech Stack:** Rust + LuaJIT runtime plugin, no new dependencies. Protocol `9 → 10` (`Style` gains `undercurl` and `sp`).

---

## Context & Decisions

- **Split:** Plan 10 is fifteen items. 10a takes the cell decorations (above). 10b takes the items that change the text-to-row mapping: soft wrap (`3.4`), folding (`3.6`), sticky context (`3.9`), plus inline virtual text and virtual lines (the half of `3.1` that moves text). 10c takes the tree-sitter visuals and heavy-buffer guards: indent guides + scope (`3.7`), rainbow delimiters (`3.8`), color swatches (`3.10`), scrollbar (`3.12`), dim + bigfile (`3.13`), directives (`3.14`), inspection + `indents.scm` (`3.15`).
- **Extmarks** (`core/extmark.rs`, pure): `Buffer.extmarks: Vec<Extmark>`, each `{ id, ns, start, end, hl, priority, sign, sign_hl, number_hl, line_hl, virt_text }` over char indices. Namespaces are the existing highlight namespaces (`neo.api.create_namespace`), as in nvim. Marks map through every change in `Buffer::note_change` like diagnostics: `start` with `Assoc::After` (nvim's `right_gravity`), `end` with `Assoc::Before`, clamped to `end >= start`. `set_text_untracked` clears them. Ids count up per buffer.
- **Lua:** `neo.buf.set_extmark(buf, ns, row, col, opts) -> id` (opts: `id`, `end_row`, `end_col`, `hl_group`, `priority` (default 4096, nvim's), `sign_text`, `sign_hl_group`, `number_hl_group`, `line_hl_group`, `virt_text = { {text, hl?}, … }`), `neo.buf.del_extmark(buf, ns, id)`, `neo.buf.clear_namespace(buf, ns, first?, last?)`, `neo.buf.get_extmarks(buf, ns, first?, last?)` (`{ id, row, col, end_row, end_col }`, rows `[first, last)` by start). Positions are the Lua bones' row + byte column. Buffer `0` is the focused one.
- **Render order per glyph:** syntax → extmark `hl_group`s by ascending priority → diagnostic underline → cursorline → search → flash → selection → cursor. `line_hl_group` paints the row under everything. End-of-line virtual text follows the diagnostic's, one cell apart.
- **Sign column** (`3.5`): option `signcolumn` = `auto` (default: shown while the buffer has a diagnostic or a sign mark) / `yes` / `no`, two cells left of the line numbers, file buffers only (not item, explorer, multi or terminal buffers). A row shows its highest-priority sign mark, else its worst diagnostic (`●` in `DiagnosticSign<Sev>`, linked to `Diagnostic<Sev>`); a sign mark's `number_hl_group` paints the number. `pane_chrome` adds the width, so every scroll computation follows.
- **Style** (`3.2`): `Style.undercurl` and `Style.sp` (underline colour; `Color::Reset` = the text colour), `undercurl`/`sp` theme keys. The client writes `SGR 4:3` and `58;…`. The default theme's `DiagnosticUnderline*` become undercurls coloured per severity.
- **`NormalNC`:** unfocused panes use `Normal` overlaid with `NormalNC` (empty by default, so nothing changes until a theme sets it).
- **`CursorLine`** shows only in the focused pane and outside Insert mode (explorer panes keep theirs: it is their cursor).
- **`MatchParen`:** in the focused pane, outside Insert mode, a primary cursor on a bracket paints it and its match (`motion::matching_bracket`, searched only within the visible rows).
- **`list` / `listchars`** (`3.3`): `list` (bool, default off) and `listchars` (default `tab:> ,trail:-,nbsp:+`, nvim's; keys `tab` (2–3 chars), `trail`, `nbsp`, `extends`, `precedes`), validated when set. `tab`/`trail`/`nbsp` paint `Whitespace`; `extends`/`precedes` paint `NonText` in the last/first column when the row is cut by horizontal scroll.
- **Todo comments** (`3.11`): `runtime/lua/neo/todo.lua` + `runtime/plugin/todo.lua`. A new autocmd `TextChanged` (fired by `Session::fire_text_changed`, run from `reconcile` before `update_syntax`, once per file buffer whose version moved since it last fired) plus `BufOpen` rescans the buffer: `KEYWORD:` / `KEYWORD(x):` matches set extmarks in namespace `todo` (`TodoBg<KIND>` on the keyword, `TodoFg<KIND>` to the line end, sign `TodoSign<KIND>`). Kinds and aliases follow todo-comments.nvim (`FIX`=`FIXME`/`BUG`/`FIXIT`/`ISSUE`, `TODO`, `DONE`, `HACK`, `WARN`=`WARNING`/`XXX`, `PERF`=`OPTIM`/`PERFORMANCE`/`OPTIMIZE`, `NOTE`=`INFO`, `TEST`=`TESTING`/`PASSED`/`FAILED`). `] t` / `[ t` jump between them. `require("neo.todo").setup{ keywords = … }` replaces the table.

---

### Task 1: Undercurl and underline colour (`3.2`, protocol 10)

- [ ] `Style { undercurl, sp }`, `overlaid`; `HlAttrs` `undercurl`/`sp`; client SGR; `PROTOCOL_VERSION = 10` + wire snapshot.
- [ ] Default theme: `DiagnosticUnderline*` undercurl + `sp`.
- [ ] Commit `feat: undercurl and underline colour (protocol 10)`.

### Task 2: NormalNC, focus-aware CursorLine, MatchParen

- [ ] Render: `NormalNC` for unfocused panes; `CursorLine` only focused + not Insert (explorers always); `MatchParen`.
- [ ] Tests in `render/mod.rs`; commit `feat: NormalNC, focus-aware cursorline, MatchParen`.

### Task 3: Extmarks (`3.1`)

- [ ] `core/extmark.rs` (struct, map, tests); `Buffer.extmarks`; mapping in `note_change`, cleared in `set_text_untracked`.
- [ ] Lua `neo.buf.{set_extmark,del_extmark,clear_namespace,get_extmarks}`.
- [ ] Render: `hl_group`, `line_hl_group`, eol `virt_text`.
- [ ] Commit `feat: extmarks`.

### Task 4: Sign column (`3.5`)

- [ ] Option `signcolumn`; `pane_chrome` width; render signs (marks, diagnostics) and `number_hl_group`; `DiagnosticSign*` groups.
- [ ] Commit `feat: sign column`.

### Task 5: `list` / `listchars` (`3.3`)

- [ ] Options `list`, `listchars` (parsed and validated); render; `Whitespace`/`NonText` groups.
- [ ] Commit `feat: list and listchars`.

### Task 6: Todo comments (`3.11`)

- [ ] `TextChanged` autocmd; `neo/todo.lua`, `plugin/todo.lua` (`] t`, `[ t`); default groups; tests.
- [ ] Commit `feat: todo comments`.

### Task 7: Docs

- [ ] README, AGENTS.md, `runtime/lua/meta/neo.lua`, roadmap note, TODO.md.

---

## Known Omissions (Plan 10a)

- Extmarks: no inline virtual text, virtual lines, `conceal`, `hl_eol`, `invalidate` or `strict` (10b moves text; the rest on request); signs are one mark per row (no stacked `signcolumn=auto:2`).
- Sign column: no `numhl` for diagnostic signs (a mark's `number_hl_group` covers it), not in multibuffers.
- `listchars`: no `space`, `lead`, `multispace`, `eol` or `leadmultispace`.
- Todo comments: matched by pattern, not limited to tree-sitter comment nodes; the whole buffer is rescanned per change.
