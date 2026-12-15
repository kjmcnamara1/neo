//! The UI plugins (`runtime/lua/neo/{submode,zen,notify,breadcrumbs}.lua`
//! and friends), driven through keys on a session that loads the repo's
//! system runtime.

use std::path::PathBuf;

use crate::core::action::tests::{Fx, fx};
use crate::core::keyparse::parse_keys;

fn ux(text: &str) -> Fx {
    let runtime = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime"));
    let mut f = fx(100, 30);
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

fn width_of(f: &Fx, p: crate::core::ids::PaneId) -> u16 {
    let area = f.s.window_area(f.w);
    f.win()
        .layout
        .rects(area)
        .into_iter()
        .find(|r| r.0 == p)
        .unwrap()
        .1
        .width
}

#[test]
fn resize_submode_repeats_until_another_key() {
    let mut f = ux("a\n");
    let a = f.focus();
    keys(&mut f, "ctrl-w v");
    let b = f.focus();
    keys(&mut f, "ctrl-w r l l l L esc");
    assert_eq!(width_of(&f, b), 49 + 8);
    // The submode ended: `l` moves the cursor again.
    keys(&mut f, "ctrl-w h");
    assert_eq!(f.focus(), a);
}

#[test]
fn zen_hides_chrome_and_restores_it() {
    let mut f = ux("a\n");
    f.s.config.options.statusline = Some(true);
    f.s.rebuild_config();
    let before = f.focus();
    keys(&mut f, "alt-z");
    assert!(!f.win().options.statusline);
    assert_ne!(f.focus(), before);
    assert_eq!(f.buffer_of(f.focus()), f.buffer_of(before));
    keys(&mut f, "alt-z");
    assert!(f.win().options.statusline);
    assert_eq!(f.focus(), before);
    assert_eq!(f.win().layout.panes(), vec![before]);
}

fn lua(f: &mut Fx, code: &str) {
    f.s.apply(f.w, crate::core::action::Action::EvalLua(code.to_string()))
        .unwrap();
    assert!(
        f.win().message.as_ref().is_none_or(|m| !m.error),
        "{:?}",
        f.win().message
    );
}

fn popup_text(f: &Fx) -> String {
    let p = f.s.which_key_popup(f.w).expect("which-key popup");
    p.rows
        .iter()
        .map(|r| r.0.clone())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn which_key_shows_desc_and_group_labels() {
    let mut f = ux("a\n");
    lua(
        &mut f,
        r#"neo.keys.normal["space x"] = { group = "extras" }
           neo.keys.normal["space x a"] = { function() end, desc = "do the thing" }
           neo.keys.normal["space x b"] = { "undo", desc = "take it back" }"#,
    );
    keys(&mut f, "space x");
    let text = popup_text(&f);
    assert!(text.contains("extras"), "{text}");
    assert!(text.contains("do the thing"), "{text}");
    assert!(text.contains("take it back"), "{text}");
    keys(&mut f, "esc");
    keys(&mut f, "space");
    assert!(popup_text(&f).contains("extras"));
    keys(&mut f, "esc f1");
    assert!(popup_text(&f).contains("Normal"));
    lua(
        &mut f,
        r#"local n = 0
           for _, e in ipairs(neo.keymaps()) do
             if e.keys == "space x a" then n = n + 1; assert(e.desc == "do the thing", e.desc) end
           end
           assert(n == 2, n)"#,
    );
}

#[test]
fn toasts_history_and_debug_helpers() {
    let mut f = ux("one\ntwo\n");
    lua(&mut f, "dd({ b = 2, a = { 1 } }, 'x')");
    let t = &f.win().toasts[0];
    assert_eq!(t.text, "{\n  a = {\n    [1] = 1,\n  },\n  b = 2,\n}\n\"x\"");
    keys(&mut f, "space n");
    assert!(f.win().toasts.is_empty());
    lua(&mut f, "dc(42)");
    assert_eq!(f.text(), "one\n42\ntwo\n");
    keys(&mut f, "space N");
    let shown = f.buffer_of(f.focus());
    assert!(
        f.s.buffer(shown)
            .unwrap()
            .text
            .to_string()
            .contains("[info] Debug {")
    );
    let err = f.s.apply(
        f.w,
        crate::core::action::Action::EvalLua("neo.toast('x', { level = 'nope' })".into()),
    );
    assert!(err.unwrap_err().to_string().contains("unknown level"));
}
