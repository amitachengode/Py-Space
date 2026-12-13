use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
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
    #[error("failed to write venv state: {0}")]
    State(#[from] std::io::Error),
    #[error("failed to serialize venv state: {0}")]
    Serialize(#[from] serde_json::Error),
}

#[derive(Debug)]
pub struct Venv {
    pub path: PathBuf,
    pub python: PathBuf,
    pub interpreter_version: Version,
}

/// `.venv/pyvenv.cfg` records the base interpreter; we additionally keep
/// `.pyspace/venv.json` so pyspace can report which interpreter built the
/// env without parsing cfg.
#[derive(Debug, Serialize, Deserialize)]
struct VenvState {
    interpreter: PathBuf,
    major: u32,
    minor: u32,
    patch: u32,
    implementation: String,
}

pub fn venv_path(project_root: &Path) -> PathBuf {
    project_root.join(".venv")
}

pub fn state_path(project_root: &Path) -> PathBuf {
    project_root.join(".pyspace/venv.json")
}

pub fn exists(project_root: &Path) -> bool {
    venv_path(project_root).join("pyvenv.cfg").is_file()
}

/// Read the recorded interpreter for an existing venv.
pub fn recorded_interpreter(project_root: &Path) -> Option<Interpreter> {
    let text = std::fs::read_to_string(state_path(project_root)).ok()?;
    let state: VenvState = serde_json::from_str(&text).ok()?;
    Some(Interpreter {
        path: state.interpreter,
        version: Version {
            major: state.major,
            minor: state.minor,
            patch: state.patch,
        },
        implementation: state.implementation,
    })
}

/// Create `.venv` in `project_root` using `interpreter`.
/// Fails with [`VenvError::AlreadyExists`] if a venv is present.
pub fn create(project_root: &Path, interpreter: &Interpreter) -> Result<Venv, VenvError> {
    let venv = venv_path(project_root);
    if exists(project_root) {
        return Err(VenvError::AlreadyExists(venv));
    }

    let status = Command::new(&interpreter.path)
        .args(["-m", "venv", "--without-pip"])
        .arg(&venv)
        .status()
        .map_err(|e| VenvError::Spawn {
            cmd: format!("{} -m venv", interpreter.path.display()),
            source: e,
        })?;
    if !status.success() {
        return Err(VenvError::Command {
            cmd: format!("{} -m venv", interpreter.path.display()),
            status: status.to_string(),
            stderr: String::new(),
        });
    }

    let python = venv.join("bin/python");
    if !python.exists() {
        return Err(VenvError::MissingInterpreter(python));
    }

    let state = VenvState {
        interpreter: interpreter.path.clone(),
        major: interpreter.version.major,
        minor: interpreter.version.minor,
        patch: interpreter.version.patch,
        implementation: interpreter.implementation.clone(),
    };
    let state_file = state_path(project_root);
    if let Some(parent) = state_file.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&state_file, serde_json::to_string_pretty(&state)?)?;

    Ok(Venv {
        path: venv,
        python,
        interpreter_version: interpreter.version.clone(),
    })
}

/// Remove `.venv` and pyspace state. Caller is responsible for consent.
pub fn clear(project_root: &Path) -> Result<(), VenvError> {
    let venv = venv_path(project_root);
    if venv.exists() {
        std::fs::remove_dir_all(&venv)?;
    }
    let state = state_path(project_root);
    if state.exists() {
        std::fs::remove_file(state)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::python;

    #[test]
    fn paths_are_under_project_root() {
        let root = Path::new("/proj");
        assert_eq!(venv_path(root), PathBuf::from("/proj/.venv"));
        assert_eq!(state_path(root), PathBuf::from("/proj/.pyspace/venv.json"));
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
