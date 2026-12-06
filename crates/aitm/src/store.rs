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

fn pending_codex_recovery(s: &Session) -> bool {
    s.source == "Codex"
        && s.runs.is_empty()
        && s.observers.len() == 1
        && s.observers.get("local-discovery") == Some(&false)
        && s.observation_lost()
}

pub struct Store(Connection);
impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch("PRAGMA journal_mode=WAL;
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
 INSERT INTO session_revisions(source,id) SELECT source,id FROM sessions s WHERE NOT EXISTS(SELECT 1 FROM session_revisions r WHERE r.source=s.source AND r.id=s.id);")?;
        Ok(Self(db))
    }
    pub fn sessions(&self) -> Result<Vec<Session>> {
        let mut q = self.0.prepare(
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
        ensure!(
            title.chars().count() <= 80 && !title.chars().any(char::is_control),
            "세션 이름은 한 줄 80자까지 입력할 수 있습니다"
        );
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
            let marker = s.current_issue().context("확인할 관측 문제가 없습니다")?;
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
}
fn record(tx: &rusqlite::Transaction, e: &Event) -> Result<bool> {
    e.validate()?;
    let settings: Option<(bool, i64)> = tx
        .query_row(
            "SELECT enabled,since FROM observation_settings WHERE source=?",
            [&e.source_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    if settings.is_some_and(|(enabled, since)| !enabled || e.observed_at.timestamp_millis() < since)
    {
        return Ok(false);
    }
    let previous:Option<(i64,i64)>=tx.query_row("SELECT epoch,seq FROM events WHERE source=?1 AND observer=?2 ORDER BY epoch DESC,seq DESC LIMIT 1",params![e.source_id,e.observer_id],|r|Ok((r.get(0)?,r.get(1)?))).optional()?;
    let body = serde_json::to_string(e)?;
    let n = tx.execute(
        "INSERT OR IGNORE INTO events(id,source,observer,epoch,seq,body) VALUES(?,?,?,?,?,?)",
        params![e.event_id, e.source_id, e.observer_id, e.epoch, e.seq, body],
    )?;
    if n == 0 {
        let original: Option<String> = tx
            .query_row(
                "SELECT body FROM events WHERE id=?",
                params![e.event_id],
                |r| r.get(0),
            )
            .optional()?;
        ensure!(
            original.as_deref() == Some(&body),
            "event identity conflict"
        );
        return Ok(false);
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
        save(tx, &s)?;
    }
    Ok(true)
}
fn load(db: &Connection, source: &str, id: &str) -> Result<Session> {
    let raw = db
        .query_row(
            "SELECT s.body,a.kind,a.mark_count,a.at,a.run_id,a.last_observed
             FROM sessions s
             LEFT JOIN issue_acknowledgements a ON a.source=s.source AND a.id=s.id
             WHERE s.source=? AND s.id=?",
            params![source, id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Option<String>>(1)?,
                    r.get::<_, Option<i64>>(2)?,
                    r.get::<_, Option<i64>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                ))
            },
        )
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
    db.execute(
        "INSERT OR REPLACE INTO sessions VALUES(?,?,?)",
        params![s.source, s.id, serde_json::to_string(s)?],
    )?;
    Ok(())
}
impl Store {
    pub(crate) fn codex_recovery_candidates(&self) -> Result<Vec<Session>> {
        let mut q = self.0.prepare(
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
            || end.at <= session.agent_state_at
            || end.at > chrono::Utc::now().timestamp_millis()
            || session
                .local
                .as_ref()
                .and_then(|d| d.activity_at)
                .is_some_and(|at| end.at < at)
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
        local.last_operation = Some(format!("턴 {}", phase.label()));
        session.marks.push(Mark {
            at: end.at,
            phase,
            run: String::new(),
            call: String::new(),
            evidence: format!("Codex 로컬 기록에서 턴 {} 확인", phase.label()),
        });
        session.marks.sort_by_key(|mark| mark.at);
        save(&tx, &session)?;
        tx.commit()?;
        Ok(true)
    }

    pub fn next_seq(&self, source: &str, observer: &str, epoch: i64) -> Result<i64> {
        Ok(self.0.query_row(
            "SELECT coalesce(max(seq),0)+1 FROM events WHERE source=? AND observer=? AND epoch=?",
            params![source, observer, epoch],
            |r| r.get(0),
        )?)
    }
    pub fn disconnect(&mut self, s: &Session, id: &str, reason: &str) -> Result<()> {
        let mut session = self.session(&s.source, &s.id)?;
        if !session.observers.get(id).copied().unwrap_or(false) {
            return Ok(());
        }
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
        for s in self.sessions()?.into_iter().filter(|s| {
            ["ChatGPT · ", "Claude · ", "Gemini · ", "Grok · "]
                .iter()
                .any(|p| s.source.starts_with(p))
                && !s.source.ends_with("예시")
        }) {
            for (id, live) in &s.observers {
                if *live && now - s.observed.get(id).copied().unwrap_or(s.last) > 45000 {
                    self.disconnect(&s, id, "브라우저 관측 신호 만료")?;
                }
            }
        }
        Ok(())
    }
}

impl Store {
    pub fn service(&self, status: Service) -> Result<()> {
        self.0.execute(
            "INSERT OR REPLACE INTO services VALUES(?,?)",
            params![status.name, serde_json::to_string(&status)?],
        )?;
        Ok(())
    }
    pub fn services(&self) -> Result<Vec<Service>> {
        let mut q = self.0.prepare("SELECT body FROM services ORDER BY name")?;
        q.query_map([], |r| r.get::<_, String>(0))?
            .map(|s| Ok(serde_json::from_str(&s?)?))
            .collect()
    }
}

impl Store {
    pub fn bound_sessions(&self) -> Result<Vec<(String, String, ProcessKey)>> {
        let mut q=self.0.prepare("SELECT source,id,json_extract(binding,'$.pid'),json_extract(binding,'$.start') FROM (SELECT source,id,coalesce(json_extract(body,'$.process'),CASE WHEN json_extract(body,'$.observers.local-discovery')=1 THEN json_extract(body,'$.local.process') END) AS binding FROM sessions) WHERE binding IS NOT NULL")?;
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
            .query_row(
                "SELECT enabled FROM observation_settings WHERE source=?",
                [source],
                |r| r.get::<_, bool>(0),
            )
            .optional()
            .ok()
            .flatten()
            == Some(false)
    }
    pub fn resolve_alias(&self, source: &str, host_id: &str) -> Option<String> {
        self.0
            .query_row(
                "SELECT native_id FROM discovery_aliases WHERE source=? AND host_id=?",
                params![source, host_id],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten()
    }
    pub fn paused(&self) -> Result<Vec<String>> {
        let mut q = self
            .0
            .prepare("SELECT source FROM observation_settings WHERE enabled=0 ORDER BY source")?;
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
fn discovery_id(
    tx: &Connection,
    source: &str,
    row: &crate::inventory::InventoryRow,
) -> Result<String> {
    let Some(host) = &row.orca_id else {
        return Ok(row.id.clone());
    };
    if &row.id == host {
        return Ok(tx
            .query_row(
                "SELECT native_id FROM discovery_aliases WHERE source=? AND host_id=?",
                params![source, host],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| row.id.clone()));
    }
    tx.execute("INSERT INTO discovery_aliases VALUES(?,?,?) ON CONFLICT(source,host_id) DO UPDATE SET native_id=excluded.native_id WHERE native_id!=excluded.native_id",params![source,host,row.id])?;
    let fallback = load(tx, source, host)?;
    if !fallback.id.is_empty()
        && fallback.observers.keys().all(|o| o == "local-discovery")
        && fallback.runs.is_empty()
        && fallback.results.is_empty()
    {
        let mut target = load(tx, source, &row.id)?;
        if target.id.is_empty() {
            target = fallback;
            target.id.clone_from(&row.id);
        } else {
            if target.title.is_none() {
                target.title = fallback.title;
            }
            if target.acknowledged_issue.is_none() {
                target.acknowledged_issue = fallback.acknowledged_issue;
            }
            target.since = target.since.min(fallback.since);
            target.marks.extend(fallback.marks);
            target.marks.sort_by_key(|m| m.at);
        }
        tx.execute(
            "INSERT OR IGNORE INTO issue_acknowledgements(source,id,kind,mark_count,at,run_id,last_observed,acknowledged_at)
             SELECT source,?3,kind,mark_count,at,run_id,last_observed,acknowledged_at
             FROM issue_acknowledgements WHERE source=?1 AND id=?2",
            params![source, host, &row.id],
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
    }
    Ok(row.id.clone())
}
impl Store {
    pub fn inventory(&mut self, report: &crate::inventory::Inventory) -> Result<()> {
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
        let mut emit = |id: &str, run: &str, change: Change| -> Result<()> {
            seq += 1;
            record(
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
            )?;
            Ok(())
        };
        let mut seen = BTreeSet::new();
        let mut resolved = Vec::new();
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
                    item.id = discovery_id(&tx, &report.source, row)?;
                }
                if item.id == row.id || !keys.contains_key(&item.id) {
                    keys.insert(item.id.clone(), item);
                }
            }
            resolved.extend(keys.into_values());
        }
        if report.rows.is_some() {
            let rows = &resolved;
            for row in rows {
                ensure!(
                    seen.insert(row.id.as_str()),
                    "duplicate session in source inventory"
                );
                let existing = load(&tx, &report.source, &row.id)?;
                let automatic = report.observer == "local-discovery";
                let same_epoch = previous == Some(report.epoch);
                let connected = existing.observers.get(&report.observer) == Some(&true);
                let last = existing
                    .observed
                    .get(&report.observer)
                    .copied()
                    .unwrap_or(0);
                let unchanged = automatic
                    && same_epoch
                    && connected
                    && row
                        .state
                        .is_none_or(|state| existing.agent_state == Some(state));
                if !unchanged {
                    emit(
                        &row.id,
                        "",
                        row.state
                            .map_or(Change::Heartbeat, |state| Change::AgentState { state }),
                    )?;
                }
                if automatic || row.label.is_some() || row.details.is_some() {
                    let mut updated = if unchanged {
                        existing.clone()
                    } else {
                        load(&tx, &report.source, &row.id)?
                    };
                    if unchanged {
                        updated
                            .observed
                            .insert(report.observer.clone(), now.timestamp_millis());
                        updated.last = updated.last.max(now.timestamp_millis());
                    }
                    if let Some(label) = &row.label {
                        updated.discovered_name =
                            Some(label.chars().filter(|c| !c.is_control()).take(96).collect());
                    }
                    if let Some(details) = &row.details {
                        let mut d = details.clone();
                        d.parent_session_id = d
                            .parent_session_id
                            .filter(|parent| parent != &row.id && discovery::valid_id(parent))
                            .or_else(|| existing.parent_id().map(str::to_owned));
                        let interval = now.timestamp_millis() - last;
                        if connected
                            && same_epoch
                            && (1_000..=30_000).contains(&interval)
                            && let Some(before) = existing.local.as_ref().and_then(|l| l.output)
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
                        }
                        updated.local = Some(d);
                    } else if automatic {
                        updated.local =
                            existing
                                .parent_id()
                                .map(|parent| crate::telemetry::LocalDetails {
                                    parent_session_id: Some(parent.to_owned()),
                                    ..Default::default()
                                });
                    }
                    save(&tx, &updated)?;
                }
                if let Some(active) = &row.active_runs {
                    for run in active {
                        if existing
                            .runs
                            .get(run)
                            .is_none_or(|r| r.phase != Phase::Active)
                        {
                            emit(&row.id, run, Change::Active)?;
                        }
                    }
                    for (run, r) in existing.runs {
                        if r.phase == Phase::Active && !active.contains(&run) {
                            emit(&row.id, &run, Change::Inactive)?;
                        }
                    }
                }
            }
        }
        if report.complete || report.rows.is_none() {
            let mut q = tx.prepare("SELECT body FROM sessions WHERE source=?")?;
            let rows = q.query_map([&report.source], |r| r.get::<_, String>(0))?;
            let mut missing = vec![];
            for body in rows {
                let s: Session = serde_json::from_str(&body?)?;
                if !seen.contains(s.id.as_str()) && s.observers.get(&report.observer) == Some(&true)
                {
                    missing.push(s.id);
                }
            }
            drop(q);
            for id in missing {
                emit(&id, "", Change::Lost)?;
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
        Ok(())
    }
    pub fn expire_inventories(&mut self, now: i64) -> Result<()> {
        let mut q=self.0.prepare("SELECT w.service,w.source,w.observer,w.epoch FROM inventory_watches w JOIN services s ON s.name=w.service WHERE json_extract(s.body,'$.connected')=1 AND json_extract(s.body,'$.at')<?")?;
        let expired = q
            .query_map([now - 45000], |r| {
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
        let mut q=self.0.prepare("SELECT body FROM sessions WHERE json_extract(body,'$.observers.local-discovery')=1 AND json_extract(body,'$.observed.local-discovery')<?")?;
        let stale = q
            .query_map([now - 45000], |r| r.get::<_, String>(0))?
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
    pub fn session_changes(
        &mut self,
        instance: &str,
        after: Option<&Cursor>,
        snapshot: &mut Snapshot,
    ) -> Result<()> {
        let tx = self.0.transaction()?;
        let revision: i64 = tx.query_row(
            "SELECT coalesce(max(revision),0) FROM session_revisions",
            [],
            |r| r.get(0),
        )?;
        let after =
            after.filter(|c| c.instance == instance && (0..=revision).contains(&c.revision));
        let mut removed = Vec::new();
        {
            let mut q = tx.prepare(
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
}
