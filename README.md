# Py-Space

A fast Python project and environment manager written in Rust — inspired by
[uv](https://github.com/astral-sh/uv).

> **Personal project:** This is my personal project, built for my own use,
> learning, and experiments. It’s not a supported product or a drop-in
> replacement for established tools — behavior may change based on my needs.

> **Status:** functional v0.2 — all planned commands implemented. Expect
> rough edges; resolution and installs are currently serial. See
> [CHANGELOG.md](CHANGELOG.md) for release notes.

## Features

- `pyproject.toml`-compatible project management (`init`, `show`, `add`, `remove`)
- Python interpreter discovery (`python`), managed standalone installs
  (`python install`/`use`/`uninstall`), and `.venv` creation (`venv`)
- PEP 508 dependency resolution and a TOML lockfile (`lock`)
- Wheel installs into `.venv` — platform-tag aware, skip-if-installed —
  plus PEP 517 sdist builds (`sync`)
- `pyspace run` to execute commands inside the project environment
- Global package cache for wheels, metadata, and build environments (`cache`)
- Managed `.gitignore` block plus per-package ignore rules fetched from a
  remote registry (`pyspace gitignore`), with global config
  (`~/.config/pyspace/config.toml`) and `[tool.pyspace] gitignore` overrides
- Local path and git dependencies (`add ./dir`, `add git+https://...`)
- Dependency maintenance commands: `tree`, `export`, `outdated`, `upgrade`
- Shell integration: `activate`, `shell`, `which`, `completions`
- PEP 517 build (`build`) and legacy-API upload (`publish`) for sdist/wheel
  distribution
- TTY-aware progress bars for downloads and installs

## Roadmap

- Parallel downloads/installs, `uv.lock`-style content hashing
- Editable installs, `pyspace remove` without full re-sync
- Windows support for managed Python installs

## Install

Prebuilt binaries for Linux, macOS, and Windows are attached to each
[tagged release](https://github.com/amitachengode/Py-Space/releases). To build
from source (stable Rust, edition 2024):

```sh
cargo install --path .          # installs the binary into ~/.cargo/bin
# or: cargo build --release     # binary at target/release/pyspace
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
| `pyspace run [cmd]` | Run a command, or `src/main.py` with no args |
| `pyspace show` | Show project manifest info |
| `pyspace python` | List interpreters; `install`/`use`/`uninstall` manage versions |
| `pyspace info <pkg>` | Show package metadata from PyPI |
| `pyspace tree` | Show the locked dependency graph |
| `pyspace export` | Emit a requirements.txt pin list |
| `pyspace outdated` | List packages with newer versions |
| `pyspace upgrade [pkg]` | Re-resolve to newest compatible versions |
| `pyspace activate`/`shell` | Shell integration for `.venv` |
| `pyspace which` | Show resolved interpreter and why |
| `pyspace completions <sh>` | Print shell completion scripts |
| `pyspace cache clean/status` | Manage the global package cache |
| `pyspace build` | Build sdist/wheel into `dist/` via PEP 517 |
| `pyspace publish` | Upload `dist/` artifacts to PyPI/TestPyPI |
| `pyspace gitignore sync/status/apply` | Manage registry-backed per-package `.gitignore` rules |

## Development

Rust codebase (single crate, edition 2024). See [`doc/`](doc/README.md) for
detailed usage guides, and [`agents/`](agents/README.md) for the consolidated
rules, instructions, and feature status used to build this project.

The same checks run in CI on pushes and pull requests:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --offline --locked
```

## License

See [LICENSE](LICENSE).
