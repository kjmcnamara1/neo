//! Zed-style key strings ("ctrl-w v", "alt-;", "g g") to `Key` sequences.

use super::key::{Key, KeyCode, Modifiers};

/// Parses a whitespace-separated key sequence.
pub fn parse_keys(s: &str) -> Result<Vec<Key>, String> {
    let keys = s
        .split_whitespace()
        .map(parse_token)
        .collect::<Result<Vec<_>, _>>()?;
    if keys.is_empty() {
        return Err("empty key sequence".to_string());
    }
    Ok(keys)
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &s[prefix.len()..])
}

fn parse_token(token: &str) -> Result<Key, String> {
    let unknown = || format!("unknown key: {token}");
    let mut mods = Modifiers::default();
    let mut rest = token;
    loop {
        let mut stripped = false;
        for (prefix, flag) in [
            ("ctrl-", &mut mods.ctrl),
            ("alt-", &mut mods.alt),
            ("shift-", &mut mods.shift),
        ] {
            if let Some(r) = strip_prefix_ci(rest, prefix).filter(|r| !r.is_empty()) {
                *flag = true;
                rest = r;
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }

    let mut chars = rest.chars();
    if let (Some(c), None) = (chars.next(), chars.next()) {
        let mut c = c;
        if mods.shift {
            if !c.is_alphabetic() {
                return Err(format!("shift only applies to letters: {token}"));
            }
            let mut up = c.to_uppercase();
            if let (Some(u), None) = (up.next(), up.next()) {
                c = u;
            }
            mods.shift = false;
        }
        return Ok(Key {
            code: KeyCode::Char(c),
            mods,
        });
    }

    let name = rest.to_ascii_lowercase();
    let code = match name.as_str() {
        "enter" => KeyCode::Enter,
        "esc" => KeyCode::Esc,
        "backspace" => KeyCode::Backspace,
        "tab" if mods.shift => KeyCode::BackTab,
        "tab" => KeyCode::Tab,
        "backtab" => KeyCode::BackTab,
        "delete" => KeyCode::Delete,
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "space" => KeyCode::Char(' '),
        n => match n.strip_prefix('f').and_then(|d| d.parse::<u8>().ok()) {
            Some(num @ 1..=24) if n[1..].bytes().all(|b| b.is_ascii_digit()) => KeyCode::F(num),
            _ => return Err(unknown()),
        },
    };
    if code == KeyCode::Char(' ') && mods.shift {
        return Err(format!("shift only applies to letters: {token}"));
    }
    if code == KeyCode::BackTab {
        mods.shift = false;
    }
    Ok(Key { code, mods })
}

/// Formats a key the way `parse_keys` reads it ("ctrl-w", "space", "G").
pub fn key_name(key: &Key) -> String {
    let base = match key.code {
        KeyCode::Char(' ') => "space".to_string(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "enter".to_string(),
        KeyCode::Esc => "esc".to_string(),
        KeyCode::Backspace => "backspace".to_string(),
        KeyCode::Tab => "tab".to_string(),
        KeyCode::BackTab => "backtab".to_string(),
        KeyCode::Delete => "delete".to_string(),
        KeyCode::Up => "up".to_string(),
        KeyCode::Down => "down".to_string(),
        KeyCode::Left => "left".to_string(),
        KeyCode::Right => "right".to_string(),
        KeyCode::Home => "home".to_string(),
        KeyCode::End => "end".to_string(),
        KeyCode::PageUp => "pageup".to_string(),
        KeyCode::PageDown => "pagedown".to_string(),
        KeyCode::F(n) => format!("f{n}"),
    };
    let m = key.mods;
    let mut s = String::new();
    for (on, p) in [(m.ctrl, "ctrl-"), (m.alt, "alt-"), (m.shift, "shift-")] {
        if on {
            s.push_str(p);
        }
    }
    s + &base
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_name_round_trips() {
        for s in [
            "ctrl-w",
            "space",
            "G",
            "alt-;",
            "f5",
            "shift-up",
            "backtab",
            "ctrl-alt-x",
        ] {
            assert_eq!(key_name(&one(s)), s);
        }
    }

    fn one(s: &str) -> Key {
        let v = parse_keys(s).unwrap();
        assert_eq!(v.len(), 1);
        v[0]
    }

    #[test]
    fn sequences_and_chars() {
        assert_eq!(
            parse_keys("g g").unwrap(),
            vec![Key::char('g'), Key::char('g')]
        );
        assert_eq!(
            parse_keys("space w").unwrap(),
            vec![Key::char(' '), Key::char('w')]
        );
        assert_eq!(one("-"), Key::char('-'));
        assert_eq!(one("W"), Key::char('W'));
    }

    #[test]
    fn modifiers() {
        assert_eq!(one("ctrl-S"), Key::ctrl('S'));
        assert_eq!(one("ctrl-shift-s"), Key::ctrl('S'));
        assert_eq!(one("CTRL-s"), Key::ctrl('s'));
        let k = one("alt-;");
        assert!(k.mods.alt && !k.mods.ctrl);
        assert_eq!(k.code, KeyCode::Char(';'));
        let k = one("ctrl--");
        assert!(k.mods.ctrl);
        assert_eq!(k.code, KeyCode::Char('-'));
    }

    #[test]
    fn named_keys() {
        let bt = Key {
            code: KeyCode::BackTab,
            mods: Modifiers::default(),
        };
        assert_eq!(one("shift-tab"), bt);
        assert_eq!(one("backtab"), bt);
        let k = one("shift-up");
        assert_eq!(k.code, KeyCode::Up);
        assert!(k.mods.shift);
        assert_eq!(one("f12").code, KeyCode::F(12));
        assert_eq!(one("Enter").code, KeyCode::Enter);
        assert_eq!(one("esc").code, KeyCode::Esc);
        assert_eq!(one("ctrl-pageup").code, KeyCode::PageUp);
    }

    #[test]
    fn errors() {
        assert_eq!(parse_keys(""), Err("empty key sequence".to_string()));
        assert_eq!(
            parse_keys("shift-1"),
            Err("shift only applies to letters: shift-1".to_string())
        );
        for bad in ["frob", "ctrl-", "f0", "f25", "f+1"] {
            assert_eq!(parse_keys(bad), Err(format!("unknown key: {bad}")));
        }
    }
}
