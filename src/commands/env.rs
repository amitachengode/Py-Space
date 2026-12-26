//! Environment commands: `venv`, `run`, `activate`, `shell`, `which`.

use anyhow::Result;

use super::ephemeral::{self, ScriptMeta};
use super::{
    cache_root_for, ensure_venv, gitignore_extras, locked_package_names, project_client,
    venv_path_env,
};
use crate::cli;
use crate::{cache, gitignore, project, pypi, python, venv};

pub(crate) fn venv_cmd(args: &cli::VenvArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    if venv::exists(&root)
        && !args.clear
        && let Ok(prev) = python::describe(&venv::python_path(&venv::venv_path(&root)))
    {
        println!(
            "Existing venv uses {} ({})",
            prev.path.display(),
            prev.version
        );
    }
    // Resolve the interpreter before clearing so an invalid --python spec
    // doesn't destroy a working venv.
    let spec = args
        .python
        .clone()
        .or_else(|| project::load(&root).ok().and_then(|p| p.pyspace.python));
    let interpreter = python::select_with(&root, spec.as_deref())?;
    if args.clear {
        venv::clear(&root)?;
    }
    let v = venv::create(&root, &interpreter)?;
    let should_manage = project::load(&root)
        .map(|p| super::should_manage_gitignore(&root, &p))
        .unwrap_or_else(|_| {
            !crate::gitignore_registry::disabled_by_env()
                && (root.join(".git").exists() || root.join(".gitignore").exists())
        });
    if should_manage {
        let _ = gitignore::ensure(
            &root,
            &gitignore_extras(&root, &locked_package_names(&root)),
        );
    }
    println!(
        "Created venv at {} using {} ({})",
        v.path.display(),
        interpreter.path.display(),
        v.interpreter_version
    );
    println!("Venv python: {}", v.python.display());
    Ok(())
}

pub(crate) async fn run(args: &cli::RunArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let script_path = args
        .command
        .first()
        .and_then(|arg| existing_python_script(&cwd, arg));
    let script_meta = match &script_path {
        Some(path) => ephemeral::read_script_metadata(path)?,
        None => None,
    };
    if script_meta.is_some() || !args.with.is_empty() {
        return run_ephemeral(args, &cwd, script_path, script_meta).await;
    }

    // Existing behavior: project environment, with no args running src/main.py.
    let root = project::find_project_root(&cwd)?;
    let manifest = project::load(&cwd)?;
    let python_spec = manifest.pyspace.python.clone();
    if !args.group.is_empty() || args.no_default_groups {
        // Explicit group selection syncs the selected closure into `.venv`
        // before running; without group flags `run` keeps its existing
        // no-sync behavior.
        let selection = super::project::GroupSelection {
            groups: args.group.clone(),
            no_default_groups: args.no_default_groups,
        };
        super::project::sync_project(false, false, &selection).await?;
    } else {
        ensure_venv(&root, python_spec.as_deref())?;
    }
    let venv_root = venv::venv_path(&root);

    let command: Vec<std::ffi::OsString> = if args.command.is_empty() {
        let main_py = root.join("src/main.py");
        if !main_py.is_file() {
            anyhow::bail!(
                "no command given and {} does not exist — usage: pyspace run <command> [args...]",
                main_py.display()
            );
        }
        vec![
            venv::python_path(&venv_root).into_os_string(),
            main_py.into_os_string(),
        ]
    } else {
        args.command.iter().map(std::ffi::OsString::from).collect()
    };

    exec_in_env(&venv_root, command)
}

fn existing_python_script(cwd: &std::path::Path, arg: &str) -> Option<std::path::PathBuf> {
    let path = std::path::PathBuf::from(arg);
    let path = if path.is_absolute() {
        path
    } else {
        cwd.join(path)
    };
    if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("py") {
        Some(path)
    } else {
        None
    }
}

fn script_command(
    venv_root: &std::path::Path,
    script: &std::path::Path,
    rest: &[String],
) -> Vec<std::ffi::OsString> {
    let mut command: Vec<std::ffi::OsString> = vec![
        venv::python_path(venv_root).into_os_string(),
        script.as_os_str().to_os_string(),
    ];
    command.extend(rest.iter().map(std::ffi::OsString::from));
    command
}

fn optional_project(
    cwd: &std::path::Path,
) -> Result<Option<(std::path::PathBuf, project::PyProject)>> {
    match project::find_project_root(cwd) {
        Ok(root) => Ok(Some((root.clone(), project::load(&root)?))),
        Err(_) => Ok(None),
    }
}

async fn run_ephemeral(
    args: &cli::RunArgs,
    cwd: &std::path::Path,
    script_path: Option<std::path::PathBuf>,
    script_meta: Option<ScriptMeta>,
) -> Result<()> {
    let project_ctx = optional_project(cwd)?;

    let (client, cache_root, interpreter, base_dir, mut requirements, requires_python) =
        if let Some(meta) = &script_meta {
            let script = script_path
                .as_ref()
                .ok_or_else(|| anyhow::anyhow!("internal error: script metadata without path"))?;
            let base_dir = script
                .parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_else(|| cwd.to_path_buf());
            let interpreter =
                ephemeral::select_script_interpreter(&base_dir, meta.requires_python.as_deref())?;
            let (client, cache_root) = match &project_ctx {
                Some((root, cfg)) => (
                    project_client(root, cfg)?.with_quiet(true),
                    cache_root_for(root, cfg),
                ),
                None => (
                    pypi::PyPiClient::new(None)?
                        .with_metadata_cache(cache::metadata_dir())
                        .with_quiet(true),
                    cache::root(),
                ),
            };
            let mut requirements = meta.dependencies.clone();
            requirements.extend(args.with.iter().cloned());
            (
                client,
                cache_root,
                interpreter,
                base_dir,
                requirements,
                meta.requires_python.clone(),
            )
        } else {
            match &project_ctx {
                Some((root, cfg)) => {
                    let interpreter = python::select_with(root, cfg.pyspace.python.as_deref())?;
                    let mut requirements =
                        cfg.selected_requirements(&args.group, args.no_default_groups, true)?;
                    requirements.extend(args.with.iter().cloned());
                    let client = project_client(root, cfg)?.with_quiet(true);
                    (
                        client,
                        cache_root_for(root, cfg),
                        interpreter,
                        root.clone(),
                        requirements,
                        cfg.project.requires_python.clone(),
                    )
                }
                None => {
                    let interpreter = python::select_with(cwd, None)?;
                    let client = pypi::PyPiClient::new(None)?
                        .with_metadata_cache(cache::metadata_dir())
                        .with_quiet(true);
                    (
                        client,
                        cache::root(),
                        interpreter,
                        cwd.to_path_buf(),
                        args.with.clone(),
                        None,
                    )
                }
            }
        };

    // Normalize bare paths/git URLs among --with (and script) requirements.
    // Project manifest dependencies are already PEP 508 and resolved against
    // `base_dir`, so only normalize the CLI/script-provided entries.
    if let Some(meta) = &script_meta {
        if !args.group.is_empty() || args.no_default_groups {
            anyhow::bail!(
                "`--group`/`--no-default-groups` cannot be combined with a PEP 723 script"
            );
        }
        let mut normalized = Vec::with_capacity(requirements.len());
        // Paths in script metadata are relative to the script directory.
        for dep in &meta.dependencies {
            normalized.push(ephemeral::normalize_requirement(
                dep,
                &base_dir,
                &base_dir,
                &cache_root,
            )?);
        }
        // CLI `--with` paths are relative to the caller's cwd, but the
        // stored relative reference must resolve against `base_dir`.
        for arg in &args.with {
            normalized.push(ephemeral::normalize_requirement(
                arg,
                cwd,
                &base_dir,
                &cache_root,
            )?);
        }
        requirements = normalized;
    } else if !args.with.is_empty() {
        let prefix = requirements.len() - args.with.len();
        let normalized = requirements[prefix..]
            .iter()
            .map(|arg| ephemeral::normalize_requirement(arg, cwd, &base_dir, &cache_root))
            .collect::<Result<Vec<_>>>()?;
        requirements.truncate(prefix);
        requirements.extend(normalized);
    }

    let venv_root = if script_meta.is_some() {
        ephemeral::ensure_ephemeral_env_for_script(
            &client,
            &interpreter,
            &cache_root,
            &base_dir,
            requires_python.as_deref(),
            &requirements,
        )
        .await?
    } else {
        ephemeral::ensure_ephemeral_env(
            &client,
            &interpreter,
            &cache_root,
            &base_dir,
            &requirements,
            requires_python.as_deref(),
        )
        .await?
    };

    let command: Vec<std::ffi::OsString> = if let Some(script) = &script_path {
        script_command(&venv_root, script, &args.command[1..])
    } else if args.command.is_empty() {
        let main_py = project_ctx
            .as_ref()
            .map(|(root, _)| root.join("src/main.py"));
        let Some(main_py) = main_py else {
            anyhow::bail!(
                "no command given and no project found — usage: pyspace run --with <package> <command> [args...]"
            );
        };
        if !main_py.is_file() {
            anyhow::bail!(
                "no command given and {} does not exist — usage: pyspace run <command> [args...]",
                main_py.display()
            );
        }
        vec![
            venv::python_path(&venv_root).into_os_string(),
            main_py.into_os_string(),
        ]
    } else if let Some(script) = existing_python_script(cwd, &args.command[0]) {
        script_command(&venv_root, &script, &args.command[1..])
    } else {
        args.command.iter().map(std::ffi::OsString::from).collect()
    };

    exec_in_env(&venv_root, command)
}

fn exec_in_env(venv_root: &std::path::Path, command: Vec<std::ffi::OsString>) -> Result<()> {
    if command.is_empty() {
        anyhow::bail!("no command given");
    }
    let new_path = venv_path_env(venv_root)?;
    let status = std::process::Command::new(&command[0])
        .args(&command[1..])
        .env("PATH", new_path)
        .env("VIRTUAL_ENV", venv_root)
        .env("PYTHONNOUSERSITE", "1")
        .status()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                anyhow::anyhow!(
                    "command `{}` not found on PATH or in .venv/bin",
                    command[0].to_string_lossy()
                )
            } else {
                anyhow::anyhow!("failed to run `{}`: {e}", command[0].to_string_lossy())
            }
        })?;
    std::process::exit(status.code().unwrap_or(1));
}

pub(crate) async fn tool(args: &cli::ToolArgs) -> Result<()> {
    match &args.action {
        cli::ToolAction::Run(run_args) => tool_run(run_args).await,
    }
}

async fn tool_run(args: &cli::ToolRunArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let project_ctx = optional_project(&cwd)?;
    let (client, cache_root, interpreter, base_dir) = match &project_ctx {
        Some((root, cfg)) => (
            project_client(root, cfg)?.with_quiet(true),
            cache_root_for(root, cfg),
            python::select_with(root, cfg.pyspace.python.as_deref())?,
            root.clone(),
        ),
        None => (
            pypi::PyPiClient::new(None)?
                .with_metadata_cache(cache::metadata_dir())
                .with_quiet(true),
            cache::root(),
            python::select_with(&cwd, None)?,
            cwd.clone(),
        ),
    };
    let requirement =
        ephemeral::normalize_requirement(&args.package, &cwd, &base_dir, &cache_root)?;
    let requirements = [requirement.clone()];
    let venv_root = ephemeral::ensure_ephemeral_env(
        &client,
        &interpreter,
        &cache_root,
        &base_dir,
        &requirements,
        None,
    )
    .await?;
    let exe = ephemeral::find_tool_executable(&venv::bin_dir(&venv_root), &requirement)?;
    let mut command: Vec<std::ffi::OsString> = vec![exe.into_os_string()];
    command.extend(args.args.iter().map(std::ffi::OsString::from));
    exec_in_env(&venv_root, command)
}

/// Print eval-able shell commands that activate `.venv` in the current
/// shell (syntax follows `$SHELL`; fish gets `set -gx`).
pub(crate) fn activate() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    ensure_venv(&root, p.pyspace.python.as_deref())?;
    let venv_root = venv::venv_path(&root);
    let venv_bin = venv::bin_dir(&venv_root);

    let shell = std::env::var("SHELL").unwrap_or_default();
    if shell.contains("fish") {
        println!(
            "set -gx VIRTUAL_ENV {}",
            fish_quote(&venv_root.display().to_string())
        );
        println!(
            "set -gx PATH {} $PATH",
            fish_quote(&venv_bin.display().to_string())
        );
        println!("set -gx PYTHONNOUSERSITE 1");
    } else {
        println!(
            "export VIRTUAL_ENV={}",
            posix_quote(&venv_root.display().to_string())
        );
        println!(
            "export PATH={}:\"$PATH\"",
            posix_quote(&venv_bin.display().to_string())
        );
        println!("export PYTHONNOUSERSITE=1");
    }
    println!("# usage: eval \"$(pyspace activate)\"");
    Ok(())
}

/// Single-quote a value for POSIX shells. `'` is written as `'\\''`, which
/// closes the quote, emits an escaped quote and reopens it. Nothing inside
/// single quotes is expanded, so `$()`, backticks and `$VAR` in a project
/// path cannot execute when the output is eval'd.
fn posix_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Single-quote a value for fish. Fish allows `\\'` and `\\\\` escapes
/// inside single quotes.
fn fish_quote(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// Spawn an interactive shell with the project environment applied.
pub(crate) fn shell() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    ensure_venv(&root, p.pyspace.python.as_deref())?;
    let venv_root = venv::venv_path(&root);

    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_string());
    let status = std::process::Command::new(&shell)
        .env("PATH", venv_path_env(&venv_root)?)
        .env("VIRTUAL_ENV", &venv_root)
        .env("PYTHONNOUSERSITE", "1")
        .status()
        .map_err(|e| anyhow::anyhow!("failed to spawn `{shell}`: {e}"))?;
    std::process::exit(status.code().unwrap_or(1));
}

/// Show the interpreter `select_with` would pick, the precedence reason,
/// and whether `.venv` is in sync with it.
pub(crate) fn which() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    let (interp, reason) = python::explain(&root, p.pyspace.python.as_deref())?;

    println!(
        "python: {} ({}, {})",
        interp.path.display(),
        interp.version,
        interp.implementation
    );
    println!("reason: {reason}");

    let venv_python = venv::python_path(&venv::venv_path(&root));
    if venv::exists(&root) {
        match python::describe(&venv_python) {
            Ok(v) if v.version == interp.version && v.implementation == interp.implementation => {
                println!("venv: {} ({}) — in sync", venv_python.display(), v.version);
            }
            Ok(v) => {
                println!(
                    "venv: {} ({}) — MISMATCH, will be recreated on next sync/run",
                    venv_python.display(),
                    v.version
                );
            }
            Err(_) => println!("venv: {} — unreadable", venv_python.display()),
        }
    } else {
        println!("venv: none yet — created on next sync/run/venv");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{fish_quote, posix_quote};

    #[test]
    fn posix_quote_prevents_expansion() {
        assert_eq!(posix_quote("/plain/path"), "'/plain/path'");
        assert_eq!(posix_quote("/it's"), "'/it'\\''s'");
        assert_eq!(
            posix_quote("/tmp/$(touch /tmp/pwned)"),
            "'/tmp/$(touch /tmp/pwned)'"
        );
        assert_eq!(posix_quote("/tmp/`id`"), "'/tmp/`id`'");
    }

    #[test]
    fn fish_quote_handles_quotes_and_backslashes() {
        assert_eq!(fish_quote("/plain/path"), "'/plain/path'");
        assert_eq!(fish_quote("/it's"), "'/it\\'s'");
        assert_eq!(fish_quote("/back\\slash"), "'/back\\\\slash'");
    }
}
