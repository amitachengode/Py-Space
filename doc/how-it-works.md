# How it works

Architecture notes for users who want to understand (or debug) what
pyspace is doing. Implementation lives in `src/`:

| Module | Responsibility |
| --- | --- |
| `project` | Find project root, parse/edit `pyproject.toml` |
| `python` | Discover interpreters, select one per precedence rules |
| `venv` | Create `.venv` (the venv's own `bin/python` is the source of truth) |
| `pypi` | PyPI JSON API client + PEP 503 simple-index fallback |
| `resolve` | PEP 508 requirements → pinned versions |
| `source` | Path/git dependency acquisition + metadata |
| `lock` | TOML lockfile read/write |
| `install` | Content-addressed wheel cache + link/copy install into site-packages |
| `build` | PEP 517 backend drives: sdist/source → wheel, project sdist/wheel |
| `binary_builder` | Standalone executable builds (PyInstaller/Nuitka), bundler install/checks, Rust archives + SHA256SUMS |
| `publish` | Legacy index upload API client + artifact metadata extraction |
| `cache` | Global cache at `~/.cache/pyspace` |
| `commands/ephemeral` | Cached ephemeral environments for `run --with`, PEP 723 scripts, and `tool run` |
| `config` | Global config at `~/.config/pyspace/config.toml` |
| `gitignore` | Managed `.gitignore` block |
| `gitignore_registry` | Manifest-driven remote per-package gitignore rules + disk cache (no bundled defaults) |

## Interpreter discovery

`pyspace python` reports every interpreter found on PATH
(`python3`, `python`, `python3.x`), under `~/.pyenv/versions/`, in uv's
Python install dir, and in pyspace's managed dir
(`~/.local/share/pyspace/python`, populated by `pyspace python install`).
Each is queried with `sys.implementation` / `version_info`. Selection
precedence: explicit spec (`--python` or `[tool.pyspace] python`) →
`PYSPACE_PYTHON` → `.python-version` → highest-versioned CPython (then
highest-versioned interpreter).

## Resolution

`pyspace lock` parses every requirement with `pep508_rs` (PEP 508), then
resolves against the PyPI JSON API with a simple-index HTML fallback for
indexes/mirrors (`PYPI_INDEX_URL`). For each requirement it picks the
newest version satisfying the specifier whose files support the target
`requires-python`, evaluates environment markers (including extras such as
`Requires-Dist: dep; extra == "foo"`), and walks `Requires-Dist`
transitively; dependency cycles are resolved without recursing forever.
Result: a deterministic pin set written to `pyspace.lock`. Resolution
covers regular dependencies, legacy `dev-dependencies`, and every PEP 735
`[dependency-groups]` entry (`include-group` is expanded; cycles and
unknown groups error), so later `sync`/`run`/`tree`/`export` calls can
select any group from the same lockfile.

Metadata prefetches and wheel downloads run with bounded concurrency
(`PYSPACE_HTTP_CONCURRENCY`, default 8) through a shared semaphore. Each request has a configurable
timeout (`PYSPACE_HTTP_TIMEOUT_SECS`, default 30) and transient 5xx, 408,
429, timeout, or network failures are retried with exponential backoff
(`PYSPACE_HTTP_RETRIES`, default 2 retries; `PYSPACE_HTTP_RETRY_BASE_MS`,
default 200 ms). 404 and other non-transient errors fail immediately.

URL requirements (`name @ file:...`, `name @ git+...`) are split out
before index resolution (`src/source.rs`): path deps read
`pyproject.toml` metadata directly (paths are relative to the project
root), git deps are shallow-cloned into `cache/git/<slug>` on first use,
and each source package's own `dependencies` are folded back into the
index requirement set — recursively, so a path package can depend on
another path package. The resolved package records a `[package.source]`
table in the lockfile instead of index files.

Dependency metadata comes from PyPI's JSON API: the top-level
`requires_dist` covers the latest release, and non-latest pins trigger a
per-version `{name}/{version}/json` lookup (cached under
`metadata/`). Packages resolved through a non-PyPI simple index have no
dependency metadata at all — they lock with no transitive deps.

## Caching

`~/.cache/pyspace` (or `$XDG_CACHE_HOME/pyspace`) holds:

- `wheels/` — content-addressed wheel store: downloads live at
  `wheels/<sha256>/<filename>` (legacy flat entries are migrated on use),
  sha256-verified against index metadata before reuse, and unpacked once
  per wheel into `wheels/<sha256>/unpacked/`; also where sdist-built wheels
  are stored
- `metadata/` — cached index responses with sidecar `.meta.json` files
  storing `ETag`, `Last-Modified`, URL, and fetch time. Cache keys include
  the index URL and stored URLs are validated, so switching indexes never
  reuses another index's metadata. Responses younger than 5 minutes
  (`cache::METADATA_TTL`) are served from disk; stale ones revalidate with
  `If-None-Match` / `If-Modified-Since` and reuse the cached body on HTTP 304
- `build/` — isolated PEP 517 build environments, unpacked sdists,
  build outputs, keyed by a hash of the build backend, target interpreter
  path/version, OS/architecture, build requirements, and `backend-path`
- `envs/` — cached ephemeral environments (`envs/<hash>/.venv`, plus a
  `pyspace.lock` and `.pyspace-env` marker). The hash covers the resolved
  lockfile (or PEP 723 inline metadata) and target interpreter; reusing an
  environment refreshes the marker mtime for cache pruning
- `git/` — shallow clones of `git+` dependencies, reused across locks

`pyspace cache clean` wipes all of it; `status` reports top-level wheel and
metadata-entry counts plus their sizes; `dir` prints
the resolved cache path; `prune` removes stale entries older than the age
window (default 30 days, `PYSPACE_CACHE_PRUNE_AGE_SECS` override) from
`envs/`, `build/`, `wheels/`, `metadata/`, and `git/`. Both `clean` and
`prune` refuse dangerous cache roots such as `/`, `$HOME`, `/tmp`, or
ancestors of the current directory/XDG directories. Active project
`.venv`s are outside the cache and never touched, and files linked into a
venv from a pruned wheel cache entry remain valid. Cache writes use unique
temporary files and atomic renames; concurrent ephemeral environment
creation is serialized by a per-key lock.

With `PYSPACE_OFFLINE=1` (or any truthy value) the client never touches the
network: cached metadata and wheels are used regardless of TTL, cached git
clones are reused, and missing artifacts fail immediately with an error
naming the cache location and how to populate it.

## Wheel installs

`pyspace sync` reads `pyspace.lock`, picks the best distribution file per
package (wheel tags are matched against the interpreter — wrong-platform
wheels are skipped in favor of an sdist when needed), skips packages
whose `{name}-{version}.dist-info` already exists in site-packages,
downloads the rest concurrently, hash-verified into the content-addressed
wheel cache with per-file progress bars in a shared `MultiProgress`
display alongside the package progress bar (hidden on non-TTY output;
per-file bars clear and detach on completion, failure, or retry),
unpacks each wheel once into the cache,
and links its files into `.venv/lib/pythonX.Y/site-packages` using a
reflink (Linux `FICLONE`) when supported, then a hardlink, falling back to
a copy across filesystems — including `.data/{scheme}` routing and console
scripts generated from `entry_points.txt` into `.venv/bin` (dotted
attributes like `pkg.mod:Class.method` are supported; names reserved by
virtualenv such as `python`/`python3*`, `pip`/`pip3*`, `activate*`, and
`deactivate*` are skipped, and existing symlinks are unlinked before writing
wrappers).
Afterwards, anything in
site-packages not present in the lockfile is uninstalled, including console
scripts declared in removed packages' `entry_points.txt` (reserved venv
scripts are never removed). Packages with a
`[package.source]` table skip the installed-check and are rebuilt from
their checkout on every sync, so local edits are picked up immediately;
index packages are skipped when `{name}-{version}.dist-info` already
exists.

## Sdist builds

When a locked package has no compatible wheel, `sync` builds one:

1. Download and unpack the `.tar.gz`/`.zip` sdist (path traversal is
   rejected during extraction; safe relative symlinks/hard links are kept
   and executable modes preserved).
2. Read `[build-system]` from its `pyproject.toml` — `requires`,
   `build-backend`, `backend-path`. Absent tables fall back to the PEP 517
   legacy defaults (`setuptools.build_meta:__legacy__`).
3. Resolve the build requirements with the same resolver and install them
   as wheels into an isolated build env under the cache (reused across
   builds via `.complete` markers).
4. Run the project interpreter on an embedded PEP 517 driver script that
   calls `build_wheel()` and returns the wheel filename.
5. Cache the built wheel (with a `.built` marker keyed to the sdist and the
   target interpreter/platform) and install it like any other wheel.

Backend stderr (last ~15 lines) is surfaced on failure.

## Project builds

`pyspace build` reuses that same isolated build machinery, but drives the
backend hooks against **your** source tree:

1. Read `[build-system]` from your `pyproject.toml`; the same legacy default
   applies when it is absent.
2. Resolve `requires` into an isolated build env in the cache, keyed by a
   hash of the build backend, interpreter, platform, requirements, and
   `backend-path` (so repeated builds reuse it).
3. Call `build_sdist()` and/or `build_wheel()` with the project interpreter
   (`--python` overrides the selection).
4. Validate each output name as a plain `.whl`/`.tar.gz` basename and move
   it to `dist/` (or `--out-dir`).

The wheel is built directly from the source tree, not via the generated
sdist — the same behavior as `pip wheel .`.

## Standalone binary builds

`pyspace build --binary` orchestrates a bundler for the current project
using the managed `.venv` (created with the selected interpreter if it
does not exist yet). It reads only standard `[project]` metadata: the
artifact base name is the PEP 503-normalized project name plus version,
falling back to `<directory-name>-0.0.0` with a warning when `version` is
missing.

The selected backend (PyInstaller by default, or Nuitka) is looked up as a
console script in `.venv`. If missing and auto-install is enabled,
pyspace runs `uv pip install --python <venv-python> <package>` when `uv`
is available, otherwise `<venv-python> -m pip install <package>` (for
example `.venv/bin/python` on Unix or `.venv\Scripts\python.exe` on
Windows); then re-checks for the script. A venv created without pip (for
example by pyspace without `uv`) gets pip bootstrapped with
`python -m ensurepip --upgrade` before installing. `--no-auto-install`
fails before touching the venv. Nuitka builds first verify a reachable C
compiler (`CC`, then `cc`/`gcc`/`clang` on Unix or `cl`/`gcc`/`clang`/`cc`
on Windows); quoted values and compiler arguments in `CC` are supported,
and an explicit `CC` that does not resolve to an executable is an error
rather than a silent fallback. Linux Nuitka builds also need `patchelf` on
`PATH`.

Bundlers run as direct child processes with inherited stdio (streaming
output) and explicit argv paths normalized from the project root:
PyInstaller receives `--name`, `--onedir`/`--onefile`, `--distpath`,
`--workpath`, `--specpath`, and `--noconfirm` (work/spec directories live
under the output directory); Nuitka receives
`--standalone`/`--onefile`, `--output-dir=<dir>`,
`--output-filename=<name>`, `--assume-yes-for-downloads`, and
`--remove-output`. A baseline snapshot of candidate executables is taken
before invoking the bundler so stale artifacts from an earlier run are not
accepted as fresh output. Nuitka's standalone `<entry-stem>.dist` (or
`<base>.dist`) directory is normalized to the artifact base name after a
successful build; normalization refuses to replace an existing directory
that does not look like a previous binary output unless `--clean` was
used. Symlinked output paths and artifacts are rejected, artifact discovery
does not traverse symlinked directories, and archive/checksum writes
replace symlinks rather than following them. `--clean` removes the previous
pyspace binary output first: non-empty directories must carry the pyspace
`.pyspace-binary-output` marker and contain only recognized pyspace binary
outputs (including interrupted Nuitka `<entry-stem>.dist`/`.bin` outputs);
unsafe targets are refused before creating a venv or installing anything.
Output directories cannot be the project root or its ancestors, traversed
through a symlink, be home/temp roots or their ancestors, or lie in
protected system trees (unless inside the project or temp directory).

Archiving and SHA-256 checksums are implemented in Rust: `--archive`
creates `<base>.tar.gz` on Unix or `<base>.zip` on Windows in the output
directory, and `--checksum` writes `SHA256SUMS` covering the archive (or
executable). `--dry-run` resolves the same plan and prints the installer
and bundler commands without creating the venv or executing them.

## Publishing

`pyspace publish` collects `.whl`, `.tar.gz`, and `.zip` artifacts from
`dist/`, reads each artifact's own metadata (name, version, type, sha256),
and POSTs them as `multipart/form-data` to the legacy upload API. The
default endpoint is PyPI; `--repository` can point at TestPyPI or another
legacy-API compatible index. Credentials are resolved per index/repository:
a matching `[[index]]` entry in `~/.config/pyspace/credentials.toml` wins,
then `PYPI_TOKEN`, then `PYPI_USERNAME`+`PYPI_PASSWORD`, then legacy global
`token`/`username`+`password` fields. The config file lives outside the
project and is never committed. `--dry-run` prints the full upload plan
without reading credentials or making network requests.

## `pyspace run`

Spawns the command with `.venv/bin` prepended to `PATH`, `VIRTUAL_ENV`
pointing at `.venv`, and `PYTHONNOUSERSITE=1`. The child's exit code is
propagated, so `pyspace run pytest` behaves like `pytest` in a shell with
an activated venv.

With `--with <pkg>` (or when the command is a PEP 723 script), pyspace
instead resolves the requirement set and installs it into a cached
ephemeral venv under `<cache>/envs/<hash>/.venv` using the same resolver,
content-addressed wheel store, and link/copy installer as project syncs.
The environment key hashes the resolved lockfile (or the script's inline
metadata plus `--with` extras) and the target interpreter, so repeated
runs reuse the environment. PEP 723 `requires-python` is enforced during
interpreter selection; `requires-python` and `dependencies` are parsed from
the `# /// script` TOML block. Ephemeral installs are quiet on stdout and
never touch the project manifest or lockfile.

`pyspace tool run <pkg> [args...]` uses the same ephemeral environment
machinery outside (or inside) a project and locates the package's console
script in the cached venv's `bin/` directory before executing it with the
venv environment applied.
