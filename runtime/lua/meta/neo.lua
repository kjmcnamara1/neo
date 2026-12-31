---@meta
-- LuaLS type definitions for neo's embedded Lua API.
--
-- Point LuaLS at `$NEO_RUNTIME/lua` (or the repository's `runtime/lua` directory)
-- via `.luarc.json`:
--   {
--     "workspace.library": ["/path/to/neo/runtime/lua"]
--   }

---@class NeoOptions
---@field tab_width integer 1..16 (default 4)
---@field indent_width integer 1..16 (default 4)
---@field scrolloff integer 0..50 (default 5)
---@field sidescrolloff integer 0..50 (default 0)
---@field cursorline boolean
---@field ignorecase boolean
---@field smartcase boolean
---@field number boolean
---@field relativenumber boolean
---@field auto_close_terminal boolean
---@field bufferline boolean
---@field bufferline_auto_hide boolean
---@field statusline boolean
---@field pane_statusline boolean
---@field cursorblink boolean
---@field expandtab boolean
---@field shiftround boolean
---@field list boolean
---@field listchars string
---@field signcolumn "auto" | "yes" | "no"
---@field fold_icons_cursorline boolean
---@field clipboard "none" | "unnamedplus" | "yank_only"
---@field commentstring string
---@field indent_guides boolean
---@field autopairs boolean
---@field autoreload boolean
---@field autowrite boolean
---@field confirm boolean
---@field undofile boolean
---@field undolevels integer 0..100000 (default 10000)
---@field bigfile_threshold integer 0..100000000 (default 1500000)
---@field dim_scope boolean
---@field rainbow_delimiters boolean
---@field scrollbar boolean
---@field mouse boolean
---@field nerd_font boolean draw Nerd Font icons (default false: plain-text fallbacks)
---@field winbar boolean
---@field diagnostic_lines boolean
---@field inlay_hints boolean
---@field references_highlight boolean

---@class NeoBufOptions : NeoOptions
---@field filetype string
---@field ephemeral boolean drop this unnamed buffer, text and all, once no pane shows it
---@field listed boolean shown in the bufferline and the buffers picker (default true)

---@class NeoSelectionEnd
---@field row integer 0-based line index
---@field col integer 0-based byte column

---@class NeoSelection
---@field anchor? NeoSelectionEnd | integer[]
---@field head NeoSelectionEnd | integer[]

---@class NeoSelectionsResult
---@field primary integer 1-based index of primary range
---@field [integer] NeoSelection

---@class NeoDiagnostic
---@field range integer[] `{ start_row, start_col, end_row, end_col }`
---@field severity "error" | "warning" | "info" | "hint"
---@field message string
---@field source? string

---@class NeoFileDiagnostic : NeoDiagnostic
---@field file string

---@class NeoBufferInfo
---@field id integer
---@field name string
---@field path? string
---@field modified boolean
---@field current boolean

---@class NeoBufEdit
---@field start_row integer
---@field start_col integer
---@field end_row integer
---@field end_col integer
---@field text string

---@class NeoAutocmdEvent
---@field event "BufOpen"|"BufWritePre"|"BufWritePost"|"FileType"|"ModeChanged"|"PaneEnter"|"LspAttach"|"TermExit"|"TextChanged"|"GitChanged"
---@field buf? integer
---@field path? string
---@field filetype? string
---@field mode? string
---@field win integer
---@field detail? string

---@class NeoAutocmdOpts
---@field pattern? string
---@field callback fun(ev: NeoAutocmdEvent)

---@class NeoJobOpts
---@field cwd? string
---@field env? table<string, string>
---@field timeout_ms? integer
---@field stdin? string | boolean `true` keeps stdin open for `neo.job_write`
---@field on_stdout? fun(chunk: string) stdout as it arrives (chunks, not split into lines)
---@field on_stderr? fun(chunk: string) stderr as it arrives (chunks, not split into lines)

---@class NeoJobResult
---@field status integer
---@field code integer
---@field stdout string
---@field stderr string
---@field timed_out boolean
---@field error? string

---@class NeoIcon
---@field glyph string
---@field color string `#rrggbb`

---@class NeoIconSpec
---@field glyph? string
---@field color? string | integer

---@class NeoItem
---@field text string
---@field file? string
---@field buf? integer
---@field pos? integer[] `{ row, col }`
---@field end_pos? integer[] `{ row, col }`
---@field spans? table[]

---@class NeoFlashMatch
---@field row integer
---@field col integer
---@field end_col integer
---@field end_row? integer
---@field label? string
---@field current? boolean
---@field pane? integer defaults to the focused pane
---@field rainbow? integer label drawn with `FlashRainbow<n % 6 + 1>`

---@class NeoTermZone
---@field prompt integer[]
---@field command? integer[]
---@field output? integer[]
---@field output_outer? integer[]
---@field exit_code? integer

---@class NeoTreeSitterMatch
---@field lang string
---@field captures table<string, integer[]>

---@class NeoHlAttrs
---@field fg? string | integer
---@field bg? string | integer
---@field sp? string | integer
---@field bold? boolean
---@field italic? boolean
---@field underline? boolean
---@field undercurl? boolean
---@field strikethrough? boolean
---@field reverse? boolean
---@field link? string

---@alias NeoKeyBinding string | false | fun(count?: integer) | { [1]: string|fun(count?: integer), desc?: string } | { group: string } | nil

---@class NeoKeysTable
---@field normal table<string, NeoKeyBinding>
---@field extend table<string, NeoKeyBinding>
---@field insert table<string, NeoKeyBinding>
---@field explorer table<string, NeoKeyBinding>
---@field terminal table<string, NeoKeyBinding>

---@class NeoApi
local neo_api = {}

---@param name string
---@return integer namespace_id
function neo_api.create_namespace(name) end

---@param ns integer 0 for global
---@param name string
---@param attrs NeoHlAttrs
function neo_api.set_hl(ns, name, attrs) end

---@param ns integer
function neo_api.pane_set_hl_ns(ns) end

---@param name string Predicate name without `#`, ending in `?`
---@param fn fun(ctx: table, ...): boolean
function neo_api.add_predicate(name, fn) end

---@param name string Directive name without `#`, ending in `!`
---@param fn fun(ctx: table, ...): table<string, string|boolean>?
function neo_api.add_directive(name, fn) end

---@param fn? fun(info: table): string | table[]
function neo_api.set_statusline(fn) end

---@param spec { extension?: table<string, string>, filename?: table<string, string>, options?: table<string, NeoOptions> }
function neo_api.filetype_add(spec) end

---@param lang string
---@param opts NeoOptions
function neo_api.filetype_options(lang, opts) end

---@param name string
---@param spec { url: string, revision?: string, branch?: string, location?: string, generate?: boolean, generate_from_json?: boolean, requires?: string[], queries?: string }
function neo_api.add_grammar(name, spec) end

---@param name string
---@param spec table
function neo_api.lsp_config(name, spec) end

---@param on boolean
function neo_api.set_auto_install(on) end

---@param name string
function neo_api.set_theme(name) end

---@class NeoExtmarkOpts
---@field id? integer
---@field end_row? integer
---@field end_col? integer
---@field hl_group? string
---@field priority? integer default 4096
---@field sign_text? string 1..2 display cells
---@field sign_hl_group? string
---@field number_hl_group? string
---@field line_hl_group? string
---@field virt_text? {[1]: string, [2]?: string}[] virtual text chunks
---@field virt_text_pos? "eol"|"inline"|"overlay" where virt_text goes (default "eol")
---@field virt_lines? {[1]: string, [2]?: string}[][] virtual lines below the mark's line

---@class NeoExtmark
---@field id integer
---@field ns integer
---@field row integer
---@field col integer
---@field end_row integer
---@field end_col integer

---@class NeoBufApi
local neo_buf = {}

---@param opts? { name?: string, readonly?: boolean, lines?: string[], keep?: boolean }
---@return integer buf_id
function neo_buf.create(opts) end

---@param id integer 0 for focused buffer
---@param edits NeoBufEdit[]
function neo_buf.edit(id, edits) end

---@param id integer 0 for focused buffer
---@param ns integer
---@param row integer
---@param col integer
---@param opts? NeoExtmarkOpts
---@return integer extmark_id
function neo_buf.set_extmark(id, ns, row, col, opts) end

---@param id integer 0 for focused buffer
---@param ns integer
---@param mark_id integer
---@return boolean
function neo_buf.del_extmark(id, ns, mark_id) end

---@param id integer 0 for focused buffer
---@param ns integer 0 clears every namespace
---@param first? integer 0-based inclusive start row
---@param last? integer 0-based exclusive end row
function neo_buf.clear_namespace(id, ns, first, last) end

---@param id integer 0 for focused buffer
---@param ns integer 0 returns every namespace
---@param first? integer 0-based inclusive start row
---@param last? integer 0-based exclusive end row
---@return NeoExtmark[]
function neo_buf.get_extmarks(id, ns, first, last) end

---@param id integer
---@param lines string[]
function neo_buf.set_lines(id, lines) end

---@param id integer 0 for focused buffer
---@param first? integer
---@param last? integer
---@return string[] rows `[first, last)` (default all)
function neo_buf.lines(id, first, last) end

---@param id integer
---@param opts? { force?: boolean }
function neo_buf.delete(id, opts) end

---@param id integer
---@return boolean
function neo_buf.valid(id) end

---@param id integer 0 for focused buffer
---@param name string
---@return any
function neo_buf.option(id, name) end

---@param id integer 0 for focused buffer
---@param name string
---@param value any
function neo_buf.set_option(id, name, value) end

---@param id integer
---@param mode "normal" | "extend" | "insert"
---@param keys string
---@param binding NeoKeyBinding
function neo_buf.keys(id, mode, keys, binding) end

---@class NeoWinApi
local neo_win = {}

---@param spec table `{ float? = {...}, dock? = "left"|"right"|"top"|"bottom", ... }`; each child (`{ buf, ... }` or a nested `{ box, ... }`) may set `weight`, its relative share of its box (default 1)
---@return { id: integer, panes: table<string, integer> }
function neo_win.open(spec) end

---@param panel_id integer
function neo_win.close(panel_id) end

---@param panel_id integer
---@return boolean
function neo_win.valid(panel_id) end

---@param pane_id integer
function neo_win.focus(pane_id) end

---@return integer pane_id
function neo_win.current() end

---@param pane_id integer
---@return integer? buf_id
function neo_win.buf(pane_id) end

---@param pane_id integer
---@param hidden boolean
function neo_win.hide(pane_id, hidden) end

---@param pane_id integer
---@param title? string
function neo_win.set_title(pane_id, title) end

---@param pane_id? integer
---@return integer[] rows `{ first, last }` (0-based, end exclusive) of visible rows in `pane_id`
function neo_win.visible_rows(pane_id) end

--- Sets a pane's first visible buffer row (its scroll).
---@param pane_id integer
---@param row integer
function neo_win.set_scroll(pane_id, row) end

--- The window's shown tiled and docked panes (no floats), focused first.
---@return integer[]
function neo_win.list() end

---The pane's scroll (first buffer line shown, 0-based).
---@param pane_id? integer
---@return integer
function neo_win.scroll(pane_id) end

---Sets the scroll without moving the cursor into view.
---@param pane_id integer|nil
---@param line integer
function neo_win.set_scroll(pane_id, line) end

---@class NeoItemsApi
local neo_items = {}

---@param buf_id integer
---@param list NeoItem[]
function neo_items.set(buf_id, list) end

---@param buf_id integer
---@param opts? table
function neo_items.files(buf_id, opts) end

---@param buf_id integer
---@param opts? table
function neo_items.grep(buf_id, opts) end

---@param buf_id integer
---@param kind "references"|"document_symbols"|"workspace_symbols"|"definition"|"declaration"|"type_definition"|"implementation"|"incoming_calls"|"outgoing_calls"
function neo_items.lsp(buf_id, kind) end

---@param buf_id integer
---@param q? string
---@return string?
function neo_items.query(buf_id, q) end

---@param buf_id integer
---@return integer shown, integer total, boolean running
function neo_items.count(buf_id) end

---@param pane_id? integer
---@return NeoItem?
function neo_items.current(pane_id) end

---@param pane_id? integer
---@return NeoItem[]
function neo_items.selected(pane_id) end

---@param buf_id integer
---@param pane_id? integer
function neo_items.preview(buf_id, pane_id) end

---@param buf_id integer
---@return NeoItem[]
function neo_items.shown(buf_id) end

---@class NeoExplorerApi
local neo_explorer = {}

---@param dir? string
---@param opts? { private?: boolean, file?: string }
---@return integer buf_id
function neo_explorer.open(dir, opts) end

---@param pane_id integer
---@param path string
function neo_explorer.reveal(pane_id, path) end

---@param opts? table
---@return table
function neo_explorer.options(opts) end

---@class NeoMultibufferApi
local neo_multibuffer = {}

---@param spec { title?: string, context?: integer, locations: { file?: string, buf?: integer, pos?: integer[], end_pos?: integer[] }[] }
---@return integer buf_id
function neo_multibuffer.open(spec) end

---@class NeoTerminalApi
local neo_terminal = {}

---@param opts? { cmd?: string, cwd?: string, env?: table<string, string>, keep?: boolean, auto_close?: boolean, focus_insert?: boolean }
---@return integer buf_id
function neo_terminal.open(opts) end

---@param first? integer
---@param last? integer
---@param buf_id? integer
---@return NeoTermZone[]
function neo_terminal.zones(first, last, buf_id) end

---@param buf_id integer
---@param text string
function neo_terminal.send(buf_id, text) end

---@param buf_id integer
---@return boolean
function neo_terminal.running(buf_id) end

---Whether the buffer is a terminal (running or exited).
---@param buf_id integer
---@return boolean
function neo_terminal.is(buf_id) end

function neo_terminal.enter_insert() end

---@param buf_id? integer
---@return integer[]? pos `{ row, col }` where editable input starts, or nil
function neo_terminal.editable_start(buf_id) end

---@class NeoTreeSitterApi
local neo_treesitter = {}

---@param kind string
---@param first integer
---@param last integer
---@return NeoTreeSitterMatch[]?, string?
function neo_treesitter.matches(kind, first, last) end

--- Named nodes containing a position, innermost first, each range once.
---@param row integer
---@param col integer
---@return integer[][] `{ start_row, start_col, end_row, end_col }` each
function neo_treesitter.ancestors(row, col) end

--- The language of the deepest syntax layer at a position, or nil.
---@param row integer
---@param col integer
---@return string?
function neo_treesitter.lang_at(row, col) end

---@class NeoFlashApi
local neo_flash = {}

---@param matches NeoFlashMatch[]
---@param backdrop? boolean
function neo_flash.show(matches, backdrop) end

function neo_flash.clear() end

---@class NeoIconsApi
local neo_icons = {}

---@param name string
---@param kind? "file" | "directory" | "dir" | "extension" | "filetype"
---@return NeoIcon
function neo_icons.get(name, kind) end

---@param overrides table<string, NeoIconSpec>
function neo_icons.add(overrides) end

--- Every built-in devicon entry (Lua overrides not included).
---@return { name: string, glyph: string, color: string }[]
function neo_icons.list() end

---@class NeoPluginSpec
---@field [1]? string `"owner/repo"` shorthand (or a URL)
---@field name? string
---@field url? string
---@field dir? string local plugin directory (not cloned)
---@field dependencies? (string | NeoPluginSpec)[]
---@field enabled? boolean | fun(): boolean
---@field cond? boolean | fun(): boolean
---@field lazy? boolean
---@field priority? integer default 50
---@field branch? string
---@field tag? string
---@field version? string tag, or a `*`-wildcard pattern resolved to the newest match
---@field commit? string
---@field ft? string | string[]
---@field event? string | string[] `neo.on` events, plus `"VeryLazy"`
---@field keys? (string | { [1]: string, [2]?: string | fun(count?: integer), mode?: string | string[], desc?: string, rhs?: string | fun(count?: integer) }[]) | string
---@field cmd? string | string[]
---@field init? fun(p: NeoPlugin)
---@field config? boolean | fun(p: NeoPlugin, opts: table)
---@field opts? table | fun(p: NeoPlugin, opts: table): table
---@field main? string module whose `setup(opts)` runs when there is no `config`
---@field build? string | fun(p: NeoPlugin)

---@class NeoPlugin
---@field name string
---@field url? string
---@field dir? string
---@field dir_path string where the plugin lives (cloned or `dir`)
---@field loaded boolean
---@field installed boolean
---@field disabled boolean

---@class NeoPluginsApi
local neo_plugins = {}

---@param specs NeoPluginSpec[]
---@param opts? { root?: string, lockfile?: string, install_missing?: boolean, timeout_ms?: integer, git?: string }
function neo_plugins.setup(specs, opts) end

---@param name string
---@return boolean
function neo_plugins.load(name) end

---@param name string
---@return NeoPlugin?
function neo_plugins.get(name) end

---@return NeoPlugin[] in load order (dependencies first)
function neo_plugins.list() end

---@param name? string
---@return { installed: string[], errors: string[] }
function neo_plugins.install(name) end

---@param name? string
---@return { updated: string[], errors: string[] }
function neo_plugins.update(name) end

---@return { removed: string[] }
function neo_plugins.clean() end

---@return { restored: string[], errors: string[] }
function neo_plugins.restore() end

---@param name? string
---@return { installed: string[], updated: string[], removed: string[] }
function neo_plugins.sync(name) end

---@return integer buf_id of the status float
function neo_plugins.status() end

---@param name string
---@param fn fun(args: string)
function neo_plugins.register_command(name, fn) end

---@class neo
---@field o NeoOptions
---@field bo NeoBufOptions
---@field keys NeoKeysTable
---@field api NeoApi
---@field plugin_root? string where git plugins clone (nil when unset)
---@field config_dir? string the config directory (nil when unset)
---@field buf NeoBufApi
---@field win NeoWinApi
---@field items NeoItemsApi
---@field explorer NeoExplorerApi
---@field multibuffer NeoMultibufferApi
---@field terminal NeoTerminalApi
---@field treesitter NeoTreeSitterApi
---@field flash NeoFlashApi
---@field icons NeoIconsApi
neo = {}

---@param event "BufOpen"|"BufWritePre"|"BufWritePost"|"FileType"|"ModeChanged"|"PaneEnter"|"LspAttach"|"TermExit"|"TextChanged"|"GitChanged"
---@param fn_or_opts (fun(ev: NeoAutocmdEvent)) | NeoAutocmdOpts
---@return integer autocmd_id
function neo.on(event, fn_or_opts) end

---@param id integer
---@return boolean
function neo.off(id) end

---@param cmd string[]
---@param opts_or_cb NeoJobOpts | fun(res: NeoJobResult)
---@param on_exit? fun(res: NeoJobResult)
---@return integer job_id
function neo.job(cmd, opts_or_cb, on_exit) end

--- Flash `ranges` (`{ start_row, start_col, end_row, end_col }` each) of the
--- focused buffer with `IncSearch` for `ms` (default 500) or until the next edit.
---@param ranges integer[][]
---@param ms? integer
function neo.highlight(ranges, ms) end

---@param id integer
---@return boolean
function neo.job_cancel(id) end

--- Writes `data` to a `stdin = true` job.
---@param id integer
---@param data string
---@return boolean
function neo.job_write(id, data) end

--- Closes a `stdin = true` job's stdin.
---@param id integer
---@return boolean
function neo.job_close_stdin(id) end

---@param values string | string[]
function neo.replace_selections(values) end

---@param line string
function neo.cmd(line) end

---@param name string
function neo.action(name) end

---@class NeoKeymap
---@field mode "normal"|"extend"|"insert"|"explorer"|"terminal"
---@field keys string e.g. `"space f"`
---@field desc string action name, `lua`, or `+prefix`
---@field fn? function the bound Lua function

--- Every bound key sequence of the session keymaps.
---@return NeoKeymap[]
function neo.keymaps() end

---@param msg string
---@param is_error? boolean
function neo.notify(msg, is_error) end

---@param fn fun(key: string)
function neo.getkey(fn) end

---@param label string | { label: string, secret?: boolean }
---@param fn fun(text: string)
function neo.prompt(label, fn) end

---@return string
function neo.text() end

---@return integer
function neo.line_count() end

---@param first integer 0-based inclusive
---@param last integer 0-based exclusive
---@return string[]
function neo.lines(first, last) end

---@param first integer 0-based inclusive
---@param last integer 0-based exclusive
---@return NeoDiagnostic[]
function neo.diagnostics(first, last) end

---@return NeoSelectionsResult
function neo.selections() end

---@param ranges NeoSelection[]
---@param primary? integer
---@param extend? boolean
function neo.set_selections(ranges, primary, extend) end

---@return string?
function neo.path() end

---@return "normal" | "extend" | "insert"
function neo.mode() end

---@param target string | integer Path or buffer id
---@param pos? integer[] `{ row, col }`
function neo.open(target, pos) end

---@return integer window_id
function neo.window() end

---@return string
function neo.cwd() end

---@return NeoBufferInfo[]
function neo.buffers() end

---@return NeoFileDiagnostic[]
function neo.diagnostics_all() end

--- Shows a toast in the window's top-right corner (and the history).
---@param msg string
---@param opts? { level?: "info"|"warn"|"error", title?: string, timeout?: integer } timeout in ms (default 3000)
function neo.toast(msg, opts) end

--- Every toast shown this session, oldest first (bounded to 200).
---@return { msg: string, level: string, title?: string }[]
function neo.toast_history() end

--- The focused pane's breadcrumbs: path parts under the space root, then
--- the named tree-sitter nodes around the cursor (outermost first), each
--- symbol with its 0-based `{ row, col }`.
---@return { text: string, pos?: integer[] }[]
function neo.breadcrumbs() end

--- Runs `cmd` to completion, blocking the editor (bounded by
--- `opts.timeout_ms`, default 5000). `error` is set when it can't start.
---@param cmd string[]
---@param opts? NeoJobOpts
---@return NeoJobResult
function neo.system(cmd, opts) end

--- Replaces source `source`'s diagnostics in buffer `id` (0: focused);
--- servers' diagnostics stay.
---@param id integer
---@param source string
---@param list { range: integer[], severity?: "error"|"warn"|"info"|"hint", message: string }[]
function neo.set_diagnostics(id, source, list) end

--- Shows `lines` in the hover popup at the cursor.
---@param lines string[]
function neo.show_popup(lines) end

--- The configured language servers (built-in, `config.toml`, Lua).
---@return { name: string, languages: string[] }[]
function neo.lsp_servers() end

--- Files shown in a pane this session, most recent first (capped).
---@return string[]
function neo.recent_files() end

--- The `:` lines entered this session, oldest first.
---@return string[]
function neo.prompt_history() end

--- The focused pane's jumplist entries, oldest first.
---@return { buf: integer, path?: string, pos: integer[] }[]
function neo.jumps() end

--- Every mark: name, file path and 0-based `{ row, col }` when loaded.
---@return { name: string, path: string, pos: integer[] }[]
function neo.marks() end

--- The focused buffer's undo chain (root to the redoable future).
---@return { idx: integer, current: boolean, parent: integer, changes: { pos: integer[], end_pos: integer[], text: string }[] }[]
function neo.undo_history() end

--- Every language name the filetype tables can produce, sorted.
---@return string[]
function neo.filetypes() end

--- The merged highlight groups with their own attributes.
---@return { name: string, fg?: string, bg?: string, sp?: string, link?: string, attrs?: string }[]
function neo.highlights() end

--- Every theme name on the runtime path, and the current one.
---@return string[], string?
function neo.themes() end

--- Line hunks turning `old` into `new` (gitsigns-style, no context).
---@param old string[]
---@param new string[]
---@return { old_start: integer, old_count: integer, new_start: integer, new_count: integer, removed: string[], added: string[] }[]
function neo.diff_hunks(old, new) end

--- `hunk` as a zero-context unified patch for repo-relative `path`.
---@param path string
---@param hunk { old_start: integer, old_count: integer, new_start: integer, new_count: integer, removed: string[], added: string[] }
---@return string
function neo.git_patch(path, hunk) end
