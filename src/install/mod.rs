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
    let impl_tag = match interpreter.implementation.as_str() {
        "cpython" => Some(format!("cp{}{}", v.major, v.minor)),
        "pypy" => Some(format!("pp{}{}", v.major, v.minor)),
        _ => None,
    };

    // abi3 wheels are forward-compatible: cp3N-abi3 works on any 3.x >= N.
    let has_abi3 = tag_set(abi).iter().any(|t| t == "abi3");

    let py_ok = tag_set(pytag).iter().any(|t| {
        t == "py3"
            || t.starts_with("py3") && t[3..].chars().all(|c| c.is_ascii_digit())
            || impl_tag.as_deref() == Some(t.as_str())
            || (has_abi3 && abi3_python_tag_ok(t, v))
    });
    let abi_ok = tag_set(abi)
        .iter()
        .any(|t| t == "none" || t == "abi3" || impl_tag.as_deref() == Some(t.as_str()));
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

/// Download `file` into `cache_dir`, verify sha256, and return the path.
/// Reuses an existing cached file when present and hash-valid.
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
    let dest = cache_dir.join(filename);

    if dest.exists() {
        if verify_sha256(&dest, file.sha256.as_deref()).unwrap_or(false) {
            return Ok(dest);
        }
        // Corrupt cache entry — refetch.
        std::fs::remove_file(&dest)?;
    }

    client.download(file, &dest, label, mp).await?;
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
            if !valid_script_name(script_name) {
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
        // Wheels are zip archives — reject absolute paths and `..`
        // components so a malicious wheel can't write outside
        // site-packages (zip-slip).
        let Some(rel) = sanitize_rel(std::path::Path::new(&rel)) else {
            continue;
        };
        let rel = rel.to_string_lossy().into_owned();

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
        if !valid_script_name(name) {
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
            None => format!(
                "import {} as _ep_main\nsys.exit(_ep_main.main())",
                ep.module
            ),
        };
        let script = format!(
            "#!{python}\nimport sys\n{call}\n",
            python = venv_bin.join("python").display(),
            call = call
        );
        let out = venv_bin.join(&ep.name);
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
    let mut scripts: Vec<String> = Vec::new();

    for entry in std::fs::read_dir(site_packages)? {
        let entry = entry?;
        let fname = entry.file_name().to_string_lossy().to_string();
        // dist-info dirs are {name}-{version}.dist-info (name may use _ or -).
        // Match the distribution name exactly so uninstalling `foo` does not
        // remove `foo-bar`'s dist-info.
        let is_dist_info = fname.ends_with(".dist-info")
            && dist_info_name(&fname).is_some_and(|n| n == norm || n == underscore);
        let is_pkg_dir = entry.path().is_dir() && (fname == norm || fname == underscore);
        // Single-file modules: {name}.py / {name_underscore}.py
        let is_py_module = entry.path().is_file()
            && (fname == format!("{norm}.py") || fname == format!("{underscore}.py"));
        if is_dist_info {
            // Capture console script names before deleting the dist-info.
            if let Ok(text) = std::fs::read_to_string(entry.path().join("entry_points.txt")) {
                scripts.extend(parse_console_scripts(&text).into_iter().map(|ep| ep.name));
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

    // Remove console scripts declared by the package plus any script
    // matching the package name.
    if let Ok(rd) = std::fs::read_dir(venv_bin) {
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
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
}
