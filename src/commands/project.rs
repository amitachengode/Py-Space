//! Project-manifest and dependency-lifecycle commands: `init`, `show`,
//! `add`, `remove`, `lock`, `sync`, `tree`, `export`, `outdated`,
//! `upgrade`.

use anyhow::Result;
use futures_util::StreamExt;

use super::{cache_root_for, ensure_venv, gitignore_extras, project_client, source_dir};
use crate::cli;
use crate::{build, cache, gitignore, install, lock, project, pypi, python, source, ui, venv};

pub(crate) fn init(args: &cli::InitArgs) -> Result<()> {
    let name = args.name.clone().unwrap_or_else(|| {
        std::env::current_dir()
            .ok()
            .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "project".to_string())
    });
    let cwd = std::env::current_dir()?;
    // Pin .python-version to the interpreter that would actually be
    // selected, so the file never claims a version we can't use.
    let python_version = python::select(&cwd)
        .map(|i| format!("{}.{}", i.version.major, i.version.minor))
        .unwrap_or_else(|_| "3.12".to_string());
    let path = project::init(&cwd, &name, &python_version)?;
    // Respect config/env; default config enables management.
    let should_manage = project::load(&cwd)
        .map(|p| super::should_manage_gitignore(&cwd, &p))
        .unwrap_or_else(|_| cwd.join(".git").exists() || cwd.join(".gitignore").exists());
    if should_manage {
        gitignore::ensure(&cwd, &gitignore_extras(&cwd, &[]))?;
    }
    println!("Created {}", path.display());
    Ok(())
}

pub(crate) fn show(_args: &cli::ShowArgs) -> Result<()> {
    let project = project::load(&std::env::current_dir()?)?;
    println!("name: {}", project.project.name);
    println!(
        "version: {}",
        project.project.version.as_deref().unwrap_or("(none)")
    );
    println!("root: {}", project.root.display());
    println!("manifest: {}", project.manifest_path.display());
    println!(
        "python: {}",
        project.pyspace.python.as_deref().unwrap_or("(default)")
    );
    println!("dependencies: {}", project.project.dependencies.len());
    for dep in &project.project.dependencies {
        println!("  - {dep}");
    }
    for (group, deps) in &project.project.optional_dependencies {
        println!("optional[{group}]:");
        for dep in deps {
            println!("  - {dep}");
        }
    }
    if !project.pyspace.dev_dependencies.is_empty() {
        println!("dev-dependencies:");
        for dep in &project.pyspace.dev_dependencies {
            println!("  - {dep}");
        }
    }
    Ok(())
}

pub(crate) async fn add(args: &cli::AddArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    // Bare paths and git+ URLs become PEP 508 direct references
    // (`name @ file:local`, `name @ git+https://...`).
    let package_arg = if source::looks_like_path(&args.package) {
        source::path_requirement(&args.package, &cwd, &root)?.ok_or_else(|| {
            anyhow::anyhow!(
                "`{}` is not a Python project directory (needs pyproject.toml)",
                args.package
            )
        })?
    } else if args.package.starts_with("git+") {
        let p = project::load(&cwd)?;
        let cache_root = cache_root_for(&root, &p);
        source::git_requirement(&args.package, &cache_root)?
    } else {
        args.package.clone()
    };
    // Validate the requirement parses before touching the manifest.
    let req: pep508_rs::Requirement = pep508_rs::Requirement::parse(&package_arg, &cwd)
        .map_err(|e| anyhow::anyhow!("invalid requirement: {e}"))?;
    let python_spec = project::load(&cwd)?.pyspace.python.clone();
    if args.dry_run {
        println!(
            "would add `{}` ({}) to {}",
            req,
            if args.dev {
                "dev-dependencies"
            } else {
                "dependencies"
            },
            root.join("pyproject.toml").display()
        );
        if !args.no_gitignore {
            let pkg_name = crate::gitignore_registry::strip_specifier(&package_arg);
            println!("would update .gitignore rules for `{pkg_name}` (if configured)");
        }
        return Ok(());
    }
    ensure_venv(&root, python_spec.as_deref())?;
    // Snapshot the manifest so a failed lock/sync can roll the edit
    // back without touching pre-existing entries for the same
    // package (remove_dependency would delete those too).
    let manifest_backup = std::fs::read_to_string(root.join("pyproject.toml"))?;
    project::add_dependency(&root, &package_arg, args.dev)?;
    println!(
        "Added `{}` to {}",
        package_arg,
        if args.dev {
            "dev-dependencies"
        } else {
            "dependencies"
        }
    );
    // If locking/syncing fails, roll the manifest edit back so a
    // bad requirement doesn't leave pyproject.toml permanently
    // broken.
    let result = async {
        lock_project().await?;
        sync_project(false, false).await
    }
    .await;
    if let Err(e) = result {
        if let Err(rollback) = std::fs::write(root.join("pyproject.toml"), &manifest_backup) {
            return Err(anyhow::anyhow!(
                "add failed: {e}; ALSO failed to roll back pyproject.toml: {rollback}"
            ));
        }
        return Err(e.context("add failed; manifest edit rolled back"));
    }
    if !args.no_gitignore {
        let pkg_name = crate::gitignore_registry::strip_specifier(&package_arg);
        // Best-effort: never fail a successful add because registry is unavailable.
        super::apply_package_gitignore_rules(&root, &[pkg_name], false).await;
    }
    Ok(())
}

pub(crate) async fn remove(args: &cli::RemoveArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    if args.dry_run {
        let p = project::load(&cwd)?;
        let target = pypi::normalize_name(&args.package);
        let hits: Vec<&str> = p
            .project
            .dependencies
            .iter()
            .map(String::as_str)
            .chain(p.pyspace.dev_dependencies.iter().map(String::as_str))
            .filter(|s| project::requirement_name(s) == target)
            .collect();
        if hits.is_empty() {
            println!("`{}` not found in manifest", args.package);
        } else {
            println!(
                "would remove {} entr{} from {}",
                hits.len(),
                if hits.len() == 1 { "y" } else { "ies" },
                root.join("pyproject.toml").display()
            );
            for h in hits {
                println!("  {h}");
            }
            println!("then re-lock and sync .venv");
            if !args.keep_gitignore {
                println!(
                    "would remove managed .gitignore section for `{}` (if present)",
                    args.package
                );
            }
        }
        return Ok(());
    }
    let removed = project::remove_dependency(&root, &args.package)?;
    if removed == 0 {
        println!("`{}` not found in manifest", args.package);
        return Ok(());
    }
    let python_spec = project::load(&cwd)?.pyspace.python.clone();
    ensure_venv(&root, python_spec.as_deref())?;
    println!(
        "Removed `{}` ({} entr{})",
        args.package,
        removed,
        if removed == 1 { "y" } else { "ies" }
    );
    lock_project().await?;
    sync_project(false, false).await?;
    if !args.keep_gitignore {
        // Reconcile removes orphaned managed sections while keeping shared patterns.
        super::reconcile_project_gitignore(&root).await;
    }
    Ok(())
}

pub(crate) async fn sync(args: &cli::SyncArgs) -> Result<()> {
    sync_project(args.dry_run, args.locked).await?;
    if !args.dry_run {
        let cwd = std::env::current_dir()?;
        let root = project::find_project_root(&cwd)?;
        // Best-effort reconcile: adds missing rules for manifest deps and removes orphaned sections.
        super::reconcile_project_gitignore(&root).await;
    }
    Ok(())
}

/// Resolve project deps and write `pyspace.lock`.
pub(crate) async fn lock_project() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let project = project::load(&cwd)?;
    let root = project::find_project_root(&cwd)?;
    let interpreter = python::select_with(&root, project.pyspace.python.as_deref())?;
    let client = project_client(&root, &project)?;
    let mut reqs = project.project.dependencies.clone();
    reqs.extend(project.pyspace.dev_dependencies.iter().cloned());
    let cache_root = cache_root_for(&root, &project);
    let resolution =
        source::resolve_with_sources(&client, &reqs, &interpreter.version, &root, &cache_root)
            .await?;
    let lockfile = lock::from_resolution(&resolution, project.project.requires_python.clone());
    let path = lock::write(&lockfile, &root)?;
    println!(
        "Wrote {} with {} packages",
        path.display(),
        lockfile.package.len()
    );
    Ok(())
}

/// Install everything in `pyspace.lock` into `.venv`.
pub(crate) async fn sync_project(dry_run: bool, locked: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let manifest = project::load(&cwd)?;
    let python_spec = manifest.pyspace.python.clone();
    let lockfile = lock::read(&root)?;
    // `--locked` is a verification mode: check freshness before the
    // dry-run return and before any filesystem writes.
    if locked {
        let mut reqs = manifest.project.dependencies.clone();
        reqs.extend(manifest.pyspace.dev_dependencies.iter().cloned());
        let interpreter = python::select_with(&root, python_spec.as_deref())?;
        let client = project_client(&root, &manifest)?;
        let cache_root = cache_root_for(&root, &manifest);
        let resolution =
            source::resolve_with_sources(&client, &reqs, &interpreter.version, &root, &cache_root)
                .await?;
        let expected = lock::from_resolution(&resolution, manifest.project.requires_python.clone());
        let fresh = expected.semantically_eq(&lockfile);
        if !fresh {
            anyhow::bail!("pyspace.lock is out of date — run `pyspace lock`");
        }
        println!("lockfile is up to date");
    }
    if dry_run {
        // Only report what a real sync would still install — packages
        // already present in .venv are skipped by the installer.
        let site_packages = if venv::exists(&root) {
            install::site_packages(&venv::venv_path(&root)).ok()
        } else {
            None
        };
        let pending: Vec<_> = lockfile
            .package
            .iter()
            .filter(|p| {
                // Path/git sources are rebuilt on every real sync, so they
                // are never "already up to date".
                p.source.is_some()
                    || site_packages
                        .as_ref()
                        .is_none_or(|sp| !install::is_installed(sp, &p.name, &p.version))
            })
            .collect();
        if pending.is_empty() {
            println!("all {} packages up to date", lockfile.package.len());
            return Ok(());
        }
        println!("would install {} packages:", pending.len());
        for pkg in pending {
            println!("  {} == {}", pkg.name, pkg.version);
        }
        return Ok(());
    }
    ensure_venv(&root, python_spec.as_deref())?;
    let venv_root = venv::venv_path(&root);
    let site_packages = install::site_packages(&venv_root)?;
    let venv_bin = venv_root.join("bin");
    let client = project_client(&root, &manifest)?;
    let cache_root = cache_root_for(&root, &manifest);
    let cache_dir = cache::wheels_dir_in(&cache_root);
    let interpreter = python::describe(&venv_root.join("bin/python"))
        .ok()
        .or_else(|| python::select_with(&root, None).ok())
        .ok_or_else(|| anyhow::anyhow!("no interpreter for install"))?;

    // Package-level progress; per-file download bars join the same
    // MultiProgress so they render together instead of fighting.
    use std::io::IsTerminal;
    let mp = std::io::stderr()
        .is_terminal()
        .then(indicatif::MultiProgress::new);
    let pkg_pb = mp.as_ref().map(|m| {
        let pb = m.add(indicatif::ProgressBar::new(lockfile.package.len() as u64));
        pb.set_style(
            indicatif::ProgressStyle::with_template(
                "{msg:<24}{bar:30.green/black.bright} {pos}/{len}",
            )
            .unwrap_or_else(|_| indicatif::ProgressStyle::default_bar())
            .progress_chars("--"),
        );
        pb.set_message("installing");
        pb
    });
    let print_line = |line: String| match &mp {
        Some(m) => {
            let _ = m.println(line);
        }
        None => println!("{line}"),
    };

    // Prepare all wheel downloads concurrently (bounded by the client's
    // semaphore and this stream's concurrency cap). Builds stay serial
    // because they share PEP 517 scratch directories.
    let concurrency = std::env::var("PYSPACE_HTTP_CONCURRENCY")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(8)
        .max(1);
    let mut wheel_jobs: Vec<(String, pypi::DistFile)> = Vec::new();
    for pkg in &lockfile.package {
        if pkg.source.is_none() && install::is_installed(&site_packages, &pkg.name, &pkg.version) {
            continue;
        }
        if pkg.source.is_some() {
            continue;
        }
        let dists: Vec<pypi::DistFile> = pkg.files.iter().map(pypi::DistFile::from).collect();
        let dist = install::select_dist(&dists, &interpreter)
            .ok_or_else(|| anyhow::anyhow!("no files for {}", pkg.name))?
            .clone();
        if dist.packagetype == "bdist_wheel" {
            wheel_jobs.push((pkg.name.clone(), dist));
        }
    }
    let mp_ref = mp.as_ref();
    let fetched: std::collections::HashMap<String, Result<std::path::PathBuf, String>> =
        futures_util::stream::iter(wheel_jobs)
            .map(|(name, dist)| {
                let client = &client;
                let cache_dir = &cache_dir;
                async move {
                    let res = install::fetch(client, &dist, cache_dir, &name, mp_ref)
                        .await
                        .map_err(|e| e.to_string());
                    (name, res)
                }
            })
            .buffer_unordered(concurrency)
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect();

    let mut installed = 0usize;
    for pkg in &lockfile.package {
        if let Some(pb) = &pkg_pb {
            pb.set_message(pkg.name.clone());
        }
        // Source deps (path/git) always rebuild — edits are picked up.
        // Index deps skip when the same version is already installed.
        if pkg.source.is_none() && install::is_installed(&site_packages, &pkg.name, &pkg.version) {
            if let Some(pb) = &pkg_pb {
                pb.inc(1);
            }
            continue;
        }
        let wheel = if let Some(src) = &pkg.source {
            let srcdir = source_dir(&root, &cache_root, src)?;
            print_line(format!("  building {} from source", pkg.name));
            let ctx = build::BuildContext {
                client: &client,
                interpreter: &interpreter,
                env_root: &cache_root.join("build"),
                wheel_cache: &cache_dir,
                mp: mp.as_ref(),
            };
            build::build_wheel_from_dir(&ctx, &srcdir, &pkg.name)
                .await
                .map_err(|e| anyhow::anyhow!("source build failed for {}: {e}", pkg.name))?
        } else {
            let dists: Vec<pypi::DistFile> = pkg.files.iter().map(pypi::DistFile::from).collect();
            let dist = install::select_dist(&dists, &interpreter)
                .ok_or_else(|| anyhow::anyhow!("no files for {}", pkg.name))?;
            if dist.packagetype == "bdist_wheel" {
                match fetched.get(&pkg.name) {
                    Some(Ok(path)) => path.clone(),
                    Some(Err(e)) => {
                        anyhow::bail!("download failed for {}: {e}", pkg.name)
                    }
                    None => {
                        install::fetch(&client, dist, &cache_dir, &pkg.name, mp.as_ref()).await?
                    }
                }
            } else {
                // sdist → PEP 517 build into a wheel first.
                print_line(format!("  building {} from sdist", pkg.name));
                let ctx = build::BuildContext {
                    client: &client,
                    interpreter: &interpreter,
                    env_root: &cache_root.join("build"),
                    wheel_cache: &cache_dir,
                    mp: mp.as_ref(),
                };
                build::build_wheel(&ctx, dist, &pkg.name)
                    .await
                    .map_err(|e| anyhow::anyhow!("sdist build failed for {}: {e}", pkg.name))?
            }
        };
        // Uninstall any previous version of this package first so stale
        // dist-info dirs, files, and console scripts don't linger.
        let _ = install::uninstall(&site_packages, &venv_bin, &pkg.name)?;
        install::install_wheel(&wheel, &site_packages, &venv_bin)
            .map_err(|e| anyhow::anyhow!("failed to install {}: {e}", pkg.name))?;
        if let Some(pb) = &pkg_pb {
            pb.inc(1);
        }
        installed += 1;
        print_line(format!("[{}] {} == {}", ui::ok("+"), pkg.name, pkg.version));
    }
    if let Some(pb) = &pkg_pb {
        pb.finish_and_clear();
    }
    if installed == 0 && !lockfile.package.is_empty() {
        println!("all {} packages up to date", lockfile.package.len());
    }

    // Uninstall anything in site-packages that is not in the lockfile.
    let locked: std::collections::BTreeSet<String> = lockfile
        .package
        .iter()
        .map(|p| pypi::normalize_name(&p.name))
        .collect();
    for name in install::installed_packages(&site_packages)? {
        if !locked.contains(&name) && install::uninstall(&site_packages, &venv_bin, &name)? {
            print_line(format!("[{}] {name}", ui::err("-")));
        }
    }
    Ok(())
}

/// Print the locked dependency tree. Roots are the manifest's direct
/// dependencies (plus dev-dependencies unless `--dev` narrows to them).
pub(crate) fn tree_project(dev_only: bool) -> Result<()> {
    use std::collections::{HashMap, HashSet};

    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    let lock = lock::read(&root).map_err(|e| {
        anyhow::anyhow!(
            "cannot read {}: {e} — run `pyspace lock` first",
            lock::lock_path(&root).display()
        )
    })?;

    let by_name: HashMap<String, &lock::LockedPackage> = lock
        .package
        .iter()
        .map(|pkg| (pypi::normalize_name(&pkg.name), pkg))
        .collect();

    let mut seen: HashSet<String> = HashSet::new();
    let roots: Vec<&str> = if dev_only {
        p.pyspace
            .dev_dependencies
            .iter()
            .map(String::as_str)
            .collect()
    } else {
        p.project
            .dependencies
            .iter()
            .map(String::as_str)
            .chain(p.pyspace.dev_dependencies.iter().map(String::as_str))
            .collect()
    };

    for req in roots {
        let name = project::requirement_name(req);
        if let Some(pkg) = by_name.get(&name) {
            print_tree(pkg, "", 0, true, &by_name, &mut seen);
        }
    }
    Ok(())
}

fn print_tree<'a>(
    pkg: &'a lock::LockedPackage,
    prefix: &str,
    depth: usize,
    is_last: bool,
    by_name: &std::collections::HashMap<String, &'a lock::LockedPackage>,
    seen: &mut std::collections::HashSet<String>,
) {
    let name = pypi::normalize_name(&pkg.name);
    let connector = if depth == 0 {
        String::new()
    } else if is_last {
        "└── ".to_string()
    } else {
        "├── ".to_string()
    };
    let dup = !seen.insert(name);
    println!(
        "{prefix}{connector}{} {}{}",
        pkg.name,
        pkg.version,
        if dup { " (*)" } else { "" }
    );
    if dup {
        return;
    }

    let children: Vec<&lock::LockedPackage> = pkg
        .requires_dist
        .iter()
        .filter_map(|r| by_name.get(&project::requirement_name(r)).copied())
        .collect();
    let extension = if depth == 0 {
        ""
    } else if is_last {
        "    "
    } else {
        "│   "
    };
    let child_prefix = format!("{prefix}{extension}");
    for (i, child) in children.iter().enumerate() {
        print_tree(
            child,
            &child_prefix,
            depth + 1,
            i + 1 == children.len(),
            by_name,
            seen,
        );
    }
}

/// Write the lockfile as a pinned `requirements.txt`.
pub(crate) fn export_requirements(args: &cli::ExportArgs) -> Result<()> {
    use std::collections::{HashMap, HashSet, VecDeque};

    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    let lock = lock::read(&root).map_err(|e| {
        anyhow::anyhow!(
            "cannot read {}: {e} — run `pyspace lock` first",
            lock::lock_path(&root).display()
        )
    })?;

    let by_name: HashMap<String, &lock::LockedPackage> = lock
        .package
        .iter()
        .map(|pkg| (pypi::normalize_name(&pkg.name), pkg))
        .collect();

    let mut roots: Vec<&str> = Vec::new();
    if !args.dev {
        roots.extend(p.project.dependencies.iter().map(String::as_str));
    }
    if args.dev || args.with_dev {
        roots.extend(p.pyspace.dev_dependencies.iter().map(String::as_str));
    }

    // BFS the transitive closure of the selected roots.
    let mut selected: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for req in roots {
        let name = project::requirement_name(req);
        if by_name.contains_key(&name) && selected.insert(name.clone()) {
            queue.push_back(name);
        }
    }
    while let Some(name) = queue.pop_front() {
        let Some(pkg) = by_name.get(&name) else {
            continue;
        };
        for r in &pkg.requires_dist {
            let dep = project::requirement_name(r);
            if by_name.contains_key(&dep) && selected.insert(dep.clone()) {
                queue.push_back(dep);
            }
        }
    }

    let mut lines = vec!["# Generated by pyspace — do not edit by hand".to_string()];
    for pkg in &lock.package {
        if selected.contains(&pypi::normalize_name(&pkg.name)) {
            if let Some(src) = &pkg.source {
                if let Some(path) = &src.path {
                    // requirements.txt consumers need absolute file URLs.
                    let abs = if path.is_absolute() {
                        path.clone()
                    } else {
                        root.join(path)
                    };
                    lines.push(format!("{} @ file://{}", pkg.name, abs.display()));
                } else if let Some(git) = &src.git {
                    lines.push(format!("{} @ git+{}", pkg.name, git));
                }
            } else {
                lines.push(format!("{}=={}", pkg.name, pkg.version));
            }
        }
    }
    let text = lines.join("\n") + "\n";

    match &args.output {
        Some(path) => {
            let target = if path.is_absolute() {
                path.clone()
            } else {
                root.join(path)
            };
            std::fs::write(&target, &text)?;
            println!("Wrote {} ({} packages)", target.display(), selected.len());
        }
        None => print!("{text}"),
    }
    Ok(())
}

/// List locked packages that have a newer version on the index.
pub(crate) async fn outdated_project() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    let lock = lock::read(&root).map_err(|e| {
        anyhow::anyhow!(
            "cannot read {}: {e} — run `pyspace lock` first",
            lock::lock_path(&root).display()
        )
    })?;
    let client = project_client(&root, &p)?;

    let total = lock
        .package
        .iter()
        .filter(|pkg| pkg.source.is_none())
        .count();
    let mut outdated = 0usize;
    for pkg in &lock.package {
        if pkg.source.is_some() {
            continue; // path/git deps have no index version to compare
        }
        let meta = pypi::MetadataSource::package_metadata(&client, &pkg.name)
            .await
            .map_err(|e| anyhow::anyhow!("could not check `{}` on the index: {e}", pkg.name))?;
        let Some(latest) = meta.latest_version() else {
            continue;
        };
        let newer = match (
            pkg.version.parse::<pep440_rs::Version>(),
            latest.parse::<pep440_rs::Version>(),
        ) {
            (Ok(a), Ok(b)) => b > a,
            _ => latest != pkg.version,
        };
        if newer {
            outdated += 1;
            println!("{}  {} -> {}", pkg.name, pkg.version, latest);
        }
    }
    if outdated == 0 {
        println!("all {total} index packages up to date");
    } else {
        println!("{outdated} of {total} index packages outdated");
    }
    Ok(())
}

/// Re-resolve and sync. With package args, only those packages (and their
/// transitive deps) float to latest; everything else stays pinned at the
/// locked version. With no args, everything re-resolves.
pub(crate) async fn upgrade_project(packages: &[String]) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;

    if packages.is_empty() {
        lock_project().await?;
        return sync_project(false, false).await;
    }

    let lock = lock::read(&root)?;
    let by_name: std::collections::HashMap<String, &lock::LockedPackage> = lock
        .package
        .iter()
        .map(|pkg| (pypi::normalize_name(&pkg.name), pkg))
        .collect();

    // Transitive closure of the named packages — these float free.
    let mut floating: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut queue: std::collections::VecDeque<String> = std::collections::VecDeque::new();
    for name in packages {
        let norm = pypi::normalize_name(name);
        if by_name.contains_key(&norm) && floating.insert(norm.clone()) {
            queue.push_back(norm);
        } else if !by_name.contains_key(&norm) {
            anyhow::bail!("`{name}` is not in the lockfile — run `pyspace add {name}` first");
        }
    }
    while let Some(name) = queue.pop_front() {
        let Some(pkg) = by_name.get(&name) else {
            continue;
        };
        for r in &pkg.requires_dist {
            let dep = project::requirement_name(r);
            if by_name.contains_key(&dep) && floating.insert(dep.clone()) {
                queue.push_back(dep);
            }
        }
    }

    // Manifest requirement for direct deps being upgraded (keeps any
    // user specifier); bare name for transitive ones.
    let direct = |norm: &str| -> Option<String> {
        p.project
            .dependencies
            .iter()
            .chain(p.pyspace.dev_dependencies.iter())
            .find(|r| project::requirement_name(r) == norm)
            .cloned()
    };

    let mut reqs: Vec<String> = Vec::new();
    for pkg in &lock.package {
        let norm = pypi::normalize_name(&pkg.name);
        if floating.contains(&norm) || pkg.source.is_some() {
            // Source deps keep their manifest direct reference — a
            // `name==ver` pin would resolve from the index instead.
            reqs.push(direct(&norm).unwrap_or_else(|| pkg.name.clone()));
        } else {
            reqs.push(format!("{}=={}", pkg.name, pkg.version));
        }
    }

    let interpreter = python::select_with(&root, p.pyspace.python.as_deref())?;
    let client = project_client(&root, &p)?;
    let cache_root = cache_root_for(&root, &p);
    let resolution =
        source::resolve_with_sources(&client, &reqs, &interpreter.version, &root, &cache_root)
            .await?;
    let lockfile = lock::from_resolution(&resolution, p.project.requires_python.clone());
    lock::write(&lockfile, &root)?;
    sync_project(false, false).await
}
