use std::time::Instant;

use knox_core::{ChannelId, OnlineId, PeerId, Reliability, SquareCoord};
use knox_formats::ItemCatalog;
use knox_protocol::packets::*;
use knox_protocol::{GamePacketFrame, ProtocolError, TARGET_BUILD, WireEnvelope, packet_id};
use knox_raknet::OutboundPacket;
use tracing::{debug, info, warn};

use crate::ServerError;
use crate::chunks::{ChunkProvider, FlatWorldChunkProvider};
use crate::config::{ConfigError, ServerConfig};
use crate::engine::ServerCommand;
use crate::session::{LoadingStage, SessionManager, SessionState};
use crate::world::{ContainerKey, DoorKey, DoorState, ItemId, ItemRecord, WorldState};

pub(crate) struct ProtocolHandler {
    pub(crate) chunks: Box<dyn ChunkProvider>,
    started: Instant,
    bootstrap: Vec<GamePacketFrame>,
    base_items: Vec<(String, Option<String>, Option<String>)>,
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
    pub fn new(config: &ServerConfig) -> Result<Self, ServerError> {
        let mut base_items = if let Some(root) = &config.game_dir {
            let report = ItemCatalog::load_dir(&root.join("media/scripts"))?;
            let names: Vec<_> = report
                .catalog
                .iter()
                .filter(|(_, item)| item.module == "Base")
                .map(|(_, item)| {
                    (
                        item.short_name.clone(),
                        item.properties.get("BodyLocation").cloned(),
                        item.properties.get("ClothingItem").cloned(),
                    )
                })
                .collect();
            if names.is_empty() {
                return Err(ConfigError::Invalid(
                    "no Base items found under game_dir/media/scripts",
                )
                .into());
            }
            info!(
                files = report.files_scanned,
                items = report.catalog.len(),
                warnings = report.warnings.len(),
                "loaded item catalog"
            );
            names
        } else {
            [
                "Apple",
                "Axe",
                "Bandage",
                "BaseballBat",
                "BerryGeneric1",
                "Hammer",
                "MushroomGeneric5",
                "WaterBottle",
            ]
            .into_iter()
            .map(|name| (name.to_owned(), None, None))
            .chain(
                [
                    ("Belt2", "base:belt"),
                    ("Hat_GolfHat", "base:hat"),
                    ("Shirt_CropTopTINT", "base:tanktop"),
                    ("Shirt_HawaiianTINT", "base:shortsleeveshirt"),
                    ("Shoes_Strapped", "base:shoes"),
                    ("Socks_Long", "base:socks"),
                    ("Trousers_Denim", "base:pants"),
                ]
                .map(|(name, slot)| {
                    (
                        name.to_owned(),
                        Some(slot.to_owned()),
                        (name == "Belt2").then(|| "Belt".into()),
                    )
                }),
            )
            .collect()
        };
        // WorldDictionary assigns registry shorts in exactly this order.
        base_items.sort_unstable();
        let details = connection_details(
            config.max_players,
            base_items.iter().map(|(name, ..)| name.as_str()),
        )?;
        let mut bootstrap = ServerBootstrapChunk::vanilla()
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
            chunks: Box::new(FlatWorldChunkProvider),
            started: Instant::now(),
            bootstrap,
            base_items,
        })
    }

    fn registry_id(&self, item: &str) -> Option<i16> {
        let short = item.strip_prefix("Base.").unwrap_or(item);
        let index = self
            .base_items
            .binary_search_by(|(name, ..)| name.as_str().cmp(short))
            .ok()?;
        i16::try_from(index).ok()
    }

    pub fn dispatch(
        &self,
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
                if session.state != SessionState::Authenticating {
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
                let pos = session.spawn_pos(world);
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
                for entry in &requests {
                    let Some(data) = self.chunks.get_chunk_wire_bytes(entry.coord) else {
                        return Err(DispatchError::Denied("missing terrain"));
                    };
                    let parts = SentChunk::split(entry.req_id, data)?;
                    if out.len() + parts.len() > 4096 {
                        return Err(DispatchError::Denied("terrain transfer too large"));
                    }
                    for part in parts {
                        out.push(game(peer, part.encode()?));
                    }
                }
                debug!(
                    peer_id = peer.0,
                    chunks = requests.len(),
                    parts = out.len(),
                    "SentChunk"
                );
                return Ok(out);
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
                let pos = session.spawn_pos(world);
                let mut player = CreatePlayerResponse::from_request(
                    &request,
                    i32::from(online_id.0) + 1,
                    pos,
                    session.username.as_deref().ok_or_else(invalid)?,
                    |name| self.registry_id(name),
                )?;
                for (item, (slot, _)) in player.inventory.iter_mut().zip(&mut player.worn) {
                    let (_, location, model) = self
                        .base_items
                        .get(item.registry_id as usize)
                        .ok_or_else(invalid)?;
                    *slot = location
                        .clone()
                        .ok_or(ProtocolError::InvalidField("item is not wearable"))?;
                    if let (Some(model), SpawnItemKind::Clothing { visual, .. }) =
                        (model, &mut item.kind)
                    {
                        visual.clothing_item.clone_from(model);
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
                // Stock event 705 sends the daylight update after the local player role.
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
                if !world.spawn_player(online_id, peer, username, pos) {
                    return Err(invalid().into());
                }
                world.refresh_chunk_interest(online_id);
                session.state = SessionState::InWorld;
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
                let requested: std::collections::HashSet<_> = query.chunks.into_iter().collect();
                for (&key, door) in &world.doors {
                    let chunk = key.square.chunk_coord();
                    if requested.contains(&chunk) && player.loaded_chunks.contains(&chunk) {
                        if out.len() == 4096 {
                            return Err(DispatchError::Denied("door update too large"));
                        }
                        out.push(game(peer, door_sync(key, door).encode()?));
                    }
                }
                return Ok(out);
            }
            NET_TIMED_ACTION => return timed_action(sessions, world, peer, online_id, body),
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
            ITEM_TRANSACTION => return self.transfer(sessions, world, peer, online_id, body),
            REQUEST_ITEMS_FOR_CONTAINER => {
                let request = RequestItemsForContainerPacket::decode(body)?;
                let mut out = Vec::new();
                if request.player_id == 0
                    && let Some(key) = container_key(request.container, online_id)
                    && can_access(world, online_id, key)
                {
                    self.send_items(&mut out, peer, request.container, world, key)?;
                }
                return Ok(out);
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
            _ => return Ok(Vec::new()), // observed secondary traffic and custom registry entries
        };
        Ok(vec![send(peer, WireEnvelope::Game(reply))])
    }

    fn server_ns(&self) -> Result<i64, ProtocolError> {
        i64::try_from(self.started.elapsed().as_nanos())
            .map_err(|_| ProtocolError::InvalidField("server clock"))
    }

    fn wire_item(&self, item: &ItemRecord) -> Option<InventoryItem> {
        let id = i32::try_from(item.id.0).ok()?;
        if id >= STARTER_ITEM_BASE {
            return None;
        }
        let condition = u8::try_from(item.condition).ok()?;
        Some(InventoryItem::new(
            id,
            self.registry_id(&item.full_type)?,
            Some(condition),
        ))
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
                self.wire_item(item)
                    .ok_or(DispatchError::Denied("unsupported inventory item"))?,
            );
        }
        if !items.is_empty() {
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

    fn transfer(
        &self,
        sessions: &SessionManager,
        world: &mut WorldState,
        peer: PeerId,
        actor: OnlineId,
        body: &[u8],
    ) -> Result<Vec<ServerCommand>, DispatchError> {
        let ItemTransactionPacket::Request(mut transfer) = ItemTransactionPacket::decode(body)?
        else {
            return Err(ProtocolError::InvalidField("transaction request").into());
        };
        let transaction_id = transfer.transaction_id;
        let reject = || {
            Ok(vec![game(
                peer,
                ItemTransactionPacket::Reject { transaction_id }.encode()?,
            )])
        };
        let (Some(from), Some(to)) = (
            container_key(transfer.source, actor),
            container_key(transfer.destination, actor),
        ) else {
            return reject();
        };
        if transfer.player_id != 0
            || !can_access(world, actor, from)
            || !can_access(world, actor, to)
        {
            return reject();
        }
        let id = ItemId(transfer.item_id as u64);
        let Some(item) = world.get_item(id).and_then(|item| self.wire_item(item)) else {
            return reject();
        };
        transfer.player_id = actor.0;
        for container in [&mut transfer.source, &mut transfer.destination] {
            if let ContainerId::PlayerInventory(slot) = container {
                *slot = actor.0;
            }
        }
        // Encode first: failures must leave both indexes untouched.
        let duration_ms = 200;
        let accept = ItemTransactionPacket::Accept {
            transfer,
            duration_ms,
        }
        .encode()?;
        let done = ItemTransactionPacket::Done {
            transfer,
            duration_ms,
        }
        .encode()?;
        let remove = RemoveInventoryItemFromContainerPacket {
            container: transfer.source,
            item_ids: vec![transfer.item_id],
        }
        .encode()?;
        let add = AddInventoryItemToContainerPacket {
            container: Some(transfer.destination),
            items: vec![item],
        }
        .encode()?;
        if let Err(error) = world.transfer_item(id, from, to, actor) {
            debug!(%error, "item transfer rejected");
            return reject();
        }
        let mut out = vec![game(peer, accept)];
        for session in sessions.in_world() {
            if can_access(world, session.online_id, from)
                || can_access(world, session.online_id, to)
            {
                out.push(game(session.peer_id, remove.clone()));
                out.push(game(session.peer_id, add.clone()));
            }
        }
        out.push(game(peer, done));
        Ok(out)
    }
}

fn container_key(container: ContainerId, actor: OnlineId) -> Option<ContainerKey> {
    match container {
        ContainerId::PlayerInventory(0) => Some(ContainerKey::PlayerInventory(actor)),
        ContainerId::PlayerInventory(_) => None,
        ContainerId::Floor { square, .. } => Some(ContainerKey::GroundSquare(square)),
        ContainerId::ObjectContainer {
            square,
            object_index,
            container_index,
        } => {
            // Primary containers keep the existing object index in v1 snapshots.
            let index = u16::from_le_bytes([
                u8::try_from(object_index).ok()?,
                u8::try_from(container_index).ok()?,
            ]);
            Some(ContainerKey::WorldContainer { square, index })
        }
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

fn door_sync(key: DoorKey, door: &DoorState) -> SyncIsoObjectPacket {
    SyncIsoObjectPacket {
        square: key.square,
        object_index: door.object_index.into(),
        is_open: door.is_open,
        locked: door.is_locked,
        locked_by_key: false,
        locked_by_padlock: false,
        is_destroyed: false,
        health: 500,
        curtain_flags: 0,
    }
}

fn timed_action(
    sessions: &SessionManager,
    world: &mut WorldState,
    peer: PeerId,
    actor: OnlineId,
    body: &[u8],
) -> Result<Vec<ServerCommand>, DispatchError> {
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
    let reject = || Ok(vec![reply(TimedAction::Reject)?]);
    let request = match NetTimedActionPacket::decode(body) {
        Ok(request) => request,
        // End a pending client action even if its target or argument type is unsupported.
        Err(ProtocolError::InvalidField(_)) => return reject(),
        Err(error) => return Err(error.into()),
    };
    let TimedAction::OpenCloseDoor {
        character_id,
        square,
        object_index,
    } = request.action
    else {
        return reject();
    };
    if request.player_ref != 0
        || character_id != actor.0
        || !can_access(world, actor, ContainerKey::GroundSquare(square))
    {
        return reject();
    }
    let Some(key) = world.door_for_object(square, object_index as u8) else {
        return reject();
    };
    let Ok(result) = world.toggle_door(key, actor) else {
        return reject();
    };
    let door = world
        .door_state(key)
        .ok_or(ProtocolError::InvalidField("door"))?;
    let sync = door_sync(key, door).encode()?;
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
    Ok(out)
}

fn game(peer: PeerId, frame: GamePacketFrame) -> ServerCommand {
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
                    | SYNC_CLOCK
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
