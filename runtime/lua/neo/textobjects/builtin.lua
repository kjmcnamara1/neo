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
  local win = engine.window(ctx.window.first_row, ctx.window.last_row)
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
  -- A terminal prompt / command (`a`: prompt + command, `i`: command).
  p = {
    find = function(ctx)
      local out = {}
      for _, z in ipairs(neo.terminal.zones(ctx.window.first_row, ctx.window.last_row)) do
        out[#out + 1] = { a = z.prompt, i = z.command or z.prompt }
      end
      return out
    end,
  },
  -- A terminal command's output (`a`: full output lines, `i`: trimmed output).
  o = {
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
