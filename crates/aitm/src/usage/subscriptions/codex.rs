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

pub(super) fn fetch(budget: &Budget, account: &mut Option<String>) -> Result<Sample, Failure> {
    let path = executable("codex").ok_or(Failure::MissingCli)?;
    let mut cmd = Command::new(path);
    cmd.arg("app-server");
    fetch_with(cmd, budget, account)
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
    rpc.response(1, budget)?;
    rpc.send(json!({"method":"initialized"}))?;
    let account_request =
        |id| json!({"id":id,"method":"account/read","params":{"refreshToken":false}});
    rpc.send(account_request(2))?;
    let info = account_info(&rpc.response(2, budget)?)?;
    account.clone_from(&info.ephemeral_key);
    rpc.send(json!({"id":3,"method":"account/rateLimits/read"}))?;
    let response = rpc.response(3, budget)?;
    rpc.send(account_request(4))?;
    let after = account_info(&rpc.response(4, budget)?)?;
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
    for (id, b) in buckets {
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
    Ok(Sample {
        account,
        account_key,
        plan,
        windows,
        checked_at: chrono::Utc::now().timestamp(),
        stale: false,
        banked: bank["availableCount"].as_u64(),
        credits: bank["credits"].as_array().map(|rows| {
            rows.iter()
                .filter(|r| r["status"] == "available" || r["status"] == "expired")
                .map(|r| Credit {
                    expired: r["status"] == "expired",
                    kind: label(r.get("resetType")),
                    expires_at: instant(&r["expiresAt"]),
                })
                .collect()
        }),
    })
}
