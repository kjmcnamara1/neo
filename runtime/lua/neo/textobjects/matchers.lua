-- Turns a definition into candidates for a search window (see engine.lua).

local M = {}

-- Raised when the tree-sitter query runs out of time.
M.TIMEOUT = setmetatable({}, {
  __tostring = function()
    return "textobject search timed out"
  end,
})

local function escape(s)
  return (s:gsub("%p", "%%%0"))
end

-- `%1`... replaced by the `input` answers, escaped for patterns or literal.
local function subst(s, input, for_pattern)
  if not input then
    return s
  end
  return (s:gsub("%%(%d)", function(n)
    local v = input[tonumber(n)] or ""
    return for_pattern and escape(v) or v
  end))
end

-- Calls `fn(s, e)` (1-based, inclusive) for a match of `pat` at every start.
function M.each_match(text, pat, fn)
  local init = 1
  while init <= #text + 1 do
    local s, e = text:find(pat, init)
    if not s then
      return
    end
    fn(s, e)
    init = s + 1
  end
end

-- The `query` matches of rows `[first, last)` as raw regions
-- `{ [ai] = RANGE }` (RANGE: `{start_row, start_col, end_row, end_col}`).
function M.query(def, ai, first, last)
  local out = {}
  local caps = def.query[ai]
  if caps == nil then
    return out
  end
  if type(caps) == "string" then
    caps = { caps }
  end
  local ms = neo.treesitter.matches("textobjects", first, last)
  if not ms then
    error(M.TIMEOUT, 0)
  end
  for _, m in ipairs(ms) do
    for _, name in ipairs(caps) do
      local r = m.captures[(name:gsub("^@", ""))]
      if r then
        out[#out + 1] = { [ai] = r }
      end
    end
  end
  return out
end

local function pattern(def, win, input, out)
  local pats = type(def.pattern) == "table" and def.pattern or { def.pattern }
  for _, pat in ipairs(pats) do
    M.each_match(win.text, subst(pat, input, true), function(s, e)
      local c = { a = { s - 1, e } }
      if def.inner then
        local p1, p2 = win.text:sub(s, e):match(def.inner)
        if type(p1) == "number" and type(p2) == "number" then
          c.i = { s - 2 + p1, s - 2 + p2 }
        end
      else
        c.i = c.a
      end
      out[#out + 1] = c
    end)
  end
end

-- Adjacent occurrences of `delim` on the same line; `trailing` leaves the
-- first one out of `a`.
local function identical(delim, win, out, trailing)
  for k, line in ipairs(win.lines) do
    local base, prev, init = win.starts[k], nil, 1
    while true do
      local s, e = line:find(delim, init, true)
      if not s then
        break
      end
      if prev then
        out[#out + 1] = {
          a = { base + (trailing and prev[2] or prev[1] - 1), base + e },
          i = { base + prev[2], base + s - 1 },
        }
      end
      prev, init = { s, e }, e + 1
    end
  end
end

local function pair(def, win, input, out)
  local list = type(def.pair[1]) == "table" and def.pair or { def.pair }
  for _, p in ipairs(list) do
    local open, close = subst(p[1], input), subst(p[2], input)
    if open ~= "" and close ~= "" then
      if open == close then
        identical(open, win, out, def.trailing)
      else
        local pat = (#open == 1 and #close == 1) and ("%b" .. open .. close)
          or (escape(open) .. ".-" .. escape(close))
        M.each_match(win.text, pat, function(s, e)
          out[#out + 1] = { a = { s - 1, e }, i = { s - 1 + #open, e - #close } }
        end)
      end
    end
  end
end

-- The regions `find` returns for `ctx`, raw (a missing `i` equals `a`).
-- `seen` maps a list `find` returned before to its result, so a `find`
-- that returns one cached list for several selections yields the same
-- table each time.
function M.find(def, ctx, seen)
  local regions = def.find(ctx)
  if regions == nil then
    return {}
  end
  if type(regions) ~= "table" then
    error(string.format('textobject "%s": find must return a list of regions', ctx.id), 0)
  end
  if seen[regions] then
    return seen[regions]
  end
  local out = {}
  seen[regions] = out
  for _, r in ipairs(regions) do
    local i = r.a
    if r.i ~= nil then
      i = r.i
    end
    out[#out + 1] = { a = r.a, i = i }
  end
  return out
end

-- Rows `[first, last)` grown to cover every RANGE in `raw`, within
-- `[0, line_count]`.
function M.extent(raw, first, last, line_count)
  for _, c in ipairs(raw) do
    for _, k in ipairs({ "a", "i" }) do
      local r = c[k]
      if type(r) == "table" and type(r[1]) == "number" and type(r[3]) == "number" then
        first = math.max(0, math.min(first, r[1]))
        last = math.min(line_count, math.max(last, r[3] + 1))
      end
    end
  end
  return first, last
end

-- The candidates in `win` for type `ai`: from `raw` regions (`query` and
-- `find`, see above) when given, else from `def`'s `pattern`/`pair` over
-- the window's text.
function M.candidates(def, ai, win, input, raw)
  local out = {}
  if raw then
    for _, r in ipairs(raw) do
      local a, i = win:region(r.a), win:region(r.i)
      if a or i then
        out[#out + 1] = { a = a, i = i }
      end
    end
  elseif def.pattern then
    pattern(def, win, input, out)
  elseif def.pair then
    pair(def, win, input, out)
  end
  -- A byte-wise match (`.`, `%p`, ...) can start or end inside a multibyte
  -- character: drop such regions, which can't become selections.
  local kept = {}
  for _, c in ipairs(out) do
    for _, k in ipairs({ "a", "i" }) do
      local r = c[k]
      if r and not (win:boundary(r[1]) and win:boundary(r[2])) then
        c[k] = nil
      end
    end
    if c.a or c.i then
      kept[#kept + 1] = c
    end
  end
  return kept
end

return M
