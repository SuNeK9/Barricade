//! Build 42.23 protocol boundary.

use barricade_core::BuildVersion;

mod codec;
mod error;
mod frame;
pub mod packets;
mod registry;

pub use codec::{PacketReader, PacketWriter};
pub use error::{PacketLimits, ProtocolError};
pub use frame::{GamePacketFrame, PZ_USER_PACKET_ID, PacketId, WireEnvelope};
pub use packets::packet_id;
pub use registry::{
    AuthPolicy, DirectionPolicy, IncomingPacketPolicy, PacketDescriptor, PacketRegistry,
};

pub const TARGET_BUILD: BuildVersion = BuildVersion::PZ_42_23;

#[cfg(test)]
mod tests;
