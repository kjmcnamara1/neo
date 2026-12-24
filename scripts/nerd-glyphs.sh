#!/bin/sh
# Lists Nerd Font glyphs (Private Use Area: U+E000-U+F8FF, U+F0000+) in src/
# and runtime/, literal or as a Rust `\u{...}` escape, per file. Without the
# `nerd_font` option these must have a fallback: see GLYPH_FILES in
# src/core/icons.rs (the test `nerd_font_glyphs_stay_in_their_files`).
cd "$(dirname "$0")/.." || exit 1
grep -rnP '[\x{E000}-\x{F8FF}\x{F0000}-\x{10FFFF}]|\\u\{(?i:e[0-9a-f]{3}|f[0-8][0-9a-f]{2}|f[0-9a-f]{4}|10[0-9a-f]{4})\}' \
  src runtime | cut -d: -f1 | sort | uniq -c | sort -rn
