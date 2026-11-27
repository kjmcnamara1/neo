//! Language Server Protocol client. The model here does no I/O: it
//! queues messages and process spawns, which the server carries out.

pub mod jsonrpc;
pub mod position;
pub mod uri;
