-- Flash jumping, live as you type (flash.nvim's jump mode): each key
-- extends the pattern and redraws the matches at once, labelled with
-- `neo.flash.show`; a label key jumps, Enter jumps to the current (or
-- first) match, Backspace edits, Esc cancels. Labels are only given to
-- characters that cannot continue the pattern, so typing is never
-- mistaken for a label; the first match is current (`FlashCurrent`,
-- unlabelled: `label.current = false`, no autojump). Labels sit over
-- the character after their match. Extend mode extends. Every tiled and
-- docked pane of the window is searched (`neo.win.list()`), the focused
-- one first; a label in another pane focuses it.
--
--   local flash = require("neo.flash")
--   flash.jump()        -- `f`: exact text, backdrop on
--   flash.fuzzy()       -- `\`: subsequence match, backdrop off
--   flash.jump("word")  -- start from a given pattern
--   flash.treesitter()  -- `S`: label the syntax nodes around the cursor
--   flash.treesitter_search() -- `R`: search, then label each match's nodes
--
-- Node labels (rainbow, `FlashRainbow1..6` by depth) sit at both ends of
-- their node; the label key selects the node.

local M = {}

-- flash.nvim's default alphabet. Keep in step with `FLASH_LABELS` in
-- src/core/session.rs (the `/` search labels come from there).
local LABELS = "asdfghjklqwertyuiopzxcvbnmASDFGHJKLQWERTYUIOPZXCVBNM"

local function before(p, q)
  return p.row < q.row or (p.row == q.row and p.col < q.col)
end

-- The char before `p` (a byte position), for a forward selection's cursor.
local function prev_pos(lines, first_row, p)
  local function last_char_start(line, from)
    local j = from
    while j > 1 and line:byte(j) >= 128 and line:byte(j) < 192 do
      j = j - 1
    end
    return j - 1
  end
  local function line_at(r)
    return lines[r - first_row + 1] or neo.lines(r, r + 1)[1] or ""
  end
  if p.col > 0 then
    return { row = p.row, col = last_char_start(line_at(p.row), p.col) }
  elseif p.row > 0 then
    local prev = line_at(p.row - 1)
    if #prev > 0 then
      return { row = p.row - 1, col = last_char_start(prev, #prev) }
    end
  end
  return p
end

local function utf8_chars(s)
  local chars, i = {}, 1
  while i <= #s do
    local b = s:byte(i)
    local n = b < 128 and 1 or b < 224 and 2 or b < 240 and 3 or 4
    chars[#chars + 1] = s:sub(i, i + n - 1)
    i = i + n
  end
  return chars
end

local function plain_matches(lines, first_row, text, first_only, insensitive)
  local needle = insensitive and text:lower() or text
  local out = {}
  for i, line in ipairs(lines) do
    local hay = insensitive and line:lower() or line
    local init = 1
    while true do
      local a, b = hay:find(needle, init, true)
      if not a then
        break
      end
      out[#out + 1] = { row = first_row + i - 1, col = a - 1, end_col = b }
      if first_only then
        return out
      end
      init = a + 1
    end
  end
  return out
end

local function fuzzy_matches(lines, first_row, text, first_only, insensitive)
  local chars = utf8_chars(text)
  if insensitive then
    for i, c in ipairs(chars) do
      chars[i] = c:lower()
    end
  end
  local out = {}
  for i, line in ipairs(lines) do
    local hay = insensitive and line:lower() or line
    local init = 1
    while init <= #hay do
      local a, b = hay:find(chars[1], init, true)
      if not a then
        break
      end
      local last, ok = b, true
      for k = 2, #chars do
        local x, y = hay:find(chars[k], last + 1, true)
        if not x then
          ok = false
          break
        end
        last = y
      end
      if ok then
        out[#out + 1] = { row = first_row + i - 1, col = a - 1, end_col = last }
        if first_only then
          return out
        end
      end
      init = a + 1
    end
  end
  return out
end

-- Each pane to search with its visible lines: the focused pane first.
local function visible_panes(multi)
  local out = {}
  for i, pane in ipairs(neo.win.list()) do
    if i > 1 and not multi then
      break
    end
    local vis = neo.win.visible_rows(pane)
    out[#out + 1] = {
      pane = pane,
      first_row = vis[1],
      lines = neo.buf.lines(neo.win.buf(pane), vis[1], vis[2]),
    }
  end
  return out
end

local function run(opts)
  opts = opts or {}
  local matcher = opts.fuzzy and fuzzy_matches or plain_matches
  -- `ignorecase` / `smartcase` options (both on by default: smart-case).
  local ignorecase = neo.o.ignorecase
  local smartcase = neo.o.smartcase
  local function insensitive(pattern)
    return ignorecase and (not smartcase or pattern == pattern:lower())
  end
  local panes = visible_panes(opts.multi_window ~= false)
  local focus = panes[1].pane
  local first_row, lines = panes[1].first_row, panes[1].lines
  local sels = neo.selections()
  local sel = sels[sels.primary]
  local head = { row = sel.head[1], col = sel.head[2] }
  local anchor = { row = sel.anchor[1], col = sel.anchor[2] }
  -- A forward selection's cursor sits on the char before its head.
  local cur = before(anchor, head) and prev_pos(lines, first_row, head) or head
  local chars = opts.pattern and utf8_chars(opts.pattern) or {}
  local matches = {}

  local function goto_match(m)
    neo.flash.clear()
    neo.notify("")
    if m.pane ~= focus then
      neo.win.focus(m.pane)
    end
    if m.node then
      neo.set_selections({ { anchor = { m.node[1], m.node[2] }, head = { m.node[3], m.node[4] } } })
    else
      neo.set_selections({ { cursor = { m.row, m.col } } })
    end
  end

  local function refresh()
    local pattern = table.concat(chars)
    matches = {}
    if pattern == "" then
      neo.flash.clear()
    else
      local ins = insensitive(pattern)
      matches = matcher(lines, first_row, pattern, false, ins)
      for _, m in ipairs(matches) do
        m.pane = focus
        m.current = m.row == cur.row and m.col <= cur.col and cur.col < m.end_col
      end
      -- Nearest matches first regardless of direction (before or after cursor).
      local function dist(m)
        return math.abs(m.row - cur.row), math.abs(m.col - cur.col)
      end
      table.sort(matches, function(x, y)
        local xdr, xdc = dist(x)
        local ydr, ydc = dist(y)
        if xdr ~= ydr then
          return xdr < ydr
        end
        if xdc ~= ydc then
          return xdc < ydc
        end
        return before(x, y)
      end)
      -- Then the other panes', top to bottom.
      for i = 2, #panes do
        local p = panes[i]
        for _, m in ipairs(matcher(p.lines, p.first_row, pattern, false, ins)) do
          m.pane = p.pane
          matches[#matches + 1] = m
        end
      end
      -- With no match at the cursor, the first (nearest) is current.
      local has_current = false
      for _, m in ipairs(matches) do
        if m.current then
          has_current = true
          break
        end
      end
      if not has_current and matches[1] and not opts.nodes then
        matches[1].current = true
      end
      if opts.nodes then
        matches = M.node_matches(matches, focus)
      end
      local li = 1
      local function next_label()
        while li <= #LABELS do
          local c = LABELS:sub(li, li)
          li = li + 1
          local continues = false
          for _, p in ipairs(panes) do
            if #matcher(p.lines, p.first_row, pattern .. c, true, ins) > 0 then
              continues = true
              break
            end
          end
          if not continues then
            return c
          end
        end
      end
      local prev
      for _, m in ipairs(matches) do
        if m.current then
          m.label = nil
        elseif m.node and prev and prev.node == m.node then
          m.label = prev.label -- a node's end shares its start's label
        else
          m.label = next_label()
        end
        prev = m
      end
      if #matches > 0 then
        neo.flash.show(matches, opts.backdrop)
      else
        neo.flash.clear()
      end
    end
    neo.notify("⚡" .. (pattern ~= "" and " " .. pattern or ""))
  end

  local step
  step = function()
    neo.getkey(function(key)
      if key == "esc" then
        neo.flash.clear()
        neo.notify("")
        return
      end
      if key == "backspace" then
        chars[#chars] = nil
        refresh()
        step()
        return
      end
      if key == "enter" then
        if #chars == 0 then
          step()
          return
        end
        for _, m in ipairs(matches) do
          if m.current then
            goto_match(m)
            return
          end
        end
        if matches[1] then
          goto_match(matches[1])
        else
          step()
        end
        return
      end
      local ch = key == "space" and " " or key
      if #ch ~= 1 and ch:byte(1) < 128 then
        step()
        return
      end
      for _, m in ipairs(matches) do
        if m.label == ch then
          goto_match(m)
          return
        end
      end
      chars[#chars + 1] = ch
      refresh()
      step()
    end)
  end

  refresh()
  step()
end

function M.jump(pattern)
  if type(pattern) == "table" then
    run(pattern)
  else
    run({ pattern = pattern, backdrop = true })
  end
end

function M.fuzzy()
  run({ fuzzy = true, backdrop = false })
end

-- Zero-width matches at both ends of each syntax node around each
-- position in `at` (`{ row, col }` entries) of the focused pane, inner
-- nodes first, each node once; `m.node` is its range.
function M.node_matches(at, pane)
  local out, seen = {}, {}
  for _, p in ipairs(at) do
    for depth, n in ipairs(neo.treesitter.ancestors(p.row, p.col)) do
      local key = table.concat(n, ",")
      if not seen[key] then
        seen[key] = true
        local rainbow = depth - 1
        out[#out + 1] = { pane = pane, row = n[1], col = n[2], end_col = n[2], node = n, rainbow = rainbow }
        out[#out + 1] = { pane = pane, row = n[3], col = n[4], end_col = n[4], node = n, rainbow = rainbow }
      end
    end
  end
  return out
end

-- flash.nvim's treesitter mode: label every node around the cursor.
function M.treesitter()
  local sels = neo.selections()
  local sel = sels[sels.primary]
  -- The selection's start: a point cursor's head is past its char.
  local a, h = sel.anchor, sel.head
  local at = (a[1] < h[1] or (a[1] == h[1] and a[2] < h[2])) and a or h
  local matches = M.node_matches({ { row = at[1], col = at[2] } }, neo.win.list()[1])
  if #matches == 0 then
    neo.notify("flash: no syntax tree here")
    return
  end
  local li = 0
  for i, m in ipairs(matches) do
    if i % 2 == 1 then
      li = li + 1
    end
    m.label = LABELS:sub(li, li)
  end
  neo.flash.show(matches, false)
  neo.getkey(function(key)
    neo.flash.clear()
    for _, m in ipairs(matches) do
      if m.label == key then
        neo.set_selections({ { anchor = { m.node[1], m.node[2] }, head = { m.node[3], m.node[4] } } })
        return
      end
    end
  end)
end

-- Label the first char of each visible line of the focused pane; a label
-- puts the cursor there (snacks.picker's list `flash`).
function M.lines()
  local pane = neo.win.list()[1]
  local vis = neo.win.visible_rows(pane)
  local matches = {}
  for row = vis[1], vis[2] - 1 do
    local label = LABELS:sub(#matches + 1, #matches + 1)
    if label == "" then
      break
    end
    matches[#matches + 1] = { pane = pane, row = row, col = 0, end_col = 0, label = label }
  end
  if #matches == 0 then
    return
  end
  neo.flash.show(matches, false)
  neo.getkey(function(key)
    neo.flash.clear()
    for _, m in ipairs(matches) do
      if m.label == key then
        neo.set_selections({ { cursor = { m.row, 0 } } })
        return
      end
    end
  end)
end

-- flash.nvim's treesitter search: type text as for `jump`; every node
-- around each visible match is labelled.
function M.treesitter_search()
  run({ backdrop = true, nodes = true, multi_window = false })
end

return M
