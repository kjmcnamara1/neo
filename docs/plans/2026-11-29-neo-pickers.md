# neo Plan 7a: Pickers Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans (or subagent-driven-development) to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** snacks.picker-style pickers (files, grep, buffers, diagnostics,
LSP lists) over real item buffers in floating or docked panels, a
snacks.win-style Lua window API, and incremental `/` with every match
highlighted.

**Architecture:** Rust bones, behaviour in Lua (as in 5b). Rust adds
panels to `Layout` (docked or floating pane trees), `ItemLayer` on
`Buffer` (items, fuzzy filter, shown subset as the buffer's text),
background finders (walk, grep) streamed in over the server's event
channel, LSP lists as items, and preview following. Lua gets `neo.buf`,
`neo.win`, `neo.items` and `neo.open`. `runtime/lua/neo/picker/` builds
pickers from those: sources, layouts, actions and keys.

**Tech Stack:** Rust. New dependencies: `nucleo-matcher` (fuzzy
scoring, fzf syntax), `ignore` (walker honouring `.gitignore`, as fd
does), `grep-searcher` + `grep-regex` + `grep-matcher` (ripgrep's search).

**Spec:** `docs/superpowers/specs/2026-11-27-neo-item-buffers-design.md`
(the "Decisions" section).

## Context & Decisions

The user answered the spec's questions on 2026-11-29 (see the spec).
Everything below follows from those answers and snacks.nvim.

- **Incsearch:**
  - While a `/` or `?` prompt is open, each edit re-searches from where
    the prompt opened and moves the selection there (scrolling it into
    view). No match or an invalid regex restores the starting selection
    and shows nothing. Esc restores the starting selection and scroll.
    Submit behaves as today (register `/`, wrap message).
  - **Highlights:** every match of the active pattern in the visible
    lines of every pane of the window draws with the `Search` group
    (under `Selection`). The active pattern is the open search prompt's
    line, else register `/` while `Window.hlsearch` is set.
    `Search`/`SearchNext`/`SearchPrev`/`SearchSelection` set it;
    `Action::ClearSearchHighlight` clears it (`:nohlsearch`/`:noh`,
    action `clear_search_highlight`, bound to Normal `esc`).
  - Always on: no `incsearch`/`hlsearch` options (options are numeric
    only and nobody asked for a switch).
- **Panels** (`core/layout.rs`):
  - `Layout { root, panels: Vec<Panel> }`. A panel has its own pane
    tree, a `Place`, an optional border and title, an optional input
    pane, a set of hidden panes and the pane to refocus on close.
  - `Place::Dock { edge, size }` carves the window area before the
    tiled tree, in panel order, with a one-cell separator toward the
    rest. `Place::Float { width, height, row, col }` is drawn on top;
    `row`/`col` `None` centre it. Sizes are `Dim::Cells(n)` or
    `Dim::Frac(f)` (`0 < f <= 1`, of the window area), as snacks.
    Floats are clamped inside the area.
  - **Float geometry:** the outer rect includes the border. With an
    input pane, the first inner row is the input row and the second a
    `─` separator; panes fill the rest.
  - `rects()` lists tiled panes, then docks, then floats, so the list
    is the draw order. Hidden panes and zero-size rects are left out. A
    split whose children are all hidden takes no space.
  - **Focus:** `neighbor()` only moves among panes of the same layer
    (the tiled tree plus docks, or one float).
  - **Closing:** `remove(pane)` works inside panels; a panel losing its
    last pane is removed. The "last pane closes the window" rule counts
    tiled panes only. Closing a panel refocuses its `return_focus` if it
    still exists, else the first tiled pane.
- **Panel rendering:**
  - A float clears its outer rect to `NormalFloat` and draws a rounded
    `FloatBorder` box. The panel title is centred on the top border
    (`FloatTitle`). Each pane whose top edge touches the border's inner
    top gets its `Pane.title`, centred over its columns.
  - Panes inside floats draw `Normal` as `Normal` overlaid with
    `NormalFloat`.
  - The input row shows `> ` and the input pane's item query, and
    `shown/total` right-aligned (`…` appended while a finder runs).
    While a filter prompt for that pane is open, the cursor sits in it
    and the bottom row doesn't show the prompt.
- **Scratch buffers and buffer-local keys** (`core/buffer.rs`):
  - `Buffer.name: Option<String>` (display name for pathless buffers),
    `Buffer.nofile: bool` (never `modified()`), `Buffer.readonly: bool`,
    `Buffer.transient: bool` (loaded only to preview), `Buffer.keymaps:
    Keymaps` (empty by default), `Buffer.items: Option<ItemLayer>`.
  - `Session::edit` and `edit_buffer` refuse a read-only buffer:
    nothing changes and the message is `buffer is read-only` (error).
  - Key lookup in Normal, Extend and Insert tries the focused buffer's
    keymap first, then the session's: a buffer `Action`/`Char` binding
    wins; a buffer prefix waits for more keys, and if the buffer map
    then has nothing, the session map is asked for the same keys.
  - When the Lua state is replaced (`init.lua` reload), every panel
    is closed and every buffer's keymap cleared: their Lua functions
    belonged to the old state.
- **Item buffers** (`core/items.rs`):
  - `Item { text, spans: Vec<Span { start, end, group }>, target:
    Option<Target>, pos: Option<ItemPos>, end: Option<ItemPos>, lua:
    Option<u32> }`. `Span` offsets are bytes in `text`. `ItemPos { row,
    col }` is 0-based with a byte column, as the rest of the Lua API.
    `Target::Path(PathBuf)` (absolute) or `Target::Buffer(BufferId)`.
  - **Filtering:** `nucleo-matcher` with `Pattern::parse(query,
    CaseMatching::Smart, Normalization::Smart)` and
    `Config::DEFAULT.match_paths()`, so fzf syntax (`'exact`, `^pre`,
    `suf$`, `!not`) works. An empty query shows every item in source
    order. Otherwise items are ordered by score descending, then source
    index. Matched char indices are kept for `PickerMatch`.
    Items arriving later are matched alone and merged in.
  - The buffer's text is the shown items joined by `\n`, replaced
    without history (`Buffer::set_text_untracked`). A query change puts
    every pane on the buffer at row 0; appended items keep the cursor
    row (clamped). Item text is sanitized to one line (`\n`/`\r` become
    spaces) when the item is made.
  - **Rendering:** an item buffer draws its rows from item spans
    (resolved through the pane's namespace) instead of tree-sitter, with
    `PickerMatch` over matched chars.
- **Filter prompt:**
  - `PromptKind::Filter` targets the focused pane's buffer, opens with
    the current query, and is opened by `Action::FilterItems`
    (`filter_items`). Not bound globally: item buffers bind `f`
    themselves (the picker does). In a buffer without items it fails
    with `not an item buffer`.
  - Each edit sets the query live. `down`/`ctrl-n`/`ctrl-j` and
    `up`/`ctrl-p`/`ctrl-k` move the focused pane's cursor a row. Esc
    closes the prompt and keeps the query. Enter closes it and then
    feeds `enter` through Normal key handling, so the buffer's own
    `enter` binding (picker confirm) runs.
  - Outside an input pane, it draws on the bottom row as `filter: `.
- **Live sources:** `ItemLayer.live: Option<Live>`; with one, a query
  change re-runs the source with the query instead of filtering.
  `Live::Grep(WalkOpts)` restarts the grep finder (an empty query clears
  the items), `Live::WorkspaceSymbols(ClientId)` re-requests
  `workspace/symbol`.
- **Finders** (`src/finder/`):
  - `WalkOpts { cwd, hidden, ignored }`: `hidden` lists dotfiles,
    `ignored` lists files `.gitignore`/`.ignore`/global excludes would
    hide (both `false` by default, the picker's toggles). `.git/` is
    never listed.
  - `FinderSpec::Files(WalkOpts)` gives one item per file: text the
    path relative to `cwd`, dir part spanned `PickerDir`, target the
    absolute path.
  - `FinderSpec::Grep { walk, pattern }` searches with smart case
    (`grep-regex`, case-insensitive unless the pattern has an uppercase
    letter), skips binary files and gives one item per matching line:
    `path:row:col: line` (1-based on screen), path `PickerDir`,
    `row:col` `PickerPos`, target and pos set (byte column of the
    match). An invalid pattern ends the finder with `grep: <error>`.
  - `finder::run(spec, cancel: &AtomicBool, sink: &mut dyn
    FnMut(Vec<Item>)) -> Result<(), String>` batches: a batch goes out
    at 256 items or 50 ms. It stops soon after `cancel` is set.
  - **Session model,** like the install queue: `start_finder(buf,
    spec)` cancels the buffer's previous finder and queues a
    `FinderJob { id, spec, cancel: Arc<AtomicBool> }`;
    `take_finder_spawns()` hands jobs to the server, which runs each on
    a thread and posts `Event::Finder(id, FinderMsg)`;
    `finder_input(id, FinderMsg::Items(..) | FinderMsg::Done(Result))`
    appends or finishes (an error becomes a message on the windows
    showing the buffer). Messages for a cancelled or unknown id are
    dropped. Removing a buffer cancels its finder.
- **Preview** (`Session::update_items`, run by `reconcile` before
  `update_syntax`):
  - `ItemLayer.preview: Option<PaneId>`. For each such layer whose list
    is shown in a window holding that pane, the item under the list
    pane's cursor decides the preview: a `Target::Buffer` shows that
    buffer, a `Target::Path` its buffer (loaded `transient` if not
    loaded), with the cursor at `pos` (a range to `end` when given) and
    the line centred. The pane title becomes the buffer's display name.
    It only acts when the (target, pos) changes.
  - An open error or no item shows a scratch buffer with the error text
    or nothing.
  - A transient buffer stops being transient when `show_buffer` shows
    it. A transient buffer no pane shows is dropped (like an orphan
    scratch). `update_lsp` skips transient buffers; syntax still
    highlights them.
- **LSP lists** (`src/lsp/pick.rs`):
  - `Session::lsp_items(w, buf, kind: ItemsKind)` with `ItemsKind::
    {References, DocumentSymbols, WorkspaceSymbols, Goto(GotoKind)}`
    asks the focused buffer's client, from the focused pane's cursor,
    and fills `buf` on reply via `Pending::Items { buf, kind }`.
    References include the declaration.
  - **Item formats:** a location is `path:row:col: line` (relative to
    the space root when inside it; `PickerDir`, `PickerPos`); a symbol is
    `name  Kind  container` (`PickerKind` on the kind; document symbols
    indented two spaces per nesting level, in document order).
  - Columns from the server convert through the client's position
    encoding using the loaded buffer's text, else the file read from
    disk.
  - **Multi-result goto:** `goto_reply` with more than one location
    creates a read-only item buffer with them and runs
    `require("neo.picker").pick({ source = "locations", buf = <id>,
    title = "<label>s" })`. If that fails (no runtime), it falls back to
    today's jump to the first plus the error message.
- **Lua API** (`src/lua/ui.rs`; `src/lua.rs` becomes `src/lua/mod.rs`):
  - `neo.buf.create{ name?, lines?, readonly? }` → id (`nofile`);
    `neo.buf.set_lines(buf, lines)`; `neo.buf.lines(buf)`;
    `neo.buf.keys(buf, mode, keys, fn | action_name | false)` with mode
    `"normal"|"insert"|"extend"` (`"normal"` also binds Extend);
    `neo.buf.valid(buf)`.
  - `neo.win.open(spec)` → `{ id = panel, panes = { [name] = pane } }`.
    The spec has `float = { width, height, row?, col? }` or `dock =
    "left"|"right"|"top"|"bottom"` with `size`; `border` (default true
    for floats), `title`, `box = "row"|"column"` (default `"row"`),
    children in the array part (each `{ buf, name?, title?, input?,
    hidden? }` or a nested `{ box = …, … }`), and `enter = name` (else
    the first pane). Sizes below 1 are fractions, else cells.
  - `neo.win.close(id)`, `neo.win.valid(id)`, `neo.win.focus(pane)`,
    `neo.win.current()` → pane, `neo.win.buf(pane)`,
    `neo.win.hide(pane, bool)`, `neo.win.set_title(pane, title)`.
  - `neo.items.set(buf, items)`: each item is `{ text = … }` or `{
    segments = { { text, group? }, … } }`, plus optional `file` (relative
    to the space root), `buf`, `pos = { row, col }`, `end_pos`, and any
    other fields. The tables are kept in registry table `neo.items`
    under the buffer id (dropped with the buffer) so `current` returns
    them.
  - `neo.items.files(buf, { cwd?, hidden?, ignored? })`,
    `neo.items.grep(buf, { cwd?, hidden?, ignored?, pattern?, live? })`,
    `neo.items.lsp(buf, kind)` with kind `"references"`,
    `"document_symbols"`, `"workspace_symbols"` (live),
    `"definition"`, `"declaration"`, `"type_definition"`,
    `"implementation"`. `cwd` defaults to the space root.
  - `neo.items.query(buf[, q])` (get, or set and refilter),
    `neo.items.count(buf)` → shown, total, running;
    `neo.items.current(pane?)` → the item table under the cursor (Lua
    fields plus `text`, `file` (absolute), `buf`, `pos`, `end_pos`) or
    nil; `neo.items.selected(pane?)` → one per row touched by any
    selection; `neo.items.preview(buf, pane | nil)`.
  - `neo.open(target, pos?)`: target is a path or a buffer id. Pushes a
    jump, shows it in the focused pane, puts the cursor at `pos`.
  - `neo.buffers()` → `{ id, name, path?, modified, current }` for the
    space's buffers; `neo.diagnostics_all()` → `{ file, range, severity,
    message, source }` for every loaded buffer with a path.
- **Picker** (`runtime/lua/neo/picker/`):
  - `picker.setup{ layout?, layouts?, sources?, keys? }` merges into
    the defaults. `picker.pick(source_or_opts, opts?)` opens one.
    Opts: `source`, `title`, `layout`, `preview` (bool), `items`
    (table or `function(picker)`), `finder` (`function(picker)`, which
    calls `neo.items.*` on `picker.buf`), `confirm(picker, item)`, plus
    source options (`hidden`, `ignored`, `live`, …).
  - **Layouts** are `neo.win.open` specs with role placeholders
    `"list"` and `"preview"`. Presets: `default` (float 0.8×0.8, row:
    list | preview), `vertical` (float 0.6×0.8, column), `ivy` (dock
    bottom 0.4, row), `sidebar` (dock left 40, list only), `select`
    (float 0.5×0.4, list only). The list is the input pane.
  - **Sources:** `files`, `grep` (live), `buffers`, `diagnostics`
    (current buffer), `diagnostics_workspace`, `lsp_references`,
    `lsp_symbols`, `lsp_workspace_symbols` (live), `locations` (takes
    `opts.buf`), `pickers` (the source list itself).
  - **Picker object:** `picker.buf`, `picker.panel`, `picker.panes`,
    `picker.origin`, `:close()`, `:current()`, `:selected()`,
    `:toggle_preview()`, `:refresh()`.
  - **Actions and list keys** (Normal): `enter` confirm, `esc`/`q`
    close, `f`/`i` filter (focus input), `alt-p` toggle preview, `alt-h`
    toggle hidden, `alt-i` toggle ignored (files and grep re-run),
    `ctrl-v`/`ctrl-s` confirm in a vertical/horizontal split. The
    default confirm closes the picker and calls `neo.open` with the
    item's buf or file and pos.
  - A picker opens with the filter prompt active, as snacks focuses the
    input.
  - **Plugin keys** (`runtime/plugin/picker.lua`): `space f` files,
    `space /` grep, `space b` buffers, `space d` diagnostics, `space D`
    workspace diagnostics, `space s` symbols, `space S` workspace
    symbols, `g r` references, `space p` pickers.
- **Highlight groups** added to the default theme: `Search`,
  `FloatBorder`, `FloatTitle`, `PickerMatch`, `PickerDir`, `PickerPos`,
  `PickerKind`.

## Global Constraints

- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --check`
  pass at every commit.
- `Session` does no I/O apart from buffer files: finders run in the
  server, tests drive `take_finder_spawns`/`finder_input` by hand.
- `cargo test` never touches the network.
- Positions in the Lua API are a 0-based row and a 0-based byte column;
  internal positions are char indices.
- No wire-type change is expected; if one happens, bump
  `PROTOCOL_VERSION`.
- Rendering takes `&Session` and never compiles queries or loads files.

## Review Focus

- **Very long lists** (100k files): typing in the filter must stay
  responsive; batches merge without refiltering everything. Test: 20k
  items, appending a batch keeps the earlier order and the cursor row.
- **Closing a picker in every way** (`esc`, `:q`, `ctrl-w q`,
  confirm): panes, panel and scratch/transient buffers go, focus returns
  to the origin pane, and the finder is cancelled. Test in Task 3 and
  Task 7.
- **Terminal resize with a float open:** fractions recompute, a float
  larger than the window is clamped, a window too small to hold the
  border gets no panes (no panic). Test in Task 2.
- **Previewing a file that is a directory, binary or unreadable:** the
  preview shows the error text and nothing else changes. Test in
  Task 6.
- **Editing in a picker list** (`d`, `i`, paste): refused with `buffer
  is read-only`, the items intact. Test in Task 4.

## File Structure

```
src/core/layout.rs        panels: Place, Dim, Edge, Panel, PanelSpec, Tree; rects/neighbor/remove
src/core/session.rs       panel open/close, buffer removal hook, update_items, finder queue
src/core/buffer.rs        name, nofile, readonly, transient, keymaps, items, set_text_untracked
src/core/items.rs         Item, Span, Target, ItemPos, ItemLayer, Live, nucleo filtering
src/core/search.rs        matches_in
src/core/input.rs         buffer keymaps first, filter prompt keys, incsearch
src/finder/mod.rs         WalkOpts, FinderSpec, FinderMsg, run, batching
src/finder/{files,grep}.rs
src/lsp/pick.rs           lsp_items, replies → items, multi-result goto
src/render/mod.rs         search matches, panels, borders, input row, item styles
src/server/mod.rs         finder threads, Event::Finder
src/lua/mod.rs            (moved from src/lua.rs)
src/lua/ui.rs             neo.buf, neo.win, neo.items, neo.open, neo.buffers, neo.diagnostics_all
runtime/lua/neo/win.lua   snacks.win-like wrapper
runtime/lua/neo/picker/{init,layouts,sources}.lua
runtime/plugin/picker.lua
```

---

### Task 1: Incsearch and search highlights

**Interfaces:**
- Produces: `search::matches_in(text: &Rope, re: &Regex, chars:
  Range<usize>) -> Vec<Range>` (non-empty matches overlapping `chars`);
  `Window.hlsearch: bool`; `Window.search_origin: Option<(PaneId,
  Selection, usize /*scroll*/)>`; `Action::ClearSearchHighlight`.

- [ ] Tests (`core/search.rs`, `core/input.rs`, `render/mod.rs`):
  - `matches_in` returns only matches overlapping the range, in char
    indices, skipping empty ones
  - typing `/b` then `c` in `"abc abd abc"` moves the selection to the
    first `bc` after the cursor after each key; `/zz` restores the
    start; esc restores selection and scroll
  - an invalid partial regex (`/(`) shows no error and keeps the start
  - after `/ab` enter, both visible `ab` matches render with the
    `Search` background; after `esc` in Normal they don't; `n` turns
    them back on
- [ ] Implement as decided; `:noh`/`:nohlsearch` in `typed.rs`;
      `clear_search_highlight` in `bindings.rs` and Normal `esc` in
      `DEFAULT_KEYS`; `Search` in `default.toml`.
- [ ] Commit `feat: incremental search and match highlighting`.

### Task 2: Panels in the layout

**Interfaces:**
- Produces (`core/layout.rs`): `Dim::{Cells(u16), Frac(f32)}`,
  `Edge::{Left, Right, Top, Bottom}`, `Place::{Dock { edge, size: Dim },
  Float { width: Dim, height: Dim, row: Option<Dim>, col: Option<Dim> }}`,
  `Tree::{Pane(PaneId), Split(Axis, Vec<Tree>)}`, `PanelSpec { place,
  border: bool, title: Option<String>, input: Option<PaneId>, tree: Tree
  }`, `PanelId(u64)` (in `ids.rs`), `Panel { id, place, border, title,
  input, hidden: BTreeSet<PaneId>, return_focus: Option<PaneId>, .. }`,
  `PanelFrame { panel: PanelId, outer: Rect, inner: Rect, input:
  Option<Rect> }`.
  `Layout::{add_panel(id, spec, return_focus), remove_panel(id) ->
  Option<Panel>, panel(id), panel_mut(id), panel_of(pane) ->
  Option<PanelId>, tiled_panes(), frames(area) -> Vec<PanelFrame>}`;
  `panes()`, `rects()`, `separators()`, `remove()`, `neighbor()` extended
  as decided.

- [ ] Tests (`core/layout.rs`):
  - a left dock of 20 cells: dock rect `x 0 w 20`, separator at x 20,
    tiled tree from x 21
  - two docks (left, bottom) carve in order
  - a centred float 0.5×0.5 in 80×24 is `x 20 y 6 w 40 h 12`; its
    inner rect is inset by the border; with an input pane the panes
    start two rows lower and `input` is the first inner row
  - a float larger than the area is clamped to it; an area of 2×2 gives
    the float's panes no rects and doesn't panic
  - `rects()` order: tiled, docks, floats; a hidden pane is absent and
    its sibling takes the whole span
  - `neighbor` from a float pane never reaches a tiled pane, and from a
    tiled pane never a float pane
  - removing a panel's last pane removes the panel; `tiled_panes()`
    excludes panel panes
- [ ] Implement in `layout.rs`, reusing `Node` for panel trees.
- [ ] Commit `feat: docked and floating panels in the layout`.

### Task 3: Panels in the session and on screen

**Interfaces:**
- Consumes: Task 2.
- Produces: `Session::open_panel(w, spec: PanelSpec, focus: PaneId) ->
  PanelId` (records the current focus as `return_focus`, focuses
  `focus`); `Session::close_panel(w, id)`; `Pane.title: Option<String>`.

- [ ] Tests (`core/action.rs` Fx, `render/mod.rs`):
  - `close_pane` on the only pane of a float closes the panel and
    refocuses the pane focused before it opened; the window stays
  - `close_pane` on the last tiled pane while a dock exists still closes
    the window (after the unsaved check)
  - `ctrl-w l` from a float pane moves to its neighbour in the float
  - closing a panel drops a scratch buffer only it showed
  - render: a float's border corners are `╭╮╰╯` in `FloatBorder`, the
    title text sits centred on the top border, the cells under the float
    don't show the tiled text, and a pane title appears over its column
  - `focused_height` and `ensure_cursor_visible` use the float pane's
    rect
- [ ] Implement; `ClosePane` and `drop_pane` paths as decided; render
      panels after the tiled panes; `FloatBorder`/`FloatTitle` in
      `default.toml`.
- [ ] Commit `feat: open, close and draw panels`.

### Task 4: Scratch buffers and buffer-local keys

**Interfaces:**
- Produces: `Buffer.{name, nofile, readonly, transient, keymaps,
  items}` as decided; `Buffer::set_text_untracked(&mut self, text:
  &str)` (replaces text, bumps `version`, clears history and pending,
  keeps `modified()` false for `nofile`); `Session::create_scratch(name:
  Option<String>, readonly: bool) -> BufferId`;
  `Session::remove_buffer(id)` (the one place buffers leave the session:
  drops it from spaces, cancels its finder, drops its Lua items);
  `Session::lua_state_replaced()`.

- [ ] Tests:
  - a buffer-local Normal `q` binding wins over the global `q` in that
    buffer only
  - a buffer-local `g x` binding: `g x` runs it and `g g` still reaches
    the global map (lookup falls back to the session map whenever the
    buffer map has no binding for the pending keys)
  - an Insert-mode buffer binding runs in Insert mode
  - `d`, `i` + typing, and `p` in a read-only buffer change nothing and
    show `buffer is read-only`
  - a modified `nofile` buffer doesn't block `:q`
  - `display_name()` uses `name` for a pathless buffer
  - `lua_state_replaced` closes panels and empties buffer keymaps
- [ ] Implement; route existing `buffers.remove` calls through
      `remove_buffer`; orphan dropping also covers transient buffers.
- [ ] Commit `feat: scratch buffers and buffer-local keymaps`.

### Task 5: Item layer and the filter prompt

**Interfaces:**
- Consumes: Task 4.
- Produces (`core/items.rs`): `Item`, `Span`, `Target`, `ItemPos`,
  `Live::{Grep(WalkOpts), WorkspaceSymbols(ClientId)}`, `ItemLayer`
  with `new()`, `set_items(Vec<Item>)`, `push_items(Vec<Item>)`,
  `set_query(&str)`, `query()`, `shown_len()`, `total()`,
  `item_at_row(usize) -> Option<&Item>`, `row(usize) -> Option<(&Item,
  &[u32] /*matched char indices*/)>`, `text() -> String`, pub fields
  `live`, `preview`, `running`.
  Session: `set_items(buf, Vec<Item>)`, `push_items(buf, Vec<Item>)`,
  `set_item_query(w, buf, &str) -> Result<(), String>` (live re-run),
  `item_rows(pane) -> Vec<usize>` (rows touched by selections),
  `Action::FilterItems`, `PromptKind::Filter`.
  `Item::plain(text: &str) -> Item` (sanitized, no spans or target).

- [ ] Tests (`core/items.rs` unit, `core/input.rs`):
  - query `fb` over `foo/bar.rs`, `fab`, `zzz` shows the two matches
    best first, with matched char indices; `!foo` excludes; empty query
    restores source order
  - `push_items` with an active query merges by score; 20k items then
    a batch of 1k keep earlier relative order
  - `text()` is the shown items joined by `\n`; a `\n` in an item's
    text became a space
  - `f`-bound `filter_items`, typing `ba` filters live, `ctrl-n` moves
    the cursor to row 1, esc keeps the query, `enter` runs the buffer's
    `enter` binding
  - `filter_items` in a plain buffer fails `not an item buffer`
  - render: matched chars draw `PickerMatch`, spans their group
- [ ] Implement; `nucleo-matcher` dependency; render item rows in
      `render_pane`; input row text in panel frames; `PickerMatch`,
      `PickerDir`, `PickerPos`, `PickerKind` in `default.toml`.
- [ ] Commit `feat: item buffers with a fuzzy filter prompt`.

### Task 6: Preview following

**Interfaces:**
- Consumes: Tasks 3–5.
- Produces: `Session::update_items()`; `ItemLayer.preview`.

- [ ] Tests:
  - moving the list cursor to an item with a file target shows that
    file in the preview pane, transient, cursor on `pos`, line centred,
    pane title the file name
  - an item targeting an open buffer shows it without loading anything
  - a directory target shows `is a directory` in a scratch buffer
  - leaving a transient file's item drops its buffer; opening it with
    confirm (`neo.open`, Task 8, or `show_buffer`) clears `transient`
  - `update_lsp` doesn't open a transient buffer with a server (an
    `lfx` test: no `didOpen` for it)
- [ ] Implement; call `update_items` in `server::reconcile` before
      `update_syntax`.
- [ ] Commit `feat: preview the item under the cursor`.

### Task 7: Finders

**Interfaces:**
- Produces (`src/finder/`): `WalkOpts`, `FinderSpec`, `FinderMsg`,
  `FinderId(u64)`, `FinderJob { id, spec, cancel: Arc<AtomicBool> }`,
  `run(..)` as decided; Session `start_finder(buf, spec)`,
  `take_finder_spawns() -> Vec<FinderJob>`, `finder_input(id,
  FinderMsg)`; server `Event::Finder(FinderId, FinderMsg)`.

- [ ] Tests:
  - files in a temp git repo: `.gitignore`d and dotfiles absent by
    default, present with `ignored`/`hidden`; `.git/` never; paths
    relative; dir part spanned
  - grep finds `needle` in two files with correct rows and byte
    columns, smart case, binary file skipped; invalid regex errors
  - a pre-set cancel flag returns without items
  - session: `start_finder` twice cancels the first job's flag;
    `finder_input` for the old id is ignored; items append; `Done(Err)`
    sets the message; removing the buffer cancels
  - live grep: `set_item_query` with `Live::Grep` queues a new job with
    the query as pattern and clears the items; an empty query queues
    nothing
- [ ] Implement; dependencies `ignore`, `grep-searcher`, `grep-regex`,
      `grep-matcher`; server spawns a thread per job.
- [ ] Commit `feat: background file and grep finders`.

### Task 8: Lua UI API

**Interfaces:**
- Consumes: Tasks 3–7.
- Produces: the `neo.buf`, `neo.win`, `neo.items` (minus `lsp`),
  `neo.open`, `neo.buffers`, `neo.diagnostics_all` functions as decided,
  in `src/lua/ui.rs`, installed by `with_host`.

- [ ] Move `src/lua.rs` to `src/lua/mod.rs` (no other change) and
      commit `refactor: move lua.rs into lua/`.
- [ ] Tests (`src/lua/ui.rs`, through `:lua`):
  - `neo.win.open` with a float, two children and `enter = "b"` makes a
    panel with two panes and focuses `b`; `neo.win.close` removes it
    and refocuses
  - a dock spec with `size = 30` gives a 30-cell pane
  - `neo.buf.keys(b, "normal", "q", fn)` runs `fn` on `q` in `b` only
  - `neo.items.set` with segments; `neo.items.current()` returns the
    original table's extra fields plus `pos`; `neo.items.selected()`
    after `x` over two rows returns two
  - `neo.items.query(b, "x")` filters; `neo.items.count(b)`
  - `neo.open(path, { row = 2, col = 3 })` opens it with the cursor
    there and a jump pushed
  - errors: unknown mode, bad spec (no children, `float` and `dock`
    both), closed pane ids → `lua: …` messages
- [ ] Implement; `neo.items` registry table dropped per buffer in
      `remove_buffer`.
- [ ] Commit `feat: neo.buf, neo.win and neo.items Lua API`.

### Task 9: LSP lists

**Interfaces:**
- Consumes: Tasks 5, 8.
- Produces: `ItemsKind`, `Session::lsp_items(w, buf, kind) -> Result<(),
  String>`, `Pending::Items { buf, kind }`, `neo.items.lsp`, the
  multi-result goto picker call.

- [ ] Tests (`src/lsp/tests_editing.rs` style, `lfx`):
  - references reply with two locations (one in an unopened file, UTF-16
    columns past a non-ASCII char) fills the buffer with two
    `path:row:col: text` items with byte-column pos
  - document symbols (nested `DocumentSymbol`) indent children;
    `SymbolInformation[]` also works
  - workspace symbols live: a query change sends a new
    `workspace/symbol` with that query
  - goto with two locations runs the picker chunk (assert via a stub
    `neo.picker` module in a test runtime dir that records the call);
    without a runtime it jumps to the first and shows the error
- [ ] Implement in `src/lsp/pick.rs`.
- [ ] Commit `feat: LSP references, symbols and goto lists as items`.

### Task 10: The picker runtime

**Interfaces:**
- Consumes: Tasks 8, 9.
- Produces: `runtime/lua/neo/win.lua`, `runtime/lua/neo/picker/`,
  `runtime/plugin/picker.lua` as decided.

- [ ] Tests (`src/picker_tests.rs`, like `textobjects_tests.rs`, with
      `set_system_runtime` on the checkout's `runtime/`):
  - `space f` in a temp project opens a float with list and preview,
    filter prompt open; typing filters; enter opens the file in the
    origin pane and the panel is gone
  - `alt-p` hides the preview and the list widens; again shows it
  - `alt-h` re-runs files with hidden files included
  - `space b` lists buffers; confirm switches
  - `space d` lists the buffer's diagnostics (set directly on the
    buffer); confirm jumps to the range
  - `picker.setup{ layout = "ivy" }` makes the next picker a bottom dock
  - a user source via `picker.pick{ items = {…}, confirm = fn }`
  - `require("neo.win").new{ text = {"a"}, position = "float" }` shows
    and `:close()` removes it
- [ ] Implement.
- [ ] Commit `feat: snacks-style pickers in the runtime`.

### Task 11: Docs and acceptance

- [ ] README: keys (`esc` clears search highlights, the picker keys),
      `:noh`, `filter_items`, the Pickers section (layouts, sources,
      `picker.setup`, `neo.win`), the Lua API list, Limitations.
- [ ] CLAUDE.md: architecture notes for panels, item buffers, finders,
      preview, `src/lua/ui.rs`, the picker runtime; roadmap (7a done).
- [ ] Known omissions checked.
- [ ] Manual acceptance in a real terminal over this repo: files,
      live grep, buffers, preview toggle, an ivy layout, resize with a
      float open.
- [ ] `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`.
- [ ] Commit `docs: pickers`.

## Changes made while building

- Panes inside floats draw with `Normal`, not `NormalFloat`: the default
  `NormalFloat` links `Pmenu` (reverse video), which suits a borderless
  hover popup but not a full-screen bordered picker.
- Closing any pane of a panel closes the whole panel (`:q` on a picker
  list must not leave a lone preview float). `Layout::remove` still
  removes single panes.
- Without an input row, the first top pane of a float shows the panel
  title on the border (unless it has its own); with one, the panel title
  sits on the border and pane titles on the line under the input.
- Added for `neo.win`: `neo.buf.create{ keep = true }` (a pathless buffer
  that survives having no pane), `neo.buf.delete(buf)` and `neo.cwd()`.
- The multi-result goto fallback (no runtime) shows the Lua error rather
  than "1 of N locations".

## Known omissions

- Box children share space equally: no per-child `width`/`height`
  inside a panel (the snacks default's 50/50 split is what you get).
- Confirm opens the primary item only; `selected()` is there for custom
  actions.
- No frecency, history or resume; no git status in the files source.
- Preview shows files and buffers only: no images, no custom Lua
  previews.
- Lua sources are synchronous tables or functions; only Rust finders
  stream.
- `:reload-config` closes open pickers and panels.
- No mouse.
- 7b (file tree) and 7c (multi-file buffer) are separate plans.
