-- The built-in objects (mini.ai's defaults), added when neo.textobjects
-- loads. An undefined punctuation or whitespace id falls back to
-- `pair = {id, id}` (see init.lua).

local engine = require("neo.textobjects.engine")
local matchers = require("neo.textobjects.matchers")

local OPEN = { ["("] = ")", ["["] = "]", ["{"] = "}" }
local CLOSE = { [")"] = true, ["]"] = true, ["}"] = true }
local QUOTE = { ['"'] = true, ["'"] = true, ["`"] = true }

-- The offset (0-based) just past the quote closing the one at 0-based `q`
-- in `text`, before `limit`; nil when it isn't closed.
local function skip_quote(text, q, limit)
  local quote = text:sub(q + 1, q + 1)
  local k = q + 1
  while k < limit do
    local ch = text:sub(k + 1, k + 1)
    if ch == "\\" then
      k = k + 2
    elseif ch == quote then
      return k + 1
    else
      k = k + 1
    end
  end
  return nil
end

-- The pieces `{s, e}` (0-based offsets, exclusive end) of `text[s0, e0)`
-- split at top-level commas, skipping nested brackets and quoted strings.
local function split_args(text, s0, e0)
  local pieces, depth, start, k = {}, 0, s0, s0
  while k < e0 do
    local ch = text:sub(k + 1, k + 1)
    if QUOTE[ch] then
      k = skip_quote(text, k, e0) or (k + 1)
    else
      if OPEN[ch] then
        depth = depth + 1
      elseif CLOSE[ch] then
        depth = math.max(0, depth - 1)
      elseif ch == "," and depth == 0 then
        pieces[#pieces + 1] = { start, k }
        start = k + 1
      end
      k = k + 1
    end
  end
  pieces[#pieces + 1] = { start, e0 }
  return pieces
end

local function is_space(text, k)
  return text:sub(k + 1, k + 1):match("^%s$") ~= nil
end

-- `{s, e}` without surrounding whitespace (empty at `s` when all space).
local function trim(text, s, e)
  while s < e and is_space(text, s) do
    s = s + 1
  end
  while e > s and is_space(text, e - 1) do
    e = e - 1
  end
  return s, e
end

-- Results of `argument` by `ctx.window`, which the engine shares between
-- the selections it searches together, so the window is split once.
local cache = setmetatable({}, { __mode = "k" })

-- Argument: each top-level comma-separated piece of every bracket pair.
local function argument(ctx)
  if cache[ctx.window] then
    return cache[ctx.window]
  end
  local win = engine.window(ctx.window.first_row, ctx.window.last_row, ctx.lines)
  local text, out = win.text, {}
  for open, close in pairs(OPEN) do
    matchers.each_match(text, "%b" .. open .. close, function(s, e)
      -- 1-based inclusive `s..e`: the inside is offsets `[s, e - 1)`.
      local pieces = split_args(text, s, e - 1)
      local n = #pieces
      for k, p in ipairs(pieces) do
        local is, ie = trim(text, p[1], p[2])
        local as, ae = is, ie
        if n > 1 and k < n then
          -- The following comma and the whitespace after it.
          ae = p[2] + 1
          while ae < e - 1 and is_space(text, ae) do
            ae = ae + 1
          end
        elseif n > 1 then
          -- The preceding comma and the whitespace before `i`.
          as = p[1] - 1
        end
        out[#out + 1] = { a = win:range({ as, ae }), i = win:range({ is, ie }) }
      end
    end)
  end
  cache[ctx.window] = out
  return out
end

-- The camelCase / snake_case parts of each word in the window (`a` adds
-- the `_`s after the part, or before it when none follow).
local function subwords(ctx)
  local out, first = {}, ctx.window.first_row
  for k, line in ipairs(ctx.lines(first, ctx.window.last_row)) do
    local row = first + k - 1
    for ws, word in line:gmatch("()([%w_]+)") do
      local p = 1
      while p <= #word do
        local s, e = word:find("^_+", p)
        if not s then
          s = p
          local up = word:match("^%u+", p)
          if up and #up > 1 and word:sub(p + #up, p + #up):match("%l") then
            e = p + #up - 2 -- "HTTPServer": the acronym stops before "Server"
          else
            e = p + #(up or "") - 1 + #word:match("^[%l%d]*", p + #(up or ""))
          end
          local as, ae = s, e
          local trail = word:match("^_+", e + 1)
          if trail then
            ae = e + #trail
          else
            local lead = word:sub(1, s - 1):match("_+$")
            as = s - #(lead or "")
          end
          local col = ws - 2 -- word index 1 is line col ws - 1 (0-based)
          out[#out + 1] = {
            a = { row, col + as, row, col + ae + 1 },
            i = { row, col + s, row, col + e + 1 },
          }
        end
        p = e + 1
      end
    end
  end
  return out
end

local function blank(line)
  return not line:find("%S")
end

-- Runs of non-blank (or blank) lines as whole lines; a paragraph's `a`
-- adds the blank lines after it, or before it at the end.
local function paragraphs(ctx)
  local first, last_row = ctx.window.first_row, ctx.buffer_range[3]
  local lines = ctx.lines(first, ctx.window.last_row)
  local runs, k = {}, 1
  while k <= #lines do
    local j = k
    while j < #lines and blank(lines[j + 1]) == blank(lines[k]) do
      j = j + 1
    end
    runs[#runs + 1] = { k, j, blank(lines[k]) }
    k = j + 1
  end
  local function range(t, b)
    local row = first + b - 1
    if row < last_row then
      return { first + t - 1, 0, row + 1, 0 }
    end
    return { first + t - 1, 0, row, #lines[b] }
  end
  local out = {}
  for n, r in ipairs(runs) do
    local t, b = r[1], r[2]
    if not r[3] and runs[n + 1] then
      b = runs[n + 1][2]
    elseif not r[3] and runs[n - 1] then
      t = runs[n - 1][1]
    end
    -- Blank runs count only under the cursor, so `] p` skips them.
    local row = ctx.reference[1] - first + 1
    if not r[3] or (row >= r[1] and row <= r[2]) then
      out[#out + 1] = { a = range(t, b), i = range(r[1], r[2]) }
    end
  end
  return out
end

local defs = {
  b = { pair = { { "(", ")" }, { "[", "]" }, { "{", "}" } } },
  q = { pair = { { '"', '"' }, { "'", "'" }, { "`", "`" } } },
  ["?"] = { input = { "Left edge: ", "Right edge: " }, pair = { "%1", "%2" } },
  t = { pattern = "<([%p%w]-)%f[^<%w][^<>]->.-</%1>", inner = "^<.->().*()</[^/]->$" },
  f = { pattern = "%f[%w_%.][%w_%.]+%b()", inner = "^.-%(().*()%)$" },
  a = { find = argument },
  -- A language server diagnostic.
  d = {
    find = function(ctx)
      local out = {}
      for _, d in ipairs(neo.diagnostics(ctx.window.first_row, ctx.window.last_row)) do
        out[#out + 1] = { a = d.range }
      end
      return out
    end,
  },
  w = { find = subwords },
  -- A paragraph (`a` adds trailing blank lines, or leading ones at EOF).
  p = { find = paragraphs },
  -- A terminal prompt / command (`a`: prompt + command; `i`: command).
  -- On an editable command line, keep `a` and `i` inside the command
  -- (or prompt when empty) so selections never cross editable_start.
  P = {
    terminal_zones = true,
    find = function(ctx)
      local out = {}
      for _, z in ipairs(neo.terminal.zones(ctx.window.first_row, ctx.window.last_row)) do
        if z.editable then
          local c = z.command
          local has_cmd = c and (c[1] < c[3] or c[2] < c[4])
          local r = has_cmd and c or z.prompt
          out[#out + 1] = { a = r, i = r }
        else
          out[#out + 1] = { a = z.prompt, i = z.command or z.prompt }
        end
      end
      return out
    end,
  },
  -- A terminal command's output (`a`: full output lines, `i`: trimmed output).
  O = {
    terminal_zones = true,
    find = function(ctx)
      local out = {}
      for _, z in ipairs(neo.terminal.zones(ctx.window.first_row, ctx.window.last_row)) do
        if z.output then
          out[#out + 1] = { a = z.output_outer or z.output, i = z.output }
        end
      end
      return out
    end,
  },
}

for open, close in pairs({ ["("] = ")", ["["] = "]", ["{"] = "}", ["<"] = ">" }) do
  defs[close] = { pair = { open, close } }
  defs[open] = { pattern = "%b" .. open .. close, inner = "^.%s*().-()%s*.$" }
end

for q in pairs(QUOTE) do
  defs[q] = { pair = { q, q } }
end

return defs
