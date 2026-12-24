//! Completion: when to ask, filtering what came back, and inserting the
//! chosen item.

use serde_json::{Value, json};

use super::position::{LspRange, range_to_chars, text_edits};
use super::{ClientId, Pending};
use crate::core::action::{Action, ActionError};
use crate::core::changeset::Operation;
use crate::core::edit::{Edit, build};
use crate::core::ids::{BufferId, WindowId};
use crate::core::menu::{Menu, MenuItem, MenuSource};
use crate::core::mode::Mode;
use crate::core::popup::{Popup, markdown_to_lines};
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;
use crate::core::snippet;
use crate::core::text::{CharClass, char_class};

/// Word chars typed before a completion is asked for unprompted.
const MIN_PREFIX: usize = 2;

/// A completion menu's data (`MenuSource::Completion`).
#[derive(Clone, Debug, PartialEq)]
pub struct CompletionState {
    pub buf: BufferId,
    /// Where the word being completed starts (at the primary cursor).
    pub start: usize,
    /// The primary cursor when the items were requested.
    pub cursor: usize,
    /// The servers' items, and which client sent each.
    pub items: Vec<Value>,
    pub owners: Vec<ClientId>,
    /// Indices into `items` of the rows, in order.
    pub shown: Vec<usize>,
    /// Clients whose lists are incomplete: typing asks them again.
    pub incomplete: std::collections::BTreeSet<ClientId>,
    /// Items already resolved (`completionItem/resolve`), by index.
    pub resolved: std::collections::BTreeSet<usize>,
}

/// LSP `CompletionItemKind` short names, from 1.
/// Nerd-font icons per `CompletionItemKind`, from 1.
const ICONS: [&str; 25] = [
    "\u{f77e}",
    "\u{f0a7}",
    "\u{f0295}",
    "\u{f0ad}",
    "\u{f02a}",
    "\u{f0ae7}",
    "\u{f0be9}",
    "\u{f0b01}",
    "\u{f0ab2}",
    "\u{f0ad}",
    "\u{f0a07}",
    "\u{f0a0c}",
    "\u{f0a7a}",
    "\u{f030b}",
    "\u{f0c1}",
    "\u{f0e6c}",
    "\u{f0214}",
    "\u{f0c1}",
    "\u{f024b}",
    "\u{f02a}",
    "\u{f03ff}",
    "\u{f0bf0}",
    "\u{f0213}",
    "\u{f0bdd}",
    "\u{f0e8b}",
];

const KINDS: [&str; 25] = [
    "text", "method", "fn", "ctor", "field", "var", "class", "iface", "module", "prop", "unit",
    "value", "enum", "keyword", "snippet", "color", "file", "ref", "folder", "member", "const",
    "struct", "event", "op", "type",
];

fn str_of<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}

/// What an item is matched on.
fn filter_text(item: &Value) -> &str {
    str_of(item, "filterText")
        .or_else(|| str_of(item, "label"))
        .unwrap_or("")
}

/// Whether `needle`'s chars appear in order in `hay`.
fn subsequence(needle: &str, hay: &str) -> bool {
    let mut hay = hay.chars();
    needle.chars().all(|c| hay.any(|h| h == c))
}

/// The rows for `prefix`: prefix matches, then subsequence matches, each
/// by `sortText` (else label).
pub fn filter(items: &[Value], prefix: &str) -> Vec<usize> {
    let p = prefix.to_lowercase();
    // Local items (`neoLocal`: words, paths, snippets) follow a server's.
    let mut keyed: Vec<(u8, bool, &str, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            let ft = filter_text(item).to_lowercase();
            let group = if ft.starts_with(&p) {
                0
            } else if subsequence(&p, &ft) {
                1
            } else {
                return None;
            };
            let sort = str_of(item, "sortText")
                .or_else(|| str_of(item, "label"))
                .unwrap_or("");
            let local = item.get("neoLocal").is_some();
            Some((group, local, sort, i))
        })
        .collect();
    keyed.sort_by(|a, b| (a.0, a.1, a.2).cmp(&(b.0, b.1, b.2)));
    keyed.into_iter().map(|(_, _, _, i)| i).collect()
}

/// The row text of an item: its label (plus label details) and, as
/// detail, its kind (after its icon with `nerd_font`) or else its `detail`.
fn row(item: &Value, nerd_font: bool) -> MenuItem {
    let mut label = str_of(item, "label").unwrap_or("").to_string();
    if let Some(d) = item.get("labelDetails").and_then(|d| str_of(d, "detail")) {
        label.push_str(d);
    }
    let i = item
        .get("kind")
        .and_then(Value::as_u64)
        .map(|k| (k as usize).wrapping_sub(1));
    let detail = match i.and_then(|i| Some((ICONS.get(i)?, KINDS.get(i)?))) {
        Some((icon, k)) if nerd_font => format!("{icon} {k}"),
        Some((_, k)) => k.to_string(),
        None => str_of(item, "detail")
            .and_then(|d| d.lines().next())
            .unwrap_or("")
            .to_string(),
    };
    MenuItem { label, detail }
}

/// A completion item's `detail` and `documentation` as lines.
fn item_doc(item: &Value) -> Vec<String> {
    let mut lines: Vec<String> = str_of(item, "detail")
        .map(|d| d.lines().map(str::to_string).collect())
        .unwrap_or_default();
    let doc = match item.get("documentation") {
        Some(Value::String(s)) => markdown_to_lines(s),
        Some(Value::Object(o)) => {
            markdown_to_lines(o.get("value").and_then(Value::as_str).unwrap_or(""))
        }
        _ => Vec::new(),
    };
    if !doc.is_empty() {
        if !lines.is_empty() {
            lines.push(String::new());
        }
        lines.extend(doc);
    }
    lines
}

impl Session {
    /// The primary cursor (Insert mode: the head) of `w` and where the
    /// word before it starts.
    pub(crate) fn word_before_cursor(&self, w: WindowId) -> (usize, usize) {
        let buf = self.focused_buffer(w);
        let pane = self
            .pane(self.focused_pane_id(w))
            .expect("focused pane exists");
        let text = &self.buffer(buf).expect("pane buffer exists").text;
        let head = pane.selection.primary().head.min(text.len_chars());
        let mut start = head;
        while start > 0 && char_class(text.char(start - 1)) == CharClass::Word {
            start -= 1;
        }
        (start, head)
    }

    fn completion_menu(&mut self, w: WindowId) -> Option<&mut CompletionState> {
        match self.window_mut(w)?.menu.as_mut()?.source {
            MenuSource::Completion(ref mut st) => Some(st),
            _ => None,
        }
    }

    fn close_completion(&mut self, w: WindowId) {
        if self.completion_menu(w).is_some() {
            self.window_mut(w).expect("window exists").menu = None;
        }
    }

    /// Called after an Insert-mode key's action ran: asks for, filters
    /// or closes completions (and signature help, see `actions.rs`).
    pub(crate) fn lsp_after_insert(&mut self, w: WindowId, action: &Action) {
        if self.window(w).is_none_or(|win| win.mode != Mode::Insert) {
            if let Some(win) = self.window_mut(w) {
                if matches!(
                    win.menu.as_ref().map(|m| &m.source),
                    Some(MenuSource::Completion(_))
                ) {
                    win.menu = None;
                }
                win.signature = None;
            }
            return;
        }
        match action {
            Action::InsertChar(c) => {
                self.completion_on_char(w, *c);
                self.signature_on_change(w, Some(*c));
            }
            Action::DeleteBackward => {
                self.refilter_completion(w);
                self.signature_on_change(w, None);
            }
            Action::Complete => {}
            _ => {
                self.close_completion(w);
                // The cursor may have left the call: ask again while open.
                self.signature_on_change(w, None);
            }
        }
    }

    /// Every running client of the focused buffer that completes, in
    /// start order (`lsp_client_for` syncs first and names the error).
    fn completion_clients(&mut self, w: WindowId) -> Result<Vec<ClientId>, String> {
        let buf = self.focused_buffer(w);
        self.lsp_client_for(buf, "completionProvider", "completion")?;
        Ok(self
            .lsp
            .clients
            .values()
            .filter(|c| {
                c.state == super::client::State::Running
                    && c.docs.contains_key(&buf)
                    && c.supports("completionProvider")
            })
            .map(|c| c.id)
            .collect())
    }

    fn completion_on_char(&mut self, w: WindowId, c: char) {
        // Without a server, local sources (words, paths, snippets) still run.
        let ids = self.completion_clients(w).unwrap_or_default();
        let triggered: Vec<ClientId> = ids
            .iter()
            .copied()
            .filter(|id| {
                let triggers =
                    &self.lsp.clients[id].caps["completionProvider"]["triggerCharacters"];
                triggers.as_array().is_some_and(|t| {
                    t.iter()
                        .any(|t| t.as_str() == Some(c.encode_utf8(&mut [0; 4])))
                })
            })
            .collect();
        if !triggered.is_empty() || c == '/' {
            for id in triggered {
                self.request_completion(w, id, Some(c));
            }
            if c == '/' {
                self.local_completion(w);
            }
            return;
        }
        if char_class(c) != CharClass::Word {
            self.close_completion(w);
            return;
        }
        if self.completion_menu(w).is_some() {
            self.refilter_completion(w);
            let again: Vec<ClientId> = self
                .completion_menu(w)
                .map(|st| st.incomplete.iter().copied().collect())
                .unwrap_or_default();
            for id in again {
                self.request_completion(w, id, None);
            }
            return;
        }
        let (start, head) = self.word_before_cursor(w);
        if head - start >= MIN_PREFIX {
            for id in ids {
                self.request_completion(w, id, None);
            }
            self.local_completion(w);
        }
    }

    /// `ctrl-x`.
    pub(crate) fn lsp_complete(&mut self, w: WindowId) -> Result<(), String> {
        for id in self.completion_clients(w).unwrap_or_default() {
            self.request_completion(w, id, None);
        }
        self.local_completion(w);
        Ok(())
    }

    fn request_completion(&mut self, w: WindowId, id: ClientId, trigger: Option<char>) {
        let buf = self.focused_buffer(w);
        let (start, cursor) = self.word_before_cursor(w);
        let incomplete = self
            .completion_menu(w)
            .is_some_and(|st| st.incomplete.contains(&id));
        let mut params = self.lsp_position_params(w, id);
        params["context"] = match trigger {
            Some(c) => json!({ "triggerKind": 2, "triggerCharacter": c.to_string() }),
            None if incomplete => json!({ "triggerKind": 3 }),
            None => json!({ "triggerKind": 1 }),
        };
        let c = self.lsp.clients.get_mut(&id).expect("client exists");
        c.request(
            "textDocument/completion",
            params,
            Pending::Completion {
                w,
                buf,
                start,
                cursor,
            },
        );
    }

    /// A completion reply: shown if the window is still completing the
    /// same word.
    pub(crate) fn completion_reply(
        &mut self,
        id: ClientId,
        w: WindowId,
        buf: BufferId,
        start: usize,
        cursor: usize,
        v: &Value,
    ) {
        let live = self
            .window(w)
            .is_some_and(|win| win.mode == Mode::Insert && win.prompt.is_none())
            && self.focused_buffer(w) == buf;
        if !live || self.word_before_cursor(w).0 != start {
            return;
        }
        let (items, incomplete) = match v {
            Value::Array(items) => (items.clone(), false),
            Value::Object(o) => (
                o.get("items")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                o.get("isIncomplete").and_then(Value::as_bool) == Some(true),
            ),
            _ => (Vec::new(), false),
        };
        // A refreshed list keeps the row the user picked, by label.
        let picked: Option<String> = self
            .window(w)
            .and_then(|win| win.menu.as_ref())
            .filter(|m| matches!(m.source, MenuSource::Completion(_)))
            .and_then(|m| m.items.get(m.selected?))
            .map(|row| row.label.clone());
        // Another server's items for the same word stay; this server's
        // earlier items are replaced.
        let mut st = match self.completion_menu(w) {
            Some(st) if st.buf == buf && st.start == start => {
                let mut st = st.clone();
                let keep: Vec<bool> = st.owners.iter().map(|o| *o != id).collect();
                let mut k = keep.iter();
                st.items.retain(|_| *k.next().expect("parallel"));
                st.owners.retain(|o| *o != id);
                st.resolved.clear();
                st
            }
            _ => CompletionState {
                buf,
                start,
                cursor,
                items: Vec::new(),
                owners: Vec::new(),
                shown: Vec::new(),
                incomplete: Default::default(),
                resolved: Default::default(),
            },
        };
        st.cursor = cursor;
        st.owners.extend(std::iter::repeat_n(id, items.len()));
        st.items.extend(items);
        if incomplete {
            st.incomplete.insert(id);
        } else {
            st.incomplete.remove(&id);
        }
        self.window_mut(w).expect("window exists").menu = Some(Menu {
            items: Vec::new(),
            selected: None,
            source: MenuSource::Completion(Box::new(st)),
            doc: None,
        });
        self.refilter_completion(w);
        if let Some(label) = picked
            && let Some(menu) = self.window_mut(w).and_then(|win| win.menu.as_mut())
            && let Some(row) = menu.items.iter().position(|i| i.label == label)
        {
            menu.selected = Some(row);
            self.completion_selected(w);
        }
    }

    /// Re-filters an open completion menu by the word typed so far; closes
    /// it when nothing matches or the cursor left the word. Returns
    /// whether the list is incomplete (and so worth asking again).
    fn refilter_completion(&mut self, w: WindowId) -> bool {
        let (start, head) = self.word_before_cursor(w);
        let buf = self.focused_buffer(w);
        let prefix = self
            .buffer(buf)
            .map(|b| b.text.slice(start..head).to_string())
            .unwrap_or_default();
        let nerd_font = self.window(w).is_some_and(|win| win.options.nerd_font);
        let Some(st) = self.completion_menu(w) else {
            return false;
        };
        if st.buf != buf || st.start != start {
            self.close_completion(w);
            return false;
        }
        st.shown = filter(&st.items, &prefix);
        let (rows, incomplete): (Vec<MenuItem>, bool) = (
            st.shown
                .iter()
                .map(|&i| row(&st.items[i], nerd_font))
                .collect(),
            !st.incomplete.is_empty(),
        );
        let win = self.window_mut(w).expect("window exists");
        if rows.is_empty() && !incomplete {
            win.menu = None;
            return false;
        }
        let menu = win.menu.as_mut().expect("menu open");
        menu.items = rows;
        menu.selected = None;
        menu.doc = None;
        incomplete
    }

    /// The selected completion row changed: show its documentation, or
    /// ask the server to resolve it first.
    pub(crate) fn completion_selected(&mut self, w: WindowId) {
        let Some(menu) = self.window_mut(w).and_then(|win| win.menu.as_mut()) else {
            return;
        };
        let MenuSource::Completion(st) = &menu.source else {
            return;
        };
        let Some(idx) = menu.selected.and_then(|r| st.shown.get(r)).copied() else {
            menu.doc = None;
            return;
        };
        let item = &st.items[idx];
        let lines = item_doc(item);
        let want_resolve = lines.is_empty() && !st.resolved.contains(&idx);
        let (client, item) = (st.owners[idx], item.clone());
        menu.doc = (!lines.is_empty()).then(|| Popup::new(lines));
        let resolvable = self.lsp.clients.get(&client).is_some_and(|c| {
            c.caps["completionProvider"]["resolveProvider"].as_bool() == Some(true)
        });
        if want_resolve && resolvable {
            let c = self.lsp.clients.get_mut(&client).expect("checked");
            c.request(
                "completionItem/resolve",
                item,
                Pending::CompletionResolve { w, idx },
            );
        }
    }

    /// A resolved item replaces the original (so accepting uses it), and
    /// shows its documentation if it is still the selected row.
    pub(crate) fn completion_resolved(&mut self, w: WindowId, idx: usize, v: Value) {
        let Some(menu) = self.window_mut(w).and_then(|win| win.menu.as_mut()) else {
            return;
        };
        let MenuSource::Completion(st) = &mut menu.source else {
            return;
        };
        let same = st
            .items
            .get(idx)
            .is_some_and(|old| old.get("label") == v.get("label"));
        if !same {
            return;
        }
        st.resolved.insert(idx);
        let lines = item_doc(&v);
        st.items[idx] = v;
        if menu.selected.and_then(|r| st.shown.get(r)) == Some(&idx) {
            menu.doc = (!lines.is_empty()).then(|| Popup::new(lines));
        }
    }

    /// Inserts row `row` of a completion menu at every cursor, with its
    /// additional edits, as part of the insert session.
    pub(crate) fn completion_accept(
        &mut self,
        w: WindowId,
        st: &CompletionState,
        row: usize,
    ) -> Result<(), ActionError> {
        let Some(item) = st.shown.get(row).and_then(|&i| st.items.get(i)) else {
            return Ok(());
        };
        let enc = self
            .lsp
            .clients
            .get(&st.owners[st.shown[row]])
            .map(|c| c.encoding)
            .unwrap_or_default();
        let buf = self.focused_buffer(w);
        let pane = self
            .pane(self.focused_pane_id(w))
            .expect("focused pane exists");
        let sel = pane.selection.clone();
        let text = self.buffer(buf).expect("pane buffer exists").text.clone();
        let len = text.len_chars();
        let head = sel.primary().head.min(len);

        // How far before and after each cursor the item replaces.
        let edit = item.get("textEdit");
        let range = edit.and_then(|e| e.get("range").or_else(|| e.get("insert")));
        let (before, after, raw) =
            match range.and_then(|r| serde_json::from_value::<LspRange>(r.clone()).ok()) {
                Some(r) => {
                    let span = range_to_chars(&text, r, enc);
                    let raw = edit.and_then(|e| str_of(e, "newText")).unwrap_or("");
                    (
                        head.saturating_sub(span.start),
                        span.end.saturating_sub(st.cursor),
                        raw,
                    )
                }
                None => {
                    let raw = str_of(item, "insertText")
                        .or_else(|| str_of(item, "label"))
                        .unwrap_or("");
                    (head.saturating_sub(st.start), 0, raw)
                }
            };
        let parsed = (item.get("insertTextFormat").and_then(Value::as_u64) == Some(2))
            .then(|| snippet::parse(raw));
        let (new, cursor_at) = match &parsed {
            Some(p) => (p.text.clone(), p.stops.last().map_or(0, |g| g[0].0)),
            None => (raw.to_string(), raw.chars().count()),
        };
        let mains: Vec<Edit> = sel
            .ranges()
            .iter()
            .map(|r| {
                let h = r.head.min(len);
                (h.saturating_sub(before), (h + after).min(len), new.clone())
            })
            .collect();

        // Additional edits (imports…) join the change unless they overlap.
        let mut extras: Vec<Edit> = Vec::new();
        let mut skipped = false;
        if let Some(add) = item.get("additionalTextEdits").filter(|v| v.is_array())
            && let Ok(cs) = text_edits(&text, add, enc)
        {
            let mut pos = 0;
            let mut pending: Option<(usize, usize, String)> = None;
            for op in cs.ops() {
                match op {
                    Operation::Retain(n) => {
                        extras.extend(pending.take());
                        pos += n;
                    }
                    Operation::Insert(s) => {
                        pending
                            .get_or_insert((pos, pos, String::new()))
                            .2
                            .push_str(s);
                    }
                    Operation::Delete(n) => {
                        let e = pending.get_or_insert((pos, pos, String::new()));
                        e.1 += n;
                        pos += n;
                    }
                }
            }
            extras.extend(pending);
            let overlaps = extras.iter().any(|x| {
                mains
                    .iter()
                    .any(|m| x.0 < m.1.max(m.0 + 1) && m.0 < x.1.max(x.0 + 1))
            });
            if overlaps {
                extras.clear();
                skipped = true;
            }
        }
        let n = mains.len();
        let all: Vec<Edit> = mains.into_iter().chain(extras).collect();
        let (cs, placed) = build(len, &all);
        let ranges = placed[..n]
            .iter()
            .map(|&(s, _)| Range::new(s + cursor_at, s + cursor_at))
            .collect();
        let after_sel = Selection::new(ranges, sel.primary_index());
        self.edit(w, cs, after_sel, Some(w));
        // shortcut: tab stops follow the primary cursor's copy only; the
        // others get the flattened text.
        if let Some(p) = parsed.filter(|p| p.stops.len() > 1) {
            let at = placed[sel.primary_index()].0;
            self.start_snippet(w, st.buf, at, p.stops);
        }
        if skipped {
            self.set_message(w, "completion: extra edits skipped", true);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_puts_prefix_matches_first() {
        let items = vec![
            json!({"label": "xfoo"}),
            json!({"label": "foobar", "sortText": "b"}),
            json!({"label": "Food", "sortText": "a"}),
            json!({"label": "bar"}),
            json!({"label": "f_o_o", "filterText": "fzoo"}),
        ];
        assert_eq!(filter(&items, "fo"), [2, 1, 4, 0]);
        assert_eq!(filter(&items, ""), [2, 1, 3, 4, 0]);
    }

    #[test]
    fn rows_show_kind_or_detail() {
        assert_eq!(
            row(
                &json!({"label": "len", "kind": 2, "labelDetails": {"detail": "()"}}),
                true
            ),
            MenuItem {
                label: "len()".into(),
                detail: "\u{f0a7} method".into()
            }
        );
        assert_eq!(
            row(&json!({"label": "len", "kind": 2}), false).detail,
            "method"
        );
        assert_eq!(
            row(&json!({"label": "x", "detail": "i32\nmore"}), false).detail,
            "i32"
        );
    }
}
