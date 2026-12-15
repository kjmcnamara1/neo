# neo Plan 13: Pickers, Git Hunks/Diffs & Terminal QoL

> **For agentic workers:** Steps use checkbox (`- [x]`) syntax for tracking. Implement task by task, committing each.

**Goal:** roadmap items 6.1–6.7 and 6.10 (`2026-12-14-neo-nvim-parity-roadmap.md`).

## Context & Decisions

- **Picker engine is Lua.** New layouts (`left`/`right`/`bottom`/`vscode`/`code_action`) are entries in `picker/layouts.lua`. `preview = "main"` strips the preview placeholder and points the existing `neo.items.preview` machinery at the origin pane; `Picker:close` restores that pane's buffer, selections and scroll (captured at open) because preview swaps them in place. `auto_close = false` is honoured by the default confirm (opens in the origin pane, refocuses the list); custom confirms own it. `focus = "list"` skips the initial filter prompt. Resume stores a deep copy of the last pick's source+options (`M.last`, minus its list buffer) and re-picks it.
- **Keys follow existing neo binds where they collide** (the Plan 12 precedent): `space s` becomes the meta prefix (symbols move to `space s s`, workspace symbols to `space s S`, the pickers list to `space s p`), `space p` becomes projects (`space w` stays workspaces), recent files are `space s r` because `space r` is rename, gitsigns keys sit under `space g` because `space h` is select-references, and `<localleader>` helpers live under `space u` (neo has no localleader token). Scratch (`space .`/`space S`) displaces workspace symbols from `S`.
- **Recent files are Rust state**: `Session.recent_files` (MRU in `show_buffer`, deduped, capped 500) persisted in the snapshot like `last_positions`, exposed as `neo.recent_files()`. The other new sources read small accessors added in `lua/ui.rs` (`neo.prompt_history`, `neo.jumps`, `neo.marks`, `neo.undo_history`, `neo.filetypes`, `neo.highlights`, `neo.themes`, `neo.icons.list`, `neo.win.set_scroll`); the pure diff (`git::diff_hunks`/`format_patch`, LCS over the trimmed middle) is exposed as `neo.diff_hunks`/`neo.git_patch`.
- **Gitsigns is Lua over `neo.system`**: index text is fetched once per buffer (`git show :<path>`) and cached; hunks recompute locally on change. Signs/deleted-preview/blame are extmarks (`GitSigns*`, `DiffDelete`); stage/unstage apply zero-context patches with `git apply --cached`; reset edits the buffer to the index lines. Blame parses `git blame --line-porcelain` for the cursor line as committed on disk.
- **Explorer exclude** is a `finder::excluded` glob matcher (`*` in a component, `**` across, no-slash patterns match any component) applied in `WalkOpts` walks and in `list_dir`, seeded from `ExplorerOpts.exclude` (default `.jj`, `.pytest_cache`, `.ruff_cache`) and settable from Lua (`neo.explorer.options{ exclude = ... }`). `ExplorerOpts` is now `Clone`, not `Copy`.
- **Diff viewer is Lua** (`neo/diffview.lua`): unified from the same hunks with 3 context lines, or difftastic/delta text when installed (temp files / stdin, ANSI stripped, no extmarks then); side-by-side is two read-only scratch buffers in a float. lazygit opens in the floating terminal panel.
- **Terminal QoL**: `ctrl-'` toggles (a Normal-mode close scrolled away from the prompt reopens in Normal at the saved scroll/selections; at the prompt it reopens in Insert as before), `ctrl-"` (ctrl-shift-') starts a new terminal, `ctrl-F5` runs `uv run <file>`. Mouse forwarding: the screen tracks DECSET 1000/1002/1003 (+1006 SGR); in Insert mode those events go to the PTY at pane coordinates instead of placing the cursor.
- **New options** `diagnostics` and `treesitter` (both default on) gate render through `PaneCtx`: diagnostics hides underlines/signs/scrollbar markers, treesitter draws plain text (parsing still runs, so toggling back is instant).

## Tasks

- [x] Picker layouts left/right/bottom/vscode/code_action; `preview = "main"`, `auto_close = false`, `focus = "list"`, `filename_first` + devicons in the files finder.
- [x] Resume (`space space`) and recent files (`space s r`, persisted MRU).
- [x] Core sources: `projects`, `command_history`, `jumps`, `marks`, `undo` (diff-stat rows, confirm steps `earlier`/`later`), `filetypes`.
- [x] Meta/external sources: `keymaps`, `options`, `highlights`, `themes` (live-apply, stays open), `notifications`, `icons`, `man`.
- [x] Explorer `exclude` globs in `ExplorerOpts` and the finder; picker files/grep honour `exclude`.
- [x] Scratch buffers (`space .`/`space S`), `space u` toggles (wrap, number, relativenumber, bufferline, diagnostics, inlay hints, indent, treesitter, dim), opt-in dashboard.
- [x] Gitsigns (`src/git.rs` diff/patch/index/blame + `neo/gitsigns.lua`): signs (staged dimmed), `]h`/`[h`, `m i h` textobject, stage/unstage/reset, inline deleted preview, cursor-following blame.
- [x] Diff viewer (unified/side-by-side scroll-synced via `neo.win.sync_scroll`, difftastic/delta) and toggling lazygit (`space g g/f`).
- [x] Terminal QoL: scroll-preserving toggle (`ctrl-'`, any mode, Lua-only), mouse forwarding to reporting apps, no terminal tabs in the bufferline/buffers picker, `TRM` mode label.
- [x] README, AGENTS.md, CHANGELOG, roadmap note.

## Known Omissions (Plan 13)

- Themes preview on confirm (the picker stays open on the new colours), not on cursor hover: pickers have no hover hook.
- `preview = "main"` restores buffer/selections/scroll but not the origin pane's fold/previous state that preview swaps touched.
- Undo picker rows carry a one-line diff stat and the first added line; there is no full textual diff pane (neo previews point at buffers, and revisions are not buffers).
- Gitsigns: the index cache goes stale on `git add` done outside neo until `refresh()`/reopen; blame names the committed line, so unsaved edits shift it; unstage finds its hunk by cursor row in index coordinates.
- Diff viewer: pretty (difftastic/delta) output is unpainted text; side-by-side panes don't scroll-lock.
- Mouse forwarding: no button-up reaches the client, so clicks synthesize their release and drags never release in the app; middle/right buttons aren't forwarded (they close tabs); legacy encoding clamps coordinates past 223.
- The `man` source parses plain CLI text output and caches pages for the session. (The `gh_issue`/`gh_pr`, `chezmoi_files` and todo picker sources were removed in review: leave those to user plugins.)
- `diagnostics = false` doesn't hide the statusline's counts or cursor-line diagnostic text (`diagnostic_lines`); `treesitter = false` still parses in the background.
- `filename_first` devicons use the `DevIcon` group (one colour), not per-file devicon colours like the explorer's decor.
- Removed in review (not neo features): `ctrl-"` new-terminal and `ctrl-F5` `uv run` bindings, the `gh_*`/`chezmoi_files`/todo picker sources. The terminal toggle (`space t`/`ctrl-'`) is purely the Lua plugin.
- Blame follows the cursor through the `CursorMoved` autocmd and a 1s `neo.job` sleep; it names the committed line (`-w`), and `You` when the author matches `git config user.name`.
