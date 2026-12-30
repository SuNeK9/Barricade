use std::error::Error;
use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use knox_protocol::TARGET_BUILD;
use knox_server::config::ServerConfig;
use knox_server::engine::ServerEngine;
use tokio::sync::{mpsc, watch};
use tracing::info;
use tracing_subscriber::EnvFilter;
// Keep the format boundary available until the server loads world data.
use knox_formats as _;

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

    let config = ServerConfig::load(cli.config.as_deref(), cli.bind)?;
    info!(build = %TARGET_BUILD, ?config, "knox-server started; networking disabled");
    let engine = ServerEngine::new(config)?;
    let (shutdown, signal) = watch::channel(false);
    // Pending TZ-04: bind knox_raknet::RakNetServer after worktree merge
    let (_tx_events, rx_events) = mpsc::channel(256);
    let (tx_commands, _rx_commands) = mpsc::channel(256);
    let runner = engine.run(rx_events, tx_commands, signal);
    tokio::pin!(runner);
    let summary = tokio::select! {
        summary = &mut runner => summary,
        result = tokio::signal::ctrl_c() => {
            shutdown.send(true)?;
            let summary = runner.await;
            result?;
            summary
        }
    };
    info!(?summary, "knox-server stopped");
    Ok(())
}
