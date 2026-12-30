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
        [(0, None), (5, Some('a')), (8, Some('s'))]
    );
    // (A 2-cell number gutter shifts the text right by 2; the top bar shifts down by `top`.)
    let top = f.s.window_area(f.w).y;
    let frame = crate::render::render_window(&f.s, f.w);
    let label_style = f.s.highlights.ui("FlashLabel");
    // Labels sit over the char after the match.
    assert_eq!(frame.grid.get(8, top).symbol, "a");
    assert_eq!(frame.grid.get(8, top).style.fg, label_style.fg);
    assert_eq!(frame.grid.get(3, top + 1).symbol, "s");
    // The current match keeps its char under the cursor.
    assert_eq!(frame.grid.get(2, top).symbol, "a");
    assert_eq!(frame.cursor, Some((2, top)));
    // The backdrop dims non-matches.
    let backdrop = f.s.highlights.ui("FlashBackdrop");
    assert_eq!(frame.grid.get(4, top).style.fg, backdrop.fg);
    // Typing narrows the matches live; no autojump on a single match.
    typed(&mut f, "b");
    assert_eq!(flash(&f).len(), 3);
    // A match ending the line gets its label in the cell just past it.
    let frame = crate::render::render_window(&f.s, f.w);
    assert_eq!(frame.grid.get(9, top).symbol, "a");
    assert_eq!(frame.grid.get(9, top).style.fg, label_style.fg);
    assert_eq!(frame.grid.get(8, top).symbol, "b");
    assert_eq!(
        frame.grid.get(8, top).style.fg,
        f.s.highlights.ui("FlashMatch").fg
    );
    assert_eq!(frame.grid.get(4, top + 1).symbol, "s");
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
    assert_eq!(labels, [None, Some('s'), Some('d'), Some('f')]);
    typed(&mut f, "a");
    assert_eq!(
        flash(&f)
            .iter()
            .map(|m| (m.start, m.label))
            .collect::<Vec<_>>(),
        [(0, None), (3, Some('a'))]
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
        [(0, 3, None), (4, 7, Some('s'))]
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
        [(0, None), (3, Some('a')), (6, Some('s'))]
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
        [(0, None), (6, Some('a'))]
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

#[test]
fn f_labels_backward_and_visible_matches_equally() {
    // 1. Single-line distance: backward match closer than forward match gets `'a'`.
    let mut f = bx("ab   ab          ab\n");
    f.set_sel(Range::new(5, 6));
    keys(&mut f, "f");
    typed(&mut f, "ab");
    assert_eq!(
        flash(&f)
            .iter()
            .map(|m| (m.start, m.label))
            .collect::<Vec<_>>(),
        [(5, None), (0, Some('a')), (17, Some('s'))]
    );
    typed(&mut f, "a");
    assert_eq!(prim(&f), Range::new(0, 1));

    // 2. Viewport restriction + bidirectional multi-line jump.
    let mut text = String::new();
    for i in 0..100 {
        text.push_str(&format!("foo line {i:02}\n"));
    }
    let mut f = bx(&text);
    f.s.resize(f.w, 80, 10);
    f.s.pane_mut(f.focus()).unwrap().scroll = 45;
    let line50 = text.find("foo line 50").unwrap();
    f.set_sel(Range::new(line50, line50 + 1));
    keys(&mut f, "f");
    typed(&mut f, "foo");
    let ms = flash(&f);
    assert_eq!(ms.len(), 9, "only visible rows 45..54 should match");
    assert!(ms.iter().all(|m| {
        let l =
            f.s.buffer(f.buffer_of(f.focus()))
                .unwrap()
                .text
                .char_to_line(m.start);
        (45..54).contains(&l)
    }));
    // Row 49 (above) and row 51 (below) are both row-distance 1 -> labeled before row 48/52.
    let line49 = text.find("foo line 49").unwrap();
    let label49 = ms
        .iter()
        .find(|m| m.start == line49)
        .and_then(|m| m.label)
        .expect("row 49 above cursor must have a label");
    assert!(matches!(label49, 'a' | 's'));
    typed(&mut f, &label49.to_string());
    assert_eq!(prim(&f), Range::new(line49, line49 + 1));
}

#[test]
fn f_labels_matches_in_other_panes_and_jumps_there() {
    let mut f = bx("zz\n");
    let left = f.win().focus;
    keys(&mut f, "ctrl-w v");
    let other = f._tmp.path().join("g.txt");
    std::fs::write(&other, "x zq\n").unwrap();
    f.do_(crate::core::action::Action::OpenFile {
        path: other,
        force: false,
    });
    let right = f.win().focus;
    assert_ne!(left, right);
    keys(&mut f, "f");
    typed(&mut f, "z");
    let ms = flash(&f);
    // The focused pane's match comes first; the other pane's are labelled.
    assert_eq!(ms[0].pane, right);
    assert!(ms.iter().any(|m| m.pane == left && m.label.is_some()));
    // `z` continues `zz` in the left pane, so it is no label.
    assert!(
        ms.iter()
            .all(|m| m.label != Some('q') && m.label != Some('z'))
    );
    let label = ms.iter().find(|m| m.pane == left).unwrap().label.unwrap();
    typed(&mut f, &label.to_string());
    assert_eq!(f.win().focus, left);
    assert!(f.win().flash.is_none());
    assert_eq!(prim(&f).cursor(), 0);
}

/// `bx` with the fixture grammar for `*.nt` and `body` open in `f.nt`.
fn nt(body: &str) -> Option<Fx> {
    let rt = crate::test_support::fixture_runtime()?;
    let fixture = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/neotest"
    ));
    let mut f = fx(80, 24);
    f.s.set_system_runtime(PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/runtime"
    )));
    let dir = f._tmp.path().join("cfg");
    std::fs::create_dir_all(&dir).unwrap();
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
    f.do_(crate::core::action::Action::OpenFile {
        path: p,
        force: false,
    });
    f.s.update_syntax();
    Some(f)
}

#[test]
fn m_n_labels_nodes_around_the_cursor_and_selects_one() {
    let Some(mut f) = nt("(a (b c))") else { return };
    lua(&mut f, "neo.set_selections({ { cursor = { 0, 4 } } })");
    keys(&mut f, "m n");
    let ms = flash(&f);
    // b, (b c), (a (b c)): two zero-width ends each, rainbow by depth.
    assert_eq!(ms.len(), 6);
    assert_eq!((ms[0].start, ms[0].end, ms[0].label), (4, 4, Some('a')));
    assert_eq!((ms[1].start, ms[1].label), (5, Some('a')));
    assert_eq!(ms[2].rainbow, Some(1));
    typed(&mut f, "s");
    assert!(f.win().flash.is_none());
    assert_eq!((prim(&f).from(), prim(&f).to()), (3, 8));
}

#[test]
fn m_shift_n_labels_nodes_around_matches() {
    let Some(mut f) = nt("(a (bb c))\n(bb)") else {
        return;
    };
    keys(&mut f, "m N");
    typed(&mut f, "bb");
    let ms = flash(&f);
    assert!(ms.iter().all(|m| m.start == m.end && m.label != Some('b')));
    // bb, (bb c), (a (bb c)), document, bb, (bb): six nodes.
    assert_eq!(ms.len(), 12);
    let l = ms.iter().find(|m| m.start == 11).unwrap().label.unwrap();
    typed(&mut f, &l.to_string());
    assert_eq!((prim(&f).from(), prim(&f).to()), (11, 15));
}

#[test]
fn alt_s_toggles_search_labels() {
    let mut f = bx("ab x ab\n");
    keys(&mut f, "/");
    typed(&mut f, "ab");
    assert!(f.win().flash.is_some());
    keys(&mut f, "alt-s");
    assert!(f.win().flash.is_none());
    // Without labels `a` is typed, not a jump.
    typed(&mut f, "a");
    assert_eq!(f.win().prompt.as_ref().unwrap().line, "aba");
    keys(&mut f, "backspace alt-s");
    assert!(f.win().flash.is_some());
}
