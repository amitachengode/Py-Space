use std::path::{Path, PathBuf};

use serde::Deserialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("no pyproject.toml found in {0} or any parent directory")]
    NotFound(PathBuf),
    #[error("failed to read {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("failed to parse {path}: {source}")]
    Parse {
        path: PathBuf,
        source: toml::de::Error,
    },
    #[error("pyproject.toml is missing the [project] table")]
    MissingProjectTable,
    #[error("project name is missing or empty")]
    MissingName,
}

/// pyspace-specific settings under `[tool.pyspace]`.
#[derive(Debug, Default, Deserialize)]
pub struct PySpaceConfig {
    /// Preferred Python version or interpreter hint (e.g. "3.12").
    pub python: Option<String>,
    /// Development dependencies, kept separate from `[project.dependencies]`
    /// until PEP 735 dependency-groups support is added.
    #[serde(default, rename = "dev-dependencies")]
    pub dev_dependencies: Vec<String>,
}

/// The `[project]` table of a PEP 621 pyproject.toml.
#[derive(Debug, Deserialize)]
pub struct Project {
    pub name: String,
    pub version: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default, rename = "optional-dependencies")]
    pub optional_dependencies: std::collections::BTreeMap<String, Vec<String>>,
}

/// A parsed pyproject.toml.
#[derive(Debug)]
pub struct PyProject {
    pub root: PathBuf,
    pub manifest_path: PathBuf,
    pub project: Project,
    pub pyspace: PySpaceConfig,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    project: Option<Project>,
    tool: Option<Tool>,
}

#[derive(Debug, Deserialize)]
struct Tool {
    pyspace: Option<PySpaceConfig>,
}

/// Walk up from `start` looking for the nearest `pyproject.toml`.
pub fn find_project_root(start: &Path) -> Result<PathBuf, ProjectError> {
    for dir in start.ancestors() {
        if dir.join("pyproject.toml").is_file() {
            return Ok(dir.to_path_buf());
        }
    }
    Err(ProjectError::NotFound(start.to_path_buf()))
}

/// Find and parse the nearest project manifest from `start`.
pub fn load(start: &Path) -> Result<PyProject, ProjectError> {
    let root = find_project_root(start)?;
    parse(&root)
}

/// Parse the pyproject.toml in `root`.
pub fn parse(root: &Path) -> Result<PyProject, ProjectError> {
    let manifest_path = root.join("pyproject.toml");
    let text = std::fs::read_to_string(&manifest_path).map_err(|e| ProjectError::Io {
        path: manifest_path.clone(),
        source: e,
    })?;
    let manifest: Manifest = toml::from_str(&text).map_err(|e| ProjectError::Parse {
        path: manifest_path.clone(),
        source: e,
    })?;

    let project = manifest.project.ok_or(ProjectError::MissingProjectTable)?;
    if project.name.trim().is_empty() {
        return Err(ProjectError::MissingName);
    }
    let pyspace = manifest.tool.and_then(|t| t.pyspace).unwrap_or_default();

    Ok(PyProject {
        root: root.to_path_buf(),
        manifest_path,
        project,
        pyspace,
    })
}

/// Scaffold a minimal pyproject.toml and `.python-version` in `dir`.
/// Errors if pyproject.toml already exists.
pub fn init(dir: &Path, name: &str) -> Result<PathBuf, ProjectError> {
    let manifest_path = dir.join("pyproject.toml");
    if manifest_path.exists() {
        return Err(ProjectError::Io {
            path: manifest_path,
            source: std::io::Error::new(
                std::io::ErrorKind::AlreadyExists,
                "pyproject.toml already exists",
            ),
        });
    }

    let contents = format!(
        "[project]\nname = \"{name}\"\nversion = \"0.1.0\"\ndescription = \"\"\nrequires-python = \">=3.9\"\ndependencies = []\n"
    );
    std::fs::write(&manifest_path, contents).map_err(|e| ProjectError::Io {
        path: manifest_path.clone(),
        source: e,
    })?;

    let python_version = dir.join(".python-version");
    if !python_version.exists() {
        let _ = std::fs::write(&python_version, "3.12\n");
    }

    Ok(manifest_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_minimal_manifest() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            r#"
[project]
name = "demo"
version = "1.2.3"
dependencies = ["requests>=2.0", "rich"]

[project.optional-dependencies]
dev = ["pytest"]

[tool.pyspace]
python = "3.12"
dev-dependencies = ["ruff"]
"#,
        )
        .unwrap();

        let project = parse(dir.path()).unwrap();
        assert_eq!(project.project.name, "demo");
        assert_eq!(project.project.version.as_deref(), Some("1.2.3"));
        assert_eq!(project.project.dependencies.len(), 2);
        assert_eq!(project.project.optional_dependencies["dev"], ["pytest"]);
        assert_eq!(project.pyspace.python.as_deref(), Some("3.12"));
        assert_eq!(project.pyspace.dev_dependencies, ["ruff"]);
    }

    #[test]
    fn finds_root_from_nested_dir() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a/b/c");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            "[project]\nname = \"x\"\n",
        )
        .unwrap();

        let found = find_project_root(&nested).unwrap();
        assert_eq!(found, dir.path());
    }

    #[test]
    fn errors_when_no_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let err = find_project_root(dir.path()).unwrap_err();
        assert!(matches!(err, ProjectError::NotFound(_)));
    }

    #[test]
    fn errors_on_missing_project_table() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("pyproject.toml"), "[tool.black]\n").unwrap();
        let err = parse(dir.path()).unwrap_err();
        assert!(matches!(err, ProjectError::MissingProjectTable));
    }

    #[test]
    fn init_creates_manifest_and_python_version() {
        let dir = tempfile::tempdir().unwrap();
        let path = init(dir.path(), "newproj").unwrap();
        assert!(path.exists());
        assert!(dir.path().join(".python-version").exists());

        let project = parse(dir.path()).unwrap();
        assert_eq!(project.project.name, "newproj");
    }

    #[test]
    fn errors_on_malformed_toml() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            "[project\nname = = = bad",
        )
        .unwrap();
        let err = parse(dir.path()).unwrap_err();
        assert!(matches!(err, ProjectError::Parse { .. }));
    }

    #[test]
    fn errors_on_empty_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            "[project]\nname = \"   \"\n",
        )
        .unwrap();
        let err = parse(dir.path()).unwrap_err();
        assert!(matches!(err, ProjectError::MissingName));
    }

    #[test]
    fn init_uses_custom_name() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path(), "my-proj").unwrap();
        let project = parse(dir.path()).unwrap();
        assert_eq!(project.project.name, "my-proj");
    }

    #[test]
    fn init_preserves_existing_python_version() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".python-version"), "3.11\n").unwrap();
        init(dir.path(), "proj").unwrap();
        let contents = std::fs::read_to_string(dir.path().join(".python-version")).unwrap();
        assert_eq!(contents, "3.11\n");
    }

    #[test]
    fn init_refuses_to_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path(), "a").unwrap();
        let err = init(dir.path(), "b").unwrap_err();
        assert!(matches!(err, ProjectError::Io { .. }));
    }
}
