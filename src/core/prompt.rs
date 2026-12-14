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
    /// The new name for the symbol under the cursor.
    Rename,
    /// A regex for `s`, `S`, `K` or `alt-K`.
    Regex(RegexOp),
    /// The query of the focused item buffer, applied as it is typed.
    Filter,
    /// Save-as prompt triggered after answering `y` to unsaved close confirmation.
    SaveAs,
}

/// What a regex prompt does with the selections.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegexOp {
    /// `s`: select the matches inside them.
    Select,
    /// `S`: split them on the matches.
    Split,
    /// `K`: keep those that match.
    Keep,
    /// `alt-K`: drop those that match.
    Remove,
}

impl RegexOp {
    pub fn label(self) -> &'static str {
        match self {
            RegexOp::Select => "select: ",
            RegexOp::Split => "split: ",
            RegexOp::Keep => "keep: ",
            RegexOp::Remove => "remove: ",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prompt {
    pub kind: PromptKind,
    /// Text shown before the line for `PromptKind::Lua`.
    pub label: String,
    pub line: String,
    /// Cursor position, counted in chars.
    pub cursor: usize,
    /// The candidates being cycled with Tab, cleared by any other key.
    pub completion: Option<Completion>,
    /// Mask typed characters with `*` when rendered.
    pub secret: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub items: Vec<String>,
    pub selected: usize,
    /// Char index where the completed word starts; it ends at the cursor.
    pub start: usize,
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
            completion: None,
            secret: false,
        }
    }

    pub fn lua(id: u32, label: String) -> Prompt {
        Self::lua_secret(id, label, false)
    }

    pub fn lua_secret(id: u32, label: String, secret: bool) -> Prompt {
        Prompt {
            label,
            secret,
            ..Prompt::new(PromptKind::Lua(id))
        }
    }

    pub fn save_as() -> Prompt {
        Prompt {
            label: "Save as: ".to_string(),
            ..Prompt::new(PromptKind::SaveAs)
        }
    }

    /// What the prompt line starts with on screen.
    pub fn prefix_text(&self) -> String {
        match self.kind {
            PromptKind::Lua(_) | PromptKind::Rename | PromptKind::SaveAs => self.label.clone(),
            PromptKind::Regex(op) => op.label().to_string(),
            PromptKind::Filter => "filter: ".to_string(),
            _ => self.prefix().to_string(),
        }
    }

    pub fn prefix(&self) -> char {
        match self.kind {
            PromptKind::Lua(_)
            | PromptKind::Rename
            | PromptKind::Regex(_)
            | PromptKind::Filter
            | PromptKind::SaveAs => ':',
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

    /// Tab completion: the first press asks `candidates` (given the text left
    /// of the cursor, returning the word's start and its replacements) and
    /// inserts the first; a lone candidate is accepted outright. Later
    /// presses cycle, backward when `forward` is false.
    pub fn complete(
        &mut self,
        forward: bool,
        candidates: impl FnOnce(&str) -> (usize, Vec<String>),
    ) {
        let (start, selected) = match &mut self.completion {
            Some(c) => {
                let n = c.items.len();
                c.selected = if forward {
                    (c.selected + 1) % n
                } else {
                    (c.selected + n - 1) % n
                };
                (c.start, c.selected)
            }
            None => {
                let before = &self.line[..self.byte_at(self.cursor)];
                let (start, items) = candidates(before);
                if items.is_empty() {
                    return;
                }
                let selected = if forward { 0 } else { items.len() - 1 };
                if items.len() > 1 {
                    self.completion = Some(Completion {
                        items,
                        selected,
                        start,
                    });
                } else {
                    self.replace_word(start, &items[0]);
                    return;
                }
                (start, selected)
            }
        };
        let item = self.completion.as_ref().expect("completing").items[selected].clone();
        self.replace_word(start, &item);
    }

    fn replace_word(&mut self, start: usize, with: &str) {
        let (a, b) = (self.byte_at(start), self.byte_at(self.cursor));
        self.line.replace_range(a..b, with);
        self.cursor = start + with.chars().count();
    }

    pub fn handle(&mut self, key: Key) -> PromptEvent {
        self.completion = None;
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

    #[test]
    fn complete_cycles_and_keeps_text_after_cursor() {
        let mut p = Prompt::new(PromptKind::Command);
        for c in "e a tail".chars() {
            p.handle(Key::char(c));
        }
        p.cursor = 3;
        let cands = |before: &str| {
            assert_eq!(before, "e a");
            (2, vec!["ab".to_string(), "abc/".to_string()])
        };
        p.complete(true, cands);
        assert_eq!((p.line.as_str(), p.cursor), ("e ab tail", 4));
        p.complete(true, |_| unreachable!());
        assert_eq!((p.line.as_str(), p.cursor), ("e abc/ tail", 6));
        p.complete(true, |_| unreachable!());
        assert_eq!(p.line, "e ab tail");
        p.complete(false, |_| unreachable!());
        assert_eq!(p.line, "e abc/ tail");
        p.handle(key(KeyCode::End));
        assert!(p.completion.is_none());
    }

    #[test]
    fn complete_single_candidate_is_accepted() {
        let mut p = Prompt::new(PromptKind::Command);
        p.handle(Key::char('w'));
        p.complete(true, |_| (0, vec!["write".to_string()]));
        assert_eq!(
            (p.line.as_str(), p.cursor, p.completion.is_none()),
            ("write", 5, true)
        );
        p.complete(true, |_| (0, vec![]));
        assert_eq!(p.line, "write");
    }
}
