use super::*;
use serde_json::json;

struct CodexAccountInfo {
    ephemeral_key: Option<String>,
    persistent_key: Option<String>,
    plan: Option<String>,
}

fn account_info(v: &Value) -> Result<CodexAccountInfo, Failure> {
    let account = v.get("account").ok_or(Failure::Unsupported)?;
    if account.is_null() {
        return Err(Failure::NoAccount);
    }
    if account["type"] != "chatgpt" {
        return Err(Failure::NoSubscription);
    }
    let user = v["userId"].as_str().or_else(|| account["email"].as_str());
    let parts_opt = user.map(|user| {
        [
            Some(user),
            account["workspaceName"].as_str(),
            v.pointer("/workspaceRouting/chatgptAccountId")
                .and_then(Value::as_str),
        ]
    });
    let ephemeral_key = parts_opt.and_then(|parts| identity(&parts));
    let persistent_key = parts_opt
        .and_then(|parts| super::super::quota_history::persistent_account_key("codex", &parts));
    Ok(CodexAccountInfo {
        ephemeral_key,
        persistent_key,
        plan: label(account.get("planType")),
    })
}

fn has_local_codex_auth() -> bool {
    let home = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().join(".codex")));
    home.is_some_and(|dir| dir.join("auth.json").is_file())
}

pub(super) fn fetch(budget: &Budget, account: &mut Option<String>) -> Result<Sample, Failure> {
    if let Some(path) = executable("codex") {
        let mut cmd = Command::new(&path);
        cmd.args(["-s", "read-only", "-a", "never", "app-server"]);
        match fetch_with(cmd, budget, account) {
            Ok(sample) => return Ok(sample),
            Err(Failure::Request) if account.is_none() && budget.check().is_ok() => {
                // Fallback for older Codex CLI releases that do not accept `-s`/`-a`
                // before `app-server`.
                let mut legacy = Command::new(path);
                legacy.arg("app-server");
                return fetch_with(legacy, budget, account);
            }
            Err(err) => return Err(err),
        }
    }
    if has_local_codex_auth() {
        return fetch_via_tokscale(budget, account);
    }
    Err(Failure::MissingCli)
}

fn fetch_via_tokscale(budget: &Budget, account: &mut Option<String>) -> Result<Sample, Failure> {
    let rows = run_tokscale_usage("codex", budget)?;
    let row = rows
        .iter()
        .find(|v| {
            v["provider"]
                .as_str()
                .is_some_and(|p| p.eq_ignore_ascii_case("codex"))
        })
        .ok_or(Failure::Unavailable)?;
    let sample = parse_tokscale(row)?;
    *account = sample.account.clone();
    Ok(sample)
}

pub(super) fn parse_tokscale(v: &Value) -> Result<Sample, Failure> {
    let metrics = v["metrics"].as_array().ok_or(Failure::Unsupported)?;
    let mut windows = Vec::with_capacity(metrics.len());
    for metric in metrics {
        let raw_label = metric["label"].as_str().unwrap_or("");
        windows.push(Window {
            scope: label(metric.get("label")),
            duration_minutes: parse_duration_minutes(raw_label),
            used_percent: parse_used_percent(metric),
            resets_at: parse_resets_at(metric),
        });
    }
    let email = v["email"].as_str();
    let account = identity(&[email]);
    let account_key = super::super::quota_history::persistent_account_key("codex", &[email]);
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

pub(super) fn fetch_with(
    cmd: Command,
    budget: &Budget,
    account: &mut Option<String>,
) -> Result<Sample, Failure> {
    let mut rpc = process::Rpc::open(cmd)?;
    fetch_rpc(&mut rpc, budget, account)
}

pub(super) fn fetch_rpc(
    rpc: &mut process::Rpc,
    budget: &Budget,
    account: &mut Option<String>,
) -> Result<Sample, Failure> {
    rpc.send(json!({"id":1,"method":"initialize","params":{"clientInfo":{"name":"aitm","version":env!("CARGO_PKG_VERSION")},"capabilities":{}}}))?;
    rpc.response(1, budget, false)?;
    rpc.send(json!({"method":"initialized"}))?;
    let account_request =
        |id| json!({"id":id,"method":"account/read","params":{"refreshToken":false}});
    rpc.send(account_request(2))?;
    let info = account_info(&rpc.response(2, budget, false)?)?;
    account.clone_from(&info.ephemeral_key);
    rpc.send(json!({"id":3,"method":"account/rateLimits/read"}))?;
    let response = rpc.response(3, budget, true)?;
    rpc.send(account_request(4))?;
    let after = account_info(&rpc.response(4, budget, true)?)?;
    if after.ephemeral_key != info.ephemeral_key {
        return Err(Failure::AccountChanged);
    }
    parse(
        &response,
        info.ephemeral_key,
        info.persistent_key,
        info.plan,
    )
}

pub(super) fn parse(
    v: &Value,
    account: Option<String>,
    account_key: Option<String>,
    plan: Option<String>,
) -> Result<Sample, Failure> {
    let mut buckets = std::collections::BTreeMap::new();
    if let Some(map) = v["rateLimitsByLimitId"].as_object() {
        for (id, b) in map {
            buckets.insert(id.as_str(), b);
        }
    }
    if let Some(b) = v["rateLimits"].as_object() {
        let id = b.get("limitId").and_then(Value::as_str);
        if let Some(id) = id {
            buckets.entry(id).or_insert(&v["rateLimits"]);
        } else if buckets.is_empty() {
            buckets.insert("", &v["rateLimits"]);
        }
    }
    let mut windows = vec![];
    let mut extra_credits = parse_extra_credits(&v["rateLimits"]["credits"]);
    for (id, b) in buckets {
        if extra_credits.is_none() {
            extra_credits = parse_extra_credits(&b["credits"]);
        }
        let scope = label(b.get("normalModelSlug"))
            .or_else(|| label(b.get("limitName")))
            .or_else(|| label(Some(&json!(id))));
        for win in [&b["primary"], &b["secondary"]]
            .into_iter()
            .filter(|w| w.is_object())
        {
            windows.push(Window {
                scope: scope.clone(),
                duration_minutes: win["windowDurationMins"].as_i64().filter(|n| *n > 0),
                used_percent: percent(&win["usedPercent"]),
                resets_at: instant(&win["resetsAt"]),
            });
        }
    }
    let bank = &v["rateLimitResetCredits"];
    if !v.is_object()
        || (v.get("rateLimits").is_none()
            && v.get("rateLimitsByLimitId").is_none()
            && bank.is_null())
    {
        return Err(Failure::Unsupported);
    }
    let (banked, credits) = parse_reset_credits(bank);
    Ok(Sample {
        account,
        account_key,
        plan,
        windows,
        checked_at: chrono::Utc::now().timestamp(),
        stale: false,
        banked,
        credits,
        extra_credits,
    })
}
