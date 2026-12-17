use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use thiserror::Error;

/// Metadata freshness TTL — index data younger than this is served from disk.
pub const METADATA_TTL: Duration = Duration::from_secs(300);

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
    if let Some(dir) = std::env::var_os("PYSPACE_CACHE_DIR") {
        return PathBuf::from(dir);
    }
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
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
    dir.join(format!("{}.json", crate::pypi::normalize_name(name)))
}

/// Is the cached metadata for `name` fresh (younger than TTL)?
pub fn metadata_fresh_in(dir: &std::path::Path, name: &str) -> bool {
    let path = metadata_path_in(dir, name);
    let Ok(meta) = std::fs::metadata(&path) else {
        return false;
    };
    let Ok(modified) = meta.modified() else {
        return false;
    };
    SystemTime::now()
        .duration_since(modified)
        .map(|age| age < METADATA_TTL)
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
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| CacheError::Io {
            path: parent.to_path_buf(),
            source,
        })?;
    }
    std::fs::write(&path, json).map_err(|source| CacheError::Io {
        path: path.clone(),
        source,
    })
}

/// Write metadata JSON for `name`.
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
/// `PYSPACE_CACHE_DIR` could point at.
fn unsafe_to_delete(path: &std::path::Path) -> bool {
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    resolved.parent().is_none()
        || std::env::var_os("HOME")
            .is_some_and(|home| std::path::Path::new(&home) == resolved.as_path())
        || std::env::current_dir().is_ok_and(|cwd| cwd == resolved)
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

/// (wheel count, metadata count, total bytes) for `pyspace cache status`-style output.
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
    fn unsafe_to_delete_guards_dangerous_roots() {
        assert!(unsafe_to_delete(std::path::Path::new("/")));
        assert!(unsafe_to_delete(std::path::Path::new("")));
        let dir = tempfile::tempdir().unwrap();
        assert!(!unsafe_to_delete(dir.path()));
    }
}
