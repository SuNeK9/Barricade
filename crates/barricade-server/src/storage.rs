//! Versioned, deterministic world snapshots. Sessions and secondary indexes are transient.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::PathBuf;

use barricade_core::{BuildVersion, ServerTick, SquareCoord, WorldPos};
use barricade_protocol::{PacketLimits, PacketReader, PacketWriter, ProtocolError, TARGET_BUILD};
use thiserror::Error;

use crate::world::{
    ContainerKey, DoorKey, DoorState, ItemId, ItemRecord, WORLD_DICT_FLAG_MODDED,
    WORLD_DICT_FLAG_OBSOLETE, WORLD_DICT_FLAG_REMOVED, WORLD_DICT_FLAG_VANILLA, WorldDictEntry,
    WorldError, WorldState, valid_pos,
};

#[cfg(test)]
mod tests;

const MAGIC: &[u8; 8] = b"BARRDB01";
const VERSION: u16 = 4;
const ALLOWED_WORLD_DICT_FLAGS: u8 = WORLD_DICT_FLAG_MODDED
    | WORLD_DICT_FLAG_VANILLA
    | WORLD_DICT_FLAG_OBSOLETE
    | WORLD_DICT_FLAG_REMOVED;
const HEADER_SIZE: usize = 24;
const LIMITS: PacketLimits = PacketLimits {
    max_bytes_len: 64 * 1024 * 1024,
    max_string_bytes: u16::MAX as usize,
    max_collection_len: 1_000_000,
};

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("world snapshot I/O: {0}")]
    Io(#[from] io::Error),
    #[error("world snapshot worker: {0}")]
    Worker(#[from] tokio::task::JoinError),
    #[error("bad world snapshot magic")]
    BadMagic,
    #[error("unsupported world snapshot version: {0}")]
    UnsupportedVersion(u16),
    #[error("unsupported world snapshot build: {0}")]
    UnsupportedBuild(BuildVersion),
    #[error("invalid world snapshot length")]
    InvalidLength,
    #[error("world snapshot checksum mismatch")]
    ChecksumMismatch,
    #[error("invalid world snapshot: {0}")]
    InvalidData(&'static str),
    #[error("invalid world snapshot encoding: {0}")]
    Codec(#[from] ProtocolError),
    #[error(transparent)]
    World(#[from] WorldError),
}

#[derive(Debug)]
pub struct LoadedWorld {
    pub world_name: String,
    pub world: WorldState,
}

#[derive(Debug)]
pub struct SaveStats {
    pub tick: ServerTick,
    pub doors: usize,
    pub profiles: usize,
    pub items: usize,
    pub bytes: usize,
}

pub struct WorldStore {
    save_dir: PathBuf,
}

impl WorldStore {
    pub fn new(save_dir: impl Into<PathBuf>) -> Self {
        Self {
            save_dir: save_dir.into(),
        }
    }

    pub fn snapshot_path(&self) -> PathBuf {
        self.save_dir.join("world.barricadedb")
    }

    pub fn save(&self, world: &WorldState, world_name: &str) -> Result<SaveStats, StorageError> {
        let payload = encode(world, world_name)?;
        self.write_snapshot(payload.as_slice())?;
        Ok(SaveStats {
            tick: world.tick(),
            doors: world.doors.len(),
            profiles: world.profiles.len(),
            items: world.items().len(),
            bytes: HEADER_SIZE + payload.len(),
        })
    }

    pub(crate) fn write_snapshot(&self, payload: &[u8]) -> Result<(), StorageError> {
        let mut header = PacketWriter::with_capacity(HEADER_SIZE);
        header.write_bytes(MAGIC);
        header.write_u16_be(VERSION);
        header.write_u16_be(TARGET_BUILD.major);
        header.write_u16_be(TARGET_BUILD.minor);
        header.write_u16_be(TARGET_BUILD.patch);
        header.write_u32_be(payload.len() as u32);
        header.write_u32_be(crc32(payload));

        fs::create_dir_all(&self.save_dir)?;
        // Only the writer holding this OS lock may discard an interrupted write.
        let lock = File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.save_dir.join("world.barricadedb.lock"))?;
        lock.try_lock().map_err(io::Error::from)?;
        let tmp = self.save_dir.join("world.barricadedb.tmp");
        if let Err(e) = fs::remove_file(&tmp)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e.into());
        }
        let mut file = File::create_new(&tmp)?;
        let result = (|| {
            file.write_all(header.as_slice())?;
            file.write_all(payload)?;
            file.sync_all()?;
            drop(file);
            // Same-directory rename replaces the target on Windows too. Never unlink it first.
            fs::rename(&tmp, self.snapshot_path())
        })();
        if let Err(e) = result {
            let _ = fs::remove_file(&tmp);
            return Err(e.into());
        }
        #[cfg(unix)]
        File::open(&self.save_dir)?.sync_all()?;
        Ok(())
    }

    pub fn load(&self) -> Result<Option<LoadedWorld>, StorageError> {
        let mut file = match File::open(self.snapshot_path()) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let size = file.metadata()?.len();
        if size < HEADER_SIZE as u64 {
            return Err(StorageError::InvalidLength);
        }
        let mut header = [0; HEADER_SIZE];
        file.read_exact(&mut header)?;
        let mut r = PacketReader::new(&header);
        if r.read_bytes_exact(MAGIC.len())? != MAGIC {
            return Err(StorageError::BadMagic);
        }
        let version = r.read_u16_be()?;
        if !(1..=VERSION).contains(&version) {
            return Err(StorageError::UnsupportedVersion(version));
        }
        let build = BuildVersion::new(r.read_u16_be()?, r.read_u16_be()?, r.read_u16_be()?);
        if build != TARGET_BUILD {
            return Err(StorageError::UnsupportedBuild(build));
        }
        let len = r.read_u32_be()? as usize;
        if len > LIMITS.max_bytes_len || size != (HEADER_SIZE + len) as u64 {
            return Err(StorageError::InvalidLength);
        }
        let checksum = r.read_u32_be()?;
        let mut payload = vec![0; len];
        file.read_exact(&mut payload)?;
        if crc32(&payload) != checksum {
            return Err(StorageError::ChecksumMismatch);
        }
        Ok(Some(decode(&payload, version)?))
    }
}

pub(crate) fn crc32(bytes: &[u8]) -> u32 {
    const TABLE: [u32; 256] = {
        let mut table = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut crc = i as u32;
            let mut bits = 8;
            while bits > 0 {
                crc = (crc >> 1) ^ if crc & 1 == 1 { 0xedb8_8320 } else { 0 };
                bits -= 1;
            }
            table[i] = crc;
            i += 1;
        }
        table
    };
    let mut crc = u32::MAX;
    for &byte in bytes {
        crc = (crc >> 8) ^ TABLE[usize::from(crc as u8 ^ byte)];
    }
    !crc
}

fn write_square(w: &mut PacketWriter, square: SquareCoord) {
    w.write_i32_be(square.x);
    w.write_i32_be(square.y);
    w.write_i8(square.z);
}

pub(crate) fn encode(world: &WorldState, world_name: &str) -> Result<PacketWriter, StorageError> {
    if world_name.trim().is_empty() {
        return Err(StorageError::InvalidData("empty world name"));
    }
    let mut w = PacketWriter::new();
    w.write_pz_string(world_name)?;
    w.write_u64_be(world.tick().0);
    w.write_u64_be(world.world_revision());
    w.write_u64_be(world.next_item_id);
    let items = world.items();
    if [
        world.doors.len(),
        world.profiles.len(),
        items.len(),
        world.seeded_loot_chunks.len(),
        world.world_dict.len(),
    ]
    .into_iter()
    .any(|len| len > LIMITS.max_collection_len)
    {
        return Err(StorageError::InvalidLength);
    }
    w.write_u32_be(world.doors.len() as u32);
    for (key, door) in &world.doors {
        write_square(&mut w, key.square);
        w.write_bool(key.north);
        w.write_bool(door.is_open);
        w.write_bool(door.is_locked);
        w.write_u64_be(door.revision);
        w.write_u8(door.object_index);
    }
    w.write_u32_be(world.profiles.len() as u32);
    for profile in world.profiles.values() {
        w.write_pz_string(&profile.username)?;
        w.write_f32_be(profile.last_pos.x);
        w.write_f32_be(profile.last_pos.y);
        w.write_i8(profile.last_pos.z);
        if w.len() > LIMITS.max_bytes_len {
            return Err(StorageError::InvalidLength);
        }
    }
    w.write_u32_be(items.len() as u32);
    for item in items {
        w.write_u64_be(item.id.0);
        w.write_pz_string(&item.full_type)?;
        w.write_u16_be(item.condition);
        match item.location {
            ContainerKey::PlayerInventory(_) | ContainerKey::OfflinePlayer(_) => {
                w.write_u8(0);
                let name = world
                    .inventory_owner(item.location)
                    .ok_or(StorageError::InvalidData("unknown inventory owner"))?;
                w.write_pz_string(name)?;
            }
            ContainerKey::WorldContainer { square, index } => {
                w.write_u8(1);
                write_square(&mut w, square);
                w.write_u16_be(index);
            }
            ContainerKey::GroundSquare(square) => {
                w.write_u8(2);
                write_square(&mut w, square);
            }
        }
        if w.len() > LIMITS.max_bytes_len {
            return Err(StorageError::InvalidLength);
        }
    }
    if world.world_seed == 0 {
        return Err(StorageError::InvalidData("zero world seed"));
    }
    w.write_u64_be(world.world_seed);
    w.write_u32_be(world.seeded_loot_chunks.len() as u32);
    for &(cx, cy) in &world.seeded_loot_chunks {
        w.write_i32_be(cx);
        w.write_i32_be(cy);
        if w.len() > LIMITS.max_bytes_len {
            return Err(StorageError::InvalidLength);
        }
    }
    if world.next_dict_info_id < 0 {
        return Err(StorageError::InvalidData("negative next dictionary ID"));
    }
    w.write_i16_be(world.next_dict_info_id);
    w.write_u32_be(world.world_dict.len() as u32);
    for entry in &world.world_dict {
        if entry.id < 0
            || entry.id >= world.next_dict_info_id
            || entry.full_type.trim().is_empty()
            || (entry.flags & !ALLOWED_WORLD_DICT_FLAGS) != 0
        {
            return Err(StorageError::InvalidData("invalid world dictionary entry"));
        }
        w.write_i16_be(entry.id);
        w.write_u8(entry.flags);
        w.write_pz_string(&entry.full_type)?;
        if w.len() > LIMITS.max_bytes_len {
            return Err(StorageError::InvalidLength);
        }
    }
    if w.len() > LIMITS.max_bytes_len {
        return Err(StorageError::InvalidLength);
    }
    Ok(w)
}

fn read_square(r: &mut PacketReader<'_>) -> Result<SquareCoord, StorageError> {
    let square = SquareCoord {
        x: r.read_i32_be()?,
        y: r.read_i32_be()?,
        z: r.read_i8()?,
    };
    if !SquareCoord::is_valid_z(square.z) {
        return Err(StorageError::InvalidData("invalid square level"));
    }
    Ok(square)
}

fn count(r: &mut PacketReader<'_>, min_size: usize) -> Result<usize, StorageError> {
    let len = r.read_u32_be()? as usize;
    r.check_collection_len(len)?;
    if len > r.remaining() / min_size {
        return Err(StorageError::InvalidLength);
    }
    Ok(len)
}

fn decode(payload: &[u8], version: u16) -> Result<LoadedWorld, StorageError> {
    let mut r = PacketReader::with_limits(payload, LIMITS);
    let world_name = r.read_pz_string()?;
    if world_name.trim().is_empty() {
        return Err(StorageError::InvalidData("empty world name"));
    }
    let mut world = WorldState::default();
    world.tick = ServerTick(r.read_u64_be()?);
    world.world_revision = r.read_u64_be()?;
    world.next_item_id = r.read_u64_be()?;
    if world.next_item_id == 0 {
        return Err(StorageError::InvalidData("zero next item ID"));
    }
    for _ in 0..count(&mut r, 20)? {
        let key = DoorKey {
            square: read_square(&mut r)?,
            north: r.read_bool()?,
        };
        let door = DoorState {
            is_open: r.read_bool()?,
            is_locked: r.read_bool()?,
            revision: r.read_u64_be()?,
            object_index: if version == 1 {
                key.default_index()
            } else {
                r.read_u8()?
            },
            last_actor: None,
            double_door_index: None,
            garage_door_index: None,
        };
        if door.object_index > i8::MAX as u8
            || world
                .door_for_object(key.square, door.object_index)
                .is_some()
            || world.doors.insert(key, door).is_some()
        {
            return Err(StorageError::InvalidData("duplicate door"));
        }
    }
    for _ in 0..count(&mut r, 12)? {
        let name = r.read_pz_string()?;
        let pos = WorldPos {
            x: r.read_f32_be()?,
            y: r.read_f32_be()?,
            z: r.read_i8()?,
        };
        if name.trim().is_empty() || world.profile(&name).is_some() || !valid_pos(pos) {
            return Err(StorageError::InvalidData(
                "invalid or duplicate player profile",
            ));
        }
        world.add_profile(name, pos);
    }
    for _ in 0..count(&mut r, 17)? {
        let id = ItemId(r.read_u64_be()?);
        if id.0 >= world.next_item_id {
            return Err(StorageError::InvalidData(
                "next item ID must exceed every item ID",
            ));
        }
        let full_type = r.read_pz_string()?;
        let condition = r.read_u16_be()?;
        let location = match r.read_u8()? {
            0 => {
                world
                    .profile(&r.read_pz_string()?)
                    .ok_or(StorageError::InvalidData("unknown inventory owner"))?
                    .offline_key
            }
            1 => ContainerKey::WorldContainer {
                square: read_square(&mut r)?,
                index: r.read_u16_be()?,
            },
            2 => ContainerKey::GroundSquare(read_square(&mut r)?),
            _ => return Err(StorageError::InvalidData("unknown location tag")),
        };
        world.insert_item(ItemRecord {
            id,
            full_type,
            condition,
            location,
        })?;
        if version < 3
            && let ContainerKey::WorldContainer { square, .. } = location
        {
            let chunk = square.chunk_coord();
            world.seeded_loot_chunks.insert((chunk.x, chunk.y));
        }
    }
    if version >= 3 {
        world.world_seed = r.read_u64_be()?;
        if world.world_seed == 0 {
            return Err(StorageError::InvalidData("zero world seed"));
        }
        for _ in 0..count(&mut r, 8)? {
            let cx = r.read_i32_be()?;
            let cy = r.read_i32_be()?;
            if !world.seeded_loot_chunks.insert((cx, cy)) {
                return Err(StorageError::InvalidData("duplicate seeded loot chunk"));
            }
        }
    }
    if version >= 4 {
        let next_dict_info_id = r.read_i16_be()?;
        if next_dict_info_id < 0 {
            return Err(StorageError::InvalidData("negative next dictionary ID"));
        }
        let dict_len = count(&mut r, 5)?;
        let mut seen_ids = HashSet::with_capacity(dict_len);
        let mut seen_types = HashSet::with_capacity(dict_len);
        let mut entries = Vec::with_capacity(dict_len);
        for _ in 0..dict_len {
            let id = r.read_i16_be()?;
            let flags = r.read_u8()?;
            let full_type = r.read_pz_string()?;
            if id < 0
                || id >= next_dict_info_id
                || full_type.trim().is_empty()
                || (flags & !ALLOWED_WORLD_DICT_FLAGS) != 0
                || !seen_ids.insert(id)
                || !seen_types.insert(full_type.clone())
            {
                return Err(StorageError::InvalidData("invalid world dictionary entry"));
            }
            entries.push(WorldDictEntry {
                id,
                full_type,
                flags,
            });
        }
        world.next_dict_info_id = next_dict_info_id;
        world.world_dict = entries;
    }
    r.ensure_eof()?;
    Ok(LoadedWorld { world_name, world })
}
