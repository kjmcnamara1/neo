# TODO

- [ ] Plan 15: async Lua and a responsive server thread (`docs/superpowers/plans/2026-12-15-neo-plan-15-async-lua.md`).
- [ ] Plan 16: cheap scrolling, terminal scroll ops + incremental pane render (`docs/superpowers/plans/2026-12-15-neo-plan-16-scroll-redraw.md`).
- [ ] Scrollable popups: the which-key box cuts off entries past the window height.
- [ ] Expand `~` in paths, for `:` path completion and the path commands (`:e`, `:w`, …).
- [ ] Completion for the `/` and `?` search prompts.
- [x] Undercurl and underline colour (`sp`) in `Style`, so diagnostics can draw a coloured squiggle instead of a plain underline.
- [x] A `NormalNC` group for unfocused panes (nvim's inactive-window background, onenord's `fade_nc`).
- [ ] `Added`, `Removed` and `Changed` groups for the explorer's git colours to link to by default, as snacks does.
- [ ] LSP semantic tokens drawn with `@lsp.type.*` / `@lsp.mod.*` / `@lsp.typemod.*` groups.
- [ ] Mouse: right and middle clicks, double-click to select a word, and middle-click to close a bufferline tab.
- [x] Mouse: clicks, drags and the wheel are forwarded to programs running in a terminal buffer that turn on mouse reporting (htop, vim); middle/right buttons are not (they close tabs).
- [ ] Mouse: a way to turn off mouse capture, so the terminal emulator's own selection works without shift-drag.
- [ ] Terminal buffer names: follow the foreground process outside Linux (it is read from `/proc` now).
