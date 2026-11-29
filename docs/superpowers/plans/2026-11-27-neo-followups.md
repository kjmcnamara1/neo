# neo Follow-ups (Plans 2 and 6) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans. Steps use checkbox (`- [ ]`) syntax.

**Goal:** three small items from the "Known omissions" lists that need
no new design:

- `:reload` / `:reload-all` (Plan 2: "no reload when a file changes on
  disk")
- `=` range formatting (Plan 6a)
- cleaner hover text (Plan 6a: "markdown shown raw")

**Architecture:** Each item sits in the layer that owns it. Reload is a
`Buffer` operation, applied as an ordinary change, so undo, other panes,
diagnostics, the jumplist and LSP sync all follow. Range formatting
reuses 6a's formatting path. Hover cleanup is in `core/popup.rs`.

## Context & Decisions

- **`:reload` (`:reload!`).**
  - It re-reads the focused buffer's file. A modified buffer is refused
    (`unsaved changes: <name>; add ! to override`) unless forced.
  - The new text replaces the old as **one undoable change**. It is the
    minimal replacement between the common prefix and the common suffix
    (Helix diffs; one span is enough for selections to follow sensibly).
  - Afterwards the buffer is clean, and the line ending is re-detected.
  - A missing file is an error (`<name>: file not found`); the buffer is
    kept.
  - `:reload-all` (`:reload-all!`) reloads every buffer with a path in
    the session. Without `!`, modified buffers are skipped and named in
    the message (`reloaded N; skipped modified: a, b`).
  - There is no automatic reload on change (that needs a watcher; left
    out).
- **`=`:** `textDocument/rangeFormatting` for the primary selection,
  with Normal and Extend bindings and the action name
  `format_selections`.
  - More than one selection is an error (`format: one selection only`),
    as in Helix.
  - It needs `documentRangeFormattingProvider`. The reply is applied
    like `:format`'s (version-checked, one undo step).
- **Hover text:** `markdown_to_lines` also drops ATX heading markers
  (`### x` → `x`) and turns a line that is only `---`/`***`/`___` into a
  blank line. Backslash escapes of punctuation (`\_`, `\*`, …) are
  unescaped. Inline backticks and emphasis stay, because they still read
  fine as plain text.

## Tasks

### Task 1: `:reload`, `:reload-all`
- [ ] `Buffer::reload_text(&self) -> Result<Option<ChangeSet>, OpenError>`
      reads the file and returns the minimal change (`None` when equal).
      `Buffer::mark_saved()` makes the current revision the saved one.
- [ ] `Action::Reload { force }` and `Action::ReloadAll { force }`; typed
      commands `reload`/`reload!` and `reload-all`/`reload-all!`.
      **Not** to be confused with `:reload-config`.
- [ ] **Tests:**
  - an external change reloads, one undo restores, and the buffer is
    clean
  - a modified buffer is refused without `!`
  - another pane's selection is mapped
  - `:reload-all` skips modified buffers and names them
  - a missing file is an error
- [ ] Commit `feat: :reload and :reload-all`.

### Task 2: `=` range formatting
- [ ] `Action::FormatSelections`, `Pending::Format` reused,
      the capability advertised.
- [ ] **Tests:**
  - `=` sends the selection's range and applies the reply
  - two selections give an error
  - no support gives an error
- [ ] Commit `feat: = formats the selection through the language server`.

### Task 3: Hover text cleanup
- [ ] `markdown_to_lines` as decided, with tests.
- [ ] Commit `feat: hover drops markdown heading and rule markers`.

### Task 4: Completion documentation (added during execution)
- [ ] When a completion row is selected, its `detail` and `documentation`
      show in a box to the right of the menu (left when there's no room;
      hidden when neither side has 20 columns).
- [ ] Items without docs are resolved (`completionItem/resolve`) when the
      server offers it. The resolved item replaces the original, so
      accept uses it too.
- [ ] A reply for a row that is no longer selected is kept but not
      shown. `resolveSupport.properties = ["documentation", "detail"]`.
- [ ] **Tests:**
  - eager docs show on selection
  - lazy docs resolve, then show
  - a stale resolve doesn't show
  - render places the box beside the menu
- [ ] Commit `feat: completion items show their documentation`.

### Added during execution
- [x] Completions from every server, merged (`feat: completions from every
      server of the buffer, merged`).
- [x] A refreshed list keeps the picked row.
- [x] `prepareRename` and `window/showDocument`.
- [x] `j`/`k` keep their display column (Plan 2's "sticky column").
- [x] Randomized sync tests, which found and fixed the CRLF-edge and
      edit-ordering bugs.

### Task 5: Docs
- [ ] README: commands, keys, action names, limitations. Commit.

## Known omissions

- No file watcher or automatic reload.
- `=` with several selections isn't supported.
