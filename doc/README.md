[← Root README](../README.md) · [Changelog](../CHANGELOG.md)

# Py-Space documentation

User guides for `pyspace` **0.6.0**. New here? Start with
[Getting started](getting-started.md). Looking for an exact flag or default?
Use the [Command reference](commands.md). For the one-page overview, see the
[root README](../README.md); for contribution rules and feature status, see
[`agents/`](../agents/README.md).

## Guides

| Guide | What it covers | Start here if… |
| --- | --- | --- |
| [Getting started](getting-started.md) | Installing `pyspace`, shell completions, creating a first project, the daily workflow, Python selection, and where files live | You are new to pyspace or want a copy-paste setup |
| [Command reference](commands.md) | Every subcommand, argument, flag, default, environment variable, and exit code | You need the exact behavior of a command or flag |
| [Project files](project-files.md) | `pyproject.toml`, `pyspace.lock`, `.python-version`, `.venv`, `.gitignore`, config, credentials, cache, and completion paths | You want to edit project configuration or commit the right files |
| [How it works](how-it-works.md) | Architecture, interpreter selection, resolution, caching, wheel installs, PEP 517 builds, binaries, self-update, shell completions, and ephemeral environments | You want to understand or debug pyspace internals |
| [Troubleshooting](troubleshooting.md) | Common errors grouped by area, with symptom, likely cause, and fix | Something failed and you need a way forward |

## Common paths

```text
my-project/
├── pyproject.toml       # project metadata + [tool.pyspace] settings
├── pyspace.lock         # resolved pins and distribution files (commit this)
├── .python-version      # interpreter pin (optional but recommended)
├── .gitignore           # user content + managed pyspace block
├── .venv/               # project virtualenv (generated, not committed)
└── dist/                # build and publish output (generated, not committed)
```

Global state lives under XDG-style directories, with `PYSPACE_CACHE_DIR`,
`PYSPACE_PYTHON`, `PYPI_INDEX_URL`, and related environment overrides. See
[Project files](project-files.md#global-config-and-credentials) and the
[environment variable reference](commands.md#environment-variables).

## Document conventions

- Commands are shown for a POSIX shell; on Windows, use `.venv\Scripts\` in
  place of `.venv/bin/` and set environment variables with your shell's
  syntax.
- Code blocks are tagged `sh`, `console`, `toml`, `text`, or `gitignore`.
- Behavior that is accepted for compatibility but currently does nothing
  (for example `pyspace lock --upgrade`) and features that are parsed but
  not yet selectable (for example `[project.optional-dependencies]`) are
  called out explicitly.
- Documentation is verified against the source tree for version `0.6.0`.
  If behavior and documentation disagree, the source is authoritative.
