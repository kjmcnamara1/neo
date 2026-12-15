-- `space R`: move (rename) the current file; language servers are told.
neo.keys.normal["space R"] = {
  function()
    neo.prompt("move to: ", function(path)
      if path ~= "" then
        neo.cmd("move " .. path)
      end
    end)
  end,
  desc = "move file",
}
