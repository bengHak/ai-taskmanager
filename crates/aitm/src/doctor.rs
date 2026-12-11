//! Read-only observation diagnostics and explicitly selected local repairs.
//! Only allowlisted labels, counts, versions and timestamps enter the report.
use crate::{
    AgentState, DiscoveryState, Phase, Session, Snapshot, discovery,
    ipc::{self, Reply, Request},
    locale::Locale,
    navigation::{BrowserCoverage, TabCoverage},
    setup::ChromeHostBinaryStatus,
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    fs, io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const LEASE_MS: i64 = 45_000;
fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub source: Option<String>,
    pub session: Option<String>,
}

macro_rules! labels {
    ($name:ident { $($key:ident => ($ko:literal, $en:literal)),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($key),* }
        impl $name {
            pub fn label(self, locale: Locale) -> &'static str {
                match self { $(Self::$key => locale.pick($ko, $en)),* }
            }
        }
    };
}
labels!(Finding {
    Responsive => ("수집기 응답 확인", "Collector responded with a snapshot"),
    Offline => ("수집기 오프라인", "Collector offline"),
    Unresponsive => ("수집기 응답 미확인", "Collector response unavailable"),
    Compatible => ("버전 및 빌드 일치", "Version and build match"),
    Mismatch => ("버전 또는 빌드 불일치", "Version or build differs"),
    OpenFilesUnsupported => ("Windows에서는 열린 세션 파일 탐색을 지원하지 않음", "Open session file discovery is unavailable on Windows"),
    Unsupported => ("이 버전에서는 확인할 수 없음", "Unsupported by this version"),
    Permission => ("읽기 권한 필요", "Read permission required"),
    Missing => ("기록 없음", "No evidence found"),
    Unreadable => ("기록을 읽을 수 없음", "Evidence unreadable"),
    Cached => ("저장된 마지막 기록", "Last saved history"),
    FileReadable => ("로컬 데이터 파일 읽기 가능", "Local data file readable"),
    Registered => ("Chrome 호스트 등록 확인", "Chrome host registration verified"),
    InvalidHost => ("Chrome 호스트 등록 확인 필요", "Chrome host registration incomplete"),
    NoProfile => ("연결된 Chrome 프로필 없음", "No matching Chrome profile connected"),
    Bridge => ("Chrome 프로필 응답 확인", "Chrome profile answered"),
    NoBridge => ("Chrome 프로필 응답 없음", "Chrome profile did not respond"),
    MatchingTab => ("열린 대화 탭 확인", "Matching conversation tab is open"),
    MissingTab => ("해당 대화 탭 없음", "Matching conversation tab is absent"),
    DiscardedTab => ("대화 탭 절전 상태", "Matching conversation tab is discarded"),
    Paused => ("사용자가 관측을 일시 정지함", "Observation paused by user"),
    Idle => ("활성 세션 없음", "Discovery found no active sessions"),
    Partial => ("일부 탐색 결과만 수신", "Discovery returned partial results"),
    AdapterError => ("어댑터 수집 실패", "Adapter reported a collection failure"),
    Observing => ("최근 관측 신호 수신", "Recent observer signal"),
    Inventory => ("최근 세션 목록 수신", "Recent source inventory"),
    EventDriven => ("다음 CLI 이벤트 대기", "Event-driven CLI, awaiting activity"),
    HistoryOnly => ("이전 관측만 확인됨", "Only historical observations available"),
    Disconnected => ("진행 중 작업의 관측 연결 끊김", "Observer disconnected with work outstanding"),
    StaleRecord => ("이전 실행의 기록 또는 시각 불일치", "Record predates active work or has an invalid timestamp"),
    NoCoverage => ("선택한 세션의 관측 신호 없음", "No observer evidence for selected session"),
    GapUnknown => ("관측 공백 · 당시 활동 확인 불가", "Recorded gap · activity during gap unknown"),
    Failed => ("실행 실패 · 원본 실행 기록 확인", "Upstream run failed · inspect the original run"),
    Completed => ("완료 근거 확인", "Completion recorded"),
    Interrupted => ("중단 근거 확인", "Interruption recorded"),
    SessionIdle => ("유휴 · 활성 실행 없음", "Idle · no active run"),
    NoChange => ("복구 확인 불가 · 새 근거 없음", "Could not verify recovery · no new evidence"),
    NewSignal => ("복구 확인 · 새 관측 신호", "Verified fresh observation for this session"),
    RestoredIdle => ("유휴 상태 복원 확인", "Verified idle state and cleared observation issue"),
    ConfirmedEnd => ("세션 종료 상태 확인", "Verified terminal state for this session"),
    Resumed => ("관측 설정 재개 확인", "Observation preference verified as resumed"),
    FreshCollector => ("수집기 새 스냅샷 확인", "Verified a fresh compatible collector snapshot"),
    ActionFailed => ("작업 실패 · 연결 및 권한 확인", "Action failed · check connection and permissions"),
    NotApplicable => ("선택한 작업을 적용할 수 없음", "Selected action unavailable for this target"),
    SelectSession => ("해당 소스의 세션을 선택하세요", "Select a session from this source"),
    CheckAccess => ("로컬 어댑터의 데이터 및 읽기 권한 확인", "Check the source data and its read permissions"),
    OpenOriginal => ("원래 대화 탭을 직접 여세요", "Open the original conversation in its Chrome profile"),
    UpdateCollector => ("실행 중인 수집기와 앱의 설치 버전 확인", "Use the app and collector from the same installation"),
    SetupChrome => ("연결 설정에서 Chrome 확장 및 호스트 확인", "Check the extension and host in Connections"),
    WaitForEvent => ("다음 실제 소스 이벤트 대기", "Wait for the next source event"),
});

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Restart,
    Resume,
    Rescan,
    Resync,
    RegisterHost,
    Fix,
}
impl Action {
    pub const ALL: [Self; 6] = [
        Self::Restart,
        Self::Resume,
        Self::Rescan,
        Self::Resync,
        Self::RegisterHost,
        Self::Fix,
    ];
    pub fn flag(self) -> &'static str {
        match self {
            Self::Restart => "restart",
            Self::Resume => "resume",
            Self::Rescan => "rescan",
            Self::Resync => "resync",
            Self::RegisterHost => "register-host",
            Self::Fix => "fix",
        }
    }
    pub fn label(self, loc: Locale) -> &'static str {
        match self {
            Self::Restart => loc.pick("수집기 재연결", "Restart / reconnect collector"),
            Self::Resume => loc.pick("관측 재개", "Resume observation"),
            Self::Rescan => loc.pick("로컬 다시 스캔", "Rescan local sources"),
            Self::Resync => loc.pick("탭 스냅샷 요청", "Request tab snapshot"),
            Self::RegisterHost => loc.pick("브리지 다시 등록", "Re-register Chrome host"),
            Self::Fix => loc.pick("이 세션 복구", "Repair this session"),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Check {
    pub component: &'static str,
    pub finding: Finding,
    pub at: Option<i64>,
}
#[derive(Clone, Serialize)]
pub struct Report {
    pub checked_at: i64,
    pub app_version: &'static str,
    pub app_build: &'static str,
    pub collector_version: Option<String>,
    pub collector_build: Option<String>,
    pub checks: Vec<Check>,
    pub actions: Vec<Action>,
    pub guidance: Vec<Finding>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair: Option<Finding>,
}
impl Report {
    fn check(&mut self, component: &'static str, finding: Finding, at: Option<i64>) {
        self.checks.push(Check {
            component,
            finding,
            at,
        });
    }
    fn action(&mut self, action: Action) {
        if !self.actions.contains(&action) {
            self.actions.push(action);
        }
    }
    fn guide(&mut self, finding: Finding) {
        if !self.guidance.contains(&finding) {
            self.guidance.push(finding);
        }
    }
}
fn io_finding(e: &io::Error) -> Finding {
    match e.kind() {
        io::ErrorKind::PermissionDenied => Finding::Permission,
        io::ErrorKind::NotFound => Finding::Missing,
        _ => Finding::Unreadable,
    }
}
// Synchronous Windows named pipes have no receive timeout. Bound the client wait
// there as well, including connect to a hung or saturated legacy collector.
fn bounded<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(5))
        .context("collector response timed out")?
}
fn request(r: Request) -> Result<Reply> {
    bounded(move || ipc::send(r))
}
fn history(path: &Path, target: &Target) -> Result<Snapshot> {
    let mut db = crate::telemetry::read_db(path)?;
    let tx = db.transaction()?;
    let mut snap = Snapshot::default();
    let mut q = tx.prepare(
        "SELECT body FROM sessions WHERE (?1 IS NULL OR source=?1) AND (?2 IS NULL OR id=?2)",
    )?;
    for r in q.query_map(rusqlite::params![target.source, target.session], |r| {
        r.get::<_, String>(0)
    })? {
        snap.sessions.push(serde_json::from_str(&r?)?);
    }
    for table in ["services", "observation_settings"] {
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name=?1 AND type='table')",
            [table],
            |r| r.get(0),
        )?;
        if !exists {
            continue;
        }
        if table == "services" {
            for row in tx
                .prepare("SELECT body FROM services")?
                .query_map([], |r| r.get::<_, String>(0))?
            {
                snap.services.push(serde_json::from_str(&row?)?);
            }
        } else {
            snap.paused = tx
                .prepare("SELECT source FROM observation_settings WHERE enabled=0")?
                .query_map([], |r| r.get(0))?
                .collect::<rusqlite::Result<_>>()?;
        }
    }
    Ok(snap)
}
fn live() -> Result<Reply> {
    let r = match request(Request::Changes { after: None }) {
        Err(e) if e.to_string().contains("unknown variant") => request(Request::Snapshot)?,
        result => result?,
    };
    ensure!(r.snapshot.is_some(), "missing snapshot");
    Ok(r)
}
fn is_web(source: &str) -> bool {
    let Some((site, id)) = source.split_once(" · ") else {
        return false;
    };
    matches!(site, "ChatGPT" | "Gemini" | "Claude" | "Grok")
        && id.len() == 8
        && id.bytes().all(|c| c.is_ascii_hexdigit())
}
fn public_name(source: &str) -> &'static str {
    if is_web(source) {
        return match source.split_once(" · ").map(|s| s.0) {
            Some("ChatGPT") => "ChatGPT",
            Some("Gemini") => "Gemini",
            Some("Claude") => "Claude",
            _ => "Grok",
        };
    }
    match source {
        "Codex" => "Codex",
        "Antigravity" => "Antigravity",
        "Orca" => "Orca",
        "Chrome" => "Chrome",
        "Ollama" => "Ollama",
        "Claude Code" => "Claude Code",
        "Hermes" => "Hermes",
        "OpenClaw" => "OpenClaw",
        s => crate::monitor_clients::sources()
            .find(|(_, name)| *name == s)
            .map_or("Source", |(_, s)| s),
    }
}
fn data_file(source: &str, selected: Option<&Session>) -> Option<Finding> {
    let details = selected.and_then(|s| s.local.as_ref());
    let paths: Vec<_> = match source {
        "Codex" => details
            .and_then(|d| d.codex_home.clone())
            .map(|p| vec![p])
            .unwrap_or_else(discovery::default_codex_homes)
            .into_iter()
            .map(|p| p.join("state_5.sqlite"))
            .collect(),
        "Antigravity" => details
            .and_then(|d| d.antigravity_home.clone())
            .map(|p| vec![p])
            .unwrap_or_else(discovery::default_antigravity_homes)
            .into_iter()
            .map(|p| p.join("conversation_summaries.db"))
            .collect(),
        "Orca" => discovery::default_orca_domain_db().into_iter().collect(),
        _ => return None,
    };
    let mut status = Finding::Missing;
    for path in paths {
        match fs::File::open(path) {
            Ok(f) if f.metadata().is_ok_and(|m| m.is_file()) => return Some(Finding::FileReadable),
            Ok(_) => status = Finding::Unreadable,
            Err(e) if e.kind() != io::ErrorKind::NotFound => status = io_finding(&e),
            _ => {}
        }
    }
    Some(status)
}
fn chrome_manifest() -> Finding {
    #[cfg(windows)]
    let path = {
        use winreg::{RegKey, enums::HKEY_CURRENT_USER};
        let key = RegKey::predef(HKEY_CURRENT_USER).open_subkey(format!(
            r"Software\Google\Chrome\NativeMessagingHosts\{}",
            crate::setup::CHROME_HOST
        ));
        match key.and_then(|k| k.get_value::<String, _>("")) {
            Ok(s) => std::path::PathBuf::from(s),
            Err(e) => return io_finding(&e),
        }
    };
    #[cfg(not(windows))]
    let Some(path) = crate::setup::chrome_manifest_path() else {
        return Finding::Unsupported;
    };
    let data = match fs::read(&path) {
        Ok(s) => s,
        Err(e) => return io_finding(&e),
    };
    let Ok(v) = serde_json::from_slice::<serde_json::Value>(&data) else {
        return Finding::InvalidHost;
    };
    if v["type"] != "stdio" {
        return Finding::InvalidHost;
    }
    let crate::setup::ChromeHostStatus::Registered {
        extension_id: Some(_),
        binary_path,
        ..
    } = crate::setup::chrome_host_status_at(&path)
    else {
        return Finding::InvalidHost;
    };
    if !binary_path.is_absolute() {
        return Finding::InvalidHost;
    }
    match fs::metadata(binary_path) {
        Ok(m) => match ChromeHostBinaryStatus::from_metadata(&m) {
            ChromeHostBinaryStatus::Missing => Finding::InvalidHost,
            ChromeHostBinaryStatus::NotExecutable => Finding::Permission,
            ChromeHostBinaryStatus::Ready => Finding::Registered,
        },
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Finding::Permission,
        _ => Finding::InvalidHost,
    }
}

fn recent(at: i64, checked: i64) -> bool {
    checked
        .checked_sub(at)
        .is_some_and(|age| (0..=LEASE_MS).contains(&age))
}
fn observed(s: &Session, live_only: bool) -> Option<i64> {
    s.observed
        .iter()
        .filter(|(id, _)| !live_only || s.observers.get(*id) == Some(&true))
        .map(|(_, at)| *at)
        .max()
        .filter(|at| *at > 0)
}
fn source_check(
    source: &str,
    snap: &Snapshot,
    online: bool,
    checked: i64,
) -> (Finding, Option<i64>) {
    let service = snap
        .services
        .iter()
        .filter(|s| s.source_name() == source)
        .max_by_key(|s| s.at);
    let last = snap
        .sessions
        .iter()
        .filter(|s| s.source == source)
        .filter_map(|s| observed(s, true))
        .max();
    let at = service.map(|s| s.at).max(
        snap.sessions
            .iter()
            .filter(|s| s.source == source)
            .filter_map(|s| observed(s, false))
            .max(),
    );
    if snap.paused.iter().any(|p| p == source) {
        return (Finding::Paused, at);
    }
    if !online {
        return (
            if at.is_some() {
                Finding::HistoryOnly
            } else {
                Finding::Missing
            },
            at,
        );
    }
    if let Some(s) = service.filter(|s| recent(s.at, checked)) {
        let state = match s.discovery {
            Some(DiscoveryState::Error) => Finding::AdapterError,
            Some(DiscoveryState::Partial) => Finding::Partial,
            Some(DiscoveryState::Idle) => Finding::Idle,
            _ if s.connected && s.sessions == 0 => Finding::Idle,
            _ if s.connected => Finding::Inventory,
            _ if !s.name.ends_with(" · 자동 감지") && !s.name.ends_with(" · Auto-discovered") => {
                Finding::AdapterError
            }
            _ => Finding::HistoryOnly,
        };
        return (state, Some(s.at));
    }
    if let Some(last) = last.filter(|at| recent(*at, checked)) {
        return (Finding::Observing, Some(last));
    }
    if matches!(source, "Claude Code" | "Ollama" | "Codex" | "Hermes")
        && snap
            .sessions
            .iter()
            .any(|s| s.source == source && s.observers.keys().any(|id| id != "local-discovery"))
    {
        return (Finding::EventDriven, at);
    }
    (
        if at.is_some() {
            Finding::HistoryOnly
        } else {
            Finding::Missing
        },
        at,
    )
}
fn history_checks(report: &mut Report, s: &Session) {
    if let Some(m) = s
        .activity_marks()
        .rev()
        .map(|(_, m)| m)
        .find(|m| m.phase == Phase::Gap)
    {
        report.check("History", Finding::GapUnknown, Some(m.at));
    }
    let finding = match s.phase() {
        Phase::Failed => Finding::Failed,
        Phase::Interrupted => Finding::Interrupted,
        Phase::Completed => Finding::Completed,
        Phase::Inactive => Finding::SessionIdle,
        _ => return,
    };
    report.check(
        "Run",
        finding,
        Some(s.current().map_or(s.agent_state_at, |r| r.at)).filter(|&at| at > 0),
    );
}

struct Inspection {
    report: Report,
    target: Target,
    session: Option<Session>,
    cursor: Option<crate::Cursor>,
}
fn inspect(mut target: Target) -> Result<Inspection> {
    ensure!(
        target.source.as_deref() != Some("Chrome") || target.session.is_none(),
        "use the exact Chrome source with its profile suffix, or --session without --source"
    );
    let response = live();
    let at = now();
    let mut r = Report {
        checked_at: at,
        app_version: VERSION,
        app_build: crate::COLLECTOR_BUILD_ID,
        collector_version: None,
        collector_build: None,
        checks: vec![],
        actions: vec![],
        guidance: vec![],
        repair: None,
    };
    let online = response.is_ok();
    let mut compatible = false;
    let snap = match response {
        Ok(reply) => {
            r.check("IPC", Finding::Responsive, Some(at));
            r.collector_version = reply.collector_version.filter(|v| {
                v.len() <= 32
                    && v.bytes().all(|b| b == b'.' || b.is_ascii_digit())
                    && semver::Version::parse(v).is_ok()
            });
            r.collector_build = reply
                .collector_build
                .filter(|v| v.len() == 32 && v.bytes().all(|b| b.is_ascii_hexdigit()));
            compatible = r.collector_version.as_deref() == Some(VERSION)
                && r.collector_build.as_deref() == Some(crate::COLLECTOR_BUILD_ID);
            let finding = if compatible {
                Finding::Compatible
            } else if r.collector_version.is_none() || r.collector_build.is_none() {
                Finding::Unsupported
            } else {
                Finding::Mismatch
            };
            r.check("Build", finding, None);
            if !compatible {
                r.guide(Finding::UpdateCollector);
                if cfg!(target_os = "macos")
                    && crate::collector::should_replace_collector(
                        r.collector_version.as_deref(),
                        r.collector_build.as_deref(),
                        VERSION,
                        crate::COLLECTOR_BUILD_ID,
                    )
                {
                    r.action(Action::Restart);
                }
            }
            reply.snapshot.unwrap()
        }
        Err(e) => {
            let f = match e.downcast_ref::<io::Error>().map(io::Error::kind) {
                Some(io::ErrorKind::PermissionDenied) => Finding::Permission,
                Some(io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused) => {
                    Finding::Offline
                }
                _ => Finding::Unresponsive,
            };
            r.check("IPC", f, Some(at));
            if f == Finding::Offline {
                r.action(Action::Restart);
            } else {
                r.guide(Finding::CheckAccess);
            }
            let path = ipc::dir()?.join("events.sqlite3");
            match fs::File::open(&path) {
                Ok(_) => match history(&path, &target) {
                    Ok(s) => {
                        r.check("History", Finding::Cached, None);
                        s
                    }
                    Err(_) => {
                        r.check("History", Finding::Unreadable, None);
                        Snapshot::default()
                    }
                },
                Err(e) => {
                    r.check("History", io_finding(&e), None);
                    Snapshot::default()
                }
            }
        }
    };
    if target.session.is_some() && target.source.is_none() {
        let mut rows = snap
            .sessions
            .iter()
            .filter(|s| Some(&s.id) == target.session.as_ref());
        let s = rows.next().context("session not found; specify --source")?;
        ensure!(
            rows.next().is_none(),
            "session is ambiguous; specify --source"
        );
        target.source = Some(s.source.clone());
    }
    let selected = snap.sessions.iter().find(|s| {
        Some(&s.source) == target.source.as_ref() && Some(&s.id) == target.session.as_ref()
    });
    let mut sources = BTreeSet::new();
    if let Some(src) = target.source.as_deref() {
        sources.insert(src);
    } else {
        sources.extend(["Codex", "Antigravity", "Orca", "Chrome"]);
        sources.extend(snap.sessions.iter().map(|s| s.source.as_str()));
        sources.extend(snap.services.iter().map(|s| s.source_name()));
        sources.extend(snap.paused.iter().map(String::as_str));
    }
    let browser = target
        .source
        .as_deref()
        .is_none_or(|s| s == "Chrome" || is_web(s));
    let mut matching_tab = false;
    let mut can_resync = false;
    if browser {
        let manifest = chrome_manifest();
        r.check("Chrome host", manifest, None);
        if manifest != Finding::Registered {
            r.guide(Finding::SetupChrome);
            if crate::setup::chrome_host_status().extension_id().is_some() {
                r.action(Action::RegisterHost);
            }
        }
        if online
            && !target
                .source
                .as_ref()
                .is_some_and(|s| snap.paused.contains(s))
        {
            let coverage = if compatible {
                request(Request::BrowserCoverage {
                    source: target.source.clone(),
                    session: target.session.clone(),
                })
                .ok()
                .and_then(|r| r.browser_coverage)
                .unwrap_or(BrowserCoverage::Unresponsive)
            } else {
                BrowserCoverage::Unsupported
            };
            let state = match coverage {
                BrowserCoverage::Responding { tab } => {
                    can_resync = tab.is_none() || tab == Some(TabCoverage::Matching);
                    if target.session.is_some() {
                        matching_tab = tab == Some(TabCoverage::Matching);
                        let f = match tab {
                            Some(TabCoverage::Matching) => Finding::MatchingTab,
                            Some(TabCoverage::Missing) => Finding::MissingTab,
                            Some(TabCoverage::Discarded) => Finding::DiscardedTab,
                            None => Finding::Unsupported,
                        };
                        r.check("Chrome tab", f, Some(at));
                        if !matching_tab {
                            r.guide(Finding::OpenOriginal);
                        }
                    }
                    Finding::Bridge
                }
                BrowserCoverage::Unsupported => Finding::Unsupported,
                BrowserCoverage::NoListener => Finding::NoProfile,
                BrowserCoverage::Unresponsive => Finding::NoBridge,
            };
            r.check("Chrome bridge", state, Some(at));
            if state == Finding::NoProfile || state == Finding::NoBridge {
                r.guide(Finding::SetupChrome);
            }
        }
    }
    for src in sources {
        if src == "Chrome" {
            continue;
        }
        let (f, seen) = source_check(src, &snap, online, at);
        let name = public_name(src);
        r.check(name, f, seen);
        #[cfg(windows)]
        if matches!(src, "Codex" | "Antigravity") {
            r.check(name, Finding::OpenFilesUnsupported, None);
        }
        if let Some(file) = data_file(src, selected) {
            r.check(name, file, None);
            if file != Finding::FileReadable {
                r.guide(Finding::CheckAccess);
            }
        }
        if f == Finding::EventDriven {
            r.guide(Finding::WaitForEvent);
        }
        if matches!(f, Finding::Partial | Finding::AdapterError) {
            r.guide(Finding::CheckAccess);
        }
        if target.source.is_some() && online && f == Finding::Paused {
            r.action(Action::Resume);
        }
    }
    if target.session.is_some() {
        let last = selected.and_then(|s| observed(s, false));
        let signal = selected.and_then(|s| observed(s, true));
        let state = if online && selected.is_some_and(|s| s.observation_lost()) {
            Finding::Disconnected
        } else if online && signal.is_some_and(|t| recent(t, at)) {
            Finding::Observing
        } else if last.is_some() {
            Finding::HistoryOnly
        } else {
            Finding::NoCoverage
        };
        r.check("Session", state, last);
    }
    if let Some(s) = selected {
        history_checks(&mut r, s);
        let paused = snap.paused.contains(&s.source);
        let stream_completion = if !paused && let Some(proof) = discovery::codex_stream_proof(s) {
            let path = ipc::dir()?.join("events.sqlite3");
            crate::telemetry::read_db(&path).ok().and_then(|db| {
                crate::store::codex_stream_completion_at(&db, s, &proof, at)
                    .ok()
                    .flatten()
            })
        } else {
            None
        };
        if let Some(when) = stream_completion {
            r.check("Provider record", Finding::Completed, Some(when));
        }
        if stream_completion.is_some()
            || (s.phase() == Phase::Completed
                && s.marks
                    .last()
                    .is_some_and(|m| m.evidence == crate::store::CODEX_EXEC_RECOVERY_EVIDENCE))
        {
            r.guidance.retain(|f| *f != Finding::WaitForEvent);
        }
        if !paused
            && s.observation_lost()
            && s.runs.is_empty()
            && crate::store::pending_orca_recovery(s)
            && let Some((phase, when)) = discovery::recorded_terminal(s)
        {
            let watermark = s.agent_state_at.max(s.progress).max(s.since);
            let finding = if when <= watermark
                || when > at
                || s.local
                    .as_ref()
                    .and_then(|d| d.activity_at)
                    .is_some_and(|t| t > when)
            {
                Finding::StaleRecord
            } else {
                match phase {
                    Phase::Inactive => Finding::SessionIdle,
                    Phase::Completed => Finding::Completed,
                    Phase::Failed => Finding::Failed,
                    _ => Finding::Interrupted,
                }
            };
            r.check("Provider record", finding, Some(when));
        }
        if compatible && !paused && s.phase() != Phase::Failed {
            if is_web(&s.source) {
                if can_resync {
                    r.action(Action::Resync);
                }
                if matching_tab && s.observation_lost() {
                    r.action(Action::Fix);
                }
            } else if matches!(s.source.as_str(), "Codex" | "Antigravity" | "Orca")
                || s.observers.contains_key("local-discovery")
            {
                r.action(Action::Rescan);
                if stream_completion.is_some()
                    || (s.observation_lost()
                        && s.runs.is_empty()
                        && source_check(&s.source, &snap, online, at).0 != Finding::AdapterError)
                {
                    r.action(Action::Fix);
                }
            }
        }
        if stream_completion.is_none() && s.observation_lost() && !is_web(&s.source) {
            r.guide(Finding::CheckAccess);
        }
    } else if target.source.is_some() {
        r.guide(if target.session.is_some() {
            Finding::CheckAccess
        } else {
            Finding::SelectSession
        });
    }
    let cursor = snap.sync.as_ref().map(|s| s.cursor.clone());
    Ok(Inspection {
        report: r,
        target,
        session: selected.cloned(),
        cursor,
    })
}

pub fn diagnose(target: Target) -> Result<Report> {
    Ok(inspect(target)?.report)
}

/// Verify only persisted evidence for this exact session. In particular an IPC
/// acknowledgement, a service heartbeat and an edit to a title prove nothing here.
fn verify_session(
    before: &Session,
    after: &Session,
    started: i64,
    checked: i64,
) -> Option<Finding> {
    if before.source != after.source
        || before.id != after.id
        || before.phase() == Phase::Failed
        || after.phase() == Phase::Failed
        || after.has_unacknowledged_issue()
        || after.observation_lost()
    {
        return None;
    }
    if let Some((id, _)) = before.current_run()
        && after
            .current_run()
            .is_none_or(|(current, r)| current != id || r.phase == Phase::Failed)
    {
        return None;
    }
    if let Some(id) = crate::store::interrupted_codex_stream(before)
        && after.observers == before.observers
        && after.runs.len() == 1
        && after.marks.len() == before.marks.len() + 1
        && let (Some(run), Some(mark)) = (after.runs.get(id), after.marks.last())
        && run.phase == Phase::Completed
        && run.at == mark.at
        && mark.phase == Phase::Completed
        && mark.run == id
        && mark.evidence == crate::store::CODEX_EXEC_RECOVERY_EVIDENCE
        && mark.at > before.last
        && mark.at <= checked
    {
        return Some(Finding::ConfirmedEnd);
    }
    if before.observation_lost()
        && after.agent_state == Some(AgentState::Done)
        && crate::store::pending_orca_recovery(before)
        && before.observers == after.observers
        && before.runs.is_empty()
        && after.runs.is_empty()
        && after.agent_state_at > before.agent_state_at.max(before.progress)
        && after.agent_state_at <= checked
        && after
            .marks
            .iter()
            .any(|m| m.at == after.agent_state_at && m.phase == after.phase())
    {
        match after.phase() {
            Phase::Inactive => return Some(Finding::RestoredIdle),
            Phase::Completed | Phase::Interrupted => return Some(Finding::ConfirmedEnd),
            _ => {}
        }
    }
    let browser = is_web(&after.source);
    for (id, at) in &after.observed {
        let relevant = if browser {
            id.rsplit_once('-').is_some_and(|(profile, tab)| {
                uuid::Uuid::parse_str(profile).is_ok()
                    && before
                        .observers
                        .keys()
                        .any(|id| id.rsplit_once('-').is_some_and(|(p, _)| p == profile))
                    && tab.parse::<u32>().is_ok()
                    && after
                        .source
                        .split_once(" · ")
                        .is_some_and(|(_, p)| profile.starts_with(p))
            })
        } else {
            id == "local-discovery" || (before.observers.contains_key(id) && !before.observers[id])
        };
        if relevant
            && after.observers.get(id) == Some(&true)
            && *at >= started
            && *at <= checked
            && *at > before.observed.get(id).copied().unwrap_or(0)
        {
            return Some(Finding::NewSignal);
        }
    }
    None
}

fn restart(before: Option<&str>) -> Result<Finding> {
    let check = bounded(|| crate::collector::changes(None, true));
    let replaced = matches!(check, Ok(None));
    let already_live = matches!(check, Ok(Some(_)));
    if let Err(e) = check
        && !e.downcast_ref::<io::Error>().is_some_and(|e| {
            matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            )
        })
    {
        return Ok(Finding::ActionFailed);
    }
    let until = Instant::now() + Duration::from_secs(4);
    let mut launched = false;
    loop {
        if let Ok(reply) = live() {
            if reply.collector_version.as_deref() == Some(VERSION)
                && reply.collector_build.as_deref() == Some(crate::COLLECTOR_BUILD_ID)
                && reply
                    .snapshot
                    .as_ref()
                    .and_then(|s| s.sync.as_ref())
                    .is_some_and(|s| {
                        s.full && (!replaced || Some(s.cursor.instance.as_str()) != before)
                    })
            {
                return Ok(Finding::FreshCollector);
            }
            if already_live {
                return Ok(Finding::Mismatch);
            }
        } else if !launched {
            crate::collector::start_collector()?;
            launched = true;
        }
        if Instant::now() >= until {
            return Ok(Finding::NoChange);
        }
        thread::sleep(Duration::from_millis(180));
    }
}
fn perform(i: &Inspection, action: Action) -> Result<Finding> {
    let source = i.target.source.as_deref();
    if !i.report.actions.contains(&action) {
        return Ok(Finding::NotApplicable);
    }
    match action {
        Action::Restart => return restart(i.cursor.as_ref().map(|c| c.instance.as_str())),
        Action::RegisterHost => {
            let id = crate::setup::chrome_host_status()
                .extension_id()
                .map(str::to_owned)
                .context("setup required")?;
            let binary = std::env::current_exe()?
                .with_file_name(format!("aitm{}", std::env::consts::EXE_SUFFIX));
            crate::setup::register_chrome_host(&binary, &id)?;
            return Ok(chrome_manifest());
        }
        Action::Resume => {
            let source = source.context("missing source")?.to_owned();
            request(Request::Observe {
                source: source.clone(),
                enabled: true,
            })?;
            return Ok(
                if live()?
                    .snapshot
                    .is_some_and(|s| !s.paused.contains(&source))
                {
                    Finding::Resumed
                } else {
                    Finding::NoChange
                },
            );
        }
        _ => {}
    }
    let before = i.session.as_ref().context("select a tracked session")?;
    let started = now();
    let source = before.source.clone();
    let session = before.id.clone();
    request(match action {
        Action::Fix if !is_web(&source) => Request::ReconcileSession { source, session },
        Action::Fix | Action::Resync => Request::RefreshBrowser { source, session },
        Action::Rescan => Request::Rescan,
        _ => unreachable!(),
    })?;
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let snapshot = request(Request::Changes {
            after: i.cursor.clone(),
        })?
        .snapshot
        .context("missing snapshot")?;
        if snapshot.sync.as_ref().map(|s| &s.cursor.instance)
            != i.cursor.as_ref().map(|c| &c.instance)
            || snapshot.paused.contains(&before.source)
        {
            return Ok(Finding::NoChange);
        }
        if let Some(after) = snapshot
            .sessions
            .iter()
            .find(|s| s.id == before.id && s.source == before.source)
        {
            if after.phase() == Phase::Failed {
                return Ok(Finding::Failed);
            }
            if let Some(f) = verify_session(before, after, started, now()) {
                return Ok(f);
            }
        }
        if Instant::now() >= deadline {
            return Ok(Finding::NoChange);
        }
        thread::sleep(Duration::from_millis(350));
    }
}
pub fn repair(target: Target, action: Action) -> Result<Report> {
    let i = inspect(target)?;
    let started = now();
    let mut finding = perform(&i, action).unwrap_or(Finding::ActionFailed);
    if finding == Finding::NotApplicable {
        let mut report = i.report;
        report.repair = Some(finding);
        return Ok(report);
    }
    let latest = inspect(i.target.clone())?;
    if matches!(
        finding,
        Finding::NewSignal | Finding::RestoredIdle | Finding::ConfirmedEnd
    ) {
        // The UI and JSON must describe the same snapshot as the verdict.
        // A later failure, pause, restart or new turn wins.
        finding = match (i.session.as_ref(), latest.session.as_ref()) {
            (_, Some(s)) if s.phase() == Phase::Failed => Finding::Failed,
            (Some(before), Some(after))
                if i.cursor.as_ref().map(|c| &c.instance)
                    == latest.cursor.as_ref().map(|c| &c.instance)
                    && !latest
                        .report
                        .checks
                        .iter()
                        .any(|c| c.finding == Finding::Paused) =>
            {
                verify_session(before, after, started, latest.report.checked_at)
                    .unwrap_or(Finding::NoChange)
            }
            _ => Finding::NoChange,
        };
    }
    let mut report = latest.report;
    report.repair = Some(finding);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Outcome, Service};

    #[test]
    fn refresh_ack_alone_stale_or_unrelated_signals_do_not_verify() {
        let observer = "aabbccdd-ff00-4321-8461-123456781234-7".to_owned();
        let before = Session {
            source: "ChatGPT · aabbccdd".into(),
            id: "target".into(),
            observed: [(observer.clone(), 100)].into(),
            observers: [(observer.clone(), true)].into(),
            ..Default::default()
        };
        let mut after = before.clone();
        after.title = Some("unrelated edit".into());
        assert_eq!(verify_session(&before, &after, 200, 300), None);
        after.observed.insert(observer.clone(), 190);
        assert_eq!(verify_session(&before, &after, 200, 300), None);
        after.observed.insert(observer.clone(), 202);
        assert_eq!(
            verify_session(&before, &after, 200, 300),
            Some(Finding::NewSignal)
        );
        after.recovered_outcome = Some(Outcome::Failed);
        assert_eq!(verify_session(&before, &after, 200, 300), None);
        after.recovered_outcome = None;
        after.id = "other".into();
        assert_eq!(verify_session(&before, &after, 200, 300), None);
    }
    #[test]
    fn absent_idle_pause_and_adapter_failure_have_distinct_evidence() {
        let mut snap = Snapshot::default();
        assert_eq!(source_check("Codex", &snap, true, 100).0, Finding::Missing);
        snap.services.push(Service {
            source: Some("Codex".into()),
            name: "Codex".into(),
            at: 100,
            discovery: Some(DiscoveryState::Idle),
            connected: false,
            sessions: 0,
        });
        assert_eq!(source_check("Codex", &snap, true, 101).0, Finding::Idle);
        snap.services[0].discovery = Some(DiscoveryState::Error);
        assert_eq!(
            source_check("Codex", &snap, true, 101).0,
            Finding::AdapterError
        );
        snap.paused.push("Codex".into());
        assert_eq!(source_check("Codex", &snap, true, 101).0, Finding::Paused);
        snap.paused.clear();
        assert_eq!(
            source_check("Codex", &snap, false, 101).0,
            Finding::HistoryOnly
        );
    }
}
