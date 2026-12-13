# Testing instructions

## Test layers

| Layer | Location | Purpose |
| --- | --- | --- |
| Unit | `#[cfg(test)] mod tests` inline | Pure logic: parsing, resolution, version matching, path handling |
| Integration | `tests/*.rs` | CLI behavior end-to-end (`pyspace init`, `show`, etc.) via `assert_cmd`/`predicates` or manual spawn |
| Live/manual | `#[ignore]`d tests | Real PyPI, real interpreters — run by hand, never in CI |

## Hard rules

1. **Offline by default.** `cargo test` must pass with no network. Any test
   needing PyPI or a download is `#[ignore]` with a comment saying why and how
   to run it (`cargo test -- --ignored <name>`).
2. **No real user state.** Never write to the actual `~/.venv`,
   `~/.cache/pyspace`, or the developer's Python environments. Use
   `tempfile::tempdir()` for all filesystem fixtures.
3. **No hardcoded interpreter paths.** Get interpreters through
   `src/python` discovery so tests work on any machine.
4. **Determinism.** Tests must not depend on wall-clock time, network
   latency, or filesystem ordering. Sort before asserting on collections.
5. **Assert behavior, not implementation.** Prefer asserting on outputs,
   error variants, and filesystem results over internal call sequences.

## Mocking strategy

- Define traits at module boundaries for anything external:
  - `MetadataSource` (PyPI) — mock returns fixture JSON/HTML
  - `Interpreter` discovery — inject candidate list in tests
  - Process spawning (`python -m venv`) — behind a trait or test only the
    pure parts; shell-out paths get `#[ignore]`d integration tests
- Keep mocks minimal — a `HashMap`-backed fake is fine; don't build a
  framework.

## Fixtures

- Small inline strings/`include_str!` files under `tests/fixtures/` for:
  - representative `pyproject.toml` files
  - PyPI JSON responses, simple-index HTML
  - wheel zip structures (can be built in-test with the `zip` crate)
- Name fixtures after what they exercise: `pyproject-full.toml`,
  `pypi-requests.json`.

## Coverage expectations (per prompt)

- Every prompt's acceptance criteria define the minimum: parsing edge cases,
  error paths (not just happy path), and at least one test proving the
  feature's core behavior.
- Error cases matter: missing manifest, malformed TOML, unknown package,
  conflicting deps — each needs a test asserting the typed error.

## Commands

```sh
cargo test                    # everything except #[ignore]d
cargo test -- --ignored       # live tests (manual only)
cargo test <filter>           # single test/module
cargo test --doc              # doc tests if we add them
```

## When a test can't be written

If a behavior genuinely can't be tested offline (e.g., real venv creation),
say so in the prompt summary and cover the pure logic around it instead.
Do not fake coverage with tests that assert nothing.
