-- Windows in snacks.win's style, over `neo.win` and `neo.buf`:
--
--   local w = require("neo.win").new{ text = { "hello" }, position = "float",
--     width = 0.5, height = 10, title = "Hi", keys = { x = function(w) w:close() end } }
--   w:hide(); w:show(); w:toggle(); w:close()
--
-- `position` is "float" (default), "left", "right", "top" or "bottom".
-- Sizes below 1 are fractions of the window, else cells. `q` closes the
-- window unless `keys.q` says otherwise. A buffer the window made is
-- deleted by `close` and kept by `hide`.

local M = {}

local Win = {}
Win.__index = Win

local function lines_of(text)
  if type(text) == "table" then
    return text
  end
  local out = {}
  for line in (tostring(text or "") .. "\n"):gmatch("(.-)\n") do
    out[#out + 1] = line
  end
  return out
end

function M.new(opts)
  opts = opts or {}
  local self = setmetatable({ opts = opts }, Win)
  if opts.buf then
    self.buf = opts.buf
  else
    self.buf = neo.buf.create { lines = lines_of(opts.text), readonly = opts.readonly, name = opts.title, keep = true }
    self.owned = true
  end
  local keys = { q = "close" }
  for k, v in pairs(opts.keys or {}) do
    keys[k] = v
  end
  for k, v in pairs(keys) do
    local f = v
    if v == "close" then
      f = function()
        self:close()
      end
    elseif type(v) == "function" then
      f = function()
        v(self)
      end
    end
    neo.buf.keys(self.buf, "normal", k, f)
  end
  if opts.show ~= false then
    self:show()
  end
  return self
end

function Win:spec()
  local o = self.opts
  local pos = o.position or "float"
  local spec = { title = o.title, border = o.border, enter = "main" }
  if pos == "float" then
    spec.float = { width = o.width or 0.6, height = o.height or 0.6, row = o.row, col = o.col }
  else
    spec.dock = pos
    spec.size = (pos == "left" or pos == "right") and (o.width or 40) or (o.height or 0.3)
  end
  spec[1] = { buf = self.buf, name = "main" }
  return spec
end

function Win:valid()
  return self.id ~= nil and neo.win.valid(self.id)
end

function Win:show()
  if not self:valid() then
    local r = neo.win.open(self:spec())
    self.id, self.pane = r.id, r.panes.main
    if self.opts.enter == false and self.back then
      neo.win.focus(self.back)
    end
  end
  return self
end

function Win:hide()
  if self:valid() then
    neo.win.close(self.id)
  end
  self.id, self.pane = nil, nil
  return self
end

function Win:close()
  self:hide()
  if self.owned and neo.buf.valid(self.buf) then
    neo.buf.delete(self.buf)
  end
end

function Win:toggle()
  if self:valid() then
    return self:hide()
  end
  return self:show()
end

function Win:focus()
  if self:valid() then
    neo.win.focus(self.pane)
  end
end

function Win:set_lines(lines)
  neo.buf.set_lines(self.buf, lines_of(lines))
end

function Win:lines()
  return neo.buf.lines(self.buf)
end

function Win:set_title(title)
  self.opts.title = title
  if self:valid() then
    neo.win.set_title(self.pane, title)
  end
end

return M
