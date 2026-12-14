//! The explorer runtime (`runtime/lua/neo/explorer.lua`), driven through
//! keys on a session that loads the repo's system runtime.

use std::path::PathBuf;

use crate::core::action::Action::EvalLua;
use crate::core::action::tests::{Fx, fx};
use crate::core::explorer::parse_line;
use crate::core::keyparse::parse_keys;
use crate::core::layout::Place;

fn runtime() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime"))
}

/// A session with the runtime loaded and `src/b.rs` open in a project
/// holding `a.txt` and `src/b.rs`.
fn ex() -> Fx {
    let mut f = fx(100, 30);
    f.s.set_system_runtime(runtime());
    let cfg = f._tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    f.s.load_config(cfg);
    assert!(f.s.runtime_errors.is_empty(), "{:?}", f.s.runtime_errors);
    let root = f._tmp.path().join("proj");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("a.txt"), "alpha\n").unwrap();
    std::fs::write(root.join("src/b.rs"), "fn b() {}\n").unwrap();
    f.do_(crate::core::action::Action::OpenFile {
        path: root.join("src/b.rs"),
        force: false,
    });
    f
}

fn keys(f: &mut Fx, s: &str) {
    for k in parse_keys(s).unwrap() {
        f.s.handle_key(f.w, k);
    }
    assert!(f.message().is_none_or(|m| !m.error), "{:?}", f.message());
}

/// The name on the focused pane's cursor line.
fn cursor_name(f: &Fx) -> String {
    let t = f.text();
    let row = t[..f.sel().primary().cursor()].matches('\n').count();
    parse_line(t.lines().nth(row).unwrap()).name.to_string()
}

#[test]
fn space_e_toggles_a_sidebar_on_the_current_file() {
    let mut f = ex();
    let origin = f.focus();
    keys(&mut f, "space e");
    let win = f.win();
    let panel = &win.layout.panels()[0];
    assert!(matches!(panel.place, Place::Dock { .. }));
    let rect = win
        .layout
        .rects(f.s.window_area(f.w))
        .into_iter()
        .find(|(p, _)| *p == f.focus())
        .unwrap()
        .1;
    assert_eq!(rect.width, 40);
    assert_ne!(f.focus(), origin);
    assert_eq!(cursor_name(&f), "b.rs");
    keys(&mut f, "space e");
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.focus(), origin);
}

#[test]
fn a_float_layout_closes_when_a_file_opens() {
    let mut f = ex();
    let origin = f.focus();
    f.s.apply(
        f.w,
        EvalLua(r#"require("neo.explorer").setup{ layout = "select" }"#.into()),
    )
    .unwrap();
    keys(&mut f, "space e");
    assert!(matches!(
        f.win().layout.panels()[0].place,
        Place::Float { .. }
    ));
    // Up to the root line's child `a.txt`.
    let t = f.text();
    let row = t
        .lines()
        .position(|l| parse_line(l).name == "a.txt")
        .unwrap();
    let at = t
        .lines()
        .take(row)
        .map(|l| l.chars().count() + 1)
        .sum::<usize>()
        + 2;
    f.set_sel(crate::core::selection::Range::point(at, t.chars().count()));
    keys(&mut f, "enter");
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.focus(), origin);
    assert!(f.text().starts_with("alpha"));
}

#[test]
fn each_window_has_its_own_sidebar() {
    use crate::core::session::SpaceRequest;
    let mut f = ex();
    let root = f._tmp.path().join("proj");
    f.s.apply(
        f.w,
        EvalLua(r#"require("neo.explorer").setup{ collapse = false, preview = "float" }"#.into()),
    )
    .unwrap();
    assert!(!f.s.explorer_opts.collapse);
    assert_eq!(
        f.s.explorer_opts.preview,
        crate::core::explorer::Preview::Float
    );
    let w2 = f.s.attach(&root, &SpaceRequest::Auto, 100, 30);
    let w1 = f.w;
    let press = |f: &mut Fx, w, s: &str| {
        for k in parse_keys(s).unwrap() {
            f.s.handle_key(w, k);
        }
    };
    press(&mut f, w1, "space e");
    press(&mut f, w2, "space e");
    let panels = |f: &Fx, w| f.s.window(w).unwrap().layout.panels().len();
    assert_eq!((panels(&f, w1), panels(&f, w2)), (1, 1));
    let tree = |f: &Fx, w| {
        let win = f.s.window(w).unwrap();
        f.s.pane(win.focus).unwrap().buffer
    };
    assert_ne!(tree(&f, w1), tree(&f, w2), "separate trees");
    // Folding in one leaves the other alone.
    press(&mut f, w2, "g g j enter");
    let text = |f: &Fx, w| f.s.buffer(tree(f, w)).unwrap().text.to_string();
    assert_ne!(text(&f, w1), text(&f, w2));
    let before = (tree(&f, w2), text(&f, w2));
    press(&mut f, w2, "space e");
    assert_eq!((panels(&f, w1), panels(&f, w2)), (1, 0));
    // Hidden and shown again: the same tree, folds (and filter) kept.
    press(&mut f, w2, "space e");
    assert_eq!((tree(&f, w2), text(&f, w2)), before);
    press(&mut f, w1, "space e");
    assert_eq!(panels(&f, w1), 0);
    // It goes with its window.
    f.s.close_window(w2);
    assert!(f.s.buffer(before.0).is_none());
}
