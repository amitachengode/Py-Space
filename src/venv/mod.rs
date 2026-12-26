use std::path::{Path, PathBuf};
use std::process::Command;

use thiserror::Error;

use crate::python::{Interpreter, Version};

#[derive(Debug, Error)]
pub enum VenvError {
    #[error("virtualenv already exists at {0} (use --clear to recreate)")]
    AlreadyExists(PathBuf),
    #[error("failed to run `{cmd}`: {source}")]
    Spawn { cmd: String, source: std::io::Error },
    #[error("`{cmd}` exited with {status}: {stderr}")]
    Command {
        cmd: String,
        status: String,
        stderr: String,
    },
    #[error("venv created but {0} is missing — creation likely failed")]
    MissingInterpreter(PathBuf),
    #[error("failed to remove venv state: {0}")]
    State(#[from] std::io::Error),
}

#[derive(Debug)]
pub struct Venv {
    pub path: PathBuf,
    pub python: PathBuf,
    pub interpreter_version: Version,
}

pub fn venv_path(project_root: &Path) -> PathBuf {
    project_root.join(".venv")
}

/// Scripts/interpreter directory inside a venv (`Scripts` on Windows,
/// `bin` elsewhere).
pub fn bin_dir(venv_root: &Path) -> PathBuf {
    if cfg!(windows) {
        venv_root.join("Scripts")
    } else {
        venv_root.join("bin")
    }
}

/// Path to the venv's Python executable on the host platform.
pub fn python_path(venv_root: &Path) -> PathBuf {
    let name = if cfg!(windows) {
        "python.exe"
    } else {
        "python"
    };
    bin_dir(venv_root).join(name)
}

/// Legacy `.pyspace/` state dir — no longer written, removed on sight.
fn state_dir(project_root: &Path) -> PathBuf {
    project_root.join(".pyspace")
}

pub fn exists(project_root: &Path) -> bool {
    venv_path(project_root).join("pyvenv.cfg").is_file()
}

/// Remove legacy `.pyspace/` state if present.
pub fn remove_state(project_root: &Path) -> Result<(), VenvError> {
    let state = state_dir(project_root);
    if state.exists() {
        std::fs::remove_dir_all(&state)?;
    }
    Ok(())
}

/// Create `.venv` in `project_root` using `interpreter`.
/// Fails with [`VenvError::AlreadyExists`] if a venv is present.
pub fn create(project_root: &Path, interpreter: &Interpreter) -> Result<Venv, VenvError> {
    let venv = venv_path(project_root);
    if exists(project_root) {
        return Err(VenvError::AlreadyExists(venv));
    }

    let output = Command::new(&interpreter.path)
        .args(["-m", "venv", "--without-pip"])
        .arg(&venv)
        .output()
        .map_err(|e| VenvError::Spawn {
            cmd: format!("{} -m venv", interpreter.path.display()),
            source: e,
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let _ = std::fs::remove_dir_all(&venv);
        return Err(VenvError::Command {
            cmd: format!("{} -m venv", interpreter.path.display()),
            status: output.status.to_string(),
            stderr,
        });
    }

    let python = python_path(&venv);
    if !python.exists() {
        let _ = std::fs::remove_dir_all(&venv);
        return Err(VenvError::MissingInterpreter(python));
    }

    // Remove legacy `.pyspace/` state left by older versions.
    remove_state(project_root)?;

    Ok(Venv {
        path: venv,
        python,
        interpreter_version: interpreter.version.clone(),
    })
}

/// Remove `.venv` and any `.pyspace` state. Caller is responsible for consent.
pub fn clear(project_root: &Path) -> Result<(), VenvError> {
    let venv = venv_path(project_root);
    if venv.exists() {
        std::fs::remove_dir_all(&venv)?;
    }
    remove_state(project_root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::python;

    #[test]
    fn paths_are_under_project_root() {
        let root = Path::new("/proj");
        assert_eq!(venv_path(root), PathBuf::from("/proj/.venv"));
        assert_eq!(state_dir(root), PathBuf::from("/proj/.pyspace"));
    }

    #[test]
    fn host_layout_helpers_match_platform() {
        let root = Path::new("/proj/.venv");
        if cfg!(windows) {
            assert_eq!(bin_dir(root), root.join("Scripts"));
            assert_eq!(python_path(root), root.join("Scripts/python.exe"));
        } else {
            assert_eq!(bin_dir(root), root.join("bin"));
            assert_eq!(python_path(root), root.join("bin/python"));
        }
    }

    #[test]
    fn exists_false_for_empty_dir() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!exists(dir.path()));
    }

    #[test]
    fn clear_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        clear(dir.path()).unwrap();
        clear(dir.path()).unwrap();
    }

    /// Live test: creates a real venv. Run manually:
    /// `cargo test venv_create_live -- --ignored`
    #[test]
    #[ignore]
    fn venv_create_live() {
        let dir = tempfile::tempdir().unwrap();
        let interp = python::select(dir.path()).expect("no interpreter");
        let venv = create(dir.path(), &interp).unwrap();
        assert!(venv.python.exists());
        // Second create must fail
        assert!(matches!(
            create(dir.path(), &interp),
            Err(VenvError::AlreadyExists(_))
        ));
        // Venv python works
        let out = Command::new(&venv.python)
            .args(["-c", "import sys; print(sys.prefix)"])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stdout).contains(".venv"));
    }
}
