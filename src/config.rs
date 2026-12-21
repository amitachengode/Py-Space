//! Global pyspace configuration (`$XDG_CONFIG_HOME/pyspace/config.toml`).
//!
//! User-level settings that apply across all projects. Currently only
//! per-package `.gitignore` patterns are supported:
//!
//! ```toml
//! [gitignore]
//! myapp = ["myapp/secrets.toml", "myapp/credentials.toml"]
//! ```

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Global config file path: `$XDG_CONFIG_HOME/pyspace/config.toml` or
/// `~/.config/pyspace/config.toml`.
pub fn path() -> PathBuf {
    config_dir().join("config.toml")
}

/// Upload credentials file: `$XDG_CONFIG_HOME/pyspace/credentials.toml`.
pub fn credentials_path() -> PathBuf {
    config_dir().join("credentials.toml")
}

/// Resolved username/password (or `__token__` + API token) pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexCredentials {
    pub username: String,
    pub secret: String,
}

#[derive(Debug, Default, Deserialize)]
struct CredentialsFile {
    username: Option<String>,
    password: Option<String>,
    token: Option<String>,
    #[serde(default)]
    index: Vec<IndexEntry>,
    #[serde(default)]
    indexes: BTreeMap<String, IndexEntry>,
}

#[derive(Debug, Default, Deserialize)]
struct IndexEntry {
    #[serde(default, alias = "index-url", alias = "index_url")]
    url: Option<String>,
    username: Option<String>,
    password: Option<String>,
    token: Option<String>,
}

#[derive(Debug, Clone)]
struct ScopedCredential {
    url: String,
    creds: IndexCredentials,
}

/// Parsed `credentials.toml`: optional per-index entries plus the legacy
/// global `token` / `username`+`password` fields. Environment variables
/// (`PYPI_TOKEN`, `PYPI_USERNAME`+`PYPI_PASSWORD`) remain a fallback.
#[derive(Debug, Clone, Default)]
pub struct CredentialStore {
    scoped: Vec<ScopedCredential>,
    global: Option<IndexCredentials>,
}

fn creds_from_fields(
    token: Option<String>,
    username: Option<String>,
    password: Option<String>,
) -> Option<IndexCredentials> {
    if let Some(token) = token.filter(|t| !t.is_empty()) {
        return Some(IndexCredentials {
            username: "__token__".into(),
            secret: token,
        });
    }
    if let (Some(u), Some(p)) = (username, password)
        && !u.is_empty()
        && !p.is_empty()
    {
        return Some(IndexCredentials {
            username: u,
            secret: p,
        });
    }
    None
}

/// URL-prefix match on a path/query boundary: `https://host/simple`
/// matches `https://host/simple/requests/` but not `https://host/simple2`.
/// Parsed URLs normalize scheme/host case and default ports.
/// Returns the matched path length (0 for an origin-wide scope) so callers
/// can prefer the most specific credential regardless of URL spelling.
fn scope_match_len(scope: &str, url: &str) -> Option<usize> {
    let (Ok(scope), Ok(url)) = (
        reqwest::Url::parse(scope.trim()),
        reqwest::Url::parse(url.trim()),
    ) else {
        return None;
    };
    if scope.scheme() != url.scheme()
        || scope.host_str() != url.host_str()
        || scope.port_or_known_default() != url.port_or_known_default()
    {
        return None;
    }
    if scope.query().is_some() && scope.query() != url.query() {
        return None;
    }
    let scope_path = scope.path().trim_end_matches('/');
    if scope_path.is_empty() {
        return Some(0);
    }
    (url.path() == scope_path
        || url
            .path()
            .strip_prefix(scope_path)
            .is_some_and(|rest| rest.starts_with('/')))
    .then_some(scope_path.len())
}

#[cfg(test)]
fn url_matches_scope(scope: &str, url: &str) -> bool {
    scope_match_len(scope, url).is_some()
}

/// Compare scheme, host, and port of two URLs (for deciding whether global
/// credentials may be sent to a request URL such as a file download).
pub fn same_origin(a: &str, b: &str) -> bool {
    let (Ok(a), Ok(b)) = (reqwest::Url::parse(a), reqwest::Url::parse(b)) else {
        return false;
    };
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

impl CredentialStore {
    pub fn from_text(text: &str) -> Result<Self, String> {
        let file: CredentialsFile =
            toml::from_str(text).map_err(|e| format!("invalid TOML: {e}"))?;
        let mut scoped = Vec::new();
        for entry in file.index {
            let Some(url) = entry
                .url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
            else {
                return Err("each [[index]] entry needs a `url` field".into());
            };
            if let Some(creds) = creds_from_fields(entry.token, entry.username, entry.password) {
                scoped.push(ScopedCredential {
                    url: url.to_string(),
                    creds,
                });
            }
        }
        for (key, entry) in file.indexes {
            let url = entry
                .url
                .as_deref()
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .unwrap_or(key.trim());
            if url.is_empty() {
                continue;
            }
            if let Some(creds) = creds_from_fields(entry.token, entry.username, entry.password) {
                scoped.push(ScopedCredential {
                    url: url.to_string(),
                    creds,
                });
            }
        }
        Ok(Self {
            scoped,
            global: creds_from_fields(file.token, file.username, file.password),
        })
    }

    pub fn from_file(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => {
                return Err(format!(
                    "cannot read credentials file `{}`: {e}",
                    path.display()
                ));
            }
        };
        Self::from_text(&text)
            .map_err(|e| format!("cannot parse credentials file `{}`: {e}", path.display()))
    }

    /// Most specific index-scoped credential matching `url`, if any.
    pub fn lookup(&self, url: &str) -> Option<IndexCredentials> {
        self.scoped
            .iter()
            .filter_map(|entry| scope_match_len(&entry.url, url).map(|len| (len, &entry.creds)))
            .max_by_key(|(len, _)| *len)
            .map(|(_, creds)| creds.clone())
    }

    /// Legacy environment/global-file credentials (not scoped to an index).
    pub fn fallback(&self) -> Option<IndexCredentials> {
        self.fallback_with_env(|name| std::env::var(name).ok())
    }

    fn fallback_with_env(&self, env: impl Fn(&str) -> Option<String>) -> Option<IndexCredentials> {
        if let Some(token) = env("PYPI_TOKEN").filter(|t| !t.is_empty()) {
            return Some(IndexCredentials {
                username: "__token__".into(),
                secret: token,
            });
        }
        if let (Some(u), Some(p)) = (env("PYPI_USERNAME"), env("PYPI_PASSWORD"))
            && !u.is_empty()
            && !p.is_empty()
        {
            return Some(IndexCredentials {
                username: u,
                secret: p,
            });
        }
        self.global.clone()
    }

    /// Resolve credentials for `url`: scoped entry first, then env/global.
    pub fn resolve(&self, url: &str) -> Option<IndexCredentials> {
        self.lookup(url).or_else(|| self.fallback())
    }

    #[cfg(test)]
    fn resolve_with_env(
        &self,
        url: &str,
        env: impl Fn(&str) -> Option<String>,
    ) -> Option<IndexCredentials> {
        self.lookup(url).or_else(|| self.fallback_with_env(env))
    }
}

/// Load `~/.config/pyspace/credentials.toml` (missing file is empty).
pub fn load_credentials() -> Result<CredentialStore, String> {
    CredentialStore::from_file(&credentials_path())
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pyspace")
}

/// Parsed global config. Package names under `[gitignore]` are normalized
/// at load time so lookups are case/underscore-insensitive.
#[derive(Debug, Default, Deserialize)]
pub struct GlobalConfig {
    #[serde(default)]
    pub gitignore: BTreeMap<String, Vec<String>>,
}

/// Load the global config; missing or malformed files yield defaults.
pub fn load() -> GlobalConfig {
    load_from(&path())
}

fn load_from(path: &PathBuf) -> GlobalConfig {
    let Ok(text) = std::fs::read_to_string(path) else {
        return GlobalConfig::default();
    };
    match toml::from_str::<GlobalConfig>(&text) {
        Ok(mut cfg) => {
            // Normalize package keys once so lookups don't have to.
            cfg.gitignore = cfg
                .gitignore
                .into_iter()
                .map(|(k, v)| (crate::pypi::normalize_name(&k), v))
                .collect();
            cfg
        }
        Err(e) => {
            eprintln!("warning: ignoring malformed {}: {e}", path.display());
            GlobalConfig::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_yields_default() {
        let cfg = load_from(&PathBuf::from("/nonexistent/pyspace-config.toml"));
        assert!(cfg.gitignore.is_empty());
    }

    #[test]
    fn parses_gitignore_table_and_normalizes_keys() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[gitignore]\nMy_App = [\"secrets.toml\"]\nrequests = [\".netrc\"]\n",
        )
        .unwrap();
        let cfg = load_from(&path);
        assert_eq!(
            cfg.gitignore.get("my-app"),
            Some(&vec!["secrets.toml".to_string()])
        );
        assert_eq!(
            cfg.gitignore.get("requests"),
            Some(&vec![".netrc".to_string()])
        );
    }

    #[test]
    fn malformed_file_yields_default() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "not [valid toml").unwrap();
        assert!(load_from(&path).gitignore.is_empty());
    }

    #[test]
    fn credentials_support_per_index_and_legacy_fallbacks() {
        let store = CredentialStore::from_text(
            r#"
token = "global-token"

[[index]]
url = "https://pypi.org/simple"
token = "pypi-token"

[[index]]
url = "https://private.example/simple"
username = "alice"
password = "secret"

[indexes."https://mirror.example"]
token = "mirror-token"
"#,
        )
        .unwrap();
        // Longest/most specific prefix wins.
        let creds = store.lookup("https://private.example/simple/pkg/").unwrap();
        assert_eq!(creds.username, "alice");
        assert_eq!(creds.secret, "secret");
        let creds = store.lookup("https://pypi.org/simple/requests/").unwrap();
        assert_eq!(creds.username, "__token__");
        assert_eq!(creds.secret, "pypi-token");
        // Table form `[indexes.<url>]` works and requires a boundary match.
        let creds = store.lookup("https://mirror.example/files/x.whl").unwrap();
        assert_eq!(creds.username, "__token__");
        assert_eq!(creds.secret, "mirror-token");
        assert!(store.lookup("https://mirror.example.evil/").is_none());
        assert!(store.lookup("https://other.example/").is_none());

        // Environment fallback overrides the global file token.
        let env = |name: &str| match name {
            "PYPI_TOKEN" => Some("env-token".to_string()),
            _ => None,
        };
        let creds = store
            .resolve_with_env("https://other.example/simple", env)
            .unwrap();
        assert_eq!(creds.username, "__token__");
        assert_eq!(creds.secret, "env-token");
        // A scoped entry still wins over env vars.
        let creds = store
            .resolve_with_env("https://private.example/simple/", env)
            .unwrap();
        assert_eq!(creds.username, "alice");
        // Username+password env fallback works when no token is set.
        let env = |name: &str| match name {
            "PYPI_USERNAME" => Some("bob".to_string()),
            "PYPI_PASSWORD" => Some("pw".to_string()),
            _ => None,
        };
        let creds = store
            .resolve_with_env("https://other.example/", env)
            .unwrap();
        assert_eq!(creds.username, "bob");
        assert_eq!(creds.secret, "pw");
        // Global file token is the last fallback.
        let creds = store
            .resolve_with_env("https://other.example/", |_| None)
            .unwrap();
        assert_eq!(creds.secret, "global-token");
    }

    #[test]
    fn credentials_validate_entries_and_missing_file() {
        assert!(
            CredentialStore::from_text("[[index]]\ntoken = \"x\"\n")
                .unwrap_err()
                .contains("needs a `url` field")
        );
        assert!(CredentialStore::from_text("not toml").is_err());
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.toml");
        assert!(
            CredentialStore::from_file(&missing)
                .unwrap()
                .scoped
                .is_empty()
        );
        assert!(same_origin(
            "https://pypi.org/simple/x",
            "https://pypi.org/pypi/x/json"
        ));
        assert!(!same_origin(
            "https://pypi.org/simple/x",
            "https://files.pythonhosted.org/x.whl"
        ));
    }

    #[test]
    fn credential_scope_normalizes_urls_and_enforces_boundaries() {
        let store = CredentialStore::from_text(
            r#"
[[index]]
url = "HTTPS://Example.COM:443/simple/"
token = "t"
"#,
        )
        .unwrap();
        assert!(store.lookup("https://example.com/simple/pkg/").is_some());
        assert!(
            store
                .lookup("https://example.com:443/simple/pkg/")
                .is_some()
        );
        assert!(store.lookup("https://example.com/simple").is_some());
        assert!(store.lookup("https://example.com/simple2/pkg/").is_none());
        assert!(
            store
                .lookup("https://example.com/simple@evil/pkg/")
                .is_none()
        );
        assert!(
            store
                .lookup("https://example.com.evil/simple/pkg/")
                .is_none()
        );
        assert!(store.lookup("http://example.com/simple/pkg/").is_none());
        assert!(!url_matches_scope("not a url", "https://example.com/"));

        // Specificity uses the normalized path, not raw URL length.
        let store = CredentialStore::from_text(
            r#"
[[index]]
url = "HTTPS://EXAMPLE.COM:443/s"
token = "short"

[[index]]
url = "https://example.com/abcd"
token = "long"
"#,
        )
        .unwrap();
        assert_eq!(
            store.lookup("https://example.com/abcd/pkg").unwrap().secret,
            "long"
        );
        // A query-scoped credential only applies to matching queries.
        let store = CredentialStore::from_text(
            r#"
[[index]]
url = "https://example.com/simple?tenant=a"
token = "tenant-a"
"#,
        )
        .unwrap();
        assert!(
            store
                .lookup("https://example.com/simple?tenant=a")
                .is_some()
        );
        assert!(
            store
                .lookup("https://example.com/simple?tenant=b")
                .is_none()
        );
        assert!(
            store
                .lookup("https://example.com/simple?tenant=a&x=1")
                .is_none()
        );
    }
}
