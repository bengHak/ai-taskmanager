//! On-demand subscription reads. Account identifiers are session-salted in
//! memory. None of these types are part of local history or its export schema.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    ffi::{OsStr, OsString},
    path::{Path, PathBuf},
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
pub mod summary;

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
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite() && *v >= 0.)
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

fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()))
    }
    #[cfg(not(windows))]
    {
        directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf())
    }
}

#[cfg(not(windows))]
fn parse_node_semver(name: &str) -> (u64, u64, u64) {
    let trimmed = name.trim().trim_start_matches('v');
    let mut parts = trimmed.split('.').map(|part| {
        part.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u64>()
            .unwrap_or(0)
    });
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
    )
}

#[cfg(not(windows))]
fn nvm_node_bin_dirs(home: &Path) -> Vec<PathBuf> {
    let nvm_root = std::env::var_os("NVM_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".nvm"));
    let mut dirs = Vec::new();
    let current_bin = nvm_root.join("current").join("bin");
    if current_bin.is_dir() {
        dirs.push(current_bin);
    }
    let versions_dir = nvm_root.join("versions").join("node");
    if let Ok(entries) = std::fs::read_dir(&versions_dir) {
        let mut versions = Vec::new();
        for entry in entries.flatten() {
            let bin = entry.path().join("bin");
            if bin.is_dir() {
                let name = entry.file_name().to_string_lossy().into_owned();
                versions.push((parse_node_semver(&name), name, bin));
            }
        }
        versions.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        dirs.extend(versions.into_iter().take(3).map(|(_, _, bin)| bin));
    }
    dirs
}

fn fallback_bin_dirs(home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(not(windows))]
    {
        // Order user-local directories ahead of system/package-manager directories
        // so standalone user installs take precedence over older system wrappers
        // when GUI apps inherit a minimal PATH.
        if let Some(home) = home {
            dirs.push(home.join(".local/bin"));
            dirs.push(home.join(".codex/packages/standalone/current/bin"));
            if let Some(bun) = std::env::var_os("BUN_INSTALL").filter(|v| !v.is_empty()) {
                dirs.push(PathBuf::from(bun).join("bin"));
            }
            dirs.push(home.join(".bun/bin"));
            if let Some(volta) = std::env::var_os("VOLTA_HOME").filter(|v| !v.is_empty()) {
                dirs.push(PathBuf::from(volta).join("bin"));
            }
            dirs.push(home.join(".volta/bin"));
            dirs.push(home.join(".local/share/mise/shims"));
            dirs.push(home.join(".asdf/shims"));
            dirs.push(home.join(".fnm/current/bin"));
            dirs.push(home.join(".fnm/aliases/default/bin"));
            dirs.extend(nvm_node_bin_dirs(home));
            if let Some(pnpm) = std::env::var_os("PNPM_HOME").filter(|v| !v.is_empty()) {
                dirs.push(PathBuf::from(pnpm));
            }
            #[cfg(target_os = "macos")]
            dirs.push(home.join("Library/pnpm"));
            #[cfg(not(target_os = "macos"))]
            dirs.push(home.join(".local/share/pnpm"));
            dirs.push(home.join(".yarn/bin"));
            dirs.push(home.join(".npm-global/bin"));
            dirs.push(home.join(".cargo/bin"));
            dirs.push(home.join("bin"));
        }
        #[cfg(target_os = "macos")]
        dirs.extend([
            "/opt/homebrew/bin".into(),
            "/opt/homebrew/sbin".into(),
            "/usr/local/bin".into(),
            "/Applications/Codex.app/Contents/Resources".into(),
        ]);
        #[cfg(not(target_os = "macos"))]
        dirs.extend(["/usr/local/bin".into(), "/snap/bin".into()]);
    }
    #[cfg(windows)]
    {
        if let Some(home) = home {
            dirs.push(home.join(".local").join("bin"));
            dirs.push(
                home.join(".codex")
                    .join("packages")
                    .join("standalone")
                    .join("current")
                    .join("bin"),
            );
            dirs.push(home.join(".bun").join("bin"));
            dirs.push(home.join(".volta").join("bin"));
        }
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(appdata).join("npm"));
        }
        if let Some(local_appdata) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            let local_appdata = PathBuf::from(local_appdata);
            dirs.push(local_appdata.join("pnpm"));
            dirs.push(local_appdata.join("Programs").join("nodejs"));
        }
        if let Some(program_files) = std::env::var_os("ProgramFiles").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(program_files).join("nodejs"));
        }
    }
    dirs
}

fn search_dirs_from(path_env: Option<&OsStr>, fallback_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen = HashSet::new();
    if let Some(s) = path_env {
        for dir in std::env::split_paths(s).filter(|p| p.is_absolute()) {
            if seen.insert(dir.clone()) {
                dirs.push(dir);
            }
        }
    }
    for dir in fallback_dirs {
        if dir.is_absolute() && seen.insert(dir.clone()) {
            dirs.push(dir.clone());
        }
    }
    dirs
}

fn is_executable_file(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

fn executables_in(name: &str, dirs: &[PathBuf]) -> Vec<PathBuf> {
    #[cfg(windows)]
    let candidates = [
        format!("{name}.exe"),
        format!("{name}.cmd"),
        format!("{name}.bat"),
    ];
    #[cfg(not(windows))]
    let candidates = [format!("{name}{}", std::env::consts::EXE_SUFFIX)];
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for dir in dirs {
        for exe in &candidates {
            let path = dir.join(exe);
            if is_executable_file(&path) {
                let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if seen.insert(canonical) {
                    found.push(path);
                }
            }
        }
    }
    found
}

fn executables(name: &str) -> Vec<PathBuf> {
    let home = user_home_dir();
    let fallbacks = fallback_bin_dirs(home.as_deref());
    let dirs = search_dirs_from(std::env::var_os("PATH").as_deref(), &fallbacks);
    executables_in(name, &dirs)
}

fn executable(name: &str) -> Option<PathBuf> {
    executables(name).into_iter().next()
}

fn augmented_path_from(
    current_path: Option<&OsStr>,
    bin: &Path,
    fallback_dirs: &[PathBuf],
) -> Option<OsString> {
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    if let Some(s) = current_path {
        for dir in std::env::split_paths(s) {
            if !dir.as_os_str().is_empty() && seen.insert(dir.clone()) {
                entries.push(dir);
            }
        }
    }
    if let Some(parent) = bin.parent()
        && !parent.as_os_str().is_empty()
        && parent.is_dir()
        && seen.insert(parent.to_path_buf())
    {
        entries.push(parent.to_path_buf());
    }
    for dir in fallback_dirs {
        if dir.is_dir() && seen.insert(dir.clone()) {
            entries.push(dir.clone());
        }
    }
    std::env::join_paths(entries).ok()
}

fn command_for_executable_with(
    path: &Path,
    current_path: Option<&OsStr>,
    fallback_dirs: &[PathBuf],
) -> Command {
    let mut cmd = Command::new(path);
    if let Some(joined) = augmented_path_from(current_path, path, fallback_dirs) {
        cmd.env("PATH", joined);
    }
    cmd
}

fn command_for_executable(path: &Path) -> Command {
    let home = user_home_dir();
    let fallbacks = fallback_bin_dirs(home.as_deref());
    command_for_executable_with(path, std::env::var_os("PATH").as_deref(), &fallbacks)
}
pub fn read(provider: Provider, previous: Option<Sample>, cancel: Cancel) -> Outcome {
    read_with_comparison_keys(provider, previous, cancel).0
}

pub(super) fn read_with_comparison_keys(
    provider: Provider,
    previous: Option<Sample>,
    cancel: Cancel,
) -> (Outcome, Vec<Option<String>>) {
    let budget = Budget {
        cancel,
        deadline: Instant::now() + Duration::from_secs(18),
    };
    let mut account = None;
    let mut keys = Vec::new();
    let result = match provider {
        Provider::Codex => codex::fetch(&budget, &mut account).map(|read| {
            keys = read.keys;
            read.sample
        }),
        Provider::Claude => claude::fetch(&budget, &mut account),
        Provider::Antigravity => antigravity::fetch(&budget, &mut account),
        Provider::Grok => grok::fetch(&budget, &mut account),
        Provider::Copilot => copilot::fetch(&budget, &mut account),
    };
    let outcome = match result {
        Ok(sample) => Outcome {
            sample: Some(sample),
            failure: None,
        },
        Err(err) => Outcome::failed(err, account.as_deref(), previous),
    };
    (outcome, keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn explicit_overages_remain_measured_but_invalid_remaining_is_not_a_reading() {
        assert_eq!(
            parse_used_percent(&serde_json::json!({"usedPercent":112.5})),
            Some(112.5)
        );
        assert_eq!(
            parse_used_percent(&serde_json::json!({"remainingPercent":112.5})),
            None
        );
        assert_eq!(
            parse_used_percent(&serde_json::json!({"usedPercent":-1})),
            None
        );
    }
    #[test]
    fn bucket_coverage_bank_and_expiry_are_independent() {
        let v = json!({"rateLimits":{"limitId":"codex","primary":{"usedPercent":7}},"rateLimitsByLimitId":{
            "codex":{"primary":{"windowDurationMins":300,"usedPercent":0,"resetsAt":2000},"secondary":{"windowDurationMins":10080,"usedPercent":90}},
            "model-scope":{"normalModelSlug":"gpt-fixture","primary":{"usedPercent":37}}},"rateLimitResetCredits":{"availableCount":4,"credits":[
            {"id":"private-id","resetType":"codexRateLimits","status":"available","expiresAt":100},
            {"status":"available","expiresAt":null},{"status":"redeemed","expiresAt":55}]}});
        let s = codex::parse(&v, None, None, None, None).unwrap().sample;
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
                None,
            )
            .unwrap()
            .sample;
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
            None,
        )
        .unwrap()
        .sample;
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
if mode=='codex-0177-hydration' or mode=='codex-0179-weekly' or mode=='routing-hydrated-midflight':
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
    elif mode=='codex-0179-weekly':
        info={'account':{'type':'chatgpt','email':'synthetic@example.test','planType':'pro','workspaceName':None},'userId':'user-synthetic-0179','workspaceRouting':{'chatgptAccountId':'ws-synthetic-0179'}}
    elif mode=='routing-hydrated-midflight':
        info={'account':{'type':'chatgpt','email':'synthetic@example.test','planType':'pro','workspaceName':None},'userId':'user-synthetic-hyd'}
    elif mode=='routing-switched-midflight':
        info={'account':{'type':'chatgpt','email':'synthetic@example.test','planType':'pro','workspaceName':None},'userId':'user-synthetic-sw','workspaceRouting':{'chatgptAccountId':'ws-a'}}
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
    elif mode=='codex-0179-weekly':
        bucket={
            'limitId':'codex',
            'limitName':None,
            'normalModelSlug':None,
            'primary':{'usedPercent':66,'windowDurationMins':10080,'resetsAt':1798339725},
            'secondary':None,
            'credits':{'hasCredits':True,'unlimited':False,'balance':'123.45'},
            'planType':'pro'
        }
        respond(3,{
            'ordinaryUsageAllowed':True,
            'rateLimits':bucket,
            'rateLimitsByLimitId':{'codex':bucket},
            'rateLimitResetCredits':{
                'availableCount':1,
                'credits':[{'id':'synthetic-reset-id','status':'available','resetType':'codexRateLimits','grantedAt':1795673319,'expiresAt':1798265319}]
            }
        })
        assert read('account/read')['params']=={'refreshToken':False}
        respond(4,info)
    elif mode=='routing-hydrated-midflight':
        print(json.dumps({'method':'account/updated','params':{'authMode':'chatgpt','planType':'pro','reason':'workspaceRoutingReady'}}),flush=True)
        respond(3,{'rateLimits':{'limitId':'codex','primary':{'usedPercent':25,'windowDurationMins':300,'resetsAt':1798339725}}})
        assert read('account/read')['params']=={'refreshToken':False}
        hydrated=dict(info,workspaceRouting={'chatgptAccountId':'ws-hydrated'})
        respond(4,hydrated)
    elif mode=='routing-switched-midflight':
        respond(3,{'rateLimits':{'limitId':'codex','primary':{'usedPercent':25,'windowDurationMins':300,'resetsAt':1798339725}}})
        assert read('account/read')['params']=={'refreshToken':False}
        switched=dict(info,workspaceRouting={'chatgptAccountId':'ws-b'})
        respond(4,switched)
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
            ("codex-0179-weekly", None),
            ("routing-hydrated-midflight", None),
            ("none", Some(Failure::NoAccount)),
            ("apikey", Some(Failure::NoSubscription)),
            ("old", Some(Failure::Unsupported)),
            ("switch", Some(Failure::AccountChanged)),
            ("routing-switched-midflight", Some(Failure::AccountChanged)),
            ("midflight-notify-switch", Some(Failure::AccountChanged)),
        ] {
            let mut rpc = open_ready_fake_codex(mode);
            let budget = Budget {
                cancel: Cancel::default(),
                deadline: Instant::now() + Duration::from_secs(8),
            };
            let mut account = None;
            let out = codex::fetch_rpc(&mut rpc, &budget, &mut account).map(|read| read.sample);
            let dbg = format!("{out:?} {account:?}");
            assert!(!dbg.contains("example.test"), "{mode}");
            assert!(!dbg.contains("ws-synthetic-0179"), "{mode}");
            assert!(!dbg.contains("ws-hydrated"), "{mode}");
            assert!(!dbg.contains("user-synthetic"), "{mode}");
            assert!(!dbg.contains("synthetic-reset-id"), "{mode}");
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
            } else if mode == "codex-0179-weekly" {
                let sample =
                    out.expect("codex-cli 0.179 weekly-only primary window must parse cleanly");
                assert!(account.is_some());
                assert_eq!(sample.account, account);
                assert_eq!(sample.plan.as_deref(), Some("pro"));
                assert_eq!(sample.windows.len(), 1);
                assert_eq!(sample.windows[0].scope.as_deref(), Some("codex"));
                assert_eq!(sample.windows[0].duration_minutes, Some(10080));
                assert_eq!(sample.windows[0].used_percent, Some(66.0));
                assert_eq!(sample.windows[0].resets_at, Some(1798339725));
                assert_eq!(sample.banked, Some(1));
                assert_eq!(sample.credits.as_ref().map(Vec::len), Some(1));
                assert_eq!(
                    sample.extra_credits,
                    Some(ExtraCredits {
                        has_credits: true,
                        unlimited: false,
                        balance: Some(123.45),
                    })
                );
            } else if mode == "routing-hydrated-midflight" {
                let sample =
                    out.expect("routing hydration for the same user must not emit AccountChanged");
                assert!(account.is_some());
                assert_eq!(sample.account, account);
                assert_eq!(sample.plan.as_deref(), Some("pro"));
                assert_eq!(sample.windows.len(), 1);
                assert_eq!(sample.windows[0].duration_minutes, Some(300));
                assert_eq!(sample.windows[0].used_percent, Some(25.0));
                let unhydrated_key = identity(&[Some("user-synthetic-hyd"), None, None]);
                assert_ne!(sample.account, unhydrated_key);
            } else {
                assert_eq!(out.err(), expected, "{mode}");
            }
        }
    }

    #[test]
    fn codex_parse_accepts_snake_case_and_plan_fallback() {
        let payload = json!({
            "rateLimits": {
                "limitId": "codex",
                "planType": "pro",
                "primary": {
                    "window_minutes": 10080,
                    "used_percent": 42.5,
                    "resets_at": "2026-12-27T02:48:45Z"
                }
            }
        });
        let s = codex::parse(&payload, None, None, None, None)
            .unwrap()
            .sample;
        assert_eq!(s.plan.as_deref(), Some("pro"));
        assert_eq!(s.windows.len(), 1);
        assert_eq!(s.windows[0].duration_minutes, Some(10080));
        assert_eq!(s.windows[0].used_percent, Some(42.5));
        assert_eq!(
            s.windows[0].resets_at,
            Some(
                chrono::DateTime::parse_from_rfc3339("2026-12-27T02:48:45Z")
                    .unwrap()
                    .timestamp()
            )
        );
    }

    #[test]
    fn search_dirs_and_executables_prioritize_explicit_path_then_user_local_then_system_and_dedup()
    {
        let dir = tempfile::tempdir().unwrap();
        let fake_home = dir.path().join("home");
        let explicit_dir = dir.path().join("explicit-bin");
        let local_bin = fake_home.join(".local").join("bin");
        let second_dir = dir.path().join("second-bin");
        for d in [&explicit_dir, &local_bin, &second_dir] {
            std::fs::create_dir_all(d).unwrap();
        }

        let fallbacks = fallback_bin_dirs(Some(&fake_home));
        #[cfg(not(windows))]
        {
            let local_pos = fallbacks
                .iter()
                .position(|p| p == &local_bin)
                .expect("~/.local/bin must be in fallback dirs");
            let usr_local_pos = fallbacks
                .iter()
                .position(|p| p == Path::new("/usr/local/bin"))
                .expect("/usr/local/bin must be in fallback dirs");
            assert!(
                local_pos < usr_local_pos,
                "user-local bin must precede /usr/local/bin"
            );
            #[cfg(target_os = "macos")]
            {
                let brew_pos = fallbacks
                    .iter()
                    .position(|p| p == Path::new("/opt/homebrew/bin"))
                    .expect("/opt/homebrew/bin must be in fallback dirs");
                assert!(
                    local_pos < brew_pos,
                    "user-local bin must precede /opt/homebrew/bin"
                );
            }
        }
        #[cfg(windows)]
        {
            let local_pos = fallbacks
                .iter()
                .position(|p| p == &local_bin)
                .expect("%USERPROFILE%\\.local\\bin must be in fallback dirs");
            if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
                let npm_dir = PathBuf::from(appdata).join("npm");
                let npm_pos = fallbacks
                    .iter()
                    .position(|p| p == &npm_dir)
                    .expect("%APPDATA%\\npm must be in fallback dirs");
                assert!(
                    local_pos < npm_pos,
                    "user-local bin must precede %APPDATA%\\npm"
                );
            }
        }

        let path_env = std::env::join_paths([&explicit_dir, &explicit_dir]).unwrap();
        let searched = search_dirs_from(Some(&path_env), &fallbacks);
        assert_eq!(searched[0], explicit_dir);
        assert_eq!(
            searched.iter().filter(|p| *p == &explicit_dir).count(),
            1,
            "duplicate PATH entries must be deduplicated"
        );
        let local_search_pos = searched.iter().position(|p| p == &local_bin).unwrap();
        assert!(local_search_pos > 0);

        let missing_dir = dir.path().join("does-not-exist");
        let augmented = augmented_path_from(
            Some(&path_env),
            &second_dir.join("codex"),
            &[local_bin.clone(), missing_dir.clone()],
        )
        .expect("augmented PATH should join cleanly");
        let aug_dirs: Vec<PathBuf> = std::env::split_paths(&augmented).collect();
        assert_eq!(
            aug_dirs,
            vec![explicit_dir.clone(), second_dir.clone(), local_bin]
        );
        assert!(!aug_dirs.contains(&missing_dir));

        #[cfg(unix)]
        {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let non_exec_dir = dir.path().join("non-exec-bin");
            std::fs::create_dir_all(&non_exec_dir).unwrap();
            let exe1 = explicit_dir.join("codex");
            let exe2 = second_dir.join("codex");
            let non_exec = non_exec_dir.join("codex");
            std::fs::write(&exe1, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::write(&exe2, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::write(&non_exec, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&exe1, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&exe2, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&non_exec, std::fs::Permissions::from_mode(0o644)).unwrap();

            let link_dir = dir.path().join("link-bin");
            std::fs::create_dir_all(&link_dir).unwrap();
            symlink(&exe1, link_dir.join("codex")).unwrap();

            let found =
                executables_in("codex", &[non_exec_dir, explicit_dir, link_dir, second_dir]);
            assert_eq!(found, vec![exe1, exe2]);
        }
        #[cfg(windows)]
        {
            let exe1 = explicit_dir.join("codex.cmd");
            let exe2 = second_dir.join("codex.exe");
            std::fs::write(&exe1, "@echo off\r\n").unwrap();
            std::fs::write(&exe2, "stub").unwrap();
            let found = executables_in("codex", &[explicit_dir, second_dir]);
            assert_eq!(found, vec![exe1, exe2]);
        }
    }

    #[cfg(unix)]
    #[test]
    fn codex_augmented_path_rescues_env_wrapper_under_minimal_gui_path() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let node_dir = dir.path().join("node-bin");
        let wrapper_dir = dir.path().join("wrapper-bin");
        std::fs::create_dir_all(&node_dir).unwrap();
        std::fs::create_dir_all(&wrapper_dir).unwrap();

        let py_exe = {
            let out = Command::new("python3")
                .args(["-c", "import sys; print(sys.executable)"])
                .output()
                .expect("locate python3");
            assert!(out.status.success());
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        };
        let fake_node = node_dir.join("fake-codex-node");
        std::fs::write(
            &fake_node,
            format!("#!/bin/sh\nexec '{py_exe}' -S -B -u \"$@\"\n"),
        )
        .unwrap();
        std::fs::set_permissions(&fake_node, std::fs::Permissions::from_mode(0o755)).unwrap();

        let wrapper = wrapper_dir.join("codex");
        let script = r#"#!/usr/bin/env fake-codex-node
import json, sys
for line in sys.stdin:
    r = json.loads(line)
    m = r['method']
    if m == 'initialized':
        continue
    if m == 'initialize':
        out = {}
    elif m == 'account/read':
        out = {'account': {'type': 'chatgpt', 'email': 'synthetic@example.test', 'planType': 'pro'}}
    elif m == 'account/rateLimits/read':
        out = {'rateLimits': {'limitId': 'codex', 'primary': {'windowDurationMins': 10080, 'usedPercent': 33, 'resetsAt': 1798339725}}}
    else:
        sys.exit(2)
    print(json.dumps({'id': r['id'], 'result': out}), flush=True)
"#;
        std::fs::write(&wrapper, script).unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();

        let minimal_path = OsStr::new("/usr/bin:/bin:/usr/sbin:/sbin");
        let budget = Budget {
            cancel: Cancel::default(),
            deadline: Instant::now() + Duration::from_secs(10),
        };

        // Reproduce the exact GUI minimal PATH failure without PATH augmentation.
        let mut raw_cmd = Command::new(&wrapper);
        raw_cmd
            .env("PATH", minimal_path)
            .args(["-s", "read-only", "-a", "never", "app-server"]);
        let mut raw_account = None;
        assert_eq!(
            codex::fetch_with(raw_cmd, &budget, &mut raw_account).unwrap_err(),
            Failure::Request
        );
        assert!(raw_account.is_none());

        // With augmented child PATH containing node_dir, the exact same wrapper succeeds.
        let mut aug_cmd = command_for_executable_with(&wrapper, Some(minimal_path), &[node_dir]);
        aug_cmd.args(["-s", "read-only", "-a", "never", "app-server"]);
        let mut aug_account = None;
        let sample = codex::fetch_with(aug_cmd, &budget, &mut aug_account)
            .expect("augmented PATH must rescue env-based codex wrapper")
            .sample;
        assert!(aug_account.is_some());
        assert_eq!(sample.plan.as_deref(), Some("pro"));
        assert_eq!(sample.windows.len(), 1);
        assert_eq!(sample.windows[0].duration_minutes, Some(10080));
        assert_eq!(sample.windows[0].used_percent, Some(33.0));
    }

    #[test]
    fn codex_fetch_candidates_fallback_and_auth_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let make_stub = |name: &str, body: &str| -> PathBuf {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let py_path = dir.path().join(format!("{name}.py"));
                let path = dir.path().join(name);
                std::fs::write(&py_path, body).unwrap();
                std::fs::write(
                    &path,
                    format!(
                        "#!/bin/sh\nexec python3 -S -B -u '{}' \"$@\"\n",
                        py_path.display()
                    ),
                )
                .unwrap();
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
                path
            }
            #[cfg(windows)]
            {
                let py_path = dir.path().join(format!("{name}.py"));
                let cmd_path = dir.path().join(format!("{name}.cmd"));
                std::fs::write(&py_path, body).unwrap();
                std::fs::write(
                    &cmd_path,
                    format!("@python -S -B -u \"{}\" %*\r\n", py_path.display()),
                )
                .unwrap();
                cmd_path
            }
        };

        let broken_127 = make_stub("broken127", "import sys; sys.exit(127)");
        let working = make_stub(
            "working",
            r#"import json, sys
for line in sys.stdin:
    r = json.loads(line)
    m = r['method']
    if m == 'initialized': continue
    if m == 'initialize': out = {}
    elif m == 'account/read': out = {'account': {'type': 'chatgpt', 'email': 'synthetic@example.test', 'planType': 'pro'}}
    elif m == 'account/rateLimits/read': out = {'rateLimits': {'limitId': 'codex', 'primary': {'windowDurationMins': 300, 'usedPercent': 19, 'resetsAt': 1798339725}}}
    else: sys.exit(2)
    print(json.dumps({'id': r['id'], 'result': out}), flush=True)
    if r['id'] == 4: break
"#,
        );
        let legacy_only = make_stub(
            "legacy_only",
            r#"import json, sys
if sys.argv[1:] != ['app-server']: sys.exit(2)
for line in sys.stdin:
    r = json.loads(line)
    m = r['method']
    if m == 'initialized': continue
    if m == 'initialize': out = {}
    elif m == 'account/read': out = {'account': {'type': 'chatgpt', 'email': 'synthetic@example.test', 'planType': 'plus'}}
    elif m == 'account/rateLimits/read': out = {'rateLimits': {'limitId': 'codex', 'primary': {'windowDurationMins': 300, 'usedPercent': 7, 'resetsAt': 1798339725}}}
    else: sys.exit(2)
    print(json.dumps({'id': r['id'], 'result': out}), flush=True)
    if r['id'] == 4: break
"#,
        );
        let old_32601 = make_stub(
            "old32601",
            r#"import json, sys
for line in sys.stdin:
    r = json.loads(line)
    m = r['method']
    if m == 'initialized': continue
    if m == 'initialize': out = {'id': r['id'], 'result': {}}
    elif m == 'account/read': out = {'id': r['id'], 'result': {'account': {'type': 'chatgpt', 'email': 'synthetic@example.test', 'planType': 'pro'}}}
    elif m == 'account/rateLimits/read': out = {'id': r['id'], 'error': {'code': -32601}}
    else: sys.exit(2)
    print(json.dumps(out), flush=True)
    if r['id'] == 3: break
"#,
        );
        let no_account = make_stub(
            "no_account",
            r#"import json, sys
for line in sys.stdin:
    r = json.loads(line)
    m = r['method']
    if m == 'initialized': continue
    if m == 'initialize': out = {}
    elif m == 'account/read': out = {'account': None}
    else: sys.exit(2)
    print(json.dumps({'id': r['id'], 'result': out}), flush=True)
    if r['id'] == 2: break
"#,
        );
        let apikey = make_stub(
            "apikey",
            r#"import json, sys
for line in sys.stdin:
    r = json.loads(line)
    m = r['method']
    if m == 'initialized': continue
    if m == 'initialize': out = {}
    elif m == 'account/read': out = {'account': {'type': 'apiKey'}}
    else: sys.exit(2)
    print(json.dumps({'id': r['id'], 'result': out}), flush=True)
    if r['id'] == 2: break
"#,
        );
        let rl_fail = make_stub(
            "rl_fail",
            r#"import json, sys
for line in sys.stdin:
    r = json.loads(line)
    m = r['method']
    if m == 'initialized': continue
    if m == 'initialize': out = {'id': r['id'], 'result': {}}
    elif m == 'account/read': out = {'id': r['id'], 'result': {'account': {'type': 'chatgpt', 'email': 'synthetic@example.test', 'planType': 'pro'}}}
    elif m == 'account/rateLimits/read': out = {'id': r['id'], 'error': {'code': -32000}}
    else: sys.exit(2)
    print(json.dumps(out), flush=True)
    if r['id'] == 3: break
"#,
        );

        let budget = || Budget {
            cancel: Cancel::default(),
            deadline: Instant::now() + Duration::from_secs(10),
        };
        let tokscale_sample = || Sample {
            account: identity(&[Some("synthetic-tok@example.test")]),
            account_key: None,
            plan: Some("Pro".into()),
            checked_at: 1_798_000_000,
            stale: false,
            windows: vec![Window {
                scope: Some("Weekly".into()),
                duration_minutes: Some(10080),
                used_percent: Some(55.0),
                resets_at: Some(1_798_339_725),
            }],
            banked: None,
            credits: None,
            extra_credits: None,
        };

        let make_cmd = |p: &Path| Command::new(p);

        // 1. Broken exit-127 binary falls through to working candidate.
        let mut acct = None;
        let s = codex::fetch_candidates_with(
            &[broken_127, working.clone()],
            make_cmd,
            &budget(),
            &mut acct,
            |_| panic!("tokscale fallback must not run when candidate 2 succeeds"),
        )
        .expect("candidate 2 should succeed")
        .sample;
        assert!(acct.is_some());
        assert_eq!(s.windows[0].used_percent, Some(19.0));

        // 2. Legacy binary rejecting -s/-a succeeds via bare `app-server`.
        let mut acct = None;
        let s =
            codex::fetch_candidates_with(&[legacy_only], make_cmd, &budget(), &mut acct, |_| {
                panic!("tokscale fallback must not run when legacy retry succeeds")
            })
            .expect("legacy app-server retry should succeed")
            .sample;
        assert!(acct.is_some());
        assert_eq!(s.plan.as_deref(), Some("plus"));
        assert_eq!(s.windows[0].used_percent, Some(7.0));

        // 3. Unsupported (-32601) falls back to tokscale when available.
        let mut acct = None;
        let s = codex::fetch_candidates_with(
            std::slice::from_ref(&old_32601),
            make_cmd,
            &budget(),
            &mut acct,
            |tok_acct| {
                let sample = tokscale_sample();
                *tok_acct = sample.account.clone();
                Some(Ok(sample))
            },
        )
        .expect("tokscale fallback should succeed");
        assert!(acct.is_some());
        assert!(s.keys.is_empty());
        assert_eq!(s.sample.windows[0].used_percent, Some(55.0));

        // 4. Unsupported (-32601) is preserved when tokscale returns MissingCli.
        let mut acct = None;
        let err =
            codex::fetch_candidates_with(&[old_32601], make_cmd, &budget(), &mut acct, |_| {
                Some(Err(Failure::MissingCli))
            })
            .unwrap_err();
        assert_eq!(err, Failure::Unsupported);

        // 5. NoAccount stops immediately without trying candidate 2 or tokscale.
        let mut acct = None;
        let err = codex::fetch_candidates_with(
            &[no_account.clone(), working.clone()],
            make_cmd,
            &budget(),
            &mut acct,
            |_| panic!("tokscale fallback must not run on NoAccount"),
        )
        .unwrap_err();
        assert_eq!(err, Failure::NoAccount);

        // 6. NoSubscription stops immediately without trying candidate 2 or tokscale.
        let mut acct = None;
        let err = codex::fetch_candidates_with(
            &[apikey, working],
            make_cmd,
            &budget(),
            &mut acct,
            |_| panic!("tokscale fallback must not run on NoSubscription"),
        )
        .unwrap_err();
        assert_eq!(err, Failure::NoSubscription);

        // 7. Rate-limit Request error preserves confirmed account identity for stale retention.
        let mut acct = None;
        let err = codex::fetch_candidates_with(
            &[rl_fail, no_account],
            make_cmd,
            &budget(),
            &mut acct,
            |_| panic!("a confirmed request failure must not switch to another source"),
        )
        .unwrap_err();
        assert_eq!(err, Failure::Request);
        assert_eq!(
            acct,
            identity(&[Some("synthetic@example.test"), None, None])
        );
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
        let out = codex::fetch_rpc(&mut rpc, &budget, &mut account).map(|read| read.sample);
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
