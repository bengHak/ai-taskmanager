//! Only the daemon writes history. Its exclusive collector lock serializes scans.
//! Each batch is a provider session (or a cross-file response namespace).
//! The fingerprint describes the latest *input*, the body is its historical union.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io::{BufRead, BufReader, BufWriter, Read, Seek, Write},
};

type Spans = BTreeMap<String, std::ops::Range<usize>>;
type Rows = Vec<(String, Record)>;
type Batch = (String, String, Rows);

pub(super) struct History {
    db: Connection,
    profile: String,
}

#[derive(Clone, Default)]
pub(super) struct Snapshot {
    pub rows: Arc<[Record]>,
    spans: Arc<Spans>,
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

impl Record {
    fn string_bytes(&self) -> usize {
        self.client.len()
            + self.provider.len()
            + self.model.len()
            + self.price.len()
            + self.session.as_ref().map_or(0, String::len)
            + self
                .project
                .as_ref()
                .map_or(0, |(key, label)| key.len() + label.len())
    }
}

fn valid_hash(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

// Keep small deltas in memory. Large imports spill to a private, automatically
// removed file, never holding a database write lock while the helper runs.
// Write only validated fields, not arbitrary helper bytes.
struct Staged {
    out: BufWriter<tempfile::SpooledTempFile>,
    count: usize,
}

impl Staged {
    fn new(memory: usize) -> Self {
        Self {
            out: BufWriter::new(tempfile::spooled_tempfile(memory)),
            count: 0,
        }
    }

    fn push(&mut self, batch: Batch) -> Result<()> {
        serde_json::to_writer(&mut self.out, &batch).context(Failure::Storage)?;
        self.out.write_all(b"\n").context(Failure::Storage)?;
        self.count += 1;
        Ok(())
    }

    fn replay(mut self) -> Result<impl Iterator<Item = Result<Batch>>> {
        self.out.rewind().context(Failure::Storage)?;
        let mut input = BufReader::new(
            self.out
                .into_inner()
                .map_err(|e| e.into_error())
                .context(Failure::Storage)?,
        );
        let mut line = Vec::new();
        Ok((0..self.count).map(move |_| {
            line.clear();
            input
                .read_until(b'\n', &mut line)
                .context(Failure::Storage)?;
            ensure!(line.pop() == Some(b'\n'), Failure::Storage);
            serde_json::from_slice(&line).context(Failure::Storage)
        }))
    }
}

// The v3 helper emits one bounded observation per line. The producer can fail
// after any line (including the unchanged count), so require its final marker,
// EOF and a successful exit before the history transaction can start.
fn decode_stream(mut input: impl BufRead, memory: usize) -> Result<(Staged, usize)> {
    const FRAME: u64 = 16 * 1024;
    const MAX_ROWS: usize = 1_500_000;
    const MAX_STRINGS: usize = 384 * 1024 * 1024;
    let mut line = Vec::new();
    // Bounds apply per provider batch, not to cumulative account history.
    let mut strings_left = MAX_STRINGS;
    let mut batches = Staged::new(memory);
    let mut seen = HashSet::new();
    let mut unchanged = None;
    let mut warp = Vec::new();
    let mut remaining = 0;
    let mut active: Option<Batch> = None;
    loop {
        line.clear();
        (&mut input).take(FRAME + 1).read_until(b'\n', &mut line)?;
        ensure!(line.len() as u64 <= FRAME, Failure::Limit);
        ensure!(line.pop() == Some(b'\n'), "truncated usage frame");
        if let Some((_, _, rows)) = &mut active {
            let (key, row): (String, Record) = serde_json::from_slice(&line)?;
            ensure!(
                valid_hash(&key) && !row.aggregate,
                "invalid usage observation"
            );
            strings_left = strings_left
                .checked_sub(key.len() + row.string_bytes())
                .context(Failure::Limit)?;
            rows.push((key, row));
            remaining -= 1;
            if remaining == 0 {
                batches.push(active.take().unwrap())?;
                strings_left = MAX_STRINGS;
            }
        } else if line == b"complete" {
            ensure!(input.fill_buf()?.is_empty(), "trailing usage data");
            break;
        } else if unchanged.is_some() {
            let row: Record = serde_json::from_slice(&line)?;
            ensure!(row.aggregate && row.client == "warp", "invalid balance");
            strings_left = strings_left
                .checked_sub(row.string_bytes() * 2)
                .context(Failure::Limit)?;
            ensure!(warp.len() < MAX_ROWS, Failure::Limit);
            warp.push((
                row.project
                    .as_ref()
                    .map(|p| p.0.clone())
                    .unwrap_or_default(),
                row,
            ));
        } else if let Some(count) = line.strip_prefix(b"unchanged ") {
            unchanged = Some(std::str::from_utf8(count)?.parse()?);
            continue;
        } else {
            let mut fields = std::str::from_utf8(&line)?.split(' ');
            ensure!(fields.next() == Some("batch"), "expected usage batch");
            let id = fields.next().context("missing batch key")?;
            let digest = fields.next().context("missing fingerprint")?;
            remaining = fields.next().context("missing count")?.parse::<usize>()?;
            ensure!(
                valid_hash(id)
                    && valid_hash(digest)
                    && seen.insert(id.to_owned())
                    && remaining > 0
                    && fields.next().is_none(),
                "invalid usage batch"
            );
            ensure!(remaining <= MAX_ROWS, Failure::Limit);
            active = Some((id.to_owned(), digest.to_owned(), Vec::new()));
            continue;
        }
    }
    if !warp.is_empty() {
        batches.push((
            "warp".into(),
            format!("{:x}", Sha256::digest(serde_json::to_vec(&warp)?)),
            warp,
        ))?;
    }
    Ok((batches, unchanged.context("incomplete usage scan")?))
}

fn decode(reader: &mut dyn Read) -> Result<(Staged, usize)> {
    const MEMORY: usize = 8 * 1024 * 1024;
    let mut input = BufReader::new(reader);
    let mut header = Vec::new();
    (&mut input).take(128).read_until(b'\n', &mut header)?;
    ensure!(header.pop() == Some(b'\n'), "missing usage header");
    if header == b"AITM usage events 3 / Tokscale 4.23.1" {
        return decode_stream(input, MEMORY);
    }
    let (batches, unchanged) = decode_legacy(header, input)?;
    let mut stage = Staged::new(MEMORY);
    for batch in batches {
        stage.push(batch)?;
    }
    Ok((stage, unchanged))
}

fn decode_legacy(header: Vec<u8>, input: impl BufRead) -> Result<(Vec<Batch>, usize)> {
    // Older helpers send whole batches. Preserve their original byte bound
    // and reject an incomplete suffix instead of treating the cap as EOF.
    let mut legacy = input.take(super::super::OUTPUT_LIMIT + 1);
    let lines = (&mut legacy).split(b'\n');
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
        ensure!(legacy.limit() != 0, Failure::Limit);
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
    ensure!(legacy.limit() != 0, Failure::Limit);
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
    pub fn profile() -> String {
        let root = std::env::var_os("AITM_TOKSCALE_HOME").unwrap_or_default();
        format!("{:x}", Sha256::digest(root.as_encoded_bytes()))
    }

    pub fn open() -> Result<Self> {
        let profile = Self::profile();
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
            CREATE TABLE IF NOT EXISTS usage_week_v1(
                profile TEXT PRIMARY KEY, revision INTEGER NOT NULL, zone TEXT NOT NULL,
                day TEXT NOT NULL, body BLOB NOT NULL);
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
        tx.execute("DELETE FROM usage_week_v1 WHERE profile=?", [&self.profile])?;
        tx.execute(
            "INSERT OR REPLACE INTO usage_generation VALUES(?,?,1)",
            params![self.profile, revision],
        )?;
        tx.commit()?;
        Ok(revision)
    }

    // The default report is a disposable projection. Never let its absence,
    // a new local day or a failed cache write invalidate committed history.
    fn save_week(
        &self,
        revision: i64,
        zone: chrono_tz::Tz,
        day: chrono::NaiveDate,
        snapshot: &Snapshot,
    ) -> Result<()> {
        let index = dashboard::Index::shared(snapshot.rows.clone(), zone, Arc::default());
        let report = index.report(&dashboard::Query::default(), day);
        let body = serde_json::to_vec(&report)?;
        if body.len() <= 1024 * 1024 {
            self.db.execute(
                "INSERT OR REPLACE INTO usage_week_v1 SELECT profile, revision, ?3, ?4, ?5
                 FROM usage_generation WHERE profile=?1 AND revision=?2 AND cleared=0",
                params![self.profile, revision, zone.name(), day.to_string(), body],
            )?;
        }
        Ok(())
    }

    pub fn week(
        &self,
        revision: i64,
        zone: chrono_tz::Tz,
        day: chrono::NaiveDate,
    ) -> Result<dashboard::Report> {
        let bytes: Vec<u8> = self.db.query_row(
            "SELECT w.body FROM usage_week_v1 w JOIN usage_generation g USING(profile, revision)
             WHERE w.profile=? AND w.revision=? AND g.cleared=0 AND w.zone=? AND w.day=? AND length(w.body)<=1048576",
            params![self.profile, revision, zone.name(), day.to_string()], |r| r.get(0))?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub fn reader(profile: &str) -> Result<Self> {
        let db = Connection::open_with_flags(
            crate::ipc::dir()?.join("events.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        Ok(Self {
            db,
            profile: profile.to_owned(),
        })
    }

    pub fn read_generation(&self, revision: i64, total: usize) -> Result<Vec<Record>> {
        let tx = self.db.unchecked_transaction()?;
        ensure!(
            self.revision()? == Some(revision) && !self.cleared()?,
            "stale generation"
        );
        let (rows, _) = self.read_rows()?;
        tx.commit()?;
        ensure!(
            (total == 0 || rows.len() == total) && self.revision()? == Some(revision),
            "generation changed"
        );
        Ok(rows)
    }

    pub fn records(&self) -> Result<Snapshot> {
        let (rows, spans) = self.read_rows()?;
        Ok(Snapshot {
            rows: rows.into(),
            spans: Arc::new(spans),
        })
    }

    fn read_rows(&self) -> Result<(Vec<Record>, Spans)> {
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
        Ok((out, spans))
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
            &serde_json::json!({"known":known,"paused":paused,"stream":true}),
        )?;
        let sidecar_file = tempfile::NamedTempFile::new()?;
        let mut command = helper(path);
        command
            .env("AITM_USAGE_MANIFEST", manifest.path())
            .env("AITM_WORKSPACE_SIDECAR", sidecar_file.path());
        let (batches, unchanged) = super::super::run_projected(
            command,
            Instant::now() + super::super::TIMEOUT,
            |reader| {
                decode(reader).map_err(|e| {
                    if e.is::<Failure>() {
                        e
                    } else {
                        e.context(Failure::Invalid)
                    }
                })
            },
        )?;
        ensure!(unchanged <= known.len(), "invalid usage checkpoint");
        ensure!(
            known.is_empty() || unchanged > 0 || batches.count != 0,
            Failure::Empty
        );
        ensure!(
            paused == Self::paused(&self.db)?,
            "observation settings changed during scan"
        );
        let previous = base.as_ref().map(|(_, snapshot)| snapshot.clone());
        let scan = self.commit_from(batches.replay()?, &paused, base)?;
        sidecar(sidecar_file.path());
        if let Some(zone) = dashboard::system_zone()
            && let Some(snapshot) = scan.records.as_ref().or(previous.as_ref())
            && !snapshot.rows.is_empty()
        {
            let day = chrono::Utc::now().with_timezone(&zone).date_naive();
            if self.week(scan.revision, zone, day).is_err() {
                let _ = self.save_week(scan.revision, zone, day, snapshot);
            }
        }
        Ok(scan)
    }

    #[cfg(test)]
    fn commit(&mut self, batches: Vec<Batch>, paused: &HashSet<String>) -> Result<Scan> {
        let base = self
            .revision()?
            .map(|r| Ok::<_, anyhow::Error>((r, self.records()?)))
            .transpose()?;
        self.commit_from(batches.into_iter().map(Ok), paused, base)
    }

    fn commit_from(
        &mut self,
        batches: impl IntoIterator<Item = Result<Batch>>,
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
        for batch in batches {
            let (id, fingerprint, rows) = batch?;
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
        if changes.is_empty() {
            tx.execute(
                "UPDATE usage_week_v1 SET revision=? WHERE profile=? AND revision=?",
                params![revision, self.profile, previous],
            )?;
        } else {
            tx.execute("DELETE FROM usage_week_v1 WHERE profile=?", [&self.profile])?;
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
                .commit_from([Ok(batch("late", &[("a", 1)]))], &paused, stale)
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
        let (batches, _) = decode(&mut bytes.as_bytes())?;
        let (_, _, rows) = batches.replay()?.next().unwrap()?;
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
    fn stream(count: usize) -> String {
        let id = "1".repeat(64);
        let row = serde_json::to_string(&(
            id.clone(),
            Record {
                client: "codex".into(),
                messages: 1,
                input: 100,
                ..Default::default()
            },
        ))
        .unwrap();
        format!(
            "AITM usage events 3 / Tokscale 4.23.1\nbatch {id} {id} {count}\n{}unchanged 0\ncomplete\n",
            format!("{row}\n").repeat(count)
        )
    }

    #[test]
    fn framed_scan_rejects_truncation_corruption_and_excessive_records() {
        let good = stream(2);
        let (batches, unchanged) = decode(&mut good.as_bytes()).unwrap();
        assert_eq!((batches.count, unchanged), (1, 0));
        assert_eq!(
            batches.replay().unwrap().next().unwrap().unwrap().2.len(),
            2
        );
        for corrupt in [
            good.replace("unchanged 0\n", ""),
            good.replace("complete\n", ""),
            good.replace("complete\n", "complete"),
            good.replace(" 2\n", " 3\n"),
            good.replace(" 2\n", " 1\n"),
            good.replace("100,", "{,"),
            format!("{good}trailing\n"),
        ] {
            assert!(decode(&mut corrupt.as_bytes()).is_err());
        }
        for huge in [
            good.replace("codex", &"a".repeat(16384)),
            good.replace(" 2\n", " 1500001\n"),
        ] {
            let error = decode(&mut huge.as_bytes()).err().unwrap();
            assert_eq!(Failure::classify(&error), Failure::Limit);
            assert!(error.to_string().len() < 64);
        }
    }

    #[test]
    fn desktop_read_checks_profile_count_generation_and_clear() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("events.sqlite3");
        let mut a = History::init(Connection::open(&path)?, "a".into())?;
        let b = History::init(Connection::open(&path)?, "b".into())?;
        let rev = a
            .commit(vec![batch("a", &[("row", 1)])], &HashSet::new())?
            .revision;
        assert_eq!(a.read_generation(rev, 1)?[0].input, 1);
        assert!(a.read_generation(rev, 2).is_err());
        assert!(b.read_generation(rev, 1).is_err());
        let next = a.clear()?;
        assert!(a.read_generation(rev, 1).is_err());
        assert!(a.read_generation(next, 0).is_err());
        Ok(())
    }

    #[test]
    fn framed_stream_can_exceed_the_legacy_buffer_limit() -> Result<()> {
        // Generate large frames lazily. Unknown fields must not enter the
        // retained record, and the total stream must exceed 128 MiB.
        let small = stream(1);
        let header = small.lines().take(2).collect::<Vec<_>>().join("\n");
        let (version, batch) = header.split_once('\n').unwrap();
        let count = 12_000;
        let prefix = format!("{version}\n{} {count}\n", batch.rsplit_once(' ').unwrap().0);
        let row = small.lines().nth(2).unwrap().replace(
            "{\"client\"",
            &format!("{{\"extra\":\"{}\",\"client\"", "a".repeat(12_000)),
        ) + "\n";
        let length = count * row.len();
        assert!(length > super::super::super::OUTPUT_LIMIT as usize);
        struct Repeated<'a> {
            row: &'a [u8],
            pos: usize,
            length: usize,
        }
        impl Read for Repeated<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                let mut chunk = &self.row[self.pos % self.row.len()..];
                let len = buf.len().min(self.length - self.pos);
                let n = chunk.read(&mut buf[..len])?;
                self.pos += n;
                Ok(n)
            }
        }
        let mut input = prefix
            .as_bytes()
            .chain(Repeated {
                row: row.as_bytes(),
                pos: 0,
                length,
            })
            .chain(b"unchanged 0\ncomplete\n".as_slice());
        let (batches, _) = decode(&mut input)?;
        assert_eq!(batches.replay()?.next().unwrap()?.2.len(), count);
        Ok(())
    }

    #[test]
    fn spilling_across_the_memory_boundary_preserves_batches_and_rolls_back_short_reads()
    -> Result<()> {
        let first = stream(2);
        let group = first
            .split_once('\n')
            .unwrap()
            .1
            .split_once("unchanged")
            .unwrap()
            .0;
        let second = group.replace(&"1".repeat(64), &"2".repeat(64));
        let input = format!("{group}{second}unchanged 0\ncomplete\n");
        let root = tempfile::tempdir()?;
        let mut h = History::init(
            Connection::open(root.path().join("test.db"))?,
            "test".into(),
        )?;
        let paused = HashSet::new();
        let (mut stage, _) = decode_stream(input.as_bytes(), usize::MAX)?;
        stage.out.flush()?;
        let size = stage.out.stream_position()? as usize;
        for memory in [size + 1, size, size - 1, 1] {
            let (mut stage, _) = decode_stream(input.as_bytes(), memory)?;
            stage.out.flush()?;
            assert_eq!(stage.out.get_ref().is_rolled(), memory < size);
            let base = h.revision()?.map(|r| (r, h.records().unwrap()));
            h.commit_from(stage.replay()?, &paused, base)?;
            assert_eq!(h.records()?.rows.len(), 4);
        }
        let rev = h.revision()?;
        let (mut short, _) = decode_stream(input.as_bytes(), 1)?;
        short.count += 1;
        assert!(
            h.commit_from(short.replay()?, &paused, Some((rev.unwrap(), h.records()?)))
                .is_err()
        );
        assert_eq!(h.revision()?, rev);
        assert_eq!(h.records()?.rows.len(), 4);
        Ok(())
    }

    #[test]
    fn disk_full_preserves_previous_generation_and_fingerprint() -> Result<()> {
        let mut h = History::init(Connection::open_in_memory()?, "disk".into())?;
        let paused = HashSet::new();
        let rev = h.commit(vec![batch("old", &[("a", 7)])], &paused)?.revision;
        let pages: i64 = h.db.query_row("PRAGMA page_count", [], |row| row.get(0))?;
        h.db.pragma_update(None, "max_page_count", pages)?;
        let update = || vec![batch("new", &vec![("b", 9); 500])];
        let err = h.commit(update(), &paused).err().unwrap();
        assert_eq!(Failure::classify(&err), Failure::Storage);
        assert_eq!(h.revision()?, Some(rev));
        assert_eq!(h.records()?.rows.len(), 1);
        assert_eq!(
            h.db.query_row("SELECT fingerprint FROM usage_history", [], |row| row
                .get::<_, String>(0))?,
            "old"
        );
        h.db.pragma_update(None, "max_page_count", 10000)?;
        h.commit(update(), &paused)?;
        h.commit(update(), &paused)?;
        assert_eq!(h.records()?.rows.len(), 501);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn helper_must_exit_successfully_even_after_the_final_marker() {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            "printf '%s' \"$1\"; kill -KILL $$",
            "fixture",
            &stream(2),
        ]);
        let result = super::super::super::run_projected(
            command,
            Instant::now() + Duration::from_secs(5),
            decode,
        );
        assert!(result.is_err());
    }
    #[test]
    fn saved_week_is_scoped_to_exact_generation_profile_date_and_zone() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("events.sqlite3");
        let mut a = History::init(Connection::open(&path)?, "a".into())?;
        let b = History::init(Connection::open(&path)?, "b".into())?;
        let zone = chrono_tz::Asia::Seoul;
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 27).unwrap();
        let mut first = batch("first", &[("row", 42)]);
        first.2[0].1.at = Some(
            day.and_hms_opt(0, 0, 0)
                .unwrap()
                .and_utc()
                .timestamp_millis(),
        );
        let scan = a.commit(vec![first], &HashSet::new())?;
        let revision = scan.revision;
        let snapshot = scan.records.unwrap();
        a.save_week(revision, zone, day, &snapshot)?;
        let report = a.week(revision, zone, day)?;
        assert_eq!(report.summary.tokens, Some(42));
        assert_eq!(report.rows[0].values.messages, Some(1));
        assert!(a.week(revision, chrono_tz::UTC, day).is_err());
        assert!(a.week(revision, zone, day.succ_opt().unwrap()).is_err());
        assert!(b.week(revision, zone, day).is_err());
        let checked = a.commit(Vec::new(), &HashSet::new())?.revision;
        assert_eq!(a.week(checked, zone, day)?.summary.tokens, Some(42));
        assert!(a.week(revision, zone, day).is_err());
        let changed = a
            .commit(vec![batch("next", &[("b", 1)])], &HashSet::new())?
            .revision;
        assert!(a.week(changed, zone, day).is_err());
        a.save_week(revision, zone, day, &snapshot)?;
        assert!(a.week(revision, zone, day).is_err());
        a.clear()?;
        a.save_week(changed, zone, day, &snapshot)?;
        assert_eq!(
            a.db.query_row("SELECT count(*) FROM usage_week_v1", [], |r| r
                .get::<_, i64>(0))?,
            0
        );
        Ok(())
    }
}
