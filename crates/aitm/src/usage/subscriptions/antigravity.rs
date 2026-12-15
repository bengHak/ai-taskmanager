use super::*;
use serde_json::json;

// 4.23.1 checks this deny list before credential discovery. Verify the
// executable version before running usage, so a new provider cannot slip in.
const OTHERS: [&str; 14] = [
    "claude",
    "codex",
    "zai",
    "amp",
    "copilot",
    "cursor",
    "grok-bot",
    "grok",
    "kimi",
    "minimax",
    "minimax-token-plan",
    "warp",
    "sakana",
    "opencode-go",
];

fn group_label(value: Option<&Value>) -> Option<String> {
    let v = value?.as_str()?.trim();
    if v.is_empty()
        || v.len() > 72
        || !v
            .chars()
            .all(|c| c.is_alphanumeric() || " ._()-/&+,".contains(c))
        || ["sk-", "sk_", "ghp_", "gho_", "xox", "github_pat_"]
            .iter()
            .any(|p| v.to_ascii_lowercase().contains(p))
    {
        None
    } else {
        Some(v.into())
    }
}

fn parse_duration_minutes(label: &str) -> Option<i64> {
    let lower = label.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    if lower.contains("5h")
        || lower.contains("5-hour")
        || lower.contains("5 hour")
        || lower.contains("five_hour")
        || lower.contains("five-hour")
        || lower == "session"
    {
        Some(300)
    } else if lower.contains("week")
        || lower.contains("7d")
        || lower.contains("7-day")
        || lower.contains("seven_day")
    {
        Some(10080)
    } else {
        None
    }
}

fn parse_used_percent(metric: &Value) -> Option<f64> {
    if let Some(used) = percent(&metric["used_percent"]) {
        return Some(used);
    }
    if let Some(remaining_pct) = percent(&metric["remaining_percent"]) {
        return Some((100.0 - remaining_pct).clamp(0.0, 100.0));
    }
    metric
        .get("remainingFraction")
        .or_else(|| metric.get("remaining_fraction"))
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite() && (0.0..=1.0).contains(f))
        .map(|f| ((1.0 - f) * 100.0).clamp(0.0, 100.0))
}

fn parse_resets_at(metric: &Value) -> Option<i64> {
    let raw = metric
        .get("resets_at")
        .or_else(|| metric.get("resetTime"))
        .or_else(|| metric.get("reset_time"))?;
    raw.as_str()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp())
        .or_else(|| instant(raw))
}

pub(super) fn fetch(budget: &Budget) -> Result<Sample, Failure> {
    let path = super::super::locate().ok_or(Failure::MissingCli)?;
    let mut version = Command::new(&path);
    version.arg("--version");
    let (ok, bytes) = process::output(version, budget)?;
    if !ok || std::str::from_utf8(&bytes).ok().map(str::trim) != Some("tokscale 4.23.1") {
        return Err(Failure::Unsupported);
    }
    let dir = tempfile::tempdir().map_err(|_| Failure::Request)?;
    let settings = json!({"usage":{"disabledProviders":OTHERS}});
    std::fs::write(dir.path().join("settings.json"), settings.to_string())
        .map_err(|_| Failure::Request)?;
    let mut cmd = Command::new(path);
    cmd.args(["usage", "--json"])
        .env("TOKSCALE_CONFIG_DIR", dir.path());
    let (ok, bytes) = process::output(cmd, budget)?;
    if !ok {
        return Err(Failure::Request);
    }
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Request)?;
    let rows: Vec<&Value> = v
        .as_array()
        .ok_or(Failure::Unsupported)?
        .iter()
        .filter(|row| {
            row["provider"]
                .as_str()
                .is_some_and(|p| p.eq_ignore_ascii_case("antigravity"))
        })
        .collect();
    if rows.is_empty() {
        return Err(Failure::ServerUnavailable);
    }
    parse(&rows)
}

pub(super) fn parse(rows: &[&Value]) -> Result<Sample, Failure> {
    if rows.is_empty() {
        return Err(Failure::ServerUnavailable);
    }
    let mut windows = Vec::new();
    let mut plan = None;
    let mut account = None;
    let mut account_key = None;
    let mut checked_at: Option<i64> = None;
    let mut stale = false;

    for row in rows {
        if plan.is_none() {
            plan = label(row.get("plan"));
        }
        // Only hash an actual user email if present; `row["account"]` carries the
        // model group name in Tokscale 4.23.1 and must never be fabricated into an account ID.
        if account.is_none() {
            account = identity(&[row["email"].as_str()]);
        }
        if account_key.is_none() {
            account_key = super::super::quota_history::persistent_account_key(
                "antigravity",
                &[row["email"].as_str()],
            );
        }
        if let Some(ts) = instant(&row["freshness"]["fetched_at"]) {
            checked_at = Some(checked_at.map_or(ts, |prev| prev.max(ts)));
        }
        stale |= row["freshness"]["stale"].as_bool().unwrap_or(false);

        let group_scope = group_label(
            row["account"]
                .get("label")
                .or_else(|| row["account"].get("id")),
        );
        let Some(metrics) = row["metrics"].as_array() else {
            continue;
        };
        for metric in metrics {
            let metric_label = metric["label"].as_str().unwrap_or("");
            let duration_minutes = parse_duration_minutes(metric_label);
            let scope = group_scope.clone().or_else(|| {
                // If no group label was provided, fall back to a non-duration metric label.
                (duration_minutes.is_none())
                    .then(|| group_label(metric.get("label")))
                    .flatten()
            });
            windows.push(Window {
                scope,
                duration_minutes,
                used_percent: parse_used_percent(metric),
                resets_at: parse_resets_at(metric),
            });
        }
    }

    if windows.is_empty() {
        return Err(Failure::ServerUnavailable);
    }

    Ok(Sample {
        account,
        account_key,
        plan,
        checked_at: checked_at.unwrap_or_else(|| chrono::Utc::now().timestamp()),
        stale,
        windows,
        banked: None,
        credits: None,
    })
}
