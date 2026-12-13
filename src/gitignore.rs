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

/// Ensure `.gitignore` in `project_root` contains the managed block with
/// all canonical entries. Returns the entries that were missing and have
/// been added (empty when already up to date).
pub fn ensure(project_root: &Path) -> std::io::Result<Vec<String>> {
    let path = project_root.join(".gitignore");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();

    let block = render_block();
    let mut added = Vec::new();

    let new_content = if let (Some(start), Some(end)) = (existing.find(BEGIN), existing.find(END))
        && start < end
    {
        // Replace the managed block in place; detect entries the user
        // deleted inside it so we can report them as re-added. Include a
        // single trailing newline after END in the replaced region so the
        // rendered block (which ends with '\n') doesn't duplicate it.
        let block_text = &existing[start..end + END.len()];
        for entry in ENTRIES {
            if !block_text.lines().any(|l| l.trim() == *entry) {
                added.push((*entry).to_string());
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
        for entry in ENTRIES {
            if !existing.lines().any(|l| l.trim() == *entry) {
                added.push((*entry).to_string());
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

fn render_block() -> String {
    let mut s = String::new();
    s.push_str(BEGIN);
    s.push('\n');
    for entry in ENTRIES {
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
        let added = ensure(dir.path()).unwrap();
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
        ensure(dir.path()).unwrap();
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(text.starts_with("# my notes\n*.log\n"));
        assert!(text.ends_with("trailing.txt\n"));
        assert!(text.contains("__pycache__/")); // re-added inside block
    }

    #[test]
    fn idempotent() {
        let dir = tempfile::tempdir().unwrap();
        ensure(dir.path()).unwrap();
        let first = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        let added = ensure(dir.path()).unwrap();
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
        let added = ensure(dir.path()).unwrap();
        assert!(added.contains(&"__pycache__/".to_string()));
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert_eq!(text.matches(BEGIN).count(), 1);
    }
}
