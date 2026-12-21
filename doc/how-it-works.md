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
| `install` | Wheel download/verify/extract into site-packages |
| `build` | PEP 517 backend drives: sdist/source → wheel, project sdist/wheel |
| `publish` | Legacy index upload API client + artifact metadata extraction |
| `cache` | Global cache at `~/.cache/pyspace` |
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
Result: a deterministic pin set written to `pyspace.lock`.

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
`metadata/{name}@{version}.json`). Packages resolved through a non-PyPI
simple index have no dependency metadata at all — they lock with no
transitive deps.

## Caching

`~/.cache/pyspace` (or `$XDG_CACHE_HOME/pyspace`) holds:

- `wheels/` — downloaded `.whl` files, sha256-verified against index
  metadata before reuse; also where sdist-built wheels are stored
- `metadata/` — cached index responses, fresh for 5 minutes
  (`cache::METADATA_TTL`)
- `build/` — isolated PEP 517 build environments, unpacked sdists,
  build outputs, keyed by a hash of the build requirements
- `git/` — shallow clones of `git+` dependencies, reused across locks

`pyspace cache clean` wipes all of it; `status` reports size.

## Wheel installs

`pyspace sync` reads `pyspace.lock`, picks the best distribution file per
package (wheel tags are matched against the interpreter — wrong-platform
wheels are skipped in favor of an sdist when needed), skips packages
whose `{name}-{version}.dist-info` already exists in site-packages,
downloads the rest hash-verified into the wheel cache with a progress
bar, and extracts them into `.venv/lib/pythonX.Y/site-packages`
— including `.data/{scheme}` routing and console scripts generated from
`entry_points.txt` into `.venv/bin` (dotted attributes like
`pkg.mod:Class.method` are supported). Afterwards, anything in
site-packages not present in the lockfile is uninstalled, including console
scripts declared in removed packages' `entry_points.txt`. Packages with a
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
   hash of the build requirements (so repeated builds reuse it).
3. Call `build_sdist()` and/or `build_wheel()` with the project interpreter
   (`--python` overrides the selection).
4. Validate each output name as a plain `.whl`/`.tar.gz` basename and move
   it to `dist/` (or `--out-dir`).

The wheel is built directly from the source tree, not via the generated
sdist — the same behavior as `pip wheel .`.

## Publishing

`pyspace publish` collects `.whl`, `.tar.gz`, and `.zip` artifacts from
`dist/`, reads each artifact's own metadata (name, version, type, sha256),
and POSTs them as `multipart/form-data` to the legacy upload API. The
default endpoint is PyPI; `--repository` can point at TestPyPI or another
legacy-API compatible index. Credentials come from `PYPI_TOKEN`, then
`PYPI_USERNAME`+`PYPI_PASSWORD`, then
`~/.config/pyspace/credentials.toml` — the config file lives outside the
project and is never committed. `--dry-run` prints the full upload plan
without reading credentials or making network requests.

## `pyspace run`

Spawns the command with `.venv/bin` prepended to `PATH`, `VIRTUAL_ENV`
pointing at `.venv`, and `PYTHONNOUSERSITE=1`. The child's exit code is
propagated, so `pyspace run pytest` behaves like `pytest` in a shell with
an activated venv.
