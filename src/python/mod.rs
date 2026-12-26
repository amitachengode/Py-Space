pub mod install;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum PythonError {
    #[error("no Python interpreters found on this system")]
    NotFound,
    #[error(
        "no interpreter matching `{0}` found — check `pyspace python` or install one with `pyspace python install <spec>`"
    )]
    NoMatch(String),
    #[error("interpreter at {path} failed to report a version: {source}")]
    VersionQuery {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("interpreter at {path} returned unparseable version output: {output}")]
    BadVersion { path: PathBuf, output: String },
    #[error("unsupported platform for managed Python installs: {0}")]
    UnsupportedPlatform(String),
    #[error("no standalone Python build found matching {0}")]
    NoBuild(String),
    #[error("download failed: {0}")]
    Download(String),
    #[error("archive extraction failed: {0}")]
    Extract(String),
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone)]
pub struct Interpreter {
    pub path: PathBuf,
    pub version: Version,
    /// e.g. "cpython", "pypy"
    pub implementation: String,
}

/// Describe the interpreter at `path` (version + implementation).
pub fn describe(path: &Path) -> Result<Interpreter, PythonError> {
    let (implementation, version) = query(path)?;
    Ok(Interpreter {
        path: path.to_path_buf(),
        version,
        implementation,
    })
}

/// Query an interpreter for `(implementation, major, minor, patch)`.
fn query(interpreter: &Path) -> Result<(String, Version), PythonError> {
    let output = Command::new(interpreter)
        .args([
            "-c",
            "import sys; print(sys.implementation.name, *sys.version_info[:3])",
        ])
        .output()
        .map_err(|e| PythonError::VersionQuery {
            path: interpreter.to_path_buf(),
            source: e,
        })?;
    if !output.status.success() {
        return Err(PythonError::BadVersion {
            path: interpreter.to_path_buf(),
            output: String::from_utf8_lossy(&output.stderr).into_owned(),
        });
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let bad = || PythonError::BadVersion {
        path: interpreter.to_path_buf(),
        output: text.clone().into_owned(),
    };
    let mut it = text.split_whitespace();
    let implementation = it
        .next()
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .ok_or_else(bad)?;
    let major = it.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let minor = it.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    let patch = it.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    Ok((
        implementation,
        Version {
            major,
            minor,
            patch,
        },
    ))
}

fn which_all(name: &str) -> Vec<PathBuf> {
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let mut found = Vec::new();
    for dir in std::env::split_paths(&path_var) {
        let mut candidates = vec![dir.join(name)];
        if cfg!(windows) && !name.to_ascii_lowercase().ends_with(".exe") {
            candidates.insert(0, dir.join(format!("{name}.exe")));
        }
        if let Some(candidate) = candidates.into_iter().find(|p| p.is_file()) {
            found.push(candidate);
        }
    }
    found
}

/// User home directory (`HOME`, falling back to `USERPROFILE` on Windows).
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

/// Candidate interpreter locations inside a version-manager directory.
fn manager_python_candidates(dir: &Path) -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![
            dir.join("python.exe"),
            dir.join("Scripts").join("python.exe"),
            dir.join("bin").join("python.exe"),
            dir.join("bin").join("python3.exe"),
        ]
    } else {
        vec![
            dir.join("bin").join("python"),
            dir.join("bin").join("python3"),
        ]
    }
}

/// Candidate interpreter locations inside a pyspace-managed install dir.
fn managed_python_candidates(dir: &Path) -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![
            dir.join("python.exe"),
            dir.join("Scripts").join("python.exe"),
            dir.join("bin").join("python3.exe"),
        ]
    } else {
        vec![
            dir.join("bin").join("python3"),
            dir.join("bin").join("python"),
        ]
    }
}

fn first_existing(candidates: Vec<PathBuf>) -> Option<PathBuf> {
    candidates.into_iter().find(|p| p.is_file())
}

/// Versioned interpreter names currently present on PATH (`python3.X`),
/// discovered by scanning PATH rather than hardcoding a version ceiling.
fn which_versioned_python3() -> Vec<PathBuf> {
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let mut found = Vec::new();
    for dir in std::env::split_paths(&path_var) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            let Some(version) = name.strip_prefix("python3.") else {
                continue;
            };
            let version = version.strip_suffix(".exe").unwrap_or(version);
            if !version.is_empty() && version.chars().all(|c| c.is_ascii_digit()) {
                let path = entry.path();
                if path.is_file() {
                    found.push(path);
                }
            }
        }
    }
    found
}

/// Discover all Python interpreters on PATH plus known version-manager dirs.
pub fn discover() -> Vec<Interpreter> {
    let mut candidates: BTreeSet<PathBuf> = BTreeSet::new();

    for name in ["python3", "python"] {
        candidates.extend(which_all(name));
    }
    // Versioned names on PATH: python3.12, python3.13, ...
    candidates.extend(which_versioned_python3());

    if let Some(home) = home_dir() {
        for entry in [
            home.join(".pyenv/versions"),
            home.join(".local/share/uv/python"),
        ] {
            if let Ok(read) = std::fs::read_dir(&entry) {
                for e in read.flatten() {
                    if let Some(bin) = first_existing(manager_python_candidates(&e.path())) {
                        candidates.insert(bin);
                    }
                }
            }
        }
    }

    // pyspace-managed interpreters.
    if let Ok(read) = std::fs::read_dir(install::install_root()) {
        for e in read.flatten() {
            if let Some(bin) = first_existing(managed_python_candidates(&e.path())) {
                candidates.insert(bin);
            }
        }
    }

    candidates
        .into_iter()
        .filter_map(|path| match query(&path) {
            Ok((implementation, version)) if version.major >= 3 => Some(Interpreter {
                path,
                version,
                implementation,
            }),
            Ok((_, version)) => {
                tracing::debug!(
                    "skipping unsupported Python {}.{} at {:?}",
                    version.major,
                    version.minor,
                    path
                );
                None
            }
            Err(e) => {
                tracing::debug!("skipping interpreter {:?}: {}", path, e);
                None
            }
        })
        .collect()
}

/// Read a `.python-version` file (single line, e.g. "3.12").
pub fn read_python_version_file(dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(dir.join(".python-version")).ok()?;
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        None
    } else {
        Some(line.to_string())
    }
}

/// Select the best interpreter: `PYSPACE_PYTHON` env → `.python-version` →
/// highest-versioned CPython → highest-versioned anything.
pub fn select(project_root: &Path) -> Result<Interpreter, PythonError> {
    select_with(project_root, None)
}

/// Like [`select`], but an explicit spec (path or "major.minor") takes
/// precedence over env var and `.python-version`.
pub fn select_with(project_root: &Path, spec: Option<&str>) -> Result<Interpreter, PythonError> {
    explain(project_root, spec).map(|(i, _)| i)
}

/// Like [`select_with`], but also returns a human-readable reason for the
/// choice (which precedence level won).
pub fn explain(
    project_root: &Path,
    spec: Option<&str>,
) -> Result<(Interpreter, String), PythonError> {
    let interpreters = discover();
    if interpreters.is_empty() {
        return Err(PythonError::NotFound);
    }

    // Explicit CLI/manifest spec wins and must resolve — silently falling
    // back to a different interpreter would hide a missing/unavailable pin.
    if let Some(spec) = spec {
        let found = match_spec_in(&interpreters, spec, Some(project_root))
            .ok_or_else(|| PythonError::NoMatch(spec.to_string()))?;
        return Ok((found, format!("explicit spec `{spec}`")));
    }

    // Explicit env var: path or "major.minor" spec.
    if let Some(spec) = std::env::var_os("PYSPACE_PYTHON") {
        let spec = spec.to_string_lossy();
        let spec = spec.trim();
        if !spec.is_empty() {
            let found = match_spec_in(&interpreters, spec, Some(project_root))
                .ok_or_else(|| PythonError::NoMatch(spec.to_string()))?;
            return Ok((found, format!("PYSPACE_PYTHON=`{spec}`")));
        }
    }

    // .python-version file in project root.
    if let Some(spec) = read_python_version_file(project_root) {
        let found = match_spec_in(&interpreters, &spec, Some(project_root))
            .ok_or_else(|| PythonError::NoMatch(spec.clone()))?;
        return Ok((found, format!(".python-version=`{spec}`")));
    }

    // Default: prefer CPython, then highest version.
    let found = best_default(interpreters).ok_or(PythonError::NotFound)?;
    Ok((found, "default (highest CPython)".to_string()))
}

/// Pick the default interpreter: CPython before other implementations,
/// then the highest version, with path as a deterministic tie-breaker.
fn best_default(mut interpreters: Vec<Interpreter>) -> Option<Interpreter> {
    interpreters.sort_by(|a, b| {
        let a_cpython = a.implementation == "cpython";
        let b_cpython = b.implementation == "cpython";
        b_cpython
            .cmp(&a_cpython)
            .then(b.version.cmp(&a.version))
            .then(a.path.cmp(&b.path))
    });
    interpreters.into_iter().next()
}

#[cfg(test)]
fn match_spec(interpreters: &[Interpreter], spec: &str) -> Option<Interpreter> {
    match_spec_in(interpreters, spec, None)
}

fn match_spec_in(
    interpreters: &[Interpreter],
    spec: &str,
    base: Option<&Path>,
) -> Option<Interpreter> {
    let spec = spec.trim();
    // Exact (absolute or relative) path?
    let mut as_path = PathBuf::from(spec);
    let looks_relative_path =
        spec.starts_with('.') || spec.starts_with('~') || spec.contains('/') || spec.contains('\\');
    if let Some(rest) = spec.strip_prefix("~/") {
        if let Some(home) = home_dir() {
            as_path = home.join(rest);
        }
    } else if !as_path.is_absolute()
        && looks_relative_path
        && let Some(base) = base
    {
        as_path = base.join(as_path);
    }
    if (as_path.is_absolute() || looks_relative_path)
        && as_path.is_file()
        && let Ok((implementation, version)) = query(&as_path)
    {
        return Some(Interpreter {
            path: as_path,
            version,
            implementation,
        });
    }
    // Version spec like "3", "3.12", or "3.12.1". Only numeric components
    // are accepted, and at most three (major.minor.patch) — anything else
    // was previously able to index past the fixed 3-element version array
    // and panic on user input.
    let parts: Vec<&str> = spec.split('.').collect();
    if parts.is_empty() || parts.len() > 3 {
        return None;
    }
    let wanted = parts
        .iter()
        .map(|p| p.parse::<u32>().ok())
        .collect::<Option<Vec<_>>>()?;
    interpreters
        .iter()
        .filter(|i| {
            let v = [i.version.major, i.version.minor, i.version.patch];
            wanted.iter().enumerate().all(|(idx, &w)| v[idx] == w)
        })
        .max_by(|a, b| a.version.cmp(&b.version))
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_python_version_file() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_python_version_file(dir.path()), None);
        std::fs::write(dir.path().join(".python-version"), "3.12\n").unwrap();
        assert_eq!(
            read_python_version_file(dir.path()).as_deref(),
            Some("3.12")
        );
    }

    #[test]
    fn discover_finds_at_least_one_interpreter() {
        // Test env always has python3; if not, skip rather than fail hard.
        let found = discover();
        if which_all("python3").is_empty() && which_all("python").is_empty() {
            return;
        }
        assert!(!found.is_empty());
        assert!(found.iter().all(|i| i.version.major >= 3));
    }

    #[test]
    fn select_returns_interpreter() {
        match select(Path::new("/nonexistent")) {
            Ok(i) => assert!(i.path.is_file()),
            Err(PythonError::NotFound) => {}
            Err(e) => panic!("unexpected error: {e}"),
        }
    }

    #[test]
    fn explicit_unmatched_spec_errors() {
        if discover().is_empty() {
            return;
        }
        let err = select_with(Path::new("/nonexistent"), Some("99.99")).unwrap_err();
        assert!(matches!(err, PythonError::NoMatch(ref s) if s == "99.99"));
    }

    #[test]
    fn match_spec_by_version() {
        let fake = vec![Interpreter {
            path: PathBuf::from("/usr/bin/python3.11"),
            version: Version {
                major: 3,
                minor: 11,
                patch: 9,
            },
            implementation: "cpython".into(),
        }];
        assert!(match_spec(&fake, "3.11").is_some());
        assert!(match_spec(&fake, "3.12").is_none());
        assert!(match_spec(&fake, "bogus").is_none());
        // Regression: too many (or non-numeric) components must not panic.
        assert!(match_spec(&fake, "3.11.9.4").is_none());
        assert!(match_spec(&fake, "3.11.x").is_none());
        assert!(match_spec(&fake, "3.11.").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn match_spec_resolves_relative_and_tilde_paths() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("fake-python");
        std::fs::write(&script, "#!/bin/sh\necho cpython 3 12 7\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let found = match_spec_in(&[], "./fake-python", Some(dir.path())).unwrap();
        assert_eq!(found.path, dir.path().join("./fake-python"));
        assert_eq!(found.version.minor, 12);
        assert!(match_spec_in(&[], "../missing", Some(dir.path())).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn query_rejects_malformed_interpreter_output() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("bad-python");
        std::fs::write(&script, "#!/bin/sh\necho cpython broken\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = query(&script).unwrap_err();
        assert!(matches!(err, PythonError::BadVersion { .. }), "{err}");

        let empty = dir.path().join("empty-python");
        std::fs::write(&empty, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&empty, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            query(&empty).unwrap_err(),
            PythonError::BadVersion { .. }
        ));
    }

    #[test]
    fn invalid_python_version_file_does_not_silently_fall_back() {
        if discover().is_empty() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".python-version"), "99.99\n").unwrap();
        let err = select(dir.path()).unwrap_err();
        assert!(matches!(err, PythonError::NoMatch(ref s) if s == "99.99"));
    }

    #[test]
    fn best_default_prefers_highest_cpython() {
        let fake = vec![
            Interpreter {
                path: PathBuf::from("/usr/bin/pypy3"),
                version: Version {
                    major: 3,
                    minor: 13,
                    patch: 0,
                },
                implementation: "pypy".into(),
            },
            Interpreter {
                path: PathBuf::from("/usr/bin/python3.11"),
                version: Version {
                    major: 3,
                    minor: 11,
                    patch: 9,
                },
                implementation: "cpython".into(),
            },
            Interpreter {
                path: PathBuf::from("/usr/bin/python3.12"),
                version: Version {
                    major: 3,
                    minor: 12,
                    patch: 3,
                },
                implementation: "cpython".into(),
            },
        ];
        let best = best_default(fake).unwrap();
        assert_eq!(best.path, PathBuf::from("/usr/bin/python3.12"));
        assert_eq!(best.version.minor, 12);
    }
}
