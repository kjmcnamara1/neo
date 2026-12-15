-- An optional dashboard: a scratch buffer with the common keys and the
-- recent files (`enter` on one opens it, `q` closes the pane). Open it
-- from your config with `require("neo.dashboard").open()`; it has no
-- default key.

local textutil = require("neo.text")

local M = {}

function M.open()
  local root = neo.cwd()
  local function rel(path)
    if path:sub(1, #root + 1) == root .. "/" then
      return path:sub(#root + 2)
    end
    return path
  end
  local lines = {
    "neo",
    "",
    "  Files          <space>f",
    "  Grep           <space>/",
    "  Buffers        <space>b",
    "  Recent files   <space>r",
    "  Explorer       <space>e",
    "  Terminal       <space>t",
    "",
    "  Recent",
  }
  local rows = {}
  for _, path in ipairs(neo.recent_files()) do
    rows[#lines] = path
    lines[#lines + 1] = "  " .. rel(path)
  end
  if #lines == 10 then
    lines[#lines + 1] = "  (none yet)"
  end
  local buf = neo.buf.create { lines = lines, name = "[dashboard]" }
  neo.open(buf)
  neo.buf.keys(buf, "normal", "enter", function()
    local sels = neo.selections()
    local row = textutil.cursor(sels[sels.primary])[1]
    local path = rows[row]
    if path then
      neo.open(path)
    end
  end)
  neo.buf.keys(buf, "normal", "q", function()
    neo.cmd("q")
  end)
  return buf
end

return M
