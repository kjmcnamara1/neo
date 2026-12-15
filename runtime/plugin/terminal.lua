-- The terminal panel's keys: `space t` and `ctrl-'` toggle the one
-- terminal panel (created on first use) from Normal, Extend and Insert
-- mode alike. Everything is Lua here (`neo.terminal`); there is no
-- ctrl-shift-' binding.
local function toggle()
  require("neo.terminal").toggle()
end
neo.keys.normal["space t"] = toggle
neo.keys.normal["ctrl-'"] = { toggle, desc = "toggle terminal" }
neo.keys.insert["ctrl-'"] = { toggle, desc = "toggle terminal" }
neo.keys.extend["ctrl-'"] = { toggle, desc = "toggle terminal" }
