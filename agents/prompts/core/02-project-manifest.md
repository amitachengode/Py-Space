# STATUS: pending

# Prompt 02 — Python project discovery & manifest parsing

## Goal

Locate the nearest `pyproject.toml` walking up from the CWD, parse it, and
extract project name, version, dependencies, and optional-dependencies groups.

## Scope

- `src/project/mod.rs`: `find_project_root(start: &Path) -> Option<PathBuf>`
  walking ancestors for `pyproject.toml`
- Parse `[project]` table: `name`, `version`, `dependencies`,
  `optional-dependencies`
- Parse `[tool.pyspace]` table for pyspace-specific settings (define minimal
  schema: `python`, `dev-dependencies` — document choices)
- Typed structs with `serde`/`toml`; typed errors via `thiserror`
- CLI: `pyspace init` scaffolds a minimal `pyproject.toml` + `.python-version`
  if absent; `pyspace show` (or extend an existing command) prints parsed
  project info — pick whichever fits the CLI shape best and note the choice

## Out of scope

- Poetry/uv-specific lock formats; PEP 621 `[project]` only for now
- Editable/path dependencies resolution
- `src/` layout detection for packages

## Acceptance criteria

- [ ] Unit tests for parsing a representative `pyproject.toml` (inline fixture)
- [ ] `find_project_root` tested with nested tempdir fixture
- [ ] Missing/invalid `pyproject.toml` produces a clear typed error
- [ ] `cargo clippy -- -D warnings` and `cargo test` clean
