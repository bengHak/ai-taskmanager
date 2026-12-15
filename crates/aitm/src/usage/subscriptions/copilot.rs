use super::*;
use chrono::{Datelike, NaiveDate, TimeZone, Utc};

pub(super) fn fetch(budget: &Budget, account: &mut Option<String>) -> Result<Sample, Failure> {
    let rows = run_tokscale_usage("copilot", budget)?;
    let row = rows
        .iter()
        .find(|v| {
            v["provider"]
                .as_str()
                .is_some_and(|p| p.eq_ignore_ascii_case("copilot"))
        })
        .ok_or(Failure::NoAccount)?;
    let sample = parse(row)?;
    *account = sample.account.clone();
    Ok(sample)
}

/// Copilot quotas reset on the 1st of each UTC month (e.g. `2027-01-01`).
/// Derive the exact preceding calendar month's duration in minutes when the
/// reset falls on the 1st of a month, or fall back to 30 days (43,200 min)
/// when a reset timestamp is present. Never fabricates 5h/7d durations.
fn copilot_window_duration_minutes(raw_label: &str, resets_at: Option<i64>) -> Option<i64> {
    if let Some(explicit) = parse_duration_minutes(raw_label) {
        return Some(explicit);
    }
    let ts = resets_at?;
    let dt = Utc.timestamp_opt(ts, 0).single()?;
    if dt.day() == 1 {
        let (prev_year, prev_month) = if dt.month() == 1 {
            (dt.year() - 1, 12)
        } else {
            (dt.year(), dt.month() - 1)
        };
        if let Some(prev_start) = NaiveDate::from_ymd_opt(prev_year, prev_month, 1)
            .and_then(|d| d.and_hms_opt(0, 0, 0))
            .map(|ndt| ndt.and_utc())
        {
            let mins = (dt - prev_start).num_minutes();
            if (40_320..=44_640).contains(&mins) {
                return Some(mins);
            }
        }
    }
    Some(43_200)
}

pub(super) fn parse(v: &Value) -> Result<Sample, Failure> {
    let metrics = v["metrics"].as_array().ok_or(Failure::Unsupported)?;
    let mut windows = Vec::with_capacity(metrics.len());
    for metric in metrics {
        let raw_label = metric["label"].as_str().unwrap_or("");
        let scope = label(metric.get("label"));
        let resets_at = parse_resets_at(metric);
        let duration_minutes = copilot_window_duration_minutes(raw_label, resets_at);
        windows.push(Window {
            scope,
            duration_minutes,
            used_percent: parse_used_percent(metric),
            resets_at,
        });
    }
    let email = v["email"].as_str();
    let account = identity(&[email]);
    let account_key = super::super::quota_history::persistent_account_key("copilot", &[email]);

    Ok(Sample {
        account,
        account_key,
        plan: label(v.get("plan")),
        checked_at: instant(&v["freshness"]["fetched_at"])
            .unwrap_or_else(|| chrono::Utc::now().timestamp()),
        stale: v["freshness"]["stale"].as_bool().unwrap_or(false),
        windows,
        banked: None,
        credits: None,
        extra_credits: None,
    })
}
