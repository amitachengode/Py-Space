# STATUS: done

# Prompt 14 — per-package .gitignore rules

## Goal

Extend the managed `.gitignore` block so known packages that create
secret/config files in the project directory get those patterns ignored
automatically — as a real feature, not user-editable lines.

## Context

Packages carry no ignore metadata on PyPI, so pyspace maintains a small
built-in registry mapping normalized package names to `.gitignore`
patterns. A pattern is active only while the package is in
`pyspace.lock`, and is removed automatically when it leaves the
lockfile. Users can add their own patterns via
`[tool.pyspace] gitignore = [...]` in `pyproject.toml`.

## Scope

- `src/gitignore.rs`:
  - `PACKAGE_ENTRIES` registry (`&[(&str, &[&str])]`), initially:
    - `streamlit` → `streamlit/secrets.toml`, `streamlit/credentials.toml`
  - `package_patterns(&[String]) -> Vec<String>` — normalizes names via
    `pypi::normalize_name` before matching.
  - `ensure(project_root, extras)` — `extras` merged after canonical
    `ENTRIES`, deduplicated, order preserved; re-render drops extras no
    longer supplied (package removed → pattern removed).
- `src/project/mod.rs`: `PySpaceConfig.gitignore: Vec<String>` parsed
  from `[tool.pyspace] gitignore`.
- `src/main.rs`: `gitignore_extras()` (registry patterns for locked
  names + user config) and `locked_package_names()`; wired into
  `init`, `venv`, `ensure_venv`, `sync`.
- Docs: `doc/project-files.md` managed-block section documents the
  three layers.

## Out of scope

- Fetching rules from a remote source / package metadata — none exists
- Per-extra or per-group granularity — lockfile-level only
- Arbitrary user hooks (e.g. running package-provided scripts) — unsafe

## Acceptance criteria

- [x] `add streamlit` + `sync` → managed block contains
      `streamlit/secrets.toml` and `streamlit/credentials.toml`
- [x] Removing streamlit from the lockfile drops the patterns on next
      `sync`/`venv`
- [x] `[tool.pyspace] gitignore = [...]` patterns appear in the block
- [x] Canonical entries and user content outside the block unchanged
- [x] `cargo clippy -- -D warnings` and `cargo test` clean
