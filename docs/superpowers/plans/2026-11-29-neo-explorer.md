# neo Plan 7b: Explorer (Editable File Tree) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** a snacks.explorer-looking file tree, docked by default, that
is an ordinary editable buffer in mini.files style: edit lines to
rename, `x d` to delete, `o` to create, yank/paste to copy or move,
indentation to nest, then `:w` lists the file operations and `y` applies
them.

**Architecture:** the tree is a real buffer carrying an `Explorer`
state (`Buffer.explorer`). Each line is `<indent><name>[/]` followed by a
concealed suffix ` /<id>[+]` that ties it to the entry it was listed
from. Folders fold in place: expanding inserts their children's lines,
and folding removes them. `:w` parses the text, diffs it against the
entries it was listed from, and opens a confirmation listing every
operation. `src/fsops.rs` applies them through a staging directory, so
swaps, cycles and failures never lose data. Rust owns the model, the diff,
the I/O and the drawing (guides, icons, conceal). The Lua runtime owns
where the tree opens (snacks-style layouts) and the `space e` toggle.

**Tech Stack:** Rust. No new dependencies (`ignore` lists directories,
`nucleo-matcher` filters, `std::fs` applies).

**Spec:** `docs/superpowers/specs/2026-11-27-neo-item-buffers-design.md`
("Decisions (2026-11-29)"), refined by the user on 2026-11-29 (below).

## Context & Decisions

The spec decided an editable tree in a docked split, with a
user-selectable layout and hidden line identities diffed on `:w`, plus an
option to honour `.gitignore`. When asked about its shape, the user
answered:

> i want to combine both. i want an expandable tree like in snacks.
> folders can be "folded" close/open. "o" creates a new file (directory
> if it ends with /). multicursor should work. xd deletes the
> folder/file. enter/return opens the files that have a selection.
> directory tree hierarchy should indent on each level. f should filter
> all the lines in the buffer. "/" should incsearch and highlight
> matches. all same as a regular buffer. i really like the look of
> snacks.explorer, but want to be able to edit it like a normal buffer
> like mini.files

Confirmation: **a list of every operation, then `y`/`n`, always.**
Deleting: **permanent** (no trash).

### The buffer

- **Name:** "explorer" (as snacks). `Buffer.explorer: Option<Explorer>`.
  An explorer buffer is pathless and not `nofile`, so `modified()` and
  undo work as in any buffer. Its display name is the root's label.
- **Line format** (indentation is two spaces per level):
  - Row 0 is the root: `<label>/ /<id>+`, where the label is the root
    path with `$HOME` shown as `~`.
  - Entry at depth `d ≥ 1` (the root's children are depth 1):
    `"  "×d + name + ("/" if dir) + " /" + id + ("+" if an open dir)`.
  - Entries sort with directories first, then by lowercased name, then
    by name.
  - The suffix ` /<digits>[+]` at the end of the line is the hidden
    identity. A name can't contain `/`, so it is unambiguous. Lines the
    user types have no suffix: they are new.
- **Ids:** allocated from `Session::alloc()` (session-unique), so a line
  pasted from another explorer buffer can never alias an entry here. Each
  explorer keeps `entries: HashMap<u32, Entry { path, dir }>` (every id
  it ever assigned, paths absolute) and `by_path` for reuse. Re-listing
  the same path reuses its id, so yanked lines stay valid across
  re-renders.
- **`listed: HashSet<u32>`:** the ids written into the text by the last
  untracked render, plus those added by expansions since. Deletion is
  inferred only for listed ids.
- **`open: BTreeSet<PathBuf>`:** the expanded directories, the source of
  truth for re-renders. The `+` marker in the text is the source of truth
  for the diff, so undo and redo stay consistent.
- **Render vs edit:**
  - A *clean* buffer (`!modified()`) re-renders untracked
    (`set_text_untracked`, which clears history): on open, toggle,
    parent, the hidden/ignored toggles, filter, `:reload`, and after
    apply.
  - A *dirty* buffer keeps the user's edits. Expanding is then a tracked
    edit (the children's lines inserted right after the dir line, `+`
    added, ids added to `listed`). Folding is a tracked edit that removes
    the subtree's lines and the `+`, refused when that subtree has unsaved
    changes (`explorer: <dir> has unsaved changes`). Parent, the toggles
    and filter are refused (`explorer: write or undo changes first`).
- **Listing** a directory uses `ignore::WalkBuilder` with
  `max_depth(Some(1))` and the finder's walk settings, from the
  session-wide `Session.explorer_opts: ExplorerOpts { hidden, ignored }`
  (both `false` by default, as snacks; `alt-h`/`alt-i` toggle them;
  `neo.explorer.options{...}` sets them from Lua; this is the spec's
  `.gitignore` option). `.git/` is shown only with `hidden`. Symlinks are
  entries of their own (deleting removes the link). A symlink to a
  directory lists as a directory (`metadata` follows it), but is deleted
  as a link (`symlink_metadata`).
- **Look** (snacks.explorer), drawn by render over the indentation, so
  text columns and display columns stay equal:
  - The last two indentation columns of a depth-`d` line show the icon
    and a space. Each ancestor level `j` in `1..d` draws `│` in column
    `2(j-1)`, under the icon of the ancestor at that depth (indent-guide
    style), in `ExplorerTree`.
  - Icons (nerd font), in `Directory` for directories and `ExplorerIcon`
    for files: closed dir `` U+F07B, open dir `` U+F07C, and by
    extension `rs` U+E7A8, `lua` U+E620, `md` U+E73E, `json` U+E60B,
    `py` U+E606, `js` U+E74E, `ts` U+E628, `sh` U+F489, `lock` U+F023;
    `.gitignore`/`.gitmodules` U+E702; anything else U+F15B. New lines
    get icons from their text too.
  - Directory names draw in `Directory`. The root line draws in
    `Directory` with no icon.
  - The suffix is concealed: nothing past the name is drawn.
  - Rows whose indentation is not whole spaces or is odd draw undecorated
    (the diff reports them).
- **Cursor clamp:** after every key (`handle_key`, after
  `handle_key_inner`), every range of the focused explorer pane whose
  length is ≤ 1 and that sits inside a concealed suffix moves to the
  visible end: in Insert mode the head goes to the visible end, in
  Normal/Extend the cursor goes to the last visible char. Longer ranges
  (such as `x`) are left alone, so whole-line yanks carry the identity.
- **Editing like a regular buffer, with three explorer-aware tweaks:**
  - Insert `enter` (`InsertNewline`) at a position whose rest of the
    line is only the suffix breaks after the suffix, so the identity
    stays on its line. Indentation is copied as usual.
  - `o` (`OpenLine { below: true }`) on an open-dir line indents one
    level deeper (a child). Otherwise `o`/`O` copy indentation as usual
    (a sibling).
  - `>`/`<` (`Indent`/`Unindent`) use width 2 in explorer buffers.

### Keys

- A new keymap scope `explorer` (`Scope::Explorer`, `("explorer",
  Scope::Explorer)` in `SCOPES`, so `[keys.explorer]` in `config.toml`
  and `neo.keys.explorer[...]` in Lua). It binds Normal and Extend keys in
  explorer buffers. Lookup order: the buffer's keymap, then the
  `explorer` map (explorer buffers in Normal/Extend), then the session's.
- Defaults (`DEFAULT_KEYS` rows with `Scope::Explorer`):
  - `enter` `explorer_open`
  - `f` `filter_items`
  - `backspace` `explorer_parent`
  - `alt-h` `explorer_toggle_hidden`
  - `alt-i` `explorer_toggle_ignored`
- Everything else is the regular keymap: `/` incsearch, `x`, `d`, `o`,
  `p`, `u`, multiple selections, macros and `.`.
- **`explorer_open`:**
  - The rows touched by any selection (like `item_rows`) are collected.
  - If they include file entries (lines with an id and not a dir), every
    such file is loaded into the window's space. The file under the
    primary cursor (else the first) is shown in the *target pane*, and the
    message says `opened N files` when N > 1.
  - Otherwise each touched dir line toggles (expand/collapse, as above).
  - Lines without an id are skipped (`explorer: <name> isn't created
    yet; :w first`).
  - **Target pane:** if the explorer pane is in a panel, the panel's
    `return_focus` if it still exists, else the first tiled pane. A float
    panel closes first; a dock stays and focus moves to the target. An
    explorer in a tiled pane opens the file in that same pane.
  - **While filtered:** enter on a dir clears the query, adds the dir
    and its ancestors to `open`, re-renders, and puts the cursor on it.
- **`explorer_parent`:** the root becomes its parent and the old root
  is added to `open`. The cursor goes to the old root's line. The query
  clears. Clean only.

### Filter (`f`)

- `Action::FilterItems` / `PromptKind::Filter` accept an explorer buffer
  as well as an item buffer (`Session::set_filter_query(w, buf, q)`
  dispatches). It is refused when dirty.
- The first non-empty query starts a `FinderSpec::Files` walk of the
  root (with `explorer_opts`). Its items land in `Explorer.walk:
  Option<ItemLayer>`: `finder_input` routes by buffer, and an explorer
  buffer pushes into its walk layer and re-renders. `ItemLayer` does the
  fuzzy matching.
- **Filtered render:** the matched files plus all their ancestor dirs,
  as a tree in normal sort order, with every shown dir marked `+`.
  `listed` holds exactly the shown ids, so unshown children are never
  deleted, while deleting a shown file deletes it.
- An empty query renders the normal tree. The walk is dropped after an
  apply, `:reload` or a toggle.

### Writing

- `:w` (and `:wq`, which closes after a confirmed apply, as a parked
  write) on an explorer buffer runs `Session::explorer_write`. `:wa`
  skips explorer buffers.
- **`explorer::diff(text, &Explorer) -> Result<Vec<Op>, String>`**
  (errors are `line N: <msg>`, 1-based):
  1. Parse each non-blank line into `{ row, id, open, depth, name, dir }`.
     Row 0 must still be the root line (its id and label), else `line 1:
     the root line can't change`. Other lines need depth ≥ 1: indent 0 is
     `outside the root`; an odd indent or one with tabs is `bad
     indentation`. A name still containing ` /<digits>` is `damaged entry
     marker`. Names of new lines are trimmed at the end; listed names are
     taken exactly.
  2. Paths come from a parent stack. The parent is the nearest earlier
     line of depth `d-1`, and it must be a dir (`no parent directory`).
     A name may hold `/` to nest (`a/b/c.rs`). Components must be
     non-empty and not `.`/`..` (`bad name`). An id whose line changed
     kind (file ↔ dir) is refused (`can't turn a file into a directory`
     and the reverse). An unknown id is `unknown entry (pasted from
     elsewhere?)`. Two lines with the same path give `duplicate name`.
  3. For each id present: if an occurrence is at its original path, every
     other occurrence is `Copy(orig → p)`. Otherwise the first occurrence
     is `Move(orig → p)` and the rest are `Copy(orig → p)`.
  4. **Deletes:** a listed id that is absent, and has no present ancestor
     line without `+` (folded away), is deleted. It is not emitted when
     an ancestor is itself deleted (the recursive delete covers it).
  5. Lines without an id give `Create(path, dir)`.
- **No ops:** re-render (dropping no-op edits such as expansions) and
  show `explorer: no changes`.
- **Ops:** `Window.confirm = Some(Confirm { buf, ops, close })`. Render
  draws a centred bordered box (`FloatBorder`) titled ` Apply N changes?
  [y/N] ` (`FloatTitle`), one row per op: `CREATE  rel`, `DELETE  rel`,
  `MOVE    from → to`, `COPY    from → to`, with paths relative to the
  root and dirs ending in `/`. It is clamped to the window, and the last
  row becomes `… K more` when cut.
- **Keys while confirming:** `Window.confirm` takes the next key before
  anything else. `y` applies; any other key cancels with `explorer:
  changes not applied` (the edits stay).
- **`fsops::apply(root, ops) -> Result<usize, ApplyError>`** (`src/fsops.rs`):
  1. **Check first, before any I/O:**
     - every source exists (`symlink_metadata`)
     - no move/copy destination lies inside its own source
     - a destination that exists on disk must be *vacated*: it equals,
       or lies under, a move source or a delete target. Otherwise the
       error is `<rel> already exists`.
  2. Deletes of paths inside a move or copy source.
  3. Copies go to staging (recursive for dirs; a symlink is copied as a
     link).
  4. Moves go to staging (`rename`).
  5. The remaining deletes (`remove_dir_all` for real dirs, `remove_file`
     otherwise; deletes under another deleted path are skipped).
  6. Staged entries go to their destinations: `create_dir_all` the
     parent, refuse if the destination exists (`already exists`), then
     rename. Parents go first (shorter destinations first).
  7. Creates: dirs with `create_dir_all`, files with `create_dir_all` of
     the parent plus `OpenOptions::create_new`.
  8. Remove the staging dir.
  - Staging is `<root>/.neo-apply-<pid>-<n>/`, inside the root, so it is
    on the same filesystem as the tree.
  - **On an error after staging began:** every still-staged entry is
    renamed back to its original path, if that path is free. Anything
    that can't go back stays in staging, and the error names the staging
    dir.
  - `ApplyError { done: usize, msg }` displays as `explorer: <msg> (<done>
    of <n> applied)`.
- **After an apply (success or error):**
  - Open buffers follow moves: `Buffer.path` equal to, or under, a moved
    source is rewritten, and `update_lsp` reopens their documents.
  - Entries are updated, the walk is dropped, and the buffer re-renders
    untracked (from disk), keeping `open` (renamed open dirs are renamed
    in `open` too) and putting the cursor back on the same row (clamped).
  - Every other *clean* explorer buffer re-renders too. Dirty ones keep
    their edits: a later apply re-checks against disk, so a stale source
    fails the check instead of doing damage.
  - The message is `explorer: applied N changes`.
- **Writing a new file elsewhere:** after a `write_buffer` that created
  the file, clean explorer buffers whose root or `open` dirs contain its
  parent re-render.

### Lifetime

- An explorer buffer with no pane is dropped only when clean
  (`drop_if_orphan`). A modified one survives, so closing the sidebar
  never loses edits, and reopening at that root shows them again.
- `unsaved_lost_by` treats a modified explorer buffer like a buffer with
  a path: closing its pane or panel is allowed, and closing the last
  window of its space or the session asks.
- `lua_state_replaced` keeps explorer buffers (their keys come from the
  session's `explorer` map, not buffer keymaps).
- `:reload` on an explorer buffer re-renders from disk (refused when
  modified unless `!`, as for files).
- `:e <dir>`, `neo <dir>` and `neo.open(dir)` show the explorer buffer
  for that root in the focused pane, oil-style (`Session::open_file` sees
  a directory). The preview pane still shows `is a directory`.

### Lua and runtime

- **`neo.explorer`** (`src/lua/ui.rs`):
  - `neo.explorer.open(dir?) → buf`: the explorer buffer whose root is
    `dir` (default: the space root; relative to it), reusing a live one
    whose root is `dir`, else a new clean listing. It is not shown.
    Errors `lua: not a directory: …`.
  - `neo.explorer.reveal(pane, path)`: on a clean buffer, adds the path's
    ancestor dirs (inside the root) to `open`, re-renders, and puts the
    pane's cursor on the path's line. On a dirty buffer it only moves the
    cursor if the line is shown. A path outside the root does nothing.
  - `neo.explorer.options(opts?) → { hidden, ignored }`: get, or set
    (which re-renders clean explorer buffers).
- **`runtime/lua/neo/explorer.lua`:**
  - `setup{ layout?, layouts?, hidden?, ignored? }`
  - `open{ dir?, layout? }`, `toggle(opts?)`, `close()`
  - Layouts are the picker's (`require("neo.picker.layouts")`, merged
    with `config.layouts`), with the `"list"` placeholder replaced by the
    explorer pane and `"preview"` dropped. The default is `sidebar` (dock
    left, 40).
  - `open` remembers the origin pane, opens the panel with `enter =
    "list"`, and reveals the origin buffer's file. `toggle` closes the
    explorer panel this module opened in the current window if it is
    valid, else opens one.
- **`runtime/plugin/explorer.lua`:** `space e` → `toggle()`.

### Highlight groups (`default.toml`)

`Directory` (blue, bold), `ExplorerTree` (bright black), `ExplorerIcon`
(default fg).

## Global Constraints

- `cargo clippy --all-targets -- -D warnings`, `cargo fmt --check` and
  `cargo test` pass at every commit, and each task is committed on
  `feat/plan-7b-file-tree`.
- `cargo test` never touches the network. Filesystem tests use
  `tempfile` dirs only.
- Session I/O stays bounded:
  - listing one directory per render/expand, and applying confirmed
    ops, run synchronously (like loading a file)
  - the whole-tree walk for the filter runs on a finder thread
- Rendering takes `&Session`: no listing or I/O while drawing.
- No wire-type change is expected; if one happens, bump
  `PROTOCOL_VERSION`.
- Positions in the Lua API are a 0-based row and a 0-based byte column.

## Review Focus

- **Swaps and case-only renames** (`a↔b`, `readme→README`) apply
  through staging without loss. Test in Task 1.
- **A failure mid-apply** (a read-only destination dir) restores what
  was staged, reports `done of n`, and the tree re-renders from disk.
  Test in Task 1 (fsops) and Task 5 (session).
- **Edits that damage a suffix** (`J` joining two lines, deleting into
  the line end) never apply silently: the diff errors or the
  confirmation shows the delete. Test in Task 2.
- **Folding and undo in a dirty buffer:** expand, edit, undo past the
  expansion → `:w` deletes nothing that was folded away. Test in Task 3.
- **Closing the sidebar with unsaved edits** keeps them (reopen shows
  them), and quitting the session asks. Test in Task 3.

## File Structure

```
src/fsops.rs                    Op, ApplyError, apply (check, staging, restore), copy_dir
src/finder/mod.rs               list_dir (one level, shared walk settings)
src/core/explorer.rs            Entry, Explorer, ExplorerOpts, line format/parse, render_text, diff, icon_for, decor
src/core/explorer_buffers.rs    session side: open, render, toggle, parent, open files, filter, write/confirm/apply, clamp
src/core/bindings.rs            Scope::Explorer, explorer keymap, explorer_* actions, default rows
src/core/input.rs               explorer keymap layer, confirm key, cursor clamp
src/core/action.rs              Write/Reload/InsertNewline/OpenLine/Indent explorer cases
src/core/session.rs             Window.confirm, explorer_opts, drop/unsaved rules, open_file on a dir
src/render/mod.rs               conceal, guides, icons, confirm box
src/lua/ui.rs                   neo.explorer
runtime/lua/neo/explorer.lua, runtime/plugin/explorer.lua
src/explorer_tests.rs           runtime tests (as picker_tests.rs)
```

---

### Task 1: Directory listing and file operations

**Files:** Create `src/fsops.rs`; modify `src/finder/mod.rs`,
`src/lib.rs`.

**Interfaces:**
- Produces:
  - `finder::list_dir(dir: &Path, hidden: bool, ignored: bool) ->
    io::Result<Vec<(String, bool /*dir*/)>>`, unsorted, sharing the
    walk builder settings with `walk` (a `builder(opts)` helper)
  - `fsops::Op::{Create { path, dir: bool }, Delete(PathBuf),
    Move(PathBuf, PathBuf), Copy(PathBuf, PathBuf)}` (absolute paths)
  - `fsops::ApplyError { done: usize, total: usize, msg: String }`
    (`Display` as decided)
  - `fsops::apply(root: &Path, ops: &[Op]) -> Result<(), ApplyError>`

- [ ] Tests (`fsops.rs`, `finder/mod.rs`, temp dirs):
  - `list_dir` in a git repo hides `.gitignore`d entries and dotfiles by
    default and shows them with the flags, and gives `(name, is_dir)`
  - create file + nested dir (`a/b/`) + file in a new dir (`x/y.rs`)
  - move a file into another dir, rename a dir with contents, swap `a`
    and `b`, case-only rename
  - copy a file and a dir (contents and a symlink inside kept as a link)
  - delete a file, a dir recursively, and a symlink to a dir (the target
    survives)
  - delete `d/` while moving `d/keep` out: `keep` survives at its
    destination
  - delete `d/x` while renaming `d → e`: `e` exists without `x`
  - a destination that exists and isn't vacated → `Err` before anything
    changes; a missing source → `Err` before anything changes
  - failure mid-way (destination parent read-only, `#[cfg(unix)]`):
    staged moves are back at their sources, no staging dir is left, and
    `done` counts the ops that finished
- [ ] Implement as decided.
- [ ] Commit `feat: directory listing and staged file operations`.

### Task 2: The explorer model and diff

**Files:** Create `src/core/explorer.rs`; modify `src/core/mod.rs`.

**Interfaces:**
- Consumes: `fsops::Op`.
- Produces:
  - `Entry { path: PathBuf, dir: bool }`
  - `ExplorerOpts { hidden: bool, ignored: bool }` (Default false)
  - `Explorer { root, root_id, entries, by_path, listed, open, walk:
    Option<ItemLayer> }` with `Explorer::new(root, alloc: &mut impl
    FnMut() -> u32)`
  - `Explorer::id_for(&mut self, path, dir, alloc) -> u32`
  - `ParsedLine { id: Option<u32>, open: bool, indent: usize, name:
    &str, dir: bool }`, `parse_line(&str) -> ParsedLine`
  - `visible_len(line: &str) -> usize`: chars before the suffix
  - `format_line(depth, name, dir, id, open) -> String`
  - `Node { path, dir, children: Option<Vec<Node>> }`, where `Some` means
    the dir is shown open
  - `Explorer::render_text(&mut self, tree: &[Node], alloc) -> String`:
    the root line plus nodes; it resets `listed`
  - `diff(text: &Rope, ex: &Explorer) -> Result<Vec<Op>, String>`
  - `icon_for(name: &str, dir: bool, open: bool) -> char`
  - `root_label(root: &Path) -> String`

- [ ] Tests (`explorer.rs`, building `Explorer` + text by hand):
  - `format_line`/`parse_line` round-trip, including names with spaces
    and `+`; a line without a suffix parses as new; `visible_len`
  - render of root + `src/` (open, with `main.rs`) + `README.md` gives
    the documented text and sort order (dirs first)
  - unchanged text → no ops; a renamed line → `Move`; `x d` of a file
    line → `Delete`; `x d` of a folded dir line → one `Delete` of the dir
  - deleting an open dir's line while its children remain reparents
    them by indentation (`Move`s plus the dir `Delete`), or errors `no
    parent directory` when the previous line at that depth is a file
  - a pasted duplicate → `Copy`; a cut + paste under another dir →
    `Move`; a line pasted indented under a folded dir → `Move` into it
  - new lines `new.rs`, `lib/` and `a/b/c.rs` → `Create`s with the right
    paths and kinds
  - children of a folded dir (listed earlier, no `+` now) → no
    `Delete`
  - errors, each with its line number: odd indent, indent 0, a root
    line edit, a duplicate name, `..`, an unknown id, file → dir, and
    `J` joining two lines (`damaged entry marker`)
- [ ] Implement as decided.
- [ ] Commit `feat: explorer line model and diff`.

### Task 3: Explorer buffers in the session

**Files:** Create `src/core/explorer_buffers.rs`; modify
`src/core/buffer.rs`, `bindings.rs`, `input.rs`, `action.rs`,
`session.rs`.

**Interfaces:**
- Consumes: Tasks 1–2.
- Produces:
  - `Buffer.explorer: Option<Explorer>`
  - `Session.explorer_opts: ExplorerOpts`
  - `Session::open_explorer(root: &Path) -> Result<BufferId, String>`:
    an existing explorer with that root, else a new one
  - `Session::explorer_render(buf)`: untracked; keeps each pane's cursor
    on the same entry, else the same row
  - `Session::explorer_toggle(w, pane, row) -> Result<(), String>`
  - `Session::explorer_reveal(pane, path)`
  - `Session::explorer_set_opts(opts)`
  - `Session::clamp_explorer_cursors(w)`
  - `Scope::Explorer`, `Keymaps::explorer()`
  - Actions `ExplorerOpen`, `ExplorerParent`, `ExplorerToggleHidden`,
    `ExplorerToggleIgnored` (names `explorer_open`, `explorer_parent`,
    `explorer_toggle_hidden`, `explorer_toggle_ignored`)

- [ ] Tests (Fx over a temp dir; keys through `handle_key`):
  - `:e <dir>` shows the explorer; `enter` on `src/` expands it (clean:
    untracked, `modified()` false), and `enter` again folds it
  - `enter` with two file lines selected (`x` then `X`/extend) opens
    both, showing the primary one. From a dock panel the target is the
    `return_focus` pane and the dock stays; from a float the panel closes
  - `backspace` moves the root up with the cursor on the old root;
    refused when dirty
  - dirty expand inserts children as an undoable edit; undo past it,
    then `diff` gives no `Delete`; folding a subtree with a renamed child
    is refused
  - `o` on an open dir line indents one deeper, on a file line it
    copies indentation; insert `enter` at a name's end keeps the suffix
    on the original line; `>` indents by 2
  - the cursor clamp: `A` (append) puts the head before the suffix; `gl`
    puts the cursor on the last visible char; `x` keeps the whole line
  - `[keys.explorer]` / `neo.keys.explorer` bindings apply only in
    explorer buffers and win over the session map there
  - `alt-h` shows dotfiles (re-render of every clean explorer buffer)
  - a modified explorer survives closing its panel (reopening the same
    root returns it with edits); closing the last window asks; a clean
    one is dropped
  - `:reload` refuses a modified explorer without `!` and re-lists with
    it
- [ ] Implement as decided; `DEFAULT_KEYS` rows; `open_file` on a dir.
- [ ] Commit `feat: explorer buffers with folding and keys`.

### Task 4: Drawing the tree

**Files:** Modify `src/render/mod.rs`, `src/highlight/default.toml`.

**Interfaces:**
- Consumes: `explorer::{parse_line, visible_len, icon_for}`.
- Produces: `explorer_decor(line: &str) -> Option<Decor { visible:
  usize, cells: Vec<(usize /*col*/, char, Group)> }>` (in
  `core/explorer.rs`, pure); render applies it in `render_pane` for
  explorer buffers.

- [ ] Tests (`render/mod.rs`):
  - a depth-2 file under an open dir draws `│` at col 0 and its icon at
    col 2, the name from col 4; the dir draws `` in `Directory`; the
    root line draws in `Directory`
  - the suffix isn't drawn (the rest of the row is blank)
  - a cursor and a selection over the name draw as in any buffer
  - an odd-indent row draws plain
- [ ] Implement; `Directory`, `ExplorerTree`, `ExplorerIcon` in
      `default.toml`.
- [ ] Commit `feat: draw the explorer tree`.

### Task 5: Write, confirm and apply

**Files:** Modify `src/core/explorer_buffers.rs`, `session.rs`
(`Window.confirm`), `input.rs`, `action.rs`, `render/mod.rs`.

**Interfaces:**
- Consumes: Tasks 1–4.
- Produces:
  - `Confirm { buf, ops: Vec<Op>, close: Option<bool> }`
  - `Window.confirm: Option<Confirm>`
  - `Session::explorer_write(w, buf, close: Option<bool>) -> Result<bool
    /*parked*/, ActionError>`
  - `Session::explorer_apply(w, Confirm)`

- [ ] Tests (Fx over a temp dir):
  - rename a line, `:w` → the confirm box lists `MOVE    a.rs → b.rs`;
    `n` leaves disk and text unchanged with `changes not applied`; `:w`
    then `y` renames the file, re-renders, and the buffer is unmodified
  - an open buffer on a moved file follows the new path
  - `:w` with only an expansion → `explorer: no changes`, buffer clean
  - a diff error shows `explorer: line N: …` and opens no confirm
  - `:wq` closes the explorer pane after `y`, and not after `n`
  - an apply failure (read-only dir) shows `(k of n applied)` and the
    tree shows what's on disk
  - `:w new.txt` from a file buffer in a shown dir adds `new.txt` to a
    clean explorer
  - render: the box title and rows, cut with `… K more` in a short
    window
- [ ] Implement as decided.
- [ ] Commit `feat: apply explorer edits after confirmation`.

### Task 6: Filter

**Files:** Modify `src/core/explorer_buffers.rs`, `item_buffers.rs`
(`finder_input` routing, `set_filter_query`), `input.rs` (filter prompt
on explorer buffers).

**Interfaces:**
- Consumes: Tasks 3, 5; `ItemLayer`, `start_finder`.
- Produces: `Session::set_filter_query(w, buf, q) -> Result<(),
  String>` (items or explorer).

- [ ] Tests (Fx over a temp dir; the finder run synchronously as in
      `picker_tests.rs`):
  - `f` then `main` shows only the matched files and their ancestor
    dirs, all open; an empty query restores the tree
  - deleting a shown match + `:w` + `y` deletes only that file;
    unshown siblings survive
  - `f` in a dirty explorer → `explorer: write or undo changes first`
  - `enter` on a dir while filtered clears the query with that dir
    expanded
- [ ] Implement as decided.
- [ ] Commit `feat: filter the explorer`.

### Task 7: Lua API and runtime

**Files:** Modify `src/lua/ui.rs`; create
`runtime/lua/neo/explorer.lua`, `runtime/plugin/explorer.lua`,
`src/explorer_tests.rs`; register it in `src/lib.rs`.

**Interfaces:**
- Consumes: Tasks 3, 6.
- Produces: `neo.explorer.{open, reveal, options}`; the runtime module
  as decided.

- [ ] Tests (`src/lua/ui.rs` through `:lua`; `src/explorer_tests.rs`
      with `set_system_runtime`):
  - `neo.explorer.open()` returns the same buffer twice;
    `neo.explorer.open("nope")` → `lua: not a directory: …`
  - `neo.explorer.options{ hidden = true }` re-renders with dotfiles
  - `space e` opens a 40-cell left dock with the cursor on the current
    file's line (its dirs expanded); `space e` again closes it
  - `require("neo.explorer").setup{ layout = "select" }` opens a float;
    `enter` on a file closes it and opens the file in the origin pane
- [ ] Implement as decided.
- [ ] Commit `feat: explorer Lua API and runtime`.

### Task 8: Docs and acceptance

- [ ] README: the Explorer section (opening, `space e`, `:e dir`,
      editing model, keys, `:w` confirmation, layouts,
      `[keys.explorer]`, `neo.explorer`, limitations).
- [ ] CLAUDE.md: the architecture entry for the explorer, and the
      roadmap (7b done).
- [ ] The spec's Decisions section notes the 7b refinement.
- [ ] Known omissions checked.
- [ ] Manual acceptance in a real terminal on a scratch copy of a
      project: open, fold, rename, move by cut/paste, delete, create
      nested, filter, `:w` + `y`/`n`, resize.
- [ ] `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`.
- [ ] Commit `docs: explorer`.

## Changes made while building

- Ids are `u64` (`Session::alloc`'s type), not `u32`.
- `Buffer::droppable()` is the one rule for both dropping an unshown
  buffer and `unsaved_lost_by`'s "lost" check: a pathless buffer that
  isn't `keep`, a transient one, or a clean explorer. A modified `keep`
  scratch therefore no longer blocks closing its pane (it isn't dropped).
- The filter is dropped, not kept, after an apply, `:reload`, a
  hidden/ignored toggle or a root change (each needs a fresh walk).
- Opening a directory used to fail with `is a directory`. Three tests
  that relied on that (`open_file_action_and_error`,
  `open_file_error_leaves_pane_unchanged`, and two multiplexer hello
  tests) now use a file that isn't UTF-8.
- Acceptance: no terminal multiplexer was available to drive a real
  terminal. Instead, `explorer_renames_a_file_through_the_server`
  (`tests/multiplexer.rs`) runs the real server and protocol through a
  rename, `:w` and `y`, and a rendered frame of a docked explorer with
  the confirm box was checked by eye. The nerd-font look still needs a
  look in a real terminal.

## Known omissions

- No trash: deletes are permanent (the user's choice), guarded by the
  confirmation.
- No git status, diagnostics or file-size columns; a fixed icon table,
  not per-filetype colours.
- No file watching: changes made outside neo appear after `:reload`,
  an apply, or a write from neo into a shown directory.
- Moving across filesystems inside the tree fails (`rename` gives
  `EXDEV`) and is reported; nothing is lost.
- Open buffers of deleted files are left as they are (saving recreates
  the file).
- Editing that cuts into a hidden suffix (a partial-word delete across
  the name's end) turns the line into a new file plus a delete; the
  confirmation shows it.
- `:wa` doesn't write explorer buffers.
- No preview pane in explorer layouts; no mouse.
