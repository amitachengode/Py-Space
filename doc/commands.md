# Command reference

Global flags: clap provides `-h`/`--help` and `-V`/`--version`. There are no
project-selection or verbosity flags; verbosity is controlled by `RUST_LOG`
(e.g. `RUST_LOG=debug pyspace sync`). `PYPI_INDEX_URL` overrides the package
index for all commands that talk to PyPI.

## `pyspace init [name]`

Scaffold a project: writes `pyproject.toml` (PEP 621),
`.python-version`, a starter `src/main.py` (not overwritten if present),
and creates/updates the managed `.gitignore` block. The `.gitignore` block
is created even in a fresh directory that is not a git repository yet
(unless `PYSPACE_NO_GITIGNORE=1` is set). Refuses to overwrite an existing
`pyproject.toml`. `name` defaults to the current directory name.

```sh
pyspace init my-api
```

## `pyspace show`

Print project name, version, root, manifest path, configured Python, and
all dependency declarations (`dependencies`, `optional-dependencies`,
legacy `dev-dependencies`, and PEP 735 `[dependency-groups]`). Must be
run inside a project.

## `pyspace python [install <spec>] [use <spec>] [uninstall <spec>]`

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
- `python uninstall <spec>` — remove pyspace-managed installs matching
  the spec (`3`, `3.12`, or `3.12.1`). Only interpreters under
  `~/.local/share/pyspace/python/` can be removed — system, pyenv, and uv
  pythons are refused. Prints a note when the project's `.venv` links
  into the removed interpreter (it must be recreated with
  `pyspace venv --clear`).

Selection precedence everywhere: explicit spec (`--python` flag or
`[tool.pyspace] python`) → `PYSPACE_PYTHON` → `.python-version` →
highest-versioned CPython (then highest-versioned interpreter).

## `pyspace venv [--python <spec>] [--clear]`

Create `.venv` using `python -m venv --without-pip` (no pip inside for
normal pyspace installs — pyspace installs wheels itself; standalone binary
builds may bootstrap pip via `ensurepip` when needed to install a bundler).
Fails if `.venv` already exists unless `--clear` is passed, which deletes
and recreates it. Afterwards the managed `.gitignore` block is ensured.

## `pyspace add <requirement> [--dev] [--dry-run] [--no-gitignore]`

Add a PEP 508 requirement string (e.g. `requests>=2.31`,
`httpx; python_version >= "3.10"`) to `pyproject.toml` — preserving your
formatting — then re-lock and sync. `.venv` is created automatically if
missing. `--dev` targets `[tool.pyspace] dev-dependencies`. `--dry-run`
validates the requirement and reports what would happen without touching
anything (including `.venv` or `.gitignore`); if locking or syncing fails
the manifest edit is rolled back. Note that `--dry-run` is not strictly
read-only: it may clone a `git+` dependency to read its metadata.
`--no-gitignore` skips automatic package `.gitignore` rule updates for the
invocation.

Local directories and git repositories can be added directly:

```console
$ pyspace add ./local-pkg          # path → `name @ file:local-pkg`
$ pyspace add ../shared-lib        # `..` paths are stored relative to the project root
$ pyspace add git+https://github.com/org/repo.git
```

Path dependencies are stored as `name @ file:<path>` with the path
relative to the project root when possible (absolute paths stay absolute),
so the manifest survives moving the project directory. Git dependencies
are stored as `name @ git+<url>` and cloned into the cache dir on lock.
Both are rebuilt from source on every `sync` (edits are picked up), and
their own `dependencies` are resolved transitively. Git dependencies track
the remote's default branch — the lockfile records no commit, so they are
not fully reproducible across machines.

## `pyspace remove <name> [--dry-run] [--keep-gitignore]`

Remove matching entries from `dependencies`, legacy `dev-dependencies`, and
PEP 735 `[dependency-groups]` (matched by normalized name), then re-lock
and sync. When something is removed, `.venv` is created automatically if
missing; removing a package that isn't in the manifest is a no-op that
leaves `.venv` untouched. Packages no longer in the lockfile are uninstalled
from `.venv`. `--dry-run` shows what would be removed without writing
anything. `--keep-gitignore` leaves managed `.gitignore` sections for the
removed package in place.

## `pyspace lock [--upgrade] [--check] [--offline]`

Resolve all dependencies against PyPI (honoring markers, `requires-python`,
and version specifiers) and write `pyspace.lock`. Does not touch `.venv`.
Resolution covers regular `dependencies`, legacy `[tool.pyspace]
dev-dependencies`, and every PEP 735 `[dependency-groups]` entry (with
`include-group` expanded), so the lockfile can serve any `--group`
selection later. `--upgrade` is accepted for forward compatibility but
currently has no effect — `lock` always resolves to the newest compatible
versions. `--check` verifies the existing lockfile is semantically fresh
and exits non-zero without rewriting it when missing or out of date
(useful in CI). `--offline` (or `PYSPACE_OFFLINE=1`) uses only cached
metadata and fails fast when a package is missing from the cache.

## `pyspace sync [--dry-run] [--locked] [--group <name>]... [--no-default-groups] [--offline]`

Install everything pinned in `pyspace.lock` into `.venv`, then uninstall
anything installed that is no longer selected. `.venv` is created
automatically if missing (`--dry-run` never creates one). Packages with no
wheel are built from their sdist via PEP 517 (see
[how-it-works](how-it-works.md#sdist-builds)); path/git dependencies are
rebuilt from their source checkout. Already-installed packages are
skipped. `--dry-run` lists what would be installed. `--locked` verifies
the lockfile is fresh (re-resolves in memory and compares pins) and fails
with "run `pyspace lock`" when it isn't — useful in CI.

By default sync installs the transitive closure of `dependencies` plus the
`dev` group (PEP 735 `[dependency-groups].dev` and legacy
`[tool.pyspace] dev-dependencies`). `--group <name>` adds another PEP 735
group (repeatable; `include-group` entries are expanded), and
`--no-default-groups` omits the default `dev` group. `--offline` (or
`PYSPACE_OFFLINE=1`) installs only from cached metadata/wheels and fails
fast with an actionable error if an artifact is missing. On an interactive
terminal, `sync` shows an overall package progress bar plus per-file
download bars in one shared display; they are hidden when stderr is not a
TTY and cleared as each download completes, fails, or retries.

## `pyspace run [--with <pkg>]... [--group <name>]... [--no-default-groups] [command] [args...]`

Run any command with `.venv/bin` (or `.venv\Scripts` on Windows) first on
`PATH` and `VIRTUAL_ENV` set —
`.venv` is created automatically if missing. Console scripts installed by
packages work directly, and the child exit code is propagated. With no
command, runs `src/main.py` with the project interpreter.

- `--with <pkg>` (repeatable) resolves the extra package(s) — plus selected
  project dependencies when inside a project — into a cached ephemeral
  environment under `<cache>/envs/<hash>/.venv`. It never edits
  `pyproject.toml` or `pyspace.lock`. Bare paths and `git+` URLs are
  accepted like `pyspace add`. Outside a project,
  `pyspace run --with <pkg> <command>` works standalone.
- `--group <name>` / `--no-default-groups` select dependency groups for the
  project environment (or the project portion of a `--with` ephemeral
  environment). Without `--with`, passing either flag syncs the selected
  closure into `.venv` before running; without group flags `run` keeps its
  existing no-sync behavior.
- **PEP 723 inline scripts:** when the first argument is a Python file with
  a `# /// script` block, pyspace parses `requires-python` and
  `dependencies`, selects a matching interpreter, builds/reuses an isolated
  cached environment keyed by the script metadata hash, and runs the script
  with that interpreter. `--with` can add extra packages to the same env.
  The script's remaining arguments are passed through.

```sh
pyspace run --with rich python -c "from rich import print; print('[bold]hi[/bold]')"
pyspace run script.py arg1 arg2
pyspace run                  # runs src/main.py
pyspace run python script.py
pyspace run pytest -x
```

## `pyspace tool run <pkg> [args...]`

Resolve `<pkg>` (with an optional PEP 508 version specifier, e.g.
`black==24.10.0`, or a local path) into an isolated cached ephemeral
environment and execute its console script with the remaining arguments.
The tool name is matched against the package name, or the single console
script the package installs when the names differ. Works outside a project
and never modifies the current project's manifest or lockfile; stdout/stderr
and the exit code belong to the tool.

## `pyspace tree [--dev] [--group <name>]... [--no-default-groups]`

Print the resolved dependency graph from `pyspace.lock` — each locked
package with its `requires_dist` children, indented by depth. By default
the roots are `dependencies` plus the default `dev` group. `--group`
adds another PEP 735 group (repeatable), `--no-default-groups` omits the
default `dev` group, and `--dev` restricts the roots to dev requirements
(plus any `--group` additions).

## `pyspace export [-o <file>] [--dev] [--with-dev] [--group <name>]... [--no-default-groups] [--hashes|--no-hashes]`

Write a `requirements.txt`-compatible pin list to **stdout** by default:
every locked package reachable from `dependencies` (plus dev/groups with
the flags) as `name==version`, or `name @ git+...` / `name @ file://...`
for source dependencies (paths emitted absolute). `-o`/`--output` writes
to a file instead (relative paths resolve against the project root) and
prints a confirmation line. `--group <name>` adds a PEP 735 dependency
group (repeatable) and `--no-default-groups` omits the default `dev`
group. `--hashes` appends pip-compatible `--hash=sha256:<digest>` lines
from the files recorded in `pyspace.lock`; output is plain pins by default
(`--no-hashes` explicitly disables hashes).

## `pyspace outdated`

Compare each locked package against the index and list version upgrades.
Path/git dependencies are skipped (they have no index version).

## `pyspace upgrade [pkg...]`

Re-resolve to the newest compatible versions and re-lock + sync. With no
arguments everything floats; with package names only those packages (and
their transitive dependencies) are upgraded while the rest stay pinned.

## `pyspace activate`

Create `.venv` if missing and print the shell commands that put it on
`PATH` — evaluate with e.g. `eval "$(pyspace activate)"`. Output uses
POSIX shell syntax or fish syntax when `$SHELL` contains `fish`.

## `pyspace shell`

Create `.venv` if missing and spawn an interactive shell (`$SHELL`) with
the project `.venv` activated.

## `pyspace which`

Show which interpreter the project resolves to (and which precedence
source selected it) plus the `.venv` sync state.

## `pyspace completions <bash|zsh|fish|powershell|elvish>`

Print a shell completion script to stdout, e.g.
`pyspace completions bash > ~/.local/share/bash-completion/completions/pyspace`.

## `pyspace info <package>`

Show metadata from PyPI: version count, up to 10 newest releases with file
and wheel counts, up to 5 latest-version files with `requires-python`
values, and `Requires-Dist` for the latest version. `--index-url <url>`
overrides the index (the `PYPI_INDEX_URL` env var is also honored by all
index access).

## `pyspace cache clean | status | dir | prune`

Manage the global cache at `~/.cache/pyspace` (`$XDG_CACHE_HOME/pyspace`
when set, or `PYSPACE_CACHE_DIR` when exported). A project's
`[tool.pyspace] cache-dir` overrides the cache used by project operations
but is not inspected by these subcommands:

- `status` — top-level wheel and metadata JSON entry counts plus their
  top-level sizes (content inside wheel subdirectories, build envs, and git
  clones are not counted)
- `clean` — delete the whole cache (wheels, metadata, build envs, git clones)
- `dir` — print the resolved cache directory path
- `prune` — remove stale entries from `envs/`, `build/`, `wheels/`,
  `metadata/`, and `git/` that have not been touched within the age window
  (default 30 days; override with `PYSPACE_CACHE_PRUNE_AGE_SECS`). Active
  project `.venv`s are never touched, and cached wheels hardlinked or
  reflinked into a venv remain usable after pruning; reused ephemeral envs
  and build envs refresh their marker mtimes so they stay fresh.

`clean` and `prune` refuse unsafe cache roots (for example `/`, `$HOME`,
`/tmp`, or ancestors of the current directory/XDG directories). Cached index
metadata is scoped to the configured index URL so switching indexes never
reuses another index's responses.

Index metadata is cached with `ETag` / `Last-Modified` conditional
revalidation (5-minute TTL), wheels are stored content-addressed by sha256
and linked into `.venv` via reflink/hardlink with copy fallback. Network
tuning: `PYSPACE_HTTP_TIMEOUT_SECS`, `PYSPACE_HTTP_RETRIES`,
`PYSPACE_HTTP_RETRY_BASE_MS`, `PYSPACE_HTTP_CONCURRENCY`. With
`PYSPACE_OFFLINE=1` cached artifacts are used offline and missing ones fail
fast with an actionable error.

## `pyspace self update [--check] [--channel <stable|rc>] [--target <triple>] [--force] [--offline] [--dry-run]`

Check for, verify, and apply a pyspace release from
[GitHub Releases](https://github.com/amitachengode/Py-Space/releases).
`pyspace update` is a top-level alias for `pyspace self update`.

- `--check` — print the current and latest versions and exit without
  downloading the archive or modifying the binary.
- `--channel <stable|rc>` — select `stable` (default, excludes pre-releases)
  or `rc` (includes SemVer pre-releases).
- `--target <triple>` — override host OS/architecture detection for
  inspection or tests; accepted only with `--check` or `--dry-run` (applying
  an update with `--target` is rejected so a mismatched platform asset
  cannot overwrite the running binary). Supported targets are
  `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`,
  `x86_64-apple-darwin`, `aarch64-apple-darwin`, and
  `x86_64-pc-windows-msvc`; release assets are named
  `pyspace-<target>.tar.gz` on Unix and `pyspace-<target>.zip` on Windows.
- `--force` — bypass managed-install protection, or re-apply the current
  version when the latest release matches it.
- `--offline` — do not touch the network; report cached release metadata if
  available (applying an update still requires network access to download
  the archive).
- `--dry-run` — resolve the target, release metadata, asset URLs, archive
  checksum, and replacement plan without downloading or modifying binaries.

The command queries the GitHub Releases API (owner/repo constants in
`src/self_update.rs`), caches the response body plus ETag and last-checked
timestamp under `<cache>/self-update/` with a short TTL, and compares
SemVer versions against the running binary's package version. Optional
`GITHUB_TOKEN` or `GH_TOKEN` credentials authenticate API requests;
`PYSPACE_UPDATE_API_URL` overrides the API endpoint for tests and
`PYSPACE_UPDATE_TTL_SECS` overrides the cache TTL.

Before applying an update, `pyspace` downloads the checksum metadata
(`SHA256SUMS`, or `<asset>.sha256`) first and then the platform archive into
a temporary staging directory under the cache directory, and verifies the
archive's SHA-256 digest before extracting anything. API responses, error
bodies, checksum metadata, and archives are size-bounded to avoid unbounded
memory/disk use from a hostile or broken endpoint (archives up to 512 MiB,
checksum metadata up to 1 MiB). A mismatch, missing asset, or missing
checksum deletes the staging artifacts and exits non-zero without touching
the installed binary.

Managed installs detected from the canonical current executable path —
Homebrew (`/opt/homebrew/...`, `/usr/local/Cellar/...`,
`/opt/homebrew/Cellar/...`, and symlinks resolving into `Cellar`/`opt`),
Cargo (`~/.cargo/bin`), Scoop, winget, and non-writable system paths such
as `/usr/bin` or `/usr/local/bin` — are refused without `--force`; the
recommended package-manager upgrade command is printed and the command
exits non-zero without touching files. Homebrew prints
`brew upgrade pyspace`, and Cargo prints
`cargo install --locked --path . --force`. If the directory containing the
binary is read-only and cannot be replaced, the update fails cleanly with
the parent path and a permission hint before downloading anything; this
preflight checks both mode bits and an actual create/remove probe to catch
ownership, ACL, and read-only filesystem restrictions.

On Unix the verified binary is extracted into a temporary file beside the
target executable, chmodded to `0755`, and atomically swapped into place
with `rename`. On macOS the staged binary also has its
`com.apple.quarantine` extended attribute cleared best-effort before the
swap, and if the updated binary cannot execute afterwards (for example
because Gatekeeper blocked it) a clear warning with `xattr -d
com.apple.quarantine` guidance is printed. On Windows the new binary is
staged as `pyspace.exe.new` beside the target; the running binary is
renamed to `pyspace.exe.old` when permitted, or a short-lived detached
helper waits for the parent PID and finishes the swap. Stale `*.old`
sidecar binaries are pruned after normal startup (not during self-update).

Exit code `0` means up to date, check succeeded, dry-run succeeded, or the
update was applied; network/API errors, missing assets/checksums, checksum
mismatches, swap failures, offline updates requiring downloads, and blocked
managed installs exit non-zero.

## `pyspace gitignore sync | status | apply [--dry-run]`

Manage the package-specific rules written into the managed `.gitignore`
block. Rules are fetched from the remote registry
(`https://raw.githubusercontent.com/amitachengode/pyspace-registry/main`),
whose root `manifest.json` declares the `gitignore` namespace file paths
(legacy `gitignore/packages.toml` + `gitignore/aliases.json` are used if
the manifest is absent or invalid). The registry is cached under
`$XDG_CACHE_HOME/pyspace/registry/gitignore`
(`~/.cache/pyspace/registry/gitignore` by default); no package rules are
compiled into the binary.

- `sync` — force-refresh the registry cache (honors ETag; prints the
  resolved source, package/alias counts, and cache location)
- `status` — show cache freshness, registry source, and the managed
  package sections in the current project
- `apply` — re-scan manifest dependencies and add/remove managed package
  sections; `--dry-run` prints the planned changes without writing

Environment: `PYSPACE_REGISTRY_URL` overrides the registry base (HTTPS
only, except localhost for tests), `PYSPACE_REGISTRY_TTL_SECS` overrides
the 24-hour cache TTL, `PYSPACE_OFFLINE` disables network fetches (cached
rules are used; a warning is printed when stale/missing), and
`PYSPACE_NO_GITIGNORE` disables management, registry fetches, and warnings
entirely. During `add`/`sync`, registry failures never fail the command:
pyspace warns concisely and continues without per-package rules.

## `pyspace build [--sdist] [--wheel] [--out-dir <dir>] [--python <spec>]`

Build the project's distributables with its PEP 517 build backend into
`dist/` (both sdist and wheel by default; the flags restrict to one).
Build requirements from `[build-system] requires` are resolved and
installed into an isolated cached env — the same machinery used for sdist
installs. The wheel is built directly from the source tree (like
`pip wheel .`), not via the sdist. `--python` overrides the interpreter
used to run the backend.

### `pyspace build --binary`

Build a standalone executable for the project with PyInstaller or Nuitka
instead of sdist/wheel:

```sh
pyspace build --binary
pyspace build --binary --entry src/cli.py --mode onefile --archive --checksum
pyspace build --binary --backend nuitka --output release/bin
pyspace build --binary --dry-run
```

Options:

- `--entry <path>` / `--entry-point <path>` — entry script, default
  `src/main.py` (resolved relative to the project root).
- `--backend <pyinstaller|nuitka>` — bundler, default `pyinstaller`.
- `--mode <onedir|onefile>` — PyInstaller mode (Nuitka uses standalone /
  onefile), default `onedir`.
- `--auto-install` / `--no-auto-install` — auto-install the bundler into
  `.venv` when missing (default on); `--no-auto-install` fails immediately
  with an install hint instead.
- `--output <path>` — output directory, default `dist/binaries` (relative
  to the project root). It must not traverse a symlink under the project,
  be the project root or its ancestor, be a home/temp root or their
  ancestor, or lie in a protected system tree (unless inside the project
  or temp directory).
- `--archive` — emit `<name>-<version>.tar.gz` on Unix or `.zip` on
  Windows containing the built executable or onedir folder.
- `--checksum` — write `SHA256SUMS` for the archive (or executable when no
  archive was requested) in the output directory.
- `--clean` — remove the previous pyspace binary output before building.
  Refuses unsafe targets (the project root or its ancestors, home/temp/
  system roots and protected system trees, project control/source
  directories, symlinks, and directories without the pyspace output marker
  or containing unrelated files).
- `--dry-run` — print the resolved entry point, artifact name, installer
  command (if the bundler is missing), and bundler command without
  creating a venv or running anything.

Binary-only options require `--binary`, and `--binary` cannot be combined
with `--sdist`, `--wheel`, or `--out-dir`. Naming uses standard `[project]`
metadata only — no `[tool.pyspace.binary]` section is needed. The base name
is `<normalized-project>-<version>` (PEP 503 normalization, lowercase with
`-`; unsafe filename characters are replaced with `-`); if `version` is
missing it falls back to `<directory-name>-0.0.0` with a warning. On
Windows the executable gets an `.exe` suffix.

The project `.venv` is created if absent (with pip when `uv` is unavailable,
or with `--without-pip` plus a `python -m ensurepip --upgrade` bootstrap
when an existing venv lacks pip). If the selected bundler is not installed,
pyspace installs it into `.venv` with `uv pip install --python <venv-python>`
when `uv` is on `PATH`, otherwise with `<venv-python> -m pip install` (for
example `.venv/bin/python` on Unix or `.venv\Scripts\python.exe` on Windows);
a clear error is reported if installation fails or the bundler is still
missing. For `nuitka`, pyspace first checks for a reachable C compiler (`CC`,
then `cc`/`gcc`/`clang` on Unix or `cl`/`gcc`/`clang`/`cc` on Windows) and
prints platform setup guidance when none is found; an explicit `CC` that
does not resolve to an executable compiler is an error. Nuitka on Linux also
requires `patchelf` on `PATH` (Nuitka reports a clear `FATAL` message if it
is missing). Bundler output is streamed to the terminal, and bundler
failures are returned as typed errors. Paths passed to PyInstaller include
`--name`, `--onedir`/`--onefile`, `--distpath`, `--workpath`, `--specpath`,
and `--noconfirm`; Nuitka receives `--standalone`/`--onefile`,
`--output-dir=<dir>`, `--output-filename=<name>`,
`--assume-yes-for-downloads`, and `--remove-output`. Stale artifacts from a
previous run are not treated as fresh output, and a Nuitka normalization
step refuses to recursively replace an existing directory unless it looks
like a previous binary output (or `--clean` was used).

## `pyspace publish [--repository <url>] [--dry-run]`

Upload `dist/` artifacts (`.whl`, `.tar.gz`, `.zip`) to a package index
via the legacy upload API. `--repository` defaults to PyPI
(`https://upload.pypi.org/legacy/`); for TestPyPI use
`https://test.pypi.org/legacy/`.

Credentials are resolved for the target repository/index, first match wins:

1. A matching `[[index]]` entry in `~/.config/pyspace/credentials.toml`
   (longest normalized URL path prefix wins on a path/query boundary;
   scoped to the index/repository URL)
2. `PYPI_TOKEN` (sent as `__token__:<token>`)
3. `PYPI_USERNAME` + `PYPI_PASSWORD`
4. Legacy global `token = "..."` or `username`/`password` keys in
   `~/.config/pyspace/credentials.toml`

```toml
[[index]]
url = "https://upload.pypi.org/legacy"
token = "pypi-..."

[[index]]
url = "https://private.example/simple"
username = "alice"
password = "secret"
```

Package index access (`lock`, `sync`, `add`, `outdated`, `info`, …) uses the
same scoped credentials for requests under the index URL (and for file
downloads on the same origin). Global/env credentials are never sent to
unrelated file hosts. Authentication failures (HTTP 401/403) report the URL
and point at `credentials.toml` / `PYPI_TOKEN`.

`--dry-run` prints the upload plan (files, types, sha256) without
credentials or network access. Use an `https://` endpoint for real uploads —
basic-auth credentials should never be sent over plain HTTP, and plain
`http://localhost` testing endpoints reject any embedded URL credentials.
