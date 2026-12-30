//! Build `42.23.0` (`WorldVersion 253`) `IsoChunk` synthesizer, verifier, and bounded `NativeMapLoader`.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use barricade_core::{CHUNK_SIZE_SQUARES, CHUNKS_PER_CELL, CellCoord, ChunkCoord, SquareCoord};

use crate::error::FormatError;
use crate::lotpack::{
    ExtractedContainer, ExtractedDoor, ExtractedLightSwitch, ExtractedRoom, ExtractedStove,
    ExtractedWindow, LotChunkTiles, LotHeaderFull, LotPackIndex, extract_chunk_features,
    extract_chunk_rooms, parse_lotheader_full, parse_lotpack_chunk_indexed, room_index_for_square,
    room_name_for_square as lotpack_room_name_for_square,
};
use crate::map::{
    MAX_CHUNK_BIN_BYTES, cell_lotheader_path, cell_lotpack_path, parse_chunk_bin_header,
    save_chunk_path,
};
use crate::tiles::{JUMBO_TREE_SYNTHETIC_ID, JUMBO_TREE_SYNTHETIC_NAME, TileDefinitions};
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

const ISO_OBJ_FLAG_NORMAL: u8 = 0x00;
const ISO_OBJ_FLAG_SPECIAL: u8 = 0x02;

const ISO_CLASS_OBJECT: u8 = 0x00;
const ISO_CLASS_CURTAIN: u8 = 0x08;
const ISO_CLASS_STOVE: u8 = 0x10;
const ISO_CLASS_DOOR: u8 = 0x11;
const ISO_CLASS_WINDOW: u8 = 0x1A;
const ISO_CLASS_TREE: u8 = 0x1C;
const ISO_CLASS_LIGHT_SWITCH: u8 = 0x1D;
const ISO_CLASS_WINDOW_FRAME: u8 = 0x29;

const ISO_SQUARE_BIT_1_OBJ: u8 = 0x11;
const ISO_SQUARE_BIT_2_OBJ: u8 = 0x13;
const ISO_SQUARE_BIT_3_OBJ: u8 = 0x15;
const ISO_SQUARE_BIT_N_OBJ: u8 = 0x19;

const OBJ_BH_ATTACHED_LIST: u8 = 0x01;
const OBJ_BH_ATTACHED_SINGLE: u8 = 0x03;
const OBJ_BH_NAME_FLAGS: u8 = 0x04;
const OBJ_BH_NO_FREE_SPACE: u8 = 0x10;
const OBJ_BH_OUTLINE: u8 = 0x20;
const OBJ_BH_EXTENDED: u8 = 0x40;

const OBJ_EXT_CONTAINERS: u16 = 0x0002;
const OBJ_EXT_KEY_ID: u16 = 0x0010;
const OBJ_EXT_RENDER_OFFSET: u16 = 0x0080;
const OBJ_EXT_FLAG_0100: u16 = 0x0100;
const OBJ_EXT_GAME_ENTITY: u16 = 0x1000;

const ATTACH_COPY_TARGET_ALPHA: u8 = 0x08;
const ATTACH_HAS_ALPHA_F32: u8 = 0x10;

const WINDOW_DEFAULT_HEALTH: i32 = 50;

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
    pub windows: Vec<ExtractedWindow>,
    pub stoves: Vec<ExtractedStove>,
    pub light_switches: Vec<ExtractedLightSwitch>,
    pub square_object_counts: HashMap<SquareCoord, u16>,
}

/// Structural verification statistics returned by [`verify_iso_chunk_42_23`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChunkVerifyStats {
    pub world_version: i32,
    pub total_len: usize,
    pub checksum: i64,
    pub min_level: i32,
    pub max_level: i32,
    pub populated_squares: usize,
    pub total_objects: usize,
    pub door_count: usize,
    pub window_count: usize,
    pub stove_count: usize,
    pub light_switch_count: usize,
    pub container_count: usize,
    pub tree_count: usize,
    pub trailer_len: usize,
}

#[derive(Debug, Clone)]
enum SerializedObjectKind {
    Static,
    Door {
        north: bool,
        locked: bool,
        health: i32,
        closed_sprite: i32,
        open_sprite: i32,
        double_door_index: Option<u8>,
        garage_door_index: Option<u8>,
    },
    Window {
        north: bool,
        perma_locked: bool,
        open_sprite: i32,
        closed_sprite: i32,
        smashed_sprite: i32,
        glass_removed_sprite: i32,
    },
    Stove,
    LightSwitch {
        light_room: bool,
        room_id: i64,
        can_be_modified: bool,
        rgb: [f32; 3],
    },
    Tree {
        logs: u8,
    },
}

struct ExtractedChunkObjects {
    doors: Vec<ExtractedDoor>,
    containers: Vec<ExtractedContainer>,
    windows: Vec<ExtractedWindow>,
    stoves: Vec<ExtractedStove>,
    light_switches: Vec<ExtractedLightSwitch>,
    square_object_counts: HashMap<SquareCoord, u16>,
}

fn make_room_id(cell: CellCoord, room_index: i32) -> i64 {
    let cy = i64::from(cell.y) & 0xFFFF;
    let cx = i64::from(cell.x) & 0xFFFF;
    let idx = i64::from(room_index) & 0xFFFF_FFFF;
    (cy << 48) | (cx << 32) | idx
}

#[derive(Debug, Clone)]
struct SerializedSquareObject {
    sprite_id: i32,
    sprite_name: String,
    kind: SerializedObjectKind,
    attachments: Vec<i32>,
    containers: Vec<(String, i32)>,
    is_solid_floor: bool,
    is_diamond_floor: bool,
    wall_edges: u8,
}

/// Resolves a Build `42.23.0` tile sprite name (e.g., `"blends_street_01_101"`) to a numeric
/// `IsoSprite` ID (`i32 BE`) for `IsoChunk` object serialization.
///
/// Known Build `42.23.0` tileset base offsets verified against live `42.23.0` chunks are mapped
/// directly; unknown or synthetic sprite names receive a deterministic positive fallback ID so
/// serialization never fails or collides with `-1`. For exact 100% vanilla resolution across all
/// tilesets, pass [`TileDefinitions`] to [`synthesize_chunk_42_23_with_tiles`] or
/// [`NativeMapLoader::with_tile_defs`].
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
    let mut columns: [[BTreeMap<i8, Vec<SerializedSquareObject>>; 8]; 8] =
        std::array::from_fn(|_| std::array::from_fn(|_| BTreeMap::new()));
    for col in &mut columns {
        for cell in col {
            cell.insert(
                0,
                vec![SerializedSquareObject {
                    sprite_id,
                    sprite_name: floor_sprite.to_owned(),
                    kind: SerializedObjectKind::Static,
                    attachments: Vec::new(),
                    containers: Vec::new(),
                    is_solid_floor: true,
                    is_diamond_floor: false,
                    wall_edges: 0,
                }],
            );
        }
    }

    let mut square_object_counts = HashMap::new();
    let base_x = coord.x.saturating_mul(CHUNK_SIZE_SQUARES);
    let base_y = coord.y.saturating_mul(CHUNK_SIZE_SQUARES);
    for lx in 0..8 {
        for ly in 0..8 {
            square_object_counts.insert(
                SquareCoord {
                    x: base_x.saturating_add(lx),
                    y: base_y.saturating_add(ly),
                    z: 0,
                },
                1,
            );
        }
    }

    encode_iso_chunk_v253(
        coord,
        0,
        0,
        &columns,
        ExtractedChunkObjects {
            doors: Vec::new(),
            containers: Vec::new(),
            windows: Vec::new(),
            stoves: Vec::new(),
            light_switches: Vec::new(),
            square_object_counts,
        },
    )
}

/// Synthesizes a Build `42.23.0` (`WorldVersion 253`) `IsoChunk` payload from decoded `.lotpack`
/// tile stacks using fallback sprite resolution and static `IsoObject` records.
///
/// For authentic vanilla `sprite_id`s and interactive `IsoDoor`, `IsoWindow`, and `ItemContainer`
/// serialization, use [`synthesize_chunk_42_23_with_tiles`].
pub fn synthesize_chunk_42_23(
    coord: ChunkCoord,
    header: &LotHeaderFull,
    tiles: &LotChunkTiles,
) -> Result<SynthesizedChunk, FormatError> {
    synthesize_chunk_42_23_with_tiles(coord, header, tiles, None)
}

/// Synthesizes a Build `42.23.0` (`WorldVersion 253`) `IsoChunk` payload from decoded `.lotpack`
/// tile stacks, optionally resolving exact vanilla `sprite_id`s, overlay attachments, and
/// interactive `IsoDoor`, `IsoWindow`, `IsoTree`, and `IsoObject` + `ItemContainer` records from
/// `tile_defs`.
pub fn synthesize_chunk_42_23_with_tiles(
    coord: ChunkCoord,
    header: &LotHeaderFull,
    tiles: &LotChunkTiles,
    tile_defs: Option<&TileDefinitions>,
) -> Result<SynthesizedChunk, FormatError> {
    let mut columns: [[BTreeMap<i8, Vec<SerializedSquareObject>>; 8]; 8] =
        std::array::from_fn(|_| std::array::from_fn(|_| BTreeMap::new()));
    let mut min_level: i32 = 0;
    let mut max_level: i32 = 0;

    let base_x = coord.x.saturating_mul(CHUNK_SIZE_SQUARES);
    let base_y = coord.y.saturating_mul(CHUNK_SIZE_SQUARES);
    let cell = coord.cell_coord();
    let mut doors = Vec::new();
    let mut containers = Vec::new();
    let mut windows = Vec::new();
    let mut stoves = Vec::new();
    let mut light_switches = Vec::new();
    let mut square_object_counts = HashMap::new();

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

        let world_x = base_x.saturating_add(i32::from(sq.local_x));
        let world_y = base_y.saturating_add(i32::from(sq.local_y));

        let mut objects: Vec<SerializedSquareObject> = Vec::with_capacity(sq.tile_indices.len());
        for &tid in &sq.tile_indices {
            let name = header
                .tile_names
                .get(tid)
                .ok_or_else(|| FormatError::InvalidLayout {
                    context: "chunk synthesis",
                    message: format!("tile index {tid} out of bounds"),
                })?;

            if let Some(defs) = tile_defs
                && let Some(raw_def) = defs.get_by_name(name)
            {
                // Replace raw `.lotheader` jumbo_tree_01_0 placeholders with a deterministic
                // vanilla seasonal IsoTree sprite (real Build 42.23.0 server-ref chunks never emit
                // the invisible synthetic 0x001C1800 placeholder).
                let def = if raw_def.sprite_id == JUMBO_TREE_SYNTHETIC_ID
                    || raw_def.name == JUMBO_TREE_SYNTHETIC_NAME
                {
                    defs.resolve_seasonal_tree(world_x, world_y)
                        .unwrap_or(raw_def)
                } else {
                    raw_def
                };
                if def.is_floor_overlay {
                    if let Some(parent) = objects.iter_mut().find(|o| o.is_solid_floor)
                        && parent.attachments.len() < usize::from(u8::MAX)
                    {
                        parent.attachments.push(def.sprite_id);
                        continue;
                    }
                } else if def.is_wall_overlay
                    && let Some(parent) = objects
                        .iter_mut()
                        .rev()
                        .find(|o| (o.wall_edges & def.wall_overlay_edge) != 0)
                    && parent.attachments.len() < usize::from(u8::MAX)
                {
                    parent.attachments.push(def.sprite_id);
                    continue;
                }

                let diamond_floor = def.is_diamond_floor && !def.is_transparent_floor;
                if def.is_solid_floor
                    && diamond_floor
                    && let Some(prev) = objects
                        .iter_mut()
                        .find(|o| o.is_solid_floor && o.is_diamond_floor)
                {
                    prev.sprite_id = def.sprite_id;
                    prev.sprite_name = def.name.clone();
                    prev.attachments.clear();
                    continue;
                }

                let kind = if def.is_door() {
                    SerializedObjectKind::Door {
                        north: def.is_door_north,
                        locked: def.is_door_locked && !def.is_double_door,
                        health: def.door_health,
                        closed_sprite: def.sprite_id,
                        open_sprite: def.door_open_sprite_id(),
                        double_door_index: def.double_door_index,
                        garage_door_index: def.garage_door_index,
                    }
                } else if def.is_window() {
                    SerializedObjectKind::Window {
                        north: def.is_window_north,
                        perma_locked: def.is_window_locked,
                        open_sprite: def.sprite_id.saturating_add(def.open_tile_offset),
                        closed_sprite: def.sprite_id,
                        smashed_sprite: def.sprite_id.saturating_add(def.smashed_tile_offset),
                        glass_removed_sprite: def
                            .sprite_id
                            .saturating_add(def.glass_removed_offset),
                    }
                } else if def.is_stove {
                    SerializedObjectKind::Stove
                } else if def.is_light_switch {
                    let room_idx =
                        room_index_for_square(header, tiles, sq.local_x, sq.local_y, sq.z);
                    if let Some([r, g, b]) = def.light_rgb {
                        SerializedObjectKind::LightSwitch {
                            light_room: false,
                            room_id: -1,
                            can_be_modified: true,
                            rgb: [
                                f32::from(r) / 255.0,
                                f32::from(g) / 255.0,
                                f32::from(b) / 255.0,
                            ],
                        }
                    } else if let Some(idx) = room_idx {
                        SerializedObjectKind::LightSwitch {
                            light_room: true,
                            room_id: make_room_id(cell, idx),
                            can_be_modified: false,
                            rgb: [0.9, 0.8, 0.7],
                        }
                    } else {
                        SerializedObjectKind::LightSwitch {
                            light_room: false,
                            room_id: -1,
                            can_be_modified: false,
                            rgb: [0.9, 0.8, 0.7],
                        }
                    }
                } else if let Some(logs) = def.tree_logs {
                    SerializedObjectKind::Tree { logs }
                } else {
                    SerializedObjectKind::Static
                };

                let slots: Vec<(String, i32)> = def
                    .container_slots()
                    .into_iter()
                    .map(|(ctype, cap)| (ctype.to_owned(), cap))
                    .collect();

                objects.push(SerializedSquareObject {
                    sprite_id: def.sprite_id,
                    sprite_name: def.name.clone(),
                    kind,
                    attachments: Vec::new(),
                    containers: slots,
                    is_solid_floor: def.is_solid_floor,
                    is_diamond_floor: diamond_floor,
                    wall_edges: def.wall_edges,
                });
                continue;
            }

            objects.push(SerializedSquareObject {
                sprite_id: resolve_sprite_id(name),
                sprite_name: name.clone(),
                kind: SerializedObjectKind::Static,
                attachments: Vec::new(),
                containers: Vec::new(),
                is_solid_floor: false,
                is_diamond_floor: false,
                wall_edges: 0,
            });
        }

        if objects.is_empty() {
            continue;
        }

        let world_sq = SquareCoord {
            x: base_x.saturating_add(i32::from(sq.local_x)),
            y: base_y.saturating_add(i32::from(sq.local_y)),
            z: sq.z,
        };
        let obj_count_u16 =
            u16::try_from(objects.len()).map_err(|_| FormatError::LimitExceeded {
                kind: "iso square objects",
                len: objects.len(),
                max: usize::from(u16::MAX),
            })?;
        square_object_counts.insert(world_sq, obj_count_u16);

        if tile_defs.is_some() {
            for (obj_idx, obj) in objects.iter().enumerate() {
                let obj_index = u16::try_from(obj_idx).map_err(|_| FormatError::LimitExceeded {
                    kind: "iso square objects",
                    len: obj_idx,
                    max: usize::from(u16::MAX),
                })?;
                match obj.kind {
                    SerializedObjectKind::Door {
                        north,
                        double_door_index,
                        garage_door_index,
                        ..
                    } => {
                        doors.push(ExtractedDoor {
                            square: world_sq,
                            obj_index,
                            north,
                            sprite_name: obj.sprite_name.clone(),
                            double_door_index,
                            garage_door_index,
                        });
                    }
                    SerializedObjectKind::Window {
                        north,
                        perma_locked,
                        ..
                    } => {
                        windows.push(ExtractedWindow {
                            square: world_sq,
                            obj_index,
                            north,
                            perma_locked,
                            sprite_name: obj.sprite_name.clone(),
                        });
                    }
                    SerializedObjectKind::Stove => {
                        stoves.push(ExtractedStove {
                            square: world_sq,
                            obj_index,
                            container_type: obj.containers.first().map(|(c, _)| c.clone()),
                            sprite_name: obj.sprite_name.clone(),
                        });
                    }
                    SerializedObjectKind::LightSwitch {
                        light_room,
                        room_id,
                        ..
                    } => {
                        light_switches.push(ExtractedLightSwitch {
                            square: world_sq,
                            obj_index,
                            light_room,
                            room_id,
                            sprite_name: obj.sprite_name.clone(),
                        });
                    }
                    SerializedObjectKind::Static | SerializedObjectKind::Tree { .. } => {}
                }
                for (slot_idx, (ctype, _cap)) in obj.containers.iter().enumerate() {
                    let slot_u16 =
                        u16::try_from(slot_idx).map_err(|_| FormatError::LimitExceeded {
                            kind: "object containers",
                            len: slot_idx,
                            max: usize::from(u16::MAX),
                        })?;
                    containers.push(ExtractedContainer {
                        square: world_sq,
                        obj_index,
                        index: slot_u16,
                        container_type: ctype.clone(),
                        sprite_name: obj.sprite_name.clone(),
                    });
                }
            }
        }

        let z_i32 = i32::from(sq.z);
        min_level = min_level.min(z_i32);
        max_level = max_level.max(z_i32);

        if let Some(col) = columns.get_mut(lx).and_then(|row| row.get_mut(ly)) {
            col.insert(sq.z, objects);
        }
    }

    if tile_defs.is_none() {
        let (fallback_doors, fallback_containers) = extract_chunk_features(coord, header, tiles);
        doors = fallback_doors;
        containers = fallback_containers;
    }

    encode_iso_chunk_v253(
        coord,
        min_level,
        max_level,
        &columns,
        ExtractedChunkObjects {
            doors,
            containers,
            windows,
            stoves,
            light_switches,
            square_object_counts,
        },
    )
}

fn encode_iso_chunk_v253(
    coord: ChunkCoord,
    min_level: i32,
    max_level: i32,
    columns: &[[BTreeMap<i8, Vec<SerializedSquareObject>>; 8]; 8],
    extracted: ExtractedChunkObjects,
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

                for obj in objs {
                    write_iso_object_v253(&mut raw, obj)?;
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
        doors: extracted.doors,
        containers: extracted.containers,
        windows: extracted.windows,
        stoves: extracted.stoves,
        light_switches: extracted.light_switches,
        square_object_counts: extracted.square_object_counts,
    })
}

fn write_iso_object_v253(
    raw: &mut Vec<u8>,
    obj: &SerializedSquareObject,
) -> Result<(), FormatError> {
    let (obj_flags, class_id) = match obj.kind {
        SerializedObjectKind::Static => (ISO_OBJ_FLAG_NORMAL, ISO_CLASS_OBJECT),
        SerializedObjectKind::Door { .. } => (ISO_OBJ_FLAG_SPECIAL, ISO_CLASS_DOOR),
        SerializedObjectKind::Window { .. } => (ISO_OBJ_FLAG_SPECIAL, ISO_CLASS_WINDOW),
        SerializedObjectKind::Stove => (ISO_OBJ_FLAG_NORMAL, ISO_CLASS_STOVE),
        SerializedObjectKind::LightSwitch { .. } => (ISO_OBJ_FLAG_NORMAL, ISO_CLASS_LIGHT_SWITCH),
        SerializedObjectKind::Tree { .. } => (ISO_OBJ_FLAG_NORMAL, ISO_CLASS_TREE),
    };

    raw.push(obj_flags);
    raw.push(0x01); // serialize = true
    raw.push(class_id);
    raw.extend_from_slice(&obj.sprite_id.to_be_bytes());

    let mut bit_header = match obj.attachments.len() {
        0 => 0x00,
        1 => OBJ_BH_ATTACHED_SINGLE,
        _ => OBJ_BH_ATTACHED_LIST,
    };
    if matches!(obj.kind, SerializedObjectKind::Door { .. }) {
        bit_header |= OBJ_BH_OUTLINE;
    }
    if !obj.containers.is_empty() {
        bit_header |= OBJ_BH_OUTLINE | OBJ_BH_EXTENDED;
    }
    raw.push(bit_header);

    if obj.attachments.len() > 1 {
        let att_count =
            u8::try_from(obj.attachments.len()).map_err(|_| FormatError::LimitExceeded {
                kind: "attached anim sprites",
                len: obj.attachments.len(),
                max: usize::from(u8::MAX),
            })?;
        raw.push(att_count);
    }
    for &att_sprite in &obj.attachments {
        raw.extend_from_slice(&att_sprite.to_be_bytes());
        raw.push(ATTACH_COPY_TARGET_ALPHA);
    }

    if !obj.containers.is_empty() {
        let cont_count =
            u8::try_from(obj.containers.len()).map_err(|_| FormatError::LimitExceeded {
                kind: "object containers",
                len: obj.containers.len(),
                max: usize::from(u8::MAX),
            })?;
        raw.extend_from_slice(&OBJ_EXT_CONTAINERS.to_be_bytes());
        raw.push(cont_count);
        for (ctype, capacity) in &obj.containers {
            let name_len = u16::try_from(ctype.len()).map_err(|_| FormatError::LimitExceeded {
                kind: "container type UTF-8 bytes",
                len: ctype.len(),
                max: usize::from(u16::MAX),
            })?;
            raw.extend_from_slice(&name_len.to_be_bytes());
            raw.extend_from_slice(ctype.as_bytes());
            raw.push(0x00); // explored = false
            raw.extend_from_slice(&0u16.to_be_bytes()); // compressed item group count = 0
            raw.push(0x00); // hasBeenLooted = false
            raw.extend_from_slice(&capacity.to_be_bytes());
        }
    }

    match obj.kind {
        SerializedObjectKind::Static => {}
        SerializedObjectKind::Door {
            north,
            locked,
            health,
            closed_sprite,
            open_sprite,
            ..
        } => {
            raw.push(0x00); // open = false
            raw.push(u8::from(locked));
            raw.push(u8::from(north));
            raw.extend_from_slice(&health.to_be_bytes());
            raw.extend_from_slice(&health.to_be_bytes()); // maxHealth
            raw.extend_from_slice(&closed_sprite.to_be_bytes());
            raw.extend_from_slice(&open_sprite.to_be_bytes());
            raw.extend_from_slice(&(-1i32).to_be_bytes()); // keyId = -1
            raw.push(0x00); // lockedByKey = false
            raw.push(0x00); // hasCurtain = false
        }
        SerializedObjectKind::Window {
            north,
            perma_locked,
            open_sprite,
            closed_sprite,
            smashed_sprite,
            glass_removed_sprite,
        } => {
            raw.push(0x00); // open = false
            raw.push(u8::from(north));
            raw.extend_from_slice(&WINDOW_DEFAULT_HEALTH.to_be_bytes());
            raw.push(0x00); // locked = false
            raw.push(u8::from(perma_locked));
            raw.push(0x00); // destroyed = false
            raw.push(0x00); // glassRemoved = false
            for sprite in [
                open_sprite,
                closed_sprite,
                smashed_sprite,
                glass_removed_sprite,
            ] {
                raw.push(0x01); // sprite present
                raw.extend_from_slice(&sprite.to_be_bytes());
            }
            raw.extend_from_slice(&WINDOW_DEFAULT_HEALTH.to_be_bytes()); // maxHealth
        }
        SerializedObjectKind::Stove => {
            // Exact 11-byte Build 42.23.0 IsoStove tail:
            // activated(0), secondsTimer(0), maxTemperature(0.0), firstTurnOn(0), broken(0).
            raw.push(0x00);
            raw.extend_from_slice(&0i32.to_be_bytes());
            raw.extend_from_slice(&0.0f32.to_be_bytes());
            raw.push(0x00);
            raw.push(0x00);
        }
        SerializedObjectKind::LightSwitch {
            light_room,
            room_id,
            can_be_modified,
            rgb,
        } => {
            // Exact Build 42.23.0 IsoLightSwitch tail (03-world-chunks-objects.md §3):
            // B lightRoom, i64 roomId, B activated, B canBeModified, [optional bulb/battery/RGB],
            // always i64 lastMinuteStamp, i32 bulbBurnMinutes.
            raw.push(u8::from(light_room));
            raw.extend_from_slice(&room_id.to_be_bytes());
            raw.push(0x00); // activated = false
            raw.push(u8::from(can_be_modified));
            if can_be_modified {
                raw.push(0x00); // useBattery = false
                raw.push(0x00); // hasBattery = false
                raw.push(0x01); // hasBulb = true
                const DEFAULT_BULB: &[u8] = b"Base.LightBulb";
                raw.extend_from_slice(&(DEFAULT_BULB.len() as u16).to_be_bytes());
                raw.extend_from_slice(DEFAULT_BULB);
                raw.extend_from_slice(&0.0f32.to_be_bytes()); // power
                raw.extend_from_slice(&0.00025f32.to_be_bytes()); // delta
                for ch in rgb {
                    raw.extend_from_slice(&ch.to_be_bytes());
                }
            }
            raw.extend_from_slice(&(-1i64).to_be_bytes()); // lastMinuteStamp
            raw.extend_from_slice(&(-1i32).to_be_bytes()); // bulbBurnMinutes
        }
        SerializedObjectKind::Tree { logs } => {
            raw.push(logs);
            raw.push(logs.saturating_sub(1).saturating_mul(8).max(4));
        }
    }

    Ok(())
}

/// Validates and walks a Build `42.23.0` (`WorldVersion 253`) `IsoChunk` binary payload from byte
/// `0` through the trailing `IsoChunk` footer.
///
/// Checks outer 17-byte framing (`world_version == 253`, exact `total_len`, IEEE CRC-32 over
/// `raw[17..]`), 19+ byte chunk header, all 64 columns, 64-bit Z-masks, square erosion & bitheader
/// framing, serialized `IsoObject` / `IsoDoor` / `IsoWindow` / `IsoTree` / `ItemContainer` /
/// `GameEntity` / `IsoCurtain` / `IsoStove` / `IsoWindowFrame` / `IsoLightSwitch` records, and the
/// exact trailing `IsoChunk` footer.
pub fn verify_iso_chunk_42_23(raw: &[u8]) -> Result<ChunkVerifyStats, FormatError> {
    if raw.len() > MAX_CHUNK_BIN_BYTES {
        return Err(FormatError::LimitExceeded {
            kind: "iso chunk bytes",
            len: raw.len(),
            max: MAX_CHUNK_BIN_BYTES,
        });
    }

    let mut cursor = 0usize;
    let _outer_flags = read_u8_be(raw, &mut cursor, "iso chunk outer flags")?;
    let world_version = read_i32_be(raw, &mut cursor, "iso chunk world_version")?;
    if world_version != WORLD_VERSION_42_23 {
        return Err(FormatError::UnsupportedVersion {
            format: "iso chunk",
            version: world_version,
        });
    }
    let total_len_raw = read_i32_be(raw, &mut cursor, "iso chunk total_len")?;
    let total_len = usize::try_from(total_len_raw).map_err(|_| FormatError::InvalidLayout {
        context: "iso chunk",
        message: format!("negative total_len {total_len_raw}"),
    })?;
    if total_len != raw.len() {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!(
                "declared total_len {total_len} does not match buffer len {}",
                raw.len()
            ),
        });
    }

    let checksum = read_i64_be(raw, &mut cursor, "iso chunk crc32")?;
    let body = raw
        .get(ISO_CHUNK_OUTER_HEADER_LEN..)
        .ok_or(FormatError::UnexpectedEof {
            context: "iso chunk body",
            needed: ISO_CHUNK_OUTER_HEADER_LEN,
            remaining: raw.len(),
        })?;
    let computed_crc = i64::from(crc32_ieee(body));
    if checksum != computed_crc {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!(
                "crc32 mismatch: declared 0x{checksum:08x}, computed 0x{computed_crc:08x}"
            ),
        });
    }

    // 19+ byte IsoChunk header.
    let _chunk_flags = read_u8_be(raw, &mut cursor, "iso chunk flags")?;
    let _neighbor_mask = read_u8_be(raw, &mut cursor, "iso chunk neighbor blend mask")?;
    let blend_entries = usize::from(read_u8_be(raw, &mut cursor, "iso chunk blend count")?);
    skip_exact(
        raw,
        &mut cursor,
        blend_entries.saturating_mul(4),
        "iso chunk blend entries",
    )?;
    skip_exact(raw, &mut cursor, 4, "iso chunk header constants")?;

    let max_level = read_i32_be(raw, &mut cursor, "iso chunk max_level")?;
    let min_level = read_i32_be(raw, &mut cursor, "iso chunk min_level")?;
    if !(-32..=31).contains(&min_level) || !(-32..=31).contains(&max_level) || min_level > max_level
    {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!(
                "invalid vertical bounds min_level={min_level}, max_level={max_level}"
            ),
        });
    }
    let splat_count_raw = read_i32_be(raw, &mut cursor, "iso chunk floor blood splat count")?;
    let splat_count = usize::try_from(splat_count_raw).map_err(|_| FormatError::InvalidLayout {
        context: "iso chunk",
        message: format!("negative floor blood splat count {splat_count_raw}"),
    })?;
    if splat_count > 0 {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk",
            message: format!("unsupported non-zero floor blood splat count {splat_count}"),
        });
    }

    let mut stats = ChunkVerifyStats {
        world_version,
        total_len,
        checksum,
        min_level,
        max_level,
        ..ChunkVerifyStats::default()
    };

    // 64 square columns (8x8, X-major, Y-minor).
    for _col in 0..64 {
        let z_mask = read_u64_be(raw, &mut cursor, "column z_mask")?;
        for bit in 0..64u32 {
            if (z_mask & (1u64 << bit)) == 0 {
                continue;
            }
            let z = (bit as i32) - 32;
            if z < min_level || z > max_level {
                return Err(FormatError::InvalidLayout {
                    context: "iso chunk column",
                    message: format!("z_mask bit for z={z} outside [{min_level}, {max_level}]"),
                });
            }
            stats.populated_squares += 1;
            verify_square_erosion(raw, &mut cursor)?;

            let sq_bh = read_u8_be(raw, &mut cursor, "square bitheader")?;
            let obj_count: usize = match sq_bh & 0x0F {
                0x00 => 0,
                0x01 => 1,
                0x03 => 2,
                0x05 => 3,
                0x09 => usize::from(read_u16_be(raw, &mut cursor, "square object count")?),
                other => {
                    return Err(FormatError::InvalidLayout {
                        context: "iso square",
                        message: format!("unsupported square bitheader low nibble 0x{other:x}"),
                    });
                }
            };

            for _ in 0..obj_count {
                stats.total_objects += 1;
                verify_iso_object_v253(raw, &mut cursor, &mut stats)?;
            }

            let sq_trailer = read_u8_be(raw, &mut cursor, "square trailer")?;
            if sq_trailer != 0x00 {
                return Err(FormatError::InvalidLayout {
                    context: "iso square",
                    message: format!("unsupported non-zero square trailer 0x{sq_trailer:02x}"),
                });
            }
        }
    }

    // Trailing IsoChunk footer (28 bytes standard when erosion_init == 1 and extra_count == 0).
    let trailer_start = cursor;
    let erosion_init = read_u8_be(raw, &mut cursor, "chunk trailer erosion_init")?;
    match erosion_init {
        0x01 => skip_exact(raw, &mut cursor, 21, "chunk trailer erosion data")?,
        0x00 => skip_exact(raw, &mut cursor, 4, "chunk trailer minimal header")?,
        other => {
            return Err(FormatError::InvalidLayout {
                context: "iso chunk trailer",
                message: format!("invalid erosion_init byte 0x{other:02x}"),
            });
        }
    }
    let _sentinel = read_i32_be(raw, &mut cursor, "chunk trailer sentinel")?;
    let extra_count = usize::from(read_u16_be(raw, &mut cursor, "chunk trailer extra_count")?);
    if extra_count > 0 {
        skip_exact(
            raw,
            &mut cursor,
            extra_count.saturating_mul(8),
            "chunk trailer spawned rooms",
        )?;
    }
    if cursor != raw.len() {
        return Err(FormatError::InvalidLayout {
            context: "iso chunk trailer",
            message: format!(
                "trailing {} unconsumed bytes after chunk footer",
                raw.len().saturating_sub(cursor)
            ),
        });
    }
    stats.trailer_len = raw.len().saturating_sub(trailer_start);

    Ok(stats)
}

fn verify_square_erosion(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    let ef = read_u8_be(raw, cursor, "square erosion flags")?;
    if ef == 0x00 {
        return Ok(());
    }
    if (ef & 0x01) == 0 {
        return Err(FormatError::InvalidLayout {
            context: "square erosion",
            message: format!("unsupported erosion flags 0x{ef:02x}"),
        });
    }
    // noiseMainByte + magicNumByte + soil
    skip_exact(raw, cursor, 3, "square erosion base")?;
    let region_count = match ef & !0x03 {
        0x00 => 0usize,
        0x04 => 1,
        0x08 => 2,
        0x0C => 3,
        other => {
            return Err(FormatError::InvalidLayout {
                context: "square erosion",
                message: format!("unsupported erosion region mask 0x{other:02x}"),
            });
        }
    };
    for _ in 0..region_count {
        let region_id = read_u8_be(raw, cursor, "erosion region_id")?;
        let cat_id = read_u8_be(raw, cursor, "erosion category_id")?;
        match (region_id, cat_id) {
            (0, 0) => {
                let _b0 = read_u8_be(raw, cursor, "erosion tree header b0")?;
                let b1 = read_u8_be(raw, cursor, "erosion tree header b1")?;
                let extra = if (b1 & 0x80) != 0 { 5 } else { 4 };
                skip_exact(raw, cursor, extra, "erosion tree payload")?;
            }
            (0, 1) => skip_exact(raw, cursor, 6, "erosion bush payload")?,
            (0, 2) => skip_exact(raw, cursor, 5, "erosion plants payload")?,
            (0, 3) => skip_exact(raw, cursor, 7, "erosion grass payload")?,
            (1 | 2, 0) => skip_exact(raw, cursor, 11, "erosion cracks payload")?,
            (2, 1) => skip_exact(raw, cursor, 14, "erosion vines payload")?,
            (3, 0) => skip_exact(raw, cursor, 3, "erosion flowerbed payload")?,
            _ => {
                return Err(FormatError::InvalidLayout {
                    context: "square erosion",
                    message: format!("unsupported erosion category ({region_id}, {cat_id})"),
                });
            }
        }
    }
    Ok(())
}

fn verify_iso_object_v253(
    raw: &[u8],
    cursor: &mut usize,
    stats: &mut ChunkVerifyStats,
) -> Result<(), FormatError> {
    let _obj_flags = read_u8_be(raw, cursor, "object flags")?;
    let serialize = read_u8_be(raw, cursor, "object serialize flag")?;
    if serialize != 0x01 {
        return Err(FormatError::InvalidLayout {
            context: "iso object",
            message: format!("expected serialize=0x01, got 0x{serialize:02x}"),
        });
    }
    let class_id = read_u8_be(raw, cursor, "object class_id")?;
    let _sprite_id = read_i32_be(raw, cursor, "object sprite_id")?;
    let obh = read_u8_be(raw, cursor, "object bit_header")?;

    let known_obh_mask = OBJ_BH_ATTACHED_SINGLE
        | OBJ_BH_NAME_FLAGS
        | OBJ_BH_NO_FREE_SPACE
        | OBJ_BH_OUTLINE
        | OBJ_BH_EXTENDED;
    if (obh & !known_obh_mask) != 0 {
        return Err(FormatError::InvalidLayout {
            context: "iso object",
            message: format!("unsupported object bit_header 0x{obh:02x}"),
        });
    }

    if (obh & OBJ_BH_ATTACHED_LIST) != 0 {
        let count = if (obh & 0x02) != 0 {
            1usize
        } else {
            usize::from(read_u8_be(raw, cursor, "attached anim sprite count")?)
        };
        for _ in 0..count {
            let _att_sprite = read_i32_be(raw, cursor, "attached sprite_id")?;
            let att_flags = read_u8_be(raw, cursor, "attached sprite flags")?;
            if (att_flags & !(ATTACH_COPY_TARGET_ALPHA | ATTACH_HAS_ALPHA_F32)) != 0 {
                return Err(FormatError::InvalidLayout {
                    context: "attached sprite",
                    message: format!("unsupported attached sprite flags 0x{att_flags:02x}"),
                });
            }
            if (att_flags & ATTACH_HAS_ALPHA_F32) != 0 {
                skip_exact(raw, cursor, 4, "attached sprite alpha f32")?;
            }
        }
    }

    if (obh & OBJ_BH_NAME_FLAGS) != 0 {
        let nbh = read_u8_be(raw, cursor, "object name flags bitheader")?;
        if (nbh & !0x1E) != 0 {
            return Err(FormatError::InvalidLayout {
                context: "iso object",
                message: format!("unsupported name flags bitheader 0x{nbh:02x}"),
            });
        }
        if (nbh & 0x04) != 0 {
            skip_exact(raw, cursor, 1, "object name sub-flag byte")?;
        }
        if (nbh & 0x08) != 0 {
            skip_string_utf(raw, cursor, "object custom name")?;
        }
    }

    if (obh & OBJ_BH_EXTENDED) != 0 {
        let ext = read_u16_be(raw, cursor, "object extended bitheader")?;
        let known_ext = OBJ_EXT_CONTAINERS
            | OBJ_EXT_KEY_ID
            | OBJ_EXT_RENDER_OFFSET
            | OBJ_EXT_FLAG_0100
            | OBJ_EXT_GAME_ENTITY;
        if (ext & !known_ext) != 0 {
            return Err(FormatError::InvalidLayout {
                context: "iso object",
                message: format!("unsupported extended bitheader 0x{ext:04x}"),
            });
        }
        if (ext & OBJ_EXT_CONTAINERS) != 0 {
            let cont_count = usize::from(read_u8_be(raw, cursor, "container count")?);
            for _ in 0..cont_count {
                verify_item_container_v253(raw, cursor)?;
                stats.container_count += 1;
            }
        }
        if (ext & OBJ_EXT_KEY_ID) != 0 {
            let _key_id = read_i32_be(raw, cursor, "object key_id")?;
        }
        if (ext & OBJ_EXT_RENDER_OFFSET) != 0 {
            skip_exact(raw, cursor, 4, "object renderYOffset f32")?;
        }
        if (ext & OBJ_EXT_GAME_ENTITY) != 0 {
            let comp_count = usize::from(read_u8_be(raw, cursor, "game entity component count")?);
            for _ in 0..comp_count {
                let comp_len_raw = read_i32_be(raw, cursor, "game entity component len")?;
                let comp_len =
                    usize::try_from(comp_len_raw).map_err(|_| FormatError::InvalidLayout {
                        context: "game entity",
                        message: format!("negative component length {comp_len_raw}"),
                    })?;
                skip_exact(raw, cursor, comp_len, "game entity component payload")?;
            }
        }
    }

    match class_id {
        ISO_CLASS_OBJECT => {}
        ISO_CLASS_CURTAIN => skip_exact(raw, cursor, 14, "IsoCurtain payload")?,
        ISO_CLASS_STOVE => {
            stats.stove_count += 1;
            let activated = read_u8_be(raw, cursor, "IsoStove activated")?;
            let _seconds_timer = read_i32_be(raw, cursor, "IsoStove secondsTimer")?;
            let _max_temp = read_i32_be(raw, cursor, "IsoStove maxTemperature")?;
            let first_turn_on = read_u8_be(raw, cursor, "IsoStove firstTurnOn")?;
            let broken = read_u8_be(raw, cursor, "IsoStove broken")?;
            if activated > 1 || first_turn_on > 1 || broken > 1 {
                return Err(FormatError::InvalidLayout {
                    context: "IsoStove",
                    message: format!(
                        "invalid stove flags activated={activated} firstTurnOn={first_turn_on} broken={broken}"
                    ),
                });
            }
        }
        ISO_CLASS_DOOR => {
            stats.door_count += 1;
            // open(1), locked(1), north(1), health(4), maxHealth(4), closedSprite(4),
            // openSprite(4), keyId(4), lockedByKey(1), curtainMask(1) = exact 25 bytes.
            skip_exact(raw, cursor, 25, "IsoDoor payload")?;
        }
        ISO_CLASS_WINDOW => {
            stats.window_count += 1;
            // open(1), north(1), health(4), locked(1), permaLocked(1), destroyed(1), glassRemoved(1) = 10 bytes
            skip_exact(raw, cursor, 10, "IsoWindow core payload")?;
            for _ in 0..4 {
                let present = read_u8_be(raw, cursor, "IsoWindow sprite present")?;
                if present != 0 {
                    let _sid = read_i32_be(raw, cursor, "IsoWindow sprite_id")?;
                }
            }
            let _max_health = read_i32_be(raw, cursor, "IsoWindow maxHealth")?;
        }
        ISO_CLASS_TREE => {
            stats.tree_count += 1;
            skip_exact(raw, cursor, 2, "IsoTree payload")?;
        }
        ISO_CLASS_LIGHT_SWITCH => {
            stats.light_switch_count += 1;
            // Exact Build 42.23.0 IsoLightSwitch tail (03-world-chunks-objects.md §3):
            // B lightRoom, i64 roomId, B activated, B canBeModified,
            // optional (B useBattery, B hasBattery, B hasBulb, [S bulbItem], 5*f32),
            // always i64 lastMinuteStamp, i32 bulbBurnMinutes.
            let light_room = read_u8_be(raw, cursor, "IsoLightSwitch lightRoom")?;
            let _room_id = read_i64_be(raw, cursor, "IsoLightSwitch roomId")?;
            let activated = read_u8_be(raw, cursor, "IsoLightSwitch activated")?;
            let can_mod = read_u8_be(raw, cursor, "IsoLightSwitch canBeModified")?;
            if light_room > 1 || activated > 1 || can_mod > 1 {
                return Err(FormatError::InvalidLayout {
                    context: "IsoLightSwitch",
                    message: format!(
                        "invalid lightswitch flags lightRoom={light_room} activated={activated} canBeModified={can_mod}"
                    ),
                });
            }
            if can_mod != 0 {
                let use_battery = read_u8_be(raw, cursor, "IsoLightSwitch useBattery")?;
                let has_battery = read_u8_be(raw, cursor, "IsoLightSwitch hasBattery")?;
                let has_bulb = read_u8_be(raw, cursor, "IsoLightSwitch hasBulb")?;
                if use_battery > 1 || has_battery > 1 || has_bulb > 1 {
                    return Err(FormatError::InvalidLayout {
                        context: "IsoLightSwitch",
                        message: format!(
                            "invalid lightswitch modifiable flags useBattery={use_battery} hasBattery={has_battery} hasBulb={has_bulb}"
                        ),
                    });
                }
                if has_bulb != 0 {
                    skip_string_utf(raw, cursor, "IsoLightSwitch bulbItem")?;
                }
                skip_exact(raw, cursor, 20, "IsoLightSwitch power/delta/rgb")?;
            }
            let _last_minute = read_i64_be(raw, cursor, "IsoLightSwitch lastMinuteStamp")?;
            let _burn_minutes = read_i32_be(raw, cursor, "IsoLightSwitch bulbBurnMinutes")?;
        }
        ISO_CLASS_WINDOW_FRAME => {
            let _north = read_u8_be(raw, cursor, "IsoWindowFrame north")?;
        }
        other => {
            return Err(FormatError::InvalidLayout {
                context: "iso object",
                message: format!("unsupported object class_id 0x{other:02x}"),
            });
        }
    }

    Ok(())
}

fn verify_item_container_v253(raw: &[u8], cursor: &mut usize) -> Result<(), FormatError> {
    skip_string_utf(raw, cursor, "ItemContainer type")?;
    let explored = read_u8_be(raw, cursor, "ItemContainer explored")?;
    if explored > 1 {
        return Err(FormatError::InvalidLayout {
            context: "ItemContainer",
            message: format!("invalid explored bool 0x{explored:02x}"),
        });
    }
    let group_count = usize::from(read_u16_be(raw, cursor, "ItemContainer group_count")?);
    for _ in 0..group_count {
        let instances_raw = read_i32_be(raw, cursor, "ItemContainer group instances")?;
        let instances = usize::try_from(instances_raw).map_err(|_| FormatError::InvalidLayout {
            context: "ItemContainer",
            message: format!("negative item group instance count {instances_raw}"),
        })?;
        let item_len_raw = read_i32_be(raw, cursor, "ItemContainer item payload len")?;
        let item_len = usize::try_from(item_len_raw).map_err(|_| FormatError::InvalidLayout {
            context: "ItemContainer",
            message: format!("negative item payload len {item_len_raw}"),
        })?;
        skip_exact(raw, cursor, item_len, "ItemContainer item payload")?;
        if instances > 1 {
            let extra_ids = instances.saturating_sub(1).saturating_mul(4);
            skip_exact(raw, cursor, extra_ids, "ItemContainer extra instance IDs")?;
        }
    }
    let has_been_looted = read_u8_be(raw, cursor, "ItemContainer hasBeenLooted")?;
    if has_been_looted > 1 {
        return Err(FormatError::InvalidLayout {
            context: "ItemContainer",
            message: format!("invalid hasBeenLooted bool 0x{has_been_looted:02x}"),
        });
    }
    let _capacity = read_i32_be(raw, cursor, "ItemContainer capacity")?;
    Ok(())
}

fn read_u8_be(bytes: &[u8], cursor: &mut usize, context: &'static str) -> Result<u8, FormatError> {
    let remaining = bytes.len().saturating_sub(*cursor);
    let b = *bytes.get(*cursor).ok_or(FormatError::UnexpectedEof {
        context,
        needed: 1,
        remaining,
    })?;
    *cursor += 1;
    Ok(b)
}

fn read_exact_arr<const N: usize>(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<[u8; N], FormatError> {
    let remaining = bytes.len().saturating_sub(*cursor);
    let end = cursor.checked_add(N).ok_or(FormatError::UnexpectedEof {
        context,
        needed: N,
        remaining,
    })?;
    let slice = bytes.get(*cursor..end).ok_or(FormatError::UnexpectedEof {
        context,
        needed: N,
        remaining,
    })?;
    let mut out = [0u8; N];
    out.copy_from_slice(slice);
    *cursor = end;
    Ok(out)
}

fn read_u16_be(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<u16, FormatError> {
    Ok(u16::from_be_bytes(read_exact_arr::<2>(
        bytes, cursor, context,
    )?))
}

fn read_i32_be(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<i32, FormatError> {
    Ok(i32::from_be_bytes(read_exact_arr::<4>(
        bytes, cursor, context,
    )?))
}

fn read_i64_be(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<i64, FormatError> {
    Ok(i64::from_be_bytes(read_exact_arr::<8>(
        bytes, cursor, context,
    )?))
}

fn read_u64_be(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<u64, FormatError> {
    Ok(u64::from_be_bytes(read_exact_arr::<8>(
        bytes, cursor, context,
    )?))
}

fn skip_exact(
    bytes: &[u8],
    cursor: &mut usize,
    len: usize,
    context: &'static str,
) -> Result<(), FormatError> {
    let remaining = bytes.len().saturating_sub(*cursor);
    if len > remaining {
        return Err(FormatError::UnexpectedEof {
            context,
            needed: len,
            remaining,
        });
    }
    *cursor = cursor.saturating_add(len);
    Ok(())
}

fn skip_string_utf(
    bytes: &[u8],
    cursor: &mut usize,
    context: &'static str,
) -> Result<(), FormatError> {
    let len = usize::from(read_u16_be(bytes, cursor, context)?);
    let remaining = bytes.len().saturating_sub(*cursor);
    let end = cursor.checked_add(len).ok_or(FormatError::UnexpectedEof {
        context,
        needed: len,
        remaining,
    })?;
    let slice = bytes.get(*cursor..end).ok_or(FormatError::UnexpectedEof {
        context,
        needed: len,
        remaining,
    })?;
    if std::str::from_utf8(slice).is_err() {
        return Err(FormatError::InvalidUtf8 { context });
    }
    *cursor = end;
    Ok(())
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
/// When configured with [`TileDefinitions`] (via [`Self::with_tile_defs`] or
/// [`Self::from_game_dir`]), synthesizes exact vanilla `sprite_id`s and interactive `IsoDoor`,
/// `IsoWindow`, `IsoTree`, and `ItemContainer` records.
pub struct NativeMapLoader {
    map_dir: PathBuf,
    max_cached_cells: usize,
    cache: VecDeque<(CellCoord, CellCacheEntry)>,
    tile_defs: Option<TileDefinitions>,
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
            tile_defs: None,
        }
    }

    /// Attaches parsed [`TileDefinitions`] to enable exact vanilla `sprite_id` resolution and
    /// interactive `IsoDoor` / `IsoWindow` / `ItemContainer` chunk synthesis.
    #[must_use]
    pub fn with_tile_defs(mut self, tile_defs: TileDefinitions) -> Self {
        self.tile_defs = Some(tile_defs);
        self
    }

    /// Returns a reference to the loaded [`TileDefinitions`], if attached.
    #[must_use]
    pub fn tile_defs(&self) -> Option<&TileDefinitions> {
        self.tile_defs.as_ref()
    }

    /// Loads all vanilla Build `42.23.0` `.tiles` definitions under `game_dir` and binds this
    /// loader to `<game_dir>/media/maps/<map_name>` (or `<game_dir>/maps/<map_name>` if `media/`
    /// was passed directly).
    pub fn from_game_dir(game_dir: &Path, map_name: &str) -> Result<Self, FormatError> {
        if map_name.is_empty()
            || map_name.contains('/')
            || map_name.contains('\\')
            || map_name.contains("..")
        {
            return Err(FormatError::InvalidLayout {
                context: "map directory",
                message: format!("invalid map name '{map_name}'"),
            });
        }
        let tile_defs = TileDefinitions::load_from_game_dir(game_dir)?;
        let candidate_media = game_dir.join("media").join("maps").join(map_name);
        let candidate_direct = game_dir.join("maps").join(map_name);
        let map_dir = if candidate_media.is_dir() {
            candidate_media
        } else if candidate_direct.is_dir() {
            candidate_direct
        } else {
            return Err(FormatError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "map directory '{}' not found under {}",
                    map_name,
                    game_dir.display()
                ),
            )));
        };
        Ok(Self::new(map_dir).with_tile_defs(tile_defs))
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
        self.ensure_cell_cached(cell)?;
        let Some((_, entry)) = self.cache.back() else {
            return Err(FormatError::InvalidLayout {
                context: "cell cache",
                message: "cache unexpectedly empty after load".to_owned(),
            });
        };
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

        let synthesized = synthesize_chunk_42_23_with_tiles(
            coord,
            &loaded.header,
            &tiles,
            self.tile_defs.as_ref(),
        )?;
        Ok(Some(synthesized))
    }

    /// Extracts room metadata (`room_id`, name, `z`, `square_count`) intersecting the Build
    /// `42.23.0` chunk at `coord`, returning `Ok(None)` cleanly if the corresponding
    /// `.lotheader`/`.lotpack` cell files do not exist.
    pub fn load_chunk_rooms(
        &mut self,
        coord: ChunkCoord,
    ) -> Result<Option<Vec<ExtractedRoom>>, FormatError> {
        let cell = coord.cell_coord();
        self.ensure_cell_cached(cell)?;
        let Some((_, entry)) = self.cache.back() else {
            return Err(FormatError::InvalidLayout {
                context: "cell cache",
                message: "cache unexpectedly empty after load".to_owned(),
            });
        };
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

        Ok(Some(extract_chunk_rooms(coord, &loaded.header, &tiles)))
    }

    /// Resolves the exact room name at global `square`, returning `Ok(None)` if the cell does
    /// not exist, `square.z` is out of range, or the square is outside any named room.
    pub fn room_name_for_square(
        &mut self,
        square: SquareCoord,
    ) -> Result<Option<String>, FormatError> {
        if !SquareCoord::is_valid_z(square.z) {
            return Ok(None);
        }
        let coord = square.chunk_coord();
        let cell = coord.cell_coord();
        self.ensure_cell_cached(cell)?;
        let Some((_, entry)) = self.cache.back() else {
            return Err(FormatError::InvalidLayout {
                context: "cell cache",
                message: "cache unexpectedly empty after load".to_owned(),
            });
        };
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
        let lx = square.x.rem_euclid(CHUNK_SIZE_SQUARES) as u8;
        let ly = square.y.rem_euclid(CHUNK_SIZE_SQUARES) as u8;
        Ok(
            lotpack_room_name_for_square(&loaded.header, &tiles, lx, ly, square.z)
                .map(str::to_owned),
        )
    }

    /// Builds a per-square room map for every square inside `coord` belonging to a named room.
    pub fn load_chunk_square_rooms(
        &mut self,
        coord: ChunkCoord,
    ) -> Result<Option<HashMap<SquareCoord, String>>, FormatError> {
        let cell = coord.cell_coord();
        self.ensure_cell_cached(cell)?;
        let Some((_, entry)) = self.cache.back() else {
            return Err(FormatError::InvalidLayout {
                context: "cell cache",
                message: "cache unexpectedly empty after load".to_owned(),
            });
        };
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
        let base_x = coord.x.saturating_mul(CHUNK_SIZE_SQUARES);
        let base_y = coord.y.saturating_mul(CHUNK_SIZE_SQUARES);
        let chunk_x0 = i32::from(local_cx).saturating_mul(CHUNK_SIZE_SQUARES);
        let chunk_y0 = i32::from(local_cy).saturating_mul(CHUNK_SIZE_SQUARES);
        let chunk_x1 = chunk_x0.saturating_add(CHUNK_SIZE_SQUARES);
        let chunk_y1 = chunk_y0.saturating_add(CHUNK_SIZE_SQUARES);

        let mut map: HashMap<SquareCoord, String> = HashMap::new();
        for room in &loaded.header.rooms {
            if room.name.is_empty() {
                continue;
            }
            let Ok(z) = i8::try_from(room.layer) else {
                continue;
            };
            if !SquareCoord::is_valid_z(z) {
                continue;
            }
            for rect in &room.rects {
                if rect.width <= 0 || rect.height <= 0 {
                    continue;
                }
                let ix0 = rect.x.max(chunk_x0);
                let iy0 = rect.y.max(chunk_y0);
                let ix1 = rect.x.saturating_add(rect.width).min(chunk_x1);
                let iy1 = rect.y.saturating_add(rect.height).min(chunk_y1);
                if ix0 >= ix1 || iy0 >= iy1 {
                    continue;
                }
                for cx in ix0..ix1 {
                    let lx = cx - chunk_x0;
                    for cy in iy0..iy1 {
                        let ly = cy - chunk_y0;
                        let world_sq = SquareCoord {
                            x: base_x.saturating_add(lx),
                            y: base_y.saturating_add(ly),
                            z,
                        };
                        map.entry(world_sq).or_insert_with(|| room.name.clone());
                    }
                }
            }
        }
        for sq in &tiles.squares {
            if i32::from(sq.local_x) >= CHUNK_SIZE_SQUARES
                || i32::from(sq.local_y) >= CHUNK_SIZE_SQUARES
                || !SquareCoord::is_valid_z(sq.z)
            {
                continue;
            }
            if let Some(room_id) = sq.room_id
                && let Ok(room_idx) = usize::try_from(room_id)
                && let Some(room) = loaded.header.rooms.get(room_idx)
                && !room.name.is_empty()
            {
                let world_sq = SquareCoord {
                    x: base_x.saturating_add(i32::from(sq.local_x)),
                    y: base_y.saturating_add(i32::from(sq.local_y)),
                    z: sq.z,
                };
                map.entry(world_sq).or_insert_with(|| room.name.clone());
            }
        }
        Ok(Some(map))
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

    fn ensure_cell_cached(&mut self, cell: CellCoord) -> Result<(), FormatError> {
        if let Some(pos) = self.cache.iter().position(|(c, _)| *c == cell) {
            if let Some(item) = self.cache.remove(pos) {
                self.cache.push_back(item);
            }
            return Ok(());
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
        Ok(())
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
    use crate::tiles::TILES_MAGIC;
    use crate::zlib::decode_zlib_stored;

    type SyntheticTileProps<'a> = &'a [(&'a str, &'a str)];
    type SyntheticSheet<'a> = (&'a str, i32, i32, i32, &'a [SyntheticTileProps<'a>]);

    fn build_synthetic_tiles(sheets: &[SyntheticSheet<'_>]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&TILES_MAGIC);
        out.extend_from_slice(&1i32.to_le_bytes());
        out.extend_from_slice(&(sheets.len() as i32).to_le_bytes());
        for &(name, cols, rows, sheet_id, tiles) in sheets {
            out.extend_from_slice(name.as_bytes());
            out.push(b'\n');
            out.extend_from_slice(format!("{name}.png\n").as_bytes());
            out.extend_from_slice(&cols.to_le_bytes());
            out.extend_from_slice(&rows.to_le_bytes());
            out.extend_from_slice(&sheet_id.to_le_bytes());
            out.extend_from_slice(&(tiles.len() as i32).to_le_bytes());
            for props in tiles {
                out.extend_from_slice(&(props.len() as i32).to_le_bytes());
                for &(k, v) in *props {
                    out.extend_from_slice(k.as_bytes());
                    out.push(b'\n');
                    out.extend_from_slice(v.as_bytes());
                    out.push(b'\n');
                }
            }
        }
        out
    }

    #[test]
    fn builds_valid_flat_chunk_42_23_with_crc_and_zlib_roundtrip() {
        let coord = ChunkCoord { x: 1336, y: 1172 };
        let chunk = build_flat_chunk_42_23(coord, "blends_street_01_101").unwrap();

        assert_eq!(chunk.coord, coord);
        assert!(chunk.doors.is_empty());
        assert!(chunk.containers.is_empty());

        let bin_hdr = parse_chunk_bin_header(&chunk.raw_iso_chunk).unwrap();
        assert_eq!(bin_hdr.world_version, WORLD_VERSION_42_23);
        assert_eq!(bin_hdr.payload_len + 9, chunk.raw_iso_chunk.len());

        let embedded_crc = i64::from_be_bytes(chunk.raw_iso_chunk[9..17].try_into().unwrap());
        assert_eq!(embedded_crc, chunk.checksum);
        assert_eq!(
            embedded_crc,
            i64::from(crc32_ieee(&chunk.raw_iso_chunk[17..]))
        );

        let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
        assert_eq!(stats.world_version, WORLD_VERSION_42_23);
        assert_eq!(stats.populated_squares, 64);
        assert_eq!(stats.total_objects, 64);
        assert_eq!(stats.door_count, 0);
        assert_eq!(stats.window_count, 0);
        assert_eq!(stats.container_count, 0);
        assert_eq!(stats.trailer_len, 28);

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

        assert_eq!(
            i32::from_be_bytes(chunk.raw_iso_chunk[24..28].try_into().unwrap()),
            1
        );
        assert_eq!(
            i32::from_be_bytes(chunk.raw_iso_chunk[28..32].try_into().unwrap()),
            -1
        );
        assert_eq!(
            u64::from_be_bytes(chunk.raw_iso_chunk[36..44].try_into().unwrap()),
            0x0000_0003_8000_0000
        );

        let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
        assert_eq!(stats.min_level, -1);
        assert_eq!(stats.max_level, 1);
        assert_eq!(stats.populated_squares, 3);
        assert_eq!(stats.total_objects, 7);

        assert_eq!(chunk.doors.len(), 1);
        assert_eq!(
            chunk.doors[0].square,
            SquareCoord {
                x: 1336 * 8,
                y: 1172 * 8,
                z: 0,
            }
        );
        assert_eq!(chunk.doors[0].obj_index, 2);
        assert!(!chunk.doors[0].north);

        assert_eq!(chunk.containers.len(), 1);
        assert_eq!(chunk.containers[0].container_type, "fridge");
        assert_eq!(chunk.containers[0].obj_index, 3);
        assert_eq!(chunk.containers[0].index, 3);
        assert_eq!(
            decode_zlib_stored(&chunk.wire_compressed).unwrap(),
            chunk.raw_iso_chunk
        );
    }

    #[test]
    fn synthesizes_interactive_door_window_container_with_overlays_and_verifies() {
        let tiles_blob = build_synthetic_tiles(&[
            (
                "floors_interior_tilesandwood_01",
                1,
                1,
                25, // 0x6000
                &[&[("solidfloor", ""), ("diamondFloor", "")]],
            ),
            (
                "overlay_grime_floor_01",
                1,
                1,
                59, // 0xE800
                &[&[("FloorOverlay", "")]],
            ),
            (
                "walls_interior_house_01",
                1,
                1,
                85, // 0x15000
                &[&[("WallN", "")]],
            ),
            (
                "overlay_grime_wall_01",
                1,
                1,
                60, // 0xEC00
                &[&[("WallOverlay", ""), ("attachedN", "")]],
            ),
            (
                "fixtures_doors_01",
                1,
                1,
                12, // 0x2C00
                &[&[("doorN", "")]],
            ),
            (
                "fixtures_windows_01",
                1,
                1,
                17, // 0x4000
                &[&[
                    ("windowW", ""),
                    ("OpenTileOffset", "2"),
                    ("SmashedTileOffset", "4"),
                    ("GlassRemovedOffset", "6"),
                ]],
            ),
            (
                "appliances_refrigeration_01",
                1,
                1,
                3, // 0x0800
                &[&[
                    ("container", "fridge"),
                    ("ContainerCapacity", "40"),
                    ("Freezer", ""),
                    ("FreezerCapacity", "20"),
                ]],
            ),
            ("e_americanholly_1", 1, 1, 10, &[&[("tree", "4")]]),
        ]);
        let tile_defs = TileDefinitions::parse_tiles_bytes(&tiles_blob).unwrap();

        let header = LotHeaderFull {
            magic: LOTHEADER_MAGIC,
            version: 1,
            min_level: 0,
            max_level: 0,
            width: 8,
            height: 8,
            tile_names: vec![
                "floors_interior_tilesandwood_01_0".to_owned(),
                "overlay_grime_floor_01_0".to_owned(),
                "walls_interior_house_01_0".to_owned(),
                "overlay_grime_wall_01_0".to_owned(),
                "fixtures_doors_01_0".to_owned(),
                "fixtures_windows_01_0".to_owned(),
                "appliances_refrigeration_01_0".to_owned(),
                "e_americanholly_1_0".to_owned(),
            ],
            rooms: Vec::new(),
            buildings: Vec::new(),
            zombie_intensity: Vec::new(),
        };
        let tiles = LotChunkTiles {
            local_cx: 0,
            local_cy: 0,
            squares: vec![LotSquareTiles {
                local_x: 2,
                local_y: 3,
                z: 0,
                room_id: Some(0),
                tile_indices: vec![0, 1, 2, 3, 4, 5, 6, 7],
            }],
            doors: Vec::new(),
            containers: Vec::new(),
        };

        let coord = ChunkCoord { x: 1336, y: 1172 };
        let chunk =
            synthesize_chunk_42_23_with_tiles(coord, &header, &tiles, Some(&tile_defs)).unwrap();

        // Overlays attach to floor (idx 0) and wall (idx 1), so emitted objects are:
        // [0] floor+overlay, [1] wall+overlay, [2] IsoDoor, [3] IsoWindow, [4] Fridge+Freezer, [5] IsoTree.
        let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
        assert_eq!(stats.world_version, WORLD_VERSION_42_23);
        assert_eq!(stats.populated_squares, 1);
        assert_eq!(stats.total_objects, 6);
        assert_eq!(stats.door_count, 1);
        assert_eq!(stats.window_count, 1);
        assert_eq!(stats.container_count, 2);
        assert_eq!(stats.tree_count, 1);
        assert_eq!(stats.trailer_len, 28);

        assert_eq!(chunk.doors.len(), 1);
        assert_eq!(chunk.doors[0].obj_index, 2);
        assert!(chunk.doors[0].north);
        assert_eq!(
            chunk.doors[0].square,
            SquareCoord {
                x: 1336 * 8 + 2,
                y: 1172 * 8 + 3,
                z: 0,
            }
        );

        assert_eq!(chunk.containers.len(), 2);
        assert_eq!(chunk.containers[0].obj_index, 4);
        assert_eq!(chunk.containers[0].index, 0);
        assert_eq!(chunk.containers[0].container_type, "fridge");
        assert_eq!(chunk.containers[1].obj_index, 4);
        assert_eq!(chunk.containers[1].index, 1);
        assert_eq!(chunk.containers[1].container_type, "freezer");

        // Verify zlib wire roundtrip.
        assert_eq!(
            decode_zlib_stored(&chunk.wire_compressed).unwrap(),
            chunk.raw_iso_chunk
        );

        // Verify strict rejection on corrupt CRC, truncated buffer, and trailing bytes.
        let mut bad_crc = chunk.raw_iso_chunk.clone();
        bad_crc[20] ^= 0xFF;
        assert!(matches!(
            verify_iso_chunk_42_23(&bad_crc),
            Err(FormatError::InvalidLayout { .. })
        ));
        assert!(matches!(
            verify_iso_chunk_42_23(&chunk.raw_iso_chunk[..chunk.raw_iso_chunk.len() - 1]),
            Err(FormatError::InvalidLayout { .. })
        ));
        let mut bad_ver = chunk.raw_iso_chunk.clone();
        bad_ver[1..5].copy_from_slice(&251i32.to_be_bytes());
        assert!(matches!(
            verify_iso_chunk_42_23(&bad_ver),
            Err(FormatError::UnsupportedVersion {
                format: "iso chunk",
                version: 251
            })
        ));
    }

    #[test]
    fn replaces_jumbo_tree_placeholder_with_deterministic_seasonal_iso_tree() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_trees_{}_{}",
            std::process::id(),
            unique
        ));
        let td = root.join("media").join("tile_definitions");
        fs::create_dir_all(&td).unwrap();

        let base =
            build_synthetic_tiles(&[("blends_natural_01", 1, 1, 125, &[&[("solidfloor", "")]])]);
        let jumbo = build_synthetic_tiles(&[
            (
                "e_riverbirchJUMBO_1",
                2,
                1,
                9,
                &[&[("tree", "5")], &[("tree", "6")]],
            ),
            (
                "e_redmapleJUMBO_1",
                2,
                1,
                8,
                &[&[("tree", "5")], &[("tree", "6")]],
            ),
        ]);
        fs::write(td.join("newtiledefinitions.tiles"), base).unwrap();
        fs::write(td.join("jumbo_trees.tiles"), jumbo).unwrap();

        let defs = TileDefinitions::load_from_game_dir(&root).unwrap();
        assert_eq!(
            defs.sprite_id_by_name(JUMBO_TREE_SYNTHETIC_NAME),
            Some(JUMBO_TREE_SYNTHETIC_ID)
        );

        let header = LotHeaderFull {
            magic: LOTHEADER_MAGIC,
            version: 1,
            min_level: 0,
            max_level: 0,
            width: 8,
            height: 8,
            tile_names: vec![
                "blends_natural_01_0".to_owned(),
                JUMBO_TREE_SYNTHETIC_NAME.to_owned(),
            ],
            rooms: Vec::new(),
            buildings: Vec::new(),
            zombie_intensity: Vec::new(),
        };
        let tiles = LotChunkTiles {
            local_cx: 0,
            local_cy: 0,
            squares: vec![LotSquareTiles {
                local_x: 3,
                local_y: 4,
                z: 0,
                room_id: None,
                tile_indices: vec![0, 1],
            }],
            doors: Vec::new(),
            containers: Vec::new(),
        };
        let coord = ChunkCoord { x: 1336, y: 1172 };
        let chunk_a =
            synthesize_chunk_42_23_with_tiles(coord, &header, &tiles, Some(&defs)).unwrap();
        let chunk_b =
            synthesize_chunk_42_23_with_tiles(coord, &header, &tiles, Some(&defs)).unwrap();
        assert_eq!(chunk_a.raw_iso_chunk, chunk_b.raw_iso_chunk);

        let stats = verify_iso_chunk_42_23(&chunk_a.raw_iso_chunk).unwrap();
        assert_eq!(stats.tree_count, 1);

        let placeholder_bytes = JUMBO_TREE_SYNTHETIC_ID.to_be_bytes();
        let mut tree_marker = [0u8; 7];
        tree_marker[0] = ISO_OBJ_FLAG_NORMAL;
        tree_marker[1] = 0x01;
        tree_marker[2] = ISO_CLASS_TREE;
        tree_marker[3..7].copy_from_slice(&placeholder_bytes);
        assert!(
            !chunk_a
                .raw_iso_chunk
                .windows(tree_marker.len())
                .any(|w| w == tree_marker),
            "synthesized IsoTree must never emit jumbo_tree_01_0 placeholder sprite"
        );

        let expected_def = defs
            .resolve_seasonal_tree(1336 * 8 + 3, 1172 * 8 + 4)
            .unwrap();
        tree_marker[3..7].copy_from_slice(&expected_def.sprite_id.to_be_bytes());
        assert!(
            chunk_a
                .raw_iso_chunk
                .windows(tree_marker.len())
                .any(|w| w == tree_marker),
            "synthesized IsoTree must emit resolved seasonal sprite {}",
            expected_def.name
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn native_map_loader_caches_cells_handles_missing_and_loads_save_blobs() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_loader_{}_{}",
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

    #[test]
    fn native_map_loader_from_game_dir_loads_tiles_and_synthesizes_interactive_objects() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_gamedir_{}_{}",
            std::process::id(),
            unique
        ));
        let td = root.join("media").join("tile_definitions");
        let map_dir = root.join("media").join("maps").join("TestTown");
        fs::create_dir_all(&td).unwrap();
        fs::create_dir_all(&map_dir).unwrap();

        let tiles_blob = build_synthetic_tiles(&[
            ("blends_street_01", 1, 1, 126, &[&[("solidfloor", "")]]),
            ("fixtures_doors_01", 1, 1, 12, &[&[("doorN", "")]]),
            (
                "carpentry_01",
                1,
                1,
                6,
                &[&[("container", "crate"), ("ContainerCapacity", "60")]],
            ),
        ]);
        fs::write(td.join("newtiledefinitions.tiles"), tiles_blob).unwrap();

        let mut lh = Vec::new();
        lh.extend_from_slice(&LOTHEADER_MAGIC);
        lh.extend_from_slice(&1i32.to_le_bytes());
        lh.extend_from_slice(&3i32.to_le_bytes());
        lh.extend_from_slice(b"blends_street_01_0\nfixtures_doors_01_0\ncarpentry_01_0\n");
        lh.extend_from_slice(&8i32.to_le_bytes());
        lh.extend_from_slice(&8i32.to_le_bytes());
        lh.extend_from_slice(&0i32.to_le_bytes());
        lh.extend_from_slice(&0i32.to_le_bytes());
        // 1 room ("kitchen") spanning 3x2 inside chunk (0, 0)
        lh.extend_from_slice(&1i32.to_le_bytes());
        lh.extend_from_slice(b"kitchen\n");
        lh.extend_from_slice(&0i32.to_le_bytes());
        lh.extend_from_slice(&1i32.to_le_bytes());
        lh.extend_from_slice(&0i32.to_le_bytes());
        lh.extend_from_slice(&0i32.to_le_bytes());
        lh.extend_from_slice(&3i32.to_le_bytes());
        lh.extend_from_slice(&2i32.to_le_bytes());
        lh.extend_from_slice(&0i32.to_le_bytes());
        lh.extend_from_slice(&0i32.to_le_bytes());
        fs::write(cell_lotheader_path(&map_dir, CellCoord { x: 0, y: 0 }), lh).unwrap();

        let mut lp = Vec::new();
        lp.extend_from_slice(&LOTPACK_MAGIC);
        lp.extend_from_slice(&1i32.to_le_bytes());
        lp.extend_from_slice(&(LOTPACK_CHUNK_COUNT as i32).to_le_bytes());
        let base = (12 + LOTPACK_CHUNK_COUNT * 8) as u64;
        let words = [4i32, -1, 0, 1, 2];
        let rec_len = (words.len() * 4) as u64;
        for slot in 0..LOTPACK_CHUNK_COUNT {
            let off = if slot == 0 { base } else { base + rec_len };
            lp.extend_from_slice(&off.to_le_bytes());
        }
        for w in words {
            lp.extend_from_slice(&w.to_le_bytes());
        }
        fs::write(cell_lotpack_path(&map_dir, CellCoord { x: 0, y: 0 }), lp).unwrap();

        let mut loader = NativeMapLoader::from_game_dir(&root, "TestTown").unwrap();
        assert!(loader.tile_defs().is_some());

        let chunk = loader
            .load_chunk(ChunkCoord { x: 0, y: 0 })
            .unwrap()
            .unwrap();
        let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
        assert_eq!(stats.door_count, 1);
        assert_eq!(stats.container_count, 1);
        assert_eq!(chunk.doors.len(), 1);
        assert_eq!(chunk.doors[0].obj_index, 1);
        assert_eq!(chunk.containers.len(), 1);
        assert_eq!(chunk.containers[0].obj_index, 2);
        assert_eq!(chunk.containers[0].index, 0);
        assert_eq!(chunk.containers[0].container_type, "crate");

        let rooms = loader
            .load_chunk_rooms(ChunkCoord { x: 0, y: 0 })
            .unwrap()
            .unwrap();
        assert_eq!(rooms.len(), 1);
        assert_eq!(rooms[0].room_id, 0);
        assert_eq!(rooms[0].name, "kitchen");
        assert_eq!(rooms[0].z, 0);
        assert_eq!(rooms[0].square_count, 6);
        assert_eq!(
            loader
                .room_name_for_square(SquareCoord { x: 0, y: 0, z: 0 })
                .unwrap()
                .as_deref(),
            Some("kitchen")
        );
        assert_eq!(
            loader
                .room_name_for_square(SquareCoord { x: 7, y: 7, z: 0 })
                .unwrap(),
            None
        );
        let sq_rooms = loader
            .load_chunk_square_rooms(ChunkCoord { x: 0, y: 0 })
            .unwrap()
            .unwrap();
        assert_eq!(sq_rooms.len(), 6);
        assert_eq!(
            sq_rooms
                .get(&SquareCoord { x: 2, y: 1, z: 0 })
                .map(String::as_str),
            Some("kitchen")
        );
        assert!(
            loader
                .load_chunk_rooms(ChunkCoord { x: 999, y: 999 })
                .unwrap()
                .is_none()
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn synthesizes_iso_stove_light_switch_double_and_garage_doors_and_verifies() {
        let tiles_blob = build_synthetic_tiles(&[
            (
                "floors_interior_tilesandwood_01",
                1,
                1,
                25,
                &[&[("solidfloor", "")]],
            ),
            (
                "appliances_cooking_01",
                2,
                1,
                1,
                &[
                    &[
                        ("IsoType", "IsoStove"),
                        ("container", "stove"),
                        ("ContainerCapacity", "15"),
                    ],
                    &[("IsoType", "IsoStove"), ("container", "microwave")],
                ],
            ),
            (
                "lighting_indoor_01",
                2,
                1,
                35,
                &[
                    &[("lightswitch", "")],
                    &[
                        ("lightswitch", ""),
                        ("lightR", "255"),
                        ("lightG", "100"),
                        ("lightB", "80"),
                    ],
                ],
            ),
            (
                "fixtures_doors_fences_01",
                2,
                1,
                116,
                &[
                    &[("doorN", ""), ("DoubleDoor", "1")],
                    &[("doorW", ""), ("GarageDoor", "2")],
                ],
            ),
        ]);
        let tile_defs = TileDefinitions::parse_tiles_bytes(&tiles_blob).unwrap();
        let header = LotHeaderFull {
            magic: LOTHEADER_MAGIC,
            version: 1,
            min_level: 0,
            max_level: 0,
            width: 8,
            height: 8,
            tile_names: vec![
                "floors_interior_tilesandwood_01_0".to_owned(),
                "appliances_cooking_01_0".to_owned(),
                "lighting_indoor_01_0".to_owned(),
                "lighting_indoor_01_1".to_owned(),
                "fixtures_doors_fences_01_0".to_owned(),
                "fixtures_doors_fences_01_1".to_owned(),
            ],
            rooms: vec![crate::lotpack::LotRoom {
                name: "kitchen".to_owned(),
                layer: 0,
                rects: vec![crate::lotpack::LotRoomRect {
                    x: 0,
                    y: 0,
                    width: 4,
                    height: 4,
                }],
                meta_objects: Vec::new(),
            }],
            buildings: Vec::new(),
            zombie_intensity: Vec::new(),
        };
        let tiles = LotChunkTiles {
            local_cx: 0,
            local_cy: 0,
            squares: vec![LotSquareTiles {
                local_x: 1,
                local_y: 1,
                z: 0,
                room_id: Some(0),
                tile_indices: vec![0, 1, 2, 3, 4, 5],
            }],
            doors: Vec::new(),
            containers: Vec::new(),
        };

        let chunk = synthesize_chunk_42_23_with_tiles(
            ChunkCoord { x: 0, y: 0 },
            &header,
            &tiles,
            Some(&tile_defs),
        )
        .unwrap();
        let stats = verify_iso_chunk_42_23(&chunk.raw_iso_chunk).unwrap();
        assert_eq!(stats.stove_count, 1);
        assert_eq!(stats.light_switch_count, 2);
        assert_eq!(stats.door_count, 2);
        assert_eq!(stats.container_count, 1);

        assert_eq!(chunk.stoves.len(), 1);
        assert_eq!(chunk.stoves[0].obj_index, 1);
        assert_eq!(chunk.stoves[0].container_type.as_deref(), Some("stove"));

        assert_eq!(chunk.light_switches.len(), 2);
        assert!(chunk.light_switches[0].light_room);
        assert_eq!(chunk.light_switches[0].room_id, 0);
        assert!(!chunk.light_switches[1].light_room);
        assert_eq!(chunk.light_switches[1].room_id, -1);

        assert_eq!(chunk.doors.len(), 2);
        assert_eq!(chunk.doors[0].double_door_index, Some(1));
        assert_eq!(chunk.doors[0].garage_door_index, None);
        assert_eq!(chunk.doors[1].double_door_index, None);
        assert_eq!(chunk.doors[1].garage_door_index, Some(2));
    }
}
