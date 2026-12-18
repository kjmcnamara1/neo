//! The session's side of LSP: starting clients and syncing documents
//! before each render, and acting on what servers send.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use ropey::Rope;
use serde_json::{Value, json};

use super::client::{Client, Doc, State};
use super::jsonrpc::{Id, METHOD_NOT_FOUND, Message, REQUEST_CANCELLED, RpcError};
use super::pick::ItemsKind;
use super::position::{
    ContentChange, LspRange, char_to_position, chars_to_range, content_changes, range_to_chars,
    text_edits,
};
use super::uri::{path_to_uri, uri_to_path};
use super::{ClientId, GotoKind, LspIn, ParkedWrite, Pending};
use crate::core::changeset::ChangeSet;
use crate::core::diagnostic::{Diagnostic, Severity};
use crate::core::ids::{BufferId, WindowId};
use crate::core::popup::{Popup, markdown_to_lines};
use crate::core::selection::{Range, Selection};
use crate::core::session::{Session, same_file};
use crate::syntax::filetype::Filetypes;

/// The LSP `languageId` for a neo filetype.
pub fn language_id(lang: &str) -> &str {
    match lang {
        "tsx" => "typescriptreact",
        "bash" => "shellscript",
        other => other,
    }
}

/// `initialize` params, advertising only what neo handles.
pub(super) fn initialize_params(c: &Client) -> Value {
    let uri = path_to_uri(&c.root);
    let name = c.root.file_name().map_or_else(
        || c.root.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    let link = json!({ "linkSupport": true, "dynamicRegistration": false });
    let mut params = json!({
        "processId": std::process::id(),
        "clientInfo": { "name": "neo", "version": env!("CARGO_PKG_VERSION") },
        "rootUri": uri,
        "rootPath": c.root.display().to_string(),
        "workspaceFolders": [{ "uri": uri, "name": name }],
        "capabilities": {
            "general": { "positionEncodings": ["utf-8", "utf-32", "utf-16"] },
            "textDocument": {
                "synchronization": {
                    "dynamicRegistration": false,
                    "didSave": true,
                    "willSave": false,
                    "willSaveWaitUntil": false,
                },
                "publishDiagnostics": { "versionSupport": true, "relatedInformation": false },
                "hover": { "dynamicRegistration": false, "contentFormat": ["markdown", "plaintext"] },
                "definition": link,
                "declaration": link,
                "typeDefinition": link,
                "implementation": link,
                "formatting": { "dynamicRegistration": false },
                "rangeFormatting": { "dynamicRegistration": false },
                "completion": {
                    "dynamicRegistration": false,
                    "contextSupport": true,
                    "completionItem": {
                        "snippetSupport": true,
                        "insertReplaceSupport": true,
                        "labelDetailsSupport": true,
                        "documentationFormat": ["markdown", "plaintext"],
                        "resolveSupport": { "properties": ["documentation", "detail"] },
                    },
                },
                "rename": { "dynamicRegistration": false, "prepareSupport": true },
                "documentHighlight": { "dynamicRegistration": false },
                "semanticTokens": {
                    "dynamicRegistration": false,
                    "requests": { "full": true },
                    "tokenTypes": [
                        "namespace", "type", "class", "enum", "interface", "struct",
                        "typeParameter", "parameter", "variable", "property", "enumMember",
                        "event", "function", "method", "macro", "keyword", "modifier",
                        "comment", "string", "number", "regexp", "operator", "decorator",
                    ],
                    "tokenModifiers": [
                        "declaration", "definition", "readonly", "static", "deprecated",
                        "abstract", "async", "modification", "documentation", "defaultLibrary",
                    ],
                    "formats": ["relative"],
                    "multilineTokenSupport": false,
                    "overlappingTokenSupport": false,
                },
                "inlayHint": { "dynamicRegistration": false },
                "callHierarchy": { "dynamicRegistration": false },
                "codeAction": {
                    "dynamicRegistration": false,
                    "isPreferredSupport": true,
                    "disabledSupport": true,
                    "dataSupport": true,
                    "resolveSupport": { "properties": ["edit"] },
                    "codeActionLiteralSupport": {
                        "codeActionKind": { "valueSet": [
                            "", "quickfix", "refactor", "refactor.extract", "refactor.inline",
                            "refactor.rewrite", "source", "source.organizeImports", "source.fixAll",
                        ]},
                    },
                },
                "signatureHelp": {
                    "dynamicRegistration": false,
                    "contextSupport": true,
                    "signatureInformation": {
                        "documentationFormat": ["markdown", "plaintext"],
                        "parameterInformation": { "labelOffsetSupport": true },
                        "activeParameterSupport": true,
                    },
                },
            },
            "workspace": {
                "configuration": true,
                "workspaceFolders": true,
                "applyEdit": true,
                "fileOperations": { "dynamicRegistration": false, "willRename": true, "didRename": true },
                "workspaceEdit": { "documentChanges": true, "resourceOperations": [] },
                "didChangeConfiguration": { "dynamicRegistration": false },
            },
            "window": { "workDoneProgress": true, "showMessage": {}, "showDocument": { "support": true } },
        },
        "trace": "off",
    });
    if let Some(opts) = &c.config.init_options {
        params["initializationOptions"] = opts.clone();
    }
    params
}

/// `(uri, range)` of each location in a `Location | Location[] |
/// LocationLink[]` reply; a link's `targetSelectionRange` is preferred.
pub(super) fn locations(v: &Value) -> Vec<(String, LspRange)> {
    let one = |l: &Value| -> Option<(String, LspRange)> {
        let (uri, range) = match l.get("targetUri") {
            Some(uri) => (
                uri,
                l.get("targetSelectionRange")
                    .or_else(|| l.get("targetRange"))?,
            ),
            None => (l.get("uri")?, l.get("range")?),
        };
        Some((
            uri.as_str()?.to_string(),
            serde_json::from_value(range.clone()).ok()?,
        ))
    };
    match v {
        Value::Array(list) => list.iter().filter_map(one).collect(),
        Value::Object(_) => one(v).into_iter().collect(),
        _ => Vec::new(),
    }
}

/// The text of hover `contents`: `MarkupContent`, a `MarkedString` or a
/// list of them (separated by blank lines).
fn hover_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Object(o) => o
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        Value::Array(list) => list.iter().map(hover_text).collect::<Vec<_>>().join("\n\n"),
        _ => String::new(),
    }
}

/// What `update_lsp` needs of one buffer.
struct Snap {
    id: BufferId,
    path: PathBuf,
    lang: String,
    version: i32,
    save_count: u32,
    text: Rope,
    sync: Option<(Rope, ChangeSet)>,
}

impl Session {
    /// Starts the clients open buffers need and brings every open
    /// document up to date (open, change, save, close). Called before
    /// rendering, after `update_syntax`.
    pub fn update_lsp(&mut self) {
        let servers = self.lsp_servers();
        let filetypes = Filetypes::merged(&self.config.filetype, &self.lua_layer.filetype);
        let ids: Vec<BufferId> = self.buffers_iter().map(|b| b.id).collect();
        let mut snaps = Vec::new();
        for id in ids {
            let Some(b) = self.buffer_mut(id) else {
                continue;
            };
            // Taken from every buffer, so the next change starts afresh.
            let sync = b.lsp_sync.take();
            if b.transient {
                continue;
            }
            let Some(path) = b.path.clone() else { continue };
            let Some(lang) = filetypes.detect(&path, Some(&b.line(0))) else {
                continue;
            };
            snaps.push(Snap {
                id,
                path,
                lang,
                version: b.version,
                save_count: b.save_count,
                text: b.text.clone(),
                sync,
            });
        }

        let mut wanted: BTreeSet<(ClientId, BufferId)> = BTreeSet::new();
        for s in &snaps {
            let fallback = self.fallback_root(s.id, &s.path);
            for server in servers.values().filter(|c| c.languages.contains(&s.lang)) {
                let root = self.lsp.root_for(&s.path, server, &fallback);
                if self.lsp.blocked(&server.name, &root) {
                    continue;
                }
                let id = match self.lsp.find(&server.name, &root) {
                    Some(id) => id,
                    None => self.lsp.start(server, root),
                };
                wanted.insert((id, s.id));
            }
        }

        let by_id: HashMap<BufferId, &Snap> = snaps.iter().map(|s| (s.id, s)).collect();
        for c in self.lsp.clients.values_mut() {
            if c.state == State::Stopping {
                continue;
            }
            let id = c.id;
            let stale: Vec<BufferId> = c
                .docs
                .iter()
                .filter(|(b, d)| {
                    !wanted.contains(&(id, **b))
                        || by_id
                            .get(b)
                            .is_none_or(|s| s.path != d.path || s.lang != d.lang)
                })
                .map(|(b, _)| *b)
                .collect();
            for b in stale {
                let d = c.docs.remove(&b).expect("listed above");
                c.notify(
                    "textDocument/didClose",
                    json!({ "textDocument": { "uri": d.uri } }),
                );
            }
        }

        let mut attached = Vec::new();
        for (id, buf) in &wanted {
            let Some(c) = self.lsp.clients.get_mut(id) else {
                continue;
            };
            let s = by_id[buf];
            let was_open = c.docs.contains_key(buf);
            let cname = c.name.clone();
            sync_doc(c, s);
            if !was_open && c.docs.contains_key(buf) {
                attached.push((*buf, cname));
            }
        }
        for (buf, cname) in attached {
            let win = self.window_for_buffer(buf);
            self.emit_event("LspAttach", win, Some(buf), Some(cname));
        }
        self.expire_lsp_requests();
        self.update_decorations();
    }

    /// Ends requests a server never answered as failed ("request timed
    /// out"), so what waits on them (a parked write, a picker) goes on.
    /// Decoration requests are only dropped: `update_decorations` asks again.
    fn expire_lsp_requests(&mut self) {
        let now = std::time::Instant::now();
        let ids: Vec<ClientId> = self.lsp.clients.keys().copied().collect();
        for id in ids {
            let expired = self.lsp.clients.get_mut(&id).map(|c| c.expire(now));
            for p in expired.unwrap_or_default() {
                if !matches!(
                    p,
                    Pending::SemanticTokens { .. } | Pending::InlayHints { .. }
                ) {
                    let e = RpcError {
                        code: REQUEST_CANCELLED,
                        message: "request timed out".into(),
                    };
                    self.lsp_reply(id, p, Err(e));
                }
            }
        }
    }

    /// The root of a space holding `buf`, else the file's directory.
    fn fallback_root(&self, buf: BufferId, path: &Path) -> PathBuf {
        self.spaces()
            .find(|sp| sp.buffers.contains(&buf))
            .map(|sp| sp.root.clone())
            .unwrap_or_else(|| path.parent().unwrap_or(Path::new("/")).to_path_buf())
    }

    /// Attached windows showing a buffer open on `id`; all attached
    /// windows if none does.
    fn client_windows(&self, id: ClientId) -> Vec<WindowId> {
        let bufs: BTreeSet<BufferId> = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.docs.keys().copied().collect())
            .unwrap_or_default();
        let attached: Vec<WindowId> = self
            .spaces()
            .flat_map(|sp| sp.windows.iter().copied())
            .filter(|w| self.window(*w).is_some_and(|x| x.is_attached()))
            .collect();
        let showing: Vec<WindowId> = attached
            .iter()
            .copied()
            .filter(|w| {
                self.window(*w).is_some_and(|win| {
                    win.layout
                        .panes()
                        .iter()
                        .any(|p| self.pane(*p).is_some_and(|p| bufs.contains(&p.buffer)))
                })
            })
            .collect();
        if showing.is_empty() {
            attached
        } else {
            showing
        }
    }

    /// Shows `text` on the windows of client `id`.
    /// `$/progress` work of the servers serving window `w`'s panes, one
    /// `title: message (n%)  server` line each.
    pub(crate) fn lsp_progress(&self, w: WindowId) -> Vec<String> {
        self.lsp
            .clients
            .values()
            .filter(|c| !c.progress.is_empty() && self.client_windows(c.id).contains(&w))
            .flat_map(|c| c.progress.values().map(move |p| format!("{p}  {}", c.name)))
            .collect()
    }

    pub(crate) fn lsp_message(&mut self, id: ClientId, text: &str, error: bool) {
        for w in self.client_windows(id) {
            if error {
                self.push_error(w, text);
            } else {
                self.set_message(w, text, false);
            }
        }
    }

    /// Acts on what server `id` sent.
    pub fn lsp_input(&mut self, id: ClientId, input: LspIn) {
        let Some(c) = self.lsp.clients.get(&id) else {
            return;
        };
        let (name, root, user, stopping) = (
            c.name.clone(),
            c.root.clone(),
            c.config.user,
            c.state == State::Stopping,
        );
        match input {
            LspIn::SpawnFailed(e) => {
                eprintln!("lsp: {name}: {e}");
                if user {
                    self.lsp_message(id, &format!("lsp: {name}: {e}"), true);
                }
                self.lsp.failed.insert((name, root));
                self.client_gone(id);
            }
            LspIn::Exited(status) => {
                eprintln!("lsp: {name} exited ({status})");
                if !stopping {
                    self.lsp_message(id, &format!("lsp: {name} exited ({status})"), true);
                    self.lsp.failed.insert((name, root));
                }
                self.client_gone(id);
            }
            LspIn::Message(m) => self.lsp_handle(id, m),
            LspIn::Decoded { req_id, result } => self.apply_decoded_reply(id, req_id, result),
        }
    }

    /// Forgets a client whose process is gone, and its diagnostics.
    fn client_gone(&mut self, id: ClientId) {
        self.lsp.clients.remove(&id);
        // Its decoration requests won't be answered: ask whoever is left.
        self.lsp.deco.clear();
        // A code action round waiting on it ends without it.
        let rounds: Vec<(WindowId, u64)> = self
            .lsp
            .actions
            .iter()
            .filter(|(_, r)| r.waiting.contains(&id))
            .map(|(w, r)| (*w, r.round))
            .collect();
        for (w, round) in rounds {
            self.code_action_reply(id, w, round, Ok(Value::Null));
        }
        // A write waiting on its formatting goes ahead.
        let parked: Vec<BufferId> = self
            .lsp
            .parked
            .iter()
            .filter(|(_, p)| p.client == id)
            .map(|(b, _)| *b)
            .collect();
        for b in parked {
            self.finish_parked(b);
        }
        let ids: Vec<BufferId> = self.buffers_iter().map(|b| b.id).collect();
        for b in ids {
            if let Some(b) = self.buffer_mut(b) {
                b.diagnostics_mut().retain(|d| d.client != id);
            }
        }
    }

    /// `textDocument/publishDiagnostics`: replaces the client's set for
    /// that document, unless it is for an older version than was sent.
    fn publish_diagnostics(&mut self, id: ClientId, params: &Value) {
        let Some(c) = self.lsp.clients.get(&id) else {
            return;
        };
        let Some(path) = params
            .get("uri")
            .and_then(Value::as_str)
            .and_then(uri_to_path)
        else {
            return;
        };
        let Some((&buf, doc)) = c
            .docs
            .iter()
            .find(|(_, d)| d.path == path)
            .or_else(|| c.docs.iter().find(|(_, d)| same_file(&d.path, &path)))
        else {
            return;
        };
        if let Some(v) = params.get("version").and_then(Value::as_i64)
            && v != i64::from(doc.version)
        {
            return;
        }
        let enc = c.encoding;
        let Some(b) = self.buffer_mut(buf) else {
            return;
        };
        let list = params.get("diagnostics").and_then(Value::as_array);
        let mut new: Vec<Diagnostic> = list
            .into_iter()
            .flatten()
            .filter_map(|d| {
                let range: LspRange = serde_json::from_value(d.get("range")?.clone()).ok()?;
                let code = match d.get("code") {
                    Some(Value::String(s)) => Some(s.clone()),
                    Some(Value::Number(n)) => Some(n.to_string()),
                    _ => None,
                };
                Some(Diagnostic {
                    range: range_to_chars(&b.text, range, enc),
                    severity: Severity::from_lsp(d.get("severity").and_then(Value::as_i64)),
                    message: d
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    source: d.get("source").and_then(Value::as_str).map(str::to_string),
                    code,
                    client: id,
                })
            })
            .collect();
        let diags = b.diagnostics_mut();
        diags.retain(|d| d.client != id);
        diags.append(&mut new);
        diags.sort_by_key(|d| d.range.start);
    }

    fn lsp_handle(&mut self, id: ClientId, m: Message) {
        match m {
            Message::Response {
                id: Id::Num(n),
                result,
            } => {
                let Some(c) = self.lsp.clients.get_mut(&id) else {
                    return;
                };
                if let Some((p, _)) = c.pending.remove(&n) {
                    self.lsp_reply(id, p, result);
                }
            }
            Message::Response { .. } => {}
            Message::Request {
                id: rid,
                method,
                params,
            } => {
                let result = self.lsp_server_request(id, &method, &params);
                if let Some(c) = self.lsp.clients.get_mut(&id) {
                    c.reply(rid, result);
                }
            }
            Message::Notification { method, params } => self.lsp_notification(id, &method, params),
        }
    }

    fn lsp_reply(&mut self, id: ClientId, pending: Pending, result: Result<Value, RpcError>) {
        let name = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        match pending {
            Pending::Initialize => match result {
                Ok(v) => {
                    if let Some(c) = self.lsp.clients.get_mut(&id) {
                        c.initialized(&v);
                    }
                }
                Err(e) => {
                    self.lsp_message(id, &format!("lsp: {name}: initialize: {}", e.message), true);
                    if let Some(c) = self.lsp.clients.get(&id) {
                        self.lsp.failed.insert((c.name.clone(), c.root.clone()));
                    }
                    self.lsp.stop(id);
                }
            },
            Pending::Shutdown => {}
            Pending::WillRename { w, moved } => match result {
                Ok(v) => self.will_rename_reply(id, w, &moved, v),
                Err(e) => self.lsp_error(w, &name, "rename files", &e),
            },
            Pending::SemanticTokens { buf, version } => {
                let v = result.unwrap_or(Value::Null);
                self.semantic_tokens_reply(id, buf, version, &v);
            }
            Pending::InlayHints { buf, version } => {
                let v = result.unwrap_or(Value::Null);
                self.inlay_hints_reply(id, buf, version, &v);
            }
            Pending::References {
                w,
                buf,
                version,
                cursor,
            } => {
                if let Ok(v) = result {
                    self.references_reply(id, w, (buf, version, cursor), &v);
                }
            }
            Pending::Hover {
                w,
                buf,
                version,
                cursor,
            } => match result {
                Ok(v) => self.hover_reply(w, buf, version, cursor, &v),
                Err(e) => self.lsp_error(w, &name, "hover", &e),
            },
            Pending::Completion {
                w,
                buf,
                start,
                cursor,
            } => match result {
                Ok(v) => self.completion_reply(id, w, buf, start, cursor, &v),
                Err(e) => self.lsp_error(w, &name, "completion", &e),
            },
            Pending::CompletionResolve { w, idx } => {
                if let Ok(v) = result {
                    self.completion_resolved(w, idx, v);
                }
            }
            Pending::Signature { w, buf } => {
                if let Ok(v) = result {
                    self.signature_reply(w, buf, &v);
                }
            }
            Pending::PrepareRename {
                w,
                buf,
                version,
                cursor,
            } => match result {
                Ok(v) => self.prepare_rename_reply(id, w, (buf, version, cursor), &v),
                Err(e) => self.lsp_error(w, &name, "rename", &e),
            },
            Pending::Rename { w } => match result {
                Ok(v) => self.rename_reply(id, w, &v),
                Err(e) => self.lsp_error(w, &name, "rename", &e),
            },
            Pending::CodeAction { w, round } => self.code_action_reply(id, w, round, result),
            Pending::ResolveAction { w } => match result {
                Ok(v) => self.apply_code_action(w, id, &v),
                Err(e) => self.lsp_error(w, &name, "code action", &e),
            },
            Pending::ExecuteCommand { w } => {
                if let Err(e) = result {
                    self.lsp_error(w, &name, "command", &e);
                }
            }
            Pending::Highlight {
                w,
                buf,
                version,
                cursor,
            } => match result {
                Ok(v) => self.highlight_reply(id, w, (buf, version, cursor), &v),
                Err(e) => self.lsp_error(w, &name, "references", &e),
            },
            Pending::Format { w, buf, version } => {
                let error = match result {
                    Ok(v) => self.format_reply(id, buf, version, &v),
                    Err(e) => Some(format!("lsp: {name}: format: {}", e.message)),
                };
                // The write's message must not hide why it is unformatted.
                self.finish_parked(buf);
                if let Some(e) = error
                    && self.window(w).is_some()
                {
                    self.push_error(w, e);
                }
            }
            Pending::Goto { w, kind } => match result {
                Ok(v) => self.goto_reply(id, w, kind, &v),
                Err(e) => self.lsp_error(w, &name, kind.label(), &e),
            },
            Pending::Items { w, list, doc, kind } => match result {
                Ok(v) => self.items_reply(id, w, (list, doc), kind, &v),
                Err(e) => {
                    if let Some(l) = self.buffer_mut(list).and_then(|b| b.items.as_mut()) {
                        l.running = false;
                    }
                    self.lsp_error(w, &name, kind.label(), &e)
                }
            },
        }
    }

    fn lsp_error(&mut self, w: WindowId, name: &str, what: &str, e: &RpcError) {
        if self.window(w).is_some() {
            self.push_error(w, format!("lsp: {name}: {what}: {}", e.message));
        }
    }

    /// The first client with `buf` open that supports `provider`; the
    /// error names the feature as `label`. Documents are synced first, so
    /// a request that follows sees the text as it is now (the key that
    /// triggered it included), not as of the last render.
    pub(crate) fn lsp_client_for(
        &mut self,
        buf: BufferId,
        provider: &str,
        label: &str,
    ) -> Result<ClientId, String> {
        self.update_lsp();
        let mut starting = false;
        for c in self.lsp.clients.values() {
            if !c.docs.contains_key(&buf) {
                continue;
            }
            match c.state {
                State::Running if c.supports(provider) => return Ok(c.id),
                State::Initializing => starting = true,
                _ => {}
            }
        }
        Err(if starting {
            "the language server is still starting".to_string()
        } else {
            format!("no language server supports {label}")
        })
    }

    /// `{textDocument, position}` for the primary cursor of `w` on `id`.
    pub(crate) fn lsp_position_params(&self, w: WindowId, id: ClientId) -> Value {
        let buf = self.focused_buffer(w);
        let c = &self.lsp.clients[&id];
        let b = self.buffer(buf).expect("pane buffer exists");
        let pane = self
            .pane(self.focused_pane_id(w))
            .expect("focused pane exists");
        let pos = char_to_position(&b.text, pane.selection.primary().cursor(), c.encoding);
        json!({
            "textDocument": { "uri": c.docs[&buf].uri },
            "position": pos,
        })
    }

    /// `g d` and friends.
    pub(crate) fn lsp_goto(&mut self, w: WindowId, kind: GotoKind) -> Result<(), String> {
        let buf = self.focused_buffer(w);
        let id = self.lsp_client_for(buf, kind.provider(), kind.label())?;
        let params = self.lsp_position_params(w, id);
        let c = self.lsp.clients.get_mut(&id).expect("client exists");
        c.request(kind.method(), params, Pending::Goto { w, kind });
        Ok(())
    }

    /// `space k`.
    pub(crate) fn lsp_hover(&mut self, w: WindowId) -> Result<(), String> {
        let buf = self.focused_buffer(w);
        let id = self.lsp_client_for(buf, "hoverProvider", "hover")?;
        let params = self.lsp_position_params(w, id);
        let (version, cursor) = self.cursor_state(w);
        let c = self.lsp.clients.get_mut(&id).expect("client exists");
        c.request(
            "textDocument/hover",
            params,
            Pending::Hover {
                w,
                buf,
                version,
                cursor,
            },
        );
        Ok(())
    }

    /// The focused buffer's version and the primary cursor of `w`.
    pub(crate) fn cursor_state(&self, w: WindowId) -> (i32, usize) {
        let buf = self.focused_buffer(w);
        let version = self.buffer(buf).map_or(0, |b| b.version);
        let pane = self
            .pane(self.focused_pane_id(w))
            .expect("focused pane exists");
        (version, pane.selection.primary().cursor())
    }

    fn hover_reply(&mut self, w: WindowId, buf: BufferId, version: i32, cursor: usize, v: &Value) {
        if self.window(w).is_none()
            || self.focused_buffer(w) != buf
            || self.cursor_state(w) != (version, cursor)
        {
            return;
        }
        let text = hover_text(v.get("contents").unwrap_or(&Value::Null));
        let lines = markdown_to_lines(&text);
        if lines.is_empty() {
            self.set_message(w, "no hover information", false);
            return;
        }
        if let Some(win) = self.window_mut(w) {
            win.popup = Some(Popup::new(lines));
        }
    }

    /// `:format`.
    pub(crate) fn lsp_format(&mut self, w: WindowId) -> Result<(), String> {
        let buf = self.focused_buffer(w);
        let id = self.lsp_client_for(buf, "documentFormattingProvider", "formatting")?;
        self.request_format(w, buf, id, None);
        Ok(())
    }

    /// `=`: formats the (single) selection.
    pub(crate) fn lsp_format_selection(&mut self, w: WindowId) -> Result<(), String> {
        let pane = self
            .pane(self.focused_pane_id(w))
            .expect("focused pane exists");
        if pane.selection.ranges().len() > 1 {
            return Err("format: one selection only".to_string());
        }
        let r = pane.selection.primary();
        let buf = self.focused_buffer(w);
        let id = self.lsp_client_for(buf, "documentRangeFormattingProvider", "range formatting")?;
        self.request_format(w, buf, id, Some(r.from()..r.to()));
        Ok(())
    }

    /// Asks client `id` (already synced, with `buf` open) to format the
    /// whole document, or the chars of `range`.
    fn request_format(
        &mut self,
        w: WindowId,
        buf: BufferId,
        id: ClientId,
        range: Option<std::ops::Range<usize>>,
    ) {
        let opts = self.buffer_options(w, buf);
        let indent = opts.indent_width;
        let Some(b) = self.buffer(buf) else { return };
        let (version, text) = (b.version, b.text.clone());
        let Some(c) = self.lsp.clients.get_mut(&id) else {
            return;
        };
        let Some(doc) = c.docs.get(&buf) else { return };
        let mut params = json!({
            "textDocument": { "uri": doc.uri },
            "options": { "tabSize": indent, "insertSpaces": opts.expandtab },
        });
        let method = match range {
            Some(r) => {
                params["range"] = json!(chars_to_range(&text, r, c.encoding));
                "textDocument/rangeFormatting"
            }
            None => "textDocument/formatting",
        };
        c.request(method, params, Pending::Format { w, buf, version });
    }

    /// Format on save: if a client of `buf` formats on save, asks it to
    /// format and parks the write until the reply. A write already parked
    /// is released instead (written unformatted by the caller).
    pub(crate) fn park_write(
        &mut self,
        w: WindowId,
        buf: BufferId,
        path: Option<PathBuf>,
        close: Option<bool>,
    ) -> bool {
        if self.lsp.parked.remove(&buf).is_some() {
            return false;
        }
        // Synced first, so the document is open under its current path.
        self.update_lsp();
        let client = self.lsp.clients.values().find(|c| {
            c.state == State::Running
                && c.config.format_on_save
                && c.docs.contains_key(&buf)
                && c.supports("documentFormattingProvider")
        });
        let Some(client) = client.map(|c| c.id) else {
            return false;
        };
        self.request_format(w, buf, client, None);
        self.lsp.parked.insert(
            buf,
            ParkedWrite {
                w,
                path,
                close,
                client,
            },
        );
        self.set_message(w, "formatting…", false);
        true
    }

    /// Applies a formatting reply to `buf`; the error to show, if any.
    fn format_reply(
        &mut self,
        id: ClientId,
        buf: BufferId,
        version: i32,
        v: &Value,
    ) -> Option<String> {
        let enc = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.encoding)
            .unwrap_or_default();
        let b = self.buffer(buf)?;
        if b.version != version {
            return Some("format: buffer changed, not applied".to_string());
        }
        match text_edits(&b.text, v, enc) {
            Ok(cs) => {
                self.edit_buffer(buf, cs);
                None
            }
            Err(e) => Some(format!("format: {e}")),
        }
    }

    /// Runs the write parked for `buf`, if any, then its close.
    fn finish_parked(&mut self, buf: BufferId) {
        let Some(p) = self.lsp.parked.remove(&buf) else {
            return;
        };
        let w = self.window(p.w).map(|_| p.w);
        if let Err(e) = self.write_buffer(w, buf, p.path) {
            if let Some(w) = w {
                self.push_error(w, e.to_string());
            }
            return;
        }
        if let (Some(w), Some(force)) = (w, p.close)
            && self.focused_buffer(w) == buf
            && let Err(e) = self.apply(w, crate::core::action::Action::ClosePane { force })
        {
            self.push_error(w, e.to_string());
        }
    }

    /// Goes to the first location of a goto reply.
    fn goto_reply(&mut self, id: ClientId, w: WindowId, kind: GotoKind, v: &Value) {
        if self.window(w).is_none() {
            return;
        }
        let enc = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.encoding)
            .unwrap_or_default();
        let locations = locations(v);
        let Some((uri, range)) = locations.first() else {
            self.set_message(w, format!("no {} found", kind.label()), false);
            return;
        };
        // Several: a picker lists them (falling back to the first).
        let mut picker_error = None;
        if locations.len() > 1 {
            let doc = self.focused_buffer(w);
            let items = self.lsp_list(id, w, doc, ItemsKind::Goto(kind), v);
            let list = self.create_scratch(Some(format!("{}s", kind.label())), true);
            self.set_items(list, items);
            let chunk = format!(
                "require('neo.picker').pick({{ source = 'locations', buf = {}, title = {:?} }})",
                list.0,
                format!("{}s", kind.label())
            );
            match self.run_lua(w, crate::lua::LuaCall::Chunk(chunk)) {
                Ok(()) => return,
                Err(e) => {
                    self.remove_buffer(list);
                    picker_error = Some(e.to_string());
                }
            }
        }
        let Some(path) = uri_to_path(uri) else {
            self.push_error(w, format!("lsp: can't open {uri}"));
            return;
        };
        self.push_jump(w);
        let buf = match self.open_file(w, &path) {
            Ok(b) => b,
            Err(e) => {
                self.push_error(w, format!("open {}: {e}", path.display()));
                return;
            }
        };
        let b = self.buffer(buf).expect("just opened");
        let span = range_to_chars(&b.text, *range, enc);
        let len = b.text.len_chars();
        let r = if span.end > span.start {
            Range::new(span.start, span.end)
        } else {
            Range::point(span.start, len)
        };
        self.go_to(w, buf, Selection::single(r));
        self.ensure_cursor_visible(w);
        if let Some(e) = picker_error {
            self.push_error(w, e);
        }
    }

    fn lsp_server_request(
        &mut self,
        id: ClientId,
        method: &str,
        params: &Value,
    ) -> Result<Value, RpcError> {
        match method {
            "workspace/configuration" => {
                let c = self.lsp.clients.get(&id).expect("client exists");
                let items = params.get("items").and_then(Value::as_array);
                Ok(Value::Array(
                    items
                        .into_iter()
                        .flatten()
                        .map(|item| c.configuration(item.get("section").and_then(Value::as_str)))
                        .collect(),
                ))
            }
            "client/registerCapability"
            | "client/unregisterCapability"
            | "window/workDoneProgress/create" => Ok(Value::Null),
            "window/showDocument" => Ok(json!({ "success": self.show_document(id, params) })),
            "window/showMessageRequest" => {
                self.lsp_notification(id, "window/showMessage", params.clone());
                Ok(Value::Null)
            }
            "workspace/applyEdit" => {
                let w = self.client_windows(id).first().copied();
                let edit = params.get("edit").unwrap_or(&Value::Null);
                Ok(match self.apply_workspace_edit(w, id, edit) {
                    Ok(_) => json!({ "applied": true }),
                    Err(e) => {
                        if let Some(w) = w {
                            self.push_error(w, format!("lsp: edit: {e}"));
                        }
                        json!({ "applied": false, "failureReason": e })
                    }
                })
            }
            "workspace/workspaceFolders" => {
                let c = self.lsp.clients.get(&id).expect("client exists");
                Ok(json!([{ "uri": path_to_uri(&c.root), "name": c.name }]))
            }
            _ => Err(RpcError {
                code: METHOD_NOT_FOUND,
                message: format!("{method} is not supported"),
            }),
        }
    }

    /// `window/showDocument`: opens the file in a window of the client
    /// (recording a jump) and selects `selection`. External documents
    /// (URLs) aren't opened.
    fn show_document(&mut self, id: ClientId, params: &Value) -> bool {
        if params.get("external").and_then(Value::as_bool) == Some(true) {
            return false;
        }
        let Some(path) = params
            .get("uri")
            .and_then(Value::as_str)
            .and_then(uri_to_path)
        else {
            return false;
        };
        let Some(w) = self.client_windows(id).first().copied() else {
            return false;
        };
        self.push_jump(w);
        let Ok(buf) = self.open_file(w, &path) else {
            return false;
        };
        let enc = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.encoding)
            .unwrap_or_default();
        if let Some(r) = params
            .get("selection")
            .and_then(|r| serde_json::from_value::<LspRange>(r.clone()).ok())
        {
            let text = &self.buffer(buf).expect("just opened").text;
            let (span, len) = (range_to_chars(text, r, enc), text.len_chars());
            let r = if span.end > span.start {
                Range::new(span.start, span.end)
            } else {
                Range::point(span.start, len)
            };
            self.go_to(w, buf, Selection::single(r));
        }
        self.ensure_cursor_visible(w);
        true
    }

    fn lsp_notification(&mut self, id: ClientId, method: &str, params: Value) {
        let name = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        match method {
            "window/showMessage" => {
                let kind = params.get("type").and_then(Value::as_i64).unwrap_or(4);
                let text = params.get("message").and_then(Value::as_str).unwrap_or("");
                let line = text.lines().next().unwrap_or("");
                eprintln!("lsp {name}: {text}");
                // Errors stay on the message line (and in the error list);
                // warnings and infos become toasts with their whole text.
                use crate::core::notify::{Level, TOAST_TIMEOUT};
                let level = match kind {
                    1 => {
                        self.lsp_message(id, &format!("lsp: {name}: {line}"), true);
                        return;
                    }
                    2 => Level::Warn,
                    3 => Level::Info,
                    _ => return,
                };
                for w in self.client_windows(id) {
                    let title = Some(format!("lsp: {name}"));
                    self.toast(w, text, level, title, TOAST_TIMEOUT);
                }
            }
            "textDocument/publishDiagnostics" => self.publish_diagnostics(id, &params),
            "$/progress" => {
                if let Some(c) = self.lsp.clients.get_mut(&id) {
                    c.on_progress(&params);
                }
            }
            "window/logMessage" => {
                let text = params.get("message").and_then(Value::as_str).unwrap_or("");
                eprintln!("lsp {name}: {text}");
            }
            _ => {}
        }
    }

    /// The (server, root) pairs serving `buf`, whether running or not.
    fn lsp_pairs(&mut self, buf: BufferId) -> Vec<(String, PathBuf)> {
        let Some(path) = self.buffer(buf).and_then(|b| b.path.clone()) else {
            return Vec::new();
        };
        let filetypes = Filetypes::merged(&self.config.filetype, &self.lua_layer.filetype);
        let first_line = self.buffer(buf).map(|b| b.line(0));
        let Some(lang) = filetypes.detect(&path, first_line.as_deref()) else {
            return Vec::new();
        };
        let fallback = self.fallback_root(buf, &path);
        self.lsp_servers()
            .values()
            .filter(|c| c.languages.contains(&lang))
            .map(|server| {
                let root = self.lsp.root_for(&path, server, &fallback);
                (server.name.clone(), root)
            })
            .collect()
    }

    /// `:lsp-info`: each server of the focused buffer with its state.
    pub(crate) fn lsp_info(&mut self, w: WindowId) {
        let buf = self.focused_buffer(w);
        let pairs = self.lsp_pairs(buf);
        if pairs.is_empty() {
            self.set_message(w, "no language server for this buffer", false);
            return;
        }
        let parts: Vec<String> = pairs
            .into_iter()
            .map(|(name, root)| {
                let client = self
                    .lsp
                    .find(&name, &root)
                    .and_then(|id| self.lsp.clients.get(&id));
                let state = match client {
                    Some(c) if c.state == State::Initializing => "starting".to_string(),
                    Some(c) if !c.progress.is_empty() => {
                        let work: Vec<String> =
                            c.progress.values().map(|p| p.to_string()).collect();
                        format!("running, {}", work.join(", "))
                    }
                    Some(_) => "running".to_string(),
                    None if self.lsp.failed.contains(&(name.clone(), root.clone())) => {
                        "failed".to_string()
                    }
                    None if self.lsp.stopped.contains(&(name.clone(), root.clone())) => {
                        "stopped".to_string()
                    }
                    None => "not started".to_string(),
                };
                format!("{name}: {state} ({})", root.display())
            })
            .collect();
        self.set_message(w, parts.join("; "), false);
    }

    /// The (server, root) pairs `:lsp-stop`/`:lsp-restart` act on: those
    /// of the focused buffer, or every one named `name`.
    fn lsp_targets(&mut self, w: WindowId, name: Option<&str>) -> Vec<(String, PathBuf)> {
        match name {
            None => {
                let buf = self.focused_buffer(w);
                self.lsp_pairs(buf)
            }
            Some(name) => {
                let mut out: BTreeSet<(String, PathBuf)> = self
                    .lsp
                    .clients
                    .values()
                    .filter(|c| c.name == name && c.state != State::Stopping)
                    .map(|c| (c.name.clone(), c.root.clone()))
                    .collect();
                out.extend(
                    self.lsp
                        .failed
                        .iter()
                        .chain(&self.lsp.stopped)
                        .filter(|(n, _)| n == name)
                        .cloned(),
                );
                out.into_iter().collect()
            }
        }
    }

    /// `:lsp-stop [name]`.
    pub(crate) fn lsp_stop_cmd(&mut self, w: WindowId, name: Option<&str>) -> Result<(), String> {
        let targets = self.lsp_targets(w, name);
        let mut n = 0;
        for (name, root) in targets {
            if let Some(id) = self.lsp.find(&name, &root) {
                self.lsp.stop(id);
                n += 1;
            }
            self.lsp.stopped.insert((name, root));
        }
        if n == 0 {
            return Err("no language server running".to_string());
        }
        self.set_message(w, format!("stopped {n} language server(s)"), false);
        Ok(())
    }

    /// `:lsp-restart [name]`: stops what runs, and lets `update_lsp`
    /// start fresh clients, failed or stopped ones included.
    pub(crate) fn lsp_restart_cmd(
        &mut self,
        w: WindowId,
        name: Option<&str>,
    ) -> Result<(), String> {
        let targets = self.lsp_targets(w, name);
        if targets.is_empty() {
            return Err("no language server for this buffer".to_string());
        }
        for (name, root) in &targets {
            if let Some(id) = self.lsp.find(name, root) {
                self.lsp.stop(id);
            }
            let key = (name.clone(), root.clone());
            self.lsp.failed.remove(&key);
            self.lsp.stopped.remove(&key);
        }
        self.set_message(
            w,
            format!("restarting {} language server(s)", targets.len()),
            false,
        );
        Ok(())
    }
}

/// Opens, changes or saves `s` on `c` as needed.
fn sync_doc(c: &mut Client, s: &Snap) {
    let enc = c.encoding;
    let (sync_kind, save) = (c.sync_kind(), c.save_wanted());
    let Some(d) = c.docs.get_mut(&s.id) else {
        let uri = path_to_uri(&s.path);
        c.notify(
            "textDocument/didOpen",
            json!({ "textDocument": {
                "uri": uri,
                "languageId": language_id(&s.lang),
                "version": s.version,
                "text": s.text.to_string(),
            }}),
        );
        c.docs.insert(
            s.id,
            Doc {
                uri,
                path: s.path.clone(),
                lang: s.lang.clone(),
                version: s.version,
                save_count: s.save_count,
            },
        );
        return;
    };
    let uri = d.uri.clone();
    let changed = d.version != s.version;
    let saved = d.save_count != s.save_count;
    d.version = s.version;
    d.save_count = s.save_count;
    if changed && sync_kind != 0 {
        let changes: Vec<ContentChange> = match (&s.sync, sync_kind) {
            (Some((old, cs)), 2) => content_changes(old, cs, enc),
            _ => vec![ContentChange {
                range: None,
                text: s.text.to_string(),
            }],
        };
        c.notify(
            "textDocument/didChange",
            json!({
                "textDocument": { "uri": uri, "version": s.version },
                "contentChanges": changes,
            }),
        );
    }
    if saved && let Some(include_text) = save {
        let mut params = json!({ "textDocument": { "uri": uri } });
        if include_text {
            params["text"] = Value::String(s.text.to_string());
        }
        c.notify("textDocument/didSave", params);
    }
}
