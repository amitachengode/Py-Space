# agents/ — Vibecoding docs

Docs that guide AI-agent sessions building Py-Space.

## Layout

- `rules/core/project.md` — what the project is, stack, layout, principles
- `rules/rust/rust.md` — Rust/tooling conventions
- `rules/workflow/vibecoding.md` — how agent sessions should operate
- `rules/workflow/readme.md` — when and how to keep `README.md` updated
- `instructions/INSTRUCTIONS.md` — **start here each session**: startup
  checklist, hard rules, definition of done
- `instructions/prompt-selection.md` — how to pick the next prompt
- `instructions/verification.md` — commands that must pass before done
- `instructions/testing.md` — test layers, offline rules, mocking, fixtures
- `instructions/git-and-releases.md` — commit policy, SemVer versioning,
  changelog, tagging
- `instructions/releases.md` — full release procedure: checks → bump →
  tag → push → GitHub release → crates.io
- `prompts/init/` — bootstrap tasks (run first, in order)
- `prompts/core/` — core subsystems (manifest → interpreter → venv → PyPI →
  resolver → lock/install; roughly dependency-ordered)
- `prompts/features/` — user-facing commands and later enhancements
  (08 cache → 15 python install; 16 workspaces and 17 build/publish are
  specced but not implemented)

## How to use

Point an agent session at a prompt file, e.g. "implement
`agents/prompts/init/01-scaffold-cli.md`". The agent should read the rules
files first (per `rules/workflow/vibecoding.md`). Completed prompts get
`STATUS: done` at the top.
