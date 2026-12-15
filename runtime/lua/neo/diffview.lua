-- A diff viewer over the index: `space g d` unified, `space g D`
-- side-by-side, both read-only buffers painted with DiffAdd/DiffDelete.
-- With `pretty = "auto"` (the default) difftastic, else delta, renders
-- the diff when installed and its text replaces the plain one (without
-- the extmark colours). `space g g` / `space g f` open lazygit (repo /
-- current file's directory) in a floating terminal.

local M = {}

M.config = { pretty = "auto", context = 3 }

local function focused_path()
  return neo.path()
end

local function rel_of(path)
  local root = neo.cwd()
  if path:sub(1, #root + 1) == root .. "/" then
    return path:sub(#root + 2)
  end
  return nil
end

local function split_lines(out)
  local lines = {}
  for line in (out .. "\n"):gmatch("(.-)\n") do
    lines[#lines + 1] = line
  end
  if out:sub(-1) == "\n" then
    lines[#lines] = nil
  end
  return lines
end

local function have(cmd)
  return neo.system({ "sh", "-c", 'command -v "$1"', "sh", cmd }).code == 0
end

local function strip_ansi(s)
  return (s:gsub("\27%[[0-9;?]*[A-Za-z]", ""):gsub("\27%][^\7\27]*(\7|\27\\)", ""))
end

-- The index (`rev == ""`) or `rev` version of the focused file.
local function old_lines(rev)
  local path = focused_path()
  local rel = path and rel_of(path)
  if not rel then
    return nil, nil
  end
  local spec = rev == "" and (":" .. rel) or (rev .. ":" .. rel)
  local res = neo.system({ "git", "-C", neo.cwd(), "show", spec })
  if res.error or res.code ~= 0 then
    return {}, rel
  end
  return split_lines(res.stdout), rel
end

local function start1(s, c)
  return c == 0 and s or s + 1
end

local function paint(buf, kinds)
  local ns = neo.api.create_namespace("diffview")
  neo.buf.clear_namespace(buf, ns)
  local lines = neo.buf.lines(buf)
  for i, kind in ipairs(kinds) do
    local group = kind == "add" and "DiffAdd" or kind == "del" and "DiffDelete" or kind == "header" and "DiffHeader"
    if group and lines[i] then
      neo.buf.set_extmark(buf, ns, i - 1, 0, {
        end_row = i - 1,
        end_col = #lines[i],
        line_hl_group = group,
      })
    end
  end
end

local function plain_unified(rel, old, new, hunks)
  local lines, kinds = {}, {}
  local function push(text, kind)
    lines[#lines + 1] = text
    kinds[#kinds + 1] = kind
  end
  push("--- a/" .. rel .. " (index)", "header")
  push("+++ b/" .. rel .. " (buffer)", "header")
  local ctx = M.config.context
  local prev_end = 0
  for _, h in ipairs(hunks) do
    local cstart = math.max(prev_end, h.new_start - ctx)
    for r = cstart, h.new_start - 1 do
      push(" " .. new[r + 1], "ctx")
    end
    push(
      ("@@ -%d,%d +%d,%d @@"):format(start1(h.old_start, h.old_count), h.old_count, start1(h.new_start, h.new_count), h.new_count),
      "header"
    )
    for _, l in ipairs(h.removed) do
      push("-" .. l, "del")
    end
    for _, l in ipairs(h.added) do
      push("+" .. l, "add")
    end
    local tend = math.min(#new, h.new_start + h.new_count + ctx)
    for r = h.new_start + h.new_count, tend - 1 do
      push(" " .. new[r + 1], "ctx")
    end
    prev_end = tend
  end
  return lines, kinds
end

local function pretty_lines(rel, old, new, plain)
  if M.config.pretty == false then
    return nil
  end
  if have("difft") then
    local function tmp(lines)
      local name = os.tmpname()
      local f = io.open(name, "w")
      if f then
        f:write(table.concat(lines, "\n"))
        if #lines > 0 then
          f:write("\n")
        end
        f:close()
      end
      return name
    end
    local a, b = tmp(old), tmp(new)
    local res = neo.system({ "difft", "--color=never", "--display=inline", a, b })
    os.remove(a)
    os.remove(b)
    if not res.error and res.code == 0 then
      return split_lines(strip_ansi(res.stdout))
    end
  end
  if have("delta") then
    local res = neo.system(
      { "delta", "--no-gitconfig", "--paging=never" },
      { stdin = table.concat(plain, "\n") .. "\n" }
    )
    if not res.error and res.code == 0 then
      return split_lines(strip_ansi(res.stdout))
    end
  end
  return nil
end

local function close_on_q(buf)
  neo.buf.keys(buf, "normal", "q", function()
    neo.cmd("q")
  end)
end

function M.unified(opts)
  opts = opts or {}
  local old, rel = old_lines(opts.rev or "")
  if not rel then
    neo.notify("diffview: not in a work tree", true)
    return
  end
  local new = neo.lines(0, neo.line_count())
  local hunks = neo.diff_hunks(old, new)
  if #hunks == 0 then
    neo.notify("diffview: no differences")
    return
  end
  local lines, kinds = plain_unified(rel, old, new, hunks)
  local pretty = pretty_lines(rel, old, new, lines)
  local buf
  if pretty then
    buf = neo.buf.create { lines = pretty, name = "difftastic: " .. rel, readonly = true }
  else
    buf = neo.buf.create { lines = lines, name = "diff: " .. rel, readonly = true }
  end
  pcall(neo.cmd, "vsplit")
  neo.open(buf)
  if not pretty then
    paint(buf, kinds)
  end
  close_on_q(buf)
  return buf
end

function M.side_by_side(opts)
  opts = opts or {}
  local old, rel = old_lines(opts.rev or "")
  if not rel then
    neo.notify("diffview: not in a work tree", true)
    return
  end
  local new = neo.lines(0, neo.line_count())
  local hunks = neo.diff_hunks(old, new)
  local old_buf = neo.buf.create { lines = old, name = "index: " .. rel, readonly = true }
  local new_buf = neo.buf.create { lines = new, name = "buffer: " .. rel, readonly = true }
  local r = neo.win.open {
    float = { width = 0.9, height = 0.9 },
    box = "row",
    title = "diff: " .. rel,
    enter = "new",
    { buf = old_buf, name = "old", weight = 1 },
    { buf = new_buf, name = "new", weight = 1 },
  }
  neo.win.set_title(r.panes.old, "index: " .. rel)
  neo.win.set_title(r.panes.new, "buffer: " .. rel)
  neo.win.sync_scroll({ r.panes.old, r.panes.new })
  local ns = neo.api.create_namespace("diffview")
  for _, h in ipairs(hunks) do
    for r2 = h.old_start, h.old_start + h.old_count - 1 do
      neo.buf.set_extmark(old_buf, ns, r2, 0, { end_row = r2, end_col = #(old[r2 + 1] or ""), line_hl_group = "DiffDelete" })
    end
    for r2 = h.new_start, h.new_start + h.new_count - 1 do
      neo.buf.set_extmark(new_buf, ns, r2, 0, { end_row = r2, end_col = #(new[r2 + 1] or ""), line_hl_group = "DiffAdd" })
    end
  end
  for _, buf in ipairs({ old_buf, new_buf }) do
    neo.buf.keys(buf, "normal", "q", function()
      neo.win.unsync_scroll({ r.panes.old, r.panes.new })
      neo.win.close(r.id)
    end)
  end
  return r
end

-- One lazygit float per window, toggled: the panel `neo.terminal` opens
-- is tracked here so a second press closes it instead of stacking
-- another copy beside it.
local lazygit_state = {}

local function lazygit(cwd)
  local wid = neo.window()
  local st = lazygit_state[wid]
  if st and neo.win.valid(st.panel) then
    neo.win.close(st.panel)
    lazygit_state[wid] = nil
    return
  end
  if not have("lazygit") then
    neo.notify("lazygit: not found", true)
    return
  end
  local term = require("neo.terminal")
  term.close()
  local r = term.open({ cmd = "lazygit", cwd = cwd, layout = { float = { width = 0.9, height = 0.9 } } })
  lazygit_state[wid] = { panel = r.id or r.panel, buf = r.buf }
end

function M.lazygit()
  lazygit(nil)
end

function M.lazygit_file()
  local path = focused_path()
  local dir = path and path:match("^(.*)/[^/]*$")
  lazygit(dir)
end

function M.setup_plugin()
  local function key(k, fn, desc)
    neo.keys.normal[k] = { fn, desc = desc }
  end
  key("space g d", function()
    M.unified()
  end, "diff (unified)")
  key("space g D", function()
    M.side_by_side()
  end, "diff (side by side)")
  key("space g g", function()
    M.lazygit()
  end, "lazygit")
  key("space g f", function()
    M.lazygit_file()
  end, "lazygit (file)")
end

return M
