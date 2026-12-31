[← Docs Index](./README.md) · [Root README](../README.md)

# Getting started

This guide takes you from a clean machine to a working `pyspace` project and
shows the commands you will use every day. For exact flags and defaults, see
the [command reference](commands.md). For project and cache file formats, see
[project files](project-files.md).

## Install

Prebuilt `pyspace` binaries are attached to each
[tagged release](https://github.com/amitachengode/Py-Space/releases) for:

- Linux: `x86_64`, `aarch64`
- macOS: Apple Silicon (`arm64`), Intel (`x86_64`)
- Windows: `x86_64`

Standalone installs can update with `pyspace self update` (see
[Self-update](commands.md#pyspace-self-update)). Package-manager installs
(Homebrew, Cargo, Scoop, winget, system packages) are detected and left to
that package manager unless you pass `--force`.

`pyspace` is not published on crates.io. To build and install from a checkout
(stable Rust, edition 2024):

```sh
git clone https://github.com/amitachengode/Py-Space.git
cd Py-Space
cargo install --path .            # installs into ~/.cargo/bin
# or build without installing:
cargo build --release             # binary at target/release/pyspace
```

For development, run `cargo run -- <args>` from the repository root.

## Your first project

```sh
mkdir myproject
cd myproject
pyspace init                      # writes files into the current directory
pyspace add requests              # edit manifest, write lockfile, install .venv
pyspace run python -c "import requests; print(requests.__version__)"
pyspace run                       # runs src/main.py with the project interpreter
```

`pyspace init [name]` always scaffolds the **current directory**; it does not
create a subdirectory. The optional `name` becomes `[project] name` in
`pyproject.toml` (default: the current directory name, falling back to
`project`). It refuses to run if `pyproject.toml` already exists, and it never
overwrites an existing `.python-version` or `src/main.py`.

A fresh `pyspace init` writes:

```text
myproject/
├── pyproject.toml      # [project] metadata with requires-python = ">=3.9"
├── .python-version     # selected interpreter's major.minor (fallback 3.12)
├── .gitignore          # managed pyspace block
└── src/
    └── main.py         # starter "Hello from pyspace!" entry point
```

`init` does not create `.venv`, a lockfile, or a git repository. The first
`pyspace add`, `pyspace sync`, `pyspace venv`, or `pyspace run --group`
creates `.venv` as needed.

That is the core loop: **edit manifest → lock → sync → run**.

## Daily workflow

```sh
pyspace add httpx                 # add a runtime dependency, re-lock, sync
pyspace add pytest --dev          # dev dependency (legacy dev-dependencies)
pyspace add ./local-pkg           # local path dependency
pyspace add git+https://github.com/org/repo.git
pyspace remove httpx              # remove, re-lock, uninstall from .venv
pyspace lock                      # re-resolve and rewrite pyspace.lock only
pyspace sync                      # install exactly what pyspace.lock selects
pyspace sync --locked             # CI-style: fail if the lockfile is stale
pyspace run pytest -x             # run a command with .venv/bin first on PATH
pyspace run                       # run src/main.py with .venv's Python
pyspace run python script.py      # run an ordinary Python file
pyspace tree                      # show the locked dependency graph
pyspace outdated                  # compare locked versions with the index
pyspace upgrade httpx             # float httpx and its deps; keep others pinned
pyspace export                    # print requirements.txt-compatible pins
pyspace which                     # selected interpreter + .venv sync state
pyspace info requests             # inspect package metadata on PyPI
```

`add` preserves your `pyproject.toml` comments and formatting. If locking or
syncing fails, the manifest and lockfile edits are rolled back. Re-adding a
package replaces its specifier in place rather than duplicating it. `remove`
is a no-op when the package is not declared.

### Isolated runs

For occasional extras or tools you do not want in the project manifest:

```sh
# Extra packages in a cached ephemeral environment
pyspace run --with rich python -c "import rich; print(rich.__version__)"

# Standalone CLI tool in its own cached environment
pyspace tool run black --check .

# PEP 723 inline-metadata script
pyspace run scripts/report.py arg1 arg2
```

- `run --with <pkg>` never edits `pyproject.toml` or `pyspace.lock`. Inside a
  project it includes the project's selected dependencies plus the extra
  package(s); outside a project it works standalone.
- A PEP 723 script needs an existing `.py` file whose first metadata block is
  `# /// script` with `dependencies` and/or `requires-python`. pyspace
  selects a compatible interpreter and caches the environment. Without PEP
  723 metadata or `--with`, `pyspace run script.py` tries to execute
  `script.py` as a command, so use `pyspace run python script.py` for regular
  scripts.
- `tool run` accepts a package requirement (for example `black==24.10.0`) or
  a local path. It finds the package's console script (or its sole
  non-virtualenv executable) and runs it in a cached environment.

## Dependency groups

`pyspace` supports PEP 735 `[dependency-groups]` plus legacy
`[tool.pyspace] dev-dependencies`:

```toml
[dependency-groups]
dev = ["pytest>=8", { include-group = "lint" }]
lint = ["ruff"]
```

- `dev` is the default group for `sync`, `run --with`, `tree`, and `export`.
  It combines legacy `dev-dependencies` with the PEP 735 `dev` group.
- `lock` resolves **all** declared groups (and regular `dependencies`), so
  any group can be selected later without re-locking.
- `--group <name>` is repeatable on `sync`, `run`, `tree`, and `export`.
- `--no-default-groups` omits the implicit `dev` group.
- Unknown groups and `include-group` cycles are errors.
- `[project.optional-dependencies]` is parsed and shown by `pyspace show`,
  but is not currently selectable for install.

`pyspace add --dev` writes legacy `[tool.pyspace] dev-dependencies`, not a
PEP 735 group.

## Choosing a Python

Bare `pyspace python` lists discovered interpreters and the selected one.
Discovery scans `PATH` (`python3`, `python`, and `python3.x` entries),
`~/.pyenv/versions/*`, uv's Python directory
(`~/.local/share/uv/python/*`), and pyspace-managed installs under
`$XDG_DATA_HOME/pyspace/python` (default `~/.local/share/pyspace/python`).

Selection precedence:

1. An explicit spec: `--python` on commands that accept it (`venv`, `build`)
   or `[tool.pyspace] python` in `pyproject.toml`
2. `PYSPACE_PYTHON` (an interpreter path or version spec such as `3.12`)
3. `.python-version` in the project
4. The highest-versioned CPython found, then the highest-versioned
   interpreter of any implementation

Only Python 3 interpreters are considered.

Need a version that is not installed? pyspace can download standalone CPython
builds from `python-build-standalone`:

```sh
pyspace python install 3.12      # Linux x86_64/aarch64 or macOS x86_64/arm64
pyspace python use 3.12          # verify an interpreter matches, pin .python-version
pyspace venv --clear             # recreate .venv with the pinned interpreter
```

Managed Python installs are currently unsupported on Windows. `pyspace python
use <spec>` writes `major.minor` to `.python-version` in the nearest project
root (or the current directory if none) and warns if an existing `.venv` uses
a different interpreter; the next `sync`/`run`/`venv` recreates `.venv`
automatically. `pyspace python uninstall <spec>` removes only pyspace-managed
installs and warns if the current `.venv` points into a removed install.

`pyspace which` shows the selected interpreter, the precedence source that
chose it, and whether `.venv` matches (`in sync`, `MISMATCH`, `unreadable`, or
`none yet`).

## Building and publishing

Build distributions through your project's PEP 517 build backend, inspect the
upload plan, then upload:

```sh
pyspace build                    # sdist + wheel in dist/
pyspace build --sdist            # sdist only
pyspace build --wheel            # wheel only
pyspace publish --dry-run        # files, types, sha256 — no credentials/network
PYPI_TOKEN=pypi-... pyspace publish
```

For TestPyPI, pass `--repository https://test.pypi.org/legacy/`. Credentials
can come from `PYPI_TOKEN`, `PYPI_USERNAME` + `PYPI_PASSWORD`, or indexed
entries in `~/.config/pyspace/credentials.toml`. See
[Publishing and credentials](project-files.md#global-config-and-credentials)
and [`pyspace publish`](commands.md#pyspace-publish).

For a user-facing executable instead of a wheel:

```sh
pyspace build --binary                              # dist/binaries/<name>-<version>/
pyspace build --binary --mode onefile --archive --checksum
pyspace build --binary --entry src/cli.py --dry-run
```

The binary build uses only standard `[project] name` and `version` metadata
and the project `.venv`. PyInstaller is the default backend; Nuitka is
available with `--backend nuitka`. If the bundler is missing from `.venv`,
pyspace installs it automatically unless `--no-auto-install` is passed. The
archive is `.tar.gz` on Unix and `.zip` on Windows; `--checksum` writes
`SHA256SUMS`. See [`pyspace build --binary`](commands.md#pyspace-build---binary).

## Where things live

| Path | Contents |
| --- | --- |
| `pyproject.toml` | PEP 621 metadata + `[tool.pyspace]` settings |
| `pyspace.lock` | Resolved pins and distribution files (commit it) |
| `.python-version` | Interpreter pin (optional but recommended) |
| `.venv/` | Project virtualenv (generated, not committed) |
| `.gitignore` | Your content plus the managed pyspace block |
| `dist/` | `build` / `build --binary` output (generated) |
| `~/.cache/pyspace/` (or `$XDG_CACHE_HOME/pyspace`) | Global cache: wheels, metadata, build envs, ephemeral envs, git clones, self-update metadata |
| `~/.cache/pyspace/registry/gitignore` (or XDG equivalent) | Cached remote per-package `.gitignore` rules |
| `~/.local/share/pyspace/python/` (or `$XDG_DATA_HOME/...`) | Managed interpreters from `pyspace python install` |
| `~/.config/pyspace/config.toml` (or `$XDG_CONFIG_HOME/...`) | Global config, including `[gitignore]` patterns |
| `~/.config/pyspace/credentials.toml` | Index and publish credentials |

`PYSPACE_CACHE_DIR` overrides the global cache root. A project can set
`[tool.pyspace] cache-dir`; project operations (`lock`, `sync`, `add`,
`remove`, `run`, `tool`, `build`, and source/ephemeral work) honor
`PYSPACE_CACHE_DIR` > project `cache-dir` > global default. Top-level
`pyspace cache` commands and the gitignore registry use their own path rules
and do not honor `[tool.pyspace] cache-dir`. See
[Cache and data paths](project-files.md#cache-and-data-paths) for the full
precedence and OS fallbacks.

`.gitignore` management is enabled by default. `pyspace init` always creates
the managed block unless disabled; later `venv`, `sync`, `add`, and `remove`
maintain it in files that already exist (or in git repositories when
`create_if_missing` is true). Your own lines outside the marked block are
preserved. Package-specific rules come from project `custom` overrides, then
the cached remote registry, then an empty bundled fallback — pyspace ships
no package rules in the binary. See [`.gitignore`](project-files.md#gitignore)
for the exact layers and opt-outs.

## Next steps

- [Command reference](commands.md) — every subcommand, flag, default, and
  environment variable
- [Project files](project-files.md) — manifest, lockfile, config, credentials,
  and paths
- [How it works](how-it-works.md) — resolution, caching, installs, builds, and
  self-update internals
- [Troubleshooting](troubleshooting.md) — common failures and fixes
