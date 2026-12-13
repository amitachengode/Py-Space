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
    #[error("download failed: {0}")]
    Download(#[from] PyPiError),
    #[error("failed to read wheel archive: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("filesystem error: {0}")]
    Io(#[from] std::io::Error),
}

/// Locate `site-packages` inside a `.venv` (posix layout).
pub fn site_packages(venv_root: &Path) -> Result<PathBuf, InstallError> {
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

/// Pick the best distribution file for installation: prefer wheels, then
/// the first sdist (caller decides whether sdists are supported).
pub fn select_dist(files: &[DistFile]) -> Option<&DistFile> {
    files
        .iter()
        .find(|f| f.packagetype == "bdist_wheel")
        .or_else(|| files.first())
}

/// Download `file` into `cache_dir`, verify sha256, and return the path.
/// Reuses an existing cached file when present and hash-valid.
pub async fn fetch(
    client: &PyPiClient,
    file: &DistFile,
    cache_dir: &Path,
) -> Result<PathBuf, InstallError> {
    std::fs::create_dir_all(cache_dir)?;
    let dest = cache_dir.join(&file.filename);

    if dest.exists() {
        if verify_sha256(&dest, file.sha256.as_deref()).unwrap_or(false) {
            return Ok(dest);
        }
        // Corrupt cache entry — refetch.
        std::fs::remove_file(&dest)?;
    }

    client.download(file, &dest).await?;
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

/// Install a wheel file into `site_packages`. Returns the `.dist-info`
/// directory name installed.
pub fn install_wheel(
    wheel_path: &Path,
    site_packages: &Path,
    venv_bin: &Path,
) -> Result<String, InstallError> {
    let file = std::fs::File::open(wheel_path)?;
    let mut archive = zip::ZipArchive::new(file)?;

    let mut dist_info = None;
    std::fs::create_dir_all(site_packages)?;
    std::fs::create_dir_all(venv_bin)?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let name = entry.name()?.into_owned();
        if name.ends_with('/') {
            continue;
        }

        // {dist}-{ver}.data/scripts/* go to the venv's bin dir.
        if let Some(idx) = name.find(".data/scripts/") {
            let script = &name[idx + ".data/scripts/".len()..];
            let script_name = script.rsplit('/').next().unwrap_or(script);
            if script_name.is_empty() {
                continue;
            }
            let out = venv_bin.join(script_name);
            let mut outfile = std::fs::File::create(&out)?;
            std::io::copy(&mut entry, &mut outfile)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755));
            }
            continue;
        }

        // Route .data/{scheme}/... entries to their install scheme.
        let (rel, is_dist_info) = route_path(&name);
        let Some(rel) = rel else { continue };

        if rel.contains(".dist-info/") && dist_info.is_none() {
            dist_info =
                Some(rel.split(".dist-info/").next().unwrap_or("").to_string() + ".dist-info");
        }

        let out = site_packages.join(&rel);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut outfile = std::fs::File::create(&out)?;
        std::io::copy(&mut entry, &mut outfile)?;
        let _ = is_dist_info;
    }

    let dist_info = dist_info.ok_or(InstallError::NoDistInfo)?;
    // Mark installer provenance.
    let installer = site_packages.join(&dist_info).join("INSTALLER");
    std::fs::write(installer, "pyspace\n")?;

    // Generate console-script wrappers from entry_points.txt.
    generate_entry_points(site_packages, &dist_info, venv_bin)?;
    Ok(dist_info)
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
        // target: module.path:func  (func may be missing → module itself)
        let (module, func) = match target.split_once(':') {
            Some((m, f)) => (m.trim(), Some(f.trim())),
            None => (target, None),
        };
        if name.is_empty() || module.is_empty() {
            continue;
        }
        let call = match func {
            Some(f) => format!("from {module} import {f} as _ep_main\nsys.exit(_ep_main())"),
            None => format!("import {module} as _ep_main\nsys.exit(_ep_main.main())"),
        };
        let script = format!(
            "#!{python}\nimport sys\n{call}\n",
            python = venv_bin.join("python").display(),
            call = call
        );
        let out = venv_bin.join(name);
        std::fs::write(&out, script)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o755));
        }
    }
    Ok(())
}

/// Map a wheel-internal path to (site-packages-relative path, is_dist_info).
/// Handles `.data/{scheme}/` redirection; unknown schemes go to purelib.
fn route_path(name: &str) -> (Option<String>, bool) {
    // Wheel data dir is `{dist}-{version}.data/{scheme}/{path}`.
    if let Some(idx) = name.find(".data/") {
        let rest = &name[idx + ".data/".len()..];
        let mut parts = rest.splitn(2, '/');
        let scheme = parts.next().unwrap_or("");
        let inner = parts.next().unwrap_or("");
        let rel = match scheme {
            "purelib" | "platlib" | "headers" => inner.to_string(),
            _ => return (None, false), // scripts handled earlier; unknown: skip
        };
        let is_dist_info = rel.contains(".dist-info/");
        return (Some(rel), is_dist_info);
    }
    (Some(name.to_string()), name.contains(".dist-info/"))
}

/// Remove a package's files from `site_packages`: its `.dist-info`
/// directory and top-level package dirs matching the normalized name.
/// Returns true if anything was removed.
pub fn uninstall(site_packages: &Path, venv_bin: &Path, name: &str) -> std::io::Result<bool> {
    let norm = crate::pypi::normalize_name(name);
    let underscore = norm.replace('-', "_");
    let mut removed = false;

    for entry in std::fs::read_dir(site_packages)? {
        let entry = entry?;
        let fname = entry.file_name().to_string_lossy().to_string();
        // dist-info dirs are {name}-{version}.dist-info (name may use _ or -)
        let is_dist_info = fname.ends_with(".dist-info")
            && (fname.starts_with(&format!("{norm}-"))
                || fname.starts_with(&format!("{underscore}-"))
                || fname.starts_with(&format!("{norm}_")));
        let is_pkg_dir = entry.path().is_dir() && (fname == norm || fname == underscore);
        // Single-file modules: {name}.py / {name_underscore}.py
        let is_py_module = entry.path().is_file()
            && (fname == format!("{norm}.py") || fname == format!("{underscore}.py"));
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

    // Remove console scripts in venv bin matching the package name.
    if let Ok(rd) = std::fs::read_dir(venv_bin) {
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if fname == norm || fname == underscore {
                let _ = std::fs::remove_file(entry.path());
                removed = true;
            }
        }
    }
    Ok(removed)
}

/// List installed package names by scanning `.dist-info` dirs.
/// Returns normalized names (version part stripped).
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
        assert_eq!(select_dist(&files).unwrap().packagetype, "bdist_wheel");
    }

    #[test]
    fn routes_wheel_paths() {
        assert_eq!(
            route_path("foo/__init__.py").0.as_deref(),
            Some("foo/__init__.py")
        );
        // scripts scheme is routed to venv bin earlier — route_path skips it
        assert_eq!(route_path("pkg-1.0.data/scripts/tool").0, None);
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
    }
}
