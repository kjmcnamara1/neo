-- A docked/floating terminal panel over `neo.terminal`:
--
--   local terminal = require("neo.terminal")
--   terminal.setup {
--     layout = { dock = "bottom", size = 0.35 },
--   }
--   terminal.toggle()
--
-- Each window keeps its running terminal buffer when closed, so toggling
-- reopens the same shell session (and its scroll position). Pass
-- `{ new = true }` or `{ cmd = ... }` to `open` to start a fresh terminal
-- buffer. The toggle keys are `space t` and `ctrl-'` (all modes) in
-- `runtime/plugin/terminal.lua`; this module is the whole feature --
-- there is no Rust side to it beyond the buffers it drives.

local M = {}

M.config = {
  layout = { dock = "bottom", size = 0.35 },
  cmd = nil,
}

local function merge(dst, src)
  for k, v in pairs(src or {}) do
    if type(v) == "table" and type(dst[k]) == "table" and #v == 0 and #dst[k] == 0 then
      merge(dst[k], v)
    else
      dst[k] = v
    end
  end
  return dst
end

function M.setup(opts)
  merge(M.config, opts)
end

-- Each window's terminal: { panel = id, pane = id, buf = id }.
M.state = {}

local function build_spec(layout, buf)
  local spec = {}
  local has_list = false
  for k, v in pairs(layout) do
    if type(k) ~= "number" then
      spec[k] = v
    end
  end
  for _, child in ipairs(layout) do
    if child == "list" or child == "term" then
      spec[#spec + 1] = { buf = buf, name = "term" }
      has_list = true
    elseif type(child) == "table" then
      local sub, found = build_spec(child, buf)
      if #sub > 0 then
        spec[#spec + 1] = sub
      end
      has_list = has_list or found
    end
  end
  return spec, has_list
end

local function current_panel()
  local s = M.state[neo.window()]
  if s and s.panel and neo.win.valid(s.panel) then
    return s
  end
end

function M.open(opts)
  opts = opts or {}
  local wid = neo.window()
  local s = M.state[wid]
  if s and s.panel and neo.win.valid(s.panel) and not opts.new and not opts.cmd then
    neo.win.focus(s.pane)
    neo.terminal.enter_insert()
    return s
  end
  local buf
  if s and not opts.new and not opts.cmd and s.buf and neo.buf.valid(s.buf) and neo.terminal.running(s.buf) then
    buf = s.buf
  else
    buf = neo.terminal.open({
      cmd = opts.cmd or M.config.cmd,
      cwd = opts.cwd,
      name = opts.name,
    })
  end
  local layout = opts.layout or M.config.layout
  if type(layout) == "string" then
    layout = require("neo.picker.layouts")[layout] or error("unknown terminal layout: " .. tostring(layout), 0)
  end
  local spec, has_list = build_spec(layout, buf)
  if not has_list then
    spec[#spec + 1] = { buf = buf, name = "term" }
  end
  -- Opening a new/cmd panel replaces any panel already open (never two).
  if s and s.panel and neo.win.valid(s.panel) then
    neo.win.close(s.panel)
  end
  spec.enter = "term"
  local origin_mode = neo.mode()
  local r = neo.win.open(spec)
  if not opts.new and not opts.cmd then
    neo.bo.listed = false -- the toggle terminal has no tab; other terminals do
  end
  local saved = s
  M.state[wid] = { panel = r.id, pane = r.panes.term, buf = buf, origin_mode = origin_mode }
  if saved and saved.preserve and not opts.new and not opts.cmd then
    -- Closed from Normal mode, scrolled away from the prompt: reopen
    -- there, at the same scroll and selections, instead of jumping to
    -- the prompt. (Closed at the bottom, reopening inserts as before.)
    if saved.scroll then
      pcall(neo.win.set_scroll, r.panes.term, saved.scroll)
    end
    if saved.sel then
      pcall(neo.set_selections, saved.sel, saved.sel.primary)
    end
  else
    neo.terminal.enter_insert()
    if saved and saved.scroll then
      pcall(neo.win.set_scroll, r.panes.term, saved.scroll)
    end
  end
  return r
end

function M.close()
  local s = current_panel()
  if s then
    local rows = neo.win.visible_rows(s.pane)
    local saved = { buf = s.buf, scroll = rows[1], mode = neo.mode() }
    saved.preserve = saved.mode == "normal" and rows[2] < #neo.buf.lines(s.buf)
    if saved.preserve and neo.win.current() == s.pane then
      saved.sel = neo.selections()
    end
    -- Return in the mode the panel was opened from.
    local want = s.origin_mode or saved.mode
    if saved.mode == "insert" and want ~= "insert" then
      neo.action("exit_insert")
    end
    neo.win.close(s.panel)
    if neo.mode() ~= want then
      neo.action(want == "insert" and "insert_before" or want == "extend" and "toggle_extend" or "exit_insert")
    end
    M.state[neo.window()] = saved
  end
end

-- A fresh terminal panel (the old shell keeps running, hidden).
function M.new(opts)
  opts = opts or {}
  M.close()
  return M.open({ new = true, cmd = opts.cmd, cwd = opts.cwd, layout = opts.layout, name = opts.name })
end

function M.toggle(opts)
  if current_panel() then
    M.close()
  else
    M.open(opts)
  end
end

return M
