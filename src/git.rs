//! Git status for the explorer and the statusline, from the `git` CLI. The
//! server runs jobs on a thread; the session only queues them and takes
//! results.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A path's git status, most important first (a directory shows its most
/// important descendant's).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GitStatus {
    Unmerged,
    Deleted,
    Modified,
    Renamed,
    Added,
    Staged,
    Untracked,
}

impl GitStatus {
    /// snacks.explorer's icon for the status.
    pub fn icon(self) -> char {
        match self {
            GitStatus::Unmerged => '\u{e727}',
            GitStatus::Deleted => '\u{f458}',
            GitStatus::Modified => '○',
            GitStatus::Renamed => '\u{f45a}',
            GitStatus::Added => '\u{f457}',
            GitStatus::Staged => '●',
            GitStatus::Untracked => '?',
        }
    }

    pub fn group(self) -> &'static str {
        match self {
            GitStatus::Unmerged => "ExplorerGitUnmerged",
            GitStatus::Deleted => "ExplorerGitDeleted",
            GitStatus::Modified => "ExplorerGitModified",
            GitStatus::Renamed => "ExplorerGitRenamed",
            GitStatus::Added => "ExplorerGitAdded",
            GitStatus::Staged => "ExplorerGitStaged",
            GitStatus::Untracked => "ExplorerGitUntracked",
        }
    }
}

/// The status of one `XY` code of `git status --porcelain`.
fn of_code(x: u8, y: u8) -> Option<GitStatus> {
    use GitStatus::*;
    Some(match (x, y) {
        (b'?', b'?') => Untracked,
        (b'!', b'!') => return None,
        (b'U', _) | (_, b'U') | (b'A', b'A') | (b'D', b'D') => Unmerged,
        (_, b'M' | b'T') => Modified,
        (_, b'D') | (b'D', _) => Deleted,
        (b'R' | b'C', _) => Renamed,
        (b'A', _) => Added,
        (b'M' | b'T', _) => Staged,
        _ => return None,
    })
}

/// Parses `git status --porcelain=v1 -z` run in the work tree `top`:
/// absolute paths (an untracked directory without its `/`) to status.
pub fn parse_porcelain(top: &Path, out: &[u8]) -> HashMap<PathBuf, GitStatus> {
    let mut map = HashMap::new();
    let mut fields = out.split(|b| *b == 0);
    while let Some(f) = fields.next() {
        if f.len() < 4 {
            continue;
        }
        let (x, y) = (f[0], f[1]);
        if matches!(x, b'R' | b'C') {
            // The source path follows as its own field.
            fields.next();
        }
        let rel = String::from_utf8_lossy(&f[3..]);
        let rel = rel.trim_end_matches('/');
        if let Some(st) = of_code(x, y) {
            map.insert(top.join(rel), st);
        }
    }
    map
}

fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

/// The top level of the work tree holding `dir`, spelled from `dir` (not
/// git's resolved path); `None` outside a work tree.
fn top(dir: &Path) -> Option<PathBuf> {
    let prefix = git(dir, &["rev-parse", "--show-prefix"]).ok()?;
    let depth = Path::new(String::from_utf8_lossy(&prefix).trim_end())
        .components()
        .count();
    Some(dir.ancestors().nth(depth).unwrap_or(dir).to_path_buf())
}

/// The status of the work tree holding `dir`, with paths spelled from
/// `dir` (not git's resolved top level); empty outside a work tree.
pub fn status(dir: &Path) -> GitResult {
    let Some(top) = top(dir) else {
        return Ok(HashMap::new());
    };
    let out = git(
        &top,
        &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
    )?;
    Ok(parse_porcelain(&top, &out))
}

/// A work tree's branch and changes, for the statusline.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RepoInfo {
    /// The branch, or the short commit when detached.
    pub branch: String,
    pub ahead: u32,
    pub behind: u32,
    /// Files with staged, unstaged, untracked and conflicted changes.
    pub staged: u32,
    pub modified: u32,
    pub untracked: u32,
    pub conflicts: u32,
    /// Lines added and deleted against `HEAD`, by absolute path.
    pub diff: HashMap<PathBuf, (u32, u32)>,
}

/// The work tree holding `dir`; `None` outside one.
pub fn repo(dir: &Path) -> Result<Option<RepoInfo>, String> {
    let Some(top) = top(dir) else {
        return Ok(None);
    };
    let out = git(&top, &["status", "--porcelain=v2", "--branch", "-z"])?;
    let mut info = parse_status_v2(&out);
    // Fails before the first commit: no diff to show.
    if let Ok(out) = git(&top, &["diff", "--numstat", "-z", "HEAD"]) {
        info.diff = parse_numstat(&top, &out);
    }
    Ok(Some(info))
}

/// Parses `git status --porcelain=v2 --branch -z`.
fn parse_status_v2(out: &[u8]) -> RepoInfo {
    let mut info = RepoInfo::default();
    let mut oid = "";
    let mut fields = out
        .split(|b| *b == 0)
        .map(|f| std::str::from_utf8(f).unwrap_or(""));
    while let Some(f) = fields.next() {
        let mut words = f.split(' ');
        match words.next() {
            Some("#") => match (words.next(), words.next()) {
                (Some("branch.oid"), Some(o)) => oid = o,
                (Some("branch.head"), Some(h)) => info.branch = h.to_string(),
                (Some("branch.ab"), Some(a)) => {
                    info.ahead = a.trim_start_matches('+').parse().unwrap_or(0);
                    let b = words.next().unwrap_or("");
                    info.behind = b.trim_start_matches('-').parse().unwrap_or(0);
                }
                _ => {}
            },
            Some(kind @ ("1" | "2")) => {
                let xy = words.next().unwrap_or("..").as_bytes();
                info.staged += u32::from(xy.first() != Some(&b'.'));
                info.modified += u32::from(xy.get(1) != Some(&b'.'));
                if kind == "2" {
                    // The original path follows as its own field.
                    fields.next();
                }
            }
            Some("u") => info.conflicts += 1,
            Some("?") => info.untracked += 1,
            _ => {}
        }
    }
    if info.branch == "(detached)" {
        info.branch = oid.chars().take(7).collect();
    }
    info
}

/// Parses `git diff --numstat -z` run in `top`; binary files are left out.
fn parse_numstat(top: &Path, out: &[u8]) -> HashMap<PathBuf, (u32, u32)> {
    let mut map = HashMap::new();
    let mut fields = out.split(|b| *b == 0);
    while let Some(f) = fields.next() {
        let f = String::from_utf8_lossy(f);
        let mut parts = f.splitn(3, '\t');
        let (Some(a), Some(d), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        // A rename has an empty path, then its source and destination.
        let path = if path.is_empty() {
            fields.next();
            String::from_utf8_lossy(fields.next().unwrap_or_default()).into_owned()
        } else {
            path.to_string()
        };
        if let (Ok(a), Ok(d)) = (a.parse(), d.parse()) {
            map.insert(top.join(path), (a, d));
        }
    }
    map
}

/// What `status` returns.
pub type GitResult = Result<HashMap<PathBuf, GitStatus>, String>;

/// What a [`GitJob`] asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitQuery {
    /// Per-path status, for an explorer.
    Status,
    /// [`RepoInfo`], for a space's statusline.
    Repo,
}

/// What a [`GitJob`] found.
#[derive(Debug, PartialEq)]
pub enum GitReply {
    Status(GitResult),
    Repo(Result<Option<RepoInfo>, String>),
}

/// A git query to run for the session.
#[derive(Debug)]
pub struct GitJob {
    pub id: u64,
    pub dir: PathBuf,
    pub query: GitQuery,
}

impl GitJob {
    pub fn run(&self) -> GitReply {
        match self.query {
            GitQuery::Status => GitReply::Status(status(&self.dir)),
            GitQuery::Repo => GitReply::Repo(repo(&self.dir)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GitStatus::*;

    #[test]
    fn parses_codes_renames_and_untracked_dirs() {
        let out = b" M a.rs\0A  b.rs\0?? d/\0R  new.rs\0old.rs\0UU c.rs\0MM e.rs\0 D f.rs\0M  g.rs\0!! ig\0";
        let m = parse_porcelain(Path::new("/t"), out);
        let get = |p: &str| m.get(Path::new(p)).copied();
        assert_eq!(get("/t/a.rs"), Some(Modified));
        assert_eq!(get("/t/b.rs"), Some(Added));
        assert_eq!(get("/t/d"), Some(Untracked));
        assert_eq!(get("/t/new.rs"), Some(Renamed));
        assert_eq!(get("/t/old.rs"), None);
        assert_eq!(get("/t/c.rs"), Some(Unmerged));
        assert_eq!(get("/t/e.rs"), Some(Modified));
        assert_eq!(get("/t/f.rs"), Some(Deleted));
        assert_eq!(get("/t/g.rs"), Some(Staged));
        assert_eq!(get("/t/ig"), None);
        assert!(Unmerged < Modified && Modified < Untracked);
    }

    #[test]
    fn parses_status_v2_and_numstat() {
        let out = b"# branch.oid 0123456789abcdef\0# branch.head main\0# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 a a a.rs\0\
1 M. N... 100644 100644 100644 a a b.rs\0\
1 MM N... 100644 100644 100644 a a c.rs\0\
2 R. N... 100644 100644 100644 a a R100 new.rs\0old.rs\0\
u UU N... 100644 100644 100644 100644 a a a d.rs\0? e.rs\0";
        let i = parse_status_v2(out);
        assert_eq!(i.branch, "main");
        assert_eq!((i.ahead, i.behind), (2, 1));
        assert_eq!(
            (i.staged, i.modified, i.untracked, i.conflicts),
            (3, 2, 1, 1)
        );
        let d = parse_status_v2(b"# branch.oid 0123456789abcdef\0# branch.head (detached)\0");
        assert_eq!(d.branch, "0123456");

        let m = parse_numstat(Path::new("/t"), b"3\t1\ta.rs\0-\t-\tbin\0" as &[u8]);
        assert_eq!(m.get(Path::new("/t/a.rs")), Some(&(3, 1)));
        assert_eq!(m.get(Path::new("/t/bin")), None);
        let m = parse_numstat(Path::new("/t"), b"1\t0\t\0old.rs\0new.rs\0" as &[u8]);
        assert_eq!(m.get(Path::new("/t/new.rs")), Some(&(1, 0)));
    }

    fn has_git() -> bool {
        let ok = Command::new("git").arg("--version").output().is_ok();
        if !ok {
            eprintln!("note: git not found; skipping");
        }
        ok
    }

    #[test]
    fn status_of_a_work_tree_and_of_a_plain_dir() {
        if !has_git() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let plain = t.path().join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(status(&plain), Ok(HashMap::new()));
        let r = t.path().join("repo");
        std::fs::create_dir_all(r.join("sub")).unwrap();
        let run = |args: &[&str]| {
            let ok = Command::new("git")
                .arg("-C")
                .arg(&r)
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "{args:?}");
        };
        run(&["init", "-q"]);
        std::fs::write(r.join("a"), "1").unwrap();
        run(&["add", "a"]);
        run(&["commit", "-qm", "x"]);
        std::fs::write(r.join("a"), "2").unwrap();
        std::fs::write(r.join("sub/n"), "").unwrap();
        let m = status(&r.join("sub")).unwrap();
        let get = |p: &str| m.get(&r.join(p)).copied();
        assert_eq!(get("a"), Some(Modified));
        assert_eq!(get("sub"), Some(Untracked));
        let info = repo(&r.join("sub")).unwrap().unwrap();
        assert_eq!((info.modified, info.untracked), (1, 1));
        assert_eq!(info.diff.get(&r.join("a")), Some(&(1, 1)));
        assert_eq!(repo(&plain), Ok(None));
    }
}
