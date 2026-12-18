//! Session-level LSP tests: the model is driven by feeding `LspIn` and
//! reading the outbox, with no processes.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::jsonrpc::{Id, Message, RpcError};
use super::{ClientId, LspIn, SpawnRequest};
use crate::core::action::Action;
use crate::core::action::InsertPos;
use crate::core::action::tests::{Fx, fx};
use crate::core::ids::BufferId;

pub(crate) struct L {
    pub(crate) f: Fx,
    pub(crate) proj: PathBuf,
}

/// A session where `*.fk` files are `fakelang`, served by `fake`
/// (`fake-ls`, root marker `root.marker`). `extra` is appended to
/// `config.toml`.
pub(crate) fn lfx(extra: &str) -> L {
    let mut f = fx(80, 24);
    let cfg = f._tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(
        cfg.join("config.toml"),
        format!(
            "[filetype.extension]\nfk = \"fakelang\"\n\
             [lsp.fake]\ncommand = [\"fake-ls\", \"--stdio\"]\nlanguages = [\"fakelang\"]\n\
             root_markers = [\"root.marker\"]\n{extra}"
        ),
    )
    .unwrap();
    f.s.load_config(cfg);
    let proj = f._tmp.path().join("proj");
    L { f, proj }
}

impl L {
    pub(crate) fn open(&mut self, rel: &str, body: &str) -> BufferId {
        let p = self.proj.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        self.f.do_(Action::OpenFile {
            path: p,
            force: false,
        });
        self.f.buffer_of(self.f.focus())
    }

    /// `update_lsp`, then the outbox.
    pub(crate) fn tick(&mut self) -> Vec<(ClientId, Message)> {
        self.f.s.update_lsp();
        self.f.s.take_lsp_outbox()
    }

    pub(crate) fn spawns(&mut self) -> Vec<SpawnRequest> {
        self.f.s.take_lsp_spawns()
    }

    pub(crate) fn input(&mut self, id: ClientId, m: Message) {
        self.f.s.lsp_input(id, LspIn::Message(m));
    }

    /// Answers request 1 (`initialize`) with `caps`.
    pub(crate) fn initialize(&mut self, id: ClientId, caps: Value) {
        self.input(
            id,
            Message::Response {
                id: Id::Num(1),
                result: Ok(json!({ "capabilities": caps })),
            },
        );
    }

    /// Opens `rel`, starts its client and initializes it with `caps`;
    /// returns the client and drains the outbox.
    pub(crate) fn running(&mut self, rel: &str, body: &str, caps: Value) -> (ClientId, BufferId) {
        let b = self.open(rel, body);
        self.tick();
        let id = self.spawns()[0].id;
        self.initialize(id, caps);
        self.tick();
        (id, b)
    }

    pub(crate) fn msg(&self) -> String {
        self.f.message().map(|m| m.text).unwrap_or_default()
    }
}

pub(crate) fn methods(msgs: &[(ClientId, Message)]) -> Vec<String> {
    msgs.iter()
        .map(|(_, m)| match m {
            Message::Request { method, .. } | Message::Notification { method, .. } => {
                method.clone()
            }
            Message::Response { .. } => "<response>".to_string(),
        })
        .collect()
}

pub(crate) fn params<'a>(msgs: &'a [(ClientId, Message)], method: &str) -> &'a Value {
    msgs.iter()
        .find_map(|(_, m)| match m {
            Message::Request {
                method: x, params, ..
            }
            | Message::Notification { method: x, params }
                if x == method =>
            {
                Some(params)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {method} in {:?}", methods(msgs)))
}

pub(crate) const INCREMENTAL: &str =
    r#"{"textDocumentSync": {"openClose": true, "change": 2, "save": true}}"#;

pub(crate) fn caps(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

#[test]
fn opening_a_file_spawns_one_client_per_root() {
    let mut l = lfx("");
    std::fs::write(l.proj.join("root.marker"), "").unwrap();
    l.open("a.fk", "x");
    let out = l.tick();
    let spawns = l.spawns();
    assert_eq!(spawns.len(), 1);
    assert_eq!(spawns[0].command, ["fake-ls", "--stdio"]);
    assert_eq!(spawns[0].root, l.proj);
    assert_eq!(methods(&out), ["initialize"]);
    let p = params(&out, "initialize");
    assert_eq!(p["rootUri"], super::uri::path_to_uri(&l.proj));
    assert_eq!(
        p["capabilities"]["general"]["positionEncodings"],
        json!(["utf-8", "utf-32", "utf-16"])
    );
    // Same root: reused.
    l.open("sub/b.fk", "y");
    l.tick();
    assert!(l.spawns().is_empty());
    // Another root: a second client.
    std::fs::create_dir_all(l.proj.join("other")).unwrap();
    std::fs::write(l.proj.join("other/root.marker"), "").unwrap();
    l.open("other/c.fk", "z");
    l.tick();
    let s = l.spawns();
    assert_eq!(s.len(), 1);
    assert_eq!(s[0].root, l.proj.join("other"));
}

#[test]
fn without_markers_the_space_root_is_used() {
    let mut l = lfx("");
    l.open("deep/a.fk", "x");
    l.tick();
    assert_eq!(l.spawns()[0].root, l.proj);
}

#[test]
fn did_open_waits_for_initialize() {
    let mut l = lfx("[lsp.fake.settings]\nfake = { level = 2 }\n");
    l.open("a.fk", "hello");
    let out = l.tick();
    assert_eq!(methods(&out), ["initialize"]);
    let id = l.spawns()[0].id;
    l.initialize(id, caps(INCREMENTAL));
    let out = l.tick();
    assert_eq!(
        methods(&out),
        [
            "initialized",
            "workspace/didChangeConfiguration",
            "textDocument/didOpen"
        ]
    );
    let open = params(&out, "textDocument/didOpen");
    assert_eq!(open["textDocument"]["text"], "hello");
    assert_eq!(open["textDocument"]["languageId"], "fakelang");
    assert_eq!(
        params(&out, "workspace/didChangeConfiguration")["settings"],
        json!({"fake": {"level": 2}})
    );
}

#[test]
fn typing_sends_incremental_changes() {
    let mut l = lfx("");
    l.running("a.fk", "ab\n", caps(INCREMENTAL));
    l.f.do_(Action::EnterInsert(InsertPos::Before));
    l.f.do_(Action::InsertChar('X'));
    l.f.do_(Action::InsertChar('Y'));
    let out = l.tick();
    assert_eq!(methods(&out), ["textDocument/didChange"]);
    let p = params(&out, "textDocument/didChange");
    assert_eq!(p["textDocument"]["version"], 2);
    assert_eq!(
        p["contentChanges"],
        json!([
            {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "text": "XY"}
        ])
    );
    // Nothing changed: nothing sent.
    assert!(l.tick().is_empty());
}

#[test]
fn full_sync_servers_get_the_whole_text() {
    let mut l = lfx("");
    l.running("a.fk", "ab", caps(r#"{"textDocumentSync": 1}"#));
    l.f.do_(Action::EnterInsert(InsertPos::Before));
    l.f.do_(Action::InsertChar('X'));
    let out = l.tick();
    assert_eq!(
        params(&out, "textDocument/didChange")["contentChanges"],
        json!([{"text": "Xab"}])
    );
}

#[test]
fn undo_is_synced_too() {
    let mut l = lfx("");
    l.running("a.fk", "ab", caps(INCREMENTAL));
    l.f.do_(Action::SelectAll);
    l.f.do_(Action::Delete);
    l.tick();
    l.f.do_(Action::Undo);
    let out = l.tick();
    let p = params(&out, "textDocument/didChange");
    assert_eq!(p["contentChanges"][0]["text"], "ab");
}

#[test]
fn write_sends_did_save() {
    let mut l = lfx("");
    l.running(
        "a.fk",
        "ab",
        caps(r#"{"textDocumentSync": {"change": 2, "save": {"includeText": true}}}"#),
    );
    l.f.do_(Action::Write { path: None });
    let out = l.tick();
    assert_eq!(methods(&out), ["textDocument/didSave"]);
    assert_eq!(params(&out, "textDocument/didSave")["text"], "ab");
}

#[test]
fn closing_the_space_closes_documents() {
    let mut l = lfx("");
    l.running("a.fk", "ab", caps(INCREMENTAL));
    l.f.do_(Action::CloseSpace { force: true });
    let out = l.tick();
    assert_eq!(methods(&out), ["textDocument/didClose"]);
}

#[test]
fn renaming_reopens_under_the_new_uri() {
    let mut l = lfx("");
    l.running("a.fk", "ab", caps(INCREMENTAL));
    l.f.do_(Action::Write {
        path: Some(l.proj.join("b.fk")),
    });
    let out = l.tick();
    assert_eq!(
        methods(&out),
        ["textDocument/didClose", "textDocument/didOpen"]
    );
    assert!(
        params(&out, "textDocument/didOpen")["textDocument"]["uri"]
            .as_str()
            .unwrap()
            .ends_with("/b.fk")
    );
}

#[test]
fn server_requests_are_answered() {
    let mut l = lfx("[lsp.fake.settings]\na = { b = 1 }\n");
    let (id, _) = l.running("a.fk", "x", caps(INCREMENTAL));
    l.input(
        id,
        Message::Request {
            id: Id::Num(9),
            method: "workspace/configuration".into(),
            params: json!({"items": [{"section": "a"}, {"section": "z"}, {}]}),
        },
    );
    l.input(
        id,
        Message::Request {
            id: Id::Str("s".into()),
            method: "made/up".into(),
            params: Value::Null,
        },
    );
    let out = l.f.s.take_lsp_outbox();
    assert_eq!(
        out[0].1,
        Message::reply(Id::Num(9), json!([{"b": 1}, null, {"a": {"b": 1}}]))
    );
    match &out[1].1 {
        Message::Response {
            id: Id::Str(s),
            result: Err(RpcError { code, .. }),
        } => assert_eq!((s.as_str(), *code), ("s", -32601)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn requests_before_initialize_are_answered_at_once() {
    let mut l = lfx("");
    l.open("a.fk", "x");
    l.tick();
    let id = l.spawns()[0].id;
    l.input(
        id,
        Message::Request {
            id: Id::Num(1),
            method: "window/workDoneProgress/create".into(),
            params: json!({"token": "t"}),
        },
    );
    let out = l.f.s.take_lsp_outbox();
    assert_eq!(out[0].1, Message::reply(Id::Num(1), Value::Null));
}

#[test]
fn show_message_errors_reach_the_window() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x", caps(INCREMENTAL));
    l.input(
        id,
        Message::notification(
            "window/showMessage",
            json!({"type": 1, "message": "boom\nmore"}),
        ),
    );
    assert_eq!(l.msg(), "lsp: fake: boom");
    assert!(l.f.message().unwrap().error);
    l.input(
        id,
        Message::notification(
            "window/showMessage",
            json!({"type": 3, "message": "indexed\n12 crates"}),
        ),
    );
    let t = &l.f.win().toasts[0];
    assert_eq!(
        (t.text.as_str(), t.title.as_deref()),
        ("indexed\n12 crates", Some("lsp: fake"))
    );
}

#[test]
fn an_exited_server_is_not_restarted_until_asked() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x", caps(INCREMENTAL));
    l.f.s.lsp_input(id, LspIn::Exited("signal 9".into()));
    assert_eq!(l.msg(), "lsp: fake exited (signal 9)");
    l.tick();
    assert!(l.spawns().is_empty());
    l.f.do_(Action::LspInfo);
    assert!(l.msg().starts_with("fake: failed ("), "{}", l.msg());
    l.f.do_(Action::LspRestart(None));
    l.tick();
    assert_eq!(l.spawns().len(), 1);
}

#[test]
fn stop_sends_shutdown_and_exit_and_stays_stopped() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x", caps(INCREMENTAL));
    l.f.do_(Action::LspStop(None));
    let out = l.f.s.take_lsp_outbox();
    assert_eq!(methods(&out), ["shutdown", "exit"]);
    assert_eq!(l.f.s.take_lsp_stops(), [id]);
    // Its exit is quiet, and it isn't started again.
    l.f.s.lsp_input(id, LspIn::Exited("0".into()));
    assert!(!l.msg().contains("exited"));
    l.tick();
    assert!(l.spawns().is_empty());
    l.f.do_(Action::LspRestart(Some("fake".into())));
    l.tick();
    assert_eq!(l.spawns().len(), 1);
}

#[test]
fn spawn_failures_show_only_for_user_servers() {
    let mut l = lfx("");
    l.open("a.fk", "x");
    l.tick();
    let id = l.spawns()[0].id;
    l.f.s
        .lsp_input(id, LspIn::SpawnFailed("No such file or directory".into()));
    assert_eq!(l.msg(), "lsp: fake: No such file or directory");

    // A built-in default (rust-analyzer for `.rs`) fails quietly.
    let mut l = lfx("");
    l.open("a.rs", "fn main() {}");
    l.tick();
    let s = l.spawns();
    assert_eq!(s[0].name, "rust-analyzer");
    l.f.s
        .lsp_input(s[0].id, LspIn::SpawnFailed("not found".into()));
    assert_eq!(l.msg(), "");
    l.tick();
    assert!(l.spawns().is_empty());
}

#[test]
fn shutdown_all_stops_every_client() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x", caps(INCREMENTAL));
    l.f.s.lsp_shutdown_all();
    assert_eq!(methods(&l.f.s.take_lsp_outbox()), ["shutdown", "exit"]);
    assert_eq!(l.f.s.take_lsp_stops(), [id]);
}

#[test]
fn reload_config_forgets_failures() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x", caps(INCREMENTAL));
    l.f.s.lsp_input(id, LspIn::Exited("1".into()));
    l.f.do_(Action::ReloadConfig);
    l.tick();
    assert_eq!(l.spawns().len(), 1);
}

fn publish(l: &mut L, id: ClientId, version: Option<i32>, diags: Value) {
    let uri = super::uri::path_to_uri(&l.proj.join("a.fk"));
    let mut p = json!({"uri": uri, "diagnostics": diags});
    if let Some(v) = version {
        p["version"] = json!(v);
    }
    l.input(
        id,
        Message::notification("textDocument/publishDiagnostics", p),
    );
}

fn diag(line: u32, c0: u32, c1: u32, msg: &str) -> Value {
    json!({
        "range": {"start": {"line": line, "character": c0}, "end": {"line": line, "character": c1}},
        "severity": 1, "message": msg, "source": "fk", "code": 42,
    })
}

#[test]
fn published_diagnostics_are_stored_in_chars() {
    let mut l = lfx("");
    // UTF-16: the emoji is two units, so "x" starts at character 2.
    let (id, b) = l.running("a.fk", "😀x\n", caps(INCREMENTAL));
    publish(&mut l, id, Some(0), json!([diag(0, 2, 3, "bad")]));
    let d = &l.f.s.buffer(b).unwrap().diagnostics();
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].range, 1..2);
    assert_eq!(d[0].code.as_deref(), Some("42"));
    // A new publish replaces the set; a stale version is dropped.
    publish(&mut l, id, Some(7), json!([]));
    assert_eq!(l.f.s.buffer(b).unwrap().diagnostics().len(), 1);
    publish(&mut l, id, None, json!([]));
    assert!(l.f.s.buffer(b).unwrap().diagnostics().is_empty());
}

#[test]
fn diagnostics_follow_edits_and_go_with_their_client() {
    let mut l = lfx("");
    let (id, b) = l.running("a.fk", "abc def\n", caps(INCREMENTAL));
    publish(&mut l, id, None, json!([diag(0, 4, 7, "x")]));
    l.f.do_(Action::EnterInsert(InsertPos::Before));
    l.f.do_(Action::InsertChar('_'));
    assert_eq!(l.f.s.buffer(b).unwrap().diagnostics()[0].range, 5..8);
    l.f.s.lsp_input(id, LspIn::Exited("1".into()));
    assert!(l.f.s.buffer(b).unwrap().diagnostics().is_empty());
}

#[test]
fn diagnostic_jumps_select_and_wrap() {
    use crate::core::diagnostic::DiagJump;
    use crate::core::selection::Range;
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "ab\ncd\nef\n", caps(INCREMENTAL));
    publish(
        &mut l,
        id,
        None,
        json!([diag(1, 0, 2, "one"), diag(2, 1, 2, "two")]),
    );
    l.f.do_(Action::GotoDiagnostic(DiagJump::Next));
    assert_eq!(l.f.sel().primary(), Range::new(3, 5));
    assert_eq!(l.msg(), "error: one (fk)");
    l.f.do_(Action::GotoDiagnostic(DiagJump::Next));
    assert_eq!(l.f.sel().primary(), Range::new(7, 8));
    l.f.do_(Action::GotoDiagnostic(DiagJump::Next));
    assert_eq!(l.f.sel().primary(), Range::new(3, 5));
    l.f.do_(Action::GotoDiagnostic(DiagJump::Last));
    assert_eq!(l.msg(), "error: two (fk)");
}

const GOTO_CAPS: &str =
    r#"{"textDocumentSync": 2, "definitionProvider": true, "typeDefinitionProvider": {}}"#;

/// The id of the last request `method` in `out`.
pub(crate) fn request_id(out: &[(ClientId, Message)], method: &str) -> Id {
    out.iter()
        .rev()
        .find_map(|(_, m)| match m {
            Message::Request { id, method: x, .. } if x == method => Some(id.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {method} in {:?}", methods(out)))
}

pub(crate) fn loc(uri: &str, line: u32, c0: u32, c1: u32) -> Value {
    json!({"uri": uri, "range": {"start": {"line": line, "character": c0}, "end": {"line": line, "character": c1}}})
}

#[test]
fn goto_in_the_same_file_selects_and_records_a_jump() {
    use crate::core::selection::Range;
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "fn foo\nfoo()\n", caps(GOTO_CAPS));
    l.f.set_sel(Range::new(7, 8));
    l.f.do_(Action::LspGoto(super::GotoKind::Definition));
    let out = l.f.s.take_lsp_outbox();
    let p = params(&out, "textDocument/definition");
    assert_eq!(p["position"], json!({"line": 1, "character": 0}));
    let rid = request_id(&out, "textDocument/definition");
    let uri = super::uri::path_to_uri(&l.proj.join("a.fk"));
    l.input(id, Message::reply(rid, json!([loc(&uri, 0, 3, 6)])));
    assert_eq!(l.f.sel().primary(), Range::new(3, 6));
    l.f.do_(Action::JumpBackward);
    assert_eq!(l.f.sel().primary(), Range::new(7, 8));
    l.f.do_(Action::JumpForward);
    assert_eq!(l.f.sel().primary(), Range::new(3, 6));
}

#[test]
fn goto_another_file_opens_it_and_ctrl_o_returns() {
    use crate::core::selection::Range;
    let mut l = lfx("");
    let (id, a) = l.running("a.fk", "use b\n", caps(GOTO_CAPS));
    std::fs::write(l.proj.join("b.fk"), "x\ny\n").unwrap();
    l.f.do_(Action::LspGoto(super::GotoKind::TypeDefinition));
    let out = l.f.s.take_lsp_outbox();
    let rid = request_id(&out, "textDocument/typeDefinition");
    let uri = super::uri::path_to_uri(&l.proj.join("b.fk"));
    // A LocationLink: the selection range wins over the full range.
    l.input(
        id,
        Message::reply(
            rid,
            json!([{
                "targetUri": uri,
                "targetRange": {"start": {"line": 0, "character": 0}, "end": {"line": 1, "character": 1}},
                "targetSelectionRange": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 1}},
            }, loc(&uri, 0, 0, 1)]),
        ),
    );
    let b = l.f.buffer_of(l.f.focus());
    assert_ne!(b, a);
    assert_eq!(l.f.sel().primary(), Range::new(2, 3));
    // Without the picker runtime, the first location and the error.
    assert!(l.msg().starts_with("lua: "), "{}", l.msg());
    assert!(l.f.s.buffers_iter().all(|b| b.items.is_none()));
    l.f.do_(Action::JumpBackward);
    assert_eq!(l.f.buffer_of(l.f.focus()), a);
}

#[test]
fn goto_without_result_or_support() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x\n", caps(GOTO_CAPS));
    l.f.do_(Action::LspGoto(super::GotoKind::Definition));
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/definition");
    l.input(id, Message::reply(rid, Value::Null));
    assert_eq!(l.msg(), "no definition found");
    let e = l.f.do_err(Action::LspGoto(super::GotoKind::Implementation));
    assert_eq!(e.to_string(), "no language server supports implementation");
    let e = l.f.do_err(Action::JumpBackward);
    assert_eq!(e.to_string(), "no older jump");
}

#[test]
fn goto_while_starting_says_so() {
    let mut l = lfx("");
    l.open("a.fk", "x");
    l.tick();
    let e = l.f.do_err(Action::LspGoto(super::GotoKind::Definition));
    assert_eq!(e.to_string(), "the language server is still starting");
}

#[test]
fn jumplists_follow_edits_and_splits() {
    use crate::core::layout::Axis;
    use crate::core::selection::Range;
    let mut l = lfx("");
    l.open("a.fk", "abcdef\n");
    l.f.set_sel(Range::new(4, 5));
    l.f.s.push_jump(l.f.w);
    l.f.set_sel(Range::new(0, 1));
    l.f.do_(Action::EnterInsert(InsertPos::Before));
    l.f.do_(Action::InsertChar('_'));
    l.f.do_(Action::ExitInsert);
    l.f.do_(Action::SplitPane(Axis::Row));
    l.f.do_(Action::JumpBackward);
    assert_eq!(l.f.sel().primary(), Range::new(5, 6));
}

fn hover(l: &mut L, id: ClientId, contents: Value) {
    l.f.do_(Action::Hover);
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/hover");
    l.input(id, Message::reply(rid, json!({ "contents": contents })));
}

#[test]
fn hover_shows_a_popup_that_any_key_closes() {
    use crate::core::key::{Key, KeyCode, Modifiers};
    use crate::core::selection::Range;
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "abc\n", caps(r#"{"hoverProvider": true}"#));
    hover(
        &mut l,
        id,
        json!({"kind": "markdown", "value": "```fk\nfn abc()\n```\n\nDocs."}),
    );
    let popup = l.f.win().popup.clone().expect("popup");
    assert_eq!(popup.lines, ["fn abc()", "", "Docs."]);
    // Esc only closes it.
    let esc = Key {
        code: KeyCode::Esc,
        mods: Modifiers::default(),
    };
    l.f.s.handle_key(l.f.w, esc);
    assert!(l.f.win().popup.is_none());
    // Another key closes it and still acts.
    hover(
        &mut l,
        id,
        json!(["one", {"language": "fk", "value": "two"}]),
    );
    assert_eq!(l.f.win().popup.as_ref().unwrap().lines, ["one", "", "two"]);
    l.f.s.handle_key(l.f.w, Key::char('l'));
    assert!(l.f.win().popup.is_none());
    assert_eq!(l.f.sel().primary(), Range::new(1, 2));
}

#[test]
fn stale_or_empty_hover_shows_nothing() {
    use crate::core::selection::Range;
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "abc\n", caps(r#"{"hoverProvider": true}"#));
    l.f.do_(Action::Hover);
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/hover");
    l.f.set_sel(Range::new(2, 3));
    l.input(id, Message::reply(rid, json!({"contents": "late"})));
    assert!(l.f.win().popup.is_none());
    hover(&mut l, id, json!({"kind": "plaintext", "value": ""}));
    assert!(l.f.win().popup.is_none());
    assert_eq!(l.msg(), "no hover information");
    l.f.do_(Action::Hover);
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/hover");
    l.input(id, Message::reply(rid, Value::Null));
    assert_eq!(l.msg(), "no hover information");
}

const FMT_CAPS: &str = r#"{"textDocumentSync": 2, "documentFormattingProvider": true}"#;

/// An edit replacing line 0's chars `c0..c1` with `text`.
pub(crate) fn edit(c0: u32, c1: u32, text: &str) -> Value {
    json!({"range": {"start": {"line": 0, "character": c0}, "end": {"line": 0, "character": c1}}, "newText": text})
}

pub(crate) fn on_disk(l: &L, rel: &str) -> String {
    std::fs::read_to_string(l.proj.join(rel)).unwrap()
}

#[test]
fn format_applies_edits_as_one_undo_step() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "a  =  1\n", caps(FMT_CAPS));
    l.f.do_(Action::Format);
    let out = l.f.s.take_lsp_outbox();
    assert_eq!(
        params(&out, "textDocument/formatting")["options"],
        json!({"tabSize": 4, "insertSpaces": true})
    );
    let rid = request_id(&out, "textDocument/formatting");
    l.input(
        id,
        Message::reply(rid, json!([edit(1, 3, " "), edit(4, 6, " ")])),
    );
    assert_eq!(l.f.text(), "a = 1\n");
    l.f.do_(Action::Undo);
    assert_eq!(l.f.text(), "a  =  1\n");
}

#[test]
fn format_of_a_changed_buffer_is_discarded() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "a  b\n", caps(FMT_CAPS));
    l.f.do_(Action::Format);
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/formatting");
    l.f.do_(Action::EnterInsert(InsertPos::Before));
    l.f.do_(Action::InsertChar('x'));
    l.input(id, Message::reply(rid, json!([edit(1, 3, " ")])));
    assert_eq!(l.f.text(), "xa  b\n");
    assert_eq!(l.msg(), "format: buffer changed, not applied");
}

#[test]
fn format_on_save_writes_the_formatted_text() {
    let mut l = lfx("format_on_save = true\n");
    let (id, _) = l.running("a.fk", "a  b\n", caps(FMT_CAPS));
    l.f.do_(Action::EnterInsert(InsertPos::Before));
    l.f.do_(Action::InsertChar('x'));
    l.f.do_(Action::ExitInsert);
    l.tick();
    l.f.do_(Action::Write { path: None });
    assert_eq!(on_disk(&l, "a.fk"), "a  b\n");
    assert_eq!(l.msg(), "formatting…");
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/formatting");
    l.input(id, Message::reply(rid, json!([edit(2, 4, " ")])));
    assert_eq!(on_disk(&l, "a.fk"), "xa b\n");
    assert!(l.msg().starts_with("written"), "{}", l.msg());
}

#[test]
fn format_on_save_then_close_for_wq() {
    use crate::core::layout::Axis;
    let mut l = lfx("format_on_save = true\n");
    let (id, _) = l.running("a.fk", "a  b\n", caps(FMT_CAPS));
    l.f.do_(Action::SplitPane(Axis::Row));
    let panes = l.f.win().layout.panes().len();
    l.f.do_(Action::WriteQuit { force: false });
    assert_eq!(l.f.win().layout.panes().len(), panes);
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/formatting");
    l.input(id, Message::reply(rid, json!([edit(1, 3, " ")])));
    assert_eq!(on_disk(&l, "a.fk"), "a b\n");
    assert_eq!(l.f.win().layout.panes().len(), panes - 1);
}

#[test]
fn a_second_save_writes_at_once() {
    let mut l = lfx("format_on_save = true\n");
    let (id, _) = l.running("a.fk", "a  b\n", caps(FMT_CAPS));
    l.f.do_(Action::SelectAll);
    l.f.do_(Action::Delete);
    l.f.do_(Action::Write { path: None });
    assert_eq!(on_disk(&l, "a.fk"), "a  b\n");
    l.f.do_(Action::Write { path: None });
    assert_eq!(on_disk(&l, "a.fk"), "");
    // The late reply no longer writes (or applies: the text is stale).
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/formatting");
    l.input(id, Message::reply(rid, json!([])));
    assert_eq!(on_disk(&l, "a.fk"), "");
}

#[test]
fn format_errors_and_exits_still_write() {
    let mut l = lfx("format_on_save = true\n");
    let (id, _) = l.running("a.fk", "ab\n", caps(FMT_CAPS));
    l.f.do_(Action::SelectAll);
    l.f.do_(Action::Delete);
    l.tick();
    l.f.do_(Action::Write { path: None });
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/formatting");
    l.input(
        id,
        Message::Response {
            id: rid,
            result: Err(RpcError {
                code: -32603,
                message: "no formatter".into(),
            }),
        },
    );
    assert_eq!(on_disk(&l, "a.fk"), "");
    assert!(
        l.msg().contains("lsp: fake: format: no formatter"),
        "{}",
        l.msg()
    );

    l.f.do_(Action::Paste { before: false });
    l.tick();
    l.f.do_(Action::Write { path: None });
    assert_eq!(on_disk(&l, "a.fk"), "");
    l.f.s.lsp_input(id, LspIn::Exited("9".into()));
    assert_eq!(on_disk(&l, "a.fk"), "ab\n");
}

#[test]
fn without_format_on_save_writes_happen_at_once() {
    let mut l = lfx("");
    l.running("a.fk", "a  b\n", caps(FMT_CAPS));
    l.f.do_(Action::SelectAll);
    l.f.do_(Action::Delete);
    l.f.do_(Action::Write { path: None });
    assert_eq!(on_disk(&l, "a.fk"), "");
    assert!(
        l.f.s
            .take_lsp_outbox()
            .iter()
            .all(|(_, m)| !matches!(m, Message::Request { .. }))
    );
}

pub(crate) fn uri_of(l: &L, rel: &str) -> String {
    super::uri::path_to_uri(&l.proj.join(rel))
}

/// Sends `workspace/applyEdit` and returns the reply's result.
fn apply_edit(l: &mut L, id: ClientId, edit: Value) -> Value {
    l.f.s.take_lsp_outbox();
    l.input(
        id,
        Message::Request {
            id: Id::Num(77),
            method: "workspace/applyEdit".into(),
            params: json!({ "edit": edit }),
        },
    );
    let out = l.f.s.take_lsp_outbox();
    match &out.last().expect("reply").1 {
        Message::Response { result: Ok(v), .. } => v.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn workspace_edits_reach_open_and_unopened_files() {
    let mut l = lfx("");
    let (id, a) = l.running("a.fk", "one\n", caps(INCREMENTAL));
    std::fs::write(l.proj.join("b.fk"), "two\n").unwrap();
    let (ua, ub) = (uri_of(&l, "a.fk"), uri_of(&l, "b.fk"));
    let r = apply_edit(
        &mut l,
        id,
        json!({"changes": { ua: [edit(0, 3, "ONE")], ub: [edit(0, 0, "2:")] }}),
    );
    assert_eq!(r, json!({"applied": true}));
    assert_eq!(l.f.s.buffer(a).unwrap().text.to_string(), "ONE\n");
    let b =
        l.f.s
            .buffers_iter()
            .find(|b| b.path.as_deref() == Some(&l.proj.join("b.fk")))
            .unwrap();
    assert_eq!(b.text.to_string(), "2:two\n");
    assert!(b.modified());
    // It joined the space, so closing the space would ask first.
    let space = l.f.win().space;
    assert!(l.f.s.space(space).unwrap().buffers.contains(&b.id));
    // And `:wa` saves both.
    l.f.do_(Action::WriteAll);
    assert_eq!(l.msg(), "wrote 2 buffer(s)");
    assert_eq!(on_disk(&l, "b.fk"), "2:two\n");
    assert_eq!(on_disk(&l, "a.fk"), "ONE\n");
}

#[test]
fn document_changes_check_versions_and_fail_whole() {
    let mut l = lfx("");
    let (id, a) = l.running("a.fk", "abc\n", caps(INCREMENTAL));
    let ua = uri_of(&l, "a.fk");
    let doc = |v: i64, e: Value| json!({"textDocument": {"uri": ua, "version": v}, "edits": [e]});
    // Two edits to one document apply in turn.
    let r = apply_edit(
        &mut l,
        id,
        json!({"documentChanges": [doc(0, edit(0, 1, "X")), doc(0, edit(1, 1, "Y"))]}),
    );
    assert_eq!(r["applied"], true);
    assert_eq!(l.f.s.buffer(a).unwrap().text.to_string(), "XYbc\n");
    l.tick();
    let stale = apply_edit(
        &mut l,
        id,
        json!({"documentChanges": [doc(0, edit(0, 1, "Z"))]}),
    );
    assert_eq!(stale["applied"], false);
    assert!(
        stale["failureReason"]
            .as_str()
            .unwrap()
            .contains("changed since")
    );
    let uc = uri_of(&l, "c.fk");
    let ops = apply_edit(
        &mut l,
        id,
        json!({"documentChanges": [doc(1, edit(0, 1, "Z")), {"kind": "create", "uri": uc}]}),
    );
    assert_eq!(ops["applied"], false);
    let overlap = apply_edit(
        &mut l,
        id,
        json!({"changes": { ua.clone(): [edit(0, 2, ""), edit(1, 3, "")] }}),
    );
    assert_eq!(overlap["applied"], false);
    assert_eq!(l.f.s.buffer(a).unwrap().text.to_string(), "XYbc\n");
}

#[test]
fn format_on_save_to_another_path_formats_then_writes_there() {
    let mut l = lfx("format_on_save = true\n");
    let (id, _) = l.running("a.fk", "a  b\n", caps(FMT_CAPS));
    l.f.do_(Action::Write {
        path: Some(l.proj.join("b.txt")),
    });
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/formatting");
    l.input(id, Message::reply(rid, json!([edit(1, 3, " ")])));
    assert_eq!(on_disk(&l, "b.txt"), "a b\n");
    // Now a .txt buffer: closed on the server at the next sync.
    assert_eq!(methods(&l.tick()), ["textDocument/didClose"]);
}

#[test]
fn equals_formats_the_selection() {
    use crate::core::selection::Range;
    let mut l = lfx("");
    let (id, _) = l.running(
        "a.fk",
        "x  =  1\ny  =  2\n",
        caps(r#"{"textDocumentSync": 2, "documentRangeFormattingProvider": true}"#),
    );
    l.f.set_sel(Range::new(8, 15));
    l.f.do_(Action::FormatSelections);
    let out = l.f.s.take_lsp_outbox();
    assert_eq!(
        params(&out, "textDocument/rangeFormatting")["range"],
        json!({"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 7}})
    );
    let rid = request_id(&out, "textDocument/rangeFormatting");
    l.input(
        id,
        Message::reply(
            rid,
            json!([{"range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 7}}, "newText": "y = 2"}]),
        ),
    );
    assert_eq!(l.f.text(), "x  =  1\ny = 2\n");
    let focus = l.f.focus();
    l.f.s.pane_mut(focus).unwrap().selection =
        crate::core::selection::Selection::new(vec![Range::new(0, 1), Range::new(8, 9)], 0);
    let e = l.f.do_err(Action::FormatSelections);
    assert_eq!(e.to_string(), "format: one selection only");
    let e = l.f.do_err(Action::Format);
    assert_eq!(e.to_string(), "no language server supports formatting");
}

#[test]
fn lsp_info_shows_work_in_progress() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x", caps(INCREMENTAL));
    l.input(
        id,
        Message::notification(
            "$/progress",
            json!({"token": 1, "value": {"kind": "begin", "title": "Indexing", "percentage": 40}}),
        ),
    );
    assert_eq!(l.f.s.lsp_progress(l.f.w), ["Indexing (40%)  fake"]);
    let fr = crate::render::render_window(&l.f.s, l.f.w);
    let area = l.f.s.window_area(l.f.w);
    let row: String = (0..fr.grid.width)
        .map(|x| fr.grid.get(x, area.y + area.height - 1).symbol.clone())
        .collect();
    assert!(row.ends_with("Indexing (40%)  fake"), "{row}");
    l.f.do_(Action::LspInfo);
    assert!(
        l.msg().starts_with("fake: running, Indexing (40%) ("),
        "{}",
        l.msg()
    );
}

#[test]
fn transient_buffers_get_no_language_server() {
    let mut l = lfx("");
    let p = l.proj.join("t.fk");
    std::fs::create_dir_all(&l.proj).unwrap();
    std::fs::write(&p, "x").unwrap();
    let b = l.f.s.load_buffer(&p, None).unwrap();
    l.f.s.buffer_mut(b).unwrap().transient = true;
    assert!(l.tick().is_empty());
    assert!(l.spawns().is_empty());
    // Shown for real, it opens with a server.
    l.f.s.show_buffer(l.f.w, b);
    assert_eq!(methods(&l.tick()), ["initialize"]);
}

#[test]
fn write_raw_skips_format_on_save() {
    let mut l = lfx("format_on_save = true\n");
    l.running("a.fk", "a  b\n", caps(FMT_CAPS));
    l.f.do_(Action::EnterInsert(InsertPos::Before));
    l.f.do_(Action::InsertChar('x'));
    l.f.do_(Action::ExitInsert);
    l.tick();
    l.f.do_(Action::WriteRaw { path: None });
    assert_eq!(on_disk(&l, "a.fk"), "xa  b\n");
    assert!(l.msg().starts_with("written"), "{}", l.msg());
    assert!(methods(&l.f.s.take_lsp_outbox()).is_empty());
}

/// Backdates every unanswered request of `id` by `by`, as if that much
/// time had passed since it went out.
fn age_requests(l: &mut L, id: ClientId, by: std::time::Duration) {
    let c = l.f.s.lsp.clients.get_mut(&id).unwrap();
    for (_, at) in c.pending.values_mut() {
        *at -= by;
    }
    for d in l.f.s.lsp.deco.values_mut() {
        for r in [&mut d.semantic, &mut d.inlay] {
            if let Some(at) = r.inflight.as_mut() {
                *at -= by;
            }
        }
    }
}

#[test]
fn unanswered_requests_expire() {
    use super::decorate::REQUEST_TTL;
    let mut l = lfx("");
    let sem = r#"{"textDocumentSync": 2, "semanticTokensProvider": {"full": true,
        "legend": {"tokenTypes": [], "tokenModifiers": []}}}"#;
    let (id, _) = l.running("a.fk", "x\n", caps(sem));
    let pending = |l: &L| l.f.s.lsp.clients[&id].pending.len();
    assert_eq!(pending(&l), 1);
    // Still waiting: no second request.
    assert!(!methods(&l.tick()).contains(&"textDocument/semanticTokens/full".into()));
    // Past the TTL the buffer is asked about again.
    age_requests(&mut l, id, REQUEST_TTL);
    let out = l.tick();
    assert_eq!(methods(&out), ["textDocument/semanticTokens/full"]);
    assert_eq!(pending(&l), 2);
    // Past twice the TTL the first is cancelled and forgotten (and the
    // second, past the TTL itself, is followed by a third).
    age_requests(&mut l, id, REQUEST_TTL);
    let out = l.tick();
    assert_eq!(
        methods(&out),
        ["$/cancelRequest", "textDocument/semanticTokens/full"]
    );
    assert_eq!(params(&out, "$/cancelRequest")["id"], 2);
    let mut ids: Vec<i64> = l.f.s.lsp.clients[&id].pending.keys().copied().collect();
    ids.sort();
    assert_eq!(ids, [3, 4]);
}

#[test]
fn an_unanswered_format_on_save_still_writes() {
    let mut l = lfx("format_on_save = true\n");
    let (id, _) = l.running("a.fk", "a  b\n", caps(FMT_CAPS));
    l.f.do_(Action::SelectAll);
    l.f.do_(Action::Delete);
    l.f.do_(Action::Write { path: None });
    assert_eq!(on_disk(&l, "a.fk"), "a  b\n");
    age_requests(&mut l, id, 2 * super::decorate::REQUEST_TTL);
    l.tick();
    assert_eq!(on_disk(&l, "a.fk"), "");
    assert!(l.msg().contains("request timed out"), "{}", l.msg());
}
