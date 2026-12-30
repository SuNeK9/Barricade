use std::error::Error;
use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use knox_protocol::TARGET_BUILD;
use knox_server::BoundServer;
use knox_server::config::ServerConfig;
use tokio::sync::watch;
use tracing::info;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    version,
    about = "Knoxframe UDP server for Project Zomboid Build 42.23"
)]
struct Cli {
    /// Load settings from a TOML file.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Override the configured bind address.
    #[arg(long, value_name = "ADDR")]
    bind: Option<SocketAddr>,
    /// Load the vanilla Muldraugh map, spawnpoints and item catalog.
    #[arg(long, value_name = "PATH")]
    game_dir: Option<PathBuf>,
    /// Override the directory for world.knoxdb.
    #[arg(long, value_name = "PATH")]
    save_dir: Option<PathBuf>,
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

    let mut config = ServerConfig::load(cli.config.as_deref(), cli.bind)?;
    if let Some(path) = cli.game_dir {
        config.game_dir = Some(path);
    }
    if let Some(path) = cli.save_dir {
        config.save_dir = path;
    }
    let bound = BoundServer::bind(config).await?;
    info!(build = %TARGET_BUILD, local_addr = %bound.local_addr(), "knox-server listening on UDP");
    let (shutdown, signal) = watch::channel(false);
    let runner = bound.run(signal);
    tokio::pin!(runner);
    let summary = tokio::select! {
        summary = &mut runner => summary,
        result = tokio::signal::ctrl_c() => {
            shutdown.send_replace(true);
            let summary = runner.await;
            result?;
            summary
        }
    };
    if let Some(error) = summary.save_error {
        return Err(error.into());
    }
    info!(?summary, "knox-server stopped");
    Ok(())
}
