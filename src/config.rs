//! `config.toml`: server-wide options and keymap overrides.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::core::action::Action;
use crate::core::bindings::{
    KeyEntry, SCOPES, Scope, binding_by_name, check_entry, valid_action_name,
};
use crate::core::key::Key;
use crate::core::keymap::Binding;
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
    /// Which-key labels from `{ action, desc }` / `{ group }` key tables.
    pub labels: Vec<(Scope, Vec<Key>, Option<String>)>,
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
    /// Read by `Loader` before the files merge; here so its shape is
    /// checked with the file's line and column.
    #[serde(default, rename = "include")]
    _include: RawInclude,
}

/// `[include] files = [...]` and `[include.optional] files = [...]`.
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawInclude {
    #[serde(default)]
    files: Vec<String>,
    #[serde(default)]
    optional: RawOptional,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct RawOptional {
    #[serde(default)]
    files: Vec<String>,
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
        Config::from_raw(raw, home)
    }

    fn from_raw(raw: Raw, home: Option<&Path>) -> Result<Config, String> {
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
        let mut labels = Vec::new();
        for (table, scope) in SCOPES {
            let Some(entries) = raw.keys.get(table) else {
                continue;
            };
            for (keystr, value) in entries {
                let at = |e: &str| format!("keys.{table}.\"{keystr}\": {e}");
                let seq = parse_keys(keystr).map_err(|e| at(&e))?;
                // `{ action = "…", desc = "…" }`, or `{ group = "…" }` to name a prefix.
                let value = match value {
                    toml::Value::Table(t) => {
                        if let Some(k) = t
                            .keys()
                            .find(|k| !["action", "desc", "group"].contains(&&***k))
                        {
                            return Err(at(&format!(
                                "unknown key {k} (expected action, desc or group)"
                            )));
                        }
                        let label = match t.get("desc").or(t.get("group")) {
                            Some(toml::Value::String(d)) => Some(d.clone()),
                            None => None,
                            Some(_) => return Err(at("desc must be a string")),
                        };
                        match (t.get("action"), label) {
                            (Some(v), label) => {
                                labels.push((scope, seq.clone(), label));
                                v
                            }
                            (None, Some(label)) => {
                                labels.push((scope, seq, Some(label)));
                                continue;
                            }
                            (None, None) => return Err(at("a table needs action or group")),
                        }
                    }
                    v => v,
                };
                let binding = match value {
                    toml::Value::Boolean(false) => None,
                    toml::Value::String(name) => Some(match binding_by_name(name) {
                        Ok(b) => b,
                        // Maybe an `init.lua` action: `Session::read_config` checks it once that ran.
                        Err(_) if valid_action_name(name) => {
                            Binding::Action(Action::Custom(name.clone()))
                        }
                        Err(e) => return Err(at(&e)),
                    }),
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
            labels,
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
        Config::load_tree(path).0
    }

    /// `load`, plus what `path` includes (directly or not), even when
    /// loading fails, so a change to any of it can reload the config.
    pub fn load_tree(path: &Path) -> (Result<Config, String>, Includes) {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let env = |name: &str| std::env::var(name).ok();
        Config::load_tree_with(path, home.as_deref(), &env)
    }

    pub(crate) fn load_tree_with(
        path: &Path,
        home: Option<&Path>,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> (Result<Config, String>, Includes) {
        let mut l = Loader {
            home,
            env,
            seen: Includes::default(),
            stack: Vec::new(),
        };
        let res = match std::fs::read_to_string(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
            // Without includes the text parses directly: every error keeps
            // its line and column.
            Ok(text) => match l.load(path, text.clone(), true) {
                Ok(None) => Config::parse_with_home(&text, home),
                Ok(Some(merged)) => Raw::deserialize(toml::Value::Table(merged))
                    .map_err(|e| one_line(e.message()))
                    .and_then(|raw| Config::from_raw(raw, home)),
                Err(e) => Err(e),
            },
        };
        (res, l.seen)
    }
}

/// What a config's `include`s named when it was read: each file with its
/// mtime and size (`None`: missing), and each glob with the files it matched.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Includes {
    pub files: Vec<(PathBuf, Option<(std::time::SystemTime, u64)>)>,
    pub globs: Vec<(PathBuf, Vec<PathBuf>)>,
}

impl Includes {
    /// Whether an included file changed, appeared or went away, or a glob
    /// now matches other files.
    pub fn changed(&self) -> bool {
        self.files
            .iter()
            .any(|(p, meta)| crate::core::buffer::file_meta(p) != *meta)
            || self
                .globs
                .iter()
                .any(|(g, matched)| glob_files(g).ok().as_ref() != Some(matched))
    }
}

fn is_glob(p: &str) -> bool {
    p.contains(['*', '?', '[', '{'])
}

/// The files an absolute glob matches, in path order. `*`, `?` and `[...]`
/// stay within one path component, `**` spans any number, `{a,b}` is either.
fn glob_files(pattern: &Path) -> Result<Vec<PathBuf>, String> {
    let text = pattern.to_str().ok_or("glob is not UTF-8")?;
    let matcher = globset::GlobBuilder::new(text)
        .literal_separator(true)
        .build()
        .map_err(|e| e.kind().to_string())?
        .compile_matcher();
    // Walk from the longest leading part without metacharacters.
    let mut base = PathBuf::new();
    for c in pattern.components() {
        if is_glob(&c.as_os_str().to_string_lossy()) {
            break;
        }
        base.push(c);
    }
    let depth = match text.contains("**") {
        true => 16,
        false => pattern.components().count() - base.components().count(),
    };
    fn walk(dir: &Path, depth: usize, m: &globset::GlobMatcher, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return;
        };
        for e in rd.flatten() {
            let p = e.path();
            match std::fs::metadata(&p) {
                Ok(md) if md.is_dir() && depth > 1 => walk(&p, depth - 1, m, out),
                Ok(md) if md.is_file() && m.is_match(&p) => out.push(p),
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(&base, depth, &matcher, &mut out);
    out.sort();
    Ok(out)
}

/// Reads a config file and, depth first, the files it includes.
struct Loader<'a> {
    home: Option<&'a Path>,
    env: &'a dyn Fn(&str) -> Option<String>,
    seen: Includes,
    /// The files being read, outermost first (canonical), to refuse cycles.
    stack: Vec<PathBuf>,
}

impl Loader<'_> {
    /// `text` (read from `path`) merged over its includes, in list order
    /// (required, then optional), each over the ones before. `None` when
    /// the root file includes nothing. Errors in an included file name it.
    fn load(
        &mut self,
        path: &Path,
        text: String,
        root: bool,
    ) -> Result<Option<toml::Table>, String> {
        let name = |e: String| match root {
            true => e,
            false => format!("{}: {e}", path.display()),
        };
        // Each file must be a valid config on its own (types, unknown keys),
        // so those errors point into the file that has them.
        toml::from_str::<Raw>(&text).map_err(|e| name(toml_error(&text, &e)))?;
        let mut table: toml::Table = text.parse().map_err(|e| name(toml_error(&text, &e)))?;
        let include: RawInclude = match table.remove("include") {
            Some(v) => v
                .try_into()
                .map_err(|e: toml::de::Error| name(one_line(e.message())))?,
            None => RawInclude::default(),
        };
        let entries: Vec<(&String, bool)> = include
            .files
            .iter()
            .map(|f| (f, false))
            .chain(include.optional.files.iter().map(|f| (f, true)))
            .collect();
        if root && entries.is_empty() {
            return Ok(None);
        }
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        self.stack.push(canonical);
        let base = path.parent().unwrap_or(Path::new("."));
        let mut merged = toml::Table::new();
        for (entry, optional) in entries {
            let at = |e: String| name(format!("include \"{entry}\": {e}"));
            let target = expand_include(entry, base, self.home, self.env).map_err(at)?;
            if !is_glob(&target.to_string_lossy()) {
                self.include(entry, target, optional, &mut merged)
                    .map_err(name)?;
                continue;
            }
            // A glob's matches apply in path order. One in `files` must
            // match something.
            let matched = glob_files(&target).map_err(at)?;
            self.seen.globs.push((target, matched.clone()));
            if matched.is_empty() && !optional {
                return Err(at("matches no file".into()));
            }
            for file in matched {
                self.include(entry, file, false, &mut merged)
                    .map_err(name)?;
            }
        }
        self.stack.pop();
        merge(&mut merged, table);
        Ok(Some(merged))
    }

    /// Reads one included file (`target`, from `entry`) and merges it, with
    /// its own includes, into `merged`.
    fn include(
        &mut self,
        entry: &str,
        target: PathBuf,
        optional: bool,
        merged: &mut toml::Table,
    ) -> Result<(), String> {
        let meta = crate::core::buffer::file_meta(&target);
        self.seen.files.push((target.clone(), meta));
        let text = match std::fs::read_to_string(&target) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound && optional => return Ok(()),
            Err(e) => {
                return Err(format!("include \"{entry}\": {}: {e}", target.display()));
            }
        };
        let key = target.canonicalize().unwrap_or_else(|_| target.clone());
        if self.stack.contains(&key) {
            return Err(format!("include \"{entry}\": include cycle"));
        }
        if let Some(t) = self.load(&target, text, false)? {
            merge(merged, t);
        }
        Ok(())
    }
}

/// `over` onto `base`: tables merge by key, anything else replaces.
fn merge(base: &mut toml::Table, over: toml::Table) {
    for (k, v) in over {
        match (base.get_mut(&k), v) {
            (Some(toml::Value::Table(b)), toml::Value::Table(o)) => merge(b, o),
            (_, v) => {
                base.insert(k, v);
            }
        }
    }
}

/// An include path: `~`, `$VAR` and `${VAR}` expand, and a relative path is
/// relative to the including file's directory.
fn expand_include(
    p: &str,
    base: &Path,
    home: Option<&Path>,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<PathBuf, String> {
    let mut out = String::new();
    let mut rest = p;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let (var, tail) = match after.strip_prefix('{') {
            Some(b) => {
                let end = b.find('}').ok_or("unclosed ${")?;
                (&b[..end], &b[end + 1..])
            }
            None => {
                let end = after
                    .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .unwrap_or(after.len());
                (&after[..end], &after[end..])
            }
        };
        if var.is_empty() {
            return Err("empty variable name".into());
        }
        out.push_str(&env(var).ok_or_else(|| format!("${var} is not set"))?);
        rest = tail;
    }
    out.push_str(rest);
    let home_join = |tail: &str| {
        home.map(|h| h.join(tail))
            .ok_or_else(|| "~ needs HOME".to_string())
    };
    let path = if out == "~" {
        home_join("")?
    } else if let Some(tail) = out.strip_prefix("~/") {
        home_join(tail)?
    } else {
        PathBuf::from(out)
    };
    Ok(match path.is_absolute() {
        true => path,
        false => base.join(path),
    })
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
        // A lowercase name may be an `init.lua` action: `read_config` checks it.
        assert_eq!(
            err("[keys.normal]\n\"x\" = \"No pe\""),
            "keys.normal.\"x\": unknown action: No pe"
        );
        assert_eq!(
            err("[keys.normal]\n\"x\" = { action = \"undo\", label = \"u\" }"),
            "keys.normal.\"x\": unknown key label (expected action, desc or group)"
        );
        assert_eq!(
            err("[keys.normal]\n\"x\" = {}"),
            "keys.normal.\"x\": a table needs action or group"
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
    fn key_tables_take_descriptions() {
        let c = Config::parse(
            "[keys.normal]\n\"space x\" = { action = \"undo\", desc = \"Undo it\" }\n\"space\" = { group = \"leader\" }\n\"m y\" = \"my-act\"\n",
        )
        .unwrap();
        let k = |s: &str| parse_keys(s).unwrap();
        assert_eq!(
            c.labels,
            vec![
                (Scope::Normal, k("space"), Some("leader".to_string())),
                (Scope::Normal, k("space x"), Some("Undo it".to_string())),
            ]
        );
        let bound = |ks: &str| {
            c.keys
                .iter()
                .find(|(_, s, _)| *s == k(ks))
                .unwrap()
                .2
                .clone()
        };
        assert!(matches!(
            bound("space x"),
            Some(Binding::Action(Action::Undo))
        ));
        assert!(matches!(bound("m y"), Some(Binding::Action(Action::Custom(n))) if n == "my-act"));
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

    fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    fn load_in(dir: &Path) -> (Result<Config, String>, Includes) {
        let env = |v: &str| (v == "PART").then(|| "keys".to_string());
        Config::load_tree_with(&dir.join("config.toml"), Some(Path::new("/home/u")), &env)
    }

    #[test]
    fn includes_merge_in_order_with_the_including_file_last() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        write(
            d,
            "config.toml",
            "theme = \"main\"\n[include]\nfiles = [\"a.toml\", \"sub/${PART}.toml\"]\n[include.optional]\nfiles = [\"missing.toml\", \"$PART-local.toml\"]\n[options]\ntab_width = 4\n",
        );
        write(
            d,
            "a.toml",
            "theme = \"a\"\nruntimepath = [\"/a\"]\n[options]\ntab_width = 2\nscrolloff = 3\n",
        );
        // Nested include, relative to the including file.
        write(
            d,
            "sub/keys.toml",
            "[include]\nfiles = [\"more.toml\"]\n[keys.normal]\n\"ctrl-s\" = \"write\"\n",
        );
        write(
            d,
            "sub/more.toml",
            "[keys.normal]\n\"ctrl-q\" = \"write_all\"\n",
        );
        write(d, "keys-local.toml", "runtimepath = [\"/b\"]\n");
        let (c, files) = load_in(d);
        let c = c.unwrap();
        assert_eq!(c.theme.as_deref(), Some("main"));
        assert_eq!(c.options.tab_width, Some(4));
        assert_eq!(c.options.scrolloff, Some(3));
        assert_eq!(
            c.runtimepath,
            vec![PathBuf::from("/b")],
            "arrays are replaced"
        );
        assert_eq!(c.keys.len(), 2);
        let names: Vec<_> = files
            .files
            .iter()
            .map(|(p, _)| p.strip_prefix(d).unwrap().to_path_buf())
            .collect();
        let expect = [
            "a.toml",
            "sub/keys.toml",
            "sub/more.toml",
            "missing.toml",
            "keys-local.toml",
        ];
        assert_eq!(
            names,
            expect.map(PathBuf::from),
            "missing optional files are watched too"
        );
        assert!(files.files[3].1.is_none());
    }

    #[test]
    fn include_errors_name_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        write(d, "config.toml", "[include]\nfiles = [\"nope.toml\"]\n");
        let e = load_in(d).0.unwrap_err();
        assert!(
            e.starts_with("include \"nope.toml\": ") && e.contains("nope.toml"),
            "{e}"
        );

        write(d, "config.toml", "[include]\nfiles = [\"bad.toml\"]\n");
        write(d, "bad.toml", "[options]\ntab_width = \"x\"\n");
        let e = load_in(d).0.unwrap_err();
        assert!(e.contains("bad.toml: line 2"), "{e}");

        write(d, "config.toml", "[include]\nfiles = [\"loop.toml\"]\n");
        write(d, "loop.toml", "[include]\nfiles = [\"config.toml\"]\n");
        assert!(load_in(d).0.unwrap_err().contains("include cycle"));

        write(d, "config.toml", "[include]\nfiles = [\"$UNSET.toml\"]\n");
        assert!(load_in(d).0.unwrap_err().contains("$UNSET is not set"));

        write(d, "config.toml", "[include]\nfile = [\"a.toml\"]\n");
        assert!(load_in(d).0.unwrap_err().contains("line 2"));
    }

    #[test]
    fn include_globs_apply_in_path_order_and_are_watched() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path();
        write(
            d,
            "config.toml",
            "[include]\nfiles = [\"conf.d/*.toml\"]\n[include.optional]\nfiles = [\"extra/**/*.toml\", \"none/*.toml\"]\n",
        );
        write(
            d,
            "conf.d/10-a.toml",
            "theme = \"a\"\n[options]\ntab_width = 2\n",
        );
        write(d, "conf.d/20-b.toml", "theme = \"b\"\n");
        write(d, "conf.d/skip.txt", "not toml {");
        write(
            d,
            "conf.d/sub/deep.toml",
            "theme = \"not matched: * stays in one dir\"\n",
        );
        write(d, "extra/x/y/z.toml", "[options]\nscrolloff = 7\n");
        let (c, inc) = load_in(d);
        let c = c.unwrap();
        assert_eq!(c.theme.as_deref(), Some("b"));
        assert_eq!(
            (c.options.tab_width, c.options.scrolloff),
            (Some(2), Some(7))
        );
        assert_eq!(inc.globs.len(), 3);
        assert_eq!(inc.globs[0].1.len(), 2);
        assert!(
            inc.globs[2].1.is_empty(),
            "an optional glob may match nothing"
        );
        assert!(!inc.changed());
        write(d, "conf.d/30-c.toml", "");
        assert!(inc.changed(), "a new match reloads");

        write(d, "config.toml", "[include]\nfiles = [\"none/*.toml\"]\n");
        assert!(load_in(d).0.unwrap_err().contains("matches no file"));
    }

    #[test]
    fn include_paths_expand_home() {
        let env = |_: &str| None;
        let home = Some(Path::new("/home/u"));
        let base = Path::new("/cfg");
        assert_eq!(
            expand_include("~/x.toml", base, home, &env).unwrap(),
            PathBuf::from("/home/u/x.toml")
        );
        assert_eq!(
            expand_include("/abs.toml", base, home, &env).unwrap(),
            PathBuf::from("/abs.toml")
        );
        assert_eq!(
            expand_include("r.toml", base, home, &env).unwrap(),
            PathBuf::from("/cfg/r.toml")
        );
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
