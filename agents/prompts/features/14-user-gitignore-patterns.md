# STATUS: done

# Prompt 14 — user-configured .gitignore patterns

## Goal

Let users declare `.gitignore` patterns that pyspace merges into the
managed `# >>> pyspace >>>` block — globally per package and per
project — so tool conventions (e.g. `streamlit/secrets.toml`) can be
ignored without hand-editing `.gitignore`.

## Context

An earlier iteration shipped a built-in package→patterns registry
hardcoded in the binary; it was rejected. The final design keeps all
package knowledge in *user* config files:

- Global: `$XDG_CONFIG_HOME/pyspace/config.toml` (fallback
  `~/.config/pyspace/config.toml`)

  ```toml
  [gitignore]
  streamlit = ["streamlit/secrets.toml", "streamlit/credentials.toml"]
  ```

- Per project: `[tool.pyspace] gitignore = [...]` in `pyproject.toml`

Global per-package patterns apply only while the package is in the
project's `pyspace.lock`.

## Scope

- `src/config.rs` (new): global config path/load, `[gitignore]` table
  with normalized package keys.
- `src/gitignore.rs`: `ensure(project_root, extras)` — extras merged
  after canonical `ENTRIES`, deduplicated, order preserved; extras that
  disappear are dropped on the next run.
- `src/project/mod.rs`: `PySpaceConfig.gitignore: Vec<String>` parsed
  from `[tool.pyspace] gitignore`.
- `src/main.rs`: `gitignore_extras()` merges global per-package rules
  for locked deps + project config; `locked_package_names()`; wired
  into `init`, `venv`, `ensure_venv`, `sync`.
- Docs: `doc/project-files.md` managed-block section.

## Out of scope

- Built-in per-package registry — rejected (hardcoded, unscalable)
- Fetching rules from packages or a remote source — none exists
- Per-extra or per-group granularity

## Acceptance criteria

- [x] `[gitignore] pkg = [...]` in global config → patterns appear in
      the managed block only while `pkg` is locked
- [x] `[tool.pyspace] gitignore = ["x"]` → `x` appears inside the
      managed block on `init`/`venv`/`sync`
- [x] Removing a package from the lockfile drops its global patterns
- [x] Canonical entries and user content outside the block unchanged
- [x] `cargo clippy -- -D warnings` and `cargo test` clean
