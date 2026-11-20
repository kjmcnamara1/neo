use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use neo::core::key::Key;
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
        },
    )
    .unwrap();
    match read_msg::<ServerMsg>(&mut s).unwrap().unwrap() {
        ServerMsg::Draw { .. } => {}
        other => panic!("expected Draw, got {other:?}"),
    }
    write_msg(&mut s, &ClientMsg::Key(Key::ctrl('w'))).unwrap();
    write_msg(&mut s, &ClientMsg::Key(Key::char('Z'))).unwrap();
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
        },
    )
    .unwrap();
    write_msg(&mut s, &ClientMsg::Key(Key::ctrl('w'))).unwrap();
    write_msg(&mut s, &ClientMsg::Key(Key::char('Z'))).unwrap();
    assert!(wait_exit(&mut first.0).success());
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
