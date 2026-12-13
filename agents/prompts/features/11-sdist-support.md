# STATUS: pending

# Prompt 11 — sdist build & install support

## Goal

Extend the installer to handle source distributions (sdists): download,
unpack, build a wheel via the project's own build backend (PEP 517), then
install it like a regular wheel.

## Scope

- `src/install/sdist.rs` (or extend `install/mod.rs`):
  - Detect sdist (.tar.gz) from index metadata when no compatible wheel exists
  - Unpack to tempdir, read `pyproject.toml`/`setup.py`
  - Preferred path: invoke the venv python with `build`-style PEP 517
    `build_wheel` hook — simplest viable: create isolated build env, `pip
    install` the backend... **note:** pip may not exist in our venv; decide
    between (a) shelling to system pip in an isolated dir, (b) vendoring a
    minimal PEP 517 caller, or (c) requiring `--no-build-isolation` with
    preinstalled backend. Document the choice in code + rules.
  - Install resulting wheel via existing wheel path
- Fallback selection logic: prefer wheel, then sdist, then clear error

## Out of scope

- Binary sdists needing compilation toolchain management
- `setup.py`-only legacy packages without pyproject (best-effort only)

## Acceptance criteria

- [ ] A pure-Python sdist-only package installs and imports correctly
      (pick a real small one, e.g., an old `pytz` sdist or similar — verify
      availability first)
- [ ] Build failures produce clear errors with backend output surfaced
- [ ] `cargo clippy -- -D warnings` clean
