# neo Editing Core (Plan 2) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn neo's read-only panes into a Helix-style modal editor: multi-selection model, normal/insert/extend modes, the core daily command set, an undo tree, named registers, search, a `:` command line, and safe file writing. All of it runs through the Plan 1 session server.

**Architecture:** The text-editing core is a set of pure modules (selection, changeset, history, motion, edit, search). Each takes a rope plus a selection and returns a new selection and/or a `ChangeSet`, which makes them unit-testable without a session. `Session` owns the state: pane selections, window mode, prompt, message, registers. `Session::handle_key` is the single input entry point. It goes from keymap to `Action` to `Session::apply`. Every change is an `Action`, as in Plan 1. Rendering gains a minimal `Style` so selections and cursors are visible. The wire protocol moves to version 2.

**Tech Stack:** Rust 2024, ropey, regex (new), crossterm, serde/postcard, plus everything from Plan 1.

**Spec:** The user's request and Plan 1's decisions (`docs/superpowers/plans/2026-11-19-neo-core-multiplexer.md`, Context & Decisions), plus the Plan 2 decisions below.

## Context & Decisions

Plan 1 is merged on `main`. It provides the server, thin clients, spaces/windows/layouts/panes, read-only buffers, `Session::apply(w, Action)`, the grid renderer, protocol v1, and a temporary key table in `src/server/keys.rs`. Plan 2 is the editing core. Plan 3 will replace this plan's built-in default keymap with zed-style config keymaps and options. Plan 5 adds tree-sitter and themes.

Decisions confirmed with the user:
- **Command scope ("core daily set").**
  - Motions: `h j k l w b e W B E f t F T gg ge gh gl gs`.
  - Selection: `x % ; alt-; , alt-, C v`.
  - Edits: `i a I A o O d c y p P r > <`.
  - History: `u U alt-u alt-U`.
  - Search: `/ ? n N *`.
  - Counts on motions.
  - Not in this plan: textobjects and regex `s` split (Plan 5).
- **Command line / messages:** the bottom row of a window is an overlay. It shows the `:`/`/`/`?` prompt while one is open, otherwise the last message. Panes always use the full height. Mode is shown by cursor shape: block = normal, bar = insert, underline = extend.
- **Mode is per window** (one per terminal). Each window has its own pending keys, count, register, prompt and message. Edits to shared buffers appear live in every window.
- **Undo tree + named registers.** Each buffer has a Helix-style revision tree with `u`/`U` (parent / last child) and `alt-u`/`alt-U` (chronological earlier/later). One insert session, or one normal-mode command, is one revision. Registers `"` (default), `a`–`z`, `_` (blackhole) and `/` (search) are session-global and shared by all terminals. No system clipboard yet.

Controller decisions (made while planning; review them):
- **Unsaved-changes protection** (the user's "quit app" semantics need it):
  - A close (`:q`, `ctrl-w q/Q/X/Z`, `:close-space`, `:qa`) that would drop a modified buffer from the session is refused, with a message.
  - The `!` variants force it.
  - Detaching (`:detach` or closing the terminal) never loses data.
- **`:detach`** fulfils the "detach key" carry-over from Plan 1.
- **Motions are char-based.** Grapheme-cluster-aware movement is deferred: rendering stays grapheme-based, and the cursor maps to the grapheme containing its char.
- **Messages persist until the next key press** in that window.
- **Fixed values that become options in Plan 3:** `SCROLLOFF = 5`, `TAB_WIDTH = 4` (already present), indent unit = 4 spaces.
- **Plan 1 carry-overs folded in:**
  - drop orphaned scratch buffers when a window closes (Task 8);
  - buffered client painting and input-thread shutdown (Task 12);
  - wire-format snapshot test (Task 11);
  - Hello open errors shown as a window message instead of only in the log (Task 11).

## Global Constraints

- Everything in Plan 1's Global Constraints still holds: socket and log paths, 0700 runtime dir, session-name regex, 16 MiB frames, sanitization of C0/DEL/C1/zero-width as `�`, `Axis::Row` = vsplit.
- `PROTOCOL_VERSION` becomes `2`. Any later wire-type change must bump it; the snapshot test enforces this.
- New dependency: `regex` (via `cargo add regex`). No other new runtime dependencies.
- Positions are **char indices** into the buffer's `ropey::Rope`. `Range` end bounds are exclusive.
- `SCROLLOFF: usize = 5` (clamped to `(pane_height - 1) / 2`). Indent unit: `"    "` (4 spaces).
- Styles:
  - `SELECTION_BG = Color::Indexed(238)`;
  - secondary cursors, and primary cursors in unfocused panes, use `reverse`;
  - error messages use `fg = Color::Indexed(1)`.
- Cursor shapes: `Mode::Normal` → `Block`, `Mode::Insert` → `Bar`, `Mode::Extend` → `Underline`.
- Exact message copy:
  - write success: `written "<name>" <L>L <B>B`, where `<name>` is the file name;
  - unsaved: `unsaved changes: <names>; add ! to override`, where names are comma-separated file names, `[scratch]` for pathless buffers;
  - search: `search wrapped`, `pattern not found`, `invalid pattern: <regex error>`;
  - undo: `already at oldest change`, `already at newest change`;
  - unknown command: `unknown command: <name>`;
  - registers: `invalid register: <c>`, `register is empty`;
  - other: `buffer already open: <path>`, `missing path`, `invalid count: <arg>`.
- `cargo test` and `cargo clippy --all-targets -- -D warnings` must pass at every commit. `cargo fmt --check` must pass too.

## Review Focus

1. **Two terminals editing one buffer**, one of them mid-insert. Each pane's selections stay on the same text, nothing indexes past the end, and the two windows' undo groups stay separate. (Task 7 `concurrent_edit_maps_other_pane`, Task 11 `two_windows_edit_same_buffer`.)
2. **Saving must never lose the original file.** A failed write (unwritable dir, missing parent) leaves the original intact and the buffer still modified. CRLF files stay CRLF. (Task 4 `write_failure_keeps_original`, `write_preserves_crlf`.)
3. **Edits and motions at buffer boundaries.** Empty buffer, cursor at EOF without a trailing newline, backspace at 0, `j` past the last line, `d` on the last char. No panic, and sensible clamping. (Task 5 `motions_on_empty_and_eof`, Task 6 `edits_at_boundaries`.)
4. **Closing anything with unsaved changes** is refused unless `!`. This includes `ctrl-w X` from a second terminal of the same space, and `:qa`. (Task 8 `dirty_close_refused_unless_forced`.)
5. **Tabs, wide and multibyte chars.** Cursor column, selection highlight and horizontal scroll line up with what's drawn, e.g. `"\tä界x"` and lines longer than the pane. (Task 7 `hscroll_follows_cursor`, Task 10 `selection_aligns_with_wide_and_tab`.)

## File Structure

```
src/core/selection.rs  Range, Selection (pure)
src/core/text.rs       CharClass, char_class, line helpers (pure)
src/core/changeset.rs  Operation, Assoc, ChangeSet (pure)
src/core/history.rs    undo tree (pure)
src/core/registers.rs  Registers
src/core/buffer.rs     + LineEnding, history, pending insert group, edit/undo/redo/write
src/core/motion.rs     Motion, FindKind, apply_motion (pure)
src/core/search.rs     find (pure, regex)
src/core/edit.rs       edit builders → (ChangeSet, Selection) (pure)
src/core/visual.rs     Glyph, layout_line, cursor column (pure; shared by core + render)
src/core/mode.rs       Mode
src/core/session.rs    + Pane.selection/hscroll, Window.mode/keys/prompt/message, registers, edit(), ensure_cursor_visible()
src/core/action.rs     Action grows; apply() for all actions; dirty protection
src/core/keymap.rs     Binding, Keymap trie, KeyState, CharAction, default_keymap(Mode)
src/core/prompt.rs     Prompt, PromptKind
src/core/typed.rs      parse(":line") → Vec<Action>
src/core/input.rs      Session::handle_key
src/render/style.rs    Color, Style
src/render/grid.rs     Cell gets style; put_line delegates to core::visual
src/render/mod.rs      selections, cursors, hscroll, overlay, CursorShape
src/protocol.rs        v2: Draw.cursor_shape; snapshot test
src/server/mod.rs      handle_key, Exit for detached windows, messages; keys.rs deleted
src/client.rs          styles, cursor shape, BufWriter, input-thread shutdown
```

---

## Tasks

### Task 1: Selection model and char classes

**Files:** Create `src/core/selection.rs` and `src/core/text.rs`. Modify `src/core/mod.rs`. The tests are inline.

**Interfaces:**
- Produces, in `selection.rs`:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)] pub struct Range { pub anchor: usize, pub head: usize }`.
  - `Range::new(anchor, head)`.
  - `from()` returns min, `to()` returns max, `len()`, `is_empty()`.
  - `cursor(&self) -> usize`: returns `head - 1` when `head > anchor`, otherwise `head`.
  - `Range::point(pos, len_chars) -> Range`: returns `(pos, pos+1)` when `pos < len_chars`, otherwise `(len_chars, len_chars)`. That second case is the virtual EOF cell.
  - `put_cursor(self, pos, len_chars, extend: bool) -> Range`:
    - When `!extend`, returns `point(pos)`.
    - When `extend`, keeps the anchor and makes `cursor() == pos`. If `pos >= anchor`, then `head = pos + 1` (clamped to `len_chars`). Otherwise `head = pos`.
    - Direction flip: when a forward range (`anchor < head`) flips to backward, the anchor becomes `anchor + 1`, so the old anchor char stays selected. When a backward range flips to forward, the anchor becomes `anchor - 1`.
  - `flip(self) -> Range` swaps anchor and head.
  - `#[derive(Clone, Debug, PartialEq, Eq)] pub struct Selection { ranges: Vec<Range>, primary: usize }` (always at least one range). It provides:
    - `Selection::single(Range)`, `Selection::new(ranges, primary)` (normalizes);
    - `ranges() -> &[Range]`, `primary() -> Range`, `primary_index()`;
    - `transform(self, f: impl FnMut(Range) -> Range) -> Selection` (normalizes);
    - `push(self, Range) -> Selection` (the new range becomes primary);
    - `remove(self, idx) -> Selection` (no-op when only one range is left);
    - `keep_primary(self)`;
    - `clamp(self, len_chars) -> Selection`.
  - Normalization (pinned): sort by `from()`. Merge ranges that overlap (`a.to() > b.from()`) or that are identical collapsed ranges. A merged range spans the union and takes the direction of the range that was primary, or else the first one. `primary` tracks the merged range.
- Produces, in `text.rs`:
  - `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum CharClass { Eol, Whitespace, Word, Punctuation }`.
  - `char_class(c: char) -> CharClass`. `'\n'` and `'\r'` are `Eol`. Other whitespace is `Whitespace`. Alphanumeric chars and `'_'` are `Word`. Everything else is `Punctuation`.
  - `long_class(c)` collapses `Word` and `Punctuation` into `Word`.
  - Line helpers, all over `&Rope`:
    - `line_start(text, line)`;
    - `line_end(text, line) -> usize`: the char index of the first line-ending char, or `len_chars` on a last line that has no ending;
    - `first_non_ws(text, line)`;
    - `last_line(text) -> usize`: `len_lines - 2` when the text ends with a line ending and has more than one line, otherwise `len_lines - 1`.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn cursor_of_forward_and_backward() { assert_eq!(Range::new(2,5).cursor(), 4); assert_eq!(Range::new(5,2).cursor(), 2); assert_eq!(Range::new(3,3).cursor(), 3); }
#[test] fn point_clamps_to_virtual_eof() { assert_eq!(Range::point(2, 5), Range::new(2,3)); assert_eq!(Range::point(9, 5), Range::new(5,5)); assert_eq!(Range::point(0, 0), Range::new(0,0)); }
#[test] fn put_cursor_extend_flips_keep_anchor_char() { assert_eq!(Range::new(4,7).put_cursor(1, 10, true), Range::new(5,1)); assert_eq!(Range::new(5,1).put_cursor(8, 10, true), Range::new(4,9)); assert_eq!(Range::new(4,7).put_cursor(9, 10, true), Range::new(4,10)); }
#[test] fn normalize_merges_overlaps_and_tracks_primary() { let s = Selection::new(vec![Range::new(5,8), Range::new(0,2), Range::new(7,9)], 2); assert_eq!(s.ranges(), &[Range::new(0,2), Range::new(5,9)]); assert_eq!(s.primary(), Range::new(5,9)); }
#[test] fn adjacent_ranges_do_not_merge() { assert_eq!(Selection::new(vec![Range::new(0,2), Range::new(2,4)], 0).ranges().len(), 2); }
#[test] fn remove_last_range_is_noop() { let s = Selection::single(Range::new(0,1)).remove(0); assert_eq!(s.ranges().len(), 1); }
#[test] fn char_classes() { assert_eq!(char_class('a'), CharClass::Word); assert_eq!(char_class('_'), CharClass::Word); assert_eq!(char_class('.'), CharClass::Punctuation); assert_eq!(char_class(' '), CharClass::Whitespace); assert_eq!(char_class('\n'), CharClass::Eol); assert_eq!(long_class('.'), CharClass::Word); }
#[test] fn line_helpers() { let t = Rope::from("ab\n  cd\r\nx"); assert_eq!(line_end(&t,0), 2); assert_eq!(line_end(&t,1), 7); assert_eq!(line_end(&t,2), 10); assert_eq!(first_non_ws(&t,1), 5); assert_eq!(last_line(&t), 2); assert_eq!(last_line(&Rope::from("a\nb\n")), 1); }
```

- [ ] **Step 2:** Run `cargo test selection text`. Expected: FAIL.
- [ ] **Step 3:** Implement. Add `pub mod selection; pub mod text;` to `core/mod.rs`.
- [ ] **Step 4:** Run `cargo test` and clippy. Expected: PASS.
- [ ] **Step 5:** Commit the plan file together with this task: `git add -A && git commit -m "feat: selection model and char classes"`. The message ends with the Co-Authored-By trailer.

### Task 2: ChangeSet

**Files:** Create `src/core/changeset.rs`. The tests are inline.

**Interfaces:**
- Consumes: `Range` and `Selection` (Task 1).
- Produces:
  - `#[derive(Clone, Debug, PartialEq, Eq)] pub enum Operation { Retain(usize), Delete(usize), Insert(String) }`. All counts are in chars.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum Assoc { Before, After }`.
  - `#[derive(Clone, Debug, PartialEq, Eq, Default)] pub struct ChangeSet { ops: Vec<Operation>, len: usize, len_after: usize }`.
  - `ChangeSet::new(len)` is the identity.
  - `ChangeSet::from_changes(len, changes: impl IntoIterator<Item = (usize, usize, Option<String>)>) -> ChangeSet`. Changes are `(from, to, replacement)`, sorted and non-overlapping. Debug-assert that, and adjacent ops are merged.
  - `len()`, `len_after()`, `ops()`, `is_identity()`.
  - `apply(&self, text: &mut Rope)`. Panics in debug builds if `text.len_chars() != len`.
  - `invert(&self, original: &Rope) -> ChangeSet`.
  - `compose(self, other: ChangeSet) -> ChangeSet`. Requires `self.len_after == other.len`.
  - `map_pos(&self, pos, assoc) -> usize`. For a position at an insertion point, `Before` stays before the insert and `After` moves past it. A position inside a deleted span maps to the start of the deletion.
  - `map_selection(&self, sel: &Selection) -> Selection`. It maps `anchor` and `head`: the end that is the range's `from()` uses `Assoc::After` when the range is collapsed, otherwise `Before` for `from()` and `After` for `to()`. The result is then normalized.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test] fn apply_insert_delete() { let mut t = Rope::from("hello world"); let cs = ChangeSet::from_changes(11, [(0,5,Some("bye".into())), (6,6,Some("big ".into()))]); cs.apply(&mut t); assert_eq!(t.to_string(), "bye big world"); assert_eq!(cs.len_after(), 13); }
#[test] fn invert_roundtrips() { let orig = Rope::from("abc\ndef"); let cs = ChangeSet::from_changes(7, [(1,2,None), (4,4,Some("XY".into()))]); let mut t = orig.clone(); cs.apply(&mut t); cs.invert(&orig).apply(&mut t); assert_eq!(t, orig); }
#[test] fn compose_equals_sequential() { let mut a = Rope::from("abcdef"); let mut b = a.clone(); let c1 = ChangeSet::from_changes(6, [(1,3,Some("Z".into()))]); let c2 = ChangeSet::from_changes(5, [(4,5,None), (0,0,Some(">".into()))]); c1.apply(&mut a); c2.apply(&mut a); c1.compose(c2).apply(&mut b); assert_eq!(a, b); }
#[test] fn map_pos_assoc() { let cs = ChangeSet::from_changes(5, [(2,2,Some("xx".into()))]); assert_eq!(cs.map_pos(2, Assoc::Before), 2); assert_eq!(cs.map_pos(2, Assoc::After), 4); assert_eq!(cs.map_pos(4, Assoc::Before), 6); }
#[test] fn map_pos_inside_deletion() { let cs = ChangeSet::from_changes(10, [(2,6,None)]); assert_eq!(cs.map_pos(4, Assoc::After), 2); assert_eq!(cs.map_pos(8, Assoc::After), 4); }
#[test] fn map_selection_through_insert_before() { let cs = ChangeSet::from_changes(10, [(0,0,Some("abc".into()))]); let s = cs.map_selection(&Selection::single(Range::new(4,6))); assert_eq!(s.primary(), Range::new(7,9)); }
#[test] fn multibyte_chars_counted_as_chars() { let mut t = Rope::from("ä界x"); ChangeSet::from_changes(3, [(1,2,None)]).apply(&mut t); assert_eq!(t.to_string(), "äx"); }
```

- [ ] **Step 2:** Run `cargo test changeset`. Expected: FAIL.
- [ ] **Step 3:** Implement. Use `Rope::insert` and `Rope::remove` while walking the ops, with a running position.
- [ ] **Step 4:** Run `cargo test changeset` and clippy. Expected: PASS.
- [ ] **Step 5:** Commit `feat: changeset with invert, compose, position mapping`.

### Task 3: Undo tree

**Files:** Create `src/core/history.rs`. The tests are inline.

**Interfaces:**
- Consumes: `ChangeSet` and `Selection`.
- Produces:
  - `pub struct History` (private fields: `revisions: Vec<Revision>`, `current: usize`).
  - `struct Revision { parent: usize, last_child: Option<usize>, changes: ChangeSet, inversion: ChangeSet, selection_before: Selection, selection_after: Selection }`. Revision 0 is the root and holds empty changesets.
  - `History::new() -> History`. Revision 0's selections are `Selection::single(Range::new(0,0))`.
  - `commit(&mut self, changes, inversion, selection_before, selection_after)`. Appends a child of `current`, sets the parent's `last_child`, and moves `current` to the new revision.
  - `current(&self) -> usize`.
  - `undo(&mut self) -> Option<(ChangeSet, Selection)>`. Returns the current revision's inversion and `selection_before`, then moves to the parent. Returns None at the root.
  - `redo(&mut self) -> Option<(ChangeSet, Selection)>`. Returns `last_child`'s changes and `selection_after`, then moves to it.
  - `earlier(&mut self, n) -> Option<(ChangeSet, Selection)>` and `later(&mut self, n) -> Option<(ChangeSet, Selection)>`. The target is `current ∓ n` in revision-index (chronological) order, clamped to `[0, len-1]`. Walk up from `current` to the lowest common ancestor, composing inversions, then down to the target, composing changes. Return one composed ChangeSet plus the selection of the last step taken: `selection_before` if the last step was an undo, `selection_after` if it was a redo. Return None when the target equals `current`.

- [ ] **Step 1: Write the failing tests.** The helper `edit(h, rope, from, to, text)` builds a ChangeSet, applies it, and commits with its inversion.

```rust
#[test] fn undo_redo_linear() { /* "a" → "ab" → "abc" */ let (cs, _) = h.undo().unwrap(); cs.apply(&mut t); assert_eq!(t.to_string(), "ab"); let (cs, _) = h.redo().unwrap(); cs.apply(&mut t); assert_eq!(t.to_string(), "abc"); assert!(h.redo().is_none()); }
#[test] fn undo_at_root_is_none() { assert!(History::new().undo().is_none()); }
#[test] fn branch_redo_follows_last_child() { /* "x"; edit→"xA"(rev1); undo; edit→"xB"(rev2) */ undo_apply(&mut h,&mut t); assert_eq!(t.to_string(), "x"); redo_apply(&mut h,&mut t); assert_eq!(t.to_string(), "xB"); }
#[test] fn earlier_later_cross_branches() { /* same tree, current=rev2 ("xB") */ let (cs,_) = h.earlier(1).unwrap(); cs.apply(&mut t); assert_eq!(t.to_string(), "xA"); assert_eq!(h.current(), 1); let (cs,_) = h.later(1).unwrap(); cs.apply(&mut t); assert_eq!(t.to_string(), "xB"); assert!(h.later(5).is_none()); }
#[test] fn undo_restores_selection_before() { /* commit with selection_before = (3,4) */ assert_eq!(h.undo().unwrap().1.primary(), Range::new(3,4)); }
```

- [ ] **Step 2:** Run `cargo test history`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test history` and clippy. Expected: PASS.
- [ ] **Step 5:** Commit `feat: undo tree with earlier/later`.

### Task 4: Editable Buffer and Registers

**Files:** Modify `src/core/buffer.rs`. Create `src/core/registers.rs`. Tests are inline.

**Interfaces:**
- Consumes: `ChangeSet`, `History`, `Selection`, `WindowId`.
- Produces in `buffer.rs`:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum LineEnding { Lf, Crlf }` with `as_str()`.
  - New `Buffer` fields:
    - `line_ending: LineEnding`: detected at open from the first line ending in the file; defaults to `Lf`.
    - Private `history: History`.
    - Private `saved: usize`: the revision at the last load or write.
    - Private `pending: Option<Pending>`, where `struct Pending { owner: WindowId, changes: ChangeSet, inversion: ChangeSet, before: Selection, after: Selection }`.
  - `#[derive(thiserror::Error, Debug)] pub enum WriteError { #[error("no file name")] NoPath, #[error(transparent)] Io(#[from] std::io::Error) }`
  - Methods:
    - `modified(&self) -> bool`: `pending.is_some() || history.current() != saved`.
    - `display_name(&self) -> String`: the file name, or `"[scratch]"`.
    - `edit(&mut self, changes: ChangeSet, before: &Selection, after: &Selection, group: Option<WindowId>)`:
      1. Computes the inversion against the current text and applies `changes`.
      2. If `group == Some(w)` and `pending.owner == w`, composes into the pending group: `changes = pending.changes.compose(new)`, `inversion = new_inv.compose(pending.inversion)`, and `after` is updated.
      3. Otherwise it first calls `commit_pending()`. Then, if `group` is `Some(w)`, it starts a new `Pending` owned by `w`. If `group` is `None`, it commits directly to history.
    - `commit_pending(&mut self)`.
    - `undo(&mut self)`, `redo(&mut self)`, `earlier(&mut self, n)`, `later(&mut self, n)`, each returning `Option<(ChangeSet, Selection)>`. Each one first commits pending, then applies the history step to the text. It returns the changeset it applied (callers use it to map other panes' selections) and the selection to set. A return of None means there is nothing to undo or redo.
    - `write(&mut self, path: Option<&Path>) -> Result<(usize, usize), WriteError>`:
      - Returns `(lines, bytes)`.
      - If `path` is Some, it becomes `self.path`.
      - With no path at all, it fails with `NoPath`.
      - Commits pending first.
      - Writes atomically: create `<dir>/.<file name>.neo-<pid>.tmp`, write the bytes, `sync_all`, copy the existing file's permission bits if the file exists, then `rename` over the target.
      - On any error, removes the temp file and leaves `saved` unchanged.
      - On success, sets `saved = history.current()`.
      - `lines` is `text.len_lines()` minus 1 when the text ends with a line ending.
- Produces in `registers.rs`:
  - `#[derive(Default)] pub struct Registers { map: HashMap<char, Vec<String>> }`
  - `set(&mut self, name: char, values: Vec<String>) -> Result<(), char>`
  - `get(&self, name: char) -> Option<&[String]>`
  - Valid names are `'"'`, `'a'..='z'`, `'_'` and `'/'`. Any other name gives `Err(name)`. `'_'` set is a no-op, and `get('_')` returns None.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn detects_crlf() { /* file "a\r\nb" */ assert_eq!(buf.line_ending, LineEnding::Crlf); }
#[test] fn edit_marks_modified_and_undo_clears() { b.edit(cs, &sel, &sel, None); assert!(b.modified()); b.undo().unwrap(); assert!(!b.modified()); }
#[test] fn insert_group_is_one_revision() { /* edit "a" then "b" with group Some(w1) */ assert!(b.modified()); b.commit_pending(); b.undo(); assert_eq!(b.text.to_string(), ""); }
#[test] fn other_window_edit_flushes_group() { /* w1 groups "a"; w2 edits "Z" at end with None */ b.undo(); assert_eq!(b.text.to_string(), "a"); b.undo(); assert_eq!(b.text.to_string(), ""); }
#[test] fn write_preserves_crlf_and_clears_modified() { /* open "a\r\nb\r\n", insert "x" at 0, write */ assert_eq!(fs::read(&p).unwrap(), b"xa\r\nb\r\n"); assert!(!b.modified()); }
#[test] fn write_failure_keeps_original() { /* file in dir, chmod dir 0o500, edit, write → Err */ assert!(b.write(None).is_err()); assert_eq!(fs::read(&p).unwrap(), original); assert!(b.modified()); /* restore 0o700 for tempdir cleanup */ }
#[test] fn write_scratch_needs_path() { assert!(matches!(Buffer::scratch(id).write(None), Err(WriteError::NoPath))); }
#[test] fn write_reports_lines_and_bytes() { /* "ab\ncd\n" */ assert_eq!(b.write(Some(&p)).unwrap(), (2, 6)); }
#[test] fn write_keeps_permissions() { /* existing file 0o640 */ assert_eq!(mode(&p) & 0o777, 0o640); }
#[test] fn registers_rules() { let mut r = Registers::default(); r.set('a', vec!["x".into()]).unwrap(); assert_eq!(r.get('a').unwrap(), ["x"]); r.set('_', vec!["y".into()]).unwrap(); assert!(r.get('_').is_none()); assert_eq!(r.set('!', vec![]), Err('!')); }
```

- [ ] **Step 2:** Run `cargo test buffer registers`. Expected: FAIL.
- [ ] **Step 3:** Implement. Add `pub mod registers;`.
- [ ] **Step 4:** Run `cargo test` and clippy. Expected: PASS.
- [ ] **Step 5:** Commit `feat: editable buffers with undo groups, atomic write, registers`.

### Task 5: Motions and search

**Files:** Create `src/core/motion.rs` and `src/core/search.rs`. Run `cargo add regex`. Tests are inline.

**Interfaces:**
- Consumes: `Range`, `Selection`, `text::*`.
- Produces in `motion.rs`:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum FindKind { To, Till }`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum Motion { CharLeft, CharRight, LineUp, LineDown, NextWordStart, PrevWordStart, NextWordEnd, NextLongWordStart, PrevLongWordStart, NextLongWordEnd, Find { ch: char, kind: FindKind, forward: bool }, FileStart, FileEnd, LineStart, LineEnd, FirstNonWhitespace }`
  - `pub fn apply_motion(text: &Rope, sel: &Selection, motion: Motion, count: usize, extend: bool) -> Selection`. It applies the motion to every range, repeating it `count` times (`count >= 1`). `FileStart` is the exception: given a count `n` it goes to line `n-1`, otherwise to 0.

Rules (pinned). Let `len = len_chars` and `c = range.cursor()`:
- `CharLeft`/`CharRight` move `c` by ±1 within `[line_start, line_end]` of c's line, so the cursor may sit on the line-ending position. They return `range.put_cursor(new, len, extend)`.
- `LineUp`/`LineDown` keep the char column `c - line_start`, clamped to `[0, line_end - line_start]`. The target line is clamped to `[0, last_line]`.
- **Word motions** produce a new range, not a `put_cursor`, when `!extend`. When `extend`, they keep the anchor and set the head to the computed head. The word class is `char_class`; the long variants use `long_class`. The algorithms (verbatim):
  - `NextWordStart`:
    1. `pos = c`.
    2. If `pos + 1 < len` and the class at `pos + 1` is `Eol`, set `pos` to the first index after the run of Eol chars starting at `pos + 1`.
    3. Otherwise, if `pos + 1 < len` and `class(pos) != class(pos+1)`, set `pos += 1`.
    4. If `pos >= len`, return the range unchanged.
    5. `start = pos`. Advance over chars whose class equals `class(start)`, stopping at Eol. Then advance over `Whitespace`. `end` is the resulting index.
    6. The result is `Range(start, end)`.
  - `NextWordEnd`:
    1. `pos = c`. If `pos + 1 < len` and `class(pos) != class(pos+1)`, set `pos += 1`.
    2. `start = pos`. Advance over `Whitespace` and `Eol`. Then advance over chars of the class found there.
    3. The result is `Range(start, end)`.
  - `PrevWordStart`:
    1. `pos = c`. If `pos > 0` and `class(pos-1) != class(pos)`, set `pos -= 1`.
    2. `anchor = pos + 1`.
    3. Move left over `Whitespace` and `Eol`, then left over chars of the class reached.
    4. `head` is the first index of that run. The result is `Range(anchor, head)`.
- `Find{ch, kind, forward}` searches only c's line, starting after c (forward) or before c (backward). The count-th occurrence becomes the target `t`. If there is none, the range is unchanged. When `!extend`:
  - forward `To` gives `Range(c, t+1)`;
  - forward `Till` gives `Range(c, t)`, or `Range(c, c+1)` when `t == c+1`;
  - backward `To` gives `Range(c+1, t)`;
  - backward `Till` gives `Range(c+1, t+1)`.

  When `extend`, use `put_cursor` on the target char: `t` for `To`, `t∓1` for `Till`.
- `FileStart` targets `line_start(n)`. `FileEnd` targets `line_start(last_line)`. `LineStart` targets `line_start`. `LineEnd` targets `line_end - 1` when the line is non-empty, otherwise `line_start`. `FirstNonWhitespace` targets `first_non_ws`. All of these use `put_cursor(target, len, extend)`.

- Produces in `search.rs`: `pub fn find(text: &Rope, pattern: &str, from: usize, forward: bool) -> Result<Option<(Range, bool)>, regex::Error>`.
  - Returns the match range (char indices, `Range::new(start, end)`) and `wrapped`.
  - Forward: the first match starting at a char index greater than `from`, otherwise wrap to the first match in the buffer.
  - Backward: the last match starting before `from`, otherwise wrap to the last match.
  - Empty matches are skipped.
  - Runs `regex::Regex` over `text.to_string()` and converts byte offsets to char indices.

- [ ] **Step 1: Write failing tests** (`s(a,h)` = `Selection::single(Range::new(a,h))`, `m(text, sel, motion)` = `apply_motion(.., 1, false)`).

```rust
#[test] fn w_sequence() { let t = Rope::from("foo bar baz"); assert_eq!(m(&t,&s(0,1),NextWordStart).primary(), Range::new(0,4)); assert_eq!(m(&t,&s(0,4),NextWordStart).primary(), Range::new(4,8)); assert_eq!(m(&t,&s(4,8),NextWordStart).primary(), Range::new(8,11)); }
#[test] fn w_punct_and_lines_and_ws() { let t = Rope::from("foo.bar"); assert_eq!(m(&t,&s(0,1),NextWordStart).primary(), Range::new(0,3)); assert_eq!(m(&t,&s(0,3),NextWordStart).primary(), Range::new(3,4)); let t2 = Rope::from("ab\ncd"); assert_eq!(m(&t2,&s(0,1),NextWordStart).primary(), Range::new(0,2)); assert_eq!(m(&t2,&s(0,2),NextWordStart).primary(), Range::new(3,5)); assert_eq!(m(&Rope::from("a  b"),&s(1,2),NextWordStart).primary(), Range::new(1,3)); }
#[test] fn e_and_b() { let t = Rope::from("foo bar baz"); assert_eq!(m(&t,&s(0,1),NextWordEnd).primary(), Range::new(0,3)); assert_eq!(m(&t,&s(0,3),NextWordEnd).primary(), Range::new(3,7)); assert_eq!(m(&t,&s(8,9),PrevWordStart).primary(), Range::new(8,4)); assert_eq!(m(&t,&s(8,4),PrevWordStart).primary(), Range::new(4,0)); }
#[test] fn long_word() { assert_eq!(m(&Rope::from("foo.bar baz"),&s(0,1),NextLongWordStart).primary(), Range::new(0,8)); }
#[test] fn extend_keeps_anchor() { let t = Rope::from("foo bar baz"); assert_eq!(apply_motion(&t,&s(0,4),NextWordStart,1,true).primary(), Range::new(0,8)); }
#[test] fn count_repeats() { assert_eq!(apply_motion(&Rope::from("a b c d"),&s(0,1),NextWordStart,3,false).primary(), Range::new(4,6)); }
#[test] fn hjkl_clamp_within_lines() { let t = Rope::from("abcd\nxy\n"); assert_eq!(m(&t,&s(3,4),LineDown).primary(), Range::new(7,8)); assert_eq!(m(&t,&s(7,8),CharRight).primary(), Range::new(7,8)); assert_eq!(m(&t,&s(5,6),CharLeft).primary(), Range::new(5,6)); assert_eq!(m(&t,&s(5,6),LineDown).primary(), Range::new(5,6)); }
#[test] fn find_to_till() { let t = Rope::from("a,b,c\nx,"); let f = |k, fw, sel| m(&t, &sel, Find{ch:',', kind:k, forward:fw}).primary(); assert_eq!(f(FindKind::To,true,s(0,1)), Range::new(0,2)); assert_eq!(f(FindKind::Till,true,s(0,1)), Range::new(0,1)); assert_eq!(f(FindKind::To,true,s(4,5)), Range::new(4,5)); assert_eq!(f(FindKind::To,false,s(4,5)), Range::new(5,3)); }
#[test] fn goto_motions() { let t = Rope::from("  ab\ncd\n"); assert_eq!(m(&t,&s(6,7),FileStart).primary(), Range::new(0,1)); assert_eq!(m(&t,&s(0,1),FileEnd).primary(), Range::new(5,6)); assert_eq!(m(&t,&s(0,1),LineEnd).primary(), Range::new(3,4)); assert_eq!(m(&t,&s(3,4),FirstNonWhitespace).primary(), Range::new(2,3)); assert_eq!(apply_motion(&t,&s(0,1),FileStart,2,false).primary(), Range::new(5,6)); }
#[test] fn motions_on_empty_and_eof() { let e = Rope::new(); for mo in [CharLeft, CharRight, LineUp, LineDown, NextWordStart, PrevWordStart, NextWordEnd, FileEnd, LineEnd] { assert_eq!(m(&e,&s(0,0),mo).primary(), Range::new(0,0)); } let t = Rope::from("ab"); assert_eq!(m(&t,&s(2,2),CharLeft).primary(), Range::new(1,2)); assert_eq!(m(&t,&s(1,2),CharRight).primary(), Range::new(2,2)); assert_eq!(m(&t,&s(1,2),NextWordStart).primary(), Range::new(1,2)); }
#[test] fn search_forward_backward_wrap() { let t = Rope::from("x ab ab"); assert_eq!(find(&t,"ab",0,true).unwrap(), Some((Range::new(2,4), false))); assert_eq!(find(&t,"ab",5,true).unwrap(), Some((Range::new(2,4), true))); assert_eq!(find(&t,"ab",5,false).unwrap(), Some((Range::new(2,4), false))); assert_eq!(find(&t,"zz",0,true).unwrap(), None); assert!(find(&t,"(",0,true).is_err()); }
#[test] fn search_multibyte_char_offsets() { assert_eq!(find(&Rope::from("ä界 ab"),"ab",0,true).unwrap().unwrap().0, Range::new(3,5)); }
```

- [ ] **Step 2:** Run `cargo test motion search`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test` and clippy. Expected: PASS.
- [ ] **Step 5:** Commit `feat: helix motions and regex search`.

### Task 6: Edit builders

**Files:** Create `src/core/edit.rs`. Tests are inline.

**Interfaces:**
- Consumes: `ChangeSet`, `Selection`, `Range`, `text::*`, and `LineEnding`.
- Produces pure functions. Each returns `(ChangeSet, Selection)`, where the Selection is the post-edit selection in post-edit coordinates. Insert-mode selections are collapsed ranges ("gaps").
  - `insert_text(text, sel, s: &str)`: inserts `s` at each gap. Gaps move to after the inserted text.
  - `insert_newline(text, sel, le: LineEnding)`: inserts `le` followed by the indent. The indent is the leading whitespace of the gap's line, truncated to the gap's column when the gap lies inside it.
  - `delete_backward(text, sel)`: deletes the char before each gap, or both chars when the two before it are `"\r\n"`. A gap at 0 is a no-op.
  - `delete_forward(text, sel)`: deletes the char at each gap (or the `"\r\n"` pair). A gap at len is a no-op.
  - `delete_selection(text, sel) -> (ChangeSet, Selection)`: deletes every range. The result is `Range::point(deletion start)` in new coordinates, normalized.
  - `delete_selection_to_gaps(text, sel)`: the same deletion, but the result is collapsed gaps at the deletion starts. Used for `c`.
  - `paste(text, sel, values: &[String], before: bool, count: usize)`:
    - Range `i` uses `values[min(i, values.len()-1)]` repeated `count` times.
    - If the value ends with `'\n'`, it is inserted at `line_start(line_of(to()-1) + 1)` (or len) when `!before`, and at `line_start(line_of(from()))` when `before`.
    - Otherwise it is inserted at `to()` when `!before` and at `from()` when `before`.
    - The new selection covers each inserted text, forward.
  - `replace(text, sel, ch)`: replaces every non-line-ending char inside each range with `ch`. The selection is unchanged.
  - `indent(text, sel)`: inserts `"    "` at the start of every distinct non-empty line touched by any range.
  - `unindent(text, sel)`: on each such line, removes up to 4 leading spaces, or else 1 leading tab.
  - `open_line(text, sel, below: bool, le)`:
    - The indent is the leading whitespace of the cursor's line.
    - For `below`, inserts `le + indent` at `line_end` and puts the gap after it.
    - For `!below`, inserts `indent + le` at `line_start` and puts the gap at `line_start + indent_len`.
  - `select_line(text, sel, count) -> Selection`. Pure, with no changeset. For each range:
    - `start = line_start(line_of(from()))` and `end = line_start(line_of(cursor()) + count)`, or len if past the end.
    - If the range already equals `(start, end)`, extend `end` by `count` more lines.
    - The result is forward.
  - `copy_selection_below(text, sel) -> Selection`. Pure.
    - The primary range is copied to the next line at the same columns. Columns are clamped to the line, and the copy is skipped if there is no next line.
    - The copy becomes primary.
  - `gaps_at(sel, pos_of: impl Fn(Range) -> usize) -> Selection`: a helper that collapses each range to a gap at `pos_of(range)`.
  - `gaps_to_points(text, sel) -> Selection`: maps gap `g` to `Range::point(g, len)`. Used when leaving insert mode.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn insert_at_multiple_gaps() { let t = Rope::from("ab\ncd"); let (cs, s) = insert_text(&t, &gaps(&[1,4]), "X"); assert_eq!(apply(&t,&cs), "aXb\ncXd"); assert_eq!(s.ranges(), &[Range::new(2,2), Range::new(6,6)]); }
#[test] fn newline_copies_indent() { let t = Rope::from("    ab"); let (cs, s) = insert_newline(&t, &gaps(&[6]), LineEnding::Lf); assert_eq!(apply(&t,&cs), "    ab\n    "); assert_eq!(s.primary(), Range::new(11,11)); let (cs2,_) = insert_newline(&t, &gaps(&[2]), LineEnding::Crlf); assert_eq!(apply(&t,&cs2), "  \r\n    ab"); }
#[test] fn backspace_crlf_and_zero() { let t = Rope::from("a\r\nb"); assert_eq!(apply(&t, &delete_backward(&t,&gaps(&[3])).0), "ab"); assert!(delete_backward(&t,&gaps(&[0])).0.is_identity()); }
#[test] fn delete_selection_points() { let t = Rope::from("hello world"); let (cs, s) = delete_selection(&t, &sel(&[(0,6)])); assert_eq!(apply(&t,&cs), "world"); assert_eq!(s.primary(), Range::new(0,1)); }
#[test] fn paste_linewise_and_charwise() { let t = Rope::from("ab\ncd\n"); assert_eq!(apply(&t, &paste(&t,&sel(&[(0,1)]),&["X\n".into()],false,1).0), "ab\nX\ncd\n"); assert_eq!(apply(&t, &paste(&t,&sel(&[(0,1)]),&["X".into()],false,2).0), "aXXb\ncd\n"); assert_eq!(apply(&t, &paste(&t,&sel(&[(3,4)]),&["Y".into()],true,1).0), "ab\nYcd\n"); }
#[test] fn paste_pairs_values_with_ranges() { let t = Rope::from("a b"); let (cs,_) = paste(&t,&sel(&[(0,1),(2,3)]),&["1".into(),"2".into()],false,1); assert_eq!(apply(&t,&cs), "a1 b2"); }
#[test] fn replace_skips_newlines() { let t = Rope::from("ab\ncd"); assert_eq!(apply(&t, &replace(&t,&sel(&[(1,4)]),'x').0), "ax\nxd"); }
#[test] fn indent_unindent() { let t = Rope::from("a\n\n\tb"); let (cs,_) = indent(&t,&sel(&[(0,5)])); assert_eq!(apply(&t,&cs), "    a\n\n    \tb"); let u = Rope::from("      a\n\tb"); assert_eq!(apply(&u, &unindent(&u,&sel(&[(0,10)])).0), "  a\nb"); }
#[test] fn open_line_below_above() { let t = Rope::from("  ab\ncd"); let (cs,s) = open_line(&t,&sel(&[(2,3)]),true,LineEnding::Lf); assert_eq!(apply(&t,&cs), "  ab\n  \ncd"); assert_eq!(s.primary(), Range::new(7,7)); let (cs2,s2) = open_line(&t,&sel(&[(2,3)]),false,LineEnding::Lf); assert_eq!(apply(&t,&cs2), "  \n  ab\ncd"); assert_eq!(s2.primary(), Range::new(2,2)); }
#[test] fn x_selects_and_extends_lines() { let t = Rope::from("ab\ncd\nef"); let s1 = select_line(&t,&sel(&[(1,2)]),1); assert_eq!(s1.primary(), Range::new(0,3)); assert_eq!(select_line(&t,&s1,1).primary(), Range::new(0,6)); assert_eq!(select_line(&t,&sel(&[(7,8)]),1).primary(), Range::new(6,8)); }
#[test] fn copy_below_clamps() { let t = Rope::from("abcd\nx\n"); let s = copy_selection_below(&t,&sel(&[(2,3)])); assert_eq!(s.ranges().len(), 2); assert_eq!(s.primary(), Range::new(6,7)); }
#[test] fn edits_at_boundaries() { let e = Rope::new(); assert!(delete_selection(&e,&sel(&[(0,0)])).0.is_identity()); assert!(delete_forward(&e,&gaps(&[0])).0.is_identity()); let t = Rope::from("ab"); let (cs,s) = delete_selection(&t,&sel(&[(1,2)])); assert_eq!(apply(&t,&cs), "a"); assert_eq!(s.primary(), Range::new(1,1)); assert_eq!(apply(&e, &insert_text(&e,&gaps(&[0]),"z").0), "z"); }
```

- [ ] **Step 2:** Run `cargo test edit`. Expected: FAIL.
- [ ] **Step 3:** Implement. Build every edit through `ChangeSet::from_changes`, and compute the selection by mapping or by explicit arithmetic.
- [ ] **Step 4:** Run `cargo test` and clippy. Expected: PASS.
- [ ] **Step 5:** Commit `feat: pure edit builders`.

### Task 7: Session editing integration

**Files:**
- Create `src/core/mode.rs` and `src/core/visual.rs`.
- Modify `src/core/session.rs`, `src/core/action.rs`, and `src/render/grid.rs`. In `grid.rs`, `put_line` delegates to `visual::layout_line` and `TAB_WIDTH` moves to `visual`.
- Tests are inline in `action.rs` and `visual.rs`. The existing grid tests must keep passing.

**Interfaces:**
- Consumes: Tasks 1-6. From Plan 1: `Session`, `Window`, `Pane`, `Layout::rects`, and `Session::apply`.
- Produces in `mode.rs`:
  - `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum Mode { #[default] Normal, Insert, Extend }`
- Produces in `visual.rs`:
  - `pub const TAB_WIDTH: usize = 4;`
  - `#[derive(Clone, Debug, PartialEq, Eq)] pub struct Glyph { pub char_start: usize, pub char_end: usize, pub col: usize, pub width: usize, pub symbol: String }`
  - `pub fn layout_line(line: &str) -> Vec<Glyph>`
    - Works over graphemes. Char indices are relative to the line, and the line excludes its line ending.
    - A tab becomes one glyph whose width runs to the next multiple of `TAB_WIDTH` and whose symbol is that many spaces.
    - Control characters and zero-width graphemes become `"�"` with width 1. These are the same rules Plan 1 uses.
  - `pub fn char_col(line: &str, char_idx: usize) -> usize` returns the `col` of the glyph containing `char_idx`. If `char_idx` is at or past the end, it returns the column after the last glyph.
- Produces in `session.rs`:
  - `Pane` gains `pub selection: Selection` and `pub hscroll: usize`. A new pane starts at `Range::point(0, len)`. `SplitPane` copies `selection` and `hscroll`. `open_file` resets the selection to `point(0)`, and `hscroll` and `scroll` to 0.
  - `Window` gains `pub mode: Mode` and `pub message: Option<Message>`.
  - `#[derive(Clone, Debug, PartialEq, Eq)] pub struct Message { pub text: String, pub error: bool }`
  - `Session` gains `registers: Registers`, exposed through `pub fn registers(&self) -> &Registers`.
  - `pub fn set_message(&mut self, w, text: impl Into<String>, error: bool)`
  - `pub(crate) fn edit(&mut self, w, changes: ChangeSet, after: Selection, group: Option<WindowId>)`
    1. Applies the edit to the focused pane's buffer through `Buffer::edit`.
    2. Sets the focused pane's selection to `after`.
    3. For every other pane showing that buffer, sets its selection to `changes.map_selection(..).clamp(len)` and clamps its scroll to `last_line`.
  - `pub(crate) fn ensure_cursor_visible(&mut self, w)`
    - Operates on the focused pane only.
    - `so = min(SCROLLOFF, (h-1)/2)`. Choose `scroll` so that the primary cursor's line lies in `[scroll+so, scroll+h-1-so]`, then clamp it to `[0, last_line]`.
    - `hscroll`: let `col = char_col(...)` of the cursor. If `col < hscroll`, set `hscroll = col`. If `col >= hscroll + width`, set `hscroll = col + 1 - width`.
    - In Insert mode the cursor is the gap head. Otherwise it is `cursor()`.
  - `pub const SCROLLOFF: usize = 5;`
- Produces in `action.rs`:
  - Add these variants to `Action`, with `#[serde(rename_all = "snake_case")]` on the enum:
    - `Move(Motion)`
    - `EnterInsert(InsertPos)`, `OpenLine { below: bool }`, `ExitInsert`, `ToggleExtend`
    - `InsertChar(char)`, `InsertNewline`, `InsertTab`, `DeleteBackward`, `DeleteForward`
    - `Delete`, `Change`, `Yank`, `Paste { before: bool }`, `Replace(char)`, `Indent`, `Unindent`
    - `Undo`, `Redo`, `Earlier(usize)`, `Later(usize)`
    - `SelectAll`, `SelectLine`, `CollapseSelection`, `FlipSelection`, `KeepPrimary`, `RemovePrimary`, `CopySelectionBelow`
    - `Search { pattern: String, forward: bool }`, `SearchNext`, `SearchPrev`, `SearchSelection`
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum InsertPos { Before, After, LineStart, LineEnd }`
  - `ActionError` gains `#[error("{0}")] Failed(String)`.
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Ctx { pub count: usize, pub register: char }` with `Default` = `{ count: 1, register: '"' }`.
  - `pub fn apply_with(&mut self, w, action, ctx: Ctx) -> Result<(), ActionError>`. The existing `apply(w, a)` becomes `apply_with(w, a, Ctx::default())`. When the window still exists afterwards, it calls `ensure_cursor_visible(w)`.

Semantics (pinned):
- `Move(m)`:
  - In Normal and Extend modes it uses `apply_motion(text, sel, m, count, mode == Extend)`.
  - In Insert mode, each gap `g` becomes `Range::point(g)`, the motion is applied with `extend = false`, and each result collapses to a gap at `cursor()`.
- `EnterInsert(p)`:
  - The new gaps are: `Before` → `from()`, `After` → `to()`, `LineStart` → `first_non_ws`, `LineEnd` → `line_end`.
  - Sets the mode to Insert.
- `OpenLine` runs `open_line` with `group = Some(w)`, then switches to Insert.
- `ExitInsert`:
  1. Calls the buffer's `commit_pending()`, but only if `w` owns the pending group.
  2. Runs `gaps_to_points`.
  3. Switches to Normal.
- `ToggleExtend` toggles between Normal and Extend.
- The insert-mode edits (`InsertChar`, `InsertNewline`, `InsertTab` (inserts `"\t"`), `DeleteBackward`, `DeleteForward`) all edit with `group = Some(w)`.
- `Delete` and `Yank`:
  - Both first set the register `ctx.register` to the range texts, in order. If the name is invalid, they fail with `invalid register: <c>`.
  - `Delete` then runs `delete_selection` with `group = None`.
- `Change`:
  1. Yanks.
  2. Runs `delete_selection_to_gaps` with `group = Some(w)`.
  3. Switches to Insert.

  The result is that one Change plus the typing that follows it forms a single undo step.
- `Paste` takes its values from `ctx.register`. If the register is empty or missing, it fails with `register is empty`.
- `Replace`, `Indent` and `Unindent` edit with `group = None`. `Indent` and `Unindent` repeat `count` times.
- `Undo` and `Redo` run `count` times. `Earlier(n)` and `Later(n)` step `n * count`.
  - Each step goes through `Buffer::undo/redo/earlier/later`. The returned ChangeSet is applied to the other panes' selections, as `edit` does, and the returned Selection becomes the focused pane's selection.
  - When the history has nothing to step to, set an info message instead: `already at oldest change` / `already at newest change`.
- `SelectAll` selects `Range(0, len)`. `SelectLine` runs `select_line(count)`. `CollapseSelection` maps each range to `point(cursor())`. `FlipSelection` flips each range. `KeepPrimary` and `RemovePrimary` use the selection's `keep_primary` and `remove`. `CopySelectionBelow` runs `copy_selection_below`.
- `Search { pattern, forward }`: sets register `'/'` to `pattern`, then searches once in that direction.
- `SearchNext` and `SearchPrev` use register `'/'`.
  - If the register is missing, fail with `pattern not found`.
  - Search with `find`. For `SearchNext` start from the primary `cursor()`. For `SearchPrev` start from the primary `from()`.
  - If there is no match, fail with `pattern not found`.
  - On a match, Extend mode pushes the match as the new primary range; otherwise the match replaces the selection.
  - If the search wrapped, set the info message `search wrapped`.
  - A regex error fails with `invalid pattern: <e>`.
- `SearchSelection` sets register `'/'` to `regex::escape(primary text)`. It does not move the selection.
- `ScrollLines(n)` changes `scroll` and then clamps the primary cursor into the visible band with `put_cursor`.
- `ScrollHalfPage` moves both `scroll` and the cursor by `±max(1, h/2)` lines, the cursor via `Move(LineDown/LineUp)` with that count.

- [ ] **Step 1: Write failing tests.** The fixture extends Plan 1's `action.rs` `Fx` with these helpers:
- `do_(a)`: `apply(w, a).unwrap()`
- `do_err(a)`: `apply(w, a).unwrap_err()`
- accessors `text()`, `sel()`, `mode()`, `message()`, `focused_pane()`, `selection_of(pane)`

```rust
#[test] fn layout_and_char_col() { let g = layout_line("\tä界x"); assert_eq!(g.iter().map(|g| (g.col, g.width)).collect::<Vec<_>>(), vec![(0,4),(4,1),(5,2),(7,1)]); assert_eq!(char_col("\tä界x", 3), 7); assert_eq!(char_col("ab", 2), 2); }
#[test] fn insert_session_is_one_undo_step() { do_(EnterInsert(InsertPos::Before)); do_(InsertChar('a')); do_(InsertChar('b')); do_(ExitInsert); assert_eq!(text(), "ab"); assert_eq!(mode(), Mode::Normal); do_(Undo); assert_eq!(text(), ""); }
#[test] fn change_plus_typing_one_step() { /* file "foo bar" */ do_(Move(Motion::NextWordStart)); do_(Change); do_(InsertChar('X')); do_(ExitInsert); assert_eq!(text(), "Xbar"); do_(Undo); assert_eq!(text(), "foo bar"); }
#[test] fn yank_named_register_and_paste() { /* "ab" sel (0,1) */ apply_with(w, Yank, Ctx{count:1, register:'a'}); apply_with(w, Paste{before:false}, Ctx{count:1, register:'a'}); assert_eq!(text(), "aab"); assert_eq!(registers().get('a').unwrap(), ["a"]); }
#[test] fn paste_empty_register_fails() { assert!(matches!(apply_with(w, Paste{before:false}, Ctx{count:1, register:'q'}), Err(ActionError::Failed(m)) if m == "register is empty")); }
#[test] fn extend_mode_motion_extends() { do_(ToggleExtend); do_(Move(Motion::NextWordStart)); do_(Move(Motion::NextWordStart)); assert_eq!(sel().primary(), Range::new(0,8)); }
#[test] fn concurrent_edit_maps_other_pane() { /* "hello world"; split; pane B selects (6,11); focus A (insert at 0 "XY") */ assert_eq!(selection_of(pane_b), Range::new(8,13)); }
#[test] fn concurrent_insert_groups_stay_separate() { /* window 1 in insert typing in buffer; window 2 (same space, same file) Delete at end; w1 ExitInsert; w1 Undo removes only its own typing */ }
#[test] fn search_next_wraps_with_message() { /* "ab x ab", cursor at 5 */ do_(Search{pattern:"ab".into(), forward:true}); assert_eq!(sel().primary(), Range::new(0,2)); assert_eq!(message().unwrap().text, "search wrapped"); }
#[test] fn invalid_search_pattern() { assert!(matches!(do_err(Search{pattern:"(".into(), forward:true}), ActionError::Failed(m) if m.starts_with("invalid pattern: "))); }
#[test] fn undo_at_oldest_sets_message() { do_(Undo); assert_eq!(message().unwrap().text, "already at oldest change"); }
#[test] fn scroll_follows_cursor() { /* 100-line file, window 80x20 */ apply_with(w, Move(Motion::LineDown), Ctx{count:30, register:'"'}); let p = focused_pane(); assert!(p.scroll <= 30 && 30 <= p.scroll + 19 - 5); }
#[test] fn hscroll_follows_cursor() { /* window 10x5, line of 40 'a' */ do_(Move(Motion::LineEnd)); assert_eq!(focused_pane().hscroll, 30); do_(Move(Motion::LineStart)); assert_eq!(focused_pane().hscroll, 0); }
#[test] fn split_copies_selection() { /* select (2,4); SplitPane */ assert_eq!(sel().primary(), Range::new(2,4)); }
```
For `concurrent_insert_groups_stay_separate`, write the concrete assertions on the text after each step: after w1 types "ab" at 0 in "xyz" and w2 deletes "z", w1 Undo must yield "xy".

- [ ] **Step 2:** Run `cargo test action visual grid`. Expected: the new tests FAIL.
- [ ] **Step 3:** Implement the changes. Update Plan 1's `action.rs` tests if needed: `scroll_clamps` now also moves the cursor, so keep its scroll assertions.
- [ ] **Step 4:** Run `cargo test` and clippy. Expected: PASS.
- [ ] **Step 5:** Commit `feat: session editing actions, modes, scroll follow`.

### Task 8: Lifecycle safety and writing

**Files:** Modify `src/core/action.rs`, `src/core/session.rs`, and `src/server/keys.rs` (only to update variant names). Tests are inline.

**Interfaces:**
- Consumes: Task 7, and `Buffer::write`, `modified` and `display_name` from Task 4.
- Produces:
  - `Action` variants change to `ClosePane { force: bool }`, `CloseWindow { force: bool }`, `CloseSpace { force: bool }` and `QuitSession { force: bool }`.
  - New variants: `Detach`, `Write { path: Option<PathBuf> }`, `WriteQuit { force: bool }`.
  - `pub(crate) fn unsaved_lost_by(&self, closing: Closing) -> Vec<BufferId>` with `pub(crate) enum Closing { Pane(WindowId, PaneId), Window(WindowId), Space(SpaceId), Session }`. Rules (pinned):
    - `Session`: every modified buffer.
    - `Space(s)`: every modified buffer in `s.buffers` that is not in any other space's `buffers`.
    - `Window(w)`: if `w` is the last window of its space, apply the `Space` rule. Otherwise, take the modified pathless buffers shown only by panes of `w`.
    - `Pane(w, p)`: if `p` is the last pane of `w`, apply the `Window` rule. Otherwise, take `p`'s buffer if it is modified, pathless, and shown by no other pane.
  - The closing actions call `unsaved_lost_by` first, unless `force` is set. If the result is non-empty they fail with `unsaved changes: <names>; add ! to override`, where `<names>` are the `display_name`s joined with `", "`.
  - `close_window` now also drops pathless buffers that no remaining pane shows, removing them from the arena and from every space's `buffers`. This is the Plan 1 carry-over.
  - `Detach` calls `self.detach(w)`.
  - `Write { path }`:
    1. A relative path is resolved against the window's space root with `paths::normalize_path`.
    2. If another buffer already has that path, fail with `buffer already open: <path>`.
    3. Otherwise call `Buffer::write`. On success, set the info message `written "<name>" <L>L <B>B`. On error, fail with `Failed(e.to_string())`.
  - `WriteQuit { force }` runs `Write { path: None }`, then `ClosePane { force }`.
  - `server/keys.rs` keeps compiling by using `force: false`. The file is deleted in Task 11.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn dirty_close_refused_unless_forced() { /* file f.txt modified in window 1 */ assert!(matches!(do_err(QuitSession{force:false}), ActionError::Failed(m) if m == "unsaved changes: f.txt; add ! to override")); assert!(!s.is_finished()); do_(QuitSession{force:true}); assert!(s.is_finished()); }
#[test] fn close_space_from_second_window_refused() { /* w1 modified f.txt; w2 same space */ assert!(s.apply(w2, CloseSpace{force:false}).is_err()); assert!(s.window(w1).is_some()); }
#[test] fn closing_one_of_two_panes_on_modified_file_allowed() { /* split, modify, ClosePane */ assert!(s.apply(w, ClosePane{force:false}).is_ok()); }
#[test] fn closing_last_pane_with_modified_file_refused() { assert!(s.apply(w, ClosePane{force:false}).is_err()); assert!(s.window(w).is_some()); }
#[test] fn modified_scratch_counts_as_unsaved() { /* type into scratch, close window that is not last in space */ assert!(matches!(s.apply(w2, CloseWindow{force:false}), Err(ActionError::Failed(m)) if m.contains("[scratch]"))); }
#[test] fn scratch_dropped_on_window_close() { let scratch = focused_buffer(w2); s.apply(w2, CloseWindow{force:false}).unwrap(); assert!(s.buffer(scratch).is_none()); assert!(s.spaces().all(|sp| !sp.buffers.contains(&scratch))); }
#[test] fn detach_keeps_window() { do_(Detach); assert!(!s.window(w).unwrap().is_attached()); }
#[test] fn write_message_and_relative_path() { /* scratch with "hi\n"; Write{path: Some("out.txt")} */ assert_eq!(fs::read_to_string(root.join("out.txt")).unwrap(), "hi\n"); assert_eq!(message().unwrap().text, "written \"out.txt\" 1L 3B"); }
#[test] fn write_to_path_of_other_buffer_refused() { /* buffer A has path a.txt; scratch Write{Some("a.txt")} */ assert!(matches!(do_err(Write{path:Some("a.txt".into())}), ActionError::Failed(m) if m.starts_with("buffer already open: "))); }
#[test] fn write_quit_closes_after_save() { do_(WriteQuit{force:false}); assert!(s.window(w).is_none()); }
```

- [ ] **Step 2:** Run `cargo test action`. Expected: FAIL.
- [ ] **Step 3:** Implement, and update existing tests that use the old variants.
- [ ] **Step 4:** Run `cargo test` and clippy. Expected: PASS.
- [ ] **Step 5:** Commit `feat: unsaved-change protection, write, detach`.

### Task 9: Input layer: keymap, prompt, typed commands

**Files:** Create `src/core/keymap.rs`, `src/core/prompt.rs`, `src/core/typed.rs` and `src/core/input.rs`. Modify `src/core/session.rs` (adds Window fields) and `src/core/action.rs` (adds the `OpenPrompt` variant). Tests go inline.

**Interfaces:**
- Consumes: `Key`, `KeyCode`, `Modifiers` (from Plan 1), plus `Action`, `Ctx`, `Mode` and `Motion`.
- Produces in `prompt.rs`:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum PromptKind { Command, Search { forward: bool } }`
  - `#[derive(Clone, Debug, PartialEq, Eq)] pub struct Prompt { pub kind: PromptKind, pub line: String, pub cursor: usize }` (`cursor` counts chars)
  - `pub enum PromptEvent { Pending, Submit(String), Cancel }`
  - `Prompt::new(kind)`
  - `prefix(&self) -> char`: `':'`, `'/'` or `'?'`
  - `handle(&mut self, key: Key) -> PromptEvent`:
    - A printable char (no ctrl or alt) is inserted at the cursor.
    - `Backspace` deletes before the cursor. On an empty line it returns `Cancel`.
    - `Delete`, `Left`, `Right`, `Home` and `End` edit or move as usual.
    - `ctrl-u` clears the line.
    - `Enter` returns `Submit(line)`. `Esc` returns `Cancel`.
- Produces in `keymap.rs`:
  - `#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub enum CharAction { Find { kind: FindKind, forward: bool }, Replace, SelectRegister }`
  - `#[derive(Clone, Debug)] pub enum Binding { Action(Action), Prefix(Keymap), Char(CharAction) }`
  - `#[derive(Clone, Debug, Default)] pub struct Keymap { map: HashMap<Key, Binding> }` with these methods:
    - `bind(&mut self, keys: &[Key], b: Binding)`, which creates prefixes as needed
    - `get(&self, key: &Key) -> Option<&Binding>`
  - `#[derive(Clone, Debug, Default)] pub struct KeyState { pub pending: Vec<Key>, pub count: Option<usize>, pub register: Option<char>, pub awaiting: Option<CharAction> }`
  - `pub fn default_keymap(mode: Mode) -> Keymap`. Normal and Extend use the same table; Extend adds `Esc` → `ToggleExtend`. The table (pinned):
    - **Motions:**
      - `h`/`Left` → CharLeft, `l`/`Right` → CharRight, `j`/`Down` → LineDown, `k`/`Up` → LineUp
      - `w`/`b`/`e` → NextWordStart / PrevWordStart / NextWordEnd
      - `W`/`B`/`E` → the Long variants
      - `Home` → LineStart, `End` → LineEnd
      - `g` then `g`/`e`/`h`/`l`/`s` → FileStart / FileEnd / LineStart / LineEnd / FirstNonWhitespace
      - `f`/`t`/`F`/`T` → `Char(Find{To|Till, forward: true|false})`
    - **Mode changes:**
      - `i`/`a`/`I`/`A` → `EnterInsert(Before / After / LineStart / LineEnd)`
      - `o`/`O` → `OpenLine{below: true / false}`
      - `v` → ToggleExtend
    - **Selection:**
      - `x` → SelectLine, `%` → SelectAll, `;` → CollapseSelection
      - `alt-;` → FlipSelection, `,` → KeepPrimary, `alt-,` → RemovePrimary, `C` → CopySelectionBelow
    - **Edits:**
      - `d`/`c`/`y` → Delete / Change / Yank
      - `p`/`P` → `Paste{before: false / true}`
      - `r` → `Char(Replace)`
      - `>`/`<` → Indent / Unindent
    - **History and registers:**
      - `u`/`U` → Undo / Redo
      - `alt-u`/`alt-U` → `Earlier(1)` / `Later(1)`
      - `"` → `Char(SelectRegister)`
    - **Search and prompts:**
      - `/` and `?` → `OpenPrompt(Search{forward: true / false})`
      - `n`/`N`/`*` → SearchNext / SearchPrev / SearchSelection
      - `:` → `OpenPrompt(Command)`
    - **Scrolling and windows:**
      - `ctrl-d`/`ctrl-u` → `ScrollHalfPage{down: true / false}`
      - `ctrl-w` then `v`/`s` → `SplitPane(Row / Column)`
      - `ctrl-w` then `h`/`j`/`k`/`l` → FocusPane
      - `ctrl-w` then `q` → `ClosePane{force: false}`, `Q` → `CloseWindow{force: false}`, `X` → `CloseSpace{force: false}`, `Z` → `QuitSession{force: false}`

    The Insert table:
    - `Esc` → ExitInsert, `Enter` → InsertNewline, `Tab` → InsertTab
    - `Backspace` → DeleteBackward, `Delete` → DeleteForward
    - arrow keys, `Home` and `End` → the matching `Move`
- Produces in `session.rs`: `Window` gains `pub keys: KeyState` and `pub prompt: Option<Prompt>`. The session keeps the keymaps as `keymaps: [Keymap; 3]`, indexed by mode and built once in `Session::new`.
- `Action::OpenPrompt(PromptKind)` sets `window.prompt = Some(Prompt::new(kind))`.
- Produces in `typed.rs`: `pub fn parse(line: &str) -> Result<Vec<Action>, String>`.
  - The input is trimmed. The name runs up to the first whitespace and the arguments are the trimmed rest. A trailing `!` on the name sets `force`.
  - The table (pinned):
    - `w`/`write [path]` → `[Write{path}]`
    - `wq`/`x`/`write-quit` → `[WriteQuit{force}]`
    - `q`/`quit` → `[ClosePane{force}]`
    - `qa`/`quit-all`/`quit-session` → `[QuitSession{force}]`
    - `e`/`edit`/`o`/`open <path>` → `[OpenFile(path)]`. With no path, return `Err("missing path")`.
    - `sp`/`split`/`hsplit [path]` → `[SplitPane(Column)]`, plus `OpenFile` if a path is given
    - `vs`/`vsplit [path]` → `[SplitPane(Row)]`, plus `OpenFile` if a path is given
    - `close-space` → `[CloseSpace{force}]`
    - `detach` → `[Detach]`
    - `earlier`/`later [n]` → `[Earlier(n)]` / `[Later(n)]`. `n` defaults to 1. A bad number returns `Err("invalid count: <arg>")`.
  - An unknown name returns `Err("unknown command: <name>")`.
  - `OpenFile` paths are made absolute in `apply`, against the space root. That is the same rule as `Write`, so add it to `OpenFile` in this task.
- Produces in `input.rs`: `pub fn handle_key(&mut self, w: WindowId, key: Key)` on `Session`. The algorithm (pinned):
  1. If the window does not exist, return. Clear `message`.
  2. **Prompt open:** feed the key to `prompt.handle`.
     - `Cancel` sets the prompt to None.
     - `Submit(s)` sets the prompt to None, then:
       - For `Command`: `typed::parse(&s)`. Apply each resulting action in order and stop at the first error. An empty `s` does nothing.
       - For `Search{forward}`: if `s` is empty, use `SearchNext`/`SearchPrev`. Otherwise use `Search{pattern: s, forward}`.
  3. **`awaiting = Some(ca)`:** a char key with no ctrl or alt produces the action:
     - Find → `Move(Find{ch, ..})` with `count`
     - Replace → `Replace(ch)`
     - SelectRegister → sets `keys.register = Some(ch)`; reset the other state but keep the register

     Any other key cancels. Clear `awaiting`, and also `count`/`pending` unless the CharAction was SelectRegister.
  4. **Insert mode:** look the key up in the Insert keymap. If it is unbound and is a char with no ctrl or alt, use `InsertChar(c)`.
  5. **Normal/Extend:**
     - When `pending` is empty, `'1'..='9'`, or `'0'..='9'` once a count has started, accumulates into `count` (capped at 1_000_000). Return.
     - Otherwise push the key onto `pending` and walk the trie from the root:
       - `Prefix` → keep waiting.
       - `Char(ca)` → set `awaiting`.
       - `Action(a)` → `apply_with(w, a, Ctx{count: count.unwrap_or(1), register: register.unwrap_or('"')})`, then reset `KeyState`.
       - Not found → reset `KeyState` silently.
  6. Any `ActionError` becomes `set_message(w, e.to_string(), true)`.

- [ ] **Step 1: Write failing tests.** Drive keys with `k(s, w, "...")`, which feeds chars, plus helpers for special keys.

```rust
#[test] fn prompt_editing() { let mut p = Prompt::new(PromptKind::Command); for c in "wq".chars() { p.handle(Key::char(c)); } p.handle(key(KeyCode::Left)); p.handle(Key::char('x')); assert!(matches!(p.handle(key(KeyCode::Enter)), PromptEvent::Submit(l) if l == "wxq")); }
#[test] fn prompt_backspace_on_empty_cancels() { assert!(matches!(Prompt::new(PromptKind::Command).handle(key(KeyCode::Backspace)), PromptEvent::Cancel)); }
#[test] fn typed_table() { assert_eq!(parse("w").unwrap(), vec![Write{path:None}]); assert_eq!(parse("q!").unwrap(), vec![ClosePane{force:true}]); assert_eq!(parse("vs src/a.rs").unwrap(), vec![SplitPane(Axis::Row), OpenFile("src/a.rs".into())]); assert_eq!(parse("earlier 3").unwrap(), vec![Earlier(3)]); assert_eq!(parse("e").unwrap_err(), "missing path"); assert_eq!(parse("frob").unwrap_err(), "unknown command: frob"); }
#[test] fn count_and_motion() { /* "a b c d" */ k(&mut s, w, "3w"); assert_eq!(sel(&s,w).primary(), Range::new(4,6)); }
#[test] fn goto_prefix() { /* 3-line file */ k(&mut s, w, "ge"); assert_eq!(cursor_line(&s,w), 2); k(&mut s, w, "gg"); assert_eq!(cursor_line(&s,w), 0); }
#[test] fn find_char_awaits() { /* "a,b" */ k(&mut s, w, "f,"); assert_eq!(sel(&s,w).primary(), Range::new(0,2)); }
#[test] fn register_prefix_then_yank() { /* "ab" */ k(&mut s, w, "\"ay"); assert_eq!(s.registers().get('a').unwrap(), ["a"]); }
#[test] fn insert_typing_and_escape() { k(&mut s, w, "ihi"); press(&mut s, w, KeyCode::Esc); assert_eq!(text(&s,w), "hi"); assert_eq!(mode(&s,w), Mode::Normal); }
#[test] fn command_prompt_executes() { k(&mut s, w, ":vs"); press(&mut s, w, KeyCode::Enter); assert_eq!(panes(&s,w), 2); assert!(prompt(&s,w).is_none()); }
#[test] fn command_error_becomes_message() { k(&mut s, w, ":frob"); press(&mut s, w, KeyCode::Enter); assert_eq!(s.window(w).unwrap().message, Some(Message{text:"unknown command: frob".into(), error:true})); }
#[test] fn search_prompt_and_n() { /* "x ab ab" */ k(&mut s, w, "/ab"); press(&mut s, w, KeyCode::Enter); assert_eq!(sel(&s,w).primary(), Range::new(2,4)); k(&mut s, w, "n"); assert_eq!(sel(&s,w).primary(), Range::new(5,7)); }
#[test] fn unknown_key_resets_state() { k(&mut s, w, "g"); k(&mut s, w, "z"); k(&mut s, w, "w"); assert_eq!(sel(&s,w).primary(), Range::new(0,2)); /* "a b" */ }
#[test] fn message_cleared_by_next_key() { /* produce a message */ k(&mut s, w, "l"); assert!(s.window(w).unwrap().message.is_none()); }
#[test] fn ctrl_w_still_splits() { press_key(&mut s, w, Key::ctrl('w')); k(&mut s, w, "v"); assert_eq!(panes(&s,w), 2); }
```

- [ ] **Step 2:** Run `cargo test keymap prompt typed input`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test` and clippy. Expected: PASS.
- [ ] **Step 5:** Commit `feat: modal keymap, prompt, typed commands`.

### Task 10: Rendering selections, cursors and the overlay

**Files:** Create `src/render/style.rs`. Modify `src/render/grid.rs` and `src/render/mod.rs`. Tests are inline.

**Interfaces:**
- Consumes: `Pane.selection`, `Pane.hscroll`, `Window.mode`, `Window.prompt`, `Window.message`, and `visual::layout_line`/`char_col`.
- Produces:
  - In `style.rs`:
    - `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)] pub enum Color { #[default] Reset, Indexed(u8) }`
    - `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)] pub struct Style { pub fg: Color, pub bg: Color, pub reverse: bool, pub bold: bool }`
    - Constants `SELECTION_BG`, `ERROR_FG` and `CURSOR_STYLE` (`reverse: true`).
  - `Cell { symbol: String, style: Style }`.
  - `Grid::set_style(&mut self, x, y, style)`.
  - `Grid::put_line` gains a `style: Style` parameter, which keeps the code DRY. Update callers.
  - `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)] pub enum CursorShape { #[default] Block, Bar, Underline }`
  - `Frame` gains `pub cursor_shape: CursorShape`.

`render_window` rules (pinned):
- For each pane and each visible row, take `line = buffer.line(scroll + row)` and `glyphs = layout_line(&line)`. Draw the glyphs whose `col >= hscroll` at `x = rect.x + col - hscroll`, clipped to the rect width. A wide glyph cut by the left edge renders as spaces.
- A glyph gets `bg = SELECTION_BG` if any char in `[line_start + char_start, line_start + char_end)` lies inside a non-empty range of that pane's selection.
- **Cursor positions.** In Insert mode a range's cursor is its `head`; otherwise it is `cursor()`. A cursor lands on the glyph containing it. When the cursor is on a line ending or at EOF, it lands on the cell at `char_col(line, cursor - line_start)` on its line.
  - In the focused pane of this window, the primary cursor becomes `Frame.cursor`, as long as it is inside the rect.
  - All other cursors in all panes get `CURSOR_STYLE`.
- `cursor_shape` comes from this window's mode: Normal → Block, Insert → Bar, Extend → Underline.
- **Bottom-row overlay.** This applies only when `height >= 1`.
  - If a prompt is open, the row shows `prefix + line`. `Frame.cursor` is placed at `1 + char_col(line, cursor)`, clipped to the width, and `cursor_shape` becomes `Bar`.
  - Otherwise, if there is a message, the row shows its text, with `fg = ERROR_FG` when `error` is set.
  - The overlay first clears the whole row to blank default-styled cells.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn selection_aligns_with_wide_and_tab() { /* line "\tä界x", selection chars (2,3) i.e. "界", window 20x3 */ let f = frame(); for x in 5..7 { assert_eq!(f.grid.get(x,0).style.bg, SELECTION_BG); } assert_eq!(f.grid.get(4,0).style.bg, Color::Reset); assert_eq!(f.grid.get(7,0).style.bg, Color::Reset); }
#[test] fn cursor_shape_per_mode() { assert_eq!(frame().cursor_shape, CursorShape::Block); /* EnterInsert */ assert_eq!(frame().cursor_shape, CursorShape::Bar); /* ExitInsert; ToggleExtend */ assert_eq!(frame().cursor_shape, CursorShape::Underline); }
#[test] fn secondary_cursor_is_reverse_primary_is_terminal_cursor() { /* "ab\ncd", C (copy below) → primary on line 1 */ let f = frame(); assert_eq!(f.cursor, Some((0,1))); assert!(f.grid.get(0,0).style.reverse); }
#[test] fn unfocused_pane_cursor_is_reverse() { /* vsplit width 11: focused right pane; left pane cursor at (0,0) */ assert!(frame().grid.get(0,0).style.reverse); }
#[test] fn eof_virtual_cursor() { /* "ab", cursor at 2 (EOF) */ assert_eq!(frame().cursor, Some((2,0))); }
#[test] fn hscroll_renders_offset() { /* width 10, 40 'a' + "Z" at col 40, cursor on Z */ let f = frame(); assert_eq!(f.grid.lines()[0].trim_end().chars().last(), Some('Z')); }
#[test] fn prompt_overlay() { /* window 20x4, prompt ":wq" */ let f = frame(); assert!(f.grid.lines()[3].starts_with(":wq")); assert_eq!(f.cursor, Some((3,3))); assert_eq!(f.cursor_shape, CursorShape::Bar); }
#[test] fn error_message_overlay_styled() { /* message error "boom" */ let f = frame(); assert!(f.grid.lines()[3].starts_with("boom")); assert_eq!(f.grid.get(0,3).style.fg, ERROR_FG); }
```

- [ ] **Step 2:** Run `cargo test render`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test` and clippy. Expected: PASS. The Plan 1 render tests should still pass; adjust them only where `Cell` equality now includes the style.
- [ ] **Step 5:** Commit `feat: render selections, cursors, prompt and message overlay`.

### Task 11: Protocol v2 and server integration

**Files:** Modify `src/protocol.rs` and `src/server/mod.rs`. Delete `src/server/keys.rs`. Modify `tests/multiplexer.rs`.

**Interfaces:**
- Consumes: `Session::handle_key`, `set_message`, `Window::is_attached`, `Frame.cursor_shape`, and `CursorShape`.
- Produces:
  - `PROTOCOL_VERSION = 2`.
  - `ServerMsg::Draw { clear, cells, cursor, cursor_shape: CursorShape }`.
  - A test `wire_format_snapshot` that encodes these fixed messages with `postcard::to_stdvec` and asserts that the bytes equal committed literals:
    - `ClientMsg::Hello{cwd:"/p".into(), space:SpaceRequest::Auto, files:vec![], width:80, height:24}`
    - `ClientMsg::Key(Key::ctrl('w'))`
    - `ServerMsg::Draw{clear:true, cells:vec![CellUpdate{x:1,y:2,cell:Cell{symbol:"a".into(), style:Style{fg:Color::Indexed(1), ..Default::default()}}}], cursor:Some((3,4)), cursor_shape:CursorShape::Bar}`
    - `ServerMsg::Exit{error:None}`

    The implementer generates the literals once. The test carries the doc comment `/// If this fails, the wire format changed: bump PROTOCOL_VERSION and update these bytes.`
  - Server changes:
    - `ClientMsg::Key` calls `session.handle_key(w, key)`. The `keys` field and `translate` are removed.
    - Hello open errors call `session.set_message(w, format!("open {}: {e}", f.display()), true)` instead of `eprintln!`.
    - `reconcile` sends `Exit{error: None}` to, and drops, any client whose window exists but is not attached (from `:detach`). It does not call `detach` again.
    - `reconcile` stores `last_cursor_shape` and also sends a Draw when only the shape changes.

- [ ] **Step 1: Write failing tests.** In `tests/multiplexer.rs`, update the existing tests to the new behaviour: `j`/`k` now move the cursor and `ctrl-w` still works. Then add:

```rust
#[test] fn two_windows_edit_same_buffer() { /* c1 Hello files=[f.txt "abc"]; c2 Auto same proj, then c2 sends ":e f.txt\r" */ c1.send_keys("iX"); c1.send_key(esc()); let g = c2.expect_draw_until(|g| g.lines()[0].starts_with("Xabc")); }
#[test] fn detach_command_exits_client_keeps_window() { c1.send_keys(":vs\r"); c1.send_keys(":detach\r"); assert!(c1.recv_until_exit().is_ok()); let mut c2 = TestClient::connect(..Auto..); assert!(c2.expect_draw().lines()[0].contains('│')); }
#[test] fn write_command_saves_file() { /* f.txt "abc" */ c1.send_keys("iZ"); c1.send_key(esc()); c1.send_keys(":w\r"); wait_until(|| fs::read_to_string(&f).unwrap() == "Zabc"); }
#[test] fn quit_refused_with_unsaved_changes() { c1.send_keys("iZ"); c1.send_key(esc()); c1.send_key(Key::ctrl('w')); c1.send_keys("Z"); let g = c1.expect_draw_until(|g| g.lines()[23].starts_with("unsaved changes")); assert!(sock.exists()); }
```
`expect_draw_until(pred)` applies Draws to a local grid until `pred` holds, with a 5 s timeout. `send_keys` sends one `Key::char` per char, with `'\r'` mapped to `KeyCode::Enter`.

- [ ] **Step 2:** Run `cargo test --test multiplexer protocol`. Expected: FAIL.
- [ ] **Step 3:** Implement. Delete `src/server/keys.rs` and its `mod` line.
- [ ] **Step 4:** Run `cargo test` three times to confirm the tests are not flaky. Run clippy. Expected: PASS.
- [ ] **Step 5:** Commit `feat: protocol v2 with cursor shape; server uses modal input`.

### Task 12: Client painting

**Files:** Modify `src/client.rs`. Tests are inline. `tests/spawn.rs` must still pass.

**Interfaces:**
- Consumes: `ServerMsg::Draw` (v2), `Style`, `Color`, `CursorShape`.
- Produces:
  - `pub(crate) fn paint(out: &mut impl Write, cells: &[CellUpdate], clear: bool, cursor: Option<(u16,u16)>, shape: CursorShape) -> io::Result<()>`. Rules:
    - Track the current style and emit `SetAttribute(Reset)` plus fg/bg/reverse/bold only when the style changes between cells. `Color::Reset` maps to `crossterm Color::Reset`, and `Indexed(n)` maps to `AnsiValue(n)`.
    - Skip `MoveTo` when a cell immediately follows the previous one on the same row. Use `x == prev_x + prev_width`, where the width is 1, or 2 when the next cell's symbol is the `""` continuation.
    - After the cells, reset attributes, then emit `SetCursorStyle`: Block → `SteadyBlock`, Bar → `SteadyBar`, Underline → `SteadyUnderScore`. Then `MoveTo`+`Show`, or `Hide` when the cursor is None.
  - The main loop paints into a `BufWriter<StdoutLock>` and flushes once per Draw.
  - Terminal restore also emits `SetCursorStyle::DefaultUserShape`.
  - When the input thread's loop ends (read error or send failure), it calls `stream.shutdown(Shutdown::Both)` so the main loop sees EOF and exits. This is a Plan 1 carry-over.

- [ ] **Step 1: Write failing tests**

```rust
#[test] fn paint_emits_selection_bg_and_bar_cursor() { let mut out = Vec::new(); paint(&mut out, &[cell(0,0,"a", Style{bg: SELECTION_BG, ..Default::default()})], false, Some((1,0)), CursorShape::Bar).unwrap(); let s = String::from_utf8(out).unwrap(); assert!(s.contains("\x1b[48;5;238m")); assert!(s.contains("\x1b[6 q")); }
#[test] fn paint_skips_moveto_for_consecutive_cells() { let mut out = Vec::new(); paint(&mut out, &[cell(0,0,"a",Style::default()), cell(1,0,"b",Style::default())], false, None, CursorShape::Block).unwrap(); assert_eq!(String::from_utf8(out).unwrap().matches("\x1b[1;").count(), 1); }
#[test] fn paint_block_and_underline_shapes() { assert!(painted(CursorShape::Block).contains("\x1b[2 q")); assert!(painted(CursorShape::Underline).contains("\x1b[4 q")); }
```

- [ ] **Step 2:** Run `cargo test client`. Expected: FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** Run `cargo test`, clippy, and `cargo fmt --check`. Expected: PASS.
- [ ] **Step 5:** Commit `feat: styled client painting with cursor shapes`.

---

## Verification (end-to-end, after Task 12)

`cargo build`. Then drive the binary through ptys, using the same approach as Plan 1's verification script (`python3 -I` with a pty driver and a tiny screen emulator, in an isolated `XDG_RUNTIME_DIR`/`XDG_STATE_HOME`):
1. `neo f.txt` with "hello world". Check the following:
   - `w` selects "hello ".
   - `d` deletes it, leaving "world".
   - `u` brings it back.
   - `U` removes it again.
2. `ihey<Esc>` shows "hey…". `:w<Enter>` makes the file on disk match, and the bottom row shows `written "f.txt" …`.
3. A second terminal in the same project runs `:e f.txt`. Typing in terminal 1 shows up live in terminal 2.
4. `xd` in terminal 1, then `ctrl-w Z`: the session refuses with `unsaved changes: f.txt; add ! to override`. `:qa!` then quits, and the socket is removed.
5. Open a CRLF file, edit it and `:w`. Check that the bytes on disk are still CRLF.
6. A long line followed by `gl` scrolls horizontally, and the cursor is visible on its last char.
7. `/wor<Enter>` selects the match. `n` wraps and shows `search wrapped`.
8. `:detach` exits the client. A new `neo` restores the layout and the unsaved edits.

## Known omissions (deferred, intentional)
- Grapheme-aware motions (Plan 2 motions are char-based), sticky column on `j`/`k`, textobjects, regex `s`/`S`/`K` select, `alt-s` split, `J` join, case changes, macros, marks, jumplist: a later editing plan or Plan 5 (tree-sitter textobjects).
- System clipboard, uppercase append registers: Lua plugins (Plan 4).
- Reload from disk, or detecting external file changes before `:w`.
- Search highlights for all matches, and incremental search while typing (Plan 7's item-buffer incsearch).
- Options for tab width, indent unit and scrolloff (Plan 3). Themes and RGB colors (Plan 5).

