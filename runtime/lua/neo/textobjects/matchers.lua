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

local function query(def, ai, win, out)
  local caps = def.query[ai]
  if caps == nil then
    return
  end
  if type(caps) == "string" then
    caps = { caps }
  end
  local ms = neo.treesitter.matches("textobjects", win.first, win.last)
  if not ms then
    error(M.TIMEOUT, 0)
  end
  for _, m in ipairs(ms) do
    for _, name in ipairs(caps) do
      local r = win:region(m.captures[(name:gsub("^@", ""))])
      if r then
        out[#out + 1] = { [ai] = r }
      end
    end
  end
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

-- Adjacent occurrences of `delim` on the same line.
local function identical(delim, win, out)
  for k, line in ipairs(win.lines) do
    local base, prev, init = win.starts[k], nil, 1
    while true do
      local s, e = line:find(delim, init, true)
      if not s then
        break
      end
      if prev then
        out[#out + 1] = {
          a = { base + prev[1] - 1, base + e },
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
        identical(open, win, out)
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

local function find(def, win, ctx, out)
  local regions = def.find(ctx)
  if regions == nil then
    return
  end
  if type(regions) ~= "table" then
    error(string.format('textobject "%s": find must return a list of regions', ctx.id), 0)
  end
  for _, r in ipairs(regions) do
    local a = win:region(r.a)
    local i = a
    if r.i ~= nil then
      i = win:region(r.i)
    end
    if a or i then
      out[#out + 1] = { a = a, i = i }
    end
  end
end

-- The candidates of `def` in `win` for type `ai`.
function M.candidates(def, ai, win, ctx)
  local out = {}
  if def.query then
    query(def, ai, win, out)
  elseif def.pattern then
    pattern(def, win, ctx.input, out)
  elseif def.pair then
    pair(def, win, ctx.input, out)
  elseif def.find then
    find(def, win, ctx, out)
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
