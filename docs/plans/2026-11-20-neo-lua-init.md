# neo Plan 4: Lua runtime and `init.lua`

**Goal:** Embed LuaJIT (mlua) in the server. A user `init.lua` sets options and binds keys (to action names, `:` commands or Lua functions), and `:lua <code>` runs Lua against the current window.

**Architecture:** One Lua state per session, owned by `Session` and run on the server's main thread. Lua never holds `&mut Session` past a call: every entry into Lua (running `init.lua`, a bound function, `:lua`) goes through `lua::with_host`, which installs the `neo.*` callbacks as `mlua::Scope` functions borrowing a `Host` (`Init` with a staging `LuaLayer`, or `Run` with the session and window). Callbacks stashed by Lua and called later fail cleanly ("callback destructed"). Lua functions bound to keys live in a registry table; the keymap stores `Action::CallLua(index)`, so `core` stays Lua-free apart from `Session` owning the state.

**Tech Stack:** `mlua` with `luajit`, `vendored` (hermetic builds, no system LuaJIT needed) and `send` (the `Server` moves to a thread in tests).

**Spec:** Roadmap item 4 in Plan 1's "Context & Decisions". The user said "just dive in"; scope is my call. The user confirmed TOML `false` as the unbind value (already shipped in Plan 3).

## Global Constraints

- Layer precedence, lowest to highest: built-in default < `config.toml` < `init.lua` < env < `--set` < `:set`. Lua keys apply after TOML keys.
- Config directory: `$XDG_CONFIG_HOME/neo` (if absolute), else `$HOME/.config/neo`. It holds `config.toml`, `init.lua` and `lua/` (on `package.path`). Missing files mean defaults.
- `:reload-config` re-reads both files. `init.lua` runs in a fresh Lua state. A file that errors is rejected whole: its previous layer (and Lua state) stays and the error shows as `init.lua: <error>` (TOML stays `config: <error>`).
- Lua can't run from Lua: `neo.cmd("lua ...")` inside a Lua call is an error, so one `Host` borrow is ever live.
- No protocol change: `CallLua`/`EvalLua` never cross the wire.

## Lua API

```lua
neo.o.tab_width = 2              -- Lua options layer; nil clears; reads give the effective value
neo.keys.normal["ctrl-s"] = ":w" -- action name or :command
neo.keys.normal["g d"] = nil     -- unbind (false also unbinds)
neo.keys.insert["ctrl-j"] = function(count) neo.cmd("w") end
neo.cmd("vsplit")                -- run a : command line (leading ':' optional)
neo.action("move_line_down")     -- run a named action
neo.notify("hi")                 -- message line; neo.notify(msg, true) shows an error
neo.text() neo.path() neo.mode() -- focused buffer text, path (or nil), "normal"/"insert"/"extend"
```

`neo.keys.*` and `neo.o` work in `init.lua` and at runtime. The window functions error during `init.lua` (no window). The key rules from `config.toml` apply: insert bindings are single keys and can't be find/replace, and unmodified digits 1-9 can't start a Normal/Extend binding.

## Tasks

1. **Shared key-entry rules.** Move `KeyEntry`, the scope-name table and the insert/digit checks from `config.rs` into `bindings.rs` (`Scope::from_name`, `check_entry`), so TOML and Lua share them.
2. **Config directory.** `paths::config_dir()` replaces `config_path()`. `Session::load_config(dir)` loads `config.toml` and `init.lua`. `rebuild_config` rebuilds keymaps from defaults + TOML keys + Lua keys and recomputes every window's options from `[config, lua, env, cli, set]`.
3. **Lua runtime (`src/lua.rs`).** State creation (`neo` table, proxies, `package.path`, function registry), `with_host`, the API above, and error flattening to one line.
4. **Actions.** `Action::CallLua(usize)` (count passed as the argument) and `Action::EvalLua(String)` (`:lua <code>`). Both create the Lua state lazily when no `init.lua` was loaded.
5. **Docs.** README configuration section and CLAUDE.md.

Tests: `lua.rs` unit tests through the `Fx` fixture (options, binding a function and pressing the key, unbinding with `nil`, rejected `init.lua` keeps the previous layer, `:lua` errors, Lua-from-Lua refused, window functions erroring in init). One multiplexer test path keeps using `load_config` with a directory.

## Known omissions

- Built-in plugins. They need rendering hooks (statusline) and item buffers (pickers, file tree) from Plans 5 and 7. `require` already finds user modules under `lua/`.
- Events/autocommands (`neo.on("write", ...)`), user-defined `:` commands, a buffer-editing API beyond actions, and reading key bindings back from `neo.keys`.
- No time limit on Lua code. A Lua infinite loop hangs the server and every client (LuaJIT count hooks don't fire inside JIT traces, so a hook wouldn't be reliable).
- `print` goes to the server log (stderr), not the message line. Use `neo.notify`.
- The Lua state uses mlua's safe standard library (`ffi` and `debug` excluded).
