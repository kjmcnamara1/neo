# neo Plan 7: Item Buffers — Design Proposal

Status: **decided 2026-11-29.** The user answered the questions below;
the "Decisions" section at the end records the answers and the design
that follows from them. 7a is planned in
`docs/superpowers/plans/2026-11-29-neo-pickers.md`.

## What the roadmap says

From the Plan 1 doc, "Context & Decisions":

- "builtin Lua plugins (statusline, pickers, file tree as item buffers)"
- "7. Item buffers: `/` incsearch and filter (picker, menu, file tree,
  multi-file buffer)"

From Plan 2's known omissions: search highlights for all matches, and
incremental search while typing ("Plan 7's item-buffer incsearch").

## What exists now that bears on it

- **Window UI:**
  - a bottom-row prompt with Tab completion (`core/prompt.rs`)
  - a hover popup
  - the 6b **menu** (`core/menu.rs`): a pick list beside the cursor,
    with a selection and keys routed first to it
- **Buffers** are session-global, one per normalized path. A pane shows
  one buffer. Buffers without a pane (from rename, or replaced in a
  pane) stay loaded, but there is no way to list or reach them.
- **Lua bones:** `neo.lines`, `neo.selections` / `neo.set_selections`,
  `neo.getkey`, `neo.prompt`, `neo.treesitter.matches`,
  `neo.diagnostics`, and the runtime plugin loading
  (`runtime/plugin/*.lua`).
- **Lists waiting for a picker:** references, goto results with several
  locations, workspace and document symbols, diagnostics for the whole
  project, files, buffers.
- **No statusline.**

## My reading, and the alternative

"Item buffer" reads as **one abstraction under every list**: a buffer
whose lines are *items*. Each item carries a payload: a path, a
location, a symbol, a Lua value. On top of it come:

- **filter**: `/` narrows the visible items as you type, and the rest
  are hidden, not deleted
- **incsearch**: matches highlight live while typing, which in ordinary
  text buffers fixes Plan 2's omission
- **an action on accept** (`Enter`) for the item under the cursor

Pickers, the file tree and a multi-file results buffer would then all be
item buffers fed by Lua sources. Because they are real buffers, they
work in panes, splits, the jumplist, every motion and Helix-style
selection. A user could select three items with `x` and `C` and act on
all three.

The alternative is a **dedicated picker widget**: Helix's overlay with a
query line, a list and a preview. It is simpler to make look polished,
but it shares nothing with buffers, and the file tree and multi-file
buffer would need their own designs.

**Recommendation:** item buffers as real buffers with an item layer, and
pickers, the tree and results as Lua plugins over a small Rust core. It
is what the roadmap's wording implies, and it fits how 5b split the work
(Rust bones, behaviour in Lua).

## Open questions (most important first)

1. **Editable or read-only?**
   - oil.nvim and dired let you edit the list (rename a file by editing
     its line, delete a line to delete the file), then apply.
   - Telescope and Helix lists are read-only.
   - Do item buffers allow editing that writes back? If so, is it always
     allowed, or only for some sources (files)?
   - **Why it matters:** read-only items are a view over data. Editable
     items need a diff-and-apply step and confirmation, which is
     roughly twice the work.
2. **Where does a picker open?**
   - (a) in the focused pane, replacing its buffer until accept or
     cancel (oil and dired style)
   - (b) a temporary split
   - (c) a floating overlay over the window (Telescope and Helix style)
   - (d) the bottom rows above the message line (ivy and fzf style)
   - **My pick:** (c) for transient pickers, (a) for the file tree. That
     needs a floating-pane concept in the layout.
3. **What is the "multi-file buffer"?**
   - **Zed-style:** excerpts from many files, editable in place, with
     edits written back to each file.
   - **Quickfix-style:** a read-only list of `file:line: text` results
     where `Enter` jumps.
   - Zed-style is a large feature of its own (it maps edits through to
     several buffers). Quickfix-style comes almost free with item
     buffers.
4. **`/` semantics.**
   - In item buffers `/` would filter (hide) rather than search. Should
     filtering be fuzzy (fzf-like), substring, or regex like today's
     `/`?
   - In ordinary buffers, should `/` gain incsearch (move as you type,
     highlight every match) while staying regex?
5. **Order and scope of the first slice.** I'd propose:
   - **7a:**
     - incsearch and all-match highlighting in text buffers
     - the item buffer core (items, payloads, filter, accept)
     - the Lua picker API
     - built-in pickers for files, open buffers, diagnostics,
       references, symbols, and goto with several results
   - **7b:** the file tree.
   - **7c:** the multi-file buffer, at whatever size question 3 decides.
   - **Later, separately:** the statusline, which depends on a rendering
     hook rather than item buffers.
6. **Preview.** Should pickers show a preview of the item's file
   (Telescope and Helix do)? That interacts with question 2: an overlay
   can split into list + preview, but a pane picker would use the
   neighbouring pane.
7. **Sources and external tools.** Should file listing honour
   `.gitignore` (the `ignore` crate, as Helix does), or shell out to `fd`
   / `rg` when present, or both? Project-wide text search needs `rg`,
   or a built-in grep.

## Sketch of the Rust core, if the recommendation holds

This is not decided; it's here to make the questions concrete.

- **`Buffer.items: Option<ItemLayer>`:**
  - `items: Vec<Item { text, payload: ItemPayload }>`
  - `visible: Vec<usize>`: the filtered indices; the buffer text is the
    visible items' text, read-only unless the source allows editing
  - `ItemPayload` is a Lua registry ref or a built-in variant
    (`Location`, `Path`, `Buffer`)
- **Filter:** `/` in an item buffer opens the prompt in filter mode.
  Each keystroke recomputes `visible` (in Rust, for speed) and rewrites
  the text in place.
- **Lua:**
  - `neo.items.open{ title, items, on_accept, on_filter?, where }`
  - `neo.items.current()` returns the payload under the cursor (or at
    each selection)
  - built-in sources live in `runtime/lua/neo/pickers/`
- **Floating panes** (if question 2 says overlay): a `Layout` gains
  floating panes drawn above the tiled tree, with their own focus.

## Not in Plan 7 unless asked

Fuzzy-scoring parity with fzf, frecency, git status in the file tree,
image previews.

## Decisions (2026-11-29)

The user's answers, by question:

1. **Editable, like oil.nvim / mini.files.** The file tree is an editable
   buffer: rename by editing a line, delete a line to delete the file,
   add a line to create one, then apply with confirmation. Picker lists
   stay read-only.
2. **(c) floating overlay for transient pickers, (b) a split for the file
   tree, and the user decides, as with snacks.nvim layouts.** Layouts are
   Lua tables (presets plus user-defined), chosen per picker or globally.
3. **Zed-style multi-file buffer:** excerpts from many files, editable,
   edits written back to each file.
4. **`f` is the key.** In an item buffer, `f` opens a filter prompt that
   hides non-matching items as you type (fuzzy, fzf syntax). `/` stays
   regex search everywhere, and becomes incremental with every match
   highlighted.
5. **Slice order as proposed.** 7a pickers (with incsearch), 7b the file
   tree, 7c the multi-file buffer; the statusline later.
6. **Toggleable preview.**
7. **An option to honour `.gitignore`;** the walker and grep come from
   ripgrep's library crates (`ignore`, which fd also uses, and
   `grep-searcher`/`grep-regex`). No shelling out.

And generally: **pickers work like snacks.picker, with a Lua window API
like snacks.win.**

### The design that follows

- **Rust bones, behaviour in Lua** (as in 5b). Rust owns everything that
  must be fast or must survive without a Lua call: the layout, item
  filtering, file walking and grep, LSP lists, preview following.
  `runtime/lua/neo/picker/` owns sources, layouts, actions and keys.
- **Panels.** A window's `Layout` gains panels next to its tiled tree. A
  panel holds its own pane tree and is either docked to an edge (carved
  from the window area; a sidebar, an ivy strip) or floating (drawn on top,
  bordered, titled). A float can reserve an input row that shows the
  filter. Panes in a panel can be hidden (a toggled preview).
- **Item buffers.** A buffer can carry an `ItemLayer`: items (text,
  highlight spans, an optional target file or buffer and position), a
  query, and the shown subset in score order (`nucleo-matcher`). The
  buffer's text is the shown items, one per line, read-only. Because it
  is a real buffer in a real pane, motions, `/`, selections and the
  jumplist all work in a picker list.
- **Sources.** Lua sets items directly (buffers, diagnostics, anything a
  user writes), or asks Rust to fill the buffer: files and grep run on
  background threads and stream batches in; LSP references, symbols and
  multi-result goto arrive as replies. Live sources (grep, workspace
  symbols) re-run on each query change instead of filtering.
- **Preview** is a pane in the picker's panel. Before each render the
  session points it at the item under the list's cursor; files it loads
  for that are transient (no LSP, dropped when no longer shown).
- **Scratch buffers and buffer-local keys** back `neo.win`: Lua creates
  `nofile` buffers and binds keys on them.
- **7b (file tree)** will be a docked panel over an editable buffer whose
  lines carry hidden identities, diffed against the directory on `:w`.
  **7c (multi-file buffer)** maps excerpt edits through to their source
  buffers. Both get their own plans after 7a.

### 7b refined (2026-11-29)

Asked about the tree's shape, the user chose **an expandable tree like
snacks.explorer, edited like a normal buffer as in mini.files**: folders
fold open and closed in place, `o` creates (a trailing `/` makes a
directory), `x d` deletes, `enter` opens every selected file, indentation
nests, `f` filters, `/` searches, multiple selections work. `:w` lists
every operation and asks `y`/`n`; deletes are permanent. Planned and
built in `docs/superpowers/plans/2026-11-29-neo-explorer.md`.
