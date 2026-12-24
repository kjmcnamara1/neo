use serde::{Deserialize, Serialize};

use crate::core::key::{Key, KeyCode};
use crate::core::shell::ShellOp;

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
    /// The new name for the current space.
    RenameSpace,
    /// A regex for `s`, `S`, `K` or `alt-K`.
    Regex(RegexOp),
    /// The query of the focused item buffer, applied as it is typed.
    Filter,
    /// Save-as prompt triggered after answering `y` to unsaved close confirmation.
    SaveAs,
    /// The sudo password for `Window.sudo` (secret, never kept).
    Sudo,
    /// A shell command for `|`, `alt-|`, `!` or `alt-!`.
    Shell(ShellOp),
    /// `"=`: a Lua expression whose value becomes register `=`.
    Expression,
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
    /// While browsing history with Up/Down: the entry shown (counted back
    /// from the newest) and the line typed before browsing.
    pub history: Option<(usize, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    /// Full replacement for the completed word.
    pub text: String,
    /// Optional right-hand annotation (e.g. current option value / range).
    pub detail: String,
    /// Sorted char indices within `text` matched by the fuzzy query.
    pub hits: Vec<u32>,
}

impl CompletionItem {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            detail: String::new(),
            hits: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub items: Vec<CompletionItem>,
    /// `None` while the menu shows as you type and nothing is picked yet.
    pub selected: Option<usize>,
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
            history: None,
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
            PromptKind::Lua(_)
            | PromptKind::Rename
            | PromptKind::RenameSpace
            | PromptKind::SaveAs
            | PromptKind::Sudo => self.label.clone(),
            PromptKind::Regex(op) => op.label().to_string(),
            PromptKind::Shell(op) => op.label().to_string(),
            PromptKind::Filter => "filter: ".to_string(),
            _ => self.prefix().to_string(),
        }
    }

    pub fn prefix(&self) -> char {
        match self.kind {
            PromptKind::Lua(_)
            | PromptKind::Rename
            | PromptKind::RenameSpace
            | PromptKind::Regex(_)
            | PromptKind::Shell(_)
            | PromptKind::Filter
            | PromptKind::SaveAs
            | PromptKind::Sudo => ':',
            PromptKind::Command => ':',
            PromptKind::Search { forward: true } => '/',
            PromptKind::Search { forward: false } => '?',
            PromptKind::Expression => '=',
        }
    }

    fn byte_at(&self, chars: usize) -> usize {
        self.line
            .char_indices()
            .nth(chars)
            .map_or(self.line.len(), |(i, _)| i)
    }

    /// Up (`back`) / Down through `entries` (oldest first) starting with
    /// the line as typed before browsing; Down past the newest restores it.
    pub fn history_step(&mut self, entries: &[String], back: bool) {
        let (at, typed) = self.history.clone().unwrap_or((0, self.line.clone()));
        let matching: Vec<&String> = entries
            .iter()
            .rev()
            .filter(|e| e.starts_with(&typed))
            .collect();
        let next = if back {
            (at + 1).min(matching.len())
        } else {
            at.saturating_sub(1)
        };
        if next == at && self.history.is_some() {
            return;
        }
        self.line = match next {
            0 => typed.clone(),
            n => matching[n - 1].clone(),
        };
        self.cursor = self.line.chars().count();
        self.history = (next > 0).then_some((next, typed));
    }

    /// Text left of the prompt cursor.
    pub fn before_cursor(&self) -> &str {
        &self.line[..self.byte_at(self.cursor)]
    }

    /// Tab completion: the first press asks `candidates` (given the text left
    /// of the cursor, returning the word's start and its replacements). A lone
    /// candidate is accepted outright; several open the completion list without
    /// altering the prompt so typing continues to filter. Later presses cycle,
    /// or accept if narrowed to a single item.
    pub fn complete(
        &mut self,
        forward: bool,
        candidates: impl FnOnce(&str) -> Option<(usize, Vec<CompletionItem>)>,
    ) {
        if self.completion.is_some() {
            let single = self
                .completion
                .as_ref()
                .filter(|c| c.items.len() == 1)
                .map(|c| (c.start, c.items[0].text.clone()));
            if let Some((start, text)) = single {
                self.completion = None;
                self.replace_word(start, &text);
            } else {
                self.complete_step(forward);
            }
            return;
        }
        let Some((start, items)) = candidates(self.before_cursor()) else {
            return;
        };
        if items.is_empty() {
            return;
        }
        if items.len() == 1 {
            self.replace_word(start, &items[0].text);
            return;
        }
        let selected = if forward { 0 } else { items.len() - 1 };
        self.completion = Some(Completion {
            items,
            selected: Some(selected),
            start,
        });
    }

    /// Steps the completion selection forward or backward, wrapping around.
    pub fn complete_step(&mut self, forward: bool) -> bool {
        let Some(c) = &mut self.completion else {
            return false;
        };
        let n = c.items.len();
        if n == 0 {
            return false;
        }
        c.selected = Some(match (c.selected, forward) {
            (None, true) => 0,
            (None, false) => n - 1,
            (Some(i), true) => (i + 1) % n,
            (Some(i), false) => (i + n - 1) % n,
        });
        true
    }

    /// Replaces the completed word with the selected completion item and closes
    /// the popup.
    pub fn accept_completion(&mut self) -> bool {
        let Some(c) = self.completion.as_ref() else {
            return false;
        };
        let Some(item) = c.selected.and_then(|i| c.items.get(i)) else {
            return false;
        };
        let (start, text) = (c.start, item.text.clone());
        self.completion = None;
        self.replace_word(start, &text);
        true
    }

    /// Shows the candidates for the word before the cursor as you type, with
    /// nothing picked (`Enter` still runs the line). Hidden while that word is
    /// empty or nothing matches.
    pub fn auto_complete(
        &mut self,
        candidates: impl FnOnce(&str) -> Option<(usize, Vec<CompletionItem>)>,
    ) {
        self.completion = candidates(self.before_cursor())
            .filter(|(start, items)| *start < self.cursor && !items.is_empty())
            .map(|(start, items)| Completion {
                items,
                selected: None,
                start,
            });
    }

    fn replace_word(&mut self, start: usize, with: &str) {
        let (a, b) = (self.byte_at(start), self.byte_at(self.cursor));
        self.line.replace_range(a..b, with);
        self.cursor = start + with.chars().count();
    }

    pub fn handle(&mut self, key: Key) -> PromptEvent {
        self.completion = None;
        self.history = None;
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
    fn complete_opens_cycles_and_accepts_keeping_text_after_cursor() {
        let mut p = Prompt::new(PromptKind::Command);
        for c in "e a tail".chars() {
            p.handle(Key::char(c));
        }
        p.cursor = 3;
        let cands = |before: &str| {
            assert_eq!(before, "e a");
            Some((
                2,
                vec![CompletionItem::plain("ab"), CompletionItem::plain("abc/")],
            ))
        };
        p.complete(true, cands);
        // Opening completion does not overwrite the prompt line yet.
        assert_eq!((p.line.as_str(), p.cursor), ("e a tail", 3));
        assert_eq!(p.completion.as_ref().unwrap().selected, Some(0));
        p.complete(true, |_| unreachable!());
        assert_eq!(p.completion.as_ref().unwrap().selected, Some(1));
        p.complete(true, |_| unreachable!());
        assert_eq!(p.completion.as_ref().unwrap().selected, Some(0));
        p.complete(false, |_| unreachable!());
        assert_eq!(p.completion.as_ref().unwrap().selected, Some(1));
        assert!(p.accept_completion());
        assert_eq!((p.line.as_str(), p.cursor), ("e abc/ tail", 6));
        assert!(p.completion.is_none());
        assert!(!p.accept_completion());
    }

    #[test]
    fn complete_single_candidate_is_accepted_and_empty_noop() {
        let mut p = Prompt::new(PromptKind::Command);
        p.handle(Key::char('w'));
        p.complete(true, |_| Some((0, vec![CompletionItem::plain("write")])));
        assert_eq!(
            (p.line.as_str(), p.cursor, p.completion.is_none()),
            ("write", 5, true)
        );
        p.complete(true, |_| Some((0, vec![])));
        assert_eq!((p.line.as_str(), p.completion.is_none()), ("write", true));
        p.complete(true, |_| None);
        assert_eq!((p.line.as_str(), p.completion.is_none()), ("write", true));
    }

    #[test]
    fn complete_narrowed_to_one_accepts_on_tab_and_refresh_recovers() {
        let mut p = Prompt::new(PromptKind::Command);
        for c in "set ".chars() {
            p.handle(Key::char(c));
        }
        p.complete(true, |_| {
            Some((
                4,
                vec![
                    CompletionItem::plain("cursorblink"),
                    CompletionItem::plain("cursorline"),
                ],
            ))
        });
        assert_eq!(p.completion.as_ref().unwrap().items.len(), 2);
        // Narrow to 0 matches: the menu hides.
        p.handle(Key::char('z'));
        p.auto_complete(|_| Some((4, vec![])));
        assert!(p.completion.is_none());
        // Backspace and narrow to 1 match, then Tab accepts it immediately.
        p.handle(key(KeyCode::Backspace));
        p.handle(Key::char('c'));
        p.handle(Key::char('l'));
        p.auto_complete(|_| Some((4, vec![CompletionItem::plain("cursorline")])));
        assert_eq!(p.completion.as_ref().unwrap().items.len(), 1);
        p.complete(true, |_| unreachable!());
        assert_eq!(p.line, "set cursorline");
        assert_eq!(p.cursor, 14);
        assert!(p.completion.is_none());
    }

    #[test]
    fn auto_complete_shows_unpicked_and_hides_on_empty_word() {
        let mut p = Prompt::new(PromptKind::Command);
        for c in "set ".chars() {
            p.handle(Key::char(c));
        }
        p.auto_complete(|_| Some((4, vec![CompletionItem::plain("list")])));
        assert!(p.completion.is_none());
        p.handle(Key::char('l'));
        let two = || {
            Some((
                4,
                vec![CompletionItem::plain("list"), CompletionItem::plain("wrap")],
            ))
        };
        p.auto_complete(|_| two());
        assert_eq!(p.completion.as_ref().unwrap().selected, None);
        // Nothing picked: Enter's accept does nothing, so the line runs.
        assert!(!p.accept_completion());
        p.auto_complete(|_| two());
        // Tab picks the first item.
        p.complete(true, |_| unreachable!());
        assert_eq!(p.completion.as_ref().unwrap().selected, Some(0));
    }
}
