use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs,
    io::{self, BufRead, BufReader, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const MACOS_BUNDLE_ID: &str = "org.aitm.desktop";

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("aitm-cli-update-{label}-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Clone)]
struct MockResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    declared_length: Option<usize>,
}

impl MockResponse {
    fn ok_json(body: serde_json::Value) -> Self {
        Self {
            status: 200,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: serde_json::to_vec(&body).unwrap(),
            declared_length: None,
        }
    }

    fn ok_bytes(body: Vec<u8>) -> Self {
        Self {
            status: 200,
            headers: vec![("Content-Type".into(), "application/zip".into())],
            body,
            declared_length: None,
        }
    }

    fn status(code: u16) -> Self {
        Self {
            status: code,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: b"{}".to_vec(),
            declared_length: None,
        }
    }
}

struct MockServer {
    base_url: String,
    stop: Arc<AtomicBool>,
    requests: Arc<Mutex<Vec<String>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockServer {
    fn start(routes: HashMap<String, MockResponse>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop_flag = stop.clone();
        let req_log = requests.clone();

        let handle = thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut request_line = String::new();
                        if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                            continue;
                        }
                        let path = request_line
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("/")
                            .to_owned();
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                break;
                            }
                            if line.trim().is_empty() {
                                break;
                            }
                        }
                        req_log.lock().unwrap().push(path.clone());
                        let resp = routes
                            .get(&path)
                            .cloned()
                            .unwrap_or_else(|| MockResponse::status(404));
                        let reason = match resp.status {
                            200 => "OK",
                            404 => "Not Found",
                            _ => "Error",
                        };
                        let mut head = format!(
                            "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                            resp.status,
                            resp.declared_length.unwrap_or(resp.body.len())
                        );
                        for (k, v) in &resp.headers {
                            head.push_str(&format!("{k}: {v}\r\n"));
                        }
                        head.push_str("\r\n");
                        let _ = stream.write_all(head.as_bytes());
                        let _ = stream.write_all(&resp.body);
                        let _ = stream.flush();
                    }
                    Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url: format!("http://{addr}"),
            stop,
            requests,
            handle: Some(handle),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    fn paths(&self) -> Vec<String> {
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

fn sha256_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

fn build_zip(entries: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
    let mut cursor = io::Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        for (name, data, mode) in entries {
            let mut opts =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            if let Some(m) = mode {
                opts = opts.unix_permissions(*m);
            }
            writer.start_file(*name, opts).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

fn build_platform_package(version_marker: &[u8]) -> Vec<u8> {
    #[cfg(target_os = "macos")]
    {
        let plist = format!(
            "<?xml version=\"1.0\"?><plist><dict><key>CFBundleIdentifier</key><string>{MACOS_BUNDLE_ID}</string></dict></plist>"
        );
        build_zip(&[
            (
                "AITM/AITM.app/Contents/MacOS/aitm-desktop",
                version_marker,
                Some(0o755),
            ),
            (
                "AITM/AITM.app/Contents/MacOS/aitm-daemon",
                b"new-daemon",
                Some(0o755),
            ),
            ("AITM/AITM.app/Contents/MacOS/aitm", b"new-cli", Some(0o755)),
            (
                "AITM/AITM.app/Contents/Info.plist",
                plist.as_bytes(),
                Some(0o644),
            ),
        ])
    }
    #[cfg(windows)]
    {
        let _ = MACOS_BUNDLE_ID;
        build_zip(&[
            ("aitm-desktop.exe", version_marker, None),
            ("aitm-daemon.exe", b"new-daemon", None),
            ("aitm.exe", b"new-cli", None),
        ])
    }
    #[cfg(not(any(target_os = "macos", windows)))]
    {
        let _ = MACOS_BUNDLE_ID;
        build_zip(&[("README.txt", version_marker, None)])
    }
}

fn aitm_bin() -> &'static Path {
    Path::new(env!("CARGO_BIN_EXE_aitm"))
}

fn platform_asset_name() -> &'static str {
    aitm::update::Platform::current()
        .expected_asset_name()
        .unwrap_or("AITM-macos-arm64.zip")
}

#[test]
fn update_check_metadata_response_failures_keep_cli_errors() {
    let path = "/releases/latest";
    for (declared_length, expected_error) in [
        (
            Some(512),
            "Error: 릴리즈 응답을 읽지 못했습니다: io: Peer disconnected",
        ),
        (
            None,
            "Error: 릴리즈 메타데이터 JSON을 해석하지 못했습니다.\n\nCaused by:\n    EOF while parsing a string at line 1 column 13",
        ),
    ] {
        let response = MockResponse {
            body: b"{\"tag_name\":\"".to_vec(),
            declared_length,
            ..MockResponse::status(200)
        };
        let server = MockServer::start(HashMap::from([(path.into(), response)]));
        let temp = TempDir::new("metadata-response");
        let result = Command::new(aitm_bin())
            .args(["update", "--check", "--json"])
            .env("AITM_HOME", temp.path())
            .env("AITM_UPDATE_API_URL", server.url(path))
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert_eq!(
            String::from_utf8(result.stderr).unwrap().trim_end(),
            expected_error
        );
        assert_eq!(server.paths(), [path]);
    }
}

#[test]
fn update_check_up_to_date_human_and_json() {
    let current = env!("CARGO_PKG_VERSION");
    let tag = format!("v{current}");
    let release_url = format!("https://github.com/bengHak/ai-taskmanager/releases/tag/{tag}");
    let server = MockServer::start(HashMap::from([(
        "/releases/latest".into(),
        MockResponse::ok_json(serde_json::json!({
            "tag_name": tag,
            "name": format!("AITM {tag}"),
            "body": "## 릴리즈 요약\n- 안정화 완료",
            "html_url": release_url,
            "published_at": "2026-12-07T00:00:00Z",
            "draft": false,
            "prerelease": false,
            "assets": []
        })),
    )]));

    let check = Command::new(aitm_bin())
        .args(["update", "--check"])
        .env("AITM_UPDATE_API_URL", server.url("/releases/latest"))
        .output()
        .unwrap();
    assert!(
        check.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&check.stderr)
    );
    let stdout = String::from_utf8(check.stdout).unwrap();
    assert!(stdout.contains(&format!("v{current}")), "{stdout}");
    assert!(stdout.contains("up-to-date"), "{stdout}");
    assert!(stdout.contains(&release_url), "{stdout}");
    assert!(stdout.contains("안정화 완료"), "{stdout}");

    let json_out = Command::new(aitm_bin())
        .args(["update", "--check", "--json"])
        .env("AITM_UPDATE_API_URL", server.url("/releases/latest"))
        .output()
        .unwrap();
    assert!(json_out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(value["status"], "up_to_date");
    assert_eq!(value["applied"], false);
    assert_eq!(value["current_version"], current);
    assert_eq!(value["latest_version"], current);
    assert_eq!(value["release_url"], release_url);
    assert!(value["notes"].as_str().unwrap().contains("안정화 완료"));

    // Default `aitm update` also exits cleanly when already up-to-date.
    let default_run = Command::new(aitm_bin())
        .args(["update"])
        .env("AITM_UPDATE_API_URL", server.url("/releases/latest"))
        .output()
        .unwrap();
    assert!(default_run.status.success());
    assert!(
        String::from_utf8_lossy(&default_run.stdout).contains("up-to-date"),
        "{}",
        String::from_utf8_lossy(&default_run.stdout)
    );
}

#[test]
fn update_available_and_dev_path_guard_never_downloads_or_modifies_workspace() {
    let pkg = build_platform_package(b"v9.9.9-desktop");
    let digest = sha256_hex(&pkg);
    let release_url = "https://github.com/bengHak/ai-taskmanager/releases/tag/v9.9.9";

    // Serve release JSON pointing to a GitHub-trusted download URL (not hit during dev-path guard)
    // and ensure no download route is touched.
    let server = MockServer::start(HashMap::from([(
        "/releases/latest".into(),
        MockResponse::ok_json(serde_json::json!({
            "tag_name": "v9.9.9",
            "name": "AITM v9.9.9",
            "body": "## 변경 사항\n- CLI 업데이트 명령 추가\n- 홈 업데이트 배너 추가",
            "html_url": release_url,
            "published_at": "2026-12-07T03:00:00Z",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": platform_asset_name(),
                    "browser_download_url": format!("https://github.com/bengHak/ai-taskmanager/releases/download/v9.9.9/{}", platform_asset_name()),
                    "digest": format!("sha256:{digest}"),
                    "size": pkg.len()
                }
            ]
        })),
    )]));

    let check = Command::new(aitm_bin())
        .args(["update", "--check"])
        .env("AITM_UPDATE_API_URL", server.url("/releases/latest"))
        .env("AITM_UPDATE_APPLICATIONS_DIR", "")
        .output()
        .unwrap();
    assert!(check.status.success());
    let stdout = String::from_utf8(check.stdout).unwrap();
    assert!(stdout.contains("v9.9.9"), "{stdout}");
    assert!(stdout.contains("update-available"), "{stdout}");
    assert!(stdout.contains(release_url), "{stdout}");
    assert!(stdout.contains("홈 업데이트 배너 추가"), "{stdout}");

    let check_json = Command::new(aitm_bin())
        .args(["update", "--check", "--json"])
        .env("AITM_UPDATE_API_URL", server.url("/releases/latest"))
        .env("AITM_UPDATE_APPLICATIONS_DIR", "")
        .output()
        .unwrap();
    assert!(check_json.status.success());
    let value: serde_json::Value = serde_json::from_slice(&check_json.stdout).unwrap();
    assert_eq!(value["status"], "update_available");
    assert_eq!(value["latest_version"], "9.9.9");
    assert_eq!(value["can_self_update"], false);
    assert_eq!(value["install_target"]["kind"], "unsupported");
    assert_eq!(value["install_target"]["reason"], "development_build");
    assert_eq!(value["asset"]["name"], platform_asset_name());

    // Running `aitm update` from cargo target/debug with no writable Applications target exits 0 cleanly with explanation + verified URL.
    let dev_apply = Command::new(aitm_bin())
        .args(["update", "--yes"])
        .env("AITM_UPDATE_API_URL", server.url("/releases/latest"))
        .env("AITM_UPDATE_APPLICATIONS_DIR", "")
        .output()
        .unwrap();
    assert!(
        dev_apply.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&dev_apply.stderr)
    );
    let dev_stdout = String::from_utf8(dev_apply.stdout).unwrap();
    assert!(
        dev_stdout.contains("manual-update-required"),
        "{dev_stdout}"
    );
    assert!(dev_stdout.contains("개발 빌드 경로"), "{dev_stdout}");
    assert!(dev_stdout.contains(release_url), "{dev_stdout}");

    let dev_json = Command::new(aitm_bin())
        .args(["update", "--json"])
        .env("AITM_UPDATE_API_URL", server.url("/releases/latest"))
        .env("AITM_UPDATE_APPLICATIONS_DIR", "")
        .output()
        .unwrap();
    assert!(dev_json.status.success());
    let dev_val: serde_json::Value = serde_json::from_slice(&dev_json.stdout).unwrap();
    assert_eq!(dev_val["status"], "manual_update_required");
    assert_eq!(dev_val["applied"], false);
    assert_eq!(dev_val["release_url"], release_url);
    assert_eq!(dev_val["install_target"]["reason"], "development_build");

    // Only API metadata requests should have been made (never any download request).
    assert!(server.paths().iter().all(|p| p == "/releases/latest"));
}

#[cfg(any(target_os = "macos", windows))]
fn stage_fake_installed_cli(root: &Path) -> (PathBuf, PathBuf) {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        let app = root.join("Applications").join("AITM.app");
        let macos = app.join("Contents").join("MacOS");
        fs::create_dir_all(&macos).unwrap();
        let installed_cli = macos.join("aitm");
        fs::copy(aitm_bin(), &installed_cli).unwrap();
        fs::set_permissions(&installed_cli, fs::Permissions::from_mode(0o755)).unwrap();
        let desktop_marker = macos.join("aitm-desktop");
        fs::write(&desktop_marker, b"old-v0.1.1-desktop").unwrap();
        fs::write(macos.join("aitm-daemon"), b"old-daemon").unwrap();
        fs::write(
            app.join("Contents").join("Info.plist"),
            format!("<plist><string>{MACOS_BUNDLE_ID}</string></plist>"),
        )
        .unwrap();
        (installed_cli, desktop_marker)
    }
    #[cfg(windows)]
    {
        let dir = root.join("AITM");
        fs::create_dir_all(&dir).unwrap();
        let installed_cli = dir.join("aitm.exe");
        fs::copy(aitm_bin(), &installed_cli).unwrap();
        let desktop_marker = dir.join("aitm-desktop.exe");
        fs::write(&desktop_marker, b"old-v0.1.1-desktop").unwrap();
        fs::write(dir.join("aitm-daemon.exe"), b"old-daemon").unwrap();
        (installed_cli, desktop_marker)
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn update_rejects_sha256_mismatch_and_applies_valid_package_in_installed_layout() {
    let pkg = build_platform_package(b"new-v9.9.9-desktop");
    let good_digest = sha256_hex(&pkg);
    let bad_digest = "0".repeat(64);
    let asset_name = platform_asset_name();

    // Start a server where download URL shares the same mock origin via dynamic listener address.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let req_log = requests.clone();

    let routes = HashMap::from([
        (
            "/releases/bad-digest".to_owned(),
            MockResponse::ok_json(serde_json::json!({
                "tag_name": "v9.9.9",
                "html_url": "https://github.com/bengHak/ai-taskmanager/releases/tag/v9.9.9",
                "assets": [{
                    "name": asset_name,
                    "browser_download_url": format!("{base_url}/download/{asset_name}"),
                    "digest": format!("sha256:{bad_digest}"),
                    "size": pkg.len()
                }]
            })),
        ),
        (
            "/releases/good".to_owned(),
            MockResponse::ok_json(serde_json::json!({
                "tag_name": "v9.9.9",
                "html_url": "https://github.com/bengHak/ai-taskmanager/releases/tag/v9.9.9",
                "assets": [{
                    "name": asset_name,
                    "browser_download_url": format!("{base_url}/download/{asset_name}"),
                    "digest": format!("sha256:{good_digest}"),
                    "size": pkg.len()
                }]
            })),
        ),
        (
            format!("/download/{asset_name}"),
            MockResponse::ok_bytes(pkg),
        ),
    ]);

    let handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut request_line = String::new();
                    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                        continue;
                    }
                    let path = request_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_owned();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                    }
                    req_log.lock().unwrap().push(path.clone());
                    let resp = routes
                        .get(&path)
                        .cloned()
                        .unwrap_or_else(|| MockResponse::status(404));
                    let mut head = format!(
                        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        resp.status,
                        if resp.status == 200 {
                            "OK"
                        } else {
                            "Not Found"
                        },
                        resp.declared_length.unwrap_or(resp.body.len())
                    );
                    for (k, v) in &resp.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&resp.body);
                    let _ = stream.flush();
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    // 1. SHA-256 mismatch is rejected and leaves installed files untouched.
    let bad_dir = TempDir::new("sha-mismatch");
    let (bad_cli, bad_marker) = stage_fake_installed_cli(bad_dir.path());
    let mismatch = Command::new(&bad_cli)
        .args(["update", "--yes"])
        .env("AITM_HOME", bad_dir.path().join("home"))
        .env(
            "AITM_UPDATE_API_URL",
            format!("{base_url}/releases/bad-digest"),
        )
        .output()
        .unwrap();
    assert!(
        !mismatch.status.success(),
        "expected SHA-256 mismatch to fail"
    );
    let stderr = String::from_utf8_lossy(&mismatch.stderr);
    assert!(stderr.contains("SHA-256"), "stderr: {stderr}");
    assert_eq!(fs::read(&bad_marker).unwrap(), b"old-v0.1.1-desktop");

    // 2. Valid digest downloads, verifies, stages, and swaps atomically via detached helper.
    let good_dir = TempDir::new("apply-ok");
    let good_home = good_dir.path().join("home");
    let (good_cli, good_marker) = stage_fake_installed_cli(good_dir.path());
    let applied = Command::new(&good_cli)
        .args(["update", "--json"])
        .env("AITM_HOME", &good_home)
        .env("AITM_UPDATE_API_URL", format!("{base_url}/releases/good"))
        .output()
        .unwrap();
    assert!(
        applied.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let val: serde_json::Value = serde_json::from_slice(&applied.stdout).unwrap();
    assert_eq!(val["status"], "applying");
    assert_eq!(val["applied"], true);
    assert_eq!(val["digest_verified"], true);
    assert_eq!(val["sha256"], good_digest);

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if fs::read(&good_marker).is_ok_and(|bytes| bytes == b"new-v9.9.9-desktop")
            && fs::read(&good_cli).is_ok_and(|bytes| bytes == b"new-cli")
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for detached swap; marker={:?}, cli_len={:?}",
            fs::read(&good_marker),
            fs::metadata(&good_cli).map(|m| m.len())
        );
        thread::sleep(Duration::from_millis(100));
    }

    #[cfg(target_os = "macos")]
    {
        let log_path = good_home.join(aitm::update::UPDATE_LOG_FILENAME);
        let log_deadline = Instant::now() + Duration::from_secs(5);
        while !fs::read_to_string(&log_path)
            .is_ok_and(|s| s.contains("Successfully installed update"))
        {
            assert!(
                Instant::now() < log_deadline,
                "expected update log at {}",
                log_path.display()
            );
            thread::sleep(Duration::from_millis(50));
        }
    }

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
    assert!(
        requests
            .lock()
            .unwrap()
            .iter()
            .any(|p| p == &format!("/download/{asset_name}"))
    );
}

#[cfg(target_os = "macos")]
#[test]
fn update_from_dev_build_installs_into_mock_applications_dir_and_logs() {
    let pkg_v1 = build_platform_package(b"v9.9.9-fresh-install");
    let digest_v1 = sha256_hex(&pkg_v1);
    let pkg_v2 = build_platform_package(b"v9.9.10-replaced-install");
    let digest_v2 = sha256_hex(&pkg_v2);
    let asset_name = platform_asset_name();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");
    listener.set_nonblocking(true).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();

    let routes = HashMap::from([
        (
            "/releases/v1".to_owned(),
            MockResponse::ok_json(serde_json::json!({
                "tag_name": "v9.9.9",
                "html_url": "https://github.com/bengHak/ai-taskmanager/releases/tag/v9.9.9",
                "assets": [{
                    "name": asset_name,
                    "browser_download_url": format!("{base_url}/download/v1.zip"),
                    "digest": format!("sha256:{digest_v1}"),
                    "size": pkg_v1.len()
                }]
            })),
        ),
        (
            "/releases/v2".to_owned(),
            MockResponse::ok_json(serde_json::json!({
                "tag_name": "v9.9.10",
                "html_url": "https://github.com/bengHak/ai-taskmanager/releases/tag/v9.9.10",
                "assets": [{
                    "name": asset_name,
                    "browser_download_url": format!("{base_url}/download/v2.zip"),
                    "digest": format!("sha256:{digest_v2}"),
                    "size": pkg_v2.len()
                }]
            })),
        ),
        (
            "/download/v1.zip".to_owned(),
            MockResponse::ok_bytes(pkg_v1),
        ),
        (
            "/download/v2.zip".to_owned(),
            MockResponse::ok_bytes(pkg_v2),
        ),
    ]);

    let handle = thread::spawn(move || {
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut request_line = String::new();
                    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
                        continue;
                    }
                    let path = request_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("/")
                        .to_owned();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 || line.trim().is_empty() {
                            break;
                        }
                    }
                    let resp = routes
                        .get(&path)
                        .cloned()
                        .unwrap_or_else(|| MockResponse::status(404));
                    let mut head = format!(
                        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                        resp.status,
                        if resp.status == 200 {
                            "OK"
                        } else {
                            "Not Found"
                        },
                        resp.declared_length.unwrap_or(resp.body.len())
                    );
                    for (k, v) in &resp.headers {
                        head.push_str(&format!("{k}: {v}\r\n"));
                    }
                    head.push_str("\r\n");
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(&resp.body);
                    let _ = stream.flush();
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
    });

    let temp = TempDir::new("apps-fallback-cli");
    let mock_apps = temp.path().join("MockApplications");
    let mock_home = temp.path().join("home");
    let installed_app = mock_apps.join("AITM.app");
    let installed_desktop = installed_app.join("Contents/MacOS/aitm-desktop");
    let orig_cli_len = fs::metadata(aitm_bin()).unwrap().len();

    // 1. Check reports macos_applications_install with destination path cleanly.
    let check_json = Command::new(aitm_bin())
        .args(["update", "--check", "--json"])
        .env("AITM_HOME", &mock_home)
        .env("AITM_UPDATE_APPLICATIONS_DIR", &mock_apps)
        .env("AITM_UPDATE_API_URL", format!("{base_url}/releases/v1"))
        .output()
        .unwrap();
    assert!(check_json.status.success());
    let val: serde_json::Value = serde_json::from_slice(&check_json.stdout).unwrap();
    assert_eq!(val["status"], "update_available");
    assert_eq!(val["can_self_update"], true);
    assert_eq!(val["install_target"]["kind"], "macos_applications_install");
    assert_eq!(
        val["install_target"]["path"],
        installed_app.display().to_string()
    );

    let check_human = Command::new(aitm_bin())
        .args(["update", "--check"])
        .env("AITM_HOME", &mock_home)
        .env("AITM_UPDATE_APPLICATIONS_DIR", &mock_apps)
        .env("AITM_UPDATE_API_URL", format!("{base_url}/releases/v1"))
        .output()
        .unwrap();
    assert!(check_human.status.success());
    let human_stdout = String::from_utf8(check_human.stdout).unwrap();
    assert!(
        human_stdout.contains(&installed_app.display().to_string()),
        "{human_stdout}"
    );

    // 2. Fresh install into non-existent MockApplications/AITM.app succeeds and writes last-update.log.
    let apply_v1 = Command::new(aitm_bin())
        .args(["update", "--json"])
        .env("AITM_HOME", &mock_home)
        .env("AITM_UPDATE_APPLICATIONS_DIR", &mock_apps)
        .env("AITM_UPDATE_API_URL", format!("{base_url}/releases/v1"))
        .output()
        .unwrap();
    assert!(
        apply_v1.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&apply_v1.stderr)
    );
    let v1_val: serde_json::Value = serde_json::from_slice(&apply_v1.stdout).unwrap();
    assert_eq!(v1_val["status"], "applying");
    assert_eq!(v1_val["applied"], true);
    assert_eq!(
        v1_val["install_target"]["kind"],
        "macos_applications_install"
    );

    let deadline = Instant::now() + Duration::from_secs(30);
    while fs::read(&installed_desktop).ok().as_deref() != Some(b"v9.9.9-fresh-install") {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for fresh Applications install"
        );
        thread::sleep(Duration::from_millis(100));
    }
    let log_path = mock_home.join(aitm::update::UPDATE_LOG_FILENAME);
    let log_deadline = Instant::now() + Duration::from_secs(5);
    while !fs::read_to_string(&log_path).is_ok_and(|s| s.contains("Successfully installed update"))
    {
        assert!(
            Instant::now() < log_deadline,
            "expected update log at {}",
            log_path.display()
        );
        thread::sleep(Duration::from_millis(50));
    }

    // 3. Subsequent update replaces existing MockApplications/AITM.app while leaving Cargo target/ untouched.
    let apply_v2 = Command::new(aitm_bin())
        .args(["update", "--yes"])
        .env("AITM_HOME", &mock_home)
        .env("AITM_UPDATE_APPLICATIONS_DIR", &mock_apps)
        .env("AITM_UPDATE_API_URL", format!("{base_url}/releases/v2"))
        .output()
        .unwrap();
    assert!(
        apply_v2.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&apply_v2.stderr)
    );
    let v2_stdout = String::from_utf8(apply_v2.stdout).unwrap();
    assert!(
        v2_stdout.contains(&installed_app.display().to_string()),
        "{v2_stdout}"
    );

    let deadline2 = Instant::now() + Duration::from_secs(30);
    while fs::read(&installed_desktop).ok().as_deref() != Some(b"v9.9.10-replaced-install") {
        assert!(
            Instant::now() < deadline2,
            "timed out waiting for Applications replacement"
        );
        thread::sleep(Duration::from_millis(100));
    }
    assert_eq!(fs::metadata(aitm_bin()).unwrap().len(), orig_cli_len);

    stop.store(true, Ordering::Relaxed);
    let _ = handle.join();
}

#[test]
fn update_help_and_unknown_flags() {
    let help = Command::new(aitm_bin())
        .args(["update", "--help"])
        .output()
        .unwrap();
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("aitm update"));

    let bad = Command::new(aitm_bin())
        .args(["update", "--unknown-flag"])
        .output()
        .unwrap();
    assert!(!bad.status.success());
}
