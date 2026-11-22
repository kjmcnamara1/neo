# neo Plan 5b: Textobjects — Design

Status: draft for approval · 2026-11-22

## Intent

The user edits code in Neovim with **mini.ai**. nvim-treesitter-textobjects
supplies the queries only; its own keymaps are disabled. They want every
capability of that setup in neo:

- `a`/`i` objects, with counts
- mini.ai's next/last variants (`n`/`l`), which they called out
- jumps to an object's edges
- their custom objects
- new objects defined in Lua config

Their nvim objects, from `~/.config/nvim/lua/plugins/cursor.lua`:

- **tree-sitter:** `m` function, `C` class, `c` comment, `o`
  block/conditional/loop, `A` assignment
- **pattern:** `Q` Python triple quote, `t` tag, `e` word with case
- **generated:** `i` indent, `l` line, `N` number, `B` buffer, `f`/`F`
  function call, `d` diagnostic
- plus mini.ai's built-ins: brackets, quotes, `b`, `q`, `?`, `t`, `f`, `a`,
  and any punctuation character

The user's direction: **Rust holds only the necessary bones, and the
textobject behaviour is a Lua plugin.** That plugin ships built into neo.
The user also wants **one cohesive way to define an object**, instead of
mini.ai's mix of `gen_spec.treesitter`, `gen_spec.function_call`,
`gen_ai_spec.*` and bare pattern tables. Built-in objects use the same
format as user objects.

## Goals

1. A built-in Lua plugin, `neo.textobjects`, with mini.ai's selection
   behaviour: `a`/`i`, counts, `n`/`l`, edge jumps, search methods,
   growing to the enclosing object, and one search per selection with
   several cursors.
2. One definition format (below) for every object, built-in or user.
3. The Rust bones the plugin needs, as general Lua API rather than
   textobject-specific code:
   - buffer line access
   - selection get/set
   - "call me with the next key"
   - a Lua-driven prompt
   - running a tree-sitter query
   - loading built-in Lua modules
4. nvim-treesitter-textobjects' `textobjects.scm` queries, installed by
   `neo --install-grammar` and overridable through the runtime path like
   5a's queries.
5. Every object in the user's nvim config can be expressed, except `d`
   (see Non-goals).

## Non-goals

- `d` (diagnostic) waits for LSP (Plan 6). The definition format must let
  it be added later as an ordinary `find` object.
- Surround (mini.surround), dot-repeat and a jumplist. Their nvim sets
  `set_jumps`, but neo has no jumplist.
- nvim-treesitter-textobjects' own swap/move/peek features. The user
  disables its maps. mini.ai's goto covers moving to objects.
- Incremental node selection (Helix `alt-o`/`alt-i`).
- A Lua time limit. As today, a Lua infinite loop hangs the server.

## Anti-goals

- A textobject never changes text. Selecting is the only effect.
- Positions coming from Lua never produce an invalid selection or break
  the CRLF invariant (a cursor on `\r\n` covers both chars). Bad input is
  an error, not a corrupt state.
- A slow query never wedges the server. Tree-sitter searches have a time
  budget, like highlighting.
- No Neovim emulation layer. The Lua API is neo's own, shaped by what this
  plugin needs.

## Constraints from the existing system

- Lua runs on the server thread, and every entry goes through `with_host`
  (`src/lua.rs`). Window-bound calls (`neo.text`, `neo.cmd`) work only in a
  bound function or `:lua`. The new calls follow the same rule.
- Key-bound Lua functions receive the count (`function(count)`).
- `Session::handle_key` precedence: prompt → awaiting-char (`f`/`t`/`r`/`"`,
  `CharAction`) → Insert → Normal/Extend.
- Selections are char-indexed `Range { anchor, head }` with exclusive ends.
  In Normal/Extend mode a range is empty only at the virtual EOF cell.
- Queries resolve per (lang, kind) through `SyntaxLoader` with `; extends`
  / `; inherits:`, and predicates and directives come from
  `predicates.rs`. The `textobjects` kind needs no new resolution rules.
- Existing Lua position convention: `ctx.range` in custom predicates is
  0-based rows with byte columns.
- `:reload-config` builds a fresh Lua state and reruns `init.lua`.
- `Session::new` reads no files, so tests stay hermetic.
- Plain `m` is unbound today. Helix uses `m` for match mode.

### What nvim-treesitter-textobjects' queries need

Checked against the user's checkout, `main` at
`5c7b0263797dfd1bd6202f2b219f3b53a80b2187`, 79 languages:
- **Predicates and directives:** `offset!`, `eq?`, `any-of?`, `lua-match?`,
  `match?`, `not-lua-match?`, `not-any-of?`. All of these exist in 5a. No
  `make-range!` on `main`.
- **Several nodes under one capture.** One capture often covers several
  nodes in one match, through quantifiers (`_+ @function.inner`) or
  repetition (`"," @parameter.outer . (_) @parameter.outer`). nvim treats
  the capture as the range spanning all of them, and neo must too.
- `; inherits:` occurs (`ecma`, `c`, `cpp`, `html`), so installing a
  language's textobjects can depend on another language's queries.

## Approaches considered

1. **Port mini.ai and adapt it.** Ship mini.ai's Lua with its Neovim calls
   swapped. This gives exact parity and the user's config pastes over
   unchanged. Rejected: mini.ai assumes Vim's operator-then-object model
   and calls Neovim throughout, so the adapter becomes a Neovim emulator,
   and every mini.ai update means merging again.
2. **neo's own plugin with mini.ai's behaviour (chosen).** Written for
   neo's select-then-act model and multiple selections, with mini.ai's
   source as the reference for edge cases.
3. **A minimal format where every object is a function.** Least code, but
   pattern objects get clumsy and the user's config would need rewriting.

Two definition formats were then compared:
- **One table per object, with exactly one matcher key (chosen):** you can
  read any definition at a glance, and built-ins are examples of it.
- **Combinators (`to.query(...)`, `to.any(f, g)`):** rejected as
  `gen_spec` under new names.

## Design

### The definition format (decided)

```lua
local to = require("neo.textobjects")
to.add {
  m = { query = { a = "@function.outer", i = "@function.inner" } },
  o = { query = { a = { "@block.outer", "@conditional.outer", "@loop.outer" },
                  i = { "@block.inner", "@conditional.inner", "@loop.inner" } } },
  Q = { pattern = [[(["'])%1%1.-%1%1%1]], inner = "^...().-()...$" },
  e = { pattern = { "%u[%l%d]+%f[^%l%d]", "%f[%S][%l%d]+%f[^%l%d]" } },
  b = { pair = { {"(",")"}, {"[","]"}, {"{","}"} } },
  B = { find = function(ctx) return { { a = ctx.buffer_range } } end },
}
```

An object is a table with **exactly one** matcher key. Anything else is an
error from `to.add`, naming the object.

**`query = { a = CAPS, i = CAPS }`.**
- `CAPS` is a capture name or a list of names, with the leading `@`.
- Matches come from the buffer's `textobjects` query, in every layer
  (injections too).
- `a` objects use the `a` captures and `i` objects use the `i` captures,
  searched independently, as mini.ai and nvim-treesitter-textobjects do.
- Either key may be missing. That type then finds nothing.

**`pattern = PAT | { PAT, ... }`, with optional `inner = EXTRACT`.**
- Lua patterns, tried as alternatives, matched over the search window's
  lines joined with `\n`, so a match can span lines.
- The match is the `a` region.
- `inner` is a Lua pattern with exactly two `()` position captures. It is
  applied to the matched text, and the two positions bound the `i` region.
- Without `inner`, `i` equals `a`.

**`pair = { OPEN, CLOSE } | { {OPEN, CLOSE}, ... }`.**
- Delimited regions: `a` includes the delimiters and `i` is between them.
- Different open/close strings nest (balanced).
- An identical open/close pairs the nearest occurrences on the same line,
  as mini.ai does for quotes.

**`find = function(ctx) return { REGION, ... } end`.**
- `REGION` is `{ a = RANGE, i = RANGE }`; either may be missing. A missing
  `i` equals `a`.
- `RANGE` is `{ start_row, start_col, end_row, end_col }`.
- `ctx` holds:
  - `ai_type` (`"a"`/`"i"`)
  - `id` (the key typed)
  - `reference` (the selection's RANGE)
  - `window` (`first_row`, `last_row` of the search window)
  - `buffer_range`
  - `lines(first, last)`
  - `matches(first, last)`, the tree-sitter query below, for the
    `textobjects` kind
  - `input`, the answers to `input` (below)
- `find` returns candidates. It runs synchronously. The engine picks among
  the candidates, so a `find` doesn't implement covering, next/last or
  counts.
- An error raised in `find` shows as `lua: <error>`, and the selection is
  unchanged.

**Modifier keys** sit next to the matcher:
- `inner`: for `pattern` only.
- `input = { LABEL, ... }`: for any matcher. Before searching, the engine
  asks for each label in turn through `neo.prompt`, then searches with the
  answers in `ctx.input`. With `pattern`/`pair`, the answers are available
  as `%1`… in the strings, matched literally (pattern magic characters
  escaped). Cancelling any prompt cancels the object. One
  set of answers serves every selection. `?` is
  `{ input = { "Left edge: ", "Right edge: " }, find = … }`.

**Defining and removing objects.** `to.add { x = false }` removes object
`x`, following neo's `false`-means-unbind convention. `to.add` replaces an
existing id whole.

All four matchers produce the same candidate list. A `query`, `pattern` or
`pair` object is turned into candidates for the search window, and the
engine handles the rest. The built-ins `f` (function call) and `a`
(argument) are `find` objects, ported from mini.ai's logic.

### The engine (mini.ai's behaviour)

**Reference.** The engine searches once per selection, using the selection
as the reference range. In Normal mode a one-char selection is the cursor,
which matches mini.ai's normal mode. A wider selection matches its visual
mode.

**Search methods.** Candidates are filtered to the requested type (`a`/`i`)
and ranked by mini.ai's rules:
- methods `cover`, `cover_or_next` (default), `cover_or_prev`,
  `cover_or_nearest`, `next`, `prev`, `nearest`
- `n` forces `next` and `l` forces `prev`
- count N picks the Nth candidate in that order (the Nth enclosing object
  for `cover`)
- a candidate equal to the reference doesn't count as covering it, so
  repeating `ma(` grows to the enclosing pair, like mini.ai in visual mode

**Search window.** `n_lines` (default 500) lines above and below the
reference.

**Results.**
- A found object replaces the selection, in Normal and Extend mode alike.
- Selections with no match stay as they were. If none matched, the message
  line shows `no <id> textobject found`.
- An object whose region is empty (`mi(` on `()`) leaves the selection
  unchanged and shows `empty <id> textobject`. Selecting a one-char cursor
  there would make a following `c` delete a delimiter.

**Goto.** `g [` / `g ]` move each cursor to the start/end of the found `a`
object, or `i` after `i`. In Extend mode they extend instead of moving.

**Keys.** The plugin binds these by default, in the Lua layer, before
`init.lua` runs:

| Keys | Does |
|---|---|
| `m a <id>` / `m i <id>` | select around / inside |
| `m a n <id>` / `m a l <id>` (also `m i …`) | next / last |
| `g [ <id>` / `g ] <id>` | jump to the left / right edge (`n`/`l` work after these too) |

A count before `m` or `g` is passed through. `<id>` is read with
`neo.getkey`, so any key works, including unbound punctuation. `esc`
cancels. The keymap's prefix tree supplies the `m a` / `m i` /
`g [` / `g ]` prefixes.

**Configuration.**
- `to.config.n_lines` and `to.config.search_method`.
- Entry points for rebinding: `to.around`, `to.inside`, `to.goto_left` and
  `to.goto_right`. Each is a key-bindable `function(count)`.
- `to.select(ai_type, id, opts)` and `to.goto(side, ai_type, id, opts)`
  for direct use from Lua.

### Built-in objects

Built-ins are defined in the plugin with `to.add`, in the format above.

**Bound by default (mini.ai's defaults):**
- `(` `)` `[` `]` `{` `}` `<` `>`: balanced. The opening bracket's `i`
  also trims inner whitespace, as in mini.ai.
- `b`: any bracket.
- `"` `'` `` ` ``: quotes.
- `q`: any quote.
- `?`: asks for left and right strings through `input`.
- `t`: tag.
- `f`: function call.
- `a`: argument.
- **Fallback:** an `<id>` with no definition that is punctuation or
  whitespace selects between two of that character, as mini.ai does. Any
  other undefined `<id>` shows `no textobject <id>`.

**Shipped unbound in `neo.textobjects.extra`, for the user to bind to
letters of their choice:**
- `indent`, `line`, `number`, `buffer`
- `call_dotted` (function call with dots in the name)
- `diagnostic` once LSP exists

These are plain definition tables, so binding one is
`to.add { i = extra.indent }`.

**Tree-sitter objects ship unbound too.** No default letters are given to
query objects, so the user's `m`/`C`/`c`/`o`/`A` letters stay theirs. The
README shows their full nvim config translated.

### Rust bones (new Lua API)

All positions are 0-based rows and **byte** columns, with exclusive ends:
the same convention as `ctx.range`. Columns are within the line's text,
excluding the line ending. Position `(row + 1, 0)` is how a range
includes a line break, so a range never splits `\r\n`.

The calls below need a window, like `neo.text`, and act on the focused
pane's buffer and selection.

**`neo.line_count()` and `neo.lines(first, last)`.** Return a list of line
strings without line endings, for the rows `[first, last)`, clamped.

**`neo.selections()`.** Returns
`{ { anchor = {row, col}, head = {row, col} }, ..., primary = i }` (1-based
`primary`). It mirrors `Range`: `head > anchor` is forward and the end is
exclusive.

**`neo.set_selections(list, primary)`.**
- Replaces the pane's selection.
- Validation:
  - Rows and columns past the end clamp, as `Selection::clamp` does.
  - A column inside a multibyte character is an error.
  - An empty list is an error.
- Results go through the same normalization as any other selection change
  in the current mode. In particular, an empty range outside EOF becomes
  a one-char cursor.

**`neo.getkey(fn)`.**
- After the current Lua call returns, the window's next key goes to
  `fn(key)` instead of the keymap. `key` is a `keyparse` string (`"a"`,
  `"A"`, `"esc"`, `"ctrl-x"`).
- Implemented as a new awaiting-char state, `CharAction::Lua(id)`, with
  the function held in a Lua registry table.
- One pending `getkey` per window; a second call replaces it.
- A stale id (the state was rebuilt by `:reload-config`) drops the key
  silently.
- `fn` runs window-bound, like a key-bound function, so it can call
  `getkey` again for multi-key sequences (`m a n <id>`).

**`neo.prompt(label, fn)`.**
- Opens the bottom-row prompt with `label` (new `PromptKind::Lua(id)`).
- Submit calls `fn(text)` window-bound. Cancel calls nothing.
- It is needed for `?`, and is general enough for later plugins.

**`neo.treesitter.matches(kind, first_row, last_row)`** (rows `[first_row, last_row)`, the end row exclusive)**.**
- Runs the focused buffer's `kind` query in every syntax layer
  intersecting the rows.
- Returns `{ { lang = "python", captures = { ["function.outer"] = RANGE, ... } }, ... }`,
  one entry per match.
- Predicates and directives (`offset!` included) are applied.
- **A capture that covers several nodes in one match yields the range
  spanning them.**
- Behaviour around the query:
  - **Fresh tree:** reparses the buffer first if its tree is dirty, so a
    query after an edit in the same Lua call sees the edit.
  - **Compiling:** compiles the query on demand, through `SyntaxLoader`'s
    cache and its `query:` error reporting.
  - **No result:** returns an empty list when there's no parser or no
    query for the language.
  - **Time limit:** a match loop past a budget (`SPANS_BUDGET`) returns
    `nil, "timeout"`. The plugin reports
    `textobject search timed out`.
- `kind` must be a valid query kind name (`[a-z_]+`). It becomes part of a
  path.
- This is the single tree-sitter bone. `ctx.matches` is this call with
  `kind = "textobjects"`.

**System runtime directory (like Neovim's `$VIMRUNTIME`).** Built-in Lua
plugins are **not** compiled into the binary. They are files installed to a
system runtime directory, which neo locates at startup (decided by the
user).
- **The repo's runtime tree:** `runtime/` in the repo, with
  `runtime/lua/neo/textobjects/…` and `runtime/plugin/textobjects.lua`.
  Later built-ins (statusline, pickers), themes or queries go in the same
  tree.
- **Finding it**, first match wins:
  1. `$NEO_RUNTIME`, if set (an override and for development)
  2. `<dir of the neo executable>/../share/neo/runtime`, if it exists
     (installed layout: `$PREFIX/bin/neo` and
     `$PREFIX/share/neo/runtime/`)
  3. the build-time path `concat!(env!("CARGO_MANIFEST_DIR"), "/runtime")`,
     if it exists, so `cargo run` and `cargo test` work from a checkout
     without setup
- `main.rs` resolves this and passes it to the session
  (`set_runtime_dir`, like `set_site_dir`), so `Session::new` stays
  hermetic. Tests that need the plugin set it to the repo's `runtime/`.
- **The runtime path (and its search order)** gains the system runtime
  directory **last**: config dir → site dir → `runtimepath` entries →
  system runtime. Each runtime dir's `lua/` goes on `package.path` in that
  order, so a user file at the same module path shadows a built-in.
  Queries and themes there are found by the existing lookups with no
  change.
- **Loading the built-ins.** Every new Lua state sources the system runtime
  directory's `plugin/*.lua`, in sorted order, **before** `init.lua`. Of
  the runtime dirs, only the system one is sourced. `plugin/textobjects.lua`
  requires `neo.textobjects`, which registers the built-ins and binds the
  default keys.
- This differs from Neovim, which loads plugins after `init.lua`. Loading
  first is what lets `init.lua` rebind, unbind or `to.add` over the
  defaults with plain assignments.
- **An error in a built-in plugin file** is reported as
  `runtime: <file>: <error>`. That file's effects are dropped, and the
  other plugins and `init.lua` still load. A broken install must not lock
  the user out of their config.
- **No runtime directory found:** the server starts, and logs and shows
  `runtime: no runtime directory found (set NEO_RUNTIME)` once. Textobjects
  are then unavailable.
- **Installing:** `cargo install` doesn't install data files, so a
  `mise.toml` task, `mise run install`, does it. It runs
  `cargo install --path . --root $PREFIX`, then copies `runtime/` to
  `$PREFIX/share/neo/runtime`, replacing the old copy so deleted files
  don't linger. `PREFIX` defaults to `~/.local` and can be overridden
  (`PREFIX=/usr/local mise run install`). The README documents it.
- This is the start of the "built-in Lua plugins" the roadmap mentions.

### Installer

- `neo --install-grammar` also checks out nvim-treesitter-textobjects at a
  pinned commit, `5c7b0263797dfd1bd6202f2b219f3b53a80b2187` (the user's
  current nvim version), next to the nvim-treesitter checkout, using the
  same cache lock.
- After copying a language's nvim-treesitter queries, it copies that repo's
  `queries/<lang>/textobjects.scm` too.
- A user `[grammar.*]` entry whose own `queries` directory has a
  `textobjects.scm` uses that file instead.
- `; inherits:` in the textobjects file adds install dependencies, as
  highlights do today.
- `site/parser-info/<lang>.source` records both pins.
- Grammars installed before this change have no textobjects query until
  they are reinstalled. The README says so. `neo --install-grammar <lang>`
  reinstalls a language.

### Docs

- **README:**
  - a Textobjects section (keys, built-ins, the definition format, the
    user's nvim config translated, `neo.textobjects.extra`)
  - the new Lua API entries
  - limitations updated
- **CLAUDE.md:**
  - Lua bones and built-in modules in Architecture
  - roadmap marks 5b done
- The plan ends with "Known omissions".

## Left to the builder

- **Matching details:** the exact ranking and tie-break rules, taken from
  mini.ai's source, and how `pair` handles escapes and multi-line quotes.
  Follow mini.ai where it is defined.
- **Module layout** under `runtime/lua/neo/textobjects/`.
- **Tests:**
  - **The engine:** Rust tests that load the built-in plugin into a
    session and drive keys through `handle_key` on text with multibyte and
    CRLF lines.
  - **Tree-sitter objects:** use the fixture grammar with a new
    `tests/fixtures/neotest/queries/neotest/textobjects.scm`. It must
    include a capture spanning several nodes and an `offset!`.
  - **Installer:** extends the existing fake-checkout tests.
  - **Network:** `cargo test` stays offline.
- **Pinning:** whether the textobjects pin is a constant next to
  `NVIM_TREESITTER_URL` or overridable. A constant is enough.
