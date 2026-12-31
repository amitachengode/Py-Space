[← Docs Index](./README.md) · [Root README](../README.md)

# Troubleshooting

Common failures grouped by area, each with the symptom you see, the likely
cause, and a fix. For exact flags see the [command reference](commands.md); for
file and path rules see [Project files](project-files.md).

## Install and self-update

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| `pyspace: command not found` | The binary directory is not on `PATH` (or pyspace was never built/installed). | Add the install directory (for example `~/.cargo/bin`) to `PATH`, or rebuild with `cargo build --release` and invoke `target/release/pyspace`. Verify with `pyspace --version`. |
| `pyspace is installed via <manager> ... refusing to overwrite it` | The running binary is inside a package-manager or system location (Homebrew, Cargo `~/.cargo/bin`, Scoop, winget, `/usr/bin`, etc.). | Run the upgrade command printed in the error (`brew upgrade pyspace`, `cargo install --locked --path . --force`, `scoop update pyspace`, `winget upgrade pyspace`, or your system package manager), or pass `--force` to replace the binary in place. |
| `` binary directory `<dir>` is not writable; cannot replace `<path>` `` | The parent directory of the executable cannot be written. | Fix directory ownership/permissions, or upgrade through the package manager that owns the binary. Pyspace checks this before downloading. |
| `--target is only supported with --check or --dry-run` | `--target` is for inspecting/planning another platform, not applying its asset. | Drop `--target` to update the host, or keep it only with `--check`/`--dry-run`. |
| `unsupported platform <os>/<arch>` / `invalid target triple` | No default asset mapping for this host/arch, or the override contains invalid characters. | Pass a supported target with `--check`/`--dry-run`: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `x86_64-apple-darwin`, `aarch64-apple-darwin`, or `x86_64-pc-windows-msvc` (only allowed characters are ASCII alphanumerics plus `-`, `_`, `.`). |
| `` no releases found for channel `<channel>` `` or missing asset/checksum | The release has no matching non-draft release, no `pyspace-<target>.tar.gz`/`.zip`, or no `SHA256SUMS`/`<asset>.sha256`. | Try `--channel rc` for pre-releases, check `--check`/`--dry-run --target <triple>`, or wait for a complete release. Missing assets leave the current binary untouched. |
| `checksum mismatch ...` / `archive extraction failed` | Downloaded archive failed verification or could not be unpacked; staging is removed. | Retry; if it persists, check `PYSPACE_UPDATE_API_URL`, proxy/mirror behavior, and the release assets. |
| `response ... exceeded the size limit` | API response, error body, checksum file, archive, or executable exceeded its cap (16 MiB API, 64 KiB error body, 1 MiB checksum, 512 MiB archive/executable). | Verify the release API URL and asset, then retry. |
| `offline mode: no cached update metadata ...` / `offline mode: cached latest release is ...` | `--offline`/`PYSPACE_OFFLINE` was set with no cached release metadata, or cached metadata shows an update while downloading/applying it requires network access. | Run once online (for example `pyspace self update --check`) to populate `<cache>/self-update/`, or unset `PYSPACE_OFFLINE`/drop `--offline`. `--check --offline` works only with cached metadata. |
| `network error while querying ...` / `GitHub API error (HTTP ...)` / HTTP 403 rate limits | Connectivity failure or unauthenticated GitHub API limit. | Check connectivity/proxy; set `GITHUB_TOKEN` or `GH_TOKEN` (checked first), and use `PYSPACE_UPDATE_TTL_SECS` (default 300 s) to adjust metadata caching. |
| macOS: updated binary blocked by Gatekeeper | Quarantine attribute or local security policy rejects the new binary. | Pyspace clears `com.apple.quarantine` best-effort and probes the new binary. Follow the printed guidance: `xattr -d com.apple.quarantine <path>` or allow it in System Settings > Privacy & Security. |
| Windows: updated binary not active yet / stale `.old` file | The running executable could not be renamed, so a detached helper performs the swap after exit; old sidecars are cleaned on normal startup. | Wait for the current process to exit, then run `pyspace --version`. If a stale `pyspace.exe.old` remains, start pyspace normally once; self-update invocations intentionally skip sidecar cleanup. |
| Swap failed despite writable directory | Filesystem permissions, antivirus lock, or rename restriction. | Re-run with the required permissions, or upgrade through your package manager. Use `--dry-run` to inspect the planned replacement first. |

## Shell completions

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| `could not detect the current shell; pass one explicitly ...` | `SHELL` and shell-specific variables are unset or unrecognized. | Pass a shell explicitly: `pyspace completions bash` (or `zsh`, `fish`, `powershell`, `elvish`). |
| `Completions for <shell> are already installed at <path> (use --force to overwrite).` | The completion file already exists; pyspace skips by design to stay idempotent. | Keep the existing file or rerun with `--force` to replace it. |
| `failed to write completions to ...` / `failed to update shell profile ...` | The target config/data directory or profile is not writable. | Fix ownership/permissions on the reported path, or use `--print` to obtain the script and install it manually. |
| `completion target <path> exists but is not a regular file` | A directory or other non-file entry occupies the standard completion path. | Move or remove that entry manually, then rerun `pyspace completions`; pyspace leaves it untouched. |

## Project and manifest

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| `no pyproject.toml found in <dir> or any parent directory` | Current directory is outside a project, or no ancestor has `pyproject.toml`. | `cd` into the project (or a subdirectory) or create one with `pyspace init` in an empty directory. |
| `pyproject.toml is missing the [project] table` / `project name is missing or empty` | Manifest lacks `[project]` or has a blank `name`. | Add a `[project]` table with a non-empty `name`. |
| `failed to parse <path>: ...` | Invalid TOML or wrong field shape. | Fix the reported TOML location. Check `[dependency-groups]` entries are strings or `{ include-group = "..." }`. |
| `` unknown dependency group `<name>` `` / `dependency group cycle detected` | `--group` names an undeclared group, or `include-group` refers to a missing group or loops. | Declare the group under `[dependency-groups]` and break include cycles. Inspect groups with `pyspace show`. |
| `init` fails with `pyproject.toml already exists` | `pyspace init` refuses to overwrite an existing manifest. | Run it only in a new directory, or create/edit `pyproject.toml` manually. |
| `pyspace init myapp` created files in the current directory, not `myapp/` | `init` always scaffolds the current directory; the optional argument only sets `[project] name`. | `mkdir myapp && cd myapp && pyspace init` (with or without a name argument). Existing `.python-version` and `src/main.py` are preserved. |
| `[project.optional-dependencies]` extra is not installed by `sync` | Optional dependencies are parsed and shown by `show`, but are not selectable for install yet. | Move those requirements into `[dependency-groups]` and select with `--group <name>`, or into regular `dependencies`. |
| `pyspace show` fails outside a project | `show` requires a manifest. | Run from inside a project; use `pyspace info <package>` for index metadata outside a project. |

## Python and virtualenvs

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| `no Python interpreters found on this system` | No Python 3 on `PATH`, in pyenv/uv directories, or in the pyspace-managed root. | Install Python 3 or run `pyspace python install <spec>` on a supported platform (Linux x86_64/aarch64, macOS x86_64/arm64). |
| `` no interpreter matching `<spec>` found `` | Explicit `--python`, `[tool.pyspace] python`, `PYSPACE_PYTHON`, or `.python-version` spec matches no discovered Python 3. | Check `pyspace python` and use a path or `major[.minor[.patch]]` spec that exists; install one with `pyspace python install <spec>`, or correct/unset the override. |
| `pyspace which` reports `MISMATCH, will be recreated on next sync/run` | `.venv` was built with a different version/implementation than the current selection (for example after changing `.python-version`). | Run `pyspace sync` (or `run`, `add`, `remove`, `activate`, `shell`) to recreate automatically; explicit `pyspace venv --clear` also works. |
| `virtualenv already exists at .../.venv (use --clear to recreate)` | Explicit `pyspace venv` refuses to overwrite an existing venv. | Run `pyspace venv --clear`. The interpreter is resolved before clearing, so an invalid `--python` will not delete the old venv. |
| `unsupported platform for managed Python installs: ...` | `pyspace python install` is unsupported on this OS/arch (notably Windows). | Use a system/version-manager Python on `PATH`, or set `PYSPACE_PYTHON`/`.python-version` to it. |
| `` invalid version spec `<spec>` — use e.g. `3.12` `` | Spec is not `major`, `major.minor`, or `major.minor.patch`. | Pass a valid spec such as `3`, `3.12`, or `3.12.1`. |
| `no standalone Python build found matching ...` | python-build-standalone has no matching `install_only` asset for the host target. | Choose another version or install Python through the OS/version manager. |
| `pyspace python use` prints `note: existing .venv uses ... — it will be recreated on the next sync/run` | `.python-version` was updated while `.venv` still points at the old interpreter. | Run `pyspace sync`/`run` (recreates `.venv` automatically) or `pyspace venv --clear`. |
| `no managed interpreter matching ... — only pyspace-installed pythons can be uninstalled` | `python uninstall` only removes pyspace-managed installs. | Uninstall system/pyenv/uv interpreters with their own manager, or verify with `pyspace python`. |
| `the project .venv uses this interpreter and will break — recreate it with pyspace venv --clear` | A managed interpreter used by `.venv` was removed. | Run `pyspace venv --clear`, then `pyspace sync` (or install another Python and pin it). |
| `.venv` Python is missing (`project virtualenv is missing its Python interpreter`) | Venv is corrupt, moved, or its managed interpreter was deleted. | Recreate it with `pyspace venv --clear`, then `pyspace sync`. |

## Dependencies, lock, sync, and run

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| `lockfile I/O error at .../pyspace.lock: No such file or directory` | `sync`, `tree`, `export`, `outdated`, or `upgrade <pkg>` requires a lockfile. | Run `pyspace lock` (or `pyspace add <pkg>`, which locks for you), then commit `pyspace.lock`. |
| `pyspace.lock is missing — run pyspace lock` (from `lock --check`) | No lockfile exists yet. | Run `pyspace lock`. |
| `...pyspace.lock is out of date — run pyspace lock` (from `lock --check` or `sync --locked`) | The manifest changed since the last lock, or the resolved graph differs. | Run `pyspace lock`, review the diff, and commit `pyspace.lock`. |
| `unsupported lockfile version <n> (expected 1)` | Lockfile came from a newer/incompatible format. | Use the pyspace version that wrote it, or regenerate `pyspace.lock` with `pyspace lock`. |
| `failed to parse lockfile: ...` | Corrupted or hand-edited lockfile. | Regenerate with `pyspace lock`; do not hand-edit the lockfile. |
| `` `<name>` from pyproject.toml is not in .../pyspace.lock — run `pyspace lock` `` | A selected manifest requirement is absent from the current lockfile. | Run `pyspace lock`, or select the group that was locked. |
| `` package `<name>` not found on index `` | Package name typo, wrong index, or private package lacks credentials/access. | Check the name with `pyspace info <name>` (add `--index-url` for a mirror), verify `PYPI_INDEX_URL`/`index-url`, and configure credentials if needed. |
| `` no version of `<name>` satisfies `<spec>` `` | Specifier doesn't match any available file for the selected Python/platform/index. | Loosen or fix the version specifier; check `pyspace info <name>` and the selected interpreter (`pyspace which`). |
| `` conflicting requirements for `<name>`: ... `` | Two requirements cannot be satisfied by one version (or two different source definitions). | Align version specifiers or remove the duplicate source declaration, then re-lock. |
| `` dependency metadata unavailable for `<name>==<version>`; refusing to resolve without transitive dependencies `` | The index could not provide per-version dependency metadata (for example PyPI JSON API failure for a non-latest pin). | Retry, or pin the latest version / a version whose metadata is available. |
| `URL requirements are not supported yet: ...` | A resolver requirement inside index metadata was a URL requirement (direct source deps declared in the manifest are handled, nested URL dependencies are not). | Declare the source dependency directly in `pyproject.toml` or use an index release for the transitive requirement. |
| Custom/mirror index locks packages with missing transitive dependencies | Only the default PyPI index uses the JSON API; a non-PyPI simple index exposes no dependency metadata, so mirror-resolved packages have no transitive edges. | Use the default PyPI index, or explicitly declare required transitive packages in `pyproject.toml`. |
| `` command `<x>` not found on PATH or in .venv/bin `` | The command is not installed in `.venv` (or was added to the manifest without syncing), or is a Python module with no console script. | Run `pyspace sync` (note: plain `pyspace run` does not auto-sync unless group flags are passed), use `pyspace run python -m <module>`, or use `pyspace tool run <pkg>` for an isolated tool. |
| `no command given and .../src/main.py does not exist` | `pyspace run` with no arguments runs `src/main.py`, which is absent. | Create `src/main.py`, pass a command (`pyspace run python ...`), or run `pyspace init` in an empty project to generate the starter. |
| An existing `.py` file is executed as a command instead of with Python | Without `# /// script` metadata or `--with`, `run` keeps normal project/venv semantics and does not wrap `.py` arguments as `python <file>`. | Use `pyspace run python script.py`, or add PEP 723 inline metadata to run it in a cached ephemeral environment. |
| `multiple PEP 723 ... blocks` / `unterminated ...` / `invalid PEP 723 script metadata` | The inline metadata block is malformed: duplicate blocks, no closing `# ///`, non-`#` content lines, or invalid TOML. | Keep exactly one `# /// script` block closed by `# ///` with every content line starting with `#`, and valid TOML (`requires-python`, `dependencies`). |
| `` `--group`/`--no-default-groups` cannot be combined with a PEP 723 script `` | Group flags belong to project selection; script environments use the script's own metadata and `--with`. | Remove the group flags and add requirements to the script's `dependencies`, or use `pyspace lock`/`sync`/`run` against a project. |
| `no command given and no project found` for `run --with` | An ephemeral run outside a project needs an explicit command. | Pass a command, for example `pyspace run --with rich python -c "..."`. |
| `timed out waiting for another pyspace process to finish creating cached environment ...` | Another process holds the per-environment lock (120 s wait limit); owners are detected as dead on Unix and locks older than 600 s are treated as stale. | Wait for/stop the other pyspace process and retry. If a stale lock remains after a crash, remove `<cache>/envs/.<key>.lock` or run `pyspace cache clean` (which clears cached ephemeral environments, not `.venv`). |
| `` package `<name>` did not install a console script in ... `` or `` package `<name>` provides multiple tools (...) `` | `tool run` found no matching/sole executable, or several ambiguous ones. | Use `pyspace run --with <package> <tool>` to call a specific executable, or verify the package actually ships console scripts. |
| `` `<name>` is not in the lockfile — run `pyspace add <name>` first `` (from `upgrade <pkg>`) | Named package is not currently locked. | Add it with `pyspace add <name>` first, or run `pyspace upgrade` with no arguments to re-resolve everything. |
| `add ./dir` fails with `` `./dir` is not a Python project directory (needs pyproject.toml) `` | Bare path doesn't point to a directory containing `pyproject.toml`. | Fix the path or create a manifest in the dependency directory. |
| `source path ... has no pyproject.toml` during `sync` | A locked relative/absolute path dependency moved or was deleted. | Restore the directory or update the path in `pyproject.toml` and re-lock. Relative paths resolve against the project root. |
| `unsupported git remote ...` / `contains embedded credentials` / `git clone failed for ...` | Git URL uses a disallowed transport/option injection, embeds credentials, or `git clone --depth 1` failed. | Use `https://`, `ssh://`, `git://`, `file://`, or scp-like `host:path` without credentials; use a credential helper/SSH. Check network and clear the cached clone (or `pyspace cache clean`) before retrying. Source packages rebuild on every `sync` by design. |

## Network, index, cache, and offline mode

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| `invalid package index URL ...` | `PYPI_INDEX_URL` or `index-url` is not an `http(s)` URL with a host. | Set a valid URL such as `https://pypi.org/simple`. |
| `network error`, `request timed out`, HTTP 5xx/408/429 | Transient network/index failure. Retries use exponential backoff. | Retry; tune `PYSPACE_HTTP_TIMEOUT_SECS` (30 s), `PYSPACE_HTTP_RETRIES` (2), `PYSPACE_HTTP_RETRY_BASE_MS` (200), and `PYSPACE_HTTP_CONCURRENCY` (8). Non-transient 404s are not retried. |
| `authentication failed for ... (HTTP 401/403)` | Missing/wrong credentials for the index, or token sent to wrong scope. | Add a matching scoped entry to `credentials.toml` or set `PYPI_TOKEN` / `PYPI_USERNAME`+`PYPI_PASSWORD`. Remember scoped entries match scheme/host/port and longest path prefix; env/global fallbacks are only sent to the index origin and never to third-party file hosts. |
| `invalid credentials configuration: ...` / `` each `[[index]]` entry needs a `url` field `` | Malformed or incomplete credentials file. | Fix TOML syntax and add `url` to every `[[index]]` entry (or use `[indexes."url"]` / legacy global fields). |
| `offline mode (PYSPACE_OFFLINE=1): ... is not in the cache — run the command once without PYSPACE_OFFLINE=1 to populate it` | Offline mode was enabled by `--offline` (only on `lock`, `sync`, `self update`/`update`) or `PYSPACE_OFFLINE` (truthy `1`/`true`/`yes`/`on`), and required metadata/wheels/git clone are absent. Note `--offline` is not a global flag. | Run the command once online to populate the cache, or copy/populate the same project cache root (`PYSPACE_CACHE_DIR` or project `cache-dir`) and retry offline. |
| `refusing to delete unsafe cache root ...` | `cache clean`/`prune` resolved to a protected path (`/`, `$HOME`, XDG roots, temp dir, cwd, or an ancestor). | Set `PYSPACE_CACHE_DIR` to a dedicated directory, or point it at an existing pyspace cache subdirectory; don't target broad system paths. |
| `pyspace cache clean` did not clear project's cache or registry cache | Top-level `cache` uses the global root and ignores project `cache-dir`; the gitignore registry cache has separate path resolution and ignores `PYSPACE_CACHE_DIR`. | Clean the project cache directory manually (if using `cache-dir`), and clear the registry cache path shown by `pyspace gitignore status` if needed. |
| `pyspace info` shows wrong/missing versions for a mirror | `info --index-url`/`PYPI_INDEX_URL` uses the simple index when not default PyPI; metadata comes from parsed index pages. | Verify the index URL and that the package exists there; use default PyPI when full JSON metadata is needed. |
| Cached data seems stale or corrupt after repeated failures | Long-lived cache entries or interrupted builds. | Run `pyspace cache prune` (default removes entries older than 30 days; `PYSPACE_CACHE_PRUNE_AGE_SECS` overrides), or `pyspace cache clean` for a full wipe. Ephemeral envs and build envs are recreated as needed; `.venv` is untouched. |

## Builds and binaries

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| `build dependency resolution failed` / `failed to install build dependencies` | `[build-system].requires` cannot be resolved/installed (offline cache miss, wrong index, or unavailable package). | Check `PYPI_INDEX_URL`/credentials, ensure build requirements exist on the index, and warm the cache online if using `PYSPACE_OFFLINE`. |
| `build backend failed for ...` | The PEP 517 backend raised an error; the last stderr lines are included. | Fix the backend/project layout (for example setuptools `src/` configuration) or install missing system build tools; retry after `pyspace cache clean` if a cached build env is corrupt. |
| `sdist ... has no pyproject.toml or setup.py` / `failed to unpack sdist` | Malformed/unsupported sdist, unsafe archive entries, or size/entry caps (1 GiB extracted, 100,000 entries; `.tar.gz`/`.tgz`/`.zip` only). | Use a compliant sdist; archive traversal/absolute paths and unsafe links are rejected. |
| `build backend produced no wheel in output dir` / invalid artifact name | Backend returned no wheel or a filename with path separators/traversal. | Use a standard PEP 517 backend and verify it emits a plain `.whl` basename. |
| `binary build options (...) require --binary` | `--entry`, `--backend`, `--mode`, `--output`, `--archive`, `--checksum`, `--clean`, `--dry-run`, or auto-install flags were used without `--binary`. | Add `--binary`. |
| `--sdist, --wheel, and --out-dir cannot be combined with --binary` | Conflicting build modes. | Run wheel/sdist builds and binary builds as separate invocations. |
| `` bundler `<backend>` is not installed ... and --no-auto-install was set `` | Requested bundler is missing from `.venv` and automatic installation is disabled. | Install it into `.venv`, or rerun without `--no-auto-install` (pyspace uses `uv pip install --python <venv-python>` if `uv` is on `PATH`, else `<venv-python> -m pip install`, bootstrapping pip with `ensurepip --upgrade` when needed). Preview with `--dry-run`. |
| `bootstrapping pip in the project virtualenv failed ...` | Selected Python lacks `ensurepip`/pip and `uv` is unavailable. | Install pip/ensurepip for that Python or put `uv` on `PATH`, or install the bundler manually into `.venv`. |
| `no reachable C compiler found for Nuitka` / `CC is set to ... but does not resolve to an executable C compiler` | Nuitka needs a working C compiler; explicit `CC` points to a missing/non-executable command. | Install a compiler (`gcc`/`build-essential` or `clang`; Xcode CLT on macOS; MSVC Build Tools on Windows), fix `CC` (quote paths with spaces), or unset `CC` to use defaults (`cc`/`gcc`/`clang` on Unix; `cl`/`gcc`/`clang`/`cc` on Windows). |
| Nuitka fails because `patchelf` is missing on Linux | Nuitka on Linux requires `patchelf` on `PATH`. | Install `patchelf` (for example `apt install patchelf`) and rerun. |
| `entry point ... does not exist — create it or pass --entry <path>` | Default `src/main.py` is absent or `--entry` is wrong. | Create the file or pass an existing `--entry` path relative to the project root. |
| `output directory ... is the project root` / `is an ancestor` / `is a protected ... root` / `traverses a symbolic link` | `--output` points at an unsafe location. | Use a subdirectory such as `dist/binaries` that is not the project root/ancestor, home/temp/system root, or a symlink. |
| `refusing to replace existing directory ... while normalizing Nuitka output` | `--output` already has a directory with the artifact name that does not look like a previous pyspace binary output. | Move/remove it, choose another `--output`, or rerun with `--clean` if it is truly pyspace output. |
| `refusing to clean ...` (missing `.pyspace-binary-output` or unrelated entry) | `--clean` only deletes recognized prior pyspace binary output. | Remove the directory manually or choose a fresh `--output`; never point `--clean` at source/control directories or the project root. |
| `` bundler `<backend>` finished but expected artifact was not found at ... `` | Bundler failed silently or produced output in an unexpected place; stale artifacts are ignored. | Read the streamed bundler output, confirm the entry point exists and the selected backend/mode works, and use `--dry-run` to check the exact commands. |
| Archive/checksum missing | `--archive`/`--checksum` not passed, or build failed before writing them. | Pass the flags; archive is `<normalized-project>-<version>.tar.gz` (Unix) or `.zip` (Windows) in `--output`; `--checksum` writes `SHA256SUMS` for the archive or built executable (including the executable inside an onedir folder). |

## Publishing

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| `no artifacts found in .../dist — run pyspace build first` | `dist/` is missing/empty or contains no `.whl`/`.tar.gz`/`.zip`. | Run `pyspace build` (or `pyspace build --sdist`/`--wheel`) so artifacts exist in `dist/`. |
| `unsupported artifact` / `could not read metadata from ...` | Unrelated file in `dist/`, or archive metadata is missing/mismatched against its filename. | Remove unrelated files and rebuild with a valid PEP 517 backend; metadata `Name`/`Version` must match the artifact filename (normalized names, canonical PEP 440 versions). |
| `repository must use https:// ...` | `--repository` uses HTTP on a non-loopback host or embeds credentials in the URL. | Use HTTPS without embedded credentials; plain HTTP is accepted only for loopback hosts such as `http://localhost`. |
| `` no upload credentials for `<repository>` `` | No matching scoped entry and no env/global fallback (`PYPI_TOKEN`, `PYPI_USERNAME`+`PYPI_PASSWORD`, legacy global file fields). | Configure credentials in `~/.config/pyspace/credentials.toml` or set env vars. Run `pyspace publish --dry-run` first; dry-run needs no credentials or network. |
| `` authentication failed for `<repository>` (HTTP 401/403) `` | Token/username rejected or scoped to a different URL. | Check the token scope/permissions and that the scoped URL matches the repository (scheme/host/port + path prefix). Tokens use username `__token__`. |
| `` upload failed for `<file>`: HTTP 4xx — ... `` | Target index rejected the upload (for example duplicate version already published, or metadata validation error). | Read the index's response; bump the project version and rebuild, or fix the metadata. Build with `pyspace build`. |
| Uploaded to wrong index | Default repository is `https://upload.pypi.org/legacy/`. | For TestPyPI pass `--repository https://test.pypi.org/legacy/`; for private indexes pass the legacy upload endpoint explicitly. |

## `.gitignore` management

| Symptom | Likely cause | Fix |
| --- | --- | --- |
| Managed entries keep coming back after deletion | Lines inside the marked block are regenerated by design. | Put a negation (`!pattern`) or your own rules outside the block; content outside is preserved. |
| `.gitignore` was not created or updated | Management disabled (`PYSPACE_NO_GITIGNORE`/`enabled = false`), no `.gitignore` and not a git repo (or `create_if_missing = false`), `auto_update = false`, or command was dry-run/`remove --keep-gitignore`/`add --no-gitignore`. | Check `pyspace gitignore status` and project `[tool.pyspace.gitignore]` settings. `init` creates the block eagerly; `pyspace gitignore apply` forces reconciliation (subject to `enabled`/creation rules). |
| Package sections are missing | No cached remote rules, offline with empty cache, package listed in `ignore_packages`, or package declared only via `optional-dependencies`. | Run `pyspace gitignore sync` to refresh the registry cache, verify `pyspace gitignore status` (cache path, freshness, offline/disabled flags), remove the package from `ignore_packages`, or add `[tool.pyspace.gitignore.custom]` patterns. Remember no package rules are bundled in the binary. |
| Registry is unreachable but installs continue | Registry failures are intentionally non-fatal; `add`/`sync`/`remove` warn and use stale/empty rules. | Run `pyspace gitignore sync` when online, or set `PYSPACE_REGISTRY_URL` to a reachable registry (HTTPS unless loopback). Use `PYSPACE_OFFLINE=1` to skip fetches and use cached rules. |
| Registry cache is not cleared by `pyspace cache clean` | The gitignore registry uses its own cache path and ignores `PYSPACE_CACHE_DIR` and project `cache-dir`. | Remove the directory printed by `pyspace gitignore status` (`cache:` line), or let it expire after `PYSPACE_REGISTRY_TTL_SECS` (default 86400 s). |
| Project `custom` rules not used / wrong patterns | `ignore_packages` suppresses the package first, the package is not declared in the manifest, or patterns are filtered as unsafe. | Ensure the package is declared and not in `ignore_packages`; add patterns under `[tool.pyspace.gitignore.custom]` (keys are normalized automatically). Unsafe/empty/negated patterns are filtered. |

## Clean state and debugging

When the cache or virtualenv is suspect:

```sh
pyspace cache clean       # clears the global cache root (not project .venv)
rm -rf .venv              # or: pyspace venv --clear
pyspace lock
pyspace sync
```

- If the project uses `[tool.pyspace] cache-dir`, `pyspace cache clean` does
  not touch that directory; remove it manually if needed.
- `pyspace cache prune` removes stale entries from `envs/`, `build/`,
  `wheels/`, `metadata/`, and `git/` older than the configured age while
  respecting active markers and linked files.
- `RUST_LOG=debug pyspace <command>` enables index/interpreter/network debug
  logging. `pyspace which`, `pyspace show`, `pyspace tree`,
  `pyspace gitignore status`, and `pyspace cache dir` show selected
  interpreter, manifest, dependency graph, registry state, and cache path.
- `--offline` exists only on `lock`, `sync`, and `self update`/`update`; use
  `PYSPACE_OFFLINE=1` to make other cache-aware package operations and the
  gitignore registry avoid the network.
