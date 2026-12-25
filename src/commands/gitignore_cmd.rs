//! `pyspace gitignore {sync,status,apply}` command implementation.

use anyhow::Result;

use crate::cli;
use crate::{gitignore, project};

pub(crate) async fn run(args: &cli::GitignoreArgs) -> Result<()> {
    match &args.action {
        cli::GitignoreAction::Sync => sync().await,
        cli::GitignoreAction::Status => {
            status();
            Ok(())
        }
        cli::GitignoreAction::Apply { dry_run } => apply(*dry_run).await,
    }
}

async fn sync() -> Result<()> {
    let (rules, source) = crate::gitignore_registry::resolve_rules(true).await;
    let status = crate::gitignore_registry::status();
    if source == "remote" || source.starts_with("cache (304") {
        println!("gitignore registry synced");
    } else {
        println!("gitignore registry sync incomplete");
    }
    println!("source: {source}");
    println!("cache: {}", status.cache_dir.display());
    if let Some(etag) = status.etag {
        println!("etag: {etag}");
    }
    if let Some(ts) = status.fetched_at {
        println!("fetched_at_unix: {ts}");
    }
    println!("packages: {}", rules.packages.len());
    println!("aliases: {}", rules.aliases.len());
    Ok(())
}

fn status() {
    let status = crate::gitignore_registry::status();
    println!("cache: {}", status.cache_dir.display());
    println!("source: {}", status.source);
    println!("fresh: {}", status.fresh);
    println!("etag: {}", status.etag.unwrap_or_else(|| "(none)".into()));
    println!(
        "fetched_at_unix: {}",
        status
            .fetched_at
            .map(|v| v.to_string())
            .unwrap_or_else(|| "(never)".into())
    );
    println!("packages: {}", status.packages_count);
    println!("aliases: {}", status.aliases_count);
    println!(
        "offline_mode: {}",
        crate::gitignore_registry::offline_mode()
    );
    println!(
        "disabled_by_env: {}",
        crate::gitignore_registry::disabled_by_env()
    );

    if let Ok(cwd) = std::env::current_dir()
        && let Ok(root) = project::find_project_root(&cwd)
    {
        let sections = gitignore::managed_package_sections(&root);
        println!("project: {}", root.display());
        if sections.is_empty() {
            println!("managed_packages: (none)");
        } else {
            println!("managed_packages:");
            for (pkg, patterns) in sections {
                println!("  - {pkg}: {}", patterns.join(", "));
            }
        }
    }
}

async fn apply(dry_run: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let manifest = project::load(&cwd)?;
    let cfg = manifest.pyspace.gitignore.config();
    let disabled = crate::gitignore_registry::disabled_by_env() || !cfg.enabled;
    let has_git = root.join(".git").exists();
    let has_gitignore = root.join(".gitignore").exists();

    if disabled {
        println!("gitignore management disabled by config/env");
        return Ok(());
    }
    if !has_gitignore && (!has_git || !cfg.create_if_missing) {
        println!("no .gitignore to update (not a git repo or create_if_missing=false)");
        return Ok(());
    }

    let (rules, source) = crate::gitignore_registry::resolve_rules(false).await;
    let (add, remove) = super::planned_gitignore_changes(&root, &manifest, &rules);

    if dry_run {
        println!("source: {source}");
        if add.is_empty() {
            println!("would add: (none)");
        } else {
            println!("would add/update managed sections:");
            for (pkg, pats) in &add {
                println!("  - {pkg}: {}", pats.join(", "));
            }
        }
        if remove.is_empty() {
            println!("would remove: (none)");
        } else {
            println!(
                "would remove orphaned managed sections: {}",
                remove.join(", ")
            );
        }
        return Ok(());
    }

    let base_extra = super::gitignore_extras(&root, &super::locked_package_names(&root));
    let result = gitignore::ensure_with_sections(&root, &base_extra, &add, &remove)?;
    println!("source: {source}");
    if result.added.is_empty() && result.removed.is_empty() && !result.changed {
        println!(".gitignore already up to date");
    } else {
        println!(
            "Updated .gitignore (+{} / -{} entries)",
            result.added.len(),
            result.removed.len()
        );
    }
    Ok(())
}
