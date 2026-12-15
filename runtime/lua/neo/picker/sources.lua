-- Built-in picker sources. A source is a table of picker options: `items`
-- (a list, or a function of the picker returning one) or `finder` (a
-- function filling `picker.buf` with `neo.items.*`), plus defaults such as
-- `title`, `layout` or `confirm`.

local M = {}

local SEV = { error = "Error", warn = "Warn", info = "Info", hint = "Hint" }

local function rel(path)
  local root = neo.cwd()
  if path:sub(1, #root + 1) == root .. "/" then
    return path:sub(#root + 2)
  end
  return path
end

local function pretty_path(path)
  local home = os.getenv("HOME")
  if not home or home == "" then
    return path
  end
  if home ~= "/" then
    home = home:gsub("/+$", "")
  end
  if path == home then
    return "~"
  elseif home ~= "/" and path:sub(1, #home + 1) == home .. "/" then
    return "~" .. path:sub(#home + 1)
  end
  return path
end

M.files = {
  title = "Files",
  finder = function(p)
    neo.items.files(p.buf, { cwd = p.opts.cwd, hidden = p.opts.hidden, ignored = p.opts.ignored })
  end,
}

M.grep = {
  title = "Grep",
  live = true,
  finder = function(p)
    neo.items.grep(p.buf, {
      cwd = p.opts.cwd,
      hidden = p.opts.hidden,
      ignored = p.opts.ignored,
      live = true,
      pattern = neo.items.query(p.buf) or p.opts.pattern,
    })
  end,
}

local function delete_buffers(p, force)
  local items = p:selected()
  if #items == 0 then
    local cur = p:current()
    if cur then
      items = { cur }
    end
  end
  if #items == 0 then
    return
  end
  local errs = {}
  local any = false
  for _, item in ipairs(items) do
    if item.buf then
      local ok, err = pcall(neo.buf.delete, item.buf, { force = force })
      if ok then
        any = true
      else
        errs[#errs + 1] = tostring(err):gsub("^lua: ", "")
      end
    end
  end
  if any then
    p:refresh()
  end
  if #errs > 0 then
    neo.notify(table.concat(errs, "; "), true)
  end
end

M.buffers = {
  title = "Buffers",
  items = function()
    local out = {}
    for _, b in ipairs(neo.buffers()) do
      local segs = { { b.name } }
      if b.modified then
        segs[#segs + 1] = { " [+]", "PickerKind" }
      end
      local dir = b.path and rel(b.path):match("^(.*)/[^/]*$")
      if dir then
        segs[#segs + 1] = { "  " .. dir, "PickerDir" }
      end
      out[#out + 1] = { segments = segs, buf = b.id, current = b.current }
    end
    return out
  end,
  keys = {
    d = function(p)
      delete_buffers(p, false)
    end,
    D = function(p)
      delete_buffers(p, true)
    end,
  },
}

local function delete_spaces(p, force)
  local items = p:selected()
  if #items == 0 then
    local cur = p:current()
    if cur then
      items = { cur }
    end
  end
  if #items == 0 then
    return
  end
  local rest, current = {}, {}
  for _, item in ipairs(items) do
    if item.space then
      if item.current then
        current[#current + 1] = item
      else
        rest[#rest + 1] = item
      end
    end
  end
  for _, item in ipairs(current) do
    rest[#rest + 1] = item
  end
  local errs = {}
  local any = false
  for _, item in ipairs(rest) do
    local ok, err = pcall(neo.space.close, item.space, { force = force })
    if ok then
      any = true
    else
      errs[#errs + 1] = tostring(err):gsub("^lua: ", "")
    end
  end
  if any and p.panel and neo.win.valid(p.panel) then
    p:refresh()
  end
  if #errs > 0 then
    neo.notify(table.concat(errs, "; "), true)
  end
end

M.workspaces = {
  title = "Workspaces",
  layout = "select",
  items = function()
    local list = neo.spaces()
    table.sort(list, function(a, b)
      if a.current ~= b.current then
        return not a.current
      end
      local al, bl = a.last_used or 0, b.last_used or 0
      if al ~= bl then
        return al > bl
      end
      return a.id < b.id
    end)
    local out = {}
    for _, s in ipairs(list) do
      local segs = { { s.name } }
      if s.current then
        segs[#segs + 1] = { " *", "PickerKind" }
      end
      if s.modified then
        segs[#segs + 1] = { " [+]", "PickerKind" }
      end
      if s.branch then
        segs[#segs + 1] = { "  " .. s.branch, "StatusLineBranch" }
      end
      segs[#segs + 1] = { "  " .. pretty_path(s.root), "PickerDir" }
      out[#out + 1] = {
        segments = segs,
        space = s.id,
        name = s.name,
        root = s.root,
        current = s.current,
      }
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    if item and item.space then
      neo.space.switch(item.space)
    end
  end,
  keys = {
    d = function(p)
      delete_spaces(p, false)
    end,
    D = function(p)
      delete_spaces(p, true)
    end,
    a = function(p)
      p:close()
      neo.prompt("Workspace path: ", function(path)
        path = path:match("^%s*(.-)%s*$")
        if path == "" then
          return
        end
        local ok, err = pcall(neo.space.open, path)
        if not ok then
          neo.notify(tostring(err):gsub("^lua: ", ""), true)
        end
      end)
    end,
    ["ctrl-v"] = false,
    ["ctrl-s"] = false,
    ["alt-enter"] = false,
  },
}

local function diag_item(d, target)
  local sev = SEV[d.severity] or "Error"
  local item = {
    segments = { { sev:upper():sub(1, 4) .. " ", "Diagnostic" .. sev }, { (d.message:gsub("\n", " ")) } },
    pos = { d.range[1], d.range[2] },
    end_pos = { d.range[3], d.range[4] },
  }
  for k, v in pairs(target) do
    item[k] = v
  end
  return item
end

M.diagnostics = {
  title = "Diagnostics",
  items = function(p)
    local out = {}
    for _, d in ipairs(neo.diagnostics(0, 2 ^ 31)) do
      out[#out + 1] = diag_item(d, { buf = p.origin_buf })
    end
    return out
  end,
}

M.diagnostics_workspace = {
  title = "Workspace diagnostics",
  items = function()
    local out = {}
    for _, d in ipairs(neo.diagnostics_all()) do
      local item = diag_item(d, { file = d.file })
      table.insert(item.segments, 1, { rel(d.file) .. ":" .. (d.range[1] + 1) .. " ", "PickerDir" })
      out[#out + 1] = item
    end
    return out
  end,
}

local function lsp(kind, title, live)
  return {
    title = title,
    live = live,
    finder = function(p)
      neo.items.lsp(p.buf, kind)
    end,
  }
end

M.lsp_references = lsp("references", "References")
M.lsp_symbols = lsp("document_symbols", "Symbols")
M.lsp_workspace_symbols = lsp("workspace_symbols", "Workspace symbols", true)
M.lsp_incoming_calls = lsp("incoming_calls", "Incoming calls")
M.lsp_outgoing_calls = lsp("outgoing_calls", "Outgoing calls")

-- Items already in `opts.buf` (multi-result goto).
M.locations = { title = "Locations" }

local function apply_option(p, opt, value)
  local in_list = p.panel and neo.win.valid(p.panel) and neo.win.current() == p.panes.list
  local row = in_list and neo.selections()[1].head[1] or 0
  local ok, err = pcall(neo.cmd, "set " .. opt.name .. " " .. tostring(value))
  if not ok then
    local msg = tostring(err):match("^([^\n]*)"):gsub("^runtime error: ", ""):gsub("^lua: ", "")
    neo.notify(msg, true)
    return
  end
  if p.panel and neo.win.valid(p.panel) then
    p:refresh()
    if neo.win.current() == p.panes.list then
      local shown = neo.items.shown(p.buf)
      local target
      for i, it in ipairs(shown) do
        if it.option and it.option.name == opt.name then
          target = i - 1
          break
        end
      end
      if not target and #shown > 0 then
        target = math.min(row, #shown - 1)
      end
      if target then
        neo.set_selections({ { cursor = { target, 0 } } })
      end
    end
  end
end

local function step_option(delta)
  return function(p)
    local item = p:current()
    if not item or not item.option then
      return
    end
    local opt = item.option
    if opt.type == "bool" then
      apply_option(p, opt, not opt.value)
    elseif opt.type == "int" then
      apply_option(p, opt, math.max(opt.min, math.min(opt.max, opt.value + delta)))
    end
  end
end

M.options = {
  title = "Options",
  layout = { float = { width = 0.7, height = 0.6 }, "list" },
  items = function()
    local opts = neo.options()
    local name_w, val_w = 0, 5
    for _, o in ipairs(opts) do
      name_w = math.max(name_w, #o.name)
      val_w = math.max(val_w, #tostring(o.value))
    end
    local out = {}
    for _, o in ipairs(opts) do
      local val = tostring(o.value)
      local val_group = o.type ~= "bool" and "PickerKind" or (o.value and "StatusLineAdded" or "PickerDir")
      local desc = o.description
      if o.type == "int" then
        desc = desc .. " (" .. o.min .. "-" .. o.max .. ")"
      end
      out[#out + 1] = {
        segments = {
          { o.name .. string.rep(" ", name_w - #o.name + 2) },
          { val, val_group },
          { string.rep(" ", val_w - #val + 2) },
          { desc, "PickerDir" },
        },
        option = o,
      }
    end
    return out
  end,
  confirm = function(p, item)
    if not item or not item.option then
      return
    end
    local opt = item.option
    if opt.type == "bool" then
      apply_option(p, opt, not opt.value)
    else
      local range = opt.type == "int" and (" (" .. opt.min .. "-" .. opt.max .. ")") or ""
      neo.prompt(opt.name .. range .. " [" .. opt.value .. "]: ", function(val)
        val = val:match("^%s*(.-)%s*$")
        if val ~= "" then
          apply_option(p, opt, val)
        end
      end)
    end
  end,
  keys = {
    ["ctrl-a"] = step_option(1),
    ["ctrl-x"] = step_option(-1),
    r = function(p)
      local item = p:current()
      if item and item.option then
        apply_option(p, item.option, item.option.default)
      end
    end,
  },
}

-- Every bound key sequence; confirm runs its action (or Lua function).
M.keymaps = {
  title = "Keymaps",
  items = function()
    local maps = neo.keymaps()
    local key_w = 0
    for _, k in ipairs(maps) do
      key_w = math.max(key_w, #k.keys)
    end
    local out = {}
    for _, k in ipairs(maps) do
      out[#out + 1] = {
        segments = {
          { k.mode .. string.rep(" ", 10 - #k.mode), "PickerDir" },
          { k.keys .. string.rep(" ", key_w - #k.keys + 2), "PickerKind" },
          { k.desc },
        },
        keymap = k,
      }
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    local k = item and item.keymap
    if not k then
      return
    end
    if k.fn then
      k.fn()
    elseif not pcall(neo.action, k.desc) then
      neo.notify(k.keys .. ": " .. k.desc .. " needs a key")
    end
  end,
}

-- The focused pane's breadcrumbs (dropbar's pick): a directory opens the
-- explorer there, the file its top, a symbol jumps to it.
M.breadcrumbs = {
  title = "Breadcrumbs",
  layout = "select",
  items = function(p)
    local out, dir = {}, neo.cwd()
    local crumbs = neo.breadcrumbs()
    for i, c in ipairs(crumbs) do
      local item = { segments = { { string.rep("  ", i - 1) }, { c.text, c.pos and "PickerKind" or "PickerDir" } } }
      if c.pos then
        item.buf, item.pos = p.origin_buf, c.pos
      else
        dir = dir .. "/" .. c.text
        item.file = dir
      end
      out[#out + 1] = item
    end
    return out
  end,
}

M.pickers = {
  title = "Pickers",
  layout = "select",
  items = function()
    local names = {}
    for name in pairs(M) do
      if name ~= "locations" then
        names[#names + 1] = name
      end
    end
    table.sort(names)
    local out = {}
    for _, n in ipairs(names) do
      out[#out + 1] = { text = n, source = n }
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    if item then
      require("neo.picker").pick(item.source)
    end
  end,
}

return M
