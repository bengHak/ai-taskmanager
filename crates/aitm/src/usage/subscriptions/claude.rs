use super::*;

fn has_local_claude_credentials() -> bool {
    let mut dirs = Vec::new();
    if let Some(env_dir) = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|v| !v.is_empty()) {
        dirs.push(std::path::PathBuf::from(env_dir));
    }
    if let Some(base) = directories::BaseDirs::new() {
        let home = base.home_dir();
        dirs.push(home.join(".claude"));
        dirs.push(home.join(".config").join("claude"));
    }
    dirs.into_iter().any(|dir| {
        dir.join(".credentials.json").is_file() || dir.join("credentials.json").is_file()
    })
}

fn auth(
    path: &std::path::Path,
    budget: &Budget,
) -> Result<(Option<String>, Option<String>), Failure> {
    let mut cmd = command_for_executable(path);
    cmd.args(["auth", "status"]);
    let (_, bytes) = process::output(cmd, budget)?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Unsupported)?;
    if v["loggedIn"] == false || v["authMethod"] == "none" {
        return Err(Failure::NoAccount);
    }
    if v["authMethod"] != "claude.ai" {
        return Err(Failure::NoSubscription);
    }
    let parts = [v["email"].as_str(), v["orgId"].as_str()];
    Ok((
        identity(&parts),
        super::super::quota_history::persistent_account_key("claude", &parts),
    ))
}

pub(super) fn fetch(budget: &Budget, account: &mut Option<String>) -> Result<Sample, Failure> {
    let cli = executable("claude");
    let mut persistent_key = None;
    if let Some(cli) = &cli {
        let (session_id, persist_id) = auth(cli, budget)?;
        *account = session_id;
        persistent_key = persist_id;
    }
    let rows = match run_tokscale_usage("claude", budget) {
        Ok(rows) => rows,
        Err(Failure::MissingCli) => return Err(Failure::MissingCli),
        Err(err) => return Err(err),
    };
    let row = rows
        .iter()
        .find(|v| {
            v["provider"]
                .as_str()
                .is_some_and(|p| p.eq_ignore_ascii_case("claude"))
        })
        .ok_or_else(|| {
            if cli.is_some() || has_local_claude_credentials() {
                Failure::Unavailable
            } else {
                Failure::NoAccount
            }
        })?;
    if let Some(cli) = &cli
        && auth(cli, budget)?.0 != *account
    {
        return Err(Failure::AccountChanged);
    }
    let sample = parse(row, account.clone(), persistent_key)?;
    if account.is_none() {
        *account = sample.account.clone();
    }
    Ok(sample)
}

fn claude_duration_minutes(raw_label: &str) -> Option<i64> {
    if let Some(explicit) = parse_duration_minutes(raw_label) {
        return Some(explicit);
    }
    let lower = raw_label.trim().to_ascii_lowercase();
    if lower.contains("extra") || lower.contains("spend") || lower.contains("credit") {
        return None;
    }
    // Pinned Claude metrics map seven_day_opus / seven_day_sonnet / weekly_scoped
    // rows to named model/product labels without repeating "Weekly".
    if lower.contains("opus")
        || lower.contains("sonnet")
        || lower.contains("haiku")
        || lower.contains("oauth")
        || lower.contains("routine")
        || lower.starts_with("claude-")
    {
        return Some(10080);
    }
    None
}

pub(super) fn parse(
    v: &Value,
    account: Option<String>,
    account_key: Option<String>,
) -> Result<Sample, Failure> {
    let mut windows = vec![];
    for metric in v["metrics"].as_array().ok_or(Failure::Unsupported)? {
        let raw_label = metric["label"].as_str().unwrap_or("");
        let scope = label(metric.get("label"));
        let duration_minutes = claude_duration_minutes(raw_label);
        windows.push(Window {
            scope,
            duration_minutes,
            used_percent: parse_used_percent(metric),
            resets_at: parse_resets_at(metric),
        });
    }
    let email = v["email"].as_str();
    let account = account.or_else(|| identity(&[email]));
    let account_key = account_key
        .or_else(|| super::super::quota_history::persistent_account_key("claude", &[email]));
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
