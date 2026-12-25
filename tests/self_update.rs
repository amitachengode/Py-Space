use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use sha2::Digest;

#[derive(Clone, Debug)]
struct RecordedRequest {
    path: String,
    headers: HashMap<String, String>,
}

#[derive(Debug)]
struct TestResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl TestResponse {
    fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            headers: vec![(
                "Content-Type".to_string(),
                "application/octet-stream".to_string(),
            )],
            body: body.into(),
        }
    }

    fn status(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }
}

struct MockSite {
    releases_body: String,
    etag: Option<String>,
    assets: HashMap<String, Vec<u8>>,
}

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl MockServer {
    fn start<F>(build_site: F) -> Self
    where
        F: FnOnce(&str) -> MockSite,
    {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let site = build_site(&base_url);
        listener.set_nonblocking(true).unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let log = requests.clone();
        let stop_flag = stop.clone();
        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        handle_connection(stream, &site, &log);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            base_url,
            requests,
            stop,
            handle: Some(handle),
        }
    }

    fn api_url(&self) -> String {
        format!("{}/releases", self.base_url)
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_connection(
    mut stream: TcpStream,
    site: &MockSite,
    log: &Arc<Mutex<Vec<RecordedRequest>>>,
) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                data.extend_from_slice(&buf[..n]);
                if data.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let text = String::from_utf8_lossy(&data);
    let mut lines = text.split("\r\n");
    let path = lines
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("/")
        .to_string();
    let path_only = path.split('?').next().unwrap_or(&path).to_string();
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    log.lock().unwrap().push(RecordedRequest {
        path: path.clone(),
        headers: headers.clone(),
    });

    let response = if path_only == "/releases" {
        if let Some(etag) = &site.etag
            && headers.get("if-none-match").map(String::as_str) == Some(etag.as_str())
        {
            TestResponse {
                status: 304,
                headers: vec![("ETag".to_string(), etag.clone())],
                body: Vec::new(),
            }
        } else {
            let mut resp = TestResponse::ok(site.releases_body.as_bytes());
            resp.headers
                .push(("Content-Type".to_string(), "application/json".to_string()));
            if let Some(etag) = &site.etag {
                resp.headers.push(("ETag".to_string(), etag.clone()));
            }
            resp
        }
    } else if let Some(body) = site.assets.get(&path_only) {
        TestResponse::ok(body.clone())
    } else {
        TestResponse::status(404, b"not found".to_vec())
    };

    let reason = match response.status {
        200 => "OK",
        304 => "Not Modified",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Status",
    };
    let mut out = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason,
        response.body.len()
    );
    for (k, v) in response.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    let _ = stream.write_all(out.as_bytes());
    let _ = stream.write_all(&response.body);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChecksumMode {
    Sums,
    Sidecar,
    None,
}

#[derive(Clone)]
struct TestRelease {
    version: String,
    prerelease: bool,
    draft: bool,
    payload: Vec<u8>,
    checksum: ChecksumMode,
    bad_checksum: bool,
}

impl TestRelease {
    fn stable(version: &str, payload: &[u8]) -> Self {
        Self {
            version: version.to_string(),
            prerelease: false,
            draft: false,
            payload: payload.to_vec(),
            checksum: ChecksumMode::Sums,
            bad_checksum: false,
        }
    }

    fn prerelease(version: &str, payload: &[u8]) -> Self {
        Self {
            prerelease: true,
            ..Self::stable(version, payload)
        }
    }
}

fn host_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        other => panic!("unsupported test host {other:?}"),
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = sha2::Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn make_tar_gz(payload: &[u8]) -> Vec<u8> {
    let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    let mut header = tar::Header::new_gnu();
    header.set_path("pyspace").unwrap();
    header.set_size(payload.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    builder.append(&header, payload).unwrap();
    let encoder = builder.into_inner().unwrap();
    encoder.finish().unwrap()
}

fn make_zip(payload: &[u8]) -> Vec<u8> {
    let cursor = std::io::Cursor::new(Vec::new());
    let mut writer = zip::ZipWriter::new(cursor);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    writer.start_file("pyspace.exe", options).unwrap();
    writer.write_all(payload).unwrap();
    writer.finish().unwrap().into_inner()
}

fn build_site(base: &str, releases: &[TestRelease], etag: Option<&str>) -> MockSite {
    let mut assets = HashMap::new();
    let mut release_values = Vec::new();
    for release in releases {
        let tag = format!("v{}", release.version);
        let targets = [
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "x86_64-apple-darwin",
            "aarch64-apple-darwin",
            "x86_64-pc-windows-msvc",
        ];
        let mut asset_values = Vec::new();
        let mut sums = String::new();
        let mut host_archive: Option<(String, String)> = None;
        for target in targets {
            let is_windows = target.contains("windows");
            let ext = if is_windows { "zip" } else { "tar.gz" };
            let name = format!("pyspace-{target}.{ext}");
            let archive_bytes = if is_windows {
                make_zip(&release.payload)
            } else {
                make_tar_gz(&release.payload)
            };
            let hash = if release.bad_checksum {
                "0".repeat(64)
            } else {
                sha256_hex(&archive_bytes)
            };
            let path = format!("/assets/{tag}/{name}");
            let url = format!("{base}{path}");
            asset_values.push(serde_json::json!({
                "name": name,
                "browser_download_url": url,
            }));
            assets.insert(path, archive_bytes);
            sums.push_str(&format!("{hash}  {name}\n"));
            if target == host_target() {
                host_archive = Some((name, hash));
            }
        }
        match release.checksum {
            ChecksumMode::Sums => {
                let path = format!("/assets/{tag}/SHA256SUMS");
                asset_values.push(serde_json::json!({
                    "name": "SHA256SUMS",
                    "browser_download_url": format!("{base}{path}"),
                }));
                assets.insert(path, sums.into_bytes());
            }
            ChecksumMode::Sidecar => {
                let (name, hash) = host_archive.unwrap();
                let path = format!("/assets/{tag}/{name}.sha256");
                asset_values.push(serde_json::json!({
                    "name": format!("{name}.sha256"),
                    "browser_download_url": format!("{base}{path}"),
                }));
                assets.insert(path, format!("{hash}  {name}\n").into_bytes());
            }
            ChecksumMode::None => {}
        }
        release_values.push(serde_json::json!({
            "tag_name": tag,
            "name": tag,
            "draft": release.draft,
            "prerelease": release.prerelease,
            "assets": asset_values,
        }));
    }
    MockSite {
        releases_body: serde_json::to_string(&release_values).unwrap(),
        etag: etag.map(str::to_string),
        assets,
    }
}

fn mock_server_for(releases: Vec<TestRelease>) -> MockServer {
    MockServer::start(move |base| build_site(base, &releases, None))
}

fn copy_binary(dest: &Path) {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    // Copy under a non-executed sibling name, then rename into place once
    // the writable handle is closed. Executing a file while another parallel
    // test thread still has it open for writing can fail with ETXTBSY.
    let staged = dest.with_file_name(format!(
        ".{}.{}.copying",
        dest.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("pyspace"),
        std::process::id()
    ));
    std::fs::copy(env!("CARGO_BIN_EXE_pyspace"), &staged).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    if dest.exists() {
        let _ = std::fs::remove_file(dest);
    }
    std::fs::rename(&staged, dest).unwrap();
}

fn update_command(
    exe: impl AsRef<Path>,
    server: &MockServer,
    cache_dir: &Path,
    args: &[&str],
) -> Command {
    let mut cmd = Command::new(exe.as_ref());
    cmd.args(args)
        .env("PYSPACE_UPDATE_API_URL", server.api_url())
        .env("PYSPACE_CACHE_DIR", cache_dir)
        .env_remove("PYSPACE_OFFLINE")
        .env_remove("PYSPACE_UPDATE_TTL_SECS")
        .env_remove("GITHUB_TOKEN")
        .env_remove("GH_TOKEN");
    cmd
}

fn output_text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn files_under(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return files;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(files_under(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[test]
fn check_reports_update_without_downloading_archive() {
    let server = mock_server_for(vec![TestRelease::stable("9.0.0", b"new-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let output = update_command(
        Path::new(env!("CARGO_BIN_EXE_pyspace")),
        &server,
        cache.path(),
        &["self", "update", "--check"],
    )
    .current_dir(dir.path())
    .output()
    .unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    assert!(text.contains(env!("CARGO_PKG_VERSION")), "{text}");
    assert!(text.contains("9.0.0"), "{text}");
    assert!(text.contains("Update available"), "{text}");

    let requests = server.requests();
    assert!(
        requests.iter().all(|r| r.path.starts_with("/releases")),
        "{requests:?}"
    );
    assert!(requests.iter().all(|r| !r.path.contains("/assets/")));
    let first = &requests[0];
    assert!(
        first
            .headers
            .get("user-agent")
            .is_some_and(|v| v.starts_with("pyspace/")),
        "{first:?}"
    );
}

#[test]
fn up_to_date_check_and_update_exit_zero() {
    let current = env!("CARGO_PKG_VERSION");
    let server = mock_server_for(vec![TestRelease::stable(current, b"same-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for args in [
        vec!["self", "update", "--check"],
        vec!["self", "update"],
        vec!["update", "--check"],
    ] {
        let output = update_command(
            Path::new(env!("CARGO_BIN_EXE_pyspace")),
            &server,
            cache.path(),
            &args,
        )
        .current_dir(dir.path())
        .output()
        .unwrap();
        assert!(output.status.success(), "{}", output_text(&output));
        let text = output_text(&output);
        assert!(text.contains("up to date"), "args={args:?}: {text}");
    }
    let requests = server.requests();
    assert!(requests.iter().all(|r| !r.path.contains("/assets/")));
}

#[test]
fn force_reapplies_the_current_version() {
    let current = env!("CARGO_PKG_VERSION");
    let payload = b"forced-reapply-binary";
    let server = mock_server_for(vec![TestRelease::stable(current, payload)]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("pyspace");
    copy_binary(&exe);

    let output = update_command(&exe, &server, cache.path(), &["self", "update", "--force"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    assert!(text.contains("Re-applying"), "{text}");
    assert!(text.contains(&format!("Updated pyspace from {current} to {current}")));
    assert_eq!(std::fs::read(&exe).unwrap(), payload);
}

#[test]
fn rc_channel_includes_prereleases() {
    let server = mock_server_for(vec![
        TestRelease::stable("9.0.0", b"stable-binary"),
        TestRelease::prerelease("9.1.0-rc.1", b"rc-binary"),
    ]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();

    let stable = update_command(
        Path::new(env!("CARGO_BIN_EXE_pyspace")),
        &server,
        cache.path(),
        &["self", "update", "--check"],
    )
    .current_dir(dir.path())
    .output()
    .unwrap();
    assert!(stable.status.success(), "{}", output_text(&stable));
    let stable_text = output_text(&stable);
    assert!(stable_text.contains("9.0.0"), "{stable_text}");
    assert!(!stable_text.contains("9.1.0-rc.1"), "{stable_text}");

    let rc = update_command(
        Path::new(env!("CARGO_BIN_EXE_pyspace")),
        &server,
        cache.path(),
        &["self", "update", "--check", "--channel", "rc"],
    )
    .current_dir(dir.path())
    .output()
    .unwrap();
    assert!(rc.status.success(), "{}", output_text(&rc));
    let rc_text = output_text(&rc);
    assert!(rc_text.contains("9.1.0-rc.1"), "{rc_text}");
}

#[test]
fn dry_run_resolves_windows_plan_without_downloading() {
    let server = mock_server_for(vec![TestRelease::stable("9.0.0", b"new-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let output = update_command(
        Path::new(env!("CARGO_BIN_EXE_pyspace")),
        &server,
        cache.path(),
        &[
            "self",
            "update",
            "--dry-run",
            "--target",
            "x86_64-pc-windows-msvc",
        ],
    )
    .current_dir(dir.path())
    .output()
    .unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    assert!(
        text.contains("pyspace-x86_64-pc-windows-msvc.zip"),
        "{text}"
    );
    assert!(text.contains("pyspace.exe.new"), "{text}");
    assert!(text.contains("dry run"), "{text}");
    let requests = server.requests();
    assert!(requests.iter().all(|r| !r.path.contains("/assets/")));
}

#[test]
fn macos_target_overrides_work_in_check_and_dry_run() {
    let server = mock_server_for(vec![TestRelease::stable("9.0.0", b"new-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_pyspace"));

    for target in ["aarch64-apple-darwin", "x86_64-apple-darwin"] {
        let check = update_command(
            exe,
            &server,
            cache.path(),
            &["self", "update", "--check", "--target", target],
        )
        .current_dir(dir.path())
        .output()
        .unwrap();
        assert!(check.status.success(), "{}", output_text(&check));
        let check_text = output_text(&check);
        assert!(check_text.contains("9.0.0"), "{check_text}");
        assert!(check_text.contains(target), "{check_text}");

        let dry_run = update_command(
            exe,
            &server,
            cache.path(),
            &["self", "update", "--dry-run", "--target", target],
        )
        .current_dir(dir.path())
        .output()
        .unwrap();
        assert!(dry_run.status.success(), "{}", output_text(&dry_run));
        let dry_text = output_text(&dry_run);
        assert!(
            dry_text.contains(&format!("pyspace-{target}.tar.gz")),
            "{dry_text}"
        );
        assert!(dry_text.contains("SHA256SUMS"), "{dry_text}");
        assert!(dry_text.contains("dry run"), "{dry_text}");
    }
    let requests = server.requests();
    assert!(
        requests.iter().all(|r| !r.path.contains("/assets/")),
        "{requests:?}"
    );
}

#[test]
fn applies_update_after_verifying_checksum() {
    let payload = b"#!/bin/sh\necho updated-pyspace\n";
    let server = mock_server_for(vec![TestRelease::stable("9.0.0", payload)]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("pyspace");
    copy_binary(&exe);

    let output = update_command(&exe, &server, cache.path(), &["self", "update"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    assert!(text.contains("Updated pyspace"), "{text}");
    assert_eq!(std::fs::read(&exe).unwrap(), payload);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&exe).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
    }
    let requests = server.requests();
    assert!(
        requests
            .iter()
            .any(|r| r.path.contains(".tar.gz") || r.path.contains(".zip"))
    );
    assert!(requests.iter().any(|r| r.path.contains("SHA256SUMS")));
    let staging = cache.path().join("self-update/staging");
    assert!(
        files_under(&staging).is_empty(),
        "staging artifacts left behind: {:?}",
        files_under(&staging)
    );
}

#[test]
fn managed_cargo_install_is_blocked_without_force() {
    let server = mock_server_for(vec![TestRelease::stable("9.0.0", b"new-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join(".cargo/bin/pyspace");
    copy_binary(&exe);

    let blocked = update_command(&exe, &server, cache.path(), &["self", "update", "--check"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!blocked.status.success(), "{}", output_text(&blocked));
    let text = output_text(&blocked);
    assert!(text.contains("Cargo"), "{text}");
    assert!(text.contains("cargo install --locked"), "{text}");
    assert!(text.contains("--force"), "{text}");
    assert!(
        server.requests().is_empty(),
        "managed guard must run before network"
    );

    let forced = update_command(
        &exe,
        &server,
        cache.path(),
        &["self", "update", "--check", "--force"],
    )
    .current_dir(dir.path())
    .output()
    .unwrap();
    assert!(forced.status.success(), "{}", output_text(&forced));
    assert!(output_text(&forced).contains("9.0.0"));
    assert!(!server.requests().is_empty());
}

#[test]
fn managed_homebrew_cellar_install_is_blocked_without_force() {
    let server = mock_server_for(vec![TestRelease::stable("9.0.0", b"new-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir
        .path()
        .join("opt/homebrew/Cellar/pyspace/0.5.0/bin/pyspace");
    copy_binary(&exe);

    let blocked = update_command(&exe, &server, cache.path(), &["self", "update", "--check"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!blocked.status.success(), "{}", output_text(&blocked));
    let text = output_text(&blocked);
    assert!(text.contains("Homebrew"), "{text}");
    assert!(text.contains("brew upgrade pyspace"), "{text}");
    assert!(server.requests().is_empty());

    let forced = update_command(
        &exe,
        &server,
        cache.path(),
        &["self", "update", "--check", "--force"],
    )
    .current_dir(dir.path())
    .output()
    .unwrap();
    assert!(forced.status.success(), "{}", output_text(&forced));
    assert!(output_text(&forced).contains("9.0.0"));
}

#[cfg(unix)]
#[test]
fn read_only_binary_directory_fails_with_permission_hint() {
    use std::os::unix::fs::PermissionsExt;

    let server = mock_server_for(vec![TestRelease::stable("9.0.0", b"new-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let readonly = dir.path().join("readonly-bin");
    let exe = readonly.join("pyspace");
    copy_binary(&exe);
    let original = std::fs::read(&exe).unwrap();
    std::fs::set_permissions(&readonly, std::fs::Permissions::from_mode(0o555)).unwrap();

    let output = update_command(&exe, &server, cache.path(), &["self", "update"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let _ = std::fs::set_permissions(&readonly, std::fs::Permissions::from_mode(0o755));
    assert!(!output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    assert!(text.contains("not writable"), "{text}");
    assert!(text.contains("readonly-bin"), "{text}");
    assert!(text.contains("permissions"), "{text}");
    assert_eq!(std::fs::read(&exe).unwrap(), original);
    assert!(server.requests().is_empty());
}

#[test]
fn target_override_is_rejected_when_applying_an_update() {
    let server = mock_server_for(vec![TestRelease::stable("9.0.0", b"wrong-platform-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("pyspace");
    copy_binary(&exe);
    let original = std::fs::read(&exe).unwrap();

    for target in ["aarch64-apple-darwin", "x86_64-pc-windows-msvc"] {
        let output = update_command(
            &exe,
            &server,
            cache.path(),
            &["self", "update", "--target", target],
        )
        .current_dir(dir.path())
        .output()
        .unwrap();
        assert!(!output.status.success(), "{}", output_text(&output));
        let text = output_text(&output);
        assert!(text.contains("--target"), "{text}");
        assert!(text.contains("--check"), "{text}");
        assert!(text.contains("--dry-run"), "{text}");
        assert_eq!(std::fs::read(&exe).unwrap(), original);
    }
    assert!(
        server.requests().is_empty(),
        "rejected target override must not touch the network"
    );
}

#[cfg(unix)]
#[test]
fn homebrew_symlink_into_cellar_is_detected() {
    use std::os::unix::fs::symlink;

    let server = mock_server_for(vec![TestRelease::stable("9.0.0", b"new-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cellar_exe = dir
        .path()
        .join("opt/homebrew/Cellar/pyspace/0.5.0/bin/pyspace");
    copy_binary(&cellar_exe);
    let link_dir = dir.path().join("opt/homebrew/bin");
    std::fs::create_dir_all(&link_dir).unwrap();
    let link = link_dir.join("pyspace");
    symlink(&cellar_exe, &link).unwrap();

    let blocked = update_command(&link, &server, cache.path(), &["self", "update", "--check"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!blocked.status.success(), "{}", output_text(&blocked));
    let text = output_text(&blocked);
    assert!(text.contains("Homebrew"), "{text}");
    assert!(text.contains("brew upgrade pyspace"), "{text}");
    assert!(server.requests().is_empty());
}

#[test]
fn corrupt_or_missing_cache_body_forces_full_refetch_instead_of_304() {
    for corrupt in [false, true] {
        let server = MockServer::start(move |base| {
            build_site(
                base,
                &[TestRelease::stable("9.0.0", b"new-binary")],
                Some("\"release-v1\""),
            )
        });
        let cache = tempfile::tempdir().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let exe = Path::new(env!("CARGO_BIN_EXE_pyspace"));

        let first = update_command(exe, &server, cache.path(), &["self", "update", "--check"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(first.status.success(), "{}", output_text(&first));

        let body_path = cache.path().join("self-update/releases.json");
        if corrupt {
            std::fs::write(&body_path, b"{not valid json").unwrap();
        } else {
            std::fs::remove_file(&body_path).unwrap();
        }

        let mut cmd = update_command(exe, &server, cache.path(), &["self", "update", "--check"]);
        cmd.current_dir(dir.path())
            .env("PYSPACE_UPDATE_TTL_SECS", "0");
        let second = cmd.output().unwrap();
        assert!(
            second.status.success(),
            "corrupt={corrupt}: {}",
            output_text(&second)
        );
        assert!(output_text(&second).contains("9.0.0"));
        let requests = server.requests();
        assert!(requests.len() >= 2, "{requests:?}");
        assert!(
            !requests[1].headers.contains_key("if-none-match"),
            "corrupt={corrupt}: {requests:?}"
        );
        assert!(body_path.is_file());
    }
}

#[test]
fn checksum_download_size_limit_is_enforced_before_archive_download() {
    let server = MockServer::start(|base| {
        let host = host_target();
        let archive_name = format!("pyspace-{host}.tar.gz");
        let mut assets = HashMap::new();
        assets.insert(
            "/assets/SHA256SUMS".to_string(),
            vec![b'x'; 1024 * 1024 + 1],
        );
        let release = serde_json::json!([{
            "tag_name": "v9.0.0",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": archive_name,
                    "browser_download_url": format!("{base}/assets/archive"),
                },
                {
                    "name": "SHA256SUMS",
                    "browser_download_url": format!("{base}/assets/SHA256SUMS"),
                }
            ]
        }]);
        MockSite {
            releases_body: serde_json::to_string(&release).unwrap(),
            etag: None,
            assets,
        }
    });
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("pyspace");
    copy_binary(&exe);
    let original = std::fs::read(&exe).unwrap();

    let output = update_command(&exe, &server, cache.path(), &["self", "update"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    assert!(text.contains("size limit"), "{text}");
    assert_eq!(std::fs::read(&exe).unwrap(), original);
    let requests = server.requests();
    assert!(
        requests.iter().any(|r| r.path.contains("SHA256SUMS")),
        "{requests:?}"
    );
    assert!(
        requests.iter().all(|r| !r.path.contains("/assets/archive")),
        "archive must not be downloaded when checksum metadata fails: {requests:?}"
    );
    assert!(files_under(&cache.path().join("self-update/staging")).is_empty());
}

#[test]
fn checksum_mismatch_rejects_update_and_cleans_staging() {
    let server = mock_server_for(vec![TestRelease {
        bad_checksum: true,
        ..TestRelease::stable("9.0.0", b"untrusted-new-binary")
    }]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("pyspace");
    copy_binary(&exe);
    let original = std::fs::read(&exe).unwrap();

    let output = update_command(&exe, &server, cache.path(), &["self", "update"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    assert!(text.contains("SHA-256 mismatch"), "{text}");
    assert_eq!(std::fs::read(&exe).unwrap(), original);
    let staging = cache.path().join("self-update/staging");
    assert!(
        files_under(&staging).is_empty(),
        "staging artifacts left behind: {:?}",
        files_under(&staging)
    );
    let siblings: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|name| name.ends_with(".tmp"))
        .collect();
    assert!(siblings.is_empty(), "temp files left behind: {siblings:?}");
}

#[test]
fn missing_checksum_asset_is_an_error() {
    let server = mock_server_for(vec![TestRelease {
        checksum: ChecksumMode::None,
        ..TestRelease::stable("9.0.0", b"new-binary")
    }]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("pyspace");
    copy_binary(&exe);
    let original = std::fs::read(&exe).unwrap();

    let output = update_command(&exe, &server, cache.path(), &["self", "update"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(!output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    assert!(text.contains("SHA-256 checksum"), "{text}");
    assert_eq!(std::fs::read(&exe).unwrap(), original);
    assert!(
        server
            .requests()
            .iter()
            .all(|r| !r.path.contains("/assets/"))
    );
}

#[test]
fn sidecar_checksum_asset_is_supported() {
    let payload = b"sidecar-updated-binary";
    let server = mock_server_for(vec![TestRelease {
        checksum: ChecksumMode::Sidecar,
        ..TestRelease::stable("9.0.0", payload)
    }]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("pyspace");
    copy_binary(&exe);

    let output = update_command(&exe, &server, cache.path(), &["self", "update"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    assert_eq!(std::fs::read(&exe).unwrap(), payload);
}

#[test]
fn offline_mode_uses_cached_status_and_never_touches_network() {
    let server = mock_server_for(vec![TestRelease::stable("9.0.0", b"new-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_pyspace"));

    let online = update_command(exe, &server, cache.path(), &["self", "update", "--check"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(online.status.success(), "{}", output_text(&online));
    let request_count = server.requests().len();

    let offline = update_command(
        exe,
        &server,
        cache.path(),
        &["self", "update", "--check", "--offline"],
    )
    .current_dir(dir.path())
    .output()
    .unwrap();
    assert!(offline.status.success(), "{}", output_text(&offline));
    let text = output_text(&offline);
    assert!(text.contains("offline"), "{text}");
    assert!(text.contains("9.0.0"), "{text}");
    assert_eq!(server.requests().len(), request_count);

    let apply_offline =
        update_command(exe, &server, cache.path(), &["self", "update", "--offline"])
            .current_dir(dir.path())
            .output()
            .unwrap();
    assert!(
        !apply_offline.status.success(),
        "{}",
        output_text(&apply_offline)
    );
    let apply_text = output_text(&apply_offline);
    assert!(apply_text.contains("9.0.0"), "{apply_text}");
    assert!(apply_text.contains("network"), "{apply_text}");
    assert_eq!(server.requests().len(), request_count);
    assert!(
        server
            .requests()
            .iter()
            .all(|r| !r.path.contains("/assets/"))
    );

    let empty_cache = tempfile::tempdir().unwrap();
    let missing = update_command(
        exe,
        &server,
        empty_cache.path(),
        &["self", "update", "--check", "--offline"],
    )
    .current_dir(dir.path())
    .output()
    .unwrap();
    assert!(!missing.status.success(), "{}", output_text(&missing));
    assert!(
        output_text(&missing).contains("offline mode"),
        "{}",
        output_text(&missing)
    );
}

#[test]
fn etag_cache_revalidates_with_if_none_match() {
    let server = MockServer::start(move |base| {
        build_site(
            base,
            &[TestRelease::stable("9.0.0", b"new-binary")],
            Some("\"release-v1\""),
        )
    });
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let exe = Path::new(env!("CARGO_BIN_EXE_pyspace"));

    let first = update_command(exe, &server, cache.path(), &["self", "update", "--check"])
        .current_dir(dir.path())
        .output()
        .unwrap();
    assert!(first.status.success(), "{}", output_text(&first));
    assert!(cache.path().join("self-update/releases.json").is_file());
    assert!(
        cache
            .path()
            .join("self-update/releases.meta.json")
            .is_file()
    );
    assert!(output_text(&first).contains("9.0.0"));

    let mut cmd = update_command(exe, &server, cache.path(), &["self", "update", "--check"]);
    cmd.current_dir(dir.path())
        .env("PYSPACE_UPDATE_TTL_SECS", "0");
    let second = cmd.output().unwrap();
    assert!(second.status.success(), "{}", output_text(&second));
    assert!(output_text(&second).contains("9.0.0"));
    let requests = server.requests();
    assert!(requests.len() >= 2, "{requests:?}");
    assert_eq!(
        requests[1].headers.get("if-none-match").map(String::as_str),
        Some("\"release-v1\""),
        "{requests:?}"
    );
}

#[test]
fn github_token_is_sent_when_provided() {
    let server = mock_server_for(vec![TestRelease::stable("9.0.0", b"new-binary")]);
    let cache = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = update_command(
        Path::new(env!("CARGO_BIN_EXE_pyspace")),
        &server,
        cache.path(),
        &["self", "update", "--check"],
    );
    cmd.current_dir(dir.path())
        .env("GITHUB_TOKEN", "test-token");
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{}", output_text(&output));
    let requests = server.requests();
    assert_eq!(
        requests[0].headers.get("authorization").map(String::as_str),
        Some("Bearer test-token"),
        "{requests:?}"
    );
}
