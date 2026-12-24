use crate::core::key::{Key, KeyCode, Modifiers};

/// Encodes a `neo` key event into terminal bytes for a PTY child.
///
/// Follows the `Key` invariant: `KeyCode::Char` never carries `mods.shift`;
/// shifted characters arrive as the uppercase/shifted `char`.
pub fn encode_key(key: Key, app_cursor: bool, _app_keypad: bool) -> Option<Vec<u8>> {
    let mod_param = modifier_param(key.mods);
    match key.code {
        KeyCode::Char(c) => encode_char(c, key.mods),
        KeyCode::Enter => Some(if key.mods.ctrl || key.mods.shift {
            format!("\x1b[13;{mod_param}u").into_bytes()
        } else if key.mods.alt {
            b"\x1b\r".to_vec()
        } else {
            b"\r".to_vec()
        }),
        KeyCode::Esc => Some(if key.mods.alt {
            b"\x1b\x1b".to_vec()
        } else {
            b"\x1b".to_vec()
        }),
        KeyCode::Backspace => {
            let mut out = Vec::with_capacity(2);
            if key.mods.alt {
                out.push(0x1b);
            }
            out.push(if key.mods.ctrl { 0x08 } else { 0x7f });
            Some(out)
        }
        KeyCode::Tab => Some(if key.mods.alt {
            b"\x1b\t".to_vec()
        } else {
            b"\t".to_vec()
        }),
        KeyCode::BackTab => Some(b"\x1b[Z".to_vec()),
        KeyCode::Up => Some(encode_cursor('A', mod_param, app_cursor)),
        KeyCode::Down => Some(encode_cursor('B', mod_param, app_cursor)),
        KeyCode::Right => Some(encode_cursor('C', mod_param, app_cursor)),
        KeyCode::Left => Some(encode_cursor('D', mod_param, app_cursor)),
        KeyCode::Home => Some(encode_cursor('H', mod_param, app_cursor)),
        KeyCode::End => Some(encode_cursor('F', mod_param, app_cursor)),
        KeyCode::Delete => Some(encode_tilde(3, mod_param)),
        KeyCode::PageUp => Some(encode_tilde(5, mod_param)),
        KeyCode::PageDown => Some(encode_tilde(6, mod_param)),
        KeyCode::F(n) => encode_f_key(n, mod_param),
    }
}

/// Encodes one mouse event for a PTY child: `button` is the xterm button
/// code (motion adds 32, wheel up/down are 64/65), `x`/`y` are 1-based.
/// SGR presses end `M`, releases `m`; the legacy encoding uses button 3
/// for a release and 32-based coordinates.
pub fn encode_mouse(sgr: bool, button: u32, x: u16, y: u16, press: bool) -> Vec<u8> {
    if sgr {
        return format!("\x1b[<{button};{x};{y}{}", if press { 'M' } else { 'm' }).into_bytes();
    }
    let b = if press { button } else { 3 };
    let enc = |v: u32| (32 + v).min(255) as u8;
    vec![
        0x1b,
        b'[',
        b'M',
        enc(b),
        enc(u32::from(x)),
        enc(u32::from(y)),
    ]
}

fn modifier_param(mods: Modifiers) -> u8 {
    1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.ctrl)
}

fn encode_char(c: char, mods: Modifiers) -> Option<Vec<u8>> {
    if mods.ctrl {
        let ctrl_byte = match c {
            'a'..='z' | 'A'..='Z' => c.to_ascii_lowercase() as u8 - b'a' + 1,
            ' ' | '@' | '2' => 0x00,
            '[' | '3' => 0x1b,
            '\\' | '4' => 0x1c,
            ']' | '5' => 0x1d,
            '^' | '6' => 0x1e,
            '_' | '/' | '7' => 0x1f,
            '?' | '8' => 0x7f,
            _ => return None,
        };
        let mut out = Vec::with_capacity(2);
        if mods.alt {
            out.push(0x1b);
        }
        out.push(ctrl_byte);
        return Some(out);
    }
    let mut out = Vec::with_capacity(5);
    if mods.alt {
        out.push(0x1b);
    }
    let mut buf = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    Some(out)
}

fn encode_cursor(ch: char, mod_param: u8, app_cursor: bool) -> Vec<u8> {
    if mod_param == 1 {
        let prefix = if app_cursor { "\x1bO" } else { "\x1b[" };
        format!("{prefix}{ch}").into_bytes()
    } else {
        format!("\x1b[1;{mod_param}{ch}").into_bytes()
    }
}

fn encode_tilde(code: u8, mod_param: u8) -> Vec<u8> {
    if mod_param == 1 {
        format!("\x1b[{code}~").into_bytes()
    } else {
        format!("\x1b[{code};{mod_param}~").into_bytes()
    }
}

fn encode_f_key(n: u8, mod_param: u8) -> Option<Vec<u8>> {
    let ss3 = match n {
        1 => Some('P'),
        2 => Some('Q'),
        3 => Some('R'),
        4 => Some('S'),
        _ => None,
    };
    if let Some(ch) = ss3 {
        return Some(if mod_param == 1 {
            format!("\x1bO{ch}").into_bytes()
        } else {
            format!("\x1b[1;{mod_param}{ch}").into_bytes()
        });
    }
    let tilde = match n {
        5 => 15,
        6 => 17,
        7 => 18,
        8 => 19,
        9 => 20,
        10 => 21,
        11 => 23,
        12 => 24,
        _ => return None,
    };
    Some(encode_tilde(tilde, mod_param))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, ctrl: bool, alt: bool, shift: bool) -> Key {
        Key {
            code,
            mods: Modifiers { ctrl, alt, shift },
        }
    }

    #[test]
    fn legacy_mouse_release_is_button_3() {
        assert_eq!(encode_mouse(false, 1, 1, 2, true), b"\x1b[M!!\"");
        assert_eq!(encode_mouse(false, 1, 1, 2, false), b"\x1b[M#!\"");
    }

    #[test]
    fn chars_utf8_and_modifiers() {
        assert_eq!(
            encode_key(Key::char('a'), false, false),
            Some(b"a".to_vec())
        );
        assert_eq!(
            encode_key(Key::char('é'), false, false),
            Some("é".as_bytes().to_vec())
        );
        assert_eq!(
            encode_key(key(KeyCode::Char('x'), false, true, false), false, false),
            Some(b"\x1bx".to_vec())
        );
        assert_eq!(encode_key(Key::ctrl('c'), false, false), Some(vec![0x03]));
        assert_eq!(encode_key(Key::ctrl('C'), false, false), Some(vec![0x03]));
        assert_eq!(
            encode_key(key(KeyCode::Char('c'), true, true, false), false, false),
            Some(vec![0x1b, 0x03])
        );
        assert_eq!(encode_key(Key::ctrl(' '), false, false), Some(vec![0x00]));
        assert_eq!(encode_key(Key::ctrl('['), false, false), Some(vec![0x1b]));
        assert_eq!(encode_key(Key::ctrl('\\'), false, false), Some(vec![0x1c]));
        assert_eq!(encode_key(Key::ctrl(']'), false, false), Some(vec![0x1d]));
        assert_eq!(encode_key(Key::ctrl('?'), false, false), Some(vec![0x7f]));
    }

    #[test]
    fn cursor_and_app_cursor_modes() {
        let up = key(KeyCode::Up, false, false, false);
        assert_eq!(encode_key(up, false, false), Some(b"\x1b[A".to_vec()));
        assert_eq!(encode_key(up, true, false), Some(b"\x1bOA".to_vec()));

        let home = key(KeyCode::Home, false, false, false);
        assert_eq!(encode_key(home, false, false), Some(b"\x1b[H".to_vec()));
        assert_eq!(encode_key(home, true, false), Some(b"\x1bOH".to_vec()));

        let ctrl_left = key(KeyCode::Left, true, false, false);
        assert_eq!(
            encode_key(ctrl_left, false, false),
            Some(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(
            encode_key(ctrl_left, true, false),
            Some(b"\x1b[1;5D".to_vec())
        );
    }

    #[test]
    fn special_and_function_keys() {
        assert_eq!(
            encode_key(key(KeyCode::BackTab, false, false, false), false, false),
            Some(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            encode_key(key(KeyCode::Delete, false, false, false), false, false),
            Some(b"\x1b[3~".to_vec())
        );
        assert_eq!(
            encode_key(key(KeyCode::PageUp, false, true, false), false, false),
            Some(b"\x1b[5;3~".to_vec())
        );
        assert_eq!(
            encode_key(key(KeyCode::PageDown, false, false, true), false, false),
            Some(b"\x1b[6;2~".to_vec())
        );
        assert_eq!(
            encode_key(key(KeyCode::F(1), false, false, false), false, false),
            Some(b"\x1bOP".to_vec())
        );
        assert_eq!(
            encode_key(key(KeyCode::F(5), true, false, false), false, false),
            Some(b"\x1b[15;5~".to_vec())
        );
        assert_eq!(
            encode_key(key(KeyCode::F(12), false, false, false), false, false),
            Some(b"\x1b[24~".to_vec())
        );
        assert_eq!(
            encode_key(key(KeyCode::Backspace, true, false, false), false, false),
            Some(vec![0x08])
        );
    }
}
