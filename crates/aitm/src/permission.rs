//! A synchronous Claude Code hook. No request or decision goes through the
//! collector's general-purpose Request/Reply API. One pipe owns one answer.
use crate::{Phase, ProcessKey, Session, ipc};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    os::unix::{
        fs::MetadataExt,
        io::AsRawFd,
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const SOURCE: &str = "Claude Code";
const WAIT: Duration = Duration::from_secs(20);
const HELLO: Duration = Duration::from_secs(2);
const LIMIT: u64 = 16384;

fn sibling(name: &str) -> Result<PathBuf> {
    Ok(std::env::current_exe()?
        .with_file_name(name)
        .canonicalize()?)
}
fn profile() -> Result<PathBuf> {
    let dir = ipc::dir()?;
    ensure!(dir.is_absolute());
    Ok(dir.join("claude-permissions.json"))
}
fn quote(path: &Path) -> Result<String> {
    let path = path.to_str().context("non-UTF8 path")?;
    ensure!(!path.chars().any(|ch| ch.is_control() || matches!(ch, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')));
    Ok(format!("'{}'", path.replace('\'', "'\\''")))
}
pub fn launch_command() -> Result<String> {
    Ok(format!("claude --settings {}", quote(&profile()?)?))
}
fn settings() -> Result<Vec<u8>> {
    let command = sibling("aitm")?;
    Ok(serde_json::to_vec_pretty(&serde_json::json!({
        "hooks":{"PermissionRequest":[{"matcher":"^(Read|Bash)$",
            "hooks":[{"type":"command","command":command,"args":["permission-claude"],"timeout":25}]}]}
    }))?)
}

fn matches_file(path: &Path, expected: &[u8]) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == expected.len() as u64)
        && fs::read(path).is_ok_and(|v| v == expected)
}
pub fn enabled() -> bool {
    profile().is_ok_and(|p| p.exists() && settings().is_ok_and(|v| matches_file(&p, &v)))
}
/// A dedicated --settings overlay never rewrites user/project settings, even
/// if an editor changed them concurrently. Do not replace an edited overlay.
pub fn configure(on: bool) -> Result<()> {
    let path = profile()?;
    let expected = settings()?;
    if matches_file(&path, &expected) {
        if !on {
            fs::remove_file(path)?;
        }
    } else if on {
        let mut file = tempfile::NamedTempFile::new_in(ipc::dir()?)?;
        file.write_all(&expected)?;
        file.persist_noclobber(path)?;
    } else {
        ensure!(!path.try_exists()?);
    }
    Ok(())
}

#[derive(Deserialize)]
struct Input {
    session_id: String,
    cwd: String,
    permission_mode: String,
    hook_event_name: String,
    tool_name: String,
    tool_input: Arguments,
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    mcp_server: Option<serde::de::IgnoredAny>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    file_path: Option<String>,
    command: Option<String>,
    description: Option<serde::de::IgnoredAny>,
}

#[derive(Serialize, Deserialize)]
pub struct Target {
    pub session: String,
    pub project: String,
    pub tool: String,
    pub action: String,
    pub process: ProcessKey,
    binding: Option<Binding>,
    pub id: Uuid,
}

fn simple_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    path.starts_with('/')
        && path.len() <= 132
        && path.split('/').skip(1).all(|part| {
            !part.is_empty()
                && part.len() <= 48
                && !part.starts_with('.')
                && part
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
        && ![
            "secret",
            "token",
            "credential",
            "password",
            "private_key",
            "api_key",
            "apikey",
            "sk-",
            "sk_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "passwd",
            "auth_key",
            "private-key",
            "hf_",
            "npm_",
            "asia",
            "id_rsa",
            "id_ed25519",
            "ghp_",
            "bearer",
            "akia",
            "eyj",
            "github_pat_",
            "xox",
            "glpat-",
            "aiza",
            "xai-",
        ]
        .iter()
        .any(|v| lower.contains(v))
}

fn parse(bytes: &[u8], process: ProcessKey) -> Result<Target> {
    ensure!(bytes.len() <= LIMIT as usize);
    let input: Input = serde_json::from_slice(bytes)?;
    ensure!(
        input.hook_event_name == "PermissionRequest"
            && input.permission_mode == "default"
            && input.agent_id.is_none()
            && input.mcp_server.is_none()
            && simple_path(&input.cwd)
            && Uuid::parse_str(&input.session_id)?.to_string() == input.session_id
    );
    let args = input.tool_input;
    let action = match (input.tool_name.as_str(), args.file_path, args.command) {
        ("Read", Some(path), None)
            if args.description.is_none()
                && simple_path(&path)
                && [
                    ".rs", ".md", ".py", ".js", ".ts", ".go", ".java", ".cpp", ".swift", ".css",
                    ".html", ".txt",
                ]
                .iter()
                .any(|ext| path.ends_with(ext)) =>
        {
            path
        }
        ("Bash", None, Some(cmd))
            if matches!(
                cmd.as_str(),
                "pwd"
                    | "ls"
                    | "ls -la"
                    | "git status"
                    | "git status --short"
                    | "git diff --stat"
                    | "git diff --name-only"
                    | "git branch --show-current"
            ) =>
        {
            cmd
        }
        _ => anyhow::bail!("unsupported request"),
    };
    Ok(Target {
        session: input.session_id,
        project: input.cwd,
        tool: input.tool_name,
        action,
        process,
        binding: None,
        id: Uuid::new_v4(),
    })
}

#[derive(Serialize, Deserialize, PartialEq)]
enum Binding {
    Hook(String, i64),
    Discovered(i64, Option<i64>),
    Native(i64, i64, i64),
}

impl Target {
    // Discovery records the process on LocalDetails. Hook-only tracking
    // puts it on Session. Never infer an association from a label or a path.
    fn binding(&self, s: &Session) -> Option<Binding> {
        if s.source != SOURCE
            || s.id != self.session
            || !s.connected()
            || s.parent_id().is_some()
            || s.local
                .as_ref()
                .and_then(|d| d.project.as_deref())
                .is_some_and(|p| p != self.project)
        {
            return None;
        }
        if let Some(process) = s.process {
            let (id, r) = s.current_run()?;
            if process != self.process
                || !matches!(
                    r.phase,
                    Phase::Submitted
                        | Phase::Generating
                        | Phase::Active
                        | Phase::Tool
                        | Phase::Waiting
                )
            {
                return None;
            }
            return Some(Binding::Hook(id.clone(), r.at));
        }
        let local = s.local.as_ref()?;
        (s.observers.get("local-discovery") == Some(&true)
            && local.process == Some(self.process)
            && local.project.as_deref() == Some(self.project.as_str())
            && matches!(
                s.agent_state,
                Some(
                    crate::AgentState::Working
                        | crate::AgentState::Waiting
                        | crate::AgentState::Blocked
                )
            ))
        .then_some(Binding::Discovered(s.agent_state_at, local.activity_at))
    }
    // Claude may ask before discovery sees a file handle. Only a new session
    // with an independent live CLI registration can use a transient desktop row.
    // This private file is corroboration, never a source of decision authority.
    fn registration(&self) -> Result<Binding> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Registration {
            pid: u32,
            session_id: String,
            cwd: String,
            kind: String,
            entrypoint: String,
            started_at: i64,
            prompted_at: i64,
            status: String,
            status_updated_at: i64,
            waiting_for: String,
        }
        let config = std::env::var_os("CLAUDE_CONFIG_DIR")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".claude")))
            .context("missing profile")?;
        ensure!(config.is_absolute());
        let path = config
            .join("sessions")
            .join(format!("{}.json", self.process.pid));
        let meta = fs::symlink_metadata(&path)?;
        ensure!(meta.is_file() && meta.len() <= LIMIT);
        let reg: Registration = serde_json::from_reader(fs::File::open(path)?.take(LIMIT + 1))?;
        ensure!(
            reg.pid == self.process.pid
                && reg.session_id == self.session
                && reg.cwd == self.project
                && reg.kind == "interactive"
                && reg.entrypoint == "cli"
                && reg.started_at > 0
                && reg.prompted_at >= reg.started_at
                && reg.status == "waiting"
                && reg.waiting_for == "permission prompt"
                && reg.status_updated_at >= reg.prompted_at
        );
        Ok(Binding::Native(
            reg.started_at,
            reg.prompted_at,
            reg.status_updated_at,
        ))
    }
    pub fn transient_session(&self) -> Option<Session> {
        let Some(Binding::Native(_, at, _)) = self.binding else {
            return None;
        };
        let mut s = Session {
            source: SOURCE.into(),
            id: self.session.clone(),
            last: at,
            since: at,
            local: Some(crate::telemetry::LocalDetails {
                project: Some(self.project.clone()),
                process: Some(self.process),
                ..Default::default()
            }),
            agent_state: Some(crate::AgentState::Waiting),
            agent_state_at: at,
            ..Default::default()
        };
        s.runs.insert(
            "live-permission".into(),
            crate::Run {
                phase: Phase::Waiting,
                at,
                waiting_reason: Some("approval".into()),
                ..Default::default()
            },
        );
        s.observers.insert("live-permission".into(), true);
        s.observed.insert("live-permission".into(), at);
        Some(s)
    }
    pub fn matches(&self, session: &Session) -> bool {
        if let Some(Binding::Native(_, at, _)) = self.binding {
            return session.id == self.session
                && session.source == SOURCE
                && session.observers.get("live-permission") == Some(&true)
                && session.agent_state_at == at
                && session.local.as_ref().is_some_and(|l| {
                    l.process == Some(self.process) && l.project.as_deref() == Some(&self.project)
                });
        }
        self.binding.is_some() && self.binding(session) == self.binding
    }
    fn verify(&self, key: &str) -> Result<Binding> {
        let dir = ipc::dir()?;
        ensure!(
            enabled()
                && !dir.join("hide-tool-targets").try_exists()?
                && !dir.join("hide-prompt-preview").try_exists()?
        );
        let reply = ipc::send(ipc::Request::Snapshot)?;
        ensure!(
            reply.collector_build.as_deref() == Some(crate::COLLECTOR_BUILD_ID)
                && reply.collector_version.as_deref() == Some(env!("CARGO_PKG_VERSION"))
                && fs::read_to_string(dir.join("ipc.key"))? == key
        );
        let snapshot = reply.snapshot.context("offline")?;
        ensure!(!snapshot.paused.iter().any(|s| s == SOURCE));
        let binding = match snapshot
            .sessions
            .iter()
            .find(|s| s.source == SOURCE && s.id == self.session)
        {
            Some(s) => self.binding(s).context("inactive")?,
            None => self.registration()?,
        };
        ensure!(self.binding.as_ref().is_none_or(|old| old == &binding));
        Ok(binding)
    }
}

// Check both ends. The ipc.key grants no decision API, even to a local
// snapshot reader. The CLI only accepts a reply on this same connection from
// its installed desktop sibling. No reply is stored for a second connection.
fn peer(stream: &UnixStream, name: &str) -> Result<()> {
    let mut pid: libc::pid_t = 0;
    let mut len = std::mem::size_of_val(&pid) as libc::socklen_t;
    // SAFETY: LOCAL_PEERPID writes one pid_t to this live, connected descriptor.
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        )
    };
    ensure!(result == 0 && pid > 1 && len as usize == std::mem::size_of_val(&pid));
    let mut sys = sysinfo::System::new();
    let pid = sysinfo::Pid::from_u32(pid as u32);
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[pid]), true);
    ensure!(sys.process(pid).and_then(|p| p.exe()) == Some(sibling(name)?.as_path()));
    Ok(())
}
fn endpoint() -> Result<PathBuf> {
    let dir = ipc::dir()?;
    let meta = fs::metadata(&dir)?;
    ensure!(meta.is_dir() && meta.mode() & 0o077 == 0);
    // Keep the address under Darwin's socket length limit for long AITM_HOME paths.
    let root = PathBuf::from(format!("/tmp/aitm-{}", meta.uid()));
    use std::os::unix::fs::DirBuilderExt;
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(&root) {
        ensure!(e.kind() == io::ErrorKind::AlreadyExists);
    }
    let owner = fs::symlink_metadata(&root)?;
    ensure!(owner.is_dir() && owner.uid() == meta.uid() && owner.mode() & 0o077 == 0);
    Ok(root.join(format!("permission-{:x}-{:x}.sock", meta.dev(), meta.ino())))
}
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Allow,
    Deny,
    Original,
}
#[derive(Serialize, Deserialize)]
struct Offer {
    key: String,
    target: Target,
}
#[derive(Serialize, Deserialize)]
struct Answer {
    id: Uuid,
    choice: Choice,
}

// Validate the live guest, never a file at a path supplied by the request.
// The direct child relationship must still hold after Security.framework returns.
fn verify_publisher(pid: u32) -> Result<()> {
    use security_framework::os::macos::code_signing::{
        Flags, GuestAttributes, SecCode, SecRequirement,
    };
    let mut attributes = GuestAttributes::new();
    attributes.set_pid(pid.try_into()?);
    let guest = SecCode::copy_guest_with_attribues(None, &attributes, Flags::NONE)?;
    let rule: SecRequirement = r#"anchor apple generic and identifier "com.anthropic.claude-code" and certificate leaf[subject.OU] = "Q6L2SF6YDW" and certificate leaf[field.1.2.840.113635.100.6.1.13] exists"#.parse()?;
    guest.check_validity(Flags::NONE, &rule)?;
    Ok(())
}

fn parent() -> Result<ProcessKey> {
    // The native installer can use a versioned executable behind a symlink.
    // SAFETY: getppid has no preconditions.
    let parent_pid = unsafe { libc::getppid() };
    ensure!(parent_pid > 1);
    let pid = sysinfo::Pid::from_u32(parent_pid as u32);
    let mut sys = sysinfo::System::new();
    sys.refresh_processes_specifics(
        sysinfo::ProcessesToUpdate::Some(&[pid]),
        true,
        sysinfo::ProcessRefreshKind::nothing().with_cmd(sysinfo::UpdateKind::Always),
    );
    let proc = sys.process(pid).context("parent gone")?;
    let args = proc.cmd();
    ensure!(args.len() == 3 && args[1] == "--settings" && args[2] == profile()?);
    let process = ProcessKey {
        pid: pid.as_u32(),
        start: proc.start_time(),
    };
    ensure!(process.start > 0);
    verify_publisher(process.pid)?;
    // SAFETY: getppid has no preconditions. An exited parent cannot reparent
    // this child to a new process with its previous PID.
    ensure!(unsafe { libc::getppid() } == parent_pid);
    Ok(process)
}
pub fn run_hook() {
    // Empty stdout (exit 0) always returns control to the native prompt.
    let _ = exchange();
}
fn exchange() -> Result<()> {
    let start = Instant::now();
    let wall = std::time::SystemTime::now();
    if !enabled() {
        return Ok(());
    }
    let mut stream = UnixStream::connect(endpoint()?)?;
    stream.set_read_timeout(Some(HELLO))?;
    stream.set_write_timeout(Some(HELLO))?;
    peer(&stream, "aitm-desktop")?;
    let mut bytes = Vec::new();
    io::stdin().take(LIMIT + 1).read_to_end(&mut bytes)?;
    let mut target = parse(&bytes, parent()?)?;
    drop(bytes);
    let key = fs::read_to_string(ipc::dir()?.join("ipc.key"))?;
    // A client can publish the waiting state just after spawning its hook.
    let generation = loop {
        if let Ok(value) = target.registration() {
            break value;
        }
        ensure!(start.elapsed() < Duration::from_millis(600));
        thread::sleep(Duration::from_millis(30));
    };
    target.binding = Some(target.verify(&key)?);
    let offer = Offer { key, target };
    ensure!(start.elapsed() < HELLO);
    ipc::write_json(&mut stream, &offer)?;
    let accepted: Uuid = ipc::read_json(&stream, 128)?;
    ensure!(accepted == offer.target.id);
    ipc::write_json(&mut stream, &accepted)?;
    // A closed output pipe or an exited parent withdraws the offer even
    // before a decision. No signal or synthetic input is sent to the client.
    loop {
        let mut fds = [
            libc::pollfd {
                fd: stream.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: libc::STDOUT_FILENO,
                events: 0,
                revents: 0,
            },
        ];
        // SAFETY: poll borrows both live descriptors for this call.
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), 2, 150) };
        ensure!(
            ready >= 0 && fds[1].revents == 0 && start.elapsed() < WAIT && wall.elapsed()? < WAIT
        );
        // SAFETY: getppid has no preconditions.
        ensure!(unsafe { libc::getppid() } as u32 == offer.target.process.pid);
        if ready > 0 {
            break;
        }
    }
    let answer: Answer = ipc::read_json(&stream, 256)?;
    ensure!(answer.id == accepted && answer.choice != Choice::Original);
    offer.target.verify(&offer.key)?;
    ensure!(parent()? == offer.target.process && start.elapsed() < WAIT && wall.elapsed()? < WAIT);
    ensure!(offer.target.registration()? == generation);
    let behavior = if answer.choice == Choice::Allow {
        "allow"
    } else {
        "deny"
    };
    ipc::write_json(
        &mut io::stdout().lock(),
        &serde_json::json!({
            "hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":behavior}}
        }),
    )?;
    ipc::write_json(&mut stream, &accepted)
}

pub struct Pending {
    pub target: Target,
    expires: Instant,
    live: Arc<AtomicBool>,
    presented: mpsc::SyncSender<()>,
    respond: mpsc::SyncSender<Choice>,
}
impl Pending {
    pub fn present(&self) -> bool {
        self.presented.try_send(()).is_ok()
    }
    pub fn heartbeat(&self) {
        let _ = self.presented.try_send(());
    }
    pub fn remaining(&self) -> u64 {
        if !self.live.load(Ordering::Acquire) {
            return 0;
        }
        self.expires
            .saturating_duration_since(Instant::now())
            .as_secs()
    }
    pub fn respond(self, choice: Choice) {
        if self.remaining() > 0 {
            let _ = self.respond.try_send(choice);
        }
    }
}

pub enum Event {
    Pending(Pending),
    Closed(Uuid, bool),
}
pub struct Inbox {
    events: mpsc::Receiver<Event>,
    alive: Arc<AtomicBool>,
    path: PathBuf,
    _lock: fs::File,
}
impl Drop for Inbox {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        let _ = fs::remove_file(&self.path);
    }
}
impl Inbox {
    pub fn open() -> Result<Self> {
        let path = endpoint()?;
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(ipc::dir()?.join("permission.lock"))?;
        lock.try_lock()?;
        if path.try_exists()? {
            fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        let (sender, events) = mpsc::sync_channel(32);
        let alive = Arc::new(AtomicBool::new(true));
        let inbox = Self {
            events,
            alive: alive.clone(),
            path,
            _lock: lock,
        };
        thread::spawn(move || {
            while alive.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, _)) if Arc::strong_count(&alive) < 10 => {
                        let sender = sender.clone();
                        let alive = alive.clone();
                        thread::spawn(move || {
                            let _ = serve(stream, sender, alive);
                        });
                    }
                    _ => thread::sleep(Duration::from_millis(100)),
                }
            }
        });
        Ok(inbox)
    }
    pub fn drain(&self) -> impl Iterator<Item = Event> + '_ {
        self.events.try_iter()
    }
}

fn serve(
    mut stream: UnixStream,
    sender: mpsc::SyncSender<Event>,
    alive: Arc<AtomicBool>,
) -> Result<()> {
    // Darwin inherits O_NONBLOCK from the accepting listener. Handshakes must wait for the peer.
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(HELLO))?;
    stream.set_write_timeout(Some(HELLO))?;
    peer(&stream, "aitm")?;
    let Offer { key, target } = ipc::read_json(&stream, 4096)?;
    ensure!(key == fs::read_to_string(ipc::dir()?.join("ipc.key"))? && enabled());
    let id = target.id;
    let live = Arc::new(AtomicBool::new(true));
    let (respond, recv) = mpsc::sync_channel(1);
    let expires = Instant::now() + WAIT - HELLO;
    let (presented, wait_ui) = mpsc::sync_channel(1);
    sender
        .try_send(Event::Pending(Pending {
            target,
            presented,
            respond,
            expires,
            live: live.clone(),
        }))
        .map_err(|_| anyhow::anyhow!("busy"))?;
    let delivered = (|| -> Result<()> {
        wait_ui.recv_timeout(HELLO)?;
        ipc::write_json(&mut stream, &id)?;
        let ready: Uuid = ipc::read_json(&stream, 128)?;
        ensure!(ready == id);
        let mut last_ui = Instant::now();
        while Instant::now() < expires && alive.load(Ordering::Acquire) {
            if wait_ui.try_recv().is_ok() {
                last_ui = Instant::now();
            }
            ensure!(last_ui.elapsed() < HELLO);
            match recv.recv_timeout(Duration::from_millis(100)) {
                Ok(choice) => {
                    ensure!(
                        choice != Choice::Original
                            && Instant::now() < expires
                            && alive.load(Ordering::Acquire)
                    );
                    ipc::write_json(&mut stream, &Answer { id, choice })?;
                    let ack: Uuid = ipc::read_json(&stream, 128)?;
                    ensure!(ack == id);
                    return Ok(());
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    // Any input before an answer, including EOF, cancels this request.
                    let mut poll = libc::pollfd {
                        fd: stream.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    // SAFETY: poll borrows the single initialized descriptor for this call.
                    ensure!(unsafe { libc::poll(&mut poll, 1, 0) } == 0);
                }
            }
        }
        anyhow::bail!("cancelled")
    })()
    .is_ok();
    live.store(false, Ordering::Release);
    let _ = sender.try_send(Event::Closed(id, delivered));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn fixture() -> serde_json::Value {
        json!({"session_id":"143f57df-8d61-45a1-860d-0331179a379d","cwd":"/Users/dev/project",
            "permission_mode":"default","hook_event_name":"PermissionRequest","tool_name":"Bash",
            "tool_input":{"command":"git status --short","description":"UNTRUSTED"},
            "permission_suggestions":[{"type":"addRules","secret":"UNTRUSTED"}]})
    }
    const PROCESS: ProcessKey = ProcessKey {
        pid: 42,
        start: 1234,
    };
    #[test]
    fn signed_parent_required_and_overlay_paths_are_shell_quoted() {
        assert!(verify_publisher(std::process::id()).is_err());
        let path = Path::new("/tmp/Team's Studio/$USER `whoami`/settings.json");
        let cmd = format!("printf '%s' {}", quote(path).unwrap());
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &cmd])
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, path.as_os_str().as_encoded_bytes());
        assert!(quote(Path::new("/tmp/x\ny")).is_err());
    }
    #[test]
    fn strict_targets_discard_untrusted_prose_and_reject_ambiguous_operations() {
        let parse_json =
            |value: &serde_json::Value| parse(&serde_json::to_vec(value).unwrap(), PROCESS);
        let input = fixture();
        let t = parse_json(&input).unwrap();
        assert!(!serde_json::to_string(&t).unwrap().contains("UNTRUSTED"));
        assert_ne!(t.id, parse_json(&input).unwrap().id);
        for (field, value) in [
            ("cwd", json!("/Users/alice/token.txt")),
            ("cwd", json!("/tmp/\u{202e}txt")),
            ("tool_input", json!({"command":"pwd\nls"})),
            ("tool_input", json!({"command":"pwd","path":"x"})),
            ("tool_input", json!({"command":"git status --short >file"})),
            ("tool_input", json!({"command":"pwd","timeout":60})),
            ("agent_id", json!("child")),
            ("permission_mode", json!("plan")),
            ("permission_mode", json!("bypassPermissions")),
            ("hook_event_name", json!("Notification")),
            ("hook_event_name", json!("PreToolUse")),
            ("tool_name", json!("AskUserQuestion")),
            ("session_id", json!("abc")),
            ("transcript_path", json!("x".repeat(17000))),
        ] {
            let mut changed = input.clone();
            changed[field] = value;
            assert!(parse_json(&changed).is_err(), "{field}");
        }
        let mut read = input.clone();
        read["tool_name"] = json!("Read");
        for path in [
            "/Users/dev/../foo.rs",
            "/tmp/.env",
            "/tmp/sk-fake.txt",
            "/tmp/abc\u{0000}.md",
            "/tmp/secrets.md",
            "relative.md",
        ] {
            read["tool_input"] = json!({"file_path":path});
            assert!(parse_json(&read).is_err());
        }
        read["tool_input"] = json!({"file_path":"/tmp/demo.rs"});
        assert!(parse_json(&read).is_ok());
        let duplicated = input
            .to_string()
            .replace("\"command\":", "\"command\":\"pwd\",\"command\":");
        assert!(parse(duplicated.as_bytes(), PROCESS).is_err());
    }
    #[test]
    fn transient_rows_only_match_the_registered_process_and_turn() {
        let mut t = parse(&serde_json::to_vec(&fixture()).unwrap(), PROCESS).unwrap();
        assert!(t.transient_session().is_none());
        t.binding = Some(Binding::Native(10, 20, 21));
        let mut s = t.transient_session().unwrap();
        assert_eq!(s.monitor_group(), crate::MonitorGroup::NeedsResponse);
        assert!(t.matches(&s));
        assert!(!serde_json::to_string(&s).unwrap().contains("git status"));
        s.agent_state_at += 1;
        assert!(!t.matches(&s));
        s.agent_state_at -= 1;
        s.local.as_mut().unwrap().process.as_mut().unwrap().start += 1;
        assert!(!t.matches(&s));
    }
    #[test]
    fn discovery_needs_a_live_process_and_the_same_activity() {
        let mut target = parse(&serde_json::to_vec(&fixture()).unwrap(), PROCESS).unwrap();
        let mut s = Session {
            source: SOURCE.into(),
            id: target.session.clone(),
            agent_state: Some(crate::AgentState::Working),
            local: Some(crate::telemetry::LocalDetails {
                project: Some(target.project.clone()),
                process: Some(PROCESS),
                activity_at: Some(55),
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(target.binding(&s).is_none());
        s.observers.insert("local-discovery".into(), true);
        target.binding = target.binding(&s);
        assert!(target.matches(&s));
        s.local.as_mut().unwrap().activity_at = Some(56);
        assert!(!target.matches(&s));
        s.local.as_mut().unwrap().activity_at = Some(55);
        s.agent_state = Some(crate::AgentState::Done);
        assert!(!target.matches(&s));
    }

    #[test]
    fn binds_process_generation_provider_session_project_and_run() {
        let mut target = parse(&serde_json::to_vec(&fixture()).unwrap(), PROCESS).unwrap();
        target.binding = Some(Binding::Hook("turn".into(), 0));
        let mut s = Session {
            source: SOURCE.into(),
            id: target.session.clone(),
            process: Some(PROCESS),
            ..Default::default()
        };
        s.runs.insert(
            "turn".into(),
            crate::Run {
                phase: Phase::Waiting,
                ..Default::default()
            },
        );
        s.observers.insert("live".into(), true);
        assert!(target.matches(&s));
        for field in 0..7 {
            let mut other = s.clone();
            match field {
                0 => other.process.as_mut().unwrap().start += 1,
                1 => other.id.push('2'),
                2 => other.source = "Codex".into(),
                3 => {
                    other.local = Some(crate::telemetry::LocalDetails {
                        project: Some("/tmp/elsewhere".into()),
                        ..Default::default()
                    })
                }
                4 => other.observers.clear(),
                5 => {
                    let run = other.runs.remove("turn").unwrap();
                    other.runs.insert("next".into(), run);
                }
                _ => other.runs.get_mut("turn").unwrap().phase = Phase::Failed,
            }
            assert!(!target.matches(&other), "{field}");
        }
    }
}
