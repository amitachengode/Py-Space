# Troubleshooting

## `no virtualenv found at .venv — run pyspace venv first`

`sync` and `run` create `.venv` automatically, so this error means venv
creation itself failed — usually no usable interpreter. Check
`pyspace python` output and `.python-version`.

## `command '<x>' not found on PATH or in .venv/bin`

`pyspace run` only sees the venv's `bin/` plus your normal `PATH`. If a
package was just installed, re-run `pyspace sync`. If the command is a
Python module without a console script, use `pyspace run python -m <mod>`.

## `lockfile I/O error ... pyspace.lock: No such file or directory`

`sync` requires a lockfile. Run `pyspace lock` (or `pyspace add`, which
locks for you).

## `package '<name>' not found on index` / resolution conflicts

- Check the name on PyPI (`pyspace info <name>`).
- Version conflicts mean two requirements' specifiers don't overlap —
  loosen one (`>=` instead of `==`) or pin explicitly.
- `PYPI_INDEX_URL` can point at a mirror if PyPI is unreachable.

## sdist build failures

The error includes the backend's stderr tail. Common causes:

- **Missing compiler** — packages with C extensions need `cc`/`gcc` and
  Python headers. Pure-Python packages build fine anywhere.
- **Build backend can't be resolved** — the sdist's `[build-system]
  requires` must exist on the index; offline builds aren't supported.
- **Old `setup.py`-only packages** — handled via the legacy setuptools
  backend, but very old packages may still fail; check the stderr tail.

Retry after `pyspace cache clean` if a cached build env seems corrupt.

## `.gitignore` keeps re-adding entries

That's intended — entries inside the `# >>> pyspace >>>` block are
canonical. To exclude something anyway, put a negation outside the block.

## Nothing works / weird state

```sh
pyspace cache clean     # wipe wheels, metadata, build envs
rm -rf .venv .pyspace   # recreate the environment
pyspace venv && pyspace sync
```

For debugging, `RUST_LOG=debug pyspace sync` prints index requests and
resolver decisions.
