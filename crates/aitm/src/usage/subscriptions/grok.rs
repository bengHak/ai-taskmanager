use super::*;

fn has_local_grok_auth() -> bool {
    let home = std::env::var_os("GROK_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().join(".grok")));
    home.is_some_and(|dir| dir.join("auth.json").is_file())
}

pub(super) fn fetch(budget: &Budget, account: &mut Option<String>) -> Result<Sample, Failure> {
    let rows = run_tokscale_usage("grok", budget)?;
    let row = rows
        .iter()
        .find(|v| {
            v["provider"].as_str().is_some_and(|p| {
                p.eq_ignore_ascii_case("grok")
                    || p.eq_ignore_ascii_case("grok build")
                    || p.eq_ignore_ascii_case("grok-build")
            })
        })
        .ok_or_else(|| {
            if has_local_grok_auth() {
                Failure::Unavailable
            } else {
                Failure::NoAccount
            }
        })?;
    let sample = parse(row)?;
    *account = sample.account.clone();
    Ok(sample)
}

pub(super) fn parse(v: &Value) -> Result<Sample, Failure> {
    let metrics = v["metrics"].as_array().ok_or(Failure::Unsupported)?;
    let mut windows = Vec::with_capacity(metrics.len());
    for metric in metrics {
        let raw_label = metric["label"].as_str().unwrap_or("");
        let scope = label(metric.get("label"));
        let resets_at = parse_resets_at(metric);
        let duration_minutes = parse_duration_minutes(raw_label);
        windows.push(Window {
            scope,
            duration_minutes,
            used_percent: parse_used_percent(metric),
            resets_at,
        });
    }
    let email = v["email"].as_str();
    let account = identity(&[email]);
    let account_key = super::super::quota_history::persistent_account_key("grok", &[email]);
    let (banked, credits) = parse_reset_credits(&v["reset_credits"]);
    let extra_credits = parse_extra_credits(&v["credit_status"]);

    Ok(Sample {
        account,
        account_key,
        plan: label(v.get("plan")),
        checked_at: instant(&v["freshness"]["fetched_at"])
            .unwrap_or_else(|| chrono::Utc::now().timestamp()),
        stale: v["freshness"]["stale"].as_bool().unwrap_or(false),
        windows,
        banked,
        credits,
        extra_credits,
    })
}
