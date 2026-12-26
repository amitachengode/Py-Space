//! Install standalone CPython builds from
//! [python-build-standalone](https://github.com/astral-sh/python-build-standalone)
//! into a pyspace-managed directory.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{PythonError, Version, query};

const RELEASES_API: &str =
    "https://api.github.com/repos/astral-sh/python-build-standalone/releases/latest";

/// Root for pyspace-managed interpreters:
/// `$XDG_DATA_HOME/pyspace/python` or `~/.local/share/pyspace/python`.
pub fn install_root() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))
                .map(|h| PathBuf::from(h).join(".local/share"))
        })
        .unwrap_or_else(|| PathBuf::from("."))
        .join("pyspace/python")
}

fn unique_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    format!(
        "{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn http_client() -> Result<reqwest::Client, PythonError> {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(15))
        .user_agent(concat!("pyspace/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| PythonError::Download(e.to_string()))
}

/// A parsed version request: `3`, `3.12`, or `3.12.1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spec {
    Major(u32),
    Minor(u32, u32),
    Patch(u32, u32, u32),
}

/// Parse `major[.minor[.patch]]` — anything else returns `None`.
pub fn parse_spec(s: &str) -> Option<Spec> {
    let parts: Vec<u32> = s
        .trim()
        .split('.')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    match parts.as_slice() {
        [a] => Some(Spec::Major(*a)),
        [a, b] => Some(Spec::Minor(*a, *b)),
        [a, b, c] => Some(Spec::Patch(*a, *b, *c)),
        _ => None,
    }
}

fn spec_matches(spec: Spec, v: &Version) -> bool {
    match spec {
        Spec::Major(a) => v.major == a,
        Spec::Minor(a, b) => v.major == a && v.minor == b,
        Spec::Patch(a, b, c) => v.major == a && v.minor == b && v.patch == c,
    }
}

/// Host triple used in asset names, e.g. `x86_64-unknown-linux-gnu`.
fn target_triple() -> Result<&'static str, PythonError> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        (os, arch) => Err(PythonError::UnsupportedPlatform(format!("{os}/{arch}"))),
    }
}

#[derive(Debug, Deserialize)]
struct Release {
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

/// Extract `(version, is_install_only)` candidates from an asset name
/// like `cpython-3.12.11+20250612-x86_64-unknown-linux-gnu-install_only.tar.gz`.
fn parse_asset_name(name: &str) -> Option<(Version, bool)> {
    let rest = name.strip_prefix("cpython-")?;
    let (version_str, tail) = rest.split_once('+')?;
    let install_only = tail.ends_with("-install_only.tar.gz");
    let mut it = version_str.split('.');
    let version = Version {
        major: it.next()?.parse().ok()?,
        minor: it.next()?.parse().ok()?,
        patch: it.next()?.parse().ok()?,
    };
    Some((version, install_only))
}

/// Pick the newest `install_only` asset matching `spec` for this host.
fn pick_asset<'a>(spec: Spec, assets: &'a [Asset], target: &str) -> Option<&'a Asset> {
    assets
        .iter()
        .filter(|a| {
            parse_asset_name(&a.name)
                .is_some_and(|(v, only)| only && spec_matches(spec, &v) && a.name.contains(target))
        })
        .max_by_key(|a| parse_asset_name(&a.name).map(|(v, _)| v))
}

const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Download `url` to `dest` with a simple progress bar.
async fn download_file(url: &str, dest: &Path, label: &str) -> Result<(), PythonError> {
    let client = http_client()?;
    let mut resp = client
        .get(url)
        .timeout(std::time::Duration::from_secs(600))
        .send()
        .await
        .map_err(|e| PythonError::Download(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(PythonError::Download(format!(
            "HTTP {} for {}",
            resp.status(),
            url
        )));
    }
    let expected_len = resp.content_length();
    if expected_len.is_some_and(|len| len > MAX_ARCHIVE_BYTES) {
        return Err(PythonError::Download(format!(
            "{label}: archive is larger than the {MAX_ARCHIVE_BYTES}-byte limit"
        )));
    }

    use std::io::IsTerminal;
    let pb = indicatif::ProgressBar::new(expected_len.unwrap_or(0));
    pb.set_style(
        indicatif::ProgressStyle::with_template(
            "{msg:<24}{bar:30.green/black.bright} {bytes}/{total_bytes} {bytes_per_sec} ETA {eta}",
        )
        .unwrap_or_else(|_| indicatif::ProgressStyle::default_bar())
        .progress_chars("--"),
    );
    pb.set_message(label.to_string());
    if !std::io::stderr().is_terminal() {
        pb.set_draw_target(indicatif::ProgressDrawTarget::hidden());
    }

    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| PythonError::Io {
            path: parent.to_path_buf(),
            source: e,
        })?;
    }
    let mut out = std::fs::File::create(dest).map_err(|e| PythonError::Io {
        path: dest.to_path_buf(),
        source: e,
    })?;
    let mut downloaded = 0u64;
    loop {
        let chunk = match resp.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) => break,
            Err(e) => {
                drop(out);
                pb.finish_and_clear();
                let _ = std::fs::remove_file(dest);
                return Err(PythonError::Download(e.to_string()));
            }
        };
        if let Err(e) = std::io::Write::write_all(&mut out, &chunk) {
            drop(out);
            pb.finish_and_clear();
            let _ = std::fs::remove_file(dest);
            return Err(PythonError::Io {
                path: dest.to_path_buf(),
                source: e,
            });
        }
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        if downloaded > MAX_ARCHIVE_BYTES {
            drop(out);
            pb.finish_and_clear();
            let _ = std::fs::remove_file(dest);
            return Err(PythonError::Download(format!(
                "{label}: archive is larger than the {MAX_ARCHIVE_BYTES}-byte limit"
            )));
        }
        pb.set_position(downloaded);
    }
    pb.finish_and_clear();
    if let Some(expected) = expected_len
        && downloaded != expected
    {
        let _ = std::fs::remove_file(dest);
        return Err(PythonError::Download(format!(
            "{label}: incomplete download (expected {expected} bytes, got {downloaded})"
        )));
    }
    eprintln!("[{}] {label} ({downloaded} bytes)", crate::ui::ok("+"));
    Ok(())
}

/// True when `path` is relative with at least one normal component and
/// contains no root, prefix, or `..` parts that could escape a destination.
fn is_safe_rel(path: &Path) -> bool {
    let mut has_normal = false;
    for component in path.components() {
        match component {
            std::path::Component::Normal(_) => has_normal = true,
            std::path::Component::CurDir => {}
            _ => return false,
        }
    }
    has_normal
}

const MAX_ARCHIVE_ENTRIES: usize = 100_000;

/// Extract a `.tar.gz` python-build-standalone archive into `dest`.
/// The archive's top-level `python/` directory is stripped so `dest`
/// directly contains `bin/`, `lib/`, etc.
fn extract_archive(archive: &Path, dest: &Path) -> Result<(), PythonError> {
    extract_archive_limited(archive, dest, MAX_EXTRACTED_BYTES, MAX_ARCHIVE_ENTRIES)
}

fn extract_archive_limited(
    archive: &Path,
    dest: &Path,
    max_bytes: u64,
    max_entries: usize,
) -> Result<(), PythonError> {
    let file = std::fs::File::open(archive).map_err(|e| PythonError::Io {
        path: archive.to_path_buf(),
        source: e,
    })?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(gz);
    let mut extracted_bytes = 0u64;
    let mut entries = 0usize;
    for entry in tar
        .entries()
        .map_err(|e| PythonError::Extract(e.to_string()))?
    {
        entries += 1;
        if entries > max_entries {
            return Err(PythonError::Extract(format!(
                "archive contains more than {max_entries} entries"
            )));
        }
        let mut entry = entry.map_err(|e| PythonError::Extract(e.to_string()))?;
        let path = entry
            .path()
            .map_err(|e| PythonError::Extract(e.to_string()))?
            .into_owned();
        // Strip the leading "python/" component, then reject anything
        // that could escape `dest` (absolute paths, `..` — tar-slip).
        let rel = match path.strip_prefix("python/") {
            Ok(r) => r.to_path_buf(),
            Err(_) => continue, // cpython test data etc. outside python/
        };
        if !is_safe_rel(&rel) {
            continue;
        }
        let out = dest.join(&rel);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent).map_err(|e| PythonError::Io {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() {
            // tar stores the target in linkname, not file contents.
            // Only relative, `..`-free targets are allowed — an absolute
            // or escaping symlink would let later entries write outside
            // the install dir.
            if let Ok(Some(target)) = entry.link_name().map(|n| n.map(|c| c.into_owned()))
                && target.is_relative()
                && is_safe_rel(&target)
            {
                #[cfg(unix)]
                {
                    let _ = std::fs::remove_file(&out);
                    let _ = std::os::unix::fs::symlink(&target, &out);
                }
            }
            continue;
        }
        if entry_type.is_dir() {
            std::fs::create_dir_all(&out).map_err(|e| PythonError::Io {
                path: out.clone(),
                source: e,
            })?;
        } else if entry_type.is_file() {
            let mut f = std::fs::File::create(&out).map_err(|e| PythonError::Io {
                path: out.clone(),
                source: e,
            })?;
            let remaining = max_bytes.saturating_sub(extracted_bytes);
            let mut limited = std::io::Read::take(&mut entry, remaining.saturating_add(1));
            let copied = std::io::copy(&mut limited, &mut f).map_err(|e| PythonError::Io {
                path: out.clone(),
                source: e,
            })?;
            if copied > remaining {
                drop(f);
                let _ = std::fs::remove_file(&out);
                return Err(PythonError::Extract(format!(
                    "archive expands beyond the {max_bytes}-byte limit"
                )));
            }
            extracted_bytes += copied;
            // Preserve the executable bit — File::create yields 0644.
            #[cfg(unix)]
            if let Ok(mode) = entry.header().mode() {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode & 0o777));
            }
        }
        // Skip hard links and special files; standalone Python archives
        // only need regular files, directories, and relative symlinks.
    }
    Ok(())
}

/// Install the newest standalone CPython matching `spec`. Returns the
/// interpreter path inside the managed install root.
pub async fn install(spec: Spec) -> Result<super::Interpreter, PythonError> {
    let target = target_triple()?;
    const MAX_RELEASE_JSON: u64 = 16 * 1024 * 1024;

    let mut release_resp = http_client()?
        .get(RELEASES_API)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| PythonError::Download(e.to_string()))?
        .error_for_status()
        .map_err(|e| PythonError::Download(e.to_string()))?;
    if release_resp
        .content_length()
        .is_some_and(|len| len > MAX_RELEASE_JSON)
    {
        return Err(PythonError::Download(
            "release metadata response is too large".into(),
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = release_resp
        .chunk()
        .await
        .map_err(|e| PythonError::Download(e.to_string()))?
    {
        if body.len() as u64 + chunk.len() as u64 > MAX_RELEASE_JSON {
            return Err(PythonError::Download(
                "release metadata response is too large".into(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    let release: Release =
        serde_json::from_slice(&body).map_err(|e| PythonError::Download(e.to_string()))?;

    let asset = pick_asset(spec, &release.assets, target)
        .ok_or_else(|| PythonError::NoBuild(spec_version_hint(spec).to_string()))?;
    let (version, _) = parse_asset_name(&asset.name).unwrap();

    let root = install_root();
    std::fs::create_dir_all(&root).map_err(|e| PythonError::Io {
        path: root.clone(),
        source: e,
    })?;
    // Already installed?
    let dest_dir = root.join(format!("cpython-{}", version));
    if let Some(bin) = managed_python_path(&dest_dir) {
        let (implementation, v) = query(&bin)?;
        return Ok(super::Interpreter {
            path: bin,
            version: v,
            implementation,
        });
    }

    let suffix = unique_suffix();
    let tmp = root.join(format!(".tmp-download-{suffix}.tar.gz"));
    let stage = root.join(format!(".staging-{suffix}"));
    if let Err(e) = download_file(&asset.browser_download_url, &tmp, &asset.name).await {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    let extracted = std::fs::create_dir_all(&stage)
        .map_err(|e| PythonError::Io {
            path: stage.clone(),
            source: e,
        })
        .and_then(|_| extract_archive(&tmp, &stage));
    let _ = std::fs::remove_file(&tmp);
    if let Err(e) = extracted {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(e);
    }

    if dest_dir.exists() {
        std::fs::remove_dir_all(&dest_dir).map_err(|e| PythonError::Io {
            path: dest_dir.clone(),
            source: e,
        })?;
    }
    if let Err(e) = std::fs::rename(&stage, &dest_dir) {
        let _ = std::fs::remove_dir_all(&stage);
        return Err(PythonError::Io {
            path: dest_dir,
            source: e,
        });
    }

    let bin = managed_python_path(&dest_dir).ok_or_else(|| {
        PythonError::Extract(format!(
            "installed Python is missing an interpreter executable under {}",
            dest_dir.display()
        ))
    })?;
    let (implementation, v) = query(&bin)?;
    Ok(super::Interpreter {
        path: bin,
        version: v,
        implementation,
    })
}

/// Interpreter path inside a pyspace-managed install directory (host layout).
fn managed_python_path(dir: &Path) -> Option<PathBuf> {
    super::managed_python_candidates(dir)
        .into_iter()
        .find(|p| p.is_file())
}

/// Remove pyspace-managed interpreters matching `spec`.
///
/// Only directories under [`install_root`] named `cpython-*` are ever
/// touched — system, pyenv, and uv interpreters cannot be uninstalled
/// through pyspace. Returns the removed install dirs.
pub fn uninstall(spec: Spec) -> Result<Vec<PathBuf>, PythonError> {
    let root = install_root();
    let mut removed = Vec::new();
    let entries = match std::fs::read_dir(&root) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(removed),
        Err(e) => {
            return Err(PythonError::Io {
                path: root,
                source: e,
            });
        }
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if !name.starts_with("cpython-") || !dir.is_dir() {
            continue;
        }
        let Some(bin) = managed_python_path(&dir) else {
            continue;
        };
        let Ok((_, v)) = query(&bin) else { continue };
        if !spec_matches(spec, &v) {
            continue;
        }
        std::fs::remove_dir_all(&dir).map_err(|e| PythonError::Io {
            path: dir.clone(),
            source: e,
        })?;
        removed.push(dir);
    }
    Ok(removed)
}

fn spec_version_hint(spec: Spec) -> String {
    match spec {
        Spec::Major(a) => format!("{a}.x"),
        Spec::Minor(a, b) => format!("{a}.{b}.x"),
        Spec::Patch(a, b, c) => format!("{a}.{b}.{c}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_specs() {
        assert_eq!(parse_spec("3"), Some(Spec::Major(3)));
        assert_eq!(parse_spec("3.12"), Some(Spec::Minor(3, 12)));
        assert_eq!(parse_spec("3.12.1"), Some(Spec::Patch(3, 12, 1)));
        assert_eq!(parse_spec("3.12.x"), None);
        assert_eq!(parse_spec(""), None);
    }

    #[test]
    fn safe_rel_rejects_escapes() {
        assert!(is_safe_rel(Path::new("bin/python3")));
        assert!(is_safe_rel(Path::new("./lib/x.so")));
        assert!(!is_safe_rel(Path::new("../evil")));
        assert!(!is_safe_rel(Path::new("a/../../x")));
        assert!(!is_safe_rel(Path::new("/abs/path")));
        assert!(!is_safe_rel(Path::new(".")));
        assert!(!is_safe_rel(Path::new("")));
    }

    #[test]
    fn extract_archive_enforces_limits() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("py.tar.gz");
        {
            let f = std::fs::File::create(&archive).unwrap();
            let enc = flate2::write::GzEncoder::new(f, flate2::Compression::default());
            let mut tw = tar::Builder::new(enc);
            let data = b"0123456789abcdef";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tw.append_data(&mut header, "python/bin/python3", &data[..])
                .unwrap();
            let data2 = b"abc";
            let mut header2 = tar::Header::new_gnu();
            header2.set_size(data2.len() as u64);
            header2.set_mode(0o644);
            header2.set_cksum();
            tw.append_data(&mut header2, "python/lib/x.py", &data2[..])
                .unwrap();
            tw.finish().unwrap();
        }
        let dest = dir.path().join("out");
        std::fs::create_dir_all(&dest).unwrap();
        let err = extract_archive_limited(&archive, &dest, 8, 10).unwrap_err();
        assert!(err.to_string().contains("expands beyond"), "{err}");
        let dest2 = dir.path().join("out-entries");
        std::fs::create_dir_all(&dest2).unwrap();
        let err = extract_archive_limited(&archive, &dest2, 1024, 1).unwrap_err();
        assert!(err.to_string().contains("more than 1 entries"), "{err}");
    }

    #[test]
    fn asset_name_parsing() {
        let name = "cpython-3.12.11+20250612-x86_64-unknown-linux-gnu-install_only.tar.gz";
        let (v, only) = parse_asset_name(name).unwrap();
        assert_eq!(
            v,
            Version {
                major: 3,
                minor: 12,
                patch: 11
            }
        );
        assert!(only);
        assert!(
            parse_asset_name(
                "cpython-3.12.11+20250612-x86_64-unknown-linux-gnu-pgo+lto-full.tar.gz"
            )
            .is_some()
        );
        assert!(parse_asset_name("random-file.tar.gz").is_none());
    }

    #[test]
    fn spec_matching() {
        let v = Version {
            major: 3,
            minor: 12,
            patch: 11,
        };
        assert!(spec_matches(Spec::Major(3), &v));
        assert!(spec_matches(Spec::Minor(3, 12), &v));
        assert!(spec_matches(Spec::Patch(3, 12, 11), &v));
        assert!(!spec_matches(Spec::Patch(3, 12, 10), &v));
        assert!(!spec_matches(Spec::Minor(3, 13), &v));
    }

    #[test]
    fn picks_newest_matching_asset() {
        let assets = vec![
            Asset {
                name: "cpython-3.12.10+20250101-x86_64-unknown-linux-gnu-install_only.tar.gz"
                    .into(),
                browser_download_url: String::new(),
            },
            Asset {
                name: "cpython-3.12.11+20250612-x86_64-unknown-linux-gnu-install_only.tar.gz"
                    .into(),
                browser_download_url: String::new(),
            },
            Asset {
                name: "cpython-3.13.1+20250612-x86_64-unknown-linux-gnu-install_only.tar.gz".into(),
                browser_download_url: String::new(),
            },
            Asset {
                name: "cpython-3.12.11+20250612-aarch64-unknown-linux-gnu-install_only.tar.gz"
                    .into(),
                browser_download_url: String::new(),
            },
        ];
        let picked = pick_asset(Spec::Minor(3, 12), &assets, "x86_64-unknown-linux-gnu").unwrap();
        assert!(picked.name.contains("3.12.11"));
        assert!(pick_asset(Spec::Minor(3, 14), &assets, "x86_64-unknown-linux-gnu").is_none());
    }
}
