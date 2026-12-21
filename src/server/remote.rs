//! Hub-side transport manager for remote `neo` server connections.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread;

use crate::client::spawn_ssh_stdio;
use crate::core::remote::{PeerSpace, RemoteSpec};
use crate::protocol::{ClientMsg, PROTOCOL_VERSION, ServerMsg, read_msg, write_msg};
use crate::server::{ClientId, Event};

pub type ConnId = u64;

const REMOTE_QUEUE: usize = 64;

pub enum RemoteEvent {
    Connected {
        conn: ConnId,
        name: String,
        session: String,
    },
    Msg(ConnId, ServerMsg),
    Gone {
        conn: ConnId,
        name: String,
        error: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnState {
    Connecting,
    Standby,
    Attached(ClientId),
}

pub struct RemoteConn {
    pub name: String,
    pub tx: SyncSender<ClientMsg>,
    pub state: ConnState,
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
    pub last_peer_context: Option<(Option<String>, Vec<PeerSpace>)>,
    pub remote_session: Option<String>,
}

impl RemoteConn {
    fn kill_child(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.child.lock()
            && let Some(mut c) = guard.take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

pub struct RemoteProcs {
    next_id: ConnId,
    conns: HashMap<ConnId, RemoteConn>,
    events: Sender<Event>,
}

impl RemoteProcs {
    pub fn new(events: Sender<Event>) -> Self {
        Self {
            next_id: 1,
            conns: HashMap::new(),
            events,
        }
    }

    pub fn connect(&mut self, name: String, spec: RemoteSpec) -> ConnId {
        let conn = self.next_id;
        self.next_id += 1;
        let (tx, rx) = mpsc::sync_channel::<ClientMsg>(REMOTE_QUEUE);
        let child = Arc::new(Mutex::new(None));
        let cancelled = Arc::new(AtomicBool::new(false));
        let events = self.events.clone();
        let entry = RemoteConn {
            name: name.clone(),
            tx,
            state: ConnState::Connecting,
            child: Arc::clone(&child),
            cancelled: Arc::clone(&cancelled),
            last_peer_context: None,
            remote_session: None,
        };
        self.conns.insert(conn, entry);

        thread::spawn(move || {
            let spawned =
                spawn_ssh_stdio(&spec.host, &spec.session, spec.command.as_deref(), false);
            let mut proc = match spawned {
                Ok(c) => c,
                Err(e) => {
                    let _ = events.send(Event::Remote(RemoteEvent::Gone {
                        conn,
                        name,
                        error: format!("failed to spawn ssh: {e}"),
                    }));
                    return;
                }
            };
            if cancelled.load(Ordering::SeqCst) {
                let _ = proc.kill();
                let _ = proc.wait();
                return;
            }
            let Some(stdin) = proc.stdin.take() else {
                let _ = proc.kill();
                let _ = proc.wait();
                let _ = events.send(Event::Remote(RemoteEvent::Gone {
                    conn,
                    name,
                    error: "ssh stdin unavailable".into(),
                }));
                return;
            };
            let Some(stdout) = proc.stdout.take() else {
                let _ = proc.kill();
                let _ = proc.wait();
                let _ = events.send(Event::Remote(RemoteEvent::Gone {
                    conn,
                    name,
                    error: "ssh stdout unavailable".into(),
                }));
                return;
            };
            let last_stderr = Arc::new(Mutex::new(String::new()));
            if let Some(stderr) = proc.stderr.take() {
                let slot = Arc::clone(&last_stderr);
                thread::spawn(move || {
                    let reader = BufReader::new(stderr);
                    for line in reader.lines().map_while(Result::ok) {
                        let trimmed = line.trim();
                        if !trimmed.is_empty()
                            && let Ok(mut g) = slot.lock()
                        {
                            *g = trimmed.to_string();
                        }
                    }
                });
            }
            if let Ok(mut g) = child.lock() {
                *g = Some(proc);
            }
            if cancelled.load(Ordering::SeqCst) {
                if let Ok(mut g) = child.lock()
                    && let Some(mut c) = g.take()
                {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                return;
            }
            run_remote_io(
                conn,
                name,
                spec.session,
                stdout,
                stdin,
                rx,
                child,
                cancelled,
                last_stderr,
                events,
            );
        });

        conn
    }

    #[cfg(test)]
    pub(crate) fn connect_stream<R, W>(
        &mut self,
        name: String,
        spec: RemoteSpec,
        reader: R,
        writer: W,
    ) -> ConnId
    where
        R: Read + Send + 'static,
        W: Write + Send + 'static,
    {
        let conn = self.next_id;
        self.next_id += 1;
        let (tx, rx) = mpsc::sync_channel::<ClientMsg>(REMOTE_QUEUE);
        let child = Arc::new(Mutex::new(None));
        let cancelled = Arc::new(AtomicBool::new(false));
        let events = self.events.clone();
        let cancelled_for_io = Arc::clone(&cancelled);
        self.conns.insert(
            conn,
            RemoteConn {
                name: name.clone(),
                tx,
                state: ConnState::Connecting,
                child: Arc::clone(&child),
                cancelled,
                last_peer_context: None,
                remote_session: None,
            },
        );
        let last_stderr = Arc::new(Mutex::new(String::new()));
        thread::spawn(move || {
            run_remote_io(
                conn,
                name,
                spec.session,
                reader,
                writer,
                rx,
                child,
                cancelled_for_io,
                last_stderr,
                events,
            );
        });
        conn
    }

    pub fn send(&self, conn: ConnId, msg: ClientMsg) -> bool {
        self.conns
            .get(&conn)
            .is_some_and(|c| c.tx.try_send(msg).is_ok())
    }

    pub fn disconnect(&mut self, name: &str) -> Vec<(ConnId, Option<ClientId>)> {
        let ids: Vec<ConnId> = self
            .conns
            .iter()
            .filter(|(_, c)| c.name == name)
            .map(|(id, _)| *id)
            .collect();
        let mut out = Vec::new();
        for id in ids {
            if let Some(c) = self.conns.remove(&id) {
                let attached = match c.state {
                    ConnState::Attached(cid) => Some(cid),
                    _ => None,
                };
                c.kill_child();
                out.push((id, attached));
            }
        }
        out
    }

    pub fn refresh(&self, name: &str) {
        if let Some(c) = self
            .conns
            .values()
            .find(|c| c.name == name && !matches!(c.state, ConnState::Connecting))
        {
            let _ = c.tx.try_send(ClientMsg::ListSpaces);
        }
    }

    pub fn refresh_all(&self) {
        let mut seen = std::collections::HashSet::new();
        for c in self.conns.values() {
            if !matches!(c.state, ConnState::Connecting) && seen.insert(c.name.as_str()) {
                let _ = c.tx.try_send(ClientMsg::ListSpaces);
            }
        }
    }

    pub fn standby_conn(&self, name: &str) -> Option<ConnId> {
        self.conns
            .iter()
            .find(|(_, c)| c.name == name && c.state == ConnState::Standby)
            .map(|(id, _)| *id)
    }

    pub fn is_connecting(&self, name: &str) -> bool {
        self.conns
            .values()
            .any(|c| c.name == name && c.state == ConnState::Connecting)
    }

    pub fn has_conn(&self, name: &str) -> bool {
        self.conns.values().any(|c| c.name == name)
    }

    pub fn set_attached(&mut self, conn: ConnId, client_id: ClientId) {
        if let Some(c) = self.conns.get_mut(&conn) {
            c.state = ConnState::Attached(client_id);
        }
    }

    pub fn set_standby(&mut self, conn: ConnId) {
        if let Some(c) = self.conns.get_mut(&conn) {
            c.state = ConnState::Standby;
            c.last_peer_context = None;
        }
    }

    pub fn attached_conns(&self) -> Vec<(ConnId, String, ClientId)> {
        self.conns
            .iter()
            .filter_map(|(id, c)| match c.state {
                ConnState::Attached(cid) => Some((*id, c.name.clone(), cid)),
                _ => None,
            })
            .collect()
    }

    pub fn get(&self, conn: ConnId) -> Option<&RemoteConn> {
        self.conns.get(&conn)
    }

    pub fn get_mut(&mut self, conn: ConnId) -> Option<&mut RemoteConn> {
        self.conns.get_mut(&conn)
    }

    pub fn remove(&mut self, conn: ConnId) -> Option<RemoteConn> {
        let c = self.conns.remove(&conn)?;
        c.kill_child();
        Some(c)
    }

    pub fn shutdown(&mut self) {
        let conns: Vec<RemoteConn> = self.conns.drain().map(|(_, c)| c).collect();
        for c in conns {
            c.kill_child();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_remote_io<R, W>(
    conn: ConnId,
    name: String,
    session: String,
    mut reader: R,
    mut writer: W,
    rx: Receiver<ClientMsg>,
    child: Arc<Mutex<Option<Child>>>,
    cancelled: Arc<AtomicBool>,
    last_stderr: Arc<Mutex<String>>,
    events: Sender<Event>,
) where
    R: Read + Send + 'static,
    W: Write + Send + 'static,
{
    let stderr_tail = |base: String| -> String {
        let tail = last_stderr
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        if tail.is_empty() {
            base
        } else if base.is_empty() {
            tail
        } else {
            format!("{base}: {tail}")
        }
    };

    let write_ver = writer
        .write_all(&PROTOCOL_VERSION.to_le_bytes())
        .and_then(|()| writer.flush());
    if let Err(e) = write_ver {
        let _ = events.send(Event::Remote(RemoteEvent::Gone {
            conn,
            name,
            error: stderr_tail(e.to_string()),
        }));
        return;
    }
    let mut ver_buf = [0u8; 4];
    if let Err(e) = reader.read_exact(&mut ver_buf) {
        let _ = events.send(Event::Remote(RemoteEvent::Gone {
            conn,
            name,
            error: stderr_tail(e.to_string()),
        }));
        return;
    }
    let peer = u32::from_le_bytes(ver_buf);
    if peer != PROTOCOL_VERSION {
        let _ = events.send(Event::Remote(RemoteEvent::Gone {
            conn,
            name,
            error: format!(
                "protocol mismatch: peer {peer}, ours {PROTOCOL_VERSION}; update neo on the remote"
            ),
        }));
        return;
    }

    if write_msg(&mut writer, &ClientMsg::ListSpaces).is_err() {
        let _ = events.send(Event::Remote(RemoteEvent::Gone {
            conn,
            name,
            error: stderr_tail("failed to request spaces".into()),
        }));
        return;
    }
    if events
        .send(Event::Remote(RemoteEvent::Connected {
            conn,
            name: name.clone(),
            session,
        }))
        .is_err()
    {
        return;
    }

    let child_for_writer = Arc::clone(&child);
    let _writer_thread = thread::spawn(move || {
        for msg in rx {
            if write_msg(&mut writer, &msg).is_err() {
                break;
            }
        }
        drop(writer);
        if let Ok(mut g) = child_for_writer.lock()
            && let Some(mut c) = g.take()
        {
            let _ = c.kill();
            let _ = c.wait();
        }
    });

    let err_msg = loop {
        match read_msg::<ServerMsg>(&mut reader) {
            Ok(Some(msg)) => {
                if events
                    .send(Event::Remote(RemoteEvent::Msg(conn, msg)))
                    .is_err()
                {
                    break String::new();
                }
            }
            Ok(None) => break stderr_tail("remote closed connection".into()),
            Err(e) => break stderr_tail(e.to_string()),
        }
    };

    if let Ok(mut g) = child.lock()
        && let Some(mut c) = g.take()
    {
        let _ = c.kill();
        let _ = c.wait();
    }
    if !err_msg.is_empty() && !cancelled.load(Ordering::SeqCst) {
        let _ = events.send(Event::Remote(RemoteEvent::Gone {
            conn,
            name,
            error: err_msg,
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;

    #[test]
    fn connect_stream_handshakes_and_lists_spaces() {
        let (ev_tx, ev_rx) = mpsc::channel();
        let mut procs = RemoteProcs::new(ev_tx);
        let (a, mut b) = UnixStream::pair().unwrap();
        let a_read = a.try_clone().unwrap();
        let conn = procs.connect_stream("dev".into(), RemoteSpec::new("dev"), a_read, a);

        // Simulate remote server handshake + ListSpaces reply.
        crate::protocol::handshake(&mut b).unwrap();
        assert_eq!(
            read_msg::<ClientMsg>(&mut b).unwrap(),
            Some(ClientMsg::ListSpaces)
        );
        write_msg(
            &mut b,
            &ServerMsg::Spaces {
                session: "work".into(),
                spaces: vec![],
            },
        )
        .unwrap();

        match ev_rx.recv().unwrap() {
            Event::Remote(RemoteEvent::Connected { conn: c, name, .. }) => {
                assert_eq!(c, conn);
                assert_eq!(name, "dev");
            }
            _ => panic!("expected Connected"),
        }
        match ev_rx.recv().unwrap() {
            Event::Remote(RemoteEvent::Msg(c, ServerMsg::Spaces { session, spaces })) => {
                assert_eq!(c, conn);
                assert_eq!(session, "work");
                assert!(spaces.is_empty());
            }
            _ => panic!("expected Spaces"),
        }
        drop(b);
        procs.shutdown();
    }
}
