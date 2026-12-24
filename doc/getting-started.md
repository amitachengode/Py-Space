# Getting started

## Install

Py-Space is not published to crates.io yet. Grab a prebuilt binary from the
[tagged releases](https://github.com/amitachengode/Py-Space/releases), or
build from source (stable Rust, edition 2024):

```sh
cargo install --git https://github.com/amitachengode/Py-Space.git
# or, from a checkout:
git clone https://github.com/amitachengode/Py-Space.git && cd Py-Space
cargo build --release
# binary lands in target/release/pyspace — put it on your PATH
```

For development, `cargo run -- <args>` works from the repo root.

## Your first project

```sh
mkdir myproject && cd myproject
pyspace init                  # pyproject.toml + .python-version + .gitignore + src/main.py
pyspace python                # see discovered interpreters + selection
pyspace venv                  # create .venv
pyspace add requests          # add a dep: edits manifest, locks, syncs
pyspace run python -c "import requests; print(requests.__version__)"
```

That is the whole loop: **edit manifest → lock → sync → run**.

## Day-to-day workflow

```sh
pyspace add httpx              # add + re-lock + install
pyspace add pytest --dev       # dev dependency ([tool.pyspace] dev-dependencies)
pyspace add ./local-pkg        # local path dep (or git+https://… for git)
pyspace remove httpx           # remove + re-lock + sync (uninstalls)
pyspace lock                   # re-resolve and rewrite pyspace.lock only
pyspace sync                   # install exactly what the lockfile says
pyspace sync --locked          # sync, but fail if the lockfile is stale
pyspace run pytest             # run any command inside .venv
pyspace run                    # or run the project entry point src/main.py
pyspace run --with rich python -c "import rich; print(rich.__version__)"  # cached ephemeral env
pyspace run script.py          # PEP 723 inline metadata script
pyspace tool run black --check .  # isolated CLI tool
pyspace tree                   # show the locked dependency graph
pyspace outdated               # see which packages have newer versions
pyspace upgrade httpx          # bump one package (and its deps) to latest
pyspace export                 # emit a requirements.txt pin list
pyspace activate               # print shell exports for .venv
pyspace shell                  # interactive shell inside .venv
pyspace which                  # which interpreter was picked, and why
pyspace info requests          # inspect a package on PyPI
pyspace cache status           # inspect ~/.cache/pyspace
pyspace build                  # build sdist + wheel into dist/
pyspace build --binary         # standalone executable in dist/binaries/
pyspace publish --dry-run      # preview an upload before publishing
```

## Building and publishing

Once your project is ready to distribute, build both artifacts from your
`[build-system]` backend, inspect the upload plan, then publish:

```sh
pyspace build                  # dist/<name>-<version>.tar.gz + .whl
pyspace build --sdist          # one artifact only
pyspace publish --dry-run      # shows files, types, sha256 — no network
PYPI_TOKEN=pypi-... pyspace publish
```

For TestPyPI, pass
`--repository https://test.pypi.org/legacy/`. Credentials can also come
from per-index `[[index]]` entries in
`~/.config/pyspace/credentials.toml` (used for both index access and
publish). See
[command reference](commands.md#pyspace-publish---repository-url---dry-run)
for the full flag list and credential precedence.

For a user-facing executable instead of a wheel, use the standalone
binary build:

```sh
pyspace build --binary                              # dist/binaries/<name>-<version>/
pyspace build --binary --mode onefile --archive --checksum
pyspace build --binary --entry src/cli.py --dry-run  # preview commands
```

The artifact name comes from `[project] name`/`version` (no extra config
table). If PyInstaller or Nuitka is missing from `.venv`, pyspace installs
it automatically (`--no-auto-install` disables this). The archive is
`.tar.gz` on Unix and `.zip` on Windows, with `SHA256SUMS` when
`--checksum` is passed. See
[command reference](commands.md#pyspace-build---binary) for all flags and
backend notes.

## Choosing a Python

`pyspace venv` picks an interpreter in this order:

1. Explicit spec — `pyspace venv --python 3.12` or `[tool.pyspace] python`
   in `pyproject.toml`
2. `PYSPACE_PYTHON` environment variable (a path or spec like `3.12`)
3. `.python-version` file in the project
4. The selected default: CPython, highest version found

Need a version that isn't installed? pyspace can fetch standalone
builds itself:

```sh
pyspace python install 3.12    # download into ~/.local/share/pyspace/python
pyspace python use 3.12        # pin this project via .python-version
pyspace venv --clear           # recreate .venv on the pinned version
```

`pyspace venv --clear` recreates the environment from scratch.

## Where things live

| Path | Contents |
| --- | --- |
| `pyproject.toml` | PEP 621 manifest + `[tool.pyspace]` settings |
| `pyspace.lock` | Resolved pins + distribution files (TOML, v1) |
| `.python-version` | Interpreter spec for `init`/`venv` |
| `.venv/` | The project virtualenv (`--without-pip`) |
| `~/.cache/pyspace/` | Global cache: wheels, index metadata, build envs, ephemeral envs, gitignore registry (`.gitignore` package rules fetched via `pyspace gitignore sync`) |
| `~/.local/share/pyspace/python/` | Managed interpreters (`python install`) |
| `~/.config/pyspace/config.toml` | Global config, incl. per-package gitignore rules |
| `.gitignore` | Managed `# >>> managed by pyspace ... >>>` block (see below) |

`.venv/`, `__pycache__/`, `*.py[cod]`, `*.egg-info/` and common
tool caches are covered automatically by the managed block that
`pyspace init` always scaffolds (even before `git init`) and that `venv`,
`sync`, and `add` maintain — your own `.gitignore` lines are preserved.
Per-package rules (e.g. `.env` for `python-dotenv`) are fetched from the
remote registry and cached under `~/.cache/pyspace/registry/gitignore`;
nothing is bundled in the binary, so run `pyspace gitignore sync` if the
cache is missing/offline.
