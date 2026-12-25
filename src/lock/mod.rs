use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::pypi::DistFile;
use crate::resolve::{PackageSource, Resolution};

pub const LOCK_FILE: &str = "pyspace.lock";
pub const LOCK_VERSION: u32 = 1;

#[derive(Debug, Error)]
pub enum LockError {
    #[error("lockfile I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed to serialize lockfile: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("failed to parse lockfile: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("unsupported lockfile version {0} (expected {LOCK_VERSION})")]
    UnsupportedVersion(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lockfile {
    pub version: u32,
    /// PEP 440 specifier the lock was resolved for, e.g. ">=3.9"
    #[serde(default)]
    pub requires_python: Option<String>,
    #[serde(default)]
    pub package: Vec<LockedPackage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub requires_dist: Vec<String>,
    #[serde(default)]
    pub files: Vec<LockedFile>,
    /// Non-index source for path/git dependencies.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<PackageSource>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedFile {
    pub filename: String,
    pub url: String,
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub requires_python: Option<String>,
    #[serde(default)]
    pub packagetype: String,
}

impl From<&DistFile> for LockedFile {
    fn from(f: &DistFile) -> Self {
        Self {
            filename: f.filename.clone(),
            url: f.url.clone(),
            sha256: f.sha256.clone(),
            requires_python: f.requires_python.clone(),
            packagetype: f.packagetype.clone(),
        }
    }
}

impl From<&LockedFile> for DistFile {
    fn from(f: &LockedFile) -> Self {
        Self {
            filename: f.filename.clone(),
            url: f.url.clone(),
            sha256: f.sha256.clone(),
            requires_python: f.requires_python.clone(),
            packagetype: f.packagetype.clone(),
        }
    }
}

impl Lockfile {
    /// Compare two lockfiles by content, ignoring the order of packages,
    /// requirements and distribution files. Index responses may list files
    /// in different orders between runs; freshness must not hinge on that.
    pub fn semantically_eq(&self, other: &Self) -> bool {
        fn canonical(mut lock: Lockfile) -> Lockfile {
            lock.package
                .sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.version.cmp(&b.version)));
            for pkg in &mut lock.package {
                pkg.requires_dist.sort();
                pkg.files.sort_by(|a, b| {
                    a.filename
                        .cmp(&b.filename)
                        .then_with(|| a.url.cmp(&b.url))
                        .then_with(|| a.sha256.cmp(&b.sha256))
                        .then_with(|| a.requires_python.cmp(&b.requires_python))
                        .then_with(|| a.packagetype.cmp(&b.packagetype))
                });
            }
            lock
        }
        canonical(self.clone()) == canonical(other.clone())
    }
}

pub fn lock_path(project_root: &Path) -> PathBuf {
    project_root.join(LOCK_FILE)
}

/// Build a lockfile from a resolution.
pub fn from_resolution(resolution: &Resolution, requires_python: Option<String>) -> Lockfile {
    let mut package: Vec<LockedPackage> = resolution
        .packages
        .iter()
        .map(|(name, pkg)| LockedPackage {
            name: name.clone(),
            version: pkg.version.clone(),
            requires_dist: pkg.requires_dist.clone(),
            files: pkg.files.iter().map(LockedFile::from).collect(),
            source: pkg.source.clone(),
        })
        .collect();
    package.sort_by(|a, b| a.name.cmp(&b.name));
    Lockfile {
        version: LOCK_VERSION,
        requires_python,
        package,
    }
}

pub fn write(lock: &Lockfile, project_root: &Path) -> Result<PathBuf, LockError> {
    let path = lock_path(project_root);
    let text = toml::to_string_pretty(lock)?;
    let io_err = |path: PathBuf, source: std::io::Error| LockError::Io { path, source };
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nonce = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = project_root.join(format!(".{LOCK_FILE}.{}.{}.tmp", std::process::id(), nonce));
    if let Err(e) = std::fs::write(&tmp, text) {
        let _ = std::fs::remove_file(&tmp);
        return Err(io_err(path, e));
    }
    let result = match std::fs::rename(&tmp, &path) {
        Ok(()) => Ok(()),
        Err(first) => {
            // Windows rename cannot replace an existing destination.
            if path.exists() {
                std::fs::remove_file(&path).and_then(|()| std::fs::rename(&tmp, &path))
            } else {
                Err(first)
            }
        }
    };
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(io_err(path, e));
    }
    Ok(path)
}

pub fn read(project_root: &Path) -> Result<Lockfile, LockError> {
    let path = lock_path(project_root);
    let text = std::fs::read_to_string(&path).map_err(|e| LockError::Io {
        path: path.clone(),
        source: e,
    })?;
    let lock: Lockfile = toml::from_str(&text)?;
    if lock.version != LOCK_VERSION {
        return Err(LockError::UnsupportedVersion(lock.version));
    }
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::ResolvedPackage;
    use std::collections::BTreeMap;

    fn sample_resolution() -> Resolution {
        let mut packages = BTreeMap::new();
        packages.insert(
            "requests".to_string(),
            ResolvedPackage {
                version: "2.9.2".into(),
                requires_dist: vec!["urllib3<3".into()],
                files: vec![DistFile {
                    filename: "requests-2.9.2-py3-none-any.whl".into(),
                    url: "https://files.pythonhosted.org/x".into(),
                    sha256: Some("deadbeef".into()),
                    requires_python: Some(">=3.8".into()),
                    packagetype: "bdist_wheel".into(),
                }],
                source: None,
            },
        );
        Resolution { packages }
    }

    #[test]
    fn roundtrip() {
        let res = sample_resolution();
        let lock = from_resolution(&res, Some(">=3.9".into()));

        let dir = tempfile::tempdir().unwrap();
        write(&lock, dir.path()).unwrap();
        let back = read(dir.path()).unwrap();

        assert_eq!(back.version, LOCK_VERSION);
        assert_eq!(back.requires_python.as_deref(), Some(">=3.9"));
        assert_eq!(back.package.len(), 1);
        let pkg = &back.package[0];
        assert_eq!(pkg.name, "requests");
        assert_eq!(pkg.version, "2.9.2");
        assert_eq!(pkg.requires_dist, ["urllib3<3"]);
        assert_eq!(pkg.files[0].sha256.as_deref(), Some("deadbeef"));
    }

    #[test]
    fn deterministic_serialization() {
        let res = sample_resolution();
        let lock = from_resolution(&res, None);
        let a = toml::to_string_pretty(&lock).unwrap();
        let b = toml::to_string_pretty(&lock).unwrap();
        assert_eq!(a, b);
    }

    #[test]
    fn semantically_eq_ignores_ordering() {
        let res = sample_resolution();
        let lock = from_resolution(&res, Some(">=3.9".into()));
        let extra = LockedFile {
            filename: "requests-2.9.2.tar.gz".into(),
            url: "https://files.pythonhosted.org/y".into(),
            sha256: Some("beef".into()),
            requires_python: None,
            packagetype: "sdist".into(),
        };
        let mut a = lock.clone();
        let mut b = lock.clone();
        for lock in [&mut a, &mut b] {
            let pkg = &mut lock.package[0];
            pkg.requires_dist.push("certifi>=2020".into());
            pkg.files.push(extra.clone());
        }
        // Same content, different ordering.
        b.package[0].requires_dist.reverse();
        b.package[0].files.reverse();

        assert!(a.semantically_eq(&b));
        b.package[0].version = "2.9.3".into();
        assert!(!a.semantically_eq(&b));
    }

    #[test]
    fn write_replaces_existing_atomically_without_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let res = sample_resolution();
        let lock = from_resolution(&res, None);
        std::fs::write(dir.path().join(LOCK_FILE), "stale").unwrap();
        write(&lock, dir.path()).unwrap();
        assert!(read(dir.path()).is_ok());
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[test]
    fn rejects_wrong_version() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(LOCK_FILE),
            "version = 99\n[[package]]\nname=\"x\"\nversion=\"1\"\n",
        )
        .unwrap();
        assert!(matches!(
            read(dir.path()),
            Err(LockError::UnsupportedVersion(99))
        ));
    }
}
