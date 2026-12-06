use crate::{settings, style::now};
use anyhow::{Context as AnyhowContext, Result, anyhow, bail, ensure};
use gpui::{App, Entity};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, mpsc},
    thread,
    time::Duration,
};
use ureq::{
    Agent,
    tls::{RootCerts, TlsConfig, TlsProvider},
};
use url::{Host, Url};
use zip::ZipArchive;

pub(super) const DEFAULT_API_URL: &str =
    "https://api.github.com/repos/bengHak/ai-taskmanager/releases/latest";
pub(super) const RELEASES_FALLBACK_URL: &str = "https://github.com/bengHak/ai-taskmanager/releases";
pub(super) const UPDATE_API_URL_ENV: &str = "AITM_UPDATE_API_URL";
pub(super) const DISABLE_UPDATE_CHECK_ENV: &str = "AITM_DISABLE_UPDATE_CHECK";
const DISABLE_AUTO_UPDATE_SETTING: &str = "disable-auto-update-check";

const USER_AGENT: &str = concat!(
    "AITM/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/bengHak/ai-taskmanager)"
);
const GITHUB_ACCEPT: &str = "application/vnd.github+json";
const GITHUB_API_VERSION: &str = "2022-11-28";

const API_TIMEOUT: Duration = Duration::from_secs(12);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);
const RECV_BODY_TIMEOUT: Duration = Duration::from_secs(60);

const MAX_API_RESPONSE_BYTES: u64 = 1024 * 1024;
const MAX_DOWNLOAD_BYTES: u64 = 256 * 1024 * 1024;
const MAX_EXTRACTED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 4096;
const MAX_REDIRECTS: usize = 5;

const MACOS_BUNDLE_ID: &str = "org.aitm.desktop";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(super) enum Platform {
    MacosArm64,
    MacosX64,
    WindowsX64,
    Unsupported,
}

impl Platform {
    pub(super) fn current() -> Self {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        {
            Self::MacosArm64
        }
        #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
        {
            Self::MacosX64
        }
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        {
            Self::WindowsX64
        }
        #[cfg(not(any(
            all(target_os = "macos", target_arch = "aarch64"),
            all(target_os = "macos", target_arch = "x86_64"),
            all(target_os = "windows", target_arch = "x86_64"),
        )))]
        {
            Self::Unsupported
        }
    }

    pub(super) fn asset_candidates(self) -> &'static [&'static str] {
        match self {
            Self::MacosArm64 => &["AITM-macos-arm64.zip", "AITM-macos-universal.zip"],
            Self::MacosX64 => &[
                "AITM-macos-x64.zip",
                "AITM-macos-x86_64.zip",
                "AITM-macos-universal.zip",
            ],
            Self::WindowsX64 => &["AITM-windows-x64.zip"],
            Self::Unsupported => &[],
        }
    }

    pub(super) fn expected_asset_name(self) -> Option<&'static str> {
        self.asset_candidates().first().copied()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UrlPolicy {
    StrictGitHub,
    TestOverride {
        scheme: String,
        host: String,
        port: Option<u16>,
    },
}

impl UrlPolicy {
    pub(super) fn from_api_url(api_url: &str, is_override: bool) -> Result<Self> {
        let parsed = Url::parse(api_url).context("업데이트 API 주소 형식이 올바르지 않습니다.")?;
        if !is_override {
            let policy = Self::StrictGitHub;
            policy.validate_api_url(api_url)?;
            return Ok(policy);
        }
        ensure!(
            matches!(parsed.scheme(), "http" | "https"),
            "테스트 업데이트 API 주소는 http 또는 https여야 합니다."
        );
        ensure!(
            parsed.username().is_empty() && parsed.password().is_none(),
            "업데이트 주소에 인증 정보를 포함할 수 없습니다."
        );
        let host = parsed
            .host_str()
            .map(str::to_ascii_lowercase)
            .context("테스트 업데이트 API 주소에 호스트가 없습니다.")?;
        Ok(Self::TestOverride {
            scheme: parsed.scheme().to_owned(),
            host,
            port: parsed.port_or_known_default(),
        })
    }

    fn matches_test_origin(&self, url: &Url) -> bool {
        let Self::TestOverride { scheme, host, port } = self else {
            return false;
        };
        url.username().is_empty()
            && url.password().is_none()
            && url.scheme() == scheme
            && url.host_str().is_some_and(|h| h.eq_ignore_ascii_case(host))
            && url.port_or_known_default() == *port
    }

    fn is_strict_https_default_port(url: &Url) -> bool {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none()
    }

    fn is_trusted_github_download_host(url: &Url) -> bool {
        let Some(Host::Domain(domain)) = url.host() else {
            return false;
        };
        let host = domain.to_ascii_lowercase();
        if host.ends_with('.') || host.starts_with('.') || host.contains("..") {
            return false;
        }
        matches!(host.as_str(), "github.com" | "api.github.com")
            || host
                .strip_suffix(".githubusercontent.com")
                .is_some_and(|sub| !sub.is_empty())
    }

    pub(super) fn validate_api_url(&self, raw: &str) -> Result<Url> {
        let parsed = Url::parse(raw).context("업데이트 API 주소 형식이 올바르지 않습니다.")?;
        if self.matches_test_origin(&parsed) {
            return Ok(parsed);
        }
        ensure!(
            Self::is_strict_https_default_port(&parsed),
            "신뢰할 수 없는 업데이트 API 프로토콜입니다. HTTPS만 허용합니다."
        );
        let Some(Host::Domain(domain)) = parsed.host() else {
            bail!("신뢰할 수 없는 업데이트 API 호스트입니다.");
        };
        let host = domain.to_ascii_lowercase();
        ensure!(
            host == "api.github.com"
                && (parsed.path().starts_with("/repos/bengHak/ai-taskmanager/")
                    || parsed.path().starts_with("/repositories/")),
            "신뢰할 수 없는 업데이트 API 호스트입니다: {host}"
        );
        Ok(parsed)
    }

    pub(super) fn validate_download_url(&self, raw: &str) -> Result<Url> {
        let parsed = Url::parse(raw).context("다운로드 주소 형식이 올바르지 않습니다.")?;
        if self.matches_test_origin(&parsed) {
            return Ok(parsed);
        }
        ensure!(
            Self::is_strict_https_default_port(&parsed),
            "안전하지 않은 다운로드 주소입니다. HTTPS만 허용합니다."
        );
        ensure!(
            Self::is_trusted_github_download_host(&parsed),
            "신뢰할 수 없는 다운로드 호스트입니다: {}",
            parsed.host_str().unwrap_or("(없음)")
        );
        Ok(parsed)
    }

    pub(super) fn validate_release_page_url(&self, raw: &str) -> Option<String> {
        let parsed = Url::parse(raw).ok()?;
        if self.matches_test_origin(&parsed) {
            return Some(parsed.into());
        }
        if !Self::is_strict_https_default_port(&parsed) {
            return None;
        }
        let Some(Host::Domain(domain)) = parsed.host() else {
            return None;
        };
        let host = domain.to_ascii_lowercase();
        if host == "github.com"
            && (parsed.path() == "/bengHak/ai-taskmanager"
                || parsed.path().starts_with("/bengHak/ai-taskmanager/"))
        {
            Some(parsed.into())
        } else {
            None
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub sha256: Option<String>,
    pub size: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UnsupportedReason {
    DevelopmentBuild,
    NotAppBundle,
    AppTranslocated,
    NotPortableInstall,
    ReadOnlyLocation,
    UnsupportedPlatform,
}

impl UnsupportedReason {
    pub(super) fn message(&self) -> &'static str {
        match self {
            Self::DevelopmentBuild => {
                "개발 빌드 경로(target/debug 등)에서 실행 중이므로 자동 교체를 건너뜁니다. 릴리즈 페이지에서 배포본을 직접 확인하세요."
            }
            Self::NotAppBundle => {
                "AITM.app 번들 외부에서 실행 중이므로 앱 자동 교체를 지원하지 않습니다. 릴리즈 페이지에서 AITM.app 배포본을 받아 주세요."
            }
            Self::AppTranslocated => {
                "임시 격리 경로(App Translocation)에서 실행 중입니다. AITM.app을 응용 프로그램 폴더로 옮긴 뒤 업데이트하거나 릴리즈 페이지를 열어 주세요."
            }
            Self::NotPortableInstall => {
                "설치된 배포 폴더 구조를 확인할 수 없어 자동 교체를 건너뜁니다. 릴리즈 페이지에서 새 버전을 받아 주세요."
            }
            Self::ReadOnlyLocation => {
                "설치 폴더에 쓰기 권한이 없어 자동 교체를 진행할 수 없습니다. 릴리즈 페이지에서 새 버전을 받아 직접 교체해 주세요."
            }
            Self::UnsupportedPlatform => {
                "현재 운영체제 또는 아키텍처에서는 자동 업데이트를 지원하지 않습니다. 릴리즈 페이지에서 직접 확인해 주세요."
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum InstallTarget {
    MacosAppBundle { app_path: PathBuf },
    WindowsPortableDir { install_dir: PathBuf },
    Unsupported(UnsupportedReason),
}

impl InstallTarget {
    pub(super) fn supports_in_place(&self) -> bool {
        !matches!(self, Self::Unsupported(_))
    }

    pub(super) fn unsupported_reason(&self) -> Option<&UnsupportedReason> {
        match self {
            Self::Unsupported(reason) => Some(reason),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AvailableUpdate {
    pub current_version: String,
    pub latest_version: String,
    pub tag_name: String,
    pub release_name: Option<String>,
    pub published_at: Option<String>,
    pub notes: String,
    pub notes_truncated: bool,
    pub html_url: String,
    pub asset: Option<ReleaseAsset>,
    pub install_target: InstallTarget,
}

impl AvailableUpdate {
    pub(super) fn can_self_update(&self) -> bool {
        self.asset.is_some() && self.install_target.supports_in_place()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CheckOutcome {
    UpToDate { latest_tag: String },
    UpdateAvailable(Box<AvailableUpdate>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum StageProgress {
    Downloading { downloaded: u64, total: Option<u64> },
    Verifying,
    Extracting,
    Validating,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct StagedUpdate {
    pub staging_root: PathBuf,
    pub payload_path: PathBuf,
    pub target: InstallTarget,
    pub sha256: String,
    pub digest_verified: bool,
}

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    digest: Option<String>,
    #[serde(default)]
    size: Option<u64>,
}

pub(super) fn auto_update_check_enabled() -> bool {
    !aitm::ipc::dir().is_ok_and(|dir| dir.join(DISABLE_AUTO_UPDATE_SETTING).is_file())
}

pub(super) fn save_auto_update_check(on: bool) -> io::Result<()> {
    settings::save_toggle(DISABLE_AUTO_UPDATE_SETTING, !on)
}

fn env_flag_truthy(value: Option<&std::ffi::OsStr>) -> bool {
    let Some(raw) = value.and_then(|v| v.to_str()) else {
        return false;
    };
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

pub(super) fn should_auto_check_on_startup_with(
    has_aitm_home: bool,
    disable_env: Option<&std::ffi::OsStr>,
    pref_enabled: bool,
) -> bool {
    !has_aitm_home && !env_flag_truthy(disable_env) && pref_enabled
}

pub(super) fn should_auto_check_on_startup() -> bool {
    should_auto_check_on_startup_with(
        std::env::var_os("AITM_HOME").is_some(),
        std::env::var_os(DISABLE_UPDATE_CHECK_ENV).as_deref(),
        auto_update_check_enabled(),
    )
}

pub(super) fn configured_api_endpoint() -> Result<(String, UrlPolicy)> {
    match std::env::var(UPDATE_API_URL_ENV) {
        Ok(raw) if !raw.trim().is_empty() => {
            let trimmed = raw.trim().to_owned();
            let policy = UrlPolicy::from_api_url(&trimmed, true)?;
            Ok((trimmed, policy))
        }
        _ => Ok((DEFAULT_API_URL.to_owned(), UrlPolicy::StrictGitHub)),
    }
}

pub(super) fn parse_version(raw: &str) -> Option<Version> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    Version::parse(normalized).ok()
}

pub(super) fn is_newer_version(current: &Version, latest: &Version) -> bool {
    if current.pre.is_empty() && !latest.pre.is_empty() {
        return false;
    }
    latest > current
}

pub(super) fn parse_sha256_digest(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .context("지원하지 않는 무결성 해시 형식입니다. sha256만 지원합니다.")?;
    ensure!(
        hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()),
        "SHA-256 다이제스트 형식이 올바르지 않습니다."
    );
    Ok(hex.to_ascii_lowercase())
}

fn select_asset(
    assets: &[GitHubAsset],
    platform: Platform,
    policy: &UrlPolicy,
) -> Result<Option<ReleaseAsset>> {
    for candidate in platform.asset_candidates() {
        let matched = assets.iter().find(|a| a.name == *candidate).or_else(|| {
            assets
                .iter()
                .find(|a| a.name.eq_ignore_ascii_case(candidate))
        });
        if let Some(asset) = matched {
            let validated_url = policy.validate_download_url(&asset.browser_download_url)?;
            let sha256 = match asset.digest.as_deref() {
                Some(raw) if !raw.trim().is_empty() => Some(parse_sha256_digest(raw)?),
                _ => None,
            };
            return Ok(Some(ReleaseAsset {
                name: asset.name.clone(),
                download_url: validated_url.into(),
                sha256,
                size: asset.size,
            }));
        }
    }
    Ok(None)
}

pub(super) fn summarize_release_notes(raw: &str) -> (String, bool) {
    const MAX_LINES: usize = 8;
    const MAX_CHARS: usize = 520;

    let normalized = raw.replace("\r\n", "\n");
    let mut cleaned = Vec::new();
    let mut in_html_comment = false;

    for raw_line in normalized.lines() {
        let mut line = raw_line.trim();
        if line.starts_with("<!--") {
            in_html_comment = !line.contains("-->");
            continue;
        }
        if in_html_comment {
            if line.contains("-->") {
                in_html_comment = false;
            }
            continue;
        }
        line = line.trim_start_matches('#').trim();
        if line.is_empty() {
            continue;
        }
        cleaned.push(line.to_owned());
    }

    let mut out = String::new();
    let mut total_chars = 0usize;
    let mut truncated = false;

    for (idx, line) in cleaned.iter().enumerate() {
        if idx >= MAX_LINES {
            truncated = true;
            break;
        }
        let sep_len = usize::from(!out.is_empty());
        let line_chars = line.chars().count();
        if total_chars + sep_len + line_chars > MAX_CHARS {
            let budget = MAX_CHARS.saturating_sub(total_chars + sep_len + 1);
            if budget > 0 {
                if !out.is_empty() {
                    out.push('\n');
                }
                for ch in line.chars().take(budget) {
                    out.push(ch);
                }
                out.push('…');
            }
            truncated = true;
            break;
        }
        if !out.is_empty() {
            out.push('\n');
            total_chars += 1;
        }
        out.push_str(line);
        total_chars += line_chars;
    }

    (out, truncated)
}

fn format_published_date(raw: Option<&str>) -> Option<String> {
    let text = raw?.trim();
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(text) {
        return Some(
            dt.with_timezone(&chrono::Local)
                .format("%Y-%m-%d")
                .to_string(),
        );
    }
    text.get(..10)
        .filter(|prefix| prefix.len() == 10 && prefix.as_bytes()[4] == b'-')
        .map(str::to_owned)
}

fn format_bytes(bytes: u64) -> String {
    const MIB: f64 = 1024.0 * 1024.0;
    const KIB: f64 = 1024.0;
    if bytes as f64 >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB)
    } else if bytes as f64 >= KIB {
        format!("{:.0} KiB", bytes as f64 / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn normalized_path_segments(path: &Path) -> Vec<String> {
    path.to_string_lossy()
        .split(['/', '\\'])
        .filter(|segment| !segment.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

pub(super) fn is_cargo_target_path(path: &Path) -> bool {
    let segments = normalized_path_segments(path);
    for (idx, seg) in segments.iter().enumerate() {
        if !seg.eq_ignore_ascii_case("target") {
            continue;
        }
        let next = segments.get(idx + 1).map(|s| s.to_ascii_lowercase());
        let after_next = segments.get(idx + 2).map(|s| s.to_ascii_lowercase());
        if matches!(next.as_deref(), Some("debug" | "release")) {
            return true;
        }
        if matches!(after_next.as_deref(), Some("debug" | "release")) {
            return true;
        }
    }
    for ancestor in path.ancestors() {
        if ancestor
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("target"))
            && ancestor
                .parent()
                .is_some_and(|parent| parent.join("Cargo.toml").is_file())
        {
            return true;
        }
    }
    false
}

fn probe_dir_writable(dir: &Path) -> bool {
    if !dir.is_dir() {
        return false;
    }
    let probe = dir.join(format!(".aitm-update-probe-{}", uuid::Uuid::new_v4()));
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub(super) fn detect_install_target_from<F, G>(
    exe_path: &Path,
    platform: Platform,
    is_writable: F,
    file_exists: G,
) -> InstallTarget
where
    F: Fn(&Path) -> bool,
    G: Fn(&Path) -> bool,
{
    let raw = exe_path.to_string_lossy();
    match platform {
        Platform::MacosArm64 | Platform::MacosX64 => {
            if raw.contains("/AppTranslocation/") || raw.contains("\\AppTranslocation\\") {
                return InstallTarget::Unsupported(UnsupportedReason::AppTranslocated);
            }
            if is_cargo_target_path(exe_path) {
                return InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild);
            }
            let Some(macos_dir) = exe_path.parent() else {
                return InstallTarget::Unsupported(UnsupportedReason::NotAppBundle);
            };
            let Some(contents_dir) = macos_dir.parent() else {
                return InstallTarget::Unsupported(UnsupportedReason::NotAppBundle);
            };
            let Some(app_path) = contents_dir.parent() else {
                return InstallTarget::Unsupported(UnsupportedReason::NotAppBundle);
            };
            let is_bundle = macos_dir.file_name().and_then(|n| n.to_str()) == Some("MacOS")
                && contents_dir.file_name().and_then(|n| n.to_str()) == Some("Contents")
                && app_path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
                && file_exists(&contents_dir.join("Info.plist"));
            if !is_bundle {
                return InstallTarget::Unsupported(UnsupportedReason::NotAppBundle);
            }
            let Some(parent) = app_path.parent() else {
                return InstallTarget::Unsupported(UnsupportedReason::ReadOnlyLocation);
            };
            if !is_writable(parent) {
                return InstallTarget::Unsupported(UnsupportedReason::ReadOnlyLocation);
            }
            InstallTarget::MacosAppBundle {
                app_path: app_path.to_path_buf(),
            }
        }
        Platform::WindowsX64 => {
            if is_cargo_target_path(exe_path) {
                return InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild);
            }
            let Some(install_dir) = exe_path.parent() else {
                return InstallTarget::Unsupported(UnsupportedReason::NotPortableInstall);
            };
            let looks_portable = file_exists(&install_dir.join("aitm-daemon.exe"))
                || file_exists(&install_dir.join("aitm.exe"))
                || file_exists(&install_dir.join("Start AITM.cmd"));
            if !looks_portable {
                return InstallTarget::Unsupported(UnsupportedReason::NotPortableInstall);
            }
            if !is_writable(install_dir) {
                return InstallTarget::Unsupported(UnsupportedReason::ReadOnlyLocation);
            }
            InstallTarget::WindowsPortableDir {
                install_dir: install_dir.to_path_buf(),
            }
        }
        Platform::Unsupported => InstallTarget::Unsupported(UnsupportedReason::UnsupportedPlatform),
    }
}

pub(super) fn detect_install_target() -> InstallTarget {
    let Ok(exe) = std::env::current_exe() else {
        return InstallTarget::Unsupported(UnsupportedReason::UnsupportedPlatform);
    };
    detect_install_target_from(&exe, Platform::current(), probe_dir_writable, |p| {
        p.is_file()
    })
}

fn build_http_agent(policy: &UrlPolicy, timeout: Duration, recv_body: Option<Duration>) -> Agent {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .build();
    let mut builder = Agent::config_builder()
        .tls_config(tls)
        .https_only(matches!(policy, UrlPolicy::StrictGitHub))
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_global(Some(timeout));
    if let Some(recv) = recv_body {
        builder = builder.timeout_recv_body(Some(recv));
    }
    builder.build().new_agent()
}

fn get_with_validated_redirects(
    agent: &Agent,
    initial_url: &str,
    policy: &UrlPolicy,
    github_api: bool,
) -> Result<ureq::http::Response<ureq::Body>> {
    let mut current = if github_api {
        policy.validate_api_url(initial_url)?
    } else {
        policy.validate_download_url(initial_url)?
    };
    for hop in 0..=MAX_REDIRECTS {
        let mut req = agent.get(current.as_str());
        if github_api && hop == 0 {
            req = req
                .header("Accept", GITHUB_ACCEPT)
                .header("X-GitHub-Api-Version", GITHUB_API_VERSION);
        }
        let response = req
            .call()
            .map_err(|err| anyhow!("네트워크 요청에 실패했습니다: {err}"))?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            ensure!(
                hop < MAX_REDIRECTS,
                "리다이렉트 횟수가 너무 많아 요청을 중단했습니다."
            );
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .context("리다이렉트 응답에 Location 헤더가 없습니다.")?;
            let next = current
                .join(location)
                .context("리다이렉트 주소 형식이 올바르지 않습니다.")?;
            current = if github_api {
                policy.validate_api_url(next.as_str())?
            } else {
                policy.validate_download_url(next.as_str())?
            };
            continue;
        }
        return Ok(response);
    }
    bail!("리다이렉트 횟수가 너무 많아 요청을 중단했습니다.")
}

pub(super) fn check_latest_release_with(
    api_url: &str,
    policy: &UrlPolicy,
    current_version_str: &str,
    platform: Platform,
    install_target: InstallTarget,
) -> Result<CheckOutcome> {
    let current =
        parse_version(current_version_str).context("현재 앱 버전 형식을 해석할 수 없습니다.")?;
    let agent = build_http_agent(policy, API_TIMEOUT, Some(API_TIMEOUT));
    let mut response = get_with_validated_redirects(&agent, api_url, policy, true)?;
    let status = response.status().as_u16();
    match status {
        200 => {}
        404 => bail!("공개된 GitHub 릴리즈를 아직 찾을 수 없습니다."),
        403 | 429 => {
            bail!(
                "GitHub API 요청 한도에 도달했습니다. 잠시 후 다시 시도하거나 릴리즈 페이지를 열어 주세요."
            )
        }
        other => bail!("GitHub 릴리즈 조회에 실패했습니다 (HTTP {other})."),
    }
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_API_RESPONSE_BYTES)
        .read_to_string()
        .map_err(|err| anyhow!("릴리즈 응답을 읽지 못했습니다: {err}"))?;
    let release: GitHubRelease =
        serde_json::from_str(&body).context("릴리즈 메타데이터 JSON을 해석하지 못했습니다.")?;
    ensure!(!release.draft, "공개되지 않은 초안 릴리즈입니다.");
    let latest = parse_version(&release.tag_name).ok_or_else(|| {
        anyhow!(
            "최신 릴리즈 태그 '{}'의 버전 형식을 해석할 수 없습니다.",
            release.tag_name
        )
    })?;
    if release.prerelease && current.pre.is_empty() {
        return Ok(CheckOutcome::UpToDate {
            latest_tag: format!("v{current}"),
        });
    }
    if !is_newer_version(&current, &latest) {
        return Ok(CheckOutcome::UpToDate {
            latest_tag: release.tag_name,
        });
    }
    let html_url = release
        .html_url
        .as_deref()
        .and_then(|raw| policy.validate_release_page_url(raw))
        .unwrap_or_else(|| RELEASES_FALLBACK_URL.to_owned());
    let asset = select_asset(&release.assets, platform, policy)?;
    let (notes, notes_truncated) =
        summarize_release_notes(release.body.as_deref().unwrap_or_default());
    Ok(CheckOutcome::UpdateAvailable(Box::new(AvailableUpdate {
        current_version: current.to_string(),
        latest_version: latest.to_string(),
        tag_name: release.tag_name,
        release_name: release.name.filter(|s| !s.trim().is_empty()),
        published_at: format_published_date(release.published_at.as_deref()),
        notes,
        notes_truncated,
        html_url,
        asset,
        install_target,
    })))
}

pub(super) fn check_latest_release() -> Result<CheckOutcome> {
    let (api_url, policy) = configured_api_endpoint()?;
    check_latest_release_with(
        &api_url,
        &policy,
        env!("CARGO_PKG_VERSION"),
        Platform::current(),
        detect_install_target(),
    )
}

fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

pub(super) fn compute_file_sha256(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

pub(super) fn verify_sha256(actual_hex: &str, expected_hex: &str) -> Result<()> {
    ensure!(
        actual_hex.eq_ignore_ascii_case(expected_hex),
        "다운로드 파일의 SHA-256 무결성 검증에 실패했습니다. 설치를 중단했습니다."
    );
    Ok(())
}

fn download_asset_to_file(
    asset: &ReleaseAsset,
    policy: &UrlPolicy,
    dest_path: &Path,
    mut on_progress: impl FnMut(u64, Option<u64>),
) -> Result<String> {
    let agent = build_http_agent(policy, DOWNLOAD_TIMEOUT, Some(RECV_BODY_TIMEOUT));
    let mut response = get_with_validated_redirects(&agent, &asset.download_url, policy, false)?;
    let status = response.status().as_u16();
    ensure!(
        status == 200,
        "업데이트 패키지 다운로드에 실패했습니다 (HTTP {status})."
    );
    let total = response.body().content_length().or(asset.size);
    if let Some(len) = total {
        ensure!(
            len <= MAX_DOWNLOAD_BYTES,
            "업데이트 패키지 크기가 허용 한도를 초과했습니다."
        );
    }
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD_BYTES + 1)
        .reader();
    let mut out = File::create(dest_path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut downloaded = 0u64;
    let mut last_reported = 0u64;
    on_progress(0, total);
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| anyhow!("다운로드 스트림을 읽지 못했습니다: {err}"))?;
        if n == 0 {
            break;
        }
        downloaded = downloaded
            .checked_add(n as u64)
            .context("다운로드 크기가 범위를 초과했습니다.")?;
        ensure!(
            downloaded <= MAX_DOWNLOAD_BYTES,
            "업데이트 패키지 크기가 허용 한도를 초과했습니다."
        );
        out.write_all(&buf[..n])?;
        hasher.update(&buf[..n]);
        if downloaded.saturating_sub(last_reported) >= 128 * 1024 {
            last_reported = downloaded;
            on_progress(downloaded, total);
        }
    }
    out.flush()?;
    on_progress(downloaded, total);
    Ok(hex_encode(&hasher.finalize()))
}

fn validate_archive_entry_path(raw_name: &str, enclosed: Option<&Path>) -> Result<PathBuf> {
    ensure!(
        !raw_name.is_empty(),
        "압축 파일에 비어 있는 경로가 포함되어 있습니다."
    );
    ensure!(
        !raw_name.contains('\0') && !raw_name.contains('\\') && !raw_name.contains(':'),
        "압축 파일에 허용되지 않는 경로 문자가 포함되어 있습니다: {raw_name}"
    );
    ensure!(
        !raw_name.starts_with('/'),
        "압축 파일에 절대 경로가 포함되어 있습니다: {raw_name}"
    );
    ensure!(
        !raw_name.split('/').any(|seg| seg == ".."),
        "압축 파일에 상위 경로 탐색(..)이 포함되어 있습니다: {raw_name}"
    );
    let rel = enclosed.with_context(|| {
        format!("압축 파일에 안전하지 않은 경로가 포함되어 있습니다: {raw_name}")
    })?;
    let mut clean = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                ensure!(
                    !text.contains(':'),
                    "압축 파일에 드라이브 문자가 포함되어 있습니다: {raw_name}"
                );
                clean.push(part);
            }
            _ => bail!(
                "압축 파일에 상위 경로 탐색(..) 또는 루트 경로가 포함되어 있습니다: {raw_name}"
            ),
        }
    }
    ensure!(
        !clean.as_os_str().is_empty(),
        "압축 파일에 비어 있는 경로가 포함되어 있습니다."
    );
    Ok(clean)
}

pub(super) fn extract_zip_safely(zip_path: &Path, dest_dir: &Path) -> Result<usize> {
    let file = File::open(zip_path).context("압축 파일을 열지 못했습니다.")?;
    let mut archive = ZipArchive::new(file).context("올바른 ZIP 파일이 아닙니다.")?;
    ensure!(
        archive.len() <= MAX_ARCHIVE_ENTRIES,
        "압축 파일의 항목 수가 허용 한도를 초과했습니다."
    );

    // Pass 1: validate every entry path, symlink status, and declared size before writing anything.
    let mut declared_total = 0u64;
    let mut validated_paths = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        ensure!(
            !entry.name_raw().contains(&b'\\') && !entry.name_raw().contains(&0),
            "압축 파일에 허용되지 않는 경로 바이트가 포함되어 있습니다."
        );
        let raw_name = entry
            .name()
            .context("압축 파일의 항목 이름을 읽지 못했습니다.")?
            .into_owned();
        let is_symlink = entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000);
        ensure!(
            !is_symlink,
            "압축 파일에 심볼릭 링크가 포함되어 있어 설치를 중단했습니다: {raw_name}"
        );
        let rel = validate_archive_entry_path(&raw_name, entry.enclosed_name().as_deref())?;
        declared_total = declared_total
            .checked_add(entry.size())
            .context("압축 해제 크기가 범위를 초과했습니다.")?;
        ensure!(
            declared_total <= MAX_EXTRACTED_BYTES,
            "압축 해제 크기가 허용 한도를 초과했습니다."
        );
        validated_paths.push(rel);
    }

    fs::create_dir_all(dest_dir)?;
    let dest_canon = fs::canonicalize(dest_dir)?;
    let mut extracted_files = 0usize;
    let mut actual_written = 0u64;
    let mut buf = [0u8; 64 * 1024];

    // Pass 2: extract entries with runtime byte-limit enforcement and containment verification.
    for (i, rel) in validated_paths.into_iter().enumerate() {
        if rel
            .components()
            .next()
            .is_some_and(|c| c.as_os_str() == "__MACOSX")
        {
            continue;
        }
        let mut entry = archive.by_index(i)?;
        let target = dest_canon.join(&rel);
        ensure!(
            target.starts_with(&dest_canon),
            "압축 해제 대상 경로가 작업 디렉터리를 벗어났습니다."
        );
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
            let parent_canon = fs::canonicalize(parent)?;
            ensure!(
                parent_canon.starts_with(&dest_canon),
                "압축 해제 대상 디렉터리가 작업 디렉터리를 벗어났습니다."
            );
        }
        let mut out = File::create(&target)?;
        loop {
            let n = entry.read(&mut buf)?;
            if n == 0 {
                break;
            }
            actual_written = actual_written
                .checked_add(n as u64)
                .context("압축 해제 크기가 범위를 초과했습니다.")?;
            ensure!(
                actual_written <= MAX_EXTRACTED_BYTES,
                "압축 해제 크기가 허용 한도를 초과했습니다."
            );
            out.write_all(&buf[..n])?;
        }
        out.flush()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Some(mode) = entry.unix_mode() {
                let sanitized = (mode & 0o777) | 0o600;
                fs::set_permissions(&target, fs::Permissions::from_mode(sanitized))?;
            }
        }
        extracted_files += 1;
    }

    Ok(extracted_files)
}

fn is_regular_non_symlink_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_file())
}

pub(super) fn validate_macos_staged_bundle(extracted_dir: &Path) -> Result<PathBuf> {
    let candidates = [
        extracted_dir.join("AITM").join("AITM.app"),
        extracted_dir.join("AITM.app"),
    ];
    let app = candidates
        .into_iter()
        .find(|p| p.is_dir())
        .context("압축 해제된 패키지에서 AITM.app 번들을 찾을 수 없습니다.")?;
    let macos_bin = app.join("Contents").join("MacOS");
    for binary in ["aitm-desktop", "aitm-daemon", "aitm"] {
        let bin_path = macos_bin.join(binary);
        ensure!(
            is_regular_non_symlink_file(&bin_path),
            "업데이트 패키지에서 필수 실행 파일({binary})을 찾을 수 없습니다."
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let meta = fs::metadata(&bin_path)?;
            let mode = meta.permissions().mode();
            if mode & 0o111 == 0 {
                fs::set_permissions(&bin_path, fs::Permissions::from_mode(mode | 0o755))?;
            }
        }
    }
    let info_plist = app.join("Contents").join("Info.plist");
    ensure!(
        is_regular_non_symlink_file(&info_plist),
        "업데이트 패키지에서 Info.plist를 찾을 수 없습니다."
    );
    let plist_bytes = fs::read(&info_plist)?;
    let plist_text = String::from_utf8_lossy(&plist_bytes);
    ensure!(
        plist_text.contains(MACOS_BUNDLE_ID),
        "업데이트 패키지의 번들 식별자가 AITM({MACOS_BUNDLE_ID})과 일치하지 않습니다."
    );

    #[cfg(target_os = "macos")]
    if app.join("Contents").join("_CodeSignature").is_dir() {
        let status = Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&app)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .context("codesign 서명 검증을 실행할 수 없습니다.")?;
        ensure!(
            status.success(),
            "업데이트 패키지의 macOS 코드 서명 검증에 실패했습니다."
        );
    }

    Ok(app)
}

pub(super) fn validate_windows_staged_dir(extracted_dir: &Path) -> Result<PathBuf> {
    let mut candidates = vec![extracted_dir.to_path_buf()];
    if let Ok(entries) = fs::read_dir(extracted_dir) {
        let dirs: Vec<PathBuf> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        if dirs.len() == 1 {
            candidates.push(dirs[0].clone());
        }
    }
    for dir in candidates {
        if is_regular_non_symlink_file(&dir.join("aitm-desktop.exe"))
            && is_regular_non_symlink_file(&dir.join("aitm-daemon.exe"))
            && is_regular_non_symlink_file(&dir.join("aitm.exe"))
        {
            return Ok(dir);
        }
    }
    bail!(
        "업데이트 패키지에서 aitm-desktop.exe, aitm-daemon.exe, aitm.exe를 모두 찾을 수 없습니다."
    )
}

pub(super) fn download_and_stage_update(
    update: &AvailableUpdate,
    policy: &UrlPolicy,
    staging_base: &Path,
    mut on_progress: impl FnMut(StageProgress),
) -> Result<StagedUpdate> {
    let asset = update
        .asset
        .as_ref()
        .context("현재 플랫폼에 맞는 업데이트 패키지가 없습니다.")?;
    ensure!(
        update.install_target.supports_in_place(),
        "{}",
        update.install_target.unsupported_reason().map_or(
            "자동 업데이트를 지원하지 않는 설치 경로입니다.",
            UnsupportedReason::message
        )
    );

    fs::create_dir_all(staging_base)?;
    let staging_root = staging_base.join(format!("aitm-update-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&staging_root)?;

    let result = (|| -> Result<StagedUpdate> {
        let archive_path = staging_root.join("package.zip");
        let stream_sha256 =
            download_asset_to_file(asset, policy, &archive_path, |downloaded, total| {
                on_progress(StageProgress::Downloading { downloaded, total });
            })?;

        on_progress(StageProgress::Verifying);
        let computed_sha256 = compute_file_sha256(&archive_path)?;
        ensure!(
            computed_sha256 == stream_sha256,
            "다운로드 파일의 디스크 기록 무결성 확인에 실패했습니다."
        );
        let digest_verified = if let Some(expected) = asset.sha256.as_deref() {
            verify_sha256(&computed_sha256, expected)?;
            true
        } else {
            false
        };

        on_progress(StageProgress::Extracting);
        let extracted_dir = staging_root.join("extracted");
        let count = extract_zip_safely(&archive_path, &extracted_dir)?;
        ensure!(count > 0, "업데이트 압축 파일이 비어 있습니다.");

        on_progress(StageProgress::Validating);
        let payload_path = match &update.install_target {
            InstallTarget::MacosAppBundle { .. } => validate_macos_staged_bundle(&extracted_dir)?,
            InstallTarget::WindowsPortableDir { .. } => {
                validate_windows_staged_dir(&extracted_dir)?
            }
            InstallTarget::Unsupported(reason) => bail!("{}", reason.message()),
        };

        Ok(StagedUpdate {
            staging_root: staging_root.clone(),
            payload_path,
            target: update.install_target.clone(),
            sha256: computed_sha256,
            digest_verified,
        })
    })();

    if result.is_err() {
        let _ = fs::remove_dir_all(&staging_root);
    }
    result
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(super) fn macos_swap_script() -> &'static str {
    r#"#!/bin/sh
set -eu
PID="$1"
TARGET="$2"
STAGED="$3"
STAGING_ROOT="$4"
RELAUNCH="${5:-1}"

i=0
while [ "$i" -lt 150 ]; do
  if ! kill -0 "$PID" 2>/dev/null; then
    break
  fi
  sleep 0.2
  i=$((i + 1))
done
if kill -0 "$PID" 2>/dev/null; then
  rm -rf "$STAGING_ROOT"
  exit 1
fi

PARENT="$(dirname "$TARGET")"
BASE="$(basename "$TARGET")"
NEXT="$PARENT/.${BASE}.update-new.$$"
BACKUP="$PARENT/.${BASE}.update-bak.$$"

cleanup_fail() {
  rm -rf "$NEXT" "$STAGING_ROOT"
  exit 1
}

rm -rf "$NEXT" "$BACKUP"
if command -v ditto >/dev/null 2>&1; then
  ditto "$STAGED" "$NEXT" || cleanup_fail
else
  cp -pR "$STAGED" "$NEXT" || cleanup_fail
fi
if command -v xattr >/dev/null 2>&1; then
  xattr -dr com.apple.quarantine "$NEXT" 2>/dev/null || true
fi

if [ -e "$TARGET" ]; then
  mv "$TARGET" "$BACKUP" || cleanup_fail
fi
if ! mv "$NEXT" "$TARGET"; then
  if [ -e "$BACKUP" ]; then
    mv "$BACKUP" "$TARGET" || true
  fi
  cleanup_fail
fi

rm -rf "$BACKUP" "$STAGING_ROOT"
if [ "$RELAUNCH" = "1" ]; then
  open -n "$TARGET" >/dev/null 2>&1 || true
fi
"#
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(super) fn windows_swap_script() -> &'static str {
    r#"param(
  [Parameter(Mandatory = $true)][int]$DesktopPid,
  [Parameter(Mandatory = $true)][string]$TargetDir,
  [Parameter(Mandatory = $true)][string]$StagedDir,
  [Parameter(Mandatory = $true)][string]$StagingRoot,
  [int]$Relaunch = 1
)
$ErrorActionPreference = 'Stop'

function Wait-ProcessExit([int]$ProcessId, [int]$TimeoutMs) {
  $deadline = [DateTime]::UtcNow.AddMilliseconds($TimeoutMs)
  while ([DateTime]::UtcNow -lt $deadline) {
    $proc = Get-Process -Id $ProcessId -ErrorAction SilentlyContinue
    if ($null -eq $proc) { return $true }
    Start-Sleep -Milliseconds 200
  }
  return ($null -eq (Get-Process -Id $ProcessId -ErrorAction SilentlyContinue))
}

if (-not (Wait-ProcessExit -ProcessId $DesktopPid -TimeoutMs 30000)) {
  Remove-Item -LiteralPath $StagingRoot -Recurse -Force -ErrorAction SilentlyContinue
  exit 1
}

$targetFull = [System.IO.Path]::GetFullPath($TargetDir).TrimEnd('\', '/') + '\'
$daemons = Get-Process -Name 'aitm-daemon' -ErrorAction SilentlyContinue | Where-Object {
  try {
    $p = $_.Path
    $p -and $p.StartsWith($targetFull, [System.StringComparison]::OrdinalIgnoreCase)
  } catch { $false }
}
foreach ($d in $daemons) {
  try { Stop-Process -Id $d.Id -ErrorAction SilentlyContinue } catch {}
}
foreach ($d in $daemons) {
  if (-not (Wait-ProcessExit -ProcessId $d.Id -TimeoutMs 5000)) {
    try { Stop-Process -Id $d.Id -Force -ErrorAction SilentlyContinue } catch {}
    $null = Wait-ProcessExit -ProcessId $d.Id -TimeoutMs 5000
  }
}

$backupDir = Join-Path $StagingRoot 'backup'
New-Item -ItemType Directory -Path $backupDir -Force | Out-Null
$coreFiles = @('aitm-desktop.exe', 'aitm-daemon.exe', 'aitm.exe')
foreach ($name in $coreFiles) {
  $existing = Join-Path $TargetDir $name
  if (Test-Path -LiteralPath $existing) {
    Copy-Item -LiteralPath $existing -Destination (Join-Path $backupDir $name) -Force
  }
}

try {
  $items = Get-ChildItem -LiteralPath $StagedDir -Force
  foreach ($item in $items) {
    $dest = Join-Path $TargetDir $item.Name
    $copied = $false
    for ($attempt = 0; $attempt -lt 15; $attempt++) {
      try {
        Copy-Item -LiteralPath $item.FullName -Destination $dest -Recurse -Force
        $copied = $true
        break
      } catch {
        Start-Sleep -Milliseconds 250
      }
    }
    if (-not $copied) {
      throw "Failed to replace $dest"
    }
  }
} catch {
  foreach ($name in $coreFiles) {
    $bak = Join-Path $backupDir $name
    if (Test-Path -LiteralPath $bak) {
      Copy-Item -LiteralPath $bak -Destination (Join-Path $TargetDir $name) -Force -ErrorAction SilentlyContinue
    }
  }
  Remove-Item -LiteralPath $StagingRoot -Recurse -Force -ErrorAction SilentlyContinue
  exit 1
}

if ($Relaunch -eq 1) {
  $desktopExe = Join-Path $TargetDir 'aitm-desktop.exe'
  if (Test-Path -LiteralPath $desktopExe) {
    Start-Process -FilePath $desktopExe -WorkingDirectory $TargetDir
  }
}
Remove-Item -LiteralPath $StagingRoot -Recurse -Force -ErrorAction SilentlyContinue
"#
}

pub(super) fn spawn_detached_installer(staged: &StagedUpdate) -> Result<()> {
    let pid = std::process::id();
    match &staged.target {
        InstallTarget::MacosAppBundle { app_path } => {
            #[cfg(target_os = "macos")]
            {
                use std::os::unix::{fs::PermissionsExt, process::CommandExt};
                let script_path = staged.staging_root.join("apply-update.sh");
                fs::write(&script_path, macos_swap_script())?;
                fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700))?;
                let mut command = Command::new("/bin/sh");
                command
                    .arg(&script_path)
                    .arg(pid.to_string())
                    .arg(app_path)
                    .arg(&staged.payload_path)
                    .arg(&staged.staging_root)
                    .arg("1")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                command.process_group(0);
                command
                    .spawn()
                    .context("업데이트 적용 도우미를 시작하지 못했습니다.")?;
                Ok(())
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (pid, app_path);
                bail!("macOS 번들 업데이트는 macOS에서만 실행할 수 있습니다.")
            }
        }
        InstallTarget::WindowsPortableDir { install_dir } => {
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                let script_path = staged.staging_root.join("apply-update.ps1");
                fs::write(&script_path, windows_swap_script())?;
                let mut command = Command::new("powershell.exe");
                command
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-WindowStyle",
                        "Hidden",
                        "-File",
                    ])
                    .arg(&script_path)
                    .arg("-DesktopPid")
                    .arg(pid.to_string())
                    .arg("-TargetDir")
                    .arg(install_dir)
                    .arg("-StagedDir")
                    .arg(&staged.payload_path)
                    .arg("-StagingRoot")
                    .arg(&staged.staging_root)
                    .arg("-Relaunch")
                    .arg("1")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .creation_flags(0x08000008); // CREATE_NO_WINDOW | DETACHED_PROCESS
                command
                    .spawn()
                    .context("Windows 업데이트 적용 도우미를 시작하지 못했습니다.")?;
                Ok(())
            }
            #[cfg(not(windows))]
            {
                let _ = (pid, install_dir);
                bail!("Windows 업데이트는 Windows에서만 실행할 수 있습니다.")
            }
        }
        InstallTarget::Unsupported(reason) => bail!("{}", reason.message()),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) enum Status {
    #[default]
    Idle,
    Checking {
        silent: bool,
    },
    UpToDate {
        checked_at: i64,
        latest_tag: String,
    },
    Available(AvailableUpdate),
    Downloading {
        update: AvailableUpdate,
        downloaded: u64,
        total: Option<u64>,
    },
    Verifying {
        update: AvailableUpdate,
    },
    Extracting {
        update: AvailableUpdate,
    },
    Installing {
        update: AvailableUpdate,
    },
    Error {
        message: String,
        release_url: String,
        available: Option<AvailableUpdate>,
    },
}

impl Status {
    pub(super) fn has_available_update(&self) -> bool {
        matches!(
            self,
            Self::Available(_)
                | Self::Downloading { .. }
                | Self::Verifying { .. }
                | Self::Extracting { .. }
                | Self::Installing { .. }
                | Self::Error {
                    available: Some(_),
                    ..
                }
        )
    }

    pub(super) fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Checking { .. }
                | Self::Downloading { .. }
                | Self::Verifying { .. }
                | Self::Extracting { .. }
                | Self::Installing { .. }
        )
    }

    pub(super) fn release_url(&self) -> &str {
        match self {
            Self::Available(u)
            | Self::Downloading { update: u, .. }
            | Self::Verifying { update: u }
            | Self::Extracting { update: u }
            | Self::Installing { update: u } => &u.html_url,
            Self::Error { release_url, .. } => release_url,
            Self::Idle | Self::Checking { .. } | Self::UpToDate { .. } => RELEASES_FALLBACK_URL,
        }
    }

    pub(super) fn installable_update(&self) -> Option<&AvailableUpdate> {
        match self {
            Self::Available(u)
            | Self::Error {
                available: Some(u), ..
            } if u.can_self_update() => Some(u),
            _ => None,
        }
    }
}

pub(super) struct Updater {
    pub status: Status,
}

impl Updater {
    pub(super) fn new() -> Self {
        Self {
            status: Status::Idle,
        }
    }

    pub(super) fn start_auto_check_if_enabled(entity: Entity<Self>, c: &mut App) {
        if !should_auto_check_on_startup() {
            return;
        }
        c.spawn(async move |c| {
            c.background_executor().timer(Duration::from_secs(2)).await;
            c.update(|c| {
                if !should_auto_check_on_startup() {
                    return;
                }
                Self::run_check(entity, true, c);
            });
        })
        .detach();
    }

    pub(super) fn check_now(entity: Entity<Self>, c: &mut App) {
        Self::run_check(entity, false, c);
    }

    fn run_check(entity: Entity<Self>, silent: bool, c: &mut App) {
        let should_start = entity.update(c, |updater, c| {
            if updater.status.is_busy() {
                return false;
            }
            if !silent || matches!(updater.status, Status::Idle) {
                updater.status = Status::Checking { silent };
                c.notify();
            }
            true
        });
        if !should_start {
            return;
        }
        c.spawn(async move |c| {
            let result = c
                .background_executor()
                .spawn(async move { check_latest_release() })
                .await;
            entity.update(c, |updater, c| {
                match result {
                    Ok(CheckOutcome::UpToDate { latest_tag }) => {
                        updater.status = Status::UpToDate {
                            checked_at: now(),
                            latest_tag,
                        };
                    }
                    Ok(CheckOutcome::UpdateAvailable(available)) => {
                        updater.status = Status::Available(*available);
                    }
                    Err(err) => {
                        if silent {
                            if matches!(updater.status, Status::Checking { silent: true }) {
                                updater.status = Status::Idle;
                            }
                        } else {
                            updater.status = Status::Error {
                                message: format!("{err:#}"),
                                release_url: RELEASES_FALLBACK_URL.to_owned(),
                                available: None,
                            };
                        }
                    }
                }
                c.notify();
            });
        })
        .detach();
    }

    pub(super) fn install_now(entity: Entity<Self>, c: &mut App) {
        let Some(update) = entity.update(c, |updater, c| {
            if updater.status.is_busy() {
                return None;
            }
            let update = updater.status.installable_update()?.clone();
            let total = update.asset.as_ref().and_then(|a| a.size);
            updater.status = Status::Downloading {
                update: update.clone(),
                downloaded: 0,
                total,
            };
            c.notify();
            Some(update)
        }) else {
            return;
        };

        let (progress_tx, progress_rx) = mpsc::channel::<StageProgress>();
        let (done_tx, done_rx) = mpsc::channel::<Result<StagedUpdate, String>>();
        let worker_update = update.clone();

        thread::spawn(move || {
            let result = (|| -> Result<StagedUpdate> {
                let (_, policy) = configured_api_endpoint()?;
                let staging_base = std::env::temp_dir();
                download_and_stage_update(&worker_update, &policy, &staging_base, |progress| {
                    let _ = progress_tx.send(progress);
                })
            })()
            .map_err(|err| format!("{err:#}"));
            let _ = done_tx.send(result);
        });

        c.spawn(async move |c| {
            loop {
                let mut latest_progress = None;
                while let Ok(progress) = progress_rx.try_recv() {
                    latest_progress = Some(progress);
                }
                if let Some(progress) = latest_progress {
                    let u = update.clone();
                    entity.update(c, |updater, c| {
                        updater.status = match progress {
                            StageProgress::Downloading { downloaded, total } => {
                                Status::Downloading {
                                    update: u,
                                    downloaded,
                                    total,
                                }
                            }
                            StageProgress::Verifying => Status::Verifying { update: u },
                            StageProgress::Extracting | StageProgress::Validating => {
                                Status::Extracting { update: u }
                            }
                        };
                        c.notify();
                    });
                }
                match done_rx.try_recv() {
                    Ok(Ok(staged)) => {
                        let u = update.clone();
                        c.update(|c| {
                            entity.update(c, |updater, c| {
                                updater.status = Status::Installing { update: u.clone() };
                                c.notify();
                            });
                            match spawn_detached_installer(&staged) {
                                Ok(()) => {
                                    c.quit();
                                }
                                Err(err) => {
                                    let _ = fs::remove_dir_all(&staged.staging_root);
                                    entity.update(c, |updater, c| {
                                        updater.status = Status::Error {
                                            message: format!("{err:#}"),
                                            release_url: u.html_url.clone(),
                                            available: Some(u),
                                        };
                                        c.notify();
                                    });
                                }
                            }
                        });
                        break;
                    }
                    Ok(Err(message)) => {
                        let u = update.clone();
                        entity.update(c, |updater, c| {
                            updater.status = Status::Error {
                                message,
                                release_url: u.html_url.clone(),
                                available: Some(u),
                            };
                            c.notify();
                        });
                        break;
                    }
                    Err(mpsc::TryRecvError::Disconnected) => {
                        let u = update.clone();
                        entity.update(c, |updater, c| {
                            updater.status = Status::Error {
                                message: "업데이트 작업이 예기치 않게 중단되었습니다.".into(),
                                release_url: u.html_url.clone(),
                                available: Some(u),
                            };
                            c.notify();
                        });
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => {
                        c.background_executor()
                            .timer(Duration::from_millis(80))
                            .await;
                    }
                }
            }
        })
        .detach();
    }
}

pub(super) fn download_progress_label(downloaded: u64, total: Option<u64>) -> String {
    match total.filter(|&t| t > 0) {
        Some(total) => {
            let pct = ((downloaded.min(total) as f64 / total as f64) * 100.0).round() as u32;
            format!(
                "다운로드 중… {} / {} ({pct}%)",
                format_bytes(downloaded),
                format_bytes(total)
            )
        }
        None => format!("다운로드 중… {}", format_bytes(downloaded)),
    }
}

pub(super) fn asset_size_label(size: u64) -> String {
    format_bytes(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        ffi::OsStr,
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir()
                .join(format!("aitm-update-test-{label}-{}", uuid::Uuid::new_v4()));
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
    }

    impl MockResponse {
        fn ok_json(body: serde_json::Value) -> Self {
            Self {
                status: 200,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: serde_json::to_vec(&body).unwrap(),
            }
        }

        fn ok_bytes(body: Vec<u8>) -> Self {
            Self {
                status: 200,
                headers: vec![("Content-Type".into(), "application/zip".into())],
                body,
            }
        }

        fn redirect(location: String) -> Self {
            Self {
                status: 302,
                headers: vec![("Location".into(), location)],
                body: Vec::new(),
            }
        }

        fn status(code: u16) -> Self {
            Self {
                status: code,
                headers: vec![("Content-Type".into(), "application/json".into())],
                body: b"{}".to_vec(),
            }
        }
    }

    type RecordedRequest = (String, HashMap<String, String>);

    struct MockServer {
        base_url: String,
        stop: Arc<AtomicBool>,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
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
                            let mut headers = HashMap::new();
                            loop {
                                let mut line = String::new();
                                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                    break;
                                }
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    break;
                                }
                                if let Some((k, v)) = trimmed.split_once(':') {
                                    headers
                                        .insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
                                }
                            }
                            req_log.lock().unwrap().push((path.clone(), headers));
                            let resp = routes
                                .get(&path)
                                .cloned()
                                .unwrap_or_else(|| MockResponse::status(404));
                            let reason = match resp.status {
                                200 => "OK",
                                302 => "Found",
                                403 => "Forbidden",
                                404 => "Not Found",
                                _ => "Error",
                            };
                            let mut head = format!(
                                "HTTP/1.1 {} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
                                resp.status,
                                resp.body.len()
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

        fn recorded_requests(&self) -> Vec<(String, HashMap<String, String>)> {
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

    fn build_zip_bytes(entries: &[(&str, &[u8], Option<u32>)]) -> Vec<u8> {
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

    fn build_macos_bundle_zip(prefix: &str, version_marker: &[u8]) -> Vec<u8> {
        let plist = format!(
            "<?xml version=\"1.0\"?><plist><dict><key>CFBundleIdentifier</key><string>{MACOS_BUNDLE_ID}</string></dict></plist>"
        );
        build_zip_bytes(&[
            (
                &format!("{prefix}AITM.app/Contents/MacOS/aitm-desktop"),
                version_marker,
                Some(0o755),
            ),
            (
                &format!("{prefix}AITM.app/Contents/MacOS/aitm-daemon"),
                b"daemon-bin",
                Some(0o755),
            ),
            (
                &format!("{prefix}AITM.app/Contents/MacOS/aitm"),
                b"cli-bin",
                Some(0o755),
            ),
            (
                &format!("{prefix}AITM.app/Contents/Info.plist"),
                plist.as_bytes(),
                Some(0o644),
            ),
            (&format!("{prefix}README.txt"), b"AITM readme", Some(0o644)),
        ])
    }

    fn build_windows_release_zip(prefix: &str, version_marker: &[u8]) -> Vec<u8> {
        build_zip_bytes(&[
            (&format!("{prefix}aitm-desktop.exe"), version_marker, None),
            (&format!("{prefix}aitm-daemon.exe"), b"daemon-exe", None),
            (&format!("{prefix}aitm.exe"), b"cli-exe", None),
            (&format!("{prefix}README.txt"), b"readme", None),
        ])
    }

    fn sha256_bytes(bytes: &[u8]) -> String {
        hex_encode(&Sha256::digest(bytes))
    }

    #[test]
    fn semver_parsing_and_comparison_handles_v_prefix_prerelease_and_malformed_tags() {
        assert_eq!(parse_version("v0.1.1"), Some(Version::new(0, 1, 1)));
        assert_eq!(parse_version("V0.2.0"), Some(Version::new(0, 2, 0)));
        assert_eq!(parse_version(" 0.1.2 "), Some(Version::new(0, 1, 2)));
        assert_eq!(
            parse_version("v0.2.0-rc.1"),
            Some(Version::parse("0.2.0-rc.1").unwrap())
        );

        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("vv0.1.2"), None);
        assert_eq!(parse_version("release-0.1.2"), None);
        assert_eq!(parse_version("0.1"), None);
        assert_eq!(parse_version("v1.2.3.4"), None);

        let v011 = parse_version("0.1.1").unwrap();
        let v012 = parse_version("v0.1.2").unwrap();
        let v010 = parse_version("v0.1.0").unwrap();
        let v020 = parse_version("0.2.0").unwrap();
        let v020_rc1 = parse_version("v0.2.0-rc.1").unwrap();
        let v020_rc2 = parse_version("v0.2.0-rc.2").unwrap();

        assert!(is_newer_version(&v011, &v012));
        assert!(is_newer_version(&v011, &v020));
        assert!(!is_newer_version(&v011, &v011));
        assert!(!is_newer_version(&v011, &v010));

        // Stable installations do not auto-offer pre-release versions.
        assert!(!is_newer_version(&v011, &v020_rc1));
        // Pre-release installations upgrade to newer pre-releases and stable releases.
        assert!(is_newer_version(&v020_rc1, &v020_rc2));
        assert!(is_newer_version(&v020_rc1, &v020));
        assert!(!is_newer_version(&v020_rc2, &v020_rc1));
    }

    #[test]
    fn platform_asset_selection_and_missing_asset_handling() {
        let assets = vec![
            GitHubAsset {
                name: "AITM-macos-arm64.zip".into(),
                browser_download_url:
                    "https://github.com/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM-macos-arm64.zip"
                        .into(),
                digest: Some(format!("sha256:{}", "a".repeat(64))),
                size: Some(1024),
            },
            GitHubAsset {
                name: "AITM-macos-x64.zip".into(),
                browser_download_url:
                    "https://github.com/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM-macos-x64.zip"
                        .into(),
                digest: None,
                size: Some(2048),
            },
            GitHubAsset {
                name: "AITM-windows-x64.zip".into(),
                browser_download_url:
                    "https://github.com/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM-windows-x64.zip"
                        .into(),
                digest: Some(format!("SHA256:{}", "B".repeat(64))),
                size: Some(3072),
            },
        ];

        let arm = select_asset(&assets, Platform::MacosArm64, &UrlPolicy::StrictGitHub)
            .unwrap()
            .unwrap();
        assert_eq!(arm.name, "AITM-macos-arm64.zip");
        assert_eq!(arm.sha256.as_deref(), Some("a".repeat(64).as_str()));

        let x64 = select_asset(&assets, Platform::MacosX64, &UrlPolicy::StrictGitHub)
            .unwrap()
            .unwrap();
        assert_eq!(x64.name, "AITM-macos-x64.zip");
        assert_eq!(x64.sha256, None);

        let win = select_asset(&assets, Platform::WindowsX64, &UrlPolicy::StrictGitHub)
            .unwrap()
            .unwrap();
        assert_eq!(win.name, "AITM-windows-x64.zip");
        assert_eq!(win.sha256.as_deref(), Some("b".repeat(64).as_str()));

        // Missing matching asset returns None cleanly.
        let only_win = &assets[2..];
        assert!(
            select_asset(only_win, Platform::MacosArm64, &UrlPolicy::StrictGitHub)
                .unwrap()
                .is_none()
        );
        assert!(
            select_asset(&assets, Platform::Unsupported, &UrlPolicy::StrictGitHub)
                .unwrap()
                .is_none()
        );

        // Universal macOS fallback works when arch-specific asset is absent.
        let universal = vec![GitHubAsset {
            name: "AITM-macos-universal.zip".into(),
            browser_download_url:
                "https://github.com/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM-macos-universal.zip"
                    .into(),
            digest: None,
            size: None,
        }];
        assert_eq!(
            select_asset(&universal, Platform::MacosArm64, &UrlPolicy::StrictGitHub)
                .unwrap()
                .unwrap()
                .name,
            "AITM-macos-universal.zip"
        );
    }

    #[test]
    fn url_policy_strictly_validates_https_and_trusted_github_hosts() {
        let strict = UrlPolicy::StrictGitHub;

        // Valid API and download URLs.
        assert!(strict.validate_api_url(DEFAULT_API_URL).is_ok());
        assert!(
            strict
                .validate_download_url(
                    "https://github.com/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM-macos-arm64.zip"
                )
                .is_ok()
        );
        assert!(
            strict
                .validate_download_url(
                    "https://objects.githubusercontent.com/github-production-release-asset-123/file"
                )
                .is_ok()
        );
        assert!(
            strict
                .validate_download_url(
                    "https://release-assets.githubusercontent.com/github-production-release-asset/file"
                )
                .is_ok()
        );
        assert_eq!(
            strict
                .validate_release_page_url(
                    "https://github.com/bengHak/ai-taskmanager/releases/tag/v0.2.0"
                )
                .as_deref(),
            Some("https://github.com/bengHak/ai-taskmanager/releases/tag/v0.2.0")
        );

        // Reject HTTP, untrusted hosts, suffix tricks, credentials, IP literals, custom ports.
        for bad in [
            "http://api.github.com/repos/bengHak/ai-taskmanager/releases/latest",
            "http://github.com/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM.zip",
            "http://objects.githubusercontent.com/file",
            "https://evil.example/AITM-macos-arm64.zip",
            "https://github.com.evil.example/file.zip",
            "https://evilgithubusercontent.com/file.zip",
            "https://githubusercontent.com/file.zip",
            "https://127.0.0.1/AITM.zip",
            "https://169.254.169.254/latest/meta-data",
            "https://user:pass@github.com/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM.zip",
            "https://github.com:8443/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM.zip",
            "file:///etc/passwd",
        ] {
            assert!(
                strict.validate_download_url(bad).is_err(),
                "expected rejection for {bad}"
            );
        }
        assert!(
            strict
                .validate_api_url("https://api.github.com/repos/other/repo/releases/latest")
                .is_err()
        );
        assert_eq!(
            strict.validate_release_page_url("https://github.com/other/repo/releases"),
            None
        );
        assert_eq!(
            strict.validate_release_page_url("https://evil.example/releases"),
            None
        );

        // TestOverride allows only its configured origin (and trusted GitHub HTTPS), still rejecting evil hosts.
        let test_policy = UrlPolicy::from_api_url("http://127.0.0.1:45678/latest", true).unwrap();
        assert!(
            test_policy
                .validate_download_url("http://127.0.0.1:45678/pkg.zip")
                .is_ok()
        );
        assert!(
            test_policy
                .validate_download_url("http://127.0.0.1:9999/pkg.zip")
                .is_err()
        );
        assert!(
            test_policy
                .validate_download_url("https://evil.example/pkg.zip")
                .is_err()
        );
    }

    #[test]
    fn sha256_digest_parsing_and_verification() {
        let valid = format!("sha256:{}", "0123456789abcdef".repeat(4));
        let parsed = parse_sha256_digest(&valid).unwrap();
        assert_eq!(parsed, "0123456789abcdef".repeat(4));
        assert!(verify_sha256(&parsed, &parsed).is_ok());
        assert!(verify_sha256(&parsed, &"f".repeat(64)).is_err());

        for malformed in [
            "",
            "md5:0123456789abcdef0123456789abcdef",
            "sha256:1234",
            &format!("sha256:{}", "z".repeat(64)),
            &"a".repeat(64),
        ] {
            assert!(
                parse_sha256_digest(malformed).is_err(),
                "expected error for {malformed}"
            );
        }
    }

    #[test]
    fn extract_zip_rejects_zip_slip_absolute_backslash_and_symlinks() {
        let temp = TempDir::new("zipslip");

        for (label, bad_name) in [
            ("dotdot", "../escape.txt"),
            ("nested-dotdot", "AITM/../../escape.txt"),
            ("inner-dotdot", "AITM/../escape.txt"),
            ("absolute", "/etc/passwd"),
            ("backslash", r"AITM\..\escape.txt"),
            ("drive", "C:escape.txt"),
        ] {
            let zip_path = temp.path().join(format!("{label}.zip"));
            fs::write(&zip_path, build_zip_bytes(&[(bad_name, b"pwn", None)])).unwrap();
            let dest = temp.path().join(format!("out-{label}"));
            let err = extract_zip_safely(&zip_path, &dest)
                .expect_err(&format!("expected rejection for {label} ({bad_name})"));
            assert!(
                !dest.exists() || fs::read_dir(&dest).unwrap().next().is_none(),
                "no files should be extracted on {label}: {err:#}"
            );
        }
        assert!(
            validate_archive_entry_path(r"AITM\sub\file.txt", Some(Path::new("AITM/sub/file.txt")))
                .is_err()
        );

        // Symlink inside archive must also be rejected before any extraction occurs.
        let sym_zip = temp.path().join("symlink.zip");
        {
            let file = File::create(&sym_zip).unwrap();
            let mut writer = ZipWriter::new(file);
            writer
                .add_symlink("AITM/link", "/etc/passwd", SimpleFileOptions::default())
                .unwrap();
            writer.finish().unwrap();
        }
        let sym_dest = temp.path().join("out-symlink");
        assert!(extract_zip_safely(&sym_zip, &sym_dest).is_err());
        assert!(!sym_dest.exists());
    }

    #[test]
    fn staged_archive_structure_validation_for_macos_and_windows() {
        let temp = TempDir::new("structure");

        // macOS zip with AITM/AITM.app (package_macos.py layout)
        let mac_zip = temp.path().join("mac.zip");
        fs::write(&mac_zip, build_macos_bundle_zip("AITM/", b"new-desktop")).unwrap();
        let mac_out = temp.path().join("mac-out");
        extract_zip_safely(&mac_zip, &mac_out).unwrap();
        let app = validate_macos_staged_bundle(&mac_out).unwrap();
        assert_eq!(
            fs::canonicalize(&app).unwrap(),
            fs::canonicalize(&mac_out).unwrap().join("AITM/AITM.app")
        );

        // macOS zip missing aitm-desktop fails cleanly
        let bad_mac_zip = temp.path().join("bad-mac.zip");
        fs::write(
            &bad_mac_zip,
            build_zip_bytes(&[(
                "AITM/AITM.app/Contents/Info.plist",
                MACOS_BUNDLE_ID.as_bytes(),
                None,
            )]),
        )
        .unwrap();
        let bad_mac_out = temp.path().join("bad-mac-out");
        extract_zip_safely(&bad_mac_zip, &bad_mac_out).unwrap();
        assert!(validate_macos_staged_bundle(&bad_mac_out).is_err());

        // Windows flat zip (package_windows.py layout)
        let win_zip = temp.path().join("win.zip");
        fs::write(&win_zip, build_windows_release_zip("", b"new-win")).unwrap();
        let win_out = temp.path().join("win-out");
        extract_zip_safely(&win_zip, &win_out).unwrap();
        let dir = validate_windows_staged_dir(&win_out).unwrap();
        assert!(dir.join("aitm-desktop.exe").is_file());
        assert!(dir.join("aitm-daemon.exe").is_file());

        // Windows zip missing aitm-daemon.exe fails cleanly
        let bad_win_zip = temp.path().join("bad-win.zip");
        fs::write(
            &bad_win_zip,
            build_zip_bytes(&[("aitm-desktop.exe", b"only-desktop", None)]),
        )
        .unwrap();
        let bad_win_out = temp.path().join("bad-win-out");
        extract_zip_safely(&bad_win_zip, &bad_win_out).unwrap();
        assert!(validate_windows_staged_dir(&bad_win_out).is_err());
    }

    #[test]
    fn install_target_detection_guards_dev_paths_translocation_and_readonly() {
        // macOS valid bundle
        let app_exe = Path::new("/Applications/AITM.app/Contents/MacOS/aitm-desktop");
        assert_eq!(
            detect_install_target_from(app_exe, Platform::MacosArm64, |_| true, |_| true),
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app")
            }
        );

        // macOS read-only volume
        assert_eq!(
            detect_install_target_from(
                Path::new("/Volumes/AITM/AITM.app/Contents/MacOS/aitm-desktop"),
                Platform::MacosArm64,
                |_| false,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::ReadOnlyLocation)
        );

        // macOS App Translocation
        assert_eq!(
            detect_install_target_from(
                Path::new(
                    "/private/var/folders/aa/bb/T/AppTranslocation/1234/d/AITM.app/Contents/MacOS/aitm-desktop"
                ),
                Platform::MacosArm64,
                |_| true,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::AppTranslocated)
        );

        // macOS cargo target/debug and target/AITM.app inside workspace
        assert_eq!(
            detect_install_target_from(
                Path::new("/repo/target/debug/aitm-desktop"),
                Platform::MacosArm64,
                |_| true,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild)
        );
        let ws = TempDir::new("cargo-ws");
        fs::write(ws.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        let target_app_exe = ws
            .path()
            .join("target/AITM.app/Contents/MacOS/aitm-desktop");
        assert_eq!(
            detect_install_target_from(&target_app_exe, Platform::MacosArm64, |_| true, |_| true),
            InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild)
        );

        // macOS loose binary outside .app
        assert_eq!(
            detect_install_target_from(
                Path::new("/usr/local/bin/aitm-desktop"),
                Platform::MacosArm64,
                |_| true,
                |_| false,
            ),
            InstallTarget::Unsupported(UnsupportedReason::NotAppBundle)
        );

        // Windows portable dir vs dev build vs read-only vs standalone binary
        assert_eq!(
            detect_install_target_from(
                Path::new("/Users/me/AITM/aitm-desktop.exe"),
                Platform::WindowsX64,
                |_| true,
                |p| p.ends_with("aitm-daemon.exe"),
            ),
            InstallTarget::WindowsPortableDir {
                install_dir: PathBuf::from("/Users/me/AITM")
            }
        );
        assert_eq!(
            detect_install_target_from(
                Path::new(r"C:\repo\target\debug\aitm-desktop.exe"),
                Platform::WindowsX64,
                |_| true,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild)
        );
        assert_eq!(
            detect_install_target_from(
                Path::new(r"C:\repo\target\x86_64-pc-windows-msvc\release\aitm-desktop.exe"),
                Platform::WindowsX64,
                |_| true,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild)
        );
        assert_eq!(
            detect_install_target_from(
                Path::new("/Program Files/AITM/aitm-desktop.exe"),
                Platform::WindowsX64,
                |_| false,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::ReadOnlyLocation)
        );
        assert_eq!(
            detect_install_target_from(
                Path::new("/Users/me/Desktop/aitm-desktop.exe"),
                Platform::WindowsX64,
                |_| true,
                |_| false,
            ),
            InstallTarget::Unsupported(UnsupportedReason::NotPortableInstall)
        );
    }

    #[test]
    fn startup_auto_check_is_disabled_under_aitm_home_or_disable_flag() {
        assert!(should_auto_check_on_startup_with(false, None, true));
        assert!(should_auto_check_on_startup_with(
            false,
            Some(OsStr::new("0")),
            true
        ));
        assert!(!should_auto_check_on_startup_with(true, None, true));
        assert!(!should_auto_check_on_startup_with(
            false,
            Some(OsStr::new("1")),
            true
        ));
        assert!(!should_auto_check_on_startup_with(
            false,
            Some(OsStr::new("true")),
            true
        ));
        assert!(!should_auto_check_on_startup_with(false, None, false));
    }

    #[test]
    fn release_notes_summary_strips_markdown_comments_and_truncates_safely() {
        let raw = "<!-- hidden -->\r\n## 주요 변경\r\n- 한글 기능 추가\r\n\r\n### 수정\r\n- 안정성 개선\r\n";
        let (summary, truncated) = summarize_release_notes(raw);
        assert!(!truncated);
        assert!(summary.contains("주요 변경"));
        assert!(summary.contains("- 한글 기능 추가"));
        assert!(!summary.contains("hidden"));

        let long_notes = (1..=20)
            .map(|i| format!("- 변경 항목 번호 {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (short, was_truncated) = summarize_release_notes(&long_notes);
        assert!(was_truncated);
        assert_eq!(short.lines().count(), 8);
    }

    #[test]
    fn mock_http_end_to_end_check_redirect_verify_and_stage() {
        let mac_zip = build_macos_bundle_zip("AITM/", b"v0.2.0-desktop-binary");
        let mac_digest = sha256_bytes(&mac_zip);
        let win_zip = build_windows_release_zip("", b"v0.2.0-win-desktop");
        let win_digest = sha256_bytes(&win_zip);
        let zipslip_zip = build_zip_bytes(&[("../escape.txt", b"evil", None)]);
        let zipslip_digest = sha256_bytes(&zipslip_zip);

        let dl_server = MockServer::start(HashMap::from([
            (
                "/download/mac-redirect".into(),
                MockResponse::redirect("/download/mac-actual.zip".into()),
            ),
            (
                "/download/mac-actual.zip".into(),
                MockResponse::ok_bytes(mac_zip.clone()),
            ),
            (
                "/download/win-actual.zip".into(),
                MockResponse::ok_bytes(win_zip.clone()),
            ),
            (
                "/download/zipslip.zip".into(),
                MockResponse::ok_bytes(zipslip_zip),
            ),
            (
                "/download/evil-redirect".into(),
                MockResponse::redirect("https://evil.example/malicious.zip".into()),
            ),
        ]));

        let api_server = MockServer::start(HashMap::from([
            (
                "/releases/latest".into(),
                MockResponse::ok_json(serde_json::json!({
                    "tag_name": "v0.2.0",
                    "name": "AITM v0.2.0",
                    "body": "## 변경 사항\n- 자동 업데이트 기능 추가\n- 무결성 검증 지원",
                    "html_url": "https://github.com/bengHak/ai-taskmanager/releases/tag/v0.2.0",
                    "published_at": "2026-12-06T12:00:00Z",
                    "draft": false,
                    "prerelease": false,
                    "assets": [
                        {
                            "name": "AITM-macos-arm64.zip",
                            "browser_download_url": "https://github.com/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM-macos-arm64.zip",
                            "digest": format!("sha256:{mac_digest}"),
                            "size": mac_zip.len()
                        },
                        {
                            "name": "AITM-windows-x64.zip",
                            "browser_download_url": "https://github.com/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM-windows-x64.zip",
                            "digest": format!("sha256:{win_digest}"),
                            "size": win_zip.len()
                        }
                    ]
                })),
            ),
            (
                "/releases/prerelease".into(),
                MockResponse::ok_json(serde_json::json!({
                    "tag_name": "v0.3.0-beta.1",
                    "prerelease": true,
                    "assets": []
                })),
            ),
            (
                "/releases/same".into(),
                MockResponse::ok_json(serde_json::json!({
                    "tag_name": "v0.1.1",
                    "assets": []
                })),
            ),
            ("/404".into(), MockResponse::status(404)),
            ("/403".into(), MockResponse::status(403)),
        ]));

        let api_url = api_server.url("/releases/latest");
        let api_policy = UrlPolicy::from_api_url(&api_url, true).unwrap();
        let outcome = check_latest_release_with(
            &api_url,
            &api_policy,
            "0.1.1",
            Platform::MacosArm64,
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        )
        .unwrap();

        let CheckOutcome::UpdateAvailable(mut update) = outcome else {
            panic!("expected UpdateAvailable");
        };
        assert_eq!(update.latest_version, "0.2.0");
        assert_eq!(update.published_at.as_deref(), Some("2026-12-06"));
        assert!(update.notes.contains("자동 업데이트 기능 추가"));
        assert!(update.can_self_update());

        // Verify required GitHub API headers were sent cleanly.
        let recorded = api_server.recorded_requests();
        assert_eq!(recorded[0].0, "/releases/latest");
        assert_eq!(
            recorded[0].1.get("accept").map(String::as_str),
            Some(GITHUB_ACCEPT)
        );
        assert!(
            recorded[0]
                .1
                .get("user-agent")
                .is_some_and(|ua| ua.starts_with("AITM/"))
        );

        // Same version -> UpToDate, prerelease -> UpToDate, 404/403 -> clean Korean error.
        assert!(matches!(
            check_latest_release_with(
                &api_server.url("/releases/same"),
                &api_policy,
                "0.1.1",
                Platform::MacosArm64,
                InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild),
            )
            .unwrap(),
            CheckOutcome::UpToDate { .. }
        ));
        assert!(matches!(
            check_latest_release_with(
                &api_server.url("/releases/prerelease"),
                &api_policy,
                "0.1.1",
                Platform::MacosArm64,
                InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild),
            )
            .unwrap(),
            CheckOutcome::UpToDate { .. }
        ));
        assert!(
            check_latest_release_with(
                &api_server.url("/404"),
                &api_policy,
                "0.1.1",
                Platform::MacosArm64,
                InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild),
            )
            .unwrap_err()
            .to_string()
            .contains("릴리즈")
        );
        assert!(
            check_latest_release_with(
                &api_server.url("/403"),
                &api_policy,
                "0.1.1",
                Platform::MacosArm64,
                InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild),
            )
            .unwrap_err()
            .to_string()
            .contains("한도")
        );

        // Exercise macOS download -> 302 redirect -> SHA-256 verification -> extraction -> bundle validation.
        let dl_policy = UrlPolicy::from_api_url(&dl_server.url("/"), true).unwrap();
        let staging_base = TempDir::new("stage-ok");
        update.asset.as_mut().unwrap().download_url = dl_server.url("/download/mac-redirect");

        let mut stages = Vec::new();
        let staged = download_and_stage_update(&update, &dl_policy, staging_base.path(), |p| {
            stages.push(p);
        })
        .unwrap();
        assert!(staged.digest_verified);
        assert_eq!(staged.sha256, mac_digest);
        assert!(
            staged
                .payload_path
                .join("Contents/MacOS/aitm-desktop")
                .is_file()
        );
        assert!(stages.contains(&StageProgress::Verifying));
        assert!(stages.contains(&StageProgress::Extracting));
        assert!(stages.contains(&StageProgress::Validating));
        let _ = fs::remove_dir_all(&staged.staging_root);

        // Exercise Windows download -> SHA-256 verification -> extraction -> portable dir validation.
        let CheckOutcome::UpdateAvailable(mut win_update) = check_latest_release_with(
            &api_url,
            &api_policy,
            "0.1.1",
            Platform::WindowsX64,
            InstallTarget::WindowsPortableDir {
                install_dir: PathBuf::from("/Users/me/AITM"),
            },
        )
        .unwrap() else {
            panic!("expected Windows UpdateAvailable");
        };
        win_update.asset.as_mut().unwrap().download_url = dl_server.url("/download/win-actual.zip");
        let win_stage_base = TempDir::new("stage-win-ok");
        let win_staged =
            download_and_stage_update(&win_update, &dl_policy, win_stage_base.path(), |_| {})
                .unwrap();
        assert!(win_staged.digest_verified);
        assert!(win_staged.payload_path.join("aitm-desktop.exe").is_file());
        assert!(win_staged.payload_path.join("aitm-daemon.exe").is_file());
        let _ = fs::remove_dir_all(&win_staged.staging_root);

        // Redirect to untrusted third-party host is refused and leaves no staging directory behind.
        let bad_redirect_base = TempDir::new("stage-bad-redirect");
        let mut evil_update = (*update).clone();
        evil_update.asset.as_mut().unwrap().download_url = dl_server.url("/download/evil-redirect");
        assert!(
            download_and_stage_update(&evil_update, &dl_policy, bad_redirect_base.path(), |_| {})
                .is_err()
        );
        assert!(
            fs::read_dir(bad_redirect_base.path())
                .unwrap()
                .next()
                .is_none()
        );

        // SHA-256 digest mismatch is refused and cleans up staging directory.
        let mismatch_base = TempDir::new("stage-mismatch");
        let mut bad_digest_update = (*update).clone();
        bad_digest_update.asset.as_mut().unwrap().sha256 = Some("0".repeat(64));
        let err =
            download_and_stage_update(&bad_digest_update, &dl_policy, mismatch_base.path(), |_| {})
                .unwrap_err();
        assert!(err.to_string().contains("SHA-256"));
        assert!(fs::read_dir(mismatch_base.path()).unwrap().next().is_none());

        // Zip-slip archive served over HTTP is refused even with a matching SHA-256 and cleans up staging.
        let zipslip_base = TempDir::new("stage-zipslip");
        let mut zipslip_update = (*update).clone();
        zipslip_update.asset.as_mut().unwrap().download_url =
            dl_server.url("/download/zipslip.zip");
        zipslip_update.asset.as_mut().unwrap().sha256 = Some(zipslip_digest);
        assert!(
            download_and_stage_update(&zipslip_update, &dl_policy, zipslip_base.path(), |_| {})
                .is_err()
        );
        assert!(fs::read_dir(zipslip_base.path()).unwrap().next().is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_swap_script_atomically_replaces_bundle_and_cleans_staging() {
        let temp = TempDir::new("macos-swap");
        let apps_dir = temp.path().join("Applications");
        let target_app = apps_dir.join("AITM.app");
        let staging_root = temp.path().join("staging");
        let staged_app = staging_root.join("extracted/AITM/AITM.app");

        // Create old installed bundle and new staged bundle.
        fs::create_dir_all(target_app.join("Contents/MacOS")).unwrap();
        fs::write(
            target_app.join("Contents/MacOS/aitm-desktop"),
            b"old-v0.1.1",
        )
        .unwrap();
        fs::create_dir_all(staged_app.join("Contents/MacOS")).unwrap();
        fs::write(
            staged_app.join("Contents/MacOS/aitm-desktop"),
            b"new-v0.2.0",
        )
        .unwrap();
        fs::write(staged_app.join("Contents/Info.plist"), MACOS_BUNDLE_ID).unwrap();

        // Spawn a short-lived dummy process and reap it on a helper thread so it does not linger as a zombie.
        let mut dummy = Command::new("/bin/sh")
            .args(["-c", "sleep 0.1"])
            .spawn()
            .unwrap();
        let dummy_pid = dummy.id();
        let reaper = thread::spawn(move || {
            let _ = dummy.wait();
        });

        let script_path = staging_root.join("apply-update.sh");
        fs::write(&script_path, macos_swap_script()).unwrap();

        let status = Command::new("/bin/sh")
            .arg(&script_path)
            .arg(dummy_pid.to_string())
            .arg(&target_app)
            .arg(&staged_app)
            .arg(&staging_root)
            .arg("0") // RELAUNCH=0 in tests
            .status()
            .unwrap();
        let _ = reaper.join();
        assert!(status.success());

        assert_eq!(
            fs::read(target_app.join("Contents/MacOS/aitm-desktop")).unwrap(),
            b"new-v0.2.0"
        );
        assert!(!staging_root.exists());
    }

    #[cfg(windows)]
    #[test]
    fn windows_swap_script_replaces_binaries_preserves_user_files_and_cleans_staging() {
        let temp = TempDir::new("win-swap");
        let target_dir = temp.path().join("Install");
        let staging_root = temp.path().join("staging");
        let staged_dir = staging_root.join("extracted");

        fs::create_dir_all(&target_dir).unwrap();
        fs::write(target_dir.join("aitm-desktop.exe"), b"old-v0.1.1").unwrap();
        fs::write(target_dir.join("aitm-daemon.exe"), b"old-daemon").unwrap();
        fs::write(target_dir.join("aitm.exe"), b"old-cli").unwrap();
        fs::write(target_dir.join("aitm-hooks.json"), b"{\"keep\":true}").unwrap();

        fs::create_dir_all(&staged_dir).unwrap();
        fs::write(staged_dir.join("aitm-desktop.exe"), b"new-v0.2.0").unwrap();
        fs::write(staged_dir.join("aitm-daemon.exe"), b"new-daemon").unwrap();
        fs::write(staged_dir.join("aitm.exe"), b"new-cli").unwrap();

        let mut dummy = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Milliseconds 100"])
            .spawn()
            .unwrap();
        let dummy_pid = dummy.id();
        let reaper = thread::spawn(move || {
            let _ = dummy.wait();
        });

        let script_path = staging_root.join("apply-update.ps1");
        fs::write(&script_path, windows_swap_script()).unwrap();

        let status = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&script_path)
            .arg("-DesktopPid")
            .arg(dummy_pid.to_string())
            .arg("-TargetDir")
            .arg(&target_dir)
            .arg("-StagedDir")
            .arg(&staged_dir)
            .arg("-StagingRoot")
            .arg(&staging_root)
            .arg("-Relaunch")
            .arg("0")
            .status()
            .unwrap();
        let _ = reaper.join();
        assert!(status.success());

        assert_eq!(
            fs::read(target_dir.join("aitm-desktop.exe")).unwrap(),
            b"new-v0.2.0"
        );
        assert_eq!(
            fs::read(target_dir.join("aitm-daemon.exe")).unwrap(),
            b"new-daemon"
        );
        assert_eq!(
            fs::read(target_dir.join("aitm-hooks.json")).unwrap(),
            b"{\"keep\":true}"
        );
        assert!(!staging_root.exists());
    }
}
