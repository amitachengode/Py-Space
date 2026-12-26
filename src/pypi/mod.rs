use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::header::{ACCEPT, ETAG, IF_MODIFIED_SINCE, IF_NONE_MATCH, LAST_MODIFIED};
use serde::Deserialize;
use thiserror::Error;
use tokio::sync::Semaphore;

use crate::config::{CredentialStore, IndexCredentials};

const DEFAULT_INDEX: &str = "https://pypi.org/simple";
const PYPI_JSON_API: &str = "https://pypi.org/pypi";
const USER_AGENT: &str = concat!("pyspace/", env!("CARGO_PKG_VERSION"));
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
const DEFAULT_RETRIES: u32 = 2;
const DEFAULT_RETRY_BASE: Duration = Duration::from_millis(200);
const DEFAULT_CONCURRENCY: usize = 8;
const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum PyPiError {
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("package `{0}` not found on index")]
    NotFound(String),
    #[error("index returned HTTP {status} for `{package}`")]
    Http { status: u16, package: String },
    #[error(
        "authentication failed for `{url}` (HTTP {status}) — add matching credentials to {credentials} or set PYPI_TOKEN"
    )]
    Auth {
        url: String,
        status: u16,
        credentials: String,
    },
    #[error(
        "invalid package index URL `{url}`: {reason} — set PYPI_INDEX_URL or [tool.pyspace] index-url to an http(s) URL"
    )]
    InvalidIndex { url: String, reason: String },
    #[error("invalid credentials configuration: {0}")]
    Credentials(String),
    #[error("failed to parse index response for `{0}`: {1}")]
    Parse(String, String),
    #[error("request timed out after {0:?} fetching `{1}`")]
    Timeout(Duration, String),
    #[error("distribution `{filename}` exceeds the {limit}-byte download limit")]
    DownloadTooLarge { filename: String, limit: u64 },
    #[error(
        "offline mode (PYSPACE_OFFLINE=1): {0} is not in the cache — run the command once without PYSPACE_OFFLINE=1 to populate it"
    )]
    Offline(String),
    #[error("HTTP client closed while fetching `{0}`")]
    Closed(String),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
}

/// A downloadable distribution file (wheel or sdist).
#[derive(Debug, Clone)]
pub struct DistFile {
    pub filename: String,
    pub url: String,
    pub sha256: Option<String>,
    pub requires_python: Option<String>,
    /// "bdist_wheel" | "sdist"
    pub packagetype: String,
}

/// All known versions of a package plus per-version files.
#[derive(Debug, Clone)]
pub struct PackageMetadata {
    pub name: String,
    /// version string -> files published for it
    pub releases: BTreeMap<String, Vec<DistFile>>,
    /// `Requires-Dist` entries for the latest version (JSON API only).
    pub requires_dist: Vec<String>,
    /// version string -> `Requires-Dist` for that version.
    ///
    /// PyPI's JSON API only exposes dependency metadata for the *latest*
    /// version, so [`PyPiClient`] fills this with at most one entry. Mock
    /// sources in tests can populate every version. The resolver treats a
    /// missing entry as "no dependency info" (leaf package).
    pub requires_dist_by_version: BTreeMap<String, Vec<String>>,
}

/// PEP 440 ordering for a version string; unparseable versions sort last.
fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    use pep440_rs::Version;
    use std::str::FromStr;
    match (Version::from_str(a), Version::from_str(b)) {
        (Ok(va), Ok(vb)) => va.cmp(&vb),
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        (Err(_), Err(_)) => a.cmp(b),
    }
}

impl PackageMetadata {
    /// Release versions sorted newest-first by PEP 440 order.
    /// (`releases` itself is a BTreeMap, i.e. lexicographic — `"2.9.2"`
    /// sorts above `"2.34.2"` — so never rely on its iteration order
    /// for "latest".)
    pub fn versions_desc(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.releases.keys().map(String::as_str).collect();
        v.sort_by(|a, b| version_cmp(b, a));
        v
    }

    /// Highest release version by PEP 440 order, if any.
    pub fn latest_version(&self) -> Option<&str> {
        self.versions_desc().into_iter().next()
    }
}

/// Abstraction over package metadata sources so the resolver can be tested
/// without network access.
pub trait MetadataSource {
    fn package_metadata(
        &self,
        name: &str,
    ) -> impl std::future::Future<Output = Result<PackageMetadata, PyPiError>> + Send;

    /// `Requires-Dist` entries for one specific release, when the index can
    /// provide them (PyPI's per-version JSON endpoint). `Ok(None)` means
    /// "unknown" — callers must not treat it as "no dependencies".
    fn version_requires_dist(
        &self,
        _name: &str,
        _version: &str,
    ) -> impl std::future::Future<Output = Result<Option<Vec<String>>, PyPiError>> + Send {
        async { Ok(None) }
    }
}

/// PEP 503 normalized name: lowercase, runs of -_. become -.
pub fn normalize_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut last_dash = false;
    for c in name.chars() {
        if c == '-' || c == '_' || c == '.' {
            if !last_dash {
                out.push('-');
                last_dash = true;
            }
        } else {
            out.extend(c.to_lowercase());
            last_dash = false;
        }
    }
    out.trim_matches('-').to_string()
}

pub struct PyPiClient {
    http: reqwest::Client,
    /// Simple-index base URL, e.g. `https://pypi.org/simple`
    index_url: String,
    /// JSON API base URL — `Some` only when the index is pypi.org
    json_api: Option<String>,
    /// Optional on-disk metadata cache dir (see `crate::cache`).
    metadata_cache: Option<PathBuf>,
    /// How long cached metadata is served without revalidation.
    metadata_ttl: Duration,
    /// Per-request timeout.
    timeout: Duration,
    /// Retry count after the initial attempt.
    retries: u32,
    /// Base delay for exponential backoff (`base * 2^attempt`).
    retry_base: Duration,
    /// Bounds concurrent in-flight HTTP requests.
    concurrency: Arc<Semaphore>,
    /// Fail fast instead of touching the network (`PYSPACE_OFFLINE`).
    offline: bool,
    /// Suppress download progress lines (ephemeral environments).
    quiet: bool,
    /// Per-index and fallback credentials loaded from `credentials.toml`.
    credentials: CredentialStore,
}

impl PyPiClient {
    /// Build a client. `index_url` defaults to PyPI; `PYPI_INDEX_URL` env var
    /// overrides when no explicit value is given. Network tuning env vars:
    /// `PYSPACE_HTTP_TIMEOUT_SECS`, `PYSPACE_HTTP_RETRIES`,
    /// `PYSPACE_HTTP_RETRY_BASE_MS`, `PYSPACE_HTTP_CONCURRENCY`.
    pub fn new(index_url: Option<String>) -> Result<Self, PyPiError> {
        let index_url = index_url
            .or_else(|| {
                std::env::var("PYPI_INDEX_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| DEFAULT_INDEX.to_string());
        let index_url = index_url.trim().trim_end_matches('/').to_string();
        let parsed_index =
            reqwest::Url::parse(&index_url).map_err(|e| PyPiError::InvalidIndex {
                url: index_url.clone(),
                reason: e.to_string(),
            })?;
        if !matches!(parsed_index.scheme(), "http" | "https") || parsed_index.host_str().is_none() {
            return Err(PyPiError::InvalidIndex {
                url: index_url.clone(),
                reason: "expected an http(s) URL with a host".into(),
            });
        }
        let credentials = crate::config::load_credentials().map_err(PyPiError::Credentials)?;

        let json_api = if index_url == DEFAULT_INDEX {
            Some(PYPI_JSON_API.to_string())
        } else {
            None
        };

        let timeout = env_secs("PYSPACE_HTTP_TIMEOUT_SECS", DEFAULT_TIMEOUT);
        let retries = env_u32("PYSPACE_HTTP_RETRIES").unwrap_or(DEFAULT_RETRIES);
        let retry_base = env_millis("PYSPACE_HTTP_RETRY_BASE_MS", DEFAULT_RETRY_BASE);
        let concurrency = env_usize("PYSPACE_HTTP_CONCURRENCY")
            .unwrap_or(DEFAULT_CONCURRENCY)
            .max(1);

        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(timeout)
            .build()?;

        Ok(Self {
            http,
            index_url,
            json_api,
            metadata_cache: None,
            metadata_ttl: crate::cache::METADATA_TTL,
            timeout,
            retries,
            retry_base,
            concurrency: Arc::new(Semaphore::new(concurrency)),
            offline: crate::cache::offline_mode(),
            quiet: false,
            credentials,
        })
    }

    /// Replace the credential store (tests).
    #[cfg(test)]
    pub fn with_credentials(mut self, credentials: CredentialStore) -> Self {
        self.credentials = credentials;
        self
    }

    /// Enable disk caching of JSON API responses in `dir`.
    pub fn with_metadata_cache(mut self, dir: PathBuf) -> Self {
        self.metadata_cache = Some(dir);
        self
    }

    /// Override the metadata freshness TTL (mainly for tests).
    #[cfg(test)]
    pub fn with_metadata_ttl(mut self, ttl: Duration) -> Self {
        self.metadata_ttl = ttl;
        self
    }

    /// Override the per-request timeout.
    #[cfg(test)]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Override retry count and exponential backoff base delay.
    #[cfg(test)]
    pub fn with_retries(mut self, retries: u32, base_delay: Duration) -> Self {
        self.retries = retries;
        self.retry_base = base_delay;
        self
    }

    /// Override the maximum number of concurrent HTTP requests.
    #[cfg(test)]
    pub fn with_max_concurrency(mut self, max: usize) -> Self {
        self.concurrency = Arc::new(Semaphore::new(max.max(1)));
        self
    }

    /// Force offline mode on/off (defaults to `PYSPACE_OFFLINE`).
    #[cfg(test)]
    pub fn with_offline(mut self, offline: bool) -> Self {
        self.offline = offline;
        self
    }

    /// Whether this client refuses network requests.
    pub fn is_offline(&self) -> bool {
        self.offline
    }

    /// Configured simple-index base URL (used to scope cache keys).
    pub fn index_url(&self) -> &str {
        &self.index_url
    }

    /// Suppress per-download status lines (used by ephemeral environments
    /// whose stdout belongs to the executed script/tool).
    pub fn with_quiet(mut self, quiet: bool) -> Self {
        self.quiet = quiet;
        self
    }

    async fn acquire_permit(
        &self,
        url: &str,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, PyPiError> {
        self.concurrency
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| PyPiError::Closed(url.to_string()))
    }

    /// Credentials to attach for `url`: an index-scoped entry matching the
    /// URL first, then legacy env/global-file credentials only when the URL
    /// shares an origin with the configured index (so tokens are never sent
    /// to third-party file hosts such as files.pythonhosted.org).
    fn credentials_for(&self, url: &str) -> Option<IndexCredentials> {
        self.credentials.lookup(url).or_else(|| {
            crate::config::same_origin(url, &self.index_url)
                .then(|| self.credentials.fallback())
                .flatten()
        })
    }

    fn apply_auth(&self, req: reqwest::RequestBuilder, url: &str) -> reqwest::RequestBuilder {
        match self.credentials_for(url) {
            Some(creds) => req.basic_auth(creds.username, Some(creds.secret)),
            None => req,
        }
    }

    fn auth_error(&self, url: &str, status: u16) -> PyPiError {
        PyPiError::Auth {
            url: url.to_string(),
            status,
            credentials: crate::config::credentials_path().display().to_string(),
        }
    }

    /// Fetch text with an ETag / Last-Modified-aware on-disk cache.
    ///
    /// - Fresh cached bodies are returned without network access.
    /// - Stale bodies are revalidated with `If-None-Match` /
    ///   `If-Modified-Since`; HTTP 304 reuses the cached body.
    /// - Offline mode serves any cached body (fresh or stale) and fails
    ///   fast with an actionable error when nothing is cached.
    async fn fetch_cached_text(
        &self,
        cache_key: &str,
        label: &str,
        url: &str,
        accept: Option<&str>,
    ) -> Result<String, PyPiError> {
        let mut meta = self
            .metadata_cache
            .as_ref()
            .map(|dir| crate::cache::read_metadata_meta_in(dir, cache_key))
            .unwrap_or_default();
        let url_matches = meta.url.as_deref().is_none_or(|stored| stored == url);
        if !url_matches {
            meta = crate::cache::MetadataMeta::default();
        }
        let cached_body = if url_matches {
            self.metadata_cache.as_ref().and_then(|dir| {
                crate::cache::read_metadata_in(dir, cache_key)
                    .ok()
                    .flatten()
            })
        } else {
            None
        };

        if let Some(dir) = &self.metadata_cache {
            if cached_body.is_some()
                && crate::cache::metadata_fresh_within(dir, cache_key, self.metadata_ttl)
                && let Some(body) = cached_body.clone()
            {
                return Ok(body);
            }
            if self.offline {
                if let Some(body) = cached_body {
                    return Ok(body);
                }
                return Err(PyPiError::Offline(format!(
                    "{label} (cache: {})",
                    dir.display()
                )));
            }
        } else if self.offline {
            return Err(PyPiError::Offline(label.to_string()));
        }

        let mut use_conditional = cached_body.is_some();
        let attempts = self.retries.saturating_add(1);
        let mut last_err: Option<PyPiError> = None;

        for attempt in 0..attempts {
            if attempt > 0 {
                tokio::time::sleep(backoff_delay(self.retry_base, attempt - 1)).await;
            }
            let permit = self.acquire_permit(url).await?;
            let mut req = self.apply_auth(self.http.get(url).timeout(self.timeout), url);
            if let Some(accept) = accept {
                req = req.header(ACCEPT, accept);
            }
            if use_conditional {
                if let Some(etag) = meta.etag.as_deref().filter(|e| !e.is_empty()) {
                    req = req.header(IF_NONE_MATCH, etag);
                }
                if let Some(lm) = meta.last_modified.as_deref().filter(|e| !e.is_empty()) {
                    req = req.header(IF_MODIFIED_SINCE, lm);
                }
            }
            let resp = match req.send().await {
                Ok(resp) => resp,
                Err(e) => {
                    drop(permit);
                    last_err = Some(if e.is_timeout() {
                        PyPiError::Timeout(self.timeout, url.to_string())
                    } else {
                        PyPiError::Network(e)
                    });
                    continue;
                }
            };
            let status = resp.status();
            if status == reqwest::StatusCode::NOT_MODIFIED {
                let etag = header_string(&resp, ETAG).or(meta.etag.clone());
                let lm = header_string(&resp, LAST_MODIFIED).or(meta.last_modified.clone());
                drop(permit);
                if let (Some(dir), Some(body)) = (&self.metadata_cache, cached_body.clone()) {
                    let _ = crate::cache::mark_metadata_fetched_in(
                        dir,
                        cache_key,
                        etag,
                        lm,
                        Some(url.to_string()),
                    );
                    return Ok(body);
                }
                // 304 without a cached body: retry unconditionally.
                use_conditional = false;
                meta = crate::cache::MetadataMeta::default();
                last_err = Some(PyPiError::Parse(
                    label.to_string(),
                    "HTTP 304 without a cached response".into(),
                ));
                continue;
            }
            if status == reqwest::StatusCode::NOT_FOUND {
                drop(permit);
                return Err(PyPiError::NotFound(url.to_string()));
            }
            if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
            {
                drop(permit);
                return Err(self.auth_error(url, status.as_u16()));
            }
            if status.is_success() {
                let etag = header_string(&resp, ETAG);
                let lm = header_string(&resp, LAST_MODIFIED);
                let text = match resp.text().await {
                    Ok(text) => text,
                    Err(e) => {
                        drop(permit);
                        last_err = Some(if e.is_timeout() {
                            PyPiError::Timeout(self.timeout, url.to_string())
                        } else {
                            PyPiError::Network(e)
                        });
                        continue;
                    }
                };
                drop(permit);
                if let Some(dir) = &self.metadata_cache {
                    let _ = crate::cache::write_metadata_in(dir, cache_key, &text);
                    let new_meta = crate::cache::MetadataMeta {
                        etag,
                        last_modified: lm,
                        url: Some(url.to_string()),
                        fetched_at: Some(crate::cache::now_unix()),
                    };
                    let _ = crate::cache::write_metadata_meta_in(dir, cache_key, &new_meta);
                }
                return Ok(text);
            }
            let code = status.as_u16();
            drop(permit);
            let err = PyPiError::Http {
                status: code,
                package: url.to_string(),
            };
            if retryable_status(status) {
                last_err = Some(err);
                continue;
            }
            return Err(err);
        }
        Err(last_err.unwrap_or_else(|| PyPiError::Timeout(self.timeout, url.to_string())))
    }

    /// Fetch all metadata for `name`. Tries the JSON API when available,
    /// falls back to parsing the simple index.
    pub async fn package_metadata(&self, name: &str) -> Result<PackageMetadata, PyPiError> {
        if let Some(api) = &self.json_api {
            match self.fetch_json(name, api).await {
                Ok(meta) => return Ok(meta),
                Err(PyPiError::NotFound(_)) => {}
                // Auth/index failures should surface directly rather than
                // being masked by a second failing request.
                Err(e @ PyPiError::Auth { .. }) => return Err(e),
                // Offline with no cached JSON response: fall back to a cached
                // simple-index response if one exists.
                Err(PyPiError::Offline(_)) => return self.fetch_simple(name).await,
                Err(e) => {
                    tracing::debug!(
                        "JSON API failed for {name}, falling back to simple index: {e}"
                    );
                }
            }
        }
        self.fetch_simple(name).await
    }

    /// `Requires-Dist` for a single release via `{api}/{name}/{version}/json`.
    /// Only available on pypi.org. A non-PyPI simple index exposes no
    /// dependency metadata at all; per the documented mirror behavior we
    /// return an explicit empty list (no transitive deps) rather than
    /// `Ok(None)` ("unknown").
    pub async fn version_requires_dist(
        &self,
        name: &str,
        version: &str,
    ) -> Result<Option<Vec<String>>, PyPiError> {
        let Some(api) = &self.json_api else {
            return Ok(Some(Vec::new()));
        };
        let norm = normalize_name(name);
        if norm.is_empty() {
            return Err(PyPiError::NotFound(name.to_string()));
        }
        let url = format!(
            "{api}/{}/{}/json",
            encode_path_segment(&norm),
            encode_path_segment(version)
        );
        let key = format!("{name}@{version}-{}", url_hash(&url));
        let text = self
            .fetch_cached_text(
                &key,
                &format!("dependency metadata for `{name}=={version}`"),
                &url,
                Some("application/json"),
            )
            .await?;
        let v: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| PyPiError::Parse(name.to_string(), e.to_string()))?;
        Ok(Some(extract_requires_dist(&v)))
    }

    async fn fetch_json(&self, name: &str, api: &str) -> Result<PackageMetadata, PyPiError> {
        let norm = normalize_name(name);
        if norm.is_empty() {
            return Err(PyPiError::NotFound(name.to_string()));
        }
        let url = format!("{api}/{}/json", encode_path_segment(&norm));
        let key = format!("{name}-{}", url_hash(&url));
        let text = self
            .fetch_cached_text(
                &key,
                &format!("package `{name}`"),
                &url,
                Some("application/json"),
            )
            .await?;
        let body: JsonResponse = serde_json::from_str(&text)
            .map_err(|e| PyPiError::Parse(name.to_string(), e.to_string()))?;
        Ok(json_response_to_metadata(body))
    }

    async fn fetch_simple(&self, name: &str) -> Result<PackageMetadata, PyPiError> {
        let norm = normalize_name(name);
        if norm.is_empty() {
            return Err(PyPiError::NotFound(name.to_string()));
        }
        let url = format!("{}/{}", self.index_url, encode_path_segment(&norm));
        let key = format!("simple-{norm}-{}", url_hash(&url));
        let html = self
            .fetch_cached_text(
                &key,
                &format!("package `{name}` from the simple index"),
                &url,
                Some("text/html"),
            )
            .await?;
        parse_simple_index(&html, &norm, &format!("{url}/"))
            .map_err(|e| PyPiError::Parse(name.to_string(), e))
    }

    /// Download a distribution file to `dest`, verifying sha256 when the
    /// index provided one. Streams to disk with a progress bar.
    /// Returns bytes written. Retries transient 5xx/network failures with
    /// exponential backoff.
    pub async fn download(
        &self,
        file: &DistFile,
        dest: &std::path::Path,
        label: &str,
        mp: Option<&indicatif::MultiProgress>,
    ) -> Result<u64, PyPiError> {
        if self.offline {
            return Err(PyPiError::Offline(format!(
                "distribution `{}`",
                file.filename
            )));
        }
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let expected_sha256 = file
            .sha256
            .as_deref()
            .map(str::trim)
            .filter(|s| is_sha256_hex(s))
            .map(str::to_ascii_lowercase);
        let attempts = self.retries.saturating_add(1);
        let mut last_err: Option<PyPiError> = None;
        for attempt in 0..attempts {
            if attempt > 0 {
                tokio::time::sleep(backoff_delay(self.retry_base, attempt - 1)).await;
            }
            let permit = self.acquire_permit(&file.url).await?;
            let resp = match self
                .apply_auth(self.http.get(&file.url).timeout(self.timeout), &file.url)
                .send()
                .await
            {
                Ok(resp) => resp,
                Err(e) => {
                    drop(permit);
                    last_err = Some(if e.is_timeout() {
                        PyPiError::Timeout(self.timeout, file.url.clone())
                    } else {
                        PyPiError::Network(e)
                    });
                    continue;
                }
            };
            let status = resp.status();
            if status == reqwest::StatusCode::NOT_FOUND {
                drop(permit);
                return Err(PyPiError::NotFound(file.url.clone()));
            }
            if status == reqwest::StatusCode::UNAUTHORIZED
                || status == reqwest::StatusCode::FORBIDDEN
            {
                drop(permit);
                return Err(self.auth_error(&file.url, status.as_u16()));
            }
            if !status.is_success() {
                drop(permit);
                let err = PyPiError::Http {
                    status: status.as_u16(),
                    package: file.url.clone(),
                };
                if retryable_status(status) {
                    last_err = Some(err);
                    continue;
                }
                return Err(err);
            }
            let mut resp = resp;
            let expected_len = resp.content_length();
            if expected_len.is_some_and(|len| len > MAX_DOWNLOAD_BYTES) {
                drop(permit);
                return Err(PyPiError::DownloadTooLarge {
                    filename: file.filename.clone(),
                    limit: MAX_DOWNLOAD_BYTES,
                });
            }
            let mut bar = DownloadBar::new(label, expected_len, mp);
            // Download to a unique sibling and atomically rename into place so
            // concurrent downloads never truncate each other's destination.
            let tmp = download_temp_path(dest);
            let mut out = match tokio::fs::File::create(&tmp).await {
                Ok(out) => out,
                Err(e) => {
                    drop(permit);
                    return Err(PyPiError::Io(e));
                }
            };
            let mut hasher = expected_sha256.as_ref().map(|_| {
                use sha2::Digest;
                sha2::Sha256::new()
            });
            let mut downloaded = 0u64;
            let mut transient: Option<PyPiError> = None;
            loop {
                match resp.chunk().await {
                    Ok(Some(chunk)) => {
                        if let Some(h) = hasher.as_mut() {
                            use sha2::Digest;
                            h.update(&chunk);
                        }
                        if let Err(e) = tokio::io::AsyncWriteExt::write_all(&mut out, &chunk).await
                        {
                            transient = Some(PyPiError::Io(e));
                            break;
                        }
                        downloaded = downloaded.saturating_add(chunk.len() as u64);
                        if downloaded > MAX_DOWNLOAD_BYTES {
                            transient = Some(PyPiError::DownloadTooLarge {
                                filename: file.filename.clone(),
                                limit: MAX_DOWNLOAD_BYTES,
                            });
                            break;
                        }
                        bar.set_position(downloaded);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        transient = Some(if e.is_timeout() {
                            PyPiError::Timeout(self.timeout, file.url.clone())
                        } else {
                            PyPiError::Network(e)
                        });
                        break;
                    }
                }
            }
            // Tokio's File `poll_write` returns once the write is handed to
            // the blocking pool; flush waits for the final write and surfaces
            // any deferred write error before we rename the temp file.
            if transient.is_none()
                && let Err(e) = tokio::io::AsyncWriteExt::flush(&mut out).await
            {
                transient = Some(PyPiError::Io(e));
            }
            drop(out);
            drop(permit);
            if let Some(err) = transient {
                bar.clear();
                let _ = tokio::fs::remove_file(&tmp).await;
                if matches!(err, PyPiError::DownloadTooLarge { .. }) {
                    return Err(err);
                }
                last_err = Some(err);
                continue;
            }
            bar.clear();
            if let Some(expected) = expected_len
                && downloaded != expected
            {
                let _ = tokio::fs::remove_file(&tmp).await;
                last_err = Some(PyPiError::Parse(
                    file.filename.clone(),
                    format!("incomplete download: expected {expected} bytes, got {downloaded}"),
                ));
                continue;
            }
            if let (Some(expected), Some(h)) = (&expected_sha256, hasher) {
                use sha2::Digest;
                let actual: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
                if actual != *expected {
                    let _ = tokio::fs::remove_file(&tmp).await;
                    return Err(PyPiError::Parse(
                        file.filename.clone(),
                        format!("sha256 mismatch: expected {expected}, got {actual}"),
                    ));
                }
            }
            if let Err(e) = crate::fsutil::replace_file(&tmp, dest) {
                let _ = tokio::fs::remove_file(&tmp).await;
                return Err(PyPiError::Io(e));
            }
            if !self.quiet {
                let line = format!("[{}] {label} ({downloaded} bytes)", crate::ui::ok("+"));
                match mp {
                    Some(m) => {
                        let _ = m.println(line);
                    }
                    None => println!("{line}"),
                }
            }
            return Ok(downloaded);
        }
        Err(last_err.unwrap_or_else(|| PyPiError::Timeout(self.timeout, file.url.clone())))
    }
}

fn url_hash(url: &str) -> String {
    use sha2::Digest;
    let mut hasher = sha2::Sha256::new();
    hasher.update(url.as_bytes());
    hasher
        .finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn download_temp_path(dest: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download");
    dest.with_file_name(format!(".{name}.{}.{nonce}.tmp", std::process::id()))
}

fn header_string(resp: &reqwest::Response, name: reqwest::header::HeaderName) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

fn retryable_status(status: reqwest::StatusCode) -> bool {
    status.is_server_error() || matches!(status.as_u16(), 408 | 429)
}

fn backoff_delay(base: Duration, retry_index: u32) -> Duration {
    let factor = 1u32.checked_shl(retry_index.min(10)).unwrap_or(1024);
    base.saturating_mul(factor)
}

fn env_u32(name: &str) -> Option<u32> {
    std::env::var(name).ok()?.trim().parse::<u32>().ok()
}

fn env_usize(name: &str) -> Option<usize> {
    std::env::var(name).ok()?.trim().parse::<usize>().ok()
}

fn env_secs(name: &str, default: Duration) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .map(Duration::from_secs_f64)
        .unwrap_or(default)
}

fn env_millis(name: &str, default: Duration) -> Duration {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_millis)
        .unwrap_or(default)
}

/// Progress bar for a single file download. Hidden when stderr isn't a
/// terminal (piped output, CI logs) or when attached to a `MultiProgress`.
///
/// The bar is attached to the `MultiProgress` before its message is set:
/// `ProgressBar::set_message` triggers a draw, and drawing a standalone bar
/// before `MultiProgress::add` leaves a duplicate row behind.
struct DownloadBar<'a> {
    pb: Option<indicatif::ProgressBar>,
    mp: Option<&'a indicatif::MultiProgress>,
}

impl<'a> DownloadBar<'a> {
    fn new(label: &str, total: Option<u64>, mp: Option<&'a indicatif::MultiProgress>) -> Self {
        use std::io::IsTerminal;
        let target = if mp.is_some() || !std::io::stderr().is_terminal() {
            indicatif::ProgressDrawTarget::hidden()
        } else {
            indicatif::ProgressDrawTarget::stderr()
        };
        let pb = indicatif::ProgressBar::with_draw_target(total, target);
        let pb = match mp {
            Some(m) => m.add(pb),
            None => pb,
        };
        let template = match total {
            Some(_) => {
                "{msg:<38}{bar:30.green/black.bright} {bytes}/{total_bytes} {bytes_per_sec} ETA {eta}"
            }
            None => "{msg:<38}{spinner:.green} {bytes} ({bytes_per_sec})",
        };
        pb.set_style(
            indicatif::ProgressStyle::with_template(template)
                .unwrap_or_else(|_| indicatif::ProgressStyle::default_bar())
                .progress_chars("--"),
        );
        pb.set_message(label.to_string());
        Self { pb: Some(pb), mp }
    }

    fn set_position(&self, pos: u64) {
        if let Some(pb) = &self.pb {
            pb.set_position(pos);
        }
    }

    /// Clear the bar and unlink it from its `MultiProgress` immediately so
    /// completed, failed, and retried downloads never leave stale rows.
    fn clear(&mut self) {
        let Some(pb) = self.pb.take() else {
            return;
        };
        pb.finish_and_clear();
        if let Some(mp) = self.mp {
            mp.remove(&pb);
        }
    }
}

impl Drop for DownloadBar<'_> {
    fn drop(&mut self) {
        self.clear();
    }
}

fn json_response_to_metadata(body: JsonResponse) -> PackageMetadata {
    let mut releases: BTreeMap<String, Vec<DistFile>> = BTreeMap::new();
    for (version, files) in body.releases {
        let dists = files
            .into_iter()
            .filter_map(|f| {
                Some(DistFile {
                    filename: f.filename?,
                    url: f.url?,
                    sha256: f.digests.and_then(|d| d.sha256).or(f.sha256_digest),
                    requires_python: f.requires_python,
                    packagetype: f.packagetype.unwrap_or_else(|| "sdist".into()),
                })
            })
            .collect();
        releases.insert(version, dists);
    }

    let latest = body.info.version.clone();
    let requires_dist = body.info.requires_dist.unwrap_or_default();
    let mut requires_dist_by_version = BTreeMap::new();
    if let Some(v) = latest {
        requires_dist_by_version.insert(v, requires_dist.clone());
    }

    PackageMetadata {
        name: body.info.name,
        releases,
        requires_dist,
        requires_dist_by_version,
    }
}

/// Pull `info.requires_dist` out of a PyPI JSON document.
fn extract_requires_dist(v: &serde_json::Value) -> Vec<String> {
    v.pointer("/info/requires_dist")
        .and_then(|d| d.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|d| d.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

impl MetadataSource for PyPiClient {
    async fn package_metadata(&self, name: &str) -> Result<PackageMetadata, PyPiError> {
        self.package_metadata(name).await
    }

    async fn version_requires_dist(
        &self,
        name: &str,
        version: &str,
    ) -> Result<Option<Vec<String>>, PyPiError> {
        self.version_requires_dist(name, version).await
    }
}

// ---------- JSON API response types ----------

#[derive(Debug, Deserialize)]
struct JsonResponse {
    info: JsonInfo,
    releases: BTreeMap<String, Vec<JsonFile>>,
}

#[derive(Debug, Deserialize)]
struct JsonInfo {
    name: String,
    version: Option<String>,
    #[serde(default)]
    requires_dist: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct JsonFile {
    filename: Option<String>,
    url: Option<String>,
    packagetype: Option<String>,
    #[serde(default)]
    requires_python: Option<String>,
    #[serde(default)]
    digests: Option<JsonDigests>,
    #[serde(rename = "sha256_digest", default)]
    sha256_digest: Option<String>,
}

#[derive(Debug, Deserialize)]
struct JsonDigests {
    sha256: Option<String>,
}

// ---------- Simple index (PEP 503 HTML) parsing ----------

/// Parse a PEP 503 simple-index page into (filename, url, requires_python).
/// Anchor tags look like:
///   <a href="../../packages/.../foo-1.0-py3-none-any.whl" data-requires-python="&gt;=3.8">foo-1.0-...</a>
fn parse_anchor_attrs(tag: &str) -> (Option<String>, Option<String>) {
    fn attr(tag: &str, name: &str) -> Option<String> {
        let needle = format!("{name}=");
        let mut from = 0;
        while let Some(rel) = tag[from..].find(&needle) {
            let start = from + rel;
            let before = tag[..start].chars().next_back();
            if before.is_some_and(|c| !c.is_whitespace()) {
                from = start + needle.len();
                continue;
            }
            let rest = &tag[start + needle.len()..];
            let quote = rest.chars().next()?;
            if quote != '"' && quote != '\'' {
                return None;
            }
            let value = &rest[quote.len_utf8()..];
            let end = value.find(quote)?;
            return Some(html_unescape(&value[..end]));
        }
        None
    }
    (attr(tag, "href"), attr(tag, "data-requires-python"))
}

/// Index of the '>' that closes a tag, ignoring '>' inside quoted
/// attribute values (single- or double-quoted).
fn find_tag_end(s: &str) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (i, c) in s.char_indices() {
        match (quote, c) {
            (None, '"') | (None, '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn html_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#x27;", "'")
        .replace("&#39;", "'")
}

/// Extract dist files from a simple-index HTML page.
/// URLs are resolved against the page URL `page_url`.
fn parse_simple_index(
    html: &str,
    page_url_name: &str,
    page_url: &str,
) -> Result<PackageMetadata, String> {
    let mut files = Vec::new();
    let mut rest = html;

    while let Some(pos) = rest.find("<a ") {
        rest = &rest[pos + 3..];
        // Find the tag-closing '>' while skipping '>' inside quoted
        // attribute values (e.g. data-requires-python="&gt;=3.8").
        let Some(end) = find_tag_end(rest) else { break };
        let tag = &rest[..end];
        rest = &rest[end..];
        let (href, requires_python) = parse_anchor_attrs(tag);
        let Some(href) = href else { continue };
        // Hrefs carry a `#sha256=...` fragment — split it off for the
        // extension check and reuse it as the digest.
        let (href_clean, fragment) = href.split_once('#').unwrap_or((&href, ""));
        // Skip fragment-only or non-dist links
        if !href_clean.ends_with(".whl")
            && !href_clean.ends_with(".tar.gz")
            && !href_clean.ends_with(".zip")
        {
            continue;
        }
        let sha256 = fragment.strip_prefix("sha256=").map(|s| s.to_string());
        files.push((href_clean.to_string(), requires_python, sha256));
    }

    if files.is_empty() {
        return Err(format!("no distribution files found for {page_url_name}"));
    }

    // Simple index doesn't expose versions in the filename reliably enough
    // for BTreeMap grouping here — group by filename prefix is wrong; instead
    // return all files under a synthetic "" version handled by caller? No:
    // filename contains name-version-...; split on first '-' after normalized
    // name is fragile. Keep flat list keyed by parsed version when possible.
    let mut releases: BTreeMap<String, Vec<DistFile>> = BTreeMap::new();
    for (href, requires_python, sha256) in files {
        let filename = href.rsplit('/').next().unwrap_or(&href).to_string();
        // Best-effort version extraction: name-ver-rest; version is the
        // first component after the normalized project name prefix.
        let version = extract_version(&filename, page_url_name).unwrap_or_default();
        let url = resolve_url(&href, page_url);
        releases.entry(version).or_default().push(DistFile {
            filename,
            url,
            sha256,
            requires_python,
            packagetype: if href.ends_with(".whl") {
                "bdist_wheel".into()
            } else {
                "sdist".into()
            },
        });
    }

    Ok(PackageMetadata {
        name: page_url_name.to_string(),
        releases,
        requires_dist: Vec::new(),
        requires_dist_by_version: BTreeMap::new(),
    })
}

fn extract_version(filename: &str, name: &str) -> Option<String> {
    // filename: {name}-{version}-...  where name may contain '-' runs
    let norm = normalize_name(name);
    let stem = filename
        .strip_suffix(".whl")
        .or_else(|| filename.strip_suffix(".tar.gz"))
        .or_else(|| filename.strip_suffix(".zip"))?;
    // Wheel/sdist filenames may use the escaped form (underscores) of the
    // project name, so try dash- and underscore-normalized prefixes.
    let underscore_form = norm.replace('-', "_");
    let rest = stem
        .strip_prefix(&norm)
        .or_else(|| stem.strip_prefix(&underscore_form))
        .or_else(|| stem.strip_prefix(name))?
        .strip_prefix('-')?;
    // version ends at next '-' that is followed by build/tag parts;
    // versions themselves may contain '-' rarely — take up to last '-' group
    // heuristic: version is everything up to the final two '-' segments for
    // wheels (pyver-abi-plat) or first '-' for sdists.
    if filename.ends_with(".whl") {
        // Wheel filenames end with {pyver}-{abi}-{plat} — three segments,
        // optionally preceded by a build tag. The version itself is the
        // first segment (normalized versions never contain '-').
        let parts: Vec<&str> = rest.split('-').collect();
        if parts.len() >= 4 {
            return Some(parts[0].to_string());
        }
        None
    } else {
        rest.split('-').next().map(|s| s.to_string())
    }
}

/// Percent-encode a single URL path segment so package/version strings
/// cannot inject extra path components.
fn encode_path_segment(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn resolve_url(href: &str, page_url: &str) -> String {
    if href.starts_with("http://") || href.starts_with("https://") {
        return href.to_string();
    }
    // PyPI's simple index deliberately emits links relative to its file host.
    if page_url.starts_with("https://pypi.org/simple")
        || page_url.starts_with("https://test.pypi.org/simple")
    {
        let host = if page_url.starts_with("https://test.pypi.org/simple") {
            "https://test-files.pythonhosted.org"
        } else {
            "https://files.pythonhosted.org"
        };
        let trimmed = href.trim_start_matches("../");
        return format!("{host}/{trimmed}");
    }
    // Other indexes: resolve relative hrefs against the index page itself,
    // so mirrors with relative artifact links work correctly.
    reqwest::Url::parse(page_url)
        .ok()
        .and_then(|base| base.join(href).ok())
        .map(|url| url.to_string())
        .unwrap_or_else(|| href.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    #[test]
    fn normalize_names() {
        assert_eq!(normalize_name("Requests"), "requests");
        assert_eq!(normalize_name("typing_extensions"), "typing-extensions");
        assert_eq!(normalize_name("zope.interface"), "zope-interface");
        assert_eq!(normalize_name("a--b__c"), "a-b-c");
    }

    #[test]
    fn parses_json_fixture() {
        let json = r#"{
            "info": {"name": "demo", "version": "1.0", "requires_dist": ["dep>=1"]},
            "releases": {
                "1.0": [
                    {"filename": "demo-1.0-py3-none-any.whl",
                     "url": "https://files.pythonhosted.org/x/demo-1.0-py3-none-any.whl",
                     "packagetype": "bdist_wheel",
                     "requires_python": ">=3.8",
                     "digests": {"sha256": "abc123"}},
                    {"filename": "demo-1.0.tar.gz",
                     "url": "https://files.pythonhosted.org/x/demo-1.0.tar.gz",
                     "packagetype": "sdist"}
                ]
            }
        }"#;
        let resp: JsonResponse = serde_json::from_str(json).unwrap();
        assert_eq!(resp.info.name, "demo");
        assert_eq!(resp.info.requires_dist.unwrap(), ["dep>=1"]);
        assert_eq!(resp.releases["1.0"].len(), 2);
        assert_eq!(
            resp.releases["1.0"][0]
                .digests
                .as_ref()
                .and_then(|d| d.sha256.as_deref()),
            Some("abc123")
        );
    }

    #[test]
    fn parses_simple_index_html() {
        let html = r#"<!DOCTYPE html><html><body>
<a href="../../packages/de/mo/demo-1.0-py3-none-any.whl" data-requires-python="&gt;=3.8">demo-1.0-py3-none-any.whl</a><br/>
<a href="../../packages/de/mo/demo-1.0.tar.gz">demo-1.0.tar.gz</a><br/>
<a href="https://example.com/not-a-dist">skipme</a>
</body></html>"#;
        let meta = parse_simple_index(html, "demo", "https://pypi.org/simple/demo/").unwrap();
        let files: Vec<&DistFile> = meta.releases.values().flatten().collect();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].requires_python.as_deref(), Some(">=3.8"));
        assert_eq!(files[0].packagetype, "bdist_wheel");
        assert!(files[0].url.starts_with("https://files.pythonhosted.org/"));
    }

    #[test]
    fn parses_simple_index_single_quoted_attributes() {
        let html = r#"<a data-requires-python='&gt;=3.9' href='../../packages/demo-1.0-py3-none-any.whl'>demo</a>"#;
        let meta = parse_simple_index(html, "demo", "https://pypi.org/simple/demo/").unwrap();
        let file = meta.releases.values().flatten().next().unwrap();
        assert_eq!(file.requires_python.as_deref(), Some(">=3.9"));
        assert!(file.filename.ends_with("demo-1.0-py3-none-any.whl"));
    }

    #[test]
    fn simple_index_relative_links_resolve_against_mirror() {
        let html = r#"<a href="../../packages/demo-1.0-py3-none-any.whl">demo</a>"#;
        let meta = parse_simple_index(html, "demo", "https://mirror.example/simple/demo/").unwrap();
        let file = &meta.releases.values().flatten().next().unwrap().url;
        assert_eq!(
            file,
            "https://mirror.example/packages/demo-1.0-py3-none-any.whl"
        );
    }

    #[test]
    fn simple_index_empty_is_error() {
        assert!(
            parse_simple_index(
                "<html></html>",
                "nothing",
                "https://pypi.org/simple/nothing/"
            )
            .is_err()
        );
    }

    #[test]
    fn extract_versions() {
        assert_eq!(
            extract_version("demo-1.0-py3-none-any.whl", "demo").as_deref(),
            Some("1.0")
        );
        assert_eq!(
            extract_version("demo-1.0.tar.gz", "demo").as_deref(),
            Some("1.0")
        );
        assert_eq!(
            extract_version(
                "typing_extensions-4.12.2-py3-none-any.whl",
                "typing_extensions"
            )
            .as_deref(),
            Some("4.12.2")
        );
        assert_eq!(
            extract_version("demo-1.0-1-py3-none-any.whl", "demo").as_deref(),
            Some("1.0")
        );
    }

    #[test]
    fn client_defaults_to_pypi() {
        let client = PyPiClient::new(None).unwrap();
        assert_eq!(client.index_url, "https://pypi.org/simple");
        assert!(client.json_api.is_some());
    }

    #[test]
    fn client_mirror_has_no_json_api() {
        let client = PyPiClient::new(Some("https://mirror.example/simple".into())).unwrap();
        assert!(client.json_api.is_none());
    }

    #[test]
    fn invalid_index_urls_have_actionable_errors() {
        for bad in ["not a url", "ftp://example.com/simple", "http://"] {
            let err = match PyPiClient::new(Some(bad.into())) {
                Ok(_) => panic!("expected invalid index error for {bad}"),
                Err(err) => err,
            };
            assert!(
                matches!(err, PyPiError::InvalidIndex { .. }),
                "{bad}: {err:?}"
            );
            let msg = err.to_string();
            assert!(msg.contains("PYPI_INDEX_URL"), "{msg}");
        }
    }

    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    #[derive(Debug)]
    struct CaptureTerm {
        out: Arc<Mutex<Vec<u8>>>,
    }

    impl indicatif::TermLike for CaptureTerm {
        fn width(&self) -> u16 {
            80
        }
        fn move_cursor_up(&self, _n: usize) -> std::io::Result<()> {
            Ok(())
        }
        fn move_cursor_down(&self, _n: usize) -> std::io::Result<()> {
            Ok(())
        }
        fn move_cursor_right(&self, _n: usize) -> std::io::Result<()> {
            Ok(())
        }
        fn move_cursor_left(&self, _n: usize) -> std::io::Result<()> {
            Ok(())
        }
        fn write_line(&self, s: &str) -> std::io::Result<()> {
            let mut out = self.out.lock().unwrap();
            out.extend_from_slice(s.as_bytes());
            out.push(b'\n');
            Ok(())
        }
        fn write_str(&self, s: &str) -> std::io::Result<()> {
            self.out.lock().unwrap().extend_from_slice(s.as_bytes());
            Ok(())
        }
        fn clear_line(&self) -> std::io::Result<()> {
            Ok(())
        }
        fn flush(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn download_bar_joins_multiprogress_before_drawing() {
        let out = Arc::new(Mutex::new(Vec::new()));
        let mp = indicatif::MultiProgress::with_draw_target(
            indicatif::ProgressDrawTarget::term_like(Box::new(CaptureTerm { out: out.clone() })),
        );
        let mut bar = DownloadBar::new("demo", Some(10), Some(&mp));
        bar.set_position(4);
        let rendered = String::from_utf8_lossy(&out.lock().unwrap()).into_owned();
        assert!(
            rendered.contains("demo"),
            "bar did not render through MultiProgress: {rendered:?}"
        );
        bar.clear();
        mp.println("done line").unwrap();
        let after = String::from_utf8_lossy(&out.lock().unwrap()).into_owned();
        assert!(after.contains("done line"), "{after:?}");
    }

    struct TestRequest {
        path: String,
        headers: Vec<(String, String)>,
    }

    impl TestRequest {
        fn header(&self, name: &str) -> Option<&str> {
            self.headers
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.as_str())
        }
    }

    struct TestResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: String,
        delay: Duration,
    }

    impl TestResponse {
        fn ok(body: impl Into<String>) -> Self {
            Self {
                status: 200,
                headers: Vec::new(),
                body: body.into(),
                delay: Duration::ZERO,
            }
        }
        fn status(status: u16) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: String::new(),
                delay: Duration::ZERO,
            }
        }
        fn header(mut self, k: &str, v: &str) -> Self {
            self.headers.push((k.to_string(), v.to_string()));
            self
        }
        fn delay(mut self, delay: Duration) -> Self {
            self.delay = delay;
            self
        }
    }

    async fn start_server<F>(
        handler: F,
    ) -> (
        String,
        Arc<Mutex<Vec<TestRequest>>>,
        Arc<AtomicUsize>,
        tokio::task::JoinHandle<()>,
    )
    where
        F: Fn(&TestRequest) -> TestResponse + Send + Sync + 'static,
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let max_active = Arc::new(AtomicUsize::new(0));
        let in_flight = Arc::new(AtomicUsize::new(0));
        let handler = Arc::new(handler);
        let task = tokio::spawn({
            let log = log.clone();
            let max_active = max_active.clone();
            let in_flight = in_flight.clone();
            async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let log = log.clone();
                    let max_active = max_active.clone();
                    let in_flight = in_flight.clone();
                    let handler = handler.clone();
                    tokio::spawn(async move {
                        let mut data = Vec::new();
                        let mut buf = [0u8; 4096];
                        loop {
                            match stream.read(&mut buf).await {
                                Ok(0) => return,
                                Ok(n) => {
                                    data.extend_from_slice(&buf[..n]);
                                    if data.windows(4).any(|w| w == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                                Err(_) => return,
                            }
                        }
                        let text = String::from_utf8_lossy(&data);
                        let mut lines = text.split("\r\n");
                        let path = lines
                            .next()
                            .and_then(|l| l.split_whitespace().nth(1))
                            .unwrap_or("/")
                            .to_string();
                        let mut headers = Vec::new();
                        for line in lines {
                            if line.is_empty() {
                                break;
                            }
                            if let Some((k, v)) = line.split_once(':') {
                                headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
                            }
                        }
                        let req = TestRequest { path, headers };
                        let resp = handler(&req);
                        let cur = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                        max_active.fetch_max(cur, Ordering::SeqCst);
                        if !resp.delay.is_zero() {
                            tokio::time::sleep(resp.delay).await;
                        }
                        in_flight.fetch_sub(1, Ordering::SeqCst);
                        log.lock().unwrap().push(req);
                        let reason = match resp.status {
                            200 => "OK",
                            304 => "Not Modified",
                            404 => "Not Found",
                            500 => "Internal Server Error",
                            _ => "Status",
                        };
                        let declared_len = resp
                            .headers
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                            .and_then(|(_, v)| v.parse::<usize>().ok())
                            .unwrap_or(resp.body.len());
                        let mut out = format!(
                            "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                            resp.status, reason, declared_len
                        );
                        for (k, v) in resp.headers {
                            if k.eq_ignore_ascii_case("content-length") {
                                continue;
                            }
                            out.push_str(&format!("{k}: {v}\r\n"));
                        }
                        out.push_str("\r\n");
                        let _ = stream.write_all(out.as_bytes()).await;
                        let _ = stream.write_all(resp.body.as_bytes()).await;
                    });
                }
            }
        });
        (format!("http://{addr}"), log, max_active, task)
    }

    const DEMO_HTML: &str = r#"<a href="demo-1.0-py3-none-any.whl">demo</a>"#;

    #[tokio::test]
    async fn retries_transient_5xx_with_backoff() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_h = attempts.clone();
        let (base, log, _max, _task) = start_server(move |_req| {
            let n = attempts_h.fetch_add(1, Ordering::SeqCst);
            if n < 2 {
                TestResponse::status(500)
            } else {
                TestResponse::ok(DEMO_HTML)
            }
        })
        .await;
        let client = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_retries(2, Duration::from_millis(1))
            .with_timeout(Duration::from_secs(2));
        let meta = client.package_metadata("demo").await.unwrap();
        assert!(meta.releases.contains_key("1.0"));
        assert_eq!(attempts.load(Ordering::SeqCst), 3);
        assert_eq!(log.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn does_not_retry_404() {
        let attempts = Arc::new(AtomicUsize::new(0));
        let attempts_h = attempts.clone();
        let (base, _log, _max, _task) = start_server(move |_req| {
            attempts_h.fetch_add(1, Ordering::SeqCst);
            TestResponse::status(404)
        })
        .await;
        let client = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_retries(3, Duration::from_millis(1));
        let err = client.package_metadata("missing").await.unwrap_err();
        assert!(matches!(err, PyPiError::NotFound(_)));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn conditional_cache_uses_etag_and_last_modified() {
        let cache = tempfile::tempdir().unwrap();
        let (base, log, _max, _task) = start_server(|req| {
            if req.header("if-none-match") == Some("\"v1\"")
                && req.header("if-modified-since").is_some()
            {
                TestResponse::status(304)
            } else {
                TestResponse::ok(DEMO_HTML)
                    .header("ETag", "\"v1\"")
                    .header("Last-Modified", "Wed, 21 Oct 2015 07:28:00 GMT")
            }
        })
        .await;
        let client = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_metadata_cache(cache.path().to_path_buf())
            .with_metadata_ttl(Duration::ZERO)
            .with_retries(0, Duration::from_millis(1));
        let first = client.package_metadata("demo").await.unwrap();
        let second = client.package_metadata("demo").await.unwrap();
        assert!(first.releases.contains_key("1.0"));
        assert!(second.releases.contains_key("1.0"));
        let requests = log.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[1].header("if-none-match"), Some("\"v1\""));
        assert_eq!(
            requests[1].header("if-modified-since"),
            Some("Wed, 21 Oct 2015 07:28:00 GMT")
        );
    }

    #[tokio::test]
    async fn offline_uses_cached_metadata_and_fails_fast_when_missing() {
        let cache = tempfile::tempdir().unwrap();
        let (base, log, _max, _task) = start_server(|_req| TestResponse::ok(DEMO_HTML)).await;
        let online = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_metadata_cache(cache.path().to_path_buf())
            .with_retries(0, Duration::from_millis(1));
        online.package_metadata("demo").await.unwrap();
        assert_eq!(log.lock().unwrap().len(), 1);

        let offline = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_metadata_cache(cache.path().to_path_buf())
            .with_metadata_ttl(Duration::ZERO)
            .with_offline(true);
        let meta = offline.package_metadata("demo").await.unwrap();
        assert!(meta.releases.contains_key("1.0"));
        let err = offline.package_metadata("not-cached").await.unwrap_err();
        assert!(matches!(err, PyPiError::Offline(_)));
        assert!(err.to_string().contains("PYSPACE_OFFLINE=1"));
        // No network request was made by the offline client.
        assert_eq!(log.lock().unwrap().len(), 1);

        let dist = DistFile {
            filename: "demo-1.0-py3-none-any.whl".into(),
            url: format!("{base}/files/demo-1.0-py3-none-any.whl"),
            sha256: None,
            requires_python: None,
            packagetype: "bdist_wheel".into(),
        };
        let dest = cache.path().join("wheel.whl");
        let err = offline
            .download(&dist, &dest, "demo", None)
            .await
            .unwrap_err();
        assert!(matches!(err, PyPiError::Offline(_)));
        assert!(!dest.exists());
        assert_eq!(log.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn bounded_concurrency_limits_in_flight_requests() {
        let (base, _log, max_active, _task) = start_server(|req| {
            let name = req.path.rsplit('/').next().unwrap_or("demo").to_string();
            TestResponse::ok(format!(
                r#"<a href="{name}-1.0-py3-none-any.whl">{name}</a>"#
            ))
            .delay(Duration::from_millis(40))
        })
        .await;
        let client = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_max_concurrency(2)
            .with_retries(0, Duration::from_millis(1))
            .with_timeout(Duration::from_secs(5));
        let names: Vec<String> = (0..6).map(|i| format!("pkg{i}")).collect();
        let results: Vec<_> = futures_util::stream::iter(names)
            .map(|name| {
                let client = &client;
                async move { client.package_metadata(&name).await }
            })
            .buffer_unordered(6)
            .collect()
            .await;
        assert!(results.iter().all(|r| r.is_ok()), "{results:?}");
        let peak = max_active.load(Ordering::SeqCst);
        assert!(peak <= 2, "peak concurrency {peak} exceeded bound");
        assert_eq!(peak, 2, "expected concurrent fetches, peak was {peak}");
    }

    #[tokio::test]
    async fn sends_index_scoped_credentials_and_reports_auth_failure() {
        let (base, log, _max, _task) = start_server(|req| {
            if req.header("authorization") == Some("Basic YWxpY2U6c2VjcmV0") {
                TestResponse::ok(DEMO_HTML)
            } else {
                TestResponse::status(401)
            }
        })
        .await;
        let store = CredentialStore::from_text(&format!(
            "[[index]]\nurl = \"{base}/simple\"\nusername = \"alice\"\npassword = \"secret\"\n"
        ))
        .unwrap();
        let client = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_credentials(store)
            .with_retries(0, Duration::from_millis(1));
        let meta = client.package_metadata("demo").await.unwrap();
        assert!(meta.releases.contains_key("1.0"));
        assert_eq!(
            log.lock().unwrap()[0].header("authorization"),
            Some("Basic YWxpY2U6c2VjcmV0")
        );
        // Global fallback credentials are not attached to other origins.
        assert!(
            client
                .credentials_for("https://files.pythonhosted.org/x.whl")
                .is_none()
        );

        // Without credentials a 401 is clear, actionable, and not retried.
        let before = log.lock().unwrap().len();
        let anon = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_credentials(CredentialStore::from_text("").unwrap())
            .with_retries(3, Duration::from_millis(1));
        let err = anon.package_metadata("demo").await.unwrap_err();
        assert!(
            matches!(err, PyPiError::Auth { status: 401, .. }),
            "{err:?}"
        );
        let msg = err.to_string();
        assert!(msg.contains("credentials.toml"), "{msg}");
        assert!(msg.contains("PYPI_TOKEN"), "{msg}");
        assert_eq!(log.lock().unwrap().len(), before + 1);
    }

    #[tokio::test]
    async fn timeout_is_reported() {
        let (base, _log, _max, _task) =
            start_server(|_req| TestResponse::ok(DEMO_HTML).delay(Duration::from_millis(300)))
                .await;
        let client = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_retries(0, Duration::from_millis(1))
            .with_timeout(Duration::from_millis(40));
        let err = client.package_metadata("demo").await.unwrap_err();
        assert!(matches!(err, PyPiError::Timeout(..)), "{err:?}");
    }

    #[tokio::test]
    async fn download_rejects_oversized_content_length() {
        let (base, _log, _max, _task) = start_server(|_req| {
            TestResponse::ok("x").header(
                "Content-Length",
                &(MAX_DOWNLOAD_BYTES.saturating_add(1)).to_string(),
            )
        })
        .await;
        let client = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_credentials(CredentialStore::default())
            .with_retries(0, Duration::from_millis(1));
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("huge-1.0-py3-none-any.whl");
        let file = DistFile {
            filename: "huge-1.0-py3-none-any.whl".into(),
            url: format!("{base}/files/huge-1.0-py3-none-any.whl"),
            sha256: None,
            requires_python: None,
            packagetype: "bdist_wheel".into(),
        };
        let err = client
            .download(&file, &dest, "huge", None)
            .await
            .unwrap_err();
        assert!(matches!(err, PyPiError::DownloadTooLarge { .. }), "{err:?}");
        assert!(!dest.exists());
    }

    #[tokio::test]
    async fn download_normalizes_sha256_and_leaves_no_temp_files() {
        let body = "wheel-bytes";
        let (base, _log, _max, _task) = start_server(move |_req| TestResponse::ok(body)).await;
        let client = PyPiClient::new(Some(format!("{base}/simple")))
            .unwrap()
            .with_credentials(CredentialStore::default())
            .with_retries(0, Duration::from_millis(1));
        let mut hasher = sha2::Sha256::new();
        use sha2::Digest;
        hasher.update(body.as_bytes());
        let hash: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("demo-1.0-py3-none-any.whl");
        let file = DistFile {
            filename: "demo-1.0-py3-none-any.whl".into(),
            url: format!("{base}/files/demo-1.0-py3-none-any.whl"),
            sha256: Some(format!("  {}  ", hash.to_ascii_uppercase())),
            requires_python: None,
            packagetype: "bdist_wheel".into(),
        };
        let n = client.download(&file, &dest, "demo", None).await.unwrap();
        assert_eq!(n, body.len() as u64);
        assert_eq!(std::fs::read(&dest).unwrap(), body.as_bytes());

        // Non-hex digests are ignored rather than causing a false mismatch.
        let dest2 = dir.path().join("demo2-1.0-py3-none-any.whl");
        let file2 = DistFile {
            filename: "demo2-1.0-py3-none-any.whl".into(),
            url: format!("{base}/files/demo2-1.0-py3-none-any.whl"),
            sha256: Some("not-a-sha256".into()),
            requires_python: None,
            packagetype: "bdist_wheel".into(),
        };
        client
            .download(&file2, &dest2, "demo2", None)
            .await
            .unwrap();
        assert_eq!(std::fs::read(&dest2).unwrap(), body.as_bytes());

        let leftovers: Vec<String> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[tokio::test]
    async fn metadata_cache_is_scoped_by_index_url() {
        let cache = tempfile::tempdir().unwrap();
        let (base_a, _la, _ma, _ta) = start_server(|_req| {
            TestResponse::ok(r#"<a href="demo-1.0-py3-none-any.whl">demo</a>"#)
        })
        .await;
        let (base_b, _lb, _mb, _tb) = start_server(|_req| {
            TestResponse::ok(r#"<a href="demo-2.0-py3-none-any.whl">demo</a>"#)
        })
        .await;

        let client_a = PyPiClient::new(Some(format!("{base_a}/simple")))
            .unwrap()
            .with_credentials(CredentialStore::default())
            .with_metadata_cache(cache.path().to_path_buf())
            .with_retries(0, Duration::from_millis(1));
        let meta_a = client_a.package_metadata("demo").await.unwrap();
        assert!(meta_a.releases.contains_key("1.0"));

        // A different index must not reuse index A's cached metadata offline.
        let offline_b = PyPiClient::new(Some(format!("{base_b}/simple")))
            .unwrap()
            .with_credentials(CredentialStore::default())
            .with_metadata_cache(cache.path().to_path_buf())
            .with_offline(true);
        let err = offline_b.package_metadata("demo").await.unwrap_err();
        assert!(matches!(err, PyPiError::Offline(_)), "{err:?}");

        let client_b = PyPiClient::new(Some(format!("{base_b}/simple")))
            .unwrap()
            .with_credentials(CredentialStore::default())
            .with_metadata_cache(cache.path().to_path_buf())
            .with_retries(0, Duration::from_millis(1));
        let meta_b = client_b.package_metadata("demo").await.unwrap();
        assert!(meta_b.releases.contains_key("2.0"));
        assert!(!meta_b.releases.contains_key("1.0"));
    }

    /// Live test against real PyPI. Run manually:
    /// `cargo test pypi_live -- --ignored`
    #[tokio::test]
    #[ignore]
    async fn pypi_live() {
        let client = PyPiClient::new(None).unwrap();
        let meta = client.package_metadata("certifi").await.unwrap();
        assert!(meta.releases.contains_key("2024.12.14") || !meta.releases.is_empty());
        assert!(!meta.releases.is_empty());
    }
}
