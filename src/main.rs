use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use neo::client::{self, ClientArgs};
use neo::core::session::SpaceRequest;
use neo::paths::{config_dir, socket_path, validate_session_name};
use neo::server::Server;

#[derive(Parser)]
#[command(version, about = "neo: a modal text editor with a session server")]
struct Cli {
    files: Vec<PathBuf>,
    #[arg(long, default_value = "default")]
    session: String,
    #[arg(long, conflicts_with = "new_space")]
    space: Option<String>,
    #[arg(long)]
    new_space: bool,
    /// Set an option for this terminal, e.g. `--set tab_width=2` (repeatable).
    #[arg(long = "set", value_name = "NAME=VALUE")]
    set: Vec<String>,
    /// Stop the session's server (refuses if buffers have unsaved changes).
    #[arg(
        long,
        conflicts_with_all = ["files", "space", "new_space", "set"]
    )]
    kill_server: bool,
    /// With --kill-server, stop even if buffers have unsaved changes.
    #[arg(long, requires = "kill_server")]
    force: bool,
    #[arg(long, hide = true)]
    server: bool,
}

fn run_server(session: &str) -> ExitCode {
    let result = socket_path(session).and_then(|sock| {
        // Don't pin the first client's cwd; clients send absolute paths.
        let _ = std::env::set_current_dir("/");
        let mut server = Server::bind(&sock, session)?;
        if let Some(dir) = neo::paths::site_dir() {
            server.session_mut().set_site_dir(dir);
        }
        if let Some(dir) = config_dir() {
            server.session_mut().load_config(dir);
        }
        server.run()
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("neo server: {e}");
            ExitCode::from(1)
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    if let Err(msg) = validate_session_name(&cli.session) {
        eprintln!("neo: {msg}");
        return ExitCode::from(2);
    }
    if cli.server {
        return run_server(&cli.session);
    }
    if cli.kill_server {
        return match client::kill_server(&cli.session, cli.force) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("neo: {e:#}");
                ExitCode::from(1)
            }
        };
    }
    let space = match (cli.space, cli.new_space) {
        (Some(name), _) => SpaceRequest::Named(name),
        (None, true) => SpaceRequest::New,
        (None, false) => SpaceRequest::Auto,
    };
    let args = ClientArgs {
        session: cli.session,
        space,
        files: cli.files,
        set: cli.set,
    };
    match client::run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("neo: {e:#}");
            ExitCode::from(1)
        }
    }
}
