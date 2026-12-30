//! Multiplayer runtime driven by transport events.

pub mod config;
pub mod engine;
pub mod rate_limit;
pub mod session;
pub mod world;

#[cfg(test)]
mod tests;
