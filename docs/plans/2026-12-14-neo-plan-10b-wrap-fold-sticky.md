# neo Plan 10b: Soft Wrap, Folding, Sticky Context & Inline Virtual Text

> **For agentic workers:** Steps use checkbox (`- [x]`) syntax for tracking. Implement task by task, committing each.

**Goal:** the second third of Plan 10 (`2026-12-14-neo-nvim-parity-roadmap.md`): everything that changes which buffer text lands on which screen row. Soft wrap (`3.4`), code folding (`3.6`), sticky context (`3.9`), and the text-moving half of `3.1` (inline/overlay virtual text, virtual lines).

**Tech Stack:** Rust only. No new dependencies, no protocol change (`PROTOCOL_VERSION` stays 10).

---

## Context & Decisions

- **Display rows:** a new pure module `core/display.rs` turns a pane's buffer lines into display rows. `Pane.scroll` stays a *buffer line* (every existing caller — mouse, items, terminal, explorer — keeps working); render and `ensure_cursor_visible` expand lines into rows through the same helper. A row is one of: a text segment of a buffer line (`Seg`), a closed fold (`Fold`), or a virtual line (`Virt`). With wrap off, no folds and no virtual lines, rows are exactly today's 1:1 lines, so the refactor is behaviour-preserving until a feature turns on.
- **Segments:** `line_segments(line, width, cfg)` splits a laid-out line at `width` columns (greedy; with `linebreak`, at the last whitespace that fits). Continuation segments honour `breakindent` by painting at the line's indent. Tabs keep their whole-line widths inside continuations (v1 shortcut).
- **Options:** `wrap` (default **on**? no — off, to keep today's horizontal-scroll behaviour the default; nvim defaults `wrap` on, but neo's panes were built nowrap, and `gj`/`gk` only mean something with wrap. Default off, `:set wrap` opts in), `linebreak` (off), `breakindent` (off), `foldenable` (on), `foldmethod` (`indent` default | `syntax`), `foldlevel` (99 = everything open, so enabling folds changes nothing until `zM`/`:set foldlevel`), `sticky_context` (0 = off).
- **Folds:** ranges are `(start_line, end_line)` inclusive pairs. `indent` folds come from a pure scan (`core/fold.rs`); `syntax` folds from `folds.scm` `@fold` captures, computed in `update_syntax` into `Buffer.syntax_folds` (render only ever sees cached queries). `Pane.folded` holds the closed ranges; it is initialised from `foldlevel` when a pane first shows a buffer (`Pane.fold_init_for`). Vertical motions skip hidden lines; a cursor that lands inside a closed fold opens the folds containing it (in `ensure_cursor_visible`).
- **Sticky context:** ancestor fold ranges of the cursor line (from whichever fold source is active), outermost first, capped by `sticky_context` rows reserved at the top of the pane. Render-only; `ensure_cursor_visible` shrinks its height by the same count.
- **Virtual text:** `virt_text_pos`: `eol` (current behaviour, default) | `inline` (chunks painted at the mark's start char, following glyphs shift right, clipped at the row edge) | `overlay` (chunks replace the glyphs at the mark). `virt_lines`: extra rows below the mark's line, in the display-rows stream.
- **Keys:** `g j` / `g k` display-line motions (count-aware, Extend-aware). Folds: `z a` toggle, `z c`/`z o` close/open at cursor, `z C`/`z O` close/open at cursor and below, `z M` close all, `z R` open all.

---

### Task 1: Options (`wrap`, `linebreak`, `breakindent`, `foldenable`, `foldmethod`, `foldlevel`, `sticky_context`)

- [x] `OPTION_INFOS`/layers/`apply` plumbing for all seven; `FoldMethod` enum (`indent`|`syntax`) like `SignColumn`.
- [x] Commit `feat: wrap and fold options`.

### Task 2: Display segments (`core/display.rs`)

- [x] `line_segments` (greedy + `linebreak` + `breakindent` origin), `rows_from` (segments, closed folds, virtual-line counts), `rows_between`; unit tests.
- [x] Commit `feat: display rows for wrap, folds and virtual lines`.

### Task 3: Wrap rendering + `gj`/`gk`

- [x] `render_pane` iterates display rows; gutter numbers only on a line's first segment; `hscroll` ignored while wrapping.
- [x] `ensure_cursor_visible` display-aware when wrap/folds/virt/sticky apply (fast path unchanged otherwise).
- [x] `Action::DisplayLine { down }`, `g j`/`g k` bindings; session + render tests.
- [x] Commit `feat: soft wrap with gj/gk`.

### Task 4: Inline/overlay virtual text & virtual lines (`3.1` remainder)

- [x] `Extmark { virt_text_pos, virt_lines }`; Lua `virt_text_pos` / `virt_lines` opts; `meta/neo.lua` stubs.
- [x] Render inline (shift) and overlay (replace) in the segment glyph loop; virtual lines as display rows.
- [x] Commit `feat: inline virtual text and virtual lines`.

### Task 5: Folding (`3.6`)

- [x] `core/fold.rs`: indent folds, levels, hidden-line stepping; `Syntax::fold_ranges` + warm `folds`; `Buffer.syntax_folds` refreshed in `update_syntax`.
- [x] `Pane.folded` + foldlevel initialisation; `z a/zc/zo/zC/zO/zM/zR` actions + bindings; vertical motions skip hidden lines; cursor inside a fold opens it.
- [x] Render fold rows (`Folded` group, `… +N` suffix); tests.
- [x] Commit `feat: folding`.

### Task 6: Sticky context (`3.9`)

- [x] Ancestor fold starts above the cursor, reserved rows at the pane top (`Context` group); `ensure_cursor_visible` accounts for them.
- [x] Commit `feat: sticky context`.

### Task 7: Docs

- [x] README, AGENTS.md, roadmap note.

---

## Known Omissions (Plan 10b)

- Folding: no LSP `foldingRange` source, no `foldmethod=manual` (z-commands act on computed folds), no `zj`/`zk` or `h`/`l` fold navigation, no `scrollLeftOnCaret`; `:set foldlevel` re-derives panes a fold command has not touched yet. Word motions and search land inside folds without opening them (vertical motions, `gj`/`gk` and cursor visibility do open/skip). `folds.scm` patterns run without predicate evaluation. Indent folds are cached at the configured `tab_width`; a per-window override recomputes them on the fly.
- Wrap: continuations keep whole-line tab widths; `list`/`listchars` are off while wrapping; inline virtual text is clipped at a segment edge and marks at the line end or inside a grapheme are not drawn; horizontal scrolling is off.
- Sticky: ancestors come from fold ranges, not the syntax tree, so an ancestor that is not a fold start does not pin; numbers in sticky rows are blank; `ensure_cursor_visible` reserves ancestor rows even when some are already on screen.
- Virtual lines on lines hidden inside a closed fold stay hidden with them.
