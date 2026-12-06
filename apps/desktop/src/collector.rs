use super::*;
fn collector_path() -> std::io::Result<std::path::PathBuf> {
    Ok(std::env::current_exe()?
        .with_file_name(format!("aitm-daemon{}", std::env::consts::EXE_SUFFIX)))
}

fn start_collector() -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut command = Command::new(collector_path()?);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn()?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

#[cfg(target_os = "macos")]
fn version(value: &str) -> Option<[u32; 3]> {
    let mut parts = value.split('.');
    let out = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    parts.next().is_none().then_some(out)
}

#[cfg(target_os = "macos")]
fn replace_outdated_collector(
    peer_pid: std::io::Result<u32>,
    reply: &aitm::ipc::Reply,
) -> anyhow::Result<bool> {
    use anyhow::ensure;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System, UpdateKind};

    // 0.1.0 did not include its version in snapshot responses.
    let installed = version(reply.collector_version.as_deref().unwrap_or("0.1.0"));
    if !installed
        .zip(version(env!("CARGO_PKG_VERSION")))
        .is_some_and(|(current, bundled)| current < bundled)
    {
        return Ok(false);
    }
    let bundled = collector_path()?;
    ensure!(bundled.is_file(), "새 수집기 실행 파일을 찾을 수 없습니다.");
    let pid = Pid::from_u32(peer_pid?);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    let Some(process) = system.process(pid) else {
        return Ok(true);
    };
    ensure!(
        process.exe().and_then(|p| p.file_name()) == bundled.file_name(),
        "기존 수집기 프로세스를 확인할 수 없습니다."
    );
    if std::env::var_os("AITM_HOME").is_none()
        && let Err(error) = aitm::setup::refresh_staged_chrome_host(&bundled.with_file_name("aitm"))
    {
        eprintln!(
            "Chrome 브리지를 업데이트할 수 없습니다. 연결 설정에서 다시 등록해 주세요. {error:#}"
        );
    }
    // The old daemon holds the collector lock until it exits. SQLite rolls back
    // an interrupted transaction before the new daemon reopens the database.
    ensure!(
        process.kill_with(Signal::Term) == Some(true),
        "기존 수집기를 종료할 수 없습니다."
    );
    Ok(true)
}

fn changes(after: Option<aitm::Cursor>) -> anyhow::Result<Option<aitm::ipc::Reply>> {
    let request = Request::Changes { after };
    #[cfg(target_os = "macos")]
    {
        let (reply, peer_pid) = aitm::ipc::send_with_collector_pid(request)?;
        if replace_outdated_collector(peer_pid, &reply)
            .map_err(|e| anyhow::anyhow!("수집기를 업데이트하지 못했습니다. {e:#}"))?
        {
            return Ok(None);
        }
        Ok(Some(reply))
    }
    #[cfg(not(target_os = "macos"))]
    send(request).map(Some)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    PollNow,
    Restart,
}

#[derive(Clone)]
pub struct Handle {
    tx: mpsc::SyncSender<Command>,
}

impl Handle {
    pub fn poll_now(&self) {
        let _ = self.tx.try_send(Command::PollNow);
    }

    pub fn restart(&self) {
        let _ = self.tx.try_send(Command::Restart);
    }
}

fn is_collector_absent(error: &anyhow::Error) -> bool {
    error.downcast_ref::<std::io::Error>().is_some_and(|err| {
        matches!(
            err.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
        )
    })
}

fn poll_once<F, L, S>(
    cursor: &mut Option<aitm::Cursor>,
    next_launch: &mut Instant,
    now: Instant,
    force_restart: bool,
    fetch: &mut F,
    launch: &mut L,
    sleep: &mut S,
) -> Result<(Snapshot, Option<u64>), String>
where
    F: FnMut(Option<aitm::Cursor>) -> anyhow::Result<Option<aitm::ipc::Reply>>,
    L: FnMut() -> std::io::Result<()>,
    S: FnMut(Duration),
{
    if force_restart {
        *cursor = None;
        *next_launch = now;
    }
    let mut response = fetch(cursor.clone());
    if matches!(response, Ok(None)) {
        *next_launch = now;
        *cursor = None;
    }
    if let Err(error) = &response
        && (force_restart || is_collector_absent(error))
        && now >= *next_launch
    {
        *next_launch = now + Duration::from_secs(30);
        if let Err(err) = launch() {
            response = Err(err.into());
        } else if force_restart {
            for _ in 0..16 {
                sleep(Duration::from_millis(150));
                let retry = fetch(None);
                if matches!(retry, Ok(Some(_))) {
                    response = retry;
                    break;
                }
                if retry.is_err() {
                    response = retry;
                }
            }
        }
    }
    let r = response
        .and_then(|r| match r {
            Some(reply) => {
                let prompt_revision = reply.prompt_revision;
                let snapshot = reply
                    .snapshot
                    .ok_or_else(|| anyhow::anyhow!("missing snapshot"))?;
                Ok((snapshot, prompt_revision))
            }
            None => Err(anyhow::anyhow!("수집기를 업데이트하는 중입니다.")),
        })
        .map_err(|e| format!("{e:#}"));
    if let Ok((s, _)) = &r {
        *cursor = s.sync.as_ref().map(|sync| sync.cursor.clone());
    }
    r
}

pub(super) struct CollectorUpdate {
    pub snapshot: Snapshot,
    pub prompts: Option<feed::PromptMap>,
}

fn should_fetch_prompts(
    prompt_revision: Option<u64>,
    last_prompt_revision: Option<u64>,
    sessions_changed: bool,
    paused: &[String],
    last_paused: &[String],
) -> bool {
    match prompt_revision {
        None => true,
        Some(rev) => last_prompt_revision != Some(rev) || sessions_changed || paused != last_paused,
    }
}

fn fetch_prompts(
    sessions: &BTreeSet<Key>,
    paused: &[String],
) -> Option<(feed::PromptMap, Option<u64>)> {
    let keys: Vec<Key> = sessions
        .iter()
        .filter(|(source, _)| !paused.contains(source))
        .take(512)
        .cloned()
        .collect();
    if keys.is_empty() {
        return Some((feed::PromptMap::new(), None));
    }
    let reply = send(Request::Prompts { sessions: keys }).ok()?;
    let rev = reply.prompt_revision;
    let list = reply.prompts?;
    let mut map = feed::PromptMap::new();
    for entry in list {
        let preview = entry.preview();
        map.entry(entry.source)
            .or_default()
            .insert(entry.session, preview);
    }
    Some((map, rev))
}

pub fn subscribe() -> (mpsc::Receiver<Result<CollectorUpdate, String>>, Handle) {
    let (tx, recv) = mpsc::sync_channel(1);
    let (cmd_tx, cmd_rx) = mpsc::sync_channel(4);
    thread::spawn(move || {
        let mut cursor = None;
        let mut known_sessions = BTreeSet::<Key>::new();
        let mut last_prompt_revision = None;
        let mut last_paused = Vec::<String>::new();
        let mut next_launch = Instant::now();
        let mut pending_restart = false;
        loop {
            let force_restart = std::mem::take(&mut pending_restart);
            if force_restart {
                known_sessions.clear();
                last_prompt_revision = None;
                last_paused.clear();
            }
            let r = poll_once(
                &mut cursor,
                &mut next_launch,
                Instant::now(),
                force_restart,
                &mut changes,
                &mut start_collector,
                &mut thread::sleep,
            );
            let update = match r {
                Ok((snapshot, prompt_revision)) => {
                    let mut sessions_changed = false;
                    match &snapshot.sync {
                        Some(sync) if !sync.full => {
                            for s in &snapshot.sessions {
                                if known_sessions.insert((s.source.clone(), s.id.clone())) {
                                    sessions_changed = true;
                                }
                            }
                            for removed in &sync.removed {
                                if known_sessions.remove(removed) {
                                    sessions_changed = true;
                                }
                            }
                        }
                        _ => {
                            let next_known: BTreeSet<Key> = snapshot
                                .sessions
                                .iter()
                                .map(|s| (s.source.clone(), s.id.clone()))
                                .collect();
                            sessions_changed = next_known != known_sessions;
                            known_sessions = next_known;
                            last_prompt_revision = None;
                        }
                    }
                    let prompts = if should_fetch_prompts(
                        prompt_revision,
                        last_prompt_revision,
                        sessions_changed,
                        &snapshot.paused,
                        &last_paused,
                    ) {
                        match fetch_prompts(&known_sessions, &snapshot.paused) {
                            Some((map, fetched_rev)) => {
                                last_prompt_revision = fetched_rev.or(prompt_revision);
                                last_paused.clone_from(&snapshot.paused);
                                Some(map)
                            }
                            None => None,
                        }
                    } else {
                        None
                    };
                    Ok(CollectorUpdate { snapshot, prompts })
                }
                Err(err) => {
                    last_prompt_revision = None;
                    Err(err)
                }
            };
            if tx.send(update).is_err() {
                break;
            }
            match cmd_rx.recv_timeout(Duration::from_secs(1)) {
                Ok(Command::Restart) => pending_restart = true,
                Ok(Command::PollNow) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            while let Ok(cmd) = cmd_rx.try_recv() {
                if cmd == Command::Restart {
                    pending_restart = true;
                }
            }
        }
    });
    (recv, Handle { tx: cmd_tx })
}

#[cfg(test)]
mod tests {
    use super::{poll_once, should_fetch_prompts};
    use aitm::Snapshot;
    use std::time::{Duration, Instant};

    #[test]
    fn force_restart_bypasses_retry_timer_resets_cursor_and_resyncs() {
        let base = Instant::now();
        let mut cursor = Some(aitm::Cursor {
            instance: "old".into(),
            revision: 7,
        });
        let mut next_launch = base;
        let launches = std::cell::Cell::new(0usize);
        let mut seen_cursors = Vec::new();
        let mut fetch_attempt = 0;

        // First poll fails with ConnectionRefused -> launches daemon and starts 30s backoff.
        let mut fetch = |after: Option<aitm::Cursor>| {
            seen_cursors.push(after.map(|c| (c.instance, c.revision)));
            fetch_attempt += 1;
            if fetch_attempt <= 3 {
                Err(anyhow::Error::new(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "collector offline",
                )))
            } else {
                Ok(Some(aitm::ipc::Reply {
                    error: None,
                    snapshot: Some(Snapshot {
                        sync: Some(aitm::SessionSync {
                            cursor: aitm::Cursor {
                                instance: "new".into(),
                                revision: 1,
                            },
                            full: true,
                            removed: vec![],
                        }),
                        ..Snapshot::default()
                    }),
                    usage: None,
                    prompt: None,
                    prompts: None,
                    prompt_revision: None,
                    collector_version: Some("0.1.1".into()),
                }))
            }
        };
        let mut launch = || {
            launches.set(launches.get() + 1);
            Ok(())
        };
        let sleeps = std::cell::Cell::new(0usize);
        let mut sleep = |_: Duration| sleeps.set(sleeps.get() + 1);

        assert!(
            poll_once(
                &mut cursor,
                &mut next_launch,
                base,
                false,
                &mut fetch,
                &mut launch,
                &mut sleep,
            )
            .is_err()
        );
        assert_eq!(launches.get(), 1);

        // Normal poll 1s later respects the 30s retry timer and does NOT relaunch.
        assert!(
            poll_once(
                &mut cursor,
                &mut next_launch,
                base + Duration::from_secs(1),
                false,
                &mut fetch,
                &mut launch,
                &mut sleep,
            )
            .is_err()
        );
        assert_eq!(launches.get(), 1);

        // User-triggered restart 2s later resets cursor, relaunches immediately, and resyncs.
        let (snapshot, _) = poll_once(
            &mut cursor,
            &mut next_launch,
            base + Duration::from_secs(2),
            true,
            &mut fetch,
            &mut launch,
            &mut sleep,
        )
        .unwrap();
        assert_eq!(launches.get(), 2);
        assert!(sleeps.get() >= 1);
        assert!(snapshot.sync.as_ref().unwrap().full);
        assert_eq!(cursor.as_ref().unwrap().instance, "new");
        // The restart request cleared the old cursor before calling fetch.
        assert_eq!(seen_cursors[2], None);
    }

    #[test]
    fn should_fetch_prompts_skips_unchanged_revision_and_handles_changes_and_legacy() {
        let none: Vec<String> = vec![];
        let paused = vec!["Codex".to_string()];

        // Legacy daemon without prompt_revision always fetches.
        assert!(should_fetch_prompts(None, Some(5), false, &none, &none));

        // First poll with revision fetches.
        assert!(should_fetch_prompts(Some(1), None, false, &none, &none));

        // Steady state with same revision, no session change, same paused -> skips!
        assert!(!should_fetch_prompts(Some(1), Some(1), false, &none, &none));

        // Revision changed -> fetches.
        assert!(should_fetch_prompts(Some(2), Some(1), false, &none, &none));

        // Session list changed (new/removed session) -> fetches even if revision unchanged.
        assert!(should_fetch_prompts(Some(1), Some(1), true, &none, &none));

        // Paused sources changed -> fetches.
        assert!(should_fetch_prompts(
            Some(1),
            Some(1),
            false,
            &paused,
            &none
        ));
    }
}
