# STATUS: spec only — not implemented

# Prompt 16 — workspaces

## Goal

Support multi-project repositories: a root manifest declares member
projects, and pyspace can lock/sync them together with shared
interpreter and cache settings.

## Scope

- `[tool.pyspace.workspace]` in the root `pyproject.toml`:
  - `members = ["packages/*", "tools/foo"]` — glob patterns relative to
    the root, each member must have its own `[project]` table.
- `pyspace workspace list` — show members and their names/versions.
- `pyspace lock --workspace` / `pyspace sync --workspace` — resolve all
  members' requirements into one shared `pyspace.lock` (package entries
  gain an optional `member` field so each venv-less lock stays
  unambiguous), or alternatively per-member lockfiles — decide during
  implementation; shared lockfile preferred for cross-member path deps.
- Cross-member dependencies via the existing path-dep machinery:
  `pyspace add ../other-member` inside a member writes a root-relative
  `file:` reference that resolves correctly from the workspace root.
- `pyspace init --workspace` — scaffold a root manifest with a members
  glob.

## Open questions

- One shared `.venv` at the root vs per-member venvs (uv workspaces use
  a single env; per-member is simpler given current per-project venv
  code).
- Whether `[tool.pyspace]` config (index-url, cache-dir, python) lives
  only at the root or can be overridden per member.

## Out of scope

- Publishing members, workspace-level version bumping
- Non-Python members, remote/workspace registries
