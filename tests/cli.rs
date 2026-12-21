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
