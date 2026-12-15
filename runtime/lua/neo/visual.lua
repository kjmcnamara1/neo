-- Visual toggles: `alt-I` indent guides, `alt-D` dim scope,
-- `alt-H` colour swatches, `space u h` LSP inlay hints. (`\` is flash's
-- fuzzy key.)

local colors = require("neo.colors")

local M = {}

local function toggle_opt(name)
  return function()
    neo.o[name] = not neo.o[name]
  end
end

M.toggle_indent_guides = toggle_opt("indent_guides")
M.toggle_dim_scope = toggle_opt("dim_scope")
M.toggle_inlay_hints = toggle_opt("inlay_hints")

function M.setup_plugin()
  neo.keys.normal["alt-I"] = M.toggle_indent_guides
  neo.keys.normal["alt-D"] = M.toggle_dim_scope
  neo.keys.normal["space u h"] = { M.toggle_inlay_hints, desc = "toggle inlay hints" }
  neo.keys.normal["alt-H"] = function()
    colors.toggle()
  end
  colors.setup_plugin()
end

return M
