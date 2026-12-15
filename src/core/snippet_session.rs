//! The session side of snippets: expanding one with live tab stops,
//! jumping between them (Insert-mode `tab` / `shift-tab`), replacing a
//! placeholder with the first key typed on it, and the local completion
//! sources (snippets, buffer words, paths) that join the LSP items.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::core::action::Action;
use crate::core::changeset::ChangeSet;
use crate::core::ids::{BufferId, WindowId};
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;
use crate::core::snippet::{Active, Def};
use crate::lsp::ClientId;

/// The owner of local completion items (no server has id 0).
pub const LOCAL: ClientId = ClientId(0);

/// LSP `CompletionItemKind`s for local items.
const KIND_TEXT: u64 = 1;
const KIND_FILE: u64 = 17;
const KIND_FOLDER: u64 = 19;
const KIND_SNIPPET: u64 = 15;

/// Words of other buffers offered at most.
const MAX_WORDS: usize = 5000;

impl Session {
    /// Starts snippet `stops` (relative to `at`) in `buf`: the cursors go
    /// to the first stop, or straight to the end when it is the only one.
    pub(crate) fn start_snippet(
        &mut self,
        w: WindowId,
        buf: BufferId,
        at: usize,
        stops: Vec<Vec<(usize, usize)>>,
    ) {
        let stops: Vec<Vec<(usize, usize)>> = stops
            .into_iter()
            .map(|g| g.into_iter().map(|(a, b)| (at + a, at + b)).collect())
            .collect();
        let Some(b) = self.buffer_mut(buf) else {
            return;
        };
        b.snippet = Some(Active {
            stops,
            current: 0,
            armed: false,
        });
        self.snippet_select(w, buf);
    }

    /// Selects the current stop; at the last one the snippet ends.
    fn snippet_select(&mut self, w: WindowId, buf: BufferId) {
        let Some(b) = self.buffer_mut(buf) else {
            return;
        };
        let Some(sn) = b.snippet.as_mut() else {
            return;
        };
        let group = sn.stops[sn.current].clone();
        let last = sn.current + 1 >= sn.stops.len();
        sn.armed = !last && group.iter().any(|(a, z)| z > a);
        if last {
            b.snippet = None;
        }
        let ranges: Vec<Range> = group
            .iter()
            .map(|&(a, z)| {
                if last {
                    Range::new(z, z)
                } else {
                    Range::new(a, z)
                }
            })
            .collect();
        let pane = self.focused_pane_id(w);
        if let Some(p) = self.pane_mut(pane) {
            p.selection = Selection::new(ranges, 0);
        }
        self.ensure_cursor_visible(w);
    }

    /// Insert-mode `tab` / `shift-tab` while a snippet is active: moves to
    /// the next or previous stop. False (key not taken) without a snippet.
    pub(crate) fn snippet_jump(&mut self, w: WindowId, forward: bool) -> bool {
        let buf = self.focused_buffer(w);
        let Some(sn) = self.buffer_mut(buf).and_then(|b| b.snippet.as_mut()) else {
            return false;
        };
        sn.current = if forward {
            (sn.current + 1).min(sn.stops.len() - 1)
        } else {
            sn.current.saturating_sub(1)
        };
        self.snippet_select(w, buf);
        true
    }

    /// Before an Insert-mode action: typing or deleting on a freshly
    /// selected placeholder first removes it. Returns true if `action`
    /// was a backspace that this already did.
    pub(crate) fn snippet_before_insert(&mut self, w: WindowId, action: &Action) -> bool {
        let buf = self.focused_buffer(w);
        let Some(sn) = self.buffer_mut(buf).and_then(|b| b.snippet.as_mut()) else {
            return false;
        };
        let armed = std::mem::take(&mut sn.armed);
        match action {
            Action::ExitInsert => {
                self.buffer_mut(buf).expect("focused").snippet = None;
                false
            }
            Action::InsertChar(_) | Action::DeleteBackward if armed => {
                let sel = self
                    .pane(self.focused_pane_id(w))
                    .expect("focused")
                    .selection
                    .clone();
                let len = self.buffer(buf).expect("focused").text.len_chars();
                let cs = ChangeSet::from_changes(
                    len,
                    sel.ranges().iter().map(|r| (r.from(), r.to(), None)),
                );
                let after = cs.map_selection(&sel);
                let points = after
                    .ranges()
                    .iter()
                    .map(|r| Range::new(r.from(), r.from()))
                    .collect();
                let after = Selection::new(points, after.primary_index());
                self.edit(w, cs, after, Some(w));
                matches!(action, Action::DeleteBackward)
            }
            _ => false,
        }
    }

    /// `lang`'s snippet definitions, loaded from the runtime path once.
    fn snippet_defs_for(&mut self, lang: &str) -> &[Def] {
        if !self.snippet_defs.contains_key(lang) {
            let defs = crate::core::snippet::load(&self.runtime_dirs(), lang);
            self.snippet_defs.insert(lang.to_string(), defs);
        }
        &self.snippet_defs[lang]
    }

    /// Offers local items for the word before the cursor: after a `/`, the
    /// entries of that directory (relative to the file's own); else the
    /// snippets of the buffer's language and words of the open buffers.
    pub(crate) fn local_completion(&mut self, w: WindowId) {
        let buf = self.focused_buffer(w);
        let (start, head) = self.word_before_cursor(w);
        let Some(b) = self.buffer(buf) else {
            return;
        };
        let word = b.text.slice(start..head).to_string();
        let line_start = b.text.line_to_char(b.text.char_to_line(start));
        let lead: String = b.text.slice(line_start..start).to_string();
        let mut items: Vec<Value> = Vec::new();
        if lead.ends_with('/') {
            let token = lead
                .rsplit(|c: char| c.is_whitespace() || "\"'`(=,".contains(c))
                .next()
                .unwrap_or("");
            let base = b.path.as_ref().and_then(|p| p.parent()).map(PathBuf::from);
            let dir = match (token.strip_prefix("~/"), base) {
                (Some(rest), _) => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(rest)),
                (None, _) if token.starts_with('/') => Some(PathBuf::from(token)),
                (None, Some(base)) => Some(base.join(token)),
                (None, None) => None,
            };
            if let Some(Ok(entries)) = dir.map(std::fs::read_dir) {
                for e in entries.flatten().take(500) {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                    let kind = if is_dir { KIND_FOLDER } else { KIND_FILE };
                    items.push(json!({ "label": name, "kind": kind }));
                }
            }
        } else if !word.is_empty() {
            let lang = self.buffer_language(buf);
            if let Some(lang) = lang {
                for d in self.snippet_defs_for(&lang) {
                    items.push(json!({
                        "label": d.prefix,
                        "kind": KIND_SNIPPET,
                        "detail": d.description,
                        "documentation": d.body,
                        "insertText": d.body,
                        "insertTextFormat": 2,
                    }));
                }
            }
            let mut words: Vec<String> = self.buffer_words(buf);
            let others: Vec<BufferId> = self
                .buffers_iter()
                .filter(|o| o.id != buf && o.path.is_some())
                .map(|o| o.id)
                .collect();
            for o in others {
                if words.len() >= MAX_WORDS {
                    break;
                }
                words.extend(self.buffer_words(o));
            }
            words.sort();
            words.dedup();
            for x in words.into_iter().filter(|x| *x != word) {
                items.push(json!({ "label": x, "kind": KIND_TEXT }));
            }
        }
        if items.is_empty() {
            return;
        }
        for i in &mut items {
            i["neoLocal"] = Value::Bool(true);
        }
        self.completion_reply(LOCAL, w, buf, start, head, &Value::Array(items));
    }
}
