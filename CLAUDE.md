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

Run it with `cargo run -- file.txt`. `cargo run -- --install-grammar python` installs a tree-sitter grammar (needs `git` and the `tree-sitter` CLI). The first client spawns `neo --server --session <name>` in the background (a hidden flag). Server logs go to `~/.local/state/neo/<session>.log`. If a stale server is running old code, run `neo --kill-server` (or kill that process). Otherwise you get a protocol mismatch or old behavior.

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
- **Input** (`input.rs`): a per-window state machine. Its precedence is prompt → awaiting-char (`f`/`t`/`r`/`"`) → Insert → Normal/Extend (counts, then the prefix-tree lookup in `keymap.rs`). The keymaps live in `Session::keymaps: Keymaps` (`bindings.rs`), read via `keymaps.mode(mode)`. `bindings.rs` is the single source of truth: the action name table (`binding_by_name`, also the future Lua surface) and `DEFAULT_KEYS` data. Key strings are parsed by `keyparse.rs` (zed style, `"ctrl-w v"`). `[keys.normal]` binds Normal and Extend, `[keys.extend]` and `[keys.insert]` one each.
- **Render** (`src/render/`): the server renders a window into a `Grid` of styled cells. The server diffs it against the client's last grid and sends `Draw`. Text is sanitized: C0, DEL, C1 and zero-width chars become `�`, so file bytes never reach the terminal raw. Each glyph is styled `Normal`, then its syntax spans, then `Selection`, then `Cursor` (all highlight groups). `Style` carries `Color::{Reset, Indexed, Rgb}` plus bold/italic/underline/strikethrough/reverse.
- **Syntax** (`src/syntax/`): tree-sitter with nvim's query conventions. `SyntaxLoader` (`Session.syntax`) owns the runtime path, loaded parsers (`language.rs`: `libloading`, ABI check, never unloaded; a parser file that changed since it was loaded is loaded from a uniquely named copy under the cache dir) and compiled queries (`queries.rs`: `; extends` / `; inherits:` resolution, cached per (lang, kind) until `:reload-config`). `predicates.rs` evaluates nvim's predicates and directives, translates vim regex to Rust regex (an untranslatable one disables only its pattern), runs `lua-match?`/`gsub!` in a string-only Lua state and custom predicates from the user's Lua state. `filetype.rs` maps paths and injection names to languages. Each `Buffer.syntax: Option<Syntax>` holds its layers (root plus injections). `edit.rs` turns a `ChangeSet` into `InputEdit`s, applied in `Buffer::edit` before the text changes.
- **Update before render**: `Session::update_syntax` (re-detect languages, reparse dirty syntaxes, warm the `highlights`/`injections` queries of every layer, queue auto-installs) runs before every render (`server::reconcile`, `load_config`, `reload_config`). `Session::update_lsp` follows it in `reconcile`: it starts clients and syncs documents. Rendering takes `&Session`, so `Syntax::spans` only uses `SyntaxLoader::cached_query` and never compiles. Parse time (`PARSE_BUDGET`) and span-query time (`SPANS_BUDGET`) are bounded; over budget, text shows unstyled.
- **System runtime directory** (`runtime/` in the repo): Lua that ships with neo, first existing of `$NEO_RUNTIME`, `<exe dir>/../share/neo/runtime` (`mise run install` copies it there), then the checkout's `runtime/` (`CARGO_MANIFEST_DIR`). It is the last `Session::runtime_dirs` entry, and each runtime dir's `lua/` is on `package.path` in that order. `runtime/plugin/*.lua` of the system runtime only is sourced by name before `init.lua` in every new Lua state; a failure shows `runtime: <file>: <error>` (changes rolled back, `init.lua` still loads), and no directory shows `runtime: no runtime directory found (set NEO_RUNTIME)`. Tests use `set_system_runtime`.
- **Lua buffer bones** (`src/lua.rs`): `neo.lines(first, last)`, `neo.line_count`, `neo.selections`, `neo.set_selections`, `neo.treesitter.matches(kind, first, last)`, plus `neo.getkey` and `neo.prompt`, whose callbacks live in a pending-callback registry table and run on the window's next key or prompt submit. Positions are a 0-based row and a 0-based byte column with exclusive ends; row ranges are `[first, last)`. Selections set from Lua go through `text::crlf_safe`.
- **Textobjects** (`runtime/lua/neo/textobjects/`, 5b): a pure Lua port of mini.ai. `init.lua` holds definitions (`add`, `select`, `goto`, config `n_lines`/`search_method`) and the `m a`/`m i`/`g [`/`g ]` entry points bound by `plugin/textobjects.lua`. `engine.lua` has the search window and candidate ranking, `matchers.lua` turns `query`/`pattern`/`pair`/`find` into candidates, `builtin.lua` the defaults and `extra.lua` the unbound extras. The installer also fetches nvim-treesitter-textobjects at a pinned commit for `textobjects.scm` (source key `nvim-treesitter@R+textobjects@T`).
- **Highlight** (`src/highlight/`): `HlAttrs` groups, theme files (`theme.rs`, flat TOML, selected by `name`), the embedded ANSI-only `default.toml`, and `Highlights` (`Session.highlights`): the stack default theme → theme → `config.toml` `[highlight.*]` → Lua `set_hl(0, …)`, plus Lua namespaces. `resolve(ns, name)` walks the `@a.b.lang` → `@a.b` → `@a` fallback, checking the pane's namespace (`Pane.hl_ns`) before global groups at each step. `link` starts from the linked group's resolved style and the group's own keys override it (unlike nvim). Rebuilt by `Session::rebuild_highlights`; a link cycle or unknown theme rejects the change.
- **Installer** (`src/install.rs`): `neo --install-grammar`, run in the client process (`main.rs` maps errors to exit codes 0 / 3 unknown / 4 missing tool / 1). Fetches with `git`, builds with the `tree-sitter` CLI, sources from `[grammar.*]` entries or the pinned nvim-treesitter `parsers.lua` (evaluated in a library-less Lua state), installs `site/parser/<lang>.so` by temp-and-rename plus `site/queries/<lang>/` and `site/parser-info/<lang>.{revision,source}`. Auto-install: `update_syntax` queues an `InstallRequest`; the server spawns `neo --install-grammar=<lang>` (Lua grammar entries passed as hidden `--grammar-spec`) on a thread and posts `Event::InstallDone`; `Session::install_finished` forgets the language and reparses. Failures aren't retried until `:reload-config`; a missing tool pauses all auto-install until then.
- **LSP** (`src/lsp/`, Plan 6a): a pure model like the install queue. `Session.lsp: Lsp` holds one `Client` (`client.rs`) per (server name, root): its state (`Initializing` → `Running` → `Stopping`), capabilities, position encoding, open `docs` and `pending` requests (`Pending`, what to do with each reply). Clients queue messages in an outbox; `Session::take_lsp_outbox` / `take_lsp_spawns` / `take_lsp_stops` hand them to the server, and `Session::lsp_input(id, LspIn)` takes what comes back. `session.rs` holds the session side: `update_lsp` (start clients, `didOpen`/`didChange`/`didSave`/`didClose` from `Buffer.version`, `save_count` and `lsp_sync`, the composed change since the last sync), server requests and notifications, and replies (diagnostics, goto, hover, formatting, parked format-on-save writes). `config.rs` merges server configs: built-in `servers.toml`, then `config.toml` `[lsp.*]`, then `neo.api.lsp_config`, per field (`settings`/`init_options` deep-merged). `position.rs` converts char indices to LSP positions (UTF-8/16/32) and `ChangeSet`s to content changes or `TextEdit`s to `ChangeSet`s; ropey's lines are LSP's lines. `jsonrpc.rs` frames messages, `uri.rs` converts file URIs. `src/server/lsp.rs` runs each server process (own process group; writer, reader and stderr threads) and posts `Event::Lsp`. Session-level tests in `src/lsp/tests.rs` (`lfx`) drive the model without processes. `Buffer.diagnostics` (`core/diagnostic.rs`) are char ranges mapped through edits; `Pane.jumps` (`core/jumplist.rs`) is the per-pane jumplist; `Window.popup` (`core/popup.rs`) the hover box.
- **Protocol** (`protocol.rs`): postcard frames (max 16 MiB) after a version handshake. **Any wire-type change must bump `PROTOCOL_VERSION`** (currently 5). The `wire_format_snapshot` test enforces this.
- **Server** (`src/server/mod.rs`): std threads plus one `mpsc` event channel (no tokio). One reader and one writer thread per client. The main loop owns the `Session`.

### Vocabulary and invariants

- **Buffer** (text, optional path; session-global, one per normalized path) · **Pane** (shows one buffer) · **Layout** (pane tree in a window) · **Window** (one terminal client) · **Space** (project: root = nearest ancestor containing `.git`, else cwd) · **Session** (one server).
- `Axis::Row` = children laid out left→right (vsplit). `Axis::Column` = top→bottom (hsplit).
- Positions are **char indices** into the rope. `Range` end bounds are exclusive. A cursor on a CRLF line end covers both chars of `\r\n`, so its `len()` is 2.
- Lines break at LF, CR and CRLF only: ropey is built with `cr_lines` and without `unicode_lines`, matching LSP. Tree-sitter rows count `\n` only (`syntax/edit.rs` scans bytes).
- `Key` invariant: a `Char` key never has `shift` set. Shift is encoded as the uppercase char (`ctrl-S` = `Key::ctrl('S')`).
- Mode, pending keys, count, register, prompt and message are **per window**. Registers and undo history are per session and per buffer.
- Closing anything that would drop a modified buffer is refused unless forced (`!`). Detaching never loses data.
- **Options layers**: `Window.options` is resolved from the built-in default, `Session.config` (`config.toml`, server-wide), `Session.lua_layer` (`init.lua`/Lua, server-wide), then per-window `Window.layers` env, cli (`--set`) and set (`:set`), in that order. One helper (`Session::recompute_options`) recomputes it, so every change (`:set`, attach, `:reload-config`) goes through it. `Session::rebuild_config` rebuilds keymaps (defaults, TOML keys, Lua keys) and recomputes every window. Add an option in `core/options.rs` (`OPTION_NAMES`, `Options`, `OptionsLayer`, range checks).
- **Config**: the directory `$XDG_CONFIG_HOME/neo` (else `~/.config/neo`) holds `config.toml` (parsed by `config.rs`), `init.lua` and `lua/` (on `package.path`). A bad file is rejected whole: its previous layer stays (defaults at startup) and the error shows as `config: <error>` / `init.lua: <error>`. `Session::new` never reads them: `main.rs` calls `set_site_dir`, `set_cache_dir` and `load_config(dir)` when starting the server, so tests stay hermetic.
- **Runtime path** (`Session::runtime_dirs`): config dir, site dir (`$XDG_DATA_HOME/neo/site`), then `config.toml` `runtimepath` entries. Each may hold `parser/`, `queries/`, `themes/`. A changed runtime path clears the syntax caches. Language names from config, Lua or document content must pass `valid_lang_name` (`[A-Za-z0-9_-]+`) before they become part of a path.
- **Error prefixes** on the message line and in the log: `config:`, `init.lua:`, `lua:`, `theme: <file>: <msg>`, `query: <lang>/<kind>: <file>:<line>: <msg>`, `treesitter: …`, `lsp: <name>: <msg>` (a built-in server's failure to start is logged only). Syntax errors are reported once per cache lifetime.
- **Lua** (`src/lua.rs`): one mlua/LuaJIT state per session (`Session.lua`), on the server thread. Every entry into Lua goes through `with_host`, which installs the `neo.*` callbacks as `mlua::Scope` functions borrowing a `Host` (`Init` staging layer, or `Run` session + window) for that call only. Key-bound Lua functions live in a registry table; the keymap holds `Action::CallLua(index)`. `:lua` is `Action::EvalLua`. Lua can't re-enter Lua (`Session.in_lua`). `neo.api.*` (`set_theme`, `set_hl`, `filetype_add`, `add_grammar`, `set_auto_install`) writes `LuaLayer`; `create_namespace` and `pane_set_hl_ns` write the session and the pane. `add_predicate` is different: it is installed at state creation (no host) and stores functions in the `neo.predicates` registry table, which `predicates.rs` calls during matching outside `with_host`. Namespace names (`Session.hl_namespaces`) and `Pane.hl_ns` survive reloads.

### Tests

- Session-level tests use the `Fx` fixture in `core/action.rs` (`fx(w, h)`, `open_text`, `sel()`, `text()`). `core/input.rs` tests drive keys through `handle_key`.
- `tests/multiplexer.rs` runs a real `Server` on a temp socket with protocol-level clients. `tests/spawn.rs` covers auto-spawning.
- Real parsing uses the **fixture grammar** `tests/fixtures/neotest/` (committed generated `src/`, plus `queries/`). `crate::test_support::fixture_runtime()` compiles it once per process with `cc` into a temp runtime dir holding `parser/neotest.so`, and returns `None` (after an `eprintln!` note) when `cc` is missing, so those tests skip. Regenerate per its README (`tree-sitter generate --abi 15`). The installer is tested against local git repos and a fake `tree-sitter`; auto-install against a stub spawn. `cargo test` never touches the network.

## Plans

Work proceeds in numbered plans under `docs/superpowers/plans/`. The roadmap is in the Plan 1 doc (`2026-11-19-neo-core-multiplexer.md`, "Context & Decisions"):

1. multiplexer (done)
2. editing core (done)
3. options (`:set` > `--set` > env > lua > toml), `config.toml` and zed-style keymaps (done)
4. mlua/LuaJIT and `init.lua` (done)
5. tree-sitter and themes: 5a highlights, injections, themes, grammar install (done); 5b textobjects (done)
6. LSP: 6a client core (transport, sync, diagnostics, goto, jumplist, hover, formatting) (done); 6b completion, signature help, rename, code actions
7. item buffers (pickers, incsearch)

Each plan ends with a "Known omissions" section listing deliberate gaps. Check it before treating a missing feature as a bug.
