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
  -- Snacks-style sidebars: the list over its preview, docked.
  left = { dock = "left", size = 40, box = "column", { pane = "list", weight = 2 }, { pane = "preview", weight = 1 } },
  right = { dock = "right", size = 40, box = "column", { pane = "list", weight = 2 }, { pane = "preview", weight = 1 } },
  bottom = { dock = "bottom", size = 0.4, box = "column", { pane = "list", weight = 2 }, { pane = "preview", weight = 1 } },
  -- VS Code's quick opener: a centred box with the preview on top.
  vscode = { float = { width = 0.7, height = 0.6 }, box = "column", { pane = "preview", weight = 1 }, { pane = "list", weight = 2 } },
  -- Small box for code actions and the like.
  code_action = { float = { width = 0.45, height = 0.35 }, box = "row", { pane = "list", weight = 2 }, { pane = "preview", weight = 1 } },
}
