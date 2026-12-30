use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Duration;

use knox_core::{ChunkCoord, OnlineId, PeerId, ServerTick, SquareCoord, WorldPos};
use knox_formats::{ExtractedContainer, ExtractedDoor, ExtractedRoom, LootTables};
use thiserror::Error;
use tokio::time::{self, Interval, MissedTickBehavior};

use crate::chunks::match_container_room_exact;
use crate::config::DEFAULT_WORLD_SEED;
use crate::item_factory::ItemFactory;

#[cfg(test)]
mod tests;

/// `WorldDictionary` `DictionaryInfo` flag bit: modded entry (`0x01`).
pub const WORLD_DICT_FLAG_MODDED: u8 = 0x01;
/// `WorldDictionary` `DictionaryInfo` flag bit: exists as vanilla (`0x02`).
pub const WORLD_DICT_FLAG_VANILLA: u8 = 0x02;
/// `WorldDictionary` `DictionaryInfo` flag bit: obsolete (`0x04`).
pub const WORLD_DICT_FLAG_OBSOLETE: u8 = 0x04;
/// `WorldDictionary` `DictionaryInfo` flag bit: removed/tombstoned (`0x08`).
pub const WORLD_DICT_FLAG_REMOVED: u8 = 0x08;

/// Persisted `WorldDictionary` mapping entry stored inside `world.knoxdb` v4+.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorldDictEntry {
    pub id: i16,
    pub full_type: String,
    pub flags: u8,
}

/// Default upper bound on procedurally rolled items per world container.
pub const DEFAULT_MAX_LOOT_PER_CONTAINER: usize = 4;

/// Borrowed chunk-level and per-square room lookup data passed during chunk loot seeding.
pub struct ChunkRoomInfo<'a> {
    pub rooms: &'a [ExtractedRoom],
    pub square_rooms: &'a HashMap<SquareCoord, String>,
}

/// Borrowed catalog and loot tables passed when seeding newly registered map chunks.
pub struct LootSeedContext<'a> {
    pub tables: &'a LootTables,
    pub factory: &'a ItemFactory,
    pub max_items_per_container: usize,
}

pub struct ServerClock {
    interval: Interval,
}

impl ServerClock {
    pub(crate) fn new(tick_rate_hz: u32) -> Self {
        let period = Duration::from_nanos(1_000_000_000 / u64::from(tick_rate_hz));
        let mut interval = time::interval_at(time::Instant::now() + period, period);
        interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
        Self { interval }
    }

    pub async fn tick(&mut self) {
        self.interval.tick().await;
    }
}

pub type ChunkInterest = HashSet<ChunkCoord>;

#[derive(Debug)]
pub struct PlayerEntity {
    pub online_id: OnlineId,
    pub peer_id: PeerId,
    pub username: String,
    pub pos: WorldPos,
    pub loaded_chunks: ChunkInterest,
}

impl PlayerEntity {
    pub(crate) fn chunk(&self) -> ChunkCoord {
        SquareCoord {
            x: self.pos.x.floor() as i32,
            y: self.pos.y.floor() as i32,
            z: self.pos.z,
        }
        .chunk_coord()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DoorKey {
    pub square: SquareCoord,
    pub north: bool,
}

impl DoorKey {
    // v1 saves knew only the two edges. Index zero is the floor in the flat world.
    pub(crate) fn default_index(self) -> u8 {
        if self.north { 1 } else { 2 }
    }
}

impl Ord for DoorKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let key = |d: &Self| (d.square.x, d.square.y, d.square.z, d.north);
        key(self).cmp(&key(other))
    }
}

impl PartialOrd for DoorKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DoorState {
    pub object_index: u8,
    pub is_open: bool,
    pub is_locked: bool,
    pub revision: u64,
    pub last_actor: Option<OnlineId>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DoorToggleResult {
    pub key: DoorKey,
    pub is_open: bool,
    pub revision: u64,
    pub notify_players: Vec<OnlineId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ItemId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ContainerKey {
    PlayerInventory(OnlineId),
    WorldContainer {
        square: SquareCoord,
        index: u16,
    },
    GroundSquare(SquareCoord),
    /// Local profile slot. Snapshots always encode the username instead.
    OfflinePlayer(usize),
}

impl Ord for ContainerKey {
    fn cmp(&self, other: &Self) -> Ordering {
        let key = |container: Self| match container {
            Self::PlayerInventory(id) => (0, i32::from(id.0), 0, 0, 0),
            Self::WorldContainer { square, index } => {
                (1, square.x, square.y, square.z, usize::from(index))
            }
            Self::GroundSquare(square) => (2, square.x, square.y, square.z, 0),
            Self::OfflinePlayer(slot) => (3, 0, 0, 0, slot),
        };
        key(*self).cmp(&key(*other))
    }
}

impl PartialOrd for ContainerKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl ContainerKey {
    pub(crate) fn object(square: SquareCoord, object: u8, slot: u8) -> Self {
        // Preserve the v1 object index for primary containers.
        Self::WorldContainer {
            square,
            index: u16::from_le_bytes([object, slot]),
        }
    }

    fn validate_destination(
        self,
        players: &HashMap<OnlineId, PlayerEntity>,
    ) -> Result<(), WorldError> {
        match self {
            Self::PlayerInventory(id) if !players.contains_key(&id) => {
                Err(WorldError::UnknownPlayer(id))
            }
            Self::OfflinePlayer(_) => Err(WorldError::InventoryUnavailable),
            Self::GroundSquare(square) | Self::WorldContainer { square, .. }
                if !SquareCoord::is_valid_z(square.z) =>
            {
                Err(WorldError::InvalidSquare(square))
            }
            _ => Ok(()),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct ItemRecord {
    pub id: ItemId,
    pub full_type: String,
    pub condition: u16,
    pub location: ContainerKey,
}

impl ItemRecord {
    pub const DEFAULT_CONDITION: u16 = 100;
}

#[derive(Debug, PartialEq, Eq)]
pub struct ItemTransferResult {
    pub item_id: ItemId,
    pub from: ContainerKey,
    pub to: ContainerKey,
    pub world_revision: u64,
}

#[derive(Debug)]
pub struct PlayerProfile {
    pub username: String,
    pub last_pos: WorldPos,
    pub inventory_items: BTreeSet<ItemId>,
    pub(crate) offline_key: ContainerKey,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WorldError {
    #[error("unknown player: {0:?}")]
    UnknownPlayer(OnlineId),
    #[error("locked door: {0:?}")]
    DoorLocked(DoorKey),
    #[error("invalid square: {0:?}")]
    InvalidSquare(SquareCoord),
    #[error("invalid item type")]
    InvalidItemType,
    #[error("zero or duplicate item ID: {0:?}")]
    InvalidItemId(ItemId),
    #[error("item not found: {0:?}")]
    ItemNotFound(ItemId),
    #[error("{item_id:?} is in {actual:?}, expected {expected:?}")]
    ItemLocationMismatch {
        item_id: ItemId,
        expected: ContainerKey,
        actual: ContainerKey,
    },
    #[error("source and destination are the same")]
    SameContainer,
    #[error("inventory is offline or belongs to another player")]
    InventoryUnavailable,
    #[error("item ID or revision exhausted")]
    CounterExhausted,
}

#[derive(Debug)]
pub struct WorldState {
    pub(crate) tick: ServerTick,
    pub(crate) world_revision: u64,
    pub(crate) next_item_id: u64,
    pub world_seed: u64,
    pub(crate) dirty: bool,
    pub(crate) world_dict: Vec<WorldDictEntry>,
    pub(crate) next_dict_info_id: i16,
    players: HashMap<OnlineId, PlayerEntity>,
    chunk_subscribers: HashMap<ChunkCoord, HashSet<OnlineId>>,
    registered_chunks: HashSet<ChunkCoord>,
    pub(crate) seeded_loot_chunks: BTreeSet<(i32, i32)>,
    containers: HashMap<ContainerKey, String>,
    pub(crate) doors: BTreeMap<DoorKey, DoorState>,
    pub(crate) profiles: BTreeMap<String, PlayerProfile>,
    profile_names: Vec<String>,
    items: BTreeMap<ItemId, ItemRecord>,
    container_index: BTreeMap<ContainerKey, BTreeSet<ItemId>>,
}

impl Default for WorldState {
    fn default() -> Self {
        Self {
            tick: ServerTick(0),
            world_revision: 0,
            next_item_id: 1,
            world_seed: DEFAULT_WORLD_SEED,
            dirty: false,
            world_dict: Vec::new(),
            next_dict_info_id: 0,
            players: HashMap::new(),
            chunk_subscribers: HashMap::new(),
            registered_chunks: HashSet::new(),
            seeded_loot_chunks: BTreeSet::new(),
            containers: HashMap::new(),
            doors: BTreeMap::new(),
            profiles: BTreeMap::new(),
            profile_names: Vec::new(),
            items: BTreeMap::new(),
            container_index: BTreeMap::new(),
        }
    }
}

pub(crate) fn valid_pos(pos: WorldPos) -> bool {
    pos.x.is_finite() && pos.y.is_finite() && SquareCoord::is_valid_z(pos.z)
}

impl WorldState {
    pub fn world_revision(&self) -> u64 {
        self.world_revision
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    fn changed(&mut self) {
        self.world_revision = self.world_revision.saturating_add(1);
        self.dirty = true;
    }

    pub fn tick(&self) -> ServerTick {
        self.tick
    }

    pub fn advance_tick(&mut self) -> ServerTick {
        self.tick = self.tick.next();
        self.dirty = true;
        self.tick
    }

    pub fn player(&self, id: OnlineId) -> Option<&PlayerEntity> {
        self.players.get(&id)
    }

    pub fn profile(&self, username: &str) -> Option<&PlayerProfile> {
        self.profiles.get(username)
    }

    pub(crate) fn add_profile(&mut self, username: String, last_pos: WorldPos) {
        let offline_key = ContainerKey::OfflinePlayer(self.profile_names.len());
        self.profile_names.push(username.clone());
        self.profiles.insert(
            username.clone(),
            PlayerProfile {
                username,
                last_pos,
                inventory_items: BTreeSet::new(),
                offline_key,
            },
        );
    }

    pub fn spawn_player(
        &mut self,
        online_id: OnlineId,
        peer_id: PeerId,
        username: String,
        pos: WorldPos,
    ) -> bool {
        if !valid_pos(pos)
            || username.trim().is_empty()
            || username.len() > u16::MAX as usize
            || self.players.contains_key(&online_id)
            || self
                .players
                .values()
                .any(|player| player.username == username)
        {
            return false;
        }
        let pos = if let Some(profile) = self.profile(&username) {
            let pos = profile.last_pos;
            self.rebind_inventory(
                profile.offline_key,
                ContainerKey::PlayerInventory(online_id),
            );
            pos
        } else {
            self.add_profile(username.clone(), pos);
            self.changed();
            pos
        };
        self.players.insert(
            online_id,
            PlayerEntity {
                online_id,
                peer_id,
                username,
                pos,
                loaded_chunks: HashSet::new(),
            },
        );
        true
    }

    pub fn despawn_player(&mut self, id: OnlineId) -> Option<PlayerEntity> {
        let player = self.players.remove(&id)?;
        if let Some(profile) = self.profile(&player.username) {
            self.rebind_inventory(ContainerKey::PlayerInventory(id), profile.offline_key);
        }
        for &chunk in &player.loaded_chunks {
            self.unsubscribe(id, chunk);
        }
        Some(player)
    }

    fn rebind_inventory(&mut self, from: ContainerKey, to: ContainerKey) {
        if let Some(ids) = self.container_index.remove(&from) {
            for id in &ids {
                if let Some(item) = self.items.get_mut(id) {
                    item.location = to;
                }
            }
            self.container_index.insert(to, ids);
        }
    }

    pub fn update_player_pos(&mut self, id: OnlineId, pos: WorldPos) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !valid_pos(pos) {
            return false;
        }
        if pos != player.pos {
            let Some(profile) = self.profiles.get_mut(&player.username) else {
                return false;
            };
            profile.last_pos = pos;
            player.pos = pos;
            self.changed();
        }
        true
    }

    pub fn set_chunk_interest(
        &mut self,
        id: OnlineId,
        chunk: ChunkCoord,
        interested: bool,
    ) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if interested {
            player.loaded_chunks.insert(chunk);
            self.chunk_subscribers.entry(chunk).or_default().insert(id)
        } else if player.loaded_chunks.remove(&chunk) {
            self.unsubscribe(id, chunk);
            true
        } else {
            false
        }
    }

    pub(crate) fn refresh_chunk_interest(&mut self, id: OnlineId) {
        let Some(player) = self.players.get(&id) else {
            return;
        };
        let center = player.chunk();
        let mut wanted = HashSet::with_capacity(13 * 13);
        for y in center.y - 6..=center.y + 6 {
            for x in center.x - 6..=center.x + 6 {
                wanted.insert(ChunkCoord { x, y });
            }
        }
        let removed: Vec<_> = player.loaded_chunks.difference(&wanted).copied().collect();
        for chunk in removed {
            self.set_chunk_interest(id, chunk, false);
        }
        for chunk in wanted {
            self.set_chunk_interest(id, chunk, true);
        }
    }

    fn unsubscribe(&mut self, id: OnlineId, chunk: ChunkCoord) {
        if let Some(subscribers) = self.chunk_subscribers.get_mut(&chunk) {
            subscribers.remove(&id);
            if subscribers.is_empty() {
                self.chunk_subscribers.remove(&chunk);
            }
        }
    }

    pub fn subscribers_for_chunk(&self, chunk: ChunkCoord) -> Option<&HashSet<OnlineId>> {
        self.chunk_subscribers.get(&chunk)
    }

    pub fn is_loot_chunk_seeded(&self, coord: ChunkCoord) -> bool {
        self.seeded_loot_chunks.contains(&(coord.x, coord.y))
    }

    pub fn mark_loot_chunk_seeded(&mut self, coord: ChunkCoord) -> bool {
        if self.seeded_loot_chunks.insert((coord.x, coord.y)) {
            self.changed();
            return true;
        }
        false
    }

    pub fn seeded_loot_chunks(&self) -> impl ExactSizeIterator<Item = ChunkCoord> + '_ {
        self.seeded_loot_chunks
            .iter()
            .map(|&(x, y)| ChunkCoord { x, y })
    }

    /// Returns the persisted `WorldDictionary` entries (`full_type <-> i16` + flags).
    #[must_use]
    pub fn world_dict(&self) -> &[WorldDictEntry] {
        &self.world_dict
    }

    /// Returns the next monotonically allocated `WorldDictionary` short ID.
    #[must_use]
    pub fn next_dict_info_id(&self) -> i16 {
        self.next_dict_info_id
    }

    /// Reconciles the persisted `WorldDictionary` against the currently loaded script items.
    ///
    /// - Fresh worlds or upgraded v1/v2/v3 worlds assign IDs `0..N` in `ordered_full_types` order.
    /// - Existing v4 worlds **never** renumber persisted IDs, tombstone absent entries with
    ///   `WORLD_DICT_FLAG_REMOVED` (`0x08`), reinstate non-obsolete reappearing entries, and
    ///   append newly discovered items at `next_dict_info_id++` (failing cleanly before `32_767`).
    pub fn reconcile_world_dictionary<'a>(
        &mut self,
        ordered_full_types: impl IntoIterator<Item = &'a str>,
    ) -> Result<bool, WorldError> {
        let mut live_ordered: Vec<&str> = Vec::new();
        let mut live_set: HashSet<&str> = HashSet::new();
        for raw in ordered_full_types {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.len() > u16::MAX as usize {
                return Err(WorldError::InvalidItemType);
            }
            if live_set.insert(trimmed) {
                live_ordered.push(trimmed);
            }
        }

        let existing_types: HashSet<&str> = self
            .world_dict
            .iter()
            .map(|entry| entry.full_type.as_str())
            .collect();
        let new_items: Vec<&str> = live_ordered
            .iter()
            .copied()
            .filter(|ft| !existing_types.contains(ft))
            .collect();

        // Guard before mutating: Build 42.23.0 stops allocating before i16::MAX (32_767).
        let base_next =
            usize::try_from(self.next_dict_info_id).map_err(|_| WorldError::CounterExhausted)?;
        let Some(final_next) = base_next.checked_add(new_items.len()) else {
            return Err(WorldError::CounterExhausted);
        };
        if final_next > i16::MAX as usize {
            return Err(WorldError::CounterExhausted);
        }

        let mut changed = false;
        for entry in &mut self.world_dict {
            if live_set.contains(entry.full_type.as_str()) {
                if (entry.flags & WORLD_DICT_FLAG_REMOVED) != 0
                    && (entry.flags & WORLD_DICT_FLAG_OBSOLETE) == 0
                {
                    entry.flags &= !WORLD_DICT_FLAG_REMOVED;
                    changed = true;
                }
            } else if (entry.flags & WORLD_DICT_FLAG_REMOVED) == 0 {
                entry.flags |= WORLD_DICT_FLAG_REMOVED;
                changed = true;
            }
        }

        for ft in new_items {
            let id = self.next_dict_info_id;
            self.world_dict.push(WorldDictEntry {
                id,
                full_type: ft.to_owned(),
                flags: WORLD_DICT_FLAG_VANILLA,
            });
            self.next_dict_info_id += 1;
            changed = true;
        }

        if changed {
            self.changed();
        }
        Ok(changed)
    }

    #[cfg(test)]
    pub(crate) fn register_chunk(
        &mut self,
        coord: ChunkCoord,
        doors: Vec<ExtractedDoor>,
        containers: Vec<ExtractedContainer>,
        spawn: WorldPos,
    ) -> Result<(), WorldError> {
        self.register_chunk_with_loot(coord, doors, containers, &[], spawn, None)?;
        Ok(())
    }

    pub fn register_chunk_with_loot(
        &mut self,
        coord: ChunkCoord,
        doors: Vec<ExtractedDoor>,
        containers: Vec<ExtractedContainer>,
        rooms: &[ExtractedRoom],
        spawn: WorldPos,
        loot: Option<&LootSeedContext<'_>>,
    ) -> Result<usize, WorldError> {
        let empty = HashMap::new();
        self.register_chunk_with_square_rooms(
            coord,
            doors,
            containers,
            ChunkRoomInfo {
                rooms,
                square_rooms: &empty,
            },
            spawn,
            loot,
        )
    }

    pub fn register_chunk_with_square_rooms(
        &mut self,
        coord: ChunkCoord,
        doors: Vec<ExtractedDoor>,
        containers: Vec<ExtractedContainer>,
        room_info: ChunkRoomInfo<'_>,
        spawn: WorldPos,
        loot: Option<&LootSeedContext<'_>>,
    ) -> Result<usize, WorldError> {
        // Arbitrary out-of-map requests must not grow the registration set.
        if (doors.is_empty() && containers.is_empty()) || !self.registered_chunks.insert(coord) {
            return Ok(0);
        }
        for door in doors {
            if let Ok(index) = u8::try_from(door.obj_index) {
                let key = DoorKey {
                    square: door.square,
                    north: door.north,
                };
                self.register_door_object(key, index, false, false);
            }
        }
        let origin = SquareCoord {
            x: spawn.x.floor() as i32,
            y: spawn.y.floor() as i32,
            z: spawn.z,
        };
        let mut nearest = None;
        let mut registered_containers = Vec::with_capacity(containers.len());
        for container in containers {
            let (Ok(object), Ok(slot)) = (
                u8::try_from(container.obj_index),
                u8::try_from(container.index),
            ) else {
                continue;
            };
            let square = container.square;
            let key = ContainerKey::object(square, object, slot);
            self.containers
                .insert(key, container.container_type.clone());
            if square.z == origin.z && square.chunk_coord() == origin.chunk_coord() {
                let distance =
                    square.x.abs_diff(origin.x).pow(2) + square.y.abs_diff(origin.y).pow(2);
                if nearest.is_none_or(|best| (distance, key) < best) {
                    nearest = Some((distance, key));
                }
            }
            registered_containers.push((key, container));
        }

        if registered_containers.is_empty() || self.is_loot_chunk_seeded(coord) {
            return Ok(0);
        }

        if let Some(ctx) = loot {
            let mut minted = 0usize;
            for (key, container) in &registered_containers {
                let room_name = match_container_room_exact(
                    container,
                    room_info.square_rooms,
                    room_info.rooms,
                    Some(ctx.tables),
                );
                let seed = container_loot_seed(self.world_seed, container);
                let rolled = ctx.tables.roll_container_loot(
                    room_name,
                    &container.container_type,
                    seed,
                    ctx.max_items_per_container,
                    ctx.factory.catalog(),
                );
                let mut container_minted = 0usize;
                for full_type in rolled {
                    if !ctx.factory.is_mintable(&full_type) {
                        continue;
                    }
                    let cond = ctx.factory.default_condition(&full_type);
                    self.mint_item(full_type, cond, *key)?;
                    minted += 1;
                    container_minted += 1;
                }
                tracing::debug!(
                    ?coord,
                    ?key,
                    room = room_name,
                    container = %container.container_type,
                    minted = container_minted,
                    "seeded container loot"
                );
            }
            // Keep M1 starter Axe + Bandage present in the spawn nightstand alongside rolled loot.
            if coord == origin.chunk_coord()
                && let Some((_, key)) = nearest
            {
                for starter in ["Base.Axe", "Base.Bandage"] {
                    if ctx.factory.is_mintable(starter)
                        && !self
                            .container_items(key)
                            .any(|item| item.full_type == starter)
                    {
                        self.mint_item(starter, ctx.factory.default_condition(starter), key)?;
                        minted += 1;
                    }
                }
            }
            self.mark_loot_chunk_seeded(coord);
            return Ok(minted);
        }

        if self.next_item_id == 1
            && self.items.is_empty()
            && let Some((_, key)) = nearest
        {
            for name in ["Base.Axe", "Base.Bandage"] {
                self.mint_item(name, ItemRecord::DEFAULT_CONDITION, key)?;
            }
            self.mark_loot_chunk_seeded(coord);
            tracing::info!(?key, "seeded starter items");
            return Ok(2);
        }
        Ok(0)
    }

    pub(crate) fn known_container(&self, key: ContainerKey) -> bool {
        // Synthetic and pre-map saves can already contain items in a world container.
        self.containers.contains_key(&key) || self.container_index.contains_key(&key)
    }

    pub(crate) fn occupied_containers(&self) -> impl Iterator<Item = ContainerKey> + '_ {
        self.container_index.keys().copied()
    }

    /// Map registration must not reset a door restored from a snapshot.
    pub fn register_door(&mut self, key: DoorKey, is_open: bool, is_locked: bool) {
        self.register_door_object(key, key.default_index(), is_open, is_locked);
    }

    pub fn register_door_object(
        &mut self,
        key: DoorKey,
        object_index: u8,
        is_open: bool,
        is_locked: bool,
    ) -> bool {
        if SquareCoord::is_valid_z(key.square.z)
            && object_index <= i8::MAX as u8
            && self.door_for_object(key.square, object_index).is_none()
            && let std::collections::btree_map::Entry::Vacant(slot) = self.doors.entry(key)
        {
            slot.insert(DoorState {
                object_index,
                is_open,
                is_locked,
                ..DoorState::default()
            });
            self.changed();
            return true;
        }
        false
    }

    pub(crate) fn door_for_object(&self, square: SquareCoord, index: u8) -> Option<DoorKey> {
        [false, true]
            .into_iter()
            .map(|north| DoorKey { square, north })
            .find(|key| {
                self.door_state(*key)
                    .is_some_and(|door| door.object_index == index)
            })
    }

    pub fn door_state(&self, key: DoorKey) -> Option<&DoorState> {
        self.doors.get(&key)
    }

    pub fn toggle_door(
        &mut self,
        key: DoorKey,
        actor: OnlineId,
    ) -> Result<DoorToggleResult, WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        if !SquareCoord::is_valid_z(key.square.z) {
            return Err(WorldError::InvalidSquare(key.square));
        }
        let mut door = match self.door_state(key) {
            Some(door) => *door,
            None if self
                .door_for_object(key.square, key.default_index())
                .is_some() =>
            {
                return Err(WorldError::InvalidSquare(key.square));
            }
            None => DoorState {
                object_index: key.default_index(),
                ..DoorState::default()
            },
        };
        if door.is_locked {
            return Err(WorldError::DoorLocked(key));
        }
        door.revision = door
            .revision
            .checked_add(1)
            .ok_or(WorldError::CounterExhausted)?;
        door.is_open = !door.is_open;
        door.last_actor = Some(actor);
        self.doors.insert(key, door);
        self.changed();
        let mut notify_players: Vec<_> = self
            .subscribers_for_chunk(key.square.chunk_coord())
            .into_iter()
            .flatten()
            .copied()
            .collect();
        notify_players.sort_unstable();
        Ok(DoorToggleResult {
            key,
            is_open: door.is_open,
            revision: door.revision,
            notify_players,
        })
    }

    pub fn get_item(&self, item_id: ItemId) -> Option<&ItemRecord> {
        self.items.get(&item_id)
    }

    pub(crate) fn items(&self) -> impl ExactSizeIterator<Item = &ItemRecord> {
        self.items.values()
    }

    pub fn items_in_container(&self, container: ContainerKey) -> Vec<&ItemRecord> {
        self.container_items(container).collect()
    }

    pub(crate) fn container_items(
        &self,
        container: ContainerKey,
    ) -> impl Iterator<Item = &ItemRecord> {
        self.container_index
            .get(&container)
            .into_iter()
            .flatten()
            .filter_map(|id| self.get_item(*id))
    }

    pub(crate) fn inventory_owner(&self, key: ContainerKey) -> Option<&str> {
        match key {
            ContainerKey::PlayerInventory(id) => Some(&self.player(id)?.username),
            ContainerKey::OfflinePlayer(slot) => self.profile_names.get(slot).map(String::as_str),
            _ => None,
        }
    }

    fn inventory_mut(&mut self, location: ContainerKey) -> Option<&mut BTreeSet<ItemId>> {
        let owner = match location {
            ContainerKey::PlayerInventory(id) => &self.players.get(&id)?.username,
            ContainerKey::OfflinePlayer(slot) => self.profile_names.get(slot)?,
            _ => return None,
        };
        Some(&mut self.profiles.get_mut(owner)?.inventory_items)
    }

    fn index_item(&mut self, id: ItemId, location: ContainerKey) {
        self.container_index.entry(location).or_default().insert(id);
        if let Some(inventory) = self.inventory_mut(location) {
            inventory.insert(id);
        }
    }

    pub(crate) fn insert_item(&mut self, item: ItemRecord) -> Result<(), WorldError> {
        if item.full_type.trim().is_empty() || item.full_type.len() > u16::MAX as usize {
            return Err(WorldError::InvalidItemType);
        }
        if item.id.0 == 0 || self.items.contains_key(&item.id) {
            return Err(WorldError::InvalidItemId(item.id));
        }
        self.index_item(item.id, item.location);
        self.items.insert(item.id, item);
        Ok(())
    }

    pub fn mint_item(
        &mut self,
        full_type: impl Into<String>,
        condition: u16,
        location: ContainerKey,
    ) -> Result<ItemId, WorldError> {
        location.validate_destination(&self.players)?;
        let id = ItemId(self.next_item_id);
        let next = id.0.checked_add(1).ok_or(WorldError::CounterExhausted)?;
        self.insert_item(ItemRecord {
            id,
            full_type: full_type.into(),
            condition,
            location,
        })?;
        self.next_item_id = next;
        self.changed();
        Ok(id)
    }

    pub fn transfer_item(
        &mut self,
        item_id: ItemId,
        expected_from: ContainerKey,
        to: ContainerKey,
        actor: OnlineId,
    ) -> Result<ItemTransferResult, WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let item = self
            .items
            .get_mut(&item_id)
            .ok_or(WorldError::ItemNotFound(item_id))?;
        let actual = item.location;
        if actual != expected_from {
            return Err(WorldError::ItemLocationMismatch {
                item_id,
                expected: expected_from,
                actual,
            });
        }
        if actual == to {
            return Err(WorldError::SameContainer);
        }
        if matches!(actual, ContainerKey::OfflinePlayer(_))
            || matches!(actual, ContainerKey::PlayerInventory(id) if id != actor)
        {
            return Err(WorldError::InventoryUnavailable);
        }
        to.validate_destination(&self.players)?;
        if self.world_revision == u64::MAX {
            return Err(WorldError::CounterExhausted);
        }

        // The exclusive world borrow covers the location check and both index updates.
        let ids = self
            .container_index
            .get_mut(&actual)
            .ok_or(WorldError::ItemNotFound(item_id))?;
        if !ids.remove(&item_id) {
            return Err(WorldError::ItemNotFound(item_id));
        }
        if ids.is_empty() {
            self.container_index.remove(&actual);
        }
        item.location = to;
        if let Some(inventory) = self.inventory_mut(actual) {
            inventory.remove(&item_id);
        }
        self.index_item(item_id, to);
        self.changed();
        Ok(ItemTransferResult {
            item_id,
            from: actual,
            to,
            world_revision: self.world_revision,
        })
    }

    #[cfg(test)]
    pub fn assert_invariants(&self) {
        let mut seen = BTreeSet::new();
        for (&key, ids) in &self.container_index {
            assert!(!ids.is_empty());
            for &id in ids {
                assert!(seen.insert(id));
                assert_eq!(self.items[&id].id, id);
                assert_eq!(self.items[&id].location, key);
                assert!(id.0 > 0 && id.0 < self.next_item_id);
            }
            if matches!(
                key,
                ContainerKey::PlayerInventory(_) | ContainerKey::OfflinePlayer(_)
            ) {
                let owner = self.inventory_owner(key).unwrap();
                assert_eq!(&self.profiles[owner].inventory_items, ids);
            }
        }
        assert_eq!(seen.len(), self.items().len());
        for (name, profile) in &self.profiles {
            assert_eq!(name, &profile.username);
            for id in &profile.inventory_items {
                assert_eq!(
                    self.inventory_owner(self.items[id].location),
                    Some(name.as_str())
                );
            }
        }
    }
}

fn container_loot_seed(world_seed: u64, container: &ExtractedContainer) -> u64 {
    let mut x = world_seed
        ^ (u64::from(container.square.x as u32) << 32)
        ^ u64::from(container.square.y as u32);
    x = x.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(
        (u64::from(container.square.z as u8) << 32)
            | (u64::from(container.obj_index) << 16)
            | u64::from(container.index),
    );
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}
