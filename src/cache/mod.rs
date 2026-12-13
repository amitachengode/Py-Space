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
}

/// Global cache root: `$XDG_CACHE_HOME/pyspace` or `~/.cache/pyspace`.
pub fn root() -> PathBuf {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pyspace")
}

pub fn wheels_dir() -> PathBuf {
    root().join("wheels")
}

pub fn metadata_dir() -> PathBuf {
    root().join("metadata")
}

/// Metadata cache file for a normalized package name.
pub fn metadata_path(name: &str) -> PathBuf {
    metadata_dir().join(format!("{}.json", crate::pypi::normalize_name(name)))
}

/// Is the cached metadata for `name` fresh (younger than TTL)?
pub fn metadata_fresh(name: &str) -> bool {
    let path = metadata_path(name);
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

/// Read cached metadata JSON for `name`, if present (freshness checked by
/// caller via [`metadata_fresh`]).
pub fn read_metadata(name: &str) -> Result<Option<String>, CacheError> {
    let path = metadata_path(name);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(CacheError::Io { path, source }),
    }
}

/// Write metadata JSON for `name`.
pub fn write_metadata(name: &str, json: &str) -> Result<(), CacheError> {
    let path = metadata_path(name);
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

/// Remove the entire cache directory. Returns bytes freed (approximate).
pub fn clean() -> Result<u64, CacheError> {
    let root = root();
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
        // Use a unique name to avoid clobbering real cache in dev env.
        let name = "pyspace-test-unique-pkg";
        write_metadata(name, "{\"ok\":true}").unwrap();
        assert_eq!(
            read_metadata(name).unwrap().as_deref(),
            Some("{\"ok\":true}")
        );
        assert!(metadata_fresh(name));
        let _ = std::fs::remove_file(metadata_path(name));
    }

    #[test]
    fn missing_metadata_is_none() {
        assert!(
            read_metadata("definitely-not-a-real-pkg-xyz")
                .unwrap()
                .is_none()
        );
        assert!(!metadata_fresh("definitely-not-a-real-pkg-xyz"));
    }
}
