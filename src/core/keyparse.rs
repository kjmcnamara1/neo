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

/// The zed-style name of `k`, the inverse of `parse_keys` for one key.
pub fn key_name(k: &Key) -> String {
    let mut out = String::new();
    if k.mods.ctrl {
        out.push_str("ctrl-");
    }
    if k.mods.alt {
        out.push_str("alt-");
    }
    if k.mods.shift {
        out.push_str("shift-");
    }
    match k.code {
        KeyCode::Char(' ') => out.push_str("space"),
        KeyCode::Char(c) => out.push(c),
        KeyCode::Enter => out.push_str("enter"),
        KeyCode::Esc => out.push_str("esc"),
        KeyCode::Backspace => out.push_str("backspace"),
        KeyCode::Tab => out.push_str("tab"),
        KeyCode::BackTab => out.push_str("backtab"),
        KeyCode::Delete => out.push_str("delete"),
        KeyCode::Up => out.push_str("up"),
        KeyCode::Down => out.push_str("down"),
        KeyCode::Left => out.push_str("left"),
        KeyCode::Right => out.push_str("right"),
        KeyCode::Home => out.push_str("home"),
        KeyCode::End => out.push_str("end"),
        KeyCode::PageUp => out.push_str("pageup"),
        KeyCode::PageDown => out.push_str("pagedown"),
        KeyCode::F(n) => out.push_str(&format!("f{n}")),
    }
    out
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
            "a",
            "esc",
            "ctrl-S",
            "enter",
            "tab",
            "%",
        ] {
            let k = one(s);
            assert_eq!(key_name(&k), s);
            assert_eq!(parse_keys(&key_name(&k)).unwrap(), vec![k]);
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
