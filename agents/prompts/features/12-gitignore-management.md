# STATUS: pending

# Prompt 12 — .gitignore management for Python artifacts

## Goal

Ensure the project's `.gitignore` always covers artifacts pyspace (and Python
generally) produce, so users never accidentally commit `.venv`,
`__pycache__`, or lock/cache dirs.

## Scope

- `src/gitignore.rs` (or extend `src/project`):
  - `ensure_entries(project_root) -> Vec<String>` — idempotently append any
    missing entries from a canonical list:
      - `.venv/`
      - `__pycache__/`
      - `*.py[cod]`
      - `.pyspace/` (pyspace state dir — decide: ignore or commit? document)
      - `*.egg-info/`
      - `.pytest_cache/`, `.mypy_cache/`, `.ruff_cache/` (common tool caches —
        include the ones we consider standard; keep list minimal and documented)
  - Preserve existing `.gitignore` content and comments; append under a
    managed marker block:
    ```
    # >>> pyspace >>>
    ...entries...
    # <<< pyspace <<<
    ```
    so re-runs update the block in place instead of duplicating entries.
  - Never remove or reorder user content outside the managed block.
- Wire-in points:
  - `pyspace init` — write `.gitignore` with the block if absent
  - `pyspace venv` — ensure `.venv/` covered after creation
  - `pyspace sync`/`add`/`remove` — ensure full list (they create caches)
- Unit tests: tempdir `.gitignore` fixtures — absent file, existing content,
  re-run idempotency, marker block update.

## Out of scope

- Per-package ignore rules — packages don't ship .gitignore requirements;
  the canonical Python artifact list above is what we manage
- Global gitignore (`core.excludesFile`) — project-local only
- `.gitignore` templating beyond the managed block

## Acceptance criteria

- [ ] Fresh `pyspace init && pyspace venv` → `.gitignore` contains managed
      block covering `.venv/`, `__pycache__/`, `*.py[cod]`
- [ ] Re-running any wired command does not duplicate entries
- [ ] User's own `.gitignore` lines/comments are preserved byte-for-byte
      outside the block
- [ ] Removing entries inside the managed block → they are re-added on next run
- [ ] `cargo clippy -- -D warnings` and `cargo test` clean
