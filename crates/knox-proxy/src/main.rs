//! Command-line interface for capture and inspection.

use std::error::Error;
use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use knox_core::BuildVersion;
// TZ-02 connects the CLI to the async transport.
use knox_raknet as _;

#[derive(Parser)]
#[command(version, about = "Knoxframe capture and inspection CLI (stub)")]
enum Cli {
    /// Validate recorder arguments without opening sockets or writing a capture.
    Run {
        #[arg(long)]
        listen: SocketAddr,
        #[arg(long)]
        upstream: SocketAddr,
        #[arg(long)]
        capture_dir: PathBuf,
    },
    /// Accept a capture path without reading it.
    Inspect { capture_file: PathBuf },
}

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    Cli::parse();
    tracing_subscriber::fmt().try_init()?;
    tracing::info!(build = %BuildVersion::PZ_42_23, "knox-proxy stub ready");
    Ok(())
}
