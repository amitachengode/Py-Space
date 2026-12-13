# STATUS: pending

# Prompt 08 — Global package cache

## Goal

Add a global on-disk cache (uv-style) so repeated installs across projects are
fast and offline-friendly.

## Scope

- `src/cache/mod.rs`:
  - Cache root: `$XDG_CACHE_HOME/pyspace` or `~/.cache/pyspace`
  - Layout: `wheels/{name}/{version}/{file}` + `metadata/{name}.json` with
    TTL or version-based invalidation
  - `pyspace cache clean` command
- Wire into install path: check cache before downloading; populate after
  successful download + hash verification
- Metadata caching with sane TTL (e.g., 5 min fresh, stale-while-revalidate
  optional)

## Out of scope

- Cache size management / LRU eviction (nice-to-have, document as future)
- Sharing cache format with uv/pip

## Acceptance criteria

- [ ] Second `pyspace sync` of same package performs zero network downloads
      (verify via logs/`--verbose`)
- [ ] `pyspace cache clean` empties cache
- [ ] Corrupt cache entries detected (hash check) and re-fetched
- [ ] `cargo clippy -- -D warnings` and `cargo test` clean
