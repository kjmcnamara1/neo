//! Decorations from language servers, kept as extmarks in session-owned
//! namespaces: semantic tokens (`@lsp.type.*`, `@lsp.mod.*`,
//! `@lsp.typemod.*`), inlay hints (inline virtual text, `inlay_hints`
//! option, hidden while inserting) and the references of the symbol under
//! the cursor (`LspReference{Text,Read,Write}`, `references_highlight`).
//! Requested from `update_lsp` whenever what they show is out of date.
//! Also the cursor line's diagnostics in full, as virtual lines below it
//! (`diagnostic_lines`, tiny-inline-diagnostic style).

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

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

/// How long a request waits for its reply: a decoration request blocks the
/// next one this long, and any request is dropped after twice this.
pub const REQUEST_TTL: Duration = Duration::from_secs(10);

/// One kind of buffer decoration's request state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Req {
    /// The buffer version last asked about.
    pub version: Option<i32>,
    /// When the unanswered request went out.
    pub inflight: Option<Instant>,
}

impl Req {
    /// Whether to ask (again) about `version`: nothing is waiting, and the
    /// version moved or the last request went unanswered past the TTL.
    fn wants(&self, version: i32, now: Instant) -> bool {
        match self.inflight {
            Some(t) => now.saturating_duration_since(t) >= REQUEST_TTL,
            None => self.version != Some(version),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Deco {
    pub semantic: Req,
    pub inlay: Req,
}

#[derive(Clone, Debug)]
pub(crate) enum DecodeJob {
    SemanticTokens {
        buf: BufferId,
        version: i32,
        text: ropey::Rope,
        encoding: super::position::Encoding,
        ns: u32,
        type_groups: Vec<Option<String>>,
        mod_groups: Vec<Option<String>>,
        typemod_groups: Vec<Vec<Option<String>>>,
    },
    InlayHints {
        buf: BufferId,
        version: i32,
        text: ropey::Rope,
        encoding: super::position::Encoding,
        ns: u32,
    },
}

#[derive(Debug)]
pub enum DecodedReply {
    SemanticTokens {
        buf: BufferId,
        version: i32,
        ns: u32,
        marks: Vec<Extmark>,
    },
    InlayHints {
        buf: BufferId,
        version: i32,
        ns: u32,
        marks: Vec<Extmark>,
    },
}

struct LegendGroups {
    type_groups: Vec<Option<String>>,
    mod_groups: Vec<Option<String>>,
    typemod_groups: Vec<Vec<Option<String>>>,
}

fn resolve_legend_groups(
    legend: &Value,
    lang: &str,
    hl: &crate::highlight::Highlights,
) -> LegendGroups {
    let names = |k: &str| -> Vec<&str> {
        legend[k]
            .as_array()
            .map(|a| a.iter().map(|t| t.as_str().unwrap_or("")).collect())
            .unwrap_or_default()
    };
    let (types, mods) = (names("tokenTypes"), names("tokenModifiers"));
    let mut styled: std::collections::HashMap<String, bool> = Default::default();
    let mut want = |name: String| -> Option<String> {
        let on = *styled
            .entry(name.clone())
            .or_insert_with(|| hl.resolve(0, &name) != Default::default());
        on.then_some(name)
    };
    let type_groups = types
        .iter()
        .map(|ty| want(format!("@lsp.type.{ty}.{lang}")))
        .collect();
    let mod_groups = mods
        .iter()
        .map(|m| want(format!("@lsp.mod.{m}.{lang}")))
        .collect();
    let typemod_groups = types
        .iter()
        .map(|ty| {
            mods.iter()
                .map(|m| want(format!("@lsp.typemod.{ty}.{m}.{lang}")))
                .collect()
        })
        .collect();
    LegendGroups {
        type_groups,
        mod_groups,
        typemod_groups,
    }
}

pub(crate) fn decode_semantic_marks(
    text: &ropey::Rope,
    encoding: super::position::Encoding,
    ns: u32,
    type_groups: &[Option<String>],
    mod_groups: &[Option<String>],
    typemod_groups: &[Vec<Option<String>>],
    v: &Value,
) -> Vec<Extmark> {
    let data: Vec<u64> = v["data"]
        .as_array()
        .map(|a| a.iter().filter_map(Value::as_u64).collect())
        .unwrap_or_default();
    let mut marks = Vec::new();
    for (line, start, len, ty, bits) in decode_tokens(&data) {
        let ty = ty as usize;
        if ty >= type_groups.len() {
            continue;
        }
        let at = |character| position_to_char(text, Position { line, character }, encoding);
        let (s, e) = (at(start), at(start + len));
        if let Some(g) = &type_groups[ty] {
            marks.push(Extmark {
                ns,
                start: s,
                end: e,
                priority: 125,
                hl: Some(g.clone()),
                ..Default::default()
            });
        }
        for (i, mod_g) in mod_groups.iter().enumerate() {
            if bits & (1 << i) != 0 {
                if let Some(g) = mod_g {
                    marks.push(Extmark {
                        ns,
                        start: s,
                        end: e,
                        priority: 126,
                        hl: Some(g.clone()),
                        ..Default::default()
                    });
                }
                if let Some(g) = typemod_groups
                    .get(ty)
                    .and_then(|row| row.get(i))
                    .and_then(|g| g.as_ref())
                {
                    marks.push(Extmark {
                        ns,
                        start: s,
                        end: e,
                        priority: 127,
                        hl: Some(g.clone()),
                        ..Default::default()
                    });
                }
            }
        }
    }
    marks
}

pub(crate) fn decode_inlay_marks(
    text: &ropey::Rope,
    encoding: super::position::Encoding,
    ns: u32,
    v: &Value,
) -> Vec<Extmark> {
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
        let at = position_to_char(text, pos, encoding);
        marks.push(Extmark {
            ns,
            start: at,
            end: at,
            virt_text: vec![(label, Some("LspInlayHint".to_string()))],
            virt_text_pos: VirtTextPos::Inline,
            ..Default::default()
        });
    }
    marks
}

pub(crate) fn decode_job(job: &DecodeJob, v: &Value) -> DecodedReply {
    match job {
        DecodeJob::SemanticTokens {
            buf,
            version,
            text,
            encoding,
            ns,
            type_groups,
            mod_groups,
            typemod_groups,
        } => DecodedReply::SemanticTokens {
            buf: *buf,
            version: *version,
            ns: *ns,
            marks: decode_semantic_marks(
                text,
                *encoding,
                *ns,
                type_groups,
                mod_groups,
                typemod_groups,
                v,
            ),
        },
        DecodeJob::InlayHints {
            buf,
            version,
            text,
            encoding,
            ns,
        } => DecodedReply::InlayHints {
            buf: *buf,
            version: *version,
            ns: *ns,
            marks: decode_inlay_marks(text, *encoding, *ns, v),
        },
    }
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
        let now = Instant::now();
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
                && deco.semantic.wants(version, now)
            {
                let params = self.uri_params(id, buf);
                let ns = self.namespace_id(NS_SEMANTIC);
                let text = self.buffer(buf).expect("shown").text.clone();
                let (enc, legend, lang) = {
                    let c = &self.lsp.clients[&id];
                    (
                        c.encoding,
                        c.caps["semanticTokensProvider"]["legend"].clone(),
                        c.docs.get(&buf).map(|d| d.lang.clone()).unwrap_or_default(),
                    )
                };
                let groups = resolve_legend_groups(&legend, &lang, &self.highlights);
                let c = self.lsp.clients.get_mut(&id).expect("found");
                let req_id = c.request(
                    "textDocument/semanticTokens/full",
                    params,
                    Pending::SemanticTokens { buf, version },
                );
                self.lsp.decode_regs.push((
                    id,
                    req_id,
                    DecodeJob::SemanticTokens {
                        buf,
                        version,
                        text,
                        encoding: enc,
                        ns,
                        type_groups: groups.type_groups,
                        mod_groups: groups.mod_groups,
                        typemod_groups: groups.typemod_groups,
                    },
                ));
                let d = self.lsp.deco.entry(buf).or_default();
                d.semantic = Req {
                    version: Some(version),
                    inflight: Some(now),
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
                && deco.inlay.wants(version, now)
            {
                let text = self.buffer(buf).expect("shown").text.clone();
                let lines = text.len_lines() as u32;
                let ns = self.namespace_id(NS_INLAY);
                let mut params = self.uri_params(id, buf);
                params["range"] = json!({
                    "start": { "line": 0, "character": 0 },
                    "end": { "line": lines, "character": 0 },
                });
                let c = self.lsp.clients.get_mut(&id).expect("found");
                let enc = c.encoding;
                let req_id = c.request(
                    "textDocument/inlayHint",
                    params,
                    Pending::InlayHints { buf, version },
                );
                self.lsp.decode_regs.push((
                    id,
                    req_id,
                    DecodeJob::InlayHints {
                        buf,
                        version,
                        text,
                        encoding: enc,
                        ns,
                    },
                ));
                self.lsp.deco.entry(buf).or_default().inlay = Req {
                    version: Some(version),
                    inflight: Some(now),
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
                .diagnostics()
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
        let extend = self
            .window(w)
            .is_some_and(|win| win.mode == crate::core::mode::Mode::Extend);
        let len = self.buffer(buf).expect("focused").text.len_chars();
        let p = self.pane_mut(pane).expect("focused");
        p.selection = if extend {
            let r = p.selection.primary().put_cursor(to, len, true);
            p.selection.clone().replace_primary(r)
        } else {
            crate::core::selection::Selection::single(crate::core::selection::Range::point(to, len))
        };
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
            d.semantic.inflight = None;
        }
        let Some(c) = self.lsp.clients.get(&id) else {
            return;
        };
        if self.buffer(buf).is_none_or(|b| b.version != version) {
            return;
        }
        let legend = c.caps["semanticTokensProvider"]["legend"].clone();
        let enc = c.encoding;
        let lang = c.docs.get(&buf).map(|d| d.lang.clone()).unwrap_or_default();
        let ns = self.namespace_id(NS_SEMANTIC);
        let groups = resolve_legend_groups(&legend, &lang, &self.highlights);
        let text = &self.buffer(buf).expect("checked").text;
        let marks = decode_semantic_marks(
            text,
            enc,
            ns,
            &groups.type_groups,
            &groups.mod_groups,
            &groups.typemod_groups,
            v,
        );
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
            d.inlay.inflight = None;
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
        let marks = decode_inlay_marks(&b.text, enc, ns, v);
        b.extmarks.replace_ns(ns, marks);
    }

    pub(crate) fn apply_decoded_reply(&mut self, id: ClientId, req_id: i64, decoded: DecodedReply) {
        let Some(c) = self.lsp.clients.get_mut(&id) else {
            return;
        };
        if c.pending.remove(&req_id).is_none() {
            return;
        }
        match decoded {
            DecodedReply::SemanticTokens {
                buf,
                version,
                ns,
                marks,
            } => {
                if let Some(d) = self.lsp.deco.get_mut(&buf) {
                    d.semantic.inflight = None;
                }
                if let Some(b) = self.buffer_mut(buf).filter(|b| b.version == version) {
                    b.extmarks.replace_ns(ns, marks);
                }
            }
            DecodedReply::InlayHints {
                buf,
                version,
                ns,
                marks,
            } => {
                let Some(d) = self.lsp.deco.get_mut(&buf) else {
                    return;
                };
                d.inlay.inflight = None;
                if d.inlay.version != Some(version) {
                    return;
                }
                if let Some(b) = self.buffer_mut(buf).filter(|b| b.version == version) {
                    b.extmarks.replace_ns(ns, marks);
                }
            }
        }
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
