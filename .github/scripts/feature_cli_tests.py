#!/usr/bin/env python3
"""Cross-platform, stdlib-only end-to-end CLI feature matrix for pyspace.

The harness runs the compiled `pyspace` binary in isolated temporary
workspaces with controlled environment variables and loopback-only HTTP
fixtures. It never talks to the public internet and never modifies the
repository working tree.

Unavoidable offline/platform gaps are listed at the end of the run:
  * Live public network operations (public package index, PyPI/TestPyPI uploads,
    GitHub release downloads) are replaced by loopback-only mock servers.
  * `pyspace python install <spec>` downloads from a hard-coded GitHub API URL,
    so only its validation/error paths are covered here.
  * Real bundler installation via pip/uv is not exercised; plan/validation paths
    and fake bundler execution are covered.
  * Windows lacks a stdlib-only PE executable shim, so binary build execution and
    self-update binary replacement are skipped there (their dry-run/check and
    refusal paths are still covered).
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import http.server
import io
import json
import os
import platform
import shutil
import stat
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import traceback
import urllib.parse
import zipfile
from pathlib import Path


# ---------------------------------------------------------------------------
# Assertions / result plumbing
# ---------------------------------------------------------------------------


class Failure(Exception):
    pass


def check(condition: bool, message: str) -> None:
    if not condition:
        raise Failure(message)


def contains(text: str, needle: str, label: str = "output") -> None:
    if needle not in text:
        raise Failure(f"{label} did not contain {needle!r}:\n---\n{text}\n---")


def not_contains(text: str, needle: str, label: str = "output") -> None:
    if needle in text:
        raise Failure(f"{label} unexpectedly contained {needle!r}:\n---\n{text}\n---")


def startswith(text: str, prefix: str, label: str = "output") -> None:
    if not text.startswith(prefix):
        raise Failure(f"{label} did not start with {prefix!r}:\n---\n{text}\n---")


def write(path: Path, content: str | bytes) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    if isinstance(content, bytes):
        path.write_bytes(content)
    else:
        path.write_text(content, encoding="utf-8", newline="\n")


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def snapshot(root: Path, exclude: set[str] | None = None) -> dict[str, tuple]:
    """A deterministic tree snapshot (types, sizes, content hashes)."""
    exclude = exclude or set()
    out: dict[str, tuple] = {}
    if not root.exists():
        return out
    for dirpath, dirnames, filenames in os.walk(root):
        rel_dir = os.path.relpath(dirpath, root)
        if rel_dir == ".":
            rel_dir = ""
        dirnames[:] = sorted(
            d
            for d in dirnames
            if not any(
                os.path.normpath(os.path.join(rel_dir, d)) == os.path.normpath(x)
                or os.path.normpath(os.path.join(rel_dir, d)).startswith(
                    os.path.normpath(x) + os.sep
                )
                for x in exclude
            )
        )
        filenames[:] = sorted(
            f
            for f in filenames
            if not any(
                os.path.normpath(os.path.join(rel_dir, f)) == os.path.normpath(x)
                or os.path.normpath(os.path.join(rel_dir, f)).startswith(
                    os.path.normpath(x) + os.sep
                )
                for x in exclude
            )
        )
        for d in dirnames:
            p = os.path.join(rel_dir, d)
            out[p.replace(os.sep, "/") + "/"] = ("dir",)
        for f in filenames:
            p = os.path.join(dirpath, f)
            rel = os.path.join(rel_dir, f).replace(os.sep, "/")
            if os.path.islink(p):
                out[rel] = ("link", os.readlink(p))
            else:
                try:
                    data = Path(p).read_bytes()
                    out[rel] = ("file", len(data), sha256_bytes(data))
                except OSError as exc:  # pragma: no cover - diagnostic only
                    out[rel] = ("error", str(exc))
    return out


def assert_unchanged(before: dict, after: dict, label: str) -> None:
    if before != after:
        before_keys = set(before)
        after_keys = set(after)
        added = sorted(after_keys - before_keys)
        removed = sorted(before_keys - after_keys)
        changed = sorted(k for k in before_keys & after_keys if before[k] != after[k])
        raise Failure(
            f"{label} mutated files unexpectedly: added={added} removed={removed} changed={changed}"
        )


# ---------------------------------------------------------------------------
# Local loopback HTTP fixtures
# ---------------------------------------------------------------------------


class MockServer:
    """Tiny threaded HTTP server with dynamic route callables."""

    def __init__(self) -> None:
        self.routes: dict[str, object] = {}
        self.requests: list[dict] = []
        self.lock = threading.Lock()
        self.packages: dict[str, dict[str, list[tuple[str, bytes, str | None]]]] = {}
        self.files: dict[str, bytes] = {}
        self.upload_status = 200
        self.upload_body = "OK\n"
        self.lookup = None
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def log_message(self, fmt, *args):  # noqa: N802
                return

            def _read_body(self) -> bytes:
                te = (self.headers.get("Transfer-Encoding") or "").lower()
                if "chunked" in te:
                    chunks = []
                    while True:
                        line = self.rfile.readline().strip()
                        if not line:
                            break
                        size = int(line.split(b";", 1)[0], 16)
                        if size == 0:
                            self.rfile.readline()
                            break
                        chunks.append(self.rfile.read(size))
                        self.rfile.read(2)
                    return b"".join(chunks)
                length = int(self.headers.get("Content-Length") or "0")
                return self.rfile.read(length) if length else b""

            def _handle(self, method: str) -> None:
                parsed = urllib.parse.urlsplit(self.path)
                path = urllib.parse.unquote(parsed.path)
                body = self._read_body() if method in ("POST", "PUT", "PATCH") else b""
                with outer.lock:
                    outer.requests.append(
                        {
                            "method": method,
                            "path": path,
                            "query": parsed.query,
                            "headers": {k.lower(): v for k, v in self.headers.items()},
                            "body": body,
                        }
                    )
                route = outer.routes.get(path)
                if route is None and outer.lookup is not None:
                    route = outer.lookup(path)
                if route is None and path != "/" and path.endswith("/"):
                    route = outer.routes.get(path.rstrip("/"))
                if route is None:
                    route = outer.routes.get(path + "/")
                if route is None:
                    status, headers, payload = 404, {"Content-Type": "text/plain"}, b"not found"
                elif callable(route):
                    result = route(self, method, path, body)
                    if result is None:
                        return
                    status, headers, payload = result
                else:
                    status, headers, payload = route  # type: ignore[misc]
                if isinstance(payload, str):
                    payload = payload.encode("utf-8")
                self.send_response(status)
                headers = dict(headers or {})
                headers.setdefault("Content-Type", "application/octet-stream")
                headers.setdefault("Content-Length", str(len(payload)))
                headers.setdefault("Connection", "close")
                for k, v in headers.items():
                    self.send_header(k, v)
                self.end_headers()
                if method != "HEAD":
                    self.wfile.write(payload)

            def do_GET(self):  # noqa: N802
                self._handle("GET")

            def do_HEAD(self):  # noqa: N802
                self._handle("HEAD")

            def do_POST(self):  # noqa: N802
                self._handle("POST")

        self.httpd = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.port = self.httpd.server_address[1]
        self.base = f"http://127.0.0.1:{self.port}"
        self.thread = threading.Thread(target=self.httpd.serve_forever, daemon=True)
        self.thread.start()

    def url(self, path: str = "") -> str:
        return self.base + (path if path.startswith("/") else "/" + path)

    def request_paths(self) -> list[str]:
        with self.lock:
            return [r["path"] for r in self.requests]

    def clear_requests(self) -> None:
        with self.lock:
            self.requests.clear()

    def stop(self) -> None:
        self.httpd.shutdown()
        self.httpd.server_close()
        self.thread.join(timeout=5)


# ---------------------------------------------------------------------------
# Artifact and project fixtures
# ---------------------------------------------------------------------------


def make_wheel(
    name: str,
    version: str,
    console_script: str | None = None,
    requires_python: str | None = None,
) -> bytes:
    mod = name.replace("-", "_")
    dist = f"{mod}-{version}.dist-info"
    metadata = f"Metadata-Version: 2.1\nName: {name}\nVersion: {version}\nSummary: fixture\n"
    if requires_python:
        metadata += f"Requires-Python: {requires_python}\n"
    metadata += "\nFixture package.\n"
    entry_points = ""
    if console_script:
        entry_points = f"[console_scripts]\n{console_script} = {mod}:main\n"
    init = (
        "import sys\n"
        "VALUE = 1\n"
        "def main():\n"
        f"    print('{mod}-tool:' + '|'.join(sys.argv[1:]))\n"
    )
    wheel = f"Wheel-Version: 1.0\nGenerator: fixture\nRoot-Is-Purelib: true\nTag: py3-none-any\n"
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as zf:
        zf.writestr(f"{mod}/__init__.py", init)
        zf.writestr(f"{dist}/METADATA", metadata)
        zf.writestr(f"{dist}/WHEEL", wheel)
        if entry_points:
            zf.writestr(f"{dist}/entry_points.txt", entry_points)
        zf.writestr(f"{dist}/RECORD", "")
    return buf.getvalue()


def add_wheel_package(
    server: MockServer,
    name: str,
    version: str,
    console_script: str | None = None,
    requires_python: str | None = ">=3.9",
) -> tuple[str, bytes]:
    norm = name.lower().replace("_", "-").replace(".", "-")
    wheel = make_wheel(name, version, console_script, requires_python)
    filename = f"{name.replace('-', '_')}-{version}-py3-none-any.whl"
    server.packages.setdefault(norm, {}).setdefault(version, []).append(
        (filename, wheel, requires_python)
    )
    server.files[filename] = wheel
    return filename, wheel


def wire_simple_index(server: MockServer) -> None:
    def simple_page(handler, method, path, body):
        norm = path.rstrip("/").split("/")[-1]
        versions = server.packages.get(norm)
        if not versions:
            return 404, {"Content-Type": "text/plain"}, b"not found"
        lines = ["<!doctype html><html><body>"]
        for ver, entries in versions.items():
            for filename, data, req_py in entries:
                digest = sha256_bytes(data)
                attrs = f' href="/files/{filename}#sha256={digest}"'
                if req_py:
                    attrs += f' data-requires-python="{req_py.replace(">", "&gt;")}"'
                lines.append(f"<a{attrs}>{filename}</a>")
        lines.append("</body></html>")
        return 200, {"Content-Type": "text/html"}, "\n".join(lines)

    def file_route(handler, method, path, body):
        name = path.rsplit("/", 1)[-1]
        data = server.files.get(name)
        if data is None:
            return 404, {"Content-Type": "text/plain"}, b"not found"
        return 200, {"Content-Type": "application/octet-stream"}, data

    # Dynamic fallback for simple-index pages and file downloads.
    def lookup(path):
        if path.startswith("/files/"):
            return file_route
        if path.startswith("/simple/"):
            norm = path.rstrip("/").split("/")[-1]
            if norm in server.packages:
                return simple_page
        return server.routes.get(path)

    server.lookup = lookup


# ---------------------------------------------------------------------------
# Harness
# ---------------------------------------------------------------------------


class Harness:
    def __init__(self, binary: Path) -> None:
        self.binary = binary.resolve()
        self.root = Path(tempfile.mkdtemp(prefix="pyspace-feature-cli-")).resolve()
        self.home = self.root / "home"
        self.home.mkdir(parents=True)
        self.tmp = self.root / "tmp"
        self.tmp.mkdir(parents=True)
        self.cache = self.root / "cache"
        self.xdg_cache = self.root / "xdg-cache"
        self.xdg_config = self.root / "xdg-config"
        self.xdg_data = self.root / "xdg-data"
        self.passed: list[str] = []
        self.skipped: list[str] = []
        self.servers: list[MockServer] = []
        self.base_env = self._make_base_env()
        self.python = sys.executable
        self.python_version = f"{sys.version_info.major}.{sys.version_info.minor}"
        self.is_windows = os.name == "nt"

    def _make_base_env(self) -> dict[str, str]:
        env: dict[str, str] = {}
        keep_exact = {
            "PATH",
            "PATHEXT",
            "SYSTEMROOT",
            "SystemRoot",
            "COMSPEC",
            "ComSpec",
            "WINDIR",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "ProgramData",
            "TEMP",
            "TMP",
            "USERNAME",
            "USER",
            "LANG",
        }
        for key, value in os.environ.items():
            if key in keep_exact:
                env[key] = value
        env["HOME"] = str(self.home)
        env["USERPROFILE"] = str(self.home)
        env["TMPDIR"] = str(self.tmp)
        env["TEMP"] = str(self.tmp)
        env["TMP"] = str(self.tmp)
        env["XDG_CACHE_HOME"] = str(self.xdg_cache)
        env["XDG_CONFIG_HOME"] = str(self.xdg_config)
        env["XDG_DATA_HOME"] = str(self.xdg_data)
        env["PYSPACE_CACHE_DIR"] = str(self.cache)
        # Default offline so accidental network access cannot happen.
        env["PYSPACE_OFFLINE"] = "1"
        env["PYTHONUTF8"] = "1"
        env["PYTHONIOENCODING"] = "utf-8"
        env["NO_PROXY"] = "127.0.0.1,localhost,::1"
        env["no_proxy"] = "127.0.0.1,localhost,::1"
        for key in (
            "PYPI_INDEX_URL",
            "PYPI_TOKEN",
            "PYPI_USERNAME",
            "PYPI_PASSWORD",
            "GITHUB_TOKEN",
            "GH_TOKEN",
            "PYSPACE_PYTHON",
            "PYSPACE_NO_GITIGNORE",
            "PYSPACE_REGISTRY_URL",
            "PYSPACE_REGISTRY_TTL_SECS",
            "PYSPACE_UPDATE_API_URL",
            "PYSPACE_UPDATE_TTL_SECS",
            "PYSPACE_CACHE_PRUNE_AGE_SECS",
            "PYSPACE_HTTP_CONCURRENCY",
            "PYSPACE_HTTP_TIMEOUT_SECS",
            "PYSPACE_HTTP_RETRIES",
            "PYSPACE_HTTP_RETRY_BASE_MS",
            "CC",
            "SHELL",
            "VIRTUAL_ENV",
            "PYTHONPATH",
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "ALL_PROXY",
            "http_proxy",
            "https_proxy",
            "all_proxy",
        ):
            env.pop(key, None)
        env["PYSPACE_PYTHON"] = sys.executable
        return env

    def env(self, **overrides) -> dict[str, str]:
        env = dict(self.base_env)
        for key, value in overrides.items():
            if value is None:
                env.pop(key, None)
            elif isinstance(value, (list, tuple)):
                env[key] = os.pathsep.join(str(v) for v in value)
            else:
                env[key] = str(value)
        return env

    def workdir(self, name: str) -> Path:
        path = self.root / name
        if path.exists():
            shutil.rmtree(path)
        path.mkdir(parents=True)
        return path

    def run(
        self,
        args: list[str] | tuple[str, ...],
        *,
        cwd: Path | None = None,
        env: dict[str, str] | None = None,
        expect=0,
        timeout: float = 120.0,
        input_text: str | None = None,
        check_panic: bool = True,
    ) -> subprocess.CompletedProcess:
        cmd = [str(self.binary)] + [str(a) for a in args]
        try:
            proc = subprocess.run(
                cmd,
                cwd=str(cwd or self.root),
                env=env if env is not None else self.base_env,
                input=input_text,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
                errors="replace",
                timeout=timeout,
            )
        except subprocess.TimeoutExpired as exc:
            raise Failure(f"command timed out after {timeout}s: {cmd!r}") from exc
        combined = proc.stdout + proc.stderr
        if check_panic and (
            "thread 'main' panicked" in combined
            or "panicked at" in combined
            or "RUST_BACKTRACE" in combined
        ):
            raise Failure(f"Rust panic detected for {cmd!r}:\n{combined}")
        if expect is not None:
            if expect == "nonzero":
                if proc.returncode == 0:
                    raise Failure(
                        f"expected nonzero exit for {cmd!r}, got 0:\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
                    )
            elif expect == "zero":
                if proc.returncode != 0:
                    raise Failure(
                        f"expected exit 0 for {cmd!r}, got {proc.returncode}:\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
                    )
            elif isinstance(expect, int):
                if proc.returncode != expect:
                    raise Failure(
                        f"expected exit {expect} for {cmd!r}, got {proc.returncode}:\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
                    )
            else:
                if proc.returncode not in list(expect):
                    raise Failure(
                        f"expected exit in {expect} for {cmd!r}, got {proc.returncode}:\nstdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
                    )
        return proc

    def server(self) -> MockServer:
        srv = MockServer()
        self.servers.append(srv)
        return srv

    def skip(self, name: str, reason: str) -> None:
        self.skipped.append(f"{name}: {reason}")

    def test(self, name: str, fn) -> None:
        print(f"[ RUN  ] {name}", flush=True)
        fn()
        self.passed.append(name)
        print(f"[  OK  ] {name}", flush=True)

    def cleanup(self) -> None:
        for srv in self.servers:
            try:
                srv.stop()
            except Exception:
                pass
        shutil.rmtree(self.root, ignore_errors=True)


# ---------------------------------------------------------------------------
# Test groups
# ---------------------------------------------------------------------------


def test_help_version_completions(h: Harness) -> None:
    out = h.run(["--version"]).stdout
    contains(out, "pyspace ")
    out = h.run(["--help"]).stdout
    for cmd in (
        "init",
        "add",
        "remove",
        "sync",
        "run",
        "tool",
        "venv",
        "lock",
        "show",
        "tree",
        "export",
        "outdated",
        "upgrade",
        "activate",
        "shell",
        "which",
        "completions",
        "python",
        "info",
        "cache",
        "build",
        "publish",
        "gitignore",
        "self",
        "update",
    ):
        contains(out, cmd, "--help")
    for cmd in (
        "init",
        "add",
        "remove",
        "sync",
        "run",
        "tool",
        "venv",
        "lock",
        "show",
        "tree",
        "export",
        "outdated",
        "upgrade",
        "activate",
        "shell",
        "which",
        "completions",
        "python",
        "info",
        "cache",
        "build",
        "publish",
        "gitignore",
        "self",
        "update",
    ):
        via_help = h.run(["help", cmd]).stdout
        via_flag = h.run([cmd, "--help"]).stdout
        check(via_help == via_flag, f"`help {cmd}` differs from `{cmd} --help`")
        contains(via_flag, f"Usage: pyspace {cmd}", f"{cmd} help")
    # Subcommand help and flag/alias surface.
    for args in (
        ["cache", "--help"],
        ["cache", "clean", "--help"],
        ["cache", "status", "--help"],
        ["cache", "dir", "--help"],
        ["cache", "prune", "--help"],
        ["python", "--help"],
        ["python", "install", "--help"],
        ["python", "use", "--help"],
        ["python", "uninstall", "--help"],
        ["gitignore", "--help"],
        ["gitignore", "sync", "--help"],
        ["gitignore", "status", "--help"],
        ["gitignore", "apply", "--help"],
        ["self", "--help"],
        ["self", "update", "--help"],
        ["tool", "--help"],
        ["tool", "run", "--help"],
        ["build", "--help"],
        ["publish", "--help"],
        ["export", "--help"],
        ["sync", "--help"],
        ["completions", "--help"],
    ):
        out = h.run(args).stdout
        contains(out, "Usage:", f"{args} help")
    for flag in (
        "--sdist",
        "--wheel",
        "--out-dir",
        "--python",
        "--binary",
        "--entry",
        "--backend",
        "--auto-install",
        "--no-auto-install",
        "--mode",
        "--output",
        "--archive",
        "--checksum",
        "--clean",
        "--dry-run",
    ):
        contains(h.run(["build", "--help"]).stdout, flag, "build --help")
    for flag in ("--check", "--channel", "--target", "--force", "--offline", "--dry-run"):
        contains(h.run(["self", "update", "--help"]).stdout, flag, "self update --help")
    for flag in ("--print", "--force", "--dry-run", "--uninstall"):
        contains(h.run(["completions", "--help"]).stdout, flag, "completions --help")
    # Invalid invocations.
    h.run(["definitely-not-a-command"], expect="nonzero")
    h.run(["--definitely-not-a-flag"], expect="nonzero")
    h.run(["completions", "not-a-shell"], expect="nonzero")
    h.run(["completions", "bash", "--print", "--uninstall"], expect="nonzero")


def test_completions(h: Harness) -> None:
    comp_root = h.workdir("completions")
    comp_root.mkdir(parents=True, exist_ok=True)

    def make_env(name: str):
        base = comp_root / name
        home = base / "home"
        config = base / "config"
        data = base / "data"
        home.mkdir(parents=True, exist_ok=True)
        env = h.env(
            HOME=home,
            USERPROFILE=home,
            XDG_CONFIG_HOME=config,
            XDG_DATA_HOME=data,
            SHELL=None,
            FISH_VERSION=None,
            ZSH_VERSION=None,
            BASH_VERSION=None,
            ELVISH_VERSION=None,
            PSModulePath=None,
            POWERSHELL_DISTRIBUTION_CHANNEL=None,
            PROFILE=None,
            ZDOTDIR=None,
        )
        return env, home, config, data, base

    def expected_paths(shell: str, home: Path, config: Path, data: Path):
        if shell == "bash":
            target = data / "bash-completion" / "completions" / "pyspace"
            return target, None
        if shell == "fish":
            return config / "fish" / "completions" / "pyspace.fish", None
        if shell == "elvish":
            return config / "elvish" / "lib" / "pyspace.elv", None
        if shell == "zsh":
            return home / ".zfunc" / "_pyspace", home / ".zshrc"
        ps_dir = home / "Documents" / "PowerShell" if h.is_windows else config / "powershell"
        return ps_dir / "pyspace.ps1", ps_dir / "Microsoft.PowerShell_profile.ps1"

    for shell in ("bash", "zsh", "fish", "powershell", "elvish"):
        env, home, config, data, base = make_env(shell)
        target, profile = expected_paths(shell, home, config, data)
        if profile is not None:
            write(profile, "# user content\n")

        before = snapshot(base)
        out = h.run(["completions", shell, "--print"], env=env)
        check(len(out.stdout) > 20, f"empty --print completion output for {shell}")
        startswith(out.stdout, "# generated by pyspace\n", f"completions {shell} --print")
        contains(out.stdout, "pyspace", f"completions {shell} --print")
        assert_unchanged(before, snapshot(base), f"completions {shell} --print")

        out = h.run(["completions", shell, "--dry-run"], env=env)
        contains(out.stdout, f"shell: {shell}", f"completions {shell} --dry-run")
        contains(out.stdout, f"path: {target}", f"completions {shell} --dry-run")
        contains(out.stdout, "action: install", f"completions {shell} --dry-run")
        assert_unchanged(before, snapshot(base), f"completions {shell} --dry-run")

        out = h.run(["completions", shell], env=env)
        contains(out.stdout, f"Installed completions for {shell} at {target}", f"completions {shell}")
        check(target.is_file(), f"completions {shell} did not create {target}")
        content = target.read_text(encoding="utf-8")
        startswith(content, "# generated by pyspace\n", f"completions {shell} file")
        if profile is not None:
            profile_text = profile.read_text(encoding="utf-8")
            contains(profile_text, "# user content", f"{shell} profile")
            check(
                profile_text.count("# pyspace completions") == 1,
                f"{shell} profile duplicated managed marker",
            )

        # Second install skips without modifying the completion file.
        out = h.run(["completions", shell], env=env)
        skip_msg = (
            f"Completions for {shell} are already installed at {target} "
            "(use --force to overwrite)."
        )
        contains(out.stdout, skip_msg, f"completions {shell} idempotent skip")
        check(target.read_text(encoding="utf-8") == content, f"{shell} skip rewrote file")

        # --force overwrites a stale file and leaves profile entries idempotent.
        write(target, "stale completion\n")
        out = h.run(["completions", shell, "--force"], env=env)
        contains(out.stdout, f"Installed completions for {shell} at {target}", f"completions {shell} --force")
        startswith(
            target.read_text(encoding="utf-8"),
            "# generated by pyspace\n",
            f"completions {shell} --force",
        )
        if profile is not None:
            profile_text = profile.read_text(encoding="utf-8")
            check(
                profile_text.count("# pyspace completions") == 1,
                f"{shell} --force duplicated managed marker",
            )

        out = h.run(["completions", shell, "--dry-run", "--force"], env=env)
        contains(out.stdout, "action: overwrite", f"completions {shell} dry-run overwrite")
        out = h.run(["completions", shell, "--dry-run", "--uninstall"], env=env)
        contains(out.stdout, "action: uninstall", f"completions {shell} dry-run uninstall")
        check(target.is_file(), f"{shell} dry-run uninstall removed file")

        out = h.run(["completions", shell, "--uninstall"], env=env)
        contains(out.stdout, f"Uninstalled completions for {shell} from {target}", f"completions {shell} uninstall")
        check(not target.exists(), f"completions {shell} uninstall left {target}")
        if profile is not None:
            profile_text = profile.read_text(encoding="utf-8")
            contains(profile_text, "# user content", f"{shell} profile after uninstall")
            not_contains(profile_text, "# pyspace completions", f"{shell} profile after uninstall")
            not_contains(profile_text, "pyspace.ps1" if shell == "powershell" else "compinit", f"{shell} profile after uninstall")

        out = h.run(["completions", shell, "--uninstall"], env=env)
        contains(out.stdout, f"Completions for {shell} are not installed at {target}", f"completions {shell} repeat uninstall")

    # Incomplete managed profile blocks are repaired without duplicates.
    env, home, config, data, base = make_env("repair")
    target, profile = expected_paths("zsh", home, config, data)
    write(
        profile,
        "# user content\n# pyspace completions\nfpath=(~/.zfunc $fpath)\nfpath=(~/.zfunc $fpath)\n",
    )
    out = h.run(["completions", "zsh"], env=env)
    contains(out.stdout, f"Installed completions for zsh at {target}", "completions repair")
    profile_text = profile.read_text(encoding="utf-8")
    contains(profile_text, "# user content", "completions repair profile")
    check(
        profile_text.count("# pyspace completions") == 1,
        "completions repair duplicated managed marker",
    )
    check(
        profile_text.count("fpath=(~/.zfunc $fpath)") == 1,
        "completions repair duplicated fpath line",
    )
    check(
        profile_text.count("autoload -Uz compinit && compinit") == 1,
        "completions repair duplicated compinit line",
    )

    # Non-file completion targets fail cleanly without modifying the target.
    env, home, config, data, base = make_env("directory-target")
    target, _ = expected_paths("bash", home, config, data)
    target.mkdir(parents=True, exist_ok=True)
    sentinel = target / "keep.txt"
    write(sentinel, "keep\n")
    for args in (
        ["completions", "bash"],
        ["completions", "bash", "--force"],
        ["completions", "bash", "--dry-run"],
        ["completions", "bash", "--uninstall"],
    ):
        out = h.run(args, env=env, expect="nonzero")
        contains(out.stderr, "not a regular file", f"completions target {args}")
    check(target.is_dir(), "completions non-file target was modified")
    check(sentinel.read_text(encoding="utf-8") == "keep\n", "completions target sentinel changed")

    # Auto-detection from SHELL, explicit positional override, and failure on Unix.
    env, home, config, data, base = make_env("detect")
    bash_target, _ = expected_paths("bash", home, config, data)
    before = snapshot(base)
    out = h.run(
        ["completions", "--dry-run"],
        env=h.env(
            **{
                **{
                    "HOME": home,
                    "USERPROFILE": home,
                    "XDG_CONFIG_HOME": config,
                    "XDG_DATA_HOME": data,
                },
                "SHELL": "/bin/bash",
            }
        ),
    )
    contains(out.stdout, "shell: bash", "completions auto-detect SHELL")
    contains(out.stdout, f"path: {bash_target}", "completions auto-detect path")
    assert_unchanged(before, snapshot(base), "completions auto-detect dry-run")

    out = h.run(
        ["completions", "zsh", "--dry-run"],
        env=h.env(
            HOME=home,
            USERPROFILE=home,
            XDG_CONFIG_HOME=config,
            XDG_DATA_HOME=data,
            SHELL="/bin/bash",
        ),
    )
    contains(out.stdout, "shell: zsh", "completions explicit override")

    if h.is_windows:
        out = h.run(["completions", "--dry-run"], env=env)
        contains(out.stdout, "shell: powershell", "completions Windows default")
    else:
        out = h.run(["completions", "--dry-run"], env=env, expect="nonzero")
        for shell in ("bash", "zsh", "fish", "powershell", "elvish"):
            contains(out.stderr, shell, "completions detection error")


def test_init_show_manifest(h: Harness) -> None:
    project = h.workdir("init-explicit")
    out = h.run(["init", "my-cli-proj"], cwd=project, env=h.env(PYSPACE_NO_GITIGNORE="1"))
    contains(out.stdout, f"Created {project / 'pyproject.toml'}")
    manifest = (project / "pyproject.toml").read_text(encoding="utf-8")
    contains(manifest, 'name = "my-cli-proj"')
    contains(manifest, 'version = "0.1.0"')
    contains(manifest, 'requires-python = ">=3.9"')
    check((project / ".python-version").is_file(), "init did not write .python-version")
    check((project / "src" / "main.py").is_file(), "init did not write src/main.py")
    h.run(["init", "again"], cwd=project, expect="nonzero", env=h.env(PYSPACE_NO_GITIGNORE="1"))
    # init creates .gitignore when management is enabled.
    project2 = h.workdir("init-gitignore")
    h.run(["init", "with-ignore"], cwd=project2, env=h.env())
    check((project2 / ".gitignore").is_file(), "init did not create .gitignore")
    contains((project2 / ".gitignore").read_text(encoding="utf-8"), "managed by pyspace")
    # Default project name comes from the directory name.
    project3 = h.workdir("directory-name-proj")
    h.run(["init"], cwd=project3, env=h.env(PYSPACE_NO_GITIGNORE="1"))
    contains((project3 / "pyproject.toml").read_text(encoding="utf-8"), 'name = "directory-name-proj"')
    # show discovers a nested project and prints manifest details.
    nested = project / "a" / "b"
    nested.mkdir(parents=True)
    out = h.run(["show"], cwd=nested, env=h.env(PYSPACE_NO_GITIGNORE="1")).stdout
    contains(out, "name: my-cli-proj")
    contains(out, "version: 0.1.0")
    contains(out, f"root: {project}")
    contains(out, f"manifest: {project / 'pyproject.toml'}")
    contains(out, "python: (default)")
    contains(out, "dependencies: 0")
    h.run(["show"], cwd=h.workdir("no-project"), expect="nonzero")
    # Rich manifest display: optional deps, dev deps, groups/includes.
    rich = h.workdir("rich-show")
    write(
        rich / "pyproject.toml",
        """[project]
name = "rich-show"
version = "1.2.3"
dependencies = ["alpha>=1"]
[project.optional-dependencies]
extra = ["beta>=2"]

[dependency-groups]
dev = ["pytest>=8"]
docs = ["sphinx>=7", { include-group = "dev" }]

[tool.pyspace]
python = "3.99"
dev-dependencies = ["legacy-dev>=1"]
""",
    )
    out = h.run(["show"], cwd=rich, env=h.env(PYSPACE_NO_GITIGNORE="1")).stdout
    contains(out, "dependencies: 1")
    contains(out, "  - alpha>=1")
    contains(out, "optional[extra]:")
    contains(out, "  - beta>=2")
    contains(out, "dev-dependencies:")
    contains(out, "  - legacy-dev>=1")
    contains(out, "dependency-group[dev]:")
    contains(out, "  - pytest>=8")
    contains(out, "dependency-group[docs]:")
    contains(out, "  - sphinx>=7")
    contains(out, "  -> dev")
    contains(out, "python: 3.99")


def test_python_and_which(h: Harness) -> None:
    project = h.workdir("python-project")
    h.run(["init", "pyproj"], cwd=project, env=h.env(PYSPACE_NO_GITIGNORE="1"))
    out = h.run(["python"], cwd=project, env=h.env(PYSPACE_NO_GITIGNORE="1")).stdout
    contains(out, "selected:")
    contains(out, h.python_version)
    # `python` is listing; `python list` is not a command.
    h.run(["python", "list"], expect="nonzero")
    # .python-version drives selection when PYSPACE_PYTHON is unset.
    out = h.run(["which"], cwd=project, env=h.env(PYSPACE_NO_GITIGNORE="1", PYSPACE_PYTHON=None)).stdout
    contains(out, f"reason: .python-version=`{h.python_version}`")
    contains(out, "venv: none yet — created on next sync/run/venv")
    # PYSPACE_PYTHON precedence over .python-version.
    out = h.run(
        ["which"],
        cwd=project,
        env=h.env(PYSPACE_NO_GITIGNORE="1", PYSPACE_PYTHON=h.python),
    ).stdout
    contains(out, f"reason: PYSPACE_PYTHON=`{h.python}`")
    # Explicit manifest [tool.pyspace] python spec wins over env.
    manifest = project / "pyproject.toml"
    manifest.write_text(
        manifest.read_text(encoding="utf-8")
        + f'\n[tool.pyspace]\npython = "{h.python_version}"\n',
        encoding="utf-8",
    )
    out = h.run(
        ["which"],
        cwd=project,
        env=h.env(PYSPACE_NO_GITIGNORE="1", PYSPACE_PYTHON=h.python),
    ).stdout
    contains(out, f"reason: explicit spec `{h.python_version}`")
    manifest.write_text(
        "\n".join(line for line in manifest.read_text(encoding="utf-8").splitlines() if "python =" not in line)
        + "\n",
        encoding="utf-8",
    )
    # python use writes .python-version.
    out = h.run(["python", "use", h.python_version], cwd=project, env=h.env(PYSPACE_NO_GITIGNORE="1")).stdout
    contains(out, f"pinned {project} to {h.python_version} (")
    check((project / ".python-version").read_text(encoding="utf-8").strip() == h.python_version, "python use pin")
    h.run(["python", "use", "99.99"], cwd=project, expect="nonzero", env=h.env(PYSPACE_NO_GITIGNORE="1"))
    h.run(["python", "use", "not-a-version"], cwd=project, expect="nonzero", env=h.env(PYSPACE_NO_GITIGNORE="1"))
    h.run(["python", "install", "bad"], cwd=project, expect="nonzero", env=h.env(PYSPACE_NO_GITIGNORE="1"))
    out = h.run(["python", "uninstall", "99.99"], cwd=project, expect="nonzero", env=h.env(PYSPACE_NO_GITIGNORE="1"))
    contains(out.stderr, "only pyspace-installed pythons can be uninstalled")
    h.run(["python", "uninstall", "bad"], cwd=project, expect="nonzero", env=h.env(PYSPACE_NO_GITIGNORE="1"))
    # No project: `python use` writes .python-version in cwd.
    loose = h.workdir("python-loose")
    out = h.run(["python", "use", h.python_version], cwd=loose, env=h.env(PYSPACE_NO_GITIGNORE="1")).stdout
    contains(out, f"pinned {loose} to {h.python_version}")
    check((loose / ".python-version").is_file(), "python use outside project")
    # Fake managed interpreter uninstall on Unix (shell shim).
    if not h.is_windows:
        managed = h.xdg_data / "pyspace" / "python" / "cpython-3.99.0" / "bin"
        managed.mkdir(parents=True, exist_ok=True)
        shim = managed / "python3"
        write(
            shim,
            "#!/bin/sh\n"
            "if [ \"$1\" = \"-c\" ]; then echo 'cpython 3 99 0'; exit 0; fi\n"
            "exit 0\n",
        )
        shim.chmod(shim.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        out = h.run(["python", "uninstall", "3.99"], cwd=loose, env=h.env(PYSPACE_NO_GITIGNORE="1")).stdout
        contains(out, "removed ")
        check(not (h.xdg_data / "pyspace" / "python" / "cpython-3.99.0").exists(), "managed dir not removed")
    else:
        h.skip("python uninstall success", "shell-shim managed interpreter is Unix-only")


def test_cache_commands(h: Harness) -> None:
    # Root precedence.
    explicit = h.workdir("cache-explicit")
    out = h.run(["cache", "dir"], env=h.env(PYSPACE_CACHE_DIR=explicit)).stdout.strip()
    check(out == str(explicit), f"PYSPACE_CACHE_DIR precedence: {out!r} != {explicit!r}")
    out = h.run(["cache", "dir"], env=h.env(PYSPACE_CACHE_DIR=None)).stdout.strip()
    check(out == str(h.xdg_cache / "pyspace"), f"XDG_CACHE_HOME fallback: {out!r}")
    out = h.run(["cache", "dir"], env=h.env(PYSPACE_CACHE_DIR=None, XDG_CACHE_HOME=None)).stdout.strip()
    check(out == str(h.home / ".cache" / "pyspace"), f"HOME fallback: {out!r}")
    # Stats formatting/counting.
    cache = h.workdir("cache-stats")
    (cache / "wheels").mkdir(parents=True)
    write(cache / "wheels" / "one.whl", b"x" * 10)
    write(cache / "wheels" / "two.whl", b"y" * 20)
    (cache / "metadata").mkdir()
    write(cache / "metadata" / "pkg.json", b"{}")
    write(cache / "metadata" / "pkg.meta.json", b"{}")
    out = h.run(["cache", "status"], env=h.env(PYSPACE_CACHE_DIR=cache)).stdout
    contains(out, f"cache: {cache}")
    contains(out, "  wheels: 2")
    contains(out, "  entries: 4")
    contains(out, "  size: ")
    # Clean removes root and reports freed bytes.
    out = h.run(["cache", "clean"], env=h.env(PYSPACE_CACHE_DIR=cache)).stdout
    contains(out, "Cache cleaned (")
    check(not cache.exists(), "cache clean did not remove root")
    # Unsafe roots refused for clean and prune.
    unsafe = h.workdir("cache-unsafe")
    before = snapshot(unsafe)
    for cmd in (["cache", "clean"], ["cache", "prune"]):
        proc = h.run(cmd, cwd=unsafe, env=h.env(PYSPACE_CACHE_DIR=h.root), expect="nonzero")
        contains(proc.stderr, "refusing to delete unsafe cache root")
    assert_unchanged(before, snapshot(unsafe), "unsafe cache refusal")
    h.run(["cache", "clean"], cwd=unsafe, env=h.env(PYSPACE_CACHE_DIR=h.home), expect="nonzero")
    # Prune stale entries but keep fresh markers.
    prune = h.workdir("cache-prune")
    old = time.time() - 10_000
    (prune / "wheels").mkdir(parents=True)
    stale_wheel = prune / "wheels" / "stale.whl"
    fresh_wheel = prune / "wheels" / "fresh.whl"
    write(stale_wheel, b"stale")
    write(fresh_wheel, b"fresh")
    os.utime(stale_wheel, (old, old))
    (prune / "metadata").mkdir()
    stale_meta = prune / "metadata" / "old.json"
    write(stale_meta, b"{}")
    os.utime(stale_meta, (old, old))
    fresh_meta = prune / "metadata" / "new.json"
    write(fresh_meta, b"{}")
    write(prune / "metadata" / "new.meta.json", b"{}")
    (prune / "envs" / "old-env").mkdir(parents=True)
    write(prune / "envs" / "old-env" / ".pyspace-env", "key=old\n")
    os.utime(prune / "envs" / "old-env" / ".pyspace-env", (old, old))
    (prune / "envs" / "fresh-env").mkdir(parents=True)
    write(prune / "envs" / "fresh-env" / ".pyspace-env", "key=fresh\n")
    (prune / "build" / "old-build").mkdir(parents=True)
    write(prune / "build" / "old-build" / "file", b"x")
    os.utime(prune / "build" / "old-build" / "file", (old, old))
    os.utime(prune / "build" / "old-build", (old, old))
    (prune / "git" / "old-clone").mkdir(parents=True)
    write(prune / "git" / "old-clone" / "f", b"x")
    os.utime(prune / "git" / "old-clone" / "f", (old, old))
    os.utime(prune / "git" / "old-clone", (old, old))
    out = h.run(
        ["cache", "prune"],
        env=h.env(PYSPACE_CACHE_DIR=prune, PYSPACE_CACHE_PRUNE_AGE_SECS="1"),
    ).stdout
    contains(out, "Cache pruned (")
    check(not stale_wheel.exists(), "stale wheel not pruned")
    check(fresh_wheel.exists(), "fresh wheel was pruned")
    check(not stale_meta.exists(), "stale metadata not pruned")
    check(fresh_meta.exists(), "fresh metadata was pruned")
    check(not (prune / "envs" / "old-env").exists(), "old env not pruned")
    check((prune / "envs" / "fresh-env").exists(), "fresh env was pruned")
    check(not (prune / "build" / "old-build").exists(), "old build not pruned")
    check(not (prune / "git" / "old-clone").exists(), "old git clone not pruned")


def test_project_index_lifecycle(h: Harness) -> None:
    server = h.server()
    add_wheel_package(server, "demo", "1.2.3", console_script="demo-cli")
    add_wheel_package(server, "devtool", "2.0.0", console_script="devtool")
    add_wheel_package(server, "docpkg", "1.0.0")
    add_wheel_package(server, "demo", "1.0.0")
    wire_simple_index(server)
    index_env = h.env(
        PYSPACE_OFFLINE=None,
        PYPI_INDEX_URL=server.url("/simple"),
        PYSPACE_NO_GITIGNORE="1",
        PYSPACE_HTTP_RETRIES="0",
        PYSPACE_HTTP_RETRY_BASE_MS="1",
    )

    project = h.workdir("lifecycle")
    write(
        project / "pyproject.toml",
        """[project]
name = "fixture-proj"
version = "0.1.0"
requires-python = ">=3.9"
dependencies = ["demo>=1.0"]

[dependency-groups]
dev = ["devtool>=2.0"]
docs = ["docpkg>=1.0"]
""",
    )
    write(project / ".python-version", f"{h.python_version}\n")
    write(project / "src" / "main.py", "print('Hello from fixture!')\n")
    write(project / ".gitignore", "user-entry\n")
    before_lock = snapshot(project)

    # Offline lock on a cold cache fails before any network fetch.
    proc = h.run(["lock", "--offline"], cwd=project, env=index_env, expect="nonzero")
    contains(proc.stderr, "offline mode")
    assert_unchanged(before_lock, snapshot(project), "lock --offline failure")
    # Missing lock / invalid group.
    proc = h.run(["lock", "--check"], cwd=project, env=index_env, expect="nonzero")
    contains(proc.stderr, "is missing — run `pyspace lock`")
    assert_unchanged(before_lock, snapshot(project), "lock --check missing")
    h.run(["lock", "--help"], cwd=project, env=index_env)

    # Lock writes all groups, then --check is non-mutating.
    out = h.run(["lock"], cwd=project, env=index_env).stdout
    contains(out, f"Wrote {project / 'pyspace.lock'} with 3 packages")
    lock_text = (project / "pyspace.lock").read_text(encoding="utf-8")
    for name in ("demo", "devtool", "docpkg"):
        contains(lock_text, name)
    contains(lock_text, "1.2.3")
    before_check = snapshot(project)
    out = h.run(["lock", "--check"], cwd=project, env=index_env).stdout
    contains(out, f"{project / 'pyspace.lock'} is up to date")
    assert_unchanged(before_check, snapshot(project), "lock --check")
    h.run(["lock", "--upgrade"], cwd=project, env=index_env)
    h.run(["lock", "--check"], cwd=project, env=index_env)
    proc = h.run(["tree", "--group", "nope"], cwd=project, env=index_env, expect="nonzero")
    contains(proc.stderr, "unknown dependency group")

    # Dry-run sync must not create .venv or alter files.
    before_sync_dry = snapshot(project)
    out = h.run(["sync", "--dry-run"], cwd=project, env=index_env).stdout
    contains(out, "would install 2 packages:")
    contains(out, "  demo == 1.2.3")
    contains(out, "  devtool == 2.0.0")
    not_contains(out, "docpkg")
    assert_unchanged(before_sync_dry, snapshot(project), "sync --dry-run")
    out = h.run(["sync", "--dry-run", "--group", "docs"], cwd=project, env=index_env).stdout
    contains(out, "would install 3 packages:")
    contains(out, "  docpkg == 1.0.0")
    out = h.run(
        ["sync", "--dry-run", "--no-default-groups"], cwd=project, env=index_env
    ).stdout
    contains(out, "would install 1 packages:")
    contains(out, "  demo == 1.2.3")
    # --locked verifies before dry-run.
    out = h.run(["sync", "--dry-run", "--locked"], cwd=project, env=index_env).stdout
    contains(out, "lockfile is up to date")
    contains(out, "would install 2 packages:")
    before_locked_fail = snapshot(project)
    bad = h.workdir("locked-bad")
    write(bad / "pyproject.toml", '[project]\nname = "bad"\nversion = "0.1.0"\ndependencies = ["demo==1.0.0"]\n')
    write(bad / "pyspace.lock", "version = 1\n\n[[package]]\nname = \"demo\"\nversion = \"1.2.3\"\n")
    proc = h.run(["sync", "--locked"], cwd=bad, env=index_env, expect="nonzero")
    contains(proc.stderr, "pyspace.lock is out of date")
    assert_unchanged(before_locked_fail, snapshot(project), "sync --locked failure")

    # Actual sync creates .venv and installs selected packages.
    h.run(["sync"], cwd=project, env=index_env)
    check((project / ".venv").is_dir(), "sync did not create .venv")
    site = project / ".venv" / ("Lib/site-packages" if h.is_windows else f"lib/python{h.python_version}/site-packages")
    if not site.is_dir():
        # Some platforms put site-packages directly under lib/pythonX.Y.
        candidates = list((project / ".venv").rglob("site-packages"))
        check(bool(candidates), "could not locate site-packages")
        site = candidates[0]
    check((site / "demo").is_dir(), "demo not installed")
    check((site / "devtool").is_dir(), "devtool not installed")
    check(not (site / "docpkg").is_dir(), "docpkg should not be installed by default sync")
    out = h.run(["sync"], cwd=project, env=index_env).stdout
    contains(out, "all 2 packages up to date")
    out = h.run(["sync", "--dry-run"], cwd=project, env=index_env).stdout
    contains(out, "all 2 packages up to date")
    # --offline uses the populated cache without touching the mock index.
    server.clear_requests()
    offline_sync_env = h.env(
        PYSPACE_OFFLINE="1",
        PYPI_INDEX_URL=server.url("/simple"),
        PYSPACE_NO_GITIGNORE="1",
    )
    out = h.run(["sync", "--offline"], cwd=project, env=offline_sync_env).stdout
    contains(out, "all 2 packages up to date")
    check(not server.requests, "sync --offline touched the network")
    # Sync --group docs installs docpkg too.
    h.run(["sync", "--group", "docs"], cwd=project, env=index_env)
    check((site / "docpkg").is_dir(), "docpkg not installed with --group docs")
    # Sync --no-default-groups uninstalls devtool/docpkg.
    h.run(["sync", "--no-default-groups"], cwd=project, env=index_env)
    check((site / "demo").is_dir(), "demo missing after no-default-groups")
    check(not (site / "devtool").is_dir(), "devtool should be uninstalled")
    check(not (site / "docpkg").is_dir(), "docpkg should be uninstalled")
    h.run(["sync"], cwd=project, env=index_env)

    # Tree / export group selection and formatting.
    tree = h.run(["tree"], cwd=project, env=index_env).stdout
    contains(tree, "demo 1.2.3")
    contains(tree, "devtool 2.0.0")
    not_contains(tree, "docpkg")
    tree_dev = h.run(["tree", "--dev"], cwd=project, env=index_env).stdout
    contains(tree_dev, "devtool 2.0.0")
    not_contains(tree_dev, "demo 1.2.3")
    tree_docs = h.run(["tree", "--group", "docs"], cwd=project, env=index_env).stdout
    contains(tree_docs, "docpkg 1.0.0")
    tree_nodef = h.run(["tree", "--no-default-groups"], cwd=project, env=index_env).stdout
    contains(tree_nodef, "demo 1.2.3")
    not_contains(tree_nodef, "devtool")

    # Tree connectors and duplicate markers from a hand-written lockfile.
    tree_proj = h.workdir("tree-fixture")
    write(
        tree_proj / "pyproject.toml",
        '[project]\nname = "tree-fixture"\nversion = "0.1.0"\ndependencies = ["app>=1"]\n',
    )
    write(
        tree_proj / "pyspace.lock",
        """version = 1
requires_python = ">=3.9"

[[package]]
name = "app"
version = "1.0.0"
requires_dist = ["dep>=1", "dep2>=1"]

[[package]]
name = "dep"
version = "1.0.0"
requires_dist = ["shared>=1"]

[[package]]
name = "dep2"
version = "1.0.0"
requires_dist = ["shared>=1"]

[[package]]
name = "shared"
version = "1.0.0"
""",
    )
    tree_fixture = h.run(["tree"], cwd=tree_proj, env=index_env).stdout
    contains(tree_fixture, "app 1.0.0")
    contains(tree_fixture, "├── dep 1.0.0")
    contains(tree_fixture, "└── dep2 1.0.0")
    contains(tree_fixture, "shared 1.0.0 (*)")

    exported = h.run(["export"], cwd=project, env=index_env).stdout
    contains(exported, "# Generated by pyspace — do not edit by hand")
    contains(exported, "demo==1.2.3")
    not_contains(exported, "devtool")
    exported_dev = h.run(["export", "--dev"], cwd=project, env=index_env).stdout
    contains(exported_dev, "devtool==2.0.0")
    not_contains(exported_dev, "demo==")
    exported_with = h.run(["export", "--with-dev"], cwd=project, env=index_env).stdout
    contains(exported_with, "demo==1.2.3")
    contains(exported_with, "devtool==2.0.0")
    exported_docs = h.run(["export", "--group", "docs"], cwd=project, env=index_env).stdout
    contains(exported_docs, "docpkg==1.0.0")
    exported_nodef = h.run(["export", "--no-default-groups"], cwd=project, env=index_env).stdout
    contains(exported_nodef, "demo==1.2.3")
    not_contains(exported_nodef, "devtool==")
    exported_hashes = h.run(["export", "--hashes"], cwd=project, env=index_env).stdout
    contains(exported_hashes, " --hash=sha256:")
    exported_nohashes = h.run(["export", "--hashes", "--no-hashes"], cwd=project, env=index_env).stdout
    not_contains(exported_nohashes, "--hash=sha256:")
    out_path = project / "reqs.txt"
    out = h.run(["export", "-o", "reqs.txt"], cwd=project, env=index_env).stdout
    contains(out, f"Wrote {out_path} (1 packages)")
    contains(out_path.read_text(encoding="utf-8"), "demo==1.2.3")
    h.run(["export", "--group", "missing"], cwd=project, env=index_env, expect="nonzero")

    # Run project environment and explicit env vars.
    out = h.run(["run"], cwd=project, env=index_env).stdout
    contains(out, "Hello from fixture!")
    probe = "import os,sys; print(os.environ.get('VIRTUAL_ENV')); print(os.environ.get('PYTHONNOUSERSITE')); print(sys.prefix)"
    out = h.run(["run", "python", "-c", probe], cwd=project, env=index_env).stdout
    contains(out, str(project / ".venv"))
    contains(out, "1")
    proc = h.run(["run", "definitely-not-a-command"], cwd=project, env=index_env, expect="nonzero")
    contains(proc.stderr, "not found on PATH or in .venv/bin")
    # run --group syncs selected closure and runs.
    out = h.run(["run", "--group", "docs", "python", "-c", "import docpkg; print(docpkg.VALUE)"], cwd=project, env=index_env).stdout
    contains(out, "1")
    out = h.run(["run", "--no-default-groups", "python", "-c", "import demo; print(demo.VALUE)"], cwd=project, env=index_env).stdout
    contains(out, "1")

    # Ephemeral run --with and PEP 723 script execution.
    before_ephemeral = snapshot(project, exclude={".venv"})
    out = h.run(
        [
            "run",
            "--with",
            "demo==1.2.3",
            "python",
            "-c",
            "import demo,os; print(demo.VALUE); print(os.environ.get('VIRTUAL_ENV'))",
        ],
        cwd=project,
        env=index_env,
    ).stdout
    contains(out, "1")
    contains(out, str(h.cache / "envs"))
    assert_unchanged(before_ephemeral, snapshot(project, exclude={".venv"}), "run --with mutation")
    script = project / "script.py"
    write(
        script,
        "# /// script\n"
        "# requires-python = \">=3.9\"\n"
        "# dependencies = [\"demo==1.2.3\"]\n"
        "# ///\n"
        "import demo\nprint('script-ok', demo.VALUE)\n",
    )
    out = h.run(["run", "script.py"], cwd=project, env=index_env).stdout
    contains(out, "script-ok 1")
    proc = h.run(["run", "--group", "docs", "script.py"], cwd=project, env=index_env, expect="nonzero")
    contains(proc.stderr, "cannot be combined with a PEP 723 script")
    bad_script = project / "bad_script.py"
    write(bad_script, "# /// script\n# dependencies = [\n# ///\n")
    h.run(["run", "bad_script.py"], cwd=project, env=index_env, expect="nonzero")

    # tool run (Unix executes generated console wrapper; Windows wrapper is a
    # shebang script without a native launcher, so only error paths there).
    if not h.is_windows:
        out = h.run(["tool", "run", "devtool", "--flag", "x"], cwd=project, env=index_env).stdout
        contains(out, "devtool-tool:--flag|x")
    else:
        h.skip("tool run execution", "generated console wrapper is not a native Windows executable")
    proc = h.run(["tool", "run", "missing-pkg"], cwd=project, env=index_env, expect="nonzero")
    contains(proc.stderr, "not found on index")

    # add/remove dry-run and rollback.
    before_add = snapshot(project, exclude={".venv"})
    out = h.run(["add", "docpkg>=1.0", "--dry-run", "--no-gitignore"], cwd=project, env=index_env).stdout
    contains(out, "would add `docpkg>=1.0` (dependencies)")
    not_contains(out, "would update .gitignore")
    assert_unchanged(before_add, snapshot(project, exclude={".venv"}), "add --dry-run")
    out = h.run(["add", "docpkg>=1.0", "--dry-run"], cwd=project, env=index_env).stdout
    contains(out, "would update .gitignore rules for `docpkg` (if configured)")
    out = h.run(["add", "devtool>=2.0", "--dev", "--dry-run"], cwd=project, env=index_env).stdout
    contains(out, "would add `devtool>=2.0` (dev-dependencies)")
    proc = h.run(["add", "not a valid requirement", "--dry-run"], cwd=project, env=index_env, expect="nonzero")
    contains(proc.stderr, "invalid requirement")
    # add failure rolls back manifest and lock.
    before_fail = snapshot(project, exclude={".venv"})
    proc = h.run(["add", "missingpkg>=1.0", "--no-gitignore"], cwd=project, env=index_env, expect="nonzero")
    contains(proc.stderr, "add failed; manifest and lockfile edits rolled back")
    assert_unchanged(before_fail, snapshot(project, exclude={".venv"}), "add rollback")
    out = h.run(["add", "docpkg>=1.0", "--no-gitignore"], cwd=project, env=index_env).stdout
    contains(out, "Added `docpkg>=1.0` to dependencies")
    contains((project / "pyproject.toml").read_text(encoding="utf-8"), "docpkg>=1.0")
    before_remove_dry = snapshot(project, exclude={".venv"})
    out = h.run(["remove", "docpkg", "--dry-run"], cwd=project, env=index_env).stdout
    contains(out, "would remove 2 entries from")
    contains(out, "  docpkg>=1.0")
    contains(out, "then re-lock and sync .venv")
    contains(out, "would remove managed .gitignore section for `docpkg` (if present)")
    assert_unchanged(before_remove_dry, snapshot(project, exclude={".venv"}), "remove --dry-run")
    out = h.run(["remove", "docpkg", "--keep-gitignore", "--dry-run"], cwd=project, env=index_env).stdout
    not_contains(out, "would remove managed .gitignore section")
    out = h.run(["remove", "docpkg", "--keep-gitignore"], cwd=project, env=index_env).stdout
    contains(out, "Removed `docpkg` (2 entries)")
    not_contains((project / "pyproject.toml").read_text(encoding="utf-8"), "docpkg")
    out = h.run(["remove", "not-there", "--dry-run"], cwd=project, env=index_env).stdout
    contains(out, "`not-there` not found in manifest")

    # add --dev writes the dev-dependencies section and syncs it.
    dev_proj = h.workdir("add-dev-proj")
    write(dev_proj / "pyproject.toml", '[project]\nname = "add-dev-proj"\nversion = "0.1.0"\ndependencies = []\n')
    write(dev_proj / ".python-version", f"{h.python_version}\n")
    out = h.run(["add", "devtool>=2.0", "--dev", "--no-gitignore"], cwd=dev_proj, env=index_env).stdout
    contains(out, "Added `devtool>=2.0` to dev-dependencies")
    dev_manifest = (dev_proj / "pyproject.toml").read_text(encoding="utf-8")
    contains(dev_manifest, "dev-dependencies")
    contains(dev_manifest, "devtool>=2.0")

    # Outdated + upgrade (add 1.3.0 to the index, bypass fresh metadata cache).
    server.clear_requests()
    add_wheel_package(server, "demo", "1.3.0", console_script="demo-cli")
    fresh_cache = h.workdir("lifecycle-cache")
    outdated_env = h.env(
        PYSPACE_OFFLINE=None,
        PYPI_INDEX_URL=server.url("/simple"),
        PYSPACE_NO_GITIGNORE="1",
        PYSPACE_CACHE_DIR=fresh_cache,
        PYSPACE_HTTP_RETRIES="0",
        PYSPACE_HTTP_RETRY_BASE_MS="1",
    )
    out = h.run(["outdated"], cwd=project, env=outdated_env).stdout
    contains(out, "demo  1.2.3 -> 1.3.0")
    contains(out, "1 of 2 index packages outdated")
    # Upgrade only demo, keeping devtool pinned.
    out = h.run(["upgrade", "demo"], cwd=project, env=outdated_env).stdout
    contains(out, "[+] demo == 1.3.0")
    lock_text = (project / "pyspace.lock").read_text(encoding="utf-8")
    contains(lock_text, 'version = "1.3.0"')
    proc = h.run(["upgrade", "not-in-lock"], cwd=project, env=outdated_env, expect="nonzero")
    contains(proc.stderr, "`not-in-lock` is not in the lockfile — run `pyspace add not-in-lock` first")
    out = h.run(["outdated"], cwd=project, env=outdated_env).stdout
    contains(out, "all 2 index packages up to date")
    out = h.run(["upgrade"], cwd=project, env=outdated_env).stdout
    contains(out, "Wrote")
    h.run(["lock", "--check"], cwd=project, env=outdated_env)

    # venv command: existing errors unless --clear, --clear recreates.
    proc = h.run(["venv"], cwd=project, env=index_env, expect="nonzero")
    contains(proc.stdout, "Existing venv uses ")
    contains(proc.stderr, "virtualenv already exists")
    out = h.run(["venv", "--clear"], cwd=project, env=index_env).stdout
    contains(out, "Created venv at")
    contains(out, "Venv python:")
    # venv --python <version> success.
    out = h.run(["venv", "--python", h.python_version, "--clear"], cwd=project, env=index_env).stdout
    contains(out, "Created venv at")
    contains(out, "Venv python:")
    # venv --python invalid must not destroy existing venv.
    before_venv_fail = snapshot(project / ".venv")
    h.run(["venv", "--python", "99.99", "--clear"], cwd=project, env=index_env, expect="nonzero")
    assert_unchanged(before_venv_fail, snapshot(project / ".venv"), "venv invalid python")

    # activate / shell / which.
    out = h.run(["activate"], cwd=project, env=index_env).stdout
    contains(out, f"export VIRTUAL_ENV='{project / '.venv'}'")
    contains(out, "export PATH=")
    contains(out, "export PYTHONNOUSERSITE=1")
    contains(out, '# usage: eval "$(pyspace activate)"')
    fish_env = h.env(**{**index_env, "SHELL": "/usr/bin/fish"})
    out = h.run(["activate"], cwd=project, env=fish_env).stdout
    contains(out, "set -gx VIRTUAL_ENV")
    contains(out, "set -gx PYTHONNOUSERSITE 1")
    which_env = dict(index_env)
    which_env.pop("PYSPACE_PYTHON", None)
    which = h.run(["which"], cwd=project, env=which_env).stdout
    contains(which, "python: ")
    contains(which, "reason: .python-version=")
    contains(which, "in sync")
    if not h.is_windows:
        fake_shell = h.workdir("fake-shell") / "shell.sh"
        write(
            fake_shell,
            "#!/bin/sh\n"
            "echo SHELL_VENV=$VIRTUAL_ENV\n"
            "echo SHELL_NOUSER=$PYTHONNOUSERSITE\n"
            "echo SHELL_PATH=$PATH\n",
        )
        fake_shell.chmod(fake_shell.stat().st_mode | stat.S_IXUSR | stat.S_IXGRP | stat.S_IXOTH)
        out = h.run(["shell"], cwd=project, env=h.env(**{**index_env, "SHELL": str(fake_shell)})).stdout
        contains(out, f"SHELL_VENV={project / '.venv'}")
        contains(out, "SHELL_NOUSER=1")
        contains(out, str(project / ".venv" / "bin"))
    else:
        shell_proc = h.run(
            ["shell"],
            cwd=project,
            env=h.env(**{**index_env, "SHELL": h.python}),
            input_text="",
        )
        check(shell_proc.returncode == 0, "shell with fake interpreter failed on Windows")

    # lock --check out-of-date detection is non-mutating.
    check_proj = h.workdir("lock-check-stale")
    write(
        check_proj / "pyproject.toml",
        '[project]\nname = "stale"\nversion = "0.1.0"\ndependencies = ["demo==1.0.0"]\n',
    )
    write(check_proj / ".python-version", f"{h.python_version}\n")
    write(
        check_proj / "pyspace.lock",
        'version = 1\nrequires_python = ">=3.9"\n\n[[package]]\nname = "demo"\nversion = "1.2.3"\nfiles = []\nrequires_dist = []\n',
    )
    before_stale = snapshot(check_proj)
    proc = h.run(["lock", "--check"], cwd=check_proj, env=index_env, expect="nonzero")
    contains(proc.stderr, "is out of date — run `pyspace lock`")
    assert_unchanged(before_stale, snapshot(check_proj), "lock --check stale")

    # Info command against local simple index, caching + offline behavior.
    info_cache = h.workdir("info-cache")
    info_env = h.env(
        PYSPACE_OFFLINE=None,
        PYPI_INDEX_URL=server.url("/simple"),
        PYSPACE_CACHE_DIR=info_cache,
        PYSPACE_HTTP_RETRIES="0",
        PYSPACE_HTTP_RETRY_BASE_MS="1",
    )
    out = h.run(["info", "demo"], cwd=project, env=info_env).stdout
    contains(out, "name: demo")
    contains(out, "versions: 3")
    contains(out, "latest: 1.3.0")
    contains(out, "demo-1.3.0-py3-none-any.whl  requires-python: >=3.9")
    contains(out, "  1.3.0  (1 files, 1 wheels)")
    # Offline info serves from the cached metadata.
    server.clear_requests()
    offline_info = h.env(
        PYSPACE_OFFLINE="1",
        PYPI_INDEX_URL=server.url("/simple"),
        PYSPACE_CACHE_DIR=info_cache,
    )
    out = h.run(["info", "demo"], cwd=project, env=offline_info).stdout
    contains(out, "latest: 1.3.0")
    check(not server.requests, "offline info touched network")
    proc = h.run(["info", "unknownpkg"], cwd=project, env=offline_info, expect="nonzero")
    contains(proc.stderr, "offline mode (PYSPACE_OFFLINE=1)")
    # info with explicit --index-url and invalid URL.
    explicit_env = h.env(PYSPACE_OFFLINE=None, PYSPACE_CACHE_DIR=h.workdir("info-cache2"), PYPI_INDEX_URL=None)
    out = h.run(["info", "demo", "--index-url", server.url("/simple")], cwd=project, env=explicit_env).stdout
    contains(out, "latest: 1.3.0")
    proc = h.run(["info", "demo", "--index-url", "ftp://bad"], cwd=project, env=explicit_env, expect="nonzero")
    contains(proc.stderr, "invalid package index URL")


def test_gitignore_registry(h: Harness) -> None:
    server = h.server()
    registry_etag = '"reg-v1"'
    packages_toml = (
        "schema_version = 1\n"
        "[packages]\n"
        'demo = ["demo/secret.toml", "demo/cache/"]\n'
        'python-dotenv = [".env"]\n'
    )
    aliases_json = json.dumps({"demo-alias": "demo", "chain-a": "chain-b", "chain-b": "demo"})
    manifest = {
        "schema_version": 1,
        "namespaces": {
            "gitignore": {
                "packages": "data/gitignore/packages.toml",
                "aliases": "data/gitignore/aliases.json",
            }
        },
    }
    state = {"not_modified": False}

    def manifest_route(handler, method, path, body):
        return 200, {"Content-Type": "application/json"}, json.dumps(manifest)

    def packages_route(handler, method, path, body):
        if handler.headers.get("If-None-Match") == registry_etag:
            state["not_modified"] = True
            return 304, {"ETag": registry_etag}, b""
        return 200, {"Content-Type": "text/plain", "ETag": registry_etag}, packages_toml

    def aliases_route(handler, method, path, body):
        return 200, {"Content-Type": "application/json"}, aliases_json

    server.routes["/registry/manifest.json"] = manifest_route
    server.routes["/registry/data/gitignore/packages.toml"] = packages_route
    server.routes["/registry/data/gitignore/aliases.json"] = aliases_route
    reg_cache = h.workdir("gitignore-xdg-cache")
    reg_env = h.env(
        PYSPACE_OFFLINE=None,
        XDG_CACHE_HOME=reg_cache,
        PYSPACE_REGISTRY_URL=server.url("/registry"),
        PYSPACE_NO_GITIGNORE=None,
        PYSPACE_HTTP_RETRIES="0",
        PYSPACE_HTTP_RETRY_BASE_MS="1",
    )
    out = h.run(["gitignore", "sync"], env=reg_env).stdout
    contains(out, "gitignore registry synced")
    contains(out, "source: remote")
    contains(out, f"cache: {reg_cache / 'pyspace/registry/gitignore'}")
    contains(out, f"etag: {registry_etag}")
    contains(out, "fetched_at_unix: ")
    contains(out, "packages: 2")
    contains(out, "aliases: 3")
    cache_dir = reg_cache / "pyspace" / "registry" / "gitignore"
    for fname in ("packages.toml", "aliases.json", "meta.json"):
        check((cache_dir / fname).is_file(), f"registry cache missing {fname}")
    meta = json.loads((cache_dir / "meta.json").read_text(encoding="utf-8"))
    contains(meta.get("url", ""), "/registry/data/gitignore/packages.toml")

    project = h.workdir("gitignore-project")
    write(
        project / "pyproject.toml",
        '[project]\nname = "gi-proj"\nversion = "0.1.0"\ndependencies = ["demo>=1.0", "python-dotenv>=1.0"]\n',
    )
    write(project / ".gitignore", "user-entry\n")
    write(project / "src" / "main.py", "print('x')\n")
    out = h.run(["gitignore", "status"], cwd=project, env=reg_env).stdout
    contains(out, f"cache: {cache_dir}")
    contains(out, "source: cache")
    contains(out, "fresh: true")
    contains(out, f"etag: {registry_etag}")
    contains(out, "fetched_at_unix: ")
    contains(out, "packages: 2")
    contains(out, "aliases: 3")
    contains(out, "offline_mode: false")
    contains(out, "disabled_by_env: false")
    contains(out, f"project: {project}")
    contains(out, "managed_packages: (none)")

    # Apply dry-run is non-mutating and lists both package sections.
    before_apply = snapshot(project)
    out = h.run(["gitignore", "apply", "--dry-run"], cwd=project, env=reg_env).stdout
    contains(out, "source: cache (fresh)")
    contains(out, "would add/update managed sections:")
    contains(out, "  - demo: demo/secret.toml, demo/cache/")
    contains(out, "  - python-dotenv: .env")
    contains(out, "would remove: (none)")
    assert_unchanged(before_apply, snapshot(project), "gitignore apply --dry-run")
    out = h.run(["gitignore", "apply"], cwd=project, env=reg_env).stdout
    contains(out, "source: cache (fresh)")
    contains(out, "Updated .gitignore (+")
    gitignore_text = (project / ".gitignore").read_text(encoding="utf-8")
    contains(gitignore_text, "user-entry")
    contains(gitignore_text, "# pyspace: demo")
    contains(gitignore_text, "demo/secret.toml")
    contains(gitignore_text, "# pyspace: python-dotenv")
    out = h.run(["gitignore", "apply"], cwd=project, env=reg_env).stdout
    contains(out, ".gitignore already up to date")
    out = h.run(["gitignore", "status"], cwd=project, env=reg_env).stdout
    contains(out, "managed_packages:")
    contains(out, "  - demo: demo/secret.toml, demo/cache/")
    # Orphan removal: remove dependency and apply.
    write(
        project / "pyproject.toml",
        '[project]\nname = "gi-proj"\nversion = "0.1.0"\ndependencies = ["demo>=1.0"]\n',
    )
    out = h.run(["gitignore", "apply", "--dry-run"], cwd=project, env=reg_env).stdout
    contains(out, "would remove orphaned managed sections: python-dotenv")
    out = h.run(["gitignore", "apply"], cwd=project, env=reg_env).stdout
    contains(out, "Updated .gitignore (+")
    not_contains((project / ".gitignore").read_text(encoding="utf-8"), "# pyspace: python-dotenv")

    # 304 revalidation with TTL=0 and If-None-Match.
    server.clear_requests()
    reval_env = h.env(
        PYSPACE_OFFLINE=None,
        XDG_CACHE_HOME=reg_cache,
        PYSPACE_REGISTRY_URL=server.url("/registry"),
        PYSPACE_REGISTRY_TTL_SECS="0",
    )
    out = h.run(["gitignore", "sync"], env=reval_env).stdout
    contains(out, "gitignore registry synced")
    contains(out, "source: cache (304 not modified)")
    if not state["not_modified"]:
        # A TTL=0 refresh may perform a normal fetch; force an ETag check by
        # running once more with the cache fresh metadata still matching URL.
        out = h.run(["gitignore", "sync"], env=reval_env).stdout
        contains(out, "source: cache (304 not modified)")
    paths = server.request_paths()
    check("/registry/data/gitignore/packages.toml" in paths, f"no registry packages request: {paths}")
    server.clear_requests()
    h.run(["gitignore", "sync"], env=reval_env)
    req = next((r for r in server.requests if r["path"].endswith("packages.toml")), None)
    check(req is not None, "missing revalidation request")
    check(req["headers"].get("if-none-match") == registry_etag, f"missing If-None-Match: {req['headers']}")

    # Offline/stale cache fallback and disabled env.
    offline_env = h.env(
        PYSPACE_OFFLINE="1",
        XDG_CACHE_HOME=reg_cache,
        PYSPACE_REGISTRY_URL=server.url("/registry"),
        PYSPACE_REGISTRY_TTL_SECS="0",
    )
    out = h.run(["gitignore", "sync"], env=offline_env).stdout
    contains(out, "gitignore registry sync incomplete")
    contains(out, "source: stale cache (offline mode)")
    out = h.run(["gitignore", "status"], cwd=project, env=offline_env).stdout
    contains(out, "offline_mode: true")
    contains(out, "fresh: false")
    disabled_env = h.env(
        PYSPACE_OFFLINE="1",
        XDG_CACHE_HOME=reg_cache,
        PYSPACE_REGISTRY_URL=server.url("/registry"),
        PYSPACE_NO_GITIGNORE="1",
    )
    out = h.run(["gitignore", "status"], cwd=project, env=disabled_env).stdout
    contains(out, "disabled_by_env: true")
    out = h.run(["gitignore", "apply"], cwd=project, env=disabled_env).stdout
    contains(out, "gitignore management disabled by config/env")
    # No .gitignore and not a git repo.
    bare = h.workdir("gitignore-bare")
    write(bare / "pyproject.toml", '[project]\nname = "bare"\nversion = "0.1.0"\n')
    out = h.run(["gitignore", "apply"], cwd=bare, env=reg_env).stdout
    contains(out, "no .gitignore to update")

    # Legacy registry layout (no manifest.json) + custom/ignore config.
    legacy = h.server()
    legacy_toml = 'schema_version = 1\n[packages]\ncustompkg = ["custompkg/secret.txt"]\n'
    legacy.routes["/gitignore/packages.toml"] = (200, {"Content-Type": "text/plain"}, legacy_toml)
    legacy.routes["/gitignore/aliases.json"] = (200, {"Content-Type": "application/json"}, "{}")
    legacy_cache = h.workdir("gitignore-legacy-cache")
    legacy_env = h.env(
        PYSPACE_OFFLINE=None,
        XDG_CACHE_HOME=legacy_cache,
        PYSPACE_REGISTRY_URL=legacy.url(""),
    )
    out = h.run(["gitignore", "sync"], env=legacy_env).stdout
    contains(out, "gitignore registry synced")
    contains(out, "source: remote")
    contains(out, "packages: 1")
    custom_proj = h.workdir("gitignore-custom")
    write(
        custom_proj / "pyproject.toml",
        '[project]\nname = "custom"\nversion = "0.1.0"\ndependencies = ["custompkg>=1", "ignoredpkg>=1"]\n'
        '[tool.pyspace.gitignore]\nignore_packages = ["ignoredpkg"]\n'
        '[tool.pyspace.gitignore.custom]\nignoredpkg = ["should-not-appear"]\n',
    )
    write(custom_proj / ".gitignore", "")
    out = h.run(["gitignore", "apply", "--dry-run"], cwd=custom_proj, env=legacy_env).stdout
    contains(out, "  - custompkg: custompkg/secret.txt")
    not_contains(out, "ignoredpkg")
    # Empty registry/no manifest fallback error path: invalid registry URL is
    # ignored (falls back to default) so use an unreachable loopback port.
    dead_env = h.env(
        PYSPACE_OFFLINE=None,
        XDG_CACHE_HOME=h.workdir("gitignore-dead-cache"),
        PYSPACE_REGISTRY_URL="http://127.0.0.1:1",
        PYSPACE_HTTP_TIMEOUT_SECS="1",
        PYSPACE_HTTP_RETRIES="0",
    )
    out = h.run(["gitignore", "sync"], env=dead_env).stdout
    contains(out, "gitignore registry sync incomplete")
    contains(out, "no registry available")


def test_publish_and_build(h: Harness) -> None:
    # PEP 517 fixture project with an offline stdlib backend.
    project = h.workdir("build-pkg")
    name = "buildpkg"
    version = "0.4.0"
    backend = f'''\
import io, os, tarfile, zipfile

NAME = {name!r}
VERSION = {version!r}

def _meta():
    return f"Metadata-Version: 2.1\\nName: {{NAME}}\\nVersion: {{VERSION}}\\nSummary: fixture\\n\\n"

def build_wheel(outdir):
    fname = f"{{NAME}}-{{VERSION}}-py3-none-any.whl"
    path = os.path.join(outdir, fname)
    dist = f"{{NAME}}-{{VERSION}}.dist-info"
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as zf:
        zf.writestr(f"{{NAME}}/__init__.py", "VALUE = 1\\n")
        zf.writestr(f"{{dist}}/METADATA", _meta())
        zf.writestr(f"{{dist}}/WHEEL", "Wheel-Version: 1.0\\nGenerator: fixture\\nRoot-Is-Purelib: true\\nTag: py3-none-any\\n")
        zf.writestr(f"{{dist}}/RECORD", "")
    return path

def build_sdist(outdir):
    fname = f"{{NAME}}-{{VERSION}}.tar.gz"
    path = os.path.join(outdir, fname)
    files = {{
        "pyproject.toml": open("pyproject.toml", "rb").read(),
        "backend.py": open("backend.py", "rb").read(),
        "PKG-INFO": _meta().encode(),
    }}
    with tarfile.open(path, "w:gz") as tf:
        for rel, data in files.items():
            info = tarfile.TarInfo(f"{{NAME}}-{{VERSION}}/{{rel}}")
            info.size = len(data)
            info.mode = 0o644
            tf.addfile(info, io.BytesIO(data))
    return path
'''
    write(
        project / "pyproject.toml",
        f"""[build-system]
requires = []
build-backend = "backend"
backend-path = ["."]

[project]
name = "{name}"
version = "{version}"
requires-python = ">=3.9"
dependencies = []
""",
    )
    write(project / "backend.py", backend)
    write(project / "src" / "main.py", "print('pkg')\n")
    env = h.env(PYSPACE_OFFLINE="1", PYSPACE_NO_GITIGNORE="1")
    # Binary-only flags require --binary and do not create dist/.
    before = snapshot(project)
    for extra in (
        ["--dry-run"],
        ["--entry", "src/main.py"],
        ["--backend", "pyinstaller"],
        ["--mode", "onedir"],
        ["--output", "out"],
        ["--archive"],
        ["--checksum"],
        ["--clean"],
        ["--no-auto-install"],
    ):
        proc = h.run(["build"] + extra, cwd=project, env=env, expect="nonzero")
        contains(proc.stderr, "require --binary")
    assert_unchanged(before, snapshot(project), "build binary-option refusal")
    # binary conflicts with legacy build flags.
    for extra in (["--sdist"], ["--wheel"], ["--out-dir", "dist"]):
        proc = h.run(["build", "--binary", "--dry-run"] + extra, cwd=project, env=env, expect="nonzero")
        contains(proc.stderr, "cannot be combined with --binary")
    assert_unchanged(before, snapshot(project), "build binary conflict")

    # Build sdist and wheel via PEP 517 without network.
    out = h.run(["build", "--sdist"], cwd=project, env=env).stdout
    sdist = project / "dist" / f"{name}-{version}.tar.gz"
    check(sdist.is_file(), f"sdist not created: {out}")
    contains(out, f"+ {sdist}  sha256:")
    out = h.run(["build", "--wheel"], cwd=project, env=env).stdout
    wheel = project / "dist" / f"{name}-{version}-py3-none-any.whl"
    check(wheel.is_file(), f"wheel not created: {out}")
    contains(out, f"+ {wheel}  sha256:")
    custom_out = project / "custom-dist"
    out = h.run(["build", "--sdist", "--wheel", "--out-dir", "custom-dist"], cwd=project, env=env).stdout
    check((custom_out / sdist.name).is_file(), "custom out-dir sdist missing")
    check((custom_out / wheel.name).is_file(), "custom out-dir wheel missing")
    contains(out, f"+ {Path('custom-dist') / sdist.name}")
    contains(out, f"+ {Path('custom-dist') / wheel.name}")
    # --python explicit interpreter.
    out = h.run(["build", "--wheel", "--out-dir", "py-dist", "--python", sys.executable], cwd=project, env=env).stdout
    check((project / "py-dist" / wheel.name).is_file(), "--python build missing wheel")
    # Bad manifest / missing build backend error.
    bad = h.workdir("build-bad")
    write(bad / "pyproject.toml", '[project]\nname = "bad"\nversion = "0.1.0"\n')
    h.run(["build"], cwd=bad, env=env, expect="nonzero")

    # Publish dry-run on built dist.
    out = h.run(["publish", "--dry-run"], cwd=project, env=env).stdout
    contains(out, "would upload 2 artifact(s) to https://upload.pypi.org/legacy/:")
    contains(out, f"  {sdist.name} {name}-{version} (sdist, pyversion=source, sha256:{sha256_bytes(sdist.read_bytes())[:12]})")
    contains(out, f"  {wheel.name} {name}-{version} (bdist_wheel, pyversion=py3, sha256:{sha256_bytes(wheel.read_bytes())[:12]})")
    # No artifacts errors.
    empty = h.workdir("publish-empty")
    write(empty / "pyproject.toml", '[project]\nname = "empty"\nversion = "0.1.0"\n')
    proc = h.run(["publish", "--dry-run"], cwd=empty, env=env, expect="nonzero")
    contains(proc.stderr, "no artifacts found in")
    contains(proc.stderr, "run `pyspace build` first")
    # Repository validation.
    proc = h.run(["publish", "--dry-run", "--repository", "http://example.com/"], cwd=project, env=env, expect="nonzero")
    contains(proc.stderr, "repository must use https://")
    proc = h.run(["publish", "--dry-run", "--repository", "https://user:pass@example.com/"], cwd=project, env=env, expect="nonzero")
    contains(proc.stderr, "repository must use https://")
    # Bad metadata identity rejected.
    bad_dist = h.workdir("publish-bad-meta")
    write(bad_dist / "pyproject.toml", '[project]\nname = "badmeta"\nversion = "0.1.0"\n')
    (bad_dist / "dist").mkdir()
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w") as zf:
        zf.writestr("other-1.0.dist-info/METADATA", "Metadata-Version: 2.1\nName: other\nVersion: 1.0\n")
    write(bad_dist / "dist" / "badmeta-1.0-py3-none-any.whl", buf.getvalue())
    proc = h.run(["publish", "--dry-run"], cwd=bad_dist, env=env, expect="nonzero")
    contains(proc.stderr, "could not read metadata")
    # No credentials error.
    repo_env = h.env(PYSPACE_OFFLINE="1", PYSPACE_NO_GITIGNORE="1", XDG_CONFIG_HOME=h.workdir("publish-config"))
    server = h.server()
    upload_route_path = "/legacy/"
    uploads: list[dict] = []

    def upload_route(handler, method, path, body):
        uploads.append(
            {
                "headers": {k.lower(): v for k, v in handler.headers.items()},
                "body": body,
            }
        )
        if server.upload_status != 200:
            return server.upload_status, {"Content-Type": "text/plain"}, server.upload_body
        return 200, {"Content-Type": "text/plain"}, server.upload_body

    server.routes[upload_route_path] = upload_route
    server.routes["/legacy"] = upload_route
    repo = server.url("/legacy/")
    proc = h.run(
        ["publish", "--repository", repo],
        cwd=project,
        env=h.env(PYSPACE_OFFLINE=None, PYSPACE_NO_GITIGNORE="1", XDG_CONFIG_HOME=h.workdir("pub-config-empty")),
        expect="nonzero",
    )
    contains(proc.stderr, "no upload credentials for")
    contains(proc.stderr, "PYPI_TOKEN")
    # Upload with PYPI_TOKEN (Basic __token__:token).
    out = h.run(
        ["publish", "--repository", repo],
        cwd=project,
        env=h.env(
            PYSPACE_OFFLINE=None,
            PYSPACE_NO_GITIGNORE="1",
            XDG_CONFIG_HOME=h.workdir("pub-config-token"),
            PYPI_TOKEN="secret-token",
        ),
    ).stdout
    contains(out, f"[+] {sdist.name} — OK")
    contains(out, f"[+] {wheel.name} — OK")
    check(len(uploads) == 2, f"expected 2 uploads, got {len(uploads)}")
    expected_auth = "Basic " + base64.b64encode(b"__token__:secret-token").decode()
    check(uploads[0]["headers"].get("authorization") == expected_auth, f"auth header {uploads[0]['headers']}")
    body = uploads[0]["body"]
    for field in (b'name="name"', b'name="version"', b'name="filetype"', b'name="pyversion"', b'name="content"'):
        check(field in body, f"multipart missing {field!r}")
    # Scoped credentials.toml wins over PYPI_TOKEN.
    uploads.clear()
    cfg = h.workdir("pub-config-scoped")
    write(
        cfg / "pyspace" / "credentials.toml",
        f'[[index]]\nurl = "{repo}"\ntoken = "file-token"\n',
    )
    out = h.run(
        ["publish", "--repository", repo],
        cwd=project,
        env=h.env(
            PYSPACE_OFFLINE=None,
            PYSPACE_NO_GITIGNORE="1",
            XDG_CONFIG_HOME=cfg,
            PYPI_TOKEN="env-token",
        ),
    ).stdout
    contains(out, "— OK")
    expected_auth = "Basic " + base64.b64encode(b"__token__:file-token").decode()
    check(uploads[0]["headers"].get("authorization") == expected_auth, "scoped credential precedence failed")
    # Username/password fallback.
    uploads.clear()
    h.run(
        ["publish", "--repository", repo],
        cwd=project,
        env=h.env(
            PYSPACE_OFFLINE=None,
            PYSPACE_NO_GITIGNORE="1",
            XDG_CONFIG_HOME=h.workdir("pub-config-user"),
            PYPI_USERNAME="alice",
            PYPI_PASSWORD="pw",
        ),
    )
    expected_auth = "Basic " + base64.b64encode(b"alice:pw").decode()
    check(uploads[0]["headers"].get("authorization") == expected_auth, "username/password fallback failed")
    # Upload HTTP error paths.
    server.upload_status = 401
    server.upload_body = "unauthorized"
    proc = h.run(
        ["publish", "--repository", repo],
        cwd=project,
        env=h.env(
            PYSPACE_OFFLINE=None,
            PYSPACE_NO_GITIGNORE="1",
            XDG_CONFIG_HOME=h.workdir("pub-config-401"),
            PYPI_TOKEN="bad",
        ),
        expect="nonzero",
    )
    contains(proc.stderr, "authentication failed for")
    server.upload_status = 500
    server.upload_body = "server exploded"
    proc = h.run(
        ["publish", "--repository", repo],
        cwd=project,
        env=h.env(
            PYSPACE_OFFLINE=None,
            PYSPACE_NO_GITIGNORE="1",
            XDG_CONFIG_HOME=h.workdir("pub-config-500"),
            PYPI_TOKEN="tok",
        ),
        expect="nonzero",
    )
    contains(proc.stderr, "upload failed for")
    contains(proc.stderr, "HTTP 500")


def test_binary_build(h: Harness) -> None:
    project = h.workdir("binary-proj")
    write(
        project / "pyproject.toml",
        '[project]\nname = "my-bin"\nversion = "1.2.3"\nrequires-python = ">=3.9"\ndependencies = []\n',
    )
    write(project / "src" / "main.py", "print('bin')\n")
    write(project / "app" / "cli.py", "print('cli')\n")
    env = h.env(PYSPACE_OFFLINE="1", PYSPACE_NO_GITIGNORE="1", CC=sys.executable)
    before = snapshot(project)
    # Dry-run plan: no .venv/output directories created.
    out = h.run(["build", "--binary", "--dry-run"], cwd=project, env=env).stdout
    contains(out, f"entry: {project / 'src' / 'main.py'}")
    contains(out, "artifact: my-bin-1.2.3" + (".exe" if h.is_windows else ""))
    contains(out, "backend: pyinstaller")
    contains(out, "mode: onedir")
    contains(out, f"output: {project / 'dist' / 'binaries'}")
    contains(out, f"venv: {project / '.venv'}")
    contains(out, "installer: ")
    contains(out, "bundler: ")
    assert_unchanged(before, snapshot(project), "binary dry-run")
    # --auto-install resolves the installer command without executing it.
    fake_uv_dir = h.workdir("fake-uv")
    fake_uv = fake_uv_dir / ("uv.exe" if h.is_windows else "uv")
    if h.is_windows:
        write(fake_uv, b"MZ")
    else:
        write(fake_uv, "#!/bin/sh\nexit 0\n")
        fake_uv.chmod(0o755)
    auto_env = h.env(
        PYSPACE_OFFLINE="1",
        PYSPACE_NO_GITIGNORE="1",
        CC=sys.executable,
        PATH=[fake_uv_dir, env["PATH"]],
    )
    out = h.run(["build", "--binary", "--dry-run", "--auto-install"], cwd=project, env=auto_env).stdout
    contains(out, f"installer: {fake_uv} pip install --python")
    contains(out, "pyinstaller")
    assert_unchanged(before, snapshot(project), "binary auto-install dry-run")
    # Entry override alias, backend/mode/output/archive/checksum.
    out = h.run(
        [
            "build",
            "--binary",
            "--dry-run",
            "--entry-point",
            "app/cli.py",
            "--backend",
            "nuitka",
            "--mode",
            "onefile",
            "--output",
            "out-bin",
            "--archive",
            "--checksum",
        ],
        cwd=project,
        env=env,
    ).stdout
    contains(out, f"entry: {project / 'app' / 'cli.py'}")
    contains(out, "backend: nuitka")
    contains(out, "mode: onefile")
    contains(out, f"output: {project / 'out-bin'}")
    ext = "zip" if h.is_windows else "tar.gz"
    contains(out, f"archive: {project / 'out-bin' / ('my-bin-1.2.3.' + ext)}")
    contains(out, f"checksum: {project / 'out-bin' / 'SHA256SUMS'}")
    # Missing entry fails execution (not dry-run plan).
    proc = h.run(["build", "--binary", "--entry", "missing.py"], cwd=project, env=env, expect="nonzero")
    contains(proc.stderr, "entry point")
    contains(proc.stderr, "does not exist")
    # Missing version warning + fallback artifact name.
    noversion = h.workdir("binary-noversion")
    write(noversion / "pyproject.toml", '[project]\nname = "noversion"\ndependencies = []\n')
    write(noversion / "src" / "main.py", "print('x')\n")
    proc = h.run(["build", "--binary", "--dry-run"], cwd=noversion, env=env)
    contains(proc.stderr, "warning:")
    contains(proc.stderr, "version")
    contains(proc.stderr, "0.0.0")
    contains(proc.stdout, "artifact: binary-noversion-0.0.0" + (".exe" if h.is_windows else ""))
    # --no-auto-install fails when bundler missing.
    proc = h.run(
        ["build", "--binary", "--dry-run", "--no-auto-install"],
        cwd=project,
        env=env,
        expect="nonzero",
    )
    contains(proc.stderr, "bundler `pyinstaller` is not installed")
    contains(proc.stderr, "--no-auto-install")
    # Invalid CC for Nuitka.
    proc = h.run(
        ["build", "--binary", "--dry-run", "--backend", "nuitka"],
        cwd=project,
        env=h.env(PYSPACE_OFFLINE="1", PYSPACE_NO_GITIGNORE="1", CC="definitely-no-compiler"),
        expect="nonzero",
    )
    contains(proc.stderr, "CC is set to")
    # Output safety errors.
    proc = h.run(["build", "--binary", "--dry-run", "--output", "."], cwd=project, env=env, expect="nonzero")
    contains(proc.stderr, "project root")
    proc = h.run(["build", "--binary", "--dry-run", "--output", ".."], cwd=project, env=env, expect="nonzero")
    contains(proc.stderr, "ancestor of the project")
    proc = h.run(["build", "--binary", "--dry-run", "--output", ""], cwd=project, env=env, expect="nonzero")
    contains(proc.stderr, "--output")
    # Clean validation: protected source dir, missing marker, unrelated entry.
    proc = h.run(
        ["build", "--binary", "--dry-run", "--clean", "--output", "src"],
        cwd=project,
        env=env,
        expect="nonzero",
    )
    contains(proc.stderr, "refusing to clean unsafe output directory")
    out_dir = project / "dist" / "binaries"
    write(out_dir / "notes.txt", "keep me")
    before_clean_fail = snapshot(project)
    proc = h.run(["build", "--binary", "--dry-run", "--clean"], cwd=project, env=env, expect="nonzero")
    contains(proc.stderr, "missing .pyspace-binary-output")
    assert_unchanged(before_clean_fail, snapshot(project), "clean missing marker refusal")
    write(out_dir / ".pyspace-binary-output", "managed\n")
    before_clean_fail = snapshot(project)
    proc = h.run(["build", "--binary", "--dry-run", "--clean"], cwd=project, env=env, expect="nonzero")
    contains(proc.stderr, "unrelated entry `notes.txt`")
    assert_unchanged(before_clean_fail, snapshot(project), "clean unrelated entry refusal")
    # Valid clean dry-run shows plan and does not delete.
    clean_dir = h.workdir("binary-clean-ok")
    write(clean_dir / "pyproject.toml", '[project]\nname = "my-bin"\nversion = "1.2.3"\n')
    write(clean_dir / "src" / "main.py", "print('x')\n")
    write(clean_dir / "dist" / "binaries" / ".pyspace-binary-output", "managed\n")
    write(clean_dir / "dist" / "binaries" / "old.txt", "x")
    before_clean = snapshot(clean_dir)
    # old.txt is unrelated; remove it to make a valid pyspace output dir.
    (clean_dir / "dist" / "binaries" / "old.txt").unlink()
    before_clean = snapshot(clean_dir)
    out = h.run(["build", "--binary", "--dry-run", "--clean"], cwd=clean_dir, env=env).stdout
    contains(out, f"clean: would remove {clean_dir / 'dist' / 'binaries'}")
    assert_unchanged(before_clean, snapshot(clean_dir), "valid clean dry-run")

    # Execution: fake venv + platform-specific fake bundler.
    if not h.is_windows:
        fake_venv = project / ".venv"
        (fake_venv / "bin").mkdir(parents=True)
        write(fake_venv / "pyvenv.cfg", "home = /usr/bin\n")
        fake_python = fake_venv / "bin" / "python"
        write(fake_python, "#!/bin/sh\nexit 0\n")
        fake_python.chmod(0o755)
        bundler = fake_venv / "bin" / "pyinstaller"
        write(
            bundler,
            "#!/bin/sh\n"
            "name=''; dist=''; mode='onedir'\n"
            "while [ $# -gt 0 ]; do\n"
            "  case \"$1\" in\n"
            "    --name) name=$2; shift 2 ;;\n"
            "    --distpath) dist=$2; shift 2 ;;\n"
            "    --onefile) mode='onefile'; shift ;;\n"
            "    --onedir) mode='onedir'; shift ;;\n"
            "    *) shift ;;\n"
            "  esac\n"
            "done\n"
            "if [ \"$mode\" = 'onefile' ]; then\n"
            "  printf '#!/bin/sh\\necho fake\\n' > \"$dist/$name\"\n"
            "  chmod +x \"$dist/$name\"\n"
            "else\n"
            "  mkdir -p \"$dist/$name\"\n"
            "  printf '#!/bin/sh\\necho fake\\n' > \"$dist/$name/$name\"\n"
            "  chmod +x \"$dist/$name/$name\"\n"
            "fi\n",
        )
        bundler.chmod(0o755)
        out = h.run(
            ["build", "--binary", "--archive", "--checksum"],
            cwd=project,
            env=env,
        ).stdout
        artifact = out_dir / "my-bin-1.2.3" / "my-bin-1.2.3"
        archive = out_dir / "my-bin-1.2.3.tar.gz"
        sums = out_dir / "SHA256SUMS"
        check(artifact.is_file(), f"fake bundler artifact missing: {out}")
        check(archive.is_file(), f"archive missing: {out}")
        check(sums.is_file(), f"SHA256SUMS missing: {out}")
        contains(out, f"+ {out_dir / 'my-bin-1.2.3'}")
        contains(out, f"+ {archive}  sha256:")
        contains(out, f"+ {sums}")
        contains(sums.read_text(encoding="utf-8"), archive.name)
        # Onefile mode execution.
        out = h.run(
            ["build", "--binary", "--mode", "onefile", "--output", "onefile-out"],
            cwd=project,
            env=env,
        ).stdout
        one = project / "onefile-out" / "my-bin-1.2.3"
        check(one.is_file(), f"onefile artifact missing: {out}")
        contains(out, f"+ {one}")
        # Second build with clean removes previous output.
        out = h.run(
            ["build", "--binary", "--mode", "onefile", "--clean", "--output", "onefile-out"],
            cwd=project,
            env=env,
        ).stdout
        check(one.is_file(), "clean rebuild did not produce artifact")
    else:
        # Windows can validate plan with a dummy bundler file, but executing a
        # real PE bundler shim is not feasible with stdlib-only fixtures.
        fake_venv = project / ".venv"
        (fake_venv / "Scripts").mkdir(parents=True)
        write(fake_venv / "pyvenv.cfg", "home = C:\\\\Python\n")
        write(fake_venv / "Scripts" / "python.exe", b"MZ")
        write(fake_venv / "Scripts" / "pyinstaller.exe", b"MZ")
        out = h.run(["build", "--binary", "--dry-run"], cwd=project, env=env).stdout
        contains(out, "installer: none (pyinstaller already installed)")
        h.skip("binary build execution", "Windows requires a real PE bundler executable")


def test_self_update(h: Harness) -> None:
    server = h.server()
    host_target = {
        ("linux", "x86_64"): "x86_64-unknown-linux-gnu",
        ("linux", "aarch64"): "aarch64-unknown-linux-gnu",
        ("darwin", "x86_64"): "x86_64-apple-darwin",
        ("darwin", "arm64"): "aarch64-apple-darwin",
        ("win32", "x86_64"): "x86_64-pc-windows-msvc",
        ("win32", "AMD64"): "x86_64-pc-windows-msvc",
    }.get((sys.platform, platform.machine()))
    if host_target is None:
        h.skip("self-update apply", f"unsupported test host {sys.platform}/{platform.machine()}")
        host_target = "x86_64-unknown-linux-gnu"
    current_version = h.run(["--version"]).stdout.strip().split()[-1]
    major = int(current_version.split(".")[0])
    newer_version = f"{major + 1}.0.0"
    rc_version = f"{major + 1}.1.0-rc1"
    draft_version = f"{major + 2}.0.0"
    older_version = "0.0.1"

    def make_archive(target: str, payload: bytes) -> tuple[str, bytes]:
        ext = "zip" if "windows" in target else "tar.gz"
        name = f"pyspace-{target}.{ext}"
        if ext == "zip":
            buf = io.BytesIO()
            with zipfile.ZipFile(buf, "w", zipfile.ZIP_DEFLATED) as zf:
                zf.writestr("pyspace.exe", payload)
            return name, buf.getvalue()
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as tf:
            info = tarfile.TarInfo("pyspace")
            info.size = len(payload)
            info.mode = 0o755
            tf.addfile(info, io.BytesIO(payload))
        return name, buf.getvalue()

    def build_release(version: str, target: str = host_target, *, draft=False, prerelease=False, tag_prefix="v", with_checksum=True, checksum_name="SHA256SUMS", corrupt_checksum=False):
        tag = tag_prefix + version
        asset_name, archive = make_archive(target, b"#!/bin/sh\necho new pyspace\n")
        digest = sha256_bytes(archive)
        if corrupt_checksum:
            digest = "0" * 64
        assets = [{"name": asset_name, "browser_download_url": server.url(f"/assets/{tag}/{asset_name}")}]
        server.files[f"{tag}/{asset_name}"] = archive
        if with_checksum:
            sums = f"{digest}  {asset_name}\n"
            server.files[f"{tag}/{checksum_name}"] = sums.encode()
            assets.append(
                {
                    "name": checksum_name,
                    "browser_download_url": server.url(f"/assets/{tag}/{checksum_name}"),
                }
            )
        return {
            "tag_name": tag,
            "draft": draft,
            "prerelease": prerelease,
            "assets": assets,
        }

    state = {"releases": [], "etag": '"rel-v1"', "requests": 0, "last_if_none_match": None}

    def releases_route(handler, method, path, body):
        state["requests"] += 1
        inm = handler.headers.get("If-None-Match")
        state["last_if_none_match"] = inm
        if inm == state["etag"]:
            return 304, {"ETag": state["etag"]}, b""
        return 200, {"Content-Type": "application/json", "ETag": state["etag"]}, json.dumps(state["releases"])

    def asset_route(handler, method, path, body):
        key = path.removeprefix("/assets/")
        data = server.files.get(key)
        if data is None:
            return 404, {"Content-Type": "text/plain"}, b"missing"
        return 200, {"Content-Type": "application/octet-stream"}, data

    server.routes["/releases"] = releases_route
    server.routes["/assets"] = asset_route

    # Dynamic asset paths need lookup wiring.
    old_lookup = server.lookup
    server.lookup = lambda path: asset_route if path.startswith("/assets/") else old_lookup(path)

    api_url = server.url("/releases")
    cache = h.workdir("update-cache")
    env = h.env(
        PYSPACE_OFFLINE=None,
        PYSPACE_CACHE_DIR=cache,
        PYSPACE_UPDATE_API_URL=api_url,
        PYSPACE_UPDATE_TTL_SECS="300",
    )
    # Host binary copy (avoid managed-install detection in repo path).
    bin_dir = h.workdir("update-bin")
    exe_name = "pyspace.exe" if h.is_windows else "pyspace"
    exe = bin_dir / exe_name
    shutil.copy2(h.binary, exe)
    if not h.is_windows:
        exe.chmod(exe.stat().st_mode | stat.S_IXUSR)

    def run_update(args: list[str], *, env_override=None, expect=0, cwd=None):
        proc = subprocess.run(
            [str(exe)] + args,
            cwd=str(cwd or bin_dir),
            env=env_override if env_override is not None else env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            timeout=120,
        )
        combined = proc.stdout + proc.stderr
        if "panicked at" in combined or "thread 'main' panicked" in combined:
            raise Failure(f"Rust panic in self-update: {combined}")
        if expect == "nonzero" and proc.returncode == 0:
            raise Failure(f"expected nonzero self-update {args}: {combined}")
        if expect == 0 and proc.returncode != 0:
            raise Failure(f"self-update {args} failed ({proc.returncode}): {combined}")
        return proc

    original_binary = exe.read_bytes()
    # Dry-run/check with stable + rc selection, drafts ignored.
    state["releases"] = [
        build_release(older_version),
        build_release(newer_version),
        build_release(rc_version, prerelease=True),
        build_release(draft_version, draft=True),
    ]
    out = run_update(["self", "update", "--check"]).stdout
    contains(out, f"current: {current_version}")
    contains(out, f"latest: {newer_version} (stable)")
    contains(out, f"target: {host_target}")
    contains(out, f"Update available: {current_version} -> {newer_version}")
    out = run_update(["update", "--check", "--channel", "rc"]).stdout
    contains(out, f"latest: {rc_version} (rc)")
    out = run_update(["self", "update", "--check", "--target", "x86_64-unknown-linux-gnu"]).stdout
    contains(out, "target: x86_64-unknown-linux-gnu")
    out = run_update(["self", "update", "--check"]).stdout
    contains(out, "Using cached update metadata.")
    # Dry run fields.
    out = run_update(["self", "update", "--dry-run"]).stdout
    contains(out, f"current: {current_version}")
    contains(out, f"latest: {newer_version} (stable)")
    contains(out, f"asset: pyspace-{host_target}." + ("zip" if "windows" in host_target else "tar.gz"))
    contains(out, "download: ")
    contains(out, "checksum: SHA256SUMS (")
    contains(out, f"binary: {exe}")
    contains(out, "replacement: ")
    contains(out, "dry run: no files downloaded or modified")
    check(exe.read_bytes() == original_binary, "self-update check/dry-run modified the binary")
    # Up-to-date release prints up to date.
    state["releases"] = [build_release(current_version)]
    state["etag"] = '"rel-v2"'
    fresh_env = h.env(
        PYSPACE_OFFLINE=None,
        PYSPACE_CACHE_DIR=h.workdir("update-cache-fresh"),
        PYSPACE_UPDATE_API_URL=api_url,
        PYSPACE_UPDATE_TTL_SECS="300",
    )
    out = run_update(["self", "update", "--check"], env_override=fresh_env).stdout
    contains(out, f"pyspace {current_version} is up to date")
    out = run_update(["self", "update"], env_override=fresh_env).stdout
    contains(out, f"pyspace {current_version} is up to date (latest: {current_version})")
    # Newer current than latest.
    state["releases"] = [build_release(older_version)]
    state["etag"] = '"rel-v3"'
    older_env = h.env(
        PYSPACE_OFFLINE=None,
        PYSPACE_CACHE_DIR=h.workdir("update-cache-older"),
        PYSPACE_UPDATE_API_URL=api_url,
        PYSPACE_UPDATE_TTL_SECS="300",
    )
    out = run_update(["self", "update", "--check"], env_override=older_env).stdout
    contains(out, f"is newer than the latest stable release ({older_version}); no update needed")
    # No releases / invalid target / target apply refusal / offline cache missing.
    state["releases"] = []
    state["etag"] = '"rel-empty"'
    empty_env = h.env(
        PYSPACE_OFFLINE=None,
        PYSPACE_CACHE_DIR=h.workdir("update-cache-empty"),
        PYSPACE_UPDATE_API_URL=api_url,
        PYSPACE_UPDATE_TTL_SECS="300",
    )
    proc = run_update(["self", "update", "--check"], env_override=empty_env, expect="nonzero")
    contains(proc.stderr, "no releases found for channel `stable`")
    proc = run_update(["self", "update", "--check", "--target", "bad/target"], expect="nonzero")
    contains(proc.stderr, "invalid target triple")
    proc = run_update(["self", "update", "--target", host_target], expect="nonzero")
    contains(proc.stderr, "--target is only supported with --check or --dry-run")
    offline_missing_env = h.env(
        PYSPACE_OFFLINE="1",
        PYSPACE_CACHE_DIR=h.workdir("update-cache-missing"),
        PYSPACE_UPDATE_API_URL=api_url,
    )
    proc = run_update(["self", "update", "--check", "--offline"], env_override=offline_missing_env, expect="nonzero")
    contains(proc.stderr, "offline mode: no cached update metadata at")
    # Managed install refusal unless --force.
    managed_dir = h.workdir("managed-install") / ".cargo" / "bin"
    managed_dir.mkdir(parents=True)
    managed_exe = managed_dir / exe_name
    shutil.copy2(h.binary, managed_exe)
    if not h.is_windows:
        managed_exe.chmod(managed_exe.stat().st_mode | stat.S_IXUSR)
    proc = subprocess.run(
        [str(managed_exe), "self", "update", "--check"],
        cwd=str(managed_dir),
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
    )
    check(proc.returncode != 0, "managed install was not refused")
    contains(proc.stderr, "pyspace is installed via Cargo at")
    contains(proc.stderr, "cargo install")
    contains(proc.stderr, "--force")
    # Offline cached metadata + offline apply refusal.
    state["releases"] = [build_release(newer_version)]
    state["etag"] = '"rel-v4"'
    offline_cache = h.workdir("update-cache-offline")
    online_env = h.env(
        PYSPACE_OFFLINE=None,
        PYSPACE_CACHE_DIR=offline_cache,
        PYSPACE_UPDATE_API_URL=api_url,
        PYSPACE_UPDATE_TTL_SECS="300",
    )
    run_update(["self", "update", "--check"], env_override=online_env)
    meta = json.loads((offline_cache / "self-update" / "releases.meta.json").read_text(encoding="utf-8"))
    check(meta.get("url") == api_url, f"update cache meta url mismatch: {meta}")
    check("etag" in meta and "last_checked" in meta, f"update cache meta fields: {meta}")
    check((offline_cache / "self-update" / "releases.json").is_file(), "update cache body missing")
    offline_cached_env = h.env(
        PYSPACE_OFFLINE="1",
        PYSPACE_CACHE_DIR=offline_cache,
        PYSPACE_UPDATE_API_URL=api_url,
    )
    out = run_update(["self", "update", "--check", "--offline"], env_override=offline_cached_env).stdout
    contains(out, "Using cached update metadata (offline).")
    contains(out, f"Update available: {current_version} -> {newer_version}")
    before_offline = exe.read_bytes()
    proc = run_update(["self", "update", "--offline"], env_override=offline_cached_env, expect="nonzero")
    contains(proc.stdout, f"Update available: {current_version} -> {newer_version}")
    contains(proc.stderr, f"offline mode: cached latest release is {newer_version}")
    check(exe.read_bytes() == before_offline, "offline update modified binary")
    # ETag 304 revalidation with TTL=0.
    state["last_if_none_match"] = None
    reval_env = h.env(
        PYSPACE_OFFLINE=None,
        PYSPACE_CACHE_DIR=offline_cache,
        PYSPACE_UPDATE_API_URL=api_url,
        PYSPACE_UPDATE_TTL_SECS="0",
    )
    out = run_update(["self", "update", "--check"], env_override=reval_env).stdout
    contains(out, "Using cached update metadata.")
    check(state["last_if_none_match"] == state["etag"], f"missing If-None-Match: {state['last_if_none_match']}")
    # Missing asset / missing checksum / checksum mismatch.
    state["releases"] = [
        {
            "tag_name": f"v{newer_version}",
            "draft": False,
            "prerelease": False,
            "assets": [],
        }
    ]
    state["etag"] = '"rel-noassets"'
    noassets_env = h.env(
        PYSPACE_OFFLINE=None,
        PYSPACE_CACHE_DIR=h.workdir("update-cache-noassets"),
        PYSPACE_UPDATE_API_URL=api_url,
        PYSPACE_UPDATE_TTL_SECS="300",
    )
    proc = run_update(["self", "update", "--dry-run"], env_override=noassets_env, expect="nonzero")
    contains(proc.stderr, "release asset")
    contains(proc.stderr, "is missing for target")
    state["releases"] = [build_release(newer_version, with_checksum=False)]
    state["etag"] = '"rel-nosum"'
    nosum_env = h.env(
        PYSPACE_OFFLINE=None,
        PYSPACE_CACHE_DIR=h.workdir("update-cache-nosum"),
        PYSPACE_UPDATE_API_URL=api_url,
        PYSPACE_UPDATE_TTL_SECS="300",
    )
    proc = run_update(["self", "update", "--dry-run"], env_override=nosum_env, expect="nonzero")
    contains(proc.stderr, "missing a SHA-256 checksum")
    state["releases"] = [build_release(newer_version, corrupt_checksum=True)]
    state["etag"] = '"rel-badsum"'
    badsum_env = h.env(
        PYSPACE_OFFLINE=None,
        PYSPACE_CACHE_DIR=h.workdir("update-cache-badsum"),
        PYSPACE_UPDATE_API_URL=api_url,
        PYSPACE_UPDATE_TTL_SECS="300",
    )
    before_bad = exe.read_bytes()
    proc = run_update(["self", "update"], env_override=badsum_env, expect="nonzero")
    contains(proc.stderr, "SHA-256 mismatch")
    check(exe.read_bytes() == before_bad, "checksum mismatch modified binary")
    # Successful apply on Unix (real swap). Windows swap helper is skipped.
    if not h.is_windows:
        state["releases"] = [build_release(newer_version)]
        state["etag"] = '"rel-apply"'
        apply_cache = h.workdir("update-cache-apply")
        apply_env = h.env(
            PYSPACE_OFFLINE=None,
            PYSPACE_CACHE_DIR=apply_cache,
            PYSPACE_UPDATE_API_URL=api_url,
            PYSPACE_UPDATE_TTL_SECS="300",
        )
        out = run_update(["self", "update"], env_override=apply_env).stdout
        contains(out, f"Updated pyspace from {current_version} to {newer_version}.")
        check(exe.read_bytes() == b"#!/bin/sh\necho new pyspace\n", "binary was not replaced with archive payload")
        # Restore the real pyspace binary before testing --force re-apply.
        shutil.copy2(h.binary, exe)
        exe.chmod(exe.stat().st_mode | stat.S_IXUSR)
        # Re-apply same version with --force.
        state["releases"] = [build_release(current_version)]
        state["etag"] = '"rel-force"'
        force_env = h.env(
            PYSPACE_OFFLINE=None,
            PYSPACE_CACHE_DIR=h.workdir("update-cache-force"),
            PYSPACE_UPDATE_API_URL=api_url,
            PYSPACE_UPDATE_TTL_SECS="300",
        )
        out = run_update(["self", "update", "--force"], env_override=force_env).stdout
        contains(out, f"Re-applying pyspace {current_version} (--force).")
        contains(out, f"Updated pyspace from {current_version} to {current_version}.")
    else:
        h.skip("self-update apply", "Windows binary swap helper is not exercised by stdlib fixtures")


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------


def main() -> int:
    parser = argparse.ArgumentParser(description="pyspace feature CLI test matrix")
    parser.add_argument("--binary", required=True, help="path to compiled pyspace binary")
    args = parser.parse_args()
    binary = Path(args.binary)
    if not binary.is_file() and os.name == "nt" and not binary.suffix:
        exe_candidate = binary.with_name(binary.name + ".exe")
        if exe_candidate.is_file():
            binary = exe_candidate
    if not binary.is_file():
        print(f"error: binary not found: {binary}", file=sys.stderr)
        return 2

    h = Harness(binary)
    tests = [
        ("help/version/completions", lambda: test_help_version_completions(h)),
        ("completions", lambda: test_completions(h)),
        ("init/show/manifest", lambda: test_init_show_manifest(h)),
        ("python/which", lambda: test_python_and_which(h)),
        ("cache", lambda: test_cache_commands(h)),
        ("project/index lifecycle", lambda: test_project_index_lifecycle(h)),
        ("gitignore registry", lambda: test_gitignore_registry(h)),
        ("build/publish", lambda: test_publish_and_build(h)),
        ("binary build", lambda: test_binary_build(h)),
        ("self update", lambda: test_self_update(h)),
    ]
    try:
        for name, fn in tests:
            try:
                h.test(name, fn)
            except Failure as exc:
                print(f"[ FAIL ] {name}: {exc}", file=sys.stderr)
                return 1
            except Exception:
                print(f"[ FAIL ] {name}: unexpected error", file=sys.stderr)
                traceback.print_exc()
                return 1
    finally:
        h.cleanup()

    print(f"\nPassed {len(h.passed)} test groups.")
    if h.skipped:
        print("\nSkipped platform-specific checks:")
        for item in h.skipped:
            print(f"  - {item}")
    print("\nOffline/platform gaps (not faked):")
    print("  - Live public network operations (public index, PyPI/TestPyPI uploads, GitHub")
    print("    release downloads) are replaced by loopback-only mock servers.")
    print("  - `pyspace python install <spec>` success path downloads from a hard-coded")
    print("    GitHub API URL and is not exercised; only spec validation/error paths are tested.")
    print("  - Real bundler installation through pip/uv is not exercised offline; binary build")
    print("    tests use plan/validation checks plus fake bundler execution.")
    print("  - Windows binary build execution and self-update apply are skipped because a")
    print("    stdlib-only PE executable shim is unavailable; dry-run/check paths are covered.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
