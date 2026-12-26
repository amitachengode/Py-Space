//! Cached ephemeral environments for `run --with`, PEP 723 scripts, and
//! `tool run`.
//!
//! Environments live under `<cache_root>/envs/<key>/.venv`, where `<key>`
//! hashes the resolved lockfile (or inline script metadata) together with
//! the target interpreter. Creation is serialized by a per-key lock and
//! built directly at the final path so generated script shebangs stay valid.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::install_lockfile_into;
use crate::{lock, pypi, python, source, venv};

const ENV_LOCK_TIMEOUT: Duration = Duration::from_secs(120);
const ENV_LOCK_STALE_AFTER: Duration = Duration::from_secs(600);

struct EnvLockGuard {
    path: PathBuf,
}

impl Drop for EnvLockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn env_ready(env_dir: &Path) -> bool {
    env_dir.join(".pyspace-env").is_file() && env_dir.join(".venv/pyvenv.cfg").is_file()
}

/// Check whether the process that owns a creation lock still exists. Returns
/// `None` when the owner cannot be determined (e.g. lock just created).
fn lock_owner_alive(lock_path: &Path) -> Option<bool> {
    let pid = std::fs::read_to_string(lock_path)
        .ok()?
        .trim()
        .parse::<u32>()
        .ok()?;
    #[cfg(unix)]
    {
        let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
        if rc == 0 {
            return Some(true);
        }
        let err = std::io::Error::last_os_error();
        Some(err.raw_os_error() != Some(libc::ESRCH))
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        Some(true)
    }
}

/// Parsed PEP 723 `# /// script` metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub(crate) struct ScriptMeta {
    #[serde(default, rename = "requires-python")]
    pub requires_python: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

/// Extract a PEP 723 script metadata block from Python source text.
/// Returns `None` when the file has no `# /// script` block.
pub(crate) fn parse_script_metadata(text: &str) -> Result<Option<ScriptMeta>> {
    let mut lines = text.lines();
    let mut found: Option<ScriptMeta> = None;
    while let Some(line) = lines.next() {
        if line.trim() != "# /// script" {
            continue;
        }
        if found.is_some() {
            anyhow::bail!("multiple PEP 723 `# /// script` metadata blocks found");
        }
        let mut body = String::new();
        let mut closed = false;
        for inner in lines.by_ref() {
            if inner.trim() == "# ///" {
                closed = true;
                break;
            }
            let trimmed = inner.trim_start();
            let Some(rest) = trimmed.strip_prefix('#') else {
                anyhow::bail!("invalid PEP 723 script metadata: content lines must start with `#`");
            };
            body.push_str(rest.strip_prefix(' ').unwrap_or(rest));
            body.push('\n');
        }
        if !closed {
            anyhow::bail!("unterminated PEP 723 `# /// script` metadata block");
        }
        let meta: ScriptMeta = toml::from_str(&body)
            .with_context(|| "failed to parse PEP 723 script metadata as TOML")?;
        found = Some(meta);
    }
    Ok(found)
}

/// Read and parse PEP 723 metadata from `path`.
pub(crate) fn read_script_metadata(path: &Path) -> Result<Option<ScriptMeta>> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("failed to read script {}", path.display()))?;
    parse_script_metadata(&text)
}

/// Normalize a CLI requirement argument the same way `pyspace add` does:
/// bare project paths become `name @ file:...` and `git+...` URLs become
/// `name @ git+...`; ordinary PEP 508 requirements pass through unchanged.
pub(crate) fn normalize_requirement(
    arg: &str,
    cwd: &Path,
    base_dir: &Path,
    cache_root: &Path,
) -> Result<String> {
    if source::looks_like_path(arg) {
        source::path_requirement(arg, cwd, base_dir)?.ok_or_else(|| {
            anyhow::anyhow!("`{arg}` is not a Python project directory (needs pyproject.toml)")
        })
    } else if arg.starts_with("git+") {
        source::git_requirement(arg, cache_root)
    } else {
        Ok(arg.to_string())
    }
}

/// Select an interpreter for a script, honoring `requires-python` from its
/// inline metadata when present. Falls back to the highest matching CPython
/// if the default selection does not satisfy the constraint.
pub(crate) fn select_script_interpreter(
    base_dir: &Path,
    requires_python: Option<&str>,
) -> Result<python::Interpreter> {
    let default = python::select_with(base_dir, None)?;
    let Some(spec_str) = requires_python else {
        return Ok(default);
    };
    let specs = pep440_rs::VersionSpecifiers::from_str(spec_str.trim())
        .map_err(|e| anyhow::anyhow!("invalid requires-python `{spec_str}`: {e}"))?;
    let satisfies = |i: &python::Interpreter| -> bool {
        pep440_rs::Version::from_str(&format!(
            "{}.{}.{}",
            i.version.major, i.version.minor, i.version.patch
        ))
        .map(|v| specs.contains(&v))
        .unwrap_or(false)
    };
    if satisfies(&default) {
        return Ok(default);
    }
    let mut candidates: Vec<_> = python::discover().into_iter().filter(satisfies).collect();
    candidates.sort_by(|a, b| {
        let a_cpython = a.implementation == "cpython";
        let b_cpython = b.implementation == "cpython";
        b_cpython
            .cmp(&a_cpython)
            .then(b.version.cmp(&a.version))
            .then(a.path.cmp(&b.path))
    });
    candidates.into_iter().next().ok_or_else(|| {
        anyhow::anyhow!(
            "script requires Python {spec_str}, but no installed interpreter satisfies it — install one with `pyspace python install`"
        )
    })
}

fn sha256_hex(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn interpreter_key(interpreter: &python::Interpreter) -> String {
    let path = interpreter
        .path
        .canonicalize()
        .unwrap_or_else(|_| interpreter.path.clone());
    format!(
        "python={} {}.{}.{} path={}",
        interpreter.implementation,
        interpreter.version.major,
        interpreter.version.minor,
        interpreter.version.patch,
        path.display()
    )
}

fn canonical_base(base_dir: &Path) -> String {
    base_dir
        .canonicalize()
        .unwrap_or_else(|_| base_dir.to_path_buf())
        .display()
        .to_string()
}

/// Canonical, order-independent fingerprint of a resolved lockfile plus the
/// target interpreter. Used to key cached ephemeral environments.
fn lockfile_key_material(
    lockfile: &lock::Lockfile,
    interpreter: &python::Interpreter,
    extra: &str,
    base_dir: &Path,
    cache_root: &Path,
) -> String {
    let mut out = String::new();
    out.push_str(&interpreter_key(interpreter));
    out.push('\n');
    out.push_str(&format!(
        "requires_python={}\n",
        lockfile.requires_python.as_deref().unwrap_or("")
    ));
    if !extra.is_empty() {
        out.push_str(extra);
        out.push('\n');
    }
    let mut packages = lockfile.package.clone();
    packages.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.version.cmp(&b.version)));
    let mut has_sources = false;
    for pkg in packages {
        out.push_str(&format!("package={}=={}\n", pkg.name, pkg.version));
        let mut reqs = pkg.requires_dist.clone();
        reqs.sort();
        for req in reqs {
            out.push_str(&format!("requires={req}\n"));
        }
        let mut files = pkg.files.clone();
        files.sort_by(|a, b| {
            a.filename
                .cmp(&b.filename)
                .then_with(|| a.sha256.cmp(&b.sha256))
                .then_with(|| a.url.cmp(&b.url))
                .then_with(|| a.packagetype.cmp(&b.packagetype))
                .then_with(|| a.requires_python.cmp(&b.requires_python))
        });
        for f in files {
            out.push_str(&format!(
                "file={} sha256={} url={} type={}\n",
                f.filename,
                f.sha256.as_deref().unwrap_or(""),
                f.url,
                f.packagetype
            ));
        }
        if let Some(src) = &pkg.source {
            has_sources = true;
            out.push_str(&format!(
                "source_path={} source_git={} fingerprint={}\n",
                src.path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                src.git.as_deref().unwrap_or(""),
                source::package_source_fingerprint(src, base_dir, cache_root)
            ));
        }
    }
    if has_sources {
        out.push_str(&format!("base={}\n", canonical_base(base_dir)));
    }
    out
}

fn script_key_material(
    requires_python: Option<&str>,
    requirements: &[String],
    interpreter: &python::Interpreter,
    base_dir: &Path,
    cache_root: &Path,
    index_url: &str,
) -> String {
    let mut deps = requirements.to_vec();
    deps.sort();
    let mut out = format!(
        "{}\nrequires_python={}\ndependencies={}\nindex={}\n",
        interpreter_key(interpreter),
        requires_python.unwrap_or(""),
        deps.join("\n"),
        sha256_hex(index_url)
    );
    let mut has_sources = false;
    for dep in &deps {
        let fingerprint = source::requirement_source_fingerprint(dep, base_dir, cache_root);
        if !fingerprint.is_empty() {
            has_sources = true;
            out.push_str(&format!("source_dep={dep} {fingerprint}\n"));
        }
    }
    if has_sources {
        out.push_str(&format!("base={}\n", canonical_base(base_dir)));
    }
    out
}

fn touch_marker(marker: &Path, key_material: &str, key: &str) {
    // Rewriting the marker refreshes its mtime so `cache prune` can treat
    // recently used environments as active.
    let _ = std::fs::write(marker, format!("key={key}\n{key_material}\n"));
}

async fn ensure_env_for_lockfile(
    client: &pypi::PyPiClient,
    interpreter: &python::Interpreter,
    cache_root: &Path,
    base_dir: &Path,
    lockfile: &lock::Lockfile,
    key_material: &str,
) -> Result<PathBuf> {
    let key = sha256_hex(key_material);
    let envs_dir = cache_root.join("envs");
    let env_dir = envs_dir.join(&key);
    let marker = env_dir.join(".pyspace-env");
    let venv_root = env_dir.join(".venv");
    if env_ready(&env_dir) {
        touch_marker(&marker, key_material, &key);
        return Ok(venv_root);
    }

    std::fs::create_dir_all(&envs_dir)?;
    let lock_path = envs_dir.join(format!(".{key}.lock"));
    let started = Instant::now();
    let _lock = loop {
        if env_ready(&env_dir) {
            touch_marker(&marker, key_material, &key);
            return Ok(venv_root);
        }
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut f) => {
                use std::io::Write;
                let _ = writeln!(f, "{}", std::process::id());
                break EnvLockGuard {
                    path: lock_path.clone(),
                };
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let owner_dead = lock_owner_alive(&lock_path) == Some(false);
                let too_old = std::fs::symlink_metadata(&lock_path)
                    .ok()
                    .and_then(|meta| meta.modified().ok())
                    .and_then(|modified| SystemTime::now().duration_since(modified).ok())
                    .is_some_and(|age| age >= ENV_LOCK_STALE_AFTER);
                if owner_dead || too_old {
                    let _ = std::fs::remove_file(&lock_path);
                    continue;
                }
                if started.elapsed() >= ENV_LOCK_TIMEOUT {
                    anyhow::bail!(
                        "timed out waiting for another pyspace process to finish creating cached environment {}",
                        env_dir.display()
                    );
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(e) => return Err(e.into()),
        }
    };

    // Re-check after acquiring the lock: another process may have finished.
    if env_ready(&env_dir) {
        touch_marker(&marker, key_material, &key);
        return Ok(venv_root);
    }

    // Build directly at the final path: generated console-script shebangs
    // embed the venv path, so a temporary directory that is later renamed
    // would leave broken interpreters behind.
    if env_dir.exists() {
        std::fs::remove_dir_all(&env_dir)?;
    }
    std::fs::create_dir_all(&env_dir)?;

    let result: Result<()> = async {
        let venv = venv::create(&env_dir, interpreter)?;
        install_lockfile_into(
            client,
            interpreter,
            cache_root,
            lockfile,
            base_dir,
            &venv.path,
            false,
        )
        .await?;
        lock::write(lockfile, &env_dir)?;
        std::fs::write(
            env_dir.join(".pyspace-env"),
            format!("key={key}\n{key_material}\n"),
        )?;
        Ok(())
    }
    .await;
    if let Err(err) = result {
        let _ = std::fs::remove_dir_all(&env_dir);
        return Err(err);
    }
    Ok(venv_root)
}

/// Resolve `requirements` and return a cached ephemeral venv root, reusing
/// an existing environment when the resolved lockfile and interpreter match.
pub(crate) async fn ensure_ephemeral_env(
    client: &pypi::PyPiClient,
    interpreter: &python::Interpreter,
    cache_root: &Path,
    base_dir: &Path,
    requirements: &[String],
    requires_python: Option<&str>,
) -> Result<PathBuf> {
    let resolution = source::resolve_with_sources(
        client,
        requirements,
        &interpreter.version,
        base_dir,
        cache_root,
    )
    .await?;
    let lockfile = lock::from_resolution(&resolution, requires_python.map(str::to_string));
    let index_scope = format!("index={}", sha256_hex(client.index_url()));
    let key_material =
        lockfile_key_material(&lockfile, interpreter, &index_scope, base_dir, cache_root);
    ensure_env_for_lockfile(
        client,
        interpreter,
        cache_root,
        base_dir,
        &lockfile,
        &key_material,
    )
    .await
}

/// Return a cached ephemeral venv for a PEP 723 script. The cache key is
/// derived from the inline metadata (plus any `--with` requirements and
/// target interpreter), so a warm cache needs no network access.
pub(crate) async fn ensure_ephemeral_env_for_script(
    client: &pypi::PyPiClient,
    interpreter: &python::Interpreter,
    cache_root: &Path,
    base_dir: &Path,
    requires_python: Option<&str>,
    requirements: &[String],
) -> Result<PathBuf> {
    let key_material = script_key_material(
        requires_python,
        requirements,
        interpreter,
        base_dir,
        cache_root,
        client.index_url(),
    );
    let key = sha256_hex(&key_material);
    let env_dir = cache_root.join("envs").join(&key);
    let marker = env_dir.join(".pyspace-env");
    let venv_root = env_dir.join(".venv");
    if env_ready(&env_dir) {
        touch_marker(&marker, &key_material, &key);
        return Ok(venv_root);
    }
    let resolution = source::resolve_with_sources(
        client,
        requirements,
        &interpreter.version,
        base_dir,
        cache_root,
    )
    .await?;
    let lockfile = lock::from_resolution(&resolution, requires_python.map(str::to_string));
    ensure_env_for_lockfile(
        client,
        interpreter,
        cache_root,
        base_dir,
        &lockfile,
        &key_material,
    )
    .await
}

fn is_executable(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn looks_like_venv_script(name: &str) -> bool {
    name.starts_with("python")
        || name.starts_with("pip")
        || name.starts_with("activate")
        || name == "Activate.ps1"
        || name == "\u{1d70b}thon" // Python 3.14's Unicode `python` venv alias
        || name.starts_with("__")
}

/// True when `path` is a symlink to one of the venv's interpreter entries
/// (for example Python 3.14's `𝜋thon` alias). Console scripts written by
/// pyspace are regular files, so same-target interpreter symlinks are not
/// tools.
fn is_interpreter_symlink(path: &Path, venv_bin: &Path) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    if !meta.file_type().is_symlink() {
        return false;
    }
    let Ok(target) = path.canonicalize() else {
        return false;
    };
    ["python", "python3"]
        .iter()
        .filter_map(|name| venv_bin.join(name).canonicalize().ok())
        .any(|interp| interp == target)
}

/// Find the console script installed for `package` inside `venv_bin`.
/// Prefers a script matching the package name; if the wheel exposes a
/// single differently-named script, uses that instead.
pub(crate) fn find_tool_executable(venv_bin: &Path, package: &str) -> Result<PathBuf> {
    let name = crate::project::requirement_name(package);
    if name.is_empty() {
        anyhow::bail!("invalid package name `{package}`");
    }
    let candidates = [name.clone(), name.replace('-', "_")];
    for candidate in &candidates {
        let path = venv_bin.join(candidate);
        if is_executable(&path) {
            return Ok(path);
        }
        #[cfg(windows)]
        {
            let exe = venv_bin.join(format!("{candidate}.exe"));
            if is_executable(&exe) {
                return Ok(exe);
            }
        }
    }

    let mut tools: Vec<(String, PathBuf)> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(venv_bin) {
        for entry in rd.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if looks_like_venv_script(&fname) {
                continue;
            }
            let path = entry.path();
            if is_interpreter_symlink(&path, venv_bin) {
                continue;
            }
            if is_executable(&path) {
                tools.push((fname, path));
            }
        }
    }
    tools.sort_by(|a, b| a.0.cmp(&b.0));
    match tools.len() {
        0 => anyhow::bail!(
            "package `{package}` did not install a console script in {}",
            venv_bin.display()
        ),
        1 => Ok(tools.remove(0).1),
        _ => {
            let names: Vec<&str> = tools.iter().map(|(n, _)| n.as_str()).collect();
            anyhow::bail!(
                "package `{package}` provides multiple tools ({}) — run one with `pyspace run --with {package} <tool>`",
                names.join(", ")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pep723_metadata() {
        let text = r#"#!/usr/bin/env python3
# /// script
# requires-python = ">=3.11"
# dependencies = [
#   "requests<3",
#   "rich",
# ]
# ///
print("hi")
"#;
        let meta = parse_script_metadata(text).unwrap().unwrap();
        assert_eq!(meta.requires_python.as_deref(), Some(">=3.11"));
        assert_eq!(meta.dependencies, ["requests<3", "rich"]);
    }

    #[test]
    fn missing_metadata_returns_none() {
        assert!(parse_script_metadata("print('plain')\n").unwrap().is_none());
    }

    #[test]
    fn invalid_and_unterminated_blocks_error() {
        let unterminated = "# /// script\n# dependencies = []\n";
        let err = parse_script_metadata(unterminated).unwrap_err().to_string();
        assert!(err.contains("unterminated"), "{err}");

        let bad_line = "# /// script\nnot a comment\n# ///\n";
        let err = parse_script_metadata(bad_line).unwrap_err().to_string();
        assert!(err.contains("must start with `#`"), "{err}");

        let bad_toml = "# /// script\n# dependencies = [\n# ///\n";
        assert!(parse_script_metadata(bad_toml).is_err());

        let duplicate =
            "# /// script\n# dependencies = []\n# ///\n# /// script\n# dependencies = []\n# ///\n";
        let err = parse_script_metadata(duplicate).unwrap_err().to_string();
        assert!(err.contains("multiple"), "{err}");
    }

    #[test]
    fn script_key_is_order_independent() {
        let interp = python::Interpreter {
            path: PathBuf::from("/usr/bin/python3"),
            version: python::Version {
                major: 3,
                minor: 12,
                patch: 0,
            },
            implementation: "cpython".into(),
        };
        let a = vec![
            "rich".to_string(),
            "requests".to_string(),
            "pytest".to_string(),
        ];
        let b = vec![
            "requests".to_string(),
            "rich".to_string(),
            "pytest".to_string(),
        ];
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        let key = |deps: &[String], index: &str| {
            script_key_material(Some(">=3.11"), deps, &interp, dir.path(), &cache, index)
        };
        let index = "https://pypi.org/simple";
        assert_eq!(key(&a, index), key(&b, index));
        assert_ne!(key(&a, index), key(&a[..2], index));
        // Different index servers must not share a cached environment.
        assert_ne!(key(&a, index), key(&a, "https://mirror.example/simple"));
    }

    #[test]
    fn script_key_changes_with_local_source_content() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("pkg");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(
            pkg.join("pyproject.toml"),
            "[project]\nname = \"pkg\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let interp = python::Interpreter {
            path: PathBuf::from("/usr/bin/python3"),
            version: python::Version {
                major: 3,
                minor: 12,
                patch: 0,
            },
            implementation: "cpython".into(),
        };
        let req = vec!["pkg @ file:./pkg".to_string()];
        let cache = dir.path().join("cache");
        let before = script_key_material(
            None,
            &req,
            &interp,
            dir.path(),
            &cache,
            "https://pypi.org/simple",
        );
        // Rewrite source contents with a different size/mtime.
        std::fs::write(pkg.join("module.py"), "VALUE = 2\n").unwrap();
        let after = script_key_material(
            None,
            &req,
            &interp,
            dir.path(),
            &cache,
            "https://pypi.org/simple",
        );
        assert_ne!(before, after);
    }

    #[test]
    fn finds_tool_executable_by_name_and_unique_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path();
        let make_exec = |name: &str| {
            let p = bin.join(name);
            std::fs::write(&p, "#!/bin/sh\necho hi\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            p
        };
        make_exec("python");
        make_exec("activate");
        make_exec("\u{1d70b}thon");
        let tool = make_exec("my-tool");
        assert_eq!(find_tool_executable(bin, "my-tool").unwrap(), tool);
        // Single non-venv executable is used even if its name differs.
        assert_eq!(find_tool_executable(bin, "other-pkg").unwrap(), tool);

        make_exec("second-tool");
        let err = find_tool_executable(bin, "other-pkg")
            .unwrap_err()
            .to_string();
        assert!(err.contains("multiple tools"), "{err}");
        assert!(!err.contains("thon"), "{err}");
        assert!(
            err.contains("second-tool") && err.contains("my-tool"),
            "{err}"
        );
    }
}
