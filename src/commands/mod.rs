//! Command implementations, grouped by concern. `main.rs` only parses
//! CLI args and dispatches here.

pub(crate) mod env;
pub(crate) mod misc;
pub(crate) mod package;
pub(crate) mod project;
pub(crate) mod python;

use anyhow::Result;

// `project`/`python` names are taken by the submodules below — alias the
// crate modules they wrap.
use crate::project as manifest;
use crate::python as interpreters;
use crate::{cache, config, gitignore, lock, pypi, resolve, source, venv};

/// Create `.venv` when missing so `add`/`remove` work on a fresh project.
/// Honors `[tool.pyspace] python` / `.python-version` via `select_with`.
pub(crate) fn ensure_venv(root: &std::path::Path, python_spec: Option<&str>) -> Result<()> {
    venv::remove_state(root)?;
    let interpreter = interpreters::select_with(root, python_spec)?;
    if venv::exists(root) {
        // Recreate when the venv's interpreter no longer matches the
        // selected one (e.g. after `python use` or a pin change).
        let venv_python = venv::venv_path(root).join("bin/python");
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
    gitignore::ensure(root, &gitignore_extras(root, &locked_package_names(root)))?;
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

/// Extra `.gitignore` patterns for the managed block: per-package rules
/// from the global config (`~/.config/pyspace/config.toml`) for locked
/// dependencies, plus project patterns from `[tool.pyspace] gitignore`.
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
        for pat in &p.pyspace.gitignore {
            if !extras.contains(pat) {
                extras.push(pat.clone());
            }
        }
    }
    extras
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

/// PATH with the project's `.venv/bin` prepended.
pub(crate) fn venv_path_env(venv_root: &std::path::Path) -> Result<std::ffi::OsString> {
    let mut paths = vec![venv_root.join("bin")];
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
    if let Some(dir) = std::env::var_os("PYSPACE_CACHE_DIR") {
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
        .or_else(|| p.pyspace.index_url.clone());
    let cache_root = cache_root_for(root, p);
    Ok(pypi::PyPiClient::new(index)?.with_metadata_cache(cache::metadata_dir_in(&cache_root)))
}
