# STATUS: done

# Prompt 15 — install and switch Python versions

## Goal

Let users install standalone CPython builds managed by pyspace and pin
a project to a specific version — no system packages or pyenv required.

## Scope

- `src/python/install.rs` (new):
  - Install root: `$XDG_DATA_HOME/pyspace/python` or
    `~/.local/share/pyspace/python`.
  - `install(spec)` — spec is `major`, `major.minor`, or
    `major.minor.patch`. Resolves the latest matching release from
    `astral-sh/python-build-standalone` (GitHub releases API), picks the
    `install_only.tar.gz` asset for the host target
    (`x86_64/aarch64-unknown-linux-gnu`, `aarch64/x86_64-apple-darwin`;
    Windows unsupported → clear error), downloads with a progress bar,
    extracts, and moves `python/` into `<install_root>/cpython-<ver>/`.
  - `list_installed()` — scan install root, query each `bin/python3`.
- `src/python/mod.rs`: `discover()` also scans the install root
  (`*/bin/python3`), so managed interpreters participate in normal
  selection (`PYSPACE_PYTHON` → `[tool.pyspace] python` →
  `.python-version` → highest version).
- `src/cli.rs` + `src/main.rs`:
  - `pyspace python` (bare) — unchanged: list interpreters + selection.
  - `pyspace python install <spec>` — install a standalone build.
  - `pyspace python use <spec>` — pin the project: write
    `.python-version` (`major.minor`) after verifying a matching
    interpreter exists.
- Tests: spec parsing, asset-name matching (pure functions).

## Out of scope

- PyPy/other implementations — CPython only for now
- `python uninstall` / `python list` subcommand (bare `python` lists)
- Pre-release Python versions, debug builds, free-threaded variants
- Windows support (error message only)

## Acceptance criteria

- [x] `pyspace python install 3.12` downloads, extracts, and the new
      interpreter appears in `pyspace python`
- [x] `pyspace python use 3.12` writes `.python-version`; `pyspace venv`
      then builds `.venv` with that interpreter
- [x] Repeat `install` of an already-installed version is a no-op or
      clearly reported
- [x] `cargo clippy -- -D warnings` and `cargo test` clean
