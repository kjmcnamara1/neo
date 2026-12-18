//! sudo built in: a file the server can't read opens through `sudo cat`,
//! and a file it can't write saves through `sudo sh` (`dd` to a staged file
//! beside it, then `mv` over the target, so a failed write keeps the
//! original). Cached sudo
//! credentials (`sudo -n`) are tried first; otherwise a secret prompt asks
//! for the password, which goes to `sudo -S` on stdin and is never kept.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::core::ids::{BufferId, WindowId};
use crate::core::prompt::{Prompt, PromptKind};
use crate::core::session::{JobRequest, Session};

/// What a sudo prompt is for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SudoOp {
    Open(PathBuf),
    Write { buf: BufferId, path: PathBuf },
}

/// How long one sudo call may take (a wrong password costs sudo ~2 s).
const SUDO_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a sudo write may take: the password check plus copying the
/// file, which a timeout must not cut short. Killing it leaves the staged
/// file, and a half-written target only when that is hard-linked.
const SUDO_WRITE_TIMEOUT: Duration = Duration::from_secs(120);

/// Run as root by `sh -c` with `$1` = the staged text, `$2` = the target,
/// in POSIX sh and tools only (busybox, BSD; no GNU `--reference`/`stat`).
/// The copy goes to `$2.neo-new` (umask 077 so nobody reads it meanwhile)
/// and takes the target's owner and mode from `ls -ln` (a new file: the
/// umask's mode). A target with one link is replaced by `mv`; one with
/// more is written in place (`conv=notrunc`, then truncated) so its other
/// names see the save. On failure the staged copy is removed, except when
/// the in-place write failed: then it holds the text to recover.
// shortcut: `mv` gives the target a fresh inode without its xattrs, ACLs
// or SELinux label, and the in-place write isn't atomic; copy those with
// `cp --preserve=all`/`restorecon` when labelled system files need it.
const SUDO_WRITE_SCRIPT: &str = r#"set -e
new="$2.neo-new"
trap 'rm -f -- "$new"' EXIT
mask=$(umask)
umask 077
rm -f -- "$new"
dd if="$1" of="$new" status=none
links=1
if [ -e "$2" ]; then
  # ls -ln: mode string, links, uid, gid -> "links uid:gid u=..,g=..,o=..".
  set -- "$1" "$2" $(ls -lnL -- "$2" | awk 'NR == 1 {
    m = ""
    for (i = 0; i < 3; i++) {
      t = substr($1, 2 + 3 * i, 3); p = ""
      if (substr(t, 1, 1) == "r") p = p "r"
      if (substr(t, 2, 1) == "w") p = p "w"
      x = substr(t, 3, 1)
      if (x ~ /[xst]/) p = p "x"
      if (x ~ /[sS]/) p = p "s"
      m = m (i ? "," : "") substr("ugo", i + 1, 1) "=" p
    }
    # Sticky as a+t: busybox ignores o=t.
    if (x ~ /[tT]/) m = m ",a+t"
    print $2, $3 ":" $4, m
  }')
  links=$3
  chown -- "$4" "$new"
  chmod -- "$5" "$new"
else
  chmod "$(printf %o $((0666 & ~0$mask)))" -- "$new"
fi
if [ "$links" -gt 1 ]; then
  trap - EXIT
  keep() { echo "write failed; the new text is in $new" >&2; exit 1; }
  dd if="$new" of="$2" conv=notrunc status=none || keep
  dd if=/dev/null of="$2" bs=1 seek="$(($(wc -c < "$new")))" status=none || keep
  rm -f -- "$new"
else
  mv -f -- "$new" "$2"
fi
"#;

/// Whether this process may write `path`, or create it (and its missing
/// directories) under its nearest existing ancestor. An existing file also
/// needs a writable directory: saving writes a temp file and renames it.
pub fn writable(path: &Path) -> bool {
    use rustix::fs::{Access, access};
    let w = |p: &Path| access(p, Access::WRITE_OK).is_ok();
    match path
        .ancestors()
        .find(|p| p.as_os_str().is_empty() || p.exists())
    {
        Some(p) if p.as_os_str().is_empty() => true,
        Some(p) if p == path => {
            let dir = p.parent().filter(|d| !d.as_os_str().is_empty());
            w(p) && w(dir.unwrap_or(Path::new(".")))
        }
        Some(p) if p.is_dir() => w(p),
        _ => false,
    }
}

fn utf8(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("sudo: {}: path is not UTF-8", path.display()))
}

impl Session {
    /// A 0700 directory of ours for text on its way to `sudo`: under the
    /// state dir, else the temp dir.
    fn sudo_dir(&self) -> Result<PathBuf, String> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt};
        let uid = rustix::process::getuid().as_raw();
        let dir = match &self.state_dir {
            Some(d) => d.join("sudo"),
            None => std::env::temp_dir().join(format!("neo-sudo-{uid}")),
        };
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir);
        let m =
            std::fs::symlink_metadata(&dir).map_err(|e| format!("sudo: {}: {e}", dir.display()))?;
        if !m.is_dir() || m.uid() != uid || m.mode() & 0o077 != 0 {
            return Err(format!("sudo: {}: not a private directory", dir.display()));
        }
        Ok(dir)
    }

    /// Runs `args` as root: with `password` via `sudo -S`, else only with
    /// cached credentials (`sudo -n`). stdout, or the error to show.
    // shortcut: blocks the server thread (up to SUDO_TIMEOUT), fine for one
    // file; move to the job queue if sudo calls ever run in bulk.
    fn sudo(
        &self,
        args: &[&str],
        password: Option<&str>,
        timeout: Duration,
    ) -> Result<Vec<u8>, String> {
        let mut cmd = self.sudo_cmd.clone();
        match password {
            Some(_) => cmd.extend(["-S", "-p", ""].map(String::from)),
            None => cmd.push("-n".into()),
        }
        cmd.push("--".into());
        cmd.extend(args.iter().map(|a| a.to_string()));
        let r = crate::server::run_job(JobRequest {
            id: 0,
            cmd,
            cwd: None,
            stdin: Some(
                password
                    .map(|p| format!("{p}\n").into_bytes())
                    .unwrap_or_default(),
            ),
            stdin_open: false,
            stream_stdout: false,
            stream_stderr: false,
            env: Vec::new(),
            timeout: Some(timeout),
            cancel: Default::default(),
        });
        if let Some(e) = r.error {
            return Err(format!("sudo: {e}"));
        }
        if r.timed_out {
            return Err("sudo: timed out".into());
        }
        if r.status != 0 {
            let err = String::from_utf8_lossy(&r.stderr);
            let err = err
                .lines()
                .rfind(|l| !l.trim().is_empty())
                .unwrap_or("failed");
            return Err(format!("sudo: {}", err.trim()));
        }
        Ok(r.stdout)
    }

    /// Runs `op` with cached credentials, or asks for the password.
    /// Whether it ran now.
    pub(crate) fn sudo_start(&mut self, w: WindowId, op: SudoOp) -> Result<bool, String> {
        let (SudoOp::Open(path) | SudoOp::Write { path, .. }) = &op;
        // Paths reach sudo as strings: a lossy one would name another file.
        utf8(path)?;
        if self.sudo_run(w, &op, None).is_ok() {
            return Ok(true);
        }
        let label = match &op {
            SudoOp::Open(p) => format!("[sudo] password to read {}: ", p.display()),
            SudoOp::Write { path, .. } => format!("[sudo] password to write {}: ", path.display()),
        };
        let win = self.window_mut(w).ok_or("no window")?;
        win.sudo = Some(op);
        win.prompt = Some(Prompt {
            label,
            secret: true,
            ..Prompt::new(PromptKind::Sudo)
        });
        Ok(false)
    }

    /// The sudo prompt's submit.
    pub(crate) fn sudo_submit(&mut self, w: WindowId, password: &str) -> Result<(), String> {
        let op = self
            .window_mut(w)
            .and_then(|win| win.sudo.take())
            .ok_or("no sudo request")?;
        self.sudo_run(w, &op, Some(password))
    }

    fn sudo_run(&mut self, w: WindowId, op: &SudoOp, pw: Option<&str>) -> Result<(), String> {
        match op {
            SudoOp::Open(path) => {
                let p = utf8(path)?;
                let bytes = self.sudo(&["cat", "--", p], pw, SUDO_TIMEOUT)?;
                let text = String::from_utf8(bytes).map_err(|_| "not valid UTF-8".to_string())?;
                let buf = self
                    .load_buffer_with(path, None, Some(text))
                    .map_err(|e| e.to_string())?;
                if let Some(b) = self.buffer_mut(buf) {
                    b.sudo = true;
                }
                self.push_jump(w);
                self.show_buffer(w, buf);
                self.emit_event("BufOpen", Some(w), Some(buf), None);
                Ok(())
            }
            SudoOp::Write { buf, path } => {
                let b = self.buffer(*buf).ok_or("buffer is gone")?;
                let text = b.text.to_string();
                let dst = utf8(path)?;
                // The text goes through a private temp file so stdin carries
                // only the password.
                static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
                let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let tmp = self
                    .sudo_dir()?
                    .join(format!("{}-{seq}", std::process::id()));
                let src = utf8(&tmp)?;
                let written = {
                    use std::io::Write;
                    use std::os::unix::fs::OpenOptionsExt;
                    let _ = std::fs::remove_file(&tmp);
                    std::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .mode(0o600)
                        .open(&tmp)
                        .and_then(|mut f| f.write_all(text.as_bytes()))
                        .map_err(|e| e.to_string())
                };
                let r = written.and_then(|()| {
                    self.sudo(
                        &["sh", "-c", SUDO_WRITE_SCRIPT, "sh", src, dst],
                        pw,
                        SUDO_WRITE_TIMEOUT,
                    )
                });
                let _ = std::fs::remove_file(&tmp);
                r?;
                let lines = text.lines().count();
                let bytes = text.len();
                let b = self.buffer_mut(*buf).ok_or("buffer is gone")?;
                b.sudo = true;
                b.mark_written(path);
                let name = b.display_name();
                self.path_changed(path);
                self.set_message(
                    w,
                    format!("written \"{name}\" {lines}L {bytes}B (sudo)"),
                    false,
                );
                self.save_buffer_undo(Some(w), *buf);
                self.emit_event(
                    "BufWritePost",
                    Some(w),
                    Some(*buf),
                    Some(path.display().to_string()),
                );
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use crate::core::action::Action;
    use crate::core::action::tests::{Fx, fx};
    use crate::core::key::{Key, KeyCode};
    use crate::core::prompt::PromptKind;

    /// A fake `sudo`: `-n` works only once `cached` exists, `-S` wants the
    /// password `pw`; `dd` first makes its target writable (the fake runs
    /// as us, not root).
    fn fake_sudo(f: &mut Fx) -> std::path::PathBuf {
        let dir = f._tmp.path();
        let cached = dir.join("cached");
        let script = dir.join("fake-sudo");
        std::fs::write(
            &script,
            format!(
                r#"#!/bin/sh
touch '{d}/called'
[ -e '{d}/bin/dd' ] && PATH='{d}/bin':$PATH
if [ "$1" = -n ]; then shift; [ -e '{c}' ] || {{ echo 'sudo: a password is required' >&2; exit 1; }}
else shift 3; read -r pw; [ "$pw" = pw ] || {{ echo 'sudo: incorrect password' >&2; exit 1; }}; fi
shift
for a; do case $a in of=*) chmod u+rw "${{a#of=}}";; esac; done
[ "$1" = cat ] && chmod u+r "$3"
exec "$@"
"#,
                c = cached.display(),
                d = dir.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        f.s.sudo_cmd = vec![script.display().to_string()];
        cached
    }

    fn typed(f: &mut Fx, s: &str) {
        for c in s.chars() {
            f.s.handle_key(f.w, Key::char(c));
        }
        f.s.handle_key(
            f.w,
            Key {
                code: KeyCode::Enter,
                mods: Default::default(),
            },
        );
    }

    fn prompt_kind(f: &Fx) -> Option<PromptKind> {
        f.s.window(f.w).unwrap().prompt.as_ref().map(|p| p.kind)
    }

    fn status(f: &Fx) -> (bool, bool) {
        let pane = f.s.focused_pane_id(f.w);
        let i = f.s.status_info(f.w, pane).unwrap();
        (i.readonly, i.sudo)
    }

    #[test]
    fn unreadable_file_asks_for_the_password_then_opens() {
        let mut f = fx(60, 10);
        let cached = fake_sudo(&mut f);
        let p = f._tmp.path().join("secret.conf");
        std::fs::write(&p, "root stuff\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        let open = || Action::OpenFile {
            path: p.clone(),
            force: false,
        };
        f.s.apply(f.w, open()).unwrap();
        assert_eq!(prompt_kind(&f), Some(PromptKind::Sudo));
        assert!(f.s.window(f.w).unwrap().prompt.as_ref().unwrap().secret);
        typed(&mut f, "nope");
        assert!(f.s.buffer_for_file(&p).is_none());
        let msg = f.s.window(f.w).unwrap().message.clone().unwrap();
        assert!(
            msg.error && msg.text.contains("incorrect password"),
            "{msg:?}"
        );
        f.s.apply(f.w, open()).unwrap();
        typed(&mut f, "pw");
        assert_eq!(f.text(), "root stuff\n");
        assert_eq!(status(&f), (false, true));
        // Cached credentials: no prompt.
        std::fs::write(&cached, "").unwrap();
        let q = f._tmp.path().join("other.conf");
        std::fs::write(&q, "x\n").unwrap();
        std::fs::set_permissions(&q, std::fs::Permissions::from_mode(0o000)).unwrap();
        f.s.apply(
            f.w,
            Action::OpenFile {
                path: q,
                force: false,
            },
        )
        .unwrap();
        assert_eq!(prompt_kind(&f), None);
        assert_eq!(f.text(), "x\n");
    }

    #[test]
    fn unwritable_file_shows_a_lock_and_saves_through_sudo() {
        let mut f = fx(60, 10);
        fake_sudo(&mut f);
        let p = f._tmp.path().join("fstab");
        std::fs::write(&p, "a\n").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o444)).unwrap();
        f.s.apply(
            f.w,
            Action::OpenFile {
                path: p.clone(),
                force: false,
            },
        )
        .unwrap();
        assert_eq!(status(&f), (true, false));
        f.s.handle_key(f.w, Key::char('i'));
        f.s.handle_key(f.w, Key::char('b'));
        f.s.handle_key(
            f.w,
            Key {
                code: KeyCode::Esc,
                mods: Default::default(),
            },
        );
        // A macro recording while the password is typed doesn't keep it.
        f.s.handle_key(f.w, Key::char('Q'));
        f.s.apply(f.w, Action::WriteRaw { path: None }).unwrap();
        assert_eq!(prompt_kind(&f), Some(PromptKind::Sudo));
        typed(&mut f, "pw");
        f.s.handle_key(f.w, Key::char('l'));
        f.s.handle_key(f.w, Key::char('Q'));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "ba\n");
        let b = f.s.buffer(f.s.focused_buffer(f.w)).unwrap();
        assert!(!b.modified());
        assert_eq!(status(&f), (false, true));
        let rec =
            f.s.registers
                .get('@')
                .map(|v| v.join(""))
                .unwrap_or_default();
        assert_eq!(rec, "l");
    }

    /// `p`, read-only, opened and edited (`b` inserted at the start).
    fn edit_readonly(f: &mut Fx, p: &std::path::Path) {
        std::fs::write(p, "a\n").unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o444)).unwrap();
        f.s.apply(
            f.w,
            Action::OpenFile {
                path: p.to_path_buf(),
                force: false,
            },
        )
        .unwrap();
        f.s.handle_key(f.w, Key::char('i'));
        f.s.handle_key(f.w, Key::char('b'));
        f.s.handle_key(
            f.w,
            Key {
                code: KeyCode::Esc,
                mods: Default::default(),
            },
        );
    }

    #[test]
    fn failed_sudo_write_leaves_the_file_untouched() {
        let mut f = fx(60, 10);
        let cached = fake_sudo(&mut f);
        std::fs::write(&cached, "").unwrap();
        let bin = f._tmp.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        // A `dd` that truncates its output, then fails.
        std::fs::write(
            bin.join("dd"),
            "#!/bin/sh\nfor a; do case $a in of=*) : > \"${a#of=}\";; esac; done\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(bin.join("dd"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let dir = f._tmp.path().join("etc");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("hosts");
        edit_readonly(&mut f, &p);
        f.s.apply(f.w, Action::WriteRaw { path: None }).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a\n");
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "nothing staged left"
        );
        assert!(f.s.buffer(f.s.focused_buffer(f.w)).unwrap().modified());
    }

    #[test]
    fn writable_file_in_a_read_only_dir_saves_through_sudo() {
        if rustix::process::geteuid().is_root() {
            return;
        }
        let mut f = fx(60, 10);
        fake_sudo(&mut f);
        let dir = f._tmp.path().join("ro");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("conf");
        std::fs::write(&p, "a\n").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        assert!(!super::writable(&p));
        f.s.apply(
            f.w,
            Action::OpenFile {
                path: p.clone(),
                force: false,
            },
        )
        .unwrap();
        f.s.handle_key(f.w, Key::char('i'));
        f.s.handle_key(f.w, Key::char('b'));
        f.s.apply(f.w, Action::WriteRaw { path: None }).unwrap();
        assert_eq!(prompt_kind(&f), Some(PromptKind::Sudo));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(super::writable(&p));
    }

    /// The write script run as us (no sudo) under each POSIX shell found,
    /// with `chmod`/`chown` that refuse GNU's `--reference`.
    #[test]
    fn write_script_is_posix_and_keeps_hard_links() {
        use std::os::unix::fs::MetadataExt;
        use std::process::Command;
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let path = std::env::var("PATH").unwrap_or_default();
        for tool in ["chmod", "chown"] {
            let w = bin.join(tool);
            std::fs::write(
                &w,
                format!(
                    "#!/bin/sh\nfor a; do case $a in --reference*) echo 'no --reference' >&2; exit 1;; esac; done\nPATH='{path}' exec {tool} \"$@\"\n"
                ),
            )
            .unwrap();
            std::fs::set_permissions(&w, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let shells: Vec<&[&str]> = vec![&["sh"], &["dash"], &["busybox", "sh"]];
        let mut ran = Vec::new();
        for sh in shells {
            let found = Command::new(sh[0])
                .args(&sh[1..])
                .args(["-c", "true"])
                .output()
                .is_ok_and(|o| o.status.success());
            if !found {
                continue;
            }
            ran.push(sh.join(" "));
            let d = tempfile::tempdir().unwrap();
            let run = |dst: &std::path::Path, text: &str| {
                let src = d.path().join("src");
                std::fs::write(&src, text).unwrap();
                let out = Command::new(sh[0])
                    .args(&sh[1..])
                    .args(["-c", super::SUDO_WRITE_SCRIPT, "sh"])
                    .arg(&src)
                    .arg(dst)
                    .env("PATH", format!("{}:{path}", bin.display()))
                    .output()
                    .unwrap();
                assert!(
                    out.status.success(),
                    "{sh:?}: {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let staged = format!("{}.neo-new", dst.display());
                assert!(!std::path::Path::new(&staged).exists(), "{sh:?}");
            };
            let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().mode() & 0o7777;
            // One link: replaced, owner and mode kept.
            let one = d.path().join("one");
            std::fs::write(&one, "old\n").unwrap();
            std::fs::set_permissions(&one, std::fs::Permissions::from_mode(0o7751)).unwrap();
            run(&one, "new one\n");
            assert_eq!(std::fs::read_to_string(&one).unwrap(), "new one\n");
            assert_eq!(mode(&one), 0o7751, "{sh:?}");
            // Hard-linked: written in place (shorter text truncates), so the
            // other name sees it.
            let two = d.path().join("two");
            let link = d.path().join("link");
            std::fs::write(&two, "old and longer\n").unwrap();
            std::fs::set_permissions(&two, std::fs::Permissions::from_mode(0o604)).unwrap();
            std::fs::hard_link(&two, &link).unwrap();
            let ino = std::fs::metadata(&two).unwrap().ino();
            run(&two, "new\n");
            assert_eq!(std::fs::read_to_string(&link).unwrap(), "new\n", "{sh:?}");
            assert_eq!(std::fs::metadata(&two).unwrap().ino(), ino);
            assert_eq!(mode(&two), 0o604);
            // A new file.
            let fresh = d.path().join("fresh");
            run(&fresh, "x\n");
            assert_eq!(std::fs::read_to_string(&fresh).unwrap(), "x\n");
        }
        eprintln!("sudo write script tested under: {ran:?}");
        assert!(!ran.is_empty());
    }

    #[test]
    fn non_utf8_path_is_refused_without_calling_sudo() {
        use std::os::unix::ffi::OsStrExt;
        let mut f = fx(60, 10);
        fake_sudo(&mut f);
        let name = std::ffi::OsStr::from_bytes(b"bad\xff.conf");
        let p = f._tmp.path().join(name);
        edit_readonly(&mut f, &p);
        let err = f.s.apply(f.w, Action::WriteRaw { path: None }).unwrap_err();
        assert_eq!(prompt_kind(&f), None);
        assert!(format!("{err:?}").contains("not UTF-8"), "{err:?}");
        // Unreadable: the open side refuses it too.
        let q = f._tmp.path().join(std::ffi::OsStr::from_bytes(b"q\xff"));
        std::fs::write(&q, "x\n").unwrap();
        std::fs::set_permissions(&q, std::fs::Permissions::from_mode(0o000)).unwrap();
        let _ = f.s.apply(
            f.w,
            Action::OpenFile {
                path: q,
                force: false,
            },
        );
        assert_eq!(prompt_kind(&f), None);
        assert!(!f._tmp.path().join("called").exists(), "sudo ran");
    }
}
