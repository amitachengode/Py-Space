# STATUS: pending

# Prompt 10 — `pyspace run`

## Goal

`pyspace run <cmd>` executes a command inside the project environment — the
`.venv`'s bin dir on PATH, correct `VIRTUAL_ENV`/`PYTHONHOME`-style env, and
project context.

## Scope

- Resolve project root + `.venv`; error clearly if no venv (suggest
  `pyspace venv && pyspace sync`)
- Spawn child process with:
  - `PATH` prefixed with `.venv/bin`
  - `VIRTUAL_ENV` set, `PYTHONNOUSERSITE` maybe
  - Inherit rest of environment
- `pyspace run python ...`, `pyspace run pytest`, bare `pyspace run` →
  interactive shell (document if deferred)
- Exit code passthrough

## Out of scope

- `pyspace shell` activation scripts for user's interactive shell
- `pyproject.toml [tool.pyspace] scripts` task runner (future prompt)

## Acceptance criteria

- [ ] `pyspace run python -c 'import sys; print(sys.prefix)'` prints `.venv`
      path
- [ ] `pyspace run <installed-console-script>` works (e.g., a package that
      ships an entry point)
- [ ] Child exit codes propagate
- [ ] Missing venv → actionable error message
- [ ] `cargo clippy -- -D warnings` clean
