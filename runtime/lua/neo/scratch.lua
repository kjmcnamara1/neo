-- Scratch buffers (`space .` / `space S`): a fresh unnamed buffer in the
-- focused pane, for notes and throwaway text.

local M = {}

function M.open()
  local buf = neo.buf.create { name = "[scratch]" }
  neo.open(buf)
  return buf
end

function M.setup_plugin()
  neo.keys.normal["space ."] = { M.open, desc = "scratch buffer" }
  neo.keys.normal["space S"] = { M.open, desc = "scratch buffer" }
end

return M
