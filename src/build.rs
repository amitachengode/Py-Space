//! PEP 517 sdist → wheel builds.
//!
//! When the lockfile pins a package that only publishes an sdist, we:
//! 1. download and unpack the sdist,
//! 2. read `[build-system]` from its `pyproject.toml` (PEP 518),
//! 3. resolve + install the declared build requirements into an isolated
//!    build environment under the global cache,
//! 4. drive the build backend's `build_wheel` hook with a small embedded
//!    Python script running on the project interpreter.

use std::io::Read;
use std::path::{Path, PathBuf};

use futures_util::StreamExt;
use serde::Deserialize;
use sha2::Digest;
use thiserror::Error;

use crate::install::{self, InstallError};
use crate::pypi::{DistFile, PyPiClient};
use crate::resolve::{self, ResolveError};

#[derive(Debug, Error)]
pub enum BuildError {
    #[error("failed to unpack sdist `{0}`: {1}")]
    Unpack(String, String),
    #[error("sdist `{0}` has no pyproject.toml or setup.py")]
    NoBuildConfig(String),
    #[error("failed to parse build-system table: {0}")]
    BadBuildSystem(String),
    #[error("build dependency resolution failed: {0}")]
    Resolve(#[from] ResolveError),
    #[error("failed to install build dependencies: {0}")]
    InstallDeps(#[from] InstallError),
    #[error("build backend failed for `{0}`: {1}")]
    Backend(String, String),
    #[error("build backend produced no wheel in output dir")]
    NoWheelProduced,
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
}

/// PEP 518 `[build-system]` table.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
struct BuildSystem {
    requires: Option<Vec<String>>,
    #[serde(default = "default_backend")]
    build_backend: String,
    #[serde(default)]
    backend_path: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct PyprojectBuildSystem {
    #[serde(rename = "build-system")]
    build_system: Option<BuildSystem>,
}

fn default_backend() -> String {
    "setuptools.build_meta:__legacy__".to_string()
}

impl Default for BuildSystem {
    fn default() -> Self {
        Self {
            requires: None,
            build_backend: default_backend(),
            backend_path: Vec::new(),
        }
    }
}

/// Effective build requirements (PEP 517 fallback when unspecified).
fn build_requires(bs: &BuildSystem) -> Vec<String> {
    bs.requires
        .clone()
        .unwrap_or_else(|| vec!["setuptools>=40.8.0".to_string()])
}

/// Read `[build-system]` from `<srcdir>/pyproject.toml`. Missing file or
/// table falls back to the PEP 517 legacy defaults.
fn read_build_system(srcdir: &Path) -> Result<BuildSystem, BuildError> {
    let manifest = srcdir.join("pyproject.toml");
    let text = match std::fs::read_to_string(&manifest) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BuildSystem::default()),
        Err(e) => return Err(e.into()),
    };
    let doc: PyprojectBuildSystem =
        toml::from_str(&text).map_err(|e| BuildError::BadBuildSystem(e.to_string()))?;
    let Some(bs) = doc.build_system else {
        return Ok(BuildSystem::default());
    };
    Ok(bs)
}

/// Unpack a `.tar.gz`/`.zip` sdist archive into `dest`, returning the
/// directory containing the actual source tree.
const MAX_SDIST_EXTRACTED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_SDIST_ENTRIES: usize = 100_000;

fn copy_entry_limited<R: Read + ?Sized>(
    reader: &mut R,
    out: &mut std::fs::File,
    extracted: &mut u64,
    limit: u64,
) -> std::io::Result<()> {
    let remaining = limit.saturating_sub(*extracted);
    let mut limited = (&mut *reader).take(remaining.saturating_add(1));
    let copied = std::io::copy(&mut limited, out)?;
    if copied > remaining {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("sdist archive expands beyond the {limit}-byte limit"),
        ));
    }
    *extracted += copied;
    Ok(())
}

fn unpack_sdist(archive: &Path, dest: &Path) -> Result<PathBuf, BuildError> {
    let name = archive
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        let f = std::fs::File::open(archive)?;
        let gz = flate2::read::GzDecoder::new(f);
        let mut ar = tar::Archive::new(gz);
        unpack_tar(&mut ar, dest).map_err(|e| BuildError::Unpack(name.clone(), e.to_string()))?;
    } else if name.ends_with(".zip") {
        let f = std::fs::File::open(archive)?;
        let mut z =
            zip::ZipArchive::new(f).map_err(|e| BuildError::Unpack(name.clone(), e.to_string()))?;
        unpack_zip(&mut z, dest).map_err(|e| BuildError::Unpack(name.clone(), e.to_string()))?;
    } else {
        return Err(BuildError::Unpack(
            name,
            "unsupported sdist format (want .tar.gz or .zip)".into(),
        ));
    }
    find_source_dir(dest).ok_or_else(|| BuildError::NoBuildConfig(name))
}

/// Extract tar entries, stripping a single common top-level component is
/// NOT done here — sdists already nest under `name-version/`.
fn unpack_tar<R: Read>(ar: &mut tar::Archive<R>, dest: &Path) -> std::io::Result<()> {
    unpack_tar_limited(ar, dest, MAX_SDIST_EXTRACTED_BYTES, MAX_SDIST_ENTRIES)
}

fn unpack_tar_limited<R: Read>(
    ar: &mut tar::Archive<R>,
    dest: &Path,
    max_bytes: u64,
    max_entries: usize,
) -> std::io::Result<()> {
    let mut entries = 0usize;
    let mut extracted = 0u64;
    for entry in ar.entries()? {
        entries += 1;
        if entries > max_entries {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("sdist archive contains more than {max_entries} entries"),
            ));
        }
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let rel = sanitize(&path);
        let Some(rel) = rel else { continue };
        let out = dest.join(&rel);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            std::fs::create_dir_all(&out)?;
        } else if kind.is_symlink() {
            // Only allow relative symlinks whose target stays inside dest.
            let Some(target) = entry.link_name()? else {
                continue;
            };
            if sanitize(&target).is_none() {
                continue;
            }
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p)?;
            }
            if out.symlink_metadata().is_ok() {
                let _ = std::fs::remove_file(&out);
            }
            #[cfg(unix)]
            {
                let _ = std::os::unix::fs::symlink(&target, &out);
            }
        } else if kind.is_hard_link() {
            let Some(target) = entry.link_name()? else {
                continue;
            };
            let Some(target_rel) = sanitize(&target) else {
                continue;
            };
            let target_path = dest.join(target_rel);
            if !target_path.is_file() {
                continue;
            }
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p)?;
            }
            if out.symlink_metadata().is_ok() {
                let _ = std::fs::remove_file(&out);
            }
            let _ = std::fs::hard_link(&target_path, &out);
        } else if kind.is_file() {
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p)?;
            }
            let mode = entry.header().mode().ok();
            let mut f = std::fs::File::create(&out)?;
            if let Err(e) = copy_entry_limited(&mut entry, &mut f, &mut extracted, max_bytes) {
                drop(f);
                let _ = std::fs::remove_file(&out);
                return Err(e);
            }
            #[cfg(unix)]
            if let Some(mode) = mode {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode & 0o777));
            }
        }
        // Other entry types (devices, fifos, pax headers) are skipped.
    }
    Ok(())
}

fn zip_io_error(error: zip::result::ZipError) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
}

fn unpack_zip(z: &mut zip::ZipArchive<std::fs::File>, dest: &Path) -> std::io::Result<()> {
    unpack_zip_limited(z, dest, MAX_SDIST_EXTRACTED_BYTES, MAX_SDIST_ENTRIES)
}

fn unpack_zip_limited(
    z: &mut zip::ZipArchive<std::fs::File>,
    dest: &Path,
    max_bytes: u64,
    max_entries: usize,
) -> std::io::Result<()> {
    let mut extracted = 0u64;
    if z.len() > max_entries {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("sdist archive contains more than {max_entries} entries"),
        ));
    }
    for i in 0..z.len() {
        let mut entry = z.by_index(i).map_err(zip_io_error)?;
        let name = entry.name().map_err(zip_io_error)?.into_owned();
        if name.ends_with('/') {
            continue;
        }
        let Some(rel) = sanitize(std::path::Path::new(&name)) else {
            continue;
        };
        let out = dest.join(&rel);
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut f = std::fs::File::create(&out)?;
        if let Err(e) = copy_entry_limited(&mut entry, &mut f, &mut extracted, max_bytes) {
            drop(f);
            let _ = std::fs::remove_file(&out);
            return Err(e);
        }
    }
    Ok(())
}

/// Reject absolute paths and `..` components (zip-slip / tar-slip).
fn sanitize(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(c) => out.push(c),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Locate the actual source directory: a single top-level dir wins;
/// otherwise the dir holding `pyproject.toml`/`setup.py`.
fn find_source_dir(dest: &Path) -> Option<PathBuf> {
    let mut entries: Vec<PathBuf> = std::fs::read_dir(dest)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    if entries.len() == 1 {
        return Some(entries.remove(0));
    }
    if dest.join("pyproject.toml").exists() || dest.join("setup.py").exists() {
        return Some(dest.to_path_buf());
    }
    // Multiple top-level dirs: look for the one containing build files.
    for d in &entries {
        if d.join("pyproject.toml").exists() || d.join("setup.py").exists() {
            return Some(d.clone());
        }
    }
    entries.into_iter().next()
}

/// Embedded PEP 517 driver. Args: srcdir, outdir, build_site, backend,
/// hook, then backend-path entries (relative to srcdir). `hook` is a
/// backend callable taking the output dir (`build_wheel`, `build_sdist`,
/// ...). Prints the artifact basename on the last stdout line.
const PEP517_DRIVER: &str = r#"
import importlib
import os
import sys

srcdir, outdir, build_site, backend_spec, hook = sys.argv[1:6]
backend_paths = sys.argv[6:]

sys.path.insert(0, build_site)
for p in backend_paths:
    sys.path.insert(0, os.path.join(srcdir, p))

os.chdir(srcdir)
module_name, _, obj_path = backend_spec.partition(":")
backend = importlib.import_module(module_name)
for part in obj_path.split("."):
    if part:
        backend = getattr(backend, part)

os.makedirs(outdir, exist_ok=True)
result = getattr(backend, hook)(outdir)
print("PYSPACE_ARTIFACT=" + os.path.basename(os.path.abspath(result)))
"#;

/// Deterministic hash for build-env reuse. The interpreter and platform
/// are part of the key: a wheel built for one Python/architecture must not
/// be reused by another.
fn env_hash(bs: &BuildSystem, ctx: &BuildContext<'_>) -> String {
    let mut h = sha2::Sha256::new();
    h.update(bs.build_backend.as_bytes());
    h.update(ctx.interpreter.path.to_string_lossy().as_bytes());
    h.update(ctx.interpreter.version.to_string().as_bytes());
    h.update(std::env::consts::OS.as_bytes());
    h.update(std::env::consts::ARCH.as_bytes());
    for r in &build_requires(bs) {
        h.update(b"\0");
        h.update(r.as_bytes());
    }
    for p in &bs.backend_path {
        h.update(b"\x01");
        h.update(p.as_bytes());
    }
    h.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Shared inputs for PEP 517 builds: index client, target interpreter,
/// and the cache dirs backend envs/artifacts live under.
pub struct BuildContext<'a> {
    pub client: &'a PyPiClient,
    pub interpreter: &'a crate::python::Interpreter,
    pub env_root: &'a Path,
    pub wheel_cache: &'a Path,
    pub mp: Option<&'a indicatif::MultiProgress>,
}

fn unique_scratch_dir(base: &Path, prefix: &str) -> Result<PathBuf, BuildError> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nonce = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = base.join(format!(".{prefix}.{}.{nonce}.tmp", std::process::id()));
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn unique_scratch_file(base: &Path, prefix: &str, extension: &str) -> PathBuf {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nonce = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    base.join(format!(
        ".{prefix}.{}.{nonce}.{extension}",
        std::process::id()
    ))
}

/// Move a built artifact into its destination, replacing an existing file
/// atomically where the platform allows it.
fn move_artifact(src: &Path, dest: &Path) -> Result<(), BuildError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::rename(src, dest).is_ok() {
        return Ok(());
    }
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("artifact");
    let tmp = unique_scratch_file(
        dest.parent().unwrap_or_else(|| Path::new(".")),
        &format!("{name}.move"),
        "tmp",
    );
    if let Err(e) = std::fs::copy(src, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    if let Err(e) = crate::fsutil::replace_file(&tmp, dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    let _ = std::fs::remove_file(src);
    Ok(())
}

/// Ensure the isolated build env for `bs` exists: resolve build requires,
/// download wheels, install into `<env>/site-packages`.
async fn ensure_build_env(ctx: &BuildContext<'_>, bs: &BuildSystem) -> Result<PathBuf, BuildError> {
    let env = ctx.env_root.join(env_hash(bs, ctx));
    let site = env.join("site-packages");
    let done = env.join(".complete");
    if done.exists() && site.is_dir() {
        // Refresh the marker so `cache prune` treats recently used build
        // environments as active.
        let _ = std::fs::write(&done, "");
        return Ok(site);
    }

    let resolution =
        resolve::resolve(ctx.client, &build_requires(bs), &ctx.interpreter.version).await?;
    let mut jobs: Vec<(String, DistFile)> = Vec::new();
    for (name, pkg) in &resolution.packages {
        let dist = install::select_dist(&pkg.files, ctx.interpreter)
            .ok_or_else(|| BuildError::Backend((*name).clone(), "no dist files".into()))?;
        if dist.packagetype != "bdist_wheel" {
            return Err(BuildError::Backend(
                (*name).clone(),
                "build dependency has no wheel".into(),
            ));
        }
        jobs.push((name.clone(), dist.clone()));
    }
    let results: Vec<(String, Result<PathBuf, InstallError>)> = futures_util::stream::iter(jobs)
        .map(|(name, dist)| {
            let client = ctx.client;
            let wheel_cache = ctx.wheel_cache;
            let mp = ctx.mp;
            async move {
                let res = install::fetch(client, &dist, wheel_cache, &name, mp).await;
                (name, res)
            }
        })
        .buffer_unordered(8)
        .collect()
        .await;
    let mut fetched = std::collections::BTreeMap::new();
    for (name, result) in results {
        fetched.insert(name, result?);
    }

    // Install into a private staging directory, then publish it by renaming
    // into place. Concurrent builds never observe (or wipe) a half-built
    // shared environment.
    std::fs::create_dir_all(ctx.env_root)?;
    let staging = unique_scratch_dir(ctx.env_root, "env-build")?;
    let staging_site = staging.join("site-packages");
    let staging_bin = if cfg!(windows) {
        staging.join("Scripts")
    } else {
        staging.join("bin")
    };
    let install_result: Result<(), BuildError> = (|| {
        for name in resolution.packages.keys() {
            if let Some(wheel) = fetched.get(name) {
                install::install_wheel(wheel, &staging_site, &staging_bin)?;
            }
        }
        std::fs::write(staging.join(".complete"), b"")?;
        Ok(())
    })();
    if let Err(e) = install_result {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    if std::fs::rename(&staging, &env).is_ok() {
        return Ok(site);
    }
    if done.exists() && site.is_dir() {
        let _ = std::fs::remove_dir_all(&staging);
        return Ok(site);
    }
    // A stale incomplete environment from an interrupted older run. Only
    // remove it when it still lacks the completion marker.
    if env.exists() && !(done.exists() && site.is_dir()) {
        let _ = std::fs::remove_dir_all(&env);
    }
    match std::fs::rename(&staging, &env) {
        Ok(()) => Ok(site),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&staging);
            if done.exists() && site.is_dir() {
                Ok(site)
            } else {
                Err(e.into())
            }
        }
    }
}

/// Cache key for a built wheel: sdist identity + target interpreter/platform.
fn wheel_build_key(ctx: &BuildContext<'_>, sdist: &DistFile) -> String {
    let mut h = sha2::Sha256::new();
    h.update(sdist.filename.as_bytes());
    h.update(b"\0");
    h.update(sdist.sha256.as_deref().unwrap_or("").as_bytes());
    h.update(b"\0");
    h.update(ctx.interpreter.path.to_string_lossy().as_bytes());
    h.update(b"\0");
    h.update(ctx.interpreter.version.to_string().as_bytes());
    h.update(b"\0");
    h.update(std::env::consts::OS.as_bytes());
    h.update(std::env::consts::ARCH.as_bytes());
    h.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Marker files store a bare wheel basename. Reject paths/traversal so a
/// stale or tampered marker cannot select a file outside the wheel cache.
fn safe_cached_wheel_name(name: &str) -> bool {
    !name.is_empty()
        && name.ends_with(".whl")
        && !name.contains(['/', '\\'])
        && name != "."
        && name != ".."
        && Path::new(name)
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// Build a wheel from an sdist `DistFile`. Returns the path to the built
/// `.whl` inside `wheel_cache` (cached across runs via a marker file).
pub async fn build_wheel(
    ctx: &BuildContext<'_>,
    sdist: &DistFile,
    pkg_name: &str,
) -> Result<PathBuf, BuildError> {
    // Reuse a previously built wheel when present. The marker key includes
    // the target interpreter and platform so a wheel built for one
    // Python/architecture is not reused by another. Each key gets its own
    // output directory so equal wheel filenames from different builds never
    // overwrite each other.
    let key = wheel_build_key(ctx, sdist);
    let marker = ctx.wheel_cache.join(format!("{key}.built"));
    let built_dir = ctx.wheel_cache.join("built").join(&key);
    if let Ok(text) = std::fs::read_to_string(&marker)
        && let Some(name) = text.lines().next()
        && safe_cached_wheel_name(name)
    {
        let candidate = built_dir.join(name);
        if candidate.is_file() {
            let _ = std::fs::write(&marker, name);
            return Ok(candidate);
        }
    }

    // 1. Download + unpack into a private scratch directory.
    let archive = install::fetch(ctx.client, sdist, ctx.wheel_cache, pkg_name, ctx.mp).await?;
    std::fs::create_dir_all(ctx.env_root)?;
    let unpack_root = unique_scratch_dir(ctx.env_root, "sdist-src")?;
    let build_result: Result<PathBuf, BuildError> = async {
        let srcdir = unpack_sdist(&archive, &unpack_root)?;
        compile_srcdir(ctx, &srcdir, &sdist.filename, Some(&key)).await
    }
    .await;
    let _ = std::fs::remove_dir_all(&unpack_root);
    let dest = build_result?;

    // 4. Marker for reuse.
    let wheel_name = dest
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(parent) = marker.parent() {
        std::fs::create_dir_all(parent)?;
    }
    crate::fsutil::atomic_write(&marker, wheel_name.as_bytes())?;
    Ok(dest)
}

/// Build a wheel from an already-unpacked source tree — a local directory
/// or git checkout. Always builds fresh (no marker reuse) so edits to the
/// source are picked up on every sync.
pub async fn build_wheel_from_dir(
    ctx: &BuildContext<'_>,
    srcdir: &Path,
    label: &str,
) -> Result<PathBuf, BuildError> {
    compile_srcdir(ctx, srcdir, label, None).await
}

/// Run one PEP 517 backend hook (`build_wheel`, `build_sdist`, ...) in
/// `srcdir`, writing output to `outdir`. Returns the produced artifact's
/// path inside `outdir`. The returned basename is backend-controlled —
/// callers must validate it before joining it into other paths.
fn run_backend_hook(
    ctx: &BuildContext<'_>,
    bs: &BuildSystem,
    build_site: &Path,
    srcdir: &Path,
    outdir: &Path,
    hook: &str,
    label: &str,
) -> Result<PathBuf, BuildError> {
    std::fs::create_dir_all(ctx.env_root)?;
    let driver = unique_scratch_file(ctx.env_root, "pep517-driver", "py");
    std::fs::write(&driver, PEP517_DRIVER)?;

    let mut cmd = std::process::Command::new(&ctx.interpreter.path);
    cmd.arg(&driver)
        .arg(srcdir)
        .arg(outdir)
        .arg(build_site)
        .arg(&bs.build_backend)
        .arg(hook);
    for p in &bs.backend_path {
        cmd.arg(p);
    }
    let output_result = cmd.output();
    let _ = std::fs::remove_file(&driver);
    let output = output_result?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        let tail: String = stderr
            .lines()
            .rev()
            .take(15)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join("\n");
        return Err(BuildError::Backend(label.to_string(), tail));
    }
    let name = stdout
        .lines()
        .rev()
        .find_map(|l| l.strip_prefix("PYSPACE_ARTIFACT="))
        .ok_or(BuildError::NoWheelProduced)?
        .to_string();
    // Basename-only: `../` or absolute paths from a hostile backend must
    // not escape `outdir`.
    if name
        != std::path::Path::new(&name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
    {
        return Err(BuildError::NoWheelProduced);
    }
    // A backend may return any basename; require the extension that
    // matches the hook before moving the artifact into the output dir.
    let expected_ext = if hook == "build_sdist" {
        name.ends_with(".tar.gz") || name.ends_with(".zip")
    } else {
        name.ends_with(".whl")
    };
    if !expected_ext {
        return Err(BuildError::NoWheelProduced);
    }
    let artifact = outdir.join(&name);
    if !artifact.exists() {
        return Err(BuildError::NoWheelProduced);
    }
    Ok(artifact)
}

/// Build the project's distributables (PEP 517 `build_sdist` /
/// `build_wheel`) from its source tree into `out_dir`. The wheel is built
/// directly from the source tree — not via the sdist — matching
/// `pip wheel .`/`uv build` behavior. Returns the artifact paths.
pub async fn build_project(
    ctx: &BuildContext<'_>,
    srcdir: &Path,
    out_dir: &Path,
    want_sdist: bool,
    want_wheel: bool,
    label: &str,
) -> Result<Vec<PathBuf>, BuildError> {
    let bs = read_build_system(srcdir)?;
    let build_site = ensure_build_env(ctx, &bs).await?;

    std::fs::create_dir_all(out_dir)?;
    let mut artifacts = Vec::new();
    let hooks: &[(&str, bool)] = &[("build_sdist", want_sdist), ("build_wheel", want_wheel)];
    for (hook, wanted) in hooks {
        if !wanted {
            continue;
        }
        // Private output dir per hook so concurrent builds and hooks don't
        // collide.
        let outdir = unique_scratch_dir(ctx.env_root, &format!("project-out-{hook}"))?;
        let result: Result<PathBuf, BuildError> = (|| {
            let built = run_backend_hook(ctx, &bs, &build_site, srcdir, &outdir, hook, label)?;
            let name = built.file_name().ok_or(BuildError::NoWheelProduced)?;
            let dest = out_dir.join(name);
            move_artifact(&built, &dest)?;
            Ok(dest)
        })();
        let _ = std::fs::remove_dir_all(&outdir);
        artifacts.push(result?);
    }
    Ok(artifacts)
}

/// Steps 2–4 of [`build_wheel`]: build env, PEP 517 backend, move wheel
/// into `wheel_cache`. `label` names the package in error messages.
async fn compile_srcdir(
    ctx: &BuildContext<'_>,
    srcdir: &Path,
    label: &str,
    cache_key: Option<&str>,
) -> Result<PathBuf, BuildError> {
    // 2. Build-system requires.
    let bs = read_build_system(srcdir)?;
    let build_site = ensure_build_env(ctx, &bs).await?;

    // 3. Drive the backend in a private output directory.
    std::fs::create_dir_all(ctx.env_root)?;
    let outdir = unique_scratch_dir(ctx.env_root, "wheel-out")?;
    let result: Result<PathBuf, BuildError> = (|| {
        let built = run_backend_hook(ctx, &bs, &build_site, srcdir, &outdir, "build_wheel", label)?;
        let wheel_name = built
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // The backend controls this string — require a plain `.whl` basename
        // so `../` can't redirect the move outside the cache.
        let safe_name = std::path::Path::new(&wheel_name)
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == wheel_name && n.ends_with(".whl"));
        if !safe_name {
            return Err(BuildError::NoWheelProduced);
        }

        // 4. Move into a keyed directory under the wheel cache. Local source
        // builds (no stable key) get a private directory under the build
        // root so they never overwrite each other; remove that scratch dir
        // when a move fails so failures do not leak cache directories.
        match cache_key {
            Some(key) => {
                let build_dir = ctx.wheel_cache.join("built").join(key);
                std::fs::create_dir_all(&build_dir)?;
                let dest = build_dir.join(&wheel_name);
                move_artifact(&built, &dest)?;
                Ok(dest)
            }
            None => {
                let build_dir = unique_scratch_dir(ctx.env_root, "wheel-build")?;
                let dest = build_dir.join(&wheel_name);
                if let Err(e) = move_artifact(&built, &dest) {
                    let _ = std::fs::remove_dir_all(&build_dir);
                    return Err(e);
                }
                Ok(dest)
            }
        }
    })();
    let _ = std::fs::remove_dir_all(&outdir);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_rejects_traversal() {
        assert_eq!(
            sanitize(Path::new("a/b/c.py")),
            Some(PathBuf::from("a/b/c.py"))
        );
        assert_eq!(sanitize(Path::new("./a.py")), Some(PathBuf::from("a.py")));
        assert_eq!(sanitize(Path::new("../evil.py")), None);
        assert_eq!(sanitize(Path::new("/abs/x.py")), None);
        assert_eq!(sanitize(Path::new("a/../../x")), None);
    }

    #[test]
    fn find_source_dir_prefers_single_top_dir() {
        let dir = tempfile::tempdir().unwrap();
        let inner = dir.path().join("pkg-1.0");
        std::fs::create_dir_all(inner.join("src")).unwrap();
        assert_eq!(find_source_dir(dir.path()), Some(inner));
    }

    #[test]
    fn find_source_dir_finds_pyproject() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pyproject.toml"), "[project]\nname=\"x\"\n").unwrap();
        assert_eq!(find_source_dir(dir.path()), Some(dir.path().to_path_buf()));
    }

    #[test]
    fn build_system_defaults_without_pyproject() {
        let dir = tempfile::tempdir().unwrap();
        let bs = read_build_system(dir.path()).unwrap();
        assert_eq!(bs.build_backend, "setuptools.build_meta:__legacy__");
        assert_eq!(build_requires(&bs), vec!["setuptools>=40.8.0"]);
    }

    #[test]
    fn build_system_parses_hatchling() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            "[build-system]\nrequires = [\"hatchling\"]\nbuild-backend = \"hatchling.build\"\n",
        )
        .unwrap();
        let bs = read_build_system(dir.path()).unwrap();
        assert_eq!(bs.build_backend, "hatchling.build");
        assert_eq!(bs.requires.as_deref(), Some(&["hatchling".to_string()][..]));
    }

    #[test]
    fn cached_wheel_marker_names_are_restricted_to_basenames() {
        assert!(safe_cached_wheel_name("pkg-1.0-py3-none-any.whl"));
        for bad in [
            "",
            "pkg.tar.gz",
            "../pkg-1.0-py3-none-any.whl",
            "dir/pkg-1.0-py3-none-any.whl",
            "dir\\pkg-1.0-py3-none-any.whl",
            ".",
            "..",
        ] {
            assert!(!safe_cached_wheel_name(bad), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn built_wheel_cache_is_keyed_and_reused_without_network() {
        let dir = tempfile::tempdir().unwrap();
        let client = PyPiClient::new(None)
            .unwrap()
            .with_offline(true)
            .with_retries(0, std::time::Duration::from_millis(1));
        let interpreter = crate::python::Interpreter {
            path: PathBuf::from("/usr/bin/python3.12"),
            version: crate::python::Version {
                major: 3,
                minor: 12,
                patch: 1,
            },
            implementation: "cpython".into(),
        };
        let env_root = dir.path().join("build");
        let wheel_cache = dir.path().join("wheels");
        let ctx = BuildContext {
            client: &client,
            interpreter: &interpreter,
            env_root: &env_root,
            wheel_cache: &wheel_cache,
            mp: None,
        };
        let sdist = DistFile {
            filename: "pkg-1.0.tar.gz".into(),
            url: "https://example.invalid/pkg-1.0.tar.gz".into(),
            sha256: Some("a".repeat(64)),
            requires_python: None,
            packagetype: "sdist".into(),
        };
        let key = wheel_build_key(&ctx, &sdist);
        let built_dir = wheel_cache.join("built").join(&key);
        std::fs::create_dir_all(&built_dir).unwrap();
        let wheel_name = "pkg-1.0-py3-none-any.whl";
        let built_wheel = built_dir.join(wheel_name);
        std::fs::write(&built_wheel, b"wheel-bytes").unwrap();
        std::fs::write(wheel_cache.join(format!("{key}.built")), wheel_name).unwrap();
        assert_eq!(build_wheel(&ctx, &sdist, "pkg").await.unwrap(), built_wheel);

        // A different sdist identity (same filename, different digest) uses a
        // different keyed directory and must not reuse the first wheel.
        let mut other = sdist.clone();
        other.sha256 = Some("b".repeat(64));
        let other_key = wheel_build_key(&ctx, &other);
        assert_ne!(key, other_key);
        assert!(
            !wheel_cache
                .join("built")
                .join(&other_key)
                .join(wheel_name)
                .exists()
        );
        let err = build_wheel(&ctx, &other, "pkg").await.unwrap_err();
        assert!(err.to_string().contains("not cached"), "{err}");

        // Same sdist under a different interpreter also gets a distinct key.
        let other_interp = crate::python::Interpreter {
            version: crate::python::Version {
                major: 3,
                minor: 13,
                patch: 0,
            },
            ..interpreter.clone()
        };
        let ctx2 = BuildContext {
            interpreter: &other_interp,
            ..ctx
        };
        assert_ne!(wheel_build_key(&ctx2, &sdist), key);
    }

    #[test]
    fn unpack_tar_gz_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        // Build a .tar.gz in memory.
        let archive_path = dir.path().join("pkg-1.0.tar.gz");
        {
            let f = std::fs::File::create(&archive_path).unwrap();
            let enc = flate2::write::GzEncoder::new(f, flate2::Compression::default());
            let mut tw = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            let data = b"print('hi')\n";
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tw.append_data(&mut header, "pkg-1.0/setup.py", &data[..])
                .unwrap();
            tw.finish().unwrap();
        }
        let dest = dir.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let src = unpack_sdist(&archive_path, &dest).unwrap();
        assert_eq!(src, dest.join("pkg-1.0"));
        assert!(src.join("setup.py").exists());
    }

    #[test]
    fn unpack_tar_preserves_modes_and_handles_links_safely() {
        let dir = tempfile::tempdir().unwrap();
        let archive_path = dir.path().join("pkg-1.0.tar.gz");
        {
            let f = std::fs::File::create(&archive_path).unwrap();
            let enc = flate2::write::GzEncoder::new(f, flate2::Compression::default());
            let mut tw = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            let data = b"#!/bin/sh\necho hi\n";
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tw.append_data(&mut header, "pkg-1.0/run.sh", &data[..])
                .unwrap();

            let mut link = tar::Header::new_gnu();
            link.set_entry_type(tar::EntryType::Symlink);
            link.set_size(0);
            link.set_mode(0o777);
            link.set_cksum();
            tw.append_link(&mut link, "pkg-1.0/link.txt", "run.sh")
                .unwrap();

            let mut bad = tar::Header::new_gnu();
            bad.set_entry_type(tar::EntryType::Symlink);
            bad.set_size(0);
            bad.set_mode(0o777);
            bad.set_cksum();
            tw.append_link(&mut bad, "pkg-1.0/escape", "../../etc/passwd")
                .unwrap();
            tw.finish().unwrap();
        }
        let dest = dir.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let src = unpack_sdist(&archive_path, &dest).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(src.join("run.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
            assert!(
                src.join("link.txt")
                    .symlink_metadata()
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
        }
        assert!(src.join("escape").symlink_metadata().is_err());
    }

    #[test]
    fn unpack_limits_reject_excessive_bytes_and_entries() {
        let dir = tempfile::tempdir().unwrap();
        let tar_path = dir.path().join("big.tar.gz");
        {
            let f = std::fs::File::create(&tar_path).unwrap();
            let enc = flate2::write::GzEncoder::new(f, flate2::Compression::default());
            let mut tw = tar::Builder::new(enc);
            for (name, data) in [
                ("pkg/a.py", b"0123456789abcdef".as_slice()),
                ("pkg/b.py", b"abc".as_slice()),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                tw.append_data(&mut header, name, data).unwrap();
            }
            tw.finish().unwrap();
        }
        let dest = dir.path().join("tar-out");
        std::fs::create_dir_all(&dest).unwrap();
        {
            let f = std::fs::File::open(&tar_path).unwrap();
            let gz = flate2::read::GzDecoder::new(f);
            let mut ar = tar::Archive::new(gz);
            let err = unpack_tar_limited(&mut ar, &dest, 8, 10).unwrap_err();
            assert!(err.to_string().contains("expands beyond"), "{err}");
        }
        let dest = dir.path().join("tar-out-entries");
        std::fs::create_dir_all(&dest).unwrap();
        {
            let f = std::fs::File::open(&tar_path).unwrap();
            let gz = flate2::read::GzDecoder::new(f);
            let mut ar = tar::Archive::new(gz);
            let err = unpack_tar_limited(&mut ar, &dest, 1024, 1).unwrap_err();
            assert!(err.to_string().contains("more than 1 entries"), "{err}");
        }

        let zip_path = dir.path().join("big.zip");
        {
            let f = std::fs::File::create(&zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("pkg/a.py", opts).unwrap();
            std::io::Write::write_all(&mut zw, b"0123456789abcdef").unwrap();
            zw.start_file("pkg/b.py", opts).unwrap();
            std::io::Write::write_all(&mut zw, b"abc").unwrap();
            zw.finish().unwrap();
        }
        let dest = dir.path().join("zip-out");
        std::fs::create_dir_all(&dest).unwrap();
        {
            let f = std::fs::File::open(&zip_path).unwrap();
            let mut z = zip::ZipArchive::new(f).unwrap();
            let err = unpack_zip_limited(&mut z, &dest, 8, 10).unwrap_err();
            assert!(err.to_string().contains("expands beyond"), "{err}");
        }
        let dest = dir.path().join("zip-out-entries");
        std::fs::create_dir_all(&dest).unwrap();
        {
            let f = std::fs::File::open(&zip_path).unwrap();
            let mut z = zip::ZipArchive::new(f).unwrap();
            let err = unpack_zip_limited(&mut z, &dest, 1024, 1).unwrap_err();
            assert!(err.to_string().contains("more than 1 entries"), "{err}");
        }
    }
}
