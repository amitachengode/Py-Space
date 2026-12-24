//! `pyspace build` / `pyspace publish` — project packaging commands.

use anyhow::Result;

use crate::cli::{BuildArgs, PublishArgs};
use crate::commands;
use crate::{binary_builder, build, cache, project as manifest, publish, python as interpreters};

/// Build sdist/wheel artifacts into `dist/` via PEP 517, or a standalone
/// executable with `--binary`.
pub async fn build_cmd(args: &BuildArgs) -> Result<()> {
    if args.binary {
        return binary_build_cmd(args);
    }
    if args.entry.is_some()
        || args.backend.is_some()
        || args.mode.is_some()
        || args.output.is_some()
        || args.auto_install
        || args.no_auto_install
        || args.archive
        || args.checksum
        || args.clean
        || args.dry_run
    {
        anyhow::bail!(
            "binary build options (--entry, --backend, --mode, --output, --archive, --checksum, --clean, --dry-run, --auto-install/--no-auto-install) require --binary"
        );
    }
    let root = manifest::find_project_root(&std::env::current_dir()?)?;
    let p = manifest::parse(&root)?;
    let want_sdist = args.sdist || !args.wheel;
    let want_wheel = args.wheel || !args.sdist;

    let interpreter = interpreters::select_with(
        &root,
        args.python.as_deref().or(p.pyspace.python.as_deref()),
    )?;
    let client = commands::project_client(&root, &p)?;
    let cache_root = commands::cache_root_for(&root, &p);
    let out_dir = args.out_dir.clone().unwrap_or_else(|| root.join("dist"));

    let ctx = build::BuildContext {
        client: &client,
        interpreter: &interpreter,
        env_root: &cache_root.join("build"),
        wheel_cache: &cache::wheels_dir_in(&cache_root),
        mp: None,
    };
    let artifacts = build::build_project(
        &ctx,
        &root,
        &out_dir,
        want_sdist,
        want_wheel,
        &p.project.name,
    )
    .await
    .map_err(|e| anyhow::anyhow!("build failed: {e}"))?;

    for artifact in &artifacts {
        let sha = publish::sha256_file(artifact)
            .map(|s| format!("  sha256:{s}"))
            .unwrap_or_default();
        println!("{} {}{}", crate::ui::ok("+"), artifact.display(), sha);
    }
    Ok(())
}

/// Build a standalone executable with PyInstaller or Nuitka.
fn binary_build_cmd(args: &BuildArgs) -> Result<()> {
    if args.sdist || args.wheel || args.out_dir.is_some() {
        anyhow::bail!("--sdist, --wheel, and --out-dir cannot be combined with --binary");
    }
    let root = manifest::find_project_root(&std::env::current_dir()?)?;
    let p = manifest::parse(&root)?;
    let options = binary_builder::BinaryBuildOptions {
        entry: args.entry.clone(),
        backend: args.backend.unwrap_or_default(),
        mode: args.mode.unwrap_or_default(),
        auto_install: !args.no_auto_install,
        output: args
            .output
            .clone()
            .unwrap_or_else(|| std::path::PathBuf::from("dist/binaries")),
        archive: args.archive,
        checksum: args.checksum,
        clean: args.clean,
        dry_run: args.dry_run,
        python: args.python.clone(),
    };
    let plan = binary_builder::plan_build(&root, &p, &options)?;
    if let Some(warning) = &plan.warning {
        eprintln!("warning: {warning}");
    }
    if args.dry_run {
        for line in binary_builder::render_plan(&plan) {
            println!("{line}");
        }
        return Ok(());
    }
    let result = binary_builder::execute_build(&plan)?;
    println!("{} {}", crate::ui::ok("+"), result.artifact.display());
    if let Some(archive) = &result.archive {
        let sha = result
            .checksum_entries
            .iter()
            .find(|(_, name)| {
                archive
                    .file_name()
                    .is_some_and(|f| f.to_string_lossy() == *name)
            })
            .map(|(hash, _)| format!("  sha256:{hash}"))
            .unwrap_or_default();
        println!("{} {}{}", crate::ui::ok("+"), archive.display(), sha);
    }
    if let Some(checksum) = &result.checksum_file {
        println!("{} {}", crate::ui::ok("+"), checksum.display());
    }
    Ok(())
}

/// Upload `dist/` artifacts to a package index (PyPI legacy API).
pub async fn publish_cmd(args: &PublishArgs) -> Result<()> {
    let root = manifest::find_project_root(&std::env::current_dir()?)?;
    let dist_dir = root.join("dist");
    let paths = publish::collect_artifacts(&dist_dir).map_err(|e| anyhow::anyhow!("{e}"))?;
    let artifacts: Vec<publish::Artifact> = paths
        .iter()
        .map(|p| publish::inspect(p).map_err(|e| anyhow::anyhow!("{e}")))
        .collect::<Result<_, _>>()?;

    let repository = args
        .repository
        .clone()
        .unwrap_or_else(|| publish::DEFAULT_REPOSITORY.to_string());
    publish::validate_repository(&repository).map_err(|e| anyhow::anyhow!("{e}"))?;

    if args.dry_run {
        println!(
            "would upload {} artifact(s) to {repository}:",
            artifacts.len()
        );
        for a in &artifacts {
            println!(
                "  {} {}-{} ({}, pyversion={}, sha256:{})",
                a.path
                    .file_name()
                    .map(|n| n.to_string_lossy())
                    .unwrap_or_default(),
                a.name,
                a.version,
                a.filetype,
                a.pyversion,
                a.sha256.get(..12).unwrap_or(&a.sha256)
            );
        }
        return Ok(());
    }

    let creds = publish::credentials(&repository).map_err(|e| anyhow::anyhow!("{e}"))?;
    let http = reqwest::Client::builder()
        .user_agent(concat!("pyspace/", env!("CARGO_PKG_VERSION")))
        .timeout(std::time::Duration::from_secs(120))
        .build()?;

    for artifact in &artifacts {
        let label = artifact
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| artifact.path.display().to_string());
        match publish::upload(&http, &repository, &creds, artifact).await {
            Ok(body) => {
                let msg = body.lines().next().unwrap_or("ok");
                println!("[{}] {label} — {msg}", crate::ui::ok("+"));
            }
            Err(e) => anyhow::bail!("{e}"),
        }
    }
    Ok(())
}
