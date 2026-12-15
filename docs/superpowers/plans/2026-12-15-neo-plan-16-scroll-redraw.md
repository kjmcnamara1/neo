# neo Plan 16: Cheap Scrolling (Terminal Scroll Ops & Incremental Pane Render)

**Goal:** a one-line scroll costs about what it costs in Neovim: the
terminal shifts the text it already shows, and only the rows that scroll
in are rendered, diffed and sent.

**Status:** planned. Not started.

## Why a scroll step is expensive today

Measured in Plan 14 (pty, 200x60, `src/core/session.rs`, rust-analyzer
attached):

| Stage | Cost per one-line scroll |
| --- | --- |
| `render_window` (whole grid from scratch) | ~1.9 ms release, several times that in debug |
| `Grid::diff` (cell-by-cell at the same position) | nearly every text cell differs after a shift |
| `ServerMsg::Draw` on the wire + client paint | 20–30 KB per frame |
| Terminal parse + repaint | proportional to the bytes |

Neovim does the opposite at each stage: its grid knows which screen
lines are still valid and redraws only the new ones (decoration
providers run only for those rows), its UI protocol has a `grid_scroll`
event, and the TUI turns it into a scroll region (`DECSTBM`, plus
`DECSLRM` margins for vertical splits) and `SU`/`SD`, then sends the one
exposed line: a few hundred bytes.

Smooth scrolling multiplies this by the frames per animation (~12 at
60 fps over 200 ms), and any key that scrolls (`ctrl-d`, `j` at the
edge, search jumps) pays it once.

## 16.1 Terminal scroll ops in the protocol (the big win)

Cuts bytes on the wire and the terminal's repaint; render cost unchanged.

**Server: detect a shift.** `Server` keeps `client.last: Option<Grid>`.
Before diffing, for each pane rect in the new frame (tiled panes only,
from `Layout::rects()`; floats and panels drawn over them disqualify an
overlapping rect), find `n` with `new.rows(rect)[i] == last.rows(rect)[i + n]`
for the rows that overlap. Cheap check: compare each new row's hash with
the old rows' hashes within the pane rect (rows are `width` cells;
hash once per row per frame) and take the `n` with the most matching
rows, accepting it when at least half the rect matches. `n` is bounded
by the rect height; `n == 0` is the plain diff.

**Wire.** `ServerMsg::Draw` gains `scrolls: Vec<ScrollOp>` with
`ScrollOp { rect: Rect, by: i16 }` (positive = content moves up),
applied by the client **before** `cells`. The server diffs `cells`
against a copy of `last` with the same shifts applied
(`Grid::shift(rect, by)`, filling exposed rows with a sentinel cell that
never equals a real one), so `cells` holds exactly the exposed rows plus
whatever else changed (cursor line, gutter signs, scrollbar thumb,
statusline). Bump `PROTOCOL_VERSION` (13 → 14) and the
`wire_format_snapshot` test.

**Client.** `paint` executes each op:
- full-width rect: `DECSTBM` (`CSI top;bottom r`), `SU`/`SD`
  (`CSI n S` / `CSI n T`), reset `CSI r`;
- narrower rect (vertical split): `CSI ?69 h` (DECLRMM), `DECSLRM`
  (`CSI left;right s`), then as above, then reset margins and `?69 l`.
Margins need the terminal to support DECLRMM. Detect at startup in
`client::query_terminal` with DECRQM (`CSI ?69 $ p`, reply
`CSI ?69;1|2 $ y`), sent in the same batch as the graphics and palette
queries, and carried as `Hello.scroll_margins` (new field, same protocol
bump). Without it the server only emits full-width ops.
Kitty image placements inside a scrolled rect move with the text in
some terminals and not others: the client re-sends placements that
intersect a scrolled rect (delete-by-image then place, as `paint`
already does on change).

**Fallbacks.** Disabled (plain diff) when: the window has no
`Hello.scroll_margins` and the rect is not full width; the client is
inside tmux/screen (`TMUX`/`STY`; scroll regions in a nested multiplexer
are its business, and we cannot verify margins there); `clear` is set
(resize, attach). An env/option kill switch (`scroll_ops`, default on)
for terminals that misbehave.

**Tests.**
- `Grid::shift` and the shift detector (pure): a grid scrolled by ±n in
  one pane of a vsplit finds exactly that op and leaves the other pane
  alone; a frame with a popup over the pane finds none.
- `paint` emits `DECSTBM`/`SU` (and `DECSLRM` with margins) before the
  cells, and resets the region.
- Round-trip check: a tiny VT model (the repo already has one in
  `src/term/screen.rs`) fed `paint`'s output for an old grid, then the
  scrolled frame, must equal the new grid cell for cell, across random
  shifts in random vsplit layouts. This is the test that keeps the
  feature honest.
- Multiplexer test: `ctrl-e` on a long file yields a `Draw` with one
  `ScrollOp` and only a few rows of `cells`.

**Acceptance:** in the Plan 14 pty bench, a `ctrl-d` frame drops from
~20 KB to under 2 KB on a full-width pane, and under 4 KB per pane in a
vsplit with margins.

## 16.2 Incremental pane render (saves the ~2 ms render)

Cuts server CPU per frame; bytes unchanged (16.1 handles those).

`render_pane` builds every visible row each frame. Most of the per-row
work (syntax spans, extmark layers, indent guides, rainbow, diagnostics,
listchars) depends only on that buffer line and a few inputs that rarely
change; a scroll changes which lines are visible, not what they look
like.

**Row cache.** Per pane, keep the rendered text-area rows of the last
frame keyed by buffer line (and wrap segment), plus a `RowKey` of what
they depend on:

- buffer id and `version`, syntax tree generation, extmark generation
  (add a counter bumped on any extmark change in a namespace),
  diagnostics generation;
- highlight generation (`rebuild_highlights`), window options hash
  (`list`, `indent_guides`, `rainbow_delimiters`, `wrap`, tab width …),
  text rect width;
- per row: whether it is the cursor line, holds a selection, a search
  match, the flash, `MatchParen`, a yank flash, the indent scope, or a
  sticky-context row: these are painted as **overlays** after the cache,
  not cached.

On render, rows whose line is in the cache and whose global key matches
are copied; only missing rows run the full pipeline (span queries limited
to the new line range, which `Syntax::spans` already supports). Any
global key change drops the pane's cache. The gutter (numbers, signs) and
the scrollbar stay per-frame: they are cheap.

**Order of work.** First split `render_pane` into "base row" (cached:
text, syntax, extmark highlights, virtual text, guides, rainbow,
diagnostics underline, listchars) and "overlay" (cursor line, selections,
search, flash, matchparen, yank, cursors, scope) stages without caching,
and prove the output is byte-identical on the existing render tests. Then
add the cache.

**Tests.** Every existing render test runs twice, cold and warm cache
(a helper renders, mutates nothing, renders again and compares); targeted
tests that an edit, a theme change, a new extmark, a diagnostic and an
option change each invalidate; a scroll by one line re-renders exactly
one row (count via a test-only counter).

**Acceptance:** the Plan 14 perf probe (`render` on `session.rs` scrolled
by one line per iteration) drops from ~1.9 ms to under 0.5 ms release.

## Order

16.1 first: it is self-contained (render untouched), it removes the
dominant cost (bytes and terminal repaint), and the VT round-trip test
guards it. 16.2 after, behind the byte-identical refactor step.

## Non-goals

- Horizontal scroll ops (`hscroll`): rare, and terminals have no cheap
  horizontal shift without margins tricks per row.
- Scroll ops for floats/panels, and for wrapped display rows that change
  height; those fall back to the plain diff.
- Rewriting smooth scrolling: it benefits automatically.

## Known omissions (expected at the end)

- Terminals without DECLRMM get scroll ops only for full-width panes.
- Inside tmux/screen the plain diff is used.
