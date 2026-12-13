# STATUS: pending

# Prompt 06 — Dependency resolver

## Goal

Given a set of direct requirements (PEP 508 strings) and the venv's Python
version, resolve a consistent set of pinned versions honoring
`requires-python` and dependency constraints.

## Scope

- `src/resolve/mod.rs`:
  - `Requirement` type: parse PEP 508 strings (`name`, `version_spec`,
    `extras`, `markers`) — use a crate like `pep440_rs`/`pep508_rs` if
    available and mature, else hand-roll minimal parsing and document gaps
  - Resolution algorithm: start simple — DFS with backtracking over candidate
    versions (newest-first), honoring `requires-python` and markers
    (`sys_platform`, `python_version`, extras)
  - Conflict → clear error message naming the conflicting packages
  - Deterministic output: sorted result, stable ordering
- Input: direct deps from `pyproject.toml`; output:
  `Vec<ResolvedDist { name, version, files }>`

## Out of scope

- PubGrub-style optimal resolution (fine to improve later)
- Optional-dependencies group resolution semantics beyond basics
- yanked release handling beyond skipping yanked files

## Acceptance criteria

- [ ] Unit tests: simple chains, version conflicts, `requires-python`
      filtering, markers, extras — all offline with mock metadata provider
      (define a `MetadataSource` trait so tests don't hit network)
- [ ] Resolution is deterministic (same input → same output)
- [ ] `cargo clippy -- -D warnings` and `cargo test` clean
