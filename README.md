# neo

A modal terminal text editor modeled on [Helix](https://helix-editor.com), built like tmux: a background **session server** owns every buffer, layout and undo history, and each `neo` you run in a terminal is a thin client attached to it over a Unix socket. Close a terminal, or detach, and nothing is lost. Run `neo` again to pick up where you left off, or open a second terminal that edits the same buffers live.

> Status: early. It has core Helix-style editing, splits, multiple terminals and sessions. It has no config, syntax highlighting, clipboard or buffer picker yet (see [Limitations](#limitations)).

## Build and run

Requires a recent Rust toolchain (edition 2024).

```sh
cargo build --release
./target/release/neo path/to/file.txt   # or: cargo run --release -- path/to/file.txt
```

To put it on your `PATH`, run `cargo install --path .`.

```
neo [FILES]... [--session NAME] [--space NAME | --new-space]
```

| Argument | Meaning |
|---|---|
| `FILES` | Files to open. Each one opens in the same pane, so only the **last** is visible. Pass one, and open more with `:vs file` / `:sp file`. A path that doesn't exist yet opens as an empty buffer and is created on `:w`. |
| `--session NAME` | Which server to attach to (default `default`). Each session is a separate server with its own state. |
| `--space NAME` | Attach to (or create) the named space. |
| `--new-space` | Always create a fresh space. |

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
| `>` / `<` | indent / unindent the selected lines (4 spaces) |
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

Inside the prompt, these keys edit the line: `←`, `→`, `Home`, `End`, `Backspace`, `Delete` and `ctrl-u` (clear). `Enter` runs the command. `Esc` cancels, as does `Backspace` on an empty line.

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

To end everything: `:qa` (or `:qa!` to discard changes). If the server ever gets stuck, kill the `neo --server --session <name>` process. Its log is in `~/.local/state/neo/`.

## Limitations

These are known gaps; they are planned for later:

- No config file. The keymap is built in, and tab width (4), indent (4 spaces) and scrolloff (5) are fixed.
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
