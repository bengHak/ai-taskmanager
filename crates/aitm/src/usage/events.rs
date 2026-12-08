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
    let request = |offset, known_revision, force| -> Result<(Page, bool)> {
        match crate::ipc::send(crate::ipc::Request::UsageEvents {
            offset,
            known_revision,
            refresh: force,
        }) {
            Ok(reply) => Ok((
                reply
                    .usage_events
                    .ok_or_else(|| anyhow::anyhow!("missing usage events"))?,
                false,
            )),
            Err(err) if err.to_string().contains("unknown variant `usage_events`") => {
                Ok((local.page(offset, known_revision, force), true))
            }
            Err(err) => Err(err),
        }
    };
    let (mut page, fallback) = request(0, known, refresh)?;
    if page.revision != known {
        while page.rows.len() < page.total {
            let offset = page.rows.len();
            let next = if fallback {
                local.page(offset, None, false)
            } else {
                request(offset, None, false)?.0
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
