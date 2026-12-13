# Cutting a release

Step-by-step process for tagging and publishing a pyspace release.

## 1. Pre-release checks

```sh
cargo fmt --check
cargo clippy -- -D warnings
cargo test
cargo build --release
```

All must pass. Fix anything red before proceeding — do not release on a red
tree.

## 2. Version bump

- Edit `version` in `Cargo.toml` (SemVer — see `git-and-releases.md`).
- Move `CHANGELOG.md` entries from `Unreleased` into a new
  `## [X.Y.Z] - YYYY-MM-DD` section.
- Commit: `chore(release): vX.Y.Z`

## 3. Tag

```sh
git tag -a vX.Y.Z -m "pyspace vX.Y.Z"
```

Annotated tags only — they store the release metadata and are required for
`cargo install --git` workflows and downstream tooling.

Tag naming: always `v` prefix + SemVer, no suffixes except pre-releases
(`v0.2.0-rc.1`).

## 4. Push

```sh
git push origin main --follow-tags
```

Or push the tag explicitly:

```sh
git push origin vX.Y.Z
```

## 5. GitHub release (when remote exists)

```sh
gh release create vX.Y.Z \
  --title "pyspace vX.Y.Z" \
  --notes-file CHANGELOG.md   # or generate notes: --generate-notes
```

Attach release binaries when CI exists (future): `target/release/pyspace`
for linux x86_64/aarch64, macOS, Windows.

## 6. Post-release

- Verify `cargo install pyspace --version X.Y.Z` works (once published to
  crates.io — requires `cargo publish`, a manual step for now).
- Bump nothing else; start next cycle under `Unreleased` in the changelog.

## crates.io publishing (manual, when ready)

```sh
cargo publish --dry-run   # verify first
cargo publish
```

- Requires `CARGO_REGISTRY_TOKEN` and a crates.io account — user action only.
- Never publish from an agent session without explicit user instruction.

## Hotfix releases

Same process, PATCH bump. If the fix is on `main` already, tag directly;
otherwise branch `hotfix/vX.Y.(Z+1)`, cherry-pick, tag, merge back.
