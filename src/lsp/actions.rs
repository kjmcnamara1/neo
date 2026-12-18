//! Signature help, rename, code actions and select references.

use serde_json::{Value, json};

use super::client::State;
use super::jsonrpc::RpcError;
use super::position::{chars_to_range, range_to_chars};
use super::{ClientId, LspRange, Pending};
use crate::core::action::ActionError;
use crate::core::ids::{BufferId, WindowId};
use crate::core::menu::{Menu, MenuItem, MenuSource};
use crate::core::mode::Mode;
use crate::core::popup::{Popup, markdown_to_lines};
use crate::core::prompt::{Prompt, PromptKind};
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;
use crate::core::text::{CharClass, char_class, crlf_safe};

/// Code action replies being collected for a window.
#[derive(Clone, Debug, Default)]
pub struct ActionRequest {
    pub round: u64,
    /// The clients whose replies are still to come.
    pub waiting: std::collections::BTreeSet<ClientId>,
    pub items: Vec<(ClientId, Value)>,
    /// The menu has been shown (closing it then abandons the rest).
    pub shown: bool,
}

/// A `string | MarkupContent` documentation value as plain lines.
fn doc_lines(v: Option<&Value>) -> Vec<String> {
    match v {
        Some(Value::String(s)) => markdown_to_lines(s),
        Some(Value::Object(o)) => {
            markdown_to_lines(o.get("value").and_then(Value::as_str).unwrap_or(""))
        }
        _ => Vec::new(),
    }
}

/// The char range of parameter `p` in signature `label`: a string label
/// is its first occurrence, `[start, end]` are UTF-16 offsets.
fn parameter_span(label: &str, p: &Value) -> Option<std::ops::Range<usize>> {
    match p.get("label")? {
        Value::String(s) if !s.is_empty() => {
            let byte = label.find(s.as_str())?;
            let start = label[..byte].chars().count();
            Some(start..start + s.chars().count())
        }
        Value::Array(pair) => {
            let (a, b) = (
                pair.first()?.as_u64()? as usize,
                pair.get(1)?.as_u64()? as usize,
            );
            let to_char = |units: usize| {
                let mut n = 0;
                label
                    .chars()
                    .take_while(|c| {
                        n += c.len_utf16();
                        n <= units
                    })
                    .count()
            };
            Some(to_char(a)..to_char(b))
        }
        _ => None,
    }
}

/// The popup for a `SignatureHelp` reply, or `None` when it has none.
pub fn signature_popup(v: &Value) -> Option<Popup> {
    let sigs = v.get("signatures")?.as_array()?;
    let active = v
        .get("activeSignature")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let sig = sigs.get(active).or(sigs.first())?;
    let label = sig.get("label")?.as_str()?.to_string();
    let param = sig
        .get("activeParameter")
        .or_else(|| v.get("activeParameter"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let emphasis = sig
        .get("parameters")
        .and_then(Value::as_array)
        .and_then(|ps| ps.get(param))
        .and_then(|p| parameter_span(&label, p))
        .map(|r| (0, r));
    let mut lines = vec![label];
    let docs = doc_lines(sig.get("documentation"));
    if !docs.is_empty() {
        lines.push(String::new());
        lines.extend(docs);
    }
    Some(Popup {
        lines,
        emphasis,
        groups: false,
    })
}

impl Session {
    /// `alt-k` in Insert mode: closes the signature popup, or asks for it.
    pub(crate) fn signature_toggle(&mut self, w: WindowId) -> Result<(), String> {
        let win = self.window_mut(w).expect("window exists");
        if win.signature.take().is_some() {
            return Ok(());
        }
        let buf = self.focused_buffer(w);
        let id = self.lsp_client_for(buf, "signatureHelpProvider", "signature help")?;
        let mut params = self.lsp_position_params(w, id);
        params["context"] = json!({ "triggerKind": 1, "isRetrigger": false });
        let c = self.lsp.clients.get_mut(&id).expect("client exists");
        c.request(
            "textDocument/signatureHelp",
            params,
            Pending::Signature { w, buf },
        );
        Ok(())
    }

    /// After text changed in Insert mode (`typed` is the char inserted,
    /// if any): asks for signature help on a trigger character, or again
    /// while the popup is open.
    pub(crate) fn signature_on_change(&mut self, w: WindowId, typed: Option<char>) {
        let buf = self.focused_buffer(w);
        let Ok(id) = self.lsp_client_for(buf, "signatureHelpProvider", "signature help") else {
            return;
        };
        let open = self.window(w).is_some_and(|win| win.signature.is_some());
        let caps = &self.lsp.clients[&id].caps["signatureHelpProvider"];
        let listed = |key: &str, c: char| {
            caps[key].as_array().is_some_and(|l| {
                l.iter()
                    .any(|t| t.as_str() == Some(c.encode_utf8(&mut [0; 4])))
            })
        };
        let trigger =
            typed.filter(|&c| listed("triggerCharacters", c) || listed("retriggerCharacters", c));
        if trigger.is_none() && !open {
            return;
        }
        let mut params = self.lsp_position_params(w, id);
        params["context"] = match trigger {
            Some(c) => {
                json!({ "triggerKind": 2, "triggerCharacter": c.to_string(), "isRetrigger": open })
            }
            None => json!({ "triggerKind": 3, "isRetrigger": open }),
        };
        let c = self.lsp.clients.get_mut(&id).expect("client exists");
        c.request(
            "textDocument/signatureHelp",
            params,
            Pending::Signature { w, buf },
        );
    }

    pub(crate) fn signature_reply(&mut self, w: WindowId, buf: BufferId, v: &Value) {
        let live = self.window(w).is_some_and(|win| win.mode == Mode::Insert)
            && self.focused_buffer(w) == buf;
        if !live {
            return;
        }
        let popup = signature_popup(v);
        self.window_mut(w).expect("window exists").signature = popup;
    }
}

/// The LSP form of a stored diagnostic, for a code action's context.
fn diagnostic_json(d: &crate::core::diagnostic::Diagnostic, range: LspRange) -> Value {
    let mut v = json!({
        "range": range,
        "severity": d.severity as u8,
        "message": d.message,
    });
    if let Some(s) = &d.source {
        v["source"] = json!(s);
    }
    if let Some(c) = &d.code {
        v["code"] = json!(c);
    }
    v
}

impl Session {
    /// The word around the primary cursor, for the rename prompt.
    fn word_at_cursor(&self, w: WindowId) -> String {
        let buf = self.focused_buffer(w);
        let text = &self.buffer(buf).expect("pane buffer exists").text;
        let pane = self
            .pane(self.focused_pane_id(w))
            .expect("focused pane exists");
        let len = text.len_chars();
        let at = pane.selection.primary().cursor().min(len);
        let word = |i: usize| i < len && char_class(text.char(i)) == CharClass::Word;
        if !word(at) {
            return String::new();
        }
        let (mut a, mut b) = (at, at);
        while a > 0 && word(a - 1) {
            a -= 1;
        }
        while word(b) {
            b += 1;
        }
        text.slice(a..b).to_string()
    }

    /// `space r`: a prompt prefilled with the word under the cursor.
    /// With a server that offers `prepareRename`, it is asked first (it
    /// can refuse the position and suggest the name to edit).
    pub(crate) fn rename_prompt(&mut self, w: WindowId) -> Result<(), String> {
        let buf = self.focused_buffer(w);
        let id = self.lsp_client_for(buf, "renameProvider", "rename")?;
        let prepare =
            self.lsp.clients[&id].caps["renameProvider"]["prepareProvider"].as_bool() == Some(true);
        if !prepare {
            let word = self.word_at_cursor(w);
            self.open_rename_prompt(w, word);
            return Ok(());
        }
        let params = self.lsp_position_params(w, id);
        let (version, cursor) = self.cursor_state(w);
        let c = self.lsp.clients.get_mut(&id).expect("client exists");
        c.request(
            "textDocument/prepareRename",
            params,
            Pending::PrepareRename {
                w,
                buf,
                version,
                cursor,
            },
        );
        Ok(())
    }

    fn open_rename_prompt(&mut self, w: WindowId, name: String) {
        let mut prompt = Prompt::new(PromptKind::Rename);
        prompt.label = "rename: ".to_string();
        prompt.cursor = name.chars().count();
        prompt.line = name;
        if let Some(win) = self.window_mut(w) {
            win.prompt = Some(prompt);
        }
    }

    /// `null` refuses; a range or `{range, placeholder}` names the text to
    /// rename; `{defaultBehavior}` means the word under the cursor.
    pub(crate) fn prepare_rename_reply(
        &mut self,
        id: ClientId,
        w: WindowId,
        (buf, version, cursor): (BufferId, i32, usize),
        v: &Value,
    ) {
        if self.window(w).is_none()
            || self.focused_buffer(w) != buf
            || self.cursor_state(w) != (version, cursor)
        {
            return;
        }
        if v.is_null() {
            self.set_message(w, "nothing to rename here", true);
            return;
        }
        let name = if let Some(p) = v.get("placeholder").and_then(Value::as_str) {
            p.to_string()
        } else if let Some(r) = v
            .get("range")
            .or_else(|| v.get("start").is_some().then_some(v))
            .and_then(|r| serde_json::from_value::<LspRange>(r.clone()).ok())
        {
            let enc = self
                .lsp
                .clients
                .get(&id)
                .map(|c| c.encoding)
                .unwrap_or_default();
            let text = &self.buffer(buf).expect("pane buffer exists").text;
            text.slice(range_to_chars(text, r, enc)).to_string()
        } else {
            self.word_at_cursor(w)
        };
        self.open_rename_prompt(w, name);
    }

    /// `:rename <name>` (and the prompt's submit).
    pub(crate) fn lsp_rename(&mut self, w: WindowId, name: &str) -> Result<(), String> {
        if name.trim().is_empty() {
            return Err("rename: empty name".to_string());
        }
        let buf = self.focused_buffer(w);
        let id = self.lsp_client_for(buf, "renameProvider", "rename")?;
        let mut params = self.lsp_position_params(w, id);
        params["newName"] = json!(name.trim());
        let c = self.lsp.clients.get_mut(&id).expect("client exists");
        c.request("textDocument/rename", params, Pending::Rename { w });
        Ok(())
    }

    pub(crate) fn rename_reply(&mut self, id: ClientId, w: WindowId, v: &Value) {
        if self.window(w).is_none() {
            return;
        }
        if v.is_null() {
            self.set_message(w, "nothing to rename", false);
            return;
        }
        match self.apply_workspace_edit(Some(w), id, v) {
            Ok(a) => {
                let mut msg = format!("renamed in {} file(s)", a.files);
                if a.hidden > 0 {
                    msg.push_str("; :wa to save");
                }
                self.set_message(w, msg, false);
            }
            Err(e) => self.push_error(w, format!("rename: {e}")),
        }
    }

    /// `space a`: asks every server of the buffer that offers code actions
    /// for those at the primary selection.
    pub(crate) fn lsp_code_action(&mut self, w: WindowId) -> Result<(), String> {
        let buf = self.focused_buffer(w);
        self.lsp_client_for(buf, "codeActionProvider", "code actions")?;
        let ids: Vec<ClientId> = self
            .lsp
            .clients
            .values()
            .filter(|c| {
                c.state == State::Running
                    && c.docs.contains_key(&buf)
                    && c.supports("codeActionProvider")
            })
            .map(|c| c.id)
            .collect();
        self.lsp.next_round += 1;
        let round = self.lsp.next_round;
        let pane = self
            .pane(self.focused_pane_id(w))
            .expect("focused pane exists");
        let r = pane.selection.primary();
        let b = self.buffer(buf).expect("pane buffer exists");
        let span = r.from()..r.to().max(r.from());
        let mut requests = Vec::new();
        for id in &ids {
            let c = &self.lsp.clients[id];
            let range = chars_to_range(&b.text, span.clone(), c.encoding);
            let diagnostics: Vec<Value> = b
                .diagnostics()
                .iter()
                .filter(|d| {
                    d.client == *id && d.range.start <= span.end && span.start <= d.range.end
                })
                .map(|d| diagnostic_json(d, chars_to_range(&b.text, d.range.clone(), c.encoding)))
                .collect();
            requests.push((
                *id,
                json!({
                    "textDocument": { "uri": c.docs[&buf].uri },
                    "range": range,
                    "context": { "diagnostics": diagnostics, "triggerKind": 1 },
                }),
            ));
        }
        for (id, params) in requests {
            let c = self.lsp.clients.get_mut(&id).expect("client exists");
            c.request(
                "textDocument/codeAction",
                params,
                Pending::CodeAction { w, round },
            );
        }
        self.lsp.actions.insert(
            w,
            ActionRequest {
                round,
                waiting: ids.iter().copied().collect(),
                ..ActionRequest::default()
            },
        );
        if let Some(win) = self.window_mut(w) {
            win.menu = None;
        }
        Ok(())
    }

    pub(crate) fn code_action_reply(
        &mut self,
        id: ClientId,
        w: WindowId,
        round: u64,
        result: Result<Value, RpcError>,
    ) {
        let name = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let Some(req) = self.lsp.actions.get_mut(&w).filter(|r| r.round == round) else {
            return;
        };
        req.waiting.remove(&id);
        let menu_open = matches!(
            self.window(w)
                .and_then(|win| win.menu.as_ref())
                .map(|m| &m.source),
            Some(MenuSource::CodeActions(_))
        );
        let req = self.lsp.actions.get_mut(&w).expect("checked");
        if req.shown && !menu_open {
            // The menu was closed: the rest is abandoned.
            self.lsp.actions.remove(&w);
            return;
        }
        match result {
            Ok(Value::Array(list)) => req.items.extend(
                list.into_iter()
                    .filter(|a| a.get("disabled").is_none())
                    .map(|a| (id, a)),
            ),
            Ok(_) => {}
            Err(e) => {
                let msg = format!("lsp: {name}: code action: {}", e.message);
                if self.window(w).is_some() {
                    self.push_error(w, msg);
                }
            }
        }
        let req = self.lsp.actions.get_mut(&w).expect("checked");
        let (done, empty) = (req.waiting.is_empty(), req.items.is_empty());
        if !empty {
            req.shown = true;
            let mut items = req.items.clone();
            // Preferred first; otherwise the servers' order.
            items.sort_by_key(|(_, a)| a.get("isPreferred").and_then(Value::as_bool) != Some(true));
            let names: Vec<String> = items
                .iter()
                .map(|(c, _)| {
                    self.lsp
                        .clients
                        .get(c)
                        .map(|c| c.name.clone())
                        .unwrap_or_default()
                })
                .collect();
            let rows = items
                .iter()
                .zip(names)
                .map(|((_, a), server)| MenuItem {
                    label: a
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("?")
                        .to_string(),
                    detail: a
                        .get("kind")
                        .and_then(Value::as_str)
                        .map_or(server, str::to_string),
                })
                .collect();
            if let Some(win) = self.window_mut(w) {
                let selected = win.menu.as_ref().and_then(|m| m.selected).or(Some(0));
                win.menu = Some(Menu {
                    items: rows,
                    selected,
                    source: MenuSource::CodeActions(items),
                    doc: None,
                });
                self.code_action_selected(w);
            }
        }
        if done {
            self.lsp.actions.remove(&w);
            // An error already shown (a server failing) stays.
            let error_shown = self
                .window(w)
                .is_none_or(|win| win.message.as_ref().is_some_and(|m| m.error));
            if empty && !error_shown {
                self.set_message(w, "no code actions", false);
            }
        }
    }

    /// Runs a chosen code action (or command).
    pub(crate) fn code_action_accept(
        &mut self,
        w: WindowId,
        client: ClientId,
        action: Value,
    ) -> Result<(), ActionError> {
        if action.get("command").is_some_and(Value::is_string) {
            self.execute_command(w, client, &action);
            return Ok(());
        }
        let resolvable = action.get("edit").is_none()
            && action.get("command").is_none()
            && self.lsp.clients.get(&client).is_some_and(|c| {
                c.caps["codeActionProvider"]["resolveProvider"].as_bool() == Some(true)
            });
        if resolvable {
            let c = self.lsp.clients.get_mut(&client).expect("checked");
            c.request("codeAction/resolve", action, Pending::ResolveAction { w });
            return Ok(());
        }
        self.apply_code_action(w, client, &action);
        Ok(())
    }

    /// Applies a code action's edit, then runs its command.
    pub(crate) fn apply_code_action(&mut self, w: WindowId, client: ClientId, action: &Value) {
        if let Some(edit) = action.get("edit")
            && let Err(e) = self.apply_workspace_edit(Some(w), client, edit)
        {
            if self.window(w).is_some() {
                self.push_error(w, format!("code action: {e}"));
            }
            return;
        }
        if let Some(cmd) = action.get("command").filter(|c| c.is_object()) {
            self.execute_command(w, client, cmd);
        }
    }

    /// `workspace/executeCommand` for a `Command`.
    fn execute_command(&mut self, w: WindowId, client: ClientId, cmd: &Value) {
        let Some(c) = self.lsp.clients.get_mut(&client) else {
            return;
        };
        let mut params = json!({ "command": cmd.get("command").cloned().unwrap_or(Value::Null) });
        if let Some(args) = cmd.get("arguments") {
            params["arguments"] = args.clone();
        }
        c.request(
            "workspace/executeCommand",
            params,
            Pending::ExecuteCommand { w },
        );
    }

    /// `space h`: every reference to the symbol in this buffer, selected.
    pub(crate) fn lsp_select_references(&mut self, w: WindowId) -> Result<(), String> {
        let buf = self.focused_buffer(w);
        let id = self.lsp_client_for(buf, "documentHighlightProvider", "references")?;
        let params = self.lsp_position_params(w, id);
        let (version, cursor) = self.cursor_state(w);
        let c = self.lsp.clients.get_mut(&id).expect("client exists");
        c.request(
            "textDocument/documentHighlight",
            params,
            Pending::Highlight {
                w,
                buf,
                version,
                cursor,
            },
        );
        Ok(())
    }

    pub(crate) fn highlight_reply(
        &mut self,
        id: ClientId,
        w: WindowId,
        (buf, version, cursor): (BufferId, i32, usize),
        v: &Value,
    ) {
        if self.window(w).is_none()
            || self.focused_buffer(w) != buf
            || self.cursor_state(w) != (version, cursor)
        {
            return;
        }
        let enc = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.encoding)
            .unwrap_or_default();
        let text = self.buffer(buf).expect("pane buffer exists").text.clone();
        let mut spans: Vec<std::ops::Range<usize>> = v
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|h| serde_json::from_value::<LspRange>(h.get("range")?.clone()).ok())
            .map(|r| range_to_chars(&text, r, enc))
            .collect();
        if spans.is_empty() {
            self.set_message(w, "no references found", false);
            return;
        }
        spans.sort_by_key(|r| r.start);
        spans.dedup();
        let len = text.len_chars();
        let primary = spans
            .iter()
            .position(|r| r.start <= cursor && cursor < r.end.max(r.start + 1))
            .unwrap_or(0);
        let ranges = spans
            .iter()
            .map(|r| {
                if r.end > r.start {
                    Range::new(r.start, r.end)
                } else {
                    Range::point(r.start, len)
                }
            })
            .collect();
        let sel = crlf_safe(&text, Selection::new(ranges, primary));
        let focus = self.focused_pane_id(w);
        self.pane_mut(focus).expect("focused pane exists").selection = sel;
        self.ensure_cursor_visible(w);
        self.set_message(w, format!("{} references", spans.len()), false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_popup_marks_the_active_parameter() {
        let v = json!({
            "signatures": [{
                "label": "fn add(a: i32, b: i32) -> i32",
                "parameters": [{"label": "a: i32"}, {"label": [15, 21]}],
                "documentation": {"kind": "markdown", "value": "Adds."},
            }],
            "activeParameter": 1,
        });
        let p = signature_popup(&v).unwrap();
        assert_eq!(p.lines, ["fn add(a: i32, b: i32) -> i32", "", "Adds."]);
        assert_eq!(p.emphasis, Some((0, 15..21)));
        let v = json!({"signatures": [{"label": "f(x)", "parameters": [{"label": "x"}], "activeParameter": 0}]});
        assert_eq!(signature_popup(&v).unwrap().emphasis, Some((0, 2..3)));
        assert_eq!(signature_popup(&json!({"signatures": []})), None);
        assert_eq!(signature_popup(&Value::Null), None);
    }
}
