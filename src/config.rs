//! `config.toml`: server-wide options and keymap overrides.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::bindings::{KeyEntry, SCOPES, binding_by_name, check_entry};
use crate::core::keyparse::parse_keys;
use crate::core::options::OptionsLayer;
use crate::core::remote::RemoteSpec;
use crate::highlight::{Groups, HlAttrs};
use crate::lsp::config::ServerLayer;
use crate::syntax::filetype::Filetypes;

#[derive(Clone, Debug, Default)]
pub struct Config {
    pub options: OptionsLayer,
    pub keys: Vec<KeyEntry>,
    pub theme: Option<String>,
    pub highlight: Groups,
    pub runtimepath: Vec<PathBuf>,
    pub filetype: Filetypes,
    pub filetype_options: BTreeMap<String, OptionsLayer>,
    pub grammar: BTreeMap<String, GrammarSpec>,
    pub auto_install: Option<bool>,
    /// `[lsp.<name>]` server layers.
    pub lsp: BTreeMap<String, ServerLayer>,
    /// `[remote.<name>]` remote neo servers.
    pub remote: BTreeMap<String, RemoteSpec>,
}

/// A user grammar source (`[grammar.<lang>]` or `neo.api.add_grammar`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrammarSpec {
    pub url: String,
    pub revision: Option<String>,
    pub branch: Option<String>,
    pub location: Option<String>,
    #[serde(default)]
    pub generate: bool,
    pub generate_from_json: Option<bool>,
    #[serde(default)]
    pub requires: Vec<String>,
    pub queries: Option<String>,
}

impl GrammarSpec {
    /// The grammar name and every `requires` entry become parser paths.
    pub fn validate(&self, lang: &str) -> Result<(), String> {
        use crate::syntax::language::valid_lang_name;
        if !valid_lang_name(lang) {
            return Err(format!("invalid language name {lang:?}"));
        }
        for r in &self.requires {
            if !valid_lang_name(r) {
                return Err(format!("{lang}: invalid language name {r:?} in requires"));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    #[serde(default)]
    options: OptionsLayer,
    #[serde(default)]
    keys: BTreeMap<String, BTreeMap<String, toml::Value>>,
    #[serde(default)]
    theme: Option<String>,
    #[serde(default)]
    highlight: BTreeMap<String, toml::Table>,
    #[serde(default)]
    runtimepath: Vec<String>,
    #[serde(default)]
    filetype: RawFiletype,
    #[serde(default)]
    grammar: BTreeMap<String, GrammarSpec>,
    #[serde(default)]
    auto_install: Option<bool>,
    #[serde(default)]
    lsp: BTreeMap<String, ServerLayer>,
    #[serde(default)]
    remote: BTreeMap<String, RemoteSpec>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawFiletype {
    #[serde(default)]
    extension: BTreeMap<String, String>,
    #[serde(default)]
    filename: BTreeMap<String, String>,
    #[serde(default)]
    options: BTreeMap<String, OptionsLayer>,
}

pub(crate) fn one_line(s: &str) -> String {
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

fn expand_path(p: &str, home: Option<&Path>) -> Result<PathBuf, String> {
    let bad = || format!("runtimepath: {p}: must be absolute or start with ~");
    if p == "~" {
        return home.map(Path::to_path_buf).ok_or_else(bad);
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return home.map(|h| h.join(rest)).ok_or_else(bad);
    }
    if p.starts_with('/') {
        return Ok(PathBuf::from(p));
    }
    Err(bad())
}

impl Config {
    pub fn parse(text: &str) -> Result<Config, String> {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        Config::parse_with_home(text, home.as_deref())
    }

    /// `parse` with an explicit `~` expansion, so tests needn't touch `HOME`.
    pub(crate) fn parse_with_home(text: &str, home: Option<&Path>) -> Result<Config, String> {
        let raw: Raw = toml::from_str(text).map_err(|e| toml_error(text, &e))?;
        raw.options.validate()?;
        if let Some(bad) = raw
            .keys
            .keys()
            .find(|t| !SCOPES.iter().any(|(n, _)| n == t))
        {
            return Err(format!(
                "keys.{bad}: unknown table (expected normal, extend, insert or explorer)"
            ));
        }
        let mut keys = Vec::new();
        for (table, scope) in SCOPES {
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
                let name = if let toml::Value::String(n) = value {
                    n
                } else {
                    ""
                };
                check_entry(scope, &seq, binding.as_ref(), name).map_err(|e| at(&e))?;
                keys.push((scope, seq, binding));
            }
        }
        let mut highlight = Groups::new();
        for (name, table) in &raw.highlight {
            let attrs = HlAttrs::from_toml(table).map_err(|e| format!("highlight.{name}: {e}"))?;
            highlight.insert(name.clone(), attrs);
        }
        let mut runtimepath = Vec::new();
        for p in &raw.runtimepath {
            runtimepath.push(expand_path(p, home)?);
        }
        let filetype = Filetypes {
            extension: raw.filetype.extension,
            filename: raw.filetype.filename,
        };
        filetype.validate()?;
        for (lang, opts) in &raw.filetype.options {
            if !crate::syntax::language::valid_lang_name(lang) {
                return Err(format!("filetype.options: invalid language \"{lang}\""));
            }
            opts.validate()
                .map_err(|e| format!("filetype.options.{lang}: {e}"))?;
        }
        for (lang, spec) in &raw.grammar {
            spec.validate(lang).map_err(|e| format!("grammar.{e}"))?;
        }
        for (name, layer) in &raw.lsp {
            layer.validate(name).map_err(|e| format!("lsp.{e}"))?;
            if layer.command.is_none() && !crate::lsp::config::defaults().contains_key(name) {
                return Err(format!("lsp.{name}: command is required"));
            }
        }
        for (name, spec) in &raw.remote {
            spec.validate(name).map_err(|e| format!("remote.{e}"))?;
        }
        Ok(Config {
            options: raw.options,
            keys,
            theme: raw.theme,
            highlight,
            runtimepath,
            filetype,
            filetype_options: raw.filetype.options,
            grammar: raw.grammar,
            auto_install: raw.auto_install,
            lsp: raw.lsp,
            remote: raw.remote,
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
    use crate::core::bindings::Scope;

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
        assert!(err("[theme]\nname = 1").contains("expected a string"));
        let syntax = err("[options\ntab_width = ");
        assert!(!syntax.is_empty() && !syntax.contains('\n'));
    }

    #[test]
    fn lsp_tables_parse_and_validate() {
        let c = Config::parse(
            "[lsp.rust-analyzer]\nformat_on_save = true\nsettings = { a = { b = 1 } }\n[lsp.mine]\ncommand = [\"mine\", \"--stdio\"]\nlanguages = [\"x\"]\n",
        )
        .unwrap();
        assert_eq!(c.lsp["rust-analyzer"].format_on_save, Some(true));
        assert_eq!(
            c.lsp["rust-analyzer"].settings,
            Some(serde_json::json!({"a": {"b": 1}}))
        );
        assert_eq!(c.lsp["mine"].command.as_ref().unwrap()[1], "--stdio");
        assert_eq!(
            err("[lsp.mine]\nlanguages = [\"x\"]"),
            "lsp.mine: command is required"
        );
        assert_eq!(
            err("[lsp.x]\ncommand = []"),
            "lsp.x: command must not be empty"
        );
        assert!(err("[lsp.x]\ncommand = [\"x\"]\nbogus = 1").contains("bogus"));
    }

    #[test]
    fn theme_and_highlight_parse() {
        let c = Config::parse(
            "theme = \"Sample Dark\"\n[highlight.Selection]\nfg = \"red\"\n[highlight.\"@comment\"]\nitalic = true\n",
        )
        .unwrap();
        assert_eq!(c.theme.as_deref(), Some("Sample Dark"));
        assert_eq!(
            c.highlight["Selection"].fg,
            Some(crate::render::Color::Indexed(1))
        );
        assert_eq!(c.highlight["@comment"].italic, Some(true));
    }

    #[test]
    fn filetype_tables_parse_and_validate() {
        let c = Config::parse(
            "[filetype.extension]\nxsh = \"xonsh\"\n[filetype.filename]\n\".bashrc\" = \"bash\"\n",
        )
        .unwrap();
        assert_eq!(c.filetype.extension["xsh"], "xonsh");
        assert_eq!(c.filetype.filename[".bashrc"], "bash");
        assert_eq!(
            err("[filetype.extension]\nxsh = \"../x\""),
            "filetype.extension.\"xsh\": invalid language name \"../x\""
        );
        assert!(err("[filetype.bogus]\na = \"b\"").contains("bogus"));
    }

    #[test]
    fn grammar_and_auto_install_parse() {
        let c = Config::parse(
            "auto_install = false\n[grammar.xonsh]\nurl = \"https://github.com/FoamScience/tree-sitter-xonsh\"\nrevision = \"abc\"\nrequires = [\"python\"]\ngenerate = true\nqueries = \"queries\"\n",
        )
        .unwrap();
        assert_eq!(c.auto_install, Some(false));
        let g = &c.grammar["xonsh"];
        assert_eq!(g.revision.as_deref(), Some("abc"));
        assert!(g.generate);
        assert_eq!(g.requires, ["python"]);
        assert_eq!(g.queries.as_deref(), Some("queries"));
        assert_eq!(Config::parse("").unwrap().auto_install, None);
        assert!(err("[grammar.x]\nurl = \"u\"\nbogus = 1").contains("bogus"));
        assert!(err("[grammar.x]\nrevision = \"a\"").contains("url"));
        assert!(err("[grammar.\"a/b\"]\nurl = \"u\"").contains("invalid language name"));
        assert!(
            err("[grammar.x]\nurl = \"u\"\nrequires = [\"../y\"]")
                .contains("invalid language name \"../y\"")
        );
    }

    #[test]
    fn runtimepath_expands_home_and_rejects_relative() {
        let c = Config::parse_with_home(
            "runtimepath = [\"~/x\", \"/abs\", \"~\"]",
            Some(Path::new("/home/u")),
        )
        .unwrap();
        assert_eq!(
            c.runtimepath,
            [
                PathBuf::from("/home/u/x"),
                PathBuf::from("/abs"),
                PathBuf::from("/home/u")
            ]
        );
        assert_eq!(
            err("runtimepath = [\"rel\"]"),
            "runtimepath: rel: must be absolute or start with ~"
        );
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
    fn filetype_options_parse_and_validate() {
        let c = Config::parse(
            "[filetype.options.kdl]\ntab_width = 4\ncommentstring = \"// %s\"\nindent_guides = false\n",
        )
        .unwrap();
        let kdl = &c.filetype_options["kdl"];
        assert_eq!(kdl.tab_width, Some(4));
        assert_eq!(kdl.commentstring.as_deref(), Some("// %s"));
        assert_eq!(kdl.indent_guides, Some(false));
        assert!(err("[filetype.options.\"a/b\"]\ntab_width = 2").contains("invalid language"));
        assert!(err("[filetype.options.kdl]\ntab_width = 0").contains("tab_width must be 1-16"));
    }

    #[test]
    fn remote_tables_parse_and_validate() {
        let c = Config::parse(
            "[remote.dev]\nhost = \"user@dev.example\"\nsession = \"work\"\ncommand = \"/usr/local/bin/neo\"\n[remote.home]\nhost = \"homebox\"\n",
        )
        .unwrap();
        assert_eq!(c.remote["dev"].host, "user@dev.example");
        assert_eq!(c.remote["dev"].session, "work");
        assert_eq!(
            c.remote["dev"].command.as_deref(),
            Some("/usr/local/bin/neo")
        );
        assert_eq!(c.remote["home"].session, "default");
        assert_eq!(c.remote["home"].command, None);
        assert!(err("[remote.local]\nhost = \"x\"").contains("reserved"));
        assert!(err("[remote.bad]\nhost = \"-flag\"").contains("remote.bad"));
        assert!(err("[remote.bad]\nhost = \"x\"\nsession = \"a b\"").contains("remote.bad"));
        assert!(err("[remote.bad]\nhost = \"x\"\nextra = 1").contains("extra"));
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
