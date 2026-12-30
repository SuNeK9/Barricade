//! Multiplayer runtime driven by transport events.

pub mod chunks;
pub mod config;
pub mod engine;
mod protocol_handler;
pub mod rate_limit;
pub mod session;
pub mod storage;
pub mod transport;
pub mod world;

pub use transport::{BoundServer, ServerError};

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod common;
