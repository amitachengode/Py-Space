# STATUS: pending

# Prompt 03 — Python interpreter discovery

## Goal

Find available Python interpreters on the system so later commands can pick one
for venv creation.

## Scope

- `src/python/mod.rs`: discover interpreters from:
  - `python3`, `python3.x` on `PATH` (via `which`-style lookup)
  - Common locations: `~/.pyenv/versions/*/bin/python`,
    `~/.local/share/uv/python/*/bin/python` (read-only discovery of uv's
    installs is fine)
  - Respect `PYSPACE_PYTHON` env var and `.python-version` file if present
- Query each candidate's version by running `python -c 'import sys; ...'` or
  `python --version` — parse `major.minor.patch`
- Return sorted list of `Interpreter { path, version, implementation }`
- Prefer CPython; note if PyPy/GraalPy found

## Out of scope

- Downloading/installing Python versions (that's a later feature)
- Version constraint solving against `requires-python`

## Acceptance criteria

- [ ] Unit tests for version-string parsing and `.python-version` reading
- [ ] Discovery function returns at least the system python in test env
- [ ] Graceful handling when no interpreters found (typed error)
- [ ] `cargo clippy -- -D warnings` and `cargo test` clean
