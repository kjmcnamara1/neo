//! LSP lists as items (`src/lsp/pick.rs`).

use serde_json::json;

use super::jsonrpc::Message;
use super::pick::ItemsKind;
use super::tests::{L, caps, lfx, loc, request_id};
use crate::core::action::Action;
use crate::core::ids::BufferId;
use crate::core::items::{ItemPos, Target};

const LIST_CAPS: &str = r#"{"textDocumentSync": 2, "definitionProvider": true,
    "referencesProvider": true, "documentSymbolProvider": true,
    "workspaceSymbolProvider": true, "callHierarchyProvider": true,
    "positionEncoding": "utf-16"}"#;

fn list(l: &mut L) -> BufferId {
    let b = l.f.s.create_scratch(None, true);
    l.f.s.set_items(b, Vec::new());
    b
}

fn texts(l: &L, b: BufferId) -> Vec<String> {
    let layer = l.f.s.buffer(b).unwrap().items.as_ref().unwrap();
    (0..layer.shown_len())
        .map(|r| layer.item_at_row(r).unwrap().text.clone())
        .collect()
}

fn item(l: &L, b: BufferId, row: usize) -> crate::core::items::Item {
    let layer = l.f.s.buffer(b).unwrap().items.as_ref().unwrap();
    layer.item_at_row(row).unwrap().clone()
}

#[test]
fn references_fill_a_list_with_byte_columns() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "fn foo\n", caps(LIST_CAPS));
    // Not opened: read from disk. UTF-16 column 3 is after `é`, byte 4.
    std::fs::write(l.proj.join("sub.fk"), "x\néfoo()\n").unwrap();
    let b = list(&mut l);
    l.f.s.lsp_items(l.f.w, b, ItemsKind::References).unwrap();
    let out = l.f.s.take_lsp_outbox();
    let rid = request_id(&out, "textDocument/references");
    let p = super::tests::params(&out, "textDocument/references");
    assert_eq!(p["context"]["includeDeclaration"], true);
    assert!(l.f.s.buffer(b).unwrap().items.as_ref().unwrap().running);
    let a = super::uri::path_to_uri(&l.proj.join("a.fk"));
    let sub = super::uri::path_to_uri(&l.proj.join("sub.fk"));
    l.input(
        id,
        Message::reply(rid, json!([loc(&a, 0, 3, 6), loc(&sub, 1, 1, 4)])),
    );
    assert_eq!(texts(&l, b), ["a.fk:1:4: fn foo", "sub.fk:2:3: éfoo()"]);
    let it = item(&l, b, 1);
    assert_eq!(it.pos, Some(ItemPos { row: 1, col: 2 }));
    assert_eq!(it.end, Some(ItemPos { row: 1, col: 5 }));
    assert_eq!(it.target, Some(Target::Path(l.proj.join("sub.fk"))));
    assert!(!l.f.s.buffer(b).unwrap().items.as_ref().unwrap().running);
}

#[test]
fn document_symbols_nest_and_symbol_information_works() {
    let mut l = lfx("");
    let (id, doc) = l.running("a.fk", "struct S\n  fn m\n", caps(LIST_CAPS));
    let b = list(&mut l);
    l.f.s
        .lsp_items(l.f.w, b, ItemsKind::DocumentSymbols)
        .unwrap();
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/documentSymbol");
    let r = |line: u32, c: u32| json!({"start": {"line": line, "character": c}, "end": {"line": line, "character": c + 1}});
    l.input(
        id,
        Message::reply(
            rid,
            json!([{ "name": "S", "kind": 23, "range": r(0, 0), "selectionRange": r(0, 7),
                     "children": [{ "name": "m", "kind": 6, "range": r(1, 2), "selectionRange": r(1, 5) }] }]),
        ),
    );
    assert_eq!(texts(&l, b), ["S  Struct", "  m  Method"]);
    let m = item(&l, b, 1);
    assert_eq!(m.target, Some(Target::Buffer(doc)));
    assert_eq!(m.pos, Some(ItemPos { row: 1, col: 5 }));
    assert_eq!(m.spans[0].start, 5);
    // SymbolInformation[]
    l.f.s
        .lsp_items(l.f.w, b, ItemsKind::DocumentSymbols)
        .unwrap();
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/documentSymbol");
    let a = super::uri::path_to_uri(&l.proj.join("a.fk"));
    l.input(
        id,
        Message::reply(
            rid,
            json!([{ "name": "m", "kind": 12, "containerName": "S", "location": loc(&a, 1, 5, 6) }]),
        ),
    );
    assert_eq!(texts(&l, b), ["m  Function  S"]);
}

#[test]
fn workspace_symbols_rerun_on_query() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "x\n", caps(LIST_CAPS));
    let b = list(&mut l);
    l.f.s
        .lsp_items(l.f.w, b, ItemsKind::WorkspaceSymbols)
        .unwrap();
    let out = l.f.s.take_lsp_outbox();
    assert_eq!(super::tests::params(&out, "workspace/symbol")["query"], "");
    l.f.s.set_item_query(l.f.w, b, "fo").unwrap();
    let out = l.f.s.take_lsp_outbox();
    assert_eq!(
        super::tests::params(&out, "workspace/symbol")["query"],
        "fo"
    );
    let rid = request_id(&out, "workspace/symbol");
    let a = super::uri::path_to_uri(&l.proj.join("a.fk"));
    l.input(
        id,
        Message::reply(
            rid,
            json!([{ "name": "zzz", "kind": 12, "location": loc(&a, 0, 0, 1) }]),
        ),
    );
    // Not filtered locally: the server already did.
    assert_eq!(texts(&l, b), ["zzz  Function"]);
}

#[test]
fn several_goto_results_open_the_picker() {
    let mut l = lfx("");
    let cfg = l.f._tmp.path().join("cfg");
    std::fs::create_dir_all(cfg.join("lua/neo")).unwrap();
    std::fs::write(
        cfg.join("lua/neo/picker.lua"),
        "return { pick = function(o)
           neo.notify('pick ' .. o.source .. ' ' .. o.title .. ' ' .. #neo.buf.lines(o.buf))
         end }",
    )
    .unwrap();
    let (id, a) = l.running("a.fk", "fn foo\nfoo()\n", caps(LIST_CAPS));
    l.f.do_(Action::LspGoto(super::GotoKind::Definition));
    let rid = request_id(&l.f.s.take_lsp_outbox(), "textDocument/definition");
    let uri = super::uri::path_to_uri(&l.proj.join("a.fk"));
    l.input(
        id,
        Message::reply(rid, json!([loc(&uri, 0, 3, 6), loc(&uri, 1, 0, 3)])),
    );
    assert_eq!(l.msg(), "pick locations definitions 2");
    // No jump happened.
    assert_eq!(l.f.buffer_of(l.f.focus()), a);
}

#[test]
fn incoming_calls_prepare_then_list_callers() {
    let mut l = lfx("");
    let (id, _) = l.running("a.fk", "fn foo\nfn bar\n", caps(LIST_CAPS));
    let b = list(&mut l);
    l.f.s.lsp_items(l.f.w, b, ItemsKind::Calls(true)).unwrap();
    let out = l.f.s.take_lsp_outbox();
    let rid = request_id(&out, "textDocument/prepareCallHierarchy");
    let a = super::uri::path_to_uri(&l.proj.join("a.fk"));
    let r = |line: u32| json!({"start": {"line": line, "character": 3}, "end": {"line": line, "character": 6}});
    let foo = json!({"name": "foo", "kind": 12, "uri": a, "range": r(0), "selectionRange": r(0)});
    l.input(id, Message::reply(rid, json!([foo.clone()])));
    let out = l.f.s.take_lsp_outbox();
    let rid = request_id(&out, "callHierarchy/incomingCalls");
    assert_eq!(
        super::tests::params(&out, "callHierarchy/incomingCalls")["item"],
        foo
    );
    let bar = json!({"name": "bar", "kind": 12, "uri": a, "range": r(1), "selectionRange": r(1), "detail": "fn()"});
    l.input(
        id,
        Message::reply(rid, json!([{"from": bar, "fromRanges": []}])),
    );
    assert_eq!(texts(&l, b), ["bar  Function  fn()"]);
    assert_eq!(item(&l, b, 0).pos, Some(ItemPos { row: 1, col: 3 }));
    assert!(!l.f.s.buffer(b).unwrap().items.as_ref().unwrap().running);
}
