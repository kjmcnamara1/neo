# neo

A modal terminal text editor modeled on [Helix](https://helix-editor.com), built like tmux: a background **session server** owns every buffer, layout and undo history, and each `neo` you run in a terminal is a thin client attached to it over a Unix socket. Close a terminal, or detach, and nothing is lost. Run `neo` again to pick up where you left off, or open a second terminal that edits the same buffers live.

> Status: early. It has core Helix-style editing, splits, multiple terminals and sessions. It has a `config.toml` and an `init.lua` for options and keymaps, a lazy.nvim-style [plugin manager](#plugins) for Lua plugins from git, tree-sitter syntax highlighting with nvim-style queries and themes, and language servers for diagnostics, completion, goto, hover, rename, code actions and formatting. It has no clipboard or buffer picker yet (see [Limitations](#limitations)).

## Build and run

Requires a recent Rust toolchain (edition 2024).

```sh
cargo build --release
./target/release/neo path/to/file.txt   # or: cargo run --release -- path/to/file.txt
```

To put it on your `PATH`, run `mise run install`. It runs `cargo install` into `$PREFIX` (default `~/.local`) and copies `runtime/` to `$PREFIX/share/neo/runtime`. A plain `cargo install --path .` installs only the binary, so the Lua plugins (textobjects) are missing unless `NEO_RUNTIME` points at a `runtime/` directory.

neo finds its **system runtime directory** (the Lua plugins it ships) in this order, first existing wins: `$NEO_RUNTIME` (an absolute path; a relative one is ignored), `<exe dir>/../share/neo/runtime`, then the `runtime/` of the source checkout it was built from. Running `cargo run` from a checkout therefore works without installing. If none exists, the window shows `runtime: no runtime directory found (set NEO_RUNTIME)` and neo runs without the plugins.

```
neo [FILES]... [--session NAME] [--space NAME | --new-space] [--set NAME=VALUE]...
neo --remote HOST [--session NAME] [--space NAME | --new-space] [FILES]... [--set NAME=VALUE]...
neo --stdio [--session NAME]
neo --kill-server [--session NAME] [--force]
neo --list-sessions
neo --install-grammar [LANG]...
```

| Argument | Meaning |
|---|---|
| `FILES` | Files to open. Each one opens in the same pane, so only the **last** is visible. Pass one, and open more with `:vs file` / `:sp file`. A path that doesn't exist yet opens as an empty buffer and is created on `:w`. |
| `--session NAME` | Which server to attach to (default `default`). Each session is a separate server with its own state. |
| `--space NAME` | Attach to (or create) the named space. |
| `--new-space` | Always create a fresh space. |
| `--set NAME=VALUE` | Set an [option](#options) for this terminal only. Repeatable, e.g. `--set tab_width=2 --set scrolloff=3`. A flag without `=` aborts startup. An unknown name or a bad value is shown as an error message (valid flags still apply). |
| `--remote HOST` | Connect directly to a remote machine's `neo` server over SSH (`ssh -T HOST -- neo --stdio --session NAME`). |
| `--stdio` | Relay stdin/stdout to the local session server's Unix socket (starting it if needed). Used as the remote end of SSH connections. |
| `--kill-server` | Stop the session's server instead of attaching. Refuses if any buffer has unsaved changes. Can't be combined with files, `--space`, `--new-space` or `--set`. |
| `--force` | With `--kill-server`, stop even if buffers have unsaved changes. |
| `--list-sessions` | Print the name of each session with a running server (one per line), then exit. Stale socket files from dead servers are skipped. Prints `no sessions running` when there are none. Can't be combined with files, `--space`, `--new-space`, `--set`, `--kill-server` or `--install-grammar`; `--session` is ignored. |
| `--install-grammar [LANG]...` | Install or update tree-sitter grammars, then exit (see [Installing grammars](#installing-grammars)). It never contacts a server. Can't be combined with files, `--space`, `--new-space` or `--kill-server`. |

The first `neo` starts the server in the background automatically. Quitting (`:q`, `:qa`) only detaches, like tmux: the server keeps every space, layout and running terminal, and the next `neo` in the project gets the window back. The session is also saved to `~/.local/state/neo/<session>.json` (about a second after each change), so a new server, after `neo --kill-server` or a reboot, restores the spaces, layouts, open files with unsaved edits and cursors, and restarts terminals in their last directory. Panels, undo history and terminal scrollback are not restored. Delete that file to start fresh.

### Sessions, spaces, windows, panes

- **Session**: one server process. Its socket is `$XDG_RUNTIME_DIR/neo/<session>.sock` (the directory is mode 0700), and its log is `$XDG_STATE_HOME/neo/<session>.log` (default `~/.local/state/neo/`).
- **Space**: a project. By default, `neo` attaches to the space whose root is your project: the nearest ancestor directory containing `.git`, or else the current directory. Relative paths in `:e`/`:w` resolve against that root.
- **Window**: one per attached terminal. Each window has its own layout, mode, pending keys, prompt and messages. Attaching to a space reuses its most recently detached window if there is one; otherwise you get a new window showing an empty `[scratch]` buffer.
- **Pane**: a split inside a window. Panes on the same buffer, in any window or terminal, show edits live.

## Editing

Editing works like Helix: **select, then act**. Motions move or extend the selection, and commands like `d`/`c`/`y` act on it. The cursor shape shows the mode: block = Normal, bar = Insert, underline = Extend (select).

The bottom row shows the `:` / `/` / `?` prompt while it is open, and otherwise the last message. A message stays until your next key press.

Lines end at LF, CRLF or a lone CR, as in the Language Server Protocol. Other separators (form feed, `U+2028`, …) are ordinary characters.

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
| `t<c>` | till char forward (`f` is [flash](#flash)) |
| `F<c>` `T<c>` | find / till char backward |
| `alt-.` | repeat the last find / till |
| `mm` | go to the bracket matching the one under the cursor (`()`, `[]`, `{}`, `<>`) |
| `ctrl-d` / `ctrl-u` | half page down / up |
| `PageDown` / `PageUp` | page down / up |
| `zz` / `zt` / `zb` | scroll so the cursor's line is centred / at the top / at the bottom |
| `zj` / `zk` | scroll down / up a line |
| `gj` / `gk` | down / up one display row (within a wrapped line when `wrap` is on; counts and Extend mode work) |
| `za` / `zc` / `zo` | toggle / close / open the fold at the cursor |
| `zC` / `zO` | close / open the fold at the cursor and everything inside it |
| `zM` / `zR` | close all folds / open all folds |
| `zm` / `zr` | close the deepest open fold level / open the shallowest closed one |
| `gt` / `gc` / `gb` | go to the top / middle / bottom line of the view |
| `` ` ` `` | save the position in the jumplist |
| `` ` ``*x* | save the selections as mark *x* (also a jump; *x* shows in the sign column on the primary cursor's line). `a`–`z` are per file, other names global; marks are kept by path and survive server restarts |
| `'`*x* / `' '` | restore mark *x*'s selections (recording a jump) / swap with where the last jump left (the jumplist is untouched); `'`, `` ` `` and `"` list the marks or registers in which-key |
| `gn` / `gp` | show the space's next / previous buffer in this pane |
| `ga` | show the buffer this pane showed before |
| `g;` / `g,` | go to an older / newer change in the buffer's changelist (counts work; each change keeps the selections it left, nearby changes on one line merge, at most 100 per buffer, kept until the server stops) |
| `ctrl-z` | suspend neo to the shell (`fg` resumes; the window stays in the server) |

neo asks the terminal for the [kitty keyboard protocol](https://sw.kovidgoyal.net/kitty/keyboard-protocol/) (its "disambiguate" level), so keys a legacy terminal encoding loses still arrive: `ctrl-i` apart from `tab`, `alt-enter` through multiplexers such as tuios. Terminals without it ignore the request.

**Selection**

| Key | Action |
|---|---|
| `v` | toggle Extend mode, where motions extend the selection (`Esc` leaves it) |
| `x` | select the whole line, then grow by a line below (above for a backward selection; count: that many lines) |
| `X` / `alt-x` | grow each selection over its lines in steps: from the first non-blank to the line end, from the line start, then with the line ending / shrink to the whole lines inside |
| `alt-o` / `alt-i` | expand each selection to the enclosing syntax node / shrink it back (undoing `alt-o`), else to the node's first child |
| `alt-n` / `alt-p` | select the next / previous sibling syntax node (the parent's when there is none) |
| `%` | select the whole file (in a terminal with an active command line, the first `%` selects only the scrollback or the command line, and `%%` selects both) |
| `;` | collapse the selection to the cursor |
| `alt-;` | flip the selection's direction |
| `alt-:` | make every selection face forward |
| `C` | copy the selection to the next line (adds a cursor) |
| `,` | keep only the primary selection |
| `alt-,` | remove the primary selection |
| `Tab` | freeze: every selection stays put (drawn as secondary ones) and the primary moves on alone; every key acts on it only. `Tab` again adds it to the frozen ones (still frozen); `Esc` drops it and brings every frozen selection back. The statusline shows `FRZ` (`ModeFreeze`) |
| `(` / `)` | make the previous / next selection primary |
| `s` | select the regex matches inside the selections (an empty regex reuses the last search) |
| `S` | split the selections on a regex |
| `K` / `alt-K` | keep / remove the selections that match a regex |
| `alt-s` | split the selections into lines |
| `_` | trim whitespace from the ends of the selections |
| `&` | align the cursors: pad before each selection so the cursors line up (cursors on the left left-align the text, on the right right-align it) |

**Editing**

| Key | Action |
|---|---|
| `i` / `a` | insert before / after the selection |
| `I` / `A` | insert at line start (first non-blank) / line end |
| `o` / `O` | open a new line below / above |
| `d` | delete the selection (it is yanked first) |
| `c` | change: delete, then enter Insert mode |
| `alt-d` / `alt-c` | delete / change without yanking |
| `y` | yank the selection |
| `p` / `P` | paste after / before |
| `r<c>` | replace every selected char with `<c>` |
| `R` | replace the selections with the register's contents (one value per selection, the last one reused) |
| `\|` / `alt-\|` | pipe each selection through a shell command and replace it with the output / pipe it to the command and drop the output |
| `!` / `alt-!` | insert a shell command's output before / append it after each selection |
| `J` | join the selected lines (at least the cursor's and the next) with single spaces |
| `~` / `g u` / `g U` (`` alt-` ``) | switch case / lowercase / uppercase |
| `ctrl-a` / `ctrl-x` | [dial](#editing-plugins): increment / decrement (count times) the number, date, word, … at or after the cursor |
| `g ctrl-a` / `g ctrl-x` | dial progressively: the nth selection changes n times |
| `ctrl-c` / `space c` | toggle line comments on the selected lines |
| `space C` | toggle a block comment around each selection |
| `m s<c>` / `m d<c>` / `m r<c><c>` | surround: add `<c>` around the selections / delete the surrounding `<c>` / replace it |
| `m f<c>` / `m F<c>` / `m h<c>` | surround: move to the right / left edge of the surrounding `<c>` / highlight its delimiters |
| `>` / `<` | indent / unindent the selected lines (`indent_width` spaces) |
| `"<r>` | use register `<r>` for the next `y`/`d`/`c`/`p` (`"=` first asks for a Lua expression) |

The registers are `"` (default), `a`–`z`, `0` (the last yank to `"`), `1`–`9` (the last nine deletes and changes, newest in `1`; each shifts the others up, whatever register it used, except `_`), `_` (black hole, discards), `%` (the current file's absolute path, read-only), `/` (last search), `@` (the last macro, as key names such as `i h i esc`), `=` (expression: `"=` opens an `=` prompt for a Lua expression, evaluated with the `neo` API, whose value the following `p`/`P`/`R` pastes; a list table gives one value per selection, anything else its `tostring`; an empty line reuses the last value), `+` and `*` (clipboard, see the `clipboard` option). They are shared across every terminal in the session. Waiting for a register after `"` lists each one's description and contents (the black hole and `%` always list).

**History**

| Key | Action |
|---|---|
| `u` / `U` | undo / redo |
| `alt-u` / `alt-U` | step backward / forward in time, across undo branches |
| `Q` | start / stop recording a macro (into register `@`, or `"<r>Q`) |
| `q` | replay the macro (count times; `"<r>q` for another register) |
| `.` | repeat the last change on the current selections: the keys of the last command that edited text (`d`, `c` and what you typed, `r`, `p`, `>`, `ctrl-a`, surround, comments …; not selection moves or `:` commands). A count replaces the change's own, or repeats a change that had none count times |

Each buffer has its own undo tree. One insert session, or one normal-mode command, counts as one step. Undo is per buffer, not per terminal: if two terminals edit the same file, `u` undoes the most recent change to that file, whoever made it.

**Search**

| Key | Action |
|---|---|
| `/` | search forward (regex; `search_backward` is unbound by default, `?` is which-key). The selection moves to the match as you type; `Esc` puts it back. An empty pattern repeats the last search |
| `n` / `N` | next / previous match: moves the primary selection there and keeps the others (Extend mode adds the match as a new selection). The message `search wrapped` means the search went past the end |
| `*` | use the current selection as the search pattern |
| `Esc` | stop highlighting the matches (also `:noh`); when frozen, leave freeze instead |

Every match of the search pattern in view is highlighted (`Search`) while you type it and after a search, until `Esc` or `:noh`.

### Flash

`f` is a [flash.nvim](https://github.com/folke/flash.nvim) jump (the built-in plugin in `runtime/plugin/flash.lua`, so it loads before `init.lua`), live as you type: each character extends the pattern (shown as `⚡ <pattern>` on the message line) and redraws every visible match in the pane at once, highlighted (`FlashMatch`, everything else dimmed to `FlashBackdrop`) with a label over the character just after it (`FlashLabel`; in the cell past the line end when the match ends the line): `a s d f g h j k l`, then the rest of the letter rows and the uppercase alphabet, nearest matches first regardless of direction (before or after the cursor). A label key jumps there (there is no autojump: even a single match waits for its label), `Enter` jumps to the current or first match, `Backspace` edits the pattern and `Esc` cancels. In Extend mode the jump extends the selection. The nearest/current match is highlighted `FlashCurrent` instead and gets no label, and a character that could continue the pattern is never used as a label, so typing is never mistaken for a jump. `/` and `?` searches label their visible matches the same way while you type (without the backdrop): press a label to jump straight there instead of `Enter`. `\` is the fuzzy variant (subsequence match, no backdrop), as in flash.nvim's own `\` binding. Matching follows the `ignorecase`/`smartcase` options (smart-case by default: insensitive unless the pattern has an uppercase letter). Every tiled and docked pane of the window is searched (the focused one first); a label in another pane focuses it. In a search prompt `alt-s` turns the labels off and on (flash.nvim's `toggle`).

`m n` labels every syntax node around the cursor (flash.nvim's Treesitter mode, `S` there): each node gets one label at both its ends, coloured by depth (`FlashRainbow1`..`FlashRainbow6`), and the label key selects the node. `m N` is Treesitter search (`R` there): type a pattern as with `f`, and every node around each visible match is labelled. In a picker list `s` labels the visible items; a label moves to that item. Not ported: remote mode (`r`, neo has no operator-pending mode).

`f` replaces find-char-forward, which stays available as `F`/`t`/`T` for the other directions; bring it back with `neo.keys.normal["f"] = "find_to_forward"` in `init.lua`. (Explorer buffers and picker lists use `F` to filter so `f` remains flash everywhere.)

**Pickers** (see [Pickers](#pickers))

| Key | Action |
|---|---|
| `space f` | files in the project (honouring `.gitignore`) |
| `space /` | live grep |
| `space b` | the space's buffers |
| `space space` | resume the last picker |
| `space w` / `space p` | workspaces (spaces) / projects |
| `space d` / `space D` | diagnostics in this buffer / everywhere |
| `space s s` / `space s S` | symbols in this buffer / the workspace |
| `space s r` | recent files (`space r` is rename, below) |
| `space s j` / `space s u` | jumps / this buffer's undo history |
| `space s k` / `space s o` / `space o` | keymaps / options |
| `space s a` | actions: description, `:` commands and keys of each; Enter runs it |
| `space s H` / `space s n` / `space s i` / `space s M` / `space s m` | highlights / notifications / icons / man pages / marks |
| `space u C` | themes (applying one previews it live) |
| `space :` | command history (confirm runs it) |
| `space T` | filetypes (sets this buffer's) |
| `gr` | references to the symbol under the cursor |
| `space .` / `space S` | a scratch buffer |
| `space e` | toggle the file explorer (see [Explorer](#explorer)) |

**Language servers** (see [Language servers](#language-servers))

| Key | Action |
|---|---|
| `gd` / `gD` | go to the definition / declaration of the symbol under the cursor (several results open a picker) |
| `gy` / `gi` | go to its type definition / implementation |
| `space k` | show its documentation (hover) in a popup; any key closes it |
| `space r` | rename the symbol everywhere (prompts for the new name) |
| `space a` | pick a code action (quick fix, refactor…) for the selection |
| `space h` | select every reference to the symbol in this buffer |
| `=` | have the language server format the selection (one selection only) |
| `]d` / `[d` | select the next / previous diagnostic (wrapping), showing its message |
| `]D` / `[D` | select the last / first diagnostic |
| `ctrl-b` / `ctrl-f` | jump back / forward through the pane's jumplist |
| `alt-enter` | in a [multibuffer](#multibuffers): open the excerpt under the cursor in its file |

**Windows and panes**

| Key | Action |
|---|---|
| `ctrl-w v` / `ctrl-w s` | split vertically / horizontally |
| `ctrl-w h/j/k/l` | move focus between panes |
| `ctrl-w H/J/K/L` | swap the pane with its neighbor |
| `ctrl-w >` / `<` / `+` / `-` | grow / shrink the pane (a count multiplies) |
| `ctrl-w =` | give every pane an equal share |
| `ctrl-w r` | resize submode: `h/j/k/l` (`H/J/K/L` by 5), `=`, `z`; any other key leaves |
| `ctrl-w z` / `alt-m` | zoom the pane (show it alone); again to restore |
| `alt-z` | zen mode: the buffer in a centred float, bufferline and statusline hidden |
| `ctrl-w q` | close the pane (the last one detaches) |
| `ctrl-w Q` | close the window |
| `ctrl-w X` | close the space |
| `ctrl-w Z` | detach |

### Insert mode

Type to insert. `Enter` inserts a newline, `Tab` a tab, and `Backspace` / `Delete` delete. With `autopairs` (on by default), typing `(`, `[`, `{`, `"`, `'` or `` ` `` also inserts its closer (not before a word char, and a quote not after one or inside a string or comment), typing a closer over the same char steps over it, `Backspace` between an empty pair deletes both and `Enter` between brackets opens an indented line. `ctrl-w` deletes the word before the cursor, `ctrl-u` back to the line start and `ctrl-k` to the line end. After a snippet expands (a completion item or one from the runtime path's `snippets/`), `Tab` / `Shift-Tab` jump between its stops (mirrored stops change together, typing on a placeholder replaces it). `alt-k` shows or hides signature help. The arrows, `Home` and `End` move. `Esc` returns to Normal mode.

With a language server, completions pop up as you type (see [Language servers](#language-servers)); `ctrl-x` asks for them at once. While the menu is open, `Tab` / `shift-Tab`, `ctrl-n` / `ctrl-p` or the arrows pick an item, `Enter` or `ctrl-y` inserts it, and `ctrl-e` closes the menu. Nothing is picked at first, so `Enter` still inserts a newline until you pick one.

### Commands (`:`)

| Command | Action |
|---|---|
| `:w [path]` / `:write` | save (or save as `path`) |
| `:wq` / `:x` | save, then close the pane |
| `:q` / `:quit` | close the pane (the last one detaches) |
| `:qa` / `:quit-all` | detach (the server keeps running) |
| `:e <path>` / `:edit` / `:o` / `:open` | open a file in the current pane (a directory opens its [explorer](#explorer)) |
| `:vs [path]` / `:vsplit` | vertical split, optionally opening `path` |
| `:sp [path]` / `:split` | horizontal split, optionally opening `path` |
| `:close-space` | close this space |
| `:rename-space [name]` | rename the current space; no name restores the directory name |
| `:space <name-or-path>` / `:workspace <name-or-path>` | switch to a space by name/id, a remote space (`<remote>:<space>` or `local:<space>`), or open a directory as a space |
| `:connect <host> [session]` | connect to a configured `[remote.<name>]` alias or ad-hoc SSH host and switch to it |
| `:disconnect <name>` | disconnect a remote server connection |
| `:detach` | detach this terminal, keeping everything |
| `:kill-server` | stop the session server (`:kill-server!` discards unsaved changes) |
| `:restart` | restart the session server (picking up a rebuilt `neo`): the session, unsaved text included, is saved and restored, and each terminal reattaches to its space; remote clients are not followed |
| `:earlier [n]` / `:later [n]` | step through history by time |
| `:format` / `:fmt` | have the language server format the buffer |
| `:rename <name>` | rename the symbol under the cursor everywhere |
| `:move <path>` | move the file (language servers are told) |
| `:cd [dir]` / `:pwd` | change / show the space root (relative paths resolve against it; no argument: home) |
| `:version` | show the current version |
| `:wa` / `:write-all` | save every modified buffer that has a file |
| `:bn` / `:bnext`, `:bp` / `:bprev` | show the space's next / previous buffer |
| `:bd [buf]` / `:bdelete` / `:buffer-delete` | delete any buffer (current, or by id, path, or name; `:bd!` discards unsaved changes) |
| `:reload` | re-read the file from disk, as one undoable change (`:reload!` discards unsaved changes) |
| `:reload-all` | reload every buffer that has a file, skipping modified ones (`:reload-all!` doesn't skip) |
| `:lsp-info` | show the buffer's language servers, their state and root |
| `:inspect` / `:inspect-tree` | show the tree-sitter highlight captures, or the node path, at the cursor in a popup (`space u i` / `space u t`) |
| `:edit-query` | open the buffer language's `highlights.scm` from the runtime path (`space u T`) |
| `:lsp-stop [name]` / `:lsp-restart [name]` | stop / restart the buffer's language servers, or every one called `name` |
| `:set <option> <value>` (or `:set <option>=<value>`) | set an [option](#options) for this terminal only; an invalid value changes nothing |
| `:reload-config` | re-read `config.toml` and `init.lua` (see [Configuration](#configuration)), and reload parsers, queries and themes |
| `:lua <code>` | run Lua in this window (see [Lua](#lua-initlua)) |
| `:Pack` | the [plugin manager's](#plugins) status float (`q` closes, `r` refreshes) |
| `:PackSync` / `:PackInstall [name]` / `:PackUpdate [name]` / `:PackClean` / `:PackRestore` | install+update+clean / install missing / update to the spec's ref / remove undeclared plugins / check out the lockfile's commits (see [Plugins](#plugins)) |
| `:noh` / `:nohlsearch` | stop highlighting search matches |
| `:pipe <cmd>` / `:pipe-to <cmd>` | `\|` / `alt-\|` with `<cmd>` |
| `:insert-output <cmd>` / `:append-output <cmd>` | `!` / `alt-!` with `<cmd>` |
| `:sh <cmd>` / `:run-shell-command <cmd>` | run `<cmd>` and show its output in a popup |
| `:s/pat/repl/[flags]` | replace `pat` (a search regex; empty: the last search) with `repl` on the selections' lines; `:%s` on every line. Any non-alphanumeric delimiter. `repl`: `&` or `\0` the match, `\1`..`\9` groups, `\n` a line break, `\&`, `\\` and the escaped delimiter literal. Flags: `g` every match on a line (else the first), `i`/`I` ignore/match case (else `ignorecase`/`smartcase`). One undo step. While typing it, matches are highlighted and the changed lines are previewed in a box at the bottom (`Substitute`) |
| `:term [cmd]` / `:terminal [cmd]` | open a [terminal buffer](#terminal-buffers) running `$SHELL` (or `cmd`) |
| `:rename-terminal [name]` | name the focused terminal buffer; no name restores `<cwd>: <process>` |

Inside the prompt, these keys edit the line: `←`, `→`, `Home`, `End`, `Backspace`, `Delete` and `ctrl-u` (clear). `Enter` runs the command. `Esc` cancels, as does `Backspace` on an empty line.

Every [action name](#key-bindings) is a command too: `:goto_next_buffer` does what `:bn` and `g n` do (no count or arguments; actions that read the next key, such as `find_to_forward`, need a key). So are custom actions added with `neo.api.add_action`. The `actions` picker (`space s a`) lists each action with its `:` aliases and keys.

In the `:` prompt, a popup of fuzzy matches (fzf-style: `'exact`, `^prefix`, `suffix$`, `!not`, smart case) for the word before the cursor opens as you type: a command or action name (with the action's description), an [option](#options) name (with its current value and range) or boolean value (`true`/`false`) after `:set`, a buffer name after `:bd`, or a file path (relative to the space root) after `w`, `e`, `o`, `sp`, `vs` and their long forms. Matched characters are highlighted (`PickerMatch`). Nothing is picked at first, so `Enter` runs the line as typed and `↑` / `↓` still walk history. `Tab` / `shift-Tab` or `ctrl-n` / `ctrl-p` pick a match (then `↑` / `↓` move too), `Enter` accepts the pick, `ctrl-y` accepts the pick or the first match, `Tab` on a single match inserts it, and `Esc` or `ctrl-e` closes the popup without leaving the prompt. Dotfiles are offered only once you type the leading `.`.

After a prefix key such as `g` or `ctrl-w`, a which-key popup at the bottom right lists the keys that can follow and the action each runs. `?` shows it for the current mode and pane (the explorer's, a terminal's and the buffer's own keys included), `ctrl-?` (or `f1` in the `:` / `/` prompt) for every bound sequence of every mode, plus the prompt's own keys when a prompt is open; either closes on the next key, which still runs. The popup is at most two thirds of the screen wide and half its height; when there is more, its last row shows the position and `ctrl-d` / `ctrl-u` scroll it half a page (also after a prefix, unless the prefix binds them). `ctrl-?` needs the kitty keyboard protocol (neo asks for its alternate keys). The `keymaps` picker (`require("neo.picker").pick("keymaps")`) lists every binding; Enter runs it.

### UI and LSP extras

- **Bufferline:** each tab is the file's name, a pin and `[+]` when modified. When several tabs share a name, each also shows its directory, dimmed and shortened fish-style (`s/c/mod.rs`: relative to the space root, absolute with `~` outside it), with more letters where one can't tell them apart (`s/ls/mod.rs`, `s/lu/mod.rs`). `alt-P` pins the buffer (pinned tabs come first), `ctrl-H` / `ctrl-L` move the tab, and a middle or right click closes it.
- **Mouse:** a click focuses a pane and places the cursor, a double click selects the word under the pointer (like `miw`: a word, punctuation or whitespace run), a triple click its line, and a drag extends the selection; clicks on one cell within 400 ms count together. A middle click pastes the primary selection (`*`) before the clicked cell (Helix's `middle_click_paste`); a right click in a pane does nothing. The wheel scrolls the pane under the pointer. `:set mouse=off` (or `space u m`) releases the mouse to the terminal emulator, so its own selection works without shift-drag; `:set mouse` captures it again.
- **Breadcrumbs:** `:set winbar` puts `path ❯ symbol ❯ symbol` atop each file pane (tree-sitter nodes with a `name` field); `space ;` picks one to jump to. Lua: `neo.breadcrumbs()`.
- **Toasts:** `neo.toast(msg, { level, title, timeout })` shows a box top-right; LSP info/warning messages arrive as toasts and `$/progress` shows bottom-right. `space n` dismisses, `space N` lists the history. `dd(...)` toasts inspected values, `bt()` a traceback, `dc(...)` pastes them below the cursor line, `ds(...)` shows them in a float.
- **Which-key:** `f1` lists this context's keys, `shift-f1` every binding. Lua bindings take labels: `neo.keys.normal["space x"] = { group = "extras" }`, `neo.keys.normal["space x a"] = { fn, desc = "do it" }`.
- **LSP decorations:** semantic tokens style text (`@lsp.type.<type>`, `@lsp.mod.<mod>`, `@lsp.typemod.<type>.<mod>`, each with a `.<lang>` variant); references of the symbol under the cursor highlight (`LspReference{Text,Read,Write}`, option `references_highlight`) and `] ]` / `[ [` jump between them; `:set inlay_hints` (or `space u h`) shows inlay hints, hidden while inserting; `:set diagnostic_lines` shows the cursor line's diagnostics in full below it.
- **LSP pickers and files:** `g I` / `g O` list incoming / outgoing calls. `:move <path>` (and `space R`) moves the file, telling servers (`willRenameFiles` edits are applied); explorer moves tell them too. The rename prompt previews the new name at each reference; the code action menu shows the selected action's edit as a diff.
- **Server capabilities:** `[lsp.ty] capabilities = { allow = ["hoverProvider"] }` (or `deny = [...]`) limits what neo uses from a server.
- **Completion:** words of open buffers, paths after a `/`, and snippets (`snippets/<lang>.json` in VSCode format, or a friendly-snippets checkout with its `package.json`, under any runtime dir) join the servers' items, which come first. Rows show kinds (with icons under `nerd_font`).
- **Command line:** `Up` / `Down` walk the `:` (or `/`) history, matching what's typed; `Tab` after `:bd` completes buffer names and in `/` completes buffer words.
- **Formatters:** `space F` formats with the filetype's external formatters (`require("neo.format").setup { formatters_by_ft = …, formatters = … }`; defaults for shfmt, prettierd, nixfmt, ruff, fish_indent, rustfmt, mojo, taplo), else the language server; they also run before each write (`format_on_save = false` turns that off). `space u F` shows what would run. `neo.system(cmd, opts)` runs a command to completion.
- **Lua sources:** `require("neo.lint").linters.<ft> = { cmd, pattern }` lints on open and save (`fish -n` built in) via `neo.set_diagnostics`; `space k` tries Lua hover providers (`$VAR` shows its value) before LSP hover. `space v` picks a Python virtualenv and points the Python servers at it.

## Configuration

neo's config directory is `$XDG_CONFIG_HOME/neo` (only if that path is absolute), else `$HOME/.config/neo`. It holds `config.toml`, `init.lua` (see [Lua](#lua-initlua)) and a `lua/` directory for your Lua modules. Missing files mean the defaults. The **server** reads both files at startup and reloads them on its own when `config.toml`, `init.lua` or anything under `lua/` or `themes/` changes on disk (checked every half second; every attached terminal shows the outcome). `:reload-config` reloads by hand, which is still needed for other runtime directories (parsers, queries). The config is per session: it applies to every terminal attached to that server.

If the file is broken (bad TOML, an unknown key or option, an unknown action name, an unparsable key string, an out-of-range value), the **whole file** is rejected. On reload the previous config stays active and the window shows `config: <error>`. At server start the defaults apply instead, and every window attaching shows `config: <error>` until a good reload.

```toml
[options]
tab_width = 2

[keys.normal]            # applies to Normal and Extend mode
"ctrl-s" = "write"
"space w" = ":w"         # a ":" prefix runs a typed command, if it yields exactly one action
"g d" = false            # false removes a default binding
"space x" = { action = "undo", desc = "Undo it" }   # desc labels the key in which-key
"space g" = { group = "git" }                       # names a prefix
"space y" = "my_action"  # an action init.lua adds with neo.api.add_action

[keys.extend]            # Extend mode only; applied after [keys.normal]
[keys.insert]
```

Insert-mode bindings are single keys bound to plain actions.

Besides `[options]`, `[keys.normal]`, `[keys.extend]` and `[keys.insert]`, the file takes `[keys.terminal]` (Normal/Extend keys in terminal buffers), `[keys.explorer]`, the top-level keys `theme`, `runtimepath` and `auto_install`, and the tables `[highlight.<group>]`, `[filetype.extension]`, `[filetype.filename]` and `[grammar.<lang>]` (see [Syntax highlighting and themes](#syntax-highlighting-and-themes)), `[lsp.<name>]` (see [Language servers](#language-servers)), and `[remote.<name>]` (SSH remotes with `host`, optional `session` defaulting to `"default"`, and optional remote `command` binary path). Key overrides are applied on top of the built-in keymap, so you only list what you change.

### Include

`config.toml` can be split into several files:

```toml
[include]
files = ["keys.toml", "lsp/servers.toml", "conf.d/*.toml"]

[include.optional]
files = ["~/.config/neo/local.toml", "$HOSTNAME.toml"]
```

Paths are relative to the file that has the `include`; `~`, `$VAR` and `${VAR}` expand (an unset variable is an error). Included files are applied in list order (`files`, then `optional.files`), and the including file is applied last: tables merge by key, arrays and plain values are replaced by the last file that sets them. An entry may be a glob: `*`, `?` and `[...]` match within one path component, `**` any number of directories, `{a,b}` either; its matching files apply in path order (so `conf.d/10-*.toml` before `conf.d/20-*.toml`), and a glob in `files` must match at least one file. A file created or removed under a glob reloads the config. Included files may include others; a cycle is an error. A missing `files` entry is an error; a missing optional file is skipped but watched, so creating it later reloads the config, as does editing any included file. Every file must be a valid config on its own (keys and types are checked in each, with its name, line and column in the error); an error in any of them rejects the whole config, like a broken `config.toml`.

### Options

| Option | Range | Default | Meaning |
|---|---|---|---|
| `tab_width` | 1-16 | 4 | display width of a tab character |
| `indent_width` | 1-16 | 4 | spaces per `>` / `<` step |
| `detect_indent` | on/off | on | take `expandtab`, `indent_width` and `tab_width` from each file's own indentation when it's read (tabs vs spaces, and the most common space step: 2, 3, 4 or 8). Beats `config.toml`, Lua and filetype settings; `:set` and buffer-local options still win |
| `scrolloff` | 0-50 | 5 | lines kept visible around the cursor (still clamped to `(pane height - 1) / 2`) |
| `cursorline` | on/off | off | highlight the cursor's line (`CursorLine`) in the focused pane outside Insert mode; explorer panes always do |
| `list` | on/off | off | show invisible whitespace characters (`listchars`, `Whitespace` / `NonText`) |
| `listchars` | string | `tab:> ,trail:-,nbsp:+` | markers for `list`: `tab` (2–3 chars), `trail`, `nbsp`, `extends`, `precedes` |
| `signcolumn` | `auto`/`yes`/`no` | `auto` | the gutter reads `signs \| number \| git \| fold`: the 2-cell sign column (diagnostics, marks, extmark signs), a 1-cell git column (`sign_pos = "right"` signs) and a 2-cell fold column (an icon, `›` closed or `⌄` open, on each fold's first line, and a space; icons need `foldenable`). `yes` reserves all three; `auto` shows each while it has content (signs, right signs, folds), the fold column with the git column too; `no` hides them |
| `wrap` | on/off | off | soft-wrap long lines onto continuation rows instead of horizontal scrolling (`gj`/`gk` move by display row) |
| `linebreak` | on/off | off | when wrapping, break at whitespace where it fits instead of mid-word |
| `breakindent` | on/off | off | indent wrapped continuation lines to the line's indent |
| `foldenable` | on/off | on | enable folding; closed folds hide their lines behind their first line |
| `fold_icons_cursorline` | on/off | off | show fold icons on the cursor's line only |
| `foldmethod` | `indent`/`syntax` | `indent` | fold ranges from indentation, or from `@fold` captures in `folds.scm` |
| `foldlevel` | 0-99 | 99 | folds deeper than this start closed (99: all open; `zM` closes all, `zR` opens all) |
| `sticky_context` | 0-20 | 0 | pinned fold-ancestor lines above the cursor view (0: off) |
| `indent_guides` | on/off | on | vertical guides on indent steps, except the first column (`SnacksIndent1`..`8`; the cursor block's guide is `SnacksIndentScope1`..`8`); also `[filetype.options.<lang>]` / `neo.bo` |
| `rainbow_delimiters` | on/off | off | colour `@punctuation.bracket` spans by nesting depth (`RainbowDelimiterRed`/`Yellow`/`Blue`/`Orange`/`Green`/`Violet`/`Cyan`) |
| `nerd_font` | on/off | off | draw [Nerd Font](https://www.nerdfonts.com) icons: devicons in the explorer and the `filename_first` files picker, folder, git status, branch, pin, lock and completion-kind icons, todo signs. Off, each has a plain stand-in (`▾`/`▸` folders, no file icon, git status letters `A`/`D`/`R`/`U`, `git:`, `^`, `[RO]`, `[sudo]`, kind names, `●`). There's no reliable way to ask a terminal which font it uses, so turn it on yourself: `nerd_font = true` under `[options]` in `config.toml`, or `neo.o.nerd_font = true` in `init.lua` |
| `scrollbar` | on/off | on | a scrollbar on the pane's right edge showing the visible window (`ScrollbarThumb`), hidden while the buffer fits |
| `mouse` | on/off | on | capture the mouse (clicks, drags, the wheel); off lets the terminal emulator select and copy text without shift-drag (`space u m`) |
| `dim_scope` | on/off | off | dim (`Dim`) lines outside the cursor's innermost fold |
| `bigfile_threshold` | 0-100000000 | 1500000 | buffers over this many bytes get no syntax and no guides/rainbow/scrollbar/dim |
| `autopairs` | on/off | on | insert and delete bracket and quote pairs together in Insert mode |
| `ignorecase` | on/off | on | search (`/`, `?`, flash) ignores case |
| `smartcase` | on/off | on | with `ignorecase`, a pattern containing an uppercase letter is case-sensitive (both on: smart-case search, the default) |
| `number` | on/off | on | show line numbers in a gutter (with `relativenumber`, the cursor line shows its absolute number) |
| `relativenumber` | on/off | on | other lines show their distance from the cursor line; with `number` off the cursor line shows `0` (both on by default: relative numbers with the current line absolute) |
| `bufferline` | on/off | on | show a tab per file and terminal buffer on the top row; click a tab to show its buffer |
| `bufferline_auto_hide` | on/off | on | hide the bufferline while there is only one tab |
| `auto_close_terminal` | on/off | on | close terminal buffers and panes/panels automatically when their process exits |
| `statusline` | on/off | on | show a statusline on the window's last row: mode, `session:` space (cwd when it differs), branch, git status, file | filetype, selections, progress, position. Messages and the `:`/`/` prompt show right above it, over the panes' last row, only while there is one |
| `pane_statusline` | on/off | off | one statusline per tiled pane (Helix style) instead of one for the window; messages and the prompt then show on the very bottom row |
| `cursorblink` | on/off | off | blink the cursor |
| `which_key_columns` | 0-20 | 1 | most columns of entries in the which-key popup; `0` fits as many as the popup's width allows |

All values are integers except the on/off ones, which take `true`/`false`/`on`/`off`/`1`/`0` (`:set <name>` alone turns them on). Each source can set any subset. From lowest to highest precedence:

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

`[keys.normal]` rebinds Normal and Extend together. Use `[keys.extend]` to change only Extend; it is applied afterwards, so it wins. `[keys.explorer]` binds Normal and Extend keys in [explorer](#explorer) buffers only, tried before the others there. Binding a key that is a prefix of other bindings (or vice versa) replaces the old tree there.

Action names:

**Motion:** `move_char_left` `move_char_right` `move_line_down` `move_line_up` `move_next_word_start` `move_prev_word_start` `move_next_word_end` `move_next_long_word_start` `move_prev_long_word_start` `move_next_long_word_end` `move_line_start` `move_line_end` `move_file_start` `move_file_end` `move_first_non_whitespace` `scroll_half_page_down` `scroll_half_page_up` `page_down` `page_up` `scroll_down` `scroll_up` `align_view_center` `align_view_top` `align_view_bottom` `goto_window_top` `goto_window_center` `goto_window_bottom` `save_selection` `goto_next_buffer` `goto_previous_buffer` `goto_last_accessed_file` `repeat_last_motion` `match_brackets` `record_macro` `replay_macro` `repeat_last_change`

**Find and replace (wait for one more key):** `find_to_forward` `find_till_forward` `find_to_backward` `find_till_backward` `replace_char` `select_register`

**Insert and edit:** `insert_before` `insert_after` `insert_line_start` `insert_line_end` `open_line_below` `open_line_above` `exit_insert` `insert_newline` `insert_tab` `delete_backward` `delete_forward` `delete` `change` `yank` `delete_selection_noyank` `change_selection_noyank` `paste_after` `paste_before` `indent` `unindent` `replace_with_yanked` `shell_pipe` `shell_pipe_to` `shell_insert_output` `shell_append_output` `join_selections` `switch_case` `switch_to_lowercase` `switch_to_uppercase` `increment` `decrement` `delete_word_backward` `delete_to_line_start` `delete_to_line_end`

**Selection:** `toggle_extend` `select_line` `select_all` `collapse_selection` `flip_selection` `keep_primary` `remove_primary` `copy_selection_below` `rotate_selections_forward` `rotate_selections_backward` `ensure_selections_forward` `extend_to_line_bounds` `shrink_to_line_bounds` `select_regex` `split_selection` `keep_selections` `remove_selections` `split_selection_on_newline` `trim_selections` `align_selections`

**History:** `undo` `redo` `earlier` `later` (each steps by one)

**Search and prompt:** `search_forward` `search_backward` `search_next` `search_prev` `search_selection` `command_prompt`

**Panes, windows, files:** `split_vertical` `split_horizontal` `focus_left` `focus_down` `focus_up` `focus_right` `swap_left` `swap_down` `swap_up` `swap_right` `resize_wider` `resize_narrower` `resize_taller` `resize_shorter` `equalize_panes` `zoom_pane` `pin_buffer` `move_tab_left` `move_tab_right` `dismiss_toasts` `goto_next_reference` `goto_prev_reference` `toggle_signature` `close_pane` `delete_buffer` `delete_buffer_force` `close_window` `close_space` `rename_space` `write` `write_quit` `write_all` `detach`

**Language servers and jumps:** `goto_definition` `goto_declaration` `goto_type_definition` `goto_implementation` `hover` `format` `format_selections` `completion` `rename_symbol` `code_action` `select_references` `goto_next_diagnostic` `goto_prev_diagnostic` `goto_first_diagnostic` `goto_last_diagnostic` `jump_backward` `jump_forward`

**Multibuffers:** `open_excerpt`

**Explorer:** `explorer_open` `explorer_multibuffer` `explorer_parent` `explorer_toggle_hidden` `explorer_toggle_ignored` `explorer_toggle_regex` `explorer_toggle_collapse` `explorer_toggle_preview` `filter_items`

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
  neo.keymaps()                           -- every binding: { mode, keys, desc, fn? }
  neo.actions()                           -- every action: { name, desc, commands, keys = { { mode, keys } } }
  neo.notify(neo.mode() .. " " .. count)  -- message line; neo.notify(msg, true) shows an error
end
local m = require("mine")                 -- loads lua/mine.lua from the config directory
```

`neo.text()` returns the focused buffer's text, `neo.path()` its path (or nil) and `neo.mode()` the mode (`"normal"`, `"insert"`, `"extend"`). `neo.cmd`, `neo.action`, `neo.notify` and these readers need a window, so they only work in a bound function or `:lua`, not while `init.lua` itself runs. `neo.o` and `neo.keys` work everywhere; at runtime they change the whole session. `print` writes to the server log. `neo.api` holds the highlighting, theme and grammar functions (see [Lua API](#lua-api)).

If `init.lua` raises an error, the whole file is rejected, like a broken `config.toml`: on reload the previous Lua state and settings stay, and the window shows `init.lua: <error>`. At server start the runtime plugins (textobjects) still load without it. `:reload-config` reruns `init.lua` in a fresh Lua state. Errors in a bound function or `:lua` show as `lua: <error>`. Lua can't run more Lua (`neo.cmd("lua …")` inside Lua is an error). There is no time limit: a Lua infinite loop hangs the server.

> **LuaLS completion:** `runtime/lua/meta/neo.lua` provides `---@meta` annotations for `neo.*`. Point `Lua.workspace.library` (or `.luarc.json`) at `$NEO_RUNTIME/lua` for editor type checking in your `init.lua`.

## Plugins

A plugin manager in the style of [lazy.nvim](https://github.com/folke/lazy.nvim) lives in `runtime/lua/neo/plugins.lua`. Declare plugins as specs in `init.lua`; git plugins clone into `$XDG_DATA_HOME/neo/plugins/<name>` (else `~/.local/share/neo/plugins`), and pinned commits go to `pack-lock.json` in the config directory.

```lua
require("neo.plugins").setup({
  "owner/repo",                                        -- github.com shorthand
  { "owner/repo", branch = "dev" },
  { url = "https://example.com/repo.git", name = "repo" },
  { dir = "~/code/my-plugin" },                        -- local, never cloned
  { "owner/big", lazy = true, keys = { "space b" },
    dependencies = { "owner/dep" }, opts = { ... } },
  { "owner/ft", ft = "lua", config = function(p, opts) ... end },
}, { install_missing = true })                         -- opts optional
```

Spec fields: `name`, `url`, `dir`, `dependencies` (specs, loaded first), `enabled`/`cond` (bool or function), `lazy`, `priority` (default 50), `branch`/`tag`/`version`/`commit`, the lazy triggers `ft`, `event`, `keys`, `cmd`, and the hooks `init(p)` (runs at setup for every installed plugin), `config(p, opts)`, `opts` (table or `function(p, opts) -> table`), `main` (a module whose `setup(opts)` runs when there is no `config`; guessed from the plugin name when `opts` is given), and `build` (function, or a shell string run in the plugin dir after an install or an update changes it). Several fragments for one plugin merge: scalar fields are overridden, list fields extended.

Loading a plugin loads its dependencies first, sources its `plugin/**/*.lua` files (sorted), then runs `config` or `main.setup(opts)`. Plugins with no triggers (or `lazy = false`) load during `setup`, highest priority first. The rest wait for a trigger: a key stub (`keys = { "space b" }`, `{ "space b", handler }`, or `{ "space b", mode = "insert" }` — a string entry re-dispatches to the binding the plugin installs while loading), a filetype (`ft = "lua"`) or event (`event = "BufOpen"`, any `neo.on` event, plus `"VeryLazy"` for after the start plugins), a `:Command` stub (`cmd = "Zap"`), or `require()` of one of the plugin's modules (scanned from its `lua/`, plus `main`). Installed plugin dirs are on the runtime path, so their `lua/`, `queries/`, `parser/` and `themes/` work like any runtime dir's.

Refs and the lockfile: `branch`, `tag`, `version` (a tag, or a `*` pattern resolved to the newest matching tag), and `commit` choose what to check out. A fresh clone checks out the lockfile's commit when the spec pins nothing, so installs are reproducible; `:PackUpdate` moves to the spec's ref and rewrites the lock; `:PackRestore` checks locked commits back out; `:PackClean` removes plugin dirs no spec claims. `:Pack` opens a status float (`q` close, `r` refresh) listing each plugin's ref, commit and state. Git work runs through `neo.system` and blocks the editor for its duration (`timeout_ms` in setup opts, default 300000 per git operation); a failed clone is removed. Set `install_missing = false` to never clone at startup.

Plugins are neo Lua, written against the `neo.*` API below — Neovim plugins (using `vim.*`) do not run unmodified. A plugin that wants a `:` command registers its handler while loading, `require("neo.plugins").register_command("Zap", function(args) ... end)`; a capitalised `:Zap` then loads its plugin and calls the handler with the raw arguments (built-in commands win).

## Syntax highlighting and themes

neo highlights with [tree-sitter](https://tree-sitter.github.io) and follows **Neovim's conventions**: nvim-treesitter's capture names, predicates and directives, nvim's query-file rules (`; extends`, `; inherits:`) and nvim-style highlight groups and namespaces. Query files written for Neovim work unchanged. Grammars are native shared objects loaded at runtime. None is compiled into neo. Truecolor output is assumed.

### Runtime path

neo looks for `parser/`, `queries/` and `themes/` in these directories, in order:

1. the config directory (`$XDG_CONFIG_HOME/neo`, else `~/.config/neo`): your own queries and themes
2. the site directory (`$XDG_DATA_HOME/neo/site`, else `~/.local/share/neo/site`): where the installer writes
3. the entries of the top-level `config.toml` key `runtimepath`, in order. Each must be absolute or start with `~`.
4. the system runtime directory (see [Build and run](#build-and-run)), last, so your files override it.

```toml
runtimepath = ["~/.local/share/nvim/site"]   # e.g. reuse nvim's parsers
```

Each directory's `lua/` is also on Lua's `package.path`, in the same order, ahead of LuaJIT's defaults.

**Plugins.** Before `init.lua` runs, in every new Lua state, neo sources the system runtime's `plugin/*.lua` in file-name order. (Only the system runtime's `plugin/` is sourced.) The bundled `plugin/textobjects.lua` defines the [textobject](#textobjects) keys, so `init.lua` can add to or override them. A plugin error shows as `runtime: <file>: <error>`, its changes are rolled back, and `init.lua` still loads.

A parser is `parser/<lang>.so` in the first directory that has one. Language names (in filetype tables, injections and grammar entries) must match `[A-Za-z0-9_-]+`.

### Filetypes

A buffer's language comes from its file name, then its extension. neo has a built-in table of common ones (`rs`→rust, `py`→python, `sh`→bash, `toml`, `lua`, `Makefile`→make, systemd units and podman quadlets (`.service`, `.timer`, `.socket`, `.container`, …)→ini, …). Add to it or override it:

```toml
[filetype.extension]
xsh = "xonsh"

[filetype.filename]
".bashrc" = "bash"
```

Precedence: your file names, built-in file names, your extensions, built-in extensions, then a `#!` shebang line (`/usr/bin/env` aware; `python3.11` counts as python). Template suffixes are handled specially: a trailing `.tera` means the `tera` language, and a trailing `.tmpl` is stripped and the rest re-detected (`foo.toml.tmpl` is toml). A language with no parser stays unhighlighted, with no message. `:w <newpath>` re-detects the language.

### Files without a grammar

A file with no filetype gets simple pattern highlighting from `runtime/lua/neo/simple_syntax.lua` (extmarks, re-made on each edit; buffers over 5000 lines stay plain): `fstab`/`mtab`/`crypttab`, `hosts`, crontabs (`crontab`, `/etc/crontab`, `cron.d/`, `spool/cron/`), `.env`/`.env.*`/`*.env`/`.envrc`, ignore files (`.gitignore`, `.dockerignore`, …), `passwd`/`group`/`shadow`, and `key = value` config (`*.conf`, `*.cfg`, `*rc`, anything under `/etc/`). Add your own in `init.lua`:

```lua
local ss = require("neo.simple_syntax")
ss.filenames["myapp.rc"] = "conf"                 -- reuse a definition (by basename or full path)
ss.defs.mine = function(line, add)                -- add(start, end_exclusive, group), 1-based bytes
  local s, e = line:find("^%w+")
  if s then add(s, e + 1, "@keyword") end
end
ss.filenames["notes.mine"] = "mine"
```

Mapping the file to a tree-sitter language (`[filetype.filename]`) turns this off for it.

### Installing grammars

```sh
neo --install-grammar python toml bash   # install (or update) these
neo --install-grammar                    # reinstall every grammar in site/parser/
```

The installer runs in the client process and needs `git` and the [`tree-sitter` CLI](https://github.com/tree-sitter/tree-sitter/tree/master/cli). Grammar sources come from a pinned commit of [nvim-treesitter](https://github.com/nvim-treesitter/nvim-treesitter) (its `parsers.lua`), fetched into `$XDG_CACHE_HOME/neo/nvim-treesitter` (else `~/.cache/neo/nvim-treesitter`). For each language, plus its `requires` and the languages its queries `; inherits:`, it fetches the grammar repo at its pinned revision, builds it with `tree-sitter build` (after `tree-sitter generate` when the entry asks for it), installs `site/parser/<lang>.so` and copies nvim-treesitter's `queries/<lang>/*.scm` to `site/queries/<lang>/`. It also fetches [nvim-treesitter-textobjects](https://github.com/nvim-treesitter/nvim-treesitter-textobjects) at a pinned commit and copies its `textobjects.scm` for the language (the one a language lacks is simply skipped). A failed textobjects fetch fails that install. The parser is written to a temp file and renamed into place, so a running server is unaffected until it reloads the language. A parser reinstalled at a path the server already loaded is loaded from a uniquely named copy, so the new build takes effect without a restart.

It prints progress and exits with `0` on success, `3` when every failure is an unknown language, `4` when `git` or `tree-sitter` is missing, and `1` otherwise. After a failed language it keeps going with the others. A missing tool stops it at once.

**User grammars.** For a language nvim-treesitter lacks, or to replace its entry, add a `[grammar.<lang>]` table:

```toml
[grammar.xonsh]
url = "https://github.com/FoamScience/tree-sitter-xonsh"
revision = "<commit>"    # optional; or branch = "<name>"; else the default branch
# location = "subdir"    # optional: the grammar's directory inside the repo
# generate = true        # optional: run tree-sitter generate first
# generate_from_json = false
# requires = ["python"]  # optional: install these first
queries = "queries"      # optional: copy the repo's queries/ to site/queries/xonsh/
```

User grammars bring no queries unless `queries` names a directory in the repo. Otherwise keep them in `~/.config/neo/queries/<lang>/`. The installer reads `[grammar.*]` from `config.toml`, never from `init.lua`.

**Auto-install.** With the top-level `auto_install = true` (the default), the server installs a missing grammar in the background the first time a buffer (or an injection) needs it. It does the same when neo's own copy was built from a different source: another `[grammar.*]` url or revision, or another nvim-treesitter pin after a neo upgrade. A parser found in a `runtimepath` directory neo didn't install, such as nvim's, is never replaced. The server runs `neo --install-grammar <lang>` as a child process, whose output goes to the server log, and keeps editing meanwhile. One install runs at a time; others wait their turn, and a manual `neo --install-grammar` waits for a running one (they share a lock in the cache directory). Windows showing that language say `installing grammar <lang>…`, then `grammar <lang> installed`, and the affected buffers are reparsed. A failure shows `treesitter: install <lang> failed: <reason>` and that language isn't retried until `:reload-config`. A language with no source at all fails silently. A missing `git` or `tree-sitter` is reported once (`treesitter: install python failed: git not found`), and auto-install then pauses until `:reload-config`. Set `auto_install = false` to install only with `neo --install-grammar`.

**Grammars installed before textobjects existed** have no `textobjects.scm`. neo records the source as `nvim-treesitter@<rev>+textobjects@<rev>`, so those compare stale. With auto-install on, each is reinstalled once, the first time a file of that language is opened. With `auto_install = false`, or for a `[grammar.*]` grammar, run `neo --install-grammar <lang>` again to pick up the textobjects queries.

Auto-install builds grammar code: `tree-sitter generate` may run a grammar's `grammar.js`, and the build compiles its C. Sources are nvim-treesitter's pinned list or entries you declared, the same trust nvim-treesitter's own auto-install asks for.

### Queries

neo uses `highlights.scm` and `injections.scm`. For a language and kind it collects `queries/<lang>/<kind>.scm` from every runtime-path directory, as Neovim does:

- The **base** is the first file without a `; extends` modeline in its leading comment lines, so your own file without `; extends` **replaces** the installed one. A file with `; inherits:` but no `; extends` is a base file too.
- Every `; extends` file is appended after the base, in runtime-path order. To add to the installed queries, start your file with `; extends`. A file whose `; inherits:` list names its own language (`; inherits: python` in `python/highlights.scm`) also counts as extending; that name is skipped.
- `; inherits: a,b` (on the base or an extending file) prepends the resolved queries of `a` and `b`. A parenthesized name (`; inherits: (jsx)`) is optional: it is included when the language is opened directly, and skipped when that language's query is itself being inherited by another's. Cycles are an error.

Queries are compiled once and cached until `:reload-config`. A compile error shows as `query: <lang>/<kind>: <file>:<line>: <msg>`, and only that language goes unhighlighted.

**Predicates and directives** are the set nvim-treesitter uses: `eq?`, `any-of?`, `match?` / `vim-match?` (vim regex, translated to Rust regex; `\c` ignores case, `\@` is unsupported), `lua-match?` (Lua patterns, run by LuaJIT), `contains?`, `has-ancestor?`, `has-parent?` and `kind-eq?`, each with its `not-` form; `set!` (`priority`, `injection.language`, `injection.combined`, `injection.include-children`, `injection.self`, `injection.parent`), `offset!`, `gsub!` and `trim!`. A `match?` regex neo can't translate disables only its pattern, with a `query:` warning. An unknown predicate makes its matches fail, with one warning per name, so the rest of the query still works. With an `indents.scm`, `Enter` indents by its `@indent` (one more level than the capture's first line), `@auto` (align to the capture's start) and `@stop` (reset) captures instead of copying the line's indent. Other `set!` keys are ignored; an unknown directive is passed to a Lua function registered with `neo.api.add_directive` (its returned table merges into the match's properties), and the built-in `set-tera-host-lang!` sets `injection.language` for the rest of the file.

Define your own predicates in Lua. This one makes the user's mise queries inject only into `mise.toml` files:

```lua
neo.api.add_predicate("is-mise?", function(ctx, args)
  return ctx.path ~= nil and ctx.path:match("mise") ~= nil
end)
```

The name has no `#` and ends in `?`. `ctx.path` is the buffer's path (or nil); `ctx.text("@cap")`, `ctx.kind("@cap")` and `ctx.range("@cap")` (`{start_row, start_col, end_row, end_col}`, 0-based, byte columns) describe a captured node. `args` holds the predicate's other arguments as strings (captures as `"@name"`). A truthy result passes. Predicates run while highlighting, outside any window, so they can't call `neo.cmd` or the other window functions. An error fails the match and is logged once.

**Highlighting.** Each capture `@<name>` in a `<lang>` layer maps to the group `@<name>.<lang>`, falling back as nvim does: `@keyword.function.python` → `@keyword.function` → `@keyword` → unstyled. Overlapping captures stack nvim-style. They're applied in order of priority (`(#set! priority N)`, default 100), then injection depth, then pattern order, so higher priorities, deeper injections and later patterns win. Each one overrides only the attributes its group sets. So an unstyled `@spell` doesn't erase `@comment`'s color. Selections and cursors are drawn on top. Parsing and querying have time limits: a file that takes too long shows unhighlighted, and the log says so.

### Themes

A theme is a TOML file `themes/<anything>.toml` in any runtime-path directory. Each table is one highlight group, named flat (no nesting):

```toml
name = "Sample Dark"

["@keyword"]
fg = "#c678dd"
italic = true

["@keyword.function.python"]
bold = true

["@string.prefix"]
link = "@string"

[Selection]
bg = "#3e4451"
```

Attributes: `fg`, `bg`, `sp` (underline colour), `bold`, `italic`, `underline`, `undercurl`, `strikethrough`, `reverse` and `link`. Colors are `"#rrggbb"`, a palette index `0`–`255`, an ANSI name (`black` `red` `green` `yellow` `blue` `magenta` `cyan` `white`, or `bright_` plus one of those), or `"none"` (the terminal default). Any other key is an error.

`link = "Other"` starts from `Other`'s fully resolved style, and the group's own keys then override it. **This differs from Neovim**, where `link` ignores the group's other keys. Link cycles are an error.

The UI groups are `Normal` (text and empty areas), `NormalNC` (overlaid on `Normal` in unfocused panes), `Selection`, `Cursor` (secondary and unfocused cursors), `MatchParen` (the bracket under the cursor and its match in Normal/Extend mode), `SignColumn`, `FoldColumn` (fold markers), `LineNr`, `Whitespace` (`tab`/`trail`/`nbsp` with `list`), `NonText` (`extends`/`precedes` with `list`), `ErrorMsg`, `WinSeparator`, `Pmenu` (the which-key popup, the `:` prompt's completions and the completion and code action menus), `PmenuSel` (the selected item, and the current parameter in signature help), `FlashMatch` (linked to `Search`), `FlashCurrent` (linked to `IncSearch`) and `FlashLabel` (the label after a flash match), `FlashRainbow1`..`FlashRainbow6` (tree-sitter flash labels), `FlashBackdrop` (linked to `Comment`, which links to `@comment`), `Substitute` (replacements in the `:s` preview; linked to `IncSearch`) and `NormalFloat` (the hover popup; linked to `Pmenu` by default). Diagnostics use `DiagnosticUnderline{Error,Warn,Info,Hint}` (undercurl + `sp` by default) for the underlined text, `DiagnosticSign{Error,Warn,Info,Hint}` for the sign column (`●`), and `DiagnosticVirtualText{…}` (linked to `Diagnostic{…}`) for the message at the end of the line. Todo comments use `Todo{Bg,Fg,Sign}{FIX,TODO,DONE,HACK,WARN,PERF,NOTE,TEST}`.

Select a theme by its `name`, and override single groups, in `config.toml`:

```toml
theme = "Sample Dark"

[highlight.Selection]
fg = "red"

[highlight."@comment"]
italic = true
```

All `themes/*.toml` files on the runtime path are scanned. If two share a name, the first in runtime-path order wins. An unknown name is a config error (`config: theme "X" not found`), and the previous config stays. A broken theme file is an error (`theme: <file>: <msg>`) only when it's the selected one or its `name` can't be read.

Without `theme`, neo uses its built-in default theme. It uses only your terminal's own colors: the default foreground and background, the 16 ANSI colors and attributes, never RGB (the one exception is the explorer's dotfiles, in a gray from the 256-color palette, since ANSI white is often the text color itself). Its UI groups always sit beneath a selected theme, so a theme without `Selection` still shows selections. Its syntax groups apply only when no theme is selected.

Groups stack, lowest to highest: the built-in default theme, the selected theme, `config.toml` `[highlight.*]`, then Lua (`neo.api.set_hl(0, …)`). A higher layer replaces a whole group rather than merging keys.

### Lua API

These go in `init.lua` (rebuilt on every `:reload-config`) or run at runtime (they last until the next reload):

| Function | Does |
|---|---|
| `neo.api.set_theme(name)` | select a theme (above `config.toml`'s `theme`) |
| `neo.api.set_hl(ns, name, attrs)` | set a group; `attrs` takes a theme table's keys. `{}` clears it. `ns` `0` is the global namespace |
| `neo.api.create_namespace(name)` | a namespace id; the same name always gives the same id, even across reloads |
| `neo.api.pane_set_hl_ns(ns)` | use namespace `ns` in the focused pane (`0` resets). It survives `:reload-config`. Needs a window, like `neo.cmd` |
| `neo.api.filetype_add({extension = {...}, filename = {...}})` | add filetype entries, like `vim.filetype.add` |
| `neo.api.add_grammar(lang, spec)` | a user grammar; `spec` takes `[grammar.<lang>]`'s keys |
| `neo.api.set_auto_install(bool)` | turn auto-install on or off |
| `neo.api.add_action(name, fn, { desc = "…" })` | a custom action: `fn(count)` runs from keys (`config.toml` too), `:name`, `neo.action(name)` and the `actions` picker, which shows `desc`. `name` is lowercase letters, digits, `_`, `-` and `.`, and may not be a built-in action or command. A `config.toml` key naming an action `init.lua` doesn't add rejects the file |
| `neo.api.add_predicate(name, fn)` | a custom query predicate (see [Queries](#queries)) |
| `neo.api.add_directive(name, fn)` | a custom query directive; `fn(ctx, args)` may return a properties table merged into the match (string values set, `false` removes) |
| `neo.api.set_statusline(fn)` | replace the built-in statusline (`nil` restores it). `fn(s)` returns the left and right parts, each a string or a list of strings and `{ text, hl = "Group" }`. `s` has `mode` (`normal`/`insert`/`extend`), `mode_label`, `focused`, `width`, `session`, `space`, `cwd` (basename), `name` (basename), `modified`, `readonly` (also true for a file neo can't write), `sudo`, `filetype`, `selections`, `primary`, `line`, `col`, `lines`, `progress`, `git` (`branch`, `ahead`, `behind`, `staged`, `modified`, `untracked`, `conflicts`) and `diff` (`added`, `removed`). It runs while drawing: keep it fast, and it can't call other `neo.*` functions |
| `neo.api.lsp_config(name, spec)` | configure a language server; `spec` takes `[lsp.<name>]`'s keys and merges into earlier calls (see [Language servers](#language-servers)) |

In a pane with a namespace, each step of a group's name fallback checks the namespace first, then the global groups. UI groups outside panes (the message line, `WinSeparator`) use the global groups only.

### Lua API for plugins

These read and change the focused buffer and need a window, like `neo.cmd`, so call them from a bound function or `:lua`. **Positions** are a 0-based row and a 0-based **byte** column, as `{ row, col }`. Ends are exclusive. A `RANGE` is `{ start_row, start_col, end_row, end_col }`. Columns index the line without its line ending, and `(row + 1, 0)` includes the line break.

| Function | Does |
|---|---|
| `neo.line_count()` | the number of lines |
| `neo.lines(first, last)` | a list of the lines in rows `[first, last)` (end exclusive, clamped), without line endings |
| `neo.selections()` | a list of `{ anchor = {row, col}, head = {row, col} }`, plus `.primary` (1-based index) |
| `neo.set_selections(list, primary)` | replace the selections. An entry is `{ anchor, head }`, or `{ cursor = {row, col} }`, which moves that selection's cursor (extending in Extend mode). Positions inside a CRLF break are corrected. An empty list or a bad position is an error |
| `neo.getkey(fn)` | call `fn(key)` with the name of the next key (`"a"`, `"esc"`, `"ctrl-x"`, …). A bound function returns first and `fn` runs later |
| `neo.prompt(label, fn)` | show a prompt; submitting calls `fn(text)`, cancelling calls nothing |
| `neo.flash.show(matches, backdrop?)` | highlight and label `matches` until `neo.flash.clear()`: each is `{ row, col, end_col, end_row?, label?, current?, pane?, rainbow? }` (byte columns, `end_col` exclusive, `label` one character, `pane` defaults to the focused one, `rainbow` an integer picking `FlashRainbow<n % 6 + 1>` for the label); a zero-width match draws only its label; `backdrop` (default true) dims everything else in those panes |
| `neo.flash.clear()` | stop showing flash matches |
| `neo.diagnostics(first, last)` | the diagnostics touching rows `[first, last)`, as `{ { range = RANGE, severity = "error"\|"warn"\|"info"\|"hint", message = "...", source = "..." }, ... }` |
| `neo.treesitter.ancestors(row, col)` | the named syntax nodes containing a position of the focused buffer, innermost first, across every layer, each range once: `{ { start_row, start_col, end_row, end_col }, ... }` (empty without syntax) |
| `neo.treesitter.lang_at(row, col)` | the language of the deepest syntax layer at a position of the focused buffer, or nil without syntax |
| `neo.highlight(ranges, ms?)` | flash `ranges` (`{ { start_row, start_col, end_row, end_col }, ... }`) of the focused buffer with `IncSearch` for `ms` (default 500) or until the next edit |
| `neo.treesitter.matches(kind, first, last)` | the matches of the `kind` query (`"textobjects"`, `"highlights"`, …) for rows `[first, last)` of the focused buffer in every syntax layer, as `{ { lang = "python", captures = { ["function.outer"] = RANGE, ... } }, ... }`. Predicates and directives are applied. A capture of several nodes yields the range spanning them. It returns `nil, "timeout"` when the query runs over its time budget |

## Pickers

A picker lists items (files, grep results, buffers, diagnostics, symbols, references) in a floating or docked panel, in the style of [snacks.nvim](https://github.com/folke/snacks.nvim)'s picker. It opens with its filter prompt active:

- Typing filters the list (fuzzy, with fzf's syntax: `'exact`, `^prefix`, `suffix$`, `!not`). For live sources (grep, workspace symbols) the text is the query instead.
- `ctrl-n` / `ctrl-p` (or the arrows) move; `Enter` opens the item under the cursor; `Esc` leaves the prompt for the list.
- In the list, Normal-mode keys work (motions, `/`, selections), and: `Enter` opens, `Esc` / `q` close, `F` / `i` filter again, `alt-p` toggles the preview, `alt-h` / `alt-i` toggle hidden / gitignored files (files and grep), `d` / `D` delete (or force-delete) selected buffers in `space b` or workspaces in `space w`, `a` opens a new workspace directory in `space w`, `ctrl-v` / `ctrl-s` open in a vertical / horizontal split, `alt-enter` puts the selected items (or, with one selected, every shown item) in a [multibuffer](#multibuffers). In `space o` (`options`), `Enter` toggles boolean options live or prompts for numeric values, `ctrl-a` / `ctrl-x` step (or toggle), and `r` resets to the default.

The preview pane shows the item under the cursor. Files are loaded only for the preview (no language server) and dropped when you move on, unless you open them.

Pickers live in the runtime (`runtime/lua/neo/picker/`) and are configured from `init.lua`:

```lua
local picker = require("neo.picker")
picker.setup {
  layout = "ivy",                                 -- default, vertical, ivy, sidebar, select, left, right, bottom, vscode, code_action
  sources = { files = { hidden = true } },        -- per-source defaults
  keys = { ["ctrl-t"] = "toggle_preview" },       -- list keys: action name, function(picker) or false
  layouts = {                                     -- add or replace layouts
    tall = { float = { width = 0.5, height = 0.9 }, box = "column", "list", "preview" },
  },
}
neo.keys.normal["space g"] = function() picker.pick("grep", { layout = "tall" }) end
picker.pick { title = "Colours", items = { { text = "red" }, { text = "blue", hex = "#00f" } },
  confirm = function(p, item) p:close(); neo.notify(item.hex) end }
```

A layout is a `neo.win.open` spec (below) whose panes are the placeholders `"list"` and `"preview"` (each optionally `{ pane = "list", weight = n }` for its share of the box). Per-picker options include `layout`, `preview = "main"` (preview in the pane the picker opened from, restored on close; `picker:close()` puts its buffer, selections and scroll back), `auto_close = false` (a confirm opens the item in the origin pane and stays open), `focus = "list"` (open on the list, no filter prompt), and for `files` `filename_first = true` (each row is its devicon, name, then directory) and `exclude = { ... }` (globs the walk skips). `picker.resume()` (`space space`) reopens the last picker; the last picker opened is remembered per session.

Items given in Lua take `text` or `segments = { { text, group }, ... }`, and optionally `file` (relative to the space root), `buf`, `pos = { row, col }` and `end_pos`; any other fields come back from `picker:current()`. Sources: `files`, `grep`, `buffers`, `recent`, `workspaces`/`projects`, `command_history`, `jumps`, `marks`, `undo`, `filetypes`, `diagnostics`, `diagnostics_workspace`, `lsp_references`, `lsp_symbols`, `lsp_workspace_symbols`, `lsp_incoming_calls`, `lsp_outgoing_calls`, `actions`, `keymaps`, `options`, `highlights`, `themes`, `notifications`, `icons`, `man`, `breadcrumbs`, `pickers`.

Option toggles live under `space u` (`require("neo.toggles")`; neo has no `<localleader>`): `u w` wrap, `u n` number, `u r` relativenumber, `u b` bufferline, `u d` diagnostics, `u s` treesitter highlighting, `u m` mouse capture, `u I` indent guides, `u D` dim scope (`u h` inlay hints is `neo.visual`'s). The `diagnostics` option hides diagnostic underlines and signs; `treesitter = false` draws plain text. `require("neo.dashboard").open()` shows a scratch dashboard with the common keys and recent files (`enter` opens one); it has no default key.

### Git hunks, diffs and lazygit

`require("neo.gitsigns")` puts gitsigns-style signs (`GitSignsAdd/Change/Delete/Topdelete/Changedelete`) in the git column right of the line numbers for buffer-versus-index hunks; lines changed only in the index (staged, clean in the buffer) get `GitSignsStaged*` colours, which (like gitsigns) default to the matching unstaged group at half brightness unless a theme sets them. `]`/`[` with `h` jump between hunks, `m i h` selects one. `space g s` stages the hunk at the cursor, `space g u` unstages it, `space g r` resets it in the buffer, `space g i` toggles an inline preview of its deleted lines, and `space g b` toggles current-line blame (`You · 2 days ago · subject`, or `Not Committed Yet`, `GitSignsCurrentLineBlame`): it follows the cursor, vanishing as soon as it moves and reappearing after a second at rest (like gitsigns' `current_line_blame` with `ignore_whitespace`). The index and HEAD text are fetched once (`git show`) and cached per buffer, so staging from outside neo shows after `require("neo.gitsigns").refresh()`; blame names the file as committed on disk.

`require("neo.diffview")` shows the focused file's diff against the index: `space g d` unified in a split, `space g D` side by side (index left, buffer right, scroll-synced, `q` closes). Any set of panes can be scroll-synced the same way (`neo.win.sync_scroll({ pane_a, pane_b })`). When difftastic (`difft`) or `delta` is installed, `pretty = "auto"` (the default) renders through it instead, plain. `space g g` opens `lazygit` in a floating terminal (`space g f`: in the current file's directory). `neo.diff_hunks(old, new)` and `neo.git_patch(path, hunk)` expose the same pure diff to Lua.

### Windows from Lua

`require("neo.win")` makes windows in snacks.win's style:

```lua
local w = require("neo.win").new { text = { "hello" }, position = "float", width = 0.5, height = 10,
  title = "Hi", keys = { x = function(w) w:close() end } }
w:hide(); w:show(); w:toggle(); w:set_lines({ "bye" }); w:close()
```

`position` is `"float"`, `"left"`, `"right"`, `"top"` or `"bottom"`; sizes below 1 are fractions of the window. `q` closes it.

The functions underneath (like the plugin API, they need a window):

| Function | Does |
|---|---|
| `neo.buf.create{ name?, lines?, readonly?, keep? }` | a scratch buffer (never "modified"); returns its id. Without `keep` it goes when no pane shows it |
| `neo.buf.set_lines(buf, lines)` / `neo.buf.lines(buf, first?, last?)` | replace a scratch buffer's lines / read any buffer's lines (`0` for focused; rows `[first, last)`, default all) |
| `neo.buf.set_extmark(buf, ns, row, col, opts?)` | add or update an extmark (`0` for focused, returns its id). `opts`: `id`, `end_row`, `end_col`, `hl_group`, `priority` (default `4096`), `sign_text` (1–2 cells), `sign_hl_group`, `sign_pos` (`"left"` default: the sign column left of the numbers; `"right"`: the git column right of them, `sign_text` must be 1 cell), `number_hl_group`, `line_hl_group`, `virt_text = { {text, hl?}, … }` (placed by `virt_text_pos`: `"eol"` default, `"inline"` at the mark pushing following text right, or `"overlay"` replacing the text there), `virt_lines = { { {text, hl?}, … }, … }` (extra rows below the mark's line) |
| `neo.buf.del_extmark(buf, ns, id)` / `neo.buf.clear_namespace(buf, ns, first?, last?)` | remove one extmark / clear `ns` marks (or all namespaces for `0`) starting in rows `[first, last)` |
| `neo.buf.get_extmarks(buf, ns, first?, last?)` | list marks (`{ id, ns, row, col, end_row, end_col }`) in `ns` (or all for `0`) starting in rows `[first, last)` |
| `neo.buf.keys(buf, mode, keys, fn \| action \| false)` | bind keys in that buffer only (`"normal"`, `"insert"`, `"extend"`) |
| `neo.buf.delete(buf[, { force? }])` / `neo.buf.valid(buf)` | delete any buffer (closing panels, keeping splits open; `force` discards unsaved changes) / check one exists |
| `neo.win.open(spec)` | a panel: `{ float = { width, height, row?, col? } }` or `{ dock = "left", size = 40 }`, plus `title`, `border`, `backdrop` (floats: dim what is beneath with `Backdrop`, default on), `box = "row"\|"column"`, panes in the list part (`{ buf, name?, title?, input?, hidden? }`, or a nested box) and `enter = name`. Returns `{ id, panes = { [name] = pane } }`. Closing any of its panes closes it |
| `neo.win.close(id)` / `neo.win.valid(id)` | close / check a panel; focus returns where it was |
| `neo.win.focus(pane)` / `neo.win.current()` / `neo.win.buf(pane)` | focus a pane / the focused pane / a pane's buffer |
| `neo.win.list()` | the window's shown tiled and docked panes (no floats), focused first |
| `neo.win.hide(pane, bool)` / `neo.win.set_title(pane, title)` | hide (no space taken) or show a panel's pane / set its title |
| `neo.win.set_scroll(pane, row)` | set a pane's first visible buffer row |
| `neo.win.sync_scroll(panes)` / `neo.win.unsync_scroll(panes)` | keep the panes' scrolls in sync (the focused pane leads) / stop |
| `neo.items.set(buf, items)` | make `buf` an item buffer with these items (see above) |
| `neo.items.files(buf, opts)` / `neo.items.grep(buf, opts)` | fill it in the background: `{ cwd?, hidden?, ignored?, exclude?, filename_first? }`, and for grep `pattern` or `live = true` |
| `neo.items.lsp(buf, kind)` | fill it from the language server: `"references"`, `"document_symbols"`, `"workspace_symbols"` (live), `"definition"`, `"declaration"`, `"type_definition"`, `"implementation"` |
| `neo.items.query(buf[, q])` / `neo.items.count(buf)` | get or set the filter / the shown and total counts and whether a finder runs |
| `neo.items.current(pane?)` / `neo.items.selected(pane?)` | the item under the cursor / the items on every selected row |
| `neo.items.shown(buf)` | every shown item, in order |
| `neo.multibuffer.open(spec)` | a [multibuffer](#multibuffers), shown in the focused pane as a jump: `{ title?, context? = 2, locations = { { file? \| buf?, pos?, end_pos? }, … } }` (`pos`/`end_pos` as items have them; without `pos`, the whole file). Returns its buffer id |
| `neo.items.preview(buf, pane)` | preview the item under the cursor in `pane` |
| `neo.open(path_or_buf, pos?)` | open it in the focused pane at `pos`, recording a jump |
| `neo.buffers()` / `neo.diagnostics_all()` / `neo.options()` / `neo.cwd()` | the space's buffers / every buffer's diagnostics / the window's options (`{ name, type, value, default, min?, max?, description }`) / the space root |
| `neo.recent_files()` / `neo.prompt_history()` / `neo.jumps()` / `neo.marks()` | shown files, most recent first (persisted) / `:` lines entered / the focused pane's jumplist / every mark, with `{ row, col }` positions |
| `neo.undo_history()` | the focused buffer's undo chain (`{ idx, current, parent, changes }`, root to the redoable future) |
| `neo.filetypes()` / `neo.highlights()` / `neo.themes()` | every language name the filetype tables produce / the merged highlight groups with their attributes / every theme name on the runtime path and the current one |
| `neo.diff_hunks(old, new)` / `neo.git_patch(path, hunk)` | line hunks between two line lists / a hunk as a zero-context unified patch (`git apply`) |
| `neo.icons.list()` | every built-in devicon entry (`{ name, glyph, color }`; Lua overrides not included) |
| `neo.spaces()` | all spaces in the session (`id`, `name`, `root`, `current`, `modified`, `windows`, `attached`, `buffers`, `branch`, `last_used`) |
| `neo.space.switch(id_or_name)` | switch the attached client to another space (returns the new window id) |
| `neo.space.open(path[, { name? }])` | open (or find) the space for directory `path` and switch to it (returns the new window id) |
| `neo.space.close(id_or_name[, { force? }])` | close a space (switching to the most recently used remaining space if current) |
| `neo.explorer.open(dir?, opts?)` | the [explorer](#explorer) buffer for `dir` (default: the space root), made if needed; not shown. `{ private = true }`: this terminal window's own (what sidebars use), never shared with `:e <dir>` or other windows |
| `neo.explorer.reveal(pane, path)` | put `pane`'s cursor on `path` in its explorer, unfolding the way there (when it has no unsaved edits) |
| `neo.explorer.options(opts?)` | get, or set for every explorer and new ones, `{ hidden?, ignored?, classify?, collapse?, preview? }` (see [Explorer](#explorer)) |
| `neo.window()` | this terminal window's id |

`filter_items` (an action for key bindings) opens the filter prompt of an item buffer.

## Explorer

The explorer is a file tree in [snacks.nvim](https://github.com/folke/snacks.nvim)'s explorer style that you edit like any buffer, as in [mini.files](https://github.com/echasnovski/mini.files). `space e` toggles it in a sidebar, with the cursor on the current file; `:e <dir>` (or `neo <dir>`) opens it in the current pane.

Each line is an entry, indented two spaces per level, with directories ending in `/`. The tree is drawn with guides (`├╴`, `│`, `╰╴` for the last entry) and [nvim-web-devicons](https://github.com/nvim-tree/nvim-web-devicons)' icons and colours (with `nerd_font` on; off, directories get `▾`/`▸` and files no icon). As `eza -F` does, executables show a `*` and links an `@` after the name (`classify`). A directory that holds only one directory shares its line (`lua/neo/`, `collapse`); editing one part of it renames that directory, and giving it a different number of parts moves the last directory there (the emptied ones are deleted, as the `:w` box shows). Git status colours names and puts an icon at the right edge (`●` staged, `○` modified, `?` untracked, and icons for added, deleted, renamed and conflicted, or `A`, `D`, `R`, `U` without `nerd_font`); a directory shows its most important change inside. Gitignored entries are gray, dotfiles a lighter gray. Folders fold in place: `enter` on a directory unfolds or folds it. Everything else is ordinary editing, with every motion, `/`, multiple selections, macros and undo:

- **Rename:** edit a name (`A`, `miw c`, …).
- **Delete:** delete its line (`x d`). Deleting a folded directory's line deletes the directory and everything in it.
- **Create:** add a line (`o`, or `O` above). A name ending in `/` makes a directory, and `a/b/c.rs` makes the directories on the way. `o` on an unfolded directory adds a line inside it.
- **Move:** cut a line (`x d`) and paste it elsewhere. Its indentation decides the directory, so `>` / `<` move entries in and out of directories. A line pasted indented under a folded directory moves into it.
- **Copy:** yank a line and paste it, then rename the copy.

Nothing touches the disk until `:w`. It lists every operation (`CREATE`, `DELETE`, `MOVE`, `COPY`) in a box; `y` applies them, and any other key cancels and keeps your edits. Deletes are permanent. `:wq` closes the explorer after applying. If an operation fails, the ones before it stay done, everything else is put back, and the tree shows what is on disk. Open buffers follow files that moved. `:reload` (`:reload!` with unsaved edits) re-reads the tree from disk.

Each line carries a hidden marker that ties it to the file it was listed from, which is how renames and moves are told apart from deletes plus creates. The cursor stays off the marker, and off the indentation the tree is drawn over (`backspace` at the start of a name removes a whole level). An edit that cuts into it anyway (a delete reaching past a name's end, `J`) turns that line into a new file, which the `:w` box shows before anything happens.

Keys in the explorer, besides the usual ones:

| Key | Action |
|---|---|
| `enter` | open the selected files (each selection's lines; the primary one is shown), else fold or unfold the selected directories |
| `alt-enter` | open the selected files, whole, in a [multibuffer](#multibuffers) |
| `F` | filter: type to show only matching files inside their directories, in a box at the top with the match count; matches are highlighted in the names. `enter` keeps the filter and acts on the cursor's line (on a directory it goes back to the tree with it unfolded); `esc` clears the filter |
| `za` `zc` `zo` `zC` `zO` `zM` `zR` `zm` `zr` | fold directories like editor folds (from a file, `zc` closes its directory) |
| `backspace` | move the root up a directory |
| `alt-h` / `alt-i` / `alt-r` | show or hide dotfiles / gitignored entries; switch the filter between fuzzy and regex (also while typing the filter; the box title shows `h`, `i`, `r` when on) |
| `alt-z` | put directories holding only a directory on one line, or not |
| `alt-p` | turn the preview off, or back on (also while typing the filter) |

From a sidebar, files open in the pane you came from; from a float the explorer closes first. While the explorer has focus, the file under the primary cursor is previewed (`preview`): `"main"` shows it in the pane the sidebar came from and puts that pane back as it was when you leave the explorer (or move to a directory), `"float"` shows it in a float beside the explorer, `false` turns it off. An explorer that isn't a sidebar previews in a float. While the cursor keeps moving (a held key) the preview waits for it to stop. Each terminal window has its own sidebar and tree, kept while the sidebar is hidden (folds, filter, toggles) until the window closes. Folding with unsaved edits is part of undo; going up, filtering and the toggles wait until the tree is saved or undone. Closing the explorer with unsaved edits keeps them for the next time you open it at that root (quitting asks first).

```lua
local explorer = require("neo.explorer")
explorer.setup {
  layout = "sidebar",        -- any picker layout: sidebar, select, ivy, default, …
  hidden = false,            -- list dotfiles
  ignored = false,           -- list what .gitignore hides
  classify = true,           -- `*` after executables, `@` after links
  collapse = true,           -- one line for a directory holding only a directory
  preview = "main",          -- "main", "float" or false
  exclude = { ".jj", ".pytest_cache", ".ruff_cache" },  -- globs never listed (the default)
  layouts = { right = { dock = "right", size = 35, "list" } },
}
neo.keys.normal["space E"] = function() explorer.open { layout = "select", dir = "src" } end
neo.keys.explorer["l"] = "explorer_open"
```

Layouts are the picker's (`"list"` becomes the tree; a `"preview"` is left out). `explorer.toggle(opts)`, `explorer.open(opts)` and `explorer.close()` take `{ dir?, layout? }`.

## Multibuffers

A multibuffer shows excerpts of many files in one buffer, as in Zed: each file's excerpts sit under a header with its path, separated by a `╌` rule, with the line numbers of the file in a gutter. `alt-enter` in a picker makes one from its results (grep, references, diagnostics, symbols, files), `alt-enter` in the explorer from the selected files, and `neo.multibuffer.open` from Lua. Each location shows with two lines of context; nearby ones merge.

It is edited like any buffer: every motion, selection and multi-cursor works across files, and each edit goes straight into the file's own buffer (its undo history, its language server, its highlighting). Edits made elsewhere show up in the multibuffer at once, and a line added right after an excerpt joins it. Headers can't be edited. `u` / `U` undo and redo the multibuffer's own edits, in every file they touched, as long as those files haven't changed since. `:w` writes every changed file in it. `alt-enter` opens the file of the excerpt under the cursor at the same place; `ctrl-b` comes back. Closing a multibuffer loses nothing: its edits are in the files' buffers.

## Language servers

neo starts [language servers](https://microsoft.github.io/language-server-protocol/) for the files you open, and uses them for diagnostics, completion, signature help, goto, hover, rename, code actions, references and formatting. Each server runs once per **project root**: the nearest directory above the file that holds one of the server's `root_markers`, or else the space root. Every buffer whose filetype the server lists is opened on it and kept in sync as you type, undo and save.

These servers are configured out of the box. Each starts only if its command is on your `PATH`; a missing one is noted in the server log and nothing else:

| Server | Command | Filetypes |
|---|---|---|
| `rust-analyzer` | `rust-analyzer` | rust |
| `gopls` | `gopls` | go |
| `clangd` | `clangd` | c, cpp |
| `pyright` | `pyright-langserver --stdio` | python |
| `typescript-language-server` | `typescript-language-server --stdio` | javascript, typescript, tsx |
| `lua-language-server` | `lua-language-server` | lua |
| `bash-language-server` | `bash-language-server start` | bash |
| `zls` | `zls` | zig |

Configure servers in `config.toml`. A table for a built-in server changes only the keys you give; a new name adds a server (then `command` is required):

```toml
[lsp.rust-analyzer]
format_on_save = true
settings = { rust-analyzer = { check = { command = "clippy" } } }

[lsp.ruff]
command = ["ruff", "server"]          # argv, run without a shell, in the project root
languages = ["python"]                # neo filetype names
root_markers = ["pyproject.toml", ".git"]   # default [".git"]
init_options = {}                      # sent as initializationOptions

[lsp.pyright]
enabled = false                        # turn a server off
```

`settings` is what the server reads through `workspace/configuration` (and receives once after starting). Or configure servers from `init.lua` with `neo.api.lsp_config(name, spec)`, which takes the same keys and wins over `config.toml`. Layers merge key by key, and `settings` and `init_options` merge deeply, like Neovim's `vim.lsp.config`:

```lua
neo.api.lsp_config("rust-analyzer", { settings = { ["rust-analyzer"] = { cargo = { features = "all" } } } })
```

**Diagnostics** underline the text they cover and show the most severe message starting on a line after its end (`■ message`). They follow your edits until the server sends new ones. `]d` / `[d` select them one by one and show the full message; `m a d` selects the one around the cursor.

**Goto** (`gd`, `gD`, `gy`, `gi`) opens the first location the server returns, in the focused pane, and selects the symbol. When there are several, a picker lists them instead. Each goto records where you were in the pane's **jumplist**: `ctrl-b` goes back and `ctrl-f` forward. The jumplist holds 50 positions per pane, and they follow edits.

**Hover** (`space k`) shows the server's documentation for the symbol under the cursor in a popup next to it, as plain text. Any key closes it.

**Completion** asks every server of the buffer that completes, as you type: after a character the server lists as a trigger (such as `.`), and after two characters of a word. The menu below the cursor narrows as you keep typing (items starting with what you typed first, then items containing its letters in order) and closes on a space or punctuation. `ctrl-x` asks right away. The selected item's signature and documentation show beside the menu (fetched from the server when it sends them lazily). Picking an item replaces the word at every cursor, and edits the server attaches (such as an import) go into the same undo step. Snippet items are inserted as plain text, with the cursor where the snippet's final position (`$0`) is.

**Signature help** shows the signature of the call you are typing above the cursor, with the current parameter highlighted, once you type `(` (or what the server lists). It follows your typing and closes when you leave Insert mode or the call.

**Rename** (`space r`, or `:rename <name>`) renames the symbol under the cursor across the project. Files that weren't open are opened as buffers and left modified: the message says `; :wa to save` when some aren't shown. `:wa` saves them all.

**Code actions** (`space a`) lists what every server offers for the selection and the diagnostics under it, preferred fixes first. `Enter` applies one (`Tab` / arrows move, `Esc` closes).

**Select references** (`space h`) selects every occurrence of the symbol in the buffer, as multiple selections.

**Formatting:** `:format` asks the server to format the buffer, as one undo step, and `=` formats just the selection. With `format_on_save = true`, `:w` and `:wq` format first and write when the server answers (or fails, or exits). If a server never answers, `:w` again writes at once.

`:lsp-info` shows the focused buffer's servers, and what each is busy with (such as indexing). A server that exits or fails to start shows `lsp: <name> …` and is not restarted until `:lsp-restart` or `:reload-config`. `:reload-config` doesn't restart running servers, so their new config applies after `:lsp-restart`. Errors and warnings a server reports show on the message line as `lsp: <name>: <message>`. Everything else a server says, including its stderr, goes to the server log. Servers are stopped when the session ends.

## Textobjects

Textobjects follow [mini.ai](https://github.com/echasnovski/mini.nvim/blob/main/readmes/mini-ai.md): `m a <id>` selects *around* an object, `m i <id>` *inside* it. They are a Lua plugin (`runtime/plugin/textobjects.lua`, `runtime/lua/neo/textobjects/`) bound in Normal and Extend mode. A count picks the n-th object. Every selection is searched on its own, so multiple selections work.

| Keys | Does |
|---|---|
| `m a <id>` | select around the object |
| `m i <id>` | select inside the object |
| `g [ <id>` | move to the left edge of the object (Extend: extend there) |
| `g ] <id>` | move to the right edge of the object (Extend: extend there) |
| `] <id>` / `[ <id>` | select the next / previous `a` object (letter and digit ids; cursor ends in the direction of travel; `] d` stays the diagnostic jump and `] t` the todo comment jump) |
| `n` or `l` after the prefix | search the **n**ext or **l**ast object instead of the one around the cursor: `m a n f`, `g ] l q` |
| `esc` | cancel |

`g [` and `g ]` use the `a` object. From Lua, `require("neo.textobjects").goto(side, "i", id, opts)` reaches the inner one. Because `n` and `l` are taken after the prefix, an object bound to `l` is typed `m i l l` (or `m i n l`), as in mini.ai.

### Built-in objects

| Id | Object |
|---|---|
| `b`, `(` `)` `[` `]` `{` `}` | brackets. `b` is any of `()`, `[]`, `{}`. `)`, `]`, `}` use the nearest pair; the opening character takes balanced text and its inside trims whitespace |
| `<` `>` | angle brackets |
| `q`, `"` `'` `` ` `` | quotes. `q` is any of the three |
| `t` | an HTML or XML tag with its content |
| `f` | a function call, `name(...)`; the name may contain dots |
| `a` | an argument inside brackets. `a` includes one adjacent comma |
| `?` | prompts for the left and right edges, then selects between them |
| `d` | a language server diagnostic |
| `w` | a subword: a camelCase or snake_case part. `a` adds the `_`s after it (before it for the last part) |
| `p` | a paragraph (`a` adds the blank lines after it; respects terminal prompt/command boundaries) |
| `P` | a terminal prompt (`a`: prompt + command; `i`: command) |
| `O` | a terminal command's output (`a`: full output lines; `i`: trimmed output) |
| other punctuation or space | the text between two of that character, e.g. `m i ,`; `a` adds only the second one |

Quote pairs match only within one line, and `pair` does not skip escaped delimiters (mini.ai does the same).

### Defining objects

```lua
local to = require("neo.textobjects")
to.add {
  x = { pair = { "(", ")" } },          -- replaces any object with id "x"
  y = false,                            -- removes the object
}
```

Each definition has exactly one matcher. `to.add` raises an error naming the object for a bad one.

| Matcher | Meaning |
|---|---|
| `query = { a = CAPS, i = CAPS }` | tree-sitter. `CAPS` is a capture name such as `"@function.outer"`, or a list of them. Uses the language's `textobjects.scm`, with nvim-treesitter-textobjects' capture names, and works inside injections. A missing `a` or `i` means the object has no such type |
| `pattern = PAT` | a Lua pattern, or a list of them. `a` is the match. `inner` is a pattern run on the match with exactly two empty `()` captures; they mark the inner part, e.g. `inner = "^.-%(().*()%)$"`. Without `inner`, `i` equals `a` |
| `pair = { OPEN, CLOSE }` | two strings, or a list of such pairs. One-character different delimiters match balanced text, longer ones the shortest span, identical ones adjacent occurrences on a line |
| `find = function(ctx) ... end` | returns a list of `{ a = RANGE, i = RANGE }` (see [Lua API](#lua-api-for-plugins) for `RANGE`). `ctx` holds `ai_type`, `id`, `reference` (the selection as a RANGE), `window` (`first_row`, `last_row`), `buffer_range`, `lines(first, last)`, `matches(first, last)` and `input` |

Two optional keys: `inner` (with `pattern`, as above) and `input = { "Label: ", ... }`, which prompts for each label when the object is used. The answers replace `%1`, `%2`, … in `pattern` (escaped) and `pair`, and are `ctx.input` for `find`. `?` is built this way. `to.add` with `false` on a punctuation id restores the paired-character fallback (the text between two of that character) rather than disabling it.

### Search

```lua
to.config.n_lines = 500                  -- rows searched above and below each selection
to.config.search_method = "cover_or_next"
```

| Method | Picks |
|---|---|
| `cover` | an object around the selection |
| `cover_or_next` (default) | `cover`, else the next one |
| `cover_or_prev` | `cover`, else the previous one |
| `cover_or_nearest` | `cover`, else the nearest |
| `next`, `prev`, `nearest` | ignore covering objects |

The search window is `n_lines` rows above and below each selection; selections whose windows overlap are searched together over their union. A `query` or `find` object larger than the window (a long function, `extra.buffer`) is still found; `pattern` and `pair` objects must fit in it.

`n` and `l` after the prefix pass `next` and `prev`. `require("neo.textobjects").select(ai, id, { count, search, input })` does a selection from your own bound function, and `goto(side, ai, id, opts)` a move. Both return whether anything was found. Messages: `no <id> textobject found`, `empty <id> textobject`, `no textobject <id>` and `textobject search timed out` (the tree-sitter query ran over its time budget).

### Extra objects

`require("neo.textobjects.extra")` provides objects that ship unbound. Bind them to letters of your choice.

| Name | Object |
|---|---|
| `extra.indent` | the block of lines indented at least as much as the cursor's line. `a` adds the less-indented lines around it |
| `extra.line` | the line. `i` skips its leading whitespace |
| `extra.number` | a number; `i` is the integer digits |
| `extra.buffer` | the whole buffer. `i` drops blank lines at the ends |
| `extra.call` | a function call whose name has no dots (the built-in `f` allows dots) |

### Example: a Neovim mini.ai config

This `init.lua` is a translation of a typical mini.ai setup that uses nvim-treesitter-textobjects captures:

```lua
local to = require("neo.textobjects")
local extra = require("neo.textobjects.extra")
to.config.n_lines = 500
to.add {
  o = { query = { a = { "@block.outer", "@conditional.outer", "@loop.outer" },
                  i = { "@block.inner", "@conditional.inner", "@loop.inner" } } },
  A = { query = { a = "@assignment.outer", i = "@assignment.inner" } },
  m = { query = { a = "@function.outer",   i = "@function.inner" } },
  c = { query = { a = "@comment.outer",    i = "@comment.inner" } },
  C = { query = { a = "@class.outer",      i = "@class.inner" } },
  Q = { pattern = [[(["'])%1%1.-%1%1%1]], inner = "^...().-()...$" },
  e = { pattern = { "%u[%l%d]+%f[^%l%d]", "%f[%S][%l%d]+%f[^%l%d]",
                    "%f[%P][%l%d]+%f[^%l%d]", "^[%l%d]+%f[^%l%d]" } },
  i = extra.indent, l = extra.line, N = extra.number, B = extra.buffer,
  f = extra.call,   -- no dots in the name; the built-in f allows dots
  F = { pattern = "%f[%w_%.][%w_%.]+%b()", inner = "^.-%(().*()%)$" },
}
```

The query objects need `textobjects.scm` for the language (see [Installing grammars](#installing-grammars)). Then `m a m` selects around a function, `m i m` its body, `m a n m` the next function and `g ] m` moves to the end of the next one.

## Editing plugins

Comments, surround and dial ship as Lua in the runtime (`runtime/lua/neo/`), keyed by `runtime/plugin/editing.lua`.

- **Comments** (`require("neo.comment")`): `toggle_lines{ double? }` comments every non-blank selected line at their least indent, or uncomments when all already are; `double = true` doubles the token (`##`). `toggle_block()` wraps each selection in the block template (`x` first for the whole line). The template comes from `commentstring` for the buffer's own language, else from the table `comment.langs[lang] = { line, block }` (extend it in `init.lua`); the language is the syntax layer at the line, so injected code gets its own. Comment.nvim's keys: `neo.keys.normal["g c"] = function() require("neo.comment").toggle_lines() end`.
- **Surround** (`require("neo.surround")`, mini.surround's model): `m s` adds, `m d` deletes, `m r` replaces, `m f`/`m F` move to the right/left edge, `m h` highlights the delimiters. A char is the pair to add or find: `enter` puts the selection on its own lines, `(`, `[`, `{`, `<` pad with spaces, `)`, `]`, `}`, `>` and `b` don't, `q` is `"`, `t` asks for a tag, `f` for a function name, and any other punctuation surrounds with itself. Finding uses the [textobjects](#textobjects) of the same id, searched from each cursor.
- **Dial** (`require("neo.dial")`, dial.nvim's defaults): decimal and hex numbers, `%Y/%m/%d`, `%m/%d` and `%H:%M` (the field under the cursor, carrying over), weekdays, months, `true`/`false`, `True`/`False`, semver, `and`/`or`, `&&`/`||`, `let`/`const`, hex colours (the channel under the cursor, else all), markdown headers and identifier case (`snake_case` → `camelCase` → `PascalCase` → `kebab-case` → `SCREAMING_SNAKE_CASE`). The match under the cursor wins, else the next one on its line. Add your own to `dial.augends`.
- **Todo comments** (`require("neo.todo")`, `runtime/plugin/todo.lua`): scans file buffers on `BufOpen` and `TextChanged` for `KEYWORD:` / `KEYWORD(x):` (`FIX`/`FIXME`/`BUG`/`FIXIT`/`ISSUE`, `TODO`, `DONE`, `HACK`, `WARN`/`WARNING`/`XXX`, `PERF`/`OPTIM`/`PERFORMANCE`/`OPTIMIZE`, `NOTE`/`INFO`, `TEST`/`TESTING`/`PASSED`/`FAILED`), painting extmarks in namespace `"todo"` (`TodoBg*`, `TodoFg*`, `TodoSign*`). `] t` / `[ t` jump between matches. `require("neo.todo").setup{ keywords = … }` replaces the keyword table. `neo.on` events include `BufOpen`, `BufWritePre`, `BufWritePost`, `FileType`, `ModeChanged`, `PaneEnter`, `LspAttach`, `TermExit` and `TextChanged`.

## Terminal buffers

Open a terminal buffer with `:term [cmd]` / `:terminal [cmd]` or toggle a docked bottom terminal panel with `space t` (`require("neo.terminal")`). `ctrl-'` toggles the same single panel from Normal, Extend and Insert mode alike (created on first use; closed scrolled away from the prompt in Normal mode it reopens there at the same scroll, closed at the prompt it reopens in Insert as before); closing it returns you in the mode you opened it from. The toggle is purely Lua (`runtime/plugin/terminal.lua` + `neo.terminal`). The toggle terminal's buffer is unlisted (`neo.bo.listed = false`), so it has no bufferline tab and is not in the buffers picker; other terminals are listed. In Insert mode in a terminal the mode indicator reads `TRM` (`ModeTerminal`).
A terminal buffer is named after the title its program sets, else `<cwd>: <process>` after its foreground process and that process's directory (read from `/proc` on Linux), plus `[exited N]` once it ends. `:rename-terminal <name>` gives it a fixed name; `:rename-terminal` alone restores the default.

- **Insert mode**: keys go to the running PTY process (supporting full-screen TUI apps on the alternate screen, ANSI 16/256/RGB colors, cursor visibility and shape). Press `Esc` on the primary screen, or `ctrl-\ ctrl-n` anywhere (including full-screen TUI apps where `Esc` goes to the app), to return to Normal mode.
- **Mouse reporting**: a program that turns mouse reporting on (DECSET 1000/1002/1003, htop, vim, …) receives clicks, drags and the wheel at its pane coordinates (SGR encoding when it asks for 1006, legacy otherwise) instead of neo placing the cursor. The client sends no button-up, so a click is a press plus a synthesized release, for the left, middle and right buttons alike (a middle click goes to the app, not neo's paste).
- **Normal / Extend mode**: scrollback and program output are read-only, so all neo motions, search (`/`, `?`, `n`, `N`), yank (`y`), selections, multicursors and macros work freely across history. On an interactive shell (`fish`, `bash`, `zsh`), OSC 133 shell integration marks the active command-line area after the prompt so all Normal/Extend edit and change actions (`d`, `c`, `r`, `p`, `~`, `ctrl-a`/`ctrl-x`, `u`/`U`, multicursors, `.`, textobjects) work natively there and flush back to the shell on `Enter` or `Tab` (`ctrl-c` discards a draft and sends `SIGINT`).
- **Prompt, output, and boundary isolation**: `P` / `O` select prompts and non-empty command outputs (`m a P`, `m i P`, `] P`, `[ P`, `] O`, `[ O`, `g [`, `g ]`, with `] <id>` / `[ <id>` placing the cursor at the end/start in the direction of travel). `p` selects paragraphs in both scrollback and the active command line. Scrollback and editable input act as separate halves (`x`, `X`, `%`, textobjects, and Normal motions never combine them unless you explicitly extend across with `v`; `%%` selects the whole buffer).
- **Configuration & Lua**: customize terminal Normal/Extend keys under `[keys.terminal]` (`neo.keys.terminal`), keep exited terminals open with `auto_close_terminal = false` (`:set auto_close_terminal false`), and configure panel layout via `require("neo.terminal").setup({ layout = ... })` or drive buffers directly with `neo.terminal.{open,zones,send,running,enter_insert}`.

## Unsaved changes and detaching

- A close or quit that would drop a modified buffer is **refused** with `unsaved changes: <names>; add ! to override`. This covers `:q` on a split, `:close-space`, `ctrl-w q/Q/X`, and `:e` from a modified `[scratch]`. Add `!` to force it: `:q!`, `:e! file`.
- **Detaching never loses data.** `:detach`, `:q` / `:wq` on the last pane, or simply closing the terminal, leaves the window, its layout, its terminals (still running) and its unsaved edits in the server. Run `neo` again in the same project (and session) to get them back.
- sudo is built in. A file neo can't read opens through `sudo cat`, and a file it can't write (or create) saves through `sudo dd`. Cached sudo credentials are tried first (`sudo -n`); otherwise a masked `[sudo] password` prompt asks, and the password goes to `sudo -S` on stdin only (never stored, never recorded into a macro). The statusline shows a lock (``) next to a file neo can't write and an open lock (``) once sudo has read or written it.
- Saving is atomic: the file is written to a temp file and renamed into place. Symlinks are written through, file permissions are kept, and CRLF line endings are preserved.

## Typical workflows

```sh
neo src/main.rs              # edit a file
# … in a second terminal, same project:
neo                          # new window in the same space; :e src/main.rs to edit it live
neo --session scratch notes.md   # a completely separate server
```

To stop the server, run `neo --kill-server` (add `--session <name>` for a non-default session; `--force` discards unsaved changes). If the server ever gets stuck and doesn't answer, kill the `neo --server --session <name>` process. Its log is in `~/.local/state/neo/`.

## Limitations

These are known gaps; they are planned for later:

- Configuration covers only three options, key bindings and highlighting.
- Textobject patterns and pairs search only the `n_lines` window around each selection.
- Language servers: completion flattens snippets (no tab stops). No range formatting, external formatters, inlay hints or semantic tokens. Hover shows markdown as plain text. A server that never answers a request isn't timed out.
- Highlighting uses only `highlights.scm` and `injections.scm`: no folds, indents, locals or conceal. There is no 256-color fallback for RGB colors (truecolor is assumed), no in-editor install command and no `ensure_installed` list. Parsers stay loaded until the server exits.
- A custom Lua predicate has no time limit, like `:lua`: an infinite loop in one hangs the server.
- A file over the parse time limit stays unhighlighted while you edit it. It is retried only after `:reload-config`, or once its size drops below half of what it was when parsing timed out. Injections are re-queried over the whole tree on each update.
- A capture can't unset an attribute (such as `bold`) that a lower-priority capture set.
- `; inherits:` names are read only from the files that are used (the base and the `; extends` files). Neovim also reads them from a second base file that it otherwise ignores. An `inherits` modeline without the colon isn't recognized.
- A file you open replaces the pane's buffer. Replaced buffers stay in the session; `gn` / `gp` and the buffers picker reach them.
- Pickers: confirm opens only the item under the cursor (or the selection, for multibuffers); no frecency ranking; previews show files and buffers only. `:reload-config` closes open pickers.
- Explorer: no trash (deletes are permanent) and no file watching (changes made outside neo, git status included, show after `:reload`, an apply or a write from neo). Filtered views don't collapse directories or gray ignored files. Moving across filesystems fails and is reported. Buffers of deleted files stay open. `:wa` doesn't write explorer buffers.
- Multibuffers: language server features (hover, goto, completion, rename, code actions) and textobjects don't work inside one; `alt-enter` opens the file first. Excerpts can't be expanded in place. `alt-u` / `alt-U` don't work there. A file renamed with `:w <path>` keeps its old header. `:w` there doesn't format on save, like `:wa`.
- No system clipboard. A file changed on disk isn't reloaded by itself: use `:reload` (or `:reload-all`).
- Motions are char-based rather than grapheme-aware.

## Development

```sh
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Plans and design notes live in `docs/superpowers/plans/`.
