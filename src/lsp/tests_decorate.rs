//! Plan 12: semantic tokens, inlay hints and reference highlights.

use serde_json::json;

use super::decorate::{NS_INLAY, NS_REFERENCES, NS_SEMANTIC};
use super::jsonrpc::Message;
use super::tests::{L, caps, lfx, methods, request_id};

use crate::core::action::Action;
use crate::core::extmark::Extmark;
use crate::core::ids::BufferId;
use crate::core::selection::Range;

const CAPS: &str = r#"{"textDocumentSync": 2,
    "semanticTokensProvider": {"full": true, "legend": {
        "tokenTypes": ["function", "variable"], "tokenModifiers": ["readonly"]}},
    "inlayHintProvider": true,
    "documentHighlightProvider": true}"#;

/// `L::running` without draining: the outbox after initialization.
fn start(l: &mut L, body: &str) -> (super::ClientId, BufferId, Vec<(super::ClientId, Message)>) {
    let b = l.open("a.fk", body);
    l.tick();
    let id = l.spawns()[0].id;
    l.initialize(id, caps(CAPS));
    let out = l.tick();
    (id, b, out)
}

fn marks(l: &mut L, b: BufferId, ns: &str) -> Vec<Extmark> {
    let ns = l.f.s.namespace_id(ns);
    l.f.s
        .buffer(b)
        .unwrap()
        .extmarks
        .all()
        .iter()
        .filter(|m| m.ns == ns)
        .cloned()
        .collect()
}

#[test]
fn semantic_tokens_become_styled_marks() {
    let mut l = lfx(
        "[highlight.\"@lsp.type.function\"]\nfg = \"red\"\n[highlight.\"@lsp.typemod.variable.readonly\"]\nbold = true\n",
    );
    let (id, b, out) = start(&mut l, "fn foo(x)\n");
    assert!(methods(&out).contains(&"textDocument/semanticTokens/full".to_string()));
    let rid = request_id(&out, "textDocument/semanticTokens/full");
    // foo: function; x: readonly variable; nothing styles a plain variable.
    l.input(
        id,
        Message::reply(rid, json!({"data": [0, 3, 3, 0, 0, 0, 4, 1, 1, 1]})),
    );
    let m = marks(&mut l, b, NS_SEMANTIC);
    let got: Vec<(usize, usize, &str)> = m
        .iter()
        .map(|m| (m.start, m.end, m.hl.as_deref().unwrap()))
        .collect();
    assert_eq!(
        got,
        [
            (3, 6, "@lsp.type.function.fakelang"),
            (7, 8, "@lsp.typemod.variable.readonly.fakelang")
        ]
    );
    // Asked again only once the text changes.
    assert!(!methods(&l.tick()).contains(&"textDocument/semanticTokens/full".to_string()));
}

#[test]
fn inlay_hints_show_inline_and_hide_while_inserting() {
    let mut l = lfx("[options]\ninlay_hints = true\n");
    let (id, b, out) = start(&mut l, "let x = 1\n");
    let rid = request_id(&out, "textDocument/inlayHint");
    l.input(
        id,
        Message::reply(rid, json!([{"position": {"line": 0, "character": 5}, "label": ": i32", "paddingLeft": false}])),
    );
    let m = marks(&mut l, b, NS_INLAY);
    assert_eq!((m[0].start, m[0].virt_text[0].0.as_str()), (5, ": i32"));
    l.f.do_(Action::EnterInsert(crate::core::action::InsertPos::Before));
    l.tick();
    assert!(marks(&mut l, b, NS_INLAY).is_empty());
}

#[test]
fn references_follow_the_cursor_and_jump() {
    let mut l = lfx("");
    let (id, b, out) = start(&mut l, "ab x ab ab\n");
    let rid = request_id(&out, "textDocument/documentHighlight");
    let r = |s: u32, kind: u32| json!({"range": {"start": {"line": 0, "character": s}, "end": {"line": 0, "character": s + 2}}, "kind": kind});
    l.input(id, Message::reply(rid, json!([r(0, 1), r(5, 3), r(8, 2)])));
    let m = marks(&mut l, b, NS_REFERENCES);
    let groups: Vec<&str> = m.iter().map(|m| m.hl.as_deref().unwrap()).collect();
    assert_eq!(
        groups,
        ["LspReferenceText", "LspReferenceWrite", "LspReferenceRead"]
    );
    // Moving within a highlighted reference asks nothing.
    l.f.set_sel(Range::point(1, 11));
    assert!(l.tick().is_empty());
    l.f.do_(Action::GotoReference(true));
    assert_eq!(l.f.sel().primary().cursor(), 5);
    l.f.do_(Action::GotoReference(false));
    assert_eq!(l.f.sel().primary().cursor(), 0);
    l.f.do_(Action::GotoReference(false));
    assert_eq!(l.f.sel().primary().cursor(), 8);
    // In Extend mode, jumping between references extends the selection.
    l.f.set_sel(Range::point(0, 11));
    l.f.do_(Action::ToggleExtend);
    l.f.do_(Action::GotoReference(true));
    assert_eq!(l.f.sel().primary(), Range::new(0, 6));
    l.f.do_(Action::GotoReference(true));
    assert_eq!(l.f.sel().primary(), Range::new(0, 9));
    l.f.do_(Action::GotoReference(false));
    assert_eq!(l.f.sel().primary(), Range::new(0, 6));
    l.f.do_(Action::ToggleExtend);
    // Leaving them clears them and asks again.
    l.f.set_sel(Range::point(3, 11));
    assert!(methods(&l.tick()).contains(&"textDocument/documentHighlight".to_string()));
    assert!(marks(&mut l, b, NS_REFERENCES).is_empty());
}

#[test]
fn move_tells_servers_and_applies_their_edits() {
    let mut l = lfx("");
    let caps_s = r#"{"textDocumentSync": 2, "workspace": {"fileOperations": {
        "willRename": {"filters": []}, "didRename": {"filters": []}}}}"#;
    let (id, b) = l.running("a.fk", "use a\n", caps(caps_s));
    l.f.do_(Action::MoveFile("sub/b.fk".into()));
    let to = l.f.root().join("sub/b.fk");
    assert!(to.exists());
    assert!(!l.proj.join("a.fk").exists());
    assert_eq!(l.f.s.buffer(b).unwrap().path.as_deref(), Some(to.as_path()));
    let out = l.f.s.take_lsp_outbox();
    assert_eq!(
        methods(&out),
        ["workspace/willRenameFiles", "workspace/didRenameFiles"]
    );
    let rid = request_id(&out, "workspace/willRenameFiles");
    // The edit names the old URI; it lands in the moved buffer.
    let old = super::uri::path_to_uri(&l.proj.join("a.fk"));
    let e = json!({"changes": {old: [{"range": {"start": {"line": 0, "character": 4},
        "end": {"line": 0, "character": 5}}, "newText": "b"}]}});
    l.input(id, Message::reply(rid, e));
    assert_eq!(l.f.s.buffer(b).unwrap().text.to_string(), "use b\n");
    let out = l.tick();
    assert_eq!(
        methods(&out)[..2],
        ["textDocument/didClose", "textDocument/didOpen"]
    );
}

#[test]
fn cursor_line_diagnostics_show_below_it() {
    let mut l = lfx("[options]\ndiagnostic_lines = true\n");
    let (_, b) = l.running("a.fk", "aa\nbb\n", caps(CAPS));
    let d = |start, msg: &str, severity| crate::core::diagnostic::Diagnostic {
        range: start..start + 1,
        severity,
        message: msg.into(),
        source: None,
        code: None,
        client: super::ClientId(1),
    };
    use crate::core::diagnostic::Severity::{Error, Warn};
    *l.f.s.buffer_mut(b).unwrap().diagnostics_mut() = vec![
        d(0, "w", Warn),
        d(1, "e\nmore", Error),
        d(3, "other", Error),
    ];
    l.tick();
    let m = marks(&mut l, b, super::decorate::NS_DIAGNOSTIC_LINES);
    let rows: Vec<&str> = m[0].virt_lines.iter().map(|r| r[0].0.as_str()).collect();
    assert_eq!(rows, ["  ● e", "    more", "  ● w"]);
    let lines = crate::render::render_window(&l.f.s, l.f.w).grid.lines();
    let at = lines.iter().position(|r| r.contains("● e")).expect("drawn");
    assert!(
        lines[at - 1].contains("aa") && lines[at + 3].contains("bb"),
        "{lines:?}"
    );
    l.f.set_sel(Range::point(3, 6));
    l.tick();
    let m = marks(&mut l, b, super::decorate::NS_DIAGNOSTIC_LINES);
    assert_eq!((m.len(), m[0].start), (1, 3));
}

#[test]
fn alt_k_asks_for_signature_help_then_hides_it() {
    let mut l = lfx("");
    let c = r#"{"textDocumentSync": 2, "signatureHelpProvider": {"triggerCharacters": ["("]}}"#;
    let (id, _) = l.running("a.fk", "f(x)\n", caps(c));
    l.f.do_(Action::EnterInsert(crate::core::action::InsertPos::Before));
    l.f.do_(Action::ToggleSignature);
    let out = l.f.s.take_lsp_outbox();
    let rid = request_id(&out, "textDocument/signatureHelp");
    assert_eq!(
        super::tests::params(&out, "textDocument/signatureHelp")["context"]["triggerKind"],
        1
    );
    l.input(
        id,
        Message::reply(rid, json!({"signatures": [{"label": "f(x)"}]})),
    );
    assert!(l.f.win().signature.is_some());
    l.f.do_(Action::ToggleSignature);
    assert!(l.f.win().signature.is_none());
}

#[test]
fn off_thread_decoded_reply_swaps_marks_and_drops_stale() {
    let mut l = lfx("[highlight.\"@lsp.type.keyword\"]\nfg = \"red\"\n");
    let c = r#"{
        "textDocumentSync": 2,
        "semanticTokensProvider": {
            "full": true,
            "legend": { "tokenTypes": ["keyword"], "tokenModifiers": [] }
        },
        "inlayHintProvider": true
    }"#;
    let (id, b) = l.running("a.fk", "let x = 1\n", caps(c));
    l.f.do_(Action::SetOption {
        name: "inlay_hints".into(),
        value: "true".into(),
    });
    l.f.s.update_lsp();
    let regs = l.f.s.take_lsp_decoders();
    let _out = l.f.s.take_lsp_outbox();
    assert_eq!(regs.len(), 2);

    // Decode on a background thread style via decode_job -> apply via LspIn::Decoded.
    for (cid, req_id, job) in regs {
        let payload = match &job {
            super::decorate::DecodeJob::SemanticTokens { .. } => {
                json!({ "data": [0, 0, 3, 0, 0] })
            }
            super::decorate::DecodeJob::InlayHints { .. } => {
                json!([{ "position": { "line": 0, "character": 5 }, "label": ": int" }])
            }
        };
        let decoded = super::decorate::decode_job(&job, &payload);
        l.f.s.lsp_input(
            cid,
            super::LspIn::Decoded {
                req_id,
                result: decoded,
            },
        );
    }

    let sem = marks(&mut l, b, super::decorate::NS_SEMANTIC);
    assert_eq!(sem.len(), 1);
    assert_eq!(sem[0].hl.as_deref(), Some("@lsp.type.keyword.fakelang"));
    let inl = marks(&mut l, b, super::decorate::NS_INLAY);
    assert_eq!(inl.len(), 1);

    // Edit to request a fresh round, then edit again before reply so the reply is stale.
    let len0 = l.f.s.buffer(b).unwrap().text.len_chars();
    l.f.s.edit_buffer(
        b,
        crate::core::changeset::ChangeSet::from_changes(len0, [(0, 0, Some(" ".into()))]),
    );
    l.f.s.update_lsp();
    let regs2 = l.f.s.take_lsp_decoders();
    let _out2 = l.f.s.take_lsp_outbox();
    let (cid2, rid2, job2) = regs2
        .into_iter()
        .find(|(_, _, j)| matches!(j, super::decorate::DecodeJob::SemanticTokens { .. }))
        .unwrap();
    let len = l.f.s.buffer(b).unwrap().text.len_chars();
    l.f.s.edit_buffer(
        b,
        crate::core::changeset::ChangeSet::from_changes(len, [(0, 0, Some("z".into()))]),
    );
    let decoded2 = super::decorate::decode_job(&job2, &json!({ "data": [0, 0, 1, 0, 0] }));
    l.f.s.lsp_input(
        cid2,
        super::LspIn::Decoded {
            req_id: rid2,
            result: decoded2,
        },
    );
    // Still holds previous mark shifted by both edits (start == 2), not the stale decoded [0, 1).
    assert_eq!(marks(&mut l, b, super::decorate::NS_SEMANTIC)[0].start, 2);

    // Highlight rebuild resets `semantic.version` so semantic tokens re-request cleanly.
    l.f.do_(Action::ReloadConfig);
    l.f.s.update_lsp();
    assert!(!l.f.s.take_lsp_decoders().is_empty());
    let _ = id;
}
