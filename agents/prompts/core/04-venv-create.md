# STATUS: pending

# Prompt 04 — Virtual environment creation

## Goal

`pyspace venv` creates a virtualenv at `.venv/` in the project root using a
discovered interpreter, and records which interpreter was used.

## Scope

- `src/venv/mod.rs`:
  - `create_venv(project_root, interpreter) -> Result<Venv>`
  - Invoke `<python> -m venv <path>` as the initial implementation (native
    venv creation without pip bootstrap can come later)
  - `--without-pip`, `--seed` style flags if trivial via `venv` module args
  - Write `.venv/pyvenv.cfg` check / record interpreter path + version in
    `pyproject.toml [tool.pyspace]` or a small `.pyspace/` state file —
    document choice
  - `pyspace venv --python <path|version>` selection logic
- Idempotent: refuse to clobber an existing `.venv` unless `--clear`

## Out of scope

- Activating shells, `pyspace shell`
- Relocatable/virtualenv-free environments
- Site-packages introspection beyond basics

## Acceptance criteria

- [ ] `pyspace venv` creates a working `.venv` (verify `python -c 'import sys'`
      inside it reports the venv)
- [ ] Second run without `--clear` errors cleanly; with `--clear` recreates
- [ ] Typed errors for missing interpreter / failed `venv` module
- [ ] `cargo clippy -- -D warnings` clean
