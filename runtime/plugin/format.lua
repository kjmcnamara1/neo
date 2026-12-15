-- External formatters: `space F` formats (LSP fallback), `space u F` shows
-- what would run; format-on-save runs before each write. (`space c` is the
-- comment toggle, so not nvim's `<leader>cf`.)
local format = require("neo.format")
format.setup_plugin()
neo.keys.normal["space F"] = { format.format, desc = "format" }
neo.keys.normal["space u F"] = { format.info, desc = "format info" }
