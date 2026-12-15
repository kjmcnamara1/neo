-- Visual toggles on `\` (neo's localleader): `\ I` indent guides,
-- `\ D` dim scope, `\ H` colour swatches.

local colors = require("neo.colors")

local M = {}

local function toggle_opt(name)
  return function()
    neo.o[name] = not neo.o[name]
  end
end

M.toggle_indent_guides = toggle_opt("indent_guides")
M.toggle_dim_scope = toggle_opt("dim_scope")

function M.setup_plugin()
  neo.keys.normal["\\ I"] = M.toggle_indent_guides
  neo.keys.normal["\\ D"] = M.toggle_dim_scope
  neo.keys.normal["\\ H"] = function()
    colors.toggle()
  end
  colors.setup_plugin()
end

return M
