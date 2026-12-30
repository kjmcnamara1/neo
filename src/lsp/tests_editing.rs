//! Plan 6b: completion, signature help, rename, code actions and
//! references, driven through keys where the feature hooks into input.

use serde_json::{Value, json};

use super::ClientId;
use super::jsonrpc::Message;
use super::tests::{L, caps, edit, lfx, methods, on_disk, params, request_id, uri_of};
use crate::core::action::Action;
use crate::core::key::{Key, KeyCode, Modifiers};
use crate::core::menu::MenuSource;
use crate::core::mode::Mode;
use crate::core::selection::Range;

const COMPLETE_CAPS: &str = r#"{"textDocumentSync": 2,
    "completionProvider": {"triggerCharacters": ["."]},
    "signatureHelpProvider": {"triggerCharacters": ["("], "retriggerCharacters": [","]}}"#;

fn key(l: &mut L, k: Key) {
    l.f.s.handle_key(l.f.w, k);
}

fn code(c: KeyCode) -> Key {
    Key {
        code: c,
        mods: Modifiers::default(),
    }
}

fn typed(l: &mut L, s: &str) {
    for c in s.chars() {
        key(l, Key::char(c));
    }
}

fn out(l: &mut L) -> Vec<(ClientId, Message)> {
    l.f.s.take_lsp_outbox()
}

fn reply(l: &mut L, id: ClientId, msgs: &[(ClientId, Message)], method: &str, v: Value) {
    let rid = request_id(msgs, method);
    l.input(id, Message::reply(rid, v));
}

fn labels(l: &L) -> Vec<String> {
    l.f.win()
        .menu
        .as_ref()
        .map(|m| m.items.iter().map(|i| i.label.clone()).collect())
        .unwrap_or_default()
}

fn items(labels: &[&str]) -> Value {
    Value::Array(labels.iter().map(|l| json!({"label": l})).collect())
}

/// A running `fake` with `body` open, in Insert mode at the end of line 0.
fn completing(body: &str) -> (L, ClientId) {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", body, caps(COMPLETE_CAPS));
    typed(&mut l, "A");
    assert_eq!(l.f.mode(), Mode::Insert);
    out(&mut l);
    (l, id)
}

#[test]
fn triggers_ask_for_completions() {
    let (mut l, _) = completing("\n");
    typed(&mut l, "a");
    assert!(!methods(&out(&mut l)).contains(&"textDocument/completion".to_string()));
    typed(&mut l, "b");
    let o = out(&mut l);
    assert_eq!(
        params(&o, "textDocument/completion")["context"],
        json!({"triggerKind": 1})
    );
    typed(&mut l, ".");
    let o = out(&mut l);
    assert_eq!(
        params(&o, "textDocument/completion")["context"],
        json!({"triggerKind": 2, "triggerCharacter": "."})
    );
    key(&mut l, Key::ctrl('x'));
    assert!(methods(&out(&mut l)).contains(&"textDocument/completion".to_string()));
}

#[test]
fn replies_open_a_filtered_menu_that_typing_refines() {
    let (mut l, id) = completing(" \n");
    typed(&mut l, "fo");
    let o = out(&mut l);
    // One more char typed before the reply: it is filtered by "foo".
    typed(&mut l, "o");
    out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/completion",
        items(&["foobar", "fox", "xfooy", "bar"]),
    );
    assert_eq!(labels(&l), ["foobar", "xfooy"]);
    assert_eq!(l.f.win().menu.as_ref().unwrap().selected, None);
    typed(&mut l, "b");
    assert_eq!(labels(&l), ["foobar"]);
    // Backspace widens it again; past the word start it closes.
    key(&mut l, code(KeyCode::Backspace));
    assert_eq!(labels(&l), ["foobar", "xfooy"]);
    for _ in 0..3 {
        key(&mut l, code(KeyCode::Backspace));
    }
    assert!(l.f.win().menu.is_some());
    key(&mut l, code(KeyCode::Backspace));
    assert!(l.f.win().menu.is_none());
}

#[test]
fn incomplete_lists_ask_again_and_other_chars_close() {
    let (mut l, id) = completing("\n");
    typed(&mut l, "ab");
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/completion",
        json!({"isIncomplete": true, "items": [{"label": "abc"}, {"label": "abd"}]}),
    );
    typed(&mut l, "c");
    let o = out(&mut l);
    assert_eq!(
        params(&o, "textDocument/completion")["context"],
        json!({"triggerKind": 3})
    );
    assert_eq!(labels(&l), ["abc"]);
    typed(&mut l, " ");
    assert!(l.f.win().menu.is_none());
}

#[test]
fn accept_replaces_the_typed_word_with_a_text_edit() {
    let (mut l, id) = completing("\n");
    typed(&mut l, "pr");
    let o = out(&mut l);
    typed(&mut l, "i");
    reply(
        &mut l,
        id,
        &o,
        "textDocument/completion",
        json!([{"label": "println!", "textEdit": {
            "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 2}},
            "newText": "println!"}}]),
    );
    key(&mut l, code(KeyCode::Tab));
    assert_eq!(l.f.win().menu.as_ref().unwrap().selected, Some(0));
    key(&mut l, code(KeyCode::Enter));
    assert_eq!(l.f.text(), "println!\n");
    assert!(l.f.win().menu.is_none());
    assert_eq!(l.f.sel().primary().head, 8);
    // Still one insert session: one undo removes all of it.
    key(&mut l, code(KeyCode::Esc));
    l.f.do_(Action::Undo);
    assert_eq!(l.f.text(), "\n");
}

#[test]
fn accept_at_every_cursor_with_insert_text() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "a\nb\n", caps(COMPLETE_CAPS));
    l.f.do_(Action::CopySelectionBelow);
    typed(&mut l, "ilo");
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/completion",
        json!([{"label": "long", "insertText": "longer"}]),
    );
    key(&mut l, Key::ctrl('n'));
    key(&mut l, Key::ctrl('y'));
    assert_eq!(l.f.text(), "longera\nlongerb\n");
}

#[test]
fn additional_edits_join_the_same_undo_step() {
    let (mut l, id) = completing("\nfn main() {}\n");
    typed(&mut l, "Ha");
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/completion",
        json!([{"label": "HashMap", "additionalTextEdits": [{
            "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 0}},
            "newText": "use std::HashMap;\n"}]}]),
    );
    key(&mut l, code(KeyCode::Down));
    key(&mut l, code(KeyCode::Enter));
    assert_eq!(l.f.text(), "HashMap\nuse std::HashMap;\nfn main() {}\n");
    key(&mut l, code(KeyCode::Esc));
    l.f.do_(Action::Undo);
    assert_eq!(l.f.text(), "\nfn main() {}\n");
}

#[test]
fn snippets_are_inserted_as_plain_text() {
    let (mut l, id) = completing("\n");
    typed(&mut l, "ve");
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/completion",
        json!([{"label": "vec!", "insertTextFormat": 2, "insertText": "vec![${1:x}$0]"}]),
    );
    key(&mut l, code(KeyCode::Tab));
    key(&mut l, code(KeyCode::Enter));
    assert_eq!(l.f.text(), "vec![x]\n");
    assert_eq!(l.f.sel().primary().head, 6);
}

#[test]
fn enter_without_a_selection_and_esc_pass_through() {
    let (mut l, id) = completing("\n");
    typed(&mut l, "ab");
    let o = out(&mut l);
    reply(&mut l, id, &o, "textDocument/completion", items(&["abc"]));
    key(&mut l, code(KeyCode::Enter));
    assert!(l.f.win().menu.is_none());
    assert_eq!(l.f.text(), "ab\n\n");
    typed(&mut l, "ab");
    let o = out(&mut l);
    reply(&mut l, id, &o, "textDocument/completion", items(&["abc"]));
    assert!(l.f.win().menu.is_some());
    key(&mut l, code(KeyCode::Esc));
    assert!(l.f.win().menu.is_none());
    assert_eq!(l.f.mode(), Mode::Normal);
}

#[test]
fn stale_completion_replies_are_dropped() {
    let (mut l, id) = completing("\n");
    typed(&mut l, "ab");
    let o = out(&mut l);
    typed(&mut l, " cd");
    out(&mut l);
    reply(&mut l, id, &o, "textDocument/completion", items(&["abc"]));
    assert!(l.f.win().menu.is_none());
}

#[test]
fn signature_help_follows_typing() {
    let (mut l, id) = completing("\n");
    typed(&mut l, "f(");
    let o = out(&mut l);
    assert_eq!(
        params(&o, "textDocument/signatureHelp")["context"]["triggerCharacter"],
        "("
    );
    reply(
        &mut l,
        id,
        &o,
        "textDocument/signatureHelp",
        json!({"signatures": [{"label": "f(a, b)", "parameters": [{"label": "a"}, {"label": "b"}]}],
               "activeParameter": 0}),
    );
    let sig = l.f.win().signature.clone().expect("signature");
    assert_eq!(
        (sig.lines[0].as_str(), sig.emphasis),
        ("f(a, b)", Some((0, 2..3)))
    );
    // While open, any typing asks again; null closes.
    typed(&mut l, "x");
    let o = out(&mut l);
    assert_eq!(
        params(&o, "textDocument/signatureHelp")["context"]["isRetrigger"],
        true
    );
    reply(&mut l, id, &o, "textDocument/signatureHelp", Value::Null);
    assert!(l.f.win().signature.is_none());
    // Moving re-asks while it is open.
    typed(&mut l, "(");
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/signatureHelp",
        json!({"signatures": [{"label": "h()"}]}),
    );
    key(&mut l, code(KeyCode::Left));
    let o = out(&mut l);
    assert_eq!(methods(&o), ["textDocument/signatureHelp"]);
    // Esc closes it too.
    typed(&mut l, "(");
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/signatureHelp",
        json!({"signatures": [{"label": "g()"}]}),
    );
    assert!(l.f.win().signature.is_some());
    key(&mut l, code(KeyCode::Esc));
    assert!(l.f.win().signature.is_none());
}

const ACTION_CAPS: &str = r#"{"textDocumentSync": 2, "renameProvider": true,
    "codeActionProvider": {"resolveProvider": true}, "documentHighlightProvider": true}"#;

#[test]
fn rename_prompts_and_edits_every_file() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "foo bar\n", caps(ACTION_CAPS));
    std::fs::write(l.proj.join("b.fk"), "use foo\n").unwrap();
    l.f.do_(Action::RenamePrompt);
    let p = l.f.win().prompt.clone().expect("prompt");
    assert_eq!((p.line.as_str(), p.cursor), ("foo", 3));
    key(&mut l, code(KeyCode::Backspace));
    typed(&mut l, "x");
    // Live preview: the new name inline before the struck-out old one.
    l.tick();
    let top = l.f.s.window_area(l.f.w).y as usize;
    let lines = crate::render::render_window(&l.f.s, l.f.w).grid.lines();
    assert!(lines[top].contains("foxfoo bar"), "{lines:?}");
    key(&mut l, code(KeyCode::Enter));
    let o = l.tick();
    let lines = crate::render::render_window(&l.f.s, l.f.w).grid.lines();
    assert!(lines[top].contains(" foo bar"), "{lines:?}");
    assert_eq!(params(&o, "textDocument/rename")["newName"], "fox");
    let (ua, ub) = (uri_of(&l, "a.fk"), uri_of(&l, "b.fk"));
    reply(
        &mut l,
        id,
        &o,
        "textDocument/rename",
        json!({"changes": {ua: [edit(0, 3, "fox")], ub: [edit(4, 7, "fox")]}}),
    );
    assert_eq!(l.f.text(), "fox bar\n");
    assert_eq!(l.msg(), "renamed in 2 file(s); :wa to save");
    l.f.do_(Action::WriteAll);
    assert_eq!(on_disk(&l, "b.fk"), "use fox\n");
}

#[test]
fn rename_needs_a_capable_server() {
    let mut l = lfx("");
    l.running("a.fk", "x\n", caps(r#"{"textDocumentSync": 2}"#));
    let e = l.f.do_err(Action::RenamePrompt);
    assert_eq!(e.to_string(), "no language server supports rename");
}

#[test]
fn code_actions_from_two_servers_share_a_menu() {
    let mut l = lfx(
        "[lsp.other]\ncommand = [\"other-ls\"]\nlanguages = [\"fakelang\"]\nroot_markers = [\"root.marker\"]\n",
    );
    l.open("a.fk", "let x = 1;\n");
    l.tick();
    let spawns = l.spawns();
    let ids: Vec<ClientId> = spawns.iter().map(|s| s.id).collect();
    for id in &ids {
        l.initialize(*id, caps(ACTION_CAPS));
    }
    l.tick();
    l.f.do_(Action::CodeAction);
    let o = out(&mut l);
    let first = o.iter().find(|(c, _)| *c == ids[0]).unwrap().clone();
    let second = o.iter().find(|(c, _)| *c == ids[1]).unwrap().clone();
    reply(
        &mut l,
        ids[0],
        &[first],
        "textDocument/codeAction",
        json!([{"title": "Extract", "kind": "refactor"},
               {"title": "Off", "disabled": {"reason": "no"}}]),
    );
    assert_eq!(labels(&l), ["Extract"]);
    let ua = uri_of(&l, "a.fk");
    reply(
        &mut l,
        ids[1],
        &[second],
        "textDocument/codeAction",
        json!([{"title": "Fix it", "isPreferred": true,
                "edit": {"changes": {ua: [edit(4, 5, "y")]}}}]),
    );
    assert_eq!(labels(&l), ["Fix it", "Extract"]);
    let menu = l.f.win().menu.as_ref().unwrap();
    assert!(matches!(menu.source, MenuSource::CodeActions(_)));
    assert_eq!(menu.selected, Some(0));
    assert_eq!(menu.items[1].detail, "refactor");
    // The preferred action's edit shows as a diff beside the menu.
    assert_eq!(
        menu.doc.as_ref().unwrap().lines,
        ["a.fk:", "- let x = 1;", "+ let y = 1;"]
    );
    key(&mut l, code(KeyCode::Enter));
    assert_eq!(l.f.text(), "let y = 1;\n");
}

#[test]
fn code_action_commands_and_resolve() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x\n", caps(ACTION_CAPS));
    l.f.do_(Action::CodeAction);
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/codeAction",
        json!([{"title": "Run", "command": "fake.run", "arguments": [1]},
               {"title": "Lazy", "data": 7}]),
    );
    key(&mut l, code(KeyCode::Enter));
    let o = out(&mut l);
    assert_eq!(
        params(&o, "workspace/executeCommand"),
        &json!({"command": "fake.run", "arguments": [1]})
    );
    l.f.do_(Action::CodeAction);
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/codeAction",
        json!([{"title": "Lazy", "data": 7}]),
    );
    key(&mut l, code(KeyCode::Enter));
    let o = out(&mut l);
    assert_eq!(params(&o, "codeAction/resolve")["data"], 7);
    let ua = uri_of(&l, "a.fk");
    reply(
        &mut l,
        id,
        &o,
        "codeAction/resolve",
        json!({"title": "Lazy", "edit": {"changes": {ua: [edit(0, 1, "z")]}}}),
    );
    assert_eq!(l.f.text(), "z\n");
}

#[test]
fn no_code_actions_says_so() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x\n", caps(ACTION_CAPS));
    l.f.do_(Action::CodeAction);
    let o = out(&mut l);
    reply(&mut l, id, &o, "textDocument/codeAction", json!([]));
    assert!(l.f.win().menu.is_none());
    assert_eq!(l.msg(), "no code actions");
}

#[test]
fn select_references_selects_every_range() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "ab cd ab\n", caps(ACTION_CAPS));
    l.f.set_sel(Range::new(6, 7));
    l.f.do_(Action::SelectReferences);
    let o = out(&mut l);
    let hl = |c0: u32, c1: u32| json!({"range": {"start": {"line": 0, "character": c0}, "end": {"line": 0, "character": c1}}});
    reply(
        &mut l,
        id,
        &o,
        "textDocument/documentHighlight",
        json!([hl(6, 8), hl(0, 2)]),
    );
    let sel = l.f.sel();
    assert_eq!(sel.ranges(), [Range::new(0, 2), Range::new(6, 8)]);
    assert_eq!(sel.primary(), Range::new(6, 8));
    l.f.do_(Action::SelectReferences);
    let o = out(&mut l);
    reply(&mut l, id, &o, "textDocument/documentHighlight", json!([]));
    assert_eq!(l.msg(), "no references found");
}

#[test]
fn requests_follow_the_change_that_triggered_them() {
    let (mut l, _) = completing("\n");
    typed(&mut l, "a");
    l.tick();
    typed(&mut l, "b(");
    let o = out(&mut l);
    assert_eq!(
        methods(&o),
        [
            "textDocument/didChange",
            "textDocument/completion",
            "textDocument/didChange",
            "textDocument/signatureHelp"
        ]
    );
}

#[test]
fn a_server_exiting_ends_its_code_action_round() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x\n", caps(ACTION_CAPS));
    l.f.do_(Action::CodeAction);
    out(&mut l);
    l.f.s.lsp_input(id, super::LspIn::Exited("1".into()));
    assert_eq!(l.msg(), "lsp: fake exited (1)");
    assert!(l.f.s.lsp.actions.is_empty());
}

#[test]
fn selected_completions_show_their_documentation() {
    let mut l = lfx("");
    let (id, _) = l.running(
        "a.fk",
        "\n",
        caps(r#"{"textDocumentSync": 2, "completionProvider": {"resolveProvider": true}}"#),
    );
    typed(&mut l, "Aab");
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/completion",
        json!([{"label": "abc", "detail": "fn abc()", "documentation": "Eager."},
               {"label": "abd", "data": 1}]),
    );
    key(&mut l, code(KeyCode::Tab));
    let doc = l.f.win().menu.as_ref().unwrap().doc.clone().unwrap();
    assert_eq!(doc.lines, ["fn abc()", "", "Eager."]);
    // The second has no docs: resolved, then shown.
    key(&mut l, code(KeyCode::Tab));
    assert!(l.f.win().menu.as_ref().unwrap().doc.is_none());
    let o = out(&mut l);
    assert_eq!(params(&o, "completionItem/resolve")["data"], 1);
    let rid = request_id(&o, "completionItem/resolve");
    // Moved on before the reply: stored, not shown.
    key(&mut l, code(KeyCode::Tab));
    l.input(
        id,
        Message::reply(
            rid,
            json!({"label": "abd", "documentation": {"kind": "markdown", "value": "Lazy."}}),
        ),
    );
    let menu = l.f.win().menu.as_ref().unwrap();
    assert_eq!(menu.doc.as_ref().unwrap().lines, ["fn abc()", "", "Eager."]);
    key(&mut l, code(KeyCode::Tab));
    assert_eq!(
        l.f.win().menu.as_ref().unwrap().doc.as_ref().unwrap().lines,
        ["Lazy."]
    );
    // Already resolved: not asked again.
    assert!(!methods(&out(&mut l)).contains(&"completionItem/resolve".to_string()));
}

#[test]
fn a_refreshed_list_keeps_the_picked_row() {
    let (mut l, id) = completing("\n");
    typed(&mut l, "ab");
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/completion",
        json!({"isIncomplete": true, "items": [{"label": "abc"}, {"label": "abd"}]}),
    );
    key(&mut l, Key::ctrl('x'));
    let o = out(&mut l);
    key(&mut l, code(KeyCode::Tab));
    key(&mut l, code(KeyCode::Tab));
    reply(
        &mut l,
        id,
        &o,
        "textDocument/completion",
        json!({"isIncomplete": true, "items": [{"label": "abz"}, {"label": "abd"}, {"label": "abc"}]}),
    );
    let menu = l.f.win().menu.as_ref().unwrap();
    assert_eq!(menu.items[menu.selected.unwrap()].label, "abd");
}

#[test]
fn prepare_rename_refuses_or_suggests() {
    let mut l = lfx("");
    let (id, _) = l.running(
        "a.fk",
        "let foo_bar = 1;\n",
        caps(r#"{"textDocumentSync": 2, "renameProvider": {"prepareProvider": true}}"#),
    );
    l.f.set_sel(Range::new(6, 7));
    l.f.do_(Action::RenamePrompt);
    assert!(l.f.win().prompt.is_none());
    let o = out(&mut l);
    reply(
        &mut l,
        id,
        &o,
        "textDocument/prepareRename",
        json!({"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 11}}),
    );
    assert_eq!(l.f.win().prompt.as_ref().unwrap().line, "foo_bar");
    key(&mut l, code(KeyCode::Esc));
    l.f.do_(Action::RenamePrompt);
    let o = out(&mut l);
    reply(&mut l, id, &o, "textDocument/prepareRename", Value::Null);
    assert!(l.f.win().prompt.is_none());
    assert_eq!(l.msg(), "nothing to rename here");
}

#[test]
fn show_document_opens_and_selects() {
    let mut l = lfx("");
    let (id, a) = l.running("a.fk", "x\n", caps(r#"{"textDocumentSync": 2}"#));
    std::fs::write(l.proj.join("b.fk"), "one\ntwo\n").unwrap();
    let ub = uri_of(&l, "b.fk");
    l.input(
        id,
        Message::Request {
            id: super::jsonrpc::Id::Num(5),
            method: "window/showDocument".into(),
            params: json!({"uri": ub, "selection": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 3}}}),
        },
    );
    assert_eq!(l.f.sel().primary(), Range::new(4, 7));
    let o = out(&mut l);
    assert_eq!(
        o.last().unwrap().1,
        Message::reply(super::jsonrpc::Id::Num(5), json!({"success": true}))
    );
    l.f.do_(Action::JumpBackward);
    assert_eq!(l.f.buffer_of(l.f.focus()), a);
    l.input(
        id,
        Message::Request {
            id: super::jsonrpc::Id::Num(6),
            method: "window/showDocument".into(),
            params: json!({"uri": "https://example.com", "external": true}),
        },
    );
    let o = out(&mut l);
    assert_eq!(
        o.last().unwrap().1,
        Message::reply(super::jsonrpc::Id::Num(6), json!({"success": false}))
    );
}

#[test]
fn completions_from_two_servers_merge() {
    let mut l = lfx(
        "[lsp.other]\ncommand = [\"other-ls\"]\nlanguages = [\"fakelang\"]\nroot_markers = [\"root.marker\"]\n",
    );
    l.open("a.fk", "\n");
    l.tick();
    let ids: Vec<ClientId> = l.spawns().iter().map(|s| s.id).collect();
    for id in &ids {
        l.initialize(
            *id,
            caps(r#"{"textDocumentSync": 2, "completionProvider": {}}"#),
        );
    }
    l.tick();
    typed(&mut l, "Aab");
    let o = out(&mut l);
    let asked: Vec<ClientId> = o
        .iter()
        .filter(|(_, m)| matches!(m, Message::Request { method, .. } if method == "textDocument/completion"))
        .map(|(c, _)| *c)
        .collect();
    assert_eq!(asked, ids);
    let one: Vec<_> = o.iter().filter(|(c, _)| *c == ids[0]).cloned().collect();
    let two: Vec<_> = o.iter().filter(|(c, _)| *c == ids[1]).cloned().collect();
    reply(
        &mut l,
        ids[0],
        &one,
        "textDocument/completion",
        items(&["abc"]),
    );
    reply(
        &mut l,
        ids[1],
        &two,
        "textDocument/completion",
        json!({"isIncomplete": true, "items": [{"label": "abd"}]}),
    );
    assert_eq!(labels(&l), ["abc", "abd"]);
    // Only the incomplete server is asked again; its new items replace
    // its old ones.
    typed(&mut l, "d");
    let o = out(&mut l);
    let again: Vec<ClientId> = o
        .iter()
        .filter(|(_, m)| matches!(m, Message::Request { method, .. } if method == "textDocument/completion"))
        .map(|(c, _)| *c)
        .collect();
    assert_eq!(again, [ids[1]]);
    reply(
        &mut l,
        ids[1],
        &o,
        "textDocument/completion",
        items(&["abdx"]),
    );
    assert_eq!(labels(&l), ["abdx"]);
}
