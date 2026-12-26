use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Metadata freshness TTL — index data younger than this is served from disk.
pub const METADATA_TTL: Duration = Duration::from_secs(300);

/// Sidecar HTTP cache metadata stored next to cached response bodies.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MetadataMeta {
    #[serde(default)]
    pub etag: Option<String>,
    #[serde(default)]
    pub last_modified: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub fetched_at: Option<u64>,
}

/// Parse common truthy env values (`1`, `true`, `yes`, `on`).
pub fn env_truthy(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

static CLI_OFFLINE: AtomicBool = AtomicBool::new(false);

/// Force offline mode for the current CLI invocation (`--offline`).
pub fn set_cli_offline(offline: bool) {
    CLI_OFFLINE.store(offline, Ordering::Relaxed);
}

/// Global offline switch (`PYSPACE_OFFLINE` or CLI `--offline`).
pub fn offline_mode() -> bool {
    env_truthy("PYSPACE_OFFLINE") || CLI_OFFLINE.load(Ordering::Relaxed)
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Debug, Error)]
pub enum CacheError {
    #[error("cache I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("refusing to delete unsafe cache root `{0}`")]
    UnsafeRoot(PathBuf),
}

/// Global cache root: `PYSPACE_CACHE_DIR` (used as-is) →
/// `$XDG_CACHE_HOME/pyspace` → `~/.cache/pyspace`.
pub fn root() -> PathBuf {
    if let Some(dir) = std::env::var_os("PYSPACE_CACHE_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir);
    }
    std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".cache"))
        })
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pyspace")
}

/// Wheel cache dir under an explicit cache root
/// (see [`crate::commands::cache_root_for`]).
pub fn wheels_dir_in(root: &std::path::Path) -> PathBuf {
    root.join("wheels")
}

/// Metadata cache dir under an explicit cache root.
pub fn metadata_dir_in(root: &std::path::Path) -> PathBuf {
    root.join("metadata")
}

pub fn wheels_dir() -> PathBuf {
    root().join("wheels")
}

pub fn metadata_dir() -> PathBuf {
    root().join("metadata")
}

/// Metadata cache file for a normalized package name under `dir`.
pub fn metadata_path_in(dir: &std::path::Path, name: &str) -> PathBuf {
    dir.join(format!("{}.json", cache_key(name)))
}

/// Sidecar cache metadata (ETag / Last-Modified / fetch time) for `name`.
pub fn metadata_meta_path_in(dir: &std::path::Path, name: &str) -> PathBuf {
    dir.join(format!("{}.meta.json", cache_key(name)))
}

/// Read sidecar metadata for `name`; missing/malformed yields defaults.
pub fn read_metadata_meta_in(dir: &std::path::Path, name: &str) -> MetadataMeta {
    let path = metadata_meta_path_in(dir, name);
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Unique temporary sibling for an atomic write/replace.
fn temp_sibling(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    path.with_file_name(format!(".{name}.{}.{nonce}.tmp", std::process::id()))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), CacheError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| CacheError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    let tmp = temp_sibling(path);
    if let Err(source) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(CacheError::Io { path: tmp, source });
    }
    if let Err(source) = replace_file(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(CacheError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

/// Rename `tmp` over `dest`, handling platforms where rename refuses to
/// replace an existing destination.
fn replace_file(tmp: &Path, dest: &Path) -> std::io::Result<()> {
    crate::fsutil::replace_file(tmp, dest)
}

/// Write sidecar metadata for `name` atomically.
pub fn write_metadata_meta_in(
    dir: &std::path::Path,
    name: &str,
    meta: &MetadataMeta,
) -> Result<(), CacheError> {
    let path = metadata_meta_path_in(dir, name);
    let text = serde_json::to_string_pretty(meta).unwrap_or_default();
    write_atomic(&path, text.as_bytes())
}

/// Refresh the cached timestamp for `name` (e.g. after a 304 response).
pub fn mark_metadata_fetched_in(
    dir: &std::path::Path,
    name: &str,
    etag: Option<String>,
    last_modified: Option<String>,
    url: Option<String>,
) -> Result<(), CacheError> {
    let mut meta = read_metadata_meta_in(dir, name);
    if etag.is_some() {
        meta.etag = etag;
    }
    if last_modified.is_some() {
        meta.last_modified = last_modified;
    }
    if url.is_some() {
        meta.url = url;
    }
    meta.fetched_at = Some(now_unix());
    write_metadata_meta_in(dir, name, &meta)
}

/// Turn an arbitrary package/version identifier into a single safe filename
/// component. Normalization alone does not strip `/` or `..`, so a hostile
/// index release name could otherwise escape the metadata cache directory.
fn cache_key(name: &str) -> String {
    let normalized = crate::pypi::normalize_name(name);
    let mut key: String = normalized
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if key.is_empty() || key.chars().all(|c| c == '.') {
        key = "_".to_string();
    }
    key
}

/// Is the cached metadata for `name` fresh (younger than TTL)?
#[cfg(test)]
pub fn metadata_fresh_in(dir: &std::path::Path, name: &str) -> bool {
    metadata_fresh_within(dir, name, METADATA_TTL)
}

/// Is the cached metadata for `name` fresh within `ttl`?
pub fn metadata_fresh_within(dir: &std::path::Path, name: &str, ttl: Duration) -> bool {
    let path = metadata_path_in(dir, name);
    let Ok(file_meta) = std::fs::metadata(&path) else {
        return false;
    };
    let meta = read_metadata_meta_in(dir, name);
    if let Some(fetched_at) = meta.fetched_at {
        let Some(age) = now_unix().checked_sub(fetched_at) else {
            // Future timestamps (clock skew or tampered metadata) are stale.
            return false;
        };
        return age < ttl.as_secs();
    }
    let Ok(modified) = file_meta.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .map(|age| age < ttl)
        .unwrap_or(false)
}

/// Read cached metadata JSON for `name` under `dir`, if present.
pub fn read_metadata_in(dir: &std::path::Path, name: &str) -> Result<Option<String>, CacheError> {
    let path = metadata_path_in(dir, name);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(CacheError::Io { path, source }),
    }
}

/// Write metadata JSON for `name` under `dir`.
pub fn write_metadata_in(dir: &std::path::Path, name: &str, json: &str) -> Result<(), CacheError> {
    let path = metadata_path_in(dir, name);
    write_atomic(&path, json.as_bytes())
}

/// Remove the entire cache directory. Returns bytes freed (approximate).
pub fn clean() -> Result<u64, CacheError> {
    let root = root();
    if unsafe_to_delete(&root) {
        return Err(CacheError::UnsafeRoot(root));
    }
    let mut freed = 0u64;
    if root.exists() {
        freed = dir_size(&root).unwrap_or(0);
        std::fs::remove_dir_all(&root).map_err(|source| CacheError::Io {
            path: root.clone(),
            source,
        })?;
    }
    Ok(freed)
}

/// Refuse to recursively delete obviously dangerous roots that a mistyped
/// `PYSPACE_CACHE_DIR` could point at, including ancestors of HOME or the
/// current working directory.
fn unsafe_to_delete(path: &std::path::Path) -> bool {
    if path.as_os_str().is_empty() {
        return true;
    }
    let resolved = path.canonicalize().unwrap_or_else(|_| {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    });
    if resolved.parent().is_none() {
        return true;
    }
    let covers = |protected: PathBuf| {
        let protected = protected.canonicalize().unwrap_or(protected);
        protected == resolved || protected.starts_with(&resolved)
    };
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let cache_base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".cache")));
    let config_base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".config")));
    let data_base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| home.as_ref().map(|h| h.join(".local/share")));
    home.is_some_and(covers)
        || cache_base.is_some_and(covers)
        || config_base.is_some_and(covers)
        || data_base.is_some_and(covers)
        || std::env::current_dir().is_ok_and(covers)
        || covers(std::env::temp_dir())
}

fn dir_size(path: &std::path::Path) -> std::io::Result<u64> {
    let mut total = 0;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let meta = entry.metadata()?;
        if meta.is_dir() {
            total += dir_size(&entry.path())?;
        } else {
            total += meta.len();
        }
    }
    Ok(total)
}

/// (wheel count, total entry count, total bytes) for `pyspace cache status`-style output.
pub fn stats() -> (usize, usize, u64) {
    let count = |dir: &std::path::Path, ext: Option<&str>| -> (usize, u64) {
        let mut n = 0;
        let mut bytes = 0;
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                if let Some(ext) = ext
                    && e.path().extension().and_then(|x| x.to_str()) != Some(ext)
                {
                    continue;
                }
                n += 1;
                bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
        (n, bytes)
    };
    let (wheels, wbytes) = count(&wheels_dir(), None);
    let (meta, mbytes) = count(&metadata_dir(), Some("json"));
    (wheels, meta + wheels, wbytes + mbytes)
}

/// Default age after which unreferenced cache entries are pruned.
pub const DEFAULT_PRUNE_AGE: Duration = Duration::from_secs(30 * 24 * 60 * 60);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PruneStats {
    pub removed: usize,
    pub freed: u64,
}

/// Age threshold for `cache prune`; `PYSPACE_CACHE_PRUNE_AGE_SECS` overrides
/// the 30-day default.
pub fn prune_age() -> Duration {
    std::env::var("PYSPACE_CACHE_PRUNE_AGE_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_PRUNE_AGE)
}

/// Remove stale cache entries (old ephemeral environments, build envs,
/// wheels, metadata, git clones, and temporary leftovers). Only entries
/// older than [`prune_age`] are removed; recently used ephemeral envs have
/// fresh `.pyspace-env` markers. Files linked into active `.venv`s are
/// hardlinks/reflinks, so deleting the cache copy does not break them.
pub fn prune() -> Result<PruneStats, CacheError> {
    prune_in(&root(), prune_age())
}

fn prune_in(root: &Path, age: Duration) -> Result<PruneStats, CacheError> {
    if unsafe_to_delete(root) {
        return Err(CacheError::UnsafeRoot(root.to_path_buf()));
    }
    let mut stats = PruneStats::default();
    if !root.exists() {
        return Ok(stats);
    }

    prune_ephemeral_envs(&root.join("envs"), age, &mut stats);
    prune_build_entries(&root.join("build"), age, &mut stats);
    prune_wheels(&root.join("wheels"), age, &mut stats);
    prune_metadata(&root.join("metadata"), age, &mut stats);
    prune_git(&root.join("git"), age, &mut stats);
    Ok(stats)
}

fn entry_size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_dir() {
        let mut total = 0;
        if let Ok(rd) = std::fs::read_dir(path) {
            for entry in rd.flatten() {
                total += entry_size(&entry.path());
            }
        }
        total
    } else {
        meta.len()
    }
}

fn remove_entry(path: &Path) -> Option<u64> {
    let size = entry_size(path);
    let meta = std::fs::symlink_metadata(path).ok()?;
    let result = if meta.is_dir() && !meta.file_type().is_symlink() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };
    result.ok().map(|_| size)
}

fn is_stale(path: &Path, age: Duration) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .map(|elapsed| elapsed >= age)
        .unwrap_or(false)
}

fn newest_mtime(path: &Path) -> Option<SystemTime> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let mut newest = meta.modified().ok();
    if meta.is_dir()
        && !meta.file_type().is_symlink()
        && let Ok(rd) = std::fs::read_dir(path)
    {
        for entry in rd.flatten() {
            if let Some(child) = newest_mtime(&entry.path()) {
                newest = Some(match newest {
                    Some(current) if current >= child => current,
                    _ => child,
                });
            }
        }
    }
    newest
}

fn newest_is_stale(path: &Path, age: Duration) -> bool {
    let Some(newest) = newest_mtime(path) else {
        return false;
    };
    SystemTime::now()
        .duration_since(newest)
        .map(|elapsed| elapsed >= age)
        .unwrap_or(false)
}

fn remove_if_stale(path: &Path, age: Duration, stats: &mut PruneStats) -> bool {
    if !is_stale(path, age) {
        return false;
    }
    if let Some(freed) = remove_entry(path) {
        stats.removed += 1;
        stats.freed += freed;
        return true;
    }
    false
}

fn prune_ephemeral_envs(dir: &Path, age: Duration, stats: &mut PruneStats) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() || meta.file_type().is_symlink() {
            remove_if_stale(&path, age, stats);
            continue;
        }
        let marker = path.join(".pyspace-env");
        if marker.is_file() {
            // Reusing an env refreshes the marker mtime; only prune envs
            // that have not been touched within the age window.
            if is_stale(&marker, age)
                && let Some(freed) = remove_entry(&path)
            {
                stats.removed += 1;
                stats.freed += freed;
            }
        } else if newest_is_stale(&path, age) {
            // Incomplete/interrupted environment creation.
            if let Some(freed) = remove_entry(&path) {
                stats.removed += 1;
                stats.freed += freed;
            }
        }
    }
}

fn prune_build_entries(dir: &Path, age: Duration, stats: &mut PruneStats) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() && !meta.file_type().is_symlink() {
            let marker = path.join(".complete");
            let stale = if marker.is_file() {
                is_stale(&marker, age)
            } else {
                newest_is_stale(&path, age)
            };
            if stale && let Some(freed) = remove_entry(&path) {
                stats.removed += 1;
                stats.freed += freed;
            }
        } else {
            remove_if_stale(&path, age, stats);
        }
    }
}

fn prune_wheels(dir: &Path, age: Duration, stats: &mut PruneStats) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() && !meta.file_type().is_symlink() {
            match name.to_str() {
                Some("built") => {
                    prune_built_wheels(dir, &path, age, stats);
                    let _ = std::fs::remove_dir(&path);
                }
                Some("by-url") => {
                    prune_url_scoped_wheels(&path, age, stats);
                    let _ = std::fs::remove_dir(&path);
                }
                _ => {
                    let is_temp = name.to_string_lossy().starts_with('.');
                    let stale = if is_temp {
                        is_stale(&path, age)
                    } else {
                        newest_is_stale(&path, age)
                    };
                    if stale && let Some(freed) = remove_entry(&path) {
                        stats.removed += 1;
                        stats.freed += freed;
                    }
                }
            }
        } else {
            remove_if_stale(&path, age, stats);
        }
    }
}

/// Built-from-sdist wheels live under `wheels/built/<key>/` with a sibling
/// `wheels/<key>.built` marker that is refreshed on cache reuse. Keep an
/// entry while either its contents or marker are fresh, and prune the marker
/// with the entry when both are stale.
fn prune_built_wheels(dir: &Path, built: &Path, age: Duration, stats: &mut PruneStats) {
    let Ok(rd) = std::fs::read_dir(built) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let is_dir = meta.is_dir() && !meta.file_type().is_symlink();
        if !is_dir {
            remove_if_stale(&path, age, stats);
            continue;
        }
        let key = entry.file_name();
        let marker = key.to_str().map(|key| dir.join(format!("{key}.built")));
        let marker_fresh = marker
            .as_ref()
            .is_some_and(|m| m.is_file() && !is_stale(m, age));
        if !marker_fresh
            && newest_is_stale(&path, age)
            && let Some(freed) = remove_entry(&path)
        {
            stats.removed += 1;
            stats.freed += freed;
            if let Some(marker) = marker {
                let _ = std::fs::remove_file(marker);
            }
        }
    }
}

/// URL-scoped no-digest entries live under `wheels/by-url/<urlhash>/<file>`.
/// Prune individual files so an old artifact does not pin a fresh sibling.
fn prune_url_scoped_wheels(dir: &Path, age: Duration, stats: &mut PruneStats) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let hash_path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&hash_path) else {
            continue;
        };
        if !(meta.is_dir() && !meta.file_type().is_symlink()) {
            remove_if_stale(&hash_path, age, stats);
            continue;
        }
        if let Ok(children) = std::fs::read_dir(&hash_path) {
            for child in children.flatten() {
                remove_if_stale(&child.path(), age, stats);
            }
        }
        let _ = std::fs::remove_dir(&hash_path);
    }
}

fn prune_metadata(dir: &Path, age: Duration, stats: &mut PruneStats) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut sidecars: Vec<PathBuf> = Vec::new();
    for entry in rd.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".meta.json") {
            sidecars.push(path);
            continue;
        }
        if !name.ends_with(".json") {
            remove_if_stale(&path, age, stats);
            continue;
        }
        let sidecar = path.with_file_name(format!(
            "{}.meta.json",
            name.strip_suffix(".json").unwrap_or(&name)
        ));
        // A 304 revalidation refreshes the sidecar without touching the body,
        // so keep the pair while either file is recent.
        let sidecar_fresh = sidecar.exists() && !is_stale(&sidecar, age);
        if is_stale(&path, age) && !sidecar_fresh {
            if let Some(freed) = remove_entry(&path) {
                stats.removed += 1;
                stats.freed += freed;
            }
            if let Some(freed) = remove_entry(&sidecar) {
                stats.removed += 1;
                stats.freed += freed;
            }
        }
    }
    // Orphaned sidecars whose body is gone.
    for sidecar in sidecars {
        let body_name = sidecar
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".meta.json"))
            .map(|n| format!("{n}.json"));
        let body = body_name.map(|n| sidecar.with_file_name(n));
        if body.is_some_and(|b| !b.exists()) {
            remove_if_stale(&sidecar, age, stats);
        }
    }
}

fn prune_git(dir: &Path, age: Duration, stats: &mut PruneStats) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if newest_is_stale(&path, age)
            && let Some(freed) = remove_entry(&path)
        {
            stats.removed += 1;
            stats.freed += freed;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let name = "fixture-pkg";
        write_metadata_in(dir.path(), name, "{\"ok\":true}").unwrap();
        assert_eq!(
            read_metadata_in(dir.path(), name).unwrap().as_deref(),
            Some("{\"ok\":true}")
        );
        assert!(metadata_fresh_in(dir.path(), name));
    }

    #[test]
    fn missing_metadata_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_metadata_in(dir.path(), "missing").unwrap().is_none());
        assert!(!metadata_fresh_in(dir.path(), "missing"));
    }

    #[test]
    fn future_fetched_at_is_not_treated_as_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let name = "future-pkg";
        write_metadata_in(dir.path(), name, "{}").unwrap();
        write_metadata_meta_in(
            dir.path(),
            name,
            &MetadataMeta {
                fetched_at: Some(now_unix() + 3600),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!metadata_fresh_in(dir.path(), name));
    }

    #[test]
    fn metadata_path_sanitizes_traversal_names() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["../../etc/passwd", "..", "", "a/b/c", "..\\..\\x"] {
            let path = metadata_path_in(dir.path(), name);
            assert_eq!(
                path.parent(),
                Some(dir.path()),
                "path escaped cache dir for {name:?}: {path:?}"
            );
        }
        write_metadata_in(dir.path(), "../../etc/passwd", "{}").unwrap();
        assert!(
            read_metadata_in(dir.path(), "../../etc/passwd")
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn unsafe_to_delete_guards_dangerous_roots() {
        assert!(unsafe_to_delete(std::path::Path::new("/")));
        assert!(unsafe_to_delete(std::path::Path::new("")));
        assert!(unsafe_to_delete(&std::env::temp_dir()));
        let dir = tempfile::tempdir().unwrap();
        assert!(!unsafe_to_delete(dir.path()));
        let cwd = std::env::current_dir().unwrap();
        assert!(unsafe_to_delete(&cwd));
        if let Some(parent) = cwd.parent() {
            assert!(unsafe_to_delete(parent));
        }
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            assert!(unsafe_to_delete(&home.join(".cache")));
            assert!(unsafe_to_delete(&home.join(".config")));
        }
    }

    #[test]
    fn prune_refuses_unsafe_roots() {
        assert!(matches!(
            prune_in(std::path::Path::new("/"), Duration::ZERO),
            Err(CacheError::UnsafeRoot(_))
        ));
        assert!(matches!(
            prune_in(&std::env::temp_dir(), Duration::ZERO),
            Err(CacheError::UnsafeRoot(_))
        ));
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        let file = if path.is_dir() {
            std::fs::File::open(path).unwrap()
        } else {
            std::fs::OpenOptions::new().write(true).open(path).unwrap()
        };
        file.set_modified(time).unwrap();
    }

    #[test]
    fn prune_removes_stale_entries_and_keeps_fresh_and_linked_files() {
        let root = tempfile::tempdir().unwrap();
        let old = SystemTime::now() - Duration::from_secs(48 * 60 * 60);
        let age = Duration::from_secs(24 * 60 * 60);

        // Ephemeral envs: marker mtime decides staleness.
        let stale_env = root.path().join("envs/stale-env");
        std::fs::create_dir_all(&stale_env).unwrap();
        std::fs::write(stale_env.join(".pyspace-env"), "key=x\n").unwrap();
        set_mtime(&stale_env.join(".pyspace-env"), old);
        let fresh_env = root.path().join("envs/fresh-env");
        std::fs::create_dir_all(&fresh_env).unwrap();
        std::fs::write(fresh_env.join(".pyspace-env"), "key=y\n").unwrap();

        // Content-addressed wheel with an active hardlink in a venv.
        let hash = "a".repeat(64);
        let stale_wheel_dir = root.path().join("wheels").join(&hash);
        std::fs::create_dir_all(stale_wheel_dir.join("unpacked/pkg")).unwrap();
        let cached_file = stale_wheel_dir.join("pkg-1.0-py3-none-any.whl");
        std::fs::write(&cached_file, b"wheel-bytes").unwrap();
        std::fs::write(stale_wheel_dir.join("unpacked/pkg/mod.py"), b"X = 1\n").unwrap();
        set_mtime(&stale_wheel_dir.join("unpacked/pkg/mod.py"), old);
        set_mtime(&stale_wheel_dir.join("unpacked/pkg"), old);
        set_mtime(&stale_wheel_dir.join("unpacked"), old);
        set_mtime(&cached_file, old);
        set_mtime(&stale_wheel_dir, old);
        let venv_dir = root.path().join("active-venv");
        std::fs::create_dir_all(&venv_dir).unwrap();
        let linked = venv_dir.join("pkg-1.0.whl");
        std::fs::hard_link(&cached_file, &linked).unwrap();

        let fresh_wheel_dir = root.path().join("wheels").join("b".repeat(64));
        std::fs::create_dir_all(&fresh_wheel_dir).unwrap();
        std::fs::write(fresh_wheel_dir.join("fresh-1.0-py3-none-any.whl"), b"x").unwrap();

        // Metadata body + sidecar pair.
        let meta_dir = root.path().join("metadata");
        std::fs::create_dir_all(&meta_dir).unwrap();
        write_metadata_in(&meta_dir, "stale-pkg", "{}").unwrap();
        let meta = MetadataMeta {
            etag: Some("\"v1\"".into()),
            ..Default::default()
        };
        write_metadata_meta_in(&meta_dir, "stale-pkg", &meta).unwrap();
        set_mtime(&metadata_path_in(&meta_dir, "stale-pkg"), old);
        set_mtime(&metadata_meta_path_in(&meta_dir, "stale-pkg"), old);
        write_metadata_in(&meta_dir, "fresh-pkg", "{}").unwrap();
        // Body old but sidecar recently refreshed by a 304 revalidation.
        write_metadata_in(&meta_dir, "revalidated-pkg", "{}").unwrap();
        write_metadata_meta_in(
            &meta_dir,
            "revalidated-pkg",
            &MetadataMeta {
                etag: Some("\"v2\"".into()),
                ..Default::default()
            },
        )
        .unwrap();
        set_mtime(&metadata_path_in(&meta_dir, "revalidated-pkg"), old);

        // Build envs and git clones.
        let stale_build = root.path().join("build/stale-build");
        std::fs::create_dir_all(&stale_build).unwrap();
        std::fs::write(stale_build.join(".complete"), "").unwrap();
        set_mtime(&stale_build.join(".complete"), old);
        let fresh_build = root.path().join("build/fresh-build");
        std::fs::create_dir_all(&fresh_build).unwrap();
        std::fs::write(fresh_build.join(".complete"), "").unwrap();

        let stale_git = root.path().join("git/stale-clone");
        std::fs::create_dir_all(&stale_git).unwrap();
        std::fs::write(stale_git.join("file"), "x").unwrap();
        set_mtime(&stale_git.join("file"), old);
        set_mtime(&stale_git, old);
        let fresh_git = root.path().join("git/fresh-clone");
        std::fs::create_dir_all(&fresh_git).unwrap();
        std::fs::write(fresh_git.join("file"), "x").unwrap();

        let stats = prune_in(root.path(), age).unwrap();
        assert!(stats.removed >= 5, "stats: {stats:?}");
        assert!(stats.freed > 0);
        assert!(!stale_env.exists());
        assert!(fresh_env.exists());
        assert!(!stale_wheel_dir.exists());
        assert!(fresh_wheel_dir.exists());
        // The cache copy was pruned, but the hardlinked venv file survives.
        assert!(linked.is_file());
        assert_eq!(std::fs::read(&linked).unwrap(), b"wheel-bytes");
        assert!(!metadata_path_in(&meta_dir, "stale-pkg").exists());
        assert!(!metadata_meta_path_in(&meta_dir, "stale-pkg").exists());
        assert!(metadata_path_in(&meta_dir, "fresh-pkg").exists());
        assert!(metadata_path_in(&meta_dir, "revalidated-pkg").exists());
        assert!(metadata_meta_path_in(&meta_dir, "revalidated-pkg").exists());
        assert!(!stale_build.exists());
        assert!(fresh_build.exists());
        assert!(!stale_git.exists());
        assert!(fresh_git.exists());

        // Age zero prunes the remaining cache entries but not the cache root.
        let stats = prune_in(root.path(), Duration::ZERO).unwrap();
        assert!(stats.removed > 0);
        assert!(root.path().exists());
        assert!(!fresh_env.exists());
        assert!(venv_dir.exists());
    }

    #[test]
    fn prune_handles_nested_built_and_url_scoped_wheel_caches() {
        let root = tempfile::tempdir().unwrap();
        let old = SystemTime::now() - Duration::from_secs(48 * 60 * 60);
        let age = Duration::from_secs(24 * 60 * 60);
        let wheels = root.path().join("wheels");
        let built = wheels.join("built");
        let by_url = wheels.join("by-url");

        // Old built wheel + marker: both pruned.
        let stale_key = "a".repeat(64);
        let stale_built = built.join(&stale_key);
        std::fs::create_dir_all(&stale_built).unwrap();
        let stale_wheel = stale_built.join("pkg-1.0-py3-none-any.whl");
        std::fs::write(&stale_wheel, b"old-wheel").unwrap();
        set_mtime(&stale_wheel, old);
        set_mtime(&stale_built, old);
        let stale_marker = wheels.join(format!("{stale_key}.built"));
        std::fs::write(&stale_marker, "pkg-1.0-py3-none-any.whl").unwrap();
        set_mtime(&stale_marker, old);

        // Recent marker keeps an old built wheel.
        let reused_key = "b".repeat(64);
        let reused_built = built.join(&reused_key);
        std::fs::create_dir_all(&reused_built).unwrap();
        let reused_wheel = reused_built.join("pkg-2.0-py3-none-any.whl");
        std::fs::write(&reused_wheel, b"reused-wheel").unwrap();
        set_mtime(&reused_wheel, old);
        let reused_marker = wheels.join(format!("{reused_key}.built"));
        std::fs::write(&reused_marker, "pkg-2.0-py3-none-any.whl").unwrap();

        // URL-scoped entries: old file pruned, fresh sibling kept.
        let hash_dir = by_url.join("c".repeat(64));
        std::fs::create_dir_all(&hash_dir).unwrap();
        let stale_url = hash_dir.join("old-1.0-py3-none-any.whl");
        std::fs::write(&stale_url, b"old-url").unwrap();
        set_mtime(&stale_url, old);
        let fresh_url = hash_dir.join("new-2.0-py3-none-any.whl");
        std::fs::write(&fresh_url, b"fresh-url").unwrap();

        let stats = prune_in(root.path(), age).unwrap();
        assert!(stats.removed >= 2, "stats: {stats:?}");
        assert!(!stale_built.exists());
        assert!(!stale_marker.exists());
        assert!(reused_wheel.exists());
        assert!(reused_marker.exists());
        assert!(!stale_url.exists());
        assert!(fresh_url.exists());
    }
}
