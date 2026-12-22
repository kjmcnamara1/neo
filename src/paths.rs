use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Component, Path, PathBuf};

pub fn validate_session_name(name: &str) -> Result<(), String> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid session name {name:?}: must match [A-Za-z0-9_-]{{1,64}}"
        ))
    }
}

/// Returns the private runtime directory, creating it with mode 0700.
/// Refuses a directory owned by someone else or accessible to group/other.
pub fn runtime_dir_in(xdg_runtime: Option<&Path>, uid: u32) -> io::Result<PathBuf> {
    let dir = match xdg_runtime {
        Some(base) => base.join("neo"),
        None => PathBuf::from(format!("/tmp/neo-{uid}")),
    };
    match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = std::fs::symlink_metadata(&dir)?;
    if !meta.is_dir() {
        return Err(io::Error::other(format!(
            "{} is not a directory",
            dir.display()
        )));
    }
    if meta.uid() != uid {
        return Err(io::Error::other(format!(
            "{} is owned by another user",
            dir.display()
        )));
    }
    if meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(format!(
            "{} has group/other permissions",
            dir.display()
        )));
    }
    Ok(dir)
}

/// Keeps an XDG-style env value only if it is a non-empty absolute path.
fn absolute_env_dir(v: Option<std::ffi::OsString>) -> Option<PathBuf> {
    v.map(PathBuf::from).filter(|p| p.is_absolute())
}

/// Picks `xdg_runtime` when set, else `run_user` if it exists as a private
/// directory owned by `uid`, else falls back to `/tmp/neo-<uid>` via
/// [`runtime_dir_in`]. Non-interactive SSH (including Tailscale SSH) often
/// omits `XDG_RUNTIME_DIR`, while the desktop server listens under `/run/user/<uid>`.
fn runtime_dir_with_fallback(
    xdg_runtime: Option<&Path>,
    run_user: Option<&Path>,
    uid: u32,
) -> io::Result<PathBuf> {
    if xdg_runtime.is_some() {
        return runtime_dir_in(xdg_runtime, uid);
    }
    let fallback = run_user.filter(|dir| {
        std::fs::symlink_metadata(dir)
            .is_ok_and(|meta| meta.is_dir() && meta.uid() == uid && meta.mode() & 0o077 == 0)
    });
    runtime_dir_in(fallback, uid)
}

pub fn runtime_dir() -> io::Result<PathBuf> {
    let xdg = absolute_env_dir(std::env::var_os("XDG_RUNTIME_DIR"));
    let uid = rustix::process::getuid().as_raw();
    let run_user = PathBuf::from(format!("/run/user/{uid}"));
    runtime_dir_with_fallback(xdg.as_deref(), Some(&run_user), uid)
}

pub fn socket_path(session: &str) -> io::Result<PathBuf> {
    Ok(runtime_dir()?.join(format!("{session}.sock")))
}

/// The session name a socket path belongs to, if it is one.
pub fn session_name_from_socket(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?.strip_suffix(".sock")?;
    validate_session_name(name).ok()?;
    Some(name)
}

/// `$XDG_CONFIG_HOME/neo` (if absolute), else `$HOME/.config/neo`. Holds
/// `config.toml`, `init.lua` and the `lua/` module directory.
pub fn config_dir() -> Option<PathBuf> {
    config_dir_in(
        absolute_env_dir(std::env::var_os("XDG_CONFIG_HOME")),
        absolute_env_dir(std::env::var_os("HOME")),
    )
}

fn config_dir_in(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    let base = xdg.or_else(|| home.map(|h| h.join(".config")))?;
    Some(base.join("neo"))
}

/// `$XDG_DATA_HOME/neo/site` (if absolute), else `$HOME/.local/share/neo/site`.
/// Where the grammar installer writes parsers and queries.
pub fn site_dir() -> Option<PathBuf> {
    site_dir_in(
        absolute_env_dir(std::env::var_os("XDG_DATA_HOME")),
        absolute_env_dir(std::env::var_os("HOME")),
    )
}

fn site_dir_in(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    let base = xdg.or_else(|| home.map(|h| h.join(".local/share")))?;
    Some(base.join("neo/site"))
}

/// `$XDG_DATA_HOME/neo/plugins` (if absolute), else
/// `$HOME/.local/share/neo/plugins`. Where the plugin manager clones
/// git plugins.
pub fn plugins_dir() -> Option<PathBuf> {
    plugins_dir_in(
        absolute_env_dir(std::env::var_os("XDG_DATA_HOME")),
        absolute_env_dir(std::env::var_os("HOME")),
    )
}

fn plugins_dir_in(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    let base = xdg.or_else(|| home.map(|h| h.join(".local/share")))?;
    Some(base.join("neo/plugins"))
}

/// `$XDG_CACHE_HOME/neo` (if absolute), else `$HOME/.cache/neo`.
pub fn cache_dir() -> Option<PathBuf> {
    cache_dir_in(
        absolute_env_dir(std::env::var_os("XDG_CACHE_HOME")),
        absolute_env_dir(std::env::var_os("HOME")),
    )
}

fn cache_dir_in(xdg: Option<PathBuf>, home: Option<PathBuf>) -> Option<PathBuf> {
    let base = xdg.or_else(|| home.map(|h| h.join(".cache")))?;
    Some(base.join("neo"))
}

/// The system runtime directory (holds `plugin/` and `lua/`): `$NEO_RUNTIME`,
/// else `<exe dir>/../share/neo/runtime`, else the source tree's `runtime/`.
/// The first that exists wins.
pub fn system_runtime_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().and_then(|p| p.canonicalize()).ok();
    system_runtime_dir_in(
        std::env::var_os("NEO_RUNTIME"),
        exe,
        Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/runtime")),
    )
}

fn system_runtime_dir_in(
    env: Option<std::ffi::OsString>,
    exe: Option<PathBuf>,
    built_in: &Path,
) -> Option<PathBuf> {
    let installed = exe
        .as_deref()
        .and_then(|e| e.parent()?.parent())
        .map(|prefix| prefix.join("share/neo/runtime"));
    absolute_env_dir(env)
        .into_iter()
        .chain(installed)
        .chain(Some(built_in.to_path_buf()))
        .find(|p| p.is_dir())
}

pub fn log_path(session: &str) -> io::Result<PathBuf> {
    Ok(state_dir()?.join(format!("{session}.log")))
}

/// Where the server keeps a session's layout and open files across restarts.
pub fn snapshot_path(session: &str) -> io::Result<PathBuf> {
    Ok(state_dir()?.join(format!("{session}.json")))
}

/// `$XDG_STATE_HOME/neo` (if absolute), else `$HOME/.local/state/neo`.
pub fn state_dir() -> io::Result<PathBuf> {
    let base = match absolute_env_dir(std::env::var_os("XDG_STATE_HOME")) {
        Some(b) => b,
        None => {
            let home =
                std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is not set"))?;
            PathBuf::from(home).join(".local/state")
        }
    };
    let dir = base.join("neo");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Nearest ancestor of `cwd` (inclusive) containing `.git`, else `cwd`.
pub fn project_root(cwd: &Path) -> PathBuf {
    cwd.ancestors()
        .find(|d| d.join(".git").exists())
        .unwrap_or(cwd)
        .to_path_buf()
}

/// Expands a leading `~` or `~/...` against `HOME` (when `HOME` is absolute).
/// Leaves `~user/...`, relative paths, and other paths unchanged.
pub fn expand_tilde(p: &Path) -> PathBuf {
    let home = absolute_env_dir(std::env::var_os("HOME"));
    expand_tilde_with(p, home.as_deref())
}

fn expand_tilde_with(p: &Path, home: Option<&Path>) -> PathBuf {
    let Some(home) = home else {
        return p.to_path_buf();
    };
    if p == Path::new("~") {
        home.to_path_buf()
    } else if let Ok(rest) = p.strip_prefix("~") {
        home.join(rest)
    } else {
        p.to_path_buf()
    }
}

pub fn normalize_path(cwd: &Path, p: &Path) -> PathBuf {
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    if let Ok(c) = abs.canonicalize() {
        return c;
    }
    if let (Some(parent), Some(name)) = (abs.parent(), abs.file_name())
        && let Ok(c) = parent.canonicalize()
    {
        return c.join(name);
    }
    lexical(&abs)
}

fn lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn uid() -> u32 {
        rustix::process::getuid().as_raw()
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode()
    }

    #[test]
    fn env_dir_filter_rejects_empty_and_relative() {
        use std::ffi::OsString;
        assert_eq!(absolute_env_dir(None), None);
        assert_eq!(absolute_env_dir(Some(OsString::new())), None);
        assert_eq!(absolute_env_dir(Some("rel/dir".into())), None);
        assert_eq!(
            absolute_env_dir(Some("/run/user/1000".into())),
            Some(PathBuf::from("/run/user/1000"))
        );
    }

    #[test]
    fn config_dir_precedence() {
        let p = |s: &str| Some(PathBuf::from(s));
        assert_eq!(config_dir_in(p("/x"), p("/h")), p("/x/neo"));
        assert_eq!(config_dir_in(None, p("/h")), p("/h/.config/neo"));
        assert_eq!(config_dir_in(None, None), None);
    }

    #[test]
    fn site_and_cache_dir_precedence() {
        let p = |s: &str| Some(PathBuf::from(s));
        assert_eq!(site_dir_in(p("/x"), p("/h")), p("/x/neo/site"));
        assert_eq!(site_dir_in(None, p("/h")), p("/h/.local/share/neo/site"));
        assert_eq!(site_dir_in(None, None), None);
        assert_eq!(cache_dir_in(p("/x"), p("/h")), p("/x/neo"));
        assert_eq!(cache_dir_in(None, p("/h")), p("/h/.cache/neo"));
        assert_eq!(cache_dir_in(None, None), None);
        assert_eq!(plugins_dir_in(p("/x"), p("/h")), p("/x/neo/plugins"));
        assert_eq!(
            plugins_dir_in(None, p("/h")),
            p("/h/.local/share/neo/plugins")
        );
        assert_eq!(plugins_dir_in(None, None), None);
    }

    #[test]
    fn session_names() {
        assert!(validate_session_name("work_2-a").is_ok());
        for bad in ["", "a/b", "..", "a b", &"x".repeat(65)] {
            assert!(validate_session_name(bad).is_err());
        }
    }

    #[test]
    fn session_name_from_socket_filter() {
        assert_eq!(
            session_name_from_socket(Path::new("/x/work.sock")),
            Some("work")
        );
        assert_eq!(
            session_name_from_socket(Path::new("/x/work.sock.lock")),
            None
        );
        assert_eq!(session_name_from_socket(Path::new("/x/a b.sock")), None);
        assert_eq!(session_name_from_socket(Path::new("/x/work.txt")), None);
    }

    #[test]
    fn runtime_dir_created_private() {
        let tmp = tempfile::tempdir().unwrap();
        let d = runtime_dir_in(Some(tmp.path()), uid()).unwrap();
        assert_eq!(d, tmp.path().join("neo"));
        assert_eq!(mode(&d) & 0o777, 0o700);
    }

    #[test]
    fn runtime_dir_falls_back_to_private_run_user() {
        let tmp = tempfile::tempdir().unwrap();
        let xdg = tmp.path().join("xdg");
        let run_user = tmp.path().join("run-user");
        std::fs::create_dir(&xdg).unwrap();
        std::fs::set_permissions(&xdg, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::create_dir(&run_user).unwrap();
        std::fs::set_permissions(&run_user, std::fs::Permissions::from_mode(0o700)).unwrap();

        // Explicit XDG_RUNTIME_DIR wins over run_user.
        assert_eq!(
            runtime_dir_with_fallback(Some(&xdg), Some(&run_user), uid()).unwrap(),
            xdg.join("neo")
        );
        // Unset XDG_RUNTIME_DIR uses private run_user when present.
        assert_eq!(
            runtime_dir_with_fallback(None, Some(&run_user), uid()).unwrap(),
            run_user.join("neo")
        );
        // Group-accessible run_user is ignored (falls back to /tmp/neo-<uid>).
        std::fs::set_permissions(&run_user, std::fs::Permissions::from_mode(0o770)).unwrap();
        assert_eq!(
            runtime_dir_with_fallback(None, Some(&run_user), uid()).unwrap(),
            PathBuf::from(format!("/tmp/neo-{}", uid()))
        );
        // Missing run_user also falls back to /tmp/neo-<uid>.
        let missing = tmp.path().join("missing");
        assert_eq!(
            runtime_dir_with_fallback(None, Some(&missing), uid()).unwrap(),
            PathBuf::from(format!("/tmp/neo-{}", uid()))
        );
    }

    #[test]
    fn runtime_dir_rejects_group_writable() {
        let tmp = tempfile::tempdir().unwrap();
        let d = tmp.path().join("neo");
        std::fs::create_dir(&d).unwrap();
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o770)).unwrap();
        assert!(runtime_dir_in(Some(tmp.path()), uid()).is_err());
    }

    #[test]
    fn project_root_finds_git_ancestor() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join(".git")).unwrap();
        std::fs::create_dir_all(tmp.path().join("a/b")).unwrap();
        assert_eq!(project_root(&tmp.path().join("a/b")), tmp.path());
    }

    #[test]
    fn project_root_falls_back_to_cwd() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("plain");
        std::fs::create_dir(&cwd).unwrap();
        assert_eq!(project_root(&cwd), cwd);
    }

    #[test]
    fn normalize_resolves_relative_and_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("f.txt");
        std::fs::write(&f, "x").unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&f, &link).unwrap();
        assert_eq!(
            normalize_path(tmp.path(), Path::new("./f.txt")),
            normalize_path(tmp.path(), &link)
        );
    }

    #[test]
    fn normalize_nonexistent_is_absolute() {
        let tmp = tempfile::tempdir().unwrap();
        let canon = tmp.path().canonicalize().unwrap();
        assert_eq!(
            normalize_path(&canon, Path::new("new.rs")),
            canon.join("new.rs")
        );
    }

    #[test]
    fn system_runtime_order() {
        let t = tempfile::tempdir().unwrap();
        let env = t.path().join("env");
        let built = t.path().join("built");
        let prefix = t.path().join("prefix");
        let installed = prefix.join("share/neo/runtime");
        for d in [&env, &built, &installed] {
            std::fs::create_dir_all(d).unwrap();
        }
        let exe = Some(prefix.join("bin/neo"));
        let got = |env: Option<PathBuf>, exe: Option<PathBuf>, built: &Path| {
            system_runtime_dir_in(env.map(Into::into), exe, built)
        };
        assert_eq!(got(Some(env.clone()), exe.clone(), &built), Some(env));
        assert_eq!(got(None, exe, &built), Some(installed));
        assert_eq!(got(None, None, &built), Some(built.clone()));
        assert_eq!(got(None, None, &t.path().join("nope")), None);
        // A relative $NEO_RUNTIME is ignored.
        assert_eq!(got(Some("rel".into()), None, &built), Some(built));
    }

    #[test]
    fn expand_tilde_handles_home_prefix_only() {
        let home = Path::new("/home/alice");
        assert_eq!(expand_tilde_with(Path::new("~"), Some(home)), home);
        assert_eq!(
            expand_tilde_with(Path::new("~/sub/dir"), Some(home)),
            home.join("sub/dir")
        );
        assert_eq!(
            expand_tilde_with(Path::new("~other/dir"), Some(home)),
            Path::new("~other/dir")
        );
        assert_eq!(
            expand_tilde_with(Path::new("/abs/path"), Some(home)),
            Path::new("/abs/path")
        );
        assert_eq!(
            expand_tilde_with(Path::new("rel/path"), Some(home)),
            Path::new("rel/path")
        );
        assert_eq!(
            expand_tilde_with(Path::new("~/sub"), None),
            Path::new("~/sub")
        );
    }
}
