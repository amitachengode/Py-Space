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

- Publishing packages to PyPI
- Replacing pip entirely — pyspace manages environments; it does not need to be
  a general-purpose pip replacement on day one

## Tech stack

- **Language:** Rust (edition 2021, stable toolchain)
- **CLI:** `clap` (derive API)
- **Async/runtime:** `tokio` for network/parallelism
- **HTTP:** `reqwest` (with rustls)
- **Serialization:** `serde` + `toml` / `serde_json`
- **Errors:** `thiserror` + `anyhow` (library vs binary boundary)
- **Logging:** `tracing` + `tracing-subscriber`
- **Parallelism:** `rayon` or `tokio` tasks for downloads

## Repo layout (planned)

```
pyspace/            # workspace root (this repo)
├── Cargo.toml      # single crate to start; split into workspace later if needed
├── src/
│   ├── main.rs     # CLI entrypoint (clap)
│   ├── cli.rs      # command definitions
│   ├── project/    # pyproject.toml parsing, project discovery
│   ├── resolve/    # dependency resolution
│   ├── venv/       # virtualenv creation/management
│   ├── install/    # wheel/sdist download + install
│   ├── lock/       # lockfile read/write
│   └── cache/      # global package cache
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
