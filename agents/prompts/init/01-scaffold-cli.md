# STATUS: pending

# Prompt 01 — Scaffold the Rust CLI

## Goal

Create the initial Rust binary crate with a working `clap` CLI skeleton that
prints help and has subcommand stubs.

## Scope

- `cargo init` a binary crate at repo root (or `cargo new` into current dir)
- Add dependencies: `clap` (derive), `tokio`, `tracing`, `tracing-subscriber`,
  `anyhow`, `thiserror`, `serde`, `toml`
- Create `src/main.rs`, `src/cli.rs` with subcommand enum stubs:
  `init`, `add`, `remove`, `sync`, `run`, `venv`, `lock`
- Wire `tracing_subscriber` init and `anyhow` error return in `main`
- `pyspace --help` and `pyspace <cmd> --help` must work

## Out of scope

- Any real functionality — stubs return `todo!("...")` or a friendly "not yet
  implemented" message, not panics
- Python interaction of any kind

## Acceptance criteria

- [ ] `cargo build` succeeds
- [ ] `cargo clippy -- -D warnings` clean
- [ ] `cargo run -- --help` lists all subcommands
- [ ] `cargo fmt --check` clean
