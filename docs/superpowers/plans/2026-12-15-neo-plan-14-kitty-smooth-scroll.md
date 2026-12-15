# Plan 14 — Kitty Graphics & Smooth Scrolling

Roadmap items **7.5** (Kitty graphics image preview) and **7.7** (smooth
animated scrolling). As directed: Kitty graphics is baked into the Rust
core; smooth scrolling is a Lua plugin over minimal Rust primitives.

## 7.5 Kitty graphics (Rust core)

- `src/graphics.rs`: image store (PNG bytes; other formats converted with
  ImageMagick `magick <path> png:-`, 2 s bound, 8 MiB cap; cached by
  path+mtime+size; unplaced uploads pruned after 60 s), per-window
  placements, APC builders (`transmit_sequence` chunking base64 at 4096
  chars with `m=` continuation flags, `place_sequence` with `p=1`,
  placement delete, delete-all).
- Capability: the client sends the graphics query (`ESC _ G i=31…`) ahead
  of its palette/DA1 queries at startup (`client::query_terminal`); an
  `OK` reply rides `Hello.graphics` (protocol **12**) into
  `Window.graphics`. Terminals/multiplexers that don't answer (e.g. inside
  tuios without APC forwarding) simply never get placements — previews
  fall back to placeholder text, no unicode placeholders involved.
- Wire: `ServerMsg::Draw` carries `images` (placements, clipped to the
  window in `render_window`) and `uploads` (data the client hasn't been
  sent; the server tracks `sent_images` per client). `Resize.images_lost`
  (set after suspend+`fg`, which leaves the alternate screen) forces
  re-upload. The client diffs placements in `paint` — unchanged
  placements are not re-sent — and deletes all images when restoring the
  terminal.
- Automatic previews: picker (`item_buffers::show_preview`) and explorer
  (`explorer_buffers::preview_show`) place an image file over the preview
  pane's text rect (`show_image_in_pane`, tracked in
  `Window.image_previews`, pruned when the pane goes away) over a
  `[image: name]` placeholder scratch buffer. The `image_preview` option
  (default on) disables this.
- Lua: `neo.image.{capable,load,upload,show,preview,clear}`. `upload`
  takes raw Lua string bytes (`mlua::LuaString` — a Rust `String` would
  reject non-UTF-8 PNG bytes).

## 7.7 Smooth scrolling (Lua plugin)

`runtime/lua/neo/scroll.lua` (enabled by `runtime/plugin/scroll.lua`)
follows snacks.nvim's `Snacks.scroll`: any key that scrolls the focused
pane (`ctrl-d`/`ctrl-u`, page keys, `g g`/`g e`, `z t`/`z z`/`z b`, search
jumps, …) fires `WinScrolled`; the plugin rewinds the pane's scroll to
where it was and replays it with snacks' timing (`duration = { step = 10,
total = 200 }`, linear; `animate_repeat` `{ step = 5, total = 50 }` for a
scroll within 100 ms of the last; 60 fps). Two departures, both learned
the hard way:

- Frames are **timed**: each shows where the scroll should be at that
  moment (`neo.now()`), so a slow frame drops steps instead of
  stretching the animation. A frame here is a full render + diff + socket
  write, not nvim's cheap `<c-e>`; snacks' counted steps took 1–2 s on a
  debug build.
- The **cursor stays** where the key put it (snacks drags it with
  `virtualedit=all`, which neo lacks: clamped to short lines it jumped
  sideways, and every move re-asked the server for reference highlights).

A key that scrolls mid-animation starts a new one from the scroll shown;
the wheel (or anything else that scrolls) makes it stop. One-line scrolls
stay instant. `setup{}` takes snacks' `animate`/`animate_repeat` tables.

Rust primitives added (the minimum the plugin needs):

- `neo.defer_fn(ms, fn) -> id` / `neo.defer_cancel(id)`: one-shot timers
  (`Session.timers`, fired by `lua::fire_timers` at the start of
  `reconcile`, at most 64 per pass; also considered by `next_wake`).
- `neo.now()`: monotonic milliseconds for animation timing (`os.clock`
  stalls while idle).
- `WinScrolled` autocmd: fired by `Session::handle_key` when a key moved
  the focused pane's scroll (same pane, same buffer); `ev.detail` is the
  scroll before it.
- `neo.win.scroll(pane?)` / `neo.win.set_scroll(pane?, line)`: unlike a
  motion, the setter skips `ensure_cursor_visible`, which would snap the
  scroll back to the cursor at every frame.

## Follow-up fixes (from real-terminal use)

- **Detection (Ghostty/Kitty reported "no Kitty graphics support"):** the
  startup wait no longer ends at the DA1 reply — Ghostty/Kitty answer DA1
  before the graphics `OK`. A 300 ms grace after DA1 plus an env fallback
  (`TERM_PROGRAM` ghostty/WezTerm/kitty/contour, `KITTY_WINDOW_ID`,
  `WEZTERM_PANE`, `xterm-kitty`/`ghostty` TERM; not under tmux/screen)
  covers it.
- **WezTerm stacking copies:** placement-scoped delete (`d=p`) didn't
  reliably remove old placements. Re-placing now deletes by image
  (`a=d,d=i,i=<id>`) + retransmits, and the server re-uploads when a
  placement changes or returns after removal.
- **Image replies typed into the buffer (Ghostty), stray copies:**
  transmissions used `a=T` (transmit *and display* at the cursor) and
  commands didn't carry `q=2`, so the terminal's `OK` replies reached
  crossterm as keystrokes. Now `a=t`, `q=2` on every chunk/placement/delete,
  `C=1` on placements, and delete-by-image is `d=I` (frees the data, which
  is always re-sent after).
- **Slow image load:** ImageMagick re-encoded full-size photos as PNG
  (seconds, megabytes). Conversion now takes the first frame, auto-orients,
  shrinks to 1200 px and uses fast zlib; PNGs over 1200 px go through it too.
- **Smooth-scroll lag:** most of a frame was render, not Lua: 7.9 ms per
  frame on a 4600-line file. `fold::with_levels` (called every render)
  was quadratic in the fold count, the cached indent folds were built at
  the config tab width and so missed (and were recomputed every frame)
  for any buffer with a per-language or detected tab width, and the
  indent-scope scan walked the whole file for a top-level cursor. Now
  1.9 ms. The plugin follows `Snacks.scroll` with timed frames.
- **Image aspect ratio:** placements were stretched to the preview pane.
  `ImagePlacement.px` carries the PNG's size (IHDR) and the client fits
  it (`graphics::fit`) inside the box at the terminal's cell pixel size
  (`TIOCGWINSZ` via crossterm), centred, never enlarged. Protocol 13.
- **Slow moves through images in the explorer/picker:** conversion ran on
  the server thread. Previews now queue it (`Session.image_loads` →
  server thread → `Event::Image` → `Session::image_loaded`, which places
  it over every pane still waiting) and keys stay responsive meanwhile.

## Known omissions

- Only PNG is transmitted; JPEG/WebP/SVG/… need ImageMagick installed for
  conversion (the error says so). No bundled image decoder.
- Opening an image directly (`:e foo.png`, picker confirm) still loads it
  as a text buffer; only previews place the image.
- Native resize re-uploads nothing (image cache assumed to survive), but
  if it doesn't, placements go blank until the image is re-placed.
- Mouse-wheel scrolling stays instant (not intercepted by the plugin).
- Smooth scrolling animates buffer lines: with `wrap`/folds a frame can
  move several display rows.
- Each queued image conversion gets its own thread; holding `j` through a
  directory of photos converts every one passed (each cached after).
- During an animation the cursor can be outside the drawn rows (hidden
  until the text carrying it scrolls in).
- Measured in a pty on a 4600-line file (200x60): release frames every
  ~17 ms, done in ~200 ms; a debug build manages ~4 frames in the same
  200 ms. A language server reply that is slow to handle (semantic tokens
  of a big file: ~50 ms on the server thread) still stalls a frame; see
  Plan 15.
- Image conversion runs on the server thread (bounded at 2 s, ~0.3 s for
  a phone photo); a first preview of a large image stalls input that long.
- Burst-typing into the `:` prompt can wedge completion (pre-existing,
  reproduced on the pre-Plan-14 binary); slow typing is unaffected.
