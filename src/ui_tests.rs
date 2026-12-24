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

#[test]
fn breadcrumbs_list_named_nodes_around_the_cursor() {
    let Some(rt) = crate::test_support::fixture_runtime() else {
        return;
    };
    let fixture = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/neotest"
    ));
    let mut f = fx(80, 10);
    f.s.set_system_runtime(PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/runtime"
    )));
    let dir = f._tmp.path().join("cfg");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("config.toml"),
        format!(
            "runtimepath = [{:?}, {:?}]\n[options]\nwinbar = true\n[filetype.extension]\nnt = \"neotest\"\n",
            rt.display().to_string(),
            fixture.display().to_string()
        ),
    )
    .unwrap();
    f.s.load_config(dir);
    let p = f.root().join("f.nt");
    std::fs::write(&p, "{outer (x {inner y}) z}\n").unwrap();
    f.do_(crate::core::action::Action::OpenFile {
        path: p,
        force: false,
    });
    f.s.update_syntax();
    f.set_sel(crate::core::selection::Range::point(17, 25));
    let crumbs = f.s.breadcrumbs(f.w, f.focus());
    let texts: Vec<&str> = crumbs.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(texts, ["f.nt", "outer", "inner"]);
    assert_eq!(crumbs[2].at, Some(10));
    let fr = crate::render::render_window(&f.s, f.w);
    let y = f.s.window_area(f.w).y;
    let row: String = (0..fr.grid.width)
        .map(|x| fr.grid.get(x, y).symbol.clone())
        .collect();
    assert_eq!(row.trim_end(), " f.nt ❯ outer ❯ inner");
    lua(
        &mut f,
        r#"local c = neo.breadcrumbs()
           assert(#c == 3 and c[3].text == "inner" and c[3].pos[1] == 0 and c[3].pos[2] == 10)
           assert(c[1].pos == nil)"#,
    );
    // `space ;` lists them; picking "outer" jumps to it.
    keys(&mut f, "space ; o u t e r enter");
    assert_eq!(f.sel().primary().cursor(), 0);
}

#[test]
fn snippets_expand_with_tab_stops_and_words_complete_locally() {
    let mut f = ux("");
    let dir = f.root().join("rt");
    std::fs::create_dir_all(dir.join("snippets")).unwrap();
    std::fs::write(
        dir.join("snippets/rust.json"),
        r#"{"fn": {"prefix": "fnx", "body": ["fn ${1:name}($2) -> $1 {", "\t$0", "}"]}}"#,
    )
    .unwrap();
    std::fs::write(dir.join("lib.rs"), "fn other_thing() {}\n").unwrap();
    let cfg = f._tmp.path().join("cfg");
    std::fs::write(
        cfg.join("config.toml"),
        format!("runtimepath = [{:?}]\n", dir.display().to_string()),
    )
    .unwrap();
    f.s.load_config(cfg);
    f.do_(crate::core::action::Action::OpenFile {
        path: dir.join("lib.rs"),
        force: false,
    });
    keys(&mut f, "g e o f n x");
    let menu = f.win().menu.as_ref().expect("local completion menu");
    assert_eq!(menu.items[0].label, "fnx");
    keys(&mut f, "down enter");
    // `name` is selected in both places; typing replaces both.
    keys(&mut f, "g o tab u 8 tab");
    assert_eq!(f.text(), "fn other_thing() {}\nfn go(u8) -> go {\n\t\n}\n");
    assert_eq!(f.sel().primary().cursor(), 39);
    assert!(
        f.s.buffer(f.buffer_of(f.focus()))
            .unwrap()
            .snippet
            .is_none()
    );
    // Buffer words complete too.
    keys(&mut f, "o t h");
    let menu = f.win().menu.as_ref().expect("word menu");
    assert_eq!(menu.items[0].label, "other_thing");
}

#[test]
fn external_formatter_runs_on_save_and_space_f() {
    let mut f = ux("");
    let p = f.root().join("a.sh");
    std::fs::write(&p, "keep\nb\na\nkeep2\n").unwrap();
    f.do_(crate::core::action::Action::OpenFile {
        path: p.clone(),
        force: false,
    });
    // `sort` stands in for a formatter; the unchanged head stays put.
    lua(
        &mut f,
        r#"require("neo.format").setup {
             formatters = { sorter = { cmd = { "sort" } } },
             formatters_by_ft = { bash = { "missing_tool", "sorter" } },
           }
           require("neo.format").config.formatters.missing_tool = { cmd = { "/nonexistent/fmt" } }"#,
    );
    f.do_(crate::core::action::Action::Write { path: None });
    // Parked while async format jobs run; disk file has not changed yet.
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "keep\nb\na\nkeep2\n");
    run_jobs(&mut f);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "a\nb\nkeep\nkeep2\n");

    let b = f.buffer_of(f.focus()).0;
    lua(
        &mut f,
        &format!("neo.buf.set_lines({b}, {{ 'z', 'y', '' }})"),
    );
    keys(&mut f, "space F");
    run_jobs(&mut f);
    assert_eq!(f.text(), "y\nz\n");
}

#[test]
fn external_formatter_runs_in_the_files_directory() {
    let mut f = ux("");
    let dir = f.root().join("sub");
    std::fs::create_dir(&dir).unwrap();
    // Like taplo finding `.taplo.toml`: the formatter reads config from its cwd.
    std::fs::write(dir.join("marker"), "from-config\n").unwrap();
    let p = dir.join("a.sh");
    std::fs::write(&p, "x\n").unwrap();
    f.do_(crate::core::action::Action::OpenFile {
        path: p.clone(),
        force: false,
    });
    lua(
        &mut f,
        r#"require("neo.format").setup {
             formatters = { cfg = { cmd = { "cat", "marker" } } },
             formatters_by_ft = { bash = { "cfg" } },
           }"#,
    );
    f.do_(crate::core::action::Action::Write { path: None });
    run_jobs(&mut f);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "from-config\n");
}

#[test]
fn external_formatter_edge_cases_abort_no_format_second_write_and_wq() {
    let mut f = ux("");
    let p = f.root().join("b.sh");
    std::fs::write(&p, "b\na\n").unwrap();
    f.do_(crate::core::action::Action::OpenFile {
        path: p.clone(),
        force: false,
    });
    lua(
        &mut f,
        r#"require("neo.format").setup {
             formatters = { sorter = { cmd = { "sort" } } },
             formatters_by_ft = { bash = { "sorter" } },
           }"#,
    );

    // 1. Mid-save edit rejects stale formatted result and writes unformatted with message.
    f.do_(crate::core::action::Action::Write { path: None });
    keys(&mut f, "g g i z esc");
    run_jobs(&mut f);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "zb\na\n");
    let msg = f.win().message.as_ref().expect("message").text.clone();
    // Either finished write message or format abort error was shown; toast/error exists or was recorded.
    assert!(
        msg.contains("written") || msg.contains("changed"),
        "unexpected message: {msg}"
    );

    // 2. `:w --no-format` skips external formatter completely.
    f.do_(crate::core::action::Action::WriteRaw { path: None });
    assert!(f.s.take_job_spawns().is_empty());
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "zb\na\n");

    // 3. Second `:w` while parked writes unformatted at once without re-parking.
    f.do_(crate::core::action::Action::Write { path: None });
    assert_eq!(f.s.take_job_spawns().len(), 1);
    f.do_(crate::core::action::Action::Write { path: None });
    assert!(f.s.take_job_spawns().is_empty());
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "zb\na\n");

    // 4. `:wq` keeps split pane open while formatting, then writes and closes pane on completion.
    f.do_(crate::core::action::Action::SplitPane(
        crate::core::layout::Axis::Row,
    ));
    f.do_(crate::core::action::Action::OpenFile {
        path: p.clone(),
        force: false,
    });
    let before_panes = f.win().layout.tiled_panes().len();
    assert_eq!(before_panes, 2);
    f.do_(crate::core::action::Action::WriteQuit { force: false });
    assert_eq!(f.win().layout.tiled_panes().len(), 2);
    run_jobs(&mut f);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), "a\nzb\n");
    assert_eq!(f.win().layout.tiled_panes().len(), 1);
}

fn run_jobs(f: &mut Fx) {
    loop {
        let spawns = f.s.take_job_spawns();
        if spawns.is_empty() {
            break;
        }
        for job in spawns {
            let id = job.id;
            let r = crate::server::run_job(job);
            f.s.job_done(id, r);
        }
    }
}

#[test]
fn lua_linters_set_diagnostics_and_hovers_show_env() {
    let mut f = ux("");
    lua(
        &mut f,
        r#"require("neo.lint").linters.bash = {
             cmd = { "sh", "-c", "echo \"$1:2: bad thing\"", "sh", "$FILENAME" },
             pattern = ":(%d+): (.*)",
           }"#,
    );
    let p = f.root().join("a.sh");
    std::fs::write(&p, "echo $HOME\nls\n").unwrap();
    f.do_(crate::core::action::Action::OpenFile {
        path: p,
        force: false,
    });
    run_jobs(&mut f);
    let b = f.buffer_of(f.focus());
    let d = &f.s.buffer(b).unwrap().diagnostics();
    assert_eq!(d.len(), 1);
    assert_eq!(
        (d[0].range.clone(), d[0].message.as_str()),
        (11..13, "bad thing")
    );
    assert_eq!(d[0].source.as_deref(), Some("lint:bash"));
    // Hover on `$HOME` shows its value without a server.
    f.set_sel(crate::core::selection::Range::point(7, 14));
    keys(&mut f, "space k");
    let popup = f.win().popup.as_ref().expect("env hover");
    assert!(popup.lines[0].starts_with("$HOME = /"), "{:?}", popup.lines);
}

#[test]
fn venv_selector_finds_venvs_and_configures_servers() {
    let mut f = ux("");
    let bin = f.root().join(".venv/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(bin.join("python"), "").unwrap();
    lua(
        &mut f,
        r#"local v = require("neo.venv")
           _G.found_venvs = nil
           v.find(function(found)
               _G.found_venvs = found
               assert(#found >= 1 and found[1]:match("/%.venv$"), found[1])
               v.activate(found[1])
           end)"#,
    );
    run_jobs(&mut f);
    lua(&mut f, "assert(_G.found_venvs ~= nil)");
    let ty = &f.s.lsp_servers()["pyright"];
    let py = ty.settings["python"]["pythonPath"].as_str().unwrap();
    assert!(py.ends_with("/.venv/bin/python"), "{py}");
}

/// The groups `simple_syntax` put on row `row`, as `(text, group)`.
fn simple_spans(f: &Fx, row: usize) -> Vec<(String, String)> {
    let b = f.s.buffer(f.s.focused_buffer(f.w)).unwrap();
    let mut out: Vec<(usize, String, String)> = b
        .extmarks
        .all()
        .iter()
        .filter(|m| b.text.char_to_line(m.start) == row)
        .filter_map(|m| {
            let text = b.text.slice(m.start..m.end).to_string();
            Some((m.start, text, m.hl.clone()?))
        })
        .collect();
    out.sort();
    out.into_iter().map(|(_, t, g)| (t, g)).collect()
}

fn open_named(f: &mut Fx, rel: &str, text: &str) {
    let p = f._tmp.path().join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, text).unwrap();
    f.s.apply(
        f.w,
        crate::core::action::Action::OpenFile {
            path: p,
            force: false,
        },
    )
    .unwrap();
}

fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
    v.iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect()
}

#[test]
fn simple_syntax_highlights_grammarless_files() {
    let mut f = ux("a\n");
    open_named(
        &mut f,
        "fstab",
        "# comment\nUUID=ab12 /boot vfat defaults 0 2\n",
    );
    assert_eq!(simple_spans(&f, 0), pairs(&[("# comment", "@comment")]));
    assert_eq!(
        simple_spans(&f, 1),
        pairs(&[
            ("UUID=ab12", "@constant"),
            ("/boot", "@string.special.path"),
            ("vfat", "@type"),
            ("defaults", "@attribute"),
            ("0", "@number"),
            ("2", "@number"),
        ])
    );
    open_named(&mut f, "proj/.env", "export KEY=\"v $HOME\" # x\n");
    assert_eq!(
        simple_spans(&f, 0),
        pairs(&[
            ("export", "@keyword"),
            ("KEY", "@variable"),
            ("=", "@operator"),
            ("\"v $HOME\"", "@string"),
            ("$HOME", "@variable"),
            ("# x", "@comment"),
        ])
    );
    open_named(&mut f, "crontab", "*/5 * * * * echo hi\n");
    let s = simple_spans(&f, 0);
    assert_eq!(s[0], ("*/5".into(), "@number".into()));
    assert_eq!(s[5], ("echo hi".into(), "@string".into()));
    // Edits re-highlight.
    keys(&mut f, "g g i # esc");
    f.s.fire_text_changed();
    assert_eq!(simple_spans(&f, 0)[0].1, "@comment");
    open_named(&mut f, "x.conf", "[main]\nport = 8080\n");
    assert_eq!(simple_spans(&f, 0), pairs(&[("[main]", "@type")]));
    assert_eq!(
        simple_spans(&f, 1),
        pairs(&[
            ("port", "@property"),
            ("=", "@operator"),
            ("8080", "@number")
        ])
    );
}

#[test]
fn restored_buffers_get_bufopen_decorations() {
    let mut f = ux("a\n");
    open_named(&mut f, "fstab", "UUID=ab12 /boot vfat defaults 0 2\n");
    let path = f._tmp.path().join("fstab");
    let snap = f.s.snapshot();
    let mut g = ux("b\n");
    g.s.restore(snap);
    let buf = g.s.buffer_for_file(&path).expect("restored");
    let marks = g.s.buffer(buf).unwrap().extmarks.all().len();
    assert!(
        marks >= 6,
        "fstab fields highlighted after restore: {marks}"
    );
}
