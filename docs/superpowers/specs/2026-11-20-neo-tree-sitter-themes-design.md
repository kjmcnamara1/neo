# neo Plan 5a: Tree-sitter Highlighting and Themes — Design

Status: draft for approval · 2026-11-20

## Intent

neo has no syntax highlighting. The user lives in Neovim and has customized
it with their own tree-sitter queries (`~/.config/nvim/after/queries`). They
want neo's highlighting to follow **Neovim's conventions** so those queries,
and nvim-treesitter's query set, work in neo unchanged. They want themes both
as TOML files and as Lua that sets highlight groups, with nvim-style
namespaces.

Plan 5 on the roadmap ("tree-sitter highlights/injections/textobjects")
is split. **5a (this doc):** grammar install, highlights, injections, query
overrides, themes, highlight namespaces. **5b (later):** textobjects
(nvim-treesitter-textobjects queries and key bindings).

## Goals

1. Grammars load **at runtime** as native shared objects. No grammar is
   compiled into neo.
2. neo can install grammars itself, using nvim-treesitter as the source of
   parser pins and query files (Helix-style install model, nvim's sources).
3. Query files follow nvim's runtimepath rules, including `; extends` and
   `; inherits:`. The user's own queries override or extend the installed
   ones.
4. The query dialect is nvim's: nvim-treesitter's capture names, predicates
   and directives, plus custom predicates defined in Lua.
5. Themes are TOML files, overridable from `config.toml` and Lua, built on
   one highlight-group model with namespaces.
6. Truecolor output.

The user's four files under `~/.config/nvim/after/queries` are the
acceptance fixture. Copied into `~/.config/neo/queries/`, they must load and
apply, given a Lua definition of `is-mise?`. `xonsh` is not in
nvim-treesitter. It is declared as a user grammar and auto-installed like
every other grammar. See
"User grammars and auto-install".

## Non-goals (5a)

- Textobjects (5b), folds, indents, `locals.scm`, conceal, spell.
- An in-editor `:ts-install` command. Installing is a CLI action, plus
  automatic background install on first use.
- Helix themes or Helix queries.
- WebAssembly grammars.
- A 256-color fallback for RGB colors (see Known omissions).

## Anti-goals

- A parser or a query that misbehaves must never lose user data or wedge the
  server. A bad query file is an error message, not a crash. Highlighting
  that runs too long gives up, and the text shows unstyled.
- neo must never require Neovim to be installed.

## Constraints from the existing system

- The server renders and clients are thin. Highlighting is computed on the
  server thread inside `render_window`, which takes `&Session`.
- Every edit is a `ChangeSet` over a char-indexed `ropey::Rope`. Tree-sitter
  wants byte offsets and `(row, byte-column)` points.
- Config layering: built-in → `config.toml` → `init.lua` → per-window layers,
  recomputed through `Session::rebuild_config` / `recompute_options`. A bad
  file is rejected whole and the previous layer is kept. `Session::new` reads
  no files, so tests stay hermetic.
- Lua runs on the server thread. Every entry goes through `with_host`. Lua
  can't re-enter Lua (`Session.in_lua`).
- Any wire-type change bumps `PROTOCOL_VERSION` (to 5).
- The current `config.rs` test rejects a `[theme]` table. Top-level `theme`
  becomes a string key, so that test changes.

## Approaches considered

1. **Grammars compiled in** (Zed's built-in languages). Hermetic and simple,
   but a fixed language set, and adding a language means rebuilding neo.
   Rejected by the user: grammars load at runtime.
2. **Search path only.** neo only looks for `parser/*.so` and
   `queries/` in a list of directories, and installing is left to Neovim or
   to the `tree-sitter` CLI. Least code, but neo would depend on nvim, and an
   nvim upgrade could silently break it.
3. **Search path plus a neo installer (chosen).** Same lookup as 2, plus
   `neo --install-grammar`, which fetches pinned grammars and nvim-treesitter
   queries into neo's own data directory. This is Helix's install model fed
   by nvim-treesitter's data.
4. **WebAssembly grammars** (Zed's extensions). Sandboxed and portable, but
   it adds wasmtime, and nobody publishes wasm builds of nvim-treesitter's
   grammars. Rejected.

Query and theme conventions: **nvim's** (user's choice) over Helix's.
Reusing Helix's themes was traded for keeping the user's queries working.

## Design

### Runtime path

An ordered list of directories, each of which may contain `parser/` and
`queries/`:

1. `$XDG_CONFIG_HOME/neo` (the config dir; user queries live here)
2. `$XDG_DATA_HOME/neo/site` (where the installer writes)
3. entries from the top-level `config.toml` key `runtimepath = [...]`,
   appended in order, with `~` expanded. Example:
   `runtimepath = ["~/.local/share/nvim/site"]` to reuse nvim's parsers.

*(Builder's call: the key name and format. The user agreed to an opt-in for
nvim's parsers.)*

Tests get an explicit runtime path. `Session::new` reads nothing.

### Installer: `neo --install-grammar <lang>...`

- Runs in the client process. It needs no server and talks to none. It prints
  progress to stdout and exits non-zero on any failure. It reads
  `config.toml` (and nothing from `init.lua`; see "User grammars") to find
  user grammar entries.
- **Fetching uses `git`** for everything, so any git host works: `git init`,
  `git fetch --depth 1 origin <revision>`, `git checkout FETCH_HEAD`, with
  the default branch when there is no revision. The required tools are
  `git` and `tree-sitter`. Missing tools give one clear error each, naming
  the tool.
- neo pins one **nvim-treesitter commit** as a constant in its source. The
  installer fetches that commit into `$XDG_CACHE_HOME/neo/nvim-treesitter`,
  unless it is already there.
- It reads `lua/nvim-treesitter/parsers.lua` by evaluating it in a fresh,
  library-less Lua state (the file is a pure `return { ... }`). From each
  entry it uses `install_info.{url, revision, location, generate,
  generate_from_json}` and `requires`.
- A language's source is the user's `[grammar.<lang>]` entry if there is
  one, else nvim-treesitter's entry. A language in neither is an error.
- For each requested language, plus the languages in `requires` and
  query-only languages reached by `; inherits:`:
  - fetch the grammar repo at the revision
  - in `location`, if set: run `tree-sitter generate` when `generate` is true
    (passing the ABI neo's tree-sitter crate expects), then
    `tree-sitter build -o <tmp>.so`
  - install to `site/parser/<lang>.so` by write-to-temp-then-rename, so a
    running server that has the old `.so` mapped is unaffected. Record the
    installed revision (the resolved commit) in
    `site/parser-info/<lang>.revision`.
  - for nvim-treesitter languages, copy `runtime/queries/<lang>/*.scm` to
    `site/queries/<lang>/`. Copy all kinds; only highlights and injections
    are used in 5a. User grammars bring no queries. The user keeps them in
    `~/.config/neo/queries/<lang>/`, or the entry names a `queries`
    directory inside the grammar repo to copy from (as some grammar repos
    ship `queries/`). *(Builder's call: the `queries` field.)*
- `--install-grammar` with no languages reinstalls every language already
  present in `site/parser/`. *(Builder's call; it doubles as "update".)*
- A running server sees new parsers the next time it needs a language it
  hasn't loaded, after an auto-install finishes, or after `:reload-config`,
  which clears the language cache.

### User grammars and auto-install

The user registers grammars that nvim-treesitter lacks. Their own example is
xonsh, from `FoamScience/tree-sitter-xonsh`.

```toml
# config.toml
[grammar.xonsh]
url = "https://github.com/FoamScience/tree-sitter-xonsh"
revision = "<commit>"   # optional: the default branch when omitted
# location, generate, generate_from_json, requires: as in parsers.lua
# queries = "queries"   # optional: copy query files from this repo dir
```

Lua mirrors it: `neo.api.add_grammar("xonsh", { url = ..., ... })`. It goes
in the Lua layer above `config.toml`, rebuilt on reload. A user entry with
the same name as an nvim-treesitter language overrides it.

**Auto-install (user requirement):** one switch for **every** grammar,
whether it comes from nvim-treesitter or a user entry:

```toml
# config.toml (top level)
auto_install = true   # default true
```

Lua: `neo.api.set_auto_install(bool)`, in the Lua layer. *(Builder's call:
the default is true, since the user wants grammars installed without a manual
step. With `false`, only `neo --install-grammar` installs.)*

When it is on and a buffer needs a language that has a source (a user entry
or nvim-treesitter's list), the server installs that language in the
background if its parser is missing from every runtime-path directory, or if
neo's own installed copy records a revision different from the source's
pinned revision. The second case covers a neo upgrade that bumps the
nvim-treesitter pin. A parser found in a `runtimepath` directory neo didn't
install, such as nvim's, counts as present and is never replaced. To
install, the server:

- It spawns `neo --install-grammar <lang>` as a child process (the same
  executable, `std::env::current_exe`). The child's output goes to the server
  log. A thread waits for the child and posts a completion event on the
  server's existing `mpsc` channel. The server thread never blocks.
- At most one child runs at a time. Further requests wait in FIFO order
  (deduplicated by language), and the next starts when the running one
  ends. Every install, manual or not, holds an exclusive `flock` on
  `<cache>/install.lock`, so a manual `neo --install-grammar` and the
  server's child never share the cache at once.
- The child needs the grammar entry. Entries from `config.toml` are read by
  the child itself. For entries from Lua, the server passes the entry
  through a hidden argument (`--grammar-spec <json>`). *(Builder's call: the
  mechanism.)*
- While it runs, every terminal window with a pane showing that language
  says `installing grammar xonsh…` on its message line. On success: `grammar xonsh installed`, the
  language cache entry is cleared, and affected buffers are parsed and
  redrawn. On failure, the message is `treesitter: install xonsh failed: <last
  line of stderr>` (full output in the log), and that language is not
  retried until `:reload-config`.
- At most one install per language is in flight. Other buffers wanting it
  wait for the same result.
- If `git` or `tree-sitter` is missing, the first attempt reports it, for
  example `treesitter: install python failed: git not found`. Nothing is
  retried until `:reload-config`, so the user isn't flooded with messages.
- Auto-install runs grammar code: `tree-sitter generate` can run the
  grammar's `grammar.js`, and the build compiles its C. This is the same
  trust nvim-treesitter's auto-install asks for: grammar sources are
  nvim-treesitter's pinned list or entries the user declared. Config files
  are already trusted (`init.lua` runs code).

### Loading a language

- Lazily, on the first buffer that needs it: find `parser/<lang>.so` in the
  first runtime-path directory that has it, load it with `libloading`, and
  call `tree_sitter_<lang>`. Library handles are kept for the session's
  lifetime, because unloading a library a tree still references is unsound.
- An ABI outside the range of neo's tree-sitter crate is reported as
  `treesitter: <lang>: parser ABI N unsupported (neo supports A–B)`.
  Failures are cached until `:reload-config`, so a missing parser is reported
  once, not on every keystroke.
- Loading a native library is `unsafe`. It runs arbitrary code, exactly as in
  Neovim and Helix. Accepted.

### Filetypes

A buffer's language comes from its path:

- a built-in table of common extensions and file names (`rs`→rust,
  `py`→python, `Makefile`→make, …)
- overridden by `config.toml`:

  ```toml
  [filetype.extension]
  xsh = "xonsh"
  [filetype.filename]
  ".bashrc" = "bash"
  ```

- and by Lua `neo.api.filetype_add({ extension = {...}, filename = {...} })`,
  which mirrors `vim.filetype.add`.

A language with no parser leaves the buffer unhighlighted, with no message.
*(Builder's call: the missing-parser behavior and the tables' exact
contents.)* `:w <newpath>` re-detects the language.

### Query resolution (nvim rules)

For a language and kind (`highlights`, `injections`):

1. Collect `queries/<lang>/<kind>.scm` from every runtime-path directory, in
   order.
2. The **base** is the first file whose first lines lack a `; extends`
   modeline. A user file without `; extends` therefore replaces the
   installed one.
3. Every `; extends` file is appended after the base, in runtime-path order.
4. `; inherits: a,b` (on the base or an extending file) prepends the resolved
   `<kind>` query of `a` and `b`. As in nvim, a parenthesized name
   (`; inherits: (jsx)`) is included only at the top level (the language
   being resolved directly), and skipped when the file is itself being
   inherited. A file with `; inherits:` and no `; extends` is a base file. A
   file whose inherits list names its own language is an extending file, and
   that name is skipped (not a cycle). Cycles are an error.
5. Compile once per (lang, kind) and cache until `:reload-config`. A compile
   error is reported as `query: <lang>/<kind>: <file>:<line>: <msg>`. That
   language is then unhighlighted, and other languages still work.

### Predicates and directives

The set that nvim-treesitter's highlights and injections queries use:

- Predicates (each with its `not-` form): `eq?`, `any-of?`, `match?`
  (vim regex: translate the subset nvim-treesitter uses to Rust `regex`),
  `lua-match?` (Lua patterns), `contains?`, `has-ancestor?`,
  `has-parent?`, `kind-eq?`.
- Directives: `set!` (`priority`, `injection.language`,
  `injection.combined`, `injection.include-children`, `injection.self`,
  `injection.parent`; other keys are kept as metadata and ignored),
  `offset!`, `gsub!` (Lua pattern), `trim!`.
- Unknown predicates make the match fail, and the query loads with a single
  warning per name. Unknown directives are ignored. This way a query using
  something neo lacks degrades instead of disabling the language.
- **Custom predicates from Lua:**
  `neo.api.add_predicate("is-mise?", function(ctx, args) ... end)`.
  `ctx` gives `ctx.path` (the buffer path or nil), `ctx.text(capture)`,
  `ctx.kind(capture)` and `ctx.range(capture)`. `args` holds the remaining
  predicate arguments as strings. It returns truthy or falsy. Predicate
  functions are pure: they run outside `with_host`, so calling `neo.*`
  session functions from one raises an error. *(The user's `#is-mise?` only
  needs the path.)*
- `lua-match?` and `gsub!` use LuaJIT's own `string.find`/`string.gsub` on
  the session's Lua state, so the semantics are exact. *(Builder's call:
  calling into Lua per match versus translating patterns. Calling is
  simpler and exact. Profile it.)*

### Parsing and highlighting

- Each buffer with a language owns a `Syntax`: the root tree plus injection
  layers. Each edit's `ChangeSet` is turned into tree-sitter `InputEdit`s
  (char → byte and point conversions via the rope) before the reparse.
  Reparsing is incremental and happens when the buffer changes, not per
  frame.
- Injections: the `injections.scm` results create child layers (separate or
  combined ranges, per `injection.combined`), recursively. Language names
  from `injection.language` go through the same filetype aliasing as paths.
- Rendering runs the highlights query only over the visible byte range of
  each layer. Overlapping captures resolve by `priority` (default 100,
  higher wins). Ties go to the later pattern, and deeper injection layers
  beat their parents, as in nvim.
- A capture name maps to a highlight group `@<capture>.<lang>` with nvim's
  fallback: `@keyword.function.python` → `@keyword.function` → `@keyword` →
  no style.
- Safeguards: parse and query time are bounded. The bounds are a timeout via
  tree-sitter's progress callback and a match limit on the query cursor. A
  layer that hits a bound is drawn unhighlighted for that frame and logged
  once. *(Builder's call: the numbers.)*

### Highlight groups and attributes

A group has these attributes: `fg`, `bg`, `bold`, `italic`, `underline`,
`strikethrough`, `reverse`, `link`.

- Colors: `"#rrggbb"`, an integer 0–255 (palette index), or one of the 16
  ANSI names (`red`, `bright_red`, …). `"none"`/absent = inherit/reset.
- `link = "Other"`: start from `Other`'s fully resolved style, then this
  group's own keys override it. This **differs from nvim**, where `link`
  ignores other keys. It is the user's specification. Link cycles are an
  error at load time.
- UI groups replace the hardcoded constants in `render/style.rs`:
  `Normal` (default text and empty area), `Selection`, `Cursor` (secondary
  and unfocused cursors), `ErrorMsg`, `WinSeparator`. *(Builder's call:
  `Selection` is the user's name. The others follow nvim names.)*

### Themes

A theme file is `themes/<anything>.toml` in any runtime-path directory:

```toml
name = "Sample Dark"

["@keyword"]
fg = "#c678dd"
italic = true

["@keyword.function.python"]
bold = true

["@string.prefix"]
link = "@string"

[Selection]
bg = "#3e4451"
```

- Group names are flat: each table key is a whole group name. There is no
  nesting. Unknown attribute keys are errors (`themes/x.toml: @keyword.foo:
  unknown key`).
- The theme is selected by **`name`**, the display name, from top-level
  `config.toml`:

  ```toml
  theme = "Sample Dark"

  [highlight.Selection]
  fg = "red"

  [highlight."@comment"]
  italic = true
  ```

  `[highlight.<group>]` overrides the theme's groups in `config.toml`.
- Lookup scans every `themes/*.toml` on the runtime path. If two themes
  share a name, the first in runtime-path order wins. An unknown name is an
  error (`config: theme "X" not found`), and the previous config is kept,
  which follows the existing whole-file rule. A malformed theme file is an
  error only when it is the selected theme or a scan can't read its `name`.
  Scan errors are reported once.
- With no `theme`, neo uses its **built-in default theme**, an embedded TOML.
  **It uses only the user's terminal colors (user requirement):** the
  terminal's default foreground and background (`Normal` is unset), the 16
  ANSI color names, and attributes (bold, italic, reverse). There are no RGB
  values and no 256-palette indices, so it follows whatever palette the
  terminal is configured with. ANSI names go over the wire as palette
  indices 0–15, which terminals map to their own palette, and are never
  converted to RGB.
  - UI: `Selection` uses `bg = "bright_black"`, replacing today's index 238.
    `ErrorMsg` uses `fg = "red"`. `Cursor` uses `reverse = true`.
    `WinSeparator` is unset.
  - Syntax: a modest mapping onto ANSI names, for example `@keyword` →
    magenta, `@string` → green, `@comment` → bright_black italic,
    `@function` → blue, `@type` → yellow, `@constant`/`@number` → cyan.
    *(Builder's call: the exact table.)*
- The default theme's **UI groups** always sit beneath any selected theme, so
  a theme that omits `Selection` still shows selections. Its **syntax
  groups** apply only when no theme is selected, so they never leak into a
  theme that deliberately leaves a capture unstyled. *(Builder's call.)*
- Lua can select a theme too: `neo.api.set_theme("Sample Dark")`. It sits in
  the Lua layer, above `config.toml`, mirroring how `neo.o` relates to
  `[options]`.

### Lua API and namespaces

- `neo.api.create_namespace(name) -> id`. The same name returns the same id
  for the session's lifetime, including across `:reload-config`. Id `0` is
  the global namespace.
- `neo.api.set_hl(ns, name, attrs)`, where `attrs` takes the same keys as a
  theme table. An empty table clears the group in that namespace.
- `neo.api.pane_set_hl_ns(ns)` applies to the focused **pane** (a split
  inside a terminal window), and `0` resets it. This is nvim's
  `nvim_win_set_hl_ns`, since an nvim "window" is a neo pane. The setting is
  stored on the `Pane` and survives `:reload-config`.
- Global groups stack, lowest to highest: built-in default theme (UI groups
  always; syntax groups only when no theme is selected) → selected theme file → `config.toml`
  `[highlight.*]` → `set_hl(0, …)` from `init.lua` and plugins → `set_hl(0,
  …)` at runtime. Stacking replaces whole groups, so a higher layer's
  `@keyword` table replaces a lower one's rather than merging. *(Builder's
  call, following nvim's `nvim_set_hl` replacement semantics. Say if you
  want key-wise merging instead.)*
- Resolution for a pane: for each step of the name fallback, check the
  pane's namespace, then the global groups. `link` resolves recursively with
  the same pane context. UI groups drawn outside any pane (the message line,
  the prompt, `WinSeparator`) resolve against the global groups only.
- `set_hl` from `init.lua` goes to the Lua layer, rebuilt on reload like
  `neo.keys`. `set_hl` from key-bound or `:lua` code modifies the live
  session state and lasts until the next reload, like `neo.o`. Namespaced
  groups set from `init.lua` are rebuilt the same way.

### Wire and client

- `Color` gains `Rgb(u8, u8, u8)`. `Style` gains `italic`, `underline` and
  `strikethrough`. Protocol v5. The `wire_format_snapshot` test is updated.
- The client paints RGB with crossterm's `Color::Rgb`. It assumes a
  truecolor terminal.

## Error reporting

All errors use the existing message line and stacking behavior:
`config: …`, `theme: …`, `query: …`, `treesitter: …`, `init.lua: …`. They
also go to the server log.

## Testing (what must be provable)

- Pure units: ChangeSet→InputEdit conversion (multibyte, CRLF), query file
  resolution (extends, replace, inherits, cycles), modeline parsing,
  theme TOML parsing (flat names, links, cycles, colors), highlight group
  resolution (fallback chain, namespaces, link+override), predicate and
  directive evaluation.
- Real parsing needs a grammar. Tests that need one are skipped with a
  message when no parser is available on the test's runtime path (for
  example `NEO_TEST_PARSER_DIR`). CI and dev can supply one by running the
  installer once. *(Builder's call: the mechanism. It must keep the default
  `cargo test` hermetic and passing with no network.)*
- The installer is tested against local git repos (a fake nvim-treesitter
  and a tiny grammar fixture), not the network. Auto-install is tested at
  the session level with the spawn step replaced by a stub. The test checks
  that the completion event clears the cache and redraws, that the
  in-flight dedupe works, and that a failure is not retried.
- Render: a styled frame from a highlighted buffer. Selection is drawn over
  syntax colors: the selection background wins and the syntax foreground is
  kept.

## Known omissions (5a)

- Textobjects (5b). No folds, indents, locals or conceal.
- No 256-color approximation of RGB. Truecolor is assumed.
- No in-editor install command, and no `ensure_installed` list. Languages
  install on first use.
- The predicate set is limited to what nvim-treesitter's highlights and
  injections use. Custom directives from Lua are not supported.
- `#set! url`, `conceal` and other metadata are ignored.
- Parsers are never unloaded during a session.
- `injection.self` and `injection.parent` resolve as the current language and
  the parent layer's language.
- Spans use only queries already compiled by `update_syntax`. A query first
  needed by a pane that scrolls into new injected content is compiled on the
  next event.
- The vim-regex translation covers nvim-treesitter's usage, not all of vim
  regex. `\c` (anywhere) makes the pattern ignore case and `\C` is dropped.
  At the pinned commit it rejects `\@` (pug); those patterns are disabled
  with a warning.
- A custom Lua predicate has no time budget, so an infinite loop hangs the
  server, as `:lua` can.
- An over-budget file isn't reparsed on edits (each would spend the whole
  budget). It is retried when its syntax is re-created (reload, re-detect,
  runtime path change) or when its byte length drops below half of its
  length at the failure (controller ruling R6).
- Injections are re-queried over the whole tree each update.
- An unknown injected name spawns one installer child per config load (exit
  3, silent).
- Overlays can't unset an attribute a lower capture set.
- `; inherits:` names are read only from the files used (the base and the
  `; extends` files); nvim also reads them from a second base file it
  otherwise ignores. An `inherits` modeline without the colon isn't
  recognized.

### Shipped differently from the design above

- `neo --install-grammar` exits 0 on success, 3 when every failure is an
  unknown language, 4 when `git` or `tree-sitter` is missing, else 1.
- Auto-install reinstalls neo's own copy when its recorded source
  (`site/parser-info/<lang>.source`: the `[grammar.*]` url and ref, or the
  nvim-treesitter pin) differs, rather than comparing revisions.
- A missing tool is reported once per config load, and all auto-install
  pauses until `:reload-config`. An unknown language fails silently.
- Span styles stack nvim-style: higher-priority captures override only the
  attributes they set, so an unstyled `@spell` doesn't erase `@comment`.
- A parser reinstalled at a path already loaded is loaded from a uniquely
  named copy under `$XDG_CACHE_HOME/neo/parsers`, so a reinstall takes
  effect without a restart.
- Language names (filetypes, injections, grammars) must match
  `[A-Za-z0-9_-]+`.
- `[grammar.*]` also takes `branch` (used when there is no `revision`).
