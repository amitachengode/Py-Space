# Py-Space — Project Overview

Py-Space is a Python project and environment manager written in Rust, inspired by
[uv](https://github.com/astral-sh/uv). It is being built via AI-assisted
("vibe-coded") development, so clarity of spec and conventions matters more than
hand-written code.

## Goals

- Fast dependency resolution and package installation for Python projects
- Virtual environment creation and management
- `pyproject.toml`-compatible project manifests (where practical)
- A lockfile for reproducible installs
- A single fast CLI binary

## Non-goals (initially)

- Replacing pip entirely on day one — pyspace manages environments; general
  PEP 517 build/publish support is specced (`prompts/features/17`) but not
  yet implemented

## Tech stack

- **Language:** Rust (edition 2021, stable toolchain)
- **CLI:** `clap` (derive API)
- **Async/runtime:** `tokio` for network/parallelism
- **HTTP:** `reqwest` (with rustls)
- **Serialization:** `serde` + `toml` / `serde_json`
- **Errors:** `thiserror` + `anyhow` (library vs binary boundary)
- **Logging:** `tracing` + `tracing-subscriber`
- **Parallelism:** `rayon` or `tokio` tasks for downloads

## Repo layout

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
└── agents/         # vibecoding docs (this directory)
```

## Guiding principles

1. **Correctness first, speed second** — a resolver that produces wrong
   environments is worse than a slow one. Optimize after it's right.
2. **Prefer stdlib/existing crates** — do not hand-roll TOML parsing, HTTP, or
   zip handling.
3. **Small, reviewable PRs** — each prompt in `agents/prompts/` should produce
   one coherent, testable unit of work.
4. **Document decisions** — non-obvious choices go in code comments or an ADR
   under `agents/rules/`.
