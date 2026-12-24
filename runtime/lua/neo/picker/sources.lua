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
    neo.items.files(p.buf, {
      cwd = p.opts.cwd,
      hidden = p.opts.hidden,
      ignored = p.opts.ignored,
      exclude = p.opts.exclude,
      filename_first = p.opts.filename_first,
    })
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
      if b.listed then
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
  local rest, current, remote_entries = {}, {}, {}
  local saw_peer = false
  for _, item in ipairs(items) do
    if item.remote_entry then
      remote_entries[#remote_entries + 1] = item
    elseif item.peer then
      saw_peer = true
    elseif item.space then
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
  for _, item in ipairs(remote_entries) do
    local ok, err = pcall(neo.remote.disconnect, item.remote)
    if ok then
      any = true
    else
      errs[#errs + 1] = tostring(err):gsub("^lua: ", "")
    end
  end
  for _, item in ipairs(rest) do
    local ok, err = pcall(neo.space.close, item.space, { force = force })
    if ok then
      any = true
    else
      errs[#errs + 1] = tostring(err):gsub("^lua: ", "")
    end
  end
  if saw_peer then
    errs[#errs + 1] = "cannot delete remote space from here"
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
  items = function(p)
    if p and not p._remotes_refreshed then
      p._remotes_refreshed = true
      pcall(neo.remote.refresh)
    end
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
      local segs = {}
      if s.peer and s.host then
        segs[#segs + 1] = { s.host .. ":", "StatusLineSession" }
      end
      segs[#segs + 1] = { s.name }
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
        space = (not s.peer) and s.id or nil,
        peer = s.peer or false,
        remote = s.remote,
        name = s.name,
        root = s.root,
        current = s.current,
      }
    end
    for _, r in ipairs(neo.remotes()) do
      if r.state ~= "connected" or #(r.spaces or {}) == 0 then
        local segs = {
          { r.name .. ":", "StatusLineSession" },
          { r.state, r.state == "error" and "DiagnosticError" or "PickerDir" },
        }
        if r.error then
          segs[#segs + 1] = { "  " .. r.error, "DiagnosticError" }
        else
          segs[#segs + 1] = { "  " .. r.host, "PickerDir" }
        end
        out[#out + 1] = {
          segments = segs,
          remote_entry = true,
          remote = r.name,
          name = r.name,
          root = r.host,
          current = false,
        }
      end
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    if not item then
      return
    end
    local ok, err
    if item.remote_entry then
      ok, err = pcall(neo.remote.connect, item.remote)
    elseif item.peer then
      ok, err = pcall(neo.space.switch, { remote = item.remote, space = item.name })
    elseif item.space then
      ok, err = pcall(neo.space.switch, item.space)
    else
      return
    end
    if not ok then
      neo.notify(tostring(err):gsub("^lua: ", ""), true)
    end
  end,
  keys = {
    d = function(p)
      delete_spaces(p, false)
    end,
    D = function(p)
      delete_spaces(p, true)
    end,
    c = function(p)
      p:close()
      neo.prompt("Remote host ([user@]host): ", function(host)
        host = host:match("^%s*(.-)%s*$")
        if host == "" then
          return
        end
        local ok, err = pcall(neo.remote.connect, host)
        if not ok then
          neo.notify(tostring(err):gsub("^lua: ", ""), true)
        end
      end)
    end,
    r = function(p)
      pcall(neo.remote.refresh)
      if p.panel and neo.win.valid(p.panel) then
        p:refresh()
      end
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

-- Every action: name, description, the `:` commands and keys that run it.
-- Confirm runs it (an action that reads a typed key says so instead).
M.actions = {
  title = "Actions",
  layout = { float = { width = 0.8, height = 0.7 }, "list" },
  items = function()
    local acts = neo.actions()
    local name_w, cmd_w = 0, 0
    local rows = {}
    for _, a in ipairs(acts) do
      local cmds = {}
      for _, c in ipairs(a.commands) do
        cmds[#cmds + 1] = ":" .. c
      end
      local keys = {}
      for _, k in ipairs(a.keys) do
        keys[#keys + 1] = k.mode == "normal" and k.keys or (k.mode .. ":" .. k.keys)
      end
      local row = { action = a, cmds = table.concat(cmds, " "), keys = table.concat(keys, "  ") }
      name_w = math.max(name_w, #a.name)
      cmd_w = math.max(cmd_w, #row.cmds)
      rows[#rows + 1] = row
    end
    local out = {}
    for _, r in ipairs(rows) do
      local a = r.action
      out[#out + 1] = {
        segments = {
          { a.name .. string.rep(" ", name_w - #a.name + 2), "PickerKind" },
          { a.desc .. "  " },
          { r.cmds .. (r.cmds ~= "" and "  " or ""), "PickerDir" },
          { r.keys, "Special" },
        },
        name = a.name,
      }
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    if item and item.name and not pcall(neo.action, item.name) then
      neo.notify(item.name .. " needs a key")
    end
  end,
}

-- Every bound key sequence; confirm runs its action (or Lua function).
M.keymaps = {
  title = "Keymaps",
  layout = { float = { width = 0.8, height = 0.7 }, "list" },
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

-- Spaces under their other name.
M.projects = M.workspaces

M.recent = {
  title = "Recent files",
  items = function()
    local out = {}
    for _, path in ipairs(neo.recent_files()) do
      out[#out + 1] = { segments = { { rel(path) } }, file = path }
    end
    return out
  end,
}

M.command_history = {
  title = "Command history",
  layout = "select",
  items = function()
    local out = {}
    local h = neo.prompt_history()
    for i = #h, 1, -1 do
      out[#out + 1] = { text = h[i], cmd = h[i] }
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    if item then
      local ok, err = pcall(neo.cmd, item.cmd)
      if not ok then
        neo.notify(tostring(err):gsub("^lua: ", ""):gsub("^runtime error: ", ""), true)
      end
    end
  end,
}

M.jumps = {
  title = "Jumps",
  layout = "select",
  items = function()
    local out = {}
    for _, j in ipairs(neo.jumps()) do
      local segs = { { rel(j.path or "?") } }
      segs[#segs + 1] = { ":" .. (j.pos[1] + 1) .. ":" .. (j.pos[2] + 1), "PickerPos" }
      out[#out + 1] = { segments = segs, buf = j.buf, pos = j.pos }
    end
    return out
  end,
}

M.marks = {
  title = "Marks",
  layout = "select",
  items = function()
    local out = {}
    for _, m in ipairs(neo.marks()) do
      out[#out + 1] = {
        segments = {
          { m.name, "PickerKind" },
          { "  " .. rel(m.path) .. ":" .. (m.pos[1] + 1), "PickerDir" },
        },
        file = m.path,
        pos = m.pos,
      }
    end
    return out
  end,
}

-- The focused buffer's undo chain (root to the redoable future). Confirm
-- steps `earlier`/`later` along it; the row is a one-line diff stat.
M.undo = {
  title = "Undo history",
  layout = "select",
  items = function(p)
    local out = {}
    for _, r in ipairs(neo.undo_history()) do
      local add, del, first = 0, 0, nil
      for _, c in ipairs(r.changes) do
        del = del + (c.end_pos[1] - c.pos[1])
        if c.text ~= "" then
          add = add + select(2, c.text:gsub("\n", "")) + 1
          first = first or c.text:match("[^\n]*")
        end
      end
      local pos = r.changes[1] and r.changes[1].pos or { 0, 0 }
      local segs = { { ("rev %-3d"):format(r.idx), "PickerKind" } }
      if r.current then
        segs[#segs + 1] = { " current", "PickerKind" }
      end
      segs[#segs + 1] = { ("  +%d -%d"):format(add, del), "PickerDir" }
      if first and first ~= "" then
        segs[#segs + 1] = { "  +" .. first:sub(1, 40), "DiffAdd" }
      end
      out[#out + 1] = { segments = segs, rev = r.idx, buf = p.origin_buf, pos = pos }
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    if not item then
      return
    end
    local hist, cur, target = neo.undo_history(), nil, nil
    for i, r in ipairs(hist) do
      if r.current then
        cur = i
      end
      if r.idx == item.rev then
        target = i
      end
    end
    if cur and target and cur ~= target then
      local cmd = target < cur and ("earlier " .. (cur - target)) or ("later " .. (target - cur))
      local ok, err = pcall(neo.cmd, cmd)
      if not ok then
        neo.notify(tostring(err):gsub("^lua: ", ""), true)
      end
    end
  end,
}

M.filetypes = {
  title = "Filetypes",
  layout = "select",
  items = function(p)
    local cur = neo.bo.filetype
    local out = {}
    for _, ft in ipairs(neo.filetypes()) do
      local segs = { { ft } }
      if ft == cur then
        segs[#segs + 1] = { " *", "PickerKind" }
      end
      out[#out + 1] = { segments = segs, ft = ft }
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    if item then
      neo.bo.filetype = item.ft
    end
  end,
}

M.highlights = {
  title = "Highlights",
  items = function()
    local out = {}
    for _, h in ipairs(neo.highlights()) do
      local detail = {}
      if h.link then
        detail[#detail + 1] = "-> " .. h.link
      end
      if h.fg then
        detail[#detail + 1] = "fg=" .. h.fg
      end
      if h.bg then
        detail[#detail + 1] = "bg=" .. h.bg
      end
      if h.sp then
        detail[#detail + 1] = "sp=" .. h.sp
      end
      if h.attrs then
        detail[#detail + 1] = h.attrs
      end
      out[#out + 1] = {
        segments = {
          { h.name .. "  " },
          { h.name, h.name },
          { "  " .. table.concat(detail, " "), "PickerDir" },
        },
        hl_name = h.name,
        hl_detail = detail,
      }
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    if item then
      neo.show_popup({ item.hl_name, unpack(item.hl_detail) })
    end
  end,
}

-- Applying a theme is the preview: the picker stays open on the new
-- colours, `esc` closes it.
M.themes = {
  title = "Themes",
  layout = "select",
  items = function()
    local names, cur = neo.themes()
    local out = {}
    for _, n in ipairs(names) do
      local segs = { { n } }
      if n == cur then
        segs[#segs + 1] = { " *", "PickerKind" }
      end
      out[#out + 1] = { segments = segs, theme = n }
    end
    return out
  end,
  confirm = function(p, item)
    if not item then
      return
    end
    local ok, err = pcall(neo.api.set_theme, item.theme)
    if not ok then
      neo.notify(tostring(err):gsub("^lua: ", ""), true)
      return
    end
    p:refresh()
  end,
}

local SEV_GROUP = { error = "DiagnosticError", warn = "DiagnosticWarn", info = "DiagnosticInfo" }

M.notifications = {
  title = "Notifications",
  items = function()
    local out = {}
    local h = neo.toast_history()
    for i = #h, 1, -1 do
      local t = h[i]
      local segs = {
        { "[" .. t.level .. "] ", SEV_GROUP[t.level] },
        { (t.msg:gsub("%s+", " ")):sub(1, 80) },
      }
      if t.title then
        segs[#segs + 1] = { "  " .. t.title, "PickerDir" }
      end
      out[#out + 1] = { segments = segs, note = t }
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    if item then
      local lines = { ("[%s]%s"):format(item.note.level, item.note.title and (" " .. item.note.title) or "") }
      for line in (item.note.msg .. "\n"):gmatch("(.-)\n") do
        lines[#lines + 1] = line
      end
      neo.show_popup(lines)
    end
  end,
}

M.icons = {
  title = "Icons",
  items = function()
    local out = {}
    for _, ic in ipairs(neo.icons.list()) do
      out[#out + 1] = {
        segments = {
          { ic.glyph .. " " },
          { ic.name },
          { "  " .. ic.color, "PickerDir" },
        },
        icon = ic,
      }
    end
    return out
  end,
  confirm = function(p, item)
    p:close()
    if item then
      neo.notify(item.icon.glyph .. " " .. item.icon.name .. " " .. item.icon.color)
    end
  end,
}

local function have(cmd)
  return neo.system({ "sh", "-c", 'command -v "$1"', "sh", cmd }).code == 0
end

local function system_lines(cmd)
  local res = neo.system(cmd)
  if res.error or res.code ~= 0 then
    return nil, res.error or (res.stderr:match("[^\n]+") or ("exit " .. res.code))
  end
  return res.stdout
end

local function open_terminal_cmd(cmd)
  local term = require("neo.terminal")
  term.close()
  term.open({ cmd = cmd, layout = { float = { width = 0.8, height = 0.8 } } })
end

local man_cache
M.man = {
  title = "Manual pages",
  items = function()
    if man_cache then
      return man_cache
    end
    if not have("man") then
      neo.notify("man: not found", true)
      return {}
    end
    local text, err = system_lines({ "man", "-k", "." })
    if not text then
      neo.notify("man: " .. tostring(err), true)
      return {}
    end
    local out = {}
    for line in (text .. "\n"):gmatch("(.-)\n") do
      local rest, desc = line:match("^%s*(.-)%s+-%s+(.*)$")
      if rest then
        local name = rest:match("^([^%s]+)")
        local sec = rest:match("%(([%w]+)%)") or ""
        if name then
          out[#out + 1] = {
            segments = {
              { name .. " (" .. sec .. ")", "PickerKind" },
              { "  " .. desc },
            },
            man = name,
            section = sec,
          }
        end
      end
    end
    man_cache = out
    return out
  end,
  confirm = function(p, item)
    p:close()
    if item then
      open_terminal_cmd("man " .. item.section .. " " .. item.man)
    end
  end,
}

return M
