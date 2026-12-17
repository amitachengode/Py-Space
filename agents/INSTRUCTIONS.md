# Instructions for Agent Sessions

Read this file first, every session. It tells you how to work in this repo.

## Session startup checklist

1. Read `agents/FEATURES.md` — what features are implemented and which are not.
2. Read `agents/RULE.md` — coding conventions and workflow rules you must follow.
3. Read `agents/RULE.md` — wait, that's the same file — this file covers both conventions and workflow.
4. Run `git status` and review `agents/FEATURES.md` to see repo state and feature completion.
5. Check `agents/FEATURES.md` → review feature status (implemented vs pending).
6. If features are incomplete, review `agents/prompts/` structure was removed and feature list is now in `agents/FEATURES.md` top-level.

## Hard rules

- Implement features exactly as described in `agents/FEATURES.md` unless the user says otherwise.
- Do NOT push unless the user explicitly asks. Local commits, feature branches, version bumps, and cleanup of your own merged branches ARE allowed — summarize them in your final summary.
- Do NOT add dependencies without checking they follow `agents/RULE.md` conventions.
- Do NOT touch files outside the scope declared in the feature without noting it in your final summary.
- If a feature's spec is impossible or contradicts the codebase, STOP and report — do not silently deviate.
- Never write secrets, tokens, or credentials into the repo.
- All testing must be offline — `cargo test` must pass without network calls. See `agents/FEATURES.md` for feature status.

## Definition of done

A feature is done only when ALL acceptance criteria are satisfied and:

- [ ] `cargo fmt` clean
- [ ] `cargo clippy -- -D warnings` clean
- [ ] `cargo test` passes (offline)
- [ ] Feature status updated in `agents/FEATURES.md` checkboxes
- [ ] Summary written: what was built, what was deferred, decisions made

## Communication style

- Be terse. Show commands and diffs, not essays.
- When blocked, state the blocker and the options — don't guess.
- Reference feature numbers from `agents/FEATURES.md` when discussing implementation status.