mod binary_builder;
mod build;
mod cache;
mod cli;
mod commands;
mod config;
mod fsutil;
mod gitignore;
mod gitignore_registry;
mod install;
mod lock;
mod project;
mod publish;
mod pypi;
mod python;
mod resolve;
mod self_update;
mod source;
mod ui;
mod venv;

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

    // Prune stale Windows `*.old` sidecars after normal startup only — during
    // self-update the sidecar may still be part of an in-progress swap.
    let is_self_update = matches!(cli.command, Commands::SelfCmd(_) | Commands::Update(_));
    if !is_self_update {
        self_update::cleanup_stale_old_binaries();
    }

    match cli.command {
        Commands::Init(args) => commands::project::init(&args),
        Commands::Show(args) => commands::project::show(&args),
        Commands::Tree(args) => commands::project::tree_project(&args),
        Commands::Export(args) => commands::project::export_requirements(&args),
        Commands::Outdated => commands::project::outdated_project().await,
        Commands::Upgrade(args) => commands::project::upgrade_project(&args.packages).await,
        Commands::Activate => commands::env::activate(),
        Commands::Shell => commands::env::shell(),
        Commands::Which => commands::env::which(),
        Commands::Completions(args) => {
            commands::misc::completions(&args);
            Ok(())
        }
        Commands::Add(args) => commands::project::add(&args).await,
        Commands::Remove(args) => commands::project::remove(&args).await,
        Commands::Sync(args) => {
            if args.offline {
                cache::set_cli_offline(true);
            }
            commands::project::sync(&args).await
        }
        Commands::Run(args) => commands::env::run(&args).await,
        Commands::Tool(args) => commands::env::tool(&args).await,
        Commands::Venv(args) => commands::env::venv_cmd(&args),
        Commands::Lock(args) => {
            if args.offline {
                cache::set_cli_offline(true);
            }
            commands::project::lock_project(args.check).await
        }
        Commands::Python(args) => commands::python::python_cmd(&args).await,
        Commands::Info(args) => commands::misc::info(&args).await,
        Commands::Cache(args) => commands::misc::cache_cmd(&args),
        Commands::Build(args) => commands::package::build_cmd(&args).await,
        Commands::Publish(args) => commands::package::publish_cmd(&args).await,
        Commands::Gitignore(args) => commands::gitignore_cmd::run(&args).await,
        Commands::SelfCmd(args) => match args.action {
            cli::SelfAction::Update(update) => commands::misc::self_update(&update).await,
        },
        Commands::Update(args) => commands::misc::self_update(&args).await,
    }
}
