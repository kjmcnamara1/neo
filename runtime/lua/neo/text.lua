-- Position helpers shared by the editing plugins. Positions are
-- `{ row, col }`: 0-based row, 0-based byte column.

local M = {}

function M.before(p, q)
  return p[1] < q[1] or (p[1] == q[1] and p[2] < q[2])
end

-- Each selection as `{ lo, hi }`, `hi` exclusive.
function M.ranges()
  local out = {}
  for _, s in ipairs(neo.selections()) do
    local lo, hi = s.anchor, s.head
    if M.before(hi, lo) then
      lo, hi = hi, lo
    end
    out[#out + 1] = { lo, hi }
  end
  return out
end

-- The cursor of selection `s`: the char its head covers (a forward
-- selection's head is its exclusive end).
function M.cursor(s)
  local h = s.head
  if not M.before(s.anchor, h) then
    return { h[1], h[2] }
  end
  if h[2] == 0 then
    local row = math.max(0, h[1] - 1)
    return { row, #(neo.lines(row, row + 1)[1] or "") }
  end
  local line = neo.lines(h[1], h[1] + 1)[1] or ""
  local col = h[2] - 1
  -- Back over UTF-8 continuation bytes.
  while col > 0 and line:byte(col + 1) and line:byte(col + 1) >= 0x80 and line:byte(col + 1) < 0xC0 do
    col = col - 1
  end
  return { h[1], col }
end

-- The text between positions `lo` and `hi`, lines joined with "\n".
function M.between(lo, hi)
  local lines = neo.lines(lo[1], hi[1] + 1)
  if lo[1] == hi[1] then
    return (lines[1] or ""):sub(lo[2] + 1, hi[2])
  end
  lines[1] = lines[1]:sub(lo[2] + 1)
  lines[#lines] = (lines[#lines] or ""):sub(1, hi[2])
  return table.concat(lines, "\n")
end

-- The position text `s` ends at when written from `p`.
function M.advance(p, s)
  local rows = select(2, s:gsub("\n", ""))
  local tail = s:match("[^\n]*$")
  return { p[1] + rows, rows > 0 and #tail or p[2] + #tail }
end

-- `git -C <cwd> ...args` for `neo.system`. A repo's own config must not run
-- commands: `core.fsmonitor` is off (diff-like callers add `--no-textconv`).
function M.git(...)
  return { "git", "-c", "core.fsmonitor=false", "-C", neo.cwd(), ... }
end

return M
