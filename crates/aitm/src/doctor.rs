//! Read-only observation diagnostics and explicitly selected local repairs.
//! Only allowlisted labels, counts, versions and timestamps enter the report.
use crate::{
    AgentState, DiscoveryState, Phase, Session, Snapshot, discovery,
    ipc::{self, Reply, Request},
    locale::{CoreMsg, Locale, core_tr_for},
    navigation::{BrowserCoverage, TabCoverage},
    setup::ChromeHostBinaryStatus,
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    cell::OnceCell,
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const LEASE_MS: i64 = crate::OBSERVER_LEASE_MS;
fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Target {
    pub source: Option<String>,
    pub session: Option<String>,
}

macro_rules! labels {
    ($name:ident { $($key:ident => $msg:ident),* $(,)? }) => {
        #[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($key),* }
        impl $name {
            pub const ALL: &'static [Self] = &[ $(Self::$key),* ];

            pub fn label(self, locale: Locale) -> &'static str {
                match self { $(Self::$key => core_tr_for(locale, CoreMsg::$msg)),* }
            }
        }
    };
}
labels!(Finding {
    Responsive => DoctorFindingResponsive,
    Offline => DoctorFindingOffline,
    Unresponsive => DoctorFindingUnresponsive,
    Compatible => DoctorFindingCompatible,
    Mismatch => DoctorFindingMismatch,
    OpenFilesUnsupported => DoctorFindingOpenFilesUnsupported,
    Unsupported => DoctorFindingUnsupported,
    Permission => DoctorFindingPermission,
    Missing => DoctorFindingMissing,
    Unreadable => DoctorFindingUnreadable,
    Cached => DoctorFindingCached,
    FileReadable => DoctorFindingFileReadable,
    Registered => DoctorFindingRegistered,
    InvalidHost => DoctorFindingInvalidHost,
    NoProfile => DoctorFindingNoProfile,
    Bridge => DoctorFindingBridge,
    NoBridge => DoctorFindingNoBridge,
    MatchingTab => DoctorFindingMatchingTab,
    MissingTab => DoctorFindingMissingTab,
    DiscardedTab => DoctorFindingDiscardedTab,
    Paused => DoctorFindingPaused,
    Idle => DoctorFindingIdle,
    Partial => DoctorFindingPartial,
    AdapterError => DoctorFindingAdapterError,
    Observing => DoctorFindingObserving,
    Inventory => DoctorFindingInventory,
    EventDriven => DoctorFindingEventDriven,
    HistoryOnly => DoctorFindingHistoryOnly,
    Disconnected => DoctorFindingDisconnected,
    StaleRecord => DoctorFindingStaleRecord,
    NoCoverage => DoctorFindingNoCoverage,
    GapUnknown => DoctorFindingGapUnknown,
    Failed => DoctorFindingFailed,
    Completed => DoctorFindingCompleted,
    Interrupted => DoctorFindingInterrupted,
    SessionIdle => DoctorFindingSessionIdle,
    NoChange => DoctorFindingNoChange,
    NewSignal => DoctorFindingNewSignal,
    RestoredIdle => DoctorFindingRestoredIdle,
    ConfirmedEnd => DoctorFindingConfirmedEnd,
    Resumed => DoctorFindingResumed,
    FreshCollector => DoctorFindingFreshCollector,
    ActionFailed => DoctorFindingActionFailed,
    NotApplicable => DoctorFindingNotApplicable,
    SelectSession => DoctorFindingSelectSession,
    CheckAccess => DoctorFindingCheckAccess,
    OpenOriginal => DoctorFindingOpenOriginal,
    UpdateCollector => DoctorFindingUpdateCollector,
    SetupChrome => DoctorFindingSetupChrome,
    WaitForEvent => DoctorFindingWaitForEvent,
    IssuesDetected => DoctorFindingIssuesDetected,
    NoIssues => DoctorFindingNoIssues,
    Repaired => DoctorFindingRepaired,
    PartiallyRepaired => DoctorFindingPartiallyRepaired,
});

impl Finding {
    pub fn is_verified_repair(self) -> bool {
        matches!(
            self,
            Self::NewSignal
                | Self::RestoredIdle
                | Self::ConfirmedEnd
                | Self::Resumed
                | Self::Registered
                | Self::FreshCollector
                | Self::Repaired
                | Self::PartiallyRepaired
        )
    }
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Global,
    Source,
    Session,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct IssueGroup {
    /// Only set for desktop display. CLI grouping and serialized reports stay redacted.
    #[serde(skip)]
    pub display_source: Option<String>,
    pub component: &'static str,
    pub finding: Finding,
    pub count: usize,
    pub fixable: usize,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Summary {
    pub scope: Scope,
    pub issue_sessions: usize,
    pub fixable_sessions: usize,
    pub fixable_system: usize,
    pub fixable_total: usize,
    pub paused_sessions: usize,
    pub failed_sessions: usize,
    pub manual_sessions: usize,
    pub items: Vec<IssueGroup>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum RepairStatus {
    Fixed,
    Unchanged,
    Failed,
}

impl RepairStatus {
    pub const ALL: [Self; 3] = [Self::Fixed, Self::Unchanged, Self::Failed];

    pub fn label(self, loc: Locale) -> &'static str {
        match self {
            Self::Fixed => core_tr_for(loc, CoreMsg::DoctorRepairStatusFixed),
            Self::Unchanged => core_tr_for(loc, CoreMsg::DoctorRepairStatusUnchanged),
            Self::Failed => core_tr_for(loc, CoreMsg::DoctorRepairStatusFailed),
        }
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct RepairItem {
    pub component: &'static str,
    pub status: RepairStatus,
    pub finding: Finding,
    pub count: usize,
}

#[derive(Clone, Debug, Default, Serialize, PartialEq, Eq)]
pub struct RepairSummary {
    pub attempted: usize,
    pub fixed: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub remaining_issues: usize,
    pub items: Vec<RepairItem>,
}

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
            Self::Restart => core_tr_for(loc, CoreMsg::DoctorActionRestart),
            Self::Resume => core_tr_for(loc, CoreMsg::DoctorActionResume),
            Self::Rescan => core_tr_for(loc, CoreMsg::DoctorActionRescan),
            Self::Resync => core_tr_for(loc, CoreMsg::DoctorActionResync),
            Self::RegisterHost => core_tr_for(loc, CoreMsg::DoctorActionRegisterHost),
            Self::Fix => core_tr_for(loc, CoreMsg::DoctorActionFix),
        }
    }
    pub fn label_for_scope(self, scope: Scope, loc: Locale) -> &'static str {
        match (self, scope) {
            (Self::Fix, Scope::Session) => core_tr_for(loc, CoreMsg::DoctorActionFixSession),
            (Self::Fix, Scope::Source | Scope::Global) => {
                core_tr_for(loc, CoreMsg::DoctorActionFixBatch)
            }
            _ => self.label(loc),
        }
    }
}

#[derive(Clone, Serialize)]
pub struct Check {
    pub component: &'static str,
    pub finding: Finding,
    pub at: Option<i64>,
    #[serde(skip)]
    data_file: bool,
    /// Local display only. The copied report and CLI never expose raw source IDs.
    #[serde(skip)]
    pub display_source: Option<String>,
}
impl Check {
    pub fn new(component: &'static str, finding: Finding, at: Option<i64>) -> Self {
        Self {
            component,
            finding,
            at,
            display_source: None,
            data_file: false,
        }
    }

    pub fn label(&self, loc: Locale) -> &'static str {
        if self.data_file && self.finding == Finding::Missing {
            core_tr_for(loc, CoreMsg::DoctorFindingDataFileMissing)
        } else {
            self.finding.label(loc)
        }
    }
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<Summary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repair_summary: Option<RepairSummary>,
}
impl Report {
    fn check(&mut self, component: &'static str, finding: Finding, at: Option<i64>) {
        self.checks.push(Check {
            component,
            finding,
            at,
            display_source: None,
            data_file: false,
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
        "SELECT body FROM sessions WHERE (?1 IS NULL OR source=?1 OR (?1='Chrome' AND source LIKE '% · %')) AND (?2 IS NULL OR id=?2)",
    )?;
    for r in q.query_map(rusqlite::params![target.source, target.session], |r| {
        r.get::<_, String>(0)
    })? {
        let session: Session = serde_json::from_str(&r?)?;
        if target.source.as_deref() != Some("Chrome") || is_web(&session.source) {
            snap.sessions.push(session);
        }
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
    if !path.is_file() {
        return Finding::InvalidHost;
    }
    let Ok(raw) = std::str::from_utf8(&data) else {
        return Finding::InvalidHost;
    };
    let crate::setup::ChromeHostStatus::Registered {
        extension_id: Some(_),
        binary_path,
        ..
    } = crate::setup::chrome_host_status_from_manifest(raw)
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
fn observed(s: &Session) -> Option<i64> {
    s.observed.values().copied().max().filter(|at| *at > 0)
}
/// Resolve the selected session independently of sibling sessions and the
/// collector's own check time. A quiet stream has no inventory lease.
pub fn session_check(session: &Session, online: bool, paused: bool, checked: i64) -> Check {
    let last = session.confirmed_at().filter(|&t| t <= checked);
    let (finding, at) = if paused {
        // A positive observation records work, not when tracking was paused.
        (
            Finding::Paused,
            session
                .marks
                .last()
                .filter(|m| {
                    m.phase == Phase::Gap
                        && m.evidence == "사용자 관측 중지"
                        && m.at > 0
                        && m.at <= checked
                })
                .map(|m| m.at),
        )
    } else if online && let Some(signal) = session.live_signal_at(checked) {
        (Finding::Observing, Some(signal))
    } else if online && session.observation_lost() {
        (
            Finding::Disconnected,
            session
                .marks
                .iter()
                .rev()
                .find(|m| m.phase == Phase::Gap && m.at > 0 && m.at <= checked)
                .map(|m| m.at),
        )
    } else if last.is_some() || observed(session).is_some() {
        (Finding::HistoryOnly, last)
    } else {
        (Finding::NoCoverage, None)
    };
    Check::new("Session", finding, at)
}

fn source_check(
    source: &str,
    session: Option<&str>,
    snap: &Snapshot,
    online: bool,
    checked: i64,
) -> (Finding, Option<i64>) {
    let service = snap
        .services
        .iter()
        .filter(|s| s.source_name() == source)
        .max_by_key(|s| s.at);
    // Narrow all session-derived evidence, including the source line in a
    // session report. A live sibling cannot supply this target's timestamp.
    let sessions = || {
        snap.sessions
            .iter()
            .filter(|s| s.source == source && session.is_none_or(|id| id == s.id))
    };
    let last = sessions().filter_map(|s| s.live_signal_at(checked)).max();
    let at = service
        .map(|s| s.at)
        .max(sessions().filter_map(observed).max());
    if snap.paused.iter().any(|p| p == source) {
        return (Finding::Paused, None);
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
            _ if !s.name.ends_with(discovery::AUTO_DISCOVERED_SERVICE_SUFFIX)
                && !s.name.ends_with(" · Auto-discovered") =>
            {
                Finding::AdapterError
            }
            _ => Finding::HistoryOnly,
        };
        return (state, Some(s.at));
    }
    if let Some(last) = last {
        return (Finding::Observing, Some(last));
    }
    if matches!(source, "Claude Code" | "Ollama" | "Codex" | "Hermes")
        && sessions().any(|s| s.observers.keys().any(|id| id != "local-discovery"))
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

#[derive(Default)]
struct FixPlan {
    restart_collector: Option<(&'static str, Finding)>,
    register_chrome_host: Option<Finding>,
    // Indices into this inspection's snapshot; do not copy entire run histories.
    sessions: Vec<usize>,
}

struct Inspection {
    report: Report,
    target: Target,
    session: Option<Session>,
    cursor: Option<crate::Cursor>,
    snapshot: Snapshot,
    plan: FixPlan,
}

fn read_only_events_db() -> Option<rusqlite::Connection> {
    let path = ipc::dir().ok()?.join("events.sqlite3");
    if !path.is_file() {
        return None;
    }
    crate::telemetry::read_db(&path).ok()
}

fn alias_hosts(db: Option<&rusqlite::Connection>, source: &str, id: &str) -> Vec<String> {
    let Some(db) = db else {
        return Vec::new();
    };
    let Ok(mut q) =
        db.prepare("SELECT host_id FROM discovery_aliases WHERE source=?1 AND native_id=?2")
    else {
        return Vec::new();
    };
    q.query_map(rusqlite::params![source, id], |r| r.get(0))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .collect()
}

#[derive(Default)]
struct ProviderEvidence {
    db: OnceCell<Option<rusqlite::Connection>>,
    cache: Option<discovery::ProviderInspectionCache>,
}

impl ProviderEvidence {
    fn db(&self) -> Option<&rusqlite::Connection> {
        self.db.get_or_init(read_only_events_db).as_ref()
    }

    fn stream_completion(&self, s: &Session, at: i64) -> Option<i64> {
        let proof = discovery::codex_stream_proof(s)?;
        crate::store::codex_stream_completion_at(self.db()?, s, &proof, at).ok()?
    }

    fn local_record(&mut self, s: &Session, at: i64) -> (Option<(Finding, i64)>, bool) {
        let hosts = alias_hosts(self.db(), &s.source, &s.id);
        // Store rejects records from before a source was explicitly resumed.
        let since = self
            .db()
            .and_then(|db| {
                db.query_row(
                    "SELECT since FROM observation_settings WHERE source=?1 AND enabled=1",
                    [&s.source],
                    |row| row.get::<_, i64>(0),
                )
                .ok()
            })
            .unwrap_or_default();
        let cache = self
            .cache
            .get_or_insert_with(discovery::ProviderInspectionCache::new);
        let record = cache.recorded_terminal(s, &hosts).map(|(phase, when)| {
            let finding = if when < since {
                Finding::StaleRecord
            } else {
                terminal_finding(s, phase, when, at)
            };
            (finding, when)
        });
        (record, cache.can_query_orca_list(s, &hosts))
    }
}

fn web_issue(s: &Session) -> Finding {
    match request(Request::BrowserCoverage {
        source: Some(s.source.clone()),
        session: Some(s.id.clone()),
    })
    .ok()
    .and_then(|reply| reply.browser_coverage)
    {
        Some(BrowserCoverage::Responding { tab: Some(tab) }) => match tab {
            TabCoverage::Matching => Finding::MatchingTab,
            TabCoverage::Discarded => Finding::DiscardedTab,
            TabCoverage::Missing => Finding::MissingTab,
        },
        _ => Finding::Disconnected,
    }
}

fn terminal_finding(s: &Session, phase: Phase, when: i64, checked: i64) -> Finding {
    if !crate::store::fresh_terminal_time_at(s, when, checked) {
        Finding::StaleRecord
    } else {
        match phase {
            Phase::Inactive => Finding::SessionIdle,
            Phase::Completed => Finding::Completed,
            Phase::Failed => Finding::Failed,
            _ => Finding::Interrupted,
        }
    }
}

fn inspect(target: Target) -> Result<Inspection> {
    inspect_scoped(target, false)
}

fn inspect_scoped(mut target: Target, desktop: bool) -> Result<Inspection> {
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
        summary: None,
        repair_summary: None,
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
    let scope = if target.session.is_some() {
        Scope::Session
    } else if target.source.is_some() {
        Scope::Source
    } else {
        Scope::Global
    };
    let selected = snap.sessions.iter().find(|s| {
        Some(&s.source) == target.source.as_ref() && Some(&s.id) == target.session.as_ref()
    });
    let mut plan = FixPlan::default();
    if scope != Scope::Session && r.actions.contains(&Action::Restart) {
        plan.restart_collector = r
            .checks
            .iter()
            .find(|c| {
                matches!(
                    c.finding,
                    Finding::Offline | Finding::Unsupported | Finding::Mismatch
                )
            })
            .map(|c| (c.component, c.finding));
    }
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
    let mut browser_listener = false;
    if browser {
        let manifest = chrome_manifest();
        r.check("Chrome host", manifest, None);
        if manifest != Finding::Registered {
            r.guide(Finding::SetupChrome);
            if crate::setup::chrome_host_status().extension_id().is_some() {
                r.action(Action::RegisterHost);
                if scope != Scope::Session {
                    plan.register_chrome_host = Some(manifest);
                }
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
            // A global ping reaches only one profile. Its timeout must not
            // suppress matching tabs served by other connected profiles.
            browser_listener = !matches!(coverage, BrowserCoverage::NoListener);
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
    let mut source_findings = BTreeMap::<String, Finding>::new();
    for src in sources {
        if src == "Chrome" {
            continue;
        }
        let (f, seen) = source_check(src, target.session.as_deref(), &snap, online, at);
        source_findings.insert(src.to_owned(), f);
        let name = public_name(src);
        let mut check = Check::new(name, f, seen);
        if name == "Source" {
            check.display_source = Some(src.to_owned());
        }
        r.checks.push(check);
        #[cfg(windows)]
        if matches!(src, "Codex" | "Antigravity") {
            r.check(name, Finding::OpenFilesUnsupported, None);
        }
        if let Some(file) = data_file(src, selected) {
            r.checks.push(Check {
                component: name,
                finding: file,
                at: None,
                display_source: None,
                data_file: true,
            });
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
        r.checks.push(selected.map_or_else(
            || Check::new("Session", Finding::NoCoverage, None),
            |s| session_check(s, online, snap.paused.contains(&s.source), at),
        ));
    }
    let mut evidence = ProviderEvidence::default();
    if let Some(s) = selected {
        history_checks(&mut r, s);
        let paused = snap.paused.contains(&s.source);
        let stream_completion = (!paused)
            .then(|| evidence.stream_completion(s, at))
            .flatten();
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
            && crate::store::pending_orca_recovery(s)
            && let (Some((finding, when)), _) = evidence.local_record(s, at)
        {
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
                        && source_findings.get(&s.source).copied() != Some(Finding::AdapterError))
                {
                    r.action(Action::Fix);
                }
            }
        }
        if stream_completion.is_none() && s.observation_lost() && !is_web(&s.source) {
            r.guide(Finding::CheckAccess);
        }
        let has_issue = s.has_unacknowledged_issue();
        let fixable_sessions = usize::from(r.actions.contains(&Action::Fix));
        let paused_sessions = usize::from(has_issue && paused);
        let failed_sessions = usize::from(has_issue && !paused && s.phase() == Phase::Failed);
        let issue_sessions = usize::from(has_issue);
        let manual_sessions =
            issue_sessions.saturating_sub(fixable_sessions + paused_sessions + failed_sessions);
        r.summary = Some(Summary {
            scope: Scope::Session,
            issue_sessions,
            fixable_sessions,
            fixable_system: 0,
            fixable_total: fixable_sessions,
            paused_sessions,
            failed_sessions,
            manual_sessions,
            items: Vec::new(),
        });
    } else if target.session.is_some() {
        r.guide(Finding::CheckAccess);
        r.summary = Some(Summary {
            scope: Scope::Session,
            issue_sessions: 0,
            fixable_sessions: 0,
            fixable_system: 0,
            fixable_total: 0,
            paused_sessions: 0,
            failed_sessions: 0,
            manual_sessions: 0,
            items: vec![],
        });
    } else {
        // Global or source-scoped inspection across active observation issues and safe system fixes.
        let mut items_map = BTreeMap::new();
        let mut add_item =
            |component: &'static str, finding: Finding, fixable: bool, source: Option<&str>| {
                *items_map
                    .entry((component, finding, fixable, source.map(str::to_owned)))
                    .or_insert(0usize) += 1;
            };
        let mut fixable_system = 0;
        if let Some((component, finding)) = plan.restart_collector {
            fixable_system += 1;
            add_item(component, finding, true, None);
        }
        if let Some(finding) = plan.register_chrome_host {
            fixable_system += 1;
            add_item("Chrome host", finding, true, None);
        }

        let mut issue_sessions = 0usize;
        let mut fixable_sessions = 0usize;
        let mut paused_sessions = 0usize;
        let mut failed_sessions = 0usize;
        let mut manual_sessions = 0usize;
        let mut codex_stream_fixes = 0usize;

        for (index, s) in snap.sessions.iter().enumerate().filter(|(_, s)| {
            s.has_unacknowledged_issue()
                && match target.source.as_deref() {
                    None => true,
                    Some("Chrome") => is_web(&s.source),
                    Some(src) => s.source == src,
                }
        }) {
            issue_sessions += 1;
            let comp = public_name(&s.source);
            let name = (desktop && comp == "Source").then_some(s.source.as_str());
            let paused = snap.paused.contains(&s.source);
            if paused {
                paused_sessions += 1;
                add_item(comp, Finding::Paused, false, name);
                continue;
            }
            if s.phase() == Phase::Failed {
                failed_sessions += 1;
                add_item(comp, Finding::Failed, false, name);
                continue;
            }
            let (finding, fixable) = if is_web(&s.source) {
                let finding = if compatible && browser_listener {
                    web_issue(s)
                } else {
                    Finding::Disconnected
                };
                match finding {
                    Finding::MissingTab | Finding::DiscardedTab => r.guide(Finding::OpenOriginal),
                    Finding::Disconnected => r.guide(Finding::SetupChrome),
                    _ => {}
                }
                (finding, finding == Finding::MatchingTab)
            } else if evidence.stream_completion(s, at).is_some() {
                codex_stream_fixes += usize::from(compatible);
                (Finding::Completed, compatible)
            } else if crate::store::pending_orca_recovery(s) {
                let (record, can_query_orca) = evidence.local_record(s, at);
                let finding = record.map_or(Finding::Disconnected, |(finding, _)| finding);
                let eligible = match finding {
                    Finding::SessionIdle | Finding::Completed | Finding::Interrupted => true,
                    Finding::Failed => false,
                    _ => can_query_orca,
                };
                let fixable = eligible
                    && compatible
                    && source_findings.get(&s.source) != Some(&Finding::AdapterError);
                if !fixable && finding != Finding::Failed {
                    r.guide(Finding::CheckAccess);
                }
                (finding, fixable)
            } else {
                r.guide(
                    if matches!(
                        s.source.as_str(),
                        "Claude Code" | "Ollama" | "Codex" | "Hermes"
                    ) {
                        Finding::WaitForEvent
                    } else {
                        Finding::CheckAccess
                    },
                );
                (Finding::Disconnected, false)
            };
            add_item(comp, finding, fixable, name);
            if fixable {
                fixable_sessions += 1;
                plan.sessions.push(index);
            } else {
                manual_sessions += 1;
            }
        }

        if codex_stream_fixes > 0
            && manual_sessions == 0
            && target.source.as_deref() == Some("Codex")
        {
            r.guidance.retain(|f| *f != Finding::WaitForEvent);
        }
        r.check(
            "Sessions",
            if issue_sessions > 0 {
                Finding::IssuesDetected
            } else {
                Finding::NoIssues
            },
            None,
        );
        let fixable_total = fixable_sessions + fixable_system;
        if fixable_total > 0 {
            r.action(Action::Fix);
        } else if target.source.is_some() && issue_sessions == 0 && r.actions.is_empty() {
            r.guide(Finding::SelectSession);
        }
        let items = items_map
            .into_iter()
            .map(
                |((component, finding, fixable, display_source), count)| IssueGroup {
                    display_source,
                    component,
                    finding,
                    count,
                    fixable: if fixable { count } else { 0 },
                },
            )
            .collect();
        r.summary = Some(Summary {
            scope,
            issue_sessions,
            fixable_sessions,
            fixable_system,
            fixable_total,
            paused_sessions,
            failed_sessions,
            manual_sessions,
            items,
        });
    }
    let cursor = snap.sync.as_ref().map(|s| s.cursor.clone());
    Ok(Inspection {
        report: r,
        target,
        session: selected.cloned(),
        cursor,
        snapshot: snap,
        plan,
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
fn register_chrome_host() -> Result<Finding> {
    let id = crate::setup::chrome_host_status()
        .extension_id()
        .map(str::to_owned)
        .context("setup required")?;
    let binary =
        std::env::current_exe()?.with_file_name(format!("aitm{}", std::env::consts::EXE_SUFFIX));
    crate::setup::register_chrome_host(&binary, &id)?;
    Ok(chrome_manifest())
}

fn perform(i: &Inspection, action: Action) -> Result<Finding> {
    let source = i.target.source.as_deref();
    if !i.report.actions.contains(&action) {
        return Ok(Finding::NotApplicable);
    }
    match action {
        Action::Restart => return restart(i.cursor.as_ref().map(|c| c.instance.as_str())),
        Action::RegisterHost => return register_chrome_host(),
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

#[derive(Default)]
struct BatchRecorder {
    items: BTreeMap<(&'static str, RepairStatus, Finding), usize>,
}

impl BatchRecorder {
    fn record(&mut self, component: &'static str, status: RepairStatus, finding: Finding) {
        *self.items.entry((component, status, finding)).or_default() += 1;
    }

    fn finish(self, remaining_issues: usize) -> (Finding, RepairSummary) {
        let mut summary = RepairSummary {
            remaining_issues,
            ..Default::default()
        };
        let mut upstream_failed = false;
        for ((component, status, finding), count) in self.items {
            match status {
                RepairStatus::Fixed => summary.fixed += count,
                RepairStatus::Unchanged => summary.unchanged += count,
                RepairStatus::Failed => {
                    summary.failed += count;
                    upstream_failed |= finding == Finding::Failed;
                }
            }
            summary.attempted += count;
            summary.items.push(RepairItem {
                component,
                status,
                finding,
                count,
            });
        }
        let overall = match summary.fixed {
            0 if summary.attempted == 0 => Finding::NotApplicable,
            0 if upstream_failed => Finding::Failed,
            0 if summary.unchanged == 0 => Finding::ActionFailed,
            0 => Finding::NoChange,
            n if n < summary.attempted || remaining_issues > 0 => Finding::PartiallyRepaired,
            1 => summary.items[0].finding,
            _ => Finding::Repaired,
        };
        (overall, summary)
    }
}

fn perform_batch_fix(mut active: Inspection) -> Result<Report> {
    use RepairStatus::{Failed, Fixed, Unchanged};
    let mut rec = BatchRecorder::default();
    let target = active.target.clone();
    let mut restarted = None;
    let mut registered = false;

    if let Some((component, _)) = active.plan.restart_collector {
        match restart(active.cursor.as_ref().map(|c| c.instance.as_str())) {
            Ok(Finding::FreshCollector) => {
                restarted = Some(component);
                // Re-plan against the new collector, including pause settings
                // and any issues that were unavailable in the offline cache.
                active = inspect(target.clone())?;
            }
            Ok(f @ (Finding::NoChange | Finding::Mismatch)) => rec.record(component, Unchanged, f),
            Ok(f) => rec.record(component, Failed, f),
            Err(_) => rec.record(component, Failed, Finding::ActionFailed),
        }
    }

    if active.plan.register_chrome_host.is_some() {
        match register_chrome_host() {
            Ok(Finding::Registered) => registered = true,
            Ok(f) => rec.record("Chrome host", Unchanged, f),
            Err(_) => rec.record("Chrome host", Failed, Finding::ActionFailed),
        }
    }

    let base_cursor = active.cursor.clone();
    let mut sent_local = Vec::new();
    let mut sent_web = Vec::new();
    for index in active.plan.sessions {
        let before = &active.snapshot.sessions[index];
        let source = before.source.clone();
        let session = before.id.clone();
        let (req, sent) = if is_web(&source) {
            (Request::RefreshBrowser { source, session }, &mut sent_web)
        } else {
            (
                Request::ReconcileSession { source, session },
                &mut sent_local,
            )
        };
        let started = now();
        match request(req) {
            Ok(_) => sent.push((before, started)),
            Err(_) => rec.record(public_name(&before.source), Failed, Finding::ActionFailed),
        }
    }

    if !sent_web.is_empty() {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let Ok(reply) = request(Request::Changes {
                after: base_cursor.clone(),
            }) else {
                break;
            };
            let Some(snapshot) = reply.snapshot else {
                break;
            };
            if snapshot.sync.as_ref().map(|s| &s.cursor.instance)
                != base_cursor.as_ref().map(|c| &c.instance)
            {
                break;
            }
            let check_at = now();
            let all_settled = sent_web.iter().all(|&(before, started)| {
                snapshot.paused.contains(&before.source)
                    || snapshot
                        .sessions
                        .iter()
                        .find(|s| s.source == before.source && s.id == before.id)
                        .is_some_and(|after| {
                            after.phase() == Phase::Failed
                                || verify_session(before, after, started, check_at).is_some()
                        })
            });
            if all_settled || Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(350));
        }
    }

    let latest = inspect(target)?;
    let same_instance =
        base_cursor.as_ref().map(|c| &c.instance) == latest.cursor.as_ref().map(|c| &c.instance);

    if let Some(component) = restarted {
        if same_instance
            && latest.cursor.is_some()
            && latest
                .report
                .checks
                .iter()
                .any(|c| c.finding == Finding::Compatible)
        {
            rec.record(component, Fixed, Finding::FreshCollector);
        } else {
            rec.record(component, Unchanged, Finding::NoChange);
        }
    }
    if registered {
        if latest
            .report
            .checks
            .iter()
            .any(|c| c.component == "Chrome host" && c.finding == Finding::Registered)
        {
            rec.record("Chrome host", Fixed, Finding::Registered);
        } else {
            rec.record("Chrome host", Unchanged, Finding::NoChange);
        }
    }

    for (before, started) in sent_local.into_iter().chain(sent_web) {
        let comp = public_name(&before.source);
        let after = latest
            .snapshot
            .sessions
            .iter()
            .find(|s| s.source == before.source && s.id == before.id);
        let paused_now = latest.snapshot.paused.contains(&before.source);
        if after.is_some_and(|s| s.phase() == Phase::Failed) {
            rec.record(comp, Failed, Finding::Failed);
        } else if same_instance
            && !paused_now
            && let Some(after) = after
            && let Some(f) = verify_session(before, after, started, latest.report.checked_at)
        {
            rec.record(comp, Fixed, f);
        } else {
            rec.record(comp, Unchanged, Finding::NoChange);
        }
    }

    let remaining_issues = latest
        .report
        .summary
        .as_ref()
        .map_or(0, |s| s.issue_sessions);
    let (overall, summary) = rec.finish(remaining_issues);
    let mut report = latest.report;
    report.repair = Some(overall);
    report.repair_summary = Some(summary);
    Ok(report)
}

/// Kept in memory only. Never add session identities to the exported report.
#[derive(Clone, PartialEq, Eq)]
pub struct DesktopPlan {
    pub action: Action,
    pub target: Target,
    instance: Option<String>,
    sessions: Vec<PlannedSession>,
    extension: Option<String>,
}

#[derive(Clone, PartialEq, Eq)]
struct PlannedSession {
    source: String,
    id: String,
    run: Option<String>,
    issue: Option<crate::IssueMarker>,
}

impl DesktopPlan {
    pub fn sessions(&self) -> impl Iterator<Item = (&str, &str)> {
        self.sessions
            .iter()
            .map(|s| (s.source.as_str(), s.id.as_str()))
    }
    pub fn web_count(&self) -> usize {
        self.sessions.iter().filter(|s| is_web(&s.source)).count()
    }
}

fn desktop_plan(i: &Inspection, action: Action) -> Option<DesktopPlan> {
    if !i.report.actions.contains(&action) {
        return None;
    }
    let mut sessions = Vec::new();
    let mut add = |s: &Session| {
        sessions.push(PlannedSession {
            source: s.source.clone(),
            id: s.id.clone(),
            run: s.current_run().map(|(id, _)| id.clone()),
            issue: s.current_issue(),
        })
    };
    match action {
        Action::Fix if i.target.session.is_none() => {
            // System operations have their own review. In particular a restart
            // must not silently re-plan a batch against a different collector.
            if i.plan.sessions.is_empty() {
                return None;
            }
            for &index in &i.plan.sessions {
                add(&i.snapshot.sessions[index]);
            }
        }
        Action::Fix | Action::Resync => add(i.session.as_ref()?),
        Action::Resume if i.target.session.is_some() => return None,
        Action::Restart | Action::RegisterHost if i.target.source.is_some() => return None,
        _ => {}
    }
    sessions.sort_by(|a, b| (&a.source, &a.id).cmp(&(&b.source, &b.id)));
    Some(DesktopPlan {
        target: i.target.clone(),
        action,
        sessions,
        instance: i.cursor.as_ref().map(|c| c.instance.clone()),
        extension: if action == Action::RegisterHost {
            Some(
                crate::setup::chrome_host_status()
                    .extension_id()?
                    .to_owned(),
            )
        } else {
            None
        },
    })
}

/// Keep explicit pauses separate from a gap which existed before pausing.
/// Store::observe only appends the pause mark to a connected session.
pub fn pause_only(s: &Session) -> bool {
    s.observation_lost()
        && s.phase() != Phase::Failed
        && s.marks
            .last()
            .is_some_and(|m| m.phase == Phase::Gap && m.evidence == "사용자 관측 중지")
}

pub fn desktop_diagnose(target: Target) -> Result<(Report, Vec<DesktopPlan>)> {
    Ok(desktop_report(inspect_scoped(target, true)?))
}

fn desktop_report(i: Inspection) -> (Report, Vec<DesktopPlan>) {
    let plans: Vec<_> = i
        .report
        .actions
        .iter()
        .filter_map(|&a| desktop_plan(&i, a))
        .collect();
    let mut r = i.report;
    r.actions = plans.iter().map(|p| p.action).collect();
    if let Some(summary) = &mut r.summary {
        if summary.scope != Scope::Global {
            summary.fixable_total = summary.fixable_sessions;
            summary.fixable_system = 0;
            summary.items.retain(|item| {
                !matches!(item.component, "IPC" | "Build" | "Chrome host") || item.fixable == 0
            });
        }
        let paused: Vec<_> = i
            .snapshot
            .sessions
            .iter()
            .filter(|s| {
                s.has_unacknowledged_issue()
                    && i.snapshot.paused.contains(&s.source)
                    && i.target.session.as_ref().is_none_or(|id| id == &s.id)
                    && match i.target.source.as_deref() {
                        None => true,
                        Some("Chrome") => is_web(&s.source),
                        Some(src) => src == s.source,
                    }
            })
            .collect();
        let quiet = paused.iter().filter(|s| pause_only(s)).count();
        summary.issue_sessions = summary.issue_sessions.saturating_sub(quiet);
        for s in paused.iter().filter(|s| !pause_only(s)) {
            let finding = if s.phase() == Phase::Failed {
                Finding::Failed
            } else {
                Finding::Disconnected
            };
            if summary.scope != Scope::Session {
                summary.items.push(IssueGroup {
                    display_source: (public_name(&s.source) == "Source").then(|| s.source.clone()),
                    component: public_name(&s.source),
                    finding,
                    count: 1,
                    fixable: 0,
                });
            }
        }
        if quiet > 0 && summary.scope == Scope::Session {
            r.guidance.retain(|f| {
                *f != Finding::CheckAccess
                    || r.checks
                        .iter()
                        .any(|c| c.data_file && c.finding != Finding::FileReadable)
            });
        }
        // A pause is the current state even if an older gap predates it.
        // Keep the historical finding and repair scope intact.
        if summary.scope == Scope::Session && !paused.is_empty() {
            for check in &mut r.checks {
                if check.component == "Session" && check.finding == Finding::Disconnected {
                    check.finding = Finding::Paused;
                }
            }
        }
        if quiet > 0 {
            for check in &mut r.checks {
                if (check.component == "Sessions"
                    && check.finding == Finding::IssuesDetected
                    && summary.issue_sessions == 0)
                    || (summary.scope == Scope::Session
                        && matches!(check.finding, Finding::Disconnected | Finding::GapUnknown)
                        && matches!(check.component, "Session" | "History"))
                {
                    check.finding = Finding::Paused;
                }
            }
        }
    }
    (r, plans)
}

pub fn desktop_repair(plan: DesktopPlan) -> Result<(Report, Vec<DesktopPlan>)> {
    let mut i = inspect(plan.target.clone())?;
    ensure!(
        desktop_plan(&i, plan.action).as_ref() == Some(&plan),
        "diagnosis changed"
    );
    if plan.action == Action::Fix {
        i.plan.restart_collector = None;
        i.plan.register_chrome_host = None;
    }
    let result = repair_inspection(i, plan.action)?;
    let (mut report, plans) = desktop_diagnose(plan.target)?;
    report.repair = result.repair;
    report.repair_summary = result.repair_summary;
    Ok((report, plans))
}

pub fn repair(target: Target, action: Action) -> Result<Report> {
    repair_inspection(inspect(target)?, action)
}

fn repair_inspection(i: Inspection, action: Action) -> Result<Report> {
    if !i.report.actions.contains(&action) {
        let mut report = i.report;
        report.repair = Some(Finding::NotApplicable);
        if action == Action::Fix && i.target.session.is_none() {
            let remaining = report.summary.as_ref().map_or(0, |s| s.issue_sessions);
            report.repair_summary = Some(BatchRecorder::default().finish(remaining).1);
        }
        return Ok(report);
    }
    if action == Action::Fix && i.target.session.is_none() {
        return perform_batch_fix(i);
    }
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

    fn isolated_inspection() -> Inspection {
        let mut snapshot = Snapshot::default();
        for id in ["original", "other"] {
            snapshot.sessions.push(Session {
                source: "Codex".into(),
                id: id.into(),
                runs: [(
                    "run".into(),
                    crate::Run {
                        phase: Phase::Generating,
                        ..Default::default()
                    },
                )]
                .into(),
                ..Default::default()
            });
        }
        Inspection {
            target: Target::default(),
            session: None,
            cursor: None,
            snapshot,
            plan: FixPlan {
                restart_collector: Some(("IPC", Finding::Offline)),
                register_chrome_host: None,
                sessions: vec![0],
            },
            report: Report {
                checked_at: 0,
                app_version: VERSION,
                app_build: crate::COLLECTOR_BUILD_ID,
                collector_version: None,
                collector_build: None,
                checks: vec![Check::new("Sessions", Finding::IssuesDetected, None)],
                actions: vec![Action::Fix, Action::Restart],
                guidance: vec![],
                repair: None,
                repair_summary: None,
                summary: Some(Summary {
                    scope: Scope::Global,
                    issue_sessions: 1,
                    fixable_sessions: 0,
                    fixable_system: 0,
                    fixable_total: 0,
                    paused_sessions: 1,
                    failed_sessions: 0,
                    manual_sessions: 0,
                    items: vec![],
                }),
            },
        }
    }

    #[test]
    fn desktop_repair_binds_identity_issue_and_scope_without_system_fallback() {
        let mut i = isolated_inspection();
        let plan = desktop_plan(&i, Action::Fix).unwrap();
        assert_eq!(plan.sessions().collect::<Vec<_>>(), [("Codex", "original")]);
        i.plan.sessions[0] = 1;
        assert!(desktop_plan(&i, Action::Fix).unwrap() != plan);
        i.plan.sessions[0] = 0;
        i.snapshot.sessions[0].progress += 1;
        assert!(desktop_plan(&i, Action::Fix).unwrap() != plan);
        i.plan.sessions.clear();
        assert!(desktop_plan(&i, Action::Fix).is_none());
        i.target.source = Some("Codex".into());
        assert!(desktop_plan(&i, Action::Restart).is_none());
        i.target.session = Some("original".into());
        assert!(desktop_plan(&i, Action::Fix).is_none());
        i.session = Some(i.snapshot.sessions[0].clone());
        assert_eq!(desktop_plan(&i, Action::Fix).unwrap().sessions().count(), 1);
        let group = IssueGroup {
            display_source: Some("private-source".into()),
            component: "Source",
            finding: Finding::Paused,
            count: 1,
            fixable: 0,
        };
        assert!(
            !serde_json::to_string(&group)
                .unwrap()
                .contains("private-source")
        );
        let mut c = Check::new("Source", Finding::Idle, None);
        c.display_source = Some("private-source".into());
        assert!(
            !serde_json::to_string(&c)
                .unwrap()
                .contains("private-source")
        );
    }

    #[test]
    fn deliberate_pause_alone_is_quiet_but_prior_gap_and_failure_stay_visible() {
        for (phase, evidence, issue) in [
            (Phase::Generating, "사용자 관측 중지", None),
            (
                Phase::Generating,
                "observer timed out",
                Some(Finding::Disconnected),
            ),
            (Phase::Failed, "사용자 관측 중지", Some(Finding::Failed)),
        ] {
            let mut i = isolated_inspection();
            i.snapshot.sessions.truncate(1);
            i.snapshot.paused.push("Codex".into());
            let s = &mut i.snapshot.sessions[0];
            s.runs.get_mut("run").unwrap().phase = phase;
            s.marks.push(crate::Mark {
                at: 1,
                phase: Phase::Gap,
                run: String::new(),
                call: String::new(),
                evidence: evidence.into(),
            });
            let (report, _) = desktop_report(i);
            let summary = report.summary.unwrap();
            assert_eq!(summary.issue_sessions, usize::from(issue.is_some()));
            assert_eq!(summary.paused_sessions, 1);
            if let Some(f) = issue {
                assert!(summary.items.iter().any(|item| item.finding == f));
            } else {
                assert_eq!(report.checks[0].finding, Finding::Paused);
            }
        }
    }

    #[test]
    fn scoped_signal_survives_quiet_time_but_not_loss_or_inventory_expiry() {
        let mut i = isolated_inspection();
        let at = 10_000_000;
        let confirmed = at - 120_000;
        let mut live = i.snapshot.sessions.remove(0);
        live.observers.insert("fixture".into(), true);
        live.observed.insert("fixture".into(), confirmed);
        live.observers.insert("lost".into(), false);
        live.observed.insert("lost".into(), at - 1);
        live.observers.insert("future".into(), true);
        live.observed.insert("future".into(), at + 1);
        let check = session_check(&live, true, false, at);
        assert_eq!(
            (check.finding, check.at),
            (Finding::Observing, Some(confirmed))
        );
        assert_eq!(
            session_check(&live, false, false, at).finding,
            Finding::HistoryOnly
        );
        assert_eq!(
            session_check(&live, true, true, at).finding,
            Finding::Paused
        );
        let mut other = live.clone();
        other.id = "still-lost".into();
        for observer in other.observers.values_mut() {
            *observer = false;
        }
        other.observed.clear();
        other.last_confirmed_at = Some(confirmed);
        other.marks.push(crate::Mark {
            phase: Phase::Gap,
            at: confirmed + 1,
            run: String::new(),
            call: String::new(),
            evidence: "lost".into(),
        });
        i.snapshot.sessions = vec![live, other];
        assert_eq!(
            source_check("Codex", None, &i.snapshot, true, at),
            (Finding::Observing, Some(confirmed))
        );
        assert_eq!(
            source_check("Codex", Some("still-lost"), &i.snapshot, true, at),
            (Finding::EventDriven, None)
        );
        let lost = &i.snapshot.sessions[1];
        assert_eq!(session_check(lost, true, true, at).at, None);
        for tick in [at, at + 100_000] {
            let check = session_check(lost, true, false, tick);
            assert_eq!(
                (check.finding, check.at),
                (Finding::Disconnected, Some(confirmed + 1))
            );
        }
        let mut stale = lost.clone();
        stale.observers.insert("local-discovery".into(), true);
        stale.observed.insert("local-discovery".into(), confirmed);
        assert_eq!(
            session_check(&stale, true, false, at).finding,
            Finding::HistoryOnly
        );
        assert_eq!(
            session_check(&Session::default(), true, false, at).finding,
            Finding::NoCoverage
        );
    }

    #[test]
    fn scoped_pause_keeps_the_prior_gap_as_history_only() {
        let mut i = isolated_inspection();
        i.target.source = Some("Codex".into());
        i.target.session = Some("original".into());
        i.snapshot.paused.push("Codex".into());
        i.report.summary.as_mut().unwrap().scope = Scope::Session;
        i.report.checks = vec![
            Check::new("Session", Finding::Disconnected, Some(10)),
            Check::new("History", Finding::GapUnknown, Some(10)),
        ];
        let (report, _) = desktop_report(i);
        assert_eq!(report.checks[0].finding, Finding::Paused);
        assert_eq!(report.checks[1].finding, Finding::GapUnknown);
        assert_eq!(report.checks[1].at, Some(10));
    }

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
        assert_eq!(
            source_check("Codex", None, &snap, true, 100).0,
            Finding::Missing
        );
        snap.services.push(Service {
            source: Some("Codex".into()),
            name: "Codex".into(),
            at: 100,
            discovery: Some(DiscoveryState::Idle),
            connected: false,
            sessions: 0,
        });
        assert_eq!(
            source_check("Codex", None, &snap, true, 101).0,
            Finding::Idle
        );
        snap.services[0].discovery = Some(DiscoveryState::Error);
        assert_eq!(
            source_check("Codex", None, &snap, true, 101).0,
            Finding::AdapterError
        );
        snap.paused.push("Codex".into());
        assert_eq!(
            source_check("Codex", None, &snap, true, 101).0,
            Finding::Paused
        );
        snap.paused.clear();
        assert_eq!(
            source_check("Codex", None, &snap, false, 101).0,
            Finding::HistoryOnly
        );
    }

    #[test]
    fn verified_repair_classification_and_scope_labels() {
        for ok in [
            Finding::NewSignal,
            Finding::RestoredIdle,
            Finding::ConfirmedEnd,
            Finding::Resumed,
            Finding::Registered,
            Finding::FreshCollector,
            Finding::Repaired,
            Finding::PartiallyRepaired,
        ] {
            assert!(ok.is_verified_repair(), "{ok:?} should verify");
        }
        for bad in [
            Finding::NoChange,
            Finding::NotApplicable,
            Finding::ActionFailed,
            Finding::Failed,
            Finding::Mismatch,
            Finding::Offline,
            Finding::Paused,
        ] {
            assert!(!bad.is_verified_repair(), "{bad:?} must not verify");
        }
        assert!(
            Action::Fix
                .label_for_scope(Scope::Session, Locale::Ko)
                .contains("이 세션 복구")
        );
        assert!(
            Action::Fix
                .label_for_scope(Scope::Session, Locale::En)
                .contains("Repair this session")
        );
        assert_eq!(
            Action::Fix.label_for_scope(Scope::Global, Locale::Ko),
            "자동 복구 (Doctor Fix)"
        );
        assert_eq!(
            Action::Fix.label_for_scope(Scope::Source, Locale::En),
            "Doctor Fix"
        );
    }

    #[test]
    fn doctor_labels_cover_all_eight_locales_without_hangul_leaks() {
        let contains_hangul = |s: &str| s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c));
        let data_file_missing = Check {
            component: "Codex",
            finding: Finding::Missing,
            at: None,
            display_source: None,
            data_file: true,
        };
        for loc in Locale::ALL {
            for &finding in Finding::ALL {
                let text = finding.label(loc);
                assert!(!text.trim().is_empty(), "{finding:?} empty in {loc:?}");
                if loc != Locale::Ko {
                    assert!(
                        !contains_hangul(text),
                        "Hangul leaked into {loc:?} for {finding:?}: {text:?}"
                    );
                }
            }
            let df = data_file_missing.label(loc);
            assert!(!df.trim().is_empty());
            if loc != Locale::Ko {
                assert!(!contains_hangul(df), "Hangul leaked into {loc:?}: {df:?}");
            }
            for status in RepairStatus::ALL {
                let text = status.label(loc);
                assert!(!text.trim().is_empty(), "{status:?} empty in {loc:?}");
                if loc != Locale::Ko {
                    assert!(
                        !contains_hangul(text),
                        "Hangul leaked into {loc:?} for {status:?}: {text:?}"
                    );
                }
            }
            for action in Action::ALL {
                for scope in [Scope::Global, Scope::Source, Scope::Session] {
                    let text = action.label_for_scope(scope, loc);
                    assert!(
                        !text.trim().is_empty(),
                        "{action:?}/{scope:?} empty in {loc:?}"
                    );
                    if loc != Locale::Ko {
                        assert!(
                            !contains_hangul(text),
                            "Hangul leaked into {loc:?} for {action:?}/{scope:?}: {text:?}"
                        );
                    }
                }
            }
        }
        // Verify distinct localized Doctor outputs across non-En/Ko languages
        assert_ne!(
            Finding::Disconnected.label(Locale::Ja),
            Finding::Disconnected.label(Locale::En)
        );
        assert_ne!(
            Finding::Disconnected.label(Locale::ZhCn),
            Finding::Disconnected.label(Locale::ZhTw)
        );
        assert_ne!(
            Finding::Disconnected.label(Locale::De),
            Finding::Disconnected.label(Locale::Fr)
        );
        assert_ne!(
            Action::Restart.label(Locale::Es),
            Action::Restart.label(Locale::En)
        );
    }

    #[test]
    fn batch_exit_verdict_requires_verified_evidence_and_preserves_counts() {
        use RepairStatus::{Failed, Fixed, Unchanged};
        let (empty, summary) = BatchRecorder::default().finish(2);
        assert_eq!(empty, Finding::NotApplicable);
        assert_eq!((summary.attempted, summary.remaining_issues), (0, 2));
        let mut batch = BatchRecorder::default();
        batch.record("Orca", Unchanged, Finding::NoChange);
        batch.record("Orca", Unchanged, Finding::NoChange);
        let (unchanged, summary) = batch.finish(2);
        assert_eq!(unchanged, Finding::NoChange);
        assert!(!unchanged.is_verified_repair());
        assert_eq!(
            (
                summary.attempted,
                summary.items.len(),
                summary.items[0].count
            ),
            (2, 1, 2)
        );

        let mut batch = BatchRecorder::default();
        batch.record("Codex", Fixed, Finding::ConfirmedEnd);
        batch.record("Antigravity", Fixed, Finding::RestoredIdle);
        batch.record("Orca", Failed, Finding::Failed);
        batch.record("ChatGPT", Unchanged, Finding::NoChange);
        let (partial, summary) = batch.finish(3);
        assert_eq!(partial, Finding::PartiallyRepaired);
        assert!(partial.is_verified_repair());
        assert_eq!(
            (
                summary.attempted,
                summary.fixed,
                summary.failed,
                summary.unchanged
            ),
            (4, 2, 1, 1)
        );
        assert_eq!(summary.remaining_issues, 3);
    }

    #[test]
    fn offline_chrome_scope_includes_only_recognized_profile_sources() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.sqlite3");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("CREATE TABLE sessions(source TEXT, id TEXT, body TEXT)", [])
            .unwrap();
        for source in ["ChatGPT · 0123abcd", "My private text · 12345678", "Codex"] {
            let session = Session {
                source: source.into(),
                id: "same-id".into(),
                ..Default::default()
            };
            db.execute(
                "INSERT INTO sessions VALUES(?1, ?2, ?3)",
                rusqlite::params![source, session.id, serde_json::to_string(&session).unwrap()],
            )
            .unwrap();
        }
        let snapshot = history(
            &path,
            &Target {
                source: Some("Chrome".into()),
                session: None,
            },
        )
        .unwrap();
        assert_eq!(snapshot.sessions.len(), 1);
        assert_eq!(snapshot.sessions[0].source, "ChatGPT · 0123abcd");
        assert_eq!(public_name("My private text · 12345678"), "Source");
        assert_eq!(public_name(&snapshot.sessions[0].source), "ChatGPT");
    }

    #[test]
    fn terminal_finding_enforces_watermark_future_and_activity_bounds() {
        let mut s = Session {
            source: "Antigravity".into(),
            id: "sess".into(),
            since: 1000,
            progress: 1200,
            agent_state_at: 1100,
            local: Some(crate::telemetry::LocalDetails {
                activity_at: Some(1250),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(
            terminal_finding(&s, Phase::Inactive, 1200, 2000),
            Finding::StaleRecord
        );
        assert_eq!(
            terminal_finding(&s, Phase::Inactive, 1240, 2000),
            Finding::StaleRecord
        );
        assert_eq!(
            terminal_finding(&s, Phase::Inactive, 2001, 2000),
            Finding::StaleRecord
        );
        assert_eq!(
            terminal_finding(&s, Phase::Inactive, 1250, 2000),
            Finding::SessionIdle
        );
        assert_eq!(
            terminal_finding(&s, Phase::Completed, 1500, 2000),
            Finding::Completed
        );
        assert_eq!(
            terminal_finding(&s, Phase::Interrupted, 1500, 2000),
            Finding::Interrupted
        );
        assert_eq!(
            terminal_finding(&s, Phase::Failed, 1500, 2000),
            Finding::Failed
        );
        s.local = None;
        assert_eq!(
            terminal_finding(&s, Phase::Completed, 1201, 2000),
            Finding::Completed
        );
    }

    #[test]
    fn report_json_schema_preserves_legacy_fields_and_redaction() {
        let report = Report {
            checked_at: 1_700_000_000_000,
            app_version: VERSION,
            app_build: crate::COLLECTOR_BUILD_ID,
            collector_version: Some(VERSION.into()),
            collector_build: Some(crate::COLLECTOR_BUILD_ID.into()),
            checks: vec![Check {
                component: "Sessions",
                finding: Finding::IssuesDetected,
                at: None,
                display_source: None,
                data_file: false,
            }],
            actions: vec![Action::Fix],
            guidance: vec![Finding::CheckAccess],
            repair: Some(Finding::PartiallyRepaired),
            summary: Some(Summary {
                scope: Scope::Global,
                issue_sessions: 3,
                fixable_sessions: 1,
                fixable_system: 0,
                fixable_total: 1,
                paused_sessions: 1,
                failed_sessions: 1,
                manual_sessions: 0,
                items: vec![
                    IssueGroup {
                        display_source: None,
                        component: "Codex",
                        finding: Finding::Completed,
                        count: 1,
                        fixable: 1,
                    },
                    IssueGroup {
                        display_source: None,
                        component: "Orca",
                        finding: Finding::Paused,
                        count: 1,
                        fixable: 0,
                    },
                ],
            }),
            repair_summary: Some(RepairSummary {
                attempted: 1,
                fixed: 1,
                unchanged: 0,
                failed: 0,
                remaining_issues: 2,
                items: vec![RepairItem {
                    component: "Codex",
                    status: RepairStatus::Fixed,
                    finding: Finding::ConfirmedEnd,
                    count: 1,
                }],
            }),
        };
        let value = serde_json::to_value(&report).unwrap();
        for key in [
            "checked_at",
            "app_version",
            "app_build",
            "collector_version",
            "collector_build",
            "checks",
            "actions",
            "guidance",
            "repair",
            "summary",
            "repair_summary",
        ] {
            assert!(value.get(key).is_some(), "missing key {key}");
        }
        assert_eq!(value["repair"], "partially_repaired");
        assert_eq!(
            value["checks"][0],
            serde_json::json!({
                "component": "Sessions", "finding": "issues_detected", "at": null
            })
        );
        assert_eq!(value["actions"], serde_json::json!(["fix"]));
        assert_eq!(value["summary"]["scope"], "global");
        assert_eq!(value["summary"]["fixable_total"], 1);
        assert_eq!(value["repair_summary"]["fixed"], 1);
        assert_eq!(value["repair_summary"]["items"][0]["status"], "fixed");
    }
}
