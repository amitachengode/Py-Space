[← Docs Index](./README.md) · [Root README](../README.md)

# Command reference

Exact behavior for `pyspace` **0.6.0**. Commands are grouped by task; each
section lists arguments, flags, defaults, and side effects. See
[Project files](project-files.md) for file formats and
[How it works](how-it-works.md) for internals.

## Global conventions

- `pyspace --help` and `pyspace <command> --help` print clap-generated help;
  `pyspace --version` prints the version.
- There are no global flags for project selection or verbosity. Verbosity is
  controlled by `RUST_LOG` (for example `RUST_LOG=debug pyspace sync`).
- Project commands walk up from the current directory to the nearest
  ancestor containing `pyproject.toml`. The manifest must contain a `[project]`
  table with a non-empty `name`.
- `--offline` is **not** a global flag. It exists only on `lock`, `sync`, and
  `self update`/`update`. The `PYSPACE_OFFLINE` environment variable enables
  offline mode for cache-aware package operations (index metadata, wheels,
  git clones), the gitignore registry, and self-update.
- `pyspace run`, `pyspace tool run`, and `pyspace shell` propagate the child
  process exit code. Other failures exit with status `1`; clap argument errors
  use the conventional status `2`.
- Progress bars and diagnostics for mutating operations are written so that
  stdout remains usable where a command emits machine-readable output (for
  example `activate`, `export`, `dir`).

## Project bootstrap

### `pyspace init`

```text
pyspace init [name]
```

| Argument | Default | Behavior |
| --- | --- | --- |
| `name` | Current directory name, falling back to `project` | Written to `[project] name` in the generated `pyproject.toml` |

Scaffolds the **current directory** (it does not create a subdirectory):

- Writes `pyproject.toml` with `version = "0.1.0"`, `description = ""`,
  `requires-python = ">=3.9"`, and `dependencies = []`. Refuses to overwrite
  an existing `pyproject.toml`.
- Writes `.python-version` with the selected interpreter's `major.minor`
  (falling back to `3.12` when no interpreter is found). Does not overwrite an
  existing `.python-version`.
- Creates `src/main.py` with a minimal `main()` if it does not exist; never
  overwrites an existing file.
- Creates the managed `.gitignore` block eagerly, even without `.git`, unless
  `.gitignore` management is disabled by `PYSPACE_NO_GITIGNORE` or
  `[tool.pyspace.gitignore] enabled = false`.

Prints `Created <path>` on success.

### `pyspace show`

Prints project metadata and declarations from `pyproject.toml`: `name`,
`version` (`(none)` when absent), `root`, `manifest`, `python` (`(default)`
when unset), dependency count and entries, `optional[group]` entries,
legacy `dev-dependencies`, and each `dependency-group[name]` (with
`-> include-group` entries). Must run inside a project.

## Dependencies

### `pyspace add`

```text
pyspace add <package> [--dev] [--dry-run] [--no-gitignore]
```

| Argument / flag | Default | Behavior |
| --- | --- | --- |
| `<package>` | Required | PEP 508 requirement, local project directory, or `git+...` URL |
| `--dev` | Off | Write to legacy `[tool.pyspace] dev-dependencies` instead of `[project] dependencies` |
| `--dry-run` | Off | Validate and print the planned change without editing the manifest, lockfile, `.venv`, or `.gitignore` |
| `--no-gitignore` | Off | Skip automatic package `.gitignore` rule updates for this invocation |

- Bare paths are resolved from the current directory and must be project
  directories containing `pyproject.toml`. They are stored as
  `name @ file:<path>`; relative paths are stored relative to the project root
  (including `..` segments), while absolute paths stay absolute. `~/...`
  expands to the home directory.
- `git+...` URLs are shallow-cloned into the project cache's `git/` directory
  to read the package name, then stored as `name @ git+<url>`. The lockfile
  records no commit pin, so git dependencies track the remote's default branch
  when re-cloned.
- The requirement is parsed and validated before editing. Re-adding an
  existing package updates its specifier in place.
- Non-dry-run ensures `.venv` exists, edits the manifest with `toml_edit`
  (preserving formatting/comments), re-locks, and syncs the default selection
  (regular dependencies + `dev`). If locking or syncing fails, the manifest
  and lockfile are rolled back.
- On success, package-specific `.gitignore` sections are applied on a
  best-effort basis unless `--no-gitignore` is set or management is disabled.
- `--dry-run` is not completely read-only: resolving a `git+` argument may
  still clone the repository to read its metadata.

### `pyspace remove`

```text
pyspace remove <package> [--dry-run] [--keep-gitignore]
```

| Argument / flag | Default | Behavior |
| --- | --- | --- |
| `<package>` | Required | Package name matched case/separator-insensitively by normalized name |
| `--dry-run` | Off | Show matching manifest entries and plan without writing |
| `--keep-gitignore` | Off | Leave managed `.gitignore` sections for the package in place |

- Removes matching requirement entries from `[project] dependencies`, legacy
  `[tool.pyspace] dev-dependencies`, and PEP 735 `[dependency-groups]`.
  Emptied group arrays/tables are cleaned up.
- If nothing matches, prints `` `<name>` not found in manifest `` and exits
  `0` without touching `.venv`, the lockfile, or `.gitignore`.
- Otherwise ensures `.venv` exists, re-locks, and syncs; locks and syncs are
  rolled back with the manifest if either fails. Packages no longer in the
  selected lock closure are uninstalled from `.venv`.
- Unless `--keep-gitignore` is passed, reconciles `.gitignore`, removing
  orphaned package sections.

### `pyspace lock`

```text
pyspace lock [--upgrade] [--check] [--offline]
```

| Flag | Default | Behavior |
| --- | --- | --- |
| `--upgrade` | Off | Accepted for compatibility; **has no effect** — lock always resolves to the newest compatible versions |
| `--check` | Off | Resolve in memory and verify `pyspace.lock` matches; exit non-zero if missing/stale without rewriting |
| `--offline` | Off | Use cached metadata and artifacts only; fail fast on cache misses |

Resolves all manifest requirements: regular `dependencies`, legacy
`dev-dependencies`, and every PEP 735 `[dependency-groups]` entry (with
`include-group` expanded). Writes `pyspace.lock` atomically and prints
`Wrote <path> with N packages`. Does not touch `.venv`.

`--check` compares locks semantically: package order, `requires_dist` order,
and distribution file order are ignored. Success prints
`<path> is up to date`; failure prints either `<path> is missing — run
`pyspace lock`` or `<path> is out of date — run `pyspace lock``.

### `pyspace sync`

```text
pyspace sync [--dry-run] [--locked] [--group <name>]... [--no-default-groups] [--offline]
```

| Flag | Default | Behavior |
| --- | --- | --- |
| `--dry-run` | Off | Print packages that would be installed; do not create `.venv` or update `.gitignore` |
| `--locked` | Off | Re-resolve in memory and fail if `pyspace.lock` is stale before any writes |
| `--group <name>` | None | Add a PEP 735 dependency group (repeatable; `include-group` is expanded) |
| `--no-default-groups` | Off | Omit the implicit `dev` group |
| `--offline` | Off | Use cached metadata/wheels only; fail fast on cache misses |

- Default selection is regular `dependencies` plus the `dev` group (legacy
  `dev-dependencies` combined with PEP 735 `dev`).
- Requires `pyspace.lock`; reads it and filters to the selected transitive
  closure using markers evaluated for the selected interpreter. A manifest
  requirement missing from the lockfile is an error.
- Creates `.venv` if missing and recreates it if its interpreter no longer
  matches the selected interpreter. Index packages already installed at the
  pinned version are skipped; source packages are rebuilt on every sync.
- Downloads/builds selected packages, links files into site-packages, and
  uninstalls installed packages outside the selected closure.
- On a non-dry run, reconciles managed `.gitignore` entries after the sync.
- `--dry-run` reports pending packages, treating source packages as always
  pending and skipping already-installed index packages.

### `pyspace run`

```text
pyspace run [--with <package>]... [--group <name>]... [--no-default-groups] [command] [args...]
```

| Flag | Default | Behavior |
| --- | --- | --- |
| `--with <package>` | None | Resolve into a cached ephemeral environment (repeatable; accepts requirements, paths, and `git+` URLs) |
| `--group <name>` | None | Include a dependency group (repeatable; rejected with PEP 723 scripts) |
| `--no-default-groups` | Off | Omit the default `dev` group (rejected with PEP 723 scripts) |
| `command` / `args` | None | Command and trailing arguments; flags are passed through unchanged |

Three execution modes are selected automatically:

1. **Project environment** (no `--with` and first argument is not a PEP 723
   script): runs in `.venv`, creating it if needed. Without a command, runs
   `src/main.py` with the venv's Python and errors if that file is absent.
   With `--group` or `--no-default-groups`, syncs the selected closure into
   `.venv` before running; without group flags it does not re-sync.
   `pyspace run python script.py` runs an ordinary Python file; an existing
   `.py` argument without PEP 723 metadata is **not** automatically wrapped as
   `python <file>`.
2. **PEP 723 script**: if the first argument is an existing `.py` file
   containing a `# /// script` metadata block, pyspace parses
   `requires-python` and `dependencies`, selects a compatible interpreter,
   builds/reuses a cached ephemeral environment, and runs the file with that
   environment's Python. Extra arguments are forwarded. `--with` can add
   packages. `--group`/`--no-default-groups` are rejected in this mode.
3. **Ephemeral `--with` environment**: resolves the extra package(s) plus,
   inside a project, the project's selected dependencies into
   `<cache>/envs/<hash>/.venv`. It never edits `pyproject.toml` or
   `pyspace.lock`. Works outside a project; with no command it only runs
   `src/main.py` when a project is present.

The child process receives `PATH` with the environment's bin directory first,
`VIRTUAL_ENV` set to the environment root, and `PYTHONNOUSERSITE=1`. Exit
status comes from the child; if the executable cannot be spawned, the error
names the command and exit status is non-zero. A command not found by the
child reports `command `<x>` not found on PATH or in .venv/bin`.

### `pyspace tool run`

```text
pyspace tool run <package> [args...]
```

| Argument | Behavior |
| --- | --- |
| `<package>` | Package requirement (PEP 508, e.g. `black==24.10.0`), local project path, or `git+` URL |
| `args...` | Passed unchanged to the tool |

Creates/reuses a cached ephemeral environment (using the project's interpreter,
index, and cache settings when inside a project, otherwise global defaults),
then locates the executable in the venv's bin directory: the package name (or
underscore variant), else the sole non-virtualenv executable. Zero candidates
or multiple ambiguous candidates are errors. The tool's stdout/stderr and exit
code are the command's own; it never modifies the project manifest or lockfile.

## Environments and Python

### `pyspace venv`

```text
pyspace venv [--python <spec>] [--clear]
```

| Flag | Default | Behavior |
| --- | --- | --- |
| `--python <spec>` | `[tool.pyspace] python`, else normal selection | Interpreter path or version spec used to create the venv |
| `--clear` | Off | Delete and recreate an existing `.venv` |

Creates `.venv` with `python -m venv --without-pip` for normal pyspace use.
Fails if `.venv` already exists without `--clear`. The interpreter is resolved
before deleting anything, so an invalid spec does not destroy a working venv.
Afterwards ensures the managed `.gitignore` block when management applies to an
existing `.gitignore` or a git repo with `create_if_missing`. Prints the venv
path, interpreter, and venv Python path.

### `pyspace activate` / `pyspace shell` / `pyspace which`

| Command | Behavior |
| --- | --- |
| `activate` | Ensure `.venv`, then print shell exports (`VIRTUAL_ENV`, `PATH`, `PYTHONNOUSERSITE=1`) on stdout plus `# usage: eval "$(pyspace activate)"`. Uses fish syntax when `$SHELL` contains `fish`, POSIX quoting otherwise. Diagnostics go to stderr so `eval` stays clean. |
| `shell` | Ensure `.venv`, then spawn `$SHELL` (fallback `/bin/sh`) with the venv environment; propagate its exit status. |
| `which` | Print the selected interpreter (path, version, implementation), the precedence reason, and `.venv` status: `in sync`, `MISMATCH, will be recreated on next sync/run`, `unreadable`, or `none yet`. |

### `pyspace python`

```text
pyspace python
pyspace python install <spec>
pyspace python use <spec>
pyspace python uninstall <spec>
```

| Subcommand | Behavior |
| --- | --- |
| *(none)* | List discovered Python 3 interpreters (`version`, implementation, path) and the selected interpreter. Discovery scans `PATH` (`python3`, `python`, `python3.x`), `~/.pyenv/versions/*`, `~/.local/share/uv/python/*`, and the pyspace-managed directory. |
| `install <spec>` | Download the newest matching standalone CPython build from python-build-standalone into `$XDG_DATA_HOME/pyspace/python` (default `~/.local/share/pyspace/python`). `spec` is `3`, `3.12`, or `3.12.1`. Reinstalling a present version is a no-op. Supported on Linux `x86_64`/`aarch64` and macOS `x86_64`/`arm64`; Windows is unsupported. |
| `use <spec>` | Verify a discovered interpreter matches `spec`, then write its `major.minor` to `.python-version` in the project root (or current directory outside a project). Warns when an existing `.venv` uses a different interpreter; the next sync/run recreates it. Errors with an install hint if none matches. |
| `uninstall <spec>` | Remove pyspace-managed installs matching `spec`. Refuses non-managed interpreters. Warns if the current project's `.venv` links into a removed install and must be recreated with `pyspace venv --clear`. |

Selection precedence used by project commands:

1. Explicit spec (`--python` where supported, or `[tool.pyspace] python`)
2. `PYSPACE_PYTHON` (path or spec)
3. `.python-version`
4. Highest-versioned CPython, then highest-versioned interpreter

### `pyspace completions`

```text
pyspace completions [OPTIONS] [SHELL]
```

Generates clap completions for `bash`, `zsh`, `fish`, `powershell`, or
`elvish`. Without `SHELL`, pyspace auto-detects the active shell from `SHELL`
or shell-specific variables (`FISH_VERSION`, `ZSH_VERSION`, `BASH_VERSION`,
`ELVISH_VERSION`; Windows defaults to PowerShell when no POSIX shell is
detected) and installs the completion file. Detection failure or an unsupported
shell exits non-zero with the supported shell list.

| Option | Behavior |
| --- | --- |
| `--print` | Print the generated script to stdout with no file or profile writes |
| `--force` | Overwrite an existing completion file instead of skipping |
| `--dry-run` | Print `shell:`, `path:`, and `action:` (`install`, `skip`, `overwrite`, or `uninstall`) without modifying files |
| `--uninstall` | Remove the completion file and any managed shell profile lines |

| Shell | Completion file | Profile update |
| --- | --- | --- |
| Bash | `$XDG_DATA_HOME/bash-completion/completions/pyspace` (`~/.local/share/...`) | None |
| Zsh | `~/.zfunc/_pyspace` | Appends `fpath=(~/.zfunc $fpath)` and `autoload -Uz compinit && compinit` to `~/.zshrc` once if not already present |
| Fish | `$XDG_CONFIG_HOME/fish/completions/pyspace.fish` (`~/.config/...`) | None |
| PowerShell | `pyspace.ps1` beside `$PROFILE` (`Documents/PowerShell` or `Documents/WindowsPowerShell` on Windows; `$XDG_CONFIG_HOME/powershell` on Unix) | Adds a single managed `# pyspace completions` source line for `pyspace.ps1` if missing |
| Elvish | `$XDG_CONFIG_HOME/elvish/lib/pyspace.elv` (`~/.config/...`) | None |

Generated files start with `# generated by pyspace`. If the target file
already exists and `--force` is not passed, pyspace prints
`Completions for <shell> are already installed at <path> (use --force to overwrite).`
and exits `0`. Profile updates use markers, repair incomplete managed blocks
without duplicating lines, preserve an existing profile's symlink and
permissions, and reject non-file targets at the completion path. `--uninstall`
removes the managed lines and the completion file when present.

## Inspection and export

### `pyspace tree`

```text
pyspace tree [--dev] [--group <name>]... [--no-default-groups]
```

| Flag | Default | Behavior |
| --- | --- | --- |
| `--dev` | Off | Restrict roots to dev requirements (legacy `dev-dependencies` + PEP 735 `dev`), plus any `--group` additions |
| `--group <name>` | None | Add a PEP 735 group as a root (repeatable) |
| `--no-default-groups` | Off | Omit the default `dev` group from non-`--dev` roots |

Requires `pyspace.lock`. Prints each selected root and its `requires_dist`
children using `├──`/`└──` connectors. Repeated nodes are printed once and
marked `(*)`; markers are evaluated for the selected interpreter (fallback
neutral Python 3.12 when no interpreter is available).

### `pyspace export`

```text
pyspace export [-o <file>] [--dev] [--with-dev] [--group <name>]... [--no-default-groups] [--hashes|--no-hashes]
```

| Flag | Default | Behavior |
| --- | --- | --- |
| `-o`, `--output <file>` | stdout | Write to a file instead; relative paths resolve against the project root and a confirmation line is printed |
| `--dev` | Off | Export only dev requirements (plus any `--group` additions) |
| `--with-dev` | Off | Add dev requirements alongside regular dependencies unless `--no-default-groups` is set |
| `--group <name>` | None | Add a PEP 735 group (repeatable) |
| `--no-default-groups` | Off | Omit the default `dev` group (only affects default/`--with-dev` inclusion) |
| `--hashes` / `--no-hashes` | No hashes | Append deduplicated sorted `--hash=sha256:<digest>` lines from lockfile files |

Output starts with `# Generated by pyspace — do not edit by hand`. By default
only regular dependencies and their transitive closure are exported (unlike
`sync`, **dev is not included by default**). Index packages render as
`name==version`; path dependencies as `name @ file://<absolute-path>`; git
dependencies as `name @ git+<url>`. Requires `pyspace.lock`.

### `pyspace outdated`

Compares each locked index package with the newest version on the configured
index and prints `name  old -> new` lines plus a summary (`all N index
packages up to date` or `N of M index packages outdated`). Path/git source
packages are skipped. Requires `pyspace.lock`.

### `pyspace upgrade`

```text
pyspace upgrade [package...]
```

- With no arguments: re-resolves everything (`lock`) and syncs the default
  selection.
- With names: requires `pyspace.lock`; each named package must already be in
  the lockfile. The named packages and their marker-active transitive closure
  float to the newest compatible versions while every other package stays
  pinned at its locked version; then syncs.
- Does not edit version specifiers in `pyproject.toml`; it selects newer
  versions within the manifest constraints and writes `pyspace.lock`.

### `pyspace info`

```text
pyspace info <package> [--index-url <url>]
```

| Flag | Default | Behavior |
| --- | --- | --- |
| `--index-url <url>` | PyPI, or `PYPI_INDEX_URL` | Package index to query |

Works outside a project. Prints package name, version count, up to 10 newest
releases with file and wheel counts (plus `... and N more`), the latest
version and up to 5 files with `requires-python`, and `Requires-Dist` entries
for the latest version when available. Cached metadata lives under the global
cache's `metadata/` directory (honors `PYSPACE_CACHE_DIR`, not a project
`cache-dir`).

## Build and publish

### `pyspace build`

```text
pyspace build [--sdist] [--wheel] [--out-dir <dir>] [--python <spec>]
```

| Flag | Default | Behavior |
| --- | --- | --- |
| `--sdist` | Both unless `--wheel` only | Build only the source distribution |
| `--wheel` | Both unless `--sdist` only | Build only the wheel |
| `--out-dir <dir>` | `dist/` in the project root | Destination directory |
| `--python <spec>` | `[tool.pyspace] python`, else normal selection | Interpreter used to run the PEP 517 backend (and to create `.venv` for `--binary`) |

Reads `[build-system]` from `pyproject.toml` (legacy setuptools backend when
absent), resolves build requirements into an isolated cached build env under
the project cache's `build/` directory, and calls `build_sdist` and/or
`build_wheel` against the source tree. The wheel is built directly from the
source tree, not from the generated sdist. Output names are validated as plain
`.whl`/`.tar.gz` basenames before moving into the output directory. Prints
each artifact path and SHA-256.

### `pyspace build --binary`

| Flag | Default | Behavior |
| --- | --- | --- |
| `--binary` | Off | Build a standalone executable instead of sdist/wheel |
| `--entry <path>`, `--entry-point <path>` | `src/main.py` | Entry script relative to the project root |
| `--backend <pyinstaller\|nuitka>` | `pyinstaller` | Bundler backend |
| `--mode <onedir\|onefile>` | `onedir` | PyInstaller `--onedir`/`--onefile`; Nuitka `--standalone`/`--onefile` |
| `--auto-install` / `--no-auto-install` | Auto-install on | Install the selected bundler into `.venv` when missing; `--no-auto-install` fails with a hint |
| `--output <dir>` | `dist/binaries` | Artifact output directory, relative to the project root |
| `--archive` | Off | Emit `<name>-<version>.tar.gz` (Unix) or `.zip` (Windows) containing the executable/onedir folder |
| `--checksum` | Off | Write `SHA256SUMS` in the output directory covering the archive, or the built executable (including the executable inside an onedir folder) when no archive is requested |
| `--clean` | Off | Remove previous pyspace binary output before building, with safety checks |
| `--dry-run` | Off | Print the resolved plan and installer/bundler commands without creating a venv or running anything |

- Binary-only options (`--entry`, `--backend`, `--mode`, `--output`,
  `--archive`, `--checksum`, `--clean`, `--dry-run`, `--auto-install`,
  `--no-auto-install`) require `--binary`; `--binary` cannot be combined with
  `--sdist`, `--wheel`, or `--out-dir`.
- Naming uses standard `[project] name` and `version` only (no extra config
  table). The base is `<normalized-project>-<version>`; if version is missing
  pyspace warns and uses `<directory-name>-0.0.0`. Executables get `.exe` on
  Windows.
- Creates `.venv` using the selected interpreter if absent. When installing a
  bundler, prefers `uv pip install --python <venv-python>` if `uv` is on
  `PATH`, otherwise `<venv-python> -m pip install`; a venv without pip is
  bootstrapped with `<venv-python> -m ensurepip --upgrade`.
- Nuitka requires a reachable C compiler: `CC` (if set, must resolve to an
  executable compiler; quoted paths/arguments supported), else `cc`, `gcc`,
  `clang` on Unix or `cl`, `gcc`, `clang`, `cc` on Windows. Nuitka on Linux
  also requires `patchelf` on `PATH`.
- Output is safety-checked: output cannot be the project root or its
  ancestor, traverse a symlink under the project, be home/temp roots or their
  ancestors, or lie in protected system trees (unless inside the project or a
  temp directory). `--clean` additionally requires non-empty output to carry
  the `.pyspace-binary-output` marker and contain only recognized pyspace
  outputs; it refuses symlinks, project control/source directories, and
  unrelated entries.

### `pyspace publish`

```text
pyspace publish [--repository <url>] [--dry-run]
```

| Flag | Default | Behavior |
| --- | --- | --- |
| `--repository <url>` | `https://upload.pypi.org/legacy/` | Legacy upload API endpoint |
| `--dry-run` | Off | Print the upload plan without resolving credentials or making network requests |

Collects `.whl`, `.tar.gz`, and `.zip` files from `dist/` in sorted filename
order, verifies each artifact's embedded metadata (`Name`/`Version`) matches
its filename, and uploads sequentially as `multipart/form-data` to the legacy
upload API. Requires an HTTPS endpoint without embedded credentials; plain
HTTP is accepted only for loopback hosts (for example `http://localhost`).
`--dry-run` prints each file, package/version, file type, Python tag, and
truncated SHA-256. Real uploads require credentials; see
[Global config and credentials](project-files.md#global-config-and-credentials)
for the precedence and `[[index]]` matching rules. HTTP 401/403 errors mention
the URL, credentials path, and `PYPI_TOKEN`.

## Cache and hygiene

### `pyspace cache`

```text
pyspace cache clean | status | dir | prune
```

| Subcommand | Behavior |
| --- | --- |
| `status` | Print resolved cache root, top-level wheel entry count, top-level metadata JSON + wheel count, and top-level bytes (contents inside wheel subdirectories, build envs, git clones, and ephemeral envs are not counted) |
| `dir` | Print the resolved cache directory path |
| `clean` | Delete the entire cache root and print freed bytes (approximate) |
| `prune` | Remove stale entries from `envs/`, `build/`, `wheels/`, `metadata/`, and `git/` older than the age window (default 30 days, `PYSPACE_CACHE_PRUNE_AGE_SECS` override); print removed count and freed bytes |

Cache root resolution for these commands is `PYSPACE_CACHE_DIR` (non-empty,
used as-is) → `$XDG_CACHE_HOME/pyspace` → `$HOME/.cache/pyspace` →
`./pyspace`. Project `[tool.pyspace] cache-dir` is **not** consulted by these
subcommands.

`clean` and `prune` refuse unsafe roots (for example `/`, `$HOME`, XDG roots,
temp directory, cwd, and ancestors of any of those). `prune` treats recently
reused ephemeral envs and build envs as fresh via refreshed markers; hardlinked
or reflinked files already installed into a project `.venv` remain usable
after the cache copy is pruned.

### `pyspace gitignore`

```text
pyspace gitignore sync
pyspace gitignore status
pyspace gitignore apply [--dry-run]
```

| Subcommand | Behavior |
| --- | --- |
| `sync` | Force-refresh the remote gitignore registry cache. Prints whether sync completed, source, cache path, ETag/fetched timestamp when present, and package/alias counts |
| `status` | Print registry cache details (cache path, source, freshness, ETag, fetched timestamp, counts, offline/disabled flags) and, inside a project, managed package sections |
| `apply` | Re-scan manifest dependencies and add/update managed package sections while removing orphaned sections. `--dry-run` prints `source`, planned additions, and planned removals without writing |

Registry base defaults to
`https://raw.githubusercontent.com/amitachengode/pyspace-registry/main`;
`manifest.json` supplies namespace paths (falling back to legacy
`gitignore/packages.toml` + `gitignore/aliases.json`). Cache resolution is
`$XDG_CACHE_HOME/pyspace/registry/gitignore` →
`%LOCALAPPDATA%/pyspace/cache/registry/gitignore` →
`$HOME/.cache/pyspace/registry/gitignore` →
`.cache/pyspace/registry/gitignore`; it ignores `PYSPACE_CACHE_DIR` and
project `cache-dir`. A TTL cache hit prints `cache (fresh)`; offline with a
cache uses cached rules; missing cache/offline yields an empty ruleset.

`apply` prints an explanatory message and exits `0` when management is
disabled or when no `.gitignore` should be created (not a git repo or
`create_if_missing = false`). `add`/`sync`/`remove` reconciliation never fails
the underlying command because the registry is unreachable; they warn briefly
and continue.

## Self-update

### `pyspace self update`

```text
pyspace self update [--check] [--channel <stable|rc>] [--target <triple>] [--force] [--offline] [--dry-run]
```

`pyspace update` is a top-level alias with the same flags.

| Flag | Default | Behavior |
| --- | --- | --- |
| `--check` | Off | Print current/latest/channel/target status and whether an update is available; do not download or modify binaries |
| `--channel <stable\|rc>` | `stable` | `stable` excludes GitHub pre-releases/drafts; `rc` includes pre-releases (still excludes drafts) |
| `--target <triple>` | Host triple | Override platform target; accepted only with `--check` or `--dry-run` |
| `--force` | Off | Bypass managed-install refusal, or re-apply when latest equals current |
| `--offline` | Off | Use cached release metadata only; errors if metadata is missing or an update download is required |
| `--dry-run` | Off | Resolve target, release, asset URLs, checksum plan, and replacement plan without downloading/modifying binaries |

Supported targets and release assets:

| Target | Asset |
| --- | --- |
| `x86_64-unknown-linux-gnu` | `pyspace-x86_64-unknown-linux-gnu.tar.gz` |
| `aarch64-unknown-linux-gnu` | `pyspace-aarch64-unknown-linux-gnu.tar.gz` |
| `x86_64-apple-darwin` | `pyspace-x86_64-apple-darwin.tar.gz` |
| `aarch64-apple-darwin` | `pyspace-aarch64-apple-darwin.tar.gz` |
| `x86_64-pc-windows-msvc` | `pyspace-x86_64-pc-windows-msvc.zip` |

Checksum metadata must be `SHA256SUMS` or `<asset>.sha256` in the same
release. The archive is verified before extraction; staging artifacts are
removed on mismatch or failure.

- Refuses managed installs detected from the canonical executable path:
  Homebrew (`Cellar`/`opt`/`homebrew`/`linuxbrew`), Cargo (`~/.cargo/bin`),
  Scoop, winget, and system paths (`/usr/bin`, `/usr/local/bin`, `/bin`,
  `Program Files`, `Windows`, etc.). The error names the manager and upgrade
  command (`brew upgrade pyspace`, `cargo install --locked --path . --force`,
  `scoop update pyspace`, `winget upgrade pyspace`, or system package manager)
  unless `--force` is passed.
- Before fetching, checks the executable's parent directory is writable using
  mode bits plus a create/remove probe; a read-only directory fails with a
  path/permission hint.
- On Unix, extracts to a temp file beside the target, marks it executable, and
  atomically renames over the target. On macOS clears `com.apple.quarantine`
  best-effort and probes the new binary, printing `xattr` guidance if
  Gatekeeper blocks it. On Windows stages `pyspace.exe.new`, renames the
  running binary to `.old` when possible, or spawns a detached PowerShell swap
  helper that waits for the exiting process; stale `.old` sidecars are pruned
  on normal startup.
- Metadata is cached under `<cache root>/self-update/` with a short TTL
  (`PYSPACE_UPDATE_TTL_SECS`, default 300 seconds).
- Exit status `0` for up-to-date, successful check, successful dry-run, or an
  applied update; non-zero for network/API errors, missing asset/checksum,
  checksum mismatch, swap failure, blocked managed install, or offline update
  requiring a download.

## Environment variables

| Variable | Default | Used by / behavior |
| --- | --- | --- |
| `PYSPACE_CACHE_DIR` | Unset | Overrides the global cache root and project cache root when non-empty. Top-level `pyspace cache` uses it; project operations prefer it over `[tool.pyspace] cache-dir`. The gitignore registry cache has its own path rules and ignores it. |
| `PYSPACE_OFFLINE` | Off | Truthy values (`1`, `true`, `yes`, `on`, case-insensitive) enable offline mode for package-index/cache operations (metadata, wheels, git clones), the gitignore registry, and self-update. CLI `--offline` also enables it for `lock`, `sync`, and `self update`/`update`. |
| `PYSPACE_NO_GITIGNORE` | Off | Truthy values disable all `.gitignore` management, registry fetches, and warnings. |
| `PYSPACE_PYTHON` | Unset | Interpreter path or version spec, used after an explicit `--python`/`[tool.pyspace] python` and before `.python-version`. |
| `PYPI_INDEX_URL` | `https://pypi.org/simple` | Overrides `[tool.pyspace] index-url`; also used by commands that take no project manifest (`info` unless `--index-url` is passed). |
| `PYPI_TOKEN` | Unset | Credential fallback after matching `[[index]]` entries; sent as username `__token__`. |
| `PYPI_USERNAME` | Unset | Used with `PYPI_PASSWORD` when no token or matching index entry applies. |
| `PYPI_PASSWORD` | Unset | Password paired with `PYPI_USERNAME`. |
| `PYSPACE_REGISTRY_URL` | `https://raw.githubusercontent.com/amitachengode/pyspace-registry/main` | Registry base URL. Must be HTTPS without embedded credentials; plain HTTP is allowed only for loopback hosts, otherwise the default is used. |
| `PYSPACE_REGISTRY_TTL_SECS` | `86400` (24 hours) | Gitignore registry cache freshness TTL. |
| `PYSPACE_HTTP_TIMEOUT_SECS` | `30` | Package index HTTP request timeout. |
| `PYSPACE_HTTP_RETRIES` | `2` | Retry count for transient 5xx/408/429/timeout/network errors. |
| `PYSPACE_HTTP_RETRY_BASE_MS` | `200` | Base backoff in milliseconds for retries. |
| `PYSPACE_HTTP_CONCURRENCY` | `8` | Bounded concurrency for metadata prefetches and downloads. |
| `PYSPACE_CACHE_PRUNE_AGE_SECS` | `2592000` (30 days) | Age threshold for `pyspace cache prune`. |
| `PYSPACE_UPDATE_API_URL` | GitHub Releases API for `amitachengode/Py-Space` | Overrides the self-update releases endpoint. |
| `PYSPACE_UPDATE_TTL_SECS` | `300` | Self-update metadata cache TTL. |
| `GITHUB_TOKEN` / `GH_TOKEN` | Unset | Bearer token for GitHub Releases API requests (`GITHUB_TOKEN` checked first). |
| `RUST_LOG` | Unset | Logging filter (for example `RUST_LOG=debug`). |
| `SHELL` | Platform shell | `activate` chooses fish syntax if it contains `fish`; `shell` spawns it, falling back to `/bin/sh`; `completions` auto-detects `bash`, `zsh`, `fish`, `elvish`, `pwsh`, or `powershell` from its basename. |
| `FISH_VERSION`, `ZSH_VERSION`, `BASH_VERSION`, `ELVISH_VERSION`, `PSModulePath`, `POWERSHELL_DISTRIBUTION_CHANNEL` | Unset | Shell-detection fallbacks for `completions` when `SHELL` is unset or unrecognized; Windows also defaults to PowerShell. `PROFILE` overrides the PowerShell profile path when set. |
| `CC` | Unset | Nuitka C compiler override; must resolve to an executable compiler, quoted arguments supported. |
| `XDG_CACHE_HOME` | `$HOME/.cache` (fallback `.`) | Base for the global cache and gitignore registry cache. |
| `XDG_CONFIG_HOME` | `$HOME/.config` (fallback `.`) | Base for `config.toml` and `credentials.toml`. |
| `XDG_DATA_HOME` | `$HOME/.local/share` (fallback `./.local/share`) | Base for pyspace-managed Python installs. |
| `HOME`, `USERPROFILE` | — | Home directory fallbacks when XDG variables are unset. |
| `LOCALAPPDATA` | — | Windows fallback for the gitignore registry cache when `XDG_CACHE_HOME` is unset. |

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Command succeeded, including up-to-date checks, dry-runs, and no-op removals |
| `1` | Runtime/command error (I/O, network, resolution, lock conflict, build failure, publish failure, update failure, etc.) |
| `2` | Invalid CLI arguments or usage (clap-generated error) |
| Child status | `run`, `tool run`, and `shell` exit with the child process status (or `1` if the child could not be spawned or terminated by a signal without an exit code) |
