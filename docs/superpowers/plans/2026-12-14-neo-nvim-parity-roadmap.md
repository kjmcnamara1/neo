# neo Neovim Parity Roadmap (Phase 0 + Plans 8–14)

> Master roadmap for porting the selected features from `~/.config/nvim` into `neo` (extending Plans 1–7c). Each phase aims for the smallest orthogonal Rust core primitives paired with composable Lua plugins under `runtime/`.

## Guiding Architecture

- **Rust owns invariants, rendering, I/O threads, and pure editing state**: clipboard transport, buffer-local options, autocmd event dispatch, async jobs, extmarks/signs/virtual text, split weights, LSP protocol extensions, and persistence.
- **Lua owns workflows and personal integrations**: `mini.surround`, `dial.nvim`-style incrementers, flash extensions, `dropbar` pickers, toast formatting, external formatters, `gitsigns` hunks/actions, `suda`, and personal `~/.config/neo/` config.
- **Zero unrequested protocol churn**: `PROTOCOL_VERSION` (currently `8`) is bumped at most **three** times across Plans 8–14, batching wire changes per milestone.

---

## Protocol Version Bump Schedule

| Version | Plan | Wire Changes |
|---|---|---|
| `8 → 9` | **Plan 8** | `ServerMsg::ClipboardSet { primary, text }` for OSC 52 (`1.1`) |
| `9 → 10` | **Plan 10** | `Style` undercurl flag + underline color `sp` (`3.2`) |
| `10 → 11` | **Plan 14** | Kitty graphics APC placements + client `tuios` capability flag (`7.5`) |

---

## Selected Checklist Scope (67 items)

### Phase 0 — Config-Only (`~/.config/neo/`, works in `neo` today)

Executed as Task 0 of Plan 8. No engine changes required:

- **0.1** `mini.ai` custom textobjects (`o`, `A`, `m`, `c`, `C`, `Q`, `t`, `e`, `i`, `d`, `l`, `N`, `B`, `f`, `F`) in `~/.config/neo/init.lua` via `require("neo.textobjects").add`.
- **0.2** Custom queries (`python/highlights.scm`, `python/injections.scm`, `toml/injections.scm`, `xonsh/highlights.scm`) copied to `~/.config/neo/queries/` + `is-mise?` predicate in `~/.config/neo/init.lua`.
- **0.3** `[grammar.mojo]` and `[grammar.xonsh]` + `[filetype.extension]` / `[filetype.filename]` (`xsh`, `gabc`, `.xonshrc`, `mimeapps.list`) in `~/.config/neo/config.toml`.
- **0.4** Extra LSP servers from `mise.neovim.toml` and `~/.config/nvim/after/lsp/*` (`basedpyright`, `ruff`, `ty`, `taplo`, `marksman`, `jsonls`, `cssls`, `yamlls`, `gh_actions_ls`, `fish_lsp`, `ts_query_ls`, `jinja_lsp`, `hyprls`, `nil_ls`, `nixd`, `qmlls`, `ruby_lsp`, `mojo`, plus `rust-analyzer` clippy and `lua-language-server` format settings).
- **0.5** Personal options (`scrolloff = 10`, `cursorline = true`) and keymap overrides (`<a-bs>`, `<leader>'`, etc.) in `~/.config/neo/`.

### Plan 8 — Core Platform & Session (`2026-12-14-neo-plan-8-core-platform.md`)

12 items (`1.1`–`1.12`):

- **1.1** System clipboard (`+` / `*`, OSC 52 via `ServerMsg::ClipboardSet` + native `wl-copy`/`xclip`/`xsel`/`pbcopy`, `clipboard = "none" | "unnamedplus" | "yank_only"`, Insert `<c-v>` paste). *(Bumps `PROTOCOL_VERSION` 8 → 9)*
- **1.2** `expandtab` (`Tab` inserts spaces to tab stop, soft-tab `Backspace` via `delete_indent_backward`, `shiftround`) + `sidescrolloff`.
- **1.3** Buffer-local options (`Buffer.options`, `neo.bo`, `[filetype.options.<lang>]`, `commentstring`, `indent_guides`, `Buffer.filetype_override`).
- **1.4** Lua autocmds (`neo.on`: `BufOpen`, `BufWritePre`, `BufWritePost`, `FileType`, `ModeChanged`, `PaneEnter`, `LspAttach`, `TermExit`) + undoable Lua buffer edit API (`neo.replace_selections`, `neo.buf.edit`).
- **1.5** Lua async job runner (`neo.job` with stdin/stdout/stderr + `on_exit` via `Event::Job`) + `neo.icons.get` / `neo.icons.add` exposing `devicons.rs`.
- **1.6** LuaLS type stubs (`runtime/lua/meta/neo.lua`).
- **1.7** Live auto-reload when clean files change externally on disk (`disk_meta` mtime/size check on `Session::next_wake` timer; notifies on dirty conflict).
- **1.8** Save QoL: auto-mkdir parent dirs (`++p`), unnamed save prompt (`<c-s>`), `:w --no-format` / `<c-s-s>`, `:enew` (`<c-n>`).
- **1.9** `autowrite` on buffer leave + `confirm` interactive `[y]es/[n]o/[c]ancel` prompt on close/quit.
- **1.10** `vim-suda` (`:suda-write` / `:suda-read` using masked `neo.prompt` + `neo.job` `sudo -S -p ''`).
- **1.11** Persistent per-file last cursor position across reopen/restart (skipping `gitcommit` / `COMMIT_EDITMSG`).
- **1.12** Persistent per-file undo history across `--kill-server` / reboot (`undofile` option, content-hash gated files under `<state_dir>/undo/`).

### Plan 9 — Editing, Surround, Autopairs, Dial, Flash & Substitution

6 items (`2.1`, `2.2`, `2.3`, `2.5`, `2.9`, `2.11`):

- **2.1** Comment toggling (Rust/Lua hybrid using `commentstring` & tree-sitter layer awareness): `gc` line comment, `gb` block comment, blank-line ignore, `##` double-comment (`@comment.deprecated`) helper.
- **2.2** Surround (Lua runtime plugin `runtime/lua/neo/surround.lua` reusing `neo.textobjects` + `neo.replace_selections`): `ms` add, `md` delete, `mr` replace, `mf`/`mF` find, `mh` highlight.
- **2.3** Autopairs (Rust core + TS query check on Insert chars/Enter/Backspace): auto-close `()[]{}"'\``, skip-over closing delimiter, pair backspace, Enter brace expansion.
- **2.5** `neo.dial` Lua plugin (`runtime/lua/neo/dial.lua` over `neo.replace_selections`): hex, dates (`%Y/%m/%d`, `%m/%d`), times (`%H:%M`), weekdays, months, bools (`true`/`false`, `True`/`False`), semver, `and`/`or`, `&&`/`||`, `let`/`const`, hex colors, markdown headers, case cycling (`snake_case`/`camelCase`/`PascalCase`/`kebab-case`/`SCREAMING_SNAKE_CASE`).
- **2.9** Flash extensions (`runtime/lua/neo/flash.lua` + `Session` flash multi-pane support + `neo.treesitter` visible/ancestor node query): multi-pane jumping, TS node selection (`S`) & TS search (`R`) with rainbow labels, `<a-s>` toggle in `/` search prompt, picker-list flash (`s`).
- **2.11** `:s/pat/repl/[g]` substitution command with live `inccommand` split/highlight preview (`PromptKind` + `Action`).

### Plan 10 — Extmarks, Rendering, Folding & Syntax Visuals

*(Plan 10a — `2026-12-14-neo-plan-10a-extmarks.md` — is done: `3.1` core extmarks/signs/number & line highlights/eol virtual text, `3.2`, `3.3`, `3.5` sign column, `3.11`. Plan 10b — `2026-12-14-neo-plan-10b-wrap-fold-sticky.md` — is done: `3.4` soft wrap + `gj`/`gk`, `3.6` folding (indent + `folds.scm`, no LSP `foldingRange`), `3.9` sticky context from fold ancestors, `3.1` inline/overlay virtual text and virtual lines. Plan 10c — `2026-12-14-neo-plan-10c-tree-sitter-visuals.md` — is done: `3.7` indent guides + scope, `3.8` rainbow delimiters, `3.10` colour swatches, `3.12` scrollbar, `3.13` dim + bigfile, `3.14` custom directives + template filetypes, `3.15` inspection + `indents.scm`. Plan 10 is complete.)*

15 items (`3.1`–`3.15`):

- **3.1** Unified **Extmark / Sign / Virtual Text / Virtual Line** engine on `Buffer` (namespaced, mapped through `ChangeSet` edits, Lua `neo.buf.extmark` API). Foundation for signs, inlay hints, inline diagnostics, gitsigns, todo-comments, scrollview, and color swatches.
- **3.2** Theme & style polish: undercurl attribute + `sp` underline color in `Style` *(bumps `PROTOCOL_VERSION` 9 → 10)*, `NormalNC` (`fade_nc`) for unfocused panes, auto-hide `CursorLine` in Insert mode and unfocused panes, live `MatchParen` highlight on bracket under cursor.
- **3.3** `list` / `listchars` (`tab`, `trail`, `extends`, `precedes`, `nbsp`) in `render`.
- **3.4** Soft line wrap (`wrap`, `linebreak`, `breakindent`) + `gj` / `gk` display-line motions in `motion.rs` and `visual.rs`.
- **3.5** Statuscolumn (`render`): extensible gutter columns for diagnostic signs + `numhl`, git hunks, todo signs, fold indicators.
- **3.6** Code folding (`indent`, `folds.scm`, LSP `textDocument/foldingRange`): per-pane folded ranges, `za`/`zc`/`zC`/`zo`/`zO`/`zM`/`zR`, plus `nvim-origami`-style `h`/`l` fold navigation & `scrollLeftOnCaret`.
- **3.7** Rainbow indent guides + active scope line (`SnacksIndent1..8` / `SnacksIndentScope1..8`, toggleable `<localleader>I`, respects buffer-local `indent_guides`).
- **3.8** Rainbow delimiters (`rainbow-delimiters.nvim` capture/nesting coloring via `SnacksIndentScope1..8`).
- **3.9** Sticky context header (`nvim-treesitter-context` top rows pinned per pane).
- **3.10** Inline color swatches (`nvim-highlight-colors` virtual swatch via extmarks, toggle `<localleader>H`).
- **3.11** Todo comments (`TODO`/`DONE`/`BUG`/`HACK`/`WARN`/`PERF`/`NOTE`/`TEST` highlight, gutter signs via extmarks, `]t`/`[t` jumps).
- **3.12** Scrollbar with signs (`nvim-scrollview`: diagnostics, search matches, todos, git changes, latest edit, trailing whitespace on right edge of pane).
- **3.13** Scope dimming (`Snacks.dim`, `<localleader>D`) + `Snacks.bigfile` threshold auto-disable for heavy syntax/render features.
- **3.14** Custom Tree-sitter directives (`neo.api.add_directive`, supporting `set-tera-host-lang!`) + compound-extension/shebang filetype detection for `.tera` & chezmoi `.tmpl` templates.
- **3.15** Tree-sitter inspection (`:inspect` `<leader>ui`, `:inspect-tree` `<leader>ut`, `:edit-query` `<leader>uT`) + `indents.scm` smart auto-indent.

### Plan 11 — Splits, Zoom/Zen, Bufferline, Breadcrumbs, Toasts & Which-Key

*Done: `2026-12-15-neo-plan-11-ui.md`. The middle/right-click close bumped `PROTOCOL_VERSION` 10 → 11 (so 7.5 would take 11 → 12).*

6 items (`4.1`, `4.2`, `4.4`, `4.6`, `4.7`, `4.8`):

- **4.1** Weighted splits (`Layout` split ratios/weights replacing equal-only splits): pane resize actions, `<c-w>=` equalize, per-pane picker layout sizes, swap panes (`<a-s-h/j/k/l>`), and `neo.submode` (`<c-w>r` resize submode).
- **4.2** Zoom current pane (`<a-m>`) & Zen mode (`<a-z>` centered backdrop panel with toggled chrome).
- **4.4** Bufferline upgrades (`core/bufferline.rs`): pin buffers (`<a-p>`), reorder tabs (`<c-s-h/l>`), devicons + per-buffer LSP diagnostic counts, right/middle-click close, optional Docs/Tests collapsible tab groups.
- **4.6** Breadcrumbs winbar (`dropbar.nvim` equivalent): 1-row per-pane header showing `path ❯ symbol` from LSP/TS + `<leader>;` interactive picker.
- **4.7** Floating toast notifications (`Snacks.notifier`: `<leader>n` dismiss, `<leader>N` history, `dd`/`bt`/`dc`/`ds` Lua debug helpers) + LSP `$/progress` widget (`fidget.nvim` style).
- **4.8** Which-key upgrades: scrollable popup above window height, custom `desc` & group labels for Lua bindings, `<f1>`/`<s-f1>` local/global keymap help.

### Plan 12 — LSP Extensions, External Formatters, Completion & Snippets

*Done except 5.9: `2026-12-15-neo-plan-12-lsp-extensions.md` (see its Known Omissions).*

13 items (`5.1`–`5.12`, `5.14`):

- **5.1** LSP semantic tokens (`textDocument/semanticTokens/full` + delta -> `@lsp.type.*` / `@lsp.mod.*` / `@lsp.typemod.*`).
- **5.2** LSP inlay hints (`textDocument/inlayHint` -> inline virtual text via `3.1`, auto-hide in Insert mode, `<localleader>h` toggle).
- **5.3** LSP document highlights (`textDocument/documentHighlight` -> `LspReferenceText`/`Read`/`Write`, `]]`/`[[` jump next/prev reference).
- **5.4** LSP call hierarchy (`textDocument/prepareCallHierarchy`, incoming `gai` / outgoing `gao` -> picker).
- **5.5** LSP file rename (`workspace/willRenameFiles` + `workspace/didRenameFiles`, `grf` command + automatic hook on explorer rename/move).
- **5.6** LSP server capability allow/deny filter (`capabilities` in `[lsp.*]`/`lsp_config`, e.g. `ty` `foldingRangeProvider`-only), multiline inline cursor-line diagnostics (`tiny-inline-diagnostic` via `3.1`), markdown-styled rounded hover/diagnostic popup.
- **5.7** Live inline rename (`live-rename.nvim`, `grn` with `IncSearch` live preview across references) & code action diff preview (`tiny-code-action.nvim`, `g.` with `delta`/`difftastic` preview).
- **5.8** External formatters (`conform.nvim` equivalent in `runtime/lua/neo/format.lua` + `[format.<lang>]` / `neo.job`): `shfmt`, `prettierd`, `nixfmt`, `ruff`, `fish_indent`, `rustfmt`, `mojo`, `taplo`, injected-block formatting, LSP fallback, format-on-save timeout, `<leader>cf` & `:format-info`.
- **5.9** Injected-language LSP (`otter.nvim` equivalent): virtual sub-documents synced per tree-sitter injection (e.g. bash/python inside `mise.toml`) to matching LSP clients.
- **5.10** Interactive snippet tab-stops (`$1`, `${2:default}`, mirrored stops, `Tab`/`S-Tab` jump in Insert mode) + `friendly-snippets` VSCode JSON loader (`src/core/snippet.rs`).
- **5.11** Extra completion sources (`path`, open `buffer` words, `snippets` alongside LSP) + item kind icons/TS highlights + `<a-k>` signature toggle.
- **5.12** Cmdline & search completion upgrades: auto-show menu, `:set` option/value completion, `:bd` buffer completion, `/` & `?` buffer-word completion, `Up`/`Down` command history navigation.
- **5.14** Python `venv-selector` (`<leader>cv` Lua plugin + LSP workspace restart/settings update) + Lua `none-ls`-style diagnostic/hover hooks (`printenv` hover, `fish -n` diagnostics via `neo.job`).

### Plan 13 — Pickers, Git Hunks/Diffs & Terminal QoL

*Done: `2026-12-15-neo-plan-13-pickers-git-terminal.md`.*

8 items (`6.1`–`6.7`, `6.10`):

- **6.1** Picker engine upgrades (`runtime/lua/neo/picker/`): `left`/`right`/`bottom`/`vscode`/`code_action` layouts (using `4.1` weighted sizes), `preview = "main"`, `auto_close = false`, `focus = "list"`, `filename_first` + devicons, **resume** (`<leader><space>`), **recent files** (`<leader>r`, persisted MRU).
- **6.2** Picker sources (core): `projects`/spaces (`<leader>p` / `<leader>ss`), `command_history` (`<leader>:`), `jumps` (`<leader>sj`), `undo` with diff preview (`<leader>su`), `todo_comments` (`<leader>st`/`<leader>sT`), `filetypes` (`<leader>T`). *(Note: `marks` picker `<leader>sm` is omitted because `2.7` Marks is deferred.)*
- **6.3** Picker sources (meta/external): `keymaps` (`<leader>sk`), `options` (`<leader>so`), `highlights` (`<leader>sH`), `themes` live preview (`<leader>uC`), `notifications` (`<leader>sn`), `icons` (`<leader>si`), `man` (`<leader>sM`), `gh_issue`/`gh_pr` (`<leader>ghi`/`<leader>ghp`), `chezmoi_files` (`<leader>z`).
- **6.4** Explorer `exclude` globs (`.jj`, `.pytest_cache`, `.ruff_cache`) in `ExplorerOpts` & `finder`.
- **6.5** Scratch buffers (`<leader>.` / `<leader>S`), `<localleader>` toggle helpers (`wrap`, `number`, `relativenumber`, `bufferline`, `diagnostics`, `inlay_hints`, `indent`, `treesitter`, `dim`), optional Dashboard view.
- **6.6** `gitsigns` (`src/git.rs` + `runtime/lua/neo/gitsigns.lua` over `3.1` & `3.5`): buffer-vs-index diff, gutter signs, `]h`/`[h` hunk jumps, `h` hunk textobject (`m i h`), stage/unstage/reset hunk (`<leader>hs/hu/hr`), inline deleted-lines virtual preview (`<leader>hi`), current-line git blame virtual text.
- **6.7** Diff viewer (`diffview`-style side-by-side / unified diff buffers + `difftastic`/`delta` terminal preview) & `lazygit` (`<leader>gg`, `<leader>gf`) floating terminal wrapper.
- **6.10** Terminal QoL: preserve viewport scroll on toggle (`<c-'>`), new terminal (`<c-s-'>`), `uv run` current Python file (`<c-F5>`), mouse event forwarding to TUI apps with mouse reporting enabled (from `TODO.md`).

### Plan 14 — Kitty Graphics & Smooth Scrolling

*Done: `2026-12-15-neo-plan-14-kitty-smooth-scroll.md`. Kitty graphics is in the Rust core (`src/graphics.rs`); smooth scrolling is a Lua plugin over `neo.defer_fn`. The bump took 11 → 12 (Plan 11 had taken 10 → 11).*

2 items (`7.5`, `7.7`):

- **7.5** Kitty graphics image preview (`Snacks.image` float/picker preview via `ServerMsg` APC image placement + client `tuios` passthrough without unicode placeholders). *(Bumps `PROTOCOL_VERSION` 11 → 12)*
- **7.7** Smooth animated scrolling (`Snacks.scroll` ease-in-out scroll stepping via `Session::next_wake`).

---

### Plan 15 — Async Lua & a Responsive Server Thread

*Planned: `2026-12-15-neo-plan-15-async-lua.md`.* Streaming `neo.job`
output and stdin, a coroutine `neo.async` helper, format-on-save and the
other `neo.system` callers off the server thread (parked writes), and
LSP reply decoding / first parses moved to worker threads.

---

### Plan 16 — Cheap Scrolling

*Planned: `2026-12-15-neo-plan-16-scroll-redraw.md`.* A `ScrollOp` in
`ServerMsg::Draw` the client turns into a terminal scroll region (with
DECSLRM margins for vertical splits), so a one-line scroll sends only the
exposed rows; then a per-pane row cache so `render_pane` renders only them.

---

## Deferred Items (18 unchecked — Known Omissions)

Explicitly excluded from the current roadmap; do not implement unless requested later:

- **2.4** Multi-selection extras (`copy_selection_above`, `&` align, `g<c-a>`/`g<c-x>`, `gV`, `Ctrl+click`, etc.)
- **2.6** Evaluate selection(s) as Lua (`<a-=>`)
- **2.7** Marks (`M`, `'`, `` ` ``, `<a-s-m>`) — **also omits `marks` source from `6.2`**
- **2.8** Line & cursor QoL (`<a-o>`/`<a-O>`, `<c-j>`/`<c-k>` move lines, `<a-:>`, Insert `<c-h/j/k/l>`, `gx`, matchit, Super Escape)
- **2.10** Markdown checkboxes (`<c-t>`, `<leader>cb`)
- **4.3** Multiplexer edge navigation (`smart-splits` / `tuios-nvim-navigator` / `herdr`)
- **4.5** Statusline additions (diagnostic counts, wordcount, relative path, modified diff count, venv/LSP-progress slots)
- **5.13** Docstring generator (`neogen`, `<leader>cn`)
- **6.8** `sidekick.cli` wrapper (`<c-.>`, `<leader>aa/as/ad/at/af/av/ap`)
- **6.9** `yazi` floating chooser (`<leader>y`) & `chezmoi` auto-apply on save
- **7.1** Markdown rich rendering (`markview.nvim`)
- **7.2** Test runner (`neotest`)
- **7.3** Debugger (`nvim-dap` / `dap-ui` / `persistent-breakpoints`)
- **7.4** Ghost-text inline AI (`supermaven-nvim`)
- **7.6** Browser markdown preview (`markdown-preview.nvim`)
- **7.8** `neorg` (`~/notes` `.norg` workspace)
- **7.9** `gabc` syntax highlighting (`syntax/gabc.vim`)
- **7.10** `minimal` pager profile (`neo -` stdin + `--minimal`)
