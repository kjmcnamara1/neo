//! The picker runtime (`runtime/lua/neo/picker/`, `runtime/lua/neo/win.lua`),
//! driven through keys on a session that loads the repo's system runtime.

use std::path::PathBuf;

use crate::core::action::Action::EvalLua;
use crate::core::action::tests::{Fx, fx};
use crate::core::keyparse::parse_keys;
use crate::core::prompt::PromptKind;
use crate::finder::FinderMsg;

fn runtime() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime"))
}

/// A session with the runtime loaded, `a.txt`/`src/b.rs`/`.hidden` in the
/// project and `a.txt` open.
fn px() -> Fx {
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
    std::fs::write(root.join(".hidden"), "h\n").unwrap();
    f.do_(crate::core::action::Action::OpenFile {
        path: root.join("a.txt"),
        force: false,
    });
    f
}

fn lua(f: &mut Fx, code: &str) -> Result<(), String> {
    f.s.apply(f.w, EvalLua(code.to_string()))
        .map_err(|e| e.to_string())
}

fn keys(f: &mut Fx, s: &str) {
    for k in parse_keys(s).unwrap() {
        f.s.handle_key(f.w, k);
    }
    assert!(f.message().is_none_or(|m| !m.error), "{:?}", f.message());
}

fn typed(f: &mut Fx, s: &str) {
    for c in s.chars() {
        f.s.handle_key(f.w, crate::core::key::Key::char(c));
    }
}

/// Runs the queued finders to the end, as the server would.
fn run_finders(f: &mut Fx) {
    for job in f.s.take_finder_spawns() {
        let mut batches = Vec::new();
        let r = crate::finder::run(&job.spec, &job.cancel, &mut |b| batches.push(b));
        for b in batches {
            f.s.finder_input(job.id, FinderMsg::Items(b));
        }
        f.s.finder_input(job.id, FinderMsg::Done(r));
    }
}

fn shown_rects(f: &Fx) -> usize {
    let win = f.win();
    win.layout.rects(f.s.window_area(f.w)).len()
}

#[test]
fn files_picker_filters_previews_and_opens() {
    let mut f = px();
    let origin = f.focus();
    keys(&mut f, "space f");
    run_finders(&mut f);
    assert_eq!(f.win().layout.panels().len(), 1);
    assert_eq!(f.win().prompt.as_ref().unwrap().kind, PromptKind::Filter);
    let mut rows: Vec<String> = f.text().lines().map(String::from).collect();
    rows.sort();
    assert_eq!(rows, ["a.txt", "src/b.rs"]);
    typed(&mut f, "b.r");
    assert_eq!(f.text(), "src/b.rs");
    f.s.update_items();
    let panel = f.win().layout.panels()[0].clone();
    let preview = panel.panes().into_iter().find(|p| *p != f.focus()).unwrap();
    let pb = f.s.pane(preview).unwrap().buffer;
    assert_eq!(f.s.buffer(pb).unwrap().text.to_string(), "fn b() {}\n");
    keys(&mut f, "enter");
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.focus(), origin);
    assert_eq!(f.text(), "fn b() {}\n");
}

#[test]
fn preview_toggles_and_hidden_files_rerun() {
    let mut f = px();
    keys(&mut f, "space f");
    run_finders(&mut f);
    keys(&mut f, "esc");
    assert!(f.win().prompt.is_none());
    let with = shown_rects(&f);
    keys(&mut f, "alt-p");
    assert_eq!(shown_rects(&f), with - 1);
    keys(&mut f, "alt-p");
    assert_eq!(shown_rects(&f), with);
    keys(&mut f, "alt-h");
    run_finders(&mut f);
    assert!(f.text().lines().any(|l| l == ".hidden"), "{}", f.text());
    keys(&mut f, "esc");
    assert!(f.win().layout.panels().is_empty());
}

#[test]
fn buffers_picker_switches() {
    let mut f = px();
    let root = f._tmp.path().join("proj");
    f.do_(crate::core::action::Action::OpenFile {
        path: root.join("src/b.rs"),
        force: false,
    });
    keys(&mut f, "space b");
    typed(&mut f, "a.txt");
    keys(&mut f, "enter");
    assert_eq!(f.text(), "alpha\n");
}

#[test]
fn diagnostics_picker_jumps_to_the_range() {
    use crate::core::diagnostic::{Diagnostic, Severity};
    let mut f = px();
    let b = f.buffer_of(f.focus());
    f.s.buffer_mut(b).unwrap().diagnostics = vec![Diagnostic {
        range: 2..4,
        severity: Severity::Warn,
        message: "bad\nthing".into(),
        source: None,
        code: None,
        client: crate::lsp::ClientId(1),
    }];
    keys(&mut f, "space d");
    assert_eq!(f.text(), "WARN bad thing");
    keys(&mut f, "enter");
    assert_eq!(f.text(), "alpha\n");
    assert_eq!(f.sel().primary().cursor(), 2);
}

#[test]
fn setup_changes_the_layout() {
    let mut f = px();
    lua(&mut f, "require('neo.picker').setup{ layout = 'ivy' }").unwrap();
    keys(&mut f, "space f");
    let panel = &f.win().layout.panels()[0];
    assert!(!panel.is_float());
    keys(&mut f, "esc esc");
    lua(
        &mut f,
        "require('neo.picker').pick('files', { layout = 'select' })",
    )
    .unwrap();
    let panel = &f.win().layout.panels()[0];
    assert!(panel.is_float());
    assert_eq!(panel.panes().len(), 1, "select has no preview");
}

#[test]
fn user_source_with_confirm() {
    let mut f = px();
    lua(
        &mut f,
        "require('neo.picker').pick{ title = 'Colours',
           items = { { text = 'red' }, { text = 'blue', hex = '#00f' } },
           confirm = function(p, item) p:close(); neo.notify(item.hex) end }",
    )
    .unwrap();
    typed(&mut f, "blu");
    keys(&mut f, "enter");
    assert_eq!(f.message().unwrap().text, "#00f");
    assert!(f.win().layout.panels().is_empty());
}

#[test]
fn pickers_picker_opens_a_source() {
    let mut f = px();
    keys(&mut f, "space p");
    typed(&mut f, "'buffers");
    keys(&mut f, "enter");
    let panel = &f.win().layout.panels()[0];
    assert_eq!(panel.title.as_deref(), Some("Buffers"));
}

#[test]
fn win_wrapper_shows_hides_and_closes() {
    let mut f = px();
    lua(
        &mut f,
        "W = require('neo.win').new{ text = 'one\\ntwo', title = 'T', width = 20, height = 5 }",
    )
    .unwrap();
    assert_eq!(f.text(), "one\ntwo");
    let b = f.buffer_of(f.focus());
    lua(&mut f, "W:hide()").unwrap();
    assert!(f.win().layout.panels().is_empty());
    assert!(f.s.buffer(b).is_some(), "hide keeps the buffer");
    lua(&mut f, "W:toggle()").unwrap();
    assert_eq!(f.text(), "one\ntwo");
    keys(&mut f, "q");
    assert!(f.win().layout.panels().is_empty());
    assert!(f.s.buffer(b).is_none(), "close deletes it");
}

#[test]
fn alt_enter_works_from_the_picker_input_too() {
    let mut f = px();
    keys(&mut f, "space /");
    typed(&mut f, "alpha");
    run_finders(&mut f);
    keys(&mut f, "alt-enter");
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.text(), "a.txt\nalpha\n");
    // ctrl-q does nothing in a picker now.
    keys(&mut f, "space /");
    typed(&mut f, "alpha");
    run_finders(&mut f);
    keys(&mut f, "esc ctrl-q");
    assert!(!f.win().layout.panels().is_empty());
}

#[test]
fn alt_enter_sends_the_results_to_a_multibuffer() {
    let mut f = px();
    keys(&mut f, "space /");
    typed(&mut f, "ph|fn");
    run_finders(&mut f);
    keys(&mut f, "esc alt-enter");
    assert!(f.win().layout.panels().is_empty());
    let text = f.text();
    let mut excerpts: Vec<&str> = text.split_inclusive('\n').collect();
    excerpts.sort_unstable();
    assert_eq!(
        excerpts,
        ["a.txt\n", "alpha\n", "fn b() {}\n", "src/b.rs\n"],
        "{text}"
    );
    // Edit both files through it and write them.
    keys(&mut f, "% s");
    typed(&mut f, "alpha|fn");
    keys(&mut f, "enter c x esc");
    f.do_(crate::core::action::Action::Write { path: None });
    let root = f._tmp.path().join("proj");
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "x\n");
    assert_eq!(
        std::fs::read_to_string(root.join("src/b.rs")).unwrap(),
        "x b() {}\n"
    );
}

#[test]
fn options_picker_lists_toggles_edits_and_steps() {
    let mut f = px();
    keys(&mut f, "space o");
    let panel = &f.win().layout.panels()[0];
    assert!(panel.is_float());
    assert_eq!(panel.title.as_deref(), Some("Options"));
    assert_eq!(panel.panes().len(), 1);
    assert_eq!(f.text().lines().count(), 14);

    // Filter to cursorline and toggle it twice in place (even over an earlier :set).
    f.do_(crate::core::action::Action::SetOption {
        name: "cursorline".into(),
        value: "false".into(),
    });
    typed(&mut f, "'cursorline");
    assert_eq!(f.text().lines().count(), 1);
    assert!(f.text().contains("false"));
    keys(&mut f, "enter");
    assert!(f.win().options.cursorline);
    assert_eq!(f.win().layout.panels().len(), 1);
    assert!(f.text().contains("true"));
    keys(&mut f, "enter");
    assert!(!f.win().options.cursorline);
    assert!(f.text().contains("false"));

    // Integer option: edit via prompt, invalid value errors without changing.
    keys(&mut f, "f");
    // Clear filter with ctrl-u, then filter to tab_width.
    f.s.handle_key(f.w, crate::core::key::Key::ctrl('u'));
    typed(&mut f, "'tab_width");
    keys(&mut f, "enter");
    assert!(matches!(
        f.win().prompt.as_ref().unwrap().kind,
        PromptKind::Lua(_)
    ));
    typed(&mut f, "2");
    keys(&mut f, "enter");
    assert_eq!(f.win().options.tab_width, 2);
    assert!(f.text().contains(" 2 "), "{}", f.text());

    // ctrl-a / ctrl-x increment/decrement and clamp, r resets to default.
    keys(&mut f, "ctrl-a");
    assert_eq!(f.win().options.tab_width, 3);
    keys(&mut f, "ctrl-x");
    assert_eq!(f.win().options.tab_width, 2);
    for _ in 0..5 {
        keys(&mut f, "ctrl-x");
    }
    assert_eq!(f.win().options.tab_width, 1);
    keys(&mut f, "r");
    assert_eq!(f.win().options.tab_width, 4);

    // Invalid value prompts error without changing tab_width.
    keys(&mut f, "enter");
    typed(&mut f, "99");
    f.s.handle_key(
        f.w,
        crate::core::key::Key {
            code: crate::core::key::KeyCode::Enter,
            mods: Default::default(),
        },
    );
    assert!(f.message().unwrap().error);
    assert_eq!(f.message().unwrap().text, "tab_width must be 1-16");
    assert_eq!(f.win().options.tab_width, 4);

    keys(&mut f, "esc");
    assert!(f.win().layout.panels().is_empty());

    // `space p` lists and opens `options`.
    keys(&mut f, "space p");
    typed(&mut f, "'options");
    keys(&mut f, "enter");
    let panel = &f.win().layout.panels()[0];
    assert_eq!(panel.title.as_deref(), Some("Options"));
}
