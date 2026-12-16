# Vibecoding workflow

How agent sessions should work on this repo.

## Before starting any task

1. Read `agents/rules/core/project.md` for project context.
2. Read `agents/rules/rust/rust.md` for conventions.
3. Read the specific prompt file for the task (in `agents/prompts/`).
4. Check `git status` / `git log` to see current state — do not assume.

## During work

- Work on exactly one prompt/task at a time. Do not scope-creep.
- If the prompt's spec conflicts with reality in the code, stop and surface the
  conflict rather than silently deviating.
- Keep diffs small and idiomatic; match surrounding code style.
- Run `cargo fmt`, `cargo clippy -- -D warnings`, and `cargo test` before
  declaring done.

## After work

- Summarize what was built, what was deferred, and any decisions made.
- If a new convention or gotcha was discovered, append it to the relevant file
  in `agents/rules/`.
- Commit only per `instructions/git-and-releases.md` — the per-prompt
  branch/merge flow there overrides this rule for authorized work; never
  push without an explicit user request.

## Prompt lifecycle

- Prompts in `agents/prompts/` describe a unit of work.
- Once a prompt is fully implemented, mark it done (check the box / add a
  `STATUS: done` line at the top) rather than deleting it — the history is
  useful context for future sessions.
