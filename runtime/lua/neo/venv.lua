-- Python virtualenv selector (venv-selector.nvim style): `space v` picks
-- a venv under the project or `$WORKON_HOME`/`~/.virtualenvs`, points the
-- Python language servers at its interpreter and restarts them.
local M = {}

M.current = nil

local function contains(list, x)
  for _, v in ipairs(list) do
    if v == x then
      return true
    end
  end
  return false
end

-- Interpreters (`…/bin/python`) of the venvs found.
function M.find()
  local roots = { neo.cwd() }
  local home = os.getenv("HOME")
  roots[#roots + 1] = os.getenv("WORKON_HOME") or (home and home .. "/.virtualenvs")
  local out, seen = {}, {}
  for _, root in ipairs(roots) do
    local res = neo.system({
      "find", root, "-maxdepth", "4", "-path", "*/node_modules", "-prune", "-o",
      "-path", "*/bin/python", "-print",
    }, { timeout_ms = 2000 })
    for p in (res.stdout or ""):gmatch("[^\n]+") do
      local venv = p:gsub("/bin/python$", "")
      if not seen[venv] then
        seen[venv] = true
        out[#out + 1] = venv
      end
    end
  end
  table.sort(out)
  return out
end

-- Uses `venv`: servers get its interpreter in their settings and restart.
function M.activate(venv)
  M.current = venv
  local python = venv .. "/bin/python"
  for _, s in ipairs(neo.lsp_servers()) do
    if contains(s.languages, "python") then
      neo.api.lsp_config(s.name, {
        settings = { python = { pythonPath = python, venvPath = venv:match("^(.*)/[^/]+$") } },
      })
    end
  end
  -- Nothing to restart when no server serves this buffer yet.
  pcall(neo.cmd, "lsp-restart")
  neo.toast("venv: " .. venv)
end

function M.pick()
  local items = {}
  for _, v in ipairs(M.find()) do
    items[#items + 1] = { text = v }
  end
  if #items == 0 then
    return neo.notify("no virtualenvs found")
  end
  require("neo.picker").pick({
    title = "Python venvs",
    items = items,
    confirm = function(p, item)
      p:close()
      if item then
        M.activate(item.text)
      end
    end,
  })
end

return M
