//! Only the daemon writes history. Its exclusive collector lock serializes scans.
//! Each batch is a provider session (or a cross-file response namespace).
//! The fingerprint describes the latest *input*, the body is its historical union.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{BufRead, BufReader, Read},
};

type Rows = Vec<(String, Record)>;
type Batch = (String, String, Rows);

pub(super) struct History {
    db: Connection,
    profile: String,
}

#[derive(Clone, Default)]
pub(super) struct Snapshot {
    pub rows: Arc<[Record]>,
    spans: Arc<BTreeMap<String, std::ops::Range<usize>>>,
}

impl Snapshot {
    fn replace(&self, mut changes: BTreeMap<String, Vec<Record>>) -> Self {
        let capacity = changes.iter().fold(self.rows.len(), |n, (id, batch)| {
            n - self.spans.get(id).map_or(0, |span| span.len()) + batch.len()
        });
        let mut rows = Vec::with_capacity(capacity);
        let mut spans = BTreeMap::new();
        for (id, span) in self.spans.iter() {
            let start = rows.len();
            if let Some(mut changed) = changes.remove(id) {
                rows.append(&mut changed);
            } else {
                rows.extend_from_slice(&self.rows[span.clone()]);
            }
            spans.insert(id.clone(), start..rows.len());
        }
        for (id, mut batch) in changes {
            let start = rows.len();
            rows.append(&mut batch);
            spans.insert(id, start..rows.len());
        }
        Self {
            rows: rows.into(),
            spans: Arc::new(spans),
        }
    }
}

impl From<Vec<Record>> for Snapshot {
    fn from(rows: Vec<Record>) -> Self {
        Self {
            rows: rows.into(),
            ..Default::default()
        }
    }
}

pub(super) struct Scan {
    pub revision: i64,
    pub records: Option<Snapshot>,
}

fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn decode(reader: &mut dyn Read) -> Result<(Vec<Batch>, usize)> {
    let mut lines = BufReader::new(reader).split(b'\n');
    let header = lines.next().context("missing usage header")??;
    if header == b"AITM usage events 1 / Tokscale 4.23.1" {
        // Legacy helpers have no stable provider IDs. Upgrade a matching
        // observation to its provider key on the first v2 scan.
        let mut groups = HashMap::<String, Rows>::new();
        for line in lines {
            let row: Record = serde_json::from_slice(&line?)?;
            let group = if row.aggregate {
                "warp".to_string()
            } else {
                let session = if row.client.starts_with("antigravity") {
                    ""
                } else {
                    row.session.as_deref().unwrap_or("")
                };
                format!(
                    "{:x}",
                    Sha256::digest(serde_json::to_vec(&(&row.client, session))?)
                )
            };
            groups.entry(group).or_default().push((String::new(), row));
        }
        return Ok((
            groups
                .into_iter()
                .map(|(id, rows)| {
                    let digest =
                        format!("{:x}", Sha256::digest(serde_json::to_vec(&rows).unwrap()));
                    (id, digest, rows)
                })
                .collect(),
            0,
        ));
    }
    ensure!(
        header == b"AITM usage events 2 / Tokscale 4.23.1",
        "incompatible usage helper"
    );
    let mut batches = Vec::new();
    let mut seen = HashSet::new();
    let mut unchanged = None;
    let mut warp = Vec::new();
    for line in lines {
        let line = line?;
        if let Some(count) = line.strip_prefix(b"unchanged ") {
            ensure!(unchanged.is_none(), "duplicate usage trailer");
            unchanged = Some(std::str::from_utf8(count)?.parse()?);
        } else if unchanged.is_some() {
            let row: Record = serde_json::from_slice(&line)?;
            ensure!(row.aggregate && row.client == "warp", "invalid balance");
            warp.push((
                row.project
                    .as_ref()
                    .map(|p| p.0.clone())
                    .unwrap_or_default(),
                row,
            ));
        } else {
            let (id, digest, rows): Batch = serde_json::from_slice(&line)?;
            ensure!(
                valid_hash(&id)
                    && valid_hash(&digest)
                    && seen.insert(id.clone())
                    && !rows.is_empty()
                    && rows.iter().all(|(key, _)| valid_hash(key)),
                "invalid usage batch"
            );
            batches.push((id, digest, rows));
        }
    }
    if !warp.is_empty() {
        batches.push((
            "warp".into(),
            format!("{:x}", Sha256::digest(serde_json::to_vec(&warp)?)),
            warp,
        ));
    }
    Ok((batches, unchanged.context("incomplete usage scan")?))
}

// Repeated equal observations are a multiset, not a set. Match each occurrence
// once, preserving missing observations through truncation and partial scans.
fn merge(mut old: Rows, new: Rows) -> Rows {
    let legacy = old.iter().chain(&new).any(|(id, _)| id.is_empty());
    let slot_key = |id: &str, r: &Record| {
        if legacy {
            format!("{:?}/{:?}/{:?}/{}", r.session, r.at, r.project, r.model)
        } else {
            id.to_owned()
        }
    };
    let mut slots = HashMap::<String, Vec<usize>>::new();
    for (i, (key, r)) in old.iter().enumerate().rev() {
        slots.entry(slot_key(key, r)).or_default().push(i);
    }
    // A Codex turn may contain several token_count events with the same
    // timestamp. Match the counters first so a surviving suffix cannot
    // overwrite the first event of a partially available turn.
    let counters = |r: &Record| {
        (
            r.input,
            r.output,
            r.cache_read,
            r.cache_write,
            r.reasoning,
            r.messages,
        )
    };
    let mut exact = HashMap::<_, Vec<usize>>::new();
    for (key, indices) in &slots {
        if indices.len() > 1 {
            for &i in indices {
                exact
                    .entry((key.clone(), counters(&old[i].1)))
                    .or_default()
                    .push(i);
            }
        }
    }
    let mut used = vec![false; old.len()];
    let mut pending = Vec::new();
    let mut update = |i: usize, key: String, mut row: Record| {
        let (old_key, previous) = &mut old[i];
        if !key.is_empty() {
            *old_key = key;
        }
        if row.cost.is_none()
            && previous.cost.is_some()
            && previous.model == row.model
            && counters(previous) == counters(&row)
        {
            row.cost = previous.cost;
            row.price = "stale".into();
        }
        *previous = row;
    };
    for (key, row) in new {
        let slot = slot_key(&key, &row);
        if !exact.is_empty()
            && let Some(i) = exact
                .get_mut(&(slot.clone(), counters(&row)))
                .and_then(Vec::pop)
        {
            used[i] = true;
            update(i, key, row);
        } else {
            pending.push((slot, key, row));
        }
    }
    let mut added = Vec::new();
    for (slot, key, row) in pending {
        if let Some(i) = slots
            .get_mut(&slot)
            .and_then(|ids| std::iter::from_fn(|| ids.pop()).find(|&i| !used[i]))
        {
            update(i, key, row);
        } else {
            added.push((key, row));
        }
    }
    old.extend(added);
    old
}

impl History {
    pub fn open() -> Result<Self> {
        let root = std::env::var_os("AITM_TOKSCALE_HOME").unwrap_or_default();
        let profile = format!("{:x}", Sha256::digest(root.as_encoded_bytes()));
        let db = Connection::open_with_flags(
            crate::ipc::dir()?.join("events.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE,
        )?;
        Self::init(db, profile)
    }

    fn init(db: Connection, profile: String) -> Result<Self> {
        db.busy_timeout(Duration::from_secs(5))?;
        #[cfg(test)]
        db.execute_batch("CREATE TABLE IF NOT EXISTS observation_settings(source TEXT PRIMARY KEY,enabled INTEGER)")?;
        db.execute_batch(
            "PRAGMA synchronous=FULL;
            CREATE TABLE IF NOT EXISTS usage_history(
                profile TEXT NOT NULL, batch TEXT NOT NULL, fingerprint TEXT NOT NULL,
                body BLOB NOT NULL, PRIMARY KEY(profile,batch));
            CREATE TABLE IF NOT EXISTS usage_generation(
                profile TEXT PRIMARY KEY, revision INTEGER NOT NULL, cleared INTEGER NOT NULL DEFAULT 0);",
        )?;
        Ok(Self { db, profile })
    }

    pub fn revision(&self) -> Result<Option<i64>> {
        Ok(self
            .db
            .query_row(
                "SELECT revision FROM usage_generation WHERE profile=?",
                [&self.profile],
                |r| r.get(0),
            )
            .optional()?)
    }

    pub fn cleared(&self) -> Result<bool> {
        Ok(self
            .db
            .query_row(
                "SELECT cleared FROM usage_generation WHERE profile=?",
                [&self.profile],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default())
    }

    pub fn clear(&mut self) -> Result<i64> {
        let revision = chrono::Utc::now()
            .timestamp_millis()
            .max(self.revision()?.unwrap_or_default() + 1);
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM usage_history WHERE profile=?", [&self.profile])?;
        tx.execute(
            "INSERT OR REPLACE INTO usage_generation VALUES(?,?,1)",
            params![self.profile, revision],
        )?;
        tx.commit()?;
        Ok(revision)
    }

    pub fn records(&self) -> Result<Snapshot> {
        let mut q = self
            .db
            .prepare("SELECT body,batch FROM usage_history WHERE profile=? ORDER BY batch")?;
        let mut rows = q.query([&self.profile])?;
        let mut out = Vec::new();
        let mut spans = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let batch: Vec<(serde::de::IgnoredAny, Record)> =
                serde_json::from_slice(row.get_ref(0)?.as_blob()?)?;
            let start = out.len();
            out.extend(batch.into_iter().map(|(_, r)| r));
            spans.insert(row.get(1)?, start..out.len());
        }
        Ok(Snapshot {
            rows: out.into(),
            spans: Arc::new(spans),
        })
    }

    fn paused(db: &Connection) -> Result<HashSet<String>> {
        let mut q = db.prepare("SELECT source FROM observation_settings WHERE enabled=0")?;
        let sources = q
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<HashSet<_>>>()?;
        Ok(crate::monitor_clients::sources()
            .filter(|(id, name)| {
                sources.contains(*name)
                    || crate::session_clusters::canonical_session_source(id)
                        .is_some_and(|s| sources.contains(s))
            })
            .map(|(id, _)| id.to_owned())
            .collect())
    }

    pub fn scan(
        &mut self,
        path: &std::path::Path,
        sidecar: &SidecarCallback,
        base: Option<(i64, Snapshot)>,
    ) -> Result<Scan> {
        let previous = self.revision()?;
        ensure!(
            previous == base.as_ref().map(|(rev, _)| *rev),
            "usage generation unavailable"
        );
        let mut manifest = tempfile::NamedTempFile::new()?;
        let paused = Self::paused(&self.db)?;
        let known = self
            .db
            .prepare("SELECT batch,fingerprint FROM usage_history WHERE profile=?")?
            .query_map([&self.profile], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        serde_json::to_writer(
            &mut manifest,
            &serde_json::json!({"known":known,"paused":paused}),
        )?;
        let sidecar_file = tempfile::NamedTempFile::new()?;
        let mut command = helper(path);
        command
            .env("AITM_USAGE_MANIFEST", manifest.path())
            .env("AITM_WORKSPACE_SIDECAR", sidecar_file.path());
        let (batches, unchanged) =
            super::super::run_projected(command, Instant::now() + super::super::TIMEOUT, decode)?;
        ensure!(unchanged <= known.len(), "invalid usage checkpoint");
        ensure!(
            known.is_empty() || unchanged > 0 || !batches.is_empty(),
            "empty usage refresh"
        );
        ensure!(
            paused == Self::paused(&self.db)?,
            "observation settings changed during scan"
        );
        sidecar(sidecar_file.path());
        self.commit_from(batches, &paused, base)
    }

    #[cfg(test)]
    fn commit(&mut self, batches: Vec<Batch>, paused: &HashSet<String>) -> Result<Scan> {
        let base = self
            .revision()?
            .map(|r| Ok::<_, anyhow::Error>((r, self.records()?)))
            .transpose()?;
        self.commit_from(batches, paused, base)
    }

    fn commit_from(
        &mut self,
        batches: Vec<Batch>,
        paused: &HashSet<String>,
        base: Option<(i64, Snapshot)>,
    ) -> Result<Scan> {
        let previous = base.as_ref().map(|(r, _)| *r);
        let revision = chrono::Utc::now()
            .timestamp_millis()
            .max(previous.unwrap_or_default() + 1);
        let tx = self
            .db
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let stored = tx
            .query_row(
                "SELECT revision FROM usage_generation WHERE profile=?",
                [&self.profile],
                |r| r.get::<_, i64>(0),
            )
            .optional()?;
        ensure!(previous == stored, "stale usage scan");
        ensure!(
            &Self::paused(&tx)? == paused,
            "observation settings changed during scan"
        );
        let mut changes = BTreeMap::new();
        for (id, fingerprint, rows) in batches {
            ensure!(
                rows.iter().all(|(_, r)| !paused.contains(&r.client)),
                "paused usage source"
            );
            let old = tx
                .query_row(
                    "SELECT fingerprint,body FROM usage_history WHERE profile=? AND batch=?",
                    params![self.profile, id],
                    |r| Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?)),
                )
                .optional()?;
            let rows = if let Some((digest, bytes)) = old {
                if digest == fingerprint {
                    continue;
                }
                // Warp is one current balance, never add snapshots across billing periods.
                if id == "warp" {
                    rows
                } else {
                    merge(serde_json::from_slice(&bytes)?, rows)
                }
            } else {
                rows
            };
            let body = serde_json::to_vec(&rows)?;
            tx.execute(
                "INSERT OR REPLACE INTO usage_history VALUES(?,?,?,?)",
                params![self.profile, id, fingerprint, body],
            )?;
            changes.insert(id, rows.into_iter().map(|(_, r)| r).collect());
        }
        tx.execute(
            "INSERT OR REPLACE INTO usage_generation VALUES(?,?,0)",
            params![self.profile, revision],
        )?;
        tx.commit()?;
        // Reuse validated, in-memory observations. Only changed batches
        // require SQLite reads and JSON decoding, even after a large import.
        let records = if changes.is_empty() && previous.is_some() {
            None
        } else {
            Some(
                base.map(|(_, rows)| rows)
                    .unwrap_or_default()
                    .replace(changes),
            )
        };
        Ok(Scan { revision, records })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(fingerprint: &str, events: &[(&str, i64)]) -> Batch {
        (
            "session".into(),
            fingerprint.into(),
            events
                .iter()
                .map(|(id, input)| {
                    (
                        (*id).to_owned(),
                        Record {
                            client: "codex".into(),
                            input: *input,
                            messages: 1,
                            ..Default::default()
                        },
                    )
                })
                .collect(),
        )
    }

    #[test]
    fn interrupted_write_rolls_back_checkpoint_and_retries_once() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("events.sqlite3");
        let open = || History::init(Connection::open(&path)?, "profile".into());
        let mut history = open()?;
        let paused = HashSet::new();
        let first = history.commit(vec![batch("one", &[("a", 10)])], &paused)?;
        history.db.execute_batch(
            "CREATE TRIGGER interrupt_usage BEFORE INSERT ON usage_generation
            BEGIN SELECT RAISE(ABORT,'interrupted commit'); END;",
        )?;
        let update = || vec![batch("two", &[("a", 10), ("b", 20)])];
        assert!(history.commit(update(), &paused).is_err());
        drop(history);
        let mut restored = open()?;
        assert_eq!(restored.revision()?, Some(first.revision));
        assert_eq!(restored.records()?.rows.len(), 1);
        assert_eq!(
            restored
                .db
                .query_row("SELECT fingerprint FROM usage_history", [], |r| r
                    .get::<_, String>(0))?,
            "one"
        );
        restored.db.execute_batch("DROP TRIGGER interrupt_usage")?;
        let stale = Some((first.revision, restored.records()?));
        restored.commit(update(), &paused)?;
        assert!(
            restored
                .commit_from(vec![batch("late", &[("a", 1)])], &paused, stale)
                .is_err()
        );
        assert!(restored.commit(update(), &paused)?.records.is_none());
        assert_eq!(
            restored
                .records()?
                .rows
                .iter()
                .map(|r| r.input)
                .sum::<i64>(),
            30
        );
        Ok(())
    }

    #[test]
    fn history_is_profile_scoped_and_keeps_repeated_observations_after_rotation() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("events.sqlite3");
        let open = |name: &str| History::init(Connection::open(&path)?, name.into());
        let mut a = open("a")?;
        let mut b = open("b")?;
        let paused = HashSet::new();
        let original = || batch("full", &[("id", 2), ("id", 2), ("another", 7)]);
        a.commit(vec![original()], &paused)?;
        assert!(b.records()?.rows.is_empty());
        b.commit(vec![batch("b", &[("id", 100)])], &paused)?;
        a.commit(vec![batch("truncated", &[("id", 2)])], &paused)?;
        a.commit(vec![batch("replacement", &[("new", 5)])], &paused)?;
        a.commit(vec![original()], &paused)?;
        let restored = open("a")?.records()?.rows;
        assert_eq!(restored.len(), 4);
        assert_eq!(restored.iter().map(|r| r.input).sum::<i64>(), 16);
        a.clear()?;
        assert!(open("a")?.cleared()? && open("a")?.records()?.rows.is_empty());
        assert_eq!(open("b")?.records()?.rows[0].input, 100);
        Ok(())
    }

    #[test]
    fn same_turn_suffix_does_not_overwrite_a_missing_observation() {
        let old = batch("full", &[("turn", 2), ("turn", 7)]).2;
        let suffix = batch("tail", &[("turn", 7)]).2;
        let merged = merge(old, suffix);
        assert_eq!(
            merged.iter().map(|(_, r)| r.input).collect::<Vec<_>>(),
            [2, 7]
        );
    }

    #[test]
    fn v1_missing_optional_fields_upgrade_and_incomplete_delta_is_rejected() -> Result<()> {
        let mut json = serde_json::to_value(Record {
            client: "codex".into(),
            input: 25,
            ..Default::default()
        })?;
        let fields = json.as_object_mut().unwrap();
        fields.remove("unknown_requests");
        fields.insert("prompt".into(), "NEVER_STORE".into());
        let bytes = format!("AITM usage events 1 / Tokscale 4.23.1\n{json}\n");
        let (mut batches, _) = decode(&mut bytes.as_bytes())?;
        let (_, _, rows) = batches.pop().unwrap();
        assert!(!serde_json::to_string(&rows)?.contains("NEVER_STORE"));
        let updated = merge(rows, batch("new", &[("provider-key", 42)]).2);
        assert_eq!(updated.len(), 1);
        assert_eq!(updated[0].1.input, 42);
        assert_eq!(updated[0].0, "provider-key");
        assert!(decode(&mut b"AITM usage events 2 / Tokscale 4.23.1\n".as_slice()).is_err());
        assert!(
            decode(&mut b"AITM usage events 2 / Tokscale 4.23.1\n[bad\nunchanged 0\n".as_slice())
                .is_err()
        );
        Ok(())
    }
}
