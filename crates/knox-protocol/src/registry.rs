use std::collections::{HashMap, hash_map::Entry};

use crate::{PacketId, ProtocolError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionPolicy {
    ClientToServerOnly,
    ServerToClientOnly,
    Bidirectional,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthPolicy {
    PreAuthAllowed,
    AuthenticatedOnly,
    InWorldOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketDescriptor {
    pub id: PacketId,
    pub name: &'static str,
    pub direction: DirectionPolicy,
    pub auth: AuthPolicy,
    pub max_payload_bytes: usize,
    pub rate_cost: u32,
}

impl PacketDescriptor {
    pub const fn new(
        id: PacketId,
        name: &'static str,
        direction: DirectionPolicy,
        auth: AuthPolicy,
        max_payload_bytes: usize,
    ) -> Self {
        Self {
            id,
            name,
            direction,
            auth,
            max_payload_bytes,
            rate_cost: 1,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum IncomingPacketPolicy<'a> {
    Allowed(&'a PacketDescriptor),
    UnknownObserved,
    Rejected(ProtocolError),
}

/// Strict by default. Observation never grants permission to dispatch an unknown packet.
#[derive(Debug, Default)]
pub struct PacketRegistry {
    packets: HashMap<PacketId, PacketDescriptor>,
    allow_unknown: bool,
}

impl PacketRegistry {
    /// Payload limits on bidirectional packets apply to the incoming (client) side.
    pub fn build_42_23_default(allow_unknown: bool) -> Self {
        use crate::packet_id::*;
        use crate::packets::{LoginRequest, MAX_REGION_BYTES};
        use AuthPolicy::{AuthenticatedOnly, PreAuthAllowed};
        use DirectionPolicy::{Bidirectional, ClientToServerOnly, ServerToClientOnly};
        let mut registry = Self::new(allow_unknown);
        for (id, name, direction, max_payload_bytes, rate_cost) in [
            (
                LOGIN,
                "Login",
                ClientToServerOnly,
                LoginRequest::MAX_BYTES,
                8,
            ),
            (
                LOGIN_QUEUE_REQUEST,
                "LoginQueueRequest",
                Bidirectional,
                0,
                1,
            ),
            (LOGIN_QUEUE_DONE, "LoginQueueDone", Bidirectional, 8, 1),
            (
                LOAD_PLAYER_PROFILE,
                "LoadPlayerProfile",
                Bidirectional,
                1,
                1,
            ),
            (REQUEST_DATA, "RequestData", Bidirectional, 2, 2),
            (TIME_SYNC, "TimeSync", Bidirectional, 16, 1),
            (SYNC_CLOCK, "SyncClock", ServerToClientOnly, 9, 1),
            (
                SPAWN_REGION,
                "SpawnRegion",
                ServerToClientOnly,
                MAX_REGION_BYTES,
                1,
            ),
            (
                ISO_REGION_CLIENT_REQUEST_FULL_UPDATE,
                "IsoRegionClientRequestFullUpdate",
                ClientToServerOnly,
                0,
                1,
            ),
            (FISHING_DATA, "FishingData", Bidirectional, 0, 1),
            (RADIO_SERVER_DATA, "RadioServerData", Bidirectional, 0, 1),
        ] {
            let auth = if id == LOGIN {
                PreAuthAllowed
            } else {
                AuthenticatedOnly
            };
            registry.packets.insert(
                id,
                PacketDescriptor {
                    id,
                    name,
                    direction,
                    auth,
                    max_payload_bytes,
                    rate_cost,
                },
            );
        }
        registry
    }

    pub fn new(allow_unknown: bool) -> Self {
        Self {
            allow_unknown,
            ..Self::default()
        }
    }

    pub fn register(&mut self, desc: PacketDescriptor) -> Result<(), &'static str> {
        if desc.rate_cost == 0 {
            return Err("packet rate cost must be positive");
        }
        match self.packets.entry(desc.id) {
            Entry::Vacant(slot) => {
                slot.insert(desc);
                Ok(())
            }
            Entry::Occupied(_) => Err("duplicate packet ID"),
        }
    }

    pub fn get(&self, id: PacketId) -> Option<&PacketDescriptor> {
        self.packets.get(&id)
    }

    pub fn len(&self) -> usize {
        self.packets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }

    pub fn validate_incoming(
        &self,
        id: PacketId,
        payload_len: usize,
        is_authenticated: bool,
        is_in_world: bool,
    ) -> IncomingPacketPolicy<'_> {
        use IncomingPacketPolicy::{Allowed, Rejected, UnknownObserved};
        let Some(desc) = self.get(id) else {
            return if self.allow_unknown {
                UnknownObserved
            } else {
                Rejected(ProtocolError::UnknownPacketId(id.0))
            };
        };
        if desc.direction == DirectionPolicy::ServerToClientOnly {
            return Rejected(ProtocolError::InvalidDirection { packet_id: id.0 });
        }
        if payload_len > desc.max_payload_bytes {
            return Rejected(ProtocolError::PayloadTooLarge {
                packet_id: id.0,
                len: payload_len,
                max: desc.max_payload_bytes,
            });
        }
        let authorized = match desc.auth {
            AuthPolicy::PreAuthAllowed => true,
            AuthPolicy::AuthenticatedOnly => is_authenticated,
            AuthPolicy::InWorldOnly => is_authenticated && is_in_world,
        };
        if !authorized {
            return Rejected(ProtocolError::UnauthenticatedPacket { packet_id: id.0 });
        }
        Allowed(desc)
    }
}
