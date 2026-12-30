use barricade_core::BuildVersion;
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("unsupported build: {0}")]
    UnsupportedBuild(BuildVersion),
    #[error("truncated packet: {0}")]
    Truncated(#[from] bytes::TryGetError),
    #[error("expected {needed} bytes, only {remaining} remain")]
    UnexpectedEof { needed: usize, remaining: usize },
    #[error("expected envelope byte {expected:#04x}, got {actual:#04x}")]
    InvalidEnvelopeByte { expected: u8, actual: u8 },
    #[error("invalid UTF-8")]
    InvalidUtf8,
    #[error("invalid boolean: {0}")]
    InvalidBool(u8),
    #[error("invalid {0}")]
    InvalidField(&'static str),
    #[error("{kind} length {len} exceeds limit {max}")]
    LimitExceeded {
        kind: &'static str,
        len: usize,
        max: usize,
    },
    #[error("{count} trailing bytes")]
    TrailingBytes { count: usize },
    #[error("unknown packet ID {0:#06x}")]
    UnknownPacketId(u16),
    #[error("packet {packet_id:#06x} has {len} payload bytes, limit is {max}")]
    PayloadTooLarge {
        packet_id: u16,
        len: usize,
        max: usize,
    },
    #[error("client cannot send packet {packet_id:#06x}")]
    InvalidDirection { packet_id: u16 },
    #[error("session is not authorized for packet {packet_id:#06x}")]
    UnauthenticatedPacket { packet_id: u16 },
}

#[derive(Clone, Copy, Debug)]
pub struct PacketLimits {
    pub max_string_bytes: usize,
    pub max_bytes_len: usize,
    pub max_collection_len: usize,
}

impl Default for PacketLimits {
    fn default() -> Self {
        Self {
            max_string_bytes: 65_536,
            max_bytes_len: 1_048_576,
            max_collection_len: 16_384,
        }
    }
}
