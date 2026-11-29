# neo Plan 6b: LSP Editing Features Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans (or subagent-driven-development) to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** the language server features that change text or need a menu:
completion, signature help, rename, code actions, select references,
`workspace/applyEdit` and `:write-all`.

**Architecture:** This builds on Plan 6a's model
(`docs/superpowers/plans/2026-11-26-neo-lsp.md`). The pure LSP model in
`src/lsp/` stays I/O-free. Every new request is a `Pending` variant
whose reply handler lives in `src/lsp/session.rs` (or a sibling module
when it grows). Two new pieces of window UI arrive:

- a **menu** (`Window.menu`, `core/menu.rs`), a list with a selection,
  shared by completion (Insert mode) and code actions (Normal mode)
- a **signature popup** (`Window.signature`), which stays open while
  typing in Insert mode, unlike the hover popup

Edits from servers go through one `WorkspaceEdit` applier, which opens
files that aren't loaded yet as buffers without panes.

**Tech Stack:** Rust, with no new dependencies.

## Context & Decisions

The user asked for 6b right after 6a, overnight and unattended. The calls
below follow Helix, translated to neo's existing keys and model.

- **Keys:**
  - Normal and Extend: `space r` rename, `space a` code action,
    `space h` select references (Helix's `space h`).
  - Insert: `ctrl-x` triggers completion by hand (Helix).
  - **New action names:** `rename_symbol`, `code_action`,
    `select_references`, `completion`.
  - Menu keys aren't keymap bindings. While a menu is open, the menu sees
    each key first (see Menu).
- **Commands:** `:write-all` / `:wa` writes every modified buffer that has
  a path, without format on save. A failure stops the run and names the
  file. `:rename <name>` renames without the prompt.
- **Menu** (`core/menu.rs`):
  - `Menu { items: Vec<MenuItem { label, detail }>, selected: Option<usize>, source: MenuSource }`.
  - `MenuSource::Completion(CompletionState)` or
    `MenuSource::CodeActions(Vec<(ClientId, Value)>)`.
  - **Rendering:**
    - Up to 10 rows, below the primary cursor when they fit above the
      message line, else above it. The rows scroll to keep the
      selection visible.
    - Each row is ` label  detail `: labels are left-aligned and details
      right after the widest label. The menu is at most the window width,
      and labels and details are cut with `…`.
    - Styles are `Pmenu`, with `PmenuSel` for the selected row.
  - **Keys:**
    - `ctrl-n`, `down` and `tab` select the next row; `ctrl-p`, `up` and
      `shift-tab` the previous one. Selection wraps, and the first
      press with nothing selected picks the first (or the last) row.
    - `enter` and `ctrl-y` accept the selected row. With nothing
      selected, they close the menu and act as usual (`enter` inserts a
      newline).
    - `ctrl-e` closes the menu.
    - `esc` closes it and then acts as usual: it leaves Insert mode, and
      in Normal mode it only closes.
    - Any other key closes a code action menu, then acts. In a
      completion menu other keys act, and the completion logic decides
      whether the menu stays (below).
- **Completion:**
  - **Capabilities advertised:** `completion.completionItem.snippetSupport = false`,
    `insertReplaceSupport = true`, `labelDetailsSupport = true`,
    `contextSupport = true`.
  - **Triggers in Insert mode,** after the key's action ran:
    - Typing a server trigger character
      (`completionProvider.triggerCharacters`) requests with
      `triggerKind 2`.
    - Typing a word char (`char_class` Word) requests with
      `triggerKind 1`, when no menu is open and the word before the
      primary cursor is at least 2 chars long.
    - With a menu open, a word char or Backspace re-filters the items.
      If the list was `isIncomplete`, it also requests again
      (`triggerKind 3`).
    - Any other char, or a cursor left of the word start, closes the
      menu.
    - Any other action (movement, newline, tab, leaving Insert) closes
      the menu.
    - `ctrl-x` always requests.
  - **Client:** the first client of the buffer that supports
    `completionProvider`. Results from several servers aren't merged
    (an omission).
  - **Reply:** an array or a `CompletionList`. It is dropped unless the
    window is still in Insert mode on that buffer, and the word start
    before the primary cursor equals the word start at request time.
    An empty filtered list closes the menu.
  - **Filtering:** the prefix is the text from the word start to the
    cursor. An item's filter text is `filterText`, else `label`, matched
    case-insensitively.
    - Items whose filter text starts with the prefix come first, then
      items that contain the prefix as a subsequence. Others are hidden.
    - Within each group the order is `sortText`, else `label`.
    - The menu opens with nothing selected.
  - **Accept** (the selected item):
    - The edit replaces from `start` to `end` with `newText`, at every
      cursor, as one insert-group edit.
    - With a `textEdit` (`TextEdit`, or `InsertReplaceEdit` → its
      `insert` range), `start` is the range start, and `end` is the
      primary cursor plus however far the range ran past the
      request-time cursor.
    - With no `textEdit`, the edit replaces the word before the cursor
      with `insertText`, else `label`.
    - Other cursors use the same offsets around their own head.
    - `additionalTextEdits` go into the same change. If they overlap the
      main edits, they are dropped and the message says
      `completion: extra edits skipped`.
    - `insertTextFormat = 2` (snippet) is reduced to plain text:
      `$N` and `${N}` disappear, `${N:text}` becomes `text`,
      `${N|a,b|}` becomes `a`, and `\$`, `\}` and `\\` are unescaped.
      The cursor goes to `$0` if present, else to the end.
    - Each cursor ends after its inserted text (or at its `$0`).
  - **Row text:** `label` (with `labelDetails.detail` appended), and as
    detail the kind's short name (`fn`, `method`, `var`, `field`,
    `struct`, …), else `detail`.
- **Signature help:**
  - **Capabilities:** `signatureHelp.signatureInformation.parameterInformation.labelOffsetSupport = true`,
    `contextSupport = true`.
  - **Requests in Insert mode:** typing one of
    `signatureHelpProvider.triggerCharacters` or `retriggerCharacters`
    requests. While the popup is open, any inserted char or Backspace
    re-requests (`isRetrigger`).
  - **Reply:** `null` or no signatures closes the popup.
  - **Display:** `activeSignature`'s label, with `activeParameter`
    (signature-level, else top-level) in `PmenuSel` style. The parameter
    label is a string (its first occurrence in the label) or `[start,
    end]` UTF-16 offsets.
    - When the signature has documentation, a blank line and the
      documentation follow (markdown to lines, as hover).
  - **Lifetime:** the popup sits above the cursor (below when no room)
    and closes when Insert mode ends. Unlike hover, other keys don't
    close it. The hover popup takes precedence while both are open.
  - `Popup` gains `emphasis: Option<(usize, Range<usize>)>` (line, char
    range).
- **Rename:**
  - `space r` needs a server with `renameProvider`.
  - It opens a prompt (`PromptKind::Rename`, label `rename: `)
    prefilled with the word under the primary cursor. Submitting runs
    `Action::LspRename(name)`.
  - The request is `textDocument/rename` at the primary cursor, and the
    reply is a `WorkspaceEdit`.
  - `prepareRename` isn't used.
  - Message: `renamed in N files`, plus `; :wa to save` when an edited
    buffer isn't shown in any pane.
- **WorkspaceEdit** (`lsp/edit.rs`):
  - It takes `documentChanges` (TextDocumentEdit only; any create,
    rename or delete fails the whole edit) or `changes`.
  - Every document is converted before anything is applied. A failure
    applies nothing:
    - a non-file URI
    - an unreadable file
    - overlapping edits
    - a `version` that differs from the version sent for an open doc
  - Files not loaded are opened as buffers (`Session::load_buffer`),
    added to the window's space when there is one, and left modified.
  - Each buffer gets one `edit_buffer` change (one undo step per
    buffer).
  - **Advertised:** `workspace.applyEdit = true`, and
    `workspace.workspaceEdit = { documentChanges: true, resourceOperations: [] }`.
  - `workspace/applyEdit` from a server is applied (with that client's
    encoding) and answered `{ applied, failureReason }`.
- **Code actions:**
  - `space a` asks every running client of the buffer that supports
    `codeActionProvider`.
  - The request is `textDocument/codeAction` with the primary
    selection's range. Its context holds the buffer's diagnostics from
    that client that overlap the range (rebuilt as LSP diagnostics),
    plus `triggerKind 1`.
  - Replies collect per window under a round number.
    - The menu opens, or grows, as non-empty replies arrive.
    - When every reply is empty: `no code actions`.
    - A new `space a`, or closing the menu, abandons older replies.
  - **Rows:** the title, with the detail `kind` (when present) or the
    server name. The menu opens with the first row selected.
    `isPreferred` actions come first, and `disabled` ones are hidden.
  - **Accept:**
    - A `Command` (no `edit`, `command` a string) → `workspace/executeCommand`.
    - A `CodeAction` with neither `edit` nor `command`, when the server
      has `codeActionProvider.resolveProvider` → `codeAction/resolve`,
      then its result is applied.
    - Otherwise the `edit` is applied first, then the `command` is
      executed.
    - `executeCommand` replies are ignored, apart from errors.
  - **Advertised:** `codeAction.codeActionLiteralSupport.codeActionKind.valueSet`
    (the standard kinds), `isPreferredSupport`, `disabledSupport`,
    `dataSupport`, and `resolveSupport.properties = ["edit"]`.
- **Select references:**
  - `space h` sends `textDocument/documentHighlight` at the primary
    cursor.
  - The reply selects every range as one selection. The primary is the
    range containing the cursor, else the first.
  - Empty: `no references found`.
  - Stale (focused buffer, version or cursor changed): dropped.
- **Errors:**
  - `lsp: <name>: <what>: <message>` for error replies.
  - `rename: <error>` and `code action: <error>` for a failed
    `WorkspaceEdit`.

## Global Constraints

As in Plan 6a:

- `Session` does no I/O apart from buffer files.
- Tests feed `LspIn` and read the outbox (`src/lsp/tests.rs`, `lfx`).
- No real servers in `cargo test`.
- clippy and fmt are clean at every commit.

## File Structure

```
src/core/menu.rs          Menu, MenuItem, MenuSource, navigation
src/core/snippet.rs       snippet → plain text + cursor offset
src/lsp/edit.rs           WorkspaceEdit → per-buffer ChangeSets, apply
src/lsp/completion.rs     impl Session: triggers, filtering, accept
src/lsp/actions.rs        impl Session: code actions, rename, references, signature help
src/core/input.rs         menu keys first; LSP hooks after insert keys
src/render/mod.rs         menu and signature popup rendering
```

---

### Task 1: WorkspaceEdit, load_buffer, :write-all

- [ ] `Session::load_buffer(path, space: Option<SpaceId>) -> Result<BufferId, OpenError>`:
      returns the buffer of an already-open path, else opens the file
      with no pane.
- [ ] `lsp/edit.rs`: `workspace_changes(session, v, enc) -> Result<Vec<(PathBuf, Option<i32>, Value /*edits*/)>, String>`
      parses the edit, then `apply_workspace_edit(w: Option<WindowId>,
      client, v) -> Result<Applied { files, hidden }, String>`. The
      second converts everything first, then applies.
- [ ] `workspace/applyEdit` server request.
- [ ] Capabilities: `applyEdit`, `workspaceEdit`.
- [ ] `Action::WriteAll` (`:write-all`, `:wa`, `write_all`).
- [ ] **Tests:**
  - edits to an open and an unopened file both apply, and the unopened
    one becomes a hidden modified buffer
  - `documentChanges` with a matching version applies, and with a stale
    version applies nothing
  - a resource op fails the edit
  - overlapping edits fail it
  - `workspace/applyEdit` replies `applied`
  - `:wa` writes every modified file and reports the count
- [ ] Commit `feat: apply workspace edits; :write-all`.

### Task 2: Menu widget

- [ ] `core/menu.rs`: `Menu`, `select_next` / `select_prev` (wrapping,
      from `None`), and `MenuKey` handling that returns `Handled`,
      `Accept(usize)` or `PassThrough { close: bool }`.
- [ ] `Window.menu`. `input.rs` gives the menu each key first (Insert
      and Normal), as decided.
- [ ] `render/mod.rs`: `render_menu` as decided.
- [ ] **Tests:**
  - navigation wraps
  - enter with no selection passes through
  - rendering below and above
  - scrolling
  - cutting with `…`
- [ ] Commit `feat: menu widget`.

### Task 3: Completion

- [ ] `core/snippet.rs` with tests.
- [ ] `lsp/completion.rs`:
  - `Pending::Completion { w, buf, start, cursor }`
  - the trigger hooks (`lsp_after_insert(w, &Action)`, called by
    `insert_key` after the action)
  - filtering and accept
  - `Action::Complete` (`ctrl-x`)
- [ ] Capabilities advertised.
- [ ] **Tests:**
  - a trigger char requests with `triggerKind 2`
  - two word chars request, and one doesn't
  - the reply opens a menu filtered by what was typed since
  - typing re-filters; incomplete lists re-request
  - Backspace past the start closes the menu
  - a non-word char closes it
  - accept with a `textEdit` covering the typed prefix
  - accept with `insertText` at two cursors
  - `additionalTextEdits` land in one undo step
  - a snippet item is inserted as plain text with the cursor at `$0`
  - enter without a selection inserts a newline
  - esc closes the menu and leaves Insert
  - a stale reply is dropped
- [ ] Commit `feat: LSP completion`.

### Task 4: Signature help

- [ ] `Window.signature: Option<Popup>`; `Popup.emphasis`.
- [ ] `Pending::Signature { w, buf }`. The hooks live in
      `lsp_after_insert`, and `ExitInsert` closes the popup.
- [ ] Render: the signature popup with emphasis. Hover wins when both
      exist.
- [ ] **Tests:**
  - `(` requests
  - the reply shows the label with the active parameter emphasized
    (string label and offset label)
  - typing re-requests while open
  - `null` closes
  - Esc closes
  - rendering emphasis style
- [ ] Commit `feat: LSP signature help`.

### Task 5: Rename, code actions, select references

- [ ] `PromptKind::Rename` (label `rename: `), `Prompt` prefill,
      `Action::RenamePrompt` (`space r`), and `Action::LspRename(String)`
      (`:rename <name>`). `Pending::Rename { w }`.
- [ ] Code actions: `Action::CodeAction`, `Pending::CodeAction { w, gen }`,
      `Pending::ResolveAction { w }` and `Pending::ExecuteCommand { w }`,
      plus the per-window generation state in `Lsp`.
- [ ] `Action::SelectReferences`, `Pending::Highlight { w, buf, version, cursor }`.
- [ ] Capabilities advertised.
- [ ] **Tests:**
  - the rename prompt is prefilled; submitting sends `newName`; the
    reply edits two files with the message
  - no rename support gives an error
  - two servers' code actions merge into one menu, preferred first and
    disabled hidden
  - accepting an edit action applies it
  - accepting a command action sends `executeCommand`
  - an unresolved action is resolved first
  - all-empty replies give `no code actions`
  - select references makes the selections
  - an empty reply gives the message
- [ ] Commit `feat: LSP rename, code actions and select references`.

### Task 6: Docs and acceptance

- [ ] README:
  - keys, commands and action names
  - the Language servers section (completion, signature help, rename,
    code actions, references, `:wa`)
  - Limitations updated
- [ ] CLAUDE.md: the architecture notes for the menu, the signature
      popup and `lsp/edit.rs`; the roadmap (6b done).
- [ ] Known omissions checked.
- [ ] Manual acceptance against clangd and rust-analyzer with a throwaway
      protocol-level test (not committed):
  - completion accept
  - rename across two files
  - a code action
- [ ] `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`.
- [ ] Commit `docs: LSP editing features`.

## Known omissions

- ~~Completion from several servers isn't merged.~~ Done in the
  follow-ups (`2026-11-27-neo-followups.md`): every server is asked and
  the replies merge.
- ~~No `completionItem/resolve`.~~ Done in the follow-ups: the
  documentation shows beside the menu and resolves lazily
  (`documentation`/`detail` only, so `additionalTextEdits` still come
  eagerly).
- Snippets are flattened. There are no tab stops beyond `$0`.
- No idle-delay trigger: completion requests follow keystrokes directly.
- ~~`prepareRename` isn't used.~~ Done in the follow-ups. Resource
  operations (create, rename, delete file) in workspace edits aren't
  supported.
- Code action ranges come from the primary selection only.
  `codeAction/resolve` is used only when the action lacks both `edit`
  and `command`.
- `:wa` skips format on save.
- No picker: reference lists, workspace symbols and a diagnostics list
  still wait for Plan 7.
