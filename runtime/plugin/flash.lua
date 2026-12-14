-- Flash jumping: `f` replaces find-char-forward (rebind it in
-- init.lua with `neo.keys.normal["f"] = "find_to_forward"` to undo),
-- and `\` is the fuzzy variant. Both highlight live as you type.
neo.keys.normal["f"] = function()
  require("neo.flash").jump()
end
neo.keys.normal["\\"] = function()
  require("neo.flash").fuzzy()
end
-- Tree-sitter nodes: `m n` labels the nodes around the cursor, `m N`
-- searches and labels the nodes around each match (flash.nvim's `S`/`R`).
neo.keys.normal["m n"] = function()
  require("neo.flash").treesitter()
end
neo.keys.normal["m N"] = function()
  require("neo.flash").treesitter_search()
end
