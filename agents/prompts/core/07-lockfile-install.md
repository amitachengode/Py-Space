# STATUS: pending

# Prompt 07 — Lockfile format & sync

## Goal

Persist resolution results to a lockfile (`pyspace.lock` or
`uv.lock`-compatible TOML — decide and document) and implement `pyspace sync`
to install exactly the locked set into `.venv`.

## Scope

- `src/lock/mod.rs`:
  - Lockfile schema (TOML): `[[package]]` entries with name, version, source
    (registry url), wheel/sdist hashes, requires-dist, markers
  - `write_lock` / `read_lock` with `serde`
  - `pyspace lock` resolves and writes the lockfile
  - `pyspace sync` reads lockfile → downloads + installs into `.venv` without
    re-resolving
- `src/install/mod.rs` (minimal for this prompt):
  - Download wheel via `reqwest`, verify hash against lockfile/index metadata
  - Unpack wheel (zip) into `.venv/lib/pythonX.Y/site-packages/` — wheels are
    just zips; use `zip` crate
  - Write `.dist-info` as-is (wheels already contain it); generate
    `RECORD`/`INSTALLER` handling pragmatically — document what's stubbed
  - Parallel downloads with `tokio` tasks + progress via `indicatif`
- sdist support may be stubbed with a clear "not yet supported" error

## Out of scope

- Editable installs, `pip`-style `setup.py` builds
- Uninstall command
- Global cache (next prompt) — install directly first

## Acceptance criteria

- [ ] `pyspace lock && pyspace sync` on a test project installs a real package
      (e.g., `certifi` or `six`) importable inside `.venv`
- [ ] Lockfile round-trips deterministically
- [ ] Hash mismatch on download → hard error
- [ ] `cargo clippy -- -D warnings` and `cargo test` clean
