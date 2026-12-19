//! Package -> `.gitignore` rule registry.
//!
//! Resolution order (highest to lowest): project overrides, cached remote
//! registry, bundled defaults. Network failures never block callers.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const DEFAULT_REGISTRY_BASE: &str =
    "https://raw.githubusercontent.com/amitachengode/pyspace-registry/main";
const REGISTRY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const FETCH_TIMEOUT: Duration = Duration::from_secs(3);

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
#[allow(dead_code)]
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
        if let Some(canon) = self.aliases.get(&key) {
            key = canon.clone();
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

fn normalize_package_map(map: BTreeMap<String, Vec<String>>) -> BTreeMap<String, Vec<String>> {
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let key = normalize_package_name(&k);
        if key.is_empty() {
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
    let mut out = BTreeMap::new();
    for (k, v) in map {
        let key = normalize_package_name(&k);
        let val = normalize_package_name(&v);
        if !key.is_empty() && !val.is_empty() && key != val {
            out.insert(key, val);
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
    // Reject negation/anchored-dangerous forms in managed rules.
    if pattern.starts_with('!') {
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
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME") {
        return PathBuf::from(dir).join("pyspace/registry/gitignore");
    }
    if let Some(dir) = std::env::var_os("LOCALAPPDATA") {
        return PathBuf::from(dir).join("pyspace/cache/registry/gitignore");
    }
    std::env::var_os("HOME")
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
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

fn is_fresh(meta: &RegistryMeta, ttl: Duration) -> bool {
    let Some(fetched_at) = meta.fetched_at else {
        return false;
    };
    now_unix().saturating_sub(fetched_at) < ttl.as_secs()
}

fn parse_rules(packages_toml: &str, aliases_json: &str) -> Option<RuleSet> {
    let packages: PackagesToml = toml::from_str(packages_toml).ok()?;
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
    let trimmed = raw.trim().trim_end_matches('/').to_string();
    // Safety: only allow https remote registries (or http localhost for tests).
    if trimmed.starts_with("https://") {
        return trimmed;
    }
    if trimmed.starts_with("http://127.0.0.1")
        || trimmed.starts_with("http://localhost")
        || trimmed.starts_with("http://[::1]")
    {
        return trimmed;
    }
    DEFAULT_REGISTRY_BASE.to_string()
}

fn ttl() -> Duration {
    std::env::var("PYSPACE_REGISTRY_TTL_SECS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(REGISTRY_TTL)
}

pub fn offline_mode() -> bool {
    env_truthy("PYSPACE_OFFLINE")
}

pub fn disabled_by_env() -> bool {
    env_truthy("PYSPACE_NO_GITIGNORE")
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
    let text = resp.text().await.map_err(|e| e.to_string())?;
    Ok(Some(text))
}

async fn refresh_remote(dir: &Path, force: bool) -> Result<(RuleSet, String), String> {
    let base = registry_base_url();
    let meta = read_meta(dir);
    if !force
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

    let packages_url = format!("{base}/gitignore/packages.toml");
    let aliases_url = format!("{base}/gitignore/aliases.json");

    let packages_resp = client.get(&packages_url).header(
        "User-Agent",
        concat!("pyspace-cli/", env!("CARGO_PKG_VERSION")),
    );
    let packages_resp = if let Some(etag) = meta.etag.as_deref().filter(|e| !e.is_empty()) {
        packages_resp.header("If-None-Match", etag)
    } else {
        packages_resp
    }
    .send()
    .await
    .map_err(|e| e.to_string())?;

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
    let packages_text = packages_resp.text().await.map_err(|e| e.to_string())?;

    // Aliases are optional; failure falls back to empty/cached aliases.
    let aliases_text = match fetch_text(&client, &aliases_url, None).await {
        Ok(Some(text)) => text,
        Ok(None) => std::fs::read_to_string(aliases_path(dir)).unwrap_or_else(|_| "{}".into()),
        Err(_) => std::fs::read_to_string(aliases_path(dir)).unwrap_or_else(|_| "{}".into()),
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
pub async fn resolve_rules(force_refresh: bool) -> (RuleSet, String) {
    let dir = cache_dir();
    match refresh_remote(&dir, force_refresh).await {
        Ok((remote, source)) => (remote, source),
        Err(reason) => {
            if let Some(cached) = load_cached(&dir) {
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
    if let Some(cached) = load_cached(&dir) {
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
    let fresh = is_fresh(&meta, ttl());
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
    fn bundled_rules_are_empty_without_registry() {
        let rules = RuleSet::bundled();
        assert!(rules.packages.is_empty());
        assert!(rules.aliases.is_empty());
        assert!(rules.lookup("python-dotenv").is_none());
    }

    #[test]
    fn rejects_dangerous_patterns() {
        assert!(!is_safe_pattern("*"));
        assert!(!is_safe_pattern("**"));
        assert!(!is_safe_pattern("/"));
        assert!(!is_safe_pattern(".*"));
        assert!(!is_safe_pattern("!.env"));
        assert!(is_safe_pattern(".env"));
        assert!(is_safe_pattern(".coverage.*"));
    }
}
