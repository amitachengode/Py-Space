# Instructions for Agent Sessions

Read this file first, every session. It tells you how to work in this repo.

## Session startup checklist

1. Read `agents/FEATURES.md` — what is implemented and what is still pending.
2. Read `agents/RULE.md` — coding conventions and workflow rules you must follow.
3. Read `README.md` and `doc/README.md` — the user-facing behavior you must not break.
4. Run `git status` — confirm a clean starting tree and note any pre-existing changes.
5. If a feature is pending, pick **one** from `agents/FEATURES.md`; if none are
   pending, ask the user what to work on. Do not invent work. The developer
   may instead state what has already been done or which features to
   implement — treat that as the task scope.
6. The old `agents/prompts/`, `agents/instructions/`, and `agents/rules/`
   directories no longer exist. All agent guidance lives in the three
   top-level files: `FEATURES.md`, `INSTRUCTIONS.md`, and `RULE.md`.

## Hard rules

- Implement features exactly as described in `agents/FEATURES.md` unless the user says otherwise.
- Pushing and tagging ARE allowed automatically after work is verified and committed — do not wait for an explicit push request — unless the developer explicitly instructs not to push or tag. Follow the release checklist in `agents/RULE.md` before tagging. Local commits, feature branches, version bumps, and cleanup of your own merged branches ARE allowed — summarize them in your final summary.
- Do NOT add dependencies without checking they follow `agents/RULE.md` conventions.
- Do NOT touch files outside the scope declared in the feature without noting it in your final summary.
- If a feature's spec is impossible or contradicts the codebase, STOP and report — do not silently deviate.
- Never write secrets, tokens, or credentials into the repo.
- All testing must be offline — `cargo test` must pass without network calls.
- Any user-facing change must update `README.md`, the relevant `doc/*.md`
  guide, and the `## [Unreleased]` section of `CHANGELOG.md` in the **same
  commit** as the code (see `agents/RULE.md` → Documentation Maintenance).

## Feature and flag verification checklist

For any CLI feature, command, or flag change:

- [ ] Inspect changed `clap` commands/subcommands/flags in `src/cli.rs` and compare with `agents/FEATURES.md`; do not test or document unimplemented flags.
- [ ] Add or update coverage in `.github/workflows/feature-tests.yml` / `.github/scripts/feature_cli_tests.py` for defaults, explicit overrides, negative/disable flags, `--dry-run`/`--check` non-mutation, and expected failure paths.
- [ ] Run `cargo test --offline --locked` plus local smoke/flag commands against the compiled `pyspace` binary in an isolated temp dir outside the repo.
- [ ] Confirm exit codes, absence of panics, and expected file/side effects; verify `--dry-run`/`--check` leave files and binaries unchanged.
- [ ] Update `agents/FEATURES.md` when verification status changes, and ensure `feature-tests.yml` passes before completion or release.

## Definition of done

A feature is done only when ALL acceptance criteria are satisfied and:

- [ ] `cargo fmt --check` clean
- [ ] `cargo clippy --all-targets --locked -- -D warnings` clean
- [ ] `cargo test --offline --locked` passes
- [ ] `.github/workflows/feature-tests.yml` passes for CLI feature/flag changes
- [ ] Feature status updated in `agents/FEATURES.md` checkboxes
- [ ] `README.md`, `doc/*.md`, and `CHANGELOG.md [Unreleased]` updated if behavior changed
- [ ] Summary written: what was built, what was deferred, decisions made

## Communication style

- Be terse. Show commands and diffs, not essays.
- When blocked, state the blocker and the options — don't guess.
- Reference feature numbers from `agents/FEATURES.md` when discussing implementation status.
