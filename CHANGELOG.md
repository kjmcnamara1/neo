# Changelog

All notable changes to neo are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and neo adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Release workflow: tagging `vX.Y.Z` builds Linux x86_64 and aarch64 archives, publishes a GitHub
  release with notes from this file, and updates the AUR packages `neo`, `neo-bin` and `neo-git`.
- `mise run check`, `mise run bump` and the `release:*` tasks.
- Built-in sudo: unreadable files open and unwritable files save through `sudo`, with a password
  prompt and lock icons in the statusline.
- Pattern highlighting for files without a tree-sitter grammar (fstab, hosts, crontab, `.env`,
  ignore files, `*.conf`, …); systemd units and podman quadlets use the `ini` grammar.
- Indentation detection (`detect_indent`, on by default).
- Marks (`` ` `` to set, `'` to restore, `''` to alternate), persisted across restarts.
- `:cd` and `:pwd`; the `:` prompt's fuzzy completion menu opens as you type.
- `neo --list-sessions`: list the sessions with a running server.
- Kitty graphics image previews: picker and explorer previews show images
  (PNG directly, other formats via ImageMagick) in terminals that answer the
  graphics query, with a `[image: …]` placeholder otherwise
  (`image_preview` option, `neo.image` Lua API). Images keep their aspect ratio and convert off the
  server thread. Protocol version 13.
- Smooth scrolling after snacks.nvim's `Snacks.scroll`: every key that
  scrolls a pane (`ctrl-d`/`ctrl-u`, page keys, `g g`/`g e`, `z t`/`z z`/`z b`,
  search jumps, …) animates over 200 ms in timed frames, the cursor staying
  put (`require("neo.scroll").setup` takes snacks' `animate`/`animate_repeat`),
  via the new `WinScrolled` event, `neo.win.{scroll,set_scroll}` and
  `neo.defer_fn` timers.
- The which-key popup waits 500 ms after the last key before it shows.

### Changed

- File search and grep walk in parallel, and picker matching runs on background threads.

### Removed

- `:suda-read` and `:suda-write` (replaced by built-in sudo).

### Fixed

- Deleting the last line moves the cursor to the new last line.
- Restored buffers get their `BufOpen` decorations.
