//! System-aware self-update support for the `pyspace` binary.
//!
//! Releases are discovered through the GitHub Releases API (with an ETag /
//! last-checked cache), filtered by SemVer channel, verified with SHA-256,
//! and applied atomically without clobbering package-manager installations.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use semver::Version;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const REPO_OWNER: &str = "amitachengode";
pub const REPO_NAME: &str = "Py-Space";
pub const DEFAULT_UPDATE_TTL: Duration = Duration::from_secs(5 * 60);
const USER_AGENT: &str = concat!("pyspace/", env!("CARGO_PKG_VERSION"));
const MAX_API_RESPONSE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_ERROR_BODY_BYTES: u64 = 64 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EXECUTABLE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: u64 = 1024 * 1024;

/// Release channel considered by `pyspace self update`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum Channel {
    /// Stable releases only (default)
    #[default]
    Stable,
    /// Stable and pre-release versions
    Rc,
}

impl std::fmt::Display for Channel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Channel::Stable => f.write_str("stable"),
            Channel::Rc => f.write_str("rc"),
        }
    }
}

/// Options forwarded from the CLI layer.
#[derive(Debug, Clone)]
pub struct UpdateOptions {
    pub check: bool,
    pub channel: Channel,
    pub target: Option<String>,
    pub force: bool,
    pub offline: bool,
    pub dry_run: bool,
}

#[derive(Debug, Error)]
pub enum UpdateError {
    #[error("unsupported platform {os}/{arch}; pass --target to override")]
    UnsupportedPlatform { os: String, arch: String },
    #[error("invalid target triple `{0}`")]
    InvalidTarget(String),
    #[error(
        "--target is only supported with --check or --dry-run; \
         refusing to install a release asset for a potentially different platform"
    )]
    TargetOverrideApply,
    #[error("could not determine the current pyspace executable: {0}")]
    CurrentExe(String),
    #[error(
        "pyspace is installed via {manager} at {path}; refusing to overwrite it.\n\
         Upgrade it with: {command}\n\
         Re-run with --force to replace this binary anyway."
    )]
    ManagedInstall {
        manager: &'static str,
        path: PathBuf,
        command: &'static str,
    },
    #[error("invalid current pyspace version `{version}`: {reason}")]
    InvalidCurrentVersion { version: String, reason: String },
    #[error("no releases found for channel `{channel}`")]
    NoRelease { channel: Channel },
    #[error("could not build HTTP client: {0}")]
    HttpClient(String),
    #[error("network error while querying {url}: {source}")]
    Network { url: String, source: reqwest::Error },
    #[error("GitHub API error (HTTP {status}) for {url}: {body}")]
    Api {
        url: String,
        status: u16,
        body: String,
    },
    #[error("failed to parse release metadata: {0}")]
    Parse(String),
    #[error("release asset `{asset}` is missing for target `{target}`")]
    MissingAsset { asset: String, target: String },
    #[error(
        "release asset `{asset}` is missing a SHA-256 checksum \
         (looked for `SHA256SUMS` and `{asset}.sha256`)"
    )]
    MissingChecksum { asset: String },
    #[error("checksum file `{checksum}` has no valid SHA-256 entry for `{asset}`")]
    MissingChecksumEntry { checksum: String, asset: String },
    #[error("SHA-256 mismatch for {asset}: expected {expected}, got {actual}")]
    ChecksumMismatch {
        asset: String,
        expected: String,
        actual: String,
    },
    #[error("failed to download {url}: HTTP {status}")]
    DownloadStatus { url: String, status: u16 },
    #[error("download failed for {url}: {source}")]
    Download { url: String, source: reqwest::Error },
    #[error("response from {url} exceeded the size limit of {limit} bytes")]
    ResponseTooLarge { url: String, limit: u64 },
    #[error("executable `{entry}` in archive exceeds the size limit of {limit} bytes")]
    BinaryTooLarge { entry: String, limit: u64 },
    #[error("archive extraction failed: {0}")]
    Extract(String),
    #[error("could not locate `{entry}` in archive `{archive}`")]
    BinaryNotInArchive { entry: String, archive: String },
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(
        "offline mode: no cached update metadata at {0}; \
         run `pyspace self update --check` while online first"
    )]
    OfflineCacheMissing(PathBuf),
    #[error(
        "offline mode: cached latest release is {latest}, \
         but downloading and applying it requires network access"
    )]
    OfflineUpdateUnavailable { latest: String },
    #[error("failed to replace {path}: {reason}")]
    Swap { path: PathBuf, reason: String },
    #[error(
        "binary directory `{parent}` is not writable; cannot replace `{path}`.\n\
         Check directory permissions or reinstall pyspace via your package manager."
    )]
    ParentNotWritable { path: PathBuf, parent: PathBuf },
}

fn io_err(path: &Path, source: std::io::Error) -> UpdateError {
    UpdateError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// A GitHub release object (only the fields the updater needs).
#[derive(Debug, Clone, Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    #[serde(default)]
    browser_download_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct ReleaseCacheMeta {
    etag: Option<String>,
    last_checked: Option<u64>,
    url: Option<String>,
}

struct ReleaseData {
    releases: Vec<Release>,
    from_cache: bool,
    offline: bool,
}

struct SelectedRelease<'a> {
    version: Version,
    release: &'a Release,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ManagedSource {
    Homebrew,
    Cargo,
    Scoop,
    Winget,
    System,
}

impl ManagedSource {
    fn manager(self) -> &'static str {
        match self {
            ManagedSource::Homebrew => "Homebrew",
            ManagedSource::Cargo => "Cargo",
            ManagedSource::Scoop => "Scoop",
            ManagedSource::Winget => "winget",
            ManagedSource::System => "a system package manager",
        }
    }

    fn command(self) -> &'static str {
        match self {
            ManagedSource::Homebrew => "brew upgrade pyspace",
            ManagedSource::Cargo => "cargo install --locked --path . --force",
            ManagedSource::Scoop => "scoop update pyspace",
            ManagedSource::Winget => "winget upgrade pyspace",
            ManagedSource::System => {
                "reinstall pyspace with your system package manager (for example apt, dnf, or pacman)"
            }
        }
    }
}

/// Entry point used by the CLI handler.
pub async fn run(opts: UpdateOptions) -> Result<(), UpdateError> {
    let target = resolve_target(opts.target.as_deref())?;
    if opts.target.is_some() && !opts.check && !opts.dry_run {
        return Err(UpdateError::TargetOverrideApply);
    }
    let current_version_text = env!("CARGO_PKG_VERSION").to_string();
    let current_version =
        Version::parse(&current_version_text).map_err(|e| UpdateError::InvalidCurrentVersion {
            version: current_version_text.clone(),
            reason: e.to_string(),
        })?;

    let exe = current_executable()?;
    if !opts.force
        && let Some(source) = detect_managed_install(&exe)
    {
        return Err(UpdateError::ManagedInstall {
            manager: source.manager(),
            path: exe,
            command: source.command(),
        });
    }
    if !opts.check && !opts.dry_run {
        ensure_parent_writable(&exe)?;
    }

    let data = fetch_releases(opts.offline).await?;
    if data.from_cache {
        if data.offline {
            println!("Using cached update metadata (offline).");
        } else {
            println!("Using cached update metadata.");
        }
    }

    let selected = select_release(&data.releases, opts.channel).ok_or(UpdateError::NoRelease {
        channel: opts.channel,
    })?;
    let latest = selected.version.clone();
    let update_available = latest > current_version;
    let same_version = latest == current_version;
    let reapply = opts.force && same_version;

    if opts.check {
        print_check_status(
            &current_version,
            &latest,
            opts.channel,
            &target,
            update_available,
            same_version,
        );
        return Ok(());
    }

    if !update_available && !reapply {
        if same_version {
            println!("pyspace {current_version} is up to date (latest: {latest})");
        } else {
            println!(
                "pyspace {current_version} is newer than the latest {} release ({latest}); no update needed",
                opts.channel
            );
        }
        return Ok(());
    }

    if reapply {
        println!("Re-applying pyspace {latest} (--force).");
    }

    if !opts.dry_run && opts.offline {
        print_check_status(
            &current_version,
            &latest,
            opts.channel,
            &target,
            update_available,
            same_version,
        );
        return Err(UpdateError::OfflineUpdateUnavailable {
            latest: latest.to_string(),
        });
    }

    let archive_name = archive_asset_name(&target);
    let archive_asset = selected
        .release
        .assets
        .iter()
        .find(|a| a.name == archive_name)
        .ok_or_else(|| UpdateError::MissingAsset {
            asset: archive_name.clone(),
            target: target.clone(),
        })?;
    let checksum_asset = checksum_asset_for(selected.release, &archive_name).ok_or_else(|| {
        UpdateError::MissingChecksum {
            asset: archive_name.clone(),
        }
    })?;

    if opts.dry_run {
        print_dry_run(
            &current_version,
            &latest,
            opts.channel,
            &target,
            &archive_name,
            archive_asset,
            checksum_asset,
            &exe,
        );
        return Ok(());
    }

    let staging = StagingDir::new()?;
    let client = http_client()?;
    let checksum_path = staging.path.join("checksum-metadata.txt");
    download_to_file(
        &client,
        &checksum_asset.browser_download_url,
        &checksum_path,
        MAX_CHECKSUM_BYTES,
    )
    .await?;

    let checksum_text =
        std::fs::read_to_string(&checksum_path).map_err(|e| io_err(&checksum_path, e))?;
    let expected =
        expected_checksum_from_file(&checksum_text, &checksum_asset.name, &archive_name)?;

    let archive_path = staging.path.join(&archive_name);
    download_to_file(
        &client,
        &archive_asset.browser_download_url,
        &archive_path,
        MAX_ARCHIVE_BYTES,
    )
    .await?;
    let actual = sha256_file(&archive_path)?;
    if !actual.eq_ignore_ascii_case(&expected) {
        let _ = std::fs::remove_file(&archive_path);
        let _ = std::fs::remove_file(&checksum_path);
        drop(staging);
        return Err(UpdateError::ChecksumMismatch {
            asset: archive_name,
            expected,
            actual,
        });
    }

    apply_update_archive(&archive_path, &exe, &target)?;
    drop(staging);

    println!("Updated pyspace from {current_version} to {latest}.");
    Ok(())
}

fn print_check_status(
    current: &Version,
    latest: &Version,
    channel: Channel,
    target: &str,
    update_available: bool,
    same_version: bool,
) {
    println!("current: {current}");
    println!("latest: {latest} ({channel})");
    println!("target: {target}");
    if update_available {
        println!("Update available: {current} -> {latest}");
    } else if same_version {
        println!("pyspace {current} is up to date");
    } else {
        println!(
            "pyspace {current} is newer than the latest {channel} release ({latest}); no update needed"
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn print_dry_run(
    current: &Version,
    latest: &Version,
    channel: Channel,
    target: &str,
    archive_name: &str,
    archive_asset: &Asset,
    checksum_asset: &Asset,
    exe: &Path,
) {
    println!("current: {current}");
    println!("latest: {latest} ({channel})");
    println!("target: {target}");
    println!("asset: {archive_name}");
    println!("download: {}", archive_asset.browser_download_url);
    println!(
        "checksum: {} ({})",
        checksum_asset.name, checksum_asset.browser_download_url
    );
    println!("binary: {}", exe.display());
    println!("replacement: {}", replacement_plan(exe, target));
    println!("dry run: no files downloaded or modified");
}

fn replacement_plan(exe: &Path, target: &str) -> String {
    if target.contains("windows") {
        let name = exe
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("pyspace.exe");
        let name = if name.to_ascii_lowercase().ends_with(".exe") {
            name.to_string()
        } else {
            format!("{name}.exe")
        };
        format!(
            "stage {name}.new beside {} and atomically swap it into place (using a detached swap helper if the running binary cannot be renamed)",
            exe.display()
        )
    } else {
        format!(
            "extract to a temporary file beside {} and atomically rename it over the binary",
            exe.display()
        )
    }
}

/// Resolve the effective target triple (host default or `--target`).
pub fn resolve_target(override_target: Option<&str>) -> Result<String, UpdateError> {
    if let Some(target) = override_target {
        let target = target.trim();
        if target.is_empty()
            || !target
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(UpdateError::InvalidTarget(target.to_string()));
        }
        return Ok(target.to_string());
    }
    target_for(std::env::consts::OS, std::env::consts::ARCH)
        .map(str::to_string)
        .ok_or_else(|| UpdateError::UnsupportedPlatform {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
        })
}

fn target_for(os: &str, arch: &str) -> Option<&'static str> {
    match (os, arch) {
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Some("aarch64-unknown-linux-gnu"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

fn archive_asset_name(target: &str) -> String {
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("pyspace-{target}.{ext}")
}

fn current_executable() -> Result<PathBuf, UpdateError> {
    let exe = std::env::current_exe().map_err(|e| UpdateError::CurrentExe(e.to_string()))?;
    Ok(exe.canonicalize().unwrap_or(exe))
}

fn detect_managed_install(exe: &Path) -> Option<ManagedSource> {
    let canonical = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    managed_source_for_path(&canonical)
}

fn ensure_parent_writable(exe: &Path) -> Result<(), UpdateError> {
    let parent = exe.parent().ok_or_else(|| UpdateError::ParentNotWritable {
        path: exe.to_path_buf(),
        parent: PathBuf::new(),
    })?;
    let metadata_writable = std::fs::metadata(parent).is_ok_and(|meta| {
        if !meta.is_dir() || meta.permissions().readonly() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o222 != 0
        }
        #[cfg(not(unix))]
        {
            true
        }
    });
    let not_writable = || UpdateError::ParentNotWritable {
        path: exe.to_path_buf(),
        parent: parent.to_path_buf(),
    };
    if !metadata_writable {
        return Err(not_writable());
    }

    // Mode bits alone miss ACLs, ownership, and read-only filesystems. Probe
    // with a unique create-new file before spending time on network I/O.
    let probe = parent.join(format!(".pyspace-write-probe-{}", unique_nonce()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            std::fs::remove_file(&probe).map_err(|source| io_err(&probe, source))
        }
        Err(source)
            if matches!(
                source.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            Err(not_writable())
        }
        Err(source) => Err(io_err(&probe, source)),
    }
}

fn managed_source_for_path(path: &Path) -> Option<ManagedSource> {
    let normalized = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let normalized = normalized
        .strip_prefix("//?/")
        .or_else(|| normalized.strip_prefix("//./"))
        .unwrap_or(normalized.as_str());
    if normalized.contains("/cellar/")
        || normalized.contains("/homebrew/")
        || normalized.contains("/linuxbrew/")
        || normalized.starts_with("/opt/homebrew/")
        || normalized.contains("/usr/local/opt/")
        || normalized.contains("/homebrew/opt/")
    {
        Some(ManagedSource::Homebrew)
    } else if normalized.contains("/.cargo/bin/") || normalized.ends_with("/.cargo/bin") {
        Some(ManagedSource::Cargo)
    } else if normalized.contains("/scoop/") {
        Some(ManagedSource::Scoop)
    } else if normalized.contains("/winget/packages/")
        || normalized.contains("/microsoft/winget/")
        || normalized.contains("/windowsapps/")
    {
        Some(ManagedSource::Winget)
    } else if is_system_path(normalized) {
        Some(ManagedSource::System)
    } else {
        None
    }
}

fn is_system_path(normalized: &str) -> bool {
    let under_system_env = |name: &str| {
        std::env::var_os(name).is_some_and(|value| {
            let prefix = value
                .to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase();
            let prefix = prefix.trim_end_matches('/');
            !prefix.is_empty()
                && (normalized == prefix || normalized.starts_with(&format!("{prefix}/")))
        })
    };
    normalized.starts_with("/usr/")
        || normalized.starts_with("/bin/")
        || normalized.starts_with("/sbin/")
        || normalized.starts_with("/lib/")
        || normalized.starts_with("/lib64/")
        || normalized.starts_with("/opt/")
        || normalized.starts_with("/etc/")
        || normalized.starts_with("/system/")
        || normalized.starts_with("c:/program files/")
        || normalized.starts_with("c:/program files (x86)/")
        || normalized.starts_with("c:/windows/")
        || under_system_env("ProgramFiles")
        || under_system_env("ProgramFiles(x86)")
        || under_system_env("SystemRoot")
}

fn update_cache_dir() -> PathBuf {
    crate::cache::root().join("self-update")
}

fn body_cache_path(dir: &Path) -> PathBuf {
    dir.join("releases.json")
}

fn meta_cache_path(dir: &Path) -> PathBuf {
    dir.join("releases.meta.json")
}

fn update_ttl() -> Duration {
    std::env::var("PYSPACE_UPDATE_TTL_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
        .unwrap_or(DEFAULT_UPDATE_TTL)
}

fn api_url() -> String {
    std::env::var("PYSPACE_UPDATE_API_URL")
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| {
            format!("https://api.github.com/repos/{REPO_OWNER}/{REPO_NAME}/releases?per_page=100")
        })
}

fn github_token() -> Option<String> {
    ["GITHUB_TOKEN", "GH_TOKEN"].iter().find_map(|name| {
        std::env::var(name)
            .ok()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
    })
}

fn http_client() -> Result<reqwest::Client, UpdateError> {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| UpdateError::HttpClient(e.to_string()))
}

fn read_cache_meta(path: &Path) -> ReleaseCacheMeta {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_cache_atomic(path: &Path, bytes: &[u8]) -> Result<(), UpdateError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| io_err(parent, e))?;
    }
    let tmp = unique_sibling(path, "tmp");
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(source) = write_result {
        let _ = std::fs::remove_file(&tmp);
        return Err(io_err(&tmp, source));
    }
    if let Err(first) = std::fs::rename(&tmp, path) {
        if path.exists() {
            let _ = std::fs::remove_file(path);
            if let Err(source) = std::fs::rename(&tmp, path) {
                let _ = std::fs::remove_file(&tmp);
                return Err(io_err(path, source));
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
            return Err(io_err(path, first));
        }
    }
    Ok(())
}

fn parse_releases(body: &str) -> Result<Vec<Release>, UpdateError> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| UpdateError::Parse(e.to_string()))?;
    match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .map(|item| serde_json::from_value(item).map_err(|e| UpdateError::Parse(e.to_string())))
            .collect(),
        serde_json::Value::Object(_) => {
            let release =
                serde_json::from_value(value).map_err(|e| UpdateError::Parse(e.to_string()))?;
            Ok(vec![release])
        }
        _ => Err(UpdateError::Parse(
            "expected a JSON array of releases or a release object".to_string(),
        )),
    }
}

async fn fetch_releases(offline: bool) -> Result<ReleaseData, UpdateError> {
    let url = api_url();
    let cache_dir = update_cache_dir();
    let body_path = body_cache_path(&cache_dir);
    let meta_path = meta_cache_path(&cache_dir);
    let meta = read_cache_meta(&meta_path);
    let cached_body = std::fs::read_to_string(&body_path).ok();
    let cache_matches_url = meta.url.as_deref() == Some(url.as_str());

    if offline {
        let Some(body) = cached_body.filter(|_| cache_matches_url) else {
            return Err(UpdateError::OfflineCacheMissing(body_path));
        };
        let releases = parse_releases(&body)?;
        return Ok(ReleaseData {
            releases,
            from_cache: true,
            offline: true,
        });
    }

    let cached_releases = if cache_matches_url {
        cached_body
            .as_deref()
            .and_then(|body| parse_releases(body).ok())
    } else {
        None
    };
    let now = crate::cache::now_unix();
    if cache_matches_url
        && meta
            .last_checked
            .is_some_and(|checked| now.saturating_sub(checked) < update_ttl().as_secs())
        && let Some(releases) = cached_releases.clone()
    {
        return Ok(ReleaseData {
            releases,
            from_cache: true,
            offline: false,
        });
    }

    let client = http_client()?;
    let mut request = client
        .get(&url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28");
    if let Some(token) = github_token() {
        request = request.bearer_auth(token);
    }
    if cache_matches_url
        && cached_releases.is_some()
        && let Some(etag) = meta.etag.as_deref().filter(|e| !e.is_empty())
    {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }

    let response = request
        .send()
        .await
        .map_err(|source| UpdateError::Network {
            url: url.clone(),
            source,
        })?;

    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        let Some(body) = cached_body.as_deref() else {
            return Err(UpdateError::Api {
                url,
                status: 304,
                body: "server returned 304 Not Modified but no cached release metadata exists"
                    .to_string(),
            });
        };
        let releases = parse_releases(body)?;
        let updated_meta = ReleaseCacheMeta {
            etag: response
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
                .or(meta.etag),
            last_checked: Some(now),
            url: Some(url.clone()),
        };
        if let Ok(json) = serde_json::to_string_pretty(&updated_meta)
            && let Err(e) = write_cache_atomic(&meta_path, json.as_bytes())
        {
            eprintln!("warning: could not write update cache metadata: {e}");
        }
        return Ok(ReleaseData {
            releases,
            from_cache: true,
            offline: false,
        });
    }

    let status = response.status();
    if !status.is_success() {
        let status_code = status.as_u16();
        let body = read_response_text_limited(response, &url, MAX_ERROR_BODY_BYTES)
            .await
            .unwrap_or_default();
        return Err(UpdateError::Api {
            url,
            status: status_code,
            body: truncate_body(&body),
        });
    }

    let etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let body = read_response_text_limited(response, &url, MAX_API_RESPONSE_BYTES).await?;
    let releases = parse_releases(&body)?;

    if let Err(e) = write_cache_atomic(&body_path, body.as_bytes()) {
        eprintln!("warning: could not write update cache: {e}");
    }
    let new_meta = ReleaseCacheMeta {
        etag,
        last_checked: Some(now),
        url: Some(url),
    };
    if let Ok(json) = serde_json::to_string_pretty(&new_meta)
        && let Err(e) = write_cache_atomic(&meta_path, json.as_bytes())
    {
        eprintln!("warning: could not write update cache metadata: {e}");
    }

    Ok(ReleaseData {
        releases,
        from_cache: false,
        offline: false,
    })
}

async fn read_response_text_limited(
    mut response: reqwest::Response,
    url: &str,
    limit: u64,
) -> Result<String, UpdateError> {
    if let Some(length) = response.content_length()
        && length > limit
    {
        return Err(UpdateError::ResponseTooLarge {
            url: url.to_string(),
            limit,
        });
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|source| UpdateError::Network {
            url: url.to_string(),
            source,
        })?
    {
        if body.len() as u64 + chunk.len() as u64 > limit {
            return Err(UpdateError::ResponseTooLarge {
                url: url.to_string(),
                limit,
            });
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|e| {
        UpdateError::Parse(format!("response body from {url} is not valid UTF-8: {e}"))
    })
}

fn truncate_body(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.chars().count() <= 300 {
        trimmed.to_string()
    } else {
        let mut out: String = trimmed.chars().take(300).collect();
        out.push_str("...");
        out
    }
}

fn parse_tag_version(tag: &str) -> Option<Version> {
    let trimmed = tag.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    Version::parse(trimmed).ok()
}

fn select_release(releases: &[Release], channel: Channel) -> Option<SelectedRelease<'_>> {
    releases
        .iter()
        .filter_map(|release| {
            if release.draft {
                return None;
            }
            let version = parse_tag_version(&release.tag_name)?;
            let is_prerelease = release.prerelease || !version.pre.is_empty();
            if channel == Channel::Stable && is_prerelease {
                return None;
            }
            Some(SelectedRelease { version, release })
        })
        .max_by(|a, b| a.version.cmp(&b.version))
}

fn checksum_asset_for<'a>(release: &'a Release, archive_name: &str) -> Option<&'a Asset> {
    let sidecar = format!("{archive_name}.sha256");
    release
        .assets
        .iter()
        .find(|a| a.name == "SHA256SUMS")
        .or_else(|| release.assets.iter().find(|a| a.name == sidecar))
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn find_hash_for_asset(text: &str, asset_name: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        if !is_sha256_hex(hash) {
            continue;
        }
        let filename = parts.collect::<Vec<_>>().join(" ");
        let filename = filename.trim_start_matches('*').trim();
        if filename == asset_name
            || Path::new(filename).file_name().and_then(|n| n.to_str()) == Some(asset_name)
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn expected_checksum_from_file(
    text: &str,
    checksum_asset_name: &str,
    archive_name: &str,
) -> Result<String, UpdateError> {
    if let Some(hash) = find_hash_for_asset(text, archive_name) {
        return Ok(hash);
    }
    if checksum_asset_name == format!("{archive_name}.sha256") {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(token) = line.split_whitespace().find(|t| is_sha256_hex(t)) {
                return Ok(token.to_ascii_lowercase());
            }
        }
    }
    Err(UpdateError::MissingChecksumEntry {
        checksum: checksum_asset_name.to_string(),
        asset: archive_name.to_string(),
    })
}

fn sha256_file(path: &Path) -> Result<String, UpdateError> {
    use sha2::Digest;
    let mut file = std::fs::File::open(path).map_err(|e| io_err(path, e))?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| io_err(path, e))?;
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

static NONCE: AtomicU64 = AtomicU64::new(0);

fn unique_nonce() -> String {
    let counter = NONCE.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("{}-{}-{counter}", std::process::id(), nanos)
}

fn unique_sibling(path: &Path, suffix: &str) -> PathBuf {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    path.with_file_name(format!(".{name}.{}.{suffix}", unique_nonce()))
}

struct StagingDir {
    path: PathBuf,
}

impl StagingDir {
    fn new() -> Result<Self, UpdateError> {
        let base = update_cache_dir().join("staging");
        std::fs::create_dir_all(&base).map_err(|e| io_err(&base, e))?;
        let path = base.join(unique_nonce());
        std::fs::create_dir_all(&path).map_err(|e| io_err(&path, e))?;
        Ok(Self { path })
    }
}

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

async fn download_to_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<(), UpdateError> {
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|source| UpdateError::Download {
            url: url.to_string(),
            source,
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(UpdateError::DownloadStatus {
            url: url.to_string(),
            status: status.as_u16(),
        });
    }
    if let Some(length) = response.content_length()
        && length > max_bytes
    {
        return Err(UpdateError::ResponseTooLarge {
            url: url.to_string(),
            limit: max_bytes,
        });
    }
    let mut file = std::fs::File::create(dest).map_err(|e| io_err(dest, e))?;
    let mut total = 0u64;
    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(source) => {
                drop(file);
                let _ = std::fs::remove_file(dest);
                return Err(UpdateError::Download {
                    url: url.to_string(),
                    source,
                });
            }
        };
        total = total.saturating_add(chunk.len() as u64);
        if total > max_bytes {
            drop(file);
            let _ = std::fs::remove_file(dest);
            return Err(UpdateError::ResponseTooLarge {
                url: url.to_string(),
                limit: max_bytes,
            });
        }
        if let Err(e) = file.write_all(&chunk) {
            drop(file);
            let _ = std::fs::remove_file(dest);
            return Err(io_err(dest, e));
        }
    }
    if let Err(e) = file.sync_all() {
        drop(file);
        let _ = std::fs::remove_file(dest);
        return Err(io_err(dest, e));
    }
    Ok(())
}

fn archive_entry_name(target: &str) -> &'static str {
    if target.contains("windows") {
        "pyspace.exe"
    } else {
        "pyspace"
    }
}

fn copy_executable_limited<R: Read>(
    reader: &mut R,
    dest: &Path,
    entry_name: &str,
    limit: u64,
) -> Result<(), UpdateError> {
    let result = (|| -> Result<(), UpdateError> {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
            .map_err(|e| io_err(dest, e))?;
        let mut limited = (&mut *reader).take(limit.saturating_add(1));
        let copied = std::io::copy(&mut limited, &mut out)
            .map_err(|e| UpdateError::Extract(e.to_string()))?;
        if copied > limit {
            return Err(UpdateError::BinaryTooLarge {
                entry: entry_name.to_string(),
                limit,
            });
        }
        out.sync_all().map_err(|e| io_err(dest, e))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

fn extract_executable_from_tar(
    archive: &Path,
    dest: &Path,
    entry_name: &str,
) -> Result<(), UpdateError> {
    extract_executable_from_tar_limited(archive, dest, entry_name, MAX_EXECUTABLE_BYTES)
}

fn extract_executable_from_tar_limited(
    archive: &Path,
    dest: &Path,
    entry_name: &str,
    limit: u64,
) -> Result<(), UpdateError> {
    let file = std::fs::File::open(archive).map_err(|e| io_err(archive, e))?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(decoder);
    let entries = tar
        .entries()
        .map_err(|e| UpdateError::Extract(e.to_string()))?;
    let mut found = false;
    for entry in entries {
        let mut entry = entry.map_err(|e| UpdateError::Extract(e.to_string()))?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry
            .path()
            .map_err(|e| UpdateError::Extract(e.to_string()))?
            .into_owned();
        if path.file_name().and_then(|n| n.to_str()) != Some(entry_name) {
            continue;
        }
        copy_executable_limited(&mut entry, dest, entry_name, limit)?;
        found = true;
        break;
    }
    if !found {
        let _ = std::fs::remove_file(dest);
        return Err(UpdateError::BinaryNotInArchive {
            entry: entry_name.to_string(),
            archive: archive.display().to_string(),
        });
    }
    Ok(())
}

fn extract_executable_from_zip(
    archive: &Path,
    dest: &Path,
    entry_name: &str,
) -> Result<(), UpdateError> {
    extract_executable_from_zip_limited(archive, dest, entry_name, MAX_EXECUTABLE_BYTES)
}

fn extract_executable_from_zip_limited(
    archive: &Path,
    dest: &Path,
    entry_name: &str,
    limit: u64,
) -> Result<(), UpdateError> {
    let file = std::fs::File::open(archive).map_err(|e| io_err(archive, e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| UpdateError::Extract(e.to_string()))?;
    let mut found = false;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| UpdateError::Extract(e.to_string()))?;
        if !entry.is_file() {
            continue;
        }
        let Ok(entry_path) = entry.name() else {
            continue;
        };
        let matches = Path::new(entry_path.as_ref())
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(entry_name));
        if !matches {
            continue;
        }
        copy_executable_limited(&mut entry, dest, entry_name, limit)?;
        found = true;
        break;
    }
    if !found {
        let _ = std::fs::remove_file(dest);
        return Err(UpdateError::BinaryNotInArchive {
            entry: entry_name.to_string(),
            archive: archive.display().to_string(),
        });
    }
    Ok(())
}

fn extract_executable(archive: &Path, dest: &Path, target: &str) -> Result<(), UpdateError> {
    let entry_name = archive_entry_name(target);
    if archive
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(".zip"))
    {
        extract_executable_from_zip(archive, dest, entry_name)
    } else {
        extract_executable_from_tar(archive, dest, entry_name)
    }
}

fn apply_update_archive(
    archive: &Path,
    target_exe: &Path,
    target: &str,
) -> Result<(), UpdateError> {
    #[cfg(unix)]
    {
        unix_replace(archive, target_exe, target)
    }
    #[cfg(windows)]
    {
        windows_replace(archive, target_exe, target)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (archive, target_exe, target);
        Err(UpdateError::Swap {
            path: target_exe.to_path_buf(),
            reason: "unsupported platform for binary replacement".to_string(),
        })
    }
}

#[cfg(unix)]
fn unix_replace(archive: &Path, target_exe: &Path, target: &str) -> Result<(), UpdateError> {
    let parent = target_exe.parent().ok_or_else(|| UpdateError::Swap {
        path: target_exe.to_path_buf(),
        reason: "target executable has no parent directory".to_string(),
    })?;
    let file_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pyspace");
    let tmp_path = parent.join(format!(".{file_name}.{}.tmp", unique_nonce()));
    if let Err(e) = extract_executable(archive, &tmp_path, target) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    use std::os::unix::fs::PermissionsExt;
    if let Err(source) = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o755))
    {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(io_err(&tmp_path, source));
    }
    #[cfg(target_os = "macos")]
    clear_quarantine_attr(&tmp_path);
    if let Err(source) = std::fs::rename(&tmp_path, target_exe) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(UpdateError::Swap {
            path: target_exe.to_path_buf(),
            reason: format!("{source} (check write permissions on the binary directory)"),
        });
    }
    #[cfg(target_os = "macos")]
    warn_if_gatekeeper_blocks(target_exe);
    Ok(())
}

#[cfg(target_os = "macos")]
fn clear_quarantine_attr(path: &Path) {
    use std::process::{Command, Stdio};
    let probe = Command::new("/usr/bin/xattr")
        .args(["-p", "com.apple.quarantine"])
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match probe {
        Ok(output) if output.status.success() => {
            match Command::new("/usr/bin/xattr")
                .args(["-d", "com.apple.quarantine"])
                .arg(path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
            {
                Ok(status) if status.success() => {}
                Ok(status) => eprintln!(
                    "warning: could not clear com.apple.quarantine on {} (xattr exited with {status})",
                    path.display()
                ),
                Err(source) => eprintln!(
                    "warning: could not run xattr to clear com.apple.quarantine on {}: {source}",
                    path.display()
                ),
            }
        }
        Ok(_) => {}
        Err(source) => eprintln!(
            "warning: could not inspect com.apple.quarantine on {}: {source}",
            path.display()
        ),
    }
}

#[cfg(target_os = "macos")]
fn warn_if_gatekeeper_blocks(exe: &Path) {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const TIMEOUT: Duration = Duration::from_secs(5);

    let mut child = match Command::new(exe)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(source) => {
            print_gatekeeper_warning(exe, &format!("could not execute it: {source}"));
            return;
        }
    };
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if start.elapsed() >= TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(source) => {
                let _ = child.kill();
                let _ = child.wait();
                print_gatekeeper_warning(
                    exe,
                    &format!("could not wait for its version check: {source}"),
                );
                return;
            }
        }
    };
    if let Some(status) = status
        && status.success()
    {
        return;
    }

    let mut details = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf);
        details = String::from_utf8_lossy(&buf).trim().to_string();
    }
    let reason = match status {
        Some(status) => format!("exit status {status}"),
        None => format!("did not exit within {}s", TIMEOUT.as_secs()),
    };
    let reason = if details.is_empty() {
        reason
    } else {
        format!("{reason}; details: {details}")
    };
    print_gatekeeper_warning(exe, &reason);
}

#[cfg(target_os = "macos")]
fn print_gatekeeper_warning(exe: &Path, reason: &str) {
    eprintln!(
        "warning: the updated pyspace binary at {} could not be executed ({reason}). \
         macOS Gatekeeper may have blocked it. Run `xattr -d com.apple.quarantine {}` \
         or allow it in System Settings > Privacy & Security.",
        exe.display(),
        exe.display()
    );
}

#[cfg(windows)]
fn windows_replace(archive: &Path, target_exe: &Path, target: &str) -> Result<(), UpdateError> {
    let parent = target_exe.parent().ok_or_else(|| UpdateError::Swap {
        path: target_exe.to_path_buf(),
        reason: "target executable has no parent directory".to_string(),
    })?;
    let file_name = target_exe
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pyspace.exe");
    let staged_new = parent.join(format!("{file_name}.new"));
    let old_path = parent.join(format!("{file_name}.old"));
    let _ = std::fs::remove_file(&staged_new);
    if let Err(e) = extract_executable(archive, &staged_new, target) {
        let _ = std::fs::remove_file(&staged_new);
        return Err(e);
    }
    let _ = std::fs::remove_file(&old_path);
    match std::fs::rename(target_exe, &old_path) {
        Ok(()) => match std::fs::rename(&staged_new, target_exe) {
            Ok(()) => Ok(()),
            Err(source) => {
                let _ = std::fs::rename(&old_path, target_exe);
                let _ = std::fs::remove_file(&staged_new);
                Err(UpdateError::Swap {
                    path: target_exe.to_path_buf(),
                    reason: source.to_string(),
                })
            }
        },
        Err(_) => {
            if let Err(source) = spawn_windows_swap_helper(target_exe, &staged_new, &old_path) {
                let _ = std::fs::remove_file(&staged_new);
                return Err(source);
            }
            println!(
                "The running binary could not be renamed yet; a short-lived helper will finish swapping in the update after pyspace exits."
            );
            Ok(())
        }
    }
}

#[cfg(windows)]
fn spawn_windows_swap_helper(
    target_exe: &Path,
    staged_new: &Path,
    old_path: &Path,
) -> Result<(), UpdateError> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let script = "Wait-Process -Id $env:PYSPACE_SWAP_PID -ErrorAction SilentlyContinue; \
        Remove-Item -LiteralPath $env:PYSPACE_SWAP_OLD -Force -ErrorAction SilentlyContinue; \
        Move-Item -LiteralPath $env:PYSPACE_SWAP_TARGET -Destination $env:PYSPACE_SWAP_OLD -Force -ErrorAction SilentlyContinue; \
        Move-Item -LiteralPath $env:PYSPACE_SWAP_NEW -Destination $env:PYSPACE_SWAP_TARGET -Force";

    let _detached_helper = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            script,
        ])
        .env("PYSPACE_SWAP_PID", std::process::id().to_string())
        .env("PYSPACE_SWAP_TARGET", target_exe)
        .env("PYSPACE_SWAP_NEW", staged_new)
        .env("PYSPACE_SWAP_OLD", old_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(DETACHED_PROCESS | CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| UpdateError::Swap {
            path: target_exe.to_path_buf(),
            reason: format!("could not spawn detached swap helper: {e}"),
        })?;
    Ok(())
}

/// Remove stale `*.old` sidecar binaries beside the running executable.
///
/// Called from `main` after normal startup only (never during self-update,
/// where the sidecar may still be part of an in-progress swap).
pub fn cleanup_stale_old_binaries() {
    #[cfg(windows)]
    {
        if let Ok(exe) = current_executable()
            && let Some(parent) = exe.parent()
        {
            let file_name = exe
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("pyspace.exe")
                .to_string();
            prune_old_sidecars_in(parent, &file_name);
        }
    }
}

#[cfg(any(windows, test))]
fn prune_old_sidecars_in(dir: &Path, exe_file_name: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let old_exact = format!("{exe_file_name}.old");
    let stem = Path::new(exe_file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(exe_file_name);
    let prefixed = format!("{stem}.");
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.ends_with(".old") {
            continue;
        }
        if name != old_exact && !(name.starts_with(&prefixed) && name.contains(exe_file_name)) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_file() && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, prerelease: bool, draft: bool) -> Release {
        Release {
            tag_name: tag.to_string(),
            draft,
            prerelease,
            assets: Vec::new(),
        }
    }

    fn asset(name: &str) -> Asset {
        Asset {
            name: name.to_string(),
            browser_download_url: format!("https://example.test/{name}"),
        }
    }

    #[test]
    fn maps_supported_platforms_to_release_targets() {
        assert_eq!(
            target_for("linux", "x86_64"),
            Some("x86_64-unknown-linux-gnu")
        );
        assert_eq!(
            target_for("linux", "aarch64"),
            Some("aarch64-unknown-linux-gnu")
        );
        assert_eq!(target_for("macos", "x86_64"), Some("x86_64-apple-darwin"));
        assert_eq!(target_for("macos", "aarch64"), Some("aarch64-apple-darwin"));
        assert_eq!(
            target_for("windows", "x86_64"),
            Some("x86_64-pc-windows-msvc")
        );
        assert_eq!(target_for("linux", "riscv64"), None);
    }

    #[test]
    fn archive_names_follow_target_convention() {
        assert_eq!(
            archive_asset_name("x86_64-unknown-linux-gnu"),
            "pyspace-x86_64-unknown-linux-gnu.tar.gz"
        );
        assert_eq!(
            archive_asset_name("aarch64-apple-darwin"),
            "pyspace-aarch64-apple-darwin.tar.gz"
        );
        assert_eq!(
            archive_asset_name("x86_64-pc-windows-msvc"),
            "pyspace-x86_64-pc-windows-msvc.zip"
        );
    }

    #[test]
    fn target_override_validation_rejects_unsafe_values() {
        assert_eq!(
            resolve_target(Some("x86_64-unknown-linux-gnu")).unwrap(),
            "x86_64-unknown-linux-gnu"
        );
        assert!(resolve_target(Some("../bad")).is_err());
        assert!(resolve_target(Some("")).is_err());
    }

    #[test]
    fn stable_channel_filters_prereleases_and_drafts() {
        let releases = vec![
            release("v0.5.0", false, false),
            release("v0.6.0-rc.1", true, false),
            release("v0.7.0", false, true),
            release("v0.6.0-rc.2", false, false),
            release("not-a-version", false, false),
        ];
        let selected = select_release(&releases, Channel::Stable).unwrap();
        assert_eq!(selected.version, Version::parse("0.5.0").unwrap());

        let selected_rc = select_release(&releases, Channel::Rc).unwrap();
        assert_eq!(selected_rc.version, Version::parse("0.6.0-rc.2").unwrap());
    }

    #[test]
    fn stable_release_wins_over_older_rc_on_rc_channel() {
        let releases = vec![
            release("v0.5.0-rc.1", true, false),
            release("v0.5.0", false, false),
        ];
        let selected = select_release(&releases, Channel::Rc).unwrap();
        assert_eq!(selected.version, Version::parse("0.5.0").unwrap());
    }

    #[test]
    fn checksum_asset_prefers_sha256sums_then_sidecar() {
        let mut rel = release("v1.0.0", false, false);
        let archive = "pyspace-x86_64-unknown-linux-gnu.tar.gz";
        rel.assets = vec![asset(archive), asset(&format!("{archive}.sha256"))];
        assert_eq!(
            checksum_asset_for(&rel, archive).unwrap().name,
            format!("{archive}.sha256")
        );
        rel.assets.push(asset("SHA256SUMS"));
        assert_eq!(
            checksum_asset_for(&rel, archive).unwrap().name,
            "SHA256SUMS"
        );
    }

    #[test]
    fn parses_sha256sums_and_sidecar_formats() {
        let hash = "a".repeat(64);
        let archive = "pyspace-x86_64-unknown-linux-gnu.tar.gz";
        let sums = format!("{}  other.tar.gz\n{hash} *{archive}\n", "b".repeat(64));
        assert_eq!(
            expected_checksum_from_file(&sums, "SHA256SUMS", archive).unwrap(),
            hash
        );
        assert_eq!(
            expected_checksum_from_file(
                &format!("{hash}\n"),
                &format!("{archive}.sha256"),
                archive
            )
            .unwrap(),
            hash
        );
        assert_eq!(
            expected_checksum_from_file(
                &format!("{hash}  {archive}\n"),
                &format!("{archive}.sha256"),
                archive
            )
            .unwrap(),
            hash
        );
        assert!(expected_checksum_from_file("bad data", "SHA256SUMS", archive).is_err());
    }

    #[test]
    fn detects_managed_install_locations() {
        assert_eq!(
            managed_source_for_path(Path::new("/opt/homebrew/Cellar/pyspace/1.0/bin/pyspace")),
            Some(ManagedSource::Homebrew)
        );
        assert_eq!(
            managed_source_for_path(Path::new("/usr/local/Cellar/pyspace/1.0/bin/pyspace")),
            Some(ManagedSource::Homebrew)
        );
        assert_eq!(
            managed_source_for_path(Path::new("/opt/homebrew/bin/pyspace")),
            Some(ManagedSource::Homebrew)
        );
        assert_eq!(
            managed_source_for_path(Path::new("/usr/local/opt/pyspace/bin/pyspace")),
            Some(ManagedSource::Homebrew)
        );
        assert_eq!(
            managed_source_for_path(Path::new("/home/me/.cargo/bin/pyspace")),
            Some(ManagedSource::Cargo)
        );
        assert_eq!(
            managed_source_for_path(Path::new("/Users/me/.cargo/bin/pyspace")),
            Some(ManagedSource::Cargo)
        );
        assert_eq!(ManagedSource::Homebrew.command(), "brew upgrade pyspace");
        assert!(
            ManagedSource::Cargo
                .command()
                .contains("cargo install --locked")
        );
        assert_eq!(
            managed_source_for_path(Path::new("/usr/bin/pyspace")),
            Some(ManagedSource::System)
        );
        assert_eq!(
            managed_source_for_path(Path::new("/usr/local/bin/pyspace")),
            Some(ManagedSource::System)
        );
        assert_eq!(
            managed_source_for_path(Path::new(
                "C:\\Users\\me\\scoop\\apps\\pyspace\\current\\pyspace.exe"
            )),
            Some(ManagedSource::Scoop)
        );
        assert_eq!(
            managed_source_for_path(Path::new(
                "C:\\Users\\me\\AppData\\Local\\Microsoft\\WinGet\\Packages\\pyspace.exe"
            )),
            Some(ManagedSource::Winget)
        );
        assert_eq!(
            managed_source_for_path(Path::new(r"\\?\C:\Program Files\pyspace\pyspace.exe")),
            Some(ManagedSource::System)
        );
        assert_eq!(
            managed_source_for_path(Path::new(
                r"\\?\C:\Users\me\AppData\Local\Microsoft\WinGet\Packages\pyspace.exe"
            )),
            Some(ManagedSource::Winget)
        );
        assert_eq!(
            managed_source_for_path(Path::new("/home/me/.local/bin/pyspace")),
            None
        );
        assert_eq!(
            managed_source_for_path(Path::new("/home/me/proj/target/release/pyspace")),
            None
        );
    }

    #[test]
    fn prune_old_sidecars_removes_only_matching_old_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pyspace.exe"), b"bin").unwrap();
        std::fs::write(dir.path().join("pyspace.exe.old"), b"old").unwrap();
        std::fs::write(dir.path().join("other.old"), b"keep").unwrap();
        std::fs::write(dir.path().join("pyspace.exe.new"), b"keep").unwrap();
        assert_eq!(prune_old_sidecars_in(dir.path(), "pyspace.exe"), 1);
        assert!(!dir.path().join("pyspace.exe.old").exists());
        assert!(dir.path().join("pyspace.exe").exists());
        assert!(dir.path().join("other.old").exists());
        assert!(dir.path().join("pyspace.exe.new").exists());
    }

    #[test]
    fn sha256_file_matches_known_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("payload");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn tar_and_zip_extract_the_expected_executable() {
        let dir = tempfile::tempdir().unwrap();

        let payload = dir.path().join("pyspace");
        std::fs::write(&payload, b"new-tar-binary").unwrap();
        let tar_path = dir.path().join("pyspace-test.tar.gz");
        {
            let file = std::fs::File::create(&tar_path).unwrap();
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut builder = tar::Builder::new(enc);
            builder
                .append_path_with_name(&payload, "nested/pyspace")
                .unwrap();
            let enc = builder.into_inner().unwrap();
            enc.finish().unwrap();
        }
        let out_tar = dir.path().join("out-tar");
        extract_executable(&tar_path, &out_tar, "x86_64-unknown-linux-gnu").unwrap();
        assert_eq!(std::fs::read(&out_tar).unwrap(), b"new-tar-binary");

        let zip_path = dir.path().join("pyspace-test.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            writer.start_file("pyspace.exe", options).unwrap();
            writer.write_all(b"new-zip-binary").unwrap();
            writer.finish().unwrap();
        }
        let out_zip = dir.path().join("out-zip");
        extract_executable(&zip_path, &out_zip, "x86_64-pc-windows-msvc").unwrap();
        assert_eq!(std::fs::read(&out_zip).unwrap(), b"new-zip-binary");
    }

    #[test]
    fn tar_and_zip_extraction_reject_oversized_executables() {
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("pyspace");
        std::fs::write(&payload, b"0123456789abcdef").unwrap();

        let tar_path = dir.path().join("pyspace-test.tar.gz");
        {
            let file = std::fs::File::create(&tar_path).unwrap();
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut builder = tar::Builder::new(enc);
            builder.append_path_with_name(&payload, "pyspace").unwrap();
            let enc = builder.into_inner().unwrap();
            enc.finish().unwrap();
        }
        let out_tar = dir.path().join("out-tar");
        let err =
            extract_executable_from_tar_limited(&tar_path, &out_tar, "pyspace", 8).unwrap_err();
        assert!(
            matches!(err, UpdateError::BinaryTooLarge { limit: 8, .. }),
            "{err}"
        );
        assert!(!out_tar.exists());

        let zip_path = dir.path().join("pyspace-test.zip");
        {
            let file = std::fs::File::create(&zip_path).unwrap();
            let mut writer = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            writer.start_file("pyspace.exe", options).unwrap();
            writer.write_all(b"0123456789abcdef").unwrap();
            writer.finish().unwrap();
        }
        let out_zip = dir.path().join("out-zip");
        let err =
            extract_executable_from_zip_limited(&zip_path, &out_zip, "pyspace.exe", 8).unwrap_err();
        assert!(
            matches!(err, UpdateError::BinaryTooLarge { limit: 8, .. }),
            "{err}"
        );
        assert!(!out_zip.exists());
    }

    #[cfg(unix)]
    #[test]
    fn read_only_parent_is_reported_with_permission_hint() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("pyspace");
        std::fs::write(&exe, b"binary").unwrap();
        assert!(ensure_parent_writable(&exe).is_ok());

        let parent = dir.path();
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = ensure_parent_writable(&exe);
        // Restore permissions before asserting so tempdir cleanup works.
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = result.unwrap_err();
        let text = err.to_string();
        assert!(text.contains("not writable"), "{text}");
        assert!(text.contains(&exe.display().to_string()), "{text}");
        assert!(text.contains("permissions"), "{text}");
        let probe_leftovers: Vec<_> = std::fs::read_dir(parent)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name.starts_with(".pyspace-write-probe-"))
            .collect();
        assert!(probe_leftovers.is_empty(), "{probe_leftovers:?}");
    }

    #[test]
    fn cache_writes_replace_existing_files_without_leaving_temporaries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("releases.meta.json");
        write_cache_atomic(&path, b"first").unwrap();
        write_cache_atomic(&path, b"second").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"second");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn clears_com_apple_quarantine_when_set() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("pyspace");
        std::fs::write(&file, b"binary").unwrap();
        let status = std::process::Command::new("/usr/bin/xattr")
            .args(["-w", "com.apple.quarantine", "0081;00000000;test;"])
            .arg(&file)
            .status();
        if status.is_ok_and(|s| s.success()) {
            clear_quarantine_attr(&file);
            let probe = std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(&file)
                .output()
                .unwrap();
            assert!(!probe.status.success());
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_replace_swaps_binary_atomically_and_sets_mode() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("pyspace");
        std::fs::write(&target, b"old-binary").unwrap();
        let payload = dir.path().join("payload");
        std::fs::write(&payload, b"new-binary").unwrap();
        let archive = dir.path().join("pyspace-x86_64-unknown-linux-gnu.tar.gz");
        {
            let file = std::fs::File::create(&archive).unwrap();
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut builder = tar::Builder::new(enc);
            builder.append_path_with_name(&payload, "pyspace").unwrap();
            let enc = builder.into_inner().unwrap();
            enc.finish().unwrap();
        }
        apply_update_archive(&archive, &target, "x86_64-unknown-linux-gnu").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new-binary");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                name.ends_with(".tmp")
            })
            .collect();
        assert!(leftovers.is_empty());
    }
}
