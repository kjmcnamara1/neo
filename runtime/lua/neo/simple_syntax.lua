-- Pattern-based highlighting for common files that have no tree-sitter
-- grammar (fstab, hosts, crontab, .env, ignore files, passwd, *.conf, …).
-- Runs only when the buffer has no filetype, as extmarks re-made on
-- `BufOpen` / `TextChanged`. Add your own:
--
--   local ss = require("neo.simple_syntax")
--   ss.filenames["myrc"] = "conf"                -- reuse a definition
--   ss.defs.mine = function(line, add) ... end   -- add(s, e, group): 1-based s, e exclusive
--   ss.filenames["mine.txt"] = "mine"

local M = {}

-- Bigger buffers are left plain (every edit rescans the whole buffer).
M.max_lines = 5000

local function trim_comment(line, add, chars)
  chars = chars or "#"
  local s = line:find("^%s*[" .. chars .. "]")
  if s then
    add(s, #line + 1, "@comment")
    return ""
  end
  local c = line:find("%s[" .. chars .. "]")
  if c then
    add(c + 1, #line + 1, "@comment")
    return line:sub(1, c)
  end
  return line
end

local function fields(line, groups, add, last)
  local i = 0
  for s, f, e in line:gmatch("()(%S+)()") do
    i = i + 1
    local g = groups[i] or last
    if g then
      add(s, e, type(g) == "function" and g(f) or g)
    end
  end
end

-- A value's group: quoted, number, boolean, path or plain.
local function value_group(v)
  if v:match("^[\"'].*[\"']$") then
    return "@string"
  elseif v:match("^%-?%d+%.?%d*[kKmMgGsS%%]?$") or v:match("^0x%x+$") then
    return "@number"
  elseif v:match("^[Tt]rue$") or v:match("^[Ff]alse$") or v:match("^[Yy]es$") or v:match("^[Nn]o$")
    or v:match("^[Oo]n$") or v:match("^[Oo]ff$") then
    return "@boolean"
  elseif v:match("^[~/]") then
    return "@string.special.path"
  end
  return "@string"
end

local function variables(line, from, add)
  for s, e in line:gmatch("()%${?[%a_][%w_]*}?()", from) do
    add(s, e, "@variable")
  end
end

M.defs = {}

function M.defs.fstab(line, add)
  line = trim_comment(line, add)
  local device = function(f)
    return f:match("^%u+=") and "@constant" or "@string.special.path"
  end
  fields(line, { device, "@string.special.path", "@type", "@attribute", "@number", "@number" }, add)
end

function M.defs.crypttab(line, add)
  line = trim_comment(line, add)
  fields(line, { "@variable", "@string.special.path", "@string.special.path", "@attribute" }, add)
end

function M.defs.hosts(line, add)
  line = trim_comment(line, add)
  fields(line, { "@number", "@function" }, add, "@variable")
end

function M.defs.env(line, add)
  line = trim_comment(line, add)
  local ex, key_s, key, key_e, eq, val_s = line:match("^%s*()export%s+()([%w_.]+)()%s*()=()")
  if not ex then
    key_s, key, key_e, eq, val_s = line:match("^%s*()([%w_.]+)()%s*()=()")
  else
    add(ex, ex + 6, "@keyword")
  end
  if not key_s then
    return
  end
  add(key_s, key_e, "@variable")
  add(eq, eq + 1, "@operator")
  local v = line:sub(val_s):match("^%s*(.-)%s*$")
  if v ~= "" then
    local vs = line:find(v, val_s, true)
    add(vs, vs + #v, value_group(v))
    if not v:match("^'") then
      variables(line, vs, add)
    end
  end
end

local function crontab(with_user)
  return function(line, add)
    line = trim_comment(line, add)
    if line:match("^%s*[%w_]+%s*=") then
      return M.defs.env(line, add)
    end
    local s, at, e = line:match("^%s*()(@%a+)()")
    local groups
    if at then
      add(s, e, "@keyword")
      groups = { false }
    else
      groups = { "@number", "@number", "@number", "@number", "@number" }
    end
    if with_user then
      groups[#groups + 1] = "@type"
    end
    -- The command: everything after the schedule (and user) fields.
    local n, cmd = 0, nil
    for fs, _, fe in line:gmatch("()(%S+)()") do
      n = n + 1
      if n <= #groups then
        if groups[n] then
          add(fs, fe, groups[n])
        end
      elseif not cmd then
        cmd = fs
      end
    end
    if cmd then
      add(cmd, #line + 1, "@string")
      variables(line, cmd, add)
    end
  end
end
M.defs.crontab = crontab(false)
M.defs.system_crontab = crontab(true)

function M.defs.ignore(line, add)
  line = trim_comment(line, add)
  local neg = line:find("^%s*!")
  if neg then
    add(neg, neg + 1, "@operator")
  end
  for s, e in line:gmatch("()[%*%?%[%]]+()") do
    add(s, e, "@character.special")
  end
  for s in line:gmatch("()/") do
    add(s, s + 1, "@punctuation.delimiter")
  end
end

-- passwd, group, shadow: colon-separated fields.
function M.defs.colon(line, add)
  if line:match("^%s*#") then
    return add(1, #line + 1, "@comment")
  end
  local i, pos = 0, 1
  while pos <= #line + 1 do
    local e = line:find(":", pos, true) or (#line + 1)
    i = i + 1
    local f = line:sub(pos, e - 1)
    if f ~= "" then
      local g = i == 1 and "@variable"
        or f:match("^%d+$") and "@number"
        or f:match("^/") and "@string.special.path"
        or "@string"
      add(pos, e, g)
    end
    if e <= #line then
      add(e, e + 1, "@punctuation.delimiter")
    end
    pos = e + 1
  end
end

-- Generic `key = value` / `key value` config with `[sections]`.
function M.defs.conf(line, add)
  line = trim_comment(line, add, "#;")
  local ss, se = line:match("^%s*()%[.-%]()%s*$")
  if ss then
    return add(ss, se, "@type")
  end
  local ks, ke, op, vs = line:match("^%s*()[%w_.%-/@]+()%s*()[=:]()")
  if ks then
    add(ks, ke, "@property")
    add(op, op + 1, "@operator")
  else
    ks, ke, vs = line:match("^%s*()[%w_.%-]+()%s+()")
    if not ks then
      return
    end
    add(ks, ke, "@property")
  end
  for fs, f, fe in line:sub(vs):gmatch("()(%S+)()") do
    add(vs + fs - 1, vs + fe - 1, value_group(f))
  end
  variables(line, vs, add)
end

-- File names (basename or full path) → definition.
M.filenames = {
  fstab = "fstab", mtab = "fstab", crypttab = "crypttab",
  hosts = "hosts",
  crontab = "crontab", ["/etc/crontab"] = "system_crontab",
  [".env"] = "env", [".envrc"] = "env", environment = "env",
  [".gitignore"] = "ignore", [".dockerignore"] = "ignore", [".ignore"] = "ignore",
  [".npmignore"] = "ignore", [".prettierignore"] = "ignore", [".rgignore"] = "ignore",
  [".fdignore"] = "ignore", [".hgignore"] = "ignore",
  passwd = "colon", group = "colon", shadow = "colon", gshadow = "colon",
}

-- Lua patterns tried on the full path when no name matches.
M.patterns = {
  { "/%.env%.[^/]*$", "env" },
  { "%.env$", "env" },
  { "/cron%.d/[^/]+$", "system_crontab" },
  { "/spool/cron/", "crontab" },
  { "%.conf$", "conf" }, { "%.cfg$", "conf" }, { "rc$", "conf" },
  { "^/etc/", "conf" },
}

function M.detect(path)
  if not path then
    return nil
  end
  local name = path:match("[^/]+$")
  local def = M.filenames[path] or M.filenames[name]
  if def then
    return def
  end
  for _, p in ipairs(M.patterns) do
    if path:find(p[1]) then
      return p[2]
    end
  end
end

function M.highlight(buf, def)
  local fn = M.defs[def]
  local ns = neo.api.create_namespace("simple_syntax")
  neo.buf.clear_namespace(buf, ns)
  if not fn then
    return
  end
  local lines = neo.buf.lines(buf)
  if #lines > M.max_lines then
    return
  end
  for i, line in ipairs(lines) do
    fn(line, function(s, e, group)
      if group and e > s then
        neo.buf.set_extmark(buf, ns, i - 1, s - 1, { end_row = i - 1, end_col = e - 1, hl_group = group })
      end
    end)
  end
end

local function on(ev)
  if ev.filetype or not ev.buf or not neo.buf.valid(ev.buf) then
    return
  end
  local def = M.detect(ev.path)
  if def then
    M.highlight(ev.buf, def)
  end
end

function M.setup_plugin()
  neo.on("BufOpen", on)
  neo.on("TextChanged", on)
end

return M
