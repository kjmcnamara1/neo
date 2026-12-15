-- Pane management keys: resize submode and zen mode.
neo.submode = require("neo.submode").run
neo.keys.normal["ctrl-w r"] = function()
  require("neo.submode").resize()
end
neo.keys.normal["alt-z"] = function()
  require("neo.zen").toggle()
end
