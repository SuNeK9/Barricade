use std::time::Instant;

use knox_core::{ChannelId, PeerId, Reliability};
use knox_formats::ItemCatalog;
use knox_protocol::packets::*;
use knox_protocol::{GamePacketFrame, ProtocolError, TARGET_BUILD, WireEnvelope, packet_id};
use knox_raknet::OutboundPacket;
use tracing::{debug, info, warn};

use crate::ServerError;
use crate::config::{ConfigError, ServerConfig};
use crate::engine::ServerCommand;
use crate::session::{LoadingStage, SessionManager, SessionState};

pub(crate) struct ProtocolHandler {
    started: Instant,
    bootstrap: Vec<GamePacketFrame>,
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
        let details = if let Some(root) = &config.game_dir {
            let report = ItemCatalog::load_dir(&root.join("media/scripts"))?;
            let mut names = report
                .catalog
                .iter()
                .filter(|(_, item)| item.module == "Base")
                .map(|(_, item)| item.short_name.as_str())
                .peekable();
            if names.peek().is_none() {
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
            connection_details(config.max_players, names)?
        } else {
            connection_details(
                config.max_players,
                [
                    "Apple",
                    "Axe",
                    "Bandage",
                    "BaseballBat",
                    "BerryGeneric1",
                    "Hammer",
                    "MushroomGeneric5",
                    "WaterBottle",
                ],
            )?
        };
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
            started: Instant::now(),
            bootstrap,
        })
    }

    pub fn dispatch(
        &self,
        sessions: &mut SessionManager,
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
                // No immediate reply in M1. IsoRegionServerPacket follows terrain requests.
                return Ok(Vec::new());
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
                KeepAlivePing::decode(body)?;
                KeepAlivePing { loading_time_ms: 0 }.encode()?
            }
            TIME_SYNC => {
                let request = SyncClockPacket::decode(body)?;
                let server_ns = i64::try_from(self.started.elapsed().as_nanos())
                    .map_err(|_| ProtocolError::InvalidField("server clock"))?;
                SyncClockPacket {
                    client_ns: request.client_ns,
                    server_ns,
                }
                .encode()?
            }
            _ => return Ok(Vec::new()), // custom registry entries
        };
        Ok(vec![send(peer, WireEnvelope::Game(reply))])
    }
}

fn send(peer: PeerId, envelope: WireEnvelope) -> ServerCommand {
    use packet_id::*;
    let reliability = match &envelope {
        WireEnvelope::Game(frame)
            if matches!(
                frame.id,
                SPAWN_REGION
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
