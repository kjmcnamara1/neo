-- The search window and mini.ai's candidate ranking.
--
-- A candidate is `{ a = {s, e}?, i = {s, e}? }`, where `s`/`e` are 0-based
-- byte offsets into the window text (its lines joined with "\n"), with an
-- exclusive end.

local M = {}

local Window = {}
Window.__index = Window

-- The rows `[first, last)` of the focused buffer (or via `lines_fn`).
function M.window(first, last, lines_fn)
  local lines = (lines_fn or neo.lines)(first, last)
  local starts, off = {}, 0
  for k, line in ipairs(lines) do
    starts[k] = off
    off = off + #line + 1
  end
  -- `(last, 0)`: just past the final line's break.
  starts[#lines + 1] = off
  return setmetatable({
    first = first,
    last = first + #lines,
    lines = lines,
    starts = starts,
    text = table.concat(lines, "\n"),
  }, Window)
end

-- The offset of `(row, col)`, or nil outside the window.
function Window:offset(row, col)
  local k = row - self.first + 1
  local n = #self.lines
  if k < 1 or k > n + 1 or col < 0 then
    return nil
  end
  if k == n + 1 then
    return col == 0 and self.starts[k] or nil
  end
  return self.starts[k] + math.min(col, #self.lines[k])
end

-- The `{row, col}` of an offset.
function Window:pos(off)
  local starts = self.starts
  local lo, hi = 1, #starts
  while lo < hi do
    local mid = math.floor((lo + hi + 1) / 2)
    if starts[mid] <= off then
      lo = mid
    else
      hi = mid - 1
    end
  end
  return { self.first + lo - 1, off - starts[lo] }
end

-- A RANGE as a `{s, e}` region, or nil when it leaves the window.
function Window:region(range)
  if type(range) ~= "table" then
    return nil
  end
  local s = self:offset(range[1], range[2])
  local e = self:offset(range[3], range[4])
  if not s or not e or e < s then
    return nil
  end
  return { s, e }
end

-- Whether the byte at `off` continues a UTF-8 character (0x80-0xBF).
local function continues(text, off)
  local b = text:byte(off + 1)
  return b ~= nil and b >= 0x80 and b < 0xC0
end

-- Whether `off` is on a character boundary.
function Window:boundary(off)
  return not continues(self.text, off)
end

-- The start of the character before `off`.
function Window:prev_char(off)
  off = off - 1
  while off > 0 and continues(self.text, off) do
    off = off - 1
  end
  return off
end

-- The start of the character after the one at `off`. The line break after
-- the window's last line counts as one character.
function Window:next_char(off)
  off = off + 1
  while off < #self.text and continues(self.text, off) do
    off = off + 1
  end
  return off
end

function Window:range(region)
  local s, e = self:pos(region[1]), self:pos(region[2])
  return { s[1], s[2], e[1], e[2] }
end

M.methods = {
  cover = true,
  cover_or_next = true,
  cover_or_prev = true,
  cover_or_nearest = true,
  next = true,
  prev = true,
  nearest = true,
}

-- The best region of type `ai` for one step from `ref = {s, e}`. With
-- `point`, `ref` is a cursor (mini.ai's Normal mode), which a region equal
-- to it still covers.
local function pick_one(cands, ai, ref, method, point)
  local cover, nxt, prv
  for _, c in ipairs(cands) do
    local r = c[ai]
    if r then
      local s, e = r[1], r[2]
      local w = e - s
      if s <= ref[1] and e >= ref[2] and (point or not (s == ref[1] and e == ref[2])) then
        if not cover or w < cover[2] - cover[1] or (w == cover[2] - cover[1] and s < cover[1]) then
          cover = r
        end
      end
      if s >= ref[2] then
        if not nxt or s < nxt[1] or (s == nxt[1] and w < nxt[2] - nxt[1]) then
          nxt = r
        end
      end
      if e <= ref[1] then
        if not prv or e > prv[2] or (e == prv[2] and w < prv[2] - prv[1]) then
          prv = r
        end
      end
    end
  end
  local function nearest()
    if nxt and prv then
      return (ref[1] - prv[2] < nxt[1] - ref[2]) and prv or nxt
    end
    return nxt or prv
  end
  if method == "cover" then
    return cover
  elseif method == "next" then
    return nxt
  elseif method == "prev" then
    return prv
  elseif method == "nearest" then
    return nearest()
  elseif method == "cover_or_next" then
    return cover or nxt
  elseif method == "cover_or_prev" then
    return cover or prv
  elseif method == "cover_or_nearest" then
    return cover or nearest()
  end
  error(string.format('textobjects: unknown search method "%s"', tostring(method)), 0)
end

-- The `count`th region of type `ai` from `ref`: each step searches from the
-- previous result. Nil when a step finds nothing. `point` (the reference is
-- a cursor) applies to the first step only.
function M.pick(cands, ai, ref, method, count, point)
  local cur = ref
  for k = 1, count do
    cur = pick_one(cands, ai, cur, method, point and k == 1)
    if not cur then
      return nil
    end
  end
  return cur
end

return M
