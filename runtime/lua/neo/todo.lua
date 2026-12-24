-- Todo comments (`TODO:`, `FIXME:`, `BUG(x):`, ...): highlights keyword and
-- trailing line text via extmarks in namespace `"todo"`, sets gutter signs,
-- and binds `] t` / `[ t` to jump between matches.
--
-- Configure keywords in `init.lua`:
--   require("neo.todo").setup {
--     keywords = {
--       TODO = { icon = "", alt = {} },
--     },
--   }

local text = require("neo.text")

local M = {}

M.keywords = {
  FIX = { icon = "", alt = { "FIXME", "BUG", "FIXIT", "ISSUE" } },
  TODO = { icon = "", alt = {} },
  DONE = { icon = "", alt = {} },
  HACK = { icon = "", alt = {} },
  WARN = { icon = "", alt = { "WARNING", "XXX" } },
  PERF = { icon = "", alt = { "OPTIM", "PERFORMANCE", "OPTIMIZE" } },
  NOTE = { icon = "", alt = { "INFO" } },
  TEST = { icon = "", alt = { "TESTING", "PASSED", "FAILED" } },
}

local lookup = {}

-- Does `s` hold a Private Use Area char (U+E000-U+F8FF, U+F0000-U+10FFFF),
-- where Nerd Fonts put their glyphs? Without `nerd_font` those signs are "●".
local function nerd_glyph(s)
  return s:find("\238") or s:find("\239[\128-\163]") or s:find("\243[\176-\191]") or s:find("\244")
end

local function rebuild_lookup()
  lookup = {}
  for kind, spec in pairs(M.keywords) do
    local icon = (spec.icon and spec.icon ~= "") and spec.icon or "●"
    local entry = { kind = kind, icon = icon }
    lookup[kind] = entry
    for _, alt in ipairs(spec.alt or {}) do
      lookup[alt] = entry
    end
  end
end

rebuild_lookup()

function M.setup(opts)
  if type(opts) ~= "table" then
    return
  end
  if opts.keywords ~= nil then
    if type(opts.keywords) ~= "table" then
      error("todo.setup: keywords must be a table", 2)
    end
    M.keywords = opts.keywords
    rebuild_lookup()
    local ok, bufs = pcall(neo.buffers)
    if ok then
      for _, b in ipairs(bufs) do
        if b.path then
          M.scan(b.id)
        end
      end
    end
  end
end

function M.find(lines)
  local out = {}
  for i, line in ipairs(lines) do
    local row = i - 1
    local pos = 1
    while pos <= #line do
      local s, e, word = line:find("%f[%w_]([%a][%w_]*)%f[^%w_]", pos)
      if not s then
        break
      end
      local entry = lookup[word]
      local c_end = entry and (select(2, line:find("^:", e + 1)) or select(2, line:find("^%([^):]+%):", e + 1)))
      if c_end then
        out[#out + 1] = {
          row = row,
          col = s - 1,
          end_col = e,
          line_end = #line,
          kind = entry.kind,
          icon = entry.icon,
        }
        pos = c_end + 1
      else
        pos = e + 1
      end
    end
  end
  return out
end

function M.scan(buf)
  buf = buf or 0
  if buf ~= 0 and not neo.buf.valid(buf) then
    return
  end
  local ns = neo.api.create_namespace("todo")
  neo.buf.clear_namespace(buf, ns)
  local lines = neo.buf.lines(buf)
  local nerd_font = neo.o.nerd_font
  for _, m in ipairs(M.find(lines)) do
    neo.buf.set_extmark(buf, ns, m.row, m.col, {
      end_row = m.row,
      end_col = m.end_col,
      hl_group = "TodoBg" .. m.kind,
      sign_text = (nerd_font or not nerd_glyph(m.icon)) and m.icon or "●",
      sign_hl_group = "TodoSign" .. m.kind,
      priority = 4097,
    })
    if m.end_col < m.line_end then
      neo.buf.set_extmark(buf, ns, m.row, m.end_col, {
        end_row = m.row,
        end_col = m.line_end,
        hl_group = "TodoFg" .. m.kind,
        priority = 4096,
      })
    end
  end
end

local function jump(dir, count)
  count = math.max(1, count or 1)
  local matches = M.find(neo.lines(0, neo.line_count()))
  if #matches == 0 then
    neo.notify("no todo comments")
    return
  end
  local sels = neo.selections()
  local cur = text.cursor(sels[sels.primary or 1])
  local idx
  if dir > 0 then
    for i, m in ipairs(matches) do
      if text.before(cur, { m.row, m.col }) then
        idx = i
        break
      end
    end
    idx = idx or 1
    idx = ((idx - 1 + (count - 1)) % #matches) + 1
  else
    for i = #matches, 1, -1 do
      local m = matches[i]
      if text.before({ m.row, m.col }, cur) then
        idx = i
        break
      end
    end
    idx = idx or #matches
    idx = ((idx - 1 - (count - 1)) % #matches + #matches) % #matches + 1
  end
  local target = matches[idx]
  neo.set_selections({ { cursor = { target.row, target.col } } })
end

function M.next(count)
  jump(1, count)
end

function M.prev(count)
  jump(-1, count)
end

function M.setup_plugin()
  neo.keys.normal["] t"] = M.next
  neo.keys.normal["[ t"] = M.prev
  neo.on("BufOpen", function(ev)
    M.scan(ev.buf)
  end)
  neo.on("TextChanged", function(ev)
    M.scan(ev.buf)
  end)
end

return M
