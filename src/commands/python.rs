//! Interpreter-management commands: `python` (list/install/use/uninstall).

use anyhow::Result;

use crate::cli;
use crate::{project, python, ui, venv};

pub(crate) async fn python_cmd(args: &cli::PythonArgs) -> Result<()> {
    match &args.action {
        Some(cli::PythonAction::Install { version }) => {
            let spec = python::install::parse_spec(version).ok_or_else(|| {
                anyhow::anyhow!("invalid version spec `{version}` — use e.g. `3.12`")
            })?;
            let i = python::install::install(spec).await?;
            println!(
                "installed {} {} ({})",
                i.implementation,
                i.version,
                i.path.display()
            );
            Ok(())
        }
        Some(cli::PythonAction::Use { version }) => {
            let spec = python::install::parse_spec(version).ok_or_else(|| {
                anyhow::anyhow!("invalid version spec `{version}` — use e.g. `3.12`")
            })?;
            let matches_spec = |i: &python::Interpreter| match spec {
                python::install::Spec::Major(a) => i.version.major == a,
                python::install::Spec::Minor(a, b) => i.version.major == a && i.version.minor == b,
                python::install::Spec::Patch(a, b, c) => {
                    i.version.major == a && i.version.minor == b && i.version.patch == c
                }
            };
            let found = python::discover()
                .into_iter()
                .filter(matches_spec)
                .max_by_key(|i| i.version.clone());
            let Some(i) = found else {
                return Err(anyhow::anyhow!(
                    "no interpreter matching `{version}` found — try `pyspace python install {version}`"
                ));
            };
            let cwd = std::env::current_dir()?;
            let root = project::find_project_root(&cwd).unwrap_or(cwd);
            let pin = format!("{}.{}", i.version.major, i.version.minor);
            std::fs::write(root.join(".python-version"), format!("{pin}\n"))?;
            println!(
                "pinned {} to {} ({})",
                root.display(),
                pin,
                i.path.display()
            );
            // Warn when the existing .venv was built by a different
            // interpreter — the next sync/run/add recreates it.
            let venv_python = venv::python_path(&venv::venv_path(&root));
            if venv::exists(&root)
                && let Ok(prev) = python::describe(&venv_python)
                && (prev.version != i.version || prev.implementation != i.implementation)
            {
                println!(
                    "note: existing .venv uses {} — it will be recreated on the next sync/run",
                    prev.version
                );
            }
            Ok(())
        }
        Some(cli::PythonAction::Uninstall { version }) => {
            let spec = python::install::parse_spec(version).ok_or_else(|| {
                anyhow::anyhow!("invalid version spec `{version}` — use e.g. `3.12`")
            })?;
            // Resolve the current project's venv interpreter before
            // removal — venv pythons are symlinks into the install.
            let cwd = std::env::current_dir()?;
            let venv_target = project::find_project_root(&cwd).ok().and_then(|root| {
                std::fs::canonicalize(venv::python_path(&venv::venv_path(&root))).ok()
            });
            let removed = python::install::uninstall(spec)?;
            if removed.is_empty() {
                return Err(anyhow::anyhow!(
                    "no managed interpreter matching `{version}` — only pyspace-installed pythons can be uninstalled"
                ));
            }
            for dir in &removed {
                println!("[{}] removed {}", ui::ok("-"), dir.display());
                if let Some(t) = &venv_target
                    && removed.iter().any(|d| t.starts_with(d))
                {
                    println!(
                        "note: the project .venv uses this interpreter and will break — recreate it with `pyspace venv --clear`"
                    );
                }
            }
            Ok(())
        }
        None => {
            let interpreters = python::discover();
            if interpreters.is_empty() {
                println!("No Python interpreters found.");
            }
            for i in &interpreters {
                println!("{}  {}  {}", i.version, i.implementation, i.path.display());
            }
            let cwd = std::env::current_dir()?;
            let spec = project::load(&cwd).ok().and_then(|p| p.pyspace.python);
            match python::select_with(&cwd, spec.as_deref()) {
                Ok(sel) => println!("selected: {} ({})", sel.path.display(), sel.version),
                Err(e) => println!("selected: none ({e})"),
            }
            Ok(())
        }
    }
}
