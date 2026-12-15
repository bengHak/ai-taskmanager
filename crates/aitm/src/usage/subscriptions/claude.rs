use super::*;
use serde_json::json;

// 4.23.1 checks this deny list before credential discovery. Verify the
// executable version before running usage, so a new provider cannot slip in.
const OTHERS: [&str; 14] = [
    "codex",
    "zai",
    "amp",
    "antigravity",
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
fn auth(
    path: &std::path::Path,
    budget: &Budget,
) -> Result<(Option<String>, Option<String>), Failure> {
    let mut cmd = Command::new(path);
    cmd.args(["auth", "status"]);
    let (_, bytes) = process::output(cmd, budget)?;
    let v: Value = serde_json::from_slice(&bytes).map_err(|_| Failure::Unsupported)?;
    if v["loggedIn"] == false || v["authMethod"] == "none" {
        return Err(Failure::NoAccount);
    }
    if v["authMethod"] != "claude.ai" {
        return Err(Failure::NoSubscription);
    }
    // The pinned helper reads Claude Code's default profile only.
    if let Some(dir) = v["configDirectory"].as_str()
        && let Some(base) = directories::BaseDirs::new()
        && std::path::Path::new(dir) != base.home_dir().join(".claude")
    {
        return Err(Failure::Unsupported);
    }
    let parts = [v["email"].as_str(), v["orgId"].as_str()];
    Ok((
        identity(&parts),
        super::super::quota_history::persistent_account_key("claude", &parts),
    ))
}
pub(super) fn fetch(budget: &Budget, account: &mut Option<String>) -> Result<Sample, Failure> {
    if std::env::var_os("CLAUDE_CONFIG_DIR").is_some() {
        return Err(Failure::Unsupported);
    }
    let cli = executable("claude");
    let mut persistent_key = None;
    if let Some(cli) = &cli {
        let (session_id, persist_id) = auth(cli, budget)?;
        *account = session_id;
        persistent_key = persist_id;
    }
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
    let row = v
        .as_array()
        .and_then(|rows| rows.iter().find(|v| v["provider"] == "Claude"))
        .ok_or(Failure::Unavailable)?;
    if let Some(cli) = &cli
        && auth(cli, budget)?.0 != *account
    {
        return Err(Failure::AccountChanged);
    }
    parse(row, account.clone(), persistent_key)
}
pub(super) fn parse(
    v: &Value,
    account: Option<String>,
    account_key: Option<String>,
) -> Result<Sample, Failure> {
    let mut windows = vec![];
    for metric in v["metrics"].as_array().ok_or(Failure::Unsupported)? {
        let scope = label(metric.get("label"));
        // Pinned Claude metrics map five_hour to Session, seven_day to
        // Weekly, and weekly_scoped / seven_day_opus to named model rows.
        let duration_minutes = scope
            .as_deref()
            .map(|name| if name == "Session" { 300 } else { 10080 });
        windows.push(Window {
            scope,
            duration_minutes,
            used_percent: percent(&metric["used_percent"]),
            resets_at: metric["resets_at"]
                .as_str()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.timestamp()),
        });
    }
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
    })
}
