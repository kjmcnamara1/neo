-- none-ls style sources in Lua: linters run with `neo.job` on open and
-- after each write, their output parsed into diagnostics
-- (`neo.set_diagnostics`), and hover providers tried before LSP hover.
--
--   require("neo.lint").linters.zsh = {
--     cmd = { "zsh", "-n", "$FILENAME" },
--     -- "file:line: message" lines; or a function(output) -> diagnostics
--     pattern = ":(%d+): (.*)",
--   }
local M = {}

-- `pattern` captures (line, message) from each output line; lines are
-- 1-based and the whole line is marked.
M.linters = {
  fish = { cmd = { "fish", "--no-execute", "$FILENAME" }, pattern = "%(line (%d+)%): (.*)" },
}

-- Hover providers: function(word) -> lines or nil, tried in order.
M.hovers = {}

local function filetype_of(buf)
  return neo.buf.option(buf, "filetype")
end

local function parse(linter, out)
  if type(linter.parse) == "function" then
    return linter.parse(out)
  end
  local diags = {}
  for line in out:gmatch("[^\n]+") do
    local row, msg = line:match(linter.pattern)
    if row then
      row = tonumber(row) - 1
      diags[#diags + 1] = {
        range = { row, 0, row, 0 },
        severity = linter.severity or "error",
        message = msg,
      }
    end
  end
  return diags
end

-- Runs `buf`'s linter (if its filetype has one) and replaces its
-- diagnostics when it finishes. Rows past the end are clamped.
function M.lint(buf, path)
  local ft = filetype_of(buf)
  local linter = M.linters[ft]
  if not linter or not path then
    return
  end
  local cmd = {}
  for i, a in ipairs(linter.cmd) do
    cmd[i] = (a:gsub("%$FILENAME", function()
      return path
    end))
  end
  neo.job(cmd, function(res)
    if res.error or not neo.buf.valid(buf) then
      return
    end
    local diags = parse(linter, res.stdout .. res.stderr)
    local last = #neo.buf.lines(buf) - 1
    for _, d in ipairs(diags) do
      d.range[1] = math.min(d.range[1], last)
      d.range[3] = math.min(d.range[3], last)
      if d.range[4] == 0 and d.range[2] == 0 then
        d.range[4] = #(neo.buf.lines(buf, d.range[3], d.range[3] + 1)[1] or "")
      end
    end
    neo.set_diagnostics(buf, "lint:" .. ft, diags)
  end)
end

-- `$NAME` / `${NAME}` under the cursor: its value in the editor's
-- environment (none-ls' printenv hover).
M.hovers[#M.hovers + 1] = function(word, line, col)
  local name = word:match("^%u[%u%d_]*$") or word:match("^%l[%w_]*$")
  if not name then
    return nil
  end
  local before = line:sub(1, col):match("%${?([%w_]*)$")
  if not before then
    return nil
  end
  local v = os.getenv(name)
  return { "$" .. name .. " = " .. (v or "(unset)") }
end

-- `space k`: the first hover provider with something to say, else LSP.
function M.hover()
  local sels = neo.selections()
  local cur = require("neo.text").cursor(sels[sels.primary])
  local line = neo.lines(cur[1], cur[1] + 1)[1] or ""
  local s, e = 1, 0
  for a, w, b in line:gmatch("()([%w_]+)()") do
    if a - 1 <= cur[2] and cur[2] < b - 1 then
      s, e = a, b - 1
      local word = w
      for _, h in ipairs(M.hovers) do
        local lines = h(word, line, s - 1)
        if lines then
          return neo.show_popup(lines)
        end
      end
      break
    end
  end
  neo.action("hover")
end

function M.setup_plugin()
  local function run(ev)
    if ev.buf and ev.path then
      M.lint(ev.buf, ev.path)
    end
  end
  neo.on("BufOpen", run)
  neo.on("BufWritePost", run)
end

return M
