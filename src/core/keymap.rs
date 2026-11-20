use std::collections::HashMap;

use crate::core::action::{Action, InsertPos};
use crate::core::key::{Key, KeyCode, Modifiers};
use crate::core::layout::{Axis, Direction};
use crate::core::mode::Mode;
use crate::core::motion::{FindKind, Motion};
use crate::core::prompt::PromptKind;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CharAction {
    Find { kind: FindKind, forward: bool },
    Replace,
    SelectRegister,
}

#[derive(Clone, Debug)]
pub enum Binding {
    Action(Action),
    Prefix(Keymap),
    Char(CharAction),
}

#[derive(Clone, Debug, Default)]
pub struct Keymap {
    map: HashMap<Key, Binding>,
}

impl Keymap {
    /// Binds `keys` (a sequence), creating intermediate prefixes as needed.
    pub fn bind(&mut self, keys: &[Key], b: Binding) {
        let Some((first, rest)) = keys.split_first() else {
            return;
        };
        if rest.is_empty() {
            self.map.insert(*first, b);
            return;
        }
        let entry = self
            .map
            .entry(*first)
            .or_insert_with(|| Binding::Prefix(Keymap::default()));
        if !matches!(entry, Binding::Prefix(_)) {
            *entry = Binding::Prefix(Keymap::default());
        }
        if let Binding::Prefix(inner) = entry {
            inner.bind(rest, b);
        }
    }

    pub fn get(&self, key: &Key) -> Option<&Binding> {
        self.map.get(key)
    }
}

#[derive(Clone, Debug, Default)]
pub struct KeyState {
    pub pending: Vec<Key>,
    pub count: Option<usize>,
    pub register: Option<char>,
    pub awaiting: Option<CharAction>,
}

fn plain(code: KeyCode) -> Key {
    Key {
        code,
        mods: Modifiers::default(),
    }
}

fn alt(c: char) -> Key {
    Key {
        code: KeyCode::Char(c),
        mods: Modifiers {
            alt: true,
            ..Modifiers::default()
        },
    }
}

fn ch(c: char) -> Key {
    Key::char(c)
}

pub fn default_keymap(mode: Mode) -> Keymap {
    let mut m = Keymap::default();
    let act = |a: Action| Binding::Action(a);
    let mv = |x: Motion| Binding::Action(Action::Move(x));
    match mode {
        Mode::Insert => {
            m.bind(&[plain(KeyCode::Esc)], act(Action::ExitInsert));
            m.bind(&[plain(KeyCode::Enter)], act(Action::InsertNewline));
            m.bind(&[plain(KeyCode::Tab)], act(Action::InsertTab));
            m.bind(&[plain(KeyCode::Backspace)], act(Action::DeleteBackward));
            m.bind(&[plain(KeyCode::Delete)], act(Action::DeleteForward));
            for (code, motion) in [
                (KeyCode::Left, Motion::CharLeft),
                (KeyCode::Right, Motion::CharRight),
                (KeyCode::Up, Motion::LineUp),
                (KeyCode::Down, Motion::LineDown),
                (KeyCode::Home, Motion::LineStart),
                (KeyCode::End, Motion::LineEnd),
            ] {
                m.bind(&[plain(code)], mv(motion));
            }
        }
        Mode::Normal | Mode::Extend => {
            if mode == Mode::Extend {
                m.bind(&[plain(KeyCode::Esc)], act(Action::ToggleExtend));
            }
            for (keys, motion) in [
                (vec![ch('h')], Motion::CharLeft),
                (vec![plain(KeyCode::Left)], Motion::CharLeft),
                (vec![ch('l')], Motion::CharRight),
                (vec![plain(KeyCode::Right)], Motion::CharRight),
                (vec![ch('j')], Motion::LineDown),
                (vec![plain(KeyCode::Down)], Motion::LineDown),
                (vec![ch('k')], Motion::LineUp),
                (vec![plain(KeyCode::Up)], Motion::LineUp),
                (vec![ch('w')], Motion::NextWordStart),
                (vec![ch('b')], Motion::PrevWordStart),
                (vec![ch('e')], Motion::NextWordEnd),
                (vec![ch('W')], Motion::NextLongWordStart),
                (vec![ch('B')], Motion::PrevLongWordStart),
                (vec![ch('E')], Motion::NextLongWordEnd),
                (vec![plain(KeyCode::Home)], Motion::LineStart),
                (vec![plain(KeyCode::End)], Motion::LineEnd),
                (vec![ch('g'), ch('g')], Motion::FileStart),
                (vec![ch('g'), ch('e')], Motion::FileEnd),
                (vec![ch('g'), ch('h')], Motion::LineStart),
                (vec![ch('g'), ch('l')], Motion::LineEnd),
                (vec![ch('g'), ch('s')], Motion::FirstNonWhitespace),
            ] {
                m.bind(&keys, mv(motion));
            }
            for (c, kind, forward) in [
                ('f', FindKind::To, true),
                ('t', FindKind::Till, true),
                ('F', FindKind::To, false),
                ('T', FindKind::Till, false),
            ] {
                m.bind(&[ch(c)], Binding::Char(CharAction::Find { kind, forward }));
            }
            m.bind(&[ch('r')], Binding::Char(CharAction::Replace));
            m.bind(&[ch('"')], Binding::Char(CharAction::SelectRegister));

            let simple = [
                (ch('i'), Action::EnterInsert(InsertPos::Before)),
                (ch('a'), Action::EnterInsert(InsertPos::After)),
                (ch('I'), Action::EnterInsert(InsertPos::LineStart)),
                (ch('A'), Action::EnterInsert(InsertPos::LineEnd)),
                (ch('o'), Action::OpenLine { below: true }),
                (ch('O'), Action::OpenLine { below: false }),
                (ch('v'), Action::ToggleExtend),
                (ch('x'), Action::SelectLine),
                (ch('%'), Action::SelectAll),
                (ch(';'), Action::CollapseSelection),
                (alt(';'), Action::FlipSelection),
                (ch(','), Action::KeepPrimary),
                (alt(','), Action::RemovePrimary),
                (ch('C'), Action::CopySelectionBelow),
                (ch('d'), Action::Delete),
                (ch('c'), Action::Change),
                (ch('y'), Action::Yank),
                (ch('p'), Action::Paste { before: false }),
                (ch('P'), Action::Paste { before: true }),
                (ch('>'), Action::Indent),
                (ch('<'), Action::Unindent),
                (ch('u'), Action::Undo),
                (ch('U'), Action::Redo),
                (alt('u'), Action::Earlier(1)),
                (alt('U'), Action::Later(1)),
                (
                    ch('/'),
                    Action::OpenPrompt(PromptKind::Search { forward: true }),
                ),
                (
                    ch('?'),
                    Action::OpenPrompt(PromptKind::Search { forward: false }),
                ),
                (ch('n'), Action::SearchNext),
                (ch('N'), Action::SearchPrev),
                (ch('*'), Action::SearchSelection),
                (ch(':'), Action::OpenPrompt(PromptKind::Command)),
                (Key::ctrl('d'), Action::ScrollHalfPage { down: true }),
                (Key::ctrl('u'), Action::ScrollHalfPage { down: false }),
            ];
            for (key, a) in simple {
                m.bind(&[key], act(a));
            }

            let w = Key::ctrl('w');
            for (c, a) in [
                ('v', Action::SplitPane(Axis::Row)),
                ('s', Action::SplitPane(Axis::Column)),
                ('h', Action::FocusPane(Direction::Left)),
                ('j', Action::FocusPane(Direction::Down)),
                ('k', Action::FocusPane(Direction::Up)),
                ('l', Action::FocusPane(Direction::Right)),
                ('q', Action::ClosePane { force: false }),
                ('Q', Action::CloseWindow { force: false }),
                ('X', Action::CloseSpace { force: false }),
                ('Z', Action::QuitSession { force: false }),
            ] {
                m.bind(&[w, ch(c)], act(a));
            }
        }
    }
    m
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::action::Action;
    use crate::core::mode::Mode;
    use crate::core::motion::Motion;

    #[test]
    fn bind_creates_prefixes_and_tables_differ() {
        let mut m = Keymap::default();
        m.bind(
            &[Key::char('g'), Key::char('g')],
            Binding::Action(Action::Undo),
        );
        assert!(matches!(m.get(&Key::char('g')), Some(Binding::Prefix(_))));
        let normal = default_keymap(Mode::Normal);
        assert!(matches!(
            normal.get(&Key::char('h')),
            Some(Binding::Action(Action::Move(Motion::CharLeft)))
        ));
        assert!(normal.get(&Key::char('x')).is_some());
        assert!(
            normal
                .get(&Key {
                    code: crate::core::key::KeyCode::Esc,
                    mods: Default::default()
                })
                .is_none()
        );
        let extend = default_keymap(Mode::Extend);
        assert!(matches!(
            extend.get(&Key {
                code: crate::core::key::KeyCode::Esc,
                mods: Default::default()
            }),
            Some(Binding::Action(Action::ToggleExtend))
        ));
    }
}
