use std::error::Error;
use std::fs;
use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use knox_protocol::TARGET_BUILD;
use knox_raknet::RakNetConfig;
use serde::{Deserialize, Serialize};
use tracing::info;
use tracing_subscriber::EnvFilter;
// Keep the format boundary available until the server loads world data.
use knox_formats as _;

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct ServerConfig {
    bind_addr: SocketAddr,
    max_players: usize,
    tick_rate_hz: u32,
    world_name: String,
    save_dir: PathBuf,
    server_name: String,
    max_packets_per_sec: u32,
}

impl Default for ServerConfig {
    fn default() -> Self {
        let transport = RakNetConfig::default();
        Self {
            bind_addr: transport.bind_addr,
            max_players: transport.max_connections,
            tick_rate_hz: 20,
            world_name: "knoxframe".into(),
            save_dir: "data/world".into(),
            server_name: "Knoxframe".into(),
            max_packets_per_sec: transport.max_packets_per_sec_per_peer,
        }
    }
}

#[derive(Parser)]
#[command(
    version,
    about = "Knoxframe server bootstrap for Project Zomboid Build 42.23"
)]
struct Cli {
    /// Load settings from a TOML file.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Override the configured bind address.
    #[arg(long, value_name = "ADDR")]
    bind: Option<SocketAddr>,
    /// Set a tracing filter, e.g. info,knox_server=debug.
    #[arg(long, value_name = "FILTER", default_value = "info")]
    log_level: String,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let cli = Cli::parse();
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_new(cli.log_level)?)
        .try_init()?;

    let mut config = match cli.config {
        Some(path) => {
            let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
        }
        None => ServerConfig::default(),
    };
    if let Some(addr) = cli.bind {
        config.bind_addr = addr;
    }

    info!(build = %TARGET_BUILD, ?config, "knox-server started; networking disabled");
    tokio::signal::ctrl_c().await?;
    info!("knox-server stopped");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_round_trips_through_toml() {
        let config = ServerConfig::default();
        assert_eq!(config.bind_addr.to_string(), "127.0.0.1:16261");
        assert_eq!(config.max_players, 32);
        assert_eq!(config.max_packets_per_sec, 300);
        let encoded = toml::to_string(&config).unwrap();
        assert_eq!(toml::from_str::<ServerConfig>(&encoded).unwrap(), config);
    }

    #[test]
    fn partial_config_keeps_unspecified_defaults() {
        let config: ServerConfig = toml::from_str("max_players = 8").unwrap();
        assert_eq!(
            config,
            ServerConfig {
                max_players: 8,
                ..ServerConfig::default()
            }
        );
        assert!(toml::from_str::<ServerConfig>("max_player = 8").is_err());
    }
}
