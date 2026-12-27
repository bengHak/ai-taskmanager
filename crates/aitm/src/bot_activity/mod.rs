//! Metadata-only bot projections. Sources own their IDs; an item, worker, and
//! conversation are different objects even when a provider uses the same string.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
};
mod hermes;
mod orca;
pub use orca::open_chat;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Platform {
    Orca,
    Hermes,
}
impl Platform {
    pub fn name(self) -> &'static str {
        match self {
            Self::Orca => "Orca",
            Self::Hermes => "Hermes",
        }
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum State {
    Running,
    NeedsYou,
    Waiting,
    Planned,
    Done,
    Failed,
    Stopped,
    Ended,
    #[default]
    Unknown,
}
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub tokens: Option<i64>,
    pub actual: Option<f64>,
    pub estimate: Option<f64>,
}
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub task_id: Option<String>,
    pub run_id: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    pub session: Option<String>,
    /// Further sessions explicitly admitted to this same ledger execution.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_sessions: Vec<String>,
    pub state: State,
    pub start: i64,
    pub end: Option<i64>,
    pub usage: Usage,
}
impl Run {
    // Old caches may carry an admission request ID on a session. Only the
    // execution table produces an execution/ key and its matching run ID.
    pub fn is_ledger_execution(&self) -> bool {
        self.run_id
            .as_deref()
            .is_some_and(|id| !id.is_empty() && self.id.strip_prefix("execution/") == Some(id))
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    #[default]
    Item,
    Worker,
    Session,
    Delegation,
    Cron,
    Kanban,
}
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub kind: Kind,
    // Titles are display-only. Never persist source text, questions, messages or command output.
    #[serde(skip)]
    pub title: String,
    pub number: Option<u64>,
    pub state: State,
    pub start: i64,
    pub at: i64,
    pub end: Option<i64>,
    pub chat: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    pub session: Option<String>,
    pub from_bot: Option<String>,
    pub parent: Option<String>,
    pub revision: Option<u64>,
    pub next: Option<i64>,
    pub runs: Vec<Run>,
    #[serde(default)]
    pub changes: Vec<(i64, State)>,
}
impl Task {
    pub fn cron_counts(&self) -> (usize, usize) {
        let executions = self.runs.iter().filter(|r| r.is_ledger_execution()).count();
        (executions, self.runs.len() - executions)
    }
    pub fn running(&self) -> bool {
        self.state == State::Running || self.runs.iter().any(|r| r.state == State::Running)
    }
    pub fn needs_you(&self) -> bool {
        self.state == State::NeedsYou || self.runs.iter().any(|r| r.state == State::NeedsYou)
    }
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Assignment {
    #[default]
    Assigned,
    Unassigned,
    Unresolved,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bot {
    #[serde(default)]
    pub assignment: Assignment,
    pub key: String,
    pub id: String,
    pub name: String,
    pub platform: Platform,
    pub tasks: Vec<Task>,
    pub chats: usize,
    pub paused: bool,
}
impl Bot {
    fn new(platform: Platform, scope: &str, id: &str, name: &str) -> Self {
        Self {
            assignment: Assignment::Assigned,
            key: format!("{}:{scope}:{id}", platform.name()),
            id: id.into(),
            name: name.into(),
            platform,
            tasks: Vec::new(),
            chats: 0,
            paused: false,
        }
    }
    fn sort(&mut self) {
        for t in &mut self.tasks {
            t.runs.sort_by(|a, b| {
                b.end
                    .unwrap_or(b.start)
                    .cmp(&a.end.unwrap_or(a.start))
                    .then(a.id.cmp(&b.id))
            });
        }
        self.tasks
            .sort_by(|a, b| b.at.cmp(&a.at).then(a.id.cmp(&b.id)));
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub bots: Vec<Bot>,
    pub checked: i64,
    #[serde(skip)]
    pub online: bool,
}
fn scope(p: &Path) -> String {
    let root = p.canonicalize().unwrap_or_else(|_| p.into());
    let host = sysinfo::System::host_name().unwrap_or_default();
    crate::workspace::sha256_hex(&format!("{host}\0{}", root.to_string_lossy()))
}
fn label(text: &str) -> String {
    // The inspector needs the full title, including an unbroken identifier.
    // Task::title is display-only and skipped when serializing the cache.
    text.chars().filter(|c| !c.is_control()).collect()
}
fn millis(s: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(s)
        .ok()
        .map(|x| x.timestamp_millis())
}
fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub struct Collector {
    platform: Platform,
    root: PathBuf,
    scope: String,
    file: PathBuf,
    previous: Arc<Snapshot>,
    fingerprint: Option<String>,
    history_cursor: usize,
}
impl Collector {
    pub fn local(platform: Platform) -> Option<Self> {
        let root = match platform {
            Platform::Orca => crate::discovery::default_orca_domain_db()?
                .parent()?
                .to_owned(),
            Platform::Hermes => crate::discovery::default_hermes_home()?,
        };
        let root = if platform == Platform::Hermes
            && root
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|x| x == "profiles")
        {
            root.parent()?.parent()?.to_path_buf()
        } else {
            root
        };
        let scope = scope(&root);
        let (file, previous) = load_cache(&crate::ipc::dir().ok()?, platform, &scope);
        Some(Self {
            platform,
            root,
            scope,
            file,
            previous: Arc::new(previous),
            fingerprint: None,
            history_cursor: 0,
        })
    }
    pub fn cached(&self) -> Arc<Snapshot> {
        self.previous.clone()
    }
    pub fn refresh(&mut self) -> Arc<Snapshot> {
        let result = match self.platform {
            Platform::Orca => {
                orca::read(&self.scope, &self.previous.bots, &mut self.history_cursor)
            }
            Platform::Hermes => hermes::read(&self.root, &self.scope),
        };
        self.publish(result)
    }
    // Publish only complete reads. A transient failure never closes a run.
    fn publish(&mut self, result: Result<Vec<Bot>>) -> Arc<Snapshot> {
        match result {
            Ok(mut bots) => {
                for b in &mut bots {
                    b.sort();
                    // Keep transitions observed across refreshes, never invent an intermediate state.
                    let prior = self
                        .previous
                        .bots
                        .iter()
                        .find(|a| a.key == b.key)
                        .into_iter()
                        .flat_map(|a| &a.tasks)
                        .map(|t| (&t.id, t))
                        .collect::<BTreeMap<_, _>>();
                    for t in &mut b.tasks {
                        if let Some(prev) = prior.get(&t.id) {
                            if t.revision
                                .zip(prev.revision)
                                .is_some_and(|(new, old)| new < old)
                            {
                                *t = (*prev).clone();
                                continue;
                            }
                            t.changes.clone_from(&prev.changes);
                        }
                        if t.changes.last().is_none_or(|(_, state)| *state != t.state) {
                            t.changes.push((now(), t.state));
                            if t.changes.len() > 32 {
                                t.changes.remove(0);
                            }
                        }
                    }
                }
                let snap = Snapshot {
                    checked: now(),
                    bots,
                    online: true,
                };
                if let Ok(data) = serde_json::to_string(&snap.bots) {
                    let hash = crate::workspace::sha256_hex(&data);
                    if self.fingerprint.as_ref() != Some(&hash) && save(&self.file, &snap).is_ok() {
                        self.fingerprint = Some(hash);
                    }
                }
                if self.previous.online && self.previous.bots == snap.bots {
                    Arc::make_mut(&mut self.previous).checked = snap.checked;
                } else {
                    self.previous = Arc::new(snap);
                }
            }
            Err(_) => {
                if self.previous.online {
                    Arc::make_mut(&mut self.previous).online = false;
                }
            }
        }
        self.cached()
    }
}
fn load_cache(dir: &Path, platform: Platform, scope: &str) -> (PathBuf, Snapshot) {
    let load = |file: &Path| -> Option<Snapshot> {
        serde_json::from_reader(std::fs::File::open(file).ok()?).ok()
    };
    let old = dir.join(format!("bots-v1-{}-{scope}.json", platform.name()));
    if platform != Platform::Orca {
        let snap = load(&old).unwrap_or_default();
        return (old, snap);
    }
    let file = dir.join(format!("bots-v2-Orca-{scope}.json"));
    let snap = load(&file).unwrap_or_else(|| {
        // v1 did not record whether an item link described its successor.
        // Preserve the item history and original refs, but do not replay
        // unverified state, times or session links before the first refresh.
        let mut snap = load(&old).unwrap_or_default();
        for t in snap.bots.iter_mut().flat_map(|b| &mut b.tasks) {
            if t.kind == Kind::Item {
                for r in &mut t.runs {
                    *r = Run {
                        id: std::mem::take(&mut r.id),
                        ..Default::default()
                    };
                }
            }
        }
        snap
    });
    (file, snap)
}
fn save(file: &Path, snap: &Snapshot) -> Result<()> {
    let mut tmp = tempfile::NamedTempFile::new_in(file.parent().context("cache directory")?)?;
    serde_json::to_writer(&mut tmp, snap)?;
    tmp.persist(file)?;
    Ok(())
}
#[cfg(test)]
mod tests;
