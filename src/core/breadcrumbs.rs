//! Breadcrumbs (dropbar style): the focused file's path under its space
//! root, then the named tree-sitter nodes around a pane's cursor, drawn on
//! a pane's top row with the `winbar` option and listed by
//! `neo.breadcrumbs()`.

use crate::core::ids::{PaneId, WindowId};
use crate::core::layout::Rect;
use crate::core::session::Session;

/// One crumb: its text and, for a symbol, the char where it starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Crumb {
    pub text: String,
    pub at: Option<usize>,
}

pub const SEPARATOR: &str = " ❯ ";

impl Session {
    /// `pane`'s crumbs, or none for a pane without a file.
    pub fn breadcrumbs(&self, w: WindowId, pane: PaneId) -> Vec<Crumb> {
        let Some(p) = self.pane(pane) else {
            return Vec::new();
        };
        let Some(b) = self.buffer(p.buffer) else {
            return Vec::new();
        };
        let Some(path) = &b.path else {
            return Vec::new();
        };
        let root = self
            .window(w)
            .and_then(|win| self.space(win.space))
            .map(|sp| sp.root.clone());
        let rel = root
            .and_then(|r| path.strip_prefix(r).ok().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| path.clone());
        let mut out: Vec<Crumb> = rel
            .iter()
            .map(|c| Crumb {
                text: c.to_string_lossy().into_owned(),
                at: None,
            })
            .filter(|c| c.text != "/")
            .collect();
        let Some(syn) = &b.syntax else {
            return out;
        };
        let t = &b.text;
        let cursor = p.selection.primary().cursor().min(t.len_chars());
        let byte = t.char_to_byte(cursor);
        // Named nodes with a `name` field around the cursor, outermost
        // first, across layers (deepest layer innermost).
        let mut found: Vec<(usize, usize, String)> = Vec::new();
        for l in &syn.layers {
            let mut node = l.tree.root_node().descendant_for_byte_range(byte, byte);
            while let Some(n) = node {
                if let Some(name) = n.child_by_field_name("name")
                    && n.is_named()
                    && name.end_byte() <= t.len_bytes()
                {
                    let text: String = t
                        .byte_slice(name.start_byte()..name.end_byte())
                        .chars()
                        .take_while(|c| *c != '\n')
                        .collect();
                    found.push((n.start_byte(), n.end_byte(), text));
                }
                node = n.parent();
            }
        }
        found.sort_by_key(|&(a, b, _)| (a, std::cmp::Reverse(b)));
        found.dedup_by_key(|(a, b, _)| (*a, *b));
        out.extend(found.into_iter().map(|(a, _, text)| Crumb {
            text,
            at: Some(t.byte_to_char(a)),
        }));
        out
    }

    /// Whether `pane` draws breadcrumbs on its top row: a tiled file pane
    /// with `winbar` on, taller than one row.
    pub fn pane_has_winbar(&self, w: WindowId, pane: PaneId) -> bool {
        self.window(w).is_some_and(|win| {
            win.options.winbar
                && win.layout.panel_of(pane).is_none()
                && self
                    .pane(pane)
                    .and_then(|p| self.buffer(p.buffer))
                    .is_some_and(|b| {
                        b.path.is_some()
                            && b.explorer.is_none()
                            && b.items.is_none()
                            && b.term.is_none()
                    })
        })
    }

    /// The breadcrumbs row of `pane` drawn in `rect` (the pane's whole
    /// rect), if it has one.
    pub fn winbar_rect(&self, w: WindowId, pane: PaneId, rect: Rect) -> Option<Rect> {
        (self.pane_has_winbar(w, pane) && rect.height > 1).then_some(Rect { height: 1, ..rect })
    }
}

#[cfg(test)]
mod tests {
    use crate::core::action::Action;
    use crate::core::action::tests::fx;

    #[test]
    fn path_crumbs_and_winbar_row() {
        let mut f = fx(40, 10);
        let root = f.root();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.txt"), "x\n").unwrap();
        f.do_(Action::OpenFile {
            path: root.join("src/a.txt"),
            force: false,
        });
        let p = f.focus();
        let texts: Vec<String> =
            f.s.breadcrumbs(f.w, p)
                .into_iter()
                .map(|c| c.text)
                .collect();
        assert_eq!(texts, ["src", "a.txt"]);
        let before = f.s.text_rect(f.w, p).unwrap();
        f.s.window_mut(f.w).unwrap().options.winbar = true;
        let after = f.s.text_rect(f.w, p).unwrap();
        assert_eq!((after.y, after.height), (before.y + 1, before.height - 1));
    }
}
