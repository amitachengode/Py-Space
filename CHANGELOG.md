# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.6.0] - 2026-12-31

### Added

- Cross-platform shell completion installer for `pyspace completions`: optional
  shell auto-detection (`bash`, `zsh`, `fish`, `powershell`, `elvish`), standard
  per-shell install paths, idempotent profile updates for Zsh and PowerShell,
  `--print`, `--force`, `--dry-run`, and `--uninstall`, with unit and CLI
  integration coverage in `tests/completions.rs`

### Fixed

- Hardened `pyspace completions` profile and target handling: incomplete or
  duplicated managed profile blocks are repaired, profile symlinks and existing
  permissions are preserved, non-file completion targets fail cleanly, and
  atomic temp files use exclusive creation
- Hardened downloads and archives across package/Python installs, build
  extraction, gitignore registry fetches, and self-update with bounded
  responses, entry-count and path-safety checks, partial-file cleanup, and
  clearer offline/error reporting
- Preserved manifest and lockfile state when `add`/`remove` fail, corrected
  wheel uninstall for `.data` payloads and RECORD-owned files, routed wheel
  headers into the virtualenv include tree, and fixed spaced `file://`
  dependency URLs in exports and lockfiles
- Tightened Python interpreter selection (explicit `.python-version` and
  `PYSPACE_PYTHON` pins, relative/tilde paths, versioned PATH scans), cache
  and registry validation/scoping, atomic lockfile writes, and several
  resolver/build/gitignore edge cases
- Made dependency-group lock closures extras/marker-aware, merged repeated
  source-package extras, and keyed path/git/PEP 723 ephemeral environments
  by content/source fingerprints so local edits invalidate cached envs
- Isolated PEP 517 scratch dirs and staged build environments, keyed built
  wheels by source identity and interpreter/platform, scoped no-digest wheel
  caching by source URL, and cleaned local source build scratch dirs after
  install/failure
- Centralized atomic file replacement for cache, metadata, lockfile,
  gitignore, registry, build, and self-update writes; made `cache prune`
  understand nested built-wheel and URL-scoped wheel caches
- Fixed `tool run` discovery on Python 3.14+ (ignore the `𝜋thon` interpreter
  alias) and made venv/console-script paths platform-aware for Windows
- Hardened publish metadata inspection to require exact top-level metadata
  entries and cross-check PEP 440 name/version identity against artifact
  filenames, and rejected embedded git credentials while redacting
  credential-bearing URLs from resolver/parse errors

## [0.5.0] - 2026-12-24

### Added

- System-aware self-update via `pyspace self update` (and the top-level
  `pyspace update` alias): GitHub Releases discovery with stable/`rc`
  channel SemVer filtering, ETag/last-checked metadata caching, optional
  `GITHUB_TOKEN`/`GH_TOKEN` authentication, and `PYSPACE_UPDATE_API_URL`
  override; `--check`, `--channel`, `--target`, `--force`, `--offline`, and
  `--dry-run` flags
- Platform target detection for Linux x86_64/aarch64, macOS x86_64/aarch64,
  and Windows x86_64 with `.tar.gz`/`.zip` archive selection, SHA-256
  verification against `SHA256SUMS` or `<asset>.sha256` before extraction,
  temporary staging under the user cache directory, and automatic cleanup
  on checksum mismatch or failure
- Managed-install protection for Homebrew, Cargo (`~/.cargo/bin`), Scoop,
  winget, and non-writable system paths that prints the recommended
  package-manager upgrade command and exits non-zero without touching files
  unless `--force` is passed
- OS-aware atomic binary replacement: Unix extracts to a temporary sibling
  with `0755` permissions and swaps via `rename`; Windows stages
  `pyspace.exe.new`, renames to `pyspace.exe.old` when permitted, or uses a
  short-lived detached helper waiting on the parent PID, with stale `*.old`
  sidecars pruned only after normal startup
- Release workflow now publishes `SHA256SUMS` and builds the Intel macOS
  (`x86_64-apple-darwin`) archive
- First-class macOS self-update support for Apple Silicon and Intel:
  explicit `aarch64-apple-darwin`/`x86_64-apple-darwin` plus `--target`
  overrides for `--check`/`--dry-run`; Homebrew detection for
  `/opt/homebrew`, `/usr/local/Cellar`, and symlinks into `Cellar`/`opt`;
  Cargo guidance updated to `cargo install --locked --path . --force`;
  best-effort clearing of `com.apple.quarantine` on the staged binary and a
  clear Gatekeeper execution warning; read-only parent directories fail
  cleanly with a permission/path hint before downloading
- Unit and CLI integration tests (local mock HTTP server, tempdirs) for
  target mapping (including macOS target overrides), channel filtering,
  managed-install blocking/`--force` (Cargo and Homebrew/Cellar),
  read-only parent handling, checksum mismatch and missing checksum
  handling, `--check`/`--dry-run`, offline cache behavior, ETag
  revalidation, and binary swap/extraction

### Security

- Self-update refuses `--target` overrides when actually applying an update
  (they remain supported for `--check` and `--dry-run`), preventing a
  mismatched-platform archive from replacing the running binary
- Bounded update API/error responses, checksum metadata (1 MiB), and release
  archives (512 MiB); checksum metadata is fetched before the archive and
  cache writes use create-new temporary files to avoid clobbering a
  pre-existing symlink/path

### Fixed

- Self-update read-only parent preflight now checks mode bits plus a real
  create/remove probe, producing a clean permission/path error for ACL,
  ownership, and read-only filesystem failures before any network I/O
- ETag revalidation only sends `If-None-Match` when a valid cached release
  body exists; a missing or corrupt cache body now triggers a full refetch
  instead of failing on a 304 response, and corrupt cache metadata is
  ignored cleanly
- Managed-install detection normalizes Windows extended-length path prefixes
  (`\\?\`), and Windows swap-helper spawn failure removes the staged `.new`
  binary; the macOS Gatekeeper execution probe is time-bounded

## [0.4.1] - 2026-12-24

### Security

- Hardened `pyspace build --binary`: sanitize path separators and control
  characters from manifest metadata before naming artifacts (including
  leading punctuation in directory fallbacks), validate an existing `.venv`
  interpreter and executable bundler before running them, reject symlinked
  output paths and artifacts and avoid traversing symlink directories,
  preserve non-UTF-8 paths in Nuitka arguments, and refuse symlink-following
  archive/checksum writes
- Binary output directories can no longer be the project root or its
  ancestors, home/temp roots or their ancestors, protected system trees
  (macOS `/System`, `/Library`, `/Applications`, `/private`, `/Volumes`,
  and Unix system roots), or traverse symlinks; `--clean` also refuses
  case-insensitive project control/source directories, symlink targets, and
  non-empty directories missing the `.pyspace-binary-output` marker or
  containing unrelated files, and recognizes interrupted Nuitka
  `<entry-stem>.dist`/`.bin` outputs
- Nuitka and PyInstaller artifact discovery now requires fresh output from
  the current run (ignoring stale executables/artifacts), rejects symlinked
  directories, and Nuitka standalone normalization refuses to recursively
  replace an unrelated existing directory
- Nuitka compiler detection handles quoted/spaced `CC` values and explicit
  Windows paths with executable suffixes, errors when an explicit `CC` does
  not resolve to an executable instead of silently falling back, and avoids
  accepting the macOS Command Line Tools shim when the tools are absent

### Fixed

- Binary-only build flags (including `--dry-run`) now require `--binary`,
  and `--binary` rejects incompatible `--sdist`, `--wheel`, and `--out-dir`
  flags instead of silently ignoring them
- `[tool.pyspace] python` is now honored by `pyspace venv`, normal
  `pyspace build`, and `pyspace which` (an explicit `--python` still wins)
- `pyspace remove --dry-run` now reports matching entries in PEP 735
  `[dependency-groups]` as well as regular and legacy dev dependencies

### Removed

- Removed the redundant `.github/workflows/binary-release.yml` workflow;
  `.github/workflows/release.yml` is the single tag-triggered binary
  release workflow

## [0.4.0] - 2026-12-24

### Added

- Standalone Python executable builds via `pyspace build --binary`:
  PyInstaller (default) and Nuitka backends, `--entry`/`--entry-point`
  (default `src/main.py`), `--mode onedir|onefile`, `--output`
  (default `dist/binaries`), `--auto-install`/`--no-auto-install`,
  `--archive` (`.tar.gz` on Unix, `.zip` on Windows), `--checksum`
  (`SHA256SUMS`), `--clean`, and `--dry-run`. Artifact names use only
  standard `[project]` `name`/`version` metadata
  (`<normalized-name>-<version>`, fallback `<dir>-0.0.0` with a warning)
  and append `.exe` on Windows. Missing bundlers are installed into the
  project `.venv` via `uv pip install` or `.venv` pip (bootstrapping pip
  when uv is unavailable), Nuitka builds check for a reachable C compiler
  with setup guidance and normalize standalone output directories to the
  artifact name, and archives/checksums are generated in Rust. Added
  unit/CLI coverage plus the multi-OS
  `.github/workflows/binary-release.yml` smoke-test/release workflow
  publishing per-OS archives and checksum files
- Bounded-concurrency HTTP fetching for resolver metadata prefetch, wheel
  downloads, and build-dependency installs, with configurable timeout,
  retry count, backoff base, and concurrency
  (`PYSPACE_HTTP_TIMEOUT_SECS`, `PYSPACE_HTTP_RETRIES`,
  `PYSPACE_HTTP_RETRY_BASE_MS`, `PYSPACE_HTTP_CONCURRENCY`)
- Conditional metadata cache with `ETag` / `Last-Modified` revalidation
  and sidecar cache metadata; warm `lock`, `sync`, `outdated`, and `info`
  calls reuse cached index responses
- Content-addressed wheel store (`wheels/<sha256>/<filename>`) with
  one-time unpacking into `wheels/<sha256>/unpacked/` and reflink /
  hardlink installation into `.venv` (safe copy fallback)
- `pyspace run --with <pkg>` resolves extra packages (plus project deps
  when inside a project) into a cached ephemeral environment under
  `envs/<hash>/` without modifying `pyproject.toml` or `pyspace.lock`
- PEP 723 inline script metadata: `pyspace run <script.py>` parses
  `# /// script` (`requires-python`, `dependencies`), honors
  `requires-python` during interpreter selection, and caches an isolated
  environment keyed by the script metadata hash
- `pyspace tool run <pkg> [args...]` runs a package's console script in an
  isolated cached ephemeral environment
- `pyspace lock --check` verifies `pyspace.lock` is fresh without rewriting
  it (non-zero exit when missing or stale), and `lock --offline` /
  `sync --offline` restrict resolution/install to cached metadata and
  artifacts
- `pyspace export --hashes` / `--no-hashes` emits or omits pip-compatible
  `--hash=sha256:...` lines from `pyspace.lock` (plain pins remain the
  default)
- PEP 735 `[dependency-groups]` support (`include-group` expansion,
  cycle/unknown-group errors) alongside legacy
  `[tool.pyspace] dev-dependencies`, with `--group <name>` and
  `--no-default-groups` on `sync`, `run`, `tree`, and `export`; `lock`
  resolves every declared group
- `pyspace cache dir` prints the resolved cache path and `pyspace cache
  prune` removes stale cache entries (default 30 days,
  `PYSPACE_CACHE_PRUNE_AGE_SECS` override) without touching active venvs
- Per-index credentials via `[[index]]` entries (or `[indexes.<url>]`) in
  `~/.config/pyspace/credentials.toml`, used for package index requests and
  `publish` with fallback to `PYPI_TOKEN`, `PYPI_USERNAME`+`PYPI_PASSWORD`,
  and legacy global `token`/`username`+`password`; clear errors for invalid
  index URLs and HTTP 401/403 auth failures

### Security

- Hardened wheel installation so packages can no longer overwrite virtualenv
  interpreter shims or activation scripts (`python`/`python3*`, `pip`/`pip3*`,
  `activate*`, `deactivate*`, and Windows variants) via `.data/scripts`,
  generated console scripts, or uninstall cleanup; generated wrappers unlink
  existing symlinks before writing
- Scoped cached index metadata by index URL and validated stored sidecar URLs
  so switching `PYPI_INDEX_URL` or project `index-url` never reuses metadata
  from another index; credential URL matching now normalizes URLs and prefers
  the most specific path prefix on path/query boundaries
- Hardened cache and workspace writes: `cache clean`/`prune` refuse dangerous
  roots (filesystem/system/temp/XDG ancestors), metadata/download/unpack/git
  clone/env creation use unique temporary paths and atomic renames or
  per-key locks, and `.gitignore` updates write atomically without
  overwriting unreadable or invalid-UTF-8 files
- Resolver now reports conflicts between duplicate source requirements and
  between source packages and index packages instead of silently overwriting;
  loopback HTTP publish repositories reject any embedded credentials

### Changed

- `PYSPACE_OFFLINE=1` now fails fast with actionable errors naming the
  missing metadata, wheel, or git clone and cache path instead of touching
  the network; cached metadata is served regardless of TTL
- Resolver prefetches metadata concurrently and `sync` downloads wheels
  concurrently while keeping deterministic output ordering
- `sync` now installs only the transitive closure of the selected groups
  and uninstalls packages outside that selection; `run` with group flags
  syncs the selected closure before executing
- Lockfiles now cover every PEP 735 dependency group, and `remove` also
  removes matching entries from `[dependency-groups]`
- `.gitignore` registry failures during `add`/`sync` now warn concisely and
  continue without failing or stalling the install; `PYSPACE_OFFLINE=1`
  avoids registry network requests and `PYSPACE_NO_GITIGNORE=1` disables
  management and warnings entirely

### Fixed

- `pyspace init` now always creates the managed `.gitignore` block, even in
  a fresh directory without `.git` or an existing `.gitignore` (still
  honoring `PYSPACE_NO_GITIGNORE=1`)
- Download and sync progress bars no longer leave duplicate or stale rows:
  per-file download bars join the shared `MultiProgress` before drawing,
  clear and detach on completion, failure, and retry, and completion lines
  print above active bars instead of corrupting the display

## [0.3.2] - 2026-12-21

### Fixed

- `pyspace publish` reports the friendly "no artifacts found — run
  `pyspace build` first" error when `dist/` does not exist yet, instead of a
  raw filesystem error
- `pyspace add /absolute/path` keeps absolute `file://` URLs instead of
  rewriting them relative to the project root, matching the documented
  behavior
- Explicit `--python` / `[tool.pyspace] python` specs now error with an
  install hint when no matching interpreter exists instead of silently
  falling back; `pyspace venv --clear` validates the interpreter before
  deleting the existing venv

## [0.3.1] - 2026-12-21

### Security

- Registry and publish repository URL validation only accepts real loopback
  hosts (`localhost`, loopback IPs) for plain HTTP, rejecting prefix-spoofed
  domains and URLs with embedded credentials
- Cache metadata filenames are sanitized against path traversal, cache clean
  refuses ancestors of `$HOME`/the current directory, and package/version
  URL path segments are percent-encoded
- sdist tar extraction rejects escaping symlinks/hard links and skips unsafe
  entry types, while preserving executable file modes and handling safe
  relative links
- Failed package downloads remove partial/corrupt files (including
  `pyspace python install`), so a retry never reuses a truncated artifact

### Fixed

- `pyspace python`/`which` default interpreter selection now picks the
  highest-versioned CPython instead of the lowest one
- Resolver now evaluates extras markers (`Requires-Dist: dep; extra == ...`)
  when a package is requested with extras, and handles dependency cycles
  without infinite recursion or dropping the cycle edge
- `add --dry-run` no longer creates `.venv` or updates `.gitignore`, and
  `remove` of a missing package no longer creates `.venv`
- `.gitignore` management is enabled by default again for projects without
  explicit `[tool.pyspace.gitignore]` settings (default `enabled`,
  `create_if_missing`, and `auto_update` were accidentally false)
- `sync --dry-run` now reports path/git source packages as pending, matching
  real sync behavior (sources are always rebuilt)
- `sync` uninstalls a previous version of a package before installing the
  new one, and uninstall no longer removes packages whose names share a
  prefix (e.g. removing `foo` no longer removes `foo-bar`)
- Console-script entry points with dotted attributes (e.g.
  `pkg.mod:Class.method`) generate valid wrappers, and `uninstall` removes
  scripts declared in `entry_points.txt`
- Distribution selection no longer falls back to an incompatible wheel when
  no compatible wheel or sdist is available
- Partial build environments are cleaned before rebuilding, and built-wheel
  cache keys now include the target interpreter/platform
- Simple-index version parsing handles wheels with build tags
- `requirement_name` parses direct references (`name @ file://...`) and tabs
  correctly

## [0.3.0] - 2026-12-20

### Added

- `.github/workflows/ci.yml` — run formatting, clippy (`-D warnings`), and
  offline locked tests on pushes and pull requests
- `pyspace gitignore sync|status|apply` — manage package-specific
  `.gitignore` rules (`# pyspace: <pkg>` sections in the managed block)
  fetched from the remote registry and cached under
  `$XDG_CACHE_HOME/pyspace/registry/gitignore` (ETag/TTL aware, HTTPS-only
  base with localhost exception for tests, safe-pattern validation)
- `add --no-gitignore` and `remove --keep-gitignore`, plus
  `[tool.pyspace.gitignore]` config (`enabled`, `create_if_missing`,
  `auto_update`, `ignore_packages`, `custom`)

### Changed

- Registry client now reads the registry's root `manifest.json` and resolves
  the `gitignore` namespace paths from `namespaces.gitignore.packages` /
  `.aliases` (legacy `gitignore/packages.toml` + `gitignore/aliases.json`
  remain the fallback). Absolute paths, `..`, schemes, and unsupported
  schema versions are rejected in favor of the legacy layout, and the new
  `updated_at` field in `packages.toml` is tolerated.
- Package `.gitignore` rules are no longer compiled into the binary:
  removed the hardcoded `src/gitignore_packages.toml` and
  `src/gitignore_aliases.json` defaults. Rules now come only from the
  remote registry (`https://raw.githubusercontent.com/amitachengode/pyspace-registry/main`)
  or its cache; with no network and no cache, package rules are skipped
  until `pyspace gitignore sync` runs.

### Security

- Remote `.gitignore` registry fetches are restricted to HTTPS
  (localhost HTTP allowed for tests), cached atomically only after
  TOML/JSON validation, and package patterns are sanitized before being
  written into managed `.gitignore` sections; hardcoded rules are removed
  from the binary

### Documentation

- Rewrote root `README.md` around install/quickstart, the command
  reference, configuration/environment variables, registry-backed
  `.gitignore` caching, and development checks; removed the redundant
  feature and roadmap lists
- Consolidated `agents/` guidance into three top-level files
  (`FEATURES.md`, `INSTRUCTIONS.md`, `RULE.md`) plus a short index; removed
  references to the deleted `prompts/`, `instructions/`, and `rules/` trees
- Corrected stale docs: root README now reflects v0.2 and includes
  `build`/`publish`, `doc/getting-started.md` documents release binaries and
  the build/publish loop, `doc/project-files.md` documents `[build-system]`,
  and `doc/troubleshooting.md` covers build/publish failures
- Aligned agent rules with the code: edition 2024, real `src/` layout,
  caret dependency ranges with committed `Cargo.lock`, and `doc/` (not
  `docs/`) as the user-guide directory
- Corrected remaining behavior docs: `add --dry-run` side effects, cache
  status scope, optional dependencies, `RUST_LOG` scope, unpinned git
  dependencies, and HTTPS guidance for `publish`

### Fixed

- `agents/INSTRUCTIONS.md` startup checklist no longer duplicates
  `RULE.md` twice or points at removed `agents/prompts/`
- `pyspace export --help` no longer claims a default output file of
  `requirements.txt`; output goes to stdout unless `-o`/`--output` is given
  (documented flag and `tree --dev` behavior added to the command reference)
- `pyspace activate` now emits only the eval-able script on stdout and
  shell-escapes paths (single quotes), so `eval "$(pyspace activate)"` works
  in bash and paths with quotes/`$()`/spaces are safe
- `pyspace publish` refuses non-HTTPS repository URLs (except localhost for
  local testing) to avoid leaking credentials over plain HTTP
- Lock freshness comparison is now semantic (order-insensitive for packages,
  dependencies and file lists), preventing false `--locked` mismatches from
  ordering differences
- `pyspace add` now propagates manifest-read errors before taking a snapshot
  (avoids rolling back with an empty backup)
- Python version specs with more than three components (e.g. `3.12.1.4`)
  no longer panic during interpreter selection — they are now rejected
- `pyspace init` now reports failures writing `.python-version` or the
  starter `src/main.py` instead of silently claiming success, and escapes
  the project name so it cannot inject TOML into `pyproject.toml`
- Cache-root precedence now matches the docs: `PYSPACE_CACHE_DIR` overrides
  `[tool.pyspace] cache-dir`, which overrides the XDG/default cache
- `pyspace sync --dry-run --locked` now performs the lockfile freshness
  check before returning, and dry-run no longer rewrites `.gitignore`
- `pyspace which` no longer claims `[tool.pyspace] python` won when it did
  not match and a lower-precedence source was selected
- `pyspace outdated` now surfaces index errors instead of silently
  reporting "all packages up to date" (and excludes source deps from counts)
- PEP 517 build environments are keyed by interpreter and platform in
  addition to build requirements, preventing cross-interpreter reuse
- `pyspace build` validates the backend's returned artifact extension
  (`.whl` for wheels, `.tar.gz`/`.zip` for sdists)
- Simple-index relative artifact URLs on non-PyPI mirrors now resolve
  against the mirror's own index URL; PyPI's file-host behavior is kept
- `pyspace publish` reads the Python tag from wheels with build tags
  correctly, and no longer unwraps artifact filenames
- `pyspace add` reports a rollback failure instead of hiding it
- `pyspace cache clean` refuses obviously unsafe roots (`/`, `$HOME`, the
  current directory) set via `PYSPACE_CACHE_DIR`
- Cache metadata tests now use tempdirs instead of the real global cache

## [0.2.0] - 2026-12-17

### Security

- Wheel extraction now rejects absolute paths and `..` components
  (zip-slip); previously a crafted wheel could write outside
  `site-packages`
- `entry_points.txt` console-script names and module targets are
  validated before generating wrappers — a malicious package could
  previously escape `venv/bin` or inject code into generated scripts
- Index-supplied distribution filenames must be plain basenames; `..`
  paths could escape the wheel cache
- PEP 517 build output filenames are validated as `.whl` basenames
- Managed-Python tar extraction rejects `..`/absolute entries and
  unsafe symlink targets (tar-slip / write-through-symlink)
- Git dependency remotes are restricted to `https?://`, `ssh://`,
  `git://`, `file://`, and scp-like `host:path` — `ext::`/`fd::`
  transports (arbitrary command execution) and option-injection
  remotes are rejected

### Added

- `pyspace remove --dry-run` — preview manifest and lockfile changes
  without writing anything
- `pyspace tree` — print the resolved dependency graph from `pyspace.lock`
- `pyspace export` — emit a `requirements.txt`-compatible pin list
  (`--dev`, `--with-dev`)
- `pyspace outdated` — compare locked versions against the index
- `pyspace upgrade [pkg...]` — re-resolve to newest compatible versions;
  with package args only those (and their transitive deps) float
- `pyspace activate` — print shell exports for the project `.venv`
- `pyspace shell` — spawn an interactive shell inside the project `.venv`
- `pyspace which` — show which interpreter the project resolves to and why
- `pyspace completions <shell>` — generate bash/zsh/fish/powershell/elvish
  completion scripts (clap_complete)
- `pyspace sync --locked` — fail when `pyspace.lock` is stale instead of
  silently re-resolving
- `[tool.pyspace] index-url` / `cache-dir` project config and
  `PYSPACE_CACHE_DIR` env override (precedence: env > project > default)
- Local path and git dependencies: `pyspace add ./dir`,
  `pyspace add git+https://...`, or PEP 508 direct references
  (`name @ file:...`, `name @ git+...`) in `pyproject.toml`. Path deps are
  stored relative to the project root; source packages are rebuilt on
  every `sync` and their dependencies resolve transitively
- `pyspace python uninstall <spec>` — remove pyspace-managed interpreter
  installs; warns when the project's `.venv` links into the removed
  interpreter
- `pyspace build [--sdist] [--wheel] [--out-dir <dir>]` — build the
  project's sdist and/or wheel into `dist/` via its PEP 517 backend;
  build requirements install into the shared isolated build-env cache
- `pyspace publish [--repository <url>] [--dry-run]` — upload `dist/`
  artifacts to PyPI (or any legacy-API endpoint, e.g. TestPyPI) with
  token/basic auth from env vars or `~/.config/pyspace/credentials.toml`
- `dist/` added to the managed `.gitignore` block

### Fixed

- Non-latest version pins now resolve their real transitive dependencies:
  the resolver fetches per-version metadata from PyPI's
  `{name}/{version}/json` endpoint (cached as `metadata/{name}@{version}`)
  instead of treating "deps unknown" as "no deps" — e.g. `requests==2.34.1`
  previously locked without urllib3/idna/certifi/charset-normalizer
- Simple-index fallback parsing fixed: distribution hrefs carry
  `#sha256=` fragments that broke the extension check (every file was
  skipped → "no distribution files found"); fragments are now stripped
  for filename/packagetype detection and the sha256 is reused as the
  digest

## [0.1.0] - 2026-12-16

### Added

- `pyspace run` with no command runs the project entry point
  `src/main.py` with the project interpreter
- Rust CLI scaffold (`pyspace`) with clap subcommands: `init`, `add`,
  `remove`, `sync`, `run`, `venv`, `lock` — all stubs pending implementation
- tracing-based logging (`RUST_LOG` aware), anyhow error handling
- `pyspace init` — scaffold `pyproject.toml` + `.python-version`
- `pyspace show` — print parsed project manifest info
- `src/project` module: project-root discovery and PEP 621 manifest parsing
  (`[project]`, `[project.optional-dependencies]`, `[tool.pyspace]`)
- `src/python` module: interpreter discovery (PATH, pyenv, uv pythons),
  version querying, `PYSPACE_PYTHON`/`.python-version` selection
- `pyspace python` — list discovered interpreters and the selected one
- `pyspace venv` — create `.venv` via `python -m venv --without-pip`;
  `--python` interpreter selection, `--clear` recreate, interpreter recorded
  in `.pyspace/venv.json`
- `src/pypi` module: PyPI JSON API client with simple-index fallback,
  PEP 503 name normalization, retry/backoff, `MetadataSource` trait for
  resolver testing, sha256-verified download plumbing (installer TODO)
- `pyspace info <pkg>` — show package versions and file metadata from the index
- `src/resolve` module: PEP 508 requirement parsing (pep508_rs), marker
  evaluation, DFS resolver with backtracking, requires-python filtering,
  extras propagation — offline-testable via `MetadataSource`
- `pyspace lock` now resolves project dependencies and prints the pin set
  (lockfile writing lands next)
- `pyspace.lock` TOML lockfile format (v1) with per-package files, hashes,
  and requires-dist
- `pyspace sync` — installs locked wheels into `.venv` site-packages:
  download with sha256 verification, cache dir reuse, `.data/` scheme
  routing (purelib/platlib/scripts), INSTALLER provenance marker
- `src/cache` module + `pyspace cache clean|status`: global cache at
  `$XDG_CACHE_HOME/pyspace` — wheel store with hash-verified reuse and
  JSON metadata cache with 5-minute TTL
- `pyspace add`/`remove` — toml_edit-based manifest updates (deps +
  `[tool.pyspace] dev-dependencies`), re-lock and sync; sync now
  uninstalls packages absent from the lockfile; `add --dry-run`
- `pyspace run <cmd>` — executes inside `.venv` (PATH + VIRTUAL_ENV),
  exit-code passthrough, console-script wrappers generated at install
  time from entry_points.txt
- sdist support — packages without wheels are built via PEP 517/518:
  unpack `.tar.gz`/`.zip`, resolve `[build-system]` requires into an
  isolated build env under the cache, drive `build_wheel` with an
  embedded Python script; built wheels cached for reuse
- managed `.gitignore` block (`# >>> pyspace >>>`) covering `.venv/`,
  `__pycache__/`, `*.py[cod]`, `.pyspace/`, egg-info and tool caches —
  ensured by `init`, `venv`, and `sync`; user content preserved
- Wheel platform-tag filtering — python/abi/platform tags (incl.
  compressed tag sets and abi3 forward-compat) are matched against the
  target interpreter, falling back to sdist when no wheel fits
- Terminal progress bars: per-file download bars and a package-level
  install bar via `MultiProgress`, plus `[+]`/`[-]` markers (TTY only)
- `sync` skips packages whose `{name}-{version}.dist-info` already
  exists; reports `all N packages up to date` when nothing to do
- `add`/`remove`/`sync`/`run` create `.venv` automatically when missing
- Resolver excludes pre-releases unless the specifier allows them
  (pip semantics)
- `add`/`remove` roll back the manifest edit when lock or sync fails,
  and validate requirement syntax before writing
- `pyspace python install <spec>` / `pyspace python use <spec>` —
  standalone CPython builds from python-build-standalone managed under
  `~/.local/share/pyspace/python`, with per-project `.python-version`
  pinning
- `init` pins `.python-version` to the interpreter that would actually
  be selected instead of a hardcoded `3.12`
- `.gitignore` extras: `[tool.pyspace] gitignore` project patterns and
  per-package rules from `~/.config/pyspace/config.toml` `[gitignore]`
  (applied while the package is locked)
- Tag-triggered GitHub release workflow (`.github/workflows/release.yml`)
  building binaries for Linux/macOS/Windows on `v*` tag pushes

### Fixed

- `pyspace info` and the resolver's `requires_dist` fallback now order
  versions by PEP 440 instead of lexicographically (`2.34.2` no longer
  loses to `2.9.2`)
- `pyproject.toml` edits no longer leave a stray empty `[tool]` table, and
  removing the last dev dependency prunes `[tool.pyspace]`/`[tool]`
  entirely
- `.venv` is recreated automatically when the selected interpreter
  changes (e.g. after `python use`); `python use` warns ahead of time
- `sync --dry-run` reports only packages not already installed
