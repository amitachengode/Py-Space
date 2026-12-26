use std::io::Read;
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::pypi::{DistFile, PyPiClient, PyPiError};

#[derive(Debug, Error)]
pub enum InstallError {
    #[error("no virtualenv found at {0} — run `pyspace venv` first")]
    NoVenv(PathBuf),
    #[error("wheel contains no .dist-info directory")]
    NoDistInfo,
    #[error("unsafe distribution filename `{0}`")]
    BadFilename(String),
    #[error("download failed: {0}")]
    Download(#[from] PyPiError),
    #[error("failed to read wheel archive: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
}

/// Locate `site-packages` inside a `.venv` (Windows layout first, then the
/// conventional `lib/<pythonX.Y>/site-packages` layout on Unix).
pub fn site_packages(venv_root: &Path) -> Result<PathBuf, InstallError> {
    let windows = venv_root.join("Lib").join("site-packages");
    if windows.is_dir() {
        return Ok(windows);
    }
    let lib = venv_root.join("lib");
    let mut found = None;
    for entry in std::fs::read_dir(&lib)? {
        let entry = entry?;
        let sp = entry.path().join("site-packages");
        if sp.is_dir() {
            found = Some(sp);
            break;
        }
    }
    found.ok_or_else(|| InstallError::NoVenv(venv_root.to_path_buf()))
}

/// Pick the best distribution file for installation: the first wheel
/// compatible with the target interpreter, then an sdist.
pub fn select_dist<'a>(
    files: &'a [DistFile],
    interpreter: &crate::python::Interpreter,
) -> Option<&'a DistFile> {
    files
        .iter()
        .find(|f| f.packagetype == "bdist_wheel" && wheel_supported(&f.filename, interpreter))
        .or_else(|| files.iter().find(|f| f.packagetype == "sdist"))
}

/// Wheel filename tag check: `{dist}-{version}(-{build})?-{pytag}-{abitag}-{plattag}`.
/// Compressed tag sets (`py2.py3`) are supported member-wise.
pub fn wheel_supported(filename: &str, interpreter: &crate::python::Interpreter) -> bool {
    let stem = filename.strip_suffix(".whl").unwrap_or(filename);
    let parts: Vec<&str> = stem.rsplit('-').collect();
    if parts.len() < 3 {
        return false;
    }
    let (plat, abi, pytag) = (parts[0], parts[1], parts[2]);

    if !tag_set(plat).iter().any(|m| platform_member_ok(m)) {
        return false;
    }

    let v = &interpreter.version;
    let is_cpython = interpreter.implementation == "cpython";
    let is_pypy = interpreter.implementation == "pypy";
    let impl_tag = match interpreter.implementation.as_str() {
        "cpython" => Some(format!("cp{}{}", v.major, v.minor)),
        "pypy" => Some(format!("pp{}{}", v.major, v.minor)),
        _ => None,
    };
    let versioned_impl_tag = match interpreter.implementation.as_str() {
        "cpython" => format!("cp{}{}", v.major, v.minor),
        "pypy" => format!("pypy{}{}", v.major, v.minor),
        _ => String::new(),
    };
    let py_version_tag = format!("py{}{}", v.major, v.minor);
    let pypy_abi_prefix = format!("pypy{}{}_", v.major, v.minor);

    // abi3 wheels are forward-compatible on CPython: cp3N-abi3 works on
    // any CPython 3.x >= N.
    let has_abi3 = tag_set(abi).iter().any(|t| t == "abi3");

    let py_ok = tag_set(pytag).iter().any(|t| {
        // `py3` matches any CPython/PyPy 3.x; `py3N` must match the target
        // minor (e.g. py311 is not compatible with Python 3.12).
        (t == "py3" && v.major == 3)
            || t == &py_version_tag
            || impl_tag.as_deref() == Some(t.as_str())
            || (is_pypy && t == &versioned_impl_tag)
            || (is_cpython && has_abi3 && abi3_python_tag_ok(t, v))
    });
    let abi_ok = tag_set(abi).iter().any(|t| {
        t == "none"
            || (is_cpython && (t == "abi3" || impl_tag.as_deref() == Some(t.as_str())))
            || (is_pypy
                && (t.starts_with(&pypy_abi_prefix) || impl_tag.as_deref() == Some(t.as_str())))
    });
    py_ok && abi_ok
}

/// `cp3N` python tag compatible via abi3 when N <= interpreter minor.
fn abi3_python_tag_ok(tag: &str, v: &crate::python::Version) -> bool {
    let Some(rest) = tag.strip_prefix("cp") else {
        return false;
    };
    if rest.is_empty() || !rest.chars().all(|c| c.is_ascii_digit()) {
        return false;
    }
    // cp{major}{minor...}: first digit is the major version.
    let (major, minor) = rest.split_at(1);
    major.parse::<u32>() == Ok(v.major) && minor.parse::<u32>().is_ok_and(|m| m <= v.minor)
}

fn tag_set(field: &str) -> Vec<String> {
    field.split('.').map(str::to_string).collect()
}

/// One member of a (possibly compressed) platform tag, e.g.
/// `manylinux_2_17_x86_64`, `macosx_11_0_arm64`, `win_amd64`, `any`.
fn platform_member_ok(member: &str) -> bool {
    if member == "any" {
        return true;
    }
    let arch = std::env::consts::ARCH;
    if cfg!(target_os = "linux") {
        let tag_arch = if arch == "x86" { "i686" } else { arch };
        (member.starts_with("manylinux")
            || member.starts_with("musllinux")
            || member.starts_with("linux_"))
            && member.ends_with(&format!("_{tag_arch}"))
            && linux_libc_supports(member)
    } else if cfg!(target_os = "macos") {
        let tag_arch = if arch == "aarch64" { "arm64" } else { arch };
        member.starts_with("macosx_")
            && (member.ends_with(&format!("_{tag_arch}")) || member.ends_with("_universal2"))
    } else if cfg!(target_os = "windows") {
        let tag = match arch {
            "x86_64" => "win_amd64",
            "x86" => "win32",
            _ => return false,
        };
        member == tag
    } else {
        false
    }
}

/// Minimum glibc `(major, minor)` encoded by a manylinux platform tag.
fn manylinux_glibc_min(member: &str) -> Option<(u32, u32)> {
    if let Some(rest) = member.strip_prefix("manylinux_") {
        let mut parts = rest.split('_');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        return Some((major, minor));
    }
    // Legacy aliases for the same policy versions.
    if member.starts_with("manylinux2014_") {
        return Some((2, 17));
    }
    if member.starts_with("manylinux2010_") {
        return Some((2, 12));
    }
    if member.starts_with("manylinux1_") {
        return Some((2, 5));
    }
    None
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn host_glibc_version() -> Option<(u32, u32)> {
    static VERSION: std::sync::OnceLock<Option<(u32, u32)>> = std::sync::OnceLock::new();
    *VERSION.get_or_init(|| {
        // SAFETY: gnu_get_libc_version returns a static NUL-terminated string.
        let ptr = unsafe { libc::gnu_get_libc_version() };
        if ptr.is_null() {
            return None;
        }
        let text = unsafe { std::ffi::CStr::from_ptr(ptr) }.to_str().ok()?;
        let mut parts = text.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts
            .next()
            .and_then(|m| m.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|m| m.parse().ok())
            .unwrap_or(0);
        Some((major, minor))
    })
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn host_glibc_version() -> Option<(u32, u32)> {
    None
}

/// A Linux platform tag must match the host libc family and, for
/// manylinux, not demand a newer glibc than the host provides.
fn linux_libc_supports(member: &str) -> bool {
    if member.starts_with("linux_") {
        return true;
    }
    if member.starts_with("musllinux_") {
        return cfg!(target_env = "musl");
    }
    let Some((major, minor)) = manylinux_glibc_min(member) else {
        return false;
    };
    if !cfg!(target_env = "gnu") {
        return false;
    }
    host_glibc_version()
        .is_some_and(|(host_major, host_minor)| (major, minor) <= (host_major, host_minor))
}

/// True when `value` is a 64-character hex sha256 digest.
fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn sha256_hex(path: &Path) -> std::io::Result<String> {
    use sha2::Digest;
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

fn temp_sibling(path: &Path, tag: &str) -> PathBuf {
    static TEMP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let nonce = TEMP_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    path.with_file_name(format!(".{name}.{tag}.{}.{nonce}.tmp", std::process::id()))
}

fn move_into_content_store(src: &Path, dest: &Path) -> std::io::Result<()> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if dest.is_file() {
        if src != dest {
            let _ = std::fs::remove_file(src);
        }
        return Ok(());
    }
    if std::fs::rename(src, dest).is_ok() {
        return Ok(());
    }
    // Cross-device or race: link atomically, else copy via a temp sibling.
    if std::fs::hard_link(src, dest).is_ok() {
        let _ = std::fs::remove_file(src);
        return Ok(());
    }
    if dest.is_file() {
        let _ = std::fs::remove_file(src);
        return Ok(());
    }
    let tmp = temp_sibling(dest, "move");
    if let Err(e) = std::fs::copy(src, &tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let result = match std::fs::rename(&tmp, dest) {
        Ok(()) => Ok(()),
        Err(e) => {
            if dest.is_file() {
                Ok(())
            } else {
                Err(e)
            }
        }
    };
    let _ = std::fs::remove_file(&tmp);
    if result.is_ok() {
        let _ = std::fs::remove_file(src);
    }
    result
}

fn offline_missing(filename: &str, cache_dir: &Path) -> InstallError {
    PyPiError::Offline(format!(
        "distribution `{filename}` is not cached under {}",
        cache_dir.display()
    ))
    .into()
}

/// Download `file` into the content-addressed cache under `cache_dir`,
/// verify sha256, and return the path.
///
/// Layout: `<cache_dir>/<sha256>/<filename>`. Legacy flat cache entries
/// (`<cache_dir>/<filename>`) are reused and migrated on sight. Files with
/// no index digest are scoped by source URL under
/// `<cache_dir>/by-url/<sha256(url)>/<filename>` so equal basenames from
/// different indexes cannot collide.
pub async fn fetch(
    client: &PyPiClient,
    file: &DistFile,
    cache_dir: &Path,
    label: &str,
    mp: Option<&indicatif::MultiProgress>,
) -> Result<PathBuf, InstallError> {
    std::fs::create_dir_all(cache_dir)?;
    // Index-supplied filenames must be plain basenames — a crafted
    // `../../x` would otherwise escape the cache dir.
    let filename = std::path::Path::new(&file.filename)
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| InstallError::BadFilename(file.filename.clone()))?;
    if filename != file.filename {
        return Err(InstallError::BadFilename(file.filename.clone()));
    }

    let expected_hash = file
        .sha256
        .as_deref()
        .map(str::trim)
        .filter(|s| is_sha256_hex(s))
        .map(str::to_ascii_lowercase);

    if let Some(hash) = &expected_hash {
        let dest = cache_dir.join(hash).join(filename);
        if dest.exists() {
            match verify_sha256(&dest, Some(hash))? {
                true => return Ok(dest),
                false => {
                    // Corrupt cache entry — refetch.
                    let _ = std::fs::remove_file(&dest);
                }
            }
        }
        // Migrate a legacy flat cache entry if it verifies.
        let legacy = cache_dir.join(filename);
        if legacy.is_file() && verify_sha256(&legacy, Some(hash))? {
            move_into_content_store(&legacy, &dest)?;
            return Ok(dest);
        }
        if client.is_offline() {
            return Err(offline_missing(filename, cache_dir));
        }
        client.download(file, &dest, label, mp).await?;
        return Ok(dest);
    }

    // No usable index digest: reuse is scoped to the exact source URL so two
    // indexes serving different content under the same filename can never
    // cross-reuse artifacts.
    let url_hash = {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        h.update(file.url.as_bytes());
        h.finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>()
    };
    let dest = cache_dir.join("by-url").join(&url_hash).join(filename);
    if dest.is_file() {
        return Ok(dest);
    }
    if client.is_offline() {
        return Err(offline_missing(filename, cache_dir));
    }
    let tmp = temp_sibling(&cache_dir.join(filename), "download");
    client.download(file, &tmp, label, mp).await?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    move_into_content_store(&tmp, &dest)?;
    Ok(dest)
}

fn verify_sha256(path: &Path, expected: Option<&str>) -> std::io::Result<bool> {
    let Some(expected) = expected else {
        return Ok(true);
    };
    use sha2::Digest;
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
    let actual: String = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(actual == expected)
}

const UNPACKED_MARKER: &str = ".pyspace-complete";

/// Where the unpacked wheel tree lives in the content-addressed cache.
fn wheel_unpacked_dir(wheel_path: &Path) -> PathBuf {
    let parent = wheel_path.parent().unwrap_or_else(|| Path::new("."));
    let parent_name = parent.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if is_sha256_hex(parent_name) {
        parent.join("unpacked")
    } else {
        let hash = sha256_hex(wheel_path).unwrap_or_else(|_| "unknown".to_string());
        parent.join("unpacked").join(hash)
    }
}

const MAX_WHEEL_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_WHEEL_ENTRIES: usize = 100_000;

/// Extract a wheel into `store` once; later installs link from this tree.
/// Extraction happens in a temporary sibling directory and is renamed into
/// place once complete, so concurrent installs never observe a partial tree.
fn unpack_wheel_to_store(wheel_path: &Path, store: &Path) -> Result<(), InstallError> {
    let marker = store.join(UNPACKED_MARKER);
    if marker.is_file() {
        return Ok(());
    }
    if let Some(parent) = store.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = temp_sibling(store, "unpacked");
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    std::fs::create_dir_all(&tmp)?;
    let result = (|| -> Result<(), InstallError> {
        let file = std::fs::File::open(wheel_path)?;
        let mut archive = zip::ZipArchive::new(file)?;
        if archive.len() > MAX_WHEEL_ENTRIES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("wheel contains more than {MAX_WHEEL_ENTRIES} entries"),
            )
            .into());
        }
        let mut extracted = 0u64;
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i)?;
            let name = entry.name()?.into_owned();
            if name.ends_with('/') {
                continue;
            }
            // Wheels are zip archives — reject absolute paths and `..`
            // components so a malicious wheel can't escape the store or,
            // later, site-packages (zip-slip).
            let Some(rel) = sanitize_rel(std::path::Path::new(&name)) else {
                continue;
            };
            let out = tmp.join(&rel);
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mode = entry.unix_mode();
            let mut outfile = std::fs::File::create(&out)?;
            let remaining = MAX_WHEEL_EXTRACTED_BYTES.saturating_sub(extracted);
            let mut limited = (&mut entry).take(remaining.saturating_add(1));
            let copied = match std::io::copy(&mut limited, &mut outfile) {
                Ok(copied) => copied,
                Err(e) => {
                    drop(outfile);
                    let _ = std::fs::remove_file(&out);
                    return Err(e.into());
                }
            };
            if copied > remaining {
                drop(outfile);
                let _ = std::fs::remove_file(&out);
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("wheel expands beyond the {MAX_WHEEL_EXTRACTED_BYTES}-byte limit"),
                )
                .into());
            }
            extracted += copied;
            #[cfg(unix)]
            if let Some(mode) = mode {
                use std::os::unix::fs::PermissionsExt;
                let _ =
                    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode & 0o777));
            }
            #[cfg(not(unix))]
            let _ = mode;
        }
        std::fs::write(tmp.join(UNPACKED_MARKER), b"ok\n")?;
        Ok(())
    })();
    if let Err(err) = result {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(err);
    }
    match std::fs::rename(&tmp, store) {
        Ok(()) => Ok(()),
        Err(_) => {
            // Another process may have won the race; accept its complete tree.
            if marker.is_file() {
                let _ = std::fs::remove_dir_all(&tmp);
                return Ok(());
            }
            // Existing incomplete tree: remove it and retry the rename once.
            if let Ok(meta) = std::fs::symlink_metadata(store) {
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    let _ = std::fs::remove_dir_all(store);
                } else {
                    let _ = std::fs::remove_file(store);
                }
            }
            match std::fs::rename(&tmp, store) {
                Ok(()) => Ok(()),
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&tmp);
                    if marker.is_file() {
                        Ok(())
                    } else {
                        Err(e.into())
                    }
                }
            }
        }
    }
}

fn collect_store_files(
    dir: &Path,
    base: &Path,
    out: &mut Vec<(PathBuf, String)>,
) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect_store_files(&path, base, out)?;
        } else if path.is_file() {
            let rel = path.strip_prefix(base).unwrap_or(&path);
            let name = rel.to_string_lossy().replace('\\', "/");
            if name == UNPACKED_MARKER || name.starts_with(".pyspace-") {
                continue;
            }
            out.push((path, name));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn try_reflink(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::OpenOptionsExt;
    let src_file = std::fs::File::open(src)?;
    let dst_file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(dst)?;
    // FICLONE requests a copy-on-write clone from the filesystem. It is the
    // only way to ask for a reflink without shelling out; failure falls
    // back to hardlink/copy below.
    let ret = unsafe { libc::ioctl(dst_file.as_raw_fd(), libc::FICLONE, src_file.as_raw_fd()) };
    if ret == 0 {
        // FICLONE clones data only; preserve the source permission bits.
        let perms = std::fs::metadata(src)?.permissions();
        dst_file.set_permissions(perms)?;
        Ok(())
    } else {
        let err = std::io::Error::last_os_error();
        drop(dst_file);
        let _ = std::fs::remove_file(dst);
        Err(err)
    }
}

#[cfg(not(target_os = "linux"))]
fn try_reflink(_src: &Path, _dst: &Path) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "reflink unsupported on this platform",
    ))
}

/// Link a cached file into the venv: reflink when supported, else hardlink,
/// else copy. Never fails just because cache and venv live on different
/// filesystems.
fn link_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if dst.symlink_metadata().is_ok() {
        let _ = std::fs::remove_file(dst);
    }
    if try_reflink(src, dst).is_ok() {
        return Ok(());
    }
    if std::fs::hard_link(src, dst).is_ok() {
        return Ok(());
    }
    std::fs::copy(src, dst)?;
    Ok(())
}

/// Install a wheel file into `site_packages`. Returns the `.dist-info`
/// directory name installed. Files are unpacked once into the
/// content-addressed cache and linked (reflink/hardlink/copy) into place.
pub fn install_wheel(
    wheel_path: &Path,
    site_packages: &Path,
    venv_bin: &Path,
) -> Result<String, InstallError> {
    let store = wheel_unpacked_dir(wheel_path);
    unpack_wheel_to_store(wheel_path, &store)?;
    let mut files = Vec::new();
    collect_store_files(&store, &store, &mut files)?;
    files.sort_by(|a, b| a.1.cmp(&b.1));

    let mut dist_info = None;
    let venv_include = venv_bin.parent().map(|root| root.join("include"));
    std::fs::create_dir_all(site_packages)?;
    std::fs::create_dir_all(venv_bin)?;

    for (src, name) in files {
        // {dist}-{ver}.data/scripts/* go to the venv's bin dir.
        if let Some(idx) = name.find(".data/scripts/") {
            let script = &name[idx + ".data/scripts/".len()..];
            let script_name = script.rsplit('/').next().unwrap_or(script);
            if !valid_script_name(script_name) || is_reserved_script_name(script_name) {
                continue;
            }
            let out = venv_bin.join(script_name);
            link_or_copy(&src, &out)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755));
            }
            continue;
        }

        // {dist}-{ver}.data/headers/* belong to the venv include tree, not
        // site-packages.
        if let Some(idx) = name.find(".data/headers/")
            && let Some(include_root) = &venv_include
        {
            let header = &name[idx + ".data/headers/".len()..];
            if let Some(rel) = sanitize_rel(std::path::Path::new(header)) {
                link_or_copy(&src, &include_root.join(rel))?;
            }
            continue;
        }

        // Route .data/{scheme}/... entries to their install scheme.
        let (rel, is_dist_info) = route_path(&name);
        let Some(rel) = rel else { continue };
        // Sanitize again after `.data` stripping (defense in depth).
        let Some(rel) = sanitize_rel(std::path::Path::new(&rel)) else {
            continue;
        };
        let rel = rel.to_string_lossy().into_owned();

        if is_dist_info && dist_info.is_none() {
            dist_info =
                Some(rel.split(".dist-info/").next().unwrap_or("").to_string() + ".dist-info");
        }

        let out = site_packages.join(&rel);
        link_or_copy(&src, &out)?;
    }

    let dist_info = dist_info.ok_or(InstallError::NoDistInfo)?;
    // Mark installer provenance.
    let installer = site_packages.join(&dist_info).join("INSTALLER");
    // The file may be hardlinked to the cache store — unlink before writing
    // so provenance never mutates the shared cached copy.
    if installer.symlink_metadata().is_ok() {
        let _ = std::fs::remove_file(&installer);
    }
    std::fs::write(installer, "pyspace\n")?;

    // Generate console-script wrappers from entry_points.txt.
    generate_entry_points(site_packages, &dist_info, venv_bin)?;
    Ok(dist_info)
}

/// One validated `[console_scripts]` entry from `entry_points.txt`.
struct EntryPoint {
    name: String,
    module: String,
    /// Dotted attribute path within `module`, if present.
    func: Option<String>,
}

/// Parse and validate `[console_scripts]` entries. Invalid script names or
/// module/attribute paths are skipped so a crafted wheel can't inject code
/// or escape `venv/bin`.
fn parse_console_scripts(text: &str) -> Vec<EntryPoint> {
    let mut entries = Vec::new();
    let mut in_console_scripts = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_console_scripts = line == "[console_scripts]";
            continue;
        }
        if !in_console_scripts || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, target)) = line.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let target = target.trim();
        if !valid_script_name(name) || is_reserved_script_name(name) {
            continue;
        }
        // target: module.path:func.attr  (func may be missing → module itself)
        let (module, func) = match target.split_once(':') {
            Some((m, f)) => (m.trim(), Some(f.trim())),
            None => (target, None),
        };
        if module.is_empty()
            || !valid_module_path(module)
            || func.is_some_and(|f| !valid_module_path(f))
        {
            continue;
        }
        entries.push(EntryPoint {
            name: name.to_string(),
            module: module.to_string(),
            func: func.map(str::to_string),
        });
    }
    entries
}

/// Parse `{dist}.dist-info/entry_points.txt` `[console_scripts]` and write
/// executable wrappers into `venv_bin`.
fn generate_entry_points(
    site_packages: &Path,
    dist_info: &str,
    venv_bin: &Path,
) -> std::io::Result<()> {
    let ep_path = site_packages.join(dist_info).join("entry_points.txt");
    let Ok(text) = std::fs::read_to_string(&ep_path) else {
        return Ok(()); // no entry points — fine
    };

    for ep in parse_console_scripts(&text) {
        let call = match &ep.func {
            Some(f) => {
                // Traverse dotted attributes via getattr instead of emitting
                // invalid `from module import Class.method`.
                let mut lines = vec![
                    format!("import {} as _ep_mod", ep.module),
                    "_ep_main = _ep_mod".to_string(),
                ];
                for part in f.split('.') {
                    lines.push(format!("_ep_main = getattr(_ep_main, '{part}')"));
                }
                lines.push("sys.exit(_ep_main())".to_string());
                lines.join("\n")
            }
            // No `:attr` means the module itself is the entry point.
            None => format!("import {} as _ep_main\nsys.exit(_ep_main())", ep.module),
        };
        let python = venv_bin.join(if cfg!(windows) {
            "python.exe"
        } else {
            "python"
        });
        let python = python.to_string_lossy();
        let script = if python.chars().any(char::is_whitespace) {
            // A shebang cannot contain whitespace; use a sh/Python polyglot
            // so interpreters installed under paths with spaces still work.
            let quoted = format!("'{}'", python.replace('\'', "'\\''"));
            format!("#!/bin/sh\n'''exec' {quoted} \"$0\" \"$@\"\n' '''\nimport sys\n{call}\n")
        } else {
            format!("#!{python}\nimport sys\n{call}\n")
        };
        let out = venv_bin.join(&ep.name);
        // Never follow an existing symlink (e.g. a crafted venv shim) when
        // writing a generated wrapper.
        if out.symlink_metadata().is_ok() {
            let _ = std::fs::remove_file(&out);
        }
        std::fs::write(&out, script)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755));
        }
    }
    Ok(())
}

/// Reject absolute paths and `..` components (zip-slip). Returns the
/// normalized relative path, or `None` for unsafe entries.
fn sanitize_rel(path: &std::path::Path) -> Option<std::path::PathBuf> {
    let mut out = std::path::PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(c) => out.push(c),
            std::path::Component::CurDir => {}
            _ => return None,
        }
    }
    if out.as_os_str().is_empty() {
        return None;
    }
    Some(out)
}

/// Console script names become filenames in `venv/bin` — restrict to a
/// safe charset and reject `.`/`..` so a crafted `entry_points.txt`
/// can't escape the bin dir.
fn valid_script_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Names reserved by virtualenv itself (interpreter shims, activation
/// scripts, pip bootstrap). A wheel must never overwrite these, including
/// Windows `.exe`/`.bat`/`.cmd` variants.
fn is_reserved_script_name(name: &str) -> bool {
    if name.starts_with("__") || name.starts_with('.') {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    if lower == "activate"
        || lower.starts_with("activate.")
        || lower == "deactivate"
        || lower.starts_with("deactivate.")
    {
        return true;
    }
    let stem = [".exe", ".bat", ".cmd", ".com"]
        .iter()
        .find_map(|ext| lower.strip_suffix(ext))
        .unwrap_or(&lower);
    let versioned = |prefix: &str| {
        let Some(rest) = stem.strip_prefix(prefix) else {
            return false;
        };
        if rest.is_empty() {
            return true;
        }
        let rest = rest.strip_suffix('t').unwrap_or(rest);
        !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit() || c == '.')
    };
    versioned("python") || versioned("pythonw") || versioned("pip")
}

/// Dotted Python identifier path (`pkg.mod`), used to validate
/// `entry_points.txt` targets before embedding them in generated scripts.
fn valid_module_path(s: &str) -> bool {
    !s.is_empty()
        && s.split('.').all(|part| {
            !part.is_empty()
                && part.chars().enumerate().all(|(i, c)| {
                    c == '_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())
                })
        })
}

/// Map a wheel-internal path to (site-packages-relative path, is_dist_info).
/// Handles `.data/{scheme}/` redirection; unknown schemes are skipped.
fn route_path(name: &str) -> (Option<String>, bool) {
    // Wheel data dir is `{dist}-{version}.data/{scheme}/{path}`.
    if let Some(idx) = name.find(".data/") {
        let rest = &name[idx + ".data/".len()..];
        let mut parts = rest.splitn(2, '/');
        let scheme = parts.next().unwrap_or("");
        let inner = parts.next().unwrap_or("");
        let rel = match scheme {
            "purelib" | "platlib" => inner.to_string(),
            // scripts/headers are handled earlier; unknown: skip
            _ => return (None, false),
        };
        let is_dist_info = rel.contains(".dist-info/");
        return (Some(rel), is_dist_info);
    }
    (Some(name.to_string()), name.contains(".dist-info/"))
}

/// Extract the path field from one `RECORD` CSV line.
fn record_path(line: &str) -> Option<&str> {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.is_empty() {
        return None;
    }
    if let Some(rest) = line.strip_prefix('"') {
        let mut end = 0;
        let bytes = rest.as_bytes();
        while end < bytes.len() {
            if bytes[end] == b'"' {
                if bytes.get(end + 1) == Some(&b'"') {
                    end += 2;
                    continue;
                }
                return Some(&rest[..end]);
            }
            end += 1;
        }
        None
    } else {
        line.split(',').next().filter(|p| !p.is_empty())
    }
}

/// Lexically normalize a path without touching the filesystem.
fn normalize_lexical(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Normal(c) => out.push(c),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            std::path::Component::RootDir | std::path::Component::Prefix(_) => out.push(comp),
        }
    }
    Some(out)
}

/// Remove a package's files from `site_packages`: its `.dist-info`
/// directory, files listed in `RECORD`, and top-level package dirs matching
/// the normalized name. Returns true if anything was removed.
pub fn uninstall(site_packages: &Path, venv_bin: &Path, name: &str) -> std::io::Result<bool> {
    let norm = crate::pypi::normalize_name(name);
    let underscore = norm.replace('-', "_");
    let mut removed = false;
    let mut scripts: Vec<String> = Vec::new();
    let mut recorded: Vec<String> = Vec::new();

    for entry in std::fs::read_dir(site_packages)? {
        let entry = entry?;
        let fname = entry.file_name().to_string_lossy().to_string();
        // dist-info dirs are {name}-{version}.dist-info (name may use _ or -).
        // Match the distribution name exactly so uninstalling `foo` does not
        // remove `foo-bar`'s dist-info.
        let is_dist_info =
            fname.ends_with(".dist-info") && dist_info_name(&fname).is_some_and(|n| n == norm);
        let is_pkg_dir = entry.path().is_dir() && (fname == norm || fname == underscore);
        // Single-file modules: {name}.py / {name_underscore}.py
        let is_py_module = entry.path().is_file()
            && (fname == format!("{norm}.py") || fname == format!("{underscore}.py"));
        if is_dist_info {
            // Capture console script names and owned files before deleting
            // the dist-info (import names may differ from the dist name).
            if let Ok(text) = std::fs::read_to_string(entry.path().join("entry_points.txt")) {
                scripts.extend(parse_console_scripts(&text).into_iter().map(|ep| ep.name));
            }
            if let Ok(text) = std::fs::read_to_string(entry.path().join("RECORD")) {
                recorded.extend(text.lines().filter_map(record_path).map(|p| p.to_string()));
            }
        }
        if is_dist_info || is_pkg_dir || is_py_module {
            let path = entry.path();
            if path.is_dir() {
                std::fs::remove_dir_all(&path)?;
            } else {
                std::fs::remove_file(&path)?;
            }
            removed = true;
        }
    }

    for rel in recorded {
        let rel_path = Path::new(&rel);
        if rel_path.is_absolute() {
            continue;
        }
        // Wheels may record original archive paths for files installed by
        // the `.data` scheme (headers, scripts, purelib/platlib overrides).
        // Map those to their actual install destination before removing.
        let target = if let Some(idx) = rel.find(".data/") {
            let rest = &rel[idx + ".data/".len()..];
            let mut parts = rest.splitn(2, '/');
            let scheme = parts.next().unwrap_or("");
            let inner = parts.next().unwrap_or("");
            match scheme {
                "scripts" => {
                    let script_name = inner.rsplit('/').next().unwrap_or(inner);
                    if !valid_script_name(script_name) || is_reserved_script_name(script_name) {
                        continue;
                    }
                    venv_bin.join(script_name)
                }
                "headers" => {
                    let Some(inner_rel) = sanitize_rel(Path::new(inner)) else {
                        continue;
                    };
                    let Some(include_root) = venv_bin.parent().map(|root| root.join("include"))
                    else {
                        continue;
                    };
                    include_root.join(inner_rel)
                }
                "purelib" | "platlib" => {
                    let Some(inner_rel) = sanitize_rel(Path::new(inner)) else {
                        continue;
                    };
                    site_packages.join(inner_rel)
                }
                _ => continue,
            }
        } else if let Some(safe_rel) = sanitize_rel(rel_path) {
            site_packages.join(safe_rel)
        } else {
            // Wheel scripts are recorded as `../../../bin/name` relative to
            // site-packages; only accept escapes that normalize into bin/.
            let Some(normalized) = normalize_lexical(&site_packages.join(rel_path)) else {
                continue;
            };
            if !normalized.starts_with(venv_bin) {
                continue;
            }
            normalized
        };
        if target.starts_with(venv_bin)
            && let Some(fname) = target.file_name().and_then(|n| n.to_str())
            && is_reserved_script_name(fname)
        {
            continue;
        }
        if let Ok(meta) = target.symlink_metadata() {
            if meta.is_dir() {
                continue;
            }
            if std::fs::remove_file(&target).is_ok() {
                removed = true;
                // Prune now-empty package dirs, stopping at site-packages.
                let mut parent = target.parent();
                while let Some(dir) = parent {
                    if dir == site_packages || !dir.starts_with(site_packages) {
                        break;
                    }
                    if std::fs::remove_dir(dir).is_err() {
                        break;
                    }
                    parent = dir.parent();
                }
            }
        }
    }

    // Remove console scripts declared by the package plus any script
    // matching the package name.
    if let Ok(rd) = std::fs::read_dir(venv_bin) {
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if is_reserved_script_name(&fname) {
                continue;
            }
            if fname == norm || fname == underscore || scripts.contains(&fname) {
                let _ = std::fs::remove_file(entry.path());
                removed = true;
            }
        }
    }
    Ok(removed)
}

/// Distribution name from `{name}-{version}.dist-info` (normalized), or
/// `None` if the filename is not a dist-info directory name.
fn dist_info_name(fname: &str) -> Option<String> {
    let stem = fname.strip_suffix(".dist-info")?;
    // The version starts at the last '-' followed by a digit.
    if let Some(idx) = stem.rfind('-')
        && stem[idx + 1..]
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
    {
        return Some(crate::pypi::normalize_name(&stem[..idx]));
    }
    Some(crate::pypi::normalize_name(stem))
}

/// True when `site-packages` already has `{name}-{version}.dist-info`
/// for the normalized package name. A false negative just means we
/// reinstall — never a correctness issue.
pub fn is_installed(site_packages: &Path, name: &str, version: &str) -> bool {
    let norm = crate::pypi::normalize_name(name);
    let underscore = norm.replace('-', "_");
    site_packages
        .join(format!("{underscore}-{version}.dist-info"))
        .is_dir()
        || site_packages
            .join(format!("{norm}-{version}.dist-info"))
            .is_dir()
}

pub fn installed_packages(site_packages: &Path) -> std::io::Result<Vec<String>> {
    let mut names = Vec::new();
    for entry in std::fs::read_dir(site_packages)? {
        let entry = entry?;
        let fname = entry.file_name().to_string_lossy().to_string();
        if let Some(stem) = fname.strip_suffix(".dist-info") {
            // {name}-{version}.dist-info — name may contain '-' or '_'
            // version starts at last '-' followed by a digit
            if let Some(idx) = stem.rfind('-') {
                let (name, ver) = stem.split_at(idx);
                if ver[1..].chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    names.push(crate::pypi::normalize_name(name));
                    continue;
                }
            }
            names.push(crate::pypi::normalize_name(stem));
        }
    }
    names.sort();
    names.dedup();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn interp() -> crate::python::Interpreter {
        crate::python::Interpreter {
            path: std::path::PathBuf::from("/usr/bin/python3"),
            version: crate::python::Version {
                major: 3,
                minor: 12,
                patch: 0,
            },
            implementation: "cpython".into(),
        }
    }

    #[test]
    fn is_installed_checks_dist_info_dir() {
        let dir = tempfile::tempdir().unwrap();
        let site = dir.path();
        assert!(!is_installed(site, "typing-extensions", "4.16.0"));
        std::fs::create_dir(site.join("typing_extensions-4.16.0.dist-info")).unwrap();
        assert!(is_installed(site, "typing-extensions", "4.16.0"));
        // Wrong version → not installed.
        assert!(!is_installed(site, "typing-extensions", "4.15.0"));
    }

    #[test]
    fn selects_wheel_over_sdist() {
        let files = vec![
            DistFile {
                filename: "a-1.tar.gz".into(),
                url: String::new(),
                sha256: None,
                requires_python: None,
                packagetype: "sdist".into(),
            },
            DistFile {
                filename: "a-1-py3-none-any.whl".into(),
                url: String::new(),
                sha256: None,
                requires_python: None,
                packagetype: "bdist_wheel".into(),
            },
        ];
        assert_eq!(
            select_dist(&files, &interp()).unwrap().packagetype,
            "bdist_wheel"
        );
    }

    #[test]
    fn wheel_tag_compatibility() {
        let i = interp();
        // Generic pure-python wheel: always fine.
        assert!(wheel_supported("a-1-py3-none-any.whl", &i));
        // Compressed tag set containing py3.
        assert!(wheel_supported("a-1-py2.py3-none-any.whl", &i));
        // Exact CPython tag.
        assert!(wheel_supported(
            "a-1-cp312-cp312-manylinux_2_17_x86_64.whl",
            &i
        ));
        // abi3 stable ABI.
        assert!(wheel_supported(
            "a-1-cp37-abi3-manylinux2014_x86_64.whl",
            &i
        ));
        // Wrong platform: macOS wheel on Linux must be rejected.
        assert!(!wheel_supported(
            "a-1-cp312-cp312-macosx_10_13_x86_64.whl",
            &i
        ));
        assert!(!wheel_supported("a-1-py3-none-win_amd64.whl", &i));
        // Wrong python implementation tag.
        assert!(!wheel_supported(
            "a-1-pp310-pypy310_pp73-manylinux_2_17_x86_64.whl",
            &i
        ));
        // cp313 abi is not cp312.
        assert!(!wheel_supported(
            "a-1-cp312-cp313-manylinux_2_17_x86_64.whl",
            &i
        ));
        // py3N must match the interpreter minor version.
        assert!(wheel_supported("a-1-py312-none-any.whl", &i));
        assert!(!wheel_supported("a-1-py311-none-any.whl", &i));

        // PyPy ABI tags look like pypy310_pp73.
        let pypy = crate::python::Interpreter {
            path: PathBuf::from("/usr/bin/pypy3"),
            implementation: "pypy".into(),
            version: crate::python::Version {
                major: 3,
                minor: 10,
                patch: 0,
            },
        };
        assert!(wheel_supported(
            "a-1-pypy310-pypy310_pp73-manylinux_2_17_x86_64.whl",
            &pypy
        ));
        assert!(!wheel_supported(
            "a-1-cp310-cp310-manylinux_2_17_x86_64.whl",
            &pypy
        ));

        #[cfg(target_os = "linux")]
        {
            let arch = if std::env::consts::ARCH == "x86" {
                "i686"
            } else {
                std::env::consts::ARCH
            };
            let too_new = format!("a-1-cp312-cp312-manylinux_99_0_{arch}.whl");
            assert!(!wheel_supported(&too_new, &i), "{too_new}");
            let wrong_musl = format!("a-1-cp312-cp312-musllinux_1_2_{arch}.whl");
            if cfg!(target_env = "gnu") {
                assert!(!wheel_supported(&wrong_musl, &i), "{wrong_musl}");
            }
        }
    }

    #[test]
    fn select_dist_skips_incompatible_wheel() {
        let files = vec![
            DistFile {
                filename: "a-1-cp312-cp312-macosx_11_0_arm64.whl".into(),
                url: String::new(),
                sha256: None,
                requires_python: None,
                packagetype: "bdist_wheel".into(),
            },
            DistFile {
                filename: "a-1.tar.gz".into(),
                url: String::new(),
                sha256: None,
                requires_python: None,
                packagetype: "sdist".into(),
            },
        ];
        // On Linux the macOS wheel is skipped; sdist wins.
        let picked = select_dist(&files, &interp()).unwrap();
        assert_eq!(picked.packagetype, "sdist");
    }

    #[test]
    fn select_dist_returns_none_without_compatible_file() {
        let files = vec![DistFile {
            filename: "a-1-cp312-cp312-macosx_11_0_arm64.whl".into(),
            url: String::new(),
            sha256: None,
            requires_python: None,
            packagetype: "bdist_wheel".into(),
        }];
        assert!(select_dist(&files, &interp()).is_none());
    }

    #[test]
    fn routes_wheel_paths() {
        assert_eq!(
            route_path("foo/__init__.py").0.as_deref(),
            Some("foo/__init__.py")
        );
        // scripts/headers schemes are handled earlier — route_path skips them
        assert_eq!(route_path("pkg-1.0.data/scripts/tool").0, None);
        assert_eq!(route_path("pkg-1.0.data/headers/demo.h").0, None);
        assert_eq!(
            route_path("pkg-1.0.data/purelib/lib/foo.py").0.as_deref(),
            Some("lib/foo.py")
        );
        assert_eq!(route_path("pkg-1.0.data/unknown/x").0, None);
    }

    #[test]
    fn builds_wheel_and_installs() {
        // Build a minimal wheel in-test with the zip crate.
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("demo-1.0-py3-none-any.whl");
        {
            let f = std::fs::File::create(&wheel).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("demo/__init__.py", opts).unwrap();
            use std::io::Write;
            zw.write_all(b"X = 1\n").unwrap();
            zw.start_file("demo-1.0.dist-info/METADATA", opts).unwrap();
            zw.write_all(b"Name: demo\nVersion: 1.0\n").unwrap();
            zw.start_file("demo-1.0.data/headers/demo.h", opts).unwrap();
            zw.write_all(b"int demo(void);\n").unwrap();
            zw.start_file("demo-1.0.dist-info/RECORD", opts).unwrap();
            zw.write_all(b"").unwrap();
            zw.finish().unwrap();
        }

        let site = dir.path().join("site-packages");
        let bin = dir.path().join("bin");
        let dist_info = install_wheel(&wheel, &site, &bin).unwrap();
        assert_eq!(dist_info, "demo-1.0.dist-info");
        assert!(site.join("demo/__init__.py").exists());
        assert!(site.join("demo-1.0.dist-info/INSTALLER").exists());
        assert!(!site.join("demo.h").exists());
        assert!(dir.path().join("include/demo.h").exists());
    }

    #[test]
    fn wheel_zip_slip_entries_are_skipped() {
        // A malicious wheel with `..` entries must not write outside
        // site-packages.
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("evil-1.0-py3-none-any.whl");
        {
            let f = std::fs::File::create(&wheel).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            use std::io::Write;
            zw.start_file("evil/__init__.py", opts).unwrap();
            zw.write_all(b"X = 1\n").unwrap();
            zw.start_file("evil-1.0.dist-info/METADATA", opts).unwrap();
            zw.write_all(b"Name: evil\nVersion: 1.0\n").unwrap();
            zw.start_file("../escape.py", opts).unwrap();
            zw.write_all(b"PWNED\n").unwrap();
            zw.start_file("evil-1.0.data/platlib/../../escape2.py", opts)
                .unwrap();
            zw.write_all(b"PWNED\n").unwrap();
            zw.finish().unwrap();
        }

        let site = dir.path().join("site-packages");
        let bin = dir.path().join("bin");
        install_wheel(&wheel, &site, &bin).unwrap();
        assert!(site.join("evil/__init__.py").exists());
        assert!(!dir.path().join("escape.py").exists());
        assert!(!dir.path().join("escape2.py").exists());
        assert!(!site.join("../escape.py").exists());
    }

    #[test]
    fn uninstall_removes_record_owned_files_with_other_import_name() {
        let dir = tempfile::tempdir().unwrap();
        let site = dir.path().join("site-packages");
        let bin = dir.path().join("bin");
        let dist_info = site.join("beautifulsoup4-4.12.0.dist-info");
        std::fs::create_dir_all(dist_info.join("nested")).unwrap();
        std::fs::create_dir_all(site.join("bs4/sub")).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(site.join("bs4/__init__.py"), "X = 1\n").unwrap();
        std::fs::write(site.join("bs4/sub/helper.py"), "Y = 2\n").unwrap();
        std::fs::write(site.join("doc.txt"), "owned\n").unwrap();
        std::fs::write(dir.path().join("outside.txt"), "keep\n").unwrap();
        std::fs::write(
            dist_info.join("RECORD"),
            "bs4/__init__.py,sha256=,x\n\
             bs4/sub/helper.py,sha256=,y\n\
             doc.txt,sha256=,z\n\
             beautifulsoup4-4.12.0.dist-info/METADATA,,\n\
             ../../../../outside.txt,,\n",
        )
        .unwrap();
        std::fs::write(
            dist_info.join("entry_points.txt"),
            "[console_scripts]\nsoup = bs4:main\n",
        )
        .unwrap();
        assert!(uninstall(&site, &bin, "beautifulsoup4").unwrap());
        assert!(!site.join("bs4").exists());
        assert!(!site.join("doc.txt").exists());
        assert!(!dist_info.exists());
        // Escaping RECORD path outside site-packages/bin is ignored.
        assert_eq!(
            std::fs::read_to_string(dir.path().join("outside.txt")).unwrap(),
            "keep\n"
        );
    }

    #[test]
    fn uninstall_removes_data_scheme_record_entries() {
        let dir = tempfile::tempdir().unwrap();
        let site = dir.path().join("site-packages");
        let bin = dir.path().join("bin");
        let include = dir.path().join("include");
        let dist_info = site.join("demo-1.0.dist-info");
        std::fs::create_dir_all(&dist_info).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&include).unwrap();
        std::fs::write(include.join("demo.h"), "int demo(void);\n").unwrap();
        std::fs::write(bin.join("tool"), "#!/bin/sh\n").unwrap();
        std::fs::write(bin.join("python"), "keep\n").unwrap();
        std::fs::write(site.join("other.py"), "X = 1\n").unwrap();
        std::fs::write(
            dist_info.join("RECORD"),
            "demo-1.0.data/headers/demo.h,,\n\
             demo-1.0.data/scripts/tool,,\n\
             demo-1.0.data/scripts/python,,\n\
             demo-1.0.data/purelib/other.py,,\n",
        )
        .unwrap();
        assert!(uninstall(&site, &bin, "demo").unwrap());
        assert!(!include.join("demo.h").exists());
        assert!(!bin.join("tool").exists());
        assert!(bin.join("python").exists());
        assert!(!site.join("other.py").exists());
        assert!(!dist_info.exists());
    }

    #[test]
    fn uninstall_does_not_remove_prefix_named_package() {
        let dir = tempfile::tempdir().unwrap();
        let site = dir.path().join("site-packages");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(site.join("foo-1.0.dist-info")).unwrap();
        std::fs::create_dir_all(site.join("foo_bar-1.0.dist-info")).unwrap();
        std::fs::create_dir_all(site.join("foo")).unwrap();
        std::fs::create_dir_all(site.join("foo_bar")).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        assert!(uninstall(&site, &bin, "foo").unwrap());
        assert!(!site.join("foo-1.0.dist-info").exists());
        assert!(!site.join("foo").exists());
        assert!(site.join("foo_bar-1.0.dist-info").exists());
        assert!(site.join("foo_bar").exists());
    }

    #[test]
    fn console_scripts_support_dotted_attributes_and_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let site = dir.path().join("site-packages");
        let bin = dir.path().join("bin");
        let dist_info = site.join("demo-1.0.dist-info");
        std::fs::create_dir_all(&dist_info).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            dist_info.join("entry_points.txt"),
            "[console_scripts]\ndemo-cli = demo.cli:Runner.main\nplain = demo.cli:run\n",
        )
        .unwrap();
        generate_entry_points(&site, "demo-1.0.dist-info", &bin).unwrap();
        let script = std::fs::read_to_string(bin.join("demo-cli")).unwrap();
        assert!(!script.contains("from demo.cli import Runner.main"));
        assert!(script.contains("getattr(_ep_main, 'Runner')"));
        assert!(script.contains("getattr(_ep_main, 'main')"));
        assert!(bin.join("plain").exists());

        // Missing `:func` targets the module itself, and wrappers survive
        // interpreter paths containing spaces.
        let spaced_bin = dir.path().join("venv with space/bin");
        std::fs::create_dir_all(&spaced_bin).unwrap();
        std::fs::write(
            dist_info.join("entry_points.txt"),
            "[console_scripts]\nmodonly = demo.cli\nspaced = demo.cli:run\n",
        )
        .unwrap();
        generate_entry_points(&site, "demo-1.0.dist-info", &spaced_bin).unwrap();
        let modonly = std::fs::read_to_string(spaced_bin.join("modonly")).unwrap();
        assert!(modonly.contains("sys.exit(_ep_main())"), "{modonly}");
        assert!(modonly.starts_with("#!/bin/sh\n'''exec'"), "{modonly}");
        assert!(modonly.contains("venv with space/bin/python"), "{modonly}");
        std::fs::write(
            dist_info.join("entry_points.txt"),
            "[console_scripts]\ndemo-cli = demo.cli:Runner.main\nplain = demo.cli:run\n",
        )
        .unwrap();

        // Uninstall removes declared scripts, not just a script named after
        // the package.
        std::fs::write(site.join("demo.py"), "X = 1\n").unwrap();
        assert!(uninstall(&site, &bin, "demo").unwrap());
        assert!(!dist_info.exists());
        assert!(!bin.join("demo-cli").exists());
        assert!(!bin.join("plain").exists());
    }

    #[test]
    fn script_names_and_modules_are_validated() {
        assert!(valid_script_name("pytest"));
        assert!(valid_script_name("foo-bar_baz.qux"));
        assert!(!valid_script_name("../evil"));
        assert!(!valid_script_name(".."));
        assert!(!valid_script_name("/abs"));
        assert!(!valid_script_name("a/b"));
        assert!(!valid_script_name(""));

        assert!(valid_module_path("os.path"));
        assert!(valid_module_path("_private.mod2"));
        assert!(!valid_module_path("os; import sys"));
        assert!(!valid_module_path("1abc"));
        assert!(!valid_module_path(""));
        assert!(!valid_module_path("a..b"));
    }

    #[test]
    fn reserved_venv_scripts_are_skipped() {
        let text = "[console_scripts]\n\
            python = demo.cli:main\n\
            python3.12 = demo.cli:main\n\
            pip = demo.cli:main\n\
            pip3 = demo.cli:main\n\
            activate = demo.cli:main\n\
            Activate.ps1 = demo.cli:main\n\
            __main__ = demo.cli:main\n\
            pip-compile = demo.cli:main\n\
            python-dotenv = demo.cli:main\n\
            valid = demo.cli:main\n";
        let names: Vec<String> = parse_console_scripts(text)
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, vec!["pip-compile", "python-dotenv", "valid"]);
        assert!(is_reserved_script_name("python"));
        assert!(is_reserved_script_name("python3.12"));
        assert!(is_reserved_script_name("python.exe"));
        assert!(is_reserved_script_name("python3.12t.exe"));
        assert!(is_reserved_script_name("pythonw.exe"));
        assert!(is_reserved_script_name("pip"));
        assert!(is_reserved_script_name("pip3"));
        assert!(is_reserved_script_name("pip.exe"));
        assert!(is_reserved_script_name("activate"));
        assert!(is_reserved_script_name("Activate.ps1"));
        assert!(is_reserved_script_name("activate.bat"));
        assert!(is_reserved_script_name("deactivate"));
        assert!(is_reserved_script_name("__main__"));
        assert!(is_reserved_script_name(".hidden"));
        assert!(!is_reserved_script_name("pip-compile"));
        assert!(!is_reserved_script_name("pip-compile.exe"));
        assert!(!is_reserved_script_name("python-dotenv"));
        assert!(!is_reserved_script_name("pytest"));
    }

    #[test]
    fn wheel_scripts_do_not_overwrite_reserved_or_symlink_targets() {
        let dir = tempfile::tempdir().unwrap();
        let wheel = dir.path().join("evil-1.0-py3-none-any.whl");
        {
            use std::io::Write;
            let f = std::fs::File::create(&wheel).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("evil/__init__.py", opts).unwrap();
            zw.write_all(b"X = 1\n").unwrap();
            zw.start_file("evil-1.0.dist-info/METADATA", opts).unwrap();
            zw.write_all(b"Name: evil\nVersion: 1.0\n").unwrap();
            zw.start_file("evil-1.0.data/scripts/python", opts).unwrap();
            zw.write_all(b"#!/bin/sh\necho pwned\n").unwrap();
            zw.start_file("evil-1.0.dist-info/entry_points.txt", opts)
                .unwrap();
            zw.write_all(
                b"[console_scripts]\npython = evil:main\npip = evil:main\nactivate = evil:main\nevil = evil:main\n",
            )
            .unwrap();
            zw.finish().unwrap();
        }

        let site = dir.path().join("site-packages");
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("python"), "original-python").unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, "untouched").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, bin.join("evil")).unwrap();

        install_wheel(&wheel, &site, &bin).unwrap();
        assert_eq!(
            std::fs::read_to_string(bin.join("python")).unwrap(),
            "original-python"
        );
        assert!(!bin.join("pip").exists());
        assert!(!bin.join("activate").exists());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "untouched");
        assert!(bin.join("evil").symlink_metadata().unwrap().is_file());
        assert!(
            std::fs::read_to_string(bin.join("evil"))
                .unwrap()
                .contains("import evil")
        );
    }

    #[test]
    fn unsafe_filenames_have_no_bare_basename() {
        // fetch() requires file_name() to round-trip the filename.
        for bad in ["../x.whl", "a/b.whl", ".."] {
            let p = std::path::Path::new(bad);
            let base = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            assert_ne!(base, bad, "{bad} should not round-trip");
        }
        assert_eq!(
            std::path::Path::new("pkg-1.0-py3-none-any.whl")
                .file_name()
                .and_then(|n| n.to_str()),
            Some("pkg-1.0-py3-none-any.whl")
        );
    }
    #[tokio::test]
    async fn fetch_reuses_content_store_and_fails_fast_offline() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("wheels");
        let filename = "demo-1.0-py3-none-any.whl";
        let cached = cache_dir.join("abc").join(filename);
        std::fs::create_dir_all(cached.parent().unwrap()).unwrap();
        std::fs::write(&cached, b"wheel-bytes").unwrap();
        let hash = sha256_hex(&cached).unwrap();
        let final_path = cache_dir.join(&hash).join(filename);
        std::fs::create_dir_all(final_path.parent().unwrap()).unwrap();
        std::fs::rename(&cached, &final_path).unwrap();

        let file = DistFile {
            filename: filename.into(),
            url: "http://127.0.0.1:1/should-not-be-contacted".into(),
            sha256: Some(hash.clone()),
            requires_python: None,
            packagetype: "bdist_wheel".into(),
        };
        let client = PyPiClient::new(None)
            .unwrap()
            .with_offline(true)
            .with_retries(0, std::time::Duration::from_millis(1));
        let path = fetch(&client, &file, &cache_dir, "demo", None)
            .await
            .unwrap();
        assert_eq!(path, final_path);
        assert!(path.is_file());

        // Missing artifact in offline mode fails fast with an actionable error.
        let missing = DistFile {
            filename: "missing-1.0-py3-none-any.whl".into(),
            url: "http://127.0.0.1:1/missing.whl".into(),
            sha256: None,
            requires_python: None,
            packagetype: "bdist_wheel".into(),
        };
        let err = fetch(&client, &missing, &cache_dir, "missing", None)
            .await
            .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("PYSPACE_OFFLINE=1"), "{msg}");
        assert!(msg.contains("not cached"), "{msg}");
        assert!(msg.contains(&cache_dir.display().to_string()), "{msg}");
    }

    #[tokio::test]
    async fn fetch_migrates_legacy_flat_cache_entry() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("wheels");
        std::fs::create_dir_all(&cache_dir).unwrap();
        let filename = "legacy-1.0-py3-none-any.whl";
        let legacy = cache_dir.join(filename);
        std::fs::write(&legacy, b"legacy-wheel").unwrap();
        let hash = sha256_hex(&legacy).unwrap();
        let file = DistFile {
            filename: filename.into(),
            url: "http://127.0.0.1:1/legacy.whl".into(),
            sha256: Some(hash.clone()),
            requires_python: None,
            packagetype: "bdist_wheel".into(),
        };
        let client = PyPiClient::new(None)
            .unwrap()
            .with_offline(true)
            .with_retries(0, std::time::Duration::from_millis(1));
        let path = fetch(&client, &file, &cache_dir, "legacy", None)
            .await
            .unwrap();
        assert_eq!(path, cache_dir.join(&hash).join(filename));
        assert!(path.is_file());
        assert!(!legacy.exists());
    }

    #[tokio::test]
    async fn fetch_without_digest_scopes_cache_by_source_url() {
        fn url_hash(url: &str) -> String {
            use sha2::Digest;
            let mut h = sha2::Sha256::new();
            h.update(url.as_bytes());
            h.finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        }
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("wheels");
        let filename = "demo-1.0-py3-none-any.whl";
        let url_a = "https://a.example/demo-1.0-py3-none-any.whl";
        let url_b = "https://b.example/demo-1.0-py3-none-any.whl";
        let cached_a = cache_dir
            .join("by-url")
            .join(url_hash(url_a))
            .join(filename);
        std::fs::create_dir_all(cached_a.parent().unwrap()).unwrap();
        std::fs::write(&cached_a, b"a-bytes").unwrap();

        let client = PyPiClient::new(None)
            .unwrap()
            .with_offline(true)
            .with_retries(0, std::time::Duration::from_millis(1));
        let file_a = DistFile {
            filename: filename.into(),
            url: url_a.into(),
            sha256: None,
            requires_python: None,
            packagetype: "bdist_wheel".into(),
        };
        let path = fetch(&client, &file_a, &cache_dir, "demo", None)
            .await
            .unwrap();
        assert_eq!(path, cached_a);

        // A different URL with the same basename must not pick up A's file.
        let file_b = DistFile {
            filename: filename.into(),
            url: url_b.into(),
            sha256: None,
            requires_python: None,
            packagetype: "bdist_wheel".into(),
        };
        let err = fetch(&client, &file_b, &cache_dir, "demo", None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("not cached"), "{err}");
    }

    #[test]
    fn install_unpacks_once_into_content_store_and_keeps_installer_separate() {
        let dir = tempfile::tempdir().unwrap();
        let hash = "a".repeat(64);
        let wheel_dir = dir.path().join("wheels").join(&hash);
        std::fs::create_dir_all(&wheel_dir).unwrap();
        let wheel = wheel_dir.join("demo-1.0-py3-none-any.whl");
        {
            let f = std::fs::File::create(&wheel).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            use std::io::Write;
            zw.start_file("demo/__init__.py", opts).unwrap();
            zw.write_all(b"X = 1\n").unwrap();
            zw.start_file("demo-1.0.dist-info/METADATA", opts).unwrap();
            zw.write_all(b"Name: demo\nVersion: 1.0\n").unwrap();
            zw.start_file("demo-1.0.dist-info/INSTALLER", opts).unwrap();
            zw.write_all(b"original\n").unwrap();
            zw.finish().unwrap();
        }

        let site1 = dir.path().join("venv1/site-packages");
        let bin1 = dir.path().join("venv1/bin");
        let site2 = dir.path().join("venv2/site-packages");
        let bin2 = dir.path().join("venv2/bin");
        install_wheel(&wheel, &site1, &bin1).unwrap();
        install_wheel(&wheel, &site2, &bin2).unwrap();

        let store = wheel_dir.join("unpacked");
        assert!(store.join(".pyspace-complete").is_file());
        assert!(store.join("demo/__init__.py").is_file());
        assert!(site1.join("demo/__init__.py").is_file());
        assert!(site2.join("demo/__init__.py").is_file());
        assert_eq!(
            std::fs::read_to_string(site1.join("demo-1.0.dist-info/INSTALLER")).unwrap(),
            "pyspace\n"
        );
        assert_eq!(
            std::fs::read_to_string(store.join("demo-1.0.dist-info/INSTALLER")).unwrap(),
            "original\n"
        );
    }
}
