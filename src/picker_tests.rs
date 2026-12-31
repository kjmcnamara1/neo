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

fn sync_window(f: &mut Fx) {
    for (from, to) in f.s.take_window_switches() {
        if f.w == from {
            f.w = to;
        }
    }
}

fn lua(f: &mut Fx, code: &str) -> Result<(), String> {
    let r =
        f.s.apply(f.w, EvalLua(code.to_string()))
            .map_err(|e| e.to_string());
    sync_window(f);
    r
}

fn keys_raw(f: &mut Fx, s: &str) {
    for k in parse_keys(s).unwrap() {
        f.s.handle_key(f.w, k);
        sync_window(f);
    }
}

fn keys(f: &mut Fx, s: &str) {
    keys_raw(f, s);
    assert!(f.message().is_none_or(|m| !m.error), "{:?}", f.message());
}

fn typed(f: &mut Fx, s: &str) {
    for c in s.chars() {
        f.s.handle_key(f.w, crate::core::key::Key::char(c));
        sync_window(f);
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
    *f.s.buffer_mut(b).unwrap().diagnostics_mut() = vec![Diagnostic {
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
    keys(&mut f, "space s p");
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
    let items = f.s.buffer(f.s.focused_buffer(f.w)).unwrap().items.as_ref();
    assert_eq!(
        items.unwrap().shown_len(),
        crate::core::options::OPTION_INFOS.len()
    );

    // Filter to cursorline and toggle it twice in place (even over an earlier :set).
    f.do_(crate::core::action::Action::SetOption {
        name: "cursorline".into(),
        value: "false".into(),
    });
    typed(&mut f, "^cursorline");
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
    keys(&mut f, "F");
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

    // `space s p` lists and opens `options`.
    keys(&mut f, "space s p");
    typed(&mut f, "'options");
    keys(&mut f, "enter");
    let panel = &f.win().layout.panels()[0];
    assert_eq!(panel.title.as_deref(), Some("Options"));
}

#[test]
fn workspaces_picker_lists_filters_and_switches() {
    let mut f = px();
    let wa = f.w;
    let other = f._tmp.path().join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    std::fs::write(other.join("b.txt"), "beta\n").unwrap();
    let wb =
        f.s.attach(&other, &crate::core::session::SpaceRequest::Auto, 100, 30);
    let space_b = f.s.window(wb).unwrap().space;
    f.s.open_file(wb, &other.join("b.txt")).unwrap();
    f.s.space_mut(space_b).unwrap().git = Some(crate::git::RepoInfo {
        branch: "main".into(),
        ..Default::default()
    });
    f.s.handle_key(wb, crate::core::key::Key::char('i'));
    f.s.handle_key(wb, crate::core::key::Key::char('!'));
    f.s.handle_key(
        wb,
        crate::core::key::Key {
            code: crate::core::key::KeyCode::Esc,
            mods: Default::default(),
        },
    );
    f.s.detach(wb);

    keys(&mut f, "space w");
    assert_eq!(
        f.win().layout.panels()[0].title.as_deref(),
        Some("Workspaces")
    );
    let text = f.text();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(
        lines[0].contains("other") && lines[0].contains("[+]") && lines[0].contains("main"),
        "{}",
        f.text()
    );
    assert!(
        lines[1].contains("proj") && lines[1].contains('*'),
        "{}",
        f.text()
    );

    typed(&mut f, "^oth");
    assert_eq!(f.text().lines().count(), 1);
    assert!(f.text().contains("other"));

    keys(&mut f, "enter");
    assert_eq!(f.w, wb);
    assert!(f.s.window(wa).unwrap().layout.panels().is_empty());
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.text(), "!beta\n");

    // `space w` + `enter` toggles straight back to the previous workspace (MRU).
    keys(&mut f, "space w");
    assert!(
        f.text().lines().next().unwrap().contains("proj"),
        "{}",
        f.text()
    );
    keys(&mut f, "enter");
    assert_eq!(f.w, wa);
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.text(), "alpha\n");
}

#[test]
fn workspaces_picker_deletes_and_adds() {
    let mut f = px();
    let other = f._tmp.path().join("other");
    let third = f._tmp.path().join("third");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    std::fs::create_dir_all(third.join(".git")).unwrap();
    std::fs::write(other.join("b.txt"), "beta\n").unwrap();
    std::fs::write(third.join("c.txt"), "gamma\n").unwrap();
    let wb =
        f.s.attach(&other, &crate::core::session::SpaceRequest::Auto, 100, 30);
    f.s.open_file(wb, &other.join("b.txt")).unwrap();
    f.s.handle_key(wb, crate::core::key::Key::char('i'));
    f.s.handle_key(wb, crate::core::key::Key::char('!'));
    f.s.handle_key(
        wb,
        crate::core::key::Key {
            code: crate::core::key::KeyCode::Esc,
            mods: Default::default(),
        },
    );
    f.s.detach(wb);

    // `d` refuses dirty non-current workspace, `D` force-deletes it and refreshes list.
    keys(&mut f, "space w esc");
    keys_raw(&mut f, "d");
    assert!(
        f.message()
            .is_some_and(|m| m.error && m.text.contains("unsaved changes"))
    );
    assert_eq!(f.s.spaces().count(), 2);
    assert_eq!(f.win().layout.panels().len(), 1);

    keys(&mut f, "D");
    assert_eq!(f.s.spaces().count(), 1);
    assert_eq!(f.win().layout.panels().len(), 1);
    assert!(!f.text().contains("other"));

    // `a` prompts for a directory path; nonexistent errors, valid opens & switches.
    keys(&mut f, "a");
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(
        f.win().prompt.as_ref().map(|p| p.label.as_str()),
        Some("Workspace path: ")
    );
    typed(&mut f, "nope");
    keys_raw(&mut f, "enter");
    assert!(
        f.message()
            .is_some_and(|m| m.error && m.text.contains("not a directory"))
    );
    assert_eq!(f.s.spaces().count(), 1);

    keys(&mut f, "space w esc a");
    typed(&mut f, &third.display().to_string());
    keys(&mut f, "enter");
    assert_eq!(f.s.spaces().count(), 2);
    assert_eq!(f.s.space(f.win().space).unwrap().name, "third");

    // `d` on current workspace switches to remaining workspace (`proj`) and closes `third`.
    keys(&mut f, "space w");
    typed(&mut f, "third");
    keys(&mut f, "esc d");
    assert_eq!(f.s.spaces().count(), 1);
    assert_eq!(f.s.space(f.win().space).unwrap().name, "proj");
    assert!(f.win().layout.panels().is_empty());

    // `d` on the only remaining workspace reports an error and keeps picker open.
    keys(&mut f, "space w esc");
    keys_raw(&mut f, "d");
    assert!(
        f.message()
            .is_some_and(|m| m.error && m.text.contains("cannot close the only space"))
    );
    assert_eq!(f.s.spaces().count(), 1);
    assert_eq!(f.win().layout.panels().len(), 1);
    keys(&mut f, "q");

    // `space p` opens the projects (workspaces) picker directly.
    keys(&mut f, "space p");
    assert_eq!(
        f.win().layout.panels()[0].title.as_deref(),
        Some("Workspaces")
    );
}

#[test]
fn s_in_the_list_flashes_items() {
    let mut f = px();
    lua(
        &mut f,
        "require('neo.picker').pick{ title = 'Colours',
           items = { { text = 'red' }, { text = 'green' }, { text = 'blue' } },
           confirm = function(p, item) p:close(); neo.notify(item.text) end }",
    )
    .unwrap();
    keys(&mut f, "esc s");
    let labels: Vec<_> = f
        .win()
        .flash
        .as_ref()
        .unwrap()
        .matches
        .iter()
        .map(|m| m.label)
        .collect();
    assert_eq!(labels, [Some('a'), Some('s'), Some('d')]);
    typed(&mut f, "d");
    assert!(f.win().flash.is_none());
    keys(&mut f, "enter");
    assert_eq!(f.message().unwrap().text, "blue");
}

#[test]
fn keymaps_picker_lists_and_runs_bindings() {
    let mut f = px();
    lua(&mut f, "require('neo.picker').pick('keymaps')").unwrap();
    typed(&mut f, "move_file_end");
    let text = f.text();
    assert!(text.contains("normal") && text.contains("g e"), "{text}");
    keys(&mut f, "enter");
    assert!(f.win().layout.panels().is_empty());
}

#[test]
fn actions_picker_lists_commands_and_keys() {
    let mut f = px();
    keys(&mut f, "space s a");
    typed(&mut f, "write_all");
    let text = f.text();
    let row = text
        .lines()
        .find(|l| l.starts_with("write_all "))
        .unwrap_or("");
    assert!(
        row.contains("Write every modified buffer")
            && row.contains(":wa")
            && row.contains(":write-all"),
        "{text}"
    );
    close_picker(&mut f);
    keys(&mut f, "space s a");
    typed(&mut f, "move_file_end");
    let text = f.text();
    let row = text
        .lines()
        .find(|l| l.starts_with("move_file_end "))
        .unwrap_or("");
    assert!(row.contains("g e"), "{text}");
    keys(&mut f, "enter");
    assert!(f.win().layout.panels().is_empty());
}

fn close_picker(f: &mut Fx) {
    keys(f, "esc q");
    assert!(f.win().layout.panels().is_empty());
}

#[test]
fn recent_files_resume_and_focus_list() {
    let mut f = px();
    let root = f._tmp.path().join("proj");
    f.do_(crate::core::action::Action::OpenFile {
        path: root.join("src/b.rs"),
        force: false,
    });
    lua(&mut f, "assert(neo.recent_files()[1]:match('b.rs$'))").unwrap();
    // The recent picker lists it first.
    keys(&mut f, "space s r");
    let rows = f.text();
    assert!(rows.lines().next().unwrap().contains("b.rs"), "{rows}");
    close_picker(&mut f);
    // `space f`, filter, close, then resume with `space space`: the
    // filter text comes back too.
    keys(&mut f, "space f");
    run_finders(&mut f);
    typed(&mut f, "b.r");
    close_picker(&mut f);
    keys(&mut f, "space space");
    assert_eq!(f.win().prompt.as_ref().unwrap().line, "b.r");
    run_finders(&mut f);
    assert_eq!(f.text(), "src/b.rs");
    assert_eq!(f.win().layout.panels()[0].title.as_deref(), Some("Files"));
    close_picker(&mut f);
    // `focus = "list"` opens without the filter prompt.
    lua(
        &mut f,
        "require('neo.picker').pick('buffers', { focus = 'list' })",
    )
    .unwrap();
    assert!(f.win().prompt.is_none());
    keys(&mut f, "q");
}

#[test]
fn preview_main_shows_in_origin_and_restores() {
    let mut f = px();
    let origin = f.focus();
    let origin_buf = f.buffer_of(origin);
    lua(
        &mut f,
        "require('neo.picker').pick('files', { preview = 'main' })",
    )
    .unwrap();
    run_finders(&mut f);
    typed(&mut f, "b.r");
    f.s.update_items();
    let shown = f.s.pane(origin).unwrap().buffer;
    assert_eq!(f.s.buffer(shown).unwrap().text.to_string(), "fn b() {}\n");
    assert_ne!(shown, origin_buf);
    keys(&mut f, "esc q");
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.s.pane(origin).unwrap().buffer, origin_buf);
    assert_eq!(f.text(), "alpha\n");
}

#[test]
fn filename_first_puts_the_name_before_its_directory() {
    let mut f = px();
    lua(
        &mut f,
        "require('neo.picker').pick('files', { filename_first = true })",
    )
    .unwrap();
    run_finders(&mut f);
    let rows = f.text();
    assert!(rows.lines().any(|l| l.contains("b.rs  src")), "{rows}");
    assert!(
        rows.lines().any(|l| l.trim_end().ends_with("a.txt")),
        "{rows}"
    );
    close_picker(&mut f);
}

#[test]
fn undo_picker_steps_back_to_a_revision() {
    let mut f = px();
    f.do_(crate::core::action::Action::EnterInsert(
        crate::core::action::InsertPos::LineEnd,
    ));
    for c in "beta".chars() {
        f.do_(crate::core::action::Action::InsertChar(c));
    }
    f.do_(crate::core::action::Action::ExitInsert);
    assert_eq!(f.text(), "alphabeta\n");
    keys(&mut f, "space s u");
    assert_eq!(
        f.win().layout.panels()[0].title.as_deref(),
        Some("Undo history")
    );
    typed(&mut f, "'rev 0");
    keys(&mut f, "enter");
    assert_eq!(f.text(), "alpha\n");
}

#[test]
fn command_history_picker_lists_and_runs() {
    let mut f = px();
    keys(&mut f, ":");
    typed(&mut f, "pwd");
    keys(&mut f, "enter");
    keys(&mut f, "space :");
    assert_eq!(
        f.win().layout.panels()[0].title.as_deref(),
        Some("Command history")
    );
    assert!(f.text().contains("pwd"), "{}", f.text());
    keys(&mut f, "enter");
    assert!(f.win().layout.panels().is_empty());
}

#[test]
fn meta_sources_open() {
    let mut f = px();
    // filetypes (space T), highlights, icons, themes, notifications.
    for (key, title) in [
        ("space T", "Filetypes"),
        ("space s H", "Highlights"),
        ("space s i", "Icons"),
        ("space u C", "Themes"),
        ("space s n", "Notifications"),
        ("space s j", "Jumps"),
        ("space s m", "Marks"),
    ] {
        keys(&mut f, key);
        assert_eq!(
            f.win().layout.panels()[0].title.as_deref(),
            Some(title),
            "for {key}"
        );
        close_picker(&mut f);
    }
    // filetypes actually has language rows.
    keys(&mut f, "space T");
    assert!(f.text().contains("rust"), "{}", f.text());
    close_picker(&mut f);
}

#[test]
fn scratch_and_toggles_keys() {
    let mut f = px();
    keys(&mut f, "space .");
    assert_eq!(f.text(), "");
    assert_eq!(
        f.s.buffer(f.buffer_of(f.focus())).unwrap().display_name(),
        "[scratch]"
    );
    assert!(!f.win().options.wrap);
    keys(&mut f, "space u w");
    assert!(f.win().options.wrap);
    keys(&mut f, "space u w");
    assert!(!f.win().options.wrap);
    keys(&mut f, "space u m");
    assert!(!f.win().options.mouse);
    keys(&mut f, "space u m");
    assert!(f.win().options.mouse);
}

#[test]
fn terminal_toggle_keeps_its_scroll() {
    use crate::term::TermIn;

    let mut f = px();
    keys(&mut f, "space t");
    let panel = f.win().layout.panels()[0].clone();
    let pane = panel.panes()[0];
    let buf = f.s.pane(pane).unwrap().buffer;
    assert!(f.s.buffer(buf).unwrap().term.is_some());
    let text: String = (1..=40).map(|i| format!("line{i}\n")).collect();
    f.s.term_input(buf, TermIn::Output(text.into_bytes()));
    // Back to Normal mode with the cursor up in the scrollback; capture
    // the scroll ensure_cursor_visible settled on.
    keys_raw(&mut f, "ctrl-\\ ctrl-n");
    f.s.focus_pane(f.w, pane);
    lua(
        &mut f,
        "local t = require('neo.terminal'); \
         local s = t.state[neo.window()]; \
         neo.set_selections({ { cursor = { 20, 0 } } }); \
         SAVED = neo.win.visible_rows(s.pane)[1]; \
         assert(SAVED > 0)",
    )
    .unwrap();
    keys(&mut f, "ctrl-'");
    lua(
        &mut f,
        "local s = require('neo.terminal').state[neo.window()]; \
         assert(s.preserve and s.scroll == SAVED)",
    )
    .unwrap();
    keys(&mut f, "ctrl-'");
    assert_eq!(
        f.mode(),
        crate::core::mode::Mode::Normal,
        "reopened in Normal"
    );
    lua(
        &mut f,
        "assert(neo.win.visible_rows(require('neo.terminal').state[neo.window()].pane)[1] == SAVED)",
    )
    .unwrap();
}

#[test]
fn terminal_ctrl_quote_toggles_from_any_mode() {
    let mut f = px();
    keys(&mut f, "space t");
    assert_eq!(f.win().layout.panels().len(), 1);
    assert_eq!(f.mode(), crate::core::mode::Mode::Insert);
    lua(
        &mut f,
        "assert(not neo.bo.listed, 'toggle terminal unlisted'); \
         local t = neo.terminal.open({}); \
         for _, b in ipairs(neo.buffers()) do \
           if b.id == t then assert(b.listed, 'other terminals listed') end \
         end",
    )
    .unwrap();
    // From the terminal's Insert mode: one panel, closed (not mirrored),
    // back in Normal mode, where `space t` came from.
    keys(&mut f, "ctrl-'");
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.mode(), crate::core::mode::Mode::Normal);
    // Opened from Insert mode: closing returns to Insert.
    keys(&mut f, "i ctrl-'");
    assert_eq!(f.win().layout.panels().len(), 1);
    assert_eq!(f.win().layout.panels()[0].panes().len(), 1);
    keys(&mut f, "ctrl-\\ ctrl-n ctrl-'");
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.mode(), crate::core::mode::Mode::Insert);
}

#[test]
fn cursor_moved_event_fires_on_moves() {
    let mut f = px();
    let root = f._tmp.path().join("proj");
    std::fs::write(root.join("multi.txt"), "one\ntwo\nthree\n").unwrap();
    f.do_(crate::core::action::Action::OpenFile {
        path: root.join("multi.txt"),
        force: false,
    });
    lua(
        &mut f,
        "N = 0; neo.on('CursorMoved', function() N = N + 1 end)",
    )
    .unwrap();
    keys(&mut f, "j");
    lua(&mut f, "assert(N >= 1)").unwrap();
    keys(&mut f, "j");
    lua(&mut f, "assert(N >= 2)").unwrap();
}

#[test]
fn lua_git_callers_run_no_fsmonitor_hook() {
    use std::process::Command;
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let mut f = px();
    let root = f._tmp.path().join("proj");
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap()
            .success();
        assert!(ok, "{args:?}");
    };
    git(&["init", "-q"]);
    git(&["add", "a.txt"]);
    git(&["commit", "-qm", "x"]);
    let marker = f._tmp.path().join("ran");
    git(&[
        "config",
        "core.fsmonitor",
        &format!("touch '{}'", marker.display()),
    ]);
    // `git show :a.txt` (signs, diff view) and `git blame` both read the index.
    lua(
        &mut f,
        "require('neo.gitsigns').refresh(0); require('neo.gitsigns').blame(); \
         require('neo.diffview').unified()",
    )
    .unwrap();
    assert!(!marker.exists(), "core.fsmonitor ran");
}

#[test]
fn gitsigns_signs_stage_and_reset_hunks() {
    use std::process::Command;
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let mut f = px();
    let root = f._tmp.path().join("proj");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    git(&["init", "-q"]);
    git(&["add", "a.txt"]);
    git(&["commit", "-qm", "x"]);
    // Buffer gains a line: one added hunk against the index.
    f.do_(crate::core::action::Action::EnterInsert(
        crate::core::action::InsertPos::LineEnd,
    ));
    f.do_(crate::core::action::Action::InsertNewline);
    for c in "gamma".chars() {
        f.do_(crate::core::action::Action::InsertChar(c));
    }
    f.do_(crate::core::action::Action::ExitInsert);
    assert_eq!(f.text(), "alpha\ngamma\n");
    // A restarted server shows the signs of restored buffers at once.
    {
        let snap = f.s.snapshot();
        let mut g = px();
        g.s.restore(snap);
        let buf = g.s.buffer_for_file(&root.join("a.txt")).unwrap();
        let ns = g.s.namespace_id("gitsigns");
        let signs =
            g.s.buffer(buf)
                .unwrap()
                .extmarks
                .all()
                .iter()
                .filter(|m| m.ns == ns && m.sign_right)
                .count();
        assert!(
            signs > 0,
            "restored buffer has gitsigns signs, in the git column"
        );
    }
    lua(&mut f, "require('neo.gitsigns').refresh(0)").unwrap();
    lua(
        &mut f,
        "local ns = neo.api.create_namespace('gitsigns'); \
         assert(#neo.buf.get_extmarks(0, ns, 0, 10) > 0); \
         assert(#require('neo.gitsigns').hunks(0) == 1); \
         neo.set_selections({ { cursor = { 1, 0 } } }); \
         require('neo.gitsigns').stage_hunk(); \
         assert(#require('neo.gitsigns').hunks(0) == 0); \
         assert(#neo.buf.get_extmarks(0, ns, 0, 10) > 0, 'staged sign'); \
         local gs = require('neo.gitsigns'); \
         assert(gs.relative_time(os.time() - 5) == '5 secs ago'); \
         assert(gs.relative_time(os.time() - 3600) == '1 hour ago'); \
         assert(gs.relative_time(os.time() - 90000) == '1 day ago')",
    )
    .unwrap();
    let status = git(&["status", "--porcelain"]);
    assert!(status.starts_with('M'), "staged: {status}");
    // A new line, then reset its hunk back to the index text.
    f.do_(crate::core::action::Action::EnterInsert(
        crate::core::action::InsertPos::LineEnd,
    ));
    f.do_(crate::core::action::Action::InsertNewline);
    for c in "delta".chars() {
        f.do_(crate::core::action::Action::InsertChar(c));
    }
    f.do_(crate::core::action::Action::ExitInsert);
    lua(&mut f, "neo.set_selections({ { cursor = { 2, 0 } } })").unwrap();
    keys(&mut f, "m i h");
    let r = f.sel().primary();
    assert_eq!(
        (r.from(), r.to()),
        (12, 18),
        "`m i h` selects the hunk line"
    );
    lua(
        &mut f,
        "neo.set_selections({ { cursor = { 2, 0 } } }); \
         require('neo.gitsigns').reset_hunk(); \
         assert(#require('neo.gitsigns').hunks(0) == 0)",
    )
    .unwrap();
    assert_eq!(f.text(), "alpha\ngamma\n");
}

#[test]
fn gitsigns_updates_on_external_changes() {
    use std::process::Command;
    if Command::new("git").arg("--version").output().is_err() {
        return;
    }
    let mut f = px();
    let root = f._tmp.path().join("proj");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    let sign_hls = |f: &mut Fx, path: &std::path::Path| -> Vec<String> {
        let buf = f.s.buffer_for_file(path).unwrap();
        let ns = f.s.namespace_id("gitsigns");
        f.s.buffer(buf)
            .unwrap()
            .extmarks
            .all()
            .iter()
            .filter(|m| m.ns == ns && m.sign_right)
            .filter_map(|m| m.sign_hl.clone())
            .collect()
    };

    let a = root.join("a.txt");
    let b = root.join("src/b.rs");
    let orig_b = std::fs::read_to_string(&b).unwrap();
    git(&["init", "-q"]);
    git(&["add", "a.txt", "src/b.rs"]);
    git(&["commit", "-qm", "init"]);
    // Open `src/b.rs` so it is cached, then switch back to `a.txt` (hiding `b`).
    f.do_(crate::core::action::Action::OpenFile {
        path: b.clone(),
        force: false,
    });
    f.do_(crate::core::action::Action::OpenFile {
        path: a.clone(),
        force: false,
    });
    f.s.check_git_changes();
    assert!(
        sign_hls(&mut f, &a).is_empty(),
        "clean after initial commit: {:?}",
        sign_hls(&mut f, &a)
    );

    // 1. External edit on disk updates unstaged sign via autoreload + TextChanged.
    std::fs::write(&a, "alpha\nbeta\n").unwrap();
    f.s.check_disk_changes();
    f.s.fire_text_changed();
    assert_eq!(sign_hls(&mut f, &a), vec!["GitSignsAdd"]);

    // 2. External `git add` flips the sign to staged without touching the buffer.
    git(&["add", "a.txt"]);
    f.s.check_git_changes();
    assert_eq!(sign_hls(&mut f, &a), vec!["GitSignsStagedAdd"]);

    // 3. External `git commit` clears the sign.
    git(&["commit", "-qm", "add beta"]);
    f.s.check_git_changes();
    assert!(
        sign_hls(&mut f, &a).is_empty(),
        "clean after external commit"
    );

    // 4. External `git reset --soft HEAD~1` brings back the staged sign.
    git(&["reset", "--soft", "HEAD~1"]);
    f.s.check_git_changes();
    assert_eq!(sign_hls(&mut f, &a), vec!["GitSignsStagedAdd"]);

    // 5. External `git reset` moves it back to unstaged.
    git(&["reset", "-q"]);
    f.s.check_git_changes();
    assert_eq!(sign_hls(&mut f, &a), vec!["GitSignsAdd"]);

    // 6. Hidden buffer modified + staged externally refreshes when shown.
    std::fs::write(&b, format!("{orig_b}// ext\n")).unwrap();
    git(&["add", "src/b.rs"]);
    f.s.check_git_changes();
    f.do_(crate::core::action::Action::OpenFile {
        path: b.clone(),
        force: false,
    });
    f.s.check_disk_changes();
    f.s.fire_text_changed();
    f.s.fire_cursor_moved();
    assert_eq!(sign_hls(&mut f, &b), vec!["GitSignsStagedAdd"]);

    // 7. Linked worktree (`gitdir:` + `commondir`) stamps resolve HEAD and ref.
    let wt = f._tmp.path().join("wt");
    git(&["worktree", "add", "-q", "-b", "other", wt.to_str().unwrap()]);
    let space = f.s.create_space(None, wt.clone());
    let w = f.s.windows_iter().next().unwrap().id;
    let prev_space = f.s.window(w).unwrap().space;
    f.s.window_mut(w).unwrap().space = space;
    lua(
        &mut f,
        "WT_GIT = 0; neo.on('GitChanged', function() WT_GIT = WT_GIT + 1 end)",
    )
    .unwrap();
    let wt_out = Command::new("git")
        .arg("-C")
        .arg(&wt)
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-qm",
            "wt commit",
        ])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(wt_out.status.success());
    f.s.check_git_changes();
    lua(&mut f, "assert(WT_GIT == 1, 'got ' .. WT_GIT)").unwrap();
    f.s.window_mut(w).unwrap().space = prev_space;
}

/// Every rendered line of `f`'s window.
fn screen(f: &Fx) -> String {
    crate::render::render_window(&f.s, f.w)
        .grid
        .lines()
        .join("\n")
}

fn has_private_use(s: &str) -> bool {
    s.chars().any(crate::core::icons::is_private_use)
}

#[test]
fn without_nerd_font_no_private_use_glyph_is_drawn() {
    use crate::git::{GitQuery, GitReply, GitStatus};
    let mut f = px();
    let root = f._tmp.path().join("proj");
    lua(&mut f, "neo.o.bufferline_auto_hide = false").unwrap();
    // Statusline: branch and a read-only buffer; bufferline: a pinned tab.
    let space = f.win().space;
    f.s.space_mut(space).unwrap().git = Some(crate::git::RepoInfo {
        branch: "main".into(),
        ..Default::default()
    });
    let buf = f.s.pane(f.win().focus).unwrap().buffer;
    f.s.buffer_mut(buf).unwrap().readonly = true;
    f.do_(crate::core::action::Action::TogglePin);
    // Explorer with a git status on `a.txt`.
    keys(&mut f, "space e");
    for job in f.s.take_git_spawns() {
        if job.query == GitQuery::Status {
            let map = std::collections::HashMap::from([(root.join("a.txt"), GitStatus::Added)]);
            f.s.git_done(job.id, GitReply::Status(Ok(map)));
        }
    }
    let plain = screen(&f);
    assert!(!has_private_use(&plain), "{plain}");
    assert!(
        plain.contains("git:main") && plain.contains(" ^ "),
        "{plain}"
    );
    keys(&mut f, "space e");
    let plain = screen(&f);
    assert!(plain.contains("a.txt [RO]"), "{plain}");
    // A files picker with `filename_first`.
    lua(
        &mut f,
        "require('neo.picker').pick('files', { filename_first = true })",
    )
    .unwrap();
    run_finders(&mut f);
    let plain = screen(&f);
    assert!(!has_private_use(&plain), "{plain}");
    assert!(plain.contains("b.rs  src"), "{plain}");
    close_picker(&mut f);

    // With it, devicons and the other glyphs come back.
    lua(&mut f, "neo.o.nerd_font = true").unwrap();
    keys(&mut f, "space e");
    let nerd = screen(&f);
    let rs = crate::core::explorer::devicon("a.txt").0;
    assert!(nerd.contains(rs), "{nerd}");
    assert!(nerd.contains(crate::core::icons::PIN.get(true)), "{nerd}");
    assert!(
        nerd.contains(crate::core::icons::BRANCH.get(true)),
        "{nerd}"
    );
}
