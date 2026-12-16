# Command reference

Global flags: there are no global CLI flags; verbosity is controlled by
`RUST_LOG` (e.g. `RUST_LOG=debug pyspace sync`). `PYPI_INDEX_URL` overrides
the package index for all commands that talk to PyPI.

## `pyspace init [name]`

Scaffold a project: writes `pyproject.toml` (PEP 621),
`.python-version`, a starter `src/main.py` (not overwritten if present),
and ensures the managed `.gitignore` block exists. Refuses to
overwrite an existing `pyproject.toml`. `name` defaults to the current
directory name.

```sh
pyspace init my-api
```

## `pyspace show`

Print project name, version, root, manifest path, configured Python, and
all dependency groups (`dependencies`, `optional-dependencies`,
`dev-dependencies`). Must be run inside a project.

## `pyspace python [install <spec>] [use <spec>]`

Bare `pyspace python` lists discovered interpreters (version,
implementation, path) and which one is currently selected. Discovery
covers PATH (`python3`, `python`, `python3.x`), `~/.pyenv/versions/*`,
uv's Python directory, and pyspace-managed installs.

- `python install <spec>` — download a standalone CPython build from
  [python-build-standalone](https://github.com/astral-sh/python-build-standalone)
  into `~/.local/share/pyspace/python/` (`$XDG_DATA_HOME` aware).
  Spec is `3`, `3.12`, or `3.12.1`; the newest matching release is used.
  Re-running for an installed version is a no-op. Linux x86_64/aarch64
  and macOS arm64/x86_64 supported; Windows is not yet.
- `python use <spec>` — pin the project by writing `.python-version`
  (`major.minor`) after verifying a matching interpreter exists. Errors
  with a hint to `python install` when nothing matches.

Selection precedence everywhere: explicit spec (`--python` flag or
`[tool.pyspace] python`) → `PYSPACE_PYTHON` → `.python-version` →
highest version.

## `pyspace venv [--python <spec>] [--clear]`

Create `.venv` using `python -m venv --without-pip` (no pip inside —
pyspace installs wheels itself). Fails if `.venv` already exists unless
`--clear` is passed, which deletes and recreates it. Afterwards the
managed `.gitignore` block is ensured.

## `pyspace add <requirement> [--dev] [--dry-run]`

Add a PEP 508 requirement string (e.g. `requests>=2.31`,
`httpx; python_version >= "3.10"`) to `pyproject.toml` — preserving your
formatting — then re-lock and sync. `.venv` is created automatically if
missing. `--dev` targets `[tool.pyspace] dev-dependencies`. `--dry-run`
validates the requirement and reports what would happen without touching
anything; if locking or syncing fails the manifest edit is rolled back.

## `pyspace remove <name>`

Remove matching entries from `dependencies`/`dev-dependencies` (matched by
normalized name), then re-lock and sync. `.venv` is created automatically
if missing. Packages no longer in the lockfile are uninstalled from `.venv`.

## `pyspace lock [--upgrade]`

Resolve all dependencies against PyPI (honoring markers, `requires-python`,
and version specifiers) and write `pyspace.lock`. Does not touch `.venv`.
`--upgrade` is accepted for forward compatibility but currently has no
effect — `lock` always resolves to the newest compatible versions.

## `pyspace sync [--dry-run]`

Install everything pinned in `pyspace.lock` into `.venv`, then uninstall
anything installed that is no longer locked. `.venv` is created
automatically if missing (`--dry-run` never creates one). Packages with no
wheel are built from their sdist via PEP 517 (see
[how-it-works](how-it-works.md#sdist-builds)). `--dry-run` lists what would
be installed.

## `pyspace run [command] [args...]`

Run any command with `.venv/bin` first on `PATH` and `VIRTUAL_ENV` set —
`.venv` is created automatically if missing. Console scripts installed by
packages work directly, and the child exit code is propagated.

With no command, runs the project entry point `src/main.py` with the
project interpreter:

```sh
pyspace run                  # runs src/main.py
pyspace run python script.py
pyspace run pytest -x
```

## `pyspace info <package>`

Show metadata from PyPI: version count, newest releases with file counts
and `requires-python` ranges, and `Requires-Dist` for the latest version.
`--index-url <url>` overrides the index (the `PYPI_INDEX_URL` env var is
also honored by all index access).

## `pyspace cache clean | status`

Manage `~/.cache/pyspace` (`$XDG_CACHE_HOME/pyspace` when set):

- `status` — wheel count, total entries, size
- `clean` — delete the whole cache (wheels, metadata, build envs)
