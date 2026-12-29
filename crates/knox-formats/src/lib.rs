//! Build 42.23 file format boundary.

use knox_core::BuildVersion;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum FormatError {
    #[error("unsupported file build: {0}")]
    UnsupportedBuild(BuildVersion),
    #[error("file I/O: {0}")]
    Io(#[from] std::io::Error),
}
