//! The Core daemon (ARC-001): hosts agent sessions and serves the Shell
//! protocol to desktop Shells over a local socket, and Pi-compatible RPC on
//! stdio. The `app` CLI and tests embed [`Core`] directly.

pub mod config;
pub mod core;
pub mod pi_rpc;
pub mod server;

pub use crate::config::{Config, Paths};
pub use crate::core::{Conn, Core};
