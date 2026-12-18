-- dial.nvim-style increment/decrement (keyed in plugin/editing.lua):
-- `ctrl-a`/`ctrl-x` change the thing at or after each cursor on its line;
-- `g ctrl-a`/`g ctrl-x` change the k-th cursor's thing k times as much.
--
-- An augend is `function(line, ctx)` returning matches `{ s, e, step }`:
-- 1-based inclusive byte columns and `step(delta, col)` giving the new
-- text (`col` is the cursor's 1-based column, or nil when it is outside
-- the match). Add your own to `require("neo.dial").augends`.

local text = require("neo.text")

local M = {}

local function word(c)
  return c ~= "" and c:match("[%w_]") ~= nil
end

-- Every `pattern` match in `line` whose neighbours pass `ok_before` /
-- `ok_after` (functions of the char next to it, "" at the line's edges).
local function scan(line, pattern, ok_before, ok_after)
  local out, init = {}, 1
  while true do
    local s, e = line:find(pattern, init)
    if not s then
      return out
    end
    if ok_before(line:sub(s - 1, s - 1)) and ok_after(line:sub(e + 1, e + 1)) then
      out[#out + 1] = { s, e }
    end
    init = s + 1
  end
end

local function not_word(c)
  return not word(c)
end

local function any()
  return true
end

-- A cycle through `words`; `is_word` requires word boundaries.
local function constant(words, is_word)
  local edge = is_word and not_word or any
  return function(line)
    local out = {}
    for k, w in ipairs(words) do
      local pat = w:gsub("%p", "%%%0")
      for _, m in ipairs(scan(line, pat, edge, edge)) do
        out[#out + 1] = {
          m[1],
          m[2],
          function(delta)
            return words[(k - 1 + delta) % #words + 1]
          end,
        }
      end
    end
    return out
  end
end

local function digit_free(c)
  return not c:match("[%w_]")
end

local function decimal(line)
  local out = {}
  for _, m in ipairs(scan(line, "%d+", digit_free, digit_free)) do
    local digits = line:sub(m[1], m[2])
    local n = tonumber(digits)
    out[#out + 1] = {
      m[1],
      m[2],
      function(delta)
        -- Past 15 digits a double is inexact: leave the number alone.
        if #digits > 15 then
          return digits
        end
        return tostring(math.max(0, n + delta))
      end,
    }
  end
  return out
end

local function hex(line)
  local out = {}
  for _, m in ipairs(scan(line, "0[xX]%x+", not_word, not_word)) do
    local digits = line:sub(m[1] + 2, m[2])
    local upper = digits:match("%u") ~= nil
    out[#out + 1] = {
      m[1],
      m[2],
      function(delta)
        -- Past 13 hex digits a double is inexact: leave the number alone.
        if #digits > 13 then
          return line:sub(m[1], m[2])
        end
        local n = math.max(0, tonumber(digits, 16) + delta)
        local s = string.format(upper and "%X" or "%x", n)
        return line:sub(m[1], m[1] + 1) .. string.rep("0", #digits - #s) .. s
      end,
    }
  end
  return out
end

-- The field (1-based) of `fields` (`{ s, e }` pairs relative to the match
-- start) under `col`, else `default`.
local function field_at(fields, col, default)
  for k, f in ipairs(fields) do
    if col and col >= f[1] and col <= f[2] then
      return k
    end
  end
  return default
end

local function no_slash_digit(c)
  return not c:match("[%w_/:]")
end

-- A date or time in `fmt` ("%Y/%m/%d", "%m/%d" or "%H:%M").
local function datetime(fmt)
  local pattern = fmt:gsub("%%(%a)", function(k)
    return k == "Y" and "%d%d%d%d" or "%d%d"
  end)
  local keys = {}
  for k in fmt:gmatch("%%(%a)") do
    keys[#keys + 1] = k
  end
  return function(line)
    local out = {}
    for _, m in ipairs(scan(line, pattern, no_slash_digit, no_slash_digit)) do
      local text = line:sub(m[1], m[2])
      local vals, fields, pos = {}, {}, 1
      for num in text:gmatch("%d+") do
        local s = text:find(num, pos, true)
        fields[#fields + 1] = { m[1] + s - 1, m[1] + s + #num - 2 }
        vals[keys[#fields]] = tonumber(num)
        pos = s + #num
      end
      local valid = (not vals.m or (vals.m >= 1 and vals.m <= 12))
        and (not vals.d or (vals.d >= 1 and vals.d <= 31))
        and (not vals.H or vals.H < 24)
        and (not vals.M or vals.M < 60)
      if valid then
        out[#out + 1] = {
          m[1],
          m[2],
          function(delta, col)
            local k = keys[field_at(fields, col, #keys)]
            if vals.H then
              local mins = vals.H * 60 + vals.M + delta * (k == "H" and 60 or 1)
              mins = mins % 1440
              return string.format("%02d:%02d", math.floor(mins / 60), mins % 60)
            end
            local t = { year = vals.Y or os.date("*t").year, month = vals.m, day = vals.d, hour = 12 }
            if k == "Y" then
              t.year = t.year + delta
            elseif k == "m" then
              t.month = t.month + delta
            else
              t.day = t.day + delta
            end
            local date = os.date("*t", os.time(t))
            if vals.Y then
              return string.format("%04d/%02d/%02d", date.year, date.month, date.day)
            end
            return string.format("%02d/%02d", date.month, date.day)
          end,
        }
      end
    end
    return out
  end
end

local function semver(line)
  local out = {}
  for _, m in ipairs(scan(line, "%d+%.%d+%.%d+", function(c)
    return not c:match("[%d.]")
  end, function(c)
    return not c:match("[%w_.]")
  end)) do
    local text = line:sub(m[1], m[2])
    local parts, fields, pos = {}, {}, 1
    for num in text:gmatch("%d+") do
      local s = text:find(num, pos, true)
      fields[#fields + 1] = { m[1] + s - 1, m[1] + s + #num - 2 }
      parts[#parts + 1] = tonumber(num)
      pos = s + #num
    end
    out[#out + 1] = {
      m[1],
      m[2],
      function(delta, col)
        local k = field_at(fields, col, 3)
        parts[k] = math.max(0, parts[k] + delta)
        if delta > 0 then
          for j = k + 1, 3 do
            parts[j] = 0
          end
        end
        return table.concat(parts, ".")
      end,
    }
  end
  return out
end

local function hexcolor(line)
  local out = {}
  for _, m in ipairs(scan(line, "#%x%x%x%x%x%x", any, not_word)) do
    local fields = {}
    for k = 0, 2 do
      fields[k + 1] = { m[1] + 1 + 2 * k, m[1] + 2 + 2 * k }
    end
    out[#out + 1] = {
      m[1],
      m[2],
      function(delta, col)
        local only = field_at(fields, col, nil)
        local s = "#"
        for k, f in ipairs(fields) do
          local v = tonumber(line:sub(f[1], f[2]), 16)
          if not only or only == k then
            v = math.min(255, math.max(0, v + delta))
          end
          s = s .. string.format("%02X", v)
        end
        return s
      end,
    }
  end
  return out
end

local function markdown_header(line)
  if neo.bo.filetype ~= "markdown" then
    return {}
  end
  local hashes = line:match("^(#+)%s")
  if not hashes or #hashes > 6 then
    return {}
  end
  return {
    {
      1,
      #hashes,
      function(delta)
        return string.rep("#", math.min(6, math.max(1, #hashes + delta)))
      end,
    },
  }
end

M.case_types = { "snake_case", "camelCase", "PascalCase", "kebab-case", "SCREAMING_SNAKE_CASE" }

-- The words of identifier `id` and its case type, or nil.
local function split_case(id)
  local parts = {}
  if id:find("_") then
    for p in id:gmatch("[^_]+") do
      parts[#parts + 1] = p:lower()
    end
    if #parts < 2 or id:match("^_") or id:match("_$") or id:find("__") then
      return nil
    end
    if id == id:upper() and id:match("%u") then
      return parts, "SCREAMING_SNAKE_CASE"
    end
    return id == id:lower() and parts or nil, "snake_case"
  elseif id:find("-") then
    for p in id:gmatch("[^-]+") do
      parts[#parts + 1] = p
    end
    if #parts < 2 or id ~= id:lower() or id:find("%-%A") or not id:match("^%a") then
      return nil
    end
    return parts, "kebab-case"
  end
  for p in id:gmatch("%u?[%l%d]+") do
    parts[#parts + 1] = p:lower()
  end
  if #parts < 2 or table.concat(parts) ~= id:lower() then
    return nil
  end
  return parts, id:match("^%l") and "camelCase" or "PascalCase"
end

local function join_case(parts, kind)
  local function cap(p)
    return p:sub(1, 1):upper() .. p:sub(2)
  end
  if kind == "snake_case" then
    return table.concat(parts, "_")
  elseif kind == "kebab-case" then
    return table.concat(parts, "-")
  elseif kind == "SCREAMING_SNAKE_CASE" then
    return table.concat(parts, "_"):upper()
  end
  local out = {}
  for k, p in ipairs(parts) do
    out[k] = (k == 1 and kind == "camelCase") and p or cap(p)
  end
  return table.concat(out)
end

local function case(line)
  local out = {}
  for _, m in ipairs(scan(line, "[%a_][%w_%-]*", not_word, function(c)
    return not c:match("[%w_%-]")
  end)) do
    local parts, kind = split_case(line:sub(m[1], m[2]))
    if parts then
      local k
      for j, t in ipairs(M.case_types) do
        if t == kind then
          k = j
        end
      end
      if k then
        out[#out + 1] = {
          m[1],
          m[2],
          function(delta)
            local n = #M.case_types
            return join_case(parts, M.case_types[(k - 1 + delta) % n + 1])
          end,
        }
      end
    end
  end
  return out
end

M.augends = {
  decimal,
  hex,
  datetime("%Y/%m/%d"),
  datetime("%m/%d"),
  datetime("%H:%M"),
  constant({ "Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun" }, true),
  constant({ "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday" }, true),
  constant({ "true", "false" }, true),
  constant({ "True", "False" }, true),
  semver,
  constant({ "and", "or" }, true),
  constant({ "&&", "||" }, false),
  constant({
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
  }, true),
  case,
  constant({ "let", "const" }, true),
  hexcolor,
  markdown_header,
}

-- The match to change on `line` for a cursor at 1-based byte `col`: one
-- covering the cursor (earliest start, then longest), else the nearest
-- after it.
function M.pick(line, col)
  local best, best_covers
  for _, aug in ipairs(M.augends) do
    for _, m in ipairs(aug(line)) do
      local covers = m[1] <= col and col <= m[2]
      if covers or m[1] > col then
        local better
        if not best then
          better = true
        elseif covers ~= best_covers then
          better = covers
        elseif m[1] ~= best[1] then
          better = m[1] < best[1]
        else
          better = m[2] > best[2]
        end
        if better then
          best, best_covers = m, covers
        end
      end
    end
  end
  return best, best_covers
end

-- Changes the thing at each cursor by `delta` (times the cursor's 1-based
-- index when `progressive`).
function M.dial(delta, progressive)
  local sels = neo.selections()
  local edits = {}
  for k, s in ipairs(sels) do
    local cur = text.cursor(s)
    local row, col = cur[1], cur[2] + 1
    local line = neo.lines(row, row + 1)[1] or ""
    local m, covers = M.pick(line, col)
    if m then
      local new = m[3](delta * (progressive and k or 1), covers and col or nil)
      edits[#edits + 1] = { row = row, s = m[1], e = m[2], text = new, k = k }
    end
  end
  if #edits == 0 then
    neo.notify("nothing to change", true)
    return
  end
  -- Two cursors on one match change it once. The edit goes through
  -- `neo.replace_selections`, so terminals and multibuffers work too.
  table.sort(edits, function(a, b)
    return a.row < b.row or (a.row == b.row and a.s < b.s)
  end)
  local targets, values, last = {}, {}, nil
  for _, e in ipairs(edits) do
    if not (last and last.row == e.row and e.s <= last.e) then
      targets[#targets + 1] = { anchor = { e.row, e.s - 1 }, head = { e.row, e.e } }
      values[#values + 1] = e.text
      last = e
    end
  end
  neo.set_selections(targets)
  neo.replace_selections(values)
  -- Each cursor on the last char of what it changed; a cursor with
  -- nothing to change on its line is dropped.
  local out = {}
  for _, r in ipairs(neo.selections()) do
    out[#out + 1] = { cursor = text.cursor(r) }
  end
  neo.set_selections(out)
end

function M.setup_keys()
  local n = neo.keys.normal
  n["ctrl-a"] = function(count)
    M.dial(count or 1)
  end
  n["ctrl-x"] = function(count)
    M.dial(-(count or 1))
  end
  n["g ctrl-a"] = function(count)
    M.dial(count or 1, true)
  end
  n["g ctrl-x"] = function(count)
    M.dial(-(count or 1), true)
  end
end

return M
