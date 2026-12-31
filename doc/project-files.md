[← Docs Index](./README.md) · [Root README](../README.md)

# Project files

Everything `pyspace` needs lives in or next to your project root — the nearest
ancestor directory containing `pyproject.toml`. For exact command behavior see
the [command reference](commands.md); for internals see
[How it works](how-it-works.md).

## Project layout

```text
my-project/
├── pyproject.toml      # [project] metadata, dependency groups, [tool.pyspace]
├── pyspace.lock        # resolved pins and distribution files (commit)
├── .python-version     # interpreter pin (optional, recommended; commit)
├── .gitignore          # your content + managed pyspace block (commit)
├── src/
│   └── main.py         # default entry point for `pyspace run`
├── .venv/              # project virtualenv (generated; do not commit)
└── dist/               # build output (generated; do not commit)
```

`init` writes `pyproject.toml`, `.python-version`, `src/main.py`, and the
managed `.gitignore` block, but it does not create `.venv`, a lockfile, or a
git repository.

## `pyproject.toml`

Standard PEP 621 metadata plus optional pyspace-specific settings:

```toml
[project]
name = "my-api"
version = "0.1.0"
description = ""
requires-python = ">=3.9"
dependencies = [
    "requests>=2.31",
    "httpx; python_version >= '3.10'",
]

[project.optional-dependencies]
web = ["flask>=3"]        # parsed and shown by `pyspace show`; not installable yet

# PEP 735 dependency groups (only `dev` is selected by default)
[dependency-groups]
dev = ["pytest>=8", { include-group = "lint" }]
lint = ["ruff"]

[tool.pyspace]
python = "3.12"                              # interpreter spec
index-url = "https://pypi.org/simple"        # optional index override
cache-dir = ".pyspace-cache"                 # optional project cache override
dev-dependencies = ["pytest>=8"]             # legacy dev list

# Use either the legacy array form...
# gitignore = ["my-secrets.env"]

# ...or the table form (not both):
[tool.pyspace.gitignore]
enabled = true
create_if_missing = true
auto_update = true
ignore_packages = []

[tool.pyspace.gitignore.custom]
python-dotenv = [".env"]
```

| Field | Required | Behavior |
| --- | --- | --- |
| `[project] name` | Yes | Non-blank name. Missing `[project]` or an empty name is a parse error. |
| `[project] version` | No | Used by binary builds and shown by `show`; lock entries use resolved package versions. |
| `[project] requires-python` | No | Recorded as top-level `requires_python` in `pyspace.lock`. |
| `[project] dependencies` | No | Runtime requirements. |
| `[project.optional-dependencies]` | No | Parsed and displayed by `pyspace show`, but not selectable for install yet. Use `[dependency-groups]` instead. |
| `[dependency-groups]` | No | PEP 735 groups with string requirements or `{ include-group = "..." }`. Unknown groups and cycles are errors. |
| `[tool.pyspace] python` | No | Interpreter path or version spec; `--python` overrides it. |
| `[tool.pyspace] index-url` | No | Package index URL; `PYPI_INDEX_URL` overrides it. |
| `[tool.pyspace] cache-dir` | No | Cache root for project operations; relative paths resolve against the project root. |
| `[tool.pyspace] dev-dependencies` | No | Legacy dev requirements, combined with the PEP 735 `dev` group as the default `dev` selection. |
| `[tool.pyspace] gitignore` / `[tool.pyspace.gitignore]` | No | Managed `.gitignore` options and patterns (see [`.gitignore`](#gitignore)). |

Dependency group behavior:

- `lock` resolves `dependencies`, legacy `dev-dependencies`, and every
  `[dependency-groups]` entry, expanding `include-group` recursively, so all
  groups are present in `pyspace.lock`.
- The virtual `dev` group combines legacy `dev-dependencies` with PEP 735
  `dev`. `sync` uses it by default; `run`, `tree`, and `export` accept
  `--group <name>` and `--no-default-groups`.
- `pyspace add --dev` writes to legacy `[tool.pyspace] dev-dependencies`, not
  to `[dependency-groups]`.

`add` and `remove` edit this file with `toml_edit`, preserving comments and
formatting. `add` upserts by normalized package name; `remove` deletes matching
entries from `[project] dependencies`, legacy `dev-dependencies`, and every
PEP 735 group, removing groups/tables left empty. Manifest and lockfile edits
are rolled back if the follow-up lock or sync fails.

### `[build-system]`

Used by `pyspace build` and when `sync` must build a wheel from an sdist:

```toml
[build-system]
requires = ["setuptools>=68", "wheel"]
build-backend = "setuptools.build_meta"
backend-path = ["backend"]         # optional, relative to the source root
```

If the table is absent, pyspace uses the PEP 517 legacy defaults:
`setuptools>=40.8.0` and `setuptools.build_meta:__legacy__`. See
[Sdist builds](how-it-works.md#sdist-builds).

## `pyspace.lock`

TOML lockfile (current format `version = 1`) written by `lock`, `add`, `remove`,
and `upgrade`:

```toml
version = 1
requires_python = ">=3.9"          # from [project] requires-python, when set

[[package]]
name = "requests"
version = "2.32.3"
requires_dist = ["charset-normalizer<4,>=2", "idna<4,>=2.5"]

[[package.files]]
filename = "requests-2.32.3-py3-none-any.whl"
url = "https://files.pythonhosted.org/packages/..."
sha256 = "..."
requires_python = ">=3.8"
packagetype = "bdist_wheel"

[[package.files]]
filename = "requests-2.32.3.tar.gz"
url = "https://files.pythonhosted.org/packages/..."
sha256 = "..."
requires_python = ">=3.8"
packagetype = "sdist"

# Path and git dependencies use [package.source] instead of files:
[[package]]
name = "local-pkg"
version = "0.1.0"
requires_dist = ["six"]

[package.source]
path = "local-pkg"                 # relative to the project root, or absolute
# or:
# git = "https://github.com/org/repo.git"
```

- `version` must be `1`; other values are rejected as unsupported.
- Packages are sorted by normalized name. Index packages record all published
  files for the pinned version; source packages use `[package.source]` and no
  `files`. Optional fields (`requires_python`, `sha256`) may be absent.
- Path source paths stay relative to the project root when declared relative;
  git sources record the URL without the `git+` prefix and no commit pin, so a
  re-lock/re-clone tracks the remote's default branch.
- Writes are atomic (temp sibling plus replace). `lock --check` and
  `sync --locked` compare semantically, ignoring package, `requires_dist`, and
  file ordering.
- Commit `pyspace.lock`. Do not edit it by hand.

## `.python-version`

A single-line interpreter spec, for example `3.12`, written by `pyspace init`
unless the file already exists. It is read during interpreter selection after
`--python`/`[tool.pyspace] python` and `PYSPACE_PYTHON`, and before automatic
discovery. `pyspace python use <spec>` writes `major.minor` to it. Safe to edit
or delete; a spec that matches no discovered interpreter is an error rather
than a silent fallback.

## `.venv/`

The project virtualenv. Normal creation runs
`python -m venv --without-pip`; pyspace unpacks wheels and writes console
scripts itself, so pip is not required. `build --binary` may bootstrap pip via
`ensurepip --upgrade` when it must install a bundler and `uv` is unavailable.

- `sync`, `add`, `remove`, `run`, `activate`, and `shell` ensure `.venv`
  exists and recreate it automatically when its interpreter no longer matches
  the selected one (for example after changing `.python-version`).
- `pyspace venv` prints the existing venv's interpreter and fails if `.venv`
  already exists; pass `--clear` to recreate it. The new interpreter is
  resolved before clearing, so an invalid spec does not destroy a working venv.
- `.venv/bin` (Unix) or `.venv\Scripts` (Windows) is prepended to `PATH` by
  `run`, `tool run`, and `shell`.
- `.venv` is generated and should not be committed.

## `.gitignore`

`pyspace` maintains a marked block inside `.gitignore` and preserves everything
outside it:

```gitignore
# your own entries stay untouched
my-notes.txt

# >>> managed by pyspace (do not edit manually) >>>
.venv/
__pycache__/
*.py[cod]
*.egg-info/
.pytest_cache/
.mypy_cache/
.ruff_cache/
dist/
my-secrets.env
# pyspace: python-dotenv
.env
# <<< managed by pyspace <<<
```

In this example, `my-secrets.env` is a legacy/global base extra.
Legacy markers `# >>> pyspace >>>` / `# <<< pyspace <<<` are recognized and
rewritten to the current markers.

### What goes inside the block

1. **Canonical base entries** — fixed order:
   `.venv/`, `__pycache__/`, `*.py[cod]`, `*.egg-info/`, `.pytest_cache/`,
   `.mypy_cache/`, `.ruff_cache/`, `dist/`.
2. **Base extras** — unattributed patterns from:
   - legacy `[tool.pyspace] gitignore = [...]` (or `patterns = [...]` inside
     `[tool.pyspace.gitignore]`), and
   - per-package patterns for packages currently listed in `pyspace.lock` from
     global `[gitignore]` in `config.toml`.
3. **Per-package sections** — `# pyspace: <normalized-package>` followed by
   patterns, resolved for each package declared anywhere in the manifest in
   this order:
   - skip the package if it is listed in `[tool.pyspace.gitignore]
     ignore_packages`;
   - use the project's `[tool.pyspace.gitignore.custom]` patterns if present
     (replacing registry rules for that package);
   - otherwise use the cached remote registry ruleset;
   - otherwise add nothing. **No package rules are compiled into the binary.**

Patterns already present anywhere in the file, in the base list, or in another
package section are not duplicated. Patterns are trimmed, deduplicated, and
filtered for safety (empty patterns, comments, negations, and overly broad
entries such as `*` or `/` are rejected).

### Remote rule registry

- Default base URL:
  `https://raw.githubusercontent.com/amitachengode/pyspace-registry/main`
  (override with `PYSPACE_REGISTRY_URL`; HTTPS required except loopback HTTP).
- Pyspace fetches `manifest.json` and reads
  `namespaces.gitignore.packages` and `.aliases` (relative paths only; schema
  versions above 1 are rejected). If the manifest is missing or invalid it
  falls back to legacy `gitignore/packages.toml` +
  `gitignore/aliases.json`.
- The cache uses its **own** path resolution, independent of
  `PYSPACE_CACHE_DIR` and project `cache-dir`:
  `$XDG_CACHE_HOME/pyspace/registry/gitignore` →
  `%LOCALAPPDATA%/pyspace/cache/registry/gitignore` →
  `$HOME/.cache/pyspace/registry/gitignore` →
  `.cache/pyspace/registry/gitignore`.
- Freshness TTL is 24 hours (`PYSPACE_REGISTRY_TTL_SECS`), requests time out
  after 3 seconds, and files are capped at 8 MiB. Responses are cached with
  ETag and scoped to the registry base URL.
- With `PYSPACE_OFFLINE=1` or an unreachable registry, cached rules are used
  (fresh or stale); with no cache, the ruleset is empty. `add`, `sync`, and
  `remove` warn briefly and continue — registry problems never fail those
  commands. Use `pyspace gitignore sync`, `status`, and `apply` to manage the
  cache explicitly.

### Configuration and lifecycle

`[tool.pyspace.gitignore]` accepts an untagged table or the legacy array form
`gitignore = ["pattern"]` in `[tool.pyspace]`:

| Key | Default | Behavior |
| --- | --- | --- |
| `enabled` | `true` | Master switch for management and registry fetches |
| `create_if_missing` | `true` | Create `.gitignore` in a git repository when absent |
| `auto_update` | `true` | Automatically reconcile on `sync`/`remove` and apply package rules on `add`; explicit `gitignore apply` still works when false |
| `ignore_packages` | `[]` | Normalized package names that never get package sections |
| `custom` | `{}` | Map of normalized package name to patterns; overrides registry rules |
| `patterns` | `[]` | Extra base patterns (same role as legacy `gitignore = [...]`) |

- `PYSPACE_NO_GITIGNORE` (truthy: `1`, `true`, `yes`, `on`) disables all
  `.gitignore` work, including registry fetches and warnings.
- `pyspace init` eagerly creates the managed block even without `.git`, unless
  disabled.
- Other project commands manage `.gitignore` only when `.gitignore` already
  exists, or when the project has a `.git` directory and `create_if_missing`
  is true.
- `sync` and `remove` reconcile declared package sections after non-dry-run
  work (`remove` skips this with `--keep-gitignore`); `add` applies rules for
  added packages after success unless `--no-gitignore`.
- Sections for packages no longer declared in the manifest are removed, except
  patterns still needed by the base or another section.
- Entries deleted inside the managed block are re-added on the next update.
  Anything outside the block is preserved; pattern normalization compares
  trailing slashes loosely. Place a negation (`!pattern`) outside the block to
  override a managed pattern.

## Global config and credentials

Global configuration lives in `$XDG_CONFIG_HOME/pyspace/` or
`~/.config/pyspace/` (the fallback when neither `XDG_CONFIG_HOME` nor `HOME`
is set is `./pyspace`).

### `config.toml`

Currently only `[gitignore]` is read. Keys are package names; values are
pattern lists added as unattributed **base extras** while the package is
present in `pyspace.lock`:

```toml
[gitignore]
myapp = ["myapp/secrets.toml", "myapp/credentials.toml"]
```

Package names are matched normalized (case/underscore/dot-insensitive). A
missing file yields empty config; a malformed file prints a warning and is
ignored. These patterns are legacy base extras, not per-package section
overrides — use `[tool.pyspace.gitignore.custom]` to replace a package's
registry rules.

### `credentials.toml`

Optional index and upload credentials, never stored in the project:

```toml
[[index]]
url = "https://private.example/simple"
token = "pypi-..."              # sent as username "__token__"

[[index]]
url = "https://upload.pypi.org/legacy"
username = "..."
password = "..."

# Table form keyed by URL is also accepted:
[indexes."https://mirror.example/simple"]
token = "..."

# Legacy global fallback fields:
# token = "..."
# username = "..."
# password = "..."
```

- In `[[index]]`, `url` is required (`index-url` and `index_url` are accepted
  aliases); a missing URL is a configuration error. In `[indexes."url"]` the
  key supplies the URL when `url` is absent.
- Entries with neither a non-empty token nor a non-empty username+password are
  ignored. A token maps to username `__token__`.
- Matching ignores URL spelling differences in scheme/host case and default
  ports, requires matching scheme, host, and port, and matches the longest
  normalized path prefix on a `/` boundary. A query in the scope entry must
  match exactly.
- Resolution order for a URL: the most specific matching scoped entry, then
  `PYPI_TOKEN`, then `PYPI_USERNAME` + `PYPI_PASSWORD`, then legacy global
  fields from `credentials.toml`.
- Package index requests send scoped credentials only to URLs matching their
  scope. Environment/global fallback credentials are attached only when the
  request URL shares an origin with the configured index, so global tokens are
  not sent to third-party file hosts such as `files.pythonhosted.org`.
  `pyspace publish` resolves credentials for the explicitly targeted
  repository URL.
- A missing `credentials.toml` is treated as empty; invalid TOML or invalid
  entries (for example a `[[index]]` without `url`) are errors.

## Cache and data paths

### Resolution order

| What | Precedence |
| --- | --- |
| Project cache root (for project operations such as `lock`, `sync`, `add`, `remove`, `upgrade`, `outdated`, `run`, `tool run`, `build`, and ephemeral source/build work) | `PYSPACE_CACHE_DIR` (non-empty) → `[tool.pyspace] cache-dir` (relative to project root) → global cache root |
| Global cache root | `PYSPACE_CACHE_DIR` → `$XDG_CACHE_HOME/pyspace` → `$HOME/.cache/pyspace` → `./pyspace` |
| `pyspace cache` subcommands | Global cache root only; ignores project `cache-dir` |
| Gitignore registry cache | `$XDG_CACHE_HOME/pyspace/registry/gitignore` → `%LOCALAPPDATA%/pyspace/cache/registry/gitignore` → `$HOME/.cache/pyspace/registry/gitignore` → `.cache/pyspace/registry/gitignore`; ignores both `PYSPACE_CACHE_DIR` and project `cache-dir` |
| Self-update metadata cache | `<global cache root>/self-update/`; ignores project `cache-dir` |
| Global config and credentials | `$XDG_CONFIG_HOME/pyspace/` → `$HOME/.config/pyspace/` → `./pyspace/` |
| Managed Python installs | `$XDG_DATA_HOME/pyspace/python` → (`HOME` or `USERPROFILE`)/`.local/share/pyspace/python` → `./.local/share/pyspace/python` |

Notes:

- On macOS and Windows, XDG environment variables are honored when set; when
  unset, pyspace falls back to `$HOME`-based XDG-style defaults rather than
  platform-specific cache directories. The gitignore registry additionally
  checks `LOCALAPPDATA` before `HOME`.
- `pyspace info` works outside a project and caches metadata under the global
  cache's `metadata/` directory.

### Cache layout

Under a cache root used by project operations:

| Directory | Contents |
| --- | --- |
| `wheels/` | Content-addressed wheel downloads: `wheels/<sha256>/<filename>` (or `by-url/<hash>/`) with unpacked trees under `unpacked/`; wheels built from sdists live under `built/<key>/` with `<key>.built` markers |
| `metadata/` | Cached index responses (JSON/HTML bodies) and `.meta.json` sidecars with ETag, Last-Modified, source URL, and fetch time; keys include the index URL |
| `build/` | Isolated PEP 517 build environments (`<hash>/` with a `.complete` marker) and temporary scratch build directories |
| `envs/` | Cached ephemeral environments for `run --with`, PEP 723 scripts, and `tool run`; each is `<hash>/.venv` with `pyspace.lock` and `.pyspace-env` |
| `git/` | Shallow clones of `git+` dependencies, keyed by a hash of the URL |
| `self-update/` | Cached GitHub Releases API responses and staging (global cache root only) |

Project `.venv` directories are outside the cache and are never deleted by
`pyspace cache clean` or `prune`. See
[`pyspace cache`](commands.md#pyspace-cache) for cleanup rules and safety
refusals.

### Shell completion paths

`pyspace completions` writes outside the cache, using per-shell user
directories (see [`pyspace completions`](commands.md#pyspace-completions)):

| Shell | Completion file | Profile touched |
| --- | --- | --- |
| Bash | `$XDG_DATA_HOME/bash-completion/completions/pyspace` (default `~/.local/share/...`) | None |
| Zsh | `~/.zfunc/_pyspace` | `~/.zshrc` (managed `# pyspace completions` lines) |
| Fish | `$XDG_CONFIG_HOME/fish/completions/pyspace.fish` (default `~/.config/...`) | None |
| PowerShell | `pyspace.ps1` beside the profile: `Documents/PowerShell` or `Documents/WindowsPowerShell` on Windows, `$XDG_CONFIG_HOME/powershell` on Unix | `$PROFILE` / `Microsoft.PowerShell_profile.ps1` (managed guarded source line) |
| Elvish | `$XDG_CONFIG_HOME/elvish/lib/pyspace.elv` (default `~/.config/...`) | None |

`PROFILE` overrides the PowerShell profile path. `--uninstall` removes the
completion file and managed profile lines without touching user content.

### What to commit

Commit `pyproject.toml`, `pyspace.lock`, `.python-version` (if used), and
`.gitignore`. Do not commit `.venv/`, `dist/`, or any cache directory
(including a project-local `cache-dir`).
