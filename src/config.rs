//! `config.toml`: server-wide options and keymap overrides.

use std::collections::BTreeMap;
use std::io;
use std::path::Path;

use serde::Deserialize;

use crate::core::bindings::{Scope, binding_by_name};
use crate::core::key::{Key, KeyCode};
use crate::core::keymap::Binding;
use crate::core::keyparse::parse_keys;
use crate::core::options::OptionsLayer;

/// One key override: `None` removes the binding.
pub type KeyEntry = (Scope, Vec<Key>, Option<Binding>);

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub options: OptionsLayer,
    pub keys: Vec<KeyEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    options: OptionsLayer,
    #[serde(default)]
    keys: BTreeMap<String, BTreeMap<String, toml::Value>>,
}

/// Tables in application order (`[keys.extend]` after `[keys.normal]`).
const TABLES: [(&str, Scope); 3] = [
    ("normal", Scope::Normal),
    ("extend", Scope::Extend),
    ("insert", Scope::Insert),
];

fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One-line TOML error, prefixed `line N, column M: ` when it has a span.
fn toml_error(text: &str, e: &toml::de::Error) -> String {
    let msg = one_line(e.message());
    let Some(span) = e.span() else { return msg };
    let start = span.start.min(text.len());
    let before = text.get(..start).unwrap_or("");
    let line = before.matches('\n').count() + 1;
    let col = before.rsplit('\n').next().map_or(0, |l| l.chars().count()) + 1;
    format!("line {line}, column {col}: {msg}")
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let raw: Raw = toml::from_str(text).map_err(|e| toml_error(text, &e))?;
        raw.options.validate()?;
        if let Some(bad) = raw
            .keys
            .keys()
            .find(|t| !TABLES.iter().any(|(n, _)| n == t))
        {
            return Err(format!(
                "keys.{bad}: unknown table (expected normal, extend or insert)"
            ));
        }
        let mut keys = Vec::new();
        for (table, scope) in TABLES {
            let Some(entries) = raw.keys.get(table) else {
                continue;
            };
            for (keystr, value) in entries {
                let at = |e: &str| format!("keys.{table}.\"{keystr}\": {e}");
                let seq = parse_keys(keystr).map_err(|e| at(&e))?;
                let binding = match value {
                    toml::Value::Boolean(false) => None,
                    toml::Value::String(name) => Some(binding_by_name(name).map_err(|e| at(&e))?),
                    _ => return Err(at("expected an action name or false")),
                };
                if scope == Scope::Insert {
                    if seq.len() > 1 {
                        return Err(at("insert mode bindings must be a single key"));
                    }
                    if let (Some(Binding::Char(_)), toml::Value::String(name)) = (&binding, value) {
                        return Err(at(&format!("{name} can't be bound in insert mode")));
                    }
                } else if let Some(k) = seq.first()
                    && matches!(k.code, KeyCode::Char('1'..='9'))
                    && !k.mods.ctrl
                    && !k.mods.alt
                {
                    return Err(at("digits 1-9 are counts in normal mode"));
                }
                keys.push((scope, seq, binding));
            }
        }
        Ok(Config {
            options: raw.options,
            keys,
        })
    }

    /// A missing file is the default config.
    pub fn load(path: &Path) -> Result<Config, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => Config::parse(&text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = r#"
[options]
tab_width = 2
[keys.normal]
"ctrl-s" = "write"
"space w" = ":w"
"g d" = false
[keys.extend]
[keys.insert]
"#;

    #[test]
    fn parses_example() {
        let c = Config::parse(EXAMPLE).unwrap();
        assert_eq!(c.options.tab_width, Some(2));
        assert_eq!(c.keys.len(), 3);
        assert_eq!(c.keys.iter().filter(|(_, _, b)| b.is_none()).count(), 1);
        assert!(c.keys.iter().all(|(s, _, _)| *s == Scope::Normal));
    }

    #[test]
    fn empty_is_default() {
        let c = Config::parse("").unwrap();
        assert!(c.keys.is_empty());
        assert_eq!(c.options, OptionsLayer::default());
    }

    fn err(text: &str) -> String {
        Config::parse(text).unwrap_err()
    }

    #[test]
    fn errors() {
        assert_eq!(
            err("[keys.normal]\n\"x\" = true"),
            "keys.normal.\"x\": expected an action name or false"
        );
        assert!(err("[options]\nbogus = 1").contains("bogus"));
        assert_eq!(err("[options]\ntab_width = 0"), "tab_width must be 1-16");
        assert_eq!(
            err("[keys.normal]\n\"x\" = \"nope\""),
            "keys.normal.\"x\": unknown action: nope"
        );
        assert!(err("[keys.normal]\n\"\" = \"undo\"").starts_with("keys.normal.\"\": "));
        assert!(err("[keys.bogus]\n\"x\" = \"undo\"").starts_with("keys.bogus"));
        assert!(err("[theme]\nname = 1").contains("theme"));
        let syntax = err("[options\ntab_width = ");
        assert!(!syntax.is_empty() && !syntax.contains('\n'));
    }

    #[test]
    fn insert_bindings_must_be_single_plain_actions() {
        assert_eq!(
            err("[keys.insert]\n\"j k\" = \"exit_insert\""),
            "keys.insert.\"j k\": insert mode bindings must be a single key"
        );
        assert_eq!(
            err("[keys.insert]\n\"ctrl-f\" = \"find_to_forward\""),
            "keys.insert.\"ctrl-f\": find_to_forward can't be bound in insert mode"
        );
        assert!(Config::parse("[keys.insert]\n\"ctrl-f\" = \"exit_insert\"").is_ok());
    }

    #[test]
    fn digits_are_counts_in_normal_and_extend() {
        assert_eq!(
            err("[keys.normal]\n\"1\" = \"undo\""),
            "keys.normal.\"1\": digits 1-9 are counts in normal mode"
        );
        assert_eq!(
            err("[keys.extend]\n\"5 x\" = \"undo\""),
            "keys.extend.\"5 x\": digits 1-9 are counts in normal mode"
        );
        assert!(
            Config::parse(
                "[keys.normal]\n\"0\" = \"undo\"\n\"ctrl-1\" = \"undo\"\n\"g 1\" = \"undo\""
            )
            .is_ok()
        );
    }

    #[test]
    fn toml_errors_have_locations() {
        let e = err("[options]\ntab_width = -1");
        assert!(e.starts_with("line 2, column "), "{e}");
        let e = err("[options\ntab_width = ");
        assert!(e.starts_with("line "), "{e}");
        assert!(!e.contains('\n'));
    }

    #[test]
    fn load_missing_and_bad_utf8() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Config::load(&tmp.path().join("nope.toml")).unwrap();
        assert!(c.keys.is_empty());
        let bad = tmp.path().join("bad.toml");
        std::fs::write(&bad, [0xff, 0xfe, 0x00]).unwrap();
        let e = Config::load(&bad).unwrap_err();
        assert!(e.starts_with(&bad.display().to_string()));
    }
}
