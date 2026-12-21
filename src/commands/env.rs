//! Environment commands: `venv`, `run`, `activate`, `shell`, `which`.

use anyhow::Result;

use super::{ensure_venv, gitignore_extras, locked_package_names, venv_path_env};
use crate::cli;
use crate::{gitignore, project, python, venv};

pub(crate) fn venv_cmd(args: &cli::VenvArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    if venv::exists(&root)
        && !args.clear
        && let Ok(prev) = python::describe(&venv::venv_path(&root).join("bin/python"))
    {
        println!(
            "Existing venv uses {} ({})",
            prev.path.display(),
            prev.version
        );
    }
    // Resolve the interpreter before clearing so an invalid --python spec
    // doesn't destroy a working venv.
    let interpreter = python::select_with(&root, args.python.as_deref())?;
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

pub(crate) fn run(args: &cli::RunArgs) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let python_spec = project::load(&cwd)?.pyspace.python.clone();
    ensure_venv(&root, python_spec.as_deref())?;
    let venv_root = venv::venv_path(&root);

    // No command → run the project's entry point, src/main.py.
    let command: Vec<std::ffi::OsString> = if args.command.is_empty() {
        let main_py = root.join("src/main.py");
        if !main_py.is_file() {
            anyhow::bail!(
                "no command given and {} does not exist — usage: pyspace run <command> [args...]",
                main_py.display()
            );
        }
        vec![
            venv_root.join("bin/python").into_os_string(),
            main_py.into_os_string(),
        ]
    } else {
        args.command.iter().map(std::ffi::OsString::from).collect()
    };

    let new_path = venv_path_env(&venv_root)?;

    let status = std::process::Command::new(&command[0])
        .args(&command[1..])
        .env("PATH", new_path)
        .env("VIRTUAL_ENV", &venv_root)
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

/// Print eval-able shell commands that activate `.venv` in the current
/// shell (syntax follows `$SHELL`; fish gets `set -gx`).
pub(crate) fn activate() -> Result<()> {
    let cwd = std::env::current_dir()?;
    let root = project::find_project_root(&cwd)?;
    let p = project::load(&cwd)?;
    ensure_venv(&root, p.pyspace.python.as_deref())?;
    let venv_root = venv::venv_path(&root);
    let venv_bin = venv_root.join("bin");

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

    let venv_python = venv::venv_path(&root).join("bin/python");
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
