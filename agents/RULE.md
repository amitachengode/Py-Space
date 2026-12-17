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
- Replacing pip entirely on day one — pyspace manages environments; PEP 517 build/publish landed via prompts/features/17

### Tech Stack
- **Language**: Rust (edition 2021, stable toolchain)
- **CLI**: `clap` (derive API)
- **Async/runtime**: `tokio` for network/parallelism
- **HTTP**: `reqwest` (with rustls)
- **Serialization**: `serde` + `toml` / `serde_json`
- **Errors**: `thiserror` + `anyhow` (library vs binary boundary)
- **Logging**: `tracing` + `tracing-subscriber`
- **Parallelism**: `rayon` or `tokio` tasks for downloads

### Repo Layout
```
pyspace/            # workspace root (this repo)
├── Cargo.toml      # single crate to start; split into workspace later if needed
├── src/
│   ├── main.rs     # CLI entrypoint + dispatch only
│   ├── cli.rs      # clap command definitions
│   ├── commands/   # command handlers (project/env/python/misc) + shared helpers
│   ├── project/    # pyproject.toml parsing, project discovery, manifest edits
│   ├── python/     # interpreter discovery + managed installs (install.rs)
│   ├── venv/       # virtualenv creation/management
│   ├── pypi/       # PyPI JSON API + simple-index client, metadata cache
│   ├── resolve/    # dependency resolution (index requirements)
│   ├── source/     # path/git dependency acquisition + metadata
│   ├── install/    # wheel download/verify/extract into site-packages
│   ├── build/      # PEP 517 sdist/source → wheel builds
│   ├── lock/       # lockfile read/write
│   ├── cache/      # global package cache
│   ├── config/     # global config file
│   └── gitignore/  # managed .gitignore block + pattern rules
└── agents/         # consolidated vibecoding docs (this directory)
  ├── FEATURES.md   # implemented features + completion status (checkboxes)
  ├── INSTRUCTIONS.md # agent session rules and workflow
  └── RULE.md       # development conventions and workflow rules
```

### Guiding Principles
1. **Correctness first, speed second** — a resolver that produces wrong environments is worse than a slow one. Optimize after it's right.
2. **Prefer stdlib/existing crates** — do not hand-roll TOML parsing, HTTP, or zip handling.
3. **Small, reviewable PRs** — each feature in `agents/FEATURES.md` should produce one coherent, testable unit of work.
4. **Document decisions** — non-obvious choices go in code comments or an ADR under `agents/`.

## Rust Conventions

### Toolchain
- Stable Rust, edition 2021 (move to 2024 when the toolchain is stable in CI)
- `cargo fmt` and `cargo clippy` must pass before any task is considered done
- No `unsafe` unless absolutely necessary and documented

### Crate Structure
- Start as a **single binary crate**. Only split into a workspace when a module genuinely needs to be a library.
- Module layout mirrors the planned `src/` tree.

### Error Handling
- Library-style modules: define typed errors with `thiserror`.
- `main.rs` / CLI layer: use `anyhow` for ergonomic top-level errors, convert typed errors at the boundary.
- Never `unwrap()`/`expect()` in code paths reachable from user input; reserve them for invariants and tests.

### Async vs Sync
- Use `tokio` for anything doing network I/O (PyPI index, downloads).
- CPU-bound or filesystem-light work (TOML parsing, resolution logic) can be sync; keep async boundaries clean — don't make everything async by default.

### CLI Conventions
- All user-facing commands go through `clap` derive structs in `cli.rs`.
- Follow uv-style UX: terse flags, sensible defaults, `--verbose` for detail.
- Progress/spinners via `indicatif`; structured logs via `tracing`.

### Testing
- Unit tests inline (`#[cfg(test)]`) for pure logic (resolution, parsing).
- Integration tests in `tests/` for CLI behavior; use tempdirs, never touch the real user environment.
- Network-dependent tests must be marked `#[ignore]` or gated behind a feature; CI must pass offline.

### Gotchas
- `.gitignore` is Rust-flavored now, but still ignores Python venv artifacts (`.venv/`, `__pycache__/`). Do NOT add a bare `venv/` or `env/` rule — it would shadow `src/venv/` and `src/env/`.
- When adding a new `src/` submodule, run `git check-ignore -v src/<mod>/` before committing.

### Dependencies
- Prefer versions published at least 7 days ago; pin exact versions in `Cargo.toml` for reproducibility until the project matures.
- Add dependencies via `cargo add`, not by hand-editing `Cargo.toml`.

## Workflow Rules

### Vibecoding Workflow

**How agent sessions should work on this repo.**

#### Before starting any task
1. Read `agents/FEATURES.md` — what features are implemented and which are not.
2. Read `agents/RULE.md` — coding conventions and workflow rules you must follow.
3. Check `git status` and review `agents/FEATURES.md` to see repo state and feature completion.
4. If features are incomplete, review the feature list before starting work — do not assume.

#### During work
- Work on one feature at a time. Do not scope-creep.
- If the feature's spec conflicts with reality in the code, stop and surface the conflict rather than silently deviating.
- Keep diffs small and idiomatic; match surrounding code style.
- Run `cargo fmt`, `cargo clippy -- -D warnings`, and `cargo test` (offline) before declaring done.

#### After work
- Summarize what was built, what was deferred, and any decisions made.
- If a new convention or gotcha was discovered, update the relevant section in `agents/RULE.md` or add a note to `agents/FEATURES.md` checkboxes.
- Commit only per the established workflow — never push without an explicit user request.

### Prompt Lifecycle (historical — now tracked via FEATURES.md)
- Previously, prompts in `agents/prompts/` described a unit of work.
- Once a prompt was fully implemented, it was marked done (check the box / add a `STATUS: done` line at the top) rather than deleting it — the history was useful context for future sessions.
- **Now**: Feature status is tracked via checkboxes in `agents/FEATURES.md`. All 15 prompts (02–15, 17) are implemented; prompt 16 is ignored per user request.
- The `agents/prompts/` and `agents/rules/` subdirectories have been consolidated into top-level `agents/FEATURES.md`, `agents/INSTRUCTIONS.md`, and `agents/RULE.md`.

### README Maintenance
- Update `README.md` in the **same commit** as any change that affects it:
  - New CLI command or flag → add to the command list/usage section
  - Install/usage instructions change → update those sections
  - Project status changes ("early development", feature landed) → update status/features sections
  - Version/support policy changes
- **Truth over polish**: Only document what works today. Put planned features under a clearly-labeled "Roadmap"/"Planned" section, never in usage docs.
- Keep it short — install, quickstart (`pyspace init && pyspace add ... && pyspace run`), command list, dev notes for contributors.
- Mirror the CLI's actual `--help` output; don't invent flags.
- No emojis, no badges that don't exist yet, no marketing fluff.
- If a feature's acceptance criteria include user-facing behavior, add a "README updated" checkbox-style note in the summary.

### Dev docs vs user docs
- `README.md` (root) — users: install, usage, examples.
- `agents/` — contributors/agents: how the project is built. Contains only the 3 consolidated files: `FEATURES.md`, `INSTRUCTIONS.md`, `RULE.md`. Do not duplicate agent internals into the README.
- Complex design decisions may get a doc under `docs/` if they outgrow a comment — create `docs/` only when needed.