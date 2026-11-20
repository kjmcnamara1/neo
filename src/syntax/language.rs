//! Runtime loading of tree-sitter parsers from `parser/<lang>.so`.
//!
//! Loading a native library runs arbitrary code, exactly as in Neovim and
//! Helix. That is accepted: parsers come from the user's runtime path.

use std::collections::HashMap;
use std::fs::File;
use std::os::unix::fs::MetadataExt;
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
    /// are kept for the process lifetime.
    libraries: Vec<Library>,
    /// The file each parser path held when it was last loaded. `dlopen`
    /// matches an already-loaded library by path name, so a parser
    /// reinstalled at the same path would hand back the stale library;
    /// a changed file is loaded from a unique copy instead.
    loaded: HashMap<PathBuf, FileId>,
    /// Where those copies go (`<cache>/parsers`). Unset: a changed parser
    /// is only picked up after a restart.
    copy_dir: Option<PathBuf>,
    copies: u64,
}

/// What identifies one version of a file at a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileId {
    dev: u64,
    ino: u64,
    len: u64,
    mtime: (i64, i64),
}

fn file_id(path: &Path) -> Option<FileId> {
    let m = std::fs::metadata(path).ok()?;
    Some(FileId {
        dev: m.dev(),
        ino: m.ino(),
        len: m.len(),
        mtime: (m.mtime(), m.mtime_nsec()),
    })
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

    /// Whether `lang` has a cached result.
    pub fn is_cached(&self, lang: &str) -> bool {
        self.cache.contains_key(lang)
    }

    /// Forget `lang`'s cached result (after it is installed).
    pub fn forget(&mut self, lang: &str) {
        self.cache.remove(lang);
    }

    /// Where a parser whose file changed since it was loaded is copied to
    /// before loading (see `loaded`).
    pub fn set_copy_dir(&mut self, dir: PathBuf) {
        self.copy_dir = Some(dir);
    }

    fn load(&mut self, path: &Path, lang: &str) -> Result<Language, String> {
        let id = file_id(path);
        let changed = matches!(
            (self.loaded.get(path), id),
            (Some(prev), Some(now)) if *prev != now
        );
        let copy = match (&self.copy_dir, changed) {
            (Some(dir), true) => {
                self.copies += 1;
                Some(copy_parser(path, dir, lang, self.copies)?)
            }
            _ => None,
        };
        // SAFETY: loading a library runs its initializers. Parsers on the
        // runtime path are trusted the way Neovim and Helix trust them
        // (see the module docs).
        let library = unsafe { Library::new(copy.as_deref().unwrap_or(path)) };
        if let Some(copy) = &copy {
            // The mapping outlives the name; nothing piles up in the dir.
            let _ = std::fs::remove_file(copy);
        }
        let library = library.map_err(|e| e.to_string())?;
        if let Some(id) = id {
            self.loaded.insert(path.to_path_buf(), id);
        }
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

/// Copies `path` to a new `dir/<lang>-<pid>-<n>.so`, so `dlopen` sees a
/// name it hasn't loaded. `create_new` never follows or reuses a file.
fn copy_parser(path: &Path, dir: &Path, lang: &str, n: u64) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let to = dir.join(format!("{lang}-{}-{n}.so", std::process::id()));
    let fail = |e: std::io::Error| format!("copy to {}: {e}", to.display());
    let mut from = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = File::options()
        .write(true)
        .create_new(true)
        .open(&to)
        .map_err(fail)?;
    if let Err(e) = std::io::copy(&mut from, &mut out) {
        let _ = std::fs::remove_file(&to);
        return Err(fail(e));
    }
    Ok(to)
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

    /// Builds a fake `tree_sitter_neotest` whose `abi_version` is 99.
    fn fake_neotest(out: &Path) {
        let c = out.with_extension("c");
        std::fs::write(
            &c,
            "static const unsigned v[64] = {99};\n\
             const void *tree_sitter_neotest(void) { return v; }\n",
        )
        .unwrap();
        let status = std::process::Command::new("cc")
            .args(["-shared", "-fPIC"])
            .arg(&c)
            .arg("-o")
            .arg(out)
            .status()
            .unwrap();
        assert!(status.success());
    }

    /// `dlopen` hands back an already-loaded library by path name, so a
    /// parser reinstalled at the same path (a new file renamed over the
    /// old, as the installer does) must load from a fresh path after
    /// `clear`.
    #[test]
    fn reinstalled_parser_at_same_path_loads_new_library() {
        let Some(rt) = fixture_runtime() else { return };
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("rt");
        std::fs::create_dir_all(dir.join("parser")).unwrap();
        let so = dir.join("parser/neotest.so");
        std::fs::copy(rt.join("parser/neotest.so"), &so).unwrap();
        let dirs = [dir.clone()];
        let copies = tmp.path().join("copies");
        let mut langs = Languages::default();
        langs.set_copy_dir(copies.clone());
        assert!(matches!(langs.get(&dirs, "neotest"), LangResult::Ready(_)));

        let fake = tmp.path().join("fake.so");
        fake_neotest(&fake);
        std::fs::rename(&fake, &so).unwrap();
        langs.clear();
        match langs.get(&dirs, "neotest") {
            LangResult::Failed(msg) => assert!(msg.contains("ABI 99"), "{msg}"),
            other => panic!("stale library after reinstall: {other:?}"),
        }

        // And back: a second reinstall at the same path.
        let real = tmp.path().join("real.so");
        std::fs::copy(rt.join("parser/neotest.so"), &real).unwrap();
        std::fs::rename(&real, &so).unwrap();
        langs.clear();
        assert!(matches!(langs.get(&dirs, "neotest"), LangResult::Ready(_)));
        // Copies are unlinked once loaded.
        let left = std::fs::read_dir(&copies).map_or(0, |d| d.count());
        assert_eq!(left, 0);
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
