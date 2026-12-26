//! Local directory and git dependencies (`name @ file:///...`,
//! `name @ git+https://...`, and bare `pyspace add ./dir` / `git+https://...`
//! arguments).
//!
//! URL requirements are split out before index resolution: each source
//! package's own metadata is read from its checkout and its dependencies
//! are folded back into the index requirement set. The resolved package
//! carries a [`crate::resolve::PackageSource`] so `sync` knows to build a
//! wheel from the source tree instead of downloading one.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use pep508_rs::{ExtraName, Requirement, VersionOrUrl};

use crate::pypi::MetadataSource;
use crate::resolve::{self, PackageSource, Resolution, ResolveError, ResolvedPackage};

/// Metadata read from a source checkout's pyproject.toml.
pub struct LocalPkg {
    pub name: String,
    pub version: String,
    /// `dependencies` entries (dev-dependencies are not propagated).
    pub deps: Vec<String>,
    /// `optional-dependencies` groups keyed by normalized extra name.
    pub optional_deps: BTreeMap<String, Vec<String>>,
}

impl LocalPkg {
    /// Requirements activated by `extras`, in declaration order.
    fn deps_for_extras(&self, extras: &[ExtraName]) -> Vec<String> {
        let mut out = self.deps.clone();
        let mut seen = std::collections::BTreeSet::new();
        for extra in extras {
            let key = crate::pypi::normalize_name(extra.as_ref());
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Some(extra_deps) = self.optional_deps.get(&key) {
                for dep in extra_deps {
                    if !out.contains(dep) {
                        out.push(dep.clone());
                    }
                }
            }
        }
        out
    }
}

/// Where a URL requirement's source lives.
enum SourceKind {
    /// Local directory (possibly relative to the project root).
    Path(PathBuf),
    /// `git+<url>` — cloned under the cache dir.
    Git(String),
}

fn percent_decode_path(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = |b: u8| -> Option<u8> {
                match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(hi), Some(lo)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encode a filesystem path for use in a `file:` URL while keeping
/// path separators (and a Windows drive colon) readable.
fn encode_file_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'/' | b':') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Absolute `file://` URL for an exported requirements entry.
pub(crate) fn file_url(path: &Path) -> String {
    let encoded = encode_file_path(path);
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

/// Convert a percent-decoded `file:` URL path into a host filesystem path.
/// Windows absolute `file:///C:/x` URLs decode to `/C:/x`; drop the leading
/// slash so the drive prefix is recognized.
fn decoded_url_path(decoded: String) -> PathBuf {
    #[cfg(windows)]
    {
        let bytes = decoded.as_bytes();
        if bytes.len() >= 3
            && bytes[0] == b'/'
            && bytes[1].is_ascii_alphabetic()
            && bytes[2] == b':'
        {
            return PathBuf::from(&decoded[1..]);
        }
    }
    PathBuf::from(decoded)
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
                    return Some(decoded_url_path(percent_decode_path(rest)));
                }
            } else if let Some(rest) = g.strip_prefix("file:") {
                return Some(decoded_url_path(percent_decode_path(rest)));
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
    let optional_deps = p
        .project
        .optional_dependencies
        .into_iter()
        .map(|(name, deps)| (crate::pypi::normalize_name(&name), deps))
        .collect();
    Ok(LocalPkg {
        name: p.project.name,
        version: p
            .project
            .version
            .clone()
            .unwrap_or_else(|| "0.0.0".to_string()),
        deps: p.project.dependencies,
        optional_deps,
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
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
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
        file_url(&canon)
    } else {
        match project_root
            .canonicalize()
            .ok()
            .and_then(|r| relative_to(&canon, &r))
        {
            Some(rel) => format!("file:{}", encode_file_path(&rel)),
            None => file_url(&canon),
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

/// Replace userinfo in URL-like text (`scheme://user:pass@host/...`) with
/// `***` so credentials never appear in error messages or logs.
pub(crate) fn redact_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("://") {
        let scheme_end = idx + 3;
        out.push_str(&rest[..scheme_end]);
        let after = &rest[scheme_end..];
        let authority_end = after.find(['/', '?', '#', ' ']).unwrap_or(after.len());
        let authority = &after[..authority_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("***@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &after[authority_end..];
    }
    out.push_str(rest);
    out
}

/// True when a git remote embeds a username/password/token in its URL.
/// SSH usernames without a password (`ssh://git@host/...`) are allowed;
/// HTTP(S) userinfo and any password field are treated as secrets.
fn remote_has_embedded_credentials(remote: &str) -> bool {
    let Some(scheme_end) = remote.find("://") else {
        return false;
    };
    let scheme = remote[..scheme_end].to_ascii_lowercase();
    let rest = &remote[scheme_end + 3..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let Some((userinfo, _host)) = authority.rsplit_once('@') else {
        return false;
    };
    if userinfo.is_empty() {
        return false;
    }
    userinfo.contains(':') || scheme != "ssh"
}

/// Cache directory for a `git+<url>` checkout. The name combines a sanitized
/// repository basename with a hash of the full URL so different remotes can
/// never collide and credential-bearing URL text never appears in the path.
pub(crate) fn git_clone_dir(url: &str, cache_root: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};

    let remote = url.strip_prefix("git+").unwrap_or(url);
    let repo = remote
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("repo")
        .trim_end_matches(".git");
    let safe: String = repo
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim_matches(|c| c == '.' || c == '_');
    let prefix: String = if safe.is_empty() {
        "repo".to_string()
    } else {
        safe.chars().take(32).collect()
    };
    let mut hasher = Sha256::new();
    hasher.update(remote.as_bytes());
    let hash: String = hasher
        .finalize()
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect();
    cache_root.join("git").join(format!("{prefix}-{hash}"))
}

fn tree_fingerprint(dir: &Path) -> String {
    use sha2::{Digest, Sha256};

    fn collect(root: &Path, current: &Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(current) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if matches!(
                name_str,
                ".git" | ".venv" | "__pycache__" | "target" | "node_modules" | "dist" | "build"
            ) {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            if meta.file_type().is_symlink() {
                let target = std::fs::read_link(&path)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                out.push((rel, format!("link:{target}")));
            } else if meta.is_dir() {
                collect(root, &path, out);
            } else if meta.is_file() {
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_nanos())
                    .unwrap_or(0);
                use sha2::{Digest, Sha256};
                let digest = std::fs::read(&path)
                    .ok()
                    .map(|bytes| {
                        let hash = Sha256::digest(&bytes);
                        hash.iter().map(|b| format!("{b:02x}")).collect::<String>()
                    })
                    .unwrap_or_default();
                out.push((rel, format!("file:{}:{mtime}:{digest}", meta.len())));
            } else {
                // Special files (sockets, fifos, devices) are recorded by
                // name/type only — never opened, which could block.
                out.push((rel, "special".to_string()));
            }
        }
    }

    let mut entries = Vec::new();
    collect(dir, dir, &mut entries);
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = Sha256::new();
    for (rel, desc) in entries {
        hasher.update(rel.as_bytes());
        hasher.update([0]);
        hasher.update(desc.as_bytes());
        hasher.update(b"\n");
    }
    hasher
        .finalize()
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn git_head_fingerprint(dir: &Path) -> String {
    Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .unwrap_or_default()
}

/// Content-shape fingerprint of a locked path/git source. Used to invalidate
/// cached ephemeral environments when a local checkout or clone changes.
pub(crate) fn package_source_fingerprint(
    src: &PackageSource,
    project_root: &Path,
    cache_root: &Path,
) -> String {
    if let Some(path) = &src.path {
        let dir = if path.is_absolute() {
            path.clone()
        } else {
            project_root.join(path)
        };
        return format!("path={} tree={}", path.display(), tree_fingerprint(&dir));
    }
    if let Some(git) = &src.git {
        let dir = git_clone_dir(git, cache_root);
        return format!("git={git} head={}", git_head_fingerprint(&dir));
    }
    String::new()
}

/// Fingerprint for a required source URL in a raw requirement string, if it
/// names a local path or git checkout.
pub(crate) fn requirement_source_fingerprint(
    raw: &str,
    project_root: &Path,
    cache_root: &Path,
) -> String {
    let Ok(req) = Requirement::parse(raw, Path::new("/")) else {
        return String::new();
    };
    match classify(&req) {
        Some(SourceKind::Path(path)) => {
            let dir = if path.is_absolute() {
                path.clone()
            } else {
                project_root.join(&path)
            };
            format!("path={} tree={}", path.display(), tree_fingerprint(&dir))
        }
        Some(SourceKind::Git(url)) => {
            let dir = git_clone_dir(&url, cache_root);
            format!("git={url} head={}", git_head_fingerprint(&dir))
        }
        None => String::new(),
    }
}

/// Clone `git+<url>` into `cache_root/git/<slug>` if not already present.
/// Returns the checkout dir. Currently clones HEAD (no rev pinning).
pub fn ensure_clone(url: &str, cache_root: &Path) -> anyhow::Result<PathBuf> {
    // Strip the `git+` scheme prefix for git itself.
    let remote = url.strip_prefix("git+").unwrap_or(url);
    if !valid_git_remote(remote) {
        anyhow::bail!(
            "unsupported git remote `{}` — use https://, ssh://, git://, file://, or scp-like `host:path`",
            redact_credentials(remote)
        );
    }
    if remote_has_embedded_credentials(remote) {
        anyhow::bail!(
            "git remote `{}` contains embedded credentials — remove them and use a git credential helper or SSH instead",
            redact_credentials(remote)
        );
    }
    let slug = git_clone_dir(url, cache_root)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("repo")
        .to_string();
    let git_root = cache_root.join("git");
    let dir = git_root.join(&slug);
    if dir.join(".git").exists() {
        return Ok(dir);
    }
    if crate::cache::offline_mode() {
        anyhow::bail!(
            "offline mode (PYSPACE_OFFLINE=1): git dependency `{}` is not cached at {} — run once without PYSPACE_OFFLINE=1 to clone it",
            redact_credentials(url),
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
        anyhow::bail!("git clone failed for `{}`", redact_credentials(remote));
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
    // name -> (version, source, active extras)
    let mut seen: HashMap<String, (String, PackageSource, Vec<ExtraName>)> = HashMap::new();
    // (requirement text, parent extras for marker evaluation, source nesting depth)
    let mut stack: Vec<(String, Vec<ExtraName>, usize)> = requirements
        .iter()
        .map(|raw| (raw.clone(), Vec::new(), 0usize))
        .collect();
    let env = resolve::marker_env(python);

    #[allow(clippy::too_many_arguments)]
    fn register_source(
        name: String,
        mut meta: LocalPkg,
        source: PackageSource,
        req_extras: &[ExtraName],
        stack: &mut Vec<(String, Vec<ExtraName>, usize)>,
        seen: &mut HashMap<String, (String, PackageSource, Vec<ExtraName>)>,
        url_pkgs: &mut Vec<(String, LocalPkg, PackageSource)>,
        depth: usize,
    ) -> Result<(), ResolveError> {
        let version = meta.version.clone();
        if let Some((prev_version, prev_source, active_extras)) = seen.get_mut(&name) {
            if *prev_version != version || *prev_source != source {
                return Err(ResolveError::Conflict(
                    name.clone(),
                    format!("conflicting source requirements for `{name}`"),
                ));
            }
            // Requesting additional extras of the same source package must
            // activate their optional dependencies too.
            let mut added = false;
            for extra in req_extras {
                if !active_extras.contains(extra) {
                    active_extras.push(extra.clone());
                    added = true;
                }
            }
            if added {
                let all_extras = active_extras.clone();
                if let Some((_, stored_meta, _)) = url_pkgs
                    .iter_mut()
                    .find(|(pkg_name, _, _)| pkg_name == &name)
                {
                    stored_meta.deps = stored_meta.deps_for_extras(&all_extras);
                    for dep in &stored_meta.deps {
                        stack.push((dep.clone(), all_extras.clone(), depth + 1));
                    }
                }
            }
            return Ok(());
        }
        let extras = req_extras.to_vec();
        meta.deps = meta.deps_for_extras(&extras);
        for dep in &meta.deps {
            stack.push((dep.clone(), extras.clone(), depth + 1));
        }
        seen.insert(name.clone(), (version, source.clone(), extras));
        url_pkgs.push((name, meta, source));
        Ok(())
    }

    while let Some((raw, marker_extras, depth)) = stack.pop() {
        if depth > 100 {
            return Err(ResolveError::Conflict(
                "<sources>".into(),
                "too many nested source requirements".into(),
            ));
        }
        let req = Requirement::parse(&raw, Path::new("/")).map_err(|e| {
            ResolveError::BadRequirement(
                redact_credentials(&raw),
                redact_credentials(&e.to_string()),
            )
        })?;
        if !req.evaluate_markers(&env, &marker_extras) {
            continue;
        }
        match classify(&req) {
            Some(SourceKind::Path(path)) => {
                // `path` may be relative — it is relative to the project
                // root, both for filesystem access and in the lockfile.
                let dir = if path.is_absolute() {
                    path.clone()
                } else {
                    project_root.join(&path)
                };
                let meta = local_metadata(&dir).map_err(|e| {
                    ResolveError::BadRequirement(
                        redact_credentials(&raw),
                        redact_credentials(&e.to_string()),
                    )
                })?;
                let name = crate::pypi::normalize_name(&meta.name);
                let source = PackageSource {
                    path: Some(path),
                    git: None,
                };
                register_source(
                    name,
                    meta,
                    source,
                    &req.extras,
                    &mut stack,
                    &mut seen,
                    &mut url_pkgs,
                    depth,
                )?;
            }
            Some(SourceKind::Git(url)) => {
                let dir = ensure_clone(&url, cache_root).map_err(|e| {
                    ResolveError::BadRequirement(redact_credentials(&raw), e.to_string())
                })?;
                let meta = local_metadata(&dir).map_err(|e| {
                    ResolveError::BadRequirement(
                        redact_credentials(&raw),
                        redact_credentials(&e.to_string()),
                    )
                })?;
                let name = crate::pypi::normalize_name(&meta.name);
                let source = PackageSource {
                    path: None,
                    git: Some(url.strip_prefix("git+").unwrap_or(&url).to_string()),
                };
                register_source(
                    name,
                    meta,
                    source,
                    &req.extras,
                    &mut stack,
                    &mut seen,
                    &mut url_pkgs,
                    depth,
                )?;
            }
            None => {
                if matches!(req.version_or_url, Some(VersionOrUrl::Url(_))) {
                    return Err(ResolveError::UrlRequirement(redact_credentials(&raw)));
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
    fn git_clone_dir_avoids_collisions_and_hides_credentials() {
        let base = Path::new("/cache");
        let a = git_clone_dir("git+https://user:secret@host/a/b", base);
        let b = git_clone_dir("git+https://host/a_b", base);
        let c = git_clone_dir("git+https://user:secret@host/a/b", base);
        assert_ne!(a, b, "distinct remotes must not collide");
        assert_eq!(a, c, "same remote is deterministic");
        for path in [&a, &b, &c] {
            let text = path.to_string_lossy();
            assert!(!text.contains("secret"), "{text}");
            assert!(!text.contains("user"), "{text}");
            assert!(!text.contains("://"), "{text}");
        }
    }

    #[test]
    fn embedded_git_credentials_are_rejected_without_leaking_them() {
        assert!(remote_has_embedded_credentials(
            "https://token@example.com/r.git"
        ));
        assert!(remote_has_embedded_credentials(
            "https://user:secret@example.com/r.git"
        ));
        assert!(remote_has_embedded_credentials(
            "https://user:@example.com/r.git"
        ));
        assert!(remote_has_embedded_credentials(
            "ssh://user:secret@example.com/r.git"
        ));
        assert!(!remote_has_embedded_credentials(
            "ssh://git@example.com/r.git"
        ));
        assert!(!remote_has_embedded_credentials(
            "https://example.com/r.git"
        ));
        assert!(!remote_has_embedded_credentials("git@example.com:r.git"));
        assert_eq!(
            redact_credentials("git+https://user:secret@example.com/r.git"),
            "git+https://***@example.com/r.git"
        );
        assert_eq!(
            redact_credentials("first https://a:b@one.invalid/x and https://c:d@two.invalid/y"),
            "first https://***@one.invalid/x and https://***@two.invalid/y"
        );

        let base = tempfile::tempdir().unwrap();
        let err = ensure_clone("git+https://user:secret@example.invalid/r.git", base.path())
            .unwrap_err()
            .to_string();
        assert!(err.contains("embedded credentials"), "{err}");
        assert!(!err.contains("secret"), "{err}");
        assert!(!err.contains("user:"), "{err}");
    }

    #[tokio::test]
    async fn resolve_errors_redact_embedded_credentials() {
        let base = tempfile::tempdir().unwrap();
        let python = crate::python::Version {
            major: 3,
            minor: 12,
            patch: 0,
        };
        for raw in [
            "pkg @ https://user:secret@example.com/pkg-1.0-py3-none-any.whl",
            "not a requirement https://user:secret@example.com/x",
        ] {
            let err = resolve_with_sources(
                &NoIndex,
                &[raw.to_string()],
                &python,
                base.path(),
                &base.path().join("cache"),
            )
            .await
            .unwrap_err()
            .to_string();
            assert!(!err.contains("secret"), "{err}");
            assert!(!err.contains("user:"), "{err}");
            assert!(err.contains("***@example.com"), "{err}");
        }
    }

    #[tokio::test]
    async fn source_extras_are_merged_for_repeated_requirements() {
        let base = tempfile::tempdir().unwrap();
        let root = base.path();
        let pkg = root.join("pkg");
        let other = root.join("other");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(
            pkg.join("pyproject.toml"),
            r#"
[project]
name = "pkg"
version = "1.0.0"
dependencies = []

[project.optional-dependencies]
feature = ["other @ file:./other"]
"#,
        )
        .unwrap();
        std::fs::write(
            other.join("pyproject.toml"),
            "[project]\nname = \"other\"\nversion = \"2.0.0\"\n",
        )
        .unwrap();

        let reqs = vec![
            "pkg[feature] @ file:./pkg".to_string(),
            "pkg @ file:./pkg".to_string(),
        ];
        let version = crate::python::Version {
            major: 3,
            minor: 12,
            patch: 0,
        };
        let cache = root.join("cache");
        let res = resolve_with_sources(&NoIndex, &reqs, &version, root, &cache)
            .await
            .unwrap();
        assert!(res.packages.contains_key("pkg"));
        assert!(
            res.packages.contains_key("other"),
            "optional extra dependency missing: {:?}",
            res.packages.keys().collect::<Vec<_>>()
        );
    }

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

    #[tokio::test]
    async fn path_requirements_roundtrip_spaces() {
        let base = tempfile::tempdir().unwrap();
        let proj = base.path().join("proj");
        let pkg = base.path().join("my pkg");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(
            proj.join("pyproject.toml"),
            "[project]\nname = \"proj\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        std::fs::write(
            pkg.join("pyproject.toml"),
            "[project]\nname = \"spaced\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let canon = pkg.canonicalize().unwrap();
        for arg in [pkg.to_str().unwrap(), "../my pkg"] {
            let req = path_requirement(arg, &proj, &proj).unwrap().unwrap();
            assert!(!req.contains("my pkg"), "{req}");
            let parsed = Requirement::parse(&req, Path::new("/")).unwrap();
            match classify(&parsed) {
                Some(SourceKind::Path(path)) => {
                    let resolved = if path.is_absolute() {
                        path
                    } else {
                        proj.join(path)
                    };
                    assert_eq!(resolved.canonicalize().unwrap(), canon);
                }
                _ => panic!("expected path source for {req}"),
            }
        }
        // Relative URL remains relative and encoded.
        let rel = path_requirement("../my pkg", &proj, &proj)
            .unwrap()
            .unwrap();
        assert!(rel.contains("file:../my%20pkg"), "{rel}");
        // Extras deps are recorded on the resolved source package.
        std::fs::write(
            pkg.join("pyproject.toml"),
            "[project]\nname = \"spaced\"\nversion = \"0.1.0\"\n[project.optional-dependencies]\ncli = [\"click\"]\n",
        )
        .unwrap();
        let req = format!("spaced[cli] @ file:{}", encode_file_path(&canon));
        let err = resolve_with_sources(
            &NoIndex,
            &[req],
            &crate::python::Version {
                major: 3,
                minor: 12,
                patch: 0,
            },
            &proj,
            &base.path().join("cache"),
        )
        .await
        .unwrap_err();
        // The missing extra dependency is attempted, which proves it was
        // activated and recorded.
        assert!(
            matches!(err, ResolveError::PackageNotFound(ref n) if n == "click"),
            "{err:?}"
        );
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

    #[test]
    fn local_metadata_includes_optional_dependencies_by_extra() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            r#"
[project]
name = "srcpkg"
version = "1.2.3"
dependencies = ["base>=1"]

[project.optional-dependencies]
CLI = ["click>=8"]
"#,
        )
        .unwrap();
        let meta = local_metadata(dir.path()).unwrap();
        let extra: ExtraName = "cli".parse().unwrap();
        let deps = meta.deps_for_extras(&[extra]);
        assert_eq!(deps, vec!["base>=1", "click>=8"]);
    }

    #[tokio::test]
    async fn source_markers_and_many_siblings_do_not_hit_depth_limit() {
        let base = tempfile::tempdir().unwrap();
        let pkg = base.path().join("pkg");
        std::fs::create_dir_all(&pkg).unwrap();
        let mut deps: Vec<String> = (0..120)
            .map(|i| format!("missing{i}; python_version < '3.0'"))
            .collect();
        deps.push("also-missing; python_version >= '3.0'".to_string());
        let escaped: Vec<String> = deps.iter().map(|d| format!("{d:?}")).collect();
        std::fs::write(
            pkg.join("pyproject.toml"),
            format!(
                "[project]\nname = \"pkg\"\nversion = \"1.0.0\"\ndependencies = [{}]\n",
                escaped.join(", ")
            ),
        )
        .unwrap();
        let python = crate::python::Version {
            major: 3,
            minor: 12,
            patch: 0,
        };
        let req = format!("pkg @ file://{}", pkg.display());
        // The marker-false siblings are skipped; only the marker-true index
        // requirement reaches the (empty) index and fails there.
        let err = resolve_with_sources(
            &NoIndex,
            &[req],
            &python,
            base.path(),
            &base.path().join("cache"),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ResolveError::PackageNotFound(ref n) if n == "also-missing"),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn deeply_nested_source_requirements_hit_depth_limit() {
        let base = tempfile::tempdir().unwrap();
        let chain = 102usize;
        for i in 0..chain {
            let dir = base.path().join(format!("p{i}"));
            std::fs::create_dir_all(&dir).unwrap();
            let deps = if i + 1 < chain {
                let next = base.path().join(format!("p{}", i + 1));
                format!(
                    "dependencies = [\"p{} @ file://{}\" ]\n",
                    i + 1,
                    next.display()
                )
            } else {
                String::new()
            };
            std::fs::write(
                dir.join("pyproject.toml"),
                format!("[project]\nname = \"p{i}\"\nversion = \"1.0.0\"\n{deps}"),
            )
            .unwrap();
        }
        let python = crate::python::Version {
            major: 3,
            minor: 12,
            patch: 0,
        };
        let req = format!("p0 @ file://{}", base.path().join("p0").display());
        let err = resolve_with_sources(
            &NoIndex,
            &[req],
            &python,
            base.path(),
            &base.path().join("cache"),
        )
        .await
        .unwrap_err();
        assert!(
            matches!(err, ResolveError::Conflict(ref who, ref msg) if who == "<sources>" && msg.contains("nested source requirements")),
            "{err:?}"
        );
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
