//! Colour swatches (`runtime/lua/neo/colors.lua`) and the alt visual
//! toggles (`runtime/lua/neo/visual.lua`), driven through a session that
//! loads the repo's system runtime.

use std::path::PathBuf;

use crate::core::action::Action;
use crate::core::action::tests::{Fx, fx};
use crate::core::keyparse::parse_keys;
use crate::render::{Color, render_window};

fn bx(text: &str) -> Fx {
    let runtime = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime"));
    let mut f = fx(80, 24);
    f.s.set_system_runtime(runtime);
    let dir = f._tmp.path().join("cfg");
    std::fs::create_dir_all(&dir).unwrap();
    f.s.load_config(dir);
    assert!(f.s.runtime_errors.is_empty(), "{:?}", f.s.runtime_errors);
    f.open_text(text);
    f
}

fn keys(f: &mut Fx, s: &str) {
    for k in parse_keys(s).unwrap() {
        f.s.handle_key(f.w, k);
    }
    assert!(
        f.win().message.as_ref().is_none_or(|m| !m.error),
        "{:?}",
        f.win().message
    );
}

fn lua(f: &mut Fx, code: &str) {
    f.s.apply(f.w, Action::EvalLua(code.to_string())).unwrap();
}

#[test]
fn find_matches_hex_rgb_and_hsl() {
    let mut f = bx("x\n");
    lua(
        &mut f,
        "local find = require('neo.colors').find\n\
         local m = find({ '#fff', '#FF000080', 'rgb(1, 2, 3)', 'rgba(255, 0, 128, 0.5)', 'hsl(120, 100%, 50%)', 'hsl(0, 100%, 50%)', 'no colours #12' })\n\
         assert(#m == 6, 'got ' .. #m)\n\
         assert(m[1].hex == 'FFFFFF' and m[1].col == 0)\n\
         assert(m[2].hex == 'FF0000')\n\
         assert(m[3].hex == '010203')\n\
         assert(m[4].hex == 'FF0080')\n\
         assert(m[5].hex == '00FF00', m[5].hex)\n\
         assert(m[6].hex == 'FF0000')",
    );
}

#[test]
fn find_sorts_by_row_then_col_with_descending_columns() {
    // Regression: theme.json-shaped lines (later rows at smaller
    // columns) used to make the sort comparator inconsistent, which
    // LuaJIT rejects with "invalid order function for sorting".
    let mut f = bx("x\n");
    lua(
        &mut f,
        "local find = require('neo.colors').find\n\
         local lines = {}\n\
         for i = 1, 24 do\n\
         lines[i] = string.format('\"k%s\": \"#81a1c1\",', string.rep('x', 25 - i))\n\
         end\n\
         local m = find(lines)\n\
         assert(#m == 24, 'got ' .. #m)\n\
         for i = 2, #m do\n\
         assert(m[i].row > m[i-1].row, 'rows must ascend')\n\
         end",
    );
}

#[test]
fn swatch_extmark_renders_tinted() {
    let mut f = bx("x = #ff0000\nplain\n");
    lua(
        &mut f,
        "local ns = neo.api.create_namespace('colors')\n\
         local marks = neo.buf.get_extmarks(0, ns)\n\
         assert(#marks == 1, 'got ' .. #marks)\n\
         assert(marks[1].row == 0 and marks[1].col == 4)",
    );
    let fr = render_window(&f.s, f.w);
    let y = f.s.window_area(f.w).y;
    let at = (0..fr.grid.width)
        .find(|&x| fr.grid.get(x, y).symbol == "■")
        .expect("a swatch cell");
    assert_eq!(fr.grid.get(at, y).style.fg, Color::Rgb(0xff, 0, 0));
    // One padding cell between the swatch and the matched text.
    assert_eq!(fr.grid.get(at + 1, y).symbol, " ");
    assert_eq!(fr.grid.get(at + 2, y).symbol, "#");
}

#[test]
fn visual_toggles_clear_and_restore_marks_and_options() {
    let mut f = bx("x = #00ff00\n");
    keys(&mut f, "alt-H");
    lua(
        &mut f,
        "local ns = neo.api.create_namespace('colors')\n\
         assert(#neo.buf.get_extmarks(0, ns) == 0)",
    );
    keys(&mut f, "alt-H");
    lua(
        &mut f,
        "local ns = neo.api.create_namespace('colors')\n\
         assert(#neo.buf.get_extmarks(0, ns) == 1)",
    );
    assert!(f.win().options.indent_guides);
    keys(&mut f, "alt-I");
    assert!(!f.win().options.indent_guides);
    keys(&mut f, "alt-D");
    assert!(f.win().options.dim_scope);
}
