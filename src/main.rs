mod cli;

use anyhow::Result;
use clap::Parser;
use cli::Commands;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = cli::Cli::parse();

    match cli.command {
        Commands::Init(args) => cli::stub("init", &args),
        Commands::Add(args) => cli::stub("add", &args),
        Commands::Remove(args) => cli::stub("remove", &args),
        Commands::Sync(args) => cli::stub("sync", &args),
        Commands::Run(args) => cli::run_stub(&args),
        Commands::Venv(args) => cli::stub("venv", &args),
        Commands::Lock(args) => cli::stub("lock", &args),
    }
}
