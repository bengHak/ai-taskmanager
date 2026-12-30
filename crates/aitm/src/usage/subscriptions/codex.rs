use super::*;
use serde_json::json;

/// Only a direct RPC can provide comparison keys. Never infer one from a
/// display label, a cached helper response or a rollout.
#[derive(Debug)]
pub(super) struct CodexRead {
    pub sample: Sample,
    pub keys: Vec<Option<String>>,
}

struct CodexAccountInfo {
    comparison_account: Option<String>,
    ephemeral_key: Option<String>,
    persistent_key: Option<String>,
    user_hash: Option<String>,
    workspace_hash: Option<String>,
    routing_hash: Option<String>,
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
    let workspace = account["workspaceName"].as_str();
    let routing = v
        .pointer("/workspaceRouting/chatgptAccountId")
        .and_then(Value::as_str);
    let parts_opt = user.map(|user| [Some(user), workspace, routing]);
    let ephemeral_key = parts_opt.and_then(|parts| identity(&parts));
    let persistent_key = parts_opt
        .and_then(|parts| super::super::quota_history::persistent_account_key("codex", &parts));
    let plan = label(account.get("planType"));
    let valid = |s: &str| !s.trim().is_empty() && !s.contains('\0');
    let comparison_account = if user.is_some_and(valid)
        && (v["userId"].is_null() || v["userId"].is_string())
        && workspace.is_none_or(valid)
        && routing.is_none_or(valid)
        && (account["workspaceName"].is_null() || workspace.is_some())
        && (v["workspaceRouting"].is_null() || routing.is_some())
        && plan
            .as_deref()
            .is_some_and(|p| !p.eq_ignore_ascii_case("unknown"))
    {
        let kind = if v["userId"].is_string() {
            "id"
        } else {
            "email"
        };
        super::super::quota_history::persistent_account_key(
            "codex-cli-v1",
            &[Some(kind), user, workspace, routing, plan.as_deref()],
        )
    } else {
        None
    };
    Ok(CodexAccountInfo {
        comparison_account,
        ephemeral_key,
        persistent_key,
        user_hash: user.and_then(|u| identity(&[Some(u)])),
        workspace_hash: workspace.and_then(|w| identity(&[Some(w)])),
        routing_hash: routing.and_then(|r| identity(&[Some(r)])),
        plan,
    })
}

fn same_account_or_routing_hydrated(before: &CodexAccountInfo, after: &CodexAccountInfo) -> bool {
    if before.ephemeral_key == after.ephemeral_key {
        return true;
    }
    // `workspaceRoutingReady` can hydrate `workspaceRouting.chatgptAccountId`
    // between the initial and post-read `account/read` calls for the same user.
    before.user_hash.is_some()
        && before.user_hash == after.user_hash
        && (before.workspace_hash.is_none() || before.workspace_hash == after.workspace_hash)
        && before.routing_hash.is_none()
        && after.routing_hash.is_some()
}

fn has_local_codex_auth() -> bool {
    let home = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| user_home_dir().map(|b| b.join(".codex")));
    home.is_some_and(|dir| dir.join("auth.json").is_file())
}

fn fetch_candidate_with<F>(
    path: &Path,
    make_cmd: &F,
    budget: &Budget,
    account: &mut Option<String>,
) -> Result<CodexRead, Failure>
where
    F: Fn(&Path) -> Command,
{
    let mut cmd = make_cmd(path);
    cmd.args(["-s", "read-only", "-a", "never", "app-server"]);
    match fetch_with(cmd, budget, account) {
        Ok(sample) => Ok(sample),
        Err(Failure::Request) if account.is_none() && budget.check().is_ok() => {
            // Fallback for older Codex CLI releases that do not accept `-s`/`-a`
            // before `app-server`.
            let mut legacy = make_cmd(path);
            legacy.arg("app-server");
            fetch_with(legacy, budget, account)
        }
        Err(err) => Err(err),
    }
}

pub(super) fn fetch_candidates_with<C, T>(
    candidates: &[PathBuf],
    make_cmd: C,
    budget: &Budget,
    account: &mut Option<String>,
    tokscale_fallback: T,
) -> Result<CodexRead, Failure>
where
    C: Fn(&Path) -> Command,
    T: FnOnce(&mut Option<String>) -> Option<Result<Sample, Failure>>,
{
    let mut last_err = None;
    let mut last_account = None;
    for path in candidates {
        if let Err(err) = budget.check() {
            *account = last_account;
            return Err(err);
        }
        let mut cand_account = None;
        match fetch_candidate_with(path, &make_cmd, budget, &mut cand_account) {
            Ok(sample) => {
                *account = cand_account;
                return Ok(sample);
            }
            // Once this installation identified a subscription account, a failed
            // request belongs to it. Another CLI may be signed out or use a
            // different account. Keep startup and unsupported-RPC fallback below.
            Err(Failure::Request) if cand_account.is_some() => {
                *account = cand_account;
                return Err(Failure::Request);
            }
            Err(
                err @ (Failure::NoAccount
                | Failure::NoSubscription
                | Failure::AccountChanged
                | Failure::Timeout
                | Failure::Cancelled),
            ) => {
                *account = cand_account.or(last_account);
                return Err(err);
            }
            Err(err) => {
                if cand_account.is_some() {
                    last_account = cand_account;
                }
                if last_err.is_none() || matches!(last_err, Some(Failure::MissingCli)) {
                    last_err = Some(err);
                }
            }
        }
    }
    if budget.check().is_ok() {
        let mut tok_account = None;
        if let Some(res) = tokscale_fallback(&mut tok_account) {
            match res {
                Ok(sample) => {
                    *account = tok_account;
                    return Ok(CodexRead {
                        sample,
                        keys: Vec::new(),
                    });
                }
                Err(err @ (Failure::Timeout | Failure::Cancelled)) => {
                    *account = last_account;
                    return Err(err);
                }
                Err(tok_err) => {
                    *account = last_account;
                    return Err(last_err.unwrap_or(tok_err));
                }
            }
        }
    }
    *account = last_account;
    Err(last_err.unwrap_or(Failure::MissingCli))
}

pub(super) fn fetch(budget: &Budget, account: &mut Option<String>) -> Result<CodexRead, Failure> {
    let candidates = executables("codex");
    fetch_candidates_with(
        &candidates,
        command_for_executable,
        budget,
        account,
        |tok_account| has_local_codex_auth().then(|| fetch_via_tokscale(budget, tok_account)),
    )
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
) -> Result<CodexRead, Failure> {
    let mut rpc = process::Rpc::open(cmd)?;
    fetch_rpc(&mut rpc, budget, account)
}

pub(super) fn fetch_rpc(
    rpc: &mut process::Rpc,
    budget: &Budget,
    account: &mut Option<String>,
) -> Result<CodexRead, Failure> {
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
    if !same_account_or_routing_hydrated(&info, &after) {
        return Err(Failure::AccountChanged);
    }
    let (ephemeral_key, persistent_key) = if after.ephemeral_key != info.ephemeral_key {
        *account = after.ephemeral_key.clone();
        (after.ephemeral_key, after.persistent_key)
    } else {
        (info.ephemeral_key, info.persistent_key)
    };
    let plan = after.plan.or(info.plan);
    let verified = after
        .comparison_account
        .as_deref()
        .filter(|key| Some(*key) == info.comparison_account.as_deref());
    parse(&response, ephemeral_key, persistent_key, plan, verified)
}

// The display parser accepts approximate dates and more aliases. A
// comparison needs one unambiguous reading and a whole-second reset instant.
fn comparable_window(win: &Value) -> bool {
    let field = |a, b| match (win.get(a), win.get(b)) {
        (Some(x), None) | (None, Some(x)) => Some(x),
        (Some(x), Some(y)) if x == y => Some(x),
        _ => None,
    };
    field("usedPercent", "used_percent")
        .and_then(percent)
        .is_some()
        && field("windowDurationMins", "window_minutes")
            .and_then(Value::as_i64)
            .is_some()
        && field("resetsAt", "resets_at").is_some_and(|reset| {
            instant(reset).is_some()
                || reset
                    .as_str()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .is_some_and(|time| time.timestamp_subsec_nanos() == 0)
        })
}

pub(super) fn parse(
    v: &Value,
    account: Option<String>,
    account_key: Option<String>,
    plan: Option<String>,
    verified: Option<&str>,
) -> Result<CodexRead, Failure> {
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
    let mut keys = vec![];
    let mut extra_credits = parse_extra_credits(&v["rateLimits"]["credits"]);
    let is_stale = |value: &Value| value["stale"] == true || value["freshness"]["stale"] == true;
    for (id, b) in buckets {
        if extra_credits.is_none() {
            extra_credits = parse_extra_credits(&b["credits"]);
        }
        let scope = label(b.get("normalModelSlug"))
            .or_else(|| label(b.get("limitName")))
            .or_else(|| label(Some(&json!(id))));
        // Some app-server versions send the default bucket twice. Keep
        // displaying the map entry, but never compare conflicting copies.
        let default = &v["rateLimits"];
        let consistent = !id.trim().is_empty()
            && !id.contains('\0')
            && (b["limitId"].is_null() || b["limitId"].as_str() == Some(id))
            && (b["planType"].is_null() || b["planType"].as_str() == plan.as_deref())
            && (default["limitId"].as_str() != Some(id) || default == b);
        for slot in ["primary", "secondary"] {
            let win = &b[slot];
            if !win.is_object() {
                continue;
            }
            let key = verified
                .filter(|_| {
                    consistent && comparable_window(win) && ![v, b, win].into_iter().any(is_stale)
                })
                .and_then(|account| {
                    super::super::quota_history::persistent_account_key(
                        "codex-cli-window-v1",
                        &[Some(account), Some(id), Some(slot), scope.as_deref()],
                    )
                });
            keys.push(key);
            windows.push(Window {
                scope: scope.clone(),
                duration_minutes: win
                    .get("windowDurationMins")
                    .or_else(|| win.get("window_minutes"))
                    .and_then(Value::as_i64)
                    .filter(|n| *n > 0),
                used_percent: parse_used_percent(win),
                resets_at: parse_resets_at(win),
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
    // The reset inventory can be stale independently of the quota windows.
    let (banked, credits) = if is_stale(bank)
        || bank["credits"]
            .as_array()
            .is_some_and(|rows| rows.iter().any(is_stale))
    {
        (None, None)
    } else {
        parse_reset_credits(bank)
    };
    let plan = plan.or_else(|| label(v.pointer("/rateLimits/planType")));
    Ok(CodexRead {
        keys,
        sample: Sample {
            account,
            account_key,
            plan,
            windows,
            checked_at: chrono::Utc::now().timestamp(),
            stale: is_stale(v),
            banked,
            credits,
            extra_credits,
        },
    })
}
