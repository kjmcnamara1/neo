# Changelog

All notable changes to neo are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and neo adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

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

### Changed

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
