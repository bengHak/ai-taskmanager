use aitm::{ipc::*, store::Store, *};
use anyhow::{Context, Result, ensure};
use interprocess::local_socket::{ListenerOptions, prelude::*};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    ffi::OsStr,
    fs,
    sync::{Arc, Condvar, Mutex, Weak, mpsc},
    thread,
    time::Duration,
};
use sysinfo::{
    CpuRefreshKind, MemoryRefreshKind, Pid, ProcessRefreshKind, ProcessesToUpdate, RefreshKind,
    System, UpdateKind,
};

#[derive(Default)]
struct RescanState {
    requested: bool,
    waiters: Vec<mpsc::SyncSender<()>>,
}

#[derive(Default)]
struct RescanTrigger {
    state: Mutex<RescanState>,
    wake: Condvar,
    offline_wake: Option<mpsc::SyncSender<()>>,
}

impl RescanTrigger {
    fn start(store: &Arc<Mutex<Store>>, discovery_enabled: bool) -> Arc<Self> {
        if discovery_enabled {
            return Arc::new(Self::default());
        }
        let (wake, requests) = mpsc::sync_channel(1);
        let trigger = Arc::new(Self {
            offline_wake: Some(wake),
            ..Self::default()
        });
        let queued = Arc::downgrade(&trigger);
        let store = store.clone();
        // File-backed recovery does not need process information when discovery is disabled.
        thread::spawn(move || recover_offline(&store, &queued, requests));
        trigger
    }

    fn request(&self, waiter: Option<mpsc::SyncSender<()>>) {
        let mut state = self.state.lock().unwrap();
        state.waiters.extend(waiter);
        if !state.requested {
            state.requested = true;
            if let Some(wake) = &self.offline_wake {
                let _ = wake.try_send(());
            } else {
                self.wake.notify_one();
            }
        }
    }

    fn nudge(&self) {
        self.request(None);
    }

    fn rescan_now(&self, timeout: Duration) -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        self.request(Some(tx));
        rx.recv_timeout(timeout)
            .context("local scan did not finish")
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
    let prompts = Arc::new(Mutex::new(prompt::PromptStore::default()));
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
    let discovery = discovery::start(db.clone(), prompts.clone());
    let rescan = RescanTrigger::start(&db, discovery.is_some());
    let discovery = discovery.map(|tx| (tx, rescan.clone()));
    thread::spawn(move || sample(output, bindings, discovery));
    eprintln!("AITM collecting in {}", path.display());
    let browsers = Arc::new(navigation::Browsers::default());
    let browser_prompt_attempts = Arc::new(Mutex::new(BTreeMap::<(String, String), String>::new()));
    let usage = Arc::new(usage::Collector::new());
    let workspace_backfill_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sync_db = db.clone();
    let sync_flag = workspace_backfill_done.clone();
    let usage_events = usage::events::Collector::with_workspace_sync(move |sidecar_path| {
        sync_workspaces_from_sidecar(&sync_db, Some(sidecar_path), &sync_flag);
    });
    for stream in listener.incoming() {
        let browsers = browsers.clone();
        let browser_prompt_attempts = browser_prompt_attempts.clone();
        let Ok(mut stream) = stream else { continue };
        let db = db.clone();
        let prompts = prompts.clone();
        let metrics = metrics.clone();
        let key = key.clone();
        let instance = instance.clone();
        let usage = usage.clone();
        let usage_events = usage_events.clone();
        let workspace_backfill_done = workspace_backfill_done.clone();
        let rescan = rescan.clone();
        thread::spawn(move || {
            let mut prompt = None;
            let mut browser_coverage = None;
            let mut session_prompts = None;
            let mut prompt_revision = None;
            let mut usage_page = None;
            let mut event_page = None;
            let mut workspace_catalog = None;
            let mut tool_calls_page = None;
            let mut tool_call_stats = None;
            let mut command_stats = None;
            let mut tool_model_filtered = false;
            let mut tool_calls_revision = None;
            let mut quota_history = None;
            let mut session_tool_rollups = None;
            let reply = (|| -> Result<Option<Snapshot>> {
                #[cfg(unix)]
                stream.set_recv_timeout(Some(Duration::from_secs(3)))?;
                let env: Envelope = read_json(&mut stream, 262144)?;
                ensure!(env.key == key, "invalid client");
                match env.request {
                    Request::ClearUsageHistory => {
                        usage_events.clear_history()?;
                        return Ok(None);
                    }
                    Request::UsageEvents {
                        offset,
                        known_revision,
                        refresh,
                        report,
                        content_only,
                        prefer_saved,
                    } => {
                        if prefer_saved
                            && content_only
                            && offset == 0
                            && !refresh
                            && report.is_none()
                            && let Some(page) = usage_events.saved_page(known_revision)
                        {
                            event_page = Some(page);
                            return Ok(None);
                        }
                        event_page = Some(usage_events.request(
                            offset,
                            known_revision,
                            refresh,
                            report,
                            content_only,
                        ));
                        return Ok(None);
                    }
                    Request::WorkspaceCatalog => {
                        if !workspace_backfill_done.load(std::sync::atomic::Ordering::Acquire) {
                            sync_workspaces_from_sidecar(&db, None, &workspace_backfill_done);
                        }
                        workspace_catalog = Some(db.lock().unwrap().workspace_catalog()?);
                        return Ok(None);
                    }
                    Request::Usage { query } => {
                        usage_page = Some(usage.page(query));
                        return Ok(None);
                    }
                    Request::ToolCalls { query } => {
                        let now_ms = chrono::Utc::now().timestamp_millis();
                        let store = db.lock().unwrap();
                        let page = store.list_tool_calls(&query, now_ms)?;
                        tool_model_filtered = query.model.as_deref().is_some_and(|m| !m.is_empty());
                        tool_calls_revision = Some(page.revision);
                        tool_calls_page = Some(page);
                        return Ok(None);
                    }
                    Request::FailedCommandCalls { query, command } => {
                        let now_ms = chrono::Utc::now().timestamp_millis();
                        let page = db
                            .lock()
                            .unwrap()
                            .list_failed_command_calls(&query, &command, now_ms)?;
                        tool_calls_revision = Some(page.revision);
                        tool_calls_page = Some(page);
                        return Ok(None);
                    }
                    Request::CommandToolCalls { query, command } => {
                        let now_ms = chrono::Utc::now().timestamp_millis();
                        let store = db.lock().unwrap();
                        let page = store.list_command_tool_calls(&query, &command, now_ms)?;
                        tool_calls_revision = Some(page.revision);
                        tool_calls_page = Some(page);
                        return Ok(None);
                    }
                    Request::ToolCallStats { query } => {
                        let now_ms = chrono::Utc::now().timestamp_millis();
                        let store = db.lock().unwrap();
                        let stats = store.tool_call_stats(&query, now_ms)?;
                        tool_model_filtered = query.model.is_some();
                        tool_calls_revision = Some(stats.revision);
                        tool_call_stats = Some(stats);
                        return Ok(None);
                    }
                    Request::CommandStats { query, options } => {
                        let now_ms = chrono::Utc::now().timestamp_millis();
                        command_stats =
                            Some(db.lock().unwrap().command_stats(&query, now_ms, options)?);
                        tool_model_filtered = query.model.is_some();
                        return Ok(None);
                    }
                    Request::RecordToolCalls { records } => {
                        let mut store = db.lock().unwrap();
                        store.upsert_tool_calls(&records)?;
                        tool_calls_revision = Some(store.tool_calls_revision());
                        return Ok(None);
                    }
                    Request::RecordQuotaSnapshots { snapshots } => {
                        let now_sec = chrono::Utc::now().timestamp();
                        let mut store = db.lock().unwrap();
                        store.record_quota_snapshots(&snapshots, now_sec)?;
                        return Ok(None);
                    }
                    Request::QuotaHistory { query } => {
                        let store = db.lock().unwrap();
                        quota_history = Some(store.quota_history(&query)?);
                        return Ok(None);
                    }
                    Request::SessionToolRollups => {
                        let store = db.lock().unwrap();
                        let rollups = store.session_tool_rollups()?;
                        tool_calls_revision = Some(rollups.revision);
                        session_tool_rollups = Some(rollups);
                        return Ok(None);
                    }
                    Request::BrowserCoverage { source, session } => {
                        let profile = if let (Some(src), Some(id)) = (&source, &session) {
                            let tracked = db.lock().unwrap().session(src, id)?;
                            browser_target(&tracked, false)
                                .ok()
                                .map(|(p, _)| p.to_owned())
                        } else {
                            None
                        };
                        browser_coverage = Some(browsers.coverage(profile, source, session));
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
                        let site = tracked.browser_site().ok_or_else(|| {
                            aitm::ipc::IpcError::new(aitm::ipc::IpcErrorCode::NotChromeConversation)
                        })?;
                        let url =
                            navigation::verified_conversation_url(&tracked).ok_or_else(|| {
                                aitm::ipc::IpcError::new(aitm::ipc::IpcErrorCode::UnverifiedWebUrl)
                            })?;
                        let (profile, _) = browser_target(&tracked, false)?;
                        browsers.reopen(profile, site, source, session, url)?;
                        return Ok(None);
                    }
                    Request::ReconcileSession { source, session } => {
                        discovery::reconcile_session(&db, &source, &session)?;
                        return Ok(None);
                    }
                    Request::Rescan => {
                        rescan.rescan_now(Duration::from_secs(3))?;
                        return Ok(None);
                    }
                    Request::Prompt {
                        source,
                        session,
                        request,
                    } => {
                        let tracked = db.lock().unwrap().session(&source, &session)?;
                        if !prompt_matches(&tracked, &request) {
                            return Err(aitm::ipc::IpcError::new(
                                aitm::ipc::IpcErrorCode::BrowserRequestUnavailable,
                            )
                            .into());
                        }
                        let (profile, _) = browser_target(&tracked, true)?;
                        let text = browsers.prompt(
                            profile,
                            source.clone(),
                            session.clone(),
                            request.clone(),
                        )?;
                        let (current, paused) = {
                            let store = db.lock().unwrap();
                            (store.session(&source, &session)?, store.is_paused(&source))
                        };
                        if !prompt_matches(&current, &request) {
                            return Err(aitm::ipc::IpcError::new(
                                aitm::ipc::IpcErrorCode::BrowserRequestChanged,
                            )
                            .into());
                        }
                        if !paused {
                            prompts.lock().unwrap().set_preview(
                                source,
                                session,
                                Some(request),
                                prompt::PromptPreview {
                                    text: text.text.clone(),
                                    truncated: text.truncated,
                                },
                                chrono::Utc::now().timestamp_millis(),
                            );
                        }
                        prompt = Some(text);
                        return Ok(None);
                    }
                    Request::Prompts { sessions } => {
                        let paused: BTreeSet<String> = db
                            .lock()
                            .unwrap()
                            .paused()
                            .unwrap_or_default()
                            .into_iter()
                            .collect();
                        let store = prompts.lock().unwrap();
                        prompt_revision = Some(store.revision());
                        session_prompts = Some(store.query(&sessions, &paused));
                        return Ok(None);
                    }
                    Request::UpdatePrompt {
                        source,
                        session,
                        request,
                        text,
                    } => {
                        ensure!(
                            !source.is_empty()
                                && source.len() <= 256
                                && !session.is_empty()
                                && session.len() <= 256,
                            "invalid prompt target"
                        );
                        let paused = db.lock().unwrap().is_paused(&source);
                        if !paused {
                            prompts.lock().unwrap().set(
                                source,
                                session,
                                request,
                                &text,
                                chrono::Utc::now().timestamp_millis(),
                            );
                        }
                        return Ok(None);
                    }
                    _ => {}
                }
                let mut post_ingest_browser_fetch = None;
                let mut nudge_rescan = false;
                let want_prompt_revision = matches!(env.request, Request::Changes { .. });
                // Resolve workspace/git metadata outside Store's lock for hooks & external inventories.
                let pre_resolved_workspaces = match &env.request {
                    Request::Hook { hook } => hook.cwd.as_deref().and_then(|cwd| {
                        let resolved = workspace::resolve_workspace_path(cwd)?;
                        let sess = workspace::SessionWorkspaceUpsert {
                            client: "claude".into(),
                            session_id: hook.session_id.clone(),
                            cwd_hash: resolved.cwd_hash.clone(),
                            git_branch: resolved.last_branch.clone(),
                        };
                        Some((vec![resolved], vec![sess]))
                    }),
                    Request::Inventory { report } => {
                        let client = monitor_clients::client_id(&report.source);
                        let mut ws = Vec::new();
                        let mut sess = Vec::new();
                        for row in report.rows.iter().flatten() {
                            if let Some(details) = row.details.as_ref()
                                && let Some(project) = details.project.as_deref()
                                && let Some(mut resolved) =
                                    workspace::resolve_workspace_path(project)
                            {
                                if resolved.last_branch.is_none() {
                                    resolved.last_branch.clone_from(&details.branch);
                                }
                                let hash = resolved.cwd_hash.clone();
                                let branch = resolved.last_branch.clone();
                                ws.push(resolved);
                                if let Some(client) = client {
                                    sess.push(workspace::SessionWorkspaceUpsert {
                                        client: client.to_owned(),
                                        session_id: row.id.clone(),
                                        cwd_hash: hash,
                                        git_branch: branch,
                                    });
                                }
                            }
                        }
                        (!ws.is_empty() || !sess.is_empty()).then_some((ws, sess))
                    }
                    _ => None,
                };
                let result = {
                    let mut db = db.lock().unwrap();
                    match env.request {
                        Request::BrowserCoverage { .. }
                        | Request::ListenBrowser { .. }
                        | Request::Focus { .. }
                        | Request::RefreshBrowser { .. }
                        | Request::ReopenBrowser { .. }
                        | Request::ReconcileSession { .. }
                        | Request::Rescan
                        | Request::Prompt { .. }
                        | Request::Prompts { .. }
                        | Request::UpdatePrompt { .. }
                        | Request::ClearUsageHistory
                        | Request::UsageEvents { .. }
                        | Request::WorkspaceCatalog
                        | Request::Usage { .. }
                        | Request::ToolCalls { .. }
                        | Request::CommandToolCalls { .. }
                        | Request::FailedCommandCalls { .. }
                        | Request::ToolCallStats { .. }
                        | Request::CommandStats { .. }
                        | Request::RecordToolCalls { .. }
                        | Request::RecordQuotaSnapshots { .. }
                        | Request::QuotaHistory { .. }
                        | Request::SessionToolRollups => unreachable!(),
                        request @ (Request::Snapshot | Request::Changes { .. }) => {
                            let mut s = metrics.lock().unwrap().clone();
                            if let Request::Changes { after } = request {
                                db.session_changes(&instance, after.as_ref(), &mut s)?;
                                tool_calls_revision = Some(db.tool_calls_revision());
                            } else {
                                s.sessions = db.sessions()?;
                            }
                            s.services = db.services()?;
                            s.paused = db.paused()?;
                            Ok(Some(s))
                        }
                        Request::Ingest { event } => {
                            let inserted = db.ingest(&event)?;
                            if inserted
                                && matches!(
                                    event.change,
                                    Change::TurnSnapshot(_)
                                        | Change::Submitted
                                        | Change::Generating
                                        | Change::Ready { .. }
                                )
                            {
                                let tracked = db.session(&event.source_id, &event.session_id)?;
                                if tracked.browser_site() == Some("ChatGPT")
                                    && tracked.connected()
                                    && !db.is_paused(&tracked.source)
                                    && let Some(request) = tracked
                                        .current()
                                        .map(|run| run.request.clone())
                                        .filter(|req| !req.is_empty())
                                {
                                    let key = (tracked.source.clone(), tracked.id.clone());
                                    let needs_refresh = {
                                        let mut store = prompts.lock().unwrap();
                                        let cached = store
                                            .request_id(&tracked.source, &tracked.id)
                                            .map(str::to_owned);
                                        if cached.as_deref().is_some_and(|id| id != request) {
                                            store.remove(&tracked.source, &tracked.id);
                                        }
                                        cached.as_deref() != Some(request.as_str())
                                    };
                                    if needs_refresh
                                        && let Ok((profile, _)) = browser_target(&tracked, true)
                                    {
                                        let mut attempts = browser_prompt_attempts.lock().unwrap();
                                        if attempts.get(&key).map(String::as_str)
                                            != Some(request.as_str())
                                        {
                                            attempts.insert(key, request.clone());
                                            post_ingest_browser_fetch = Some((
                                                profile.to_owned(),
                                                tracked.source,
                                                tracked.id,
                                                request,
                                            ));
                                        }
                                    }
                                }
                            }
                            Ok(None)
                        }
                        Request::Hook { mut hook } => {
                            let submitted_prompt = (hook.hook_event_name == "UserPromptSubmit")
                                .then(|| hook.prompt.take())
                                .flatten();
                            let turn_id = hook.turn_id.clone();
                            let session_id = hook.session_id.clone();
                            let paused = db.is_paused("Claude Code");
                            let s = db.session("Claude Code", &hook.session_id)?;
                            let now_ms = chrono::Utc::now().timestamp_millis();
                            let tool_call = (!paused)
                                .then(|| hooks::extract_tool_call(&hook, &s, now_ms))
                                .flatten();
                            for mut e in hooks::normalize(hook, &s)? {
                                e.seq = db.next_seq(&e.source_id, &e.observer_id, e.epoch)?;
                                db.ingest(&e)?;
                            }
                            if let Some(rec) = tool_call {
                                db.upsert_tool_calls(&[rec])?;
                            }
                            if !paused && let Some((ws, sess)) = pre_resolved_workspaces {
                                let _ = db.upsert_workspace_identities(&ws, &sess, now_ms);
                            }
                            if !paused && let Some(text) = submitted_prompt {
                                prompts.lock().unwrap().set(
                                    "Claude Code",
                                    session_id,
                                    turn_id,
                                    &text,
                                    now_ms,
                                );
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
                            if !enabled {
                                prompts.lock().unwrap().clear_source(&source);
                                browser_prompt_attempts
                                    .lock()
                                    .unwrap()
                                    .retain(|(src, _), _| src != &source);
                            } else {
                                nudge_rescan = true;
                            }
                            Ok(None)
                        }
                        Request::Inventory { report } => {
                            db.inventory(&report)?;
                            if let Some((ws, sess)) = pre_resolved_workspaces {
                                let now_ms = chrono::Utc::now().timestamp_millis();
                                let _ = db.upsert_workspace_identities(&ws, &sess, now_ms);
                            }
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
                        Request::AckResults { targets, value } => {
                            db.ack_results(&targets, value)?;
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
                        Request::AckAllIssues { sessions } => {
                            db.ack_all_issues(sessions.as_deref())?;
                            Ok(None)
                        }
                    }
                };
                if want_prompt_revision && result.is_ok() {
                    prompt_revision = Some(prompts.lock().unwrap().revision());
                }
                if nudge_rescan {
                    rescan.nudge();
                }
                if let Some((profile, source, session, request)) = post_ingest_browser_fetch {
                    let browsers = browsers.clone();
                    let db = db.clone();
                    let prompts = prompts.clone();
                    thread::spawn(move || {
                        if let Ok(text) = browsers.prompt(
                            &profile,
                            source.clone(),
                            session.clone(),
                            request.clone(),
                        ) {
                            let still_valid = {
                                let store = db.lock().unwrap();
                                !store.is_paused(&source)
                                    && store
                                        .session(&source, &session)
                                        .is_ok_and(|current| prompt_matches(&current, &request))
                            };
                            if still_valid {
                                prompts.lock().unwrap().set_preview(
                                    source,
                                    session,
                                    Some(request),
                                    prompt::PromptPreview {
                                        text: text.text,
                                        truncated: text.truncated,
                                    },
                                    chrono::Utc::now().timestamp_millis(),
                                );
                            }
                        }
                    });
                }
                result
            })();
            let reply = match reply {
                Ok(s) => Reply {
                    browser_coverage,
                    collector_version: s.as_ref().map(|_| env!("CARGO_PKG_VERSION").into()),
                    collector_build: s.as_ref().map(|_| aitm::COLLECTOR_BUILD_ID.into()),
                    snapshot: s,
                    usage: usage_page,
                    usage_events: event_page,
                    workspace_catalog,
                    tool_calls: tool_calls_page,
                    tool_call_stats,
                    command_stats,
                    tool_model_filtered,
                    tool_calls_revision,
                    error: None,
                    error_code: None,
                    error_detail: None,
                    prompt,
                    prompts: session_prompts,
                    prompt_revision,
                    quota_history,
                    session_tool_rollups,
                },
                Err(e) => {
                    let (error_code, error_detail) =
                        if let Some(ipc) = e.downcast_ref::<aitm::ipc::IpcError>() {
                            (Some(ipc.code), ipc.detail.clone())
                        } else {
                            (None, None)
                        };
                    Reply {
                        browser_coverage: None,
                        collector_version: None,
                        collector_build: None,
                        snapshot: None,
                        usage: None,
                        usage_events: None,
                        workspace_catalog: None,
                        tool_calls: None,
                        tool_call_stats: None,
                        command_stats: None,
                        tool_model_filtered: false,
                        tool_calls_revision: None,
                        error: Some(e.to_string()),
                        error_code,
                        error_detail,
                        prompt: None,
                        prompts: None,
                        prompt_revision: None,
                        quota_history: None,
                        session_tool_rollups: None,
                    }
                }
            };
            let _ = write_json(&mut stream, &reply);
        });
    }
    Ok(())
}

fn sync_workspaces_from_sidecar(
    db: &Arc<Mutex<Store>>,
    sidecar_path: Option<&std::path::Path>,
    backfill_done: &std::sync::atomic::AtomicBool,
) {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let (mut ws_upserts, mut sess_upserts) = sidecar_path
        .map(workspace::resolve_sidecar_file)
        .unwrap_or_default();

    let (bf_ws, bf_sess) = workspace::collect_default_provider_backfill();
    ws_upserts.extend(bf_ws);
    sess_upserts.extend(bf_sess);

    if !ws_upserts.is_empty() || !sess_upserts.is_empty() {
        let mut store = db.lock().unwrap();
        let _ = store.upsert_workspace_identities(&ws_upserts, &sess_upserts, now_ms);
    }

    // Probe path existence outside Store's lock so deleted worktrees get stamped
    // with `path_missing_since` without ever losing repo/worktree attribution.
    let entries = db
        .lock()
        .unwrap()
        .workspace_catalog()
        .map(|c| c.entries)
        .unwrap_or_default();
    let (missing, present) = workspace::probe_path_existence(&entries);
    if !missing.is_empty() || !present.is_empty() {
        let _ = db
            .lock()
            .unwrap()
            .mark_missing_worktrees(&missing, &present, now_ms);
    }
    backfill_done.store(true, std::sync::atomic::Ordering::Release);
}

fn prompt_matches(session: &Session, request: &str) -> bool {
    session.browser_site() == Some("ChatGPT")
        && session.connected()
        && !request.is_empty()
        && session.current().is_some_and(|run| run.request == request)
}

fn browser_target(session: &Session, require_live: bool) -> Result<(&str, u32)> {
    let site = session
        .browser_site()
        .ok_or_else(|| aitm::ipc::IpcError::new(aitm::ipc::IpcErrorCode::NotChromeConversation))?;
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
        .ok_or_else(|| {
            aitm::ipc::IpcError::new(aitm::ipc::IpcErrorCode::NoObservedChromeTab).into()
        })
}
fn strip_exe_suffix(name: &str) -> &str {
    if name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(".exe") {
        &name[..name.len() - 4]
    } else {
        name
    }
}

fn needs_script_inspection(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let base = strip_exe_suffix(name);
    base.eq_ignore_ascii_case("node")
        || base.eq_ignore_ascii_case("bun")
        || base
            .get(..6)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("python"))
}

fn classify_other_process(name: &OsStr) -> Option<&'static str> {
    let text = name.to_string_lossy();
    if aitm::contains_lowercase(&text, "google chrome") {
        return Some("Chrome 전체");
    }
    let base = strip_exe_suffix(&text);
    if base.eq_ignore_ascii_case("chrome") {
        return Some("Chrome 전체");
    }
    if base.eq_ignore_ascii_case("claude") {
        Some("Claude Code")
    } else if base.eq_ignore_ascii_case("ollama") {
        Some("Ollama")
    } else if base.eq_ignore_ascii_case("openclaw") {
        Some("OpenClaw")
    } else if base.eq_ignore_ascii_case("orca") {
        Some("Orca")
    } else {
        None
    }
}

fn recover_offline(
    store: &Mutex<Store>,
    rescan: &Weak<RescanTrigger>,
    requests: mpsc::Receiver<()>,
) {
    while requests.recv().is_ok() {
        // Drop the temporary strong reference before touching the store. Dropping
        // the last request handle then closes the channel even during recovery.
        let Some((_, waiters)) = rescan.upgrade().map(|trigger| trigger.take()) else {
            break;
        };
        if let Err(e) = discovery::recover_offline_now(store) {
            eprintln!("Offline recovery: {e}");
        } else {
            for waiter in waiters {
                let _ = waiter.try_send(());
            }
        }
    }
}

fn sample(
    out: Arc<Mutex<Snapshot>>,
    store: Arc<Mutex<Store>>,
    discovery: Option<(mpsc::SyncSender<discovery::Probe>, Arc<RescanTrigger>)>,
) {
    let mut sys = System::new();
    let mut inspected = HashSet::<(Pid, u64)>::new();
    let mut tracked_pids = Vec::<Pid>::new();
    let mut previous = false;
    let mut next_probe = std::time::Instant::now();
    let mut next_full_scan = std::time::Instant::now();
    let cpu_refresh = CpuRefreshKind::nothing().with_cpu_usage();
    let mem_refresh = MemoryRefreshKind::nothing().with_ram();
    let proc_metrics_refresh = ProcessRefreshKind::nothing().with_cpu().with_memory();
    let base_refresh = RefreshKind::nothing()
        .with_cpu(cpu_refresh)
        .with_memory(mem_refresh)
        .with_processes(proc_metrics_refresh);
    let script_refresh = ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::OnlyIfNotSet)
        .with_exe(UpdateKind::OnlyIfNotSet);
    let candidate_refresh = ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::OnlyIfNotSet)
        .with_cwd(UpdateKind::Always)
        .with_environ(UpdateKind::OnlyIfNotSet);
    loop {
        let (forced, waiters) = discovery
            .as_ref()
            .map_or_else(|| (false, Vec::new()), |(_, rescan)| rescan.take());
        let now_instant = std::time::Instant::now();
        let due = discovery.is_some() && (forced || now_instant >= next_probe);
        let full_scan = !previous || forced || due || now_instant >= next_full_scan;
        let bound = store.lock().unwrap().bound_sessions().unwrap_or_default();
        if full_scan {
            sys.refresh_specifics(base_refresh);
            next_full_scan = now_instant + Duration::from_secs(8);
            inspected
                .retain(|(pid, start)| sys.process(*pid).is_some_and(|p| p.start_time() == *start));
            let inspect_pids: Vec<Pid> = sys
                .processes()
                .iter()
                .filter_map(|(&pid, p)| {
                    let key = (pid, p.start_time());
                    (needs_script_inspection(p.name()) && inspected.insert(key)).then_some(pid)
                })
                .collect();
            if !inspect_pids.is_empty() {
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&inspect_pids),
                    false,
                    script_refresh,
                );
            }
        } else {
            sys.refresh_cpu_specifics(cpu_refresh);
            sys.refresh_memory_specifics(mem_refresh);
            for (_, _, key) in &bound {
                let pid = Pid::from_u32(key.pid);
                if !tracked_pids.contains(&pid) {
                    tracked_pids.push(pid);
                }
            }
            if !tracked_pids.is_empty() {
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&tracked_pids),
                    true,
                    proc_metrics_refresh,
                );
            }
        }
        let mut groups = BTreeMap::new();
        let mut candidate_targets = Vec::new();
        let mut next_tracked = Vec::new();
        for (&pid, p) in sys.processes() {
            let name = if let Some(source) = discovery::application(p) {
                if due {
                    candidate_targets.push((pid, source));
                }
                source
            } else if let Some(other) = classify_other_process(p.name()) {
                other
            } else {
                continue;
            };
            next_tracked.push(pid);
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
        tracked_pids = next_tracked;
        let mut candidates = Vec::with_capacity(candidate_targets.len());
        if due && !candidate_targets.is_empty() {
            let pids: Vec<Pid> = candidate_targets.iter().map(|(pid, _)| *pid).collect();
            sys.refresh_processes_specifics(
                ProcessesToUpdate::Some(&pids),
                false,
                candidate_refresh,
            );
            for (pid, source) in candidate_targets {
                if let Some(p) = sys.process(pid)
                    && !discovery::summary_child(p)
                {
                    candidates.push(discovery::Candidate::new(p, source));
                }
            }
        }
        let mut retry_soon = false;
        if due && let Some((tx, rescan)) = &discovery {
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
        }
        let mut owners: BTreeMap<ProcessKey, Vec<(String, String)>> = BTreeMap::new();
        for (source, id, key) in bound {
            owners.entry(key).or_default().push((source, id));
        }
        let mut processes = vec![];
        for (key, owners) in owners {
            if owners.len() != 1 {
                continue;
            }
            let Some(p) = sys
                .process(Pid::from_u32(key.pid))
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
            let mut old_processes: HashMap<_, _> = previous_snapshot
                .processes
                .drain(..)
                .map(|old| ((old.source, old.session, old.usage.name), old.usage.history))
                .collect();
            for item in &mut processes {
                if let Some(history) = old_processes.remove(&(
                    item.source.clone(),
                    item.session.clone(),
                    item.usage.name.clone(),
                )) {
                    item.usage.history = history;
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
        let delay = if retry_soon {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(2)
        };
        if let Some((_, rescan)) = &discovery {
            rescan.wait(delay);
        } else {
            thread::sleep(delay);
        }
    }
}

#[cfg(test)]
mod rescan_tests {
    use super::*;

    #[test]
    fn timeout_is_not_scan_completion() {
        let error = RescanTrigger::default()
            .rescan_now(Duration::ZERO)
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<mpsc::RecvTimeoutError>(),
            Some(&mpsc::RecvTimeoutError::Timeout)
        );
    }

    #[test]
    fn offline_requests_coalesce_until_taken() {
        let (wake, requests) = mpsc::sync_channel(1);
        let trigger = RescanTrigger {
            offline_wake: Some(wake),
            ..RescanTrigger::default()
        };
        let (first, first_reply) = mpsc::sync_channel(1);
        let (second, second_reply) = mpsc::sync_channel(1);
        trigger.nudge();
        assert_eq!(requests.try_recv(), Ok(()));
        trigger.request(Some(first));
        trigger.request(Some(second));
        assert_eq!(requests.try_recv(), Err(mpsc::TryRecvError::Empty));
        let (requested, waiters) = trigger.take();
        assert!(requested);
        assert_eq!(waiters.len(), 2);
        // A failed recovery drops its waiters without acknowledging completion.
        drop(waiters);
        assert_eq!(
            first_reply.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        );
        assert_eq!(
            second_reply.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        );
        trigger.nudge();
        assert_eq!(requests.try_recv(), Ok(()));
        drop(trigger);
        assert_eq!(requests.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }

    #[test]
    fn offline_rescan_completes_without_process_sampling() -> Result<()> {
        use std::{env, path::PathBuf, process::Command};

        // Give the real discovery and recovery code isolated provider paths without
        // changing the environment of any other tests in the process.
        const PROFILE: &str = "AITM_RESCAN_TEST_PROFILE";
        const NAME: &str = "rescan_tests::offline_rescan_completes_without_process_sampling";
        let Some(profile) = env::var_os(PROFILE) else {
            let profile = tempfile::tempdir()?;
            let result = Command::new(env::current_exe()?)
                .args(["--exact", NAME])
                .env(PROFILE, profile.path())
                .env("AITM_AUTO_DISCOVERY", "0")
                .env("CODEX_HOME", profile.path())
                .env("GEMINI_CLI_HOME", profile.path())
                .env("ORCA_DATA_DIR", profile.path())
                .output()?;
            let stdout = String::from_utf8_lossy(&result.stdout);
            ensure!(
                result.status.success() && stdout.contains("1 passed;"),
                "isolated rescan test failed\n{stdout}{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return Ok(());
        };
        let profile = PathBuf::from(profile);
        let session_id = "f52a6237-4a15-452b-a905-6e3e7dda639c";
        let rollout = profile.join("sessions/rollout.jsonl");
        fs::create_dir_all(rollout.parent().unwrap())?;
        fs::write(
            &rollout,
            concat!(
                r#"{"type":"event_msg","timestamp":"2026-01-01T00:00:00Z","payload":{"type":"task_started"}}"#,
                "\n",
                r#"{"type":"event_msg","timestamp":"2026-01-01T00:00:02Z","payload":{"type":"task_complete"}}"#,
                "\n"
            ),
        )?;
        {
            let codex_db = rusqlite::Connection::open(profile.join("state_5.sqlite"))?;
            codex_db.execute_batch(
                "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT,
                 model TEXT, git_branch TEXT, tokens_used INTEGER);",
            )?;
            codex_db.execute(
                "INSERT INTO threads VALUES (?1,?2,'/project',NULL,NULL,0)",
                (session_id, rollout.to_str().unwrap()),
            )?;
        }
        let mut store = Store::open(&profile.join("events.sqlite3"))?;
        let mut event: Event = serde_json::from_value(serde_json::json!({
            "schema_version": 1, "event_id": "started", "source_id": "Codex",
            "session_id": session_id, "observer_id": "local-discovery", "epoch": 1, "seq": 1,
            "observed_at": "2026-01-01T00:00:00Z", "evidence": "fixture",
            "kind": "agent.state", "payload": {"state": "working"}
        }))?;
        assert!(store.ingest(&event)?);
        event.event_id = "gap".into();
        event.seq = 2;
        event.observed_at += chrono::TimeDelta::seconds(1);
        event.change = Change::Lost;
        assert!(store.ingest(&event)?);
        assert!(store.session("Codex", session_id)?.observation_lost());
        let store = Arc::new(Mutex::new(store));
        let discovery = discovery::start(
            store.clone(),
            Arc::new(Mutex::new(prompt::PromptStore::default())),
        );
        assert!(discovery.is_none());
        let trigger = RescanTrigger::start(&store, discovery.is_some());

        // Leave the metrics sampler unscheduled. Under the old ordering there
        // was no worker to handle this request until the sampler ran.
        let guard = store.lock().unwrap();
        assert!(trigger.rescan_now(Duration::ZERO).is_err());
        assert_eq!(guard.session("Codex", session_id)?.recovered_outcome, None);
        drop(guard);
        trigger.rescan_now(Duration::from_secs(5))?;
        assert_eq!(
            store
                .lock()
                .unwrap()
                .session("Codex", session_id)?
                .recovered_outcome,
            Some(Outcome::Completed)
        );
        Ok(())
    }
}
