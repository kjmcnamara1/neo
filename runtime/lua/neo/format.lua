-- External formatters (conform.nvim style). Each filetype lists
-- formatters; the first one that runs formats the buffer by piping its
-- text through the command (`$FILENAME` in args is the buffer's path), in
-- the file's directory unless the formatter sets `cwd`.
-- Without a formatter for the filetype, `format()` falls back to LSP.
--
--   require("neo.format").setup {
--     formatters_by_ft = { python = { "ruff_format" } },
--     formatters = { mine = { cmd = { "fmt-it", "-" } } },
--     format_on_save = { timeout_ms = 800 },  -- or false
--   }
local async = require("neo.async")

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

local function resolve_buf_id(buf)
  for _, b in ipairs(neo.buffers()) do
    if b.id == buf or ((not buf or buf == 0) and b.current) then
      return b.id, b.path
    end
  end
  return buf, nil
end

local function format_coro(buf_id, path, opts)
  opts = opts or {}
  local list = formatters_for(neo.buf.option(buf_id, "filetype") or "")
  if #list == 0 then
    return nil, "no formatter"
  end
  local v0 = neo.buf.version(buf_id)
  local text = table.concat(neo.buf.lines(buf_id), "\n")
  local ran = {}
  for _, f in ipairs(list) do
    local name, spec = f[1], f[2]
    local cmd = {}
    for i, a in ipairs(spec.cmd) do
      cmd[i] = (a:gsub("%$FILENAME", function()
        return path or ""
      end))
    end
    -- In the file's directory by default, where formatters look for their
    -- config (`.taplo.toml`, `rustfmt.toml`, …) when reading stdin.
    local dir = path and path:match("^(.*)/[^/]*$")
    local cwd = spec.cwd or (dir == "" and "/" or dir)
    local res = async.system(cmd, { stdin = text, cwd = cwd, timeout_ms = opts.timeout_ms })
    if res.error and cwd and not spec.cwd then
      -- The directory may not exist yet: run from the default one.
      res = async.system(cmd, { stdin = text, timeout_ms = opts.timeout_ms })
    end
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
  local ok_ver, cur_ver = pcall(neo.buf.version, buf_id)
  if not ok_ver then
    return nil, "buffer closed"
  end
  if cur_ver ~= v0 then
    return nil, "buffer changed, not applied"
  end
  apply(buf_id, text)
  return ran
end

-- Formats buffer `buf` (0: focused) asynchronously via `neo.async`. When called
-- inside an `async.run` coroutine without `cb`, yields and returns `ran, err`.
function M.format_buf(buf, opts, cb)
  local buf_id, path = resolve_buf_id(buf)
  local co, is_main = coroutine.running()
  if co and not is_main and not cb then
    return format_coro(buf_id, path, opts)
  end
  async.run(function()
    local ran, err = format_coro(buf_id, path, opts)
    if cb then
      cb(ran, err)
    end
  end)
end

-- `space F`: external formatters, else the language server.
function M.format()
  local buf_id, path = resolve_buf_id(0)
  async.run(function()
    local ran, err = format_coro(buf_id, path)
    if ran then
      neo.notify("formatted: " .. table.concat(ran, ", "))
    elseif err == "no formatter" or err == "no formatter installed" then
      neo.cmd("format")
    else
      neo.notify("format: " .. err, true)
    end
  end)
end

-- What would format the focused buffer.
function M.info()
  local ft = neo.bo.filetype
  local list = formatters_for(ft)
  local fos = M.config.format_on_save
  async.run(function()
    local lines = { "filetype: " .. (ft ~= "" and ft or "(none)") }
    if #list == 0 then
      lines[#lines + 1] = "formatters: none (LSP fallback)"
    end
    for _, f in ipairs(list) do
      local res = async.system({ "sh", "-c", 'command -v "$1"', "sh", f[2].cmd[1] })
      local where = res.code == 0 and res.stdout:gsub("\n$", "") or "not installed"
      lines[#lines + 1] = ("%s: %s (%s)"):format(f[1], table.concat(f[2].cmd, " "), where)
    end
    lines[#lines + 1] = "format on save: " .. (fos and ((fos.timeout_ms or 1000) .. "ms") or "off")
    neo.notify(table.concat(lines, "\n"))
  end)
end

function M.setup_plugin()
  neo.on("BufWritePre", function(ev)
    local fos = M.config.format_on_save
    if not fos or not ev.buf or #formatters_for(ev.filetype or "") == 0 then
      return
    end
    if not neo.buf.park_write(ev.buf) then
      return
    end
    local buf_id, path = resolve_buf_id(ev.buf)
    async.run(function()
      local ok, ran, err = pcall(format_coro, buf_id, path, { timeout_ms = fos.timeout_ms })
      if not ok then
        neo.notify("format: " .. tostring(ran), true)
      elseif not ran and err ~= "no formatter installed" then
        neo.notify("format: " .. err, true)
      end
      pcall(neo.buf.finish_write, buf_id)
    end)
  end)
end

return M
