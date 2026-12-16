//! On-demand subscription reads. Account identifiers are session-salted in
//! memory. None of these types are part of local history or its export schema.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    process::Command,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

mod antigravity;
mod claude;
mod codex;
mod copilot;
mod grok;
mod process;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Codex,
    Claude,
    Antigravity,
    Grok,
    Copilot,
}
impl Provider {
    pub const ALL: [Self; 5] = [
        Self::Codex,
        Self::Claude,
        Self::Antigravity,
        Self::Grok,
        Self::Copilot,
    ];
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    MissingCli,
    Unsupported,
    NoAccount,
    NoSubscription,
    Unavailable,
    ServerUnavailable,
    Request,
    Timeout,
    Cancelled,
    AccountChanged,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub scope: Option<String>,
    pub duration_minutes: Option<i64>,
    pub used_percent: Option<f64>,
    pub resets_at: Option<i64>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Credit {
    pub expired: bool,
    pub kind: Option<String>,
    pub expires_at: Option<i64>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct ExtraCredits {
    pub has_credits: bool,
    pub unlimited: bool,
    pub balance: Option<f64>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Sample {
    pub account: Option<String>,
    /// Per-installation salted opaque key for local `quota_snapshots` persistence (never exported).
    pub account_key: Option<String>,
    pub plan: Option<String>,
    pub checked_at: i64,
    pub stale: bool,
    pub windows: Vec<Window>,
    pub banked: Option<u64>,
    pub credits: Option<Vec<Credit>>,
    pub extra_credits: Option<ExtraCredits>,
}
#[derive(Debug, Clone)]
pub struct Outcome {
    pub sample: Option<Sample>,
    pub failure: Option<Failure>,
}
impl Outcome {
    fn failed(failure: Failure, account: Option<&str>, previous: Option<Sample>) -> Self {
        let sample = previous
            .filter(|old| {
                account.is_some()
                    && old.account.as_deref() == account
                    && matches!(
                        failure,
                        Failure::Request | Failure::Timeout | Failure::Unavailable
                    )
            })
            .map(|mut old| {
                old.stale = true;
                old
            });
        Self {
            sample,
            failure: Some(failure),
        }
    }
}

#[derive(Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);
impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }
}

struct Budget {
    cancel: Cancel,
    deadline: Instant,
}
impl Budget {
    fn check(&self) -> Result<(), Failure> {
        if self.cancel.0.load(Ordering::Acquire) {
            Err(Failure::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(Failure::Timeout)
        } else {
            Ok(())
        }
    }
}
fn label(value: Option<&Value>) -> Option<String> {
    display_label(value, " ._()-")
}
fn display_label(value: Option<&Value>, punctuation: &str) -> Option<String> {
    let v = value?.as_str()?.trim();
    let lower = v.to_ascii_lowercase();
    if v.is_empty()
        || v.len() > 72
        || uuid::Uuid::try_parse(v).is_ok()
        || !v
            .chars()
            .all(|c| c.is_alphanumeric() || punctuation.contains(c))
        || [
            "sk-",
            "sk_",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "xox",
            "github_pat_",
            "bearer ",
            "akia",
            "aiza",
            "glpat-",
            "xai-",
            "eyj",
        ]
        .iter()
        .any(|p| lower.contains(p))
    {
        None
    } else {
        Some(v.into())
    }
}
fn identity(parts: &[Option<&str>]) -> Option<String> {
    if parts.iter().all(|p| p.is_none_or(str::is_empty)) {
        return None;
    }
    static SALT: OnceLock<uuid::Uuid> = OnceLock::new();
    let mut hash = Sha256::new();
    hash.update(SALT.get_or_init(uuid::Uuid::new_v4).as_bytes());
    for p in parts {
        hash.update(p.unwrap_or_default().as_bytes());
        hash.update([0]);
    }
    Some(format!("{:x}", hash.finalize()))
}
fn percent(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| (0.0..=100.0).contains(v))
}
fn instant(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .filter(|s| *s > 0 && chrono::DateTime::from_timestamp(*s, 0).is_some())
}

// Canonical provider list recognized by pinned Tokscale 4.23.1.
// `tokscale_disabled_providers` disables every provider except the requested target
// before credential discovery runs.
const TOKSCALE_USAGE_PROVIDERS: [&str; 15] = [
    "claude",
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

fn tokscale_disabled_providers(enable: &str) -> Vec<&'static str> {
    TOKSCALE_USAGE_PROVIDERS
        .iter()
        .copied()
        .filter(|provider| *provider != enable)
        .collect()
}

fn run_tokscale_usage(enable: &str, budget: &Budget) -> Result<Vec<Value>, Failure> {
    let path = super::locate().ok_or(Failure::MissingCli)?;
    let mut version = Command::new(&path);
    version.arg("--version");
    let (ok, bytes) = process::output(version, budget)?;
    if !ok || std::str::from_utf8(&bytes).ok().map(str::trim) != Some("tokscale 4.23.1") {
        return Err(Failure::Unsupported);
    }
    let dir = tempfile::tempdir().map_err(|_| Failure::Request)?;
    let settings = serde_json::json!({
        "usage": {
            "disabledProviders": tokscale_disabled_providers(enable)
        }
    });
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
    v.as_array().cloned().ok_or(Failure::Unsupported)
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
        || lower.contains("five hour")
        || lower == "session"
    {
        Some(300)
    } else if lower.contains("week")
        || lower.contains("7d")
        || lower.contains("7-day")
        || lower.contains("seven_day")
        || lower.contains("seven-day")
    {
        Some(10080)
    } else if lower.contains("month") || lower.contains("30d") || lower.contains("30-day") {
        Some(43200)
    } else if lower.contains("daily")
        || lower.contains("24h")
        || lower == "day"
        || lower == "1d"
        || lower == "today"
    {
        Some(1440)
    } else {
        None
    }
}

fn parse_used_percent(metric: &Value) -> Option<f64> {
    if let Some(used) = metric
        .get("used_percent")
        .or_else(|| metric.get("usedPercent"))
        .and_then(percent)
    {
        return Some(used);
    }
    if let Some(remaining_pct) = metric
        .get("remaining_percent")
        .or_else(|| metric.get("remainingPercent"))
        .and_then(percent)
    {
        return Some((100.0 - remaining_pct).clamp(0.0, 100.0));
    }
    metric
        .get("remainingFraction")
        .or_else(|| metric.get("remaining_fraction"))
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite() && (0.0..=1.0).contains(f))
        .map(|f| ((1.0 - f) * 100.0).clamp(0.0, 100.0))
}

fn parse_timestamp(raw: &Value) -> Option<i64> {
    if let Some(s) = raw.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
            return Some(dt.timestamp());
        }
        if let Ok(date) = chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
            && let Some(ndt) = date.and_hms_opt(0, 0, 0)
        {
            return Some(ndt.and_utc().timestamp());
        }
    }
    instant(raw)
}

fn parse_resets_at(metric: &Value) -> Option<i64> {
    let raw = metric
        .get("resets_at")
        .or_else(|| metric.get("resetsAt"))
        .or_else(|| metric.get("resetTime"))
        .or_else(|| metric.get("reset_time"))?;
    parse_timestamp(raw)
}

fn parse_balance(value: Option<&Value>) -> Option<f64> {
    let raw = value?;
    if let Some(n) = raw.as_f64() {
        return (n.is_finite() && n >= 0.0).then_some(n);
    }
    let s = raw
        .as_str()?
        .trim()
        .trim_start_matches('$')
        .replace(',', "");
    if s.is_empty() {
        return None;
    }
    s.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0)
}

fn parse_extra_credits(v: &Value) -> Option<ExtraCredits> {
    let obj = v.as_object()?;
    let unlimited = obj
        .get("unlimited")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let balance = parse_balance(obj.get("balance"));
    let explicit_has = obj
        .get("hasCredits")
        .or_else(|| obj.get("has_credits"))
        .and_then(Value::as_bool);
    let has_credits = explicit_has.unwrap_or(unlimited || balance.is_some());
    if !has_credits && !unlimited && balance.is_none() {
        return None;
    }
    Some(ExtraCredits {
        has_credits,
        unlimited,
        balance,
    })
}

fn parse_reset_credits(bank: &Value) -> (Option<u64>, Option<Vec<Credit>>) {
    let banked = bank
        .get("availableCount")
        .or_else(|| bank.get("available_count"))
        .and_then(Value::as_u64);
    let credits = bank.get("credits").and_then(Value::as_array).map(|rows| {
        rows.iter()
            .filter(|r| r["status"] == "available" || r["status"] == "expired")
            .map(|r| Credit {
                expired: r["status"] == "expired",
                kind: label(r.get("resetType").or_else(|| r.get("reset_type"))),
                expires_at: r
                    .get("expiresAt")
                    .or_else(|| r.get("expires_at"))
                    .and_then(parse_timestamp),
            })
            .collect()
    });
    (banked, credits)
}

fn executable(name: &str) -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    let candidates = [
        format!("{name}.exe"),
        format!("{name}.cmd"),
        format!("{name}.bat"),
    ];
    #[cfg(not(windows))]
    let candidates = [format!("{name}{}", std::env::consts::EXE_SUFFIX)];
    let mut dirs = std::env::var_os("PATH")
        .map(|s| {
            std::env::split_paths(&s)
                .filter(|p| p.is_absolute())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    #[cfg(target_os = "macos")]
    dirs.extend([
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/Applications/Codex.app/Contents/Resources".into(),
    ]);
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
        dirs.push(std::path::PathBuf::from(appdata).join("npm"));
    }
    if let Some(home) = directories::BaseDirs::new() {
        dirs.push(home.home_dir().join(".local/bin"));
    }
    dirs.into_iter().find_map(|d| {
        candidates
            .iter()
            .map(|exe| d.join(exe))
            .find(|p| p.is_file())
    })
}
pub fn read(provider: Provider, previous: Option<Sample>, cancel: Cancel) -> Outcome {
    let budget = Budget {
        cancel,
        deadline: Instant::now() + Duration::from_secs(18),
    };
    let mut account = None;
    let result = match provider {
        Provider::Codex => codex::fetch(&budget, &mut account),
        Provider::Claude => claude::fetch(&budget, &mut account),
        Provider::Antigravity => antigravity::fetch(&budget, &mut account),
        Provider::Grok => grok::fetch(&budget, &mut account),
        Provider::Copilot => copilot::fetch(&budget, &mut account),
    };
    match result {
        Ok(sample) => Outcome {
            sample: Some(sample),
            failure: None,
        },
        Err(err) => Outcome::failed(err, account.as_deref(), previous),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn bucket_coverage_bank_and_expiry_are_independent() {
        let v = json!({"rateLimits":{"limitId":"codex","primary":{"usedPercent":7}},"rateLimitsByLimitId":{
            "codex":{"primary":{"windowDurationMins":300,"usedPercent":0,"resetsAt":2000},"secondary":{"windowDurationMins":10080,"usedPercent":90}},
            "model-scope":{"normalModelSlug":"gpt-fixture","primary":{"usedPercent":37}}},"rateLimitResetCredits":{"availableCount":4,"credits":[
            {"id":"private-id","resetType":"codexRateLimits","status":"available","expiresAt":100},
            {"status":"available","expiresAt":null},{"status":"redeemed","expiresAt":55}]}});
        let s = codex::parse(&v, None, None, None).unwrap();
        assert_eq!(s.windows.len(), 3);
        assert_eq!(s.windows[0].used_percent, Some(0.));
        assert_eq!(s.windows[1].duration_minutes, Some(10080));
        assert_eq!(s.windows[2].duration_minutes, None);
        assert_eq!(s.windows[2].scope.as_deref(), Some("gpt-fixture"));
        assert_eq!(s.banked, Some(4));
        let credits = s.credits.unwrap();
        assert_eq!(credits.len(), 2);
        assert_eq!(credits[1].expires_at, None);
        for (bank, count, details) in [
            (Value::Null, None, None),
            (json!({"availableCount":0,"credits":[]}), Some(0), Some(0)),
            (json!({"availableCount":2,"credits":null}), Some(2), None),
        ] {
            let s = codex::parse(
                &json!({"rateLimits":{"credits":{"balance":"900"}},"rateLimitResetCredits":bank}),
                None,
                None,
                None,
            )
            .unwrap();
            assert_eq!(s.banked, count);
            assert_eq!(s.credits.map(|d| d.len()), details);
            assert_eq!(
                s.extra_credits,
                Some(ExtraCredits {
                    has_credits: true,
                    unlimited: false,
                    balance: Some(900.0),
                })
            );
        }
    }
    #[test]
    fn tokscale_disabled_providers_excludes_only_target() {
        for target in ["claude", "codex", "antigravity", "grok", "copilot"] {
            let disabled = tokscale_disabled_providers(target);
            assert_eq!(disabled.len(), 14, "{target}");
            assert!(!disabled.contains(&target), "{target}");
        }
    }
    #[test]
    fn codex_parse_tokscale_reads_weekly_extra_credits_and_banked_resets() {
        let row = json!({
            "provider": "Codex",
            "plan": "Pro",
            "email": "private-codex@example.test",
            "metrics": [{
                "label": "Weekly",
                "used_percent": 66.0,
                "remaining_percent": 34.0,
                "resets_at": "2026-12-21T21:18:42+00:00"
            }],
            "reset_credits": {
                "available_count": 1,
                "credits": [{
                    "id": "RateLimitResetCredit_secret",
                    "status": "available",
                    "reset_type": "codex_rate_limits",
                    "expires_at": "2026-12-26T06:08:39.544736Z"
                }]
            },
            "credit_status": {
                "balance": "58980.1447285000",
                "has_credits": true,
                "unlimited": false
            }
        });
        let s = codex::parse_tokscale(&row).unwrap();
        assert_eq!(s.plan.as_deref(), Some("Pro"));
        assert!(s.account.is_some());
        assert!(!format!("{s:?}").contains("private-codex@example.test"));
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.windows[0].duration_minutes, Some(10080));
        assert_eq!(s.windows[0].used_percent, Some(66.0));
        assert!(s.windows[0].resets_at.is_some());
        assert_eq!(s.banked, Some(1));
        assert_eq!(s.credits.as_ref().map(Vec::len), Some(1));
        assert!(s.credits.as_ref().unwrap()[0].expires_at.is_some());
        let ec = s.extra_credits.unwrap();
        assert!(ec.has_credits);
        assert!(!ec.unlimited);
        assert!((ec.balance.unwrap() - 58980.1447285).abs() < 1e-6);
    }
    #[test]
    fn grok_parses_weekly_quota_without_leaking_email() {
        let row = json!({
            "provider": "Grok",
            "plan": "SuperGrok",
            "email": "private-grok@example.test",
            "metrics": [{
                "label": "Weekly",
                "used_percent": 13.0,
                "remaining_percent": 87.0,
                "resets_at": "2026-12-17T03:34:31.530+00:00"
            }],
            "freshness": {"fetched_at": 1700000200, "stale": false}
        });
        let s = grok::parse(&row).unwrap();
        assert_eq!(s.plan.as_deref(), Some("SuperGrok"));
        assert!(s.account.is_some());
        assert!(!format!("{s:?}").contains("private-grok@example.test"));
        assert_eq!(s.checked_at, 1700000200);
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.windows[0].scope.as_deref(), Some("Weekly"));
        assert_eq!(s.windows[0].duration_minutes, Some(10080));
        assert_eq!(s.windows[0].used_percent, Some(13.0));
        assert!(s.windows[0].resets_at.is_some());
        assert_eq!(s.banked, None);
    }
    #[test]
    fn copilot_parses_date_only_monthly_resets_and_calendar_durations() {
        let row = json!({
            "provider": "Copilot",
            "plan": "Individual",
            "email": null,
            "metrics": [
                {"label": "Chat", "used_percent": 0.0, "remaining_percent": 100.0, "resets_at": "2027-01-01"},
                {"label": "Completions", "used_percent": 0.0, "remaining_percent": 100.0, "resets_at": "2027-03-01"},
                {"label": "Premium", "used_percent": 100.0, "remaining_percent": 0.0, "resets_at": "2027-01-01"}
            ]
        });
        let s = copilot::parse(&row).unwrap();
        assert_eq!(s.plan.as_deref(), Some("Individual"));
        assert_eq!(s.account, None);
        assert_eq!(s.windows.len(), 3);
        // December has 31 days (44,640 min), February 2027 has 28 days (40,320 min).
        assert_eq!(s.windows[0].scope.as_deref(), Some("Chat"));
        assert_eq!(s.windows[0].duration_minutes, Some(44_640));
        assert_eq!(s.windows[0].used_percent, Some(0.0));
        assert_eq!(
            s.windows[0].resets_at,
            Some(
                chrono::DateTime::parse_from_rfc3339("2027-01-01T00:00:00Z")
                    .unwrap()
                    .timestamp()
            )
        );
        assert_eq!(s.windows[1].scope.as_deref(), Some("Completions"));
        assert_eq!(s.windows[1].duration_minutes, Some(40_320));
        assert_eq!(s.windows[2].scope.as_deref(), Some("Premium"));
        assert_eq!(s.windows[2].used_percent, Some(100.0));
        assert_eq!(s.banked, None);
    }
    #[test]
    fn antigravity_agy_cli_json_parses_groups_truthful_plan_and_auth_errors() {
        let payload = json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.60,
                                    "reset_time": "2026-12-20T09:46:06Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.95,
                                    "reset_time": "2026-12-16T04:05:23Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "3p-weekly", "window": "weekly", "remaining_fraction": 1.0},
                                {"id": "3p-5h", "window": "5h", "remaining_fraction": 1.0}
                            ]
                        }
                    ]
                }
            }
        });
        let s = antigravity::parse_agy_cli_json(&payload).unwrap();
        assert_eq!(s.account, None);
        assert_eq!(s.plan, None);
        assert_eq!(s.windows.len(), 4);
        assert_eq!(s.windows[0].scope.as_deref(), Some("Gemini Models"));
        assert_eq!(s.windows[0].duration_minutes, Some(10080));
        assert!((s.windows[0].used_percent.unwrap() - 40.0).abs() < 1e-6);
        assert!(s.windows[0].resets_at.is_some());
        assert_eq!(s.windows[1].duration_minutes, Some(300));
        assert!((s.windows[1].used_percent.unwrap() - 5.0).abs() < 1e-6);
        assert_eq!(s.windows[2].scope.as_deref(), Some("Claude and GPT models"));
        assert_eq!(s.windows[2].used_percent, Some(0.0));

        // Truthful userStatus metadata populates plan & salted account without leaking email.
        let with_status = json!({
            "userStatus": {
                "email": "agy-private@example.test",
                "userTier": {"name": "Google AI Ultra"},
                "cascadeModelConfigData": {
                    "clientModelConfigs": [{
                        "label": "Gemini 4 Carbon",
                        "quotaInfo": {"remainingFraction": 0.75, "resetTime": "2026-12-20T09:46:06Z"}
                    }]
                }
            }
        });
        let s2 = antigravity::parse_agy_cli_json(&with_status).unwrap();
        assert_eq!(s2.plan.as_deref(), Some("Google AI Ultra"));
        assert!(s2.account.is_some());
        assert!(!format!("{s2:?}").contains("agy-private@example.test"));
        assert_eq!(s2.windows.len(), 1);
        assert_eq!(s2.windows[0].scope.as_deref(), Some("Gemini 4 Carbon"));
        assert!((s2.windows[0].used_percent.unwrap() - 25.0).abs() < 1e-6);

        assert_eq!(
            antigravity::parse_agy_cli_json(&json!({"status": "ERROR", "error": "Not logged in"}))
                .unwrap_err(),
            Failure::NoAccount
        );
        assert_eq!(
            antigravity::parse_agy_cli_json(
                &json!({"status": "SUCCESS", "command": {"data": {"groups": []}}})
            )
            .unwrap_err(),
            Failure::ServerUnavailable
        );
    }
    #[test]
    fn claude_uses_provider_windows_and_omits_banked_resets() {
        let s=claude::parse(&json!({"plan":"Max","email":"private@example.test","metrics":[{"label":"Session","used_percent":0},{"label":"Weekly","used_percent":54},{"label":"Opus","used_percent":91,"resets_at":"2026-12-10T05:30:00Z"},{"label":"Extra usage","used_percent":12},{"label":"Monthly","used_percent":20}],"freshness":{"fetched_at":123,"stale":true}}),None,None).unwrap();
        assert_eq!(s.windows.len(), 5);
        assert_eq!(s.windows[0].duration_minutes, Some(300));
        assert_eq!(s.windows[1].duration_minutes, Some(10080));
        assert_eq!(s.windows[2].duration_minutes, Some(10080));
        assert!(s.windows[2].resets_at.is_some());
        assert_eq!(s.windows[3].duration_minutes, None);
        assert_eq!(s.windows[4].duration_minutes, Some(43200));
        assert_eq!(s.checked_at, 123);
        assert!(s.stale);
        assert_eq!(s.banked, None);
        assert!(s.account.is_some());
        assert!(!format!("{s:?}").contains("private@example.test"));
    }
    #[test]
    fn antigravity_does_not_display_account_ids_paths_or_credentials_as_scopes() {
        let row = json!({
            "account": {"id": "opaque-account-id"},
            "plan": "Bearer fixture",
            "metrics": [{"label": "Weekly", "used_percent": 21.0}]
        });
        let sample = antigravity::parse(&[&row]).unwrap();
        assert_eq!(sample.plan, None);
        assert_eq!(sample.windows[0].scope.as_deref(), Some("Unknown group"));

        for name in [
            "/private/profile",
            r"C:\private\profile",
            "owner@example.test",
            "ghs_fixture",
            "00000000-0000-4000-8000-000000000001",
        ] {
            let payload = json!({"groups": [{
                "id": "opaque-account-id",
                "name": name,
                "buckets": [{"window": "5h", "used_percent": 30.0}]
            }]});
            let sample = antigravity::parse_agy_cli_json(&payload).unwrap();
            assert_eq!(sample.windows[0].scope.as_deref(), Some("Unknown group"));
        }
    }
    #[test]
    fn antigravity_parses_multi_model_groups_without_fabricating_account_or_plan() {
        let rows = [
            json!({
                "provider": "Antigravity",
                "account": {"id": "gemini-models", "label": "Gemini Models", "is_active": true},
                "plan": null,
                "email": null,
                "freshness": {"fetched_at": 1700000100, "stale": false},
                "metrics": [
                    {"label": "5h", "used_percent": 15.0, "remaining_percent": 85.0, "resets_at": "2026-12-16T03:00:00Z"},
                    {"label": "weekly", "used_percent": 42.5, "remaining_percent": 57.5, "resets_at": "2026-12-22T00:00:00Z"}
                ]
            }),
            json!({
                "provider": "Antigravity",
                "account": {"id": "claude-gpt-models", "label": "Claude / GPT Models", "is_active": true},
                "plan": null,
                "email": null,
                "freshness": null,
                "metrics": [
                    {"label": "5h", "remainingFraction": 0.6, "resets_at": "2026-12-16T02:30:00Z"},
                    {"label": "weekly", "used_percent": 71.0, "remaining_percent": 29.0}
                ]
            }),
        ];
        let refs: Vec<&Value> = rows.iter().collect();
        let sample = antigravity::parse(&refs).unwrap();
        assert_eq!(sample.account, None);
        assert_eq!(sample.plan, None);
        assert_eq!(sample.checked_at, 1700000100);
        assert!(!sample.stale);
        assert_eq!(sample.banked, None);
        assert_eq!(sample.windows.len(), 4);
        assert_eq!(sample.windows[0].scope.as_deref(), Some("Gemini Models"));
        assert_eq!(sample.windows[0].duration_minutes, Some(300));
        assert_eq!(sample.windows[0].used_percent, Some(15.0));
        assert!(sample.windows[0].resets_at.is_some());
        assert_eq!(sample.windows[1].duration_minutes, Some(10080));
        assert_eq!(sample.windows[1].used_percent, Some(42.5));
        assert_eq!(
            sample.windows[2].scope.as_deref(),
            Some("Claude / GPT Models")
        );
        assert_eq!(sample.windows[2].duration_minutes, Some(300));
        assert!((sample.windows[2].used_percent.unwrap() - 40.0).abs() < 1e-6);
        assert_eq!(sample.windows[3].duration_minutes, Some(10080));
        assert_eq!(sample.windows[3].used_percent, Some(71.0));

        // Empty array or empty metrics reports ServerUnavailable rather than fabricating 0%.
        assert_eq!(
            antigravity::parse(&[]).unwrap_err(),
            Failure::ServerUnavailable
        );
        let empty = [
            json!({"provider": "Antigravity", "account": {"id": "gemini", "label": "Gemini Models"}, "metrics": []}),
        ];
        let empty_refs: Vec<&Value> = empty.iter().collect();
        assert_eq!(
            antigravity::parse(&empty_refs).unwrap_err(),
            Failure::ServerUnavailable
        );
    }
    #[test]
    fn stale_requires_reconfirmed_account() {
        let s = codex::parse(
            &json!({"rateLimits":{"primary":{"usedPercent":1}}}),
            Some("A".into()),
            None,
            None,
        )
        .unwrap();
        let retry = |failure, account| Outcome::failed(failure, account, Some(s.clone())).sample;
        assert!(retry(Failure::Request, Some("A")).unwrap().stale);
        assert!(retry(Failure::Request, Some("B")).is_none());
        assert!(retry(Failure::Request, None).is_none());
        assert!(retry(Failure::AccountChanged, Some("A")).is_none());
        assert!(retry(Failure::NoAccount, Some("A")).is_none());
    }
    const FAKE: &str = r#"
import sys,json,time
mode=sys.argv[1]
def read(method):
    v=json.loads(sys.stdin.readline())
    assert v['method']==method
    return v
def respond(id,value):
    print(json.dumps({'id':id,'result':value}),flush=True)
if mode=='startup-stall':
    time.sleep(20)
    sys.exit(0)
json.loads('{}')
print(json.dumps({'ready':True}),flush=True)
read('initialize'); respond(1,{})
read('initialized')
if mode=='codex-0177-hydration':
    print(json.dumps({'method':'remoteControl/status/changed','params':{'enabled':False}}),flush=True)
    print(json.dumps({'method':'skills/changed','params':{}}),flush=True)
    print(json.dumps({'method':'account/updated','params':{'authMode':'chatgpt','planType':'pro','reason':'workspaceRoutingReady'}}),flush=True)
assert read('account/read')['params']=={'refreshToken':False}
info={'account':{'type':'chatgpt','email':'synthetic@example.test','planType':'plus'}}
if mode=='none': respond(2,{'account':None})
elif mode=='apikey': respond(2,{'account':{'type':'apiKey'}})
else:
    if mode=='codex-0177-hydration':
        info={'account':{'type':'chatgpt','email':'synthetic@example.test','planType':'pro'}}
    respond(2,info)
    read('account/rateLimits/read')
    if mode=='old':print(json.dumps({'id':3,'error':{'code':-32601}}),flush=True)
    elif mode=='timeout':time.sleep(20)
    elif mode=='midflight-notify-switch':
        print(json.dumps({'method':'account/updated','params':{'authMode':'chatgpt','reason':'userSwitched'}}),flush=True)
        respond(3,{'rateLimits':{'primary':{'usedPercent':12,'windowDurationMins':300}}})
    elif mode=='codex-0177-hydration':
        print(json.dumps({'method':'account/updated','params':{'authMode':'chatgpt','planType':'pro','reason':'workspaceRoutingReady'}}),flush=True)
        respond(3,{
            'rateLimits':{
                'limitId':'codex',
                'secondary':{'usedPercent':63,'windowDurationMins':10080,'resetsAt':1797887922},
                'credits':{'hasCredits':True,'unlimited':False,'balance':'58980.14'}
            },
            'rateLimitResetCredits':{
                'availableCount':1,
                'credits':[{'status':'available','resetType':'codexRateLimits','expiresAt':1798265319}]
            }
        })
        assert read('account/read')['params']=={'refreshToken':False}
        respond(4,info)
    else:
        respond(3,{'rateLimits':{'primary':{'usedPercent':12,'windowDurationMins':300}},'rateLimitResetCredits':{'availableCount':0}})
        assert read('account/read')['params']=={'refreshToken':False}
        if mode=='switch':info['account']['email']='different@example.test'
        respond(4,info)
"#;
    const STARTUP_READY_TIMEOUT: Duration = Duration::from_secs(60);

    fn fake_codex_command(mode: &str) -> Command {
        let mut cmd = Command::new(if cfg!(windows) { "python" } else { "python3" });
        cmd.args(["-S", "-B", "-u", "-c", FAKE, mode]);
        cmd
    }

    fn open_ready_fake_codex(mode: &str) -> process::Rpc {
        let rpc = process::Rpc::open(fake_codex_command(mode)).expect("spawn fake codex stdio");
        rpc.wait_ready(STARTUP_READY_TIMEOUT).unwrap_or_else(|err| {
            panic!("fake codex stdio failed to become ready ({mode}): {err:?}")
        });
        rpc
    }

    #[test]
    fn real_stdio_handshake_sends_only_read_methods() {
        for (mode, expected) in [
            ("ok", None),
            ("codex-0177-hydration", None),
            ("none", Some(Failure::NoAccount)),
            ("apikey", Some(Failure::NoSubscription)),
            ("old", Some(Failure::Unsupported)),
            ("switch", Some(Failure::AccountChanged)),
            ("midflight-notify-switch", Some(Failure::AccountChanged)),
        ] {
            let mut rpc = open_ready_fake_codex(mode);
            let budget = Budget {
                cancel: Cancel::default(),
                deadline: Instant::now() + Duration::from_secs(8),
            };
            let mut account = None;
            let out = codex::fetch_rpc(&mut rpc, &budget, &mut account);
            assert!(!format!("{out:?}").contains("example.test"));
            assert!(!format!("{account:?}").contains("example.test"));
            if mode == "ok" {
                let sample = out.expect("ok handshake should return a sample");
                assert!(account.is_some());
                assert_eq!(sample.account, account);
                assert_eq!(sample.plan.as_deref(), Some("plus"));
                assert_eq!(sample.windows.len(), 1);
                assert_eq!(sample.windows[0].used_percent, Some(12.0));
                assert_eq!(sample.windows[0].duration_minutes, Some(300));
                assert_eq!(sample.banked, Some(0));
                assert_eq!(sample.extra_credits, None);
            } else if mode == "codex-0177-hydration" {
                let sample =
                    out.expect("codex-cli 0.177 startup hydration notifications must not abort");
                assert!(account.is_some());
                assert_eq!(sample.account, account);
                assert_eq!(sample.plan.as_deref(), Some("pro"));
                assert_eq!(sample.windows.len(), 1);
                assert_eq!(sample.windows[0].duration_minutes, Some(10080));
                assert_eq!(sample.windows[0].used_percent, Some(63.0));
                assert_eq!(sample.banked, Some(1));
                assert_eq!(sample.credits.as_ref().map(Vec::len), Some(1));
                assert_eq!(
                    sample.extra_credits,
                    Some(ExtraCredits {
                        has_credits: true,
                        unlimited: false,
                        balance: Some(58980.14),
                    })
                );
            } else {
                assert_eq!(out.err(), expected, "{mode}");
            }
        }
    }

    #[test]
    fn real_stdio_handshake_bounds_stalled_waits_and_cancellation() {
        let mut rpc = open_ready_fake_codex("timeout");
        let started = Instant::now();
        let budget = Budget {
            cancel: Cancel::default(),
            deadline: started + Duration::from_secs(1),
        };
        let mut account = None;
        let out = codex::fetch_rpc(&mut rpc, &budget, &mut account);
        drop(rpc);
        let elapsed = started.elapsed();
        assert!(!format!("{out:?}").contains("example.test"));
        assert!(!format!("{account:?}").contains("example.test"));
        assert_eq!(out.err(), Some(Failure::Timeout));
        assert!(
            account.is_some(),
            "timeout should happen during account/rateLimits/read after account/read succeeds"
        );
        assert!(
            elapsed >= Duration::from_secs(1),
            "timeout returned before budget elapsed: {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(10),
            "stalled wait and child teardown were not bounded: {elapsed:?}"
        );

        let startup_budget = Budget {
            cancel: Cancel::default(),
            deadline: Instant::now() + Duration::from_millis(250),
        };
        let mut startup_account = None;
        let startup_out = codex::fetch_with(
            fake_codex_command("startup-stall"),
            &startup_budget,
            &mut startup_account,
        );
        assert_eq!(startup_out.err(), Some(Failure::Timeout));
        assert!(startup_account.is_none());

        let mut cancelled_rpc = open_ready_fake_codex("timeout");
        let cancel = Cancel::default();
        cancel.cancel();
        let cancelled_budget = Budget {
            cancel,
            deadline: Instant::now() + Duration::from_secs(5),
        };
        assert_eq!(cancelled_budget.check(), Err(Failure::Cancelled));
        let mut cancelled_account = None;
        let cancelled_out = codex::fetch_rpc(
            &mut cancelled_rpc,
            &cancelled_budget,
            &mut cancelled_account,
        );
        assert_eq!(cancelled_out.err(), Some(Failure::Cancelled));
        assert!(cancelled_account.is_none());
    }
}
