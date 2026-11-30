//! Multibuffers in a session: edits reaching the files, the files'
//! edits reaching the multibuffer, undo, writing and opening excerpts.

use std::path::PathBuf;

use crate::core::action::Action;
use crate::core::action::tests::{Fx, fx};
use crate::core::ids::BufferId;
use crate::core::items::Target;
use crate::core::keyparse::parse_keys;
use crate::core::multi::HEADER_EDIT;
use crate::core::multi_buffers::Location;
use crate::core::selection::{Range, Selection};

const MULTI: &str = "a.txt\na4\na5\na6\nb.txt\nb0\nb1\n";

fn root(f: &Fx) -> PathBuf {
    f._tmp.path().join("proj")
}

/// `a.txt` (lines a0..a9) and `b.txt` ("b0\nb1", no final newline) in a
/// multibuffer around a5 and b0, one line of context.
fn mx() -> (Fx, BufferId) {
    let mut f = fx(60, 20);
    let root = root(&f);
    let a: String = (0..10).map(|i| format!("a{i}\n")).collect();
    std::fs::write(root.join("a.txt"), a).unwrap();
    std::fs::write(root.join("b.txt"), "b0\nb1").unwrap();
    let locs = [
        Location {
            target: Target::Path(root.join("a.txt")),
            rows: Some((5, 5)),
        },
        Location {
            target: Target::Path(root.join("b.txt")),
            rows: Some((0, 0)),
        },
    ];
    let m = f.s.open_multi(f.w, Some("m".into()), &locs, 1).unwrap();
    assert_eq!(f.text(), MULTI);
    (f, m)
}

fn keys(f: &mut Fx, s: &str) {
    for k in parse_keys(s).unwrap() {
        f.s.handle_key(f.w, k);
    }
}

fn file(f: &Fx, name: &str) -> String {
    let path = root(f).join(name);
    let b = f.s.buffer_for_file(&path).unwrap();
    f.s.buffer(b).unwrap().text.to_string()
}

fn file_buf(f: &Fx, name: &str) -> BufferId {
    f.s.buffer_for_file(&root(f).join(name)).unwrap()
}

/// The cursor at the start of multibuffer line `row`.
fn goto_row(f: &mut Fx, row: usize) {
    let text = ropey::Rope::from_str(&f.text());
    let at = text.line_to_char(row);
    f.set_sel(Range::new(at, at + 1));
}

fn error(f: &Fx) -> Option<String> {
    f.message().filter(|m| m.error).map(|m| m.text)
}

#[test]
fn typing_in_an_excerpt_edits_the_file() {
    let (mut f, _) = mx();
    goto_row(&mut f, 2);
    keys(&mut f, "i X Y esc");
    assert_eq!(error(&f), None);
    assert_eq!(f.text(), MULTI.replace("a5", "XYa5"));
    assert!(file(&f, "a.txt").contains("a4\nXYa5\na6"));
    // One insert session is one undo step.
    keys(&mut f, "u");
    assert_eq!(f.text(), MULTI);
    assert!(file(&f, "a.txt").contains("a4\na5\na6"));
    keys(&mut f, "U");
    assert_eq!(f.text(), MULTI.replace("a5", "XYa5"));
}

#[test]
fn edits_in_the_file_show_in_the_multibuffer() {
    let (mut f, _) = mx();
    let a = file_buf(&f, "a.txt");
    let text = f.s.buffer(a).unwrap().text.clone();
    // Inside the excerpt (a5) and outside it (a0).
    let at = text.line_to_char(5);
    let cs = crate::core::changeset::ChangeSet::from_changes(
        text.len_chars(),
        [(0, 0, Some("zz".into())), (at, at, Some("Q".into()))],
    );
    f.s.edit_buffer(a, cs);
    assert_eq!(f.text(), MULTI.replace("a5", "Qa5"));
}

#[test]
fn headers_cant_be_edited() {
    let (mut f, _) = mx();
    goto_row(&mut f, 0);
    keys(&mut f, "i x");
    assert_eq!(error(&f).as_deref(), Some(HEADER_EDIT));
    assert_eq!(f.text(), MULTI);
}

#[test]
fn cursors_in_two_files_edit_both_as_one_step() {
    let (mut f, _) = mx();
    let t = ropey::Rope::from_str(MULTI);
    let (a5, b0) = (t.line_to_char(2), t.line_to_char(5));
    let p = f.focus();
    f.s.pane_mut(p).unwrap().selection =
        Selection::new(vec![Range::new(a5, a5 + 1), Range::new(b0, b0 + 1)], 0);
    keys(&mut f, "i Z esc");
    assert_eq!(f.text(), MULTI.replace("a5", "Za5").replace("b0", "Zb0"));
    assert_eq!(file(&f, "b.txt"), "Zb0\nb1");
    keys(&mut f, "u");
    assert_eq!(f.text(), MULTI);
    assert_eq!(file(&f, "b.txt"), "b0\nb1");
}

#[test]
fn deleting_the_last_line_of_a_file_without_final_newline() {
    let (mut f, _) = mx();
    goto_row(&mut f, 6);
    keys(&mut f, "x d");
    assert_eq!(error(&f), None);
    assert_eq!(file(&f, "b.txt"), "b0\n");
    assert_eq!(f.text(), "a.txt\na4\na5\na6\nb.txt\nb0\n");
}

#[test]
fn a_line_pasted_after_an_excerpt_joins_it() {
    let (mut f, _) = mx();
    goto_row(&mut f, 3);
    keys(&mut f, "x y p");
    assert_eq!(error(&f), None);
    assert!(file(&f, "a.txt").contains("a6\na6\na7"));
    assert_eq!(f.text(), MULTI.replace("a6\n", "a6\na6\n"));
    // After "b1", which has no line break, the file gains one first.
    goto_row(&mut f, 7);
    keys(&mut f, "x y p");
    assert_eq!(error(&f), None);
    assert_eq!(file(&f, "b.txt"), "b0\nb1\nb1");
}

#[test]
fn write_saves_the_changed_files() {
    let (mut f, _) = mx();
    goto_row(&mut f, 2);
    keys(&mut f, "i X esc");
    f.do_(Action::Write { path: None });
    let on_disk = std::fs::read_to_string(root(&f).join("a.txt")).unwrap();
    assert!(on_disk.contains("Xa5"));
    assert!(!f.s.buffer(file_buf(&f, "a.txt")).unwrap().modified());
    assert_eq!(f.message().unwrap().text, "wrote 1 buffer(s)");
}

#[test]
fn alt_enter_opens_the_excerpt_and_ctrl_o_comes_back() {
    let (mut f, m) = mx();
    goto_row(&mut f, 3);
    keys(&mut f, "alt-enter");
    let a = file_buf(&f, "a.txt");
    assert_eq!(f.buffer_of(f.focus()), a);
    let text = f.s.buffer(a).unwrap().text.clone();
    assert_eq!(f.sel().primary().cursor(), text.line_to_char(6));
    keys(&mut f, "ctrl-o");
    assert_eq!(f.buffer_of(f.focus()), m);
    assert_eq!(f.text(), MULTI);
}

#[test]
fn undo_waits_for_files_changed_since() {
    let (mut f, _) = mx();
    goto_row(&mut f, 2);
    keys(&mut f, "i X esc");
    let a = file_buf(&f, "a.txt");
    let cs = crate::core::changeset::ChangeSet::from_changes(
        f.s.buffer(a).unwrap().text.len_chars(),
        [(0, 0, Some("q".into()))],
    );
    f.s.edit_buffer(a, cs);
    keys(&mut f, "u");
    assert_eq!(
        error(&f).as_deref(),
        Some("a.txt changed since; undo it there")
    );
    assert!(f.text().contains("Xa5"));
    assert!(matches!(
        f.s.apply(f.w, Action::Earlier(1)),
        Err(e) if e.to_string().contains("time travel")
    ));
}

#[test]
fn closing_the_multibuffer_drops_it_but_keeps_the_files() {
    let (mut f, m) = mx();
    goto_row(&mut f, 2);
    keys(&mut f, "i X esc alt-enter");
    let a = file_buf(&f, "a.txt");
    assert_eq!(f.buffer_of(f.focus()), a);
    // The pane's jumplist still holds it.
    f.s.drop_stale_multis();
    assert!(f.s.buffer(m).is_some());
    let p = f.focus();
    f.s.pane_mut(p).unwrap().jumps = Default::default();
    f.s.drop_stale_multis();
    assert!(f.s.buffer(m).is_none());
    assert!(f.s.buffer(a).unwrap().modified());
}

#[test]
fn lua_opens_one_and_set_lines_follows() {
    let (mut f, m) = mx();
    let lua = |f: &mut Fx, code: &str| {
        f.s.apply(f.w, Action::EvalLua(code.into()))
            .map_err(|e| e.to_string())
    };
    lua(
        &mut f,
        "neo.multibuffer.open { title = 't', context = 0, \
         locations = { { file = 'b.txt' }, { file = 'a.txt', pos = { 0, 0 } } } }",
    )
    .unwrap();
    assert_eq!(f.text(), "b.txt\nb0\nb1\na.txt\na0\n");
    let err = lua(&mut f, &format!("neo.buf.set_lines({}, {{ 'x' }})", m.0)).unwrap_err();
    assert!(
        err.contains("a multibuffer's lines come from its files"),
        "{err}"
    );
    let b = file_buf(&f, "b.txt");
    lua(
        &mut f,
        &format!("neo.buf.set_lines({}, {{ 'n0', 'n1', 'n2' }})", b.0),
    )
    .unwrap();
    // Replaced outside history: the excerpt keeps its span, in whole lines.
    assert_eq!(f.text(), "b.txt\nn0\nn1\na.txt\na0\n");
}
