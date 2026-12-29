//! Persistent local history and truthful consumption trajectory model for
//! provider-reported subscription quotas (Chart 1-3).
//!
//! Privacy & truthfulness invariants:
//! - Account partition keys (`account_key`) are derived via a per-installation
//!   local random salt stored in `AITM_HOME/quota.salt` (mode `0o600` on Unix)
//!   and are never exported or logged in plaintext.
//! - Every stored point originates from an explicit provider-reported reading
//!   (`provider_rpc` or tagged `codex_rollout`), never from local token totals.
//! - Cold-start windows (0 or 1 snapshot) never fabricate a historical curve.
//! - Stale samples (`stale == true`) are excluded from active burn-rate slopes.
use anyhow::Result;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::SystemTime,
};

pub(super) mod cli;

const SALT_FILE: &str = "quota.salt";
const RETENTION_SECONDS: i64 = 90 * 86_400;
const CYCLE_MATCH_TOLERANCE_SEC: i64 = 120;
const DEDUP_WINDOW_SEC: i64 = 60;
const MAX_ROLLOUT_FILES: usize = 256;
const MAX_ROLLOUT_READ_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaProvenance {
    #[default]
    ProviderRpc,
    CodexRollout,
}

impl QuotaProvenance {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProviderRpc => "provider_rpc",
            Self::CodexRollout => "codex_rollout",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "codex_rollout" => Self::CodexRollout,
            _ => Self::ProviderRpc,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaSnapshot {
    pub provider: String,
    pub account_key: String,
    pub scope: String,
    pub duration_minutes: i64,
    pub resets_at_sec: i64,
    pub observed_at_sec: i64,
    pub used_percent: f64,
    #[serde(default)]
    pub stale: bool,
    #[serde(default)]
    pub provenance: QuotaProvenance,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaHistoryQuery {
    pub provider: String,
    pub account_key: String,
    pub scope: String,
    pub duration_minutes: i64,
    pub resets_at_sec: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaTrajectoryPoint {
    pub observed_at_sec: i64,
    /// Elapsed fraction of window in `[0.0, 1.0]`.
    pub elapsed_fraction: f64,
    pub used_percent: f64,
    pub stale: bool,
    pub provenance: QuotaProvenance,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectionKind {
    Unavailable,
    TooEarly,
    SingleSampleWindowAvg,
    RecentBurnRate,
    FlatNoRecentBurn,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaProjection {
    pub kind: ProjectionKind,
    /// Estimated consumption velocity in percentage points per hour.
    pub slope_pct_per_hour: Option<f64>,
    /// Projected UTC epoch second when consumption reaches 100%, if before or after reset.
    pub projected_exhaustion_sec: Option<i64>,
    /// Projected `used_percent` at `window_end_sec` (clamped at >= latest used_percent).
    pub projected_end_percent: Option<f64>,
    /// Number of non-stale verified points used to compute this projection.
    pub sample_count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaTrajectory {
    pub window_start_sec: i64,
    pub window_end_sec: i64,
    pub duration_minutes: i64,
    pub now_sec: i64,
    pub elapsed_fraction: f64,
    pub points: Vec<QuotaTrajectoryPoint>,
    pub projection: QuotaProjection,
    pub rpc_count: usize,
    pub rollout_count: usize,
}

/// Normalize `resets_at_sec` to the nearest 60-second boundary so ±30s provider
/// rounding jitter never fragments one reset cycle into separate trajectories.
pub const fn cycle_resets_bucket(resets_at_sec: i64) -> i64 {
    ((resets_at_sec.saturating_add(30)) / 60) * 60
}

pub fn normalize_scope(scope: Option<&str>) -> String {
    scope
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("")
        .to_owned()
}

/// Load or atomically create a 32-byte per-installation salt in `dir/quota.salt`.
pub fn load_or_create_salt_in(dir: &Path) -> Result<[u8; 32]> {
    let path = dir.join(SALT_FILE);
    if let Ok(bytes) = fs::read(&path)
        && bytes.len() == 32
    {
        let mut out = [0u8; 32];
        out.copy_from_slice(&bytes);
        return Ok(out);
    }
    fs::create_dir_all(dir)?;
    let mut salt = [0u8; 32];
    salt[..16].copy_from_slice(uuid::Uuid::new_v4().as_bytes());
    salt[16..].copy_from_slice(uuid::Uuid::new_v4().as_bytes());

    let tmp = dir.join(format!(".{SALT_FILE}.{}", uuid::Uuid::new_v4()));
    {
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            std::io::Write::write_all(&mut file, &salt)?;
            file.sync_all()?;
        }
        #[cfg(not(unix))]
        {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?;
            std::io::Write::write_all(&mut file, &salt)?;
            file.sync_all()?;
        }
    }
    match fs::hard_link(&tmp, &path) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp);
            Ok(salt)
        }
        Err(_) => {
            let _ = fs::remove_file(&tmp);
            if let Ok(existing) = fs::read(&path)
                && existing.len() == 32
            {
                let mut out = [0u8; 32];
                out.copy_from_slice(&existing);
                return Ok(out);
            }
            fs::write(&path, salt)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
            }
            Ok(salt)
        }
    }
}

fn cached_salt_for_dir(dir: &Path) -> Option<[u8; 32]> {
    static CACHE: OnceLock<Mutex<BTreeMap<PathBuf, [u8; 32]>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(BTreeMap::new()));
    let mut guard = map.lock().ok()?;
    if let Some(&salt) = guard.get(dir) {
        return Some(salt);
    }
    let salt = load_or_create_salt_in(dir).ok()?;
    guard.insert(dir.to_path_buf(), salt);
    Some(salt)
}

/// Derive a cross-restart stable, non-reversible account partition key using `dir/quota.salt`.
pub fn persistent_account_key_in(
    dir: &Path,
    provider: &str,
    parts: &[Option<&str>],
) -> Option<String> {
    if parts.iter().all(|p| p.is_none_or(str::is_empty)) {
        return None;
    }
    let salt = cached_salt_for_dir(dir)?;
    let mut hash = Sha256::new();
    hash.update(salt);
    hash.update([0]);
    hash.update(provider.as_bytes());
    hash.update([0]);
    for part in parts {
        hash.update(part.unwrap_or_default().as_bytes());
        hash.update([0]);
    }
    Some(format!("{:x}", hash.finalize()))
}

/// Convenience wrapper using AITM's active data directory (`AITM_HOME` / app data dir).
pub fn persistent_account_key(provider: &str, parts: &[Option<&str>]) -> Option<String> {
    let dir = crate::ipc::dir().ok()?;
    persistent_account_key_in(&dir, provider, parts)
}

pub fn init_schema(db: &Connection) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS quota_snapshots(
            provider TEXT NOT NULL,
            account_key TEXT NOT NULL,
            scope TEXT NOT NULL,
            duration_minutes INTEGER NOT NULL,
            cycle_resets_sec INTEGER NOT NULL,
            resets_at_sec INTEGER NOT NULL,
            observed_at_sec INTEGER NOT NULL,
            used_percent REAL NOT NULL,
            stale INTEGER NOT NULL DEFAULT 0,
            provenance TEXT NOT NULL DEFAULT 'provider_rpc',
            PRIMARY KEY(provider,account_key,scope,duration_minutes,cycle_resets_sec,observed_at_sec)
        );
        CREATE INDEX IF NOT EXISTS idx_quota_snapshots_window
            ON quota_snapshots(provider,account_key,scope,duration_minutes,cycle_resets_sec,observed_at_sec ASC);
        CREATE INDEX IF NOT EXISTS idx_quota_snapshots_observed
            ON quota_snapshots(observed_at_sec);",
    )?;
    Ok(())
}

/// Persist verified provider-reported quota snapshots with dedup & 90-day retention pruning.
pub fn record_snapshots(
    db: &Connection,
    snapshots: &[QuotaSnapshot],
    now_sec: i64,
) -> Result<usize> {
    if snapshots.is_empty() {
        return Ok(0);
    }
    let mut inserted = 0usize;
    let mut find_latest = db.prepare_cached(
        "SELECT observed_at_sec, used_percent, stale, provenance
         FROM quota_snapshots
         WHERE provider=?1 AND account_key=?2 AND scope=?3
           AND duration_minutes=?4 AND abs(cycle_resets_sec - ?5) <= ?6
         ORDER BY observed_at_sec DESC
         LIMIT 1",
    )?;
    let mut upsert = db.prepare_cached(
        "INSERT OR REPLACE INTO quota_snapshots(
            provider, account_key, scope, duration_minutes,
            cycle_resets_sec, resets_at_sec, observed_at_sec,
            used_percent, stale, provenance
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
    )?;

    for snap in snapshots {
        if snap.provider.trim().is_empty()
            || snap.account_key.trim().is_empty()
            || snap.duration_minutes <= 0
            || snap.resets_at_sec <= 0
            || snap.observed_at_sec <= 0
            || !snap.used_percent.is_finite()
            || !(0.0..=100.0).contains(&snap.used_percent)
        {
            continue;
        }
        let bucket = cycle_resets_bucket(snap.resets_at_sec);
        let latest: Option<(i64, f64, i64, String)> = find_latest
            .query_row(
                params![
                    snap.provider,
                    snap.account_key,
                    snap.scope,
                    snap.duration_minutes,
                    bucket,
                    CYCLE_MATCH_TOLERANCE_SEC,
                ],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .ok();

        if let Some((prev_ts, prev_pct, prev_stale, prev_prov)) = latest {
            let same_val = (prev_pct - snap.used_percent).abs() < 0.05;
            let same_meta =
                (prev_stale != 0) == snap.stale && prev_prov == snap.provenance.as_str();
            if same_val
                && same_meta
                && snap.observed_at_sec >= prev_ts
                && snap.observed_at_sec - prev_ts < DEDUP_WINDOW_SEC
            {
                continue;
            }
        }

        upsert.execute(params![
            snap.provider,
            snap.account_key,
            snap.scope,
            snap.duration_minutes,
            bucket,
            snap.resets_at_sec,
            snap.observed_at_sec,
            snap.used_percent,
            i64::from(snap.stale),
            snap.provenance.as_str(),
        ])?;
        inserted += 1;
    }

    if now_sec > RETENTION_SECONDS {
        let cutoff = now_sec - RETENTION_SECONDS;
        db.prepare_cached("DELETE FROM quota_snapshots WHERE observed_at_sec < ?1")?
            .execute([cutoff])?;
    }

    Ok(inserted)
}

/// Query all snapshots belonging to one `(provider, account, scope, duration, reset_cycle)`.
pub fn query_snapshots(db: &Connection, query: &QuotaHistoryQuery) -> Result<Vec<QuotaSnapshot>> {
    if query.duration_minutes <= 0 || query.resets_at_sec <= 0 {
        return Ok(Vec::new());
    }
    let bucket = cycle_resets_bucket(query.resets_at_sec);
    let mut stmt = db.prepare_cached(
        "SELECT provider, account_key, scope, duration_minutes,
                resets_at_sec, observed_at_sec, used_percent, stale, provenance
         FROM quota_snapshots
         WHERE provider=?1 AND account_key=?2 AND scope=?3
           AND duration_minutes=?4 AND abs(cycle_resets_sec - ?5) <= ?6
         ORDER BY observed_at_sec ASC",
    )?;
    let rows = stmt.query_map(
        params![
            query.provider,
            query.account_key,
            query.scope,
            query.duration_minutes,
            bucket,
            CYCLE_MATCH_TOLERANCE_SEC,
        ],
        |r| {
            let prov_str: String = r.get(8)?;
            Ok(QuotaSnapshot {
                provider: r.get(0)?,
                account_key: r.get(1)?,
                scope: r.get(2)?,
                duration_minutes: r.get(3)?,
                resets_at_sec: r.get(4)?,
                observed_at_sec: r.get(5)?,
                used_percent: r.get(6)?,
                stale: r.get::<_, i64>(7)? != 0,
                provenance: QuotaProvenance::parse(&prov_str),
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Build a truthful consumption trajectory + burn projection from verified snapshots.
pub fn build_trajectory(
    duration_minutes: i64,
    resets_at_sec: i64,
    now_sec: i64,
    snapshots: &[QuotaSnapshot],
) -> Option<QuotaTrajectory> {
    if duration_minutes <= 0 || resets_at_sec <= 0 {
        return None;
    }
    let duration_sec = duration_minutes.checked_mul(60)?;
    let window_start_sec = resets_at_sec.checked_sub(duration_sec)?;
    let window_end_sec = resets_at_sec;
    let elapsed_fraction =
        ((now_sec - window_start_sec) as f64 / duration_sec as f64).clamp(0.0, 1.0);

    // Filter points that belong inside this window (allow slight clock slack at boundaries),
    // and prefer `provider_rpc` over `codex_rollout` if two share the exact same second.
    let mut by_ts: BTreeMap<i64, QuotaTrajectoryPoint> = BTreeMap::new();
    for s in snapshots {
        if !s.used_percent.is_finite() || !(0.0..=100.0).contains(&s.used_percent) {
            continue;
        }
        if s.observed_at_sec < window_start_sec - 120 || s.observed_at_sec > window_end_sec + 120 {
            continue;
        }
        let frac =
            ((s.observed_at_sec - window_start_sec) as f64 / duration_sec as f64).clamp(0.0, 1.0);
        let pt = QuotaTrajectoryPoint {
            observed_at_sec: s.observed_at_sec,
            elapsed_fraction: frac,
            used_percent: s.used_percent,
            stale: s.stale,
            provenance: s.provenance,
        };
        by_ts
            .entry(s.observed_at_sec)
            .and_modify(|existing| {
                if existing.provenance == QuotaProvenance::CodexRollout
                    && pt.provenance == QuotaProvenance::ProviderRpc
                {
                    *existing = pt.clone();
                }
            })
            .or_insert(pt);
    }

    let points: Vec<QuotaTrajectoryPoint> = by_ts.into_values().collect();
    let rpc_count = points
        .iter()
        .filter(|p| p.provenance == QuotaProvenance::ProviderRpc)
        .count();
    let rollout_count = points
        .iter()
        .filter(|p| p.provenance == QuotaProvenance::CodexRollout)
        .count();

    let fresh: Vec<&QuotaTrajectoryPoint> = points.iter().filter(|p| !p.stale).collect();
    let projection = compute_projection(window_start_sec, window_end_sec, duration_sec, &fresh);

    Some(QuotaTrajectory {
        window_start_sec,
        window_end_sec,
        duration_minutes,
        now_sec,
        elapsed_fraction,
        points,
        projection,
        rpc_count,
        rollout_count,
    })
}

fn compute_projection(
    window_start_sec: i64,
    window_end_sec: i64,
    duration_sec: i64,
    fresh: &[&QuotaTrajectoryPoint],
) -> QuotaProjection {
    if fresh.is_empty() {
        return QuotaProjection {
            kind: ProjectionKind::Unavailable,
            slope_pct_per_hour: None,
            projected_exhaustion_sec: None,
            projected_end_percent: None,
            sample_count: 0,
        };
    }

    let latest = fresh[fresh.len() - 1];
    let min_elapsed_sec = (duration_sec / 20).max(600); // max(5% of window, 10 min)

    if fresh.len() == 1 {
        let elapsed_sec = latest.observed_at_sec - window_start_sec;
        if elapsed_sec < min_elapsed_sec {
            return QuotaProjection {
                kind: ProjectionKind::TooEarly,
                slope_pct_per_hour: None,
                projected_exhaustion_sec: None,
                projected_end_percent: None,
                sample_count: 1,
            };
        }
        if latest.used_percent <= 0.0 {
            return QuotaProjection {
                kind: ProjectionKind::FlatNoRecentBurn,
                slope_pct_per_hour: Some(0.0),
                projected_exhaustion_sec: None,
                projected_end_percent: Some(0.0),
                sample_count: 1,
            };
        }
        let pct_per_sec = latest.used_percent / elapsed_sec as f64;
        return finish_projection(
            ProjectionKind::SingleSampleWindowAvg,
            latest,
            window_end_sec,
            pct_per_sec,
            1,
        );
    }

    // 2+ non-stale points: compute recent burn rate over a tail slice spanning at least 5 min
    // (up to the most recent 25% of the window or the last 6 samples).
    let tail_span_sec = (duration_sec / 4).max(1800);
    let cutoff_ts = latest.observed_at_sec - tail_span_sec;
    let start_idx = fresh
        .iter()
        .position(|p| p.observed_at_sec >= cutoff_ts)
        .unwrap_or(fresh.len().saturating_sub(2))
        .min(fresh.len() - 2);
    let mut tail = &fresh[start_idx..];
    // Ensure a meaningful time base (>= 300s) by widening backwards if needed.
    let mut idx = start_idx;
    while idx > 0 && latest.observed_at_sec - tail[0].observed_at_sec < 300 {
        idx -= 1;
        tail = &fresh[idx..];
    }

    let span_sec = latest.observed_at_sec - tail[0].observed_at_sec;
    if span_sec < 60 {
        // Points are less than 1 minute apart; fall back to single-sample window average if elapsed allows.
        let elapsed_sec = latest.observed_at_sec - window_start_sec;
        if elapsed_sec < min_elapsed_sec {
            return QuotaProjection {
                kind: ProjectionKind::TooEarly,
                slope_pct_per_hour: None,
                projected_exhaustion_sec: None,
                projected_end_percent: None,
                sample_count: fresh.len(),
            };
        }
        if latest.used_percent <= 0.0 {
            return QuotaProjection {
                kind: ProjectionKind::FlatNoRecentBurn,
                slope_pct_per_hour: Some(0.0),
                projected_exhaustion_sec: None,
                projected_end_percent: Some(0.0),
                sample_count: fresh.len(),
            };
        }
        let pct_per_sec = latest.used_percent / elapsed_sec as f64;
        return finish_projection(
            ProjectionKind::SingleSampleWindowAvg,
            latest,
            window_end_sec,
            pct_per_sec,
            fresh.len(),
        );
    }

    // Ordinary least-squares slope over `tail` (clamped >= 0 because quota monotonically rises).
    let n = tail.len() as f64;
    let t0 = tail[0].observed_at_sec as f64;
    let mean_x = tail
        .iter()
        .map(|p| p.observed_at_sec as f64 - t0)
        .sum::<f64>()
        / n;
    let mean_y = tail.iter().map(|p| p.used_percent).sum::<f64>() / n;
    let mut num = 0.0;
    let mut den = 0.0;
    for p in tail {
        let dx = (p.observed_at_sec as f64 - t0) - mean_x;
        let dy = p.used_percent - mean_y;
        num += dx * dy;
        den += dx * dx;
    }
    let pct_per_sec = if den > 0.0 { (num / den).max(0.0) } else { 0.0 };

    if pct_per_sec <= 1e-9 {
        return QuotaProjection {
            kind: ProjectionKind::FlatNoRecentBurn,
            slope_pct_per_hour: Some(0.0),
            projected_exhaustion_sec: None,
            projected_end_percent: Some(latest.used_percent),
            sample_count: fresh.len(),
        };
    }

    finish_projection(
        ProjectionKind::RecentBurnRate,
        latest,
        window_end_sec,
        pct_per_sec,
        fresh.len(),
    )
}

/// Project a provider reading at a constant rate, to the nearest second.
/// Whether that instant is still ahead and precedes reset depends on the caller.
pub(super) fn exhaustion_time(checked: i64, used: f64, pct_per_sec: f64) -> Option<i64> {
    if used >= 100.0 {
        return Some(checked);
    }
    if !pct_per_sec.is_finite() || pct_per_sec <= 1e-9 {
        return None;
    }
    let seconds = (100.0 - used) / pct_per_sec;
    if !seconds.is_finite() || seconds > 365.0 * 86_400.0 {
        return None;
    }
    checked.checked_add(seconds.round() as i64)
}

fn finish_projection(
    kind: ProjectionKind,
    latest: &QuotaTrajectoryPoint,
    window_end_sec: i64,
    pct_per_sec: f64,
    sample_count: usize,
) -> QuotaProjection {
    let remaining_sec = (window_end_sec - latest.observed_at_sec).max(0) as f64;
    let projected_end =
        (latest.used_percent + pct_per_sec * remaining_sec).max(latest.used_percent);
    let projected_exhaustion_sec =
        exhaustion_time(latest.observed_at_sec, latest.used_percent, pct_per_sec);

    QuotaProjection {
        kind,
        slope_pct_per_hour: Some(pct_per_sec * 3600.0),
        projected_exhaustion_sec,
        projected_end_percent: Some(projected_end),
        sample_count,
    }
}

/// Discover default `CODEX_HOME` directory (matching AITM discovery rules).
pub fn default_codex_home() -> Option<PathBuf> {
    if let Some(env_home) = std::env::var_os("CODEX_HOME")
        && !env_home.is_empty()
    {
        return Some(PathBuf::from(env_home));
    }
    directories::BaseDirs::new().map(|b| b.home_dir().join(".codex"))
}

/// Scan recent Codex local rollout JSONL logs for provider-emitted `rate_limits`
/// frames matching `(duration_minutes, resets_at_sec ± 120s)`.
///
/// Only numeric `(timestamp, window_minutes, used_percent, resets_at)` fields are
/// extracted; prompts, text, paths, and identifiers never leave this function.
pub fn scan_codex_rollout_quotas(
    codex_home: &Path,
    account_key: &str,
    scope: &str,
    duration_minutes: i64,
    resets_at_sec: i64,
) -> Vec<QuotaSnapshot> {
    if account_key.is_empty() || duration_minutes <= 0 || resets_at_sec <= 0 {
        return Vec::new();
    }
    let window_start_sec = resets_at_sec.saturating_sub(duration_minutes.saturating_mul(60));
    let sessions_dir = codex_home.join("sessions");
    if !sessions_dir.is_dir() {
        return Vec::new();
    }

    let mut files: Vec<(SystemTime, PathBuf)> = Vec::new();
    collect_jsonl_files(&sessions_dir, 0, &mut files);
    // Filter out files unmodified since well before this window started BEFORE
    // sorting and capping so busy 7-day weekly cycles backfill completely.
    files.retain(|(mtime, _)| {
        mtime
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|dur| (dur.as_secs() as i64) >= window_start_sec - 3600)
            .unwrap_or(true)
    });
    files.sort_by_key(|a| std::cmp::Reverse(a.0));
    files.truncate(MAX_ROLLOUT_FILES);

    let mut by_minute: BTreeMap<i64, QuotaSnapshot> = BTreeMap::new();
    for (_, path) in files {
        extract_codex_rollout_file(
            &path,
            account_key,
            scope,
            duration_minutes,
            resets_at_sec,
            window_start_sec,
            &mut by_minute,
        );
    }

    by_minute.into_values().collect()
}

fn collect_jsonl_files(dir: &Path, depth: usize, out: &mut Vec<(SystemTime, PathBuf)>) {
    if depth > 5 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            collect_jsonl_files(&path, depth + 1, out);
        } else if meta.is_file() && path.extension().and_then(|s| s.to_str()) == Some("jsonl") {
            let mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            out.push((mtime, path));
        }
    }
}

fn is_default_codex_bucket(s: &str) -> bool {
    s.is_empty()
        || matches!(
            s,
            "codex" | "default" | "all" | "chatgpt" | "weekly" | "5h" | "session"
        )
}

fn rollout_limit_matches_scope(
    scope: &str,
    limit_id: Option<&str>,
    limit_name: Option<&str>,
) -> bool {
    let target = scope.trim().to_ascii_lowercase();
    let lid = limit_id.map(|s| s.trim().to_ascii_lowercase());
    let lname = limit_name.map(|s| s.trim().to_ascii_lowercase());

    if lid.as_deref().is_none_or(str::is_empty) && lname.as_deref().is_none_or(str::is_empty) {
        // Legacy Codex rollout frames omitted `limit_id`; they correspond to the default bucket.
        return is_default_codex_bucket(&target);
    }
    if is_default_codex_bucket(&target) {
        return lid
            .as_deref()
            .is_none_or(|id| id.is_empty() || id == "codex" || id == "default");
    }
    lid.as_deref().is_some_and(|id| id == target)
        || lname.as_deref().is_some_and(|name| name == target)
}

fn extract_codex_rollout_file(
    path: &Path,
    account_key: &str,
    scope: &str,
    duration_minutes: i64,
    resets_at_sec: i64,
    window_start_sec: i64,
    out: &mut BTreeMap<i64, QuotaSnapshot>,
) {
    #[derive(Deserialize)]
    struct Window {
        window_minutes: Option<i64>,
        used_percent: Option<f64>,
        resets_at: Option<i64>,
    }
    #[derive(Deserialize)]
    struct Limits {
        limit_id: Option<String>,
        limit_name: Option<String>,
        primary: Option<Window>,
        secondary: Option<Window>,
    }
    #[derive(Deserialize)]
    struct Payload {
        #[serde(rename = "type")]
        kind: Option<String>,
        rate_limits: Option<Limits>,
    }
    #[derive(Deserialize)]
    struct Envelope {
        #[serde(rename = "type")]
        kind: String,
        timestamp: Option<chrono::DateTime<chrono::Utc>>,
        payload: Option<Payload>,
    }

    let Ok(mut file) = fs::File::open(path) else {
        return;
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return;
    };
    let start_offset = len.saturating_sub(MAX_ROLLOUT_READ_BYTES);
    if start_offset > 0 && file.seek(SeekFrom::Start(start_offset)).is_err() {
        return;
    }
    let mut buf = Vec::new();
    if file
        .take(MAX_ROLLOUT_READ_BYTES)
        .read_to_end(&mut buf)
        .is_err()
    {
        return;
    }

    let mut lines = buf.split(|&b| b == b'\n');
    if start_offset > 0 {
        let _ = lines.next(); // discard potentially truncated partial first line
    }
    for line in lines {
        let Ok(text) = std::str::from_utf8(line) else {
            continue;
        };
        if !text.contains("\"token_count\"") || !text.contains("\"rate_limits\"") {
            continue;
        }
        let Ok(env) = serde_json::from_slice::<Envelope>(line) else {
            continue;
        };
        if env.kind != "event_msg" {
            continue;
        }
        let Some(ts) = env.timestamp.map(|t| t.timestamp()) else {
            continue;
        };
        if ts < window_start_sec - 120 || ts > resets_at_sec + 120 {
            continue;
        }
        let Some(payload) = env.payload else { continue };
        if payload.kind.as_deref() != Some("token_count") {
            continue;
        }
        let Some(limits) = payload.rate_limits else {
            continue;
        };
        if !rollout_limit_matches_scope(
            scope,
            limits.limit_id.as_deref(),
            limits.limit_name.as_deref(),
        ) {
            continue;
        }
        for win in [limits.primary, limits.secondary].into_iter().flatten() {
            let (Some(mins), Some(used), Some(reset)) =
                (win.window_minutes, win.used_percent, win.resets_at)
            else {
                continue;
            };
            if mins != duration_minutes
                || (reset - resets_at_sec).abs() > CYCLE_MATCH_TOLERANCE_SEC
                || !used.is_finite()
                || !(0.0..=100.0).contains(&used)
            {
                continue;
            }
            let minute_bucket = ts / 60;
            out.insert(
                minute_bucket,
                QuotaSnapshot {
                    provider: "codex".into(),
                    account_key: account_key.to_owned(),
                    scope: scope.to_owned(),
                    duration_minutes,
                    resets_at_sec: reset,
                    observed_at_sec: ts,
                    used_percent: used,
                    stale: false,
                    provenance: QuotaProvenance::CodexRollout,
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(
        account_key: &str,
        resets_at_sec: i64,
        observed_at_sec: i64,
        used_percent: f64,
        stale: bool,
        provenance: QuotaProvenance,
    ) -> QuotaSnapshot {
        QuotaSnapshot {
            provider: "codex".into(),
            account_key: account_key.into(),
            scope: String::new(),
            duration_minutes: 300,
            resets_at_sec,
            observed_at_sec,
            used_percent,
            stale,
            provenance,
        }
    }

    #[test]
    fn persistent_salt_stays_stable_across_reloads_and_isolates_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let s1 = load_or_create_salt_in(dir.path()).unwrap();
        let s2 = load_or_create_salt_in(dir.path()).unwrap();
        assert_eq!(s1, s2);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(SALT_FILE))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let k_a1 = persistent_account_key_in(dir.path(), "codex", &[Some("acct-a")]).unwrap();
        let k_a2 = persistent_account_key_in(dir.path(), "codex", &[Some("acct-a")]).unwrap();
        let k_b = persistent_account_key_in(dir.path(), "codex", &[Some("acct-b")]).unwrap();
        let k_claude = persistent_account_key_in(dir.path(), "claude", &[Some("acct-a")]).unwrap();
        assert_eq!(k_a1, k_a2);
        assert_ne!(k_a1, k_b);
        assert_ne!(k_a1, k_claude);
        assert!(!k_a1.contains("acct-a"));
    }

    #[test]
    fn sqlite_buckets_reset_jitter_isolates_accounts_and_dedups() {
        let db = Connection::open_in_memory().unwrap();
        init_schema(&db).unwrap();
        let base_reset = 1_765_000_000i64; // aligned cycle
        let s1 = snap(
            "acct-a",
            base_reset + 12,
            base_reset - 14_000,
            10.0,
            false,
            QuotaProvenance::ProviderRpc,
        );
        // Same value 20s later should dedup; different value or >60s later should persist.
        let s2_dup = snap(
            "acct-a",
            base_reset - 8,
            base_reset - 13_980,
            10.0,
            false,
            QuotaProvenance::ProviderRpc,
        );
        let s3 = snap(
            "acct-a",
            base_reset - 10,
            base_reset - 10_000,
            35.0,
            false,
            QuotaProvenance::ProviderRpc,
        );
        let other_acct = snap(
            "acct-b",
            base_reset,
            base_reset - 10_000,
            90.0,
            false,
            QuotaProvenance::ProviderRpc,
        );
        let next_cycle = snap(
            "acct-a",
            base_reset + 18_000,
            base_reset + 1_000,
            5.0,
            false,
            QuotaProvenance::ProviderRpc,
        );

        let inserted =
            record_snapshots(&db, &[s1, s2_dup, s3, other_acct, next_cycle], base_reset).unwrap();
        assert_eq!(inserted, 4);

        let rows = query_snapshots(
            &db,
            &QuotaHistoryQuery {
                provider: "codex".into(),
                account_key: "acct-a".into(),
                scope: String::new(),
                duration_minutes: 300,
                resets_at_sec: base_reset,
            },
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].used_percent, 10.0);
        assert_eq!(rows[1].used_percent, 35.0);
    }

    #[test]
    fn trajectory_handles_cold_start_stale_exclusion_and_projection() {
        let reset = 1_765_018_000i64;
        let start = reset - 18_000; // 5h window

        // 0 points -> Unavailable
        let empty = build_trajectory(300, reset, start + 3600, &[]).unwrap();
        assert_eq!(empty.projection.kind, ProjectionKind::Unavailable);

        // 1 point too early (< 10 min elapsed) -> TooEarly
        let early = build_trajectory(
            300,
            reset,
            start + 300,
            &[snap(
                "a",
                reset,
                start + 300,
                4.0,
                false,
                QuotaProvenance::ProviderRpc,
            )],
        )
        .unwrap();
        assert_eq!(early.projection.kind, ProjectionKind::TooEarly);

        // 1 point at 1 hour elapsed with 25% used -> projects 100% at 4h (1h before reset)
        let one = build_trajectory(
            300,
            reset,
            start + 3600,
            &[snap(
                "a",
                reset,
                start + 3600,
                25.0,
                false,
                QuotaProvenance::ProviderRpc,
            )],
        )
        .unwrap();
        assert_eq!(one.projection.kind, ProjectionKind::SingleSampleWindowAvg);
        assert_eq!(
            one.projection.projected_exhaustion_sec,
            Some(start + 14_400)
        );
        assert!((one.projection.slope_pct_per_hour.unwrap() - 25.0).abs() < 1e-6);

        // Multi-point with a stale point: stale point must not corrupt burn slope.
        let multi = build_trajectory(
            300,
            reset,
            start + 7200,
            &[
                snap(
                    "a",
                    reset,
                    start + 3600,
                    20.0,
                    false,
                    QuotaProvenance::CodexRollout,
                ),
                snap(
                    "a",
                    reset,
                    start + 5400,
                    40.0,
                    false,
                    QuotaProvenance::ProviderRpc,
                ),
                snap(
                    "a",
                    reset,
                    start + 7200,
                    60.0,
                    false,
                    QuotaProvenance::ProviderRpc,
                ),
                snap(
                    "a",
                    reset,
                    start + 7300,
                    99.0,
                    true,
                    QuotaProvenance::ProviderRpc,
                ),
            ],
        )
        .unwrap();
        assert_eq!(multi.rpc_count, 3);
        assert_eq!(multi.rollout_count, 1);
        assert_eq!(multi.projection.kind, ProjectionKind::RecentBurnRate);
        assert_eq!(multi.projection.sample_count, 3);
        // 40%/hr -> from 60% at +2h needs +1h -> exhaustion at +3h (start + 10_800)
        assert!((multi.projection.slope_pct_per_hour.unwrap() - 40.0).abs() < 1e-4);
        assert_eq!(
            multi.projection.projected_exhaustion_sec,
            Some(start + 10_800)
        );
    }

    #[test]
    fn codex_rollout_backfill_extracts_matching_cycle_rate_limits() {
        let dir = tempfile::tempdir().unwrap();
        let sess_dir = dir
            .path()
            .join("sessions")
            .join("2026")
            .join("12")
            .join("15");
        fs::create_dir_all(&sess_dir).unwrap();
        // Relative to wall-clock time so file mtime always falls inside the cycle window
        // regardless of the test runner's system clock date.
        let reset = chrono::Utc::now().timestamp() + 7200;
        let t1 = chrono::DateTime::from_timestamp(reset - 7200, 0)
            .unwrap()
            .to_rfc3339();
        let t2 = chrono::DateTime::from_timestamp(reset - 3600, 0)
            .unwrap()
            .to_rfc3339();
        let content = format!(
            concat!(
                "{{\"type\":\"event_msg\",\"timestamp\":\"{t1}\",\"payload\":{{\"type\":\"token_count\",\"rate_limits\":{{\"primary\":{{\"window_minutes\":300,\"used_percent\":14.5,\"resets_at\":{r1}}}}}}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"{t2}\",\"payload\":{{\"type\":\"token_count\",\"rate_limits\":{{\"primary\":{{\"window_minutes\":300,\"used_percent\":39.0,\"resets_at\":{r2}}}}}}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"{t2}\",\"payload\":{{\"type\":\"token_count\",\"rate_limits\":{{\"primary\":{{\"window_minutes\":300,\"used_percent\":99.0,\"resets_at\":{other}}}}}}}}}\n"
            ),
            t1 = t1,
            t2 = t2,
            r1 = reset,
            r2 = reset + 15,
            other = reset - 36_000,
        );
        fs::write(sess_dir.join("rollout-synthetic.jsonl"), content).unwrap();

        let rows = scan_codex_rollout_quotas(dir.path(), "acct-k", "", 300, reset);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].used_percent, 14.5);
        assert_eq!(rows[1].used_percent, 39.0);
        assert!(
            rows.iter()
                .all(|r| r.provenance == QuotaProvenance::CodexRollout)
        );
    }

    #[test]
    fn codex_rollout_filters_limit_id_to_prevent_cross_bucket_contamination() {
        let dir = tempfile::tempdir().unwrap();
        let sess_dir = dir
            .path()
            .join("sessions")
            .join("2026")
            .join("12")
            .join("16");
        fs::create_dir_all(&sess_dir).unwrap();
        let reset = chrono::Utc::now().timestamp() + 7200;
        let t1 = chrono::DateTime::from_timestamp(reset - 7200, 0)
            .unwrap()
            .to_rfc3339();
        let t2 = chrono::DateTime::from_timestamp(reset - 3600, 0)
            .unwrap()
            .to_rfc3339();
        let content = format!(
            concat!(
                "{{\"type\":\"event_msg\",\"timestamp\":\"{t1}\",\"payload\":{{\"type\":\"token_count\",\"rate_limits\":{{\"limit_id\":\"codex\",\"secondary\":{{\"window_minutes\":10080,\"used_percent\":42.0,\"resets_at\":{reset}}}}}}}}}\n",
                "{{\"type\":\"event_msg\",\"timestamp\":\"{t2}\",\"payload\":{{\"type\":\"token_count\",\"rate_limits\":{{\"limit_id\":\"codex_bengalfox\",\"limit_name\":\"GPT-5.3-Codex-Spark\",\"secondary\":{{\"window_minutes\":10080,\"used_percent\":95.0,\"resets_at\":{reset}}}}}}}}}\n"
            ),
            t1 = t1,
            t2 = t2,
            reset = reset,
        );
        fs::write(sess_dir.join("rollout-mixed.jsonl"), content).unwrap();

        let default_rows = scan_codex_rollout_quotas(dir.path(), "acct-k", "codex", 10080, reset);
        assert_eq!(default_rows.len(), 1);
        assert_eq!(default_rows[0].used_percent, 42.0);

        let spark_rows =
            scan_codex_rollout_quotas(dir.path(), "acct-k", "GPT-5.3-Codex-Spark", 10080, reset);
        assert_eq!(spark_rows.len(), 1);
        assert_eq!(spark_rows[0].used_percent, 95.0);
    }
}
