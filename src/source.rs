//! Local directory and git dependencies (`name @ file:///...`,
//! `name @ git+https://...`, and bare `pyspace add ./dir` / `git+https://...`
//! arguments).
//!
//! URL requirements are split out before index resolution: each source
//! package's own metadata is read from its checkout and its dependencies
//! are folded back into the index requirement set. The resolved package
//! carries a [`crate::resolve::PackageSource`] so `sync` knows to build a
//! wheel from the source tree instead of downloading one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use pep508_rs::{Requirement, VersionOrUrl};

use crate::pypi::MetadataSource;
use crate::resolve::{self, PackageSource, Resolution, ResolveError, ResolvedPackage};

/// Metadata read from a source checkout's pyproject.toml.
pub struct LocalPkg {
    pub name: String,
    pub version: String,
    /// `dependencies` entries (dev-dependencies are not propagated).
    pub deps: Vec<String>,
}

/// Where a URL requirement's source lives.
enum SourceKind {
    /// Local directory (possibly relative to the project root).
    Path(PathBuf),
    /// `git+<url>` — cloned under the cache dir.
    Git(String),
}

/// Extract the filesystem path from a `file:` URL requirement.
///
/// `url.path()` normalizes away `./` and `../`, so the original spelling
/// is recovered from `VerbatimUrl::given()` (`file:./pkg`, `file:../pkg`,
/// `file:///abs/pkg`). Relative results are relative to the project root.
fn file_url_path(url: &pep508_rs::VerbatimUrl) -> Option<PathBuf> {
    if let Some(g) = url.given() {
        let host = url.raw().host_str();
        if host.is_none() || host == Some("localhost") {
            if let Some(rest) = g.strip_prefix("file://") {
                if rest.starts_with('/') {
                    return Some(PathBuf::from(rest));
                }
            } else if let Some(rest) = g.strip_prefix("file:") {
                return Some(PathBuf::from(rest));
            }
        }
    }
    url.raw().to_file_path().ok()
}

/// Classify a requirement's URL target. Returns `None` for non-URL
/// requirements and unsupported URL schemes (e.g. direct https archives).
fn classify(req: &Requirement) -> Option<SourceKind> {
    let Some(VersionOrUrl::Url(url)) = &req.version_or_url else {
        return None;
    };
    let text = url.to_string();
    if text.starts_with("git+") {
        return Some(SourceKind::Git(text));
    }
    file_url_path(url).map(SourceKind::Path)
}

/// Does `arg` look like a filesystem path to a project directory?
pub fn looks_like_path(arg: &str) -> bool {
    let p = Path::new(arg);
    p.is_dir() || arg.starts_with("./") || arg.starts_with("../") || arg.starts_with('~')
}

/// Read name/version/dependencies from a source checkout.
pub fn local_metadata(dir: &Path) -> anyhow::Result<LocalPkg> {
    let p = crate::project::parse(dir)?;
    Ok(LocalPkg {
        name: p.project.name,
        version: p
            .project
            .version
            .clone()
            .unwrap_or_else(|| "0.0.0".to_string()),
        deps: p.project.dependencies,
    })
}

/// `path` expressed relative to `base` (both canonicalized), using `..`
/// segments when needed. Returns `None` only for non-filesystem bases.
fn relative_to(path: &Path, base: &Path) -> Option<PathBuf> {
    use std::path::Component;
    let mut p = path.components().peekable();
    let mut b = base.components().peekable();
    while let (Some(&pc), Some(&bc)) = (p.peek(), b.peek()) {
        if pc != bc {
            break;
        }
        p.next();
        b.next();
    }
    let mut out = PathBuf::new();
    for c in b {
        match c {
            Component::Normal(_) => out.push(".."),
            _ => return None,
        }
    }
    out.extend(p);
    Some(out)
}

/// `pyspace add ./dir` → the PEP 508 requirement `name @ file:<path>`.
/// The path is stored relative to the project root when possible so the
/// manifest stays portable; absolute paths are kept absolute.
/// Returns `None` when `arg` isn't a project directory.
pub fn path_requirement(
    arg: &str,
    cwd: &Path,
    project_root: &Path,
) -> anyhow::Result<Option<String>> {
    let expanded = if let Some(rest) = arg.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(rest))
            .unwrap_or_else(|| PathBuf::from(arg))
    } else {
        PathBuf::from(arg)
    };
    let is_absolute = expanded.is_absolute();
    let p = if is_absolute {
        expanded
    } else {
        cwd.join(expanded)
    };
    let Ok(canon) = p.canonicalize() else {
        return Ok(None);
    };
    if !canon.is_dir() || !canon.join("pyproject.toml").is_file() {
        return Ok(None);
    }
    let meta = local_metadata(&canon)?;
    // Absolute paths stay absolute; relative paths are stored relative to
    // the project root when possible so the manifest stays portable.
    let url = if is_absolute {
        format!("file://{}", canon.display())
    } else {
        match project_root
            .canonicalize()
            .ok()
            .and_then(|r| relative_to(&canon, &r))
        {
            Some(rel) => format!("file:{}", rel.display()),
            None => format!("file://{}", canon.display()),
        }
    };
    Ok(Some(format!("{} @ {}", meta.name, url)))
}

/// `pyspace add git+https://...` → clone, read metadata, return
/// `name @ git+https://...`.
pub fn git_requirement(url: &str, cache_root: &Path) -> anyhow::Result<String> {
    let dir = ensure_clone(url, cache_root)?;
    let meta = local_metadata(&dir)?;
    Ok(format!("{} @ {}", meta.name, url))
}

/// Validate a git remote before handing it to `git clone`. Allowed:
/// `http(s)://`, `ssh://`, `git://`, `file://`, and scp-like
/// `[user@]host:path`. Everything else — notably `ext::`/`fd::` transports
/// (which execute arbitrary commands) and leading `-` (option injection) —
/// is rejected.
fn valid_git_remote(remote: &str) -> bool {
    if remote.is_empty()
        || remote.starts_with('-')
        || remote.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return false;
    }
    if ["https://", "http://", "ssh://", "git://", "file://"]
        .iter()
        .any(|p| remote.starts_with(p))
    {
        return true;
    }
    // scp-like syntax: `host:path` or `user@host:path` — a ':' before the
    // first '/', no '://' scheme, and no '::' (remote-helper transports
    // like `ext::`/`fd::` execute arbitrary commands).
    !remote.contains("://")
        && !remote.contains("::")
        && remote
            .find(':')
            .is_some_and(|c| !remote[..c].contains('/') && c > 0)
}

/// Clone `git+<url>` into `cache_root/git/<slug>` if not already present.
/// Returns the checkout dir. Currently clones HEAD (no rev pinning).
pub fn ensure_clone(url: &str, cache_root: &Path) -> anyhow::Result<PathBuf> {
    // Strip the `git+` scheme prefix for git itself.
    let remote = url.strip_prefix("git+").unwrap_or(url);
    if !valid_git_remote(remote) {
        anyhow::bail!(
            "unsupported git remote `{remote}` — use https://, ssh://, git://, file://, or scp-like `host:path`"
        );
    }
    let slug: String = remote
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let git_root = cache_root.join("git");
    let dir = git_root.join(&slug);
    if dir.join(".git").exists() {
        return Ok(dir);
    }
    if crate::cache::offline_mode() {
        anyhow::bail!(
            "offline mode (PYSPACE_OFFLINE=1): git dependency `{url}` is not cached at {} — run once without PYSPACE_OFFLINE=1 to clone it",
            dir.display()
        );
    }
    std::fs::create_dir_all(&git_root)?;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = git_root.join(format!(".{slug}.clone.{}.{nonce}.tmp", std::process::id()));
    if tmp.exists() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
    let status = match Command::new("git")
        .args(["clone", "--depth", "1", "--"])
        .arg(remote)
        .arg(&tmp)
        .status()
    {
        Ok(status) => status,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e.into());
        }
    };
    if !status.success() {
        let _ = std::fs::remove_dir_all(&tmp);
        anyhow::bail!("git clone failed for `{remote}`");
    }
    if std::fs::rename(&tmp, &dir).is_ok() {
        return Ok(dir);
    }
    if dir.join(".git").exists() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Ok(dir);
    }
    // Existing incomplete/corrupt clone dir: remove it and retry the rename.
    if let Ok(meta) = std::fs::symlink_metadata(&dir) {
        if meta.is_dir() && !meta.file_type().is_symlink() {
            let _ = std::fs::remove_dir_all(&dir);
        } else {
            let _ = std::fs::remove_file(&dir);
        }
    }
    match std::fs::rename(&tmp, &dir) {
        Ok(()) => Ok(dir),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp);
            if dir.join(".git").exists() {
                Ok(dir)
            } else {
                Err(e.into())
            }
        }
    }
}

/// Resolve `requirements`, splitting URL requirements out to local/git
/// sources. Index requirements go through [`resolve::resolve`]; each
/// source package's dependencies are folded back in (recursively — a path
/// package may itself depend on another path package).
pub async fn resolve_with_sources<M>(
    source: &M,
    requirements: &[String],
    python: &crate::python::Version,
    project_root: &Path,
    cache_root: &Path,
) -> Result<Resolution, ResolveError>
where
    M: MetadataSource + ?Sized + Sync + Send,
{
    let mut index_reqs: Vec<String> = Vec::new();
    let mut url_pkgs: Vec<(String, LocalPkg, PackageSource)> = Vec::new();
    let mut seen: HashMap<String, (String, PackageSource)> = HashMap::new();
    let mut stack: Vec<String> = requirements.to_vec();
    let mut depth_guard = 0usize;

    while let Some(raw) = stack.pop() {
        depth_guard += 1;
        if depth_guard > 100 {
            return Err(ResolveError::Conflict(
                "<sources>".into(),
                "too many nested source requirements".into(),
            ));
        }
        let req = Requirement::parse(&raw, Path::new("/"))
            .map_err(|e| ResolveError::BadRequirement(raw.clone(), e.to_string()))?;
        match classify(&req) {
            Some(SourceKind::Path(path)) => {
                // `path` may be relative — it is relative to the project
                // root, both for filesystem access and in the lockfile.
                let dir = if path.is_absolute() {
                    path.clone()
                } else {
                    project_root.join(&path)
                };
                let meta = local_metadata(&dir)
                    .map_err(|e| ResolveError::BadRequirement(raw.clone(), e.to_string()))?;
                let name = crate::pypi::normalize_name(&meta.name);
                let source = PackageSource {
                    path: Some(path),
                    git: None,
                };
                let identity = (meta.version.clone(), source.clone());
                if let Some(prev) = seen.get(&name) {
                    if prev != &identity {
                        return Err(ResolveError::Conflict(
                            name.clone(),
                            format!("conflicting source requirements for `{name}`"),
                        ));
                    }
                } else {
                    seen.insert(name.clone(), identity);
                    stack.extend(meta.deps.iter().cloned());
                    url_pkgs.push((name, meta, source));
                }
            }
            Some(SourceKind::Git(url)) => {
                let dir = ensure_clone(&url, cache_root)
                    .map_err(|e| ResolveError::BadRequirement(raw.clone(), e.to_string()))?;
                let meta = local_metadata(&dir)
                    .map_err(|e| ResolveError::BadRequirement(raw.clone(), e.to_string()))?;
                let name = crate::pypi::normalize_name(&meta.name);
                let source = PackageSource {
                    path: None,
                    git: Some(url.strip_prefix("git+").unwrap_or(&url).to_string()),
                };
                let identity = (meta.version.clone(), source.clone());
                if let Some(prev) = seen.get(&name) {
                    if prev != &identity {
                        return Err(ResolveError::Conflict(
                            name.clone(),
                            format!("conflicting source requirements for `{name}`"),
                        ));
                    }
                } else {
                    seen.insert(name.clone(), identity);
                    stack.extend(meta.deps.iter().cloned());
                    url_pkgs.push((name, meta, source));
                }
            }
            None => {
                if matches!(req.version_or_url, Some(VersionOrUrl::Url(_))) {
                    return Err(ResolveError::UrlRequirement(raw));
                }
                index_reqs.push(raw);
            }
        }
    }

    let mut resolution = resolve::resolve(source, &index_reqs, python).await?;
    for (name, meta, src) in url_pkgs {
        if let Some(existing) = resolution.packages.get(&name) {
            return Err(ResolveError::Conflict(
                name.clone(),
                format!(
                    "source requirement conflicts with index package `{name}=={}`",
                    existing.version
                ),
            ));
        }
        resolution.packages.insert(
            name,
            ResolvedPackage {
                version: meta.version,
                files: Vec::new(),
                requires_dist: meta.deps,
                source: Some(src),
            },
        );
    }
    Ok(resolution)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_requirement_keeps_absolute_input_absolute() {
        let base = tempfile::tempdir().unwrap();
        let proj = base.path().join("proj");
        let pkg = base.path().join("pkg");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(
            proj.join("pyproject.toml"),
            "[project]\nname = \"proj\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            pkg.join("pyproject.toml"),
            "[project]\nname = \"pkg\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();

        let abs = path_requirement(pkg.to_str().unwrap(), &proj, &proj)
            .unwrap()
            .unwrap();
        assert!(abs.starts_with("pkg @ file://"), "{abs}");

        let rel = path_requirement("../pkg", &proj, &proj).unwrap().unwrap();
        assert!(rel.starts_with("pkg @ file:"), "{rel}");
        assert!(!rel.contains("file://"), "{rel}");
    }

    #[test]
    fn git_remote_validation() {
        // Allowed transports.
        for ok in [
            "https://github.com/org/repo.git",
            "http://example.com/r.git",
            "ssh://git@github.com/org/repo.git",
            "git://example.com/r.git",
            "file:///tmp/repo",
            "git@github.com:org/repo.git",
            "github.com:org/repo.git",
        ] {
            assert!(valid_git_remote(ok), "{ok} should be allowed");
        }
        // Dangerous/invalid remotes.
        for bad in [
            "ext::sh -c 'id'",
            "fd::17",
            "-oProxyCommand=sh",
            "--upload-pack=touch /tmp/x",
            "https://example.com/r.git --exec=sh",
            "",
            "notaurl",
            "https://exa mple.com/r.git",
        ] {
            assert!(!valid_git_remote(bad), "{bad} should be rejected");
        }
    }

    struct NoIndex;

    impl crate::pypi::MetadataSource for NoIndex {
        async fn package_metadata(
            &self,
            name: &str,
        ) -> Result<crate::pypi::PackageMetadata, crate::pypi::PyPiError> {
            Err(crate::pypi::PyPiError::NotFound(name.to_string()))
        }
    }

    #[tokio::test]
    async fn conflicting_source_packages_error() {
        let base = tempfile::tempdir().unwrap();
        for (dir_name, version) in [("a", "1.0.0"), ("b", "2.0.0")] {
            let dir = base.path().join(dir_name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("pyproject.toml"),
                format!("[project]\nname = \"dup\"\nversion = \"{version}\"\n"),
            )
            .unwrap();
        }
        let reqs = vec![
            format!("dup @ file://{}", base.path().join("a").display()),
            format!("dup @ file://{}", base.path().join("b").display()),
        ];
        let python = crate::python::Version {
            major: 3,
            minor: 12,
            patch: 0,
        };
        let err = resolve_with_sources(
            &NoIndex,
            &reqs,
            &python,
            base.path(),
            &base.path().join("cache"),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ResolveError::Conflict(ref name, _) if name == "dup"),
            "{err:?}"
        );
    }
}
