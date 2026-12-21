use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use thiserror::Error;

const DEFAULT_INDEX: &str = "https://pypi.org/simple";
const PYPI_JSON_API: &str = "https://pypi.org/pypi";
const USER_AGENT: &str = concat!("pyspace/", env!("CARGO_PKG_VERSION"));

#[derive(Debug, Error)]
pub enum PyPiError {
    #[error("network error: {0}")]
    Network(#[from] reqwest::Error),
    #[error("package `{0}` not found on index")]
    NotFound(String),
    #[error("index returned HTTP {status} for `{package}`")]
    Http { status: u16, package: String },
    #[error("failed to parse index response for `{0}`: {1}")]
    Parse(String, String),
    #[error("request timed out after {0:?} fetching `{1}`")]
    Timeout(Duration, String),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
}

/// A downloadable distribution file (wheel or sdist).
#[derive(Debug, Clone)]
pub struct DistFile {
    pub filename: String,
    // Consumed by the installer (prompt 07).
    #[allow(dead_code)]
    pub url: String,
    #[allow(dead_code)]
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
    metadata_cache: Option<std::path::PathBuf>,
}

impl PyPiClient {
    /// Build a client. `index_url` defaults to PyPI; `PYPI_INDEX_URL` env var
    /// overrides when no explicit value is given.
    pub fn new(index_url: Option<String>) -> Result<Self, PyPiError> {
        let index_url = index_url
            .or_else(|| std::env::var("PYPI_INDEX_URL").ok())
            .unwrap_or_else(|| DEFAULT_INDEX.to_string());
        let index_url = index_url.trim_end_matches('/').to_string();

        let json_api = if index_url == DEFAULT_INDEX {
            Some(PYPI_JSON_API.to_string())
        } else {
            None
        };

        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(Duration::from_secs(30))
            .build()?;

        Ok(Self {
            http,
            index_url,
            json_api,
            metadata_cache: None,
        })
    }

    /// Enable disk caching of JSON API responses in `dir`.
    pub fn with_metadata_cache(mut self, dir: std::path::PathBuf) -> Self {
        self.metadata_cache = Some(dir);
        self
    }

    /// GET with up to 3 attempts on 5xx/timeouts, linear backoff.
    async fn get(&self, url: &str) -> Result<reqwest::Response, PyPiError> {
        let mut last_err = None;
        for attempt in 0..3 {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(200 * attempt as u64)).await;
            }
            match self.http.get(url).send().await {
                Ok(resp) if resp.status().is_success() => return Ok(resp),
                Ok(resp) if resp.status().as_u16() == 404 => {
                    return Err(PyPiError::NotFound(url.to_string()));
                }
                Ok(resp) if resp.status().is_server_error() => {
                    last_err = Some(PyPiError::Http {
                        status: resp.status().as_u16(),
                        package: url.to_string(),
                    });
                }
                Ok(resp) => {
                    return Err(PyPiError::Http {
                        status: resp.status().as_u16(),
                        package: url.to_string(),
                    });
                }
                Err(e) if e.is_timeout() => {
                    last_err = Some(PyPiError::Timeout(Duration::from_secs(30), url.to_string()));
                }
                Err(e) => return Err(PyPiError::Network(e)),
            }
        }
        // Every non-returning path above sets `last_err`, so it is always
        // populated if the loop exhausts its attempts.
        Err(last_err.expect("retry loop invariant: last_err is set"))
    }

    /// Fetch all metadata for `name`. Tries the JSON API when available,
    /// falls back to parsing the simple index.
    pub async fn package_metadata(&self, name: &str) -> Result<PackageMetadata, PyPiError> {
        if let Some(api) = &self.json_api {
            match self.fetch_json(name, api).await {
                Ok(meta) => return Ok(meta),
                Err(PyPiError::NotFound(_)) => {}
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
    /// Only available on pypi.org; returns `None` for other indexes.
    pub async fn version_requires_dist(
        &self,
        name: &str,
        version: &str,
    ) -> Result<Option<Vec<String>>, PyPiError> {
        let Some(api) = &self.json_api else {
            return Ok(None);
        };
        let norm = normalize_name(name);
        if norm.is_empty() {
            return Err(PyPiError::NotFound(name.to_string()));
        }
        let key = format!("{name}@{version}");
        if let Some(dir) = &self.metadata_cache
            && crate::cache::metadata_fresh_in(dir, &key)
            && let Ok(Some(text)) = crate::cache::read_metadata_in(dir, &key)
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
        {
            return Ok(Some(extract_requires_dist(&v)));
        }
        let url = format!(
            "{api}/{}/{}/json",
            encode_path_segment(&norm),
            encode_path_segment(version)
        );
        let resp = self.get(&url).await?;
        let text = resp.text().await?;
        if let Some(dir) = &self.metadata_cache {
            let _ = crate::cache::write_metadata_in(dir, &key, &text);
        }
        let v: serde_json::Value = serde_json::from_str(&text)
            .map_err(|e| PyPiError::Parse(name.to_string(), e.to_string()))?;
        Ok(Some(extract_requires_dist(&v)))
    }

    async fn fetch_json(&self, name: &str, api: &str) -> Result<PackageMetadata, PyPiError> {
        // Serve fresh cached metadata without hitting the network.
        if let Some(dir) = &self.metadata_cache
            && crate::cache::metadata_fresh_in(dir, name)
            && let Ok(Some(text)) = crate::cache::read_metadata_in(dir, name)
            && let Ok(resp) = serde_json::from_str::<JsonResponse>(&text)
        {
            return Ok(json_response_to_metadata(resp));
        }

        let norm = normalize_name(name);
        if norm.is_empty() {
            return Err(PyPiError::NotFound(name.to_string()));
        }
        let url = format!("{api}/{}/json", encode_path_segment(&norm));
        let resp = self.get(&url).await?;
        let text = resp.text().await?;
        if let Some(dir) = &self.metadata_cache {
            let _ = crate::cache::write_metadata_in(dir, name, &text);
        }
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
        let resp = self.get(&url).await?;
        let html = resp.text().await?;
        parse_simple_index(&html, &norm, &format!("{url}/"))
            .map_err(|e| PyPiError::Parse(name.to_string(), e))
    }
    /// Download a distribution file to `dest`, verifying sha256 when the
    /// index provided one. Streams to disk with a progress bar.
    /// Returns bytes written.
    pub async fn download(
        &self,
        file: &DistFile,
        dest: &std::path::Path,
        label: &str,
        mp: Option<&indicatif::MultiProgress>,
    ) -> Result<u64, PyPiError> {
        let mut resp = self.get(&file.url).await?;
        let pb = download_bar(label, resp.content_length(), mp);

        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let mut out = tokio::fs::File::create(dest).await?;
        let mut hasher = file.sha256.is_some().then(|| {
            use sha2::Digest;
            sha2::Sha256::new()
        });
        let mut downloaded = 0u64;

        let streamed: Result<(), PyPiError> = async {
            while let Some(chunk) = resp.chunk().await? {
                if let Some(h) = hasher.as_mut() {
                    use sha2::Digest;
                    h.update(&chunk);
                }
                tokio::io::AsyncWriteExt::write_all(&mut out, &chunk).await?;
                downloaded += chunk.len() as u64;
                pb.set_position(downloaded);
            }
            Ok(())
        }
        .await;
        if let Err(e) = streamed {
            drop(out);
            pb.finish_and_clear();
            let _ = tokio::fs::remove_file(dest).await;
            return Err(e);
        }
        drop(out);
        pb.finish_and_clear();

        if let (Some(expected), Some(h)) = (&file.sha256, hasher) {
            use sha2::Digest;
            let actual: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
            if actual != *expected {
                let _ = tokio::fs::remove_file(dest).await;
                return Err(PyPiError::Parse(
                    file.filename.clone(),
                    format!("sha256 mismatch: expected {expected}, got {actual}"),
                ));
            }
        }
        println!("[{}] {label} ({downloaded} bytes)", crate::ui::ok("+"));
        Ok(downloaded)
    }
}

/// Progress bar for a single file download. Hidden when stderr isn't a
/// terminal (piped output, CI logs).
fn download_bar(
    label: &str,
    total: Option<u64>,
    mp: Option<&indicatif::MultiProgress>,
) -> indicatif::ProgressBar {
    use std::io::IsTerminal;
    let (pb, template) = match total {
        Some(n) => (
            indicatif::ProgressBar::new(n),
            "{msg:<38}{bar:30.green/black.bright} {bytes}/{total_bytes} {bytes_per_sec} ETA {eta}",
        ),
        None => (
            indicatif::ProgressBar::new_spinner(),
            "{msg:<38}{spinner:.green} {bytes} ({bytes_per_sec})",
        ),
    };
    pb.set_style(
        indicatif::ProgressStyle::with_template(template)
            .unwrap_or_else(|_| indicatif::ProgressStyle::default_bar())
            .progress_chars("--"),
    );
    pb.set_message(label.to_string());
    if !std::io::stderr().is_terminal() {
        pb.set_draw_target(indicatif::ProgressDrawTarget::hidden());
    }
    match mp {
        Some(m) => m.add(pb),
        None => pb,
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
        let needle = format!("{name}=\"");
        let start = tag.find(&needle)? + needle.len();
        let rest = &tag[start..];
        let end = rest.find('"')?;
        Some(html_unescape(&rest[..end]))
    }
    (attr(tag, "href"), attr(tag, "data-requires-python"))
}

/// Index of the '>' that closes a tag, ignoring '>' inside double-quoted
/// attribute values.
fn find_tag_end(s: &str) -> Option<usize> {
    let mut in_quote = false;
    for (i, c) in s.char_indices() {
        match c {
            '"' => in_quote = !in_quote,
            '>' if !in_quote => return Some(i),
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
