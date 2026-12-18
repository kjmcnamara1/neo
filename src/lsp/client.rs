//! One language server connection's state. Pure: messages go to `out`.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::time::Instant;

use serde_json::{Value, json};

use super::config::ServerConfig;
use super::jsonrpc::{Id, Message};
use super::position::Encoding;
use super::{ClientId, Pending};
use crate::core::ids::BufferId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// `initialize` sent; document traffic waits in `queue`.
    Initializing,
    Running,
    /// `shutdown`/`exit` sent or the process is being killed.
    Stopping,
}

/// One piece of work a server reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Progress {
    pub title: String,
    pub message: String,
    pub percentage: Option<u64>,
}

impl std::fmt::Display for Progress {
    /// `title: message (n%)`, leaving out what is missing.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.title)?;
        if !self.message.is_empty() {
            write!(f, ": {}", self.message)?;
        }
        if let Some(n) = self.percentage {
            write!(f, " ({n}%)")?;
        }
        Ok(())
    }
}

/// A document open on the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Doc {
    pub uri: String,
    pub path: PathBuf,
    pub lang: String,
    pub version: i32,
    pub save_count: u32,
}

pub struct Client {
    pub id: ClientId,
    pub name: String,
    pub root: PathBuf,
    /// The config it was started with.
    pub config: ServerConfig,
    pub state: State,
    /// The server's `capabilities` from the initialize reply.
    pub caps: Value,
    pub encoding: Encoding,
    next_request: i64,
    /// Unanswered requests and when each went out.
    pub(crate) pending: HashMap<i64, (Pending, Instant)>,
    pub docs: BTreeMap<BufferId, Doc>,
    /// Messages held until the initialize reply.
    queue: Vec<Message>,
    /// Messages ready to send.
    pub(crate) out: Vec<Message>,
    /// Work in progress (`$/progress`) by token.
    pub progress: std::collections::BTreeMap<String, Progress>,
}

impl Client {
    pub fn new(id: ClientId, config: ServerConfig, root: PathBuf) -> Client {
        Client {
            id,
            name: config.name.clone(),
            root,
            config,
            state: State::Initializing,
            caps: Value::Null,
            encoding: Encoding::default(),
            next_request: 1,
            pending: HashMap::new(),
            docs: BTreeMap::new(),
            queue: Vec::new(),
            out: Vec::new(),
            progress: Default::default(),
        }
    }

    fn send(&mut self, m: Message) {
        match self.state {
            State::Initializing => self.queue.push(m),
            State::Running => self.out.push(m),
            State::Stopping => {}
        }
    }

    /// Sends now, even while initializing (`initialize` itself, replies).
    pub fn send_now(&mut self, m: Message) {
        self.out.push(m);
    }

    pub fn notify(&mut self, method: &str, params: Value) {
        self.send(Message::notification(method, params));
    }

    /// Queues a request whose reply is handled as `pending`.
    pub fn request(&mut self, method: &str, params: Value, pending: Pending) -> i64 {
        let id = self.next_request;
        self.next_request += 1;
        // `initialize` itself can't wait for the initialize reply.
        let first = pending == Pending::Initialize;
        self.pending.insert(id, (pending, Instant::now()));
        let m = Message::request(id, method, params);
        if first {
            self.send_now(m)
        } else {
            self.send(m)
        }
        id
    }

    pub fn reply(&mut self, id: Id, result: Result<Value, super::jsonrpc::RpcError>) {
        self.send_now(Message::Response { id, result });
    }

    /// The initialize reply arrived: record capabilities, say
    /// `initialized`, push settings, then release the queue.
    pub fn initialized(&mut self, result: &Value) {
        self.caps = result.get("capabilities").cloned().unwrap_or(Value::Null);
        self.config.capabilities.apply(&mut self.caps);
        self.encoding =
            Encoding::from_name(self.caps.get("positionEncoding").and_then(Value::as_str));
        self.state = State::Running;
        self.out
            .push(Message::notification("initialized", json!({})));
        let settings = &self.config.settings;
        if settings.as_object().is_some_and(|o| !o.is_empty()) {
            self.out.push(Message::notification(
                "workspace/didChangeConfiguration",
                json!({ "settings": settings }),
            ));
        }
        let queued = std::mem::take(&mut self.queue);
        self.out.extend(queued);
    }

    /// Forgets requests unanswered for twice `REQUEST_TTL`, asking the
    /// server to cancel each, and returns them. `initialize` and
    /// `shutdown` wait as long as the server takes.
    pub(crate) fn expire(&mut self, now: Instant) -> Vec<Pending> {
        let ttl = 2 * super::decorate::REQUEST_TTL;
        let mut old: Vec<i64> = self
            .pending
            .iter()
            .filter(|(_, (p, at))| {
                !matches!(p, Pending::Initialize | Pending::Shutdown)
                    && now.saturating_duration_since(*at) >= ttl
            })
            .map(|(id, _)| *id)
            .collect();
        old.sort_unstable();
        old.into_iter()
            .filter_map(|id| {
                self.notify("$/cancelRequest", json!({ "id": id }));
                self.pending.remove(&id).map(|(p, _)| p)
            })
            .collect()
    }

    /// `shutdown` then `exit`; nothing more is sent.
    pub fn stop(&mut self) {
        if self.state == State::Running {
            let id = self.next_request;
            self.next_request += 1;
            self.pending.insert(id, (Pending::Shutdown, Instant::now()));
            self.out.push(Message::request(id, "shutdown", Value::Null));
            self.out.push(Message::notification("exit", Value::Null));
        }
        self.queue.clear();
        self.state = State::Stopping;
    }

    /// `$/progress`: `begin` records the title, `begin`/`report` the
    /// message and percentage, and `end` forgets the token.
    pub fn on_progress(&mut self, params: &Value) {
        let token = match params.get("token") {
            Some(Value::String(s)) => s.clone(),
            Some(other) => other.to_string(),
            None => return,
        };
        let v = &params["value"];
        match v.get("kind").and_then(Value::as_str) {
            Some("end") => {
                self.progress.remove(&token);
            }
            Some(kind @ ("begin" | "report")) => {
                let p = self.progress.entry(token).or_default();
                if kind == "begin" {
                    p.title = v
                        .get("title")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                }
                if let Some(m) = v.get("message").and_then(Value::as_str) {
                    p.message = m.to_string();
                }
                if let Some(n) = v.get("percentage").and_then(Value::as_u64) {
                    p.percentage = Some(n);
                }
            }
            _ => {}
        }
    }

    /// `textDocumentSync.change`: 0 none, 1 full, 2 incremental.
    pub fn sync_kind(&self) -> i64 {
        match self.caps.get("textDocumentSync") {
            Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
            Some(Value::Object(o)) => o.get("change").and_then(Value::as_i64).unwrap_or(0),
            _ => 0,
        }
    }

    /// `Some(include_text)` when the server wants `didSave`.
    pub fn save_wanted(&self) -> Option<bool> {
        match self.caps.get("textDocumentSync")?.get("save")? {
            Value::Bool(true) => Some(false),
            Value::Object(o) => Some(o.get("includeText").and_then(Value::as_bool) == Some(true)),
            _ => None,
        }
    }

    /// The capability `provider` (e.g. `hoverProvider`) is present and
    /// not `false`.
    pub fn supports(&self, provider: &str) -> bool {
        !matches!(
            self.caps.get(provider),
            None | Some(Value::Null) | Some(Value::Bool(false))
        )
    }

    /// The `workspace/configuration` answer for one item.
    pub fn configuration(&self, section: Option<&str>) -> Value {
        let mut v = &self.config.settings;
        if let Some(section) = section.filter(|s| !s.is_empty()) {
            for key in section.split('.') {
                match v.get(key) {
                    Some(next) => v = next,
                    None => return Value::Null,
                }
            }
        }
        v.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(settings: Value) -> Client {
        let mut cfg =
            crate::lsp::config::resolve(&Default::default(), &Default::default())["rust-analyzer"]
                .clone();
        cfg.settings = settings;
        Client::new(ClientId(1), cfg, PathBuf::from("/r"))
    }

    #[test]
    fn traffic_waits_for_initialize() {
        let mut c = client(json!({"x": {"y": 1}}));
        c.request("initialize", json!({}), Pending::Initialize);
        c.notify("textDocument/didOpen", json!({}));
        assert_eq!(c.out.len(), 1);
        c.initialized(&json!({"capabilities": {"positionEncoding": "utf-8"}}));
        let methods: Vec<String> = c
            .out
            .iter()
            .map(|m| match m {
                Message::Request { method, .. } | Message::Notification { method, .. } => {
                    method.clone()
                }
                _ => String::new(),
            })
            .collect();
        assert_eq!(
            methods,
            [
                "initialize",
                "initialized",
                "workspace/didChangeConfiguration",
                "textDocument/didOpen"
            ]
        );
        assert_eq!(c.encoding, Encoding::Utf8);
    }

    #[test]
    fn capability_helpers() {
        let mut c = client(json!({}));
        c.caps = json!({
            "textDocumentSync": {"change": 2, "save": {"includeText": true}},
            "hoverProvider": true,
            "definitionProvider": {},
            "renameProvider": false,
        });
        assert_eq!(c.sync_kind(), 2);
        assert_eq!(c.save_wanted(), Some(true));
        assert!(c.supports("hoverProvider") && c.supports("definitionProvider"));
        assert!(!c.supports("renameProvider") && !c.supports("formattingProvider"));
        c.caps = json!({"textDocumentSync": 1});
        assert_eq!((c.sync_kind(), c.save_wanted()), (1, None));
    }

    #[test]
    fn progress_follows_begin_report_end() {
        let mut c = client(json!({}));
        let p = |kind: &str, extra: Value| {
            let mut v = json!({"kind": kind});
            for (k, x) in extra.as_object().unwrap() {
                v[k] = x.clone();
            }
            json!({"token": "t", "value": v})
        };
        c.on_progress(&p(
            "begin",
            json!({"title": "Indexing: crates", "percentage": 0}),
        ));
        c.on_progress(&p("report", json!({"message": "3/10", "percentage": 30})));
        assert_eq!(c.progress["t"].to_string(), "Indexing: crates: 3/10 (30%)");
        c.on_progress(&p("end", json!({})));
        assert!(c.progress.is_empty());
    }

    #[test]
    fn configuration_sections() {
        let c = client(json!({"a": {"b": {"c": 3}}}));
        assert_eq!(c.configuration(Some("a.b")), json!({"c": 3}));
        assert_eq!(c.configuration(Some("a.z")), Value::Null);
        assert_eq!(c.configuration(None), json!({"a": {"b": {"c": 3}}}));
    }
}
