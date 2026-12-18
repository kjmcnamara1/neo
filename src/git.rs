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

/// Runs `git -C dir args`. A repo's own config must not run commands:
/// `core.fsmonitor` is off here, and diffs pass `--no-ext-diff --no-textconv`.
fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let out = Command::new("git")
        .args(["-c", "core.fsmonitor=false", "-C"])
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
    if let Ok(out) = git(
        &top,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--numstat",
            "-z",
            "HEAD",
        ],
    ) {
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

/// One change group between two line sets (gitsigns-style hunk, no context).
/// Starts are 0-based line indices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hunk {
    pub old_start: usize,
    pub old_count: usize,
    pub new_start: usize,
    pub new_count: usize,
    pub removed: Vec<String>,
    pub added: Vec<String>,
}

impl Hunk {
    /// Whether the new-side `row` belongs to this hunk (a deletion hunk
    /// covers the row it deletes before).
    pub fn covers(&self, row: usize) -> bool {
        if self.new_count > 0 {
            row >= self.new_start && row < self.new_start + self.new_count
        } else {
            row == self.new_start
        }
    }
}

/// `text` as lines without their breaks (a trailing break makes no empty
/// last line).
pub fn lines_of(text: &str) -> Vec<String> {
    text.lines().map(str::to_string).collect()
}

/// The hunks turning `old` into `new`: common prefix/suffix trimmed, then
/// an LCS over the middle (capped: a very different huge middle is one
/// hunk for the whole middle).
pub fn diff_hunks(old: &[String], new: &[String]) -> Vec<Hunk> {
    let mut lo = 0;
    while lo < old.len() && lo < new.len() && old[lo] == new[lo] {
        lo += 1;
    }
    let mut hi_old = old.len();
    let mut hi_new = new.len();
    while hi_old > lo && hi_new > lo && old[hi_old - 1] == new[hi_new - 1] {
        hi_old -= 1;
        hi_new -= 1;
    }
    let (mo, mn) = (&old[lo..hi_old], &new[lo..hi_new]);
    if mo.is_empty() && mn.is_empty() {
        return Vec::new();
    }
    let whole = |hunks: &mut Vec<Hunk>| {
        hunks.push(Hunk {
            old_start: lo,
            old_count: mo.len(),
            new_start: lo,
            new_count: mn.len(),
            removed: mo.to_vec(),
            added: mn.to_vec(),
        });
    };
    if mo.len().saturating_mul(mn.len()) > 4_000_000 {
        let mut hunks = Vec::new();
        whole(&mut hunks);
        return hunks;
    }
    // LCS lengths from the end of the middle.
    let (n, m) = (mo.len(), mn.len());
    let mut dp = vec![0usize; (n + 1) * (m + 1)];
    let at = |dp: &[usize], i: usize, j: usize| dp[i * (m + 1) + j];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * (m + 1) + j] = if mo[i] == mn[j] {
                at(&dp, i + 1, j + 1) + 1
            } else {
                at(&dp, i + 1, j).max(at(&dp, i, j + 1))
            };
        }
    }
    let mut hunks = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n || j < m {
        if i < n && j < m && mo[i] == mn[j] {
            i += 1;
            j += 1;
            continue;
        }
        let start_old = lo + i;
        let start_new = lo + j;
        let (mut removed, mut added) = (Vec::new(), Vec::new());
        while i < n || j < m {
            if i < n && j < m && mo[i] == mn[j] {
                break;
            }
            if j < m && (i == n || at(&dp, i, j + 1) >= at(&dp, i + 1, j)) {
                added.push(mn[j].clone());
                j += 1;
            } else {
                removed.push(mo[i].clone());
                i += 1;
            }
        }
        hunks.push(Hunk {
            old_start: start_old,
            old_count: removed.len(),
            new_start: start_new,
            new_count: added.len(),
            removed,
            added,
        });
    }
    hunks
}

/// `hunk` as a zero-context unified patch for `path` (repo-relative), for
/// `git apply` (staged with `--cached`, reversed with `--reverse`).
pub fn format_patch(path: &str, hunk: &Hunk) -> String {
    let start = |s: usize, c: usize| {
        if c == 0 { s } else { s + 1 }
    };
    let mut out = format!(
        "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -{},{} +{},{} @@\n",
        start(hunk.old_start, hunk.old_count),
        hunk.old_count,
        start(hunk.new_start, hunk.new_count),
        hunk.new_count,
    );
    for l in &hunk.removed {
        out.push('-');
        out.push_str(l);
        out.push('\n');
    }
    for l in &hunk.added {
        out.push('+');
        out.push_str(l);
        out.push('\n');
    }
    out
}

/// The index (staged) text of `path`, or `None` outside a work tree / not
/// in the index.
pub fn index_text(dir: &Path, path: &Path) -> Result<Option<String>, String> {
    show_at(dir, path, "")
}

/// The `HEAD` text of `path`, like [`index_text`].
pub fn head_text(dir: &Path, path: &Path) -> Result<Option<String>, String> {
    show_at(dir, path, "HEAD")
}

fn show_at(dir: &Path, path: &Path, rev: &str) -> Result<Option<String>, String> {
    let Some(top) = top(dir) else {
        return Ok(None);
    };
    let Ok(rel) = path.strip_prefix(&top) else {
        return Ok(None);
    };
    let spec = if rev.is_empty() {
        format!(":{}", rel.display())
    } else {
        format!("{rev}:{}", rel.display())
    };
    match git(&top, &["show", &spec]) {
        Ok(b) => Ok(Some(String::from_utf8_lossy(&b).into_owned())),
        Err(_) => Ok(None),
    }
}

/// Who last touched one line, from `git blame --line-porcelain`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Blame {
    pub commit: String,
    pub author: String,
    pub time: i64,
    pub summary: String,
}

/// Parses the first (only) block of `blame --line-porcelain` output.
pub fn parse_blame(out: &str) -> Option<Blame> {
    let mut b = Blame::default();
    let mut lines = out.lines();
    b.commit = lines.next()?.split(' ').next()?.to_string();
    for line in lines {
        if let Some(v) = line.strip_prefix("author ") {
            b.author = v.to_string();
        } else if let Some(v) = line.strip_prefix("author-time ") {
            b.time = v.parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("summary ") {
            b.summary = v.to_string();
        } else if line.starts_with('\t') {
            break;
        }
    }
    Some(b)
}

/// The blame of 1-based `line` of `path` as on disk.
pub fn blame_line(dir: &Path, path: &Path, line: usize) -> Result<Option<Blame>, String> {
    let Some(top) = top(dir) else {
        return Ok(None);
    };
    let Ok(rel) = path.strip_prefix(&top) else {
        return Ok(None);
    };
    let range = format!("-L{line},{line}");
    match git(
        &top,
        &[
            "blame",
            "--line-porcelain",
            &range,
            "--",
            &rel.display().to_string(),
        ],
    ) {
        Ok(b) => Ok(parse_blame(&String::from_utf8_lossy(&b))),
        Err(_) => Ok(None),
    }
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

    #[test]
    fn diff_hunks_group_changes() {
        let old: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| (*s).into()).collect();
        let new: Vec<String> = ["a", "x", "c", "d", "e"]
            .iter()
            .map(|s| (*s).into())
            .collect();
        let hs = diff_hunks(&old, &new);
        assert_eq!(hs.len(), 2);
        assert_eq!(
            (
                hs[0].old_start,
                hs[0].old_count,
                hs[0].new_start,
                hs[0].new_count
            ),
            (1, 1, 1, 1)
        );
        assert_eq!(hs[0].removed, ["b"]);
        assert_eq!(hs[0].added, ["x"]);
        assert_eq!(
            (
                hs[1].old_start,
                hs[1].old_count,
                hs[1].new_start,
                hs[1].new_count
            ),
            (4, 0, 4, 1)
        );
        assert!(hs[0].covers(1) && !hs[0].covers(2) && hs[1].covers(4));
        // A deletion at the top covers row 0.
        let hs = diff_hunks(&["a".to_string(), "b".to_string()], &["b".to_string()]);
        assert_eq!(
            (
                hs[0].old_start,
                hs[0].old_count,
                hs[0].new_start,
                hs[0].new_count
            ),
            (0, 1, 0, 0)
        );
        assert!(hs[0].covers(0));
        assert!(diff_hunks(&old, &old).is_empty());
        assert!(diff_hunks(&[], &[]).is_empty());
        let hs = diff_hunks(&[], &["x".to_string()]);
        assert_eq!(hs[0].added, ["x"]);
        let patch = format_patch("f.txt", &hs[0]);
        assert!(patch.starts_with("diff --git a/f.txt b/f.txt\n"), "{patch}");
        assert!(patch.contains("@@ -0,0 +1,1 @@\n+x\n"), "{patch}");
    }

    #[test]
    fn hunks_index_and_blame_of_a_work_tree() {
        // Reuses the temp-repo setup of `status_of_a_work_tree...`.
        if !has_git() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let r = t.path().join("repo");
        std::fs::create_dir_all(&r).unwrap();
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
                .env("GIT_AUTHOR_DATE", "2024-01-02T03:04:05Z")
                .env("GIT_COMMITTER_DATE", "2024-01-02T03:04:05Z")
                .output()
                .unwrap()
                .status
                .success();
            assert!(ok, "{args:?}");
        };
        run(&["init", "-q"]);
        std::fs::write(r.join("a.txt"), "one\ntwo\n").unwrap();
        run(&["add", "a.txt"]);
        run(&["commit", "-qm", "first"]);
        let idx = index_text(&r, &r.join("a.txt")).unwrap().unwrap();
        assert_eq!(idx, "one\ntwo\n");
        assert_eq!(head_text(&r, &r.join("a.txt")).unwrap().unwrap(), idx);
        assert_eq!(index_text(&r, &r.join("nope.txt")).unwrap(), None);
        let blame = blame_line(&r, &r.join("a.txt"), 2).unwrap().unwrap();
        assert_eq!(blame.author, "t");
        assert_eq!(blame.summary, "first");
        assert_eq!(blame.commit.len(), 40);
        std::fs::write(r.join("a.txt"), "one\nTWO\n").unwrap();
        let hs = diff_hunks(&lines_of(&idx), &lines_of("one\nTWO\n"));
        assert_eq!(hs.len(), 1);
        assert_eq!(hs[0].added, ["TWO"]);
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

    #[test]
    fn repo_config_runs_no_fsmonitor_hook() {
        if !has_git() {
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let r = t.path().join("repo");
        std::fs::create_dir_all(&r).unwrap();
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
        let marker = t.path().join("ran");
        let hook = format!("touch '{}'", marker.display());
        run(&["config", "core.fsmonitor", &hook]);
        status(&r).unwrap();
        repo(&r).unwrap();
        assert!(!marker.exists(), "core.fsmonitor ran");
    }
}
