use serde::{Deserialize, Serialize};

use crate::core::key::{Key, KeyCode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptKind {
    Command,
    Search {
        forward: bool,
    },
    /// A Lua function (id in `neo.pending`) gets the submitted text.
    Lua(u32),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub kind: PromptKind,
    /// Text shown before the line for `PromptKind::Lua`.
    pub label: String,
    pub line: String,
    /// Cursor position, counted in chars.
    pub cursor: usize,
}

pub enum PromptEvent {
    Pending,
    Submit(String),
    Cancel,
}

impl Prompt {
    pub fn new(kind: PromptKind) -> Prompt {
        Prompt {
            kind,
            label: String::new(),
            line: String::new(),
            cursor: 0,
        }
    }

    pub fn lua(id: u32, label: String) -> Prompt {
        Prompt {
            label,
            ..Prompt::new(PromptKind::Lua(id))
        }
    }

    /// What the prompt line starts with on screen.
    pub fn prefix_text(&self) -> String {
        match self.kind {
            PromptKind::Lua(_) => self.label.clone(),
            _ => self.prefix().to_string(),
        }
    }

    pub fn prefix(&self) -> char {
        match self.kind {
            PromptKind::Lua(_) => ':',
            PromptKind::Command => ':',
            PromptKind::Search { forward: true } => '/',
            PromptKind::Search { forward: false } => '?',
        }
    }

    fn byte_at(&self, chars: usize) -> usize {
        self.line
            .char_indices()
            .nth(chars)
            .map_or(self.line.len(), |(i, _)| i)
    }

    pub fn handle(&mut self, key: Key) -> PromptEvent {
        let len = self.line.chars().count();
        match key.code {
            KeyCode::Char('u') if key.mods.ctrl => {
                self.line.clear();
                self.cursor = 0;
            }
            KeyCode::Char(c) if !key.mods.ctrl && !key.mods.alt => {
                let at = self.byte_at(self.cursor);
                self.line.insert(at, c);
                self.cursor += 1;
            }
            KeyCode::Backspace => {
                if len == 0 {
                    return PromptEvent::Cancel;
                }
                if self.cursor > 0 {
                    self.cursor -= 1;
                    let at = self.byte_at(self.cursor);
                    self.line.remove(at);
                }
            }
            KeyCode::Delete if self.cursor < len => {
                let at = self.byte_at(self.cursor);
                self.line.remove(at);
            }
            KeyCode::Left => self.cursor = self.cursor.saturating_sub(1),
            KeyCode::Right => self.cursor = (self.cursor + 1).min(len),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = len,
            KeyCode::Enter => return PromptEvent::Submit(self.line.clone()),
            KeyCode::Esc => return PromptEvent::Cancel,
            _ => {}
        }
        PromptEvent::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::key::{Key, KeyCode};

    fn key(code: KeyCode) -> Key {
        Key {
            code,
            mods: Default::default(),
        }
    }

    #[test]
    fn prompt_editing() {
        let mut p = Prompt::new(PromptKind::Command);
        for c in "wq".chars() {
            p.handle(Key::char(c));
        }
        p.handle(key(KeyCode::Left));
        p.handle(Key::char('x'));
        assert!(matches!(p.handle(key(KeyCode::Enter)), PromptEvent::Submit(l) if l == "wxq"));
    }

    #[test]
    fn prompt_backspace_on_empty_cancels() {
        assert!(matches!(
            Prompt::new(PromptKind::Command).handle(key(KeyCode::Backspace)),
            PromptEvent::Cancel
        ));
    }

    #[test]
    fn prompt_misc_keys() {
        let mut p = Prompt::new(PromptKind::Search { forward: false });
        assert_eq!(p.prefix(), '?');
        assert_eq!(Prompt::new(PromptKind::Command).prefix(), ':');
        assert_eq!(
            Prompt::new(PromptKind::Search { forward: true }).prefix(),
            '/'
        );
        for c in "héllo".chars() {
            p.handle(Key::char(c));
        }
        p.handle(key(KeyCode::Home));
        p.handle(key(KeyCode::Delete));
        p.handle(key(KeyCode::End));
        p.handle(key(KeyCode::Backspace));
        assert_eq!(p.line, "éll");
        assert_eq!(p.cursor, 3);
        assert!(matches!(p.handle(Key::ctrl('u')), PromptEvent::Pending));
        assert_eq!((p.line.as_str(), p.cursor), ("", 0));
        assert!(matches!(p.handle(key(KeyCode::Esc)), PromptEvent::Cancel));
    }
}
