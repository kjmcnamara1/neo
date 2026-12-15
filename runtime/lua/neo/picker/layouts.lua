-- Picker layouts: `neo.win.open` specs whose panes are the placeholders
-- "list" and "preview". A layout without "preview" never previews. A
-- placeholder may be `{ pane = "list", weight = 2 }`, and a nested box
-- `weight`, to size it within its box (shares are relative; default 1).
return {
  default = { float = { width = 0.8, height = 0.8 }, box = "row", "list", "preview" },
  vertical = { float = { width = 0.6, height = 0.8 }, box = "column", "list", "preview" },
  ivy = { dock = "bottom", size = 0.4, box = "row", { pane = "list", weight = 2 }, { pane = "preview", weight = 3 } },
  sidebar = { dock = "left", size = 40, "list" },
  select = { float = { width = 0.5, height = 0.4 }, "list" },
}
