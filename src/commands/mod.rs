//! Command implementations, grouped by concern. `main.rs` only parses
//! CLI args and dispatches here.

pub(crate) mod env;
pub(crate) mod ephemeral;
pub(crate) mod gitignore_cmd;
pub(crate) mod misc;
pub(crate) mod package;
pub(crate) mod project;
pub(crate) mod python;

use anyhow::Result;
use futures_util::StreamExt;

// `project`/`python` names are taken by the submodules below — alias the
// crate modules they wrap.
use crate::project as manifest;
use crate::python as interpreters;
use crate::{build, cache, config, gitignore, install, lock, pypi, resolve, source, ui, venv};

/// Create `.venv` when missing so `add`/`remove` work on a fresh project.
/// Honors `[tool.pyspace] python` / `.python-version` via `select_with`.
pub(crate) fn ensure_venv(root: &std::path::Path, python_spec: Option<&str>) -> Result<()> {
    venv::remove_state(root)?;
    let interpreter = interpreters::select_with(root, python_spec)?;
    if venv::exists(root) {
        // Recreate when the venv's interpreter no longer matches the
        // selected one (e.g. after `python use` or a pin change).
        let venv_python = venv::python_path(&venv::venv_path(root));
        let matches = interpreters::describe(&venv_python).is_ok_and(|i| {
            i.version == interpreter.version && i.implementation == interpreter.implementation
        });
        if matches {
            return Ok(());
        }
        venv::clear(root)?;
        eprintln!(
            "Recreating .venv for Python {} ({})",
            interpreter.version,
            interpreter.path.display()
        );
    }
    let v = venv::create(root, &interpreter)?;
    let should_manage = manifest::load(root)
        .map(|p| should_manage_gitignore(root, &p))
        .unwrap_or_else(|_| {
            !crate::gitignore_registry::disabled_by_env()
                && (root.join(".git").exists() || root.join(".gitignore").exists())
        });
    if should_manage {
        // best-effort: do not fail venv creation because .gitignore write failed
        let _ = gitignore::ensure(root, &gitignore_extras(root, &locked_package_names(root)));
    }
    // Diagnostics go to stderr: `pyspace activate` prints an eval-able
    // script on stdout, and any extra line there breaks `eval`.
    eprintln!(
        "Created venv at {} using {} ({})",
        v.path.display(),
        interpreter.path.display(),
        v.interpreter_version
    );
    Ok(())
}

/// Legacy extra `.gitignore` patterns for the managed block base: per-package
/// rules from global config and legacy `[tool.pyspace] gitignore` patterns.
pub(crate) fn gitignore_extras(root: &std::path::Path, locked: &[String]) -> Vec<String> {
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
    if let Ok(p) = manifest::load(root) {
        for pat in p.pyspace.gitignore.legacy_patterns() {
            if !extras.contains(&pat) {
                extras.push(pat);
            }
        }
    }
    extras
}

pub(crate) fn planned_gitignore_changes(
    root: &std::path::Path,
    project_cfg: &manifest::PyProject,
    rules: &crate::gitignore_registry::RuleSet,
) -> (std::collections::BTreeMap<String, Vec<String>>, Vec<String>) {
    let cfg = project_cfg.pyspace.gitignore.config();
    let packages = project_manifest_packages(root);
    let mut add: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for pkg in &packages {
        if cfg.ignore_packages.iter().any(|p| p == pkg) {
            continue;
        }
        if let Some(custom) = cfg.custom.get(pkg) {
            let pats = crate::gitignore_registry::sanitize_patterns(custom.clone());
            if !pats.is_empty() {
                add.insert(pkg.clone(), pats);
            }
            continue;
        }
        if let Some(patterns) = rules.lookup(pkg) {
            let pats = crate::gitignore_registry::sanitize_patterns(patterns);
            if !pats.is_empty() {
                add.insert(pkg.clone(), pats);
            }
        }
    }
    let managed = gitignore::managed_package_sections(root);
    let remove: Vec<String> = managed
        .keys()
        .filter(|k| !packages.iter().any(|p| p == *k))
        .cloned()
        .collect();
    (add, remove)
}

pub(crate) fn project_manifest_packages(root: &std::path::Path) -> Vec<String> {
    let Ok(p) = manifest::load(root) else {
        return Vec::new();
    };
    let specs = p.all_requirements().unwrap_or_else(|_| {
        let mut raw: Vec<String> = Vec::new();
        for req in &p.project.dependencies {
            if !raw.contains(req) {
                raw.push(req.clone());
            }
        }
        for req in &p.pyspace.dev_dependencies {
            if !raw.contains(req) {
                raw.push(req.clone());
            }
        }
        for entries in p.dependency_groups.values() {
            for entry in entries {
                if let manifest::DependencyGroupEntry::Requirement(req) = entry
                    && !raw.contains(req)
                {
                    raw.push(req.clone());
                }
            }
        }
        raw
    });
    let mut names = Vec::new();
    for spec in &specs {
        let name = crate::gitignore_registry::strip_specifier(spec);
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Whether `.gitignore` management is enabled by env/config regardless of
/// whether a `.gitignore` file already exists.
pub(crate) fn gitignore_management_enabled(project_cfg: &manifest::PyProject) -> bool {
    !crate::gitignore_registry::disabled_by_env() && project_cfg.pyspace.gitignore.config().enabled
}

pub(crate) fn should_manage_gitignore(
    root: &std::path::Path,
    project_cfg: &manifest::PyProject,
) -> bool {
    if !gitignore_management_enabled(project_cfg) {
        return false;
    }
    let cfg = project_cfg.pyspace.gitignore.config();
    let has_git = root.join(".git").exists();
    let has_gitignore = root.join(".gitignore").exists();
    if has_gitignore {
        return true;
    }
    has_git && cfg.create_if_missing
}

/// Warn once per command when registry rules could not be loaded (offline
/// with no fresh cache, or the registry is unreachable). Never fatal.
fn warn_gitignore_registry(source: &str) {
    if source.starts_with("remote")
        || source.starts_with("cache (fresh)")
        || source.starts_with("cache (304")
    {
        return;
    }
    if source.starts_with("stale cache") {
        eprintln!(
            "warning: .gitignore package registry refresh failed; using cached rules ({source})"
        );
        return;
    }
    eprintln!(
        "warning: .gitignore package rules unavailable ({source}); continuing without them \
         (set PYSPACE_NO_GITIGNORE=1 to disable .gitignore management)"
    );
}

/// Apply package-attributed gitignore rules for newly added packages (best-effort).
/// Never fails the caller on registry/network issues.
/// This only adds missing managed sections; it does not remove orphaned sections.
pub(crate) async fn apply_package_gitignore_rules(
    root: &std::path::Path,
    packages: &[String],
    force_refresh: bool,
) {
    let Ok(project_cfg) = manifest::load(root) else {
        return;
    };
    if !should_manage_gitignore(root, &project_cfg) {
        return;
    }
    let cfg = project_cfg.pyspace.gitignore.config();
    if !cfg.auto_update && !force_refresh {
        return;
    }

    let (rules, source) = crate::gitignore_registry::resolve_rules(force_refresh).await;
    warn_gitignore_registry(&source);
    let mut add: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    for pkg in packages {
        let norm = crate::gitignore_registry::strip_specifier(pkg);
        if norm.is_empty() || cfg.ignore_packages.iter().any(|p| p == &norm) {
            continue;
        }
        // local custom override takes precedence.
        if let Some(custom) = cfg.custom.get(&norm) {
            let pats = crate::gitignore_registry::sanitize_patterns(custom.clone());
            if !pats.is_empty() {
                add.insert(norm, pats);
            }
            continue;
        }
        if let Some(patterns) = rules.lookup(&norm) {
            let pats = crate::gitignore_registry::sanitize_patterns(patterns);
            if !pats.is_empty() {
                add.insert(norm, pats);
            }
        }
    }

    let base_extra = gitignore_extras(root, &locked_package_names(root));
    let Ok(result) = gitignore::ensure_with_sections(root, &base_extra, &add, &[]) else {
        return;
    };
    if !result.added.is_empty() {
        let from = if packages.len() == 1 {
            crate::gitignore_registry::strip_specifier(&packages[0])
        } else {
            "packages".to_string()
        };
        println!(
            "Updated .gitignore (+{} entr{} from {})",
            result.added.len(),
            if result.added.len() == 1 { "y" } else { "ies" },
            from
        );
    }
}

async fn reconcile_project_gitignore_inner(
    root: &std::path::Path,
    project_cfg: &manifest::PyProject,
    force_refresh: bool,
) -> Result<()> {
    let (rules, source) = crate::gitignore_registry::resolve_rules(force_refresh).await;
    warn_gitignore_registry(&source);
    let (add, remove) = planned_gitignore_changes(root, project_cfg, &rules);
    let base_extra = gitignore_extras(root, &locked_package_names(root));
    let result = gitignore::ensure_with_sections(root, &base_extra, &add, &remove)?;
    if !result.added.is_empty() || !result.removed.is_empty() {
        println!(
            "Updated .gitignore (+{} / -{} managed entries)",
            result.added.len(),
            result.removed.len()
        );
    }
    Ok(())
}

/// Reconcile managed gitignore sections against current manifest dependencies.
/// Removes orphaned package sections and ensures declared packages have rules.
pub(crate) async fn reconcile_project_gitignore(root: &std::path::Path) {
    let Ok(project_cfg) = manifest::load(root) else {
        return;
    };
    if !should_manage_gitignore(root, &project_cfg) {
        return;
    }
    let cfg = project_cfg.pyspace.gitignore.config();
    if !cfg.auto_update {
        return;
    }
    if let Err(e) = reconcile_project_gitignore_inner(root, &project_cfg, false).await {
        eprintln!("warning: failed to update .gitignore: {e}");
    }
}

/// Normalized package names from `pyspace.lock` (empty when absent).
pub(crate) fn locked_package_names(root: &std::path::Path) -> Vec<String> {
    lock::read(root)
        .map(|l| {
            l.package
                .iter()
                .map(|p| pypi::normalize_name(&p.name))
                .collect()
        })
        .unwrap_or_default()
}

/// PATH with the project's venv script directory prepended.
pub(crate) fn venv_path_env(venv_root: &std::path::Path) -> Result<std::ffi::OsString> {
    let mut paths = vec![venv::bin_dir(venv_root)];
    paths.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    Ok(std::env::join_paths(paths)?)
}

/// Resolve a locked package's source to a local checkout dir.
pub(crate) fn source_dir(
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

/// Install every package in `lockfile` into `venv_root`, reusing cached
/// wheels and content-addressed store links. `project_root` resolves
/// relative path sources; `announce` controls progress/status output so
/// ephemeral environments stay quiet on stdout.
pub(crate) async fn install_lockfile_into(
    client: &pypi::PyPiClient,
    interpreter: &interpreters::Interpreter,
    cache_root: &std::path::Path,
    lockfile: &lock::Lockfile,
    project_root: &std::path::Path,
    venv_root: &std::path::Path,
    announce: bool,
) -> Result<usize> {
    let site_packages = install::site_packages(venv_root)?;
    let venv_bin = venv::bin_dir(venv_root);
    let cache_dir = cache::wheels_dir_in(cache_root);

    use std::io::IsTerminal;
    let mp = (announce && std::io::stderr().is_terminal()).then(indicatif::MultiProgress::new);
    let pkg_pb = if announce {
        mp.as_ref().map(|m| {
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
        })
    } else {
        None
    };
    let print_line = |line: String| {
        if !announce {
            return;
        }
        match &mp {
            Some(m) => {
                let _ = m.println(line);
            }
            None => println!("{line}"),
        }
    };

    // Prepare all wheel downloads concurrently (bounded by the client's
    // semaphore and this stream's concurrency cap). Builds stay serial to
    // keep progress output and shared build-env setup deterministic.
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
        let dist = install::select_dist(&dists, interpreter)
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
        let mut source_scratch: Option<std::path::PathBuf> = None;
        let wheel = if let Some(src) = &pkg.source {
            let srcdir = source_dir(project_root, cache_root, src)?;
            print_line(format!("  building {} from source", pkg.name));
            let env_root = cache_root.join("build");
            let ctx = build::BuildContext {
                client,
                interpreter,
                env_root: &env_root,
                wheel_cache: &cache_dir,
                mp: mp.as_ref(),
            };
            let wheel = build::build_wheel_from_dir(&ctx, &srcdir, &pkg.name)
                .await
                .map_err(|e| anyhow::anyhow!("source build failed for {}: {e}", pkg.name))?;
            // Local source builds land in a private scratch directory; remove
            // it once the wheel has been installed so cache builds don't leak.
            source_scratch = wheel.parent().map(std::path::Path::to_path_buf);
            wheel
        } else {
            let dists: Vec<pypi::DistFile> = pkg.files.iter().map(pypi::DistFile::from).collect();
            let dist = install::select_dist(&dists, interpreter)
                .ok_or_else(|| anyhow::anyhow!("no files for {}", pkg.name))?;
            if dist.packagetype == "bdist_wheel" {
                match fetched.get(&pkg.name) {
                    Some(Ok(path)) => path.clone(),
                    Some(Err(e)) => {
                        anyhow::bail!("download failed for {}: {e}", pkg.name)
                    }
                    None => {
                        install::fetch(client, dist, &cache_dir, &pkg.name, mp.as_ref()).await?
                    }
                }
            } else {
                // sdist → PEP 517 build into a wheel first.
                print_line(format!("  building {} from sdist", pkg.name));
                let env_root = cache_root.join("build");
                let ctx = build::BuildContext {
                    client,
                    interpreter,
                    env_root: &env_root,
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
        let install_result = (|| -> Result<()> {
            install::uninstall(&site_packages, &venv_bin, &pkg.name)?;
            install::install_wheel(&wheel, &site_packages, &venv_bin)
                .map_err(|e| anyhow::anyhow!("failed to install {}: {e}", pkg.name))?;
            Ok(())
        })();
        if let Some(dir) = source_scratch {
            let _ = std::fs::remove_dir_all(dir);
        }
        install_result?;
        if let Some(pb) = &pkg_pb {
            pb.inc(1);
        }
        installed += 1;
        print_line(format!("[{}] {} == {}", ui::ok("+"), pkg.name, pkg.version));
    }
    if let Some(pb) = &pkg_pb {
        pb.finish_and_clear();
        if let Some(m) = &mp {
            m.remove(pb);
        }
    }
    Ok(installed)
}

pub(crate) fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Effective cache root for a project: `PYSPACE_CACHE_DIR` env >
/// `[tool.pyspace] cache-dir` (relative paths resolve against the project
/// root) > XDG/default global cache. This mirrors `project_client`'s
/// `PYPI_INDEX_URL` precedence.
pub(crate) fn cache_root_for(
    root: &std::path::Path,
    p: &manifest::PyProject,
) -> std::path::PathBuf {
    if let Some(dir) = std::env::var_os("PYSPACE_CACHE_DIR").filter(|v| !v.is_empty()) {
        return std::path::PathBuf::from(dir);
    }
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
pub(crate) fn project_client(
    root: &std::path::Path,
    p: &manifest::PyProject,
) -> Result<pypi::PyPiClient> {
    let index = std::env::var("PYPI_INDEX_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .or_else(|| {
            p.pyspace
                .index_url
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        });
    let cache_root = cache_root_for(root, p);
    Ok(pypi::PyPiClient::new(index)?.with_metadata_cache(cache::metadata_dir_in(&cache_root)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_packages_include_pep735_dependency_groups() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            r#"
[project]
name = "demo"
version = "0.1.0"
dependencies = ["requests>=2"]

[tool.pyspace]
dev-dependencies = ["ruff"]

[dependency-groups]
test = ["pytest", "my-tool[extra]"]
lint = [{ include-group = "test" }, "mypy"]
"#,
        )
        .unwrap();
        let packages = project_manifest_packages(dir.path());
        for expected in ["requests", "ruff", "pytest", "my-tool", "mypy"] {
            assert!(packages.contains(&expected.to_string()), "{packages:?}");
        }
    }

    #[test]
    fn manifest_packages_fall_back_to_raw_group_entries_on_expansion_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            r#"
[project]
name = "demo"
version = "0.1.0"
dependencies = ["requests"]

[dependency-groups]
broken = [{ include-group = "missing" }, "still-here"]
"#,
        )
        .unwrap();
        let packages = project_manifest_packages(dir.path());
        assert!(packages.contains(&"requests".to_string()), "{packages:?}");
        assert!(packages.contains(&"still-here".to_string()), "{packages:?}");
    }
}
