local M = {}

local function split_lines(text)
  text = text:gsub("\r\n", "\n")
  local out = {}
  local pos = 1
  while true do
    local nl = text:find("\n", pos, true)
    if not nl then
      table.insert(out, text:sub(pos))
      break
    end
    table.insert(out, text:sub(pos, nl - 1))
    pos = nl + 1
  end
  return out
end

local function buf_id()
  local cur = neo.win.current()
  return neo.win.buf(cur)
end

local function err_text(res)
  if res.error and res.error ~= "" then
    return res.error
  end
  if res.stderr and res.stderr ~= "" then
    return (res.stderr:gsub("\n+$", ""))
  end
  return "exit " .. tostring(res.status)
end

function M.read(path)
  path = path or neo.path()
  if not path or path == "" then
    neo.notify("suda-read: no file name", true)
    return
  end
  local target_buf = buf_id()
  local function finish(res)
    if res.status == 0 and not res.timed_out then
      if neo.buf.valid(target_buf) then
        neo.buf.set_lines(target_buf, split_lines(res.stdout or ""))
      end
      neo.notify('read "' .. path .. '" (sudo)')
    else
      neo.notify("suda-read: " .. err_text(res), true)
    end
  end
  neo.job({ "sudo", "-n", "cat", path }, {}, function(res)
    if res.status == 0 and not res.timed_out then
      finish(res)
      return
    end
    neo.prompt({ label = "Password: ", secret = true }, function(pw)
      if not pw then
        return
      end
      neo.job({ "sudo", "-S", "-p", "", "cat", path }, { stdin = pw .. "\n" }, finish)
    end)
  end)
end

function M.write(path)
  path = path or neo.path()
  if not path or path == "" then
    neo.notify("suda-write: no file name", true)
    return
  end
  local text = neo.text()
  local function finish(res)
    if res.status == 0 and not res.timed_out then
      neo.notify('written "' .. path .. '" (sudo)')
    else
      neo.notify("suda-write: " .. err_text(res), true)
    end
  end
  neo.job({ "sudo", "-n", "tee", path }, { stdin = text }, function(res)
    if res.status == 0 and not res.timed_out then
      finish(res)
      return
    end
    neo.prompt({ label = "Password: ", secret = true }, function(pw)
      if not pw then
        return
      end
      neo.job({ "sudo", "-S", "-p", "", "tee", path }, { stdin = pw .. "\n" .. text }, finish)
    end)
  end)
end

return M
