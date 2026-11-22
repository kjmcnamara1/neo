-- Textobjects in mini.ai's style: `m a <id>` / `m i <id>` select around /
-- inside the object, searched around each selection; `g [ <id>` /
-- `g ] <id>` move to its left / right edge.
--
--   local to = require("neo.textobjects")
--   to.add { x = { pair = { "(", ")" } }, y = false }

local engine = require("neo.textobjects.engine")
local matchers = require("neo.textobjects.matchers")

local M = {}

M.config = { n_lines = 500, search_method = "cover_or_next" }

local defs = {}

local KINDS = { "query", "pattern", "pair", "find" }
local TYPES = { query = "table", pattern = { string = true, table = true }, pair = "table", find = "function" }

local function check(id, def)
  local function fail(msg)
    error(string.format('textobject "%s": %s', id, msg), 0)
  end
  local one = "expected exactly one of query, pattern, pair, find"
  if type(def) ~= "table" then
    fail(one)
  end
  local n = 0
  for _, k in ipairs(KINDS) do
    if def[k] ~= nil then
      n = n + 1
      local want = TYPES[k]
      local ok = type(want) == "table" and want[type(def[k])] or type(def[k]) == want
      if not ok then
        fail(string.format("%s has the wrong type (%s)", k, type(def[k])))
      end
    end
  end
  if n ~= 1 then
    fail(one)
  end
  if def.inner ~= nil then
    if def.pattern == nil then
      fail("inner needs pattern")
    end
    local positions = 0
    if type(def.inner) == "string" then
      local plain = def.inner:gsub("%%.", "")
      positions = select(2, plain:gsub("%(%)", ""))
    end
    if positions ~= 2 then
      fail("inner needs exactly two () positions")
    end
  end
  if def.input ~= nil and type(def.input) ~= "table" then
    fail("input must be a list of labels")
  end
end

-- Adds, replaces (whole) or, with `false`, removes objects.
function M.add(list)
  if type(list) ~= "table" then
    error("textobjects: add expects a table of definitions", 2)
  end
  for id, def in pairs(list) do
    if type(id) ~= "string" then
      error("textobjects: ids must be strings", 2)
    end
    if def ~= false then
      check(id, def)
    end
  end
  for id, def in pairs(list) do
    defs[id] = def or nil
  end
end

local function before(p, q)
  return p[1] < q[1] or (p[1] == q[1] and p[2] < q[2])
end

-- Searches object `def` around every selection. `side` is nil to select the
-- object, or "left"/"right" to move each cursor to that edge (extending in
-- Extend mode).
local function run(ai, id, def, opts, side)
  local count = math.max(1, math.floor(tonumber(opts.count) or 1))
  local method = opts.search or M.config.search_method
  if not engine.methods[method] then
    error(string.format('textobjects: unknown search method "%s"', tostring(method)), 0)
  end
  local n_lines = math.max(0, math.floor(tonumber(M.config.n_lines) or 500))
  local sels = neo.selections()
  local line_count = neo.line_count()
  local last_line = neo.lines(line_count - 1, line_count)[1] or ""
  local buffer_range = { 0, 0, line_count - 1, #last_line }
  local out, matched, empty = {}, false, false
  local ok, err = pcall(function()
    for k, sel in ipairs(sels) do
      out[k] = { anchor = sel.anchor, head = sel.head }
      local lo, hi = sel.anchor, sel.head
      local forward = before(lo, hi)
      if not forward then
        lo, hi = hi, lo
      end
      local win = engine.window(math.max(0, lo[1] - n_lines), math.min(line_count, hi[1] + n_lines + 1))
      local ref = { win:offset(lo[1], lo[2]), win:offset(hi[1], hi[2]) }
      if side then
        -- Goto searches from the cursor: the char before a forward head.
        local c = forward and win:prev_char(ref[2]) or win:offset(sel.head[1], sel.head[2])
        ref = { c, c }
        if c < #win.text + 1 then
          ref[2] = win:next_char(c)
        end
      end
      local point = ref[1] == ref[2] or ref[2] == win:next_char(ref[1])
      local ctx = {
        ai_type = ai,
        id = id,
        reference = { lo[1], lo[2], hi[1], hi[2] },
        window = { first_row = win.first, last_row = win.last },
        buffer_range = buffer_range,
        lines = function(first, last)
          return neo.lines(first, last)
        end,
        matches = function(first, last)
          return neo.treesitter.matches("textobjects", first, last)
        end,
        input = opts.input,
      }
      local r = engine.pick(matchers.candidates(def, ai, win, ctx), ai, ref, method, count, point)
      if r and side then
        -- The last char is the one before the (exclusive) end.
        local at = (side == "right" and r[2] > r[1]) and win:prev_char(r[2]) or r[1]
        out[k] = { cursor = win:pos(at) }
        matched = true
      elseif r and r[1] == r[2] then
        empty = true
      elseif r then
        local range = win:range(r)
        out[k] = { anchor = { range[1], range[2] }, head = { range[3], range[4] } }
        matched = true
      end
    end
  end)
  if not ok then
    if err == matchers.TIMEOUT then
      neo.notify(tostring(err), true)
      return false
    end
    error(err, 0)
  end
  if matched then
    neo.set_selections(out, sels.primary)
  end
  if empty then
    neo.notify("empty " .. id .. " textobject", true)
  elseif not matched then
    neo.notify("no " .. id .. " textobject found", true)
  end
  return matched
end

-- Asks each label in turn, then calls `done(answers)`. A cancelled prompt
-- calls nothing.
local function ask(labels, done)
  local answers = {}
  local function step(k)
    if k > #labels then
      return done(answers)
    end
    neo.prompt(labels[k], function(text)
      answers[k] = text
      step(k + 1)
    end)
  end
  step(1)
end

-- The definition of `id`. An undefined punctuation or whitespace id is
-- the text between two of that character, as in mini.ai.
local function lookup(id)
  local def = defs[id]
  if not def and type(id) == "string" and id:match("^[%p%s]$") then
    def = { pair = { id, id } }
  end
  return def
end

-- Runs `run` for `id`, asking `input` first when the object has it.
local function dispatch(ai, id, opts, side)
  opts = opts or {}
  local def = lookup(id)
  if not def then
    neo.notify("no textobject " .. tostring(id), true)
    return false
  end
  if def.input and not opts.input then
    ask(def.input, function(answers)
      run(ai, id, def, { count = opts.count, search = opts.search, input = answers }, side)
    end)
    return false
  end
  return run(ai, id, def, opts, side)
end

-- Selects object `id` (`ai` is "a" or "i") around every selection.
-- `opts`: `count`, `search` (a search method), `input` (answers, instead of
-- prompting). Returns whether anything was found; an object that prompts
-- returns false and selects once the prompts are answered.
function M.select(ai, id, opts)
  return dispatch(ai, id, opts, nil)
end

-- Moves each cursor to the `side` ("left" or "right") edge of object `id`,
-- searched from the cursor; extends in Extend mode. `opts` and the result
-- are as for `select`.
function M.goto(side, ai, id, opts)
  if side ~= "left" and side ~= "right" then
    error(string.format('textobjects: goto side must be "left" or "right", not "%s"', tostring(side)), 2)
  end
  return dispatch(ai, id, opts, side)
end

-- Reads `[n|l] <id>` with `neo.getkey`, then calls `fn(id, search)`.
local function read(fn)
  local function on_key(search)
    return function(key)
      if key == "esc" then
        return
      end
      if not search and (key == "n" or key == "l") then
        neo.getkey(on_key(key == "n" and "next" or "prev"))
        return
      end
      if key == "space" then
        key = " "
      end
      fn(key, search)
    end
  end
  neo.getkey(on_key(nil))
end

function M.around(count)
  read(function(id, search)
    M.select("a", id, { count = count, search = search })
  end)
end

function M.inside(count)
  read(function(id, search)
    M.select("i", id, { count = count, search = search })
  end)
end

-- mini.ai's goto uses the `a` object.
function M.goto_left(count)
  read(function(id, search)
    M.goto("left", "a", id, { count = count, search = search })
  end)
end

function M.goto_right(count)
  read(function(id, search)
    M.goto("right", "a", id, { count = count, search = search })
  end)
end

-- The default keys (`[keys.normal]` binds Extend too).
function M.setup_keys()
  neo.keys.normal["m a"] = M.around
  neo.keys.normal["m i"] = M.inside
  neo.keys.normal["g ["] = M.goto_left
  neo.keys.normal["g ]"] = M.goto_right
end

M.add(require("neo.textobjects.builtin"))

return M
