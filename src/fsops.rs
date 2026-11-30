//! File operations the explorer applies after confirmation: creates,
//! deletes, moves and copies. Moves and copies go through a staging
//! directory inside the tree's root, so swaps and cycles work and a
//! failure can put staged entries back.

use std::path::{Path, PathBuf};

/// One operation; paths are absolute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Create { path: PathBuf, dir: bool },
    Delete(PathBuf),
    Move(PathBuf, PathBuf),
    Copy(PathBuf, PathBuf),
}

/// What stopped `apply`, and how many operations finished before it.
#[derive(Debug, PartialEq, Eq)]
pub struct ApplyError {
    pub done: usize,
    pub total: usize,
    pub msg: String,
}

impl std::fmt::Display for ApplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({} of {} applied)", self.msg, self.done, self.total)
    }
}

/// Applies `ops` under `root`. Everything is checked before anything
/// changes; an error later leaves what finished and puts staged entries
/// back where it can.
pub fn apply(root: &Path, ops: &[Op]) -> Result<(), ApplyError> {
    let total = ops.len();
    let fail = |done: usize, msg: String| ApplyError { done, total, msg };
    check(root, ops).map_err(|m| fail(0, m))?;
    let mut run = Run {
        root,
        stage: None,
        staged: Vec::new(),
        done: 0,
    };
    match run.steps(ops) {
        Ok(()) => {
            run.drop_stage();
            Ok(())
        }
        Err(msg) => {
            let msg = run.unstage(msg);
            Err(fail(run.done, msg))
        }
    }
}

/// `p` relative to `root`, as text.
fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

fn exists(p: &Path) -> bool {
    std::fs::symlink_metadata(p).is_ok()
}

/// Strictly inside `dir`.
fn inside(p: &Path, dir: &Path) -> bool {
    p != dir && p.starts_with(dir)
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

/// Everything that can be known before touching the disk: sources
/// exist, nothing moves into itself, and destinations are free or
/// vacated by this batch.
fn check(root: &Path, ops: &[Op]) -> Result<(), String> {
    let mut vacated: Vec<&Path> = Vec::new();
    for op in ops {
        match op {
            Op::Delete(src) | Op::Move(src, _) | Op::Copy(src, _) => {
                if !exists(src) {
                    return Err(format!("{} no longer exists", rel(root, src)));
                }
            }
            Op::Create { .. } => {}
        }
        match op {
            Op::Delete(src) | Op::Move(src, _) => vacated.push(src),
            _ => {}
        }
        if let Op::Move(src, dst) | Op::Copy(src, dst) = op
            && inside(dst, src)
        {
            let verb = if matches!(op, Op::Move(..)) {
                "move"
            } else {
                "copy"
            };
            return Err(format!("can't {verb} {} into itself", rel(root, src)));
        }
    }
    for op in ops {
        let dst = match op {
            Op::Create { path, .. } | Op::Move(_, path) | Op::Copy(_, path) => path,
            Op::Delete(_) => continue,
        };
        let free = !exists(dst)
            || vacated
                .iter()
                .any(|v| dst.starts_with(v) || same_file(dst, v));
        if !free {
            return Err(format!("{} already exists", rel(root, dst)));
        }
    }
    Ok(())
}

/// Removes `p`: a real directory recursively, anything else (a symlink
/// included) as a file.
fn remove(p: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(p)?.is_dir() {
        std::fs::remove_dir_all(p)
    } else {
        std::fs::remove_file(p)
    }
}

/// Copies `src` to `dst`: directories recursively, symlinks as links.
fn copy_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() {
        #[cfg(unix)]
        return std::os::unix::fs::symlink(std::fs::read_link(src)?, dst);
        #[cfg(not(unix))]
        return std::fs::copy(src, dst).map(|_| ());
    }
    if meta.is_dir() {
        std::fs::create_dir(dst)?;
        for entry in std::fs::read_dir(src)? {
            let entry = entry?;
            copy_all(&entry.path(), &dst.join(entry.file_name()))?;
        }
        return Ok(());
    }
    std::fs::copy(src, dst).map(|_| ())
}

static STAGES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A staged entry: where it sits, where it came from (a move: `Some`),
/// and where it goes.
struct Staged {
    at: PathBuf,
    from: Option<PathBuf>,
    to: PathBuf,
}

struct Run<'a> {
    root: &'a Path,
    stage: Option<PathBuf>,
    staged: Vec<Staged>,
    done: usize,
}

impl Run<'_> {
    fn io<T>(&self, what: &str, p: &Path, r: std::io::Result<T>) -> Result<T, String> {
        r.map_err(|e| format!("{what} {}: {e}", rel(self.root, p)))
    }

    fn stage_path(&mut self) -> Result<PathBuf, String> {
        if self.stage.is_none() {
            let n = STAGES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = self
                .root
                .join(format!(".neo-apply-{}-{n}", std::process::id()));
            self.io("staging", &dir, std::fs::create_dir(&dir))?;
            self.stage = Some(dir);
        }
        let dir = self.stage.as_ref().expect("just made");
        Ok(dir.join(self.staged.len().to_string()))
    }

    fn steps(&mut self, ops: &[Op]) -> Result<(), String> {
        let sources: Vec<&Path> = ops
            .iter()
            .filter_map(|op| match op {
                Op::Move(s, _) | Op::Copy(s, _) => Some(s.as_path()),
                _ => None,
            })
            .collect();
        let deletes: Vec<&Path> = ops
            .iter()
            .filter_map(|op| match op {
                Op::Delete(p) => Some(p.as_path()),
                _ => None,
            })
            .collect();
        // Deleted paths inside a moved or copied entry go first, so they
        // don't travel.
        let (early, late): (Vec<&Path>, Vec<&Path>) = deletes
            .iter()
            .partition(|p| sources.iter().any(|s| inside(p, s)));
        for p in early {
            self.delete(p, &deletes)?;
        }
        for op in ops {
            if let Op::Copy(src, dst) = op {
                let at = self.stage_path()?;
                self.io("copying", src, copy_all(src, &at))?;
                self.staged.push(Staged {
                    at,
                    from: None,
                    to: dst.clone(),
                });
            }
        }
        // Deepest sources first, so a child leaves before its parent moves.
        let mut moves: Vec<(&PathBuf, &PathBuf)> = ops
            .iter()
            .filter_map(|op| match op {
                Op::Move(src, dst) => Some((src, dst)),
                _ => None,
            })
            .collect();
        moves.sort_by_key(|(src, _)| std::cmp::Reverse(src.components().count()));
        for (src, dst) in moves {
            let at = self.stage_path()?;
            self.io("moving", src, std::fs::rename(src, &at))?;
            self.staged.push(Staged {
                at,
                from: Some(src.clone()),
                to: dst.clone(),
            });
        }
        for p in late {
            self.delete(p, &deletes)?;
        }
        let mut order: Vec<usize> = (0..self.staged.len()).collect();
        order.sort_by_key(|&i| self.staged[i].to.components().count());
        for i in order {
            let (at, to) = (self.staged[i].at.clone(), self.staged[i].to.clone());
            if let Some(parent) = to.parent() {
                self.io("creating", parent, std::fs::create_dir_all(parent))?;
            }
            if exists(&to) {
                return Err(format!("{} already exists", rel(self.root, &to)));
            }
            self.io("moving to", &to, std::fs::rename(&at, &to))?;
            self.done += 1;
            // Placed entries are no longer staged.
            self.staged[i].at = PathBuf::new();
        }
        self.staged.retain(|s| !s.at.as_os_str().is_empty());
        let mut creates: Vec<(&PathBuf, bool)> = ops
            .iter()
            .filter_map(|op| match op {
                Op::Create { path, dir } => Some((path, *dir)),
                _ => None,
            })
            .collect();
        creates.sort_by_key(|(p, _)| p.components().count());
        for (path, dir) in creates {
            if dir {
                self.io("creating", path, std::fs::create_dir_all(path))?;
            } else {
                if let Some(parent) = path.parent() {
                    self.io("creating", parent, std::fs::create_dir_all(parent))?;
                }
                let made = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path);
                self.io("creating", path, made)?;
            }
            self.done += 1;
        }
        Ok(())
    }

    /// Deletes `p` unless a deleted directory already covers it.
    fn delete(&mut self, p: &Path, deletes: &[&Path]) -> Result<(), String> {
        if !deletes.iter().any(|d| inside(p, d)) && exists(p) {
            self.io("deleting", p, remove(p))?;
        }
        self.done += 1;
        Ok(())
    }

    /// After an error: moved entries go back to their sources where those
    /// are free, staged copies are dropped. Returns the message, naming
    /// the staging directory when something is left in it.
    fn unstage(&mut self, msg: String) -> String {
        let staged = std::mem::take(&mut self.staged);
        for s in staged.into_iter().filter(|s| !s.at.as_os_str().is_empty()) {
            let back = match &s.from {
                Some(from) if !exists(from) => std::fs::rename(&s.at, from).is_ok(),
                Some(_) => false,
                None => remove(&s.at).is_ok(),
            };
            if !back {
                self.staged.push(s);
            }
        }
        if self.staged.is_empty() {
            self.drop_stage();
            return msg;
        }
        let stage = self
            .stage
            .as_deref()
            .map(|p| rel(self.root, p))
            .unwrap_or_default();
        format!("{msg}; staged entries remain in {stage}")
    }

    fn drop_stage(&mut self) {
        if let Some(dir) = self.stage.take() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tree() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let r = t.path();
        fs::create_dir_all(r.join("d/sub")).unwrap();
        fs::write(r.join("a.txt"), "A").unwrap();
        fs::write(r.join("b.txt"), "B").unwrap();
        fs::write(r.join("d/x.rs"), "X").unwrap();
        fs::write(r.join("d/keep"), "K").unwrap();
        fs::write(r.join("d/sub/deep"), "D").unwrap();
        t
    }

    fn read(r: &Path, p: &str) -> String {
        fs::read_to_string(r.join(p)).unwrap_or_else(|e| panic!("{p}: {e}"))
    }

    fn names(r: &Path) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(r)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn creates_files_and_nested_dirs() {
        let t = tree();
        let r = t.path();
        let ops = [
            Op::Create {
                path: r.join("new.rs"),
                dir: false,
            },
            Op::Create {
                path: r.join("a/b"),
                dir: true,
            },
            Op::Create {
                path: r.join("x/y.rs"),
                dir: false,
            },
        ];
        apply(r, &ops).unwrap();
        assert_eq!(read(r, "new.rs"), "");
        assert!(r.join("a/b").is_dir());
        assert_eq!(read(r, "x/y.rs"), "");
        assert!(!names(r).iter().any(|n| n.starts_with(".neo-apply")));
    }

    #[test]
    fn moves_renames_and_swaps() {
        let t = tree();
        let r = t.path();
        let ops = [
            Op::Move(r.join("a.txt"), r.join("b.txt")),
            Op::Move(r.join("b.txt"), r.join("a.txt")),
            Op::Move(r.join("d/x.rs"), r.join("d/sub/x.rs")),
        ];
        apply(r, &ops).unwrap();
        assert_eq!(read(r, "a.txt"), "B");
        assert_eq!(read(r, "b.txt"), "A");
        assert_eq!(read(r, "d/sub/x.rs"), "X");
        apply(r, &[Op::Move(r.join("d"), r.join("e"))]).unwrap();
        assert_eq!(read(r, "e/sub/deep"), "D");
        assert!(!r.join("d").exists());
        apply(r, &[Op::Move(r.join("a.txt"), r.join("A.txt"))]).unwrap();
        assert_eq!(read(r, "A.txt"), "B");
        assert!(!names(r).contains(&"a.txt".to_string()));
    }

    #[test]
    fn copies_files_and_dirs_with_links() {
        let t = tree();
        let r = t.path();
        #[cfg(unix)]
        std::os::unix::fs::symlink("x.rs", r.join("d/link")).unwrap();
        let ops = [
            Op::Copy(r.join("a.txt"), r.join("c.txt")),
            Op::Copy(r.join("d"), r.join("d2")),
        ];
        apply(r, &ops).unwrap();
        assert_eq!(read(r, "a.txt"), "A");
        assert_eq!(read(r, "c.txt"), "A");
        assert_eq!(read(r, "d2/sub/deep"), "D");
        assert_eq!(read(r, "d/x.rs"), "X");
        #[cfg(unix)]
        assert_eq!(fs::read_link(r.join("d2/link")).unwrap(), Path::new("x.rs"));
    }

    #[test]
    fn deletes_files_dirs_and_links() {
        let t = tree();
        let r = t.path();
        #[cfg(unix)]
        std::os::unix::fs::symlink(r.join("d"), r.join("dl")).unwrap();
        let mut ops = vec![
            Op::Delete(r.join("a.txt")),
            Op::Delete(r.join("d/sub")),
            Op::Delete(r.join("d/sub/deep")),
        ];
        #[cfg(unix)]
        ops.push(Op::Delete(r.join("dl")));
        apply(r, &ops).unwrap();
        assert!(!r.join("a.txt").exists());
        assert!(!r.join("d/sub").exists());
        assert!(!r.join("dl").exists());
        assert_eq!(read(r, "d/x.rs"), "X");
    }

    #[test]
    fn delete_a_dir_after_moving_a_child_out() {
        let t = tree();
        let r = t.path();
        let ops = [
            Op::Delete(r.join("d")),
            Op::Move(r.join("d/keep"), r.join("keep")),
        ];
        apply(r, &ops).unwrap();
        assert_eq!(read(r, "keep"), "K");
        assert!(!r.join("d").exists());
    }

    #[test]
    fn delete_a_child_of_a_renamed_dir() {
        let t = tree();
        let r = t.path();
        let ops = [
            Op::Move(r.join("d"), r.join("e")),
            Op::Delete(r.join("d/x.rs")),
        ];
        apply(r, &ops).unwrap();
        assert!(!r.join("e/x.rs").exists());
        assert_eq!(read(r, "e/keep"), "K");
    }

    #[test]
    fn conflicts_and_missing_sources_change_nothing() {
        let t = tree();
        let r = t.path();
        let ops = [
            Op::Delete(r.join("b.txt")),
            Op::Move(r.join("d/x.rs"), r.join("a.txt")),
        ];
        let e = apply(r, &ops).unwrap_err();
        assert_eq!(e.msg, "a.txt already exists");
        assert_eq!(e.done, 0);
        assert_eq!(read(r, "b.txt"), "B");
        // A destination vacated by a delete is fine.
        let e = apply(
            r,
            &[Op::Delete(r.join("gone")), Op::Delete(r.join("a.txt"))],
        );
        assert_eq!(e.unwrap_err().msg, "gone no longer exists");
        assert_eq!(read(r, "a.txt"), "A");
        let e = apply(r, &[Op::Move(r.join("d"), r.join("d/sub/d"))]).unwrap_err();
        assert_eq!(e.msg, "can't move d into itself");
        apply(
            r,
            &[
                Op::Delete(r.join("a.txt")),
                Op::Create {
                    path: r.join("a.txt"),
                    dir: true,
                },
            ],
        )
        .unwrap();
        assert!(r.join("a.txt").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn a_failure_puts_staged_entries_back() {
        use std::os::unix::fs::PermissionsExt;
        let t = tree();
        let r = t.path();
        let ro = r.join("ro");
        fs::create_dir(&ro).unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
        if fs::write(ro.join("probe"), "").is_ok() {
            eprintln!("note: running with permission overrides; skipping");
            return;
        }
        let ops = [
            Op::Delete(r.join("b.txt")),
            Op::Move(r.join("a.txt"), ro.join("a.txt")),
        ];
        let e = apply(r, &ops).unwrap_err();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(e.done, 1, "{e}");
        assert_eq!(e.total, 2);
        assert!(e.to_string().ends_with("(1 of 2 applied)"), "{e}");
        assert_eq!(read(r, "a.txt"), "A");
        assert!(!r.join("b.txt").exists());
        assert!(
            !names(r).iter().any(|n| n.starts_with(".neo-apply")),
            "{:?}",
            names(r)
        );
    }

    #[test]
    fn a_child_moves_out_of_a_renamed_dir() {
        let t = tree();
        let r = t.path();
        let ops = [
            Op::Move(r.join("d"), r.join("e")),
            Op::Move(r.join("d/x.rs"), r.join("x.rs")),
        ];
        apply(r, &ops).unwrap();
        assert_eq!(read(r, "x.rs"), "X");
        assert_eq!(read(r, "e/keep"), "K");
        assert!(!r.join("e/x.rs").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_later_failure_keeps_what_was_placed() {
        use std::os::unix::fs::PermissionsExt;
        let t = tree();
        let r = t.path();
        let ro = r.join("ro");
        fs::create_dir(&ro).unwrap();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o555)).unwrap();
        if fs::write(ro.join("probe"), "").is_ok() {
            return;
        }
        let ops = [
            Op::Move(r.join("a.txt"), r.join("c.txt")),
            Op::Move(r.join("b.txt"), ro.join("sub/b.txt")),
        ];
        let e = apply(r, &ops).unwrap_err();
        fs::set_permissions(&ro, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(e.done, 1, "{e}");
        assert!(!e.msg.contains("staged"), "{e}");
        assert_eq!(read(r, "c.txt"), "A");
        assert_eq!(read(r, "b.txt"), "B");
        assert!(
            !names(r).iter().any(|n| n.starts_with(".neo-apply")),
            "{:?}",
            names(r)
        );
    }
}
