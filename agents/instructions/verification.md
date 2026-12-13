# Verification commands

Run these before marking any prompt done. All must pass.

```sh
cargo fmt --check          # formatting
cargo clippy -- -D warnings  # lints (warnings are errors)
cargo test                 # unit + integration tests
cargo build --release      # optional, for perf-sensitive changes
```

## Environment notes

- Tests must run **offline** — no live PyPI calls except `#[ignore]`d tests.
- Use `tempfile`/`tempdir` for any filesystem fixtures; never touch the real
  `~/.venv`, `~/.cache/pyspace`, or user Python environments in tests.
- If a test needs a real Python interpreter, discover it via the same
  `src/python` module used in production — do not hardcode paths.

## When verification fails

1. Reproduce the failure minimally.
2. Fix root cause, not symptoms.
3. Re-run the full suite — a fix in one module can break another.
4. If the failure is pre-existing (unrelated to your diff), note it in the
   summary and confirm with `git stash` that it fails on a clean tree.
