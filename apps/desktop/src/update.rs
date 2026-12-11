use crate::{
    settings,
    style::{Locale, locale, now, t},
};
pub(super) use aitm::update::{
    AvailableUpdate, CheckOutcome, DISABLE_UPDATE_CHECK_ENV, InstallTarget, Platform,
    RELEASES_FALLBACK_URL, StageProgress, StagedUpdate, UnsupportedReason,
    check_latest_release_for_version, configured_api_endpoint, download_and_stage_update,
    format_bytes, has_api_url_override, parse_version, should_auto_check_on_startup_with,
    spawn_detached_installer,
};
use aitm::update::{
    ChecksumMismatch, PackageDownloadHttpError, PackageDownloadReadError,
    PackageDownloadRequestError, ReleaseCheckHttpError, ReleaseCheckParseError,
    ReleaseCheckReadError, ReleaseCheckRequestError,
};
use anyhow::Result;
use gpui::{App, Entity};
use std::{fs, io, sync::mpsc, thread, time::Duration};

const DISABLE_AUTO_UPDATE_SETTING: &str = "disable-auto-update-check";
const DISMISSED_BANNER_SETTING: &str = "dismissed-update-banner";

pub(super) fn auto_update_check_enabled() -> bool {
    !aitm::ipc::dir().is_ok_and(|dir| dir.join(DISABLE_AUTO_UPDATE_SETTING).is_file())
}

pub(super) fn save_auto_update_check(on: bool) -> io::Result<()> {
    settings::save_toggle(DISABLE_AUTO_UPDATE_SETTING, !on)
}

pub(super) fn load_dismissed_banner_version_in(dir: &std::path::Path) -> Option<String> {
    let path = dir.join(DISMISSED_BANNER_SETTING);
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

pub(super) fn save_dismissed_banner_version_in(
    dir: &std::path::Path,
    version: Option<&str>,
) -> io::Result<()> {
    let path = dir.join(DISMISSED_BANNER_SETTING);
    match version.map(str::trim).filter(|v| !v.is_empty()) {
        Some(tag) => {
            fs::create_dir_all(dir)?;
            fs::write(path, format!("{tag}\n"))
        }
        None => match fs::remove_file(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        },
    }
}

pub(super) fn load_dismissed_banner_version() -> Option<String> {
    let dir = aitm::ipc::dir().ok()?;
    load_dismissed_banner_version_in(&dir)
}

pub(super) fn save_dismissed_banner_version(version: Option<&str>) -> io::Result<()> {
    let dir = aitm::ipc::dir().map_err(io::Error::other)?;
    save_dismissed_banner_version_in(&dir, version)
}

pub(super) fn should_auto_check_on_startup() -> bool {
    should_auto_check_on_startup_with(
        std::env::var_os("AITM_HOME").is_some(),
        std::env::var_os(DISABLE_UPDATE_CHECK_ENV).as_deref(),
        has_api_url_override(),
        auto_update_check_enabled(),
    )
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
        error: UpdateError,
        release_url: String,
        available: Option<AvailableUpdate>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum UpdateError {
    ChecksumMismatch(ChecksumMismatch),
    ReleaseCheckHttp(ReleaseCheckHttpError),
    ReleaseCheckRequest,
    ReleaseCheckRead,
    ReleaseCheckParse,
    PackageDownloadHttp(PackageDownloadHttpError),
    PackageDownloadRequest,
    PackageDownloadInterrupted,
    Other(String),
}

impl From<anyhow::Error> for UpdateError {
    fn from(error: anyhow::Error) -> Self {
        if let Some(&mismatch) = error.downcast_ref::<ChecksumMismatch>() {
            Self::ChecksumMismatch(mismatch)
        } else if let Some(&failure) = error.downcast_ref::<ReleaseCheckHttpError>() {
            Self::ReleaseCheckHttp(failure)
        } else if error.is::<ReleaseCheckRequestError>() {
            Self::ReleaseCheckRequest
        } else if error.is::<ReleaseCheckReadError>() {
            Self::ReleaseCheckRead
        } else if error.is::<ReleaseCheckParseError>() {
            Self::ReleaseCheckParse
        } else if let Some(&failure) = error.downcast_ref::<PackageDownloadHttpError>() {
            Self::PackageDownloadHttp(failure)
        } else if error.is::<PackageDownloadRequestError>() {
            Self::PackageDownloadRequest
        } else if error.is::<PackageDownloadReadError>() {
            Self::PackageDownloadInterrupted
        } else {
            Self::Other(format!("{error:#}"))
        }
    }
}

impl UpdateError {
    pub(super) fn message_for(&self, loc: Locale) -> String {
        match self {
            Self::ChecksumMismatch(_) if loc.is_en() => {
                "SHA-256 verification failed. Installation stopped.".into()
            }
            Self::ChecksumMismatch(mismatch) => mismatch.to_string(),
            Self::ReleaseCheckRequest => loc
                .pick(
                    "네트워크 오류로 업데이트를 확인하지 못했습니다. ‘업데이트 확인’을 눌러 다시 시도해 주세요.",
                    "Network error checking for updates. Select “Check for updates” to retry.",
                )
                .into(),
            Self::ReleaseCheckRead => loc
                .pick(
                    "업데이트 확인 응답을 끝까지 받지 못했습니다. ‘업데이트 확인’을 눌러 다시 시도해 주세요.",
                    "The update check received an incomplete response. Select “Check for updates” to retry.",
                )
                .into(),
            Self::ReleaseCheckParse => loc
                .pick(
                    "업데이트 확인 응답의 릴리즈 정보가 올바르지 않습니다. ‘업데이트 확인’을 눌러 다시 시도해 주세요.",
                    "The update check received invalid release information. Select “Check for updates” to retry.",
                )
                .into(),
            Self::PackageDownloadHttp(PackageDownloadHttpError(status)) => {
                let reason = loc.pick("패키지 다운로드 실패", "Package download failed");
                format!("{reason} (HTTP {status}).")
            }
            Self::PackageDownloadRequest => loc
                .pick(
                    "네트워크 오류로 패키지 다운로드를 시작하지 못했습니다.",
                    "Network error starting the package download.",
                )
                .into(),
            Self::PackageDownloadInterrupted => loc
                .pick(
                    "패키지 다운로드가 중단되었습니다.",
                    "Package download was interrupted.",
                )
                .into(),
            Self::ReleaseCheckHttp(ReleaseCheckHttpError(status)) => match (loc.is_en(), status) {
                (true, 404) => {
                    format!("No public GitHub release found (HTTP {status}). Try again later.")
                }
                (false, 404) => format!(
                    "공개된 GitHub 릴리즈를 아직 찾을 수 없습니다 (HTTP {status}). 잠시 후 다시 시도해 주세요."
                ),
                (true, 403 | 429) => format!(
                    "GitHub API rate limit reached (HTTP {status}). Try again later or open the release page."
                ),
                (false, 403 | 429) => format!(
                    "GitHub API 요청 한도에 도달했습니다 (HTTP {status}). 잠시 후 다시 시도하거나 릴리즈 페이지를 열어 주세요."
                ),
                (true, _) => format!(
                    "Could not check GitHub releases (HTTP {status}). Try again in a moment."
                ),
                (false, _) => format!(
                    "GitHub 릴리즈 조회에 실패했습니다 (HTTP {status}). 잠시 후 다시 시도해 주세요."
                ),
            },
            Self::Other(message) => message.clone(),
        }
    }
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum BannerPrimaryAction {
    Install,
    InstallToApplications,
    OpenRelease(String),
}

pub(super) fn display_install_path_with(
    path: &std::path::Path,
    home: Option<&std::path::Path>,
) -> String {
    if let Some(home) = home
        && !home.as_os_str().is_empty()
        && let Ok(rel) = path.strip_prefix(home)
    {
        return if rel.as_os_str().is_empty() {
            "~".to_owned()
        } else {
            format!("~/{}", rel.display())
        };
    }
    path.display().to_string()
}

pub(super) fn settings_install_cta_for(target: &InstallTarget, loc: Locale) -> &'static str {
    if target.is_applications_install() {
        loc.pick(
            "응용 프로그램에 설치 및 업데이트",
            "Install to Applications & update",
        )
    } else {
        loc.pick("지금 업데이트", "Update now")
    }
}

pub(super) fn settings_install_cta(target: &InstallTarget) -> &'static str {
    settings_install_cta_for(target, locale())
}

pub(super) fn banner_primary_cta_for(action: &BannerPrimaryAction, loc: Locale) -> &'static str {
    match action {
        BannerPrimaryAction::Install => loc.pick("지금 업데이트", "Update now"),
        BannerPrimaryAction::InstallToApplications => {
            loc.pick("설치 및 업데이트", "Install & update")
        }
        BannerPrimaryAction::OpenRelease(_) => loc.pick("릴리즈 페이지 열기", "Open release"),
    }
}

pub(super) fn banner_primary_cta(action: &BannerPrimaryAction) -> &'static str {
    banner_primary_cta_for(action, locale())
}

pub(super) fn settings_install_caption_for(
    update: &AvailableUpdate,
    loc: Locale,
    home: Option<&std::path::Path>,
) -> String {
    let has_sha = update
        .asset
        .as_ref()
        .and_then(|a| a.sha256.as_ref())
        .is_some();
    if let InstallTarget::MacosApplicationsInstall { app_path } = &update.install_target {
        let dest = display_install_path_with(app_path, home);
        return match (loc.is_en(), has_sha) {
            (true, true) => format!(
                "Downloads the GitHub package, verifies SHA-256 integrity, installs to {dest}, and launches the updated app."
            ),
            (true, false) => format!(
                "Downloads the GitHub package, verifies archive structure, installs to {dest}, and launches the updated app."
            ),
            (false, true) => format!(
                "GitHub 패키지를 받아 SHA-256 무결성을 검증한 뒤 {dest}에 설치하고 새 버전으로 실행합니다."
            ),
            (false, false) => format!(
                "GitHub 패키지를 받아 압축 구조를 검증한 뒤 {dest}에 설치하고 새 버전으로 실행합니다."
            ),
        };
    }
    match (loc.is_en(), has_sha) {
        (true, true) => {
            "Clicking Update now downloads the GitHub package, verifies SHA-256 integrity, and restarts the app."
                .into()
        }
        (true, false) => {
            "Clicking Update now downloads the GitHub package, verifies archive structure, and restarts the app."
                .into()
        }
        (false, true) => {
            "지금 업데이트를 누르면 GitHub 패키지를 받아 SHA-256 무결성을 검증한 뒤 앱을 다시 시작합니다."
                .into()
        }
        (false, false) => {
            "지금 업데이트를 누르면 GitHub 패키지를 받아 압축 구조를 검증한 뒤 앱을 다시 시작합니다."
                .into()
        }
    }
}

pub(super) fn settings_install_caption(update: &AvailableUpdate) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    settings_install_caption_for(update, locale(), home.as_deref())
}

pub(super) fn settings_installing_label_for(
    target: &InstallTarget,
    loc: Locale,
    home: Option<&std::path::Path>,
) -> String {
    if let InstallTarget::MacosApplicationsInstall { app_path } = target {
        let dest = display_install_path_with(app_path, home);
        return if loc.is_en() {
            format!("Installing update to {dest} and launching AITM…")
        } else {
            format!("{dest}에 업데이트를 설치하고 AITM을 실행하는 중입니다…")
        };
    }
    loc.pick(
        "업데이트를 적용하고 AITM을 다시 시작하는 중입니다…",
        "Applying update and restarting AITM…",
    )
    .into()
}

pub(super) fn settings_installing_label(target: &InstallTarget) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    settings_installing_label_for(target, locale(), home.as_deref())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BannerTone {
    Accent,
    Progress,
    Success,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct HomeBannerModel {
    pub tag_name: String,
    pub icon: &'static str,
    pub tone: BannerTone,
    pub headline: String,
    pub detail: Option<String>,
    pub progress_pct: Option<u8>,
    pub primary_action: Option<BannerPrimaryAction>,
    pub can_dismiss: bool,
}

pub(super) fn is_version_dismissed(tag_name: &str, dismissed_version: Option<&str>) -> bool {
    let Some(dismissed) = dismissed_version.map(str::trim).filter(|v| !v.is_empty()) else {
        return false;
    };
    let tag = tag_name.trim();
    if dismissed == tag {
        return true;
    }
    match (parse_version(dismissed), parse_version(tag)) {
        (Some(d), Some(t)) => d == t,
        _ => false,
    }
}

pub(super) fn home_banner_model(
    status: &Status,
    dismissed_version: Option<&str>,
) -> Option<HomeBannerModel> {
    home_banner_model_for(status, dismissed_version, locale())
}

pub(super) fn home_banner_model_for(
    status: &Status,
    dismissed_version: Option<&str>,
    loc: Locale,
) -> Option<HomeBannerModel> {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    home_banner_model_for_with_home(status, dismissed_version, loc, home.as_deref())
}

pub(super) fn home_banner_model_for_with_home(
    status: &Status,
    dismissed_version: Option<&str>,
    loc: Locale,
    home: Option<&std::path::Path>,
) -> Option<HomeBannerModel> {
    let en = loc.is_en();
    match status {
        Status::Available(u) => {
            if is_version_dismissed(&u.tag_name, dismissed_version) {
                return None;
            }
            let (detail, primary_action) = if u.can_self_update() {
                match &u.install_target {
                    InstallTarget::MacosApplicationsInstall { app_path } => {
                        let dest = display_install_path_with(app_path, home);
                        let detail = if en {
                            format!("Current v{} · Install to {dest}", u.current_version)
                        } else {
                            format!("현재 v{} · {dest}에 설치", u.current_version)
                        };
                        (
                            Some(detail),
                            Some(BannerPrimaryAction::InstallToApplications),
                        )
                    }
                    _ => {
                        let detail = match &u.published_at {
                            Some(date) if en => {
                                format!("Current v{} · {date}", u.current_version)
                            }
                            Some(date) => format!("현재 v{} · {date}", u.current_version),
                            None if en => format!("Current v{}", u.current_version),
                            None => format!("현재 v{}", u.current_version),
                        };
                        (Some(detail), Some(BannerPrimaryAction::Install))
                    }
                }
            } else {
                let detail = match u.install_target.unsupported_reason() {
                    Some(UnsupportedReason::DevelopmentBuild) => loc.pick(
                        "개발 빌드 경로 · 릴리즈 페이지에서 확인",
                        "Dev build path · check release page",
                    ),
                    Some(UnsupportedReason::AppTranslocated) => loc.pick(
                        "임시 격리 경로 · 릴리즈 페이지에서 확인",
                        "App Translocation · check release page",
                    ),
                    Some(UnsupportedReason::ReadOnlyLocation) => loc.pick(
                        "읽기 전용 경로 · 릴리즈 페이지에서 확인",
                        "Read-only path · check release page",
                    ),
                    Some(_) => loc.pick(
                        "수동 업데이트 필요 · 릴리즈 페이지에서 확인",
                        "Manual update required · check release page",
                    ),
                    None => loc.pick(
                        "현재 플랫폼 패키지 없음 · 릴리즈 페이지에서 확인",
                        "No asset for this platform · check release page",
                    ),
                }
                .into();
                (
                    Some(detail),
                    Some(BannerPrimaryAction::OpenRelease(u.html_url.clone())),
                )
            };
            Some(HomeBannerModel {
                tag_name: u.tag_name.clone(),
                icon: "download",
                tone: BannerTone::Accent,
                headline: if en {
                    format!("Version v{} available", u.latest_version)
                } else {
                    format!("새 버전 v{} 사용 가능", u.latest_version)
                },
                detail,
                progress_pct: None,
                primary_action,
                can_dismiss: true,
            })
        }
        Status::Downloading {
            update: u,
            downloaded,
            total,
        } => {
            if is_version_dismissed(&u.tag_name, dismissed_version) {
                return None;
            }
            let progress_pct = total.filter(|&t| t > 0).map(|t| {
                (((*downloaded).min(t) as f64 / t as f64) * 100.0)
                    .round()
                    .clamp(2.0, 100.0) as u8
            });
            Some(HomeBannerModel {
                tag_name: u.tag_name.clone(),
                icon: "download",
                tone: BannerTone::Progress,
                headline: format!(
                    "v{} {}",
                    u.latest_version,
                    download_progress_label_for(*downloaded, *total, loc)
                ),
                detail: None,
                progress_pct,
                primary_action: None,
                can_dismiss: true,
            })
        }
        Status::Verifying { update: u } => {
            if is_version_dismissed(&u.tag_name, dismissed_version) {
                return None;
            }
            Some(HomeBannerModel {
                tag_name: u.tag_name.clone(),
                icon: "shield-check",
                tone: BannerTone::Progress,
                headline: if en {
                    format!("Verifying v{} SHA-256…", u.latest_version)
                } else {
                    format!("v{} SHA-256 무결성 검증 중…", u.latest_version)
                },
                detail: None,
                progress_pct: None,
                primary_action: None,
                can_dismiss: true,
            })
        }
        Status::Extracting { update: u } => {
            if is_version_dismissed(&u.tag_name, dismissed_version) {
                return None;
            }
            Some(HomeBannerModel {
                tag_name: u.tag_name.clone(),
                icon: "package",
                tone: BannerTone::Progress,
                headline: if en {
                    format!("Preparing v{} update…", u.latest_version)
                } else {
                    format!("v{} 업데이트 준비 중…", u.latest_version)
                },
                detail: None,
                progress_pct: None,
                primary_action: None,
                can_dismiss: true,
            })
        }
        Status::Installing { update: u } => {
            if is_version_dismissed(&u.tag_name, dismissed_version) {
                return None;
            }
            Some(HomeBannerModel {
                tag_name: u.tag_name.clone(),
                icon: "download",
                tone: BannerTone::Success,
                headline: if u.install_target.is_applications_install() {
                    if en {
                        format!("Installing v{} to Applications…", u.latest_version)
                    } else {
                        format!("v{} 응용 프로그램에 설치 중…", u.latest_version)
                    }
                } else if en {
                    format!("Applying v{} and restarting…", u.latest_version)
                } else {
                    format!("v{} 업데이트 적용 및 재시작 중…", u.latest_version)
                },
                detail: None,
                progress_pct: None,
                primary_action: None,
                can_dismiss: false,
            })
        }
        Status::Error {
            error,
            release_url,
            available: Some(u),
        } => {
            if is_version_dismissed(&u.tag_name, dismissed_version) {
                return None;
            }
            let mut detail = error.message_for(loc);
            let primary_action = if u.can_self_update() {
                if matches!(
                    error,
                    UpdateError::PackageDownloadHttp(_)
                        | UpdateError::PackageDownloadRequest
                        | UpdateError::PackageDownloadInterrupted
                ) {
                    detail.push_str(loc.pick(" 다시 시도해 주세요.", " Try again."));
                }
                if u.install_target.is_applications_install() {
                    Some(BannerPrimaryAction::InstallToApplications)
                } else {
                    Some(BannerPrimaryAction::Install)
                }
            } else {
                Some(BannerPrimaryAction::OpenRelease(release_url.clone()))
            };
            Some(HomeBannerModel {
                tag_name: u.tag_name.clone(),
                icon: "circle-alert",
                tone: BannerTone::Warning,
                headline: if en {
                    format!("v{} update failed", u.latest_version)
                } else {
                    format!("v{} 업데이트 실패", u.latest_version)
                },
                detail: Some(detail),
                progress_pct: None,
                primary_action,
                can_dismiss: true,
            })
        }
        Status::Idle
        | Status::Checking { .. }
        | Status::UpToDate { .. }
        | Status::Error {
            available: None, ..
        } => None,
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
        let delay = if has_api_url_override() {
            Duration::from_millis(200)
        } else {
            Duration::from_secs(2)
        };
        c.spawn(async move |c| {
            c.background_executor().timer(delay).await;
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
                .spawn(async move { check_latest_release_for_version(env!("CARGO_PKG_VERSION")) })
                .await;
            entity.update(c, |updater, c| {
                match result {
                    Ok(CheckOutcome::UpToDate { latest_tag, .. }) => {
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
                                error: err.into(),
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
        let (done_tx, done_rx) = mpsc::channel::<Result<StagedUpdate, UpdateError>>();
        let worker_update = update.clone();

        thread::spawn(move || {
            let result = (|| -> Result<StagedUpdate> {
                let (_, policy) = configured_api_endpoint()?;
                let staging_base = std::env::temp_dir();
                download_and_stage_update(&worker_update, &policy, &staging_base, |progress| {
                    let _ = progress_tx.send(progress);
                })
            })()
            .map_err(UpdateError::from);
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
                            match spawn_detached_installer(&staged, true) {
                                Ok(()) => {
                                    c.quit();
                                }
                                Err(err) => {
                                    let _ = fs::remove_dir_all(&staged.staging_root);
                                    entity.update(c, |updater, c| {
                                        updater.status = Status::Error {
                                            error: err.into(),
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
                    Ok(Err(error)) => {
                        let u = update.clone();
                        entity.update(c, |updater, c| {
                            updater.status = Status::Error {
                                error,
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
                                error: UpdateError::Other(
                                    t(
                                        "업데이트 작업이 예기치 않게 중단되었습니다.",
                                        "Update task stopped unexpectedly.",
                                    )
                                    .into(),
                                ),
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
    download_progress_label_for(downloaded, total, locale())
}

pub(super) fn download_progress_label_for(
    downloaded: u64,
    total: Option<u64>,
    loc: Locale,
) -> String {
    let prefix = loc.pick("다운로드 중…", "Downloading…");
    match total.filter(|&t| t > 0) {
        Some(total) => {
            let pct = ((downloaded.min(total) as f64 / total as f64) * 100.0).round() as u32;
            format!(
                "{prefix} {} / {} ({pct}%)",
                format_bytes(downloaded),
                format_bytes(total)
            )
        }
        None => format!("{prefix} {}", format_bytes(downloaded)),
    }
}

pub(super) fn asset_size_label(size: u64) -> String {
    format_bytes(size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aitm::update::{InstallTarget, ReleaseAsset};
    use std::path::PathBuf;

    fn sample_update(version: &str, install_target: InstallTarget) -> AvailableUpdate {
        AvailableUpdate {
            current_version: "0.1.1".into(),
            latest_version: version.into(),
            tag_name: format!("v{version}"),
            release_name: Some(format!("AITM v{version}")),
            published_at: Some("2026-12-07".into()),
            notes: "- 홈 업데이트 배너 추가".into(),
            notes_truncated: false,
            html_url: format!("https://github.com/bengHak/ai-taskmanager/releases/tag/v{version}"),
            asset: Some(ReleaseAsset {
                name: "AITM-macos-arm64.zip".into(),
                download_url: format!(
                    "https://github.com/bengHak/ai-taskmanager/releases/download/v{version}/AITM-macos-arm64.zip"
                ),
                sha256: Some("a".repeat(64)),
                size: Some(12 * 1024 * 1024),
            }),
            install_target,
        }
    }

    #[test]
    fn home_banner_visibility_matches_status_and_installability() {
        assert_eq!(home_banner_model(&Status::Idle, None), None);
        assert_eq!(
            home_banner_model(&Status::Checking { silent: true }, None),
            None
        );
        assert_eq!(
            home_banner_model(
                &Status::UpToDate {
                    checked_at: 1,
                    latest_tag: "v0.1.1".into()
                },
                None
            ),
            None
        );
        assert_eq!(
            home_banner_model(
                &Status::Error {
                    error: UpdateError::Other("네트워크 오류".into()),
                    release_url: RELEASES_FALLBACK_URL.into(),
                    available: None,
                },
                None
            ),
            None
        );

        let installable = sample_update(
            "0.2.0",
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        );
        let model = home_banner_model(&Status::Available(installable.clone()), None).unwrap();
        assert_eq!(model.headline, "새 버전 v0.2.0 사용 가능");
        assert_eq!(model.tone, BannerTone::Accent);
        assert_eq!(model.primary_action, Some(BannerPrimaryAction::Install));
        assert!(model.can_dismiss);

        let dev_update = sample_update(
            "0.2.0",
            InstallTarget::Unsupported(UnsupportedReason::DevelopmentBuild),
        );
        let dev_model = home_banner_model(&Status::Available(dev_update.clone()), None).unwrap();
        assert_eq!(dev_model.headline, "새 버전 v0.2.0 사용 가능");
        assert_eq!(
            dev_model.primary_action,
            Some(BannerPrimaryAction::OpenRelease(dev_update.html_url))
        );

        let dl_model = home_banner_model(
            &Status::Downloading {
                update: installable.clone(),
                downloaded: 6 * 1024 * 1024,
                total: Some(12 * 1024 * 1024),
            },
            None,
        )
        .unwrap();
        assert!(dl_model.headline.contains("v0.2.0"));
        assert!(dl_model.headline.contains("50%"));
        assert_eq!(dl_model.progress_pct, Some(50));
        assert_eq!(dl_model.primary_action, None);
        assert_eq!(dl_model.tone, BannerTone::Progress);

        let installing = home_banner_model(
            &Status::Installing {
                update: installable.clone(),
            },
            None,
        )
        .unwrap();
        assert_eq!(installing.tone, BannerTone::Success);
        assert!(!installing.can_dismiss);

        let err_model = home_banner_model(
            &Status::Error {
                error: UpdateError::Other("네트워크 오류".into()),
                release_url: installable.html_url.clone(),
                available: Some(installable),
            },
            None,
        )
        .unwrap();
        assert_eq!(err_model.tone, BannerTone::Warning);
        assert_eq!(err_model.headline, "v0.2.0 업데이트 실패");
        assert_eq!(err_model.detail.as_deref(), Some("네트워크 오류"));
        assert_eq!(err_model.primary_action, Some(BannerPrimaryAction::Install));
    }

    #[test]
    fn release_check_request_failure_is_localized_and_allows_another_check() {
        let source = io::Error::new(io::ErrorKind::UnexpectedEof, "Peer disconnected");
        let error = UpdateError::from(anyhow::Error::new(source).context(ReleaseCheckRequestError));
        assert_eq!(error, UpdateError::ReleaseCheckRequest);
        assert_eq!(
            error.message_for(Locale::En),
            "Network error checking for updates. Select “Check for updates” to retry."
        );
        assert_eq!(
            error.message_for(Locale::Ko),
            "네트워크 오류로 업데이트를 확인하지 못했습니다. ‘업데이트 확인’을 눌러 다시 시도해 주세요."
        );
        let status = Status::Error {
            error,
            release_url: RELEASES_FALLBACK_URL.into(),
            available: None,
        };
        assert!(!status.is_busy());
        assert!(status.installable_update().is_none());
    }

    #[test]
    fn release_check_read_failure_is_localized_and_allows_another_check() {
        let source = io::Error::new(io::ErrorKind::UnexpectedEof, "Peer disconnected");
        let error = UpdateError::from(anyhow::Error::new(source).context(ReleaseCheckReadError));
        assert_eq!(error, UpdateError::ReleaseCheckRead);
        assert_eq!(
            error.message_for(Locale::En),
            "The update check received an incomplete response. Select “Check for updates” to retry."
        );
        assert_eq!(
            error.message_for(Locale::Ko),
            "업데이트 확인 응답을 끝까지 받지 못했습니다. ‘업데이트 확인’을 눌러 다시 시도해 주세요."
        );
        let status = Status::Error {
            error,
            release_url: RELEASES_FALLBACK_URL.into(),
            available: None,
        };
        assert!(!status.is_busy());
        assert!(status.installable_update().is_none());
    }

    #[test]
    fn release_check_parse_failure_is_localized_and_allows_another_check() {
        let source = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
        let error = UpdateError::from(anyhow::Error::new(source).context(ReleaseCheckParseError));
        assert_eq!(error, UpdateError::ReleaseCheckParse);
        assert_eq!(
            error.message_for(Locale::En),
            "The update check received invalid release information. Select “Check for updates” to retry."
        );
        assert_eq!(
            error.message_for(Locale::Ko),
            "업데이트 확인 응답의 릴리즈 정보가 올바르지 않습니다. ‘업데이트 확인’을 눌러 다시 시도해 주세요."
        );
        let status = Status::Error {
            error,
            release_url: RELEASES_FALLBACK_URL.into(),
            available: None,
        };
        assert!(!status.is_busy());
        assert!(status.installable_update().is_none());
    }

    #[test]
    fn release_check_http_failure_is_localized_and_allows_another_check() {
        let error = UpdateError::from(anyhow::Error::new(ReleaseCheckHttpError(503)));
        assert_eq!(
            error.message_for(Locale::En),
            "Could not check GitHub releases (HTTP 503). Try again in a moment."
        );
        assert_eq!(
            error.message_for(Locale::Ko),
            "GitHub 릴리즈 조회에 실패했습니다 (HTTP 503). 잠시 후 다시 시도해 주세요."
        );
        let status = Status::Error {
            error,
            release_url: RELEASES_FALLBACK_URL.into(),
            available: None,
        };
        assert!(!status.is_busy());
        assert!(status.installable_update().is_none());
        assert_eq!(status.release_url(), RELEASES_FALLBACK_URL);

        for (code, en, ko) in [
            (404, "No public GitHub release", "공개된 GitHub 릴리즈"),
            (403, "GitHub API rate limit", "GitHub API 요청 한도"),
            (429, "GitHub API rate limit", "GitHub API 요청 한도"),
        ] {
            let error = UpdateError::from(anyhow::Error::new(ReleaseCheckHttpError(code)));
            for (loc, reason) in [(Locale::En, en), (Locale::Ko, ko)] {
                let message = error.message_for(loc);
                assert!(message.starts_with(reason), "{message}");
                assert!(message.contains(&format!("HTTP {code}")), "{message}");
            }
        }
    }

    #[test]
    fn package_download_http_failure_is_localized_and_keeps_retry_available() {
        let update = sample_update(
            "0.2.0",
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        );
        let error = UpdateError::from(anyhow::Error::new(PackageDownloadHttpError(503)));
        let status = Status::Error {
            error: error.clone(),
            release_url: update.html_url.clone(),
            available: Some(update.clone()),
        };

        for (loc, detail, retry) in [
            (
                Locale::En,
                "Package download failed (HTTP 503).",
                " Try again.",
            ),
            (
                Locale::Ko,
                "패키지 다운로드 실패 (HTTP 503).",
                " 다시 시도해 주세요.",
            ),
        ] {
            assert_eq!(error.message_for(loc), detail);
            let banner = home_banner_model_for(&status, None, loc).unwrap();
            assert_eq!(banner.tone, BannerTone::Warning);
            assert_eq!(banner.detail, Some(format!("{detail}{retry}")));
            assert_eq!(banner.primary_action, Some(BannerPrimaryAction::Install));
        }
        assert!(!status.is_busy());
        assert_eq!(status.installable_update(), Some(&update));
        assert_eq!(status.release_url(), update.html_url);
    }

    #[test]
    fn package_request_failure_is_localized_and_keeps_retry_available() {
        let update = sample_update(
            "0.2.0",
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        );
        let diagnostic = "네트워크 요청에 실패했습니다: io: Peer disconnected";
        let source = io::Error::new(io::ErrorKind::UnexpectedEof, "io: Peer disconnected");
        let error =
            UpdateError::from(anyhow::Error::new(source).context(PackageDownloadRequestError));
        let status = Status::Error {
            error: error.clone(),
            release_url: update.html_url.clone(),
            available: Some(update.clone()),
        };

        for (loc, detail, banner_detail) in [
            (
                Locale::En,
                "Network error starting the package download.",
                "Network error starting the package download. Try again.",
            ),
            (
                Locale::Ko,
                "네트워크 오류로 패키지 다운로드를 시작하지 못했습니다.",
                "네트워크 오류로 패키지 다운로드를 시작하지 못했습니다. 다시 시도해 주세요.",
            ),
        ] {
            assert_eq!(error.message_for(loc), detail);
            assert_eq!(
                UpdateError::from(anyhow::anyhow!(diagnostic)).message_for(loc),
                diagnostic
            );
            let banner = home_banner_model_for(&status, None, loc).unwrap();
            assert_eq!(banner.tone, BannerTone::Warning);
            assert_eq!(banner.detail.as_deref(), Some(banner_detail));
            assert_eq!(banner.primary_action, Some(BannerPrimaryAction::Install));
        }
        assert!(!status.is_busy());
        assert_eq!(status.installable_update(), Some(&update));
        assert_eq!(status.release_url(), update.html_url);
    }

    #[test]
    fn interrupted_package_download_is_localized_and_keeps_retry_available() {
        let update = sample_update(
            "0.2.0",
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        );
        let source = io::Error::new(io::ErrorKind::UnexpectedEof, "Peer disconnected");
        let error = UpdateError::from(anyhow::Error::new(source).context(PackageDownloadReadError));
        let status = Status::Error {
            error: error.clone(),
            release_url: update.html_url.clone(),
            available: Some(update.clone()),
        };

        for (loc, detail, banner_detail) in [
            (
                Locale::En,
                "Package download was interrupted.",
                "Package download was interrupted. Try again.",
            ),
            (
                Locale::Ko,
                "패키지 다운로드가 중단되었습니다.",
                "패키지 다운로드가 중단되었습니다. 다시 시도해 주세요.",
            ),
        ] {
            assert_eq!(error.message_for(loc), detail);
            let banner = home_banner_model_for(&status, None, loc).unwrap();
            assert_eq!(banner.tone, BannerTone::Warning);
            assert_eq!(banner.detail.as_deref(), Some(banner_detail));
            assert_eq!(banner.primary_action, Some(BannerPrimaryAction::Install));
        }
        assert!(!status.is_busy());
        assert_eq!(status.installable_update(), Some(&update));
        assert_eq!(status.release_url(), update.html_url);
    }

    #[test]
    fn checksum_mismatch_is_localized_and_keeps_retry_available() {
        let update = sample_update(
            "0.2.0",
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        );
        let error = UpdateError::from(
            aitm::update::verify_sha256(&"a".repeat(64), &"b".repeat(64)).unwrap_err(),
        );
        let status = Status::Error {
            error: error.clone(),
            release_url: update.html_url.clone(),
            available: Some(update.clone()),
        };
        for (loc, expected) in [
            (
                Locale::En,
                "SHA-256 verification failed. Installation stopped.",
            ),
            (
                Locale::Ko,
                "다운로드 파일의 SHA-256 무결성 검증에 실패했습니다. 설치를 중단했습니다.",
            ),
        ] {
            assert_eq!(error.message_for(loc), expected);
            let banner = home_banner_model_for(&status, None, loc).unwrap();
            assert_eq!(banner.detail.as_deref(), Some(expected));
            assert_eq!(banner.primary_action, Some(BannerPrimaryAction::Install));
        }
        assert_eq!(status.installable_update(), Some(&update));
        assert_eq!(status.release_url(), update.html_url);
    }

    #[test]
    fn home_banner_dismisses_per_version_and_resurfaces_on_newer_release() {
        let v020 = sample_update(
            "0.2.0",
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        );
        let v021 = sample_update(
            "0.2.1",
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        );

        // Dismissed for v0.2.0 hides v0.2.0 (including equivalent non-prefixed version).
        assert_eq!(
            home_banner_model(&Status::Available(v020.clone()), Some("v0.2.0")),
            None
        );
        assert_eq!(
            home_banner_model(&Status::Available(v020.clone()), Some("0.2.0")),
            None
        );
        assert_eq!(
            home_banner_model(
                &Status::Error {
                    error: UpdateError::Other("실패".into()),
                    release_url: v020.html_url.clone(),
                    available: Some(v020),
                },
                Some("v0.2.0"),
            ),
            None
        );

        // Newer release v0.2.1 automatically resurfaces the banner.
        let resurfaced = home_banner_model(&Status::Available(v021), Some("v0.2.0")).unwrap();
        assert_eq!(resurfaced.tag_name, "v0.2.1");
        assert_eq!(resurfaced.headline, "새 버전 v0.2.1 사용 가능");
    }

    #[test]
    fn dismissed_banner_version_persists_and_clears_on_disk() {
        let dir =
            std::env::temp_dir().join(format!("aitm-banner-dismiss-test-{}", uuid::Uuid::new_v4()));
        assert_eq!(load_dismissed_banner_version_in(&dir), None);

        save_dismissed_banner_version_in(&dir, Some("v0.2.0")).unwrap();
        assert_eq!(
            load_dismissed_banner_version_in(&dir).as_deref(),
            Some("v0.2.0")
        );

        save_dismissed_banner_version_in(&dir, Some("v0.2.1")).unwrap();
        assert_eq!(
            load_dismissed_banner_version_in(&dir).as_deref(),
            Some("v0.2.1")
        );

        save_dismissed_banner_version_in(&dir, None).unwrap();
        assert_eq!(load_dismissed_banner_version_in(&dir), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn home_banner_and_progress_support_english_locale() {
        let available = sample_update(
            "0.2.0",
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        );
        let en = home_banner_model_for(&Status::Available(available), None, Locale::En).unwrap();
        assert_eq!(en.headline, "Version v0.2.0 available");
        assert_eq!(en.primary_action, Some(BannerPrimaryAction::Install));
        assert!(
            !en.headline
                .chars()
                .any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c))
        );
        if let Some(detail) = &en.detail {
            assert!(
                !detail
                    .chars()
                    .any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c))
            );
        }
        let progress =
            download_progress_label_for(5 * 1024 * 1024, Some(10 * 1024 * 1024), Locale::En);
        assert!(progress.starts_with("Downloading… "));
        assert!(progress.contains("50%"));
    }

    #[test]
    fn bilingual_cta_and_captions_distinguish_in_place_and_applications_install() {
        let has_hangul = |text: &str| text.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c));
        let home = PathBuf::from("/Users/alice");

        let in_place = sample_update(
            "0.1.3",
            InstallTarget::MacosAppBundle {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        );
        let sys_apps = sample_update(
            "0.1.3",
            InstallTarget::MacosApplicationsInstall {
                app_path: PathBuf::from("/Applications/AITM.app"),
            },
        );
        let user_apps = sample_update(
            "0.1.3",
            InstallTarget::MacosApplicationsInstall {
                app_path: PathBuf::from("/Users/alice/Applications/AITM.app"),
            },
        );

        // Settings CTAs
        assert_eq!(
            settings_install_cta_for(&in_place.install_target, Locale::Ko),
            "지금 업데이트"
        );
        assert_eq!(
            settings_install_cta_for(&in_place.install_target, Locale::En),
            "Update now"
        );
        assert_eq!(
            settings_install_cta_for(&sys_apps.install_target, Locale::Ko),
            "응용 프로그램에 설치 및 업데이트"
        );
        assert_eq!(
            settings_install_cta_for(&sys_apps.install_target, Locale::En),
            "Install to Applications & update"
        );

        // Home Banner CTAs
        assert_eq!(
            banner_primary_cta_for(&BannerPrimaryAction::Install, Locale::Ko),
            "지금 업데이트"
        );
        assert_eq!(
            banner_primary_cta_for(&BannerPrimaryAction::Install, Locale::En),
            "Update now"
        );
        assert_eq!(
            banner_primary_cta_for(&BannerPrimaryAction::InstallToApplications, Locale::Ko),
            "설치 및 업데이트"
        );
        assert_eq!(
            banner_primary_cta_for(&BannerPrimaryAction::InstallToApplications, Locale::En),
            "Install & update"
        );

        // Settings captions include destination path (/Applications/AITM.app and ~/Applications/AITM.app).
        let sys_ko = settings_install_caption_for(&sys_apps, Locale::Ko, Some(&home));
        let sys_en = settings_install_caption_for(&sys_apps, Locale::En, Some(&home));
        assert!(sys_ko.contains("/Applications/AITM.app"), "{sys_ko}");
        assert!(sys_en.contains("/Applications/AITM.app"), "{sys_en}");
        assert!(!has_hangul(&sys_en), "{sys_en}");

        let user_ko = settings_install_caption_for(&user_apps, Locale::Ko, Some(&home));
        let user_en = settings_install_caption_for(&user_apps, Locale::En, Some(&home));
        assert!(user_ko.contains("~/Applications/AITM.app"), "{user_ko}");
        assert!(user_en.contains("~/Applications/AITM.app"), "{user_en}");
        assert!(!has_hangul(&user_en), "{user_en}");

        // Home banner uses InstallToApplications action and shows destination path cleanly.
        let banner_ko = home_banner_model_for_with_home(
            &Status::Available(user_apps.clone()),
            None,
            Locale::Ko,
            Some(&home),
        )
        .unwrap();
        assert_eq!(
            banner_ko.primary_action,
            Some(BannerPrimaryAction::InstallToApplications)
        );
        assert!(
            banner_ko
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("~/Applications/AITM.app")),
            "{:?}",
            banner_ko.detail
        );

        let banner_en = home_banner_model_for_with_home(
            &Status::Available(sys_apps.clone()),
            None,
            Locale::En,
            Some(&home),
        )
        .unwrap();
        assert_eq!(
            banner_en.primary_action,
            Some(BannerPrimaryAction::InstallToApplications)
        );
        assert!(
            banner_en
                .detail
                .as_deref()
                .is_some_and(|d| d.contains("/Applications/AITM.app") && !has_hangul(d)),
            "{:?}",
            banner_en.detail
        );

        // Installing & Error retry preserve install-to-Applications messaging cleanly.
        let installing_en =
            settings_installing_label_for(&user_apps.install_target, Locale::En, Some(&home));
        assert!(
            installing_en.contains("~/Applications/AITM.app") && !has_hangul(&installing_en),
            "{installing_en}"
        );
        let installing_banner_en = home_banner_model_for_with_home(
            &Status::Installing {
                update: sys_apps.clone(),
            },
            None,
            Locale::En,
            Some(&home),
        )
        .unwrap();
        assert!(
            installing_banner_en.headline.contains("Applications")
                && !has_hangul(&installing_banner_en.headline),
            "{}",
            installing_banner_en.headline
        );
        let retry_banner = home_banner_model_for_with_home(
            &Status::Error {
                error: UpdateError::Other("network error".into()),
                release_url: sys_apps.html_url.clone(),
                available: Some(sys_apps),
            },
            None,
            Locale::En,
            Some(&home),
        )
        .unwrap();
        assert_eq!(
            retry_banner.primary_action,
            Some(BannerPrimaryAction::InstallToApplications)
        );
    }
}
