//! Package -> `.gitignore` rule registry.
//!
//! Resolution order (highest to lowest): project overrides, cached remote
//! registry, empty defaults. The remote registry is described by a
//! `manifest.json` at its root; namespace paths are resolved from it (with
//! legacy fallbacks). Network failures never block callers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const DEFAULT_REGISTRY_BASE: &str =
    "https://raw.githubusercontent.com/amitachengode/pyspace-registry/main";
const REGISTRY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(3);
const MANIFEST_PATH: &str = "manifest.json";
const DEFAULT_PACKAGES_PATH: &str = "gitignore/packages.toml";
const DEFAULT_ALIASES_PATH: &str = "gitignore/aliases.json";
const SUPPORTED_SCHEMA_VERSION: u32 = 1;

/// Root `manifest.json` served by the registry repo.
#[derive(Debug, Clone, Default, Deserialize)]
struct RegistryManifest {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    namespaces: BTreeMap<String, Namespace>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct Namespace {
    #[serde(default)]
    packages: Option<String>,
    #[serde(default)]
    aliases: Option<String>,
}

/// Accept only plain relative paths (no absolute paths, `..`, schemes, or
/// backslashes) so a remote manifest cannot redirect fetches outside the
/// registry base.
fn safe_rel_path(path: &str) -> Option<String> {
    let path = path.trim();
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains("://")
        || path.contains('?')
        || path.contains('#')
    {
        return None;
    }
    let mut out = PathBuf::new();
    for comp in Path::new(path).components() {
        match comp {
            std::path::Component::Normal(c) => out.push(c),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out.to_string_lossy().replace('\\', "/"))
    }
}

/// Resolve the `gitignore` namespace file paths from `manifest.json`.
/// Unknown/missing manifests fall back to the legacy layout.
fn registry_paths(manifest_json: Option<&str>) -> (String, String) {
    let defaults = (
        DEFAULT_PACKAGES_PATH.to_string(),
        DEFAULT_ALIASES_PATH.to_string(),
    );
    let Some(text) = manifest_json else {
        return defaults;
    };
    let Ok(manifest) = serde_json::from_str::<RegistryManifest>(text) else {
        return defaults;
    };
    // 0 = unversioned/legacy; reject future schema versions rather than
    // guessing at their layout.
    if manifest.schema_version != 0 && manifest.schema_version != SUPPORTED_SCHEMA_VERSION {
        return defaults;
    }
    let Some(ns) = manifest.namespaces.get("gitignore") else {
        return defaults;
    };
    (
        ns.packages
            .as_deref()
            .and_then(safe_rel_path)
            .unwrap_or_else(|| DEFAULT_PACKAGES_PATH.to_string()),
        ns.aliases
            .as_deref()
            .and_then(safe_rel_path)
            .unwrap_or_else(|| DEFAULT_ALIASES_PATH.to_string()),
    )
}

/// Normalized package name (PEP 503-style: lowercase, `-`/`_`/`.` runs -> `-`).
pub fn normalize_package_name(name: &str) -> String {
    crate::pypi::normalize_name(name)
}

/// Strip extras and version/environment markers/specifiers from a requirement
/// or package argument, returning the normalized package name.
pub fn strip_specifier(spec: &str) -> String {
    let head = spec
        .trim()
        .split([';', ' ', '<', '>', '=', '!', '~', '@'])
        .next()
        .unwrap_or("");
    let no_extras = head.split('[').next().unwrap_or(head);
    normalize_package_name(no_extras)
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct PackagesToml {
    #[serde(default)]
    pub schema_version: u32,
    #[serde(default)]
    pub packages: BTreeMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
struct RegistryMeta {
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    fetched_at: Option<u64>,
    #[serde(default)]
    url: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RegistryStatus {
    pub cache_dir: PathBuf,
    pub etag: Option<String>,
    pub fetched_at: Option<u64>,
    pub fresh: bool,
    pub packages_count: usize,
    pub aliases_count: usize,
    pub source: String,
}

#[derive(Debug, Clone, Default)]
pub struct RuleSet {
    pub packages: BTreeMap<String, Vec<String>>,
    pub aliases: BTreeMap<String, String>,
}

impl RuleSet {
    /// No hardcoded package rules. Rules are fetched from the remote registry
    /// (or loaded from cache) at runtime.
    pub fn bundled() -> Self {
        Self::default()
    }

    pub fn lookup(&self, name: &str) -> Option<Vec<String>> {
        let mut key = normalize_package_name(name);
        let mut seen = std::collections::BTreeSet::new();
        while seen.insert(key.clone()) {
            match self.aliases.get(&key) {
                Some(canon) => key = canon.clone(),
                None => break,
            }
        }
        self.packages.get(&key).cloned()
    }

    fn apply_aliases_to_packages(&mut self) {
        let keys: Vec<String> = self.packages.keys().cloned().collect();
        for key in keys {
            if let Some(canon) = self.aliases.get(&key).cloned()
                && let Some(patterns) = self.packages.remove(&key)
            {
                self.packages.entry(canon).or_insert(patterns);
            }
        }
    }
}

/// Package names are written into `# pyspace: <name>` section headers.
/// Reject whitespace/control characters and leading `#` so malformed input
/// cannot inject new lines or fake headers.
pub fn is_safe_package_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('#')
        && !name.chars().any(|c| c.is_control() || c.is_whitespace())
}

fn normalize_package_map(map: BTreeMap<String, Vec<String>>) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let key = normalize_package_name(&k);
        if !is_safe_package_name(&key) {
            continue;
        }
        let patterns = sanitize_patterns(v);
        if patterns.is_empty() {
            continue;
        }
        out.entry(key).or_insert(patterns);
    }
    out
}

fn normalize_alias_map(map: BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut direct = BTreeMap::new();
    for (k, v) in map {
        let key = normalize_package_name(&k);
        let val = normalize_package_name(&v);
        if is_safe_package_name(&key) && is_safe_package_name(&val) && key != val {
            direct.insert(key, val);
        }
    }
    // Collapse alias chains to their final target and drop cycles.
    let mut out = BTreeMap::new();
    for key in direct.keys() {
        let mut current = key.clone();
        let mut seen = std::collections::BTreeSet::new();
        let mut cycle = false;
        while let Some(next) = direct.get(&current) {
            if !seen.insert(current.clone()) {
                cycle = true;
                break;
            }
            current = next.clone();
        }
        if !cycle && current != *key {
            out.insert(key.clone(), current);
        }
    }
    out
}

/// Reject obviously dangerous or malformed patterns. Conservative by design.
pub fn is_safe_pattern(pattern: &str) -> bool {
    if pattern.is_empty()
        || pattern.contains('\n')
        || pattern.contains('\r')
        || pattern.contains('\0')
    {
        return false;
    }
    if pattern.chars().any(|c| c.is_control()) {
        return false;
    }
    if pattern.trim() != pattern {
        return false;
    }
    let trimmed = pattern.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    if matches!(base, "*" | "**" | "." | ".." | ".*") {
        return false;
    }
    // Reject patterns that are only wildcards/dots.
    if !base.chars().any(|c| c != '*' && c != '?' && c != '.') {
        return false;
    }
    // Reject negation/comment forms in managed rules; a leading `#` would
    // turn the pattern into a comment or fake section header.
    if pattern.starts_with('!') || pattern.starts_with('#') {
        return false;
    }
    true
}

pub fn sanitize_patterns(patterns: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for p in patterns {
        let p = p.trim().to_string();
        if is_safe_pattern(&p) && !out.iter().any(|e: &String| e == &p) {
            out.push(p);
        }
    }
    out
}

pub fn cache_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("pyspace/registry/gitignore");
    }
    if let Some(dir) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("pyspace/cache/registry/gitignore");
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|h| PathBuf::from(h).join(".cache/pyspace/registry/gitignore"))
        .unwrap_or_else(|| PathBuf::from(".cache/pyspace/registry/gitignore"))
}

fn meta_path(dir: &Path) -> PathBuf {
    dir.join("meta.json")
}
fn packages_path(dir: &Path) -> PathBuf {
    dir.join("packages.toml")
}
fn aliases_path(dir: &Path) -> PathBuf {
    dir.join("aliases.json")
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn read_meta(dir: &Path) -> RegistryMeta {
    std::fs::read_to_string(meta_path(dir))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let tmp = path.with_file_name(format!(".{name}.{}.{nonce}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, bytes) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let result = match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first) => {
            if path.exists() {
                std::fs::remove_file(path).and_then(|()| std::fs::rename(&tmp, path))
            } else {
                Err(first)
            }
        }
    };
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn is_fresh(meta: &RegistryMeta, ttl: Duration) -> bool {
    let Some(fetched_at) = meta.fetched_at else {
        return false;
    };
    now_unix().saturating_sub(fetched_at) < ttl.as_secs()
}

/// Cache metadata is scoped to the registry base URL; switching
/// `PYSPACE_REGISTRY_URL` must not reuse another registry's cache freshness
/// or ETag.
fn meta_matches_base(meta: &RegistryMeta, base: &str) -> bool {
    meta.url
        .as_deref()
        .and_then(|url| url.strip_prefix(base))
        .is_some_and(|rest| rest.starts_with('/'))
}

fn parse_rules(packages_toml: &str, aliases_json: &str) -> Option<RuleSet> {
    let packages: PackagesToml = toml::from_str(packages_toml).ok()?;
    // 0 = unversioned/legacy; reject future schema versions instead of
    // guessing at their semantics.
    if packages.schema_version != 0 && packages.schema_version != SUPPORTED_SCHEMA_VERSION {
        return None;
    }
    let aliases: BTreeMap<String, String> = if aliases_json.trim().is_empty() {
        BTreeMap::new()
    } else {
        serde_json::from_str(aliases_json).ok()?
    };
    let mut rules = RuleSet {
        packages: normalize_package_map(packages.packages),
        aliases: normalize_alias_map(aliases),
    };
    rules.apply_aliases_to_packages();
    Some(rules)
}

fn load_cached(dir: &Path) -> Option<RuleSet> {
    let packages = std::fs::read_to_string(packages_path(dir)).ok()?;
    let aliases = std::fs::read_to_string(aliases_path(dir)).unwrap_or_else(|_| "{}".into());
    parse_rules(&packages, &aliases)
}

fn env_truthy(name: &str) -> bool {
    match std::env::var(name) {
        Ok(v) => matches!(
            v.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
        Err(_) => false,
    }
}

fn registry_base_url() -> String {
    let raw = std::env::var("PYSPACE_REGISTRY_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_REGISTRY_BASE.to_string());
    // Safety: only allow https remote registries (or http on loopback for tests).
    validate_registry_base(&raw).unwrap_or_else(|| DEFAULT_REGISTRY_BASE.to_string())
}

/// Accept HTTPS registry URLs, plus plain HTTP only when the host is an
/// actual loopback address (not merely a string prefix like
/// `localhost.example.com`).
fn validate_registry_base(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let url = reqwest::Url::parse(trimmed).ok()?;
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str().filter(|h| !h.is_empty())?;
    match url.scheme() {
        "https" => Some(trimmed.to_string()),
        "http" => {
            let loopback = host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .parse::<std::net::IpAddr>()
                    .ok()
                    .is_some_and(|ip| ip.is_loopback());
            loopback.then(|| trimmed.to_string())
        }
        _ => None,
    }
}

fn ttl() -> Duration {
    std::env::var("PYSPACE_REGISTRY_TTL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(REGISTRY_TTL)
}

pub fn offline_mode() -> bool {
    crate::cache::offline_mode()
}

pub fn disabled_by_env() -> bool {
    env_truthy("PYSPACE_NO_GITIGNORE")
}

const MAX_REGISTRY_FILE_BYTES: u64 = 8 * 1024 * 1024;

async fn response_text_limited(mut resp: reqwest::Response) -> Result<String, String> {
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_REGISTRY_FILE_BYTES)
    {
        return Err("registry response is too large".to_string());
    }
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if body.len() as u64 + chunk.len() as u64 > MAX_REGISTRY_FILE_BYTES {
            return Err("registry response is too large".to_string());
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|e| e.to_string())
}

async fn fetch_text(
    client: &reqwest::Client,
    url: &str,
    etag: Option<&str>,
) -> Result<Option<String>, String> {
    let mut req = client.get(url).header(
        "User-Agent",
        concat!("pyspace-cli/", env!("CARGO_PKG_VERSION")),
    );
    if let Some(etag) = etag.filter(|e| !e.is_empty()) {
        req = req.header("If-None-Match", etag);
    }
    let resp = req.send().await.map_err(|e| e.to_string())?;
    if resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let text = response_text_limited(resp).await?;
    Ok(Some(text))
}

async fn refresh_remote(dir: &Path, force: bool) -> Result<(RuleSet, String), String> {
    let base = registry_base_url();
    let meta = read_meta(dir);
    let base_matches = meta_matches_base(&meta, &base);
    if !force
        && base_matches
        && is_fresh(&meta, ttl())
        && let Some(cached) = load_cached(dir)
    {
        return Ok((cached, "cache (fresh)".to_string()));
    }
    if offline_mode() {
        return Err("offline mode".to_string());
    }

    let client = reqwest::Client::builder()
        .timeout(FETCH_TIMEOUT)
        .build()
        .map_err(|e| e.to_string())?;

    // The registry root advertises namespace file paths; fall back to the
    // legacy layout when the manifest is absent or unreadable.
    let manifest_url = format!("{base}/{MANIFEST_PATH}");
    let manifest_text = match fetch_text(&client, &manifest_url, None).await {
        Ok(text) => text,
        // A network/timeout failure means the registry is unreachable;
        // avoid paying the timeout twice on the legacy fallback request.
        Err(e) if !e.starts_with("HTTP ") => return Err(e),
        Err(_) => None,
    };
    let (packages_rel, aliases_rel) = registry_paths(manifest_text.as_deref());
    let packages_url = format!("{base}/{packages_rel}");
    let aliases_url = format!("{base}/{aliases_rel}");

    // Only revalidate when the cached body belongs to this exact packages
    // URL and still parses; otherwise a 304 would leave us with no usable
    // cache. A corrupt/missing cache therefore triggers a full refetch.
    let can_revalidate = base_matches
        && meta.url.as_deref() == Some(packages_url.as_str())
        && load_cached(dir).is_some();
    let packages_req = client.get(&packages_url).header(
        "User-Agent",
        concat!("pyspace-cli/", env!("CARGO_PKG_VERSION")),
    );
    let packages_req = if can_revalidate {
        match meta.etag.as_deref().filter(|e| !e.is_empty()) {
            Some(etag) => packages_req.header("If-None-Match", etag),
            None => packages_req,
        }
    } else {
        packages_req
    };
    let packages_resp = packages_req.send().await.map_err(|e| e.to_string())?;

    if packages_resp.status() == reqwest::StatusCode::NOT_MODIFIED {
        let mut new_meta = meta.clone();
        new_meta.fetched_at = Some(now_unix());
        new_meta.url = Some(packages_url.clone());
        let _ = std::fs::create_dir_all(dir);
        let _ = write_atomic(
            &meta_path(dir),
            serde_json::to_string_pretty(&new_meta)
                .unwrap_or_default()
                .as_bytes(),
        );
        if let Some(cached) = load_cached(dir) {
            return Ok((cached, "cache (304 not modified)".to_string()));
        }
        return Err("304 but no cached registry".to_string());
    }

    if !packages_resp.status().is_success() {
        return Err(format!("HTTP {}", packages_resp.status()));
    }
    let etag = packages_resp
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());
    let packages_text = response_text_limited(packages_resp).await?;

    // Aliases are optional; failure falls back to empty/cached aliases.
    let cached_aliases = || {
        if base_matches {
            std::fs::read_to_string(aliases_path(dir)).unwrap_or_else(|_| "{}".into())
        } else {
            "{}".to_string()
        }
    };
    let aliases_text = match fetch_text(&client, &aliases_url, None).await {
        Ok(Some(text)) => text,
        Ok(None) => cached_aliases(),
        Err(_) => cached_aliases(),
    };

    // Validate before writing.
    let rules = parse_rules(&packages_text, &aliases_text)
        .ok_or_else(|| "remote registry validation failed".to_string())?;

    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    write_atomic(&packages_path(dir), packages_text.as_bytes()).map_err(|e| e.to_string())?;
    write_atomic(&aliases_path(dir), aliases_text.as_bytes()).map_err(|e| e.to_string())?;
    let meta = RegistryMeta {
        etag,
        fetched_at: Some(now_unix()),
        url: Some(packages_url),
    };
    write_atomic(
        &meta_path(dir),
        serde_json::to_string_pretty(&meta)
            .unwrap_or_default()
            .as_bytes(),
    )
    .map_err(|e| e.to_string())?;

    Ok((rules, "remote".to_string()))
}

/// Resolve rules for gitignore from remote registry/cache.
/// Never errors for network issues; falls back to stale cache, then empty defaults.
fn load_cached_for_current_base(dir: &Path) -> Option<RuleSet> {
    let base = registry_base_url();
    let meta = read_meta(dir);
    if !meta_matches_base(&meta, &base) {
        return None;
    }
    load_cached(dir)
}

pub async fn resolve_rules(force_refresh: bool) -> (RuleSet, String) {
    let dir = cache_dir();
    match refresh_remote(&dir, force_refresh).await {
        Ok((remote, source)) => (remote, source),
        Err(reason) => {
            if let Some(cached) = load_cached_for_current_base(&dir) {
                (cached, format!("stale cache ({reason})"))
            } else {
                (
                    RuleSet::bundled(),
                    format!("no registry available ({reason}); run `pyspace gitignore sync`"),
                )
            }
        }
    }
}

/// Synchronous/offline resolver: cache if present, else empty defaults. No network.
pub fn resolve_rules_offline() -> (RuleSet, String) {
    let dir = cache_dir();
    if let Some(cached) = load_cached_for_current_base(&dir) {
        return (cached, "cache".to_string());
    }
    (
        RuleSet::bundled(),
        "no cached registry (run `pyspace gitignore sync`)".to_string(),
    )
}

pub fn status() -> RegistryStatus {
    let dir = cache_dir();
    let meta = read_meta(&dir);
    let fresh = meta_matches_base(&meta, &registry_base_url()) && is_fresh(&meta, ttl());
    let (rules, source) = resolve_rules_offline();
    RegistryStatus {
        cache_dir: dir,
        etag: meta.etag,
        fetched_at: meta.fetched_at,
        fresh,
        packages_count: rules.packages.len(),
        aliases_count: rules.aliases.len(),
        source,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_strips_specifier() {
        assert_eq!(
            strip_specifier("Python_Dotenv[cli]>=1.0.0"),
            "python-dotenv"
        );
        assert_eq!(strip_specifier("python.dotenv"), "python-dotenv");
        assert_eq!(
            strip_specifier("  requests ~= 2.0 ; python_version>'3'"),
            "requests"
        );
    }

    #[test]
    fn registry_base_rejects_spoofed_loopback_hosts() {
        assert_eq!(
            validate_registry_base("https://registry.example/base/"),
            Some("https://registry.example/base".to_string())
        );
        for ok in [
            "http://localhost:8080",
            "http://127.0.0.1:9000",
            "http://[::1]:8000",
        ] {
            assert_eq!(validate_registry_base(ok), Some(ok.to_string()));
        }
        for bad in [
            "http://localhost.evil.example",
            "http://127.0.0.1.evil.example",
            "http://10.0.0.1",
            "http://example.com",
            "ftp://localhost",
            "not a url",
        ] {
            assert_eq!(validate_registry_base(bad), None, "should reject {bad}");
        }
    }

    #[test]
    fn bundled_rules_are_empty_without_registry() {
        let rules = RuleSet::bundled();
        assert!(rules.packages.is_empty());
        assert!(rules.aliases.is_empty());
        assert!(rules.lookup("python-dotenv").is_none());
    }

    #[test]
    fn manifest_resolves_namespace_paths() {
        let manifest = r#"{
            "schema_version": 1,
            "namespaces": {
                "gitignore": {
                    "packages": "data/gitignore/packages.toml",
                    "aliases": "data/gitignore/aliases.json"
                }
            }
        }"#;
        assert_eq!(
            registry_paths(Some(manifest)),
            (
                "data/gitignore/packages.toml".to_string(),
                "data/gitignore/aliases.json".to_string()
            )
        );
        assert_eq!(
            registry_paths(None),
            (
                DEFAULT_PACKAGES_PATH.to_string(),
                DEFAULT_ALIASES_PATH.to_string()
            )
        );
    }

    #[test]
    fn manifest_rejects_unsafe_or_unknown_layouts() {
        let unsafe_manifest = r#"{
            "schema_version": 1,
            "namespaces": {
                "gitignore": {
                    "packages": "../secrets.toml",
                    "aliases": "/etc/passwd"
                }
            }
        }"#;
        assert_eq!(
            registry_paths(Some(unsafe_manifest)),
            (
                DEFAULT_PACKAGES_PATH.to_string(),
                DEFAULT_ALIASES_PATH.to_string()
            )
        );
        // Future schema versions are not guessed at.
        assert_eq!(
            registry_paths(Some(r#"{"schema_version": 2}"#)),
            (
                DEFAULT_PACKAGES_PATH.to_string(),
                DEFAULT_ALIASES_PATH.to_string()
            )
        );
        assert!(safe_rel_path("../x").is_none());
        assert!(safe_rel_path("/abs").is_none());
        assert!(safe_rel_path("a/../../b").is_none());
        assert!(safe_rel_path("https://evil").is_none());
        assert_eq!(
            safe_rel_path("./gitignore/packages.toml").as_deref(),
            Some("gitignore/packages.toml")
        );
    }

    #[test]
    fn packages_toml_tolerates_updated_at_and_rejects_future_schema() {
        let text = "schema_version = 1\nupdated_at = \"2026-12-20\"\n\n[packages]\npytest = [\".pytest_cache/\"]\n";
        let rules = parse_rules(text, "{}").unwrap();
        assert!(rules.lookup("pytest").is_some());

        // Missing schema_version means legacy/unversioned (0).
        let legacy = "[packages]\npytest = [\".pytest_cache/\"]\n";
        assert!(parse_rules(legacy, "{}").is_some());

        let future = "schema_version = 2\n[packages]\npytest = [\".pytest_cache/\"]\n";
        assert!(parse_rules(future, "{}").is_none());
    }

    #[test]
    fn registry_cache_metadata_is_scoped_to_base_url() {
        let meta = RegistryMeta {
            url: Some("https://registry.example/base/gitignore/packages.toml".to_string()),
            ..RegistryMeta::default()
        };
        assert!(meta_matches_base(&meta, "https://registry.example/base"));
        assert!(!meta_matches_base(&meta, "https://registry.example/bas"));
        assert!(!meta_matches_base(&meta, "https://other.example/base"));
        assert!(!meta_matches_base(
            &RegistryMeta::default(),
            "https://registry.example"
        ));
    }

    #[test]
    fn rejects_dangerous_patterns() {
        assert!(!is_safe_pattern("*"));
        assert!(!is_safe_pattern("**"));
        assert!(!is_safe_pattern("/"));
        assert!(!is_safe_pattern(".*"));
        assert!(!is_safe_pattern("!.env"));
        assert!(!is_safe_pattern("# pyspace: evil"));
        assert!(is_safe_pattern(".env"));
        assert!(is_safe_pattern(".coverage.*"));
    }

    #[test]
    fn alias_chains_collapse_and_cycles_are_dropped() {
        let mut aliases = BTreeMap::new();
        aliases.insert("a".to_string(), "b".to_string());
        aliases.insert("b".to_string(), "c".to_string());
        aliases.insert("x".to_string(), "y".to_string());
        aliases.insert("y".to_string(), "x".to_string());
        let resolved = normalize_alias_map(aliases);
        assert_eq!(resolved.get("a").map(String::as_str), Some("c"));
        assert_eq!(resolved.get("b").map(String::as_str), Some("c"));
        assert!(!resolved.contains_key("x"));
        assert!(!resolved.contains_key("y"));
        let mut unsafe_aliases = BTreeMap::new();
        unsafe_aliases.insert("bad name".to_string(), "target".to_string());
        assert!(!normalize_alias_map(unsafe_aliases).contains_key("bad name"));
    }
}
