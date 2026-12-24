//! Background finders: they walk a directory (honouring `.gitignore` as
//! ripgrep and fd do) and stream items into an item buffer. The server
//! runs each job on its own thread; the session only queues jobs and takes
//! their messages.

mod files;
mod grep;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::core::items::{Item, Span};

/// Which files a walk lists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WalkOpts {
    pub cwd: PathBuf,
    /// List dotfiles too.
    pub hidden: bool,
    /// List files `.gitignore`, `.ignore` and git's excludes would hide.
    pub ignored: bool,
    /// Glob patterns (`*` within a component, `**` across, patterns without
    /// `/` match any component): matching files and directories are skipped.
    pub exclude: Vec<String>,
    /// Show `icon filename  dir` instead of the relative path (files only).
    pub filename_first: bool,
    /// Draw that icon (the `nerd_font` option); else `filename  dir`.
    pub icons: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FinderSpec {
    Files(WalkOpts),
    Grep { walk: WalkOpts, pattern: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FinderId(pub u64);

#[derive(Debug)]
pub enum FinderMsg {
    Items(Vec<Item>),
    /// The finder ended; an error is shown to the user. `Ok(true)`: it
    /// stopped at a cap, so results are missing.
    Done(Result<bool, String>),
}

/// A finder for the server to run.
pub struct FinderJob {
    pub id: FinderId,
    pub spec: FinderSpec,
    pub cancel: Arc<AtomicBool>,
}

const BATCH_ITEMS: usize = 256;
const BATCH_TIME: Duration = Duration::from_millis(50);

/// Collects items and hands them to the sink in batches.
struct Batcher<'a> {
    items: Vec<Item>,
    since: Instant,
    sink: &'a mut (dyn FnMut(Vec<Item>) + Send),
}

impl Batcher<'_> {
    fn push(&mut self, item: Item) {
        self.items.push(item);
        if self.items.len() >= BATCH_ITEMS || self.since.elapsed() >= BATCH_TIME {
            self.flush();
        }
    }

    fn flush(&mut self) {
        if !self.items.is_empty() {
            (self.sink)(std::mem::take(&mut self.items));
        }
        self.since = Instant::now();
    }
}

/// Runs `spec`, sending items to `sink` in batches, until it ends or
/// `cancel` is set. `Ok(true)`: it stopped at a cap (grep's
/// `MAX_GREP_ITEMS`).
pub fn run(
    spec: &FinderSpec,
    cancel: &AtomicBool,
    sink: &mut (dyn FnMut(Vec<Item>) + Send),
) -> Result<bool, String> {
    let mut out = Batcher {
        items: Vec::new(),
        since: Instant::now(),
        sink,
    };
    let result = {
        // Walker threads hand over whole groups of items (a file's matches
        // stay together); the batcher stays on this thread's side of the lock.
        let out = std::sync::Mutex::new(&mut out);
        let emit = |items: Vec<Item>| {
            let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
            for i in items {
                out.push(i);
            }
        };
        match spec {
            FinderSpec::Files(walk) => files::run(walk, cancel, &emit).map(|()| false),
            FinderSpec::Grep { walk, pattern } => grep::run(walk, pattern, cancel, &emit),
        }
    };
    if !cancel.load(Ordering::Relaxed) {
        out.flush();
    }
    result
}

/// Matches `pat` against `text`: `?` one non-`/` char, `*` any run
/// within a component, `**` any run including `/`.
fn glob_match(pat: &str, text: &str) -> bool {
    let (p, t): (Vec<char>, Vec<char>) = (pat.chars().collect(), text.chars().collect());
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut star_cross, mut retry) = (usize::MAX, false, 0);
    while ti < t.len() {
        match p.get(pi) {
            Some('?') if t[ti] != '/' => {
                pi += 1;
                ti += 1;
            }
            Some('*') => {
                star = pi;
                star_cross = p.get(pi + 1) == Some(&'*');
                retry = ti;
                pi += if star_cross { 2 } else { 1 };
            }
            Some(c) if *c == t[ti] => {
                pi += 1;
                ti += 1;
            }
            _ if star != usize::MAX && (star_cross || t[retry] != '/') => {
                pi = star + usize::from(star_cross) + 1;
                retry += 1;
                ti = retry;
            }
            _ => return false,
        }
    }
    while p.get(pi) == Some(&'*') {
        pi += 1;
    }
    pi == p.len()
}

/// Whether `path` (any spelling) is excluded by one of `patterns`.
pub fn excluded(path: &Path, patterns: &[String]) -> bool {
    let text = path.to_string_lossy();
    for pat in patterns {
        let pat = pat.trim_end_matches('/');
        if pat.is_empty() {
            continue;
        }
        if !pat.contains('/') {
            let hit = path
                .components()
                .any(|c| glob_match(pat, &c.as_os_str().to_string_lossy()));
            if hit {
                return true;
            }
        } else if glob_match(pat, &text)
            || text
                .match_indices('/')
                .any(|(i, _)| glob_match(pat, &text[i + 1..]))
        {
            return true;
        }
    }
    false
}

/// A walker over `dir` honouring the hidden/ignored toggles.
fn builder(dir: &Path, hidden: bool, ignored: bool) -> ignore::WalkBuilder {
    let ignore = !ignored;
    let mut b = ignore::WalkBuilder::new(dir);
    b.hidden(!hidden)
        .ignore(ignore)
        .git_ignore(ignore)
        .git_global(ignore)
        .git_exclude(ignore)
        .parents(ignore)
        .require_git(false);
    b
}

/// One entry of a directory listing.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Listed {
    pub name: String,
    /// A directory, or a symlink to one.
    pub dir: bool,
    pub link: bool,
    /// A file someone may execute.
    pub exec: bool,
    /// Hidden by the ignore rules (only marked when `ignored` lists them).
    pub ignored: bool,
}

/// The entries directly inside `dir`, unsorted.
pub fn list_dir(
    dir: &Path,
    hidden: bool,
    ignored: bool,
    exclude: &[String],
) -> std::io::Result<Vec<Listed>> {
    std::fs::read_dir(dir)?;
    let names = |ignored: bool| {
        builder(dir, hidden, ignored)
            .max_depth(Some(1))
            .build()
            .filter_map(Result::ok)
            .filter(|e| e.depth() > 0)
    };
    let kept: std::collections::HashSet<std::ffi::OsString> = if ignored {
        names(false).map(|e| e.file_name().to_os_string()).collect()
    } else {
        Default::default()
    };
    Ok(names(ignored)
        .map(|entry| Listed {
            ignored: ignored && !kept.contains(entry.file_name()),
            ..list_entry(entry.path())
        })
        .filter(|l| !excluded(Path::new(&l.name), exclude))
        .collect())
}

/// What `path` is, as a listing shows it (never marked ignored).
pub fn list_entry(path: &Path) -> Listed {
    let meta = std::fs::metadata(path).ok();
    let dir = meta.as_ref().is_some_and(|m| m.is_dir());
    Listed {
        name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        dir,
        link: std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()),
        exec: !dir && meta.as_ref().is_some_and(executable),
        ignored: false,
    }
}

#[cfg(unix)]
fn executable(m: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    m.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn executable(_: &std::fs::Metadata) -> bool {
    false
}

/// Visits every file of a walk (non-directory entries, `.git/` excluded)
/// on the walker's threads, one per core, until `cancel` is set: `visitor`
/// makes each thread's visitor. Order is not stable.
fn walk<V: FnMut(PathBuf) + Send>(
    opts: &WalkOpts,
    cancel: &AtomicBool,
    visitor: impl Fn() -> V + Sync,
) {
    let exclude = opts.exclude.clone();
    let cwd = opts.cwd.clone();
    builder(&opts.cwd, opts.hidden, opts.ignored)
        .filter_entry(move |e| {
            e.depth() == 0
                || (e.file_name() != ".git"
                    && !excluded(e.path().strip_prefix(&cwd).unwrap_or(e.path()), &exclude))
        })
        .build_parallel()
        .run(|| {
            let mut visit = visitor();
            Box::new(move |entry| {
                if cancel.load(Ordering::Relaxed) {
                    return ignore::WalkState::Quit;
                }
                if let Ok(e) = entry
                    && e.file_type().is_some_and(|t| !t.is_dir())
                {
                    visit(e.into_path());
                }
                ignore::WalkState::Continue
            })
        });
}

/// `path` relative to `cwd` when inside it, as text.
fn relative(path: &Path, cwd: &Path) -> String {
    path.strip_prefix(cwd)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// A `PickerDir` span over the directory part of `rel` (through its last
/// `/`), if any.
fn dir_span(rel: &str) -> Option<Span> {
    rel.rfind('/').map(|i| Span {
        start: 0,
        end: i as u32 + 1,
        group: "PickerDir".to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::items::{ItemPos, Target};

    fn tree() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        std::fs::create_dir_all(r.join(".git")).unwrap();
        std::fs::create_dir_all(r.join("src")).unwrap();
        std::fs::write(r.join(".git/HEAD"), "ref").unwrap();
        std::fs::write(r.join(".gitignore"), "target/\n").unwrap();
        std::fs::create_dir_all(r.join("target")).unwrap();
        std::fs::write(r.join("target/out"), "needle").unwrap();
        std::fs::write(r.join(".hidden"), "needle").unwrap();
        std::fs::write(r.join("src/a.rs"), "x\n  needle here\nNeedle\n").unwrap();
        std::fs::write(r.join("b.txt"), "ä needle").unwrap();
        std::fs::write(r.join("bin"), b"needle\0\x01\x02").unwrap();
        t
    }

    fn opts(t: &tempfile::TempDir, hidden: bool, ignored: bool) -> WalkOpts {
        WalkOpts {
            cwd: t.path().to_path_buf(),
            hidden,
            ignored,
            exclude: Vec::new(),
            filename_first: false,
            icons: false,
        }
    }

    fn collect(spec: &FinderSpec) -> (Vec<Item>, Result<bool, String>) {
        let mut out = Vec::new();
        let r = run(spec, &AtomicBool::new(false), &mut |b| out.extend(b));
        (out, r)
    }

    fn texts(items: &[Item]) -> Vec<String> {
        let mut t: Vec<String> = items.iter().map(|i| i.text.clone()).collect();
        t.sort();
        t
    }

    #[test]
    fn files_honour_ignores_and_toggles() {
        let t = tree();
        let (items, r) = collect(&FinderSpec::Files(opts(&t, false, false)));
        r.unwrap();
        assert_eq!(texts(&items), ["b.txt", "bin", "src/a.rs"]);
        let a = items.iter().find(|i| i.text == "src/a.rs").unwrap();
        assert_eq!(a.spans[0].end, 4);
        assert_eq!(a.target, Some(Target::Path(t.path().join("src/a.rs"))));
        let (items, _) = collect(&FinderSpec::Files(opts(&t, true, true)));
        assert_eq!(
            texts(&items),
            [
                ".gitignore",
                ".hidden",
                "b.txt",
                "bin",
                "src/a.rs",
                "target/out"
            ]
        );
    }

    #[test]
    fn grep_finds_lines_with_positions() {
        let t = tree();
        let spec = FinderSpec::Grep {
            walk: opts(&t, false, false),
            pattern: "needle".into(),
        };
        let (items, r) = collect(&spec);
        r.unwrap();
        assert_eq!(
            texts(&items),
            [
                "b.txt:1:4: ä needle",
                "src/a.rs:2:3:   needle here",
                "src/a.rs:3:1: Needle"
            ]
        );
        let b = items.iter().find(|i| i.text.starts_with("b.txt")).unwrap();
        assert_eq!(b.pos, Some(ItemPos { row: 0, col: 3 }));
        assert_eq!(b.spans[0].group, "PickerPos");
        let (items, _) = collect(&FinderSpec::Grep {
            walk: opts(&t, false, false),
            pattern: "Needle".into(),
        });
        assert_eq!(texts(&items), ["src/a.rs:3:1: Needle"]);
    }

    #[test]
    fn grep_is_bounded() {
        let t = tempfile::tempdir().unwrap();
        // A 5 MB line is shown cut to 500 chars.
        let long = format!("needle{}\n", "é".repeat(2_500_000));
        std::fs::write(t.path().join("long.txt"), long).unwrap();
        let (items, r) = collect(&FinderSpec::Grep {
            walk: opts(&t, false, false),
            pattern: "needle".into(),
        });
        assert_eq!(r, Ok(false));
        assert_eq!(items.len(), 1);
        let line = items[0].text.split_once(": ").unwrap().1;
        assert_eq!(line.chars().count(), 501);
        assert!(line.starts_with("needleéé") && line.ends_with("é…"));
        // A walk stops at the cap.
        std::fs::remove_file(t.path().join("long.txt")).unwrap();
        std::fs::write(t.path().join("many.txt"), "x\n".repeat(200_000)).unwrap();
        let (items, r) = collect(&FinderSpec::Grep {
            walk: opts(&t, false, false),
            pattern: "x".into(),
        });
        assert_eq!(r, Ok(true), "the cap is reported");
        assert_eq!(items.len(), grep::MAX_GREP_ITEMS);
    }

    #[test]
    fn grep_rejects_a_bad_pattern() {
        let t = tree();
        let (_, r) = collect(&FinderSpec::Grep {
            walk: opts(&t, false, false),
            pattern: "(".into(),
        });
        let e = r.unwrap_err();
        assert!(e.starts_with("grep: ") && !e.contains('\n'), "{e}");
    }

    #[test]
    fn list_dir_lists_one_level_with_toggles() {
        let t = tree();
        let sorted = |v: Vec<Listed>| {
            let mut v: Vec<(String, bool)> = v.into_iter().map(|l| (l.name, l.dir)).collect();
            v.sort();
            v
        };
        let got = sorted(list_dir(t.path(), false, false, &[]).unwrap());
        assert_eq!(
            got,
            [
                ("b.txt".to_string(), false),
                ("bin".to_string(), false),
                ("src".to_string(), true)
            ]
        );
        let got = sorted(list_dir(t.path(), true, true, &[]).unwrap());
        let names: Vec<&str> = got.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                ".git",
                ".gitignore",
                ".hidden",
                "b.txt",
                "bin",
                "src",
                "target"
            ]
        );
        // A subdirectory still honours the parent's `.gitignore`.
        std::fs::write(t.path().join("src/.gitignore"), "gen.rs\n").unwrap();
        std::fs::write(t.path().join("src/gen.rs"), "").unwrap();
        let got = sorted(list_dir(&t.path().join("src"), false, false, &[]).unwrap());
        assert_eq!(got, [("a.rs".to_string(), false)]);
        assert!(list_dir(&t.path().join("nope"), false, false, &[]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn list_dir_marks_links_execs_and_ignored() {
        use std::os::unix::fs::PermissionsExt;
        let t = tree();
        let r = t.path();
        std::fs::set_permissions(r.join("bin"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(r.join("src"), r.join("ln")).unwrap();
        let get = |ignored: bool| {
            let mut v = list_dir(r, false, ignored, &[]).unwrap();
            v.sort();
            v
        };
        let all = get(true);
        let find = |n: &str| all.iter().find(|l| l.name == n).unwrap().clone();
        assert!(find("bin").exec && !find("b.txt").exec);
        assert!(!find("src").exec, "directories aren't executables");
        let ln = find("ln");
        assert!(ln.link && ln.dir);
        assert!(find("target").ignored && !find("src").ignored);
        assert!(get(false).iter().all(|l| !l.ignored && l.name != "target"));
    }

    #[test]
    fn exclude_globs_skip_components_and_paths() {
        let pats = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(excluded(Path::new("a/.jj"), &pats(&[".jj"])));
        assert!(excluded(
            Path::new(".pytest_cache/x"),
            &pats(&[".pytest_cache"])
        ));
        assert!(excluded(Path::new("a/b.log"), &pats(&["*.log"])));
        assert!(!excluded(Path::new("a/b.logx"), &pats(&["*.log"])));
        assert!(excluded(Path::new("src/gen.rs"), &pats(&["src/gen*"])));
        assert!(excluded(Path::new("x/src/gen.rs"), &pats(&["src/*.rs"])));
        assert!(!excluded(Path::new("src/sub/gen.rs"), &pats(&["src/*.rs"])));
        assert!(excluded(Path::new("deep/a/b/c.txt"), &pats(&["a/**c.txt"])));
        assert!(!excluded(Path::new("a/b"), &pats(&[])));
        let t = tree();
        std::fs::create_dir_all(t.path().join(".jj")).unwrap();
        std::fs::write(t.path().join(".jj/HEAD"), "x").unwrap();
        let (items, r) = collect(&FinderSpec::Files(WalkOpts {
            hidden: true,
            ignored: true,
            exclude: pats(&[".jj"]),
            ..opts(&t, true, true)
        }));
        r.unwrap();
        assert!(texts(&items).iter().all(|i| !i.starts_with(".jj")));
        let names: Vec<String> = list_dir(t.path(), true, true, &pats(&[".jj", "b.txt"]))
            .unwrap()
            .into_iter()
            .map(|l| l.name)
            .collect();
        assert!(!names.contains(&".jj".to_string()) && !names.contains(&"b.txt".to_string()));
    }

    #[test]
    fn a_cancelled_finder_sends_nothing() {
        let t = tree();
        let mut out = Vec::new();
        run(
            &FinderSpec::Files(opts(&t, false, false)),
            &AtomicBool::new(true),
            &mut |b| out.extend(b),
        )
        .unwrap();
        assert!(out.is_empty());
    }
}
