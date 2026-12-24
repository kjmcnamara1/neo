use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use neo::core::key::{Key, KeyCode, Modifiers};
use neo::core::session::SpaceRequest;
use neo::protocol::{ClientMsg, ServerMsg, handshake, read_msg, write_msg};
use neo::render::Grid;

struct RunningServer {
    child: Child,
    sock: PathBuf,
}

impl RunningServer {
    fn start(
        runtime_dir: &Path,
        state_dir: &Path,
        bin_dir: &Path,
        config_dir: &Path,
        session: &str,
    ) -> Self {
        let exe = env!("CARGO_BIN_EXE_neo");
        let path_env = format!(
            "{}:{}",
            bin_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let mut child = Command::new(exe)
            .args(["--server", "--session", session])
            .env("XDG_RUNTIME_DIR", runtime_dir)
            .env("XDG_STATE_HOME", state_dir)
            .env("XDG_CONFIG_HOME", config_dir)
            .env("PATH", path_env)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn neo server");
        let sock = runtime_dir.join("neo").join(format!("{session}.sock"));
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if UnixStream::connect(&sock).is_ok() {
                return Self { child, sock };
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = child.kill();
        let _ = child.wait();
        panic!("server {session} did not start at {}", sock.display());
    }

    fn kill(&mut self) {
        if let Ok(mut s) = UnixStream::connect(&self.sock) {
            let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
            if handshake(&mut s).is_ok() {
                let _ = write_msg(&mut s, &ClientMsg::Shutdown { force: true });
                let _ = read_msg::<ServerMsg>(&mut s);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if matches!(self.child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.kill();
    }
}

struct TestClient {
    stream: UnixStream,
    grid: Grid,
}

impl TestClient {
    fn connect(sock: &Path, cwd: &Path, space: SpaceRequest) -> Self {
        Self::connect_sized(sock, cwd, space, 80, 24)
    }

    fn connect_sized(
        sock: &Path,
        cwd: &Path,
        space: SpaceRequest,
        width: u16,
        height: u16,
    ) -> Self {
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
                files: vec![],
                width,
                height,
                env: vec![],
                cli: vec![],
                graphics: false,
                scroll_margins: false,
                nested_mux: false,
                multi_cursors: false,
            },
        )
        .unwrap();
        Self {
            stream,
            grid: Grid::new(width, height),
        }
    }

    fn send_key(&mut self, k: Key) {
        write_msg(&mut self.stream, &ClientMsg::Key(k)).unwrap();
    }

    fn send_cmd(&mut self, cmd: &str) {
        self.send_key(Key::char(':'));
        for c in cmd.chars() {
            self.send_key(Key::char(c));
        }
        self.send_key(Key {
            code: KeyCode::Enter,
            mods: Modifiers::default(),
        });
    }

    fn recv_draw(&mut self) -> bool {
        loop {
            match read_msg::<ServerMsg>(&mut self.stream) {
                Ok(Some(ServerMsg::Draw { clear, cells, .. })) => {
                    if clear {
                        self.grid = Grid::new(self.grid.width, self.grid.height);
                    }
                    for u in cells {
                        if u.x < self.grid.width && u.y < self.grid.height {
                            self.grid.set(u.x, u.y, &u.cell.symbol);
                            self.grid.set_style(u.x, u.y, u.cell.style);
                        }
                    }
                    return clear;
                }
                Ok(Some(ServerMsg::ClipboardSet { .. })) => continue,
                Ok(Some(other)) => panic!("unexpected server message: {other:?}"),
                Ok(None) => panic!("server closed connection"),
                Err(e) => panic!("read error: {e}"),
            }
        }
    }

    fn wait_for(&mut self, needle: &str) -> bool {
        let mut saw_clear = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if self.screen_text().contains(needle) {
                return saw_clear;
            }
            saw_clear |= self.recv_draw();
        }
        panic!(
            "timed out waiting for {needle:?}\nscreen:\n{}",
            self.screen_text()
        );
    }

    fn screen_text(&self) -> String {
        let mut out = String::new();
        for y in 0..self.grid.height {
            for x in 0..self.grid.width {
                let c = self.grid.get(x, y);
                if !c.symbol.is_empty() {
                    out.push_str(&c.symbol);
                }
            }
            out.push('\n');
        }
        out
    }
}

/// Writes a fake `ssh` script into `bin_dir` that invokes the real `neo --stdio`
/// against `remote_runtime_dir`, exercising the exact `spawn_ssh_stdio` + `--stdio`
/// code path hermetically with no SSH daemon.
fn write_fake_ssh(bin_dir: &Path, remote_runtime_dir: &Path, remote_state_dir: &Path) {
    let exe = env!("CARGO_BIN_EXE_neo");
    let script = format!(
        "#!/bin/sh\n\
         # Consume flags through '--', then host, then remote command string.\n\
         while [ \"$#\" -gt 0 ]; do\n\
           if [ \"$1\" = \"--\" ]; then shift; break; fi\n\
           shift\n\
         done\n\
         host=\"$1\"; shift\n\
         cmd=\"$1\"\n\
         XDG_RUNTIME_DIR='{rt}' XDG_STATE_HOME='{st}' exec sh -c \"$cmd\"\n",
        rt = remote_runtime_dir.display(),
        st = remote_state_dir.display(),
    );
    let _ = exe;
    let ssh_path = bin_dir.join("ssh");
    std::fs::write(&ssh_path, script).unwrap();
    std::fs::set_permissions(&ssh_path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn hub_connects_switches_reuses_standby_and_falls_back_on_drop() {
    let tmp = tempfile::tempdir().unwrap();
    let local_rt = tmp.path().join("local-rt");
    let local_st = tmp.path().join("local-st");
    let local_cfg = tmp.path().join("local-cfg");
    let remote_rt = tmp.path().join("remote-rt");
    let remote_st = tmp.path().join("remote-st");
    let remote_cfg = tmp.path().join("remote-cfg");
    let bin_dir = tmp.path().join("bin");
    let local_proj = tmp.path().join("local-proj");
    let remote_proj = tmp.path().join("remote-proj");
    for d in [
        &local_rt,
        &local_st,
        &local_cfg,
        &remote_rt,
        &remote_st,
        &remote_cfg,
        &bin_dir,
        &local_proj,
        &remote_proj,
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::create_dir_all(local_rt.join("neo")).unwrap();
    std::fs::set_permissions(local_rt.join("neo"), std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::create_dir_all(remote_rt.join("neo")).unwrap();
    std::fs::set_permissions(
        remote_rt.join("neo"),
        std::fs::Permissions::from_mode(0o700),
    )
    .unwrap();

    std::fs::write(local_proj.join("local.txt"), "HELLO_LOCAL_BUFFER\n").unwrap();
    std::fs::write(remote_proj.join("remote.txt"), "HELLO_REMOTE_BUFFER\n").unwrap();
    std::fs::write(remote_proj.join("other.txt"), "OTHER_REMOTE_SPLIT\n").unwrap();

    write_fake_ssh(&bin_dir, &remote_rt, &remote_st);

    let exe = env!("CARGO_BIN_EXE_neo");
    let neo_cfg = local_cfg.join("neo");
    std::fs::create_dir_all(&neo_cfg).unwrap();
    std::fs::write(
        neo_cfg.join("config.toml"),
        format!("[remote.devbox]\nhost = \"devbox\"\nsession = \"work\"\ncommand = \"{exe}\"\n"),
    )
    .unwrap();

    // Start remote server with a larger terminal (100x30) and a split layout.
    let mut remote = RunningServer::start(&remote_rt, &remote_st, &bin_dir, &remote_cfg, "work");
    let mut rc = TestClient::connect_sized(
        &remote.sock,
        &remote_proj,
        SpaceRequest::Named("api".into()),
        100,
        30,
    );
    rc.wait_for("api");
    rc.send_cmd("e remote.txt");
    rc.wait_for("HELLO_REMOTE_BUFFER");
    rc.send_cmd("vs other.txt");
    rc.wait_for("OTHER_REMOTE_SPLIT");

    // Start local hub server with a smaller terminal (60x20).
    let _local = RunningServer::start(&local_rt, &local_st, &bin_dir, &local_cfg, "hub");
    let mut lc = TestClient::connect_sized(
        &_local.sock,
        &local_proj,
        SpaceRequest::Named("laptop".into()),
        60,
        20,
    );
    lc.wait_for("laptop");
    lc.send_cmd("e local.txt");
    lc.wait_for("HELLO_LOCAL_BUFFER");

    // Verify ListSpaces works on local client connection.
    write_msg(&mut lc.stream, &ClientMsg::ListSpaces).unwrap();
    let spaces_reply = loop {
        match read_msg::<ServerMsg>(&mut lc.stream).unwrap().unwrap() {
            ServerMsg::Spaces { session, spaces } => break (session, spaces),
            _ => continue,
        }
    };
    assert_eq!(spaces_reply.0, "hub");
    assert!(spaces_reply.1.iter().any(|s| s.name == "laptop"));

    // Connect & switch seamlessly: hub must mirror the live active window on remote
    // (same splits and open buffers) just like tmux/tuios.
    lc.send_cmd("connect devbox");
    let cleared = lc.wait_for("HELLO_REMOTE_BUFFER");
    assert!(cleared, "switching to remote should emit a clear frame");
    lc.wait_for("OTHER_REMOTE_SPLIT");
    lc.wait_for("devbox/work:");
    assert!(
        !rc.screen_text().contains("devbox/work:"),
        "remote local client statusline must not gain hub prefix:\n{}",
        rc.screen_text()
    );

    // Live edit on remote appears in hub immediately without saving or reopening.
    // Both clients must keep their own full viewport size (not min 60x20):
    // remote's statusline stays on row 29 (30-1), hub's on row 19 (20-1), and
    // remote's split divider sits near col 50 while hub's sits near col 30.
    let lc_div = (0..60u16)
        .find(|&x| lc.grid.get(x, 2).symbol == "│")
        .expect("hub vertical split divider");
    assert!(
        (25..=35).contains(&lc_div),
        "expected hub 50% divider near col 30, got {lc_div}"
    );
    assert!(
        lc.grid
            .lines()
            .get(19)
            .is_some_and(|l| l.contains("devbox/work:")),
        "expected hub statusline on row 19:\n{}",
        lc.screen_text()
    );
    rc.send_key(Key::char('o'));
    for c in "LIVE_FROM_REMOTE".chars() {
        rc.send_key(Key::char(c));
    }
    rc.send_key(Key {
        code: KeyCode::Esc,
        mods: Modifiers::default(),
    });
    lc.wait_for("LIVE_FROM_REMOTE");
    rc.wait_for("LIVE_FROM_REMOTE");
    let rc_div = (0..100u16)
        .find(|&x| rc.grid.get(x, 2).symbol == "│")
        .expect("remote vertical split divider");
    assert!(
        (45..=55).contains(&rc_div),
        "expected remote 50% divider near col 50, got {rc_div}"
    );
    assert!(
        rc.grid.lines().get(29).is_some_and(|l| l.contains("api")),
        "expected remote statusline on row 29 (unclipped):\n{}",
        rc.screen_text()
    );

    // Switch back to local space `local:laptop`: remote local client must stay attached!
    lc.send_cmd("space local:laptop");
    let cleared_back = lc.wait_for("HELLO_LOCAL_BUFFER");
    assert!(
        cleared_back,
        "switching back to local should emit a clear frame"
    );
    rc.send_key(Key::char('o'));
    for c in "AFTER_DETACH".chars() {
        rc.send_key(Key::char(c));
    }
    rc.send_key(Key {
        code: KeyCode::Esc,
        mods: Modifiers::default(),
    });
    rc.wait_for("AFTER_DETACH");

    // Switch back to `devbox:api` (reuses the standby connection and re-joins live window!).
    lc.send_cmd("space devbox:api");
    let cleared_again = lc.wait_for("HELLO_REMOTE_BUFFER");
    assert!(
        cleared_again,
        "switching back to remote should emit a clear frame"
    );
    lc.wait_for("AFTER_DETACH");

    // Edit the remote buffer from hub: both remote screen and saved file reflect it.
    lc.send_key(Key::char('o'));
    for c in "FROM_HUB".chars() {
        lc.send_key(Key::char(c));
    }
    lc.send_key(Key {
        code: KeyCode::Esc,
        mods: Modifiers::default(),
    });
    rc.wait_for("FROM_HUB");
    lc.send_cmd("w");
    std::thread::sleep(Duration::from_millis(150));
    let remote_saved = std::fs::read_to_string(remote_proj.join("other.txt")).unwrap();
    assert!(
        remote_saved.contains("FROM_HUB"),
        "expected remote file to contain FROM_HUB, got: {remote_saved:?}"
    );

    // `:qa` on the remote must exit the hub client cleanly while keeping the remote client alive.
    lc.send_cmd("qa");
    let exited = loop {
        match read_msg::<ServerMsg>(&mut lc.stream).unwrap() {
            Some(ServerMsg::Exit { error }) => break error,
            Some(ServerMsg::Draw { .. } | ServerMsg::ClipboardSet { .. }) => continue,
            other => panic!("expected Exit after :qa, got {other:?}"),
        }
    };
    assert_eq!(exited, None);
    rc.send_key(Key::char('o'));
    for c in "STILL_ALIVE_ON_REMOTE".chars() {
        rc.send_key(Key::char(c));
    }
    rc.send_key(Key {
        code: KeyCode::Esc,
        mods: Modifiers::default(),
    });
    rc.wait_for("STILL_ALIVE_ON_REMOTE");

    // Reconnect a second hub client and verify `:detach`/`:qa` on the remote
    // local client exits only that local client, leaving the hub attached!
    let mut lc2 = TestClient::connect(
        &_local.sock,
        &local_proj,
        SpaceRequest::Named("laptop".into()),
    );
    lc2.wait_for("HELLO_LOCAL_BUFFER");
    lc2.send_cmd("space devbox:api");
    lc2.wait_for("STILL_ALIVE_ON_REMOTE");
    rc.send_cmd("detach");
    let rc_exited = loop {
        match read_msg::<ServerMsg>(&mut rc.stream).unwrap() {
            Some(ServerMsg::Exit { error }) => break error,
            Some(ServerMsg::Draw { .. } | ServerMsg::ClipboardSet { .. }) => continue,
            other => panic!("expected Exit for rc after :detach, got {other:?}"),
        }
    };
    assert_eq!(rc_exited, None);
    lc2.send_key(Key::char('o'));
    for c in "HUB_SURVIVED_REMOTE_DETACH".chars() {
        lc2.send_key(Key::char(c));
    }
    lc2.send_key(Key {
        code: KeyCode::Esc,
        mods: Modifiers::default(),
    });
    lc2.wait_for("HUB_SURVIVED_REMOTE_DETACH");
    assert!(
        lc2.screen_text().contains("devbox/work:"),
        "hub should still be attached to remote:\n{}",
        lc2.screen_text()
    );

    // Abruptly kill the remote server: hub must gracefully return client to local window!
    remote.kill();
    lc2.wait_for("HELLO_LOCAL_BUFFER");
    lc2.wait_for("remote devbox:");
}
