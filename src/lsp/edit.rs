//! Applying a server's `WorkspaceEdit`: every document is converted
//! first, so a bad edit changes nothing.

use std::collections::BTreeMap;

use ropey::Rope;
use serde_json::Value;

use super::ClientId;
use super::position::text_edits;
use super::uri::uri_to_path;
use crate::core::changeset::ChangeSet;
use crate::core::ids::{BufferId, WindowId};
use crate::core::session::Session;

/// What an applied edit touched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Applied {
    /// Buffers changed.
    pub files: usize,
    /// Changed buffers no pane shows (left modified, unsaved).
    pub hidden: usize,
}

/// `(uri, version, edits)` per document, in order.
pub(super) fn documents(edit: &Value) -> Result<Vec<(String, Option<i64>, Value)>, String> {
    if let Some(changes) = edit.get("documentChanges").and_then(Value::as_array) {
        return changes
            .iter()
            .map(|c| {
                if c.get("kind").is_some() {
                    return Err("file operations aren't supported".to_string());
                }
                let doc = c.get("textDocument").ok_or("edit without a document")?;
                let uri = doc
                    .get("uri")
                    .and_then(Value::as_str)
                    .ok_or("document without a uri")?;
                let version = doc.get("version").and_then(Value::as_i64);
                let edits = c.get("edits").cloned().unwrap_or(Value::Null);
                Ok((uri.to_string(), version, edits))
            })
            .collect();
    }
    match edit.get("changes") {
        Some(Value::Object(map)) => Ok(map
            .iter()
            .map(|(uri, edits)| (uri.clone(), None, edits.clone()))
            .collect()),
        _ => Ok(Vec::new()),
    }
}

impl Session {
    /// Applies `edit` from client `id`. Files not loaded are opened as
    /// buffers (in `w`'s space). Nothing changes unless every document
    /// converts: a non-file URI, an unreadable file, overlapping edits or
    /// a document changed since the server saw it fails the whole edit.
    pub(crate) fn apply_workspace_edit(
        &mut self,
        w: Option<WindowId>,
        id: ClientId,
        edit: &Value,
    ) -> Result<Applied, String> {
        let enc = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.encoding)
            .unwrap_or_default();
        let space = w.and_then(|w| self.window(w)).map(|win| win.space);
        // Per buffer: the text as planned so far and the composed change.
        let mut plans: BTreeMap<BufferId, (Rope, ChangeSet)> = BTreeMap::new();
        let mut order: Vec<BufferId> = Vec::new();
        for (uri, version, edits) in documents(edit)? {
            let path = uri_to_path(&uri).ok_or_else(|| format!("can't edit {uri}"))?;
            let buf = self
                .load_buffer(&path, space)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            if let Some(v) = version {
                let sent = self
                    .lsp
                    .clients
                    .get(&id)
                    .and_then(|c| c.docs.get(&buf))
                    .map(|d| d.version);
                if sent.is_some_and(|sent| i64::from(sent) != v) {
                    return Err(format!(
                        "{} changed since the server saw it",
                        path.display()
                    ));
                }
            }
            let (text, prev) = match plans.remove(&buf) {
                Some(p) => p,
                None => {
                    order.push(buf);
                    let text = self.buffer(buf).expect("just loaded").text.clone();
                    let len = text.len_chars();
                    (text, ChangeSet::new(len))
                }
            };
            let cs = text_edits(&text, &edits, enc)?;
            let mut next = text;
            cs.apply(&mut next);
            plans.insert(buf, (next, prev.compose(cs)));
        }
        let mut applied = Applied::default();
        for buf in order {
            let (_, cs) = plans.remove(&buf).expect("planned");
            if cs.is_identity() {
                continue;
            }
            self.edit_buffer(buf, cs);
            applied.files += 1;
            if !self.buffer_shown(buf) {
                applied.hidden += 1;
            }
        }
        Ok(applied)
    }
}
