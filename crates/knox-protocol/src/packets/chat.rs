//! Build `42.23.0` live chat packets (`0x010E`, `0x0110`, `0x0111`, `0x0112`, `0x0116`).

use super::{frame, packet_id, require};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

pub const CHAT_TYPE_GENERAL: i32 = 0;
pub const CHAT_TYPE_WHISPER: i32 = 1;
pub const CHAT_TYPE_SAY: i32 = 2;
pub const CHAT_TYPE_SHOUT: i32 = 3;
pub const CHAT_TYPE_FACTION: i32 = 4;
pub const CHAT_TYPE_SAFEHOUSE: i32 = 5;
pub const CHAT_TYPE_RADIO: i32 = 6;
pub const CHAT_TYPE_ADMIN: i32 = 7;
pub const CHAT_TYPE_SERVER: i32 = 8;

/// Maximum UTF-8 byte length for a player chat message (`04-player-state-sync.md`).
pub const MAX_CHAT_TEXT_BYTES: usize = 1024;
/// Maximum UTF-8 byte length for chat author/destination usernames.
pub const MAX_CHAT_AUTHOR_BYTES: usize = 128;

/// `0x010E PlayerJoinChat` (S->C): joins a peer to a channel (`04-player-state-sync.md`).
///
/// Uses `has_settings = false` (stock defaults) and appends `(player1, player2)` when
/// `chat_type == CHAT_TYPE_WHISPER (1)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerJoinChatPacket {
    pub chat_type: i32,
    pub tab_id: i16,
    pub chat_id: i32,
    pub whisper_players: Option<(String, String)>,
}

impl PlayerJoinChatPacket {
    #[must_use]
    pub fn whisper(
        chat_id: i32,
        tab_id: i16,
        player1: impl Into<String>,
        player2: impl Into<String>,
    ) -> Self {
        Self {
            chat_type: CHAT_TYPE_WHISPER,
            tab_id,
            chat_id,
            whisper_players: Some((player1.into(), player2.into())),
        }
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            (0..=8).contains(&self.chat_type) && self.tab_id >= 0 && self.chat_id >= 0,
            "join chat header",
        )?;
        match (self.chat_type == CHAT_TYPE_WHISPER, &self.whisper_players) {
            (true, Some((p1, p2))) => require(
                !p1.is_empty()
                    && !p2.is_empty()
                    && p1.len() <= MAX_CHAT_AUTHOR_BYTES
                    && p2.len() <= MAX_CHAT_AUTHOR_BYTES,
                "whisper players",
            ),
            (false, None) => Ok(()),
            _ => Err(ProtocolError::InvalidField("whisper players")),
        }
    }

    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("PlayerJoinChat", payload.len(), 512)?;
        let mut r = PacketReader::new(payload);
        let chat_type = r.read_i32_be()?;
        let tab_id = r.read_i16_be()?;
        let chat_id = r.read_i32_be()?;
        require(!r.read_bool()?, "custom chat settings unsupported")?;
        let whisper_players = if chat_type == CHAT_TYPE_WHISPER {
            let p1 = r.read_string_limited(MAX_CHAT_AUTHOR_BYTES)?;
            let p2 = r.read_string_limited(MAX_CHAT_AUTHOR_BYTES)?;
            Some((p1, p2))
        } else {
            None
        };
        r.ensure_eof()?;
        let pkt = Self {
            chat_type,
            tab_id,
            chat_id,
            whisper_players,
        };
        pkt.validate()?;
        Ok(pkt)
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(32);
        w.write_i32_be(self.chat_type);
        w.write_i16_be(self.tab_id);
        w.write_i32_be(self.chat_id);
        w.write_bool(false);
        if let Some((p1, p2)) = &self.whisper_players {
            w.write_pz_string_i16(p1)?;
            w.write_pz_string_i16(p2)?;
        }
        Ok(frame(packet_id::PLAYER_JOIN_CHAT, w))
    }
}

/// Type-specific tail of `0x0110 ChatMessageFromPlayer` and `0x0111 ChatMessageToPlayer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatMessageTail {
    General {
        from_discord: bool,
    },
    Empty,
    Radio {
        channel: i32,
        overhead_speech: bool,
        show_in_chat: bool,
        should_attract_zombies: bool,
    },
    Server {
        server_alert: bool,
        server_author: bool,
    },
}

/// `0x0110 ChatMessageFromPlayer` (C->S) & `0x0111 ChatMessageToPlayer` (S->C).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessagePacket {
    pub chat_id: i32,
    pub author: String,
    pub text: String,
    pub tail: ChatMessageTail,
}

impl ChatMessagePacket {
    /// Reads the leading `chat_id: i32` without decoding the type-dependent tail.
    pub fn peek_chat_id(payload: &[u8]) -> Result<i32, ProtocolError> {
        let mut r = PacketReader::new(payload);
        let chat_id = r.read_i32_be()?;
        require(chat_id >= 0, "chat ID")?;
        Ok(chat_id)
    }

    fn validate(&self) -> Result<(), ProtocolError> {
        require(self.chat_id >= 0, "chat ID")?;
        require(
            !self.author.is_empty() && self.author.len() <= MAX_CHAT_AUTHOR_BYTES,
            "chat author",
        )?;
        check_limit("chat text", self.text.len(), MAX_CHAT_TEXT_BYTES)
    }

    /// Decodes a chat message payload given the resolved `chat_type` for its `chat_id`.
    pub fn decode_for_type(payload: &[u8], chat_type: i32) -> Result<Self, ProtocolError> {
        check_limit("ChatMessage", payload.len(), 2048)?;
        let mut r = PacketReader::new(payload);
        let chat_id = r.read_i32_be()?;
        let author = r.read_string_limited(MAX_CHAT_AUTHOR_BYTES)?;
        let text = r.read_string_limited(MAX_CHAT_TEXT_BYTES)?;
        let tail = match chat_type {
            CHAT_TYPE_GENERAL => ChatMessageTail::General {
                from_discord: r.read_bool()?,
            },
            CHAT_TYPE_WHISPER | CHAT_TYPE_SAY | CHAT_TYPE_SHOUT | CHAT_TYPE_FACTION
            | CHAT_TYPE_SAFEHOUSE | CHAT_TYPE_ADMIN => ChatMessageTail::Empty,
            CHAT_TYPE_RADIO => ChatMessageTail::Radio {
                channel: r.read_i32_be()?,
                overhead_speech: r.read_bool()?,
                show_in_chat: r.read_bool()?,
                should_attract_zombies: r.read_bool()?,
            },
            CHAT_TYPE_SERVER => ChatMessageTail::Server {
                server_alert: r.read_bool()?,
                server_author: r.read_bool()?,
            },
            _ => return Err(ProtocolError::InvalidField("chat type")),
        };
        r.ensure_eof()?;
        let pkt = Self {
            chat_id,
            author,
            text,
            tail,
        };
        pkt.validate()?;
        Ok(pkt)
    }

    fn encode_with_id(&self, id: crate::PacketId) -> Result<GamePacketFrame, ProtocolError> {
        self.validate()?;
        let mut w = PacketWriter::with_capacity(16 + self.author.len() + self.text.len());
        w.write_i32_be(self.chat_id);
        w.write_pz_string_i16(&self.author)?;
        w.write_pz_string_i16(&self.text)?;
        match self.tail {
            ChatMessageTail::General { from_discord } => w.write_bool(from_discord),
            ChatMessageTail::Empty => {}
            ChatMessageTail::Radio {
                channel,
                overhead_speech,
                show_in_chat,
                should_attract_zombies,
            } => {
                w.write_i32_be(channel);
                w.write_bool(overhead_speech);
                w.write_bool(show_in_chat);
                w.write_bool(should_attract_zombies);
            }
            ChatMessageTail::Server {
                server_alert,
                server_author,
            } => {
                w.write_bool(server_alert);
                w.write_bool(server_author);
            }
        }
        Ok(frame(id, w))
    }

    pub fn encode_from_player(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.encode_with_id(packet_id::CHAT_MESSAGE_FROM_PLAYER)
    }

    pub fn encode_to_player(&self) -> Result<GamePacketFrame, ProtocolError> {
        self.encode_with_id(packet_id::CHAT_MESSAGE_TO_PLAYER)
    }
}

/// `0x0112 PlayerStartPMChat` (C->S): `T author, T destination`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerStartPmChatPacket {
    pub author: String,
    pub destination: String,
}

impl PlayerStartPmChatPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("PlayerStartPMChat", payload.len(), 512)?;
        let mut r = PacketReader::new(payload);
        let author = r.read_string_limited(MAX_CHAT_AUTHOR_BYTES)?;
        let destination = r.read_string_limited(MAX_CHAT_AUTHOR_BYTES)?;
        r.ensure_eof()?;
        require(
            !author.is_empty() && !destination.is_empty(),
            "PM chat usernames",
        )?;
        Ok(Self {
            author,
            destination,
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(
            !self.author.is_empty()
                && !self.destination.is_empty()
                && self.author.len() <= MAX_CHAT_AUTHOR_BYTES
                && self.destination.len() <= MAX_CHAT_AUTHOR_BYTES,
            "PM chat usernames",
        )?;
        let mut w = PacketWriter::with_capacity(4 + self.author.len() + self.destination.len());
        w.write_pz_string_i16(&self.author)?;
        w.write_pz_string_i16(&self.destination)?;
        Ok(frame(packet_id::PLAYER_START_PM_CHAT, w))
    }
}

/// `0x0116 PlayerNotFound` (S->C): `T destination`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayerNotFoundPacket {
    pub destination: String,
}

impl PlayerNotFoundPacket {
    pub fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("PlayerNotFound", payload.len(), 256)?;
        let mut r = PacketReader::new(payload);
        let destination = r.read_string_limited(MAX_CHAT_AUTHOR_BYTES)?;
        r.ensure_eof()?;
        require(!destination.is_empty(), "player not found destination")?;
        Ok(Self { destination })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(
            !self.destination.is_empty() && self.destination.len() <= MAX_CHAT_AUTHOR_BYTES,
            "player not found destination",
        )?;
        let mut w = PacketWriter::with_capacity(2 + self.destination.len());
        w.write_pz_string_i16(&self.destination)?;
        Ok(frame(packet_id::PLAYER_NOT_FOUND, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_packets_roundtrip_and_enforce_bounds() {
        let join = PlayerJoinChatPacket::whisper(100, 0, "alice", "bob");
        let jf = join.encode().unwrap();
        assert_eq!(jf.id, packet_id::PLAYER_JOIN_CHAT);
        assert_eq!(PlayerJoinChatPacket::decode(&jf.payload).unwrap(), join);

        let general = ChatMessagePacket {
            chat_id: 0,
            author: "alice".to_owned(),
            text: "Hello Muldraugh!".to_owned(),
            tail: ChatMessageTail::General {
                from_discord: false,
            },
        };
        let gf = general.encode_from_player().unwrap();
        assert_eq!(gf.id, packet_id::CHAT_MESSAGE_FROM_PLAYER);
        assert_eq!(ChatMessagePacket::peek_chat_id(&gf.payload).unwrap(), 0);
        assert_eq!(
            ChatMessagePacket::decode_for_type(&gf.payload, CHAT_TYPE_GENERAL).unwrap(),
            general
        );
        let gt = general.encode_to_player().unwrap();
        assert_eq!(gt.id, packet_id::CHAT_MESSAGE_TO_PLAYER);
        assert_eq!(gt.payload, gf.payload);

        let say = ChatMessagePacket {
            chat_id: 1,
            author: "alice".to_owned(),
            text: "Over here!".to_owned(),
            tail: ChatMessageTail::Empty,
        };
        let sf = say.encode_to_player().unwrap();
        assert_eq!(
            ChatMessagePacket::decode_for_type(&sf.payload, CHAT_TYPE_SAY).unwrap(),
            say
        );

        let pm = PlayerStartPmChatPacket {
            author: "alice".to_owned(),
            destination: "bob".to_owned(),
        };
        let pf = pm.encode().unwrap();
        assert_eq!(pf.id, packet_id::PLAYER_START_PM_CHAT);
        assert_eq!(PlayerStartPmChatPacket::decode(&pf.payload).unwrap(), pm);

        let nf = PlayerNotFoundPacket {
            destination: "nobody".to_owned(),
        };
        let nff = nf.encode().unwrap();
        assert_eq!(nff.id, packet_id::PLAYER_NOT_FOUND);
        assert_eq!(PlayerNotFoundPacket::decode(&nff.payload).unwrap(), nf);

        // Overlong chat text (>1024 bytes) must be rejected.
        let huge = ChatMessagePacket {
            chat_id: 0,
            author: "alice".to_owned(),
            text: "a".repeat(MAX_CHAT_TEXT_BYTES + 1),
            tail: ChatMessageTail::General {
                from_discord: false,
            },
        };
        assert!(huge.encode_from_player().is_err());

        // Truncated chat messages rejected.
        for n in 0..gf.payload.len() {
            assert!(
                ChatMessagePacket::decode_for_type(&gf.payload[..n], CHAT_TYPE_GENERAL).is_err()
            );
        }
    }
}
