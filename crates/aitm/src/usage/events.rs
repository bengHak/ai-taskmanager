//! Immutable, revisioned pages from a single asynchronous offline scan.
use super::{REFRESH, Status};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    process::Command,
    sync::{Arc, Mutex},
    time::Instant,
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
}

#[derive(Clone)]
pub struct Collector {
    binary: Option<std::path::PathBuf>,
    state: Arc<Mutex<State>>,
}

impl Default for Collector {
    fn default() -> Self {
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
            })),
        }
    }
}

impl Collector {
    pub fn page(&self, offset: usize, known_revision: Option<i64>, refresh: bool) -> Page {
        let (status, good) = {
            let mut state = self.state.lock().unwrap();
            if let Some(binary) = &self.binary
                && state.status != Status::Scanning
                && (refresh || state.last_attempt.is_none_or(|t| t.elapsed() >= REFRESH))
            {
                state.status = Status::Scanning;
                state.last_attempt = Some(Instant::now());
                let shared = self.state.clone();
                let path = binary.clone();
                std::thread::spawn(move || {
                    let result = scan(&path);
                    let mut state = shared.lock().unwrap();
                    match result {
                        Ok(records) => {
                            let now = chrono::Utc::now().timestamp_millis();
                            let revision =
                                state.good.as_ref().map_or(now, |(old, _)| now.max(old + 1));
                            state.good = Some((revision, Arc::new(records)));
                            state.status = Status::Ready;
                        }
                        Err(_) => state.status = Status::Failed,
                    }
                });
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

fn scan(path: &std::path::Path) -> Result<Vec<Record>> {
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
    let bytes = super::run(command)?;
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

/// A single CLI invocation owns its fallback collector. Keep it alive until the
/// bounded helper scan completes, then read every page from that generation.
pub(super) fn cli_snapshot(refresh: bool) -> Result<(Page, bool)> {
    let local = Collector::default();
    collect_pages(None, refresh, remote_page, |offset, known, force| {
        let mut page = local.page(offset, known, force);
        while page.status == Status::Scanning && page.revision.is_none() {
            std::thread::sleep(std::time::Duration::from_millis(30));
            page = local.page(offset, known, false);
        }
        page
    })
}

fn collect_pages(
    known: Option<i64>,
    refresh: bool,
    mut remote: impl FnMut(usize, Option<i64>, bool) -> Result<Option<Page>>,
    mut local: impl FnMut(usize, Option<i64>, bool) -> Page,
) -> Result<(Page, bool)> {
    let (mut page, fallback) = match remote(0, known, refresh) {
        Ok(Some(page)) => (page, false),
        Ok(None) => (local(0, known, refresh), true),
        Err(err) if err.to_string().contains("unknown variant `usage_events`") => {
            (local(0, known, refresh), true)
        }
        Err(err) => return Err(err),
    };
    if page.revision != known {
        while page.rows.len() < page.total {
            let offset = page.rows.len();
            let next = if fallback {
                local(offset, None, false)
            } else {
                remote(offset, None, false)?
                    .ok_or_else(|| anyhow::anyhow!("missing usage events"))?
            };
            ensure!(
                next.revision == page.revision && next.total == page.total && !next.rows.is_empty(),
                "usage collection changed during transfer"
            );
            page.rows.extend(next.rows);
        }
    }
    Ok((page, fallback))
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
