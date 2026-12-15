//! Previews before LSP changes land: the rename prompt shows the new name
//! live at each reference in the buffer (live-rename style: the old text
//! struck through, the new name inline before it), and the code action
//! menu shows the selected action's edit as a line diff (tiny-code-action
//! style) beside it.

use ropey::Rope;
use serde_json::Value;

use super::decorate::NS_REFERENCES;
use super::position::text_edits;
use super::uri::uri_to_path;
use crate::core::extmark::{Extmark, VirtTextPos};
use crate::core::ids::WindowId;
use crate::core::menu::MenuSource;
use crate::core::popup::Popup;
use crate::core::prompt::PromptKind;
use crate::core::session::{Session, same_file};
use crate::core::text::{CharClass, char_class};

pub const NS_RENAME: &str = "lsp.rename";

/// Lines shown of a code action's diff at most.
const DIFF_LINES: usize = 40;

impl Session {
    /// Refreshes the rename preview of window `w` from its prompt line,
    /// or clears it once the rename prompt is gone. The places are the
    /// highlighted references when the cursor is on one, else the whole
    /// word occurrences of the word under the cursor.
    pub(crate) fn update_rename_preview(&mut self, w: WindowId) {
        let ns = self.namespace_id(NS_RENAME);
        let buf = self.focused_buffer(w);
        let line = self
            .window(w)
            .and_then(|win| win.prompt.as_ref())
            .filter(|p| p.kind == PromptKind::Rename)
            .map(|p| p.line.clone());
        let Some(b) = self.buffer(buf) else {
            return;
        };
        let Some(new) = line else {
            if b.extmarks.all().iter().any(|m| m.ns == ns) {
                self.buffer_mut(buf)
                    .expect("focused")
                    .extmarks
                    .clear(ns, 0..usize::MAX);
            }
            return;
        };
        let refs = self.namespace_id(NS_REFERENCES);
        let b = self.buffer(buf).expect("focused");
        let cursor = self
            .pane(self.focused_pane_id(w))
            .expect("focused")
            .selection
            .primary()
            .cursor();
        let mut places: Vec<(usize, usize)> = b
            .extmarks
            .all()
            .iter()
            .filter(|m| m.ns == refs)
            .map(|m| (m.start, m.end))
            .collect();
        if !places.iter().any(|&(a, z)| a <= cursor && cursor < z) {
            places = word_places(&b.text, cursor);
        }
        let marks = places
            .into_iter()
            .map(|(start, end)| Extmark {
                start,
                end,
                hl: Some("LspRenameOld".into()),
                virt_text: vec![(new.clone(), Some("LspRenameNew".into()))],
                virt_text_pos: VirtTextPos::Inline,
                ..Extmark::default()
            })
            .collect();
        self.buffer_mut(buf)
            .expect("focused")
            .extmarks
            .replace_ns(ns, marks);
    }

    /// Sets the code action menu's side popup to the selected action's
    /// edit as a diff, when the action carries one.
    pub(crate) fn code_action_selected(&mut self, w: WindowId) {
        let Some(menu) = self.window(w).and_then(|win| win.menu.as_ref()) else {
            return;
        };
        let MenuSource::CodeActions(list) = &menu.source else {
            return;
        };
        let Some((id, action)) = menu.selected.and_then(|r| list.get(r)).cloned() else {
            return;
        };
        let enc = self
            .lsp
            .clients
            .get(&id)
            .map(|c| c.encoding)
            .unwrap_or_default();
        let edit = action.get("edit").cloned().unwrap_or(Value::Null);
        let mut lines = Vec::new();
        for (uri, _, edits) in super::edit::documents(&edit).unwrap_or_default() {
            let Some(path) = uri_to_path(&uri) else {
                continue;
            };
            let text = match self
                .buffers_iter()
                .find(|b| b.path.as_deref().is_some_and(|p| same_file(p, &path)))
            {
                Some(b) => b.text.clone(),
                None => match std::fs::read_to_string(&path) {
                    Ok(t) => Rope::from_str(&t),
                    Err(_) => continue,
                },
            };
            let Ok(cs) = text_edits(&text, &edits, enc) else {
                continue;
            };
            let mut after = text.clone();
            cs.apply(&mut after);
            let name = path
                .file_name()
                .map_or(uri.clone(), |n| n.to_string_lossy().into_owned());
            lines.push(format!("{name}:"));
            lines.extend(line_diff(&text.to_string(), &after.to_string()));
        }
        if lines.len() > DIFF_LINES {
            lines.truncate(DIFF_LINES);
            lines.push("…".into());
        }
        let menu = self
            .window_mut(w)
            .and_then(|win| win.menu.as_mut())
            .expect("checked");
        menu.doc = (!lines.is_empty()).then(|| Popup::new(lines));
    }
}

/// Every whole-word occurrence of the word at `cursor`.
fn word_places(text: &Rope, cursor: usize) -> Vec<(usize, usize)> {
    let len = text.len_chars();
    let word = |i: usize| i < len && char_class(text.char(i)) == CharClass::Word;
    if !word(cursor) {
        return Vec::new();
    }
    let (mut a, mut z) = (cursor, cursor);
    while a > 0 && word(a - 1) {
        a -= 1;
    }
    while word(z) {
        z += 1;
    }
    let target: Vec<char> = text.slice(a..z).chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < len {
        if word(i) && (i == 0 || !word(i - 1)) {
            let mut j = i;
            while word(j) {
                j += 1;
            }
            if j - i == target.len() && text.slice(i..j).chars().eq(target.iter().copied()) {
                out.push((i, j));
            }
            i = j;
        } else {
            i += 1;
        }
    }
    out
}

/// `- old` / `+ new` lines for each changed run of lines.
fn line_diff(old: &str, new: &str) -> Vec<String> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    let head = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let mut out: Vec<String> = a[head..a.len() - tail]
        .iter()
        .map(|l| format!("- {l}"))
        .collect();
    out.extend(b[head..b.len() - tail].iter().map(|l| format!("+ {l}")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_words_and_line_diffs() {
        let t = Rope::from_str("ab abc ab\nxab ab\n");
        assert_eq!(word_places(&t, 1), [(0, 2), (7, 9), (14, 16)]);
        assert!(word_places(&t, 2).is_empty());
        assert_eq!(
            line_diff("a\nb\nc\n", "a\nB\nB2\nc\n"),
            ["- b", "+ B", "+ B2"]
        );
    }
}
