use std::fmt;

use bytes::Bytes;

use crate::{PacketReader, PacketWriter, ProtocolError};

pub const PZ_USER_PACKET_ID: u8 = 0x86;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PacketId(pub u16);

impl fmt::Display for PacketId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:04X} ({})", self.0, self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GamePacketFrame {
    pub id: PacketId,
    pub payload: Bytes,
}

impl GamePacketFrame {
    pub fn decode(raw: Bytes) -> Result<Self, ProtocolError> {
        let mut reader = PacketReader::new(&raw);
        let actual = reader.read_u8()?;
        if actual != PZ_USER_PACKET_ID {
            return Err(ProtocolError::InvalidEnvelopeByte {
                expected: PZ_USER_PACKET_ID,
                actual,
            });
        }
        let id = PacketId(reader.read_u16_be()?);
        Ok(Self {
            id,
            payload: raw.slice(reader.position()..),
        })
    }

    pub fn encode(&self) -> Bytes {
        let mut writer = PacketWriter::with_capacity(3 + self.payload.len());
        writer.write_u8(PZ_USER_PACKET_ID);
        writer.write_u16_be(self.id.0);
        writer.write_bytes(&self.payload);
        writer.finish()
    }

    pub fn reader(&self) -> PacketReader<'_> {
        PacketReader::new(&self.payload)
    }
}
