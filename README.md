# Py-Space

A fast Python project and environment manager written in Rust — inspired by
[uv](https://github.com/astral-sh/uv).

> **Status:** early development. Core commands are being built; expect rough
> edges.

## Features (planned)

- `pyproject.toml`-compatible project management
- Fast dependency resolution and parallel installs
- Virtual environment creation (`pyspace venv`)
- Lockfile-based reproducible installs (`pyspace lock` / `pyspace sync`)
- `pyspace run` to execute commands inside the project environment
- Global package cache for fast repeat installs

## Install

```sh
cargo install --path .   # from source, once released
```

## Quickstart

```sh
pyspace init              # create pyproject.toml
pyspace venv              # create .venv
pyspace add requests      # add a dependency
pyspace run python -c "import requests; print(requests.__version__)"
```

## Commands

| Command | Description |
| --- | --- |
| `pyspace init` | Scaffold a new Python project |
| `pyspace venv` | Create the project virtualenv |
| `pyspace add <pkg>` | Add a dependency and sync |
| `pyspace remove <pkg>` | Remove a dependency |
| `pyspace lock` | Resolve and write the lockfile |
| `pyspace sync` | Install locked dependencies into `.venv` |
| `pyspace run <cmd>` | Run a command inside the environment |
| `pyspace show` | Show project manifest info |
| `pyspace python` | List discovered Python interpreters |
| `pyspace info <pkg>` | Show package metadata from PyPI |
| `pyspace cache clean/status` | Manage the global package cache |

## Development

Rust codebase. See `agents/` for the vibecoding rules, instructions, and
prompt specs used to build this project.

```sh
cargo fmt
cargo clippy -- -D warnings
cargo test
```

## License

See [LICENSE](LICENSE).
