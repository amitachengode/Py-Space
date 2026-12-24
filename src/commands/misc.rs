//! Miscellaneous commands: `info`, `cache`, `completions`.

use anyhow::Result;

use super::human_bytes;
use crate::cache;
use crate::cli;
use crate::pypi;

pub(crate) async fn self_update(args: &cli::UpdateArgs) -> Result<()> {
    let options = crate::self_update::UpdateOptions {
        check: args.check,
        channel: args.channel,
        target: args.target.clone(),
        force: args.force,
        offline: args.offline || cache::offline_mode(),
        dry_run: args.dry_run,
    };
    crate::self_update::run(options).await.map_err(Into::into)
}

pub(crate) async fn info(args: &cli::InfoArgs) -> Result<()> {
    use pypi::MetadataSource;
    // `info` works outside a project — no manifest needed.
    let client =
        pypi::PyPiClient::new(args.index_url.clone())?.with_metadata_cache(cache::metadata_dir());
    let meta = MetadataSource::package_metadata(&client, &args.package).await?;
    println!("name: {}", meta.name);
    println!("versions: {}", meta.releases.len());
    let versions = meta.versions_desc();
    for version in versions.iter().take(10) {
        let files = &meta.releases[*version];
        let wheels = files
            .iter()
            .filter(|f| f.packagetype == "bdist_wheel")
            .count();
        println!("  {version}  ({} files, {wheels} wheels)", files.len());
    }
    if versions.len() > 10 {
        println!("  ... and {} more", versions.len() - 10);
    }
    if let Some(latest) = meta.latest_version() {
        println!("latest: {latest}");
        let files = &meta.releases[latest];
        for f in files.iter().take(5) {
            let rp = f.requires_python.as_deref().unwrap_or("any");
            println!("  {}  requires-python: {rp}", f.filename);
        }
    }
    if !meta.requires_dist.is_empty() {
        println!("requires-dist (latest):");
        for dep in &meta.requires_dist {
            println!("  - {dep}");
        }
    }
    Ok(())
}

pub(crate) fn cache_cmd(args: &cli::CacheArgs) -> Result<()> {
    match args.action {
        cli::CacheAction::Clean => {
            let freed = cache::clean()?;
            println!("Cache cleaned ({} freed)", human_bytes(freed));
        }
        cli::CacheAction::Status => {
            let (wheels, total, bytes) = cache::stats();
            println!("cache: {}", cache::root().display());
            println!("  wheels: {wheels}");
            println!("  entries: {total}");
            println!("  size: {}", human_bytes(bytes));
        }
        cli::CacheAction::Dir => {
            println!("{}", cache::root().display());
        }
        cli::CacheAction::Prune => {
            let stats = cache::prune()?;
            println!(
                "Cache pruned ({} entries, {} freed)",
                stats.removed,
                human_bytes(stats.freed)
            );
        }
    }
    Ok(())
}

pub(crate) fn completions(args: &cli::CompletionsArgs) -> Result<()> {
    use clap::CommandFactory;
    let mut cmd = cli::Cli::command();
    let name = cmd.get_name().to_string();
    clap_complete::generate(args.shell, &mut cmd, name, &mut std::io::stdout());
    Ok(())
}
