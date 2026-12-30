use std::sync::LazyLock;

use knox_core::{CHUNK_SIZE_SQUARES, ChunkCoord};

use crate::storage::crc32;

pub trait ChunkProvider: Send + Sync {
    /// One complete zlib stream, before splitting it into SentChunk packets.
    fn get_chunk_wire_bytes(&self, coord: ChunkCoord) -> Option<Vec<u8>>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FlatWorldChunkProvider;

impl ChunkProvider for FlatWorldChunkProvider {
    fn get_chunk_wire_bytes(&self, _coord: ChunkCoord) -> Option<Vec<u8>> {
        // RequestZipList binds the coordinates to a request ID outside the record.
        static WIRE: LazyLock<Option<Vec<u8>>> = LazyLock::new(flat_chunk);
        WIRE.clone()
    }
}

fn flat_chunk() -> Option<Vec<u8>> {
    // floors_exterior_natural_01_0: base tileset 21, zero-based sheet and tile.
    const FLOOR: u32 = (21 - 1) << 10;
    const SOIL: u8 = 10;

    // Single-level v253 layout observed in b4223_m1_flow event #5523.
    let mut body = vec![0, 0x0f, 0, 1, 0x1f, 0, 0];
    body.extend([0; 12]); // max Z, min Z, blood splat count
    for _ in 0..CHUNK_SIZE_SQUARES.pow(2) {
        body.extend((1u64 << 32).to_be_bytes()); // Z mask starts at -32
        body.extend([3, 0, SOIL, 0]); // initialized square, no erosion categories
        // Tile _0 has grass properties but no texture in 42.23.0 Tiles2x.floor.
        // Keep it as getFloor() and draw the packed _17 surface above it.
        body.push(0x13);
        for sprite in [FLOOR, FLOOR + 17] {
            body.extend([0, 1, 0]);
            body.extend(sprite.to_be_bytes());
            body.push(0);
        }
        body.push(0);
    }
    body.push(1); // initialized chunk erosion data
    body.extend([0; 8]);
    body.extend(0.625f32.to_be_bytes());
    body.extend(0.625f32.to_be_bytes());
    body.push(SOIL);
    body.extend([0; 4]);
    body.extend((-1i32).to_be_bytes()); // no loot respawn
    body.extend([0; 2]);

    // RFC 1950 with one final stored DEFLATE block. Only LEN and NLEN are LE.
    let len = u16::try_from(17 + body.len()).ok()?;
    let mut wire = Vec::with_capacity(usize::from(len) + 11);
    wire.extend([0x78, 0x01, 0x01]);
    wire.extend(len.to_le_bytes());
    wire.extend((!len).to_le_bytes());
    let start = wire.len();
    wire.push(0);
    wire.extend(253i32.to_be_bytes());
    wire.extend(i32::from(len).to_be_bytes());
    wire.extend(u64::from(crc32(&body)).to_be_bytes());
    wire.extend(body);

    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &wire[start..] {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    wire.extend(((b << 16) | a).to_be_bytes());
    Some(wire)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunk(x: i32, y: i32) -> Vec<u8> {
        FlatWorldChunkProvider
            .get_chunk_wire_bytes(ChunkCoord { x, y })
            .unwrap()
    }

    fn inflate_stored(wire: &[u8]) -> &[u8] {
        assert_eq!(&wire[..3], &[0x78, 0x01, 0x01]);
        let len = u16::from_le_bytes(wire[3..5].try_into().unwrap());
        assert_eq!(&wire[5..7], &(!len).to_le_bytes());
        let (record, trailer) = wire[7..].split_at(usize::from(len));
        let mut a = 1u32;
        let mut b = 0u32;
        for &byte in record {
            a = (a + u32::from(byte)) % 65_521;
            b = (b + a) % 65_521;
        }
        assert_eq!(trailer, &((b << 16) | a).to_be_bytes());
        record
    }

    #[test]
    fn stored_chunk_has_v253_header_and_valid_checksums() {
        let wire = chunk(0, 0);
        let record = inflate_stored(&wire);
        let header = knox_formats::parse_chunk_bin_header(record).unwrap();
        assert_eq!(header.world_version, 253);
        assert_eq!(header.payload_len + 9, record.len());
        // Independent zlib.crc32(record[17:]) and zlib.adler32(record).
        assert_eq!(&record[9..17], &0x4a3f_0843u64.to_be_bytes());
        assert_eq!(&wire[wire.len() - 4..], &0x02d7_3c8du32.to_be_bytes());
    }

    #[test]
    fn all_64_columns_have_a_grass_floor_and_visible_surface_at_z_zero() {
        let wire = chunk(-1, -32);
        let record = inflate_stored(&wire);
        assert_eq!(&record[24..32], &[0; 8]);
        let (columns, rest) = record[36..record.len() - 28].as_chunks::<30>();
        assert!(rest.is_empty());
        assert_eq!(columns.len(), 64);
        for column in columns {
            assert_eq!(&column[..8], &(1u64 << 32).to_be_bytes());
            assert_eq!(&column[12..16], &[0x13, 0, 1, 0]);
            assert_eq!(&column[16..20], &0x5000u32.to_be_bytes());
            assert_eq!(&column[20..24], &[0, 0, 1, 0]);
            assert_eq!(&column[24..28], &0x5011u32.to_be_bytes());
            assert_eq!(&column[28..], &[0, 0]);
        }
    }

    #[test]
    fn flat_world_is_deterministic_across_signed_coordinates() {
        let first = chunk(-1, -32);
        assert_eq!(chunk(-1, -32), first);
        assert_eq!(chunk(1337, 1172), first);
        assert_eq!(chunk(i32::MIN, i32::MAX), first);
    }
}
