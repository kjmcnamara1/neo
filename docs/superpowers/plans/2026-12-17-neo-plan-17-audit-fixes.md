# neo Plan 17: Audit Fixes (crashes, data loss, unbounded work)

**Goal:** close every finding of the 2026-12-16 whole-repo audit: nothing a
terminal pane prints or an untrusted folder contains can crash or run code
in the server, no save path can lose text, and no per-key or per-frame cost
grows with the whole file when nothing uses the result.

**Status:** done (2026-12-18). Deviations are listed at the end under
"Deviations"; A23 was measured and skipped (1.3 ms per wrapped frame after
an edit), and `tree-sitter-language` stays (tree-sitter 0.27 has no other
way to build a `Language` from a dlopen'd pointer).

**Method.** Every fix lands with a regression test that fails before it.
One commit per numbered item (`fix:`, `perf:`, `chore:`), a line under
`[Unreleased]` in `CHANGELOG.md` for each user-visible one. After each
phase: `mise run check` (fmt + clippy `-D warnings` + tests). No wire-type
change is planned, so `PROTOCOL_VERSION` stays; if one appears, bump it and
update `wire_format_snapshot`. Audit finding numbers (A1…A20) are the ones
in the report; the five small ones are A21–A25 (17.7).

Order is by cost of being wrong: 17.1 and 17.2 first and independently
shippable; 17.3–17.5 can follow in any order; 17.6 and 17.7 last.

## 17.1 Server crashes and code execution (A1, A2)

**17.1.1 Terminal scroll underflow (A1).** `src/term/screen.rs:504`
(`scroll_up`, margin branch): iterate `top..(bottom + 1).saturating_sub(n)`
and clamp `n` to the region height at the top of the function, so the
clear loop below (`bottom + 1 - n`) is also safe. Test in
`src/term_tests.rs`: feed `ESC[?69h ESC[2;10s ESC[1;1H ESC[9S` and a line
feed on a 1-row screen with margins on; assert no panic and a blank region.
Add a small deterministic fuzz test (fixed-seed LCG, 20k random CSI
sequences, 80x24) so a future index slip fails in `cargo test`.

**17.1.2 git runs repo config (A2).** `src/git.rs` `git()`: always pass
`-c core.fsmonitor=false`, and `--no-ext-diff --no-textconv` on diff calls.
The Lua callers (`runtime/lua/neo/gitsigns.lua`, `diffview.lua`) go through
`neo.system`; give them one shared argv prefix (`neo.git_argv(...)` in
`lua/ui.rs`, or a local `GIT` table in `neo/text.lua` if a Rust accessor is
heavier than the table) so the flag lives once. Test: a temp repo whose
`.git/config` sets `core.fsmonitor` to a command that touches a marker file;
`git::status` must leave the marker absent. Skip when `git` is missing.

## 17.2 Data loss (A3, A4, A5, A7, A8, A11, A19)

**17.2.1 Bad session file is kept (A3).** `Server::persist_to`
(`src/server/mod.rs:189`): on a parse error or a read error other than
`NotFound`, rename the file to `<name>.json.bad-<unix secs>` (same dir),
log the new path, and continue with an empty session. Test in
`tests/multiplexer.rs` style: write garbage, call `persist_to`, assert the
`.bad-*` file holds the garbage and the original path is absent.

**17.2.2 Unsaved hidden buffers are snapshotted (A4).** `Snapshot` gains
`#[serde(default)] hidden: Vec<HiddenSnap { path, unsaved }>` (JSON, so
no protocol bump). `snapshot()` (`core/persist.rs:79`) collects every
modified file buffer that no tiled pane of any window shows (panels,
tabs only). `restore` loads each as an unshown buffer through
`load_buffer` + `set_text_untracked`, marked modified, so it reappears in
the bufferline. Tests: edit A, show B, snapshot → restore → A is modified
with the edited text; a clean hidden buffer is not saved.

**17.2.3 Sudo write is staged (A5, A19).** `SudoOp::Write` in
`core/sudo.rs`:
- Reject non-UTF-8 paths up front: `path.to_str().ok_or("path is not
  UTF-8")?` (also on the open side, line 115).
- Move the temp file into a 0700 directory under the state dir (not
  `/tmp/neo-sudo-<pid>-<id>`), `create_new`.
- Replace `dd of=<target>` with: `dd of=<target>.neo-new`, then
  `chown --reference=<target>` / `chmod --reference=<target>` (skip both
  when the target doesn't exist yet), then `mv -f <target>.neo-new
  <target>`. On any failure `rm -f` the staged file. Keep the
  password-on-stdin-only rule: every step is one `sudo -S` call fed by the
  existing fake in `Session.sudo_cmd`.
- The timeout covers the password check separately from the copy
  (`SUDO_TIMEOUT` only around the verify step; the copy gets its own larger
  bound) so a slow prompt cannot kill `dd` mid-write.
Tests with the fake sudo: a failing `dd` leaves the original untouched; a
non-UTF-8 path is refused with no sudo call.

**17.2.4 Writable file in a read-only directory (A11).** `sudo::writable`
(`core/sudo.rs:32`): for an existing file also require `access(parent,
WRITE_OK)`, since `write_atomic` creates a temp file and renames. Then
`write_buffer` takes the sudo path, whose staged write needs 17.2.3 to be
safe. Test with a 0555 temp dir (skip when running as root).

**17.2.5 Plugin lockfile and clean (A7, A8)** in
`runtime/lua/neo/plugins.lua`:
- `read_lock`: on a decode error set `M.lock_bad = true` and report it;
  `save_lock` returns without writing while it is set (the error text
  names the file). `write_file` writes `path..".tmp"`, checks `write` and
  `close`, then `os.rename`.
- `clean`: skip any directory equal to a declared spec's `dir_path`
  (local `dir` plugins), not just names in `by_name`.
- `install_one`: before `rm -rf` of a no-`.git` directory or a failed
  clone, run `git status --porcelain` when `.git` exists and refuse (with
  a `plugins:` error) if there are changes; a directory with no `.git` at
  all is only removed when empty or when it is the temp name of a clone
  this call started.
Tests in `src/plugins_tests.rs`: corrupt lockfile survives `:PackClean`
byte for byte; a `dir` plugin under the root with a different `name`
survives `clean`; a dirty clone survives a forced reinstall.

## 17.3 Wrong results (A9, A10)

**17.3.1 `:%s` stops at the last real line (A9).** `substitute.rs`
`changes()`: clamp each row range to `text::last_line(t) + 1`; the `whole`
range in `core/action.rs:2627` can stay `0..len_lines()` once clamped
there. Tests: `:%s/^/# /` on `"a\nb\n"` → `"# a\n# b\n"`; `:%s/$/;/` the
same; a buffer with no trailing newline is unchanged by the clamp; a
cursor on the phantom last line.

**17.3.2 Number increment never invents a value (A10).** `core/edit.rs:466`:
a failed `parse::<i64>` pushes `None` and `continue`s like the no-number
branch (the number is left alone). `runtime/lua/neo/dial.lua:70`: skip a
match longer than 15 digits (keeps `tonumber` exact). Tests on both:
`12345678901234567890123` is unchanged; `9007199254740993` is unchanged in
Lua; ordinary numbers and `-` handling still work.

## 17.4 Server robustness (A6, A12, A13, A16, A17, A18)

**17.4.1 Terminal output is coalesced (A6).** In the drain loop
(`server/mod.rs:290-312`) treat `Event::Term(id, TermIn::Output(bytes))`
like `job_out`: append to the previous pending output for the same `id`,
flush before any other event kind and after the loop. One
`term_input(Output)` then runs per batch (bounded by `MAX_BATCH`), not per
4 KiB. Second step, only if the batch still shows up in `slow
handle_event`: have `term_input` diff just the rows the screen marked
dirty since the last call instead of rebuilding the whole scrollback text.
Test: 1,000 posted 4 KiB chunks → exactly the final screen, and the
number of `term_input` calls is far below 1,000 (count via a test hook on
the session or by timing under a generous bound).

**17.4.2 Job groups die with their timeout and the server (A12).**
`run_job_with` (`server/mod.rs:504`): `CommandExt::process_group(0)`; on
cancel or timeout `rustix::process::kill_process_group(pid, KILL)` instead
of `child.kill()`; after the kill, give the reader joins a short grace
(`recv_timeout` on a done signal, 1 s) and then stop waiting. `shutdown()`
sets every running job's `cancel` flag (the server already holds them per
job id next to `job_stdins`; add a `job_cancels` map if it does not) and
waits for the job threads briefly. Test, extending
`run_job_handles_stdout_stdin_and_timeout`: `sh -c "sleep 4 & sleep 10"`
with a 100 ms timeout returns in under 1 s with `timed_out`.

**17.4.3 Client queues are bounded (A13).** `server/mod.rs:667`:
`mpsc::sync_channel::<ServerMsg>(64)`; the server sends with `try_send`.
On `Full`, drop the message and set `client.last = None` so the next draw
is a full frame (a dropped non-Draw message such as a clipboard or bell
request is acceptable; `Detach`/`Shutdown` use blocking `send` or close the
channel). Test: a client that never reads, 10k forced redraws → server
memory bounded (assert the queue length never exceeds 64 via the
`Client` struct) and it still serves a second client.

**17.4.4 LSP requests expire (A16).** `lsp/decorate.rs:354,406`: replace
the `inflight: bool` with `inflight: Option<Instant>`, treated as clear
after `REQUEST_TTL` (10 s); `lsp/client.rs` drops `pending` entries (and
the matching decoder entry in `server/lsp.rs`) for requests older than
`2 × TTL`, sending `$/cancelRequest` first. Time comes from the existing
`next_wake` clock so tests can use a fake `now`. Test in `lsp/tests.rs`: a
server that never answers a semantic-tokens request → a second request goes
out after the TTL and `pending` shrinks.

**17.4.5 Grep is bounded (A17).** `finder/grep.rs:44`: truncate each
matching line to 500 chars (on a char boundary, with a `…` marker) and stop
the walk after `MAX_GREP_ITEMS = 100_000`, setting the finder's
"truncated" status so the picker can show it (reuse the existing finished
flag; no new message). Test: a 5 MB single-line file yields one item of
≤ 500 chars; a repo of 200k matching lines stops at the cap.

**17.4.6 Combining marks are capped (A18).** `term/screen.rs:40-47`
(`push_extra`): ignore a mark once the cell's extra text holds 16 chars.
Test: 200k U+0301 after one character completes under 100 ms and the cell
holds ≤ 16 extras.

## 17.5 Per-key and per-frame cost (A14, A15)

Measure first: add a release-mode `#[ignore]` timing test (or a scratch
bench) with a 200k-line file recording `update_syntax` and a frame render
before and after, and put the numbers in the commit message.

**17.5.1 Lazy syntax-derived data (A14).** `update_syntax`
(`core/session.rs:1853-1867`):
- `syntax_indents` is computed in `indents_override` on Enter, for a byte
  range around the cursor line, and cached by `version`; remove it from
  `update_syntax`.
- `syntax_folds` is computed only when some window's resolved
  `foldmethod` is `syntax`; `indent_folds` only when some window has
  `foldenable` and `foldmethod=indent`, or `sticky_context`/`dim_scope`
  needs ranges. Both stay behind the bigfile threshold check.
Tests: editing a 100k-line buffer with default options does not call
`fold_ranges`/`indent_captures` (counter in `Buffer` under `cfg(test)`);
Enter still indents correctly after an edit; switching `foldmethod` to
`syntax` populates folds on the next reconcile.

**17.5.2 Cheap frame keys and counters (A15).**
- `Buffer.diag_rev: u64`, bumped at the three places diagnostics are
  assigned (`lsp/session.rs:473`, `lua/ui.rs:862`, the multibuffer
  rebuild) and in `diagnostic::map`; `render/mod.rs:1861` keys the row
  cache on it instead of hashing every message.
- `Extmarks` keeps `virt_lines` and `signs` counters updated in
  `set`/`del`/`clear`/`map`; `virt_line_counts` and `has_sign` return
  early at zero. `overlapping` binary-searches to
  `viewport_start - max_len` (track the longest mark).
- Fold levels are stored next to `indent_folds`/`syntax_folds` when
  cached; `effective_closed_folds` filters a borrowed slice and returns an
  empty set without cloning when `foldlevel` ≥ the deepest level. Key the
  indent cache by tab width.
- `ItemLayer::matcher()` and `explorer::decor_rows` share one
  `thread_local!` `RefCell<Matcher>` (remove the `ItemLayer::matcher`
  wrapper).
Tests: the existing render tests stay green; add one that changes a
diagnostic message and checks the frame changes (cache key correctness),
and extmark counter tests across set/delete/map/clear.

## 17.6 Lean (A20)

One `chore:` commit per bullet so each can be reverted alone.
- Delete `git.rs` `index_text`, `head_text`, `show_at`, `Blame`,
  `parse_blame`, `blame_line` and their test (re-grep `src tests runtime`
  for each name first); delete `Cfg::is_plain`, `display::line_at_row`,
  `Terminal::editable_range`; mark `Screen::row_styles`/`scrollback_len`
  `#[cfg(test)]`.
- Drop `nucleo-matcher`, `streaming-iterator`, `tree-sitter-language`
  from `Cargo.toml`: import `Config`/`Matcher`/`Utf32Str`/`pattern::*` from
  `nucleo`, `StreamingIterator` from `tree_sitter`, and use
  `tree_sitter::Language::from_raw` in `syntax/language.rs:150`. Gate:
  `cargo tree -d` shows no new duplicate versions, tests green.
- `neo.lines` becomes an alias of `neo.buf.lines(0, …)`.
- One `(row, byte col) → char` helper: keep `text::pos_to_char`, give it a
  `round_up` flag, delete `items::pos_char`. One `line_without_eol` helper
  replaces `Buffer::line`'s body, `explorer_buffers::line_at` and the
  closure at `explorer.rs:281`.

## 17.7 Small findings left out of the report (A21–A25)

- **A21 mapping is quadratic.** `ChangeSet::map_sorted(&[usize], Assoc)`
  walks the operations once next to sorted positions; use it in
  `map_selection`, `extmark::map`, `diagnostic::map`. Property test against
  the existing `map_pos` on random changesets.
- **A22 matcher per frame.** Done in 17.5.2.
- **A23 wrap allocates per grapheme.** Width-only iterator in `visual.rs`
  for `line_segments`/`chunks_width`; `Cell` rows reuse one blank cell via
  a shared `Rc<str>`/interned space if `Cell::symbol` allows, else leave.
  Do last and only if 17.5's measurement shows it matters.
- **A24 `graphics::fit` overflow.** `saturating_add`/`saturating_sub` at
  `graphics.rs:91-92`; clamp `x/y/cols/rows` in `lua/ui.rs:1509`. Test
  `x=60000, cols=60000` does not panic.
- **A25 temp file modes.** Where snapshot/undo temp files are created,
  `remove_file` first and `create_new` with `mode(0o600)`.

## Done when

All 25 items have a failing-then-passing test (or the stated measurement),
`mise run check` is green, `CHANGELOG.md` lists the user-visible fixes, and
the audit's reproductions (A1 byte sequence, A2 `fsmonitor` repo, A12
`sleep` grandchild, A3 garbage session file) are tests, not notes.

## Known omissions

- Terminal output merging (17.4.1) does not add backpressure to the PTY
  reader thread; a program can still produce output faster than the server
  parses it, it just no longer rebuilds the scrollback per 4 KiB.
- Sudo save (17.2.3) keeps the temp-file-then-`dd` approach; no `sudoedit`.
- `$/cancelRequest` (17.4.4) is sent best effort; servers that ignore it
  are only tolerated, not fixed.
- Other code that shells out to `git` from Lua plugins besides gitsigns and
  diffview (user plugins) is not covered by 17.1.2.
- Not audited, so not planned: most of `render/mod.rs` past line 3450, the
  regex translation in `syntax/predicates.rs`, `syntax/queries.rs`, the
  installer's lock handling, explorer filter/render paths.
- `:PackUpdate` still `git reset --hard`s a plugin checkout, losing
  uncommitted edits to tracked files; a lockfile that is valid JSON with
  non-table entries still errors; a bad lockfile is reported twice at setup.
- A detaching client whose send queue is full (it stopped reading) misses
  `Exit` and reports a lost connection instead.
- Grep hitting `MAX_GREP_ITEMS` finishes like a normal search; the picker
  does not say the results were cut.
- The staged sudo write needs GNU `chown`/`chmod --reference`, and `mv`
  breaks hard links and drops xattrs/SELinux labels.
- Indent folds still cost one pass per buffer version under the default
  `foldmethod=indent` (~11 ms per key at 200k lines); incremental folds
  would fix it.

## Deviations

- 17.1.2: Lua git calls share `neo.text.git(...)`; `git apply` and
  `git config` use it too.
- 17.2.2: `hidden` lives on each `SpaceSnap` (restored into its own space's
  bufferline), restored via `restore_buffer` so it stays modified.
- 17.2.3: one `sudo -S -- sh -c SUDO_WRITE_SCRIPT sh SRC DST` call; one
  120 s `SUDO_WRITE_TIMEOUT` for the whole write (safe now that it is
  staged) instead of a separate password timeout.
- 17.2.5: no temp clone name; install only removes an empty dir or a clean
  git checkout, so later removals only touch what that call created.
- 17.3.2: dial also skips hex over 13 digits.
- 17.4.1: one `merge_output` helper coalesces job and terminal output.
- 17.4.4: no clock abstraction; non-decoration requests that expire resolve
  as a -32800 error so parked format-on-save writes still finish.
- A24: clamp lives in `Session::image_place` (all callers).
- 17.5.1: folds are computed lazily and cached by version + tab width (indent)
  or version + syntax revision (syntax); Enter reads indent captures for a
  two-line range.
- 17.5.2: `Buffer.diagnostics` is private behind `diagnostics()` /
  `diagnostics_mut()`, which bumps `diag_rev`.
- 17.6: `Buffer::line` also strips a lone CR ending (matches `line_end`).
