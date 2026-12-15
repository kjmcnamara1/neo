-- Smooth scrolling, after snacks.nvim's `Snacks.scroll`: a key that
-- scrolls the focused pane (`ctrl-d`/`ctrl-u`, page keys, `g g`/`g e`,
-- `z t`/`z z`/`z b`, search jumps, …) fires `WinScrolled` with the scroll
-- before it; this rewinds the pane's scroll there and replays it to the
-- target with snacks' timing (linear, 200 ms; 50 ms for a scroll within
-- 100 ms of the last).
--
-- Two deliberate departures from snacks:
-- * Frames are timed, not counted: each one shows where the scroll
--   should be at that moment, so a slow frame drops steps instead of
--   stretching the animation (every frame here is a full redraw sent
--   over the socket, not a cheap nvim `<c-e>`).
-- * The cursor stays where the key put it. snacks drags it along with
--   `virtualedit=all`, which neo has no equivalent of: clamped to short
--   lines it jumped sideways, and each move re-asked the language server
--   for reference highlights. It scrolls into view with the text.
--
-- Enabled by `runtime/plugin/scroll.lua`; retune from init.lua with
-- snacks' options:
--
--   require("neo.scroll").setup {
--     animate = { duration = { step = 10, total = 200 }, easing = "linear" },
--     animate_repeat = { delay = 100, duration = { step = 5, total = 50 } },
--   }
--
-- A key that scrolls mid-animation starts a new one from the scroll
-- shown. One-line scrolls stay instant; the mouse wheel is not a key.
-- shortcut: scrolls buffer lines, so with `wrap`/folds a frame can move
-- several display rows, upgrade if display-row scrolling lands in Lua.

local M = {}

local defaults = {
  animate = {
    duration = { step = 10, total = 200 },
    easing = "linear",
  },
  -- faster animation when repeating scroll after delay
  animate_repeat = {
    delay = 100, -- delay in ms before using the repeat animation
    duration = { step = 5, total = 50 },
    easing = "linear",
  },
  fps = 60, -- Snacks.animate's default
  -- which buffers to animate (snacks skips terminals too)
  filter = function(buf)
    return not neo.terminal.is(buf)
  end,
}

M.config = defaults

-- Penner easings, as in snacks.animate.easing: (t, b, c, d).
local EASINGS = {
  linear = function(t, b, c, d)
    return c * t / d + b
  end,
  outQuad = function(t, b, c, d)
    t = t / d
    return -c * t * (t - 2) + b
  end,
  inOutQuad = function(t, b, c, d)
    t = t / d * 2
    if t < 1 then
      return c / 2 * t * t + b
    end
    return -c / 2 * ((t - 1) * (t - 3) - 1) + b
  end,
  outCubic = function(t, b, c, d)
    t = t / d - 1
    return c * (t * t * t + 1) + b
  end,
}

local states = {} -- pane -> { timer, last }

local function stop(pane)
  local st = states[pane]
  if st and st.timer then
    neo.defer_cancel(st.timer)
    st.timer = nil
  end
end

local function on_scroll(ev)
  local pane = neo.win.current()
  local buf = neo.win.buf(pane)
  local from = tonumber((ev.detail or ""):match("^(%d+)"))
  if not from or not M.config.filter(buf) then
    return
  end
  local st = states[pane] or { last = -math.huge }
  states[pane] = st
  stop(pane)
  local to = neo.win.scroll(pane)
  local scrolls = math.abs(to - from)
  if scrolls <= 1 then
    return
  end

  local now = neo.now()
  local opts = now - st.last <= M.config.animate_repeat.delay and M.config.animate_repeat
    or M.config.animate
  st.last = now
  -- Snacks.animate's duration: `step` ms per line, capped at `total`.
  local d = type(opts.duration) == "table" and opts.duration or { total = opts.duration }
  local duration = d.step and math.min(d.step * scrolls, d.total or math.huge) or d.total or 250
  local every = math.max(duration / scrolls, 1000 / M.config.fps)
  local ease = EASINGS[opts.easing] or EASINGS.linear
  local sign = to > from and 1 or -1
  local shown -- the scroll the last frame set

  local function frame()
    st.timer = nil
    -- Another buffer, or something else scrolled (the wheel): it wins.
    if neo.win.buf(pane) ~= buf or (shown and neo.win.scroll(pane) ~= shown) then
      return
    end
    local t = math.min(neo.now() - now, duration)
    shown = from + sign * math.floor(ease(t, 0, scrolls, duration) + 0.5)
    neo.win.set_scroll(pane, shown)
    if t < duration then
      st.timer = neo.defer_fn(math.max(1, math.floor(every + 0.5)), frame)
    end
  end

  -- Rewind to the scroll before the key, then replay it.
  shown = from
  neo.win.set_scroll(pane, from)
  st.timer = neo.defer_fn(math.max(1, math.floor(every + 0.5)), frame)
end

local autocmd

function M.setup(opts)
  M.cancel()
  local function merge(dst, src)
    for k, v in pairs(src or {}) do
      if type(v) == "table" and type(dst[k]) == "table" then
        merge(dst[k], v)
      else
        dst[k] = v
      end
    end
  end
  merge(M.config, opts)
  if not autocmd then
    autocmd = neo.on("WinScrolled", on_scroll)
  end
end

-- Turns smooth scrolling off (`setup()` turns it back on).
function M.disable()
  M.cancel()
  if autocmd then
    neo.off(autocmd)
    autocmd = nil
  end
end

-- Stops every animation where it is.
function M.cancel()
  for pane in pairs(states) do
    stop(pane)
  end
end

return M
