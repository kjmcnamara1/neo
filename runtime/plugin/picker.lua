-- Built-in pickers and their default keys. `space s` is the meta prefix
-- (symbols are `space s s`, projects `space p`); the file and buffer
-- pickers keep their short keys.
local picker = require("neo.picker")
local function pick(name)
  return function()
    picker.pick(name)
  end
end
local function pick_desc(name, desc)
  return { pick(name), desc = desc }
end
neo.keys.normal["space f"] = pick_desc("files", "files")
neo.keys.normal["space /"] = pick_desc("grep", "grep")
neo.keys.normal["space b"] = pick_desc("buffers", "buffers")
neo.keys.normal["space s r"] = pick_desc("recent", "recent files")
neo.keys.normal["space space"] = { function()
  picker.resume()
end, desc = "resume picker" }
neo.keys.normal["space :"] = pick_desc("command_history", "command history")
neo.keys.normal["space d"] = pick("diagnostics")
neo.keys.normal["space D"] = pick("diagnostics_workspace")
neo.keys.normal["space s s"] = pick_desc("lsp_symbols", "document symbols")
neo.keys.normal["space s S"] = pick_desc("lsp_workspace_symbols", "workspace symbols")
neo.keys.normal["space s j"] = pick_desc("jumps", "jumps")
neo.keys.normal["space s u"] = pick_desc("undo", "undo history")
neo.keys.normal["space T"] = pick_desc("filetypes", "filetypes")
neo.keys.normal["space s m"] = pick_desc("marks", "marks")
neo.keys.normal["space s k"] = pick_desc("keymaps", "keymaps")
neo.keys.normal["space s a"] = pick_desc("actions", "actions")
neo.keys.normal["space s o"] = pick_desc("options", "options")
neo.keys.normal["space s H"] = pick_desc("highlights", "highlights")
neo.keys.normal["space u C"] = pick_desc("themes", "themes")
neo.keys.normal["space s n"] = pick_desc("notifications", "notifications")
neo.keys.normal["space s i"] = pick_desc("icons", "icons")
neo.keys.normal["space s M"] = pick_desc("man", "man pages")
neo.keys.normal["space ;"] = pick("breadcrumbs")
neo.keys.normal["g I"] = pick("lsp_incoming_calls")
neo.keys.normal["g O"] = pick("lsp_outgoing_calls")
neo.keys.normal["g r"] = pick("lsp_references")
neo.keys.normal["space o"] = pick("options")
neo.keys.normal["space w"] = pick_desc("workspaces", "workspaces")
neo.keys.normal["space p"] = pick_desc("projects", "projects")
neo.keys.normal["space s p"] = pick_desc("pickers", "pickers")
