//! Filetype detection: a path's language, from built-in and user tables.

use std::collections::BTreeMap;
use std::path::Path;

use super::language::valid_lang_name;

const EXTENSIONS: &[(&str, &str)] = &[
    ("rs", "rust"),
    ("py", "python"),
    ("lua", "lua"),
    ("toml", "toml"),
    ("json", "json"),
    ("js", "javascript"),
    ("mjs", "javascript"),
    ("cjs", "javascript"),
    ("ts", "typescript"),
    ("tsx", "tsx"),
    ("md", "markdown"),
    ("c", "c"),
    ("h", "c"),
    ("cpp", "cpp"),
    ("cc", "cpp"),
    ("hpp", "cpp"),
    ("go", "go"),
    ("sh", "bash"),
    ("bash", "bash"),
    ("fish", "fish"),
    ("zsh", "bash"),
    ("yaml", "yaml"),
    ("yml", "yaml"),
    ("html", "html"),
    ("css", "css"),
    ("nix", "nix"),
    ("rb", "ruby"),
];

const FILENAMES: &[(&str, &str)] = &[
    ("Makefile", "make"),
    ("makefile", "make"),
    ("GNUmakefile", "make"),
    ("Dockerfile", "dockerfile"),
    (".bashrc", "bash"),
    (".bash_profile", "bash"),
    (".zshrc", "bash"),
];

/// Injection names that aren't a language name or a user extension.
const ALIASES: &[(&str, &str)] = &[
    ("sh", "bash"),
    ("js", "javascript"),
    ("py", "python"),
    ("ts", "typescript"),
    ("yml", "yaml"),
    ("md", "markdown"),
    ("rs", "rust"),
];

/// User-defined filetype tables (extension and file name to language).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Filetypes {
    pub extension: BTreeMap<String, String>,
    pub filename: BTreeMap<String, String>,
}

fn lookup(table: &[(&str, &str)], key: &str) -> Option<String> {
    table
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, v)| (*v).to_string())
}

impl Filetypes {
    /// `base` overlaid by `top` (`top` wins on equal keys).
    pub fn merged(base: &Filetypes, top: &Filetypes) -> Filetypes {
        let mut out = base.clone();
        out.extend(top);
        out
    }

    pub fn extend(&mut self, other: &Filetypes) {
        self.extension.extend(other.extension.clone());
        self.filename.extend(other.filename.clone());
    }

    /// Every language name must pass `valid_lang_name`.
    pub fn validate(&self) -> Result<(), String> {
        for (table, map) in [("extension", &self.extension), ("filename", &self.filename)] {
            for (key, lang) in map {
                if !valid_lang_name(lang) {
                    return Err(format!(
                        "filetype.{table}.\"{key}\": invalid language name \"{lang}\""
                    ));
                }
            }
        }
        Ok(())
    }

    /// The language for `path`. Precedence: user file name, built-in file
    /// name, user extension, built-in extension.
    pub fn detect(&self, path: &Path) -> Option<String> {
        let name = path.file_name()?.to_str()?;
        if let Some(l) = self.filename.get(name) {
            return Some(l.clone());
        }
        if let Some(l) = lookup(FILENAMES, name) {
            return Some(l);
        }
        let ext = path.extension()?.to_str()?;
        self.extension
            .get(ext)
            .cloned()
            .or_else(|| lookup(EXTENSIONS, ext))
    }
}

/// The language for an injection's name (`` ```sh ``), lowercased first:
/// a user extension, then the built-in aliases, else the name itself.
/// `None` when the result isn't a valid language name (the name comes from
/// document content).
pub fn lang_for_injection(name: &str, user: &Filetypes) -> Option<String> {
    // nvim lowercases the name first: ```Python is python.
    let name = name.to_lowercase();
    let name = name.as_str();
    let lang = user
        .extension
        .get(name)
        .cloned()
        .or_else(|| lookup(ALIASES, name))
        .unwrap_or_else(|| name.to_string());
    valid_lang_name(&lang).then_some(lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(ext: &[(&str, &str)], name: &[(&str, &str)]) -> Filetypes {
        let m = |v: &[(&str, &str)]| {
            v.iter()
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .collect()
        };
        Filetypes {
            extension: m(ext),
            filename: m(name),
        }
    }

    #[test]
    fn detect_precedence() {
        let u = user(&[("xsh", "xonsh"), ("rs", "notrust")], &[]);
        assert_eq!(u.detect(Path::new("foo.xsh")).as_deref(), Some("xonsh"));
        assert_eq!(u.detect(Path::new("a/Makefile")).as_deref(), Some("make"));
        assert_eq!(u.detect(Path::new("x.rs")).as_deref(), Some("notrust"));
        assert_eq!(
            Filetypes::default().detect(Path::new("x.rs")).as_deref(),
            Some("rust")
        );
        let u = user(&[], &[("Makefile", "mk"), ("x.rs", "special")]);
        assert_eq!(u.detect(Path::new("Makefile")).as_deref(), Some("mk"));
        assert_eq!(u.detect(Path::new("x.rs")).as_deref(), Some("special"));
        assert_eq!(u.detect(Path::new(".bashrc")).as_deref(), Some("bash"));
        assert_eq!(u.detect(Path::new("noext")), None);
    }

    #[test]
    fn builtins_are_valid_and_cover_required() {
        for (_, l) in EXTENSIONS.iter().chain(FILENAMES).chain(ALIASES) {
            assert!(valid_lang_name(l), "{l}");
        }
        for e in
            "rs py lua toml json js ts tsx md c h cpp go sh bash fish zsh yaml yml html css nix rb"
                .split(' ')
        {
            assert!(lookup(EXTENSIONS, e).is_some(), "{e}");
        }
    }

    #[test]
    fn injection_names() {
        let u = user(&[("xsh", "xonsh"), ("sh", "mysh")], &[]);
        assert_eq!(lang_for_injection("xsh", &u).as_deref(), Some("xonsh"));
        assert_eq!(lang_for_injection("sh", &u).as_deref(), Some("mysh"));
        assert_eq!(
            lang_for_injection("sh", &Filetypes::default()).as_deref(),
            Some("bash")
        );
        assert_eq!(
            lang_for_injection("lua", &Filetypes::default()).as_deref(),
            Some("lua")
        );
        assert_eq!(lang_for_injection("../x", &Filetypes::default()), None);
        // Lowercased first, as nvim does, then aliased.
        assert_eq!(
            lang_for_injection("Python", &Filetypes::default()).as_deref(),
            Some("python")
        );
        assert_eq!(lang_for_injection("XSH", &u).as_deref(), Some("xonsh"));
        assert_eq!(
            lang_for_injection("SH", &Filetypes::default()).as_deref(),
            Some("bash")
        );
    }

    #[test]
    fn validate_and_merge() {
        let e = user(&[("xsh", "a/b")], &[]).validate().unwrap_err();
        assert_eq!(
            e,
            "filetype.extension.\"xsh\": invalid language name \"a/b\""
        );
        assert!(user(&[], &[("f", "")]).validate().is_err());
        let m = Filetypes::merged(
            &user(&[("a", "x"), ("b", "y")], &[]),
            &user(&[("a", "z")], &[]),
        );
        assert_eq!(m.extension["a"], "z");
        assert_eq!(m.extension["b"], "y");
    }
}
