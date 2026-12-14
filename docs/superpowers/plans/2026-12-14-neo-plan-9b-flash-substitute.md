# neo Plan 9b: Flash Extensions & `:s` Substitution

> **For agentic workers:** Steps use checkbox (`- [ ]`) syntax for tracking. Implement task by task, committing each.

**Goal:** the second half of Plan 9 (`2.9`, `2.11` of `2026-12-14-neo-nvim-parity-roadmap.md`): flash across panes, tree-sitter node labels, the `/` label toggle, picker-list flash, and `:s` with a live preview.

**Tech Stack:** Rust + LuaJIT runtime plugins, no new dependencies, no protocol change.

---

## Context & Decisions

- **Multi-pane flash:** `Flash` keeps one list of matches; each `FlashMatch` names its `pane`, and `Flash.panes` holds the `(pane, buffer)` pairs it was computed for (render skips a pane whose buffer changed; the backdrop dims those panes). `neo.flash.show` takes an optional `pane` per match (default: the focused pane). `neo.win.list()` gives the window's tiled and docked panes (floats excluded, like flash.nvim's non-focusable exclusion); `neo.buf.lines(id, first?, last?)` reads another pane's rows. `flash.jump()` searches every listed pane; a label in another pane focuses it first.
- **Rainbow labels:** `FlashMatch.rainbow: Option<u8>` paints the label with `FlashRainbow1..6` (index mod 6) instead of `FlashLabel`. A zero-width match (`col == end_col`) draws only its label, which is how tree-sitter labels sit on a node's first char and on the char after it (flash.nvim's `before`/`after` overlay).
- **Tree-sitter primitive:** `neo.treesitter.ancestors(row, col)` returns the named nodes containing the position, innermost first, across every layer covering it, distinct by range (`{ row, col, end_row, end_col }`).
- **Tree-sitter flash** (`require("neo.flash").treesitter()`, `m n`): labels every ancestor of the cursor at both ends; a label selects that node. **Tree-sitter search** (`.treesitter_search()`, `m N`): type a pattern as in `jump`; every ancestor of every match (in the focused pane) is labelled; a label selects the node. Keys are under `m` so Helix's `S`/`R` stay; `S`/`R` go in the personal `init.lua`.
- **`/` labels toggle:** `Window.search_labels` (default on), flipped by `alt-s` inside a search prompt (flash.nvim's `toggle()`), and `update_search_flash` labels only when on.
- **Picker list flash:** `s` in a picker list labels each visible item's first char; a label moves the list cursor there (snacks `flash` action). Not in the filter prompt.
- **`:s`:** `[%]s/pat/repl/[flags]` (any non-alphanumeric delimiter; `substitute` also accepted). No `%`: the lines touched by the selections; `%`: the whole buffer. `pat` is neo's search regex (empty: register `/`); case follows `ignorecase`/`smartcase` unless flag `i`/`I`. `repl`: `&` and `\0` the match, `\1`..`\9` groups, `\n` a line break, `\\`, `\&`, `\/` (the delimiter) literal. Flag `g`: every match on a line, else the first. One undo step; register `/` gets the pattern; the message reports the count. Pure parsing and replacement in `core/substitute.rs`.
- **inccommand preview:** while a `:` prompt parses as `:s`, `Window.subst_preview` holds the matches (painted `Search` in the pane) and the changed lines after replacement, drawn as a bordered box over the bottom of the window area (`inccommand=split`), replacements painted `Substitute`. It is a render overlay, not a pane: the buffer is never touched until Enter.

---

### Task 1: Multi-pane and rainbow flash core

- [ ] `FlashMatch { pane, start, end, label, current, rainbow }`, `Flash { panes, backdrop, matches }`; render per pane; `FlashRainbow1..6` groups.
- [ ] `neo.flash.show` `pane`/`rainbow` fields; `neo.win.list()`; `neo.buf.lines(id, first?, last?)`.
- [ ] `flash.jump` across panes; tests in `src/flash_tests.rs`.
- [ ] Commit `feat: flash across panes`.

### Task 2: Tree-sitter flash

- [ ] `neo.treesitter.ancestors(row, col)`; `flash.treesitter()`, `flash.treesitter_search()`, keys `m n`/`m N`; fixture-grammar tests.
- [ ] Commit `feat: tree-sitter flash`.

### Task 3: `/` toggle and picker flash

- [ ] `Window.search_labels`, `alt-s` in a search prompt; picker action `flash` on `s`; tests.
- [ ] Commit `feat: search label toggle, picker flash`.

### Task 4: `:s` substitution

- [ ] `core/substitute.rs` (parse, replacement expansion, changes per line range) with unit tests; `Action::Substitute`; `typed::parse` hook; session tests.
- [ ] Commit `feat: :s substitution`.

### Task 5: inccommand preview

- [ ] `Window.subst_preview`, updated on each command-prompt key, cleared when the prompt closes; render overlay; `Substitute` group; tests.
- [ ] Commit `feat: live :s preview`.

### Task 6: Docs & personal config

- [ ] README, AGENTS.md, `runtime/lua/meta/neo.lua`; `~/.config/neo/init.lua`: `S` (normal) and `R` (extend).

---

## Known Omissions (Plan 9b)

- Flash: no remote mode (`r`, needs operator-pending), no `;`/`,` grow/shrink in tree-sitter mode, no flash from the picker's filter prompt (`alt-s`).
- `:s`: no line-number ranges (`10,20s`), no `c` (confirm) or `n` (count only) flags, no `~`/`\u`/`\U` case modifiers; no `inccommand` option (the preview is always on).
