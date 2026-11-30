-- An editable file tree in snacks.explorer's style, over `neo.explorer`:
--
--   local explorer = require("neo.explorer")
--   explorer.setup { layout = "sidebar", hidden = false, ignored = false }
--   explorer.toggle()
--
-- The tree is an ordinary buffer: edit names to rename, delete lines to
-- delete, add lines to create (a trailing `/` makes a directory), paste
-- yanked lines to copy or move, indent to nest; `:w` lists the file
-- operations and `y` applies them. `enter` opens the selected files or
-- folds the selected directories, `f` filters, `backspace` goes up.
--
-- Layouts are the picker's (`require("neo.picker.layouts")`) plus
-- `config.layouts`: the "list" placeholder becomes the tree; "preview"
-- is dropped.

local M = {}

M.config = {
  layout = "sidebar",
  layouts = {},
}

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

function M.setup(opts)
  opts = opts or {}
  if opts.hidden ~= nil or opts.ignored ~= nil then
    neo.explorer.options { hidden = opts.hidden, ignored = opts.ignored }
  end
  opts.hidden, opts.ignored = nil, nil
  merge(M.config, opts)
end

local function layout_of(name)
  if type(name) == "table" then
    return name
  end
  local layout = M.config.layouts[name] or require("neo.picker.layouts")[name]
  return layout or error("unknown explorer layout: " .. tostring(name), 0)
end

-- The layout with "list" replaced by the tree's pane and "preview" gone.
local function build(layout, buf)
  local spec = {}
  for k, v in pairs(layout) do
    if type(k) ~= "number" then
      spec[k] = v
    end
  end
  for _, child in ipairs(layout) do
    if child == "list" then
      spec[#spec + 1] = { buf = buf, name = "list" }
    elseif type(child) == "table" then
      local sub = build(child, buf)
      if #sub > 0 then
        spec[#spec + 1] = sub
      end
    end
  end
  return spec
end

-- The focused buffer's file, if it has one.
local function current_file()
  for _, b in ipairs(neo.buffers()) do
    if b.current then
      return b.path
    end
  end
end

-- Opens the explorer (at `opts.dir`, default the project root) in
-- `opts.layout`, with the cursor on the current file.
function M.open(opts)
  opts = opts or {}
  local file = current_file()
  local buf = neo.explorer.open(opts.dir)
  local spec = build(layout_of(opts.layout or M.config.layout), buf)
  spec.enter = "list"
  local r = neo.win.open(spec)
  M.panel, M.pane = r.id, r.panes.list
  if file then
    neo.explorer.reveal(M.pane, file)
  end
  return r
end

function M.close()
  if M.panel and neo.win.valid(M.panel) then
    neo.win.close(M.panel)
  end
  M.panel, M.pane = nil, nil
end

function M.toggle(opts)
  if M.panel and neo.win.valid(M.panel) then
    M.close()
  else
    M.open(opts)
  end
end

return M
