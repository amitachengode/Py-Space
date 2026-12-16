# Getting started

## Install

Py-Space is not yet published to crates.io. Build it from source:

```sh
git clone <repo-url> pyspace && cd pyspace
cargo build --release
# binary lands in target/release/pyspace — put it on your PATH
```

For development, `cargo run -- <args>` works from the repo root.

## Your first project

```sh
mkdir myproject && cd myproject
pyspace init                  # pyproject.toml + .python-version + src/main.py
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
pyspace tree                   # show the locked dependency graph
pyspace outdated               # see which packages have newer versions
pyspace upgrade httpx          # bump one package (and its deps) to latest
pyspace export                 # emit a requirements.txt pin list
pyspace activate               # print shell exports for .venv
pyspace shell                  # interactive shell inside .venv
pyspace which                  # which interpreter was picked, and why
pyspace info requests          # inspect a package on PyPI
pyspace cache status           # inspect ~/.cache/pyspace
```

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
| `~/.cache/pyspace/` | Global cache: wheels, index metadata, build envs |
| `~/.local/share/pyspace/python/` | Managed interpreters (`python install`) |
| `~/.config/pyspace/config.toml` | Global config, incl. per-package gitignore rules |
| `.gitignore` | Managed `# >>> pyspace >>>` block (see below) |

`.venv/`, `__pycache__/`, `*.py[cod]`, `*.egg-info/` and common
tool caches are covered automatically by the managed block that `init`,
`venv`, and `sync` maintain — your own `.gitignore` lines are preserved.
