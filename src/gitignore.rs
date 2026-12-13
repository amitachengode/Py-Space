//! Managed `.gitignore` block for Python artifacts.
//!
//! Pyspace keeps a canonical list of ignores inside a marked block so
//! re-runs update in place and user content outside the block is never
//! touched. `.pyspace/` holds machine-local venv state, so it is ignored.

use std::path::Path;

/// Canonical entries managed inside the `# >>> pyspace >>>` block.
pub const ENTRIES: &[&str] = &[
    ".venv/",
    "__pycache__/",
    "*.py[cod]",
    ".pyspace/",
    "*.egg-info/",
    ".pytest_cache/",
    ".mypy_cache/",
    ".ruff_cache/",
];

const BEGIN: &str = "# >>> pyspace >>>";
const END: &str = "# <<< pyspace <<<";

/// Per-package ignore patterns for known tools. Keys are normalized
/// package names; the patterns are merged into the managed block when
/// the package appears in `pyspace.lock`. This is curated data shipped
/// with pyspace — packages themselves carry no ignore metadata.
const PACKAGE_ENTRIES: &[(&str, &[&str])] = &[
    // Streamlit reads `./streamlit/secrets.toml` (and credentials.toml
    // for auth) relative to the app — both hold secrets.
    (
        "streamlit",
        &["streamlit/secrets.toml", "streamlit/credentials.toml"],
    ),
];

/// Ignore patterns contributed by `packages` (normalized names) via the
/// built-in [`PACKAGE_ENTRIES`] registry.
pub fn package_patterns(packages: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for (pkg, patterns) in PACKAGE_ENTRIES {
        if packages
            .iter()
            .any(|p| crate::pypi::normalize_name(p) == *pkg)
        {
            out.extend(patterns.iter().map(|s| (*s).to_string()));
        }
    }
    out
}

/// Ensure `.gitignore` in `project_root` contains the managed block with
/// all canonical entries plus `extras` (per-package and user-configured
/// patterns). Returns the entries that were missing and have been added
/// (empty when already up to date).
pub fn ensure(project_root: &Path, extras: &[String]) -> std::io::Result<Vec<String>> {
    let path = project_root.join(".gitignore");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();

    // Canonical entries first, then extras — deduplicated, order kept.
    let mut entries: Vec<String> = ENTRIES.iter().map(|s| (*s).to_string()).collect();
    for extra in extras {
        if !entries.iter().any(|e| e == extra) {
            entries.push(extra.clone());
        }
    }
    let block = render_block(&entries);
    let mut added = Vec::new();

    let new_content = if let (Some(start), Some(end)) = (existing.find(BEGIN), existing.find(END))
        && start < end
    {
        // Replace the managed block in place; detect entries the user
        // deleted inside it so we can report them as re-added. Include a
        // single trailing newline after END in the replaced region so the
        // rendered block (which ends with '\n') doesn't duplicate it.
        let block_text = &existing[start..end + END.len()];
        for entry in &entries {
            if !block_text.lines().any(|l| l.trim() == entry) {
                added.push(entry.clone());
            }
        }
        let mut region_end = end + END.len();
        if existing[region_end..].starts_with('\n') {
            region_end += 1;
        }
        let mut out = String::with_capacity(existing.len() + block.len());
        out.push_str(&existing[..start]);
        out.push_str(&block);
        out.push_str(&existing[region_end..]);
        out
    } else {
        // No (complete) managed block — append one at the end.
        for entry in &entries {
            if !existing.lines().any(|l| l.trim() == entry) {
                added.push(entry.clone());
            }
        }
        let mut out = existing.clone();
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&block);
        out
    };

    if new_content != existing {
        std::fs::write(&path, new_content)?;
    }
    Ok(added)
}

fn render_block(entries: &[String]) -> String {
    let mut s = String::new();
    s.push_str(BEGIN);
    s.push('\n');
    for entry in entries {
        s.push_str(entry);
        s.push('\n');
    }
    s.push_str(END);
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_gitignore_when_absent() {
        let dir = tempfile::tempdir().unwrap();
        let added = ensure(dir.path(), &[]).unwrap();
        assert_eq!(added.len(), ENTRIES.len());
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(text.contains(BEGIN));
        assert!(text.contains(".venv/"));
        assert!(text.contains(END));
    }

    #[test]
    fn preserves_user_content() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".gitignore"),
            "# my notes\n*.log\n\n# >>> pyspace >>>\n.venv/\n# <<< pyspace <<<\ntrailing.txt\n",
        )
        .unwrap();
        ensure(dir.path(), &[]).unwrap();
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(text.starts_with("# my notes\n*.log\n"));
        assert!(text.ends_with("trailing.txt\n"));
        assert!(text.contains("__pycache__/")); // re-added inside block
    }

    #[test]
    fn idempotent() {
        let dir = tempfile::tempdir().unwrap();
        ensure(dir.path(), &[]).unwrap();
        let first = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        let added = ensure(dir.path(), &[]).unwrap();
        assert!(added.is_empty());
        assert_eq!(
            first,
            std::fs::read_to_string(dir.path().join(".gitignore")).unwrap()
        );
    }

    #[test]
    fn readds_removed_block_entries() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".gitignore"),
            "# >>> pyspace >>>\n.venv/\n# <<< pyspace <<<\n",
        )
        .unwrap();
        let added = ensure(dir.path(), &[]).unwrap();
        assert!(added.contains(&"__pycache__/".to_string()));
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert_eq!(text.matches(BEGIN).count(), 1);
    }

    #[test]
    fn extras_are_merged_and_deduplicated() {
        let dir = tempfile::tempdir().unwrap();
        let extras = vec![
            ".venv/".to_string(), // duplicate of canonical — must not repeat
            "secrets.toml".to_string(),
        ];
        ensure(dir.path(), &extras).unwrap();
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(text.contains("secrets.toml"));
        assert_eq!(text.matches(".venv/").count(), 1);
    }

    #[test]
    fn extras_drop_when_package_removed() {
        let dir = tempfile::tempdir().unwrap();
        let extras = vec!["streamlit/secrets.toml".to_string()];
        ensure(dir.path(), &extras).unwrap();
        ensure(dir.path(), &[]).unwrap();
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(!text.contains("streamlit/secrets.toml"));
    }

    #[test]
    fn package_patterns_matches_normalized_names() {
        // Names are normalized internally — case/underscore variants match.
        let patterns = package_patterns(&["Streamlit".to_string()]);
        assert!(patterns.contains(&"streamlit/secrets.toml".to_string()));
        assert!(package_patterns(&["requests".to_string()]).is_empty());
    }
}
