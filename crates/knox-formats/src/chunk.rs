//! Build `42.23.0` (`WorldVersion 253`) `IsoChunk` synthesizer and bounded `NativeMapLoader`.

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use knox_core::{CHUNK_SIZE_SQUARES, CHUNKS_PER_CELL, CellCoord, ChunkCoord, SquareCoord};

use crate::error::FormatError;
use crate::lotpack::{
    ExtractedContainer, ExtractedDoor, LotChunkTiles, LotHeaderFull, LotPackIndex,
    extract_chunk_features, parse_lotheader_full, parse_lotpack_chunk_indexed,
};
use crate::map::{
    MAX_CHUNK_BIN_BYTES, cell_lotheader_path, cell_lotpack_path, parse_chunk_bin_header,
    save_chunk_path,
};
use crate::zlib::{crc32_ieee, encode_zlib_stored};

/// Project Zomboid Build `42.23.0` world serialization version (`0x000000FD`).
pub const WORLD_VERSION_42_23: i32 = 253;

/// Fixed 17-byte outer header length of a Build `42.23.0` `IsoChunk` payload:
/// `flags: u8 (0x00)` + `world_version: i32 BE (253)` + `total_len: i32 BE` + `crc32: i64 BE`.
pub const ISO_CHUNK_OUTER_HEADER_LEN: usize = 17;

/// Default maximum number of decoded cells held in `NativeMapLoader`'s LRU cache.
pub const DEFAULT_CELL_CACHE_CAPACITY: usize = 16;

/// Maximum `.lotheader` file size accepted when loading from disk (16 MiB).
const MAX_LOTHEADER_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Maximum `.lotpack` file size accepted when loading from disk (64 MiB).
const MAX_LOTPACK_FILE_BYTES: u64 = 64 * 1024 * 1024;

const ISO_OBJECT_CLASS_STATIC: u8 = 0x00;
const ISO_SQUARE_BIT_1_OBJ: u8 = 0x11;
const ISO_SQUARE_BIT_2_OBJ: u8 = 0x13;
const ISO_SQUARE_BIT_3_OBJ: u8 = 0x15;
const ISO_SQUARE_BIT_N_OBJ: u8 = 0x19;

/// Synthesized Build `42.23.0` (`WorldVersion 253`) chunk ready for `0x0028 SentChunk` streaming
/// and server world-state registration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynthesizedChunk {
    pub coord: ChunkCoord,
    pub raw_iso_chunk: Vec<u8>,
    pub wire_compressed: Vec<u8>,
    pub checksum: i64,
    pub doors: Vec<ExtractedDoor>,
    pub containers: Vec<ExtractedContainer>,
}

/// Resolves a Build `42.23.0` tile sprite name (e.g., `"blends_street_01_101"`) to a numeric
/// `IsoSprite` ID (`i32 BE`) for `IsoChunk` object serialization.
///
/// Known Build `42.23.0` tileset base offsets verified against live `42.23.0` chunks are mapped
/// directly; unknown or synthetic sprite names receive a deterministic positive fallback ID so
/// serialization never fails or collides with `-1`.
#[must_use]
pub fn resolve_sprite_id(sprite_name: &str) -> i32 {
    let (prefix, tile_index) = match sprite_name.rsplit_once('_') {
        Some((p, idx)) => match idx.parse::<u32>() {
            Ok(n) => (p, n),
            Err(_) => (sprite_name, 0),
        },
        None => (sprite_name, 0),
    };

    if let Some(base) = known_tileset_base_id(prefix) {
        return base.saturating_add((tile_index & 0x3FF) as i32);
    }

    // Deterministic clean-room fallback in high tileset range (0x10_0000..0x3F_FC00).
    let mut hash = 2_166_136_261u32;
    for &b in prefix.as_bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16_777_619);
    }
    let sheet = 1024 + (hash % 3072);
    ((sheet << 10) | (tile_index & 0x3FF)) as i32
}

fn known_tileset_base_id(prefix: &str) -> Option<i32> {
    match prefix {
        "appliances_refrigeration_01" => Some(0x0000_0800),
        "carpentry_01" => Some(0x0000_1400),
        "fixtures_counters_01" => Some(0x0000_2800),
        "fixtures_doors_01" => Some(0x0000_2C00),
        "fixtures_doors_frames_01" => Some(0x0000_3000),
        "floors_exterior_street_01" => Some(0x0000_5400),
        "floors_exterior_tilesandstone_01" => Some(0x0000_5800),
        "floors_interior_tilesandwood_01" => Some(0x0000_6000),
        "floors_rugs_01" => Some(0x0000_6400),
        "overlay_grime_floor_01" => Some(0x0000_E800),
        "walls_interior_house_01" => Some(0x0001_5000),
        "walls_interior_detailing_01" => Some(0x0001_C800),
        "blends_natural_01" => Some(0x0001_F000),
        "blends_street_01" => Some(0x0001_F400),
        _ => None,
    }
}

/// Synthesizes a valid Build `42.23.0` (`WorldVersion 253`) flat 8×8 chunk at `z = 0` covered with
/// `floor_sprite`.
pub fn build_flat_chunk_42_23(
    coord: ChunkCoord,
    floor_sprite: &str,
) -> Result<SynthesizedChunk, FormatError> {
    if floor_sprite.is_empty() {
        return Err(FormatError::InvalidLayout {
            context: "flat chunk",
            message: "floor sprite name must not be empty".to_owned(),
        });
    }

    let sprite_id = resolve_sprite_id(floor_sprite);
    let mut columns: [[BTreeMap<i8, Vec<i32>>; 8]; 8] =
        std::array::from_fn(|_| std::array::from_fn(|_| BTreeMap::new()));
    for col in &mut columns {
        for cell in col {
            cell.insert(0, vec![sprite_id]);
        }
    }

    encode_iso_chunk_v253(coord, 0, 0, &columns, Vec::new(), Vec::new())
}

/// Synthesizes a Build `42.23.0` (`WorldVersion 253`) `IsoChunk` payload from decoded `.lotpack`
/// tile stacks and extracts global-coordinate doors and containers.
pub fn synthesize_chunk_42_23(
    coord: ChunkCoord,
    header: &LotHeaderFull,
    tiles: &LotChunkTiles,
) -> Result<SynthesizedChunk, FormatError> {
    let mut columns: [[BTreeMap<i8, Vec<i32>>; 8]; 8] =
        std::array::from_fn(|_| std::array::from_fn(|_| BTreeMap::new()));
    let mut min_level: i32 = 0;
    let mut max_level: i32 = 0;

    for sq in &tiles.squares {
        let lx = usize::from(sq.local_x);
        let ly = usize::from(sq.local_y);
        if lx >= CHUNK_SIZE_SQUARES as usize || ly >= CHUNK_SIZE_SQUARES as usize {
            return Err(FormatError::InvalidLayout {
                context: "chunk synthesis",
                message: format!(
                    "square ({}, {}) out of 8x8 chunk bounds",
                    sq.local_x, sq.local_y
                ),
            });
        }
        if !SquareCoord::is_valid_z(sq.z) {
            return Err(FormatError::InvalidLayout {
                context: "chunk synthesis",
                message: format!("square Z level {} out of range -32..=31", sq.z),
            });
        }
        if sq.tile_indices.is_empty() {
            continue;
        }

        let mut sprite_ids = Vec::with_capacity(sq.tile_indices.len());
        for &tid in &sq.tile_indices {
            let name = header
                .tile_names
                .get(tid)
                .ok_or_else(|| FormatError::InvalidLayout {
                    context: "chunk synthesis",
                    message: format!("tile index {tid} out of bounds"),
                })?;
            sprite_ids.push(resolve_sprite_id(name));
        }

        let z_i32 = i32::from(sq.z);
        min_level = min_level.min(z_i32);
        max_level = max_level.max(z_i32);

        if let Some(col) = columns.get_mut(lx).and_then(|row| row.get_mut(ly)) {
            col.insert(sq.z, sprite_ids);
        }
    }

    let (doors, containers) = extract_chunk_features(coord, header, tiles);
    encode_iso_chunk_v253(coord, min_level, max_level, &columns, doors, containers)
}

fn encode_iso_chunk_v253(
    coord: ChunkCoord,
    min_level: i32,
    max_level: i32,
    columns: &[[BTreeMap<i8, Vec<i32>>; 8]; 8],
    doors: Vec<ExtractedDoor>,
    containers: Vec<ExtractedContainer>,
) -> Result<SynthesizedChunk, FormatError> {
    let mut raw = Vec::with_capacity(2048);

    // 1. Outer 17-byte Build 42.23.0 IsoChunk frame (total_len and crc32 patched after encoding body).
    raw.push(0x00); // flags
    raw.extend_from_slice(&WORLD_VERSION_42_23.to_be_bytes());
    raw.extend_from_slice(&0i32.to_be_bytes()); // total_len placeholder [5..9]
    raw.extend_from_slice(&0i64.to_be_bytes()); // crc32 placeholder [9..17]

    // 2. 19-byte IsoChunk WorldVersion 253 header [17..36].
    raw.push(0x00); // chunk flags
    raw.push(0x0F); // 4-neighbor blend directions (N|S|W|E)
    raw.push(0x00); // extra blending/room entry count = 0
    raw.extend_from_slice(&[0x01, 0x1F, 0x00, 0x00]); // verified Build 42.23.0 header constants
    raw.extend_from_slice(&max_level.to_be_bytes());
    raw.extend_from_slice(&min_level.to_be_bytes());
    raw.extend_from_slice(&0i32.to_be_bytes()); // floor blood splat count = 0

    // 3. 64 columns in X-major, Y-minor order (matching Build 42.23.0 IsoChunk & LotPack order).
    for row in columns {
        for level_map in row {
            let mut z_mask = 0u64;
            for (&z, objs) in level_map {
                if !objs.is_empty() && SquareCoord::is_valid_z(z) {
                    let bit = (i32::from(z) + 32) as u32;
                    z_mask |= 1u64 << bit;
                }
            }
            raw.extend_from_slice(&z_mask.to_be_bytes());

            // BTreeMap iterates ascending Z, matching lowest-set-bit to highest-set-bit order.
            for (&z, objs) in level_map {
                if objs.is_empty() || !SquareCoord::is_valid_z(z) {
                    continue;
                }
                // Square erosion flag: 0x00 = uninitialized (1 byte, zero extra fields).
                raw.push(0x00);

                // IsoGridSquare BitHeader object count encoding.
                match objs.len() {
                    1 => raw.push(ISO_SQUARE_BIT_1_OBJ),
                    2 => raw.push(ISO_SQUARE_BIT_2_OBJ),
                    3 => raw.push(ISO_SQUARE_BIT_3_OBJ),
                    n => {
                        let count_u16 =
                            u16::try_from(n).map_err(|_| FormatError::LimitExceeded {
                                kind: "iso square objects",
                                len: n,
                                max: usize::from(u16::MAX),
                            })?;
                        raw.push(ISO_SQUARE_BIT_N_OBJ);
                        raw.extend_from_slice(&count_u16.to_be_bytes());
                    }
                }

                for &sprite_id in objs {
                    // Static IsoObject wire record: flags(0), serialize(1), class_id(0), sprite_id, bit_header(0).
                    raw.push(0x00);
                    raw.push(0x01);
                    raw.push(ISO_OBJECT_CLASS_STATIC);
                    raw.extend_from_slice(&sprite_id.to_be_bytes());
                    raw.push(0x00);
                }

                // IsoGridSquare trailer bitheader (0x00 = no staticMovingObjects / modData / overlays).
                raw.push(0x00);
            }
        }
    }

    // 4. 28-byte IsoChunk WorldVersion 253 trailer.
    raw.push(0x01); // erosion.init = true
    raw.extend_from_slice(&0i32.to_be_bytes()); // eTickStamp
    raw.extend_from_slice(&0i32.to_be_bytes()); // eHaveSpawned
    raw.extend_from_slice(&0.5f32.to_be_bytes()); // moisture
    raw.extend_from_slice(&0.5f32.to_be_bytes()); // minerals
    raw.push(0x00); // epoch
    raw.extend_from_slice(&0i32.to_be_bytes()); // soil
    raw.extend_from_slice(&(-1i32).to_be_bytes()); // sentinel
    raw.extend_from_slice(&0u16.to_be_bytes()); // extra trailer entry count = 0

    // 5. Patch total_len and IEEE CRC-32 over raw[17..].
    let total_len = i32::try_from(raw.len()).map_err(|_| FormatError::LimitExceeded {
        kind: "synthesized chunk bytes",
        len: raw.len(),
        max: MAX_CHUNK_BIN_BYTES,
    })?;
    if raw.len() > MAX_CHUNK_BIN_BYTES {
        return Err(FormatError::LimitExceeded {
            kind: "synthesized chunk bytes",
            len: raw.len(),
            max: MAX_CHUNK_BIN_BYTES,
        });
    }
    let body = raw
        .get(ISO_CHUNK_OUTER_HEADER_LEN..)
        .ok_or(FormatError::UnexpectedEof {
            context: "synthesized chunk body",
            needed: ISO_CHUNK_OUTER_HEADER_LEN,
            remaining: raw.len(),
        })?;
    let checksum = i64::from(crc32_ieee(body));

    if let Some(len_slot) = raw.get_mut(5..9) {
        len_slot.copy_from_slice(&total_len.to_be_bytes());
    }
    if let Some(crc_slot) = raw.get_mut(9..17) {
        crc_slot.copy_from_slice(&checksum.to_be_bytes());
    }

    let wire_compressed = encode_zlib_stored(&raw);

    Ok(SynthesizedChunk {
        coord,
        raw_iso_chunk: raw,
        wire_compressed,
        checksum,
        doors,
        containers,
    })
}

struct CachedCell {
    header: LotHeaderFull,
    lotpack_bytes: Vec<u8>,
    index: LotPackIndex,
}

enum CellCacheEntry {
    Loaded(CachedCell),
    Missing,
}

/// Bounded-memory native Build `42.23.0` map cell loader and chunk synthesizer.
///
/// Caches up to `max_cached_cells` (default `16`) parsed `.lotheader`/`.lotpack` cell pairs in an
/// LRU queue so loading a 13×13 (169-chunk) spawn neighborhood reads each cell from disk once.
pub struct NativeMapLoader {
    map_dir: PathBuf,
    max_cached_cells: usize,
    cache: VecDeque<(CellCoord, CellCacheEntry)>,
}

impl NativeMapLoader {
    /// Creates a `NativeMapLoader` rooted at `map_dir` (e.g. `.../media/maps/Muldraugh, KY`) with
    /// the default bounded cache capacity (`16` cells).
    #[must_use]
    pub fn new(map_dir: PathBuf) -> Self {
        Self::with_cache_capacity(map_dir, DEFAULT_CELL_CACHE_CAPACITY)
    }

    /// Creates a `NativeMapLoader` with an explicit cell cache capacity (clamped to at least `1`).
    #[must_use]
    pub fn with_cache_capacity(map_dir: PathBuf, max_cached_cells: usize) -> Self {
        let cap = max_cached_cells.max(1);
        Self {
            map_dir,
            max_cached_cells: cap,
            cache: VecDeque::with_capacity(cap),
        }
    }

    /// Returns the number of cells currently held in the bounded cache.
    #[must_use]
    pub fn cached_cells(&self) -> usize {
        self.cache.len()
    }

    /// Loads and synthesizes the Build `42.23.0` chunk at `coord`, returning `Ok(None)` cleanly if
    /// the corresponding `.lotheader`/`.lotpack` cell files do not exist.
    pub fn load_chunk(
        &mut self,
        coord: ChunkCoord,
    ) -> Result<Option<SynthesizedChunk>, FormatError> {
        let cell = coord.cell_coord();
        let entry = self.get_or_load_cell(cell)?;
        let CellCacheEntry::Loaded(loaded) = entry else {
            return Ok(None);
        };

        let local_cx = coord.x.rem_euclid(CHUNKS_PER_CELL) as u8;
        let local_cy = coord.y.rem_euclid(CHUNKS_PER_CELL) as u8;
        let tiles = parse_lotpack_chunk_indexed(
            &loaded.lotpack_bytes,
            &loaded.index,
            &loaded.header,
            local_cx,
            local_cy,
        )?;

        let synthesized = synthesize_chunk_42_23(coord, &loaded.header, &tiles)?;
        Ok(Some(synthesized))
    }

    /// Loads a raw Build `42.23.0` saved chunk blob from `save_dir/map/<x>/<y>.bin`, validating
    /// its header and length bounds. Returns `Ok(None)` if the file does not exist.
    pub fn load_save_chunk_blob(
        save_dir: &Path,
        coord: ChunkCoord,
    ) -> Result<Option<Vec<u8>>, FormatError> {
        let path = save_chunk_path(save_dir, coord);
        let Some(raw) = read_bounded_file_optional(&path, MAX_CHUNK_BIN_BYTES as u64, "chunk.bin")?
        else {
            return Ok(None);
        };
        let _header = parse_chunk_bin_header(&raw)?;
        Ok(Some(raw))
    }

    fn get_or_load_cell(&mut self, cell: CellCoord) -> Result<&CellCacheEntry, FormatError> {
        if let Some(pos) = self.cache.iter().position(|(c, _)| *c == cell) {
            if let Some(item) = self.cache.remove(pos) {
                self.cache.push_back(item);
            }
            return self
                .cache
                .back()
                .map(|(_, entry)| entry)
                .ok_or(FormatError::InvalidLayout {
                    context: "cell cache",
                    message: "cache unexpectedly empty after promotion".to_owned(),
                });
        }

        let lh_path = cell_lotheader_path(&self.map_dir, cell);
        let lp_path = cell_lotpack_path(&self.map_dir, cell);

        let entry = match (
            read_bounded_file_optional(&lh_path, MAX_LOTHEADER_FILE_BYTES, "lotheader")?,
            read_bounded_file_optional(&lp_path, MAX_LOTPACK_FILE_BYTES, "lotpack")?,
        ) {
            (Some(lh_bytes), Some(lp_bytes)) => {
                let header = parse_lotheader_full(&lh_bytes)?;
                let index = LotPackIndex::parse(&lp_bytes)?;
                CellCacheEntry::Loaded(CachedCell {
                    header,
                    lotpack_bytes: lp_bytes,
                    index,
                })
            }
            _ => CellCacheEntry::Missing,
        };

        if self.cache.len() >= self.max_cached_cells {
            self.cache.pop_front();
        }
        self.cache.push_back((cell, entry));

        self.cache
            .back()
            .map(|(_, entry)| entry)
            .ok_or(FormatError::InvalidLayout {
                context: "cell cache",
                message: "cache unexpectedly empty after insert".to_owned(),
            })
    }
}

fn read_bounded_file_optional(
    path: &Path,
    max_bytes: u64,
    kind: &'static str,
) -> Result<Option<Vec<u8>>, FormatError> {
    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(FormatError::Io(err)),
    };
    let meta_len = file.metadata()?.len();
    if meta_len > max_bytes {
        return Err(FormatError::LimitExceeded {
            kind,
            len: usize::try_from(meta_len).unwrap_or(usize::MAX),
            max: usize::try_from(max_bytes).unwrap_or(usize::MAX),
        });
    }
    let mut raw = Vec::with_capacity(usize::try_from(meta_len).unwrap_or(0));
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut raw)?;
    if (raw.len() as u64) > max_bytes {
        return Err(FormatError::LimitExceeded {
            kind,
            len: raw.len(),
            max: usize::try_from(max_bytes).unwrap_or(usize::MAX),
        });
    }
    Ok(Some(raw))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;
    use crate::lotpack::{LOTPACK_CHUNK_COUNT, LOTPACK_CHUNKS_PER_CELL, LotSquareTiles};
    use crate::map::{LOTHEADER_MAGIC, LOTPACK_MAGIC};
    use crate::zlib::decode_zlib_stored;

    #[test]
    fn builds_valid_flat_chunk_42_23_with_crc_and_zlib_roundtrip() {
        let coord = ChunkCoord { x: 1336, y: 1172 };
        let chunk = build_flat_chunk_42_23(coord, "blends_street_01_101").unwrap();

        assert_eq!(chunk.coord, coord);
        assert!(chunk.doors.is_empty());
        assert!(chunk.containers.is_empty());

        // Validate outer 9-byte chunk.bin header compatibility + world_version == 253.
        let bin_hdr = parse_chunk_bin_header(&chunk.raw_iso_chunk).unwrap();
        assert_eq!(bin_hdr.world_version, WORLD_VERSION_42_23);
        assert_eq!(bin_hdr.payload_len + 9, chunk.raw_iso_chunk.len());

        // Validate CRC-32 embedded at bytes [9..17] matches raw[17..].
        let embedded_crc = i64::from_be_bytes(chunk.raw_iso_chunk[9..17].try_into().unwrap());
        assert_eq!(embedded_crc, chunk.checksum);
        assert_eq!(
            embedded_crc,
            i64::from(crc32_ieee(&chunk.raw_iso_chunk[17..]))
        );

        // Validate zlib wire decompression reproduces raw_iso_chunk bit-for-bit.
        let decompressed = decode_zlib_stored(&chunk.wire_compressed).unwrap();
        assert_eq!(decompressed, chunk.raw_iso_chunk);

        // Exact expected size for flat 64-square chunk:
        // 17 outer + 19 header + 64 * (8 zmask + 1 er + 1 bh + 8 obj + 1 sq_end) + 28 trailer = 1280 bytes.
        assert_eq!(chunk.raw_iso_chunk.len(), 17 + 19 + 64 * 19 + 28);
    }

    #[test]
    fn synthesizes_multilevel_chunk_with_basement_doors_and_containers() {
        let header = LotHeaderFull {
            magic: LOTHEADER_MAGIC,
            version: 1,
            min_level: -1,
            max_level: 1,
            width: 8,
            height: 8,
            tile_names: vec![
                "floors_exterior_street_01_0".to_owned(),
                "floors_interior_tilesandwood_01_43".to_owned(),
                "walls_interior_house_01_37".to_owned(),
                "fixtures_doors_01_36".to_owned(),
                "appliances_refrigeration_01_5".to_owned(),
            ],
            rooms: Vec::new(),
            buildings: Vec::new(),
            zombie_intensity: Vec::new(),
        };
        let tiles = LotChunkTiles {
            local_cx: 24,
            local_cy: 20,
            squares: vec![
                LotSquareTiles {
                    local_x: 0,
                    local_y: 0,
                    z: -1,
                    room_id: None,
                    tile_indices: vec![0],
                },
                LotSquareTiles {
                    local_x: 0,
                    local_y: 0,
                    z: 0,
                    room_id: Some(0),
                    tile_indices: vec![1, 2, 3, 4],
                },
                LotSquareTiles {
                    local_x: 0,
                    local_y: 0,
                    z: 1,
                    room_id: None,
                    tile_indices: vec![0, 2],
                },
            ],
            doors: Vec::new(),
            containers: Vec::new(),
        };

        let coord = ChunkCoord { x: 1336, y: 1172 };
        let chunk = synthesize_chunk_42_23(coord, &header, &tiles).unwrap();

        // max_level = 1 at [24..28], min_level = -1 at [28..32]
        assert_eq!(
            i32::from_be_bytes(chunk.raw_iso_chunk[24..28].try_into().unwrap()),
            1
        );
        assert_eq!(
            i32::from_be_bytes(chunk.raw_iso_chunk[28..32].try_into().unwrap()),
            -1
        );
        // Column (0,0) Z-mask at [36..44] must have bits 31 (z=-1), 32 (z=0), 33 (z=1) = 0x0000_0003_8000_0000
        assert_eq!(
            u64::from_be_bytes(chunk.raw_iso_chunk[36..44].try_into().unwrap()),
            0x0000_0003_8000_0000
        );

        assert_eq!(chunk.doors.len(), 1);
        assert_eq!(
            chunk.doors[0].square,
            SquareCoord {
                x: 1336 * 8,
                y: 1172 * 8,
                z: 0,
            }
        );
        assert!(!chunk.doors[0].north);

        assert_eq!(chunk.containers.len(), 1);
        assert_eq!(chunk.containers[0].container_type, "fridge");
        assert_eq!(chunk.containers[0].index, 3);
        assert_eq!(
            decode_zlib_stored(&chunk.wire_compressed).unwrap(),
            chunk.raw_iso_chunk
        );
    }

    #[test]
    fn native_map_loader_caches_cells_handles_missing_and_loads_save_blobs() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "knox_formats_loader_{}_{}",
            std::process::id(),
            unique
        ));
        let map_dir = root.join("map_cells");
        let save_dir = root.join("save");
        fs::create_dir_all(&map_dir).unwrap();

        // Create 3 synthetic cells to verify cache eviction at capacity=2.
        for cell_x in 0..3 {
            let mut lh = Vec::new();
            lh.extend_from_slice(&LOTHEADER_MAGIC);
            lh.extend_from_slice(&1i32.to_le_bytes());
            lh.extend_from_slice(&2i32.to_le_bytes());
            lh.extend_from_slice(b"blends_street_01_101\nfixtures_doors_01_5\n");
            lh.extend_from_slice(&8i32.to_le_bytes());
            lh.extend_from_slice(&8i32.to_le_bytes());
            lh.extend_from_slice(&0i32.to_le_bytes());
            lh.extend_from_slice(&0i32.to_le_bytes());
            lh.extend_from_slice(&0i32.to_le_bytes()); // 0 rooms
            lh.extend_from_slice(&0i32.to_le_bytes()); // 0 buildings
            fs::write(
                cell_lotheader_path(&map_dir, CellCoord { x: cell_x, y: 0 }),
                lh,
            )
            .unwrap();

            let mut lp = Vec::new();
            lp.extend_from_slice(&LOTPACK_MAGIC);
            lp.extend_from_slice(&1i32.to_le_bytes());
            lp.extend_from_slice(&(LOTPACK_CHUNK_COUNT as i32).to_le_bytes());
            let base = (12 + LOTPACK_CHUNK_COUNT * 8) as u64;
            let words = [3i32, -1, 0, 1];
            let rec_len = (words.len() * 4) as u64;
            for slot in 0..LOTPACK_CHUNK_COUNT {
                let off = if slot == 0 { base } else { base + rec_len };
                lp.extend_from_slice(&off.to_le_bytes());
            }
            for w in words {
                lp.extend_from_slice(&w.to_le_bytes());
            }
            fs::write(
                cell_lotpack_path(&map_dir, CellCoord { x: cell_x, y: 0 }),
                lp,
            )
            .unwrap();
        }

        let mut loader = NativeMapLoader::with_cache_capacity(map_dir, 2);

        // Missing cell returns Ok(None) cleanly
        assert!(
            loader
                .load_chunk(ChunkCoord { x: 999, y: 999 })
                .unwrap()
                .is_none()
        );
        assert_eq!(loader.cached_cells(), 1);

        // Load chunks across 3 existing cells -> cache stays bounded at capacity=2
        for cell_x in 0..3 {
            let chunk = loader
                .load_chunk(ChunkCoord {
                    x: cell_x * (LOTPACK_CHUNKS_PER_CELL as i32),
                    y: 0,
                })
                .unwrap()
                .unwrap();
            assert_eq!(chunk.doors.len(), 1);
            assert!(loader.cached_cells() <= 2);
        }
        assert_eq!(loader.cached_cells(), 2);

        // Save blob loader: missing -> Ok(None), valid -> Ok(Some(bytes))
        let target = ChunkCoord { x: 1336, y: 1172 };
        assert!(
            NativeMapLoader::load_save_chunk_blob(&save_dir, target)
                .unwrap()
                .is_none()
        );
        let synth = build_flat_chunk_42_23(target, "blends_street_01_101").unwrap();
        let save_path = save_chunk_path(&save_dir, target);
        fs::create_dir_all(save_path.parent().unwrap()).unwrap();
        fs::write(&save_path, &synth.raw_iso_chunk).unwrap();
        let loaded_blob = NativeMapLoader::load_save_chunk_blob(&save_dir, target)
            .unwrap()
            .unwrap();
        assert_eq!(loaded_blob, synth.raw_iso_chunk);

        let _ = fs::remove_dir_all(&root);
    }
}
