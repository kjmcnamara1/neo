use crate::core::action::Action;
use crate::core::key::{Key, KeyCode};
use crate::core::layout::{Axis, Direction};

#[derive(Default)]
pub struct KeyState {
    pending: Option<Key>,
}

/// Temporary hardcoded key table; replaced by the keymap parser in Plan 3.
pub fn translate(state: &mut KeyState, key: Key) -> Option<Action> {
    if state.pending.take().is_some() {
        return match (key.code, key.mods.ctrl, key.mods.alt) {
            (KeyCode::Char(c), false, false) => match c {
                'v' => Some(Action::SplitPane(Axis::Row)),
                's' => Some(Action::SplitPane(Axis::Column)),
                'h' => Some(Action::FocusPane(Direction::Left)),
                'j' => Some(Action::FocusPane(Direction::Down)),
                'k' => Some(Action::FocusPane(Direction::Up)),
                'l' => Some(Action::FocusPane(Direction::Right)),
                'q' => Some(Action::ClosePane { force: false }),
                'Q' => Some(Action::CloseWindow { force: false }),
                'X' => Some(Action::CloseSpace { force: false }),
                'Z' => Some(Action::QuitSession { force: false }),
                _ => None,
            },
            _ => None,
        };
    }
    let (ctrl, alt) = (key.mods.ctrl, key.mods.alt);
    if alt {
        return None;
    }
    match key.code {
        KeyCode::Char('w') if ctrl => {
            state.pending = Some(key);
            None
        }
        KeyCode::Char('d') if ctrl => Some(Action::ScrollHalfPage { down: true }),
        KeyCode::Char('u') if ctrl => Some(Action::ScrollHalfPage { down: false }),
        KeyCode::Char('j') if !ctrl => Some(Action::ScrollLines(1)),
        KeyCode::Char('k') if !ctrl => Some(Action::ScrollLines(-1)),
        KeyCode::Down if !ctrl => Some(Action::ScrollLines(1)),
        KeyCode::Up if !ctrl => Some(Action::ScrollLines(-1)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_sequence() {
        let mut st = KeyState::default();
        assert_eq!(translate(&mut st, Key::ctrl('w')), None);
        assert_eq!(
            translate(&mut st, Key::char('v')),
            Some(Action::SplitPane(Axis::Row))
        );
        assert_eq!(
            translate(&mut st, Key::char('j')),
            Some(Action::ScrollLines(1))
        );
    }

    #[test]
    fn unknown_second_key_cancels_prefix() {
        let mut st = KeyState::default();
        translate(&mut st, Key::ctrl('w'));
        assert_eq!(translate(&mut st, Key::char('?')), None);
        assert_eq!(
            translate(&mut st, Key::char('k')),
            Some(Action::ScrollLines(-1))
        );
    }

    #[test]
    fn prefix_second_keys() {
        let cases = [
            ('s', Action::SplitPane(Axis::Column)),
            ('h', Action::FocusPane(Direction::Left)),
            ('j', Action::FocusPane(Direction::Down)),
            ('k', Action::FocusPane(Direction::Up)),
            ('l', Action::FocusPane(Direction::Right)),
            ('q', Action::ClosePane { force: false }),
            ('Q', Action::CloseWindow { force: false }),
            ('X', Action::CloseSpace { force: false }),
            ('Z', Action::QuitSession { force: false }),
        ];
        for (c, a) in cases {
            let mut st = KeyState::default();
            translate(&mut st, Key::ctrl('w'));
            assert_eq!(translate(&mut st, Key::char(c)), Some(a));
        }
    }

    #[test]
    fn scroll_keys() {
        let mut st = KeyState::default();
        let down = Key {
            code: KeyCode::Down,
            mods: Default::default(),
        };
        let up = Key {
            code: KeyCode::Up,
            mods: Default::default(),
        };
        assert_eq!(translate(&mut st, down), Some(Action::ScrollLines(1)));
        assert_eq!(translate(&mut st, up), Some(Action::ScrollLines(-1)));
        assert_eq!(
            translate(&mut st, Key::ctrl('d')),
            Some(Action::ScrollHalfPage { down: true })
        );
        assert_eq!(
            translate(&mut st, Key::ctrl('u')),
            Some(Action::ScrollHalfPage { down: false })
        );
    }
}
