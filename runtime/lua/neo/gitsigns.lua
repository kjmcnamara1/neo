-- Gitsigns over the index: gutter signs for buffer-vs-index hunks
-- (extmarks, namespace "gitsigns"), with staged hunks (index vs HEAD)
-- shown in dimmed `GitSignsStaged*` colours where a line has no unstaged
-- sign. `] h`/`[ h` jump between hunks, `m i h` selects one,
-- stage/unstage/reset hunk (`space g s/u/r`), the inline deleted-lines
-- preview (`space g i`) and current-line blame (`space g b`: with
-- `-w`, it vanishes when the cursor moves and reappears after it rests
-- on a line for a second).
--
-- The index (and HEAD) text of a file is fetched once (`git show`) and
-- cached per buffer; hunks are recomputed from them on every change with
-- `neo.diff_hunks`. Stage/unstage refresh the index cache; external git
-- changes fire `GitChanged` to invalidate the cache and re-scan visible
-- buffers (hidden ones refresh when shown).

local textutil = require("neo.text")

local M = {}

M.config = { show_deleted = false }

local NS = nil
local BLAME_NS = nil
local cache = {} -- buf -> { index, head, hunks, blame, blame_job, blame_row }

local function ns()
  NS = NS or neo.api.create_namespace("gitsigns")
  return NS
end

local function blame_ns()
  BLAME_NS = BLAME_NS or neo.api.create_namespace("gitsigns-blame")
  return BLAME_NS
end

local function entry(buf)
  buf = buf or 0
  if buf == 0 then
    for _, b in ipairs(neo.buffers()) do
      if b.current then
        buf = b.id
        break
      end
    end
  end
  cache[buf] = cache[buf] or {}
  return buf, cache[buf]
end

local function path_of(buf)
  for _, b in ipairs(neo.buffers()) do
    if b.id == buf then
      return b.path
    end
  end
end

local function rel_of(path)
  local root = neo.cwd()
  if path:sub(1, #root + 1) == root .. "/" then
    return path:sub(#root + 2)
  end
  return nil
end

local function split_lines(out)
  -- Match ropey's `neo.buf.lines` (a trailing newline ends with an empty line).
  local lines = {}
  for line in (out .. "\n"):gmatch("(.-)\n") do
    lines[#lines + 1] = line
  end
  return lines
end

local function git_show(buf, rev)
  local path = path_of(buf)
  local rel = path and rel_of(path)
  if not rel then
    return false
  end
  local spec = rev == "" and (":" .. rel) or (rev .. ":" .. rel)
  local res = neo.system(textutil.git("show", spec))
  if res.error or res.code ~= 0 then
    return false
  end
  return split_lines(res.stdout)
end

local function index_lines(buf, e)
  if e.index == nil then
    e.index = git_show(buf, "")
  end
  return e.index
end

local function head_lines(buf, e)
  if e.head == nil then
    e.head = git_show(buf, "HEAD")
  end
  return e.head
end

local function buffer_lines(buf)
  if buf == 0 then
    return neo.lines(0, neo.line_count())
  end
  return neo.buf.lines(buf)
end

local function compute(buf, e)
  local idx = index_lines(buf, e)
  e.hunks = neo.diff_hunks(idx or {}, buffer_lines(buf))
  return e.hunks
end

local function sign_rows(h, staged, rows)
  local p = staged and "GitSignsStaged" or "GitSigns"
  local function put(row, glyph, kind)
    if row >= 0 then
      rows[#rows + 1] = { row = row, glyph = glyph, group = p .. kind }
    end
  end
  if h.old_count == 0 then
    for r = h.new_start, h.new_start + h.new_count - 1 do
      put(r, "┃", "Add")
    end
  elseif h.new_count == 0 then
    if h.new_start == 0 then
      put(0, "‾", "Topdelete")
    else
      put(h.new_start - 1, "_", "Delete")
    end
  else
    local both = math.min(h.old_count, h.new_count)
    for r = h.new_start, h.new_start + both - 1 do
      local last = r == h.new_start + both - 1 and h.old_count > h.new_count
      if last then
        put(r, "~", "Changedelete")
      else
        put(r, "┃", "Change")
      end
    end
    for r = h.new_start + both, h.new_start + h.new_count - 1 do
      put(r, "┃", "Add")
    end
  end
end

local function covers(h, row)
  if h.new_count > 0 then
    return row >= h.new_start and row < h.new_start + h.new_count
  end
  return row == h.new_start or row == h.new_start - 1
end

function M.scan(buf)
  local id, e = entry(buf)
  local path = path_of(id)
  if not path or not rel_of(path) then
    return
  end
  local hunks = compute(id, e)
  neo.buf.clear_namespace(id, ns())
  local rows = {}
  for _, h in ipairs(hunks) do
    sign_rows(h, false, rows)
  end
  -- Staged-only lines (changed vs HEAD, clean vs the index) get dimmed
  -- signs: diff HEAD -> buffer, skip rows an unstaged hunk covers.
  local head = head_lines(id, e)
  if head then
    local covered = {}
    for _, s in ipairs(rows) do
      covered[s.row] = true
    end
    local srows = {}
    for _, h in ipairs(neo.diff_hunks(head, buffer_lines(id))) do
      sign_rows(h, true, srows)
    end
    for _, s in ipairs(srows) do
      if not covered[s.row] then
        rows[#rows + 1] = s
        covered[s.row] = true
      end
    end
  end
  local lines = buffer_lines(id)
  for _, s in ipairs(rows) do
    if s.row < #lines then
      neo.buf.set_extmark(id, ns(), s.row, 0, {
        end_row = s.row,
        end_col = 0,
        sign_text = s.glyph,
        sign_hl_group = s.group,
        sign_pos = "right",
      })
    end
  end
  if M.config.show_deleted then
    for _, h in ipairs(hunks) do
      if h.old_count > h.new_count then
        local kept = h.new_count > 0 and math.min(h.old_count, h.new_count) or 0
        local gone = {}
        for i = kept + 1, h.old_count do
          gone[#gone + 1] = { { "- " .. h.removed[i], "DiffDelete" } }
        end
        local row = h.new_count > 0 and (h.new_start + h.new_count - 1) or math.max(0, h.new_start - 1)
        if #gone > 0 and row < #lines then
          neo.buf.set_extmark(id, ns(), row, #lines[row + 1], {
            end_row = row,
            end_col = #lines[row + 1],
            virt_lines = gone,
          })
        end
      end
    end
  end
end

function M.refresh(buf)
  local id, e = entry(buf)
  e.index = nil
  e.head = nil
  M.scan(id)
end

function M.hunks(buf)
  local id, e = entry(buf)
  return compute(id, e)
end

function M.hunk_at(buf, row)
  for _, h in ipairs(M.hunks(buf)) do
    if covers(h, row) then
      return h
    end
  end
end

local function cursor_row()
  local sels = neo.selections()
  return textutil.cursor(sels[sels.primary])[1]
end

local function jump(dir, count)
  local id, e = entry(0)
  local hunks = compute(id, e)
  if #hunks == 0 then
    neo.notify("no hunks")
    return
  end
  local row = cursor_row()
  count = math.max(1, count or 1)
  local target
  if dir > 0 then
    for _, h in ipairs(hunks) do
      if h.new_start > row then
        target = h.new_start
        count = count - 1
        if count == 0 then
          break
        end
      end
    end
    target = target or hunks[1].new_start
  else
    for i = #hunks, 1, -1 do
      if hunks[i].new_start < row then
        target = hunks[i].new_start
        count = count - 1
        if count == 0 then
          break
        end
      end
    end
    target = target or hunks[#hunks].new_start
  end
  neo.set_selections({ { cursor = { target, 0 } } })
end

function M.next_hunk(count)
  jump(1, count)
end

function M.prev_hunk(count)
  jump(-1, count)
end

local function apply_patch(buf, patch, reverse)
  local path = path_of(buf)
  local rel = path and rel_of(path)
  if not rel then
    neo.notify("gitsigns: not in a work tree", true)
    return false
  end
  local cmd = textutil.git("apply", "--cached", "--unidiff-zero")
  if reverse then
    cmd[#cmd + 1] = "--reverse"
  end
  cmd[#cmd + 1] = "-"
  local res = neo.system(cmd, { stdin = patch })
  if res.error or res.code ~= 0 then
    neo.notify("gitsigns: " .. (res.error or (res.stderr:match("[^\n]+") or "git apply failed")), true)
    return false
  end
  return true
end

function M.stage_hunk()
  local id, e = entry(0)
  local h = M.hunk_at(id, cursor_row())
  if not h then
    neo.notify("no hunk at cursor")
    return
  end
  local rel = rel_of(path_of(id) or "")
  if rel and apply_patch(id, neo.git_patch(rel, h), false) then
    e.index = nil
    M.scan(id)
  end
end

-- Unstage reverses the HEAD-to-index hunk covering the cursor row.
function M.unstage_hunk()
  local id, e = entry(0)
  local idx = index_lines(id, e)
  local head = git_show(id, "HEAD")
  if not idx or not head then
    neo.notify("gitsigns: no HEAD version", true)
    return
  end
  local row = cursor_row()
  local found
  for _, h in ipairs(neo.diff_hunks(head, idx)) do
    if covers(h, row) then
      found = h
      break
    end
  end
  if not found then
    neo.notify("no staged hunk at cursor")
    return
  end
  local rel = rel_of(path_of(id) or "")
  if rel and apply_patch(id, neo.git_patch(rel, found), true) then
    e.index = nil
    M.scan(id)
  end
end

function M.reset_hunk()
  local id = entry(0)
  local h = M.hunk_at(id, cursor_row())
  if not h then
    neo.notify("no hunk at cursor")
    return
  end
  local text = ""
  for _, line in ipairs(h.removed) do
    text = text .. line .. "\n"
  end
  neo.buf.edit(id, {
    {
      start_row = h.new_start,
      start_col = 0,
      end_row = h.new_start + h.new_count,
      end_col = 0,
      text = text,
    },
  })
end

function M.toggle_deleted()
  M.config.show_deleted = not M.config.show_deleted
  M.scan(0)
end

-- "5 secs ago", "1 hour ago", ... (gitsigns' relative time).
function M.relative_time(atime)
  local d = math.max(0, os.time() - atime)
  local function phrase(n, unit)
    return ("%d %s%s ago"):format(n, unit, n == 1 and "" or "s")
  end
  if d < 60 then
    return phrase(d, "sec")
  end
  local m = math.floor(d / 60)
  if m < 60 then
    return phrase(m, "min")
  end
  local h = math.floor(m / 60)
  if h < 24 then
    return phrase(h, "hour")
  end
  local dd = math.floor(h / 24)
  if dd < 30 then
    return phrase(dd, "day")
  end
  local mo = math.floor(dd / 30)
  if mo < 12 then
    return phrase(mo, "month")
  end
  return phrase(math.floor(mo / 12), "year")
end

local my_name_cache
local function my_name()
  if my_name_cache == nil then
    local res = neo.system(textutil.git("config", "user.name"))
    my_name_cache = (not res.error and res.code == 0) and res.stdout:match("^%s*(.-)%s*$") or false
  end
  return my_name_cache or nil
end

-- Paints the blame of the cursor's line now (against the file on disk,
-- `-w` like gitsigns' `ignore_whitespace`).
function M.show_blame(buf)
  local id, e = entry(buf)
  local cur = entry(0)
  if not e.blame or id ~= cur then
    return
  end
  local path = path_of(id)
  local rel = path and rel_of(path)
  neo.buf.clear_namespace(id, blame_ns())
  if not rel then
    return
  end
  local row = cursor_row()
  local range = ("-L%d,%d"):format(row + 1, row + 1)
  local res = neo.system(textutil.git("blame", "--no-textconv", "-w", "--line-porcelain", range, "--", rel))
  if res.error or res.code ~= 0 then
    return
  end
  local author, atime, summary = nil, nil, nil
  for line in (res.stdout .. "\n"):gmatch("(.-)\n") do
    if line:sub(1, 12) == "author-time " then
      atime = tonumber(line:sub(13))
    elseif line:sub(1, 7) == "author " then
      author = line:sub(8)
    elseif line:sub(1, 8) == "summary " then
      summary = line:sub(9)
    end
  end
  local text
  if res.stdout:match("^0+ ") then
    text = " Not Committed Yet"
  elseif author then
    local who = author == my_name() and "You" or author
    text = (" %s · %s · %s"):format(who, M.relative_time(atime or os.time()), summary or "")
  else
    return
  end
  local line = buffer_lines(id)[row + 1] or ""
  neo.buf.set_extmark(id, blame_ns(), row, #line, {
    end_row = row,
    end_col = #line,
    virt_text = { { text, "GitSignsCurrentLineBlame" } },
    virt_text_pos = "eol",
  })
end

-- Blame follows the cursor like gitsigns' current_line_blame: it clears
-- as soon as the cursor moves and reappears after a second at rest.
local function schedule_blame(buf)
  local id, e = entry(buf)
  if not e.blame then
    return
  end
  neo.buf.clear_namespace(id, blame_ns())
  if e.blame_job then
    pcall(neo.job_cancel, e.blame_job)
  end
  local row = cursor_row()
  e.blame_row = row
  e.blame_job = neo.job({ "sleep", "1" }, {}, function()
    local _, cur = entry(id)
    if cur.blame and cur.blame_row == row then
      M.show_blame(id)
    end
  end)
end

function M.blame()
  local id, e = entry(0)
  e.blame = not e.blame
  neo.buf.clear_namespace(id, blame_ns())
  if e.blame then
    M.show_blame(id)
  elseif e.blame_job then
    pcall(neo.job_cancel, e.blame_job)
    e.blame_job = nil
  end
end

-- Hunks as linewise textobject ranges (`{row, col, row, col}`, exclusive
-- end); pure deletions have no lines to select.
local function find_hunks()
  local out = {}
  for _, h in ipairs(M.hunks(0)) do
    if h.new_count > 0 then
      local r = { h.new_start, 0, h.new_start + h.new_count, 0 }
      out[#out + 1] = { a = r, i = r }
    end
  end
  return out
end

function M.setup_plugin()
  local to = require("neo.textobjects")
  to.add({ h = { find = find_hunks } })
  -- `textobjects.setup_keys` binds `] h`/`[ h` for `h` too (they are in
  -- its KEEP set, so the jump keys set here stand).
  neo.keys.normal["] h"] = function(count)
    M.next_hunk(count)
  end
  neo.keys.normal["[ h"] = function(count)
    M.prev_hunk(count)
  end
  local function key(k, fn, desc)
    neo.keys.normal[k] = { fn, desc = desc }
  end
  key("space g s", function()
    M.stage_hunk()
  end, "stage hunk")
  key("space g u", function()
    M.unstage_hunk()
  end, "unstage hunk")
  key("space g r", function()
    M.reset_hunk()
  end, "reset hunk")
  key("space g i", function()
    M.toggle_deleted()
  end, "toggle deleted preview")
  key("space g b", function()
    M.blame()
  end, "toggle blame")
  neo.on("BufOpen", function(ev)
    if ev.buf then
      M.scan(ev.buf)
    end
  end)
  neo.on("TextChanged", function(ev)
    if ev.buf then
      M.scan(ev.buf)
      schedule_blame(ev.buf)
    end
  end)
  neo.on("CursorMoved", function(ev)
    if ev.buf then
      local e = cache[ev.buf]
      if e and (e.index == nil or e.head == nil) then
        M.scan(ev.buf)
      end
      schedule_blame(ev.buf)
    end
  end)
  neo.on("GitChanged", function()
    local shown = {}
    for _, pane in ipairs(neo.win.list()) do
      local b = neo.win.buf(pane)
      if b then
        shown[b] = true
      end
    end
    for _, b in ipairs(neo.buffers()) do
      local e = cache[b.id]
      if e then
        e.index = nil
        e.head = nil
      end
      if shown[b.id] then
        M.scan(b.id)
      end
    end
  end)
end

return M
