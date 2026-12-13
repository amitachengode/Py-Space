# Rust conventions for Py-Space

## Toolchain

- Stable Rust, edition 2021 (move to 2024 when the toolchain is stable in CI)
- `cargo fmt` and `cargo clippy` must pass before any task is considered done
- No `unsafe` unless absolutely necessary and documented

## Crate structure

- Start as a **single binary crate**. Only split into a workspace when a module
  genuinely needs to be a library (e.g., for integration tests or reuse).
- Module layout mirrors the planned `src/` tree in `agents/rules/core/project.md`.

## Error handling

- Library-style modules: define typed errors with `thiserror`.
- `main.rs` / CLI layer: use `anyhow` for ergonomic top-level errors, convert
  typed errors at the boundary.
- Never `unwrap()`/`expect()` in code paths reachable from user input; reserve
  them for invariants and tests.

## Async vs sync

- Use `tokio` for anything doing network I/O (PyPI index, downloads).
- CPU-bound or filesystem-light work (TOML parsing, resolution logic) can be
  sync; keep async boundaries clean — don't make everything async by default.

## CLI conventions

- All user-facing commands go through `clap` derive structs in `cli.rs`.
- Follow uv-style UX: terse flags, sensible defaults, `--verbose` for detail.
- Progress/spinners via `indicatif`; structured logs via `tracing`.

## Testing

- Unit tests inline (`#[cfg(test)]`) for pure logic (resolution, parsing).
- Integration tests in `tests/` for CLI behavior; use tempdirs, never touch the
  real user environment.
- Network-dependent tests must be marked `#[ignore]` or gated behind a feature;
  CI must pass offline.

## Gotchas

- The root `.gitignore` is Python-flavored and contains `venv/`, `env/` —
  these match **any** directory with that name, including `src/venv/`.
  Negations for `src/` module dirs live at the bottom of `.gitignore`.
  When adding a new `src/` submodule, run `git check-ignore -v src/<mod>/`
  before committing.

## Dependencies

- Prefer versions published at least 7 days ago; pin exact versions in
  `Cargo.toml` for reproducibility until the project matures.
- Add dependencies via `cargo add`, not by hand-editing `Cargo.toml`.
