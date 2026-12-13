# Instructions for agent sessions

Read this file first, every session. It tells you how to work in this repo.

## Session startup checklist

1. Read `agents/rules/core/project.md` — what Py-Space is and why.
2. Read `agents/rules/rust/rust.md` — coding conventions you must follow.
3. Read `agents/rules/workflow/vibecoding.md` — how sessions operate.
4. Run `git status` and `git log --oneline -5` to see repo state.
5. Check `agents/INSTRUCTIONS.md` → pick the next pending prompt (see
   `instructions/prompt-selection.md`).
6. Confirm with the user which prompt to work on if more than one is
   unblocked — do not assume.

## Hard rules

- Implement exactly one prompt per session unless the user says otherwise.
- Do NOT push unless the user explicitly asks. Local commits, feature
  branches, version bumps, and cleanup of your own merged branches ARE
  allowed per `instructions/git-and-releases.md` — see "Agent autonomy".
- Do NOT add dependencies without checking the crate exists, is mature
  (published >7 days), and follows `rules/rust/rust.md`.
- Do NOT touch files outside the scope declared in the prompt without noting
  it in your final summary.
- If a prompt's spec is impossible or contradicts the codebase, STOP and
  report — do not silently deviate.
- Never write secrets, tokens, or credentials into the repo.
- Network calls in tests are forbidden unless `#[ignore]`d; `cargo test` must
  pass offline — full policy in `instructions/testing.md`.

## Definition of done

A prompt is done only when ALL acceptance criteria checkboxes are satisfied
and:

- [ ] `cargo fmt` clean
- [ ] `cargo clippy -- -D warnings` clean
- [ ] `cargo test` passes
- [ ] `STATUS: done` set at the top of the prompt file
- [ ] Summary written: what was built, what was deferred, decisions made

## Communication style

- Be terse. Show commands and diffs, not essays.
- When blocked, state the blocker and the options — don't guess.
