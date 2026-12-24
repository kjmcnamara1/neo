# neo Deferred Fixes (Plans 1–2) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:executing-plans (or subagent-driven-development) to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** close the gaps that Plans 1 and 2 deferred and Plan 3 left for a
"fixes" plan of their own (recorded in project memory). Each one is a
small, contained bug or missing test.

**Architecture:** no new subsystems. Every fix stays in the layer that
owns it: `server/mod.rs` for client writes, `core/buffer.rs` for saving
and the saved state, `core/session.rs`/`action.rs` for history and path
identity, and `render/mod.rs` for the prompt and selections.

**Tech Stack:** Rust, existing crates (`rustix` `fs` for fsync, chown
and xattrs).

## Context & Decisions

These items come from the Plans 1–2 follow-up list. Plan 6a already
fixed one of them (`char_class` vs `line_end`, by building ropey with
LF/CR/CRLF lines only).

1. **A stalled client is cut off after 5 s.** The writer's
   `WRITE_TIMEOUT` exists so that shutdown can't hang on a client that
   stopped reading. But it also disconnects a client suspended with
   `ctrl-z` while other terminals edit.
   - **Decision:** no write timeout while running. At shutdown, each
     writer gets 2 s in total to drain. After that the server shuts the
     socket down (through a clone kept in `Client`), which unblocks it.
2. **`:w` splits another window's insert session.** `Buffer::write`
   commits the pending insert group whoever owns it.
   - **Decision:** writing never commits. The saved state also records
     the buffer's `version` at the write.
   - While an insert group is pending, `modified()` compares versions.
     Otherwise it compares history revisions, as before.
   - When the group commits at the saved version, its revision becomes
     the saved one.
   - The writing window's own insert session isn't split either.
3. **Path identity misses symlinks.** The `:w <path>` "buffer already
   open" check compares normalized paths, so a symlink to another open
   buffer's file isn't caught. Opening a file through a symlink also
   makes a second buffer for the same file.
   - **Decision:** `Session::buffer_for_file(path)` matches the
     normalized path, else the canonical path (when the file exists).
     Both the `:w <path>` check and `load_buffer` use it.
4. **Saving isn't fully durable or faithful.**
   - **Decision:** after the rename, fsync the parent directory
     (errors ignored).
   - Copy the original's owner and group onto the temp file (`fchown`).
     `EPERM` is ignored, so the file becomes yours.
   - Copy its extended attributes (`listxattr` / `getxattr` /
     `fsetxattr`). Failures are ignored, as on filesystems without
     xattrs.
   - Follow symlinks by hand (`read_link`, up to 40 hops, relative
     links against their directory), so a **dangling** symlink's target
     is created and the link is kept, instead of being replaced by a
     regular file.
5. **Undo/Redo in Insert mode leaves a non-gap selection.** No default
   key reaches this, but Lua's `neo.action("undo")` does.
   - **Decision:** in Insert mode the restored selection becomes gaps at
     each range's cursor.
   - A counted undo/redo that runs out partway now says
     `already at oldest change` / `already at newest change`, as a
     count of 1 does.
6. **The prompt doesn't scroll horizontally.**
   - **Decision:** when the cursor's column is past the window's width,
     the prompt line is drawn from a column that keeps the cursor on
     the last cell. The label scrolls away with the text.
7. **Selection rendering is O(glyphs × ranges) per row.**
   - **Decision:** each row first collects the ranges that touch it,
     using binary search over the sorted ranges, then tests glyphs
     against only those.
8. **Thin test coverage:**
   - Insert-mode keys (`Enter` keeps indentation, `Backspace`/`Delete`
     at multiple cursors, arrows, `Home`/`End`).
   - `Earlier`/`Later` across branches.
   - `unsaved_lost_by`: the cross-space and shared-scratch branches.
   - Shape-only redraw (a mode change with no cell change still sends
     `Draw` with the new `cursor_shape`).
   - Client paint style transitions (`client.rs` emits attribute
     resets between differently styled cells).

## Global Constraints

- Every existing test stays green.
- Each fix comes with a test that fails without it.
- clippy and fmt are clean at every commit.

---

### Task 1: Client writes without a timeout; bounded shutdown

- [ ] `Client` keeps `ctl: UnixStream` (a clone). The writer gets no
      write timeout.
- [ ] `shutdown()` sends `Exit`, drops the senders, and waits until every
      writer finishes or `SHUTDOWN_GRACE` (2 s) passes. Then it calls
      `ctl.shutdown(Both)` on the rest and joins them.
- [ ] **Test** (`tests/multiplexer.rs`): a raw client sends `Hello` at
      1024×1024 and never reads. Another client changes the buffer until
      the socket fills, then quits the session. The server exits within
      5 s.
- [ ] Commit `fix: a stalled client isn't cut off; shutdown is bounded`.

### Task 2: Saving keeps others' insert sessions whole

- [ ] `Buffer`: `saved_version: Option<i32>`. `write` stops committing.
      `modified()` and `commit_pending` follow the decision.
- [ ] **Tests** (`buffer.rs`):
  - writing with a pending group owned by window A leaves it pending;
    the buffer isn't modified; more typing makes it modified; committing
    then makes one revision
  - undoing past the saved revision is modified, and redoing back is
    clean
- [ ] **Test** (`action.rs`): window 1 types; window 2 runs `:w`;
      window 1 keeps typing and exits Insert; one undo removes all of
      window 1's typing.
- [ ] Commit `fix: :w doesn't split another window's insert session`.

### Task 3: Path identity through symlinks

- [ ] `Session::buffer_for_file`, used by `load_buffer` and the
      `:w <path>` check.
- [ ] **Tests:**
  - opening `link -> real` while `real` is open reuses the buffer
  - `:w link` from another buffer is refused with `buffer already open`
- [ ] Commit `fix: a symlinked path is the same buffer`.

### Task 4: Durable, faithful saves

- [ ] fsync the parent dir; `fchown` the temp file; copy xattrs; follow
      symlinks by hand (dangling included).
- [ ] **Tests:**
  - writing through a dangling symlink creates its target and keeps the
    link
  - xattrs survive (`user.neo` set with `setxattr`; skipped when the
    filesystem refuses)
  - owner and group are kept (only checks that the uid/gid are
    unchanged for our own file)
- [ ] Commit `fix: saves fsync the directory and keep owner, xattrs and dangling links`.

### Task 5: Insert-mode undo and partial counted undo

- [ ] `step_history`: gaps in Insert mode; a message when a count runs
      out partway.
- [ ] **Tests:**
  - `neo.action('undo')` in Insert mode leaves gap selections
  - `5u` with 2 changes undoes both and shows the message
- [ ] Commit `fix: undo in Insert mode keeps gaps; partial counts say so`.

### Task 6: Prompt scrolling and faster selection rendering

- [ ] `render/mod.rs` changes as decided.
- [ ] **Tests:**
  - a 30-char command in a 20-column window shows its end with the
    cursor on the last cell
  - many selections (5,000 one-char ranges) render the same cells as
    before (correctness; no timing assertion)
- [ ] Commit `fix: the prompt scrolls; selections render per row`.

### Task 7: Coverage

- [ ] The tests listed in decision 8, with no code changes unless a test
      finds a bug.
- [ ] Commit `test: insert keys, time travel, unsaved checks, redraws, paint`.

### Task 8: Wrap up

- [ ] Update the project memory: the deferred list is closed (what's
      left, if anything).
- [ ] README limitations stay accurate (nothing here is user-visible
      apart from the prompt scrolling).
- [ ] `cargo test && cargo clippy --all-targets -- -D warnings && cargo fmt --check`.

## Known omissions

- A suspended client's backlog of draws queues in memory without bound
  until it resumes. Draws aren't coalesced.
- ACLs (`system.posix_acl_*`) are copied only as xattrs.
