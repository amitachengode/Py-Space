# Picking the next prompt

## Order

Prompts are numbered and dependency-ordered. Work in this order:

1. `prompts/init/` — scaffold first; nothing else compiles without it.
2. `prompts/core/` — in numeric order: manifest → interpreter → venv →
   PyPI client → resolver → lock/install.
3. `prompts/features/` — after all core prompts are done, roughly in
   numeric order: cache (08) → add/remove (09) → run (10) → sdist (11) →
   gitignore (12) → release workflow (13) → gitignore patterns (14) →
   python install (15). 16 (workspaces) and 17 (build/publish) are
   specced but unimplemented — confirm with the user before starting
   either.

## Finding the next one

```sh
# list pending prompts in order
grep -rL "STATUS: done" agents/prompts/ | sort
```

Take the first result that has no unmet dependencies (i.e., all prompts it
builds on are done). If two prompts are both unblocked, ask the user which to
do first.

## Skipping / parallel work

- A prompt may be skipped only with user approval; mark it
  `STATUS: skipped — <reason>` rather than deleting it.
- Feature prompts (`08+`) depend on core prompts `02–07`. Do not start them
  early.
