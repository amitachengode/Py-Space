//! Standalone Python executable builds (`pyspace build --binary`).
//!
//! Wraps PyInstaller and Nuitka using the project's managed `.venv`.
//! All orchestration, path normalization, archiving, and checksum
//! generation live here in Rust; bundlers are only invoked as child
//! processes with explicit argv arrays (no shell scripts).

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

use clap::ValueEnum;
use sha2::Digest;
use thiserror::Error;

use crate::project::PyProject;
use crate::python;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum Backend {
    #[value(name = "pyinstaller")]
    #[default]
    PyInstaller,
    #[value(name = "nuitka")]
    Nuitka,
}

impl Backend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PyInstaller => "pyinstaller",
            Self::Nuitka => "nuitka",
        }
    }

    /// Package name installed into the project virtualenv.
    pub fn pip_package(self) -> &'static str {
        match self {
            Self::PyInstaller => "pyinstaller",
            Self::Nuitka => "nuitka",
        }
    }

    pub fn executable_name(self) -> &'static str {
        match self {
            Self::PyInstaller => "pyinstaller",
            Self::Nuitka => "nuitka",
        }
    }
}

impl std::fmt::Display for Backend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Default)]
pub enum Mode {
    #[value(name = "onedir")]
    #[default]
    Onedir,
    #[value(name = "onefile")]
    Onefile,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Onedir => "onedir",
            Self::Onefile => "onefile",
        }
    }
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Error)]
pub enum BinaryError {
    #[error(
        "bundler `{backend}` is not installed in {venv} and --no-auto-install was set — install it with `{install}` or rerun without --no-auto-install"
    )]
    BundlerMissing {
        backend: Backend,
        venv: PathBuf,
        install: String,
    },
    #[error(
        "no reachable C compiler found for Nuitka — {guidance} (or set CC to a compiler executable)"
    )]
    CompilerMissing { guidance: &'static str },
    #[error(
        "CC is set to `{0}` but does not resolve to an executable C compiler — fix or unset CC"
    )]
    InvalidCc(String),
    #[error("failed to run installer `{command}`: {source}")]
    InstallerSpawn {
        command: String,
        source: std::io::Error,
    },
    #[error(
        "bundler installation failed (`{command}` exited with {status}) — install `{backend}` manually or fix the installer error above"
    )]
    InstallerFailed {
        command: String,
        status: String,
        backend: Backend,
    },
    #[error(
        "`{backend}` installation completed but {path} was not found — check the installer output or install `{backend}` manually"
    )]
    BundlerStillMissing { backend: Backend, path: PathBuf },
    #[error("entry point {0} does not exist — create it or pass --entry <path>")]
    MissingEntry(PathBuf),
    #[error("output directory must not be empty")]
    EmptyOutput,
    #[error(
        "output directory {0} is the project root — choose a subdirectory such as dist/binaries"
    )]
    OutputIsProjectRoot(PathBuf),
    #[error(
        "output directory {0} is an ancestor of the project — choose a subdirectory such as dist/binaries"
    )]
    OutputIsProjectAncestor(PathBuf),
    #[error(
        "output directory {0} is a protected system, home, or temp root — choose a subdirectory"
    )]
    UnsafeOutput(PathBuf),
    #[error("output directory {0} traverses a symbolic link — choose a real directory path")]
    OutputIsSymlink(PathBuf),
    #[error(
        "refusing to replace existing directory {0} while normalizing Nuitka output — remove it or rerun with --clean"
    )]
    ExistingOutputDir(PathBuf),
    #[error("failed to run bundler `{command}`: {source}")]
    BundlerSpawn {
        command: String,
        source: std::io::Error,
    },
    #[error("bundler `{backend}` failed with {status}")]
    BundlerFailed { backend: Backend, status: String },
    #[error("bundler `{backend}` finished but expected artifact was not found at {path}")]
    MissingArtifact { backend: Backend, path: PathBuf },
    #[error("refusing to clean unsafe output directory `{0}`")]
    UnsafeClean(PathBuf),
    #[error(
        "refusing to clean `{path}`: it is not a recognized pyspace binary output directory (missing {}) — remove it manually or choose a fresh --output",
        ".pyspace-binary-output"
    )]
    CleanMissingMarker { path: PathBuf },
    #[error(
        "refusing to clean `{path}`: it contains unrelated entry `{entry}` and is not a recognized pyspace binary output directory — remove it manually or choose a fresh --output"
    )]
    CleanNotBuildOutput { path: PathBuf, entry: String },
    #[error(
        "project virtualenv is missing its Python interpreter at {0} — run `pyspace venv --clear`"
    )]
    MissingVenvPython(PathBuf),
    #[error("failed to create project virtualenv with `{command}`: {source}")]
    VenvSpawn {
        command: String,
        source: std::io::Error,
    },
    #[error("creating project virtualenv failed (`{command}` exited with {status})")]
    VenvCreate { command: String, status: String },
    #[error("failed to bootstrap pip in the project virtualenv with `{command}`: {source}")]
    PipBootstrapSpawn {
        command: String,
        source: std::io::Error,
    },
    #[error(
        "bootstrapping pip in the project virtualenv failed (`{command}` exited with {status}) — install pip/ensurepip for the selected Python or put `uv` on PATH"
    )]
    PipBootstrapFailed { command: String, status: String },
    #[error("Python interpreter error: {0}")]
    Python(#[from] python::PythonError),
    #[error("archive failed: {0}")]
    Archive(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
}

#[derive(Debug, Clone)]
pub struct BinaryBuildOptions {
    pub entry: Option<PathBuf>,
    pub backend: Backend,
    pub mode: Mode,
    pub auto_install: bool,
    pub output: PathBuf,
    pub archive: bool,
    pub checksum: bool,
    pub clean: bool,
    pub dry_run: bool,
    pub python: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

impl CommandSpec {
    pub fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args);
        cmd
    }

    pub fn display(&self) -> String {
        let mut parts = vec![quote_command_arg(self.program.as_os_str())];
        parts.extend(self.args.iter().map(|a| quote_command_arg(a)));
        parts.join(" ")
    }
}

#[derive(Debug, Clone)]
pub struct BinaryPlan {
    pub root: PathBuf,
    pub entry: PathBuf,
    /// Base name `<normalized-project>-<version>` (without platform exe extension).
    pub artifact_base: String,
    /// Prefix shared by artifacts from this project (used to validate --clean).
    pub artifact_prefix: String,
    /// Final executable file name (adds `.exe` on Windows).
    pub executable_name: String,
    pub backend: Backend,
    pub mode: Mode,
    pub output_dir: PathBuf,
    pub work_dir: PathBuf,
    pub spec_dir: PathBuf,
    pub venv_root: PathBuf,
    pub venv_python: PathBuf,
    pub bundler_path: PathBuf,
    pub bundler_present: bool,
    /// Whether a missing bundler may be installed automatically.
    pub auto_install: bool,
    /// Installer command when the bundler is missing.
    pub installer: Option<CommandSpec>,
    pub bundler_command: CommandSpec,
    pub archive_path: Option<PathBuf>,
    pub checksum: bool,
    pub checksum_path: PathBuf,
    pub clean: bool,
    pub dry_run: bool,
    pub python_spec: Option<String>,
    pub warning: Option<String>,
}

#[derive(Debug)]
pub struct BinaryBuildResult {
    pub artifact: PathBuf,
    pub archive: Option<PathBuf>,
    pub checksum_file: Option<PathBuf>,
    pub checksum_entries: Vec<(String, String)>,
}

const OUTPUT_MARKER: &str = ".pyspace-binary-output";

fn sanitize_project_slug(raw: &str) -> Option<String> {
    let normalized = crate::pypi::normalize_name(raw);
    let mut out = String::with_capacity(normalized.len());
    let mut last_dash = false;
    for ch in normalized.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-');
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn sanitize_version(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut last_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | '-' | '!') {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches(|ch: char| matches!(ch, '-' | '.' | '_' | ' '));
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn sanitize_directory_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut last_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '+' | '-' | '!') {
            out.push(ch);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches(['-', '.', '_', ' ']);
    if trimmed.is_empty() {
        "project".to_string()
    } else {
        trimmed.to_string()
    }
}

fn directory_name(root: &Path) -> String {
    root.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "project".to_string())
}

fn artifact_identity(
    project_name: &str,
    version: Option<&str>,
    root: &Path,
) -> (String, String, Option<String>) {
    let directory = sanitize_directory_slug(&directory_name(root));
    let project_slug = sanitize_project_slug(project_name)
        .or_else(|| sanitize_project_slug(&directory))
        .unwrap_or_else(|| "project".to_string());
    match version.and_then(sanitize_version) {
        Some(version) => (format!("{project_slug}-{version}"), project_slug, None),
        None => {
            let base = format!("{directory}-0.0.0");
            let warning = format!(
                "[project] version is missing or unusable; using fallback artifact name `{base}`"
            );
            (base, directory, Some(warning))
        }
    }
}

/// Resolve the output base name from standard `[project]` metadata. If the
/// version is missing, fall back to `<directory-name>-0.0.0` and return a
/// warning to print.
#[cfg(test)]
fn artifact_base_name(
    project_name: &str,
    version: Option<&str>,
    root: &Path,
) -> (String, Option<String>) {
    let (base, _, warning) = artifact_identity(project_name, version, root);
    (base, warning)
}

pub fn executable_file_name(base: &str, windows: bool) -> String {
    if windows {
        format!("{base}.exe")
    } else {
        base.to_string()
    }
}

pub fn archive_extension(windows: bool) -> &'static str {
    if windows { "zip" } else { "tar.gz" }
}

#[cfg(windows)]
fn venv_bin_dir(venv_root: &Path) -> PathBuf {
    venv_root.join("Scripts")
}

#[cfg(not(windows))]
fn venv_bin_dir(venv_root: &Path) -> PathBuf {
    venv_root.join("bin")
}

#[cfg(windows)]
fn venv_python_path(venv_root: &Path) -> PathBuf {
    venv_bin_dir(venv_root).join("python.exe")
}

#[cfg(not(windows))]
fn venv_python_path(venv_root: &Path) -> PathBuf {
    venv_bin_dir(venv_root).join("python")
}

fn bundler_executable_path(venv_root: &Path, backend: Backend) -> PathBuf {
    let name = if cfg!(windows) {
        format!("{}.exe", backend.executable_name())
    } else {
        backend.executable_name().to_string()
    };
    venv_bin_dir(venv_root).join(name)
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                out.push(component.as_os_str());
            }
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => match out.components().next_back() {
                Some(std::path::Component::Normal(_)) => {
                    out.pop();
                }
                Some(std::path::Component::RootDir | std::path::Component::Prefix(_)) => {}
                _ => out.push(component.as_os_str()),
            },
            std::path::Component::Normal(part) => out.push(part),
        }
    }
    out
}

fn absolutize(root: &Path, path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    let absolute = std::path::absolute(&joined).unwrap_or(joined);
    lexical_normalize(&absolute)
}

fn resolve_entry(root: &Path, entry: Option<&Path>) -> PathBuf {
    match entry {
        Some(path) => absolutize(root, path),
        None => absolutize(root, Path::new("src/main.py")),
    }
}

fn quote_command_arg(arg: &OsStr) -> String {
    let s = arg.to_string_lossy();
    let safe = !s.is_empty()
        && s.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    '-' | '_' | '.' | '/' | '\\' | ':' | '=' | '@' | '+' | ','
                )
        });
    if safe {
        s.into_owned()
    } else {
        format!("\"{}\"", s.replace('"', "\\\""))
    }
}

fn path_is_real_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_file())
        .unwrap_or(false)
}

fn path_is_real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .map(|metadata| metadata.file_type().is_dir())
        .unwrap_or(false)
}

fn remove_path_no_follow(path: &Path) -> Result<(), BinaryError> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    if metadata.file_type().is_symlink() {
        #[cfg(windows)]
        if std::fs::metadata(path).is_ok_and(|target| target.is_dir()) {
            std::fs::remove_dir(path)?;
            return Ok(());
        }
        std::fs::remove_file(path)?;
    } else if metadata.file_type().is_dir() {
        std::fs::remove_dir_all(path)?;
    } else {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn is_macos_clt_shim(path: &Path) -> bool {
    matches!(
        path.to_str(),
        Some(
            "/usr/bin/cc"
                | "/usr/bin/clang"
                | "/usr/bin/gcc"
                | "/usr/bin/c++"
                | "/usr/bin/clang++"
                | "/usr/bin/g++"
        )
    )
}

fn compiler_path_usable(path: &Path) -> bool {
    #[cfg(target_os = "macos")]
    {
        if is_macos_clt_shim(path) {
            return [
                "/Library/Developer/CommandLineTools/usr/bin/clang",
                "/Applications/Xcode.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/clang",
            ]
            .iter()
            .any(|candidate| Path::new(candidate).is_file());
        }
    }
    let _ = path;
    true
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn candidate_program_names(program: &str) -> Vec<String> {
    #[cfg(windows)]
    {
        vec![
            format!("{program}.exe"),
            format!("{program}.cmd"),
            format!("{program}.bat"),
            program.to_string(),
        ]
    }
    #[cfg(not(windows))]
    {
        vec![program.to_string()]
    }
}

fn resolve_program_in_path(program: &str, path_var: &OsStr) -> Option<PathBuf> {
    let p = Path::new(program);
    if p.is_absolute() || program.contains(std::path::MAIN_SEPARATOR) || program.contains('/') {
        return candidate_program_names(program)
            .into_iter()
            .map(PathBuf::from)
            .find(|candidate| is_executable_file(candidate));
    }
    let names = candidate_program_names(program);
    for dir in std::env::split_paths(path_var) {
        for name in &names {
            let candidate = dir.join(name);
            if is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

fn find_on_path(program: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    resolve_program_in_path(program, &path_var)
}

fn cc_override_executable(cc: &OsStr) -> Option<String> {
    let text = cc.to_string_lossy();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(rest) = trimmed.strip_prefix('"') {
        return rest
            .split('"')
            .next()
            .filter(|value| !value.is_empty())
            .map(str::to_string);
    }
    if let Some(rest) = trimmed.strip_prefix('\'') {
        return rest
            .split('\'')
            .next()
            .filter(|value| !value.is_empty())
            .map(str::to_string);
    }
    trimmed.split_whitespace().next().map(str::to_string)
}

/// Find a reachable C compiler without spawning anything. `cc_override`
/// (the `CC` environment variable) takes precedence, then platform defaults.
pub fn find_c_compiler_in_path(path_var: &OsStr, cc_override: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(cc) = cc_override {
        // An explicitly set CC never falls back to auto-detection; an empty
        // or unresolvable override is an error reported by the caller.
        let first = cc_override_executable(cc)?;
        return resolve_program_in_path(&first, path_var).filter(|path| compiler_path_usable(path));
    }
    let candidates: &[&str] = if cfg!(windows) {
        &["cl", "gcc", "clang", "cc"]
    } else {
        &["cc", "gcc", "clang"]
    };
    candidates.iter().find_map(|name| {
        resolve_program_in_path(name, path_var).filter(|path| compiler_path_usable(path))
    })
}

fn verify_c_compiler() -> Result<(), BinaryError> {
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    let cc = std::env::var_os("CC");
    if let Some(cc) = cc.as_deref() {
        if find_c_compiler_in_path(&path_var, Some(cc)).is_some() {
            return Ok(());
        }
        return Err(BinaryError::InvalidCc(cc.to_string_lossy().into_owned()));
    }
    if find_c_compiler_in_path(&path_var, None).is_some() {
        return Ok(());
    }
    let guidance = if cfg!(target_os = "macos") {
        "install the Xcode Command Line Tools with `xcode-select --install`"
    } else if cfg!(windows) {
        "install Visual Studio Build Tools (MSVC) or MinGW-w64"
    } else {
        "install a C compiler such as gcc/build-essential or clang"
    };
    Err(BinaryError::CompilerMissing { guidance })
}

/// Build the installer command for a missing bundler. Prefers uv when it is
/// reachable on PATH, otherwise falls back to the project venv's pip.
fn installer_command(backend: Backend, venv_python: &Path) -> CommandSpec {
    let package = backend.pip_package();
    if let Some(uv) = find_on_path("uv") {
        CommandSpec {
            program: uv,
            args: vec![
                OsString::from("pip"),
                OsString::from("install"),
                OsString::from("--python"),
                venv_python.as_os_str().to_os_string(),
                OsString::from(package),
            ],
        }
    } else {
        CommandSpec {
            program: venv_python.to_path_buf(),
            args: vec![
                OsString::from("-m"),
                OsString::from("pip"),
                OsString::from("install"),
                OsString::from(package),
            ],
        }
    }
}

struct BundlerCommandArgs<'a> {
    backend: Backend,
    mode: Mode,
    artifact_base: &'a str,
    executable_name: &'a str,
    entry: &'a Path,
    output_dir: &'a Path,
    work_dir: &'a Path,
    spec_dir: &'a Path,
    bundler_path: &'a Path,
}

fn bundler_command(input: &BundlerCommandArgs<'_>) -> CommandSpec {
    let args = match input.backend {
        Backend::PyInstaller => {
            let mode_flag = match input.mode {
                Mode::Onedir => "--onedir",
                Mode::Onefile => "--onefile",
            };
            vec![
                OsString::from("--name"),
                OsString::from(input.artifact_base),
                OsString::from(mode_flag),
                OsString::from("--distpath"),
                input.output_dir.as_os_str().to_os_string(),
                OsString::from("--workpath"),
                input.work_dir.as_os_str().to_os_string(),
                OsString::from("--specpath"),
                input.spec_dir.as_os_str().to_os_string(),
                OsString::from("--noconfirm"),
                input.entry.as_os_str().to_os_string(),
            ]
        }
        Backend::Nuitka => {
            let mode_flag = match input.mode {
                Mode::Onedir => "--standalone",
                Mode::Onefile => "--onefile",
            };
            let mut output_dir_arg = OsString::from("--output-dir=");
            output_dir_arg.push(input.output_dir.as_os_str());
            let mut output_filename_arg = OsString::from("--output-filename=");
            output_filename_arg.push(input.executable_name);
            vec![
                OsString::from(mode_flag),
                output_dir_arg,
                output_filename_arg,
                OsString::from("--assume-yes-for-downloads"),
                OsString::from("--remove-output"),
                input.entry.as_os_str().to_os_string(),
            ]
        }
    };
    CommandSpec {
        program: input.bundler_path.to_path_buf(),
        args,
    }
}

pub fn plan_build(
    root: &Path,
    project: &PyProject,
    options: &BinaryBuildOptions,
) -> Result<BinaryPlan, BinaryError> {
    let (artifact_base, artifact_prefix, warning) = artifact_identity(
        &project.project.name,
        project.project.version.as_deref(),
        root,
    );
    let executable_name = executable_file_name(&artifact_base, cfg!(windows));
    let entry = resolve_entry(root, options.entry.as_deref());
    if options.output.as_os_str().is_empty() {
        return Err(BinaryError::EmptyOutput);
    }
    let output_dir = absolutize(root, &options.output);
    validate_output_path(root, &output_dir)?;
    let output_c = canonical_or_normalized(&output_dir);
    let root_c = canonical_or_normalized(root);
    if path_has_prefix(&root_c, &output_c) {
        if options.clean {
            return Err(BinaryError::UnsafeClean(output_c));
        }
        if output_c == root_c {
            return Err(BinaryError::OutputIsProjectRoot(output_dir));
        }
        return Err(BinaryError::OutputIsProjectAncestor(output_dir));
    }
    if !options.clean {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .map(|path| canonical_or_normalized(&path));
        let temp = canonical_or_normalized(&std::env::temp_dir());
        let protected = protected_clean_roots();
        let inside_project = path_has_prefix(&output_c, &root_c);
        if output_c.parent().is_none()
            || home
                .as_ref()
                .is_some_and(|home| path_has_prefix(home, &output_c))
            || path_has_prefix(&temp, &output_c)
            || (!inside_project
                && protected
                    .iter()
                    .any(|root| path_has_prefix(&output_c, root)))
        {
            return Err(BinaryError::UnsafeOutput(output_dir));
        }
    }
    if options.clean {
        validate_clean_target(
            root,
            &output_dir,
            &artifact_base,
            &artifact_prefix,
            entry_stem(&entry).as_deref(),
        )?;
    }
    let work_dir = output_dir.join(".pyspace-work");
    let spec_dir = output_dir.join(".pyspace-spec");

    let venv_root = crate::venv::venv_path(root);
    let venv_python = venv_python_path(&venv_root);
    let bundler_path = bundler_executable_path(&venv_root, options.backend);
    let bundler_present = is_executable_file(&bundler_path);

    if options.backend == Backend::Nuitka {
        verify_c_compiler()?;
    }

    let installer = if bundler_present {
        None
    } else {
        Some(installer_command(options.backend, &venv_python))
    };

    if !bundler_present && !options.auto_install {
        let install = installer
            .as_ref()
            .expect("installer command is present when the bundler is missing")
            .display();
        return Err(BinaryError::BundlerMissing {
            backend: options.backend,
            venv: venv_root,
            install,
        });
    }

    let bundler_command = bundler_command(&BundlerCommandArgs {
        backend: options.backend,
        mode: options.mode,
        artifact_base: &artifact_base,
        executable_name: &executable_name,
        entry: &entry,
        output_dir: &output_dir,
        work_dir: &work_dir,
        spec_dir: &spec_dir,
        bundler_path: &bundler_path,
    });

    let archive_path = options.archive.then(|| {
        output_dir.join(format!(
            "{artifact_base}.{}",
            archive_extension(cfg!(windows))
        ))
    });
    let checksum_path = output_dir.join("SHA256SUMS");
    let python_spec = options
        .python
        .clone()
        .or_else(|| project.pyspace.python.clone());

    Ok(BinaryPlan {
        root: root.to_path_buf(),
        entry,
        artifact_base,
        artifact_prefix,
        executable_name,
        backend: options.backend,
        mode: options.mode,
        output_dir,
        work_dir,
        spec_dir,
        venv_root,
        venv_python,
        bundler_path,
        bundler_present,
        auto_install: options.auto_install,
        installer,
        bundler_command,
        archive_path,
        checksum: options.checksum,
        checksum_path,
        clean: options.clean,
        dry_run: options.dry_run,
        python_spec,
        warning,
    })
}

pub fn render_plan(plan: &BinaryPlan) -> Vec<String> {
    let mut lines = vec![
        format!("entry: {}", plan.entry.display()),
        format!("artifact: {}", plan.executable_name),
        format!("backend: {}", plan.backend),
        format!("mode: {}", plan.mode),
        format!("output: {}", plan.output_dir.display()),
        format!("venv: {}", plan.venv_root.display()),
    ];
    match &plan.installer {
        Some(installer) => lines.push(format!("installer: {}", installer.display())),
        None => lines.push(format!(
            "installer: none ({} already installed)",
            plan.backend
        )),
    }
    lines.push(format!("bundler: {}", plan.bundler_command.display()));
    if let Some(archive) = &plan.archive_path {
        lines.push(format!("archive: {}", archive.display()));
    }
    if plan.checksum {
        lines.push(format!("checksum: {}", plan.checksum_path.display()));
    }
    if plan.clean {
        lines.push(format!("clean: would remove {}", plan.output_dir.display()));
    }
    lines
}

fn create_venv_if_missing(plan: &BinaryPlan) -> Result<(), BinaryError> {
    if crate::venv::exists(&plan.root) {
        return Ok(());
    }
    let interpreter = python::select_with(&plan.root, plan.python_spec.as_deref())?;
    // `--without-pip` keeps uv-managed venvs minimal (uv does not need pip).
    // When uv is absent the installer falls back to `<venv-python> -m pip`,
    // so the virtualenv must be created with pip available.
    let without_pip = find_on_path("uv").is_some();
    let cmd_text = if without_pip {
        format!(
            "{} -m venv --without-pip {}",
            interpreter.path.display(),
            plan.venv_root.display()
        )
    } else {
        format!(
            "{} -m venv {}",
            interpreter.path.display(),
            plan.venv_root.display()
        )
    };
    let mut cmd = Command::new(&interpreter.path);
    cmd.args(["-m", "venv"]);
    if without_pip {
        cmd.arg("--without-pip");
    }
    let status = cmd
        .arg(&plan.venv_root)
        .status()
        .map_err(|source| BinaryError::VenvSpawn {
            command: cmd_text.clone(),
            source,
        })?;
    if !status.success() {
        return Err(BinaryError::VenvCreate {
            command: cmd_text,
            status: status.to_string(),
        });
    }
    if !is_executable_file(&plan.venv_python) {
        return Err(BinaryError::MissingVenvPython(plan.venv_python.clone()));
    }
    Ok(())
}

fn ensure_venv_pip(plan: &BinaryPlan) -> Result<(), BinaryError> {
    let has_pip = Command::new(&plan.venv_python)
        .args(["-c", "import pip"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    if has_pip {
        return Ok(());
    }
    let cmd_text = format!("{} -m ensurepip --upgrade", plan.venv_python.display());
    println!(
        "Bootstrapping pip in {} via {}",
        plan.venv_root.display(),
        cmd_text
    );
    let status = Command::new(&plan.venv_python)
        .args(["-m", "ensurepip", "--upgrade"])
        .status()
        .map_err(|source| BinaryError::PipBootstrapSpawn {
            command: cmd_text.clone(),
            source,
        })?;
    if !status.success() {
        return Err(BinaryError::PipBootstrapFailed {
            command: cmd_text,
            status: status.to_string(),
        });
    }
    Ok(())
}

fn simplify_canonical_path(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    path
}

fn canonical_or_normalized(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
    };
    let lexical = lexical_normalize(&absolute);
    let mut current = lexical.as_path();
    let mut tail: Vec<OsString> = Vec::new();
    loop {
        if let Ok(canonical) = std::fs::canonicalize(current) {
            let mut resolved = simplify_canonical_path(canonical);
            for component in tail.iter().rev() {
                resolved.push(component);
            }
            return resolved;
        }
        let Some(name) = current.file_name() else {
            return simplify_canonical_path(lexical);
        };
        let Some(parent) = current.parent() else {
            return simplify_canonical_path(lexical);
        };
        tail.push(name.to_os_string());
        current = parent;
    }
}

fn path_has_prefix(path: &Path, prefix: &Path) -> bool {
    #[cfg(windows)]
    {
        let path = path.to_string_lossy().to_lowercase();
        let prefix = prefix
            .to_string_lossy()
            .to_lowercase()
            .trim_end_matches(['\\', '/'])
            .to_string();
        if prefix.is_empty() {
            return true;
        }
        path == prefix
            || path
                .strip_prefix(&prefix)
                .is_some_and(|rest| rest.starts_with('\\') || rest.starts_with('/'))
    }
    #[cfg(not(windows))]
    {
        path == prefix || path.starts_with(prefix)
    }
}

fn protected_clean_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(unix)]
    {
        for path in [
            "/Applications",
            "/Library",
            "/System",
            "/Volumes",
            "/bin",
            "/boot",
            "/dev",
            "/etc",
            "/lib",
            "/lib64",
            "/lost+found",
            "/media",
            "/mnt",
            "/opt",
            "/private",
            "/proc",
            "/root",
            "/run",
            "/sbin",
            "/snap",
            "/srv",
            "/sys",
            "/usr",
            "/var",
        ] {
            roots.push(PathBuf::from(path));
        }
    }
    #[cfg(windows)]
    {
        for var in [
            "SystemRoot",
            "windir",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
        ] {
            if let Some(path) = std::env::var_os(var) {
                roots.push(PathBuf::from(path));
            }
        }
    }
    roots
        .into_iter()
        .map(|path| canonical_or_normalized(&path))
        .collect()
}

fn clean_entry_allowed(
    name: &str,
    artifact_base: &str,
    artifact_prefix: &str,
    entry_stem: Option<&str>,
) -> bool {
    if matches!(
        name,
        OUTPUT_MARKER | "SHA256SUMS" | ".pyspace-work" | ".pyspace-spec"
    ) {
        return true;
    }
    if name == artifact_base
        || name
            .strip_prefix(artifact_base)
            .is_some_and(|rest| rest.starts_with('.'))
    {
        return true;
    }
    if let Some(stem) = entry_stem {
        let stem_entries = [
            stem.to_string(),
            format!("{stem}.dist"),
            format!("{stem}.bin"),
            format!("{stem}.bin.exe"),
            format!("{stem}.exe"),
            format!("{stem}.build"),
        ];
        if stem_entries.iter().any(|entry| entry == name) {
            return true;
        }
    }
    // Older outputs from another project version are recognized when the
    // version component begins with a digit (PEP 440 versions do); anything
    // else is treated as unrelated user data.
    name.strip_prefix(artifact_prefix)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|version| version.chars().next().is_some_and(|c| c.is_ascii_digit()))
}

fn validate_clean_content(
    dir: &Path,
    artifact_base: &str,
    artifact_prefix: &str,
    entry_stem: Option<&str>,
) -> Result<(), BinaryError> {
    let entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    if entries.is_empty() {
        return Ok(());
    }
    if !path_is_real_file(&dir.join(OUTPUT_MARKER)) {
        return Err(BinaryError::CleanMissingMarker {
            path: dir.to_path_buf(),
        });
    }
    for entry in entries {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !clean_entry_allowed(&name, artifact_base, artifact_prefix, entry_stem) {
            return Err(BinaryError::CleanNotBuildOutput {
                path: dir.to_path_buf(),
                entry: name.into_owned(),
            });
        }
    }
    Ok(())
}

fn validate_output_path(root: &Path, output_dir: &Path) -> Result<(), BinaryError> {
    if std::fs::symlink_metadata(output_dir).is_ok_and(|metadata| metadata.file_type().is_symlink())
    {
        return Err(BinaryError::OutputIsSymlink(output_dir.to_path_buf()));
    }
    if let Ok(relative) = output_dir.strip_prefix(root) {
        let mut current = root.to_path_buf();
        for component in relative.components() {
            let std::path::Component::Normal(name) = component else {
                continue;
            };
            current.push(name);
            match std::fs::symlink_metadata(&current) {
                Ok(metadata) if metadata.file_type().is_symlink() => {
                    return Err(BinaryError::OutputIsSymlink(current));
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    }
    Ok(())
}

fn validate_clean_target(
    root: &Path,
    dir: &Path,
    artifact_base: &str,
    artifact_prefix: &str,
    entry_stem: Option<&str>,
) -> Result<(), BinaryError> {
    let dir_c = canonical_or_normalized(dir);
    let root_c = canonical_or_normalized(root);
    let cwd = std::env::current_dir()
        .ok()
        .map(|p| canonical_or_normalized(&p));
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .map(|p| canonical_or_normalized(&p));
    let temp = canonical_or_normalized(&std::env::temp_dir());
    let unsafe_target = path_has_prefix(&root_c, &dir_c)
        || cwd.as_ref().is_some_and(|c| path_has_prefix(c, &dir_c))
        || home.as_ref().is_some_and(|h| path_has_prefix(h, &dir_c))
        || path_has_prefix(&temp, &dir_c)
        || dir_c.parent().is_none()
        || dir_c.as_os_str().is_empty();
    if unsafe_target {
        return Err(BinaryError::UnsafeClean(dir_c));
    }

    if let Ok(relative) = dir_c.strip_prefix(&root_c) {
        let components: Vec<_> = relative
            .components()
            .filter_map(|component| match component {
                std::path::Component::Normal(name) => Some(name),
                _ => None,
            })
            .collect();
        let control_dir = components.iter().any(|name| {
            let name = name.to_string_lossy();
            [".git", ".hg", ".svn", ".venv", ".pyspace"]
                .iter()
                .any(|protected| name.eq_ignore_ascii_case(protected))
        });
        let source_dir = components.first().is_some_and(|name| {
            let name = name.to_string_lossy();
            ["src", "tests", "test", "doc", "docs", ".github", ".gitlab"]
                .iter()
                .any(|protected| name.eq_ignore_ascii_case(protected))
        });
        if control_dir || source_dir {
            return Err(BinaryError::UnsafeClean(dir_c));
        }
    }

    let inside_temp = path_has_prefix(&dir_c, &temp) && dir_c != temp;
    if !path_has_prefix(&dir_c, &root_c) && !inside_temp {
        let protected = protected_clean_roots();
        if protected
            .iter()
            .any(|protected| path_has_prefix(&dir_c, protected))
        {
            return Err(BinaryError::UnsafeClean(dir_c));
        }
    }

    match std::fs::symlink_metadata(dir) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() || !metadata.is_dir() {
                return Err(BinaryError::UnsafeClean(dir_c));
            }
            validate_clean_content(&dir_c, artifact_base, artifact_prefix, entry_stem)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn clean_output_dir(plan: &BinaryPlan) -> Result<(), BinaryError> {
    validate_clean_target(
        &plan.root,
        &plan.output_dir,
        &plan.artifact_base,
        &plan.artifact_prefix,
        entry_stem(&plan.entry).as_deref(),
    )?;
    remove_path_no_follow(&plan.output_dir)
}

fn run_streaming(cmd: &CommandSpec) -> Result<std::process::ExitStatus, std::io::Error> {
    cmd.command().status()
}

pub fn execute_build(plan: &BinaryPlan) -> Result<BinaryBuildResult, BinaryError> {
    if plan.dry_run {
        return Ok(BinaryBuildResult {
            artifact: PathBuf::new(),
            archive: None,
            checksum_file: None,
            checksum_entries: Vec::new(),
        });
    }
    if !plan.entry.is_file() {
        return Err(BinaryError::MissingEntry(plan.entry.clone()));
    }
    create_venv_if_missing(plan)?;
    if !is_executable_file(&plan.venv_python) {
        return Err(BinaryError::MissingVenvPython(plan.venv_python.clone()));
    }

    if !plan.bundler_present || !is_executable_file(&plan.bundler_path) {
        if !plan.auto_install {
            let install = plan
                .installer
                .as_ref()
                .map(CommandSpec::display)
                .unwrap_or_else(|| format!("install {}", plan.backend.pip_package()));
            return Err(BinaryError::BundlerMissing {
                backend: plan.backend,
                venv: plan.venv_root.clone(),
                install,
            });
        }
        let installer = plan
            .installer
            .clone()
            .unwrap_or_else(|| installer_command(plan.backend, &plan.venv_python));
        if installer.program == plan.venv_python {
            ensure_venv_pip(plan)?;
        }
        let command_text = installer.display();
        println!(
            "Installing {} into {} via {}",
            plan.backend,
            plan.venv_root.display(),
            command_text
        );
        let status = run_streaming(&installer).map_err(|source| BinaryError::InstallerSpawn {
            command: command_text.clone(),
            source,
        })?;
        if !status.success() {
            return Err(BinaryError::InstallerFailed {
                command: command_text,
                status: status.to_string(),
                backend: plan.backend,
            });
        }
        if !is_executable_file(&plan.bundler_path) {
            return Err(BinaryError::BundlerStillMissing {
                backend: plan.backend,
                path: plan.bundler_path.clone(),
            });
        }
    }

    if plan.clean {
        clean_output_dir(plan)?;
    }
    std::fs::create_dir_all(&plan.output_dir)?;
    std::fs::create_dir_all(&plan.work_dir)?;
    std::fs::create_dir_all(&plan.spec_dir)?;
    write_file_replacing(
        &plan.output_dir.join(OUTPUT_MARKER),
        b"managed by pyspace build --binary\n",
    )?;
    let baseline = ArtifactBaseline::capture(plan);

    let command_text = plan.bundler_command.display();
    let status =
        run_streaming(&plan.bundler_command).map_err(|source| BinaryError::BundlerSpawn {
            command: command_text.clone(),
            source,
        })?;
    if !status.success() {
        return Err(BinaryError::BundlerFailed {
            backend: plan.backend,
            status: status.to_string(),
        });
    }

    if plan.backend == Backend::Nuitka && plan.mode == Mode::Onedir {
        normalize_nuitka_onedir_output(
            &plan.output_dir,
            &plan.entry,
            &plan.artifact_base,
            &plan.executable_name,
            &baseline,
        )?;
    }
    let artifact = locate_artifact(plan, &baseline)?;

    let archive = if plan.archive_path.is_some() {
        Some(create_archive(
            &artifact,
            &plan.output_dir,
            &plan.artifact_base,
            cfg!(windows),
        )?)
    } else {
        None
    };

    let mut checksum_file = None;
    let mut checksum_entries = Vec::new();
    if plan.checksum {
        let target = match &archive {
            Some(archive) => archive.clone(),
            None => checksum_target_for(&artifact, plan)?,
        };
        let (path, entries) = write_checksum_file(&plan.output_dir, &[target])?;
        checksum_file = Some(path);
        checksum_entries = entries;
    }

    Ok(BinaryBuildResult {
        artifact,
        archive,
        checksum_file,
        checksum_entries,
    })
}

fn entry_stem(entry: &Path) -> Option<String> {
    entry
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FileStamp {
    len: u64,
    modified: Option<std::time::SystemTime>,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_file() {
        return None;
    }
    Some(FileStamp {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// Snapshot candidate executables before invoking the bundler so a stale
/// artifact from an earlier run cannot be mistaken for fresh output.
#[derive(Debug, Default)]
struct ArtifactBaseline {
    files: HashMap<PathBuf, FileStamp>,
}

fn expected_executable_paths(
    dir: &Path,
    artifact_base: &str,
    executable_name: &str,
) -> Vec<PathBuf> {
    let mut paths = vec![dir.join(executable_name)];
    if artifact_base != executable_name {
        paths.push(dir.join(artifact_base));
    }
    paths
}

fn possible_artifact_executables(plan: &BinaryPlan) -> Vec<PathBuf> {
    let out = &plan.output_dir;
    let mut paths = Vec::new();
    match plan.backend {
        Backend::PyInstaller => match plan.mode {
            Mode::Onedir => paths.extend(expected_executable_paths(
                &out.join(&plan.artifact_base),
                &plan.artifact_base,
                &plan.executable_name,
            )),
            Mode::Onefile => paths.push(out.join(&plan.executable_name)),
        },
        Backend::Nuitka => match plan.mode {
            Mode::Onedir => {
                for dir in nuitka_dist_candidates(out, &plan.entry, &plan.artifact_base) {
                    paths.extend(expected_executable_paths(
                        &dir,
                        &plan.artifact_base,
                        &plan.executable_name,
                    ));
                }
            }
            Mode::Onefile => {
                paths.push(out.join(&plan.executable_name));
                paths.push(out.join(format!("{}.bin", plan.artifact_base)));
                paths.push(out.join(format!("{}.bin.exe", plan.artifact_base)));
                paths.push(out.join(&plan.artifact_base));
                if let Some(stem) = entry_stem(&plan.entry) {
                    paths.push(out.join(format!("{stem}.bin")));
                    paths.push(out.join(format!("{stem}.bin.exe")));
                }
            }
        },
    }
    paths
}

impl ArtifactBaseline {
    fn capture(plan: &BinaryPlan) -> Self {
        let files = possible_artifact_executables(plan)
            .into_iter()
            .filter_map(|path| file_stamp(&path).map(|stamp| (path, stamp)))
            .collect();
        Self { files }
    }

    fn is_fresh(&self, path: &Path) -> bool {
        let Some(current) = file_stamp(path) else {
            return false;
        };
        match self.files.get(path) {
            Some(previous) => previous != &current,
            None => true,
        }
    }
}

fn dir_has_expected_executable(dir: &Path, artifact_base: &str, executable_name: &str) -> bool {
    expected_executable_paths(dir, artifact_base, executable_name)
        .iter()
        .any(|path| path_is_real_file(path))
}

fn dir_has_fresh_executable(
    dir: &Path,
    artifact_base: &str,
    executable_name: &str,
    baseline: &ArtifactBaseline,
) -> bool {
    expected_executable_paths(dir, artifact_base, executable_name)
        .iter()
        .any(|path| baseline.is_fresh(path))
}

/// Nuitka names standalone output directories after the entry module
/// (`main.dist`), even when `--output-filename` sets a different executable
/// name. Return the possible directories so callers can normalize a fresh
/// result and locate the artifact.
fn nuitka_dist_candidates(output_dir: &Path, entry: &Path, artifact_base: &str) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(stem) = entry_stem(entry) {
        candidates.push(output_dir.join(format!("{stem}.dist")));
    }
    candidates.push(output_dir.join(format!("{artifact_base}.dist")));
    let mut discovered: Vec<(PathBuf, std::time::SystemTime)> = std::fs::read_dir(output_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = entry.file_name();
            let file_type = entry.file_type().ok()?;
            if !file_type.is_dir() || !name.to_string_lossy().ends_with(".dist") {
                return None;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            Some((path, modified))
        })
        .collect();
    discovered.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (path, _) in discovered {
        if !candidates.contains(&path) {
            candidates.push(path);
        }
    }
    candidates.push(output_dir.join(artifact_base));
    candidates
}

#[cfg(test)]
fn nuitka_dist_dir(
    output_dir: &Path,
    entry: &Path,
    artifact_base: &str,
    executable_name: &str,
) -> Option<PathBuf> {
    nuitka_dist_candidates(output_dir, entry, artifact_base)
        .into_iter()
        .find(|path| {
            path_is_real_dir(path)
                && dir_has_expected_executable(path, artifact_base, executable_name)
        })
}

fn fresh_nuitka_dist_dir(
    output_dir: &Path,
    entry: &Path,
    artifact_base: &str,
    executable_name: &str,
    baseline: &ArtifactBaseline,
) -> Option<PathBuf> {
    nuitka_dist_candidates(output_dir, entry, artifact_base)
        .into_iter()
        .find(|path| {
            path_is_real_dir(path)
                && dir_has_fresh_executable(path, artifact_base, executable_name, baseline)
        })
}

fn normalize_nuitka_onedir_output(
    output_dir: &Path,
    entry: &Path,
    artifact_base: &str,
    executable_name: &str,
    baseline: &ArtifactBaseline,
) -> Result<(), BinaryError> {
    let Some(found) =
        fresh_nuitka_dist_dir(output_dir, entry, artifact_base, executable_name, baseline)
    else {
        return Ok(());
    };
    let target = output_dir.join(artifact_base);
    if found == target {
        return Ok(());
    }
    if let Ok(metadata) = std::fs::symlink_metadata(&target) {
        // Never delete an unrelated regular file that happens to share the
        // artifact directory name; only replace a managed output directory
        // (containing the expected executable) or a symlink (which is
        // unlinked without following its target).
        let ft = metadata.file_type();
        if !ft.is_symlink()
            && (!ft.is_dir()
                || !dir_has_expected_executable(&target, artifact_base, executable_name))
        {
            return Err(BinaryError::ExistingOutputDir(target));
        }
    }
    remove_path_no_follow(&target)?;
    std::fs::rename(&found, &target)?;
    Ok(())
}

fn locate_artifact(plan: &BinaryPlan, baseline: &ArtifactBaseline) -> Result<PathBuf, BinaryError> {
    let missing = |path: PathBuf| BinaryError::MissingArtifact {
        backend: plan.backend,
        path,
    };
    match plan.backend {
        Backend::PyInstaller => match plan.mode {
            Mode::Onedir => {
                let dir = plan.output_dir.join(&plan.artifact_base);
                if path_is_real_dir(&dir)
                    && dir_has_fresh_executable(
                        &dir,
                        &plan.artifact_base,
                        &plan.executable_name,
                        baseline,
                    )
                {
                    return Ok(dir);
                }
                Err(missing(dir))
            }
            Mode::Onefile => {
                let file = plan.output_dir.join(&plan.executable_name);
                if baseline.is_fresh(&file) {
                    return Ok(file);
                }
                Err(missing(file))
            }
        },
        Backend::Nuitka => {
            let candidates: Vec<PathBuf> = match plan.mode {
                Mode::Onedir => {
                    nuitka_dist_candidates(&plan.output_dir, &plan.entry, &plan.artifact_base)
                }
                Mode::Onefile => {
                    let out = &plan.output_dir;
                    let mut files = vec![
                        out.join(&plan.executable_name),
                        out.join(format!("{}.bin", plan.artifact_base)),
                        out.join(format!("{}.bin.exe", plan.artifact_base)),
                        out.join(&plan.artifact_base),
                    ];
                    if let Some(stem) = entry_stem(&plan.entry) {
                        files.push(out.join(format!("{stem}.bin")));
                        files.push(out.join(format!("{stem}.bin.exe")));
                    }
                    files
                }
            };
            for candidate in &candidates {
                let matched = match plan.mode {
                    Mode::Onedir => {
                        path_is_real_dir(candidate)
                            && dir_has_fresh_executable(
                                candidate,
                                &plan.artifact_base,
                                &plan.executable_name,
                                baseline,
                            )
                    }
                    Mode::Onefile => baseline.is_fresh(candidate),
                };
                if matched {
                    return Ok(candidate.clone());
                }
            }
            Err(missing(
                candidates
                    .into_iter()
                    .next()
                    .unwrap_or_else(|| plan.output_dir.clone()),
            ))
        }
    }
}

fn checksum_target_for(artifact: &Path, plan: &BinaryPlan) -> Result<PathBuf, BinaryError> {
    if path_is_real_file(artifact) {
        return Ok(artifact.to_path_buf());
    }
    let direct = [
        artifact.join(&plan.executable_name),
        artifact.join(&plan.artifact_base),
        artifact.join(format!("{}.bin", plan.artifact_base)),
    ];
    for candidate in direct {
        if path_is_real_file(&candidate) {
            return Ok(candidate);
        }
    }
    find_file_named(artifact, &plan.executable_name)
        .or_else(|| find_file_named(artifact, &plan.artifact_base))
        .ok_or_else(|| BinaryError::MissingArtifact {
            backend: plan.backend,
            path: artifact.join(&plan.executable_name),
        })
}

fn find_file_named(dir: &Path, name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_file() && path_is_real_file(&path) && entry.file_name() == OsStr::new(name)
        {
            return Some(path);
        }
        if file_type.is_dir() {
            subdirs.push(path);
        }
    }
    subdirs.sort();
    subdirs
        .into_iter()
        .find_map(|sub| find_file_named(&sub, name))
}

fn remove_existing_non_dir(path: &Path) -> Result<(), BinaryError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_dir() {
                return Err(BinaryError::Archive(format!(
                    "refusing to overwrite directory `{}`",
                    path.display()
                )));
            }
            remove_path_no_follow(path)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

fn write_file_replacing(path: &Path, bytes: &[u8]) -> Result<(), BinaryError> {
    remove_existing_non_dir(path)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

fn create_archive(
    artifact: &Path,
    output_dir: &Path,
    base: &str,
    use_zip: bool,
) -> Result<PathBuf, BinaryError> {
    let ext = archive_extension(use_zip);
    let dest = output_dir.join(format!("{base}.{ext}"));
    remove_existing_non_dir(&dest)?;
    if use_zip {
        write_zip_archive(artifact, &dest)?;
    } else {
        write_tar_gz_archive(artifact, &dest)?;
    }
    Ok(dest)
}

fn write_tar_gz_archive(artifact: &Path, dest: &Path) -> Result<(), BinaryError> {
    let file = std::fs::File::create(dest)?;
    let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    builder.follow_symlinks(false);
    let root_name = artifact.file_name().ok_or_else(|| {
        BinaryError::Archive(format!("artifact {} has no file name", artifact.display()))
    })?;
    if artifact.is_dir() {
        builder
            .append_dir_all(root_name, artifact)
            .map_err(|e| BinaryError::Archive(e.to_string()))?;
    } else {
        builder
            .append_path_with_name(artifact, root_name)
            .map_err(|e| BinaryError::Archive(e.to_string()))?;
    }
    builder
        .finish()
        .map_err(|e| BinaryError::Archive(e.to_string()))?;
    let encoder = builder
        .into_inner()
        .map_err(|e| BinaryError::Archive(e.to_string()))?;
    encoder
        .finish()
        .map_err(|e| BinaryError::Archive(e.to_string()))?;
    Ok(())
}

fn write_zip_archive(artifact: &Path, dest: &Path) -> Result<(), BinaryError> {
    let file = std::fs::File::create(dest)?;
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let root_name = artifact
        .file_name()
        .ok_or_else(|| {
            BinaryError::Archive(format!("artifact {} has no file name", artifact.display()))
        })?
        .to_string_lossy()
        .replace('\\', "/");
    if artifact.is_dir() {
        add_zip_dir(&mut writer, artifact, Path::new(""), &root_name, options)?;
    } else {
        writer.start_file(root_name, options)?;
        let mut f = std::fs::File::open(artifact)?;
        std::io::copy(&mut f, &mut writer)?;
    }
    writer.finish()?;
    Ok(())
}

fn add_zip_dir(
    writer: &mut zip::ZipWriter<std::fs::File>,
    dir: &Path,
    rel: &Path,
    root: &str,
    options: zip::write::SimpleFileOptions,
) -> Result<(), BinaryError> {
    let mut entries: Vec<_> = std::fs::read_dir(dir)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        let next_rel = rel.join(&name);
        let mut archive_name = format!("{root}/{}", next_rel.to_string_lossy().replace('\\', "/"));
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            archive_name.push('/');
            writer.add_directory(archive_name, options)?;
            add_zip_dir(writer, &path, &next_rel, root, options)?;
        } else if file_type.is_file() {
            writer.start_file(archive_name, options)?;
            let mut f = std::fs::File::open(&path)?;
            std::io::copy(&mut f, writer)?;
        } else if file_type.is_symlink() {
            return Err(BinaryError::Archive(format!(
                "cannot archive symbolic link `{}` in zip output",
                path.display()
            )));
        } else {
            return Err(BinaryError::Archive(format!(
                "cannot archive special file `{}` in zip output",
                path.display()
            )));
        }
    }
    Ok(())
}

fn sha256_hex(path: &Path) -> Result<String, BinaryError> {
    let mut f = std::fs::File::open(path)?;
    let mut hasher = sha2::Sha256::new();
    let mut buf = [0u8; 64 * 1024];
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

fn write_checksum_file(
    output_dir: &Path,
    files: &[PathBuf],
) -> Result<(PathBuf, Vec<(String, String)>), BinaryError> {
    let mut entries = Vec::with_capacity(files.len());
    for file in files {
        let name = file
            .strip_prefix(output_dir)
            .ok()
            .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            .filter(|rel| !rel.is_empty())
            .or_else(|| file.file_name().map(|n| n.to_string_lossy().into_owned()))
            .ok_or_else(|| {
                BinaryError::Archive(format!("artifact {} has no file name", file.display()))
            })?;
        let hash = sha256_hex(file)?;
        entries.push((hash, name));
    }
    entries.sort_by(|a, b| a.1.cmp(&b.1));
    let mut body = String::new();
    for (hash, name) in &entries {
        body.push_str(&format!("{hash}  {name}\n"));
    }
    let path = output_dir.join("SHA256SUMS");
    write_file_replacing(&path, body.as_bytes())?;
    Ok((path, entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_project(dir: &Path, name: &str, version: Option<&str>) {
        let mut manifest = format!("[project]\nname = \"{name}\"\n");
        if let Some(version) = version {
            manifest.push_str(&format!("version = \"{version}\"\n"));
        }
        manifest.push_str("dependencies = []\n");
        fs::write(dir.join("pyproject.toml"), manifest).unwrap();
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/main.py"), "print('hi')\n").unwrap();
    }

    fn default_options() -> BinaryBuildOptions {
        BinaryBuildOptions {
            entry: None,
            backend: Backend::PyInstaller,
            mode: Mode::Onedir,
            auto_install: true,
            output: PathBuf::from("dist/binaries"),
            archive: false,
            checksum: false,
            clean: false,
            dry_run: true,
            python: None,
        }
    }

    fn fake_bundler(venv_root: &Path, backend: Backend) -> PathBuf {
        let bin = venv_bin_dir(venv_root);
        fs::create_dir_all(&bin).unwrap();
        let name = if cfg!(windows) {
            format!("{}.exe", backend.executable_name())
        } else {
            backend.executable_name().to_string()
        };
        let path = bin.join(name);
        fs::write(&path, b"fake").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        path
    }

    #[test]
    fn normalizes_project_name_and_version() {
        let (base, warning) =
            artifact_base_name("My_Cool.App", Some("1.2.3"), Path::new("/tmp/proj"));
        assert_eq!(base, "my-cool-app-1.2.3");
        assert!(warning.is_none());
    }

    #[test]
    fn fallback_name_uses_directory_and_zero_version() {
        let (base, warning) = artifact_base_name("My_App", None, Path::new("/tmp/my-proj-dir"));
        assert_eq!(base, "my-proj-dir-0.0.0");
        assert!(warning.unwrap().contains("version"));
    }

    #[test]
    fn artifact_names_cannot_escape_output_directory() {
        let (base, prefix, warning) = artifact_identity(
            "../../Evil/Name",
            Some("1.0/../../bad\ninject"),
            Path::new("/tmp/proj"),
        );
        assert_eq!(prefix, "evil-name");
        assert!(warning.is_none());
        assert!(!base.contains('/'), "{base}");
        assert!(!base.contains('\\'), "{base}");
        assert!(!base.contains('\n'), "{base}");
        assert!(base.starts_with("evil-name-"), "{base}");
        assert_eq!(
            Path::new(&base).components().count(),
            1,
            "artifact must be one path component: {base}"
        );

        let (fallback, fallback_prefix, warning) =
            artifact_identity("Project", None, Path::new("/tmp/weird dir\n"));
        assert!(warning.is_some());
        assert_eq!(fallback_prefix, "weird-dir");
        assert_eq!(fallback, "weird-dir-0.0.0");
    }

    #[test]
    fn output_must_be_nonempty_and_not_project_root() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), "output-proj", Some("1.0.0"));
        let project = crate::project::parse(dir.path()).unwrap();

        let mut options = default_options();
        options.output = PathBuf::new();
        assert!(matches!(
            plan_build(dir.path(), &project, &options).unwrap_err(),
            BinaryError::EmptyOutput
        ));

        let mut options = default_options();
        options.output = PathBuf::from(".");
        assert!(matches!(
            plan_build(dir.path(), &project, &options).unwrap_err(),
            BinaryError::OutputIsProjectRoot(_)
        ));

        options.clean = true;
        assert!(matches!(
            plan_build(dir.path(), &project, &options).unwrap_err(),
            BinaryError::UnsafeClean(_)
        ));
    }

    #[test]
    fn windows_executable_gets_exe_suffix() {
        assert_eq!(executable_file_name("app-1.0", false), "app-1.0");
        assert_eq!(executable_file_name("app-1.0", true), "app-1.0.exe");
        assert_eq!(archive_extension(false), "tar.gz");
        assert_eq!(archive_extension(true), "zip");
    }

    #[test]
    fn default_entry_and_override_are_resolved() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), "entry-proj", Some("0.2.0"));
        let project = crate::project::parse(dir.path()).unwrap();

        let mut options = default_options();
        let plan = plan_build(dir.path(), &project, &options).unwrap();
        assert_eq!(plan.entry, dir.path().join("src/main.py"));
        assert_eq!(plan.artifact_base, "entry-proj-0.2.0");
        assert_eq!(plan.executable_name, "entry-proj-0.2.0");

        options.entry = Some(PathBuf::from("app/cli.py"));
        let plan = plan_build(dir.path(), &project, &options).unwrap();
        assert_eq!(plan.entry, dir.path().join("app/cli.py"));
    }

    #[test]
    fn dry_run_plan_contains_required_bundler_flags() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), "flag-proj", Some("1.0.0"));
        let project = crate::project::parse(dir.path()).unwrap();
        let options = default_options();
        let plan = plan_build(dir.path(), &project, &options).unwrap();
        let text = render_plan(&plan).join("\n");
        assert!(text.contains("entry:"), "{text}");
        assert!(text.contains("artifact: flag-proj-1.0.0"), "{text}");
        let cmd = plan.bundler_command.display();
        for flag in [
            "--name",
            "--onedir",
            "--distpath",
            "--workpath",
            "--specpath",
            "--noconfirm",
        ] {
            assert!(cmd.contains(flag), "missing {flag} in {cmd}");
        }
        assert!(cmd.contains(&plan.entry.display().to_string()), "{cmd}");
        // The installer line is present in dry-run output when missing.
        if !plan.bundler_present {
            assert!(text.contains("installer:"), "{text}");
            let installer = plan.installer.as_ref().unwrap().display();
            assert!(installer.contains("pip install"), "{installer}");
            assert!(installer.contains("pyinstaller"), "{installer}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn nuitka_path_arguments_preserve_non_utf8_paths() {
        use std::os::unix::ffi::OsStringExt;

        let output = PathBuf::from(OsString::from_vec(vec![b'o', b'u', b't', 0xff]));
        let spec = bundler_command(&BundlerCommandArgs {
            backend: Backend::Nuitka,
            mode: Mode::Onedir,
            artifact_base: "demo-1.0.0",
            executable_name: "demo-1.0.0",
            entry: Path::new("/tmp/proj/src/main.py"),
            output_dir: &output,
            work_dir: Path::new("/tmp/work"),
            spec_dir: Path::new("/tmp/spec"),
            bundler_path: Path::new("/tmp/nuitka"),
        });
        let output_arg = spec
            .args
            .iter()
            .find(|arg| arg.to_string_lossy().starts_with("--output-dir="))
            .unwrap();
        let mut prefix = OsString::from("--output-dir=");
        prefix.push(&output);
        assert_eq!(output_arg, &prefix);
    }

    #[test]
    fn onefile_mode_switches_flag() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), "mode-proj", Some("1.0.0"));
        fake_bundler(&dir.path().join(".venv"), Backend::PyInstaller);
        let project = crate::project::parse(dir.path()).unwrap();
        let mut options = default_options();
        options.mode = Mode::Onefile;
        let plan = plan_build(dir.path(), &project, &options).unwrap();
        let cmd = plan.bundler_command.display();
        assert!(cmd.contains("--onefile"), "{cmd}");
        assert!(!cmd.contains("--onedir"), "{cmd}");
        assert!(plan.bundler_present);
        assert!(plan.installer.is_none());
    }

    #[test]
    fn no_auto_install_fails_when_bundler_missing() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), "noauto-proj", Some("1.0.0"));
        let project = crate::project::parse(dir.path()).unwrap();
        let mut options = default_options();
        options.auto_install = false;
        let err = plan_build(dir.path(), &project, &options).unwrap_err();
        let text = err.to_string();
        assert!(text.contains("pyinstaller"), "{text}");
        assert!(text.contains("--no-auto-install"), "{text}");
        assert!(text.contains("pip install"), "{text}");
    }

    #[test]
    fn no_binary_tool_section_required() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), "plain-proj", Some("0.1.0"));
        let project = crate::project::parse(dir.path()).unwrap();
        assert!(plan_build(dir.path(), &project, &default_options()).is_ok());
    }

    #[test]
    fn finds_compiler_in_custom_path_and_cc_override() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        let cc = bin.join("mycc");
        fs::write(&cc, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path_var = OsString::from(bin.as_os_str());
        assert!(find_c_compiler_in_path(&path_var, None).is_none());
        assert_eq!(
            find_c_compiler_in_path(&path_var, Some(OsStr::new("mycc"))),
            Some(cc)
        );
        // Explicitly set but blank/quoted-empty CC must not fall back.
        assert!(find_c_compiler_in_path(&path_var, Some(OsStr::new(""))).is_none());
        assert!(find_c_compiler_in_path(&path_var, Some(OsStr::new("\"\" --flag"))).is_none());
    }

    #[test]
    fn archive_and_checksum_are_generated_in_rust() {
        let dir = tempfile::tempdir().unwrap();
        let artifact = dir.path().join("app-1.0");
        fs::create_dir_all(&artifact).unwrap();
        fs::write(artifact.join("app-1.0"), b"binary").unwrap();
        fs::write(artifact.join("lib.txt"), b"lib").unwrap();

        let tar_path = create_archive(&artifact, dir.path(), "app-1.0", false).unwrap();
        assert!(tar_path.ends_with("app-1.0.tar.gz"));
        assert!(tar_path.is_file());

        let zip_path = create_archive(&artifact, dir.path(), "app-1.0", true).unwrap();
        assert!(zip_path.ends_with("app-1.0.zip"));
        let file = fs::File::open(&zip_path).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let names: Vec<_> = (0..archive.len())
            .map(|i| archive.by_index(i).unwrap().name().unwrap().into_owned())
            .collect();
        assert!(names.iter().any(|n| n == "app-1.0/app-1.0"), "{names:?}");

        let (checksum_path, entries) = write_checksum_file(dir.path(), &[tar_path]).unwrap();
        assert_eq!(checksum_path.file_name().unwrap(), "SHA256SUMS");
        assert_eq!(entries.len(), 1);
        let body = fs::read_to_string(&checksum_path).unwrap();
        assert!(body.contains("  app-1.0.tar.gz\n"), "{body}");
        assert_eq!(body.split_whitespace().next().unwrap().len(), 64);
    }

    #[test]
    fn clean_rejects_ancestor_of_project() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "clean-proj", Some("1.0.0"));
        let project = crate::project::parse(&project_dir).unwrap();
        let mut options = default_options();
        options.output = dir.path().to_path_buf();
        options.clean = true;
        let err = plan_build(&project_dir, &project, &options).unwrap_err();
        assert!(matches!(err, BinaryError::UnsafeClean(_)));
    }

    #[test]
    fn clean_rejects_parent_traversal_paths() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "clean-proj", Some("1.0.0"));
        let project = crate::project::parse(&project_dir).unwrap();
        for output in ["..", "nested/../..", "foo/../.."] {
            let mut options = default_options();
            options.output = PathBuf::from(output);
            options.clean = true;
            let err = plan_build(&project_dir, &project, &options).unwrap_err();
            assert!(matches!(err, BinaryError::UnsafeClean(_)), "{output}");
        }

        let mut options = default_options();
        options.output = PathBuf::from("nested/../out");
        options.clean = true;
        let plan = plan_build(&project_dir, &project, &options).unwrap();
        assert_eq!(plan.output_dir, project_dir.join("out"));
    }

    #[cfg(unix)]
    #[test]
    fn output_rejects_symlinked_paths() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&project_dir).unwrap();
        fs::create_dir_all(&outside).unwrap();
        write_project(&project_dir, "symlink-out", Some("1.0.0"));
        let project = crate::project::parse(&project_dir).unwrap();

        std::os::unix::fs::symlink(&outside, project_dir.join("out-link")).unwrap();
        let mut options = default_options();
        options.output = PathBuf::from("out-link");
        assert!(matches!(
            plan_build(&project_dir, &project, &options).unwrap_err(),
            BinaryError::OutputIsSymlink(_)
        ));

        std::os::unix::fs::symlink(&outside, project_dir.join("linked-parent")).unwrap();
        let mut options = default_options();
        options.output = PathBuf::from("linked-parent/nested");
        assert!(matches!(
            plan_build(&project_dir, &project, &options).unwrap_err(),
            BinaryError::OutputIsSymlink(_)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn clean_rejects_symlink_to_ancestor() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "clean-proj", Some("1.0.0"));
        let link = project_dir.join("escape");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        let project = crate::project::parse(&project_dir).unwrap();
        let mut options = default_options();
        options.output = PathBuf::from("escape");
        options.clean = true;
        let err = plan_build(&project_dir, &project, &options).unwrap_err();
        assert!(matches!(
            err,
            BinaryError::OutputIsSymlink(_) | BinaryError::UnsafeClean(_)
        ));
    }

    #[test]
    fn clean_refuses_unrelated_project_directories() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "clean-proj", Some("1.0.0"));
        fs::create_dir_all(project_dir.join(".git")).unwrap();
        fs::write(project_dir.join(".git/config"), b"gitdir").unwrap();
        let project = crate::project::parse(&project_dir).unwrap();

        for output in ["src", "SRC", ".git", ".GIT"] {
            let mut options = default_options();
            options.output = PathBuf::from(output);
            options.clean = true;
            let err = plan_build(&project_dir, &project, &options).unwrap_err();
            assert!(
                matches!(err, BinaryError::UnsafeClean(_)),
                "{output}: {err}"
            );
        }
        assert!(project_dir.join("src/main.py").is_file());
        assert!(project_dir.join(".git/config").is_file());

        // Even an empty conventional source directory is protected.
        fs::remove_file(project_dir.join("src/main.py")).unwrap();
        let mut options = default_options();
        options.output = PathBuf::from("src");
        options.clean = true;
        assert!(matches!(
            plan_build(&project_dir, &project, &options).unwrap_err(),
            BinaryError::UnsafeClean(_)
        ));
    }

    #[test]
    fn clean_accepts_recognized_previous_output() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "Clean_Proj", Some("2.0.0"));
        let out = project_dir.join("dist/binaries");
        fs::create_dir_all(out.join("clean-proj-1.0.0")).unwrap();
        fs::write(out.join("clean-proj-1.0.0/app"), b"old").unwrap();
        fs::write(out.join("clean-proj-1.0.0.tar.gz"), b"old").unwrap();
        fs::write(out.join("SHA256SUMS"), b"old").unwrap();
        fs::write(out.join(OUTPUT_MARKER), b"marker").unwrap();
        fs::create_dir_all(out.join(".pyspace-work")).unwrap();
        let project = crate::project::parse(&project_dir).unwrap();

        let mut options = default_options();
        options.clean = true;
        let plan = plan_build(&project_dir, &project, &options).unwrap();
        assert_eq!(plan.artifact_prefix, "clean-proj");
        clean_output_dir(&plan).unwrap();
        assert!(!out.exists());
    }

    #[test]
    fn clean_refuses_temp_root_and_system_roots() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "clean-proj", Some("1.0.0"));
        let project = crate::project::parse(&project_dir).unwrap();

        let mut options = default_options();
        options.output = std::env::temp_dir();
        options.clean = true;
        assert!(matches!(
            plan_build(&project_dir, &project, &options).unwrap_err(),
            BinaryError::UnsafeClean(_)
        ));

        #[cfg(unix)]
        {
            let mut options = default_options();
            options.output = PathBuf::from("/usr");
            options.clean = true;
            assert!(matches!(
                plan_build(&project_dir, &project, &options).unwrap_err(),
                BinaryError::UnsafeClean(_)
            ));

            let link = project_dir.join("escape");
            std::os::unix::fs::symlink("/usr", &link).unwrap();
            let mut options = default_options();
            options.output = PathBuf::from("escape/pyspace-audit-nonexistent");
            options.clean = true;
            assert!(matches!(
                plan_build(&project_dir, &project, &options).unwrap_err(),
                BinaryError::OutputIsSymlink(_) | BinaryError::UnsafeClean(_)
            ));
        }
    }

    #[test]
    fn execute_rejects_existing_venv_without_python() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), "broken-venv", Some("1.0.0"));
        let venv = dir.path().join(".venv");
        fs::create_dir_all(&venv).unwrap();
        fs::write(venv.join("pyvenv.cfg"), b"home = /usr/bin\n").unwrap();
        let project = crate::project::parse(dir.path()).unwrap();
        let mut options = default_options();
        options.dry_run = false;
        let plan = plan_build(dir.path(), &project, &options).unwrap();
        let err = execute_build(&plan).unwrap_err();
        assert!(matches!(err, BinaryError::MissingVenvPython(_)), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn tar_archive_preserves_symlinks_without_following_them() {
        let dir = tempfile::tempdir().unwrap();
        let artifact = dir.path().join("app-1.0");
        fs::create_dir_all(&artifact).unwrap();
        fs::write(artifact.join("app-1.0"), b"binary").unwrap();
        let outside = dir.path().join("secret");
        fs::write(&outside, b"do-not-archive").unwrap();
        std::os::unix::fs::symlink(&outside, artifact.join("secret-link")).unwrap();

        let tar_path = create_archive(&artifact, dir.path(), "app-1.0", false).unwrap();
        let file = fs::File::open(&tar_path).unwrap();
        let decoder = flate2::read::GzDecoder::new(file);
        let mut archive = tar::Archive::new(decoder);
        let mut found_link = false;
        for entry in archive.entries().unwrap() {
            let mut entry = entry.unwrap();
            let path = entry.path().unwrap().into_owned();
            if path == Path::new("app-1.0/secret-link") {
                found_link = true;
                assert!(entry.header().entry_type().is_symlink(), "{path:?}");
                let mut contents = Vec::new();
                entry.read_to_end(&mut contents).unwrap();
                assert!(contents.is_empty(), "symlink target was followed");
            }
        }
        assert!(found_link);
    }

    #[cfg(unix)]
    #[test]
    fn archive_and_checksum_replace_symlinks_without_following() {
        let dir = tempfile::tempdir().unwrap();
        let artifact = dir.path().join("app-1.0");
        fs::create_dir_all(&artifact).unwrap();
        fs::write(artifact.join("app-1.0"), b"binary").unwrap();
        let victim = dir.path().join("victim");
        fs::write(&victim, b"keep").unwrap();
        let archive_link = dir.path().join("app-1.0.tar.gz");
        std::os::unix::fs::symlink(&victim, &archive_link).unwrap();
        let tar_path = create_archive(&artifact, dir.path(), "app-1.0", false).unwrap();
        assert_eq!(tar_path, archive_link);
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert!(
            !fs::symlink_metadata(&tar_path)
                .unwrap()
                .file_type()
                .is_symlink()
        );

        let checksum_link = dir.path().join("SHA256SUMS");
        std::os::unix::fs::symlink(&victim, &checksum_link).unwrap();
        write_checksum_file(dir.path(), &[tar_path]).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert!(
            !fs::symlink_metadata(&checksum_link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn locate_artifact_requires_expected_file_type() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "type-proj", Some("1.0.0"));
        fake_bundler(&project_dir.join(".venv"), Backend::PyInstaller);
        let project = crate::project::parse(&project_dir).unwrap();
        let mut options = default_options();
        options.mode = Mode::Onefile;
        let plan = plan_build(&project_dir, &project, &options).unwrap();
        // A stale directory must not satisfy a onefile artifact lookup.
        fs::create_dir_all(plan.output_dir.join(&plan.executable_name)).unwrap();
        let baseline = ArtifactBaseline::capture(&plan);
        let err = locate_artifact(&plan, &baseline).unwrap_err();
        assert!(matches!(err, BinaryError::MissingArtifact { .. }));
        fs::remove_dir_all(plan.output_dir.join(&plan.executable_name)).unwrap();
        fs::create_dir_all(&plan.output_dir).unwrap();
        fs::write(plan.output_dir.join(&plan.executable_name), b"ok").unwrap();
        assert_eq!(
            locate_artifact(&plan, &baseline).unwrap(),
            plan.output_dir.join(&plan.executable_name)
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_artifacts_and_directories_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "symlink-proj", Some("1.0.0"));
        fake_bundler(&project_dir.join(".venv"), Backend::PyInstaller);
        let project = crate::project::parse(&project_dir).unwrap();
        let mut options = default_options();
        options.mode = Mode::Onefile;
        let plan = plan_build(&project_dir, &project, &options).unwrap();
        fs::create_dir_all(&plan.output_dir).unwrap();

        let outside_file = dir.path().join("outside-binary");
        fs::write(&outside_file, b"outside").unwrap();
        std::os::unix::fs::symlink(&outside_file, plan.output_dir.join(&plan.executable_name))
            .unwrap();
        let baseline = ArtifactBaseline::capture(&plan);
        assert!(matches!(
            locate_artifact(&plan, &baseline).unwrap_err(),
            BinaryError::MissingArtifact { .. }
        ));

        let scan = dir.path().join("scan");
        let outside_dir = dir.path().join("outside-dir");
        fs::create_dir_all(&scan).unwrap();
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(outside_dir.join("needle"), b"outside").unwrap();
        let mut prefix = outside_file.parent().unwrap().join("outside-dir");
        prefix.push("needle");
        std::os::unix::fs::symlink(&prefix, scan.join("needle")).unwrap();
        std::os::unix::fs::symlink(&outside_dir, scan.join("linked-dir")).unwrap();
        assert!(find_file_named(&scan, "needle").is_none());

        // Normalization must replace a stale symlink without touching its target.
        let output = dir.path().join("nuitka-out");
        let victim = dir.path().join("victim-dir");
        fs::create_dir_all(&victim).unwrap();
        fs::write(victim.join("keep"), b"keep").unwrap();
        let target = output.join("demo-1.0.0");
        fs::create_dir_all(&output).unwrap();
        std::os::unix::fs::symlink(&victim, &target).unwrap();
        let baseline = ArtifactBaseline::default();
        let dist = output.join("main.dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(dist.join("demo-1.0.0"), b"new").unwrap();
        normalize_nuitka_onedir_output(
            &output,
            Path::new("/tmp/proj/src/main.py"),
            "demo-1.0.0",
            "demo-1.0.0",
            &baseline,
        )
        .unwrap();
        assert_eq!(fs::read(victim.join("keep")).unwrap(), b"keep");
        assert_eq!(fs::read(target.join("demo-1.0.0")).unwrap(), b"new");
    }

    #[test]
    fn nuitka_onedir_output_is_normalized_to_artifact_name() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("out");
        // A stale previous output with the expected executable must be
        // replaced by the freshly produced Nuitka `.dist` output.
        let stale = output.join("demo-1.0.0");
        fs::create_dir_all(&stale).unwrap();
        fs::write(stale.join("stale.txt"), b"old").unwrap();
        fs::write(stale.join("demo-1.0.0"), b"old-binary").unwrap();
        let stale_stamp = file_stamp(&stale.join("demo-1.0.0")).unwrap();
        let baseline = ArtifactBaseline {
            files: HashMap::from([(stale.join("demo-1.0.0"), stale_stamp)]),
        };
        let dist = output.join("main.dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(dist.join("demo-1.0.0"), b"new-binary").unwrap();

        normalize_nuitka_onedir_output(
            &output,
            Path::new("/tmp/proj/src/main.py"),
            "demo-1.0.0",
            "demo-1.0.0",
            &baseline,
        )
        .unwrap();

        let normalized = output.join("demo-1.0.0");
        assert!(!dist.exists());
        assert!(!normalized.join("stale.txt").exists());
        assert_eq!(
            fs::read(normalized.join("demo-1.0.0")).unwrap(),
            b"new-binary"
        );
        assert_eq!(
            nuitka_dist_dir(
                &output,
                Path::new("/tmp/proj/src/main.py"),
                "demo-1.0.0",
                "demo-1.0.0"
            ),
            Some(normalized)
        );
    }

    #[test]
    fn normalize_refuses_unrelated_existing_directory() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("out");
        let target = output.join("demo-1.0.0");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("notes.txt"), b"important").unwrap();
        let dist = output.join("main.dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(dist.join("demo-1.0.0"), b"new").unwrap();

        let err = normalize_nuitka_onedir_output(
            &output,
            Path::new("/tmp/proj/src/main.py"),
            "demo-1.0.0",
            "demo-1.0.0",
            &ArtifactBaseline::default(),
        )
        .unwrap_err();
        assert!(matches!(err, BinaryError::ExistingOutputDir(_)), "{err}");
        assert_eq!(fs::read(target.join("notes.txt")).unwrap(), b"important");
        assert!(dist.is_dir());
    }

    #[test]
    fn normalize_refuses_unrelated_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("out");
        let target = output.join("demo-1.0.0");
        fs::create_dir_all(&output).unwrap();
        fs::write(&target, b"important-file").unwrap();
        let dist = output.join("main.dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(dist.join("demo-1.0.0"), b"new").unwrap();

        let err = normalize_nuitka_onedir_output(
            &output,
            Path::new("/tmp/proj/src/main.py"),
            "demo-1.0.0",
            "demo-1.0.0",
            &ArtifactBaseline::default(),
        )
        .unwrap_err();
        assert!(matches!(err, BinaryError::ExistingOutputDir(_)), "{err}");
        assert_eq!(fs::read(&target).unwrap(), b"important-file");
        assert!(dist.is_dir());
    }

    #[test]
    fn stale_artifacts_are_not_accepted_as_fresh_output() {
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("demo-1.0.0");
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join("demo-1.0.0"), b"stale").unwrap();
        let baseline = ArtifactBaseline {
            files: HashMap::from([(
                output.join("demo-1.0.0"),
                file_stamp(&output.join("demo-1.0.0")).unwrap(),
            )]),
        };
        assert!(!baseline.is_fresh(&output.join("demo-1.0.0")));
        fs::write(output.join("fresh"), b"new").unwrap();
        assert!(baseline.is_fresh(&output.join("fresh")));

        // A stale `.dist` directory is not normalized as fresh output.
        let out_dir = dir.path().join("out");
        let dist = out_dir.join("main.dist");
        fs::create_dir_all(&dist).unwrap();
        fs::write(dist.join("demo-1.0.0"), b"stale").unwrap();
        let baseline = ArtifactBaseline {
            files: HashMap::from([(
                dist.join("demo-1.0.0"),
                file_stamp(&dist.join("demo-1.0.0")).unwrap(),
            )]),
        };
        normalize_nuitka_onedir_output(
            &out_dir,
            Path::new("/tmp/proj/src/main.py"),
            "demo-1.0.0",
            "demo-1.0.0",
            &baseline,
        )
        .unwrap();
        assert!(dist.is_dir());
        assert!(!out_dir.join("demo-1.0.0").exists());
    }

    #[test]
    fn clean_requires_marker_and_rejects_unrelated_entries() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "clean-proj", Some("2.0.0"));
        let project = crate::project::parse(&project_dir).unwrap();
        let out = project_dir.join("dist/binaries");
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("clean-proj-2.0.0.tar.gz"), b"old").unwrap();
        let options = default_options();
        let plan = plan_build(&project_dir, &project, &options).unwrap();
        assert!(matches!(
            clean_output_dir(&plan).unwrap_err(),
            BinaryError::CleanMissingMarker { .. }
        ));

        fs::write(out.join(OUTPUT_MARKER), b"marker").unwrap();
        fs::write(out.join("notes.txt"), b"user").unwrap();
        assert!(matches!(
            clean_output_dir(&plan).unwrap_err(),
            BinaryError::CleanNotBuildOutput { .. }
        ));
        assert!(out.join("notes.txt").is_file());

        // Interrupted Nuitka outputs named after the entry module are cleanable.
        fs::remove_file(out.join("notes.txt")).unwrap();
        fs::create_dir_all(out.join("main.dist")).unwrap();
        fs::write(out.join("main.bin"), b"partial").unwrap();
        let plan = plan_build(&project_dir, &project, &options).unwrap();
        clean_output_dir(&plan).unwrap();
        assert!(!out.exists());
    }

    #[test]
    fn output_rejects_ancestor_and_protected_root_without_clean() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "output-proj", Some("1.0.0"));
        let project = crate::project::parse(&project_dir).unwrap();

        let mut options = default_options();
        options.output = PathBuf::from("..");
        assert!(matches!(
            plan_build(&project_dir, &project, &options).unwrap_err(),
            BinaryError::OutputIsProjectAncestor(_)
        ));

        let mut options = default_options();
        options.output = std::env::temp_dir();
        assert!(matches!(
            plan_build(&project_dir, &project, &options).unwrap_err(),
            BinaryError::OutputIsProjectAncestor(_) | BinaryError::UnsafeOutput(_)
        ));

        #[cfg(unix)]
        {
            for path in ["/usr", "/usr/local/pyspace-output-test"] {
                let mut options = default_options();
                options.output = PathBuf::from(path);
                assert!(
                    matches!(
                        plan_build(&project_dir, &project, &options).unwrap_err(),
                        BinaryError::UnsafeOutput(_)
                    ),
                    "{path}"
                );
            }
        }
    }

    #[test]
    fn nuitka_onefile_prefers_fresh_bin_over_stale_artifact() {
        let dir = tempfile::tempdir().unwrap();
        let project_dir = dir.path().join("proj");
        fs::create_dir_all(&project_dir).unwrap();
        write_project(&project_dir, "nuitka-one", Some("1.0.0"));
        fake_bundler(&project_dir.join(".venv"), Backend::Nuitka);
        let project = crate::project::parse(&project_dir).unwrap();
        let mut options = default_options();
        options.backend = Backend::Nuitka;
        options.mode = Mode::Onefile;
        let plan = plan_build(&project_dir, &project, &options).unwrap();
        fs::create_dir_all(&plan.output_dir).unwrap();
        fs::write(plan.output_dir.join(&plan.artifact_base), b"stale").unwrap();
        let baseline = ArtifactBaseline::capture(&plan);
        fs::write(
            plan.output_dir.join(format!("{}.bin", plan.artifact_base)),
            b"fresh",
        )
        .unwrap();
        assert_eq!(
            locate_artifact(&plan, &baseline).unwrap(),
            plan.output_dir.join(format!("{}.bin", plan.artifact_base))
        );
    }

    #[test]
    fn fallback_directory_slug_trims_leading_punctuation() {
        assert_eq!(sanitize_directory_slug("-proj"), "proj");
        assert_eq!(sanitize_directory_slug(".proj"), "proj");
        assert_eq!(sanitize_directory_slug("..."), "project");
    }

    #[test]
    fn cc_override_supports_quoted_paths_and_flags() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("compiler bin");
        fs::create_dir_all(&bin).unwrap();
        let cc = bin.join("my cc");
        fs::write(&cc, b"#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&cc, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path_var = OsString::from("");
        let quoted = format!("\"{}\" --flag", cc.display());
        assert_eq!(
            find_c_compiler_in_path(&path_var, Some(OsStr::new(&quoted))),
            Some(cc)
        );
        assert!(find_c_compiler_in_path(&path_var, Some(OsStr::new("missing-cc"))).is_none());
    }
}
