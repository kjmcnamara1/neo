//! Language server configuration: built-in defaults, `config.toml`
//! `[lsp.<name>]`, then Lua `neo.api.lsp_config`, merged per field.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;

/// One layer's settings for a server; unset fields leave lower layers'.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerLayer {
    pub command: Option<Vec<String>>,
    pub languages: Option<Vec<String>>,
    pub root_markers: Option<Vec<String>>,
    pub settings: Option<Value>,
    pub init_options: Option<Value>,
    pub format_on_save: Option<bool>,
    pub enabled: Option<bool>,
    /// Server capabilities neo uses from this server: `allow` keeps only
    /// the listed providers, `deny` drops the listed ones.
    pub capabilities: Option<CapFilter>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapFilter {
    pub allow: Option<Vec<String>>,
    pub deny: Option<Vec<String>>,
}

impl CapFilter {
    /// `caps` (a `ServerCapabilities` object) with the filter applied;
    /// `positionEncoding` and sync settings always stay.
    pub fn apply(&self, caps: &mut Value) {
        let Some(o) = caps.as_object_mut() else {
            return;
        };
        const KEEP: &[&str] = &["positionEncoding", "textDocumentSync"];
        o.retain(|k, _| {
            KEEP.contains(&k.as_str())
                || (self.allow.as_ref().is_none_or(|a| a.contains(k))
                    && self.deny.as_ref().is_none_or(|d| !d.contains(k)))
        });
    }
}

/// A server ready to start.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerConfig {
    pub name: String,
    pub command: Vec<String>,
    pub languages: Vec<String>,
    pub root_markers: Vec<String>,
    pub settings: Value,
    pub init_options: Option<Value>,
    pub format_on_save: bool,
    pub capabilities: CapFilter,
    /// Set by `config.toml` or Lua, not only the built-in defaults: its
    /// failure to start is shown, not just logged.
    pub user: bool,
}

/// Objects merge key by key; anything else replaces.
pub fn deep_merge(base: &mut Value, top: &Value) {
    match (base, top) {
        (Value::Object(b), Value::Object(t)) => {
            for (k, v) in t {
                match b.get_mut(k) {
                    Some(existing) => deep_merge(existing, v),
                    None => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (b, t) => *b = t.clone(),
    }
}

impl ServerLayer {
    /// `top` over `self`, field by field.
    pub fn overlay(&mut self, top: &ServerLayer) {
        fn set<T: Clone>(slot: &mut Option<T>, top: &Option<T>) {
            if top.is_some() {
                slot.clone_from(top);
            }
        }
        fn merge(slot: &mut Option<Value>, top: &Option<Value>) {
            match (slot.as_mut(), top) {
                (Some(b), Some(t)) => deep_merge(b, t),
                (None, Some(t)) => *slot = Some(t.clone()),
                _ => {}
            }
        }
        set(&mut self.command, &top.command);
        set(&mut self.languages, &top.languages);
        set(&mut self.root_markers, &top.root_markers);
        merge(&mut self.settings, &top.settings);
        merge(&mut self.init_options, &top.init_options);
        set(&mut self.format_on_save, &top.format_on_save);
        set(&mut self.enabled, &top.enabled);
        set(&mut self.capabilities, &top.capabilities);
    }

    /// Checks what one layer can check alone.
    pub fn validate(&self, name: &str) -> Result<(), String> {
        if !valid_server_name(name) {
            return Err(format!("invalid server name {name:?}"));
        }
        if let Some(cmd) = &self.command
            && cmd.first().is_none_or(|c| c.is_empty())
        {
            return Err(format!("{name}: command must not be empty"));
        }
        Ok(())
    }
}

pub fn valid_server_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// The built-in servers (`servers.toml`).
pub fn defaults() -> &'static BTreeMap<String, ServerLayer> {
    static DEFAULTS: OnceLock<BTreeMap<String, ServerLayer>> = OnceLock::new();
    DEFAULTS.get_or_init(|| {
        toml::from_str(include_str!("servers.toml")).expect("built-in servers.toml is valid")
    })
}

/// Every enabled server with a command: defaults, then `toml`, then `lua`.
pub fn resolve(
    toml: &BTreeMap<String, ServerLayer>,
    lua: &BTreeMap<String, ServerLayer>,
) -> BTreeMap<String, ServerConfig> {
    let mut merged: BTreeMap<String, (ServerLayer, bool)> = defaults()
        .iter()
        .map(|(n, l)| (n.clone(), (l.clone(), false)))
        .collect();
    for (name, layer) in toml.iter().chain(lua) {
        let entry = merged.entry(name.clone()).or_default();
        entry.0.overlay(layer);
        entry.1 = true;
    }
    merged
        .into_iter()
        .filter_map(|(name, (l, user))| {
            if l.enabled == Some(false) {
                return None;
            }
            let Some(command) = l.command.filter(|c| !c.is_empty()) else {
                eprintln!("lsp: {name}: no command, skipped");
                return None;
            };
            Some((
                name.clone(),
                ServerConfig {
                    name,
                    command,
                    languages: l.languages.unwrap_or_default(),
                    root_markers: l.root_markers.unwrap_or_else(|| vec![".git".to_string()]),
                    settings: l
                        .settings
                        .unwrap_or_else(|| Value::Object(Default::default())),
                    init_options: l.init_options,
                    format_on_save: l.format_on_save.unwrap_or(false),
                    capabilities: l.capabilities.unwrap_or_default(),
                    user,
                },
            ))
        })
        .collect()
}

/// A Lua value as JSON: a table whose keys are exactly `1..n` is an
/// array, an empty table an object, any other table an object with
/// string keys.
pub fn lua_to_json(v: &mlua::Value) -> mlua::Result<Value> {
    use mlua::Value as L;
    let err = |m: &str| mlua::Error::RuntimeError(m.to_string());
    Ok(match v {
        L::Nil => Value::Null,
        L::Boolean(b) => Value::Bool(*b),
        L::Integer(i) => Value::from(*i),
        L::Number(n) => serde_json::Number::from_f64(*n)
            .map(Value::Number)
            .ok_or_else(|| err("number must be finite"))?,
        L::String(s) => Value::String(s.to_str()?.to_string()),
        L::Table(t) => {
            let len = t.raw_len();
            let count = t.pairs::<mlua::Value, mlua::Value>().count();
            if len > 0 && count == len {
                let mut out = Vec::with_capacity(len);
                for item in t.sequence_values::<mlua::Value>() {
                    out.push(lua_to_json(&item?)?);
                }
                Value::Array(out)
            } else {
                let mut out = serde_json::Map::new();
                for pair in t.pairs::<mlua::Value, mlua::Value>() {
                    let (k, v) = pair?;
                    let key = match k {
                        L::String(s) => s.to_str()?.to_string(),
                        L::Integer(i) => i.to_string(),
                        _ => return Err(err("table keys must be strings")),
                    };
                    out.insert(key, lua_to_json(&v)?);
                }
                Value::Object(out)
            }
        }
        _ => return Err(err("value can't be converted to JSON")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn layer(text: &str) -> BTreeMap<String, ServerLayer> {
        toml::from_str(text).unwrap()
    }

    #[test]
    fn defaults_load_and_resolve() {
        let all = resolve(&BTreeMap::new(), &BTreeMap::new());
        let ra = &all["rust-analyzer"];
        assert_eq!(ra.command, ["rust-analyzer"]);
        assert_eq!(ra.languages, ["rust"]);
        assert!(!ra.user);
        assert_eq!(ra.settings, json!({}));
    }

    #[test]
    fn layers_override_per_field_and_merge_settings() {
        let toml = layer(
            r#"
            [rust-analyzer]
            command = ["ra-wrapper"]
            settings = { rust-analyzer = { check = { command = "clippy" }, cargo = { features = "all" } } }
            format_on_save = true
            "#,
        );
        let lua = layer(
            r#"
            [rust-analyzer]
            settings = { rust-analyzer = { check = { extraArgs = ["--all"] } } }
            "#,
        );
        let ra = &resolve(&toml, &lua)["rust-analyzer"];
        assert_eq!(ra.command, ["ra-wrapper"]);
        assert_eq!(ra.languages, ["rust"]);
        assert!(ra.format_on_save && ra.user);
        assert_eq!(
            ra.settings,
            json!({"rust-analyzer": {
                "check": {"command": "clippy", "extraArgs": ["--all"]},
                "cargo": {"features": "all"}
            }})
        );
    }

    #[test]
    fn disabled_and_commandless_servers_are_skipped() {
        let toml = layer("[gopls]\nenabled = false\n[mine]\nlanguages = [\"x\"]\n");
        let all = resolve(&toml, &BTreeMap::new());
        assert!(!all.contains_key("gopls"));
        assert!(!all.contains_key("mine"));
    }

    #[test]
    fn validate_rejects_bad_names_and_empty_commands() {
        let l = ServerLayer {
            command: Some(vec![]),
            ..Default::default()
        };
        assert!(l.validate("ok").is_err());
        assert!(ServerLayer::default().validate("a b").is_err());
        assert!(ServerLayer::default().validate("a.b-c_1").is_ok());
    }

    #[test]
    fn capability_filter_allows_and_denies() {
        let caps = || json!({"hoverProvider": true, "foldingRangeProvider": true, "positionEncoding": "utf-8"});
        let allow = CapFilter {
            allow: Some(vec!["foldingRangeProvider".into()]),
            deny: None,
        };
        let mut c = caps();
        allow.apply(&mut c);
        assert_eq!(
            c,
            json!({"foldingRangeProvider": true, "positionEncoding": "utf-8"})
        );
        let deny = CapFilter {
            allow: None,
            deny: Some(vec!["hoverProvider".into()]),
        };
        let mut c = caps();
        deny.apply(&mut c);
        assert_eq!(
            c,
            json!({"foldingRangeProvider": true, "positionEncoding": "utf-8"})
        );
        let all = resolve(
            &layer("[ty]\ncommand = [\"ty\"]\ncapabilities = { allow = [\"hoverProvider\"] }\n"),
            &BTreeMap::new(),
        );
        assert_eq!(
            all["ty"].capabilities,
            CapFilter {
                allow: Some(vec!["hoverProvider".into()]),
                deny: None
            }
        );
    }

    #[test]
    fn lua_tables_become_json() {
        let lua = mlua::Lua::new();
        let v: mlua::Value = lua
            .load(r#"return { a = {1, 2}, b = {}, c = { d = true, e = 1.5 } }"#)
            .eval()
            .unwrap();
        assert_eq!(
            lua_to_json(&v).unwrap(),
            json!({"a": [1, 2], "b": {}, "c": {"d": true, "e": 1.5}})
        );
    }
}
