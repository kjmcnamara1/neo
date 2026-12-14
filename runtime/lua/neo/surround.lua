-- Surround (mini.surround), keyed in plugin/editing.lua:
--   m s <c>        surround each selection with <c>
--   m d <c>        delete the surrounding <c>
--   m r <c> <c2>   replace the surrounding <c> with <c2>
--   m f / m F <c>  move to the right / left edge of the surrounding <c>
--   m h <c>        highlight the surrounding <c>
--
-- Finding uses the textobjects (`m a <c>` minus `m i <c>`), so every
-- textobject id works: `b` any bracket, `q` any quote, `t` tag, `f` call.
-- Adding: `enter` puts the selection on its own lines, `)]}>` tight, `([{<` padded with spaces, `b` `()`, `q` `""`, `t`
-- asks for a tag, `f` for a function name, `?` for both sides; any other
-- char is used on both sides.

local textobjects = require("neo.textobjects")
local text = require("neo.text")

local M = {}

M.config = { search = "cover" }

M.pairs = {
  ["("] = { "( ", " )" }, [")"] = { "(", ")" },
  ["["] = { "[ ", " ]" }, ["]"] = { "[", "]" },
  ["{"] = { "{ ", " }" }, ["}"] = { "{", "}" },
  ["<"] = { "< ", " >" }, [">"] = { "<", ">" },
  b = { "(", ")" }, q = { '"', '"' }, enter = { "\n", "\n" },
}

-- Reads one key with `neo.getkey`; `esc` cancels.
local function key(fn)
  neo.getkey(function(k)
    if k == "esc" then
      return
    end
    fn(k == "space" and " " or k)
  end)
end

-- Calls `fn(left, right)` with the strings that surround with `id`.
local function output(id, fn)
  if M.pairs[id] then
    return fn(M.pairs[id][1], M.pairs[id][2])
  elseif id == "t" then
    neo.prompt("Tag: ", function(tag)
      fn("<" .. tag .. ">", "</" .. (tag:match("^%S+") or "") .. ">")
    end)
  elseif id == "f" then
    neo.prompt("Function: ", function(name)
      fn(name .. "(", ")")
    end)
  elseif id == "?" then
    neo.prompt("Left: ", function(l)
      neo.prompt("Right: ", function(r)
        fn(l, r)
      end)
    end)
  elseif #id == 1 then
    fn(id, id)
  end
end

-- Surrounds each selection with `left` and `right`.
function M.add(left, right)
  local values = {}
  for i, r in ipairs(text.ranges()) do
    values[i] = left .. text.between(r[1], r[2]) .. right
  end
  neo.replace_selections(values)
end

-- Per selection, the `a` and `i` ranges of surrounding `id` as `{ lo, hi }`
-- pairs, or nil where there is none.
local function find(id)
  -- Search from each cursor (mini.surround), not around the selection.
  local sels = neo.selections()
  local points = {}
  for k, sel in ipairs(sels) do
    points[k] = { cursor = text.cursor(sel) }
  end
  neo.set_selections(points, sels.primary)
  local hits = textobjects.find("a", id, { search = M.config.search })
  neo.set_selections(sels, sels.primary)
  local out, any = {}, false
  for k, h in pairs(hits) do
    if h.inner then
      local lo, hi = h.anchor, h.head
      if text.before(hi, lo) then
        lo, hi = hi, lo
      end
      out[k] = { a = { lo, hi }, i = h.inner }
      any = true
    end
  end
  if not any then
    neo.notify("no surrounding " .. id .. " found", true)
  end
  return any and out or nil
end

-- Replaces the delimiters of surrounding `id` with `left`/`right` (both
-- "" to delete). Selections without one are dropped.
local function change(id, left, right)
  local found = find(id)
  if not found then
    return
  end
  local sels = neo.selections()
  local targets, values = {}, {}
  for k, s in ipairs(sels) do
    local f = found[k]
    if f then
      targets[#targets + 1] = { anchor = f.a[1], head = f.a[2] }
      values[#values + 1] = left .. text.between(f.i[1], f.i[2]) .. right
    end
  end
  neo.set_selections(targets, math.min(sels.primary, #targets))
  neo.replace_selections(values)
  -- Cursors at each result's start (mini.surround), so a following
  -- `m d`/`m r` searches from inside rather than around the result.
  local after = neo.selections()
  for k, r in ipairs(text.ranges()) do
    after[k] = { cursor = r[1] }
  end
  neo.set_selections(after, after.primary)
end

function M.delete(id)
  change(id, "", "")
end

function M.replace(id, new_id)
  output(new_id, function(left, right)
    change(id, left, right)
  end)
end

-- Highlights the delimiters of surrounding `id` for `ms` milliseconds.
function M.highlight(id, ms)
  local found = find(id)
  if not found then
    return
  end
  local ranges = {}
  for _, f in pairs(found) do
    ranges[#ranges + 1] = { f.a[1][1], f.a[1][2], f.i[1][1], f.i[1][2] }
    ranges[#ranges + 1] = { f.i[2][1], f.i[2][2], f.a[2][1], f.a[2][2] }
  end
  neo.highlight(ranges, ms)
end

function M.setup_keys()
  local n = neo.keys.normal
  n["m s"] = function()
    key(function(id)
      output(id, M.add)
    end)
  end
  n["m d"] = function()
    key(M.delete)
  end
  n["m r"] = function()
    key(function(id)
      key(function(new_id)
        M.replace(id, new_id)
      end)
    end)
  end
  n["m f"] = function(count)
    key(function(id)
      textobjects.goto("right", "a", id, { count = count, search = "cover_or_next" })
    end)
  end
  n["m F"] = function(count)
    key(function(id)
      textobjects.goto("left", "a", id, { count = count, search = "cover_or_prev" })
    end)
  end
  n["m h"] = function()
    key(function(id)
      M.highlight(id)
    end)
  end
end

return M
