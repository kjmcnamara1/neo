//! Runtime loading of tree-sitter parsers from `parser/<lang>.so`.
//!
//! Loading a native library runs arbitrary code, exactly as in Neovim and
//! Helix. That is accepted: parsers come from the user's runtime path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use libloading::Library;
use tree_sitter::{LANGUAGE_VERSION, Language, MIN_COMPATIBLE_LANGUAGE_VERSION};
use tree_sitter_language::LanguageFn;

/// The outcome of loading a language.
#[derive(Clone, Debug)]
pub enum LangResult {
    Ready(Language),
    /// No `parser/<lang>.so` in any runtime-path directory.
    Missing,
    /// The parser exists but could not be used. The message is user-facing.
    Failed(String),
}

/// Loaded languages, cached per name until [`Languages::clear`].
#[derive(Default)]
pub struct Languages {
    cache: HashMap<String, LangResult>,
    /// Every library ever loaded. Never dropped, not even by `clear`: a
    /// `Language` (and every tree, query and parser built from it) points
    /// into the library's static data, and those can outlive any cache
    /// entry. Unloading the library would leave them dangling, so handles
    /// are kept for the process lifetime. Note that `dlopen` of a path that
    /// is already loaded returns the existing handle, so a parser rebuilt
    /// at the same path is only picked up after a server restart.
    libraries: Vec<Library>,
}

impl Languages {
    /// Load `lang` from the first runtime-path dir that has its parser.
    /// Results, including failures, are cached until [`Languages::clear`].
    ///
    /// The cache is keyed by language name only, not by `dirs`: callers
    /// must `clear()` whenever the runtime path changes.
    ///
    /// `lang` may come from buffer text (injections, fence info strings),
    /// so names failing [`valid_lang_name`] are rejected before any path
    /// is built from them.
    pub fn get(&mut self, dirs: &[PathBuf], lang: &str) -> LangResult {
        if !valid_lang_name(lang) {
            return LangResult::Failed(format!("treesitter: {lang}: invalid language name"));
        }
        if let Some(cached) = self.cache.get(lang) {
            return cached.clone();
        }
        let result = match find_parser(dirs, lang) {
            None => LangResult::Missing,
            Some(path) => match self.load(&path, lang) {
                Ok(language) => LangResult::Ready(language),
                Err(msg) => LangResult::Failed(format!("treesitter: {lang}: {msg}")),
            },
        };
        self.cache.insert(lang.to_string(), result.clone());
        result
    }

    /// Forget every cached result (`:reload-config`). Loaded libraries stay.
    pub fn clear(&mut self) {
        self.cache.clear();
    }

    fn load(&mut self, path: &Path, lang: &str) -> Result<Language, String> {
        // SAFETY: loading a library runs its initializers. Parsers on the
        // runtime path are trusted the way Neovim and Helix trust them
        // (see the module docs).
        let library = unsafe { Library::new(path) }.map_err(|e| e.to_string())?;
        let symbol = format!("tree_sitter_{}", lang.replace('-', "_"));
        // SAFETY: tree-sitter parsers export `tree_sitter_<lang>` with exactly
        // this signature: no arguments, returning a `const TSLanguage *`.
        let raw: unsafe extern "C" fn() -> *const () = unsafe {
            *library
                .get::<unsafe extern "C" fn() -> *const ()>(symbol.as_bytes())
                .map_err(|e| e.to_string())?
        };
        // SAFETY: `raw` is the parser's language function (see above). The
        // library it lives in is pushed to `self.libraries` below and never
        // unloaded, so the returned pointer stays valid for the process.
        let language = Language::new(unsafe { LanguageFn::from_raw(raw) });
        self.libraries.push(library);
        let abi = language.abi_version();
        if !(MIN_COMPATIBLE_LANGUAGE_VERSION..=LANGUAGE_VERSION).contains(&abi) {
            return Err(format!(
                "parser ABI {abi} unsupported (neo supports \
                 {MIN_COMPATIBLE_LANGUAGE_VERSION}-{LANGUAGE_VERSION})"
            ));
        }
        Ok(language)
    }
}

/// Whether `lang` is a safe language name: `^[A-Za-z0-9_-]+$`. Anything
/// else (`/`, `.`, empty) could escape `parser/` when joined into a path.
pub fn valid_lang_name(lang: &str) -> bool {
    !lang.is_empty()
        && lang
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// The first `dir/parser/<lang>.so` that exists, in runtime-path order.
/// `None` for names failing [`valid_lang_name`].
pub fn find_parser(dirs: &[PathBuf], lang: &str) -> Option<PathBuf> {
    if !valid_lang_name(lang) {
        return None;
    }
    dirs.iter()
        .map(|dir| dir.join("parser").join(format!("{lang}.so")))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fixture_runtime;

    #[test]
    fn loads_fixture_parser() {
        let Some(rt) = fixture_runtime() else { return };
        let mut langs = Languages::default();
        let LangResult::Ready(lang) = langs.get(&[rt], "neotest") else {
            panic!("neotest should load");
        };
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&lang).unwrap();
        let tree = parser.parse("(a \"b\") ; c", None).unwrap();
        assert_eq!(tree.root_node().kind(), "document");
        assert!(!tree.root_node().has_error());
    }

    #[test]
    fn missing_parser_is_missing() {
        let Some(rt) = fixture_runtime() else { return };
        let mut langs = Languages::default();
        assert!(matches!(langs.get(&[rt], "nope"), LangResult::Missing));
    }

    #[test]
    fn bad_library_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("parser")).unwrap();
        std::fs::write(dir.path().join("parser/bad.so"), b"not a library").unwrap();
        let mut langs = Languages::default();
        match langs.get(&[dir.path().to_path_buf()], "bad") {
            LangResult::Failed(msg) => assert!(msg.starts_with("treesitter: bad:"), "{msg}"),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn invalid_names_are_rejected_before_any_path_lookup() {
        let dir = tempfile::tempdir().unwrap();
        let parser = dir.path().join("parser");
        std::fs::create_dir_all(&parser).unwrap();
        // Files these names would reach if joined unchecked.
        std::fs::write(dir.path().join("x.so"), b"x").unwrap();
        std::fs::write(parser.join("a.b.so"), b"x").unwrap();
        let abs = dir.path().join("abs");
        std::fs::write(dir.path().join("abs.so"), b"x").unwrap();
        let abs = abs.to_str().unwrap().to_string();
        let dirs = [dir.path().to_path_buf()];
        let mut langs = Languages::default();
        for lang in ["../x", abs.as_str(), "a.b", ""] {
            assert!(!valid_lang_name(lang), "{lang}");
            assert_eq!(find_parser(&dirs, lang), None, "{lang}");
            match langs.get(&dirs, lang) {
                LangResult::Failed(msg) => {
                    assert_eq!(msg, format!("treesitter: {lang}: invalid language name"))
                }
                other => panic!("{lang}: expected Failed, got {other:?}"),
            }
        }
        for lang in ["rust", "c_sharp", "old-abi", "Go2"] {
            assert!(valid_lang_name(lang), "{lang}");
        }
    }

    #[test]
    fn unsupported_abi_fails() {
        // `cc` is known to work once the fixture has built.
        let Some(_) = fixture_runtime() else { return };
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("parser")).unwrap();
        // A fake language whose first field (`abi_version`) is 99.
        let c = dir.path().join("fake.c");
        std::fs::write(
            &c,
            "static const unsigned v[64] = {99};\n\
             const void *tree_sitter_old_abi(void) { return v; }\n",
        )
        .unwrap();
        let status = std::process::Command::new("cc")
            .args(["-shared", "-fPIC"])
            .arg(&c)
            .arg("-o")
            .arg(dir.path().join("parser/old-abi.so"))
            .status()
            .unwrap();
        assert!(status.success());
        let mut langs = Languages::default();
        match langs.get(&[dir.path().to_path_buf()], "old-abi") {
            LangResult::Failed(msg) => assert_eq!(
                msg,
                format!(
                    "treesitter: old-abi: parser ABI 99 unsupported (neo supports \
                     {MIN_COMPATIBLE_LANGUAGE_VERSION}-{LANGUAGE_VERSION})"
                )
            ),
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    #[test]
    fn results_are_cached_until_clear() {
        let Some(rt) = fixture_runtime() else { return };
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("parser")).unwrap();
        let so = dir.path().join("parser/neotest.so");
        std::fs::copy(rt.join("parser/neotest.so"), &so).unwrap();
        let dirs = [dir.path().to_path_buf()];
        let mut langs = Languages::default();
        assert!(matches!(langs.get(&dirs, "neotest"), LangResult::Ready(_)));
        std::fs::remove_file(&so).unwrap();
        assert!(matches!(langs.get(&dirs, "neotest"), LangResult::Ready(_)));
        langs.clear();
        assert!(matches!(langs.get(&dirs, "neotest"), LangResult::Missing));
    }

    #[test]
    fn find_parser_takes_first_dir_with_parser() {
        let Some(rt) = fixture_runtime() else { return };
        let empty = tempfile::tempdir().unwrap();
        let dirs = [empty.path().to_path_buf(), rt.clone()];
        assert_eq!(
            find_parser(&dirs, "neotest"),
            Some(rt.join("parser/neotest.so"))
        );
        assert_eq!(find_parser(&dirs, "nope"), None);
    }
}
