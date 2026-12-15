use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use neo::core::key::{Key, KeyCode, Modifiers};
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
        Self::connect_opts(
            sock,
            cwd,
            space,
            files,
            width,
            height,
            vec![],
            vec![],
            false,
        )
    }

    fn connect_graphics(sock: &Path, cwd: &Path) -> TestClient {
        Self::connect_opts(
            sock,
            cwd,
            SpaceRequest::Auto,
            &[],
            80,
            24,
            vec![],
            vec![],
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn connect_opts(
        sock: &Path,
        cwd: &Path,
        space: SpaceRequest,
        files: &[&str],
        width: u16,
        height: u16,
        env: Vec<(String, String)>,
        cli: Vec<(String, String)>,
        graphics: bool,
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
                env,
                cli,
                graphics,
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

    /// One `Key::char` per char; `'\r'` is Enter.
    fn send_keys(&mut self, ks: &str) {
        for c in ks.chars() {
            self.send_key(if c == '\r' {
                Key {
                    code: KeyCode::Enter,
                    mods: Modifiers::default(),
                }
            } else {
                Key::char(c)
            });
        }
    }

    fn send_ctrl_w(&mut self, c: char) {
        self.send_key(Key::ctrl('w'));
        self.send_key(Key::char(c));
    }

    fn recv(&mut self) -> ServerMsg {
        read_msg::<ServerMsg>(&mut self.stream)
            .expect("read failed")
            .expect("unexpected EOF")
    }

    fn apply_draw(&mut self, msg: ServerMsg) -> Grid {
        match msg {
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

    /// Receive one Draw, apply it to the local grid, return the grid.
    fn expect_draw(&mut self) -> Grid {
        let msg = self.recv();
        self.apply_draw(msg)
    }

    /// Apply Draws until `pred` holds for the grid. The stream read timeout
    /// (5 s) bounds each wait; the overall deadline is 5 s as well.
    fn expect_draw_until(&mut self, pred: impl Fn(&Grid) -> bool) -> Grid {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let g = self.expect_draw();
            if pred(&g) {
                return g;
            }
            assert!(
                Instant::now() < deadline,
                "timed out; last grid:\n{}",
                g.lines().join("\n")
            );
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
fn kitty_graphics_uploads_once_and_places() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let cwd = proj(tmp.path(), "a");
    let mut c = TestClient::connect_graphics(&sock, &cwd);
    assert!(matches!(c.recv(), ServerMsg::Draw { clear: true, .. }));
    // Type like a human: a burst of keys into the `:` prompt wedges its
    // completion (pre-existing), slow typing does not.
    fn typed(c: &mut TestClient, text: &str) {
        for ch in text.chars() {
            c.send_key(Key::char(ch));
            std::thread::sleep(Duration::from_millis(15));
        }
        for _ in 0..2 {
            c.send_key(Key {
                code: KeyCode::Enter,
                mods: Modifiers::default(),
            });
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    // Upload a tiny "PNG" (magic, IHDR size + payload) and place it.
    typed(
        &mut c,
        ":lua neo.image.show(neo.image.upload(\"\\137\\080\\078\\071\\013\\010\\026\\010\\000\\000\\000\\013IHDR\\000\\000\\000\\001\\000\\000\\000\\001payload\"), { x = 1, y = 1, cols = 2, rows = 2 })",
    );
    let mut seen = None;
    for _ in 0..400 {
        match c.recv() {
            ServerMsg::Draw {
                images, uploads, ..
            } if !images.is_empty() => {
                seen = Some((images, uploads));
                break;
            }
            ServerMsg::Draw { .. } => continue,
            other => panic!("expected Draw, got {other:?}"),
        }
    }
    let (images, uploads) = seen.expect("a draw carrying the placement");
    assert_eq!(uploads.len(), 1, "first sight uploads the data");
    assert_eq!(uploads[0].id, images[0].id);
    assert!(uploads[0].data.starts_with(b"\x89PNG"));
    assert_eq!(
        (images[0].x, images[0].y, images[0].cols, images[0].rows),
        (1, 1, 2, 2)
    );
    // Clearing removes the placement; the data is not re-sent after.
    typed(&mut c, ":lua neo.image.clear()");
    let mut cleared = false;
    for _ in 0..400 {
        match c.recv() {
            ServerMsg::Draw {
                images, uploads, ..
            } => {
                assert!(uploads.is_empty(), "no re-upload after the first");
                if images.is_empty() {
                    cleared = true;
                    break;
                }
            }
            other => panic!("expected Draw, got {other:?}"),
        }
    }
    assert!(cleared, "a draw after clear carries no placements");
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
    c1.send_ctrl_w('X');
    for c in [&mut c1, &mut c2] {
        assert!(c.recv_until_exit().is_ok());
    }
    c3.send_ctrl_w('v');
    assert!(matches!(c3.recv(), ServerMsg::Draw { .. }));
}

#[test]
fn quit_session_only_detaches_its_client() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let b = proj(tmp.path(), "b");
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    let mut c2 = TestClient::connect(&sock, &b, SpaceRequest::Auto, &[]);
    c1.expect_draw();
    c2.expect_draw();
    c1.send_keys(":qa!\r");
    assert!(c1.recv_until_exit().is_ok());
    c2.send_ctrl_w('v');
    assert!(matches!(c2.recv(), ServerMsg::Draw { .. }));
    assert!(sock.exists());
}

#[test]
fn disconnect_detaches_and_reattach_restores_layout() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    c1.expect_draw();
    c1.send_ctrl_w('v');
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
    assert!(c.expect_draw().lines()[0].starts_with("1 hello"));
}

#[test]
fn focus_pane_moves_cursor_and_sends_draw() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let mut c = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    c.expect_draw();
    c.send_ctrl_w('v');
    let cursor1 = match c.recv() {
        ServerMsg::Draw { cursor, .. } => cursor,
        o => panic!("{o:?}"),
    };
    c.send_ctrl_w('h');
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

fn esc() -> Key {
    Key {
        code: KeyCode::Esc,
        mods: Modifiers::default(),
    }
}

fn wait_until(f: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !f() {
        assert!(Instant::now() < deadline, "condition not met within 5 s");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn two_windows_edit_same_buffer() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    std::fs::write(a.join("f.txt"), "abc").unwrap();
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &["f.txt"]);
    let mut c2 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    c1.expect_draw();
    c2.expect_draw();
    c2.send_keys(":e f.txt\r");
    c2.expect_draw_until(|g| g.lines()[0].starts_with("1 abc"));
    c1.send_keys("iX");
    c1.send_key(esc());
    let g = c2.expect_draw_until(|g| g.lines()[0].starts_with("1 Xabc"));
    assert!(g.lines()[0].starts_with("1 Xabc"));
}

#[test]
fn detach_command_exits_client_keeps_window() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    c1.expect_draw();
    c1.send_keys(":vs\r");
    c1.expect_draw_until(|g| g.lines()[0].contains('│'));
    c1.send_keys(":detach\r");
    assert!(c1.recv_until_exit().is_ok());
    let mut c2 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    assert!(c2.expect_draw().lines()[0].contains('│'));
}

#[test]
fn write_command_saves_file() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let f = a.join("f.txt");
    std::fs::write(&f, "abc").unwrap();
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &["f.txt"]);
    c1.expect_draw();
    c1.send_keys("iZ");
    c1.send_key(esc());
    c1.send_keys(":w\r");
    wait_until(|| std::fs::read_to_string(&f).unwrap() == "Zabc");
}

#[test]
fn hello_open_error_shown_as_message() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    // A file that isn't UTF-8 cannot be opened as a buffer.
    std::fs::write(a.join("d"), b"\xff\xfe").unwrap();
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &["d"]);
    c1.expect_draw_until(|g| g.lines()[23].starts_with("open d:"));
}

#[test]
fn hello_open_error_keeps_config_error() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("s.sock");
    let mut server = Server::bind(&sock, "t").unwrap();
    std::fs::write(
        tmp.path().join("config.toml"),
        "[options]\nscrolloff = 99\n",
    )
    .unwrap();
    server.session_mut().load_config(tmp.path().to_path_buf());
    let _h = std::thread::spawn(move || server.run());
    let a = proj(tmp.path(), "a");
    std::fs::write(a.join("d"), b"\xff\xfe").unwrap();
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &["d"]);
    c1.expect_draw_until(|g| {
        let l = &g.lines()[23];
        l.starts_with("config:") && l.contains("open d:")
    });
}

fn kv(n: &str, v: &str) -> Vec<(String, String)> {
    vec![(n.to_string(), v.to_string())]
}

#[test]
fn hello_cli_option_sets_tab_width() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let x_col = |name: &str, cli: Vec<(String, String)>| {
        let dir = proj(tmp.path(), name);
        std::fs::write(dir.join("f.txt"), "\tx\n").unwrap();
        let mut c = TestClient::connect_opts(
            &sock,
            &dir,
            SpaceRequest::Auto,
            &["f.txt"],
            80,
            24,
            vec![],
            cli,
            false,
        );
        let g = c.expect_draw_until(|g| g.lines()[0].contains('x'));
        g.lines()[0].chars().position(|ch| ch == 'x').unwrap()
    };
    let default = x_col("a", vec![]);
    let two = x_col("b", kv("tab_width", "2"));
    assert_eq!(default, two + 2);
}

#[test]
fn hello_invalid_env_shows_error_in_draw() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let mut c = TestClient::connect_opts(
        &sock,
        &a,
        SpaceRequest::Auto,
        &[],
        80,
        24,
        kv("tab_width", "abc"),
        vec![],
        false,
    );
    let g = c.expect_draw_until(|g| {
        g.lines()
            .last()
            .is_some_and(|l| l.contains("NEO_TAB_WIDTH: invalid value for tab_width: abc"))
    });
    assert!(g.lines().last().unwrap().contains("NEO_TAB_WIDTH"));
}

fn send_shutdown(sock: &Path, force: bool) -> ServerMsg {
    let mut stream = UnixStream::connect(sock).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    handshake(&mut stream).unwrap();
    write_msg(&mut stream, &ClientMsg::Shutdown { force }).unwrap();
    read_msg::<ServerMsg>(&mut stream).unwrap().unwrap()
}

#[test]
fn shutdown_on_clean_server_replies_and_stops() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, h) = start(tmp.path());
    assert_eq!(send_shutdown(&sock, false), ServerMsg::Exit { error: None });
    h.join().unwrap().unwrap();
    assert!(!sock.exists());
}

#[test]
fn shutdown_refused_with_unsaved_edit_keeps_serving() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    std::fs::write(a.join("f.txt"), "abc").unwrap();
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &["f.txt"]);
    c1.expect_draw();
    c1.send_keys("iZ");
    c1.send_key(esc());
    c1.expect_draw_until(|g| g.lines()[0].contains("Zabc"));
    match send_shutdown(&sock, false) {
        ServerMsg::Exit { error: Some(e) } => {
            assert!(
                e.contains("unsaved changes:") && e.contains("--force"),
                "{e}"
            );
        }
        other => panic!("expected refusal, got {other:?}"),
    }
    assert!(!h.is_finished());
    c1.send_key(Key::char('u'));
    c1.expect_draw();
    assert_eq!(send_shutdown(&sock, true), ServerMsg::Exit { error: None });
    assert!(c1.recv_until_exit().is_ok());
    h.join().unwrap().unwrap();
}

/// A `cat` "language server" echoes neo's `initialize` back as a request,
/// which neo refuses (-32601); the echoed refusal then answers neo's own
/// `initialize`, so the failure shows. This runs the whole loop: spawn,
/// both framings, routing, and the message reaching the window.
#[test]
fn language_server_traffic_flows_through_the_server() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("s.sock");
    let mut server = Server::bind(&sock, "t").unwrap();
    std::fs::write(
        tmp.path().join("config.toml"),
        "[filetype.extension]\nfk = \"fakelang\"\n\
         [lsp.echo]\ncommand = [\"cat\"]\nlanguages = [\"fakelang\"]\n",
    )
    .unwrap();
    server.session_mut().load_config(tmp.path().to_path_buf());
    let _h = std::thread::spawn(move || server.run());
    let a = proj(tmp.path(), "a");
    std::fs::write(a.join("x.fk"), "hi\n").unwrap();
    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &["x.fk"]);
    c1.expect_draw_until(|g| g.lines()[23].starts_with("lsp: echo: initialize:"));
}

/// A client that never reads (a suspended terminal) is neither cut off
/// by a write timeout nor able to hold up shutdown past its grace period.
#[test]
fn stalled_client_does_not_block_shutdown() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    // Big enough that its first full draw can't fit the socket buffer.
    let _stalled = TestClient::connect_sized(&sock, &a, SpaceRequest::Auto, &[], 1024, 512);
    let mut c = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    c.expect_draw();
    let start = Instant::now();
    write_msg(&mut c.stream, &ClientMsg::Shutdown { force: true }).unwrap();
    c.recv_until_exit().unwrap();
    while !h.is_finished() {
        assert!(
            start.elapsed() < Duration::from_secs(4),
            "server still running"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    h.join().unwrap().unwrap();
}

/// A mode change redraws with its cursor shape.
#[test]
fn mode_change_redraws_the_cursor_shape() {
    use neo::render::CursorShape;
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let mut c = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    c.expect_draw();
    c.send_keys("i");
    match c.recv() {
        ServerMsg::Draw {
            cursor_shape,
            clear,
            ..
        } => {
            assert!(!clear);
            assert_eq!(cursor_shape, CursorShape::Bar);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn explorer_renames_a_file_through_the_server() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, _h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    std::fs::create_dir_all(a.join("src")).unwrap();
    std::fs::write(a.join("src/main.rs"), "").unwrap();
    std::fs::write(a.join("README.md"), "hi\n").unwrap();
    let mut c = TestClient::connect(&sock, &a, SpaceRequest::Auto, &["."]);
    let g = c.expect_draw_until(|g| g.lines().iter().any(|l| l.contains("README.md")));
    // The last entry's corner, its icon and the name, no hidden id.
    let row = g
        .lines()
        .iter()
        .find(|l| l.contains("README.md"))
        .unwrap()
        .clone();
    assert_eq!(row.trim_end(), "\u{2570}\u{2574}\u{f00ba} README.md");
    c.send_keys("/README\r");
    c.send_keys("Ax");
    c.send_key(esc());
    c.send_keys(":w\r");
    c.expect_draw_until(|g| {
        g.lines()
            .iter()
            .any(|l| l.contains("MOVE    README.md → README.mdx"))
    });
    c.send_keys("y");
    c.expect_draw_until(|g| g.lines()[23].contains("applied 1 change"));
    assert!(a.join("README.mdx").exists() && !a.join("README.md").exists());
}

#[test]
fn server_runs_real_terminal_pty() {
    let tmp = tempfile::tempdir().unwrap();
    let (sock, h) = start(tmp.path());
    let a = proj(tmp.path(), "a");
    let mut c = TestClient::connect(&sock, &a, SpaceRequest::Auto, &[]);
    c.expect_draw();
    c.send_keys(":term sh -c 'echo SERVER_TERM_OK; cat'\r");
    let g = c.expect_draw_until(|g| g.lines().iter().any(|l| l.contains("SERVER_TERM_OK")));
    assert!(g.lines().iter().any(|l| l.contains("SERVER_TERM_OK")));
    c.send_key(Key::ctrl('d'));
    let g = c.expect_draw_until(|g| !g.lines().iter().any(|l| l.contains("SERVER_TERM_OK")));
    assert!(!g.lines().iter().any(|l| l.contains("SERVER_TERM_OK")));
    write_msg(&mut c.stream, &ClientMsg::Shutdown { force: true }).unwrap();
    assert!(matches!(c.recv(), ServerMsg::Exit { error: None }));
    h.join().unwrap().unwrap();
}

#[test]
fn workspace_picker_switches_client_between_spaces() {
    let tmp = tempfile::tempdir().unwrap();
    let sock = tmp.path().join("s.sock");
    let mut server = Server::bind(&sock, "t").unwrap();
    server
        .session_mut()
        .set_system_runtime(PathBuf::from(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/runtime"
        )));
    let cfg = tmp.path().join("cfg");
    std::fs::create_dir_all(&cfg).unwrap();
    server.session_mut().load_config(cfg);
    let h = std::thread::spawn(move || server.run());

    let a = proj(tmp.path(), "proj_a");
    let b = proj(tmp.path(), "proj_b");
    let c_dir = proj(tmp.path(), "proj_c");
    std::fs::write(a.join("a.txt"), "ALPHA\n").unwrap();
    std::fs::write(b.join("b.txt"), "BETA\n").unwrap();
    std::fs::write(c_dir.join("c.txt"), "GAMMA\n").unwrap();

    let mut c1 = TestClient::connect(&sock, &a, SpaceRequest::Auto, &["a.txt"]);
    c1.expect_draw_until(|g| g.lines().iter().any(|l| l.contains("ALPHA")));
    let mut c2 = TestClient::connect(&sock, &b, SpaceRequest::Auto, &["b.txt"]);
    c2.expect_draw_until(|g| g.lines().iter().any(|l| l.contains("BETA")));
    c2.send_keys(":detach\r");
    c2.recv_until_exit().unwrap();

    // `space w` opens Workspaces picker listing `proj_b` and `proj_a`; Enter switches to `proj_b`.
    c1.send_keys(" w");
    c1.expect_draw_until(|g| {
        g.lines().iter().any(|l| l.contains("Workspaces"))
            && g.lines().iter().any(|l| l.contains("proj_b"))
            && g.lines().iter().any(|l| l.contains("proj_a"))
    });
    c1.send_keys("\r");
    c1.expect_draw_until(|g| {
        g.lines().iter().any(|l| l.contains("BETA"))
            && g.lines().iter().any(|l| l.contains("proj_b"))
            && !g.lines().iter().any(|l| l.contains("Workspaces"))
    });

    // Subsequent keys route to the new window in `proj_b`.
    c1.send_keys("iZ");
    c1.send_key(esc());
    c1.expect_draw_until(|g| g.lines().iter().any(|l| l.contains("ZBETA")));

    // `space w` + Enter switches back to `proj_a` with no lingering picker panel.
    c1.send_keys(" w");
    c1.expect_draw_until(|g| g.lines().iter().any(|l| l.contains("Workspaces")));
    c1.send_keys("\r");
    c1.expect_draw_until(|g| {
        g.lines().iter().any(|l| l.contains("ALPHA"))
            && g.lines().iter().any(|l| l.contains("proj_a"))
            && !g.lines().iter().any(|l| l.contains("Workspaces"))
    });

    // `:space proj_b` switches back to `proj_b` keeping its edit.
    c1.send_keys(":space proj_b\r");
    c1.expect_draw_until(|g| {
        g.lines().iter().any(|l| l.contains("ZBETA"))
            && g.lines().iter().any(|l| l.contains("proj_b"))
    });

    // Open a third directory via `space w`, `Esc`, `a`, `<proj_c>\r`.
    c1.send_keys(" w");
    c1.expect_draw_until(|g| g.lines().iter().any(|l| l.contains("Workspaces")));
    c1.send_key(esc());
    c1.send_keys("a");
    c1.expect_draw_until(|g| g.lines()[23].contains("Workspace path:"));
    c1.send_keys(&format!("{}\r", c_dir.display()));
    c1.expect_draw_until(|g| {
        g.lines().iter().any(|l| l.contains("proj_c"))
            && !g.lines().iter().any(|l| l.contains("Workspace path:"))
    });
    c1.send_keys(":e c.txt\r");
    c1.expect_draw_until(|g| g.lines().iter().any(|l| l.contains("GAMMA")));

    assert_eq!(send_shutdown(&sock, true), ServerMsg::Exit { error: None });
    c1.recv_until_exit().unwrap();
    h.join().unwrap().unwrap();
}
