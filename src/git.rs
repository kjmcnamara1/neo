//! Git status for the explorer, from the `git` CLI. The server runs
//! `status` on a thread; the session only queues jobs and takes results.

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

/// The status of the work tree holding `dir`, with paths spelled from
/// `dir` (not git's resolved top level); empty outside a work tree.
pub fn status(dir: &Path) -> GitResult {
    let Ok(prefix) = git(dir, &["rev-parse", "--show-prefix"]) else {
        return Ok(HashMap::new());
    };
    let depth = Path::new(String::from_utf8_lossy(&prefix).trim_end())
        .components()
        .count();
    let top = dir.ancestors().nth(depth).unwrap_or(dir).to_path_buf();
    let out = git(
        &top,
        &["status", "--porcelain=v1", "-z", "--untracked-files=normal"],
    )?;
    Ok(parse_porcelain(&top, &out))
}

/// What `status` returns.
pub type GitResult = Result<HashMap<PathBuf, GitStatus>, String>;

/// A `status` to run for the session.
#[derive(Debug)]
pub struct GitJob {
    pub id: u64,
    pub dir: PathBuf,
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
    }
}
