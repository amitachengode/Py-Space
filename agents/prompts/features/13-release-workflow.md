# STATUS: done

# Prompt 13 — tag-triggered release workflow

## Goal

Automate GitHub releases: pushing an annotated semver tag (`vX.Y.Z`)
builds the `pyspace` binary for supported platforms and publishes a
GitHub release with the artifacts attached. Nothing runs on branch
pushes or ordinary commits — releases happen **only** for tagged pushes.

## Scope

- `.github/workflows/release.yml`:
  - Trigger: `push` with `tags: ['v*']` only. No `pull_request`,
    no `push` to branches, no `workflow_dispatch` (keep it tag-only per
    requirement; manual dispatch can be added later if needed).
  - Verify job/step: the tag must match `version` in `Cargo.toml`
    (strip leading `v`). Mismatch → fail fast with a clear message.
  - Build matrix: `cargo build --release --locked` per target —
    - `x86_64-unknown-linux-gnu` (ubuntu-latest)
    - `aarch64-unknown-linux-gnu` (ubuntu-24.04-arm)
    - `aarch64-apple-darwin` (macos-latest)
    - `x86_64-pc-windows-msvc` (windows-latest)
  - Package per-target archives: `pyspace-<target>.tar.gz` on
    unix-likes, `.zip` on Windows; binary renamed to `pyspace`
    (`.exe` on Windows).
  - Release job (needs all builds): `softprops/action-gh-release` or
    `gh release create` — attach all archives, generate notes.
    Prefer extracting the matching `## [X.Y.Z]` section from
    `CHANGELOG.md` for notes when present.
- Keep the workflow minimal: no caching requirements beyond
  `Swatinem/rust-cache` (standard, already-common), `dtolnay/rust-toolchain`
  or plain `actions/checkout` + stable toolchain.

## Out of scope

- crates.io publishing — stays a manual step (`agents/instructions/releases.md`)
- Homebrew tap, installers, cargo-dist — future work
- Branch-push CI (fmt/clippy/test) — separate concern, not this prompt
- Pre-release channels / nightly builds

## Acceptance criteria

- [x] Workflow triggers exclusively on `v*` tag pushes
- [x] Tag/Cargo.toml version mismatch fails the workflow
- [x] Release contains per-target archives with a working `pyspace` binary
- [x] Workflow YAML is valid (`actionlint` clean if available, else
      `python -c yaml.safe_load`)
