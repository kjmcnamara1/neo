//! Language Server Protocol client. The model here does no I/O: it
//! queues messages and process spawns, which the server carries out.

pub mod config;
pub mod jsonrpc;
pub mod position;
pub mod uri;

use std::collections::BTreeMap;

use crate::core::session::Session;
use config::ServerConfig;

impl Session {
    /// Every enabled server: built-in defaults, `config.toml`, then Lua.
    pub fn lsp_servers(&self) -> BTreeMap<String, ServerConfig> {
        config::resolve(&self.config.lsp, &self.lua_layer.lsp)
    }
}
