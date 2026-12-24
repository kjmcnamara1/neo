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
    // systemd units (and podman quadlets) are INI-style, as nvim treats them.
    ("service", "ini"),
    ("socket", "ini"),
    ("timer", "ini"),
    ("target", "ini"),
    ("mount", "ini"),
    ("automount", "ini"),
    ("swap", "ini"),
    ("path", "ini"),
    ("slice", "ini"),
    ("scope", "ini"),
    ("network", "ini"),
    ("netdev", "ini"),
    ("link", "ini"),
    ("container", "ini"),
    ("volume", "ini"),
    ("pod", "ini"),
    ("kube", "ini"),
    // freedesktop entries are INI-style too.
    ("desktop", "ini"),
    ("gitconfig", "git_config"),
];

const FILENAMES: &[(&str, &str)] = &[
    ("Makefile", "make"),
    ("makefile", "make"),
    ("GNUmakefile", "make"),
    ("Dockerfile", "dockerfile"),
    (".gitconfig", "git_config"),
    (".gitmodules", "git_config"),
    (".bashrc", "bash"),
    (".bash_profile", "bash"),
    (".zshrc", "bash"),
];

/// Interpreter basenames from a `#!` line to languages.
const SHEBANGS: &[(&str, &str)] = &[
    ("sh", "bash"),
    ("bash", "bash"),
    ("zsh", "bash"),
    ("fish", "fish"),
    ("python", "python"),
    ("node", "javascript"),
    ("deno", "javascript"),
    ("bun", "javascript"),
    ("ruby", "ruby"),
    ("perl", "perl"),
    ("lua", "lua"),
    ("php", "php"),
    ("awk", "awk"),
    ("gawk", "awk"),
    ("make", "make"),
    ("Rscript", "r"),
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

    /// The language for `path` (with its first line, for shebangs).
    /// Precedence: user file name, built-in file name, template compound
    /// suffixes (`.tera`, `.tmpl`), user extension, built-in extension,
    /// then the `#!` line.
    pub fn detect(&self, path: &Path, first_line: Option<&str>) -> Option<String> {
        let name = path.file_name()?.to_str()?;
        if let Some(l) = self.filename.get(name) {
            return Some(l.clone());
        }
        if let Some(l) = lookup(FILENAMES, name) {
            return Some(l);
        }
        // `.git/config` and `~/.config/git/config`.
        let parent = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|p| p.to_str());
        if name == "config" && matches!(parent, Some(".git" | "git")) {
            return Some("git_config".into());
        }
        if let Some(stripped) = name.strip_suffix(".tmpl") {
            // chezmoi templates: `foo.toml.tmpl` is toml.
            if let Some(l) = self.by_name(stripped) {
                return Some(l);
            }
        } else if name.ends_with(".tera") {
            return Some(
                self.extension
                    .get("tera")
                    .cloned()
                    .unwrap_or_else(|| "tera".to_string()),
            );
        }
        self.by_name(name)
            .or_else(|| first_line.and_then(|l| self.shebang(l)))
    }

    /// Filename maps and extensions for a bare file name.
    fn by_name(&self, name: &str) -> Option<String> {
        if let Some(l) = self.filename.get(name) {
            return Some(l.clone());
        }
        if let Some(l) = lookup(FILENAMES, name) {
            return Some(l);
        }
        let ext = Path::new(name).extension()?.to_str()?;
        self.extension
            .get(ext)
            .cloned()
            .or_else(|| lookup(EXTENSIONS, ext))
    }

    /// The language of a `#!` first line: `/usr/bin/env` aware, with a
    /// trailing version (`python3.11`) stripped.
    fn shebang(&self, line: &str) -> Option<String> {
        let mut tokens = line.strip_prefix("#!")?.split_whitespace();
        let interp = tokens.next()?;
        fn base(t: &str) -> &str {
            t.rsplit('/').next().unwrap_or(t)
        }
        let cmd = if base(interp) == "env" {
            tokens
                .find(|t| !t.starts_with('-') && !t.contains('='))
                .unwrap_or_default()
        } else {
            interp
        };
        let name = base(cmd);
        self.extension
            .get(name)
            .cloned()
            .or_else(|| lookup(SHEBANGS, name))
            .or_else(|| {
                let stripped = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
                if stripped == name || stripped.is_empty() {
                    None
                } else {
                    self.extension
                        .get(stripped)
                        .cloned()
                        .or_else(|| lookup(SHEBANGS, stripped))
                }
            })
    }
}

impl Filetypes {
    /// Every language these tables (user and built-in) can name, sorted:
    /// the `filetypes` picker's rows.
    pub fn languages(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut add = |l: &str| {
            if !out.iter().any(|x| x == l) {
                out.push(l.to_string());
            }
        };
        for (_, l) in EXTENSIONS {
            add(l);
        }
        for (_, l) in FILENAMES {
            add(l);
        }
        for (_, l) in SHEBANGS {
            add(l);
        }
        for l in self.extension.values().chain(self.filename.values()) {
            add(l);
        }
        out.sort();
        out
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
    fn systemd_units_are_ini() {
        let u = Filetypes::default();
        for p in [
            "/etc/systemd/system/neo.service",
            "x.timer",
            "web.container",
            "/usr/share/applications/firefox.desktop",
        ] {
            assert_eq!(u.detect(Path::new(p), None).as_deref(), Some("ini"), "{p}");
        }
        for p in [
            ".gitconfig",
            "/r/.git/config",
            "/h/.config/git/config",
            ".gitmodules",
            "work.gitconfig",
        ] {
            assert_eq!(
                u.detect(Path::new(p), None).as_deref(),
                Some("git_config"),
                "{p}"
            );
        }
        assert_eq!(u.detect(Path::new("/x/config"), None), None);
    }

    #[test]
    fn detect_precedence() {
        let u = user(&[("xsh", "xonsh"), ("rs", "notrust")], &[]);
        assert_eq!(
            u.detect(Path::new("foo.xsh"), None).as_deref(),
            Some("xonsh")
        );
        assert_eq!(
            u.detect(Path::new("a/Makefile"), None).as_deref(),
            Some("make")
        );
        assert_eq!(
            u.detect(Path::new("x.rs"), None).as_deref(),
            Some("notrust")
        );
        assert_eq!(
            Filetypes::default()
                .detect(Path::new("x.rs"), None)
                .as_deref(),
            Some("rust")
        );
        let u = user(&[], &[("Makefile", "mk"), ("x.rs", "special")]);
        assert_eq!(u.detect(Path::new("Makefile"), None).as_deref(), Some("mk"));
        assert_eq!(
            u.detect(Path::new("x.rs"), None).as_deref(),
            Some("special")
        );
        assert_eq!(
            u.detect(Path::new(".bashrc"), None).as_deref(),
            Some("bash")
        );
        assert_eq!(u.detect(Path::new("noext"), None), None);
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
    fn compound_and_shebang_detection() {
        let d = Filetypes::default();
        assert_eq!(
            d.detect(Path::new("a.html.tera"), None).as_deref(),
            Some("tera")
        );
        assert_eq!(d.detect(Path::new("a.tera"), None).as_deref(), Some("tera"));
        assert_eq!(
            d.detect(Path::new("a.toml.tmpl"), None).as_deref(),
            Some("toml")
        );
        assert_eq!(
            d.detect(Path::new("a.sh.tmpl"), None).as_deref(),
            Some("bash")
        );
        assert_eq!(
            d.detect(Path::new("script"), Some("#!/usr/bin/env python3\n"))
                .as_deref(),
            Some("python")
        );
        assert_eq!(
            d.detect(Path::new("script"), Some("#!/bin/bash\n"))
                .as_deref(),
            Some("bash")
        );
        assert_eq!(
            d.detect(
                Path::new("script"),
                Some("#!/usr/bin/env -S node --trace\n")
            )
            .as_deref(),
            Some("javascript")
        );
        assert_eq!(
            d.detect(Path::new("script"), Some("#!/usr/bin/env python3.11"))
                .as_deref(),
            Some("python")
        );
        // Extension wins over the shebang.
        assert_eq!(
            d.detect(Path::new("x.rs"), Some("#!/usr/bin/env python"))
                .as_deref(),
            Some("rust")
        );
        assert_eq!(d.detect(Path::new("script"), Some("no shebang")), None);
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
