use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::core::action::Action;
use crate::core::ids::WindowId;
use crate::core::session::Session;
use crate::paths::normalize_path;
use crate::protocol::{ClientMsg, ServerMsg, handshake, read_msg, write_msg};
use crate::render::{CursorShape, Grid, render_window};

/// Client-supplied sizes are untrusted; `Grid::new` allocates w*h cells.
const MAX_DIM: u16 = 1024;
/// A client that stops reading must not block server shutdown forever.
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

type ClientId = u64;

enum Event {
    Connected(ClientId, Sender<ServerMsg>, JoinHandle<()>),
    Msg(ClientId, ClientMsg),
    Gone(ClientId),
}

struct Client {
    window: Option<WindowId>,
    tx: Sender<ServerMsg>,
    writer: JoinHandle<()>,
    last: Option<Grid>,
    last_cursor: Option<(u16, u16)>,
    last_cursor_shape: CursorShape,
}

pub struct Server {
    listener: UnixListener,
    socket: PathBuf,
    session: Session,
    /// Held for the server's lifetime; the lock is released on drop/exit.
    _lock: File,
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
            _lock: lock,
        })
    }

    pub fn run(self) -> io::Result<()> {
        let Server {
            listener,
            socket,
            mut session,
            _lock,
        } = self;
        let (events_tx, events) = mpsc::channel::<Event>();
        // The accept thread may stay blocked in accept() after run returns.
        thread::spawn(move || accept_loop(listener, events_tx));

        let mut clients: HashMap<ClientId, Client> = HashMap::new();
        while let Ok(event) = events.recv() {
            handle_event(&mut session, &mut clients, event);
            if reconcile(&mut session, &mut clients) {
                break;
            }
        }
        // Unlink first: a client told "done" must not find the dying server.
        let _ = std::fs::remove_file(&socket);
        shutdown(clients);
        Ok(())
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
    let Ok(mut write_stream) = stream.try_clone() else {
        return;
    };
    let _ = write_stream.set_write_timeout(Some(WRITE_TIMEOUT));
    let (tx, rx): (Sender<ServerMsg>, Receiver<ServerMsg>) = mpsc::channel();
    let writer = thread::spawn(move || {
        for msg in rx {
            if write_msg(&mut write_stream, &msg).is_err() {
                break;
            }
        }
        // Unblocks the reader if the client has not closed its end yet.
        let _ = write_stream.shutdown(std::net::Shutdown::Both);
    });
    if events.send(Event::Connected(id, tx, writer)).is_err() {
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

fn handle_event(session: &mut Session, clients: &mut HashMap<ClientId, Client>, event: Event) {
    match event {
        Event::Connected(id, tx, writer) => {
            clients.insert(
                id,
                Client {
                    window: None,
                    tx,
                    writer,
                    last: None,
                    last_cursor: None,
                    last_cursor_shape: CursorShape::default(),
                },
            );
        }
        Event::Gone(id) => {
            if let Some(client) = clients.remove(&id)
                && let Some(w) = client.window
                && session.window(w).is_some()
            {
                session.detach(w);
            }
        }
        Event::Msg(id, msg) => {
            let Some(client) = clients.get_mut(&id) else {
                return;
            };
            match msg {
                ClientMsg::Hello {
                    cwd,
                    space,
                    files,
                    width,
                    height,
                    env,
                    cli,
                } => {
                    if client.window.is_some() {
                        return;
                    }
                    let w = session.attach(&cwd, &space, width.min(MAX_DIM), height.min(MAX_DIM));
                    client.window = Some(w);
                    // Errors are shown on the window by set_overrides.
                    session.set_overrides(w, &env, &cli);
                    client.last = None;
                    for f in files {
                        let path = normalize_path(&cwd, &f);
                        if let Err(e) = session.apply(w, Action::OpenFile { path, force: false }) {
                            session.push_error(w, format!("open {}: {e}", f.display()));
                        }
                    }
                }
                ClientMsg::Key(key) => {
                    let Some(w) = client.window else { return };
                    session.handle_key(w, key);
                }
                ClientMsg::Shutdown { force } => {
                    // The success reply is flushed by `shutdown`, which joins
                    // every writer before the server exits.
                    let error = session.try_shutdown(force).err();
                    let _ = client.tx.send(ServerMsg::Exit { error });
                }
                ClientMsg::Resize { width, height } => {
                    let Some(w) = client.window else { return };
                    session.resize(w, width.min(MAX_DIM), height.min(MAX_DIM));
                    client.last = None;
                }
            }
        }
    }
}

/// Returns true when the session is finished and the server must shut down.
fn reconcile(session: &mut Session, clients: &mut HashMap<ClientId, Client>) -> bool {
    if session.is_finished() {
        return true;
    }
    clients.retain(|_, c| match c.window {
        // A window that exists but is no longer attached was detached by
        // `:detach`; the window stays in the session.
        Some(w) if session.window(w).is_none_or(|win| !win.is_attached()) => {
            let _ = c.tx.send(ServerMsg::Exit { error: None });
            false
        }
        _ => true,
    });
    session.update_syntax();
    for client in clients.values_mut() {
        let Some(w) = client.window else { continue };
        let frame = render_window(session, w);
        let clear = client.last.is_none();
        let cells = match &client.last {
            Some(prev) => frame.grid.diff(prev),
            None => frame.grid.diff(&Grid::new(0, 0)),
        };
        if clear
            || !cells.is_empty()
            || frame.cursor != client.last_cursor
            || frame.cursor_shape != client.last_cursor_shape
        {
            let _ = client.tx.send(ServerMsg::Draw {
                clear,
                cells,
                cursor: frame.cursor,
                cursor_shape: frame.cursor_shape,
            });
        }
        client.last = Some(frame.grid);
        client.last_cursor = frame.cursor;
        client.last_cursor_shape = frame.cursor_shape;
    }
    false
}

fn shutdown(clients: HashMap<ClientId, Client>) {
    let mut writers = Vec::new();
    for (_, c) in clients {
        let _ = c.tx.send(ServerMsg::Exit { error: None });
        writers.push(c.writer);
        // c.tx dropped here, which ends the writer once it drains.
    }
    for w in writers {
        let _ = w.join();
    }
}
