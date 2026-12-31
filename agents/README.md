# agents/ — Agent guidance

This directory holds the consolidated guidance for AI-agent sessions building
Py-Space. It intentionally contains no subdirectories: everything an agent
needs is here at the top level.

## Start here

1. [`INSTRUCTIONS.md`](INSTRUCTIONS.md) — read first, every session: startup
   checklist, hard rules, definition of done.
2. [`FEATURES.md`](FEATURES.md) — implemented features and completion status
   (checkboxes). Feature status is tracked here, not in per-prompt files.
3. [`RULE.md`](RULE.md) — project overview, repo layout, Rust conventions,
   feature/flag verification rules, workflow and documentation rules.

This README is just an index; the three files above are the source of truth.
CLI feature/flag changes require release-binary verification in
`.github/workflows/feature-tests.yml`; see `RULE.md` → Feature & Flag
Verification Rules.
If they disagree with this file, the three files win.

## Back to root README

[← Return to the Py-Space root README](../README.md)

## Historical note

The former `rules/`, `instructions/`, and `prompts/` subdirectories were
consolidated into these files. Completed prompts are recorded as rows in
`FEATURES.md`; prompt 16 (workspaces) was intentionally not implemented and
is excluded from the feature list. For the user-facing change history, see
[`../CHANGELOG.md`](../CHANGELOG.md); for usage docs, see
[`../doc/README.md`](../doc/README.md).
