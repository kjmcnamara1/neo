# TODO

## Core

- [x] Plan 15: async Lua and a responsive server thread (`docs/superpowers/plans/2026-12-15-neo-plan-15-async-lua.md`).
- [x] Plan 16: cheap scrolling, terminal scroll ops + incremental pane render (`docs/superpowers/plans/2026-12-15-neo-plan-16-scroll-redraw.md`).
- [x] Scrollable popups: the which-key box cuts off entries past the window height.
- [x] Expand `~` in paths, for `:` path completion and the path commands (`:e`, `:w`, …).
- [x] Completion for the `/` and `?` search prompts.
- [x] Undercurl and underline colour (`sp`) in `Style`, so diagnostics can draw a coloured squiggle instead of a plain underline.
- [x] A `NormalNC` group for unfocused panes (nvim's inactive-window background, onenord's `fade_nc`).
- [x] `Added`, `Removed` and `Changed` groups for the explorer's git colours to link to by default, as snacks does.
- [x] LSP semantic tokens drawn with `@lsp.type.*` / `@lsp.mod.*` / `@lsp.typemod.*` groups.
- [x] Mouse: right and middle clicks, double-click to select a word, and middle-click to close a bufferline tab.
- [x] Mouse: clicks, drags and the wheel are forwarded to programs running in a terminal buffer that turn on mouse reporting (htop, vim); middle/right buttons too.
- [x] Mouse: a way to turn off mouse capture, so the terminal emulator's own selection works without shift-drag.
- [x] Terminal buffer names: follow the foreground process outside Linux (it is read from `/proc` now).
- [x] Search buffer with "/"
- [ ] Filter buffer lines with "\"
- [x] Actions vs commands
  - Everything should be an action in the editor that can be invoked via cmdline or lua scripting
  - What are currently "commands" should be aliases
    - e.g. Action = goto_next_buffer, Command/alias = :bnext or :bn, Keymap = gn
    - Actions should be callable directly from cmdline or lua (or in config.toml)
  - Picker for actions/commands/aliases
- [x] Git sign column to right of num col
- [x] Diagnostic signs and fold markers to left of num col
- [x] Default core only use ascii chars (no nerd font required)
  - autodetect?
- [ ] Winbar
  - Title for pickers (e.g. Explorer - h i r)
  - Breadcrumbs for file buffer
  - Current `filter` on right edge
- [x] Allow creating custom actions via lua api
- [x] Cycling through buffers (gn/gp) is always in same (custom) order as the bufferline tabs
- [x] Put statusline all the way at the bottom. Command line and messages should be right above it when there is something to display
- [x] Simplify bufferline (just file names: fish style relative path 1 char per dir. abs path if outside cwd)
  - No file icons
  - No diagnostics
  - Leave that to a bufferline plugin
- [ ] Benchmark speed vs helix and neovim
- [x] Syntax highlighting for .desktop files (treesitter?)

  ### Config

- [ ] Change config file to neo.toml instead of config.toml?
- [ ] Options changed through :set write to autoconfig.toml?

  ### Keymaps

- [ ] Redesign the way that keymaps work / are declared
  - Autocommands?
  - Buffer local keymaps?
  - Should be able to define keymap via cmdline, config.toml, or lua
- [x] Ability to add descriptions to keymaps and actions
- [ ] Config option for keymap preset (neovim/vim, helix, neo)

  ### Pickers

- [ ] Simplified pickers and explorer -- no preview, fancy border, or complex actions
  - Still have multi-select
  - More like helix pickers
- [x] Dim/Modal for floating pickers
- [x] explorer folders should fold just like any editor fold (zc, zo, za, zC, zO, zr, zm, zR, zM)

## Plugins

- [ ] Lua API
  - neo.pack.<plugin_name> = plugin_spec ?
- [ ] Markview.nvim port
- [ ] Snacks.picker port
  - Picker plugin and explorer plugin that can replace yazi, oil.nvim/mini.files

## LSP

- [x] Formatting
  - toml files not autoformatting
  - .taplo.toml not being respected (e.g. mise dir)

## Feature parity: neo vs Helix vs Neovim

Rough comparison as of neo v0.3.0, Helix 25.x and Neovim 0.11/0.12. "Plugin" means a third-party
plugin rather than core. Neo's Lua runtime (`runtime/`) ships with neo, so it counts as built in.

| Feature                     | neo                                                                                                                                                                                      | Helix                                                                        | Neovim                                                                                         |
| --------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ---------------------------------------------------------------------------- | ---------------------------------------------------------------------------------------------- |
| Editing model               | Selection-first (Helix keymap): Normal/Extend/Insert, `v` toggles extend                                                                                                                 | Selection-first: Normal/Select/Insert                                        | Verb-object: Normal/Visual/Insert/Operator-pending                                             |
| Architecture                | tmux-style: a background server holds every buffer, layout and undo tree; each `neo` is a thin client over a Unix socket (and SSH remotes)                                               | Single process                                                               | Single process; `--listen`/`--remote` and `--embed` UIs over msgpack-RPC                       |
| Registers                   | `"` `a`–`z` `0`–`9` `/` `@` `+` `*` `_` `=` (Lua expression), plus a read-only `%`; per session, so shared across clients; which-key shows their contents                                | `"` `a`–`z` `/` `:` `@` `+` `*` `_`, plus read-only `#` `.` `%`              | Full vim set: numbered `0`–`9`, `-`, `.` `:` `%` `#` `=` expression, append via `A`–`Z`        |
| Jumplist                    | Per pane (`ctrl-b`/`ctrl-f`, `g a` alternate file), with a picker; per-buffer changelist (`g;`/`g,`)                                                                                     | Per view (`ctrl-o`/`ctrl-i`/`ctrl-s`), with a picker                         | Per window (`ctrl-o`/`ctrl-i`), plus a changelist (`g;`/`g,`)                                  |
| Marks                       | `` ` `` sets and `'` jumps. Local `a`–`z` per file, everything else global; saved selections keyed by path, mapped through edits, shown as signs, persisted in the snapshot              | None                                                                         | `a`–`z` local, `A`–`Z` global, special marks (`` ` `` `.` `^` `[` `]` `<` `>`), saved in shada |
| Extmarks                    | `neo.buf.set_extmark`: hl_group, line_hl, sign, number_hl, virt_text eol/inline/overlay, virt_lines                                                                                      | None (internal decorations only)                                             | `nvim_buf_set_extmark` (neo models its API on this one)                                        |
| Motions                     | Helix set plus `g j`/`g k` display lines, fold-aware vertical moves, `alt-.` repeats the last motion, syntax-tree selection (`alt-o`/`alt-i`/`alt-n`/`alt-p`)                            | Built-in set, plus syntax-tree motions (`alt-o`/`alt-i`/`alt-n`/`alt-p`)     | Vim motions plus text objects; tree-sitter motions come from plugins                           |
| Text objects                | Lua port of mini.ai (`m a`/`m i`, `g [`/`g ]`), with tree-sitter `textobjects.scm`, pairs, patterns, plus terminal `p`/`o` and git-hunk `h`                                              | Built-in `mi`/`ma` with tree-sitter objects                                  | Built-in `iw`/`ip`/…; tree-sitter objects come from plugins                                    |
| Multiple cursors/selections | Built in: `s` `S` `K` `C` `&` `(` `)` `,` and friends; render paints secondary cursors, or uses Kitty's multiple-cursors protocol                                                        | Built in, the same core set                                                  | Not native; plugins (multicursor.nvim, vim-visual-multi)                                       |
| Search                      | Incremental `/` with hlsearch, `*`, `n`/`N`, prompt history and completion, flash labels in `/` (`alt-s`)                                                                                | `/` `?` `*` `n`/`N`, regex, global search picker                             | `/` `?` with incsearch/hlsearch, `:vimgrep`, quickfix                                          |
| Substitute                  | `:s` with a live preview (`core/substitute.rs`)                                                                                                                                          | None (multi-selection editing instead)                                       | `:s` with `inccommand` preview                                                                 |
| Pickers                     | Rust item buffers (nucleo fuzzy matching on worker threads, `ignore` walk, grep) under a Lua UI in snacks.picker style: layouts, previews (Kitty images too), resume, multibuffer action | Built-in file/buffer/symbol/diagnostic/global-search pickers, not extensible | `vim.ui.select` only; telescope/fzf-lua/snacks plugins                                         |
| File explorer               | Editable tree: mini.files-style text edits become filesystem ops, with snacks.explorer looks, git status, filter, previews, docked or per-window                                         | `space e` explorer picker (read-only)                                        | netrw; oil/neo-tree/mini.files plugins                                                         |
| Multi-file buffers          | Zed-style excerpts that write back to their sources                                                                                                                                      | None                                                                         | None (quickfix plus plugins)                                                                   |
| Undo                        | Undo tree, `u`/`U`, `alt-u`/`alt-U` earlier/later, undo picker, per-file undo files under the state dir                                                                                  | Undo tree, `u`/`U`, `alt-u`/`alt-U`                                          | Undo tree, `g-`/`g+`, `:earlier`/`:later`, persistent undofile                                 |
| Macros and `.`              | `Q` records, `q` replays, `.` repeats the last change                                                                                                                                    | `Q`/`q`, `.` repeats the last insert                                         | `q`/`@`, `.` repeats any change                                                                |
| Folding                     | Indent folds or tree-sitter `folds.scm`, `z` keys, sticky context                                                                                                                        | None                                                                         | Built-in fold methods; sticky context through a plugin                                         |
| Tree-sitter                 | Parsers loaded with `libloading`, nvim query conventions and predicates (vim regex translated), injections, auto-install, `:inspect`                                                     | Built-in, Helix query dialect, grammars fetched at build time                | Built-in parser runtime, nvim-treesitter for parsers and queries                               |
| LSP                         | Built-in client: completion, signature help, rename preview, code-action diffs, semantic tokens, inlay hints, call hierarchy, snippets                                                   | Built-in client (similar scope, no plugins)                                  | Built-in `vim.lsp`, plus nvim-cmp/blink and other plugins                                      |
| Terminal                    | PTY buffers with VT emulation, OSC 133 prompt zones, docked toggle                                                                                                                       | None                                                                         | `:terminal` (libvterm)                                                                         |
| Git                         | gitsigns (signs, blame, staging, hunk objects), diff viewer, lazygit float, all built-in Lua                                                                                             | Diff gutter only                                                             | Plugins (gitsigns, fugitive, diffview)                                                         |
| Splits, tabs, sessions      | Splits, zoom, bufferline, spaces (workspaces), state persisted by the server and restored on restart                                                                                     | Splits, buffer tabs; no sessions                                             | Windows, tabpages, `:mksession`, shada                                                         |
| Plugins / package manager   | lazy.nvim-style `neo.plugins` (git or local, lockfile, lazy triggers, `:Pack*`)                                                                                                          | None in mainline (Steel/Scheme plugin system in progress)                    | `vim.pack` (0.12+); lazy.nvim/packer plugins                                                   |
| Lua API                     | LuaJIT via mlua on the server thread: `neo.buf`/`neo.win`/`neo.items`/`neo.keys`/`neo.api`/`neo.on`, async jobs and coroutines, timers                                                   | None                                                                         | `vim.api` (C API), `vim.*` modules, Vimscript                                                  |
| Config                      | `config.toml` (options, zed-style keys, highlights, LSP) plus `init.lua`                                                                                                                 | `config.toml` and `languages.toml`                                           | `init.lua`/`init.vim`                                                                          |
| Graphics                    | Kitty graphics image previews, smooth scrolling                                                                                                                                          | None                                                                         | Plugins (image.nvim, snacks.image)                                                             |

### Missing in neo (vs Helix/Neovim)

- [x] Syntax-tree selection motions (Helix `alt-o`/`alt-i`/`alt-n`/`alt-p`); only flash node labels (`m n`) exist.
- [x] Shell pipe/insert/append (`|`, `!`, `alt-!`, `alt-|`).
- [x] Changelist (`g;`/`g,`), numbered/yank-history registers, expression register.
- [x] `.` repeating non-insert changes (Neovim).
