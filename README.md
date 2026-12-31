# pyspace

A fast, single-binary Rust CLI for managing Python projects, environments, and standalone executables.

> **Personal project:** not a supported product or a drop-in replacement for
> established tools; behavior may change. See [CHANGELOG.md](CHANGELOG.md) for
> release notes.

## Contents

- [Features](#features)
- [Quick Start](#quick-start)
- [Documentation Index](#documentation-index)
- [Versioning & License](#versioning--license)

## Features

- **Zero-boilerplate binary builds:** Package `src/main.py` into `<project>-<version>` via PyInstaller (auto-installed by default).
- **System-aware self-update:** Update from GitHub Releases with SHA-256 verification and OS-safe binary replacement (Linux, macOS, Windows).
- **Layered project defaults:** Use minimal `pyproject.toml` metadata based on standard `[project]` fields.
- **Dependency and environment workflow:** Scaffold projects, manage dependencies and groups, lock and sync environments, and run commands in `.venv` or cached ephemeral environments.
- **Cross-platform shell completions:** Auto-detect or select `bash`, `zsh`, `fish`, `powershell`, or `elvish`, install idempotently, and support `--print`, `--force`, `--dry-run`, and `--uninstall`.

## Quick Start

```bash
# Install (or use a prebuilt release binary)
cargo install --path .

# Create a project
mkdir my-app && cd my-app
pyspace init my-app
pyspace build --binary --dry-run

# Install shell completions for the detected shell
pyspace completions
```

## Documentation Index

See the [documentation index](doc/README.md) for all guides.

| Guide | What's inside |
| :--- | :--- |
| [Getting Started](doc/getting-started.md) | Installation for Linux/macOS/Windows and your first project |
| [Commands Reference](doc/commands.md) | All subcommands, flags, defaults, and exit codes |
| [How It Works](doc/how-it-works.md) | Binary builder orchestration, self-update flow, and caching |
| [Project Files](doc/project-files.md) | Expected layout (`src/main.py`, `pyproject.toml`) and cache paths |
| [Troubleshooting](doc/troubleshooting.md) | Fixes for common build, permission, and update issues |

## Versioning & License

Follows [Semantic Versioning](https://semver.org/) and [Conventional Commits](https://www.conventionalcommits.org/). See [CHANGELOG.md](CHANGELOG.md) for release history.

Licensed under the [MIT License](LICENSE).
