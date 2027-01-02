//! The CLI keeps just the latest direct Codex check for each selected
//! window. Chart history lacks plan and limit identity and tolerates reset
//! drift. It must never establish a CLI baseline.
use super::{RETENTION_SECONDS, cycle_resets_bucket};
use crate::usage::quota_attribution::{
    ObservedChange, ReportedSampleSummary, ReportedWindowStatus,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use std::{collections::HashMap, time::Duration};

const SCOPE: &str = "cli:codex:v1";
// With whole-percent readings, a one-point step contributes at most 2 pp/h.
pub(in crate::usage) const MIN_AVERAGE_MINUTES: i64 = 30;

#[derive(Clone, Copy)]
struct Reading<'a> {
    index: usize,
    key: &'a str,
    duration: i64,
    start: i64,
    reset: i64,
    used: f64,
}

/// Validate current readings independently of storage. A verified 100% is
/// meaningful even on the first check or when the baseline cannot be saved.
fn verified_windows<'a>(
    report: &ReportedSampleSummary,
    keys: &'a [Option<String>],
    now: i64,
) -> Vec<Reading<'a>> {
    let checked = report.checked_at;
    if report.stale
        || checked <= 0
        || !(0..=300).contains(&now.saturating_sub(checked))
        || keys.len() != report.windows.len()
    {
        return vec![];
    }
    let mut counts = HashMap::new();
    for w in &report.windows {
        *counts.entry(&w.window_key).or_insert(0) += 1;
    }
    report
        .windows
        .iter()
        .zip(keys)
        .enumerate()
        .filter_map(|(index, (window, key))| {
            let key = key.as_deref().filter(|k| !k.is_empty())?;
            let used = window.used_percent?;
            let duration = window.duration_minutes?;
            let reset = window.resets_at?;
            let start = reset.checked_sub(duration.checked_mul(60)?)?;
            (counts[&window.window_key] == 1
                && window.status == ReportedWindowStatus::Measured
                && (0.0..=100.0).contains(&used)
                && duration > 0
                && checked >= start
                && now < reset)
                .then_some(Reading {
                    index,
                    key,
                    duration,
                    start,
                    reset,
                    used,
                })
        })
        .collect()
}

pub(in crate::usage) fn observe(
    report: &mut ReportedSampleSummary,
    keys: &[Option<String>],
    now: i64,
) -> Vec<usize> {
    let readings = verified_windows(report, keys, now);
    if !readings.is_empty() {
        // Keep the direct readings if SQLite is missing, busy or read-only.
        let _ = save(report, &readings, now);
    }
    readings.iter().map(|r| r.index).collect()
}

fn save(
    report: &mut ReportedSampleSummary,
    readings: &[Reading<'_>],
    now: i64,
) -> anyhow::Result<()> {
    let path = crate::ipc::dir()?.join("events.sqlite3");
    let mut db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    db.busy_timeout(Duration::from_millis(250))?;
    store(&mut db, report, readings, now)?;
    Ok(())
}

fn store(
    db: &mut Connection,
    report: &mut ReportedSampleSummary,
    readings: &[Reading<'_>],
    now: i64,
) -> rusqlite::Result<()> {
    // Serialize concurrent CLI checks. Publish changes only after a successful
    // commit, so read-only or busy stores never produce a misleading delta.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM quota_snapshots WHERE provider='codex' AND scope=?1 AND observed_at_sec < ?2",
        params![SCOPE, now - RETENTION_SECONDS],
    )?;
    let mut changes = Vec::new();
    for &reading in readings {
        if let Some(change) = advance(&tx, reading, report.checked_at)? {
            changes.push((reading.index, change));
        }
    }
    tx.commit()?;
    for (index, change) in changes {
        report.windows[index].observed_change = Some(change);
    }
    Ok(())
}

fn advance(
    db: &Connection,
    reading: Reading<'_>,
    checked: i64,
) -> rusqlite::Result<Option<ObservedChange>> {
    let Reading {
        key,
        duration,
        start,
        reset,
        used,
        ..
    } = reading;
    let prior = db
        .query_row(
            "SELECT observed_at_sec, used_percent, stale, provenance, resets_at_sec
         FROM quota_snapshots
         WHERE provider='codex' AND account_key=?1 AND scope=?2 AND duration_minutes=?3
         ORDER BY observed_at_sec DESC LIMIT 1",
            params![key, SCOPE, duration],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, f64>(1)?,
                    row.get::<_, bool>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .optional()?;
    let mut change = None;
    if let Some((at, previous, stale, source, prior_reset)) = prior {
        if at >= checked {
            // A second is the finest available timestamp. Conflicting values
            // in that second cannot serve as the next check's baseline.
            if at == checked && (previous != used || prior_reset != reset) {
                db.execute(
                    "UPDATE quota_snapshots SET stale=1 WHERE provider='codex' AND account_key=?1
                     AND scope=?2 AND duration_minutes=?3 AND observed_at_sec=?4",
                    params![key, SCOPE, duration, at],
                )?;
            }
            return Ok(None);
        }
        if !stale
            && source == "provider_rpc"
            && prior_reset == reset
            && at >= start
            && at > 0
            && (0.0..=used).contains(&previous)
        {
            let elapsed_seconds = checked - at;
            let percentage_points = used - previous;
            change = Some(ObservedChange {
                previous_checked_at: at,
                previous_used_percent: previous,
                elapsed_seconds,
                percentage_points,
                percentage_points_per_hour: (elapsed_seconds >= MIN_AVERAGE_MINUTES * 60)
                    .then(|| percentage_points * 3600.0 / elapsed_seconds as f64),
            });
        }
        db.execute(
            "DELETE FROM quota_snapshots WHERE provider='codex' AND account_key=?1
             AND scope=?2 AND duration_minutes=?3",
            params![key, SCOPE, duration],
        )?;
    }
    db.execute(
        "INSERT INTO quota_snapshots(provider,account_key,scope,duration_minutes,
            cycle_resets_sec,resets_at_sec,observed_at_sec,used_percent,stale,provenance)
         VALUES('codex',?1,?2,?3,?4,?5,?6,?7,0,'provider_rpc')",
        params![
            key,
            SCOPE,
            duration,
            cycle_resets_bucket(reset),
            reset,
            checked,
            used
        ],
    )?;
    Ok(change)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::quota_attribution::ReportedWindowSummary;

    fn update(
        db: &mut Connection,
        report: &mut ReportedSampleSummary,
        keys: &[Option<String>],
        now: i64,
    ) -> rusqlite::Result<()> {
        let verified = verified_windows(report, keys, now);
        store(db, report, &verified, now)
    }

    const NOW: i64 = 1_800_000_000;

    fn report(at: i64, used: f64) -> ReportedSampleSummary {
        ReportedSampleSummary {
            account_short: None,
            plan: Some("pro".into()),
            checked_at: at,
            stale: false,
            windows: vec![ReportedWindowSummary {
                window_key: "codex:300".into(),
                scope: Some("codex".into()),
                duration_minutes: Some(300),
                used_percent: Some(used),
                remaining_percent: Some(100. - used),
                status: ReportedWindowStatus::Measured,
                resets_at: Some(NOW + 7200),
                observed_change: None,
                even_budget: None,
                reset_gap: None,
                scheduled_reset_expiries: None,
            }],
            banked_resets: None,
            credits: None,
            extra_credits: None,
        }
    }

    fn check(db: &mut Connection, at: i64, used: f64) -> Option<ObservedChange> {
        let mut r = report(at, used);
        update(db, &mut r, &[Some("salted".into())], at).unwrap();
        r.windows.remove(0).observed_change
    }

    fn setup() -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        super::super::init_schema(&db).unwrap();
        assert_eq!(check(&mut db, NOW - 1800, 45.), None);
        db
    }

    #[test]
    fn averages_only_over_long_enough_intervals_using_exact_seconds() {
        for (seconds, used, expected) in [
            (1, 45., None),
            (1799, 60., None),
            (1800, 45., Some(0.)),
            (1800, 60., Some(30.)),
            (5400, 60., Some(10.)),
            (3601, 45.25, Some(900. / 3601.)),
        ] {
            let mut db = setup();
            let change = check(&mut db, NOW - 1800 + seconds, used).unwrap();
            assert_eq!(change.elapsed_seconds, seconds);
            assert_eq!(change.percentage_points, used - 45.);
            assert_eq!(change.percentage_points_per_hour, expected);
        }
    }

    #[test]
    fn advances_only_after_an_unambiguous_later_check() {
        let mut db = setup();
        let change = check(&mut db, NOW, 60.).unwrap();
        assert_eq!(
            (change.percentage_points, change.elapsed_seconds),
            (15., 1800)
        );
        assert_eq!(check(&mut db, NOW, 60.), None);
        let flat = check(&mut db, NOW + 1, 60.).unwrap();
        assert_eq!((flat.percentage_points, flat.elapsed_seconds), (0., 1));
        assert_eq!(check(&mut db, NOW + 1, 61.), None);
        assert_eq!(check(&mut db, NOW + 2, 62.), None);
        assert_eq!(check(&mut db, NOW + 3, 50.), None);
        assert_eq!(check(&mut db, NOW + 4, 51.).unwrap().percentage_points, 1.);
    }

    #[test]
    fn rejects_incompatible_or_unreliable_history() {
        for mutation in [
            "provider='other'",
            "account_key='other'",
            "scope='codex'",
            "duration_minutes=10080",
            "resets_at_sec=resets_at_sec+1",
            "stale=1",
            "provenance='codex_rollout'",
            "provenance='unknown'",
            "observed_at_sec=1800000001",
            "observed_at_sec=1799989199",
            "used_percent=-1",
            "used_percent=101",
        ] {
            let mut db = setup();
            db.execute(&format!("UPDATE quota_snapshots SET {mutation}"), [])
                .unwrap();
            assert_eq!(check(&mut db, NOW, 60.), None, "{mutation}");
        }
    }

    #[test]
    fn failed_storage_and_invalid_checks_keep_the_previous_baseline() {
        let mut db = setup();
        for invalid in 0..10 {
            let mut current = report(NOW, 60.);
            match invalid {
                0 => current.checked_at += 1,
                1 => current.checked_at -= 301,
                2 => current.stale = true,
                3 => current.windows[0].resets_at = Some(NOW),
                4 => current.windows[0].resets_at = Some(NOW + 18001),
                5 => current.windows[0].resets_at = None,
                6 => current.windows[0].duration_minutes = Some(i64::MAX),
                7 => current.windows[0].used_percent = Some(f64::NAN),
                8 => current.windows[0].used_percent = None,
                _ => current.windows[0].status = ReportedWindowStatus::Stale,
            }
            update(&mut db, &mut current, &[Some("salted".into())], NOW).unwrap();
            assert_eq!(current.windows[0].observed_change, None);
        }
        db.execute_batch(
            "CREATE TRIGGER deny BEFORE INSERT ON quota_snapshots
                          BEGIN SELECT RAISE(ABORT, 'test'); END;",
        )
        .unwrap();
        let mut current = report(NOW, 60.);
        assert!(update(&mut db, &mut current, &[Some("salted".into())], NOW).is_err());
        assert_eq!(current.windows[0].observed_change, None);
        assert_eq!(current.windows[0].used_percent, Some(60.));
        db.execute_batch("DROP TRIGGER deny").unwrap();
        assert_eq!(check(&mut db, NOW, 60.).unwrap().elapsed_seconds, 1800);
    }
}
