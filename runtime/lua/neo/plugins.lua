-- A plugin manager in the style of lazy.nvim: declare Lua plugins (git
-- repositories, or local directories) as specs, and this installs,
-- updates and loads them, lazily when asked.
--
--   require("neo.plugins").setup({
--     "owner/repo",                                   -- github.com shorthand
--     { "owner/repo", branch = "dev" },
--     { url = "https://example.com/repo.git", name = "repo" },
--     { dir = "~/code/my-plugin" },                   -- local, not cloned
--     { "owner/big", lazy = true, keys = { "space b" },
--       dependencies = { "owner/dep" }, opts = { ... } },
--     { "owner/ft", ft = "lua", config = function(p, opts) ... end },
--   }, { root = "...", timeout_ms = 300000 })         -- opts optional
--
-- Spec fields (a subset of lazy.nvim's): [1] shorthand or path, `name`,
-- `url`, `dir`, `dependencies` (specs), `enabled`/`cond` (bool or fn),
-- `lazy`, `priority` (default 50), `branch`/`tag`/`version`/`commit`,
-- `ft`, `event`, `keys`, `cmd` (lazy triggers), `init(p)` (runs at
-- setup for every installed plugin), `config(p, opts)`, `opts` (table
-- or fn(p, opts) -> table), `main` (module whose `setup(opts)` runs
-- when there is no `config`), `build` (fn(p) or a shell string run in
-- the plugin dir after install/update changes it).
--
-- Loading a plugin means: its dependencies first, then every
-- `<dir>/plugin/**/*.lua` (sorted), then `config` or `main.setup(opts)`.
-- Start plugins (no triggers, `lazy = false`) load during `setup`;
-- others wait for their trigger: a key stub, a filetype/event autocmd
-- (`neo.on` events, plus `VeryLazy` = after the start plugins), a
-- `:Command` stub, or `require()` of one of the plugin's modules
-- (found by scanning its `lua/` plus any `main`). Installed plugin
-- dirs are also on the runtime path (Rust side), so their `queries/`,
-- `parser/` and `themes/` work, and `lua/` here via `package.path`.
--
-- Git plugins clone into `root/<name>` (`neo.plugin_root`, i.e.
-- `$XDG_DATA_HOME/neo/plugins`, unless `opts.root` says otherwise).
-- Commits are pinned in the lockfile (`<config_dir>/pack-lock.json`,
-- else `<root>/pack-lock.json`): a fresh install checks the locked
-- commit out, `update` moves to the spec's ref and rewrites the lock,
-- `restore` checks locked commits back out. Commands: `:Pack` (status
-- float), `:PackSync`, `:PackInstall [name]`, `:PackUpdate [name]`,
-- `:PackClean`, `:PackRestore`. All git work is blocking `neo.system`
-- calls (also during `init.lua`, where a missing plugin would
-- otherwise never load); failures remove the partial clone.
--
-- Plugin commands: a capitalised `:Name` no built-in claims goes to
-- `M.run_command`. A plugin loaded through a `cmd` trigger registers
-- its handler with `require("neo.plugins").register_command("Name",
-- fn)` (usually from its `plugin/` file); `fn(args)` gets the raw
-- argument string.

local M = {}

M.config = {
  root = neo.plugin_root,
  lockfile = nil,
  install_missing = true,
  timeout_ms = 300000,
  git = "git",
}
M.errors = {}

local by_name = {}
local load_order = {}
local lock = {}
local lockfile_path = nil
local cmd_plugins = {} -- command name -> plugin name (cmd triggers)
local commands = {} -- command name -> handler fn (registered by plugins)
local modules = {} -- top-level module name -> plugin name
local loader_installed = false
local default_branch_cache = {}
local ui = { buf = nil, panel = nil }

local EVENTS = {
  BufOpen = true,
  BufWritePre = true,
  BufWritePost = true,
  FileType = true,
  ModeChanged = true,
  PaneEnter = true,
  LspAttach = true,
  TermExit = true,
  TextChanged = true,
}

---------------------------------------------------------------- helpers

local function trim(s)
  return (tostring(s):gsub("^%s+", ""):gsub("%s+$", ""))
end

local function is_list(t)
  return type(t) == "table" and #t > 0
end

local function list_of(v)
  if v == nil then
    return {}
  elseif type(v) == "string" then
    return { v }
  elseif type(v) == "table" then
    return v
  end
  return { v }
end

local function say(msg, is_error)
  local ok = pcall(neo.notify, msg, is_error)
  if not ok then
    print(msg)
  end
end

local function report(msg)
  M.errors[#M.errors + 1] = msg
  print("plugins: " .. msg)
  pcall(neo.notify, "plugins: " .. msg, true)
end

local function sys(argv, opts)
  opts = opts or {}
  return neo.system(argv, {
    cwd = opts.cwd,
    timeout_ms = opts.timeout_ms or M.config.timeout_ms,
    env = { GIT_TERMINAL_PROMPT = "0" },
  })
end

local function last_line(s)
  local last = ""
  for line in tostring(s or ""):gmatch("[^\n]+") do
    if trim(line) ~= "" then
      last = trim(line)
    end
  end
  return last
end

--- `git [-C dir] args...`: stdout (trimmed) or nil + error message.
local function git(dir, args)
  local argv = { M.config.git }
  if dir then
    argv[#argv + 1] = "-C"
    argv[#argv + 1] = dir
  end
  for _, a in ipairs(args) do
    argv[#argv + 1] = a
  end
  local r = sys(argv)
  if r.status ~= 0 then
    if r.error then
      return nil, r.error
    end
    return nil, last_line(r.stderr)
  end
  return trim(r.stdout)
end

-- No process per check: opening `<path>/.` succeeds only for a directory
-- (POSIX fopen of a directory for reading; `file/.` is ENOTDIR).
local function is_dir(path)
  local f = path ~= nil and io.open(path .. "/.", "r")
  if f then
    f:close()
    return true
  end
  return false
end

local function exists(path)
  local f = io.open(path, "r")
  if f then
    f:close()
    return true
  end
  return false
end

local function read_file(path)
  local f = io.open(path, "r")
  if not f then
    return nil
  end
  local s = f:read("a")
  f:close()
  return s
end

local function write_file(path, text)
  local dir = path:match("^(.*)/[^/]*$")
  if dir then
    sys({ "mkdir", "-p", dir })
  end
  -- Temp file then rename: a failed write never truncates the old file.
  local tmp = path .. ".tmp"
  local f, err = io.open(tmp, "w")
  if not f then
    return nil, tostring(err)
  end
  local wok, werr = f:write(text)
  local cok, cerr = f:close()
  if not wok or not cok then
    os.remove(tmp)
    return nil, tostring(werr or cerr)
  end
  local rok, rerr = os.rename(tmp, path)
  if not rok then
    os.remove(tmp)
    return nil, tostring(rerr)
  end
  return true
end

local function ls(path)
  local r = sys({ "ls", "-1", path })
  if r.status ~= 0 then
    return {}
  end
  local out = {}
  for line in tostring(r.stdout):gmatch("[^\n]+") do
    out[#out + 1] = line
  end
  return out
end

local function find_lua(dir)
  if not is_dir(dir) then
    return {}
  end
  local r = sys({ "find", dir, "-type", "f", "-name", "*.lua" })
  if r.status ~= 0 then
    return {}
  end
  local out = {}
  for line in tostring(r.stdout):gmatch("[^\n]+") do
    out[#out + 1] = line
  end
  table.sort(out)
  return out
end

local function deepcopy(v)
  if type(v) ~= "table" then
    return v
  end
  local out = {}
  for k, val in pairs(v) do
    out[k] = deepcopy(val)
  end
  return out
end

--- Merge `src` into `dst` (maps merge, everything else replaces).
local function merge_into(dst, src)
  for k, v in pairs(src) do
    if type(v) == "table" and type(dst[k]) == "table" and not is_list(v) and not is_list(dst[k]) then
      merge_into(dst[k], v)
    else
      dst[k] = deepcopy(v)
    end
  end
  return dst
end

------------------------------------------------------------------- JSON
-- Just enough for the lockfile (flat objects of string maps), written
-- and read back by this manager.

local function json_escape(s)
  return (tostring(s):gsub('[%z\1-\31\\"]', function(c)
    if c == '"' then
      return '\\"'
    elseif c == "\\" then
      return "\\\\"
    elseif c == "\n" then
      return "\\n"
    elseif c == "\r" then
      return "\\r"
    elseif c == "\t" then
      return "\\t"
    end
    return string.format("\\u%04x", c:byte())
  end))
end

local function json_decode(text)
  local pos, len = 1, #text
  local parse_value
  local function ws()
    while pos <= len and text:sub(pos, pos):match("%s") do
      pos = pos + 1
    end
  end
  local function parse_string()
    pos = pos + 1 -- opening quote
    local bufs = {}
    while true do
      local c = text:sub(pos, pos)
      if c == "" then
        error("unterminated string")
      elseif c == '"' then
        pos = pos + 1
        return table.concat(bufs)
      elseif c == "\\" then
        local e = text:sub(pos + 1, pos + 1)
        pos = pos + 2
        local esc = { n = "\n", r = "\r", t = "\t", b = "\b", f = "\f", ["/"] = "/", ["\\"] = "\\", ['"'] = '"' }
        if e == "u" then
          local hex = text:sub(pos, pos + 3)
          pos = pos + 4
          local code = tonumber(hex, 16) or 63
          -- The lockfile is ASCII (commits, branches); anything wider
          -- is replaced rather than encoded.
          bufs[#bufs + 1] = code < 128 and string.char(code) or "?"
        else
          bufs[#bufs + 1] = esc[e] or e
        end
      else
        bufs[#bufs + 1] = c
        pos = pos + 1
      end
    end
  end
  parse_value = function()
    ws()
    local c = text:sub(pos, pos)
    if c == "{" then
      pos = pos + 1
      local t = {}
      ws()
      if text:sub(pos, pos) == "}" then
        pos = pos + 1
        return t
      end
      while true do
        ws()
        local k = parse_string()
        ws()
        if text:sub(pos, pos) ~= ":" then
          error("expected :")
        end
        pos = pos + 1
        t[k] = parse_value()
        ws()
        local sep = text:sub(pos, pos)
        pos = pos + 1
        if sep == "}" then
          return t
        elseif sep ~= "," then
          error("expected , or }")
        end
      end
    elseif c == "[" then
      pos = pos + 1
      local t = {}
      ws()
      if text:sub(pos, pos) == "]" then
        pos = pos + 1
        return t
      end
      while true do
        t[#t + 1] = parse_value()
        ws()
        local sep = text:sub(pos, pos)
        pos = pos + 1
        if sep == "]" then
          return t
        elseif sep ~= "," then
          error("expected , or ]")
        end
      end
    elseif c == '"' then
      return parse_string()
    elseif text:sub(pos, pos + 3) == "true" then
      pos = pos + 4
      return true
    elseif text:sub(pos, pos + 4) == "false" then
      pos = pos + 5
      return false
    elseif text:sub(pos, pos + 3) == "null" then
      pos = pos + 4
      return nil
    else
      local num = text:match("^%-?%d+[%d%.eE%+%-]*", pos)
      if not num then
        error("bad value at " .. pos)
      end
      pos = pos + #num
      return tonumber(num)
    end
  end
  local ok, v = pcall(function()
    local val = parse_value()
    return val
  end)
  if ok then
    return v
  end
  return nil
end

--- A decoded lockfile: name -> { commit = string?, branch = string? }.
local function valid_lock(t)
  if type(t) ~= "table" then
    return false
  end
  for name, e in pairs(t) do
    if type(name) ~= "string" or type(e) ~= "table" then
      return false
    end
    for _, k in ipairs({ "commit", "branch" }) do
      if e[k] ~= nil and type(e[k]) ~= "string" then
        return false
      end
    end
  end
  return true
end

-- Set when read_lock reported a bad lockfile and no save has followed:
-- that save (setup's install) stays quiet, later ones report again.
local lock_bad_reported = false

local function read_lock()
  lock = {}
  M.lock_bad = false
  lock_bad_reported = false
  if not lockfile_path then
    return
  end
  local text = read_file(lockfile_path)
  if not text then
    return
  end
  local decoded = json_decode(text)
  if valid_lock(decoded) then
    lock = decoded
  else
    -- Never overwritten while bad: it may hold the only record of the pins.
    M.lock_bad = true
    lock_bad_reported = true
    report("lockfile " .. lockfile_path .. ": invalid (not updated until fixed)")
  end
end

local function save_lock()
  if not lockfile_path then
    return
  end
  if M.lock_bad then
    if not lock_bad_reported then
      report("lockfile " .. lockfile_path .. ": invalid, not saved")
    end
    lock_bad_reported = false
    return
  end
  local names = {}
  for name in pairs(lock) do
    names[#names + 1] = name
  end
  table.sort(names)
  local lines = { "{" }
  for i, name in ipairs(names) do
    local e = lock[name]
    local fields = {}
    if e.branch then
      fields[#fields + 1] = '"branch": "' .. json_escape(e.branch) .. '"'
    end
    if e.commit then
      fields[#fields + 1] = '"commit": "' .. json_escape(e.commit) .. '"'
    end
    lines[#lines + 1] = '  "' .. json_escape(name) .. '": { ' .. table.concat(fields, ", ") .. " }"
      .. (i < #names and "," or "")
  end
  lines[#lines + 1] = "}"
  local ok, err = write_file(lockfile_path, table.concat(lines, "\n") .. "\n")
  if not ok then
    report("lockfile " .. lockfile_path .. ": " .. tostring(err))
  end
end

------------------------------------------------------------------ specs

local function basename_of(s)
  local b = tostring(s):gsub("/+$", ""):match("([^/]+)$") or tostring(s)
  return (b:gsub("%.git$", ""))
end

local function valid_name(name)
  return type(name) == "string"
    and name ~= ""
    and name ~= "."
    and name ~= ".."
    and name:find("[^%w._-]") == nil
end

local function github_url(src)
  if src:find("://") or src:sub(1, 1) == "/" or src:sub(1, 1) == "~" or src:sub(-4) == ".git" then
    return src
  end
  return "https://github.com/" .. src .. ".git"
end

local seq_next = 0

local function declare(spec)
  if type(spec) == "string" then
    spec = { spec }
  end
  if type(spec) ~= "table" then
    report("bad spec: expected a string or table, got " .. type(spec))
    return nil
  end
  local name = spec.name
  if not name then
    local src = spec[1] or spec.url or spec.dir
    if src then
      name = basename_of(src)
    end
  end
  if not valid_name(name) then
    report("bad spec: invalid plugin name " .. tostring(name))
    return nil
  end
  local p = by_name[name]
  if not p then
    seq_next = seq_next + 1
    p = {
      name = name,
      dependencies = {},
      _dep_seen = {},
      _seq = seq_next,
      priority = 50,
      keys = {},
      ft = {},
      event = {},
      cmd = {},
      loaded = false,
      installed = false,
      disabled = false,
    }
    by_name[name] = p
  end
  -- Later fragments override scalar fields and extend list fields.
  for _, k in ipairs({
    "url",
    "dir",
    "branch",
    "tag",
    "version",
    "commit",
    "main",
    "priority",
    "lazy",
    "enabled",
    "cond",
    "init",
    "config",
    "opts",
    "build",
  }) do
    if spec[k] ~= nil then
      p[k] = spec[k]
    end
  end
  if spec[1] and not spec.url and not spec.dir and not p.url and not p.dir then
    p.url = github_url(spec[1])
  end
  for _, field in ipairs({ "keys", "ft", "event", "cmd" }) do
    for _, v in ipairs(list_of(spec[field])) do
      local dup = false
      for _, old in ipairs(p[field]) do
        if old == v then
          dup = true
          break
        end
      end
      if not dup then
        p[field][#p[field] + 1] = v
      end
    end
  end
  for _, dep in ipairs(list_of(spec.dependencies)) do
    local d = declare(dep)
    if d and not p._dep_seen[d.name] then
      p._dep_seen[d.name] = true
      p.dependencies[#p.dependencies + 1] = d.name
    end
  end
  return p
end

local function has_triggers(p)
  return #p.keys > 0 or #p.ft > 0 or #p.event > 0 or #p.cmd > 0
end

local function refresh_installed(p)
  if not p.dir_path then
    p.installed = false
  elseif p.dir then
    p.installed = is_dir(p.dir_path)
  else
    p.installed = is_dir(p.dir_path) and exists(p.dir_path .. "/.git")
  end
  return p.installed
end

local function finalize()
  local root = M.config.root
  local all = {}
  for _, p in pairs(by_name) do
    all[#all + 1] = p
  end
  for _, p in ipairs(all) do
    local en = p.enabled
    if en == nil then
      en = true
    elseif type(en) == "function" then
      local ok, r = pcall(en)
      en = ok and r or false
      if not ok then
        report(p.name .. ": enabled: " .. tostring(r))
      end
    end
    local on = en and true or false
    if on and p.cond ~= nil then
      local r = p.cond
      if type(r) == "function" then
        local ok, v = pcall(r)
        on = ok and v and true or false
        if not ok then
          report(p.name .. ": cond: " .. tostring(v))
        end
      else
        on = r and true or false
      end
    end
    p.disabled = not on
    p.dir_path = p.dir or (root and (root .. "/" .. p.name) or nil)
    if p.lazy == nil then
      p._lazy = has_triggers(p)
    else
      p._lazy = p.lazy and true or false
    end
    p._verylazy = false
    for _, ev in ipairs(p.event) do
      if ev == "VeryLazy" then
        p._verylazy = true
      end
    end
  end
  -- Load order: dependencies first, then by priority (desc), then by
  -- declaration order.
  table.sort(all, function(a, b)
    if a.priority ~= b.priority then
      return a.priority > b.priority
    end
    return a._seq < b._seq
  end)
  load_order = {}
  local seen = {}
  local function visit(p)
    if seen[p.name] then
      return
    end
    seen[p.name] = true
    for _, dn in ipairs(p.dependencies) do
      local d = by_name[dn]
      if d and not d.disabled then
        visit(d)
      end
    end
    load_order[#load_order + 1] = p
  end
  for _, p in ipairs(all) do
    if not p.disabled then
      visit(p)
    end
  end
  -- Start plugins: roots are the non-lazy ones; their dependencies are
  -- forced along even when declared lazy.
  local function mark_start(p)
    if p._start or p.disabled then
      return
    end
    p._start = true
    for _, dn in ipairs(p.dependencies) do
      local d = by_name[dn]
      if d then
        mark_start(d)
      end
    end
  end
  for _, p in ipairs(all) do
    p._start = false
  end
  for _, p in ipairs(all) do
    if not p.disabled and not p._lazy then
      mark_start(p)
    end
  end
  for _, p in ipairs(all) do
    refresh_installed(p)
  end
end

--------------------------------------------------------------------- git

local function head_commit(dir)
  return git(dir, { "rev-parse", "HEAD" })
end

local function current_branch(dir)
  return git(dir, { "rev-parse", "--abbrev-ref", "HEAD" })
end

local function default_branch(url)
  if default_branch_cache[url] then
    return default_branch_cache[url]
  end
  local r = sys({ M.config.git, "ls-remote", "--symref", url, "HEAD" })
  local branch = nil
  if r.status == 0 then
    branch = tostring(r.stdout):match("ref:%s+refs/heads/(%S+)")
  end
  default_branch_cache[url] = branch
  return branch
end

local function wild_match(pat, s)
  local p = "^"
    .. pat:gsub("([%^%$%(%)%%%.%[%]%+%-%?])", "%%%1"):gsub("%*", ".*")
    .. "$"
  return s:match(p) ~= nil
end

local function num_parts(s)
  local out = {}
  for n in tostring(s):gmatch("%d+") do
    out[#out + 1] = tonumber(n)
  end
  return out
end

--- Largest tag matching a `version` pattern (`*` wildcards), or nil.
local function resolve_version(p)
  local r = sys({ M.config.git, "ls-remote", "--tags", p.url })
  if r.status ~= 0 then
    return nil, last_line(r.stderr)
  end
  local best, best_key = nil, nil
  for line in tostring(r.stdout):gmatch("[^\n]+") do
    local tag = line:match("refs/tags/(%S+)$")
    if tag and not tag:match("%^%{%}$") then
      if wild_match(p.version, tag) then
        local key = num_parts(tag)
        local better = false
        if not best then
          better = true
        else
          for i = 1, math.max(#key, #best_key) do
            local a, b = key[i] or 0, best_key[i] or 0
            if a ~= b then
              better = a > b
              break
            end
          end
          if not better and #key == #best_key then
            better = tag > best
          end
        end
        if better then
          best, best_key = tag, key
        end
      end
    end
  end
  if not best then
    return nil, "no tag matches version " .. p.version
  end
  return best
end

--- Records p's commit in the lockfile (git plugins only).
local function record_lock(p)
  if p.dir then
    return
  end
  local commit = head_commit(p.dir_path)
  if not commit then
    return
  end
  local entry = { commit = commit }
  local b = current_branch(p.dir_path)
  if b and b ~= "HEAD" then
    entry.branch = b
  elseif p.branch then
    entry.branch = p.branch
  end
  lock[p.name] = entry
end

local function run_build(p)
  if type(p.build) == "function" then
    local ok, e = pcall(p.build, p)
    if not ok then
      report(p.name .. ": build: " .. tostring(e))
    end
  elseif type(p.build) == "string" then
    local r = sys({ "/bin/sh", "-c", p.build }, { cwd = p.dir_path })
    if r.status ~= 0 then
      report(p.name .. ": build: " .. last_line(r.stderr))
    end
  end
end

--- Checks out p's ref in its (already cloned/fetched) dir.
local function checkout(p)
  if p.commit then
    local _, e = git(p.dir_path, { "checkout", "-q", p.commit })
    return e == nil, e
  end
  if p.tag then
    local _, e = git(p.dir_path, { "checkout", "-q", p.tag })
    return e == nil, e
  end
  if p.version then
    local tag, e = resolve_version(p)
    if not tag then
      return false, e
    end
    local _, ce = git(p.dir_path, { "checkout", "-q", tag })
    return ce == nil, ce
  end
  local branch = p.branch
  if not branch then
    branch = current_branch(p.dir_path)
    if not branch or branch == "HEAD" then
      branch = default_branch(p.url)
    end
  end
  if not branch then
    return false, "cannot determine branch"
  end
  local _, e = git(p.dir_path, { "checkout", "-q", branch })
  if e then
    -- No local branch yet: check the remote-tracking one out.
    local _, e2 = git(p.dir_path, { "checkout", "-q", "origin/" .. branch })
    if e2 then
      return false, e2
    end
    return true
  end
  local _, re = git(p.dir_path, { "reset", "-q", "--hard", "origin/" .. branch })
  if re then
    return false, re
  end
  return true
end

--- Whether install may replace `path`: an empty directory, or a git
--- checkout with nothing uncommitted. Anything else may be the user's.
local function replaceable(path)
  local r = sys({ "ls", "-A", path })
  if r.status ~= 0 then
    return false, last_line(r.stderr)
  end
  local entries = "\n" .. trim(r.stdout) .. "\n"
  if entries == "\n\n" then
    return true
  end
  if not entries:find("\n.git\n", 1, true) then
    return false, "not a git checkout"
  end
  local st = sys({ M.config.git, "--git-dir=" .. path .. "/.git", "--work-tree=" .. path, "status", "--porcelain" })
  if st.status ~= 0 then
    return false, "git status: " .. (st.error or last_line(st.stderr))
  end
  if trim(st.stdout) ~= "" then
    return false, "uncommitted changes"
  end
  return true
end

local function install_one(p)
  if p.disabled or p.dir then
    return false
  end
  if not M.config.root then
    report(p.name .. ": no plugin root (pass { root = ... } to setup)")
    return false
  end
  refresh_installed(p)
  if p.installed then
    return false
  end
  if sys({ "ls", "-Ad", p.dir_path }).status == 0 then
    local ok, why = replaceable(p.dir_path)
    if not ok then
      report(p.name .. ": " .. p.dir_path .. " is in the way (" .. why .. "); move it to reinstall")
      return false
    end
    sys({ "rm", "-rf", p.dir_path }) -- an empty dir or a clean partial clone
  end
  sys({ "mkdir", "-p", M.config.root })
  local argv = { M.config.git, "clone", "-q" }
  local branch_arg = p.branch or p.tag
  if p.version and not p.version:find("%*") then
    branch_arg = p.version
  end
  if branch_arg then
    argv[#argv + 1] = "--branch"
    argv[#argv + 1] = branch_arg
  end
  argv[#argv + 1] = p.url
  argv[#argv + 1] = p.dir_path
  local r = sys(argv)
  if r.status ~= 0 then
    sys({ "rm", "-rf", p.dir_path })
    report(p.name .. ": clone: " .. (r.error or last_line(r.stderr)))
    return false
  end
  -- Pin: an explicit ref, else the lockfile's commit, else the clone.
  local target = p.commit or p.tag
  if not target and p.version then
    local tag, e = resolve_version(p)
    if not tag then
      report(p.name .. ": " .. tostring(e))
      sys({ "rm", "-rf", p.dir_path })
      return false
    end
    target = tag
  end
  if not target and not p.branch and lock[p.name] and lock[p.name].commit then
    target = lock[p.name].commit
  end
  if target then
    local _, e = git(p.dir_path, { "checkout", "-q", target })
    if e then
      report(p.name .. ": checkout " .. target .. ": " .. e)
      sys({ "rm", "-rf", p.dir_path })
      return false
    end
  elseif p.branch and lock[p.name] and lock[p.name].commit then
    local _, e = git(p.dir_path, { "checkout", "-q", lock[p.name].commit })
    if e then
      report(p.name .. ": checkout lock: " .. e)
      sys({ "rm", "-rf", p.dir_path })
      return false
    end
  end
  record_lock(p)
  refresh_installed(p)
  run_build(p)
  return true
end

local function update_one(p)
  if p.disabled or p.dir then
    return false
  end
  refresh_installed(p)
  if not p.installed then
    return install_one(p)
  end
  -- checkout() may `reset --hard`: never over edits to tracked files.
  -- Untracked files (build output) survive a reset, so they don't count.
  local dirty, se = git(p.dir_path, { "status", "--porcelain", "--untracked-files=no" })
  if se or dirty ~= "" then
    report(p.name .. ": " .. (se and ("git status: " .. se) or "uncommitted changes; commit or discard them to update"))
    return false
  end
  local before = head_commit(p.dir_path)
  local _, fe = git(p.dir_path, { "fetch", "origin", "--tags", "--force" })
  if fe then
    report(p.name .. ": fetch: " .. fe)
    return false
  end
  local ok, e = checkout(p)
  if not ok then
    report(p.name .. ": checkout: " .. tostring(e))
    return false
  end
  local after = head_commit(p.dir_path)
  record_lock(p)
  if before ~= after then
    run_build(p)
    return true
  end
  return false
end

------------------------------------------------------------------ loading

local function guess_main(name)
  return (name:gsub("%.nvim$", ""):gsub("^nvim%-", ""))
end

local function run_init(p)
  if p._init_done then
    return
  end
  p._init_done = true
  if type(p.init) == "function" then
    local ok, e = pcall(p.init, p)
    if not ok then
      report(p.name .. ": init: " .. tostring(e))
    end
  end
end

local function resolve_opts(p)
  if p._opts ~= nil then
    return p._opts
  end
  local opts = {}
  if type(p.opts) == "table" then
    opts = merge_into({}, p.opts)
  end
  if type(p.opts) == "function" then
    local ok, r = pcall(p.opts, p, opts)
    if not ok then
      report(p.name .. ": opts: " .. tostring(r))
    elseif type(r) == "table" then
      opts = r
    end
  end
  p._opts = opts
  return opts
end

local function add_package_path(p)
  refresh_installed(p)
  if not p.installed then
    return
  end
  local lua_dir = p.dir_path .. "/lua"
  if is_dir(lua_dir) and not package.path:find(lua_dir, 1, true) then
    package.path = lua_dir .. "/?.lua;" .. lua_dir .. "/?/init.lua;" .. package.path
  end
end

local function register_modules(p)
  if p.main then
    modules[p.main] = p.name
    modules[p.main:match("^[^.]+")] = p.name
  end
  refresh_installed(p)
  if not p.installed then
    return
  end
  for _, entry in ipairs(ls(p.dir_path .. "/lua")) do
    if entry:sub(-4) == ".lua" then
      local mod = entry:sub(1, -5)
      if mod ~= "init" then
        modules[mod] = p.name
      end
    elseif is_dir(p.dir_path .. "/lua/" .. entry) then
      modules[entry] = p.name
    end
  end
end

local function install_loader()
  if loader_installed or not package.loaders then
    return
  end
  loader_installed = true
  table.insert(package.loaders, 1, function(modname)
    local pname = modules[modname] or modules[tostring(modname):match("^[^.]+")]
    if not pname then
      return nil
    end
    local p = by_name[pname]
    if not p or p.disabled or p.loaded or p._loading then
      return nil
    end
    M.load(p)
    return nil -- fall through: the file loader finds `lua/<mod>.lua` now
  end)
end

function M.load(name)
  local p = type(name) == "table" and name or by_name[tostring(name)]
  if not p or p.disabled then
    return false
  end
  if p.loaded then
    return true
  end
  if p._loading then
    return false
  end
  for _, dn in ipairs(p.dependencies) do
    local d = by_name[dn]
    if d and not d.disabled then
      M.load(d)
    end
  end
  refresh_installed(p)
  if not p.installed then
    report(p.name .. ": not installed (" .. p.dir_path .. ")")
    return false
  end
  p._loading = true
  run_init(p)
  add_package_path(p)
  for _, file in ipairs(find_lua(p.dir_path .. "/plugin")) do
    local chunk, e = loadfile(file)
    if not chunk then
      report(p.name .. ": " .. file .. ": " .. tostring(e))
    else
      local ok, err = pcall(chunk)
      if not ok then
        report(p.name .. ": " .. file .. ": " .. tostring(err))
      end
    end
  end
  local opts = resolve_opts(p)
  if type(p.config) == "function" then
    local ok, e = pcall(p.config, p, opts)
    if not ok then
      report(p.name .. ": config: " .. tostring(e))
    end
  elseif p.config == true or p.opts ~= nil then
    local main = p.main or guess_main(p.name)
    local ok, mod = pcall(require, main)
    if not ok then
      report(p.name .. ": main " .. main .. ": " .. tostring(mod))
    elseif type(mod) == "table" and type(mod.setup) == "function" then
      local ok2, e = pcall(mod.setup, opts)
      if not ok2 then
        report(p.name .. ": " .. main .. ".setup: " .. tostring(e))
      end
    elseif p.config == true then
      report(p.name .. ": main " .. main .. " has no setup()")
    end
  end
  p.loaded = true
  p._loading = false
  return true
end

local SCOPES = { normal = true, extend = true, insert = true, explorer = true, terminal = true }

local function redispatch(lhs, scope, stub, count)
  for _, km in ipairs(neo.keymaps()) do
    if km.mode == scope and km.keys == lhs and km.fn and km.fn ~= stub then
      km.fn(count)
      return
    end
  end
end

local function register_key(p, entry)
  local lhs, handler, modes, desc
  if type(entry) == "string" then
    lhs = entry
    modes = { "normal" }
  elseif type(entry) == "table" then
    lhs = entry[1]
    handler = entry[2] or entry.rhs
    desc = entry.desc
    modes = entry.mode and list_of(entry.mode) or { "normal" }
  end
  if type(lhs) ~= "string" then
    report(p.name .. ": bad keys entry")
    return
  end
  for _, scope in ipairs(modes) do
    if not SCOPES[scope] then
      report(p.name .. ": bad key mode " .. tostring(scope))
    else
      local stub
      stub = function(count)
        M.load(p)
        if type(handler) == "function" then
          handler(count)
        elseif type(handler) == "string" then
          neo.action(handler)
        else
          redispatch(lhs, scope, stub, count)
        end
      end
      neo.keys[scope][lhs] = { stub, desc = desc or ("load " .. p.name) }
    end
  end
end

local function register_triggers(p)
  for _, k in ipairs(p.keys) do
    register_key(p, k)
  end
  for _, ft in ipairs(p.ft) do
    neo.on("FileType", {
      pattern = ft,
      callback = function()
        M.load(p)
      end,
    })
  end
  for _, ev in ipairs(p.event) do
    if ev ~= "VeryLazy" then
      if EVENTS[ev] then
        neo.on(ev, function()
          M.load(p)
        end)
      else
        report(p.name .. ": unknown event " .. tostring(ev))
      end
    end
  end
  for _, c in ipairs(p.cmd) do
    cmd_plugins[tostring(c)] = p.name
  end
end

local function load_starts()
  for _, p in ipairs(load_order) do
    if p._start and not p.loaded then
      M.load(p)
    end
  end
end

-------------------------------------------------------------------- ops

local function sorted_plugins()
  return load_order
end

function M.install(name)
  local summary = { installed = {}, errors = {} }
  local targets = name and { by_name[name] } or sorted_plugins()
  local before = #M.errors
  for _, p in ipairs(targets) do
    if p and not p.disabled and not p.dir then
      if install_one(p) then
        summary.installed[#summary.installed + 1] = p.name
        add_package_path(p)
        register_modules(p)
      end
    end
  end
  for i = before + 1, #M.errors do
    summary.errors[#summary.errors + 1] = M.errors[i]
  end
  save_lock()
  return summary
end

function M.update(name)
  local summary = { updated = {}, errors = {} }
  local targets = name and { by_name[name] } or sorted_plugins()
  local before = #M.errors
  for _, p in ipairs(targets) do
    if p and not p.disabled and not p.dir then
      if update_one(p) then
        summary.updated[#summary.updated + 1] = p.name
      end
    end
  end
  for i = before + 1, #M.errors do
    summary.errors[#summary.errors + 1] = M.errors[i]
  end
  save_lock()
  return summary
end

function M.clean()
  local removed = {}
  if not is_dir(M.config.root) then
    return { removed = removed }
  end
  -- A local `dir` plugin may live under the root under another name.
  local keep = {}
  for _, p in pairs(by_name) do
    if p.dir_path then
      keep[(p.dir_path:gsub("/+$", ""))] = true
    end
  end
  local root = M.config.root:gsub("/+$", "")
  for _, entry in ipairs(ls(M.config.root)) do
    local path = root .. "/" .. entry
    if valid_name(entry) and not by_name[entry] and not keep[path] then
      if is_dir(path) then
        local r = sys({ "rm", "-rf", path })
        if r.status == 0 then
          removed[#removed + 1] = entry
          lock[entry] = nil
        else
          report("clean " .. entry .. ": " .. last_line(r.stderr))
        end
      end
    end
  end
  save_lock()
  return { removed = removed }
end

function M.restore()
  local restored, errors = {}, {}
  for _, p in ipairs(sorted_plugins()) do
    if not p.disabled and not p.dir then
      local entry = lock[p.name]
      refresh_installed(p)
      if not entry or not entry.commit then
        local msg = p.name .. ": no lockfile entry (run :Pack install)"
        errors[#errors + 1] = msg
        report(msg)
      elseif not p.installed then
        local msg = p.name .. ": not installed (run :Pack install)"
        errors[#errors + 1] = msg
        report(msg)
      else
        local _, fe = git(p.dir_path, { "fetch", "origin", "--tags", "--force" })
        if fe then
          local msg = p.name .. ": fetch: " .. fe
          errors[#errors + 1] = msg
          report(msg)
        else
          local _, e = git(p.dir_path, { "checkout", "-q", entry.commit })
          if e then
            local msg = p.name .. ": checkout " .. entry.commit .. ": " .. e
            errors[#errors + 1] = msg
            report(msg)
          else
            restored[#restored + 1] = p.name
          end
        end
      end
    end
  end
  return { restored = restored, errors = errors }
end

function M.sync(name)
  local summary = { installed = {}, updated = {}, removed = {} }
  if name and by_name[name] then
    local p = by_name[name]
    if not p.disabled and not p.dir then
      if not refresh_installed(p) then
        if install_one(p) then
          summary.installed[#summary.installed + 1] = p.name
        end
      elseif update_one(p) then
        summary.updated[#summary.updated + 1] = p.name
      end
    end
  else
    local i = M.install()
    summary.installed = i.installed
    local u = M.update()
    summary.updated = u.updated
  end
  local c = M.clean()
  summary.removed = c.removed
  load_starts()
  return summary
end

function M.get(name)
  return by_name[name]
end

function M.list()
  local out = {}
  for i, p in ipairs(load_order) do
    out[i] = p
  end
  return out
end

---------------------------------------------------------------- setup/UI

function M.setup(specs, opts)
  opts = opts or {}
  if type(specs) ~= "table" then
    error("plugins: setup expects a list of specs")
  end
  M.config.root = opts.root or neo.plugin_root or M.config.root
  -- The root is only needed to clone git plugins into; a setup of
  -- local `dir` plugins (or only disabled ones) works without one.
  if opts.timeout_ms then
    M.config.timeout_ms = opts.timeout_ms
  end
  if opts.git then
    M.config.git = opts.git
  end
  if opts.install_missing ~= nil then
    M.config.install_missing = opts.install_missing and true or false
  end
  if opts.lockfile then
    lockfile_path = opts.lockfile
  elseif neo.config_dir then
    lockfile_path = neo.config_dir .. "/pack-lock.json"
  elseif M.config.root then
    lockfile_path = M.config.root .. "/pack-lock.json"
  end
  for _, spec in ipairs(specs) do
    declare(spec)
  end
  finalize()
  read_lock()
  if M.config.install_missing then
    M.install()
  end
  lock_bad_reported = false
  finalize()
  install_loader()
  -- `package.path` in reverse load order, so dependencies come first.
  for i = #load_order, 1, -1 do
    add_package_path(load_order[i])
  end
  for _, p in ipairs(load_order) do
    register_modules(p)
    if refresh_installed(p) then
      run_init(p)
    end
    register_triggers(p)
  end
  load_starts()
  for _, p in ipairs(load_order) do
    if p._verylazy and not p.disabled then
      M.load(p)
    end
  end
  return M
end

local function status_lines()
  local lines = {
    "Plugins (" .. #load_order .. ")   [q] close  [r] refresh",
    "",
  }
  for _, p in ipairs(load_order) do
    refresh_installed(p)
    local state
    if p.disabled then
      state = "disabled"
    elseif not p.installed then
      state = "not installed"
    elseif p.loaded then
      state = "loaded"
    elseif p._lazy then
      state = "lazy"
    else
      state = "not loaded"
    end
    local ref = p.commit or p.tag or p.version or p.branch or ""
    local commit = p.installed and head_commit(p.dir_path) or (lock[p.name] and lock[p.name].commit)
    local where = p.url or p.dir_path
    lines[#lines + 1] = string.format(
      "%-24s %-20s %-6s %-12s %s",
      p.name,
      ref,
      commit and commit:sub(1, 6) or "-",
      state,
      where
    )
  end
  if #M.errors > 0 then
    lines[#lines + 1] = ""
    lines[#lines + 1] = "Errors:"
    for _, e in ipairs(M.errors) do
      lines[#lines + 1] = "  " .. e
    end
  end
  return lines
end

local function refresh_ui()
  if ui.buf then
    local ok = pcall(neo.buf.set_lines, ui.buf, status_lines())
    if not ok then
      ui.buf, ui.panel = nil, nil
    end
  end
end

function M.status()
  if ui.panel and neo.win.valid(ui.panel) then
    neo.win.close(ui.panel)
  end
  ui.buf, ui.panel = nil, nil
  local buf = neo.buf.create({ name = "Pack", readonly = true, lines = status_lines() })
  local r = neo.win.open({ float = { width = 0.8, height = 0.8 }, title = "Pack", { buf = buf } })
  ui.buf, ui.panel = buf, r.id
  neo.buf.keys(buf, "normal", "q", function()
    if ui.panel and neo.win.valid(ui.panel) then
      neo.win.close(ui.panel)
    end
  end)
  neo.buf.keys(buf, "normal", "r", function()
    refresh_ui()
  end)
  return buf
end

function M.register_command(name, fn)
  commands[tostring(name)] = fn
end

function M.run_command(name, args)
  args = args or ""
  if commands[name] then
    commands[name](args)
    return true
  end
  local pname = cmd_plugins[name]
  if not pname then
    say("unknown command: " .. name, true)
    return false
  end
  M.load(pname)
  if commands[name] then
    commands[name](args)
    return true
  end
  say("plugins: " .. pname .. " loaded but registered no :" .. name .. " handler", true)
  return false
end

local function summarize(kind, names)
  if #names == 0 then
    say("plugins: " .. kind .. ": nothing")
  else
    say("plugins: " .. kind .. ": " .. table.concat(names, ", "))
  end
end

function M.command(args)
  args = trim(args or "")
  local sub, rest = args:match("^(%S+)%s*(.-)$")
  sub = (sub or ""):lower()
  rest = trim(rest or "")
  if args == "" then
    sub, rest = "", ""
  end
  local name = rest ~= "" and rest or nil
  if sub == "" or sub == "status" then
    M.status()
  elseif sub == "sync" then
    local s = M.sync(name)
    summarize("installed", s.installed)
    summarize("updated", s.updated)
    summarize("removed", s.removed)
  elseif sub == "install" then
    local s = M.install(name)
    load_starts()
    summarize("installed", s.installed)
  elseif sub == "update" then
    local s = M.update(name)
    summarize("updated", s.updated)
  elseif sub == "clean" then
    local s = M.clean()
    summarize("removed", s.removed)
  elseif sub == "restore" then
    local s = M.restore()
    summarize("restored", s.restored)
  elseif sub == "load" then
    if not name then
      say("plugins: :Pack load <name>", true)
    elseif not M.load(name) then
      say("plugins: could not load " .. name, true)
    end
  else
    say("plugins: unknown :Pack subcommand " .. sub .. " (status|sync|install|update|clean|restore|load)", true)
  end
  refresh_ui()
end

return M
