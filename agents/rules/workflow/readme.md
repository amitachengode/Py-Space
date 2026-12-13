# README maintenance

The root `README.md` is the project's public face. Keep it accurate — a stale
README is worse than none.

## When to update

Update `README.md` in the **same commit** as any change that affects it:

- New CLI command or flag → add to the command list/usage section
- Install/usage instructions change → update those sections
- Project status changes ("early development", feature landed) → update
  status/features sections
- Version/support policy changes

## Rules

- **Truth over polish.** Only document what works today. Put planned features
  under a clearly-labeled "Roadmap"/"Planned" section, never in usage docs.
- Keep it short — install, quickstart (`pyspace init && pyspace add ... &&
  pyspace run`), command list, dev notes for contributors.
- Mirror the CLI's actual `--help` output; don't invent flags.
- No emojis, no badges that don't exist yet, no marketing fluff.
- If a prompt's acceptance criteria include user-facing behavior, add a
  "README updated" checkbox-style note in the summary.

## Dev docs vs user docs

- `README.md` (root) — users: install, usage, examples.
- `agents/` — contributors/agents: how the project is built. Do not duplicate
  agent internals into the README.
- Complex design decisions may get a doc under `docs/` if they outgrow a
  comment — create `docs/` only when needed.
