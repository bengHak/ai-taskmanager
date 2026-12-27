//! Read the bundled Tokscale CLI's local, offline usage report on demand.
pub mod dashboard;
pub mod events;
pub mod quota_attribution;
pub mod quota_history;
pub mod subscriptions;

use crate::monitor_clients::catalog as clients;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const GROUP: &str = "client,session,model";
const PAGE_SIZE: usize = 50;
const REFRESH: Duration = Duration::from_secs(300);
const TIMEOUT: Duration = Duration::from_secs(90);
const OUTPUT_LIMIT: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Query {
    pub client: Option<String>,
    pub search: String,
    pub page: usize,
    pub refresh: bool,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Amounts {
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    pub reasoning: i64,
    pub message_count: i64,
    pub cost: f64,
}

impl Amounts {
    pub fn total(self) -> i64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_read)
            .saturating_add(self.cache_write)
            .saturating_add(self.reasoning)
    }

    fn add(&mut self, other: Self) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.reasoning = self.reasoning.saturating_add(other.reasoning);
        self.message_count = self.message_count.saturating_add(other.message_count);
        self.cost += other.cost;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub client: String,
    pub session_id: Option<String>,
    pub model: String,
    pub provider: String,
    #[serde(flatten)]
    pub amounts: Amounts,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Client {
    pub id: String,
    pub label: String,
    pub rows: usize,
    pub amounts: Amounts,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Disabled,
    Unavailable,
    Scanning,
    Ready,
    Failed,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Page {
    pub status: Status,
    pub updated_at: Option<i64>,
    pub supported: usize,
    pub summary: Amounts,
    pub client_label: Option<String>,
    pub clients: Vec<Client>,
    pub entries: Vec<Entry>,
    pub page: usize,
    pub pages: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    group_by: String,
    entries: Vec<Entry>,
}

struct Data {
    clients: BTreeMap<String, Client>,
    entries: BTreeMap<String, Vec<Entry>>,
    summary: Amounts,
    updated_at: i64,
}

impl Data {
    fn new(report: Report) -> Result<Self> {
        ensure!(report.group_by == GROUP, "invalid Tokscale report grouping");
        let mut data = Self {
            clients: clients()
                .iter()
                .map(|(id, label)| {
                    (
                        id.clone(),
                        Client {
                            id: id.clone(),
                            label: label.clone(),
                            rows: 0,
                            amounts: Amounts::default(),
                        },
                    )
                })
                .collect(),
            entries: BTreeMap::new(),
            summary: Amounts::default(),
            updated_at: chrono::Utc::now().timestamp_millis(),
        };
        for mut entry in report.entries {
            if entry.session_id.as_ref().is_some_and(|id| id.is_empty()) {
                entry.session_id = None;
            }
            let client = data
                .clients
                .entry(entry.client.clone())
                .or_insert_with(|| Client {
                    id: entry.client.clone(),
                    label: entry.client.clone(),
                    rows: 0,
                    amounts: Amounts::default(),
                });
            client.rows += 1;
            client.amounts.add(entry.amounts);
            data.summary.add(entry.amounts);
            data.entries
                .entry(entry.client.clone())
                .or_default()
                .push(entry);
        }
        for entries in data.entries.values_mut() {
            entries.sort_by(|a, b| {
                b.amounts
                    .total()
                    .cmp(&a.amounts.total())
                    .then_with(|| b.amounts.cost.total_cmp(&a.amounts.cost))
            });
        }
        Ok(data)
    }

    fn fill(&self, query: &Query, page: &mut Page) {
        page.updated_at = Some(self.updated_at);
        let search = query.search.trim().to_lowercase();
        if let Some(id) = &query.client {
            let Some(client) = self.clients.get(id) else {
                return;
            };
            page.client_label = Some(client.label.clone());
            page.summary = client.amounts;
            let entries: Vec<_> = self
                .entries
                .get(id)
                .into_iter()
                .flatten()
                .filter(|entry| {
                    search.is_empty()
                        || [
                            Some(entry.model.as_str()),
                            Some(entry.provider.as_str()),
                            entry.session_id.as_deref(),
                        ]
                        .into_iter()
                        .flatten()
                        .any(|value| crate::contains_lowercase(value, &search))
                })
                .collect();
            page.pages = entries.len().div_ceil(PAGE_SIZE);
            page.page = query.page.min(page.pages.saturating_sub(1));
            page.entries = entries
                .into_iter()
                .skip(page.page * PAGE_SIZE)
                .take(PAGE_SIZE)
                .cloned()
                .collect();
        } else {
            page.summary = self.summary;
            page.clients = self
                .clients
                .values()
                .filter(|client| {
                    if search.is_empty() {
                        client.rows > 0
                    } else {
                        crate::contains_lowercase(&client.label, &search)
                            || client.id.contains(&search)
                    }
                })
                .cloned()
                .collect();
            page.clients.sort_by(|a, b| {
                b.amounts
                    .total()
                    .cmp(&a.amounts.total())
                    .then_with(|| b.amounts.cost.total_cmp(&a.amounts.cost))
                    .then_with(|| a.label.cmp(&b.label))
            });
        }
    }
}

struct State {
    status: Status,
    scan_started: Option<Instant>,
    data: Option<Arc<Data>>,
}

#[derive(Clone)]
pub struct Collector {
    binary: Option<PathBuf>,
    state: Arc<Mutex<State>>,
}

impl Collector {
    pub fn new() -> Self {
        let disabled = match std::env::var_os("AITM_TOKSCALE").as_deref() {
            Some(value) if value == "1" => false,
            Some(value) if value == "0" => true,
            _ => std::env::var_os("AITM_AUTO_DISCOVERY").as_deref() == Some(OsStr::new("0")),
        };
        let binary = (!disabled).then(locate).flatten();
        let status = if disabled {
            Status::Disabled
        } else {
            Status::Unavailable
        };
        Self {
            binary,
            state: Arc::new(Mutex::new(State {
                status,
                scan_started: None,
                data: None,
            })),
        }
    }

    pub fn page(&self, query: Query) -> Page {
        let (status, data) = {
            let mut state = self.state.lock().unwrap();
            if state.status != Status::Scanning
                && (query.refresh || state.scan_started.is_none_or(|at| at.elapsed() >= REFRESH))
                && let Some(binary) = &self.binary
            {
                state.status = Status::Scanning;
                state.scan_started = Some(Instant::now());
                let state = self.state.clone();
                let binary = binary.clone();
                thread::spawn(move || {
                    let result = scan(&binary);
                    let mut state = state.lock().unwrap();
                    match result {
                        Ok(data) => {
                            state.data = Some(Arc::new(data));
                            state.status = Status::Ready;
                        }
                        Err(error) => {
                            eprintln!("Tokscale usage: {error}");
                            state.status = Status::Failed;
                        }
                    }
                });
            }
            (state.status, state.data.clone())
        };
        let mut page = Page {
            status,
            updated_at: None,
            supported: clients().len(),
            summary: Amounts::default(),
            client_label: None,
            clients: vec![],
            entries: vec![],
            page: 0,
            pages: 0,
        };
        if let Some(data) = data {
            data.fill(&query, &mut page);
        }
        page
    }
}

impl Default for Collector {
    fn default() -> Self {
        Self::new()
    }
}

/// The older report needs the Tokscale binary but not the event adapter.
pub fn legacy_helper_available() -> bool {
    locate().is_some()
}

fn locate() -> Option<PathBuf> {
    let binary = match std::env::var_os("AITM_TOKSCALE_BIN") {
        Some(path) => PathBuf::from(path),
        None => std::env::current_exe()
            .ok()?
            .with_file_name(format!("tokscale{}", std::env::consts::EXE_SUFFIX)),
    };
    let binary = std::path::absolute(binary).ok()?;
    binary.is_file().then_some(binary)
}

fn scan(binary: &Path) -> Result<Data> {
    let mut command = Command::new(binary);
    command
        .args([
            "--offline",
            "models",
            "--json",
            "--group-by",
            GROUP,
            "--client",
        ])
        .arg(clients().keys().cloned().collect::<Vec<_>>().join(","));
    if let Some(home) = std::env::var_os("AITM_TOKSCALE_HOME") {
        command.arg("--home").arg(home);
    }
    Data::new(serde_json::from_slice(&run(command)?).context("invalid Tokscale JSON report")?)
}

fn run(command: Command) -> Result<Vec<u8>> {
    run_until(command, Instant::now() + TIMEOUT)
}

fn run_until(command: Command, deadline: Instant) -> Result<Vec<u8>> {
    run_projected(command, deadline, |reader| {
        let mut bytes = Vec::new();
        reader.take(OUTPUT_LIMIT + 1).read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() as u64 <= OUTPUT_LIMIT,
            "Tokscale report exceeds the size limit"
        );
        Ok(bytes)
    })
}

fn run_projected<T: Send + 'static>(
    mut command: Command,
    deadline: Instant,
    project: impl FnOnce(&mut dyn Read) -> Result<T> + Send + 'static,
) -> Result<T> {
    let deadline = deadline.min(Instant::now() + TIMEOUT);
    ensure!(Instant::now() < deadline, "Tokscale scan timed out");
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn().context("cannot start Tokscale")?;
    let mut stdout = child.stdout.take().expect("piped Tokscale stdout");
    let (send, output) = mpsc::channel();
    thread::spawn(move || {
        // Buffered reports and framed event streams enforce their own bounds.
        let _ = send.send(project(&mut stdout));
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(50)),
                );
            }
            result => {
                let _ = child.kill();
                let _ = child.wait();
                result.context("cannot wait for Tokscale")?;
                anyhow::bail!(events::Failure::Timeout);
            }
        }
    };
    let result = output
        .recv_timeout(deadline.saturating_duration_since(Instant::now()))
        .context(events::Failure::Timeout)?;
    // A rejected frame can close the pipe before the producer finishes.
    if let Err(e) = &result
        && e.is::<events::Failure>()
    {
        return result;
    }
    ensure!(status.success(), "Tokscale exited with {status}");
    result
}
