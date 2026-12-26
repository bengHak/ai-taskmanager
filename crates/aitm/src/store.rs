use crate::*;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

fn parse_issue_marker(
    kind: Option<String>,
    mark_count: Option<i64>,
    at: Option<i64>,
    run_id: Option<String>,
    last_observed: Option<i64>,
) -> Option<IssueMarker> {
    let kind = IssueKind::parse(kind.as_deref()?)?;
    let mark_count = usize::try_from(mark_count?).ok()?;
    Some(IssueMarker {
        kind,
        mark_count,
        at: at?,
        run_id: run_id.unwrap_or_default(),
        last_observed: last_observed.unwrap_or_default(),
    })
}

fn visible_session(s: &Session) -> bool {
    // A composer binding has no permanent URL. Retire its projection when
    // Chrome assigns a conversation ID or the tab disconnects, including in deltas.
    if s.id.starts_with("new:") && matches!(s.browser_site(), Some("Gemini" | "Grok")) {
        return s.connected();
    }
    !(s.source == "Hermes"
        && s.runs.is_empty()
        && s.results.is_empty()
        && s.observers.len() == 1
        && s.observers.contains_key("local-discovery")
        && s.local
            .as_ref()
            .and_then(|d| d.project.as_deref())
            .is_some_and(discovery::hermes_model_probe))
}

fn pending_local_recovery(s: &Session) -> bool {
    s.runs.is_empty()
        && s.observers.len() == 1
        && s.observers.get("local-discovery") == Some(&false)
        && s.observation_lost()
}

pub(crate) fn pending_orca_recovery(s: &Session) -> bool {
    pending_local_recovery(s)
        || (s.source == "Orca"
            && s.runs.is_empty()
            && s.observation_lost()
            && s.observers.len() == 1
            && s.observers
                .keys()
                .any(|id| id == "agent-list" || id.starts_with("agent-list/")))
}

fn pending_codex_recovery(s: &Session) -> bool {
    s.source == "Codex" && pending_local_recovery(s)
}

pub(crate) const CODEX_EXEC_RECOVERY_EVIDENCE: &str = "Codex 로컬 기록에서 턴 완료 확인";

pub(crate) fn interrupted_codex_stream(s: &Session) -> Option<&str> {
    let (id, run) = s.current_run()?;
    let first = s.marks.first()?;
    let gap = s.marks.last()?;
    (s.source == "Codex"
        && s.runs.len() == 1
        && s.observers.len() == 1
        && s.observers.get(id) == Some(&false)
        && s.observed.get(id) == Some(&gap.at)
        && run.request == *id
        && uuid::Uuid::parse_str(id).is_ok_and(|id| id.get_version_num() == 4)
        && matches!(run.phase, Phase::Generating | Phase::Tool)
        && s.agent_state.is_none()
        && first.phase == Phase::Generating
        && first.at == s.since
        && gap.phase == Phase::Gap
        && gap.at == s.last
        && s.marks
            .iter()
            .all(|m| m.run == *id && m.evidence == crate::streams::STREAM_EVIDENCE))
    .then_some(id)
}

pub(crate) fn codex_stream_completion_at(
    db: &Connection,
    s: &Session,
    proof: &telemetry::CodexExecCompletion,
    now: i64,
) -> Result<Option<i64>> {
    let Some(run) = interrupted_codex_stream(s) else {
        return Ok(None);
    };
    // Require the freshly created, single-turn exec rollout to bracket the
    // original stream observations. A later turn in the thread cannot qualify.
    if proof.started_at > s.since
        || s.since.saturating_sub(proof.created_at) > 5_000
        || proof.ended_at <= s.last.max(s.progress)
        || proof.ended_at > now
    {
        return Ok(None);
    }
    let settings: Option<(bool, i64)> = db
        .query_row(
            "SELECT enabled,since FROM observation_settings WHERE source='Codex'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if settings.is_some_and(|(enabled, since)| !enabled || s.since < since) {
        return Ok(None);
    }
    // Check the persisted producer sequence. Observer and run names alone are
    // also available to inventory or unrelated replay clients.
    let mut query = db.prepare(
        "SELECT body FROM events WHERE source='Codex' AND observer=? ORDER BY epoch,seq",
    )?;
    let mut rows = query.query([run])?;
    let mut prior_at = 0;
    for (index, mark) in s.marks.iter().enumerate() {
        let Some(row) = rows.next()? else {
            return Ok(None);
        };
        let event: Event = serde_json::from_str(&row.get::<_, String>(0)?)?;
        let seq = i64::try_from(index)? + 1;
        let phase = match event.change {
            Change::Generating => Phase::Generating,
            Change::Tool if index > 0 => Phase::Tool,
            Change::Lost if index + 1 == s.marks.len() => Phase::Gap,
            _ => return Ok(None),
        };
        if event.event_id != format!("{run}-{seq}")
            || event.source_id != s.source
            || event.session_id != s.id
            || event.observer_id != run
            || event.request_id != run
            || event.run_id != run
            || event.epoch != 0
            || event.seq != seq
            || event.evidence != crate::streams::STREAM_EVIDENCE
            || event.call_id != mark.call
            || (index == 0 && !event.call_id.is_empty())
            || event.observed_at.timestamp_millis() != mark.at
            || mark.at < prior_at
            || phase != mark.phase
        {
            return Ok(None);
        }
        prior_at = mark.at;
    }
    Ok((rows.next()?.is_none() && proof.unchanged()).then_some(proof.ended_at))
}

fn pending_antigravity_recovery(s: &Session) -> bool {
    s.source == "Antigravity" && pending_local_recovery(s)
}

fn fresh_terminal_time(s: &Session, at: i64) -> bool {
    fresh_terminal_time_at(s, at, chrono::Utc::now().timestamp_millis())
}

pub(crate) fn fresh_terminal_time_at(s: &Session, at: i64, checked: i64) -> bool {
    at > s.agent_state_at.max(s.since).max(s.progress)
        && at <= checked
        && s.local
            .as_ref()
            .and_then(|d| d.activity_at)
            .is_none_or(|active| at >= active)
}

fn preserve_sticky_local_details(
    prior: &crate::telemetry::LocalDetails,
    incoming: &mut crate::telemetry::LocalDetails,
) {
    if incoming.model.is_none() {
        incoming.model.clone_from(&prior.model);
    }
    if incoming.project.is_none() {
        incoming.project.clone_from(&prior.project);
    }
    if incoming.branch.is_none() {
        incoming.branch.clone_from(&prior.branch);
    }
    if incoming.codex_home.is_none() {
        incoming.codex_home.clone_from(&prior.codex_home);
    }
    if incoming.antigravity_home.is_none() {
        incoming
            .antigravity_home
            .clone_from(&prior.antigravity_home);
    }
    if incoming.parent_session_id.is_none() {
        incoming
            .parent_session_id
            .clone_from(&prior.parent_session_id);
    }
    if incoming.input.is_none() {
        incoming.input = prior.input;
    }
    if incoming.output.is_none() {
        incoming.output = prior.output;
    }
    if incoming.cached.is_none() {
        incoming.cached = prior.cached;
    }
    if incoming.total.is_none() {
        incoming.total = prior.total;
    }
    if incoming.context.is_none() {
        incoming.context = prior.context;
    }
    if incoming.limit.is_none() {
        incoming.limit = prior.limit;
    }
    if incoming.turns.is_none() {
        incoming.turns = prior.turns;
    }
    if incoming.last_operation.is_none() {
        incoming.last_operation.clone_from(&prior.last_operation);
    }
    incoming.activity_at = match (prior.activity_at, incoming.activity_at) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    };
    if incoming.quotas.is_empty() && !prior.quotas.is_empty() {
        incoming.quotas.clone_from(&prior.quotas);
    }
}

fn retain_sticky_local_details(
    prior: &crate::telemetry::LocalDetails,
    prior_parent: Option<String>,
) -> Option<crate::telemetry::LocalDetails> {
    let mut retained = crate::telemetry::LocalDetails {
        parent_session_id: prior_parent,
        ..Default::default()
    };
    preserve_sticky_local_details(prior, &mut retained);
    (retained != crate::telemetry::LocalDetails::default()).then_some(retained)
}

fn merge_speed_samples(speeds: &mut Vec<(i64, f64)>, samples: Vec<(i64, f64)>) -> bool {
    let mut merged: std::collections::BTreeMap<i64, f64> = speeds.iter().copied().collect();
    for (ts, rate) in samples {
        if ts > 0 && rate.is_finite() && rate > 0.0 {
            merged.insert(ts, rate);
        }
    }
    let mut next_speeds: Vec<(i64, f64)> = merged.into_iter().collect();
    if next_speeds.len() > 240 {
        next_speeds.drain(..next_speeds.len() - 240);
    }
    if *speeds != next_speeds {
        *speeds = next_speeds;
        true
    } else {
        false
    }
}

const COMMAND_CANDIDATES: &str =
    "(t.category='shell' OR (t.source='OpenClaw' AND lower(t.tool_name)='exec'))
     AND lower(t.tool_name) NOT IN ('write_stdin','command_status','send_command_input')";

enum CommandScan<'a> {
    Totals,
    Models,
    Sessions,
    Streaks(&'a str, &'a mut tool_calls::commands::StreakTracker),
}

pub struct Store(Connection, u64, u64);
impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut db = Connection::open(path)?;
        // Use the same fallback as scan_commands before COUNT, LIMIT and OFFSET.
        db.create_scalar_function(
            "aitm_command_failed",
            4,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8
                | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |args| {
                Ok(args
                    .get::<Option<bool>>(0)?
                    .or(tool_calls::commands::legacy_outcome(
                        args.get_raw(1).as_str()?,
                        args.get_raw(2).as_str()?,
                        args.get_raw(3).as_str()?,
                    ))
                    == Some(true))
            },
        )?;
        db.create_scalar_function(
            "aitm_matches_command",
            7,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8
                | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
            |args| {
                use tool_calls::commands::{matches_search, stored_command};
                let source = args.get_raw(0).as_str()?;
                let tool = args.get_raw(1).as_str()?;
                let origin = args.get_raw(2).as_str()?;
                let label = args.get_raw(3).as_str_or_null()?;
                let summary = args.get_raw(4).as_str_or_null()?;
                let name = args.get_raw(5).as_str()?;
                let search = args.get_raw(6).as_str()?;
                let command = stored_command(source, tool, origin, label, summary);
                Ok(command.is_some_and(|command| command.label() == name)
                    && matches_search(command, source, tool, search))
            },
        )?;
        db.execute_batch("PRAGMA journal_mode=WAL;
 PRAGMA synchronous=NORMAL;
 PRAGMA temp_store=MEMORY;
 PRAGMA cache_size=-8000;
 PRAGMA busy_timeout=5000;
 CREATE TABLE IF NOT EXISTS events(cursor INTEGER PRIMARY KEY,id TEXT NOT NULL UNIQUE,source TEXT NOT NULL,observer TEXT NOT NULL,epoch INTEGER NOT NULL,seq INTEGER NOT NULL,body TEXT NOT NULL,UNIQUE(source,observer,epoch,seq));
 CREATE TABLE IF NOT EXISTS observation_settings(source TEXT PRIMARY KEY,enabled INTEGER NOT NULL,since INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS inventory_watches(service TEXT PRIMARY KEY,source TEXT NOT NULL,observer TEXT NOT NULL,epoch INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS discovery_aliases(source TEXT NOT NULL,host_id TEXT NOT NULL,native_id TEXT NOT NULL,PRIMARY KEY(source,host_id));
 CREATE TABLE IF NOT EXISTS services(name TEXT PRIMARY KEY, body TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS sessions(source TEXT,id TEXT,body TEXT NOT NULL,PRIMARY KEY(source,id));
 CREATE TABLE IF NOT EXISTS issue_acknowledgements(source TEXT NOT NULL,id TEXT NOT NULL,kind TEXT NOT NULL,mark_count INTEGER NOT NULL,at INTEGER NOT NULL,run_id TEXT NOT NULL,last_observed INTEGER NOT NULL,acknowledged_at INTEGER NOT NULL,PRIMARY KEY(source,id));
 CREATE TABLE IF NOT EXISTS session_revisions(revision INTEGER PRIMARY KEY AUTOINCREMENT,source TEXT NOT NULL,id TEXT NOT NULL,UNIQUE(source,id));
 CREATE TRIGGER IF NOT EXISTS session_insert AFTER INSERT ON sessions BEGIN INSERT OR REPLACE INTO session_revisions(source,id) VALUES(NEW.source,NEW.id); END;
 CREATE TRIGGER IF NOT EXISTS session_update AFTER UPDATE ON sessions BEGIN INSERT OR REPLACE INTO session_revisions(source,id) VALUES(NEW.source,NEW.id); END;
 CREATE TRIGGER IF NOT EXISTS session_delete AFTER DELETE ON sessions BEGIN INSERT OR REPLACE INTO session_revisions(source,id) VALUES(OLD.source,OLD.id); END;
 CREATE INDEX IF NOT EXISTS idx_sessions_bound ON sessions(source,id,json_extract(coalesce(json_extract(body,'$.process'),CASE WHEN json_extract(body,'$.observers.local-discovery')=1 THEN json_extract(body,'$.local.process') END),'$.pid'),json_extract(coalesce(json_extract(body,'$.process'),CASE WHEN json_extract(body,'$.observers.local-discovery')=1 THEN json_extract(body,'$.local.process') END),'$.start')) WHERE coalesce(json_extract(body,'$.process'),CASE WHEN json_extract(body,'$.observers.local-discovery')=1 THEN json_extract(body,'$.local.process') END) IS NOT NULL;
 CREATE INDEX IF NOT EXISTS idx_sessions_local_live ON sessions(source,id,json_extract(body,'$.observed.local-discovery')) WHERE json_extract(body,'$.observers.local-discovery')=1;
 CREATE INDEX IF NOT EXISTS idx_sessions_web_live ON sessions(source,id) WHERE instr(json_extract(body,'$.observers'),':true')>0 AND substr(source,1,instr(source,' · ')-1) IN ('ChatGPT','Claude','Gemini','Grok') AND source NOT GLOB '*예시';
 CREATE INDEX IF NOT EXISTS idx_sessions_codex_recovery ON sessions(source,id) WHERE source='Codex' AND json_extract(body,'$.observers.local-discovery')=0 AND json_extract(body,'$.agent_state') IN ('working','blocked');
 CREATE INDEX IF NOT EXISTS idx_sessions_antigravity_recovery ON sessions(source,id) WHERE source='Antigravity' AND json_extract(body,'$.observers.local-discovery')=0 AND json_extract(body,'$.agent_state') IN ('working','blocked');
 CREATE INDEX IF NOT EXISTS idx_sessions_other_local_recovery ON sessions(source,id) WHERE source NOT IN ('Codex','Antigravity') AND json_extract(body,'$.observers.local-discovery')=0 AND json_extract(body,'$.agent_state') IN ('working','blocked');
 CREATE INDEX IF NOT EXISTS idx_discovery_aliases_native ON discovery_aliases(source,native_id);
 CREATE TABLE IF NOT EXISTS tool_calls(source TEXT NOT NULL,session_id TEXT NOT NULL,call_uid TEXT NOT NULL,provider_call_id TEXT,seq INTEGER NOT NULL DEFAULT 0,run_id TEXT,tool_name TEXT NOT NULL,canonical_name TEXT NOT NULL,category TEXT NOT NULL,target_summary TEXT,status TEXT NOT NULL,started_at INTEGER,ended_at INTEGER,duration_ms INTEGER,model TEXT,subagent INTEGER NOT NULL DEFAULT 0,origin TEXT NOT NULL,error_summary TEXT,updated_at INTEGER NOT NULL,command_label TEXT,command_failed INTEGER,PRIMARY KEY(source,session_id,call_uid));
 CREATE INDEX IF NOT EXISTS idx_tool_calls_session_time ON tool_calls(source,session_id,started_at DESC,seq DESC);
 CREATE INDEX IF NOT EXISTS idx_tool_calls_time ON tool_calls(started_at DESC,seq DESC);
 CREATE INDEX IF NOT EXISTS idx_tool_calls_name_time ON tool_calls(tool_name,started_at DESC);
 CREATE INDEX IF NOT EXISTS idx_tool_calls_canonical_time ON tool_calls(canonical_name,started_at DESC);
 CREATE INDEX IF NOT EXISTS idx_tool_calls_source_time ON tool_calls(source,started_at DESC);
 CREATE INDEX IF NOT EXISTS idx_tool_calls_status_time ON tool_calls(status,started_at DESC);
 CREATE TABLE IF NOT EXISTS tool_call_index_state(source TEXT NOT NULL,session_id TEXT NOT NULL,artifact_path TEXT NOT NULL,inode INTEGER,byte_offset INTEGER NOT NULL DEFAULT 0,file_len INTEGER NOT NULL DEFAULT 0,mtime_ns INTEGER NOT NULL DEFAULT 0,watermark_int INTEGER NOT NULL DEFAULT 0,updated_at INTEGER NOT NULL,PRIMARY KEY(source,session_id,artifact_path));
 CREATE TABLE IF NOT EXISTS workspace_identities(cwd_hash TEXT PRIMARY KEY,cwd TEXT NOT NULL UNIQUE,claude_slug_hash TEXT,folder_label TEXT NOT NULL,repo_id TEXT,repo_name TEXT,repo_root TEXT,git_common_dir TEXT,remote_url_norm TEXT,worktree_id TEXT,worktree_root TEXT,worktree_name TEXT,is_main_worktree INTEGER,last_branch TEXT,resolution_source TEXT NOT NULL,first_seen_at INTEGER NOT NULL,last_seen_at INTEGER NOT NULL,path_missing_since INTEGER);
 CREATE INDEX IF NOT EXISTS idx_workspace_claude_slug ON workspace_identities(claude_slug_hash);
 CREATE INDEX IF NOT EXISTS idx_workspace_remote ON workspace_identities(remote_url_norm);
 CREATE INDEX IF NOT EXISTS idx_workspace_repo ON workspace_identities(repo_id);
 CREATE TABLE IF NOT EXISTS session_workspaces(client TEXT NOT NULL,session_id TEXT NOT NULL,cwd_hash TEXT NOT NULL,git_branch TEXT,updated_at INTEGER NOT NULL,PRIMARY KEY(client,session_id));
 INSERT INTO session_revisions(source,id) SELECT source,id FROM sessions s WHERE NOT EXISTS(SELECT 1 FROM session_revisions r WHERE r.source=s.source AND r.id=s.id);")?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        for (name, column_sql) in [
            (
                "command_label",
                "ALTER TABLE tool_calls ADD COLUMN command_label TEXT",
            ),
            (
                "command_failed",
                "ALTER TABLE tool_calls ADD COLUMN command_failed INTEGER",
            ),
        ] {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('tool_calls') WHERE name=?)",
                [name],
                |r| r.get(0),
            )?;
            if !exists {
                tx.execute(column_sql, [])?;
            }
        }
        // Heal contradictory rows persisted by earlier indexers where a non-zero exit code
        // recorded `command_failed=1` while leaving `status='completed'`.
        tx.execute(
            "UPDATE tool_calls
             SET status='failed',
                 error_summary=coalesce(error_summary, 'command failed')
             WHERE status='completed' AND command_failed=1",
            [],
        )?;
        tx.commit()?;
        crate::usage::quota_history::init_schema(&db)?;
        let has_tools: bool = db
            .query_row("SELECT EXISTS(SELECT 1 FROM tool_calls LIMIT 1)", [], |r| {
                r.get(0)
            })
            .unwrap_or(false);
        let has_workspaces: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM workspace_identities LIMIT 1)",
                [],
                |r| r.get(0),
            )
            .unwrap_or(false);
        Ok(Self(db, u64::from(has_tools), u64::from(has_workspaces)))
    }
    pub fn sessions(&self) -> Result<Vec<Session>> {
        let mut q = self.0.prepare_cached(
            "SELECT s.body,a.kind,a.mark_count,a.at,a.run_id,a.last_observed
             FROM sessions s
             LEFT JOIN issue_acknowledgements a ON a.source=s.source AND a.id=s.id
             ORDER BY s.source,s.id",
        )?;
        let rows = q.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        })?;
        let sessions: Vec<Session> = rows
            .map(|row| {
                let (body, kind, mark_count, at, run_id, last_observed) = row?;
                let mut session: Session = serde_json::from_str(&body)?;
                session.acknowledged_issue =
                    parse_issue_marker(kind, mark_count, at, run_id, last_observed);
                Ok(session)
            })
            .collect::<Result<_>>()?;
        Ok(sessions.into_iter().filter(visible_session).collect())
    }
    pub fn session(&self, source: &str, id: &str) -> Result<Session> {
        load(&self.0, source, id)
    }
    pub fn ingest(&mut self, e: &Event) -> Result<bool> {
        let tx = self.0.transaction()?;
        let inserted = record(&tx, e)?;
        tx.commit()?;
        Ok(inserted)
    }
    pub fn rename(&mut self, source: &str, id: &str, title: &str) -> Result<()> {
        let title = title.trim();
        if !(title.chars().count() <= 80 && !title.chars().any(char::is_control)) {
            return Err(crate::ipc::IpcError::new(crate::ipc::IpcErrorCode::RenameInvalid).into());
        }
        let tx = self.0.transaction()?;
        let mut s = load(&tx, source, id)?;
        ensure!(!s.id.is_empty(), "unknown session");
        s.title = (!title.is_empty()).then(|| title.to_string());
        save(&tx, &s)?;
        tx.commit()?;
        Ok(())
    }
    pub fn ack(&mut self, source: &str, id: &str, result: &str, value: bool) -> Result<()> {
        let tx = self.0.transaction()?;
        let mut s = load(&tx, source, id)?;
        ensure!(s.results.contains_key(result), "unknown result");
        s.results.insert(result.into(), value);
        save(&tx, &s)?;
        tx.commit()?;
        Ok(())
    }
    /// Compare and update only the result IDs shown at click time. A stale
    /// selection rolls back the entire batch, including during undo.
    pub fn ack_results(
        &mut self,
        targets: &[(String, String, Vec<String>)],
        value: bool,
    ) -> Result<()> {
        ensure!(!targets.is_empty(), "empty result batch");
        let tx = self.0.transaction()?;
        for (source, id, results) in targets {
            let mut session = load(&tx, source, id)?;
            ensure!(
                !results.is_empty() && !session.id.is_empty(),
                "unknown result batch"
            );
            for result in results {
                ensure!(
                    session.results.get(result) == Some(&!value),
                    "result changed"
                );
                session.results.insert(result.clone(), value);
            }
            save(&tx, &session)?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn ack_issue(
        &mut self,
        source: &str,
        id: &str,
        acknowledged: bool,
    ) -> Result<Option<IssueMarker>> {
        let tx = self.0.transaction()?;
        let mut s = load(&tx, source, id)?;
        ensure!(!s.id.is_empty(), "unknown session");
        let marker = if acknowledged {
            let marker = s
                .current_issue()
                .ok_or_else(|| crate::ipc::IpcError::new(crate::ipc::IpcErrorCode::NoIssueToAck))?;
            let now = chrono::Utc::now().timestamp_millis();
            tx.execute(
                "INSERT OR REPLACE INTO issue_acknowledgements(source,id,kind,mark_count,at,run_id,last_observed,acknowledged_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    source,
                    id,
                    marker.kind.as_str(),
                    i64::try_from(marker.mark_count)?,
                    marker.at,
                    marker.run_id,
                    marker.last_observed,
                    now
                ],
            )?;
            s.acknowledged_issue = Some(marker.clone());
            Some(marker)
        } else {
            tx.execute(
                "DELETE FROM issue_acknowledgements WHERE source=? AND id=?",
                params![source, id],
            )?;
            s.acknowledged_issue = None;
            None
        };
        save(&tx, &s)?;
        tx.commit()?;
        Ok(marker)
    }
    pub fn ack_all_issues(&mut self, targets: Option<&[(String, String)]>) -> Result<usize> {
        let tx = self.0.transaction()?;
        let now = chrono::Utc::now().timestamp_millis();
        let candidates: Vec<Session> = match targets {
            Some(keys) => {
                let mut seen = std::collections::BTreeSet::new();
                let mut out = Vec::new();
                for (source, id) in keys {
                    if !seen.insert((source.as_str(), id.as_str())) {
                        continue;
                    }
                    let s = load(&tx, source, id)?;
                    if !s.id.is_empty() && visible_session(&s) {
                        out.push(s);
                    }
                }
                out
            }
            None => {
                let mut q = tx.prepare_cached(
                    "SELECT s.body,a.kind,a.mark_count,a.at,a.run_id,a.last_observed
                     FROM sessions s
                     LEFT JOIN issue_acknowledgements a ON a.source=s.source AND a.id=s.id
                     ORDER BY s.source,s.id",
                )?;
                let rows = q.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<i64>>(2)?,
                        r.get::<_, Option<i64>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<i64>>(5)?,
                    ))
                })?;
                let mut out = Vec::new();
                for row in rows {
                    let (body, kind, mark_count, at, run_id, last_observed) = row?;
                    let mut session: Session = serde_json::from_str(&body)?;
                    session.acknowledged_issue =
                        parse_issue_marker(kind, mark_count, at, run_id, last_observed);
                    if visible_session(&session) {
                        out.push(session);
                    }
                }
                out
            }
        };
        let mut count = 0usize;
        for mut s in candidates {
            if !s.has_unacknowledged_issue() {
                continue;
            }
            let Some(marker) = s.current_issue() else {
                continue;
            };
            tx.execute(
                "INSERT OR REPLACE INTO issue_acknowledgements(source,id,kind,mark_count,at,run_id,last_observed,acknowledged_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                params![
                    s.source,
                    s.id,
                    marker.kind.as_str(),
                    i64::try_from(marker.mark_count)?,
                    marker.at,
                    marker.run_id,
                    marker.last_observed,
                    now
                ],
            )?;
            s.acknowledged_issue = Some(marker);
            save(&tx, &s)?;
            count += 1;
        }
        tx.commit()?;
        Ok(count)
    }
}
fn record(tx: &rusqlite::Transaction, e: &Event) -> Result<bool> {
    Ok(record_inner(tx, e, true)?.0)
}

fn record_inner(
    tx: &rusqlite::Transaction,
    e: &Event,
    persist_session: bool,
) -> Result<(bool, Option<Session>)> {
    e.validate()?;
    let settings: Option<(bool, i64)> = tx
        .prepare_cached("SELECT enabled,since FROM observation_settings WHERE source=?")?
        .query_row([&e.source_id], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    if settings.is_some_and(|(enabled, since)| !enabled || e.observed_at.timestamp_millis() < since)
    {
        return Ok((false, None));
    }
    let previous: Option<(i64, i64)> = tx
        .prepare_cached(
            "SELECT epoch,seq FROM events WHERE source=?1 AND observer=?2 ORDER BY epoch DESC,seq DESC LIMIT 1",
        )?
        .query_row(params![e.source_id, e.observer_id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?;
    let body = serde_json::to_string(e)?;
    let n = tx
        .prepare_cached(
            "INSERT OR IGNORE INTO events(id,source,observer,epoch,seq,body) VALUES(?,?,?,?,?,?)",
        )?
        .execute(params![
            e.event_id,
            e.source_id,
            e.observer_id,
            e.epoch,
            e.seq,
            body
        ])?;
    if n == 0 {
        let original: Option<String> = tx
            .prepare_cached("SELECT body FROM events WHERE id=?")?
            .query_row(params![e.event_id], |r| r.get(0))
            .optional()?;
        ensure!(
            original.as_deref() == Some(&body),
            "event identity conflict"
        );
        return Ok((false, None));
    }
    if previous.is_none_or(|p| (e.epoch, e.seq) > p) {
        let mut s = load(tx, &e.source_id, &e.session_id)?;
        let missed =
            previous.is_some_and(|(epoch, seq)| epoch != e.epoch || e.seq.saturating_sub(seq) > 1);
        if missed
            && !matches!(e.change, Change::Lost)
            && s.observers.get(&e.observer_id) == Some(&true)
        {
            let mut gap = e.clone();
            gap.change = Change::Lost;
            gap.evidence = "관측 세대 변경 또는 이벤트 누락".into();
            let at = s.observed.get(&e.observer_id).copied().unwrap_or(s.last);
            gap.observed_at = chrono::DateTime::from_timestamp_millis(at).unwrap_or(e.observed_at);
            s.apply(&gap);
        }
        s.apply(e);
        if persist_session {
            save(tx, &s)?;
        }
        return Ok((true, Some(s)));
    }
    Ok((true, None))
}
fn load(db: &Connection, source: &str, id: &str) -> Result<Session> {
    let raw = db
        .prepare_cached(
            "SELECT s.body,a.kind,a.mark_count,a.at,a.run_id,a.last_observed
             FROM sessions s
             LEFT JOIN issue_acknowledgements a ON a.source=s.source AND a.id=s.id
             WHERE s.source=? AND s.id=?",
        )?
        .query_row(params![source, id], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        })
        .optional()?;
    Ok(match raw {
        Some((body, kind, mark_count, at, run_id, last_observed)) => {
            let mut session: Session = serde_json::from_str(&body)?;
            session.acknowledged_issue =
                parse_issue_marker(kind, mark_count, at, run_id, last_observed);
            session
        }
        None => Session::default(),
    })
}
fn save(db: &Connection, s: &Session) -> Result<()> {
    db.prepare_cached("INSERT OR REPLACE INTO sessions VALUES(?,?,?)")?
        .execute(params![s.source, s.id, serde_json::to_string(s)?])?;
    Ok(())
}
impl Store {
    pub(crate) fn recover_codex_stream(
        &mut self,
        id: &str,
        proof: &telemetry::CodexExecCompletion,
    ) -> Result<bool> {
        let tx = self.0.transaction()?;
        let mut s = load(&tx, "Codex", id)?;
        let now = chrono::Utc::now().timestamp_millis();
        let Some(at) = codex_stream_completion_at(&tx, &s, proof, now)? else {
            return Ok(false);
        };
        let (run_id, run) = s.runs.iter_mut().next().context("missing stream run")?;
        run.phase = Phase::Completed;
        run.at = at;
        s.progress = at;
        s.marks.push(Mark {
            at,
            phase: Phase::Completed,
            run: run_id.clone(),
            call: String::new(),
            evidence: CODEX_EXEC_RECOVERY_EVIDENCE.into(),
        });
        save(&tx, &s)?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn local_recovery_candidates(&self) -> Result<Vec<Session>> {
        let mut q = self.0.prepare_cached(
            "SELECT body FROM sessions WHERE source='Codex'
                AND json_extract(body,'$.observers.local-discovery')=0
                AND json_extract(body,'$.agent_state') IN ('working','blocked')
                AND NOT EXISTS (SELECT 1 FROM observation_settings o WHERE o.source=sessions.source AND o.enabled=0)
             UNION ALL
             SELECT body FROM sessions WHERE source='Antigravity'
                AND json_extract(body,'$.observers.local-discovery')=0
                AND json_extract(body,'$.agent_state') IN ('working','blocked')
                AND NOT EXISTS (SELECT 1 FROM observation_settings o WHERE o.source=sessions.source AND o.enabled=0)
             UNION ALL
             SELECT body FROM sessions WHERE source NOT IN ('Codex','Antigravity')
                AND json_extract(body,'$.observers.local-discovery')=0
                AND json_extract(body,'$.agent_state') IN ('working','blocked')
                AND NOT EXISTS (SELECT 1 FROM observation_settings o WHERE o.source=sessions.source AND o.enabled=0)",
        )?;
        let rows = q.query_map([], |r| r.get::<_, String>(0))?;
        let sessions: Vec<Session> = rows
            .map(|s| Ok(serde_json::from_str(&s?)?))
            .collect::<Result<_>>()?;
        Ok(sessions
            .into_iter()
            .filter(pending_local_recovery)
            .collect())
    }

    pub(crate) fn codex_recovery_candidates(&self) -> Result<Vec<Session>> {
        let mut q = self.0.prepare_cached(
            "SELECT body FROM sessions WHERE source='Codex'
            AND json_extract(body,'$.observers.local-discovery')=0
            AND json_extract(body,'$.agent_state') IN ('working','blocked')
            AND NOT EXISTS (SELECT 1 FROM observation_settings WHERE source='Codex' AND enabled=0)",
        )?;
        let rows = q.query_map([], |r| r.get::<_, String>(0))?;
        let sessions: Vec<Session> = rows
            .map(|s| Ok(serde_json::from_str(&s?)?))
            .collect::<Result<_>>()?;
        Ok(sessions
            .into_iter()
            .filter(pending_codex_recovery)
            .collect())
    }

    pub(crate) fn antigravity_recovery_candidates(&self) -> Result<Vec<Session>> {
        let mut q = self.0.prepare_cached(
            "SELECT body FROM sessions WHERE source='Antigravity'
            AND json_extract(body,'$.observers.local-discovery')=0
            AND json_extract(body,'$.agent_state') IN ('working','blocked')
            AND NOT EXISTS (SELECT 1 FROM observation_settings WHERE source='Antigravity' AND enabled=0)",
        )?;
        let rows = q.query_map([], |r| r.get::<_, String>(0))?;
        let sessions: Vec<Session> = rows
            .map(|s| Ok(serde_json::from_str(&s?)?))
            .collect::<Result<_>>()?;
        Ok(sessions
            .into_iter()
            .filter(pending_antigravity_recovery)
            .collect())
    }

    pub(crate) fn alias_hosts_for_native(
        &self,
        source: &str,
        native_id: &str,
    ) -> Result<Vec<String>> {
        let mut q = self.0.prepare_cached(
            "SELECT host_id FROM discovery_aliases WHERE source=? AND native_id=?",
        )?;
        Ok(q.query_map(params![source, native_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn reconcile_discovery_alias(
        &mut self,
        source: &str,
        host_id: &str,
        native_id: &str,
    ) -> Result<bool> {
        if host_id == native_id || self.is_paused(source) {
            return Ok(false);
        }
        let tx = self.0.transaction()?;
        let (changed, tools_migrated) = merge_discovery_alias(&tx, source, host_id, native_id)?;
        tx.commit()?;
        if tools_migrated {
            self.1 = self.1.wrapping_add(1);
        }
        Ok(changed)
    }

    pub(crate) fn recover_codex_turn(
        &mut self,
        id: &str,
        end: telemetry::CodexTurnEnd,
    ) -> Result<bool> {
        let tx = self.0.transaction()?;
        let mut session = load(&tx, "Codex", id)?;
        let settings: Option<(bool, i64)> = tx
            .query_row(
                "SELECT enabled,since FROM observation_settings WHERE source='Codex'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if !pending_codex_recovery(&session)
            || settings.is_some_and(|(enabled, since)| !enabled || end.at < since)
            || !fresh_terminal_time(&session, end.at)
        {
            return Ok(false);
        }
        // Recover the terminal state from the provider's log without reopening the observer.
        session.agent_state = Some(AgentState::Done);
        session.agent_state_at = end.at;
        session.recovered_outcome = Some(end.outcome);
        session.progress = session.progress.max(end.at);
        let phase = Phase::from_outcome(end.outcome);
        let local = session.local.get_or_insert_with(Default::default);
        local.state = Some(AgentState::Done);
        local.activity_at = Some(end.at);
        let ko_phase = phase.label_for(crate::locale::Locale::Ko);
        local.last_operation = Some(format!("턴 {ko_phase}"));
        session.marks.push(Mark {
            at: end.at,
            phase,
            run: String::new(),
            call: String::new(),
            evidence: format!("Codex 로컬 기록에서 턴 {ko_phase} 확인"),
        });
        session.marks.sort_by_key(|mark| mark.at);
        save(&tx, &session)?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn recover_antigravity_turn(
        &mut self,
        id: &str,
        end: telemetry::AntigravityTurnEnd,
    ) -> Result<bool> {
        let tx = self.0.transaction()?;
        let mut session = load(&tx, "Antigravity", id)?;
        let settings: Option<(bool, i64)> = tx
            .query_row(
                "SELECT enabled,since FROM observation_settings WHERE source='Antigravity'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        let Some(at) = end.at else {
            return Ok(false);
        };
        if !pending_antigravity_recovery(&session)
            || session.recovered_outcome.is_some()
            || settings.is_some_and(|(enabled, since)| !enabled || at < since)
            || !fresh_terminal_time(&session, at)
        {
            return Ok(false);
        }
        let outcome = end.killed.then_some(Outcome::Interrupted);
        session.agent_state = Some(AgentState::Done);
        session.agent_state_at = at;
        session.recovered_outcome = outcome;
        session.progress = session.progress.max(at);
        // An IDLE summary proves there is no active turn. It carries no execution outcome.
        let phase = outcome.map_or(Phase::Inactive, Phase::from_outcome);
        let local = session.local.get_or_insert_with(Default::default);
        local.state = Some(AgentState::Done);
        local.activity_at = Some(local.activity_at.map_or(at, |prev| prev.max(at)));
        let ko_phase = phase.label_for(crate::locale::Locale::Ko);
        local.last_operation = Some(format!("턴 {ko_phase}"));
        session.marks.push(Mark {
            at,
            phase,
            run: String::new(),
            call: String::new(),
            evidence: format!("Antigravity 로컬 기록에서 턴 {ko_phase} 확인"),
        });
        session.marks.sort_by_key(|mark| mark.at);
        save(&tx, &session)?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn recover_orca_done(
        &mut self,
        source: &str,
        id: &str,
        updated_at: i64,
    ) -> Result<bool> {
        let tx = self.0.transaction()?;
        let mut session = load(&tx, source, id)?;
        let settings: Option<(bool, i64)> = tx
            .query_row(
                "SELECT enabled,since FROM observation_settings WHERE source=?",
                [source],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if !pending_orca_recovery(&session)
            || settings.is_some_and(|(enabled, since)| !enabled || updated_at < since)
            || session.recovered_outcome.is_some()
            || !fresh_terminal_time(&session, updated_at)
        {
            return Ok(false);
        }
        session.agent_state = Some(AgentState::Done);
        session.agent_state_at = updated_at;
        session.recovered_outcome = None;
        session.progress = session.progress.max(updated_at);
        if let Some(local) = session.local.as_mut() {
            local.state = Some(AgentState::Done);
            local.activity_at = Some(
                local
                    .activity_at
                    .map_or(updated_at, |prev| prev.max(updated_at)),
            );
            local.last_operation = Some("Orca 완료 확인".into());
        }
        session.marks.push(Mark {
            at: updated_at,
            phase: Phase::Inactive,
            run: String::new(),
            call: String::new(),
            evidence: "Orca 상태 목록에서 완료 확인".into(),
        });
        session.marks.sort_by_key(|mark| mark.at);
        save(&tx, &session)?;
        tx.commit()?;
        Ok(true)
    }

    pub(crate) fn recover_orca_domain_turn(
        &mut self,
        source: &str,
        id: &str,
        end: telemetry::OrcaTurnEnd,
    ) -> Result<bool> {
        let tx = self.0.transaction()?;
        let mut session = load(&tx, source, id)?;
        let settings: Option<(bool, i64)> = tx
            .query_row(
                "SELECT enabled,since FROM observation_settings WHERE source=?",
                [source],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if !pending_orca_recovery(&session)
            || settings.is_some_and(|(enabled, since)| !enabled || end.at < since)
            || !fresh_terminal_time(&session, end.at)
        {
            return Ok(false);
        }
        session.agent_state = Some(AgentState::Done);
        session.agent_state_at = end.at;
        session.recovered_outcome = Some(end.outcome);
        session.progress = session.progress.max(end.at);
        let phase = Phase::from_outcome(end.outcome);
        let ko_phase = phase.label_for(crate::locale::Locale::Ko);
        if let Some(local) = session.local.as_mut() {
            local.state = Some(AgentState::Done);
            local.activity_at = Some(local.activity_at.map_or(end.at, |prev| prev.max(end.at)));
            local.last_operation = Some(format!("턴 {ko_phase}"));
        }
        session.marks.push(Mark {
            at: end.at,
            phase,
            run: String::new(),
            call: String::new(),
            evidence: format!("Orca 세션 기록에서 턴 {ko_phase} 확인"),
        });
        session.marks.sort_by_key(|mark| mark.at);
        save(&tx, &session)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn next_seq(&self, source: &str, observer: &str, epoch: i64) -> Result<i64> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT coalesce(max(seq),0)+1 FROM events WHERE source=? AND observer=? AND epoch=?",
            )?
            .query_row(params![source, observer, epoch], |r| r.get(0))?)
    }
    pub fn disconnect(&mut self, s: &Session, id: &str, reason: &str) -> Result<()> {
        let mut session = self.session(&s.source, &s.id)?;
        if !session.observers.get(id).copied().unwrap_or(false) {
            return Ok(());
        }
        session.remember_confirmation();
        session.observers.insert(id.into(), false);
        if session.observation_lost() {
            session.marks.push(Mark {
                at: session.last,
                phase: Phase::Gap,
                run: String::new(),
                call: String::new(),
                evidence: reason.into(),
            })
        }
        save(&self.0, &session)
    }
}
impl Store {
    /// Hook-driven CLIs can stay silent for an entire turn. Only web observers have a heartbeat lease.
    pub fn expire_web(&mut self, now: i64) -> Result<()> {
        let mut q = self.0.prepare_cached(
            "SELECT body FROM sessions
             WHERE instr(json_extract(body,'$.observers'),':true')>0
               AND substr(source,1,instr(source,' · ')-1) IN ('ChatGPT','Claude','Gemini','Grok')
               AND source NOT GLOB '*예시'",
        )?;
        let bodies = q
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(q);
        for body in bodies {
            let s: Session = serde_json::from_str(&body)?;
            if s.source.ends_with(" · Demo") {
                continue;
            }
            for (id, live) in &s.observers {
                if *live && now - s.observed.get(id).copied().unwrap_or(s.last) > OBSERVER_LEASE_MS
                {
                    self.disconnect(&s, id, "브라우저 관측 신호 만료")?;
                }
            }
        }
        Ok(())
    }
}

impl Store {
    pub fn service(&self, status: Service) -> Result<()> {
        self.0
            .prepare_cached("INSERT OR REPLACE INTO services VALUES(?,?)")?
            .execute(params![status.name, serde_json::to_string(&status)?])?;
        Ok(())
    }
    pub fn services(&self) -> Result<Vec<Service>> {
        let mut q = self
            .0
            .prepare_cached("SELECT body FROM services ORDER BY name")?;
        q.query_map([], |r| r.get::<_, String>(0))?
            .map(|s| Ok(serde_json::from_str(&s?)?))
            .collect()
    }
}

impl Store {
    pub fn bound_sessions(&self) -> Result<Vec<(String, String, ProcessKey)>> {
        let mut q = self.0.prepare_cached(
            "SELECT source,id,
                    json_extract(coalesce(json_extract(body,'$.process'),CASE WHEN json_extract(body,'$.observers.local-discovery')=1 THEN json_extract(body,'$.local.process') END),'$.pid'),
                    json_extract(coalesce(json_extract(body,'$.process'),CASE WHEN json_extract(body,'$.observers.local-discovery')=1 THEN json_extract(body,'$.local.process') END),'$.start')
             FROM sessions
             WHERE coalesce(json_extract(body,'$.process'),CASE WHEN json_extract(body,'$.observers.local-discovery')=1 THEN json_extract(body,'$.local.process') END) IS NOT NULL",
        )?;
        Ok(q.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                ProcessKey {
                    pid: r.get(2)?,
                    start: r.get::<_, i64>(3)? as u64,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
    }
}

impl Store {
    pub fn is_paused(&self, source: &str) -> bool {
        self.0
            .prepare_cached("SELECT enabled FROM observation_settings WHERE source=?")
            .and_then(|mut q| q.query_row([source], |r| r.get::<_, bool>(0)).optional())
            .ok()
            .flatten()
            == Some(false)
    }
    pub fn resolve_alias(&self, source: &str, host_id: &str) -> Option<String> {
        self.0
            .prepare_cached("SELECT native_id FROM discovery_aliases WHERE source=? AND host_id=?")
            .and_then(|mut q| {
                q.query_row(params![source, host_id], |r| r.get(0))
                    .optional()
            })
            .ok()
            .flatten()
    }
    pub fn paused(&self) -> Result<Vec<String>> {
        let mut q = self.0.prepare_cached(
            "SELECT source FROM observation_settings WHERE enabled=0 ORDER BY source",
        )?;
        Ok(q.query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }
    pub fn observe(&mut self, source: &str, enabled: bool) -> Result<()> {
        let tx = self.0.transaction()?;
        let now = chrono::Utc::now().timestamp_millis();
        tx.execute(
            "INSERT OR REPLACE INTO observation_settings VALUES(?,?,?)",
            params![source, enabled, now],
        )?;
        if !enabled {
            tx.execute("UPDATE services SET body=json_set(body,'$.connected',json('false')) WHERE name IN (SELECT service FROM inventory_watches WHERE source=?)",[source])?;
            let mut q = tx.prepare("SELECT body FROM sessions WHERE source=?")?;
            let sessions = q
                .query_map([source], |r| r.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(q);
            for body in sessions {
                let mut s: Session = serde_json::from_str(&body)?;
                if s.connected() {
                    s.remember_confirmation();
                    for live in s.observers.values_mut() {
                        *live = false;
                    }
                    if s.observation_lost() {
                        s.marks.push(Mark {
                            at: now,
                            phase: Phase::Gap,
                            run: String::new(),
                            call: String::new(),
                            evidence: "사용자 관측 중지".into(),
                        });
                    }
                    save(&tx, &s)?;
                }
            }
        }
        tx.commit()?;
        Ok(())
    }
}

// A host chat can acquire its provider thread ID after its first observation.
// Only migrate rows wholly owned by automatic discovery. User names and prior
// marks survive, and a stream/hook on the native ID keeps its runs and results.
fn migrate_tool_calls_alias(
    tx: &Connection,
    source: &str,
    host: &str,
    native: &str,
) -> Result<bool> {
    let moved = tx.execute(
        "INSERT OR IGNORE INTO tool_calls(source,session_id,call_uid,provider_call_id,seq,run_id,tool_name,canonical_name,category,target_summary,status,started_at,ended_at,duration_ms,model,subagent,origin,error_summary,updated_at,command_label,command_failed)
         SELECT source,?3,call_uid,provider_call_id,seq,run_id,tool_name,canonical_name,category,target_summary,status,started_at,ended_at,duration_ms,model,subagent,origin,error_summary,updated_at,command_label,command_failed
         FROM tool_calls WHERE source=?1 AND session_id=?2",
        params![source, host, native],
    )?;
    let deleted = tx.execute(
        "DELETE FROM tool_calls WHERE source=?1 AND session_id=?2",
        params![source, host],
    )?;
    tx.execute(
        "INSERT OR IGNORE INTO tool_call_index_state(source,session_id,artifact_path,inode,byte_offset,file_len,mtime_ns,watermark_int,updated_at)
         SELECT source,?3,artifact_path,inode,byte_offset,file_len,mtime_ns,watermark_int,updated_at
         FROM tool_call_index_state WHERE source=?1 AND session_id=?2",
        params![source, host, native],
    )?;
    tx.execute(
        "DELETE FROM tool_call_index_state WHERE source=?1 AND session_id=?2",
        params![source, host],
    )?;
    Ok(moved > 0 || deleted > 0)
}

fn merge_discovery_alias(
    tx: &Connection,
    source: &str,
    host: &str,
    native: &str,
) -> Result<(bool, bool)> {
    if host == native {
        return Ok((false, false));
    }
    tx.execute(
        "INSERT INTO discovery_aliases VALUES(?,?,?) ON CONFLICT(source,host_id) DO UPDATE SET native_id=excluded.native_id WHERE native_id!=excluded.native_id",
        params![source, host, native],
    )?;
    let tools_migrated = migrate_tool_calls_alias(tx, source, host, native)?;
    let fallback = load(tx, source, host)?;
    if !fallback.id.is_empty()
        && fallback.observers.keys().all(|o| o == "local-discovery")
        && fallback.runs.is_empty()
        && fallback.results.is_empty()
    {
        let mut target = load(tx, source, native)?;
        if target.id.is_empty() {
            target = fallback;
            target.id = native.to_owned();
        } else {
            let fallback_unsettled = fallback.has_unsettled_work();
            if target.title.is_none() {
                target.title = fallback.title;
            }
            if target.discovered_name.is_none() {
                target.discovered_name = fallback.discovered_name;
            }
            if target.acknowledged_issue.is_none() {
                target.acknowledged_issue = fallback.acknowledged_issue;
            }
            if target.runs.is_empty()
                && fallback.agent_state_at > target.agent_state_at
                && fallback_unsettled
                && !target.has_unsettled_work()
            {
                target.agent_state = fallback.agent_state;
                target.agent_state_at = fallback.agent_state_at;
                target.recovered_outcome = None;
                target.last = target.last.max(fallback.last);
                target.progress = target.progress.max(fallback.progress);
            }
            target.since = target.since.min(fallback.since);
            target.marks.extend(fallback.marks);
            target.marks.sort_by_key(|m| m.at);
        }
        tx.execute(
            "INSERT OR IGNORE INTO issue_acknowledgements(source,id,kind,mark_count,at,run_id,last_observed,acknowledged_at)
             SELECT source,?3,kind,mark_count,at,run_id,last_observed,acknowledged_at
             FROM issue_acknowledgements WHERE source=?1 AND id=?2",
            params![source, host, native],
        )?;
        tx.execute(
            "DELETE FROM issue_acknowledgements WHERE source=? AND id=?",
            params![source, host],
        )?;
        save(tx, &target)?;
        tx.execute(
            "DELETE FROM sessions WHERE source=? AND id=?",
            params![source, host],
        )?;
        return Ok((true, tools_migrated));
    }
    Ok((false, tools_migrated))
}

fn discovery_id(
    tx: &Connection,
    source: &str,
    row: &crate::inventory::InventoryRow,
) -> Result<(String, bool)> {
    let Some(host) = &row.orca_id else {
        return Ok((row.id.clone(), false));
    };
    if &row.id == host {
        let resolved = tx
            .query_row(
                "SELECT native_id FROM discovery_aliases WHERE source=? AND host_id=?",
                params![source, host],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| row.id.clone());
        return Ok((resolved, false));
    }
    let (_, tools_migrated) = merge_discovery_alias(tx, source, host, &row.id)?;
    Ok((row.id.clone(), tools_migrated))
}
impl Store {
    pub fn inventory(&mut self, report: &crate::inventory::Inventory) -> Result<()> {
        let coverage = match (&report.rows, report.complete) {
            (Some(_), false) => Some(DiscoveryState::Partial),
            (Some(rows), true) if rows.is_empty() => Some(DiscoveryState::Idle),
            _ => None,
        };
        self.discovery_inventory(report, coverage)
    }

    pub(crate) fn discovery_inventory(
        &mut self,
        report: &crate::inventory::Inventory,
        discovery: Option<DiscoveryState>,
    ) -> Result<()> {
        use std::collections::BTreeSet;
        let tx = self.0.transaction()?;
        let enabled = tx
            .query_row(
                "SELECT enabled FROM observation_settings WHERE source=?",
                [&report.source],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(true);
        if !enabled {
            return Ok(());
        }
        let previous: Option<i64> = tx
            .query_row(
                "SELECT epoch FROM inventory_watches WHERE service=?",
                [&report.service],
                |r| r.get(0),
            )
            .optional()?;
        if previous.is_some_and(|p| p > report.epoch) {
            return Ok(());
        }
        let now = chrono::Utc::now();
        let mut seq: i64 = tx.query_row(
            "SELECT coalesce(max(seq),0) FROM events WHERE source=? AND observer=? AND epoch=?",
            params![report.source, report.observer, report.epoch],
            |r| r.get(0),
        )?;
        let mut emit =
            |id: &str, run: &str, change: Change, persist: bool| -> Result<Option<Session>> {
                seq += 1;
                let (_, session) = record_inner(
                    &tx,
                    &Event {
                        schema_version: 1,
                        event_id: uuid::Uuid::new_v4().to_string(),
                        source_id: report.source.clone(),
                        session_id: id.into(),
                        observer_id: report.observer.clone(),
                        epoch: report.epoch,
                        seq,
                        observed_at: now,
                        request_id: run.into(),
                        run_id: run.into(),
                        call_id: String::new(),
                        evidence: report.evidence.clone(),
                        change,
                    },
                    persist,
                )?;
                Ok(session)
            };
        let mut seen = BTreeSet::new();
        let mut resolved = Vec::new();
        let mut tools_migrated_any = false;
        if let Some(rows) = &report.rows {
            let mut raw_ids = BTreeSet::new();
            let mut keys = std::collections::BTreeMap::new();
            let mut ordered: Vec<_> = rows.iter().collect();
            // Register native IDs before resolving aliases from another feed in the same snapshot.
            ordered.sort_by_key(|row| row.orca_id.as_ref() == Some(&row.id));
            for row in ordered {
                ensure!(
                    raw_ids.insert(&row.id),
                    "duplicate session in source inventory"
                );
                if report.source == "Hermes"
                    && report.observer == "local-discovery"
                    && row
                        .details
                        .as_ref()
                        .and_then(|d| d.project.as_deref())
                        .is_some_and(discovery::hermes_model_probe)
                {
                    continue;
                }
                let mut item = row.clone();
                if report.observer == "local-discovery" {
                    let (id, migrated) = discovery_id(&tx, &report.source, row)?;
                    item.id = id;
                    tools_migrated_any |= migrated;
                }
                if item.id == row.id || !keys.contains_key(&item.id) {
                    keys.insert(item.id.clone(), item);
                }
            }
            resolved.extend(keys.into_values());
        }
        if report.rows.is_some() {
            for row in &mut resolved {
                ensure!(
                    seen.insert(row.id.as_str()),
                    "duplicate session in source inventory"
                );
                let mut existing = load(&tx, &report.source, &row.id)?;
                // A sampled provider file/list can race a new active turn. Read
                // the projection again under this transaction before applying idle.
                let orca_listing = report.source == "Orca"
                    && (report.observer == "agent-list"
                        || report.observer.starts_with("agent-list/"));
                if (orca_listing || (report.observer == "local-discovery" && discovery.is_some()))
                    && row.state == Some(AgentState::Done)
                    && existing.has_unsettled_work()
                {
                    let latest = existing
                        .agent_state_at
                        .max(existing.progress)
                        .max(existing.since)
                        .max(
                            existing
                                .local
                                .as_ref()
                                .and_then(|l| l.activity_at)
                                .unwrap_or(0),
                        );
                    let proof = row.details.as_ref().and_then(|d| {
                        if orca_listing {
                            d.activity_at
                        } else {
                            d.idle_proof_at
                        }
                    });
                    if proof.is_none_or(|at| at <= latest || at > now.timestamp_millis()) {
                        row.state = None;
                        if let Some(d) = &mut row.details {
                            d.state = existing.agent_state;
                        }
                    }
                }
                let automatic = report.observer == "local-discovery";
                let same_epoch = previous == Some(report.epoch);
                let connected = existing.observers.get(&report.observer) == Some(&true);
                // A listing can retain a session name after losing its state.
                // Do not renew an old busy lease with a metadata-only row or
                // turn an authoritative terminal record into "discovered".
                let missing_state = row.active_runs.is_none()
                    && matches!(row.state, None | Some(AgentState::Unknown));
                let unverified = missing_state && existing.has_unsettled_work();
                if missing_state && existing.phase().settled() {
                    row.state = None;
                }
                let last = existing
                    .observed
                    .get(&report.observer)
                    .copied()
                    .unwrap_or(0);
                let unchanged = !unverified
                    && automatic
                    && same_epoch
                    && connected
                    && row
                        .state
                        .is_none_or(|state| existing.agent_state == Some(state));
                let will_update = automatic || row.label.is_some() || row.details.is_some();
                let mut emitted = if unverified {
                    if connected {
                        emit(&row.id, "", Change::Lost, !will_update)?
                    } else {
                        None
                    }
                } else if !unchanged {
                    emit(
                        &row.id,
                        "",
                        row.state
                            .map_or(Change::Heartbeat, |state| Change::AgentState { state }),
                        !will_update,
                    )?
                } else {
                    None
                };
                if will_update {
                    let prior_parent = existing.parent_id().map(str::to_owned);
                    let prior_local = existing.local.clone();
                    let prior_output = prior_local.as_ref().and_then(|l| l.output);
                    let mut changed = emitted.is_some();
                    let updated = if unchanged {
                        &mut existing
                    } else if let Some(session) = emitted.as_mut() {
                        session
                    } else {
                        &mut existing
                    };
                    if let Some(label) = &row.label {
                        let next_name: String =
                            label.chars().filter(|c| !c.is_control()).take(96).collect();
                        if updated.discovered_name.as_deref() != Some(next_name.as_str()) {
                            updated.discovered_name = Some(next_name);
                            changed = true;
                        }
                    }
                    if let Some(details) = &row.details {
                        let mut d = details.clone();
                        d.idle_proof_at = None;
                        d.codex_turn_end = None;
                        d.last_prompt = None;
                        let speed_samples = std::mem::take(&mut d.speed_samples);
                        d.parent_session_id = d
                            .parent_session_id
                            .filter(|parent| parent != &row.id && discovery::valid_id(parent))
                            .or(prior_parent);
                        if let Some(prior) = prior_local.as_ref() {
                            preserve_sticky_local_details(prior, &mut d);
                        }
                        if !speed_samples.is_empty() {
                            if merge_speed_samples(&mut updated.speeds, speed_samples) {
                                changed = true;
                            }
                        } else if let Some(rate) =
                            d.output_rate.filter(|r| r.is_finite() && *r > 0.0)
                        {
                            let grew = match (prior_output, d.output) {
                                (Some(before), Some(after)) => after > before,
                                (None, Some(after)) => after > 0 && updated.speeds.is_empty(),
                                _ => false,
                            };
                            if grew {
                                updated.speeds.push((now.timestamp_millis(), rate));
                                if updated.speeds.len() > 240 {
                                    updated.speeds.drain(..updated.speeds.len() - 240);
                                }
                                changed = true;
                            }
                        } else {
                            let interval = now.timestamp_millis() - last;
                            if connected
                                && same_epoch
                                && (1_000..=30_000).contains(&interval)
                                && let Some(before) = prior_output
                                && let Some(after) = d.output
                                && after > before
                            {
                                let rate = (after - before) as f64 * 1000. / interval as f64;
                                d.output_rate = Some(rate);
                                d.interval_ms = Some(interval);
                                updated.speeds.push((now.timestamp_millis(), rate));
                                if updated.speeds.len() > 240 {
                                    updated.speeds.drain(..updated.speeds.len() - 240);
                                }
                                changed = true;
                            }
                        }
                        if updated.local.as_ref() != Some(&d) {
                            updated.local = Some(d);
                            changed = true;
                        }
                    } else if automatic {
                        let next_local = match prior_local.as_ref() {
                            Some(prior) => retain_sticky_local_details(prior, prior_parent),
                            None => prior_parent.map(|parent| crate::telemetry::LocalDetails {
                                parent_session_id: Some(parent),
                                ..Default::default()
                            }),
                        };
                        if updated.local != next_local {
                            updated.local = next_local;
                            changed = true;
                        }
                    }
                    let lease_age = now.timestamp_millis() - last;
                    if changed || (unchanged && !(0..12_000).contains(&lease_age)) {
                        if unchanged {
                            updated
                                .observed
                                .insert(report.observer.clone(), now.timestamp_millis());
                            updated.last = updated.last.max(now.timestamp_millis());
                        }
                        save(&tx, updated)?;
                    }
                }
                if let Some(active) = &row.active_runs {
                    for run in active {
                        if existing
                            .runs
                            .get(run)
                            .is_none_or(|r| r.phase != Phase::Active)
                        {
                            emit(&row.id, run, Change::Active, true)?;
                        }
                    }
                    for (run, r) in existing.runs {
                        if r.phase == Phase::Active && !active.contains(&run) {
                            emit(&row.id, &run, Change::Inactive, true)?;
                        }
                    }
                }
            }
        }
        if report.complete || report.rows.is_none() {
            let mut missing = vec![];
            if report.observer == "local-discovery" {
                let mut q = tx.prepare_cached(
                    "SELECT id FROM sessions WHERE source=?1 AND json_extract(body,'$.observers.local-discovery')=1",
                )?;
                let rows = q.query_map([&report.source], |r| r.get::<_, String>(0))?;
                for id in rows {
                    let id = id?;
                    if !seen.contains(id.as_str()) {
                        missing.push(id);
                    }
                }
            } else {
                let mut q = tx.prepare_cached(
                    "SELECT id FROM sessions WHERE source=?1 AND EXISTS(SELECT 1 FROM json_each(body,'$.observers') WHERE key=?2 AND value=1)",
                )?;
                let rows = q.query_map(params![&report.source, &report.observer], |r| {
                    r.get::<_, String>(0)
                })?;
                for id in rows {
                    let id = id?;
                    if !seen.contains(id.as_str()) {
                        missing.push(id);
                    }
                }
            }
            for id in missing {
                emit(&id, "", Change::Lost, true)?;
            }
        }
        let previous_count = tx
            .query_row(
                "SELECT json_extract(body,'$.sessions') FROM services WHERE name=?",
                [&report.service],
                |r| r.get::<_, u32>(0).map(|n| n as usize),
            )
            .optional()?
            .unwrap_or_default();
        let status = Service {
            discovery,
            source: Some(report.source.clone()),
            name: report.service.clone(),
            at: now.timestamp_millis(),
            connected: report.rows.is_some(),
            sessions: if report.rows.is_some() {
                resolved.len()
            } else {
                previous_count
            },
        };
        tx.execute(
            "INSERT OR REPLACE INTO services VALUES(?,?)",
            params![status.name, serde_json::to_string(&status)?],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO inventory_watches VALUES(?,?,?,?)",
            params![report.service, report.source, report.observer, report.epoch],
        )?;
        tx.commit()?;
        if tools_migrated_any {
            self.1 = self.1.wrapping_add(1);
        }
        Ok(())
    }
    pub fn backfill_local_details(
        &mut self,
        source: &str,
        id: &str,
        details: &crate::telemetry::LocalDetails,
    ) -> Result<bool> {
        let tx = self.0.transaction()?;
        let enabled = tx
            .query_row(
                "SELECT enabled FROM observation_settings WHERE source=?",
                [source],
                |r| r.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(true);
        if !enabled {
            return Ok(false);
        }
        let Some(body) = tx
            .query_row(
                "SELECT body FROM sessions WHERE source=? AND id=?",
                params![source, id],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        else {
            return Ok(false);
        };
        let mut session: Session = serde_json::from_str(&body)?;
        let mut merged = session.local.clone().unwrap_or_default();
        if merged.model.is_none() {
            merged.model.clone_from(&details.model);
        }
        if merged.project.is_none() {
            merged.project.clone_from(&details.project);
        }
        if merged.branch.is_none() {
            merged.branch.clone_from(&details.branch);
        }
        if merged.codex_home.is_none() {
            merged.codex_home.clone_from(&details.codex_home);
        }
        if merged.antigravity_home.is_none() {
            merged
                .antigravity_home
                .clone_from(&details.antigravity_home);
        }
        if merged.parent_session_id.is_none() {
            merged.parent_session_id = details
                .parent_session_id
                .clone()
                .filter(|parent| parent != id && discovery::valid_id(parent));
        }
        if merged.input.is_none() {
            merged.input = details.input;
        }
        if merged.output.is_none() {
            merged.output = details.output;
        }
        if merged.cached.is_none() {
            merged.cached = details.cached;
        }
        if merged.total.is_none() {
            merged.total = details.total;
        }
        if merged.context.is_none() {
            merged.context = details.context;
        }
        if merged.limit.is_none() {
            merged.limit = details.limit;
        }
        if merged.turns.is_none() {
            merged.turns = details.turns;
        }
        if merged.last_operation.is_none() {
            merged.last_operation.clone_from(&details.last_operation);
        }
        if merged.activity_at.is_none() {
            merged.activity_at = details.activity_at;
        }
        if merged.quotas.is_empty() && !details.quotas.is_empty() {
            merged.quotas.clone_from(&details.quotas);
        }
        merged.idle_proof_at = None;
        merged.codex_turn_end = None;
        merged.last_prompt = None;
        merged.speed_samples.clear();

        let mut changed = false;
        if !details.speed_samples.is_empty()
            && merge_speed_samples(&mut session.speeds, details.speed_samples.clone())
        {
            changed = true;
        }
        let next_local = (merged != crate::telemetry::LocalDetails::default()).then_some(merged);
        if session.local != next_local {
            session.local = next_local;
            changed = true;
        }
        if changed {
            save(&tx, &session)?;
            tx.commit()?;
        }
        Ok(changed)
    }

    pub fn expire_inventories(&mut self, now: i64) -> Result<()> {
        let mut q = self.0.prepare_cached("SELECT w.service,w.source,w.observer,w.epoch FROM inventory_watches w JOIN services s ON s.name=w.service WHERE json_extract(s.body,'$.connected')=1 AND json_extract(s.body,'$.at')<?")?;
        let expired = q
            .query_map([now - OBSERVER_LEASE_MS], |r| {
                Ok(crate::inventory::Inventory {
                    service: r.get(0)?,
                    source: r.get(1)?,
                    observer: r.get(2)?,
                    epoch: r.get(3)?,
                    evidence: "관측기 신호 만료".into(),
                    rows: None,
                    complete: false,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(q);
        for report in expired {
            self.inventory(&report)?;
        }
        let mut q = self.0.prepare_cached("SELECT body FROM sessions WHERE json_extract(body,'$.observers.local-discovery')=1 AND json_extract(body,'$.observed.local-discovery')<?")?;
        let stale = q
            .query_map([now - OBSERVER_LEASE_MS], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(q);
        for body in stale {
            self.disconnect(
                &serde_json::from_str(&body)?,
                "local-discovery",
                "자동 감지 신호 만료",
            )?;
        }
        Ok(())
    }
}

impl Store {
    pub(crate) fn max_revision(&self) -> Result<i64> {
        Ok(self
            .0
            .prepare_cached("SELECT coalesce(max(revision),0) FROM session_revisions")?
            .query_row([], |r| r.get(0))?)
    }

    pub(crate) fn changed_sessions_since(&self, after_revision: i64) -> Result<Vec<Session>> {
        let mut q = self.0.prepare_cached(
            "SELECT s.body,a.kind,a.mark_count,a.at,a.run_id,a.last_observed
             FROM session_revisions r
             JOIN sessions s ON s.id=r.id AND s.source=r.source
             LEFT JOIN issue_acknowledgements a ON a.source=r.source AND a.id=r.id
             WHERE r.revision>?
             ORDER BY r.source,r.id",
        )?;
        let rows = q.query_map([after_revision], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<i64>>(2)?,
                r.get::<_, Option<i64>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<i64>>(5)?,
            ))
        })?;
        let sessions: Vec<Session> = rows
            .map(|row| {
                let (body, kind, mark_count, at, run_id, last_observed) = row?;
                let mut session: Session = serde_json::from_str(&body)?;
                session.acknowledged_issue =
                    parse_issue_marker(kind, mark_count, at, run_id, last_observed);
                Ok(session)
            })
            .collect::<Result<_>>()?;
        Ok(sessions.into_iter().filter(visible_session).collect())
    }

    pub fn session_changes(
        &mut self,
        instance: &str,
        after: Option<&Cursor>,
        snapshot: &mut Snapshot,
    ) -> Result<()> {
        let current_revision = self.max_revision()?;
        if let Some(cursor) = after
            && cursor.instance == instance
            && cursor.revision == current_revision
        {
            snapshot.sync = Some(SessionSync {
                cursor: cursor.clone(),
                full: false,
                removed: Vec::new(),
            });
            return Ok(());
        }
        let tx = self.0.transaction()?;
        let revision: i64 = tx
            .prepare_cached("SELECT coalesce(max(revision),0) FROM session_revisions")?
            .query_row([], |r| r.get(0))?;
        let after =
            after.filter(|c| c.instance == instance && (0..=revision).contains(&c.revision));
        let mut removed = Vec::new();
        {
            let mut q = tx.prepare_cached(
                "SELECT r.source,r.id,s.body,a.kind,a.mark_count,a.at,a.run_id,a.last_observed
                 FROM session_revisions r
                 LEFT JOIN sessions s ON s.id=r.id AND s.source=r.source
                 LEFT JOIN issue_acknowledgements a ON a.source=r.source AND a.id=r.id
                 WHERE revision>?
                 ORDER BY r.source,r.id",
            )?;
            let mut rows = q.query([after.map_or(0, |c| c.revision)])?;
            while let Some(row) = rows.next()? {
                let marker = parse_issue_marker(
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, Option<String>>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                );
                let session = row
                    .get::<_, Option<String>>(2)?
                    .map(|data| -> Result<Session> {
                        let mut s: Session = serde_json::from_str(&data)?;
                        s.acknowledged_issue = marker.clone();
                        Ok(s)
                    })
                    .transpose()?
                    .filter(visible_session);
                match session {
                    Some(s) => snapshot.sessions.push(s),
                    None if after.is_some() => removed.push((row.get(0)?, row.get(1)?)),
                    None => {}
                }
            }
        }
        snapshot.sync = Some(SessionSync {
            cursor: Cursor {
                instance: instance.into(),
                revision,
            },
            full: after.is_none(),
            removed,
        });
        tx.commit()?;
        Ok(())
    }
}

impl Store {
    pub fn tool_calls_revision(&self) -> u64 {
        self.1
    }

    pub fn upsert_tool_calls(&mut self, records: &[tool_calls::ToolCallRecord]) -> Result<usize> {
        if records.is_empty() {
            return Ok(0);
        }
        let mut paused_cache = std::collections::HashMap::<&str, bool>::new();
        let now = chrono::Utc::now().timestamp_millis();
        let mut changed = 0usize;
        for chunk in records.chunks(250) {
            let tx = self.0.transaction()?;
            {
                let mut stmt = tx.prepare_cached(
                    "INSERT INTO tool_calls(
                        source,session_id,call_uid,provider_call_id,seq,run_id,
                        tool_name,canonical_name,category,target_summary,status,
                        started_at,ended_at,duration_ms,model,subagent,origin,error_summary,updated_at,
                        command_label,command_failed
                    ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)
                    ON CONFLICT(source,session_id,call_uid) DO UPDATE SET
                        provider_call_id = coalesce(excluded.provider_call_id, tool_calls.provider_call_id),
                        seq = CASE WHEN tool_calls.seq > 0 THEN tool_calls.seq ELSE excluded.seq END,
                        run_id = coalesce(excluded.run_id, tool_calls.run_id),
                        tool_name = CASE WHEN excluded.tool_name != '' AND excluded.tool_name != 'tool' THEN excluded.tool_name ELSE tool_calls.tool_name END,
                        canonical_name = CASE WHEN excluded.tool_name != '' AND excluded.tool_name != 'tool' THEN excluded.canonical_name ELSE tool_calls.canonical_name END,
                        category = CASE WHEN excluded.tool_name != '' AND excluded.tool_name != 'tool' THEN excluded.category ELSE tool_calls.category END,
                        target_summary = coalesce(excluded.target_summary, tool_calls.target_summary),
                        command_label = coalesce(nullif(excluded.command_label, ''), tool_calls.command_label, excluded.command_label),
                        command_failed = CASE WHEN excluded.command_failed = 1 THEN 1
                            ELSE coalesce(tool_calls.command_failed, excluded.command_failed) END,
                        status = CASE
                            WHEN (CASE excluded.status WHEN 'failed' THEN 5 WHEN 'interrupted' THEN 4 WHEN 'completed' THEN 3 WHEN 'waiting_approval' THEN 2 WHEN 'running' THEN 1 ELSE 0 END)
                              >= (CASE tool_calls.status WHEN 'failed' THEN 5 WHEN 'interrupted' THEN 4 WHEN 'completed' THEN 3 WHEN 'waiting_approval' THEN 2 WHEN 'running' THEN 1 ELSE 0 END)
                            THEN excluded.status
                            ELSE tool_calls.status
                        END,
                        started_at = CASE
                            WHEN tool_calls.started_at IS NULL THEN excluded.started_at
                            WHEN excluded.started_at IS NULL THEN tool_calls.started_at
                            ELSE min(tool_calls.started_at, excluded.started_at)
                        END,
                        ended_at = CASE
                            WHEN tool_calls.ended_at IS NULL THEN excluded.ended_at
                            WHEN excluded.ended_at IS NULL THEN tool_calls.ended_at
                            ELSE max(tool_calls.ended_at, excluded.ended_at)
                        END,
                        duration_ms = CASE
                            WHEN (CASE WHEN tool_calls.started_at IS NULL THEN excluded.started_at WHEN excluded.started_at IS NULL THEN tool_calls.started_at ELSE min(tool_calls.started_at, excluded.started_at) END) IS NOT NULL
                             AND (CASE WHEN tool_calls.ended_at IS NULL THEN excluded.ended_at WHEN excluded.ended_at IS NULL THEN tool_calls.ended_at ELSE max(tool_calls.ended_at, excluded.ended_at) END) IS NOT NULL
                            THEN max(0,
                                (CASE WHEN tool_calls.ended_at IS NULL THEN excluded.ended_at WHEN excluded.ended_at IS NULL THEN tool_calls.ended_at ELSE max(tool_calls.ended_at, excluded.ended_at) END)
                              - (CASE WHEN tool_calls.started_at IS NULL THEN excluded.started_at WHEN excluded.started_at IS NULL THEN tool_calls.started_at ELSE min(tool_calls.started_at, excluded.started_at) END)
                            )
                            ELSE coalesce(excluded.duration_ms, tool_calls.duration_ms)
                        END,
                        model = coalesce(excluded.model, tool_calls.model),
                        subagent = max(tool_calls.subagent, excluded.subagent),
                        error_summary = coalesce(excluded.error_summary, tool_calls.error_summary),
                        updated_at = excluded.updated_at
                    WHERE
                        coalesce(excluded.provider_call_id, tool_calls.provider_call_id) IS NOT tool_calls.provider_call_id
                        OR coalesce(excluded.run_id, tool_calls.run_id) IS NOT tool_calls.run_id
                        OR (excluded.tool_name != '' AND excluded.tool_name != 'tool' AND excluded.tool_name != tool_calls.tool_name)
                        OR coalesce(excluded.target_summary, tool_calls.target_summary) IS NOT tool_calls.target_summary
                        OR coalesce(nullif(excluded.command_label, ''), tool_calls.command_label, excluded.command_label) IS NOT tool_calls.command_label
                        OR (excluded.command_failed IS NOT NULL AND (tool_calls.command_failed IS NULL OR excluded.command_failed > tool_calls.command_failed))
                        OR (CASE excluded.status WHEN 'failed' THEN 5 WHEN 'interrupted' THEN 4 WHEN 'completed' THEN 3 WHEN 'waiting_approval' THEN 2 WHEN 'running' THEN 1 ELSE 0 END)
                           > (CASE tool_calls.status WHEN 'failed' THEN 5 WHEN 'interrupted' THEN 4 WHEN 'completed' THEN 3 WHEN 'waiting_approval' THEN 2 WHEN 'running' THEN 1 ELSE 0 END)
                        OR (excluded.started_at IS NOT NULL AND (tool_calls.started_at IS NULL OR excluded.started_at < tool_calls.started_at))
                        OR (excluded.ended_at IS NOT NULL AND (tool_calls.ended_at IS NULL OR excluded.ended_at > tool_calls.ended_at))
                        OR (excluded.duration_ms IS NOT NULL AND tool_calls.duration_ms IS NULL)
                        OR coalesce(excluded.model, tool_calls.model) IS NOT tool_calls.model
                        OR excluded.subagent > tool_calls.subagent
                        OR coalesce(excluded.error_summary, tool_calls.error_summary) IS NOT tool_calls.error_summary",
                )?;
                for rec in chunk {
                    if rec.source.is_empty()
                        || rec.session_id.is_empty()
                        || rec.call_uid.is_empty()
                        || rec.tool_name.is_empty()
                    {
                        continue;
                    }
                    let paused = *paused_cache.entry(rec.source.as_str()).or_insert_with(|| {
                        tx.prepare_cached("SELECT enabled FROM observation_settings WHERE source=?")
                            .and_then(|mut q| {
                                q.query_row([&rec.source], |r| r.get::<_, bool>(0))
                                    .optional()
                            })
                            .ok()
                            .flatten()
                            == Some(false)
                    });
                    if paused {
                        continue;
                    }
                    let duration_ms = match (rec.started_at, rec.ended_at) {
                        (Some(s), Some(e)) if e >= s => Some(e - s),
                        _ => rec.duration_ms.filter(|&d| d >= 0),
                    };
                    let command_label = rec.command_label.as_deref().map(|label| {
                        if tool_calls::commands::parse_label(label).is_some() {
                            label
                        } else {
                            ""
                        }
                    });
                    let status = if rec.command_failed == Some(true)
                        && rec.status == tool_calls::ToolCallStatus::Completed
                    {
                        tool_calls::ToolCallStatus::Failed
                    } else {
                        rec.status
                    };
                    let n = stmt.execute(params![
                        rec.source,
                        rec.session_id,
                        rec.call_uid,
                        rec.provider_call_id,
                        rec.seq,
                        rec.run_id,
                        rec.tool_name,
                        rec.canonical_name,
                        rec.category.as_str(),
                        rec.target_summary,
                        status.as_str(),
                        rec.started_at,
                        rec.ended_at,
                        duration_ms,
                        rec.model,
                        i64::from(rec.subagent),
                        rec.origin.as_str(),
                        rec.error_summary,
                        now,
                        command_label,
                        rec.command_failed,
                    ])?;
                    changed += n;
                }
            }
            tx.commit()?;
        }
        if changed > 0 {
            self.1 = self.1.wrapping_add(1);
        }
        Ok(changed)
    }

    pub(crate) fn has_codex_code_mode_wrappers(&self, session_id: &str) -> Result<bool> {
        Ok(self
            .0
            .prepare_cached(
                "SELECT EXISTS (
               SELECT 1 FROM tool_calls
               WHERE source='Codex' AND session_id=?1 AND origin='transcript'
                 AND provider_call_id=call_uid
                 AND (tool_name='exec' OR (tool_name='tool' AND started_at IS NULL))
             )",
            )?
            .query_row([session_id], |r| r.get(0))?)
    }

    pub(crate) fn remove_codex_code_mode_duplicates(
        &mut self,
        session_id: &str,
        duplicates: &[(String, String)],
    ) -> Result<()> {
        if duplicates.is_empty() || self.is_paused("Codex") {
            return Ok(());
        }
        let tx = self.0.transaction()?;
        let mut changed = 0;
        {
            let mut delete = tx.prepare_cached(
                "DELETE FROM tool_calls
                 WHERE source='Codex' AND session_id=?1 AND call_uid=?2
                   AND provider_call_id=?2 AND origin='transcript'
                   AND (tool_name='exec' OR (tool_name='tool' AND started_at IS NULL))
                   AND EXISTS (
                     SELECT 1 FROM tool_calls
                     WHERE source='Codex' AND session_id=?1 AND call_uid=?3
                       AND provider_call_id=?3 AND origin='transcript'
                       AND tool_name='command_execution' AND status IN ('completed', 'failed')
                   )",
            )?;
            for (wrapper, command) in duplicates {
                changed += delete.execute(params![session_id, wrapper, command])?;
            }
        }
        tx.commit()?;
        if changed > 0 {
            self.1 = self.1.wrapping_add(1);
        }
        Ok(())
    }

    pub fn get_tool_call_index_state(
        &self,
        source: &str,
        session_id: &str,
        artifact_path: &str,
    ) -> Result<Option<tool_calls::IndexState>> {
        let mut q = self.0.prepare_cached(
            "SELECT inode,byte_offset,file_len,mtime_ns,watermark_int
             FROM tool_call_index_state
             WHERE source=?1 AND session_id=?2 AND artifact_path=?3",
        )?;
        Ok(
            q.query_row(params![source, session_id, artifact_path], |r| {
                Ok(tool_calls::IndexState {
                    source: source.to_owned(),
                    session_id: session_id.to_owned(),
                    artifact_path: artifact_path.to_owned(),
                    inode: r.get(0)?,
                    byte_offset: r.get(1)?,
                    file_len: r.get(2)?,
                    mtime_ns: r.get(3)?,
                    watermark_int: r.get(4)?,
                })
            })
            .optional()?,
        )
    }

    pub fn set_tool_call_index_state(&mut self, state: &tool_calls::IndexState) -> Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        self.0
            .prepare_cached(
                "INSERT INTO tool_call_index_state(source,session_id,artifact_path,inode,byte_offset,file_len,mtime_ns,watermark_int,updated_at)
                 VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)
                 ON CONFLICT(source,session_id,artifact_path) DO UPDATE SET
                   inode=excluded.inode,
                   byte_offset=excluded.byte_offset,
                   file_len=excluded.file_len,
                   mtime_ns=excluded.mtime_ns,
                   watermark_int=excluded.watermark_int,
                   updated_at=excluded.updated_at",
            )?
            .execute(params![
                state.source,
                state.session_id,
                state.artifact_path,
                state.inode,
                state.byte_offset,
                state.file_len,
                state.mtime_ns,
                state.watermark_int,
                now,
            ])?;
        Ok(())
    }

    pub fn running_tool_call_ids(
        &self,
        source: &str,
        session_id: &str,
    ) -> Result<std::collections::BTreeSet<String>> {
        let mut q = self.0.prepare_cached(
            "SELECT provider_call_id
             FROM tool_calls
             WHERE status='running'
               AND source=?1
               AND session_id=?2
               AND provider_call_id IS NOT NULL
               AND provider_call_id != ''",
        )?;
        let rows = q.query_map(params![source, session_id], |r| r.get::<_, String>(0))?;
        let mut ids = std::collections::BTreeSet::new();
        for id in rows {
            ids.insert(id?);
        }
        Ok(ids)
    }

    pub fn list_tool_calls(
        &self,
        query: &tool_calls::ListQuery,
        now_ms: i64,
    ) -> Result<tool_calls::ListPage> {
        self.list_tool_calls_scoped(query, now_ms, None, false)
    }

    pub fn list_command_tool_calls(
        &self,
        query: &tool_calls::ListQuery,
        command: &tool_calls::commands::CommandFilter,
        now_ms: i64,
    ) -> Result<tool_calls::ListPage> {
        anyhow::ensure!(
            tool_calls::commands::parse_label(&command.name).is_some(),
            "Unknown command label"
        );
        self.list_tool_calls_scoped(query, now_ms, Some(command), false)
    }

    pub fn list_failed_command_calls(
        &self,
        query: &tool_calls::ListQuery,
        command: &tool_calls::commands::CommandFilter,
        now_ms: i64,
    ) -> Result<tool_calls::ListPage> {
        ensure!(
            tool_calls::commands::parse_label(&command.name).is_some(),
            "Unknown command label"
        );
        self.list_tool_calls_scoped(query, now_ms, Some(command), true)
    }

    fn list_tool_calls_scoped(
        &self,
        query: &tool_calls::ListQuery,
        now_ms: i64,
        command: Option<&tool_calls::commands::CommandFilter>,
        failures_only: bool,
    ) -> Result<tool_calls::ListPage> {
        use rusqlite::types::Value as SqlVal;

        let limit = query.effective_limit();
        let search = query.search.trim().to_lowercase();
        let mut where_parts: Vec<String> = Vec::new();
        let mut binds: Vec<SqlVal> = Vec::new();

        if let Some(src) = query.source.as_deref().filter(|s| !s.is_empty()) {
            where_parts.push("t.source=?".into());
            binds.push(SqlVal::Text(src.to_owned()));
        }
        if let Some(sid) = query.session_id.as_deref().filter(|s| !s.is_empty()) {
            where_parts.push("t.session_id=?".into());
            binds.push(SqlVal::Text(sid.to_owned()));
        }
        if let Some(tool) = query.tool_name.as_deref().filter(|s| !s.is_empty()) {
            where_parts.push("t.tool_name=?".into());
            binds.push(SqlVal::Text(tool.to_owned()));
        }
        if let Some(canon) = query.canonical_name.as_deref().filter(|s| !s.is_empty()) {
            where_parts.push("t.canonical_name=?".into());
            binds.push(SqlVal::Text(canon.to_owned()));
        }
        if let Some(cat) = query.category {
            where_parts.push("t.category=?".into());
            binds.push(SqlVal::Text(cat.as_str().to_owned()));
        }
        if let Some(st) = query.status {
            where_parts.push("t.status=?".into());
            binds.push(SqlVal::Text(st.as_str().to_owned()));
        }
        if let Some(model) = query.model.as_deref().filter(|s| !s.is_empty()) {
            where_parts.push("t.model=?".into());
            binds.push(SqlVal::Text(model.to_owned()));
        }
        let cutoff = query.window.cutoff_ms(now_ms);
        if let Some(command) = command {
            where_parts.push(COMMAND_CANDIDATES.into());
            if failures_only {
                where_parts.push(
                    "aitm_command_failed(t.command_failed,t.source,t.origin,t.status)".into(),
                );
            }
            if let Some(cutoff) = cutoff {
                where_parts.push("t.started_at>0 AND t.started_at>=? AND t.started_at<=?".into());
                let (start, end) = if command.previous {
                    (
                        tool_calls::TimeWindow::previous_start_ms(cutoff, now_ms),
                        cutoff.saturating_sub(1),
                    )
                } else {
                    (cutoff, now_ms)
                };
                binds.extend([SqlVal::Integer(start), SqlVal::Integer(end)]);
            } else {
                where_parts.push("(t.started_at IS NULL OR t.started_at<=?)".into());
                binds.push(SqlVal::Integer(now_ms));
            }
            where_parts.push(
                "aitm_matches_command(t.source,t.tool_name,t.origin,t.command_label,
                    CASE WHEN t.command_label IS NULL THEN t.target_summary END,?,?)"
                    .into(),
            );
            binds.extend([
                SqlVal::Text(command.name.clone()),
                SqlVal::Text(search.clone()),
            ]);
        } else if let Some(cutoff) = cutoff {
            where_parts.push("t.started_at>=?".into());
            binds.push(SqlVal::Integer(cutoff));
        }
        let join_for_where = command.is_none() && !search.is_empty();
        if join_for_where {
            let escaped = escape_like(&search);
            let like = format!("%{escaped}%");
            where_parts.push(
                "(lower(t.tool_name) LIKE ? ESCAPE '\\' \
                  OR lower(t.canonical_name) LIKE ? ESCAPE '\\' \
                  OR lower(coalesce(t.target_summary,'')) LIKE ? ESCAPE '\\' \
                  OR lower(coalesce(t.command_label,'')) LIKE ? ESCAPE '\\' \
                  OR lower(coalesce(t.error_summary,'')) LIKE ? ESCAPE '\\' \
                  OR lower(t.session_id) LIKE ? ESCAPE '\\' \
                  OR lower(coalesce(json_extract(s.body,'$.title'),json_extract(s.body,'$.discovered_name'),'')) LIKE ? ESCAPE '\\')"
                    .into(),
            );
            for _ in 0..7 {
                binds.push(SqlVal::Text(like.clone()));
            }
        }

        let where_sql = if where_parts.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", where_parts.join(" AND "))
        };

        let count_sql = if join_for_where {
            format!(
                "SELECT COUNT(*) FROM tool_calls t LEFT JOIN sessions s ON s.source=t.source AND s.id=t.session_id{where_sql}"
            )
        } else {
            format!("SELECT COUNT(*) FROM tool_calls t{where_sql}")
        };
        let total: usize = self
            .0
            .prepare(&count_sql)?
            .query_row(rusqlite::params_from_iter(binds.iter()), |r| {
                Ok(r.get::<_, i64>(0)?.max(0) as usize)
            })?;

        let (duration_sql, order_sql) = match query.order {
            tool_calls::SortOrder::NewestFirst => {
                ("t.duration_ms", "t.started_at DESC, t.seq DESC, t.rowid")
            }
            tool_calls::SortOrder::OldestFirst => {
                ("t.duration_ms", "t.started_at ASC, t.seq ASC, t.rowid DESC")
            }
            tool_calls::SortOrder::SlowestFirst => (
                "CASE WHEN typeof(t.duration_ms)='integer' AND t.duration_ms>=0 THEN t.duration_ms END",
                // Use the same complete key as the desktop's loaded prefix boundary.
                "elapsed DESC, t.started_at DESC, t.seq DESC, t.source, t.session_id, t.call_uid",
            ),
        };
        let list_sql = format!(
            "SELECT t.source,t.session_id,t.call_uid,t.provider_call_id,t.seq,t.run_id,
                    t.tool_name,t.canonical_name,t.category,t.target_summary,t.status,
                    t.started_at,t.ended_at,{duration_sql} AS elapsed,t.model,t.subagent,t.origin,t.error_summary,
                    coalesce(json_extract(s.body,'$.title'),json_extract(s.body,'$.discovered_name'))
             FROM tool_calls t
             LEFT JOIN sessions s ON s.source=t.source AND s.id=t.session_id
             {where_sql}
             ORDER BY {order_sql}
             LIMIT ? OFFSET ?"
        );
        let mut list_binds = binds;
        list_binds.push(SqlVal::Integer(limit as i64));
        list_binds.push(SqlVal::Integer(query.offset as i64));

        let mut stmt = self.0.prepare(&list_sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(list_binds.iter()), |r| {
            let category = tool_calls::ToolCategory::parse(&r.get::<_, String>(8)?)
                .unwrap_or(tool_calls::ToolCategory::Other);
            let status = tool_calls::ToolCallStatus::parse(&r.get::<_, String>(10)?)
                .unwrap_or(tool_calls::ToolCallStatus::Unknown);
            let origin = tool_calls::ToolCallOrigin::parse(&r.get::<_, String>(16)?)
                .unwrap_or(tool_calls::ToolCallOrigin::Transcript);
            Ok(tool_calls::ToolCallRecord {
                source: r.get(0)?,
                session_id: r.get(1)?,
                call_uid: r.get(2)?,
                provider_call_id: r.get(3)?,
                seq: r.get(4)?,
                run_id: r.get(5)?,
                tool_name: r.get(6)?,
                canonical_name: r.get(7)?,
                category,
                target_summary: r.get(9)?,
                command_label: None,
                command_failed: None,
                status,
                started_at: r.get(11)?,
                ended_at: r.get(12)?,
                duration_ms: r.get(13)?,
                model: r.get(14)?,
                subagent: r.get::<_, i64>(15)? != 0,
                origin,
                error_summary: r.get(17)?,
                session_name: r.get(18)?,
            })
        })?;
        let items: Vec<tool_calls::ToolCallRecord> = rows.collect::<rusqlite::Result<_>>()?;
        let has_more = query.offset.saturating_add(items.len()) < total;
        Ok(tool_calls::ListPage {
            items,
            total,
            offset: query.offset,
            limit,
            has_more,
            revision: self.1,
        })
    }

    fn tool_command_stats(
        &self,
        query: &tool_calls::StatsQuery,
        now_ms: i64,
    ) -> Result<tool_calls::commands::CommandStats> {
        use rusqlite::types::Value as SqlVal;
        use tool_calls::commands::CommandAggregation;

        let mut filters = vec![COMMAND_CANDIDATES];
        let mut binds = Vec::new();
        if let Some(source) = query.source.as_deref().filter(|s| !s.is_empty()) {
            filters.push("t.source=?");
            binds.push(SqlVal::Text(source.to_owned()));
        }
        if let Some(session) = query.session_id.as_deref().filter(|s| !s.is_empty()) {
            filters.push("t.session_id=?");
            binds.push(SqlVal::Text(session.to_owned()));
        }
        if let Some(model) = &query.model {
            filters.push("t.model=?");
            binds.push(SqlVal::Text(model.clone()));
        }
        if let Some(model) = query.command_model.as_deref().filter(|s| !s.is_empty()) {
            filters.push("t.model=?");
            binds.push(SqlVal::Text(model.to_owned()));
        }
        if let Some(cutoff) = query.window.cutoff_ms(now_ms) {
            let prior_start = tool_calls::TimeWindow::previous_start_ms(cutoff, now_ms);
            filters.push("(t.started_at>=? OR t.started_at IS NULL OR t.started_at<=0)");
            binds.push(SqlVal::Integer(prior_start));
        }
        let search = query.search.trim().to_lowercase();
        let mut result = CommandAggregation::new(query.window, now_ms);
        self.scan_commands(
            &filters,
            &binds,
            &search,
            now_ms,
            CommandScan::Totals,
            |command, start, elapsed, failed, _, _| {
                result.observe(command, start, elapsed, failed);
            },
        )?;
        Ok(result.finish())
    }

    // Use the full CLI stats predicate, including model and preview search. The
    // desktop comparison has its own narrower search and needs both periods.
    pub fn command_stats(
        &self,
        query: &tool_calls::StatsQuery,
        now_ms: i64,
        crate::ipc::CommandOptions {
            failure_streaks,
            latency,
            outcomes,
            by_model,
            by_session,
        }: crate::ipc::CommandOptions,
    ) -> Result<tool_calls::commands::CommandReport> {
        use std::collections::BTreeMap;
        use tool_calls::commands::{
            CommandLatency, CommandReport, ModelMetrics, Observation, ReportLabels, SessionMetrics,
            StreakTracker,
        };

        let (mut filters, mut binds) = Self::stats_scope(query, now_ms);
        filters.push("(t.started_at IS NULL OR t.started_at<=?)");
        binds.push(now_ms.into());
        anyhow::ensure!(
            !(by_session && (by_model || latency || failure_streaks)),
            "incompatible session breakdown options"
        );
        let mut tracker = failure_streaks.then(StreakTracker::default);
        // In streak mode keep intervening calls as boundaries. The membership
        // predicate moves to SELECT, so its parameters precede the WHERE binds.
        let (mut selection, values) = Self::stats_selection(query);
        selection.push(COMMAND_CANDIDATES);
        let selected = selection.join(" AND ");
        if failure_streaks {
            binds.splice(..0, values);
        } else {
            filters.push(&selected);
            binds.extend(values);
        }
        let mut summary = Observation::new(outcomes);
        let mut groups = BTreeMap::new();
        self.scan_commands(
            &filters,
            &binds,
            "",
            now_ms,
            match &mut tracker {
                Some(tracker) => CommandScan::Streaks(&selected, tracker),
                None if by_model => CommandScan::Models,
                None if by_session => CommandScan::Sessions,
                None => CommandScan::Totals,
            },
            |command, _, elapsed, failed, source, key| {
                summary.observe(elapsed, failed);
                let (observed, samples, breakdown) = groups
                    .entry(command)
                    .or_insert_with(|| (Observation::new(outcomes), Vec::new(), BTreeMap::new()));
                observed.observe(elapsed, failed);
                if by_model || by_session {
                    let key = key.filter(|s| !s.trim().is_empty()).map(str::to_owned);
                    breakdown
                        .entry((source.to_owned(), key))
                        .or_insert_with(|| Observation::new(outcomes))
                        .observe(elapsed, failed);
                }
                // Only the opt-in report retains samples, never call payloads.
                if latency && let Some(ms) = elapsed {
                    samples.push(ms);
                }
            },
        )?;
        let streaks = tracker.map(StreakTracker::finish);
        let mut summary = summary.metrics();
        summary.failure_streaks = streaks.as_ref().map(|(total, _)| *total);
        let mut model_rows = by_model.then(BTreeMap::new);
        let mut session_rows = by_session.then(BTreeMap::new);
        let mut labels = ReportLabels::default();
        let mut by_command: Vec<_> = groups
            .into_iter()
            .map(|(command, (observed, mut samples, breakdown))| {
                let name = command.map_or_else(|| "Unclassified".into(), |command| command.label());
                if let Some(rows) = &mut model_rows {
                    let models = breakdown
                        .into_iter()
                        .map(|((source, model), observed)| ModelMetrics {
                            provider: labels.provider(&source),
                            model: model.map(|name| labels.model(name)),
                            metrics: observed.metrics(),
                        })
                        .collect();
                    rows.insert(name.clone(), models);
                } else if let Some(rows) = &mut session_rows {
                    let mut sessions: Vec<_> = breakdown
                        .into_iter()
                        .map(|((source, id), observed)| {
                            let provider = labels.provider(&source);
                            let identifier = match id {
                                Some(id) => tool_calls::session_identifier(
                                    &source,
                                    &id,
                                    crate::monitor_clients::client_id(&source).is_some(),
                                ),
                                None => tool_calls::SessionIdentifier::SessionId(None),
                            };
                            SessionMetrics {
                                provider,
                                identifier,
                                metrics: observed.metrics(),
                            }
                        })
                        .collect();
                    // Rank by observed failures and cumulative time. Break ties using
                    // only exported labels, never the underlying private IDs.
                    sessions.sort_by(|a, b| {
                        let rank =
                            |s: &SessionMetrics| (s.metrics.failed, s.metrics.total_elapsed_ms);
                        rank(b)
                            .cmp(&rank(a))
                            .then_with(|| a.provider.cmp(&b.provider))
                            .then_with(|| a.identifier.cmp(&b.identifier))
                    });
                    rows.insert(name.clone(), sessions);
                }
                let mut metrics = observed.metrics();
                metrics.latency = latency.then(|| CommandLatency::from_samples(&mut samples));
                metrics.failure_streaks = streaks.as_ref().map(|(_, groups)| {
                    command
                        .and_then(|key| groups.get(&key).copied())
                        .unwrap_or_default()
                });
                (name, metrics)
            })
            .collect();
        by_command.sort_by(|(a, left), (b, right)| {
            let rank = |m: &tool_calls::commands::CommandMetrics| {
                (m.failure_streaks.map(|s| s.calls), m.calls)
            };
            rank(right).cmp(&rank(left)).then_with(|| a.cmp(b))
        });
        Ok(CommandReport {
            summary,
            by_command,
            by_model: model_rows,
            by_session: session_rows,
        })
    }

    fn scan_commands(
        &self,
        filters: &[&str],
        binds: &[rusqlite::types::Value],
        search: &str,
        now_ms: i64,
        mut scan: CommandScan<'_>,
        mut observe: impl FnMut(
            Option<tool_calls::commands::Command>,
            Option<i64>,
            Option<i64>,
            Option<bool>,
            &str,
            Option<&str>,
        ),
    ) -> Result<()> {
        use tool_calls::commands;

        let (extra, order) = match &scan {
            CommandScan::Streaks(selected, _) => (
                format!(",t.session_id,({selected})"),
                "ORDER BY t.source DESC,t.session_id DESC,t.started_at ASC",
            ),
            CommandScan::Models => (",t.model".into(), ""),
            CommandScan::Sessions => (",t.session_id".into(), ""),
            CommandScan::Totals => (String::new(), ""),
        };
        let sql = format!(
            "SELECT t.source,t.tool_name,t.origin,t.status,t.started_at,t.ended_at,
                    t.command_label,t.command_failed,
                    CASE WHEN t.command_label IS NULL THEN t.target_summary END{extra}
             FROM tool_calls t WHERE {} {order}",
            filters.join(" AND "),
        );
        let mut statement = self.0.prepare(&sql)?;
        let mut rows = statement.query(rusqlite::params_from_iter(binds.iter()))?;
        while let Some(row) = rows.next()? {
            let source = row.get_ref(0)?.as_str()?;
            let tool = row.get_ref(1)?.as_str()?;
            let origin = row.get_ref(2)?.as_str()?;
            let status = row.get_ref(3)?.as_str()?;
            let start = row.get::<_, Option<i64>>(4)?.filter(|at| *at > 0);
            let end: Option<i64> = row.get(5)?;
            let elapsed = match (start, end) {
                (Some(s), Some(e))
                    if e >= s
                        && e <= now_ms
                        && matches!(status, "completed" | "failed" | "interrupted") =>
                {
                    Some(e - s)
                }
                _ => None,
            };
            if let CommandScan::Streaks(_, tracker) = &mut scan
                && !row.get::<_, bool>(10)?
            {
                tracker.observe(source, row.get_ref(9)?.as_str()?, start, elapsed, None);
                continue;
            }
            let command = commands::stored_command(
                source,
                tool,
                origin,
                row.get_ref(6)?.as_str_or_null()?,
                row.get_ref(8)?.as_str_or_null()?,
            );
            if !commands::matches_search(command, source, tool, search) {
                continue;
            }
            let failed = row
                .get::<_, Option<bool>>(7)?
                .or_else(|| commands::legacy_outcome(source, origin, status));
            if let CommandScan::Streaks(_, tracker) = &mut scan {
                let failure = command.filter(|_| failed == Some(true));
                tracker.observe(source, row.get_ref(9)?.as_str()?, start, elapsed, failure);
            }
            let key = if matches!(scan, CommandScan::Models | CommandScan::Sessions) {
                row.get_ref(9)?.as_str_or_null()?
            } else {
                None
            };
            observe(command, start, elapsed, failed, source, key);
        }
        Ok(())
    }

    fn stats_scope(
        query: &tool_calls::StatsQuery,
        now_ms: i64,
    ) -> (Vec<&'static str>, Vec<rusqlite::types::Value>) {
        use rusqlite::types::Value as SqlVal;

        let mut where_parts = Vec::new();
        let mut binds: Vec<SqlVal> = Vec::new();

        if let Some(src) = query.source.as_deref().filter(|s| !s.is_empty()) {
            where_parts.push("t.source=?");
            binds.push(SqlVal::Text(src.to_owned()));
        }
        if let Some(sid) = query.session_id.as_deref().filter(|s| !s.is_empty()) {
            where_parts.push("t.session_id=?");
            binds.push(SqlVal::Text(sid.to_owned()));
        }
        if let Some(cutoff) = query.window.cutoff_ms(now_ms) {
            where_parts.push("t.started_at>=?");
            binds.push(SqlVal::Integer(cutoff));
        }
        (where_parts, binds)
    }

    fn stats_selection(
        query: &tool_calls::StatsQuery,
    ) -> (Vec<&'static str>, Vec<rusqlite::types::Value>) {
        let mut filters = Vec::new();
        let mut binds = Vec::new();
        if let Some(model) = &query.model {
            // IS yields false for an unobserved model, including in the streak SELECT.
            filters.push("t.model IS ?");
            binds.push(model.clone().into());
        }
        let search = query.search.trim().to_lowercase();
        if search.is_empty() {
            return (filters, binds);
        }
        let escaped = escape_like(&search);
        let like = format!("%{escaped}%");
        filters.push(
            "(lower(t.tool_name) LIKE :search ESCAPE '\\' \
              OR lower(t.canonical_name) LIKE :search ESCAPE '\\' \
              OR lower(coalesce(t.target_summary,'')) LIKE :search ESCAPE '\\' \
              OR lower(coalesce(t.model,'')) LIKE :search ESCAPE '\\' \
              OR lower(t.source) LIKE :search ESCAPE '\\' \
              OR lower(coalesce(t.command_label,'')) LIKE :search ESCAPE '\\')",
        );
        binds.push(like.into());
        (filters, binds)
    }

    pub fn tool_call_stats(
        &self,
        query: &tool_calls::StatsQuery,
        now_ms: i64,
    ) -> Result<tool_calls::StatsResponse> {
        use std::collections::{HashMap, HashSet};

        let commands = query
            .include_commands
            .then(|| self.tool_command_stats(query, now_ms))
            .transpose()?;
        let (mut where_parts, mut binds) = Self::stats_scope(query, now_ms);
        let (selection, values) = Self::stats_selection(query);
        where_parts.extend(selection);
        binds.extend(values);
        let where_sql = if where_parts.is_empty() {
            String::new()
        } else {
            format!(" WHERE {}", where_parts.join(" AND "))
        };

        struct ToolAcc {
            name: String,
            canonical_name: String,
            category: tool_calls::ToolCategory,
            raw_aliases: HashSet<String>,
            call_count: u64,
            sessions: HashSet<u32>,
            error_count: u64,
            waiting_count: u64,
            outcome_known_count: u64,
            durations: Vec<i64>,
            duration_sum: i128,
            last_used_at: Option<i64>,
        }
        struct SourceAcc {
            source: String,
            call_count: u64,
            sessions: HashSet<u32>,
            error_count: u64,
            outcome_known_count: u64,
            tool_counts: HashMap<u32, u64>,
        }
        struct ModelAcc {
            model: String,
            source: String,
            call_count: u64,
            error_count: u64,
            tool_counts: HashMap<u32, u64>,
        }

        let mut total_calls = 0u64;
        let mut running_count = 0u64;
        let mut waiting_count = 0u64;
        let mut failed_count = 0u64;
        let mut outcome_known_count = 0u64;
        let mut all_durations = Vec::<i64>::new();
        let mut all_duration_sum = 0i128;
        let mut min_ts: Option<i64> = None;
        let mut max_ts: Option<i64> = None;
        let mut ts_count = 0u64;

        let mut source_ids: HashMap<String, u32> = HashMap::new();
        let mut sources: Vec<SourceAcc> = Vec::new();
        let mut session_ids: HashMap<(u32, String), u32> = HashMap::new();
        let mut tool_ids: HashMap<String, u32> = HashMap::new();
        let mut tools: Vec<ToolAcc> = Vec::new();
        let mut model_ids: HashMap<(u32, String), u32> = HashMap::new();
        let mut models: Vec<ModelAcc> = Vec::new();

        let sql = format!(
            "SELECT t.source,t.session_id,t.tool_name,t.canonical_name,t.category,t.status,t.started_at,t.duration_ms,t.model
             FROM tool_calls t{where_sql}"
        );
        let mut stmt = self.0.prepare(&sql)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(binds.iter()))?;
        while let Some(r) = rows.next()? {
            let src = r.get_ref(0)?.as_str()?;
            let sid = r.get_ref(1)?.as_str()?;
            let raw_name = r.get_ref(2)?.as_str()?;
            let canon = r.get_ref(3)?.as_str()?;
            let cat_str = r.get_ref(4)?.as_str()?;
            let status_str = r.get_ref(5)?.as_str()?;
            let started_at: Option<i64> = r.get(6)?;
            let duration_ms: Option<i64> = r.get(7)?;
            let model_opt = r.get_ref(8)?.as_str_or_null()?.filter(|s| !s.is_empty());

            total_calls += 1;
            let is_running = status_str == "running";
            let is_waiting = status_str == "waiting_approval";
            let is_failed = status_str == "failed";
            let is_outcome_known = matches!(status_str, "completed" | "failed" | "interrupted");
            if is_running {
                running_count += 1;
            }
            if is_waiting {
                waiting_count += 1;
            }
            if is_failed {
                failed_count += 1;
            }
            if is_outcome_known {
                outcome_known_count += 1;
            }
            if let Some(d) = duration_ms {
                all_durations.push(d);
                all_duration_sum += i128::from(d);
            }
            if let Some(ts) = started_at {
                ts_count += 1;
                min_ts = Some(min_ts.map_or(ts, |lo| lo.min(ts)));
                max_ts = Some(max_ts.map_or(ts, |hi| hi.max(ts)));
            }

            let src_id = if let Some(&id) = source_ids.get(src) {
                id
            } else {
                let id = sources.len() as u32;
                source_ids.insert(src.to_owned(), id);
                sources.push(SourceAcc {
                    source: src.to_owned(),
                    call_count: 0,
                    sessions: HashSet::new(),
                    error_count: 0,
                    outcome_known_count: 0,
                    tool_counts: HashMap::new(),
                });
                id
            };

            let sess_id = if let Some(&id) = session_ids.get(&(src_id, sid.to_owned())) {
                id
            } else {
                let id = session_ids.len() as u32;
                session_ids.insert((src_id, sid.to_owned()), id);
                id
            };

            let key_str = if query.group_by_canonical {
                canon
            } else {
                raw_name
            };
            let tool_id = if let Some(&id) = tool_ids.get(key_str) {
                id
            } else {
                let id = tools.len() as u32;
                tool_ids.insert(key_str.to_owned(), id);
                tools.push(ToolAcc {
                    name: key_str.to_owned(),
                    canonical_name: canon.to_owned(),
                    category: tool_calls::ToolCategory::parse(cat_str)
                        .unwrap_or(tool_calls::ToolCategory::Other),
                    raw_aliases: HashSet::new(),
                    call_count: 0,
                    sessions: HashSet::new(),
                    error_count: 0,
                    waiting_count: 0,
                    outcome_known_count: 0,
                    durations: Vec::new(),
                    duration_sum: 0,
                    last_used_at: None,
                });
                id
            };

            let t_acc = &mut tools[tool_id as usize];
            t_acc.call_count += 1;
            t_acc.sessions.insert(sess_id);
            if query.group_by_canonical && !t_acc.raw_aliases.contains(raw_name) {
                t_acc.raw_aliases.insert(raw_name.to_owned());
            }
            if is_failed {
                t_acc.error_count += 1;
            }
            if is_waiting {
                t_acc.waiting_count += 1;
            }
            if is_outcome_known {
                t_acc.outcome_known_count += 1;
            }
            if let Some(d) = duration_ms {
                t_acc.durations.push(d);
                t_acc.duration_sum += i128::from(d);
            }
            if let Some(ts) = started_at {
                t_acc.last_used_at = Some(t_acc.last_used_at.map_or(ts, |prev| prev.max(ts)));
            }

            let s_acc = &mut sources[src_id as usize];
            s_acc.call_count += 1;
            s_acc.sessions.insert(sess_id);
            if is_failed {
                s_acc.error_count += 1;
            }
            if is_outcome_known {
                s_acc.outcome_known_count += 1;
            }
            *s_acc.tool_counts.entry(tool_id).or_default() += 1;

            if let Some(mdl) = model_opt {
                let m_id = if let Some(&id) = model_ids.get(&(src_id, mdl.to_owned())) {
                    id
                } else {
                    let id = models.len() as u32;
                    model_ids.insert((src_id, mdl.to_owned()), id);
                    models.push(ModelAcc {
                        model: mdl.to_owned(),
                        source: src.to_owned(),
                        call_count: 0,
                        error_count: 0,
                        tool_counts: HashMap::new(),
                    });
                    id
                };
                let m_acc = &mut models[m_id as usize];
                m_acc.call_count += 1;
                if is_failed {
                    m_acc.error_count += 1;
                }
                *m_acc.tool_counts.entry(tool_id).or_default() += 1;
            }
        }

        if total_calls == 0 {
            return Ok(tool_calls::StatsResponse {
                summary: tool_calls::StatsSummary::default(),
                by_tool: Vec::new(),
                by_source: Vec::new(),
                by_model: Vec::new(),
                commands,
                revision: self.1,
            });
        }

        let timed_count = all_durations.len() as u64;
        let error_rate_pct = (outcome_known_count > 0)
            .then(|| (failed_count as f64) * 100.0 / (outcome_known_count as f64));
        let avg_duration_ms = (timed_count > 0)
            .then(|| ((all_duration_sum as f64) / (timed_count as f64)).round() as i64);
        let total_duration_ms =
            (timed_count > 0).then(|| i64::try_from(all_duration_sum).unwrap_or(i64::MAX));
        let p95_duration_ms = tool_calls::percentile_95_mut(&mut all_durations);
        let calls_per_minute = match (min_ts, max_ts) {
            (Some(lo), Some(hi)) if ts_count >= 2 && hi.saturating_sub(lo) >= 60_000 => {
                Some((ts_count as f64) * 60_000.0 / ((hi - lo) as f64))
            }
            _ => None,
        };

        let summary = tool_calls::StatsSummary {
            total_calls,
            unique_tools: tools.len() as u64,
            session_count: session_ids.len() as u64,
            running_count,
            waiting_count,
            failed_count,
            outcome_known_count,
            error_rate_pct,
            timed_count,
            avg_duration_ms,
            p95_duration_ms,
            total_duration_ms,
            calls_per_minute,
        };

        let tool_names: Vec<String> = tools.iter().map(|t| t.name.clone()).collect();
        let top4 = |counts: &HashMap<u32, u64>| -> Vec<(String, u64)> {
            let mut pairs: Vec<(String, u64)> = counts
                .iter()
                .map(|(&tid, &cnt)| (tool_names[tid as usize].clone(), cnt))
                .collect();
            pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            pairs.truncate(4);
            pairs
        };

        let mut by_tool: Vec<tool_calls::ToolBreakdownRow> = tools
            .into_iter()
            .map(|mut t| {
                let mut raw_aliases: Vec<String> = t.raw_aliases.into_iter().collect();
                raw_aliases.sort();
                let timed = t.durations.len() as u64;
                let avg =
                    (timed > 0).then(|| ((t.duration_sum as f64) / (timed as f64)).round() as i64);
                let tot = (timed > 0).then(|| i64::try_from(t.duration_sum).unwrap_or(i64::MAX));
                let p95 = tool_calls::percentile_95_mut(&mut t.durations);
                let share_pct = (t.call_count as f64) * 100.0 / (total_calls as f64);
                tool_calls::ToolBreakdownRow {
                    name: t.name,
                    canonical_name: t.canonical_name,
                    category: t.category,
                    raw_aliases,
                    call_count: t.call_count,
                    share_pct,
                    session_count: t.sessions.len() as u64,
                    error_count: t.error_count,
                    waiting_count: t.waiting_count,
                    outcome_known_count: t.outcome_known_count,
                    timed_count: timed,
                    avg_duration_ms: avg,
                    p95_duration_ms: p95,
                    total_duration_ms: tot,
                    last_used_at: t.last_used_at,
                }
            })
            .collect();
        by_tool.sort_by(|a, b| {
            b.call_count
                .cmp(&a.call_count)
                .then_with(|| a.name.cmp(&b.name))
        });

        let mut by_source: Vec<tool_calls::SourceToolRow> = sources
            .into_iter()
            .map(|s| tool_calls::SourceToolRow {
                source: s.source,
                call_count: s.call_count,
                unique_tools: s.tool_counts.len() as u64,
                session_count: s.sessions.len() as u64,
                error_count: s.error_count,
                outcome_known_count: s.outcome_known_count,
                top_tools: top4(&s.tool_counts),
            })
            .collect();
        by_source.sort_by(|a, b| {
            b.call_count
                .cmp(&a.call_count)
                .then_with(|| a.source.cmp(&b.source))
        });

        let mut by_model: Vec<tool_calls::ModelToolRow> = models
            .into_iter()
            .map(|m| tool_calls::ModelToolRow {
                model: m.model,
                source: m.source,
                call_count: m.call_count,
                unique_tools: m.tool_counts.len() as u64,
                error_count: m.error_count,
                top_tools: top4(&m.tool_counts),
            })
            .collect();
        by_model.sort_by(|a, b| {
            b.call_count
                .cmp(&a.call_count)
                .then_with(|| a.model.cmp(&b.model))
        });

        Ok(tool_calls::StatsResponse {
            summary,
            by_tool,
            by_source,
            by_model,
            commands,
            revision: self.1,
        })
    }

    pub fn workspace_revision(&self) -> u64 {
        self.2
    }

    /// Persist canonical repo/worktree/folder identities and session bindings.
    ///
    /// Invariant: once a `cwd` has a verified repository/worktree identity,
    /// later missing-path or lower-confidence scans only stamp `path_missing_since`
    /// and never erase repo/worktree attribution.
    pub fn upsert_workspace_identities(
        &mut self,
        records: &[crate::workspace::WorkspaceUpsert],
        sessions: &[crate::workspace::SessionWorkspaceUpsert],
        now_ms: i64,
    ) -> Result<bool> {
        if records.is_empty() && sessions.is_empty() {
            return Ok(false);
        }
        let tx = self.0.transaction()?;
        let mut changed = false;

        for rec in records {
            let existing = tx
                .prepare_cached(
                    "SELECT claude_slug_hash,folder_label,repo_id,repo_name,repo_root,git_common_dir,
                            remote_url_norm,worktree_id,worktree_root,worktree_name,is_main_worktree,
                            last_branch,resolution_source,first_seen_at,last_seen_at,path_missing_since
                     FROM workspace_identities WHERE cwd_hash=?1",
                )?
                .query_row([&rec.cwd_hash], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, Option<String>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, Option<String>>(7)?,
                        r.get::<_, Option<String>>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, Option<i64>>(10)?.map(|v| v != 0),
                        r.get::<_, Option<String>>(11)?,
                        r.get::<_, String>(12)?,
                        r.get::<_, i64>(13)?,
                        r.get::<_, i64>(14)?,
                        r.get::<_, Option<i64>>(15)?,
                    ))
                })
                .optional()?;

            if let Some((
                old_slug,
                old_folder,
                old_repo_id,
                old_repo_name,
                old_repo_root,
                old_common,
                old_remote,
                old_wt_id,
                old_wt_root,
                old_wt_name,
                old_is_main,
                old_branch,
                old_source,
                old_first,
                old_last,
                old_missing,
            )) = existing
            {
                let old_rank = crate::workspace::source_rank(&old_source);
                let new_rank = crate::workspace::source_rank(&rec.resolution_source);
                let upgrade_repo =
                    rec.repo_id.is_some() && (old_repo_id.is_none() || new_rank >= old_rank);

                let repo_id = if upgrade_repo {
                    rec.repo_id.clone()
                } else {
                    old_repo_id.clone()
                };
                let repo_name = if upgrade_repo {
                    rec.repo_name.clone().or_else(|| old_repo_name.clone())
                } else {
                    old_repo_name.clone()
                };
                let repo_root = if upgrade_repo {
                    rec.repo_root.clone().or_else(|| old_repo_root.clone())
                } else {
                    old_repo_root.clone()
                };
                let git_common_dir = if upgrade_repo {
                    rec.git_common_dir.clone().or_else(|| old_common.clone())
                } else {
                    old_common.clone()
                };
                let worktree_id = if upgrade_repo {
                    rec.worktree_id.clone().or_else(|| old_wt_id.clone())
                } else {
                    old_wt_id.clone()
                };
                let worktree_root = if upgrade_repo {
                    rec.worktree_root.clone().or_else(|| old_wt_root.clone())
                } else {
                    old_wt_root.clone()
                };
                let worktree_name = if upgrade_repo {
                    rec.worktree_name.clone().or_else(|| old_wt_name.clone())
                } else {
                    old_wt_name.clone()
                };
                let is_main_worktree = if upgrade_repo {
                    rec.is_main_worktree.or(old_is_main)
                } else {
                    old_is_main
                };
                let resolution_source = if upgrade_repo
                    || (old_repo_id.is_none() && new_rank > old_rank)
                    || (old_repo_id.is_none()
                        && old_source == "unresolved"
                        && rec.resolution_source == "non_git")
                {
                    rec.resolution_source.clone()
                } else {
                    old_source.clone()
                };
                let claude_slug_hash = rec.claude_slug_hash.clone().or_else(|| old_slug.clone());
                let remote_url_norm = rec.remote_url_norm.clone().or_else(|| old_remote.clone());
                let last_branch = rec
                    .last_branch
                    .as_deref()
                    .filter(|b| !b.is_empty())
                    .map(str::to_owned)
                    .or_else(|| old_branch.clone());
                let path_missing_since = match rec.exists_on_disk {
                    Some(true) => None,
                    Some(false) => Some(old_missing.unwrap_or(now_ms)),
                    None => old_missing,
                };
                let last_seen_at = old_last.max(now_ms);

                let meaningful_change = claude_slug_hash != old_slug
                    || rec.folder_label != old_folder
                    || repo_id != old_repo_id
                    || repo_name != old_repo_name
                    || repo_root != old_repo_root
                    || git_common_dir != old_common
                    || remote_url_norm != old_remote
                    || worktree_id != old_wt_id
                    || worktree_root != old_wt_root
                    || worktree_name != old_wt_name
                    || is_main_worktree != old_is_main
                    || last_branch != old_branch
                    || resolution_source != old_source
                    || path_missing_since.is_some() != old_missing.is_some();

                if meaningful_change || last_seen_at > old_last {
                    tx.prepare_cached(
                        "UPDATE workspace_identities
                         SET claude_slug_hash=?1,folder_label=?2,repo_id=?3,repo_name=?4,repo_root=?5,
                             git_common_dir=?6,remote_url_norm=?7,worktree_id=?8,worktree_root=?9,
                             worktree_name=?10,is_main_worktree=?11,last_branch=?12,resolution_source=?13,
                             first_seen_at=?14,last_seen_at=?15,path_missing_since=?16
                         WHERE cwd_hash=?17",
                    )?
                    .execute(params![
                        claude_slug_hash,
                        rec.folder_label,
                        repo_id,
                        repo_name,
                        repo_root,
                        git_common_dir,
                        remote_url_norm,
                        worktree_id,
                        worktree_root,
                        worktree_name,
                        is_main_worktree.map(i64::from),
                        last_branch,
                        resolution_source,
                        old_first,
                        last_seen_at,
                        path_missing_since,
                        rec.cwd_hash,
                    ])?;
                    if meaningful_change {
                        changed = true;
                    }
                }
            } else {
                let path_missing_since = (rec.exists_on_disk == Some(false)).then_some(now_ms);
                tx.prepare_cached(
                    "INSERT INTO workspace_identities(
                        cwd_hash,cwd,claude_slug_hash,folder_label,repo_id,repo_name,repo_root,
                        git_common_dir,remote_url_norm,worktree_id,worktree_root,worktree_name,
                        is_main_worktree,last_branch,resolution_source,first_seen_at,last_seen_at,
                        path_missing_since
                     ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18)",
                )?
                .execute(params![
                    rec.cwd_hash,
                    rec.cwd,
                    rec.claude_slug_hash,
                    rec.folder_label,
                    rec.repo_id,
                    rec.repo_name,
                    rec.repo_root,
                    rec.git_common_dir,
                    rec.remote_url_norm,
                    rec.worktree_id,
                    rec.worktree_root,
                    rec.worktree_name,
                    rec.is_main_worktree.map(i64::from),
                    rec.last_branch,
                    rec.resolution_source,
                    now_ms,
                    now_ms,
                    path_missing_since,
                ])?;
                changed = true;
            }
        }

        for sess in sessions {
            let prior: Option<(String, Option<String>)> = tx
                .prepare_cached(
                    "SELECT cwd_hash,git_branch FROM session_workspaces WHERE client=?1 AND session_id=?2",
                )?
                .query_row(params![sess.client, sess.session_id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?;
            let merged_branch = sess
                .git_branch
                .as_deref()
                .filter(|b| !b.is_empty())
                .map(str::to_owned)
                .or_else(|| prior.as_ref().and_then(|(_, b)| b.clone()));
            if prior.as_ref().is_none_or(|(old_hash, old_b)| {
                old_hash != &sess.cwd_hash || old_b != &merged_branch
            }) {
                tx.prepare_cached(
                    "INSERT OR REPLACE INTO session_workspaces(client,session_id,cwd_hash,git_branch,updated_at)
                     VALUES(?1,?2,?3,?4,?5)",
                )?
                .execute(params![
                    sess.client,
                    sess.session_id,
                    sess.cwd_hash,
                    merged_branch,
                    now_ms,
                ])?;
                changed = true;
            }
        }

        if reconcile_remote_repos(&tx)? {
            changed = true;
        }
        tx.commit()?;
        if changed {
            self.2 = self.2.wrapping_add(1).max(1);
        }
        Ok(changed)
    }

    pub fn mark_missing_worktrees(
        &mut self,
        missing_hashes: &[String],
        present_hashes: &[String],
        now_ms: i64,
    ) -> Result<bool> {
        if missing_hashes.is_empty() && present_hashes.is_empty() {
            return Ok(false);
        }
        let tx = self.0.transaction()?;
        let mut changed = false;
        for hash in missing_hashes {
            let n = tx
                .prepare_cached(
                    "UPDATE workspace_identities
                     SET path_missing_since=coalesce(path_missing_since,?1)
                     WHERE cwd_hash=?2 AND path_missing_since IS NULL",
                )?
                .execute(params![now_ms, hash])?;
            if n > 0 {
                changed = true;
            }
        }
        for hash in present_hashes {
            let n = tx
                .prepare_cached(
                    "UPDATE workspace_identities
                     SET path_missing_since=NULL
                     WHERE cwd_hash=?1 AND path_missing_since IS NOT NULL",
                )?
                .execute(params![hash])?;
            if n > 0 {
                changed = true;
            }
        }
        tx.commit()?;
        if changed {
            self.2 = self.2.wrapping_add(1).max(1);
        }
        Ok(changed)
    }

    pub fn workspace_catalog(&self) -> Result<crate::workspace::WorkspaceCatalog> {
        let mut entries = Vec::new();
        {
            let mut stmt = self.0.prepare_cached(
                "SELECT cwd_hash,claude_slug_hash,cwd,folder_label,repo_id,repo_name,repo_root,
                        git_common_dir,remote_url_norm,worktree_id,worktree_root,worktree_name,
                        is_main_worktree,last_branch,resolution_source,path_missing_since
                 FROM workspace_identities
                 ORDER BY cwd_hash",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                entries.push(crate::workspace::WorkspaceEntry {
                    cwd_hash: r.get(0)?,
                    claude_slug_hash: r.get(1)?,
                    cwd: r.get(2)?,
                    folder_label: r.get(3)?,
                    repo_id: r.get(4)?,
                    repo_name: r.get(5)?,
                    repo_root: r.get(6)?,
                    git_common_dir: r.get(7)?,
                    remote_url_norm: r.get(8)?,
                    worktree_id: r.get(9)?,
                    worktree_root: r.get(10)?,
                    worktree_name: r.get(11)?,
                    is_main_worktree: r.get::<_, Option<i64>>(12)?.map(|v| v != 0),
                    last_branch: r.get(13)?,
                    resolution_source: r.get(14)?,
                    deleted: r.get::<_, Option<i64>>(15)?.is_some(),
                });
            }
        }
        let mut sessions = Vec::new();
        {
            let mut stmt = self.0.prepare_cached(
                "SELECT client,session_id,cwd_hash,git_branch
                 FROM session_workspaces
                 ORDER BY client,session_id",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                sessions.push(crate::workspace::SessionWorkspace {
                    client: r.get(0)?,
                    session_id: r.get(1)?,
                    cwd_hash: r.get(2)?,
                    git_branch: r.get(3)?,
                });
            }
        }
        Ok(crate::workspace::WorkspaceCatalog {
            revision: self.2,
            entries,
            sessions,
        })
    }

    pub fn record_quota_snapshots(
        &mut self,
        snapshots: &[crate::usage::quota_history::QuotaSnapshot],
        now_sec: i64,
    ) -> Result<usize> {
        crate::usage::quota_history::record_snapshots(&self.0, snapshots, now_sec)
    }

    pub fn quota_history(
        &self,
        query: &crate::usage::quota_history::QuotaHistoryQuery,
    ) -> Result<Vec<crate::usage::quota_history::QuotaSnapshot>> {
        crate::usage::quota_history::query_snapshots(&self.0, query)
    }

    pub fn session_tool_rollups(&self) -> Result<crate::session_clusters::SessionToolRollupsReply> {
        crate::session_clusters::load_session_tool_rollups(&self.0, self.1)
    }
}

/// Link remote-keyed deleted worktrees (e.g. recovered from Codex `git_origin_url`)
/// onto the canonical `git_common_dir`-based `repo_id` whenever a local checkout of
/// that exact remote exists in `workspace_identities`.
fn reconcile_remote_repos(tx: &rusqlite::Transaction) -> Result<bool> {
    type CanonicalRepo = (String, String, Option<String>, String);
    let mut canonical_by_remote: std::collections::BTreeMap<String, Option<CanonicalRepo>> =
        std::collections::BTreeMap::new();
    {
        let mut stmt = tx.prepare_cached(
            "SELECT remote_url_norm,repo_id,repo_name,repo_root,git_common_dir
             FROM workspace_identities
             WHERE remote_url_norm IS NOT NULL AND git_common_dir IS NOT NULL AND repo_id IS NOT NULL",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let remote: String = r.get(0)?;
            let repo_id: String = r.get(1)?;
            let repo_name: Option<String> = r.get(2)?;
            let repo_root: Option<String> = r.get(3)?;
            let common: String = r.get(4)?;
            let name = repo_name.unwrap_or_else(|| crate::workspace::folder_label(&common));
            match canonical_by_remote.entry(remote) {
                std::collections::btree_map::Entry::Vacant(v) => {
                    v.insert(Some((repo_id, name, repo_root, common)));
                }
                std::collections::btree_map::Entry::Occupied(mut o) => {
                    // Only reconcile automatically when a remote maps to one unique local repo.
                    if o.get().as_ref().is_some_and(|(id, _, _, _)| id != &repo_id) {
                        o.insert(None);
                    }
                }
            }
        }
    }

    let mut changed = false;
    for (remote, target) in canonical_by_remote {
        let Some((repo_id, repo_name, repo_root, common)) = target else {
            continue;
        };
        let n = tx
            .prepare_cached(
                "UPDATE workspace_identities
                 SET repo_id=?1,
                     repo_name=coalesce(?2, repo_name),
                     repo_root=coalesce(?3, repo_root),
                     git_common_dir=?4,
                     is_main_worktree=CASE WHEN ?3 IS NOT NULL AND cwd=?3 THEN 1 ELSE is_main_worktree END
                 WHERE remote_url_norm=?5
                   AND (git_common_dir IS NULL OR repo_id != ?1)
                   AND resolution_source IN ('codex_meta','path_marker')",
            )?
            .execute(params![repo_id, repo_name, repo_root, common, remote])?;
        if n > 0 {
            changed = true;
        }
    }
    Ok(changed)
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_hermes_probe_is_removed_from_snapshots_but_retained_in_storage() {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let mut session = Session {
            source: "Hermes".into(),
            id: "local-test".into(),
            observers: [("local-discovery".into(), false)].into(),
            local: Some(Default::default()),
            ..Default::default()
        };
        save(&store.0, &session).unwrap();
        let mut initial = Snapshot::default();
        store.session_changes("test", None, &mut initial).unwrap();
        assert_eq!(initial.sessions.len(), 1);
        let path = std::env::temp_dir().join("orca/acp-listing-sessions/hermes/run-test");
        session.local.as_mut().unwrap().project = Some(path.to_string_lossy().into_owned());
        save(&store.0, &session).unwrap();
        let mut delta = Snapshot::default();
        store
            .session_changes("test", Some(&initial.sync.unwrap().cursor), &mut delta)
            .unwrap();
        assert!(delta.sessions.is_empty());
        assert_eq!(
            delta.sync.unwrap().removed,
            [(session.source.clone(), session.id.clone())]
        );
        assert!(store.sessions().unwrap().is_empty());
        assert_eq!(
            store.session("Hermes", "local-test").unwrap().local,
            session.local
        );
    }

    #[test]
    fn hot_queries_use_partial_expression_indexes() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let plan = |sql: &str| -> String {
            let mut stmt = store
                .0
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            stmt.query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(std::result::Result::unwrap)
                .collect::<Vec<_>>()
                .join(" | ")
        };

        let bound = plan(
            "SELECT source,id,
                    json_extract(coalesce(json_extract(body,'$.process'),CASE WHEN json_extract(body,'$.observers.local-discovery')=1 THEN json_extract(body,'$.local.process') END),'$.pid'),
                    json_extract(coalesce(json_extract(body,'$.process'),CASE WHEN json_extract(body,'$.observers.local-discovery')=1 THEN json_extract(body,'$.local.process') END),'$.start')
             FROM sessions
             WHERE coalesce(json_extract(body,'$.process'),CASE WHEN json_extract(body,'$.observers.local-discovery')=1 THEN json_extract(body,'$.local.process') END) IS NOT NULL",
        );
        assert!(
            bound.contains("idx_sessions_bound"),
            "bound_sessions query did not use idx_sessions_bound: {bound}"
        );

        let local_live = plan(
            "SELECT id FROM sessions WHERE source='Codex' AND json_extract(body,'$.observers.local-discovery')=1",
        );
        assert!(
            local_live.contains("idx_sessions_local_live"),
            "inventory local-live query did not use idx_sessions_local_live: {local_live}"
        );

        let web_live = plan(
            "SELECT body FROM sessions
             WHERE instr(json_extract(body,'$.observers'),':true')>0
               AND substr(source,1,instr(source,' · ')-1) IN ('ChatGPT','Claude','Gemini','Grok')
               AND source NOT GLOB '*예시'",
        );
        assert!(
            web_live.contains("idx_sessions_web_live"),
            "expire_web query did not use idx_sessions_web_live: {web_live}"
        );

        let recovery = plan(
            "SELECT body FROM sessions WHERE source='Codex'
             AND json_extract(body,'$.observers.local-discovery')=0
             AND json_extract(body,'$.agent_state') IN ('working','blocked')
             AND NOT EXISTS (SELECT 1 FROM observation_settings WHERE source='Codex' AND enabled=0)",
        );
        assert!(
            recovery.contains("idx_sessions_codex_recovery"),
            "codex_recovery_candidates query did not use idx_sessions_codex_recovery: {recovery}"
        );

        let agy_recovery = plan(
            "SELECT body FROM sessions WHERE source='Antigravity'
             AND json_extract(body,'$.observers.local-discovery')=0
             AND json_extract(body,'$.agent_state') IN ('working','blocked')
             AND NOT EXISTS (SELECT 1 FROM observation_settings WHERE source='Antigravity' AND enabled=0)",
        );
        assert!(
            agy_recovery.contains("idx_sessions_antigravity_recovery"),
            "antigravity_recovery_candidates query did not use idx_sessions_antigravity_recovery: {agy_recovery}"
        );

        let other_recovery = plan(
            "SELECT body FROM sessions WHERE source NOT IN ('Codex','Antigravity')
             AND json_extract(body,'$.observers.local-discovery')=0
             AND json_extract(body,'$.agent_state') IN ('working','blocked')
             AND NOT EXISTS (SELECT 1 FROM observation_settings o WHERE o.source=sessions.source AND o.enabled=0)",
        );
        assert!(
            other_recovery.contains("idx_sessions_other_local_recovery"),
            "other local recovery query did not use idx_sessions_other_local_recovery: {other_recovery}"
        );
    }

    #[test]
    fn inventory_skips_unchanged_revision_within_lease_and_saves_immediately_on_change() {
        use crate::inventory::{Inventory, InventoryRow};
        use crate::telemetry::LocalDetails;

        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let make_inv = |state, branch: &str| Inventory {
            source: "Codex".into(),
            observer: "local-discovery".into(),
            service: "Codex · 자동 감지".into(),
            evidence: "test".into(),
            epoch: 1,
            complete: true,
            rows: Some(vec![InventoryRow {
                id: "s-1".into(),
                orca_id: None,
                state: Some(state),
                active_runs: None,
                label: Some("repo · s-1".into()),
                details: Some(LocalDetails {
                    branch: Some(branch.into()),
                    ..Default::default()
                }),
            }]),
        };

        store
            .inventory(&make_inv(AgentState::Working, "main"))
            .unwrap();
        let rev1 = store.max_revision().unwrap();
        let mut snap1 = Snapshot::default();
        store.session_changes("inst", None, &mut snap1).unwrap();
        let cursor1 = snap1.sync.unwrap().cursor;
        assert_eq!(cursor1.revision, rev1);

        // Identical inventory immediately after must NOT bump session revision.
        store
            .inventory(&make_inv(AgentState::Working, "main"))
            .unwrap();
        assert_eq!(store.max_revision().unwrap(), rev1);
        let mut steady = Snapshot::default();
        store
            .session_changes("inst", Some(&cursor1), &mut steady)
            .unwrap();
        assert!(steady.sessions.is_empty());
        assert!(!steady.sync.as_ref().unwrap().full);
        assert!(steady.sync.as_ref().unwrap().removed.is_empty());

        // Changing branch (details) or state must immediately persist and bump revision.
        store
            .inventory(&make_inv(AgentState::Working, "feat/perf"))
            .unwrap();
        let rev2 = store.max_revision().unwrap();
        assert!(rev2 > rev1);
        let mut delta = Snapshot::default();
        store
            .session_changes("inst", Some(&cursor1), &mut delta)
            .unwrap();
        assert_eq!(delta.sessions.len(), 1);
        assert_eq!(
            delta.sessions[0]
                .local
                .as_ref()
                .and_then(|d| d.branch.as_deref()),
            Some("feat/perf")
        );

        // Instance mismatch resets to full snapshot.
        let mut full = Snapshot::default();
        store
            .session_changes("other-inst", Some(&cursor1), &mut full)
            .unwrap();
        assert!(full.sync.unwrap().full);
        assert_eq!(full.sessions.len(), 1);
    }

    #[test]
    fn expire_web_preserves_korean_and_english_demo_sessions() {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let observed_at = chrono::DateTime::from_timestamp_millis(1_000).unwrap();
        let mut seed = |source: &str, id: &str| {
            store
                .ingest(&Event {
                    schema_version: 1,
                    event_id: format!("ev-{id}"),
                    source_id: source.into(),
                    session_id: id.into(),
                    observer_id: "obs".into(),
                    epoch: 1,
                    seq: 1,
                    observed_at,
                    request_id: "req-1".into(),
                    run_id: "run-1".into(),
                    call_id: String::new(),
                    evidence: "test".into(),
                    change: Change::Waiting {
                        reason: "confirm".into(),
                    },
                })
                .unwrap();
        };
        seed("ChatGPT · 예시", "ko-demo");
        seed("ChatGPT · Demo", "en-demo");
        seed("ChatGPT · live", "real-tab");

        store.expire_web(100_000).unwrap();

        let sessions = store.sessions().unwrap();
        let find = |id: &str| sessions.iter().find(|s| s.id == id).unwrap();
        assert_eq!(
            find("ko-demo").observers.get("obs"),
            Some(&true),
            "Korean demo session must not expire"
        );
        assert_eq!(
            find("en-demo").observers.get("obs"),
            Some(&true),
            "English demo session must not expire"
        );
        assert_eq!(
            find("real-tab").observers.get("obs"),
            Some(&false),
            "Real browser session must expire after timeout"
        );
    }

    #[test]
    fn command_stats_respect_history_comparison_and_observation_coverage() {
        use crate::tool_calls::*;
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("commands.sqlite3");
        let store = Store::open(&db).unwrap();
        let hour = 3_600_000;
        let now = 1_700_000_000_000;

        let make = |source: &str, session: &str, uid: &str, tool: &str, start: Option<i64>| {
            let mut record =
                ToolCallRecord::new(source, session, uid, tool, ToolCallOrigin::Transcript)
                    .unwrap();
            record.started_at = start;
            record.status = ToolCallStatus::Running;
            record
        };

        // Recreate the earlier schema in this temporary database and retain its index cursor.
        store.0.execute_batch(
            "ALTER TABLE tool_calls DROP COLUMN command_label;
             ALTER TABLE tool_calls DROP COLUMN command_failed;
             INSERT INTO tool_call_index_state(source,session_id,artifact_path,byte_offset,updated_at)
             VALUES('Codex','s','fixture.jsonl',42,1);"
        ).unwrap();
        store.0.execute(
            "INSERT INTO tool_calls(source,session_id,call_uid,tool_name,canonical_name,category,
             target_summary,status,started_at,ended_at,origin,updated_at)
             VALUES('Codex','s','old-diff','exec_command','shell','shell','git diff -- /private/file',
                    'completed',?1,?2,'transcript',1)",
            params![now - 2 * hour, now - 2 * hour + 125],
        ).unwrap();
        drop(store);
        let mut store = Store::open(&db).unwrap();
        let cursor = store
            .get_tool_call_index_state("Codex", "s", "fixture.jsonl")
            .unwrap()
            .unwrap();
        assert_eq!(cursor.byte_offset, 42);

        let mut status = make("Codex", "s", "status", "exec_command", Some(now - hour));
        status.capture_input(
            &serde_json::json!({"cmd": "KEY=secret git status -- /private/file"}),
            None,
        );
        status.model = Some("fixture-model".into());
        let mut result = make("Codex", "s", "status", "tool", None);
        result.status = ToolCallStatus::Failed;
        result.command_failed = Some(true);
        result.ended_at = Some(now - hour + 380);
        let mut invalid_clock = make("Codex", "s", "late", "exec_command", Some(now - 200));
        invalid_clock.command_label = Some("git status".into());
        invalid_clock.status = ToolCallStatus::Completed;
        invalid_clock.ended_at = Some(now + 60);
        invalid_clock.duration_ms = Some(0);
        let mut argument = make("Codex", "s", "argument", "exec_command", Some(now));
        argument.capture_json_input(r#"{"command":"echo git status"}"#, None);
        argument.status = ToolCallStatus::Failed;
        argument.model = status.model.clone();
        let mut spoofed = make("Codex", "s", "spoof", "exec_command", Some(now));
        spoofed.command_label = Some("git diff --token=fake-secret".into());
        spoofed.target_summary = Some("git diff -- /private/history".into());
        let mut undated = make("Codex", "s", "undated", "exec_command", None);
        undated.command_label = Some("git diff".into());
        let mut future = make("Codex", "s", "future", "exec_command", Some(now + 1));
        future.command_label = Some("git diff".into());
        let mut stale = make(
            "Codex",
            "s",
            "stale",
            "exec_command",
            Some(now - 2 * hour - 1),
        );
        stale.command_label = Some("git status".into());
        let mut interactive = make("Codex", "s", "poll", "write_stdin", Some(now));
        interactive.command_label = Some("git status".into());
        let mut outsider = make("Codex", "s2", "other", "exec_command", Some(now));
        outsider.command_label = Some("git status".into());
        let mut second_source = make("OpenCode", "s", "title", "Bash", Some(now));
        second_source.origin = ToolCallOrigin::Sqlite;
        second_source.target_summary = Some("git status".into());

        let mut openclaw = make("OpenClaw", "s", "openclaw-exec", "exec", Some(now));
        openclaw.capture_json_input(r#"{"command":"git status --short"}"#, None);

        let records = [
            status,
            result,
            invalid_clock,
            argument,
            spoofed,
            undated,
            future,
            stale,
            interactive,
            outsider,
            second_source,
            openclaw,
        ];
        store.upsert_tool_calls(&records).unwrap();
        let revision = store.tool_calls_revision();
        assert_eq!(store.upsert_tool_calls(&records).unwrap(), 0);
        assert_eq!(store.tool_calls_revision(), revision);
        let label: String = store
            .0
            .query_row(
                "SELECT command_label FROM tool_calls WHERE call_uid='spoof'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(label, "");

        let mut query = StatsQuery {
            source: Some("Codex".into()),
            session_id: Some("s".into()),
            window: TimeWindow::Hour1,
            include_commands: true,
            ..StatsQuery::default()
        };
        let commands = store
            .tool_call_stats(&query, now)
            .unwrap()
            .commands
            .unwrap();
        let find = |label| commands.rows.iter().find(|row| row.name == label).unwrap();
        assert_eq!(commands.current.shell_calls, 4);
        assert_eq!(commands.current.identified_calls, 3);
        assert_eq!(commands.previous.unwrap().identified_calls, 1);
        assert_eq!(commands.undated_calls, 1);
        assert_eq!(commands.future_calls, 1);
        assert_eq!(find("git status").current.calls, 2);
        assert_eq!(find("git status").current.timed, 1);
        assert_eq!(find("git status").current.total_elapsed_ms, Some(380));
        assert_eq!(find("git status").current.mean_elapsed_ms, Some(380));
        assert_eq!(find("git status").current.failed, 1);
        assert_eq!(find("git status").current.known_outcomes, 1);
        assert_eq!(find("git status").previous.calls, 0);
        assert_eq!(find("git diff").current.calls, 0);
        assert_eq!(find("git diff").previous.total_elapsed_ms, Some(125));
        assert_eq!(find("git diff").previous.known_outcomes, 0);
        let report = store
            .command_stats(&query, now, Default::default())
            .unwrap();
        assert_eq!(report.summary.calls, commands.current.shell_calls);
        assert_eq!(report.by_command.len(), 3);
        assert_eq!(report.by_command[0].0, "git status");
        assert_eq!(report.by_command[0].1, find("git status").current);
        assert_eq!(report.by_command[1].0, "Unclassified");
        assert_eq!(report.by_command[2].0, "echo");
        assert_eq!(report.by_command[2].1.known_outcomes, 0);
        let encoded = serde_json::to_string(&commands.rows).unwrap();
        for private_value in ["fake-secret", "KEY=", "/private/"] {
            assert!(!encoded.contains(private_value));
        }

        let mut list = tool_calls::ListQuery {
            source: query.source.clone(),
            session_id: query.session_id.clone(),
            window: query.window,
            search: "ExEc_ComMand".into(),
            limit: 1,
            ..Default::default()
        };
        let mut command = tool_calls::commands::CommandFilter {
            name: "git status".into(),
            previous: false,
        };
        let first = store.list_command_tool_calls(&list, &command, now).unwrap();
        assert_eq!(first.total, 2);
        assert_eq!(first.items[0].call_uid, "late");
        assert!(first.has_more);
        list.offset = 1;
        let last = store.list_command_tool_calls(&list, &command, now).unwrap();
        assert_eq!(last.items[0].call_uid, "status");
        assert_eq!(last.items[0].duration_ms, Some(380));
        assert!(!last.has_more);

        list.offset = 0;
        list.model = Some("fixture-model".into());
        let filtered = StatsQuery {
            model: list.model.clone(),
            ..query.clone()
        };
        let stats = store.tool_call_stats(&filtered, now).unwrap();
        assert_eq!(stats.summary.total_calls, 2);
        assert_eq!(stats.commands.unwrap().current.shell_calls, 2);
        let report = store
            .command_stats(&filtered, now, Default::default())
            .unwrap();
        let git = report
            .by_command
            .iter()
            .find(|(name, _)| *name == command.name)
            .unwrap();
        assert_eq!(git.1.calls, 1);
        assert_eq!(git.1.failed, 1);
        assert_eq!(
            store
                .list_command_tool_calls(&list, &command, now)
                .unwrap()
                .total,
            1
        );
        let failures = store
            .list_failed_command_calls(&list, &command, now)
            .unwrap();
        assert_eq!(failures.total, 1);
        assert_eq!(failures.items[0].call_uid, "status");
        list.status = Some(ToolCallStatus::Failed);
        let failed = store.list_command_tool_calls(&list, &command, now).unwrap();
        assert_eq!(failed.total, 1);
        assert_eq!(failed.items[0].call_uid, "status");
        assert_eq!(store.list_tool_calls(&list, now).unwrap().total, 2);
        assert!(
            store
                .list_command_tool_calls(
                    &tool_calls::ListQuery {
                        search: "/private/".into(),
                        ..list.clone()
                    },
                    &command,
                    now,
                )
                .unwrap()
                .items
                .is_empty()
        );

        list.status = None;
        list.model = None;
        command.name = "git diff".into();
        command.previous = true;
        let prior = store.list_command_tool_calls(&list, &command, now).unwrap();
        assert_eq!(prior.total, 1);
        assert_eq!(
            store
                .list_failed_command_calls(&list, &command, now)
                .unwrap()
                .total,
            0
        );
        store.0.execute("UPDATE tool_calls SET status='interrupted',command_failed=1 WHERE call_uid='old-diff'",[]).unwrap();
        let observed = store
            .tool_call_stats(&query, now)
            .unwrap()
            .commands
            .unwrap();
        let row = observed.rows.iter().find(|r| r.name == "git diff").unwrap();
        assert_eq!((row.previous.failed, row.previous.known_outcomes), (1, 1));
        assert_eq!(
            store
                .list_failed_command_calls(&list, &command, now)
                .unwrap()
                .total,
            1
        );
        for (status, total) in [
            (ToolCallStatus::Failed, 0),
            (ToolCallStatus::Interrupted, 1),
            (ToolCallStatus::Unknown, 0),
            (ToolCallStatus::Running, 0),
        ] {
            list.status = Some(status);
            let page = store
                .list_failed_command_calls(&list, &command, now)
                .unwrap();
            assert_eq!(page.total, total);
            assert_eq!(page.items.len(), total);
        }
        list.status = None;
        store.0.execute("UPDATE tool_calls SET status='completed',command_failed=NULL WHERE call_uid='old-diff'",[]).unwrap();
        assert_eq!(prior.items[0].call_uid, "old-diff");
        list.window = TimeWindow::All;
        command.previous = false;
        assert_eq!(
            store
                .list_command_tool_calls(&list, &command, now)
                .unwrap()
                .total,
            2
        );

        query.window = TimeWindow::All;
        query.search = "git diff".into();
        let all = store
            .tool_call_stats(&query, now)
            .unwrap()
            .commands
            .unwrap();
        assert_eq!(all.rows.len(), 1);
        assert_eq!(all.rows[0].current.calls, 2);
        assert_eq!(all.undated_calls, 1);
        assert_eq!(all.future_calls, 1);
        assert!(all.previous.is_none());
        query.search = "/private/".into();
        assert!(
            store
                .tool_call_stats(&query, now)
                .unwrap()
                .commands
                .unwrap()
                .rows
                .is_empty()
        );

        query.source = Some("OpenCode".into());
        query.search.clear();
        let opencode = store
            .tool_call_stats(&query, now)
            .unwrap()
            .commands
            .unwrap();
        assert_eq!(opencode.current.shell_calls, 1);
        assert_eq!(opencode.current.identified_calls, 0);

        query.source = Some("OpenClaw".into());
        let openclaw = store
            .tool_call_stats(&query, now)
            .unwrap()
            .commands
            .unwrap();
        assert_eq!(openclaw.current.shell_calls, 1);
        assert_eq!(openclaw.rows[0].name, "git status");
    }

    #[test]
    fn tool_calls_queries_use_covering_indexes() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        let plan = |sql: &str| -> String {
            let mut stmt = store
                .0
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            stmt.query_map([], |r| r.get::<_, String>(3))
                .unwrap()
                .map(std::result::Result::unwrap)
                .collect::<Vec<_>>()
                .join(" | ")
        };

        let sess = plan(
            "SELECT * FROM tool_calls WHERE source='Codex' AND session_id='s1' ORDER BY started_at DESC, seq DESC LIMIT 100",
        );
        assert!(
            sess.contains("idx_tool_calls_session_time"),
            "session list did not use idx_tool_calls_session_time: {sess}"
        );

        let global = plan("SELECT * FROM tool_calls ORDER BY started_at DESC, seq DESC LIMIT 100");
        assert!(
            global.contains("idx_tool_calls_time"),
            "global list did not use idx_tool_calls_time: {global}"
        );

        let by_name = plan("SELECT * FROM tool_calls WHERE tool_name='Bash' AND started_at>=1000");
        assert!(
            by_name.contains("idx_tool_calls_name_time"),
            "tool_name query did not use idx_tool_calls_name_time: {by_name}"
        );

        let by_canon =
            plan("SELECT * FROM tool_calls WHERE canonical_name='shell' AND started_at>=1000");
        assert!(
            by_canon.contains("idx_tool_calls_canonical_time"),
            "canonical_name query did not use idx_tool_calls_canonical_time: {by_canon}"
        );

        let by_source = plan("SELECT * FROM tool_calls WHERE source='Codex' AND started_at>=1000");
        assert!(
            by_source.contains("idx_tool_calls_source_time"),
            "source query did not use idx_tool_calls_source_time: {by_source}"
        );

        let by_status = plan("SELECT * FROM tool_calls WHERE status='failed' AND started_at>=1000");
        assert!(
            by_status.contains("idx_tool_calls_status_time"),
            "status query did not use idx_tool_calls_status_time: {by_status}"
        );

        let running_ids = plan(
            "SELECT provider_call_id FROM tool_calls WHERE status='running' AND source='Codex' AND session_id='s1' AND provider_call_id IS NOT NULL AND provider_call_id != ''",
        );
        assert!(
            running_ids.contains("idx_tool_calls_status_time")
                || running_ids.contains("idx_tool_calls_session_time")
                || running_ids.contains("sqlite_autoindex_tool_calls_1"),
            "running_tool_call_ids did not use an index: {running_ids}"
        );
    }

    #[test]
    fn slowest_tool_calls_break_ties_and_put_unknown_durations_last() {
        use crate::tool_calls::{ListQuery, SortOrder, ToolCallOrigin, ToolCallRecord};

        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let row = |source, session, uid, started_at, seq, duration_ms| {
            let mut call =
                ToolCallRecord::new(source, session, uid, "Bash", ToolCallOrigin::Transcript)
                    .unwrap();
            call.started_at = started_at;
            call.seq = seq;
            call.duration_ms = duration_ms;
            call
        };
        let rows = [
            row("Codex", "s2", "same", Some(100), 1, Some(10)),
            row("Codex", "s1", "same", Some(100), 1, Some(10)),
            row("Codex", "s1", "a", Some(100), 1, Some(10)),
            row("Claude Code", "s1", "same", Some(100), 1, Some(10)),
            row("Codex", "s1", "seq", Some(100), 2, Some(10)),
            row("Codex", "s1", "recent", Some(200), 1, Some(10)),
            row("Codex", "s1", "null-time", None, 2, Some(10)),
            row("Codex", "s1", "slowest", Some(10), 1, Some(62_000)),
            row("Codex", "s1", "zero", Some(10), 1, Some(0)),
            row("Codex", "s1", "negative", Some(400), 1, Some(-1)),
            row("Codex", "s1", "missing", Some(500), 1, None),
            row("Codex", "s1", "malformed", Some(300), 1, None),
        ];
        store.upsert_tool_calls(&rows).unwrap();
        store
            .0
            .execute(
                "UPDATE tool_calls SET duration_ms='bad' WHERE call_uid='malformed'",
                [],
            )
            .unwrap();
        let mut query = ListQuery {
            order: SortOrder::SlowestFirst,
            limit: 5,
            ..Default::default()
        };
        let mut items = Vec::new();
        loop {
            let page = store.list_tool_calls(&query, 1_000).unwrap();
            assert_eq!(page.total, rows.len());
            assert_eq!(page.offset, items.len());
            items.extend(page.items);
            if !page.has_more {
                break;
            }
            query.offset = items.len();
        }
        let keys = |calls: &[ToolCallRecord]| {
            calls
                .iter()
                .map(|r| (r.source.clone(), r.session_id.clone(), r.call_uid.clone()))
                .collect::<Vec<_>>()
        };
        let expected = [7, 5, 4, 3, 2, 1, 0, 6, 8, 10, 9, 11].map(|i| rows[i].clone());
        assert_eq!(keys(&items), keys(&expected));
        assert_eq!(items[8].duration_ms, Some(0));
        assert!(items[9..].iter().all(|item| item.duration_ms.is_none()));
    }

    #[test]
    fn tool_calls_upsert_dedup_alias_migration_pause_and_stats_accuracy() {
        use crate::tool_calls::*;

        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let rev0 = store.tool_calls_revision();

        // 1. PreToolUse (hook) + PermissionRequest + PostToolUseFailure merge idempotently into 1 row.
        let mut r_start =
            ToolCallRecord::new("Claude Code", "s1", "toolu_1", "Bash", ToolCallOrigin::Hook)
                .unwrap();
        r_start.started_at = Some(10_000);
        r_start.status = ToolCallStatus::Running;
        r_start.target_summary = Some("cargo test".into());
        r_start.model = Some("claude-sonnet-4".into());
        r_start.seq = 1;

        let mut r_wait =
            ToolCallRecord::new("Claude Code", "s1", "toolu_1", "tool", ToolCallOrigin::Hook)
                .unwrap();
        r_wait.status = ToolCallStatus::WaitingApproval;

        let mut r_fail = ToolCallRecord::new(
            "Claude Code",
            "s1",
            "toolu_1",
            "tool",
            ToolCallOrigin::Transcript,
        )
        .unwrap();
        r_fail.ended_at = Some(12_500);
        r_fail.status = ToolCallStatus::Failed;
        r_fail.error_summary = Some("exit code 101".into());

        // Out-of-order Running update after Failed must NOT downgrade terminal status.
        let mut r_stale = ToolCallRecord::new(
            "Claude Code",
            "s1",
            "toolu_1",
            "Bash",
            ToolCallOrigin::Transcript,
        )
        .unwrap();
        r_stale.started_at = Some(10_100);
        r_stale.status = ToolCallStatus::Running;

        assert!(store.upsert_tool_calls(&[r_start, r_wait, r_fail]).unwrap() > 0);
        let rev1 = store.tool_calls_revision();
        assert!(rev1 > rev0);
        assert_eq!(store.upsert_tool_calls(&[r_stale]).unwrap(), 0);
        assert_eq!(store.tool_calls_revision(), rev1);

        // 2. Add a Codex shell call (canonical alias of Bash) + an untimed/unknown-outcome call.
        let mut r_codex = ToolCallRecord::new(
            "Codex",
            "host-orca-id",
            "c-1",
            "exec_command",
            ToolCallOrigin::Transcript,
        )
        .unwrap();
        r_codex.started_at = Some(100_000);
        r_codex.ended_at = Some(100_500);
        r_codex.status = ToolCallStatus::Completed;
        r_codex.model = Some("gpt-5.3-codex".into());
        r_codex.seq = 1;
        store.upsert_tool_calls(&[r_codex]).unwrap();

        // Migrate Orca host ID -> native ID and verify tool_calls followed!
        store
            .reconcile_discovery_alias("Codex", "host-orca-id", "native-codex-id")
            .unwrap();
        let migrated = store
            .list_tool_calls(
                &ListQuery {
                    source: Some("Codex".into()),
                    session_id: Some("native-codex-id".into()),
                    ..Default::default()
                },
                200_000,
            )
            .unwrap();
        assert_eq!(migrated.total, 1);
        assert_eq!(migrated.items[0].duration_ms, Some(500));

        // 3. Pause suppression: paused source must not ingest new tool calls.
        store.observe("Hermes", false).unwrap();
        let mut r_paused =
            ToolCallRecord::new("Hermes", "h1", "hc-1", "web_search", ToolCallOrigin::Sqlite)
                .unwrap();
        r_paused.status = ToolCallStatus::Unknown;
        assert_eq!(store.upsert_tool_calls(&[r_paused]).unwrap(), 0);

        // 4. Raw vs Canonical stats + honest None when untimed/unknown.
        let raw_stats = store
            .tool_call_stats(&StatsQuery::default(), 200_000)
            .unwrap();
        assert_eq!(raw_stats.summary.total_calls, 2);
        assert_eq!(raw_stats.summary.unique_tools, 2);
        assert_eq!(raw_stats.summary.failed_count, 1);
        assert_eq!(raw_stats.summary.outcome_known_count, 2);
        assert_eq!(raw_stats.summary.error_rate_pct, Some(50.0));
        assert_eq!(raw_stats.summary.timed_count, 2);
        assert_eq!(raw_stats.summary.avg_duration_ms, Some(1500));
        assert_eq!(raw_stats.summary.total_duration_ms, Some(3000));
        assert_eq!(raw_stats.summary.p95_duration_ms, Some(2500));
        assert!(raw_stats.summary.calls_per_minute.is_some());

        let canon_stats = store
            .tool_call_stats(
                &StatsQuery {
                    group_by_canonical: true,
                    ..Default::default()
                },
                200_000,
            )
            .unwrap();
        assert_eq!(canon_stats.summary.unique_tools, 1);
        assert_eq!(canon_stats.by_tool.len(), 1);
        assert_eq!(canon_stats.by_tool[0].name, "shell");
        assert_eq!(
            canon_stats.by_tool[0].raw_aliases,
            vec!["Bash".to_owned(), "exec_command".to_owned()]
        );

        // 5. Untimed / unknown-outcome source reports None (never fabricated 0ms / 0%).
        store.observe("Hermes", true).unwrap();
        let mut r_unknown =
            ToolCallRecord::new("Hermes", "h2", "hc-2", "custom_tool", ToolCallOrigin::Abtop)
                .unwrap();
        r_unknown.status = ToolCallStatus::Unknown;
        store.upsert_tool_calls(&[r_unknown]).unwrap();
        let hermes_stats = store
            .tool_call_stats(
                &StatsQuery {
                    source: Some("Hermes".into()),
                    ..Default::default()
                },
                200_000,
            )
            .unwrap();
        assert_eq!(hermes_stats.summary.total_calls, 1);
        assert_eq!(hermes_stats.summary.timed_count, 0);
        assert_eq!(hermes_stats.summary.avg_duration_ms, None);
        assert_eq!(hermes_stats.summary.p95_duration_ms, None);
        assert_eq!(hermes_stats.summary.total_duration_ms, None);
        assert_eq!(hermes_stats.summary.error_rate_pct, None);
        assert_eq!(hermes_stats.summary.calls_per_minute, None);
    }

    #[test]
    fn apply_inventory_merges_antigravity_speed_samples_and_preserves_provider_rate() {
        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let epoch = 1_796_787_000_000i64;
        let report =
            |samples: Vec<(i64, f64)>, rate: f64, output: u64| crate::inventory::Inventory {
                source: "Antigravity".into(),
                observer: "local-discovery".into(),
                service: "Antigravity".into(),
                evidence: "test".into(),
                epoch,
                complete: true,
                rows: Some(vec![crate::inventory::InventoryRow {
                    id: "agy-speed-1".into(),
                    orca_id: None,
                    state: Some(crate::AgentState::Working),
                    active_runs: None,
                    label: Some("agy-speed".into()),
                    details: Some(crate::telemetry::LocalDetails {
                        model: Some("gemini-4-neon".into()),
                        output: Some(output),
                        context: Some(25_000),
                        limit: Some(512_000),
                        output_rate: Some(rate),
                        interval_ms: Some(10_000),
                        speed_samples: samples,
                        ..Default::default()
                    }),
                }]),
            };

        store
            .inventory(&report(
                vec![(1_796_787_100_000, 42.5), (1_796_787_200_000, 68.0)],
                68.0,
                1_200,
            ))
            .unwrap();
        let s1 = store.session("Antigravity", "agy-speed-1").unwrap();
        assert_eq!(
            s1.speeds,
            vec![(1_796_787_100_000, 42.5), (1_796_787_200_000, 68.0)]
        );
        let d1 = s1.local.as_ref().unwrap();
        assert_eq!(d1.output_rate, Some(68.0));
        assert_eq!(d1.interval_ms, Some(10_000));
        assert!(d1.speed_samples.is_empty());

        // Subsequent unchanged tick preserves provider rate without duplicating speeds.
        let rev_before = store.max_revision().unwrap();
        store
            .inventory(&report(
                vec![(1_796_787_100_000, 42.5), (1_796_787_200_000, 68.0)],
                68.0,
                1_200,
            ))
            .unwrap();
        let s2 = store.session("Antigravity", "agy-speed-1").unwrap();
        assert_eq!(s2.speeds.len(), 2);
        assert_eq!(s2.local.as_ref().unwrap().output_rate, Some(68.0));
        assert_eq!(store.max_revision().unwrap(), rev_before);
    }

    #[test]
    fn tool_calls_search_matches_stored_command_label_across_views() {
        use crate::tool_calls::*;

        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let now = 10_000_000;
        let mut recognized = ToolCallRecord::new(
            "Codex",
            "fixture-session",
            "search-call",
            "exec_command",
            ToolCallOrigin::Transcript,
        )
        .unwrap();
        recognized.command_label = Some("rg".into());
        recognized.target_summary = Some("Scan fixture files".into());
        recognized.status = ToolCallStatus::Completed;
        recognized.started_at = Some(now - 1_000);
        let mut older = recognized.clone();
        older.call_uid = "older-call".into();
        older.started_at = Some(now - 7_200_001);
        let mut other_session = recognized.clone();
        other_session.session_id = "other-session".into();
        let mut other_source = recognized.clone();
        other_source.source = "Antigravity".into();
        let mut legacy = ToolCallRecord::new(
            "Codex",
            "fixture-session",
            "legacy-call",
            "exec_command",
            ToolCallOrigin::Transcript,
        )
        .unwrap();
        legacy.target_summary = Some("Read fixture report_100%".into());
        legacy.status = ToolCallStatus::Failed;
        legacy.started_at = Some(now - 2_000);
        store
            .upsert_tool_calls(&[recognized, legacy, older, other_session, other_source])
            .unwrap();

        let mut query = ListQuery {
            source: Some("Codex".into()),
            session_id: Some("fixture-session".into()),
            window: TimeWindow::Hour1,
            search: " RG ".into(),
            ..Default::default()
        };
        let stats = |query: &ListQuery| {
            store
                .tool_call_stats(
                    &StatsQuery {
                        source: query.source.clone(),
                        session_id: query.session_id.clone(),
                        window: query.window,
                        search: query.search.clone(),
                        include_commands: true,
                        ..Default::default()
                    },
                    now,
                )
                .unwrap()
        };

        let page = store.list_tool_calls(&query, now).unwrap();
        assert_eq!(page.total, 1);
        assert_eq!(page.items[0].call_uid, "search-call");

        let matched = stats(&query);
        assert_eq!(matched.summary.total_calls, 1);
        assert_eq!(matched.by_tool.len(), 1);
        assert_eq!(matched.by_tool[0].name, "exec_command");
        assert_eq!(matched.by_tool[0].call_count, 1);
        let commands = matched.commands.unwrap();
        assert_eq!(commands.rows.len(), 1);
        assert_eq!(commands.rows[0].name, "rg");
        assert_eq!(commands.rows[0].current.calls, 1);

        query.status = Some(ToolCallStatus::Failed);
        assert_eq!(store.list_tool_calls(&query, now).unwrap().total, 0);
        query.status = None;

        for (search, expected) in [
            ("fixture", 2),
            ("REPORT_100%", 1),
            ("report%100", 0),
            ("r_", 0),
            ("unrelated", 0),
            ("", 2),
        ] {
            query.search = search.into();
            assert_eq!(
                store.list_tool_calls(&query, now).unwrap().total,
                expected,
                "Log results for {search:?}"
            );
            assert_eq!(
                stats(&query).summary.total_calls,
                expected as u64,
                "Stats results for {search:?}"
            );
        }
    }

    #[test]
    fn tool_calls_store_repairs_and_prevents_completed_command_failed_contradictions() {
        use crate::tool_calls::*;

        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("contradiction.sqlite3");
        let now = 1_750_000_010_000i64;
        {
            let store = Store::open(&db_path).unwrap();
            // Simulate a contradictory row written by an earlier indexer where exit_code != 0
            // set command_failed=1 while leaving status='completed'.
            store
                .0
                .execute(
                    "INSERT INTO tool_calls(source,session_id,call_uid,tool_name,canonical_name,category,
                     status,started_at,ended_at,origin,updated_at,command_label,command_failed)
                     VALUES('Hermes','s1','legacy-bad','terminal','shell','shell',
                            'completed',?1,?2,'sqlite',1,'git diff',1)",
                    params![now - 2_000, now - 1_000],
                )
                .unwrap();
        }

        // Reopening Store repairs the contradictory row in place.
        let mut store = Store::open(&db_path).unwrap();
        let mut incoming = ToolCallRecord::new(
            "Hermes",
            "s1",
            "incoming-bad",
            "terminal",
            ToolCallOrigin::Sqlite,
        )
        .unwrap();
        incoming.started_at = Some(now - 500);
        incoming.ended_at = Some(now - 100);
        incoming.status = ToolCallStatus::Completed;
        incoming.command_label = Some("cargo test".into());
        incoming.command_failed = Some(true);
        store.upsert_tool_calls(&[incoming]).unwrap();

        let page = store
            .list_tool_calls(
                &ListQuery {
                    source: Some("Hermes".into()),
                    session_id: Some("s1".into()),
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        assert_eq!(page.total, 2);
        for item in &page.items {
            assert_eq!(item.status, ToolCallStatus::Failed);
        }
        let healed = page
            .items
            .iter()
            .find(|r| r.call_uid == "legacy-bad")
            .unwrap();
        assert_eq!(healed.error_summary.as_deref(), Some("command failed"));

        let stats = store
            .tool_call_stats(
                &StatsQuery {
                    source: Some("Hermes".into()),
                    session_id: Some("s1".into()),
                    window: TimeWindow::All,
                    include_commands: true,
                    ..Default::default()
                },
                now,
            )
            .unwrap();
        assert_eq!(stats.summary.failed_count, 2);
        let cmds = stats.commands.unwrap();
        let total_cmd_failed: u64 = cmds.rows.iter().map(|r| r.current.failed).sum();
        assert_eq!(total_cmd_failed, 2);
    }

    #[test]
    fn inventory_preserves_sticky_telemetry_across_sparse_done_and_none_details() {
        use crate::inventory::{Inventory, InventoryRow};
        use crate::telemetry::{Child, LocalDetails, Quota};

        let mut store = Store::open(Path::new(":memory:")).unwrap();
        let inv = |state: Option<AgentState>, details: Option<LocalDetails>| Inventory {
            source: "Codex".into(),
            observer: "local-discovery".into(),
            service: "Codex · 자동 감지".into(),
            evidence: "test".into(),
            epoch: 1,
            complete: true,
            rows: Some(vec![InventoryRow {
                id: "codex-1".into(),
                orca_id: None,
                state,
                active_runs: None,
                label: Some("repo · codex-1".into()),
                details,
            }]),
        };

        // 1. Initial hydrated working tick with full telemetry + ephemeral process info.
        store
            .inventory(&inv(
                Some(AgentState::Working),
                Some(LocalDetails {
                    state: Some(AgentState::Working),
                    model: Some("gpt-5.4".into()),
                    project: Some("/repo/worktree".into()),
                    branch: Some("feat/alpha".into()),
                    input: Some(12_000),
                    output: Some(450),
                    cached: Some(8_000),
                    total: Some(12_450),
                    context: Some(12_000),
                    limit: Some(272_000),
                    turns: Some(3),
                    codex_home: Some(std::path::PathBuf::from("/tmp/codex-home")),
                    conversation_profile: Some(std::path::PathBuf::from("/tmp/codex-home")),
                    parent_session_id: Some("parent-1".into()),
                    last_operation: Some("도구 호출 · exec".into()),
                    activity_at: Some(1_700_000_000_000),
                    quotas: vec![Quota {
                        minutes: 300,
                        used: 24.0,
                        resets_at: Some(1_700_010_000),
                    }],
                    process: Some(ProcessKey {
                        pid: 4242,
                        start: 99,
                    }),
                    children: vec![Child {
                        pid: 4243,
                        executable: "sh".into(),
                    }],
                    child_count: 1,
                    ports: Some(vec![3000]),
                    output_rate: Some(45.0),
                    interval_ms: Some(2_000),
                    ..Default::default()
                }),
            ))
            .unwrap();

        // 2. Sparse Done tick (e.g. Orca exit after process disappears) must NOT wipe sticky fields,
        //    while still clearing ephemeral live-process fields.
        store
            .inventory(&inv(
                Some(AgentState::Done),
                Some(LocalDetails {
                    idle_proof_at: Some(1_700_000_010_000),
                    ..Default::default()
                }),
            ))
            .unwrap();
        let after_sparse = store.session("Codex", "codex-1").unwrap();
        let d = after_sparse.local.as_ref().unwrap();
        assert_eq!(d.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(d.project.as_deref(), Some("/repo/worktree"));
        assert_eq!(d.branch.as_deref(), Some("feat/alpha"));
        assert_eq!(
            (d.input, d.output, d.cached, d.total),
            (Some(12_000), Some(450), Some(8_000), Some(12_450))
        );
        assert_eq!((d.context, d.limit), (Some(12_000), Some(272_000)));
        assert_eq!(d.turns, Some(3));
        assert_eq!(d.codex_home.as_deref(), Some(Path::new("/tmp/codex-home")));
        assert!(d.conversation_profile.is_none());
        assert_eq!(d.parent_session_id.as_deref(), Some("parent-1"));
        assert_eq!(d.quotas.len(), 1);
        assert_eq!(d.last_operation.as_deref(), Some("도구 호출 · exec"));
        assert_eq!(d.activity_at, Some(1_700_000_000_000));
        assert_eq!(d.process, None);
        assert!(d.children.is_empty());
        assert_eq!(d.child_count, 0);
        assert_eq!(d.ports, None);
        assert_eq!(d.output_rate, None);

        // 3. `details: None` tick must also preserve sticky telemetry instead of wiping `local`.
        store.inventory(&inv(Some(AgentState::Done), None)).unwrap();
        let after_none = store.session("Codex", "codex-1").unwrap();
        let d2 = after_none.local.as_ref().unwrap();
        assert_eq!(d2.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(d2.input, Some(12_000));
        assert_eq!(d2.branch.as_deref(), Some("feat/alpha"));
        assert_eq!(d2.process, None);

        // 4. Subsequent hydrated tick with updated values overrides sticky fields immediately.
        store
            .inventory(&inv(
                Some(AgentState::Working),
                Some(LocalDetails {
                    branch: Some("feat/beta".into()),
                    output: Some(900),
                    activity_at: Some(1_700_000_020_000),
                    ..Default::default()
                }),
            ))
            .unwrap();
        let after_update = store.session("Codex", "codex-1").unwrap();
        let d3 = after_update.local.as_ref().unwrap();
        assert_eq!(d3.branch.as_deref(), Some("feat/beta"));
        assert_eq!(d3.output, Some(900));
        assert_eq!(d3.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(d3.activity_at, Some(1_700_000_020_000));
    }

    #[test]
    fn backfill_local_details_repairs_missing_fields_without_overwriting_existing_or_paused() {
        use crate::inventory::{Inventory, InventoryRow};
        use crate::telemetry::LocalDetails;

        let mut store = Store::open(Path::new(":memory:")).unwrap();
        store
            .inventory(&Inventory {
                source: "Codex".into(),
                observer: "local-discovery".into(),
                service: "Codex · 자동 감지".into(),
                evidence: "test".into(),
                epoch: 1,
                complete: true,
                rows: Some(vec![InventoryRow {
                    id: "codex-empty".into(),
                    orca_id: None,
                    state: Some(AgentState::Done),
                    active_runs: None,
                    label: Some("codex-empty".into()),
                    details: None,
                }]),
            })
            .unwrap();
        assert!(
            store
                .session("Codex", "codex-empty")
                .unwrap()
                .local
                .is_none()
        );

        // Missing session must not be fabricated.
        assert!(
            !store
                .backfill_local_details(
                    "Codex",
                    "does-not-exist",
                    &LocalDetails {
                        model: Some("gpt-5.4".into()),
                        ..Default::default()
                    },
                )
                .unwrap()
        );

        // Backfill fills empty telemetry and merges speed samples.
        let changed = store
            .backfill_local_details(
                "Codex",
                "codex-empty",
                &LocalDetails {
                    model: Some("gpt-5.4".into()),
                    project: Some("/ws".into()),
                    branch: Some("main".into()),
                    input: Some(4_000),
                    output: Some(200),
                    context: Some(4_000),
                    limit: Some(272_000),
                    speed_samples: vec![(1_700_000_001_000, 62.5)],
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(changed);
        let repaired = store.session("Codex", "codex-empty").unwrap();
        let d = repaired.local.as_ref().unwrap();
        assert_eq!(d.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(d.branch.as_deref(), Some("main"));
        assert_eq!(d.input, Some(4_000));
        assert_eq!(repaired.speeds, vec![(1_700_000_001_000, 62.5)]);

        // Re-running with different model does NOT overwrite existing non-empty fields.
        assert!(
            !store
                .backfill_local_details(
                    "Codex",
                    "codex-empty",
                    &LocalDetails {
                        model: Some("other-model".into()),
                        ..Default::default()
                    },
                )
                .unwrap()
        );
        assert_eq!(
            store
                .session("Codex", "codex-empty")
                .unwrap()
                .local
                .as_ref()
                .and_then(|l| l.model.as_deref()),
            Some("gpt-5.4")
        );

        // Paused source is skipped cleanly.
        store.observe("Codex", false).unwrap();
        assert!(
            !store
                .backfill_local_details(
                    "Codex",
                    "codex-empty",
                    &LocalDetails {
                        turns: Some(7),
                        ..Default::default()
                    },
                )
                .unwrap()
        );
    }
}

#[test]
fn result_batch_is_atomic_reversible_and_never_marks_a_later_arrival() {
    let mut db = Store::open(Path::new(":memory:")).unwrap();
    let mut s = Session {
        source: "test".into(),
        id: "one".into(),
        ..Default::default()
    };
    s.results.insert("old".into(), false);
    s.results.insert("next".into(), false);
    save(&db.0, &s).unwrap();
    let mut batch = vec![("test".into(), "one".into(), vec!["old".into()])];
    batch.push(("test".into(), "absent".into(), vec!["bad".into()]));
    assert!(db.ack_results(&batch, true).is_err());
    assert!(!db.session("test", "one").unwrap().results["old"]);
    batch.pop();
    db.ack_results(&batch, true).unwrap();
    let after = db.session("test", "one").unwrap();
    assert!(after.results["old"] && !after.results["next"]);
    assert!(db.ack_results(&batch, true).is_err());
    db.ack_results(&batch, false).unwrap();
    assert_eq!(db.session("test", "one").unwrap().results, s.results);
}
