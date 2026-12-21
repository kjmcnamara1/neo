use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use neo::core::session::SpaceRequest;
use neo::protocol::{ClientMsg, ServerMsg, handshake, read_msg, write_msg};

const BIN: &str = env!("CARGO_BIN_EXE_neo");

struct Env {
    runtime: tempfile::TempDir,
    state: tempfile::TempDir,
}

impl Env {
    fn new() -> Env {
        Env {
            runtime: tempfile::tempdir().unwrap(),
            state: tempfile::tempdir().unwrap(),
        }
    }

    fn sock(&self) -> PathBuf {
        self.runtime.path().join("neo/t.sock")
    }

    fn server(&self) -> KillOnDrop {
        KillOnDrop(
            Command::new(BIN)
                .args(["--server", "--session", "t"])
                .env("XDG_RUNTIME_DIR", self.runtime.path())
                .env("XDG_STATE_HOME", self.state.path())
                .env("XDG_CONFIG_HOME", self.state.path())
                .stdin(Stdio::null())
                .spawn()
                .unwrap(),
        )
    }
}

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_exit(child: &mut Child) -> std::process::ExitStatus {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(st) = child.try_wait().unwrap() {
            return st;
        }
        assert!(Instant::now() < deadline, "process did not exit in 5s");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn connect(sock: &Path) -> UnixStream {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Ok(s) = UnixStream::connect(sock) {
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            return s;
        }
        assert!(Instant::now() < deadline, "socket never appeared");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn binary_server_mode_serves_and_quits() {
    let env = Env::new();
    let mut child = env.server();
    let mut s = connect(&env.sock());
    handshake(&mut s).unwrap();
    let cwd = env.runtime.path().to_path_buf();
    write_msg(
        &mut s,
        &ClientMsg::Hello {
            cwd,
            space: SpaceRequest::Auto,
            files: vec![],
            width: 40,
            height: 10,
            env: vec![],
            cli: vec![],
            graphics: false,
            scroll_margins: false,
            nested_mux: false,
            multi_cursors: false,
        },
    )
    .unwrap();
    match read_msg::<ServerMsg>(&mut s).unwrap().unwrap() {
        ServerMsg::Draw { .. } => {}
        other => panic!("expected Draw, got {other:?}"),
    }
    write_msg(&mut s, &ClientMsg::Shutdown { force: true }).unwrap();
    loop {
        match read_msg::<ServerMsg>(&mut s).unwrap() {
            Some(ServerMsg::Exit { .. }) | None => break,
            Some(_) => {}
        }
    }
    assert!(wait_exit(&mut child.0).success());
    assert!(!env.sock().exists());
}

#[test]
fn second_server_exits_quietly() {
    let env = Env::new();
    let mut first = env.server();
    let mut s = connect(&env.sock());
    let mut second = env.server();
    let st = wait_exit(&mut second.0);
    assert_eq!(st.code(), Some(0));

    // Quit the first server through the protocol.
    handshake(&mut s).unwrap();
    write_msg(
        &mut s,
        &ClientMsg::Hello {
            cwd: env.runtime.path().to_path_buf(),
            space: SpaceRequest::Auto,
            files: vec![],
            width: 40,
            height: 10,
            env: vec![],
            cli: vec![],
            graphics: false,
            scroll_margins: false,
            nested_mux: false,
            multi_cursors: false,
        },
    )
    .unwrap();
    write_msg(&mut s, &ClientMsg::Shutdown { force: true }).unwrap();
    assert!(wait_exit(&mut first.0).success());
}

#[test]
fn list_sessions_shows_running_only() {
    let env = Env::new();
    let list = || {
        let out = Command::new(BIN)
            .args(["--list-sessions"])
            .env("XDG_RUNTIME_DIR", env.runtime.path())
            .env("XDG_STATE_HOME", env.state.path())
            .env("XDG_CONFIG_HOME", env.state.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(list(), "no sessions running\n");
    let child = env.server();
    drop(connect(&env.sock())); // wait until the server is listening
    assert_eq!(list(), "t\n");
    // Killed without cleanup: the socket file stays but must not list.
    drop(child);
    assert!(env.sock().exists());
    assert_eq!(list(), "no sessions running\n");
}

#[test]
fn bad_session_name_exits_2() {
    let env = Env::new();
    let st = Command::new(BIN)
        .args(["--session", "a/b"])
        .env("XDG_RUNTIME_DIR", env.runtime.path())
        .env("XDG_STATE_HOME", env.state.path())
        .env("XDG_CONFIG_HOME", env.state.path())
        .status()
        .unwrap();
    assert_eq!(st.code(), Some(2));
}

/// Connects to the server, sends `keys`, then stops it.
fn session_round(env: &Env, cwd: &Path, keys: &str) {
    let mut child = env.server();
    let mut s = connect(&env.sock());
    handshake(&mut s).unwrap();
    write_msg(
        &mut s,
        &ClientMsg::Hello {
            cwd: cwd.to_path_buf(),
            space: SpaceRequest::Auto,
            files: vec![],
            width: 80,
            height: 24,
            env: vec![],
            cli: vec![],
            graphics: false,
            scroll_margins: false,
            nested_mux: false,
            multi_cursors: false,
        },
    )
    .unwrap();
    for c in keys.chars() {
        let key = match c {
            '\r' => neo::core::key::Key {
                code: neo::core::key::KeyCode::Enter,
                mods: Default::default(),
            },
            c => neo::core::key::Key::char(c),
        };
        write_msg(&mut s, &ClientMsg::Key(key)).unwrap();
    }
    write_msg(&mut s, &ClientMsg::Shutdown { force: true }).unwrap();
    assert!(wait_exit(&mut child.0).success());
}

#[test]
fn session_survives_server_restart() {
    let env = Env::new();
    let proj = env.runtime.path().join("proj");
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    std::fs::write(proj.join("a.txt"), "a\n").unwrap();
    session_round(&env, &proj, ":vsplit\r:e a.txt\r");
    let saved = env.state.path().join("neo/t.json");
    let panes = |v: &serde_json::Value| v["spaces"][0]["windows"][0]["panes"].clone();
    let first: serde_json::Value = serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    assert_eq!(panes(&first).as_array().unwrap().len(), 2, "{first}");
    // A new server restores it, and saves the same thing on the way out.
    session_round(&env, &proj, "");
    let second: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&saved).unwrap()).unwrap();
    let shows = |v: &serde_json::Value| -> Vec<serde_json::Value> {
        panes(v)
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["shows"].clone())
            .collect()
    };
    assert_eq!(shows(&first), shows(&second));
    assert!(first.to_string().contains("a.txt"));
}

#[test]
fn cli_inside_terminal_opens_file_in_existing_session() {
    let env = Env::new();
    let proj = env.runtime.path().join("proj");
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    std::fs::write(proj.join("opened.txt"), "hello from term\n").unwrap();

    let mut child = env.server();
    let mut s = connect(&env.sock());
    handshake(&mut s).unwrap();
    write_msg(
        &mut s,
        &ClientMsg::Hello {
            cwd: proj.clone(),
            space: SpaceRequest::Auto,
            files: vec![],
            width: 80,
            height: 24,
            env: vec![],
            cli: vec![],
            graphics: false,
            scroll_margins: false,
            nested_mux: false,
            multi_cursors: false,
        },
    )
    .unwrap();
    let mut grid = neo::render::Grid::new(80, 24);
    let apply_draw = |grid: &mut neo::render::Grid, msg: ServerMsg| {
        if let ServerMsg::Draw {
            clear,
            cells,
            scrolls,
            ..
        } = msg
        {
            if clear {
                *grid = neo::render::Grid::new(80, 24);
            }
            for op in scrolls {
                grid.shift(op.rect, op.by);
            }
            for c in cells {
                grid.set(c.x, c.y, &c.cell.symbol);
            }
        }
    };
    match read_msg::<ServerMsg>(&mut s).unwrap().unwrap() {
        msg @ ServerMsg::Draw { .. } => apply_draw(&mut grid, msg),
        other => panic!("expected Draw, got {other:?}"),
    }

    // Run `neo opened.txt` as if invoked from inside a neo terminal buffer.
    let out = Command::new(BIN)
        .arg("opened.txt")
        .current_dir(&proj)
        .env("XDG_RUNTIME_DIR", env.runtime.path())
        .env("XDG_STATE_HOME", env.state.path())
        .env("XDG_CONFIG_HOME", env.state.path())
        .env("NEO_TERMINAL", "1")
        .env("NEO_SESSION", "t")
        .env("NEO_SOCKET", env.sock())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Wait for the attached client to receive the updated draw containing the file contents.
    let mut saw_file = false;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !saw_file {
        if let Ok(Some(msg @ ServerMsg::Draw { .. })) = read_msg::<ServerMsg>(&mut s) {
            apply_draw(&mut grid, msg);
            if grid.lines().iter().any(|l| l.contains("hello from term")) {
                saw_file = true;
            }
        }
    }
    assert!(
        saw_file,
        "expected attached client to render opened.txt, got:\n{}",
        grid.lines().join("\n")
    );

    // Verify `--set` is rejected when routing to a live session.
    let bad = Command::new(BIN)
        .args(["--set", "tab_width=2", "opened.txt"])
        .current_dir(&proj)
        .env("XDG_RUNTIME_DIR", env.runtime.path())
        .env("XDG_STATE_HOME", env.state.path())
        .env("XDG_CONFIG_HOME", env.state.path())
        .env("NEO_TERMINAL", "1")
        .env("NEO_SESSION", "t")
        .env("NEO_SOCKET", env.sock())
        .output()
        .unwrap();
    assert!(!bad.status.success());

    write_msg(&mut s, &ClientMsg::Shutdown { force: true }).unwrap();
    assert!(wait_exit(&mut child.0).success());

    // After the server stops, stale/leaked NEO_SOCKET causes try_open_in_session
    // to return Ok(false) so `neo` does not refuse to launch outside a terminal.
    assert!(
        !neo::client::try_open_in_session(
            &env.sock(),
            "t",
            SpaceRequest::Auto,
            &[proj.join("opened.txt")],
            None,
            false,
        )
        .unwrap()
    );
}

#[test]
fn bare_neo_terminal_env_without_socket_is_ignored() {
    let env = Env::new();
    let st = Command::new(BIN)
        .args(["--kill-server"])
        .env("XDG_RUNTIME_DIR", env.runtime.path())
        .env("XDG_STATE_HOME", env.state.path())
        .env("XDG_CONFIG_HOME", env.state.path())
        .env("NEO_TERMINAL", "1")
        .env_remove("NEO_SOCKET")
        .env_remove("NEO_SESSION")
        .output()
        .unwrap();
    assert!(!st.status.success());
    assert!(
        String::from_utf8_lossy(&st.stderr).contains("no neo server running for session default")
    );
    // And with a leaked NEO_SESSION + bare NEO_TERMINAL=1 (no NEO_SOCKET),
    // NEO_SESSION is ignored too.
    let st2 = Command::new(BIN)
        .args(["--kill-server"])
        .env("XDG_RUNTIME_DIR", env.runtime.path())
        .env("XDG_STATE_HOME", env.state.path())
        .env("XDG_CONFIG_HOME", env.state.path())
        .env("NEO_TERMINAL", "1")
        .env("NEO_SESSION", "old")
        .env_remove("NEO_SOCKET")
        .output()
        .unwrap();
    assert!(!st2.status.success());
    assert!(
        String::from_utf8_lossy(&st2.stderr).contains("no neo server running for session default")
    );
}
