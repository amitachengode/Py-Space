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
        "init", "add", "remove", "sync", "run", "venv", "lock", "show",
    ] {
        assert!(stdout.contains(cmd), "missing {cmd} in help");
    }
}
