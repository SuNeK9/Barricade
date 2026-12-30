use std::net::SocketAddr;
use std::time::Duration;

use barricade_raknet::{RakNetConfig, RakNetError, RakNetServer};
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use tracing::{debug, warn};

use crate::chunks::ChunkProvider;
use crate::config::{ConfigError, ServerConfig};
use crate::engine::{EngineSummary, SHUTDOWN_GRACE, ServerCommand, ServerEngine};
use crate::storage::StorageError;

#[derive(Debug, Error)]
pub enum ServerError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error(transparent)]
    Transport(#[from] RakNetError),
    #[error("loading vanilla game data: {0}")]
    Catalog(#[from] barricade_formats::FormatError),
    #[error("building login data: {0}")]
    Bootstrap(#[from] barricade_protocol::ProtocolError),
}

pub fn build_raknet_config(config: &ServerConfig) -> RakNetConfig {
    // Leave room for the engine to count rejections and enforce per-frame strikes.
    RakNetConfig {
        bind_addr: config.bind_addr,
        max_connections: config.max_players.saturating_add(4),
        max_packets_per_sec_per_peer: config
            .max_packets_per_sec
            .saturating_mul(2)
            .max(config.max_packets_per_sec),
        ..RakNetConfig::default()
    }
}

pub struct BoundServer {
    transport: RakNetServer,
    engine: ServerEngine,
}

impl BoundServer {
    pub async fn bind(config: ServerConfig) -> Result<Self, ServerError> {
        let transport_config = build_raknet_config(&config);
        let engine = ServerEngine::new(config)?;
        let transport = RakNetServer::bind(transport_config).await?;
        Ok(Self { transport, engine })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.transport.local_addr()
    }

    pub fn set_chunk_provider(&mut self, provider: impl ChunkProvider + 'static) {
        self.engine.set_chunk_provider(provider);
    }

    pub fn set_loot_tables(&mut self, tables: Option<barricade_formats::LootTables>) {
        self.engine.set_loot_tables(tables);
    }

    pub async fn run(self, shutdown: watch::Receiver<bool>) -> EngineSummary {
        let (handle, events) = self.transport.spawn();
        let (tx, mut commands) = mpsc::channel(4096);
        let sender = handle.clone();
        let mut forwarder = tokio::spawn(async move {
            while let Some(command) = commands.recv().await {
                let (peer, result) = match command {
                    ServerCommand::Send(packet) => {
                        // The reliable TX window has 512 slots. An ACK frees a slot; a
                        // peer that never ACKs must not stall the other connections.
                        let result = timeout(SHUTDOWN_GRACE, async {
                            loop {
                                match sender.send(packet.clone()).await {
                                    Err(RakNetError::RateLimited) => {
                                        tokio::time::sleep(Duration::from_millis(2)).await
                                    }
                                    result => break result,
                                }
                            }
                        })
                        .await;
                        let result = match result {
                            Ok(result) => result,
                            Err(_) => {
                                sender
                                    .disconnect(
                                        packet.peer,
                                        barricade_raknet::DisconnectReason::TimedOut,
                                    )
                                    .await
                            }
                        };
                        (packet.peer, result)
                    }
                    ServerCommand::Disconnect { peer, reason } => {
                        (peer, sender.disconnect(peer, reason).await)
                    }
                };
                if let Err(error) = result {
                    debug!(peer_id = peer.0, %error, "RakNet command failed");
                }
            }
        });

        // The engine drops the only sender after queuing its final disconnects.
        let summary = self.engine.run(events, tx, shutdown).await;
        match timeout(SHUTDOWN_GRACE, &mut forwarder).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!(%error, "RakNet command forwarder failed"),
            Err(_) => {
                forwarder.abort();
                warn!("timed out flushing RakNet commands");
            }
        }
        if !handle.shutdown_and_wait(Duration::from_secs(1)).await {
            warn!("timed out waiting for RakNet shutdown");
        }
        summary
    }
}
