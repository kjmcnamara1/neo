# neo

A modal terminal text editor modeled on [Helix](https://helix-editor.com), built like tmux: a background **session server** owns every buffer, layout and undo history, and each `neo` you run in a terminal is a thin client attached to it over a Unix socket. Close a terminal, or detach, and nothing is lost. Run `neo` again to pick up where you left off, or open a second terminal that edits the same buffers live.

> Status: early. It has core Helix-style editing, splits, multiple terminals and sessions. It has a `config.toml` and an `init.lua` for options and keymaps, and tree-sitter syntax highlighting with nvim-style queries and themes. It has no clipboard, LSP or buffer picker yet (see [Limitations](#limitations)).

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
neo --install-grammar [LANG]...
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
| `--install-grammar [LANG]...` | Install or update tree-sitter grammars, then exit (see [Installing grammars](#installing-grammars)). It never contacts a server. Can't be combined with files, `--space`, `--new-space` or `--kill-server`. |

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
| `:reload-config` | re-read `config.toml` and `init.lua` (see [Configuration](#configuration)), and reload parsers, queries and themes |
| `:lua <code>` | run Lua in this window (see [Lua](#lua-initlua)) |

Inside the prompt, these keys edit the line: `←`, `→`, `Home`, `End`, `Backspace`, `Delete` and `ctrl-u` (clear). `Enter` runs the command. `Esc` cancels, as does `Backspace` on an empty line.

In the `:` prompt, `Tab` completes the word before the cursor: a command name, or a file path (relative to the space root) after `w`, `e`, `o`, `sp`, `vs` and their long forms. A single match is inserted; several are listed above the prompt, and `Tab` / `shift-Tab` cycle through them. Dotfiles are offered only once you type the leading `.`.

After a prefix key such as `g` or `ctrl-w`, a which-key popup at the bottom right lists the keys that can follow and the action each runs.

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

Besides `[options]`, `[keys.normal]`, `[keys.extend]` and `[keys.insert]`, the file takes the top-level keys `theme`, `runtimepath` and `auto_install`, and the tables `[highlight.<group>]`, `[filetype.extension]`, `[filetype.filename]` and `[grammar.<lang>]` (see [Syntax highlighting and themes](#syntax-highlighting-and-themes)). Key overrides are applied on top of the built-in keymap, so you only list what you change.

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

`neo.text()` returns the focused buffer's text, `neo.path()` its path (or nil) and `neo.mode()` the mode (`"normal"`, `"insert"`, `"extend"`). `neo.cmd`, `neo.action`, `neo.notify` and these readers need a window, so they only work in a bound function or `:lua`, not while `init.lua` itself runs. `neo.o` and `neo.keys` work everywhere; at runtime they change the whole session. `print` writes to the server log. `neo.api` holds the highlighting, theme and grammar functions (see [Lua API](#lua-api)).

If `init.lua` raises an error, the whole file is rejected, like a broken `config.toml`: on reload the previous Lua state and settings stay, and the window shows `init.lua: <error>`. `:reload-config` reruns `init.lua` in a fresh Lua state. Errors in a bound function or `:lua` show as `lua: <error>`. Lua can't run more Lua (`neo.cmd("lua …")` inside Lua is an error). There is no time limit: a Lua infinite loop hangs the server.

## Syntax highlighting and themes

neo highlights with [tree-sitter](https://tree-sitter.github.io) and follows **Neovim's conventions**: nvim-treesitter's capture names, predicates and directives, nvim's query-file rules (`; extends`, `; inherits:`) and nvim-style highlight groups and namespaces. Query files written for Neovim work unchanged. Grammars are native shared objects loaded at runtime. None is compiled into neo. Truecolor output is assumed.

### Runtime path

neo looks for `parser/`, `queries/` and `themes/` in these directories, in order:

1. the config directory (`$XDG_CONFIG_HOME/neo`, else `~/.config/neo`): your own queries and themes
2. the site directory (`$XDG_DATA_HOME/neo/site`, else `~/.local/share/neo/site`): where the installer writes
3. the entries of the top-level `config.toml` key `runtimepath`, in order. Each must be absolute or start with `~`.

```toml
runtimepath = ["~/.local/share/nvim/site"]   # e.g. reuse nvim's parsers
```

A parser is `parser/<lang>.so` in the first directory that has one. Language names (in filetype tables, injections and grammar entries) must match `[A-Za-z0-9_-]+`.

### Filetypes

A buffer's language comes from its file name, then its extension. neo has a built-in table of common ones (`rs`→rust, `py`→python, `sh`→bash, `toml`, `lua`, `Makefile`→make, …). Add to it or override it:

```toml
[filetype.extension]
xsh = "xonsh"

[filetype.filename]
".bashrc" = "bash"
```

Precedence: your file names, built-in file names, your extensions, built-in extensions. A language with no parser stays unhighlighted, with no message. `:w <newpath>` re-detects the language.

### Installing grammars

```sh
neo --install-grammar python toml bash   # install (or update) these
neo --install-grammar                    # reinstall every grammar in site/parser/
```

The installer runs in the client process and needs `git` and the [`tree-sitter` CLI](https://github.com/tree-sitter/tree-sitter/tree/master/cli). Grammar sources come from a pinned commit of [nvim-treesitter](https://github.com/nvim-treesitter/nvim-treesitter) (its `parsers.lua`), fetched into `$XDG_CACHE_HOME/neo/nvim-treesitter` (else `~/.cache/neo/nvim-treesitter`). For each language, plus its `requires` and the languages its queries `; inherits:`, it fetches the grammar repo at its pinned revision, builds it with `tree-sitter build` (after `tree-sitter generate` when the entry asks for it), installs `site/parser/<lang>.so` and copies nvim-treesitter's `queries/<lang>/*.scm` to `site/queries/<lang>/`. The parser is written to a temp file and renamed into place, so a running server is unaffected until it reloads the language. A parser reinstalled at a path the server already loaded is loaded from a uniquely named copy, so the new build takes effect without a restart.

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

Auto-install builds grammar code: `tree-sitter generate` may run a grammar's `grammar.js`, and the build compiles its C. Sources are nvim-treesitter's pinned list or entries you declared, the same trust nvim-treesitter's own auto-install asks for.

### Queries

neo uses `highlights.scm` and `injections.scm`. For a language and kind it collects `queries/<lang>/<kind>.scm` from every runtime-path directory, as Neovim does:

- The **base** is the first file without a `; extends` modeline in its leading comment lines, so your own file without `; extends` **replaces** the installed one. A file with `; inherits:` but no `; extends` is a base file too.
- Every `; extends` file is appended after the base, in runtime-path order. To add to the installed queries, start your file with `; extends`. A file whose `; inherits:` list names its own language (`; inherits: python` in `python/highlights.scm`) also counts as extending; that name is skipped.
- `; inherits: a,b` (on the base or an extending file) prepends the resolved queries of `a` and `b`. A parenthesized name (`; inherits: (jsx)`) is optional: it is included when the language is opened directly, and skipped when that language's query is itself being inherited by another's. Cycles are an error.

Queries are compiled once and cached until `:reload-config`. A compile error shows as `query: <lang>/<kind>: <file>:<line>: <msg>`, and only that language goes unhighlighted.

**Predicates and directives** are the set nvim-treesitter uses: `eq?`, `any-of?`, `match?` / `vim-match?` (vim regex, translated to Rust regex; `\c` ignores case, `\@` is unsupported), `lua-match?` (Lua patterns, run by LuaJIT), `contains?`, `has-ancestor?`, `has-parent?` and `kind-eq?`, each with its `not-` form; `set!` (`priority`, `injection.language`, `injection.combined`, `injection.include-children`, `injection.self`, `injection.parent`), `offset!`, `gsub!` and `trim!`. A `match?` regex neo can't translate disables only its pattern, with a `query:` warning. An unknown predicate makes its matches fail, with one warning per name, so the rest of the query still works. Unknown directives and other `set!` keys are ignored.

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

Attributes: `fg`, `bg`, `bold`, `italic`, `underline`, `strikethrough`, `reverse` and `link`. Colors are `"#rrggbb"`, a palette index `0`–`255`, an ANSI name (`black` `red` `green` `yellow` `blue` `magenta` `cyan` `white`, or `bright_` plus one of those), or `"none"` (the terminal default). Any other key is an error.

`link = "Other"` starts from `Other`'s fully resolved style, and the group's own keys then override it. **This differs from Neovim**, where `link` ignores the group's other keys. Link cycles are an error.

The UI groups are `Normal` (text and empty areas), `Selection`, `Cursor` (secondary and unfocused cursors), `ErrorMsg`, `WinSeparator`, `Pmenu` (the which-key popup and completion list) and `PmenuSel` (the selected completion).

Select a theme by its `name`, and override single groups, in `config.toml`:

```toml
theme = "Sample Dark"

[highlight.Selection]
fg = "red"

[highlight."@comment"]
italic = true
```

All `themes/*.toml` files on the runtime path are scanned. If two share a name, the first in runtime-path order wins. An unknown name is a config error (`config: theme "X" not found`), and the previous config stays. A broken theme file is an error (`theme: <file>: <msg>`) only when it's the selected one or its `name` can't be read.

Without `theme`, neo uses its built-in default theme. It uses only your terminal's own colors: the default foreground and background, the 16 ANSI colors and attributes, never RGB. Its UI groups always sit beneath a selected theme, so a theme without `Selection` still shows selections. Its syntax groups apply only when no theme is selected.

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
| `neo.api.add_predicate(name, fn)` | a custom query predicate (see [Queries](#queries)) |

In a pane with a namespace, each step of a group's name fallback checks the namespace first, then the global groups. UI groups outside panes (the message line, `WinSeparator`) use the global groups only.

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

- Configuration covers only three options, key bindings and highlighting.
- No textobjects, `s` split-select, macros, marks or jumplist.
- Highlighting uses only `highlights.scm` and `injections.scm`: no folds, indents, locals or conceal. There is no 256-color fallback for RGB colors (truecolor is assumed), no in-editor install command and no `ensure_installed` list. Parsers stay loaded until the server exits.
- A custom Lua predicate has no time limit, like `:lua`: an infinite loop in one hangs the server.
- A file over the parse time limit stays unhighlighted while you edit it. It is retried only after `:reload-config`, or once its size drops below half of what it was when parsing timed out. Injections are re-queried over the whole tree on each update.
- A capture can't unset an attribute (such as `bold`) that a lower-priority capture set.
- `; inherits:` names are read only from the files that are used (the base and the `; extends` files). Neovim also reads them from a second base file that it otherwise ignores. An `inherits` modeline without the colon isn't recognized.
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
