# neo Plan 9a: Comments, Surround, Autopairs & Dial

> **For agentic workers:** Steps use checkbox (`- [ ]`) syntax for tracking. Implement task by task, committing each.

**Goal:** the editing half of Plan 9 (`2.1`, `2.2`, `2.3`, `2.5` of `2026-12-14-neo-nvim-parity-roadmap.md`). Plan 9b covers flash extensions (`2.9`) and `:s` with `inccommand` (`2.11`).

**Tech Stack:** Rust + LuaJIT runtime plugins, no new dependencies, no protocol change.

---

## Context & Decisions

- **Split:** Plan 9 is six items across Rust and Lua. 9a takes the four that are mostly runtime Lua over existing primitives; 9b takes the two that need new session state (multi-pane flash, substitution preview).
- **Autopairs live in Rust** (`edit::autopair_*`, pure; the session decides per window). They must run inside the Insert-mode key path (`InsertChar`, `DeleteBackward`, `InsertNewline`) so macros, `.` and multi-cursor behave like typed text; a Lua hook per key would re-enter Lua on every char. Rules follow nvim-autopairs: pair `()[]{}"'\``; no pair before a word char or `%'["`.$`; no quote pair after a word char; skip over a typed closer equal to the next char; backspace between a pair deletes both; Enter between brackets opens an indented line. With a syntax tree, nothing pairs inside a `string`/`comment` node (nvim-autopairs `check_ts`). Option `autopairs` (default on, buffer-local via `[filetype.options.<lang>]`). Off in explorer, item, multi and terminal buffers.
- **Comments, surround and dial are Lua** (`runtime/lua/neo/{comment,surround,dial}.lua`, keys in `runtime/plugin/editing.lua`), editing through `neo.buf.edit` (one undo step).
- **Comment strings:** `neo.bo.commentstring` when set and the language at the cursor is the buffer's; otherwise a built-in per-language table (`line`, `block`) in `comment.lua`, user-extendable (`require("neo.comment").langs.foo = { "-- %s", "{- %s -}" }`). Tree-sitter layer awareness comes from a new `neo.treesitter.lang_at(row, col)` (deepest layer covering the position).
- **Helix-aligned keys stay default** (as in Plan 8): comments are `ctrl-c` (line, Helix's `toggle_comments`), `space c` (line), `space C` (block); surround is `m s`/`m d`/`m r`/`m f`/`m F`/`m h` (Helix's `m s/m d/m r` plus mini.surround's find/highlight); dial replaces `ctrl-a`/`ctrl-x` and adds `g ctrl-a`/`g ctrl-x` (progressive). nvim's `gc`/`gb` (which shadow Helix's `g c`/`g b`) and the `##` double comment go in `~/.config/neo/init.lua`.
- **Surround finds pairs with the textobjects engine:** a new `require("neo.textobjects").find(ai, id, opts)` returns the per-selection ranges `select` would set, without setting them. Delimiters are `a` minus `i`.
- **`neo.highlight(ranges, ms?)`** reuses the yank flash (`Window.yank_flash`, `IncSearch`) for `m h`.

---

### Task 1: Autopairs (`2.3`)

- [x] Option `autopairs` (bool, default true) in `core/options.rs`.
- [x] `edit::autopair_insert(text, sel, c, in_code)`, `edit::autopair_delete`, `edit::autopair_newline` (pure, per range; `None` falls back to the plain edit).
- [x] `Session`: `autopairs_on(w)`, `syntax_inert_at(buf, char)` (string/comment node strictly around the position, any layer); wire into `InsertChar`, `DeleteBackward`, `InsertNewline`.
- [x] Tests: unit tests in `edit.rs`; a session test through `handle_key`; fixture-grammar test for the string check.
- [x] Commit `feat: autopairs in Insert mode`.

### Task 2: Lua primitives

- [x] `neo.treesitter.lang_at(row, col)`, `neo.highlight(ranges, ms?)`.
- [x] `textobjects.find(ai, id, opts)`.
- [x] Commit `feat: neo.treesitter.lang_at, neo.highlight, textobjects.find`.

### Task 3: Comment toggling (`2.1`)

- [x] `runtime/lua/neo/comment.lua`: `toggle_lines{double?}`, `toggle_block()`; blank lines ignored; uncomment when every non-blank line is commented, else comment at the least indent.
- [x] Keys `ctrl-c`, `space c`, `space C`; tests in `src/editing_tests.rs`.
- [x] Commit `feat: comment toggling`.

### Task 4: Surround (`2.2`)

- [x] `runtime/lua/neo/surround.lua`: add (`m s`), delete (`m d`), replace (`m r`), find right/left (`m f`/`m F`), highlight (`m h`). Pairs: `)]}>` tight, `([{<` padded, `b`→`()`, `q`→`""`, `t` tag (prompt), `f` call (prompt), any other punctuation doubled.
- [x] Tests; commit `feat: surround`.

### Task 5: Dial (`2.5`)

- [x] `runtime/lua/neo/dial.lua`: augends decimal (non-negative), hex, `%Y/%m/%d`, `%m/%d`, `%H:%M`, weekdays (short, full), bools (`true`/`false`, `True`/`False`), semver, `and`/`or`, `&&`/`||`, months, case cycling (identifiers of 2+ parts), `let`/`const`, hex colours, markdown headers (markdown only). Pick: a match covering the cursor (earliest start, then longest), else the nearest after it on the line.
- [x] Keys `ctrl-a`/`ctrl-x`/`g ctrl-a`/`g ctrl-x` (count aware); tests; commit `feat: dial`.

### Task 6: Docs & personal config

- [x] README keymap, AGENTS.md architecture line, `runtime/lua/meta/neo.lua` stubs.
- [ ] `~/.config/neo/init.lua`: `g c`, `g b`, `g #` (double comment).

---

## Known Omissions (Plan 9a)

- Autopairs: no fast-wrap, no per-language rules (Rust lifetimes `'a` still pair after `<`/`&`), no multi-char pairs.
- Comments: block toggling is per selection, not per line; no `commentstring` per injected language beyond the built-in table.
- Surround: no `n_lines` override key (`mn`), no inner-whitespace trimming on `(` delete.
- Dial: Extend-mode selections dial only at their head line (no "every match in the selection").
