//! Stock 42.23.0, non-Steam. Decoders receive the body after the wire header.

mod bootstrap;
mod chat;
mod chunks;
mod doors;
mod ids;
mod item_codec;
mod items;
mod lifecycle;
mod login;
mod movement;
mod player_sync;
mod spawn;
mod transfer;
mod znet;

pub use bootstrap::*;
pub use chat::*;
pub use chunks::*;
pub use doors::*;
pub use ids::*;
pub use item_codec::*;
pub use items::*;
pub use lifecycle::*;
pub use login::*;
pub use movement::*;
pub use player_sync::*;
pub use spawn::*;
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
