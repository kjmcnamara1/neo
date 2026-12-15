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
