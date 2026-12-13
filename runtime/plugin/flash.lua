-- Flash jumping: `f` replaces find-char-forward (rebind it in
-- init.lua with `neo.keys.normal["f"] = "find_to_forward"` to undo),
-- and `\` is the fuzzy variant. Both highlight live as you type.
neo.keys.normal["f"] = function()
  require("neo.flash").jump()
end
neo.keys.normal["\\"] = function()
  require("neo.flash").fuzzy()
end
