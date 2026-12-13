# STATUS: pending

# Prompt 09 — `pyspace add` / `pyspace remove`

## Goal

User-facing dependency management: `pyspace add <pkg>[@<spec>]` resolves,
updates `pyproject.toml`, re-locks, and syncs; `pyspace remove` does the
inverse.

## Scope

- Extend CLI commands in `cli.rs`
- `add`:
  - Parse requirement spec (reuse PEP 508 parser from resolver)
  - Write into `[project.dependencies]` (or dev group with `--dev` →
    `[dependency-groups]` or `[tool.pyspace.dev-dependencies]` — pick per
    current manifest conventions, document)
  - Re-resolve, update lockfile, sync into `.venv`
  - `--dry-run` flag showing what would change
- `remove`: drop from manifest, re-lock, sync (uninstall step may reuse
  installer's removal of dist-info dirs — minimal viable)
- Friendly output: table of added/removed/changed packages

## Out of scope

- `pyspace upgrade` / version bumping UX polish
- Interactive prompts

## Acceptance criteria

- [ ] `pyspace add requests` on fresh project → importable in `.venv`,
      `pyproject.toml` + lockfile updated
- [ ] `pyspace remove requests` → gone from manifest, lock, site-packages
- [ ] `--dry-run` changes nothing on disk
- [ ] `cargo clippy -- -D warnings` clean
