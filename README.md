# neo

A modal terminal text editor modeled on [Helix](https://helix-editor.com), built like tmux: a background **session server** owns every buffer, layout and undo history, and each `neo` you run in a terminal is a thin client attached to it over a Unix socket. Close a terminal, or detach, and nothing is lost. Run `neo` again to pick up where you left off, or open a second terminal that edits the same buffers live.

> Status: early. It has core Helix-style editing, splits, multiple terminals and sessions. It has a `config.toml` and an `init.lua` for options and keymaps, but no syntax highlighting, clipboard or buffer picker yet (see [Limitations](#limitations)).

## Build and run

Requires a recent Rust toolchain (edition 2024).

```sh
cargo build --release
./target/release/neo path/to/file.txt   # or: cargo run --release -- path/to/file.txt
```

To put it on your `PATH`, run `cargo install --path .`.

```
neo [FILES]... [--session NAME] [--space NAME | --new-space] [--set NAME=VALUE]...
neo --kill-server [--session NAME] [--force]
```

| Argument | Meaning |
|---|---|
| `FILES` | Files to open. Each one opens in the same pane, so only the **last** is visible. Pass one, and open more with `:vs file` / `:sp file`. A path that doesn't exist yet opens as an empty buffer and is created on `:w`. |
| `--session NAME` | Which server to attach to (default `default`). Each session is a separate server with its own state. |
| `--space NAME` | Attach to (or create) the named space. |
| `--new-space` | Always create a fresh space. |
| `--set NAME=VALUE` | Set an [option](#options) for this terminal only. Repeatable, e.g. `--set tab_width=2 --set scrolloff=3`. A flag without `=` aborts startup. An unknown name or a bad value is shown as an error message (valid flags still apply). |
| `--kill-server` | Stop the session's server instead of attaching. Refuses if any buffer has unsaved changes. Can't be combined with files, `--space`, `--new-space` or `--set`. |
| `--force` | With `--kill-server`, stop even if buffers have unsaved changes. |

The first `neo` starts the server in the background automatically. The server exits when the last space is closed (for example with `:qa`).

### Sessions, spaces, windows, panes

- **Session**: one server process. Its socket is `$XDG_RUNTIME_DIR/neo/<session>.sock` (the directory is mode 0700), and its log is `$XDG_STATE_HOME/neo/<session>.log` (default `~/.local/state/neo/`).
- **Space**: a project. By default, `neo` attaches to the space whose root is your project: the nearest ancestor directory containing `.git`, or else the current directory. Relative paths in `:e`/`:w` resolve against that root.
- **Window**: one per attached terminal. Each window has its own layout, mode, pending keys, prompt and messages. Attaching to a space reuses its most recently detached window if there is one; otherwise you get a new window showing an empty `[scratch]` buffer.
- **Pane**: a split inside a window. Panes on the same buffer, in any window or terminal, show edits live.

## Editing

Editing works like Helix: **select, then act**. Motions move or extend the selection, and commands like `d`/`c`/`y` act on it. The cursor shape shows the mode: block = Normal, bar = Insert, underline = Extend (select).

The bottom row shows the `:` / `/` / `?` prompt while it is open, and otherwise the last message. A message stays until your next key press.

### Normal mode

Any motion can take a count prefix, e.g. `3w`.

**Movement**

| Key | Action |
|---|---|
| `h` `j` `k` `l` / arrows | left, down, up, right |
| `w` `b` `e` | next word start, previous word start, next word end |
| `W` `B` `E` | the same for WORDs (whitespace-delimited) |
| `gg` / `ge` | start / end of file |
| `gh` `Home` / `gl` `End` | line start / end |
| `gs` | first non-whitespace character on the line |
| `f<c>` `t<c>` | find / till char forward |
| `F<c>` `T<c>` | find / till char backward |
| `ctrl-d` / `ctrl-u` | half page down / up |

**Selection**

| Key | Action |
|---|---|
| `v` | toggle Extend mode, where motions extend the selection (`Esc` leaves it) |
| `x` | select the whole line (count: that many lines) |
| `%` | select the whole file |
| `;` | collapse the selection to the cursor |
| `alt-;` | flip the selection's direction |
| `C` | copy the selection to the next line (adds a cursor) |
| `,` | keep only the primary selection |
| `alt-,` | remove the primary selection |

**Editing**

| Key | Action |
|---|---|
| `i` / `a` | insert before / after the selection |
| `I` / `A` | insert at line start (first non-blank) / line end |
| `o` / `O` | open a new line below / above |
| `d` | delete the selection (it is yanked first) |
| `c` | change: delete, then enter Insert mode |
| `y` | yank the selection |
| `p` / `P` | paste after / before |
| `r<c>` | replace every selected char with `<c>` |
| `>` / `<` | indent / unindent the selected lines (`indent_width` spaces) |
| `"<r>` | use register `<r>` for the next `y`/`d`/`c`/`p` |

The registers are `"` (default), `a`–`z`, `_` (black hole) and `/` (last search). They are shared across every terminal in the session. There is no system clipboard yet.

**History**

| Key | Action |
|---|---|
| `u` / `U` | undo / redo |
| `alt-u` / `alt-U` | step backward / forward in time, across undo branches |

Each buffer has its own undo tree. One insert session, or one normal-mode command, counts as one step. Undo is per buffer, not per terminal: if two terminals edit the same file, `u` undoes the most recent change to that file, whoever made it.

**Search**

| Key | Action |
|---|---|
| `/` / `?` | search forward / backward (regex). An empty pattern repeats the last search |
| `n` / `N` | next / previous match. The message `search wrapped` means the search went past the end |
| `*` | use the current selection as the search pattern |

**Windows and panes**

| Key | Action |
|---|---|
| `ctrl-w v` / `ctrl-w s` | split vertically / horizontally |
| `ctrl-w h/j/k/l` | move focus between panes |
| `ctrl-w q` | close the pane |
| `ctrl-w Q` | close the window |
| `ctrl-w X` | close the space |
| `ctrl-w Z` | quit the whole session |

### Insert mode

Type to insert. `Enter` inserts a newline, `Tab` a tab, and `Backspace` / `Delete` delete. The arrows, `Home` and `End` move. `Esc` returns to Normal mode.

### Commands (`:`)

| Command | Action |
|---|---|
| `:w [path]` / `:write` | save (or save as `path`) |
| `:wq` / `:x` | save, then close the pane |
| `:q` / `:quit` | close the pane |
| `:qa` / `:quit-all` | quit the session (stops the server) |
| `:e <path>` / `:edit` / `:o` / `:open` | open a file in the current pane |
| `:vs [path]` / `:vsplit` | vertical split, optionally opening `path` |
| `:sp [path]` / `:split` | horizontal split, optionally opening `path` |
| `:close-space` | close this space |
| `:detach` | detach this terminal, keeping everything |
| `:earlier [n]` / `:later [n]` | step through history by time |
| `:set <option> <value>` (or `:set <option>=<value>`) | set an [option](#options) for this terminal only; an invalid value changes nothing |
| `:reload-config` | re-read `config.toml` and `init.lua` (see [Configuration](#configuration)) |
| `:lua <code>` | run Lua in this window (see [Lua](#lua-initlua)) |

Inside the prompt, these keys edit the line: `←`, `→`, `Home`, `End`, `Backspace`, `Delete` and `ctrl-u` (clear). `Enter` runs the command. `Esc` cancels, as does `Backspace` on an empty line.

## Configuration

neo's config directory is `$XDG_CONFIG_HOME/neo` (only if that path is absolute), else `$HOME/.config/neo`. It holds `config.toml`, `init.lua` (see [Lua](#lua-initlua)) and a `lua/` directory for your Lua modules. Missing files mean the defaults. The **server** reads both files once at startup. Edits take effect when you run `:reload-config` in any terminal, or when the server restarts (`neo --kill-server`). The config is per session: it applies to every terminal attached to that server.

If the file is broken (bad TOML, an unknown key or option, an unknown action name, an unparsable key string, an out-of-range value), the **whole file** is rejected. On reload the previous config stays active and the window shows `config: <error>`. At server start the defaults apply instead, and every window attaching shows `config: <error>` until a good reload.

```toml
[options]
tab_width = 2

[keys.normal]            # applies to Normal and Extend mode
"ctrl-s" = "write"
"space w" = ":w"         # a ":" prefix runs a typed command, if it yields exactly one action
"g d" = false            # false removes a default binding

[keys.extend]            # Extend mode only; applied after [keys.normal]
[keys.insert]
```

Insert-mode bindings are single keys bound to plain actions.

Only the tables `[options]`, `[keys.normal]`, `[keys.extend]` and `[keys.insert]` exist. Key overrides are applied on top of the built-in keymap, so you only list what you change.

### Options

| Option | Range | Default | Meaning |
|---|---|---|---|
| `tab_width` | 1-16 | 4 | display width of a tab character |
| `indent_width` | 1-16 | 4 | spaces per `>` / `<` step |
| `scrolloff` | 0-50 | 5 | lines kept visible around the cursor (still clamped to `(pane height - 1) / 2`) |

All values are integers. Each source can set any subset. From lowest to highest precedence:

1. the built-in default
2. `config.toml` (the whole session)
3. `init.lua` (the whole session)
4. the environment: `NEO_` plus the option name in uppercase, e.g. `NEO_TAB_WIDTH=2 neo`. Other `NEO_*` variables are ignored. A bad value for a known one is shown as an error message.
5. `--set name=value` flags
6. `:set name value`

The environment, `--set` and `:set` apply to that terminal's window only. Env and `--set` are read every time a terminal attaches (including re-attaching to a detached window) and are not changed by `:reload-config`. A `:set` lasts as long as the window, and survives `:reload-config`.

### Key bindings

Each entry maps a key string to an action name, a `:command` (including `:lua <code>`), or `false` (unbind).

A key string is a whitespace-separated sequence, e.g. `"g g"` or `"ctrl-w v"`. Each token is optional `ctrl-`, `alt-` and `shift-` prefixes (case-insensitive, any order) followed by a single character or a key name. Names (case-insensitive): `enter` `esc` `backspace` `tab` `backtab` `delete` `up` `down` `left` `right` `home` `end` `pageup` `pagedown` `space` and `f1` to `f24`. `shift-<letter>` is the uppercase letter (`"shift-g"` is `"G"`), and `shift-` on a non-letter character is an error. `shift-tab` and `backtab` are the same key.

`[keys.normal]` rebinds Normal and Extend together. Use `[keys.extend]` to change only Extend; it is applied afterwards, so it wins. Binding a key that is a prefix of other bindings (or vice versa) replaces the old tree there.

Action names:

**Motion:** `move_char_left` `move_char_right` `move_line_down` `move_line_up` `move_next_word_start` `move_prev_word_start` `move_next_word_end` `move_next_long_word_start` `move_prev_long_word_start` `move_next_long_word_end` `move_line_start` `move_line_end` `move_file_start` `move_file_end` `move_first_non_whitespace` `scroll_half_page_down` `scroll_half_page_up`

**Find and replace (wait for one more key):** `find_to_forward` `find_till_forward` `find_to_backward` `find_till_backward` `replace_char` `select_register`

**Insert and edit:** `insert_before` `insert_after` `insert_line_start` `insert_line_end` `open_line_below` `open_line_above` `exit_insert` `insert_newline` `insert_tab` `delete_backward` `delete_forward` `delete` `change` `yank` `paste_after` `paste_before` `indent` `unindent`

**Selection:** `toggle_extend` `select_line` `select_all` `collapse_selection` `flip_selection` `keep_primary` `remove_primary` `copy_selection_below`

**History:** `undo` `redo` `earlier` `later` (each steps by one)

**Search and prompt:** `search_forward` `search_backward` `search_next` `search_prev` `search_selection` `command_prompt`

**Panes, windows, files:** `split_vertical` `split_horizontal` `focus_left` `focus_down` `focus_up` `focus_right` `close_pane` `close_window` `close_space` `quit_session` `write` `write_quit` `detach`

**Config:** `reload_config`

A `:command` binding such as `"space w" = ":w"` or `"space s" = ":set scrolloff 8"` works for any command that yields exactly one action. Commands that yield several (e.g. `:vs file`) are rejected.

### Lua (`init.lua`)

`init.lua` runs in an embedded LuaJIT on the server, after `config.toml`. Its options sit above `config.toml` and below the environment, and its key bindings are applied after `config.toml`'s.

```lua
neo.o.tab_width = 2                       -- set an option; nil clears it; reading gives the effective value
neo.keys.normal["ctrl-s"] = ":w"          -- an action name or a :command, as in config.toml
neo.keys.normal["g d"] = nil              -- unbind (false works too)
neo.keys.extend["x"] = "select_line"      -- normal / extend / insert, same rules as config.toml
neo.keys.normal["space t"] = function(count)
  neo.cmd("vsplit")                       -- run a : command line (the ':' is optional)
  neo.action("move_line_down")            -- run an action by name
  neo.notify(neo.mode() .. " " .. count)  -- message line; neo.notify(msg, true) shows an error
end
local m = require("mine")                 -- loads lua/mine.lua from the config directory
```

`neo.text()` returns the focused buffer's text, `neo.path()` its path (or nil) and `neo.mode()` the mode (`"normal"`, `"insert"`, `"extend"`). `neo.cmd`, `neo.action`, `neo.notify` and these readers need a window, so they only work in a bound function or `:lua`, not while `init.lua` itself runs. `neo.o` and `neo.keys` work everywhere; at runtime they change the whole session. `print` writes to the server log.

If `init.lua` raises an error, the whole file is rejected, like a broken `config.toml`: on reload the previous Lua state and settings stay, and the window shows `init.lua: <error>`. `:reload-config` reruns `init.lua` in a fresh Lua state. Errors in a bound function or `:lua` show as `lua: <error>`. Lua can't run more Lua (`neo.cmd("lua …")` inside Lua is an error). There is no time limit: a Lua infinite loop hangs the server.

## Unsaved changes and detaching

- A close or quit that would drop a modified buffer is **refused** with `unsaved changes: <names>; add ! to override`. This covers `:q`, `:qa`, `:close-space`, `ctrl-w q/Q/X/Z`, and `:e` from a modified `[scratch]`. Add `!` to force it: `:q!`, `:qa!`, `:e! file`.
- **Detaching never loses data.** `:detach`, or simply closing the terminal, leaves the window, its layout and its unsaved edits in the server. Run `neo` again in the same project (and session) to get them back.
- Saving is atomic: the file is written to a temp file and renamed into place. Symlinks are written through, file permissions are kept, and CRLF line endings are preserved.

## Typical workflows

```sh
neo src/main.rs              # edit a file
# … in a second terminal, same project:
neo                          # new window in the same space; :e src/main.rs to edit it live
neo --session scratch notes.md   # a completely separate server
```

To end everything: `:qa` (or `:qa!` to discard changes). To stop a server from a shell, run `neo --kill-server` (add `--session <name>` for a non-default session; `--force` discards unsaved changes). If the server ever gets stuck and doesn't answer, kill the `neo --server --session <name>` process. Its log is in `~/.local/state/neo/`.

## Limitations

These are known gaps; they are planned for later:

- Configuration covers only three options and key bindings. There is no scripting yet.
- No syntax highlighting or themes. No textobjects, `s` split-select, macros, marks or jumplist.
- No buffer list or picker. A file you open replaces the pane's buffer. Closed-over buffers stay in the session, but you can't switch back to them except by `:e` on the path again.
- No system clipboard, and no reload when a file changes on disk.
- Motions are char-based rather than grapheme-aware. `j`/`k` don't remember the column.
- Search doesn't highlight all matches and doesn't search incrementally.

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Plans and design notes live in `docs/superpowers/plans/`.
