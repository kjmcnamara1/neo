-- Submodes: after the entry key, each key in `keys` runs its action (an
-- action name, `:command` or function) and the submode stays; any other key
-- leaves it (`esc` silently, others are dropped).
--
--   require("neo.submode").run { name = "resize", keys = { h = "resize_narrower" } }
local M = {}

local function run_one(v)
  if type(v) == "function" then
    v()
  elseif v:sub(1, 1) == ":" then
    neo.cmd(v)
  else
    neo.action(v)
  end
end

---@param spec { name: string, keys: table<string, string|function> }
function M.run(spec)
  local label = "-- " .. spec.name:upper() .. " --"
  local step
  step = function()
    neo.notify(label)
    neo.getkey(function(key)
      local v = spec.keys[key]
      if not v then
        neo.notify("")
        return
      end
      local ok, err = pcall(run_one, v)
      if not ok then
        neo.notify(tostring(err), true)
        return
      end
      step()
    end)
  end
  step()
end

-- `ctrl-w r`: h/l narrower/wider, j/k taller/shorter (H/J/K/L by 5),
-- `=` equalize, `x`/`z` zoom.
function M.resize()
  local keys = {
    h = "resize_narrower",
    l = "resize_wider",
    j = "resize_taller",
    k = "resize_shorter",
    ["="] = "equalize_panes",
    z = "zoom_pane",
  }
  for k, a in pairs({ H = "resize_narrower", L = "resize_wider", J = "resize_taller", K = "resize_shorter" }) do
    keys[k] = function()
      for _ = 1, 5 do
        neo.action(a)
      end
    end
  end
  M.run({ name = "resize", keys = keys })
end

return M
