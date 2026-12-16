# Git, commits & versioning

## Commit policy

- **Do NOT commit unless the user explicitly asks.** Leave changes staged or
  unstaged and summarize them.
- When asked to commit: one logical change per commit, imperative mood,
  ≤72-char subject. Match `git log` style once history exists.
- Never commit secrets, `.venv/`, `target/`, lockfiles of unrelated projects,
  or generated artifacts. `.gitignore` already covers Rust/Python noise —
  extend it if a new artifact type appears.
- Never force-push, rewrite history, or amend commits that have been pushed.

## Branching

- Work happens on `main` for now (solo vibecoded project).
- If parallel agent sessions ever run, each gets its own branch
  (`agent/<prompt-number>-<slug>`) merged via PR — do not have two sessions
  commit to `main` simultaneously.

## Agent autonomy: branches & versions

The user has authorized agents to manage the branch/version lifecycle
automatically as part of completing a prompt — this overrides the default
"don't commit" rule **for these operations only**:

### Per-prompt branch flow

For each prompt that produces user-facing changes:

1. **Before starting:** create a branch
   `feat/<prompt-slug>` for features or `fix/<prompt-slug>` for fixes
   (e.g., `feat/venv-create`, `fix/resolver-conflict`).
2. **During work:** commit incrementally with clear messages; bump
   `Cargo.toml` version per the SemVer rules below and add a `CHANGELOG.md`
   entry under `Unreleased` in the same commit as the change.
3. **Definition of done:** all verification commands green → final commit
   marking the prompt `STATUS: done`.
4. **After everything is verified:** if the agent judges the prompt complete
   per its acceptance criteria, it may merge the branch into `main` itself
   (fast-forward or merge commit matching repo style) and then delete the
   feature branch (`git branch -d feat/<slug>`). Never delete `main`, never
   delete a branch with unmerged work (`-d` enforces this — do not use `-D`),
   and never merge if verification is red or the user asked to review first.
5. **At release time** (per `instructions/releases.md`): move changelog
   entries into the versioned section and tag `vX.Y.Z`.

### Version bump rules (agent applies automatically)

- New command/flag/module behind a prompt → `MINOR` bump (or keep `0.x` and
  bump minor per pre-1.0 rules)
- Bug fix → `PATCH`
- Breaking CLI/config/lockfile change → `MAJOR` (pre-1.0: minor + changelog
  note)
- Internal refactors with no user-facing change → no bump needed

### What agents still must NOT do

- Push to remote without explicit user request
- Create GitHub releases or publish to crates.io
- Merge anything other than your own completed prompt branch; never merge
  with failing verification or uncommitted leftovers
- Delete branches other than your own completed feature branches

## Versioning

- **Scheme:** SemVer in `Cargo.toml` (`version = "x.y.z"`), binary name
  `pyspace`.
- **When to bump:**
  - `PATCH` — bug fixes, no user-facing behavior change
  - `MINOR` — new commands/flags, backwards-compatible
  - `MAJOR` — breaking CLI/config/lockfile format changes
- Bump the version **in the same commit** as the feature/fix, not separately.
- Pre-1.0 (`0.x.y`): MINOR bumps may include breaking changes; document them
  in the changelog.

## Changelog

- Maintain `CHANGELOG.md` at repo root (Keep a Changelog format).
- Every user-facing change gets an entry under `Unreleased` → moved into a
  versioned section at release time.
- Categories: `Added`, `Changed`, `Fixed`, `Removed`.

## Releases / tags

- Tag releases as `vX.Y.Z` (annotated: `git tag -a vX.Y.Z -m "..."`).
- Pushing the tag triggers `.github/workflows/release.yml`, which builds
  the 5-platform binary matrix and creates the GitHub release with
  changelog notes — the full procedure lives in `instructions/releases.md`.

## Prompt status & git

- Marking a prompt `STATUS: done` is a file change like any other — include
  it in the commit for that prompt's work.
