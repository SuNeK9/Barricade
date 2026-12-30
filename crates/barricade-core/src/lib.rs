//! Domain types shared across transport, codecs, and the server. No I/O.

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BuildVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
}

impl BuildVersion {
    pub const PZ_42_23: Self = Self::new(42, 23, 0);

    pub const fn new(major: u16, minor: u16, patch: u16) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

impl fmt::Display for BuildVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PeerId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct OnlineId(pub i16);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PlayerGuid(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ServerTick(pub u64);

impl ServerTick {
    /// Advances one tick, wrapping to zero after `u64::MAX`.
    pub const fn next(self) -> Self {
        self.wrapping_add(1)
    }

    pub const fn wrapping_add(self, ticks: u64) -> Self {
        Self(self.0.wrapping_add(ticks))
    }

    pub fn checked_add(self, ticks: u64) -> Option<Self> {
        self.0.checked_add(ticks).map(Self)
    }
}

pub const CHUNK_SIZE_SQUARES: i32 = 8;
pub const CHUNKS_PER_CELL: i32 = 32;
pub const CELL_SIZE_SQUARES: i32 = CHUNK_SIZE_SQUARES * CHUNKS_PER_CELL;
pub const MIN_Z_LEVEL: i8 = -32;
pub const MAX_Z_LEVEL: i8 = 31;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WorldPos {
    pub x: f32,
    pub y: f32,
    pub z: i8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SquareCoord {
    pub x: i32,
    pub y: i32,
    pub z: i8,
}

impl SquareCoord {
    pub const fn chunk_coord(&self) -> ChunkCoord {
        ChunkCoord {
            x: self.x.div_euclid(CHUNK_SIZE_SQUARES),
            y: self.y.div_euclid(CHUNK_SIZE_SQUARES),
        }
    }

    pub const fn cell_coord(&self) -> CellCoord {
        CellCoord {
            x: self.x.div_euclid(CELL_SIZE_SQUARES),
            y: self.y.div_euclid(CELL_SIZE_SQUARES),
        }
    }

    pub const fn is_valid_z(z: i8) -> bool {
        z >= MIN_Z_LEVEL && z <= MAX_Z_LEVEL
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ChunkCoord {
    pub x: i32,
    pub y: i32,
}

impl ChunkCoord {
    pub const fn cell_coord(&self) -> CellCoord {
        CellCoord {
            x: self.x.div_euclid(CHUNKS_PER_CELL),
            y: self.y.div_euclid(CHUNKS_PER_CELL),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CellCoord {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PacketDirection {
    ClientToServer,
    ServerToClient,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Reliability {
    Unreliable,
    UnreliableSequenced,
    Reliable,
    ReliableOrdered,
    ReliableSequenced,
}

/// Ordering channel in `0..32`. Use `try_from` for untrusted values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u8")]
pub struct ChannelId(pub u8);

impl ChannelId {
    pub const fn is_valid(self) -> bool {
        self.0 < 32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("ordering channel {0} is outside 0..32")]
pub struct InvalidChannelId(pub u8);

impl TryFrom<u8> for ChannelId {
    type Error = InvalidChannelId;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        let channel = Self(value);
        if channel.is_valid() {
            Ok(channel)
        } else {
            Err(InvalidChannelId(value))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_version_includes_patch() {
        assert_eq!(BuildVersion::PZ_42_23.to_string(), "42.23.0");
        assert_eq!(BuildVersion::new(1, 2, 34).to_string(), "1.2.34");
    }

    #[test]
    fn square_and_chunk_agree_on_cell_boundaries() {
        // (square, expected chunk, expected cell) on each side of the origin.
        let cases = [
            (i32::MIN, -268_435_456, -8_388_608),
            (-257, -33, -2),
            (-256, -32, -1),
            (-9, -2, -1),
            (-8, -1, -1),
            (-1, -1, -1),
            (0, 0, 0),
            (7, 0, 0),
            (8, 1, 0),
            (255, 31, 0),
            (256, 32, 1),
            (i32::MAX, 268_435_455, 8_388_607),
        ];
        for (x, cx, cell_x) in cases {
            for (y, cy, cell_y) in cases {
                let square = SquareCoord { x, y, z: -1 };
                let chunk = ChunkCoord { x: cx, y: cy };
                let cell = CellCoord {
                    x: cell_x,
                    y: cell_y,
                };
                assert_eq!(square.chunk_coord(), chunk, "{square:?}");
                assert_eq!(square.cell_coord(), cell, "{square:?}");
                assert_eq!(chunk.cell_coord(), cell, "{chunk:?}");
            }
        }
    }

    #[test]
    fn z_bounds_are_inclusive() {
        for z in i8::MIN..=i8::MAX {
            assert_eq!(SquareCoord::is_valid_z(z), (-32..=31).contains(&z));
        }
    }

    #[test]
    fn ticks_wrap_or_report_overflow() {
        assert_eq!(ServerTick(9).next(), ServerTick(10));
        assert_eq!(ServerTick(9).checked_add(2), Some(ServerTick(11)));
        let last = ServerTick(u64::MAX);
        assert_eq!(last.next(), ServerTick(0));
        assert_eq!(last.wrapping_add(2), ServerTick(1));
        assert_eq!(last.checked_add(1), None);
    }

    #[test]
    fn ordering_channels_are_zero_based() {
        assert!(ChannelId(0).is_valid());
        assert!(ChannelId(31).is_valid());
        assert!(!ChannelId(32).is_valid());
        assert!(!ChannelId(u8::MAX).is_valid());
        assert_eq!(ChannelId::try_from(31), Ok(ChannelId(31)));
        assert_eq!(ChannelId::try_from(32), Err(InvalidChannelId(32)));
    }
}
