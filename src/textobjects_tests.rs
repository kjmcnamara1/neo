//! The textobjects plugin (`runtime/lua/neo/textobjects/`), driven through
//! keys on a session that loads the repo's system runtime.

use std::path::PathBuf;

use crate::core::action::Action::{EvalLua, OpenFile, ToggleExtend};
use crate::core::action::tests::{Fx, fx};
use crate::core::keyparse::parse_keys;
use crate::core::selection::{Range, Selection};

/// `(` and `q` as plain definitions, so these tests don't rely on built-ins.
const DEFS: &str = r#"require('neo.textobjects').add{
  ['('] = {pair={'(',')'}},
  q = {pair={{'"','"'},{"'","'"}}},
}"#;

fn runtime() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime"))
}

fn cfg(f: &Fx) -> PathBuf {
    let dir = f._tmp.path().join("cfg");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A session with the plugin (and its built-ins) loaded and `text` open.
fn bx(text: &str) -> Fx {
    let mut f = fx(80, 24);
    f.s.set_system_runtime(runtime());
    let dir = cfg(&f);
    f.s.load_config(dir);
    assert!(f.s.runtime_errors.is_empty(), "{:?}", f.s.runtime_errors);
    f.open_text(text);
    f
}

/// `bx` with `DEFS` replacing the built-in `(` and `q`.
fn tx(text: &str) -> Fx {
    let mut f = bx(text);
    lua(&mut f, DEFS).unwrap();
    f
}

fn lua(f: &mut Fx, code: &str) -> Result<(), String> {
    f.s.apply(f.w, EvalLua(code.to_string()))
        .map_err(|e| e.to_string())
}

/// Feeds space-separated `keyparse` names.
fn keys(f: &mut Fx, s: &str) {
    for k in parse_keys(s).unwrap() {
        f.s.handle_key(f.w, k);
    }
}

fn cursor(f: &mut Fx, at: usize) {
    f.set_sel(Range::new(at, at + 1));
}

fn msg(f: &Fx) -> Option<String> {
    f.message().map(|m| m.text)
}

fn prim(f: &Fx) -> Range {
    f.sel().primary()
}

#[test]
fn select_pair_around_inside() {
    let mut f = tx("f(a, b)");
    cursor(&mut f, 2);
    keys(&mut f, "m a (");
    assert_eq!(prim(&f), Range::new(1, 7));
    cursor(&mut f, 2);
    keys(&mut f, "m i (");
    assert_eq!(prim(&f), Range::new(2, 6));
    assert_eq!(msg(&f), None);
}

#[test]
fn count_grows_to_enclosing() {
    let mut f = tx("((x))");
    cursor(&mut f, 2);
    keys(&mut f, "2 m a (");
    assert_eq!(prim(&f), Range::new(0, 5));
    cursor(&mut f, 2);
    keys(&mut f, "m a (");
    assert_eq!(prim(&f), Range::new(1, 4));
    keys(&mut f, "m a (");
    assert_eq!(prim(&f), Range::new(0, 5));
}

#[test]
fn next_and_last() {
    let mut f = tx("(a) x (b) (c)");
    cursor(&mut f, 4);
    keys(&mut f, "m a n (");
    assert_eq!(prim(&f), Range::new(6, 9));
    cursor(&mut f, 4);
    keys(&mut f, "m a l (");
    assert_eq!(prim(&f), Range::new(0, 3));
    cursor(&mut f, 4);
    keys(&mut f, "2 m a n (");
    assert_eq!(prim(&f), Range::new(10, 13));
}

#[test]
fn cover_or_next_default() {
    let mut f = tx("(a) x (b) (c)");
    cursor(&mut f, 4);
    keys(&mut f, "m a (");
    assert_eq!(prim(&f), Range::new(6, 9));
}

#[test]
fn search_methods() {
    let cases: &[(&str, Option<Range>)] = &[
        ("cover", None),
        ("cover_or_prev", Some(Range::new(0, 3))),
        ("cover_or_nearest", Some(Range::new(0, 3))),
        ("next", Some(Range::new(9, 12))),
        ("prev", Some(Range::new(0, 3))),
        ("nearest", Some(Range::new(0, 3))),
    ];
    for (method, want) in cases {
        let mut f = tx("(a)  x   (b)");
        lua(
            &mut f,
            &format!("require('neo.textobjects').config.search_method = '{method}'"),
        )
        .unwrap();
        cursor(&mut f, 5);
        keys(&mut f, "m a (");
        match want {
            Some(r) => {
                assert_eq!(prim(&f), *r, "{method}");
                assert_eq!(msg(&f), None, "{method}");
            }
            None => {
                assert_eq!(prim(&f), Range::new(5, 6), "{method}");
                assert_eq!(
                    msg(&f).as_deref(),
                    Some("no ( textobject found"),
                    "{method}"
                );
            }
        }
    }
}

#[test]
fn identical_delims_pair_consecutive() {
    let mut f = tx(r#"a "b" c "d""#);
    cursor(&mut f, 6);
    keys(&mut f, "m i q");
    assert_eq!(prim(&f), Range::new(5, 8));
}

#[test]
fn pattern_with_inner() {
    let mut f = tx(r#"x = """doc""""#);
    lua(
        &mut f,
        r#"require('neo.textobjects').add{Q={pattern=[[(["'])%1%1.-%1%1%1]], inner="^...().-()...$"}}"#,
    )
    .unwrap();
    cursor(&mut f, 8);
    keys(&mut f, "m i Q");
    assert_eq!(prim(&f), Range::new(7, 10));
    cursor(&mut f, 8);
    keys(&mut f, "m a Q");
    assert_eq!(prim(&f), Range::new(4, 13));
}

#[test]
fn pattern_alternatives_multiline() {
    let mut f = tx("[[a\nb]]");
    lua(
        &mut f,
        r#"require('neo.textobjects').add{k={pattern={"<<.->>", "%[%[.-%]%]"}}}"#,
    )
    .unwrap();
    cursor(&mut f, 2);
    keys(&mut f, "m a k");
    assert_eq!(prim(&f), Range::new(0, 7));
}

/// The fixture grammar for `*.nt`, the plugin, and `body` open. `None`
/// without `cc`.
fn nt_tx(body: &str) -> Option<Fx> {
    let rt = crate::test_support::fixture_runtime()?;
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/neotest");
    let mut f = fx(80, 24);
    f.s.set_system_runtime(runtime());
    let dir = cfg(&f);
    std::fs::write(
        dir.join("config.toml"),
        format!(
            "runtimepath = [{:?}, {:?}]\n[filetype.extension]\nnt = \"neotest\"\n",
            rt.display().to_string(),
            fixture.display().to_string()
        ),
    )
    .unwrap();
    f.s.load_config(dir);
    let p = f._tmp.path().join("f.nt");
    std::fs::write(&p, body).unwrap();
    f.s.apply(
        f.w,
        OpenFile {
            path: p,
            force: false,
        },
    )
    .unwrap();
    lua(&mut f, LIST).unwrap();
    Some(f)
}

const LIST: &str =
    r#"require('neo.textobjects').add{L={query={a="@list.outer", i="@list.inner"}}}"#;

#[test]
fn query_object() {
    let Some(mut f) = nt_tx("(a (b c) d)") else {
        return;
    };
    cursor(&mut f, 4);
    keys(&mut f, "m a L");
    assert_eq!(prim(&f), Range::new(3, 8));
    cursor(&mut f, 4);
    keys(&mut f, "m i L");
    assert_eq!(prim(&f), Range::new(4, 7));
}

#[test]
fn query_timeout_reports() {
    let Some(mut f) = nt_tx("(a (b c) d)") else {
        return;
    };
    f.s.syntax.set_match_budget(std::time::Duration::ZERO);
    cursor(&mut f, 4);
    keys(&mut f, "m a L");
    assert_eq!(prim(&f), Range::new(4, 5));
    assert_eq!(msg(&f).as_deref(), Some("textobject search timed out"));
}

#[test]
fn query_object_without_query_reports_not_found() {
    let mut f = tx("(a (b c) d)");
    lua(&mut f, LIST).unwrap();
    cursor(&mut f, 4);
    keys(&mut f, "m a L");
    assert_eq!(prim(&f), Range::new(4, 5));
    assert_eq!(msg(&f).as_deref(), Some("no L textobject found"));
}

#[test]
fn find_object_and_error() {
    let mut f = tx("ab\ncd");
    lua(
        &mut f,
        "require('neo.textobjects').add{B={find=function(ctx) return {{a=ctx.buffer_range}} end},
         E={find=function() error('bad find') end}}",
    )
    .unwrap();
    cursor(&mut f, 1);
    keys(&mut f, "m a B");
    assert_eq!(prim(&f), Range::new(0, 5));
    cursor(&mut f, 1);
    keys(&mut f, "m a E");
    assert_eq!(prim(&f), Range::new(1, 2));
    let m = msg(&f).unwrap();
    assert!(m.starts_with("lua:") && m.contains("bad find"), "{m}");
}

#[test]
fn find_ctx_fields() {
    let mut f = tx("ab\ncd");
    lua(
        &mut f,
        r#"require('neo.textobjects').add{C={find=function(ctx)
          assert(ctx.ai_type == "i" and ctx.id == "C")
          local r = ctx.reference
          assert(r[1] == 1 and r[2] == 1 and r[3] == 1 and r[4] == 2, "reference")
          assert(ctx.window.first_row == 0 and ctx.window.last_row == 2, "window")
          assert(ctx.lines(1, 2)[1] == "cd")
          assert(#ctx.matches(ctx.window.first_row, ctx.window.last_row) == 0)
          return {{a={0,0,1,2}, i={1,0,1,2}}}
        end}}"#,
    )
    .unwrap();
    cursor(&mut f, 4);
    keys(&mut f, "m i C");
    assert_eq!(msg(&f), None);
    assert_eq!(prim(&f), Range::new(3, 5));
}

#[test]
fn input_object() {
    let mut f = tx("x <y> z");
    lua(
        &mut f,
        r#"require('neo.textobjects').add{['?']={input={"L: ","R: "}, pair={"%1","%2"}}}"#,
    )
    .unwrap();
    cursor(&mut f, 3);
    keys(&mut f, "m a ? < enter > enter");
    assert_eq!(prim(&f), Range::new(2, 5));
    assert_eq!(msg(&f), None);
    cursor(&mut f, 3);
    keys(&mut f, "m a ? esc");
    assert_eq!(prim(&f), Range::new(3, 4));
    assert_eq!(msg(&f), None);
    assert!(f.win().prompt.is_none());
}

#[test]
fn input_pattern_is_escaped() {
    let mut f = tx("ay .y");
    lua(
        &mut f,
        r#"require('neo.textobjects').add{p={input={"S: "}, pattern="%1y"}}"#,
    )
    .unwrap();
    cursor(&mut f, 0);
    keys(&mut f, "m a p . enter");
    assert_eq!(prim(&f), Range::new(3, 5));
}

#[test]
fn empty_object() {
    let mut f = tx("()");
    cursor(&mut f, 0);
    keys(&mut f, "m i (");
    assert_eq!(prim(&f), Range::new(0, 1));
    assert_eq!(msg(&f).as_deref(), Some("empty ( textobject"));
}

#[test]
fn multi_cursor_partial_match() {
    let mut f = tx("(a) b");
    lua(
        &mut f,
        "require('neo.textobjects').config.search_method = 'cover'",
    )
    .unwrap();
    let p = f.focus();
    f.s.pane_mut(p).unwrap().selection =
        Selection::new(vec![Range::new(1, 2), Range::new(4, 5)], 0);
    keys(&mut f, "m a (");
    assert_eq!(f.sel().ranges(), &[Range::new(0, 3), Range::new(4, 5)]);
    assert_eq!(msg(&f), None);
}

#[test]
fn select_pair_multibyte_crlf() {
    let mut f = tx("(é\r\nx)");
    cursor(&mut f, 1);
    keys(&mut f, "m i (");
    assert_eq!(prim(&f), Range::new(1, 5));
    cursor(&mut f, 1);
    keys(&mut f, "m a (");
    assert_eq!(prim(&f), Range::new(0, 6));
}

#[test]
fn unknown_id() {
    let mut f = tx("abc");
    cursor(&mut f, 1);
    keys(&mut f, "m a Z");
    assert_eq!(msg(&f).as_deref(), Some("no textobject Z"));
    assert_eq!(prim(&f), Range::new(1, 2));
}

#[test]
fn esc_cancels() {
    let mut f = tx("f(a)");
    cursor(&mut f, 2);
    keys(&mut f, "m a esc (");
    assert_eq!(prim(&f), Range::new(2, 3));
    keys(&mut f, "m i n esc");
    assert_eq!(prim(&f), Range::new(2, 3));
    assert_eq!(msg(&f), None);
}

#[test]
fn add_validation() {
    let mut f = tx("(x)");
    let e = lua(
        &mut f,
        r#"require('neo.textobjects').add{x={pair={"(",")"},find=print}}"#,
    )
    .unwrap_err();
    assert!(
        e.contains(r#"textobject "x": expected exactly one of query, pattern, pair, find"#),
        "{e}"
    );
    let e = lua(&mut f, r#"require('neo.textobjects').add{y={}}"#).unwrap_err();
    assert!(e.contains(r#"textobject "y": expected exactly one"#), "{e}");
    let e = lua(
        &mut f,
        r#"require('neo.textobjects').add{x={pair={"(",")"},inner="()()"}}"#,
    )
    .unwrap_err();
    assert!(e.contains(r#"textobject "x": inner needs pattern"#), "{e}");
    let e = lua(
        &mut f,
        r#"require('neo.textobjects').add{x={pattern="a+",inner="^a()"}}"#,
    )
    .unwrap_err();
    assert!(
        e.contains(r#"textobject "x": inner needs exactly two () positions"#),
        "{e}"
    );
    lua(
        &mut f,
        r#"require('neo.textobjects').add{x={pair={"(",")"}}}"#,
    )
    .unwrap();
    cursor(&mut f, 1);
    keys(&mut f, "m a x");
    assert_eq!(prim(&f), Range::new(0, 3));
    lua(&mut f, "require('neo.textobjects').add{x=false}").unwrap();
    cursor(&mut f, 1);
    keys(&mut f, "m a x");
    assert_eq!(msg(&f).as_deref(), Some("no textobject x"));
}

#[test]
fn select_from_lua_returns_found() {
    let mut f = tx("(a) b");
    cursor(&mut f, 1);
    lua(
        &mut f,
        "local to = require('neo.textobjects')
         assert(to.config.n_lines == 500 and to.config.search_method == 'cover_or_next')
         assert(to.select('a', '(', {count = 1}) == true)
         assert(to.select('a', '(', {search = 'next'}) == false)",
    )
    .unwrap();
    assert_eq!(prim(&f), Range::new(0, 3));
}

#[test]
fn n_lines_bounds_the_window() {
    let mut f = tx("(\na\nb\nc\n)");
    lua(&mut f, "require('neo.textobjects').config.n_lines = 1").unwrap();
    cursor(&mut f, 4);
    keys(&mut f, "m a (");
    assert_eq!(msg(&f).as_deref(), Some("no ( textobject found"));
    lua(&mut f, "require('neo.textobjects').config.n_lines = 2").unwrap();
    keys(&mut f, "m a (");
    assert_eq!(prim(&f), Range::new(0, 9));
}

#[test]
fn extend_mode_replaces() {
    let mut f = tx("x (a, b)");
    cursor(&mut f, 3);
    f.do_(ToggleExtend);
    keys(&mut f, "m a (");
    assert_eq!(prim(&f), Range::new(2, 8));
}

#[test]
fn user_can_unbind_default_keys() {
    let mut f = fx(80, 24);
    f.s.set_system_runtime(runtime());
    let dir = cfg(&f);
    std::fs::write(
        dir.join("init.lua"),
        format!("{DEFS}\nneo.keys.normal[\"m a\"] = nil"),
    )
    .unwrap();
    f.s.load_config(dir);
    f.open_text("f(a, b)");
    cursor(&mut f, 2);
    keys(&mut f, "m a (");
    assert_eq!(prim(&f), Range::new(2, 3));
    keys(&mut f, "m i (");
    assert_eq!(prim(&f), Range::new(2, 6));
}

// --- Goto, built-ins and `extra` (no `to.add` unless stated) ---

#[test]
fn goto_left_right() {
    let mut f = bx("x (a b) y");
    cursor(&mut f, 3);
    keys(&mut f, "g [ (");
    assert_eq!(prim(&f), Range::new(2, 3));
    cursor(&mut f, 3);
    keys(&mut f, "g ] (");
    assert_eq!(prim(&f), Range::new(6, 7));
    assert_eq!(msg(&f), None);
    cursor(&mut f, 3);
    f.do_(ToggleExtend);
    keys(&mut f, "g ] (");
    assert_eq!(prim(&f), Range::new(3, 7));
    cursor(&mut f, 3);
    keys(&mut f, "g [ (");
    assert_eq!(prim(&f), Range::new(4, 2));
}

#[test]
fn goto_next() {
    let mut f = bx("(a) (b) (c)");
    cursor(&mut f, 1);
    keys(&mut f, "g ] n (");
    assert_eq!(prim(&f), Range::new(6, 7));
    cursor(&mut f, 1);
    keys(&mut f, "2 g ] n (");
    assert_eq!(prim(&f), Range::new(10, 11));
    cursor(&mut f, 5);
    keys(&mut f, "g [ l (");
    assert_eq!(prim(&f), Range::new(0, 1));
    cursor(&mut f, 5);
    keys(&mut f, "g ] esc (");
    assert_eq!(prim(&f), Range::new(5, 6));
    keys(&mut f, "g ] Z");
    assert_eq!(msg(&f).as_deref(), Some("no textobject Z"));
    cursor(&mut f, 1);
    keys(&mut f, "g ] l (");
    assert_eq!(prim(&f), Range::new(1, 2));
    assert_eq!(msg(&f).as_deref(), Some("no ( textobject found"));
}

#[test]
fn goto_multibyte_and_line_break() {
    let mut f = bx("(é)\r\nx");
    cursor(&mut f, 1);
    keys(&mut f, "g ] (");
    assert_eq!(prim(&f), Range::new(2, 3));
    // An `a` region ending at `(row + 1, 0)` ends on the line break, which
    // on a CRLF line covers both chars.
    lua(
        &mut f,
        "require('neo.textobjects').add{L={find=function() return {{a={0,0,1,0}}} end}}",
    )
    .unwrap();
    cursor(&mut f, 1);
    keys(&mut f, "g ] L");
    assert_eq!(prim(&f), Range::new(3, 5));
    cursor(&mut f, 1);
    lua(
        &mut f,
        "assert(require('neo.textobjects').goto('left', 'a', 'L') == true)",
    )
    .unwrap();
    assert_eq!(prim(&f), Range::new(0, 1));
}

#[test]
fn open_bracket_trims_whitespace() {
    let mut f = bx("( a )");
    cursor(&mut f, 2);
    keys(&mut f, "m i (");
    assert_eq!(prim(&f), Range::new(2, 3));
    cursor(&mut f, 2);
    keys(&mut f, "m i )");
    assert_eq!(prim(&f), Range::new(1, 4));
    let mut f = bx("[ a ] { b } < c >");
    cursor(&mut f, 2);
    keys(&mut f, "m i [");
    assert_eq!(prim(&f), Range::new(2, 3));
    cursor(&mut f, 8);
    keys(&mut f, "m i {");
    assert_eq!(prim(&f), Range::new(8, 9));
    cursor(&mut f, 14);
    keys(&mut f, "m i <");
    assert_eq!(prim(&f), Range::new(14, 15));
    cursor(&mut f, 14);
    keys(&mut f, "m a >");
    assert_eq!(prim(&f), Range::new(12, 17));
}

#[test]
fn b_and_q_aliases() {
    let mut f = bx("[x (y) {z}]");
    cursor(&mut f, 4);
    keys(&mut f, "m a b");
    assert_eq!(prim(&f), Range::new(3, 6));
    cursor(&mut f, 1);
    keys(&mut f, "m a b");
    assert_eq!(prim(&f), Range::new(0, 11));
    cursor(&mut f, 8);
    keys(&mut f, "m i b");
    assert_eq!(prim(&f), Range::new(8, 9));
    let mut f = bx(r#"a 'b' "c" `d`"#);
    cursor(&mut f, 3);
    keys(&mut f, "m a q");
    assert_eq!(prim(&f), Range::new(2, 5));
    cursor(&mut f, 7);
    keys(&mut f, "m i q");
    assert_eq!(prim(&f), Range::new(7, 8));
    cursor(&mut f, 11);
    keys(&mut f, "m a `");
    assert_eq!(prim(&f), Range::new(10, 13));
    cursor(&mut f, 7);
    keys(&mut f, "m a \"");
    assert_eq!(prim(&f), Range::new(6, 9));
    cursor(&mut f, 3);
    keys(&mut f, "m i '");
    assert_eq!(prim(&f), Range::new(3, 4));
}

#[test]
fn tag_object() {
    let mut f = bx("<p>hi</p>");
    cursor(&mut f, 3);
    keys(&mut f, "m i t");
    assert_eq!(prim(&f), Range::new(3, 5));
    cursor(&mut f, 3);
    keys(&mut f, "m a t");
    assert_eq!(prim(&f), Range::new(0, 9));
    // Repeating grows to the enclosing tag (a one-char selection would be
    // taken as a cursor, so the inner text is two chars).
    let mut f = bx("<div a=\"1\"><p>éé</p></div>");
    cursor(&mut f, 14);
    keys(&mut f, "m i t");
    assert_eq!(prim(&f), Range::new(14, 16));
    keys(&mut f, "m i t");
    assert_eq!(prim(&f), Range::new(11, 20));
}

#[test]
fn function_call() {
    let mut f = bx("x = foo.bar(1, 2)");
    cursor(&mut f, 8);
    keys(&mut f, "m a f");
    assert_eq!(prim(&f), Range::new(4, 17));
    cursor(&mut f, 8);
    keys(&mut f, "m i f");
    assert_eq!(prim(&f), Range::new(12, 16));
}

#[test]
fn argument_object() {
    let mut f = bx("f(a, g(b, c), d)");
    cursor(&mut f, 7);
    keys(&mut f, "m i a");
    assert_eq!(prim(&f), Range::new(7, 8));
    cursor(&mut f, 7);
    keys(&mut f, "m a a");
    assert_eq!(prim(&f), Range::new(7, 10));
    cursor(&mut f, 14);
    keys(&mut f, "m a a");
    assert_eq!(prim(&f), Range::new(12, 15));
    cursor(&mut f, 5);
    keys(&mut f, "m a a");
    assert_eq!(prim(&f), Range::new(5, 14));
}

#[test]
fn argument_skips_strings_and_sole() {
    let mut f = bx(r#"f("a,b", [1, 2])  g( x )"#);
    cursor(&mut f, 3);
    keys(&mut f, "m i a");
    assert_eq!(prim(&f), Range::new(2, 7));
    cursor(&mut f, 3);
    keys(&mut f, "m a a");
    assert_eq!(prim(&f), Range::new(2, 9));
    cursor(&mut f, 21);
    keys(&mut f, "m a a");
    assert_eq!(prim(&f), Range::new(21, 22));
}

#[test]
fn punctuation_fallback() {
    let mut f = bx("x_y_z");
    cursor(&mut f, 2);
    keys(&mut f, "m i _");
    assert_eq!(prim(&f), Range::new(2, 3));
    cursor(&mut f, 2);
    keys(&mut f, "m a _");
    assert_eq!(prim(&f), Range::new(2, 4));
    let mut f = bx("a b c");
    cursor(&mut f, 2);
    keys(&mut f, "m i space");
    assert_eq!(prim(&f), Range::new(2, 3));
    keys(&mut f, "m a Z");
    assert_eq!(msg(&f).as_deref(), Some("no textobject Z"));
}

#[test]
fn subword() {
    for (text, inner, around) in [
        ("x fooBarBaz", (5, 8), (5, 8)),
        ("x foo_bar_baz", (6, 9), (6, 10)),
        ("x HTTPServer", (6, 12), (6, 12)),
    ] {
        let mut f = bx(text);
        cursor(&mut f, 7);
        keys(&mut f, "m i w");
        assert_eq!(prim(&f), Range::new(inner.0, inner.1), "{text}");
        cursor(&mut f, 7);
        keys(&mut f, "m a w");
        assert_eq!(prim(&f), Range::new(around.0, around.1), "{text}");
        // `w` then `b` still covers the whole word.
        cursor(&mut f, 7);
        keys(&mut f, "w b");
        assert_eq!(prim(&f).from(), 2, "{text}");
    }
    // The last part takes the `_` before it.
    let mut f = bx("foo_bar");
    cursor(&mut f, 5);
    keys(&mut f, "m a w");
    assert_eq!(prim(&f), Range::new(3, 7));
}

#[test]
fn paragraph() {
    let mut f = bx("a\nb\n\nc\n\n\nd");
    cursor(&mut f, 2);
    keys(&mut f, "m i p");
    assert_eq!(prim(&f), Range::new(0, 4));
    cursor(&mut f, 2);
    keys(&mut f, "m a p");
    assert_eq!(prim(&f), Range::new(0, 5));
    // The last paragraph takes the blank lines before it.
    cursor(&mut f, 9);
    keys(&mut f, "m a p");
    assert_eq!(prim(&f), Range::new(7, 10));
}

#[test]
fn brackets_select_next_and_previous() {
    let mut f = bx("a\n\nb\n\nc\n\nd");
    cursor(&mut f, 3);
    keys(&mut f, "] p");
    assert_eq!(prim(&f), Range::new(6, 9));
    keys(&mut f, "[ p");
    assert_eq!(prim(&f), Range::new(6, 3));
    let mut f = bx("f(a) g(b) h(c)");
    cursor(&mut f, 0);
    keys(&mut f, "2 ] b");
    assert_eq!(prim(&f), Range::new(6, 9));
    // `[` lands with the cursor at the left (start), `]` with cursor at the right (end).
    keys(&mut f, "[ b");
    assert_eq!(prim(&f), Range::new(4, 1));
    assert_eq!(prim(&f).cursor(), 1);
    keys(&mut f, "] w");
    assert_eq!(prim(&f), Range::new(5, 6));
    keys(&mut f, "[ w");
    assert_eq!(prim(&f), Range::new(3, 2));
}

#[test]
fn brackets_extend_in_extend_mode() {
    let mut f = bx("a\n\nb\n\nc\n\nd");
    cursor(&mut f, 0);
    f.do_(ToggleExtend);
    keys(&mut f, "] p");
    assert_eq!(prim(&f), Range::new(0, 6));
    keys(&mut f, "] p");
    assert_eq!(prim(&f), Range::new(0, 9));
    // Backward from a cursor keeps the starting char selected.
    let mut f = bx("a\n\nb\n\nc\n\nd");
    cursor(&mut f, 6);
    f.do_(ToggleExtend);
    keys(&mut f, "[ p");
    assert_eq!(prim(&f), Range::new(7, 3));
    keys(&mut f, "[ p");
    assert_eq!(prim(&f), Range::new(7, 0));
    // Other bracket textobjects extend too.
    let mut f = bx("f(a) g(b) h(c)");
    cursor(&mut f, 0);
    f.do_(ToggleExtend);
    keys(&mut f, "] b");
    assert_eq!(prim(&f), Range::new(0, 4));
    keys(&mut f, "] b");
    assert_eq!(prim(&f), Range::new(0, 9));
}

#[test]
fn prompt_object() {
    let mut f = bx("x <y> z");
    cursor(&mut f, 3);
    keys(&mut f, "m a ? < enter > enter");
    assert_eq!(prim(&f), Range::new(2, 5));
    assert_eq!(msg(&f), None);
}

/// A pattern match whose edge falls inside a multibyte char is dropped,
/// instead of making `set_selections` fail for every selection.
#[test]
fn mid_char_candidates_dropped() {
    let mut f = bx("xé xa");
    lua(
        &mut f,
        r#"require('neo.textobjects').add{k={pattern="x."}}"#,
    )
    .unwrap();
    cursor(&mut f, 0);
    keys(&mut f, "m a k");
    assert_eq!(msg(&f), None);
    assert_eq!(prim(&f), Range::new(3, 5));
    let mut f = bx("éa xa");
    lua(
        &mut f,
        r#"require('neo.textobjects').add{j={pattern=".a"}}"#,
    )
    .unwrap();
    cursor(&mut f, 1);
    keys(&mut f, "m a j");
    assert_eq!(msg(&f), None);
    assert_eq!(prim(&f), Range::new(3, 5));
}

const EXTRA: &str = r#"local extra = require('neo.textobjects.extra')
require('neo.textobjects').add{ i = extra.indent, l = extra.line, N = extra.number, B = extra.buffer, F = extra.call }"#;

fn ex(text: &str) -> Fx {
    let mut f = bx(text);
    lua(&mut f, EXTRA).unwrap();
    f
}

#[test]
fn extra_objects() {
    let mut f = ex("a\n  b\n    c\n\n    d\n  e\nf");
    cursor(&mut f, 10);
    keys(&mut f, "m i i");
    assert_eq!(prim(&f), Range::new(6, 18));
    cursor(&mut f, 10);
    keys(&mut f, "m a i");
    assert_eq!(prim(&f), Range::new(2, 22));

    // `l` after `m i` / `m a` means "last", so an object bound to `l` is
    // selected from Lua here (or with `m i l l` for the last one).
    let mut f = ex("  ab");
    cursor(&mut f, 2);
    lua(&mut f, "require('neo.textobjects').select('i', 'l')").unwrap();
    assert_eq!(prim(&f), Range::new(2, 4));
    cursor(&mut f, 2);
    lua(&mut f, "require('neo.textobjects').select('a', 'l')").unwrap();
    assert_eq!(prim(&f), Range::new(0, 4));
    let mut f = ex("x
  ab");
    cursor(&mut f, 4);
    keys(&mut f, "m i l l");
    assert_eq!(prim(&f), Range::new(0, 1));

    let mut f = ex("x -12.5 y");
    cursor(&mut f, 2);
    keys(&mut f, "m a N");
    assert_eq!(prim(&f), Range::new(2, 7));
    cursor(&mut f, 2);
    keys(&mut f, "m i N");
    assert_eq!(prim(&f), Range::new(3, 5));

    let mut f = ex("\n a\n\n");
    cursor(&mut f, 0);
    keys(&mut f, "m i B");
    assert_eq!(prim(&f), Range::new(1, 3));
    cursor(&mut f, 0);
    keys(&mut f, "m a B");
    assert_eq!(prim(&f), Range::new(0, 5));

    let mut f = ex("x = foo.bar(1)");
    cursor(&mut f, 8);
    keys(&mut f, "m a F");
    assert_eq!(prim(&f), Range::new(8, 14));
}

#[test]
fn extra_indent_edges() {
    // No less-indented line below: `a` adds only the line above.
    let mut f = ex("a\n  b\n  c");
    cursor(&mut f, 4);
    keys(&mut f, "m a i");
    assert_eq!(prim(&f), Range::new(0, 9));
    // A blank reference row takes the next non-blank row's indent.
    let mut f = ex("a\n  b\n\n  c\nd");
    cursor(&mut f, 6);
    keys(&mut f, "m i i");
    assert_eq!(prim(&f), Range::new(2, 10));
}

const NVIM_PORT: &str = r#"local to = require("neo.textobjects")
local extra = require("neo.textobjects.extra")
to.config.n_lines = 500
to.add {
  o = { query = { a = { "@block.outer", "@conditional.outer", "@loop.outer" },
                  i = { "@block.inner", "@conditional.inner", "@loop.inner" } } },
  A = { query = { a = "@assignment.outer", i = "@assignment.inner" } },
  m = { query = { a = "@function.outer",   i = "@function.inner" } },
  c = { query = { a = "@comment.outer",    i = "@comment.inner" } },
  C = { query = { a = "@class.outer",      i = "@class.inner" } },
  Q = { pattern = [[(["'])%1%1.-%1%1%1]], inner = "^...().-()...$" },
  e = { pattern = { "%u[%l%d]+%f[^%l%d]", "%f[%S][%l%d]+%f[^%l%d]",
                    "%f[%P][%l%d]+%f[^%l%d]", "^[%l%d]+%f[^%l%d]" } },
  i = extra.indent, l = extra.line, N = extra.number, B = extra.buffer,
  f = extra.call,   -- no dots in the name; the built-in f allows dots
  F = { pattern = "%f[%w_%.][%w_%.]+%b()", inner = "^.-%(().*()%)$" },
}
"#;

#[test]
fn user_nvim_config_ports() {
    let mut f = fx(80, 24);
    f.s.set_system_runtime(runtime());
    let dir = cfg(&f);
    std::fs::write(dir.join("init.lua"), NVIM_PORT).unwrap();
    f.s.load_config(dir);
    f.s.reload_config(f.w);
    assert_eq!(msg(&f).as_deref(), Some("config reloaded"));
    f.open_text("fooBar");
    cursor(&mut f, 3);
    keys(&mut f, "m a e");
    assert_eq!(prim(&f), Range::new(3, 6));
    assert_eq!(msg(&f), None);
}

#[test]
fn broken_init_lua_at_startup_keeps_plugin_keys() {
    let mut f = fx(80, 24);
    f.s.set_system_runtime(runtime());
    let dir = cfg(&f);
    std::fs::write(dir.join("init.lua"), "this is not lua").unwrap();
    f.s.load_config(dir);
    f.open_text("f(x)");
    cursor(&mut f, 2);
    keys(&mut f, "m a (");
    assert_eq!(f.text(), "f(x)");
    assert_eq!(prim(&f), Range::new(1, 4));
    // The init.lua error is still reported.
    let w2 = f.s.attach(
        &f._tmp.path().join("proj"),
        &crate::core::session::SpaceRequest::New,
        80,
        24,
    );
    let m = f.s.window(w2).unwrap().message.clone().unwrap();
    assert!(m.text.starts_with("init.lua:"), "{}", m.text);
}

#[test]
fn objects_larger_than_the_window() {
    // 10 lines with a 1-line window: `extra.buffer` and a `find` region
    // reaching past the window are still found.
    let body: String = (0..10).map(|i| format!("l{i}\n")).collect();
    let mut f = ex(&body);
    lua(
        &mut f,
        "local to = require('neo.textobjects')
         to.config.n_lines = 1
         to.add{W={find=function() return {{a={0,0,9,2}}} end}}",
    )
    .unwrap();
    cursor(&mut f, 15);
    keys(&mut f, "m a B");
    assert_eq!(msg(&f), None);
    assert_eq!(prim(&f), Range::new(0, 30));
    cursor(&mut f, 15);
    keys(&mut f, "m a W");
    assert_eq!(msg(&f), None);
    assert_eq!(prim(&f), Range::new(0, 29));
}

#[test]
fn query_object_larger_than_the_window() {
    let Some(mut f) = nt_tx("(a\nb\nx\nc\nd)") else {
        return;
    };
    lua(&mut f, "require('neo.textobjects').config.n_lines = 1").unwrap();
    cursor(&mut f, 5);
    keys(&mut f, "m a L");
    assert_eq!(msg(&f), None);
    assert_eq!(prim(&f), Range::new(0, 11));
}

/// Runs `select('a', id)` from `:lua`, counting calls of `neo.<name>`
/// (a dotted path) during it; leaves the count in the message.
fn count_calls(f: &mut Fx, path: &str, id: &str) -> usize {
    let (tbl, field) = match path.rsplit_once('.') {
        Some((t, k)) => (format!("neo.{t}"), k.to_string()),
        None => ("neo".to_string(), path.to_string()),
    };
    lua(
        f,
        &format!(
            "local t, n = {tbl}, 0
             local real = t.{field}
             t.{field} = function(...) n = n + 1 return real(...) end
             local ok, err = pcall(require('neo.textobjects').select, 'a', '{id}')
             t.{field} = real
             assert(ok, err)
             neo.notify(tostring(n))"
        ),
    )
    .unwrap();
    msg(f).unwrap().parse().unwrap()
}

#[test]
fn many_selections_search_once() {
    let mut f = tx("(a)\n(b)\n(c)\nf(x, y) g(z, w)\n");
    let p = f.focus();
    f.s.pane_mut(p).unwrap().selection = Selection::new(
        vec![Range::new(1, 2), Range::new(5, 6), Range::new(9, 10)],
        0,
    );
    // One window for all three (plus the last line, for `buffer_range`).
    assert_eq!(count_calls(&mut f, "lines", "("), 2);
    assert_eq!(
        f.sel().ranges(),
        &[Range::new(0, 3), Range::new(4, 7), Range::new(8, 11)]
    );
    // The built-in argument object splits the window's pairs once.
    f.s.pane_mut(p).unwrap().selection =
        Selection::new(vec![Range::new(14, 15), Range::new(25, 26)], 0);
    let n = count_calls(&mut f, "lines", "a");
    assert!(n <= 3, "{n}");
    assert_eq!(f.sel().ranges(), &[Range::new(14, 17), Range::new(23, 26)]);
}

#[test]
fn many_selections_query_once() {
    let Some(mut f) = nt_tx("(a) (b) (c)") else {
        return;
    };
    let p = f.focus();
    f.s.pane_mut(p).unwrap().selection = Selection::new(
        vec![Range::new(1, 2), Range::new(5, 6), Range::new(9, 10)],
        0,
    );
    assert_eq!(count_calls(&mut f, "treesitter.matches", "L"), 1);
    assert_eq!(
        f.sel().ranges(),
        &[Range::new(0, 3), Range::new(4, 7), Range::new(8, 11)]
    );
}

#[test]
fn diagnostic_object_and_lua_api() {
    use crate::core::diagnostic::{Diagnostic, Severity};
    let mut f = bx("let x = 1;\nfoo(bar)\n");
    let b = f.buffer_of(f.focus());
    *f.s.buffer_mut(b).unwrap().diagnostics_mut() = vec![Diagnostic {
        range: 15..18,
        severity: Severity::Warn,
        message: "w".into(),
        source: Some("src".into()),
        code: None,
        client: crate::lsp::ClientId(1),
    }];
    lua(
        &mut f,
        "local d = neo.diagnostics(1, 2)[1]\n\
         assert(#neo.diagnostics(0, 1) == 0)\n\
         assert(d.range[1] == 1 and d.range[2] == 4 and d.range[3] == 1 and d.range[4] == 7)\n\
         assert(d.severity == 'warn' and d.message == 'w' and d.source == 'src')",
    )
    .unwrap();
    cursor(&mut f, 0);
    keys(&mut f, "m a d");
    assert_eq!(prim(&f), Range::new(15, 18), "{:?}", msg(&f));
}

#[test]
fn match_brackets_shares_the_m_prefix() {
    let mut f = tx("f(a, b)");
    cursor(&mut f, 1);
    keys(&mut f, "m m");
    assert_eq!(prim(&f).cursor(), 6);
    cursor(&mut f, 2);
    keys(&mut f, "m a (");
    assert_eq!(prim(&f), Range::new(1, 7));
}

#[test]
fn offscreen_textobject_and_set_selections_scroll_cursor_into_view() {
    let mut text = String::from("// first\n");
    for i in 1..58 {
        text.push_str(&format!("line {i}\n"));
    }
    text.push_str("// last\n");
    let mut f = fx(80, 10);
    f.s.set_system_runtime(runtime());
    let dir = cfg(&f);
    f.s.load_config(dir);
    f.open_text(&text);
    f.s.apply(
        f.w,
        EvalLua(r#"require('neo.textobjects').add{ c = { pattern = "//[^\n]*", inner = "^//%s*().*()" } }"#.into()),
    )
    .unwrap();
    // This checks where the view lands, not the animation on the way.
    lua(&mut f, "require('neo.scroll').disable()").unwrap();
    cursor(&mut f, 9);
    assert_eq!(f.scroll(), 0);
    keys(&mut f, "m i n c");
    let target = text.find("last").unwrap();
    assert_eq!(prim(&f).from(), target);
    assert!(
        f.scroll() > 0 && f.scroll() <= 58 && 58 < f.scroll() + 9,
        "scroll: {}",
        f.scroll()
    );
    keys(&mut f, "m i l c");
    assert_eq!(prim(&f).from(), text.find("first").unwrap());
    assert_eq!(f.scroll(), 0);

    // Direct `neo.set_selections` scrolls offscreen row into view too.
    lua(&mut f, "neo.set_selections({{cursor={0, 0}}})").unwrap();
    assert_eq!(f.scroll(), 0);
    lua(&mut f, "neo.set_selections({{cursor={58, 0}}})").unwrap();
    assert!(
        f.scroll() > 0 && 58 < f.scroll() + 9,
        "scroll: {}",
        f.scroll()
    );

    // Resizing window smaller also keeps cursor visible.
    f.s.resize(f.w, 80, 4);
    assert!(58 < f.scroll() + 3, "scroll after resize: {}", f.scroll());
}
