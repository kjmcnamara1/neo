# neo Plan 12: LSP Extensions, External Formatters, Completion & Snippets

> **For agentic workers:** Steps use checkbox (`- [x]`) syntax for tracking. Implement task by task, committing each.

**Goal:** roadmap items 5.1–5.12 and 5.14 (`2026-12-14-neo-nvim-parity-roadmap.md`).

## Context & Decisions

- **Server decorations are extmarks** in session-owned namespaces (`lsp.semantic`, `lsp.inlay`, `lsp.references`, `diagnostic.lines`, `lsp.rename`), so edits map them and render needs nothing new. `lsp/decorate.rs` requests semantic tokens and inlay hints per shown buffer when its `version` moves (one in flight each, `Lsp.deco`), and references per window when the cursor leaves the highlighted set. Replies are dropped if the buffer moved on. Semantic tokens use only `full` (relative encoding), and resolve to `@lsp.typemod.<type>.<mod>`, `@lsp.mod.<mod>`, `@lsp.type.<type>` (each `.lang` first); a token nothing styles makes no mark.
- **Capability filter** (`capabilities = { allow, deny }` in `[lsp.*]`/`lsp_config`) edits the server's capabilities at `initialize`, so every `supports()` check honours it; `positionEncoding`/`textDocumentSync` always stay.
- **File moves** (`:move`, explorer applies) send `willRenameFiles` (request; its edit is applied after the move with old URIs followed to new paths) and `didRenameFiles` to servers advertising them; open documents re-open under the new URI through the normal sync.
- **Previews:** rename shows the new name inline (`LspRenameNew`) before each struck-through reference (`LspRenameOld`): the reference highlights when the cursor is on one, else whole-word matches. The code action menu's side popup is the selected action's edit as a `- / +` line diff.
- **Snippets** parse into text plus stop groups (`snippet::parse`; mirrors copy their placeholder's text). `Buffer.snippet` (`Active`) maps through every change; Insert-mode `tab`/`shift-tab` jump; the first key on a placeholder deletes it first. Leaving Insert ends the snippet. LSP completion now advertises `snippetSupport`.
- **Local completion** (`core/snippet_session.rs`): snippets from `snippets/<lang>.json` or friendly-snippets `package.json`s under the runtime path, words of open buffers, and directory entries after `/` are offered as completion items owned by `lsp::LOCAL` (ClientId 0, which no server gets) and ranked after server items (`neoLocal`).
- **Formatters are Lua** (`neo/format.lua`) over a new blocking `neo.system` (bounded, default 5 s) so format-on-save can finish before `BufWritePre` returns. Only changed lines are replaced. `space c` is the comment toggle, so the keys are `space F` / `space u F`.
- **Lua sources** (`neo/lint.lua`): linters via `neo.job` + `neo.set_diagnostics` (per source, `LOCAL` owner), hover providers before LSP hover (`neo.show_popup`). The venv selector (`neo/venv.lua`) writes `python.pythonPath` into every Python server's settings (`neo.lsp_servers()`) and restarts them.

## Tasks

- [x] Capability allow/deny filter.
- [x] Semantic tokens, inlay hints (`inlay_hints`, `space u h`), document highlights (`references_highlight`, `] ]`/`[ [`).
- [x] Call hierarchy pickers (`g I`/`g O`).
- [x] `:move`, `willRenameFiles`/`didRenameFiles`, explorer hook (`space R`).
- [x] Cursor-line diagnostics (`diagnostic_lines`).
- [x] Prompt history, `:bd` completion, `/` word completion.
- [x] Snippet tab stops + loader, local completion sources, kind icons, `alt-k`.
- [x] External formatters, `neo.system`.
- [x] Live rename preview, code action diff preview.
- [x] Lua linters/hovers, `neo.set_diagnostics`, `neo.lsp_servers`, venv selector (`space v`).
- [x] README, AGENTS.md, roadmap note.

## Known Omissions (Plan 12)

- **5.9 injected-language LSP (otter.nvim) is not done**: virtual per-injection documents, their sync and position mapping are a plan of their own.
- Semantic tokens: no `delta` or `range` requests; every change re-requests the full set. Overlapping/multiline tokens are not requested.
- Inlay hints: whole-buffer requests; label parts' tooltips/commands ignored.
- Hover popup: still the plain box (no markdown styling); the roadmap's "rounded markdown hover" is not done.
- Snippets: tab stops follow the primary cursor's copy only; variables (`$TM_FILENAME`) expand to their default; no choice menu; no `grf`-style key (`space R` instead).
- Formatters: no injected-block formatting; formatters run one after another on the server thread (blocking up to their timeout).
- Completion: no auto-shown `:` menu (Tab still opens it); item kinds get icons but no per-kind highlight.
- Linters: `pattern` parsing marks whole lines only; no columns or severities from output unless `parse` is a function.
