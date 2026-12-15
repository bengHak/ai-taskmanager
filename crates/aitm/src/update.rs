use anyhow::{Context as AnyhowContext, Result, anyhow, bail, ensure};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    sync::Arc,
    time::Duration,
};
use ureq::{
    Agent,
    tls::{RootCerts, TlsConfig, TlsProvider},
};
use url::{Host, Url};
use zip::ZipArchive;

pub const DEFAULT_API_URL: &str =
    "https://api.github.com/repos/bengHak/ai-taskmanager/releases/latest";
pub const RELEASES_FALLBACK_URL: &str = "https://github.com/bengHak/ai-taskmanager/releases";
pub const UPDATE_API_URL_ENV: &str = "AITM_UPDATE_API_URL";
pub const DISABLE_UPDATE_CHECK_ENV: &str = "AITM_DISABLE_UPDATE_CHECK";
pub const UPDATE_APPLICATIONS_DIR_ENV: &str = "AITM_UPDATE_APPLICATIONS_DIR";
pub const UPDATE_LOG_FILENAME: &str = "last-update.log";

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
const NETWORK_REQUEST_FAILED: &str = "네트워크 요청에 실패했습니다";

const MACOS_BUNDLE_ID: &str = "org.aitm.desktop";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    MacosArm64,
    MacosX64,
    WindowsX64,
    Unsupported,
}

impl Platform {
    pub fn current() -> Self {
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

    pub fn asset_candidates(self) -> &'static [&'static str] {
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

    pub fn expected_asset_name(self) -> Option<&'static str> {
        self.asset_candidates().first().copied()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UrlPolicy {
    StrictGitHub,
    TestOverride {
        scheme: String,
        host: String,
        port: Option<u16>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateFailureCode {
    InvalidApiUrl,
    InvalidTestApiScheme,
    UrlCredentialsForbidden,
    MissingApiHost,
    UntrustedApiProtocol,
    UntrustedApiHost,
    UntrustedApiHostNamed,
    InvalidDownloadUrl,
    UntrustedDownloadProtocol,
    UntrustedDownloadHost,
    UnsupportedDigestAlgorithm,
    InvalidSha256Digest,
    TooManyRedirects,
    MissingRedirectLocation,
    InvalidRedirectUrl,
    InvalidCurrentVersion,
    DraftRelease,
    InvalidReleaseTag,
    PackageTooLarge,
    DownloadSizeOverflow,
    ArchiveEmptyPath,
    ArchiveInvalidChars,
    ArchiveAbsolutePath,
    ArchiveParentTraversal,
    ArchiveUnsafePath,
    ArchiveDriveLetter,
    ArchiveOpenFailed,
    ArchiveInvalidZip,
    ArchiveTooManyEntries,
    ArchiveInvalidBytes,
    ArchiveReadEntryName,
    ArchiveSymlinkBlocked,
    ExtractSizeOverflow,
    ExtractSizeLimit,
    ExtractEscapeWorkdir,
    BundleMissingApp,
    BundleMissingBinary,
    BundleMissingInfoPlist,
    BundleIdMismatch,
    CodesignExecFailed,
    CodesignVerifyFailed,
    WindowsMissingBinaries,
    NoPlatformPackage,
    UnsupportedInstallPath,
    DiskWriteIntegrityFailed,
    ArchiveEmpty,
    HelperLaunchFailed,
    MacosOnlyUpdate,
    WindowsOnlyUpdate,
    UnsupportedReason(UnsupportedReason),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateDetailError {
    pub code: UpdateFailureCode,
    pub detail: Option<String>,
}

impl UpdateDetailError {
    pub const fn new(code: UpdateFailureCode) -> Self {
        Self { code, detail: None }
    }

    pub fn with_detail(code: UpdateFailureCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: Some(detail.into()),
        }
    }

    pub fn message_for(&self, loc: crate::locale::Locale) -> String {
        use crate::locale::{CoreMsg, core_fmt_for, core_tr_for};
        let d = self.detail.as_deref().unwrap_or("");
        match self.code {
            UpdateFailureCode::InvalidApiUrl => {
                core_tr_for(loc, CoreMsg::UpdateErrInvalidApiUrl).into()
            }
            UpdateFailureCode::InvalidTestApiScheme => {
                core_tr_for(loc, CoreMsg::UpdateErrInvalidTestApiScheme).into()
            }
            UpdateFailureCode::UrlCredentialsForbidden => {
                core_tr_for(loc, CoreMsg::UpdateErrUrlCredentialsForbidden).into()
            }
            UpdateFailureCode::MissingApiHost => {
                core_tr_for(loc, CoreMsg::UpdateErrMissingApiHost).into()
            }
            UpdateFailureCode::UntrustedApiProtocol => {
                core_tr_for(loc, CoreMsg::UpdateErrUntrustedApiProtocol).into()
            }
            UpdateFailureCode::UntrustedApiHost => {
                core_tr_for(loc, CoreMsg::UpdateErrUntrustedApiHost).into()
            }
            UpdateFailureCode::UntrustedApiHostNamed => {
                core_fmt_for(loc, CoreMsg::UpdateErrUntrustedApiHostNamed, &[("host", d)])
            }
            UpdateFailureCode::InvalidDownloadUrl => {
                core_tr_for(loc, CoreMsg::UpdateErrInvalidDownloadUrl).into()
            }
            UpdateFailureCode::UntrustedDownloadProtocol => {
                core_tr_for(loc, CoreMsg::UpdateErrUntrustedDownloadProtocol).into()
            }
            UpdateFailureCode::UntrustedDownloadHost => {
                core_fmt_for(loc, CoreMsg::UpdateErrUntrustedDownloadHost, &[("host", d)])
            }
            UpdateFailureCode::UnsupportedDigestAlgorithm => {
                core_tr_for(loc, CoreMsg::UpdateErrUnsupportedDigestAlgorithm).into()
            }
            UpdateFailureCode::InvalidSha256Digest => {
                core_tr_for(loc, CoreMsg::UpdateErrInvalidSha256Digest).into()
            }
            UpdateFailureCode::TooManyRedirects => {
                core_tr_for(loc, CoreMsg::UpdateErrTooManyRedirects).into()
            }
            UpdateFailureCode::MissingRedirectLocation => {
                core_tr_for(loc, CoreMsg::UpdateErrMissingRedirectLocation).into()
            }
            UpdateFailureCode::InvalidRedirectUrl => {
                core_tr_for(loc, CoreMsg::UpdateErrInvalidRedirectUrl).into()
            }
            UpdateFailureCode::InvalidCurrentVersion => {
                core_tr_for(loc, CoreMsg::UpdateErrInvalidCurrentVersion).into()
            }
            UpdateFailureCode::DraftRelease => {
                core_tr_for(loc, CoreMsg::UpdateErrDraftRelease).into()
            }
            UpdateFailureCode::InvalidReleaseTag => {
                core_fmt_for(loc, CoreMsg::UpdateErrInvalidReleaseTag, &[("tag", d)])
            }
            UpdateFailureCode::PackageTooLarge => {
                core_tr_for(loc, CoreMsg::UpdateErrPackageTooLarge).into()
            }
            UpdateFailureCode::DownloadSizeOverflow => {
                core_tr_for(loc, CoreMsg::UpdateErrDownloadSizeOverflow).into()
            }
            UpdateFailureCode::ArchiveEmptyPath => {
                core_tr_for(loc, CoreMsg::UpdateErrArchiveEmptyPath).into()
            }
            UpdateFailureCode::ArchiveInvalidChars => {
                core_fmt_for(loc, CoreMsg::UpdateErrArchiveInvalidChars, &[("path", d)])
            }
            UpdateFailureCode::ArchiveAbsolutePath => {
                core_fmt_for(loc, CoreMsg::UpdateErrArchiveAbsolutePath, &[("path", d)])
            }
            UpdateFailureCode::ArchiveParentTraversal => core_fmt_for(
                loc,
                CoreMsg::UpdateErrArchiveParentTraversal,
                &[("path", d)],
            ),
            UpdateFailureCode::ArchiveUnsafePath => {
                core_fmt_for(loc, CoreMsg::UpdateErrArchiveUnsafePath, &[("path", d)])
            }
            UpdateFailureCode::ArchiveDriveLetter => {
                core_fmt_for(loc, CoreMsg::UpdateErrArchiveDriveLetter, &[("path", d)])
            }
            UpdateFailureCode::ArchiveOpenFailed => {
                core_tr_for(loc, CoreMsg::UpdateErrArchiveOpenFailed).into()
            }
            UpdateFailureCode::ArchiveInvalidZip => {
                core_tr_for(loc, CoreMsg::UpdateErrArchiveInvalidZip).into()
            }
            UpdateFailureCode::ArchiveTooManyEntries => {
                core_tr_for(loc, CoreMsg::UpdateErrArchiveTooManyEntries).into()
            }
            UpdateFailureCode::ArchiveInvalidBytes => {
                core_tr_for(loc, CoreMsg::UpdateErrArchiveInvalidBytes).into()
            }
            UpdateFailureCode::ArchiveReadEntryName => {
                core_tr_for(loc, CoreMsg::UpdateErrArchiveReadEntryName).into()
            }
            UpdateFailureCode::ArchiveSymlinkBlocked => {
                core_fmt_for(loc, CoreMsg::UpdateErrArchiveSymlinkBlocked, &[("path", d)])
            }
            UpdateFailureCode::ExtractSizeOverflow => {
                core_tr_for(loc, CoreMsg::UpdateErrExtractSizeOverflow).into()
            }
            UpdateFailureCode::ExtractSizeLimit => {
                core_tr_for(loc, CoreMsg::UpdateErrExtractSizeLimit).into()
            }
            UpdateFailureCode::ExtractEscapeWorkdir => {
                core_tr_for(loc, CoreMsg::UpdateErrExtractEscapeWorkdir).into()
            }
            UpdateFailureCode::BundleMissingApp => {
                core_tr_for(loc, CoreMsg::UpdateErrBundleMissingApp).into()
            }
            UpdateFailureCode::BundleMissingBinary => {
                core_fmt_for(loc, CoreMsg::UpdateErrBundleMissingBinary, &[("binary", d)])
            }
            UpdateFailureCode::BundleMissingInfoPlist => {
                core_tr_for(loc, CoreMsg::UpdateErrBundleMissingInfoPlist).into()
            }
            UpdateFailureCode::BundleIdMismatch => {
                core_fmt_for(loc, CoreMsg::UpdateErrBundleIdMismatch, &[("bundle_id", d)])
            }
            UpdateFailureCode::CodesignExecFailed => {
                core_tr_for(loc, CoreMsg::UpdateErrCodesignExecFailed).into()
            }
            UpdateFailureCode::CodesignVerifyFailed => {
                core_tr_for(loc, CoreMsg::UpdateErrCodesignVerifyFailed).into()
            }
            UpdateFailureCode::WindowsMissingBinaries => {
                core_tr_for(loc, CoreMsg::UpdateErrWindowsMissingBinaries).into()
            }
            UpdateFailureCode::NoPlatformPackage => {
                core_tr_for(loc, CoreMsg::UpdateErrNoPlatformPackage).into()
            }
            UpdateFailureCode::UnsupportedInstallPath => {
                core_tr_for(loc, CoreMsg::UpdateErrUnsupportedInstallPath).into()
            }
            UpdateFailureCode::DiskWriteIntegrityFailed => {
                core_tr_for(loc, CoreMsg::UpdateErrDiskWriteIntegrityFailed).into()
            }
            UpdateFailureCode::ArchiveEmpty => {
                core_tr_for(loc, CoreMsg::UpdateErrArchiveEmpty).into()
            }
            UpdateFailureCode::HelperLaunchFailed => {
                core_tr_for(loc, CoreMsg::UpdateErrHelperLaunchFailed).into()
            }
            UpdateFailureCode::MacosOnlyUpdate => {
                core_tr_for(loc, CoreMsg::UpdateErrMacosOnlyUpdate).into()
            }
            UpdateFailureCode::WindowsOnlyUpdate => {
                core_tr_for(loc, CoreMsg::UpdateErrWindowsOnlyUpdate).into()
            }
            UpdateFailureCode::UnsupportedReason(reason) => reason.message_for(loc).into(),
        }
    }
}

impl std::fmt::Display for UpdateDetailError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message_for(crate::locale::Locale::En))
    }
}

impl std::error::Error for UpdateDetailError {}

impl UrlPolicy {
    pub fn from_api_url(api_url: &str, is_override: bool) -> Result<Self> {
        let parsed = Url::parse(api_url).map_err(|e| {
            anyhow::Error::new(e).context(UpdateDetailError::new(UpdateFailureCode::InvalidApiUrl))
        })?;
        if !is_override {
            let policy = Self::StrictGitHub;
            policy.validate_api_url(api_url)?;
            return Ok(policy);
        }
        if !matches!(parsed.scheme(), "http" | "https") {
            return Err(UpdateDetailError::new(UpdateFailureCode::InvalidTestApiScheme).into());
        }
        if !(parsed.username().is_empty() && parsed.password().is_none()) {
            return Err(UpdateDetailError::new(UpdateFailureCode::UrlCredentialsForbidden).into());
        }
        let host = parsed
            .host_str()
            .map(str::to_ascii_lowercase)
            .ok_or_else(|| UpdateDetailError::new(UpdateFailureCode::MissingApiHost))?;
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

    pub fn validate_api_url(&self, raw: &str) -> Result<Url> {
        let parsed = Url::parse(raw).map_err(|e| {
            anyhow::Error::new(e).context(UpdateDetailError::new(UpdateFailureCode::InvalidApiUrl))
        })?;
        if self.matches_test_origin(&parsed) {
            return Ok(parsed);
        }
        if !Self::is_strict_https_default_port(&parsed) {
            return Err(UpdateDetailError::new(UpdateFailureCode::UntrustedApiProtocol).into());
        }
        let Some(Host::Domain(domain)) = parsed.host() else {
            return Err(UpdateDetailError::new(UpdateFailureCode::UntrustedApiHost).into());
        };
        let host = domain.to_ascii_lowercase();
        if !(host == "api.github.com"
            && (parsed.path().starts_with("/repos/bengHak/ai-taskmanager/")
                || parsed.path().starts_with("/repositories/")))
        {
            return Err(UpdateDetailError::with_detail(
                UpdateFailureCode::UntrustedApiHostNamed,
                host,
            )
            .into());
        }
        Ok(parsed)
    }

    pub fn validate_download_url(&self, raw: &str) -> Result<Url> {
        let parsed = Url::parse(raw).map_err(|e| {
            anyhow::Error::new(e).context(UpdateDetailError::new(
                UpdateFailureCode::InvalidDownloadUrl,
            ))
        })?;
        if self.matches_test_origin(&parsed) {
            return Ok(parsed);
        }
        if !Self::is_strict_https_default_port(&parsed) {
            return Err(
                UpdateDetailError::new(UpdateFailureCode::UntrustedDownloadProtocol).into(),
            );
        }
        if !Self::is_trusted_github_download_host(&parsed) {
            return Err(UpdateDetailError::with_detail(
                UpdateFailureCode::UntrustedDownloadHost,
                parsed.host_str().unwrap_or("(none)"),
            )
            .into());
        }
        Ok(parsed)
    }

    pub fn validate_release_page_url(&self, raw: &str) -> Option<String> {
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

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    pub sha256: Option<String>,
    pub size: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum UnsupportedReason {
    DevelopmentBuild,
    NotAppBundle,
    AppTranslocated,
    NotPortableInstall,
    ReadOnlyLocation,
    UnsupportedPlatform,
}

impl UnsupportedReason {
    pub fn message(&self) -> &'static str {
        self.message_for(crate::locale::current())
    }

    pub fn message_for(&self, locale: crate::locale::Locale) -> &'static str {
        use crate::locale::{CoreMsg, core_tr_for};
        let msg = match self {
            Self::DevelopmentBuild => CoreMsg::UpdateUnsupportedDevelopmentBuild,
            Self::NotAppBundle => CoreMsg::UpdateUnsupportedNotAppBundle,
            Self::AppTranslocated => CoreMsg::UpdateUnsupportedAppTranslocated,
            Self::NotPortableInstall => CoreMsg::UpdateUnsupportedNotPortableInstall,
            Self::ReadOnlyLocation => CoreMsg::UpdateUnsupportedReadOnlyLocation,
            Self::UnsupportedPlatform => CoreMsg::UpdateUnsupportedUnsupportedPlatform,
        };
        core_tr_for(locale, msg)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallTarget {
    MacosAppBundle { app_path: PathBuf },
    MacosApplicationsInstall { app_path: PathBuf },
    WindowsPortableDir { install_dir: PathBuf },
    Unsupported(UnsupportedReason),
}

impl InstallTarget {
    pub fn supports_in_place(&self) -> bool {
        matches!(
            self,
            Self::MacosAppBundle { .. } | Self::WindowsPortableDir { .. }
        )
    }

    pub fn is_applications_install(&self) -> bool {
        matches!(self, Self::MacosApplicationsInstall { .. })
    }

    pub fn supports_self_update(&self) -> bool {
        self.supports_in_place() || self.is_applications_install()
    }

    pub fn unsupported_reason(&self) -> Option<&UnsupportedReason> {
        match self {
            Self::Unsupported(reason) => Some(reason),
            _ => None,
        }
    }

    pub fn install_path(&self) -> Option<&Path> {
        match self {
            Self::MacosAppBundle { app_path } | Self::MacosApplicationsInstall { app_path } => {
                Some(app_path.as_path())
            }
            Self::WindowsPortableDir { install_dir } => Some(install_dir.as_path()),
            Self::Unsupported(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvailableUpdate {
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
    pub fn can_self_update(&self) -> bool {
        self.asset.is_some() && self.install_target.supports_self_update()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CheckOutcome {
    UpToDate {
        current_version: String,
        latest_version: String,
        latest_tag: String,
        html_url: String,
        notes: String,
        notes_truncated: bool,
    },
    UpdateAvailable(Box<AvailableUpdate>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageProgress {
    Downloading { downloaded: u64, total: Option<u64> },
    Verifying,
    Extracting,
    Validating,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedUpdate {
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

fn env_flag_truthy(value: Option<&std::ffi::OsStr>) -> bool {
    let Some(raw) = value.and_then(|v| v.to_str()) else {
        return false;
    };
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

pub fn has_api_url_override() -> bool {
    std::env::var(UPDATE_API_URL_ENV).is_ok_and(|raw| !raw.trim().is_empty())
}

pub fn should_auto_check_on_startup_with(
    has_aitm_home: bool,
    disable_env: Option<&std::ffi::OsStr>,
    has_api_override: bool,
    pref_enabled: bool,
) -> bool {
    (!has_aitm_home || has_api_override) && !env_flag_truthy(disable_env) && pref_enabled
}

pub fn configured_api_endpoint() -> Result<(String, UrlPolicy)> {
    match std::env::var(UPDATE_API_URL_ENV) {
        Ok(raw) if !raw.trim().is_empty() => {
            let trimmed = raw.trim().to_owned();
            let policy = UrlPolicy::from_api_url(&trimmed, true)?;
            Ok((trimmed, policy))
        }
        _ => Ok((DEFAULT_API_URL.to_owned(), UrlPolicy::StrictGitHub)),
    }
}

pub fn parse_version(raw: &str) -> Option<Version> {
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

pub fn is_newer_version(current: &Version, latest: &Version) -> bool {
    if current.pre.is_empty() && !latest.pre.is_empty() {
        return false;
    }
    latest > current
}

pub fn parse_sha256_digest(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .ok_or_else(|| UpdateDetailError::new(UpdateFailureCode::UnsupportedDigestAlgorithm))?;
    if !(hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())) {
        return Err(UpdateDetailError::new(UpdateFailureCode::InvalidSha256Digest).into());
    }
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

pub fn summarize_release_notes(raw: &str) -> (String, bool) {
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

pub fn format_bytes(bytes: u64) -> String {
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

pub fn is_cargo_target_path(path: &Path) -> bool {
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

fn probe_applications_dir_writable(dir: &Path) -> bool {
    match fs::symlink_metadata(dir) {
        Ok(_) => probe_dir_writable(dir),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            dir.parent().is_some_and(probe_dir_writable)
        }
        Err(_) => false,
    }
}

pub fn macos_applications_candidates_from(
    override_env: Option<&std::ffi::OsStr>,
    home_env: Option<&std::ffi::OsStr>,
) -> Vec<PathBuf> {
    if let Some(raw) = override_env {
        let trimmed = raw.to_string_lossy().trim().to_owned();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let path = PathBuf::from(&trimmed);
        let abs = if path.is_absolute() || path.has_root() {
            path
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(&path))
                .unwrap_or(path)
        };
        return vec![abs];
    }
    let mut candidates = vec![PathBuf::from("/Applications")];
    if let Some(home) = home_env.filter(|h| !h.is_empty()) {
        candidates.push(PathBuf::from(home).join("Applications"));
    }
    candidates
}

pub fn default_macos_applications_candidates() -> Vec<PathBuf> {
    macos_applications_candidates_from(
        std::env::var_os(UPDATE_APPLICATIONS_DIR_ENV).as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

pub fn detect_install_target_with<F, G, H>(
    exe_path: &Path,
    platform: Platform,
    applications_candidates: &[PathBuf],
    is_writable: F,
    can_use_applications_dir: G,
    file_exists: H,
) -> InstallTarget
where
    F: Fn(&Path) -> bool,
    G: Fn(&Path) -> bool,
    H: Fn(&Path) -> bool,
{
    let raw = exe_path.to_string_lossy();
    match platform {
        Platform::MacosArm64 | Platform::MacosX64 => {
            let fallback = |reason: UnsupportedReason| -> InstallTarget {
                for dir in applications_candidates {
                    if can_use_applications_dir(dir) {
                        return InstallTarget::MacosApplicationsInstall {
                            app_path: dir.join("AITM.app"),
                        };
                    }
                }
                InstallTarget::Unsupported(reason)
            };

            if raw.contains("/AppTranslocation/") || raw.contains("\\AppTranslocation\\") {
                return fallback(UnsupportedReason::AppTranslocated);
            }
            if is_cargo_target_path(exe_path) {
                return fallback(UnsupportedReason::DevelopmentBuild);
            }
            let Some(macos_dir) = exe_path.parent() else {
                return fallback(UnsupportedReason::NotAppBundle);
            };
            let Some(contents_dir) = macos_dir.parent() else {
                return fallback(UnsupportedReason::NotAppBundle);
            };
            let Some(app_path) = contents_dir.parent() else {
                return fallback(UnsupportedReason::NotAppBundle);
            };
            let is_bundle = macos_dir.file_name().and_then(|n| n.to_str()) == Some("MacOS")
                && contents_dir.file_name().and_then(|n| n.to_str()) == Some("Contents")
                && app_path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
                && file_exists(&contents_dir.join("Info.plist"));
            if !is_bundle {
                return fallback(UnsupportedReason::NotAppBundle);
            }
            let Some(parent) = app_path.parent() else {
                return fallback(UnsupportedReason::ReadOnlyLocation);
            };
            if !is_writable(parent) {
                return fallback(UnsupportedReason::ReadOnlyLocation);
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
            let exe_name = exe_path.file_name().and_then(|n| n.to_str());
            let has_sibling = |name: &str| {
                !exe_name.is_some_and(|cur| cur.eq_ignore_ascii_case(name))
                    && file_exists(&install_dir.join(name))
            };
            let looks_portable = has_sibling("aitm-desktop.exe")
                || has_sibling("aitm-daemon.exe")
                || has_sibling("aitm.exe")
                || has_sibling("Start AITM.cmd");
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

pub fn detect_install_target_from<F, G>(
    exe_path: &Path,
    platform: Platform,
    is_writable: F,
    file_exists: G,
) -> InstallTarget
where
    F: Fn(&Path) -> bool,
    G: Fn(&Path) -> bool,
{
    detect_install_target_with(exe_path, platform, &[], is_writable, |_| false, file_exists)
}

pub fn detect_install_target() -> InstallTarget {
    let Ok(exe) = std::env::current_exe() else {
        return InstallTarget::Unsupported(UnsupportedReason::UnsupportedPlatform);
    };
    #[cfg(unix)]
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let platform = Platform::current();
    let candidates = match platform {
        Platform::MacosArm64 | Platform::MacosX64 => default_macos_applications_candidates(),
        _ => Vec::new(),
    };
    detect_install_target_with(
        &exe,
        platform,
        &candidates,
        probe_dir_writable,
        probe_applications_dir_writable,
        |p| p.is_file(),
    )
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
        let response = req.call().map_err(|err| {
            if matches!(
                err,
                ureq::Error::Io(_)
                    | ureq::Error::Timeout(_)
                    | ureq::Error::HostNotFound
                    | ureq::Error::ConnectionFailed
            ) {
                let error = anyhow::Error::new(err);
                if github_api {
                    error.context(ReleaseCheckRequestError)
                } else {
                    error.context(PackageDownloadRequestError)
                }
            } else {
                anyhow!("{NETWORK_REQUEST_FAILED}: {err}")
            }
        })?;
        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            if hop >= MAX_REDIRECTS {
                return Err(UpdateDetailError::new(UpdateFailureCode::TooManyRedirects).into());
            }
            let location = response
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    UpdateDetailError::new(UpdateFailureCode::MissingRedirectLocation)
                })?;
            let next = current.join(location).map_err(|e| {
                anyhow::Error::new(e).context(UpdateDetailError::new(
                    UpdateFailureCode::InvalidRedirectUrl,
                ))
            })?;
            current = if github_api {
                policy.validate_api_url(next.as_str())?
            } else {
                policy.validate_download_url(next.as_str())?
            };
            continue;
        }
        return Ok(response);
    }
    Err(UpdateDetailError::new(UpdateFailureCode::TooManyRedirects).into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseCheckHttpError(pub u16);

impl std::fmt::Display for ReleaseCheckHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            404 => f.write_str("공개된 GitHub 릴리즈를 아직 찾을 수 없습니다."),
            403 | 429 => f.write_str(
                "GitHub API 요청 한도에 도달했습니다. 잠시 후 다시 시도하거나 릴리즈 페이지를 열어 주세요.",
            ),
            status => write!(f, "GitHub 릴리즈 조회에 실패했습니다 (HTTP {status})."),
        }
    }
}

impl std::error::Error for ReleaseCheckHttpError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseCheckRequestError;

impl std::fmt::Display for ReleaseCheckRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(NETWORK_REQUEST_FAILED)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseCheckReadError;

impl std::fmt::Display for ReleaseCheckReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("릴리즈 응답을 읽지 못했습니다")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseCheckParseError;

impl std::fmt::Display for ReleaseCheckParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("릴리즈 메타데이터 JSON을 해석하지 못했습니다.")
    }
}

pub fn check_latest_release_with(
    api_url: &str,
    policy: &UrlPolicy,
    current_version_str: &str,
    platform: Platform,
    install_target: InstallTarget,
) -> Result<CheckOutcome> {
    let current = parse_version(current_version_str)
        .ok_or_else(|| UpdateDetailError::new(UpdateFailureCode::InvalidCurrentVersion))?;
    let agent = build_http_agent(policy, API_TIMEOUT, Some(API_TIMEOUT));
    let mut response = get_with_validated_redirects(&agent, api_url, policy, true)?;
    let status = response.status().as_u16();
    ensure!(status == 200, ReleaseCheckHttpError(status));
    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_API_RESPONSE_BYTES)
        .read_to_string()
        .context(ReleaseCheckReadError)?;
    let release: GitHubRelease = serde_json::from_str(&body).context(ReleaseCheckParseError)?;
    if release.draft {
        return Err(UpdateDetailError::new(UpdateFailureCode::DraftRelease).into());
    }
    let latest = parse_version(&release.tag_name).ok_or_else(|| {
        UpdateDetailError::with_detail(UpdateFailureCode::InvalidReleaseTag, &release.tag_name)
    })?;
    let html_url = release
        .html_url
        .as_deref()
        .and_then(|raw| policy.validate_release_page_url(raw))
        .unwrap_or_else(|| RELEASES_FALLBACK_URL.to_owned());
    let (notes, notes_truncated) =
        summarize_release_notes(release.body.as_deref().unwrap_or_default());

    if release.prerelease && current.pre.is_empty() {
        return Ok(CheckOutcome::UpToDate {
            current_version: current.to_string(),
            latest_version: current.to_string(),
            latest_tag: format!("v{current}"),
            html_url: RELEASES_FALLBACK_URL.to_owned(),
            notes: String::new(),
            notes_truncated: false,
        });
    }
    if !is_newer_version(&current, &latest) {
        return Ok(CheckOutcome::UpToDate {
            current_version: current.to_string(),
            latest_version: latest.to_string(),
            latest_tag: release.tag_name,
            html_url,
            notes,
            notes_truncated,
        });
    }
    let asset = select_asset(&release.assets, platform, policy)?;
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

pub fn check_latest_release_for_version(current_version_str: &str) -> Result<CheckOutcome> {
    let (api_url, policy) = configured_api_endpoint()?;
    check_latest_release_with(
        &api_url,
        &policy,
        current_version_str,
        Platform::current(),
        detect_install_target(),
    )
}

pub fn check_latest_release() -> Result<CheckOutcome> {
    check_latest_release_for_version(env!("CARGO_PKG_VERSION"))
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

pub fn compute_file_sha256(path: &Path) -> Result<String> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChecksumMismatch;

impl std::fmt::Display for ChecksumMismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("다운로드 파일의 SHA-256 무결성 검증에 실패했습니다. 설치를 중단했습니다.")
    }
}

impl std::error::Error for ChecksumMismatch {}

pub fn verify_sha256(actual_hex: &str, expected_hex: &str) -> Result<()> {
    ensure!(
        actual_hex.eq_ignore_ascii_case(expected_hex),
        ChecksumMismatch
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackageDownloadHttpError(pub u16);

impl std::fmt::Display for PackageDownloadHttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "업데이트 패키지 다운로드에 실패했습니다 (HTTP {}).",
            self.0
        )
    }
}

impl std::error::Error for PackageDownloadHttpError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackageDownloadRequestError;

impl std::fmt::Display for PackageDownloadRequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(NETWORK_REQUEST_FAILED)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PackageDownloadReadError;

impl std::fmt::Display for PackageDownloadReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("다운로드 스트림을 읽지 못했습니다")
    }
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
    ensure!(status == 200, PackageDownloadHttpError(status));
    let total = response.body().content_length().or(asset.size);
    if let Some(len) = total
        && len > MAX_DOWNLOAD_BYTES
    {
        return Err(UpdateDetailError::new(UpdateFailureCode::PackageTooLarge).into());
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
        let n = reader.read(&mut buf).context(PackageDownloadReadError)?;
        if n == 0 {
            break;
        }
        downloaded = downloaded
            .checked_add(n as u64)
            .ok_or_else(|| UpdateDetailError::new(UpdateFailureCode::DownloadSizeOverflow))?;
        if downloaded > MAX_DOWNLOAD_BYTES {
            return Err(UpdateDetailError::new(UpdateFailureCode::PackageTooLarge).into());
        }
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
    if raw_name.is_empty() {
        return Err(UpdateDetailError::new(UpdateFailureCode::ArchiveEmptyPath).into());
    }
    if raw_name.contains('\0') || raw_name.contains('\\') || raw_name.contains(':') {
        return Err(UpdateDetailError::with_detail(
            UpdateFailureCode::ArchiveInvalidChars,
            raw_name,
        )
        .into());
    }
    if raw_name.starts_with('/') {
        return Err(UpdateDetailError::with_detail(
            UpdateFailureCode::ArchiveAbsolutePath,
            raw_name,
        )
        .into());
    }
    if raw_name.split('/').any(|seg| seg == "..") {
        return Err(UpdateDetailError::with_detail(
            UpdateFailureCode::ArchiveParentTraversal,
            raw_name,
        )
        .into());
    }
    let rel = enclosed.ok_or_else(|| {
        UpdateDetailError::with_detail(UpdateFailureCode::ArchiveUnsafePath, raw_name)
    })?;
    let mut clean = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                if text.contains(':') {
                    return Err(UpdateDetailError::with_detail(
                        UpdateFailureCode::ArchiveDriveLetter,
                        raw_name,
                    )
                    .into());
                }
                clean.push(part);
            }
            _ => {
                return Err(UpdateDetailError::with_detail(
                    UpdateFailureCode::ArchiveParentTraversal,
                    raw_name,
                )
                .into());
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(UpdateDetailError::new(UpdateFailureCode::ArchiveEmptyPath).into());
    }
    Ok(clean)
}

pub fn extract_zip_safely(zip_path: &Path, dest_dir: &Path) -> Result<usize> {
    let file = File::open(zip_path).map_err(|e| {
        anyhow::Error::new(e).context(UpdateDetailError::new(UpdateFailureCode::ArchiveOpenFailed))
    })?;
    let mut archive = ZipArchive::new(file).map_err(|e| {
        anyhow::Error::new(e).context(UpdateDetailError::new(UpdateFailureCode::ArchiveInvalidZip))
    })?;
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(UpdateDetailError::new(UpdateFailureCode::ArchiveTooManyEntries).into());
    }

    // Pass 1: validate every entry path, symlink status, and declared size before writing anything.
    let mut declared_total = 0u64;
    let mut validated_paths = Vec::with_capacity(archive.len());
    for i in 0..archive.len() {
        let entry = archive.by_index(i)?;
        if entry.name_raw().contains(&b'\\') || entry.name_raw().contains(&0) {
            return Err(UpdateDetailError::new(UpdateFailureCode::ArchiveInvalidBytes).into());
        }
        let raw_name = entry
            .name()
            .map_err(|e| {
                anyhow::Error::new(e).context(UpdateDetailError::new(
                    UpdateFailureCode::ArchiveReadEntryName,
                ))
            })?
            .into_owned();
        let is_symlink = entry.is_symlink()
            || entry
                .unix_mode()
                .is_some_and(|mode| (mode & 0o170000) == 0o120000);
        if is_symlink {
            return Err(UpdateDetailError::with_detail(
                UpdateFailureCode::ArchiveSymlinkBlocked,
                raw_name,
            )
            .into());
        }
        let rel = validate_archive_entry_path(&raw_name, entry.enclosed_name().as_deref())?;
        declared_total = declared_total
            .checked_add(entry.size())
            .ok_or_else(|| UpdateDetailError::new(UpdateFailureCode::ExtractSizeOverflow))?;
        if declared_total > MAX_EXTRACTED_BYTES {
            return Err(UpdateDetailError::new(UpdateFailureCode::ExtractSizeLimit).into());
        }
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
        if !target.starts_with(&dest_canon) {
            return Err(UpdateDetailError::new(UpdateFailureCode::ExtractEscapeWorkdir).into());
        }
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
            let parent_canon = fs::canonicalize(parent)?;
            if !parent_canon.starts_with(&dest_canon) {
                return Err(UpdateDetailError::new(UpdateFailureCode::ExtractEscapeWorkdir).into());
            }
        }
        let mut out = File::create(&target)?;
        loop {
            let n = entry.read(&mut buf)?;
            if n == 0 {
                break;
            }
            actual_written = actual_written
                .checked_add(n as u64)
                .ok_or_else(|| UpdateDetailError::new(UpdateFailureCode::ExtractSizeOverflow))?;
            if actual_written > MAX_EXTRACTED_BYTES {
                return Err(UpdateDetailError::new(UpdateFailureCode::ExtractSizeLimit).into());
            }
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

pub fn validate_macos_staged_bundle(extracted_dir: &Path) -> Result<PathBuf> {
    let candidates = [
        extracted_dir.join("AITM").join("AITM.app"),
        extracted_dir.join("AITM.app"),
    ];
    let app = candidates
        .into_iter()
        .find(|p| p.is_dir())
        .ok_or_else(|| UpdateDetailError::new(UpdateFailureCode::BundleMissingApp))?;
    let macos_bin = app.join("Contents").join("MacOS");
    for binary in ["aitm-desktop", "aitm-daemon", "aitm"] {
        let bin_path = macos_bin.join(binary);
        if !is_regular_non_symlink_file(&bin_path) {
            return Err(UpdateDetailError::with_detail(
                UpdateFailureCode::BundleMissingBinary,
                binary,
            )
            .into());
        }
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
    if !is_regular_non_symlink_file(&info_plist) {
        return Err(UpdateDetailError::new(UpdateFailureCode::BundleMissingInfoPlist).into());
    }
    let plist_bytes = fs::read(&info_plist)?;
    let plist_text = String::from_utf8_lossy(&plist_bytes);
    if !plist_text.contains(MACOS_BUNDLE_ID) {
        return Err(UpdateDetailError::with_detail(
            UpdateFailureCode::BundleIdMismatch,
            MACOS_BUNDLE_ID,
        )
        .into());
    }

    #[cfg(target_os = "macos")]
    if app.join("Contents").join("_CodeSignature").is_dir() {
        let status = Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(&app)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| {
                anyhow::Error::new(e).context(UpdateDetailError::new(
                    UpdateFailureCode::CodesignExecFailed,
                ))
            })?;
        if !status.success() {
            return Err(UpdateDetailError::new(UpdateFailureCode::CodesignVerifyFailed).into());
        }
    }

    Ok(app)
}

pub fn validate_windows_staged_dir(extracted_dir: &Path) -> Result<PathBuf> {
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
    Err(UpdateDetailError::new(UpdateFailureCode::WindowsMissingBinaries).into())
}

pub fn download_and_stage_update(
    update: &AvailableUpdate,
    policy: &UrlPolicy,
    staging_base: &Path,
    mut on_progress: impl FnMut(StageProgress),
) -> Result<StagedUpdate> {
    let asset = update
        .asset
        .as_ref()
        .ok_or_else(|| UpdateDetailError::new(UpdateFailureCode::NoPlatformPackage))?;
    if !update.install_target.supports_self_update() {
        let code = update.install_target.unsupported_reason().copied().map_or(
            UpdateFailureCode::UnsupportedInstallPath,
            UpdateFailureCode::UnsupportedReason,
        );
        return Err(UpdateDetailError::new(code).into());
    }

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
        if computed_sha256 != stream_sha256 {
            return Err(UpdateDetailError::new(UpdateFailureCode::DiskWriteIntegrityFailed).into());
        }
        let digest_verified = if let Some(expected) = asset.sha256.as_deref() {
            verify_sha256(&computed_sha256, expected)?;
            true
        } else {
            false
        };

        on_progress(StageProgress::Extracting);
        let extracted_dir = staging_root.join("extracted");
        let count = extract_zip_safely(&archive_path, &extracted_dir)?;
        if count == 0 {
            return Err(UpdateDetailError::new(UpdateFailureCode::ArchiveEmpty).into());
        }

        on_progress(StageProgress::Validating);
        let payload_path = match &update.install_target {
            InstallTarget::MacosAppBundle { .. }
            | InstallTarget::MacosApplicationsInstall { .. } => {
                validate_macos_staged_bundle(&extracted_dir)?
            }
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

pub fn macos_swap_script() -> &'static str {
    r#"#!/bin/sh
set -eu
PID="$1"
TARGET="$2"
STAGED="$3"
STAGING_ROOT="$4"
RELAUNCH="${5:-1}"

log() {
  printf '[aitm-update %s] %s\n' "$(date '+%Y-%m-%dT%H:%M:%S%z' 2>/dev/null || echo 'now')" "$*"
}

log "Starting macOS update helper (pid=$PID target=$TARGET relaunch=$RELAUNCH)"

i=0
while [ "$i" -lt 150 ]; do
  if ! kill -0 "$PID" 2>/dev/null; then
    break
  fi
  sleep 0.2
  i=$((i + 1))
done
if kill -0 "$PID" 2>/dev/null; then
  log "ERROR: calling process $PID did not exit within timeout"
  rm -rf "$STAGING_ROOT" || true
  exit 1
fi

PARENT="$(dirname "$TARGET")"
BASE="$(basename "$TARGET")"
NEXT="$PARENT/.${BASE}.update-new.$$"
BACKUP="$PARENT/.${BASE}.update-bak.$$"
HAD_EXISTING=0

cleanup_fail() {
  reason="${1:-update failed}"
  log "ERROR: $reason"
  rm -rf "$NEXT" "$STAGING_ROOT" || true
  if [ "$HAD_EXISTING" = "1" ] && [ -e "$TARGET" ] && [ "$RELAUNCH" = "1" ]; then
    log "Relaunching restored $TARGET after failed update"
    open -n "$TARGET" || log "WARNING: failed to relaunch restored $TARGET"
  fi
  exit 1
}

stop_target_binary() {
  bin_name="$1"
  bin_raw="$TARGET/Contents/MacOS/$bin_name"
  bin_real=""
  if [ -n "$REAL_TARGET" ]; then
    bin_real="$REAL_TARGET/Contents/MacOS/$bin_name"
  fi
  pids=""
  ps_out="$(ps -ax -o pid=,comm= 2>/dev/null || true)"
  while IFS= read -r line; do
    trimmed="${line#"${line%%[![:space:]]*}"}"
    [ -z "$trimmed" ] && continue
    proc_pid="${trimmed%%[[:space:]]*}"
    rest="${trimmed#"$proc_pid"}"
    proc_comm="${rest#"${rest%%[![:space:]]*}"}"
    [ "$proc_pid" = "$$" ] && continue
    if [ "$proc_comm" = "$bin_raw" ] || { [ -n "$bin_real" ] && [ "$proc_comm" = "$bin_real" ]; }; then
      pids="$pids $proc_pid"
    fi
  done <<EOF
$ps_out
EOF

  for p in $pids; do
    log "Stopping $bin_name (pid $p) inside $TARGET"
    kill -TERM "$p" 2>/dev/null || true
  done
  for p in $pids; do
    w=0
    while [ "$w" -lt 25 ]; do
      if ! kill -0 "$p" 2>/dev/null; then
        break
      fi
      sleep 0.2
      w=$((w + 1))
    done
    if kill -0 "$p" 2>/dev/null; then
      log "Force-stopping $bin_name (pid $p)"
      kill -KILL "$p" 2>/dev/null || true
      w=0
      while [ "$w" -lt 25 ]; do
        if ! kill -0 "$p" 2>/dev/null; then
          break
        fi
        sleep 0.2
        w=$((w + 1))
      done
    fi
  done
}

if ! mkdir -p "$PARENT"; then
  cleanup_fail "failed to create destination directory $PARENT"
fi

if [ -e "$TARGET" ]; then
  HAD_EXISTING=1
fi

if [ -d "$TARGET" ]; then
  REAL_TARGET="$(cd "$TARGET" 2>/dev/null && pwd -P || true)"
  stop_target_binary "aitm-daemon"
  if [ "$RELAUNCH" = "0" ]; then
    stop_target_binary "aitm-desktop"
  fi
fi

rm -rf "$NEXT" "$BACKUP"
log "Copying staged bundle $STAGED to $NEXT"
if command -v ditto >/dev/null 2>&1; then
  ditto "$STAGED" "$NEXT" || cleanup_fail "ditto copy to $NEXT failed"
else
  cp -pR "$STAGED" "$NEXT" || cleanup_fail "cp copy to $NEXT failed"
fi
if command -v xattr >/dev/null 2>&1; then
  xattr -dr com.apple.quarantine "$NEXT" 2>/dev/null || true
fi

if [ -e "$TARGET" ]; then
  log "Backing up existing $TARGET to $BACKUP"
  mv "$TARGET" "$BACKUP" || cleanup_fail "failed to move existing $TARGET to backup"
fi

log "Installing $NEXT to $TARGET"
if ! mv "$NEXT" "$TARGET"; then
  if [ -e "$BACKUP" ]; then
    log "Swap failed; rolling back $BACKUP to $TARGET"
    if ! mv "$BACKUP" "$TARGET"; then
      log "ERROR: rollback move from $BACKUP to $TARGET failed"
    fi
  fi
  cleanup_fail "failed to move $NEXT into $TARGET"
fi

if command -v xattr >/dev/null 2>&1; then
  xattr -dr com.apple.quarantine "$TARGET" 2>/dev/null || true
fi
touch "$TARGET" 2>/dev/null || true

rm -rf "$BACKUP" "$STAGING_ROOT"
log "Successfully installed update to $TARGET"
if [ "$RELAUNCH" = "1" ]; then
  log "Launching $TARGET"
  open -n "$TARGET" || log "WARNING: open -n $TARGET returned non-zero"
fi
"#
}

pub fn windows_swap_script() -> &'static str {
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
$running = Get-Process -Name 'aitm-daemon', 'aitm-desktop' -ErrorAction SilentlyContinue | Where-Object {
  try {
    $p = $_.Path
    $p -and $p.StartsWith($targetFull, [System.StringComparison]::OrdinalIgnoreCase)
  } catch { $false }
}
foreach ($proc in $running) {
  try { Stop-Process -Id $proc.Id -ErrorAction SilentlyContinue } catch {}
}
foreach ($proc in $running) {
  if (-not (Wait-ProcessExit -ProcessId $proc.Id -TimeoutMs 5000)) {
    try { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue } catch {}
    $null = Wait-ProcessExit -ProcessId $proc.Id -TimeoutMs 5000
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
        Copy-Item -LiteralPath $item.FullName -Destination $TargetDir -Recurse -Force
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

pub fn update_log_path() -> Option<PathBuf> {
    crate::ipc::dir()
        .ok()
        .map(|dir| dir.join(UPDATE_LOG_FILENAME))
}

#[cfg(any(target_os = "macos", windows))]
fn open_update_log_stdio() -> (Stdio, Stdio) {
    let Ok(dir) = crate::ipc::dir() else {
        return (Stdio::null(), Stdio::null());
    };
    if fs::create_dir_all(&dir).is_err() {
        return (Stdio::null(), Stdio::null());
    }
    let log_path = dir.join(UPDATE_LOG_FILENAME);
    let Ok(stdout_file) = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
    else {
        return (Stdio::null(), Stdio::null());
    };
    match stdout_file.try_clone() {
        Ok(stderr_file) => (Stdio::from(stdout_file), Stdio::from(stderr_file)),
        Err(_) => (Stdio::from(stdout_file), Stdio::null()),
    }
}

pub fn spawn_detached_installer(staged: &StagedUpdate, relaunch: bool) -> Result<()> {
    let pid = std::process::id();
    let relaunch_arg = if relaunch { "1" } else { "0" };
    match &staged.target {
        InstallTarget::MacosAppBundle { app_path }
        | InstallTarget::MacosApplicationsInstall { app_path } => {
            #[cfg(target_os = "macos")]
            {
                use std::os::unix::{fs::PermissionsExt, process::CommandExt};
                let script_path = staged.staging_root.join("apply-update.sh");
                fs::write(&script_path, macos_swap_script())?;
                fs::set_permissions(&script_path, fs::Permissions::from_mode(0o700))?;
                let (stdout_stdio, stderr_stdio) = open_update_log_stdio();
                let mut command = Command::new("/bin/sh");
                command
                    .arg(&script_path)
                    .arg(pid.to_string())
                    .arg(app_path)
                    .arg(&staged.payload_path)
                    .arg(&staged.staging_root)
                    .arg(relaunch_arg)
                    .current_dir(std::env::temp_dir())
                    .stdin(Stdio::null())
                    .stdout(stdout_stdio)
                    .stderr(stderr_stdio);
                command.process_group(0);
                command.spawn().map_err(|e| {
                    anyhow::Error::new(e).context(UpdateDetailError::new(
                        UpdateFailureCode::HelperLaunchFailed,
                    ))
                })?;
                Ok(())
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (pid, app_path, relaunch_arg);
                Err(UpdateDetailError::new(UpdateFailureCode::MacosOnlyUpdate).into())
            }
        }
        InstallTarget::WindowsPortableDir { install_dir } => {
            #[cfg(windows)]
            {
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
                use std::os::windows::process::CommandExt;
                let script_path = staged.staging_root.join("apply-update.ps1");
                fs::write(&script_path, windows_swap_script())?;
                let (stdout_stdio, stderr_stdio) = open_update_log_stdio();
                let mut command = Command::new("powershell.exe");
                command
                    .args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-InputFormat",
                        "None",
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
                    .arg(relaunch_arg)
                    .current_dir(std::env::temp_dir())
                    .stdin(Stdio::null())
                    .stdout(stdout_stdio)
                    .stderr(stderr_stdio)
                    .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
                command.spawn().map_err(|e| {
                    anyhow::Error::new(e).context(UpdateDetailError::new(
                        UpdateFailureCode::HelperLaunchFailed,
                    ))
                })?;
                Ok(())
            }
            #[cfg(not(windows))]
            {
                let _ = (pid, install_dir, relaunch_arg);
                Err(UpdateDetailError::new(UpdateFailureCode::WindowsOnlyUpdate).into())
            }
        }
        InstallTarget::Unsupported(reason) => {
            Err(UpdateDetailError::new(UpdateFailureCode::UnsupportedReason(*reason)).into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::HashMap,
        ffi::OsStr,
        io::{self, BufRead, BufReader},
        net::TcpListener,
        sync::{
            Mutex,
            atomic::{AtomicBool, Ordering},
        },
        thread,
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

        fn redirect(location: String) -> Self {
            Self {
                status: 302,
                headers: vec![("Location".into(), location)],
                body: Vec::new(),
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

    type RecordedRequest = (String, HashMap<String, String>);

    struct MockServer {
        base_url: String,
        stop: Arc<AtomicBool>,
        requests: Arc<Mutex<Vec<RecordedRequest>>>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl MockServer {
        fn start(routes: impl FnOnce(&str) -> HashMap<String, MockResponse>) -> Self {
            Self::start_with_disconnect(None, routes)
        }

        fn start_with_disconnect(
            disconnect_path: Option<&'static str>,
            routes: impl FnOnce(&str) -> HashMap<String, MockResponse>,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base_url = format!("http://{}", listener.local_addr().unwrap());
            let routes = routes(&base_url);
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
                            if disconnect_path == Some(path.as_str()) {
                                continue;
                            }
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
                base_url,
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
        // macOS valid bundle (both aitm-desktop and aitm CLI inside AITM.app)
        for app_exe in [
            Path::new("/Applications/AITM.app/Contents/MacOS/aitm-desktop"),
            Path::new("/Applications/AITM.app/Contents/MacOS/aitm"),
        ] {
            assert_eq!(
                detect_install_target_from(app_exe, Platform::MacosArm64, |_| true, |_| true),
                InstallTarget::MacosAppBundle {
                    app_path: PathBuf::from("/Applications/AITM.app")
                }
            );
        }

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
        assert_eq!(
            detect_install_target_from(
                Path::new("/repo/target/debug/aitm"),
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
        assert_eq!(
            detect_install_target_from(
                Path::new("/usr/local/bin/aitm"),
                Platform::MacosArm64,
                |_| true,
                |_| false,
            ),
            InstallTarget::Unsupported(UnsupportedReason::NotAppBundle)
        );

        // Windows portable dir (desktop and CLI) vs dev build vs read-only vs standalone binary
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
                Path::new("/Users/me/AITM/aitm.exe"),
                Platform::WindowsX64,
                |_| true,
                |p| p.ends_with("aitm-desktop.exe"),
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
        // Standalone aitm.exe with only itself in the directory must NOT pass sibling detection.
        assert_eq!(
            detect_install_target_from(
                Path::new("/Users/me/Desktop/aitm.exe"),
                Platform::WindowsX64,
                |_| true,
                |p| p.ends_with("aitm.exe"),
            ),
            InstallTarget::Unsupported(UnsupportedReason::NotPortableInstall)
        );
    }

    #[test]
    fn macos_install_target_falls_back_to_writable_applications_dir_without_touching_host() {
        let system_apps = PathBuf::from("/Applications");
        let user_apps = PathBuf::from("/Users/alice/Applications");
        let candidates = vec![system_apps.clone(), user_apps.clone()];

        let ws = TempDir::new("cargo-ws-fallback");
        fs::write(ws.path().join("Cargo.toml"), "[workspace]\n").unwrap();
        let target_app_exe = ws
            .path()
            .join("target/AITM.app/Contents/MacOS/aitm-desktop");

        // All macOS fallback triggers resolve to /Applications/AITM.app when /Applications is writable.
        for (label, exe_path, is_writable_dir, file_exists) in [
            (
                "app_translocated",
                Path::new(
                    "/private/var/folders/aa/bb/T/AppTranslocation/1234/d/AITM.app/Contents/MacOS/aitm-desktop",
                ),
                true,
                true,
            ),
            (
                "read_only_volume",
                Path::new("/Volumes/AITM/AITM.app/Contents/MacOS/aitm-desktop"),
                false,
                true,
            ),
            (
                "cargo_target_debug",
                Path::new("/repo/target/debug/aitm-desktop"),
                true,
                true,
            ),
            ("cargo_target_app", target_app_exe.as_path(), true, true),
            (
                "not_app_bundle",
                Path::new("/usr/local/bin/aitm"),
                true,
                false,
            ),
        ] {
            let target = detect_install_target_with(
                exe_path,
                Platform::MacosArm64,
                &candidates,
                |_| is_writable_dir,
                |dir| dir == system_apps.as_path(),
                |_| file_exists,
            );
            assert_eq!(
                target,
                InstallTarget::MacosApplicationsInstall {
                    app_path: PathBuf::from("/Applications/AITM.app"),
                },
                "expected /Applications fallback for {label}"
            );
            assert!(target.is_applications_install());
            assert!(!target.supports_in_place());
            assert!(target.supports_self_update());
            assert_eq!(
                target.install_path(),
                Some(Path::new("/Applications/AITM.app"))
            );
        }

        // When /Applications is read-only, fall back to ~/Applications/AITM.app.
        let user_target = detect_install_target_with(
            Path::new("/Applications/AITM.app/Contents/MacOS/aitm-desktop"),
            Platform::MacosArm64,
            &candidates,
            |_| false,
            |dir| dir == user_apps.as_path(),
            |_| true,
        );
        assert_eq!(
            user_target,
            InstallTarget::MacosApplicationsInstall {
                app_path: PathBuf::from("/Users/alice/Applications/AITM.app"),
            }
        );

        // When no Applications candidate is writable, preserve the original UnsupportedReason.
        assert_eq!(
            detect_install_target_with(
                Path::new(
                    "/private/var/folders/aa/bb/T/AppTranslocation/1234/d/AITM.app/Contents/MacOS/aitm-desktop"
                ),
                Platform::MacosArm64,
                &candidates,
                |_| true,
                |_| false,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::AppTranslocated)
        );
        assert_eq!(
            detect_install_target_with(
                Path::new("/Volumes/AITM/AITM.app/Contents/MacOS/aitm-desktop"),
                Platform::MacosArm64,
                &candidates,
                |_| false,
                |_| false,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::ReadOnlyLocation)
        );
        assert_eq!(
            detect_install_target_with(
                &target_app_exe,
                Platform::MacosArm64,
                &candidates,
                |_| true,
                |_| false,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild)
        );

        // Windows keeps its Cargo dev and portable guards even when candidates are passed.
        assert_eq!(
            detect_install_target_with(
                Path::new(r"C:\repo\target\debug\aitm-desktop.exe"),
                Platform::WindowsX64,
                &candidates,
                |_| true,
                |_| true,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild)
        );
        assert_eq!(
            detect_install_target_with(
                Path::new("/Program Files/AITM/aitm-desktop.exe"),
                Platform::WindowsX64,
                &candidates,
                |_| false,
                |_| true,
                |_| true,
            ),
            InstallTarget::Unsupported(UnsupportedReason::ReadOnlyLocation)
        );

        // Candidate list resolution and filesystem probe work cleanly in temp dirs.
        assert_eq!(
            macos_applications_candidates_from(None, Some(OsStr::new("/Users/alice"))),
            vec![
                PathBuf::from("/Applications"),
                PathBuf::from("/Users/alice").join("Applications"),
            ]
        );
        assert!(
            macos_applications_candidates_from(
                Some(OsStr::new("")),
                Some(OsStr::new("/Users/alice"))
            )
            .is_empty()
        );
        assert_eq!(
            macos_applications_candidates_from(
                Some(OsStr::new("/tmp/custom-apps")),
                Some(OsStr::new("/Users/alice"))
            ),
            vec![PathBuf::from("/tmp/custom-apps")]
        );

        let probe_tmp = TempDir::new("apps-probe");
        let existing_apps = probe_tmp.path().join("Applications");
        fs::create_dir_all(&existing_apps).unwrap();
        assert!(probe_applications_dir_writable(&existing_apps));
        let creatable_apps = probe_tmp.path().join("FreshApplications");
        assert!(probe_applications_dir_writable(&creatable_apps));
        let file_blocking = probe_tmp.path().join("NotADir");
        fs::write(&file_blocking, b"file").unwrap();
        assert!(!probe_applications_dir_writable(&file_blocking));
        assert!(!probe_applications_dir_writable(
            &probe_tmp.path().join("missing-parent/Applications")
        ));

        // AvailableUpdate::can_self_update honors MacosApplicationsInstall when an asset is present.
        let sample_asset = ReleaseAsset {
            name: "AITM-macos-arm64.zip".into(),
            download_url: "https://github.com/bengHak/ai-taskmanager/releases/download/v0.2.0/AITM-macos-arm64.zip".into(),
            sha256: Some("a".repeat(64)),
            size: Some(1234),
        };
        let with_asset = AvailableUpdate {
            current_version: "0.1.2".into(),
            latest_version: "0.1.3".into(),
            tag_name: "v0.1.3".into(),
            release_name: None,
            published_at: None,
            notes: String::new(),
            notes_truncated: false,
            html_url: RELEASES_FALLBACK_URL.into(),
            asset: Some(sample_asset),
            install_target: InstallTarget::MacosApplicationsInstall {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        };
        assert!(with_asset.can_self_update());
        let mut without_asset = with_asset;
        without_asset.asset = None;
        assert!(!without_asset.can_self_update());
    }

    #[test]
    fn startup_auto_check_is_disabled_under_aitm_home_unless_api_override_or_disable_flag() {
        assert!(should_auto_check_on_startup_with(false, None, false, true));
        assert!(should_auto_check_on_startup_with(
            false,
            Some(OsStr::new("0")),
            false,
            true
        ));
        assert!(!should_auto_check_on_startup_with(true, None, false, true));
        // Explicit AITM_UPDATE_API_URL allows offline mock server testing even under AITM_HOME.
        assert!(should_auto_check_on_startup_with(true, None, true, true));
        assert!(!should_auto_check_on_startup_with(
            true,
            Some(OsStr::new("1")),
            true,
            true
        ));
        assert!(!should_auto_check_on_startup_with(
            false,
            Some(OsStr::new("1")),
            false,
            true
        ));
        assert!(!should_auto_check_on_startup_with(
            false,
            Some(OsStr::new("true")),
            false,
            true
        ));
        assert!(!should_auto_check_on_startup_with(
            false, None, false, false
        ));
        assert!(!should_auto_check_on_startup_with(true, None, true, false));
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
    fn package_request_disconnect_is_typed_and_retries_without_checking_metadata() {
        let package_path = "/AITM-macos-arm64.zip";
        let release_path = "/releases/latest";
        let server = MockServer::start_with_disconnect(Some(package_path), |origin| {
            HashMap::from([(
                release_path.into(),
                MockResponse::ok_json(serde_json::json!({
                    "tag_name": "v0.2.0",
                    "assets": [{
                        "name": "AITM-macos-arm64.zip",
                        "browser_download_url": format!("{origin}{package_path}")
                    }]
                })),
            )])
        });
        let api_url = server.url(release_path);
        let policy = UrlPolicy::from_api_url(&api_url, true).unwrap();
        let staging = TempDir::new("stage-request-disconnect");
        let install_target = InstallTarget::MacosAppBundle {
            app_path: staging.path().join("AITM.app"),
        };
        let CheckOutcome::UpdateAvailable(update) = check_latest_release_with(
            &api_url,
            &policy,
            "0.1.1",
            Platform::MacosArm64,
            install_target.clone(),
        )
        .unwrap() else {
            panic!("expected UpdateAvailable");
        };
        for _ in 0..2 {
            let error = download_and_stage_update(&update, &policy, staging.path(), |_| {
                panic!("disconnect before a response must stop before download progress")
            })
            .unwrap_err();
            assert!(error.is::<PackageDownloadRequestError>());
            let Some(ureq::Error::Io(source)) = error.downcast_ref::<ureq::Error>() else {
                panic!("expected I/O cause: {error:#}");
            };
            assert_eq!(source.kind(), io::ErrorKind::UnexpectedEof);
            assert_eq!(
                format!("{error:#}"),
                "네트워크 요청에 실패했습니다: io: Peer disconnected"
            );
            assert!(fs::read_dir(staging.path()).unwrap().next().is_none());
        }
        let paths: Vec<_> = server
            .recorded_requests()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, [release_path, package_path, package_path]);

        // The same disconnect during the release check has its own type and the same cause.
        let error = check_latest_release_with(
            &server.url(package_path),
            &policy,
            "0.1.1",
            Platform::MacosArm64,
            install_target,
        )
        .unwrap_err();
        assert!(error.is::<ReleaseCheckRequestError>());
        assert!(!error.is::<ReleaseCheckHttpError>());
        assert!(!error.is::<PackageDownloadRequestError>());
        let Some(ureq::Error::Io(source)) = error.downcast_ref::<ureq::Error>() else {
            panic!("expected I/O cause: {error:#}");
        };
        assert_eq!(source.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(
            format!("{error:#}"),
            "네트워크 요청에 실패했습니다: io: Peer disconnected"
        );
    }

    #[test]
    fn release_check_body_read_errors_are_distinct_from_json_errors() {
        let latest = MockResponse::ok_json(serde_json::json!({"tag_name": "v0.1.1"}));
        let mut oversized = latest.clone();
        oversized
            .body
            .resize(MAX_API_RESPONSE_BYTES as usize + 1, b' ');
        let malformed = MockResponse {
            body: b"{\"tag_name\":\"".to_vec(),
            ..MockResponse::status(200)
        };
        let short = MockResponse {
            declared_length: Some(512),
            ..malformed.clone()
        };
        let server = MockServer::start(|_| {
            HashMap::from([
                ("/short".into(), short),
                ("/malformed".into(), malformed),
                ("/oversized".into(), oversized),
                ("/latest".into(), latest),
            ])
        });
        let policy = UrlPolicy::from_api_url(&server.url("/latest"), true).unwrap();
        let check = |path| {
            check_latest_release_with(
                &server.url(path),
                &policy,
                "0.1.1",
                Platform::MacosArm64,
                InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild),
            )
        };

        let error = check("/short").unwrap_err();
        assert!(error.is::<ReleaseCheckReadError>());
        assert!(!error.is::<ReleaseCheckParseError>());
        let Some(ureq::Error::Io(source)) = error.downcast_ref::<ureq::Error>() else {
            panic!("expected I/O cause: {error:#}");
        };
        assert_eq!(source.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(
            format!("{error:#}"),
            "릴리즈 응답을 읽지 못했습니다: io: Peer disconnected"
        );

        let error = check("/malformed").unwrap_err();
        assert!(error.is::<ReleaseCheckParseError>());
        assert!(!error.is::<ReleaseCheckReadError>());
        assert!(error.downcast_ref::<serde_json::Error>().unwrap().is_eof());
        assert_eq!(
            error.to_string(),
            "릴리즈 메타데이터 JSON을 해석하지 못했습니다."
        );

        let error = check("/oversized").unwrap_err();
        assert!(error.is::<ReleaseCheckReadError>());
        assert!(matches!(
            error.downcast_ref::<ureq::Error>(),
            Some(ureq::Error::BodyExceedsLimit(MAX_API_RESPONSE_BYTES))
        ));
        assert!(matches!(
            check("/latest").unwrap(),
            CheckOutcome::UpToDate { .. }
        ));
    }

    #[test]
    fn package_http_failure_after_successful_release_check_cleans_staging_on_retry() {
        let package_path = "/AITM-macos-arm64.zip";
        let release_path = "/releases/latest";
        let server = MockServer::start(|origin| {
            HashMap::from([
                (package_path.into(), MockResponse::status(503)),
                (
                    release_path.into(),
                    MockResponse::ok_json(serde_json::json!({
                        "tag_name": "v0.2.0",
                        "assets": [{
                            "name": "AITM-macos-arm64.zip",
                            "browser_download_url": format!("{origin}{package_path}"),
                            "digest": format!("sha256:{}", "a".repeat(64))
                        }]
                    })),
                ),
            ])
        });
        let api_url = server.url(release_path);
        let policy = UrlPolicy::from_api_url(&api_url, true).unwrap();
        let staging = TempDir::new("stage-http-failure");
        let CheckOutcome::UpdateAvailable(update) = check_latest_release_with(
            &api_url,
            &policy,
            "0.1.1",
            Platform::MacosArm64,
            InstallTarget::MacosAppBundle {
                app_path: staging.path().join("AITM.app"),
            },
        )
        .unwrap() else {
            panic!("expected UpdateAvailable");
        };
        for _ in 0..2 {
            let error = download_and_stage_update(&update, &policy, staging.path(), |_| {
                panic!("failed HTTP response must stop before download progress")
            })
            .unwrap_err();
            assert_eq!(error.downcast_ref(), Some(&PackageDownloadHttpError(503)));
            assert_eq!(
                error.to_string(),
                "업데이트 패키지 다운로드에 실패했습니다 (HTTP 503)."
            );
            assert!(fs::read_dir(staging.path()).unwrap().next().is_none());
        }
        let paths: Vec<_> = server
            .recorded_requests()
            .into_iter()
            .map(|(path, _)| path)
            .collect();
        assert_eq!(paths, [release_path, package_path, package_path]);
    }

    #[test]
    fn interrupted_package_body_preserves_read_error_and_cleans_staging() {
        let package_path = "/package.zip";
        let release_path = "/releases/latest";
        let zip = build_macos_bundle_zip("AITM/", b"v0.2.0-desktop-binary");
        let mut response = MockResponse::ok_bytes(zip[..zip.len() / 2].to_vec());
        response.declared_length = Some(zip.len());
        let server = MockServer::start(|origin| {
            HashMap::from([
                (package_path.into(), response),
                (
                    release_path.into(),
                    MockResponse::ok_json(serde_json::json!({
                        "tag_name": "v0.2.0",
                        "assets": [{
                            "name": "AITM-macos-arm64.zip",
                            "browser_download_url": format!("{origin}{package_path}"),
                            "digest": format!("sha256:{}", sha256_bytes(&zip))
                        }]
                    })),
                ),
            ])
        });
        let api_url = server.url(release_path);
        let policy = UrlPolicy::from_api_url(&api_url, true).unwrap();
        let staging = TempDir::new("stage-interrupted");
        let CheckOutcome::UpdateAvailable(update) = check_latest_release_with(
            &api_url,
            &policy,
            "0.1.1",
            Platform::MacosArm64,
            InstallTarget::MacosAppBundle {
                app_path: staging.path().join("AITM.app"),
            },
        )
        .unwrap() else {
            panic!("expected UpdateAvailable");
        };
        let mut stages = Vec::new();
        let error = download_and_stage_update(&update, &policy, staging.path(), |stage| {
            stages.push(stage);
        })
        .unwrap_err();
        assert_eq!(error.downcast_ref(), Some(&PackageDownloadReadError));
        let source = error.downcast_ref::<io::Error>().unwrap();
        assert_eq!(source.kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(
            format!("{error:#}"),
            format!("다운로드 스트림을 읽지 못했습니다: {source}")
        );
        assert_eq!(
            stages,
            [StageProgress::Downloading {
                downloaded: 0,
                total: Some(zip.len() as u64),
            }]
        );
        assert!(fs::read_dir(staging.path()).unwrap().next().is_none());
    }

    #[test]
    fn mock_http_end_to_end_check_redirect_verify_and_stage() {
        let mac_zip = build_macos_bundle_zip("AITM/", b"v0.2.0-desktop-binary");
        let mac_digest = sha256_bytes(&mac_zip);
        let win_zip = build_windows_release_zip("", b"v0.2.0-win-desktop");
        let win_digest = sha256_bytes(&win_zip);
        let zipslip_zip = build_zip_bytes(&[("../escape.txt", b"evil", None)]);
        let zipslip_digest = sha256_bytes(&zipslip_zip);

        let dl_routes = HashMap::from([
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
        ]);
        let dl_server = MockServer::start(|_| dl_routes);

        let api_routes = HashMap::from([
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
                    "html_url": "https://github.com/bengHak/ai-taskmanager/releases/tag/v0.1.1",
                    "body": "- 현재 버전 노트",
                    "assets": []
                })),
            ),
            ("/404".into(), MockResponse::status(404)),
            ("/403".into(), MockResponse::status(403)),
            ("/429".into(), MockResponse::status(429)),
            ("/503".into(), MockResponse::status(503)),
        ]);
        let api_server = MockServer::start(|_| api_routes);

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

        // Same version and prerelease both report UpToDate.
        let same_outcome = check_latest_release_with(
            &api_server.url("/releases/same"),
            &api_policy,
            "0.1.1",
            Platform::MacosArm64,
            InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild),
        )
        .unwrap();
        match same_outcome {
            CheckOutcome::UpToDate {
                current_version,
                latest_version,
                latest_tag,
                html_url,
                notes,
                ..
            } => {
                assert_eq!(current_version, "0.1.1");
                assert_eq!(latest_version, "0.1.1");
                assert_eq!(latest_tag, "v0.1.1");
                assert_eq!(
                    html_url,
                    "https://github.com/bengHak/ai-taskmanager/releases/tag/v0.1.1"
                );
                assert!(notes.contains("현재 버전 노트"));
            }
            _ => panic!("expected UpToDate"),
        }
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
        // The desktop gets a status code while library and CLI diagnostics stay stable.
        let rate_limit = "GitHub API 요청 한도에 도달했습니다. 잠시 후 다시 시도하거나 릴리즈 페이지를 열어 주세요.";
        for (status, diagnostic) in [
            (403, rate_limit),
            (404, "공개된 GitHub 릴리즈를 아직 찾을 수 없습니다."),
            (429, rate_limit),
            (503, "GitHub 릴리즈 조회에 실패했습니다 (HTTP 503)."),
        ] {
            let error = check_latest_release_with(
                &api_server.url(&format!("/{status}")),
                &api_policy,
                "0.1.1",
                Platform::MacosArm64,
                InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild),
            )
            .unwrap_err();
            assert_eq!(error.downcast_ref(), Some(&ReleaseCheckHttpError(status)));
            assert!(!error.is::<ReleaseCheckRequestError>());
            assert_eq!(error.to_string(), diagnostic);
        }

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
        let error =
            download_and_stage_update(&evil_update, &dl_policy, bad_redirect_base.path(), |_| {})
                .unwrap_err();
        assert!(!error.is::<PackageDownloadRequestError>());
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
        assert!(err.is::<ChecksumMismatch>());
        assert_eq!(
            err.to_string(),
            "다운로드 파일의 SHA-256 무결성 검증에 실패했습니다. 설치를 중단했습니다."
        );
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
        let log_path = temp.path().join(UPDATE_LOG_FILENAME);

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

        let log_file = File::create(&log_path).unwrap();
        let log_err = log_file.try_clone().unwrap();
        let status = Command::new("/bin/sh")
            .arg(&script_path)
            .arg(dummy_pid.to_string())
            .arg(&target_app)
            .arg(&staged_app)
            .arg(&staging_root)
            .arg("0") // RELAUNCH=0 in tests
            .stdout(Stdio::from(log_file))
            .stderr(Stdio::from(log_err))
            .status()
            .unwrap();
        let _ = reaper.join();
        assert!(status.success());

        assert_eq!(
            fs::read(target_app.join("Contents/MacOS/aitm-desktop")).unwrap(),
            b"new-v0.2.0"
        );
        assert!(!staging_root.exists());
        let log_text = fs::read_to_string(&log_path).unwrap();
        assert!(
            log_text.contains("Successfully installed update"),
            "{log_text}"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_swap_script_handles_fresh_install_scoped_process_stop_and_rollback() {
        use std::os::unix::fs::PermissionsExt;

        fn copy_signed_sleep(dest: &Path) {
            fs::copy("/bin/sleep", dest).unwrap();
            fs::set_permissions(dest, fs::Permissions::from_mode(0o755)).unwrap();
            let sign = Command::new("codesign")
                .args(["--force", "-s", "-"])
                .arg(dest)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(sign.success(), "codesign failed for {}", dest.display());
        }

        // 1. Fresh install when $TARGET and its parent Applications directory do not yet exist.
        {
            let temp = TempDir::new("macos-fresh-install");
            let fresh_apps_dir = temp.path().join("FreshApplications");
            let target_app = fresh_apps_dir.join("AITM.app");
            let staging_root = temp.path().join("staging");
            let staged_app = staging_root.join("extracted/AITM/AITM.app");
            let open_record = temp.path().join("open-calls.txt");
            let log_path = temp.path().join(UPDATE_LOG_FILENAME);

            fs::create_dir_all(staged_app.join("Contents/MacOS")).unwrap();
            fs::write(
                staged_app.join("Contents/MacOS/aitm-desktop"),
                b"fresh-v0.1.3",
            )
            .unwrap();
            fs::write(staged_app.join("Contents/Info.plist"), MACOS_BUNDLE_ID).unwrap();

            let fake_bin = temp.path().join("bin");
            fs::create_dir_all(&fake_bin).unwrap();
            let fake_open = fake_bin.join("open");
            fs::write(
                &fake_open,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\n",
                    open_record.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&fake_open, fs::Permissions::from_mode(0o755)).unwrap();

            let script_path = staging_root.join("apply-update.sh");
            fs::write(&script_path, macos_swap_script()).unwrap();

            let mut dummy = Command::new("/bin/sh")
                .args(["-c", "sleep 0.05"])
                .spawn()
                .unwrap();
            let dummy_pid = dummy.id();
            let reaper = thread::spawn(move || {
                let _ = dummy.wait();
            });

            let orig_path = std::env::var("PATH").unwrap_or_default();
            let log_file = File::create(&log_path).unwrap();
            let log_err = log_file.try_clone().unwrap();
            let status = Command::new("/bin/sh")
                .arg(&script_path)
                .arg(dummy_pid.to_string())
                .arg(&target_app)
                .arg(&staged_app)
                .arg(&staging_root)
                .arg("1") // RELAUNCH=1 verified via fake `open`
                .env("PATH", format!("{}:{orig_path}", fake_bin.display()))
                .stdout(Stdio::from(log_file))
                .stderr(Stdio::from(log_err))
                .status()
                .unwrap();
            let _ = reaper.join();

            let log_text = fs::read_to_string(&log_path).unwrap();
            assert!(status.success(), "fresh install failed; log:\n{log_text}");
            assert_eq!(
                fs::read(target_app.join("Contents/MacOS/aitm-desktop")).unwrap(),
                b"fresh-v0.1.3"
            );
            assert!(!staging_root.exists());
            let open_calls = fs::read_to_string(&open_record).unwrap();
            assert!(
                open_calls.contains(&format!("-n {}", target_app.display())),
                "expected open -n call, got: {open_calls}"
            );
            assert!(
                log_text.contains("Successfully installed update"),
                "{log_text}"
            );
        }

        // 2. Scoped process shutdown: stops aitm-daemon & aitm-desktop inside $TARGET on RELAUNCH=0,
        //    without killing an unrelated aitm-daemon outside $TARGET.
        {
            let temp = TempDir::new("macos-stop-scoped");
            let target_app = temp.path().join("Applications/AITM.app");
            let other_app = temp.path().join("Other/AITM.app");
            let staging_root = temp.path().join("staging");
            let staged_app = staging_root.join("extracted/AITM/AITM.app");
            let log_path = temp.path().join(UPDATE_LOG_FILENAME);

            fs::create_dir_all(target_app.join("Contents/MacOS")).unwrap();
            fs::create_dir_all(other_app.join("Contents/MacOS")).unwrap();
            fs::create_dir_all(staged_app.join("Contents/MacOS")).unwrap();

            let target_daemon_bin = target_app.join("Contents/MacOS/aitm-daemon");
            let target_desktop_bin = target_app.join("Contents/MacOS/aitm-desktop");
            let other_daemon_bin = other_app.join("Contents/MacOS/aitm-daemon");
            copy_signed_sleep(&target_daemon_bin);
            copy_signed_sleep(&target_desktop_bin);
            copy_signed_sleep(&other_daemon_bin);

            fs::write(
                staged_app.join("Contents/MacOS/aitm-desktop"),
                b"replaced-v0.1.3",
            )
            .unwrap();
            fs::write(staged_app.join("Contents/Info.plist"), MACOS_BUNDLE_ID).unwrap();

            let mut target_daemon = Command::new(&target_daemon_bin).arg("120").spawn().unwrap();
            let mut target_desktop = Command::new(&target_desktop_bin)
                .arg("120")
                .spawn()
                .unwrap();
            let mut other_daemon = Command::new(&other_daemon_bin).arg("120").spawn().unwrap();
            thread::sleep(Duration::from_millis(120));

            let script_path = staging_root.join("apply-update.sh");
            fs::write(&script_path, macos_swap_script()).unwrap();

            let mut dummy = Command::new("/bin/sh")
                .args(["-c", "sleep 0.05"])
                .spawn()
                .unwrap();
            let dummy_pid = dummy.id();
            let reaper = thread::spawn(move || {
                let _ = dummy.wait();
            });

            let log_file = File::create(&log_path).unwrap();
            let log_err = log_file.try_clone().unwrap();
            let status = Command::new("/bin/sh")
                .arg(&script_path)
                .arg(dummy_pid.to_string())
                .arg(&target_app)
                .arg(&staged_app)
                .arg(&staging_root)
                .arg("0")
                .stdout(Stdio::from(log_file))
                .stderr(Stdio::from(log_err))
                .status()
                .unwrap();
            let _ = reaper.join();

            let td_status = target_daemon.try_wait().unwrap();
            let tdesk_status = target_desktop.try_wait().unwrap();
            let other_status = other_daemon.try_wait().unwrap();

            // Always clean up all child processes before assertions.
            let _ = target_daemon.kill();
            let _ = target_daemon.wait();
            let _ = target_desktop.kill();
            let _ = target_desktop.wait();
            let _ = other_daemon.kill();
            let _ = other_daemon.wait();

            let log_text = fs::read_to_string(&log_path).unwrap();
            assert!(
                status.success(),
                "scoped stop swap failed; log:\n{log_text}"
            );
            assert!(
                td_status.is_some(),
                "expected target aitm-daemon to be stopped; log:\n{log_text}"
            );
            assert!(
                tdesk_status.is_some(),
                "expected target aitm-desktop to be stopped; log:\n{log_text}"
            );
            assert!(
                other_status.is_none(),
                "unrelated aitm-daemon must not be stopped; log:\n{log_text}"
            );
            assert_eq!(
                fs::read(target_app.join("Contents/MacOS/aitm-desktop")).unwrap(),
                b"replaced-v0.1.3"
            );
        }

        // 3. Rollback and relaunch restored $TARGET when final swap mv fails.
        {
            let temp = TempDir::new("macos-rollback");
            let target_app = temp.path().join("Applications/AITM.app");
            let staging_root = temp.path().join("staging");
            let staged_app = staging_root.join("extracted/AITM/AITM.app");
            let open_record = temp.path().join("open-calls.txt");
            let log_path = temp.path().join(UPDATE_LOG_FILENAME);

            fs::create_dir_all(target_app.join("Contents/MacOS")).unwrap();
            fs::write(
                target_app.join("Contents/MacOS/aitm-desktop"),
                b"existing-v0.1.2",
            )
            .unwrap();
            fs::create_dir_all(staged_app.join("Contents/MacOS")).unwrap();
            fs::write(
                staged_app.join("Contents/MacOS/aitm-desktop"),
                b"broken-v0.1.3",
            )
            .unwrap();

            let fake_bin = temp.path().join("bin");
            fs::create_dir_all(&fake_bin).unwrap();
            let fake_mv = fake_bin.join("mv");
            fs::write(
                &fake_mv,
                "#!/bin/sh\ncase \"$1\" in\n  *.update-new.*) echo \"simulated mv failure\" >&2; exit 1 ;;\nesac\nexec /bin/mv \"$@\"\n",
            )
            .unwrap();
            fs::set_permissions(&fake_mv, fs::Permissions::from_mode(0o755)).unwrap();

            let fake_open = fake_bin.join("open");
            fs::write(
                &fake_open,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"{}\"\n",
                    open_record.display()
                ),
            )
            .unwrap();
            fs::set_permissions(&fake_open, fs::Permissions::from_mode(0o755)).unwrap();

            let script_path = staging_root.join("apply-update.sh");
            fs::write(&script_path, macos_swap_script()).unwrap();

            let mut dummy = Command::new("/bin/sh")
                .args(["-c", "sleep 0.05"])
                .spawn()
                .unwrap();
            let dummy_pid = dummy.id();
            let reaper = thread::spawn(move || {
                let _ = dummy.wait();
            });

            let orig_path = std::env::var("PATH").unwrap_or_default();
            let log_file = File::create(&log_path).unwrap();
            let log_err = log_file.try_clone().unwrap();
            let status = Command::new("/bin/sh")
                .arg(&script_path)
                .arg(dummy_pid.to_string())
                .arg(&target_app)
                .arg(&staged_app)
                .arg(&staging_root)
                .arg("1")
                .env("PATH", format!("{}:{orig_path}", fake_bin.display()))
                .stdout(Stdio::from(log_file))
                .stderr(Stdio::from(log_err))
                .status()
                .unwrap();
            let _ = reaper.join();

            let log_text = fs::read_to_string(&log_path).unwrap();
            assert!(
                !status.success(),
                "expected simulated mv failure to exit non-zero"
            );
            assert_eq!(
                fs::read(target_app.join("Contents/MacOS/aitm-desktop")).unwrap(),
                b"existing-v0.1.2"
            );
            assert!(!staging_root.exists());
            let open_calls = fs::read_to_string(&open_record).unwrap();
            assert!(
                open_calls.contains(&format!("-n {}", target_app.display())),
                "expected restored app relaunch after rollback, got: {open_calls}"
            );
            assert!(log_text.contains("rolling back"), "{log_text}");
            assert!(log_text.contains("Relaunching restored"), "{log_text}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_swap_script_updates_existing_install_in_place() {
        let temp = TempDir::new("win-swap");
        let target_dir = temp.path().join("AITM Install");
        let staging_root = temp.path().join("staging");
        let staged_dir = staging_root.join("extracted");

        let installed_extension = target_dir.join("extension");
        fs::create_dir_all(installed_extension.join("dist")).unwrap();
        fs::write(
            installed_extension.join("manifest.json"),
            br#"{"version":"0.1.1"}"#,
        )
        .unwrap();
        fs::write(installed_extension.join("dist/worker.js"), b"// old worker").unwrap();
        fs::write(target_dir.join("aitm-desktop.exe"), b"old-v0.1.1").unwrap();
        fs::write(target_dir.join("aitm-daemon.exe"), b"old-daemon").unwrap();
        fs::write(target_dir.join("aitm.exe"), b"old-cli").unwrap();
        fs::write(target_dir.join("aitm-hooks.json"), b"{\"keep\":true}").unwrap();

        let staged_extension = staged_dir.join("extension");
        fs::create_dir_all(staged_extension.join("dist")).unwrap();
        fs::write(
            staged_extension.join("manifest.json"),
            br#"{"version":"0.2.0"}"#,
        )
        .unwrap();
        fs::write(staged_extension.join("dist/worker.js"), b"// new worker").unwrap();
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
        assert_eq!(fs::read(target_dir.join("aitm.exe")).unwrap(), b"new-cli");
        assert_eq!(
            fs::read(installed_extension.join("manifest.json")).unwrap(),
            br#"{"version":"0.2.0"}"#
        );
        assert_eq!(
            fs::read(installed_extension.join("dist/worker.js")).unwrap(),
            b"// new worker"
        );
        assert!(!installed_extension.join("extension").exists());
        assert_eq!(
            fs::read(target_dir.join("aitm-hooks.json")).unwrap(),
            b"{\"keep\":true}"
        );
        assert!(!staging_root.exists());
    }
}
