# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

neo is a Helix-style modal terminal editor built like tmux. A background session server owns all state: buffers, layouts, undo trees and registers. Each `neo` invocation is a thin client connected over a Unix socket. See README.md for the user-facing keymap and commands.

## Commands

```sh
cargo build
cargo test                                  # all tests (unit + tests/*.rs integration)
cargo test <name>                           # single test by name substring, e.g. cargo test goto_prefix
cargo test --lib core::input                # one module's unit tests
cargo test --test multiplexer               # one integration test file
cargo clippy --all-targets -- -D warnings   # must pass at every commit
cargo fmt --check
```

Run it with `cargo run -- file.txt`. The first client spawns `neo --server --session <name>` in the background (a hidden flag). Server logs go to `~/.local/state/neo/<session>.log`. If a stale server is running old code, kill that process. Otherwise you get a protocol mismatch or old behavior.

## Architecture

Everything goes through one pipeline:

```
client (crossterm keys) ──ClientMsg──▶ server thread ──▶ Session::handle_key(w, key)
   ▲                                                       │ keymap → Action
   │                                                       ▼
   └──ServerMsg::Draw (diffed Grid)◀── render_window ◀── Session::apply(w, Action)
```

- **`src/core/`**: the editor model. It has no I/O except file open and write. `Session` (`session.rs`) owns spaces, windows, panes and buffers. **Every state change is an `Action`** (`action.rs`) applied with `Session::apply` / `apply_with(w, action, Ctx{count, register})`. Keymaps, `:` commands (`typed.rs`, which parses a command line into `Vec<Action>`) and tests all produce Actions.
- **Pure editing modules**: `selection`, `changeset`, `history`, `motion`, `edit` and `search` each take a `ropey::Rope` plus a `Selection` and return a new selection and/or a `ChangeSet`. Unit-test them without a session.
- **Input** (`input.rs`): a per-window state machine. Its precedence is prompt → awaiting-char (`f`/`t`/`r`/`"`) → Insert → Normal/Extend (counts, then the prefix-tree lookup in `keymap.rs`). The keymaps live in `Session::keymaps: [Keymap; 3]`, indexed by mode. That index mapping is duplicated in `input.rs::mode_index` and the `Session::new` init.
- **Render** (`src/render/`): the server renders a window into a `Grid` of styled cells. The server diffs it against the client's last grid and sends `Draw`. Text is sanitized: C0, DEL, C1 and zero-width chars become `�`, so file bytes never reach the terminal raw.
- **Protocol** (`protocol.rs`): postcard frames (max 16 MiB) after a version handshake. **Any wire-type change must bump `PROTOCOL_VERSION`**. The `wire_format_snapshot` test enforces this.
- **Server** (`src/server/mod.rs`): std threads plus one `mpsc` event channel (no tokio). One reader and one writer thread per client. The main loop owns the `Session`.

### Vocabulary and invariants

- **Buffer** (text, optional path; session-global, one per normalized path) · **Pane** (shows one buffer) · **Layout** (pane tree in a window) · **Window** (one terminal client) · **Space** (project: root = nearest ancestor containing `.git`, else cwd) · **Session** (one server).
- `Axis::Row` = children laid out left→right (vsplit). `Axis::Column` = top→bottom (hsplit).
- Positions are **char indices** into the rope. `Range` end bounds are exclusive. A cursor on a CRLF line end covers both chars of `\r\n`, so its `len()` is 2.
- `Key` invariant: a `Char` key never has `shift` set. Shift is encoded as the uppercase char (`ctrl-S` = `Key::ctrl('S')`).
- Mode, pending keys, count, register, prompt and message are **per window**. Registers and undo history are per session and per buffer.
- Closing anything that would drop a modified buffer is refused unless forced (`!`). Detaching never loses data.
- Fixed values that should become options: `TAB_WIDTH` (`core/visual.rs`), `SCROLLOFF` (`core/session.rs`), indent unit of 4 spaces.

### Tests

- Session-level tests use the `Fx` fixture in `core/action.rs` (`fx(w, h)`, `open_text`, `sel()`, `text()`). `core/input.rs` tests drive keys through `handle_key`.
- `tests/multiplexer.rs` runs a real `Server` on a temp socket with protocol-level clients. `tests/spawn.rs` covers auto-spawning.

## Plans

Work proceeds in numbered plans under `docs/superpowers/plans/`. The roadmap is in the Plan 1 doc (`2026-11-19-neo-core-multiplexer.md`, "Context & Decisions"):

1. multiplexer (done)
2. editing core (done)
3. options (`:set` > cmdline > env > lua > toml), `config.toml` and zed-style keymaps
4. mlua/LuaJIT and `init.lua`
5. tree-sitter and themes
6. LSP
7. item buffers (pickers, incsearch)

Each plan ends with a "Known omissions" section listing deliberate gaps. Check it before treating a missing feature as a bug.
