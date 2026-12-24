-- Option toggles under the `space u` prefix (neo has no `<localleader>`
-- token; `\` is flash's fuzzy key). Each flips a window option:
--
--   wrap (u w)  number (u n)  relativenumber (u r)  bufferline (u b)
--   diagnostics (u d)  inlay hints (u h, in neo.visual)  indent (u I,
--   also alt-I)  treesitter (u s)  dim scope (u D, also alt-D)
--   mouse capture (u m)
--
-- Call the functions directly (`require("neo.toggles").wrap()`) or flip
-- any option with `toggle("wrap")`.

local M = {}

function M.toggle(name)
  neo.o[name] = not neo.o[name]
end

local function opt(name)
  return function()
    M.toggle(name)
  end
end

M.wrap = opt("wrap")
M.number = opt("number")
M.relativenumber = opt("relativenumber")
M.bufferline = opt("bufferline")
M.diagnostics = opt("diagnostics")
M.treesitter = opt("treesitter")
M.mouse = opt("mouse")
M.indent = function()
  require("neo.visual").toggle_indent_guides()
end
M.dim = function()
  require("neo.visual").toggle_dim_scope()
end
M.inlay_hints = function()
  require("neo.visual").toggle_inlay_hints()
end

function M.setup_plugin()
  local visual = require("neo.visual")
  neo.keys.normal["space u w"] = { M.wrap, desc = "toggle wrap" }
  neo.keys.normal["space u n"] = { M.number, desc = "toggle line numbers" }
  neo.keys.normal["space u r"] = { M.relativenumber, desc = "toggle relative numbers" }
  neo.keys.normal["space u b"] = { M.bufferline, desc = "toggle bufferline" }
  neo.keys.normal["space u d"] = { M.diagnostics, desc = "toggle diagnostics" }
  neo.keys.normal["space u s"] = { M.treesitter, desc = "toggle treesitter" }
  neo.keys.normal["space u m"] = { M.mouse, desc = "toggle mouse capture" }
  neo.keys.normal["space u I"] = { visual.toggle_indent_guides, desc = "toggle indent guides" }
  neo.keys.normal["space u D"] = { visual.toggle_dim_scope, desc = "toggle dim scope" }
end

return M
