//! Decorations from language servers, kept as extmarks in session-owned
//! namespaces: semantic tokens (`@lsp.type.*`, `@lsp.mod.*`,
//! `@lsp.typemod.*`), inlay hints (inline virtual text, `inlay_hints`
//! option, hidden while inserting) and the references of the symbol under
//! the cursor (`LspReference{Text,Read,Write}`, `references_highlight`).
//! Requested from `update_lsp` whenever what they show is out of date.
//! Also the cursor line's diagnostics in full, as virtual lines below it
//! (`diagnostic_lines`, tiny-inline-diagnostic style).

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::position::{LspRange, Position, position_to_char, range_to_chars};
use super::{ClientId, Pending};
use crate::core::extmark::{Extmark, VirtTextPos};
use crate::core::ids::{BufferId, WindowId};
use crate::core::mode::Mode;
use crate::core::session::Session;

pub const NS_SEMANTIC: &str = "lsp.semantic";
pub const NS_INLAY: &str = "lsp.inlay";
pub const NS_REFERENCES: &str = "lsp.references";
pub const NS_DIAGNOSTIC_LINES: &str = "diagnostic.lines";

/// One kind of buffer decoration's request state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Req {
    /// The buffer version last asked about.
    pub version: Option<i32>,
    pub inflight: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deco {
    pub semantic: Req,
    pub inlay: Req,
}

/// Semantic tokens `data` (5-tuples of line delta, start delta, length,
/// type, modifier bits) as `(line, start, length, type, mods)`, absolute.
pub fn decode_tokens(data: &[u64]) -> Vec<(u32, u32, u32, u32, u32)> {
    let (mut line, mut start) = (0u32, 0u32);
    data.as_chunks::<5>()
        .0
        .iter()
        .map(|t| {
            let dl = t[0] as u32;
            line += dl;
            start = if dl == 0 {
                start + t[1] as u32
            } else {
                t[1] as u32
            };
            (line, start, t[2] as u32, t[3] as u32, t[4] as u32)
        })
        .collect()
}

impl Session {
    /// The id of highlight namespace `name`, made if new.
    pub(crate) fn namespace_id(&mut self, name: &str) -> u32 {
        let i = match self.hl_namespaces.iter().position(|n| n == name) {
            Some(i) => i,
            None => {
                self.hl_namespaces.push(name.to_string());
                self.hl_namespaces.len() - 1
            }
        };
        i as u32 + 1
    }

    /// The first running client of `buf` with `provider`.
    fn deco_client(&self, buf: BufferId, provider: &str) -> Option<ClientId> {
        self.lsp
            .clients
            .values()
            .find(|c| {
                c.state == super::client::State::Running
                    && c.docs.contains_key(&buf)
                    && c.supports(provider)
            })
            .map(|c| c.id)
    }

    fn uri_params(&self, id: ClientId, buf: BufferId) -> Value {
        let uri = &self.lsp.clients[&id].docs[&buf].uri;
        json!({ "textDocument": { "uri": uri } })
    }

    /// Asks for what is out of date. Called at the end of `update_lsp`.
    pub(crate) fn update_decorations(&mut self) {
        let attached: Vec<WindowId> = self
            .windows_iter()
            .filter(|w| w.is_attached())
            .map(|w| w.id)
            .collect();
        let mut shown: BTreeSet<BufferId> = BTreeSet::new();
        let mut inlay_on: BTreeSet<BufferId> = BTreeSet::new();
        let mut inserting: BTreeSet<BufferId> = BTreeSet::new();
        for &w in &attached {
            let win = self.window(w).expect("listed");
            for p in win.layout.panes() {
                if let Some(pane) = self.pane(p) {
                    shown.insert(pane.buffer);
                    if win.options.inlay_hints {
                        inlay_on.insert(pane.buffer);
                    }
                }
            }
            if win.mode == Mode::Insert {
                inserting.insert(self.focused_buffer(w));
            }
        }
        self.lsp.deco.retain(|b, _| shown.contains(b));
        for &buf in &shown {
            let Some(version) = self.buffer(buf).map(|b| b.version) else {
                continue;
            };
            let deco = self.lsp.deco.get(&buf).copied().unwrap_or_default();
            if let Some(id) = self.deco_client(buf, "semanticTokensProvider")
                && self.lsp.clients[&id].caps["semanticTokensProvider"]
                    .get("full")
                    .is_some_and(|f| f.as_bool() != Some(false))
                && !deco.semantic.inflight
                && deco.semantic.version != Some(version)
            {
                let params = self.uri_params(id, buf);
                let c = self.lsp.clients.get_mut(&id).expect("found");
                c.request(
                    "textDocument/semanticTokens/full",
                    params,
                    Pending::SemanticTokens { buf, version },
                );
                let d = self.lsp.deco.entry(buf).or_default();
                d.semantic = Req {
                    version: Some(version),
                    inflight: true,
                };
            }
            let want_inlay = inlay_on.contains(&buf) && !inserting.contains(&buf);
            if !want_inlay {
                if deco.inlay.version.is_some() {
                    let ns = self.namespace_id(NS_INLAY);
                    self.buffer_mut(buf)
                        .expect("shown")
                        .extmarks
                        .clear(ns, 0..usize::MAX);
                    self.lsp.deco.entry(buf).or_default().inlay = Req::default();
                }
            } else if let Some(id) = self.deco_client(buf, "inlayHintProvider")
                && !deco.inlay.inflight
                && deco.inlay.version != Some(version)
            {
                let lines = self.buffer(buf).expect("shown").text.len_lines() as u32;
                let mut params = self.uri_params(id, buf);
                params["range"] = json!({
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": lines, "character": 0 },
                });
                let c = self.lsp.clients.get_mut(&id).expect("found");
                c.request(
                    "textDocument/inlayHint",
                    params,
                    Pending::InlayHints { buf, version },
                );
                self.lsp.deco.entry(buf).or_default().inlay = Req {
                    version: Some(version),
                    inflight: true,
                };
            }
        }
        for &w in &attached {
            self.update_references(w);
            self.update_rename_preview(w);
        }
        self.update_diagnostic_lines(&attached);
    }

    /// Below the focused cursor line of each window with
    /// `diagnostic_lines` (outside Insert mode): its diagnostics, most
    /// severe first, every message line in `DiagnosticVirtualText*`.
    fn update_diagnostic_lines(&mut self, attached: &[WindowId]) {
        let ns = self.namespace_id(NS_DIAGNOSTIC_LINES);
        let mut want: std::collections::BTreeMap<BufferId, Vec<Extmark>> = Default::default();
        for &w in attached {
            let win = self.window(w).expect("listed");
            if !win.options.diagnostic_lines || win.mode == Mode::Insert {
                continue;
            }
            let buf = self.focused_buffer(w);
            let pane = self.pane(self.focused_pane_id(w)).expect("focused");
            let b = self.buffer(buf).expect("focused");
            let t = &b.text;
            let line = t.char_to_line(pane.selection.primary().cursor().min(t.len_chars()));
            let mut ds: Vec<_> = b
                .diagnostics
                .iter()
                .filter(|d| t.char_to_line(d.range.start.min(t.len_chars())) == line)
                .collect();
            if ds.is_empty() {
                continue;
            }
            ds.sort_by_key(|d| d.severity);
            let mut rows = Vec::new();
            for d in ds {
                let group = format!("DiagnosticVirtualText{}", d.severity.group());
                for (i, l) in d.message.lines().enumerate() {
                    let lead = if i == 0 { "  ● " } else { "    " };
                    rows.push(vec![(format!("{lead}{l}"), Some(group.clone()))]);
                }
            }
            let at = t.line_to_char(line);
            want.entry(buf).or_default().push(Extmark {
                start: at,
                end: at,
                virt_lines: rows,
                ..Extmark::default()
            });
        }
        let had = std::mem::take(&mut self.lsp.diagnostic_lines);
        for buf in had
            .iter()
            .chain(want.keys())
            .copied()
            .collect::<BTreeSet<_>>()
        {
            let marks = want.remove(&buf).unwrap_or_default();
            if !marks.is_empty() {
                self.lsp.diagnostic_lines.insert(buf);
            }
            if let Some(b) = self.buffer_mut(buf) {
                // Untouched when unchanged, so render caches stay valid.
                let same = b
                    .extmarks
                    .all()
                    .iter()
                    .filter(|m| m.ns == ns)
                    .map(|m| (&m.virt_lines, m.start))
                    .eq(marks.iter().map(|m| (&m.virt_lines, m.start)));
                if !same {
                    b.extmarks.replace_ns(ns, marks);
                }
            }
        }
    }

    /// Re-asks for the references under window `w`'s cursor once it
    /// leaves the ones shown (cleared while inserting or switched off).
    fn update_references(&mut self, w: WindowId) {
        let ns = self.namespace_id(NS_REFERENCES);
        let win = self.window(w).expect("attached");
        let (on, mode) = (win.options.references_highlight, win.mode);
        let buf = self.focused_buffer(w);
        let pane = self.focused_pane_id(w);
        let Some(b) = self.buffer(buf) else {
            return;
        };
        let cursor = self
            .pane(pane)
            .expect("focused")
            .selection
            .primary()
            .cursor();
        let key = (buf, b.version, cursor);
        let at = win.references_at;
        if at == Some(key) {
            return;
        }
        let client = (on && mode != Mode::Insert)
            .then(|| self.deco_client(buf, "documentHighlightProvider"))
            .flatten();
        let inside = at.is_some_and(|(ob, ov, _)| ob == buf && ov == b.version)
            && b.extmarks
                .all()
                .iter()
                .any(|m| m.ns == ns && m.start <= cursor && cursor < m.end);
        if inside && client.is_some() {
            self.window_mut(w).expect("attached").references_at = Some(key);
            return;
        }
        if let Some((ob, _, _)) = at
            && let Some(old) = self.buffer_mut(ob)
        {
            old.extmarks.clear(ns, 0..usize::MAX);
        }
        // Recorded only when asked, so a server that starts later is asked.
        self.window_mut(w).expect("attached").references_at = client.map(|_| key);
        let Some(id) = client else {
            return;
        };
        let params = self.lsp_position_params(w, id);
        let c = self.lsp.clients.get_mut(&id).expect("found");
        c.request(
            "textDocument/documentHighlight",
            params,
            Pending::References {
                w,
                buf,
                version: key.1,
                cursor,
            },
        );
    }

    pub(crate) fn references_reply(
        &mut self,
        id: ClientId,
        w: WindowId,
        (buf, version, cursor): (BufferId, i32, usize),
        v: &Value,
    ) {
        if self.window(w).and_then(|win| win.references_at) != Some((buf, version, cursor)) {
            return;
        }
        let enc = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.encoding)
            .unwrap_or_default();
        let ns = self.namespace_id(NS_REFERENCES);
        let Some(b) = self.buffer_mut(buf) else {
            return;
        };
        b.extmarks.clear(ns, 0..usize::MAX);
        for h in v.as_array().into_iter().flatten() {
            let Some(r) = h
                .get("range")
                .and_then(|r| serde_json::from_value::<LspRange>(r.clone()).ok())
            else {
                continue;
            };
            let span = range_to_chars(&b.text, r, enc);
            let group = match h.get("kind").and_then(Value::as_u64) {
                Some(2) => "LspReferenceRead",
                Some(3) => "LspReferenceWrite",
                _ => "LspReferenceText",
            };
            b.extmarks.set(Extmark {
                ns,
                start: span.start,
                end: span.end,
                priority: 4000,
                hl: Some(group.to_string()),
                ..Default::default()
            });
        }
    }

    /// `] ]` / `[ [`: the next (previous) highlighted reference, wrapping.
    pub(crate) fn goto_reference(&mut self, w: WindowId, forward: bool) -> Result<(), String> {
        let ns = self.namespace_id(NS_REFERENCES);
        let buf = self.focused_buffer(w);
        let pane = self.focused_pane_id(w);
        let cursor = self
            .pane(pane)
            .expect("focused")
            .selection
            .primary()
            .cursor();
        let starts: Vec<usize> = self
            .buffer(buf)
            .expect("focused")
            .extmarks
            .all()
            .iter()
            .filter(|m| m.ns == ns)
            .map(|m| m.start)
            .collect();
        let to = if forward {
            starts.iter().find(|&&s| s > cursor).or(starts.first())
        } else {
            starts.iter().rev().find(|&&s| s < cursor).or(starts.last())
        };
        let Some(&to) = to else {
            return Err("no references highlighted".to_string());
        };
        self.push_jump(w);
        let len = self.buffer(buf).expect("focused").text.len_chars();
        let p = self.pane_mut(pane).expect("focused");
        p.selection = crate::core::selection::Selection::new(
            vec![crate::core::selection::Range::point(to, len)],
            0,
        );
        self.ensure_cursor_visible(w);
        Ok(())
    }

    pub(crate) fn semantic_tokens_reply(
        &mut self,
        id: ClientId,
        buf: BufferId,
        version: i32,
        v: &Value,
    ) {
        if let Some(d) = self.lsp.deco.get_mut(&buf) {
            d.semantic.inflight = false;
        }
        let Some(c) = self.lsp.clients.get(&id) else {
            return;
        };
        if self.buffer(buf).is_none_or(|b| b.version != version) {
            return;
        }
        let legend = &c.caps["semanticTokensProvider"]["legend"];
        let names = |k: &str| -> Vec<String> {
            legend[k]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|t| t.as_str().unwrap_or("").to_string())
                        .collect()
                })
                .unwrap_or_default()
        };
        let (types, mods) = (names("tokenTypes"), names("tokenModifiers"));
        let enc = c.encoding;
        let lang = c.docs.get(&buf).map(|d| d.lang.clone()).unwrap_or_default();
        let data: Vec<u64> = v["data"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_u64).collect())
            .unwrap_or_default();
        let ns = self.namespace_id(NS_SEMANTIC);
        // Only groups the theme styles become marks (most tokens restyle
        // nothing); `name → styled` is cached for this reply.
        let mut styled: std::collections::HashMap<String, bool> = Default::default();
        let hl = &self.highlights;
        let mut want = |name: String| -> Option<String> {
            let on = *styled
                .entry(name.clone())
                .or_insert_with(|| hl.resolve(0, &name) != Default::default());
            on.then_some(name)
        };
        let text = &self.buffer(buf).expect("checked").text;
        let mut marks = Vec::new();
        for (line, start, len, ty, bits) in decode_tokens(&data) {
            let Some(ty) = types.get(ty as usize) else {
                continue;
            };
            let at = |character| position_to_char(text, Position { line, character }, enc);
            let (s, e) = (at(start), at(start + len));
            let mut groups = vec![(125, format!("@lsp.type.{ty}.{lang}"))];
            for (i, m) in mods.iter().enumerate() {
                if bits & (1 << i) != 0 {
                    groups.push((126, format!("@lsp.mod.{m}.{lang}")));
                    groups.push((127, format!("@lsp.typemod.{ty}.{m}.{lang}")));
                }
            }
            for (priority, g) in groups {
                if let Some(g) = want(g) {
                    marks.push(Extmark {
                        ns,
                        start: s,
                        end: e,
                        priority,
                        hl: Some(g),
                        ..Default::default()
                    });
                }
            }
        }
        let b = self.buffer_mut(buf).expect("checked");
        b.extmarks.replace_ns(ns, marks);
    }

    pub(crate) fn inlay_hints_reply(
        &mut self,
        id: ClientId,
        buf: BufferId,
        version: i32,
        v: &Value,
    ) {
        if let Some(d) = self.lsp.deco.get_mut(&buf) {
            d.inlay.inflight = false;
            if d.inlay.version != Some(version) {
                return;
            }
        } else {
            return;
        }
        let enc = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.encoding)
            .unwrap_or_default();
        let ns = self.namespace_id(NS_INLAY);
        let Some(b) = self.buffer_mut(buf).filter(|b| b.version == version) else {
            return;
        };
        let mut marks = Vec::new();
        for h in v.as_array().into_iter().flatten() {
            let Some(pos) = h
                .get("position")
                .and_then(|p| serde_json::from_value::<Position>(p.clone()).ok())
            else {
                continue;
            };
            let mut label = match &h["label"] {
                Value::String(s) => s.clone(),
                Value::Array(parts) => parts
                    .iter()
                    .filter_map(|p| p.get("value").and_then(Value::as_str))
                    .collect(),
                _ => continue,
            };
            if h["paddingLeft"].as_bool() == Some(true) {
                label.insert(0, ' ');
            }
            if h["paddingRight"].as_bool() == Some(true) {
                label.push(' ');
            }
            let at = position_to_char(&b.text, pos, enc);
            marks.push(Extmark {
                ns,
                start: at,
                end: at,
                virt_text: vec![(label, Some("LspInlayHint".to_string()))],
                virt_text_pos: VirtTextPos::Inline,
                ..Default::default()
            });
        }
        b.extmarks.replace_ns(ns, marks);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_decode_relative_positions() {
        let data = [0, 3, 2, 0, 0, 0, 5, 1, 1, 1, 2, 1, 4, 0, 0];
        assert_eq!(
            decode_tokens(&data),
            [(0, 3, 2, 0, 0), (0, 8, 1, 1, 1), (2, 1, 4, 0, 0)]
        );
    }
}
