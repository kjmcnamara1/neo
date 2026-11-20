//! Query file resolution with nvim's rules (`; extends`, `; inherits:`).
//! Produces query text only; compiling is separate.

use std::path::{Path, PathBuf};

use super::language::valid_lang_name;

/// Resolved query text and where each piece came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuerySource {
    pub text: String,
    /// `(first line in text (0-based), file)`, ascending by line.
    pub segments: Vec<(usize, PathBuf)>,
}

#[derive(Default)]
struct Modelines {
    extends: bool,
    inherits: Vec<(String, bool)>,
}

/// The leading `;` lines. Others stop the scan.
fn modelines(text: &str) -> Modelines {
    let mut m = Modelines::default();
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix(';') else {
            break;
        };
        let rest = rest.trim_start_matches(';').trim();
        if rest == "extends" {
            m.extends = true;
        } else if let Some(list) = rest.strip_prefix("inherits:") {
            for item in list.split(',') {
                let item = item.trim();
                if item.is_empty() {
                    continue;
                }
                match item.strip_prefix('(').and_then(|i| i.strip_suffix(')')) {
                    Some(inner) => m.inherits.push((inner.trim().to_string(), true)),
                    None => m.inherits.push((item.to_string(), false)),
                }
            }
        }
    }
    m
}

/// Resolves `queries/<lang>/<kind>.scm` across `dirs`. `Ok(None)` when no
/// file exists, or `lang` isn't a valid name.
pub fn resolve_query(
    dirs: &[PathBuf],
    lang: &str,
    kind: &str,
) -> Result<Option<QuerySource>, String> {
    resolve(dirs, lang, kind, false, &mut vec![lang.to_string()])
}

fn resolve(
    dirs: &[PathBuf],
    lang: &str,
    kind: &str,
    inherited: bool,
    stack: &mut Vec<String>,
) -> Result<Option<QuerySource>, String> {
    if !valid_lang_name(lang) {
        return Ok(None);
    }
    let rel = Path::new("queries").join(lang).join(format!("{kind}.scm"));
    let mut base: Option<(PathBuf, String)> = None;
    let mut extending: Vec<(PathBuf, String)> = Vec::new();
    for dir in dirs {
        let path = dir.join(&rel);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                return Err(format!("query: {lang}/{kind}: {}: {e}", path.display()));
            }
        };
        if modelines(&text).extends {
            extending.push((path, text));
        } else if base.is_none() {
            base = Some((path, text));
        }
    }
    // nvim: with no base file, extending files stand alone.
    let files: Vec<(PathBuf, String)> = base.into_iter().chain(extending).collect();
    if files.is_empty() {
        return Ok(None);
    }
    let mut out = QuerySource {
        text: String::new(),
        segments: Vec::new(),
    };
    let push = |out: &mut QuerySource, piece: QuerySource| {
        let offset = out.text.lines().count();
        out.segments
            .extend(piece.segments.into_iter().map(|(l, p)| (l + offset, p)));
        out.text.push_str(&piece.text);
        if !out.text.ends_with('\n') {
            out.text.push('\n');
        }
    };
    // Inherited queries first, in file order, then the files themselves.
    let mut inherit_names: Vec<String> = Vec::new();
    for (_, text) in &files {
        for (name, optional) in modelines(text).inherits {
            if (optional && !inherited) || inherit_names.contains(&name) {
                continue;
            }
            inherit_names.push(name);
        }
    }
    for name in inherit_names {
        if !valid_lang_name(&name) {
            return Err(format!(
                "query: {lang}/{kind}: invalid inherited language name \"{name}\""
            ));
        }
        if stack.contains(&name) {
            let mut chain = stack.clone();
            chain.push(name);
            return Err(format!(
                "query: {}/{kind}: inherits cycle: {}",
                stack[0],
                chain.join(" -> ")
            ));
        }
        stack.push(name.clone());
        let sub = resolve(dirs, &name, kind, true, stack)?;
        stack.pop();
        if let Some(sub) = sub {
            push(&mut out, sub);
        }
    }
    // The base, then each `extends` file in dir order.
    for (path, text) in files {
        push(
            &mut out,
            QuerySource {
                text,
                segments: vec![(0, path)],
            },
        );
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dirs(files: &[(usize, &str, &str, &str)]) -> (tempfile::TempDir, Vec<PathBuf>) {
        let tmp = tempfile::tempdir().unwrap();
        let ds: Vec<PathBuf> = (0..2).map(|i| tmp.path().join(format!("d{i}"))).collect();
        for (d, lang, kind, text) in files {
            let dir = ds[*d].join("queries").join(lang);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{kind}.scm")), text).unwrap();
        }
        (tmp, ds)
    }

    fn text(ds: &[PathBuf], lang: &str) -> String {
        resolve_query(ds, lang, "highlights").unwrap().unwrap().text
    }

    #[test]
    fn user_file_without_extends_replaces() {
        let (_t, d) = dirs(&[
            (0, "x", "highlights", "(a) @A"),
            (1, "x", "highlights", "(b) @B"),
        ]);
        assert_eq!(text(&d, "x").trim(), "(a) @A");
    }

    #[test]
    fn extends_appends_in_order() {
        let (_t, d) = dirs(&[
            (0, "x", "highlights", "; extends\n(a) @A"),
            (1, "x", "highlights", "(b) @B"),
        ]);
        let t = text(&d, "x");
        assert!(t.find("(b) @B").unwrap() < t.find("(a) @A").unwrap(), "{t}");
    }

    #[test]
    fn inherits_prepends() {
        let (_t, d) = dirs(&[
            (0, "x", "highlights", "; inherits: y\n(x) @X"),
            (0, "y", "highlights", "(y) @Y"),
        ]);
        let t = text(&d, "x");
        assert!(t.find("(y) @Y").unwrap() < t.find("(x) @X").unwrap(), "{t}");
    }

    #[test]
    fn optional_inherit_only_when_inherited() {
        let (_t, d) = dirs(&[
            (0, "x", "highlights", "; inherits: (y)\n(x) @X"),
            (0, "y", "highlights", "(y) @Y"),
            (0, "z", "highlights", "; inherits: x\n(z) @Z"),
        ]);
        assert!(!text(&d, "x").contains("(y) @Y"));
        assert!(text(&d, "z").contains("(y) @Y"));
    }

    #[test]
    fn inherits_cycle_errors() {
        let (_t, d) = dirs(&[
            (0, "a", "highlights", "; inherits: b\n(a) @A"),
            (0, "b", "highlights", "; inherits: a\n(b) @B"),
        ]);
        assert_eq!(
            resolve_query(&d, "a", "highlights").unwrap_err(),
            "query: a/highlights: inherits cycle: a -> b -> a"
        );
    }

    #[test]
    fn segments_map_lines() {
        let (_t, d) = dirs(&[
            (0, "x", "highlights", "; extends\n(a) @A\n"),
            (1, "x", "highlights", "(b) @B\n(c) @C\n"),
        ]);
        let q = resolve_query(&d, "x", "highlights").unwrap().unwrap();
        assert_eq!(q.segments.len(), 2);
        assert_eq!(q.segments[0], (0, d[1].join("queries/x/highlights.scm")));
        assert_eq!(q.segments[1], (2, d[0].join("queries/x/highlights.scm")));
        assert_eq!(q.text.lines().nth(2), Some("; extends"));
    }

    #[test]
    fn modelines_after_extends_and_double_semicolon() {
        let (_t, d) = dirs(&[
            (0, "x", "highlights", ";; extends\n;; inherits: y\n(x) @X"),
            (0, "y", "highlights", "(y) @Y"),
        ]);
        let t = text(&d, "x");
        assert!(t.contains("(y) @Y"), "{t}");
        // only leading `;` lines count
        let (_t, d) = dirs(&[
            (0, "x", "highlights", "(x) @X\n; inherits: y"),
            (0, "y", "highlights", "(y) @Y"),
        ]);
        assert!(!text(&d, "x").contains("(y) @Y"));
    }

    #[test]
    fn bad_names_and_missing() {
        let (_t, d) = dirs(&[(0, "x", "highlights", "; inherits: ../evil\n(x) @X")]);
        assert_eq!(resolve_query(&d, "../x", "highlights"), Ok(None));
        assert_eq!(resolve_query(&d, "nope", "highlights"), Ok(None));
        let e = resolve_query(&d, "x", "highlights").unwrap_err();
        assert!(e.contains("../evil"), "{e}");
    }

    #[test]
    fn unreadable_file_errors_with_path() {
        let (_t, d) = dirs(&[(0, "x", "highlights", "(x) @X")]);
        let f = d[0].join("queries/x/highlights.scm");
        std::fs::write(&f, [0xff, 0xfe]).unwrap();
        let e = resolve_query(&d, "x", "highlights").unwrap_err();
        assert!(e.contains(&f.display().to_string()), "{e}");
        std::fs::remove_file(&f).unwrap();
        std::fs::create_dir(&f).unwrap();
        let e = resolve_query(&d, "x", "highlights").unwrap_err();
        assert!(e.contains(&f.display().to_string()), "{e}");
    }

    #[test]
    fn diamond_inheritance_is_not_a_cycle() {
        let (_t, d) = dirs(&[
            (0, "x", "highlights", "; inherits: y,z\n(x) @X"),
            (0, "y", "highlights", "; inherits: w\n(y) @Y"),
            (0, "z", "highlights", "; inherits: w\n(z) @Z"),
            (0, "w", "highlights", "(w) @W"),
        ]);
        let t = text(&d, "x");
        assert_eq!(t.matches("(w) @W").count(), 2, "{t}");
    }
}
