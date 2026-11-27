//! A list near the cursor to pick from: completion items in Insert mode,
//! code actions in Normal mode. It sees every key first.

use serde_json::Value;

use crate::core::key::{Key, KeyCode};
use crate::core::popup::Popup;
use crate::lsp::ClientId;
use crate::lsp::completion::CompletionState;

/// Rows shown at once.
pub const MENU_ROWS: usize = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub label: String,
    pub detail: String,
}

/// What the rows stand for.
#[derive(Clone, Debug)]
pub enum MenuSource {
    Completion(Box<CompletionState>),
    /// Each row's client and `Command | CodeAction`.
    CodeActions(Vec<(ClientId, Value)>),
}

#[derive(Clone, Debug)]
pub struct Menu {
    pub items: Vec<MenuItem>,
    pub selected: Option<usize>,
    pub source: MenuSource,
    /// Documentation of the selected row, shown beside the menu.
    pub doc: Option<Popup>,
}

/// What a key does to an open menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKey {
    Next,
    Prev,
    /// Accept the selected row (passes through when none is).
    Accept,
    /// Close, and nothing else.
    Close,
    /// Close, then act as usual.
    Escape,
    Other,
}

impl MenuKey {
    pub fn of(key: &Key) -> MenuKey {
        let plain = !key.mods.ctrl && !key.mods.alt;
        match key.code {
            KeyCode::Char('n') if key.mods.ctrl => MenuKey::Next,
            KeyCode::Char('p') if key.mods.ctrl => MenuKey::Prev,
            KeyCode::Char('y') if key.mods.ctrl => MenuKey::Accept,
            KeyCode::Char('e') if key.mods.ctrl => MenuKey::Close,
            KeyCode::Down | KeyCode::Tab if plain => MenuKey::Next,
            KeyCode::Up | KeyCode::BackTab if plain => MenuKey::Prev,
            KeyCode::Enter if plain => MenuKey::Accept,
            KeyCode::Esc => MenuKey::Escape,
            _ => MenuKey::Other,
        }
    }
}

impl Menu {
    /// The next row, wrapping; the first when none is selected.
    pub fn next(&mut self) {
        let n = self.items.len();
        if n > 0 {
            self.selected = Some(self.selected.map_or(0, |i| (i + 1) % n));
        }
    }

    /// The previous row, wrapping; the last when none is selected.
    pub fn prev(&mut self) {
        let n = self.items.len();
        if n > 0 {
            self.selected = Some(self.selected.map_or(n - 1, |i| (i + n - 1) % n));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::key::Modifiers;

    fn menu(n: usize) -> Menu {
        Menu {
            items: (0..n)
                .map(|i| MenuItem {
                    label: i.to_string(),
                    detail: String::new(),
                })
                .collect(),
            selected: None,
            source: MenuSource::CodeActions(Vec::new()),
            doc: None,
        }
    }

    #[test]
    fn navigation_wraps_from_nothing() {
        let mut m = menu(3);
        m.next();
        assert_eq!(m.selected, Some(0));
        m.prev();
        assert_eq!(m.selected, Some(2));
        m.next();
        assert_eq!(m.selected, Some(0));
        let mut m = menu(3);
        m.prev();
        assert_eq!(m.selected, Some(2));
        let mut empty = menu(0);
        empty.next();
        assert_eq!(empty.selected, None);
    }

    #[test]
    fn keys() {
        let k = |code| Key {
            code,
            mods: Modifiers::default(),
        };
        assert_eq!(MenuKey::of(&Key::ctrl('n')), MenuKey::Next);
        assert_eq!(MenuKey::of(&k(KeyCode::Tab)), MenuKey::Next);
        assert_eq!(MenuKey::of(&k(KeyCode::BackTab)), MenuKey::Prev);
        assert_eq!(MenuKey::of(&k(KeyCode::Enter)), MenuKey::Accept);
        assert_eq!(MenuKey::of(&Key::ctrl('e')), MenuKey::Close);
        assert_eq!(MenuKey::of(&k(KeyCode::Esc)), MenuKey::Escape);
        assert_eq!(MenuKey::of(&Key::char('n')), MenuKey::Other);
    }
}
