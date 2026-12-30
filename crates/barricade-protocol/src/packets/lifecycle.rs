//! Build `42.23.0` player/server lifecycle packets (`0x0069`, `0x006C`, `0x010F`).

use barricade_core::OnlineId;

use super::{frame, packet_id, require};
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

/// `0x0069 PlayerTimeout` (S->C, P/R/C `1/2/0`): `86 00 69 <onlineId:i16_be>` (exact 5 B framed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerTimeoutPacket {
    pub online_id: OnlineId,
}

impl PlayerTimeoutPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let online_id = OnlineId(r.read_i16_be()?);
        r.ensure_eof()?;
        require(online_id.0 >= 0, "player timeout online ID")?;
        Ok(Self { online_id })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.online_id.0 >= 0, "player timeout online ID")?;
        let mut w = PacketWriter::with_capacity(2);
        w.write_i16_be(self.online_id.0);
        Ok(frame(packet_id::PLAYER_TIMEOUT, w))
    }
}

/// `0x006C ServerQuit` (S->C, P/R/C `0/2/0`): `86 00 6c` (exact 3 B framed, empty body).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServerQuitPacket;

impl ServerQuitPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        PacketReader::new(payload).ensure_eof()?;
        Ok(Self)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        Ok(frame(packet_id::SERVER_QUIT, PacketWriter::new()))
    }
}

/// `0x010F PlayerLeaveChat` (S->C, P/R/C `1/2/0`): `86 01 0f <chatId:i32_be> <chatType:i32_be>` (exact 11 B framed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerLeaveChatPacket {
    pub chat_id: i32,
    pub chat_type: i32,
}

impl PlayerLeaveChatPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let chat_id = r.read_i32_be()?;
        let chat_type = r.read_i32_be()?;
        r.ensure_eof()?;
        require(chat_id >= 0 && chat_type >= 0, "leave chat IDs")?;
        Ok(Self { chat_id, chat_type })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.chat_id >= 0 && self.chat_type >= 0, "leave chat IDs")?;
        let mut w = PacketWriter::with_capacity(8);
        w.write_i32_be(self.chat_id);
        w.write_i32_be(self.chat_type);
        Ok(frame(packet_id::PLAYER_LEAVE_CHAT, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn player_timeout_matches_exact_5_byte_wire_layout() {
        let pkt = PlayerTimeoutPacket {
            online_id: OnlineId(4),
        };
        let frame = pkt.encode().unwrap();
        assert_eq!(frame.id, packet_id::PLAYER_TIMEOUT);
        assert_eq!(frame.encode().as_ref(), &[0x86, 0x00, 0x69, 0x00, 0x04]);
        assert_eq!(PlayerTimeoutPacket::decode(&frame.payload).unwrap(), pkt);
        assert!(PlayerTimeoutPacket::decode(&[]).is_err());
        assert!(PlayerTimeoutPacket::decode(&[0x00]).is_err());
        assert!(PlayerTimeoutPacket::decode(&[0x00, 0x04, 0x00]).is_err());
        assert!(PlayerTimeoutPacket::decode(&(-1i16).to_be_bytes()).is_err());
        assert!(
            PlayerTimeoutPacket {
                online_id: OnlineId(-1),
            }
            .encode()
            .is_err()
        );
    }

    #[test]
    fn server_quit_matches_exact_3_byte_wire_layout() {
        let frame = ServerQuitPacket.encode().unwrap();
        assert_eq!(frame.id, packet_id::SERVER_QUIT);
        assert_eq!(frame.encode().as_ref(), &[0x86, 0x00, 0x6c]);
        assert_eq!(
            ServerQuitPacket::decode(&frame.payload).unwrap(),
            ServerQuitPacket
        );
        assert!(ServerQuitPacket::decode(&[0x00]).is_err());
    }

    #[test]
    fn player_leave_chat_matches_exact_11_byte_wire_layout() {
        let pkt = PlayerLeaveChatPacket {
            chat_id: 42,
            chat_type: 1,
        };
        let frame = pkt.encode().unwrap();
        assert_eq!(frame.id, packet_id::PLAYER_LEAVE_CHAT);
        assert_eq!(
            frame.encode().as_ref(),
            &[0x86, 0x01, 0x0f, 0x00, 0x00, 0x00, 42, 0x00, 0x00, 0x00, 1]
        );
        assert_eq!(PlayerLeaveChatPacket::decode(&frame.payload).unwrap(), pkt);
        assert!(PlayerLeaveChatPacket::decode(&frame.payload[..7]).is_err());
        assert!(PlayerLeaveChatPacket::decode(&[0; 9]).is_err());
        assert!(
            PlayerLeaveChatPacket {
                chat_id: -1,
                chat_type: 1,
            }
            .encode()
            .is_err()
        );
        assert!(
            PlayerLeaveChatPacket {
                chat_id: 1,
                chat_type: -1,
            }
            .encode()
            .is_err()
        );
    }
}
