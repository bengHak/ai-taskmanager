//! Immutable, revisioned pages from a single asynchronous offline scan.
mod history;
use super::{REFRESH, Status, dashboard};
use anyhow::{Context, Result, bail, ensure};
use history::{History, Scan, Snapshot};
use serde::{Deserialize, Serialize};
use std::{
    process::Command,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Record {
    pub client: String,
    pub model: String,
    pub provider: String,
    pub session: Option<String>,
    pub project: Option<(String, String)>,
    pub at: Option<i64>,
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    /// Earlier helpers normalized both an absent counter and a measured zero to 0.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub measured_zero_cache_read: bool,
    pub cache_write: i64,
    pub reasoning: Option<i64>,
    pub messages: i64,
    pub cost: Option<f64>,
    pub price: String,
    pub aggregate: bool,
    #[serde(default)]
    pub unknown_requests: bool,
}

/// Only send categories to the desktop, never helper diagnostics, paths or input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    Limit,
    Timeout,
    Invalid,
    Storage,
    Empty,
    Helper,
    Connection,
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "usage collection: {self:?}")
    }
}
impl std::error::Error for Failure {}

impl Failure {
    fn classify(error: &anyhow::Error) -> Self {
        if let Some(failure) = error.downcast_ref::<Self>() {
            *failure
        } else if error.is::<rusqlite::Error>() {
            Self::Storage
        } else {
            Self::Helper
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Page {
    pub status: Status,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<Failure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    profile: Option<String>,
    #[serde(default)]
    pub cleared: bool,
    pub revision: Option<i64>,
    pub total: usize,
    pub rows: Vec<Record>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_revision: Option<i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReportRequest {
    pub query: dashboard::Query,
    pub timezone: String,
}

struct State {
    last_attempt: Option<Instant>,
    status: Status,
    good: Option<(i64, Snapshot)>,
    content_revision: Option<i64>,
    failure: Option<Failure>,
    refresh_pending: bool,
    cleared: bool,
}

type SidecarCallback = Arc<dyn Fn(&std::path::Path) + Send + Sync>;

#[derive(Clone)]
pub struct Collector {
    binary: Option<std::path::PathBuf>,
    state: Arc<Mutex<State>>,
    on_sidecar: Option<SidecarCallback>,
    persistent: bool,
    index: Arc<Mutex<Option<Arc<dashboard::Index>>>>,
}

impl Default for Collector {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Collector {
    fn new(on_sidecar: Option<SidecarCallback>) -> Self {
        let legacy = super::Collector::new();
        let path = legacy.binary.map(|p| {
            p.with_file_name(format!("aitm-usage-events{}", std::env::consts::EXE_SUFFIX))
        });
        Self {
            binary: path.filter(|p| p.is_file()),
            state: Arc::new(Mutex::new(State {
                last_attempt: None,
                good: None,
                status: legacy.state.lock().unwrap().status,
                content_revision: None,
                failure: None,
                refresh_pending: false,
                cleared: false,
            })),
            on_sidecar,
            persistent: false,
            index: Default::default(),
        }
    }

    pub fn with_workspace_sync(
        callback: impl Fn(&std::path::Path) + Send + Sync + 'static,
    ) -> Self {
        let mut this = Self::new(Some(Arc::new(callback)));
        this.persistent = true;
        this
    }

    pub fn clear_history(&self) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        ensure!(
            self.persistent && state.status != Status::Scanning,
            "wait for the current usage scan to finish before clearing history"
        );
        let revision = History::open()?.clear()?;
        state.good = Some((revision, Snapshot::default()));
        state.content_revision = Some(revision);
        state.cleared = true;
        state.failure = None;
        if state.status != Status::Disabled {
            state.status = Status::Ready;
        }
        *self.index.lock().unwrap() = None;
        Ok(())
    }

    /// An opt-in desktop client can restore directly from this profile. Do not
    /// deserialize all of SQLite under the IPC deadline on a cold daemon.
    pub fn saved_page(&self, known: Option<i64>) -> Option<Page> {
        let state = self.state.lock().unwrap();
        if !self.persistent
            || state.status == Status::Disabled
            || self.binary.is_none()
            || state.last_attempt.is_some()
            || state.good.is_some()
        {
            return None;
        }
        let history = History::open().ok()?;
        let revision = history.revision().ok()??;
        if history.cleared().ok()? {
            return None;
        }
        let stale = recent_attempt(revision, chrono::Utc::now().timestamp_millis()).is_none();
        // Once the desktop has the saved report, its next poll starts the
        // regular background scan if due. Concurrent polls share that scan.
        if stale && known.is_some() {
            return None;
        }
        Some(Page {
            status: if stale {
                Status::Scanning
            } else {
                Status::Ready
            },
            revision: Some(revision),
            content_revision: Some(revision),
            profile: Some(History::profile()),
            failure: None,
            cleared: false,
            rows: Vec::new(),
            total: 0,
            report: None,
        })
    }

    pub fn page(&self, offset: usize, known_revision: Option<i64>, refresh: bool) -> Page {
        self.request(offset, known_revision, refresh, None, false)
    }

    pub fn request(
        &self,
        offset: usize,
        known_revision: Option<i64>,
        refresh: bool,
        report: Option<Box<ReportRequest>>,
        content_only: bool,
    ) -> Page {
        let on_sidecar = self.on_sidecar.clone();
        let persistent = self.persistent;
        let shared = self.state.clone();
        let query = report
            .filter(|_| offset == 0)
            .and_then(|req| Some((req.timezone.parse::<chrono_tz::Tz>().ok()?, req.query)));
        self.page_with_scan(
            offset,
            known_revision,
            refresh,
            content_only,
            query,
            move |path| {
                if persistent {
                    let base = shared.lock().unwrap().good.clone();
                    return History::open()?.scan(path, on_sidecar.as_ref().unwrap(), base);
                }
                Ok(Scan {
                    revision: chrono::Utc::now().timestamp_millis(),
                    records: Some(scan_with_sidecar(path, on_sidecar.as_deref())?.into()),
                })
            },
        )
    }

    fn page_with_scan(
        &self,
        offset: usize,
        known_revision: Option<i64>,
        refresh: bool,
        content_only: bool,
        query: Option<(chrono_tz::Tz, dashboard::Query)>,
        collect: impl FnMut(&std::path::Path) -> Result<Scan> + Send + 'static,
    ) -> Page {
        let (status, good, content_revision, failure, cleared) = {
            let mut state = self.state.lock().unwrap();
            if self.persistent
                && state.status != Status::Disabled
                && state.last_attempt.is_none()
                && state.good.is_none()
            {
                match History::open().and_then(|h| {
                    state.cleared = h.cleared()?;
                    h.revision()?.map(|rev| Ok((rev, h.records()?))).transpose()
                }) {
                    Ok(good) => {
                        state.failure = None;
                        state.content_revision = good.as_ref().map(|(rev, _)| *rev);
                        state.good = good;
                        if state.cleared {
                            state.status = Status::Ready;
                        } else if let Some(rev) = state.content_revision
                            && self.binary.is_some()
                            && let Some(at) =
                                recent_attempt(rev, chrono::Utc::now().timestamp_millis())
                        {
                            state.last_attempt = Some(at);
                            state.status = Status::Ready;
                        }
                    }
                    Err(_) => {
                        state.status = Status::Failed;
                        state.failure = Some(Failure::Storage);
                    }
                }
            }
            let restore_failed = state.good.is_none()
                && state.failure == Some(Failure::Storage)
                && state.last_attempt.is_none();
            if state.status == Status::Scanning {
                state.refresh_pending |= refresh;
            } else if !restore_failed
                && let Some(binary) = &self.binary
                && (refresh
                    || !state.cleared && state.last_attempt.is_none_or(|t| t.elapsed() >= REFRESH))
            {
                state.status = Status::Scanning;
                state.failure = None;
                state.last_attempt = Some(Instant::now());
                let shared = self.state.clone();
                let path = binary.clone();
                let mut collect = collect;
                std::thread::spawn(move || run_scans(&shared, || collect(&path)));
            }
            (
                state.status,
                state.good.clone(),
                state.content_revision,
                state.failure,
                state.cleared,
            )
        };
        let mut page = Page {
            status,
            failure,
            cleared,
            profile: (self.persistent && content_only).then(History::profile),
            revision: None,
            total: 0,
            rows: vec![],
            report: None,
            content_revision,
        };
        if let Some((revision, snapshot)) = good {
            let rows = snapshot.rows;
            if let Some((zone, query)) = query {
                let index = {
                    let mut slot = self.index.lock().unwrap();
                    if slot
                        .as_ref()
                        .is_none_or(|i| i.timezone != zone || !i.uses(&rows))
                    {
                        *slot = Some(Arc::new(dashboard::Index::shared(
                            rows,
                            zone,
                            Arc::default(),
                        )));
                    }
                    slot.as_ref().unwrap().clone()
                };
                page.revision = Some(revision);
                page.total = 0;
                page.report = serde_json::to_value(
                    index.report(&query, chrono::Utc::now().with_timezone(&zone).date_naive()),
                )
                .ok();
                return page;
            }
            page.revision = Some(revision);
            page.total = rows.len();
            if content_only && known_revision.is_some() && known_revision == content_revision {
                page.total = 0;
            } else if known_revision != Some(revision) {
                page.rows = rows
                    [offset.min(rows.len())..offset.saturating_add(2048).min(rows.len())]
                    .to_vec();
            }
        }
        page
    }
}

// Persisted successful collection time also bounds automatic checks across
// restarts. Never defer a first scan or an explicit refresh.
fn recent_attempt(revision: i64, now: i64) -> Option<Instant> {
    let age = Duration::from_millis(now.checked_sub(revision)?.try_into().ok()?);
    (age < REFRESH)
        .then(|| Instant::now().checked_sub(age))
        .flatten()
}

fn run_scans(shared: &Mutex<State>, mut collect: impl FnMut() -> Result<Scan>) {
    loop {
        let result = collect();
        let mut state = shared.lock().unwrap();
        state.failure = result.as_ref().err().map(Failure::classify);
        let status = match result {
            Ok(scan) => {
                state.cleared = false;
                let revision = state
                    .good
                    .as_ref()
                    .map_or(scan.revision, |(old, _)| scan.revision.max(old + 1));
                if let Some(records) = scan.records {
                    state.content_revision = Some(revision);
                    state.good = Some((revision, records));
                } else if let Some((at, _)) = &mut state.good {
                    *at = revision;
                }
                Status::Ready
            }
            Err(_) => Status::Failed,
        };
        if !std::mem::take(&mut state.refresh_pending) {
            state.status = status;
            return;
        }
        // Keep Scanning across the handoff so requests cannot start a competing helper.
        state.last_attempt = Some(Instant::now());
    }
}

fn helper(path: &std::path::Path) -> Command {
    let mut command = Command::new(path);
    if let Some(home) = std::env::var_os("AITM_TOKSCALE_HOME") {
        let config = if cfg!(windows) {
            "AppData/Roaming/tokscale"
        } else {
            ".config/tokscale"
        };
        command.env(
            "TOKSCALE_CONFIG_DIR",
            std::path::Path::new(&home).join(config),
        );
    }
    command
}

fn scan_with_sidecar(
    path: &std::path::Path,
    on_sidecar: Option<&(dyn Fn(&std::path::Path) + Send + Sync)>,
) -> Result<Vec<Record>> {
    scan_until_with_sidecar(path, Instant::now() + super::TIMEOUT, on_sidecar)
}

fn scan_until_with_sidecar(
    path: &std::path::Path,
    deadline: Instant,
    on_sidecar: Option<&(dyn Fn(&std::path::Path) + Send + Sync)>,
) -> Result<Vec<Record>> {
    let mut command = helper(path);
    let sidecar_file = if on_sidecar.is_some() {
        tempfile::NamedTempFile::new().ok()
    } else {
        None
    };
    if let Some(temp) = &sidecar_file {
        command.env("AITM_WORKSPACE_SIDECAR", temp.path());
    }
    let bytes = super::run_until(command, deadline)?;
    if let (Some(cb), Some(temp)) = (on_sidecar, &sidecar_file) {
        cb(temp.path());
    }
    let mut lines = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty());
    ensure!(
        lines.next() == Some(b"AITM usage events 1 / Tokscale 4.23.1".as_slice()),
        "unsupported usage events format"
    );
    lines
        .map(|line| serde_json::from_slice(line).map_err(Into::into))
        .collect()
}

/// Download one generation on a background thread. A changed generation
/// between pages discards the unfinished download.
pub fn read_snapshot(
    known: Option<i64>,
    refresh: bool,
    local: &Collector,
    week: Option<(chrono_tz::Tz, chrono::NaiveDate)>,
) -> Result<(Page, bool, Option<dashboard::Report>)> {
    let mut overview = None;
    let (page, fallback) = collect_pages(
        known,
        refresh,
        |offset, known, refresh| {
            let mut page = remote_page(offset, known, refresh, None, true)?;
            if let Some(first) = &mut page
                && let Some(profile) = &first.profile
            {
                ensure!(*profile == History::profile(), Failure::Connection);
                // A matching daemon has authorized this profile and generation.
                // Read a single SQLite snapshot instead of encoding every event
                // twice and opening hundreds of short-lived IPC connections.
                if offset == 0
                    && !first.cleared
                    && let Some(revision) = first.revision
                    && first.content_revision != known
                    && (first.total == 0 || first.total > first.rows.len())
                {
                    let history = History::reader(profile);
                    if let Some((zone, day)) = week
                        && let Ok(h) = &history
                        && let Ok(report) = h.week(revision, zone, day)
                    {
                        overview = Some(report);
                        first.rows.clear();
                        first.total = 0;
                        return Ok(page);
                    }
                    match history.and_then(|h| h.read_generation(revision, first.total)) {
                        Ok(rows) => {
                            first.total = rows.len();
                            first.rows = rows;
                        }
                        // Re-read through the normal daemon path if the store
                        // is unavailable or a newer generation won the race.
                        Err(_) if first.total == 0 => {
                            return remote_page(0, None, false, None, false);
                        }
                        Err(_) => {}
                    }
                }
            }
            Ok(page)
        },
        |offset, known, force| local.page(offset, known, force),
    )?;
    Ok((page, fallback, overview))
}

fn remote_page(
    offset: usize,
    known_revision: Option<i64>,
    refresh: bool,
    report: Option<ReportRequest>,
    content_only: bool,
) -> Result<Option<Page>> {
    crate::ipc::send(crate::ipc::Request::UsageEvents {
        offset,
        known_revision,
        refresh,
        report: report.map(Box::new),
        content_only,
        prefer_saved: content_only && offset == 0 && !refresh,
    })
    .map(|reply| reply.usage_events)
}

fn compatible_page(page: Result<Option<Page>>) -> Result<Option<Page>> {
    match page {
        Err(err) if err.to_string().contains("unknown variant `usage_events`") => Ok(None),
        result => result,
    }
}

/// A single CLI invocation owns its fallback collector. Keep it alive until the
/// bounded helper scan completes, then read every page from that generation.
pub(super) fn cli_snapshot(refresh: bool, report: Option<ReportRequest>) -> Result<(Page, bool)> {
    cli_snapshot_with_sidecar(refresh, None, report)
}

pub(super) fn cli_snapshot_with_sidecar(
    refresh: bool,
    on_sidecar: Option<SidecarCallback>,
    report: Option<ReportRequest>,
) -> Result<(Page, bool)> {
    let local = Collector::new(on_sidecar);
    collect_pages(
        None,
        refresh,
        |offset, known, refresh| remote_page(offset, known, refresh, report.clone(), false),
        |offset, known, force| {
            let mut page = local.page(offset, known, force);
            while page.status == Status::Scanning && page.revision.is_none() {
                std::thread::sleep(Duration::from_millis(30));
                page = local.page(offset, known, false);
            }
            page
        },
    )
}

pub(super) fn cli_wait_snapshot(
    wait: Duration,
    report: Option<ReportRequest>,
) -> Result<(Page, bool)> {
    cli_wait_snapshot_with_sidecar(wait, None, report)
}

pub(super) fn cli_wait_snapshot_with_sidecar(
    wait: Duration,
    on_sidecar: Option<SidecarCallback>,
    report: Option<ReportRequest>,
) -> Result<(Page, bool)> {
    let deadline = Instant::now() + wait;
    // A blocked local socket must not extend the command's wait, including
    // Windows named pipes, which do not support blocking I/O timeouts.
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(wait_snapshot(deadline, |offset, refresh| {
            remote_page(
                offset,
                None,
                refresh,
                if offset == 0 { report.clone() } else { None },
                false,
            )
        }));
    });
    let remote = match receive.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(result) => result?,
        Err(mpsc::RecvTimeoutError::Timeout) => bail!("usage refresh timed out"),
        Err(mpsc::RecvTimeoutError::Disconnected) => bail!("usage refresh IPC worker stopped"),
    };
    let result = match remote {
        Some(page) => Ok((page, false)),
        None => local_wait_snapshot(deadline, on_sidecar.as_deref()).map(|page| (page, true)),
    };
    ensure!(Instant::now() < deadline, "usage refresh timed out");
    result
}

fn local_wait_snapshot(
    deadline: Instant,
    on_sidecar: Option<&(dyn Fn(&std::path::Path) + Send + Sync)>,
) -> Result<Page> {
    let path = Collector::default()
        .binary
        .context("local usage collection is unavailable")?;
    // A one-shot fallback has no previous revision and owns the helper.
    let rows = scan_until_with_sidecar(&path, deadline, on_sidecar)
        .context("local usage refresh failed")?;
    Ok(Page {
        status: Status::Ready,
        failure: None,
        profile: None,
        cleared: false,
        revision: Some(chrono::Utc::now().timestamp_millis()),
        total: rows.len(),
        rows,
        content_revision: None,
        report: None,
    })
}

fn wait_snapshot(
    deadline: Instant,
    mut remote: impl FnMut(usize, bool) -> Result<Option<Page>>,
) -> Result<Option<Page>> {
    // An offset beyond the end asks for metadata without transferring any rows.
    const STATUS_OFFSET: usize = usize::MAX;
    let mut request = |offset, refresh| {
        ensure!(Instant::now() < deadline, "usage refresh timed out");
        remote(offset, refresh)
    };
    let Some(mut status) = compatible_page(request(STATUS_OFFSET, true))
        .context("cannot request usage refresh from the collector")?
    else {
        return Ok(None);
    };
    let baseline = status.revision;
    let mut read = |offset| {
        request(offset, false)
            .context("cannot read usage collection from the collector")?
            .context("missing usage events")
    };
    loop {
        match status.status {
            Status::Failed => bail!("usage refresh failed"),
            Status::Disabled | Status::Unavailable => bail!("usage collection is unavailable"),
            Status::Ready if status.revision > baseline => {
                let mut first = read(0)?;
                if first.revision == status.revision {
                    // The status request confirmed this revision before another scan could start.
                    first.status = Status::Ready;
                    if let Some(page) = download_pages(first, &mut read)? {
                        return Ok(Some(page));
                    }
                }
            }
            Status::Ready | Status::Scanning => {}
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "usage refresh timed out");
        std::thread::sleep(remaining.min(Duration::from_millis(50)));
        status = read(STATUS_OFFSET)?;
    }
}

fn collect_pages(
    known: Option<i64>,
    refresh: bool,
    mut remote: impl FnMut(usize, Option<i64>, bool) -> Result<Option<Page>>,
    mut local: impl FnMut(usize, Option<i64>, bool) -> Page,
) -> Result<(Page, bool)> {
    let (page, fallback) = match compatible_page(remote(0, known, refresh))? {
        Some(page) => (page, false),
        None => (local(0, known, refresh), true),
    };
    if page.revision == known {
        return Ok((page, fallback));
    }
    let page = download_pages(page, |offset| {
        if fallback {
            Ok(local(offset, None, false))
        } else {
            remote(offset, None, false)?.context("missing usage events")
        }
    })?
    .context("usage collection changed during transfer")?;
    Ok((page, fallback))
}

fn download_pages(
    mut page: Page,
    mut read: impl FnMut(usize) -> Result<Page>,
) -> Result<Option<Page>> {
    while page.rows.len() < page.total {
        let next = read(page.rows.len())?;
        if next.revision != page.revision || next.total != page.total || next.rows.is_empty() {
            return Ok(None);
        }
        page.rows.extend(next.rows);
    }
    Ok((page.rows.len() == page.total).then_some(page))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn overlapping_refreshes_coalesce_and_survive_failure() {
        let timeout = Duration::from_secs(5);
        for (refresh, first_fails) in [(false, false), (true, false), (true, true)] {
            let collector = Collector {
                binary: Some("unused-in-test".into()),
                state: Arc::new(Mutex::new(State {
                    last_attempt: None,
                    status: Status::Ready,
                    good: Some((1, vec![record(183)].into())),
                    content_revision: None,
                    failure: None,
                    refresh_pending: false,
                    cleared: false,
                })),
                on_sidecar: None,
                persistent: false,
                index: Default::default(),
            };
            let (started_tx, started) = mpsc::channel();
            let (finish, finish_rx) = mpsc::channel::<Result<Vec<Record>>>();
            let initial = collector.page_with_scan(0, None, true, false, None, move |_| {
                started_tx.send(()).unwrap();
                finish_rx
                    .recv_timeout(timeout)
                    .unwrap()
                    .map(|records: Vec<Record>| Scan {
                        revision: 2,
                        records: Some(records.into()),
                    })
            });
            assert_eq!(initial.status, Status::Scanning);
            started.recv_timeout(timeout).unwrap();

            for explicit in [false, refresh, false, refresh, refresh] {
                let page = collector.page_with_scan(0, None, explicit, false, None, |_| {
                    panic!("a separate worker started during an active scan")
                });
                assert_eq!(page.status, Status::Scanning);
                assert_eq!(page.revision, Some(1));
                assert_eq!(page.rows[0].input, 183);
            }
            finish
                .send(if first_fails {
                    Err(anyhow::anyhow!("first scan failed"))
                } else {
                    Ok(vec![record(392)])
                })
                .unwrap();

            if refresh {
                started.recv_timeout(timeout).unwrap();
                let during_trailing = collector.page(0, None, false);
                assert_eq!(during_trailing.status, Status::Scanning);
                if first_fails {
                    assert_eq!(during_trailing.revision, Some(1));
                    assert_eq!(during_trailing.rows[0].input, 183);
                } else {
                    assert!(during_trailing.revision > Some(1));
                    assert_eq!(during_trailing.rows[0].input, 392);
                }
                finish.send(Ok(vec![record(496)])).unwrap();
            }

            let deadline = Instant::now() + timeout;
            let final_page = loop {
                let page = collector.page(0, None, false);
                if page.status != Status::Scanning {
                    break page;
                }
                assert!(Instant::now() < deadline, "unexpected additional scan");
                std::thread::sleep(Duration::from_millis(1));
            };
            assert_eq!(final_page.status, Status::Ready);
            assert!(final_page.revision > Some(1));
            assert_eq!(final_page.rows[0].input, if refresh { 496 } else { 392 });
        }
    }

    fn record(input: i64) -> Record {
        Record {
            input,
            ..Record::default()
        }
    }

    fn page(rev: i64, total: usize) -> Page {
        Page {
            status: Status::Ready,
            failure: None,
            profile: None,
            cleared: false,
            revision: Some(rev),
            total,
            rows: vec![Record::default()],
            report: None,
            content_revision: None,
        }
    }
    #[test]
    fn unchanged_check_reuses_the_dashboard_and_skips_desktop_pages() {
        let collector = Collector::default();
        {
            let mut state = collector.state.lock().unwrap();
            state.status = Status::Ready;
            state.last_attempt = Some(Instant::now());
            state.good = Some((1, vec![record(123)].into()));
            state.content_revision = Some(1);
        }
        let report = || {
            collector.request(
                0,
                None,
                false,
                Some(Box::new(ReportRequest {
                    query: dashboard::Query {
                        period: dashboard::Period::All,
                        ..Default::default()
                    },
                    timezone: "Asia/Seoul".into(),
                })),
                false,
            )
        };
        let first = report();
        assert_eq!(first.report.as_ref().unwrap()["summary"]["tokens"], 123);
        let cached = collector.index.lock().unwrap().clone().unwrap();
        run_scans(&collector.state, || {
            Ok(Scan {
                revision: 2,
                records: None,
            })
        });
        let checked = report();
        assert_eq!(checked.revision, Some(2));
        assert_eq!(checked.report, first.report);
        assert!(Arc::ptr_eq(
            &cached,
            collector.index.lock().unwrap().as_ref().unwrap()
        ));
        let desktop = collector.request(0, Some(1), false, None, true);
        assert_eq!(desktop.content_revision, Some(1));
        assert_eq!(desktop.total, 0);
        assert!(desktop.rows.is_empty());
        // A legacy client still requests ordinary pages by collection time.
        assert_eq!(collector.page(0, Some(1), false).rows[0].input, 123);
    }

    #[test]
    fn old_daemon_and_absent_extension_use_local_collector() {
        for missing in [true, false] {
            let (p, fallback) = collect_pages(
                None,
                false,
                |_, _, _| {
                    if missing {
                        Ok(None)
                    } else {
                        anyhow::bail!("unknown variant `usage_events`")
                    }
                },
                |_, _, _| page(1, 1),
            )
            .unwrap();
            assert!(fallback);
            assert_eq!(p.rows.len(), 1);
        }
    }
    #[test]
    fn immutable_page_generation_cannot_mix_two_scans() {
        let r = collect_pages(
            None,
            false,
            |offset, _, _| Ok(Some(page(if offset == 0 { 1 } else { 2 }, 2))),
            |_, _, _| panic!(),
        );
        assert!(r.is_err());
        let (r, local) = collect_pages(
            None,
            false,
            |_, _, _| Ok(Some(page(3, 2))),
            |_, _, _| panic!(),
        )
        .unwrap();
        assert!(!local);
        assert_eq!(r.rows.len(), 2);
    }

    #[test]
    fn wait_follows_the_queued_scan_and_restarts_a_changed_download() {
        let status = usize::MAX;
        let mut first = page(1, 1);
        first.status = Status::Scanning;
        let mut handoff = page(2, 1);
        handoff.status = Status::Scanning;
        let mut requests = [
            (status, true, first),
            (status, false, handoff),
            (status, false, page(3, 2)),
            (0, false, page(3, 2)),
            (1, false, page(4, 2)),
            (status, false, page(4, 2)),
            (0, false, page(4, 2)),
            (1, false, page(4, 2)),
        ]
        .into_iter();
        let snapshot = wait_snapshot(
            Instant::now() + Duration::from_secs(5),
            |offset, refresh| {
                let (expected_offset, expected_refresh, reply) = requests.next().unwrap();
                assert_eq!((offset, refresh), (expected_offset, expected_refresh));
                Ok(Some(reply))
            },
        )
        .unwrap()
        .unwrap();
        assert!(requests.next().is_none());
        assert_eq!(snapshot.status, Status::Ready);
        assert_eq!(snapshot.revision, Some(4));
        assert_eq!(snapshot.rows.len(), 2);
    }

    #[test]
    fn wait_supports_legacy_replies_but_surfaces_unavailable_collection() {
        for missing in [true, false] {
            let result = wait_snapshot(Instant::now() + Duration::from_secs(5), |_, refresh| {
                assert!(refresh);
                if missing {
                    Ok(None)
                } else {
                    bail!("unknown variant `usage_events`");
                }
            })
            .unwrap();
            assert!(result.is_none());
        }
        let error = wait_snapshot(Instant::now() + Duration::from_secs(5), |_, _| {
            let mut reply = page(1, 1);
            reply.status = Status::Unavailable;
            Ok(Some(reply))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "usage collection is unavailable");
    }

    #[test]
    fn restart_only_defers_a_recent_success() {
        assert!(recent_attempt(1, 300_000).is_some());
        assert!(recent_attempt(1, 300_001).is_none());
        assert!(recent_attempt(3, 2).is_none());
        assert!(recent_attempt(i64::MIN, i64::MAX).is_none());
    }
}
