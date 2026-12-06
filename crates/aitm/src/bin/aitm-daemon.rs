use aitm::{ipc::*, store::Store, *};
use anyhow::{Context, Result, ensure};
use interprocess::local_socket::{ListenerOptions, prelude::*};
use std::{
    collections::BTreeMap,
    fs,
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::Duration,
};
use sysinfo::System;

#[derive(Default)]
struct RescanState {
    requested: bool,
    waiters: Vec<mpsc::SyncSender<()>>,
}

#[derive(Default)]
struct RescanTrigger {
    state: Mutex<RescanState>,
    wake: Condvar,
}

impl RescanTrigger {
    fn nudge(&self) {
        let mut state = self.state.lock().unwrap();
        state.requested = true;
        self.wake.notify_all();
    }

    fn rescan_now(&self, timeout: Duration) {
        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut state = self.state.lock().unwrap();
            state.requested = true;
            state.waiters.push(tx);
            self.wake.notify_all();
        }
        let _ = rx.recv_timeout(timeout);
    }

    fn take(&self) -> (bool, Vec<mpsc::SyncSender<()>>) {
        let mut state = self.state.lock().unwrap();
        let requested = std::mem::replace(&mut state.requested, false);
        let waiters = std::mem::take(&mut state.waiters);
        (requested, waiters)
    }

    fn restore(&self, waiters: Vec<mpsc::SyncSender<()>>) {
        let mut state = self.state.lock().unwrap();
        state.requested = true;
        state.waiters.extend(waiters);
    }

    fn wait(&self, timeout: Duration) {
        let state = self.state.lock().unwrap();
        if !state.requested {
            let _ = self.wake.wait_timeout(state, timeout);
        }
    }
}

fn main() -> Result<()> {
    let path = dir()?;
    fs::create_dir_all(&path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    }
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.join("collector.lock"))?;
    lock.try_lock()?;
    let options = ListenerOptions::new().name(name()?).try_overwrite(true);
    #[cfg(windows)]
    let options = {
        use interprocess::os::windows::{
            local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor,
        };
        options.security_descriptor(SecurityDescriptor::deserialize(widestring::u16cstr!(
            "D:P(A;;GA;;;OW)"
        ))?)
    };
    let listener = options.create_sync()?;
    let instance = uuid::Uuid::new_v4().to_string();
    let key = uuid::Uuid::new_v4().to_string();
    fs::write(path.join("ipc.key"), &key)?;
    let mut db = Store::open(&path.join("events.sqlite3"))?;
    // End intervals at the last successful observation when restarting.
    for s in db.sessions()? {
        for (id, live) in &s.observers {
            if *live {
                db.disconnect(&s, id, "수집기 재시작")?;
            }
        }
    }
    let db = Arc::new(Mutex::new(db));
    let metrics = Arc::new(Mutex::new(Snapshot::default()));
    let watchdog = db.clone();
    thread::spawn(move || {
        loop {
            thread::sleep(Duration::from_secs(15));
            let mut store = watchdog.lock().unwrap();
            let now = chrono::Utc::now().timestamp_millis();
            if let Err(e) = store
                .expire_web(now)
                .and_then(|_| store.expire_inventories(now))
            {
                eprintln!("observer timeout: {e}");
            }
        }
    });
    let output = metrics.clone();
    let bindings = db.clone();
    let rescan = Arc::new(RescanTrigger::default());
    let sample_rescan = rescan.clone();
    thread::spawn(move || sample(output, bindings, sample_rescan));
    eprintln!("AITM collecting in {}", path.display());
    let browsers = Arc::new(navigation::Browsers::default());
    let usage = Arc::new(usage::Collector::new());
    for stream in listener.incoming() {
        let browsers = browsers.clone();
        let Ok(mut stream) = stream else { continue };
        let db = db.clone();
        let metrics = metrics.clone();
        let key = key.clone();
        let instance = instance.clone();
        let usage = usage.clone();
        let rescan = rescan.clone();
        thread::spawn(move || {
            let mut prompt = None;
            let mut usage_page = None;
            let reply = (|| -> Result<Option<Snapshot>> {
                #[cfg(unix)]
                stream.set_recv_timeout(Some(Duration::from_secs(3)))?;
                let env: Envelope = read_json(&mut stream, 262144)?;
                ensure!(env.key == key, "invalid client");
                match env.request {
                    Request::Usage { query } => {
                        usage_page = Some(usage.page(query));
                        return Ok(None);
                    }
                    Request::ListenBrowser { profile } => {
                        browsers.listen(profile, &mut stream)?;
                        return Ok(None);
                    }
                    Request::Focus { source, session } => {
                        let tracked = db.lock().unwrap().session(&source, &session)?;
                        let (profile, tab) = browser_target(&tracked, false)?;
                        browsers.focus(profile, tab, source, session)?;
                        return Ok(None);
                    }
                    Request::RefreshBrowser { source, session } => {
                        let tracked = db.lock().unwrap().session(&source, &session)?;
                        let (profile, _) = browser_target(&tracked, false)?;
                        browsers.refresh(profile, source, session)?;
                        return Ok(None);
                    }
                    Request::ReopenBrowser { source, session } => {
                        let tracked = db.lock().unwrap().session(&source, &session)?;
                        let site = tracked.browser_site().context("Chrome 대화가 아닙니다")?;
                        let url = navigation::verified_conversation_url(&tracked)
                            .context("등록된 웹 소스의 검증된 대화 주소를 확인할 수 없습니다")?;
                        let (profile, _) = browser_target(&tracked, false)?;
                        browsers.reopen(profile, site, source, session, url)?;
                        return Ok(None);
                    }
                    Request::Rescan => {
                        rescan.rescan_now(Duration::from_secs(3));
                        return Ok(None);
                    }
                    Request::Prompt {
                        source,
                        session,
                        request,
                    } => {
                        let tracked = db.lock().unwrap().session(&source, &session)?;
                        ensure!(
                            prompt_matches(&tracked, &request),
                            "현재 브라우저 요청을 확인할 수 없습니다"
                        );
                        let (profile, _) = browser_target(&tracked, true)?;
                        let text = browsers.prompt(
                            profile,
                            source.clone(),
                            session.clone(),
                            request.clone(),
                        )?;
                        let current = db.lock().unwrap().session(&source, &session)?;
                        ensure!(
                            prompt_matches(&current, &request),
                            "현재 브라우저 요청이 바뀌었습니다"
                        );
                        prompt = Some(text);
                        return Ok(None);
                    }
                    _ => {}
                }
                let mut db = db.lock().unwrap();
                match env.request {
                    Request::ListenBrowser { .. }
                    | Request::Focus { .. }
                    | Request::RefreshBrowser { .. }
                    | Request::ReopenBrowser { .. }
                    | Request::Rescan
                    | Request::Prompt { .. }
                    | Request::Usage { .. } => unreachable!(),
                    request @ (Request::Snapshot | Request::Changes { .. }) => {
                        let mut s = metrics.lock().unwrap().clone();
                        if let Request::Changes { after } = request {
                            db.session_changes(&instance, after.as_ref(), &mut s)?;
                        } else {
                            s.sessions = db.sessions()?;
                        }
                        s.services = db.services()?;
                        s.paused = db.paused()?;
                        Ok(Some(s))
                    }
                    Request::Ingest { event } => {
                        db.ingest(&event)?;
                        Ok(None)
                    }
                    Request::Hook { hook } => {
                        let s = db.session("Claude Code", &hook.session_id)?;
                        for mut e in hooks::normalize(hook, &s)? {
                            e.seq = db.next_seq(&e.source_id, &e.observer_id, e.epoch)?;
                            db.ingest(&e)?;
                        }
                        Ok(None)
                    }
                    Request::Rename {
                        source,
                        session,
                        title,
                    } => {
                        db.rename(&source, &session, &title)?;
                        Ok(None)
                    }
                    Request::Observe { source, enabled } => {
                        db.observe(&source, enabled)?;
                        drop(db);
                        if enabled {
                            rescan.nudge();
                        }
                        Ok(None)
                    }
                    Request::Inventory { report } => {
                        db.inventory(&report)?;
                        Ok(None)
                    }
                    Request::Service { status } => {
                        db.service(status)?;
                        Ok(None)
                    }
                    Request::Ack {
                        source,
                        session,
                        result,
                        value,
                    } => {
                        db.ack(&source, &session, &result, value)?;
                        Ok(None)
                    }
                    Request::AckIssue {
                        source,
                        session,
                        acknowledged,
                    } => {
                        db.ack_issue(&source, &session, acknowledged)?;
                        Ok(None)
                    }
                }
            })();
            let reply = match reply {
                Ok(s) => Reply {
                    collector_version: s.as_ref().map(|_| env!("CARGO_PKG_VERSION").into()),
                    snapshot: s,
                    usage: usage_page,
                    error: None,
                    prompt,
                },
                Err(e) => Reply {
                    collector_version: None,
                    snapshot: None,
                    usage: None,
                    error: Some(e.to_string()),
                    prompt: None,
                },
            };
            let _ = write_json(&mut stream, &reply);
        });
    }
    Ok(())
}

fn prompt_matches(session: &Session, request: &str) -> bool {
    session.browser_site() == Some("ChatGPT")
        && session.connected()
        && !request.is_empty()
        && session.current().is_some_and(|run| run.request == request)
}

fn browser_target(session: &Session, require_live: bool) -> Result<(&str, u32)> {
    let site = session.browser_site().context("Chrome 대화가 아닙니다")?;
    session
        .observers
        .iter()
        .filter_map(|(id, live)| {
            if require_live && !live {
                return None;
            }
            let (profile, tab) = id.rsplit_once('-')?;
            uuid::Uuid::parse_str(profile).ok()?;
            let tab = tab.parse::<u32>().ok()?;
            (session.source == format!("{site} · {}", &profile[..8])).then_some((
                *live,
                session.observed.get(id).copied().unwrap_or(0),
                profile,
                tab,
            ))
        })
        .max()
        .map(|(_, _, profile, tab)| (profile, tab))
        .context("관측한 Chrome 탭 정보가 없습니다. 원래 대화를 열어 주세요.")
}
fn sample(out: Arc<Mutex<Snapshot>>, store: Arc<Mutex<Store>>, rescan: Arc<RescanTrigger>) {
    let discovery = discovery::start(store.clone());
    let mut sys = System::new();
    let mut previous = false;
    let mut next_probe = std::time::Instant::now();
    loop {
        let (forced, waiters) = rescan.take();
        sys.refresh_all();
        let mut groups = BTreeMap::new();
        let due = discovery.is_some() && (forced || std::time::Instant::now() >= next_probe);
        let mut candidates = Vec::new();
        for p in sys.processes().values() {
            let n = p.name().to_string_lossy().to_lowercase();
            let name = if let Some(source) = discovery::application(p) {
                if due {
                    candidates.push(discovery::Candidate::new(p, source));
                }
                source
            } else if n.contains("google chrome") || n == "chrome" || n == "chrome.exe" {
                "Chrome 전체"
            } else {
                match n.trim_end_matches(".exe") {
                    "claude" => "Claude Code",
                    "ollama" => "Ollama",
                    "openclaw" => "OpenClaw",
                    "orca" => "Orca",
                    _ => continue,
                }
            };
            let r = groups.entry(name).or_insert_with(|| Resource {
                name: name.into(),
                cpu: previous.then_some(0.),
                memory: 0,
                count: 0,
                history: vec![],
            });
            if let Some(cpu) = &mut r.cpu {
                *cpu += p.cpu_usage();
            }
            r.memory += p.memory();
            r.count += 1;
        }
        let mut retry_soon = false;
        if due && let Some(tx) = &discovery {
            let probe = discovery::Probe::new(candidates, &sys, groups.contains_key("Orca"));
            let probe = if forced {
                probe.with_rescan(waiters)
            } else {
                probe
            };
            match tx.try_send(probe) {
                Ok(()) => {
                    next_probe = std::time::Instant::now() + Duration::from_secs(8);
                }
                Err(mpsc::TrySendError::Full(probe)) if forced => {
                    rescan.restore(probe.into_waiters());
                    retry_soon = true;
                }
                Err(_) => {}
            }
        } else if forced {
            if let Err(e) = discovery::recover_codex_now(&store) {
                eprintln!("Codex recovery: {e}");
            }
            for waiter in waiters {
                let _ = waiter.try_send(());
            }
        }
        let sessions = store.lock().unwrap().bound_sessions().unwrap_or_default();
        let mut owners: BTreeMap<ProcessKey, Vec<(String, String)>> = BTreeMap::new();
        for (source, id, key) in sessions {
            owners.entry(key).or_default().push((source, id));
        }
        let mut processes = vec![];
        for (key, owners) in owners {
            if owners.len() != 1 {
                continue;
            }
            let Some(p) = sys
                .process(sysinfo::Pid::from_u32(key.pid))
                .filter(|p| p.start_time() == key.start)
            else {
                continue;
            };
            let (source, session) = owners.into_iter().next().unwrap();
            processes.push(Dedicated {
                source,
                session,
                usage: Resource {
                    name: format!("PID {}", key.pid),
                    cpu: previous.then(|| p.cpu_usage()),
                    memory: p.memory(),
                    count: 1,
                    history: vec![],
                },
            });
        }
        {
            let mut previous_snapshot = out.lock().unwrap();
            let at = chrono::Utc::now().timestamp_millis();
            for item in &mut processes {
                if let Some(old) = previous_snapshot.processes.iter_mut().find(|old| {
                    old.session == item.session
                        && old.source == item.source
                        && old.usage.name == item.usage.name
                }) {
                    item.usage.history = std::mem::take(&mut old.usage.history);
                }
                item.usage.history.retain(|(t, _, _)| *t >= at - 300_000);
                if let Some(v) = item.usage.cpu {
                    item.usage.history.push((at, v, item.usage.memory));
                }
            }
            for old in previous_snapshot.resources.drain(..) {
                if let Some(r) = groups.get_mut(old.name.as_str()) {
                    r.history = old.history;
                }
            }
            for r in groups.values_mut() {
                r.history.retain(|(t, _, _)| *t >= at - 300_000);
                if let Some(cpu) = r.cpu {
                    r.history.push((at, cpu, r.memory));
                }
            }
            *previous_snapshot = Snapshot {
                sessions: vec![],
                sync: None,
                paused: vec![],
                processes,
                services: vec![],
                resources: groups.into_values().collect(),
                cpu: sys.global_cpu_usage(),
                memory: sys.used_memory(),
                total: sys.total_memory(),
            };
        }
        previous = true;
        rescan.wait(if retry_soon {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(2)
        });
    }
}
