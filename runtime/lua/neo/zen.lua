-- Zen mode: the focused buffer in a centred float (`width` cells, clamped
-- to the window; floats take sizes >= 1 as cells) over an empty backdrop,
-- with the bufferline and statusline hidden until it closes.
local M = { config = { width = 120 } }

local state -- { backdrop, panel, chrome = { name = value } }

local CHROME = { "bufferline", "statusline" }

local function restore()
  if not state then
    return
  end
  local s = state
  state = nil
  for _, id in ipairs({ s.panel, s.backdrop }) do
    if neo.win.valid(id) then
      neo.win.close(id)
    end
  end
  for name, v in pairs(s.chrome) do
    neo.cmd("set " .. name .. "=" .. tostring(v))
  end
end

function M.active()
  return state ~= nil
end

function M.toggle()
  if state then
    return restore()
  end
  local buf = neo.win.buf(neo.win.current())
  local blank = neo.buf.create({ name = "zen" })
  local backdrop = neo.win.open({ float = { width = 9999, height = 9999 }, border = false, { buf = blank } })
  local panel = neo.win.open({
    float = { width = M.config.width, height = 9999 },
    border = false,
    { buf = buf },
  })
  local chrome = {}
  for _, name in ipairs(CHROME) do
    chrome[name] = neo.o[name]
    neo.cmd("set " .. name .. "=false")
  end
  state = { backdrop = backdrop.id, panel = panel.id, chrome = chrome }
end

-- Closing the zen pane any other way also leaves zen mode.
neo.on("PaneEnter", function()
  if state and not neo.win.valid(state.panel) then
    restore()
  end
end)

return M
