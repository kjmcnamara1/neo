//! sudo built in: a file the server can't read opens through `sudo cat`,
//! and a file it can't write saves through `sudo dd`. Cached sudo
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

/// Whether this process may write `path`, or create it (and its missing
/// directories) under its nearest existing ancestor.
pub fn writable(path: &Path) -> bool {
    use rustix::fs::{Access, access};
    match path
        .ancestors()
        .find(|p| p.as_os_str().is_empty() || p.exists())
    {
        Some(p) if p.as_os_str().is_empty() => true,
        Some(p) if p == path || p.is_dir() => access(p, Access::WRITE_OK).is_ok(),
        _ => false,
    }
}

impl Session {
    /// Runs `args` as root: with `password` via `sudo -S`, else only with
    /// cached credentials (`sudo -n`). stdout, or the error to show.
    // shortcut: blocks the server thread (up to SUDO_TIMEOUT), fine for one
    // file; move to the job queue if sudo calls ever run in bulk.
    fn sudo(&self, args: &[&str], password: Option<&str>) -> Result<Vec<u8>, String> {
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
            timeout: Some(SUDO_TIMEOUT),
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
                let p = path.to_string_lossy();
                let bytes = self.sudo(&["cat", "--", &p], pw)?;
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
                // The text goes through a private temp file so stdin carries
                // only the password.
                let tmp =
                    std::env::temp_dir().join(format!("neo-sudo-{}-{}", std::process::id(), buf.0));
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
                    let (src, dst) = (tmp.to_string_lossy(), path.to_string_lossy());
                    self.sudo(
                        &[
                            "dd",
                            &format!("if={src}"),
                            &format!("of={dst}"),
                            "status=none",
                        ],
                        pw,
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
if [ "$1" = -n ]; then shift; [ -e '{c}' ] || {{ echo 'sudo: a password is required' >&2; exit 1; }}
else shift 3; read -r pw; [ "$pw" = pw ] || {{ echo 'sudo: incorrect password' >&2; exit 1; }}; fi
shift
for a; do case $a in of=*) chmod u+rw "${{a#of=}}";; esac; done
[ "$1" = cat ] && chmod u+r "$3"
exec "$@"
"#,
                c = cached.display()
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
}
