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
mod process;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provider {
    Codex,
    Claude,
    Antigravity,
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
    let v = value?.as_str()?.trim();
    if v.is_empty()
        || v.len() > 72
        || !v
            .chars()
            .all(|c| c.is_alphanumeric() || " ._()-".contains(c))
        || ["sk-", "sk_", "ghp_", "gho_", "xox", "github_pat_"]
            .iter()
            .any(|p| v.to_ascii_lowercase().contains(p))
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
        Provider::Antigravity => antigravity::fetch(&budget),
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
        }
    }
    #[test]
    fn claude_uses_provider_windows_and_omits_banked_resets() {
        let s=claude::parse(&json!({"plan":"Max","email":"private@example.test","metrics":[{"label":"Session","used_percent":0},{"label":"Weekly","used_percent":54},{"label":"Opus","used_percent":91,"resets_at":"2026-12-10T05:30:00Z"}],"freshness":{"fetched_at":123,"stale":true}}),None,None).unwrap();
        assert_eq!(s.windows.len(), 3);
        assert_eq!(s.windows[0].duration_minutes, Some(300));
        assert_eq!(s.windows[2].duration_minutes, Some(10080));
        assert!(s.windows[2].resets_at.is_some());
        assert_eq!(s.checked_at, 123);
        assert!(s.stale);
        assert_eq!(s.banked, None);
        assert!(!format!("{s:?}").contains("private@example.test"));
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
assert read('account/read')['params']=={'refreshToken':False}
info={'account':{'type':'chatgpt','email':'synthetic@example.test','planType':'plus'}}
if mode=='none': respond(2,{'account':None})
elif mode=='apikey': respond(2,{'account':{'type':'apiKey'}})
else:
    respond(2,info)
    read('account/rateLimits/read')
    if mode=='old':print(json.dumps({'id':3,'error':{'code':-32601}}),flush=True)
    elif mode=='timeout':time.sleep(20)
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
            ("none", Some(Failure::NoAccount)),
            ("apikey", Some(Failure::NoSubscription)),
            ("old", Some(Failure::Unsupported)),
            ("switch", Some(Failure::AccountChanged)),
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
