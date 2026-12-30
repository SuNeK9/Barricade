use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use barricade_core::{ChannelId, ChunkCoord, OnlineId, PeerId, Reliability, SquareCoord, WorldPos};
use barricade_formats::{ItemCatalog, LootTables};
use barricade_protocol::packets::*;
use barricade_protocol::{GamePacketFrame, ProtocolError, TARGET_BUILD, WireEnvelope, packet_id};
use barricade_raknet::OutboundPacket;
use tracing::{debug, info, warn};

use crate::ServerError;
use crate::chunks::ChunkProvider;
use crate::config::ServerConfig;
use crate::engine::ServerCommand;
use crate::item_factory::ItemFactory;
use crate::session::{LoadingStage, PeerSession, SessionManager, SessionState};
use crate::storage::StorageError;
use crate::world::{
    ChunkInterest, ChunkRoomInfo, ContainerKey, DEFAULT_MAX_LOOT_PER_CONTAINER, DoorKey, DoorState,
    ItemId, ItemRecord, LootSeedContext, ObjectKey, WorldState,
};

const MAX_PENDING_TRANSACTIONS_PER_PEER: usize = 16;
const MAX_PENDING_ACTIONS_PER_PEER: usize = 8;
const INTERACTION_REACH_SQUARES: f64 = 12.0;
const CHAT_SAY_RANGE: f64 = 30.0;
const CHAT_SHOUT_RANGE: f64 = 60.0;
const CHAT_RATE_WINDOW: Duration = Duration::from_secs(2);
const CHAT_RATE_MAX_MESSAGES: u8 = 5;

const CHAT_ID_GENERAL: i32 = 0;
const CHAT_ID_SAY: i32 = 1;
const CHAT_ID_SHOUT: i32 = 2;
const CHAT_ID_RADIO: i32 = 3;
const FIRST_PM_CHAT_ID: i32 = 100;

struct PendingTransfer {
    peer: PeerId,
    online_id: OnlineId,
    session_generation: u64,
    transaction_id: u8,
    item_id: ItemId,
    from: ContainerKey,
    to: ContainerKey,
    transfer: ItemTransfer,
    duration_ms: i64,
    due_at: Instant,
}

enum ScheduledActionKind {
    OpenCloseWindow {
        key: ObjectKey,
    },
    ToggleStove {
        key: ObjectKey,
    },
    ToggleLight {
        key: ObjectKey,
    },
    EquipWeapon {
        item_id: ItemId,
        primary: bool,
        two_hands: bool,
    },
    Unequip {
        item_id: ItemId,
    },
    WearClothing {
        item_id: ItemId,
        body_location: String,
    },
    EatFood {
        item_id: ItemId,
        percentage: f64,
    },
}

struct PendingTimedAction {
    peer: PeerId,
    online_id: OnlineId,
    session_generation: u64,
    transaction_id: u8,
    reserved_item: Option<ItemId>,
    kind: ScheduledActionKind,
    due_at: Instant,
}

struct PmChatRoom {
    chat_id: i32,
    peer_a: PeerId,
    peer_b: PeerId,
}

pub(crate) struct ProtocolHandler {
    pub(crate) chunks: Box<dyn ChunkProvider>,
    pub(crate) loot_tables_override: Option<LootTables>,
    spawn: WorldPos,
    started: Instant,
    bootstrap: Vec<GamePacketFrame>,
    items: ItemFactory,
    pending_transactions: Vec<PendingTransfer>,
    pending_actions: Vec<PendingTimedAction>,
    reserved_items: HashSet<ItemId>,
    pm_chats: HashMap<i32, PmChatRoom>,
    next_pm_chat_id: i32,
}

pub(crate) enum DispatchError {
    Invalid(ProtocolError),
    Denied(&'static str),
}

impl From<ProtocolError> for DispatchError {
    fn from(error: ProtocolError) -> Self {
        Self::Invalid(error)
    }
}

impl ProtocolHandler {
    pub fn new(
        config: &ServerConfig,
        chunks: Box<dyn ChunkProvider>,
        spawn: WorldPos,
        world: &mut WorldState,
    ) -> Result<Self, ServerError> {
        let catalog = if let Some(root) = &config.game_dir {
            let report = ItemCatalog::load_dir(&root.join("media/scripts"))?;
            info!(
                files = report.files_scanned,
                items = report.catalog.len(),
                warnings = report.warnings.len(),
                "loaded item catalog"
            );
            report.catalog
        } else {
            ItemFactory::fallback_catalog()?
        };
        let ordered_base: Vec<String> = catalog
            .stock_42_23_order()
            .into_iter()
            .filter(|ft| catalog.get(ft).is_some_and(|def| def.module == "Base"))
            .map(str::to_owned)
            .collect();
        if ordered_base.is_empty() {
            return Err(crate::config::ConfigError::Invalid(
                "no Base items found under game_dir/media/scripts",
            )
            .into());
        }
        world
            .reconcile_world_dictionary(ordered_base.iter().map(String::as_str))
            .map_err(StorageError::from)?;
        let items = ItemFactory::from_catalog_and_world_dict(
            catalog,
            world.world_dict(),
            world.next_dict_info_id(),
        )?;
        let details = connection_details_with_dictionary(
            config.max_players,
            items.next_dict_info_id(),
            items.wire_dict_entries()?,
        )?;
        let mut bootstrap = ServerBootstrapChunk::vanilla()
            .filter(|region| config.game_dir.is_none() || region.index == 1)
            .map(|mut region| {
                if config.game_dir.is_some() {
                    region.points[0].1[0] = [
                        spawn.x.floor().into(),
                        spawn.y.floor().into(),
                        spawn.z.into(),
                    ];
                }
                region
            })
            .map(|region| region.encode())
            .collect::<Result<Vec<_>, _>>()?;
        for part in WorldDataChunk::split(DataSection::ConnectionDetails, details)? {
            bootstrap.push(part.encode()?);
        }
        bootstrap.push(
            GameTimePacket {
                fast_forward: false,
                time_of_day: 9.0,
                nights_survived: 0,
            }
            .encode()?,
        );
        Ok(Self {
            chunks,
            loot_tables_override: None,
            spawn,
            started: Instant::now(),
            bootstrap,
            items,
            pending_transactions: Vec::new(),
            pending_actions: Vec::new(),
            reserved_items: HashSet::new(),
            pm_chats: HashMap::new(),
            next_pm_chat_id: FIRST_PM_CHAT_ID,
        })
    }

    fn loot_tables(&self) -> Option<&LootTables> {
        self.loot_tables_override
            .as_ref()
            .or_else(|| self.chunks.loot_tables())
    }

    fn registry_id(&self, item: &str) -> Option<i16> {
        self.items.registry_id(item)
    }

    /// Cancels all pending transactions and timed actions owned by `peer`, releases every held
    /// item reservation, and notifies remaining Whisper PM partners with `0x010F PlayerLeaveChat`.
    pub(crate) fn on_peer_disconnected(
        &mut self,
        peer: PeerId,
        _online_id: OnlineId,
        sessions: &SessionManager,
    ) -> Vec<ServerCommand> {
        let mut i = 0;
        while i < self.pending_transactions.len() {
            if self.pending_transactions[i].peer == peer {
                let removed = self.pending_transactions.swap_remove(i);
                self.reserved_items.remove(&removed.item_id);
            } else {
                i += 1;
            }
        }
        let mut j = 0;
        while j < self.pending_actions.len() {
            if self.pending_actions[j].peer == peer {
                let removed = self.pending_actions.swap_remove(j);
                if let Some(id) = removed.reserved_item {
                    self.reserved_items.remove(&id);
                }
            } else {
                j += 1;
            }
        }

        let mut out = Vec::new();
        let mut closed_ids = Vec::new();
        for (&chat_id, room) in &self.pm_chats {
            if room.peer_a == peer || room.peer_b == peer {
                let partner = if room.peer_a == peer {
                    room.peer_b
                } else {
                    room.peer_a
                };
                if sessions
                    .get(partner)
                    .is_some_and(|s| s.state == SessionState::InWorld)
                    && let Ok(frame) = (PlayerLeaveChatPacket {
                        chat_id,
                        chat_type: CHAT_TYPE_WHISPER,
                    })
                    .encode()
                {
                    out.push(game(partner, frame));
                }
                closed_ids.push(chat_id);
            }
        }
        for chat_id in closed_ids {
            self.pm_chats.remove(&chat_id);
        }
        out
    }

    /// Commits every due `0x0078` item transfer and `0x007A` timed action on each server tick.
    pub(crate) fn poll_pending(
        &mut self,
        now: Instant,
        sessions: &mut SessionManager,
        world: &mut WorldState,
    ) -> Vec<ServerCommand> {
        let mut out = Vec::new();

        // 1. Commit due ItemTransactions (`0x0078`).
        let mut due_tx = Vec::new();
        let mut i = 0;
        while i < self.pending_transactions.len() {
            if self.pending_transactions[i].due_at <= now {
                due_tx.push(self.pending_transactions.remove(i));
            } else {
                i += 1;
            }
        }
        for pending in due_tx {
            self.reserved_items.remove(&pending.item_id);
            if let Err(err) = self.commit_transfer(pending, sessions, world, &mut out) {
                debug!(?err, "failed committing timed item transaction");
            }
        }

        // 2. Commit due NetTimedActions (`0x007A`).
        let mut due_actions = Vec::new();
        let mut j = 0;
        while j < self.pending_actions.len() {
            if self.pending_actions[j].due_at <= now {
                due_actions.push(self.pending_actions.remove(j));
            } else {
                j += 1;
            }
        }
        for action in due_actions {
            if let Some(id) = action.reserved_item {
                self.reserved_items.remove(&id);
            }
            if let Err(err) = self.commit_timed_action(action, sessions, world, &mut out) {
                debug!(?err, "failed committing timed action");
            }
        }

        out
    }

    fn commit_transfer(
        &self,
        pending: PendingTransfer,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let active = sessions.get(pending.peer).is_some_and(|s| {
            s.state == SessionState::InWorld
                && s.online_id == pending.online_id
                && s.session_generation == pending.session_generation
        });
        if !active {
            return Ok(());
        }
        let reject = |out: &mut Vec<ServerCommand>| -> Result<(), ProtocolError> {
            out.push(game(
                pending.peer,
                ItemTransactionPacket::Reject {
                    transaction_id: pending.transaction_id,
                }
                .encode()?,
            ));
            Ok(())
        };

        if !can_access(world, pending.online_id, pending.from)
            || !can_access(world, pending.online_id, pending.to)
            || (matches!(pending.to, ContainerKey::WorldContainer { .. })
                && !world.known_container(pending.to))
        {
            return reject(out);
        }

        let Some(record) = world.get_item(pending.item_id) else {
            return reject(out);
        };
        let Some(wire_item) = self.wire_item(record)? else {
            return reject(out);
        };
        let Some(raw_blob) = self.items.encode_wire_item_blob(record)? else {
            return reject(out);
        };
        let prev_ground = world.ground_object(pending.item_id);

        if let Err(error) =
            world.transfer_item(pending.item_id, pending.from, pending.to, pending.online_id)
        {
            debug!(%error, "item transfer rejected at commit");
            return reject(out);
        }

        // Detach from hands/worn if the item left the actor's inventory.
        if matches!(pending.from, ContainerKey::PlayerInventory(_))
            && let Some(actor_sess) = sessions.get_mut(pending.peer)
        {
            if actor_sess.primary_hand == Some(pending.item_id) {
                actor_sess.primary_hand = None;
            }
            if actor_sess.secondary_hand == Some(pending.item_id) {
                actor_sess.secondary_hand = None;
            }
            actor_sess
                .worn_items
                .retain(|_, (id, _)| *id != pending.item_id);
        }

        let wire_item_id = pending.item_id.0 as i32;
        let to_ground = matches!(pending.to, ContainerKey::GroundSquare(_));
        let from_ground = matches!(pending.from, ContainerKey::GroundSquare(_));

        if to_ground {
            // Source removal (`0x007E`) for inventory/container, or `0x0084` if ground-to-ground.
            if from_ground {
                if let Some(prev) = prev_ground {
                    let rem = RemoveItemFromSquarePacket {
                        square: prev.square,
                        object_index: prev.object_index as i16,
                    }
                    .encode()?;
                    for session in sessions.in_world() {
                        if can_access(world, session.online_id, pending.from) {
                            out.push(game(session.peer_id, rem.clone()));
                        }
                    }
                }
            } else {
                let remove = RemoveInventoryItemFromContainerPacket {
                    container: pending.transfer.source.clone(),
                    item_ids: vec![wire_item_id],
                }
                .encode()?;
                for session in sessions.in_world() {
                    if can_access(world, session.online_id, pending.from)
                        || can_access(world, session.online_id, pending.to)
                    {
                        out.push(game(session.peer_id, remove.clone()));
                    }
                }
            }
            // Emit real 3D ground WorldItem (`0x0081 AddItemToMap`) to all chunk subscribers!
            if let Some(meta) = world.ground_object(pending.item_id) {
                let map_add = AddItemToMapPacket::ground_item(
                    meta.square,
                    meta.object_index,
                    raw_blob,
                    meta.xoff,
                    meta.yoff,
                    meta.zoff,
                )
                .encode()?;
                for session in sessions.in_world() {
                    if can_access(world, session.online_id, pending.to) {
                        out.push(game(session.peer_id, map_add.clone()));
                    }
                }
            }
        } else if from_ground {
            // Emit `0x0084 RemoveItemFromSquare` to all chunk subscribers + `0x007D` to destination!
            if let Some(prev) = prev_ground {
                let rem = RemoveItemFromSquarePacket {
                    square: prev.square,
                    object_index: prev.object_index as i16,
                }
                .encode()?;
                for session in sessions.in_world() {
                    if can_access(world, session.online_id, pending.from) {
                        out.push(game(session.peer_id, rem.clone()));
                    }
                }
            }
            let add = AddInventoryItemToContainerPacket {
                container: Some(pending.transfer.destination.clone()),
                items: vec![wire_item],
            }
            .encode()?;
            for session in sessions.in_world() {
                if can_access(world, session.online_id, pending.to) {
                    out.push(game(session.peer_id, add.clone()));
                }
            }
        } else {
            let remove = RemoveInventoryItemFromContainerPacket {
                container: pending.transfer.source.clone(),
                item_ids: vec![wire_item_id],
            }
            .encode()?;
            let add = AddInventoryItemToContainerPacket {
                container: Some(pending.transfer.destination.clone()),
                items: vec![wire_item],
            }
            .encode()?;
            for session in sessions.in_world() {
                if can_access(world, session.online_id, pending.from)
                    || can_access(world, session.online_id, pending.to)
                {
                    out.push(game(session.peer_id, remove.clone()));
                    out.push(game(session.peer_id, add.clone()));
                }
            }
        }

        let done = ItemTransactionPacket::Done {
            transfer: pending.transfer,
            duration_ms: pending.duration_ms,
        }
        .encode()?;
        out.push(game(pending.peer, done));
        Ok(())
    }

    fn commit_timed_action(
        &self,
        action: PendingTimedAction,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        let active = sessions.get(action.peer).is_some_and(|s| {
            s.state == SessionState::InWorld
                && s.online_id == action.online_id
                && s.session_generation == action.session_generation
        });
        if !active {
            return Ok(());
        }
        let send_reject = |out: &mut Vec<ServerCommand>| -> Result<(), ProtocolError> {
            out.push(game(
                action.peer,
                NetTimedActionPacket {
                    transaction_id: action.transaction_id,
                    player_ref: action.online_id.0,
                    action: TimedAction::Reject,
                }
                .encode()?,
            ));
            Ok(())
        };
        let send_done = |out: &mut Vec<ServerCommand>| -> Result<(), ProtocolError> {
            out.push(game(
                action.peer,
                NetTimedActionPacket {
                    transaction_id: action.transaction_id,
                    player_ref: action.online_id.0,
                    action: TimedAction::Done,
                }
                .encode()?,
            ));
            Ok(())
        };

        match action.kind {
            ScheduledActionKind::OpenCloseWindow { key } => {
                let Ok((win, notify)) = world.toggle_window(key, action.online_id) else {
                    return send_reject(out);
                };
                let sync = SyncIsoObject::Window {
                    square: key.square,
                    object_index: i16::from(key.object_index),
                    open: win.is_open,
                    destroyed: win.destroyed,
                    locked: win.is_locked,
                    perma_locked: win.perma_locked,
                    glass_removed: win.glass_removed,
                    health: win.health,
                }
                .encode()?;
                for s in sessions.in_world() {
                    if notify.binary_search(&s.online_id).is_ok() {
                        out.push(game(s.peer_id, sync.clone()));
                    }
                }
                send_done(out)
            }
            ScheduledActionKind::ToggleStove { key } => {
                let Ok((stove, notify)) = world.toggle_stove(key, action.online_id) else {
                    return send_reject(out);
                };
                let sync = SyncIsoObject::Stove {
                    square: key.square,
                    object_index: i16::from(key.object_index),
                    activated: stove.activated,
                    seconds_timer: stove.seconds_timer,
                    max_temperature: stove.max_temperature,
                }
                .encode()?;
                for s in sessions.in_world() {
                    if notify.binary_search(&s.online_id).is_ok() {
                        out.push(game(s.peer_id, sync.clone()));
                    }
                }
                send_done(out)
            }
            ScheduledActionKind::ToggleLight { key } => {
                let Ok((ls, notify)) = world.toggle_light_switch(key, action.online_id) else {
                    return send_reject(out);
                };
                let sync = SyncIsoObject::LightSwitch {
                    square: key.square,
                    object_index: i16::from(key.object_index),
                    activated: ls.activated,
                }
                .encode()?;
                for s in sessions.in_world() {
                    if notify.binary_search(&s.online_id).is_ok() {
                        out.push(game(s.peer_id, sync.clone()));
                    }
                }
                send_done(out)
            }
            ScheduledActionKind::EquipWeapon {
                item_id,
                primary,
                two_hands,
            } => {
                let owner_inv = ContainerKey::PlayerInventory(action.online_id);
                if world
                    .get_item(item_id)
                    .is_none_or(|r| r.location != owner_inv)
                {
                    return send_reject(out);
                }
                let (new_primary, new_secondary) = {
                    let Some(sess) = sessions.get_mut(action.peer) else {
                        return Ok(());
                    };
                    if two_hands {
                        sess.primary_hand = Some(item_id);
                        sess.secondary_hand = Some(item_id);
                    } else if primary {
                        if sess.secondary_hand == Some(item_id) {
                            sess.secondary_hand = None;
                        }
                        sess.primary_hand = Some(item_id);
                    } else {
                        if sess.primary_hand == Some(item_id) {
                            sess.primary_hand = None;
                        }
                        sess.secondary_hand = Some(item_id);
                    }
                    (sess.primary_hand, sess.secondary_hand)
                };
                let equip_frame = self
                    .build_equip_sync(action.online_id, new_primary, new_secondary, world)?
                    .encode()?;
                for s in sessions.in_world() {
                    out.push(game(s.peer_id, equip_frame.clone()));
                }
                send_done(out)
            }
            ScheduledActionKind::Unequip { item_id } => {
                let (hands_changed, clothing_changed, primary, secondary, clothing_pkt) = {
                    let Some(sess) = sessions.get_mut(action.peer) else {
                        return Ok(());
                    };
                    let mut hc = false;
                    if sess.primary_hand == Some(item_id) {
                        sess.primary_hand = None;
                        hc = true;
                    }
                    if sess.secondary_hand == Some(item_id) {
                        sess.secondary_hand = None;
                        hc = true;
                    }
                    let before_worn = sess.worn_items.len();
                    sess.worn_items.retain(|_, (id, _)| *id != item_id);
                    let cc = sess.worn_items.len() != before_worn;
                    let cp = cc.then(|| build_sync_clothing_packet(sess));
                    (hc, cc, sess.primary_hand, sess.secondary_hand, cp)
                };
                if hands_changed {
                    let eq = self
                        .build_equip_sync(action.online_id, primary, secondary, world)?
                        .encode()?;
                    for s in sessions.in_world() {
                        out.push(game(s.peer_id, eq.clone()));
                    }
                }
                if clothing_changed && let Some(pkt) = clothing_pkt {
                    let cf = pkt.encode()?;
                    for s in sessions.in_world() {
                        out.push(game(s.peer_id, cf.clone()));
                    }
                }
                send_done(out)
            }
            ScheduledActionKind::WearClothing {
                item_id,
                body_location,
            } => {
                let owner_inv = ContainerKey::PlayerInventory(action.online_id);
                let Some(record) = world.get_item(item_id) else {
                    return send_reject(out);
                };
                if record.location != owner_inv {
                    return send_reject(out);
                }
                let full_type = record.full_type.clone();
                let clothing_pkt = {
                    let Some(sess) = sessions.get_mut(action.peer) else {
                        return Ok(());
                    };
                    sess.worn_items.insert(body_location, (item_id, full_type));
                    build_sync_clothing_packet(sess)
                };
                let cf = clothing_pkt.encode()?;
                for s in sessions.in_world() {
                    out.push(game(s.peer_id, cf.clone()));
                }
                send_done(out)
            }
            ScheduledActionKind::EatFood {
                item_id,
                percentage,
            } => {
                let owner_inv = ContainerKey::PlayerInventory(action.online_id);
                let Some(record) = world.get_item(item_id) else {
                    return send_reject(out);
                };
                if record.location != owner_inv {
                    return send_reject(out);
                }
                let full_type = record.full_type.clone();
                let condition = i32::from(record.condition);
                let Some(stats) = self.items.typed_stats(&full_type) else {
                    return send_reject(out);
                };

                let prev_frac = world.food_fraction(item_id);
                let pct = (percentage as f32).clamp(0.01, 1.0);
                let new_frac = (prev_frac - pct).max(0.0);
                let eaten_frac = (prev_frac - new_frac).max(0.0);

                // Update player hunger/thirst/nutrition on session and send 0x00A8 PlayerStats.
                let player_stats_frame = {
                    let Some(sess) = sessions.get_mut(action.peer) else {
                        return Ok(());
                    };
                    let hunger_delta = (stats.hunger_change / 100.0) * eaten_frac;
                    sess.hunger = (sess.hunger + hunger_delta).clamp(0.0, 1.0);
                    if hunger_delta < 0.0 && sess.hunger <= 0.15 {
                        // Vanilla Build 42 drives the "Well Fed" moodle via BodyDamage.HealthFromFoodTimer.
                        let fullness_bonus = (-hunger_delta * 12_000.0).max(600.0);
                        sess.health_from_food_timer =
                            (sess.health_from_food_timer + fullness_bonus).clamp(0.0, 4_800.0);
                    }
                    sess.thirst =
                        (sess.thirst + (stats.thirst_change / 100.0) * eaten_frac).clamp(0.0, 1.0);
                    sess.calories =
                        (sess.calories + stats.calories * eaten_frac).clamp(-2200.0, 3700.0);
                    sess.proteins = (sess.proteins + stats.proteins * eaten_frac).max(0.0);
                    sess.lipids = (sess.lipids + stats.lipids * eaten_frac).max(0.0);
                    sess.carbohydrates =
                        (sess.carbohydrates + stats.carbohydrates * eaten_frac).max(0.0);
                    sess.unhappiness =
                        (sess.unhappiness + stats.unhappy_change * eaten_frac).clamp(0.0, 100.0);
                    sess.boredom =
                        (sess.boredom + stats.boredom_change * eaten_frac).clamp(0.0, 100.0);
                    sess.player_stats_packet().encode()?
                };

                let owner_cid = ContainerId::PlayerInventory(action.online_id.0);
                let wire_item_id = item_id.0 as i32;
                if new_frac <= 0.01 {
                    if world
                        .delete_item(item_id, owner_inv, action.online_id)
                        .is_err()
                    {
                        return send_reject(out);
                    }
                    let del = SyncItemDeletePacket {
                        container: owner_cid,
                        item_ids: vec![wire_item_id],
                    }
                    .encode()?;
                    out.push(game(action.peer, del));
                } else {
                    world.set_food_fraction(item_id, new_frac);
                    let display_name = self.items.display_name(&full_type);
                    let item_stats = ItemStatsPacket {
                        container: owner_cid,
                        item_id: wire_item_id,
                        condition,
                        uses: 1,
                        used_delta: new_frac,
                        heat: 1.0,
                        food: Some(FoodItemStats {
                            hung_change: Some((stats.hunger_change / 100.0) * new_frac),
                            nutrition: Some([
                                stats.calories * new_frac,
                                stats.proteins * new_frac,
                                stats.lipids * new_frac,
                                stats.carbohydrates * new_frac,
                            ]),
                            thirst_change: (stats.thirst_change != 0.0)
                                .then_some((stats.thirst_change / 100.0) * new_frac),
                            unhappy_change: (stats.unhappy_change != 0.0)
                                .then_some(stats.unhappy_change * new_frac),
                            boredom_change: (stats.boredom_change != 0.0)
                                .then_some(stats.boredom_change * new_frac),
                            poison_power: stats.poison_power.clamp(0, i32::from(i8::MAX)) as i8,
                            base_hunger: Some(stats.hunger_change / 100.0),
                            display_name,
                            actual_weight_unmodded: (stats.weight * new_frac).max(0.01),
                        }),
                        wet_cooldown: None,
                    }
                    .encode()?;
                    out.push(game(action.peer, item_stats));
                }

                out.push(game(action.peer, player_stats_frame));
                send_done(out)
            }
        }
    }

    fn build_equip_sync(
        &self,
        online_id: OnlineId,
        primary_id: Option<ItemId>,
        secondary_id: Option<ItemId>,
        world: &WorldState,
    ) -> Result<EquipSync, ProtocolError> {
        let primary = match primary_id {
            Some(id) => match world
                .get_item(id)
                .and_then(|rec| self.items.encode_wire_item_blob(rec).ok().flatten())
            {
                Some(item_blob) => HandStatus::item(item_blob),
                None => HandStatus::Empty,
            },
            None => HandStatus::Empty,
        };
        let secondary = match (primary_id, secondary_id) {
            (Some(p), Some(s)) if p == s && !matches!(primary, HandStatus::Empty) => {
                HandStatus::SameAsPrimary
            }
            (_, Some(id)) => match world
                .get_item(id)
                .and_then(|rec| self.items.encode_wire_item_blob(rec).ok().flatten())
            {
                Some(item_blob) => HandStatus::item(item_blob),
                None => HandStatus::Empty,
            },
            (_, None) => HandStatus::Empty,
        };
        Ok(EquipSync {
            online_id,
            primary,
            secondary,
        })
    }

    pub fn dispatch(
        &mut self,
        sessions: &mut SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        envelope: WireEnvelope,
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        use packet_id::*;
        let invalid = || ProtocolError::InvalidField("login sequence");
        let session = sessions.get_mut(peer).ok_or_else(invalid)?;
        let frame = match envelope {
            WireEnvelope::Game(frame) => frame,
            WireEnvelope::ZNetControl {
                id: ZNET_CLIENT_HELLO,
                payload,
            } if session.state == SessionState::Handshaking => {
                ZNetClientHello::decode(&payload)?;
                session.state = SessionState::Authenticating;
                return Ok(vec![send(peer, ZNetServerConfig::default().encode()?)]);
            }
            WireEnvelope::ZNetControl { .. } => return Err(invalid().into()),
        };
        let body = &frame.payload;
        let online_id = session.online_id;
        let reply = match frame.id {
            LOGIN => {
                // Stock clients with voiceEnable=false omit the RakVoice 0x2c handshake.
                if !matches!(
                    session.state,
                    SessionState::Handshaking | SessionState::Authenticating
                ) {
                    return Err(invalid().into());
                }
                let login = LoginRequest::decode(body)?;
                if login.client_version != TARGET_BUILD.to_string() {
                    warn!(
                        peer_id = peer.0, expected = %TARGET_BUILD, received = ?login.client_version,
                        "client build mismatch"
                    );
                    return Err(DispatchError::Denied("unsupported client build"));
                }
                if login.auth_type != 1 {
                    return Err(DispatchError::Denied("unsupported auth type"));
                }
                let name = login.username;
                if name.is_empty()
                    || !name
                        .chars()
                        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
                {
                    return Err(DispatchError::Denied("invalid username"));
                }
                if sessions.iter().any(|s| {
                    s.username
                        .as_ref()
                        .is_some_and(|used| used.eq_ignore_ascii_case(&name))
                }) {
                    return Err(DispatchError::Denied("username already connected"));
                }
                let session = sessions.get_mut(peer).ok_or_else(invalid)?;
                session.username = Some(name);
                session.state = SessionState::LoadingWorld;
                info!(
                    peer_id = peer.0, build = %TARGET_BUILD,
                    "login accepted; sending spawn regions and connection details"
                );
                return Ok(self
                    .bootstrap
                    .iter()
                    .cloned()
                    .map(|frame| send(peer, WireEnvelope::Game(frame)))
                    .collect());
            }
            LOAD_PLAYER_PROFILE => {
                if session.loading != LoadingStage::Profile
                    || LoginStage04::decode(body)? != LoginStage04::Request
                {
                    return Err(invalid().into());
                }
                session.loading = LoadingStage::Queue;
                info!(
                    peer_id = peer.0,
                    "LoadPlayerProfile: no saved character in slot zero"
                );
                LoginStage04::Missing.encode()?
            }
            LOGIN_QUEUE_REQUEST => {
                if session.loading != LoadingStage::Queue
                    || LoginStage02::decode(body)? != LoginStage02::Request
                {
                    return Err(invalid().into());
                }
                session.loading = LoadingStage::Request(1);
                LoginStage02::ConnectionImmediate.encode()?
            }
            REQUEST_DATA => match WorldDataRequest::decode(body)? {
                WorldDataRequest::Ack(section) => {
                    debug!(peer_id = peer.0, ?section, "RequestData acknowledged");
                    return Ok(Vec::new());
                }
                WorldDataRequest::Request(section) => {
                    if session.loading != LoadingStage::Request(section as u8) {
                        return Err(invalid().into());
                    }
                    let parts = WorldDataChunk::split(section, initial_resource(section)?)?;
                    let mut replies = Vec::with_capacity(parts.len());
                    for part in parts {
                        replies.push(send(peer, WireEnvelope::Game(part.encode()?)));
                    }
                    session.loading = if section == DataSection::PlayerVisited {
                        LoadingStage::PreSpawn
                    } else {
                        LoadingStage::Request(section as u8 + 1)
                    };
                    debug!(peer_id = peer.0, ?section, "sent requested data");
                    return Ok(replies);
                }
            },
            ISO_REGION_CLIENT_REQUEST_FULL_UPDATE => {
                IsoRegionClientRequestFullUpdate::decode(body)?;
                let pos = session.spawn_pos(world, self.spawn);
                let square = SquareCoord {
                    x: pos.x.floor() as i32,
                    y: pos.y.floor() as i32,
                    z: pos.z,
                };
                let timestamp = self.server_ns()?;
                return Ok(vec![
                    game(
                        peer,
                        IsoRegionServerPacket::minimal(timestamp, square.chunk_coord()).encode()?,
                    ),
                    game(
                        peer,
                        GlobalObjectsPacket::initial("farming", square).encode()?,
                    ),
                ]);
            }
            GLOBAL_OBJECTS => {
                if !matches!(
                    GlobalObjectsPacket::decode(body)?,
                    GlobalObjectsPacket::Command { slot: Some(0), .. }
                ) {
                    return Err(ProtocolError::InvalidField("global object command").into());
                }
                return Ok(Vec::new());
            }
            REQUEST_ZIP_LIST => {
                if session.loading != LoadingStage::PreSpawn {
                    return Err(invalid().into());
                }
                let requests = RequestZipList::decode(body)?.entries;
                let mut out = Vec::new();
                let loot_ctx = self.loot_tables().map(|tables| LootSeedContext {
                    tables,
                    factory: &self.items,
                    max_items_per_container: DEFAULT_MAX_LOOT_PER_CONTAINER,
                });
                let (mut doors, mut containers, mut minted) = (0, 0, 0);
                for entry in &requests {
                    let Some(loaded) = self.chunks.load_chunk(entry.coord) else {
                        return Err(DispatchError::Denied("missing terrain"));
                    };
                    let parts = SentChunk::split(entry.req_id, loaded.wire_bytes)?;
                    if out.len() + parts.len() > 4096 {
                        return Err(DispatchError::Denied("terrain transfer too large"));
                    }
                    for part in parts {
                        out.push(game(peer, part.encode()?));
                    }
                    doors += loaded.doors.len();
                    containers += loaded.containers.len();
                    world.register_chunk_interactables(
                        loaded.windows,
                        loaded.stoves,
                        loaded.light_switches,
                        loaded.square_object_counts,
                    );
                    minted += world
                        .register_chunk_with_square_rooms(
                            entry.coord,
                            loaded.doors,
                            loaded.containers,
                            ChunkRoomInfo {
                                rooms: &loaded.rooms,
                                square_rooms: &loaded.square_rooms,
                            },
                            self.spawn,
                            loot_ctx.as_ref(),
                        )
                        .map_err(|_| DispatchError::Denied("invalid map features"))?;
                }
                debug!(
                    peer_id = peer.0,
                    chunks = requests.len(),
                    doors,
                    containers,
                    minted,
                    parts = out.len(),
                    "SentChunk"
                );
                if let Some(player) = world.player(online_id) {
                    let requested = requests.iter().map(|entry| entry.coord).collect();
                    self.sync_chunks(
                        &mut out,
                        peer,
                        world,
                        &player.loaded_chunks,
                        Some(&requested),
                    )?;
                }
                return Ok(out);
            }
            CANCEL_ZIP_LIST => {
                let mut reader = frame.reader();
                let count = reader.read_u32_be()? as usize;
                if !(1..=169).contains(&count) || reader.remaining() != count * 4 {
                    return Err(ProtocolError::InvalidField("cancel zip request count").into());
                }
                return Ok(Vec::new());
            }
            CREATE_PLAYER => {
                if session.loading != LoadingStage::PreSpawn
                    || session.appearance.is_some()
                    || session.state != SessionState::LoadingWorld
                {
                    return Err(invalid().into());
                }
                let request = CreatePlayerRequest::decode(body)?;
                if request.slot != 0 {
                    return Err(invalid().into());
                }
                let pos = session.spawn_pos(world, self.spawn);
                let mut player = CreatePlayerResponse::from_request(
                    &request,
                    i32::from(online_id.0) + 1,
                    pos,
                    session.username.as_deref().ok_or_else(invalid)?,
                    |name| self.registry_id(name),
                )?;
                for (item, (slot, _)) in player.inventory.iter_mut().zip(&mut player.worn) {
                    let (location, model) = self
                        .items
                        .worn_metadata(item.registry_id)
                        .ok_or_else(invalid)?;
                    *slot = location.ok_or(ProtocolError::InvalidField("item is not wearable"))?;
                    if let (Some(model), SpawnItemKind::Clothing { visual, .. }) =
                        (model, &mut item.kind)
                    {
                        visual.clothing_item = model;
                    }
                }
                let result = vec![
                    game(peer, player.encode()?),
                    game(peer, ServerMapPacket::initial(player.slot, pos).encode()?),
                    game(peer, MetaDataPacket.encode()?),
                    game(peer, ClimateManagerPacket::default().encode()?),
                ];
                info!(
                    peer_id = peer.0,
                    ?pos,
                    worn = player.worn.len(),
                    "CreatePlayer"
                );
                debug!(peer_id = peer.0, slots = ?player.worn, "starting inventory");
                session.appearance = Some(player);
                return Ok(result);
            }
            PLAYER_CONNECT => {
                let connect = PlayerConnectRequest::decode(body)?;
                let player = session.appearance.as_ref().ok_or_else(invalid)?;
                if session.state != SessionState::LoadingWorld
                    || connect.slot != player.slot
                    || connect.chunk_grid_width != 13
                {
                    return Err(invalid().into());
                }
                let username = session.username.clone().ok_or_else(invalid)?;
                let pos = player.pos;
                let mut out: Vec<_> = initial_chat()?.into_iter().map(|f| game(peer, f)).collect();
                out.push(game(
                    peer,
                    ConnectedPlayerPacket::local(connect.slot, online_id, pos, &username)
                        .encode()?,
                ));
                out.push(game(peer, PlayerRolePacket { online_id }.encode()?));
                out.push(game(peer, ClimateManagerPacket::default().encode()?));
                let newcomer =
                    ConnectedPlayerPacket::remote(online_id, pos, &username, player)?.encode()?;
                if let Some(profile) = world.profile(&username) {
                    self.send_items(
                        &mut out,
                        peer,
                        ContainerId::PlayerInventory(online_id.0),
                        world,
                        profile.offline_key,
                    )?;
                }
                if !world.spawn_player(online_id, peer, username, pos) {
                    return Err(invalid().into());
                }
                world.refresh_chunk_interest(online_id);
                let player = world.player(online_id).ok_or_else(invalid)?;
                if let Err(error) =
                    self.sync_chunks(&mut out, peer, world, &player.loaded_chunks, None)
                {
                    world.despawn_player(online_id);
                    return Err(error);
                }
                for other in sessions.in_world() {
                    let entity = world.player(other.online_id).ok_or_else(invalid)?;
                    let existing = ConnectedPlayerPacket::remote(
                        other.online_id,
                        entity.pos,
                        &entity.username,
                        other.appearance.as_ref().ok_or_else(invalid)?,
                    )?;
                    out.push(game(peer, existing.encode()?));
                    out.push(game(other.peer_id, newcomer.clone()));
                }
                let session = sessions.get_mut(peer).ok_or_else(invalid)?;
                session.state = SessionState::InWorld;
                session.was_in_world = true;
                session.last_movement_tx = Some(Instant::now());
                session.last_movement_packet = Some(stationary_player_update(online_id, pos));
                info!(
                    peer_id = peer.0,
                    online_id = online_id.0,
                    ?pos,
                    "PlayerConnect: InWorld"
                );
                return Ok(out);
            }
            CHUNK_OBJECT_STATE_REQUEST => {
                let query = ChunkObjectStateRequest::decode(body)?;
                let Some(player) = world.player(online_id) else {
                    return Ok(Vec::new());
                };
                let mut out = Vec::new();
                let requested = query.chunks.into_iter().collect();
                if std::mem::take(&mut session.awaiting_initial_grid)
                    && requested == player.loaded_chunks
                {
                    return Ok(out);
                }
                self.sync_chunks(
                    &mut out,
                    peer,
                    world,
                    &player.loaded_chunks,
                    Some(&requested),
                )?;
                return Ok(out);
            }
            GENERAL_ACTION => {
                let cancel = GeneralActionPacket::decode(body)?;
                if cancel.state == 0 && cancel.player_ref == 0 {
                    self.cancel_action(peer, cancel.transaction_id);
                }
                return Ok(Vec::new());
            }
            NET_TIMED_ACTION => {
                return self.handle_timed_action(sessions, world, peer, online_id, body);
            }
            SYNC_ISO_OBJECT => {
                return self.handle_sync_iso_object(sessions, world, peer, online_id, body);
            }
            SMASH_WINDOW => {
                return self.handle_smash_window(sessions, world, peer, online_id, body);
            }
            ADD_BROKEN_GLASS => {
                return self.handle_add_broken_glass(sessions, world, online_id, body);
            }
            PLAYER_DATA_REQUEST => {
                let mut r = frame.reader();
                let id = OnlineId(r.read_i16_be()?);
                r.ensure_eof()?;
                let Some(other) = world.player(id) else {
                    return Ok(Vec::new());
                };
                if id == online_id
                    || !world
                        .subscribers_for_chunk(other.chunk())
                        .is_some_and(|ids| ids.contains(&online_id))
                {
                    return Ok(Vec::new());
                }
                let appearance = sessions
                    .get(other.peer_id)
                    .filter(|s| s.state == SessionState::InWorld)
                    .and_then(|s| s.appearance.as_ref())
                    .ok_or_else(invalid)?;
                ConnectedPlayerPacket::remote(id, other.pos, &other.username, appearance)?
                    .encode()?
            }
            ITEM_TRANSACTION => {
                return self.handle_transfer(sessions, world, peer, online_id, body);
            }
            REQUEST_ITEMS_FOR_CONTAINER => {
                let request = RequestItemsForContainerPacket::decode(body)?;
                debug!(peer_id = peer.0, ?request, "RequestItemsForContainer");
                let mut out = Vec::new();
                if request.player_id == 0
                    && let Some(key) = container_key(&request.container, online_id)
                    && can_access(world, online_id, key)
                {
                    if matches!(key, ContainerKey::GroundSquare(_)) {
                        self.send_ground_items(&mut out, peer, world, key)?;
                    } else {
                        self.send_items(&mut out, peer, request.container, world, key)?;
                    }
                }
                return Ok(out);
            }
            HUMAN_VISUAL => {
                let pkt = HumanVisualPacket::decode(body)?;
                if pkt.player_id != 0 {
                    return Err(ProtocolError::InvalidField("human visual slot").into());
                }
                let relay = pkt.with_online_id(online_id).encode()?;
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, relay.clone()))
                    .collect());
            }
            SYNC_CLOTHING => {
                let pkt = SyncClothingPacket::decode(body)?;
                if pkt.player_id != 0 {
                    return Err(ProtocolError::InvalidField("sync clothing slot").into());
                }
                let relay = pkt.with_online_id(online_id).encode()?;
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, relay.clone()))
                    .collect());
            }
            SYNC_VISUALS => {
                let pkt = SyncVisualsPacket::decode(body)?;
                if pkt.player_id != 0 {
                    return Err(ProtocolError::InvalidField("sync visuals slot").into());
                }
                let relay = pkt.with_online_id(online_id).encode()?;
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, relay.clone()))
                    .collect());
            }
            EQUIP => {
                let req = EquipRequest::decode(body)?;
                if req.player_id != 0 {
                    return Err(ProtocolError::InvalidField("equip slot").into());
                }
                let owner_inv = ContainerKey::PlayerInventory(online_id);
                let resolve_hand = |raw: i32| -> Result<Option<ItemId>, DispatchError> {
                    if raw == -1 {
                        return Ok(None);
                    }
                    if raw <= 0 {
                        return Err(ProtocolError::InvalidField("equip item ID").into());
                    }
                    let id = ItemId(raw as u64);
                    if world
                        .get_item(id)
                        .is_some_and(|rec| rec.location == owner_inv)
                    {
                        Ok(Some(id))
                    } else {
                        Err(ProtocolError::InvalidField("unowned equip item").into())
                    }
                };
                let primary = resolve_hand(req.primary_id)?;
                let secondary = resolve_hand(req.secondary_id)?;
                if let Some(sess) = sessions.get_mut(peer) {
                    sess.primary_hand = primary;
                    sess.secondary_hand = secondary;
                }
                let sync = self
                    .build_equip_sync(online_id, primary, secondary, world)?
                    .encode()?;
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, sync.clone()))
                    .collect());
            }
            STATE => {
                let pkt = StatePacket::decode(body)?;
                if pkt.char_kind != 1
                    || (pkt.char_online_id != online_id.0 && pkt.char_online_id != 0)
                {
                    return Err(ProtocolError::InvalidField("state character").into());
                }
                let relay = pkt.with_player_online_id(online_id).encode()?;
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, relay.clone()))
                    .collect());
            }
            PLAYER_START_PM_CHAT => {
                return self.handle_start_pm_chat(sessions, peer, body);
            }
            CHAT_MESSAGE_FROM_PLAYER => {
                return self.handle_chat_message(sessions, world, peer, online_id, body);
            }
            PLAYER_UPDATE_RELIABLE => {
                let update = PlayerUpdateReliable::decode(body)?;
                let before = world.player(online_id).ok_or_else(invalid)?.chunk();
                if update.disconnected || !world.update_player_pos(online_id, update.pos) {
                    return Err(ProtocolError::InvalidField("movement").into());
                }
                if before != world.player(online_id).ok_or_else(invalid)?.chunk() {
                    world.refresh_chunk_interest(online_id);
                }
                if let Some(sender) = sessions.get_mut(peer) {
                    sender.last_movement_tx = Some(Instant::now());
                    sender.last_movement_packet = Some(update.clone());
                }
                debug!(peer_id = peer.0, pos = ?update.pos, "movement applied");
                let frame = update.with_online_id(online_id).encode()?;
                return Ok(sessions
                    .in_world()
                    .filter(|s| s.peer_id != peer)
                    .map(|s| game(s.peer_id, frame.clone()))
                    .collect());
            }
            SCOREBOARD_UPDATE => {
                ScoreboardUpdate::decode(body)?;
                let players = sessions
                    .in_world()
                    .filter_map(|s| s.username.as_ref())
                    .map(|name| (name.clone(), name.clone(), 0))
                    .collect();
                ScoreboardUpdate::Reply(players).encode()?
            }
            RADIO_SERVER_DATA => {
                RadioServerData::decode(body)?;
                RadioServerData::Reply(Vec::new()).encode()?
            }
            FISHING_DATA => {
                FishingData::decode(body)?;
                FishingData::Reply([63196, 55481, 0, 0]).encode()?
            }
            LOGIN_QUEUE_DONE => {
                if session.appearance.is_none() || session.state != SessionState::LoadingWorld {
                    return Err(invalid().into());
                }
                KeepAlivePing::decode(body)?;
                KeepAlivePing { loading_time_ms: 0 }.encode()?
            }
            TIME_SYNC => {
                let request = SyncClockPacket::decode(body)?;
                SyncClockPacket {
                    client_ns: request.client_ns,
                    server_ns: self.server_ns()?,
                }
                .encode()?
            }
            _ => return Ok(Vec::new()),
        };
        Ok(vec![send(peer, WireEnvelope::Game(reply))])
    }

    fn server_ns(&self) -> Result<i64, ProtocolError> {
        i64::try_from(self.started.elapsed().as_nanos())
            .map_err(|_| ProtocolError::InvalidField("server clock"))
    }

    fn sync_chunks(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        world: &WorldState,
        subscribed: &ChunkInterest,
        requested: Option<&ChunkInterest>,
    ) -> Result<(), DispatchError> {
        let visible = |coord: ChunkCoord| {
            subscribed.contains(&coord) && requested.is_none_or(|chunks| chunks.contains(&coord))
        };
        for (&key, door) in &world.doors {
            if (door.is_open || door.revision > 0 || (requested.is_some() && door.is_locked))
                && visible(key.square.chunk_coord())
            {
                if out.len() >= 4096 {
                    return Err(DispatchError::Denied("world update too large"));
                }
                debug!(
                    peer_id = peer.0,
                    ?key,
                    open = door.is_open,
                    "resync SyncIsoObject"
                );
                out.push(game(peer, door_sync(key, door, Vec::new()).encode()?));
            }
        }
        for (&key, stove) in &world.stoves {
            if (stove.activated || stove.revision > 0) && visible(key.square.chunk_coord()) {
                if out.len() >= 4096 {
                    return Err(DispatchError::Denied("world update too large"));
                }
                out.push(game(
                    peer,
                    SyncIsoObject::Stove {
                        square: key.square,
                        object_index: i16::from(key.object_index),
                        activated: stove.activated,
                        seconds_timer: stove.seconds_timer,
                        max_temperature: stove.max_temperature,
                    }
                    .encode()?,
                ));
            }
        }
        for (&key, ls) in &world.light_switches {
            if (ls.activated || ls.revision > 0) && visible(key.square.chunk_coord()) {
                if out.len() >= 4096 {
                    return Err(DispatchError::Denied("world update too large"));
                }
                out.push(game(
                    peer,
                    SyncIsoObject::LightSwitch {
                        square: key.square,
                        object_index: i16::from(key.object_index),
                        activated: ls.activated,
                    }
                    .encode()?,
                ));
            }
        }
        for (&key, win) in &world.windows {
            if (win.is_open || win.destroyed || win.revision > 0)
                && visible(key.square.chunk_coord())
            {
                if out.len() >= 4096 {
                    return Err(DispatchError::Denied("world update too large"));
                }
                out.push(game(
                    peer,
                    SyncIsoObject::Window {
                        square: key.square,
                        object_index: i16::from(key.object_index),
                        open: win.is_open,
                        destroyed: win.destroyed,
                        locked: win.is_locked,
                        perma_locked: win.perma_locked,
                        glass_removed: win.glass_removed,
                        health: win.health,
                    }
                    .encode()?,
                ));
            }
        }
        for key in world.occupied_containers() {
            match key {
                ContainerKey::WorldContainer { square, index } if visible(square.chunk_coord()) => {
                    if out.len() >= 4096 {
                        return Err(DispatchError::Denied("world update too large"));
                    }
                    let [object, slot] = index.to_le_bytes();
                    let target = ContainerId::ObjectContainer {
                        square,
                        object_index: object.into(),
                        container_index: slot.into(),
                    };
                    self.send_items(out, peer, target, world, key)?;
                }
                ContainerKey::GroundSquare(square) if visible(square.chunk_coord()) => {
                    if out.len() >= 4096 {
                        return Err(DispatchError::Denied("world update too large"));
                    }
                    self.send_ground_items(out, peer, world, key)?;
                }
                _ => continue,
            }
        }
        Ok(())
    }

    fn wire_item(&self, item: &ItemRecord) -> Result<Option<InventoryItem>, ProtocolError> {
        self.items.encode_wire_item(item)
    }

    fn send_items(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        container: ContainerId,
        world: &WorldState,
        key: ContainerKey,
    ) -> Result<(), DispatchError> {
        let mut items = Vec::new();
        for item in world.container_items(key) {
            if items.len() == 1024 {
                return Err(DispatchError::Denied("inventory too large"));
            }
            items.push(
                self.wire_item(item)?
                    .ok_or(DispatchError::Denied("unsupported inventory item"))?,
            );
        }
        if !items.is_empty() {
            debug!(
                peer_id = peer.0,
                ?container,
                count = items.len(),
                "AddInventoryItemToContainer"
            );
            out.push(game(
                peer,
                AddInventoryItemToContainerPacket {
                    container: Some(container),
                    items,
                }
                .encode()?,
            ));
        }
        Ok(())
    }

    fn send_ground_items(
        &self,
        out: &mut Vec<ServerCommand>,
        peer: PeerId,
        world: &WorldState,
        key: ContainerKey,
    ) -> Result<(), DispatchError> {
        for item in world.container_items(key) {
            if out.len() >= 4096 {
                return Err(DispatchError::Denied("world update too large"));
            }
            let Some(meta) = world.ground_object(item.id) else {
                continue;
            };
            let Some(blob) = self.items.encode_wire_item_blob(item)? else {
                continue;
            };
            let frame = AddItemToMapPacket::ground_item(
                meta.square,
                meta.object_index,
                blob,
                meta.xoff,
                meta.yoff,
                meta.zoff,
            )
            .encode()?;
            out.push(game(peer, frame));
        }
        Ok(())
    }

    fn cancel_transfer(&mut self, peer: PeerId, transaction_id: u8) {
        if let Some(pos) = self
            .pending_transactions
            .iter()
            .position(|p| p.peer == peer && p.transaction_id == transaction_id)
        {
            let removed = self.pending_transactions.remove(pos);
            self.reserved_items.remove(&removed.item_id);
        }
    }

    fn cancel_action(&mut self, peer: PeerId, transaction_id: u8) {
        if let Some(pos) = self
            .pending_actions
            .iter()
            .position(|a| a.peer == peer && a.transaction_id == transaction_id)
        {
            let removed = self.pending_actions.remove(pos);
            if let Some(id) = removed.reserved_item {
                self.reserved_items.remove(&id);
            }
        }
    }

    fn handle_transfer(
        &mut self,
        sessions: &SessionManager,
        world: &WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let mut transfer = match ItemTransactionPacket::decode(body)? {
            ItemTransactionPacket::Request(transfer) => transfer,
            ItemTransactionPacket::Reject { transaction_id } => {
                self.cancel_transfer(peer, transaction_id);
                return Ok(Vec::new());
            }
            _ => return Err(ProtocolError::InvalidField("transaction request").into()),
        };
        let transaction_id = transfer.transaction_id;
        let reject = move || {
            debug!(peer_id = peer.0, transaction_id, "ItemTransaction Reject");
            Ok(vec![game(
                peer,
                ItemTransactionPacket::Reject { transaction_id }.encode()?,
            )])
        };

        let Some(session_generation) = sessions.get(peer).map(|s| s.session_generation) else {
            return reject();
        };
        if self
            .pending_transactions
            .iter()
            .filter(|p| p.peer == peer)
            .count()
            >= MAX_PENDING_TRANSACTIONS_PER_PEER
        {
            return reject();
        }

        let (from, real_item_id) = if transfer.item_id == -1 {
            match &transfer.source {
                ContainerId::WorldObject {
                    square,
                    world_item_id,
                } if *world_item_id > 0 => (
                    ContainerKey::GroundSquare(*square),
                    ItemId(*world_item_id as u64),
                ),
                _ => return reject(),
            }
        } else {
            let Some(from_key) = container_key(&transfer.source, actor) else {
                return reject();
            };
            (from_key, ItemId(transfer.item_id as u64))
        };
        let Some(to) = container_key(&transfer.destination, actor) else {
            return reject();
        };

        if transfer.player_id != 0
            || from == to
            || !can_access(world, actor, from)
            || !can_access(world, actor, to)
            || !within_reach(world, actor, from)
            || !within_reach(world, actor, to)
            || (matches!(to, ContainerKey::WorldContainer { .. }) && !world.known_container(to))
            || self.reserved_items.contains(&real_item_id)
        {
            return reject();
        }

        let Some(record) = world.get_item(real_item_id) else {
            return reject();
        };
        if record.location != from || self.wire_item(record)?.is_none() {
            return reject();
        }

        let weight = self.items.item_weight(&record.full_type);
        let duration_ms = compute_transfer_duration_ms(from, to, weight);

        transfer.player_id = actor.0;
        for container in [&mut transfer.source, &mut transfer.destination] {
            if let ContainerId::PlayerInventory(slot) = container {
                *slot = actor.0;
            }
        }

        let accept = ItemTransactionPacket::Accept {
            transfer: transfer.clone(),
            duration_ms,
        }
        .encode()?;

        self.reserved_items.insert(real_item_id);
        self.pending_transactions.push(PendingTransfer {
            peer,
            online_id: actor,
            session_generation,
            transaction_id,
            item_id: real_item_id,
            from,
            to,
            transfer,
            duration_ms,
            due_at: Instant::now() + Duration::from_millis(duration_ms as u64),
        });
        debug!(
            peer_id = peer.0,
            transaction_id, duration_ms, "ItemTransaction Accept queued"
        );
        Ok(vec![game(peer, accept)])
    }

    fn handle_timed_action(
        &mut self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        if body.len() >= 2 && body[1] == 0 {
            self.cancel_action(peer, body[0]);
            return Ok(Vec::new());
        }
        let &[transaction_id, 1, _, _, ..] = body else {
            return Err(ProtocolError::InvalidField("timed action request").into());
        };
        let reply = |action| {
            NetTimedActionPacket {
                transaction_id,
                player_ref: actor.0,
                action,
            }
            .encode()
            .map(|frame| game(peer, frame))
        };
        let reject = || {
            debug!(peer_id = peer.0, transaction_id, "NetTimedAction Reject");
            Ok(vec![reply(TimedAction::Reject)?])
        };
        let request = match NetTimedActionPacket::decode(body) {
            Ok(request) => request,
            Err(ProtocolError::InvalidField(_)) => return reject(),
            Err(error) => return Err(error.into()),
        };
        if request.player_ref != 0 {
            return reject();
        }
        let Some(session_generation) = sessions.get(peer).map(|s| s.session_generation) else {
            return reject();
        };

        if let TimedAction::Other { name, .. } = &request.action {
            if name == "ISWaitWhileGettingUp" {
                return Ok(vec![
                    reply(TimedAction::Accept { duration_ms: -1 })?,
                    reply(TimedAction::Done)?,
                ]);
            }
            debug!(peer_id = peer.0, name, "unsupported timed action");
            return reject();
        }

        if let TimedAction::OpenCloseDoor {
            character_id,
            square,
            object_index,
        } = request.action
        {
            if character_id != actor.0
                || !can_access(world, actor, ContainerKey::GroundSquare(square))
                || !within_reach(world, actor, ContainerKey::GroundSquare(square))
            {
                return reject();
            }
            let Some(key) = world.door_for_object(square, object_index as u8) else {
                return reject();
            };
            let Ok(result) = world.toggle_door_group(key, actor) else {
                return reject();
            };
            let parts: Vec<NetObjectRef> = result
                .garage_parts
                .into_iter()
                .map(|(sq, idx)| NetObjectRef {
                    square: sq,
                    object_index: idx,
                })
                .collect();
            let sync = door_sync(result.primary_key, &result.primary_door, parts).encode()?;
            let mut out = vec![reply(TimedAction::Accept { duration_ms: 0 })?];
            for session in sessions.in_world() {
                if result
                    .notify_players
                    .binary_search(&session.online_id)
                    .is_ok()
                {
                    out.push(game(session.peer_id, sync.clone()));
                }
            }
            out.push(reply(TimedAction::Done)?);
            debug!(peer_id = peer.0, ?key, "ISOpenCloseDoor SyncIsoObject Done");
            return Ok(out);
        }

        if self
            .pending_actions
            .iter()
            .filter(|a| a.peer == peer)
            .count()
            >= MAX_PENDING_ACTIONS_PER_PEER
        {
            return reject();
        }

        let owner_inv = ContainerKey::PlayerInventory(actor);
        let (duration_ms, reserved_item, kind) = match request.action {
            TimedAction::OpenCloseWindow {
                character_id,
                square,
                object_index,
            } => {
                if character_id != actor.0
                    || !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return reject();
                }
                let key = ObjectKey {
                    square,
                    object_index: object_index as u8,
                };
                if world
                    .window_state(key)
                    .is_none_or(|w| w.perma_locked || w.destroyed)
                {
                    return reject();
                }
                (20i64, None, ScheduledActionKind::OpenCloseWindow { key })
            }
            TimedAction::ToggleStove {
                character_id,
                square,
                object_index,
            } => {
                if character_id != actor.0
                    || !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return reject();
                }
                let key = ObjectKey {
                    square,
                    object_index: object_index as u8,
                };
                if world.stove_state(key).is_none() {
                    return reject();
                }
                (20i64, None, ScheduledActionKind::ToggleStove { key })
            }
            TimedAction::ToggleLight {
                character_id,
                square,
                object_index,
            } => {
                if character_id != actor.0
                    || !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return reject();
                }
                let key = ObjectKey {
                    square,
                    object_index: object_index as u8,
                };
                if world.light_switch_state(key).is_none() {
                    return reject();
                }
                (20i64, None, ScheduledActionKind::ToggleLight { key })
            }
            TimedAction::EquipWeapon {
                character_id,
                item_id,
                max_time_init,
                primary,
                two_hands,
                ..
            } => {
                let id = ItemId(item_id as u64);
                if character_id != actor.0
                    || world.get_item(id).is_none_or(|r| r.location != owner_inv)
                {
                    return reject();
                }
                let dur = max_time_init
                    .map(|t| (t.saturating_mul(20)).clamp(250, 1000))
                    .unwrap_or(350);
                (
                    dur,
                    None,
                    ScheduledActionKind::EquipWeapon {
                        item_id: id,
                        primary,
                        two_hands,
                    },
                )
            }
            TimedAction::Unequip {
                character_id,
                item_id,
                max_time_init,
                ..
            } => {
                let id = ItemId(item_id as u64);
                if character_id != actor.0
                    || world.get_item(id).is_none_or(|r| r.location != owner_inv)
                {
                    return reject();
                }
                let dur = max_time_init
                    .map(|t| (t.saturating_mul(20)).clamp(250, 1000))
                    .unwrap_or(300);
                (dur, None, ScheduledActionKind::Unequip { item_id: id })
            }
            TimedAction::WearClothing {
                character_id,
                item_id,
                ..
            } => {
                let id = ItemId(item_id as u64);
                let Some(record) = world.get_item(id) else {
                    return reject();
                };
                if character_id != actor.0 || record.location != owner_inv {
                    return reject();
                }
                let Some(body_location) = self.items.body_location_for_type(&record.full_type)
                else {
                    return reject();
                };
                (
                    500i64,
                    None,
                    ScheduledActionKind::WearClothing {
                        item_id: id,
                        body_location,
                    },
                )
            }
            TimedAction::EatFood {
                character_id,
                item_id,
                percentage,
                ..
            } => {
                let id = ItemId(item_id as u64);
                let Some(record) = world.get_item(id) else {
                    return reject();
                };
                if character_id != actor.0
                    || record.location != owner_inv
                    || !self.items.is_food(&record.full_type)
                    || self.reserved_items.contains(&id)
                {
                    return reject();
                }
                let hunger_abs = self
                    .items
                    .typed_stats(&record.full_type)
                    .map_or(20.0, |s| s.hunger_change.abs());
                let dur =
                    ((f64::from(hunger_abs) * percentage * 25.0).trunc() as i64).clamp(1000, 2200);
                self.reserved_items.insert(id);
                (
                    dur,
                    Some(id),
                    ScheduledActionKind::EatFood {
                        item_id: id,
                        percentage,
                    },
                )
            }
            _ => return reject(),
        };

        let accept = reply(TimedAction::Accept { duration_ms })?;
        self.pending_actions.push(PendingTimedAction {
            peer,
            online_id: actor,
            session_generation,
            transaction_id,
            reserved_item,
            kind,
            due_at: Instant::now() + Duration::from_millis(duration_ms as u64),
        });
        Ok(vec![accept])
    }

    fn handle_sync_iso_object(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let obj = match SyncIsoObject::decode(body) {
            Ok(obj) => obj,
            Err(ProtocolError::InvalidField("iso object class")) => {
                debug!(peer_id = peer.0, "ignoring unsupported SyncIsoObject class");
                return Ok(Vec::new());
            }
            Err(error) => return Err(error.into()),
        };

        let (frame, notify) = match obj {
            SyncIsoObject::Stove {
                square,
                object_index,
                activated,
                seconds_timer,
                max_temperature,
            } => {
                let Ok(obj_idx) = u8::try_from(object_index) else {
                    return Ok(Vec::new());
                };
                if !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return Ok(Vec::new());
                }
                let key = ObjectKey {
                    square,
                    object_index: obj_idx,
                };
                let Ok((stove, notify)) =
                    world.sync_stove(key, actor, activated, seconds_timer, max_temperature)
                else {
                    return Ok(Vec::new());
                };
                let frame = SyncIsoObject::Stove {
                    square,
                    object_index,
                    activated: stove.activated,
                    seconds_timer: stove.seconds_timer,
                    max_temperature: stove.max_temperature,
                }
                .encode()?;
                (frame, notify)
            }
            SyncIsoObject::LightSwitch {
                square,
                object_index,
                activated,
            } => {
                let Ok(obj_idx) = u8::try_from(object_index) else {
                    return Ok(Vec::new());
                };
                if !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return Ok(Vec::new());
                }
                let key = ObjectKey {
                    square,
                    object_index: obj_idx,
                };
                let Ok((ls, notify)) = world.sync_light_switch(key, actor, activated) else {
                    return Ok(Vec::new());
                };
                let frame = SyncIsoObject::LightSwitch {
                    square,
                    object_index,
                    activated: ls.activated,
                }
                .encode()?;
                (frame, notify)
            }
            SyncIsoObject::Window {
                square,
                object_index,
                open,
                destroyed,
                locked,
                glass_removed,
                ..
            } => {
                let Ok(obj_idx) = u8::try_from(object_index) else {
                    return Ok(Vec::new());
                };
                if !can_access(world, actor, ContainerKey::GroundSquare(square))
                    || !within_reach(world, actor, ContainerKey::GroundSquare(square))
                {
                    return Ok(Vec::new());
                }
                let key = ObjectKey {
                    square,
                    object_index: obj_idx,
                };
                let Ok((win, notify)) =
                    world.sync_window(key, actor, open, locked, destroyed, glass_removed)
                else {
                    return Ok(Vec::new());
                };
                let frame = SyncIsoObject::Window {
                    square,
                    object_index,
                    open: win.is_open,
                    destroyed: win.destroyed,
                    locked: win.is_locked,
                    perma_locked: win.perma_locked,
                    glass_removed: win.glass_removed,
                    health: win.health,
                }
                .encode()?;
                (frame, notify)
            }
            SyncIsoObject::Door(_) => return Ok(Vec::new()),
        };

        let mut out = Vec::new();
        for s in sessions.in_world() {
            if notify.binary_search(&s.online_id).is_ok() {
                out.push(game(s.peer_id, frame.clone()));
            }
        }
        Ok(out)
    }

    fn handle_smash_window(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let pkt = SmashWindowPacket::decode(body)?;
        let Ok(obj_idx) = u8::try_from(pkt.object_index) else {
            return Ok(Vec::new());
        };
        if !can_access(world, actor, ContainerKey::GroundSquare(pkt.square))
            || !within_reach(world, actor, ContainerKey::GroundSquare(pkt.square))
        {
            return Ok(Vec::new());
        }
        let key = ObjectKey {
            square: pkt.square,
            object_index: obj_idx,
        };
        let remove_glass = pkt.action == SMASH_WINDOW_ACTION_REMOVE_GLASS;
        let Ok((win, notify)) = world.smash_window(key, actor, remove_glass) else {
            debug!(peer_id = peer.0, ?key, remove_glass, "SmashWindow ignored");
            return Ok(Vec::new());
        };
        let win_sync = SyncIsoObject::Window {
            square: key.square,
            object_index: pkt.object_index,
            open: win.is_open,
            destroyed: win.destroyed,
            locked: win.is_locked,
            perma_locked: win.perma_locked,
            glass_removed: win.glass_removed,
            health: win.health,
        }
        .encode()?;
        let broken_glass = if remove_glass {
            None
        } else {
            Some(AddBrokenGlassPacket { square: key.square }.encode()?)
        };

        let mut out = Vec::new();
        for s in sessions.in_world() {
            if notify.binary_search(&s.online_id).is_ok() {
                out.push(game(s.peer_id, win_sync.clone()));
                if let Some(ref glass) = broken_glass {
                    out.push(game(s.peer_id, glass.clone()));
                }
            }
        }
        Ok(out)
    }

    fn handle_add_broken_glass(
        &self,
        sessions: &SessionManager,
        world: &WorldState,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let pkt = AddBrokenGlassPacket::decode(body)?;
        if !can_access(world, actor, ContainerKey::GroundSquare(pkt.square))
            || !within_reach(world, actor, ContainerKey::GroundSquare(pkt.square))
        {
            return Ok(Vec::new());
        }
        let frame = pkt.encode()?;
        let Some(subscribers) = world.subscribers_for_chunk(pkt.square.chunk_coord()) else {
            return Ok(Vec::new());
        };
        Ok(sessions
            .in_world()
            .filter(|s| subscribers.contains(&s.online_id))
            .map(|s| game(s.peer_id, frame.clone()))
            .collect())
    }

    fn handle_start_pm_chat(
        &mut self,
        sessions: &SessionManager,
        peer: PeerId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let req = PlayerStartPmChatPacket::decode(body)?;
        let Some(sender_name) = sessions.get(peer).and_then(|s| s.username.as_deref()) else {
            return Err(ProtocolError::InvalidField("PM sender").into());
        };
        // Reject spoofed author != authenticated session username.
        if req.author != sender_name {
            return Err(ProtocolError::InvalidField("spoofed PM author").into());
        }
        let target = sessions.in_world().find(|s| {
            s.peer_id != peer
                && s.username
                    .as_deref()
                    .is_some_and(|u| u.eq_ignore_ascii_case(&req.destination))
        });
        let Some(target) = target else {
            return Ok(vec![game(
                peer,
                PlayerNotFoundPacket {
                    destination: req.destination,
                }
                .encode()?,
            )]);
        };
        let target_peer = target.peer_id;
        let target_name = target
            .username
            .as_deref()
            .unwrap_or(&req.destination)
            .to_owned();

        // Reuse existing PM room if one already exists between these two peers.
        let chat_id = if let Some(existing) = self.pm_chats.values().find(|r| {
            (r.peer_a == peer && r.peer_b == target_peer)
                || (r.peer_a == target_peer && r.peer_b == peer)
        }) {
            existing.chat_id
        } else {
            let id = self.next_pm_chat_id;
            self.next_pm_chat_id = self.next_pm_chat_id.saturating_add(1);
            self.pm_chats.insert(
                id,
                PmChatRoom {
                    chat_id: id,
                    peer_a: peer,
                    peer_b: target_peer,
                },
            );
            id
        };

        let join = PlayerJoinChatPacket::whisper(chat_id, 0, sender_name, target_name).encode()?;
        Ok(vec![game(peer, join.clone()), game(target_peer, join)])
    }

    fn handle_chat_message(
        &mut self,
        sessions: &mut SessionManager,
        world: &WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let chat_id = ChatMessagePacket::peek_chat_id(body)?;
        let (chat_type, pm_partner) = match chat_id {
            CHAT_ID_GENERAL => (CHAT_TYPE_GENERAL, None),
            CHAT_ID_SAY => (CHAT_TYPE_SAY, None),
            CHAT_ID_SHOUT => (CHAT_TYPE_SHOUT, None),
            CHAT_ID_RADIO => (CHAT_TYPE_RADIO, None),
            other => match self.pm_chats.get(&other) {
                Some(room) if room.peer_a == peer => (CHAT_TYPE_WHISPER, Some(room.peer_b)),
                Some(room) if room.peer_b == peer => (CHAT_TYPE_WHISPER, Some(room.peer_a)),
                _ => return Err(ProtocolError::InvalidField("unknown chat ID").into()),
            },
        };

        let msg = ChatMessagePacket::decode_for_type(body, chat_type)?;
        let Some(sender_session) = sessions.get_mut(peer) else {
            return Err(ProtocolError::InvalidField("chat sender").into());
        };
        let Some(sender_name) = sender_session.username.as_deref() else {
            return Err(ProtocolError::InvalidField("chat sender").into());
        };
        // Enforce server-side author binding (reject spoofed author).
        if msg.author != sender_name {
            return Err(ProtocolError::InvalidField("spoofed chat author").into());
        }

        // Per-peer sliding-window chat rate limit.
        let now = Instant::now();
        let reset = sender_session
            .chat_window_start
            .is_none_or(|start| now.duration_since(start) >= CHAT_RATE_WINDOW);
        if reset {
            sender_session.chat_window_start = Some(now);
            sender_session.chat_window_count = 0;
        }
        if sender_session.chat_window_count >= CHAT_RATE_MAX_MESSAGES {
            return Ok(Vec::new());
        }
        sender_session.chat_window_count += 1;

        let out_frame = msg.encode_to_player()?;
        let mut out = Vec::new();
        match chat_type {
            CHAT_TYPE_GENERAL | CHAT_TYPE_RADIO => {
                for s in sessions.in_world() {
                    if s.peer_id != peer {
                        out.push(game(s.peer_id, out_frame.clone()));
                    }
                }
            }
            CHAT_TYPE_SAY | CHAT_TYPE_SHOUT => {
                let max_range = if chat_type == CHAT_TYPE_SAY {
                    CHAT_SAY_RANGE
                } else {
                    CHAT_SHOUT_RANGE
                };
                let Some(sender_pos) = world.player(actor).map(|p| p.pos) else {
                    return Ok(Vec::new());
                };
                for s in sessions.in_world() {
                    if s.peer_id == peer {
                        continue;
                    }
                    if let Some(other) = world.player(s.online_id) {
                        let dist = xy_distance(sender_pos, other.pos);
                        if dist < max_range {
                            out.push(game(s.peer_id, out_frame.clone()));
                        }
                    }
                }
            }
            CHAT_TYPE_WHISPER => {
                if let Some(partner) = pm_partner
                    && sessions
                        .get(partner)
                        .is_some_and(|s| s.state == SessionState::InWorld)
                {
                    out.push(game(partner, out_frame));
                }
            }
            _ => {}
        }
        Ok(out)
    }
}

fn xy_distance(a: WorldPos, b: WorldPos) -> f64 {
    let dx = f64::from(a.x) - f64::from(b.x);
    let dy = f64::from(a.y) - f64::from(b.y);
    dx.hypot(dy)
}

fn within_reach(world: &WorldState, actor: OnlineId, key: ContainerKey) -> bool {
    let Some(player) = world.player(actor) else {
        return false;
    };
    let square = match key {
        ContainerKey::PlayerInventory(_) => return true,
        ContainerKey::WorldContainer { square, .. } | ContainerKey::GroundSquare(square) => square,
        ContainerKey::OfflinePlayer(_) => return false,
    };
    let dx = f64::from(player.pos.x) - (f64::from(square.x) + 0.5);
    let dy = f64::from(player.pos.y) - (f64::from(square.y) + 0.5);
    dx.hypot(dy) <= INTERACTION_REACH_SQUARES
}

fn compute_transfer_duration_ms(from: ContainerKey, to: ContainerKey, weight: f32) -> i64 {
    let base = if matches!(from, ContainerKey::PlayerInventory(_))
        || matches!(to, ContainerKey::PlayerInventory(_))
    {
        50.0_f64
    } else {
        120.0_f64
    };
    let w = f64::from(weight.clamp(0.1, 3.0));
    let floor_factor = if matches!(to, ContainerKey::GroundSquare(_)) {
        if matches!(from, ContainerKey::PlayerInventory(_)) {
            0.1
        } else {
            0.2
        }
    } else {
        1.0
    };
    let ms = (base * w * floor_factor * 20.0).trunc() as i64;
    ms.clamp(150, 1800)
}

fn build_sync_clothing_packet(sess: &PeerSession) -> SyncClothingPacket {
    let items = sess
        .worn_items
        .iter()
        .map(|(body_location, (id, full_type))| SyncClothingItem {
            item_id: id.0 as i32,
            full_type: full_type.clone(),
            body_location: body_location.clone(),
            texture_choice: -1,
            base_texture: -1,
            tint: [1.0, 1.0, 1.0, 1.0],
            patches: Vec::new(),
        })
        .collect();
    SyncClothingPacket {
        player_id: sess.online_id.0,
        items,
    }
}

fn container_key(container: &ContainerId, actor: OnlineId) -> Option<ContainerKey> {
    match container {
        ContainerId::PlayerInventory(0) => Some(ContainerKey::PlayerInventory(actor)),
        ContainerId::PlayerInventory(_) => None,
        ContainerId::Floor { square, .. } | ContainerId::WorldObject { square, .. } => {
            Some(ContainerKey::GroundSquare(*square))
        }
        ContainerId::ObjectContainer {
            square,
            object_index,
            container_index,
        } => Some(ContainerKey::object(
            *square,
            u8::try_from(*object_index).ok()?,
            u8::try_from(*container_index).ok()?,
        )),
        ContainerId::Undefined
        | ContainerId::DeadBody { .. }
        | ContainerId::IsoObject { .. }
        | ContainerId::InventoryContainer { .. } => None,
    }
}

fn can_access(world: &WorldState, id: OnlineId, key: ContainerKey) -> bool {
    match key {
        ContainerKey::PlayerInventory(owner) => id == owner,
        ContainerKey::WorldContainer { square, .. } | ContainerKey::GroundSquare(square) => world
            .subscribers_for_chunk(square.chunk_coord())
            .is_some_and(|ids| ids.contains(&id)),
        ContainerKey::OfflinePlayer(_) => false,
    }
}

fn door_sync(key: DoorKey, door: &DoorState, parts: Vec<NetObjectRef>) -> SyncIsoObjectPacket {
    SyncIsoObjectPacket {
        square: key.square,
        object_index: door.object_index.into(),
        is_open: door.is_open,
        locked: door.is_locked,
        locked_by_key: false,
        was_trying_toggle_locked_door: false,
        was_trying_toggle_barricaded_door: false,
        health: 500,
        last_player_online_id: door.last_actor.map_or(-1, |id| id.0),
        parts,
    }
}

fn stationary_player_update(online_id: OnlineId, pos: WorldPos) -> PlayerUpdateReliable {
    PlayerUpdateReliable {
        player_slot: online_id.0,
        prediction_type: 0,
        pos,
        direction: 0.0,
        move_direction: 0.0,
        speed: 0.0,
        distance: 0,
        path: None,
        state_flags: 0x4000,
        variables: Vec::new(),
        disconnected: false,
        hit_vehicle_id: -1,
    }
}

pub(crate) fn game(peer: PeerId, frame: GamePacketFrame) -> ServerCommand {
    send(peer, WireEnvelope::Game(frame))
}

fn send(peer: PeerId, envelope: WireEnvelope) -> ServerCommand {
    use packet_id::*;
    let reliability = match &envelope {
        WireEnvelope::Game(frame)
            if matches!(
                frame.id,
                SPAWN_REGION
                    | SENT_CHUNK
                    | REQUEST_DATA
                    | PLAYER_TIMEOUT
                    | SYNC_CLOCK
                    | SERVER_QUIT
                    | PLAYER_LEAVE_CHAT
                    | RADIO_SERVER_DATA
                    | FISHING_DATA
                    | TIME_SYNC
            ) =>
        {
            Reliability::Reliable
        }
        _ => Reliability::ReliableOrdered,
    };
    ServerCommand::Send(OutboundPacket {
        peer,
        channel: ChannelId(0),
        reliability,
        payload: envelope.encode(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunks::FlatWorldChunkProvider;
    use crate::common::TestDir;

    #[test]
    fn axe_carries_the_hand_weapon_bit_header() {
        let config = ServerConfig::default();
        let pos = WorldPos {
            x: 0.5,
            y: 0.5,
            z: 0,
        };
        let mut world = WorldState::default();
        let handler =
            ProtocolHandler::new(&config, Box::new(FlatWorldChunkProvider), pos, &mut world)
                .unwrap();
        let record = ItemRecord {
            id: ItemId(1),
            full_type: "Base.Axe".into(),
            condition: 13,
            location: ContainerKey::PlayerInventory(OnlineId(0)),
        };
        let frame = AddInventoryItemToContainerPacket {
            container: Some(ContainerId::PlayerInventory(0)),
            items: vec![handler.wire_item(&record).unwrap().unwrap()],
        }
        .encode()
        .unwrap();
        assert_eq!(&frame.payload[9..13], &17u32.to_be_bytes());
        assert_eq!(&frame.payload[26..30], &[0; 4]);
    }

    #[test]
    fn native_bootstrap_uses_selected_spawn_and_cached_catalog() {
        let dir = TestDir::new();
        let scripts = dir.0.join("media/scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        let file = scripts.join("items.txt");
        std::fs::write(&file, "module Base { item SyntheticItem { Weight = 1, } }").unwrap();
        let config = ServerConfig {
            game_dir: Some(dir.0.clone()),
            ..ServerConfig::default()
        };
        let spawn = WorldPos {
            x: 43.5,
            y: 58.5,
            z: 0,
        };
        let mut world = WorldState::default();
        let handler =
            ProtocolHandler::new(&config, Box::new(FlatWorldChunkProvider), spawn, &mut world)
                .unwrap();
        std::fs::remove_file(file).unwrap();
        assert_eq!(handler.registry_id("Base.SyntheticItem"), Some(0));
        let region = ServerBootstrapChunk::decode(&handler.bootstrap[0].payload).unwrap();
        assert_eq!(region.points[0].1, [[43.0, 58.0, 0.0]]);
        assert!(
            handler
                .bootstrap
                .iter()
                .any(|frame| frame.payload.windows(13).any(|s| s == b"SyntheticItem"))
        );
    }
}
