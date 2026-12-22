use std::process::Command;

fn pyspace() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pyspace"))
}

#[test]
fn init_then_show_roundtrip() {
    let dir = tempfile::tempdir().unwrap();

    let out = pyspace()
        .args(["init", "my-cli-proj"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("pyproject.toml").exists());
    assert!(dir.path().join(".python-version").exists());

    let out = pyspace()
        .args(["show"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("name: my-cli-proj"));
}

#[test]
fn show_discovers_project_from_nested_dir() {
    let dir = tempfile::tempdir().unwrap();
    pyspace()
        .args(["init", "nested-proj"])
        .current_dir(dir.path())
        .output()
        .unwrap();

    let nested = dir.path().join("a/b/c");
    std::fs::create_dir_all(&nested).unwrap();
    let out = pyspace()
        .args(["show"])
        .current_dir(&nested)
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("name: nested-proj"));
}

#[test]
fn show_errors_outside_project() {
    let dir = tempfile::tempdir().unwrap();
    let out = pyspace()
        .args(["show"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("pyproject.toml"), "stderr: {stderr}");
}

#[test]
fn init_refuses_existing_manifest() {
    let dir = tempfile::tempdir().unwrap();
    pyspace()
        .args(["init", "first"])
        .current_dir(dir.path())
        .output()
        .unwrap();

    let out = pyspace()
        .args(["init", "second"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn help_lists_all_commands() {
    let out = pyspace().arg("--help").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    for cmd in [
        "init",
        "add",
        "remove",
        "sync",
        "run",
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
        "tool",
    ] {
        assert!(stdout.contains(cmd), "missing {cmd} in help");
    }
}

#[test]
fn help_subcommand_matches_help_flag() {
    let commands = [
        "init",
        "add",
        "remove",
        "sync",
        "run",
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
        "tool",
    ];
    for cmd in commands {
        let via_help = pyspace().args(["help", cmd]).output().unwrap();
        let via_flag = pyspace().args([cmd, "--help"]).output().unwrap();
        assert!(via_help.status.success(), "`help {cmd}` failed");
        assert!(via_flag.status.success(), "`{cmd} --help` failed");
        assert_eq!(
            via_help.stdout, via_flag.stdout,
            "`help {cmd}` and `{cmd} --help` differ"
        );
        let text = String::from_utf8_lossy(&via_flag.stdout);
        assert!(
            text.contains(&format!("Usage: pyspace {cmd}")),
            "missing usage line for {cmd}: {text}"
        );
        // Every command must have a non-empty one-line description.
        assert!(
            text.lines()
                .next()
                .is_some_and(|line| !line.trim().is_empty()),
            "empty about text for {cmd}"
        );
    }
}

#[test]
fn nested_help_forms_work() {
    for (via_help, via_flag) in [
        (
            vec!["help", "python", "install"],
            vec!["python", "install", "--help"],
        ),
        (
            vec!["python", "help", "use"],
            vec!["python", "use", "--help"],
        ),
        (
            vec!["help", "cache", "clean"],
            vec!["cache", "clean", "--help"],
        ),
        (
            vec!["cache", "help", "status"],
            vec!["cache", "status", "--help"],
        ),
        (vec!["help", "cache", "dir"], vec!["cache", "dir", "--help"]),
        (
            vec!["cache", "help", "prune"],
            vec!["cache", "prune", "--help"],
        ),
    ] {
        let a = pyspace().args(&via_help).output().unwrap();
        let b = pyspace().args(&via_flag).output().unwrap();
        assert!(a.status.success(), "{via_help:?} failed");
        assert_eq!(a.stdout, b.stdout, "{via_help:?} and {via_flag:?} differ");
    }
}

#[test]
fn version_flag_matches_package_version() {
    for flag in ["--version", "-V"] {
        let out = pyspace().arg(flag).output().unwrap();
        assert!(out.status.success());
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(
            stdout.contains(env!("CARGO_PKG_VERSION")),
            "{flag} did not report the package version: {stdout}"
        );
    }
}

#[test]
fn export_defaults_to_stdout_and_output_writes_file() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[project]\nname = \"exp-proj\"\nversion = \"0.1.0\"\ndependencies = [\"demo==1.2.3\"]\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("pyspace.lock"),
        "version = 1\n\n[[package]]\nname = \"demo\"\nversion = \"1.2.3\"\n",
    )
    .unwrap();

    let out = pyspace()
        .arg("export")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("demo==1.2.3"), "stdout: {stdout}");
    assert!(!dir.path().join("requirements.txt").exists());

    let out = pyspace()
        .args(["export", "-o", "reqs.txt"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let written = std::fs::read_to_string(dir.path().join("reqs.txt")).unwrap();
    assert!(written.contains("demo==1.2.3"));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Wrote"));
}

#[test]
fn sync_dry_run_does_not_create_venv_or_gitignore() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[project]\nname = \"dry-proj\"\nversion = \"0.1.0\"\ndependencies = []\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("pyspace.lock"),
        "version = 1\n\n[[package]]\nname = \"demo\"\nversion = \"1.2.3\"\n",
    )
    .unwrap();

    let out = pyspace()
        .args(["sync", "--dry-run"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!dir.path().join(".venv").exists());
    assert!(!dir.path().join(".gitignore").exists());
}

#[test]
fn init_creates_managed_gitignore_in_git_repo() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join(".git")).unwrap();
    let out = pyspace()
        .args(["init", "git-proj"])
        .env("XDG_CONFIG_HOME", cfg.path())
        .env_remove("PYSPACE_NO_GITIGNORE")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let gitignore = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(gitignore.contains("managed by pyspace"));
    assert!(gitignore.contains(".venv/"));
}

#[test]
fn init_always_creates_managed_gitignore_on_fresh_directory() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    let out = pyspace()
        .args(["init", "fresh-proj"])
        .env("XDG_CONFIG_HOME", cfg.path())
        .env_remove("PYSPACE_NO_GITIGNORE")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let gitignore = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(gitignore.contains("managed by pyspace"));
    assert!(gitignore.contains(".venv/"));
}

#[test]
fn init_respects_gitignore_opt_out() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    let out = pyspace()
        .args(["init", "opt-out-proj"])
        .env("XDG_CONFIG_HOME", cfg.path())
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!dir.path().join(".gitignore").exists());
}

#[test]
fn add_and_remove_dry_runs_do_not_create_venv() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    let out = pyspace()
        .args(["init", "dry-proj"])
        .env("XDG_CONFIG_HOME", cfg.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = pyspace()
        .args(["add", "demo", "--dry-run"])
        .env("XDG_CONFIG_HOME", cfg.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("would add"));
    assert!(!dir.path().join(".venv").exists());

    let out = pyspace()
        .args(["remove", "not-present"])
        .env("XDG_CONFIG_HOME", cfg.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("not found in manifest"));
    assert!(!dir.path().join(".venv").exists());
}

fn write_fixture_tool(root: &std::path::Path) {
    let pkg = root.join("fixture-tool");
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("pyproject.toml"),
        r#"[project]
name = "fixture-tool"
version = "0.1.0"
dependencies = []

[build-system]
requires = []
build-backend = "backend"
backend-path = ["."]
"#,
    )
    .unwrap();
    std::fs::write(
        pkg.join("backend.py"),
        r#"import os
import zipfile


def build_wheel(wheel_directory, config_settings=None, metadata_directory=None):
    name = "fixture_tool-0.1.0-py3-none-any.whl"
    path = os.path.join(wheel_directory, name)
    with zipfile.ZipFile(path, "w") as z:
        z.writestr(
            "fixture_tool/__init__.py",
            "def main():\n    import sys\n    print('fixture-tool-ok', *sys.argv[1:])\n",
        )
        z.writestr(
            "fixture_tool-0.1.0.dist-info/METADATA",
            "Metadata-Version: 2.1\nName: fixture-tool\nVersion: 0.1.0\n",
        )
        z.writestr(
            "fixture_tool-0.1.0.dist-info/WHEEL",
            "Wheel-Version: 1.0\nGenerator: test\nRoot-Is-Purelib: true\nTag: py3-none-any\n",
        )
        z.writestr(
            "fixture_tool-0.1.0.dist-info/entry_points.txt",
            "[console_scripts]\nfixture-tool = fixture_tool:main\n",
        )
    return name
"#,
    )
    .unwrap();
}

#[test]
fn run_pep723_script_uses_cached_ephemeral_env_offline() {
    let dir = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let script = dir.path().join("script.py");
    std::fs::write(
        &script,
        r#"# /// script
# requires-python = ">=3.8"
# dependencies = []
# ///
import sys
print("prefix=" + sys.prefix)
print("args=" + ",".join(sys.argv[1:]))
"#,
    )
    .unwrap();

    let first = pyspace()
        .args(["run", script.to_str().unwrap(), "one", "two"])
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("PYSPACE_OFFLINE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let stdout = String::from_utf8_lossy(&first.stdout);
    assert!(stdout.contains("args=one,two"), "stdout: {stdout}");
    let prefix_line = stdout
        .lines()
        .find_map(|l| l.strip_prefix("prefix="))
        .expect("prefix line");
    assert!(
        prefix_line.contains("/envs/"),
        "expected ephemeral env prefix, got {prefix_line}"
    );

    // Second run reuses the same cached environment (no network, same prefix).
    let second = pyspace()
        .args(["run", script.to_str().unwrap(), "three"])
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("PYSPACE_OFFLINE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        second.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let stdout2 = String::from_utf8_lossy(&second.stdout);
    assert!(
        stdout2.contains(&format!("prefix={prefix_line}")),
        "stdout: {stdout2}"
    );
    assert!(stdout2.contains("args=three"), "stdout: {stdout2}");
}

#[test]
fn run_with_and_tool_run_use_ephemeral_env_without_touching_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let manifest = "[project]\nname = \"proj\"\nversion = \"0.1.0\"\ndependencies = []\n";
    std::fs::write(dir.path().join("pyproject.toml"), manifest).unwrap();
    write_fixture_tool(dir.path());

    let with_out = pyspace()
        .args([
            "run",
            "--with",
            "./fixture-tool",
            "python",
            "-c",
            "import fixture_tool; print('with-ok', fixture_tool.__name__)",
        ])
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("PYSPACE_OFFLINE", "1")
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        with_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&with_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&with_out.stdout).contains("with-ok fixture_tool"),
        "stdout: {}",
        String::from_utf8_lossy(&with_out.stdout)
    );

    let tool_out = pyspace()
        .args(["tool", "run", "./fixture-tool", "hello", "world"])
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("PYSPACE_OFFLINE", "1")
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        tool_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&tool_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&tool_out.stdout).contains("fixture-tool-ok hello world"),
        "stdout: {}",
        String::from_utf8_lossy(&tool_out.stdout)
    );

    // Ephemeral runs must not mutate the project manifest or write a lockfile.
    assert_eq!(
        std::fs::read_to_string(dir.path().join("pyproject.toml")).unwrap(),
        manifest
    );
    assert!(!dir.path().join("pyspace.lock").exists());
    assert!(!dir.path().join(".venv").exists());
}

fn write_local_pkg(base: &std::path::Path, name: &str) {
    let pkg = base.join(name);
    std::fs::create_dir_all(&pkg).unwrap();
    std::fs::write(
        pkg.join("pyproject.toml"),
        format!("[project]\nname = \"{name}\"\nversion = \"0.1.0\"\ndependencies = []\n"),
    )
    .unwrap();
}

#[test]
fn lock_check_and_offline_work_without_rewriting() {
    let base = tempfile::tempdir().unwrap();
    let proj = base.path().join("proj");
    let cache = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(&proj).unwrap();
    write_local_pkg(base.path(), "localpkg");
    let manifest = "[project]\nname = \"lock-check-proj\"\nversion = \"0.1.0\"\nrequires-python = \">=3.9\"\ndependencies = [\"localpkg @ file:../localpkg\"]\n";
    std::fs::write(proj.join("pyproject.toml"), manifest).unwrap();

    // Missing lock: --check fails and does not create one.
    let out = pyspace()
        .args(["lock", "--check", "--offline"])
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(&proj)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing") || stderr.contains("No such file"),
        "{stderr}"
    );
    assert!(!proj.join("pyspace.lock").exists());

    // Create the lock offline using only local source metadata.
    let out = pyspace()
        .args(["lock", "--offline"])
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(&proj)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lock_before = std::fs::read_to_string(proj.join("pyspace.lock")).unwrap();
    assert!(lock_before.contains("localpkg"), "{lock_before}");

    // Fresh lock: --check succeeds and leaves the file byte-identical.
    let out = pyspace()
        .args(["lock", "--check", "--offline"])
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(&proj)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("up to date"));
    assert_eq!(
        std::fs::read_to_string(proj.join("pyspace.lock")).unwrap(),
        lock_before
    );

    // Stale lock (manifest requires-python changed): --check fails and
    // does not rewrite the lockfile.
    std::fs::write(
        proj.join("pyproject.toml"),
        manifest.replace(">=3.9", ">=3.10"),
    )
    .unwrap();
    let out = pyspace()
        .args(["lock", "--check", "--offline"])
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(&proj)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("out of date"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(proj.join("pyspace.lock")).unwrap(),
        lock_before
    );

    // sync accepts --offline and works from the lock without network.
    let out = pyspace()
        .args(["sync", "--dry-run", "--offline"])
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(&proj)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("localpkg"),
        "stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn export_hashes_and_dependency_group_selection() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        r#"[project]
name = "groups-cli-proj"
version = "0.1.0"
dependencies = ["base"]

[dependency-groups]
dev = ["devdep"]
docs = ["docsdep", { include-group = "lint" }]
lint = ["lintdep"]
"#,
    )
    .unwrap();
    std::fs::write(
        dir.path().join("pyspace.lock"),
        r#"version = 1

[[package]]
name = "base"
version = "1.0.0"

[[package.files]]
filename = "base-1.0.0-py3-none-any.whl"
url = "https://example.invalid/base.whl"
sha256 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
packagetype = "bdist_wheel"

[[package.files]]
filename = "base-1.0.0.tar.gz"
url = "https://example.invalid/base.tar.gz"
sha256 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
packagetype = "sdist"

[[package]]
name = "devdep"
version = "2.0.0"

[[package]]
name = "docsdep"
version = "3.0.0"

[[package]]
name = "lintdep"
version = "4.0.0"
"#,
    )
    .unwrap();

    // Default export remains plain and excludes dev/other groups.
    let out = pyspace()
        .arg("export")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base==1.0.0"), "{stdout}");
    assert!(!stdout.contains("devdep"), "{stdout}");
    assert!(!stdout.contains("--hash"), "{stdout}");

    // --hashes emits pip-compatible sha256 lines for all locked files.
    let out = pyspace()
        .args(["export", "--hashes"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base==1.0.0 \\"), "{stdout}");
    assert!(stdout.contains("--hash=sha256:aaaa"), "stdout: {stdout}");
    assert!(stdout.contains("--hash=sha256:bbbb"), "stdout: {stdout}");
    // --no-hashes restores plain pins (and overrides an earlier --hashes).
    let out = pyspace()
        .args(["export", "--hashes", "--no-hashes"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base==1.0.0\n"), "{stdout}");
    assert!(!stdout.contains("--hash"), "{stdout}");

    // --with-dev includes the dev group; --group docs resolves includes.
    let out = pyspace()
        .args(["export", "--with-dev"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("devdep==2.0.0"), "{stdout}");
    assert!(!stdout.contains("docsdep"), "{stdout}");

    let out = pyspace()
        .args(["export", "--group", "docs"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base==1.0.0"), "{stdout}");
    assert!(stdout.contains("docsdep==3.0.0"), "{stdout}");
    assert!(stdout.contains("lintdep==4.0.0"), "{stdout}");
    assert!(!stdout.contains("devdep"), "{stdout}");

    let out = pyspace()
        .args(["export", "--with-dev", "--no-default-groups"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base==1.0.0"), "{stdout}");
    assert!(!stdout.contains("devdep"), "{stdout}");

    // tree honors the same group flags.
    let out = pyspace()
        .args(["tree", "--group", "docs"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base 1.0.0"), "{stdout}");
    assert!(stdout.contains("devdep 2.0.0"), "{stdout}");
    assert!(stdout.contains("docsdep 3.0.0"), "{stdout}");
    assert!(stdout.contains("lintdep 4.0.0"), "{stdout}");

    let out = pyspace()
        .args(["tree", "--no-default-groups"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base 1.0.0"), "{stdout}");
    assert!(!stdout.contains("devdep"), "{stdout}");

    // sync --dry-run selects the requested closure.
    let out = pyspace()
        .args(["sync", "--dry-run"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base == 1.0.0"), "{stdout}");
    assert!(stdout.contains("devdep == 2.0.0"), "{stdout}");
    assert!(!stdout.contains("docsdep"), "{stdout}");

    let out = pyspace()
        .args(["sync", "--dry-run", "--group", "docs"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("docsdep == 3.0.0"), "{stdout}");
    assert!(stdout.contains("lintdep == 4.0.0"), "{stdout}");

    let out = pyspace()
        .args(["sync", "--dry-run", "--no-default-groups"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("base == 1.0.0"), "{stdout}");
    assert!(!stdout.contains("devdep"), "{stdout}");

    // Unknown group is an actionable error.
    let out = pyspace()
        .args(["export", "--group", "nope"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("unknown dependency group `nope`"),
        "{stderr}"
    );
}

#[test]
fn cache_dir_and_prune_subcommands() {
    let cache = tempfile::tempdir().unwrap();
    let out = pyspace()
        .arg("cache")
        .arg("dir")
        .env("PYSPACE_CACHE_DIR", cache.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        cache.path().to_str().unwrap()
    );

    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 24 * 60 * 60);
    let stale_env = cache.path().join("envs/stale");
    std::fs::create_dir_all(&stale_env).unwrap();
    let stale_marker = stale_env.join(".pyspace-env");
    std::fs::write(&stale_marker, "key=old\n").unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(&stale_marker)
        .unwrap();
    file.set_modified(old).unwrap();

    let fresh_env = cache.path().join("envs/fresh");
    std::fs::create_dir_all(&fresh_env).unwrap();
    std::fs::write(fresh_env.join(".pyspace-env"), "key=new\n").unwrap();

    let out = pyspace()
        .arg("cache")
        .arg("prune")
        .env("PYSPACE_CACHE_DIR", cache.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Cache pruned"), "{stdout}");
    assert!(!stale_env.exists());
    assert!(fresh_env.exists());
}

#[test]
fn offline_sync_warns_about_gitignore_registry_but_continues() {
    let dir = tempfile::tempdir().unwrap();
    let cache = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[project]\nname = \"offline-gi\"\nversion = \"0.1.0\"\ndependencies = []\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("pyspace.lock"), "version = 1\n").unwrap();
    std::fs::write(dir.path().join(".gitignore"), "").unwrap();

    let out = pyspace()
        .arg("sync")
        .env("PYSPACE_OFFLINE", "1")
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("XDG_CACHE_HOME", xdg.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("warning: .gitignore package rules unavailable"),
        "{stderr}"
    );
    assert!(stderr.contains("PYSPACE_NO_GITIGNORE=1"), "{stderr}");
    // Core gitignore management still happened despite registry fallback.
    let gitignore = std::fs::read_to_string(dir.path().join(".gitignore")).unwrap();
    assert!(gitignore.contains("managed by pyspace"), "{gitignore}");

    // PYSPACE_NO_GITIGNORE=1 disables management and warnings entirely.
    let out = pyspace()
        .arg("sync")
        .env("PYSPACE_OFFLINE", "1")
        .env("PYSPACE_NO_GITIGNORE", "1")
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("XDG_CACHE_HOME", xdg.path())
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("warning:"), "{stderr}");
}
