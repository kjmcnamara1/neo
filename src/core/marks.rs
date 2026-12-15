//! Marks: named saved selections, kept by file path so they outlive the
//! buffer and a server restart. `a`–`z` are per file; any other name is
//! global (one per session). `` ` `` + name saves the focused pane's
//! selections (recording a jump), `` ` ` `` only records a jump; `'` + name
//! restores a mark (recording a jump); `' '` swaps with the position the
//! last jump left, without touching the jumplist. A mark's name shows in
//! the sign column on its primary cursor's line.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::changeset::ChangeSet;
use crate::core::ids::{BufferId, WindowId};
use crate::core::selection::{Range, Selection};
use crate::core::session::Session;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mark {
    pub name: char,
    pub path: PathBuf,
    /// Char ranges (anchor, head) and the primary's index.
    pub ranges: Vec<(usize, usize)>,
    pub primary: usize,
}

impl Mark {
    fn selection(&self, len: usize) -> Selection {
        let ranges = self.ranges.iter().map(|&(a, h)| Range::new(a, h)).collect();
        Selection::new(ranges, self.primary).clamp(len)
    }

    fn cursor(&self) -> usize {
        let (a, h) = self.ranges[self.primary];
        Range::new(a, h).cursor()
    }

    /// Whether this mark answers to `name` in the file `path`.
    fn is(&self, name: char, path: &Path) -> bool {
        self.name == name && (!name.is_ascii_lowercase() || self.path == path)
    }
}

impl Session {
    fn buffer_path(&self, buf: BufferId) -> Option<&Path> {
        self.buffer(buf).and_then(|b| b.path.as_deref())
    }

    pub(crate) fn set_mark(&mut self, w: WindowId, name: char) -> Result<(), String> {
        if name == '`' {
            self.push_jump(w);
            return Ok(());
        }
        if name == '\'' || name.is_control() || name.is_whitespace() {
            return Err(format!("invalid mark name {name:?}"));
        }
        let pane = self.focused_pane_id(w);
        let p = self.pane(pane).ok_or("no pane")?;
        let sel = p.selection.clone();
        let path = self
            .buffer_path(p.buffer)
            .ok_or("marks need a file")?
            .to_path_buf();
        self.marks.retain(|m| !m.is(name, &path));
        self.marks.push(Mark {
            name,
            path,
            ranges: sel.ranges().iter().map(|r| (r.anchor, r.head)).collect(),
            primary: sel.primary_index(),
        });
        self.push_jump(w);
        Ok(())
    }

    pub(crate) fn goto_mark(&mut self, w: WindowId, name: char) -> Result<(), String> {
        let here = self.focused_buffer(w);
        let here = self
            .buffer_path(here)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let mark = self
            .marks
            .iter()
            .find(|m| m.is(name, &here))
            .cloned()
            .ok_or_else(|| format!("no mark {name}"))?;
        let space = self.window(w).map(|win| win.space);
        let buf = self
            .load_buffer(&mark.path, space)
            .map_err(|e| format!("mark {name}: {e}"))?;
        let len = self.buffer(buf).map_or(0, |b| b.text.len_chars());
        self.push_jump(w);
        self.go_to(w, buf, mark.selection(len));
        Ok(())
    }

    /// `' '`: back to where the last jump left, and again to return.
    pub(crate) fn jump_alternate(&mut self, w: WindowId) -> Result<(), String> {
        let pane = self.focused_pane_id(w);
        let p = self.pane(pane).ok_or("no pane")?;
        let here = (p.buffer, p.selection.clone());
        let (buf, sel) = p
            .jumps
            .alternate()
            .filter(|(b, _)| self.buffer(*b).is_some())
            .cloned()
            .ok_or("no previous jump")?;
        self.pane_mut(pane)
            .expect("pane exists")
            .jumps
            .set_alternate(here);
        self.go_to(w, buf, sel);
        Ok(())
    }

    /// Maps the marks of `buf`'s file through `cs`.
    pub(crate) fn map_marks(&mut self, buf: BufferId, cs: &ChangeSet) {
        let Some(path) = self.buffer_path(buf).map(Path::to_path_buf) else {
            return;
        };
        for m in self.marks.iter_mut().filter(|m| m.path == path) {
            for (a, h) in &mut m.ranges {
                let r = cs
                    .map_selection(&Selection::single(Range::new(*a, *h)))
                    .primary();
                (*a, *h) = (r.anchor, r.head);
            }
        }
    }

    /// The marks of `buf`'s file: name and primary cursor char.
    pub(crate) fn buffer_marks(&self, buf: BufferId) -> Vec<(char, usize)> {
        let Some(path) = self.buffer_path(buf) else {
            return Vec::new();
        };
        self.marks
            .iter()
            .filter(|m| m.path == path)
            .map(|m| (m.name, m.cursor()))
            .collect()
    }

    /// Which-key rows for the marks `w` can reach: this file's and the
    /// global ones, by name, with `file:line`.
    pub(crate) fn mark_rows(&self, w: WindowId) -> Vec<(String, String)> {
        let here = self
            .buffer_path(self.focused_buffer(w))
            .map(Path::to_path_buf);
        let mut rows: Vec<(String, String)> = self
            .marks
            .iter()
            .filter(|m| !m.name.is_ascii_lowercase() || Some(&m.path) == here.as_ref())
            .map(|m| {
                let line = match self.buffer_for_file(&m.path).and_then(|b| self.buffer(b)) {
                    Some(b) => b.text.char_to_line(m.cursor().min(b.text.len_chars())) + 1,
                    None => 0,
                };
                let name = m.path.file_name().map_or_else(
                    || m.path.display().to_string(),
                    |n| n.to_string_lossy().into_owned(),
                );
                let place = if line > 0 {
                    format!("{name}:{line}")
                } else {
                    name
                };
                (m.name.to_string(), place)
            })
            .collect();
        rows.sort();
        rows
    }
}

#[cfg(test)]
mod tests {
    use crate::core::action::tests::fx;
    use crate::core::key::{Key, KeyCode};
    use crate::core::selection::{Range, Selection};

    fn press(f: &mut crate::core::action::tests::Fx, keys: &str) {
        for c in keys.chars() {
            f.s.handle_key(f.w, Key::char(c));
        }
    }

    #[test]
    fn set_restore_alternate_and_sign() {
        let mut f = fx(40, 10);
        f.open_text("one\ntwo\nthree\nfour\n");
        let buf = f.s.focused_buffer(f.w);
        let two = Selection::new(vec![Range::new(4, 5), Range::new(8, 9)], 1);
        f.s.set_selection(f.w, two.clone());
        press(&mut f, "`a");
        // Sign on the primary cursor's line.
        assert_eq!(f.s.buffer_marks(buf), [('a', 8)]);
        // Move away, restore: all selections come back.
        let away = Selection::single(Range::new(15, 16));
        f.s.set_selection(f.w, away.clone());
        press(&mut f, "'a");
        assert_eq!(f.sel(), two);
        // `''` alternates without growing the jumplist.
        let jumps = |f: &crate::core::action::tests::Fx| {
            f.s.pane(f.s.focused_pane_id(f.w)).unwrap().jumps.clone()
        };
        let before = jumps(&f);
        press(&mut f, "''");
        assert_eq!(f.sel(), away);
        press(&mut f, "''");
        assert_eq!(f.sel(), two);
        press(&mut f, "''");
        assert_eq!(f.sel(), away);
        assert_eq!(jumps(&f).len(), before.len());
        // Marks follow edits.
        f.s.set_selection(f.w, Selection::single(Range::new(0, 1)));
        f.s.handle_key(f.w, Key::char('i'));
        press(&mut f, "xx");
        f.s.handle_key(
            f.w,
            Key {
                code: KeyCode::Esc,
                mods: Default::default(),
            },
        );
        assert_eq!(f.s.buffer_marks(buf), [('a', 10)]);
        // Which-key lists marks while `'` waits.
        press(&mut f, "'");
        let p = f.s.which_key_popup(f.w).unwrap();
        assert!(
            p.rows
                .iter()
                .any(|(r, _)| r.contains(" a ") && r.contains("f.txt:3")),
            "{:?}",
            p.rows
        );
    }

    #[test]
    fn lowercase_marks_are_per_file_and_others_global() {
        let mut f = fx(40, 10);
        let a = f._tmp.path().join("a.txt");
        let b = f._tmp.path().join("b.txt");
        std::fs::write(&a, "aaaa\n").unwrap();
        std::fs::write(&b, "bbbb\n").unwrap();
        f.s.open_file(f.w, &a).unwrap();
        f.s.set_selection(f.w, Selection::single(Range::new(2, 3)));
        press(&mut f, "`x`G");
        f.s.open_file(f.w, &b).unwrap();
        // No `x` in b.txt; setting one doesn't replace a.txt's.
        assert!(
            f.s.apply(f.w, crate::core::action::Action::GotoMark('x'))
                .is_err()
        );
        press(&mut f, "`x");
        assert_eq!(f.s.marks.len(), 3);
        // `G` is global: it opens a.txt.
        press(&mut f, "'G");
        let buf = f.s.focused_buffer(f.w);
        assert_eq!(f.s.buffer(buf).unwrap().path.as_deref(), Some(a.as_path()));
        assert_eq!(f.sel(), Selection::single(Range::new(2, 3)));
    }

    #[test]
    fn double_backtick_records_a_jump() {
        let mut f = fx(40, 10);
        f.open_text("one\ntwo\n");
        f.s.set_selection(f.w, Selection::single(Range::new(4, 5)));
        press(&mut f, "``");
        assert!(f.s.marks.is_empty());
        f.s.set_selection(f.w, Selection::single(Range::new(0, 1)));
        f.s.apply(f.w, crate::core::action::Action::JumpBackward)
            .unwrap();
        assert_eq!(f.sel(), Selection::single(Range::new(4, 5)));
    }

    #[test]
    fn registers_which_key() {
        let mut f = fx(60, 12);
        f.open_text("hello\n");
        press(&mut f, "wy\"");
        let p = f.s.which_key_popup(f.w).unwrap();
        assert!(
            p.rows.iter().any(|(r, _)| r.contains("hello")),
            "{:?}",
            p.rows
        );
        // `%` (this file) and `_` (black hole) always list, described.
        assert!(
            p.rows
                .iter()
                .any(|(l, _)| l.contains('%') && l.contains("current file")),
            "{:?}",
            p.rows
        );
        assert!(
            p.rows
                .iter()
                .any(|(l, _)| l.contains('_') && l.contains("black hole")),
            "{:?}",
            p.rows
        );
    }

    #[test]
    fn percent_register_is_the_absolute_path() {
        let mut f = fx(80, 12);
        f.open_text("hello\n");
        let path =
            f.s.buffer(f.buffer_of(f.focus()))
                .unwrap()
                .path
                .clone()
                .unwrap();
        press(&mut f, "\"%p");
        assert!(
            f.text().contains(&path.display().to_string()),
            "{} in {:?}",
            path.display(),
            f.text()
        );
    }

    #[test]
    fn marks_survive_a_restart() {
        let mut f = fx(40, 10);
        f.open_text("one\ntwo\n");
        f.s.set_selection(f.w, Selection::single(Range::new(4, 5)));
        press(&mut f, "`q");
        let json = serde_json::to_string(&f.s.snapshot()).unwrap();
        let mut g = fx(40, 10);
        g.s.restore(serde_json::from_str(&json).unwrap());
        assert_eq!(g.s.marks, f.s.marks);
    }
}
