[← Docs Index](./README.md) · [Root README](../README.md)

# How it works

Architecture notes for users who want to understand, debug, or safely
automate `pyspace`. The implementation is a single Rust crate (edition 2024)
under `src/`. Commands and flags are documented in the
[command reference](commands.md); on-disk formats are documented in
[project files](project-files.md).

## Module map

| Module | Responsibility |
| --- | --- |
| `main.rs`, `cli.rs` | clap CLI definition, dispatch, stale Windows `.old` cleanup |
| `project` | Find the project root, parse/edit `pyproject.toml`, dependency groups |
| `python` | Discover interpreters, select one, explain the choice |
| `python::install` | Download/remove standalone CPython builds from python-build-standalone |
| `venv` | Create/clear `.venv` (`python -m venv --without-pip`) |
| `pypi` | PyPI JSON API + PEP 503 simple-index client, metadata/wheel cache, auth, retries |
| `resolve` | PEP 508 requirements → pinned versions, markers, extras, `requires-python` |
| `source` | Path/git dependency acquisition, local metadata, credential redaction |
| `lock` | TOML lockfile read/write, semantic equality, atomic replace |
| `install` | Wheel selection, content-addressed wheel cache, link/copy into site-packages, console scripts, uninstall |
| `build` | PEP 517 sdist→wheel builds and project sdist/wheel builds |
| `binary_builder` | Standalone executable builds (PyInstaller/Nuitka), output safety, archives, `SHA256SUMS` |
| `publish` | Artifact inspection, credentials, legacy upload API client |
| `cache` | Global/project cache layout, metadata sidecars, offline flag, prune/clean safety |
| `config` | Global `config.toml` and `credentials.toml` parsing, credential matching |
| `gitignore` | Managed `.gitignore` block markers, base entries, package sections |
| `gitignore_registry` | Manifest-driven remote gitignore rule registry + cache + fallbacks |
| `self_update` | GitHub Releases update check, verification, managed-install guard, OS-specific swap |
| `completions` | Shell detection, per-shell target paths, clap completion generation, idempotent install/profile edits, uninstall |
| `commands/*` | Command handlers, shared install/gitignore helpers, ephemeral environments |
| `fsutil`, `ui` | Atomic file replacement and terminal symbols/diagnostics |

## Project discovery and manifest

`pyspace` walks from the current directory up to the nearest ancestor
containing `pyproject.toml`. The manifest must contain a `[project]` table
with a non-empty `name`; missing or malformed manifests produce a specific
error. Commands that emit requirement/lock output (`tree`, `export`,
`outdated`, `upgrade <pkg>`, `sync --locked`) require `pyspace.lock`.

Dependency selection is computed from the manifest:

- `lock` resolves `dependencies`, legacy `[tool.pyspace] dev-dependencies`,
  and every PEP 735 `[dependency-groups]` entry, expanding `include-group`
  recursively. Unknown groups and cycles error. The lock therefore contains
  every group the project can select later.
- `sync`, `tree`, and `export` compute a transitive closure over the lockfile
  evaluated with the target interpreter's marker environment. Markers gated
  on extras (`extra == "..."`) are activated when a parent requirement asks
  for those extras.
- The virtual `dev` group combines legacy `dev-dependencies` with PEP 735
  `dev`. `--no-default-groups` omits it. `[project.optional-dependencies]` is
  parsed and displayed by `show`, but is not installed by any command.

Manifest edits use `toml_edit`, preserving comments and formatting. `add`
upserts a requirement by normalized package name, and `remove` deletes
matching entries from dependencies, legacy dev dependencies, and PEP 735
groups, cleaning emptied tables. Writes are rolled back along with the
lockfile if the follow-up lock/sync fails.

## Interpreter discovery and selection

Discovery collects candidate paths from:

- `PATH`: `python3`, `python`, and versioned `python3.x` executables
- `~/.pyenv/versions/*`
- uv's Python directory (`~/.local/share/uv/python/*`)
- pyspace-managed installs under `$XDG_DATA_HOME/pyspace/python`
  (default `~/.local/share/pyspace/python`)

Each candidate is queried with `sys.implementation.name` and
`sys.version_info[:3]`. Interpreter failures are logged at debug level and
skipped; Python 2 interpreters are skipped. Selection precedence is:

1. Explicit spec (`--python` where accepted, or `[tool.pyspace] python`)
2. `PYSPACE_PYTHON`
3. `.python-version` in the project root
4. Highest-versioned CPython, then highest-versioned interpreter, then path

A spec can be a direct path (absolute, relative to the project, or `~/...`)
or a numeric `major[.minor[.patch]]` version. An explicit spec or
`.python-version` that matches nothing is an error rather than a silent
fallback.

`.venv` stores the interpreter's version; before creating or using a project
environment, pyspace compares the venv interpreter (implementation + version)
with the newly selected one. The shared `ensure_venv` path used by `sync`,
`run`, `add`, `remove`, `activate`, and `shell` clears and recreates the venv
when it mismatches. The explicit `pyspace venv` command instead reports the
existing venv's interpreter and errors unless `--clear` is passed (it still
resolves the new interpreter before clearing). Venv creation uses
`--without-pip`; pyspace installs wheel contents directly and never needs pip
there, except that `build --binary` may bootstrap pip when it must install a
bundler and `uv` is unavailable.

`python install <spec>` queries the latest python-build-standalone release
for the host target (Linux `x86_64`/`aarch64`, macOS `x86_64`/`aarch64`),
selects the newest `install_only` archive matching `spec`, enforces download
and extraction size limits, stages extraction in a temp directory, and
atomically moves it to `python/` under the managed root. `python uninstall`
only removes directories inside that managed root.

## Resolution

`pyspace lock` parses each requirement with `pep508_rs`, splits URL
requirements out to `source`, and resolves index requirements against the
configured index:

- For default PyPI (`https://pypi.org/simple`), it uses the JSON API
  (`https://pypi.org/pypi/<name>/json` and
  `.../<name>/<version>/json` for non-latest pins) so it can see releases,
  files, `requires-python`, and `Requires-Dist`. If the JSON API fails for a
  non-auth reason, it falls back to parsing the plain PEP 503 simple index.
- For any non-default index URL, only the PEP 503 simple index is parsed;
  that response exposes no dependency metadata, so mirror-resolved packages
  report an explicit empty dependency list and lock with no transitive
  dependencies. The client never queries a mirror's JSON API; to resolve
  transitive dependencies, use the default PyPI index or declare the missing
  transitive requirements directly in `pyproject.toml`.
- For each requirement, the resolver filters versions by the version
  specifier (prereleases only when the specifier allows them), filters files
  by `requires-python` against the target interpreter version, evaluates
  environment markers for the host/target interpreter, activates extras, and
  walks `requires_dist` transitively. Cycles are handled; conflicting pins
  and unsatisfiable specs are errors.
- Non-latest pins require per-version dependency metadata; if the index
  cannot provide it, resolution errors rather than assuming no dependencies.
  URL requirements inside dependencies are rejected by the resolver.
- Source requirements (`name @ file:...`, `name @ git+...`) are resolved by
  `source`: local project directories are parsed for name/version/deps;
  git URLs are shallow-cloned (`git clone --depth 1`) into
  `<cache>/git/<slug>` (slug includes a URL hash and never embeds credentials).
  Source dependencies' own dependencies are folded back into index resolution
  recursively, and source packages are recorded with a `[package.source]`
  table instead of index files. Git remotes are validated and credential-
  bearing URLs are rejected; error messages redact URL userinfo.

Metadata prefetching and downloads use bounded concurrency
(`PYSPACE_HTTP_CONCURRENCY`, default 8) through a semaphore. Requests have a
configurable timeout (30 s default) and retry transient failures (5xx, 408,
429, network/timeout) up to `PYSPACE_HTTP_RETRIES` (default 2) with
exponential backoff from `PYSPACE_HTTP_RETRY_BASE_MS` (default 200 ms). 404
and other non-transient responses fail immediately. 401/403 reports
authentication guidance with the credentials path and `PYPI_TOKEN`.

The resolution is converted to a deterministic lockfile: packages sorted by
name, all distribution files recorded, `requires_python` stored from the
project. Writes use a temporary sibling plus atomic replace. `--check`,
`sync --locked`, and `add`/`remove`/`upgrade` freshness comparisons use
`semantically_eq`, which sorts packages, `requires_dist`, and files before
comparing so harmless index ordering differences do not cause false staleness.

## Caching and network

Project operations compute an effective cache root as:

1. `PYSPACE_CACHE_DIR` when non-empty
2. `[tool.pyspace] cache-dir` (relative paths resolve against the project
   root)
3. `cache::root()`: `$XDG_CACHE_HOME/pyspace` → `$HOME/.cache/pyspace` →
   `./pyspace`

Top-level `pyspace cache` commands and the gitignore registry do **not**
consult project `cache-dir`; `pyspace cache` uses `cache::root()`, while the
gitignore registry has its own XDG/LOCALAPPDATA/HOME path resolution (it also
ignores `PYSPACE_CACHE_DIR`). The self-update cache lives under
`cache::root()/self-update/` and ignores project `cache-dir`.

Layout under a cache root:

- `wheels/` — content-addressed wheel store. Downloads are written to
  `wheels/<sha256>/<filename>` (or `wheels/by-url/<hash>/<filename>` when the
  index provides no SHA-256; legacy flat entries are migrated on use),
  verified against the index SHA-256 when provided, and unpacked once into
  `unpacked/` beside the wheel. SDist-built wheels live under
  `wheels/built/<key>/` with `<key>.built` markers in `wheels/`. Distribution
  downloads are capped at 512 MiB.
- `metadata/` — cached index responses plus sidecar `.meta.json` files with
  `ETag`, `Last-Modified`, source URL, and fetch timestamp. Keys include a
  hash of the index URL, and stored response URLs are validated before reuse,
  so switching indexes never reuses another index's metadata. Responses
  younger than 5 minutes are served without network access; older responses
  are revalidated with `If-None-Match` / `If-Modified-Since`, and HTTP 304
  refreshes the timestamp while reusing the body. `info` and project commands
  use this cache (project commands scope it to the project cache root).
- `build/` — isolated PEP 517 build environments (keyed by a hash of the
  build backend, target interpreter, platform, build requirements, and
  `backend-path`; completed envs carry `.complete` markers) plus temporary
  sdist/wheel scratch directories.
- `envs/` — cached ephemeral environments. Each environment lives at
  `envs/<hash>/.venv` with a `pyspace.lock` and a `.pyspace-env` marker.
  Reuse rewrites the marker to refresh its mtime for pruning.
- `git/` — shallow clones of `git+` dependencies, reused across locks.
- `self-update/` — GitHub Releases API response body and metadata.

With `PYSPACE_OFFLINE=1` (truthy: `1`, `true`, `yes`, `on`) or CLI
`--offline` on `lock`/`sync`/`self update`, the package client serves cached
metadata/wheels regardless of TTL, reuses cached git clones, and fails fast
when something is missing with an error naming the cache location and how to
populate it. Offline gitignore registry reads use cached rules; stale or
missing caches yield a warning/empty ruleset instead of failing commands.

`cache clean` removes the entire cache root and `cache prune` removes entries
older than the prune age (default 30 days) from `envs/`, `build/`, `wheels/`,
`metadata/`, and `git/`, respecting markers for active envs/builds and
skipping files still linked into a `.venv`. Both refuse unsafe roots: empty
paths, filesystem root, `$HOME`, XDG cache/config/data bases, the temp
directory, the current working directory, and any ancestor of those. Temp
writes use unique sibling files and atomic replacement.

## Wheel installs

`sync` (and ephemeral environment creation) reads the filtered lockfile and
installs each package:

1. Choose the best distribution file: the first wheel whose tags match the
   interpreter and host platform (compressed tag sets, `py3`, `pyXY`, `cpXY`,
   `abi3` forward compatibility, `manylinux`/`musllinux`/`linux`, `macosx`,
   `win_amd64`, `any`), otherwise the first sdist.
2. Skip index packages whose `{name}-{version}.dist-info` already exists in
   site-packages. Source packages (`[package.source]`) are rebuilt on every
   sync so edits are picked up.
3. Download concurrently (unless cached), verify SHA-256, unpack once into the
   content-addressed cache, and link files into `site-packages`: reflink
   (`FICLONE`) when supported, then hardlink, then copy fallback. `.data`
   scheme directories are routed to their target locations (scripts,
   headers, data, purelib/platlib).
4. Generate console-script wrappers from `entry_points.txt` into the venv bin
   directory. Dotted callables (`pkg.mod:Class.method`) are supported.
   Reserved virtualenv names (interpreter shims such as `python*`, `pip*`,
   `activate*`, `deactivate`, and hidden names) are skipped, existing
   symlinks are unlinked before writing, and script names/callables are
   validated before generating wrappers.
5. After installing, remove packages present in site-packages but absent from
   the selected lock closure, including console scripts declared by removed
   packages' `entry_points.txt` (reserved venv scripts are never removed).
   Installed state is inferred from `*.dist-info` directories in
   `site-packages`; pyspace no longer writes a `.pyspace/` state directory and
   removes any legacy one when creating or clearing a venv.

Progress bars are attached only when stderr is a terminal (and suppressed for
ephemeral installs). The project `.venv` is outside the cache, so `cache
clean`/`prune` never deletes it.

## Sdist builds

When a locked package has no compatible wheel, `sync` builds a wheel from the
sdist:

1. Download the `.tar.gz`/`.tgz`/`.zip` sdist (SHA-256 verified when available)
   and unpack into a cache temp directory. Extraction rejects absolute and
   `..` traversal, drops unsafe links, keeps safe relative symlinks/hardlinks,
   preserves executable modes, and caps archives at 1 GiB / 100,000 entries.
2. Locate the source tree and read `[build-system]` from its `pyproject.toml`:
   `requires`, `build-backend`, `backend-path`. Missing file/table falls back
   to PEP 517 legacy defaults (`setuptools.build_meta:__legacy__`,
   `setuptools>=40.8.0`).
3. Resolve build requirements with the same index resolver and install them as
   wheels into an isolated build env under `build/`, reusing it when its
   `.complete` marker and inputs match.
4. Run the selected Python interpreter on an embedded PEP 517 driver that
   loads the backend (honoring `backend-path`) and calls `build_wheel`.
5. Store the resulting wheel in the wheel cache with a `.built` marker tied to
   the sdist and interpreter/platform, then install it like any wheel.

Backend stderr (last ~15 lines) is included in the error on failure. Offline
builds cannot fetch missing build requirements or sdists.

## Project builds

`pyspace build` reuses the same isolated build-env machinery against the
project source tree:

1. Read `[build-system]` from `pyproject.toml`; absent table uses the legacy
   setuptools defaults.
2. Resolve `requires` and install them into the cache build env (unless
   already prepared), using the project's configured index/offline/cache
   settings.
3. Run `build_sdist` and/or `build_wheel` (hook order: sdist then wheel) with
   the selected interpreter (`--python` overrides `[tool.pyspace] python`).
4. Validate each returned filename is a plain `.whl`/`.tar.gz` basename (no
   path separators/traversal), move it into `dist/` or `--out-dir`, and print
   the path and SHA-256.

The wheel is built directly from the source tree, not from the generated
sdist. Output writes replace destination files safely.

## Standalone binary builds

`pyspace build --binary` orchestrates PyInstaller (default) or Nuitka against
the project `.venv`:

- **Naming:** `<normalized-project>-<version>` (PEP 503 normalized, lowercase
  with `-`; unsafe filename characters replaced). Missing `version` warns and
  falls back to `<directory-name>-0.0.0`. Windows adds `.exe`.
- **Output validation:** `--output` (default `dist/binaries`, relative to the
  project root) is validated before any work: it cannot be empty, the project
  root or an ancestor, traverse a symlink under the project, be a home/temp
  root or ancestor, or lie in protected system trees unless inside the project
  or a temp directory.
- **Venv and bundler:** creates `.venv` if missing. It prefers
  `python -m venv --without-pip` when `uv` exists, otherwise creates a venv
  with pip available. If the bundler executable is missing in `.venv` and
  auto-install is enabled, runs `uv pip install --python <venv-python>
  <pyinstaller|nuitka>` if `uv` is on `PATH`, else `<venv-python> -m pip
  install <backend>` (bootstrapping pip with `ensurepip --upgrade` when
  needed). `--no-auto-install` fails with an install hint before touching the
  venv.
- **Nuitka preflight:** checks for a reachable C compiler (`CC` with quoted
  paths/arguments supported, else platform defaults). An explicit `CC` that
  does not resolve to an executable is an error rather than a silent fallback.
  Linux Nuitka builds also need `patchelf` on `PATH`.
- **Execution:** the bundler runs as a direct child with inherited stdio.
  PyInstaller receives `--name`, `--onedir`/`--onefile`, `--distpath`,
  `--workpath`, `--specpath`, `--noconfirm`, and the entry path. Nuitka receives
  `--standalone`/`--onefile`, `--output-dir=<dir>`,
  `--output-filename=<name>`, `--assume-yes-for-downloads`, `--remove-output`,
  and the entry path. Work/spec directories live under the output directory.
- **Freshness and normalization:** a baseline snapshot of candidate
  executables is taken before invoking the bundler so stale artifacts from an
  earlier run are not accepted. Nuitka's `<entry>.dist` output is renamed to
  the artifact base after a successful build; normalization refuses to
  replace an existing directory that does not look like a previous binary
  output unless `--clean` was used.
- **Clean:** removes previous pyspace output only after safety checks: refuses
  project root/ancestors, home/temp/system roots, project source/control
  directories, symlinks, and non-empty directories without the
  `.pyspace-binary-output` marker or containing unrelated entries.
- **Archives and checksums:** written in Rust. `--archive` produces
  `<base>.tar.gz` on Unix or `<base>.zip` on Windows containing the executable
  or onedir folder (overwrite refuses symlinks). `--checksum` writes
  `SHA256SUMS` with the SHA-256 of the archive, or of the built executable
  when no archive is requested.
- **Dry run:** prints the resolved entry, artifact, backend, mode, output,
  venv, installer command (or that the bundler is already installed), bundler
  command, archive/checksum paths, and clean action without creating a venv or
  executing anything.

## Publishing

`pyspace publish` inspects `dist/`:

1. Collect regular files ending in `.whl`, `.tar.gz`, or `.zip`, sorted by
   filename. An empty/missing `dist/` errors with a build hint.
2. Read embedded metadata: wheel `.dist-info/METADATA` or sdist `PKG-INFO`
   (`Metadata-Version`, `Name`, `Version`, `Summary`). The metadata identity
   is cross-checked against the artifact filename using normalized names and
   canonical PEP 440 versions, so mismatched or malformed archives are
   rejected. Wheel Python tag and file type (`bdist_wheel`/`sdist`) are
   derived from the filename.
3. Validate the repository URL: HTTPS without embedded credentials, or plain
   HTTP only for loopback hosts. Default is
   `https://upload.pypi.org/legacy/`.
4. `--dry-run` prints the plan and exits before loading credentials or making
   network requests.
5. Resolve credentials for the repository, then POST each artifact
   sequentially as `multipart/form-data` to the legacy upload API. HTTP 401/403
   produces an error naming the repository, credentials path, and
   `PYPI_TOKEN`.

Credential resolution is scoped to the target URL: a matching `[[index]]` /
`[indexes."url"]` entry with the longest normalized URL path prefix on a
path/query boundary wins (scheme, host, and port must match), then
`PYPI_TOKEN` (`__token__`), then `PYPI_USERNAME`+`PYPI_PASSWORD`, then global
`token`/`username`+`password` fields in `credentials.toml`. Package-index
requests use the same scoped store; fallback env/global credentials are only
attached to URLs sharing the configured index origin, so credentials are
never leaked to third-party file hosts. Invalid credential entries are
errors; a missing `credentials.toml` is treated as empty.

## Run, tools, and ephemeral environments

`pyspace run` chooses between the project environment, PEP 723 script
execution, and `--with` ephemeral environments (see [`pyspace run`](commands.md#pyspace-run)).
All execution paths spawn the child with the environment's bin directory
prepended to `PATH`, `VIRTUAL_ENV` set to the environment root, and
`PYTHONNOUSERSITE=1`, then propagate its exit code. Project commands without
`--with` touch only `.venv`; explicit group flags trigger a sync of the
selected closure first.

Ephemeral environments (`run --with`, PEP 723 scripts, `tool run`) are built
under `<cache root>/envs/<hash>/.venv` with a `pyspace.lock` and
`.pyspace-env` marker:

- **PEP 723 parsing:** the first positional argument is inspected only if it
  is an existing `.py` file. Metadata is read from a `# /// script` line
  through the matching `# ///` terminator, stripping one leading `#` and an
  optional space per line, then parsed as TOML (`requires-python`,
  `dependencies`). Multiple blocks, unterminated blocks, non-comment lines,
  and invalid TOML are errors. Files without a `# /// script` block are not
  treated as PEP 723 scripts.
- **Interpreter choice:** script execution tries normal selection first; if
  `requires-python` is present and the default does not satisfy it, pyspace
  picks the highest matching installed CPython (or errors with an install
  hint). `--with` inside a project otherwise uses the project interpreter and
  project index/cache settings; outside a project it uses global defaults.
- **Requirement normalization:** bare paths and `git+` URLs accepted by
  `--with` are resolved from the caller's working directory and stored
  relative to the environment's base directory; paths in PEP 723 metadata are
  relative to the script directory. Inside a project, `--with` includes the
  project's selected dependencies in addition to the extras.
- **Keying:** for lockfile-backed environments the key is a SHA-256 of the
  sorted resolved lockfile (packages, requirements, files, source
  fingerprints, base dir when sources are present) plus interpreter identity.
  For script environments the key includes `requires-python`, sorted
  dependencies, hashed index URL, source fingerprints, and interpreter.
  Reusing an environment refreshes its marker mtime.
- **Concurrency:** creation uses a per-key lock file
  (`envs/.<key>.lock`) containing the owner PID. Waiters detect a dead owner
  on Unix or a stale lock (600 s), time out after 120 s, re-check the
  environment after acquiring, and build directly at the final `.venv` path
  so generated script shebangs stay valid. A failed build removes the partial
  directory.
- **Quiet output:** ephemeral resolution/install uses a quiet index client so
  stdout belongs to the executed script or tool. `tool run` resolves a single
  requirement (PEP 508, local path, or `git+`), builds/reuses its environment,
  locates the console script matching the package name (or the sole
  non-virtualenv executable), errors if none/multiple, and executes it with
  forwarded arguments.

## Gitignore management

The managed block is bounded by
`# >>> managed by pyspace (do not edit manually) >>>` and
`# <<< managed by pyspace <<<` (legacy `# >>> pyspace >>>` /
`# <<< pyspace <<<` markers are recognized and rewritten). Content outside
the block is preserved byte-for-byte (normalizing line endings only when
writing). Inside the block:

1. **Canonical base entries:** `.venv/`, `__pycache__/`, `*.py[cod]`,
   `*.egg-info/`, `.pytest_cache/`, `.mypy_cache/`, `.ruff_cache/`, `dist/`.
2. **Base extras:** legacy `[tool.pyspace] gitignore = [...]` patterns, plus
   patterns from global `[gitignore]` in `config.toml` for packages currently
   present in `pyspace.lock`. These are unattributed base lines.
3. **Per-package sections:** `# pyspace: <normalized-package>` followed by
   patterns. Resolution order per manifest package:
   - skipped if listed in `[tool.pyspace.gitignore] ignore_packages`
   - project `custom` map patterns if present
   - otherwise the cached remote registry ruleset
   - otherwise nothing (no package rules are compiled into the binary)

Patterns already present anywhere outside the block, in the base list, or in
any package section are not duplicated; deletions of managed lines are
re-added on the next ensure. Orphan package sections whose package is no
longer declared are removed during reconciliation. Pattern safety filters
reject unsafe/empty patterns and unsafe package names.

The remote registry base defaults to
`https://raw.githubusercontent.com/amitachengode/pyspace-registry/main`.
Pyspace first fetches `manifest.json` and resolves
`namespaces.gitignore.packages`/`.aliases` (safe relative paths only; future
schema versions fall back); if the manifest is missing/invalid it uses legacy
`gitignore/packages.toml` + `gitignore/aliases.json`. The registry cache lives
at `$XDG_CACHE_HOME/pyspace/registry/gitignore`, else
`%LOCALAPPDATA%/pyspace/cache/registry/gitignore`, else
`$HOME/.cache/pyspace/registry/gitignore`, else
`.cache/pyspace/registry/gitignore`. Responses are capped at 8 MiB with a 3 s
timeout, cached with ETag and a 24-hour TTL (`PYSPACE_REGISTRY_TTL_SECS`), and
scoped to the registry base URL. Registry failures never fail `add`/`sync`/
`remove`: pyspace warns concisely and proceeds with available/empty rules
(or stale cache rules when present).

Management is gated by:

- `PYSPACE_NO_GITIGNORE` (truthy) or `[tool.pyspace.gitignore] enabled = false`
  disables everything, including registry fetches and warnings.
- For project commands other than `init`, a `.gitignore` must already exist,
  or the project must be a git repository (`.git` present) and
  `create_if_missing` must be true. `init` eagerly ensures the block even
  without `.git` unless disabled.
- `auto_update = false` skips automatic reconciliation on `sync`/`remove` and
  package-rule application on `add`, while explicit `gitignore apply` and
  `gitignore sync` still work (`apply` respects `enabled`/`create_if_missing`/
  `ignore_packages`/`custom`).
- `sync` and `remove` (unless `--keep-gitignore`) reconcile after a
  non-dry-run; `add` applies rules for the added package (best-effort) after a
  successful lock/sync unless `--no-gitignore`; `venv`/ensured venvs ensure
  the block when management applies.

## Self-update

`pyspace self update` (and alias `pyspace update`):

1. Resolve the host target triple (Linux/macOS/Windows supported list) or
   validate `--target`; reject `--target` unless `--check` or `--dry-run`.
2. Determine the canonical current executable. If it lies under a managed
   install location (Homebrew Cellar/opt/homebrew/linuxbrew, Cargo
   `~/.cargo/bin`, Scoop, winget, or system paths) and `--force` is not set,
   error with the manager's upgrade command before any network access.
3. For a real apply, preflight the parent directory's writability with a
   create/remove probe (after mode-bit checks), so read-only directories fail
   before downloading.
4. Fetch the GitHub Releases API (`releases?per_page=100` for
   `amitachengode/Py-Space`, or `PYSPACE_UPDATE_API_URL`) with optional
   bearer auth from `GITHUB_TOKEN`/`GH_TOKEN`. Responses are cached in
   `<cache root>/self-update/releases.json` with metadata (ETag, last-checked
   time, URL) and a TTL (`PYSPACE_UPDATE_TTL_SECS`, default 300 s). Cached
   responses are reused within TTL, revalidated with ETag when stale, and used
   directly with `--offline` (error if cache is missing/mismatched URL). API
   responses are capped at 16 MiB and error bodies at 64 KiB.
5. Select the newest non-draft release for the requested channel (`stable`
   excludes prereleases; `rc` includes them) by SemVer comparison against the
   running package version. `--check` prints status and exits; `--dry-run`
   resolves the asset/checksum/plan and exits; `--force` allows applying the
   same version or bypassing the managed guard. Offline apply errors if a
   download would be required.
6. Locate asset `pyspace-<target>.tar.gz` (or `.zip` on Windows) and checksum
   metadata `SHA256SUMS` or `<asset>.sha256` (1 MiB cap). Download/checksum
   files into staging under `<cache>/self-update/`, verify the archive SHA-256
   (archive/executable cap 512 MiB), and remove staging on mismatch/failure.
   Missing asset/checksum is an error and the installed binary is untouched.
7. Apply the verified archive:
   - **Unix:** extract the binary to a temp sibling beside the target
     executable, chmod `0755`, and atomically rename over it.
   - **macOS:** additionally clear `com.apple.quarantine` best-effort with
     `xattr` and run a 5-second `--version` probe of the new binary; on failure
     print a clear Gatekeeper warning with `xattr -d com.apple.quarantine`
     guidance.
   - **Windows:** extract to `<exe>.new`; rename current to `<exe>.old` and
     move `.new` into place, or if the running binary cannot be renamed spawn
     a detached hidden PowerShell helper that waits for the current PID and
     performs the swap. Stale `*.old` sidecars are removed on normal program
     startup, skipped during self-update invocations.
8. Print the updated version and exit `0`.

## Shell completions

`pyspace completions` resolves the shell from the positional argument or from
the environment (`SHELL` basename, then shell markers such as `FISH_VERSION`,
`ZSH_VERSION`, `BASH_VERSION`, and `ELVISH_VERSION`; Windows defaults to
PowerShell when no POSIX shell is detected). It generates the script with
`clap_complete`, prefixes `# generated by pyspace`, and writes the per-shell
target path atomically.

- Existing completion files are skipped unless `--force` is passed; `--print`
  writes only stdout, and `--dry-run` reports `shell:`, `path:`, and `action:`
  without touching disk.
- Zsh and PowerShell profile updates use a managed `# pyspace completions`
  block. Missing `fpath`/`compinit` lines (Zsh) or the guarded `pyspace.ps1`
  source line (PowerShell) are appended once, incomplete managed blocks are
  repaired, and lines are never duplicated on repeat or `--force` installs.
  Existing profile symlinks and file permissions are preserved.
- Non-file completion targets fail with a clear error instead of being treated
  as installed; `--uninstall` removes the completion file and strips only the
  managed profile lines, leaving user content intact.

Exact paths and options are in
[`pyspace completions`](commands.md#pyspace-completions).

## Related guides

- [Getting started](getting-started.md)
- [Command reference](commands.md)
- [Project files](project-files.md)
- [Troubleshooting](troubleshooting.md)
