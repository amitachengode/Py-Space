//! Project-manifest and dependency-lifecycle commands: `init`, `show`,
//! `add`, `remove`, `lock`, `sync`, `tree`, `export`, `outdated`,
//! `upgrade`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;

use anyhow::Result;
use pep508_rs::{ExtraName, MarkerEnvironment, Requirement};

use super::{cache_root_for, ensure_venv, gitignore_extras, project_client};
use crate::cli;
use crate::{gitignore, install, lock, project, pypi, python, resolve, source, ui, venv};

fn read_optional_file(path: &std::path::Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn restore_file(path: &std::path::Path, backup: &Option<Vec<u8>>) -> std::io::Result<()> {
    match backup {
        Some(bytes) => std::fs::write(path, bytes),
        None => match std::fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        },
    }
}

fn rollback_manifest_and_lock(
    root: &std::path::Path,
    manifest_backup: &[u8],
    lock_backup: &Option<Vec<u8>>,
) -> Result<(), String> {
    let manifest = root.join("pyproject.toml");
    let mut failures = Vec::new();
    if let Err(e) = std::fs::write(&manifest, manifest_backup) {
        failures.push(format!("pyproject.toml: {e}"));
    }
    if let Err(e) = restore_file(&lock::lock_path(root), lock_backup) {
        failures.push(format!("{}: {e}", lock::LOCK_FILE));
    }
    if failures.is_empty() {
        Ok(())
    } else {
        Err(failures.join("; "))
    }
}

/// Dependency-group selection shared by `sync`, `run`, `tree`, and `export`.
#[derive(Debug, Clone, Default)]
pub(crate) struct GroupSelection {
    pub groups: Vec<String>,
    pub no_default_groups: bool,
}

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
    // Respect an explicit opt-out, but always scaffold `.gitignore` on init
    // (even before the directory is a git repo).
    let should_manage = project::load(&cwd)
        .map(|p| super::gitignore_management_enabled(&p))
        .unwrap_or_else(|_| !crate::gitignore_registry::disabled_by_env());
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
    for (name, entries) in &project.dependency_groups {
        println!("dependency-group[{name}]:");
        for entry in entries {
            match entry {
                project::DependencyGroupEntry::Requirement(req) => println!("  - {req}"),
                project::DependencyGroupEntry::Include { include_group } => {
                    println!("  -> {include_group}");
                }
            }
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
    let req: pep508_rs::Requirement =
        pep508_rs::Requirement::parse(&package_arg, &cwd).map_err(|e| {
            anyhow::anyhow!(
                "invalid requirement: {}",
                source::redact_credentials(&e.to_string())
            )
        })?;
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
    // Snapshot the manifest and lockfile so a failed lock/sync can roll
    // both edits back without touching pre-existing entries for the same
    // package (remove_dependency would delete those too).
    let manifest_backup = std::fs::read(root.join("pyproject.toml"))?;
    let lock_backup = read_optional_file(&lock::lock_path(&root))?;
    project::add_dependency(&root, &package_arg, args.dev)?;
    // If locking/syncing fails, roll the manifest and lockfile edits back
    // so a bad requirement doesn't leave the project permanently broken.
    let result = async {
        lock_project(false).await?;
        sync_project(false, false, &GroupSelection::default()).await
    }
    .await;
    if let Err(e) = result {
        if let Err(rollback) = rollback_manifest_and_lock(&root, &manifest_backup, &lock_backup) {
            return Err(anyhow::anyhow!(
                "add failed: {e}; ALSO failed to roll back project files: {rollback}"
            ));
        }
        return Err(e.context("add failed; manifest and lockfile edits rolled back"));
    }
    println!(
        "Added `{}` to {}",
        package_arg,
        if args.dev {
            "dev-dependencies"
        } else {
            "dependencies"
        }
    );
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
        let mut hits: Vec<&str> = p
            .project
            .dependencies
            .iter()
            .map(String::as_str)
            .chain(p.pyspace.dev_dependencies.iter().map(String::as_str))
            .filter(|s| project::requirement_name(s) == target)
            .collect();
        for entries in p.dependency_groups.values() {
            for entry in entries {
                if let project::DependencyGroupEntry::Requirement(req) = entry
                    && project::requirement_name(req) == target
                {
                    hits.push(req.as_str());
                }
            }
        }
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
    let manifest_backup = std::fs::read(root.join("pyproject.toml"))?;
    let lock_backup = read_optional_file(&lock::lock_path(&root))?;
    let removed = project::remove_dependency(&root, &args.package)?;
    if removed == 0 {
        println!("`{}` not found in manifest", args.package);
        return Ok(());
    }
    let python_spec = project::load(&cwd)?.pyspace.python.clone();
    let result = async {
        ensure_venv(&root, python_spec.as_deref())?;
        lock_project(false).await?;
        sync_project(false, false, &GroupSelection::default()).await
    }
    .await;
    if let Err(e) = result {
        if let Err(rollback) = rollback_manifest_and_lock(&root, &manifest_backup, &lock_backup) {
            return Err(anyhow::anyhow!(
                "remove failed: {e}; ALSO failed to roll back project files: {rollback}"
            ));
        }
        return Err(e.context("remove failed; manifest and lockfile edits rolled back"));
    }
    println!(
        "Removed `{}` ({} entr{})",
        args.package,
        removed,
        if removed == 1 { "y" } else { "ies" }
    );
    if !args.keep_gitignore {
        // Reconcile removes orphaned managed sections while keeping shared patterns.
        super::reconcile_project_gitignore(&root).await;
    }
    Ok(())
}

pub(crate) async fn sync(args: &cli::SyncArgs) -> Result<()> {
    let selection = GroupSelection {
        groups: args.group.clone(),
        no_default_groups: args.no_default_groups,
    };
    sync_project(args.dry_run, args.locked, &selection).await?;
    if !args.dry_run {
        let cwd = std::env::current_dir()?;
        let root = project::find_project_root(&cwd)?;
        // Best-effort reconcile: adds missing rules for manifest deps and removes orphaned sections.
        super::reconcile_project_gitignore(&root).await;
    }
    Ok(())
}

/// Resolve all project/group dependencies and write `pyspace.lock`.
/// With `check`, verify freshness without rewriting the lockfile.
pub(crate) async fn lock_project(check: bool) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let project = project::load(&cwd)?;
    let root = project::find_project_root(&cwd)?;
    let interpreter = python::select_with(&root, project.pyspace.python.as_deref())?;
    let client = project_client(&root, &project)?;
    let reqs = project.all_requirements()?;
    let cache_root = cache_root_for(&root, &project);
    let resolution =
        source::resolve_with_sources(&client, &reqs, &interpreter.version, &root, &cache_root)
            .await?;
    let lockfile = lock::from_resolution(&resolution, project.project.requires_python.clone());
    if check {
        let path = lock::lock_path(&root);
        let existing = match lock::read(&root) {
            Ok(existing) => existing,
            Err(lock::LockError::Io { source, .. })
                if source.kind() == std::io::ErrorKind::NotFound =>
            {
                anyhow::bail!("{} is missing — run `pyspace lock`", path.display());
            }
            Err(e) => anyhow::bail!("cannot read {}: {e}", path.display()),
        };
        if !lockfile.semantically_eq(&existing) {
            anyhow::bail!("{} is out of date — run `pyspace lock`", path.display());
        }
        println!("{} is up to date", path.display());
        return Ok(());
    }
    let path = lock::write(&lockfile, &root)?;
    println!(
        "Wrote {} with {} packages",
        path.display(),
        lockfile.package.len()
    );
    Ok(())
}

/// Install everything selected from `pyspace.lock` into `.venv`.
pub(crate) async fn sync_project(
    dry_run: bool,
    locked: bool,
    selection: &GroupSelection,
) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let manifest = project::load(&cwd)?;
    let python_spec = manifest.pyspace.python.clone();
    let lockfile = lock::read(&root)?;
    let selected_interpreter = python::select_with(&root, python_spec.as_deref())?;
    // `--locked` is a verification mode: check freshness before the
    // dry-run return and before any filesystem writes.
    if locked {
        let reqs = manifest.all_requirements()?;
        let client = project_client(&root, &manifest)?;
        let cache_root = cache_root_for(&root, &manifest);
        let resolution = source::resolve_with_sources(
            &client,
            &reqs,
            &selected_interpreter.version,
            &root,
            &cache_root,
        )
        .await?;
        let expected = lock::from_resolution(&resolution, manifest.project.requires_python.clone());
        let fresh = expected.semantically_eq(&lockfile);
        if !fresh {
            anyhow::bail!("pyspace.lock is out of date — run `pyspace lock`");
        }
        println!("lockfile is up to date");
    }
    let roots =
        manifest.selected_requirements(&selection.groups, selection.no_default_groups, true)?;
    let env = resolve::marker_env(&selected_interpreter.version);
    let lockfile = selected_lockfile(&lockfile, &roots, &env, &root)?;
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
    let venv_bin = venv::bin_dir(&venv_root);
    let client = project_client(&root, &manifest)?;
    let cache_root = cache_root_for(&root, &manifest);
    let interpreter = python::describe(&venv::python_path(&venv_root))
        .ok()
        .or_else(|| python::select_with(&root, None).ok())
        .ok_or_else(|| anyhow::anyhow!("no interpreter for install"))?;
    let installed = super::install_lockfile_into(
        &client,
        &interpreter,
        &cache_root,
        &lockfile,
        &root,
        &venv_root,
        true,
    )
    .await?;
    if installed == 0 && !lockfile.package.is_empty() {
        println!("all {} packages up to date", lockfile.package.len());
    }

    // Uninstall anything in site-packages that is not in the selected
    // lockfile subset.
    let locked: std::collections::BTreeSet<String> = lockfile
        .package
        .iter()
        .map(|p| pypi::normalize_name(&p.name))
        .collect();
    for name in install::installed_packages(&site_packages)? {
        if !locked.contains(&name) && install::uninstall(&site_packages, &venv_bin, &name)? {
            println!("[{}] {name}", ui::err("-"));
        }
    }
    Ok(())
}

/// Environment used to evaluate dependency markers for tree/export (which
/// do not otherwise need to create a venv). Falls back to a neutral Python
/// version when no interpreter can be selected.
fn closure_env(root: &Path, p: &project::PyProject) -> MarkerEnvironment {
    let version = python::select_with(root, p.pyspace.python.as_deref())
        .map(|i| i.version)
        .unwrap_or(python::Version {
            major: 3,
            minor: 12,
            patch: 0,
        });
    resolve::marker_env(&version)
}

fn parse_requirement(raw: &str) -> Option<Requirement> {
    Requirement::parse(raw, Path::new("/")).ok()
}

/// Evaluate one requirement's marker in `parent_extras` and return its
/// normalized package name when active. Malformed entries fall back to the
/// name-only parser rather than being dropped silently.
fn active_requirement_name(
    raw: &str,
    env: &MarkerEnvironment,
    parent_extras: &[ExtraName],
) -> Option<String> {
    match parse_requirement(raw) {
        Some(req) => req
            .evaluate_markers(env, parent_extras)
            .then(|| pypi::normalize_name(req.name.as_ref())),
        None => {
            let name = project::requirement_name(raw);
            (!name.is_empty()).then_some(name)
        }
    }
}

type LockClosure = (HashSet<String>, HashMap<String, Vec<ExtraName>>);

#[allow(clippy::too_many_arguments)]
fn insert_closure_requirement(
    raw: &str,
    env: &MarkerEnvironment,
    parent_extras: &[ExtraName],
    by_name: &HashMap<String, &lock::LockedPackage>,
    selected: &mut HashSet<String>,
    active_extras: &mut HashMap<String, Vec<ExtraName>>,
    queue: &mut VecDeque<String>,
    strict_root: Option<&Path>,
) -> Result<()> {
    let parsed = parse_requirement(raw);
    let Some(active_name) = active_requirement_name(raw, env, parent_extras) else {
        return Ok(());
    };
    if !by_name.contains_key(&active_name) {
        if let Some(project_root) = strict_root {
            anyhow::bail!(
                "`{active_name}` from pyproject.toml is not in {} — run `pyspace lock`",
                lock::lock_path(project_root).display()
            );
        }
        return Ok(());
    }
    let extras: Vec<ExtraName> = parsed
        .as_ref()
        .map(|r| r.extras.to_vec())
        .unwrap_or_default();
    let mut extras_changed = false;
    {
        let entry = active_extras.entry(active_name.clone()).or_default();
        for extra in extras {
            if !entry.contains(&extra) {
                entry.push(extra);
                extras_changed = true;
            }
        }
    }
    let newly_selected = selected.insert(active_name.clone());
    if newly_selected || extras_changed {
        queue.push_back(active_name);
    }
    Ok(())
}

/// Transitive closure of `roots` through the lockfile, evaluating PEP 508
/// markers against `env` and activating dependencies gated on parent extras.
fn lock_closure(
    lockfile: &lock::Lockfile,
    roots: &[String],
    env: &MarkerEnvironment,
    strict_root_missing: Option<&Path>,
) -> Result<LockClosure> {
    let by_name: HashMap<String, &lock::LockedPackage> = lockfile
        .package
        .iter()
        .map(|pkg| (pypi::normalize_name(&pkg.name), pkg))
        .collect();
    let mut selected: HashSet<String> = HashSet::new();
    let mut active_extras: HashMap<String, Vec<ExtraName>> = HashMap::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    for req in roots {
        // Evaluate root requirements with no parent extras; marker-false
        // manifest entries are not part of the selected closure.
        insert_closure_requirement(
            req,
            env,
            &[],
            &by_name,
            &mut selected,
            &mut active_extras,
            &mut queue,
            strict_root_missing,
        )?;
    }
    while let Some(name) = queue.pop_front() {
        let Some(pkg) = by_name.get(&name) else {
            continue;
        };
        let parent_extras = active_extras.get(&name).cloned().unwrap_or_default();
        for raw in &pkg.requires_dist {
            insert_closure_requirement(
                raw,
                env,
                &parent_extras,
                &by_name,
                &mut selected,
                &mut active_extras,
                &mut queue,
                None,
            )?;
        }
    }
    Ok((selected, active_extras))
}

/// Filter a lockfile down to the transitive closure of `roots`. Errors
/// when a selected manifest requirement is absent from the lockfile.
fn selected_lockfile(
    lockfile: &lock::Lockfile,
    roots: &[String],
    env: &MarkerEnvironment,
    project_root: &std::path::Path,
) -> Result<lock::Lockfile> {
    let (selected, _) = lock_closure(lockfile, roots, env, Some(project_root))?;
    let package = lockfile
        .package
        .iter()
        .filter(|pkg| selected.contains(&pypi::normalize_name(&pkg.name)))
        .cloned()
        .collect();
    Ok(lock::Lockfile {
        version: lockfile.version,
        requires_python: lockfile.requires_python.clone(),
        package,
    })
}

/// Print the locked dependency tree. Roots are the selected manifest
/// requirements (project deps plus the default `dev` group, `--group`
/// additions, or dev-only with `--dev`).
pub(crate) fn tree_project(args: &cli::TreeArgs) -> Result<()> {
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
    let roots: Vec<String> = if args.dev {
        let mut roots = p.dev_requirements()?;
        for group in &args.group {
            for req in p.group_requirements(group)? {
                if !roots.contains(&req) {
                    roots.push(req);
                }
            }
        }
        roots
    } else {
        p.selected_requirements(&args.group, args.no_default_groups, true)?
    };
    let env = closure_env(&root, &p);
    let (selected, active_extras) = lock_closure(&lock, &roots, &env, None)?;

    for req in &roots {
        let Some(name) = active_requirement_name(req, &env, &[]) else {
            continue;
        };
        if selected.contains(&name)
            && let Some(pkg) = by_name.get(&name)
        {
            print_tree(
                pkg,
                "",
                0,
                true,
                &by_name,
                &mut seen,
                &env,
                &selected,
                &active_extras,
            );
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn print_tree<'a>(
    pkg: &'a lock::LockedPackage,
    prefix: &str,
    depth: usize,
    is_last: bool,
    by_name: &HashMap<String, &'a lock::LockedPackage>,
    seen: &mut HashSet<String>,
    env: &MarkerEnvironment,
    selected: &HashSet<String>,
    active_extras: &HashMap<String, Vec<ExtraName>>,
) {
    let name = pypi::normalize_name(&pkg.name);
    let connector = if depth == 0 {
        String::new()
    } else if is_last {
        "└── ".to_string()
    } else {
        "├── ".to_string()
    };
    let dup = !seen.insert(name.clone());
    println!(
        "{prefix}{connector}{} {}{}",
        pkg.name,
        pkg.version,
        if dup { " (*)" } else { "" }
    );
    if dup {
        return;
    }

    let parent_extras = active_extras.get(&name).cloned().unwrap_or_default();
    let children: Vec<&lock::LockedPackage> = pkg
        .requires_dist
        .iter()
        .filter_map(|r| {
            let dep = active_requirement_name(r, env, &parent_extras)?;
            if !selected.contains(&dep) {
                return None;
            }
            by_name.get(&dep).copied()
        })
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
            env,
            selected,
            active_extras,
        );
    }
}

/// Write the lockfile as a pinned `requirements.txt`.
pub(crate) fn export_requirements(args: &cli::ExportArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    let lock = lock::read(&root).map_err(|e| {
        anyhow::anyhow!(
            "cannot read {}: {e} — run `pyspace lock` first",
            lock::lock_path(&root).display()
        )
    })?;

    let mut roots: Vec<String> = Vec::new();
    if !args.dev {
        roots.extend(p.project.dependencies.iter().cloned());
    }
    if args.dev || (args.with_dev && !args.no_default_groups) {
        roots.extend(p.dev_requirements()?);
    }
    for group in &args.group {
        roots.extend(p.group_requirements(group)?);
    }

    let env = closure_env(&root, &p);
    let (selected, _) = lock_closure(&lock, &roots, &env, None)?;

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
                    lines.push(format!("{} @ {}", pkg.name, source::file_url(&abs)));
                } else if let Some(git) = &src.git {
                    lines.push(format!("{} @ git+{}", pkg.name, git));
                }
            } else {
                let mut entry = format!("{}=={}", pkg.name, pkg.version);
                if args.hashes {
                    let hashes: std::collections::BTreeSet<String> = pkg
                        .files
                        .iter()
                        .filter_map(|f| f.sha256.as_deref())
                        .map(str::trim)
                        .filter(|h| !h.is_empty())
                        .map(str::to_ascii_lowercase)
                        .collect();
                    for hash in hashes {
                        entry.push_str(" \\\n    --hash=sha256:");
                        entry.push_str(&hash);
                    }
                }
                lines.push(entry);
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
        lock_project(false).await?;
        return sync_project(false, false, &GroupSelection::default()).await;
    }

    let lock = lock::read(&root)?;
    let by_name: std::collections::HashMap<String, &lock::LockedPackage> = lock
        .package
        .iter()
        .map(|pkg| (pypi::normalize_name(&pkg.name), pkg))
        .collect();

    let interpreter = python::select_with(&root, p.pyspace.python.as_deref())?;

    // Transitive closure of the named packages — these float free. Only
    // marker-active edges for the target interpreter are included.
    let mut seeds: Vec<String> = Vec::new();
    for name in packages {
        let norm = pypi::normalize_name(name);
        if !by_name.contains_key(&norm) {
            anyhow::bail!("`{name}` is not in the lockfile — run `pyspace add {name}` first");
        }
        if !seeds.contains(&norm) {
            seeds.push(norm);
        }
    }
    let env = resolve::marker_env(&interpreter.version);
    let (floating, _) = lock_closure(&lock, &seeds, &env, None)?;

    // Manifest requirement for direct deps being upgraded (keeps any
    // user specifier); bare name for transitive ones. Includes every
    // dependency group because `lock` resolves all of them.
    let all_reqs = p.all_requirements()?;
    let direct = |norm: &str| -> Option<String> {
        // Prefer the requirement whose marker is active for this interpreter;
        // fall back to any same-name requirement so source dependencies keep
        // their manifest reference even when platform-specific.
        all_reqs
            .iter()
            .find(|r| active_requirement_name(r, &env, &[]).as_deref() == Some(norm))
            .or_else(|| {
                all_reqs
                    .iter()
                    .find(|r| project::requirement_name(r) == norm)
            })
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

    let client = project_client(&root, &p)?;
    let cache_root = cache_root_for(&root, &p);
    let resolution =
        source::resolve_with_sources(&client, &reqs, &interpreter.version, &root, &cache_root)
            .await?;
    let lockfile = lock::from_resolution(&resolution, p.project.requires_python.clone());
    lock::write(&lockfile, &root)?;
    sync_project(false, false, &GroupSelection::default()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkg(name: &str, deps: &[&str]) -> lock::LockedPackage {
        lock::LockedPackage {
            name: name.to_string(),
            version: "1.0.0".to_string(),
            requires_dist: deps.iter().map(|s| s.to_string()).collect(),
            files: Vec::new(),
            source: None,
        }
    }

    fn fixture() -> lock::Lockfile {
        lock::Lockfile {
            version: lock::LOCK_VERSION,
            requires_python: Some(">=3.9".to_string()),
            package: vec![
                pkg(
                    "app",
                    &[
                        "dep>=1",
                        "winonly; sys_platform == 'win32'",
                        "extra-dep; extra == 'feature'",
                    ],
                ),
                pkg("dep", &[]),
                pkg("winonly", &[]),
                pkg("extra-dep", &[]),
            ],
        }
    }

    fn env_for(major: u32, minor: u32) -> MarkerEnvironment {
        resolve::marker_env(&python::Version {
            major,
            minor,
            patch: 0,
        })
    }

    #[test]
    fn closure_evaluates_markers_and_extras() {
        let lock = fixture();
        let env = env_for(3, 12);
        let (selected, active) = lock_closure(&lock, &["app".to_string()], &env, None).unwrap();
        assert!(selected.contains("app"));
        assert!(selected.contains("dep"));
        assert!(!selected.contains("winonly"));
        assert!(!selected.contains("extra-dep"));
        assert!(active.get("app").is_none_or(Vec::is_empty));

        let (selected, active) =
            lock_closure(&lock, &["app[feature]".to_string()], &env, None).unwrap();
        assert!(selected.contains("extra-dep"), "{selected:?}");
        assert!(active["app"].iter().any(|e| e.as_ref() == "feature"));
    }

    #[test]
    fn closure_skips_marker_false_roots_without_requiring_lock_entries() {
        let lock = fixture();
        let env = env_for(3, 12);
        // Missing package behind a false marker must not error even in strict mode.
        let root = Path::new("/tmp/project");
        let (selected, _) = lock_closure(
            &lock,
            &[
                "missing; sys_platform == 'win32'".to_string(),
                "winonly; sys_platform == 'win32'".to_string(),
            ],
            &env,
            Some(root),
        )
        .unwrap();
        assert!(selected.is_empty(), "{selected:?}");

        // A missing marker-true root still errors in strict mode.
        let err = lock_closure(&lock, &["missing".to_string()], &env, Some(root)).unwrap_err();
        assert!(err.to_string().contains("not in"), "{err}");
    }

    #[test]
    fn closure_activates_extras_requested_later() {
        let lock = fixture();
        let env = env_for(3, 12);
        let (selected, _) = lock_closure(
            &lock,
            &["app".to_string(), "app[feature]".to_string()],
            &env,
            None,
        )
        .unwrap();
        assert!(selected.contains("extra-dep"), "{selected:?}");
    }

    #[test]
    fn marker_env_matches_host_platform() {
        let env = env_for(3, 12);
        if cfg!(target_os = "windows") {
            assert_eq!(env.os_name(), "nt");
            assert_eq!(env.platform_system(), "Windows");
            assert_eq!(env.sys_platform(), "win32");
        } else if cfg!(target_os = "macos") {
            assert_eq!(env.os_name(), "posix");
            assert_eq!(env.platform_system(), "Darwin");
            assert_eq!(env.sys_platform(), "darwin");
        } else {
            assert_eq!(env.os_name(), "posix");
            assert_eq!(env.platform_system(), "Linux");
            assert_eq!(env.sys_platform(), "linux");
        }
        assert!(!env.platform_machine().is_empty());
    }
}
