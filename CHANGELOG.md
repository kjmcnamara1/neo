# Changelog

All notable changes to neo are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and neo adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- The horizontal mouse wheel (tilt or thumb wheel) and shift + wheel scroll
  the pane under the pointer sideways (when `wrap` is off), pulling the cursor
  along in the focused pane; terminal apps reporting the mouse get them as
  buttons 66/67. Protocol version 22.
- `G` goes to the absolute line number given by a count (`10G`, `34G`, …) or
  to the end of the file without one, extending in Extend mode.

### Changed

- The global statusline and bufferline are combined into one bar at the top
  (row 0) by default, with buffer tabs in the filename area between the left
  status info and the right status info; messages and prompts overlay the
  bottom row without shifting layout. Standalone `bufferline` and per-pane
  `pane_statusline` remain available.

### Fixed

- Gitsigns now refreshes the sign column (and space/explorer git status) when
  `.git` state changes outside neo via a new `GitChanged` autocmd, and no
  longer shows a phantom added sign on clean newline-terminated files.
- In Extend mode, `] <id>` / `[ <id>` textobject motions (such as `]p`/`[p`),
  `]d`/`[d`/`]D`/`[D` diagnostic jumps, and `]]`/`[[` reference jumps now
  extend the selection instead of replacing it.

## [0.4.0] - 2026-12-24

### Added

- Helix's shell commands: `|` pipes each selection through a shell command and
  replaces it with the output, `alt-|` pipes it to one and drops the output,
  `!` / `alt-!` insert a command's output before / after each selection, all
  one undo step; typed as `:pipe`, `:pipe-to`, `:insert-output` and
  `:append-output`. `:sh` (`:run-shell-command`) shows a command's output in a
  popup. Commands run with `sh -c` in the space root, are killed after 10s, and
  a failure shows its stderr and changes nothing. The prompt keeps its own
  history.
- The expression register: `"=` asks for a Lua expression and the next
  `p`/`P`/`R` pastes its value (a list table gives one value per selection).
- Numbered registers: `0` holds the last yank to `"`, `1`–`9` the last nine
  deletes and changes (newest in `1`).
- A per-buffer changelist: `g;` / `g,` go to older / newer change positions
  (with counts), vim style.
- Every action runs from the `:` line by name (`:goto_next_buffer`), and `:`
  completion offers action names with their descriptions.
- `neo.api.add_action(name, fn, { desc = … })` adds a custom action, usable by
  name in `config.toml` and `neo.keys` bindings, from `:` and `neo.action`, and
  listed in the `actions` picker with its description.
- `config.toml` key tables: `{ action = "…", desc = "…" }` labels a key in
  which-key and `{ group = "…" }` names a prefix.
- `.` repeats the last change of any kind, not only the last insert: the
  keys of the last command that edited text (`d`, `c` and its insert, `r`,
  paste, indent, `J`, case changes, and Lua-bound edits such as surround,
  comments and dial), replayed on the current selections. Selection moves
  and `:` commands don't replace it; a count on `.` replaces the change's own
  count (or repeats a count-less change), and `.` inside a macro repeats the
  macro's own change. The action is now `repeat_last_change`
  (`repeat_last_insert` still works).
- Mouse: a double click selects the word under the pointer (`miw`-style), a
  triple click its line, and a middle click pastes the primary selection (`*`)
  where you click (Helix's `middle_click_paste`). Terminal apps with mouse
  reporting get middle and right clicks too.
- A `mouse` option (default on; `space u m` toggles it): `:set mouse=off`
  releases the mouse to the terminal emulator so its own selection works
  without shift-drag.
- `zm` / `zr` close the deepest open fold level / open the shallowest closed
  one.
- Explorer directories fold with the editor's fold keys: `za`/`zc`/`zo` on a
  directory (or, from inside one, its enclosing directory), `zC`/`zO` its
  whole subtree, `zM`/`zR` everything, `zm`/`zr` a level at a time. All but
  `za`/`zc`/`zo` need a written explorer; `zO`/`zR` stop after 2000
  directories.
- `[include] files` and `[include.optional] files` in `config.toml` split the
  config over several files (relative to the including file; `~`, `$VAR`
  expand, globs like `conf.d/*.toml` match in path order), merged in list
  order under the including file; included files and glob matches are
  watched for hot reload.
- The config reloads by itself when `config.toml`, `init.lua` or a file under
  the config directory's `lua/` or `themes/` changes on disk.
- An `actions` picker (`space s a`) listing every action with its description,
  the `:` commands that run it and the keys bound to it, backed by
  `neo.actions()`.
- `:restart` restarts the session server: it saves the session (unsaved text
  included) and exits, and each local client re-runs `neo` (the binary on disk,
  so a rebuild takes over), which starts a new server and reattaches to its
  space.
- `Added`, `Changed` and `Removed` highlight groups (nvim's generic diff
  colours). The explorer's git groups (`ExplorerGitAdded`/`Modified`/`Deleted`),
  gitsigns' and the statusline's diff counts link to them by default, so a
  theme sets them once.
- `.desktop` files are detected as INI (freedesktop entries).
- Terminal buffer names follow the foreground process outside Linux too
  (macOS, the BSDs): without `/proc`, neo asks `ps` for its name and `lsof`
  for its directory.
- Floating pickers (and every `neo.win.open` float) dim the window beneath
  them with the new `Backdrop` group; `backdrop = false` in the spec turns it
  off.
- Syntax-tree selection motions, as in Helix: `alt-o` expands each selection
  to the enclosing syntax node, `alt-i` shrinks it back (or to the node's
  first child), `alt-n`/`alt-p` select the next/previous sibling node, in
  Normal and Extend mode and across language injections
  (`expand_selection`, `shrink_selection`, `select_next_sibling`,
  `select_prev_sibling`).

### Changed

- `pin_buffer` moved from `alt-p` to `alt-P`; `alt-p` is now
  `select_prev_sibling`.
- The gutter reads `signs | number | git | fold`. Extmark signs set with
  `sign_pos = "right"` go in a 1-cell git column right of the line numbers,
  and gitsigns uses it. A 2-cell fold column after it shows `›` on closed
  folds and `⌄` on open ones, or only the cursor line's with the new
  `fold_icons_cursorline` option (default off). `signcolumn` governs all
  three columns (`auto` shows each one only while it has content, and the
  fold column whenever the git column shows), and the `FoldColumn` group
  colours the icons.
- Indent guides are no longer drawn in the first text column.

- Nerd Font glyphs are opt-in: the new `nerd_font` option (default off)
  gates devicons, folder, git, branch, pin, lock and completion-kind icons
  and todo signs; off, neo draws plain stand-ins (`▾`/`▸`, git status
  letters, `git:`, `^`, `[RO]`, `[sudo]`, `●`), so it looks right without a
  Nerd Font. Set `nerd_font = true` to get the icons back.
  `scripts/nerd-glyphs.sh` lists every glyph left in the source.
- `g n`/`g p` (`:bn`/`:bp`) cycle through buffers in the bufferline's tab
  order (pinned tabs first, then moved tabs), not the order they were opened.
- The bufferline is plain: each tab is the file's name, without devicons or
  diagnostic counts. Tabs that share a name also show their directory, dimmed
  and shortened fish-style (`s/c/mod.rs`, relative to the space root, absolute
  with `~` for home outside it), with more letters where one can't tell them
  apart (`s/ls/mod.rs`, `s/lu/mod.rs`).
- The statusline is the window's last row, and the message row is gone while
  there is nothing to show: the panes get that row back, and a message, the
  `:`/`/` prompt or a confirm draw over the panes' last row, right above the
  statusline (with `pane_statusline` or no statusline, over the very bottom
  row), so the layout never moves.

### Fixed

- `ctrl-\ ctrl-n` leaves a terminal's Insert mode in terminals without the
  kitty keyboard protocol (and inside tmux), where `ctrl-\` used to arrive
  as `ctrl-4`.
- `o`/`O` open a line after the last / before the first line of each
  selection, not next to its cursor.
- External formatters run in the file's directory (unless the formatter sets
  `cwd`), so formatters reading stdin find their config: `taplo` now respects
  a `.taplo.toml` next to or above the file.

## [0.3.0] - 2026-12-22

### Added

- Remote `neo` server connections over SSH stdio tunnels (`--remote HOST`,
  `--stdio`, `[remote.<name>]` in `config.toml`, `:connect`/`:disconnect`,
  `:space <remote>:<name>`, `neo.remotes()`/`neo.remote.*`, and remote entries
  in the `space w` workspaces picker) with standby connection reuse,
  live shared-window mirroring, `/run/user/<uid>` fallback when
  `XDG_RUNTIME_DIR` is unset over SSH, per-window peer space lists,
  statusline remote labels, `:qa` exiting the local client cleanly, and
  fallback to the local window on remote server shutdown. Protocol version 19.
- `:version` command prints the current version (e.g. `neo 0.2.1`).
- `:kill-server` command stops the session server (`:kill-server!` discards
  unsaved changes).
- In terminals that speak Kitty's multiple cursors protocol (kitty 0.43+),
  the focused pane's secondary cursors are drawn by the terminal as real
  cursors shaped like the primary and coloured with `CursorSecondary`
  (`CSI > 30`/`40`), instead of painted cells. Protocol version 16.

### Fixed

- Terminal scrollback and primary-screen rows are no longer truncated when a
  pane or window narrows (overflow cells are kept across resizes, shrinking
  during alt-screen preserves used primary rows, and `EL`/`ED` clear hidden
  overflow cleanly). Primary-screen terminal panes now respect `wrap`,
  `linebreak`, and `breakindent` (alt-screen TUIs remain unwrapped).
- Scrolling (`ctrl-d`/`ctrl-u`, PageUp/PageDown, mouse wheel), view alignment
  (`zz`/`zt`/`zb`), `gt`/`gm`/`gb`, `neo.win.visible_rows`, and mouse clicks
  now account for soft-wrapped rows, closed folds, virtual lines, sticky
  headers, and float chrome/borders consistently.
- Horizontal scroll is preserved when `wrap` is off alongside folds, sticky
  headers, and virtual lines; wide characters and tabs on horizontally scrolled
  sticky headers and `breakindent` steps no longer underflow.
- Terminal scroll regions exclude sticky headers, active scrollbars, and
  rendered images, and pane preview images recompute their placement
  dynamically on resize and layout changes.

## [0.2.1] - 2026-12-18

### Added

- `&` aligns the cursors: pads before each selection so the cursors line up
  (left cursors left-align the text, right cursors right-align it; tabs and
  wide characters counted).
- Streaming jobs: `neo.job` takes `on_stdout`/`on_stderr` callbacks (output
  chunks as they arrive) and
  `stdin = true` (feed it with `neo.job_write(id, data)`, end it with
  `neo.job_close_stdin(id)`).
- `require("neo.async")`: coroutine helpers (`run`, `wrap`, `system`, `sleep`,
  `yield_now`, `getkey`, `prompt`) so plugins can wait without blocking the
  server.
- `neo.buf.version`, `neo.buf.park_write`/`finish_write` for writes that wait on
  async work.
- `scroll_ops` option (default on): pane scrolls reach the terminal as scroll
  region operations instead of repainting every cell.
- `NEO_TRACE_SLOW=<ms>` logs server events slower than that.

### Fixed

- Scrolling up (mouse wheel, `z k`, `ctrl-u`) from the bottom of a file no
  longer snaps straight back to the bottom.
- A terminal program could crash the server with a scroll inside left/right
  margins; a flood of combining marks no longer freezes it.
- git runs with `core.fsmonitor=false` (and diffs without external diff or
  textconv), so opening an untrusted repository cannot run its config's
  commands.
- A session file that fails to load is kept as `<name>.json.bad-<secs>`
  instead of being overwritten.
- Unsaved buffers that no pane shows are kept in the session file.
- Saving with sudo writes `<file>.neo-new`, copies owner and mode, then
  renames it over the target, so a failed or timed-out save never truncates
  the file; non-UTF-8 paths are refused. It needs only POSIX tools (works
  with busybox), and a hard-linked file is written in place so its other
  names keep sharing it.
- A writable file in a read-only directory falls back to the sudo save
  instead of failing.
- The plugin manager never overwrites a lockfile it could not parse, writes
  it atomically, and never deletes a local `dir` plugin or a checkout with
  changes.
- `:%s` no longer edits the empty line after a final newline.
- Incrementing a number too large to represent leaves it unchanged (Rust and
  `dial`).
- LSP requests that never get a reply expire after 10 s (`$/cancelRequest`),
  so semantic tokens and inlay hints keep refreshing.
- Job timeouts and `--kill-server` kill the job's whole process group.
- A client that stops reading (suspended) no longer makes the server's
  memory grow; it gets a full redraw when it resumes.
- Live grep truncates lines to 500 characters and stops at 100,000 results;
  the picker count then ends in `+` (`312/100000+`).
- `:PackUpdate` refuses a plugin checkout with uncommitted edits to tracked
  files instead of discarding them.
- A plugin lockfile whose entries are not objects is treated as invalid (kept,
  not saved over) instead of raising errors, and an invalid lockfile is
  reported once at startup.
- A client detached (or stopped by `--kill-server`) while suspended with a
  backlog of frames exits cleanly when resumed instead of printing "lost
  connection to neo server".

### Changed

- Typing in large files no longer recomputes folds and indent captures for
  the whole file on every key (folds are computed on first use; indent
  captures on Enter); frames no longer hash every diagnostic or scan every
  extmark.
- Indent folds update incrementally: an edit rescans only the lines it
  touched (~0.9 ms per key at 200k lines instead of ~11 ms).
- Terminal output and job output arriving together are handled in one batch.
- Session and undo files are written with mode 0600 and synced.
- `nucleo-matcher` and `streaming-iterator` dropped as direct dependencies.

- External formatters and the venv selector run asynchronously: format-on-save
  no longer freezes the editor while the formatter runs.
- Semantic tokens, inlay hints and large-file parses decode off the server
  thread.
- Pane rendering caches unchanged rows, so scrolling redraws only the new
  lines.

## [0.2.0] - 2026-12-15

### Added

- A lazy.nvim-style plugin manager (`require("neo.plugins").setup{...}` in
  `init.lua`): specs clone from git into the data dir's `plugins/`, pin to the
  `pack-lock.json` lockfile in the config dir, and load eagerly or lazily on
  key, filetype, event, command or `require()` triggers, with `:Pack`,
  `:PackSync`, `:PackInstall`, `:PackUpdate`, `:PackClean` and `:PackRestore`.
- Release workflow: tagging `vX.Y.Z` builds Linux x86_64 and aarch64 archives, publishes a GitHub
  release with notes from this file, and updates the AUR packages `neo`, `neo-bin` and `neo-git`.
- `mise run check`, `mise run bump` and the `release:*` tasks.
- Built-in sudo: unreadable files open and unwritable files save through `sudo`, with a password
  prompt and lock icons in the statusline.
- Pattern highlighting for files without a tree-sitter grammar (fstab, hosts, crontab, `.env`,
  ignore files, `*.conf`, …); systemd units and podman quadlets use the `ini` grammar.
- Indentation detection (`detect_indent`, on by default).
- Marks (`` ` `` to set, `'` to restore, `''` to alternate), persisted across restarts.
- `:cd` and `:pwd`; the `:` prompt's fuzzy completion menu opens as you type. Path arguments (`:e`, `:cd`, `:w`, `:space`, …) and their completion expand `~`.
- `neo --list-sessions`: list the sessions with a running server.
- Kitty graphics image previews: picker and explorer previews show images
  (PNG directly, other formats via ImageMagick) in terminals that answer the
  graphics query, with a `[image: …]` placeholder otherwise
  (`image_preview` option, `neo.image` Lua API). Images keep their aspect ratio and convert off the
  server thread. Protocol version 13.
- Smooth scrolling after snacks.nvim's `Snacks.scroll`: every key that
  scrolls a pane (`ctrl-d`/`ctrl-u`, page keys, `g g`/`g e`, `z t`/`z z`/`z b`,
  search jumps, …) animates over 200 ms in timed frames, the cursor staying
  put (`require("neo.scroll").setup` takes snacks' `animate`/`animate_repeat`),
  via the new `WinScrolled` event, `neo.win.{scroll,set_scroll}` and
  `neo.defer_fn` timers.
- The which-key popup waits 500 ms after the last key before it shows.
- Pickers: `left`/`right`/`bottom`/`vscode`/`code_action` layouts, `preview = "main"`, `auto_close = false`, `focus = "list"`, `filename_first`; resume (`space space`, with the last filter text) and recent files (`space s r`, persisted), plus sources for projects, command history, jumps, marks, undo history, filetypes, keymaps, highlights, themes (live), notifications, icons and man pages. `space p` is projects now (the pickers list is `space s p`, symbols `space s s`).
- Git hunks and diffs: gitsigns signs (staged hunks dimmed), `]h`/`[h`, the `h` textobject, stage/unstage/reset hunk, inline deleted preview and cursor-following blame (`Not Committed Yet` on new lines) (`space g s/u/r/i/b`); a unified/side-by-side (scroll- and cursor-synced) diff viewer (`space g d/D`, difftastic/delta when installed) and a toggling lazygit float (`space g g/f`). `neo.win.sync_scroll` syncs any panes' scrolls.
- Explorer `exclude` globs (default `.jj`, `.pytest_cache`, `.ruff_cache`), also honoured by the files/grep pickers.
- Scratch buffers (`space .`/`space S`), `space u` option toggles (new `diagnostics` and `treesitter` options), and an opt-in dashboard (`require("neo.dashboard").open()`).
- Terminals: `ctrl-'` toggles the one terminal panel from any mode (keeping your scroll position when closed scrolled up, returning you in the mode you opened it from), the toggle terminal no longer appears in the bufferline or buffers picker (other terminals do; `neo.bo.listed`), the mode indicator reads `TRM` in its own `ModeTerminal` colour, and mouse reporting (clicks, drags, wheel) is forwarded to terminal apps that ask for it.

### Changed

- Smooth scrolling is now opt-in: enable it in `init.lua` with
  `require("neo.scroll").setup()`.
- File search and grep walk in parallel, and picker matching runs on background threads.
- The scrollbar is on by default and shows only the thumb (no markers).
- Normal/Extend `l`, `j` and `k` no longer put the cursor on a line's newline.
- Staged git signs default to their unstaged colours at half brightness, like gitsigns.
- `:inspect` draws each highlight group name in that group.

### Removed

- `:suda-read` and `:suda-write` (replaced by built-in sudo).

### Fixed

- Deleting the last line moves the cursor to the new last line.
- Restored buffers get their `BufOpen` decorations.
- Windowless events (restored buffers' `BufOpen`) run in a window of the buffer's space, so gitsigns signs show after a server restart.
- `g n`/`g p` (`:bn`/`:bp`) skip unlisted buffers such as the toggle terminal.
- Git config files (`.gitconfig`, `*.gitconfig`, `.gitmodules`, `.git/config`, `~/.config/git/config`) are detected as `git_config`, so its grammar auto-installs.
- Multiline and wrapped prompts in `fish`, `zsh`, and `bash` keep all lines on `Esc` (and preserve `fish` continuation indentation visually), re-entering `TRM` immediately restores the live screen, and explicit `:term bash`/`zsh`/`fish` launches enable shell integration (fixing `zsh` `ZDOTDIR` loading and Starship prompt wrapping).
