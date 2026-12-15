//! File renames servers hear about: `:move` and explorer moves send
//! `workspace/willRenameFiles` (its edits applied when the reply comes,
//! with the moved files' URIs followed to where they went) and
//! `workspace/didRenameFiles`, after the move.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::uri::path_to_uri;
use super::{ClientId, Pending};
use crate::core::ids::WindowId;
use crate::core::session::Session;

/// `uri` with a moved file or directory's old URI prefix replaced.
fn follow(uri: &str, moved: &[(String, String)]) -> Option<String> {
    moved.iter().find_map(|(old, new)| {
        let rest = uri.strip_prefix(old.as_str())?;
        (rest.is_empty() || rest.starts_with('/')).then(|| format!("{new}{rest}"))
    })
}

/// Rewrites the document URIs of a `WorkspaceEdit` with `follow`.
fn remap(edit: &mut Value, moved: &[(String, String)]) {
    if let Some(Value::Object(map)) = edit.get_mut("changes") {
        let old = std::mem::take(map);
        for (uri, edits) in old {
            map.insert(follow(&uri, moved).unwrap_or(uri), edits);
        }
    }
    for c in edit
        .get_mut("documentChanges")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(Value::String(uri)) = c.pointer_mut("/textDocument/uri")
            && let Some(new) = follow(uri, moved)
        {
            *uri = new;
        }
    }
}

impl Session {
    /// Tells running clients that `moved` (old, new) paths moved on disk.
    // shortcut: fileOperations filters (globs, file vs folder) are ignored;
    // every client that registered the operation is told.
    pub(crate) fn lsp_files_renamed(&mut self, w: WindowId, moved: &[(PathBuf, PathBuf)]) {
        if moved.is_empty() {
            return;
        }
        let uris: Vec<(String, String)> = moved
            .iter()
            .map(|(a, b)| (path_to_uri(a), path_to_uri(b)))
            .collect();
        let files: Vec<Value> = uris
            .iter()
            .map(|(a, b)| json!({ "oldUri": a, "newUri": b }))
            .collect();
        let params = json!({ "files": files });
        let ids: Vec<ClientId> = self.lsp.clients.keys().copied().collect();
        for id in ids {
            let c = self.lsp.clients.get_mut(&id).expect("listed");
            if c.state != super::client::State::Running {
                continue;
            }
            let ops = &c.caps["workspace"]["fileOperations"];
            let (will, did) = (
                ops.get("willRename").is_some(),
                ops.get("didRename").is_some(),
            );
            if will {
                let pending = Pending::WillRename {
                    w,
                    moved: uris.clone(),
                };
                c.request("workspace/willRenameFiles", params.clone(), pending);
            }
            if did {
                c.notify("workspace/didRenameFiles", params.clone());
            }
        }
    }

    pub(crate) fn will_rename_reply(
        &mut self,
        id: ClientId,
        w: WindowId,
        moved: &[(String, String)],
        mut edit: Value,
    ) {
        if edit.is_null() {
            return;
        }
        remap(&mut edit, moved);
        if let Err(e) = self.apply_workspace_edit(Some(w), id, &edit) {
            self.set_message(w, format!("move: {e}"), true);
        }
    }

    /// `:move <path>`: moves the focused buffer's file (relative to the
    /// space root), points the buffer at it and tells the servers.
    pub(crate) fn move_file(&mut self, w: WindowId, to: &Path) -> Result<(), String> {
        let buf = self.focused_buffer(w);
        let from = self
            .buffer(buf)
            .and_then(|b| b.path.clone())
            .ok_or("move: the buffer has no file")?;
        let to = self.resolve_path(w, to);
        if to.exists() {
            return Err(format!("move: {} exists", to.display()));
        }
        if let Some(dir) = to.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("move: {e}"))?;
        }
        if from.exists() {
            std::fs::rename(&from, &to).map_err(|e| format!("move: {e}"))?;
        }
        self.buffer_mut(buf).expect("focused").path = Some(to.clone());
        if let Some(dir) = from.parent() {
            self.path_changed(dir);
        }
        self.path_changed(&to);
        self.lsp_files_renamed(w, &[(from, to.clone())]);
        let root = self.resolve_path(w, Path::new(""));
        let shown = to.strip_prefix(&root).unwrap_or(&to).display().to_string();
        self.set_message(w, format!("moved to {shown}"), false);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remap_follows_files_and_directories() {
        let moved = vec![
            ("file:///p/a.rs".to_string(), "file:///p/b.rs".to_string()),
            ("file:///p/d".to_string(), "file:///p/e".to_string()),
        ];
        let mut edit = json!({
            "changes": { "file:///p/a.rs": [], "file:///p/ab.rs": [] },
            "documentChanges": [{ "textDocument": { "uri": "file:///p/d/x.rs" }, "edits": [] }],
        });
        remap(&mut edit, &moved);
        assert!(edit["changes"].get("file:///p/b.rs").is_some());
        assert!(edit["changes"].get("file:///p/ab.rs").is_some());
        assert_eq!(
            edit["documentChanges"][0]["textDocument"]["uri"],
            "file:///p/e/x.rs"
        );
    }
}
