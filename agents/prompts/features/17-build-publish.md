# STATUS: spec only — not implemented

# Prompt 17 — build and publish

## Goal

Let pyspace build a project's distributables (sdist + wheel) and upload
them to an index, completing the package lifecycle without pip/build.

## Scope

- `pyspace build [--sdist] [--wheel] [--out-dir <dir>]`:
  - Read `[build-system] requires`/`build-backend` from pyproject.toml.
  - Reuse `src/build.rs` machinery: `ensure_build_env` installs the
    backend into an isolated cached env, then invoke
    `prepare_metadata_for_build_wheel` / `build_sdist` /
    `build_wheel` hooks in a subprocess (the venv python with the build
    env's site-packages on `PYTHONPATH`, same as sdist installs today).
  - Default `setuptools.build_meta:__legacy__` fallback when
    `[build-system]` is absent.
  - Output to `dist/` by default; print artifact paths + sha256.
- `pyspace publish [--repository <name>] [--dry-run]`:
  - Upload `dist/` artifacts to PyPI (or `[tool.pyspace] index-url`)
  - Auth via `PYPI_TOKEN`/`PYPI_USERNAME`+`PYPI_PASSWORD` env vars or
    `~/.config/pyspace/credentials.toml`; never store tokens in the repo.
  - `--dry-run` prints the upload plan without network writes.
- Tests: pure functions for artifact naming, credential resolution,
  upload-plan construction.

## Open questions

- Trusted-publishing (OIDC) support — defer; token auth first.
- Whether `build` should also verify the wheel installs cleanly into a
  fresh venv (uv does `pip install dist/*.whl` style checks optionally).

## Out of scope

- `pyspace init` generating `[build-system]` (decide separately)
- Namespace packages, twine-compatible `.pypirc` parsing beyond the
  simple credentials file above
