//! Pure data model for connecting to remote `neo` servers.

use serde::{Deserialize, Serialize};

use crate::paths::validate_session_name;

/// A host in a hub-and-spoke remote topology.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PeerHost {
    Local,
    Remote(String),
}

impl PeerHost {
    pub fn label(&self) -> &str {
        match self {
            PeerHost::Local => "local",
            PeerHost::Remote(name) => name.as_str(),
        }
    }
}

/// Target for switching a client between local and remote spaces.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerTarget {
    pub host: PeerHost,
    pub space: Option<String>,
}

/// Summary of a space on a `neo` server, sent over the wire for workspace pickers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSpaceInfo {
    pub id: u64,
    pub name: String,
    pub root: String,
    pub modified: bool,
    pub windows: usize,
    pub attached: usize,
    pub buffers: usize,
    pub branch: Option<String>,
    pub last_used: Option<u64>,
}

/// A space belonging to a peer server (either the hub's local spaces or another remote).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerSpace {
    pub host: PeerHost,
    pub session: String,
    pub space: RemoteSpaceInfo,
}

fn default_session() -> String {
    "default".into()
}

/// Configuration for a remote `neo` server (`[remote.<name>]` or ad-hoc `:connect`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteSpec {
    pub host: String,
    #[serde(default = "default_session")]
    pub session: String,
    #[serde(default)]
    pub command: Option<String>,
}

impl RemoteSpec {
    pub fn new(host: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            session: default_session(),
            command: None,
        }
    }

    pub fn validate(&self, name: &str) -> Result<(), String> {
        validate_remote_name(name)?;
        if self.host.is_empty()
            || self
                .host
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
            || self.host.starts_with('-')
        {
            return Err(format!(
                "{name}: invalid host {:?}: must be non-empty, contain no whitespace, and not start with '-'",
                self.host
            ));
        }
        validate_session_name(&self.session).map_err(|e| format!("{name}: {e}"))?;
        if let Some(cmd) = &self.command
            && cmd.trim().is_empty()
        {
            return Err(format!("{name}: command must not be empty"));
        }
        Ok(())
    }
}

/// Validates a remote alias name: `[A-Za-z0-9_.-]{1,64}`, no leading `.` or `-`, not `"local"`.
pub fn validate_remote_name(name: &str) -> Result<(), String> {
    if name == "local" {
        return Err("invalid remote name \"local\": reserved name".into());
    }
    let ok = !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.');
    if ok {
        Ok(())
    } else {
        Err(format!(
            "invalid remote name {name:?}: must match [A-Za-z0-9_.-]{{1,64}} without leading '.' or '-'"
        ))
    }
}

/// Connection lifecycle state for a remote server entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteState {
    Disconnected,
    Connecting,
    Connected,
    Error(String),
}

impl RemoteState {
    pub fn as_str(&self) -> &str {
        match self {
            RemoteState::Disconnected => "disconnected",
            RemoteState::Connecting => "connecting",
            RemoteState::Connected => "connected",
            RemoteState::Error(_) => "error",
        }
    }

    pub fn error(&self) -> Option<&str> {
        match self {
            RemoteState::Error(e) => Some(e.as_str()),
            _ => None,
        }
    }
}

/// A known remote server tracked by `Session`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteEntry {
    pub name: String,
    pub spec: RemoteSpec,
    pub state: RemoteState,
    pub remote_session: Option<String>,
    pub spaces: Vec<RemoteSpaceInfo>,
}

/// Commands queued from `Session` for the server transport layer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteOut {
    Connect { name: String, spec: RemoteSpec },
    Disconnect(String),
    Refresh(String),
    RefreshAll,
}

/// Events fed back from the server transport layer into `Session`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RemoteIn {
    Connected {
        name: String,
        session: String,
    },
    Spaces {
        name: String,
        session: String,
        spaces: Vec<RemoteSpaceInfo>,
    },
    Error {
        name: String,
        error: String,
    },
    Disconnected(String),
}

/// Parses `<host>[:<space>]` when the prefix is non-empty and contains no `/`.
/// An empty space suffix (`host:`) yields `(host, None)`.
pub fn parse_peer_target(arg: &str) -> Option<(String, Option<String>)> {
    let (prefix, rest) = arg.split_once(':')?;
    if prefix.is_empty() || prefix.contains('/') {
        return None;
    }
    let space = (!rest.is_empty()).then(|| rest.to_string());
    Some((prefix.to_string(), space))
}

/// Turns an ad-hoc host string (e.g. `user@host.example`) into a valid remote alias.
pub fn sanitize_remote_name(host: &str) -> String {
    let mut out: String = host
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let trimmed = out.trim_start_matches(['-', '.']);
    out = trimmed.to_string();
    if out.is_empty() {
        return "remote".into();
    }
    if out == "local" {
        out = format!("r-{out}");
    }
    out.truncate(64);
    out
}

/// POSIX single-quote escaping for a shell argument when it contains special chars.
pub fn shell_quote(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'/' | b':' | b'=' | b'+' | b'-')
        })
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_host_label() {
        assert_eq!(PeerHost::Local.label(), "local");
        assert_eq!(PeerHost::Remote("dev".into()).label(), "dev");
    }

    #[test]
    fn validate_remote_name_cases() {
        for ok in ["dev", "prod-1", "box.example_2", "a", &"x".repeat(64)] {
            assert!(validate_remote_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "local",
            ".hidden",
            "-flag",
            "a/b",
            "a:b",
            "a b",
            &"x".repeat(65),
        ] {
            assert!(validate_remote_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn validate_remote_spec_cases() {
        let mut s = RemoteSpec::new("user@dev.example");
        assert!(s.validate("dev").is_ok());

        s.host = "".into();
        assert!(s.validate("dev").is_err());

        s.host = "-oProxyCommand=x".into();
        assert!(s.validate("dev").is_err());

        s.host = "bad host".into();
        assert!(s.validate("dev").is_err());

        s.host = "good".into();
        s.session = "bad session".into();
        assert!(s.validate("dev").is_err());

        s.session = "work".into();
        s.command = Some("   ".into());
        assert!(s.validate("dev").is_err());

        s.command = Some("/usr/local/bin/neo".into());
        assert!(s.validate("dev").is_ok());
        assert!(s.validate("local").is_err());
    }

    #[test]
    fn parse_peer_target_cases() {
        assert_eq!(
            parse_peer_target("dev:app"),
            Some(("dev".into(), Some("app".into())))
        );
        assert_eq!(parse_peer_target("dev:"), Some(("dev".into(), None)));
        assert_eq!(
            parse_peer_target("local:work"),
            Some(("local".into(), Some("work".into())))
        );
        assert_eq!(parse_peer_target("dev"), None);
        assert_eq!(parse_peer_target(":app"), None);
        assert_eq!(parse_peer_target("/a/b:c"), None);
        assert_eq!(
            parse_peer_target("host:a:b"),
            Some(("host".into(), Some("a:b".into())))
        );
    }

    #[test]
    fn sanitize_remote_name_cases() {
        assert_eq!(
            sanitize_remote_name("user@host.example"),
            "user-host.example"
        );
        assert_eq!(sanitize_remote_name("..--foo"), "foo");
        assert_eq!(sanitize_remote_name("local"), "r-local");
        assert_eq!(sanitize_remote_name("..--"), "remote");
        assert_eq!(sanitize_remote_name(&"a".repeat(80)).len(), 64);
        assert!(validate_remote_name(&sanitize_remote_name("user@host:22")).is_ok());
    }

    #[test]
    fn shell_quote_cases() {
        assert_eq!(shell_quote("neo"), "neo");
        assert_eq!(shell_quote("/opt/neo/bin/neo"), "/opt/neo/bin/neo");
        assert_eq!(shell_quote("my neo"), "'my neo'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(shell_quote(""), "''");
    }
}
