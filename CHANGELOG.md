# Changelog

All notable changes to neo are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and neo adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- A lazy.nvim-style plugin manager (`require("neo.plugins").setup{...}` in
  `init.lua`): specs clone from git into the data dir's `plugins/`, pin to the
  `pack-lock.json` lockfile in the config dir, and load eagerly or lazily on
  key, filetype, event, command or `require()` triggers, with `:Pack`,
  `:PackSync`, `:PackInstall`, `:PackUpdate`, `:PackClean` and `:PackRestore`.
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

### Changed

- File search and grep walk in parallel, and picker matching runs on background threads.

### Removed

- `:suda-read` and `:suda-write` (replaced by built-in sudo).

### Fixed

- Deleting the last line moves the cursor to the new last line.
- Restored buffers get their `BufOpen` decorations.
