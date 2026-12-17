mod build;
mod cache;
mod cli;
mod config;
mod gitignore;
mod install;
mod lock;
mod project;
mod pypi;
mod python;
mod resolve;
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

    match cli.command {
        Commands::Init(args) => {
            let name = args.name.unwrap_or_else(|| {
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
            gitignore::ensure(&cwd, &gitignore_extras(&cwd, &[]))?;
            println!("Created {}", path.display());
            Ok(())
        }
        Commands::Show(args) => {
            let _ = args;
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
        Commands::Tree(args) => tree_project(args.dev),
        Commands::Export(args) => export_requirements(&args),
        Commands::Outdated => outdated_project().await,
        Commands::Upgrade(args) => upgrade_project(&args.packages).await,
        Commands::Activate => activate_project(),
        Commands::Shell => shell_project(),
        Commands::Which => which_project(),
        Commands::Completions(args) => {
            use clap::CommandFactory;
            let mut cmd = cli::Cli::command();
            let name = cmd.get_name().to_string();
            clap_complete::generate(args.shell, &mut cmd, name, &mut std::io::stdout());
            Ok(())
        }
        Commands::Add(args) => {
            let cwd = std::env::current_dir()?;
            let root = project::find_project_root(&cwd)?;
            // Bare paths and git+ URLs become PEP 508 direct references
            // (`name @ file:///...`, `name @ git+https://...`).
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
            ensure_venv(&root, python_spec.as_deref())?;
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
                return Ok(());
            }
            // Snapshot the manifest so a failed lock/sync can roll the edit
            // back without touching pre-existing entries for the same
            // package (remove_dependency would delete those too).
            let manifest_backup =
                std::fs::read_to_string(root.join("pyproject.toml")).unwrap_or_default();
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
                let _ = std::fs::write(root.join("pyproject.toml"), &manifest_backup);
                return Err(e.context("add failed; manifest edit rolled back"));
            }
            Ok(())
        }
        Commands::Remove(args) => {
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
                }
                return Ok(());
            }
            let python_spec = project::load(&cwd)?.pyspace.python.clone();
            ensure_venv(&root, python_spec.as_deref())?;
            let removed = project::remove_dependency(&root, &args.package)?;
            if removed == 0 {
                println!("`{}` not found in manifest", args.package);
                return Ok(());
            }
            println!(
                "Removed `{}` ({} entr{})",
                args.package,
                removed,
                if removed == 1 { "y" } else { "ies" }
            );
            lock_project().await?;
            sync_project(false, false).await
        }
        Commands::Sync(args) => sync_project(args.dry_run, args.locked).await,
        Commands::Run(args) => {
            let cwd = std::env::current_dir()?;
            let root = project::find_project_root(&cwd)?;
            let python_spec = project::load(&cwd)?.pyspace.python.clone();
            ensure_venv(&root, python_spec.as_deref())?;
            let venv_root = venv::venv_path(&root);

            // No command → run the project's entry point, src/main.py.
            let command: Vec<std::ffi::OsString> = if args.command.is_empty() {
                let main_py = root.join("src/main.py");
                if !main_py.is_file() {
                    anyhow::bail!(
                        "no command given and {} does not exist — usage: pyspace run <command> [args...]",
                        main_py.display()
                    );
                }
                vec![
                    venv_root.join("bin/python").into_os_string(),
                    main_py.into_os_string(),
                ]
            } else {
                args.command.iter().map(std::ffi::OsString::from).collect()
            };

            let new_path = venv_path_env(&venv_root)?;

            let status = std::process::Command::new(&command[0])
                .args(&command[1..])
                .env("PATH", new_path)
                .env("VIRTUAL_ENV", &venv_root)
                .env("PYTHONNOUSERSITE", "1")
                .status()
                .map_err(|e| {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        anyhow::anyhow!(
                            "command `{}` not found on PATH or in .venv/bin",
                            command[0].to_string_lossy()
                        )
                    } else {
                        anyhow::anyhow!("failed to run `{}`: {e}", command[0].to_string_lossy())
                    }
                })?;
            std::process::exit(status.code().unwrap_or(1));
        }
        Commands::Venv(args) => {
            let cwd = std::env::current_dir()?;
            let root = project::find_project_root(&cwd)?;
            if venv::exists(&root)
                && !args.clear
                && let Ok(prev) = python::describe(&venv::venv_path(&root).join("bin/python"))
            {
                println!(
                    "Existing venv uses {} ({})",
                    prev.path.display(),
                    prev.version
                );
            }
            if args.clear {
                venv::clear(&root)?;
            }
            let interpreter = python::select_with(&root, args.python.as_deref())?;
            let v = venv::create(&root, &interpreter)?;
            gitignore::ensure(
                &root,
                &gitignore_extras(&root, &locked_package_names(&root)),
            )?;
            println!(
                "Created venv at {} using {} ({})",
                v.path.display(),
                interpreter.path.display(),
                v.interpreter_version
            );
            println!("Venv python: {}", v.python.display());
            Ok(())
        }
        Commands::Lock(_args) => lock_project().await,
        Commands::Python(args) => match args.action {
            Some(cli::PythonAction::Install { version }) => {
                let spec = python::install::parse_spec(&version).ok_or_else(|| {
                    anyhow::anyhow!("invalid version spec `{version}` — use e.g. `3.12`")
                })?;
                let i = python::install::install(spec).await?;
                println!(
                    "installed {} {} ({})",
                    i.implementation,
                    i.version,
                    i.path.display()
                );
                Ok(())
            }
            Some(cli::PythonAction::Use { version }) => {
                let spec = python::install::parse_spec(&version).ok_or_else(|| {
                    anyhow::anyhow!("invalid version spec `{version}` — use e.g. `3.12`")
                })?;
                let matches_spec = |i: &python::Interpreter| match spec {
                    python::install::Spec::Major(a) => i.version.major == a,
                    python::install::Spec::Minor(a, b) => {
                        i.version.major == a && i.version.minor == b
                    }
                    python::install::Spec::Patch(a, b, c) => {
                        i.version.major == a && i.version.minor == b && i.version.patch == c
                    }
                };
                let found = python::discover()
                    .into_iter()
                    .filter(matches_spec)
                    .max_by_key(|i| i.version.clone());
                let Some(i) = found else {
                    return Err(anyhow::anyhow!(
                        "no interpreter matching `{version}` found — try `pyspace python install {version}`"
                    ));
                };
                let cwd = std::env::current_dir()?;
                let root = project::find_project_root(&cwd).unwrap_or(cwd);
                let pin = format!("{}.{}", i.version.major, i.version.minor);
                std::fs::write(root.join(".python-version"), format!("{pin}\n"))?;
                println!(
                    "pinned {} to {} ({})",
                    root.display(),
                    pin,
                    i.path.display()
                );
                // Warn when the existing .venv was built by a different
                // interpreter — the next sync/run/add recreates it.
                let venv_python = venv::venv_path(&root).join("bin/python");
                if venv::exists(&root)
                    && let Ok(prev) = python::describe(&venv_python)
                    && (prev.version != i.version || prev.implementation != i.implementation)
                {
                    println!(
                        "note: existing .venv uses {} — it will be recreated on the next sync/run",
                        prev.version
                    );
                }
                Ok(())
            }
            Some(cli::PythonAction::Uninstall { version }) => {
                let spec = python::install::parse_spec(&version).ok_or_else(|| {
                    anyhow::anyhow!("invalid version spec `{version}` — use e.g. `3.12`")
                })?;
                // Resolve the current project's venv interpreter before
                // removal — venv pythons are symlinks into the install.
                let cwd = std::env::current_dir()?;
                let venv_target = project::find_project_root(&cwd).ok().and_then(|root| {
                    std::fs::canonicalize(venv::venv_path(&root).join("bin/python")).ok()
                });
                let removed = python::install::uninstall(spec)?;
                if removed.is_empty() {
                    return Err(anyhow::anyhow!(
                        "no managed interpreter matching `{version}` — only pyspace-installed pythons can be uninstalled"
                    ));
                }
                for dir in &removed {
                    println!("[{}] removed {}", ui::ok("-"), dir.display());
                    if let Some(t) = &venv_target
                        && removed.iter().any(|d| t.starts_with(d))
                    {
                        println!(
                            "note: the project .venv uses this interpreter and will break — recreate it with `pyspace venv --clear`"
                        );
                    }
                }
                Ok(())
            }
            None => {
                let interpreters = python::discover();
                if interpreters.is_empty() {
                    println!("No Python interpreters found.");
                }
                for i in &interpreters {
                    println!("{}  {}  {}", i.version, i.implementation, i.path.display());
                }
                let cwd = std::env::current_dir()?;
                match python::select(&cwd) {
                    Ok(sel) => println!("selected: {} ({})", sel.path.display(), sel.version),
                    Err(e) => println!("selected: none ({e})"),
                }
                Ok(())
            }
        },
        Commands::Info(args) => {
            use pypi::MetadataSource;
            let client = pypi::PyPiClient::new(args.index_url.clone())?
                .with_metadata_cache(cache::metadata_dir());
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
        Commands::Cache(args) => {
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
            }
            Ok(())
        }
    }
}

/// Create `.venv` when missing so `add`/`remove` work on a fresh project.
/// Honors `[tool.pyspace] python` / `.python-version` via `select_with`.
fn ensure_venv(root: &std::path::Path, python_spec: Option<&str>) -> Result<()> {
    venv::remove_state(root)?;
    let interpreter = python::select_with(root, python_spec)?;
    if venv::exists(root) {
        // Recreate when the venv's interpreter no longer matches the
        // selected one (e.g. after `python use` or a pin change).
        let venv_python = venv::venv_path(root).join("bin/python");
        let matches = python::describe(&venv_python).is_ok_and(|i| {
            i.version == interpreter.version && i.implementation == interpreter.implementation
        });
        if matches {
            return Ok(());
        }
        venv::clear(root)?;
        println!(
            "Recreating .venv for Python {} ({})",
            interpreter.version,
            interpreter.path.display()
        );
    }
    let v = venv::create(root, &interpreter)?;
    gitignore::ensure(root, &gitignore_extras(root, &locked_package_names(root)))?;
    println!(
        "Created venv at {} using {} ({})",
        v.path.display(),
        interpreter.path.display(),
        v.interpreter_version
    );
    Ok(())
}

/// Extra `.gitignore` patterns for the managed block: per-package rules
/// from the global config (`~/.config/pyspace/config.toml`) for locked
/// dependencies, plus project patterns from `[tool.pyspace] gitignore`.
fn gitignore_extras(root: &std::path::Path, locked: &[String]) -> Vec<String> {
    let mut extras = Vec::new();
    let global = config::load();
    for pkg in locked {
        if let Some(patterns) = global.gitignore.get(&pypi::normalize_name(pkg)) {
            for pat in patterns {
                if !extras.contains(pat) {
                    extras.push(pat.clone());
                }
            }
        }
    }
    if let Ok(p) = project::load(root) {
        for pat in &p.pyspace.gitignore {
            if !extras.contains(pat) {
                extras.push(pat.clone());
            }
        }
    }
    extras
}

/// Normalized package names from `pyspace.lock` (empty when absent).
fn locked_package_names(root: &std::path::Path) -> Vec<String> {
    lock::read(root)
        .map(|l| {
            l.package
                .iter()
                .map(|p| pypi::normalize_name(&p.name))
                .collect()
        })
        .unwrap_or_default()
}

/// PATH with the project's `.venv/bin` prepended.
fn venv_path_env(venv_root: &std::path::Path) -> Result<std::ffi::OsString> {
    let mut paths = vec![venv_root.join("bin")];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    Ok(std::env::join_paths(paths)?)
}

/// Print eval-able shell commands that activate `.venv` in the current
/// shell (syntax follows `$SHELL`; fish gets `set -gx`).
fn activate_project() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    ensure_venv(&root, p.pyspace.python.as_deref())?;
    let venv_root = venv::venv_path(&root);
    let venv_bin = venv_root.join("bin");

    let shell = std::env::var("SHELL").unwrap_or_default();
    if shell.contains("fish") {
        println!("set -gx VIRTUAL_ENV {}", venv_root.display());
        println!("set -gx PATH {} $PATH", venv_bin.display());
        println!("set -gx PYTHONNOUSERSITE 1");
    } else {
        println!("export VIRTUAL_ENV=\"{}\"", venv_root.display());
        println!("export PATH=\"{}:$PATH\"", venv_bin.display());
        println!("export PYTHONNOUSERSITE=1");
    }
    println!("# usage: eval \"$(pyspace activate)\"");
    Ok(())
}

/// Spawn an interactive shell with the project environment applied.
fn shell_project() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    ensure_venv(&root, p.pyspace.python.as_deref())?;
    let venv_root = venv::venv_path(&root);

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
    let status = std::process::Command::new(&shell)
        .env("PATH", venv_path_env(&venv_root)?)
        .env("VIRTUAL_ENV", &venv_root)
        .env("PYTHONNOUSERSITE", "1")
        .status()
        .map_err(|e| anyhow::anyhow!("failed to spawn `{shell}`: {e}"))?;
    std::process::exit(status.code().unwrap_or(1));
}

/// Show the interpreter `select_with` would pick, the precedence reason,
/// and whether `.venv` is in sync with it.
fn which_project() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    let (interp, reason) = python::explain(&root, p.pyspace.python.as_deref())?;

    let reason = match &p.pyspace.python {
        Some(spec) => format!("[tool.pyspace] python = \"{spec}\""),
        None => reason,
    };
    println!(
        "python: {} ({}, {})",
        interp.path.display(),
        interp.version,
        interp.implementation
    );
    println!("reason: {reason}");

    let venv_python = venv::venv_path(&root).join("bin/python");
    if venv::exists(&root) {
        match python::describe(&venv_python) {
            Ok(v) if v.version == interp.version && v.implementation == interp.implementation => {
                println!("venv: {} ({}) — in sync", venv_python.display(), v.version);
            }
            Ok(v) => {
                println!(
                    "venv: {} ({}) — MISMATCH, will be recreated on next sync/run",
                    venv_python.display(),
                    v.version
                );
            }
            Err(_) => println!("venv: {} — unreadable", venv_python.display()),
        }
    } else {
        println!("venv: none yet — created on next sync/run/venv");
    }
    Ok(())
}

/// Resolve a locked package's source to a local checkout dir.
fn source_dir(
    project_root: &std::path::Path,
    cache_root: &std::path::Path,
    src: &resolve::PackageSource,
) -> Result<std::path::PathBuf> {
    if let Some(path) = &src.path {
        let dir = if path.is_absolute() {
            path.clone()
        } else {
            project_root.join(path)
        };
        if !dir.join("pyproject.toml").is_file() {
            anyhow::bail!("source path {} has no pyproject.toml", dir.display());
        }
        return Ok(dir);
    }
    if let Some(git) = &src.git {
        let url = format!("git+{git}");
        return source::ensure_clone(&url, cache_root);
    }
    anyhow::bail!("locked package has an empty source")
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Print the locked dependency tree. Roots are the manifest's direct
/// dependencies (plus dev-dependencies unless `--dev` narrows to them).
fn tree_project(dev_only: bool) -> Result<()> {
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
fn export_requirements(args: &cli::ExportArgs) -> Result<()> {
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
async fn outdated_project() -> Result<()> {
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

    let mut outdated = 0usize;
    for pkg in &lock.package {
        if pkg.source.is_some() {
            continue; // path/git deps have no index version to compare
        }
        let Ok(meta) = pypi::MetadataSource::package_metadata(&client, &pkg.name).await else {
            continue;
        };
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
        println!("all {} packages up to date", lock.package.len());
    } else {
        println!("{outdated} of {} packages outdated", lock.package.len());
    }
    Ok(())
}

/// Re-resolve and sync. With package args, only those packages (and their
/// transitive deps) float to latest; everything else stays pinned at the
/// locked version. With no args, everything re-resolves.
async fn upgrade_project(packages: &[String]) -> Result<()> {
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

/// Effective cache root for a project: `[tool.pyspace] cache-dir`
/// (relative paths resolve against the project root) or the global cache.
fn cache_root_for(root: &std::path::Path, p: &project::PyProject) -> std::path::PathBuf {
    match p.pyspace.cache_dir.as_deref() {
        Some(dir) => {
            let d = std::path::PathBuf::from(dir);
            if d.is_absolute() { d } else { root.join(d) }
        }
        None => cache::root(),
    }
}

/// PyPiClient for a project: `PYPI_INDEX_URL` env > `[tool.pyspace]
/// index-url` > default index; metadata cached under the project's
/// effective cache dir.
fn project_client(root: &std::path::Path, p: &project::PyProject) -> Result<pypi::PyPiClient> {
    let index = std::env::var("PYPI_INDEX_URL")
        .ok()
        .or_else(|| p.pyspace.index_url.clone());
    let cache_root = cache_root_for(root, p);
    Ok(pypi::PyPiClient::new(index)?.with_metadata_cache(cache::metadata_dir_in(&cache_root)))
}

/// Resolve project deps and write `pyspace.lock`.
async fn lock_project() -> Result<()> {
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
async fn sync_project(dry_run: bool, locked: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let manifest = project::load(&cwd)?;
    let python_spec = manifest.pyspace.python.clone();
    let lockfile = lock::read(&root)?;
    let locked_names: Vec<String> = lockfile
        .package
        .iter()
        .map(|p| pypi::normalize_name(&p.name))
        .collect();
    gitignore::ensure(&root, &gitignore_extras(&root, &locked_names))?;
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
                site_packages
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

    // --locked: re-resolve in memory and verify the lockfile still matches
    // the manifest, without writing anything.
    if locked {
        let mut reqs = manifest.project.dependencies.clone();
        reqs.extend(manifest.pyspace.dev_dependencies.iter().cloned());
        let resolution = resolve::resolve(&client, &reqs, &interpreter.version).await?;
        let expected = lock::from_resolution(&resolution, manifest.project.requires_python.clone());
        let fresh = toml::to_string(&expected).ok() == toml::to_string(&lockfile).ok();
        if !fresh {
            anyhow::bail!("pyspace.lock is out of date — run `pyspace lock`");
        }
        println!("lockfile is up to date");
    }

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
            build::build_wheel_from_dir(
                &client,
                &srcdir,
                &cache_dir,
                &cache_root.join("build"),
                &interpreter,
                &pkg.name,
                mp.as_ref(),
            )
            .await
            .map_err(|e| anyhow::anyhow!("source build failed for {}: {e}", pkg.name))?
        } else {
            let dists: Vec<pypi::DistFile> = pkg.files.iter().map(pypi::DistFile::from).collect();
            let dist = install::select_dist(&dists, &interpreter)
                .ok_or_else(|| anyhow::anyhow!("no files for {}", pkg.name))?;
            if dist.packagetype == "bdist_wheel" {
                install::fetch(&client, dist, &cache_dir, &pkg.name, mp.as_ref()).await?
            } else {
                // sdist → PEP 517 build into a wheel first.
                print_line(format!("  building {} from sdist", pkg.name));
                build::build_wheel(
                    &client,
                    dist,
                    &cache_dir,
                    &cache_root.join("build"),
                    &interpreter,
                    &pkg.name,
                    mp.as_ref(),
                )
                .await
                .map_err(|e| anyhow::anyhow!("sdist build failed for {}: {e}", pkg.name))?
            }
        };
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
