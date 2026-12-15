-- Toasts (snacks.notifier style) over `neo.toast`, their history, and the
-- debug helpers `dd` (inspect values in a toast), `bt` (traceback toast),
-- `dc` (paste inspected values below the cursor line) and `ds` (show them in
-- a scratch float).
local M = {}

-- `neo.toast` with `level`, `title` and `timeout` (ms) options.
function M.notify(msg, opts)
  neo.toast(tostring(msg), opts)
end

-- The toast history in a float, newest first.
function M.history()
  local lines = {}
  local h = neo.toast_history()
  for i = #h, 1, -1 do
    local t = h[i]
    local head = ("[%s]%s "):format(t.level, t.title and (" " .. t.title) or "")
    for line in (t.msg .. "\n"):gmatch("(.-)\n") do
      lines[#lines + 1] = head .. line
      head = (" "):rep(#head)
    end
  end
  if #lines == 0 then
    lines = { "no notifications" }
  end
  require("neo.win").new({ text = lines, width = 0.8, height = 0.6, title = "Notifications" })
end

-- `vim.inspect`-ish: tables shown as nested Lua constructors.
function M.inspect(v, indent, seen)
  indent, seen = indent or "", seen or {}
  if type(v) == "string" then
    return ("%q"):format(v)
  end
  if type(v) ~= "table" then
    return tostring(v)
  end
  if seen[v] then
    return "<cycle>"
  end
  seen[v] = true
  local keys = {}
  for k in pairs(v) do
    keys[#keys + 1] = k
  end
  if #keys == 0 then
    return "{}"
  end
  table.sort(keys, function(a, b)
    local ta, tb = type(a), type(b)
    if ta ~= tb then
      return ta < tb
    end
    if ta == "number" or ta == "string" then
      return a < b
    end
    return tostring(a) < tostring(b)
  end)
  local inner = indent .. "  "
  local parts = {}
  for _, k in ipairs(keys) do
    local key = type(k) == "string" and k:match("^[%a_][%w_]*$") and k or ("[" .. M.inspect(k, inner, seen) .. "]")
    parts[#parts + 1] = inner .. key .. " = " .. M.inspect(v[k], inner, seen) .. ","
  end
  seen[v] = nil
  return "{\n" .. table.concat(parts, "\n") .. "\n" .. indent .. "}"
end

local function show(...)
  local n = select("#", ...)
  local parts = {}
  for i = 1, n do
    parts[i] = M.inspect((select(i, ...)))
  end
  return table.concat(parts, "\n")
end

function _G.dd(...)
  M.notify(show(...), { title = "Debug" })
end

function _G.bt()
  M.notify(debug.traceback("", 2):gsub("^\n", ""), { level = "warn", title = "Backtrace" })
end

function _G.dc(...)
  local sels = neo.selections()
  local row = require("neo.text").cursor(sels[sels.primary])[1] + 1
  local text = show(...) .. "\n"
  if row >= neo.line_count() then
    -- Past the last line break: start a line of our own.
    row = neo.line_count()
    text = "\n" .. text
  end
  neo.buf.edit(0, { { start_row = row, start_col = 0, end_row = row, end_col = 0, text = text } })
end

function _G.ds(...)
  require("neo.win").new({ text = show(...), width = 0.6, height = 0.6, title = "Debug" })
end

return M
