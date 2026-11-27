# neo Motion and View Extras Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** more of Helix's default keys that neo lacks, each with
Helix's meaning. None of these keys is bound in neo today.

| Keys | Action name | Does |
|---|---|---|
| `ctrl-f` / `pagedown`, `ctrl-b` / `pageup` | `page_down`, `page_up` | scroll a full page and move the cursor with it |
| `z z` / `z t` / `z b` | `align_view_center` / `_top` / `_bottom` | scroll so the cursor's line is centred / at the top / at the bottom (scrolloff respected) |
| `z j` / `z k` | `scroll_down` / `scroll_up` | scroll one line (count: lines) |
| `g t` / `g c` / `g b` | `goto_window_top` / `_center` / `_bottom` | cursor to the first non-blank of the top / middle / bottom visible line (inside scrolloff); Extend extends |
| `X` | `extend_to_line_bounds` | each selection grows to whole lines |
| `alt-x` | `shrink_to_line_bounds` | each selection shrinks to the whole lines inside it (unchanged if none) |
| `ctrl-a` / `ctrl-x` | `increment` / `decrement` | the decimal number at or after each cursor, on its line, plus/minus the count; the selection covers the result |
| `ctrl-s` | `save_selection` | record the position in the jumplist |
| Insert `ctrl-w` | `delete_word_backward` | delete back to the previous word start (whitespace, then one class of chars; at a line start, the line break) |
| Insert `ctrl-u` | `delete_to_line_start` | delete back to the line's start |
| Insert `ctrl-k` | `delete_to_line_end` | delete to the line's end |

**Architecture:**
- The new scroll and view actions sit next to `ScrollHalfPage` in
  `action.rs`, and are exempt from cursor-follows-scroll the same way.
- The text-producing parts are pure functions in `edit.rs`:
  - line bounds
  - increment
  - insert-mode deletes (over gaps, through `build`)

## Tasks

- [ ] Pure functions with unit tests:
  - `extend_to_line_bounds`
  - `shrink_to_line_bounds`
  - `increment(text, sel, delta)`
  - `delete_word_backward`, `delete_to_line_start`, `delete_to_line_end`
    (gaps)
- [ ] Actions: `ScrollPage { down }`, `AlignView(Align)`,
      `GotoWindow(Align)`, `ExtendToLineBounds`, `ShrinkToLineBounds`,
      `Increment(i64)` (scaled by the count), `SaveSelection`, and the
      three insert deletes.
- [ ] Names and default keys as in the table.
- [ ] Session tests for each, through keys where they're key-specific.
- [ ] README: the key tables and action names.
- [ ] Commit `feat: page scrolling, view alignment, window gotos, line bounds, increment, insert deletes`.

## Added during execution

- `Q` / `q` macros, `.` (repeat the last insert), `gn` / `gp` and
  `:bnext` / `:bprev` (cycle the space's buffers), `(` / `)` (rotate the
  primary), `alt-d` / `alt-c` (no yank), and `ctrl-z` (suspend; handled by
  the client, which sends a resize on resume to get a full redraw).

## Known omissions

- `ctrl-a` handles decimal integers only (no hex, binary, dates or
  booleans as Helix does).
- `gw` (jump labels) and `alt-o`/`alt-i` (syntax-tree selection; the
  user excluded these in 5b) aren't included.
