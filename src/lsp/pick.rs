//! LSP lists as items: references, symbols and goto results with several
//! locations fill item buffers (pickers).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use ropey::Rope;
use serde_json::{Value, json};

use super::position::{Encoding, LspRange, Position, position_to_char};
use super::session::locations;
use super::uri::uri_to_path;
use super::{ClientId, GotoKind, Pending};
use crate::core::ids::{BufferId, WindowId};
use crate::core::items::{Item, ItemPos, Live, Span, Target, one_line};
use crate::core::session::Session;
use crate::core::text;

/// Which list a picker asks a server for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemsKind {
    References,
    DocumentSymbols,
    /// Live: asked again with each query.
    WorkspaceSymbols,
    Goto(GotoKind),
    /// `prepareCallHierarchy`, then `CallsOf` for its first item;
    /// `true` for incoming calls.
    Calls(bool),
    CallsOf(bool),
}

impl ItemsKind {
    fn method(self) -> &'static str {
        match self {
            ItemsKind::References => "textDocument/references",
            ItemsKind::DocumentSymbols => "textDocument/documentSymbol",
            ItemsKind::WorkspaceSymbols => "workspace/symbol",
            ItemsKind::Goto(k) => k.method(),
            ItemsKind::Calls(_) => "textDocument/prepareCallHierarchy",
            ItemsKind::CallsOf(true) => "callHierarchy/incomingCalls",
            ItemsKind::CallsOf(false) => "callHierarchy/outgoingCalls",
        }
    }

    fn provider(self) -> &'static str {
        match self {
            ItemsKind::References => "referencesProvider",
            ItemsKind::DocumentSymbols => "documentSymbolProvider",
            ItemsKind::WorkspaceSymbols => "workspaceSymbolProvider",
            ItemsKind::Goto(k) => k.provider(),
            ItemsKind::Calls(_) | ItemsKind::CallsOf(_) => "callHierarchyProvider",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ItemsKind::References => "references",
            ItemsKind::DocumentSymbols => "document symbols",
            ItemsKind::WorkspaceSymbols => "workspace symbols",
            ItemsKind::Goto(k) => k.label(),
            ItemsKind::Calls(true) | ItemsKind::CallsOf(true) => "incoming calls",
            ItemsKind::Calls(false) | ItemsKind::CallsOf(false) => "outgoing calls",
        }
    }

    /// The name `neo.items.lsp` takes.
    pub fn from_name(name: &str) -> Option<ItemsKind> {
        Some(match name {
            "references" => ItemsKind::References,
            "document_symbols" => ItemsKind::DocumentSymbols,
            "workspace_symbols" => ItemsKind::WorkspaceSymbols,
            "definition" => ItemsKind::Goto(GotoKind::Definition),
            "declaration" => ItemsKind::Goto(GotoKind::Declaration),
            "type_definition" => ItemsKind::Goto(GotoKind::TypeDefinition),
            "implementation" => ItemsKind::Goto(GotoKind::Implementation),
            "incoming_calls" => ItemsKind::Calls(true),
            "outgoing_calls" => ItemsKind::Calls(false),
            _ => return None,
        })
    }
}

const SYMBOL_KINDS: [&str; 26] = [
    "File",
    "Module",
    "Namespace",
    "Package",
    "Class",
    "Method",
    "Property",
    "Field",
    "Constructor",
    "Enum",
    "Interface",
    "Function",
    "Variable",
    "Constant",
    "String",
    "Number",
    "Boolean",
    "Array",
    "Object",
    "Key",
    "Null",
    "EnumMember",
    "Struct",
    "Event",
    "Operator",
    "TypeParameter",
];

fn symbol_kind(v: &Value) -> &'static str {
    v.get("kind")
        .and_then(Value::as_u64)
        .and_then(|k| SYMBOL_KINDS.get((k as usize).wrapping_sub(1)))
        .copied()
        .unwrap_or("Symbol")
}

/// File texts read once per reply, for converting columns and showing
/// lines.
struct Texts<'a> {
    session: &'a Session,
    files: HashMap<PathBuf, Option<Rope>>,
}

impl Texts<'_> {
    fn get(&mut self, path: &Path) -> Option<&Rope> {
        if !self.files.contains_key(path) {
            let text = match self.session.buffer_for_file(path) {
                Some(b) => self.session.buffer(b).map(|b| b.text.clone()),
                None => std::fs::read_to_string(path)
                    .ok()
                    .map(|s| Rope::from_str(&s)),
            };
            self.files.insert(path.to_path_buf(), text);
        }
        self.files.get(path).and_then(Option::as_ref)
    }
}

/// `(row, byte col)` of an LSP position in `text`.
fn row_col(text: &Rope, p: Position, enc: Encoding) -> ItemPos {
    let (row, col) = text::char_to_pos(text, position_to_char(text, p, enc));
    ItemPos { row, col }
}

/// `path` relative to `root` when inside it.
fn shown_path(path: &Path, root: &Path) -> String {
    one_line(&path.strip_prefix(root).unwrap_or(path).to_string_lossy())
}

/// `path:row:col: line`, with `PickerDir` and `PickerPos` spans.
fn location_item(
    texts: &mut Texts,
    root: &Path,
    path: PathBuf,
    r: LspRange,
    enc: Encoding,
) -> Item {
    let rel = shown_path(&path, root);
    let (pos, end, line) = match texts.get(&path) {
        Some(t) => {
            let pos = row_col(t, r.start, enc);
            let end = row_col(t, r.end, enc);
            let line = t
                .slice(text::line_start(t, pos.row)..text::line_end(t, pos.row))
                .to_string();
            (pos, Some(end), line)
        }
        None => (
            ItemPos {
                row: r.start.line as usize,
                col: r.start.character as usize,
            },
            None,
            String::new(),
        ),
    };
    let at = format!("{}:{}", pos.row + 1, pos.col + 1);
    let mut item = Item::plain(&format!("{rel}:{at}: {}", line.trim()));
    if let Some(i) = rel.rfind('/') {
        item.spans.push(span(0, i + 1, "PickerDir"));
    }
    item.spans
        .push(span(rel.len() + 1, rel.len() + 1 + at.len(), "PickerPos"));
    item.target = Some(Target::Path(path));
    item.pos = Some(pos);
    item.end = end.filter(|e| *e != pos);
    item
}

fn span(start: usize, end: usize, group: &str) -> Span {
    Span {
        start: start as u32,
        end: end as u32,
        group: group.to_string(),
    }
}

/// `indent name  Kind  container`, the kind spanned `PickerKind`.
fn symbol_text(indent: usize, name: &str, kind: &str, container: Option<&str>) -> Item {
    let lead = format!("{}{}  ", "  ".repeat(indent), one_line(name));
    let mut text = format!("{lead}{kind}");
    if let Some(c) = container.filter(|c| !c.is_empty()) {
        text.push_str("  ");
        text.push_str(&one_line(c));
    }
    let mut item = Item::plain(&text);
    item.spans
        .push(span(lead.len(), lead.len() + kind.len(), "PickerKind"));
    item
}

impl Session {
    /// Asks the focused buffer's server for `kind` from the focused
    /// pane's cursor; the reply fills the item buffer `list`.
    pub(crate) fn lsp_items(
        &mut self,
        w: WindowId,
        list: BufferId,
        kind: ItemsKind,
    ) -> Result<(), String> {
        let doc = self.focused_buffer(w);
        let id = self.lsp_client_for(doc, kind.provider(), kind.label())?;
        if self.buffer(list).is_some_and(|b| b.items.is_none()) {
            self.set_items(list, Vec::new());
        }
        let params = match kind {
            ItemsKind::References => {
                let mut p = self.lsp_position_params(w, id);
                p["context"] = json!({ "includeDeclaration": true });
                p
            }
            ItemsKind::Goto(_) | ItemsKind::Calls(_) => self.lsp_position_params(w, id),
            ItemsKind::CallsOf(_) => return Err("calls need a prepared item".to_string()),
            ItemsKind::DocumentSymbols => {
                let uri = &self.lsp.clients[&id].docs[&doc].uri;
                json!({ "textDocument": { "uri": uri } })
            }
            ItemsKind::WorkspaceSymbols => {
                let layer = self.buffer_mut(list).and_then(|b| b.items.as_mut());
                let layer = layer.ok_or("not an item buffer")?;
                layer.live = Some(Live::WorkspaceSymbols(id));
                json!({ "query": layer.query() })
            }
        };
        if let Some(l) = self.buffer_mut(list).and_then(|b| b.items.as_mut()) {
            l.running = true;
        }
        let c = self.lsp.clients.get_mut(&id).expect("client exists");
        c.request(kind.method(), params, Pending::Items { w, list, doc, kind });
        Ok(())
    }

    /// A live workspace-symbol list's query changed.
    pub(crate) fn lsp_workspace_symbols(
        &mut self,
        w: WindowId,
        list: BufferId,
        id: ClientId,
        query: &str,
    ) {
        let doc = self.focused_buffer(w);
        let Some(c) = self.lsp.clients.get_mut(&id) else {
            return;
        };
        let pending = Pending::Items {
            w,
            list,
            doc,
            kind: ItemsKind::WorkspaceSymbols,
        };
        c.request("workspace/symbol", json!({ "query": query }), pending);
        if let Some(l) = self.buffer_mut(list).and_then(|b| b.items.as_mut()) {
            l.running = true;
        }
    }

    pub(super) fn items_reply(
        &mut self,
        id: ClientId,
        w: WindowId,
        (list, doc): (BufferId, BufferId),
        kind: ItemsKind,
        v: &Value,
    ) {
        if self.buffer(list).is_none_or(|b| b.items.is_none()) {
            return;
        }
        if let ItemsKind::Calls(incoming) = kind
            && let Some(item) = v.as_array().and_then(|a| a.first())
            && let Some(c) = self.lsp.clients.get_mut(&id)
        {
            let kind = ItemsKind::CallsOf(incoming);
            let pending = Pending::Items { w, list, doc, kind };
            c.request(kind.method(), json!({ "item": item }), pending);
            return;
        }
        let items = self.lsp_list(id, w, doc, kind, v);
        self.set_items(list, items);
        if let Some(l) = self.buffer_mut(list).and_then(|b| b.items.as_mut()) {
            l.running = false;
        }
    }

    /// The items of a reply to `kind`.
    pub(super) fn lsp_list(
        &self,
        id: ClientId,
        w: WindowId,
        doc: BufferId,
        kind: ItemsKind,
        v: &Value,
    ) -> Vec<Item> {
        let enc = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.encoding)
            .unwrap_or_default();
        let root = self
            .window(w)
            .and_then(|win| self.space(win.space))
            .map(|s| s.root.clone())
            .unwrap_or_default();
        let mut texts = Texts {
            session: self,
            files: HashMap::new(),
        };
        match kind {
            ItemsKind::References | ItemsKind::Goto(_) => locations(v)
                .into_iter()
                .filter_map(|(uri, r)| Some((uri_to_path(&uri)?, r)))
                .map(|(path, r)| location_item(&mut texts, &root, path, r, enc))
                .collect(),
            ItemsKind::DocumentSymbols | ItemsKind::WorkspaceSymbols => {
                let mut out = Vec::new();
                for s in v.as_array().into_iter().flatten() {
                    self.symbol_items(&mut texts, (doc, enc), s, 0, &mut out);
                }
                out
            }
            ItemsKind::Calls(_) => Vec::new(),
            ItemsKind::CallsOf(incoming) => {
                let side = if incoming { "from" } else { "to" };
                let mut out = Vec::new();
                for call in v.as_array().into_iter().flatten() {
                    let it = &call[side];
                    let name = it["name"].as_str().unwrap_or("?");
                    let mut item = symbol_text(0, name, symbol_kind(it), it["detail"].as_str());
                    if let Some(path) = it["uri"].as_str().and_then(uri_to_path) {
                        let r = it.get("selectionRange").or(it.get("range"));
                        if let (Some(r), Some(t)) = (
                            r.and_then(|r| serde_json::from_value::<LspRange>(r.clone()).ok()),
                            texts.get(&path),
                        ) {
                            item.pos = Some(row_col(t, r.start, enc));
                        }
                        item.target = Some(Target::Path(path));
                    }
                    out.push(item);
                }
                out
            }
        }
    }

    /// A `DocumentSymbol` (with its children, indented) or a
    /// `SymbolInformation`/`WorkspaceSymbol`.
    fn symbol_items(
        &self,
        texts: &mut Texts,
        (doc, enc): (BufferId, Encoding),
        s: &Value,
        depth: usize,
        out: &mut Vec<Item>,
    ) {
        let name = s.get("name").and_then(Value::as_str).unwrap_or("?");
        let kind = symbol_kind(s);
        let range =
            |v: Option<&Value>| v.and_then(|r| serde_json::from_value::<LspRange>(r.clone()).ok());
        if let Some(loc) = s.get("location") {
            let container = s.get("containerName").and_then(Value::as_str);
            let mut item = symbol_text(depth, name, kind, container);
            if let Some(path) = loc.get("uri").and_then(Value::as_str).and_then(uri_to_path) {
                if let (Some(r), Some(t)) = (range(loc.get("range")), texts.get(&path)) {
                    item.pos = Some(row_col(t, r.start, enc));
                }
                item.target = Some(Target::Path(path));
            }
            out.push(item);
            return;
        }
        let mut item = symbol_text(depth, name, kind, None);
        if let (Some(r), Some(b)) = (
            range(s.get("selectionRange")).or(range(s.get("range"))),
            self.buffer(doc),
        ) {
            item.pos = Some(row_col(&b.text, r.start, enc));
            item.target = Some(Target::Buffer(doc));
        }
        out.push(item);
        for c in s
            .get("children")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            self.symbol_items(texts, (doc, enc), c, depth + 1, out);
        }
    }
}
