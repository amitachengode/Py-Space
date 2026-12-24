# Py-Space

A fast Python project and environment manager written in Rust — inspired by
[uv](https://github.com/astral-sh/uv).

> **Personal project:** not a supported product or a drop-in replacement for
> established tools; behavior may change. See [CHANGELOG.md](CHANGELOG.md) for
> release notes.

## Install

Prebuilt binaries are attached to each
[tagged release](https://github.com/amitachengode/Py-Space/releases):
Linux (`x86_64`, `aarch64`), macOS (Apple Silicon and Intel), and
Windows (`x86_64`). Standalone binaries can self-update with
`pyspace self update` (or `pyspace update`). To build from source (stable
Rust, edition 2024):

```sh
cargo install --path .          # installs the binary into ~/.cargo/bin
# or: cargo build --release     # binary at target/release/pyspace
```

## Quickstart

```sh
pyspace init              # scaffold pyproject.toml, .python-version, .gitignore, src/main.py
pyspace add requests      # add a dependency, lock, sync into .venv
pyspace run python -c "import requests; print(requests.__version__)"
```

Direct path/git dependencies and publishing:

```sh
pyspace add ./local-pkg
pyspace add git+https://github.com/org/repo.git
pyspace build && PYPI_TOKEN=... pyspace publish
pyspace build --binary --archive --checksum   # standalone executable in dist/binaries/
```

## Commands

### Project & Dependencies

| Command | Description |
| --- | --- |
| `pyspace init` | Scaffold a new Python project |
| `pyspace add <pkg> [--dev] [--dry-run] [--no-gitignore]` | Add a dependency, lock, and sync |
| `pyspace remove <pkg> [--dry-run] [--keep-gitignore]` | Remove a dependency, re-lock, and sync |
| `pyspace lock [--upgrade] [--check] [--offline]` | Resolve dependencies and write `pyspace.lock` |
| `pyspace sync [--dry-run] [--locked] [--group <name>]... [--no-default-groups] [--offline]` | Install locked dependencies into `.venv` |
| `pyspace show` | Show the current project's manifest info |
| `pyspace tree [--dev] [--group <name>]... [--no-default-groups]` | Show the locked dependency tree |
| `pyspace export [-o <file>] [--dev] [--with-dev] [--group <name>]... [--no-default-groups] [--hashes\|--no-hashes]` | Export locked packages as a requirements.txt pin list |
| `pyspace outdated` | Show locked packages with newer versions available |
| `pyspace upgrade [pkg...]` | Upgrade dependencies to the latest compatible versions |
| `pyspace info <pkg>` | Show package metadata from the package index |

### Environments & Python

| Command | Description |
| --- | --- |
| `pyspace run [--with <pkg>]... [--group <name>]... [--no-default-groups] [cmd]` | Run a command in `.venv`, `src/main.py` with no args, or a cached ephemeral env with `--with`/PEP 723 scripts |
| `pyspace tool run <pkg> [args...]` | Run an isolated CLI tool from a cached ephemeral env |
| `pyspace venv [--python <spec>] [--clear]` | Create the project virtualenv |
| `pyspace activate` / `shell` | Print activation script / spawn a shell with `.venv` |
| `pyspace which` | Show which Python interpreter the project resolves to and why |
| `pyspace python [install/use/uninstall <spec>]` | List, install, pin, or remove interpreters |
| `pyspace completions <sh>` | Print a shell completion script |

### Packaging & Publishing

| Command | Description |
| --- | --- |
| `pyspace build [--sdist] [--wheel] [--out-dir <dir>] [--python <spec>]` | Build sdist/wheel into `dist/` via PEP 517 (auto-installs build requirements into an isolated cached env) |
| `pyspace build --binary [--entry <path>] [--backend <pyinstaller\|nuitka>] [--mode <onedir\|onefile>] [--output <dir>] [--auto-install\|--no-auto-install] [--archive] [--checksum] [--clean] [--dry-run]` | Build a standalone executable into `dist/binaries/` (auto-installs the bundler into `.venv` unless `--no-auto-install`) |
| `pyspace publish [--repository <url>] [--dry-run]` | Upload `dist/` artifacts to a package index |

### Cache, Hygiene & Updates

| Command | Description |
| --- | --- |
| `pyspace cache clean/status/dir/prune` | Manage the global package cache |
| `pyspace gitignore sync/status/apply` | Manage registry-backed per-package `.gitignore` rules |
| `pyspace self update [--check] [--channel <stable\|rc>] [--target <triple>] [--force] [--offline] [--dry-run]` | Check for, verify, and atomically apply a pyspace release update (`pyspace update` is an alias) |

## Configuration

- `[tool.pyspace]` in `pyproject.toml`: `python`, `dev-dependencies`,
  `index-url`, `cache-dir`, and `gitignore` options
  (`enabled`, `auto_update`, `create_if_missing`, `ignore_packages`, `custom`).
  Standard PEP 735 `[dependency-groups]` are also supported
  (`--group <name>` / `--no-default-groups` on `sync`, `run`, `tree`, and
  `export`; `dev` is the default group and includes legacy
  `dev-dependencies`).
- `pyspace build --binary` needs no extra configuration: artifact names come
  from `[project] name` and `version` (`<normalized-name>-<version>`, or
  `<dir-name>-0.0.0` with a warning when `version` is missing). It uses the
  project `.venv`, installs PyInstaller/Nuitka when missing (preferring
  `uv pip install`, falling back to `.venv` pip), verifies a C compiler for
  Nuitka, and can emit `.tar.gz`/`.zip` archives plus `SHA256SUMS`.
- `~/.config/pyspace/config.toml`: `[gitignore]` per-package patterns.
- `~/.config/pyspace/credentials.toml`: index-scoped `[[index]]` entries
  (`url` plus `token` or `username` + `password`), or legacy global `token`
  / `username` + `password` fields, used for package indexes and `publish`.
- `pyspace self update` checks GitHub Releases (stable by default, or
  pre-releases with `--channel rc`), caches ETag/last-checked metadata under
  the user cache directory, downloads the matching archive and checksum
  into staging, verifies SHA-256 before replacing the binary, and uses an
  atomic rename on Unix or a staged swap (with a detached helper if needed)
  on Windows. On macOS, Homebrew installs (including symlinks into
  `Cellar`/`opt`) are detected, the quarantine extended attribute is
  cleared best-effort on the staged binary, and a clear Gatekeeper note is
  printed if the updated binary cannot be executed; read-only binary
  directories fail with a permission/path hint before downloading. `--target`
  overrides are accepted only with `--check`/`--dry-run`; applying an update
  always uses the host target. Managed installs (Homebrew, Cargo, Scoop,
  winget, and non-writable system paths) are refused unless `--force` is
  passed, with the recommended upgrade command printed instead.
- Environment: `PYPI_INDEX_URL`, `PYSPACE_PYTHON`, `PYSPACE_CACHE_DIR`,
  `PYSPACE_OFFLINE`, `PYSPACE_NO_GITIGNORE`, `PYSPACE_REGISTRY_URL`,
  `PYSPACE_REGISTRY_TTL_SECS`, `PYSPACE_HTTP_TIMEOUT_SECS`,
  `PYSPACE_HTTP_RETRIES`, `PYSPACE_HTTP_RETRY_BASE_MS`,
  `PYSPACE_HTTP_CONCURRENCY`, `PYSPACE_CACHE_PRUNE_AGE_SECS`,
  `PYSPACE_UPDATE_API_URL`, `PYSPACE_UPDATE_TTL_SECS`; `GITHUB_TOKEN` or
  `GH_TOKEN` for authenticated GitHub Releases API requests; `PYPI_TOKEN`
  or `PYPI_USERNAME` + `PYPI_PASSWORD` as credential fallbacks;
  `RUST_LOG` for logs.
- Metadata and wheel downloads use bounded concurrency with retries and
  exponential backoff on transient errors. Cached index responses are scoped
  by index URL, honor `ETag` / `Last-Modified`, and are written atomically;
  wheels are stored content-addressed under the cache dir and linked into
  `.venv` via reflink/hardlink (copy fallback), and `PYSPACE_OFFLINE=1` serves
  cached metadata/wheels without touching the network, failing fast only when
  an artifact is missing from the cache. `cache clean`/`prune` refuse unsafe
  cache roots (system, temp, or XDG/cwd ancestors), and wheel installs never
  overwrite virtualenv shims or activation scripts. On a terminal, `sync`
  renders package and per-file download progress bars in a shared display;
  bars are hidden on non-TTY output and cleared as downloads finish, fail, or
  retry.
- Ephemeral environments: `pyspace run --with <pkg>` and `pyspace tool run <pkg>`
  resolve into cached environments under `<cache>/envs/<hash>/` without
  editing `pyproject.toml` or `pyspace.lock`. `pyspace run script.py` reads
  PEP 723 `# /// script` metadata (`requires-python`, `dependencies`) and
  runs the script with a cached isolated interpreter.
- `.gitignore` managed block: `pyspace init` always scaffolds it (even in a
  fresh directory without `.git`), and `venv`/`sync`/`add` maintain it. It
  contains base Python artifacts plus per-package rules
  fetched from the remote registry (namespace paths read from its
  `manifest.json`) and cached in `~/.cache/pyspace/registry/gitignore`.
  No package rules are bundled; run `pyspace gitignore sync` when the cache
  is missing or offline. Registry failures never fail `add`/`sync`: pyspace
  warns concisely and continues. `PYSPACE_OFFLINE=1` skips registry network
  fetches and uses cached rules; `PYSPACE_NO_GITIGNORE=1` disables all
  `.gitignore` management (and registry warnings) entirely.

## Development

Single Rust crate (edition 2024). See [`doc/`](doc/README.md) for usage
guides and [`agents/`](agents/README.md) for contributor/agent rules and
feature status.

CI and local checks:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --offline --locked
```

CI runs these checks and tests, and the tag-triggered release workflow
cross-builds the `pyspace` CLI binary for each supported target. The
`pyspace build --binary` feature itself is not smoke-tested across every
OS in CI; run it locally on the target platform when validating a release.

## License

See [LICENSE](LICENSE).
