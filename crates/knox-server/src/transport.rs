use std::net::SocketAddr;

use knox_raknet::{RakNetConfig, RakNetError, RakNetServer};
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use tokio::time::timeout;
use tracing::{debug, warn};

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
    #[error("loading vanilla scripts: {0}")]
    Catalog(#[from] knox_formats::FormatError),
    #[error("building login data: {0}")]
    Bootstrap(#[from] knox_protocol::ProtocolError),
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

    pub async fn run(self, shutdown: watch::Receiver<bool>) -> EngineSummary {
        let (handle, events) = self.transport.spawn();
        let (tx, mut commands) = mpsc::channel(256);
        let sender = handle.clone();
        let mut forwarder = tokio::spawn(async move {
            while let Some(command) = commands.recv().await {
                let (peer, result) = match command {
                    ServerCommand::Send(packet) => (packet.peer, sender.send(packet).await),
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
        handle.shutdown();
        summary
    }
}
