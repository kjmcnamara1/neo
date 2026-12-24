# neo Plan 15: Async Lua & a Responsive Server Thread

**Goal:** Lua plugins can run external work, wait on it and stream from
it without freezing the editor (nvim's `vim.system`, `vim.uv` jobs and
coroutine-style `async`), and the work the server thread still does
synchronously moves off it.

**Status:** planned. Not started.

## Where things stand

The server is already an event loop: one `mpsc` channel, worker threads
that post `Event`s (finders, git, LSP, PTYs, installs, jobs, image
conversion), and `Session::next_wake` for timers. Everything that touches
the `Session` (including all Lua) runs on that one thread, between
`handle_event` and `reconcile`.

What Lua has today:

| API | Kind | Notes |
| --- | --- | --- |
| `neo.job(cmd, opts, on_exit)` / `neo.job_cancel` | async | Thread per job (`server::run_job`), `Event::Job` → `finish_job` calls `on_exit` once with all of stdout/stderr. No streaming, no stdin after start. |
| `neo.system(cmd, opts)` | **blocking** | Same runner, on the server thread. Used by `format.lua` (every formatter, format-on-save) and `venv.lua`. |
| `neo.defer_fn(ms, fn)` / `neo.defer_cancel` | async | One-shot timers in `Session.timers`, fired in `reconcile`. |
| `neo.getkey` / `neo.prompt` | async | Callback registry, run on the next key or submit. |

What freezes the editor now (measured or by construction):

1. `neo.system` callers: format-on-save blocks the server up to
   `timeout_ms` (1 s default) per formatter; `space F`, `format.info()`
   (one `command -v` per formatter), and venv discovery likewise.
2. Lua that does a lot of work in one call (a plugin scanning a big
   buffer). Lua cannot leave the server thread (one `mlua` state, `Host`
   borrows the `Session`), so the only fix is letting it yield.
3. Rust work on the server thread: decoding a large LSP reply into
   extmarks (semantic tokens for a 4600-line file: ~50 ms per reply,
   measured in Plan 14), the first parse of a big file (~200 ms), and
   rendering (1.9 ms per frame after Plan 14's fixes).

## Design

Keep the single owner. No tokio, no second Lua state, no `Session`
behind a mutex: worker threads do I/O and pure computation, then post an
`Event`; the server thread applies the result and calls Lua back. That
is how finders, git and images already work, and it keeps every
invariant (one writer, `with_host` scopes, `in_lua`) as it is.

### 15.1 Streaming jobs (Rust + Lua surface)

`neo.job(cmd, opts)` gains, all optional:

- `on_stdout(data)` / `on_stderr(data)`: called with each chunk as it
  arrives (a reader thread per pipe posts `Event::JobOutput(id, Stream,
  Vec<u8>)`), coalesced per event-loop pass so a chatty process costs
  one Lua call per render, not per read. When a callback is given, that
  stream is not also buffered into the `on_exit` result.
- `stdin = true`: keep stdin open; `neo.job_write(id, data)` and
  `neo.job_close_stdin(id)` (an `mpsc` to the job's writer thread).
- `on_exit(result)` as today.

`JobRequest` grows the stream flags; `run_job` splits into a spawner and
per-pipe readers; `Session.jobs` keeps the callback ids per stream.
Cancel, timeout and the window-gone fallback stay as they are.

Acceptance: a job printing a line every 10 ms for 1 s delivers its lines
through `on_stdout` while keys keep being handled (multiplexer test with
a real `sh -c` loop); `neo.job_write` round-trips through `cat`.

### 15.2 Coroutine async helper (Lua only)

`runtime/lua/neo/async.lua`, the shape of nvim's `vim.async` / plenary:

```lua
local async = require("neo.async")
async.run(function()
  local res = async.system({ "ruff", "format", "-" }, { stdin = text })
  async.sleep(50)
  local choice = async.prompt("Apply?")
end)
```

- `async.run(fn, ...)`: runs `fn` in a coroutine; errors go to
  `neo.notify(..., true)` with a traceback.
- Awaitables are wrappers that pass `coroutine.resume` as the callback:
  `async.system` (`neo.job`), `async.sleep` (`neo.defer_fn`),
  `async.getkey`, `async.prompt`, `async.wrap(fn_with_callback)`.
- `async.yield_now()` (a `defer_fn(0)`): lets a long loop give the
  editor a frame, which is the only answer to (2) above.

Constraint to document and test: `neo.*` functions are `mlua::Scope`
functions reinstalled on every `with_host` entry, so a coroutine must
look them up at call time (`neo.lines(...)`), never cache them in locals
across a yield. A resumed coroutine runs inside the `with_host` of
whatever callback resumed it (job exit, timer, key), with that
callback's window, and `in_lua` still forbids re-entry.

Acceptance: unit tests in `src/lua/mod.rs` resume through a job, a
timer and a prompt; a caching-across-yield misuse gives a clear error,
not a crash.

### 15.3 Move the blocking callers over

- `format.lua`: `space F` and `format.info()` go through `async`.
  Format-on-save cannot just return from `BufWritePre` early, because the
  write follows it. Reuse the LSP path's parked writes (`park_write` /
  `finish_parked` in `lsp/session.rs`): a Lua `BufWritePre` handler may
  call `neo.buf.park_write(buf)` to hold the write and
  `neo.buf.finish_write(buf)` once the formatted text is applied. The
  existing version check (buffer changed meanwhile → write unformatted,
  with a message) and timeout apply unchanged.
- `venv.lua`: discovery via `async.system`.
- `neo.system` stays (scripts and `:lua` one-liners want it) but its
  meta docs say it blocks the editor.

Acceptance: a fake formatter that sleeps 300 ms no longer stalls keys
during `:w` (multiplexer test: keys sent during the save are echoed
before the save completes); the file on disk is the formatted text.

### 15.4 Server-thread hot spots (Rust)

Measure first (a `NEO_TRACE_SLOW=ms` env flag that logs any
`handle_event` or `reconcile` over the threshold to the session log, the
probe used in Plan 14), then:

- **LSP replies:** decode semantic tokens and inlay hints into extmark
  vectors on the LSP reader thread (it already owns the JSON), so the
  server thread only swaps them in (version-checked, dropped if stale).
- **First parse of a big file:** parse on a worker thread and install the
  `Syntax` when it arrives (text unstyled meanwhile, as today when over
  `PARSE_BUDGET`); incremental reparses stay inline since they are fast.

Acceptance: with `NEO_TRACE_SLOW=16`, opening and scrolling
`src/core/session.rs` with rust-analyzer attached logs nothing after
startup.

## Order

15.1 → 15.2 → 15.3 (each usable alone), 15.4 independently. 15.3 is the
user-visible win; 15.2 is what makes 15.3 short.

## Non-goals

- Running Lua off the server thread, or a second Lua state for workers:
  every `neo.*` call needs the `Session`, and sharing it would undo the
  single-owner design.
- A general event-loop binding (`vim.uv` handles, sockets, fs watchers).
  Add specific awaitables when a plugin needs one.
- Preemption: a Lua loop that never yields still freezes the editor; the
  remedy is `async.yield_now()`.

## Known omissions (expected at the end)

- Streaming output is coalesced per event-loop pass; a consumer that needs
  byte-exact timing (a progress bar parser) sees batches.
- Parked Lua writes and LSP format-on-save writes share one queue per
  buffer; both formatting one buffer on save is not supported.
