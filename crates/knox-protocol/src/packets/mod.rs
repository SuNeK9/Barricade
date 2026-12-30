//! Stock 42.23.0, non-Steam. Decoders receive the body after the wire header.

mod bootstrap;
mod ids;
mod login;
mod transfer;
mod znet;

pub use bootstrap::*;
pub use ids::*;
pub use login::*;
pub use transfer::*;
pub use znet::*;

use crate::{GamePacketFrame, PacketId, PacketWriter, ProtocolError};

fn frame(id: PacketId, body: PacketWriter) -> GamePacketFrame {
    GamePacketFrame {
        id,
        payload: body.finish(),
    }
}

fn require(valid: bool, field: &'static str) -> Result<(), ProtocolError> {
    if valid {
        Ok(())
    } else {
        Err(ProtocolError::InvalidField(field))
    }
}
