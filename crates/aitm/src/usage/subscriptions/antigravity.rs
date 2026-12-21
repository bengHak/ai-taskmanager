use super::*;

fn group_label(value: Option<&Value>) -> Option<String> {
    let name = display_label(value, " ._()-/&+,")?;
    // A slash can separate model families, but must not expose a filesystem path.
    if name.contains('/')
        && !name.split('/').all(|part| {
            matches!(
                part.trim().to_ascii_lowercase().trim_end_matches(" models"),
                "claude" | "gpt" | "gemini" | "openai" | "codex"
            )
        })
    {
        return None;
    }
    Some(name)
}

fn group_id_label(id: Option<&Value>) -> Option<String> {
    // Only translate known model groups. An opaque account ID is never a display label.
    match id?.as_str()? {
        "gemini" | "gemini-models" => Some("Gemini Models".into()),
        "claude-gpt" | "claude-gpt-models" => Some("Claude / GPT Models".into()),
        "carbon" | "gemini-4-carbon" => Some("Gemini 4 Carbon".into()),
        "hydrogen" | "gemini-4-hydrogen" => Some("Gemini 4 Hydrogen".into()),
        "argon" | "gemini-4-argon" => Some("Gemini 4 Argon".into()),
        "orchestrator" => Some("Orchestrator".into()),
        // Missing scope means account-wide, which would misattribute a hidden group.
        _ => Some("Unknown group".into()),
    }
}

pub(super) fn fetch(budget: &Budget, account: &mut Option<String>) -> Result<Sample, Failure> {
    match fetch_via_tokscale(budget) {
        Ok(sample) => {
            *account = sample.account.clone();
            Ok(sample)
        }
        Err(err)
            if matches!(
                err,
                Failure::ServerUnavailable
                    | Failure::MissingCli
                    | Failure::Request
                    | Failure::Unsupported
            ) =>
        {
            if budget.check().is_ok()
                && let Some(agy) = executable("agy")
            {
                match fetch_via_agy_cli(&agy, budget) {
                    Ok(sample) => {
                        *account = sample.account.clone();
                        return Ok(sample);
                    }
                    Err(cli_err)
                        if matches!(
                            cli_err,
                            Failure::NoAccount | Failure::Timeout | Failure::Cancelled
                        ) =>
                    {
                        return Err(cli_err);
                    }
                    Err(_) => {}
                }
            }
            Err(err)
        }
        Err(err) => Err(err),
    }
}

fn fetch_via_tokscale(budget: &Budget) -> Result<Sample, Failure> {
    let rows = run_tokscale_usage("antigravity", budget)?;
    let agy_rows: Vec<&Value> = rows
        .iter()
        .filter(|row| {
            row["provider"]
                .as_str()
                .is_some_and(|p| p.eq_ignore_ascii_case("antigravity"))
        })
        .collect();
    if agy_rows.is_empty() {
        return Err(Failure::ServerUnavailable);
    }
    parse(&agy_rows)
}

fn fetch_via_agy_cli(path: &std::path::Path, budget: &Budget) -> Result<Sample, Failure> {
    let mut cmd = command_for_executable(path);
    cmd.args(["usage", "--json"])
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    let (ok, bytes) = process::output(cmd, budget)?;
    if let Ok(v) = serde_json::from_slice::<Value>(&bytes) {
        if is_agy_auth_error(&v) {
            return Err(Failure::NoAccount);
        }
        if ok {
            return parse_agy_cli_json(&v);
        }
    }
    Err(Failure::ServerUnavailable)
}

fn is_agy_auth_error(v: &Value) -> bool {
    for candidate in [
        v["error"].as_str(),
        v["message"].as_str(),
        v["response"].as_str(),
        v["status"].as_str(),
    ]
    .into_iter()
    .flatten()
    {
        let lower = candidate.to_ascii_lowercase();
        if lower.contains("not logged in")
            || lower.contains("not signed in")
            || lower.contains("sign in")
            || lower.contains("unauthenticated")
            || lower.contains("login required")
            || lower.contains("no account")
        {
            return true;
        }
    }
    false
}

fn extract_truthful_plan(v: &Value) -> Option<String> {
    [
        v.get("plan"),
        v.get("planName"),
        v.pointer("/command/data/plan"),
        v.pointer("/command/data/planName"),
        v.pointer("/command/data/userTier/name"),
        v.pointer("/userStatus/planStatus/planInfo/planName"),
        v.pointer("/userStatus/planStatus/planInfo/teamsTier"),
        v.pointer("/userStatus/userTier/name"),
        v.pointer("/userTier/name"),
    ]
    .into_iter()
    .find_map(label)
}

fn extract_truthful_email(v: &Value) -> Option<&str> {
    [
        v.get("email"),
        v.pointer("/command/data/email"),
        v.pointer("/userStatus/email"),
    ]
    .into_iter()
    .flatten()
    .find_map(Value::as_str)
    .map(str::trim)
    .filter(|s| !s.is_empty())
}

pub(super) fn parse_agy_cli_json(v: &Value) -> Result<Sample, Failure> {
    if is_agy_auth_error(v) {
        return Err(Failure::NoAccount);
    }
    let email = extract_truthful_email(v);
    let account = identity(&[email]);
    let account_key = super::super::quota_history::persistent_account_key("antigravity", &[email]);
    let plan = extract_truthful_plan(v);

    let mut windows = Vec::new();
    let groups = v
        .pointer("/command/data/groups")
        .or_else(|| v.pointer("/response/groups"))
        .or_else(|| v.pointer("/summary/groups"))
        .or_else(|| v.get("groups"))
        .and_then(Value::as_array);

    if let Some(groups) = groups {
        for group in groups {
            let group_scope = group_label(group.get("name").or_else(|| group.get("label")))
                .or_else(|| group_id_label(group.get("id")));
            let buckets = group
                .get("buckets")
                .or_else(|| group.get("metrics"))
                .and_then(Value::as_array);
            let Some(buckets) = buckets else {
                continue;
            };
            for bucket in buckets {
                let duration_minutes = [
                    bucket["window"].as_str(),
                    bucket["name"].as_str(),
                    bucket["label"].as_str(),
                    bucket["id"].as_str(),
                ]
                .into_iter()
                .flatten()
                .find_map(parse_duration_minutes);
                let scope = group_scope.clone().or_else(|| {
                    (duration_minutes.is_none())
                        .then(|| group_label(bucket.get("name").or_else(|| bucket.get("label"))))
                        .flatten()
                });
                windows.push(Window {
                    scope,
                    duration_minutes,
                    used_percent: parse_used_percent(bucket),
                    resets_at: parse_resets_at(bucket),
                });
            }
        }
    } else if let Some(configs) = v
        .pointer("/userStatus/cascadeModelConfigData/clientModelConfigs")
        .and_then(Value::as_array)
    {
        // Support GetUserStatus payloads directly when groups summary is not present.
        for cfg in configs {
            let Some(quota) = cfg.get("quotaInfo") else {
                continue;
            };
            let used_percent = parse_used_percent(quota);
            let resets_at = parse_resets_at(quota);
            if used_percent.is_none() && resets_at.is_none() {
                continue;
            }
            let scope = group_label(cfg.get("label"));
            windows.push(Window {
                scope,
                duration_minutes: None,
                used_percent,
                resets_at,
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
        checked_at: instant(&v["freshness"]["fetched_at"])
            .unwrap_or_else(|| chrono::Utc::now().timestamp()),
        stale: v["freshness"]["stale"].as_bool().unwrap_or(false),
        windows,
        banked: None,
        credits: None,
        extra_credits: None,
    })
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
            plan = extract_truthful_plan(row);
        }
        // Only hash an actual user email if present; `row["account"]` carries the
        // model group name in Tokscale 4.23.1 and must never be fabricated into an account ID.
        if account.is_none() {
            let email = extract_truthful_email(row);
            account = identity(&[email]);
            account_key =
                super::super::quota_history::persistent_account_key("antigravity", &[email]);
        }
        if let Some(ts) = instant(&row["freshness"]["fetched_at"]) {
            checked_at = Some(checked_at.map_or(ts, |prev| prev.max(ts)));
        }
        stale |= row["freshness"]["stale"].as_bool().unwrap_or(false);

        let group_scope = group_label(row["account"].get("label"))
            .or_else(|| group_id_label(row["account"].get("id")));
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
        extra_credits: None,
    })
}
