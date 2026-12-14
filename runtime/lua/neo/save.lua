local M = {}

function M.save_or_prompt(opts)
  opts = opts or {}
  local cmd = opts.no_format and "write-raw" or "write"
  if neo.path() then
    neo.cmd(cmd)
    return
  end
  neo.prompt("Save as: ", function(path)
    if path and path ~= "" then
      neo.cmd(cmd .. " " .. path)
    end
  end)
end

return M
