//! Immutable, revisioned pages from a single asynchronous offline scan.
use super::{REFRESH, Status};
use anyhow::{Context, Result, bail, ensure};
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
    pub cache_write: i64,
    pub reasoning: Option<i64>,
    pub messages: i64,
    pub cost: Option<f64>,
    pub price: String,
    pub aggregate: bool,
    #[serde(default)]
    pub unknown_requests: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Page {
    pub status: Status,
    pub revision: Option<i64>,
    pub total: usize,
    pub rows: Vec<Record>,
}

struct State {
    last_attempt: Option<Instant>,
    status: Status,
    good: Option<(i64, Arc<Vec<Record>>)>,
    refresh_pending: bool,
}

type SidecarCallback = Arc<dyn Fn(&std::path::Path) + Send + Sync>;

#[derive(Clone)]
pub struct Collector {
    binary: Option<std::path::PathBuf>,
    state: Arc<Mutex<State>>,
    on_sidecar: Option<SidecarCallback>,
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
                refresh_pending: false,
            })),
            on_sidecar,
        }
    }

    pub fn with_workspace_sync(
        callback: impl Fn(&std::path::Path) + Send + Sync + 'static,
    ) -> Self {
        Self::new(Some(Arc::new(callback)))
    }

    pub fn page(&self, offset: usize, known_revision: Option<i64>, refresh: bool) -> Page {
        let on_sidecar = self.on_sidecar.clone();
        self.page_with_scan(offset, known_revision, refresh, move |path| {
            scan_with_sidecar(path, on_sidecar.as_deref())
        })
    }

    fn page_with_scan(
        &self,
        offset: usize,
        known_revision: Option<i64>,
        refresh: bool,
        collect: impl FnMut(&std::path::Path) -> Result<Vec<Record>> + Send + 'static,
    ) -> Page {
        let (status, good) = {
            let mut state = self.state.lock().unwrap();
            if state.status == Status::Scanning {
                state.refresh_pending |= refresh;
            } else if let Some(binary) = &self.binary
                && (refresh || state.last_attempt.is_none_or(|t| t.elapsed() >= REFRESH))
            {
                state.status = Status::Scanning;
                state.last_attempt = Some(Instant::now());
                let shared = self.state.clone();
                let path = binary.clone();
                let mut collect = collect;
                std::thread::spawn(move || run_scans(&shared, || collect(&path)));
            }
            (state.status, state.good.clone())
        };
        let mut page = Page {
            status,
            revision: None,
            total: 0,
            rows: vec![],
        };
        if let Some((revision, rows)) = good {
            page.revision = Some(revision);
            page.total = rows.len();
            if known_revision != Some(revision) {
                page.rows = rows
                    [offset.min(rows.len())..offset.saturating_add(2048).min(rows.len())]
                    .to_vec();
            }
        }
        page
    }
}

fn run_scans(shared: &Mutex<State>, mut collect: impl FnMut() -> Result<Vec<Record>>) {
    loop {
        let result = collect();
        let mut state = shared.lock().unwrap();
        let status = match result {
            Ok(records) => {
                let now = chrono::Utc::now().timestamp_millis();
                let revision = state.good.as_ref().map_or(now, |(old, _)| now.max(old + 1));
                state.good = Some((revision, Arc::new(records)));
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
pub fn read_snapshot(known: Option<i64>, refresh: bool, local: &Collector) -> Result<(Page, bool)> {
    collect_pages(known, refresh, remote_page, |offset, known, force| {
        local.page(offset, known, force)
    })
}

fn remote_page(offset: usize, known_revision: Option<i64>, refresh: bool) -> Result<Option<Page>> {
    crate::ipc::send(crate::ipc::Request::UsageEvents {
        offset,
        known_revision,
        refresh,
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
pub(super) fn cli_snapshot(refresh: bool) -> Result<(Page, bool)> {
    cli_snapshot_with_sidecar(refresh, None)
}

pub(super) fn cli_snapshot_with_sidecar(
    refresh: bool,
    on_sidecar: Option<SidecarCallback>,
) -> Result<(Page, bool)> {
    let local = Collector::new(on_sidecar);
    collect_pages(None, refresh, remote_page, |offset, known, force| {
        let mut page = local.page(offset, known, force);
        while page.status == Status::Scanning && page.revision.is_none() {
            std::thread::sleep(Duration::from_millis(30));
            page = local.page(offset, known, false);
        }
        page
    })
}

pub(super) fn cli_wait_snapshot(wait: Duration) -> Result<(Page, bool)> {
    cli_wait_snapshot_with_sidecar(wait, None)
}

pub(super) fn cli_wait_snapshot_with_sidecar(
    wait: Duration,
    on_sidecar: Option<SidecarCallback>,
) -> Result<(Page, bool)> {
    let deadline = Instant::now() + wait;
    // A blocked local socket must not extend the command's wait, including
    // Windows named pipes, which do not support blocking I/O timeouts.
    let (send, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = send.send(wait_snapshot(deadline, |offset, refresh| {
            remote_page(offset, None, refresh)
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
        revision: Some(chrono::Utc::now().timestamp_millis()),
        total: rows.len(),
        rows,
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
                    good: Some((1, Arc::new(vec![record(183)]))),
                    refresh_pending: false,
                })),
                on_sidecar: None,
            };
            let (started_tx, started) = mpsc::channel();
            let (finish, finish_rx) = mpsc::channel();
            let initial = collector.page_with_scan(0, None, true, move |_| {
                started_tx.send(()).unwrap();
                finish_rx.recv_timeout(timeout).unwrap()
            });
            assert_eq!(initial.status, Status::Scanning);
            started.recv_timeout(timeout).unwrap();

            for explicit in [false, refresh, false, refresh, refresh] {
                let page = collector.page_with_scan(0, None, explicit, |_| {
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
            revision: Some(rev),
            total,
            rows: vec![Record::default()],
        }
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
}
