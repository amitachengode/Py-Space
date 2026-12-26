//! `pyspace publish` — upload `dist/` artifacts to a package index.
//!
//! Speaks the PyPI legacy upload API (`multipart/form-data` POST to
//! `<repository>`). Auth precedence: a matching `[[index]]` entry in
//! `~/.config/pyspace/credentials.toml`, then `PYPI_TOKEN`, then
//! `PYPI_USERNAME`+`PYPI_PASSWORD`, then legacy global credentials in the
//! same file.

use std::path::{Path, PathBuf};

use sha2::Digest;
use thiserror::Error;

use crate::config;

#[derive(Debug, Error)]
pub enum PublishError {
    #[error("no artifacts found in `{0}` — run `pyspace build` first")]
    NoArtifacts(PathBuf),
    #[error("unsupported artifact `{0}` (want .whl, .tar.gz, or .zip)")]
    UnsupportedArtifact(String),
    #[error("could not read metadata from `{0}`: {1}")]
    BadMetadata(String, String),
    #[error(
        "no upload credentials for `{repository}` — set PYPI_TOKEN, PYPI_USERNAME+PYPI_PASSWORD, or add a matching index entry to {credentials}"
    )]
    NoCredentials {
        repository: String,
        credentials: String,
    },
    #[error(
        "authentication failed for `{repository}` (HTTP {status}) — check the credentials for this repository in {credentials} or PYPI_TOKEN"
    )]
    Auth {
        repository: String,
        status: u16,
        credentials: String,
    },
    #[error("invalid credentials configuration: {0}")]
    Credentials(String),
    #[error("upload failed for `{0}`: HTTP {1} — {2}")]
    Upload(String, u16, String),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
    #[error("archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
}

/// A file ready to upload.
#[derive(Debug)]
pub struct Artifact {
    pub path: PathBuf,
    /// Wheel filename's python tag (`py3`, `cp312`, ...) or `source`.
    pub pyversion: String,
    /// `bdist_wheel` or `sdist`.
    pub filetype: String,
    /// `Metadata-Version` from the artifact's own metadata.
    pub metadata_version: String,
    pub name: String,
    pub version: String,
    pub summary: Option<String>,
    pub sha256: String,
}

/// `(username, password-or-token)` pair for HTTP basic auth.
pub struct Credentials {
    pub username: String,
    pub secret: String,
}

/// Resolve upload credentials for `repository`. A matching `[[index]]`
/// entry in `~/.config/pyspace/credentials.toml` wins; otherwise fall back
/// to `PYPI_TOKEN`, `PYPI_USERNAME`+`PYPI_PASSWORD`, then the legacy global
/// `token` / `username`+`password` fields. Tokens map to the `__token__`
/// username per PyPI convention.
pub fn credentials(repository: &str) -> Result<Credentials, PublishError> {
    let store = config::load_credentials().map_err(PublishError::Credentials)?;
    let Some(creds) = store.resolve(repository) else {
        return Err(PublishError::NoCredentials {
            repository: repository.to_string(),
            credentials: config::credentials_path().display().to_string(),
        });
    };
    Ok(Credentials {
        username: creds.username,
        secret: creds.secret,
    })
}

/// List publishable artifacts in `dir` (`.whl`, `.tar.gz`, `.zip`),
/// sorted by filename for deterministic upload order.
pub fn collect_artifacts(dir: &Path) -> Result<Vec<PathBuf>, PublishError> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(PublishError::NoArtifacts(dir.to_path_buf()));
        }
        Err(e) => return Err(e.into()),
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter(|p| {
            let n = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            n.ends_with(".whl") || n.ends_with(".tar.gz") || n.ends_with(".zip")
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(PublishError::NoArtifacts(dir.to_path_buf()));
    }
    Ok(files)
}

/// Inspect one artifact: pull name/version/summary from its embedded
/// metadata (wheel `.dist-info/METADATA`, sdist `PKG-INFO`) and compute
/// the upload fields.
pub fn inspect(path: &Path) -> Result<Artifact, PublishError> {
    let fname = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let (filetype, pyversion, meta_text) = if fname.ends_with(".whl") {
        let text = read_wheel_metadata(path)?;
        // {dist}-{version}[-{build}]-{pytag}-{abitag}-{platformtag}.whl —
        // count from the right so an optional build tag isn't mistaken
        // for the Python tag.
        let pytag = fname
            .trim_end_matches(".whl")
            .rsplit('-')
            .nth(2)
            .unwrap_or("py3")
            .to_string();
        ("bdist_wheel".to_string(), pytag, text)
    } else if fname.ends_with(".tar.gz") || fname.ends_with(".zip") {
        let text = read_sdist_metadata(path)?;
        ("sdist".to_string(), "source".to_string(), text)
    } else {
        return Err(PublishError::UnsupportedArtifact(fname));
    };

    let mut name = None;
    let mut version = None;
    let mut summary = None;
    let mut metadata_version = "2.1".to_string();
    for line in meta_text.lines() {
        if line.is_empty() {
            break; // end of headers
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        match k.trim() {
            "Metadata-Version" => metadata_version = v.trim().to_string(),
            "Name" => name = Some(v.trim().to_string()),
            "Version" => version = Some(v.trim().to_string()),
            "Summary" => summary = Some(v.trim().to_string()),
            _ => {}
        }
    }
    let (name, version) = match (name, version) {
        (Some(n), Some(v)) => (n, v),
        _ => {
            return Err(PublishError::BadMetadata(
                fname,
                "missing Name/Version in metadata".into(),
            ));
        }
    };
    // Cross-check the archive metadata against the artifact filename so a
    // malformed or crafted archive cannot upload mismatched name/version
    // fields for an artifact under a different filename. PEP 440 spells
    // equivalent versions in multiple ways (`1.0-0` == `1.0.post0`, `v1.0`
    // == `1.0`), so compare canonical versions rather than raw strings.
    let stem = artifact_stem(&fname);
    let filename_parts = if fname.ends_with(".whl") {
        let mut parts = stem.split('-');
        match (parts.next(), parts.next()) {
            (Some(dist), Some(ver)) if !dist.is_empty() && !ver.is_empty() => Some((dist, ver)),
            _ => None,
        }
    } else {
        None
    };
    let (filename_name, filename_version) = if let Some((dist, ver)) = filename_parts {
        (dist, ver)
    } else if fname.ends_with(".whl") {
        return Err(PublishError::BadMetadata(
            fname,
            "wheel filename has no name/version".into(),
        ));
    } else {
        // `{name}-{version}.tar.gz` / `.zip`: split at the final `-` that
        // begins a valid PEP 440 version (names may contain hyphens, versions
        // do not).
        match split_sdist_stem(stem) {
            Some((dist, ver)) => (dist, ver),
            None => {
                return Err(PublishError::BadMetadata(
                    fname,
                    "sdist filename has no name/version".into(),
                ));
            }
        }
    };
    let expected_identity = (
        crate::pypi::normalize_name(&name),
        VersionIdentity::parse(&version),
    );
    let filename_identity = (
        crate::pypi::normalize_name(filename_name),
        VersionIdentity::parse(filename_version),
    );
    if expected_identity != filename_identity {
        return Err(PublishError::BadMetadata(
            fname,
            format!(
                "metadata identity `{}-{}` does not match artifact filename `{}-{}`",
                expected_identity.0, expected_identity.1, filename_identity.0, filename_identity.1
            ),
        ));
    }
    Ok(Artifact {
        path: path.to_path_buf(),
        pyversion,
        filetype,
        metadata_version,
        name,
        version,
        summary: summary.filter(|s| !s.is_empty()),
        sha256: sha256_file(path)?,
    })
}

pub(crate) fn sha256_file(path: &Path) -> Result<String, PublishError> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// Artifact filename without its recognized archive extension.
fn artifact_stem(fname: &str) -> &str {
    for ext in [".tar.gz", ".zip", ".whl"] {
        if let Some(stem) = fname.strip_suffix(ext) {
            return stem;
        }
    }
    fname
}

/// Version identity for filename/metadata checks: valid PEP 440 versions
/// compare by parsed semantics (so `1.0-0`, `1.0.post0`, and `v1.0` match
/// accordingly); invalid legacy versions fall back to normalized text.
#[derive(Debug, PartialEq, Eq)]
enum VersionIdentity {
    Parsed(pep440_rs::Version),
    Raw(String),
}

impl VersionIdentity {
    fn parse(version: &str) -> Self {
        match version.trim().parse::<pep440_rs::Version>() {
            Ok(parsed) => Self::Parsed(parsed),
            Err(_) => Self::Raw(version.trim().to_ascii_lowercase().replace('_', "-")),
        }
    }
}

impl std::fmt::Display for VersionIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Parsed(v) => write!(f, "{v}"),
            Self::Raw(v) => write!(f, "{v}"),
        }
    }
}

/// Split an sdist stem into `(distribution, version)` at the last `-` whose
/// suffix parses as a PEP 440 version. Distribution names may contain
/// hyphens, while canonical versions do not (except invalid legacy names).
fn split_sdist_stem(stem: &str) -> Option<(&str, &str)> {
    let mut search_end = stem.len();
    while let Some(idx) = stem[..search_end].rfind('-') {
        let (dist, version) = (&stem[..idx], &stem[idx + 1..]);
        if !dist.is_empty() && !version.is_empty() && version.parse::<pep440_rs::Version>().is_ok()
        {
            return Some((dist, version));
        }
        search_end = idx;
    }
    None
}

/// Extract the exact top-level `{name}-{ver}.dist-info/METADATA` entry from
/// a wheel.
fn read_wheel_metadata(path: &Path) -> Result<String, PublishError> {
    let fname = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = artifact_stem(&fname);
    let mut parts = stem.split('-');
    let expected = match (parts.next(), parts.next()) {
        (Some(dist), Some(ver)) if !dist.is_empty() && !ver.is_empty() => {
            format!("{dist}-{ver}.dist-info/METADATA")
        }
        _ => {
            return Err(PublishError::BadMetadata(
                fname,
                "wheel filename has no name/version".into(),
            ));
        }
    };
    let f = std::fs::File::open(path)?;
    let mut zip = zip::ZipArchive::new(f)
        .map_err(|e| PublishError::BadMetadata(path.display().to_string(), e.to_string()))?;
    let mut found: Option<String> = None;
    for i in 0..zip.len() {
        let name = zip.by_index(i)?.name()?.into_owned();
        if name != expected {
            continue;
        }
        if found.is_some() {
            return Err(PublishError::BadMetadata(
                path.display().to_string(),
                format!("duplicate {expected} entry"),
            ));
        }
        let mut entry = zip.by_index(i)?;
        let mut text = String::new();
        std::io::Read::read_to_string(&mut entry, &mut text)?;
        found = Some(text);
    }
    found.ok_or_else(|| {
        PublishError::BadMetadata(path.display().to_string(), format!("no {expected} entry"))
    })
}

/// Extract the exact top-level `{stem}/PKG-INFO` text from an sdist
/// (`.tar.gz` or `.zip`).
fn read_sdist_metadata(path: &Path) -> Result<String, PublishError> {
    let fname = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let expected = format!("{}/PKG-INFO", artifact_stem(&fname));
    if fname.ends_with(".tar.gz") || fname.ends_with(".tgz") {
        let f = std::fs::File::open(path)?;
        let gz = flate2::read::GzDecoder::new(f);
        let mut ar = tar::Archive::new(gz);
        let mut found: Option<String> = None;
        for entry in ar
            .entries()
            .map_err(|e| PublishError::BadMetadata(path.display().to_string(), e.to_string()))?
        {
            let mut entry = entry.map_err(|e| {
                PublishError::BadMetadata(path.display().to_string(), e.to_string())
            })?;
            let p = entry.path().map_err(|e| {
                PublishError::BadMetadata(path.display().to_string(), e.to_string())
            })?;
            let rel: String = p
                .components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(part) => Some(part.to_string_lossy()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/");
            if rel != expected {
                continue;
            }
            if found.is_some() {
                return Err(PublishError::BadMetadata(
                    path.display().to_string(),
                    format!("duplicate {expected} entry"),
                ));
            }
            let mut text = String::new();
            std::io::Read::read_to_string(&mut entry, &mut text)?;
            found = Some(text);
        }
        if let Some(text) = found {
            return Ok(text);
        }
    } else {
        let f = std::fs::File::open(path)?;
        let mut z = zip::ZipArchive::new(f)
            .map_err(|e| PublishError::BadMetadata(path.display().to_string(), e.to_string()))?;
        let mut found: Option<String> = None;
        for i in 0..z.len() {
            let name = z.by_index(i)?.name()?.into_owned();
            if name != expected {
                continue;
            }
            if found.is_some() {
                return Err(PublishError::BadMetadata(
                    path.display().to_string(),
                    format!("duplicate {expected} entry"),
                ));
            }
            let mut entry = z.by_index(i)?;
            let mut text = String::new();
            std::io::Read::read_to_string(&mut entry, &mut text)?;
            found = Some(text);
        }
        if let Some(text) = found {
            return Ok(text);
        }
    }
    Err(PublishError::BadMetadata(
        path.display().to_string(),
        format!("no {expected} entry"),
    ))
}

/// Upload one artifact via the legacy API. Returns the server response
/// body on success.
pub async fn upload(
    http: &reqwest::Client,
    repository: &str,
    creds: &Credentials,
    artifact: &Artifact,
) -> Result<String, PublishError> {
    let file_bytes = std::fs::read(&artifact.path)?;
    let mut form = reqwest::multipart::Form::new()
        .text(":action", "file_upload")
        .text("protocol_version", "1")
        .text("metadata_version", artifact.metadata_version.clone())
        .text("name", artifact.name.clone())
        .text("version", artifact.version.clone())
        .text("filetype", artifact.filetype.clone())
        .text("pyversion", artifact.pyversion.clone())
        .text("sha256_digest", artifact.sha256.clone())
        .part(
            "content",
            reqwest::multipart::Part::bytes(file_bytes)
                .file_name(
                    artifact
                        .path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                )
                .mime_str("application/octet-stream")
                .map_err(|e| {
                    PublishError::BadMetadata(artifact.path.display().to_string(), e.to_string())
                })?,
        );
    if let Some(summary) = &artifact.summary {
        form = form.text("summary", summary.clone());
    }

    let resp = http
        .post(repository)
        .basic_auth(&creds.username, Some(&creds.secret))
        .multipart(form)
        .send()
        .await
        .map_err(|e| PublishError::Upload(artifact.path.display().to_string(), 0, e.to_string()))?;
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    if status.is_success() {
        Ok(body)
    } else if status == reqwest::StatusCode::UNAUTHORIZED
        || status == reqwest::StatusCode::FORBIDDEN
    {
        Err(PublishError::Auth {
            repository: repository.to_string(),
            status: status.as_u16(),
            credentials: config::credentials_path().display().to_string(),
        })
    } else {
        Err(PublishError::Upload(
            artifact.path.display().to_string(),
            status.as_u16(),
            body.chars().take(500).collect(),
        ))
    }
}

/// Default PyPI legacy upload endpoint.
pub const DEFAULT_REPOSITORY: &str = "https://upload.pypi.org/legacy/";

/// Reject non-HTTPS repositories. Plain HTTP would expose basic-auth
/// credentials and the uploaded artifact to interception. Loopback is
/// allowed for local test registries.
pub fn validate_repository(url: &str) -> Result<(), PublishError> {
    let parsed = reqwest::Url::parse(url)
        .map_err(|e| PublishError::BadMetadata(url.into(), e.to_string()))?;
    let has_host = parsed.host_str().is_some_and(|host| !host.is_empty());
    let no_userinfo = parsed.username().is_empty() && parsed.password().is_none();
    if parsed.scheme() == "https" && has_host && no_userinfo {
        return Ok(());
    }
    let loopback = parsed.host_str().is_some_and(|host| {
        host.eq_ignore_ascii_case("localhost")
            || host
                .trim_start_matches('[')
                .trim_end_matches(']')
                .parse::<std::net::IpAddr>()
                .ok()
                .is_some_and(|ip| ip.is_loopback())
    });
    if parsed.scheme() == "http" && loopback && no_userinfo {
        return Ok(());
    }
    Err(PublishError::BadMetadata(
        url.into(),
        "repository must use https:// without embedded credentials (plain HTTP would leak credentials); only http://localhost is allowed for local testing".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_test_wheel(path: &Path) {
        let f = std::fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("demo/__init__.py", opts).unwrap();
        zw.write_all(b"X = 1\n").unwrap();
        zw.start_file("demo-1.0.dist-info/METADATA", opts).unwrap();
        zw.write_all(b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\nSummary: A demo\n\nBody\n")
            .unwrap();
        zw.finish().unwrap();
    }

    #[test]
    fn collect_artifacts_filters_and_sorts() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b-2.0-py3-none-any.whl"), b"x").unwrap();
        std::fs::write(dir.path().join("a-1.0.tar.gz"), b"x").unwrap();
        std::fs::write(dir.path().join("notes.txt"), b"x").unwrap();
        let files = collect_artifacts(dir.path()).unwrap();
        assert_eq!(files.len(), 2);
        assert!(files[0].ends_with("a-1.0.tar.gz"));
        assert!(files[1].ends_with("b-2.0-py3-none-any.whl"));
    }

    #[test]
    fn collect_artifacts_empty_dir_errors() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(
            collect_artifacts(dir.path()),
            Err(PublishError::NoArtifacts(_))
        ));
    }

    #[test]
    fn collect_artifacts_missing_dir_errors_as_no_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("dist");
        assert!(matches!(
            collect_artifacts(&missing),
            Err(PublishError::NoArtifacts(path)) if path == missing
        ));
    }

    #[test]
    fn inspect_wheel_extracts_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("demo-1.0-py3-none-any.whl");
        write_test_wheel(&wheel);
        let a = inspect(&wheel).unwrap();
        assert_eq!(a.name, "demo");
        assert_eq!(a.version, "1.0");
        assert_eq!(a.filetype, "bdist_wheel");
        assert_eq!(a.pyversion, "py3");
        assert_eq!(a.metadata_version, "2.1");
        assert_eq!(a.summary.as_deref(), Some("A demo"));
        assert_eq!(a.sha256.len(), 64);
    }

    #[test]
    fn inspect_wheel_with_build_tag_reads_python_tag() {
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("demo-1.0-2-py3-none-any.whl");
        write_test_wheel(&wheel);
        let a = inspect(&wheel).unwrap();
        assert_eq!(a.pyversion, "py3");
    }

    #[test]
    fn inspect_sdist_tar_gz_extracts_pkg_info() {
        let dir = tempfile::tempdir().unwrap();
        let sdist = dir.path().join("demo-1.0.tar.gz");
        {
            let f = std::fs::File::create(&sdist).unwrap();
            let enc = flate2::write::GzEncoder::new(f, flate2::Compression::default());
            let mut tw = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            let data = b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n";
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tw.append_data(&mut header, "demo-1.0/PKG-INFO", &data[..])
                .unwrap();
            tw.finish().unwrap();
        }
        let a = inspect(&sdist).unwrap();
        assert_eq!(a.name, "demo");
        assert_eq!(a.filetype, "sdist");
        assert_eq!(a.pyversion, "source");
        assert!(a.summary.is_none());
    }

    #[test]
    fn inspect_rejects_nested_or_mismatched_wheel_metadata() {
        let dir = tempfile::tempdir().unwrap();
        for (entry, expect_ok) in [
            ("nested/demo-1.0.dist-info/METADATA", false),
            ("demo-9.9.dist-info/METADATA", false),
            ("demo-1.0.dist-info/METADATA", true),
        ] {
            let wheel = dir.path().join("demo-1.0-py3-none-any.whl");
            let f = std::fs::File::create(&wheel).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file(entry, opts).unwrap();
            zw.write_all(b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n")
                .unwrap();
            zw.finish().unwrap();
            let res = inspect(&wheel);
            assert_eq!(res.is_ok(), expect_ok, "{entry}: {res:?}");
        }

        let wheel = dir.path().join("demo-1.0-py3-none-any.whl");
        let f = std::fs::File::create(&wheel).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("demo-1.0.dist-info/METADATA", opts).unwrap();
        zw.write_all(b"Metadata-Version: 2.1\nName: other\nVersion: 9.9\n")
            .unwrap();
        zw.finish().unwrap();
        assert!(matches!(
            inspect(&wheel),
            Err(PublishError::BadMetadata(..))
        ));
    }

    #[test]
    fn inspect_rejects_nested_or_mismatched_sdist_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let sdist = dir.path().join("demo-1.0.tar.gz");
        let make = |entry: &str| {
            let f = std::fs::File::create(&sdist).unwrap();
            let enc = flate2::write::GzEncoder::new(f, flate2::Compression::default());
            let mut tw = tar::Builder::new(enc);
            let data = b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tw.append_data(&mut header, entry, &data[..]).unwrap();
            tw.finish().unwrap();
        };
        for entry in [
            "nested/PKG-INFO",
            "other-1.0/PKG-INFO",
            "demo-1.0/nested/PKG-INFO",
        ] {
            make(entry);
            let err = inspect(&sdist).unwrap_err();
            assert!(
                matches!(err, PublishError::BadMetadata(..)),
                "{entry}: {err:?}"
            );
        }
        make("demo-1.0/PKG-INFO");
        assert!(inspect(&sdist).is_ok());
    }

    #[test]
    fn validate_repository_loopback_only() {
        assert!(validate_repository("https://upload.pypi.org/legacy/").is_ok());
        assert!(validate_repository("http://localhost:8080/").is_ok());
        assert!(validate_repository("http://127.0.0.1:8080/").is_ok());
        assert!(validate_repository("http://[::1]:8080/").is_ok());
        assert!(validate_repository("http://localhost.evil.example/").is_err());
        assert!(validate_repository("http://example.com/").is_err());
        assert!(validate_repository("http://user:pass@localhost/").is_err());
        assert!(validate_repository("http://:pass@localhost/").is_err());
        assert!(validate_repository("https://user:pass@upload.pypi.org/legacy/").is_err());
        assert!(validate_repository("https://user@upload.pypi.org/legacy/").is_err());
    }

    #[test]
    fn inspect_accepts_equivalent_pep440_version_spellings() {
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("demo-1.0.post0-py3-none-any.whl");
        {
            let f = std::fs::File::create(&wheel).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("demo-1.0.post0.dist-info/METADATA", opts)
                .unwrap();
            zw.write_all(b"Metadata-Version: 2.1\nName: Demo\nVersion: 1.0-0\n")
                .unwrap();
            zw.finish().unwrap();
        }
        assert!(inspect(&wheel).is_ok());

        let sdist = dir.path().join("my-demo-v1.0.tar.gz");
        {
            let f = std::fs::File::create(&sdist).unwrap();
            let enc = flate2::write::GzEncoder::new(f, flate2::Compression::default());
            let mut tw = tar::Builder::new(enc);
            let data = b"Metadata-Version: 2.1\nName: my_demo\nVersion: 1.0.0\n";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tw.append_data(&mut header, "my-demo-v1.0/PKG-INFO", &data[..])
                .unwrap();
            tw.finish().unwrap();
        }
        assert!(inspect(&sdist).is_ok());
    }

    #[test]
    fn inspect_rejects_mismatched_distribution() {
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("demo-1.0-py3-none-any.whl");
        {
            let f = std::fs::File::create(&wheel).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("demo-1.0.dist-info/METADATA", opts).unwrap();
            zw.write_all(b"Metadata-Version: 2.1\nName: other\nVersion: 1.0\n")
                .unwrap();
            zw.finish().unwrap();
        }
        assert!(matches!(
            inspect(&wheel),
            Err(PublishError::BadMetadata(..))
        ));
    }

    #[test]
    fn inspect_rejects_unknown_extension() {
        let dir = tempfile::tempdir().unwrap();
        let bad = dir.path().join("demo-1.0.tar.bz2");
        std::fs::write(&bad, b"x").unwrap();
        assert!(matches!(
            inspect(&bad),
            Err(PublishError::UnsupportedArtifact(_))
        ));
    }
}
