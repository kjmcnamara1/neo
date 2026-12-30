//! Todo comments (`runtime/lua/neo/todo.lua`, keyed by
//! `runtime/plugin/todo.lua`), driven through a session that loads the
//! repo's system runtime.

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
fn scans_all_kinds_and_renders_signs_and_highlights() {
    let text = "\
// FIX: one
// FIXME: two
// BUG(alice): three
// TODO: four
// DONE: five
// HACK: six
// WARN: seven
// WARNING: eight
// XXX: nine
// PERF: ten
// NOTE: eleven
// TEST: twelve
// NOTTODO: ignore
// foo_TODO: ignore
";
    let mut f = bx(text);
    assert!(f.win().message.is_none(), "{:?}", f.win().message);

    // 12 matching lines * 2 extmarks (keyword+sign and rest-of-line) = 24 marks.
    lua(
        &mut f,
        "local ns = neo.api.create_namespace('todo')\n\
         local marks = neo.buf.get_extmarks(0, ns)\n\
         assert(#marks == 24, 'got ' .. #marks)",
    );

    // `signcolumn=auto` opens automatically and renders keyword bg + rest fg.
    f.s.apply(
        f.w,
        Action::SetOption {
            name: "number".into(),
            value: "false".into(),
        },
    )
    .unwrap();
    f.s.apply(
        f.w,
        Action::SetOption {
            name: "relativenumber".into(),
            value: "false".into(),
        },
    )
    .unwrap();
    f.s.apply(
        f.w,
        Action::SetOption {
            name: "bufferline".into(),
            value: "false".into(),
        },
    )
    .unwrap();
    f.s.apply(
        f.w,
        Action::SetOption {
            name: "statusline".into(),
            value: "false".into(),
        },
    )
    .unwrap();
    f.s.apply(
        f.w,
        Action::SetOption {
            name: "cursorline".into(),
            value: "false".into(),
        },
    )
    .unwrap();
    let focus = f.win().focus;
    assert_eq!(f.s.pane_sign_width(f.w, focus), 2);
    let fr = render_window(&f.s, f.w);
    // Row 0: sign at x=0 (red=1), "// " at x=2..5, "FIX" at x=5..8 (TodoBgFIX: fg=0, bg=1, bold), ": one" at x=8.. (TodoFgFIX: fg=1).
    // Without `nerd_font` the default glyph gives way to a plain dot.
    assert_eq!(fr.grid.get(0, 0).symbol, "●");
    assert_eq!(fr.grid.get(0, 0).style.fg, Color::Indexed(1));
    assert_eq!(fr.grid.get(5, 0).style.fg, Color::Indexed(0));
    assert_eq!(fr.grid.get(5, 0).style.bg, Color::Indexed(1));
    assert!(fr.grid.get(5, 0).style.bold);
    assert_eq!(fr.grid.get(9, 0).style.fg, Color::Indexed(1));
    // Non-matching lines 12 and 13 have no sign or todo highlight.
    assert_eq!(fr.grid.get(0, 12).symbol, " ");
    assert_eq!(fr.grid.get(5, 13).style.bg, Color::Reset);
    lua(
        &mut f,
        "neo.o.nerd_font = true; require('neo.todo').scan(0)",
    );
    let fr = render_window(&f.s, f.w);
    assert_eq!(fr.grid.get(0, 0).symbol, "\u{f188}");
}

#[test]
fn text_changed_rescans_and_bracket_t_jumps_across_matches() {
    let mut f = bx("plain\n// TODO: first\n// BUG(x): second\nend\n");
    assert_eq!(f.sel().primary().cursor(), 0);

    // `] t` jumps forward, wraps around, and supports counts.
    keys(&mut f, "] t");
    assert_eq!(f.sel().primary().cursor(), 9);
    keys(&mut f, "] t");
    assert_eq!(f.sel().primary().cursor(), 24);
    keys(&mut f, "] t");
    assert_eq!(f.sel().primary().cursor(), 9);
    keys(&mut f, "[ t");
    assert_eq!(f.sel().primary().cursor(), 24);
    keys(&mut f, "2 [ t");
    assert_eq!(f.sel().primary().cursor(), 24);

    // Adding a custom textobject `t` must not overwrite `] t` / `[ t`.
    lua(
        &mut f,
        "require('neo.textobjects').add { t = { pair = { '<', '>' } } }",
    );
    keys(&mut f, "[ t");
    assert_eq!(f.sel().primary().cursor(), 9);

    // Editing the buffer triggers TextChanged rescan when reconcile runs.
    lua(
        &mut f,
        "neo.buf.edit(0, { { start_row = 0, start_col = 0, end_row = 4, end_col = 0, text = 'clean\\n' } })",
    );
    f.s.fire_text_changed();
    lua(
        &mut f,
        "local ns = neo.api.create_namespace('todo')\n\
         assert(#neo.buf.get_extmarks(0, ns) == 0)",
    );
    keys(&mut f, "] t");
    assert_eq!(
        f.win().message.as_ref().map(|m| m.text.as_str()),
        Some("no todo comments")
    );
}

#[test]
fn setup_replaces_default_keywords() {
    let mut f = bx("// TODO: old\n// CUST: new\n");
    lua(
        &mut f,
        "require('neo.todo').setup{ keywords = { CUSTOM = { icon = '!', alt = { 'CUST' } } } }\n\
         local ns = neo.api.create_namespace('todo')\n\
         local marks = neo.buf.get_extmarks(0, ns)\n\
         assert(#marks == 2, 'only CUSTOM should match, got ' .. #marks)\n\
         assert(marks[1].row == 1 and marks[1].col == 3 and marks[1].end_col == 7)",
    );
    assert!(f.win().message.is_none(), "{:?}", f.win().message);
}
