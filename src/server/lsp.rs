//! Language server processes: one writer, reader and stderr thread each.
//! What a process sends is posted back as [`LspIn`].

use std::collections::HashMap;
use std::io::{BufRead, BufReader, BufWriter};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::lsp::jsonrpc::{Message, read_message, write_message};
use crate::lsp::{ClientId, LspIn, SpawnRequest};

/// How long a stopped server may take to exit before it is killed.
const STOP_GRACE: Duration = Duration::from_secs(2);
/// How long the server waits for every language server when it exits.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);
/// How long a process may linger after closing its stdout.
const EXIT_GRACE: Duration = Duration::from_secs(2);

pub(super) type Post = Arc<dyn Fn(ClientId, LspIn) + Send + Sync>;

/// A server process. The `Child` is only touched with `try_wait` and
/// `kill`, under the lock, so a reaped pid is never signalled.
type Shared = Arc<Mutex<Child>>;

struct Proc {
    tx: Sender<Message>,
    child: Shared,
}

pub(super) struct LspProcs {
    post: Post,
    procs: HashMap<ClientId, Proc>,
}

/// Whether the process has exited (and was reaped).
fn exited(child: &Shared) -> Option<String> {
    let mut c = child.lock().unwrap_or_else(|e| e.into_inner());
    match c.try_wait() {
        Ok(Some(status)) => Some(status.to_string()),
        Ok(None) => None,
        Err(e) => Some(e.to_string()),
    }
}

/// Kills the process and its process group if it is still running.
fn kill(child: &Shared) {
    let mut c = child.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(None) = c.try_wait() {
        if let Some(pid) = rustix::process::Pid::from_raw(c.id() as i32) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = c.kill();
    }
}

/// Waits up to `grace` for the process to exit; kills it after that.
/// Returns its exit status text.
fn wait_or_kill(child: &Shared, grace: Duration) -> String {
    let deadline = Instant::now() + grace;
    loop {
        if let Some(s) = exited(child) {
            return s;
        }
        if Instant::now() >= deadline {
            kill(child);
        }
        thread::sleep(Duration::from_millis(10));
    }
}

impl LspProcs {
    pub(super) fn new(post: Post) -> LspProcs {
        LspProcs {
            post,
            procs: HashMap::new(),
        }
    }

    /// Starts `req`'s command in its root, in a process group of its own
    /// (so its children die with it). A failure posts `SpawnFailed`.
    pub(super) fn spawn(&mut self, req: SpawnRequest) {
        let id = req.id;
        let Some((prog, args)) = req.command.split_first() else {
            (self.post)(id, LspIn::SpawnFailed("empty command".to_string()));
            return;
        };
        let spawned = Command::new(prog)
            .args(args)
            .current_dir(&req.root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn();
        let mut child = match spawned {
            Ok(c) => c,
            Err(e) => {
                (self.post)(id, LspIn::SpawnFailed(format!("{prog}: {e}")));
                return;
            }
        };
        let (stdin, stdout, stderr) = (
            child.stdin.take().expect("piped"),
            child.stdout.take().expect("piped"),
            child.stderr.take().expect("piped"),
        );
        let child: Shared = Arc::new(Mutex::new(child));
        let (tx, rx) = mpsc::channel::<Message>();
        let name = req.name;

        thread::spawn(move || {
            let mut w = BufWriter::new(stdin);
            for m in rx {
                if write_message(&mut w, &m).is_err() {
                    break;
                }
            }
            // Dropping `w` closes the server's stdin.
        });

        let (post, reader_child, reader_name) = (self.post.clone(), child.clone(), name.clone());
        thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            let grace = loop {
                match read_message(&mut r) {
                    Ok(Some(m)) => post(id, LspIn::Message(m)),
                    Ok(None) => break EXIT_GRACE,
                    Err(e) => {
                        eprintln!("lsp {reader_name}: {e}");
                        break Duration::ZERO;
                    }
                }
            };
            let status = wait_or_kill(&reader_child, grace);
            post(id, LspIn::Exited(status));
        });

        thread::spawn(move || {
            for line in BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                eprintln!("lsp {name}: {line}");
            }
        });

        self.procs.insert(id, Proc { tx, child });
    }

    pub(super) fn send(&self, id: ClientId, m: Message) {
        if let Some(p) = self.procs.get(&id) {
            let _ = p.tx.send(m);
        }
    }

    /// Closes the server's stdin once its queued messages are written,
    /// and kills it if it is still running after the grace period.
    pub(super) fn stop(&mut self, id: ClientId) {
        self.stop_within(id, STOP_GRACE);
    }

    fn stop_within(&mut self, id: ClientId, grace: Duration) {
        if let Some(Proc { tx, child }) = self.procs.remove(&id) {
            drop(tx);
            thread::spawn(move || wait_or_kill(&child, grace));
        }
    }

    /// The server is exiting: close every stdin, wait up to
    /// `SHUTDOWN_GRACE` in total, then kill what is left.
    pub(super) fn shutdown(self) {
        let children: Vec<Shared> = self
            .procs
            .into_values()
            .map(|Proc { tx, child }| {
                drop(tx);
                child
            })
            .collect();
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        for c in &children {
            wait_or_kill(c, deadline.saturating_duration_since(Instant::now()));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::path::PathBuf;
    use std::sync::mpsc::Receiver;

    fn procs() -> (LspProcs, Receiver<(ClientId, LspIn)>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let post: Post = Arc::new(move |id, input| {
            let _ = tx.lock().unwrap().send((id, input));
        });
        (LspProcs::new(post), rx)
    }

    fn req(id: u64, command: &[&str]) -> SpawnRequest {
        SpawnRequest {
            id: ClientId(id),
            name: "t".into(),
            command: command.iter().map(|s| s.to_string()).collect(),
            root: PathBuf::from("/"),
        }
    }

    fn next(rx: &Receiver<(ClientId, LspIn)>) -> (ClientId, LspIn) {
        rx.recv_timeout(Duration::from_secs(10)).expect("event")
    }

    #[test]
    fn cat_echoes_frames_both_ways() {
        let (mut p, rx) = procs();
        p.spawn(req(1, &["cat"]));
        let m = Message::request(1, "initialize", json!({"x": "é"}));
        p.send(ClientId(1), m.clone());
        match next(&rx) {
            (ClientId(1), LspIn::Message(got)) => assert_eq!(got, m),
            other => panic!("{other:?}"),
        }
        p.stop(ClientId(1));
        match next(&rx) {
            (ClientId(1), LspIn::Exited(status)) => assert!(status.contains('0'), "{status}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn missing_command_posts_spawn_failed() {
        let (mut p, rx) = procs();
        p.spawn(req(2, &["/nonexistent/neo-test-ls"]));
        match next(&rx) {
            (ClientId(2), LspIn::SpawnFailed(e)) => assert!(e.contains("neo-test-ls"), "{e}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_server_ignoring_stdin_is_killed() {
        let (mut p, rx) = procs();
        p.spawn(req(3, &["sh", "-c", "sleep 30; :"]));
        let start = Instant::now();
        p.stop_within(ClientId(3), Duration::from_millis(100));
        match next(&rx) {
            (ClientId(3), LspIn::Exited(_)) => {}
            other => panic!("{other:?}"),
        }
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn garbage_output_ends_the_connection() {
        let (mut p, rx) = procs();
        p.spawn(req(
            4,
            &["sh", "-c", "printf 'bogus\\r\\n\\r\\n'; sleep 30"],
        ));
        match next(&rx) {
            (ClientId(4), LspIn::Exited(_)) => {}
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn shutdown_kills_lingering_servers() {
        let (mut p, rx) = procs();
        p.spawn(req(5, &["sleep", "30"]));
        let start = Instant::now();
        p.shutdown();
        assert!(start.elapsed() < Duration::from_secs(3));
        match next(&rx) {
            (ClientId(5), LspIn::Exited(_)) => {}
            other => panic!("{other:?}"),
        }
    }
}
