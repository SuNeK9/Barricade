//! Build 42.23 protocol boundary.

use knox_core::BuildVersion;
use thiserror::Error;

pub const TARGET_BUILD: BuildVersion = BuildVersion::PZ_42_23;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("unsupported build: {0}")]
    UnsupportedBuild(BuildVersion),
    #[error("truncated packet: {0}")]
    Truncated(#[from] bytes::TryGetError),
}
