//! Language Server Protocol client. The model here does no I/O: it
//! queues messages and process spawns, which the server carries out.

mod actions;
pub mod client;
pub mod completion;
pub mod config;
pub mod decorate;
mod edit;
mod files;
pub mod jsonrpc;
pub mod pick;
pub mod position;
mod preview;
mod session;
#[cfg(test)]
pub(crate) mod tests;
#[cfg(test)]
mod tests_decorate;
#[cfg(test)]
mod tests_editing;
#[cfg(test)]
mod tests_pick;
pub mod uri;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use client::{Client, State};
use config::ServerConfig;
use jsonrpc::Message;
pub use position::LspRange;

use crate::core::ids::{BufferId, WindowId};
use crate::core::session::Session;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClientId(pub u64);

/// The owner of what neo itself provides where servers' things go: local
/// completion items, Lua diagnostic sources. No server has id 0.
pub const LOCAL: ClientId = ClientId(0);

/// What a server process sends back to the session.
#[derive(Debug)]
pub enum LspIn {
    Message(Message),
    /// A large decoration reply pre-decoded off the server thread.
    Decoded {
        req_id: i64,
        result: decorate::DecodedReply,
    },
    /// The process ended; the text describes its exit status.
    Exited(String),
    /// The process couldn't be started.
    SpawnFailed(String),
}

/// A process for the server to start: argv `command`, run in `root`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnRequest {
    pub id: ClientId,
    pub name: String,
    pub command: Vec<String>,
    pub root: PathBuf,
}

/// The location requests behind `g d`, `g D`, `g y` and `g i`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GotoKind {
    Definition,
    Declaration,
    TypeDefinition,
    Implementation,
}

impl GotoKind {
    pub fn method(self) -> &'static str {
        match self {
            GotoKind::Definition => "textDocument/definition",
            GotoKind::Declaration => "textDocument/declaration",
            GotoKind::TypeDefinition => "textDocument/typeDefinition",
            GotoKind::Implementation => "textDocument/implementation",
        }
    }

    pub fn provider(self) -> &'static str {
        match self {
            GotoKind::Definition => "definitionProvider",
            GotoKind::Declaration => "declarationProvider",
            GotoKind::TypeDefinition => "typeDefinitionProvider",
            GotoKind::Implementation => "implementationProvider",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            GotoKind::Definition => "definition",
            GotoKind::Declaration => "declaration",
            GotoKind::TypeDefinition => "type definition",
            GotoKind::Implementation => "implementation",
        }
    }
}

/// What to do with a request's reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pending {
    Initialize,
    Shutdown,
    Goto {
        w: WindowId,
        kind: GotoKind,
    },
    /// Shown if the window still completes the word starting at `start`.
    Completion {
        w: WindowId,
        buf: BufferId,
        start: usize,
        cursor: usize,
    },
    /// Replaces item `idx` of the window's completion menu.
    CompletionResolve {
        w: WindowId,
        idx: usize,
    },
    /// Shown if the window is still in Insert mode on `buf`.
    Signature {
        w: WindowId,
        buf: BufferId,
    },
    Rename {
        w: WindowId,
    },
    /// Opens the rename prompt if the cursor hasn't moved.
    PrepareRename {
        w: WindowId,
        buf: BufferId,
        version: i32,
        cursor: usize,
    },
    /// One server's code actions for request `round` of the window.
    CodeAction {
        w: WindowId,
        round: u64,
    },
    ResolveAction {
        w: WindowId,
    },
    ExecuteCommand {
        w: WindowId,
    },
    /// Selected if the window still has `buf` focused at `version` with
    /// the primary cursor at `cursor`.
    Highlight {
        w: WindowId,
        buf: BufferId,
        version: i32,
        cursor: usize,
    },
    /// Applied only if `buf` is still at `version`.
    Format {
        w: WindowId,
        buf: BufferId,
        version: i32,
    },
    /// Fills the item buffer `list`; `doc` is the buffer asked about.
    Items {
        w: WindowId,
        list: BufferId,
        doc: BufferId,
        kind: pick::ItemsKind,
    },
    /// A `willRenameFiles` edit, its moved URIs (old, new) followed.
    WillRename {
        w: WindowId,
        moved: Vec<(String, String)>,
    },
    /// Semantic tokens for `buf`, applied if still at `version`.
    SemanticTokens {
        buf: BufferId,
        version: i32,
    },
    InlayHints {
        buf: BufferId,
        version: i32,
    },
    /// Highlighted if the window's cursor is still `(buf, version, cursor)`.
    References {
        w: WindowId,
        buf: BufferId,
        version: i32,
        cursor: usize,
    },
    /// Shown only if the window still has `buf` focused at `version` with
    /// the primary cursor at `cursor`.
    Hover {
        w: WindowId,
        buf: BufferId,
        version: i32,
        cursor: usize,
    },
}

/// A write waiting for format on save.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParkedWrite {
    pub w: WindowId,
    /// Already resolved; `None` writes to the buffer's own path.
    pub path: Option<PathBuf>,
    /// Close the pane afterwards (`:wq`), with this force.
    pub close: Option<bool>,
    pub client: ClientId,
}

#[derive(Default)]
pub struct Lsp {
    /// Code action replies being collected, by window.
    pub(crate) actions: BTreeMap<WindowId, actions::ActionRequest>,
    pub(crate) next_round: u64,
    /// Writes waiting for format on save, by buffer.
    pub(crate) parked: BTreeMap<BufferId, ParkedWrite>,
    pub(crate) clients: BTreeMap<ClientId, Client>,
    /// (server, root) pairs that failed to start or exited: not started
    /// again until `:lsp-restart` or a config reload.
    failed: BTreeSet<(String, PathBuf)>,
    /// (server, root) pairs stopped with `:lsp-stop`.
    stopped: BTreeSet<(String, PathBuf)>,
    /// Root per (file, server), found from the server's root markers.
    roots: HashMap<(PathBuf, String), PathBuf>,
    spawns: Vec<SpawnRequest>,
    stops: Vec<ClientId>,
    /// Per-request decoders to register on `LspProcs` before sending.
    pub(crate) decode_regs: Vec<(ClientId, i64, decorate::DecodeJob)>,
    /// Decoration request state per shown buffer.
    pub(crate) deco: HashMap<BufferId, decorate::Deco>,
    /// Buffers holding cursor-line diagnostic marks.
    pub(crate) diagnostic_lines: BTreeSet<BufferId>,
    next_id: u64,
}

impl Lsp {
    /// The live client for `name` at `root`.
    fn find(&self, name: &str, root: &Path) -> Option<ClientId> {
        self.clients
            .values()
            .find(|c| c.name == name && c.root == root && c.state != State::Stopping)
            .map(|c| c.id)
    }

    fn blocked(&self, name: &str, root: &Path) -> bool {
        let key = (name.to_string(), root.to_path_buf());
        self.failed.contains(&key) || self.stopped.contains(&key)
    }

    /// Forget failures, stops and cached roots (config reloaded).
    pub(crate) fn reset(&mut self) {
        self.failed.clear();
        self.stopped.clear();
        self.roots.clear();
    }

    /// The root for `path` under `server`: the nearest ancestor of its
    /// directory holding a root marker, else `fallback`.
    fn root_for(&mut self, path: &Path, server: &ServerConfig, fallback: &Path) -> PathBuf {
        let key = (path.to_path_buf(), server.name.clone());
        if let Some(r) = self.roots.get(&key) {
            return r.clone();
        }
        let found = path
            .ancestors()
            .skip(1)
            .find(|dir| server.root_markers.iter().any(|m| dir.join(m).exists()))
            .map(Path::to_path_buf)
            .unwrap_or_else(|| fallback.to_path_buf());
        self.roots.insert(key, found.clone());
        found
    }

    fn start(&mut self, server: &ServerConfig, root: PathBuf) -> ClientId {
        self.next_id += 1;
        let id = ClientId(self.next_id);
        self.spawns.push(SpawnRequest {
            id,
            name: server.name.clone(),
            command: server.command.clone(),
            root: root.clone(),
        });
        let mut client = Client::new(id, server.clone(), root);
        let params = session::initialize_params(&client);
        client.request("initialize", params, Pending::Initialize);
        self.clients.insert(id, client);
        id
    }

    /// Stops a client: `shutdown`/`exit` when running, then the process
    /// is closed (and killed if it lingers).
    fn stop(&mut self, id: ClientId) {
        if let Some(c) = self.clients.get_mut(&id)
            && c.state != State::Stopping
        {
            c.stop();
            self.stops.push(id);
        }
    }
}

impl Session {
    /// Every enabled server: built-in defaults, `config.toml`, then Lua.
    pub fn lsp_servers(&self) -> BTreeMap<String, ServerConfig> {
        config::resolve(&self.config.lsp, &self.lua_layer.lsp)
    }

    /// Messages for the server to write, by client.
    pub fn take_lsp_outbox(&mut self) -> Vec<(ClientId, Message)> {
        let mut out = Vec::new();
        for c in self.lsp.clients.values_mut() {
            out.extend(c.out.drain(..).map(|m| (c.id, m)));
        }
        out
    }

    pub fn take_lsp_spawns(&mut self) -> Vec<SpawnRequest> {
        std::mem::take(&mut self.lsp.spawns)
    }

    pub(crate) fn take_lsp_decoders(&mut self) -> Vec<(ClientId, i64, decorate::DecodeJob)> {
        std::mem::take(&mut self.lsp.decode_regs)
    }

    /// Clients whose process should be closed once their queued messages
    /// are written.
    pub fn take_lsp_stops(&mut self) -> Vec<ClientId> {
        std::mem::take(&mut self.lsp.stops)
    }

    /// Stops every client (the session is ending).
    pub fn lsp_shutdown_all(&mut self) {
        let ids: Vec<ClientId> = self.lsp.clients.keys().copied().collect();
        for id in ids {
            self.lsp.stop(id);
        }
    }
}
