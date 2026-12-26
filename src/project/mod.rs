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
    #[error("manifest edit failed: {0}")]
    Edit(String),
    #[error("unknown dependency group `{0}` (available groups: {1})")]
    UnknownDependencyGroup(String, String),
    #[error("dependency group cycle detected: {0}")]
    DependencyGroupCycle(String),
}

/// `[tool.pyspace.gitignore]` config (new schema) or legacy array.
#[derive(Debug, Clone, Deserialize)]
pub struct GitignoreConfig {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub create_if_missing: bool,
    #[serde(default = "default_true")]
    pub auto_update: bool,
    /// Package names to suppress (normalized on load).
    #[serde(default)]
    pub ignore_packages: Vec<String>,
    /// Custom package -> patterns overrides/additions.
    #[serde(default)]
    pub custom: std::collections::BTreeMap<String, Vec<String>>,
    /// Legacy inline patterns (`gitignore = ["foo"]` inside table form not used;
    /// kept for forward compat).
    #[serde(default)]
    pub patterns: Vec<String>,
}

fn default_true() -> bool {
    true
}

impl Default for GitignoreConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            create_if_missing: true,
            auto_update: true,
            ignore_packages: Vec::new(),
            custom: std::collections::BTreeMap::new(),
            patterns: Vec::new(),
        }
    }
}

/// Accept either legacy array form:
///   [tool.pyspace]
///   gitignore = ["secrets.toml"]
/// or table form:
///   [tool.pyspace.gitignore]
///   enabled = true
///   [tool.pyspace.gitignore.custom]
///   pkg = ["pat"]
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum GitignoreSetting {
    LegacyList(Vec<String>),
    Table(GitignoreConfig),
}

impl Default for GitignoreSetting {
    fn default() -> Self {
        Self::LegacyList(Vec::new())
    }
}

impl GitignoreSetting {
    pub fn config(&self) -> GitignoreConfig {
        match self {
            Self::LegacyList(patterns) => GitignoreConfig {
                patterns: patterns.clone(),
                ..GitignoreConfig::default()
            },
            Self::Table(cfg) => {
                let mut cfg = cfg.clone();
                cfg.ignore_packages = cfg
                    .ignore_packages
                    .iter()
                    .map(|s| crate::gitignore_registry::normalize_package_name(s))
                    .collect();
                cfg.custom = cfg
                    .custom
                    .iter()
                    .map(|(k, v)| {
                        (
                            crate::gitignore_registry::normalize_package_name(k),
                            v.clone(),
                        )
                    })
                    .collect();
                cfg
            }
        }
    }

    pub fn legacy_patterns(&self) -> Vec<String> {
        match self {
            Self::LegacyList(v) => v.clone(),
            Self::Table(cfg) => cfg.patterns.clone(),
        }
    }
}

/// pyspace-specific settings under `[tool.pyspace]`.
#[derive(Debug, Default, Deserialize)]
pub struct PySpaceConfig {
    /// Preferred Python version or interpreter hint (e.g. "3.12").
    pub python: Option<String>,
    /// Legacy development dependencies; combined with the PEP 735 `dev`
    /// dependency group when selecting or locking the default group.
    #[serde(default, rename = "dev-dependencies")]
    pub dev_dependencies: Vec<String>,
    /// `.gitignore` settings (legacy array or `[tool.pyspace.gitignore]` table).
    #[serde(default)]
    pub gitignore: GitignoreSetting,
    /// Package index URL (PEP 503 simple index). `PYPI_INDEX_URL` env var
    /// takes precedence over this.
    #[serde(default, rename = "index-url")]
    pub index_url: Option<String>,
    /// Cache directory for this project. Relative paths resolve against the
    /// project root; `PYSPACE_CACHE_DIR` env var and the global default
    /// apply when unset.
    #[serde(default, rename = "cache-dir")]
    pub cache_dir: Option<String>,
}

/// The `[project]` table of a PEP 621 pyproject.toml.
#[derive(Debug, Deserialize)]
pub struct Project {
    pub name: String,
    pub version: Option<String>,
    #[serde(default, rename = "requires-python")]
    pub requires_python: Option<String>,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default, rename = "optional-dependencies")]
    pub optional_dependencies: std::collections::BTreeMap<String, Vec<String>>,
}

/// One entry in a PEP 735 `[dependency-groups]` array: either a
/// requirement string or `{ include-group = "name" }`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum DependencyGroupEntry {
    Requirement(String),
    Include {
        #[serde(rename = "include-group")]
        include_group: String,
    },
}

/// A parsed pyproject.toml.
#[derive(Debug)]
pub struct PyProject {
    pub root: PathBuf,
    pub manifest_path: PathBuf,
    pub project: Project,
    pub pyspace: PySpaceConfig,
    /// PEP 735 `[dependency-groups]` (top-level table).
    pub dependency_groups: std::collections::BTreeMap<String, Vec<DependencyGroupEntry>>,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    project: Option<Project>,
    tool: Option<Tool>,
    #[serde(default, rename = "dependency-groups")]
    dependency_groups: std::collections::BTreeMap<String, Vec<DependencyGroupEntry>>,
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
        dependency_groups: manifest.dependency_groups,
    })
}

impl PyProject {
    /// Names of all declared dependency groups, sorted. Includes the
    /// legacy `dev` group when `[tool.pyspace] dev-dependencies` is set.
    pub fn dependency_group_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.dependency_groups.keys().cloned().collect();
        if !self.pyspace.dev_dependencies.is_empty() && !names.iter().any(|n| n == "dev") {
            names.push("dev".to_string());
            names.sort();
        }
        names
    }

    /// Expand one dependency group, recursively resolving `include-group`
    /// entries and rejecting unknown groups or cycles. Requirements are
    /// returned in declaration order with duplicates removed.
    pub fn expand_group(&self, name: &str) -> Result<Vec<String>, ProjectError> {
        let mut out = Vec::new();
        let mut stack = Vec::new();
        self.expand_group_inner(name, &mut stack, &mut out)?;
        Ok(out)
    }

    fn expand_group_inner(
        &self,
        name: &str,
        stack: &mut Vec<String>,
        out: &mut Vec<String>,
    ) -> Result<(), ProjectError> {
        if let Some(pos) = stack.iter().position(|n| n == name) {
            let mut chain: Vec<String> = stack[pos..].to_vec();
            chain.push(name.to_string());
            return Err(ProjectError::DependencyGroupCycle(chain.join(" -> ")));
        }
        let Some(entries) = self.dependency_groups.get(name) else {
            return Err(ProjectError::UnknownDependencyGroup(
                name.to_string(),
                self.dependency_group_names().join(", "),
            ));
        };
        stack.push(name.to_string());
        for entry in entries {
            match entry {
                DependencyGroupEntry::Requirement(req) => {
                    if !out.contains(req) {
                        out.push(req.clone());
                    }
                }
                DependencyGroupEntry::Include { include_group } => {
                    self.expand_group_inner(include_group, stack, out)?;
                }
            }
        }
        stack.pop();
        Ok(())
    }

    /// Requirements for one selectable group. The virtual `dev` group
    /// combines legacy `[tool.pyspace] dev-dependencies` with the PEP 735
    /// `[dependency-groups].dev` entry (if present) for backwards
    /// compatibility.
    pub fn group_requirements(&self, name: &str) -> Result<Vec<String>, ProjectError> {
        if name != "dev" {
            return self.expand_group(name);
        }
        let has_pep_dev = self.dependency_groups.contains_key("dev");
        if self.pyspace.dev_dependencies.is_empty() && !has_pep_dev {
            return Err(ProjectError::UnknownDependencyGroup(
                name.to_string(),
                self.dependency_group_names().join(", "),
            ));
        }
        let mut out = Vec::new();
        for req in &self.pyspace.dev_dependencies {
            if !out.contains(req) {
                out.push(req.clone());
            }
        }
        if has_pep_dev {
            for req in self.expand_group("dev")? {
                if !out.contains(&req) {
                    out.push(req);
                }
            }
        }
        Ok(out)
    }

    /// Every requirement that can be resolved for this project: regular
    /// dependencies, legacy `[tool.pyspace] dev-dependencies`, and every
    /// PEP 735 dependency group (expanded, with includes resolved). Used by
    /// `lock` so the lockfile can serve any group selection later.
    pub fn all_requirements(&self) -> Result<Vec<String>, ProjectError> {
        let mut out = Vec::new();
        let mut push = |req: &String| {
            if !out.contains(req) {
                out.push(req.clone());
            }
        };
        for req in &self.project.dependencies {
            push(req);
        }
        for req in &self.pyspace.dev_dependencies {
            push(req);
        }
        for name in self.dependency_groups.keys() {
            for req in self.expand_group(name)? {
                push(&req);
            }
        }
        Ok(out)
    }

    /// Requirements selected by `--group` / `--no-default-groups` for
    /// commands that install or run project dependencies. The default group
    /// is `dev` (PEP 735 `[dependency-groups].dev` plus legacy
    /// `[tool.pyspace] dev-dependencies`); `--no-default-groups` suppresses
    /// both. When `include_project` is false only group requirements are
    /// returned.
    pub fn selected_requirements(
        &self,
        groups: &[String],
        no_default_groups: bool,
        include_project: bool,
    ) -> Result<Vec<String>, ProjectError> {
        let mut out = Vec::new();
        let mut push = |req: &String| {
            if !out.contains(req) {
                out.push(req.clone());
            }
        };
        if include_project {
            for req in &self.project.dependencies {
                push(req);
            }
        }
        let has_dev =
            !self.pyspace.dev_dependencies.is_empty() || self.dependency_groups.contains_key("dev");
        if !no_default_groups && has_dev {
            for req in self.group_requirements("dev")? {
                push(&req);
            }
        }
        for group in groups {
            for req in self.group_requirements(group)? {
                push(&req);
            }
        }
        Ok(out)
    }

    /// Dev requirements only: legacy `dev-dependencies` plus the PEP 735
    /// `dev` group (used by `tree --dev` and `export --dev`).
    pub fn dev_requirements(&self) -> Result<Vec<String>, ProjectError> {
        let mut out = Vec::new();
        for req in &self.pyspace.dev_dependencies {
            if !out.contains(req) {
                out.push(req.clone());
            }
        }
        if self.dependency_groups.contains_key("dev") {
            for req in self.expand_group("dev")? {
                if !out.contains(&req) {
                    out.push(req);
                }
            }
        }
        Ok(out)
    }
}

/// Scaffold a minimal pyproject.toml and `.python-version` in `dir`.
/// `python_version` is the `major.minor` pin written to `.python-version`.
/// Errors if pyproject.toml already exists.
pub fn init(dir: &Path, name: &str, python_version: &str) -> Result<PathBuf, ProjectError> {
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
        "[project]\nname = {}\nversion = \"0.1.0\"\ndescription = \"\"\nrequires-python = \">=3.9\"\ndependencies = []\n",
        toml_basic_string(name)
    );
    std::fs::write(&manifest_path, contents).map_err(|e| ProjectError::Io {
        path: manifest_path.clone(),
        source: e,
    })?;

    let version_file = dir.join(".python-version");
    if !version_file.exists() {
        std::fs::write(&version_file, format!("{python_version}\n")).map_err(|e| {
            ProjectError::Io {
                path: version_file.clone(),
                source: e,
            }
        })?;
    }

    // Starter entry point — src layout, won't clobber an existing file.
    let main_py = dir.join("src/main.py");
    if !main_py.exists() {
        if let Some(parent) = main_py.parent() {
            std::fs::create_dir_all(parent).map_err(|e| ProjectError::Io {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }
        std::fs::write(
            &main_py,
            "def main() -> None:\n    print(\"Hello from pyspace!\")\n\n\nif __name__ == \"__main__\":\n    main()\n",
        )
        .map_err(|e| ProjectError::Io {
            path: main_py.clone(),
            source: e,
        })?;
    }

    Ok(manifest_path)
}

/// Quote a name as a TOML basic string, escaping characters that would
/// otherwise inject structure into a generated `pyproject.toml`.
fn toml_basic_string(value: &str) -> String {
    let mut out = String::from("\"");
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Extract the bare package name from a PEP 508-ish requirement string
/// (`requests[security]>=2.0; python_version>"3.8"` -> `requests`).
pub fn requirement_name(spec: &str) -> String {
    let head = spec
        .trim()
        .split([';', '[', ' ', '\t', '<', '>', '=', '!', '~', '@'])
        .next()
        .unwrap_or("");
    crate::pypi::normalize_name(head)
}

/// Mark `[tool]` implicit when it only contains subtables, so toml_edit
/// doesn't emit a bare `[tool]` header. Also cleans up strays left by
/// older versions on the next write.
fn normalize_tool(doc: &mut toml_edit::DocumentMut) {
    let only_subtables = doc
        .get("tool")
        .and_then(|t| t.as_table())
        .is_some_and(|t| t.iter().all(|(_, i)| !i.is_value()));
    if only_subtables && let Some(t) = doc.get_mut("tool").and_then(|t| t.as_table_mut()) {
        t.set_implicit(true);
    }
}

/// Insert or update a requirement entry in an array so re-adding a package
/// replaces its previous specifier in place instead of duplicating it.
fn upsert_requirement_entry(arr: &mut toml_edit::Array, req: &str) -> bool {
    let target = requirement_name(req);
    let mut first = None;
    let mut duplicates = Vec::new();
    for (i, value) in arr.iter().enumerate() {
        let Some(text) = value.as_str() else {
            continue;
        };
        if requirement_name(text) != target {
            continue;
        }
        if first.is_none() {
            first = Some((i, text == req));
        } else {
            duplicates.push(i);
        }
    }
    match first {
        None => {
            arr.push(req);
            true
        }
        Some((index, exact)) => {
            let mut changed = false;
            if !exact {
                arr.replace(index, req);
                changed = true;
            }
            for index in duplicates.into_iter().rev() {
                arr.remove(index);
                changed = true;
            }
            changed
        }
    }
}

/// Append `requirement` to `[project.dependencies]` or, when `dev` is true,
/// to `[tool.pyspace] dev-dependencies`. Adding the same package again
/// updates its specifier in place instead of leaving a duplicate entry.
pub fn add_dependency(root: &Path, requirement: &str, dev: bool) -> Result<(), ProjectError> {
    let manifest_path = root.join("pyproject.toml");
    let text = std::fs::read_to_string(&manifest_path).map_err(|e| ProjectError::Io {
        path: manifest_path.clone(),
        source: e,
    })?;
    let mut doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| ProjectError::Edit(format!("invalid TOML: {e}")))?;

    let req = requirement.trim();
    if dev {
        // `tool` is created implicit so an empty `[tool]` header is never
        // serialized — only `[tool.pyspace]` should appear.
        let tool = doc
            .entry("tool")
            .or_insert_with(|| {
                let mut t = toml_edit::Table::new();
                t.set_implicit(true);
                toml_edit::Item::Table(t)
            })
            .as_table_mut()
            .ok_or_else(|| ProjectError::Edit("[tool] is not a table".into()))?;
        let entry = tool
            .entry("pyspace")
            .or_insert(toml_edit::Item::Table(toml_edit::Table::new()))
            .as_table_mut()
            .ok_or_else(|| ProjectError::Edit("[tool.pyspace] is not a table".into()))?;
        let arr = entry
            .entry("dev-dependencies")
            .or_insert(toml_edit::Item::Value(toml_edit::Value::Array(
                toml_edit::Array::new(),
            )))
            .as_array_mut()
            .ok_or_else(|| ProjectError::Edit("dev-dependencies is not an array".into()))?;
        upsert_requirement_entry(arr, req);
    } else {
        let project = doc
            .get_mut("project")
            .and_then(|p| p.as_table_mut())
            .ok_or(ProjectError::MissingProjectTable)?;
        let arr = project
            .entry("dependencies")
            .or_insert(toml_edit::Item::Value(toml_edit::Value::Array(
                toml_edit::Array::new(),
            )))
            .as_array_mut()
            .ok_or_else(|| ProjectError::Edit("dependencies is not an array".into()))?;
        upsert_requirement_entry(arr, req);
    }

    normalize_tool(&mut doc);
    std::fs::write(&manifest_path, doc.to_string()).map_err(|e| ProjectError::Io {
        path: manifest_path,
        source: e,
    })
}

/// Remove dependencies whose package name matches `name` (normalized).
/// Returns the number of entries removed.
pub fn remove_dependency(root: &Path, name: &str) -> Result<usize, ProjectError> {
    let manifest_path = root.join("pyproject.toml");
    let text = std::fs::read_to_string(&manifest_path).map_err(|e| ProjectError::Io {
        path: manifest_path.clone(),
        source: e,
    })?;
    let mut doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| ProjectError::Edit(format!("invalid TOML: {e}")))?;
    let target = crate::pypi::normalize_name(name);
    let removed = remove_from_array(doc.get_mut("project"), &["dependencies"], &target)
        + remove_from_array(
            doc.get_mut("tool"),
            &["pyspace", "dev-dependencies"],
            &target,
        )
        + remove_from_dependency_groups(&mut doc, &target);

    if removed > 0 {
        // Drop `[tool.pyspace]` / `[tool]` headers left empty by the
        // removal so no stray tables are serialized.
        let mut drop_tool = false;
        if let Some(tool) = doc.get_mut("tool").and_then(|t| t.as_table_mut()) {
            if let Some(pyspace) = tool.get_mut("pyspace").and_then(|p| p.as_table_mut()) {
                // An emptied dev-dependencies array is noise — drop the key.
                let dd_empty = pyspace
                    .get("dev-dependencies")
                    .and_then(|i| i.as_value())
                    .and_then(|v| v.as_array())
                    .is_some_and(|a| a.is_empty());
                if dd_empty {
                    pyspace.remove("dev-dependencies");
                }
            }
            let pyspace_empty = tool
                .get("pyspace")
                .and_then(|p| p.as_table_like())
                .is_some_and(|p| p.iter().next().is_none());
            if pyspace_empty {
                tool.remove("pyspace");
            }
            drop_tool = tool.iter().next().is_none();
        }
        if drop_tool {
            doc.as_table_mut().remove("tool");
        } else {
            normalize_tool(&mut doc);
        }
        std::fs::write(&manifest_path, doc.to_string()).map_err(|e| ProjectError::Io {
            path: manifest_path,
            source: e,
        })?;
    }
    Ok(removed)
}

fn remove_from_dependency_groups(doc: &mut toml_edit::DocumentMut, target: &str) -> usize {
    let Some(groups) = doc
        .get_mut("dependency-groups")
        .and_then(|i| i.as_table_like_mut())
    else {
        return 0;
    };
    let keys: Vec<String> = groups.iter().map(|(k, _)| k.to_string()).collect();
    let mut removed = 0;
    let mut empty_groups = Vec::new();
    for key in &keys {
        if let Some(arr) = groups
            .get_mut(key)
            .and_then(|i| i.as_value_mut())
            .and_then(|v| v.as_array_mut())
        {
            let mut i = 0;
            while i < arr.len() {
                let matches = arr
                    .get(i)
                    .and_then(|v| v.as_str())
                    .is_some_and(|s| requirement_name(s) == target);
                if matches {
                    arr.remove(i);
                    removed += 1;
                } else {
                    i += 1;
                }
            }
            if arr.is_empty() {
                empty_groups.push(key.clone());
            }
        }
    }
    for key in empty_groups {
        groups.remove(&key);
    }
    let empty = groups.is_empty();
    if empty {
        doc.as_table_mut().remove("dependency-groups");
    }
    removed
}

fn remove_from_array(item: Option<&mut toml_edit::Item>, path: &[&str], target: &str) -> usize {
    let mut current = item;
    for key in path {
        current = current
            .and_then(|i| i.as_table_like_mut())
            .and_then(|t| t.get_mut(key));
    }
    let Some(arr) = current
        .and_then(|i| i.as_value_mut())
        .and_then(|v| v.as_array_mut())
    else {
        return 0;
    };
    let mut removed = 0;
    let mut i = 0;
    while i < arr.len() {
        let matches = arr
            .get(i)
            .and_then(|v| v.as_str())
            .is_some_and(|s| requirement_name(s) == target);
        if matches {
            arr.remove(i);
            removed += 1;
        } else {
            i += 1;
        }
    }
    removed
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
        let path = init(dir.path(), "newproj", "3.12").unwrap();
        assert!(path.exists());
        assert!(dir.path().join(".python-version").exists());

        let project = parse(dir.path()).unwrap();
        assert_eq!(project.project.name, "newproj");
        assert!(dir.path().join("src/main.py").exists());
    }

    #[test]
    fn init_escapes_project_name_in_manifest() {
        let dir = tempfile::tempdir().unwrap();
        let name = "odd\"name\\with\nnewline";
        init(dir.path(), name, "3.12").unwrap();
        let project = parse(dir.path()).unwrap();
        assert_eq!(project.project.name, name);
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
        init(dir.path(), "my-proj", "3.12").unwrap();
        let project = parse(dir.path()).unwrap();
        assert_eq!(project.project.name, "my-proj");
    }

    #[test]
    fn init_preserves_existing_python_version() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".python-version"), "3.11\n").unwrap();
        init(dir.path(), "proj", "3.12").unwrap();
        let contents = std::fs::read_to_string(dir.path().join(".python-version")).unwrap();
        assert_eq!(contents, "3.11\n");
    }

    #[test]
    fn default_gitignore_config_enables_management() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path(), "proj", "3.12").unwrap();
        let p = parse(dir.path()).unwrap();
        let cfg = p.pyspace.gitignore.config();
        assert!(cfg.enabled);
        assert!(cfg.create_if_missing);
        assert!(cfg.auto_update);
    }

    #[test]
    fn requirement_name_extracts() {
        assert_eq!(requirement_name("requests"), "requests");
        assert_eq!(requirement_name("requests[security]>=2.0"), "requests");
        assert_eq!(
            requirement_name("Flask~=2.0; python_version>'3.8'"),
            "flask"
        );
        assert_eq!(requirement_name("zope.interface"), "zope-interface");
        assert_eq!(requirement_name("demo @ file:///tmp/demo"), "demo");
        assert_eq!(requirement_name("demo@file:///tmp/demo"), "demo");
        assert_eq!(requirement_name("demo[cli]\t>=1.0"), "demo");
    }

    #[test]
    fn add_and_remove_dependency_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path(), "proj", "3.12").unwrap();

        add_dependency(dir.path(), "requests>=2.0", false).unwrap();
        add_dependency(dir.path(), "pytest", true).unwrap();
        add_dependency(dir.path(), "requests>=2.0", false).unwrap(); // idempotent

        let project = parse(dir.path()).unwrap();
        assert_eq!(project.project.dependencies, ["requests>=2.0"]);
        assert_eq!(project.pyspace.dev_dependencies, ["pytest"]);

        // Manifest still valid TOML & other content preserved
        let text = std::fs::read_to_string(dir.path().join("pyproject.toml")).unwrap();
        assert!(text.contains("requires-python"));

        assert_eq!(remove_dependency(dir.path(), "requests").unwrap(), 1);
        assert_eq!(remove_dependency(dir.path(), "pytest").unwrap(), 1);
        let project = parse(dir.path()).unwrap();
        assert!(project.project.dependencies.is_empty());
        assert!(project.pyspace.dev_dependencies.is_empty());
    }

    #[test]
    fn init_refuses_to_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        init(dir.path(), "a", "3.12").unwrap();
        let err = init(dir.path(), "b", "3.12").unwrap_err();
        assert!(matches!(err, ProjectError::Io { .. }));
    }

    #[test]
    fn parses_pep735_dependency_groups_with_includes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            r#"
[project]
name = "groups-proj"
version = "0.1.0"
dependencies = ["requests"]

[tool.pyspace]
dev-dependencies = ["legacy-dev"]

[dependency-groups]
dev = ["pytest"]
lint = ["ruff"]
docs = ["sphinx", { include-group = "lint" }]
all = [{ include-group = "dev" }, { include-group = "docs" }]
"#,
        )
        .unwrap();

        let p = parse(dir.path()).unwrap();
        assert_eq!(
            p.dependency_group_names(),
            vec!["all", "dev", "docs", "lint"]
        );
        assert_eq!(p.expand_group("docs").unwrap(), ["sphinx", "ruff"]);
        assert_eq!(p.expand_group("all").unwrap(), ["pytest", "sphinx", "ruff"]);

        // Lock resolves regular deps + legacy dev + every PEP 735 group.
        assert_eq!(
            p.all_requirements().unwrap(),
            ["requests", "legacy-dev", "pytest", "sphinx", "ruff"]
        );
        // Default selection includes project deps + legacy dev + PEP dev.
        assert_eq!(
            p.selected_requirements(&[], false, true).unwrap(),
            ["requests", "legacy-dev", "pytest"]
        );
        // --no-default-groups drops the dev group.
        assert_eq!(
            p.selected_requirements(&[], true, true).unwrap(),
            ["requests"]
        );
        // Explicit group adds docs (and its included lint group).
        assert_eq!(
            p.selected_requirements(&["docs".to_string()], true, true)
                .unwrap(),
            ["requests", "sphinx", "ruff"]
        );
        // --group dev is equivalent to the default dev group.
        assert_eq!(
            p.selected_requirements(&["dev".to_string()], true, true)
                .unwrap(),
            ["requests", "legacy-dev", "pytest"]
        );
        assert_eq!(p.dev_requirements().unwrap(), ["legacy-dev", "pytest"]);
    }

    #[test]
    fn dependency_group_errors_for_unknown_and_cycles() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            r#"
[project]
name = "bad-groups"
version = "0.1.0"

[dependency-groups]
a = [{ include-group = "b" }]
b = [{ include-group = "a" }]
c = [{ include-group = "missing" }]
"#,
        )
        .unwrap();
        let p = parse(dir.path()).unwrap();
        let err = p.expand_group("a").unwrap_err().to_string();
        assert!(err.contains("cycle"), "{err}");
        let err = p.expand_group("c").unwrap_err().to_string();
        assert!(err.contains("unknown dependency group `missing`"), "{err}");
        let err = p.group_requirements("nope").unwrap_err().to_string();
        assert!(err.contains("unknown dependency group `nope`"), "{err}");
        // Virtual dev group is unknown when neither legacy nor PEP dev exists.
        let err = p.group_requirements("dev").unwrap_err().to_string();
        assert!(err.contains("unknown dependency group `dev`"), "{err}");
    }

    #[test]
    fn add_dependency_updates_existing_package_in_place() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            r#"
[project]
name = "upsert-deps"
version = "0.1.0"
dependencies = ["requests>=2", "click>=8"]
"#,
        )
        .unwrap();
        add_dependency(dir.path(), "requests[socks]>=2.31", false).unwrap();
        let p = parse(dir.path()).unwrap();
        assert_eq!(
            p.project.dependencies,
            ["requests[socks]>=2.31", "click>=8"]
        );
        // Re-adding the exact same requirement is a no-op.
        add_dependency(dir.path(), "requests[socks]>=2.31", false).unwrap();
        let p = parse(dir.path()).unwrap();
        assert_eq!(p.project.dependencies.len(), 2);

        add_dependency(dir.path(), "ruff", true).unwrap();
        add_dependency(dir.path(), "ruff>=0.6", true).unwrap();
        let p = parse(dir.path()).unwrap();
        assert_eq!(p.pyspace.dev_dependencies, ["ruff>=0.6"]);
    }

    #[test]
    fn remove_dependency_also_removes_pep735_group_entries() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("pyproject.toml"),
            r#"
[project]
name = "rm-groups"
version = "0.1.0"
dependencies = ["requests"]

[dependency-groups]
dev = ["pytest", "requests>=2"]
lint = ["ruff"]
"#,
        )
        .unwrap();
        assert_eq!(remove_dependency(dir.path(), "requests").unwrap(), 2);
        let p = parse(dir.path()).unwrap();
        assert!(p.project.dependencies.is_empty());
        assert_eq!(p.expand_group("dev").unwrap(), ["pytest"]);
        assert_eq!(p.expand_group("lint").unwrap(), ["ruff"]);
        // Include-group entries stay intact and are not treated as requirements.
        std::fs::write(
            dir.path().join("pyproject.toml"),
            r#"
[project]
name = "rm-include"
version = "0.1.0"

[dependency-groups]
dev = ["pytest"]
all = [{ include-group = "dev" }]
"#,
        )
        .unwrap();
        assert_eq!(remove_dependency(dir.path(), "dev").unwrap(), 0);
        let p = parse(dir.path()).unwrap();
        assert_eq!(p.expand_group("all").unwrap(), ["pytest"]);

        // Removing the only requirement in a group drops the empty group and
        // then the dependency-groups table itself.
        std::fs::write(
            dir.path().join("pyproject.toml"),
            r#"
[project]
name = "rm-empty-group"
version = "0.1.0"

[dependency-groups]
lint = ["ruff"]
"#,
        )
        .unwrap();
        assert_eq!(remove_dependency(dir.path(), "ruff").unwrap(), 1);
        let text = std::fs::read_to_string(dir.path().join("pyproject.toml")).unwrap();
        assert!(!text.contains("dependency-groups"), "{text}");
        assert!(!text.contains("lint"), "{text}");
    }
}
