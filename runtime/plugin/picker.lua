-- Built-in pickers and their default keys.
local picker = require("neo.picker")
local function pick(name)
  return function()
    picker.pick(name)
  end
end
neo.keys.normal["space f"] = pick("files")
neo.keys.normal["space /"] = pick("grep")
neo.keys.normal["space b"] = pick("buffers")
neo.keys.normal["space d"] = pick("diagnostics")
neo.keys.normal["space D"] = pick("diagnostics_workspace")
neo.keys.normal["space s"] = pick("lsp_symbols")
neo.keys.normal["space ;"] = pick("breadcrumbs")
neo.keys.normal["space S"] = pick("lsp_workspace_symbols")
neo.keys.normal["g r"] = pick("lsp_references")
neo.keys.normal["space o"] = pick("options")
neo.keys.normal["space w"] = pick("workspaces")
neo.keys.normal["space p"] = pick("pickers")
