//! Marks: named saved selections. `` ` `` + name saves the focused pane's
//! selections (and records a jump); `'` + name restores them (recording a
//! jump); `' '` swaps the current position with the last jump. A mark's
//! name shows in the sign column on its primary cursor's line.

use crate::core::extmark::Extmark;
use crate::core::ids::WindowId;
use crate::core::session::Session;

pub const NS_MARKS: &str = "marks";

impl Session {
    pub(crate) fn set_mark(&mut self, w: WindowId, name: char) -> Result<(), String> {
        if name == '\'' || name.is_control() || name.is_whitespace() {
            return Err(format!("invalid mark name {name:?}"));
        }
        let pane = self.focused_pane_id(w);
        let Some(p) = self.pane(pane) else {
            return Err("no pane".into());
        };
        let (buf, sel) = (p.buffer, p.selection.clone());
        let ns = self.namespace_id(NS_MARKS);
        let id = name as u32;
        if let Some((old, _)) = self.marks.get(&name).cloned()
            && let Some(b) = self.buffer_mut(old)
        {
            b.extmarks.del(ns, id);
        }
        let at = sel.primary().cursor();
        if let Some(b) = self.buffer_mut(buf) {
            b.extmarks.set(Extmark {
                id,
                ns,
                start: at,
                end: at,
                sign: Some(name.to_string()),
                sign_hl: Some("MarkSign".into()),
                ..Default::default()
            });
        }
        self.marks.insert(name, (buf, sel));
        self.push_jump(w);
        Ok(())
    }

    pub(crate) fn goto_mark(&mut self, w: WindowId, name: char) -> Result<(), String> {
        let (buf, sel) = self
            .marks
            .get(&name)
            .cloned()
            .ok_or_else(|| format!("no mark {name}"))?;
        self.push_jump(w);
        self.go_to(w, buf, sel);
        Ok(())
    }

    pub(crate) fn jump_alternate(&mut self, w: WindowId) -> Result<(), String> {
        let pane = self.focused_pane_id(w);
        let (buf, sel) = self
            .pane(pane)
            .and_then(|p| p.jumps.previous().cloned())
            .filter(|(b, _)| self.buffer(*b).is_some())
            .ok_or("no previous jump")?;
        self.push_jump(w);
        self.go_to(w, buf, sel);
        Ok(())
    }

    /// Which-key rows for the marks: name, then `file:line`.
    pub(crate) fn mark_rows(&self) -> Vec<(String, String)> {
        self.marks
            .iter()
            .map(|(c, (b, sel))| {
                let place = self.buffer(*b).map_or_else(String::new, |b| {
                    let line = b
                        .text
                        .char_to_line(sel.primary().cursor().min(b.text.len_chars()));
                    format!("{}:{}", b.display_name(), line + 1)
                });
                (c.to_string(), place)
            })
            .collect()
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
        let two = Selection::new(vec![Range::new(4, 5), Range::new(8, 9)], 1);
        f.s.set_selection(f.w, two.clone());
        press(&mut f, "`a");
        // Sign on the primary cursor's line.
        let b = f.s.buffer(f.s.focused_buffer(f.w)).unwrap();
        let m = b
            .extmarks
            .all()
            .iter()
            .find(|m| m.sign.as_deref() == Some("a"))
            .unwrap();
        assert_eq!(b.text.char_to_line(m.start), 2);
        // Move away, restore: all selections come back.
        f.s.set_selection(f.w, Selection::single(Range::new(15, 16)));
        press(&mut f, "'a");
        assert_eq!(f.sel(), two);
        // `''` alternates.
        press(&mut f, "''");
        assert_eq!(f.sel(), Selection::single(Range::new(15, 16)));
        press(&mut f, "''");
        assert_eq!(f.sel(), two);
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
        assert_eq!(f.s.marks[&'a'].1.primary().cursor(), 10);
        // Which-key lists marks while `'` waits.
        press(&mut f, "'");
        let p = f.s.which_key_popup(f.w).unwrap();
        assert!(
            p.rows
                .iter()
                .any(|(r, _)| r.contains(" a ") && r.contains(":3")),
            "{:?}",
            p.rows
        );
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
    }
}
