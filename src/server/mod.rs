use std::collections::{HashMap, VecDeque};
use std::ffi::{OsStr, OsString};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

mod lsp;
mod remote;
mod term;

use crate::core::action::Action;
use crate::core::ids::{BufferId, SpaceId, WindowId};
use crate::core::remote::{PeerHost, PeerSpace, PeerTarget, RemoteIn, RemoteOut};
use crate::core::session::{InstallOutcome, InstallRequest, Session, SpaceRequest};
use crate::lsp::{self as lsp_model, LspIn};
use crate::paths::normalize_path;
use crate::protocol::{ClientMsg, ServerMsg, handshake, read_msg, write_msg};
use crate::render::{Color, CursorShape, Grid};

/// Client-supplied sizes are untrusted; `Grid::new` allocates w*h cells.
const MAX_DIM: u16 = 1024;
/// How long shutdown waits for every client to take its last messages
/// before their sockets are shut down. (Running clients have no write
/// timeout: a suspended terminal must not be cut off.)
const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

type ClientId = u64;

/// Events handled before rendering, at most (so a flood can't starve the
/// screen).
const MAX_BATCH: usize = 256;

enum Event {
    Connected(ClientId, SyncSender<ServerMsg>, JoinHandle<()>, UnixStream),
    Msg(ClientId, ClientMsg),
    Gone(ClientId),
    /// A background grammar install ended.
    InstallDone(String, InstallOutcome),
    /// A language server process sent something or ended.
    Lsp(lsp_model::ClientId, LspIn),
    /// A finder sent items or ended.
    Finder(crate::finder::FinderId, crate::finder::FinderMsg),
    /// A git query ended.
    Git(u64, crate::git::GitReply),
    /// An async `neo.job` child process produced a stdout or stderr chunk.
    JobOutput(u64, crate::core::session::JobStream, Vec<u8>),
    /// An async `neo.job` child process finished.
    Job(u64, crate::core::session::JobResult),
    /// A large file's cold initial syntax parse finished off-thread.
    ParseDone(crate::syntax::ParseOutcome),
    /// A PTY terminal sent output, exited, or failed to spawn.
    Term(crate::core::ids::BufferId, crate::term::TermIn),
    /// An image conversion ended.
    Image(crate::graphics::ImageLoad, Result<Vec<u8>, String>),
    /// A remote `neo` server connection connected, sent a message, or died.
    Remote(remote::RemoteEvent),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ClientTarget {
    Unattached,
    Local(WindowId),
    Remote {
        conn: remote::ConnId,
        name: String,
        return_window: WindowId,
        return_space: SpaceId,
        width: u16,
        height: u16,
        graphics: bool,
        scroll_margins: bool,
        nested_mux: bool,
        multi_cursors: bool,
        needs_clear: bool,
    },
}

impl ClientTarget {
    fn local_window(&self) -> Option<WindowId> {
        match self {
            ClientTarget::Local(w) => Some(*w),
            _ => None,
        }
    }
}

struct Client {
    target: ClientTarget,
    /// Set for hub-proxied connections (remote server side); swapped onto the
    /// shared window only while handling or rendering this client's events so
    /// a local terminal viewing the same window stays unaffected.
    peer_context: Option<(Option<String>, Vec<PeerSpace>)>,
    /// This client terminal's own dimensions (used to size shared windows to
    /// the smallest attached client, like tmux).
    term_size: (u16, u16),
    raw_env: Vec<(String, String)>,
    raw_cli: Vec<(String, String)>,
    tx: SyncSender<ServerMsg>,
    writer: JoinHandle<()>,
    /// A handle on the socket, to unblock a stuck writer at shutdown.
    ctl: UnixStream,
    last: Option<Grid>,
    last_cursor: Option<(u16, u16)>,
    last_cursor_look: (CursorShape, Color, bool),
    last_extra_cursors: Vec<(u16, u16)>,
    last_extra_cursor_colors: (Color, Color),
    /// Whether the client process captures the mouse: it starts out
    /// capturing and follows each `ServerMsg::MouseCapture` sent or
    /// forwarded to it.
    last_mouse: bool,
    /// Image ids already transmitted to this terminal.
    sent_images: std::collections::HashSet<u32>,
    /// Placements sent with the last draw.
    last_images: Vec<crate::graphics::ImagePlacement>,
    /// Per-pane row cache owned outside `core`.
    renderer: crate::render::Renderer,
}

pub struct Server {
    listener: UnixListener,
    socket: PathBuf,
    session: Session,
    snapshot: Option<PathBuf>,
    /// Held for the server's lifetime; the lock is released on drop/exit.
    _lock: File,
}

/// How long after a change the session is saved: one write per burst of
/// keys, and at most this much lost to a hard kill.
const SAVE_DELAY: Duration = Duration::from_secs(1);

/// Messages queued per client before frames are dropped (see `reconcile`).
const CLIENT_QUEUE: usize = 64;

/// How often background disk changes are polled while file buffers are open.
const DISK_CHECK_INTERVAL: Duration = Duration::from_millis(500);

/// Writes the session snapshot `SAVE_DELAY` after events, when it changed.
struct Saver {
    path: PathBuf,
    last: Vec<u8>,
    due: Option<Instant>,
}

impl Saver {
    fn new(path: PathBuf) -> Saver {
        Saver {
            path,
            last: Vec::new(),
            due: None,
        }
    }

    fn tick(&mut self, session: &Session, changed: bool) {
        if changed && self.due.is_none() {
            self.due = Some(Instant::now() + SAVE_DELAY);
        }
        if self.due.is_some_and(|d| d <= Instant::now()) {
            self.save(session);
        }
    }

    fn save(&mut self, session: &Session) {
        self.due = None;
        let bytes = serde_json::to_vec(&session.snapshot()).expect("snapshot serializes");
        if bytes == self.last {
            return;
        }
        // Temp-and-rename: a crash mid-write keeps the previous snapshot.
        // 0600: it holds the text of unsaved buffers.
        let tmp = self.path.with_extension("json.tmp");
        match crate::core::persist::write_private(&tmp, &self.path, &bytes) {
            Ok(()) => self.last = bytes,
            Err(e) => eprintln!("session: {}: {e}", self.path.display()),
        }
    }
}

impl Server {
    pub fn session_mut(&mut self) -> &mut Session {
        &mut self.session
    }

    pub fn bind(socket: &Path, session_name: &str) -> io::Result<Server> {
        // Serialize binders so two servers racing on a stale socket cannot
        // remove each other's live socket. The lock file is left in place.
        let mut lock_name = socket.as_os_str().to_owned();
        lock_name.push(".lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&lock_name)?;
        match rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => {}
            Err(e) if e == rustix::io::Errno::WOULDBLOCK => {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "another server is starting or running on this socket",
                ));
            }
            Err(e) => return Err(e.into()),
        }
        if socket.exists() {
            if UnixStream::connect(socket).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "a server is already running on this socket",
                ));
            }
            std::fs::remove_file(socket)?;
        }
        let listener = UnixListener::bind(socket)?;
        Ok(Server {
            listener,
            socket: socket.to_path_buf(),
            session: Session::new(session_name),
            snapshot: None,
            _lock: lock,
        })
    }

    /// Restores the session saved at `path` (if any) and keeps saving it
    /// there while the server runs.
    pub fn persist_to(&mut self, path: PathBuf) {
        let error = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(snap) => {
                    self.session.restore(snap);
                    None
                }
                Err(e) => Some(e.to_string()),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => Some(e.to_string()),
        };
        if let Some(e) = error {
            // Keep it: the next save would otherwise overwrite the only copy.
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            let mut bad = path.as_os_str().to_owned();
            bad.push(format!(".bad-{secs}"));
            let bad = PathBuf::from(bad);
            match std::fs::rename(&path, &bad) {
                Ok(()) => eprintln!(
                    "session: {}: {e}; moved to {}",
                    path.display(),
                    bad.display()
                ),
                Err(re) => {
                    // Saving would overwrite it: run unsaved instead.
                    eprintln!(
                        "session: {}: {e}; not moved ({re}), not saving",
                        path.display()
                    );
                    return;
                }
            }
        }
        self.snapshot = Some(path);
    }

    pub fn run(self) -> io::Result<()> {
        let Server {
            listener,
            socket,
            mut session,
            snapshot,
            _lock,
        } = self;
        let mut saver = snapshot.map(Saver::new);
        let (events_tx, events) = mpsc::channel::<Event>();
        // The accept thread may stay blocked in accept() after run returns.
        let installs_tx = events_tx.clone();
        let finders_tx = events_tx.clone();
        let lsp_tx = Mutex::new(events_tx.clone());
        let term_tx = Mutex::new(events_tx.clone());
        thread::spawn(move || accept_loop(listener, events_tx));
        let mut procs = lsp::LspProcs::new(Arc::new(move |id, input| {
            let _ = lsp_tx
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .send(Event::Lsp(id, input));
        }));
        let term_socket = std::env::current_dir()
            .map(|cwd| normalize_path(&cwd, &socket))
            .unwrap_or_else(|_| socket.clone());
        let mut terms = term::TermProcs::new(
            session.name.clone(),
            term_socket,
            Arc::new(move |id, input| {
                let _ = term_tx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .send(Event::Term(id, input));
            }),
        );

        let slow_ms = std::env::var("NEO_TRACE_SLOW")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .map(Duration::from_millis);
        let mut clients: HashMap<ClientId, Client> = HashMap::new();
        let mut remotes = remote::RemoteProcs::new(finders_tx.clone());
        let mut pending_attaches: HashMap<String, Vec<(ClientId, Option<String>)>> = HashMap::new();
        let mut job_stdins: HashMap<u64, mpsc::Sender<Vec<u8>>> = HashMap::new();
        let mut job_threads: Vec<JoinHandle<()>> = Vec::new();
        let mut installs =
            InstallQueue::new(move |req: &InstallRequest| spawn_install(req, installs_tx.clone()));
        let mut disk_check_due = session
            .wants_disk_check()
            .then(|| Instant::now() + DISK_CHECK_INTERVAL);
        loop {
            // A held-back preview or an ending yank highlight wakes the loop when it is due, with no
            // event to handle.
            let wake = [
                session.next_wake(),
                saver.as_ref().and_then(|s| s.due),
                disk_check_due,
            ];
            let first = match wake.into_iter().flatten().min() {
                Some(at) => {
                    let wait = at.saturating_duration_since(std::time::Instant::now());
                    match events.recv_timeout(wait) {
                        Ok(e) => Some(e),
                        Err(mpsc::RecvTimeoutError::Timeout) => None,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
                None => match events.recv() {
                    Ok(e) => Some(e),
                    Err(_) => break,
                },
            };
            // Everything already queued is handled before one render, so a
            // burst (a server's progress and diagnostics, pasted keys)
            // costs one draw. Job and terminal output merge per stream until
            // another event kind arrives, so a flood of PTY chunks re-projects
            // the terminal once per batch, not once per 4 KiB.
            let mut pending_out: Vec<Event> = Vec::new();
            let flush_out = |out: &mut Vec<Event>,
                             session: &mut Session,
                             clients: &mut HashMap<ClientId, Client>,
                             remotes: &mut remote::RemoteProcs,
                             pending_attaches: &mut HashMap<
                String,
                Vec<(ClientId, Option<String>)>,
            >| {
                if out.is_empty() {
                    return;
                }
                for event in out.drain(..) {
                    let initiator =
                        handle_event(session, clients, remotes, pending_attaches, event);
                    apply_window_switches(session, clients);
                    drain_remote_outbox(session, clients, remotes, pending_attaches);
                    drain_peer_switches(session, clients, remotes, pending_attaches, initiator);
                }
            };
            let mut finished = Vec::new();
            let mut next = first;
            let mut handled = 0;
            while let Some(event) = next.take() {
                if let Some(event) = merge_output(&mut pending_out, event) {
                    flush_out(
                        &mut pending_out,
                        &mut session,
                        &mut clients,
                        &mut remotes,
                        &mut pending_attaches,
                    );
                    if let Event::Job(id, _) = &event {
                        job_stdins.remove(id);
                    }
                    if let Event::InstallDone(lang, _) = &event {
                        finished.push(lang.clone());
                    }
                    let t0 = slow_ms.map(|_| Instant::now());
                    let initiator = handle_event(
                        &mut session,
                        &mut clients,
                        &mut remotes,
                        &mut pending_attaches,
                        event,
                    );
                    if let (Some(limit), Some(t0)) = (slow_ms, t0) {
                        let d = t0.elapsed();
                        if d >= limit {
                            eprintln!("slow handle_event: {:.1}ms", d.as_secs_f64() * 1000.0);
                        }
                    }
                    apply_window_switches(&mut session, &mut clients);
                    drain_remote_outbox(
                        &mut session,
                        &mut clients,
                        &mut remotes,
                        &mut pending_attaches,
                    );
                    drain_peer_switches(
                        &mut session,
                        &mut clients,
                        &mut remotes,
                        &mut pending_attaches,
                        initiator,
                    );
                }
                handled += 1;
                if handled < MAX_BATCH && !session.is_finished() {
                    next = events.try_recv().ok();
                }
            }
            flush_out(
                &mut pending_out,
                &mut session,
                &mut clients,
                &mut remotes,
                &mut pending_attaches,
            );
            if disk_check_due.is_some_and(|d| d <= Instant::now()) {
                session.check_config_changes();
                session.check_disk_changes();
                session.check_git_changes();
                disk_check_due = None;
            }
            drain_remote_outbox(
                &mut session,
                &mut clients,
                &mut remotes,
                &mut pending_attaches,
            );
            drain_peer_switches(
                &mut session,
                &mut clients,
                &mut remotes,
                &mut pending_attaches,
                None,
            );
            let t0 = slow_ms.map(|_| Instant::now());
            let quit = reconcile(&mut session, &mut clients);
            if let (Some(limit), Some(t0)) = (slow_ms, t0) {
                let d = t0.elapsed();
                if d >= limit {
                    eprintln!("slow reconcile: {:.1}ms", d.as_secs_f64() * 1000.0);
                }
            }
            if quit {
                break;
            }
            if session.wants_disk_check() {
                disk_check_due.get_or_insert_with(|| Instant::now() + DISK_CHECK_INTERVAL);
            } else {
                disk_check_due = None;
            }
            for lang in finished {
                installs.finished(&lang);
            }
            for req in session.take_install_requests() {
                installs.push(req);
            }
            for job in session.take_finder_spawns() {
                spawn_finder(job, finders_tx.clone());
            }
            for job in session.take_git_spawns() {
                let tx = finders_tx.clone();
                thread::spawn(move || {
                    let _ = tx.send(Event::Git(job.id, job.run()));
                });
            }
            for load in session.take_image_loads() {
                let tx = finders_tx.clone();
                thread::spawn(move || {
                    let r = load.run();
                    let _ = tx.send(Event::Image(load, r));
                });
            }
            for job in session.take_job_spawns() {
                let id = job.id;
                let (stdin_tx, handle) = spawn_job(job, finders_tx.clone());
                if let Some(stdin_tx) = stdin_tx {
                    job_stdins.insert(id, stdin_tx);
                }
                job_threads.retain(|h| !h.is_finished());
                job_threads.push(handle);
            }
            for out in session.take_job_outbox() {
                match out {
                    crate::core::session::JobOut::Write { id, bytes } => {
                        if let Some(tx) = job_stdins.get(&id)
                            && tx.send(bytes).is_err()
                        {
                            job_stdins.remove(&id);
                        }
                    }
                    crate::core::session::JobOut::CloseStdin(id) => {
                        job_stdins.remove(&id);
                    }
                }
            }
            for req in session.take_parse_spawns() {
                let tx = finders_tx.clone();
                thread::spawn(move || {
                    let _ = tx.send(Event::ParseDone(crate::syntax::parse_async(req)));
                });
            }
            drain_lsp(&mut session, &mut procs);
            drain_term(&mut session, &mut terms);
            drain_remote_outbox(
                &mut session,
                &mut clients,
                &mut remotes,
                &mut pending_attaches,
            );
            drain_peer_switches(
                &mut session,
                &mut clients,
                &mut remotes,
                &mut pending_attaches,
                None,
            );
            push_peer_spaces(&session, &mut remotes);
            if let Some(s) = &mut saver {
                s.tick(&session, handled > 0);
            }
        }
        if let Some(s) = &mut saver {
            s.save(&session);
        }
        if session.is_restarting() {
            for c in clients.values() {
                if let ClientTarget::Local(w) = c.target
                    && let Some(win) = session.window(w)
                    && let Some(space) = session.space(win.space)
                {
                    let _ = c.tx.try_send(ServerMsg::Restart {
                        space: space.name.clone(),
                    });
                }
            }
        }
        // Unlink first: a client told "done" must not find the dying server.
        let _ = std::fs::remove_file(&socket);
        session.lsp_shutdown_all();
        drain_lsp(&mut session, &mut procs);
        procs.shutdown();
        remotes.shutdown();
        // Each job thread kills its process group once it sees `cancel`.
        for job in session.jobs.values() {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        let deadline = Instant::now() + JOB_SHUTDOWN_GRACE;
        while Instant::now() < deadline && job_threads.iter().any(|h| !h.is_finished()) {
            thread::sleep(Duration::from_millis(5));
        }
        terms.shutdown();
        shutdown(clients);
        Ok(())
    }
}

/// Queues job or terminal output in `pending`, appended to the last entry
/// when it continues the same stream. Any other event is handed back.
fn merge_output(pending: &mut Vec<Event>, event: Event) -> Option<Event> {
    use crate::term::TermIn;
    match (pending.last_mut(), &event) {
        (Some(Event::JobOutput(a, sa, buf)), Event::JobOutput(b, sb, bytes))
            if a == b && sa == sb =>
        {
            buf.extend_from_slice(bytes);
            return None;
        }
        (Some(Event::Term(a, TermIn::Output(buf))), Event::Term(b, TermIn::Output(bytes)))
            if a == b =>
        {
            buf.extend_from_slice(bytes);
            return None;
        }
        _ => {}
    }
    if matches!(
        event,
        Event::JobOutput(..) | Event::Term(_, TermIn::Output(_))
    ) {
        pending.push(event);
        None
    } else {
        Some(event)
    }
}

/// Runs a finder on its own thread, posting its batches and its end. A
/// panic ends it with an error.
fn spawn_finder(job: crate::finder::FinderJob, events: Sender<Event>) {
    use crate::finder::FinderMsg;
    thread::spawn(move || {
        let id = job.id;
        let tx = events.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::finder::run(&job.spec, &job.cancel, &mut |items| {
                let _ = tx.send(Event::Finder(id, FinderMsg::Items(items)));
            })
        }))
        .unwrap_or_else(|_| Err("finder crashed".to_string()));
        let _ = events.send(Event::Finder(id, FinderMsg::Done(result)));
    });
}

const MAX_JOB_OUTPUT: usize = 16 * 1024 * 1024;
/// How long a killed job's pipe readers may still run before they are left.
const JOB_READER_GRACE: Duration = Duration::from_secs(1);
/// How long shutdown waits for cancelled jobs to kill their groups.
const JOB_SHUTDOWN_GRACE: Duration = Duration::from_millis(500);

fn read_capped(mut r: impl Read) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    while let Ok(n) = r.read(&mut buf) {
        if n == 0 {
            break;
        }
        let rem = MAX_JOB_OUTPUT.saturating_sub(out.len());
        if rem > 0 {
            out.extend_from_slice(&buf[..n.min(rem)]);
        }
    }
    out
}

/// Executes an external command directly (without a shell) with optional stdin and timeout.
pub(crate) fn run_job(req: crate::core::session::JobRequest) -> crate::core::session::JobResult {
    run_job_with(req, None, None)
}

/// Runs an async job on its own thread; returns its stdin (when kept open)
/// and the thread.
fn spawn_job(
    req: crate::core::session::JobRequest,
    tx: mpsc::Sender<Event>,
) -> (Option<mpsc::Sender<Vec<u8>>>, JoinHandle<()>) {
    let (stdin_tx, stdin_rx) = if req.stdin_open {
        let (stx, srx) = mpsc::channel();
        (Some(stx), Some(srx))
    } else {
        (None, None)
    };
    let handle = thread::spawn(move || {
        let id = req.id;
        let result = run_job_with(req, stdin_rx, Some(tx.clone()));
        let _ = tx.send(Event::Job(id, result));
    });
    (stdin_tx, handle)
}

fn stream_pipe(
    mut r: impl Read,
    id: u64,
    stream: crate::core::session::JobStream,
    tx: &mpsc::Sender<Event>,
) {
    let mut buf = [0u8; 8192];
    loop {
        match r.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if tx
                    .send(Event::JobOutput(id, stream, buf[..n].to_vec()))
                    .is_err()
                {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn spawn_job_reader<R: Read + Send + 'static>(
    pipe: Option<R>,
    stream_flag: bool,
    stream: crate::core::session::JobStream,
    id: u64,
    tx: Option<&mpsc::Sender<Event>>,
) -> Option<thread::JoinHandle<Vec<u8>>> {
    pipe.map(|r| {
        if stream_flag && let Some(tx) = tx.cloned() {
            thread::spawn(move || {
                stream_pipe(r, id, stream, &tx);
                Vec::new()
            })
        } else {
            thread::spawn(|| read_capped(r))
        }
    })
}

fn run_job_with(
    req: crate::core::session::JobRequest,
    stdin_rx: Option<mpsc::Receiver<Vec<u8>>>,
    stream_tx: Option<mpsc::Sender<Event>>,
) -> crate::core::session::JobResult {
    use crate::core::session::{JobResult, JobStream};
    let Some((prog, args)) = req.cmd.split_first() else {
        return JobResult {
            status: -1,
            stdout: Vec::new(),
            stderr: Vec::new(),
            timed_out: false,
            error: Some("empty command".into()),
        };
    };
    let mut cmd = Command::new(prog);
    cmd.args(args)
        .envs(req.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .stdin(if req.stdin.is_some() || stdin_rx.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        // Its own group, so a timeout or cancel also reaches grandchildren.
        .process_group(0);
    if let Some(cwd) = &req.cwd {
        cmd.current_dir(cwd);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return JobResult {
                status: -1,
                stdout: Vec::new(),
                stderr: Vec::new(),
                timed_out: false,
                error: Some(e.to_string()),
            };
        }
    };
    let stdin_handle = if let Some(mut pipe) = child.stdin.take() {
        if let Some(rx) = stdin_rx {
            let initial = req.stdin;
            // Detached: `Server` keeps `stdin_tx` until `Event::Job` arrives, so
            // joining here while the server waits on `Event::Job` would deadlock.
            thread::spawn(move || {
                if let Some(bytes) = initial
                    && pipe.write_all(&bytes).is_err()
                {
                    return;
                }
                while let Ok(chunk) = rx.recv() {
                    if pipe.write_all(&chunk).is_err() {
                        break;
                    }
                }
                let _ = pipe.flush();
            });
            None
        } else {
            req.stdin.map(|bytes| {
                thread::spawn(move || {
                    let _ = pipe.write_all(&bytes);
                })
            })
        }
    } else {
        None
    };
    let out_handle = spawn_job_reader(
        child.stdout.take(),
        req.stream_stdout,
        JobStream::Stdout,
        req.id,
        stream_tx.as_ref(),
    );
    let err_handle = spawn_job_reader(
        child.stderr.take(),
        req.stream_stderr,
        JobStream::Stderr,
        req.id,
        stream_tx.as_ref(),
    );
    let deadline = req.timeout.map(|d| Instant::now() + d);
    let mut timed_out = false;
    let mut cancelled = false;
    let kill_group = |child: &mut Child| {
        if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = child.kill();
    };
    let status = loop {
        if !cancelled && req.cancel.load(std::sync::atomic::Ordering::Relaxed) {
            cancelled = true;
            kill_group(&mut child);
        }
        if !timed_out && deadline.is_some_and(|dl| Instant::now() >= dl) {
            timed_out = true;
            kill_group(&mut child);
        }
        match child.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(-1),
            Ok(None) => thread::sleep(Duration::from_millis(5)),
            Err(_) => break -1,
        }
    };
    if let Some(h) = stdin_handle {
        let _ = h.join();
    }
    // After a kill, a process that left the group may still hold the pipes:
    // give the readers a grace period, then leave them behind.
    let grace = (cancelled || timed_out).then(|| Instant::now() + JOB_READER_GRACE);
    let join = |h: Option<thread::JoinHandle<Vec<u8>>>| {
        let h = h?;
        if let Some(dl) = grace {
            while !h.is_finished() && Instant::now() < dl {
                thread::sleep(Duration::from_millis(5));
            }
            if !h.is_finished() {
                return None;
            }
        }
        h.join().ok()
    };
    let stdout = join(out_handle).unwrap_or_default();
    let stderr = join(err_handle).unwrap_or_default();
    JobResult {
        status,
        stdout,
        stderr,
        timed_out,
        error: None,
    }
}

/// Starts requested servers, then writes queued messages, then closes the
/// stopped servers (after their last messages).
fn drain_lsp(session: &mut Session, procs: &mut lsp::LspProcs) {
    for req in session.take_lsp_spawns() {
        procs.spawn(req);
    }
    for (id, req_id, job) in session.take_lsp_decoders() {
        procs.register_decoder(id, req_id, job);
    }
    for (id, m) in session.take_lsp_outbox() {
        procs.send(id, m);
    }
    for id in session.take_lsp_stops() {
        procs.stop(id);
    }
}

fn drain_term(session: &mut Session, terms: &mut term::TermProcs) {
    for req in session.take_term_spawns() {
        terms.spawn(req);
    }
    for msg in session.take_term_outbox() {
        match msg {
            crate::term::TermOut::Write(id, bytes) => terms.write(id, bytes),
            crate::term::TermOut::Resize { buf, cols, rows } => terms.resize(buf, cols, rows),
            crate::term::TermOut::Stop(id) => terms.stop(id),
        }
    }
}

fn accept_loop(listener: UnixListener, events: Sender<Event>) {
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let events = events.clone();
        thread::spawn(move || client_reader(id, stream, events));
    }
}

fn client_reader(id: ClientId, mut stream: UnixStream, events: Sender<Event>) {
    // A handshake failure just closes this connection (stream dropped).
    if handshake(&mut stream).is_err() {
        return;
    }
    let (Ok(write_stream), Ok(ctl)) = (stream.try_clone(), stream.try_clone()) else {
        return;
    };
    // Bounded: a client that stops reading must not grow server memory.
    let (tx, rx) = mpsc::sync_channel::<ServerMsg>(CLIENT_QUEUE);
    let writer = thread::spawn(move || client_writer(rx, write_stream));
    if events.send(Event::Connected(id, tx, writer, ctl)).is_err() {
        return;
    }
    // EOF and malformed frames both end the client.
    while let Ok(Some(msg)) = read_msg::<ClientMsg>(&mut stream) {
        if events.send(Event::Msg(id, msg)).is_err() {
            return;
        }
    }
    let _ = events.send(Event::Gone(id));
}

/// Writes queued frames to a client until the server drops its sender
/// (detach, shutdown or the client gone), then ends with `Exit`. Sent here
/// rather than queued, so it reaches a client whose queue was full (one
/// that stopped reading) once it reads again, without blocking the server.
fn client_writer(rx: Receiver<ServerMsg>, mut stream: UnixStream) {
    let mut exited = false;
    for msg in rx {
        exited = matches!(msg, ServerMsg::Exit { .. });
        if write_msg(&mut stream, &msg).is_err() {
            exited = true;
            break;
        }
    }
    if !exited {
        let _ = write_msg(&mut stream, &ServerMsg::Exit { error: None });
    }
    // Unblocks the reader if the client has not closed its end yet.
    let _ = stream.shutdown(std::net::Shutdown::Both);
}

fn push_peer_spaces(session: &Session, remotes: &mut remote::RemoteProcs) {
    for (conn, name, _) in remotes.attached_conns() {
        let peers = session.peer_spaces_for_remote(&name);
        let label = Some(name);
        let changed = remotes
            .get(conn)
            .is_some_and(|c| c.last_peer_context.as_ref() != Some(&(label.clone(), peers.clone())));
        if changed {
            let msg = ClientMsg::PeerSpaces {
                label: label.clone(),
                peers: peers.clone(),
            };
            if remotes.send(conn, msg)
                && let Some(c) = remotes.get_mut(conn)
            {
                c.last_peer_context = Some((label, peers));
            }
        }
    }
}

fn drain_remote_outbox(
    session: &mut Session,
    clients: &mut HashMap<ClientId, Client>,
    remotes: &mut remote::RemoteProcs,
    pending_attaches: &mut HashMap<String, Vec<(ClientId, Option<String>)>>,
) {
    for out in session.take_remote_outbox() {
        match out {
            RemoteOut::Connect { name, spec } => {
                if remotes.standby_conn(&name).is_some() {
                    remotes.refresh(&name);
                    let r_session = session
                        .remote(&name)
                        .and_then(|e| e.remote_session.clone())
                        .unwrap_or_else(|| spec.session.clone());
                    session.remote_input(RemoteIn::Connected {
                        name,
                        session: r_session,
                    });
                } else if !remotes.is_connecting(&name) {
                    remotes.connect(name, spec);
                }
            }
            RemoteOut::Disconnect(name) => {
                pending_attaches.remove(&name);
                for (_, attached_cid) in remotes.disconnect(&name) {
                    if let Some(cid) = attached_cid {
                        let msg = format!("disconnected from {name}");
                        return_client_to_local(session, clients, cid, None, Some(msg), false);
                    }
                }
            }
            RemoteOut::Refresh(name) => remotes.refresh(&name),
            RemoteOut::RefreshAll => remotes.refresh_all(),
        }
    }
}

fn detach_client_window(
    session: &mut Session,
    clients: &mut HashMap<ClientId, Client>,
    cid: ClientId,
    w: WindowId,
) {
    let other_size = clients
        .iter()
        .find(|(id, c)| **id != cid && c.target.local_window() == Some(w))
        .map(|(_, c)| c.term_size);
    if let Some(size) = other_size {
        if let Some(win) = session.window_mut(w) {
            win.detached_at = None;
        }
        set_active_window_size(session, w, size);
    } else if session.window(w).is_some() {
        session.detach(w);
    }
}

fn finish_client_detach(
    session: &mut Session,
    clients: &mut HashMap<ClientId, Client>,
    pending_attaches: &mut HashMap<String, Vec<(ClientId, Option<String>)>>,
    cid: ClientId,
    w: WindowId,
    is_proxy: bool,
) {
    if is_proxy {
        if let Some(client) = clients.get_mut(&cid) {
            let _ = client.tx.try_send(ServerMsg::DetachClient);
            client.target = ClientTarget::Unattached;
            reset_client_frame(client);
        }
        detach_client_window(session, clients, cid, w);
    } else if clients
        .iter()
        .any(|(id, c)| *id != cid && c.target.local_window() == Some(w))
    {
        clients.remove(&cid);
        for queue in pending_attaches.values_mut() {
            queue.retain(|(id, _)| *id != cid);
        }
        detach_client_window(session, clients, cid, w);
    }
}

/// Sets `w`'s logical dimensions to the last-active client's size (used for
/// scrolling/motions and PTY terminal resizing). Each client still renders at
/// its own `term_size` in `reconcile`.
fn set_active_window_size(session: &mut Session, w: WindowId, (width, height): (u16, u16)) {
    if width == 0 || height == 0 {
        return;
    }
    let changed = session
        .window(w)
        .is_some_and(|win| win.width != width || win.height != height);
    if changed {
        session.resize(w, width, height);
    }
}

fn drain_peer_switches(
    session: &mut Session,
    clients: &mut HashMap<ClientId, Client>,
    remotes: &mut remote::RemoteProcs,
    pending_attaches: &mut HashMap<String, Vec<(ClientId, Option<String>)>>,
    initiator: Option<ClientId>,
) {
    for (from_w, target) in session.take_peer_switches() {
        let cids: Vec<ClientId> = clients
            .iter()
            .filter(|(id, c)| {
                c.target.local_window() == Some(from_w) && initiator.is_none_or(|who| **id == who)
            })
            .map(|(id, _)| *id)
            .collect();
        for cid in cids {
            let is_remote = clients.get(&cid).is_some_and(|c| c.peer_context.is_some());
            if is_remote {
                if let Some(client) = clients.get_mut(&cid) {
                    let _ = client.tx.try_send(ServerMsg::SwitchPeer(target.clone()));
                    client.target = ClientTarget::Unattached;
                    reset_client_frame(client);
                }
                detach_client_window(session, clients, cid, from_w);
            } else {
                switch_client_to_peer(
                    session,
                    clients,
                    remotes,
                    pending_attaches,
                    cid,
                    target.clone(),
                );
            }
        }
    }
}

fn reset_client_frame(client: &mut Client) {
    client.last = None;
    client.last_cursor = None;
    client.last_images.clear();
    client.sent_images.clear();
    client.last_extra_cursors.clear();
}

fn attach_client_to_remote(
    session: &mut Session,
    clients: &mut HashMap<ClientId, Client>,
    remotes: &mut remote::RemoteProcs,
    cid: ClientId,
    conn: remote::ConnId,
    name: String,
    space: Option<String>,
) {
    let Some(client) = clients.get_mut(&cid) else {
        return;
    };
    let (
        return_window,
        return_space,
        width,
        height,
        graphics,
        scroll_margins,
        nested_mux,
        multi_cursors,
    ) = match std::mem::replace(&mut client.target, ClientTarget::Unattached) {
        ClientTarget::Local(w) => {
            let Some(win) = session.window(w) else {
                client.target = ClientTarget::Local(w);
                return;
            };
            let saved = (
                w,
                win.space,
                win.width,
                win.height,
                win.graphics,
                win.scroll_margins,
                win.nested_mux,
                win.multi_cursors,
            );
            session.detach(w);
            saved
        }
        ClientTarget::Remote {
            conn: old_conn,
            return_window,
            return_space,
            width,
            height,
            graphics,
            scroll_margins,
            nested_mux,
            multi_cursors,
            ..
        } => {
            remotes.send(old_conn, ClientMsg::Detach);
            remotes.send(old_conn, ClientMsg::ListSpaces);
            remotes.set_standby(old_conn);
            (
                return_window,
                return_space,
                width,
                height,
                graphics,
                scroll_margins,
                nested_mux,
                multi_cursors,
            )
        }
        ClientTarget::Unattached => return,
    };

    let peers = session.peer_spaces_for_remote(&name);
    let label = Some(name.clone());
    remotes.send(
        conn,
        ClientMsg::PeerSpaces {
            label: label.clone(),
            peers: peers.clone(),
        },
    );
    if let Some(c) = remotes.get_mut(conn) {
        c.last_peer_context = Some((label, peers));
    }
    let req = match space {
        Some(s) => SpaceRequest::Named(s),
        None => SpaceRequest::Auto,
    };
    remotes.send(
        conn,
        ClientMsg::Hello {
            cwd: PathBuf::new(),
            space: req,
            files: Vec::new(),
            width,
            height,
            env: client.raw_env.clone(),
            cli: client.raw_cli.clone(),
            graphics,
            scroll_margins,
            nested_mux,
            multi_cursors,
        },
    );
    remotes.set_attached(conn, cid);
    reset_client_frame(client);
    // The peer assumes a capturing client, like a fresh connection.
    if !client.last_mouse && client.tx.try_send(ServerMsg::MouseCapture(true)).is_ok() {
        client.last_mouse = true;
    }
    client.target = ClientTarget::Remote {
        conn,
        name,
        return_window,
        return_space,
        width,
        height,
        graphics,
        scroll_margins,
        nested_mux,
        multi_cursors,
        needs_clear: true,
    };
}

fn return_client_to_local(
    session: &mut Session,
    clients: &mut HashMap<ClientId, Client>,
    cid: ClientId,
    space: Option<String>,
    message: Option<String>,
    is_error: bool,
) {
    let Some(client) = clients.get_mut(&cid) else {
        return;
    };
    let (return_window, width, height, graphics, scroll_margins, nested_mux, multi_cursors) =
        match std::mem::replace(&mut client.target, ClientTarget::Unattached) {
            ClientTarget::Remote {
                return_window,
                width,
                height,
                graphics,
                scroll_margins,
                nested_mux,
                multi_cursors,
                ..
            } => (
                return_window,
                width,
                height,
                graphics,
                scroll_margins,
                nested_mux,
                multi_cursors,
            ),
            other => {
                client.target = other;
                return;
            }
        };

    let mut w = if session.window(return_window).is_some() {
        if let Some(win) = session.window_mut(return_window) {
            win.detached_at = None;
            win.width = width;
            win.height = height;
            win.graphics = graphics;
            win.scroll_margins = scroll_margins;
            win.nested_mux = nested_mux;
            win.multi_cursors = multi_cursors;
        }
        session.recompute_options(return_window);
        session.ensure_cursor_visible(return_window);
        return_window
    } else {
        let req = match &space {
            Some(s) => SpaceRequest::Named(s.clone()),
            None => SpaceRequest::Auto,
        };
        let nw = session.attach(&PathBuf::new(), &req, width, height);
        session.set_window_graphics(nw, graphics);
        session.set_window_scroll_caps(nw, scroll_margins, nested_mux);
        if let Some(win) = session.window_mut(nw) {
            win.multi_cursors = multi_cursors;
        }
        session.set_overrides(nw, &client.raw_env, &client.raw_cli);
        nw
    };

    if let Some(sp) = space {
        match session.switch_space_target(w, &sp) {
            Ok(nw) => w = nw,
            Err(e) => session.push_error(w, e),
        }
    }
    if let Some(msg) = message {
        if is_error {
            session.push_error(w, msg);
        } else {
            session.set_message(w, msg, false);
        }
    }
    client.target = ClientTarget::Local(w);
    reset_client_frame(client);
}

fn switch_client_to_peer(
    session: &mut Session,
    clients: &mut HashMap<ClientId, Client>,
    remotes: &mut remote::RemoteProcs,
    pending_attaches: &mut HashMap<String, Vec<(ClientId, Option<String>)>>,
    cid: ClientId,
    target: PeerTarget,
) {
    match target.host {
        PeerHost::Local => {
            if let Some(client) = clients.get(&cid) {
                match &client.target {
                    ClientTarget::Remote { conn, .. } => {
                        let old_conn = *conn;
                        remotes.send(old_conn, ClientMsg::Detach);
                        remotes.send(old_conn, ClientMsg::ListSpaces);
                        remotes.set_standby(old_conn);
                        return_client_to_local(session, clients, cid, target.space, None, false);
                    }
                    ClientTarget::Local(w) => {
                        let w = *w;
                        if let Some(sp) = target.space
                            && let Err(e) = session.switch_space_target(w, &sp)
                        {
                            session.push_error(w, e);
                        }
                    }
                    ClientTarget::Unattached => {}
                }
            }
        }
        PeerHost::Remote(name) => {
            if let Some(conn) = remotes.standby_conn(&name) {
                attach_client_to_remote(session, clients, remotes, cid, conn, name, target.space);
                return;
            }
            let Some(spec) = session.remote(&name).map(|e| e.spec.clone()) else {
                if let Some(w) = clients.get(&cid).and_then(|c| c.target.local_window()) {
                    session.push_error(w, format!("unknown remote: {name}"));
                }
                return;
            };
            pending_attaches
                .entry(name.clone())
                .or_default()
                .push((cid, target.space));
            if !remotes.is_connecting(&name) {
                remotes.connect(name, spec);
            }
        }
    }
}

fn handle_event(
    session: &mut Session,
    clients: &mut HashMap<ClientId, Client>,
    remotes: &mut remote::RemoteProcs,
    pending_attaches: &mut HashMap<String, Vec<(ClientId, Option<String>)>>,
    event: Event,
) -> Option<ClientId> {
    match event {
        Event::Connected(id, tx, writer, ctl) => {
            clients.insert(
                id,
                Client {
                    target: ClientTarget::Unattached,
                    peer_context: None,
                    term_size: (0, 0),
                    raw_env: Vec::new(),
                    raw_cli: Vec::new(),
                    tx,
                    writer,
                    ctl,
                    last: None,
                    last_cursor: None,
                    last_cursor_look: (CursorShape::default(), Color::Reset, false),
                    last_extra_cursors: Vec::new(),
                    last_extra_cursor_colors: (Color::Reset, Color::Reset),
                    last_mouse: true,
                    sent_images: std::collections::HashSet::new(),
                    last_images: Vec::new(),
                    renderer: crate::render::Renderer::new(),
                },
            );
        }
        Event::Gone(id) => {
            if let Some(client) = clients.remove(&id) {
                match client.target {
                    ClientTarget::Local(w) => {
                        detach_client_window(session, clients, id, w);
                    }
                    ClientTarget::Remote { conn, .. } => {
                        remotes.send(conn, ClientMsg::Detach);
                        remotes.send(conn, ClientMsg::ListSpaces);
                        remotes.set_standby(conn);
                    }
                    ClientTarget::Unattached => {}
                }
            }
            for queue in pending_attaches.values_mut() {
                queue.retain(|(cid, _)| *cid != id);
            }
        }
        Event::Remote(ev) => match ev {
            remote::RemoteEvent::Connected {
                conn,
                name,
                session: r_session,
            } => {
                let c = remotes.get_mut(conn)?;
                c.state = remote::ConnState::Standby;
                c.remote_session = Some(r_session.clone());
                session.remote_input(RemoteIn::Connected {
                    name: name.clone(),
                    session: r_session,
                });
                if let Some(mut waiters) = pending_attaches.remove(&name) {
                    if let Some((cid, space)) = waiters.first().cloned() {
                        waiters.remove(0);
                        if clients.contains_key(&cid) {
                            attach_client_to_remote(
                                session,
                                clients,
                                remotes,
                                cid,
                                conn,
                                name.clone(),
                                space,
                            );
                        }
                    }
                    if !waiters.is_empty()
                        && let Some(spec) = session.remote(&name).map(|e| e.spec.clone())
                    {
                        pending_attaches.insert(name.clone(), waiters);
                        remotes.connect(name, spec);
                    }
                }
            }
            remote::RemoteEvent::Msg(conn, msg) => {
                let (name, attached_cid) = remotes.get(conn).map(|c| {
                    let cid = match c.state {
                        remote::ConnState::Attached(cid) => Some(cid),
                        _ => None,
                    };
                    (c.name.clone(), cid)
                })?;
                match msg {
                    ServerMsg::Spaces {
                        session: r_session,
                        spaces,
                    } => {
                        if let Some(c) = remotes.get_mut(conn) {
                            c.remote_session = Some(r_session.clone());
                        }
                        session.remote_input(RemoteIn::Spaces {
                            name,
                            session: r_session,
                            spaces,
                        });
                    }
                    ServerMsg::Draw {
                        mut clear,
                        cells,
                        cursor,
                        cursor_shape,
                        cursor_color,
                        cursor_blink,
                        images,
                        uploads,
                        scrolls,
                        extra_cursors,
                        extra_cursor_fg,
                        extra_cursor_bg,
                    } => {
                        if let Some(cid) = attached_cid
                            && let Some(client) = clients.get_mut(&cid)
                        {
                            if let ClientTarget::Remote { needs_clear, .. } = &mut client.target
                                && *needs_clear
                            {
                                clear = true;
                                *needs_clear = false;
                            }
                            let _ = client.tx.try_send(ServerMsg::Draw {
                                clear,
                                cells,
                                cursor,
                                cursor_shape,
                                cursor_color,
                                cursor_blink,
                                images,
                                uploads,
                                scrolls,
                                extra_cursors,
                                extra_cursor_fg,
                                extra_cursor_bg,
                            });
                        }
                    }
                    ServerMsg::ClipboardSet { primary, text } => {
                        if let Some(cid) = attached_cid
                            && let Some(client) = clients.get(&cid)
                        {
                            let _ = client
                                .tx
                                .try_send(ServerMsg::ClipboardSet { primary, text });
                        }
                    }
                    ServerMsg::MouseCapture(on) => {
                        if let Some(cid) = attached_cid
                            && let Some(client) = clients.get_mut(&cid)
                            && client.tx.try_send(ServerMsg::MouseCapture(on)).is_ok()
                        {
                            client.last_mouse = on;
                        }
                    }
                    ServerMsg::SwitchPeer(target) => {
                        remotes.send(conn, ClientMsg::Detach);
                        remotes.send(conn, ClientMsg::ListSpaces);
                        remotes.set_standby(conn);
                        if let Some(cid) = attached_cid {
                            switch_client_to_peer(
                                session,
                                clients,
                                remotes,
                                pending_attaches,
                                cid,
                                target,
                            );
                        }
                    }
                    ServerMsg::DetachClient => {
                        remotes.set_standby(conn);
                        remotes.send(conn, ClientMsg::ListSpaces);
                        if let Some(cid) = attached_cid {
                            // Explicit `:qa` / `:detach` on the remote exits the local client cleanly.
                            clients.remove(&cid);
                        }
                    }
                    ServerMsg::Restart { .. } => {}
                    ServerMsg::Exit { error } => {
                        remotes.remove(conn);
                        if let Some(cid) = attached_cid {
                            let (msg, is_err) = match &error {
                                Some(e) => (format!("remote {name}: {e}"), true),
                                None => (format!("remote {name}: closed connection"), false),
                            };
                            return_client_to_local(session, clients, cid, None, Some(msg), is_err);
                        }
                        if !remotes.has_conn(&name) {
                            match error {
                                Some(e) => session.remote_input(RemoteIn::Error { name, error: e }),
                                None => session.remote_input(RemoteIn::Disconnected(name)),
                            }
                        }
                    }
                }
            }
            remote::RemoteEvent::Gone { conn, name, error } => {
                let attached_cid = remotes.remove(conn).and_then(|c| match c.state {
                    remote::ConnState::Attached(cid) => Some(cid),
                    _ => None,
                });
                if let Some(cid) = attached_cid {
                    return_client_to_local(
                        session,
                        clients,
                        cid,
                        None,
                        Some(format!("remote {name}: {error}")),
                        true,
                    );
                }
                if !remotes.has_conn(&name) {
                    session.remote_input(RemoteIn::Error {
                        name: name.clone(),
                        error: error.clone(),
                    });
                    if let Some(waiters) = pending_attaches.remove(&name) {
                        for (cid, _) in waiters {
                            if let Some(w) = clients.get(&cid).and_then(|c| c.target.local_window())
                            {
                                session.push_error(w, format!("remote {name}: {error}"));
                            }
                        }
                    }
                }
            }
        },
        Event::InstallDone(lang, outcome) => session.install_finished(&lang, outcome),
        Event::Lsp(id, input) => session.lsp_input(id, input),
        Event::Finder(id, msg) => session.finder_input(id, msg),
        Event::Git(id, result) => session.git_done(id, result),
        Event::JobOutput(id, stream, bytes) => session.job_output(id, stream, bytes),
        Event::Job(id, result) => session.job_done(id, result),
        Event::ParseDone(outcome) => session.parse_finished(outcome),
        Event::Image(load, result) => session.image_loaded(load, result),
        Event::Term(buf, input) => session.term_input(buf, input),
        Event::Msg(id, msg) => {
            let client = clients.get_mut(&id)?;
            match msg {
                ClientMsg::Hello {
                    cwd,
                    space,
                    files,
                    width,
                    height,
                    env,
                    cli,
                    graphics,
                    scroll_margins,
                    nested_mux,
                    multi_cursors,
                } => {
                    if !matches!(client.target, ClientTarget::Unattached) {
                        return None;
                    }
                    let width = width.min(MAX_DIM);
                    let height = height.min(MAX_DIM);
                    client.term_size = (width, height);
                    client.raw_env = env.clone();
                    client.raw_cli = cli.clone();
                    let (w, joined_existing) = if client.peer_context.is_some() {
                        session.attach_shared(&cwd, &space, width, height)
                    } else {
                        (session.attach(&cwd, &space, width, height), false)
                    };
                    if !joined_existing {
                        session.set_window_graphics(w, graphics);
                        session.set_window_scroll_caps(w, scroll_margins, nested_mux);
                        if let Some(win) = session.window_mut(w) {
                            win.multi_cursors = multi_cursors;
                        }
                        // Errors are shown on the window by set_overrides.
                        session.set_overrides(w, &env, &cli);
                    }
                    client.target = ClientTarget::Local(w);
                    client.last = None;
                    set_active_window_size(session, w, (width, height));
                    for f in files {
                        let path = normalize_path(&cwd, &f);
                        if let Err(e) = session.apply(w, Action::OpenFile { path, force: false }) {
                            session.push_error(w, format!("open {}: {e}", f.display()));
                        }
                    }
                }
                ClientMsg::ListSpaces => {
                    let _ = client.tx.try_send(ServerMsg::Spaces {
                        session: session.name.clone(),
                        spaces: session.local_space_infos(),
                    });
                }
                ClientMsg::PeerSpaces { label, peers } => match client.target {
                    ClientTarget::Local(_) | ClientTarget::Unattached => {
                        client.peer_context = Some((label, peers));
                    }
                    ClientTarget::Remote { .. } => {}
                },
                ClientMsg::Detach => {
                    if let ClientTarget::Local(w) = client.target {
                        client.target = ClientTarget::Unattached;
                        reset_client_frame(client);
                        detach_client_window(session, clients, id, w);
                    }
                }
                ClientMsg::Key(key) => match &client.target {
                    ClientTarget::Local(w) => {
                        let w = *w;
                        let is_proxy = client.peer_context.is_some();
                        set_active_window_size(session, w, client.term_size);
                        let saved = client.peer_context.clone().map(|(label, peers)| {
                            session.swap_window_peer_context(w, label, peers)
                        });
                        session.handle_key(w, key);
                        if let Some((label, peers)) = saved {
                            session.set_window_peer_context(w, label, peers);
                        }
                        if session.window(w).is_none_or(|win| !win.is_attached()) {
                            finish_client_detach(
                                session,
                                clients,
                                pending_attaches,
                                id,
                                w,
                                is_proxy,
                            );
                            return None;
                        }
                        return Some(id);
                    }
                    ClientTarget::Remote { conn, .. } => {
                        remotes.send(*conn, ClientMsg::Key(key));
                    }
                    ClientTarget::Unattached => {}
                },
                ClientMsg::Mouse(m) => match &client.target {
                    ClientTarget::Local(w) => {
                        let w = *w;
                        let is_proxy = client.peer_context.is_some();
                        set_active_window_size(session, w, client.term_size);
                        let saved = client.peer_context.clone().map(|(label, peers)| {
                            session.swap_window_peer_context(w, label, peers)
                        });
                        session.handle_mouse(w, m);
                        if let Some((label, peers)) = saved {
                            session.set_window_peer_context(w, label, peers);
                        }
                        if session.window(w).is_none_or(|win| !win.is_attached()) {
                            finish_client_detach(
                                session,
                                clients,
                                pending_attaches,
                                id,
                                w,
                                is_proxy,
                            );
                            return None;
                        }
                        return Some(id);
                    }
                    ClientTarget::Remote { conn, .. } => {
                        remotes.send(*conn, ClientMsg::Mouse(m));
                    }
                    ClientTarget::Unattached => {}
                },
                ClientMsg::Shutdown { force } => {
                    // The success reply is flushed by `shutdown`, which joins
                    // every writer before the server exits.
                    let error = session.try_shutdown(force).err();
                    let _ = client.tx.try_send(ServerMsg::Exit { error });
                }
                ClientMsg::Open {
                    cwd,
                    space,
                    files,
                    term_buf,
                } => {
                    let error = session
                        .open_from_terminal(term_buf.map(BufferId), &cwd, &space, &files)
                        .err();
                    let _ = client.tx.try_send(ServerMsg::Exit { error });
                }
                ClientMsg::Resize {
                    width,
                    height,
                    images_lost,
                } => {
                    let width = width.min(MAX_DIM);
                    let height = height.min(MAX_DIM);
                    client.term_size = (width, height);
                    match &mut client.target {
                        ClientTarget::Local(w) => {
                            let w = *w;
                            client.last = None;
                            if images_lost {
                                client.sent_images.clear();
                                client.last_images.clear();
                            }
                            set_active_window_size(session, w, (width, height));
                        }
                        ClientTarget::Remote {
                            conn,
                            width: cw,
                            height: ch,
                            ..
                        } => {
                            *cw = width;
                            *ch = height;
                            remotes.send(
                                *conn,
                                ClientMsg::Resize {
                                    width,
                                    height,
                                    images_lost,
                                },
                            );
                        }
                        ClientTarget::Unattached => {}
                    }
                }
            }
        }
    }
    None
}

/// Moves any client attached to `from` over to `to` after a space switch,
/// clearing its frame cache so the next render sends a full draw.
fn apply_window_switches(session: &mut Session, clients: &mut HashMap<ClientId, Client>) {
    for (from, to) in session.take_window_switches() {
        for client in clients.values_mut() {
            if client.target.local_window() == Some(from) {
                client.target = ClientTarget::Local(to);
                client.last = None;
                client.last_images.clear();
            }
        }
    }
}

/// Returns true when the session is finished and the server must shut down.
fn reconcile(session: &mut Session, clients: &mut HashMap<ClientId, Client>) -> bool {
    if session.is_finished() {
        return true;
    }
    apply_window_switches(session, clients);
    clients.retain(|_, c| match c.target {
        // A window that exists but is no longer attached was detached by
        // `:detach`; the window stays in the session.
        // Dropping its sender makes the writer send `Exit`.
        ClientTarget::Local(w) if session.window(w).is_none_or(|win| !win.is_attached()) => false,
        _ => true,
    });
    session.drop_stale_multis();
    session.prune_images();
    session.update_items();
    session.update_explorer_previews();
    session.expire_yank_flashes();
    session.expire_toasts();
    session.fire_cursor_moved();
    session.sync_scrolled_panes();
    session.fire_text_changed();
    session.update_syntax();
    session.update_lsp();
    session.update_terminals();
    crate::lua::fire_timers(session);
    for (w, primary, text) in session.take_clipboard_outbox() {
        for client in clients.values() {
            if client.target.local_window() == Some(w) {
                let _ = client.tx.try_send(ServerMsg::ClipboardSet {
                    primary,
                    text: text.clone(),
                });
            }
        }
    }
    for client in clients.values_mut() {
        let Some(w) = client.target.local_window() else {
            continue;
        };
        let mouse = session.window(w).is_none_or(|win| win.options.mouse);
        if client.last_mouse != mouse && client.tx.try_send(ServerMsg::MouseCapture(mouse)).is_ok()
        {
            client.last_mouse = mouse;
        }
        let saved_label = client
            .peer_context
            .as_ref()
            .and_then(|(l, _)| l.clone())
            .and_then(|label| {
                session
                    .window_mut(w)
                    .map(|win| win.peer_label.replace(label))
            });
        let saved_size = (client.term_size.0 > 0 && client.term_size.1 > 0)
            .then(|| {
                session.window_mut(w).map(|win| {
                    (
                        std::mem::replace(&mut win.width, client.term_size.0),
                        std::mem::replace(&mut win.height, client.term_size.1),
                    )
                })
            })
            .flatten();
        let frame = client.renderer.render_window(session, w);
        if let Some((pw, ph)) = saved_size
            && let Some(win) = session.window_mut(w)
        {
            win.width = pw;
            win.height = ph;
        }
        if let Some(prev) = saved_label
            && let Some(win) = session.window_mut(w)
        {
            win.peer_label = prev;
        }
        let clear = client.last.is_none();
        let win_caps = session
            .window(w)
            .map(|win| (win.scroll_margins, win.nested_mux, win.options.scroll_ops))
            .unwrap_or((false, false, false));
        let (scrolls, cells) = match &client.last {
            Some(prev)
                if !clear && prev.width == frame.grid.width && prev.height == frame.grid.height =>
            {
                let scrolls = if !win_caps.1 && win_caps.2 {
                    crate::render::detect_scroll_ops(
                        prev,
                        &frame.grid,
                        &frame.scroll_regions,
                        win_caps.0,
                    )
                } else {
                    Vec::new()
                };
                if scrolls.is_empty() {
                    (scrolls, frame.grid.diff(prev))
                } else {
                    let mut shifted = prev.clone();
                    for op in &scrolls {
                        shifted.shift(op.rect, op.by);
                    }
                    (scrolls, frame.grid.diff(&shifted))
                }
            }
            Some(prev) => (Vec::new(), frame.grid.diff(prev)),
            None => (Vec::new(), frame.grid.diff(&Grid::new(0, 0))),
        };
        let look = (frame.cursor_shape, frame.cursor_color, frame.cursor_blink);
        // The client deletes by image before re-placing, so an image is
        // (re-)uploaded when this terminal hasn't got it or its placement
        // changed. Ids no longer placed are forgotten (their data is gone
        // client-side), so re-placing later re-uploads.
        let mut uploads = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for p in &frame.images {
            let p_rect = crate::core::layout::Rect {
                x: p.x,
                y: p.y,
                width: p.cols,
                height: p.rows,
            };
            if scrolls.iter().any(|op| op.rect.intersects(p_rect)) {
                client.sent_images.remove(&p.id);
            }
            let changed = !client
                .last_images
                .iter()
                .any(|old| old.id == p.id && old == p);
            if (changed || !client.sent_images.contains(&p.id))
                && seen.insert(p.id)
                && let Some(data) = session.image_data(p.id)
            {
                uploads.push(crate::graphics::ImageUpload {
                    id: p.id,
                    data: (*data).clone(),
                });
            }
        }
        client
            .sent_images
            .retain(|id| frame.images.iter().any(|p| p.id == *id));
        let extra_colors = (frame.extra_cursor_fg, frame.extra_cursor_bg);
        if clear
            || !cells.is_empty()
            || !scrolls.is_empty()
            || frame.cursor != client.last_cursor
            || look != client.last_cursor_look
            || frame.images != client.last_images
            || frame.extra_cursors != client.last_extra_cursors
            || (!frame.extra_cursors.is_empty() && extra_colors != client.last_extra_cursor_colors)
            || !uploads.is_empty()
        {
            let upload_ids: Vec<u32> = uploads.iter().map(|u| u.id).collect();
            let sent = client.tx.try_send(ServerMsg::Draw {
                clear,
                cells,
                cursor: frame.cursor,
                cursor_shape: frame.cursor_shape,
                cursor_color: frame.cursor_color,
                cursor_blink: frame.cursor_blink,
                images: frame.images.clone(),
                uploads,
                scrolls,
                extra_cursors: frame.extra_cursors.clone(),
                extra_cursor_fg: frame.extra_cursor_fg,
                extra_cursor_bg: frame.extra_cursor_bg,
            });
            if let Err(mpsc::TrySendError::Full(_)) = sent {
                // Dropped: the client is behind, so the next draw is a full one.
                client.last = None;
                client.last_cursor = None;
                client.last_images.clear();
                continue;
            }
            client.sent_images.extend(upload_ids);
        }
        client.last_images = frame.images;
        client.last = Some(frame.grid);
        client.last_cursor = frame.cursor;
        client.last_cursor_look = look;
        client.last_extra_cursors = frame.extra_cursors;
        client.last_extra_cursor_colors = extra_colors;
    }
    false
}

/// Background installs, one child at a time: concurrent children would
/// race in the shared nvim-treesitter clone and dependency query dirs.
/// Requests wait in FIFO order; one already running or queued for the same
/// language is dropped.
struct InstallQueue<F: FnMut(&InstallRequest)> {
    spawn: F,
    running: Option<String>,
    pending: VecDeque<InstallRequest>,
}

impl<F: FnMut(&InstallRequest)> InstallQueue<F> {
    fn new(spawn: F) -> Self {
        InstallQueue {
            spawn,
            running: None,
            pending: VecDeque::new(),
        }
    }

    fn push(&mut self, req: InstallRequest) {
        if self.running.as_deref() == Some(req.lang.as_str())
            || self.pending.iter().any(|p| p.lang == req.lang)
        {
            return;
        }
        self.pending.push_back(req);
        self.start_next();
    }

    /// The install of `lang` ended: start the next one.
    fn finished(&mut self, lang: &str) {
        if self.running.as_deref() == Some(lang) {
            self.running = None;
            self.start_next();
        }
    }

    fn start_next(&mut self) {
        if self.running.is_some() {
            return;
        }
        if let Some(req) = self.pending.pop_front() {
            (self.spawn)(&req);
            self.running = Some(req.lang);
        }
    }
}

/// The arguments of `neo --install-grammar` for `req`: the language, then
/// every user grammar entry (`--grammar-spec LANG=TOML`), so entries from
/// Lua reach the child. The `=` forms keep a value from parsing as a flag.
fn install_args(req: &InstallRequest) -> Vec<OsString> {
    let mut args = vec![OsString::from(format!("--install-grammar={}", req.lang))];
    for (lang, spec) in &req.specs {
        match toml::to_string(spec) {
            Ok(text) => args.push(format!("--grammar-spec={lang}={text}").into()),
            Err(e) => eprintln!("treesitter: grammar {lang}: {e}"),
        }
    }
    args
}

/// Runs `neo --install-grammar` for `req` (this executable, no shell) on a
/// thread, which posts [`Event::InstallDone`] when it ends.
fn spawn_install(req: &InstallRequest, events: Sender<Event>) {
    eprintln!("installing grammar {}", req.lang);
    match std::env::current_exe() {
        Ok(exe) => spawn_install_with(exe, install_args(req), req.lang.clone(), events),
        Err(e) => {
            let _ = events.send(Event::InstallDone(
                req.lang.clone(),
                InstallOutcome::Failed(e.to_string()),
            ));
        }
    }
}

fn spawn_install_with(program: PathBuf, args: Vec<OsString>, lang: String, events: Sender<Event>) {
    thread::spawn(move || {
        let mut guard = InstallGuard::new(lang, events);
        let outcome = run_install_in(program.as_os_str(), &args, &mut guard.child);
        guard.finish(outcome);
    });
}

/// Runs the installer to completion. Its stdout goes to the server log
/// (stderr); its stderr is copied there line by line, keeping the last
/// non-blank line for a failure. Exit 0 is `Installed`, 3 `Unknown`, 4
/// `ToolMissing`.
#[cfg(test)]
fn run_install(program: &OsStr, args: &[OsString]) -> InstallOutcome {
    run_install_in(program, args, &mut None)
}

/// [`run_install`], holding the running child in `slot` until it has been
/// waited for, so an [`InstallGuard`] can wait for it after a panic.
fn run_install_in(program: &OsStr, args: &[OsString], slot: &mut Option<Child>) -> InstallOutcome {
    let spawned = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::from(io::stderr()))
        .stderr(Stdio::piped())
        .spawn();
    let child = match spawned {
        Ok(child) => slot.insert(child),
        Err(e) => return InstallOutcome::Failed(e.to_string()),
    };
    let mut last = String::new();
    if let Some(stderr) = child.stderr.take() {
        let mut reader = BufReader::new(stderr);
        let mut line = Vec::new();
        while matches!(reader.read_until(b'\n', &mut line), Ok(n) if n > 0) {
            let _ = io::stderr().write_all(&line);
            let text = String::from_utf8_lossy(&line);
            let text = text.trim();
            if !text.is_empty() {
                last = text.to_string();
            }
            line.clear();
        }
    }
    let waited = child.wait();
    *slot = None;
    match waited {
        Ok(status) => match status.code() {
            Some(0) => InstallOutcome::Installed,
            Some(3) => InstallOutcome::Unknown,
            Some(4) => InstallOutcome::ToolMissing(last),
            _ if !last.is_empty() => InstallOutcome::Failed(last),
            _ => InstallOutcome::Failed(status.to_string()),
        },
        Err(e) => InstallOutcome::Failed(e.to_string()),
    }
}

/// Sends a waiting thread's [`Event::InstallDone`]. If the thread panics
/// before sending, the drop sends `Failed` once the child (if started) has
/// exited, so the language never stays installing forever.
struct InstallGuard {
    lang: String,
    events: Sender<Event>,
    child: Option<Child>,
    sent: bool,
}

impl InstallGuard {
    fn new(lang: String, events: Sender<Event>) -> InstallGuard {
        InstallGuard {
            lang,
            events,
            child: None,
            sent: false,
        }
    }

    fn finish(mut self, outcome: InstallOutcome) {
        self.sent = true;
        let _ = self
            .events
            .send(Event::InstallDone(std::mem::take(&mut self.lang), outcome));
    }
}

impl Drop for InstallGuard {
    fn drop(&mut self) {
        if self.sent {
            return;
        }
        if let Some(mut child) = self.child.take() {
            let _ = child.wait();
        }
        let _ = self.events.send(Event::InstallDone(
            std::mem::take(&mut self.lang),
            InstallOutcome::Failed("installer thread panicked".into()),
        ));
    }
}

/// Tells every client to exit. Writers get `SHUTDOWN_GRACE` in total to
/// drain; a client that stopped reading then has its socket shut down,
/// which unblocks its writer.
fn shutdown(clients: HashMap<ClientId, Client>) {
    let mut writers = Vec::new();
    for (_, c) in clients {
        writers.push((c.writer, c.ctl));
        // c.tx dropped here: the writer drains, then sends `Exit`.
    }
    let deadline = std::time::Instant::now() + SHUTDOWN_GRACE;
    while std::time::Instant::now() < deadline && writers.iter().any(|(w, _)| !w.is_finished()) {
        thread::sleep(Duration::from_millis(10));
    }
    for (w, ctl) in writers {
        if !w.is_finished() {
            let _ = ctl.shutdown(std::net::Shutdown::Both);
        }
        let _ = w.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::session::{InstallOutcome, InstallRequest};

    fn sh(script: &str) -> InstallOutcome {
        run_install(
            Path::new("/bin/sh").as_os_str(),
            &["-c".into(), script.into()],
        )
    }

    #[test]
    fn snapshot_is_private_even_over_a_stale_temp_file() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("s.json");
        let stale = path.with_extension("json.tmp");
        std::fs::write(&stale, "old").unwrap();
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o644)).unwrap();
        Saver::new(path.clone()).save(&Session::new("t"));
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn install_exit_codes_map_to_outcomes() {
        assert_eq!(sh("echo progress; exit 0"), InstallOutcome::Installed);
        assert_eq!(sh("echo 'no source' >&2; exit 3"), InstallOutcome::Unknown);
        assert_eq!(
            sh("echo 'git not found' >&2; exit 4"),
            InstallOutcome::ToolMissing("git not found".into())
        );
        assert_eq!(
            sh("echo first >&2; echo 'git not found' >&2; exit 1"),
            InstallOutcome::Failed("git not found".into())
        );
        // A trailing blank line doesn't hide the message.
        assert_eq!(
            sh("printf 'boom\\n\\n' >&2; exit 2"),
            InstallOutcome::Failed("boom".into())
        );
        assert_eq!(
            sh("exit 1"),
            InstallOutcome::Failed("exit status: 1".into())
        );
    }

    #[test]
    fn spawn_error_is_a_failure() {
        let InstallOutcome::Failed(m) =
            run_install(Path::new("/nonexistent/neo-install").as_os_str(), &[])
        else {
            panic!("expected Failed");
        };
        assert!(m.contains("No such file"), "{m}");
    }

    #[test]
    fn panicking_installer_thread_still_reports() {
        let (tx, rx) = mpsc::channel();
        let guard = InstallGuard::new("neotest".into(), tx);
        let _ = thread::spawn(move || {
            let _guard = guard;
            panic!("boom");
        })
        .join();
        match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::InstallDone(lang, outcome) => {
                assert_eq!(lang, "neotest");
                assert_eq!(
                    outcome,
                    InstallOutcome::Failed("installer thread panicked".into())
                );
            }
            _ => panic!("expected InstallDone"),
        }
    }

    #[test]
    fn install_args_pass_every_spec() {
        let spec: crate::config::GrammarSpec =
            toml::from_str("url = \"https://example.invalid/b\"\nrequires = [\"c\"]\n").unwrap();
        let req = InstallRequest {
            lang: "neotest".into(),
            specs: vec![("base".into(), spec.clone())],
        };
        let args = install_args(&req);
        assert_eq!(args[0], "--install-grammar=neotest");
        let arg = args[1].to_str().unwrap();
        let back = crate::install::parse_grammar_spec(arg.strip_prefix("--grammar-spec=").unwrap());
        assert_eq!(back, Ok(("base".to_string(), spec)));
        assert_eq!(args.len(), 2);
    }

    #[test]
    fn install_queue_runs_one_child_at_a_time() {
        let (tx, rx) = mpsc::channel();
        let spawned = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = spawned.clone();
        let mut q = InstallQueue::new(move |req: &InstallRequest| {
            log.borrow_mut().push(req.lang.clone());
            spawn_install_with(
                Path::new("/bin/sh").into(),
                vec!["-c".into(), "exit 0".into()],
                req.lang.clone(),
                tx.clone(),
            );
        });
        let req = |l: &str| InstallRequest {
            lang: l.into(),
            specs: Vec::new(),
        };
        q.push(req("a"));
        q.push(req("b"));
        q.push(req("a")); // running: dropped
        q.push(req("b")); // queued: dropped
        assert_eq!(*spawned.borrow(), ["a"]);
        let Event::InstallDone(lang, outcome) = rx.recv_timeout(Duration::from_secs(10)).unwrap()
        else {
            panic!("expected InstallDone");
        };
        assert_eq!((lang.as_str(), outcome), ("a", InstallOutcome::Installed));
        q.finished("zz"); // not the running one: ignored
        assert_eq!(*spawned.borrow(), ["a"]);
        q.finished(&lang);
        assert_eq!(*spawned.borrow(), ["a", "b"]);
        let Event::InstallDone(lang, _) = rx.recv_timeout(Duration::from_secs(10)).unwrap() else {
            panic!("expected InstallDone");
        };
        assert_eq!(lang, "b");
        q.finished(&lang);
        assert_eq!(*spawned.borrow(), ["a", "b"]);
        assert!(q.running.is_none() && q.pending.is_empty());
    }

    #[test]
    fn install_done_is_sent_on_the_event_channel() {
        let (tx, rx) = mpsc::channel();
        spawn_install_with(
            Path::new("/bin/sh").into(),
            vec!["-c".into(), "exit 3".into()],
            "neotest".into(),
            tx,
        );
        match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Event::InstallDone(lang, outcome) => {
                assert_eq!(lang, "neotest");
                assert_eq!(outcome, InstallOutcome::Unknown);
            }
            _ => panic!("expected InstallDone"),
        }
    }

    #[test]
    fn run_job_handles_stdout_stdin_and_timeout() {
        use std::sync::atomic::AtomicBool;
        let ok = run_job(crate::core::session::JobRequest {
            id: 1,
            cmd: vec!["/bin/sh".into(), "-c".into(), "cat; echo err >&2".into()],
            cwd: None,
            stdin: Some(b"hello stdin\n".to_vec()),
            stdin_open: false,
            stream_stdout: false,
            stream_stderr: false,
            env: vec![],
            timeout: Some(Duration::from_secs(5)),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        assert_eq!(ok.status, 0);
        assert!(!ok.timed_out);
        assert_eq!(String::from_utf8_lossy(&ok.stdout), "hello stdin\n");
        assert_eq!(String::from_utf8_lossy(&ok.stderr), "err\n");

        let slow = run_job(crate::core::session::JobRequest {
            id: 2,
            cmd: vec!["/bin/sleep".into(), "5".into()],
            cwd: None,
            stdin: None,
            stdin_open: false,
            stream_stdout: false,
            stream_stderr: false,
            env: vec![],
            timeout: Some(Duration::from_millis(30)),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        assert!(slow.timed_out);

        // A grandchild holding the pipes dies with its group, so the reader
        // joins do not wait for it.
        let t0 = Instant::now();
        let grand = run_job(crate::core::session::JobRequest {
            id: 3,
            cmd: vec!["/bin/sh".into(), "-c".into(), "sleep 4 & sleep 10".into()],
            cwd: None,
            stdin: None,
            stdin_open: false,
            stream_stdout: false,
            stream_stderr: false,
            env: vec![],
            timeout: Some(Duration::from_millis(100)),
            cancel: Arc::new(AtomicBool::new(false)),
        });
        assert!(grand.timed_out);
        assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
    }

    #[test]
    fn unreadable_session_file_is_moved_aside() {
        let tmp = tempfile::tempdir().unwrap();
        let mut server = Server::bind(&tmp.path().join("sock"), "t").unwrap();
        let path = tmp.path().join("t.json");
        std::fs::write(&path, b"not json {").unwrap();
        server.persist_to(path.clone());
        assert!(!path.exists());
        let bad: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.to_string_lossy().contains("t.json.bad-"))
            .collect();
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert_eq!(std::fs::read(&bad[0]).unwrap(), b"not json {");
    }

    #[test]
    fn terminal_output_bursts_merge_into_one_event() {
        use crate::core::ids::BufferId;
        use crate::term::TermIn;
        let (a, b) = (BufferId(1), BufferId(2));
        let mut pending = Vec::new();
        for i in 0..1000u32 {
            let chunk = vec![b'0' + (i % 10) as u8; 4096];
            assert!(merge_output(&mut pending, Event::Term(a, TermIn::Output(chunk))).is_none());
        }
        assert!(
            merge_output(&mut pending, Event::Term(b, TermIn::Output(b"x".to_vec()))).is_none()
        );
        // Anything else is handed back, so it runs after the flushed output.
        let exited = merge_output(&mut pending, Event::Term(a, TermIn::Exited(Some(0))));
        assert!(matches!(exited, Some(Event::Term(_, TermIn::Exited(_)))));
        assert_eq!(pending.len(), 2);
        let Event::Term(id, TermIn::Output(bytes)) = &pending[0] else {
            panic!("expected terminal output");
        };
        assert_eq!(*id, a);
        assert_eq!(bytes.len(), 4096 * 1000);
        assert_eq!(bytes[4096 * 999], b'9');
    }

    #[test]
    fn a_client_that_never_reads_gets_a_bounded_queue() {
        let tmp = tempfile::tempdir().unwrap();
        let mut session = Session::new("t");
        let w = session.attach(
            tmp.path(),
            &crate::core::session::SpaceRequest::Auto,
            40,
            10,
        );
        let (ctl, _peer) = UnixStream::pair().unwrap();
        let (tx, rx) = mpsc::sync_channel(CLIENT_QUEUE);
        let mut clients = HashMap::new();
        clients.insert(
            1,
            Client {
                target: ClientTarget::Local(w),
                peer_context: None,
                term_size: (40, 10),
                raw_env: Vec::new(),
                raw_cli: Vec::new(),
                tx,
                writer: thread::spawn(|| {}),
                ctl,
                last: None,
                last_cursor: None,
                last_cursor_look: (CursorShape::default(), Color::Reset, false),
                last_extra_cursors: Vec::new(),
                last_extra_cursor_colors: (Color::Reset, Color::Reset),
                last_mouse: true,
                sent_images: std::collections::HashSet::new(),
                last_images: Vec::new(),
                renderer: crate::render::Renderer::new(),
            },
        );
        for _ in 0..1_000 {
            clients.get_mut(&1).unwrap().last = None;
            assert!(!reconcile(&mut session, &mut clients));
        }
        assert_eq!(rx.try_iter().count(), CLIENT_QUEUE);
        // The frame that did not fit forces a full draw next time.
        assert!(clients[&1].last.is_none());
    }

    /// A client whose queue is full when it is detached still reads every
    /// queued frame and then `Exit`, so it quits cleanly once it resumes.
    #[test]
    fn a_detached_client_with_a_full_queue_still_gets_exit() {
        let tmp = tempfile::tempdir().unwrap();
        let mut session = Session::new("t");
        let w = session.attach(
            tmp.path(),
            &crate::core::session::SpaceRequest::Auto,
            40,
            10,
        );
        let (ctl, _ctl_peer) = UnixStream::pair().unwrap();
        let (tx, rx) = mpsc::sync_channel(CLIENT_QUEUE);
        for _ in 0..CLIENT_QUEUE {
            tx.try_send(ServerMsg::ClipboardSet {
                primary: false,
                text: String::new(),
            })
            .unwrap();
        }
        let mut clients = HashMap::new();
        clients.insert(
            1,
            Client {
                target: ClientTarget::Local(w),
                peer_context: None,
                term_size: (40, 10),
                raw_env: Vec::new(),
                raw_cli: Vec::new(),
                tx,
                writer: thread::spawn(|| {}),
                ctl,
                last: None,
                last_cursor: None,
                last_cursor_look: (CursorShape::default(), Color::Reset, false),
                last_extra_cursors: Vec::new(),
                last_extra_cursor_colors: (Color::Reset, Color::Reset),
                last_mouse: true,
                sent_images: std::collections::HashSet::new(),
                last_images: Vec::new(),
                renderer: crate::render::Renderer::new(),
            },
        );
        session.detach(w);
        assert!(!reconcile(&mut session, &mut clients));
        assert!(clients.is_empty());
        let (stream, mut peer) = UnixStream::pair().unwrap();
        let writer = thread::spawn(move || client_writer(rx, stream));
        let mut msgs = Vec::new();
        while let Ok(Some(m)) = read_msg::<ServerMsg>(&mut peer) {
            msgs.push(m);
        }
        writer.join().unwrap();
        assert_eq!(msgs.len(), CLIENT_QUEUE + 1);
        assert!(matches!(msgs.last(), Some(ServerMsg::Exit { error: None })));
    }
}
