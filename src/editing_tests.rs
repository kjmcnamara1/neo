//! The editing plugins (`runtime/lua/neo/{comment,surround,dial}.lua`,
//! keyed by `runtime/plugin/editing.lua`), driven through keys on a session
//! that loads the repo's system runtime.

use std::path::PathBuf;

use crate::core::action::tests::{Fx, fx};
use crate::core::keyparse::parse_keys;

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
    f.s.apply(f.w, crate::core::action::Action::EvalLua(code.to_string()))
        .unwrap();
}

/// Sets the selections from `{ anchor_row, anchor_col, head_row, head_col }`s.
fn select(f: &mut Fx, ranges: &[[usize; 4]]) {
    let list: Vec<String> = ranges
        .iter()
        .map(|[ar, ac, hr, hc]| format!("{{ anchor = {{ {ar}, {ac} }}, head = {{ {hr}, {hc} }} }}"))
        .collect();
    lua(f, &format!("neo.set_selections({{ {} }})", list.join(", ")));
}

#[test]
fn line_comments_toggle_at_the_least_indent_skipping_blanks() {
    let mut f = bx("fn a() {\n    x;\n\n  y;\n}\n");
    lua(&mut f, "neo.bo.commentstring = '// %s'");
    select(&mut f, &[[1, 0, 3, 4]]);
    keys(&mut f, "ctrl-c");
    assert_eq!(f.text(), "fn a() {\n  //   x;\n\n  // y;\n}\n");
    keys(&mut f, "space c");
    assert_eq!(f.text(), "fn a() {\n    x;\n\n  y;\n}\n");
    // One undo step.
    keys(&mut f, "ctrl-c u");
    assert_eq!(f.text(), "fn a() {\n    x;\n\n  y;\n}\n");

    lua(&mut f, "neo.bo.commentstring = '# %s'");
    select(&mut f, &[[1, 4, 1, 5]]);
    lua(
        &mut f,
        "require('neo.comment').toggle_lines({ double = true })",
    );
    assert_eq!(f.text(), "fn a() {\n    ## x;\n\n  y;\n}\n");
}

#[test]
fn block_comments_wrap_and_unwrap() {
    let mut f = bx("  a + b\n");
    lua(&mut f, "neo.bo.filetype = 'c'");
    select(&mut f, &[[0, 2, 0, 3]]);
    keys(&mut f, "space C");
    assert_eq!(f.text(), "  /* a */ + b\n");
    keys(&mut f, "u x space C");
    assert_eq!(f.text(), "  /* a + b */\n");
    keys(&mut f, "space C");
    assert_eq!(f.text(), "  a + b\n");
}

#[test]
fn surround_adds_deletes_and_replaces() {
    let mut f = bx("foo bar\n");
    select(&mut f, &[[0, 0, 0, 3]]);
    keys(&mut f, "m s (");
    assert_eq!(f.text(), "( foo ) bar\n");
    select(&mut f, &[[0, 3, 0, 4]]);
    keys(&mut f, "m r ( ]");
    assert_eq!(f.text(), "[foo] bar\n");
    keys(&mut f, "m r ] \"");
    assert_eq!(f.text(), "\"foo\" bar\n");
    keys(&mut f, "m d \"");
    assert_eq!(f.text(), "foo bar\n");

    select(&mut f, &[[0, 0, 0, 3]]);
    keys(&mut f, "m s enter");
    assert_eq!(f.text(), "\nfoo\n bar\n");

    let mut f = bx("say(\"hi\")\n");
    select(&mut f, &[[0, 6, 0, 7]]);
    keys(&mut f, "m d q");
    assert_eq!(f.text(), "say(hi)\n");
    keys(&mut f, "m d b");
    assert_eq!(f.text(), "sayhi\n");
    keys(&mut f, "u");
    assert_eq!(f.text(), "say(hi)\n");
    keys(&mut f, "m h b");
    let flash = f.win().yank_flash.clone().expect("highlighted");
    assert_eq!(flash.ranges, [(3, 4), (6, 7)]);
    keys(&mut f, "m f b");
    assert_eq!(f.sel().primary().from(), 6);
}

#[test]
fn dial_changes_the_thing_at_or_after_the_cursor() {
    let cases: &[(&str, usize, &str, &str)] = &[
        ("x = 9", 0, "ctrl-a", "x = 10"),
        ("0x0f", 0, "ctrl-a", "0x10"),
        ("0", 0, "ctrl-x", "0"),
        ("2021/12/31", 0, "ctrl-a", "2022/12/31"),
        ("2021/12/31", 9, "ctrl-a", "2022/01/01"),
        ("01/01", 4, "ctrl-x", "12/31"),
        ("23:59", 4, "ctrl-a", "00:00"),
        ("Sun", 0, "ctrl-a", "Mon"),
        ("is true", 0, "ctrl-a", "is false"),
        ("True", 0, "ctrl-a", "False"),
        ("v1.3.4", 3, "ctrl-a", "v1.4.0"),
        ("a && b", 2, "ctrl-a", "a || b"),
        ("a and b", 2, "ctrl-a", "a or b"),
        ("December", 0, "ctrl-a", "January"),
        ("let x", 0, "ctrl-a", "const x"),
        ("#445667", 0, "ctrl-a", "#455768"),
        ("#445667", 3, "ctrl-a", "#445767"),
        ("foo_bar", 0, "ctrl-a", "fooBar"),
        ("fooBar", 0, "ctrl-a", "FooBar"),
        ("FooBar", 0, "ctrl-a", "foo-bar"),
        ("foo-bar", 0, "ctrl-a", "FOO_BAR"),
        ("FOO_BAR", 0, "ctrl-a", "foo_bar"),
        ("x 5", 0, "3 ctrl-a", "x 8"),
    ];
    for &(text, col, k, want) in cases {
        let mut f = bx(&format!("{text}\n"));
        select(&mut f, &[[0, col, 0, col + 1]]);
        keys(&mut f, k);
        assert_eq!(f.text(), format!("{want}\n"), "{text} {col} {k}");
    }

    // Past 2^53 `tonumber` is inexact: such a number is left alone (and
    // still the thing at the cursor, so the next number is not changed).
    for big in ["9007199254740993", "0x20000000000001"] {
        let mut f = bx(&format!("{big} 5\n"));
        select(&mut f, &[[0, 0, 0, 1]]);
        keys(&mut f, "ctrl-a");
        assert_eq!(f.text(), format!("{big} 5\n"), "{big}");
    }

    let mut f = bx("1\n1\n1\n");
    select(&mut f, &[[0, 0, 0, 1], [1, 0, 1, 1], [2, 0, 2, 1]]);
    keys(&mut f, "g ctrl-a");
    assert_eq!(f.text(), "2\n3\n4\n");
    keys(&mut f, "u");
    assert_eq!(f.text(), "1\n1\n1\n");
}

#[test]
fn dot_repeats_lua_bound_changes() {
    // Surround, with the key its `neo.getkey` read.
    let mut f = bx("foo bar\n");
    select(&mut f, &[[0, 0, 0, 3]]);
    keys(&mut f, "m s (");
    assert_eq!(f.text(), "( foo ) bar\n");
    select(&mut f, &[[0, 8, 0, 11]]);
    keys(&mut f, ".");
    assert_eq!(f.text(), "( foo ) ( bar )\n");
    keys(&mut f, "u");
    assert_eq!(f.text(), "( foo ) bar\n");

    // Dial, with its count.
    let mut f = bx("x 5\n");
    keys(&mut f, "3 ctrl-a");
    assert_eq!(f.text(), "x 8\n");
    keys(&mut f, ". 2 .");
    assert_eq!(f.text(), "x 13\n");

    // Comment toggle, on another line.
    let mut f = bx("a\nb\n");
    lua(&mut f, "neo.bo.commentstring = '# %s'");
    keys(&mut f, "ctrl-c j .");
    assert_eq!(f.text(), "# a\n# b\n");
}
