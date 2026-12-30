//! Error types for clean-room Project Zomboid Build 42.23 file parsers.

use barricade_core::BuildVersion;
use thiserror::Error;

/// Errors returned by `barricade-formats` parsers and loaders.
#[derive(Debug, Error)]
pub enum FormatError {
    #[error("unsupported file build: {0}")]
    UnsupportedBuild(BuildVersion),
    #[error("file I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("unexpected EOF while reading {context}: needed {needed} bytes, {remaining} remaining")]
    UnexpectedEof {
        context: &'static str,
        needed: usize,
        remaining: usize,
    },
    #[error("invalid magic: expected {expected}, got {actual}")]
    InvalidMagic {
        expected: &'static str,
        actual: String,
    },
    #[error("unsupported {format} version: {version}")]
    UnsupportedVersion { format: &'static str, version: i32 },
    #[error("invalid UTF-8 in {context}")]
    InvalidUtf8 { context: &'static str },
    #[error("{kind} limit exceeded: {len} > {max}")]
    LimitExceeded {
        kind: &'static str,
        len: usize,
        max: usize,
    },
    #[error("script syntax error at line {line}: {message}")]
    ScriptSyntax { line: usize, message: String },
    #[error("INI syntax error at line {line}: {message}")]
    IniSyntax { line: usize, message: String },
    #[error("invalid {context} layout: {message}")]
    InvalidLayout {
        context: &'static str,
        message: String,
    },
    #[error("Lua syntax error at line {line}: {message}")]
    LuaSyntax { line: usize, message: String },
}
