use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::Duration;

use neo::core::key::Key;
use neo::core::session::SpaceRequest;
use neo::protocol::{ClientMsg, PROTOCOL_VERSION, ServerMsg, handshake, read_msg, write_msg};
use neo::render::Grid;
use neo::server::Server;

fn start(dir: &Path) -> (PathBuf, JoinHandle<std::io::Result<()>>) {
    let sock = dir.join("s.sock");
    let server = Server::bind(&sock, "t").unwrap();
    let h = std::thread::spawn(move || server.run());
    (sock, h)
}

fn proj(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::create_dir_all(p.join(".git")).unwrap();
    p.canonicalize().unwrap()
}

struct TestClient {
    stream: UnixStream,
    grid: Grid,
}

impl TestClient {
    fn connect(sock: &Path, cwd: &Path, space: SpaceRequest, files: &[&str]) -> TestClient {
        Self::connect_sized(sock, cwd, space, files, 80, 24)
    }

    fn connect_sized(
        sock: &Path,
        cwd: &Path,
        space: SpaceRequest,
        files: &[&str],
        width: u16,
        height: u16,
    ) -> TestClient {
        let mut stream = UnixStream::connect(sock).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        handshake(&mut stream).unwrap();
        write_msg(
            &mut stream,
            &ClientMsg::Hello {
                cwd: cwd.to_path_buf(),
                space,
                files: files.iter().map(PathBuf::from).collect(),
                width,
                height,
            },
        )
        .unwrap();
        TestClient {
            stream,
            grid: Grid::new(0, 0),
        }
    }

    fn send_key(&mut self, k: Key) {
        write_msg(&mut self.stream, &ClientMsg::Key(k)).unwrap();
    }

    fn send_keys(&mut self, ks: &[Key]) {
        for k in ks {
            self.send_key(*k);
        }
    }

    fn recv(&mut self) -> ServerMsg {
        read_msg::<ServerMsg>(&mut self.stream)
            .expect("read failed")
            .expect("unexpected EOF")
    }

    /// Receive one Draw, apply it to the local grid, return the grid.
    fn expect_draw(&mut self) -> Grid {
        match self.recv() {
            ServerMsg::Draw { clear, cells, .. } => {
                if clear {
                    let w = cells.iter().map(|c| c.x + 1).max().unwrap_or(0);
                    let h = cells.iter().map(|c| c.y + 1).max().unwrap_or(0);
                    self.grid = Grid::new(w, h);
                }
                for c in cells {
                    self.grid.set(c.x, c.y, &c.cell.symbol);
                }
                self.grid.clone()
            }
            other => panic!("expected Draw, got {other:?}"),
        }
    }

    fn recv_until_exit(&mut self) -> Result<(), String> {
        loop {
            match read_msg::<ServerMsg>(&mut self.stream) {
                Ok(Some(ServerMsg::Exit { error: None })) => return Ok(()),
                Ok(Some(ServerMsg::Exit { error: Some(e) })) => return Err(e),
                Ok(Some(_)) => {}
                Ok(None) => return Err("eof before exit".into()),
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

#[test]
fn first_message_is_full_clear_draw() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let cwd = proj(tmp.path(), "a");
    let mut c = TestClient::connect(&sock, &cwd, SpaceRequest::Auto, &[]);
    assert!(matches!(c.recv(), ServerMsg::Draw { clear: true, .. }));
}

#[test]
fn hello_size_is_clamped() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let cwd = proj(tmp.path(), "a");
    let mut c = TestClient::connect_sized(&sock, &cwd, SpaceRequest::Auto, &[], 65535, 65535);
    match c.recv() {
        ServerMsg::Draw {
            clear: true, cells, ..
        } => {
            let maxx = cells.iter().map(|c| c.x).max().unwrap();
            let maxy = cells.iter().map(|c| c.y).max().unwrap();
            assert_eq!((maxx, maxy), (1023, 1023));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn close_space_exits_all_clients_in_space_only() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "proj_a");
    let b = proj(tmp.path(), "proj_b");
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    let mut c2 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    let mut c3 = TestClient::connect(&sock, &b, SpaceRequest::Auto, &[]);
    c1.expect_draw();
    c2.expect_draw();
    c3.expect_draw();
    c1.send_keys(&[Key::ctrl('w'), Key::char('X')]);
    for c in [&mut c1, &mut c2] {
        assert!(c.recv_until_exit().is_ok());
    }
    c3.send_keys(&[Key::ctrl('w'), Key::char('v')]);
    assert!(matches!(c3.recv(), ServerMsg::Draw { .. }));
}

#[test]
fn quit_session_exits_everyone_and_removes_socket() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let b = proj(tmp.path(), "b");
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    let mut c2 = TestClient::connect(&sock, &b, SpaceRequest::Auto, &[]);
    c1.expect_draw();
    c2.expect_draw();
    c1.send_keys(&[Key::ctrl('w'), Key::char('Z')]);
    assert!(c1.recv_until_exit().is_ok());
    assert!(c2.recv_until_exit().is_ok());
    h.join().unwrap().unwrap();
    assert!(!sock.exists());
}

#[test]
fn disconnect_detaches_and_reattach_restores_layout() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    c1.expect_draw();
    c1.send_keys(&[Key::ctrl('w'), Key::char('v')]);
    c1.expect_draw();
    // The server's writer closes only after it has handled our Gone, so EOF
    // here means the detach has been processed.
    c1.stream.shutdown(std::net::Shutdown::Write).unwrap();
    loop {
        match read_msg::<ServerMsg>(&mut c1.stream) {
            Ok(Some(_)) => {}
            Ok(None) => break,
            Err(e) => panic!("{e}"),
        }
    }
    let mut c2 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    let g = c2.expect_draw();
    assert!(g.lines()[0].contains('│'));
}

#[test]
fn open_file_from_hello() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    std::fs::write(a.join("f.txt"), "hello\nworld\n").unwrap();
    let mut c = TestClient::connect(&sock, &a, SpaceRequest::Auto, &["f.txt"]);
    assert!(c.expect_draw().lines()[0].starts_with("hello"));
}

#[test]
fn focus_pane_moves_cursor_and_sends_draw() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let mut c = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    c.expect_draw();
    c.send_keys(&[Key::ctrl('w'), Key::char('v')]);
    let cursor1 = match c.recv() {
        ServerMsg::Draw { cursor, .. } => cursor,
        o => panic!("{o:?}"),
    };
    c.send_keys(&[Key::ctrl('w'), Key::char('h')]);
    match c.recv() {
        ServerMsg::Draw { cursor, .. } => assert_ne!(cursor, cursor1),
        o => panic!("{o:?}"),
    }
}

#[test]
fn version_mismatch_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let mut s = UnixStream::connect(&sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    s.write_all(&999u32.to_le_bytes()).unwrap();
    let mut buf = [0u8; 4];
    s.read_exact(&mut buf).unwrap();
    assert_eq!(u32::from_le_bytes(buf), PROTOCOL_VERSION);
    let mut rest = [0u8; 16];
    assert_eq!(s.read(&mut rest).unwrap(), 0);
    let a = proj(tmp.path(), "a");
    let mut c = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    assert!(matches!(c.recv(), ServerMsg::Draw { clear: true, .. }));
}

#[test]
fn bind_replaces_stale_socket() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("s.sock");
    drop(UnixListener::bind(&sock).unwrap());
    assert!(sock.exists());
    assert!(Server::bind(&sock, "t").is_ok());
}

#[test]
fn bind_refuses_live_socket() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    assert_eq!(
        Server::bind(&sock, "t").err().unwrap().kind(),
        ErrorKind::AddrInUse
    );
    assert!(sock.exists());
}

#[test]
fn bind_refuses_when_lock_held_and_keeps_socket() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("s.sock");
    let _first = Server::bind(&sock, "t").unwrap(); // bound, never run
    assert!(sock.exists());
    assert_eq!(
        Server::bind(&sock, "t").err().unwrap().kind(),
        ErrorKind::AddrInUse
    );
    assert!(sock.exists());
}
