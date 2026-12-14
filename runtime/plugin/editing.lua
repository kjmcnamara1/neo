-- Editing plugins: comments (`ctrl-c`, `space c`, `space C`), surround
-- (`m s`/`m d`/`m r`/`m f`/`m F`/`m h`) and dial (`ctrl-a`/`ctrl-x`,
-- `g ctrl-a`/`g ctrl-x`).
require("neo.comment").setup_keys()
require("neo.surround").setup_keys()
require("neo.dial").setup_keys()
