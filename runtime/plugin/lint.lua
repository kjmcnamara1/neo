-- Lua diagnostic/hover sources and the Python venv picker.
local lint = require("neo.lint")
lint.setup_plugin()
neo.keys.normal["space k"] = { lint.hover, desc = "hover" }
neo.keys.normal["space v"] = {
  function()
    require("neo.venv").pick()
  end,
  desc = "python venv",
}
