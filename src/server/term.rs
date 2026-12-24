//! PTY-backed terminal child processes: one writer thread and one reader
//! thread per terminal buffer, posting [`TermIn`] back to the server loop.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use rustix::fd::AsFd;
use rustix::pty::OpenptFlags;
use rustix::termios::Winsize;

use crate::core::ids::BufferId;
use crate::term::{TermIn, TermSpawn};

/// How long a stopped terminal child may take to exit before `SIGKILL`.
const STOP_GRACE: Duration = Duration::from_millis(500);
/// How long server shutdown waits across all running terminal children.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);
/// How long a process may linger after closing the PTY.
const EXIT_GRACE: Duration = Duration::from_millis(500);

/// How often the PTY's foreground process is checked for a new name or cwd.
const FOREGROUND_POLL: Duration = Duration::from_millis(500);

pub(super) type Post = Arc<dyn Fn(BufferId, TermIn) + Send + Sync>;

type Shared = Arc<Mutex<Child>>;

enum TermCmd {
    Write(Vec<u8>),
    Resize { cols: u16, rows: u16 },
}

struct TermProc {
    tx: Sender<TermCmd>,
    child: Shared,
    cleanup_dir: Option<PathBuf>,
}

pub(super) struct TermProcs {
    post: Post,
    session: String,
    socket: PathBuf,
    procs: HashMap<BufferId, TermProc>,
}

fn exited(child: &Shared) -> Option<Option<i32>> {
    let mut c = child.lock().unwrap_or_else(|e| e.into_inner());
    match c.try_wait() {
        Ok(Some(status)) => Some(status.code()),
        Ok(None) => None,
        Err(_) => Some(None),
    }
}

fn signal_group(child: &Shared, sig: rustix::process::Signal) {
    let mut c = child.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(None) = c.try_wait() {
        if let Some(pid) = rustix::process::Pid::from_raw(c.id() as i32) {
            let _ = rustix::process::kill_process_group(pid, sig);
        }
        if sig == rustix::process::Signal::KILL {
            let _ = c.kill();
        }
    }
}

fn wait_or_kill(child: &Shared, grace: Duration) -> Option<i32> {
    let deadline = Instant::now() + grace;
    loop {
        if let Some(code) = exited(child) {
            return code;
        }
        if Instant::now() >= deadline {
            signal_group(child, rustix::process::Signal::KILL);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn cleanup_temp(dir: Option<PathBuf>) {
    if let Some(d) = dir {
        let _ = fs::remove_dir_all(d);
    }
}

fn open_pty(cols: u16, rows: u16) -> io::Result<(File, File)> {
    let master =
        rustix::pty::openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC)
            .map_err(io::Error::from)?;
    rustix::pty::grantpt(&master).map_err(io::Error::from)?;
    rustix::pty::unlockpt(&master).map_err(io::Error::from)?;

    let ws = Winsize {
        ws_row: rows.max(1),
        ws_col: cols.max(1),
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    rustix::termios::tcsetwinsize(&master, ws).map_err(io::Error::from)?;

    #[cfg(target_os = "linux")]
    let slave = rustix::pty::ioctl_tiocgptpeer(
        &master,
        OpenptFlags::RDWR | OpenptFlags::NOCTTY | OpenptFlags::CLOEXEC,
    )
    .map_err(io::Error::from)?;

    #[cfg(not(target_os = "linux"))]
    let slave = {
        let name = rustix::pty::ptsname(&master, Vec::new()).map_err(io::Error::from)?;
        rustix::fs::open(
            name,
            rustix::fs::OFlags::RDWR | rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )
        .map_err(io::Error::from)?
    };

    Ok((File::from(master), File::from(slave)))
}

/// Reports the PTY's foreground process group leader's name and cwd
/// whenever either changes, until `done`.
fn watch_foreground(id: BufferId, master: &File, done: &AtomicBool, post: &Post) {
    let mut last: Option<(i32, String, Option<PathBuf>)> = None;
    while !done.load(Ordering::Relaxed) {
        if let Ok(pgrp) = rustix::termios::tcgetpgrp(master) {
            let pid = pgrp.as_raw_nonzero().get();
            let prev_cwd = last.as_ref().filter(|l| l.0 == pid).map(|l| l.2.clone());
            if let Some((name, cwd)) = foreground_info(pid, prev_cwd) {
                let now = (pid, name, cwd);
                if last
                    .as_ref()
                    .is_none_or(|l| (&l.1, &l.2) != (&now.1, &now.2))
                {
                    post(
                        id,
                        TermIn::Process {
                            name: now.1.clone(),
                            cwd: now.2.clone(),
                        },
                    );
                }
                last = Some(now);
            }
        }
        thread::sleep(FOREGROUND_POLL);
    }
}

/// `pid`'s name and cwd: from `/proc` on Linux, else from `ps` and `lsof`
/// (macOS, the BSDs). `known_cwd` is the cwd last seen for this same `pid`.
/// shortcut: without `/proc`, `lsof` (slow) runs only when the foreground
/// process changes, so a shell's `cd` shows through OSC 7 alone; poll it if
/// that proves too coarse.
fn foreground_info(
    pid: i32,
    known_cwd: Option<Option<PathBuf>>,
) -> Option<(String, Option<PathBuf>)> {
    let proc_dir = PathBuf::from(format!("/proc/{pid}"));
    if let (Ok(name), Ok(cwd)) = (
        fs::read_to_string(proc_dir.join("comm")),
        fs::read_link(proc_dir.join("cwd")),
    ) {
        return Some((name.trim_end().to_string(), Some(cwd)));
    }
    foreground_info_ps(pid, known_cwd)
}

fn foreground_info_ps(
    pid: i32,
    known_cwd: Option<Option<PathBuf>>,
) -> Option<(String, Option<PathBuf>)> {
    let name = command_stdout("ps", &["-o", "comm=", "-p", &pid.to_string()])?;
    // macOS prints the executable's path; login shells start with `-`.
    let name = name.trim();
    let name = name
        .rsplit('/')
        .next()
        .unwrap_or(name)
        .trim_start_matches('-');
    if name.is_empty() {
        return None;
    }
    let cwd = known_cwd.unwrap_or_else(|| {
        command_stdout("lsof", &["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])?
            .lines()
            .find_map(|l| l.strip_prefix('n'))
            .map(PathBuf::from)
    });
    Some((name.to_string(), cwd))
}

fn command_stdout(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

impl TermProcs {
    pub(super) fn new(session: String, socket: PathBuf, post: Post) -> TermProcs {
        TermProcs {
            post,
            session,
            socket,
            procs: HashMap::new(),
        }
    }

    pub(super) fn spawn(&mut self, req: TermSpawn) {
        let id = req.buf;
        let launch = crate::term::shell::prepare_shell(req.cmd.as_deref());
        let (master, slave) = match open_pty(req.cols, req.rows) {
            Ok(pair) => pair,
            Err(e) => {
                cleanup_temp(launch.cleanup_dir);
                (self.post)(id, TermIn::SpawnFailed(e.to_string()));
                return;
            }
        };

        let (Ok(slave_in), Ok(slave_out), Ok(slave_err)) =
            (slave.try_clone(), slave.try_clone(), slave.try_clone())
        else {
            cleanup_temp(launch.cleanup_dir);
            (self.post)(id, TermIn::SpawnFailed("cannot dup pty slave".into()));
            return;
        };
        drop(slave);

        let mut cmd = Command::new(&launch.program);
        cmd.args(&launch.args)
            .current_dir(&req.cwd)
            .env("TERM", "xterm-256color")
            .env("COLORTERM", "truecolor")
            .env("NEO_TERMINAL", "1")
            .env("NEO_SESSION", &self.session)
            .env("NEO_SOCKET", &self.socket)
            .env("NEO_TERM_BUF", id.0.to_string())
            .envs(launch.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::from(slave_in))
            .stdout(Stdio::from(slave_out))
            .stderr(Stdio::from(slave_err));

        // SAFETY: `setsid` and `ioctl(TIOCSCTTY)` are async-signal-safe and
        // give interactive shells (such as `fish`) a controlling TTY.
        unsafe {
            cmd.pre_exec(|| {
                rustix::process::setsid().map_err(io::Error::from)?;
                rustix::process::ioctl_tiocsctty(rustix::stdio::stdin())
                    .map_err(io::Error::from)?;
                Ok(())
            });
        }

        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                cleanup_temp(launch.cleanup_dir);
                (self.post)(id, TermIn::SpawnFailed(format!("{}: {e}", launch.program)));
                return;
            }
        };

        let Ok(mut writer_file) = master.try_clone() else {
            let shared: Shared = Arc::new(Mutex::new(child));
            signal_group(&shared, rustix::process::Signal::KILL);
            let _ = wait_or_kill(&shared, EXIT_GRACE);
            cleanup_temp(launch.cleanup_dir);
            (self.post)(id, TermIn::SpawnFailed("cannot dup pty master".into()));
            return;
        };

        let child: Shared = Arc::new(Mutex::new(child));
        let (tx, rx) = mpsc::channel::<TermCmd>();

        thread::spawn(move || {
            for msg in rx {
                match msg {
                    TermCmd::Write(bytes) => {
                        if writer_file.write_all(&bytes).is_err() {
                            break;
                        }
                    }
                    TermCmd::Resize { cols, rows } => {
                        let ws = Winsize {
                            ws_row: rows.max(1),
                            ws_col: cols.max(1),
                            ws_xpixel: 0,
                            ws_ypixel: 0,
                        };
                        let _ = rustix::termios::tcsetwinsize(writer_file.as_fd(), ws);
                    }
                }
            }
        });

        let done = Arc::new(AtomicBool::new(false));
        if let Ok(fd) = master.try_clone() {
            let (post, done) = (self.post.clone(), done.clone());
            thread::spawn(move || watch_foreground(id, &fd, &done, &post));
        }

        let post = self.post.clone();
        let reader_child = child.clone();
        let reader_cleanup = launch.cleanup_dir.clone();
        thread::spawn(move || {
            let mut reader = master;
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => post(id, TermIn::Output(buf[..n].to_vec())),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
            done.store(true, Ordering::Relaxed);
            let code = wait_or_kill(&reader_child, EXIT_GRACE);
            cleanup_temp(reader_cleanup);
            post(id, TermIn::Exited(code));
        });

        self.procs.insert(
            id,
            TermProc {
                tx,
                child,
                cleanup_dir: launch.cleanup_dir,
            },
        );
    }

    pub(super) fn write(&self, id: BufferId, bytes: Vec<u8>) {
        if let Some(p) = self.procs.get(&id) {
            let _ = p.tx.send(TermCmd::Write(bytes));
        }
    }

    pub(super) fn resize(&self, id: BufferId, cols: u16, rows: u16) {
        if let Some(p) = self.procs.get(&id) {
            let _ = p.tx.send(TermCmd::Resize { cols, rows });
        }
    }

    pub(super) fn stop(&mut self, id: BufferId) {
        if let Some(TermProc {
            tx,
            child,
            cleanup_dir,
        }) = self.procs.remove(&id)
        {
            drop(tx);
            signal_group(&child, rustix::process::Signal::HUP);
            thread::spawn(move || {
                let _ = wait_or_kill(&child, STOP_GRACE);
                cleanup_temp(cleanup_dir);
            });
        }
    }

    pub(super) fn shutdown(self) {
        let children: Vec<(Shared, Option<PathBuf>)> = self
            .procs
            .into_values()
            .map(
                |TermProc {
                     tx,
                     child,
                     cleanup_dir,
                 }| {
                    drop(tx);
                    signal_group(&child, rustix::process::Signal::HUP);
                    (child, cleanup_dir)
                },
            )
            .collect();
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        for (c, dir) in children {
            let _ = wait_or_kill(&c, deadline.saturating_duration_since(Instant::now()));
            cleanup_temp(dir);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::mpsc::Receiver;

    fn procs() -> (TermProcs, Receiver<(BufferId, TermIn)>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let post: Post = Arc::new(move |id, input| {
            let _ = tx.lock().unwrap().send((id, input));
        });
        (
            TermProcs::new("test".into(), PathBuf::from("/tmp/neo-test.sock"), post),
            rx,
        )
    }

    fn spawn_req(id: u64, cmd: Option<&str>, cols: u16, rows: u16) -> TermSpawn {
        TermSpawn {
            buf: BufferId(id),
            cwd: PathBuf::from("/tmp"),
            cmd: cmd.map(str::to_string),
            cols,
            rows,
        }
    }

    #[test]
    fn sh_echoes_and_exits() {
        let (mut p, rx) = procs();
        p.spawn(spawn_req(1, Some("echo NEO_PTY_OK"), 80, 24));
        let mut out = Vec::new();
        let mut exit_code = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok((BufferId(1), TermIn::Output(b))) => out.extend_from_slice(&b),
                Ok((BufferId(1), TermIn::Exited(c))) => {
                    exit_code = Some(c);
                    break;
                }
                Ok((BufferId(1), TermIn::SpawnFailed(e))) => panic!("spawn failed: {e}"),
                _ => {}
            }
        }
        assert!(String::from_utf8_lossy(&out).contains("NEO_PTY_OK"));
        assert_eq!(exit_code, Some(Some(0)));
    }

    #[test]
    fn spawns_with_neo_session_env_vars() {
        let (mut p, rx) = procs();
        p.spawn(spawn_req(
            42,
            Some("printf '%s|%s|%s|%s' \"$NEO_TERMINAL\" \"$NEO_SESSION\" \"$NEO_SOCKET\" \"$NEO_TERM_BUF\""),
            80,
            24,
        ));
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok((BufferId(42), TermIn::Output(b))) => out.extend_from_slice(&b),
                Ok((BufferId(42), TermIn::Exited(_))) => break,
                Ok((BufferId(42), TermIn::SpawnFailed(e))) => panic!("spawn failed: {e}"),
                _ => {}
            }
        }
        let s = String::from_utf8_lossy(&out);
        assert!(s.contains("1|test|/tmp/neo-test.sock|42"), "got: {s:?}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reports_the_foreground_process_and_cwd() {
        let (mut p, rx) = procs();
        p.spawn(spawn_req(3, Some("sleep 1"), 80, 24));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut seen = None;
        while Instant::now() < deadline && seen.is_none() {
            if let Ok((BufferId(3), TermIn::Process { name, cwd })) =
                rx.recv_timeout(Duration::from_millis(200))
            {
                seen = Some((name, cwd));
            }
        }
        let (name, cwd) = seen.expect("a Process report");
        // `sleep` itself, or the shell that runs it if polled first.
        assert!(!name.is_empty());
        assert_eq!(cwd, Some(fs::canonicalize("/tmp").unwrap()));
        p.stop(BufferId(3));
    }

    #[test]
    fn resize_updates_stty_size() {
        let (mut p, rx) = procs();
        p.spawn(spawn_req(2, Some("sleep 0.1; stty size"), 73, 19));
        // Also immediately verify dynamic resize to 91x31 works cleanly.
        p.resize(BufferId(2), 91, 31);
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok((BufferId(2), TermIn::Output(b))) => out.extend_from_slice(&b),
                Ok((BufferId(2), TermIn::Exited(_))) => break,
                Ok((BufferId(2), TermIn::SpawnFailed(e))) => panic!("spawn failed: {e}"),
                _ => {}
            }
        }
        let s = String::from_utf8_lossy(&out);
        assert!(s.contains("31 91"), "unexpected stty size output: {s:?}");
    }

    #[test]
    fn stop_kills_lingering_process() {
        let (mut p, rx) = procs();
        p.spawn(spawn_req(3, Some("sleep 30"), 80, 24));
        let start = Instant::now();
        p.stop(BufferId(3));
        loop {
            if let (BufferId(3), TermIn::Exited(_)) =
                rx.recv_timeout(Duration::from_secs(5)).expect("exited")
            {
                break;
            }
        }
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn bash_integration_emits_osc133() {
        if !Path::new("/usr/bin/bash").exists() && !Path::new("/bin/bash").exists() {
            return;
        }
        // Only run when SHELL points to bash or construct via TermSpawn directly?
        // Test prepare_shell directly when SHELL=bash or drive bash via command:
        let (mut p, rx) = procs();
        let launch = crate::term::shell::prepare_shell(None);
        if !launch.program.ends_with("bash")
            && !launch.program.ends_with("fish")
            && !launch.program.ends_with("zsh")
        {
            return;
        }
        p.spawn(spawn_req(4, None, 80, 24));
        let mut screen = crate::term::screen::Screen::new(80, 24);
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok((BufferId(4), TermIn::Output(b))) => {
                    screen.feed(&b);
                    for reply in screen.take_replies() {
                        p.write(BufferId(4), reply);
                    }
                    if screen.phase() == crate::term::screen::Phase::Input {
                        break;
                    }
                }
                Ok((BufferId(4), TermIn::Exited(_))) => break,
                _ => {}
            }
        }
        assert_eq!(screen.phase(), crate::term::screen::Phase::Input);
        p.stop(BufferId(4));
    }

    fn verify_shell_zones(cmd: &str, expect_cmd_query: bool) {
        if Command::new(cmd).arg("--version").output().is_err() {
            return;
        }
        let (mut p, rx) = procs();
        p.spawn(spawn_req(5, Some(cmd), 80, 24));
        let mut screen = crate::term::screen::Screen::new(80, 24);
        let wait_input = |screen: &mut crate::term::screen::Screen, p: &TermProcs| {
            let deadline = Instant::now() + Duration::from_secs(4);
            while Instant::now() < deadline {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok((BufferId(5), TermIn::Output(b))) => {
                        screen.feed(&b);
                        for reply in screen.take_replies() {
                            p.write(BufferId(5), reply);
                        }
                        if screen.phase() == crate::term::screen::Phase::Input
                            && screen
                                .zones()
                                .last()
                                .is_some_and(|z| z.input_start.is_some())
                        {
                            return true;
                        }
                    }
                    Ok((BufferId(5), TermIn::Exited(_))) => return false,
                    _ => {}
                }
            }
            false
        };
        assert!(wait_input(&mut screen, &p), "{cmd} never reached Input");
        p.write(BufferId(5), b"echo NEO_ZONE_OK\r".to_vec());
        let deadline = Instant::now() + Duration::from_secs(4);
        let mut saw_zone2 = false;
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok((BufferId(5), TermIn::Output(b))) => {
                    screen.feed(&b);
                    for reply in screen.take_replies() {
                        p.write(BufferId(5), reply);
                    }
                    if screen.zones().len() >= 2
                        && screen.phase() == crate::term::screen::Phase::Input
                        && screen
                            .zones()
                            .last()
                            .is_some_and(|z| z.input_start.is_some())
                    {
                        saw_zone2 = true;
                        break;
                    }
                }
                Ok((BufferId(5), TermIn::Exited(_))) => break,
                _ => {}
            }
        }
        assert!(saw_zone2, "{cmd} zones: {:?}", screen.zones());
        let text = screen.project_text(false);
        let text_rope = ropey::Rope::from_str(&text);
        let zr = screen.zone_ranges(&text_rope);
        assert!(
            zr.iter()
                .any(|z| z.output_inner.as_ref().is_some_and(|r| text_rope
                    .slice(r.clone())
                    .to_string()
                    .contains("NEO_ZONE_OK"))),
            "{cmd} output zone missing in {text:?}: {zr:?}"
        );
        if expect_cmd_query {
            p.write(BufferId(5), b"hello".to_vec());
            p.write(BufferId(5), crate::term::QUERY_CMD_SEQ.to_vec());
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline && screen.reported_cmd().is_none() {
                if let Ok((BufferId(5), TermIn::Output(b))) =
                    rx.recv_timeout(Duration::from_millis(100))
                {
                    screen.feed(&b);
                }
            }
            assert_eq!(screen.reported_cmd(), Some((5, "hello")), "{cmd} neo_cmd");
        }
        p.stop(BufferId(5));
    }

    #[test]
    fn explicit_bash_and_zsh_emit_zones_and_support_editing() {
        verify_shell_zones("bash", false);
        verify_shell_zones("zsh", true);
    }

    #[test]
    fn zsh_multiline_ps2_keeps_all_lines_on_cmd_query() {
        if Command::new("zsh").arg("--version").output().is_err() {
            return;
        }
        let (mut p, rx) = procs();
        p.spawn(spawn_req(6, Some("zsh"), 80, 24));
        let mut screen = crate::term::screen::Screen::new(80, 24);
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if let Ok((BufferId(6), TermIn::Output(b))) =
                rx.recv_timeout(Duration::from_millis(100))
            {
                screen.feed(&b);
                for reply in screen.take_replies() {
                    p.write(BufferId(6), reply);
                }
                if screen.phase() == crate::term::screen::Phase::Input
                    && screen
                        .zones()
                        .last()
                        .is_some_and(|z| z.input_start.is_some())
                {
                    break;
                }
            }
        }
        assert_eq!(screen.phase(), crate::term::screen::Phase::Input);
        p.write(BufferId(6), b"echo \"foo\rbar\rbaz\"".to_vec());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok((BufferId(6), TermIn::Output(b))) =
                rx.recv_timeout(Duration::from_millis(100))
            {
                screen.feed(&b);
                if screen.project_text(false).contains("baz\"") {
                    break;
                }
            }
        }
        p.write(BufferId(6), crate::term::QUERY_CMD_SEQ.to_vec());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && screen.reported_cmd().is_none() {
            if let Ok((BufferId(6), TermIn::Output(b))) =
                rx.recv_timeout(Duration::from_millis(100))
            {
                screen.feed(&b);
            }
        }
        let projected = screen.project_text(true);
        assert!(projected.contains("echo \"foo"), "{projected:?}");
        assert!(projected.contains("bar"), "{projected:?}");
        assert!(projected.contains("baz\""), "{projected:?}");
        p.stop(BufferId(6));
    }

    #[test]
    fn bash_multiline_prompt_keeps_first_line_editable() {
        if Command::new("bash").arg("--version").output().is_err() {
            return;
        }
        let (mut p, rx) = procs();
        p.spawn(spawn_req(7, Some("bash"), 80, 24));
        let mut screen = crate::term::screen::Screen::new(80, 24);
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if let Ok((BufferId(7), TermIn::Output(b))) =
                rx.recv_timeout(Duration::from_millis(100))
            {
                screen.feed(&b);
                for reply in screen.take_replies() {
                    p.write(BufferId(7), reply);
                }
                if screen.phase() == crate::term::screen::Phase::Input
                    && screen
                        .zones()
                        .last()
                        .is_some_and(|z| z.input_start.is_some())
                {
                    break;
                }
            }
        }
        assert_eq!(screen.phase(), crate::term::screen::Phase::Input);
        p.write(BufferId(7), b"echo \"foo\rbar\rbaz\"".to_vec());
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if let Ok((BufferId(7), TermIn::Output(b))) =
                rx.recv_timeout(Duration::from_millis(100))
            {
                screen.feed(&b);
                if screen.project_text(false).contains("baz\"") {
                    break;
                }
            }
        }
        let text = screen.project_text(false);
        let rope = ropey::Rope::from_str(&text);
        let zr = screen.zone_ranges(&rope);
        let cmd = zr.last().and_then(|z| z.command.as_ref()).expect("command");
        let cmd_text = rope.slice(cmd.clone()).to_string();
        assert!(cmd_text.contains("echo \"foo"), "{cmd_text:?}");
        assert!(cmd_text.contains("bar"), "{cmd_text:?}");
        assert!(cmd_text.contains("baz\""), "{cmd_text:?}");
        p.stop(BufferId(7));
    }

    #[test]
    fn foreground_info_without_proc_uses_ps_and_lsof() {
        let mut child = Command::new("sleep")
            .arg("5")
            .current_dir("/tmp")
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let (name, cwd) = super::foreground_info_ps(pid, None).expect("ps");
        assert_eq!(name, "sleep");
        if which("lsof") {
            assert_eq!(cwd.as_deref(), Some(std::path::Path::new("/tmp")));
        }
        let known = Some(PathBuf::from("/known"));
        let (_, cwd) = super::foreground_info_ps(pid, Some(known.clone())).unwrap();
        assert_eq!(cwd, known, "the cwd seen for this pid is kept");
        child.kill().unwrap();
        child.wait().unwrap();
    }

    fn which(cmd: &str) -> bool {
        Command::new("sh")
            .args(["-c", &format!("command -v {cmd}")])
            .stdout(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}
