//! RakNet 4.x online datagram framing, encapsulated frames, and 24-bit wrapping sequences.

use std::fmt;

use barricade_core::{ChannelId, Reliability};
use bytes::{BufMut, Bytes, BytesMut};

use crate::RakNetError;
use crate::wire::{read_u16_be, read_u32_be};

/// Datagram header flag: valid connected datagram (`0x80`).
pub const DATAGRAM_FLAG_VALID: u8 = 0x80;

/// Datagram header flag: ACK datagram (`0xC0`).
pub const DATAGRAM_FLAG_ACK: u8 = 0xC0;

/// Datagram header flag: NACK datagram (`0xA0`).
pub const DATAGRAM_FLAG_NACK: u8 = 0xA0;

/// Default outgoing data datagram header (`0x84`: valid + needsBAndAS, matching RakNet 4.x).
pub const DATAGRAM_FLAG_DATA_DEFAULT: u8 = 0x84;

/// Encapsulated frame flag bit indicating presence of split metadata (`0x10`).
pub const FRAME_FLAG_SPLIT: u8 = 0x10;

/// Maximum encapsulated frames accepted from a single UDP datagram.
pub const MAX_FRAMES_PER_DATAGRAM: usize = 512;

/// Unsigned 24-bit sequence/index number (`0..=0x00FF_FFFF`) with wrapping modular arithmetic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct U24(u32);

impl U24 {
    pub const MASK: u32 = 0x00FF_FFFF;
    pub const MODULUS: u32 = 1 << 24;
    pub const HALF_MODULUS: u32 = 1 << 23;
    pub const ZERO: Self = Self(0);

    #[must_use]
    pub const fn new(value: u32) -> Self {
        Self(value & Self::MASK)
    }

    #[must_use]
    pub const fn value(self) -> u32 {
        self.0
    }

    #[must_use]
    pub const fn wrapping_add(self, delta: u32) -> Self {
        Self(self.0.wrapping_add(delta) & Self::MASK)
    }

    #[must_use]
    pub const fn wrapping_sub(self, delta: u32) -> Self {
        Self(self.0.wrapping_sub(delta) & Self::MASK)
    }

    #[must_use]
    pub const fn next(self) -> Self {
        self.wrapping_add(1)
    }

    /// Signed shortest modular distance `self - other` in `[-8_388_608, 8_388_607]`.
    #[must_use]
    pub const fn seq_diff(self, other: Self) -> i32 {
        let raw = self.0.wrapping_sub(other.0) & Self::MASK;
        if raw >= Self::HALF_MODULUS {
            (raw as i32) - (Self::MODULUS as i32)
        } else {
            raw as i32
        }
    }

    /// Returns `true` if `self` precedes `other` in 24-bit modular sequence order.
    #[must_use]
    pub const fn seq_lt(self, other: Self) -> bool {
        self.seq_diff(other) < 0
    }

    /// Returns `true` if `self` precedes or equals `other` in 24-bit modular sequence order.
    #[must_use]
    pub const fn seq_le(self, other: Self) -> bool {
        self.seq_diff(other) <= 0
    }

    #[must_use]
    pub const fn to_le_bytes(self) -> [u8; 3] {
        [
            (self.0 & 0xFF) as u8,
            ((self.0 >> 8) & 0xFF) as u8,
            ((self.0 >> 16) & 0xFF) as u8,
        ]
    }

    #[must_use]
    pub const fn from_le_bytes(bytes: [u8; 3]) -> Self {
        Self((bytes[0] as u32) | ((bytes[1] as u32) << 8) | ((bytes[2] as u32) << 16))
    }

    pub fn decode(bytes: &[u8], offset: usize) -> Result<Self, RakNetError> {
        let end = offset.checked_add(3).ok_or(RakNetError::MalformedPacket)?;
        let slice = bytes.get(offset..end).ok_or(RakNetError::MalformedPacket)?;
        let arr: [u8; 3] = slice.try_into().map_err(|_| RakNetError::MalformedPacket)?;
        Ok(Self::from_le_bytes(arr))
    }

    pub fn encode(self, out: &mut BytesMut) {
        out.put_slice(&self.to_le_bytes());
    }
}

impl fmt::Display for U24 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Returns `true` if `a` precedes `b` in 24-bit modular sequence space.
#[must_use]
pub const fn seq_lt(a: U24, b: U24) -> bool {
    a.seq_lt(b)
}

/// Signed modular difference `a - b` in 24-bit sequence space.
#[must_use]
pub const fn seq_diff(a: U24, b: U24) -> i32 {
    a.seq_diff(b)
}

/// All 8 RakNet 4.x wire reliability modes (`0..=7`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum WireReliability {
    Unreliable = 0,
    UnreliableSequenced = 1,
    Reliable = 2,
    ReliableOrdered = 3,
    ReliableSequenced = 4,
    UnreliableWithAckReceipt = 5,
    ReliableWithAckReceipt = 6,
    ReliableOrderedWithAckReceipt = 7,
}

impl WireReliability {
    pub fn from_u8(raw: u8) -> Result<Self, RakNetError> {
        match raw {
            0 => Ok(Self::Unreliable),
            1 => Ok(Self::UnreliableSequenced),
            2 => Ok(Self::Reliable),
            3 => Ok(Self::ReliableOrdered),
            4 => Ok(Self::ReliableSequenced),
            5 => Ok(Self::UnreliableWithAckReceipt),
            6 => Ok(Self::ReliableWithAckReceipt),
            7 => Ok(Self::ReliableOrderedWithAckReceipt),
            _ => Err(RakNetError::MalformedPacket),
        }
    }

    #[must_use]
    pub const fn is_reliable(self) -> bool {
        matches!(
            self,
            Self::Reliable
                | Self::ReliableOrdered
                | Self::ReliableSequenced
                | Self::ReliableWithAckReceipt
                | Self::ReliableOrderedWithAckReceipt
        )
    }

    #[must_use]
    pub const fn is_sequenced(self) -> bool {
        matches!(self, Self::UnreliableSequenced | Self::ReliableSequenced)
    }

    #[must_use]
    pub const fn is_ordered(self) -> bool {
        matches!(
            self,
            Self::UnreliableSequenced
                | Self::ReliableOrdered
                | Self::ReliableSequenced
                | Self::ReliableOrderedWithAckReceipt
        )
    }

    /// Maps wire reliability onto the domain `barricade_core::Reliability`.
    #[must_use]
    pub const fn to_core(self) -> Reliability {
        match self {
            Self::Unreliable | Self::UnreliableWithAckReceipt => Reliability::Unreliable,
            Self::UnreliableSequenced => Reliability::UnreliableSequenced,
            Self::Reliable | Self::ReliableWithAckReceipt => Reliability::Reliable,
            Self::ReliableOrdered | Self::ReliableOrderedWithAckReceipt => {
                Reliability::ReliableOrdered
            }
            Self::ReliableSequenced => Reliability::ReliableSequenced,
        }
    }

    /// Converts domain `barricade_core::Reliability` into its RakNet wire mode.
    #[must_use]
    pub const fn from_core(reliability: Reliability) -> Self {
        match reliability {
            Reliability::Unreliable => Self::Unreliable,
            Reliability::UnreliableSequenced => Self::UnreliableSequenced,
            Reliability::Reliable => Self::Reliable,
            Reliability::ReliableOrdered => Self::ReliableOrdered,
            Reliability::ReliableSequenced => Self::ReliableSequenced,
        }
    }
}

/// Classification of the leading byte of a UDP datagram.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatagramHeaderKind {
    Offline(u8),
    Data(u8),
    Ack(u8),
    Nack(u8),
    Unknown(u8),
}

/// Classifies the leading byte of a UDP datagram without colliding with `0xFF` non-RakNet probes.
#[must_use]
pub const fn classify_datagram_header(header: u8) -> DatagramHeaderKind {
    if header & DATAGRAM_FLAG_VALID == 0 {
        DatagramHeaderKind::Offline(header)
    } else if header & 0xF0 == DATAGRAM_FLAG_ACK {
        DatagramHeaderKind::Ack(header)
    } else if header & 0xF0 == DATAGRAM_FLAG_NACK {
        DatagramHeaderKind::Nack(header)
    } else if header & 0xE0 == DATAGRAM_FLAG_VALID {
        DatagramHeaderKind::Data(header)
    } else {
        DatagramHeaderKind::Unknown(header)
    }
}

/// Split-packet metadata attached to a fragmented encapsulated frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitHeader {
    pub count: u32,
    pub id: u16,
    pub index: u32,
}

/// One encapsulated RakNet frame inside a connected data datagram.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncapsulatedFrame {
    pub reliability: WireReliability,
    pub reliable_index: Option<U24>,
    pub sequencing_index: Option<U24>,
    pub ordering_index: Option<U24>,
    pub ordering_channel: Option<ChannelId>,
    pub split: Option<SplitHeader>,
    pub payload: Bytes,
}

impl EncapsulatedFrame {
    /// Returns the encoded header size of this frame in bytes (excluding payload).
    #[must_use]
    pub const fn header_size(&self) -> usize {
        let mut size = 3; // flags (1) + bit_len (2)
        if self.reliability.is_reliable() {
            size += 3;
        }
        if self.reliability.is_sequenced() {
            size += 3;
        }
        if self.reliability.is_ordered() {
            size += 4;
        }
        if self.split.is_some() {
            size += 10;
        }
        size
    }

    pub fn decode(bytes: &[u8], offset: usize) -> Result<(Self, usize), RakNetError> {
        let mut cursor = offset;
        let flags = *bytes.get(cursor).ok_or(RakNetError::MalformedPacket)?;
        cursor = cursor.checked_add(1).ok_or(RakNetError::MalformedPacket)?;

        let reliability = WireReliability::from_u8((flags & 0xE0) >> 5)?;
        let is_split = (flags & FRAME_FLAG_SPLIT) != 0;

        let bit_len = read_u16_be(bytes, cursor)?;
        cursor = cursor.checked_add(2).ok_or(RakNetError::MalformedPacket)?;
        if bit_len == 0 {
            return Err(RakNetError::MalformedPacket);
        }
        let byte_len = usize::from(bit_len).div_ceil(8);

        let reliable_index = if reliability.is_reliable() {
            let idx = U24::decode(bytes, cursor)?;
            cursor = cursor.checked_add(3).ok_or(RakNetError::MalformedPacket)?;
            Some(idx)
        } else {
            None
        };

        let sequencing_index = if reliability.is_sequenced() {
            let idx = U24::decode(bytes, cursor)?;
            cursor = cursor.checked_add(3).ok_or(RakNetError::MalformedPacket)?;
            Some(idx)
        } else {
            None
        };

        let (ordering_index, ordering_channel) = if reliability.is_ordered() {
            let idx = U24::decode(bytes, cursor)?;
            cursor = cursor.checked_add(3).ok_or(RakNetError::MalformedPacket)?;
            let ch_raw = *bytes.get(cursor).ok_or(RakNetError::MalformedPacket)?;
            cursor = cursor.checked_add(1).ok_or(RakNetError::MalformedPacket)?;
            let ch = ChannelId::try_from(ch_raw).map_err(|_| RakNetError::MalformedPacket)?;
            (Some(idx), Some(ch))
        } else {
            (None, None)
        };

        let split = if is_split {
            let count = read_u32_be(bytes, cursor)?;
            cursor = cursor.checked_add(4).ok_or(RakNetError::MalformedPacket)?;
            let id = read_u16_be(bytes, cursor)?;
            cursor = cursor.checked_add(2).ok_or(RakNetError::MalformedPacket)?;
            let index = read_u32_be(bytes, cursor)?;
            cursor = cursor.checked_add(4).ok_or(RakNetError::MalformedPacket)?;
            if count == 0 || index >= count {
                return Err(RakNetError::MalformedPacket);
            }
            Some(SplitHeader { count, id, index })
        } else {
            None
        };

        let payload_end = cursor
            .checked_add(byte_len)
            .ok_or(RakNetError::MalformedPacket)?;
        let payload_slice = bytes
            .get(cursor..payload_end)
            .ok_or(RakNetError::MalformedPacket)?;

        Ok((
            Self {
                reliability,
                reliable_index,
                sequencing_index,
                ordering_index,
                ordering_channel,
                split,
                payload: Bytes::copy_from_slice(payload_slice),
            },
            payload_end,
        ))
    }

    pub fn encode(&self, out: &mut BytesMut) -> Result<(), RakNetError> {
        if self.payload.is_empty() {
            return Err(RakNetError::MalformedPacket);
        }
        let bit_len = self
            .payload
            .len()
            .checked_mul(8)
            .and_then(|bits| u16::try_from(bits).ok())
            .ok_or(RakNetError::PacketTooLarge)?;

        let mut flags = (self.reliability as u8) << 5;
        if self.split.is_some() {
            flags |= FRAME_FLAG_SPLIT;
        }
        out.put_u8(flags);
        out.put_u16(bit_len);

        if self.reliability.is_reliable() {
            self.reliable_index.unwrap_or(U24::ZERO).encode(out);
        }
        if self.reliability.is_sequenced() {
            self.sequencing_index.unwrap_or(U24::ZERO).encode(out);
        }
        if self.reliability.is_ordered() {
            let ch = self.ordering_channel.unwrap_or(ChannelId(0));
            if !ch.is_valid() {
                return Err(RakNetError::MalformedPacket);
            }
            self.ordering_index.unwrap_or(U24::ZERO).encode(out);
            out.put_u8(ch.0);
        }
        if let Some(split) = self.split {
            if split.count == 0 || split.index >= split.count {
                return Err(RakNetError::MalformedPacket);
            }
            out.put_u32(split.count);
            out.put_u16(split.id);
            out.put_u32(split.index);
        }
        out.put_slice(&self.payload);
        Ok(())
    }
}

/// Connected RakNet data datagram (`0x80..=0x9F`, 24-bit sequence, 1+ encapsulated frames).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDatagram {
    pub flags: u8,
    pub sequence: U24,
    pub frames: Vec<EncapsulatedFrame>,
}

impl DataDatagram {
    pub fn decode(bytes: &[u8]) -> Result<Self, RakNetError> {
        let flags = *bytes.first().ok_or(RakNetError::MalformedPacket)?;
        if !matches!(classify_datagram_header(flags), DatagramHeaderKind::Data(_)) {
            return Err(RakNetError::MalformedPacket);
        }
        if bytes.len() < 4 {
            return Err(RakNetError::MalformedPacket);
        }
        let sequence = U24::decode(bytes, 1)?;
        let mut cursor = 4usize;
        let mut frames = Vec::new();

        while cursor < bytes.len() {
            if frames.len() >= MAX_FRAMES_PER_DATAGRAM {
                return Err(RakNetError::PacketTooLarge);
            }
            let (frame, next) = EncapsulatedFrame::decode(bytes, cursor)?;
            frames.push(frame);
            cursor = next;
        }

        if frames.is_empty() {
            return Err(RakNetError::MalformedPacket);
        }

        Ok(Self {
            flags,
            sequence,
            frames,
        })
    }

    pub fn encode(&self) -> Result<Bytes, RakNetError> {
        if !matches!(
            classify_datagram_header(self.flags),
            DatagramHeaderKind::Data(_)
        ) || self.frames.is_empty()
        {
            return Err(RakNetError::MalformedPacket);
        }
        let estimated: usize = 4usize.saturating_add(
            self.frames
                .iter()
                .map(|f| f.header_size().saturating_add(f.payload.len()))
                .sum::<usize>(),
        );
        let mut out = BytesMut::with_capacity(estimated);
        out.put_u8(self.flags);
        self.sequence.encode(&mut out);
        for frame in &self.frames {
            frame.encode(&mut out)?;
        }
        Ok(out.freeze())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn u24_wrapping_arithmetic_and_ordering() {
        let max = U24::new(U24::MASK);
        let zero = U24::ZERO;
        let one = U24::new(1);

        assert_eq!(max.next(), zero);
        assert_eq!(zero.wrapping_sub(1), max);
        assert_eq!(seq_diff(zero, max), 1);
        assert_eq!(seq_diff(max, zero), -1);
        assert!(seq_lt(max, zero));
        assert!(seq_lt(max, one));
        assert!(!seq_lt(zero, max));
        assert!(!seq_lt(one, one));
        assert_eq!(seq_diff(one, one), 0);

        let wrapped = U24::new(0x0100_0005);
        assert_eq!(wrapped.value(), 5);
        assert_eq!(U24::from_le_bytes(max.to_le_bytes()), max);
    }

    #[test]
    fn datagram_roundtrip_all_frame_variants() {
        let dg = DataDatagram {
            flags: DATAGRAM_FLAG_DATA_DEFAULT,
            sequence: U24::new(0x00AB_CDEF),
            frames: vec![
                EncapsulatedFrame {
                    reliability: WireReliability::Unreliable,
                    reliable_index: None,
                    sequencing_index: None,
                    ordering_index: None,
                    ordering_channel: None,
                    split: None,
                    payload: Bytes::from_static(b"\x00\x01\x02"),
                },
                EncapsulatedFrame {
                    reliability: WireReliability::ReliableOrdered,
                    reliable_index: Some(U24::new(12)),
                    sequencing_index: None,
                    ordering_index: Some(U24::new(3)),
                    ordering_channel: Some(ChannelId(2)),
                    split: Some(SplitHeader {
                        count: 4,
                        id: 99,
                        index: 1,
                    }),
                    payload: Bytes::from_static(b"\x86\x00\x01hello"),
                },
                EncapsulatedFrame {
                    reliability: WireReliability::ReliableSequenced,
                    reliable_index: Some(U24::new(13)),
                    sequencing_index: Some(U24::new(7)),
                    ordering_index: Some(U24::new(4)),
                    ordering_channel: Some(ChannelId(31)),
                    split: None,
                    payload: Bytes::from_static(b"seq"),
                },
            ],
        };

        let wire = dg.encode().unwrap();
        let decoded = DataDatagram::decode(&wire).unwrap();
        assert_eq!(decoded, dg);
    }

    #[test]
    fn datagram_rejects_invalid_channel_zero_bits_and_truncated_payload() {
        // Zero bit length
        let zero_bits = [0x84, 0, 0, 0, 0x00, 0x00, 0x00];
        assert!(matches!(
            DataDatagram::decode(&zero_bits),
            Err(RakNetError::MalformedPacket)
        ));

        // Channel 32 (invalid, must be < 32)
        let bad_channel = [
            0x84, 0, 0, 0,    // datagram header + seq 0
            0x60, // ReliableOrdered (3 << 5)
            0x00, 0x08, // 8 bits = 1 byte
            0, 0, 0, // reliable idx
            0, 0, 0,  // order idx
            32, // invalid channel
            0xAA,
        ];
        assert!(matches!(
            DataDatagram::decode(&bad_channel),
            Err(RakNetError::MalformedPacket)
        ));

        // Truncated payload (claims 16 bits = 2 bytes, only 1 byte available)
        let truncated = [0x84, 0, 0, 0, 0x00, 0x00, 0x10, 0xAA];
        assert!(matches!(
            DataDatagram::decode(&truncated),
            Err(RakNetError::MalformedPacket)
        ));

        // Invalid split header (index == count)
        let bad_split = [
            0x84, 0, 0, 0,    // header + seq
            0x10, // Unreliable + split
            0x00, 0x08, // 1 byte
            0, 0, 0, 2, // count = 2
            0, 1, // id = 1
            0, 0, 0, 2, // index = 2 (invalid)
            0xAA,
        ];
        assert!(matches!(
            DataDatagram::decode(&bad_split),
            Err(RakNetError::MalformedPacket)
        ));
    }
}
