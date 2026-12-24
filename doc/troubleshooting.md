# Troubleshooting

## `no virtualenv found at .venv — run pyspace venv first`

`sync` and `run` create `.venv` automatically, so this error means venv
creation itself failed — usually no usable interpreter. Check
`pyspace python` output and `.python-version`.

## `command '<x>' not found on PATH or in .venv/bin`

`pyspace run` only sees the venv's `bin/` plus your normal `PATH`. If a
package was just installed, re-run `pyspace sync`. If the command is a
Python module without a console script, use `pyspace run python -m <mod>`.

## `lockfile I/O error ... pyspace.lock: No such file or directory`

`sync` requires a lockfile. Run `pyspace lock` (or `pyspace add`, which
locks for you).

## `package '<name>' not found on index` / resolution conflicts

- Check the name on PyPI (`pyspace info <name>`).
- Version conflicts mean two requirements' specifiers don't overlap —
  loosen one (`>=` instead of `==`) or pin explicitly.
- `PYPI_INDEX_URL` can point at a mirror if PyPI is unreachable.

## sdist build failures

The error includes the backend's stderr tail. Common causes:

- **Missing compiler** — packages with C extensions need `cc`/`gcc` and
  Python headers. Pure-Python packages build fine anywhere.
- **Build backend can't be resolved** — the sdist's `[build-system]
  requires` must exist on the index; offline builds aren't supported.
- **Old `setup.py`-only packages** — handled via the legacy setuptools
  backend, but very old packages may still fail; check the stderr tail.

Retry after `pyspace cache clean` if a cached build env seems corrupt.

## `pyspace.lock is out of date — run pyspace lock`

`sync --locked` re-resolves your requirements in memory and compares the
result to the lockfile. This error means `pyproject.toml` changed since
the last lock — run `pyspace lock` (or `pyspace add`/`remove`, which lock
for you) and commit the updated `pyspace.lock`.

## Source dependency errors (`add ./dir`, `add git+…`)

- `` `./dir` is not a Python project directory `` — the path needs a
  `pyproject.toml` with a `[project]` table (name + version).
- `git clone failed` — check the URL is reachable; pyspace runs a shallow
  `git clone` into the cache dir (`cache/git/`). Clones are reused, so
  `pyspace cache clean` forces a fresh clone.
- `source path … has no pyproject.toml` during `sync` — the locked path
  moved or was deleted; fix the path in `pyproject.toml` and re-lock.
  Relative `file:` paths are resolved against the project root.
- Source packages rebuild on **every** `sync` — that's intentional so
  local edits are picked up. If a build keeps failing, check the package's
  own `[build-system]` requirements.

## `pyspace build` fails

- **Backend not found** — `[build-system].requires` must name a backend that
  exists on the index; the build env is created offline from cached wheels
  only if they are already there. Check `PYPI_INDEX_URL` if using a mirror.
- **Backend traceback** — the last lines of stderr are printed. For a
  setuptools project, ensure `[build-system]` exists (or is intentionally
  using the legacy backend) and that `src/` layout is declared correctly.
- **Nothing in `dist/`** — build both artifacts with plain `pyspace build`;
  `--sdist`/`--wheel` restrict output to one kind. Use `--out-dir` to choose
  a different destination.

## `pyspace build --binary` fails

- **Bundler not installed with `--no-auto-install`** — install the
  reported package (`pyinstaller` or `nuitka`) into `.venv`, or rerun
  without `--no-auto-install` so pyspace installs it via `uv pip install`
  or `<venv-python> -m pip install` (`.venv/bin/python` on Unix,
  `.venv\Scripts\python.exe` on Windows). When `uv` is unavailable and the
  venv lacks pip, pyspace bootstraps it with `python -m ensurepip
  --upgrade`. Run with `--dry-run` to preview the exact installer and
  bundler commands.
- **`no reachable C compiler found for Nuitka`** — install a C compiler
  (`gcc`/`build-essential` or `clang` on Linux, Xcode Command Line Tools
  with `xcode-select --install` on macOS, Visual Studio Build Tools/MSVC
  on Windows), or point `CC` at a compiler executable. pyspace checks
  `CC` first (quoted paths and flags are supported), then `cc`/`gcc`/`clang`
  on Unix or `cl`/`gcc`/`clang`/`cc` on Windows. An explicit `CC` that does
  not resolve to an executable is reported as an error; fix or unset it.
- **`CC is set to ... but does not resolve to an executable C compiler`** —
  the `CC` environment variable points at a missing or non-executable path,
  or a command that is not on `PATH`. Correct the path (quoting values with
  spaces) or unset `CC` to let pyspace use a default compiler.
- **Nuitka fails on Linux with `requires 'patchelf'`** — Nuitka standalone
  and onefile builds on Linux also need `patchelf` on `PATH` (for example
  `apt install patchelf` or `dnf install patchelf`). Install it before
  rerunning the build.
- **Artifact not found after the bundler exits** — check the streamed
  bundler output above the error. The entry point must exist (`--entry`
  defaults to `src/main.py`), and the selected mode/backend must produce a
  fresh expected output in `--output` (`dist/binaries` by default). Stale
  artifacts left over from an earlier build are ignored.
- **`refusing to replace existing directory ... while normalizing Nuitka
  output`** — Nuitka produced a `.dist` directory but `--output` already
  contains a directory with the artifact name that does not look like a
  previous binary output. Move or remove that directory, choose a different
  `--output`, or rerun with `--clean`.
- **Archive/checksum issues** — archives are generated in Rust as
  `<name>-<version>.tar.gz` (Unix) or `.zip` (Windows); `--checksum`
  writes `SHA256SUMS` beside them. Use `--clean` to remove stale output
  first. Output paths cannot traverse symlinks, be the project root or its
  ancestors, be home/temp roots or their ancestors, or lie in protected
  system trees (unless inside the project or temp directory). `--clean`
  refuses the project root or its ancestors, system/home/temp roots and
  protected system trees, project source/control directories, symlinks,
  non-empty directories without the `.pyspace-binary-output` marker, and
  directories containing unrecognized unrelated entries.

## `pyspace publish` fails

- **Offline cache misses** — `PYSPACE_OFFLINE=1` never hangs on the
  network; it fails fast when metadata, a wheel, or a git clone is not in
  the cache. The error names the missing artifact and cache path. Run the
  command once without `PYSPACE_OFFLINE` (e.g. `pyspace lock` and
  `pyspace sync`) to populate the cache, then retry offline.
- **Transient index failures** — 5xx/408/429 and network errors are retried
  with exponential backoff. Tune with `PYSPACE_HTTP_TIMEOUT_SECS`,
  `PYSPACE_HTTP_RETRIES`, `PYSPACE_HTTP_RETRY_BASE_MS`, and
  `PYSPACE_HTTP_CONCURRENCY`.
- **No credentials** — set `PYPI_TOKEN` (preferred), or `PYPI_USERNAME` +
  `PYPI_PASSWORD`, or add a matching `[[index]]` entry (or legacy
  `token`/`username`+`password`) in `~/.config/pyspace/credentials.toml`.
  Run `pyspace publish --dry-run` first: it prints the upload plan without
  needing credentials.
- **HTTP 401/403** — credentials were missing or rejected; check the token
  scope matches the repository/index URL in `credentials.toml` or
  `PYPI_TOKEN`.
- **Uploading to the wrong index** — the default is PyPI. For TestPyPI use
  `--repository https://test.pypi.org/legacy/`.
- **Rejected artifact** — check the filename/version matches an existing
  project on the target index; PyPI does not allow re-uploading the same
  version. Build a new version with `pyspace build`.

## `pyspace self update` fails

- **Managed install refused** — the error names the detected package
  manager (Homebrew under `/opt/homebrew` or `/usr/local/Cellar`/`opt`,
  Cargo under `~/.cargo/bin`, Scoop, winget, or a system path) and prints
  its upgrade command, such as `brew upgrade pyspace` or
  `cargo install --locked --path . --force`. Use that command, or pass
  `--force` to replace the binary in place.
- **`binary directory ... is not writable`** — pyspace checks that the
  parent directory can be written before downloading. Fix the directory
  permissions or upgrade through the package manager that installed it.
- **macOS Gatekeeper blocks the updated binary** — the updater clears
  `com.apple.quarantine` on the staged binary best-effort and prints a
  warning if the new binary cannot execute. Run `xattr -d
  com.apple.quarantine <path>` or allow pyspace in System Settings >
  Privacy & Security, and verify the archive checksum matches the release.
- **GitHub API / network error** — check connectivity and rate limits.
  `GITHUB_TOKEN` or `GH_TOKEN` authenticates API requests. Use
  `pyspace self update --check --offline` to inspect cached release
  metadata without network access; offline metadata lives under
  `<cache>/self-update/` and expires after a short TTL.
- **Missing asset or checksum mismatch** — the release must contain
  `pyspace-<target>.tar.gz`/`.zip` plus `SHA256SUMS` or
  `<asset>.sha256`. A mismatch deletes staging downloads and leaves the
  installed binary untouched. Verify the target with `--dry-run --target
  <triple>` and the channel with `--channel rc` when testing pre-releases.
- **`--target is only supported with --check or --dry-run`** — target
  overrides are for inspecting or planning another platform. Removing
  `--target` updates the host platform; a mismatched-target archive is never
  applied to the running binary.
- **`response ... exceeded the size limit`** — the updater rejects oversized
  API/error responses, checksum metadata, or archives. Verify the API URL
  (`PYSPACE_UPDATE_API_URL`) and release asset, then retry.
- **Swap failure** — the directory containing the pyspace binary may not be
  writable. Re-run with the permissions needed or upgrade via the package
  manager that installed it. On Windows a detached helper may finish the
  swap after the running process exits; stale `pyspace.exe.old` sidecars are
  cleaned up on the next normal startup. On macOS the Gatekeeper probe has a
  short timeout and reports a clear warning with `xattr` guidance instead of
  hanging if the new binary cannot execute.

## `.gitignore` keeps re-adding entries

That's intended — entries inside the managed block (markers
`# >>> managed by pyspace ... >>>` / `# <<< managed by pyspace <<<`) are
canonical. To exclude something anyway, put a negation outside the block.

## Package `.gitignore` rules are missing

Package rules are fetched from the remote registry
(`https://raw.githubusercontent.com/amitachengode/pyspace-registry/main`),
with namespace paths read from its root `manifest.json` (legacy
`gitignore/` paths are the fallback), and cached in
`~/.cache/pyspace/registry/gitignore`; none are bundled in the binary. If the cache is empty and the network is unavailable (or
`PYSPACE_OFFLINE` is set), no package sections are added, but `add`/`sync`
only print a short warning and continue — the install is never failed or
stalled by the registry. Run `pyspace gitignore sync` to refresh the cache,
then `pyspace gitignore apply` or `pyspace sync`. Check `pyspace gitignore
status` for the cache path, freshness, and
`PYSPACE_REGISTRY_URL`/`PYSPACE_REGISTRY_TTL_SECS` overrides.
`PYSPACE_NO_GITIGNORE=1` (or `[tool.pyspace.gitignore] enabled = false`)
disables all `.gitignore` management, registry fetches, and warnings
entirely; `PYSPACE_OFFLINE=1` skips registry network fetches and uses cached
rules (warning if the cache is stale/missing).

## Nothing works / weird state

```sh
pyspace cache clean     # wipe wheels, metadata, build envs
rm -rf .venv          # recreate the environment
pyspace venv && pyspace sync
```

For debugging, `RUST_LOG=debug pyspace sync` prints index requests and
interpreter details. The resolver itself does not emit per-decision logs yet;
use `pyspace tree` to inspect the resolved graph instead.
