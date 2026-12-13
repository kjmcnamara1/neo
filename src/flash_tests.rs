//! The flash plugin (`runtime/lua/neo/flash.lua`, bound to `f` by
//! `runtime/plugin/flash.lua`) and flash's search mode (`/` labels),
//! driven through keys on a session that loads the repo's system runtime.

use std::path::PathBuf;

use crate::core::action::tests::{Fx, fx};
use crate::core::keyparse::parse_keys;
use crate::core::selection::Range;
use crate::core::session::FlashMatch;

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
}

/// Feeds single characters (which `parse_keys` would read as key names).
fn typed(f: &mut Fx, s: &str) {
    for c in s.chars() {
        f.s.handle_key(f.w, crate::core::key::Key::char(c));
    }
}

fn prim(f: &Fx) -> Range {
    f.sel().primary()
}

fn lua(f: &mut Fx, code: &str) {
    f.s.apply(f.w, crate::core::action::Action::EvalLua(code.to_string()))
        .unwrap();
}

fn flash(f: &Fx) -> Vec<FlashMatch> {
    f.win().flash.as_ref().expect("flash shown").matches.clone()
}

#[test]
fn f_highlights_live_as_you_type_and_the_label_key_jumps() {
    let mut f = bx("ab x ab\nab\n");
    keys(&mut f, "f");
    assert!(f.win().prompt.is_none());
    assert!(f.win().flash.is_none());
    // First char: the match at the cursor is unlabelled, the rest get
    // `a`, `s`, ... at once.
    typed(&mut f, "a");
    assert_eq!(
        flash(&f)
            .iter()
            .map(|m| (m.start, m.label))
            .collect::<Vec<_>>(),
        [(5, Some('a')), (8, Some('s')), (0, None)]
    );
    // (A 2-cell number gutter shifts the text right by 2.)
    let frame = crate::render::render_window(&f.s, f.w);
    let label_style = f.s.highlights.ui("FlashLabel");
    // Labels sit over the char after the match.
    assert_eq!(frame.grid.get(8, 0).symbol, "a");
    assert_eq!(frame.grid.get(8, 0).style.fg, label_style.fg);
    assert_eq!(frame.grid.get(3, 1).symbol, "s");
    // The current match keeps its char and gets FlashCurrent.
    assert_eq!(frame.grid.get(2, 0).symbol, "a");
    assert_eq!(
        frame.grid.get(2, 0).style.fg,
        f.s.highlights.ui("FlashCurrent").fg
    );
    // The backdrop dims non-matches.
    let backdrop = f.s.highlights.ui("FlashBackdrop");
    assert_eq!(frame.grid.get(4, 0).style.fg, backdrop.fg);
    // Typing narrows the matches live; no autojump on a single match.
    typed(&mut f, "b");
    assert_eq!(flash(&f).len(), 3);
    // A match ending the line gets its label in the cell just past it.
    let frame = crate::render::render_window(&f.s, f.w);
    assert_eq!(frame.grid.get(9, 0).symbol, "a");
    assert_eq!(frame.grid.get(9, 0).style.fg, label_style.fg);
    assert_eq!(frame.grid.get(8, 0).symbol, "b");
    assert_eq!(
        frame.grid.get(8, 0).style.fg,
        f.s.highlights.ui("FlashMatch").fg
    );
    assert_eq!(frame.grid.get(4, 1).symbol, "s");
    assert_eq!(prim(&f), Range::new(0, 1));
    keys(&mut f, "s");
    assert!(f.win().flash.is_none());
    assert_eq!(prim(&f), Range::new(8, 9));
}

#[test]
fn f_labels_never_block_typing_the_pattern() {
    // `a` cannot be a label for pattern `a` (it would continue it to
    // `aa`, which matches), so typing `a` again extends the pattern.
    let mut f = bx("aa aa\n");
    keys(&mut f, "f");
    typed(&mut f, "a");
    let labels: Vec<Option<char>> = flash(&f).iter().map(|m| m.label).collect();
    assert_eq!(labels, [Some('s'), Some('d'), Some('f'), None]);
    typed(&mut f, "a");
    assert_eq!(
        flash(&f)
            .iter()
            .map(|m| (m.start, m.label))
            .collect::<Vec<_>>(),
        [(3, Some('a')), (0, None)]
    );
    typed(&mut f, "a");
    assert_eq!(prim(&f), Range::new(3, 4));
    assert!(f.win().flash.is_none());
}

#[test]
fn f_enter_jumps_to_the_first_match_and_backspace_edits() {
    let mut f = bx("x ab\n");
    keys(&mut f, "f");
    typed(&mut f, "abx");
    assert!(f.win().flash.is_none());
    keys(&mut f, "backspace");
    assert_eq!(flash(&f).len(), 1);
    assert_eq!(prim(&f), Range::new(0, 1));
    keys(&mut f, "enter");
    assert_eq!(prim(&f), Range::new(2, 3));
}

#[test]
fn f_esc_cancels() {
    let mut f = bx("ab ab\n");
    keys(&mut f, "f");
    typed(&mut f, "ab");
    keys(&mut f, "esc");
    assert!(f.win().flash.is_none());
    assert_eq!(prim(&f), Range::new(0, 1));
}

#[test]
fn backslash_fuzzy_matches_a_subsequence() {
    let mut f = bx("abc aec\n");
    keys(&mut f, "\\");
    typed(&mut f, "ac");
    assert_eq!(
        flash(&f)
            .iter()
            .map(|m| (m.start, m.end, m.label))
            .collect::<Vec<_>>(),
        [(4, 7, Some('s')), (0, 3, None)]
    );
    typed(&mut f, "s");
    assert_eq!(prim(&f), Range::new(4, 5));
}

#[test]
fn f_searches_smart_case_by_default() {
    let mut f = bx("aB Ab ab\n");
    keys(&mut f, "f");
    typed(&mut f, "a");
    assert_eq!(
        flash(&f)
            .iter()
            .map(|m| (m.start, m.label))
            .collect::<Vec<_>>(),
        [(3, Some('a')), (6, Some('s')), (0, None)]
    );
    // An uppercase letter in the pattern makes it sensitive.
    typed(&mut f, "B");
    assert_eq!(
        flash(&f)
            .iter()
            .map(|m| (m.start, m.label))
            .collect::<Vec<_>>(),
        [(0, None)]
    );
    keys(&mut f, "backspace");
    assert_eq!(flash(&f).len(), 3);
}

#[test]
fn f_with_ignorecase_off_is_sensitive() {
    let mut f = bx("aB Ab ab\n");
    lua(&mut f, "neo.o.ignorecase = false");
    keys(&mut f, "f");
    typed(&mut f, "a");
    assert_eq!(
        flash(&f)
            .iter()
            .map(|m| (m.start, m.label))
            .collect::<Vec<_>>(),
        [(6, Some('a')), (0, None)]
    );
}

#[test]
fn search_is_smart_case_by_default() {
    let mut f = bx("ab AB\n");
    keys(&mut f, "/");
    typed(&mut f, "ab");
    keys(&mut f, "enter");
    assert_eq!(prim(&f), Range::new(3, 5));
}

#[test]
fn search_prompt_labels_matches_and_a_label_key_jumps() {
    let mut f = bx("ab x ab\n");
    keys(&mut f, "/");
    typed(&mut f, "ab");
    // The incremental search sits on the second match; the first is
    // labelled `a` (no backdrop in search mode).
    let flash = f.win().flash.as_ref().expect("search labels shown");
    assert!(!flash.backdrop);
    assert_eq!(
        flash
            .matches
            .iter()
            .map(|m| (m.start, m.label, m.current))
            .collect::<Vec<_>>(),
        [(5, None, true), (0, Some('a'), false)]
    );
    typed(&mut f, "a");
    assert!(f.win().prompt.is_none());
    assert!(f.win().flash.is_none());
    assert!(f.win().hlsearch);
    assert_eq!(prim(&f), Range::new(0, 2));
    assert_eq!(f.s.registers().get('/').unwrap(), ["ab"]);
}
