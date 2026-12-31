# Py-Space Features for Agent Completion

Feature status is tracked here. For the user-facing change history, see
[`../CHANGELOG.md`](../CHANGELOG.md); for usage docs see
[`../doc/README.md`](../doc/README.md). Last reviewed: 2026-12-31.

## Implemented features

| Feature | Prompt | Status |
| --- | --- | --- |
| Python project discovery & manifest parsing | Prompt 02 | [x] |
| Python interpreter discovery | Prompt 03 | [x] |
| Virtual environment creation | Prompt 04 | [x] |
| PyPI index client | Prompt 05 | [x] |
| Dependency resolver | Prompt 06 | [x] |
| Lockfile format & sync | Prompt 07 | [x] |
| Global package cache | Prompt 08 | [x] |
| `pyspace add` / `pyspace remove` | Prompt 09 | [x] |
| `pyspace run` | Prompt 10 | [x] |
| sdist build & install support | Prompt 11 | [x] |
| `.gitignore` management for Python artifacts | Prompt 12 | [x] |
| tag-triggered release workflow (`.github/workflows/release.yml`) | Prompt 13 | [x] |
| user-configured `.gitignore` patterns | Prompt 14 | [x] |
| install and switch Python versions | Prompt 15 | [x] |
| build and publish | Prompt 17 | [x] |
| Registry-backed per-package `.gitignore` rules (no bundled defaults) | — (extension) | [x] |
| Phase 1: parallel fetching, ETag metadata cache, content-addressed hardlink/reflink store, offline fast-fail | — (extension) | [x] |
| Phase 2: ephemeral `run --with`, PEP 723 scripts, `tool run` | — (extension) | [x] |
| Phase 3: `lock --check/--offline`, export hashes, PEP 735 groups, `cache dir/prune` | — (extension) | [x] |
| Phase 4: non-blocking gitignore, per-index credentials, README/CLI polish | — (extension) | [x] |
| Security & concurrency audit (wheel scripts, cache scoping/prune safety, atomic writes, source conflicts) | — (audit) | [x] |
| Progress-bar lifecycle fixes and unconditional `init` `.gitignore` scaffolding | — (fix) | [x] |
| Standalone Python executable builds (`pyspace build --binary`, PyInstaller/Nuitka, archives/checksums) and audit hardening | — (extension) | [x] |
| System-aware self-update (`pyspace self update` / `pyspace update`, GitHub Releases, SHA-256 verification, atomic OS-aware replacement, managed-install guard; Linux/Windows flows implemented and macOS added with Homebrew/Cellar detection, quarantine clearing, and Gatekeeper guidance) | — (extension) | [x] |
| Cross-platform shell completion installer (`pyspace completions`: shell auto-detection, standard paths, idempotent Zsh/PowerShell profile updates, `--print`, `--force`, `--dry-run`, `--uninstall`) | — (extension) | [x] |

## Completion summary

- **Total prompts tracked**: 15 (Prompt 16 — workspaces — intentionally skipped per user request)
- **Implemented**: 15 prompts + extensions (registry-backed `.gitignore` rules, standalone binary builds and their audit hardening, system-aware self-update, cross-platform shell completion installs, and phases 1–4)
- **Pending**: 0 prompts

> All tracked features are implemented. If you are asked to extend Py-Space,
> treat the work as a new feature: add a row here, implement it, then move it
> to `[x]` only when all acceptance criteria and the checks in
> `agents/INSTRUCTIONS.md` pass.
