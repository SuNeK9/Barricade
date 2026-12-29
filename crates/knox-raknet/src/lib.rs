//! Transport contracts shared by the server and proxy.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use bytes::Bytes;
use knox_core::{ChannelId, PeerId, Reliability};
use thiserror::Error;
// TZ-02 supplies the async transport and its diagnostics.
use {tokio as _, tracing as _};

#[derive(Debug, Clone)]
pub struct RakNetConfig {
    pub bind_addr: SocketAddr,
    pub server_guid: u64,
    pub max_connections: usize,
    pub max_mtu: u16,
    pub max_packets_per_sec_per_peer: u32,
    pub max_split_packet_bytes: usize,
    pub idle_timeout: Duration,
}

impl Default for RakNetConfig {
    fn default() -> Self {
        Self {
            bind_addr: (Ipv4Addr::LOCALHOST, 16261).into(),
            server_guid: 0,
            max_connections: 32,
            max_mtu: 1400,
            max_packets_per_sec_per_peer: 300,
            max_split_packet_bytes: 1024 * 1024,
            idle_timeout: Duration::from_secs(10),
        }
    }
}

#[derive(Debug, Error)]
pub enum RakNetError {
    #[error("transport I/O: {0}")]
    Io(#[from] io::Error),
    #[error("malformed packet")]
    MalformedPacket,
    #[error("packet exceeds the size limit")]
    PacketTooLarge,
    #[error("split packet exceeds the reassembly buffer limit")]
    SplitBufferOverflow,
    #[error("peer exceeded the packet rate limit")]
    RateLimited,
    #[error("unknown peer: {0:?}")]
    UnknownPeer(PeerId),
    #[error("incompatible transport protocol")]
    ProtocolMismatch,
    #[error("transport channel closed")]
    ChannelClosed,
}

#[derive(Debug, Clone)]
pub enum PeerEvent {
    Connected {
        peer: PeerId,
        addr: SocketAddr,
        client_guid: u64,
        mtu: u16,
    },
    Payload {
        peer: PeerId,
        reliability: Reliability,
        channel: ChannelId,
        payload: Bytes,
    },
    Disconnected {
        peer: PeerId,
        reason: DisconnectReason,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisconnectReason {
    ClientRequested,
    TimedOut,
    Kicked,
    RateLimited,
    ProtocolViolation,
}

#[derive(Debug, Clone)]
pub struct OutboundPacket {
    pub peer: PeerId,
    pub reliability: Reliability,
    pub channel: ChannelId,
    pub payload: Bytes,
}
