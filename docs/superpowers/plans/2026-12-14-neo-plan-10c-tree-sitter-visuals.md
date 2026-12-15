# neo Plan 10c: Tree-sitter Visuals, Scrollbar, Directives, Inspection & Indents

> **For agentic workers:** Steps use checkbox (`- [x]`) syntax for tracking. Implement task by task, committing each.

**Goal:** the last third of Plan 10 (`2026-12-14-neo-nvim-parity-roadmap.md`): rainbow indent guides + scope (`3.7`), rainbow delimiters (`3.8`), colour swatches (`3.10`), scrollbar with signs (`3.12`), scope dimming + bigfile auto-disable (`3.13`), custom query directives + template filetypes (`3.14`), and tree-sitter inspection + `indents.scm` auto-indent (`3.15`).

**Tech Stack:** Rust + Lua runtime plugins. No new dependencies, no protocol change (`PROTOCOL_VERSION` stays 10).

---

## Context & Decisions

- **Options** (`core/options.rs`, wired per the usual slot list): `scrollbar` (bool, off), `rainbow_delimiters` (bool, off), `dim_scope` (bool, off), `bigfile_threshold` (int bytes, 1_500_000). `indent_guides` already exists (default on) but render never read it. Opt-in defaults keep today's look untouched until `:set`.
- **Indent guides (`3.7`):** render-only, in the glyph loop: a space cell in a line's leading whitespace at `col % indent_width == indent_width - 1` paints `│` in `SnacksIndent<level>`; inside the cursor's indent block (contiguous lines at-or-deeper than the cursor line) the guide at the cursor's own level paints `SnacksIndentScope<level>`. Same buffer-kind exclusions as `list`.
- **Dim scope (`3.13`):** the cursor's innermost fold range (fold ranges are then populated whenever `sticky_context > 0` **or** `dim_scope`); lines outside it get the `Dim` group overlaid right after syntax, so extmarks/search/selection still win. No fold scope ⇒ nothing dims.
- **Bigfile (`3.13`):** a buffer whose byte length exceeds the threshold gets no `Syntax` in `update_syntax` (threshold = minimum over attached windows) and, in render, no syntax spans, guides, rainbow, scrollbar markers or dim. Parse budgets already exist; this is the size gate in front of them.
- **Rainbow delimiters (`3.8`):** inside `syntax_styles`, spans captured `@punctuation.bracket` are recoloured `RainbowDelimiter{Red,Yellow,Blue,Orange,Green,Violet,Cyan}` by nesting depth (stack scan over sorted spans, `()[]{}` only). Depth is relative to the visible range (v1).
- **Scrollbar (`3.12`):** overlay on the pane's last text column (no chrome change): `ScrollbarThumb` where the visible window sits, markers by priority — diagnostics `●` in `DiagnosticSign<Sev>`, extmark signs (todo etc.) in their sign group, search matches in `Search`, trailing-whitespace lines in `NonText`. Markers scan the whole buffer per render (bigfile guard covers the pathological case).
- **Colour swatches (`3.10`):** Lua, following `todo.lua`: `runtime/lua/neo/colors.lua` scans on `BufOpen`/`TextChanged` for `#rgb`/`#rrggbb`/`#rrggbbaa`, `rgb()`/`rgba()`, `hsl()`/`hsla()`, mints one `ColorSwatch<RRGGBB>` group per colour via `neo.api.set_hl`, and sets an inline `■` extmark (`virt_text_pos = "inline"`). Toggles are `alt-I` (indent guides), `alt-D` (dim), `alt-H` (swatches) in `runtime/plugin/visual.lua` — neo has no `<localleader>` token, `\` is already flash's fuzzy key, and `space D` is the diagnostics-workspace picker.
- **Directives (`3.14`):** `Pred::CustomDirective{name, args}` for any unknown `name!` (parsed before the silent-swallow, no-op at eval when unregistered). Built-in `set-tera-host-lang!` pushes an `injection.language` prop; custom Lua directives (`neo.api.add_directive`, `neo.directives` registry) return a props table merged into `MatchMeta.props`. Filetypes: a trailing `.tera` segment ⇒ `tera`; a trailing `.tmpl` segment is stripped and the rest re-detected (`foo.toml.tmpl` ⇒ `toml`); shebang detection (env-aware) as the last fallback in `Filetypes::detect(path, first_line)`.
- **Inspection (`3.15`):** Rust `:inspect` / `:inspect-tree` / `:edit-query` actions (no Lua command registry exists) filling `Window.popup` from on-demand `highlights` matches at the cursor and a new `Syntax::node_path`; keys `space u i` / `space u t` / `space u T`.
- **Indents (`3.15`):** `indents.scm` warmed like `folds`; `@indent`/`@auto`/`@stop` captures cached on the buffer in `update_syntax` (no predicate eval, same as folds) and consulted by `Enter` (`Action::InsertNewline`) to override the copied indent.

---

### Task 1: Options and default groups

- [x] `scrollbar`, `rainbow_delimiters`, `dim_scope`, `bigfile_threshold` in `options.rs` (infos/slots/overlay/get/apply).
- [x] Default groups: `SnacksIndent1..8`, `SnacksIndentScope1..8`, `RainbowDelimiter*`, `ScrollbarThumb`, `Dim`.
- [x] Commit `feat: visual options (scrollbar, rainbow delimiters, dim scope, bigfile)`.

### Task 2: Indent guides, dim scope, bigfile guard (`3.7`, `3.13`)

- [x] `PaneCtx` fields from per-pane `buffer_options`; guides + scope painting in the glyph loop; `Dim` overlay outside the cursor's fold scope; fold ranges populated when `dim_scope` too.
- [x] Bigfile: `Session::bigfile_threshold()` (min over windows); `update_syntax` skips syntax for big buffers; render skips spans/guides when big.
- [x] Tests; commit `feat: indent guides, scope dimming and bigfile guard`.

### Task 3: Rainbow delimiters (`3.8`)

- [x] Depth recolour of `@punctuation.bracket` spans in `syntax_styles`, gated by the option; tests (fixture grammar or unit-level span test).
- [x] Commit `feat: rainbow delimiters`.

### Task 4: Scrollbar (`3.12`)

- [x] Marker map per pane (diagnostics, extmark signs, search, trailing whitespace); thumb + marker overlay on the last text column; tests.
- [x] Commit `feat: scrollbar with diagnostic/search/todo markers`.

### Task 5: Colour swatches and visual toggles (`3.10`)

- [x] `runtime/lua/neo/colors.lua + `runtime/lua/neo/visual.lua` + `runtime/plugin/visual.lua` (`\ I`, `\ D`, `\ H`); meta stubs if needed; Lua tests.
- [x] Commit `feat: colour swatches and visual toggles`.

### Task 6: Custom directives and template filetypes (`3.14`)

- [x] `Pred::CustomDirective`, built-in `set-tera-host-lang!`, `neo.api.add_directive`, meta stub.
- [x] `Filetypes::detect(path, first_line)`: `.tera`/`.tmpl` compound rules + shebang fallback; thread `first_line` through callers.
- [x] Tests; commit `feat: custom query directives and template filetypes`.

### Task 7: Inspection and `indents.scm` (`3.15`)

- [x] `Syntax::node_path` + `indent_captures`; warm `indents`; cache on buffer in `update_syntax`.
- [x] `:inspect`, `:inspect-tree`, `:edit-query` actions + `typed.rs` + `space u i/t/T` keys.
- [x] `Enter` indent override from indents captures; tests.
- [x] Commit `feat: tree-sitter inspection and indents.scm auto-indent`.

### Task 8: Docs

- [ ] README, AGENTS.md, roadmap note.
- [ ] Commit `docs: plan 10c done`.

---

## Known Omissions (Plan 10c)

- Guides: space indents only (tab cells get no guide); scope block is indent-based, not tree-sitter nodes.
- Dim: scope is the innermost *fold*, so buffers with no folds never dim; single-line scopes dim nothing.
- Bigfile: the parse skip uses the smallest window threshold; render still walks display rows for big buffers.
- Rainbow: depth counts from the top of the visible range, so a pane scrolled mid-expression starts at depth 1; `<>` brackets are not counted (generics).
- Scrollbar: thumb math is line-based (wrong under wrap/folds); no latest-edit marker; markers are rescanned every render.
- Swatches: alpha is dropped (first 6 hex digits / rgb part); named CSS colours (`red`, `rebeccapurple`) are not matched.
- Directives: custom directive fns can only merge props (no range/text edits like `offset!`/`gsub!`); `indents.scm` and `folds.scm` patterns run without predicate evaluation.
- Indents: only `Enter` consults `indents.scm` (not `o`/`O`); `@auto` aligns to the capture's start column.
- Inspect: captures come from the on-demand `highlights` query, so `:inspect` may compile a query render never warmed.
