# neo Plan 7c: Multi-File Buffer (Zed-style Multibuffer) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** a buffer made of excerpts from many files, as in Zed: each
excerpt shows some lines of a file under a file header, edits made in
it land in the files' own buffers, and edits made elsewhere show up in
it. `:w` writes the changed files. Picker results (grep, references,
diagnostics, symbols) go into one with `alt-enter`.

**Architecture:** a multibuffer is a real `nofile` buffer carrying a
`Multi` (`Buffer.multi`). Its text is the excerpts laid out one after
another, each under a header line. The **source buffers own the
truth**: an edit in the multibuffer is translated into one change per
source buffer and applied there (with its history, LSP sync and syntax);
the multibuffer's text then follows. Every change to a source, from
anywhere, reaches its multibuffers through one hook in
`Session::sync_panes`, which re-renders the touched excerpts as a
minimal untracked change. So there is one data path, and the
multibuffer never drifts from its files.

**Tech Stack:** Rust, plus Lua in the picker runtime. No new
dependencies.

**Spec:** `docs/superpowers/specs/2026-11-27-neo-item-buffers-design.md`
("Decisions (2026-11-29)", question 3: "Zed-style multi-file buffer:
excerpts from many files, editable, edits written back to each file").
The user said "dive in" for roadmap phases: the scoping below is mine.

## Context & Decisions

### The model (`core/multi.rs`, pure)

- `Multi { excerpts: Vec<Excerpt>, undo: Vec<Step>, redo: Vec<Step> }`.
- `Excerpt { buf, start, end, synthetic, label }`: source chars
  `[start, end)`, always **whole lines** (`start` is a line start, `end`
  is a line start or the end of the text). `synthetic` is set when the
  excerpt is non-empty and its last char isn't a line break (the end of
  a file with no final newline): the multibuffer adds a `\n` that
  belongs to no file. `label` is the header text: the file's path
  relative to the space root for the first excerpt of each file, `""`
  for the following excerpts of the same file (drawn as a separator
  rule).
- **Text layout:** for each excerpt, `label + "\n"` (the header line),
  then the source text, then the synthetic `\n` if any. Positions per
  excerpt: `hs` (header start), `ms` (content start), `me` (content
  end), `end` (`me` plus the synthetic newline; the next `hs`).
- **Creation:** locations (file or buffer, optional row range) are
  grouped by file in order of first appearance; each row range grows
  by `context` lines (default 2) on both sides, clamped; ranges of one
  file are sorted and merged when they overlap or touch. A location with
  no position is the whole file. Only file buffers (with a path, not an
  explorer, item or multi buffer) can be sources. Loading a source
  clears `transient` and adds it to the window's space.

### Edits in the multibuffer → sources (`Multi::translate`)

`ChangeSet::changes()` lists the changes in old coordinates as
`(from, to, text)`. Each must fall inside one excerpt:

- A change touching a header line is refused whole (`can't edit an
  excerpt header`); nothing is applied.
- A deletion inside `[ms, end)` maps to the source; the synthetic
  newline can't be deleted (clipped).
- A pure insertion at `ms ≤ p < me` (or `p == me` with a synthetic
  newline) maps to the source.
- A pure insertion at `end` (the start of the next header line, or the
  end of the text) appends lines to the excerpt: allowed only when the
  text ends with a line break (a linewise paste, `p` on the last line).
  With a synthetic newline the inserted lines go after a new line break
  instead of before the missing one, so the file keeps its shape.
- Into a CRLF source, a lone `\n` becomes `\r\n`.
- Per source, changes are sorted; overlapping ones (two excerpts that
  grew into each other) refuse the edit.

`Session::edit` on a multibuffer becomes `multi_edit`: translate, refuse
read-only sources, then `edit_buffer(src, cs, group)` for each (same
insert-session grouping as a direct edit), then the focused pane takes
`after`.

### Sources → the multibuffer (`follow`)

`sync_panes(buf, changes)` runs after every text change of every buffer
(`edit`, `edit_buffer`, undo/redo). When `buf` is a source, each of its
excerpts maps `start` with `Before` and `end` with `After` (insertions
at either edge join the excerpt, so pasting a line after an excerpt's
last line stays visible), snaps both to whole lines, and re-renders its
content. Changed excerpts become one multibuffer change, each replaced
span trimmed to the differing middle (common prefix and suffix), applied
untracked (`Buffer::apply_untracked`: no history, version bumped), then
`sync_panes` on the multibuffer maps its panes and jumplists. An
excerpt can become empty (all its lines deleted): its header stays.

Removing a source buffer, or `neo.buf.set_lines` on one, rebuilds the
multibuffer (excerpts of a removed source go).

### Undo

Sources keep their own histories; the multibuffer keeps a stack of
steps. A `Step` lists, per source it edited, how many source revisions
it made and the source's `version` afterwards, plus `open:
Option<WindowId>` while an insert session goes on (edits with
`group == Some(w)` merge into the open step; `ExitInsert` closes it and
commits the sources' pending groups). `u` in the multibuffer pops a step
and undoes each source that many times, **only if** no source changed
since (version check); otherwise it reports `<file> changed since; undo
it there` and drops the step. `U` redoes likewise. A new edit clears
the redo stack. `alt-u`/`alt-U` (time travel) are refused there.

### Lifetime

A multibuffer is pathless, not kept: dropped once no pane shows it
**and** no pane's jumplist holds it, so `ctrl-o` after opening an
excerpt comes back to it. Its text is never "modified"; its sources are
ordinary file buffers in the space, so closing it loses nothing.

### Keys and commands

- `alt-enter` (Normal, new action `open_excerpt`): opens the file of the
  excerpt under the primary cursor at the same place (a header opens the
  excerpt's first line), keeping the selections that fall in that file,
  as a jump. Elsewhere it reports `not a multibuffer`.
- `:w` in a multibuffer writes every modified source (`:w <path>` is
  refused). `:wq` then closes the pane.
- Picker `alt-enter` (action `multibuffer`): the picker's selected items
  (when several), else every shown item, with a file or buffer, open in
  a multibuffer titled after the picker.

### Drawing

- Content chars take the **source's** syntax styles and diagnostics
  (mapped into the multibuffer), so highlighting and squiggles look as
  in the file.
- A gutter left of the text (`pane_chrome`) shows each content line's
  line number in its file (`LineNr`); header rows leave it blank.
- File headers draw in `MultiHeader` across the row; separators (empty
  labels) draw a `╌` rule in `MultiSeparator`.

### Lua

- `neo.multibuffer.open{ title?, context?, locations = { { file? | buf?,
  pos?, end_pos? }, … } }`: makes one and shows it in the current pane
  (a jump); returns its buffer id. `pos`/`end_pos` are `{row, col}` as
  items use them (rows are what matter).
- `neo.items.shown(buf)`: the shown items of an item buffer, in order
  (what `alt-enter` sends when nothing is multi-selected).
- `neo.buf.set_lines` refuses a multibuffer.

### Highlight groups (`default.toml`)

`MultiHeader` (blue, bold), `MultiSeparator` (bright black), `LineNr`
(bright black).

## Global Constraints

- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check`
  pass at every commit; `cargo test` never touches the network.
- No wire-type change (no protocol bump).
- Rendering takes `&Session` and stays read-only.

## File Structure

- `src/core/changeset.rs`: `ChangeSet::changes()`.
- `src/core/multi.rs` (new): `Multi`, `Excerpt`, `Step`, layout,
  `render`, `translate`, `follow_excerpt`, `locate`; unit tests.
- `src/core/multi_buffers.rs` (new): the session side (`open_multi`,
  `multi_edit`, `multi_follow`, `multi_rebuild`, `multi_history`,
  `multi_exit_insert`, `multi_write`, `open_excerpt`,
  `multi_gutter`).
- `src/core/buffer.rs`: `Buffer.multi`, `apply_untracked`, droppable.
- `src/core/session.rs`: `edit` dispatch, `edit_buffer` group,
  `sync_panes` hook, `remove_buffer`, `drop_if_orphan`.
- `src/core/action.rs`, `bindings.rs`: `OpenExcerpt`, history, exit
  insert, `:w`.
- `src/core/explorer_buffers.rs`: `pane_chrome` gutter for multis.
- `src/render/mod.rs`: source styles, diagnostics, gutter, headers.
- `src/lua/ui.rs`: `neo.multibuffer`, `neo.items.shown`, `set_lines`.
- `runtime/lua/neo/picker/init.lua`: `multibuffer` action, `alt-enter`.
- `src/multi_tests.rs` (new): session-level tests through keys and Lua.
- `README.md`, `CLAUDE.md`, this plan.

## Tasks

### Task 1: The pure model

- [x] `ChangeSet::changes()` with a test.
- [x] `core/multi.rs`: excerpt layout, `render` (text from sources),
  `translate` (every rule above), `follow_excerpt` (new range and the
  trimmed replacement), `locate` (multibuffer char → source); unit
  tests for each rule, CRLF and the no-final-newline file.

### Task 2: Multibuffers in the session

- [x] `Buffer.multi`, `apply_untracked`; `open_multi` (grouping,
  context, merging, labels, loading); `multi_edit` from `Session::edit`;
  `edit_buffer` takes a group; the `sync_panes` follow hook; rebuild on
  source removal; jumplist-aware dropping.
- [x] Tests: open from two files, edit in the multibuffer reaches the
  file buffers, edit in a file pane reaches the multibuffer, header
  edits refused, multi-cursor edits across files, insert session.

### Task 3: Undo, redo, leaving Insert

- [x] `multi_history`, `ExitInsert` on a multibuffer, the version check,
  refusing earlier/later. Tests.

### Task 4: Write and open

- [x] `:w`/`:wq` write the modified sources; `open_excerpt` on `alt-enter`;
  `ctrl-o` comes back. Tests.

### Task 5: Drawing

- [x] Source syntax and diagnostics, the line-number gutter, headers
  and separators, highlight groups. Render tests.

### Task 6: Lua and the picker

- [x] `neo.multibuffer.open`, `neo.items.shown`, `set_lines` refusal,
  the picker's `multibuffer` action on `alt-enter`. Tests (grep picker →
  `alt-enter` → edit → `:w`).

### Task 7: Docs and acceptance

- [x] README (Multibuffers section, keys, Lua API, limitations),
  CLAUDE.md architecture entry, Known omissions; full test, clippy, fmt.

## Changes made while building

- `open_multi` skips locations that aren't file buffers (a buffers
  picker's scratch entries) instead of refusing them; it fails only when
  nothing is left (`nothing to show`).
- Jumplists forget entries silently, so `drop_stale_multis` runs in the
  server's `reconcile` (before every render) to drop multibuffers no pane
  shows and no jumplist holds.
- `:w` from a multibuffer and `:wa` share `write_modified`.
- `diagnostic_marks` takes text and a diagnostic list, so a multibuffer
  passes its sources' diagnostics mapped into its positions
  (`multi_diagnostics`).
- Keys moved after review: `open_excerpt` is `alt-enter` (plain `enter`
  stays free in ordinary buffers) and the picker's `multibuffer` action
  is `alt-enter` instead of `ctrl-q`.
- The explorer's `alt-enter` (`explorer_multibuffer`) opens the selected
  files, whole, in a multibuffer.

## Known omissions

- Language-server features (hover, goto, completion, rename, code
  actions, signature help) don't run inside a multibuffer: `alt-enter` opens
  the excerpt in its file first. Diagnostics do show.
- Tree-sitter textobjects (`m i f`, …) don't see the sources' trees in a
  multibuffer.
- Excerpts can't be expanded or collapsed in place (Zed's arrows); make
  a new multibuffer with more `context`.
- Undo in a multibuffer only undoes its own edits, and only while the
  files haven't changed since; time travel (`alt-u`/`alt-U`) is refused
  there.
- Header labels are fixed at creation: a source renamed by `:w <path>`
  keeps its old label.
- `:w` from a multibuffer doesn't run format-on-save (like `:wa`).
- A multibuffer isn't saved across server restarts.
- A source replaced outside history (`neo.buf.set_lines`) keeps each
  excerpt's old span (in whole lines): a whole-file excerpt doesn't grow
  with it.
