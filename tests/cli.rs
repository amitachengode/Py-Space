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

#[test]
fn remove_dry_run_reports_dependency_group_entries() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        r#"[project]
name = "dry-group"
version = "0.1.0"
dependencies = []

[dependency-groups]
dev = ["demo>=1"]
"#,
    )
    .unwrap();

    let out = pyspace()
        .args(["remove", "demo", "--dry-run"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("would remove 1 entry"), "{stdout}");
    assert!(stdout.contains("demo>=1"), "{stdout}");
    assert!(!dir.path().join(".venv").exists());
}

#[test]
fn project_python_config_is_honored_by_venv_and_build() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        r#"[project]
name = "config-python"
version = "0.1.0"
dependencies = []

[tool.pyspace]
python = "99.99"
"#,
    )
    .unwrap();

    for command in ["venv", "build"] {
        let out = pyspace()
            .args([command])
            .env("PYSPACE_NO_GITIGNORE", "1")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{command}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("no interpreter matching `99.99`"),
            "{command}: {stderr}"
        );
    }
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
fn sync_local_source_build_cleans_scratch_directories() {
    let base = tempfile::tempdir().unwrap();
    let proj = base.path().join("proj");
    let cache = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(&proj).unwrap();
    write_fixture_tool(base.path());
    std::fs::write(
        proj.join("pyproject.toml"),
        "[project]\nname = \"local-build-proj\"\nversion = \"0.1.0\"\ndependencies = [\"fixture-tool @ file:../fixture-tool\"]\n",
    )
    .unwrap();

    let out = pyspace()
        .args(["lock", "--offline"])
        .env("PYSPACE_CACHE_DIR", cache.path())
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(&proj)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "lock stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    for attempt in 0..2 {
        let out = pyspace()
            .args(["sync", "--offline"])
            .env("PYSPACE_CACHE_DIR", cache.path())
            .env("PYSPACE_NO_GITIGNORE", "1")
            .current_dir(&proj)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "sync #{attempt} stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let build_dir = cache.path().join("build");
        if build_dir.is_dir() {
            let leaked: Vec<_> = std::fs::read_dir(&build_dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("wheel-build."))
                .collect();
            assert!(leaked.is_empty(), "leaked build scratch dirs: {leaked:?}");
        }
        // The installed console script proves the built wheel was usable.
        let run = pyspace()
            .args(["run", "fixture-tool", "ok"])
            .env("PYSPACE_CACHE_DIR", cache.path())
            .env("PYSPACE_NO_GITIGNORE", "1")
            .current_dir(&proj)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "run stderr: {}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert!(String::from_utf8_lossy(&run.stdout).contains("fixture-tool-ok ok"));
    }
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

fn write_binary_project(dir: &std::path::Path, name: &str, version: Option<&str>) {
    let mut manifest = format!("[project]\nname = \"{name}\"\n");
    if let Some(version) = version {
        manifest.push_str(&format!("version = \"{version}\"\n"));
    }
    manifest.push_str("dependencies = []\n");
    std::fs::write(dir.join("pyproject.toml"), manifest).unwrap();
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("src/main.py"),
        "import argparse\np = argparse.ArgumentParser()\np.add_argument('--version', action='version', version='demo 0.1.0')\np.parse_args()\nprint('hi')\n",
    )
    .unwrap();
}

#[test]
fn build_binary_dry_run_defaults_and_commands() {
    let dir = tempfile::tempdir().unwrap();
    write_binary_project(dir.path(), "Demo_Proj", Some("1.2.3"));

    let out = pyspace()
        .args(["build", "--binary", "--dry-run"])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("entry:"), "{stdout}");
    assert!(stdout.contains("src/main.py"), "{stdout}");
    assert!(stdout.contains("artifact: demo-proj-1.2.3"), "{stdout}");
    assert!(stdout.contains("installer:"), "{stdout}");
    assert!(stdout.contains("pip install"), "{stdout}");
    assert!(stdout.contains("pyinstaller"), "{stdout}");
    let bundler_line = stdout
        .lines()
        .find(|l| l.starts_with("bundler:"))
        .expect("bundler command line");
    for flag in [
        "--name",
        "--onedir",
        "--distpath",
        "--workpath",
        "--specpath",
        "--noconfirm",
    ] {
        assert!(
            bundler_line.contains(flag),
            "missing {flag}: {bundler_line}"
        );
    }
    assert!(bundler_line.contains("demo-proj-1.2.3"), "{bundler_line}");
    assert!(!dir.path().join(".venv").exists());
    assert!(!dir.path().join("dist").exists());
}

#[test]
fn build_binary_entry_override_and_alias() {
    let dir = tempfile::tempdir().unwrap();
    write_binary_project(dir.path(), "entry-proj", Some("0.5.0"));

    let out = pyspace()
        .args(["build", "--binary", "--dry-run", "--entry", "custom/cli.py"])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    let entry_line = stdout
        .lines()
        .find(|l| l.starts_with("entry:"))
        .expect("entry line");
    assert!(entry_line.contains("custom/cli.py"), "{entry_line}");

    let out = pyspace()
        .args([
            "build",
            "--binary",
            "--dry-run",
            "--entry-point",
            "other/main.py",
            "--mode",
            "onefile",
        ])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("other/main.py"), "{stdout}");
    let bundler_line = stdout
        .lines()
        .find(|l| l.starts_with("bundler:"))
        .expect("bundler command line");
    assert!(bundler_line.contains("--onefile"), "{bundler_line}");
    assert!(!bundler_line.contains("--onedir"), "{bundler_line}");
}

#[test]
fn build_binary_missing_version_falls_back_with_warning() {
    let dir = tempfile::tempdir().unwrap();
    let project_dir = dir.path().join("fallback-dir");
    std::fs::create_dir_all(&project_dir).unwrap();
    write_binary_project(&project_dir, "NoVersion", None);
    let fallback = "fallback-dir-0.0.0";

    let out = pyspace()
        .args(["build", "--binary", "--dry-run"])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(&project_dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&format!("artifact: {fallback}")),
        "{stdout}"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("warning:"), "{stderr}");
    assert!(stderr.contains("version"), "{stderr}");
    assert!(stderr.contains("0.0.0"), "{stderr}");
}

#[test]
fn build_binary_no_auto_install_fails_actionably() {
    let dir = tempfile::tempdir().unwrap();
    write_binary_project(dir.path(), "noauto-proj", Some("0.1.0"));

    let out = pyspace()
        .args(["build", "--binary", "--dry-run", "--no-auto-install"])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("pyinstaller"), "{stderr}");
    assert!(stderr.contains("--no-auto-install"), "{stderr}");
    assert!(stderr.contains("pip install"), "{stderr}");
    assert!(!dir.path().join(".venv").exists());
}

#[test]
fn build_binary_dry_run_accepts_explicit_auto_install_and_nuitka() {
    let dir = tempfile::tempdir().unwrap();
    write_binary_project(dir.path(), "nuitka-proj", Some("0.1.0"));

    let out = pyspace()
        .args([
            "build",
            "--binary",
            "--dry-run",
            "--auto-install",
            "--backend",
            "nuitka",
        ])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    // A compiler is normally available in CI/dev; if none is reachable the
    // command must still fail with explicit setup guidance.
    if out.status.success() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("backend: nuitka"), "{stdout}");
        assert!(stdout.contains("nuitka"), "{stdout}");
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("C compiler"), "{stderr}");
        assert!(
            stderr.contains("gcc") || stderr.contains("clang") || stderr.contains("Xcode"),
            "{stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn build_binary_archive_checksum_and_clean_with_fake_bundler() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    write_binary_project(dir.path(), "fake-proj", Some("2.0.0"));

    // Fake project venv with a fake PyInstaller console script.
    let venv = dir.path().join(".venv");
    let bin = venv.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(venv.join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
    std::fs::write(bin.join("python"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(bin.join("python"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let bundler = bin.join("pyinstaller");
    std::fs::write(
        &bundler,
        r#"#!/bin/sh
set -eu
name=""
distpath=""
mode=""
while [ $# -gt 0 ]; do
  case "$1" in
    --name) name="$2"; shift 2 ;;
    --distpath) distpath="$2"; shift 2 ;;
    --onedir) mode="onedir"; shift ;;
    --onefile) mode="onefile"; shift ;;
    *) shift ;;
  esac
done
if [ "$mode" = "onefile" ]; then
  mkdir -p "$distpath"
  printf '#!/bin/sh\necho hi\n' > "$distpath/$name"
  chmod +x "$distpath/$name"
else
  mkdir -p "$distpath/$name"
  printf '#!/bin/sh\necho hi\n' > "$distpath/$name/$name"
  chmod +x "$distpath/$name/$name"
fi
"#,
    )
    .unwrap();
    std::fs::set_permissions(&bundler, std::fs::Permissions::from_mode(0o755)).unwrap();

    let out_dir = dir.path().join("dist/binaries");
    std::fs::create_dir_all(out_dir.join("fake-proj-1.9.0")).unwrap();
    std::fs::write(out_dir.join("fake-proj-1.9.0/stale.txt"), "old").unwrap();
    std::fs::write(
        out_dir.join(".pyspace-binary-output"),
        "managed by pyspace build --binary\n",
    )
    .unwrap();

    let out = pyspace()
        .args(["build", "--binary", "--archive", "--checksum", "--clean"])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out_dir.join("fake-proj-1.9.0").exists());
    assert!(out_dir.join("fake-proj-2.0.0/fake-proj-2.0.0").is_file());
    let archive = out_dir.join("fake-proj-2.0.0.tar.gz");
    assert!(archive.is_file(), "missing archive {}", archive.display());
    let checksums = std::fs::read_to_string(out_dir.join("SHA256SUMS")).unwrap();
    assert!(
        checksums.contains("  fake-proj-2.0.0.tar.gz\n"),
        "{checksums}"
    );
    assert_eq!(checksums.split_whitespace().next().unwrap().len(), 64);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("fake-proj-2.0.0.tar.gz"), "{stdout}");
    assert!(stdout.contains("SHA256SUMS"), "{stdout}");
}

#[cfg(unix)]
#[test]
fn build_binary_nuitka_onedir_normalizes_dist_folder() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    write_binary_project(dir.path(), "nuitka-fake", Some("3.0.0"));

    let venv = dir.path().join(".venv");
    let bin = venv.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(venv.join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
    std::fs::write(bin.join("python"), "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(bin.join("python"), std::fs::Permissions::from_mode(0o755)).unwrap();

    let bundler = bin.join("nuitka");
    std::fs::write(
        &bundler,
        r#"#!/bin/sh
set -eu
out=""
name=""
for arg in "$@"; do
  case "$arg" in
    --output-dir=*) out="${arg#--output-dir=}" ;;
    --output-filename=*) name="${arg#--output-filename=}" ;;
  esac
done
mkdir -p "$out/main.dist"
printf '#!/bin/sh\necho nuitka-fake\n' > "$out/main.dist/$name"
chmod +x "$out/main.dist/$name"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&bundler, std::fs::Permissions::from_mode(0o755)).unwrap();

    let fake_cc = dir.path().join("fake-cc");
    std::fs::write(&fake_cc, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&fake_cc, std::fs::Permissions::from_mode(0o755)).unwrap();

    let out_dir = dir.path().join("nuitka-out");
    let out = pyspace()
        .args([
            "build",
            "--binary",
            "--backend",
            "nuitka",
            "--output",
            "nuitka-out",
            "--archive",
            "--checksum",
        ])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .env("CC", &fake_cc)
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out_dir.join("main.dist").exists());
    assert!(
        out_dir
            .join("nuitka-fake-3.0.0/nuitka-fake-3.0.0")
            .is_file()
    );
    assert!(out_dir.join("nuitka-fake-3.0.0.tar.gz").is_file());
    let checksums = std::fs::read_to_string(out_dir.join("SHA256SUMS")).unwrap();
    assert!(
        checksums.contains("  nuitka-fake-3.0.0.tar.gz\n"),
        "{checksums}"
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("nuitka-out/nuitka-fake-3.0.0"), "{stdout}");
}

#[test]
fn build_binary_clean_refuses_unrecognized_output_directory() {
    let dir = tempfile::tempdir().unwrap();
    write_binary_project(dir.path(), "clean-check", Some("1.0.0"));
    let out_dir = dir.path().join("dist/binaries");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("notes.txt"), "user data").unwrap();

    let out = pyspace()
        .args(["build", "--binary", "--dry-run", "--clean"])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("missing .pyspace-binary-output"),
        "{stderr}"
    );
    assert!(out_dir.join("notes.txt").is_file());

    std::fs::write(
        out_dir.join(".pyspace-binary-output"),
        "managed by pyspace build --binary\n",
    )
    .unwrap();
    let out = pyspace()
        .args(["build", "--binary", "--dry-run", "--clean"])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unrelated entry `notes.txt`"), "{stderr}");
    assert!(out_dir.join("notes.txt").is_file());
}

#[test]
fn build_binary_only_flags_require_binary_flag() {
    let dir = tempfile::tempdir().unwrap();
    write_binary_project(dir.path(), "flag-proj", Some("1.0.0"));

    for args in [
        vec!["build", "--dry-run"],
        vec!["build", "--entry", "src/other.py"],
        vec!["build", "--backend", "nuitka"],
        vec!["build", "--mode", "onefile"],
        vec!["build", "--output", "out"],
        vec!["build", "--archive"],
        vec!["build", "--checksum"],
        vec!["build", "--clean"],
        vec!["build", "--no-auto-install"],
    ] {
        let out = pyspace()
            .args(&args)
            .env("PYSPACE_NO_GITIGNORE", "1")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?} unexpectedly succeeded");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("require --binary"), "{args:?}: {stderr}");
        assert!(!dir.path().join("dist").exists(), "{args:?}");
    }
}

#[test]
fn build_binary_rejects_legacy_build_flags() {
    let dir = tempfile::tempdir().unwrap();
    write_binary_project(dir.path(), "conflict-proj", Some("1.0.0"));

    for extra in [vec!["--sdist"], vec!["--wheel"], vec!["--out-dir", "dist"]] {
        let mut args = vec!["build", "--binary", "--dry-run"];
        args.extend(extra.iter().copied());
        let out = pyspace()
            .args(&args)
            .env("PYSPACE_NO_GITIGNORE", "1")
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(!out.status.success(), "{args:?} unexpectedly succeeded");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("cannot be combined with --binary"),
            "{stderr}"
        );
    }
}

#[test]
fn build_binary_clean_refuses_source_tree_and_preserves_files() {
    let dir = tempfile::tempdir().unwrap();
    write_binary_project(dir.path(), "clean-source", Some("1.0.0"));

    let out = pyspace()
        .args([
            "build",
            "--binary",
            "--dry-run",
            "--output",
            "src",
            "--clean",
        ])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("refusing to clean"), "{stderr}");
    assert!(dir.path().join("src/main.py").is_file());
}

#[test]
fn build_binary_dry_run_sanitizes_manifest_path_characters() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("pyproject.toml"),
        "[project]\nname = \"../../Evil/Name\"\nversion = \"1.0/../../bad\"\ndependencies = []\n",
    )
    .unwrap();
    std::fs::create_dir_all(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src/main.py"), "print('hi')\n").unwrap();

    let out = pyspace()
        .args(["build", "--binary", "--dry-run"])
        .env("PYSPACE_NO_GITIGNORE", "1")
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let artifact = stdout
        .lines()
        .find_map(|line| line.strip_prefix("artifact: "))
        .expect("artifact line");
    assert!(artifact.starts_with("evil-name-"), "{artifact}");
    assert!(
        !artifact.contains('/') && !artifact.contains('\\'),
        "{artifact}"
    );
}
