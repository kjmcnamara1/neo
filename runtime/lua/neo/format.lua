-- External formatters (conform.nvim style). Each filetype lists
-- formatters; the first one that runs formats the buffer by piping its
-- text through the command (`$FILENAME` in args is the buffer's path).
-- Without a formatter for the filetype, `format()` falls back to LSP.
--
--   require("neo.format").setup {
--     formatters_by_ft = { python = { "ruff_format" } },
--     formatters = { mine = { cmd = { "fmt-it", "-" } } },
--     format_on_save = { timeout_ms = 800 },  -- or false
--   }
local M = {}

M.config = {
  formatters = {
    shfmt = { cmd = { "shfmt", "-filename", "$FILENAME" } },
    prettierd = { cmd = { "prettierd", "$FILENAME" } },
    nixfmt = { cmd = { "nixfmt" } },
    ruff_format = { cmd = { "ruff", "format", "--stdin-filename", "$FILENAME", "-" } },
    ruff_fix = { cmd = { "ruff", "check", "--fix", "--exit-zero", "--stdin-filename", "$FILENAME", "-" } },
    fish_indent = { cmd = { "fish_indent" } },
    rustfmt = { cmd = { "rustfmt", "--emit=stdout", "--edition=2024" } },
    mojo = { cmd = { "mojo", "format", "-q", "-" } },
    taplo = { cmd = { "taplo", "format", "-" } },
  },
  formatters_by_ft = {
    bash = { "shfmt" },
    sh = { "shfmt" },
    fish = { "fish_indent" },
    javascript = { "prettierd" },
    typescript = { "prettierd" },
    tsx = { "prettierd" },
    json = { "prettierd" },
    css = { "prettierd" },
    html = { "prettierd" },
    markdown = { "prettierd" },
    yaml = { "prettierd" },
    nix = { "nixfmt" },
    python = { "ruff_fix", "ruff_format" },
    rust = { "rustfmt" },
    mojo = { "mojo" },
    toml = { "taplo" },
  },
  -- Format with external formatters before each write (LSP format-on-save
  -- is configured per server, `format_on_save` in `[lsp.<name>]`).
  format_on_save = { timeout_ms = 1000 },
}

function M.setup(opts)
  for k, v in pairs(opts or {}) do
    if type(v) == "table" and type(M.config[k]) == "table" then
      for kk, vv in pairs(v) do
        M.config[k][kk] = vv
      end
    else
      M.config[k] = v
    end
  end
end

-- `ft`'s formatter specs as `{ name, spec }`; a `{ ...; stop_after_first }`
-- list is accepted as a plain list.
local function formatters_for(ft)
  local out = {}
  for _, name in ipairs(M.config.formatters_by_ft[ft] or {}) do
    local spec = M.config.formatters[name]
    if spec then
      out[#out + 1] = { name, spec }
    end
  end
  return out
end

local function split_lines(s)
  local out = {}
  for line in (s .. "\n"):gmatch("(.-)\n") do
    out[#out + 1] = line
  end
  return out
end

-- Replaces only the lines that changed (common head and tail kept), so
-- cursors outside the change stay put.
local function apply(buf, new)
  local old = table.concat(neo.buf.lines(buf), "\n")
  if old == new then
    return false
  end
  local a, b = split_lines(old), split_lines(new)
  local head = 0
  while head < #a and head < #b and a[head + 1] == b[head + 1] do
    head = head + 1
  end
  local tail = 0
  while tail < #a - head and tail < #b - head and a[#a - tail] == b[#b - tail] do
    tail = tail + 1
  end
  local mid = {}
  for i = head + 1, #b - tail do
    mid[#mid + 1] = b[i]
  end
  local last = #a - tail -- old rows [head, last) are replaced
  local text = table.concat(mid, "\n")
  local edit
  if last > head then
    -- Whole rows, ending at the start of the first kept row (or the end).
    if last < #a then
      edit = { start_row = head, start_col = 0, end_row = last, end_col = 0, text = #mid > 0 and text .. "\n" or "" }
    else
      local prev = a[last]
      edit = { start_row = head, start_col = 0, end_row = last - 1, end_col = #prev, text = text }
    end
  else
    edit = { start_row = head, start_col = 0, end_row = head, end_col = 0, text = text .. "\n" }
  end
  neo.buf.edit(buf, { edit })
  return true
end

-- Formats buffer `buf` (0: focused) with its filetype's formatters, each
-- fed the previous one's output. Returns the names that ran, or nil and an
-- error. `opts.timeout_ms` bounds each formatter.
function M.format_buf(buf, opts)
  opts = opts or {}
  local path
  for _, b in ipairs(neo.buffers()) do
    if b.id == buf or (buf == 0 and b.current) then
      path = b.path
    end
  end
  local list = formatters_for(neo.buf.option(buf, "filetype") or "")
  if #list == 0 then
    return nil, "no formatter"
  end
  local text = table.concat(neo.buf.lines(buf), "\n")
  local ran = {}
  for _, f in ipairs(list) do
    local name, spec = f[1], f[2]
    local cmd = {}
    for i, a in ipairs(spec.cmd) do
      cmd[i] = (a:gsub("%$FILENAME", function()
        return path or ""
      end))
    end
    local res = neo.system(cmd, { stdin = text, cwd = spec.cwd, timeout_ms = opts.timeout_ms })
    if res.error then
      -- Not installed: try the next one.
    elseif res.timed_out then
      return nil, name .. ": timed out"
    elseif res.code ~= 0 then
      return nil, name .. ": " .. (res.stderr:match("[^\n]+") or ("exit " .. res.code))
    else
      text = res.stdout
      ran[#ran + 1] = name
    end
  end
  if #ran == 0 then
    return nil, "no formatter installed"
  end
  apply(buf, text)
  return ran
end

-- `space F`: external formatters, else the language server.
function M.format()
  local ran, err = M.format_buf(0)
  if ran then
    neo.notify("formatted: " .. table.concat(ran, ", "))
  elseif err == "no formatter" or err == "no formatter installed" then
    neo.cmd("format")
  else
    neo.notify("format: " .. err, true)
  end
end

-- What would format the focused buffer.
function M.info()
  local ft = neo.bo.filetype
  local lines = { "filetype: " .. (ft ~= "" and ft or "(none)") }
  local list = formatters_for(ft)
  if #list == 0 then
    lines[#lines + 1] = "formatters: none (LSP fallback)"
  end
  for _, f in ipairs(list) do
    local res = neo.system({ "sh", "-c", 'command -v "$1"', "sh", f[2].cmd[1] })
    local where = res.code == 0 and res.stdout:gsub("\n$", "") or "not installed"
    lines[#lines + 1] = ("%s: %s (%s)"):format(f[1], table.concat(f[2].cmd, " "), where)
  end
  local fos = M.config.format_on_save
  lines[#lines + 1] = "format on save: " .. (fos and ((fos.timeout_ms or 1000) .. "ms") or "off")
  neo.notify(table.concat(lines, "\n"))
end

function M.setup_plugin()
  neo.on("BufWritePre", function(ev)
    local fos = M.config.format_on_save
    if not fos or not ev.buf or #formatters_for(ev.filetype or "") == 0 then
      return
    end
    local ran, err = M.format_buf(ev.buf, { timeout_ms = fos.timeout_ms })
    if not ran and err ~= "no formatter installed" then
      neo.notify("format: " .. err, true)
    end
  end)
end

return M
