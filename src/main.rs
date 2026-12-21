use std::io;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use neo::client::{self, ClientArgs, RemoteClientArgs};
use neo::core::session::SpaceRequest;
use neo::paths::{config_dir, socket_path, validate_session_name};
use neo::server::Server;

#[derive(Parser)]
#[command(version, about = "neo: a modal text editor with a session server")]
struct Cli {
    files: Vec<PathBuf>,
    #[arg(long)]
    session: Option<String>,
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
    /// List sessions with a running server, then exit.
    #[arg(
        long,
        conflicts_with_all = ["files", "space", "new_space", "set", "kill_server", "install_grammar"]
    )]
    list_sessions: bool,
    /// Relay stdin/stdout to this session's Unix socket (used over SSH).
    #[arg(
        long,
        conflicts_with_all = ["files", "space", "new_space", "set", "kill_server", "list_sessions", "install_grammar", "remote"]
    )]
    stdio: bool,
    /// Connect directly to a remote neo server over SSH.
    #[arg(
        long,
        value_name = "HOST",
        conflicts_with_all = ["kill_server", "list_sessions", "install_grammar", "stdio"]
    )]
    remote: Option<String>,
    #[arg(long, hide = true)]
    server: bool,
    /// Install or update tree-sitter grammars (no LANG: reinstall every
    /// installed one). Needs `git` and the `tree-sitter` CLI.
    #[arg(
        long,
        value_name = "LANG",
        num_args = 0..,
        conflicts_with_all = ["files", "space", "new_space", "kill_server"]
    )]
    install_grammar: Option<Vec<String>>,
    /// A grammar entry `LANG=TOML` merged over config.toml's `[grammar.*]`.
    #[arg(
        long,
        hide = true,
        value_name = "LANG=TOML",
        requires = "install_grammar"
    )]
    grammar_spec: Vec<String>,
}

fn run_server(session: &str) -> ExitCode {
    let result = socket_path(session).and_then(|sock| {
        // Don't pin the first client's cwd; clients send absolute paths.
        let _ = std::env::set_current_dir("/");
        let mut server = Server::bind(&sock, session)?;
        server.session_mut().enable_system_clipboard();
        if let Some(dir) = neo::paths::site_dir() {
            server.session_mut().set_site_dir(dir);
        }
        if let Some(dir) = neo::paths::plugins_dir() {
            server.session_mut().set_plugins_dir(dir);
        }
        if let Some(dir) = neo::paths::cache_dir() {
            server.session_mut().set_cache_dir(dir);
        }
        if let Ok(dir) = neo::paths::state_dir() {
            server.session_mut().set_state_dir(dir);
        }
        match neo::paths::system_runtime_dir() {
            Some(dir) => server.session_mut().set_system_runtime(dir),
            None => {
                eprintln!("runtime: no runtime directory found (set NEO_RUNTIME)");
                server.session_mut().note_missing_runtime();
            }
        }
        if let Some(dir) = config_dir() {
            server.session_mut().load_config(dir);
        }
        server.persist_to(neo::paths::snapshot_path(session)?);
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

/// `neo --install-grammar`: runs in this process, never contacts a server.
/// Exits 0 on success, 3 when every failure is an unknown language, 4 when
/// `git` or `tree-sitter` is missing, else 1.
fn install_grammar(langs: Vec<String>, specs: &[String]) -> ExitCode {
    use neo::install::{InstallError, Installer, NVIM_TREESITTER_REV, NVIM_TREESITTER_URL, Tools};
    let (Some(site), Some(cache)) = (neo::paths::site_dir(), neo::paths::cache_dir()) else {
        eprintln!("cannot find the data and cache dirs: HOME is not set");
        return ExitCode::from(1);
    };
    let mut user = match config_dir().map(|d| neo::config::Config::load(&d.join("config.toml"))) {
        Some(Ok(c)) => c.grammar,
        Some(Err(e)) => {
            eprintln!("config: {e}");
            return ExitCode::from(1);
        }
        None => Default::default(),
    };
    for arg in specs {
        match neo::install::parse_grammar_spec(arg) {
            Ok((lang, spec)) => {
                user.insert(lang, spec);
            }
            Err(e) => {
                eprintln!("{e}");
                return ExitCode::from(1);
            }
        }
    }
    let installer = Installer {
        site,
        cache,
        tools: Tools::default(),
        user,
        nvim_ts_url: NVIM_TREESITTER_URL.into(),
        nvim_ts_rev: NVIM_TREESITTER_REV.into(),
        textobjects_url: neo::install::NVIM_TS_TEXTOBJECTS_URL.into(),
        textobjects_rev: neo::install::NVIM_TS_TEXTOBJECTS_REV.into(),
    };
    let langs = if langs.is_empty() {
        let installed = installer.installed();
        if installed.is_empty() {
            println!("no grammars installed");
            return ExitCode::SUCCESS;
        }
        installed
    } else {
        langs
    };
    match installer.install(&langs, &mut io::stdout()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            // The last stderr line is what auto-install reports.
            eprintln!("{e}");
            match e {
                InstallError::Unknown(_) => ExitCode::from(3),
                InstallError::Tool(_) => ExitCode::from(4),
                _ => ExitCode::from(1),
            }
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let term_env = client::terminal_env();
    let targeting_current = term_env
        .as_ref()
        .is_some_and(|t| cli.session.is_none() || t.session.as_deref() == cli.session.as_deref());
    let session = cli
        .session
        .clone()
        .or_else(|| term_env.as_ref().and_then(|t| t.session.clone()))
        .unwrap_or_else(|| "default".into());
    if let Err(msg) = validate_session_name(&session) {
        eprintln!("neo: {msg}");
        return ExitCode::from(2);
    }
    if cli.server {
        return run_server(&session);
    }
    if cli.stdio {
        return match client::run_stdio(&session) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("neo: {e:#}");
                ExitCode::from(1)
            }
        };
    }
    if let Some(host) = cli.remote {
        let space = match (cli.space, cli.new_space) {
            (Some(name), _) => SpaceRequest::Named(name),
            (None, true) => SpaceRequest::New,
            (None, false) => SpaceRequest::Auto,
        };
        let args = RemoteClientArgs {
            host,
            session: cli.session.unwrap_or_else(|| "default".into()),
            space,
            files: cli.files,
            set: cli.set,
        };
        return match client::run_remote(args) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("neo: {e:#}");
                ExitCode::from(1)
            }
        };
    }
    if let Some(langs) = cli.install_grammar {
        return install_grammar(langs, &cli.grammar_spec);
    }
    if cli.list_sessions {
        return match client::list_sessions() {
            Ok(sessions) if sessions.is_empty() => {
                println!("no sessions running");
                ExitCode::SUCCESS
            }
            Ok(sessions) => {
                for s in &sessions {
                    println!("{s}");
                }
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("neo: {e:#}");
                ExitCode::from(1)
            }
        };
    }
    if cli.kill_server {
        let result = if targeting_current && let Some(t) = term_env.as_ref() {
            client::kill_server_at(&t.socket, &session, cli.force)
        } else {
            client::kill_server(&session, cli.force)
        };
        return match result {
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
    if targeting_current && let Some(t) = term_env.as_ref() {
        match client::try_open_in_session(
            &t.socket,
            &session,
            space.clone(),
            &cli.files,
            t.term_buf,
            !cli.set.is_empty(),
        ) {
            Ok(true) => return ExitCode::SUCCESS,
            Ok(false) => {}
            Err(e) => {
                eprintln!("neo: {e:#}");
                return ExitCode::from(1);
            }
        }
    }
    // If we did not attach to an enclosing terminal's session (e.g. stale
    // leaked env vars pointing to a closed server), use the explicit flag or
    // "default".
    let session = cli.session.unwrap_or_else(|| "default".into());
    let args = ClientArgs {
        session,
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
