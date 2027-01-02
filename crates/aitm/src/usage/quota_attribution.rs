//! Rolling-window local activity breakdown paired alongside provider-reported
//! subscription quota windows across repositories, worktrees (surviving deletion),
//! and folders.
//!
//! Strictly separates two independent facts (Standing Goals #1 & #4):
//! 1. **Provider-reported subscription consumption** (`ReportedSampleSummary` /
//!    `ReportedWindowSummary`) — strictly verbatim from the provider response
//!    (`used_percent`, `remaining_percent`, `status`: measured/stale/elapsed/unavailable,
//!    `resets_at`, `checked_at`, `banked_resets`, `credits`).
//! 2. **Local activity share during the window** (`WindowLocalActivity`) — measured
//!    directly from local logs within `[window_start_ms, window_end_ms]` (filtered to
//!    the provider's client(s), native billing provider, and model scope).
//!
//! Subscription quota consumption is NEVER derived from or multiplied by token counts
//! or estimated costs (`direct_quota_attribution: false`).
mod outlook;
pub use outlook::ResetGap;

use super::{
    events::{self, Record},
    quota_history::cli::MIN_AVERAGE_MINUTES,
    subscriptions::{self, Cancel, Credit, Failure, Provider, Sample, Window},
};
use crate::workspace::{WorkspaceCatalog, WorkspaceLookup};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

pub const NON_GIT_REPO_ID: &str = "__non_git__";
pub const UNKNOWN_FOLDER_REPO_ID: &str = "__unknown_folder__";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributionBasis {
    #[default]
    EstimatedCost,
    Tokens,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WindowFilter {
    #[default]
    All,
    FiveHour,
    Weekly,
    Monthly,
}

impl WindowFilter {
    pub fn matches(self, duration_minutes: Option<i64>) -> bool {
        match self {
            Self::All => true,
            Self::FiveHour => duration_minutes == Some(300),
            Self::Weekly => duration_minutes == Some(10080),
            Self::Monthly => matches!(duration_minutes, Some(40_320..=44_640)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakdownGroup {
    #[default]
    Repo,
    Worktree,
    Folder,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum BasisFallbackReason {
    UnpricedRecords { count: usize },
    ZeroTotalCost,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasisResolution {
    pub requested: AttributionBasis,
    pub effective: AttributionBasis,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<BasisFallbackReason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowBounds {
    pub start_ms: i64,
    pub end_ms: i64,
    pub duration_minutes: i64,
    pub resets_at_sec: Option<i64>,
    pub used_rolling_fallback: bool,
    pub elapsed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ScopeMatchStatus {
    AccountWide,
    ModelScoped { scope_label: String },
    UnmappableScope { scope_label: String },
}

/// Strictly distinguishes provider-reported window states:
/// - `Measured`: provider actively reported a numeric percentage for a live window (including 0.0%).
/// - `Stale`: provider sample is cached/stale (`stale == true` or older than 5 minutes).
/// - `Elapsed`: provider window's `resets_at <= now`.
/// - `Unavailable`: provider omitted `used_percent` or returned null (never conflated with 0.0%).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportedWindowStatus {
    Measured,
    Stale,
    Elapsed,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReportedWindowSummary {
    pub window_key: String,
    pub scope: Option<String>,
    pub duration_minutes: Option<i64>,
    pub used_percent: Option<f64>,
    pub remaining_percent: Option<f64>,
    pub status: ReportedWindowStatus,
    pub resets_at: Option<i64>,
    #[serde(default)]
    pub observed_change: Option<ObservedChange>,
    #[serde(default)]
    pub even_budget: Option<EvenBudget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_gap: Option<ResetGap>,
    #[serde(default)]
    pub scheduled_reset_expiries: Option<ScheduledResetExpiries>,
}

/// One-based references into this sample's original credit list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledResetExpiries {
    before_reset: Vec<usize>,
    at_reset: Vec<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EvenBudget {
    pub seconds_until_reset: i64,
    pub percentage_points_per_hour: f64,
    pub observed_vs_budget: BudgetComparison,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetComparison {
    Below,
    Equal,
    Above,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ObservedChange {
    pub previous_checked_at: i64,
    pub previous_used_percent: f64,
    pub elapsed_seconds: i64,
    pub percentage_points: f64,
    #[serde(default)]
    pub percentage_points_per_hour: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportedCreditSummary {
    pub kind: Option<String>,
    pub expires_at: Option<i64>,
    pub expired: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReportedExtraCreditsSummary {
    pub has_credits: bool,
    pub unlimited: bool,
    pub balance: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReportedSampleSummary {
    pub account_short: Option<String>,
    pub plan: Option<String>,
    pub checked_at: i64,
    pub stale: bool,
    pub windows: Vec<ReportedWindowSummary>,
    pub banked_resets: Option<u64>,
    pub credits: Option<Vec<ReportedCreditSummary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extra_credits: Option<ReportedExtraCreditsSummary>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalActivityStatus {
    Observed,
    NoLocalActivity,
    ScopeUnmappable,
    DurationUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepoBucketKind {
    Repository,
    NonGitFolders,
    UnknownFolder,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorktreeBreakdown {
    pub worktree_id: String,
    pub worktree_name: String,
    /// Local path for Desktop hover tooltip only; omitted from serialized exports/CLI JSON.
    #[serde(skip_serializing, default)]
    pub worktree_root: Option<String>,
    pub is_main_worktree: Option<bool>,
    pub deleted: bool,
    pub last_branch: Option<String>,
    pub local_share_percent: f64,
    pub tokens: i64,
    pub cost_usd: Option<f64>,
    pub messages: i64,
    pub sessions: usize,
    #[serde(skip_serializing, default)]
    pub cwd_hashes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RepoBreakdown {
    pub kind: RepoBucketKind,
    pub repo_id: String,
    pub repo_name: String,
    /// Local repo root for Desktop hover tooltip only; omitted from serialized exports/CLI JSON.
    #[serde(skip_serializing, default)]
    pub repo_root: Option<String>,
    pub remote_url_norm: Option<String>,
    pub local_share_percent: f64,
    pub tokens: i64,
    pub cost_usd: Option<f64>,
    pub messages: i64,
    pub sessions: usize,
    pub deleted_worktrees: usize,
    pub worktrees: Vec<WorktreeBreakdown>,
    #[serde(skip_serializing, default)]
    pub cwd_hashes: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FolderBreakdown {
    pub cwd_hash: Option<String>,
    pub folder_label: String,
    /// Local path for Desktop hover tooltip only; omitted from serialized exports/CLI JSON.
    #[serde(skip_serializing, default)]
    pub cwd: Option<String>,
    pub repo_id: Option<String>,
    pub repo_name: Option<String>,
    pub worktree_name: Option<String>,
    pub is_main_worktree: Option<bool>,
    pub deleted: bool,
    pub last_branch: Option<String>,
    pub local_share_percent: f64,
    pub tokens: i64,
    pub cost_usd: Option<f64>,
    pub messages: i64,
    pub sessions: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LocalWindowTotals {
    pub tokens: i64,
    pub cost_usd: Option<f64>,
    pub messages: i64,
    pub sessions: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowLocalActivity {
    #[serde(skip)]
    pub local_sessions: LocalSessions,
    pub window_key: String,
    pub scope: Option<String>,
    pub duration_minutes: Option<i64>,
    /// Always `false`: providers do not directly attribute quota consumption by repo/folder.
    pub direct_quota_attribution: bool,
    pub status: LocalActivityStatus,
    pub scope_status: ScopeMatchStatus,
    pub bounds: Option<WindowBounds>,
    pub basis: BasisResolution,
    pub local_totals: LocalWindowTotals,
    pub unpriced_records: usize,
    pub undated_excluded_records: usize,
    pub excluded_non_native_records: usize,
    pub repos: Vec<RepoBreakdown>,
    pub folders: Vec<FolderBreakdown>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProviderQuotaReport {
    pub provider: String,
    pub label: String,
    pub reported: ReportedSampleSummary,
    pub local_window_activity: Vec<WindowLocalActivity>,
}

pub fn window_key(window: &Window) -> String {
    format!(
        "{}:{}",
        window.scope.as_deref().unwrap_or("account"),
        window.duration_minutes.unwrap_or(0)
    )
}

pub fn provider_id(provider: Provider) -> &'static str {
    match provider {
        Provider::Codex => "codex",
        Provider::Claude => "claude",
        Provider::Antigravity => "antigravity",
        Provider::Grok => "grok",
        Provider::Copilot => "copilot",
    }
}

pub fn provider_label(provider: Provider) -> &'static str {
    match provider {
        Provider::Codex => "OpenAI · Codex",
        Provider::Claude => "Claude",
        Provider::Antigravity => "Antigravity",
        Provider::Grok => "Grok",
        Provider::Copilot => "GitHub Copilot",
    }
}

pub fn provider_client_ids(provider: Provider) -> &'static [&'static str] {
    match provider {
        Provider::Codex => &["codex"],
        Provider::Claude => &["claude"],
        Provider::Antigravity => &["antigravity", "antigravity-cli", "antigravity-extension"],
        Provider::Grok => &["grok"],
        Provider::Copilot => &["copilot"],
    }
}

pub fn matches_provider_client(provider: Provider, client: &str) -> bool {
    provider_client_ids(provider).contains(&client)
}

/// Match whether a local usage record belongs to a subscription provider's client(s)
/// or shared subscription OAuth transport (e.g. SuperGrok `xai_oauth` used via Hermes).
pub fn matches_provider_record(provider: Provider, client: &str, record_provider: &str) -> bool {
    match provider {
        Provider::Grok => {
            matches_provider_client(provider, client)
                || record_provider.trim().eq_ignore_ascii_case("xai_oauth")
        }
        _ => matches_provider_client(provider, client),
    }
}

pub fn summarize_reported_window(
    window: &Window,
    checked_at: i64,
    sample_stale: bool,
    now_sec: i64,
) -> ReportedWindowSummary {
    let stale = sample_stale || now_sec.saturating_sub(checked_at) > 300;
    let remaining_percent = window.used_percent.map(|u| (100.0 - u).clamp(0.0, 100.0));
    let status = if window.used_percent.is_none() {
        ReportedWindowStatus::Unavailable
    } else if window.resets_at.is_some_and(|ts| ts <= now_sec) {
        ReportedWindowStatus::Elapsed
    } else if stale {
        ReportedWindowStatus::Stale
    } else {
        ReportedWindowStatus::Measured
    };
    ReportedWindowSummary {
        window_key: window_key(window),
        scope: window.scope.clone(),
        duration_minutes: window.duration_minutes,
        used_percent: window.used_percent,
        remaining_percent,
        status,
        resets_at: window.resets_at,
        observed_change: None,
        even_budget: None,
        reset_gap: None,
        scheduled_reset_expiries: None,
    }
}

pub fn summarize_reported_sample(
    sample: &Sample,
    filter: WindowFilter,
    now_sec: i64,
) -> ReportedSampleSummary {
    let stale = sample.stale || now_sec.saturating_sub(sample.checked_at) > 300;
    let windows = sample
        .windows
        .iter()
        .filter(|w| filter.matches(w.duration_minutes))
        .map(|w| summarize_reported_window(w, sample.checked_at, sample.stale, now_sec))
        .collect();
    let credits = sample.credits.as_ref().map(|items| {
        items
            .iter()
            .map(|c: &Credit| ReportedCreditSummary {
                kind: c.kind.clone(),
                expires_at: c.expires_at,
                expired: c.expired || c.expires_at.is_some_and(|ts| ts <= now_sec),
            })
            .collect()
    });
    let extra_credits = sample
        .extra_credits
        .as_ref()
        .map(|ec| ReportedExtraCreditsSummary {
            has_credits: ec.has_credits,
            unlimited: ec.unlimited,
            balance: ec.balance,
        });
    ReportedSampleSummary {
        account_short: sample
            .account
            .as_deref()
            .map(|a| a.chars().take(6).collect()),
        plan: sample.plan.clone(),
        checked_at: sample.checked_at,
        stale,
        windows,
        banked_resets: sample.banked,
        credits,
        extra_credits,
    }
}

/// Pair provider-reported subscription windows with strictly separate observed
/// local activity breakdowns across repositories, worktrees, and folders.
pub fn analyze_provider(
    records: &[Record],
    lookup: &WorkspaceLookup,
    provider: Provider,
    sample: &Sample,
    window_filter: WindowFilter,
    requested_basis: AttributionBasis,
    now_sec: i64,
) -> ProviderQuotaReport {
    let reported = summarize_reported_sample(sample, window_filter, now_sec);
    let local_window_activity = sample
        .windows
        .iter()
        .filter(|w| window_filter.matches(w.duration_minutes))
        .map(|win| {
            analyze_window_local_activity(
                records,
                lookup,
                provider,
                win,
                sample.checked_at,
                sample.stale,
                requested_basis,
                now_sec,
            )
        })
        .collect();
    ProviderQuotaReport {
        provider: provider_id(provider).into(),
        label: provider_label(provider).into(),
        reported,
        local_window_activity,
    }
}

/// Compute strictly local activity share during a single provider quota window.
/// Never multiplies by or fabricates provider quota consumption.
#[allow(clippy::too_many_arguments)]
pub fn analyze_window_local_activity(
    records: &[Record],
    lookup: &WorkspaceLookup,
    provider: Provider,
    window: &Window,
    checked_at: i64,
    stale: bool,
    requested_basis: AttributionBasis,
    now_sec: i64,
) -> WindowLocalActivity {
    let wkey = window_key(window);
    let scope_status = classify_scope(provider, window.scope.as_deref());
    let bounds = compute_window_bounds(
        window.duration_minutes,
        window.resets_at,
        checked_at,
        stale,
        now_sec,
    );

    let empty_totals = LocalWindowTotals {
        tokens: 0,
        cost_usd: None,
        messages: 0,
        sessions: 0,
    };

    if bounds.is_none() {
        return WindowLocalActivity {
            window_key: wkey,
            scope: window.scope.clone(),
            duration_minutes: window.duration_minutes,
            direct_quota_attribution: false,
            status: LocalActivityStatus::DurationUnavailable,
            scope_status,
            bounds: None,
            basis: BasisResolution {
                requested: requested_basis,
                effective: requested_basis,
                fallback_reason: None,
            },
            local_totals: empty_totals,
            local_sessions: LocalSessions::default(),
            unpriced_records: 0,
            undated_excluded_records: 0,
            excluded_non_native_records: 0,
            repos: Vec::new(),
            folders: Vec::new(),
        };
    }

    if matches!(scope_status, ScopeMatchStatus::UnmappableScope { .. }) {
        return WindowLocalActivity {
            window_key: wkey,
            scope: window.scope.clone(),
            duration_minutes: window.duration_minutes,
            direct_quota_attribution: false,
            status: LocalActivityStatus::ScopeUnmappable,
            scope_status,
            bounds,
            basis: BasisResolution {
                requested: requested_basis,
                effective: requested_basis,
                fallback_reason: None,
            },
            local_totals: empty_totals,
            local_sessions: LocalSessions::default(),
            unpriced_records: 0,
            undated_excluded_records: 0,
            excluded_non_native_records: 0,
            repos: Vec::new(),
            folders: Vec::new(),
        };
    }

    let bounds = bounds.unwrap();

    let mut matched: Vec<&Record> = Vec::new();
    let mut undated_excluded_records = 0usize;
    let mut excluded_non_native_records = 0usize;
    let mut unpriced_records = 0usize;
    let mut total_tokens: i64 = 0;
    let mut total_messages: i64 = 0;
    let mut total_cost = 0.0f64;
    let mut any_priced = false;
    let mut all_sessions: HashSet<(&str, &str)> = HashSet::new();

    for rec in records {
        if rec.aggregate || !matches_provider_record(provider, &rec.client, &rec.provider) {
            continue;
        }
        let Some(at_ms) = rec.at else {
            undated_excluded_records += 1;
            continue;
        };
        if at_ms < bounds.start_ms || at_ms > bounds.end_ms {
            continue;
        }
        if !is_native_billing_provider(provider, &rec.provider) {
            excluded_non_native_records += 1;
            continue;
        }
        if !matches_model_scope(provider, &scope_status, &rec.model) {
            continue;
        }
        let toks = record_tokens(rec);
        if toks <= 0 && rec.messages <= 0 {
            continue;
        }
        total_tokens = total_tokens.saturating_add(toks);
        total_messages = total_messages.saturating_add(rec.messages.max(0));
        if let Some(sid) = rec.session.as_deref() {
            all_sessions.insert((rec.client.as_str(), sid));
        }
        let is_fully_priced =
            rec.cost.is_some() && !matches!(rec.price.as_str(), "unpriced" | "partial");
        if is_fully_priced {
            if let Some(c) = rec.cost {
                total_cost += c.max(0.0);
                any_priced = true;
            }
        } else {
            unpriced_records += 1;
            if let Some(c) = rec.cost {
                total_cost += c.max(0.0);
                any_priced = true;
            }
        }
        matched.push(rec);
    }

    let basis = resolve_basis(requested_basis, unpriced_records, total_cost, total_tokens);

    if matched.is_empty() || total_tokens <= 0 {
        return WindowLocalActivity {
            window_key: wkey,
            scope: window.scope.clone(),
            duration_minutes: window.duration_minutes,
            direct_quota_attribution: false,
            status: LocalActivityStatus::NoLocalActivity,
            scope_status,
            bounds: Some(bounds),
            basis,
            local_totals: empty_totals,
            local_sessions: LocalSessions::default(),
            unpriced_records: 0,
            undated_excluded_records,
            excluded_non_native_records,
            repos: Vec::new(),
            folders: Vec::new(),
        };
    }

    let total_weight = match basis.effective {
        AttributionBasis::EstimatedCost => total_cost,
        AttributionBasis::Tokens => total_tokens as f64,
    };

    let mut repo_map: HashMap<String, RepoAcc<'_>> = HashMap::new();
    let mut folder_map: HashMap<Option<String>, FolderAcc<'_>> = HashMap::new();

    let mut local_sessions = session_totals(&matched, lookup);
    local_sessions.partial |= undated_excluded_records > 0 || total_tokens == i64::MAX;
    for rec in matched {
        let weight = match basis.effective {
            AttributionBasis::EstimatedCost => rec.cost.unwrap_or(0.0).max(0.0),
            AttributionBasis::Tokens => record_tokens(rec).max(0) as f64,
        };

        if let Some((entry, branch)) = lookup.resolve_record(rec) {
            let effective_branch = branch.or(entry.last_branch.as_deref());
            if let Some(repo_id) = entry.repo_id.as_deref() {
                let repo_name = lookup
                    .repo_display_name(repo_id)
                    .or(entry.repo_name.as_deref())
                    .unwrap_or(&entry.folder_label)
                    .to_owned();
                let repo = repo_map
                    .entry(repo_id.to_owned())
                    .or_insert_with(|| RepoAcc {
                        kind: RepoBucketKind::Repository,
                        repo_id: repo_id.to_owned(),
                        repo_name: repo_name.clone(),
                        repo_root: entry.repo_root.clone(),
                        remote_url_norm: entry.remote_url_norm.clone(),
                        totals: TotalsAcc::default(),
                        worktrees: HashMap::new(),
                        cwd_hashes: BTreeSet::new(),
                    });
                repo.totals.add(rec, weight);
                repo.cwd_hashes.insert(entry.cwd_hash.clone());

                let wt_id = entry
                    .worktree_id
                    .clone()
                    .unwrap_or_else(|| entry.cwd_hash.clone());
                let wt_name = entry
                    .worktree_name
                    .clone()
                    .unwrap_or_else(|| entry.folder_label.clone());
                let wt = repo
                    .worktrees
                    .entry(wt_id.clone())
                    .or_insert_with(|| WorktreeAcc {
                        worktree_id: wt_id,
                        worktree_name: wt_name,
                        worktree_root: entry
                            .worktree_root
                            .clone()
                            .or_else(|| Some(entry.cwd.clone())),
                        is_main_worktree: entry.is_main_worktree,
                        deleted: entry.deleted,
                        last_branch: effective_branch.map(str::to_owned),
                        totals: TotalsAcc::default(),
                        cwd_hashes: BTreeSet::new(),
                    });
                if wt.last_branch.is_none() {
                    wt.last_branch = effective_branch.map(str::to_owned);
                }
                wt.deleted &= entry.deleted;
                wt.totals.add(rec, weight);
                wt.cwd_hashes.insert(entry.cwd_hash.clone());

                let folder = folder_map
                    .entry(Some(entry.cwd_hash.clone()))
                    .or_insert_with(|| FolderAcc {
                        cwd_hash: Some(entry.cwd_hash.clone()),
                        folder_label: entry.folder_label.clone(),
                        cwd: Some(entry.cwd.clone()),
                        repo_id: Some(repo_id.to_owned()),
                        repo_name: Some(repo_name),
                        worktree_name: entry.worktree_name.clone(),
                        is_main_worktree: entry.is_main_worktree,
                        deleted: entry.deleted,
                        last_branch: effective_branch.map(str::to_owned),
                        totals: TotalsAcc::default(),
                    });
                folder.totals.add(rec, weight);
            } else {
                let repo = repo_map
                    .entry(NON_GIT_REPO_ID.to_owned())
                    .or_insert_with(|| RepoAcc {
                        kind: RepoBucketKind::NonGitFolders,
                        repo_id: NON_GIT_REPO_ID.to_owned(),
                        repo_name: "Non-git folders".into(),
                        repo_root: None,
                        remote_url_norm: None,
                        totals: TotalsAcc::default(),
                        worktrees: HashMap::new(),
                        cwd_hashes: BTreeSet::new(),
                    });
                repo.totals.add(rec, weight);
                repo.cwd_hashes.insert(entry.cwd_hash.clone());

                let child = repo
                    .worktrees
                    .entry(entry.cwd_hash.clone())
                    .or_insert_with(|| WorktreeAcc {
                        worktree_id: entry.cwd_hash.clone(),
                        worktree_name: entry.folder_label.clone(),
                        worktree_root: Some(entry.cwd.clone()),
                        is_main_worktree: None,
                        deleted: entry.deleted,
                        last_branch: effective_branch.map(str::to_owned),
                        totals: TotalsAcc::default(),
                        cwd_hashes: BTreeSet::new(),
                    });
                child.totals.add(rec, weight);
                child.cwd_hashes.insert(entry.cwd_hash.clone());

                let folder = folder_map
                    .entry(Some(entry.cwd_hash.clone()))
                    .or_insert_with(|| FolderAcc {
                        cwd_hash: Some(entry.cwd_hash.clone()),
                        folder_label: entry.folder_label.clone(),
                        cwd: Some(entry.cwd.clone()),
                        repo_id: None,
                        repo_name: None,
                        worktree_name: None,
                        is_main_worktree: None,
                        deleted: entry.deleted,
                        last_branch: effective_branch.map(str::to_owned),
                        totals: TotalsAcc::default(),
                    });
                folder.totals.add(rec, weight);
            }
        } else if let Some((hash, label)) = rec.project.as_ref() {
            let repo = repo_map
                .entry(NON_GIT_REPO_ID.to_owned())
                .or_insert_with(|| RepoAcc {
                    kind: RepoBucketKind::NonGitFolders,
                    repo_id: NON_GIT_REPO_ID.to_owned(),
                    repo_name: "Non-git folders".into(),
                    repo_root: None,
                    remote_url_norm: None,
                    totals: TotalsAcc::default(),
                    worktrees: HashMap::new(),
                    cwd_hashes: BTreeSet::new(),
                });
            repo.totals.add(rec, weight);
            repo.cwd_hashes.insert(hash.clone());

            let child = repo
                .worktrees
                .entry(hash.clone())
                .or_insert_with(|| WorktreeAcc {
                    worktree_id: hash.clone(),
                    worktree_name: label.clone(),
                    worktree_root: None,
                    is_main_worktree: None,
                    deleted: false,
                    last_branch: None,
                    totals: TotalsAcc::default(),
                    cwd_hashes: BTreeSet::new(),
                });
            child.totals.add(rec, weight);
            child.cwd_hashes.insert(hash.clone());

            let folder = folder_map
                .entry(Some(hash.clone()))
                .or_insert_with(|| FolderAcc {
                    cwd_hash: Some(hash.clone()),
                    folder_label: label.clone(),
                    cwd: None,
                    repo_id: None,
                    repo_name: None,
                    worktree_name: None,
                    is_main_worktree: None,
                    deleted: false,
                    last_branch: None,
                    totals: TotalsAcc::default(),
                });
            folder.totals.add(rec, weight);
        } else {
            let repo = repo_map
                .entry(UNKNOWN_FOLDER_REPO_ID.to_owned())
                .or_insert_with(|| RepoAcc {
                    kind: RepoBucketKind::UnknownFolder,
                    repo_id: UNKNOWN_FOLDER_REPO_ID.to_owned(),
                    repo_name: "Unknown folder".into(),
                    repo_root: None,
                    remote_url_norm: None,
                    totals: TotalsAcc::default(),
                    worktrees: HashMap::new(),
                    cwd_hashes: BTreeSet::new(),
                });
            repo.totals.add(rec, weight);

            let folder = folder_map.entry(None).or_insert_with(|| FolderAcc {
                cwd_hash: None,
                folder_label: "Unknown folder".into(),
                cwd: None,
                repo_id: None,
                repo_name: None,
                worktree_name: None,
                is_main_worktree: None,
                deleted: false,
                last_branch: None,
                totals: TotalsAcc::default(),
            });
            folder.totals.add(rec, weight);
        }
    }

    let share_pct = |weight: f64| -> f64 {
        if total_weight > 0.0 {
            ((weight / total_weight) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        }
    };

    let mut repos: Vec<RepoBreakdown> = repo_map
        .into_values()
        .map(|acc| {
            let mut worktrees: Vec<WorktreeBreakdown> = acc
                .worktrees
                .into_values()
                .map(|w| WorktreeBreakdown {
                    worktree_id: w.worktree_id,
                    worktree_name: w.worktree_name,
                    worktree_root: w.worktree_root,
                    is_main_worktree: w.is_main_worktree,
                    deleted: w.deleted,
                    last_branch: w.last_branch,
                    local_share_percent: share_pct(w.totals.weight),
                    tokens: w.totals.tokens,
                    cost_usd: w.totals.cost_usd(),
                    messages: w.totals.messages,
                    sessions: w.totals.sessions.len(),
                    cwd_hashes: w.cwd_hashes.into_iter().collect(),
                })
                .collect();
            worktrees.sort_by(|a, b| {
                b.local_share_percent
                    .total_cmp(&a.local_share_percent)
                    .then_with(|| b.tokens.cmp(&a.tokens))
                    .then_with(|| a.worktree_name.cmp(&b.worktree_name))
            });
            let deleted_worktrees = worktrees.iter().filter(|w| w.deleted).count();
            RepoBreakdown {
                kind: acc.kind,
                repo_id: acc.repo_id,
                repo_name: acc.repo_name,
                repo_root: acc.repo_root,
                remote_url_norm: acc.remote_url_norm,
                local_share_percent: share_pct(acc.totals.weight),
                tokens: acc.totals.tokens,
                cost_usd: acc.totals.cost_usd(),
                messages: acc.totals.messages,
                sessions: acc.totals.sessions.len(),
                deleted_worktrees,
                worktrees,
                cwd_hashes: acc.cwd_hashes.into_iter().collect(),
            }
        })
        .collect();
    repos.sort_by(|a, b| {
        let bucket_rank = |k: RepoBucketKind| match k {
            RepoBucketKind::Repository => 0u8,
            RepoBucketKind::NonGitFolders => 1u8,
            RepoBucketKind::UnknownFolder => 2u8,
        };
        bucket_rank(a.kind)
            .cmp(&bucket_rank(b.kind))
            .then_with(|| b.local_share_percent.total_cmp(&a.local_share_percent))
            .then_with(|| b.tokens.cmp(&a.tokens))
            .then_with(|| a.repo_name.cmp(&b.repo_name))
    });

    let mut folders: Vec<FolderBreakdown> = folder_map
        .into_values()
        .map(|f| FolderBreakdown {
            cwd_hash: f.cwd_hash,
            folder_label: f.folder_label,
            cwd: f.cwd,
            repo_id: f.repo_id,
            repo_name: f.repo_name,
            worktree_name: f.worktree_name,
            is_main_worktree: f.is_main_worktree,
            deleted: f.deleted,
            last_branch: f.last_branch,
            local_share_percent: share_pct(f.totals.weight),
            tokens: f.totals.tokens,
            cost_usd: f.totals.cost_usd(),
            messages: f.totals.messages,
            sessions: f.totals.sessions.len(),
        })
        .collect();
    folders.sort_by(|a, b| {
        a.cwd_hash
            .is_none()
            .cmp(&b.cwd_hash.is_none())
            .then_with(|| b.local_share_percent.total_cmp(&a.local_share_percent))
            .then_with(|| b.tokens.cmp(&a.tokens))
            .then_with(|| a.folder_label.cmp(&b.folder_label))
    });

    WindowLocalActivity {
        window_key: wkey,
        scope: window.scope.clone(),
        duration_minutes: window.duration_minutes,
        direct_quota_attribution: false,
        status: LocalActivityStatus::Observed,
        scope_status,
        bounds: Some(bounds),
        basis,
        local_sessions,
        local_totals: LocalWindowTotals {
            tokens: total_tokens,
            cost_usd: any_priced.then_some(total_cost),
            messages: total_messages,
            sessions: all_sessions.len(),
        },
        unpriced_records,
        undated_excluded_records,
        excluded_non_native_records,
        repos,
        folders,
    }
}

/// Desktop-only projection. The offline parser deduplicates provider response
/// IDs before producing records. Equal projected amounts/times are *not* IDs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LocalSessions {
    pub rows: Vec<SessionTokens>,
    pub partial: bool,
    pub components: Option<[i64; 3]>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct SessionTokens {
    pub client: String,
    pub id: String,
    pub tokens: i64,
    pub project_hash: Option<String>,
    pub linkable: bool,
}
impl SessionTokens {
    pub fn matches(&self, session: &crate::Session) -> bool {
        self.linkable
            && session.id == self.id
            && crate::monitor_clients::source(&self.client) == Some(session.source.as_str())
            && self.project_hash.as_ref().is_none_or(|hash| {
                session
                    .local
                    .as_ref()
                    .and_then(|d| d.project.as_deref())
                    .and_then(crate::workspace::normalize_path)
                    .is_some_and(|path| crate::workspace::cwd_hash(&path) == *hash)
            })
    }
}
fn session_totals(records: &[&Record], lookup: &WorkspaceLookup) -> LocalSessions {
    use crate::tool_calls::{SessionIdentifier, session_identifier};
    let mut map = HashMap::new();
    let mut components = Some([0i64; 3]);
    let mut partial = false;
    for &r in records {
        // Keep the legacy local total, but an unknown billing route cannot
        // establish that this individual session used the selected provider.
        if r.provider.trim().is_empty() || r.provider.eq_ignore_ascii_case("unknown") {
            partial = true;
            components = None;
            continue;
        }
        let counts = [r.input, r.cache_read, r.output];
        if counts.iter().any(|n| *n < 0)
            || r.cache_write < 0
            || r.reasoning.is_some_and(|n| n < 0)
            || record_tokens(r) == i64::MAX
            || r.unknown_requests
        {
            partial = true;
        }
        // Same coverage rule as dashboard/component comparison. Never turn
        // omitted counters into measured zero or subtract a cache read twice.
        let codex = r.client == "codex";
        if !super::dashboard::has_cache_split(r)
            || r.cache_read <= 0
            || !(r.input > 0 || codex && r.cache_read > 0)
            || !(r.output > 0 || codex && r.reasoning.is_some_and(|n| n > 0))
        {
            components = None;
        }
        if let Some(v) = &mut components {
            for (sum, value) in v.iter_mut().zip(counts) {
                *sum = sum.saturating_add(value);
            }
        }
        let Some(id) = r
            .session
            .as_deref()
            .filter(|s| !s.is_empty() && *s != "unknown")
        else {
            continue;
        };
        let Some(source) = crate::monitor_clients::source(&r.client) else {
            continue;
        };
        if !matches!(
            session_identifier(source, id, true),
            SessionIdentifier::SessionId(Some(_))
        ) {
            continue;
        }
        let resolved = lookup.resolve_record(r).map(|v| v.0);
        let raw = r.project.as_ref().map(|v| &v.0);
        let consistent = resolved.is_none_or(|e| {
            !e.deleted
                && raw.is_none_or(|h| {
                    h == &e.cwd_hash
                        || (r.client == "claude" && e.claude_slug_hash.as_ref() == Some(h))
                })
        });
        let project = resolved.map(|e| &e.cwd_hash).or(raw);
        let row = map
            .entry((r.client.as_str(), id))
            .or_insert_with(|| SessionTokens {
                client: r.client.clone(),
                id: id.to_owned(),
                tokens: 0,
                project_hash: project.cloned(),
                linkable: true,
            });
        row.linkable &= consistent && row.project_hash.as_ref() == project;
        row.tokens = row.tokens.saturating_add(record_tokens(r));
    }
    let mut rows: Vec<_> = map.into_values().filter(|r| r.tokens > 0).collect();
    rows.sort_unstable_by(|a, b| {
        b.tokens
            .cmp(&a.tokens)
            .then_with(|| a.client.cmp(&b.client))
            .then_with(|| a.id.cmp(&b.id))
    });
    rows.truncate(3);
    LocalSessions {
        rows,
        partial,
        components,
    }
}

#[derive(Default)]
struct TotalsAcc<'a> {
    weight: f64,
    tokens: i64,
    cost: f64,
    any_priced: bool,
    messages: i64,
    sessions: HashSet<(&'a str, &'a str)>,
}

impl<'a> TotalsAcc<'a> {
    fn add(&mut self, rec: &'a Record, weight: f64) {
        self.weight += weight;
        self.tokens = self.tokens.saturating_add(record_tokens(rec));
        self.messages = self.messages.saturating_add(rec.messages.max(0));
        if let Some(c) = rec.cost {
            self.cost += c.max(0.0);
            self.any_priced = true;
        }
        if let Some(s) = rec.session.as_deref() {
            self.sessions.insert((rec.client.as_str(), s));
        }
    }

    fn cost_usd(&self) -> Option<f64> {
        self.any_priced.then_some(self.cost)
    }
}

struct RepoAcc<'a> {
    kind: RepoBucketKind,
    repo_id: String,
    repo_name: String,
    repo_root: Option<String>,
    remote_url_norm: Option<String>,
    totals: TotalsAcc<'a>,
    worktrees: HashMap<String, WorktreeAcc<'a>>,
    cwd_hashes: BTreeSet<String>,
}

struct WorktreeAcc<'a> {
    worktree_id: String,
    worktree_name: String,
    worktree_root: Option<String>,
    is_main_worktree: Option<bool>,
    deleted: bool,
    last_branch: Option<String>,
    totals: TotalsAcc<'a>,
    cwd_hashes: BTreeSet<String>,
}

struct FolderAcc<'a> {
    cwd_hash: Option<String>,
    folder_label: String,
    cwd: Option<String>,
    repo_id: Option<String>,
    repo_name: Option<String>,
    worktree_name: Option<String>,
    is_main_worktree: Option<bool>,
    deleted: bool,
    last_branch: Option<String>,
    totals: TotalsAcc<'a>,
}

fn record_tokens(rec: &Record) -> i64 {
    rec.input
        .saturating_add(rec.output)
        .saturating_add(rec.cache_read)
        .saturating_add(rec.cache_write)
        .saturating_add(rec.reasoning.unwrap_or(0))
}

fn resolve_basis(
    requested: AttributionBasis,
    unpriced_records: usize,
    total_cost: f64,
    total_tokens: i64,
) -> BasisResolution {
    match requested {
        AttributionBasis::Tokens => BasisResolution {
            requested,
            effective: AttributionBasis::Tokens,
            fallback_reason: None,
        },
        AttributionBasis::EstimatedCost => {
            if unpriced_records > 0 {
                BasisResolution {
                    requested,
                    effective: AttributionBasis::Tokens,
                    fallback_reason: Some(BasisFallbackReason::UnpricedRecords {
                        count: unpriced_records,
                    }),
                }
            } else if total_cost <= 0.0 && total_tokens > 0 {
                BasisResolution {
                    requested,
                    effective: AttributionBasis::Tokens,
                    fallback_reason: Some(BasisFallbackReason::ZeroTotalCost),
                }
            } else {
                BasisResolution {
                    requested,
                    effective: AttributionBasis::EstimatedCost,
                    fallback_reason: None,
                }
            }
        }
    }
}

fn compute_window_bounds(
    duration_minutes: Option<i64>,
    resets_at: Option<i64>,
    checked_at: i64,
    stale: bool,
    now_sec: i64,
) -> Option<WindowBounds> {
    let duration_minutes = duration_minutes.filter(|&m| m > 0)?;
    let duration_ms = duration_minutes.checked_mul(60_000)?;
    match resets_at {
        Some(reset) => {
            let elapsed = reset <= now_sec;
            let start_ms = reset.saturating_mul(1000).saturating_sub(duration_ms);
            let upper_sec = if reset <= checked_at {
                reset
            } else if stale {
                checked_at
            } else {
                checked_at.max(now_sec.min(reset))
            };
            // Reset belongs to the next cycle, including the first millisecond.
            let end_ms = upper_sec
                .min(now_sec)
                .saturating_mul(1000)
                .saturating_add(999)
                .min(reset.saturating_mul(1000).saturating_sub(1));
            Some(WindowBounds {
                start_ms,
                end_ms: end_ms.max(start_ms),
                duration_minutes,
                resets_at_sec: Some(reset),
                used_rolling_fallback: false,
                elapsed,
            })
        }
        None => {
            let anchor = if stale {
                checked_at
            } else {
                checked_at.max(now_sec)
            };
            let end_ms = anchor.saturating_mul(1000).saturating_add(999);
            let start_ms = end_ms.saturating_sub(duration_ms);
            Some(WindowBounds {
                start_ms,
                end_ms,
                duration_minutes,
                resets_at_sec: None,
                used_rolling_fallback: true,
                elapsed: false,
            })
        }
    }
}

fn is_native_billing_provider(provider: Provider, record_provider: &str) -> bool {
    let p = record_provider.trim().to_ascii_lowercase();
    match provider {
        Provider::Codex => matches!(p.as_str(), "openai" | "unknown" | ""),
        Provider::Claude => matches!(p.as_str(), "anthropic" | "unknown" | ""),
        // Antigravity bills Gemini, Claude, and GPT models through the Antigravity
        // subscription; client isolation (`antigravity*`) prevents cross-client mixing.
        Provider::Antigravity => matches!(
            p.as_str(),
            "antigravity" | "google" | "anthropic" | "openai" | "unknown" | ""
        ),
        // Grok / SuperGrok covers native `grok` CLI records and shared `xai_oauth` sessions.
        Provider::Grok => matches!(p.as_str(), "xai" | "xai_oauth" | "x-ai" | "unknown" | ""),
        // GitHub Copilot bills multiple upstream model families under the Copilot client.
        Provider::Copilot => matches!(
            p.as_str(),
            "github"
                | "github-copilot"
                | "copilot"
                | "openai"
                | "anthropic"
                | "google"
                | "xai"
                | "unknown"
                | ""
        ),
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct AntigravityScopeSpec {
    gemini_any: bool,
    gemini_pro: bool,
    gemini_flash: bool,
    gemini_neon: bool,
    gemini_carbon: bool,
    gemini_hydrogen: bool,
    gemini_argon: bool,
    orchestrator: bool,
    claude_any: bool,
    claude_opus: bool,
    claude_sonnet: bool,
    claude_haiku: bool,
    gpt_any: bool,
}

impl AntigravityScopeSpec {
    fn any(self) -> bool {
        self.gemini_any
            || self.gemini_pro
            || self.gemini_flash
            || self.gemini_neon
            || self.gemini_carbon
            || self.gemini_hydrogen
            || self.gemini_argon
            || self.orchestrator
            || self.claude_any
            || self.claude_opus
            || self.claude_sonnet
            || self.claude_haiku
            || self.gpt_any
    }

    fn matches(self, model_norm: &str) -> bool {
        let is_gemini_family = model_norm.contains("gemini") || model_norm.contains("orchestrator");
        if (self.gemini_any && is_gemini_family)
            || (self.gemini_pro && model_norm.contains("gemini") && model_norm.contains("pro"))
            || (self.gemini_flash && model_norm.contains("gemini") && model_norm.contains("flash"))
            || (self.gemini_neon && is_gemini_family && model_norm.contains("neon"))
            || (self.gemini_carbon && is_gemini_family && model_norm.contains("carbon"))
            || (self.gemini_hydrogen && is_gemini_family && model_norm.contains("hydrogen"))
            || (self.gemini_argon && is_gemini_family && model_norm.contains("argon"))
            || (self.orchestrator && model_norm.contains("orchestrator"))
        {
            return true;
        }
        if (self.claude_any
            && (model_norm.contains("claude")
                || model_norm.contains("opus")
                || model_norm.contains("sonnet")
                || model_norm.contains("haiku")))
            || (self.claude_opus && model_norm.contains("opus"))
            || (self.claude_sonnet && model_norm.contains("sonnet"))
            || (self.claude_haiku && model_norm.contains("haiku"))
        {
            return true;
        }
        if self.gpt_any
            && (model_norm.contains("gpt")
                || model_norm.contains("openai")
                || model_norm.contains("codex")
                || model_norm.starts_with("o1")
                || model_norm.starts_with("o3")
                || model_norm.starts_with("o4"))
        {
            return true;
        }
        false
    }
}

fn parse_antigravity_scope(raw: &str) -> Option<AntigravityScopeSpec> {
    let tokens: Vec<String> = raw
        .to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();
    if tokens.is_empty() {
        return None;
    }

    let has = |needle: &str| tokens.iter().any(|t| t == needle);
    let has_gemini = has("gemini");
    let has_pro = has("pro");
    let has_flash = has("flash");
    let has_neon = has("neon");
    let has_carbon = has("carbon");
    let has_hydrogen = has("hydrogen");
    let has_argon = has("argon");
    let has_orchestrator = has("orchestrator");
    let has_claude = has("claude");
    let has_opus = has("opus");
    let has_sonnet = has("sonnet");
    let has_haiku = has("haiku");
    let has_gpt =
        has("gpt") || has("openai") || has("codex") || has("o1") || has("o3") || has("o4");

    // Reject groups containing unrecognized non-filler words (e.g. "Partner", "Image",
    // "Experimental") so we never silently mis-attribute an unmappable group.
    const FILLERS: &[&str] = &[
        "models",
        "model",
        "group",
        "quota",
        "limit",
        "tier",
        "oss",
        "xhigh",
        "high",
        "low",
        "medium",
        "thinking",
        "and",
        "or",
        "plus",
        "antigravity",
        "google",
        "anthropic",
        "gemini",
        "pro",
        "flash",
        "neon",
        "carbon",
        "hydrogen",
        "argon",
        "orchestrator",
        "claude",
        "opus",
        "sonnet",
        "haiku",
        "gpt",
        "openai",
        "codex",
        "o1",
        "o3",
        "o4",
    ];
    let has_unknown_word = tokens
        .iter()
        .any(|t| !t.chars().all(|c| c.is_ascii_digit()) && !FILLERS.contains(&t.as_str()));
    if has_unknown_word {
        return None;
    }

    let mut spec = AntigravityScopeSpec::default();
    let sub_count = usize::from(has_pro)
        + usize::from(has_flash)
        + usize::from(has_neon)
        + usize::from(has_carbon)
        + usize::from(has_hydrogen)
        + usize::from(has_argon);
    if has_orchestrator && !has_gemini && sub_count == 0 {
        spec.orchestrator = true;
    } else if has_gemini || has_orchestrator || sub_count > 0 {
        if sub_count == 1 {
            spec.gemini_pro = has_pro;
            spec.gemini_flash = has_flash;
            spec.gemini_neon = has_neon;
            spec.gemini_carbon = has_carbon;
            spec.gemini_hydrogen = has_hydrogen;
            spec.gemini_argon = has_argon;
        } else {
            spec.gemini_any = true;
        }
    }
    if has_claude || has_opus || has_sonnet || has_haiku {
        if has_opus && !has_sonnet && !has_haiku && !has_claude {
            spec.claude_opus = true;
        } else if has_sonnet && !has_opus && !has_haiku && !has_claude {
            spec.claude_sonnet = true;
        } else if has_haiku && !has_opus && !has_sonnet && !has_claude {
            spec.claude_haiku = true;
        } else if has_claude && (has_opus ^ has_sonnet ^ has_haiku) && !(has_opus && has_sonnet) {
            spec.claude_opus = has_opus;
            spec.claude_sonnet = has_sonnet;
            spec.claude_haiku = has_haiku;
        } else {
            spec.claude_any = true;
        }
    }
    if has_gpt {
        spec.gpt_any = true;
    }

    spec.any().then_some(spec)
}

fn classify_scope(provider: Provider, scope: Option<&str>) -> ScopeMatchStatus {
    let Some(raw) = scope.map(str::trim).filter(|s| !s.is_empty()) else {
        return ScopeMatchStatus::AccountWide;
    };
    let lower = raw.to_ascii_lowercase();
    match provider {
        Provider::Codex => {
            if matches!(
                lower.as_str(),
                "codex"
                    | "default"
                    | "all"
                    | "all-models"
                    | "all_models"
                    | "all models"
                    | "chatgpt"
            ) {
                ScopeMatchStatus::AccountWide
            } else if lower.contains("gpt")
                || lower.contains("codex")
                || lower.contains("spark")
                || lower.starts_with("o1")
                || lower.starts_with("o3")
                || lower.starts_with("o4")
            {
                ScopeMatchStatus::ModelScoped {
                    scope_label: raw.to_owned(),
                }
            } else {
                ScopeMatchStatus::UnmappableScope {
                    scope_label: raw.to_owned(),
                }
            }
        }
        Provider::Claude => {
            if matches!(
                lower.as_str(),
                "session"
                    | "weekly"
                    | "all"
                    | "all models"
                    | "all-models"
                    | "all_models"
                    | "default"
                    | "claude"
            ) {
                ScopeMatchStatus::AccountWide
            } else if lower.contains("opus")
                || lower.contains("sonnet")
                || lower.contains("haiku")
                || lower.starts_with("claude-")
            {
                ScopeMatchStatus::ModelScoped {
                    scope_label: raw.to_owned(),
                }
            } else {
                ScopeMatchStatus::UnmappableScope {
                    scope_label: raw.to_owned(),
                }
            }
        }
        Provider::Antigravity => {
            if matches!(
                lower.as_str(),
                "all" | "all models" | "all-models" | "all_models" | "default" | "antigravity"
            ) {
                ScopeMatchStatus::AccountWide
            } else if parse_antigravity_scope(raw).is_some() {
                ScopeMatchStatus::ModelScoped {
                    scope_label: raw.to_owned(),
                }
            } else {
                ScopeMatchStatus::UnmappableScope {
                    scope_label: raw.to_owned(),
                }
            }
        }
        Provider::Grok => {
            if matches!(
                lower.as_str(),
                "all"
                    | "all models"
                    | "all-models"
                    | "all_models"
                    | "default"
                    | "weekly"
                    | "week"
                    | "monthly"
                    | "month"
                    | "5h"
                    | "session"
                    | "daily"
                    | "credits"
                    | "grok"
            ) {
                ScopeMatchStatus::AccountWide
            } else if lower.contains("grok") {
                ScopeMatchStatus::ModelScoped {
                    scope_label: raw.to_owned(),
                }
            } else {
                ScopeMatchStatus::UnmappableScope {
                    scope_label: raw.to_owned(),
                }
            }
        }
        Provider::Copilot => {
            if matches!(
                lower.as_str(),
                "all"
                    | "all models"
                    | "all-models"
                    | "all_models"
                    | "default"
                    | "monthly"
                    | "month"
                    | "copilot"
            ) {
                ScopeMatchStatus::AccountWide
            } else {
                // Named Copilot buckets ("Chat", "Completions", "Premium") do not have
                // an authoritative mapping from local token logs; report truthfully.
                ScopeMatchStatus::UnmappableScope {
                    scope_label: raw.to_owned(),
                }
            }
        }
    }
}

fn matches_model_scope(provider: Provider, scope: &ScopeMatchStatus, model: &str) -> bool {
    let ScopeMatchStatus::ModelScoped { scope_label } = scope else {
        return true;
    };
    let model_norm = normalize_model_token(model);
    let scope_norm = normalize_model_token(scope_label);
    match provider {
        Provider::Claude => {
            for family in ["opus", "sonnet", "haiku"] {
                if scope_norm == family {
                    return model_norm.contains(family);
                }
            }
            model_norm == scope_norm
                || model_norm.starts_with(&format!("{scope_norm}-"))
                || model_norm.contains(&scope_norm)
        }
        Provider::Codex => {
            model_norm == scope_norm
                || model_norm.starts_with(&format!("{scope_norm}-"))
                || model_norm.starts_with(&format!("{scope_norm}."))
        }
        Provider::Antigravity => {
            parse_antigravity_scope(scope_label).is_some_and(|spec| spec.matches(&model_norm))
        }
        Provider::Grok => {
            model_norm == scope_norm
                || model_norm.starts_with(&format!("{scope_norm}-"))
                || model_norm.contains(&scope_norm)
        }
        Provider::Copilot => {
            model_norm == scope_norm || model_norm.starts_with(&format!("{scope_norm}-"))
        }
    }
}

fn normalize_model_token(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    let stripped = lower.rsplit('/').next().unwrap_or(&lower);
    stripped.replace([' ', '_'], "-")
}

// ── CLI command: `aitm usage subscriptions` ──

#[derive(Serialize)]
struct CliSubscriptionsDocument {
    version: u8,
    collected_at_ms: Option<i64>,
    local_fallback: bool,
    status: super::Status,
    window_filter: WindowFilter,
    group: BreakdownGroup,
    requested_basis: AttributionBasis,
    providers: Vec<CliProviderSection>,
}

#[derive(Serialize)]
struct CliProviderSection {
    provider: String,
    label: String,
    failure: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_failed_at: Option<i64>,
    reported: Option<CliReported>,
    local_window_activity: Option<Vec<CliWindowActivity>>,
}

#[derive(Serialize)]
struct CliReported {
    #[serde(flatten)]
    sample: ReportedSampleSummary,
    #[serde(flatten)]
    banked_expiries: Option<BankedExpiries>,
    #[serde(skip)]
    verified_windows: Vec<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit_outlook: Option<outlook::LimitOutlook>,
}

#[derive(Serialize)]
struct BankedExpiries {
    next_banked_expiry: NextBankedExpiry,
    banked_resets_expiring_next_24h: Option<usize>,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum NextBankedExpiry {
    Upcoming {
        expires_at: i64,
        count: usize,
        credit_numbers: Vec<usize>,
    },
    None,
    Unavailable,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Snapshot {
    Ready,
    Previous,
    Unavailable,
}

#[derive(Clone, Copy, Serialize)]
struct LocalCollection {
    status: super::Status,
    collected_at_ms: Option<i64>,
    snapshot: Snapshot,
}

impl LocalCollection {
    fn new(status: super::Status, collected_at_ms: Option<i64>) -> Self {
        use super::Status;
        let snapshot = match (status, collected_at_ms) {
            (Status::Ready, Some(_)) => Snapshot::Ready,
            (Status::Scanning | Status::Failed, Some(_)) => Snapshot::Previous,
            _ => Snapshot::Unavailable,
        };
        Self {
            status,
            collected_at_ms,
            snapshot,
        }
    }

    fn describe(self, zone: chrono_tz::Tz) -> String {
        use super::Status;
        let state = match self.status {
            Status::Ready => "ready",
            Status::Scanning => "refresh in progress",
            Status::Failed => "refresh failed",
            Status::Disabled => "disabled",
            Status::Unavailable => "unavailable",
        };
        let time = local_time(self.collected_at_ms.map(|ms| ms.div_euclid(1000)), zone);
        let source = match self.snapshot {
            Snapshot::Ready => "last successful collection",
            Snapshot::Previous => "cached previous snapshot collected",
            Snapshot::Unavailable => "no usable snapshot",
        };
        let action = match self.status {
            Status::Scanning => ". Wait for collection to finish.",
            Status::Disabled => {
                ". Enable usage collection (AITM_TOKSCALE=1) and restart the collector."
            }
            Status::Unavailable => {
                ". Restore the Tokscale and aitm-usage-events helpers and restart the collector."
            }
            Status::Failed => ". Retry with --refresh --wait 30.",
            Status::Ready if self.snapshot == Snapshot::Unavailable => {
                ". Retry with --refresh --wait 30."
            }
            Status::Ready => "",
        };
        let timestamp = match (self.snapshot, time) {
            (Snapshot::Unavailable, _) => String::new(),
            (_, Some(time)) => format!(" {time}"),
            (_, None) => " at an unknown time".into(),
        };
        format!("{state}, {source}{timestamp}{action}")
    }
}

// The shared analyzer is also used by Desktop. Only the CLI knows whether
// its input came from a successful scan or an unavailable collector.
#[derive(Serialize)]
struct CliWindowActivity {
    collection: LocalCollection,
    window_key: String,
    scope: Option<String>,
    duration_minutes: Option<i64>,
    direct_quota_attribution: bool,
    status: CliActivityStatus,
    scope_status: ScopeMatchStatus,
    bounds: Option<WindowBounds>,
    basis: BasisResolution,
    local_totals: Option<LocalWindowTotals>,
    unpriced_records: Option<usize>,
    undated_excluded_records: Option<usize>,
    excluded_non_native_records: Option<usize>,
    repos: Vec<RepoBreakdown>,
    folders: Vec<FolderBreakdown>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum CliActivityStatus {
    CollectionUnavailable,
    SnapshotBeforeWindow,
    #[serde(untagged)]
    Analyzed(LocalActivityStatus),
}

impl CliWindowActivity {
    fn new(collection: LocalCollection, act: WindowLocalActivity) -> Self {
        let mappable = matches!(
            act.status,
            LocalActivityStatus::Observed | LocalActivityStatus::NoLocalActivity
        );
        let status = if mappable && collection.snapshot == Snapshot::Unavailable {
            CliActivityStatus::CollectionUnavailable
        } else if mappable
            && let (Some(at), Some(bounds)) = (collection.collected_at_ms, &act.bounds)
            && at < bounds.start_ms
        {
            CliActivityStatus::SnapshotBeforeWindow
        } else {
            CliActivityStatus::Analyzed(act.status)
        };
        let measured = mappable && matches!(status, CliActivityStatus::Analyzed(_));
        Self {
            collection,
            window_key: act.window_key,
            scope: act.scope,
            duration_minutes: act.duration_minutes,
            direct_quota_attribution: act.direct_quota_attribution,
            status,
            scope_status: act.scope_status,
            bounds: act.bounds,
            basis: act.basis,
            local_totals: measured.then_some(act.local_totals),
            unpriced_records: measured.then_some(act.unpriced_records),
            undated_excluded_records: measured.then_some(act.undated_excluded_records),
            excluded_non_native_records: measured.then_some(act.excluded_non_native_records),
            repos: if measured { act.repos } else { Vec::new() },
            folders: if measured { act.folders } else { Vec::new() },
        }
    }
}

fn failure_code(f: Failure) -> &'static str {
    match f {
        Failure::MissingCli => "missing_cli",
        Failure::Unsupported => "unsupported",
        Failure::NoAccount => "no_account",
        Failure::NoSubscription => "no_subscription",
        Failure::Unavailable => "unavailable",
        Failure::ServerUnavailable => "server_unavailable",
        Failure::Request => "request",
        Failure::Timeout => "timeout",
        Failure::Cancelled => "cancelled",
        Failure::AccountChanged => "account_changed",
    }
}

pub fn print_subscriptions_report(mut args: impl Iterator<Item = String>) -> anyhow::Result<()> {
    use anyhow::{Context, bail, ensure};

    let mut providers = Provider::ALL.to_vec();
    let mut provider_set = false;
    let mut window_filter = WindowFilter::All;
    let mut group = BreakdownGroup::Repo;
    let mut basis = AttributionBasis::EstimatedCost;
    let mut refresh = false;
    let mut wait: Option<Duration> = None;
    let mut json_output = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!(
                    "Usage: aitm usage subscriptions [--provider codex|claude|antigravity|agy|grok|copilot|all] [--window 5h|weekly|all] [--by repo|worktree|folder] [--basis cost|tokens] [--refresh [--wait SECONDS]] [--json]\n\n\
                     Codex shows the next banked reset expiry and how many expire in the next 24 hours.\n\
                     Both apply to the account across all window filters.\n\
                     Each window lists credits expiring before or exactly at its scheduled reset.\n\
                     Codex saves the latest verified reading for each selected window locally.\n\
                     The first check sets a baseline. Check again before reset to see the change\n\
                     in percentage points (pp) since the previous matching check.\n\
                     Checks at least {MIN_AVERAGE_MINUTES} minutes apart compare the interval average (pp/h)\n\
                     with an even budget: remaining percentage points divided by hours to reset\n\
                     at the provider check. The budget is neither a provider limit nor a forecast.\n\
                     The limit outlook shows verified limits already reached, or the earliest\n\
                     estimated time to 100% before reset if the observed pace continues.\n\
                     Each window shows its own estimated gap from 100% to scheduled reset.\n\
                     Only assessed windows are compared. Tied estimates are listed together.\n\
                     Banked resets expiring by each estimate include exact ties. Counts can overlap."
                );
                return Ok(());
            }
            "--provider" => {
                ensure!(!provider_set, "--provider can only be specified once");
                provider_set = true;
                let value = args.next().context("missing --provider value")?;
                providers = match value.to_ascii_lowercase().as_str() {
                    "codex" => vec![Provider::Codex],
                    "claude" => vec![Provider::Claude],
                    "antigravity" | "agy" => vec![Provider::Antigravity],
                    "grok" => vec![Provider::Grok],
                    "copilot" => vec![Provider::Copilot],
                    "all" => Provider::ALL.to_vec(),
                    _ => bail!(
                        "invalid --provider `{value}`; expected codex, claude, antigravity, agy, grok, copilot, or all"
                    ),
                };
            }
            "--window" => {
                let value = args.next().context("missing --window value")?;
                window_filter = match value.to_ascii_lowercase().as_str() {
                    "5h" | "5hour" | "session" => WindowFilter::FiveHour,
                    "weekly" | "week" | "7d" => WindowFilter::Weekly,
                    "all" => WindowFilter::All,
                    _ => bail!("invalid --window `{value}`; expected 5h, weekly, or all"),
                };
            }
            "--by" => {
                let value = args.next().context("missing --by value")?;
                group = match value.to_ascii_lowercase().as_str() {
                    "repo" | "repository" => BreakdownGroup::Repo,
                    "worktree" => BreakdownGroup::Worktree,
                    "folder" => BreakdownGroup::Folder,
                    _ => bail!("invalid --by `{value}`; expected repo, worktree, or folder"),
                };
            }
            "--basis" => {
                let value = args.next().context("missing --basis value")?;
                basis = match value.to_ascii_lowercase().as_str() {
                    "cost" | "estimated_cost" => AttributionBasis::EstimatedCost,
                    "tokens" | "token" => AttributionBasis::Tokens,
                    _ => bail!("invalid --basis `{value}`; expected cost or tokens"),
                };
            }
            "--refresh" => refresh = true,
            "--wait" => {
                ensure!(wait.is_none(), "--wait can only be specified once");
                let seconds = args
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .filter(|s| (1..=240).contains(s))
                    .context("--wait requires a whole number of seconds from 1 to 240")?;
                wait = Some(Duration::from_secs(seconds));
            }
            "--json" => json_output = true,
            other => bail!(
                "unknown option `{other}`; usage: aitm usage subscriptions [--provider codex|claude|antigravity|agy|grok|copilot|all] [--window 5h|weekly|all] [--by repo|worktree|folder] [--basis cost|tokens] [--refresh [--wait SECONDS]] [--json]"
            ),
        }
    }
    ensure!(wait.is_none() || refresh, "--wait requires --refresh");

    // Capture sidecar workspaces if we fall back to a local helper scan.
    let local_sidecar_data = Arc::new(std::sync::Mutex::new((Vec::new(), Vec::new())));
    let sidecar_capture = local_sidecar_data.clone();
    let on_sidecar = Arc::new(move |path: &std::path::Path| {
        let resolved = crate::workspace::resolve_sidecar_file(path);
        *sidecar_capture.lock().unwrap() = resolved;
    });

    let (page, fallback) = match wait {
        Some(limit) => {
            events::cli_wait_snapshot_with_sidecar(limit, Some(on_sidecar.clone()), None)?
        }
        None => events::cli_snapshot_with_sidecar(refresh, Some(on_sidecar.clone()), None)?,
    };

    // Load durable WorkspaceCatalog from daemon IPC; fallback to local SQLite store + sidecar.
    let catalog = load_workspace_catalog_for_cli(&local_sidecar_data);
    let lookup = WorkspaceLookup::from_catalog(&catalog);
    let collection = LocalCollection::new(page.status, page.revision);

    let mut sections = Vec::with_capacity(providers.len());
    for provider in providers {
        let (outcome, keys) =
            subscriptions::read_with_comparison_keys(provider, None, Cancel::default());
        let now_sec = chrono::Utc::now().timestamp();
        let request_failed_at =
            (outcome.failure == Some(Failure::Request)).then(|| chrono::Utc::now().timestamp());
        let (reported, local_window_activity) = if let Some(sample) = outcome.sample {
            let mut report = analyze_provider(
                &page.rows,
                &lookup,
                provider,
                &sample,
                window_filter,
                basis,
                now_sec,
            );
            let mut verified_windows = vec![];
            if provider == Provider::Codex && keys.len() == sample.windows.len() {
                let selected: Vec<_> = sample
                    .windows
                    .iter()
                    .zip(keys)
                    .filter(|(w, _)| window_filter.matches(w.duration_minutes))
                    .map(|(_, key)| key)
                    .collect();
                if selected.iter().any(Option::is_some) {
                    verified_windows = super::quota_history::cli::observe(
                        &mut report.reported,
                        &selected,
                        now_sec,
                    );
                }
            }
            let activity = report
                .local_window_activity
                .into_iter()
                .map(|act| CliWindowActivity::new(collection, act))
                .collect();
            let reported = CliReported {
                sample: report.reported,
                banked_expiries: None,
                verified_windows,
                limit_outlook: None,
            };
            (Some(reported), Some(activity))
        } else {
            (None, None)
        };
        sections.push(CliProviderSection {
            provider: provider_id(provider).into(),
            label: provider_label(provider).into(),
            failure: outcome.failure.map(|f| failure_code(f).into()),
            request_failed_at,
            reported,
            local_window_activity,
        });
    }

    // Other providers may have taken time to respond. Compare all expiry
    // dates at the same instant, just before rendering either output format.
    let now = chrono::Utc::now().timestamp();
    let zone = super::dashboard::system_zone().unwrap_or(chrono_tz::UTC);
    for section in &mut sections {
        let Some(reported) = &mut section.reported else {
            continue;
        };
        let sample = &mut reported.sample;
        for index in 0..sample.windows.len() {
            sample.windows[index].scheduled_reset_expiries =
                scheduled_reset_expiries(sample, &sample.windows[index], now);
        }
        if section.provider == "codex" {
            reported.banked_expiries = Some(banked_expiries(&reported.sample, now));
            reported.limit_outlook = Some(outlook::LimitOutlook::assess(
                &mut reported.sample,
                &reported.verified_windows,
                now,
                zone,
            ));
            let sample = &mut reported.sample;
            for window in &mut sample.windows {
                window.even_budget = even_budget(window, sample.checked_at, now);
            }
        }
    }
    let doc = CliSubscriptionsDocument {
        version: 1,
        collected_at_ms: page.revision,
        local_fallback: fallback,
        status: page.status,
        window_filter,
        group,
        requested_basis: basis,
        providers: sections,
    };

    if json_output {
        println!("{}", serde_json::to_string_pretty(&doc)?);
    } else {
        print_human_report(&doc, zone);
    }
    Ok(())
}

fn load_workspace_catalog_for_cli(
    sidecar_data: &Arc<
        std::sync::Mutex<(
            Vec<crate::workspace::WorkspaceUpsert>,
            Vec<crate::workspace::SessionWorkspaceUpsert>,
        )>,
    >,
) -> WorkspaceCatalog {
    if let Ok(reply) = crate::ipc::send(crate::ipc::Request::WorkspaceCatalog)
        && let Some(catalog) = reply.workspace_catalog
    {
        return catalog;
    }
    if let Ok(dir) = crate::ipc::dir()
        && let Ok(mut store) = crate::store::Store::open(&dir.join("events.sqlite3"))
    {
        let now_ms = chrono::Utc::now().timestamp_millis();
        let (ws, sw) = sidecar_data.lock().unwrap().clone();
        if !ws.is_empty() || !sw.is_empty() {
            let _ = store.upsert_workspace_identities(&ws, &sw, now_ms);
        }
        let (bf_ws, bf_sw) = crate::workspace::collect_default_provider_backfill();
        if !bf_ws.is_empty() || !bf_sw.is_empty() {
            let _ = store.upsert_workspace_identities(&bf_ws, &bf_sw, now_ms);
        }
        if let Ok(catalog) = store.workspace_catalog() {
            return catalog;
        }
    }
    WorkspaceCatalog::default()
}

fn format_window_name(minutes: Option<i64>) -> String {
    match minutes {
        Some(300) => "5h".into(),
        Some(10080) => "weekly".into(),
        Some(40_320..=44_640) => "monthly".into(),
        Some(n) if n % 60 == 0 => format!("{}h", n / 60),
        Some(n) => format!("{n}m"),
        None => "unknown".into(),
    }
}

fn local_time(seconds: Option<i64>, zone: chrono_tz::Tz) -> Option<String> {
    let time = chrono::DateTime::from_timestamp(seconds?, 0)?;
    Some(
        time.with_timezone(&zone)
            .format("%Y-%m-%d %H:%M:%S %:z")
            .to_string(),
    )
}

fn format_points(pp: f64) -> String {
    if pp == 0.0 {
        "0".into()
    } else if pp < 0.01 {
        "<0.01".into()
    } else {
        format!("{pp:.2}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned()
    }
}

fn format_interval(seconds: i64) -> String {
    match (seconds / 60, seconds % 60) {
        (0, s) => format!("{s} s"),
        (m, 0) => format!("{m} min"),
        (m, s) => format!("{m} min {s} s"),
    }
}

fn describe_change(change: &ObservedChange) -> String {
    let interval = format_interval(change.elapsed_seconds);
    let mut points = format_points(change.percentage_points);
    if change.percentage_points >= 0.01 {
        points.insert(0, '+');
    }
    let average = match change.percentage_points_per_hour {
        Some(rate) => format!("{} pp/h", format_points(rate)),
        None => format!("unavailable (minimum {MIN_AVERAGE_MINUTES} min)"),
    };
    format!(
        "{points} pp over {interval} (from {}% used), interval average: {average}",
        change.previous_used_percent
    )
}

// Use the same instant as the measured balance, even if other providers took
// time to respond. A window that has since closed can no longer be budgeted.
fn even_budget(window: &ReportedWindowSummary, checked_at: i64, now: i64) -> Option<EvenBudget> {
    let observed = window
        .observed_change
        .as_ref()?
        .percentage_points_per_hour?;
    let remaining = window.remaining_percent?;
    let reset = window.resets_at?;
    if window.status != ReportedWindowStatus::Measured
        || !(0..=300).contains(&now.saturating_sub(checked_at))
        || reset <= now
    {
        return None;
    }
    let seconds_until_reset = reset.checked_sub(checked_at)?;
    let rate = remaining * 3600.0 / seconds_until_reset as f64;
    let observed_vs_budget = match observed.partial_cmp(&rate)? {
        std::cmp::Ordering::Less => BudgetComparison::Below,
        std::cmp::Ordering::Equal => BudgetComparison::Equal,
        std::cmp::Ordering::Greater => BudgetComparison::Above,
    };
    Some(EvenBudget {
        seconds_until_reset,
        percentage_points_per_hour: rate,
        observed_vs_budget,
    })
}

fn describe_budget(window: &ReportedWindowSummary) -> Option<String> {
    let budget = window.even_budget.as_ref()?;
    let remaining = format_points(window.remaining_percent?);
    let rate = format_points(budget.percentage_points_per_hour);
    let observed = window
        .observed_change
        .as_ref()?
        .percentage_points_per_hour?;
    let relation = match budget.observed_vs_budget {
        BudgetComparison::Below => "below budget",
        BudgetComparison::Equal => "equal to budget",
        BudgetComparison::Above => "above budget",
    };
    let rounding = if budget.observed_vs_budget != BudgetComparison::Equal
        && format_points(observed) == rate
    {
        " before rounding"
    } else {
        ""
    };
    let seconds = budget.seconds_until_reset;
    let time = if seconds % 3600 == 0 {
        format!("{} h", seconds / 3600)
    } else {
        format_interval(seconds)
    };
    Some(format!(
        "{rate} pp/h ({remaining} pp over {time} to reset), observed average is {relation}{rounding}"
    ))
}

fn credit_expiry(credit: &ReportedCreditSummary, zone: chrono_tz::Tz) -> String {
    match (local_time(credit.expires_at, zone), credit.expired) {
        (Some(time), true) => format!("{time} (expired)"),
        (Some(time), false) => format!("{time} (upcoming)"),
        (None, true) => "unknown date (expired)".into(),
        (None, false) => "unknown".into(),
    }
}

// One-based row numbers refer to the original credit list, including expired
// rows. Only a complete inventory can establish an exact count, even zero.
fn upcoming_credits(reported: &ReportedSampleSummary, now: i64) -> Option<Vec<(usize, i64)>> {
    let expected = reported.banked_resets?;
    let mut upcoming = Vec::new();
    for (index, credit) in reported
        .credits
        .as_deref()
        .unwrap_or_default()
        .iter()
        .enumerate()
    {
        if !credit.expired {
            let expiry = credit.expires_at?;
            if expiry > now {
                upcoming.push((index + 1, expiry));
            }
        }
    }
    (upcoming.len() as u64 == expected).then_some(upcoming)
}

fn banked_expiries(reported: &ReportedSampleSummary, now: i64) -> BankedExpiries {
    let unknown = |next_banked_expiry| BankedExpiries {
        next_banked_expiry,
        banked_resets_expiring_next_24h: None,
    };
    if reported.stale || now.saturating_sub(reported.checked_at) > 300 {
        return unknown(NextBankedExpiry::Stale);
    }
    let Some(upcoming) = upcoming_credits(reported, now) else {
        return unknown(NextBankedExpiry::Unavailable);
    };
    // Count credit rows, including simultaneous expiries, once per account.
    let cutoff = now.saturating_add(24 * 60 * 60);
    let count = upcoming
        .iter()
        .filter(|(_, expiry)| *expiry <= cutoff)
        .count();
    let next_banked_expiry = match upcoming.iter().map(|&(_, expiry)| expiry).min() {
        None => NextBankedExpiry::None,
        Some(expires_at) => {
            let credit_numbers: Vec<_> = upcoming
                .into_iter()
                .filter_map(|(row, expiry)| (expiry == expires_at).then_some(row))
                .collect();
            NextBankedExpiry::Upcoming {
                expires_at,
                count: credit_numbers.len(),
                credit_numbers,
            }
        }
    };
    BankedExpiries {
        next_banked_expiry,
        banked_resets_expiring_next_24h: Some(count),
    }
}

fn scheduled_reset_expiries(
    reported: &ReportedSampleSummary,
    window: &ReportedWindowSummary,
    now: i64,
) -> Option<ScheduledResetExpiries> {
    let reset = window.resets_at?;
    if reported.stale
        || !(0..=300).contains(&now.saturating_sub(reported.checked_at))
        || window.status != ReportedWindowStatus::Measured
        || reset <= now
    {
        return None;
    }
    let mut rows = ScheduledResetExpiries::default();
    for (row, expiry) in upcoming_credits(reported, now)? {
        match expiry.cmp(&reset) {
            std::cmp::Ordering::Less => rows.before_reset.push(row),
            std::cmp::Ordering::Equal => rows.at_reset.push(row),
            std::cmp::Ordering::Greater => {}
        }
    }
    Some(rows)
}

fn describe_credit_rows(rows: &[usize]) -> String {
    if rows.is_empty() {
        return "0".into();
    }
    let refs = rows.iter().map(|n| format!("#{n}")).collect::<Vec<_>>();
    format!("{} ({})", rows.len(), refs.join(", "))
}

fn print_human_report(doc: &CliSubscriptionsDocument, zone: chrono_tz::Tz) {
    for section in &doc.providers {
        println!("== {} ==", section.label);
        if let Some(fail) = &section.failure {
            println!("  status: {fail}");
            if let Some(time) = local_time(section.request_failed_at, zone) {
                println!("  provider request failed at {time}. Check again.");
            }
        }
        let Some(summary) = &section.reported else {
            continue;
        };
        let reported = &summary.sample;
        if let Some(account) = &reported.account_short {
            println!("  account: {account} (this report only)");
        }
        if let Some(plan) = &reported.plan {
            println!("  plan: {plan}");
        }
        let checked = local_time(Some(reported.checked_at), zone);
        let stale = if reported.stale { " (stale)" } else { "" };
        println!(
            "  provider last checked: {}{stale}",
            checked.as_deref().unwrap_or("unavailable")
        );
        if let Some(outlook) = &summary.limit_outlook {
            outlook.print();
        }
        if let Some(ec) = &reported.extra_credits {
            if ec.unlimited {
                println!("  extra credits: unlimited{stale}");
            } else if let Some(bal) = ec.balance {
                println!("  extra credits: {bal:.2}{stale}");
            } else if ec.has_credits && reported.stale {
                println!("  extra credits: reported (stale)");
            } else if ec.has_credits {
                println!("  extra credits: available");
            }
        }
        if let Some(banked) = reported.banked_resets {
            println!("  banked resets: {banked} (provider count){stale}");
        } else {
            println!("  banked resets: unavailable");
        }
        if let Some(expiries) = &summary.banked_expiries {
            let description = match &expiries.next_banked_expiry {
                NextBankedExpiry::Upcoming {
                    expires_at,
                    credit_numbers,
                    ..
                } => {
                    let time = local_time(Some(*expires_at), zone);
                    format!(
                        "{} · {}",
                        time.as_deref().unwrap_or("unknown"),
                        describe_credit_rows(credit_numbers)
                    )
                }
                NextBankedExpiry::None => "none".into(),
                NextBankedExpiry::Unavailable => "unavailable".into(),
                NextBankedExpiry::Stale => "unavailable (stale)".into(),
            };
            println!("    next banked reset expiry: {description}");
            let count = match expiries.banked_resets_expiring_next_24h {
                Some(n) => n.to_string(),
                None => description,
            };
            println!("    banked resets expiring in the next 24 hours: {count}");
        }
        let credits = reported.credits.as_deref().unwrap_or_default();
        let missing_details = credits.is_empty() && reported.banked_resets.is_some_and(|n| n > 0);
        if missing_details {
            println!("    expiry details: unavailable");
        }
        for (index, credit) in credits.iter().enumerate() {
            let kind = credit.kind.as_deref().unwrap_or("unknown");
            println!(
                "    #{} · type: {kind} · expiry: {}",
                index + 1,
                credit_expiry(credit, zone)
            );
        }
        if reported.banked_resets.is_none()
            || missing_details
            || summary
                .banked_expiries
                .as_ref()
                .is_some_and(|e| matches!(e.next_banked_expiry, NextBankedExpiry::Unavailable))
            || credits
                .iter()
                .any(|c| c.expires_at.is_none() || c.kind.is_none())
        {
            match section.provider.as_str() {
                "codex" => println!("    account usage: https://chatgpt.com/codex/settings/usage"),
                "claude" => println!("    account usage: https://claude.ai/settings/usage"),
                _ => {}
            }
        }
        if reported.windows.is_empty() {
            match doc.window_filter {
                WindowFilter::All => println!("  quota windows: unavailable"),
                _ => println!("  quota windows: no matching windows"),
            }
        }
        if reported.windows.iter().any(|w| w.even_budget.is_some()) {
            println!(
                "  The even budget is arithmetic only, neither a provider limit nor a forecast."
            );
        }
        let activities = section.local_window_activity.as_deref().unwrap_or(&[]);
        for (idx, rwin) in reported.windows.iter().enumerate() {
            let scope = rwin.scope.as_deref().unwrap_or("Account");
            let used_str = match (rwin.used_percent, rwin.remaining_percent) {
                (Some(u), Some(_))
                    if section.provider == "codex" && (99.95..100.0).contains(&u) =>
                {
                    format!("{u}% used (<0.1% remaining)")
                }
                (Some(u), Some(rem)) => format!("{u:.1}% used ({rem:.1}% remaining)"),
                _ => "unavailable".into(),
            };
            let status_str = match rwin.status {
                ReportedWindowStatus::Measured => "measured",
                ReportedWindowStatus::Stale => "stale",
                ReportedWindowStatus::Elapsed => "elapsed",
                ReportedWindowStatus::Unavailable => "unavailable",
            };
            println!(
                "  [{} · {}] reported: {} ({})",
                scope,
                format_window_name(rwin.duration_minutes),
                used_str,
                status_str
            );
            if section.provider == "codex" {
                let change = rwin.observed_change.as_ref().map(describe_change);
                println!(
                    "    observed change: {}",
                    change.as_deref().unwrap_or("unavailable")
                );
                let budget = describe_budget(rwin);
                println!(
                    "    even budget: {}",
                    budget.as_deref().unwrap_or("unavailable")
                );
            }
            if let Some(gap) = &rwin.reset_gap {
                println!("    estimated gap from 100% to reset: {}", gap.describe());
            }
            let reset = local_time(rwin.resets_at, zone);
            println!(
                "    scheduled reset: {}",
                reset.as_deref().unwrap_or("unavailable")
            );
            if reported.banked_resets.is_some() || !credits.is_empty() {
                if let Some(rows) = &rwin.scheduled_reset_expiries {
                    println!(
                        "    banked resets expiring before reset: {}",
                        describe_credit_rows(&rows.before_reset)
                    );
                    if !rows.at_reset.is_empty() {
                        println!(
                            "    banked resets expiring exactly at reset: {}",
                            describe_credit_rows(&rows.at_reset)
                        );
                    }
                } else {
                    println!("    banked resets expiring before reset: unavailable");
                }
            }
            let Some(act) = activities.get(idx) else {
                continue;
            };
            println!("    local collection: {}", act.collection.describe(zone));
            if act.bounds.as_ref().is_some_and(|b| b.used_rolling_fallback) {
                println!(
                    "    local window: rolling {} (provider reset unavailable)",
                    format_window_name(rwin.duration_minutes)
                );
            }
            use CliActivityStatus::Analyzed;
            match act.status {
                CliActivityStatus::CollectionUnavailable => {
                    println!("    local activity: unavailable");
                }
                CliActivityStatus::SnapshotBeforeWindow => {
                    println!("    local activity: unavailable (snapshot predates this window)");
                    if act.collection.snapshot == Snapshot::Ready {
                        println!("    Refresh with --refresh --wait 30 to check this window.");
                    }
                }
                Analyzed(LocalActivityStatus::DurationUnavailable) => {
                    println!("    local activity: window duration unavailable");
                }
                Analyzed(LocalActivityStatus::ScopeUnmappable) => {
                    println!("    local activity: model scope mapping unavailable");
                }
                Analyzed(LocalActivityStatus::NoLocalActivity) => {
                    if rwin.used_percent.is_some_and(|p| p > 0.0) {
                        println!(
                            "    local activity: none observed in window (external or unobserved usage)"
                        );
                    } else {
                        println!("    local activity: none observed in window");
                    }
                }
                Analyzed(LocalActivityStatus::Observed) => {
                    let basis_label = match act.basis.effective {
                        AttributionBasis::EstimatedCost => "est_cost",
                        AttributionBasis::Tokens => "tokens",
                    };
                    println!(
                        "    local activity share during window (basis: {basis_label}; independent of subscription quota):"
                    );
                    match doc.group {
                        BreakdownGroup::Folder => {
                            for f in &act.folders {
                                let del = if f.deleted { " [deleted]" } else { "" };
                                println!(
                                    "      {:28} {:5.1}% local  {:>9} tok  {}",
                                    format!("{}{del}", f.folder_label),
                                    f.local_share_percent,
                                    f.tokens,
                                    f.cost_usd
                                        .map(|c| format!("${c:.2}"))
                                        .unwrap_or_else(|| "—".into())
                                );
                            }
                        }
                        BreakdownGroup::Worktree => {
                            for r in &act.repos {
                                if r.worktrees.is_empty() {
                                    println!(
                                        "      {:28} {:5.1}% local  {:>9} tok  {}",
                                        r.repo_name,
                                        r.local_share_percent,
                                        r.tokens,
                                        r.cost_usd
                                            .map(|c| format!("${c:.2}"))
                                            .unwrap_or_else(|| "—".into())
                                    );
                                }
                                for w in &r.worktrees {
                                    let del = if w.deleted { " [deleted]" } else { "" };
                                    println!(
                                        "      {:28} {:5.1}% local  {:>9} tok  {}",
                                        format!("{}/{}{del}", r.repo_name, w.worktree_name),
                                        w.local_share_percent,
                                        w.tokens,
                                        w.cost_usd
                                            .map(|c| format!("${c:.2}"))
                                            .unwrap_or_else(|| "—".into())
                                    );
                                }
                            }
                        }
                        BreakdownGroup::Repo => {
                            for r in &act.repos {
                                println!(
                                    "      {:28} {:5.1}% local  {:>9} tok  {}",
                                    r.repo_name,
                                    r.local_share_percent,
                                    r.tokens,
                                    r.cost_usd
                                        .map(|c| format!("${c:.2}"))
                                        .unwrap_or_else(|| "—".into())
                                );
                                for w in &r.worktrees {
                                    let del = if w.deleted { " [deleted]" } else { "" };
                                    let main = if w.is_main_worktree == Some(true) {
                                        " [main]"
                                    } else {
                                        ""
                                    };
                                    println!(
                                        "        - {:24} {:5.1}% local  {:>9} tok",
                                        format!("{}{main}{del}", w.worktree_name),
                                        w.local_share_percent,
                                        w.tokens
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{SessionWorkspace, WorkspaceEntry};

    #[allow(clippy::too_many_arguments)]
    fn make_record(
        client: &str,
        provider: &str,
        model: &str,
        session: Option<&str>,
        project: Option<(&str, &str)>,
        at_ms: Option<i64>,
        input: i64,
        output: i64,
        cost: Option<f64>,
    ) -> Record {
        Record {
            client: client.into(),
            provider: provider.into(),
            model: model.into(),
            session: session.map(str::to_owned),
            project: project.map(|(h, l)| (h.to_owned(), l.to_owned())),
            at: at_ms,
            input,
            output,
            messages: 1,
            cost,
            price: if cost.is_some() {
                "estimated".into()
            } else {
                "unpriced".into()
            },
            ..Default::default()
        }
    }

    #[test]
    fn top_sessions_use_exact_observed_tokens_and_exclude_the_reset_instant() {
        let reset = 1_800_000_000;
        let start = (reset - 18000) * 1000;
        let w = Window {
            scope: Some("codex".into()),
            duration_minutes: Some(300),
            used_percent: Some(40.),
            resets_at: Some(reset),
        };
        let record = |id, at, n: i64| Record {
            cache_read: n * 3,
            ..make_record(
                "codex",
                "openai",
                "gpt-5",
                id,
                None,
                Some(at),
                n * 5,
                n * 2,
                None,
            )
        };
        let mut records = vec![
            record(Some("first"), start, 20),
            record(Some("first"), start + 10, 40),
            record(Some("second"), reset * 1000 - 1, 30),
            record(None, start + 20, 10),
            record(Some("early"), start - 1, 900),
            record(Some("next"), reset * 1000, 900),
            Record {
                aggregate: true,
                ..record(Some("summary"), start, 1500)
            },
            Record {
                provider: "other".into(),
                ..record(Some("foreign"), start, 1000)
            },
            Record {
                client: "claude".into(),
                ..record(Some("first"), start, 1000)
            },
        ];
        let collect = |records: &[Record]| {
            analyze_window_local_activity(
                records,
                &WorkspaceLookup::default(),
                Provider::Codex,
                &w,
                reset - 1,
                false,
                AttributionBasis::EstimatedCost,
                reset,
            )
        };
        let a = collect(&records);
        assert_eq!(a.bounds.unwrap().end_ms, reset * 1000 - 1);
        assert_eq!(a.local_totals.tokens, 1000);
        assert_eq!(a.local_sessions.rows.len(), 2);
        assert_eq!(
            (
                a.local_sessions.rows[0].id.as_str(),
                a.local_sessions.rows[0].tokens
            ),
            ("first", 600)
        );
        assert_eq!(a.local_sessions.rows[1].tokens, 300);
        assert_eq!(a.local_sessions.components, Some([500, 300, 200]));
        assert!(!a.local_sessions.partial);
        records[1].cache_read = 0;
        records[0].project = Some(("folder-a".into(), "same".into()));
        records[1].project = Some(("folder-b".into(), "same".into()));
        records.push(Record {
            at: None,
            ..record(Some("second"), start, 50)
        });
        let b = collect(&records);
        assert!(b.local_sessions.partial && b.local_sessions.components.is_none());
        assert!(!b.local_sessions.rows[0].linkable);
        assert!(
            serde_json::to_value(&b)
                .unwrap()
                .get("local_sessions")
                .is_none()
        );
    }
    #[test]
    fn strictly_separates_40pct_provider_quota_from_75pct_repo_local_activity_without_deriving_30pct()
     {
        let now_sec = 1_765_800_000i64;
        let reset_5h = now_sec + 3_600;
        let in_5h_ms = (now_sec - 1_800) * 1000;

        let main_cwd = "/Users/dev/code/repo-a";
        let wt_cwd = "/Users/dev/orca/workspaces/repo-a/feat-deleted";
        let other_cwd = "/Users/dev/code/repo-b";
        let main_hash = crate::workspace::cwd_hash(main_cwd);
        let wt_hash = crate::workspace::cwd_hash(wt_cwd);
        let other_hash = crate::workspace::cwd_hash(other_cwd);
        let repo_a_id = crate::workspace::sha256_hex("git:/Users/dev/code/repo-a/.git");
        let repo_b_id = crate::workspace::sha256_hex("git:/Users/dev/code/repo-b/.git");

        let catalog = WorkspaceCatalog {
            revision: 1,
            entries: vec![
                WorkspaceEntry {
                    cwd_hash: main_hash.clone(),
                    claude_slug_hash: None,
                    cwd: main_cwd.into(),
                    folder_label: "repo-a".into(),
                    repo_id: Some(repo_a_id.clone()),
                    repo_name: Some("repo-a".into()),
                    repo_root: Some(main_cwd.into()),
                    git_common_dir: Some(format!("{main_cwd}/.git")),
                    remote_url_norm: Some("github.com/org/repo-a".into()),
                    worktree_id: Some(crate::workspace::sha256_hex("wt:main")),
                    worktree_root: Some(main_cwd.into()),
                    worktree_name: Some("repo-a".into()),
                    is_main_worktree: Some(true),
                    last_branch: Some("main".into()),
                    resolution_source: "git_fs".into(),
                    deleted: false,
                },
                WorkspaceEntry {
                    cwd_hash: wt_hash.clone(),
                    claude_slug_hash: None,
                    cwd: wt_cwd.into(),
                    folder_label: "feat-deleted".into(),
                    repo_id: Some(repo_a_id.clone()),
                    repo_name: Some("repo-a".into()),
                    repo_root: Some(main_cwd.into()),
                    git_common_dir: Some(format!("{main_cwd}/.git")),
                    remote_url_norm: Some("github.com/org/repo-a".into()),
                    worktree_id: Some(crate::workspace::sha256_hex("wt:deleted")),
                    worktree_root: Some(wt_cwd.into()),
                    worktree_name: Some("feat-deleted".into()),
                    is_main_worktree: Some(false),
                    last_branch: Some("feat/deleted".into()),
                    resolution_source: "git_fs".into(),
                    deleted: true,
                },
                WorkspaceEntry {
                    cwd_hash: other_hash.clone(),
                    claude_slug_hash: None,
                    cwd: other_cwd.into(),
                    folder_label: "repo-b".into(),
                    repo_id: Some(repo_b_id.clone()),
                    repo_name: Some("repo-b".into()),
                    repo_root: Some(other_cwd.into()),
                    git_common_dir: Some(format!("{other_cwd}/.git")),
                    remote_url_norm: Some("github.com/org/repo-b".into()),
                    worktree_id: Some(crate::workspace::sha256_hex("wt:repo-b")),
                    worktree_root: Some(other_cwd.into()),
                    worktree_name: Some("repo-b".into()),
                    is_main_worktree: Some(true),
                    last_branch: Some("main".into()),
                    resolution_source: "git_fs".into(),
                    deleted: false,
                },
            ],
            sessions: vec![],
        };
        let lookup = WorkspaceLookup::from_catalog(&catalog);

        // Repo A has $7.50 ($5.00 main + $2.50 deleted worktree) = 75.0% of local $10.00.
        // Repo B has $2.50 = 25.0% of local $10.00.
        let records = vec![
            make_record(
                "codex",
                "openai",
                "gpt-5",
                Some("s1"),
                Some((&main_hash, "repo-a")),
                Some(in_5h_ms),
                500,
                100,
                Some(5.0),
            ),
            make_record(
                "codex",
                "openai",
                "gpt-5",
                Some("s2"),
                Some((&wt_hash, "feat-deleted")),
                Some(in_5h_ms),
                250,
                50,
                Some(2.5),
            ),
            make_record(
                "codex",
                "openai",
                "gpt-5",
                Some("s3"),
                Some((&other_hash, "repo-b")),
                Some(in_5h_ms),
                250,
                50,
                Some(2.5),
            ),
        ];

        let sample = Sample {
            account: Some("abcdef123456".into()),
            account_key: None,
            plan: Some("plus".into()),
            checked_at: now_sec,
            stale: false,
            windows: vec![Window {
                scope: Some("Codex".into()),
                duration_minutes: Some(300),
                used_percent: Some(40.0),
                resets_at: Some(reset_5h),
            }],
            banked: Some(2),
            credits: None,
            extra_credits: Some(subscriptions::ExtraCredits {
                has_credits: true,
                unlimited: false,
                balance: Some(58980.14),
            }),
        };

        let report = analyze_provider(
            &records,
            &lookup,
            Provider::Codex,
            &sample,
            WindowFilter::All,
            AttributionBasis::EstimatedCost,
            now_sec,
        );

        // Section A: provider-reported 40.0% used / 60.0% remaining.
        assert_eq!(report.reported.windows.len(), 1);
        assert_eq!(
            report.reported.extra_credits,
            Some(ReportedExtraCreditsSummary {
                has_credits: true,
                unlimited: false,
                balance: Some(58980.14),
            })
        );
        let rwin = &report.reported.windows[0];
        assert_eq!(rwin.used_percent, Some(40.0));
        assert_eq!(rwin.remaining_percent, Some(60.0));
        assert_eq!(rwin.status, ReportedWindowStatus::Measured);

        // Section B: local activity share is strictly 75.0% / 25.0% (deleted worktree 25.0%).
        let act = &report.local_window_activity[0];
        assert!(!act.direct_quota_attribution);
        assert_eq!(act.status, LocalActivityStatus::Observed);
        assert_eq!(act.repos.len(), 2);
        let repo_a = &act.repos[0];
        assert_eq!(repo_a.repo_name, "repo-a");
        assert!((repo_a.local_share_percent - 75.0).abs() < 1e-6);
        assert_eq!(repo_a.deleted_worktrees, 1);
        assert_eq!(repo_a.worktrees.len(), 2);
        let deleted_wt = repo_a
            .worktrees
            .iter()
            .find(|w| w.worktree_name == "feat-deleted")
            .unwrap();
        assert!(deleted_wt.deleted);
        assert!((deleted_wt.local_share_percent - 25.0).abs() < 1e-6);

        // Regression guard: serialized JSON must NEVER contain derived quota conversion (30% / est_quota).
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("estimated_quota_percent"));
        assert!(!json.contains("est_quota"));
        assert!(!json.contains("30.0"));
        assert!(!json.contains("/Users/dev"));
    }

    #[test]
    fn reset_credit_lapses_before_the_window_rolls_over_in_seoul() {
        let zone = chrono_tz::Asia::Seoul;
        let expiry = 1_797_432_900;
        let reset = 1_797_433_500;
        let mut sample = Sample {
            account: None,
            account_key: None,
            plan: None,
            checked_at: expiry - 60,
            stale: false,
            banked: Some(1),
            credits: Some(vec![Credit {
                kind: Some("normal".into()),
                expires_at: Some(expiry),
                expired: false,
            }]),
            extra_credits: None,
            windows: vec![Window {
                scope: None,
                duration_minutes: Some(300),
                used_percent: Some(40.0),
                resets_at: Some(reset),
            }],
        };
        let read = |sample: &Sample, now| summarize_reported_sample(sample, WindowFilter::All, now);
        let expiry_text =
            |s: &ReportedSampleSummary| credit_expiry(&s.credits.as_ref().unwrap()[0], zone);
        let before = read(&sample, sample.checked_at);
        let compare = |s: &ReportedSampleSummary, now| {
            scheduled_reset_expiries(s, &s.windows[0], now).map(|r| r.before_reset)
        };
        assert_eq!(compare(&before, sample.checked_at), Some(vec![1]));
        assert_eq!(compare(&before, expiry), None);
        assert_eq!(
            banked_expiries(&before, expiry).next_banked_expiry,
            NextBankedExpiry::Unavailable
        );
        assert_eq!(
            expiry_text(&before),
            "2026-12-16 23:55:00 +09:00 (upcoming)"
        );
        assert_eq!(
            local_time(before.windows[0].resets_at, zone).unwrap(),
            "2026-12-17 00:05:00 +09:00"
        );
        assert_eq!(
            expiry_text(&read(&sample, expiry)),
            "2026-12-16 23:55:00 +09:00 (expired)"
        );

        sample.checked_at = expiry + 300;
        let midnight = read(&sample, sample.checked_at);
        assert_eq!(compare(&midnight, sample.checked_at), None);
        assert_eq!(midnight.banked_resets, Some(1));
        assert_eq!(
            expiry_text(&midnight),
            "2026-12-16 23:55:00 +09:00 (expired)"
        );
        assert_eq!(midnight.windows[0].status, ReportedWindowStatus::Measured);
        assert_eq!(
            read(&sample, reset).windows[0].status,
            ReportedWindowStatus::Elapsed
        );

        sample.checked_at = reset + 60;
        sample.windows[0].used_percent = Some(0.0);
        sample.windows[0].resets_at = Some(reset + 5 * 3600);
        sample.banked = Some(0);
        let next = read(&sample, sample.checked_at);
        assert_eq!(compare(&next, sample.checked_at), Some(vec![]));
        assert_eq!(next.banked_resets, Some(0));
        assert_eq!(next.windows[0].status, ReportedWindowStatus::Measured);
        assert_eq!(next.windows[0].remaining_percent, Some(100.0));
        assert_eq!(
            local_time(next.windows[0].resets_at, zone).unwrap(),
            "2026-12-17 05:05:00 +09:00"
        );
    }

    #[test]
    fn rolling_day_excludes_now_and_includes_every_credit_at_the_cutoff() {
        let now = 1_800_000_000;
        let cutoff = now + 86_400;
        let credit = |expires_at| ReportedCreditSummary {
            kind: None,
            expires_at: Some(expires_at),
            expired: false,
        };
        let mut sample = ReportedSampleSummary {
            account_short: None,
            plan: None,
            checked_at: now,
            stale: false,
            banked_resets: Some(4),
            credits: Some(vec![
                credit(now - 1),
                credit(now),
                credit(now + 1),
                credit(cutoff),
                credit(cutoff),
                credit(cutoff + 1),
                ReportedCreditSummary {
                    expired: true,
                    ..credit(cutoff)
                },
            ]),
            extra_credits: None,
            windows: vec![],
        };
        let daily = |at| banked_expiries(&sample, at).banked_resets_expiring_next_24h;
        assert_eq!(daily(now), Some(3));
        // A credit expires while waiting for other providers. The old count no longer matches.
        assert_eq!(daily(now + 1), None);
        sample.banked_resets = Some(3);
        assert_eq!(
            banked_expiries(&sample, now + 1).banked_resets_expiring_next_24h,
            Some(3)
        );
        sample.credits = Some(vec![credit(cutoff + 1)]);
        sample.banked_resets = Some(1);
        assert_eq!(
            banked_expiries(&sample, now).banked_resets_expiring_next_24h,
            Some(0)
        );
    }

    #[test]
    fn credit_comparisons_require_complete_current_account_details() {
        let now = 1_800_000_000;
        let reset = now + 3600;
        let credit = |expires_at| ReportedCreditSummary {
            kind: None,
            expires_at,
            expired: false,
        };
        let mut first = ReportedSampleSummary {
            account_short: Some("abc123".into()),
            plan: Some("pro".into()),
            checked_at: now,
            stale: false,
            banked_resets: Some(3),
            credits: Some(vec![
                credit(Some(now)),
                credit(Some(reset - 1)),
                credit(Some(reset)),
                credit(Some(reset + 1)),
                ReportedCreditSummary {
                    expired: true,
                    ..credit(Some(reset - 1))
                },
            ]),
            extra_credits: None,
            windows: vec![ReportedWindowSummary {
                window_key: "5h".into(),
                scope: None,
                duration_minutes: Some(300),
                used_percent: Some(0.0),
                remaining_percent: Some(100.0),
                status: ReportedWindowStatus::Measured,
                resets_at: Some(reset),
                observed_change: None,
                even_budget: None,
                reset_gap: None,
                scheduled_reset_expiries: None,
            }],
        };
        let rows = |s: &ReportedSampleSummary| {
            scheduled_reset_expiries(s, &s.windows[0], now).map(|r| r.before_reset)
        };
        let mut second = ReportedSampleSummary {
            account_short: Some("def456".into()),
            plan: Some("plus".into()),
            banked_resets: Some(1),
            credits: Some(vec![credit(Some(reset))]),
            ..first.clone()
        };
        let daily =
            |s: &ReportedSampleSummary| banked_expiries(s, now).banked_resets_expiring_next_24h;
        assert_eq!(daily(&first), Some(3));
        assert_eq!(daily(&second), Some(1));
        assert_eq!(
            banked_expiries(&first, now + 301).banked_resets_expiring_next_24h,
            None
        );
        assert_eq!(
            scheduled_reset_expiries(&second, &second.windows[0], now)
                .unwrap()
                .at_reset,
            vec![1]
        );
        assert_eq!(rows(&second), Some(vec![]));
        assert_eq!(rows(&first), Some(vec![2]));
        assert_eq!(
            banked_expiries(&first, now).next_banked_expiry,
            NextBankedExpiry::Upcoming {
                expires_at: reset - 1,
                count: 1,
                credit_numbers: vec![2],
            }
        );
        assert_eq!(
            banked_expiries(&first, now + 301).next_banked_expiry,
            NextBankedExpiry::Stale
        );
        assert_eq!(
            banked_expiries(&second, now).next_banked_expiry,
            NextBankedExpiry::Upcoming {
                expires_at: reset,
                count: 1,
                credit_numbers: vec![1],
            }
        );
        first.windows[0].resets_at = Some(reset + 2);
        assert_eq!(rows(&first), Some(vec![2, 3, 4]));
        for count in [None, Some(2), Some(4)] {
            first.banked_resets = count;
            assert_eq!(daily(&first), None);
            assert_eq!(rows(&first), None);
            assert_eq!(
                banked_expiries(&first, now).next_banked_expiry,
                NextBankedExpiry::Unavailable
            );
        }
        second.credits = Some(vec![credit(None)]);
        assert_eq!(daily(&second), None);
        assert_eq!(rows(&second), None);
        second.credits = None;
        assert_eq!(daily(&second), None);
        assert_eq!(rows(&second), None);
        second.banked_resets = Some(0);
        assert_eq!(daily(&second), Some(0));
        assert_eq!(rows(&second), Some(vec![]));
        assert_eq!(
            banked_expiries(&second, now).next_banked_expiry,
            NextBankedExpiry::None
        );
        second.stale = true;
        assert_eq!(daily(&second), None);
        assert_eq!(rows(&second), None);
        assert_eq!(
            banked_expiries(&second, now).next_banked_expiry,
            NextBankedExpiry::Stale
        );
        second.stale = false;
        for reset in [None, Some(now), Some(now - 1)] {
            second.windows[0].resets_at = reset;
            assert_eq!(rows(&second), None);
        }
    }

    #[test]
    fn even_budget_uses_exact_seconds_at_check_and_expires_before_display() {
        let checked = 1_800_000_000;
        let mut window = summarize_reported_window(
            &Window {
                scope: None,
                duration_minutes: Some(300),
                used_percent: Some(60.),
                resets_at: Some(checked + 7200),
            },
            checked,
            false,
            checked,
        );
        assert_eq!(even_budget(&window, checked, checked), None);
        window.observed_change = Some(ObservedChange {
            previous_checked_at: checked - 3600,
            previous_used_percent: 45.,
            elapsed_seconds: 3600,
            percentage_points: 15.,
            percentage_points_per_hour: Some(15.),
        });
        for (seconds, rate, comparison) in [
            (7200, 20., BudgetComparison::Below),
            (9600, 15., BudgetComparison::Equal),
            (14400, 10., BudgetComparison::Above),
            (1, 144000., BudgetComparison::Below),
        ] {
            window.resets_at = Some(checked + seconds);
            assert_eq!(
                even_budget(&window, checked, checked),
                Some(EvenBudget {
                    seconds_until_reset: seconds,
                    percentage_points_per_hour: rate,
                    observed_vs_budget: comparison,
                })
            );
            assert_eq!(even_budget(&window, checked, checked + seconds), None);
        }
        window.resets_at = Some(checked + 9601);
        window.even_budget = even_budget(&window, checked, checked + 300);
        assert!(
            describe_budget(&window)
                .unwrap()
                .contains("above budget before rounding")
        );
        assert_eq!(even_budget(&window, checked, checked + 301), None);
    }

    #[test]
    fn distinguishes_measured_zero_unavailable_stale_and_elapsed_states() {
        let now_sec = 1_765_800_000i64;
        let sample_live = Sample {
            account: None,
            account_key: None,
            plan: None,
            checked_at: now_sec,
            stale: false,
            windows: vec![
                // Measured 0.0%
                Window {
                    scope: Some("Codex".into()),
                    duration_minutes: Some(300),
                    used_percent: Some(0.0),
                    resets_at: Some(now_sec + 3600),
                },
                // Unavailable (null used_percent)
                Window {
                    scope: Some("Weekly".into()),
                    duration_minutes: Some(10080),
                    used_percent: None,
                    resets_at: Some(now_sec + 86400),
                },
                // Elapsed (resets_at <= now)
                Window {
                    scope: Some("Elapsed".into()),
                    duration_minutes: Some(300),
                    used_percent: Some(55.0),
                    resets_at: Some(now_sec - 60),
                },
            ],
            banked: Some(0),
            credits: None,
            extra_credits: None,
        };
        let live_summary = summarize_reported_sample(&sample_live, WindowFilter::All, now_sec);
        assert_eq!(
            live_summary.windows[0].status,
            ReportedWindowStatus::Measured
        );
        assert_eq!(live_summary.windows[0].used_percent, Some(0.0));
        assert_eq!(live_summary.windows[0].remaining_percent, Some(100.0));

        assert_eq!(
            live_summary.windows[1].status,
            ReportedWindowStatus::Unavailable
        );
        assert_eq!(live_summary.windows[1].used_percent, None);
        assert_eq!(live_summary.windows[1].remaining_percent, None);

        assert_eq!(
            live_summary.windows[2].status,
            ReportedWindowStatus::Elapsed
        );
        assert_eq!(live_summary.windows[2].used_percent, Some(55.0));
        assert_eq!(live_summary.windows[2].remaining_percent, Some(45.0));

        // Stale sample
        let sample_stale = Sample {
            stale: true,
            windows: vec![Window {
                scope: Some("Codex".into()),
                duration_minutes: Some(300),
                used_percent: Some(22.0),
                resets_at: Some(now_sec + 3600),
            }],
            ..sample_live
        };
        let stale_summary = summarize_reported_sample(&sample_stale, WindowFilter::All, now_sec);
        assert_eq!(stale_summary.windows[0].status, ReportedWindowStatus::Stale);
        assert_eq!(stale_summary.windows[0].used_percent, Some(22.0));
        assert_eq!(stale_summary.windows[0].remaining_percent, Some(78.0));
    }

    #[test]
    fn antigravity_model_groups_isolate_from_codex_and_claude_and_handle_unmappable_scopes() {
        let now_sec = 1_765_800_000i64;
        let in_win_ms = (now_sec - 1200) * 1000;
        let repo_cwd = "/Users/dev/code/ai-taskmanager";
        let repo_hash = crate::workspace::cwd_hash(repo_cwd);
        let repo_id = crate::workspace::sha256_hex("git:/Users/dev/code/ai-taskmanager/.git");

        let catalog = WorkspaceCatalog {
            revision: 1,
            entries: vec![WorkspaceEntry {
                cwd_hash: repo_hash.clone(),
                claude_slug_hash: None,
                cwd: repo_cwd.into(),
                folder_label: "ai-taskmanager".into(),
                repo_id: Some(repo_id.clone()),
                repo_name: Some("ai-taskmanager".into()),
                repo_root: Some(repo_cwd.into()),
                git_common_dir: Some(format!("{repo_cwd}/.git")),
                remote_url_norm: None,
                worktree_id: Some(crate::workspace::sha256_hex("wt:main")),
                worktree_root: Some(repo_cwd.into()),
                worktree_name: Some("ai-taskmanager".into()),
                is_main_worktree: Some(true),
                last_branch: Some("main".into()),
                resolution_source: "git_fs".into(),
                deleted: false,
            }],
            sessions: vec![SessionWorkspace {
                client: "antigravity".into(),
                session_id: "orca-agy-1".into(),
                cwd_hash: repo_hash.clone(),
                git_branch: Some("main".into()),
            }],
        };
        let lookup = WorkspaceLookup::from_catalog(&catalog);

        let records = vec![
            // Antigravity CLI Gemini turn
            make_record(
                "antigravity-cli",
                "google",
                "gemini-3-pro",
                Some("orca-agy-1"),
                Some((&repo_hash, "ai-taskmanager")),
                Some(in_win_ms),
                1000,
                200,
                Some(2.0),
            ),
            // Antigravity CLI Gemini 4 Neon (XHigh) turn
            make_record(
                "antigravity-cli",
                "google",
                "gemini-4-neon",
                Some("orca-agy-1"),
                Some((&repo_hash, "ai-taskmanager")),
                Some(in_win_ms),
                500,
                100,
                Some(1.0),
            ),
            // Antigravity CLI Claude turn (must stay in Antigravity Claude/GPT group, NEVER in Claude Code!)
            make_record(
                "antigravity-cli",
                "anthropic",
                "claude-sonnet-4-6",
                Some("orca-agy-1"),
                Some((&repo_hash, "ai-taskmanager")),
                Some(in_win_ms),
                800,
                200,
                Some(4.0),
            ),
            // Antigravity IDE extension GPT turn
            make_record(
                "antigravity-extension",
                "openai",
                "gpt-5",
                Some("ide-1"),
                Some((&repo_hash, "ai-taskmanager")),
                Some(in_win_ms),
                500,
                100,
                Some(1.0),
            ),
            // Claude Code turn (must NEVER mix into Antigravity!)
            make_record(
                "claude",
                "anthropic",
                "claude-sonnet-4-6",
                Some("cc-1"),
                Some((&repo_hash, "ai-taskmanager")),
                Some(in_win_ms),
                9000,
                1000,
                Some(90.0),
            ),
            // Codex CLI turn (must NEVER mix into Antigravity!)
            make_record(
                "codex",
                "openai",
                "gpt-5",
                Some("cx-1"),
                Some((&repo_hash, "ai-taskmanager")),
                Some(in_win_ms),
                9000,
                1000,
                Some(90.0),
            ),
        ];

        // 1. Antigravity "Gemini Models" matches gemini-3-pro ($2.00) + gemini-4-neon ($1.00) = $3.00
        let agy_gemini = analyze_window_local_activity(
            &records,
            &lookup,
            Provider::Antigravity,
            &Window {
                scope: Some("Gemini Models".into()),
                duration_minutes: Some(300),
                used_percent: Some(15.0),
                resets_at: Some(now_sec + 3600),
            },
            now_sec,
            false,
            AttributionBasis::EstimatedCost,
            now_sec,
        );
        assert_eq!(agy_gemini.status, LocalActivityStatus::Observed);
        assert_eq!(agy_gemini.local_totals.tokens, 1800);
        assert_eq!(agy_gemini.local_totals.cost_usd, Some(3.0));

        // 1b. Antigravity "Gemini 4 Neon (XHigh)" matches ONLY gemini-4-neon ($1.00)
        let agy_neon = analyze_window_local_activity(
            &records,
            &lookup,
            Provider::Antigravity,
            &Window {
                scope: Some("Gemini 4 Neon (XHigh)".into()),
                duration_minutes: Some(300),
                used_percent: Some(10.0),
                resets_at: Some(now_sec + 3600),
            },
            now_sec,
            false,
            AttributionBasis::EstimatedCost,
            now_sec,
        );
        assert_eq!(agy_neon.status, LocalActivityStatus::Observed);
        assert_eq!(agy_neon.local_totals.tokens, 600);
        assert_eq!(agy_neon.local_totals.cost_usd, Some(1.0));

        // 2. Antigravity "Claude / GPT Models" matches ONLY Antigravity's Claude + GPT ($4 + $1 = $5)
        let agy_cg = analyze_window_local_activity(
            &records,
            &lookup,
            Provider::Antigravity,
            &Window {
                scope: Some("Claude / GPT Models".into()),
                duration_minutes: Some(300),
                used_percent: Some(35.0),
                resets_at: Some(now_sec + 3600),
            },
            now_sec,
            false,
            AttributionBasis::EstimatedCost,
            now_sec,
        );
        assert_eq!(agy_cg.status, LocalActivityStatus::Observed);
        assert_eq!(agy_cg.local_totals.cost_usd, Some(5.0));

        // 3. Unmappable Antigravity group reports ScopeUnmappable honestly
        let agy_unmapped = analyze_window_local_activity(
            &records,
            &lookup,
            Provider::Antigravity,
            &Window {
                scope: Some("Partner Experimental".into()),
                duration_minutes: Some(300),
                used_percent: Some(20.0),
                resets_at: Some(now_sec + 3600),
            },
            now_sec,
            false,
            AttributionBasis::EstimatedCost,
            now_sec,
        );
        assert_eq!(agy_unmapped.status, LocalActivityStatus::ScopeUnmappable);

        // 4. Claude Code sees ONLY cc-1 ($90), NOT Antigravity's claude-sonnet-4-6!
        let claude_act = analyze_window_local_activity(
            &records,
            &lookup,
            Provider::Claude,
            &Window {
                scope: Some("Session".into()),
                duration_minutes: Some(300),
                used_percent: Some(50.0),
                resets_at: Some(now_sec + 3600),
            },
            now_sec,
            false,
            AttributionBasis::EstimatedCost,
            now_sec,
        );
        assert_eq!(claude_act.local_totals.cost_usd, Some(90.0));

        // 5. Codex sees ONLY cx-1 ($90), NOT Antigravity's gpt-5!
        let codex_act = analyze_window_local_activity(
            &records,
            &lookup,
            Provider::Codex,
            &Window {
                scope: Some("Codex".into()),
                duration_minutes: Some(300),
                used_percent: Some(50.0),
                resets_at: Some(now_sec + 3600),
            },
            now_sec,
            false,
            AttributionBasis::EstimatedCost,
            now_sec,
        );
        assert_eq!(codex_act.local_totals.cost_usd, Some(90.0));
    }

    #[test]
    fn falls_back_to_tokens_when_unpriced_and_handles_no_local_activity_and_rolling_bounds() {
        let now_sec = 1_765_800_000i64;
        let in_win_ms = (now_sec - 1200) * 1000;
        let lookup = WorkspaceLookup::default();

        // Unpriced record triggers automatic transparent fallback to Tokens.
        let records = vec![
            make_record(
                "claude",
                "anthropic",
                "claude-opus-4-6",
                Some("s1"),
                Some(("h1", "proj-a")),
                Some(in_win_ms),
                300,
                0,
                Some(3.0),
            ),
            make_record(
                "claude",
                "anthropic",
                "claude-opus-4-6",
                Some("s2"),
                Some(("h2", "proj-b")),
                Some(in_win_ms),
                100,
                0,
                None,
            ),
            // Undated record excluded and counted.
            make_record(
                "claude",
                "anthropic",
                "claude-opus-4-6",
                Some("s3"),
                None,
                None,
                500,
                0,
                Some(5.0),
            ),
        ];

        let act = analyze_window_local_activity(
            &records,
            &lookup,
            Provider::Claude,
            &Window {
                scope: Some("Opus".into()),
                duration_minutes: Some(10080),
                used_percent: Some(40.0),
                resets_at: None, // rolling fallback!
            },
            now_sec,
            false,
            AttributionBasis::EstimatedCost,
            now_sec,
        );
        assert_eq!(act.status, LocalActivityStatus::Observed);
        assert_eq!(act.basis.effective, AttributionBasis::Tokens);
        assert_eq!(
            act.basis.fallback_reason,
            Some(BasisFallbackReason::UnpricedRecords { count: 1 })
        );
        assert!(act.bounds.as_ref().unwrap().used_rolling_fallback);
        assert_eq!(act.undated_excluded_records, 1);
        assert!((act.folders[0].local_share_percent - 75.0).abs() < 1e-6);
        assert!((act.folders[1].local_share_percent - 25.0).abs() < 1e-6);

        // No local activity when window has zero records.
        let empty = analyze_window_local_activity(
            &[],
            &lookup,
            Provider::Codex,
            &Window {
                scope: Some("Codex".into()),
                duration_minutes: Some(300),
                used_percent: Some(40.0),
                resets_at: Some(now_sec + 3600),
            },
            now_sec,
            false,
            AttributionBasis::EstimatedCost,
            now_sec,
        );
        assert_eq!(empty.status, LocalActivityStatus::NoLocalActivity);
        assert!(empty.repos.is_empty());
    }

    #[test]
    fn cli_only_reports_zero_for_a_collected_mappable_window() {
        use super::super::Status;
        let window = Window {
            scope: None,
            duration_minutes: Some(300),
            used_percent: Some(0.0),
            resets_at: Some(20_000),
        };
        let analyze = |win: &Window, state, at| {
            let activity = analyze_window_local_activity(
                &[],
                &WorkspaceLookup::default(),
                Provider::Codex,
                win,
                10_000,
                false,
                AttributionBasis::Tokens,
                10_000,
            );
            serde_json::to_value(CliWindowActivity::new(
                LocalCollection::new(state, at),
                activity,
            ))
            .unwrap()
        };
        let ready = analyze(&window, Status::Ready, Some(2_000_000));
        assert_eq!(ready["status"], "no_local_activity");
        assert_eq!(ready["local_totals"]["tokens"], 0);
        for state in [
            Status::Ready,
            Status::Unavailable,
            Status::Disabled,
            Status::Scanning,
            Status::Failed,
        ] {
            let cold = analyze(&window, state, None);
            assert_eq!(cold["status"], "collection_unavailable");
            assert!(cold["local_totals"].is_null());
            assert!(cold["unpriced_records"].is_null());
        }
        for state in [Status::Scanning, Status::Failed] {
            let cached = analyze(&window, state, Some(2_000_000));
            assert_eq!(cached["collection"]["snapshot"], "previous");
            assert_eq!(cached["local_totals"]["tokens"], 0);
            let old = analyze(&window, state, Some(1_999_999));
            assert_eq!(old["status"], "snapshot_before_window");
            assert!(old["local_totals"].is_null());
        }
        let unknown = analyze(
            &Window {
                duration_minutes: None,
                ..window
            },
            Status::Ready,
            Some(2_000_000),
        );
        assert_eq!(unknown["status"], "duration_unavailable");
        assert!(unknown["local_totals"].is_null());
    }

    #[test]
    fn antigravity_maps_carbon_hydrogen_argon_and_orchestrator_scopes() {
        let now_sec = 1_765_800_000i64;
        let in_win_ms = (now_sec - 600) * 1000;
        let lookup = WorkspaceLookup::default();
        let records = vec![
            make_record(
                "antigravity-cli",
                "google",
                "gemini-4-carbon",
                Some("s-carbon"),
                Some(("h1", "proj")),
                Some(in_win_ms),
                1000,
                0,
                Some(1.0),
            ),
            make_record(
                "antigravity-cli",
                "google",
                "gemini-4-hydrogen",
                Some("s-hydro"),
                Some(("h1", "proj")),
                Some(in_win_ms),
                2000,
                0,
                Some(2.0),
            ),
            make_record(
                "antigravity-cli",
                "google",
                "gemini-4-argon",
                Some("s-argon"),
                Some(("h1", "proj")),
                Some(in_win_ms),
                3000,
                0,
                Some(3.0),
            ),
            make_record(
                "antigravity-cli",
                "google",
                "orchestrator-neon",
                Some("s-orch"),
                Some(("h1", "proj")),
                Some(in_win_ms),
                4000,
                0,
                Some(4.0),
            ),
        ];

        for (scope, expected_tokens) in [
            ("Gemini 4 Carbon", 1000),
            ("Gemini 4 Hydrogen", 2000),
            ("Gemini 4 Argon", 3000),
            ("Orchestrator", 4000),
            ("Gemini Models", 10_000),
        ] {
            let act = analyze_window_local_activity(
                &records,
                &lookup,
                Provider::Antigravity,
                &Window {
                    scope: Some(scope.into()),
                    duration_minutes: Some(300),
                    used_percent: Some(25.0),
                    resets_at: Some(now_sec + 3600),
                },
                now_sec,
                false,
                AttributionBasis::Tokens,
                now_sec,
            );
            assert_eq!(act.status, LocalActivityStatus::Observed, "{scope}");
            assert_eq!(act.local_totals.tokens, expected_tokens, "{scope}");
            assert!(!act.direct_quota_attribution);
        }
    }

    #[test]
    fn grok_matches_native_and_hermes_xai_oauth_and_copilot_handles_monthly_buckets_truthfully() {
        let now_sec = 1_765_800_000i64;
        let in_win_ms = (now_sec - 1200) * 1000;
        let lookup = WorkspaceLookup::default();
        let records = vec![
            make_record(
                "grok",
                "xai",
                "grok-4",
                Some("g1"),
                Some(("h1", "repo-a")),
                Some(in_win_ms),
                600,
                0,
                Some(3.0),
            ),
            make_record(
                "hermes",
                "xai_oauth",
                "grok-4.20",
                Some("h-xai"),
                Some(("h2", "repo-b")),
                Some(in_win_ms),
                400,
                0,
                Some(1.0),
            ),
            // Hermes using OpenAI must NEVER bleed into Grok!
            make_record(
                "hermes",
                "openai",
                "gpt-5",
                Some("h-openai"),
                Some(("h2", "repo-b")),
                Some(in_win_ms),
                9000,
                0,
                Some(90.0),
            ),
            make_record(
                "copilot",
                "github",
                "gpt-5",
                Some("cp-1"),
                Some(("h1", "repo-a")),
                Some(in_win_ms),
                500,
                0,
                Some(2.0),
            ),
        ];

        // Grok Weekly matches grok/xai ($3) + hermes/xai_oauth ($1) = $4 (75% / 25%), excluding hermes/openai.
        let grok_act = analyze_window_local_activity(
            &records,
            &lookup,
            Provider::Grok,
            &Window {
                scope: Some("Weekly".into()),
                duration_minutes: Some(10080),
                used_percent: Some(13.0),
                resets_at: Some(now_sec + 86_400),
            },
            now_sec,
            false,
            AttributionBasis::EstimatedCost,
            now_sec,
        );
        assert!(!grok_act.direct_quota_attribution);
        assert_eq!(grok_act.status, LocalActivityStatus::Observed);
        assert_eq!(grok_act.local_totals.tokens, 1000);
        assert_eq!(grok_act.local_totals.cost_usd, Some(4.0));
        assert_eq!(grok_act.excluded_non_native_records, 0);
        assert!((grok_act.folders[0].local_share_percent - 75.0).abs() < 1e-6);

        // Copilot account-wide monthly window observes copilot client rows.
        let copilot_all = analyze_window_local_activity(
            &records,
            &lookup,
            Provider::Copilot,
            &Window {
                scope: Some("Monthly".into()),
                duration_minutes: Some(44_640),
                used_percent: Some(50.0),
                resets_at: Some(now_sec + 10 * 86_400),
            },
            now_sec,
            false,
            AttributionBasis::EstimatedCost,
            now_sec,
        );
        assert!(!copilot_all.direct_quota_attribution);
        assert_eq!(copilot_all.status, LocalActivityStatus::Observed);
        assert_eq!(copilot_all.local_totals.tokens, 500);

        // Copilot named buckets ("Chat", "Completions", "Premium") report ScopeUnmappable truthfully.
        for bucket in ["Chat", "Completions", "Premium"] {
            let copilot_bucket = analyze_window_local_activity(
                &records,
                &lookup,
                Provider::Copilot,
                &Window {
                    scope: Some(bucket.into()),
                    duration_minutes: Some(44_640),
                    used_percent: Some(100.0),
                    resets_at: Some(now_sec + 10 * 86_400),
                },
                now_sec,
                false,
                AttributionBasis::EstimatedCost,
                now_sec,
            );
            assert!(!copilot_bucket.direct_quota_attribution);
            assert_eq!(
                copilot_bucket.status,
                LocalActivityStatus::ScopeUnmappable,
                "{bucket}"
            );
        }
        assert_eq!(format_window_name(Some(44_640)), "monthly");
    }
}
