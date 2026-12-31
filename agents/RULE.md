# Py-Space Rules for Agent Development

## Project Overview

**Py-Space** is a Python project and environment manager written in Rust, inspired by [uv](https://github.com/astral-sh/uv). It is being built via AI-assisted ("vibe-coded") development.

### Goals
- Fast dependency resolution and package installation for Python projects
- Virtual environment creation and management
- `pyproject.toml`-compatible project manifests (where practical)
- A lockfile for reproducible installs
- A single fast CLI binary

### Non-goals (initially)
- Replacing pip entirely on day one — pyspace manages environments; PEP 517 build/publish already landed (see `agents/FEATURES.md`)

### Tech Stack
- **Language**: Rust (edition 2024, stable toolchain)
- **CLI**: `clap` (derive API) + `clap_complete`
- **Async/runtime**: `tokio` for network/parallelism
- **HTTP**: `reqwest` (with rustls)
- **Serialization**: `serde` + `toml` / `serde_json`; manifest edits use `toml_edit`
- **PEP parsing**: `pep440_rs` / `pep508_rs` — never hand-roll version or requirement parsing
- **Errors**: `thiserror` + `anyhow` (library vs binary boundary)
- **Logging**: `tracing` + `tracing-subscriber` (`RUST_LOG`)
- **Progress UI**: `indicatif` / `console`, centralized in `src/ui.rs`
- **Parallelism**: `tokio` tasks with bounded concurrency for HTTP fetches; keep ordering deterministic

### Repo Layout
```
pyspace/                    # workspace root (this repo)
├── Cargo.toml              # single crate; no workspace split
├── Cargo.lock              # committed — the reproducibility mechanism
├── src/
│   ├── main.rs             # CLI entrypoint + dispatch only
│   ├── cli.rs              # clap command definitions
│   ├── ui.rs               # progress bars / tty-aware output helpers
│   ├── binary_builder.rs   # standalone executable builds (PyInstaller/Nuitka), archives, checksums
│   ├── self_update.rs      # GitHub Releases self-update: targets, managed-install guard, checksums, OS swaps
│   ├── completions.rs      # shell detection, completion paths, clap_complete install/print/uninstall
│   ├── config.rs           # global config file (~/.config/pyspace/config.toml)
│   ├── gitignore.rs        # managed .gitignore block + pattern rules
│   ├── gitignore_registry.rs # remote per-package .gitignore rule registry + disk cache
│   ├── publish.rs          # legacy index upload API client + artifact inspection
│   ├── source.rs           # path/git dependency acquisition + metadata
│   ├── commands/           # handlers: env.rs, ephemeral.rs, gitignore_cmd.rs, misc.rs, package.rs, project.rs, python.rs
│   ├── project/            # pyproject.toml parsing, discovery, manifest edits
│   ├── python/             # mod.rs (discovery/selection) + install.rs (managed builds)
│   ├── venv/               # virtualenv creation/management
│   ├── pypi/               # PyPI JSON API + simple-index client, metadata cache
│   ├── resolve/            # dependency resolution (index requirements)
│   ├── install/            # wheel download/verify/extract into site-packages
│   ├── build/              # PEP 517 sdist/source → wheel builds
│   ├── lock/               # lockfile read/write
│   └── cache/              # global package cache
├── doc/                    # user-facing usage guides (README is the index)
├── agents/                 # consolidated agent guidance (this directory)
│   ├── README.md           # short index of this directory
│   ├── FEATURES.md         # implemented features + completion checkboxes
│   ├── INSTRUCTIONS.md     # agent session rules and workflow
│   └── RULE.md             # this file: conventions and workflow rules
├── tests/                  # CLI integration tests (clap + tempdirs)
├── .github/scripts/        # feature_cli_tests.py (cross-platform release-binary CLI matrix)
└── .github/workflows/      # ci.yml (fmt/clippy/offline tests), feature-tests.yml (OS feature/flag matrix), release.yml (tag-triggered binaries)
```

### Guiding Principles
1. **Correctness first, speed second** — a resolver that produces wrong environments is worse than a slow one. Optimize after it's right.
2. **Prefer stdlib/existing crates** — do not hand-roll TOML parsing, HTTP, zip/tar handling, or PEP 440/508 parsing.
3. **Small, reviewable changes** — each feature in `agents/FEATURES.md` should produce one coherent, testable unit of work.
4. **Document decisions** — non-obvious choices go in code comments or a note in `agents/RULE.md`.
5. **Security is correctness** — validate all external input (archive paths, filenames, console-script names, git remotes) before touching the filesystem or spawning processes. Several 0.2.0 fixes were zip-slip/tar-slip/command-injection class bugs; do not regress them.

## Rust Conventions

### Toolchain
- Stable Rust, edition 2024 (see `Cargo.toml`)
- `cargo fmt --check` and `cargo clippy --all-targets --locked -- -D warnings` must pass before any task is considered done
- No `unsafe` unless absolutely necessary and documented
- Keep the crate a single binary; only split into a workspace when a module genuinely needs to be a library

### Error Handling
- Library-style modules: define typed errors with `thiserror`.
- `main.rs` / CLI layer: use `anyhow` for ergonomic top-level errors, convert typed errors at the boundary.
- Never `unwrap()`/`expect()` in code paths reachable from user input; reserve them for invariants and tests.

### Async vs Sync
- Use `tokio` for anything doing network I/O (PyPI index, downloads).
- CPU-bound or filesystem-light work (TOML parsing, resolution logic) can be sync; keep async boundaries clean — don't make everything async by default.

### CLI Conventions
- All user-facing commands go through `clap` derive structs in `src/cli.rs`; handlers live in `src/commands/`.
- Follow uv-style UX: terse flags, sensible defaults, `--verbose`-style detail via `RUST_LOG`.
- TTY-aware progress/spinners via `indicatif`/`console`; structured logs via `tracing`.
- Never invent flags in docs — mirror the actual `--help` output.

### Testing
- Unit tests inline (`#[cfg(test)]`) for pure logic (resolution, parsing, path checks).
- CLI integration tests in `tests/`; use `tempfile` tempdirs, never touch the real user environment.
- Network-dependent tests must be marked `#[ignore]` (as in `pypi_live`, `venv_create_live`); `cargo test --offline --locked` must pass in CI (`.github/workflows/ci.yml` fetches the committed lockfile first).
- Any security fix must come with a regression test (see the 0.2.0 zip-slip and git-remote validation tests).
- Every CLI feature/flag also needs release-binary coverage in `.github/workflows/feature-tests.yml` (driven by `.github/scripts/feature_cli_tests.py`); see [Feature & Flag Verification Rules](#feature--flag-verification-rules).

### Gotchas
- `.gitignore` is Rust-flavored now, but still ignores Python venv artifacts (`.venv/`, `__pycache__/`). Do NOT add a bare `venv/` or `env/` rule — it would shadow `src/venv/` and `src/env/`.
- When adding a new `src/` submodule, run `git check-ignore -v src/<mod>/` before committing.
- `source` is a single file (`src/source.rs`), while `publish` is also a single file (`src/publish.rs`) — repo layout docs historically described both as directories. Follow the tree above.
- Installed packages are skipped via `{name}-{version}.dist-info`; source (path/git) packages intentionally rebuild on every `sync`.
- Self-update state lives under `<cache>/self-update/` (`releases.json`, ETag/last-checked metadata, and temporary staging). Release discovery uses `PYSPACE_UPDATE_API_URL` for tests, optional `GITHUB_TOKEN`/`GH_TOKEN`, and a short TTL (`PYSPACE_UPDATE_TTL_SECS` override); only send `If-None-Match` when the cached body parses, and bound API/error/checksum/archive response sizes. `--target` is for `--check`/`--dry-run` only; never apply a target override. Never replace binaries in managed Homebrew/Cargo/Scoop/winget/system paths without `--force`, always fetch checksum metadata and verify SHA-256 before extracting or swapping, and fail read-only binary parents before network/download with a path/permission hint (mode bits plus create/remove probe). macOS swaps clear `com.apple.quarantine` best-effort and warn if Gatekeeper blocks execution (time-bounded probe), and Windows `.old` cleanup runs only on normal startup, never during self-update.
- Per-package `.gitignore` rules are not bundled in the binary: `gitignore_registry` reads the registry's root `manifest.json` (`namespaces.gitignore.packages` / `.aliases`), falling back to the legacy `gitignore/packages.toml` + `gitignore/aliases.json` paths, from `https://raw.githubusercontent.com/amitachengode/pyspace-registry/main`, and caches them under `$XDG_CACHE_HOME/pyspace/registry/gitignore`. Manifest paths must stay relative (no absolute paths, `..`, schemes) and unsupported schema versions fall back to legacy paths. Without network/cache, package rules are skipped (`pyspace gitignore sync` refreshes). Keep registry fetches HTTPS-only (localhost exception for tests) and validate/sanitize remote patterns before writing.

### Dependencies
- Add dependencies with `cargo add` / `cargo add --dev`, not by hand-editing `Cargo.toml`.
- Caret ranges (e.g. `anyhow = "1.0.105"`) are the norm; `Cargo.lock` is committed and pins exact versions for reproducible builds. Do not hand-edit `Cargo.lock`.
- Prefer published versions at least 7 days old; justify any dependency that pulls in a large tree.

## Feature & Flag Verification Rules

Every implemented CLI feature and flag must be exercised end-to-end by the compiled `pyspace` binary before it is considered complete. Rust unit/integration tests are necessary but not sufficient: a feature or flag without workflow coverage is untested.

- **No untested features or flags** — any new or changed `clap` command, subcommand, or flag must add or update coverage in `.github/workflows/feature-tests.yml` / `.github/scripts/feature_cli_tests.py` in the same change. Never document or test unimplemented flags as if they exist.
- **Flag matrix coverage** — test defaults, explicit overrides, negative/disable/opt-out flags (`--no-*`, `--keep-*`, `PYSPACE_NO_GITIGNORE`, etc.), `--dry-run`/`--check`/`--locked` non-mutation (files, lockfiles, venvs, and binaries unchanged), and expected non-zero failure paths. Assert exit codes, absence of Rust panic output, and expected side effects.
- **Binary-first verification in isolation** — run the compiled release binary (not `cargo run`) against temporary workspaces outside the repository root, with isolated `HOME`/cache/config/XDG directories and `PYSPACE_PYTHON` pointed at the CI Python. Use local fixtures and loopback mock servers; never touch real user state or require live network access.
- **Cross-platform matrix** — `feature-tests.yml` runs on `ubuntu-latest`, `windows-latest`, and `macos-latest`; fixtures, scripts, and bundler stubs must work on all three.
- **Fail fast** — the workflow must fail immediately on an unexpected exit code, a Rust panic marker, or any file mutation during `--dry-run`/`--check`. Network-dependent live operations that cannot run offline must be documented as explicit CI gaps, not faked or claimed as verified.
- **Definition of done and release gate** — a CLI feature/flag change is not done, and must not be released or tagged, until `feature-tests.yml` passes (alongside `cargo fmt --check`, clippy, and offline tests). Update `agents/FEATURES.md` whenever verification status changes.

## Workflow Rules

### Vibecoding Workflow

**How agent sessions should work on this repo.**

#### Before starting any task
1. Read `agents/FEATURES.md` — what features are implemented and which are not.
2. Read `agents/RULE.md` — coding conventions and workflow rules you must follow.
3. Read `agents/INSTRUCTIONS.md` — startup checklist, hard rules, definition of done.
4. Check `git status` and review `agents/FEATURES.md` to see repo state and feature completion.
5. If features are incomplete, review the feature list before starting work — do not assume.

#### During work
- Work on one feature at a time. Do not scope-creep.
- If the feature's spec conflicts with reality in the code, stop and surface the conflict rather than silently deviating.
- Keep diffs small and idiomatic; match surrounding code style.
- Run `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --offline --locked` before declaring done.
- For CLI feature/flag changes, update and pass the feature/flag verification workflow (see [Feature & Flag Verification Rules](#feature--flag-verification-rules)).

#### After work
- Summarize what was built, what was deferred, and any decisions made.
- If a new convention or gotcha was discovered, update the relevant section in `agents/RULE.md` or add a note to `agents/FEATURES.md` checkboxes.
- Commit, push, and (once the release checklist is satisfied) create and push annotated release tags automatically unless the developer explicitly instructs not to push or tag.

### Prompt Lifecycle (historical — now tracked via FEATURES.md)
- Previously, prompts in `agents/prompts/` described a unit of work.
- Once a prompt was fully implemented, it was marked done rather than deleting it — the history was useful context for future sessions.
- **Now**: Feature status is tracked via checkboxes in `agents/FEATURES.md`. All 15 prompts (02–15, 17) are implemented; prompt 16 (workspaces) is excluded per user request.
- The former `agents/prompts/` and `agents/rules/` subdirectories have been consolidated into `agents/FEATURES.md`, `agents/INSTRUCTIONS.md`, and `agents/RULE.md`; no subdirectories remain under `agents/`.

### Documentation Maintenance
- Update the **root `README.md`**, the relevant **`doc/*.md`** guide, and the **`## [Unreleased]`** section of `CHANGELOG.md` in the same commit as any user-facing code change:
  - New CLI command or flag → add it to the command table, `doc/commands.md`, and the changelog
  - Install/usage/config changes → update `README.md` and `doc/getting-started.md` / `doc/project-files.md`
  - Architecture changes → update `doc/how-it-works.md` and this file's repo layout
  - New failure mode → add an entry to `doc/troubleshooting.md`
  - Security fix → add a `### Security` entry to `CHANGELOG.md [Unreleased]`
- **Truth over polish**: only document what works today. Put planned features under a clearly-labeled "Roadmap" section, never in usage docs.
- Keep the root README short — install, quickstart, command list, dev notes. Mirror the CLI's actual `--help` output; don't invent flags.
- No emojis, no badges that don't exist yet, no marketing fluff in user docs.
- Keep `doc/README.md` in sync when adding/removing a guide; it is the index for that directory.
- When releasing, move `CHANGELOG.md [Unreleased]` items under a new `## [x.y.z] - YYYY-MM-DD` heading and bump `Cargo.toml` in the same commit.

### Versioning, Commits, and Releases

#### Automatic push/tag policy
- Agents may commit, push, and create/push annotated release tags automatically once verification passes and the pre-tag checklist below is satisfied.
- Do not wait for an explicit push or tag request unless the developer explicitly says not to push or tag.
- The developer will state what has already been done or which features have to be implemented; use that as the scope of the task.

#### Commit messages (Conventional Commits)
- Every commit message follows `<type>(<optional-scope>): <short imperative summary>`.
- Types: `feat:` (new user-facing feature, CLI subcommand/flag, config option, or integration), `fix:` (backwards-compatible bug, validation, or edge-case fix), `docs:` (documentation only), `refactor:` (internal restructuring, no behavior change), `test:` (tests only), `chore:` (build, CI, tooling, dependency, or maintenance).
- Mark breaking changes with `!` (e.g. `feat!: ...`) or a `BREAKING CHANGE:` footer.

#### Semantic Versioning (`MAJOR.MINOR.PATCH`)
- **Patch (`X.Y.Z+1`):** backwards-compatible `fix:` commits, security patches, or minor internal polish only. Never tag a new user-facing feature, CLI subcommand/flag, or config option as a patch.
- **Minor (`X.Y+1.0`):** one or more backwards-compatible `feat:` commits with no breaking changes; reset `PATCH` to `0`.
- **Major (`X+1.0.0`):** one or more breaking changes (`!` or `BREAKING CHANGE:`) to CLI flags, config schemas, exit codes, or documented behavior; reset `MINOR` and `PATCH` to `0`.
- **Pre-release (`vX.Y.Z-rc.N` / `-alpha.N`):** incomplete or experimental releases before promoting to a stable tag.

#### Pre-tag and release checklist
Before creating any tag, bumping the `Cargo.toml` version, or writing a release entry, an agent must:
1. Run `git log <last-tag>..HEAD --oneline` (or inspect the full diff if no tag exists yet).
2. Classify the range by highest-impact change: any `BREAKING CHANGE`/`!` → **Major**; else any `feat:` or newly added command/flag/config option → **Minor**; else `fix:`/bug fixes only → **Patch**.
3. Refuse a patch bump if `feat:` commits or new user-facing capabilities exist since the last tag; flag the mismatch and propose the correct minor (or major) version instead.
4. Update `CHANGELOG.md` (Keep a Changelog sections: `Added`, `Changed`, `Fixed`, `Removed`) for the exact version and date, and bump `Cargo.toml` in the same commit (see Documentation Maintenance); refresh `Cargo.lock` with Cargo (run `cargo check` without `--locked` after updating `Cargo.toml`, then confirm `--locked` checks pass) rather than editing the lockfile by hand.
5. Verify `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --offline --locked` pass before creating an annotated tag: `git tag -a vX.Y.Z -m "..."`.

#### Scope separation
- CLI versioning and release rules live here in the main tool repo (`agents/RULE.md`).
- Registry data/curation rules (normalization, empty-by-default, blocklists, PR-only updates) belong in the registry repo's `AGENT.md`, not here.

### Dev docs vs user docs
- `README.md` (root) — users: install, usage, examples.
- `doc/` — users: detailed guides (`commands`, `getting-started`, `project-files`, `how-it-works`, `troubleshooting`).
- `agents/` — contributors/agents: how the project is built. Three core files (`FEATURES.md`, `INSTRUCTIONS.md`, `RULE.md`) plus a short `README.md` index. Do not duplicate agent internals into user docs.
- Complex design decisions may get a guide under `doc/` if they outgrow a comment; add it to `doc/README.md` when created.
