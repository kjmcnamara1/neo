-- Comment toggling (Comment.nvim's `gc`/`gb`), keyed in plugin/editing.lua.
--
--   local comment = require("neo.comment")
--   comment.toggle_lines()                 -- line comments over the selections' lines
--   comment.toggle_lines({ double = true }) -- `##`-style double comments
--   comment.toggle_block()                 -- block comment around each selection
--   comment.langs.foo = { "-- %s", "{- %s -}" } -- line, block templates
--
-- The language is the tree-sitter layer at each block's first non-blank
-- char, so injected code gets its own comments. `neo.bo.commentstring`
-- wins for the buffer's own language.

local text = require("neo.text")

local M = {}

local C, H, D, L, X = "// %s", "# %s", "-- %s", "/* %s */", "<!-- %s -->"

-- `{ line, block }` per language; either may be nil.
M.langs = {
  bash = { H }, c = { C, L }, c_sharp = { C, L }, clojure = { "; %s" }, cpp = { C, L },
  css = { nil, L }, dart = { C, L }, dockerfile = { H }, elixir = { H }, fish = { H },
  gitcommit = { H }, go = { C, L }, graphql = { H }, haskell = { D, "{- %s -}" },
  html = { nil, X }, ini = { "; %s" }, java = { C, L }, javascript = { C, L },
  json = { C, L }, jsonc = { C, L }, jsx = { C, L }, julia = { H, "#= %s =#" },
  kdl = { C, L }, kotlin = { C, L }, latex = { "% %s" }, lua = { D, "--[[ %s ]]" },
  make = { H }, markdown = { nil, X }, mojo = { H }, nix = { H, L }, perl = { H },
  php = { C, L }, python = { H }, query = { "; %s" }, r = { H }, ruby = { H },
  rust = { C, L }, scala = { C, L }, scheme = { "; %s" }, scss = { C, L }, sh = { H },
  sql = { D, L }, svelte = { nil, X }, swift = { C, L }, tera = { nil, "{# %s #}" },
  toml = { H }, tsx = { C, L }, typescript = { C, L }, vim = { '" %s' }, vue = { nil, X },
  xml = { nil, X }, xonsh = { H }, yaml = { H }, zig = { C }, zsh = { H },
}

-- `left, right` of a `%s` template, or nil.
local function split(cs)
  if type(cs) ~= "string" then
    return nil
  end
  return cs:match("^(.-)%%s(.-)$")
end

-- The line (`kind` 1) or block (2) template at `row, col`.
local function template(kind, row, col)
  local lang = neo.treesitter.lang_at(row, col) or neo.bo.filetype
  local own = lang == neo.bo.filetype and neo.bo.commentstring or ""
  local entry = M.langs[lang] or {}
  if kind == 1 and own ~= "" then
    return own
  end
  local cs = entry[kind]
  if not cs and kind == 2 then
    -- A line template with a closing part (`<!-- %s -->`) works as a block.
    local line = own ~= "" and own or entry[1]
    local _, r = split(line)
    if r and r:match("%S") then
      cs = line
    end
  end
  if not cs then
    neo.notify("no " .. (kind == 1 and "line" or "block") .. " comment for " .. (lang ~= "" and lang or "this buffer"), true)
  end
  return cs
end

local function trim(s)
  return (s:gsub("^%s+", ""):gsub("%s+$", ""))
end

-- Toggles line comments over every selection's lines: all non-blank lines
-- commented → uncomment, else comment them at their least indent. Blank
-- lines are left alone. `opts.double` doubles the comment token (`##`).
function M.toggle_lines(opts)
  opts = opts or {}
  local edits, done = {}, {}
  for _, r in ipairs(text.ranges()) do
    local first, last = r[1][1], r[2][1]
    if last > first and r[2][2] == 0 then
      last = last - 1
    end
    while done[first] and first <= last do
      first = first + 1
    end
    if first <= last then
      for row = first, last do
        done[row] = true
      end
      local lines = neo.lines(first, last + 1)
      local indent, anchor = math.huge, nil
      for i, line in ipairs(lines) do
        local ws = line:match("^%s*")
        if #ws < #line then
          if #ws < indent then
            indent = #ws
          end
          anchor = anchor or { first + i - 1, #ws }
        end
      end
      if not anchor then
        goto continue
      end
      local cs = template(1, anchor[1], anchor[2])
      local l, rt = split(cs)
      if not l then
        if cs then
          neo.notify("commentstring has no %s: " .. cs, true)
        end
        return
      end
      local lt, rtt = trim(l), trim(rt)
      if opts.double then
        lt = lt .. lt
        l = lt .. (l:match("%s*$"))
      end
      local function commented(line)
        local body = line:sub(#line:match("^%s*") + 1)
        return body:sub(1, #lt) == lt and (rtt == "" or (#body >= #lt + #rtt and body:sub(-#rtt) == rtt))
      end
      local all = true
      for _, line in ipairs(lines) do
        if line:match("%S") and not commented(line) then
          all = false
          break
        end
      end
      for i, line in ipairs(lines) do
        local row = first + i - 1
        if line:match("%S") then
          local function edit(a, b, t)
            edits[#edits + 1] = { start_row = row, start_col = a, end_row = row, end_col = b, text = t }
          end
          if all then
            local s = #line:match("^%s*")
            local e = s + #lt
            if line:sub(e + 1, e + 1) == " " then
              e = e + 1
            end
            edit(s, e, "")
            if rtt ~= "" then
              local re = #line - #rtt
              if line:sub(re, re) == " " and re > e then
                re = re - 1
              end
              edit(re, #line, "")
            end
          else
            edit(indent, indent, l)
            if rt ~= "" then
              edit(#line, #line, rt)
            end
          end
        end
      end
    end
    ::continue::
  end
  if #edits > 0 then
    neo.buf.edit(0, edits)
  end
end

-- Toggles a block comment around each selection (around its line's text
-- when the selection is one char).
function M.toggle_block()
  local edits = {}
  for _, r in ipairs(text.ranges()) do
    local lo, hi = r[1], r[2]
    local sel = text.between(lo, hi)
    if #sel <= 1 and not sel:match("\n") then
      local line = neo.lines(lo[1], lo[1] + 1)[1] or ""
      lo = { lo[1], #line:match("^%s*") }
      hi = { lo[1], #line:match("^(.-)%s*$") }
      sel = line:sub(lo[2] + 1, hi[2])
    end
    local cs = template(2, lo[1], lo[2])
    local l, rt = split(cs)
    if not l then
      return
    end
    local lt, rtt = trim(l), trim(rt)
    local lead, body = sel:match("^(%s*)(.-)%s*$")
    local function edit(a, b, t)
      edits[#edits + 1] = { start_row = a[1], start_col = a[2], end_row = b[1], end_col = b[2], text = t }
    end
    if #body >= #lt + #rtt and body:sub(1, #lt) == lt and body:sub(-#rtt) == rtt and #rtt > 0 then
      local s = text.advance(lo, lead)
      local open = lt .. (body:sub(#lt + 1, #lt + 1) == " " and " " or "")
      edit(s, text.advance(s, open), "")
      local close = (body:sub(-#rtt - 1, -#rtt - 1) == " " and " " or "") .. rtt
      local e = text.advance(lo, lead .. body:sub(1, -#close - 1))
      edit(e, text.advance(e, close), "")
    elseif #body > 0 then
      local s = text.advance(lo, lead)
      edit(s, s, l)
      local e = text.advance(lo, lead .. body)
      edit(e, e, rt)
    end
  end
  if #edits > 0 then
    neo.buf.edit(0, edits)
  end
end

function M.setup_keys()
  local n = neo.keys.normal
  local function lines()
    M.toggle_lines()
  end
  n["ctrl-c"] = lines
  n["space c"] = lines
  n["space C"] = function()
    M.toggle_block()
  end
end

return M
