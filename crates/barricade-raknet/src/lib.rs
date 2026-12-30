//! Clean-room RakNet 4.x UDP transport, passive decoder, and shared server contracts.

pub mod ack;
pub mod datagram;
pub mod passive;
pub mod server;
pub mod split;
pub mod wire;

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use barricade_core::{ChannelId, PeerId, Reliability};
use bytes::Bytes;
use thiserror::Error;

pub use ack::{
    AckRange, MAX_ACK_EXPANDED_SEQUENCES, MAX_ACK_RECORDS, coalesce_sequences, decode_ack_ranges,
    encode_ack, encode_ack_ranges, encode_nack,
};
pub use datagram::{
    DATAGRAM_FLAG_ACK, DATAGRAM_FLAG_DATA_DEFAULT, DATAGRAM_FLAG_NACK, DATAGRAM_FLAG_VALID,
    DataDatagram, DatagramHeaderKind, EncapsulatedFrame, FRAME_FLAG_SPLIT, SplitHeader, U24,
    WireReliability, classify_datagram_header, seq_diff, seq_lt,
};
pub use passive::{
    DecodedDatagram, DecodedFrame, DecodedMessage, PassiveDecoderStats, PassiveRakNetDecoder,
};
pub use server::{RakNetHandle, RakNetServer};
pub use split::{
    DEFAULT_MAX_INFLIGHT_SPLITS, DEFAULT_SPLIT_TIMEOUT, MAX_SPLIT_FRAGMENTS, SplitReassembler,
    SplitStats,
};
pub use wire::{
    ConnectedControlPacket, DEFAULT_INTERNAL_ADDRESS_COUNT, DEFAULT_PROTOCOL_VERSION,
    ID_CONNECTED_PING, ID_CONNECTED_PONG, ID_CONNECTION_REQUEST, ID_CONNECTION_REQUEST_ACCEPTED,
    ID_DETECT_LOST_CONNECTIONS, ID_DISCONNECTION_NOTIFICATION, ID_INCOMPATIBLE_PROTOCOL_VERSION,
    ID_NEW_INCOMING_CONNECTION, ID_NO_FREE_INCOMING_CONNECTIONS, ID_OPEN_CONNECTION_REPLY_1,
    ID_OPEN_CONNECTION_REPLY_2, ID_OPEN_CONNECTION_REQUEST_1, ID_OPEN_CONNECTION_REQUEST_2,
    ID_UNCONNECTED_PING, ID_UNCONNECTED_PING_OPEN, ID_UNCONNECTED_PONG, ID_USER_PACKET_ENUM,
    IncompatibleProtocolVersion, MAX_MTU, MIN_MTU, OFFLINE_MAGIC, OfflinePacket,
    OpenConnectionReply1, OpenConnectionReply2, OpenConnectionRequest1, OpenConnectionRequest2,
    UnconnectedPing, UnconnectedPong, decode_system_address, default_internal_addresses,
    encode_system_address,
};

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
