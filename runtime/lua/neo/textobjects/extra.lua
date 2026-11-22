-- Extra objects, shipped unbound. Bind one to a letter of your choice:
--
--   local extra = require("neo.textobjects.extra")
--   require("neo.textobjects").add { i = extra.indent, l = extra.line }

local M = {}

local function blank(line)
  return line:match("^%s*$") ~= nil
end

local function indent_of(line)
  return #line:match("^%s*")
end

-- Per `ctx.window` (shared by the selections searched together): its
-- lines, and `line`'s regions.
local lines_cache = setmetatable({}, { __mode = "k" })
local line_cache = setmetatable({}, { __mode = "k" })

local function window_lines(ctx)
  local w = ctx.window
  if not lines_cache[w] then
    lines_cache[w] = ctx.lines(w.first_row, w.last_row)
  end
  return lines_cache[w]
end

-- `a`: the line text; `i`: without its leading whitespace.
M.line = {
  find = function(ctx)
    if line_cache[ctx.window] then
      return line_cache[ctx.window]
    end
    local first = ctx.window.first_row
    local out = {}
    for k, line in ipairs(window_lines(ctx)) do
      local row = first + k - 1
      out[k] = { a = { row, 0, row, #line }, i = { row, indent_of(line), row, #line } }
    end
    line_cache[ctx.window] = out
    return out
  end,
}

-- `a`: the whole buffer; `i`: without leading and trailing blank lines.
M.buffer = {
  find = function(ctx)
    local all = ctx.buffer_range
    local lines = ctx.lines(0, all[3] + 1)
    local top, bot = 1, #lines
    while top <= bot and blank(lines[top]) do
      top = top + 1
    end
    while bot >= top and blank(lines[bot]) do
      bot = bot - 1
    end
    local i = { 0, 0, 0, 0 }
    if top <= bot then
      i = { top - 1, 0, bot - 1, #lines[bot] }
    end
    return { { a = all, i = i } }
  end,
}

-- A number, with an optional sign and fraction; `i` is its integer digits.
M.number = { pattern = "%-?%d+%.?%d*", inner = "^%-?()%d+()" }

-- `i`: the rows around the reference row indented at least as much as it
-- (blank rows included, but not at the ends); `a` adds the nearest
-- less-indented line above and below, when present. A blank reference row
-- takes the indent of the next non-blank row (below, else above).
M.indent = {
  find = function(ctx)
    local first = ctx.window.first_row
    local lines = window_lines(ctx)
    local n = #lines
    local r = ctx.reference[1] - first + 1
    if r < 1 or r > n then
      return {}
    end
    local src = r
    while src <= n and blank(lines[src]) do
      src = src + 1
    end
    if src > n then
      src = r
      while src >= 1 and blank(lines[src]) do
        src = src - 1
      end
      if src < 1 then
        return {}
      end
    end
    local k = indent_of(lines[src])
    local function inside(row)
      return blank(lines[row]) or indent_of(lines[row]) >= k
    end
    local top, bot = r, r
    while top > 1 and inside(top - 1) do
      top = top - 1
    end
    while bot < n and inside(bot + 1) do
      bot = bot + 1
    end
    local itop, ibot = top, bot
    while blank(lines[itop]) do
      itop = itop + 1
    end
    while blank(lines[ibot]) do
      ibot = ibot - 1
    end
    local atop = top > 1 and top - 1 or itop
    local abot = bot < n and bot + 1 or ibot
    local function range(t, b)
      return { first + t - 1, 0, first + b - 1, #lines[b] }
    end
    return { { a = range(atop, abot), i = range(itop, ibot) } }
  end,
}

-- A function call without dots in the name (the built-in `f` allows them).
M.call = { pattern = "%f[%w_][%w_]+%b()", inner = "^.-%(().*()%)$" }

return M
