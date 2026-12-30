use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::time::Duration;

use knox_core::{ChunkCoord, OnlineId, PeerId, ServerTick, SquareCoord, WorldPos};
use tokio::time::{self, Interval, MissedTickBehavior};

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

#[derive(Debug)]
pub struct WorldState {
    tick: ServerTick,
    players: HashMap<OnlineId, PlayerEntity>,
    chunk_subscribers: HashMap<ChunkCoord, HashSet<OnlineId>>,
}

impl Default for WorldState {
    fn default() -> Self {
        Self {
            tick: ServerTick(0),
            players: HashMap::new(),
            chunk_subscribers: HashMap::new(),
        }
    }
}

fn valid_pos(pos: WorldPos) -> bool {
    pos.x.is_finite() && pos.y.is_finite() && SquareCoord::is_valid_z(pos.z)
}

impl WorldState {
    pub fn tick(&self) -> ServerTick {
        self.tick
    }

    pub fn advance_tick(&mut self) -> ServerTick {
        self.tick = self.tick.next();
        self.tick
    }

    pub fn player(&self, id: OnlineId) -> Option<&PlayerEntity> {
        self.players.get(&id)
    }

    pub fn spawn_player(
        &mut self,
        online_id: OnlineId,
        peer_id: PeerId,
        username: String,
        pos: WorldPos,
    ) -> bool {
        if !valid_pos(pos) {
            return false;
        }
        let Entry::Vacant(slot) = self.players.entry(online_id) else {
            return false;
        };
        slot.insert(PlayerEntity {
            online_id,
            peer_id,
            username,
            pos,
            loaded_chunks: HashSet::new(),
        });
        true
    }

    pub fn despawn_player(&mut self, id: OnlineId) -> Option<PlayerEntity> {
        let player = self.players.remove(&id)?;
        for &chunk in &player.loaded_chunks {
            self.unsubscribe(id, chunk);
        }
        Some(player)
    }

    pub fn update_player_pos(&mut self, id: OnlineId, pos: WorldPos) -> bool {
        let Some(player) = self.players.get_mut(&id) else {
            return false;
        };
        if !valid_pos(pos) {
            return false;
        }
        player.pos = pos;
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
}
