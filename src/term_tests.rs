use std::path::PathBuf;

use crate::core::action::Action;
use crate::core::action::tests::{Fx, fx};
use crate::core::ids::BufferId;
use crate::core::key::{Key, KeyCode, Modifiers};
use crate::core::keyparse::parse_keys;
use crate::core::mode::Mode;
use crate::core::selection::Range;
use crate::term::{QUERY_CMD_SEQ, TermIn, TermOut};

fn runtime() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime"))
}

fn tx() -> Fx {
    let mut f = fx(80, 24);
    f.s.set_system_runtime(runtime());
    let cfg = f._tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    f.s.load_config(cfg);
    assert!(f.s.runtime_errors.is_empty(), "{:?}", f.s.runtime_errors);
    // Rows are pinned below; the statusline would take two.
    f.do_(Action::SetOption {
        name: "statusline".into(),
        value: "false".into(),
    });
    f
}

fn keys(f: &mut Fx, s: &str) {
    for k in parse_keys(s).unwrap() {
        f.s.handle_key(f.w, k);
    }
}

fn type_str(f: &mut Fx, s: &str) {
    for c in s.chars() {
        f.s.handle_key(f.w, Key::char(c));
    }
}

fn press(f: &mut Fx, code: KeyCode) {
    f.s.handle_key(
        f.w,
        Key {
            code,
            mods: Modifiers::default(),
        },
    );
}

fn create_term(f: &mut Fx, integration: bool, has_query: bool) -> BufferId {
    let id =
        f.s.create_terminal(f._tmp.path().to_path_buf(), Some("sh".into()), None, 80, 24);
    {
        let t = f.s.buffer_mut(id).unwrap().term.as_mut().unwrap();
        t.shell_integration = integration;
        t.has_cmd_query = has_query;
    }
    let _ = f.s.take_term_spawns();
    f.s.show_buffer(f.w, id);
    id
}

fn feed_prompt_and_output(f: &mut Fx, buf: BufferId) {
    f.s.term_input(
        buf,
        TermIn::Output(
            b"\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\echo hi\r\n\x1b]133;C\x1b\\hi\r\n\x1b]133;D;0\x1b\\\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\foo \"bar\" 1"
                .to_vec(),
        ),
    );
}

#[test]
fn scrollback_is_readonly_and_refuses_all_edits() {
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    feed_prompt_and_output(&mut f, buf);
    f.s.registers_mut()
        .set('"', vec!["kept".to_string()])
        .unwrap();

    // Put cursor on scrollback output line ("hi").
    keys(&mut f, "g g j");
    assert_eq!(f.mode(), Mode::Normal);

    for seq in ["d", "c", "r z", "p", "~", "o", "O"] {
        keys(&mut f, seq);
        assert_eq!(f.mode(), Mode::Normal, "seq {seq} must keep Normal mode");
        assert!(
            f.message()
                .is_some_and(|m| m.error && m.text.contains("read-only")),
            "seq {seq} msg: {:?}",
            f.message()
        );
    }
    assert_eq!(f.s.registers().get('"').unwrap(), ["kept"]);
    assert!(f.text().contains("hi"));
}

#[test]
fn cmdline_supports_full_normal_mode_edits_and_undo() {
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    feed_prompt_and_output(&mut f, buf);

    // Move onto prompt line and use `I`: must land after `$ `, not col 0.
    keys(&mut f, "g e I");
    assert_eq!(f.mode(), Mode::Insert);
    type_str(&mut f, "echo ");
    press(&mut f, KeyCode::Esc);
    assert!(f.text().ends_with("$ echo foo \"bar\" 1"));

    // Normal mode edits: `~`, `r`, `c`, `d`, `p`, `ctrl-a` on `1`.
    keys(&mut f, "g l");
    f.s.handle_key(f.w, Key::ctrl('a'));
    assert!(f.text().ends_with("$ echo foo \"bar\" 2"));

    keys(&mut f, "h ~");
    assert!(f.text().ends_with("$ echo foo \"bar\" 2")); // space unchanged
    // In Helix, `g l` lands on `'2'`, `h` moves onto `' '`, `h` moves onto `'"'`.
    // Move onto `' '` (`l`? Wait: after `h ~`, cursor is on `' '`; `r X` replaces `' '`!).
    keys(&mut f, "r X");
    assert!(f.text().ends_with("$ echo foo \"bar\"X2"));

    // Undo and redo within command line; undo stops at prompt boundary.
    keys(&mut f, "u u");
    assert!(f.text().ends_with("$ echo foo \"bar\" 2"));
    keys(&mut f, "u");
    assert!(f.text().ends_with("$ echo foo \"bar\" 1"));
    keys(&mut f, "u");
    assert!(f.text().ends_with("$ foo \"bar\" 1"));
    keys(&mut f, "u");
    assert_eq!(f.message().unwrap().text, "already at oldest change");
    keys(&mut f, "U");
    assert!(f.text().ends_with("$ echo foo \"bar\" 1"));

    // `I` -> `c` inside command line edits cleanly and `P` pastes.
    keys(&mut f, "g h w c z z"); // `g h` stops at the command start
    press(&mut f, KeyCode::Esc);
    keys(&mut f, "p");
    assert!(f.text().contains("$ zz"));
}

#[test]
fn cmdline_multicursor_textobjects_macros_and_dot() {
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    feed_prompt_and_output(&mut f, buf);

    // Textobject `m i "` inside the command line: replace "bar" -> "baz".
    keys(&mut f, "g e g h m i \" c b a z");
    press(&mut f, KeyCode::Esc);
    assert!(f.text().ends_with("$ foo \"baz\" 1"));
    // Dot repeats last insert.
    keys(&mut f, "g l .");
    assert!(f.text().ends_with("baz"));

    // Textobject `P` inside the command line + regex multicursor `s`.
    keys(&mut f, "m i P");
    type_str(&mut f, "s");
    type_str(&mut f, "a");
    press(&mut f, KeyCode::Enter);
    keys(&mut f, "r A");
    assert!(f.text().contains("bAz"));

    // Record and replay macro inside command line.
    keys(&mut f, "g e Q a ! esc Q");
    keys(&mut f, "q");
    assert!(f.text().ends_with("!!"));
}

#[test]
fn enter_tab_ctrl_c_and_backward_delete_clamping() {
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    f.s.term_input(
        buf,
        TermIn::Output(b"\x1b[?2004h\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\abc".to_vec()),
    );
    let _ = f.s.take_term_outbox();

    // Edit command line in Normal mode (`g l h r X` -> `$ aXc`).
    keys(&mut f, "g l h r X");
    assert_eq!(f.text(), "$ aXc");

    // Tab mid-line flushes draft with cursor positioned after `X` (1 left arrow) + `\t`.
    keys(&mut f, "a");
    press(&mut f, KeyCode::Tab);
    let out = f.s.take_term_outbox();
    assert_eq!(
        out,
        vec![TermOut::Write(
            buf,
            b"\x1b[24;8~\x1b[200~aXc\x1b[201~\x1b[D\t".to_vec()
        )]
    );

    // Backspace / Ctrl-W / Ctrl-U at prompt boundary clamp cleanly and do not corrupt prompt.
    press(&mut f, KeyCode::Esc);
    keys(&mut f, "I"); // cursor at cmd_start (`$ |aXc`)
    press(&mut f, KeyCode::Backspace);
    assert_eq!(f.text(), "$ aXc");
    f.s.handle_key(f.w, Key::ctrl('w'));
    assert_eq!(f.text(), "$ aXc");
    f.s.handle_key(f.w, Key::ctrl('u'));
    assert_eq!(f.text(), "$ aXc");

    // Ctrl-C discards draft and sends 0x03.
    f.s.handle_key(f.w, Key::ctrl('c'));
    assert!(!f.s.buffer(buf).unwrap().term.as_ref().unwrap().draft_dirty);
    assert_eq!(
        f.s.take_term_outbox(),
        vec![TermOut::Write(buf, vec![0x03])]
    );

    // Edit again and hit Enter in Normal mode -> flushes clear + bracketed paste + `\r`.
    press(&mut f, KeyCode::Esc);
    keys(&mut f, "g l r Z");
    press(&mut f, KeyCode::Enter);
    assert_eq!(
        f.s.take_term_outbox(),
        vec![TermOut::Write(
            buf,
            b"\x1b[24;8~\x1b[200~aXZ\x1b[201~\r".to_vec()
        )]
    );
}

#[test]
fn fish_neo_cmd_strips_autosuggestion_ghost_text() {
    let mut f = tx();
    let buf = create_term(&mut f, true, true);
    f.s.apply(
        f.w,
        Action::EnterInsert(crate::core::action::InsertPos::After),
    )
    .unwrap();
    f.s.term_input(
        buf,
        TermIn::Output(
            b"\x1b]133;A\x1b\\> \x1b]133;B\x1b\\echo uni\x1b[90mquetest123\x1b[0m\x1b[10D".to_vec(),
        ),
    );
    let _ = f.s.take_term_outbox();
    assert!(f.text().contains("quetest123"));

    // Leaving Insert mode sends QUERY_CMD_SEQ to query the true command line.
    press(&mut f, KeyCode::Esc);
    assert_eq!(f.mode(), Mode::Normal);
    assert_eq!(
        f.s.take_term_outbox(),
        vec![TermOut::Write(buf, QUERY_CMD_SEQ.to_vec())]
    );

    // Shell replies with OSC 1337;neo_cmd=8;echo%20uni -> ghost text is stripped.
    f.s.term_input(
        buf,
        TermIn::Output(b"\x1b]1337;neo_cmd=8;echo%20uni\x1b\\".to_vec()),
    );
    assert_eq!(f.text(), "> echo uni");
}

#[test]
fn alt_screen_fullscreen_app_lifecycle() {
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    f.s.term_input(buf, TermIn::Output(b"primary line\r\n".to_vec()));
    assert_eq!(f.mode(), Mode::Normal);

    // App enters alt-screen: auto-enters Insert mode.
    f.s.term_input(
        buf,
        TermIn::Output(b"\x1b[?1049h\x1b[1;1HFULLSCREEN APP".to_vec()),
    );
    assert_eq!(f.mode(), Mode::Insert);
    assert!(f.text().starts_with("FULLSCREEN APP"));

    // Plain Esc passes `\x1b` through to the PTY instead of leaving Insert!
    let _ = f.s.take_term_outbox();
    press(&mut f, KeyCode::Esc);
    assert_eq!(f.mode(), Mode::Insert);
    assert_eq!(
        f.s.take_term_outbox(),
        vec![TermOut::Write(buf, vec![0x1b])]
    );

    // `ctrl-\ ctrl-n` returns to Normal mode!
    f.s.handle_key(f.w, Key::ctrl('\\'));
    f.s.handle_key(f.w, Key::ctrl('n'));
    assert_eq!(f.mode(), Mode::Normal);

    // Can yank in Normal mode, but edits are refused.
    keys(&mut f, "g g w y");
    assert_eq!(f.s.registers().get('"').unwrap(), ["FULLSCREEN "]);
    keys(&mut f, "d");
    assert!(
        f.message()
            .is_some_and(|m| m.error && m.text.contains("read-only"))
    );

    // `i` re-enters Insert mode, and leaving alt-screen restores primary screen.
    keys(&mut f, "i");
    assert_eq!(f.mode(), Mode::Insert);
    f.s.term_input(buf, TermIn::Output(b"\x1b[?1049l".to_vec()));
    assert!(f.text().contains("primary line"));
}

#[test]
fn prompt_and_output_jumps_and_textobjects() {
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    f.s.term_input(
        buf,
        TermIn::Output(
            concat!(
                "\x1b]133;A\x1b\\repainted\r\x1b[K",
                "\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\echo one\r\n\x1b]133;C\x1b\\out1\r\n\x1b]133;D;0\x1b\\",
                "\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\cd /tmp\r\n\x1b]133;C\x1b\\\x1b]133;D;0\x1b\\",
                "\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\echo two\r\n\x1b]133;C\x1b\\out2\r\n\x1b]133;D;0\x1b\\",
                "\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\tail"
            )
            .as_bytes()
            .to_vec(),
        ),
    );
    let text = f.text();
    let line_of = |s: &str| text.find(s).unwrap();

    // Start at top (inside `$ echo one`), jump/select prompts with `] P` and `[ P`
    // (cursor ends in direction of travel).
    let slice = |r: Range| text[r.from()..r.to()].to_string();
    keys(&mut f, "g g");
    keys(&mut f, "] P");
    assert_eq!(slice(f.sel().primary()), "$ cd /tmp");
    assert!(f.sel().primary().anchor < f.sel().primary().head);
    keys(&mut f, "] P");
    assert_eq!(slice(f.sel().primary()), "$ echo two");
    assert!(f.sel().primary().anchor < f.sel().primary().head);
    keys(&mut f, "[ P");
    assert_eq!(slice(f.sel().primary()), "$ cd /tmp");
    assert!(f.sel().primary().anchor > f.sel().primary().head);
    keys(&mut f, "[ P");
    assert_eq!(slice(f.sel().primary()), "$ echo one");
    assert!(f.sel().primary().anchor > f.sel().primary().head);

    // Jump/select outputs with `] O` and `[ O` (skips empty `cd /tmp` output!; selects `a` = output_outer).
    keys(&mut f, "g g");
    keys(&mut f, "] O");
    assert_eq!(slice(f.sel().primary()), "out1\n");
    assert!(f.sel().primary().anchor < f.sel().primary().head);
    keys(&mut f, "] O");
    assert_eq!(slice(f.sel().primary()), "out2\n");
    keys(&mut f, "[ O");
    assert_eq!(slice(f.sel().primary()), "out1\n");
    assert!(f.sel().primary().anchor > f.sel().primary().head);

    // `p` is a paragraph everywhere, bounded to its terminal half.
    keys(&mut f, "g g m i p");
    let history = &text[..text.rfind("tail").unwrap()];
    assert_eq!(slice(f.sel().primary()), history.trim_start_matches('\n'));
    keys(&mut f, "g g 2 m i n P");
    assert_eq!(slice(f.sel().primary()), "cd /tmp");
    keys(&mut f, "m i l P");
    assert_eq!(slice(f.sel().primary()), "echo one");
    keys(&mut f, "g e m i p");
    assert_eq!(slice(f.sel().primary()), "tail");
    keys(&mut f, "g e m a P");
    assert_eq!(slice(f.sel().primary()), "tail");
    keys(&mut f, "g e m i P");
    assert_eq!(slice(f.sel().primary()), "tail");
    // `x` on editable part selects just the command; `g h` twice reaches the prompt; `x` on prompt selects only prompt.
    keys(&mut f, "g e x");
    assert_eq!(slice(f.sel().primary()), "tail");
    keys(&mut f, "g l g h");
    assert_eq!(f.sel().primary().cursor(), line_of("tail"));
    keys(&mut f, "g h");
    assert_eq!(f.sel().primary().cursor(), line_of("$ tail"));
    keys(&mut f, "x");
    assert_eq!(slice(f.sel().primary()), "$ ");
    keys(&mut f, "g h g l");
    assert_eq!(f.sel().primary().cursor(), line_of("$ tail") + 1);
    keys(&mut f, "g l");
    assert_eq!(f.sel().primary().cursor(), line_of("tail") + 3);
    keys(&mut f, "g g m i O");
    assert_eq!(slice(f.sel().primary()), "out1");
    keys(&mut f, "g g ] O m i n O");
    assert_eq!(slice(f.sel().primary()), "out2");
    keys(&mut f, "m i l O");
    assert_eq!(slice(f.sel().primary()), "out1");
    keys(&mut f, "g ] O");
    assert_eq!(f.sel().primary().cursor(), line_of("out1") + "out1".len());
}

#[test]
fn resize_updates_terminal_and_queues_pty_resize() {
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    let _ = f.s.take_term_outbox();
    f.s.apply(f.w, Action::SplitPane(crate::core::layout::Axis::Row))
        .unwrap();
    f.s.update_terminals();
    let out = f.s.take_term_outbox();
    assert!(
        out.iter()
            .any(|m| matches!(m, TermOut::Resize { buf: b, cols, .. } if *b == buf && *cols < 80)),
        "expected resize in {out:?}"
    );
}

#[test]
fn process_exit_exits_insert_and_marks_droppable() {
    let mut f = tx();
    f.do_(Action::SetOption {
        name: "auto_close_terminal".into(),
        value: "false".into(),
    });
    let buf = create_term(&mut f, true, false);
    f.s.apply(
        f.w,
        Action::EnterInsert(crate::core::action::InsertPos::After),
    )
    .unwrap();
    assert_eq!(f.mode(), Mode::Insert);

    f.s.term_input(buf, TermIn::Exited(Some(0)));
    assert_eq!(f.mode(), Mode::Normal);
    assert_eq!(f.message().unwrap().text, "terminal exited (0)");

    // While running it wouldn't drop; once exited and replaced, it drops.
    let scratch = f.s.create_scratch(None, false);
    f.s.show_buffer(f.w, scratch);
    assert!(f.s.buffer(buf).is_none());
}

#[test]
fn space_t_toggles_terminal_panel_and_keeps_running_shell() {
    let mut f = tx();
    // `space t` opens docked terminal panel in Insert mode.
    keys(&mut f, "space t");
    assert_eq!(f.mode(), Mode::Insert);
    assert_eq!(f.win().layout.panels().len(), 1);
    let term_buf = f.buffer_of(f.focus());
    assert!(f.s.buffer(term_buf).unwrap().term.is_some());

    // Leave Insert mode and `space t` again closes the panel, keeping the buffer alive.
    press(&mut f, KeyCode::Esc);
    assert_eq!(f.mode(), Mode::Normal);
    keys(&mut f, "space t");
    assert!(f.win().layout.panels().is_empty());
    assert!(f.s.buffer(term_buf).is_some());

    // `space t` again reopens the exact same terminal buffer!
    keys(&mut f, "space t");
    assert_eq!(f.message(), None);
    assert_eq!(f.win().layout.panels().len(), 1);
    assert_eq!(f.buffer_of(f.focus()), term_buf);
    assert_eq!(f.mode(), Mode::Insert);
}

#[test]
fn shift_i_anywhere_inserts_at_cmdline_start() {
    // 1. From high up in scrollback with a non-empty command line, `I` scrolls back
    //    down, enters Insert mode at `cmd_start`, prepends text, and flushes on Enter.
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    let mut bytes = Vec::new();
    for i in 0..40 {
        bytes.extend_from_slice(format!("scrollback line {i}\r\n").as_bytes());
    }
    bytes.extend_from_slice(
        b"\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\echo prev\r\n\x1b]133;C\x1b\\out\r\n\x1b]133;D;0\x1b\\\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\foo \"bar\" 1",
    );
    f.s.term_input(buf, TermIn::Output(bytes));
    let cmd_start =
        f.s.buffer(buf)
            .unwrap()
            .term
            .as_ref()
            .unwrap()
            .editable_start(&f.s.buffer(buf).unwrap().text)
            .unwrap();
    let _ = f.s.take_term_outbox();

    // Jump to top of scrollback -> viewport scroll is 0.
    keys(&mut f, "g g");
    assert_eq!(f.scroll(), 0);
    keys(&mut f, "I");
    assert_eq!(f.mode(), Mode::Insert);
    assert_eq!(f.sel().primary(), Range::new(cmd_start, cmd_start));
    assert!(
        f.scroll() > 0,
        "expected viewport to scroll to command line"
    );
    type_str(&mut f, "sudo ");
    assert!(f.text().ends_with("$ sudo foo \"bar\" 1"));
    press(&mut f, KeyCode::Enter);
    assert_eq!(
        f.s.take_term_outbox(),
        vec![TermOut::Write(
            buf,
            b"\x1b[24;8~sudo foo \"bar\" 1\r".to_vec()
        )]
    );

    // 2. From output line and Extend mode in scrollback, `I` enters Insert at `cmd_start`.
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    feed_prompt_and_output(&mut f, buf);
    let cmd_start =
        f.s.buffer(buf)
            .unwrap()
            .term
            .as_ref()
            .unwrap()
            .editable_start(&f.s.buffer(buf).unwrap().text)
            .unwrap();

    // From output line (`hi`):
    keys(&mut f, "g g j I");
    assert_eq!(f.mode(), Mode::Insert);
    assert_eq!(f.sel().primary(), Range::new(cmd_start, cmd_start));
    press(&mut f, KeyCode::Esc);

    // From Extend mode in scrollback:
    keys(&mut f, "g g v j I");
    assert_eq!(f.mode(), Mode::Insert);
    assert_eq!(f.sel().primary(), Range::new(cmd_start, cmd_start));

    // 3. From scrollback with an empty command line (`$ `), `I` enters live PTY Insert at `cmd_start`.
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    f.s.term_input(
        buf,
        TermIn::Output(b"prev output\r\n\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\".to_vec()),
    );
    let cmd_start =
        f.s.buffer(buf)
            .unwrap()
            .term
            .as_ref()
            .unwrap()
            .editable_start(&f.s.buffer(buf).unwrap().text)
            .unwrap();
    let _ = f.s.take_term_outbox();

    keys(&mut f, "g g I");
    assert_eq!(f.mode(), Mode::Insert);
    assert_eq!(f.sel().primary(), Range::new(cmd_start, cmd_start));
    assert!(!f.s.buffer(buf).unwrap().term.as_ref().unwrap().local_insert);
    type_str(&mut f, "ls");
    assert_eq!(
        f.s.take_term_outbox(),
        vec![
            TermOut::Write(buf, b"l".to_vec()),
            TermOut::Write(buf, b"s".to_vec())
        ]
    );

    // 4. From scrollback with a dirty draft, `I` inserts at `cmd_start` (not draft end).
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    f.s.term_input(
        buf,
        TermIn::Output(b"old\r\n\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\abc".to_vec()),
    );
    keys(&mut f, "g l h r X");
    assert!(f.text().ends_with("$ aXc"));
    assert!(f.s.buffer(buf).unwrap().term.as_ref().unwrap().draft_dirty);
    keys(&mut f, "g g I");
    assert_eq!(f.mode(), Mode::Insert);
    type_str(&mut f, "!");
    assert!(f.text().ends_with("$ !aXc"));

    // 5. From a continuation line of a multiline editable command line, `I` still goes to `cmd_start`.
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    f.s.term_input(
        buf,
        TermIn::Output(b"\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\echo one \\\r\n  two".to_vec()),
    );
    let cmd_start =
        f.s.buffer(buf)
            .unwrap()
            .term
            .as_ref()
            .unwrap()
            .editable_start(&f.s.buffer(buf).unwrap().text)
            .unwrap();
    keys(&mut f, "g e I");
    assert_eq!(f.mode(), Mode::Insert);
    assert_eq!(f.sel().primary(), Range::new(cmd_start, cmd_start));
    type_str(&mut f, "env ");
    assert!(f.text().starts_with("$ env echo one \\"));
}

#[test]
fn auto_close_terminal_on_exit() {
    // 1. Default `auto_close_terminal` is true: `space t` panel closes on exit,
    //    returns focus to original pane in Normal mode, drops buffer, and reopens fresh.
    let mut f = tx();
    assert!(f.win().options.auto_close_terminal);
    let orig_pane = f.focus();
    keys(&mut f, "space t");
    assert_eq!(f.mode(), Mode::Insert);
    assert_eq!(f.win().layout.panels().len(), 1);
    let term_buf = f.buffer_of(f.focus());
    f.s.term_input(term_buf, TermIn::Exited(Some(0)));
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.focus(), orig_pane);
    assert_eq!(f.mode(), Mode::Normal);
    assert!(f.s.buffer(term_buf).is_none());
    keys(&mut f, "space t");
    let term_buf2 = f.buffer_of(f.focus());
    assert_ne!(term_buf2, term_buf);
    assert!(f.s.buffer(term_buf2).is_some());

    // 2. Split tiled pane closes the split pane, refocuses sibling, drops buffer.
    let mut f = tx();
    let orig_pane = f.focus();
    f.do_(Action::SplitPane(crate::core::layout::Axis::Row));
    let buf = create_term(&mut f, true, false);
    f.do_(Action::EnterInsert(crate::core::action::InsertPos::After));
    assert_eq!(f.win().layout.tiled_panes().len(), 2);
    f.s.term_input(buf, TermIn::Exited(Some(0)));
    assert_eq!(f.win().layout.tiled_panes(), vec![orig_pane]);
    assert_eq!(f.focus(), orig_pane);
    assert_eq!(f.mode(), Mode::Normal);
    assert!(f.s.buffer(buf).is_none());

    // 3. Sole tiled pane over an open file returns to that file rather than closing window.
    let mut f = tx();
    let file_path = f._tmp.path().join("notes.txt");
    std::fs::write(&file_path, "hello world\n").unwrap();
    f.do_(Action::OpenFile {
        path: file_path,
        force: false,
    });
    let file_buf = f.buffer_of(f.focus());
    let buf = f.s.open_terminal(f.w, Some("sh".into())).unwrap();
    assert_eq!(f.mode(), Mode::Insert);
    f.s.term_input(buf, TermIn::Exited(Some(0)));
    assert!(f.s.window(f.w).is_some());
    assert_eq!(f.buffer_of(f.focus()), file_buf);
    assert_eq!(f.mode(), Mode::Normal);
    assert!(f.s.buffer(buf).is_none());

    // 4. Sole tiled pane with no other buffer switches to a fresh unnamed `[scratch]`.
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    f.s.term_input(buf, TermIn::Exited(Some(0)));
    assert!(f.s.window(f.w).is_some());
    assert_ne!(f.buffer_of(f.focus()), buf);
    assert!(f.s.buffer(buf).is_none());
    assert_eq!(
        f.s.buffer(f.buffer_of(f.focus())).unwrap().display_name(),
        "[scratch]"
    );

    // 5. Hidden background terminal drops when auto_close=true, kept when false.
    let mut f = tx();
    keys(&mut f, "space t");
    let hidden_close = f.buffer_of(f.focus());
    press(&mut f, KeyCode::Esc);
    keys(&mut f, "space t");
    assert!(f.win().layout.panels().is_empty());
    f.s.term_input(hidden_close, TermIn::Exited(Some(0)));
    assert!(f.s.buffer(hidden_close).is_none());

    f.do_(Action::SetOption {
        name: "auto_close_terminal".into(),
        value: "false".into(),
    });
    keys(&mut f, "space t");
    let hidden_keep = f.buffer_of(f.focus());
    press(&mut f, KeyCode::Esc);
    keys(&mut f, "space t");
    f.s.term_input(hidden_keep, TermIn::Exited(Some(0)));
    assert!(f.s.buffer(hidden_keep).is_some());

    // 6. Non-zero exit auto-closes and reports exit code when focus was on the terminal.
    let mut f = tx();
    let _file_buf = f.buffer_of(f.focus());
    keys(&mut f, "space t");
    let term_buf = f.buffer_of(f.focus());
    f.s.term_input(term_buf, TermIn::Exited(Some(1)));
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.mode(), Mode::Normal);
    assert!(f.s.buffer(term_buf).is_none());
    assert_eq!(f.message().unwrap().text, "terminal exited (1)");

    // 7. Ctrl-D after clearing a command in Normal mode flushes CLEAR_LINE_SEQ + 0x04.
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    f.s.term_input(
        buf,
        TermIn::Output(b"\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\abc".to_vec()),
    );
    keys(&mut f, "m i P d");
    assert_eq!(f.text(), "$ ");
    assert!(f.s.buffer(buf).unwrap().term.as_ref().unwrap().draft_dirty);
    let _ = f.s.take_term_outbox();
    keys(&mut f, "a");
    f.s.handle_key(f.w, Key::ctrl('d'));
    assert_eq!(
        f.s.take_term_outbox(),
        vec![TermOut::Write(buf, b"\x1b[24;8~\x04".to_vec())]
    );
}

#[test]
fn bdelete_kills_running_terminal_everywhere() {
    // 1. `:bd` inside a `space t` panel closes the panel, stops PTY, returns Normal mode.
    let mut f = tx();
    let orig = f.focus();
    keys(&mut f, "space t");
    let term_panel = f.buffer_of(f.focus());
    let _ = f.s.take_term_outbox();
    press(&mut f, KeyCode::Esc);
    f.do_(Action::DeleteBuffer {
        target: None,
        force: false,
    });
    assert!(f.win().layout.panels().is_empty());
    assert_eq!(f.focus(), orig);
    assert_eq!(f.mode(), Mode::Normal);
    assert!(f.s.buffer(term_panel).is_none());
    assert_eq!(f.s.take_term_outbox(), vec![TermOut::Stop(term_panel)]);

    // 2. `:bd` on a tiled terminal pane keeps the pane/window, falls back, stops PTY.
    let mut f = tx();
    let p = f._tmp.path().join("proj/main.rs");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, "fn main() {}\n").unwrap();
    f.do_(Action::OpenFile {
        path: p,
        force: false,
    });
    let file_buf = f.buffer_of(f.focus());
    let tiled_term = f.s.open_terminal(f.w, Some("sh".into())).unwrap();
    let _ = f.s.take_term_outbox();
    f.do_(Action::DeleteBuffer {
        target: None,
        force: false,
    });
    assert_eq!(f.buffer_of(f.focus()), file_buf);
    assert_eq!(f.mode(), Mode::Normal);
    assert!(f.s.buffer(tiled_term).is_none());
    assert_eq!(f.s.take_term_outbox(), vec![TermOut::Stop(tiled_term)]);

    // 3. `:bd <name>` targets a running background terminal by its buffer display name.
    let mut f = tx();
    keys(&mut f, "space t");
    let hidden_term = f.buffer_of(f.focus());
    let name = f.s.buffer(hidden_term).unwrap().display_name();
    press(&mut f, KeyCode::Esc);
    keys(&mut f, "space t");
    assert!(f.win().layout.panels().is_empty());
    assert!(f.s.buffer(hidden_term).is_some());
    let _ = f.s.take_term_outbox();
    f.do_(Action::DeleteBuffer {
        target: Some(name),
        force: false,
    });
    assert!(f.s.buffer(hidden_term).is_none());
    assert_eq!(f.s.take_term_outbox(), vec![TermOut::Stop(hidden_term)]);
}

#[test]
fn tui_alt_screen_never_shifts_with_scrolloff() {
    // 1. Alt-screen TUIs (e.g. lazygit parking cursor at 25;81, wiremix at 24;54)
    //    stay pinned at scroll = 0, hscroll = 0 even with `scrolloff = 8`.
    let mut f = tx();
    f.do_(Action::SetOption {
        name: "scrolloff".into(),
        value: "8".into(),
    });
    let buf = create_term(&mut f, true, false);
    f.s.term_input(
        buf,
        TermIn::Output(
            b"\x1b[?1049h\x1b[1;1HTOP_BAR\x1b[24;1HBOTTOM_BAR\x1b[25;81H\x1b[?25l".to_vec(),
        ),
    );
    assert_eq!(f.mode(), Mode::Insert);
    assert_eq!(f.scroll(), 0);
    assert_eq!(f.focused_pane().hscroll, 0);
    let lines = crate::render::render_window(&f.s, f.w).grid.lines();
    assert!(lines[0].starts_with("TOP_BAR"), "row 0: {:?}", lines[0]);
    assert!(
        lines[23].starts_with("BOTTOM_BAR"),
        "row 23: {:?}",
        lines[23]
    );

    // Wiremix-style draw finishing at bottom row with hidden cursor: still unshifted.
    f.s.term_input(buf, TermIn::Output(b"\x1b[24;54H\x1b[?25l".to_vec()));
    assert_eq!(f.scroll(), 0);
    assert_eq!(f.focused_pane().hscroll, 0);

    // Leaving Insert mode via `ctrl-\ ctrl-n` and moving to bottom (`g e`) still keeps scroll = 0.
    f.s.handle_key(f.w, Key::ctrl('\\'));
    f.s.handle_key(f.w, Key::ctrl('n'));
    assert_eq!(f.mode(), Mode::Normal);
    keys(&mut f, "g e");
    assert_eq!(f.scroll(), 0);
    let lines = crate::render::render_window(&f.s, f.w).grid.lines();
    assert!(lines[0].starts_with("TOP_BAR"), "row 0: {:?}", lines[0]);
    assert!(
        lines[23].starts_with("BOTTOM_BAR"),
        "row 23: {:?}",
        lines[23]
    );

    // 2. Primary screen with 40 lines + prompt at bottom in live Insert mode (`scrolloff = 8`):
    //    bottom prompt aligns with row 23 with zero blank rows underneath.
    let mut f = tx();
    f.do_(Action::SetOption {
        name: "scrolloff".into(),
        value: "8".into(),
    });
    let buf = create_term(&mut f, true, false);
    keys(&mut f, "i");
    let mut bytes = Vec::new();
    for i in 0..40 {
        bytes.extend_from_slice(format!("line {i}\r\n").as_bytes());
    }
    bytes.extend_from_slice(b"\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\");
    f.s.term_input(buf, TermIn::Output(bytes));
    let last = f.s.buffer(buf).unwrap().line_count().saturating_sub(1);
    assert_eq!(f.scroll(), last.saturating_sub(23));
    let lines = crate::render::render_window(&f.s, f.w).grid.lines();
    assert!(lines[23].starts_with("$ "), "row 23: {:?}", lines[23]);

    // 3. Opening `space t` panel updates the pending TermSpawn in place instead of queueing Resize.
    let mut f = tx();
    keys(&mut f, "space t");
    let term_buf = f.buffer_of(f.focus());
    let expected_rect = f.s.text_rect(f.w, f.focus()).unwrap();
    let _ = f.s.take_term_outbox();
    f.s.update_terminals();
    let spawns = f.s.take_term_spawns();
    let out = f.s.take_term_outbox();
    assert!(
        !out.iter()
            .any(|m| matches!(m, TermOut::Resize { buf, .. } if *buf == term_buf)),
        "unexpected Resize in {out:?}"
    );
    let sizes: Vec<_> = spawns.iter().map(|s| (s.buf, s.cols, s.rows)).collect();
    assert!(
        spawns.iter().any(|s| s.buf == term_buf
            && s.cols == expected_rect.width
            && s.rows == expected_rect.height),
        "expected spawn updated to {expected_rect:?}, got {sizes:?}"
    );
}

#[test]
fn terminal_readonly_and_editable_act_as_separate_halves() {
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    f.s.term_input(
        buf,
        TermIn::Output(
            b"\x1b]133;A\x1b\\hist\r\n\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\one two".to_vec(),
        ),
    );
    let text = f.text();
    let cs = text.find("one two").unwrap();
    let slice = |f: &Fx| text[f.sel().primary().from()..f.sel().primary().to()].to_string();

    // `x` and `X` on readonly prompt line stay strictly inside [0, cs).
    keys(&mut f, "g e g h g h x");
    assert_eq!(slice(&f), "$ ");
    keys(&mut f, "x");
    assert_eq!(slice(&f), "$ ");
    keys(&mut f, "g e g h g h X");
    assert_eq!(slice(&f), "$ ");
    keys(&mut f, "X");
    assert_eq!(slice(&f), "$ ");

    // `x` and `X` on editable part stay strictly inside [cs, len).
    keys(&mut f, "g e x");
    assert_eq!(slice(&f), "one two");
    keys(&mut f, "x");
    assert_eq!(slice(&f), "one two");
    keys(&mut f, "g e X");
    assert_eq!(slice(&f), "one two");

    // `%` selects the current half; second `%` (`%%`) selects the entire buffer.
    keys(&mut f, "g g %");
    assert_eq!(f.sel().primary(), Range::new(0, cs));
    keys(&mut f, "%");
    assert_eq!(f.sel().primary(), Range::new(0, text.len()));
    keys(&mut f, "g e %");
    assert_eq!(f.sel().primary(), Range::new(cs, text.len()));
    keys(&mut f, "%");
    assert_eq!(f.sel().primary(), Range::new(0, text.len()));

    // Normal motions and textobjects never span across `cs`.
    keys(&mut f, "g g m a p");
    assert!(
        f.sel().primary().to() <= cs,
        "ro p crossed: {:?}",
        f.sel().primary()
    );
    keys(&mut f, "g e m a P");
    assert!(
        f.sel().primary().from() >= cs,
        "rw P crossed: {:?}",
        f.sel().primary()
    );
    keys(&mut f, "g e b b");
    let r = f.sel().primary();
    assert!(!(r.from() < cs && r.to() > cs), "b crossed: {r:?}");
    keys(&mut f, "g g / w enter");
    let r = f.sel().primary();
    assert!(!(r.from() < cs && r.to() > cs), "search crossed: {r:?}");

    // Explicit `v` (Extend mode) CAN select across `cs`, and `alt-;` preserves it.
    keys(&mut f, "g e g h ; v h");
    let r = f.sel().primary();
    assert!(
        r.from() < cs && r.to() > cs,
        "expected explicit v to cross {cs}: {r:?}"
    );
    keys(&mut f, "alt-;");
    let flipped = f.sel().primary();
    assert!(flipped.from() < cs && flipped.to() > cs);
    // `x` on an explicit cross-boundary selection keeps crossing.
    keys(&mut f, "x");
    assert!(f.sel().primary().from() < cs && f.sel().primary().to() > cs);
}

#[test]
fn escaped_wrapped_prompt_keeps_all_rows() {
    let mut f = tx();
    let buf = create_term(&mut f, true, true);
    // A command line wider than the 80-column screen wraps to two rows.
    let cmd = format!("echo {}", "x".repeat(100));
    f.s.term_input(
        buf,
        TermIn::Output(format!("\x1b]133;A\x1b\\$ \x1b]133;B\x1b\\{cmd}").into_bytes()),
    );
    let before = f.text();
    assert_eq!(before.lines().count(), 2, "{before:?}");
    keys(&mut f, "a");
    let _ = f.s.take_term_outbox();
    press(&mut f, KeyCode::Esc);
    assert!(
        f.s.take_term_outbox()
            .contains(&TermOut::Write(buf, QUERY_CMD_SEQ.to_vec()))
    );
    // The shell reports its one-line command line; the projection must wrap it
    // back onto the two screen rows.
    f.s.term_input(
        buf,
        TermIn::Output(format!("\x1b]1337;neo_cmd={};{cmd}\x1b\\", cmd.len()).into_bytes()),
    );
    assert_eq!(f.text(), before);
}

#[test]
fn multiline_prompt_survives_esc_and_reenter_insert() {
    let mut f = tx();
    let buf = create_term(&mut f, true, true);
    // Enter Insert mode and draw a 3-line fish-style indented command prompt.
    keys(&mut f, "a");
    f.s.term_input(
        buf,
        TermIn::Output(
            b"\x1b]133;A\x1b\\>> \x1b]133;B\x1b\\echo \"foo\r\n   bar\r\n   baz\"".to_vec(),
        ),
    );
    let live_screen = f.text();
    assert_eq!(live_screen, ">> echo \"foo\n   bar\n   baz\"");
    let _ = f.s.take_term_outbox();

    // Esc exits to Normal and queries the command line; shell reports all 3 lines (%0A).
    press(&mut f, KeyCode::Esc);
    assert_eq!(f.mode(), Mode::Normal);
    assert_eq!(
        f.s.take_term_outbox(),
        vec![TermOut::Write(buf, QUERY_CMD_SEQ.to_vec())]
    );
    f.s.term_input(
        buf,
        TermIn::Output(b"\x1b]1337;neo_cmd=18;echo%20%22foo%0Abar%0Abaz%22\x1b\\".to_vec()),
    );
    assert_eq!(f.text(), ">> echo \"foo\nbar\nbaz\"");
    assert_eq!(f.sel().primary().cursor(), f.text().len());

    // Pressing `A` at the end re-enters live Insert (`TRM`) and immediately
    // restores the live screen projection and PTY cursor without waiting for Down.
    keys(&mut f, "A");
    assert_eq!(f.mode(), Mode::Insert);
    assert!(!f.s.buffer(buf).unwrap().term.as_ref().unwrap().local_insert);
    assert_eq!(f.text(), live_screen);
    assert_eq!(f.sel().primary().cursor(), live_screen.len());

    // Pressing Down forwards directly to the PTY.
    let _ = f.s.take_term_outbox();
    press(&mut f, KeyCode::Down);
    assert_eq!(
        f.s.take_term_outbox(),
        vec![TermOut::Write(buf, b"\x1b[B".to_vec())]
    );
}

#[test]
fn multiline_prompt_mid_cursor_enter_insert() {
    let mut f = tx();
    let buf = create_term(&mut f, true, true);
    // PTY cursor is on `b|ar` (1 char into line 2, screen col 4 after 3-space indent).
    keys(&mut f, "a");
    f.s.term_input(
        buf,
        TermIn::Output(
            b"\x1b]133;A\x1b\\>> \x1b]133;B\x1b\\echo \"foo\r\n   bar\r\n   baz\"\x1b[A\x1b[3D"
                .to_vec(),
        ),
    );
    let _ = f.s.take_term_outbox();

    press(&mut f, KeyCode::Esc);
    f.s.term_input(
        buf,
        TermIn::Output(b"\x1b]1337;neo_cmd=11;echo%20%22foo%0Abar%0Abaz%22\x1b\\".to_vec()),
    );
    assert_eq!(f.text(), ">> echo \"foo\nbar\nbaz\"");
    let a_pos = f.text().find("ar\n").unwrap();
    assert_eq!(f.sel().primary().cursor(), a_pos);

    // `i` at the exact PTY cursor (`b|ar`) enters live PTY Insert (`local_insert = false`).
    keys(&mut f, "i");
    assert!(!f.s.buffer(buf).unwrap().term.as_ref().unwrap().local_insert);
    assert_eq!(f.text(), ">> echo \"foo\n   bar\n   baz\"");

    // `Esc` -> move up to line 1 (`echo "foo`) -> `A` enters local draft mode (`local_insert = true`).
    press(&mut f, KeyCode::Esc);
    f.s.term_input(
        buf,
        TermIn::Output(b"\x1b]1337;neo_cmd=11;echo%20%22foo%0Abar%0Abaz%22\x1b\\".to_vec()),
    );
    keys(&mut f, "k A");
    assert!(f.s.buffer(buf).unwrap().term.as_ref().unwrap().local_insert);
    assert_eq!(f.text(), ">> echo \"foo\nbar\nbaz\"");
    type_str(&mut f, "!");
    assert_eq!(f.text(), ">> echo \"foo!\nbar\nbaz\"");
}

#[test]
fn fish_multiline_prompt_keeps_visual_indent_after_esc() {
    let mut f = tx();
    let buf = f.s.create_terminal(
        f._tmp.path().to_path_buf(),
        Some("fish".into()),
        None,
        80,
        24,
    );
    let _ = f.s.take_term_spawns();
    f.s.show_buffer(f.w, buf);

    keys(&mut f, "a");
    f.s.term_input(
        buf,
        TermIn::Output(
            b"\x1b]133;A\x1b\\>> \x1b]133;B\x1b\\echo \"foo\r\n   \x1b[32mbar\x1b[0m\r\n   \x1b[32mbaz\"\x1b[0m"
                .to_vec(),
        ),
    );
    let _ = f.s.take_term_outbox();

    press(&mut f, KeyCode::Esc);
    f.s.term_input(
        buf,
        TermIn::Output(b"\x1b]1337;neo_cmd=18;echo%20%22foo%0Abar%0Abaz%22\x1b\\".to_vec()),
    );
    // The buffer text keeps the clean command (no fake indent spaces), while
    // rendering preserves fish's 3-column continuation indent and colors.
    assert_eq!(f.text(), ">> echo \"foo\nbar\nbaz\"");
    let frame = crate::render::render_window(&f.s, f.w);
    let lines = frame.grid.lines();
    assert_eq!(lines[0].trim_end(), ">> echo \"foo");
    assert_eq!(lines[1].trim_end(), "   bar");
    assert_eq!(lines[2].trim_end(), "   baz\"");
    assert_eq!(
        frame.grid.get(3, 1).style.fg,
        crate::render::style::Color::Indexed(2)
    );
    assert_eq!(frame.cursor, Some((7, 2)));

    // Normal-mode edit on `bar` + Enter flushes without injecting indent spaces.
    keys(&mut f, "k g h r B");
    assert_eq!(f.text(), ">> echo \"foo\nBar\nbaz\"");
    let _ = f.s.take_term_outbox();
    press(&mut f, KeyCode::Enter);
    assert_eq!(
        f.s.take_term_outbox(),
        vec![TermOut::Write(
            buf,
            b"\x1b[24;8~echo \"foo\nBar\nbaz\"\r".to_vec()
        )]
    );
}

#[test]
fn terminal_resize_preserves_text_and_respects_wrap() {
    use crate::render::style::Color;

    // 1. `wrap = false`: narrowing/splitting hides overflow, cursor can still
    //    move into it (scrolling horizontally with ANSI colors intact), and
    //    widening brings all text back.
    let mut f = tx();
    let buf = create_term(&mut f, true, false);
    let long_scroll = format!("\x1b[31m{}\x1b[0m", "A".repeat(30) + &"B".repeat(30));
    let long_primary = format!("\x1b[32m{}\x1b[0m", "C".repeat(30) + &"D".repeat(30));
    let mut bytes = Vec::new();
    for i in 0..24 {
        bytes.extend_from_slice(format!("pad{i}\r\n").as_bytes());
    }
    bytes.extend_from_slice(format!("{long_scroll}\r\n{long_primary}\r\n$ ").as_bytes());
    f.s.term_input(buf, TermIn::Output(bytes));
    let want_scroll = format!("{}{}", "A".repeat(30), "B".repeat(30));
    let want_primary = format!("{}{}", "C".repeat(30), "D".repeat(30));
    assert!(f.text().contains(&want_scroll));
    assert!(f.text().contains(&want_primary));

    // Split vertically to ~40 columns wide.
    f.s.apply(f.w, Action::SplitPane(crate::core::layout::Axis::Row))
        .unwrap();
    f.s.update_terminals();
    let _ = f.s.take_term_outbox();
    let narrow_w = f.s.text_rect(f.w, f.focus()).unwrap().width as usize;
    assert!(narrow_w < 50, "expected narrow split, got {narrow_w}");
    assert!(f.text().contains(&want_scroll));
    assert!(f.text().contains(&want_primary));

    // Move cursor to the hidden tail of `long_scroll` (`g g`, down to row 24, `g l`).
    keys(&mut f, "g g 2 4 j g l");
    assert!(f.focused_pane().hscroll > 0);
    let frame = crate::render::render_window(&f.s, f.w);
    let rect = f.s.text_rect(f.w, f.focus()).unwrap();
    let cur = frame.cursor.expect("cursor visible");
    assert_eq!(frame.grid.get(cur.0, cur.1).symbol, "B");
    assert_eq!(frame.grid.get(cur.0, cur.1).style.fg, Color::Indexed(1));
    assert!(cur.0 >= rect.x && cur.0 < rect.x + rect.width);

    // Widen back to full 80 cols: text is still there and moving to line start
    // resets hscroll so the entire line renders cleanly.
    let term_pane = f.focus();
    f.s.apply(f.w, Action::FocusPane(crate::core::layout::Direction::Left))
        .unwrap();
    assert_ne!(f.focus(), term_pane);
    f.s.apply(f.w, Action::ClosePane { force: false }).unwrap();
    assert_eq!(f.focus(), term_pane);
    f.s.update_terminals();
    assert!(f.text().contains(&want_scroll));
    assert!(f.text().contains(&want_primary));
    keys(&mut f, "g h");
    assert_eq!(f.focused_pane().hscroll, 0);
    let frame = crate::render::render_window(&f.s, f.w);
    let lines = frame.grid.lines();
    assert!(
        lines.iter().any(|l| l.starts_with(&want_scroll)),
        "{lines:?}"
    );
    assert!(
        lines.iter().any(|l| l.starts_with(&want_primary)),
        "{lines:?}"
    );

    // 2. `wrap = true`: primary-screen scrollback wraps across display rows
    //    with ANSI colors preserved, cursor can move onto wrapped segments,
    //    and widening unwraps cleanly.
    f.do_(Action::SetOption {
        name: "wrap".into(),
        value: "true".into(),
    });
    f.s.apply(f.w, Action::SplitPane(crate::core::layout::Axis::Row))
        .unwrap();
    f.s.update_terminals();
    let _ = f.s.take_term_outbox();
    let narrow_w = f.s.text_rect(f.w, f.focus()).unwrap().width as usize;
    assert!(narrow_w < 50, "expected narrow split, got {narrow_w}");
    assert_eq!(f.focused_pane().hscroll, 0);
    let frame = crate::render::render_window(&f.s, f.w);
    let rect = f.s.text_rect(f.w, f.focus()).unwrap();
    let pane_lines: Vec<String> = frame
        .grid
        .lines()
        .into_iter()
        .map(|l| {
            l.chars()
                .skip(rect.x as usize)
                .take(rect.width as usize)
                .collect()
        })
        .collect();
    let a_row = pane_lines
        .iter()
        .position(|l| l.starts_with(&"A".repeat(30)))
        .unwrap();
    assert!(
        pane_lines[a_row].ends_with('B'),
        "first segment: {:?}",
        pane_lines[a_row]
    );
    assert!(
        pane_lines[a_row + 1].trim_end().chars().all(|c| c == 'B')
            && !pane_lines[a_row + 1].trim_end().is_empty(),
        "wrapped continuation segment: {:?}",
        pane_lines[a_row + 1]
    );
    assert_eq!(
        frame.grid.get(rect.x, (a_row + 1) as u16).style.fg,
        Color::Indexed(1)
    );

    // In live Insert mode, wrapped scrollback must not push the bottom prompt
    // off the bottom of the pane.
    keys(&mut f, "g e i");
    f.s.update_terminals();
    let frame = crate::render::render_window(&f.s, f.w);
    let pane_lines: Vec<String> = frame
        .grid
        .lines()
        .into_iter()
        .map(|l| {
            l.chars()
                .skip(rect.x as usize)
                .take(rect.width as usize)
                .collect()
        })
        .collect();
    assert!(
        pane_lines[23].starts_with("$ "),
        "expected prompt visible on bottom row, got {:?}",
        pane_lines[23]
    );

    // Alt-screen apps keep wrap disabled so full-screen layouts never distort.
    f.s.term_input(
        buf,
        TermIn::Output(format!("\x1b[?1049h\x1b[1;1H{}", "Z".repeat(40)).into_bytes()),
    );
    let vp = f.s.viewport(f.w, f.focus()).unwrap();
    assert!(!vp.wrap_active());
    f.s.term_input(buf, TermIn::Output(b"\x1b[?1049l".to_vec()));
    let vp = f.s.viewport(f.w, f.focus()).unwrap();
    assert!(vp.wrap_active());
}
