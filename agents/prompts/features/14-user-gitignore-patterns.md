# STATUS: done

# Prompt 14 — user-configured .gitignore patterns

## Goal

Let projects declare extra `.gitignore` patterns in `pyproject.toml`
that pyspace merges into the managed `# >>> pyspace >>>` block, so tool
conventions (e.g. `streamlit/secrets.toml`) can be ignored without
hand-editing `.gitignore`.

## Context

An earlier iteration shipped a built-in package→patterns registry, but
it was dropped: hardcoding per-package entries does not scale and was
explicitly rejected. The final design is config-only — pyspace merges
whatever the project declares.

## Scope

- `src/gitignore.rs`: `ensure(project_root, extras)` — extras merged
  after canonical `ENTRIES`, deduplicated, order preserved; extras that
  disappear are dropped on the next run.
- `src/project/mod.rs`: `PySpaceConfig.gitignore: Vec<String>` parsed
  from `[tool.pyspace] gitignore`.
- `src/main.rs`: `gitignore_extras()` reads `[tool.pyspace] gitignore`;
  wired into `init`, `venv`, `ensure_venv`, `sync`.
- Docs: `doc/project-files.md` managed-block section.

## Out of scope

- Built-in per-package registry — rejected (hardcoded, unscalable)
- Fetching rules from packages or a remote source — none exists
- Per-extra or per-group granularity

## Acceptance criteria

- [x] `[tool.pyspace] gitignore = ["x"]` → `x` appears inside the
      managed block on `init`/`venv`/`sync`
- [x] Removing the config entry drops the pattern on next run
- [x] Canonical entries and user content outside the block unchanged
- [x] `cargo clippy -- -D warnings` and `cargo test` clean
