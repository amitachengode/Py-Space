# STATUS: pending

# Prompt 05 — PyPI index client

## Goal

An async client that talks to PyPI (JSON API + simple index) to fetch package
metadata: available versions, files (wheels/sdists), requires-python, and
dependency metadata (`Requires-Dist`).

## Scope

- `src/pypi/mod.rs`:
  - `PyPiClient` over `reqwest` + `tokio`, base URL configurable
    (`PYPI_INDEX_URL` / `--index-url` support for mirrors like
    `https://pypi.org/simple`)
  - `fetch_metadata(name) -> PackageMetadata` via JSON API
    (`pypi.org/pypi/{name}/json`) with fallback to simple index HTML parsing
    if JSON fails
  - `list_files(name, version) -> Vec<DistFile>` (filename, url, hashes,
    requires-python)
  - User-Agent header set to `pyspace/<version>`
  - Respect `PIP_INDEX_URL`-style env conventions where sensible
- Typed errors: network, 404 (package not found), parse errors

## Out of scope

- Dependency resolution (next prompt)
- Authentication/private indexes (basic auth header support is fine to stub)
- Caching (later prompt)

## Acceptance criteria

- [ ] Unit tests for parsing JSON responses and simple-index HTML fixtures
      (no live network in tests)
- [ ] `#[ignore]`d live test hitting real PyPI, manually verified once
- [ ] Timeout + retry-with-backoff on transient failures
- [ ] `cargo clippy -- -D warnings` and `cargo test` clean
