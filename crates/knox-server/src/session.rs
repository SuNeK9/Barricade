use std::collections::{HashMap, hash_map::Entry};
use std::net::SocketAddr;

use knox_core::{OnlineId, PeerId, ServerTick, WorldPos};
use knox_protocol::packets::CreatePlayerResponse;

use crate::config::{ConfigError, validate_max_players};
use crate::rate_limit::PeerRateLimiter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionState {
    Handshaking,
    Authenticating,
    LoadingWorld,
    InWorld,
    Disconnecting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LoadingStage {
    Profile,
    Queue,
    Request(u8),
    PreSpawn,
}

#[derive(Debug, Default)]
pub struct PeerMetrics {
    pub rx_packets: u64,
    pub rx_bytes: u64,
    pub tx_packets: u64,
    pub tx_bytes: u64,
    pub unknown_packets: u64,
    pub malformed_packets: u64,
    pub rate_limited_drops: u64,
}

#[derive(Debug)]
pub struct PeerSession {
    pub peer_id: PeerId,
    pub online_id: OnlineId,
    pub addr: SocketAddr,
    pub client_guid: u64,
    pub mtu: u16,
    pub state: SessionState,
    pub(crate) loading: LoadingStage,
    pub(crate) appearance: Option<CreatePlayerResponse>,
    pub username: Option<String>,
    pub connected_at_tick: ServerTick,
    pub last_activity_tick: ServerTick,
    pub rate_limiter: PeerRateLimiter,
    pub metrics: PeerMetrics,
}

impl PeerSession {
    pub(crate) fn spawn_pos(&self, world: &crate::world::WorldState) -> WorldPos {
        self.username
            .as_deref()
            .and_then(|name| world.profile(name))
            .map_or(
                WorldPos {
                    x: 10695.5,
                    y: 9383.5,
                    z: 0,
                },
                |profile| profile.last_pos,
            )
    }
}

#[derive(Debug)]
pub struct SessionManager {
    sessions: HashMap<PeerId, PeerSession>,
    free_ids: Vec<OnlineId>,
}

impl SessionManager {
    pub fn new(max_players: usize) -> Result<Self, ConfigError> {
        validate_max_players(max_players)?;
        Ok(Self {
            sessions: HashMap::with_capacity(max_players),
            free_ids: (0..max_players as i16).rev().map(OnlineId).collect(),
        })
    }

    pub fn admit_peer(
        &mut self,
        peer_id: PeerId,
        addr: SocketAddr,
        client_guid: u64,
        mtu: u16,
        tick: ServerTick,
        rate_limiter: PeerRateLimiter,
    ) -> Option<OnlineId> {
        let Entry::Vacant(slot) = self.sessions.entry(peer_id) else {
            return None;
        };
        let online_id = self.free_ids.pop()?;
        slot.insert(PeerSession {
            peer_id,
            online_id,
            addr,
            client_guid,
            mtu,
            state: SessionState::Handshaking,
            loading: LoadingStage::Profile,
            appearance: None,
            username: None,
            connected_at_tick: tick,
            last_activity_tick: tick,
            rate_limiter,
            metrics: PeerMetrics::default(),
        });
        Some(online_id)
    }

    pub fn remove_peer(&mut self, peer: PeerId) -> Option<PeerSession> {
        let session = self.sessions.remove(&peer)?;
        self.free_ids.push(session.online_id);
        Some(session)
    }

    pub fn get(&self, peer: PeerId) -> Option<&PeerSession> {
        self.sessions.get(&peer)
    }

    pub fn get_mut(&mut self, peer: PeerId) -> Option<&mut PeerSession> {
        self.sessions.get_mut(&peer)
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.free_ids.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &PeerSession> {
        self.sessions.values()
    }

    pub(crate) fn in_world(&self) -> impl Iterator<Item = &PeerSession> {
        self.iter().filter(|s| s.state == SessionState::InWorld)
    }
}
