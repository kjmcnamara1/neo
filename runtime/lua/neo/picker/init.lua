-- Pickers in snacks.picker's style, over item buffers:
--
--   local picker = require("neo.picker")
--   picker.setup { layout = "ivy", sources = { files = { hidden = true } } }
--   picker.pick("files")
--   picker.pick { title = "Colours", items = { { text = "red" }, { text = "blue" } },
--     confirm = function(p, item) p:close(); neo.notify(item.text) end }
--
-- A picker opens with the filter prompt active: typing filters (fzf
-- syntax), `ctrl-n`/`ctrl-p` move, `enter` confirms, `esc` leaves the
-- prompt for the list, where Normal-mode keys work and `F` or `i` filter
-- again. Keys in the list are in `config.keys` (key → action name or
-- function(picker)).
--
-- Picker options worth knowing: `preview = "main"` shows the item under
-- the cursor in the pane the picker opened from (restored on close)
-- instead of a preview pane, `auto_close = false` keeps the picker open
-- after a confirm, `focus = "list"` opens on the list without the filter
-- prompt, and `filename_first = true` (the files source) shows each
-- file's devicon and name before its directory. The last picker opened
-- is kept for `picker.resume()`.

local layouts = require("neo.picker.layouts")
local sources = require("neo.picker.sources")

local M = {}

M.config = {
  layout = "default",
  layouts = layouts,
  sources = sources,
  keys = {
    enter = "confirm",
    esc = "close",
    q = "close",
    F = "focus_input",
    i = "focus_input",
    ["alt-p"] = "toggle_preview",
    ["alt-h"] = "toggle_hidden",
    ["alt-i"] = "toggle_ignored",
    ["ctrl-v"] = "confirm_vsplit",
    ["ctrl-s"] = "confirm_split",
    ["alt-enter"] = "multibuffer",
    s = "flash",
  },
}

local Picker = {}
Picker.__index = Picker

-- A table that is a non-empty map (no list part) merges key by key;
-- anything else replaces.
local function is_map(t)
  return type(t) == "table" and #t == 0 and next(t) ~= nil
end

local function merge(dst, src)
  for k, v in pairs(src or {}) do
    if is_map(v) and is_map(dst[k]) then
      merge(dst[k], v)
    else
      dst[k] = v
    end
  end
  return dst
end

local function copy(t)
  if type(t) ~= "table" then
    return t
  end
  local out = {}
  for k, v in pairs(t) do
    out[k] = copy(v)
  end
  return out
end

function M.setup(opts)
  merge(M.config, opts or {})
end

-- Picker actions, each called with the picker.
M.actions = {}

function M.actions.confirm(p)
  local confirm = p.opts.confirm or M.default_confirm
  confirm(p, p:current())
end

function M.actions.close(p)
  p:close()
end

-- Label each visible item; a label moves the list cursor to it.
function M.actions.flash(_)
  require("neo.flash").lines()
end

function M.actions.focus_input(_)
  neo.action("filter_items")
end

function M.actions.toggle_preview(p)
  if not p.panes.preview then
    return
  end
  p.preview_hidden = not p.preview_hidden
  neo.win.hide(p.panes.preview, p.preview_hidden)
end

local function rerun(p)
  if p.source.finder then
    p.source.finder(p)
  end
end

function M.actions.toggle_hidden(p)
  p.opts.hidden = not p.opts.hidden
  rerun(p)
end

function M.actions.toggle_ignored(p)
  p.opts.ignored = not p.opts.ignored
  rerun(p)
end

local function confirm_in(cmd)
  return function(p)
    local item = p:current()
    p:close()
    if item then
      neo.cmd(cmd)
      M.open_item(item)
    end
  end
end

M.actions.confirm_vsplit = confirm_in("vsplit")
M.actions.confirm_split = confirm_in("split")

-- The selected items (when several are), else every shown item, as
-- excerpts of one multibuffer.
function M.actions.multibuffer(p)
  local items = p:selected()
  if #items < 2 then
    items = neo.items.shown(p.buf)
  end
  local locations = {}
  for _, item in ipairs(items) do
    if item.file or item.buf then
      locations[#locations + 1] = { file = item.file, buf = item.buf, pos = item.pos, end_pos = item.end_pos }
    end
  end
  p:close()
  neo.multibuffer.open { title = p.opts.title, locations = locations }
end

-- Opens an item's buffer or file at its position.
function M.open_item(item)
  local target = item.buf or item.file
  if target then
    neo.open(target, item.pos)
  end
end

function M.default_confirm(p, item)
  if p.opts.auto_close == false then
    -- Stay open: open the item in the origin pane, then come back.
    if item then
      neo.win.focus(p.origin)
      M.open_item(item)
      if p.panes.list and neo.win.valid(p.panel) then
        neo.win.focus(p.panes.list)
      end
    end
    return
  end
  p:close()
  if item then
    M.open_item(item)
  end
end

-- Reopens the last picker closed or still open (its source and options,
-- with a fresh list buffer).
function M.resume()
  local last = M.last
  if not last then
    neo.notify("no picker to resume")
    return
  end
  return M.pick(last.source, copy(last.opts))
end

function Picker:close()
  -- Remember the applied filter text for `resume`.
  if self.saved_opts and self.buf and neo.buf.valid(self.buf) then
    local ok, q = pcall(neo.items.query, self.buf)
    if ok and q then
      self.saved_opts.query = q
    end
  end
  if self.panel and neo.win.valid(self.panel) then
    neo.win.close(self.panel)
  end
  self.panel = nil
  -- A `preview = "main"` picker showed items in the origin pane: put
  -- its buffer, selections and scroll back.
  if self.restore then
    local r = self.restore
    self.restore = nil
    if neo.buf.valid(r.buf) then
      neo.open(r.buf)
      if r.sel then
        pcall(neo.set_selections, r.sel, r.sel.primary)
      end
      if r.scroll and self.origin then
        pcall(neo.win.set_scroll, self.origin, r.scroll)
      end
    end
  end
end

function Picker:current()
  return neo.items.current(self.panes.list)
end

function Picker:selected()
  return neo.items.selected(self.panes.list)
end

function Picker:toggle_preview()
  M.actions.toggle_preview(self)
end

function Picker:refresh()
  if self.source.items then
    local items = self.source.items
    if type(items) == "function" then
      items = items(self)
    end
    neo.items.set(self.buf, items)
  else
    rerun(self)
  end
end

-- The layout with its placeholders replaced by panes.
local function build(layout, list, preview, hidden)
  local spec = {}
  for k, v in pairs(layout) do
    if type(k) ~= "number" then
      spec[k] = v
    end
  end
  for _, child in ipairs(layout) do
    -- `{ pane = "list", weight = 2 }` sizes a placeholder.
    local name, weight = child, nil
    if type(child) == "table" and child.pane then
      name, weight = child.pane, child.weight
    end
    if name == "list" then
      spec[#spec + 1] = { buf = list, name = "list", input = true, weight = weight }
    elseif name == "preview" then
      spec[#spec + 1] = { buf = preview, name = "preview", hidden = hidden, weight = weight }
    else
      spec[#spec + 1] = build(child, list, preview, hidden)
    end
  end
  return spec
end

-- The layout with every "preview" placeholder gone (for `preview =
-- "main"`, which previews in the origin pane instead).
local function strip_preview(layout)
  local out = {}
  for k, v in pairs(layout) do
    if type(k) ~= "number" then
      out[k] = v
    end
  end
  for _, child in ipairs(layout) do
    local name = type(child) == "table" and child.pane or child
    if name == "preview" then
      -- dropped
    elseif name == "list" then
      out[#out + 1] = child
    elseif type(child) == "table" then
      local sub = strip_preview(child)
      if #sub > 0 then
        out[#out + 1] = sub
      end
    else
      out[#out + 1] = child
    end
  end
  return out
end

local function has_preview(layout)
  for _, child in ipairs(layout) do
    if child == "preview" or (type(child) == "table" and (child.pane == "preview" or has_preview(child))) then
      return true
    end
  end
  return false
end

-- Opens a picker: `pick("files")`, `pick("files", { hidden = true })` or
-- `pick { source = "files", ... }` / `pick { items = ..., confirm = ... }`.
function M.pick(source, opts)
  if type(source) == "table" then
    source, opts = source.source, source
  end
  opts = opts or {}
  local src = {}
  if source then
    local def = M.config.sources[source]
    if not def then
      error("unknown picker source: " .. tostring(source), 0)
    end
    src = copy(def)
  end
  merge(src, opts)
  local layout = src.layout or M.config.layout
  if type(layout) == "string" then
    layout = M.config.layouts[layout] or error("unknown picker layout: " .. layout, 0)
  end
  local p = setmetatable({ opts = src, source = src }, Picker)
  p.origin = neo.win.current()
  p.origin_buf = neo.win.buf(p.origin)
  local saved = copy(src)
  saved.buf = nil
  p.saved_opts = saved
  M.last = { source = source, opts = saved }
  p.buf = src.buf or neo.buf.create { readonly = true, name = src.title }
  -- Sources run before the panel opens: LSP lists ask about the
  -- focused pane.
  if src.items then
    p:refresh()
  elseif src.finder then
    neo.items.set(p.buf, {})
    src.finder(p)
  else
    neo.items.query(p.buf)
  end
  if src.query then
    -- A resumed picker's last filter text (also seeds the prompt line).
    neo.items.query(p.buf, src.query)
  end
  if src.preview == "main" then
    layout = strip_preview(layout)
    p.restore = {
      buf = p.origin_buf,
      sel = neo.selections(),
      scroll = (neo.win.visible_rows(p.origin)[1] or 0),
    }
  end
  local preview
  if has_preview(layout) then
    preview = neo.buf.create { readonly = true }
  end
  p.preview_hidden = src.preview == false
  local r = neo.win.open(build(merge({ title = src.title, enter = "list" }, layout), p.buf, preview, p.preview_hidden))
  p.panel, p.panes = r.id, r.panes
  if p.panes.preview then
    neo.items.preview(p.buf, p.panes.preview)
  elseif p.restore then
    neo.items.preview(p.buf, p.origin)
  end
  for key, action in pairs(merge(merge({}, M.config.keys), src.keys)) do
    local f = action
    if type(action) == "string" then
      f = M.actions[action] or error("unknown picker action: " .. action, 0)
    end
    if f then
      neo.buf.keys(p.buf, "normal", key, function()
        f(p)
      end)
    end
  end
  if src.focus ~= "list" then
    neo.action("filter_items")
  end
  return p
end

-- `picker.files(opts)` and so on for every source.
setmetatable(M, {
  __index = function(_, name)
    if M.config.sources[name] then
      return function(opts)
        return M.pick(name, opts)
      end
    end
  end,
})

return M
