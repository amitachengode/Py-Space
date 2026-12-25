//! Managed `.gitignore` block for Python/project artifacts.
//!
//! Pyspace keeps auto-added entries inside a marked block so re-runs update
//! in place and user content outside the block is never touched.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

fn read_gitignore(path: &Path) -> std::io::Result<String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e),
    }
}

fn write_atomic(path: &Path, content: &str) -> std::io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nonce = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("tmp");
    let tmp = path.with_file_name(format!(".{name}.{}.{nonce}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, content) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let result = match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(first) => {
            if path.exists() {
                std::fs::remove_file(path).and_then(|()| std::fs::rename(&tmp, path))
            } else {
                Err(first)
            }
        }
    };
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Canonical base entries managed inside the block.
pub const ENTRIES: &[&str] = &[
    ".venv/",
    "__pycache__/",
    "*.py[cod]",
    "*.egg-info/",
    ".pytest_cache/",
    ".mypy_cache/",
    ".ruff_cache/",
    "dist/",
];

const BEGIN_NEW: &str = "# >>> managed by pyspace (do not edit manually) >>>";
const END_NEW: &str = "# <<< managed by pyspace <<<";
// Backward-compatible markers from earlier pyspace versions.
const BEGIN_OLD: &str = "# >>> pyspace >>>";
const END_OLD: &str = "# <<< pyspace <<<";

#[derive(Debug, Clone, Default)]
pub struct ManagedUpdate {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: bool,
}

#[derive(Debug, Clone)]
struct Block {
    start: usize,
    end: usize, // exclusive of trailing newline after end marker
    begin: String,
    end_marker: String,
    body: String,
}

fn find_block(text: &str) -> Option<Block> {
    for (begin, end) in [(BEGIN_NEW, END_NEW), (BEGIN_OLD, END_OLD)] {
        if let Some(start) = text.find(begin) {
            let after_begin = start + begin.len();
            if let Some(end_rel) = text[after_begin..].find(end) {
                let end_idx = after_begin + end_rel;
                let mut region_end = end_idx + end.len();
                if text[region_end..].starts_with('\n') {
                    region_end += 1;
                }
                let body_start = after_begin
                    + if text[after_begin..].starts_with('\n') {
                        1
                    } else {
                        0
                    };
                let body = text[body_start..end_idx].to_string();
                return Some(Block {
                    start,
                    end: region_end,
                    begin: begin.to_string(),
                    end_marker: end.to_string(),
                    body,
                });
            }
        }
    }
    None
}

fn normalize_pattern_for_cmp(p: &str) -> String {
    let t = p.trim();
    if t == "/" {
        return "/".to_string();
    }
    // normalize trailing slash for comparison only
    t.trim_end_matches('/').to_string()
}

fn is_comment_or_empty(line: &str) -> bool {
    let t = line.trim();
    t.is_empty() || t.starts_with('#')
}

fn normalize_newlines(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

/// Collect all active ignore patterns anywhere in the file.
fn existing_patterns(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| !is_comment_or_empty(l))
        .map(normalize_pattern_for_cmp)
        .filter(|l| !l.is_empty())
        .collect()
}

#[derive(Debug, Clone, Default)]
struct ParsedManaged {
    base: Vec<String>,
    pkg_sections: BTreeMap<String, Vec<String>>,
    // preserve unknown non-section lines inside managed block
    loose: Vec<String>,
}

fn parse_managed_body(body: &str) -> ParsedManaged {
    let mut parsed = ParsedManaged::default();
    let mut current_pkg: Option<String> = None;
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(pkg) = trimmed.strip_prefix("# pyspace:") {
            let name = crate::gitignore_registry::normalize_package_name(pkg.trim());
            if crate::gitignore_registry::is_safe_package_name(&name) {
                current_pkg = Some(name.clone());
                parsed.pkg_sections.entry(name).or_default();
            } else {
                current_pkg = None;
            }
            continue;
        }
        if trimmed.starts_with('#') {
            // Keep other comments loose without breaking the current section.
            parsed.loose.push(trimmed.to_string());
            continue;
        }
        let pat = trimmed.to_string();
        match &current_pkg {
            Some(pkg) => parsed
                .pkg_sections
                .entry(pkg.clone())
                .or_default()
                .push(pat),
            None => parsed.base.push(pat),
        }
    }
    // dedupe
    parsed.base = dedupe_keep(parsed.base);
    for v in parsed.pkg_sections.values_mut() {
        *v = dedupe_keep(std::mem::take(v));
    }
    parsed
}

fn dedupe_keep(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let cmp = normalize_pattern_for_cmp(&item);
        if cmp.is_empty() {
            continue;
        }
        if !out
            .iter()
            .any(|e: &String| normalize_pattern_for_cmp(e) == cmp)
        {
            out.push(item);
        }
    }
    out
}

fn render_block(
    begin: &str,
    end: &str,
    base: &[String],
    loose: &[String],
    pkg_sections: &BTreeMap<String, Vec<String>>,
) -> String {
    let mut s = String::new();
    s.push_str(begin);
    s.push('\n');
    for entry in base {
        s.push_str(entry);
        s.push('\n');
    }
    for entry in loose {
        s.push_str(entry);
        s.push('\n');
    }
    for (pkg, patterns) in pkg_sections {
        if patterns.is_empty() {
            continue;
        }
        s.push_str("# pyspace: ");
        s.push_str(pkg);
        s.push('\n');
        for p in patterns {
            s.push_str(p);
            s.push('\n');
        }
    }
    s.push_str(end);
    s.push('\n');
    s
}

fn pattern_covered(existing: &[String], pattern: &str) -> bool {
    let needle = normalize_pattern_for_cmp(pattern);
    existing.iter().any(|p| p == &needle)
}

/// Ensure `.gitignore` contains the managed block with canonical base entries
/// plus `extras` (legacy/global/project extra patterns). Backward-compatible.
pub fn ensure(project_root: &Path, extras: &[String]) -> std::io::Result<Vec<String>> {
    let pkg_sections: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // Represent legacy extras as base additions (not package-attributed).
    let base_extra = extras.to_vec();
    let res = ensure_with_sections(project_root, &base_extra, &pkg_sections, &[])?;
    Ok(res.added)
}

/// Ensure managed block with package-attributed sections.
/// `base_extra` are legacy/unattributed patterns to keep in base.
/// `add_packages` maps normalized package name -> patterns to add.
/// `remove_packages` are normalized package names to remove from managed sections.
pub fn ensure_with_sections(
    project_root: &Path,
    base_extra: &[String],
    add_packages: &BTreeMap<String, Vec<String>>,
    remove_packages: &[String],
) -> std::io::Result<ManagedUpdate> {
    let path = project_root.join(".gitignore");
    let existing_raw = read_gitignore(&path)?;
    let existing = normalize_newlines(&existing_raw);

    let mut base: Vec<String> = ENTRIES.iter().map(|s| (*s).to_string()).collect();
    for extra in base_extra {
        let p = extra.trim().to_string();
        if crate::gitignore_registry::is_safe_pattern(&p)
            && !base
                .iter()
                .any(|e| normalize_pattern_for_cmp(e) == normalize_pattern_for_cmp(&p))
        {
            base.push(p);
        }
    }

    let mut parsed = find_block(&existing)
        .as_ref()
        .map(|b| parse_managed_body(&b.body))
        .unwrap_or_default();

    let prev_block_patterns: Vec<String> = find_block(&existing)
        .as_ref()
        .map(|b| {
            b.body
                .lines()
                .filter(|l| !is_comment_or_empty(l))
                .map(normalize_pattern_for_cmp)
                .collect()
        })
        .unwrap_or_default();

    // Remove requested package sections. Patterns needed by manifest/add_packages
    // will be re-added under their own sections below; only drop patterns that are
    // not required by remaining sections or requested additions.
    let mut removed = Vec::new();
    let mut desired_patterns: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    // Base patterns remain present even if their package section is removed.
    for pat in &base {
        desired_patterns.insert(normalize_pattern_for_cmp(pat));
    }
    for pats in add_packages.values() {
        for p in pats {
            let p = p.trim().to_string();
            if crate::gitignore_registry::is_safe_pattern(&p) {
                desired_patterns.insert(normalize_pattern_for_cmp(&p));
            }
        }
    }
    // Keep patterns owned by sections that are not being removed.
    for (pkg, pats) in &parsed.pkg_sections {
        let norm = crate::gitignore_registry::normalize_package_name(pkg);
        let is_removed = remove_packages
            .iter()
            .any(|r| crate::gitignore_registry::normalize_package_name(r) == norm);
        if is_removed {
            continue;
        }
        for p in pats {
            desired_patterns.insert(normalize_pattern_for_cmp(p));
        }
    }

    let mut to_remove_sections = Vec::new();
    for pkg in remove_packages {
        let norm = crate::gitignore_registry::normalize_package_name(pkg);
        if let Some(patterns) = parsed.pkg_sections.get(&norm) {
            for p in patterns {
                let cmp = normalize_pattern_for_cmp(p);
                if !desired_patterns.contains(&cmp) {
                    removed.push(p.clone());
                }
            }
            to_remove_sections.push(norm.clone());
        }
    }
    for pkg in to_remove_sections {
        parsed.pkg_sections.remove(&pkg);
    }

    // Compute existing patterns outside the managed block (and inside, for dedupe decisions).
    let outside_existing = if let Some(block) = find_block(&existing) {
        let mut outside = String::new();
        outside.push_str(&existing[..block.start]);
        outside.push_str(&existing[block.end..]);
        existing_patterns(&outside)
    } else {
        existing_patterns(&existing)
    };

    let mut added = Vec::new();
    // Add package sections/patterns.
    for (pkg, patterns) in add_packages {
        let norm = crate::gitignore_registry::normalize_package_name(pkg);
        if !crate::gitignore_registry::is_safe_package_name(&norm) {
            continue;
        }
        // Check duplicates before mutable borrow of section.
        let mut to_add: Vec<String> = Vec::new();
        for pat in patterns {
            let pat = pat.trim().to_string();
            if !crate::gitignore_registry::is_safe_pattern(&pat) {
                continue;
            }
            let cmp = normalize_pattern_for_cmp(&pat);
            let in_base = base.iter().any(|e| normalize_pattern_for_cmp(e) == cmp);
            let in_any_section = parsed
                .pkg_sections
                .values()
                .any(|v| v.iter().any(|e| normalize_pattern_for_cmp(e) == cmp));
            if pattern_covered(&outside_existing, &pat) || in_base || in_any_section {
                continue;
            }
            to_add.push(pat);
        }
        if !to_add.is_empty() {
            let section = parsed.pkg_sections.entry(norm.clone()).or_default();
            for pat in to_add {
                let cmp = normalize_pattern_for_cmp(&pat);
                if section.iter().any(|e| normalize_pattern_for_cmp(e) == cmp) {
                    continue;
                }
                section.push(pat.clone());
                added.push(pat);
            }
        }
        if parsed.pkg_sections.get(&norm).is_some_and(|v| v.is_empty()) {
            parsed.pkg_sections.remove(&norm);
        }
    }

    // If removing packages, also keep patterns that are still required by another remaining section.
    // (We removed whole sections above; shared patterns are represented by being present in remaining sections.)
    // Clean empty sections.
    parsed.pkg_sections.retain(|_, v| !v.is_empty());

    // Decide markers.
    let (begin, end) = if let Some(block) = find_block(&existing) {
        (block.begin.clone(), block.end_marker.clone())
    } else {
        (BEGIN_NEW.to_string(), END_NEW.to_string())
    };

    // If there is nothing managed to write, remove empty block.
    let has_any = !base.is_empty() || !parsed.pkg_sections.is_empty();
    let new_content = if let Some(block) = find_block(&existing) {
        if !has_any {
            let mut out = String::new();
            out.push_str(&existing[..block.start]);
            out.push_str(&existing[block.end..]);
            out
        } else {
            let rendered = render_block(&begin, &end, &base, &parsed.loose, &parsed.pkg_sections);
            let mut out = String::with_capacity(existing.len() + rendered.len());
            out.push_str(&existing[..block.start]);
            out.push_str(&rendered);
            out.push_str(&existing[block.end..]);
            out
        }
    } else {
        if !has_any {
            existing.clone()
        } else {
            let rendered = render_block(&begin, &end, &base, &parsed.loose, &parsed.pkg_sections);
            let mut out = existing.clone();
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&rendered);
            out
        }
    };

    let changed = new_content != existing;
    if changed {
        write_atomic(&path, &new_content)?;
    }

    // Report added entries as patterns newly present in managed block (compat with old API).
    let new_block_patterns: Vec<String> = find_block(&new_content)
        .as_ref()
        .map(|b| {
            b.body
                .lines()
                .filter(|l| !is_comment_or_empty(l))
                .map(|l| l.trim().to_string())
                .collect()
        })
        .unwrap_or_default();
    let prev_norm: Vec<String> = prev_block_patterns
        .iter()
        .map(|p| normalize_pattern_for_cmp(p))
        .collect();
    let mut added_patterns = added;
    for p in &new_block_patterns {
        let pn = normalize_pattern_for_cmp(p);
        if !prev_norm.iter().any(|e| e == &pn)
            && !added_patterns
                .iter()
                .any(|e| normalize_pattern_for_cmp(e) == pn)
        {
            added_patterns.push(p.clone());
        }
    }

    Ok(ManagedUpdate {
        added: added_patterns,
        removed,
        changed,
    })
}

/// Return package sections currently present in the managed block.
pub fn managed_package_sections(project_root: &Path) -> BTreeMap<String, Vec<String>> {
    let path = project_root.join(".gitignore");
    let existing = std::fs::read_to_string(&path).unwrap_or_default();
    find_block(&existing)
        .map(|b| parse_managed_body(&b.body).pkg_sections)
        .unwrap_or_default()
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
        assert!(text.contains(BEGIN_NEW));
        assert!(text.contains(".venv/"));
        assert!(text.contains(END_NEW));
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
        assert_eq!(text.matches("# <<<").count(), 1);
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
        let extras = vec!["myapp/state/secrets.env".to_string()];
        ensure(dir.path(), &extras).unwrap();
        ensure(dir.path(), &[]).unwrap();
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(!text.contains("myapp/state/secrets.env"));
    }

    #[test]
    fn package_sections_are_idempotent_and_deduped_globally() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".gitignore"), ".env\n").unwrap();
        let mut add = BTreeMap::new();
        add.insert(
            "python-dotenv".to_string(),
            vec![".env".into(), ".env.local".into()],
        );
        let r1 = ensure_with_sections(dir.path(), &[], &add, &[]).unwrap();
        assert!(r1.added.iter().any(|p| p == ".env.local"));
        assert!(!r1.added.iter().any(|p| p == ".env")); // already present outside block
        let r2 = ensure_with_sections(dir.path(), &[], &add, &[]).unwrap();
        assert!(r2.added.is_empty());
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert_eq!(text.matches(".env.local").count(), 1);
    }

    #[test]
    fn remove_package_section_only() {
        let dir = tempfile::tempdir().unwrap();
        let mut add = BTreeMap::new();
        add.insert(
            "python-dotenv".to_string(),
            vec![".env".into(), ".env.local".into()],
        );
        ensure_with_sections(dir.path(), &[], &add, &[]).unwrap();
        let r = ensure_with_sections(dir.path(), &[], &BTreeMap::new(), &["python-dotenv".into()])
            .unwrap();
        assert!(r.changed);
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(!text.contains(".env.local"));
        assert!(!text.contains("# pyspace: python-dotenv"));
    }

    #[test]
    fn preserves_loose_comments_and_sanitizes_base_extras() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(".gitignore"),
            "# >>> pyspace >>>\n.venv/\n# keep this comment\n# pyspace: demo\ncustom.tmp\n# <<< pyspace <<<\n",
        )
        .unwrap();
        ensure(dir.path(), &["!unsafe-negation".into(), "safe.tmp".into()]).unwrap();
        let text = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
        assert!(text.contains("# keep this comment"), "{text}");
        assert!(text.contains("safe.tmp"), "{text}");
        assert!(!text.contains("!unsafe-negation"), "{text}");
        let sections = managed_package_sections(dir.path());
        assert_eq!(
            sections.get("demo").unwrap(),
            &vec!["custom.tmp".to_string()]
        );
    }

    #[test]
    fn invalid_utf8_gitignore_is_not_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".gitignore");
        let original = [0xff, 0xfe, b'\n'];
        std::fs::write(&path, original).unwrap();
        let err = ensure(dir.path(), &[]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }
}
