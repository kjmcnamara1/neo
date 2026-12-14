-- A docked/floating terminal panel over `neo.terminal`:
--
--   local terminal = require("neo.terminal")
--   terminal.setup {
--     layout = { dock = "bottom", size = 0.35 },
--   }
--   terminal.toggle()
--
-- Each window keeps its running terminal buffer when closed, so toggling
-- reopens the same shell session. Pass `{ new = true }` or `{ cmd = ... }`
-- to `open` to start a fresh terminal buffer.

local M = {}

M.config = {
  layout = { dock = "bottom", size = 0.35 },
  cmd = nil,
}

local function merge(dst, src)
  for k, v in pairs(src or {}) do
    if type(v) == "table" and type(dst[k]) == "table" and #v == 0 and #dst[k] == 0 then
      merge(dst[k], v)
    else
      dst[k] = v
    end
  end
  return dst
end

function M.setup(opts)
  merge(M.config, opts)
end

-- Each window's terminal: { panel = id, pane = id, buf = id }.
M.state = {}

local function build_spec(layout, buf)
  local spec = {}
  local has_list = false
  for k, v in pairs(layout) do
    if type(k) ~= "number" then
      spec[k] = v
    end
  end
  for _, child in ipairs(layout) do
    if child == "list" or child == "term" then
      spec[#spec + 1] = { buf = buf, name = "term" }
      has_list = true
    elseif type(child) == "table" then
      local sub, found = build_spec(child, buf)
      if #sub > 0 then
        spec[#spec + 1] = sub
      end
      has_list = has_list or found
    end
  end
  if not has_list and #spec == 0 then
    spec[1] = { buf = buf, name = "term" }
  end
  return spec, has_list
end

local function current_panel()
  local s = M.state[neo.window()]
  if s and s.panel and neo.win.valid(s.panel) then
    return s
  end
end

function M.open(opts)
  opts = opts or {}
  local wid = neo.window()
  local s = M.state[wid]
  if s and s.panel and neo.win.valid(s.panel) and not opts.new and not opts.cmd then
    neo.win.focus(s.pane)
    neo.terminal.enter_insert()
    return s
  end
  local buf
  if s and not opts.new and not opts.cmd and s.buf and neo.buf.valid(s.buf) and neo.terminal.running(s.buf) then
    buf = s.buf
  else
    buf = neo.terminal.open({
      cmd = opts.cmd or M.config.cmd,
      cwd = opts.cwd,
      name = opts.name,
    })
  end
  local layout = opts.layout or M.config.layout
  if type(layout) == "string" then
    layout = require("neo.picker.layouts")[layout] or error("unknown terminal layout: " .. tostring(layout), 0)
  end
  local spec, has_list = build_spec(layout, buf)
  if not has_list then
    spec[#spec + 1] = { buf = buf, name = "term" }
  end
  spec.enter = "term"
  local r = neo.win.open(spec)
  M.state[wid] = { panel = r.id, pane = r.panes.term, buf = buf }
  neo.terminal.enter_insert()
  return r
end

function M.close()
  local s = current_panel()
  if s then
    neo.win.close(s.panel)
    M.state[neo.window()] = { buf = s.buf }
  end
end

function M.toggle(opts)
  if current_panel() then
    M.close()
  else
    M.open(opts)
  end
end

return M
