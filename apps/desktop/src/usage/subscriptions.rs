use super::toolbar::{compact_button, strip};
use super::*;
use aitm::usage::{
    quota_attribution::{
        self, AttributionBasis, BreakdownGroup, WindowFilter, WindowLocalActivity,
    },
    quota_history::{
        self, QuotaHistoryQuery, QuotaProvenance, QuotaSnapshot, build_trajectory, normalize_scope,
        scan_codex_rollout_quotas,
    },
    subscriptions::{self as api, Cancel, Failure, Outcome, Provider, Sample},
};

const AUTO_TRACK_INTERVAL_SEC: i64 = 900; // 15 minutes
const CYCLE_MATCH_TOLERANCE_SEC: i64 = 120;

fn provider_key(p: Provider) -> &'static str {
    match p {
        Provider::Codex => "codex",
        Provider::Claude => "claude",
        Provider::Antigravity => "antigravity",
        Provider::Grok => "grok",
        Provider::Copilot => "copilot",
    }
}

fn account(sample: &Sample) -> (Option<String>, Option<String>) {
    (sample.account_key.clone(), sample.account.clone())
}

fn history_window_key(scope: Option<&str>, duration_minutes: Option<i64>) -> String {
    format!(
        "{}:{}",
        normalize_scope(scope),
        duration_minutes.unwrap_or(0)
    )
}

/// One block in each scroll view, with matching indices even when no sample exists.
pub(super) struct Pair {
    pub index: usize,
    pub list_width: f32,
    pub chart_width: Option<f32>,
    pub chart: Option<Div>,
    pub compact_meta: Option<Div>,
}

#[derive(PartialEq)]
struct ActivityKey {
    revision: i64,
    catalog: Option<u64>,
    window: api::Window,
    checked: i64,
    stale: bool,
    basis: AttributionBasis,
    now: i64,
}

type Overlay = (i64, i64, i64, Vec<(f32, f32)>);

#[derive(Default)]
struct Card {
    last: Option<Outcome>,
    task: Option<Task<()>>,
    cancel: Cancel,
    expanded: bool,
    checked_at: Option<i64>,
    selected_window: Option<String>,
    ever_checked: bool,
    // Rollout limits have no account id. After a known account switch,
    // pre-switch frames must not become history for the new account.
    rollout_since: Option<i64>,
    history: BTreeMap<String, Vec<QuotaSnapshot>>,
    activity: Option<(ActivityKey, Arc<WindowLocalActivity>)>,
    overlay: Option<Overlay>,
}
impl Drop for Card {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
#[derive(Default)]
pub(super) struct State {
    codex: Card,
    claude: Card,
    antigravity: Card,
    grok: Card,
    copilot: Card,
    pub(super) window_filter: WindowFilter,
    pub(super) breakdown_group: BreakdownGroup,
    pub(super) basis: AttributionBasis,
    pub(super) toggled_repos: BTreeSet<String>,
}
// History owns presentation choices, never samples, tasks or auto-track consent.
pub(super) struct Selection {
    filter: WindowFilter,
    group: BreakdownGroup,
    basis: AttributionBasis,
    repos: BTreeSet<String>,
    cards: [CardSelection; 5],
}
struct CardSelection {
    identity: Option<(Option<String>, Option<String>)>,
    window: Option<String>,
    expanded: bool,
}

impl State {
    fn card(&self, p: Provider) -> &Card {
        match p {
            Provider::Codex => &self.codex,
            Provider::Claude => &self.claude,
            Provider::Antigravity => &self.antigravity,
            Provider::Grok => &self.grok,
            Provider::Copilot => &self.copilot,
        }
    }
    fn card_mut(&mut self, p: Provider) -> &mut Card {
        match p {
            Provider::Codex => &mut self.codex,
            Provider::Claude => &mut self.claude,
            Provider::Antigravity => &mut self.antigravity,
            Provider::Grok => &mut self.grok,
            Provider::Copilot => &mut self.copilot,
        }
    }
    pub(super) fn selection(&self) -> Selection {
        Selection {
            filter: self.window_filter,
            group: self.breakdown_group,
            basis: self.basis,
            repos: self.toggled_repos.clone(),
            cards: Provider::ALL.map(|p| {
                let card = self.card(p);
                CardSelection {
                    identity: card
                        .last
                        .as_ref()
                        .and_then(|o| o.sample.as_ref())
                        .map(account),
                    window: card.selected_window.clone(),
                    expanded: card.expanded,
                }
            }),
        }
    }
    pub(super) fn restore(&mut self, saved: Selection) {
        self.window_filter = saved.filter;
        self.breakdown_group = saved.group;
        self.basis = saved.basis;
        self.toggled_repos = saved.repos;
        for (provider, selection) in Provider::ALL.into_iter().zip(saved.cards) {
            let card = self.card_mut(provider);
            if selection.identity
                == card
                    .last
                    .as_ref()
                    .and_then(|o| o.sample.as_ref())
                    .map(account)
            {
                card.selected_window = selection.window;
                card.expanded = selection.expanded;
            }
        }
    }

    pub(super) fn is_checking(&self, p: Provider) -> bool {
        self.card(p).task.is_some()
    }
    pub(super) fn selected_window(&self, p: Provider) -> Option<&str> {
        self.card(p).selected_window.as_deref()
    }
    pub(super) fn set_selected_window(&mut self, p: Provider, key: String) {
        self.card_mut(p).selected_window = Some(key);
    }
    pub(super) fn cancel_pending(&mut self) {
        for card in [
            &mut self.codex,
            &mut self.claude,
            &mut self.antigravity,
            &mut self.grok,
            &mut self.copilot,
        ] {
            card.cancel.cancel();
            card.cancel = Cancel::default();
            card.task = None;
        }
    }
    #[cfg(all(test, debug_assertions))]
    pub(super) fn seed_sample_for_test(&mut self, p: Provider, outcome: Outcome, checked_at: i64) {
        let card = self.card_mut(p);
        card.last = Some(outcome);
        card.checked_at = Some(checked_at);
    }
    #[cfg(all(test, debug_assertions))]
    pub(super) fn has_sample(&self, p: Provider) -> bool {
        self.card(p)
            .last
            .as_ref()
            .is_some_and(|outcome| outcome.sample.is_some())
    }

    #[cfg(all(test, debug_assertions))]
    pub(super) fn seed_codex_for_test(&mut self, now_sec: i64) {
        let resets_5h = now_sec + 5400;
        let resets_7d = now_sec + 2 * 86400;
        let sample = Sample {
            account: Some("qa-test".into()),
            account_key: Some("qa-test-key".into()),
            plan: Some("pro".into()),
            windows: vec![
                api::Window {
                    scope: Some("codex".into()),
                    duration_minutes: Some(300),
                    used_percent: Some(74.0),
                    resets_at: Some(resets_5h),
                },
                api::Window {
                    scope: Some("codex".into()),
                    duration_minutes: Some(10080),
                    used_percent: Some(58.0),
                    resets_at: Some(resets_7d),
                },
            ],
            checked_at: now_sec,
            stale: false,
            banked: Some(1),
            credits: None,
            extra_credits: Some(api::ExtraCredits {
                has_credits: true,
                unlimited: false,
                balance: Some(58_980.14),
            }),
        };
        let win_start = resets_5h - 300 * 60;
        let snaps = [
            (0.15, 14.0, QuotaProvenance::CodexRollout),
            (0.35, 34.0, QuotaProvenance::CodexRollout),
            (0.55, 56.0, QuotaProvenance::CodexRollout),
            (0.70, 74.0, QuotaProvenance::ProviderRpc),
        ]
        .into_iter()
        .map(|(frac, pct, prov)| QuotaSnapshot {
            provider: "codex".into(),
            account_key: "qa-test-key".into(),
            scope: "codex".into(),
            duration_minutes: 300,
            resets_at_sec: resets_5h,
            observed_at_sec: win_start + (frac * 18_000.0) as i64,
            used_percent: pct,
            stale: false,
            provenance: prov,
        })
        .collect();
        self.codex.history.insert(
            history_window_key(Some("codex"), Some(10080)),
            vec![QuotaSnapshot {
                provider: "codex".into(),
                account_key: "qa-test-key".into(),
                scope: "codex".into(),
                duration_minutes: 10080,
                resets_at_sec: resets_7d,
                observed_at_sec: now_sec,
                used_percent: 58.0,
                stale: false,
                provenance: QuotaProvenance::ProviderRpc,
            }],
        );
        self.codex.last = Some(Outcome {
            sample: Some(sample),
            failure: None,
        });
        self.codex.checked_at = Some(now_sec);
        self.codex.ever_checked = true;
        self.codex
            .history
            .insert(history_window_key(Some("codex"), Some(300)), snaps);
    }
}
fn reason(f: Failure) -> &'static str {
    match f {
        Failure::MissingCli => tr(Msg::UsageSubErrMissingCli),
        Failure::Unsupported => tr(Msg::UsageSubErrUnsupported),
        Failure::NoAccount => tr(Msg::UsageSubErrNoAccount),
        Failure::NoSubscription => tr(Msg::UsageSubErrNoSubscription),
        Failure::Unavailable => tr(Msg::UsageSubErrUnavailable),
        Failure::ServerUnavailable => tr(Msg::UsageSubErrServerUnavailable),
        Failure::Timeout => tr(Msg::UsageSubErrTimeout),
        Failure::Cancelled => tr(Msg::UsageSubErrCancelled),
        Failure::AccountChanged => tr(Msg::UsageSubErrAccountChanged),
        Failure::Request => tr(Msg::UsageSubErrRequest),
    }
}
pub(super) fn local_time(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|v| {
            v.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S %:z")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}

fn fmt_credits_balance(val: f64) -> String {
    let rounded = (val * 100.0).round() / 100.0;
    let whole = rounded.trunc().max(0.0) as u64;
    let frac = ((rounded.fract().abs()) * 100.0).round() as u64;
    let whole_str = whole.to_string();
    let mut rev = String::with_capacity(whole_str.len() + whole_str.len() / 3);
    for (i, ch) in whole_str.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            rev.push(',');
        }
        rev.push(ch);
    }
    let grouped: String = rev.chars().rev().collect();
    if frac == 0 {
        grouped
    } else {
        format!("{grouped}.{frac:02}")
    }
}

impl Board {
    pub(crate) fn stop_usage_subscriptions(&mut self) {
        // Cancel any in-flight provider checks, but preserve already-fetched
        // quota cards, trajectory history, and view toggles across navigation.
        self.usage.quota.cancel_pending();
    }

    pub(super) fn check_subscription(&mut self, p: Provider, c: &mut Context<Self>) {
        let card = self.usage.quota.card_mut(p);
        if card.task.is_some() {
            return;
        }
        card.ever_checked = true;
        let prior = card.last.as_ref().and_then(|r| r.sample.clone());
        let identity = prior.as_ref().map(account);
        let mut rollout_since = card.rollout_since;
        let cancel = Cancel::default();
        card.cancel = cancel.clone();
        card.task = Some(c.spawn(async move |this, c| {
            let (out, checked_at, history, rollout_since) = c
                .background_executor()
                .spawn(async move {
                    let out = api::read(p, prior, cancel);
                    let checked_at = chrono::Utc::now().timestamp();
                    if identity.is_some() && identity != out.sample.as_ref().map(account)
                        || out.failure == Some(Failure::AccountChanged)
                    {
                        rollout_since = Some(chrono::Utc::now().timestamp());
                    }
                    let mut history_map: BTreeMap<String, Vec<QuotaSnapshot>> = BTreeMap::new();
                    if let Some(sample) = &out.sample {
                        let prov = provider_key(p);
                        let acct_key = sample
                            .account_key
                            .clone()
                            .unwrap_or_else(|| "default".to_owned());
                        let mut to_record = Vec::new();
                        for win in &sample.windows {
                            if let (Some(dur), Some(resets), Some(used)) =
                                (win.duration_minutes, win.resets_at, win.used_percent)
                            {
                                let scope = normalize_scope(win.scope.as_deref());
                                to_record.push(QuotaSnapshot {
                                    provider: prov.to_owned(),
                                    account_key: acct_key.clone(),
                                    scope: scope.clone(),
                                    duration_minutes: dur,
                                    resets_at_sec: resets,
                                    observed_at_sec: sample.checked_at,
                                    used_percent: used,
                                    stale: sample.stale,
                                    provenance: QuotaProvenance::ProviderRpc,
                                });
                                if p == Provider::Codex
                                    && sample.account_key.is_some()
                                    && let Some(codex_home) = quota_history::default_codex_home()
                                {
                                    let backfill = scan_codex_rollout_quotas(
                                        &codex_home,
                                        &acct_key,
                                        &scope,
                                        dur,
                                        resets,
                                    );
                                    to_record.extend(backfill.into_iter().filter(|snap| {
                                        rollout_since
                                            .is_none_or(|since| snap.observed_at_sec >= since)
                                    }));
                                }
                            }
                        }
                        // Without a stable account key only this check can be attributed.
                        if sample.account_key.is_some() && !to_record.is_empty() {
                            let _ = send(Request::RecordQuotaSnapshots {
                                snapshots: to_record.clone(),
                            });
                        }
                        for win in &sample.windows {
                            let wkey =
                                history_window_key(win.scope.as_deref(), win.duration_minutes);
                            let Some((dur, resets)) = win.duration_minutes.zip(win.resets_at)
                            else {
                                continue;
                            };
                            let scope = normalize_scope(win.scope.as_deref());
                            let query = QuotaHistoryQuery {
                                provider: prov.to_owned(),
                                account_key: acct_key.clone(),
                                scope: scope.clone(),
                                duration_minutes: dur,
                                resets_at_sec: resets,
                            };
                            let snaps = sample
                                .account_key
                                .as_ref()
                                .and_then(|_| send(Request::QuotaHistory { query }).ok())
                                .and_then(|r| r.quota_history)
                                .filter(|v| !v.is_empty())
                                .unwrap_or_else(|| {
                                    // Local fallback if daemon is temporarily unreachable.
                                    to_record
                                        .iter()
                                        .filter(|s| {
                                            s.scope == scope
                                                && s.duration_minutes == dur
                                                && (s.resets_at_sec - resets).abs()
                                                    <= CYCLE_MATCH_TOLERANCE_SEC
                                        })
                                        .cloned()
                                        .collect()
                                });
                            history_map.insert(wkey, snaps);
                        }
                    }
                    (out, checked_at, history_map, rollout_since)
                })
                .await;
            let _ = this.update(c, |b, c| {
                let card = b.usage.quota.card_mut(p);
                card.task = None;
                card.rollout_since = rollout_since;
                let changed = card
                    .last
                    .as_ref()
                    .and_then(|r| r.sample.as_ref())
                    .map(account)
                    != out.sample.as_ref().map(account);
                if changed {
                    card.expanded = false;
                    card.selected_window = None;
                }
                card.last = Some(out);
                card.checked_at = Some(checked_at);
                // A check replaces the entire account/cycle snapshot, including an
                // empty result. Never retain a previous account's curve or tween.
                card.history = history;
                card.activity = None;
                if changed {
                    let chart = b.usage.quota_chart_mut(p);
                    *chart = crate::charts::quota_trajectory::QuotaChartState {
                        bg_auto_track: chart.bg_auto_track,
                        show_local_overlay: chart.show_local_overlay,
                        ..Default::default()
                    };
                }
                c.notify();
            });
        }));
    }

    /// Opt-in 15-minute background refresh strictly for providers explicitly checked
    /// at least once by the user AND toggled ON via `15m auto-track`.
    fn maybe_auto_refresh_subscriptions(&mut self, now: i64, c: &mut Context<Self>) {
        for p in Provider::ALL {
            let auto_on = self.usage.quota_chart_mut(p).bg_auto_track;
            let card = self.usage.quota.card(p);
            if auto_on
                && card.ever_checked
                && card.task.is_none()
                && card
                    .checked_at
                    .is_some_and(|t| now.saturating_sub(t) >= AUTO_TRACK_INTERVAL_SEC)
            {
                self.check_subscription(p, c);
            }
        }
    }

    /// Optional local-activity timing histogram inside `[window_start, window_end]`
    /// (OFF by default; displayed on an independent bottom axis with explicit Product Goal #4
    /// non-quota disclaimer).
    fn local_activity_timing_bins(
        &self,
        provider: Provider,
        window_start_sec: i64,
        window_end_sec: i64,
    ) -> Vec<(f32, f32)> {
        let Some((_, index)) = &self.usage.index else {
            return Vec::new();
        };
        let span = (window_end_sec - window_start_sec).max(1) as f64;
        const BINS: usize = 36;
        let mut counts = [0_i64; BINS];
        for rec in index.records() {
            if rec.aggregate {
                continue;
            }
            let client_ok = match provider {
                Provider::Codex => rec.client.eq_ignore_ascii_case("codex"),
                Provider::Claude => {
                    rec.client.eq_ignore_ascii_case("claude")
                        || rec.client.eq_ignore_ascii_case("claude-code")
                }
                Provider::Antigravity => {
                    rec.client.eq_ignore_ascii_case("antigravity")
                        || rec.client.eq_ignore_ascii_case("antigravity-cli")
                        || rec.client.eq_ignore_ascii_case("antigravity-extension")
                }
                Provider::Grok => {
                    rec.client.eq_ignore_ascii_case("grok")
                        || rec.provider.eq_ignore_ascii_case("xai_oauth")
                }
                Provider::Copilot => rec.client.eq_ignore_ascii_case("copilot"),
            };
            if !client_ok {
                continue;
            }
            let Some(at_ms) = rec.at else { continue };
            let ts = at_ms.div_euclid(1000);
            if ts < window_start_sec || ts > window_end_sec {
                continue;
            }
            let frac = ((ts - window_start_sec) as f64 / span).clamp(0.0, 0.9999);
            let idx = (frac * BINS as f64) as usize;
            let tok = (rec.input
                + rec.output
                + rec.cache_read
                + rec.cache_write
                + rec.reasoning.unwrap_or(0))
            .max(0);
            counts[idx] += if tok > 0 { tok } else { rec.messages.max(1) };
        }
        let max_v = counts.iter().copied().max().unwrap_or(0);
        if max_v <= 0 {
            return Vec::new();
        }
        counts
            .iter()
            .enumerate()
            .filter(|&(_, &v)| v > 0)
            .map(|(i, &v)| {
                let x = (i as f32 + 0.5) / BINS as f32;
                let h = ((v as f64 / max_v as f64).sqrt()).clamp(0.08, 1.0) as f32;
                (x, h)
            })
            .collect()
    }

    // Cache the record scan across hover, drag and animation frames. The
    // rolling upper bound has one-second precision in quota_attribution.
    pub(super) fn quota_activity(
        &mut self,
        provider: Provider,
        sample: &Sample,
        window: &api::Window,
        now: i64,
    ) -> Option<Arc<WindowLocalActivity>> {
        let (revision, index) = self.usage.index.as_ref()?;
        let key = ActivityKey {
            revision: *revision,
            catalog: self.usage.workspace_revision,
            window: window.clone(),
            checked: sample.checked_at,
            stale: sample.stale,
            basis: self.usage.quota.basis,
            now,
        };
        let card = self.usage.quota.card_mut(provider);
        if let Some((old, data)) = &card.activity
            && old == &key
        {
            return Some(data.clone());
        }
        let data = Arc::new(quota_attribution::analyze_window_local_activity(
            index.records(),
            &self.usage.workspace_lookup,
            provider,
            window,
            sample.checked_at,
            sample.stale,
            key.basis,
            now,
        ));
        card.activity = Some((key, data.clone()));
        Some(data)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn quota_trajectory_section(
        &mut self,
        provider: Provider,
        active_win: &api::Window,
        active_window_label: &str,
        now: i64,
        width: f32,
        w: &Window,
        c: &Context<Self>,
    ) -> Div {
        let active_key =
            history_window_key(active_win.scope.as_deref(), active_win.duration_minutes);
        let snaps = self
            .usage
            .quota
            .card(provider)
            .history
            .get(&active_key)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let traj = active_win
            .duration_minutes
            .zip(active_win.resets_at)
            .and_then(|(dur, resets)| build_trajectory(dur, resets, now, snaps));
        let local_bins = if self.usage.quota_chart_mut(provider).show_local_overlay
            && let Some(tr) = &traj
            && let Some((rev, _)) = &self.usage.index
        {
            let key = (*rev, tr.window_start_sec, tr.window_end_sec);
            if let Some((rev, start, end, bins)) = &self.usage.quota.card(provider).overlay
                && (*rev, *start, *end) == key
            {
                bins.clone()
            } else {
                let bins = self.local_activity_timing_bins(provider, key.1, key.2);
                self.usage.quota.card_mut(provider).overlay =
                    Some((key.0, key.1, key.2, bins.clone()));
                bins
            }
        } else {
            Vec::new()
        };
        let reduced = self.reduced;
        // A provider can reorder or temporarily omit windows during a check.
        // Animate only when a changed user choice actually changes the displayed window.
        let choice = (
            self.usage.quota.window_filter,
            self.usage
                .quota
                .selected_window(provider)
                .map(str::to_owned),
        );
        let chart = self.usage.quota_chart_mut(provider);
        if chart.choice != choice && chart.selected_window.as_ref() != Some(&active_key) {
            chart.morph.request_transition();
        }
        chart.choice = choice;
        chart.selected_window = Some(active_key.clone());
        crate::charts::quota_trajectory::render_quota_trajectory(
            provider,
            chart,
            &[],
            Some(active_window_label),
            &active_key,
            active_win.used_percent,
            traj.as_ref(),
            &local_bins,
            width,
            reduced,
            w,
            c,
        )
    }

    pub(super) fn subscriptions(&mut self, width: f32, w: &Window, c: &mut Context<Self>) -> Div {
        let now = chrono::Utc::now().timestamp();
        self.maybe_auto_refresh_subscriptions(now, c);

        let chart_width = if width >= split::MIN_WIDTH {
            Some(self.usage.split.chart_width(width))
        } else {
            self.usage.split.hide();
            None
        };
        let list_width = chart_width.map_or(width, |v| width - v - 1.);
        let mut charts = Vec::new();
        let mut lists = Vec::new();
        let needle = self.usage_search.read(c).value().trim().to_lowercase();
        let mut visible = Vec::new();
        for provider in Provider::ALL {
            let name = quota_attribution::provider_label(provider);
            let (matches_filter, checked_at, has_no_sample, checking, failure, sample) = {
                let card = self.usage.quota.card(provider);
                let matches = needle.is_empty()
                    || name.to_lowercase().contains(&needle)
                    || card
                        .last
                        .as_ref()
                        .and_then(|r| r.sample.as_ref())
                        .is_some_and(|s| {
                            s.windows
                                .iter()
                                .filter_map(|w| w.scope.as_ref())
                                .any(|name| name.to_lowercase().contains(&needle))
                        });
                (
                    matches,
                    card.checked_at,
                    card.last.as_ref().is_some_and(|r| r.sample.is_none()),
                    card.task.is_some(),
                    card.last.as_ref().and_then(|r| r.failure),
                    card.last.as_ref().and_then(|r| r.sample.clone()),
                )
            };
            if !matches_filter {
                continue;
            }
            visible.push((
                provider,
                name,
                checked_at,
                has_no_sample,
                checking,
                failure,
                sample,
            ));
        }
        let untouched = !visible.is_empty() && visible.iter().all(|v| v.2.is_none() && !v.4);
        let selected = self
            .usage
            .location
            .quota_provider
            .filter(|p| visible.iter().any(|v| v.0 == *p))
            .or_else(|| {
                visible
                    .iter()
                    .find(|v| v.6.is_some())
                    .or(visible.first())
                    .map(|v| v.0)
            });
        for (index, (provider, name, checked_at, has_no_sample, checking, failure, sample)) in
            visible.into_iter().enumerate()
        {
            let mut pair = Pair {
                index,
                list_width,
                chart_width,
                chart: None,
                compact_meta: None,
            };
            let active = selected == Some(provider);
            let mut content = col().min_w_0().w_full();
            let provider_header = |plot: bool| {
                let target = tr(if plot {
                    Msg::UsageQuotaLimits
                } else {
                    Msg::UsageQuotaTrajectory
                });
                let label = format!("{name} · {target}");
                let mut heading = strip()
                    .bg(rgb(if active && chart_width.is_some() && !untouched {
                        SELECTED
                    } else {
                        SURFACE_DIM
                    }))
                    .py(px(6.));
                if chart_width.is_some() && !untouched {
                    heading = heading.child(
                        raw_control(
                            format!("quota-link-{plot}-{provider:?}"),
                            label.clone(),
                            active,
                            c,
                            move |b, _, _| {
                                b.usage.location.quota_provider = Some(provider);
                                let peer = if plot {
                                    &b.usage.sub_scroll
                                } else {
                                    &b.usage.chart_scroll
                                };
                                peer.scroll_to_top_of_item(index);
                            },
                        )
                        .aria_selected(active)
                        .debug_selector(move || format!("quota-link-{plot}-{provider:?}"))
                        .tooltip(tip(label))
                        .h(px(24.))
                        .gap(px(6.))
                        .px(px(5.))
                        .child(provider_icon::icon_svg(
                            provider_icon::resolve(name, None),
                            15.,
                        ))
                        .child(
                            txt(name, 13., if active { ACCENT } else { TEXT })
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .child(txt(target, 11., SUB))
                        .child(glyph(
                            if plot { "arrow-right" } else { "arrow-left" },
                            SUB,
                            12.,
                        )),
                    );
                } else {
                    heading = heading
                        .child(provider_icon::icon_svg(
                            provider_icon::resolve(name, None),
                            15.,
                        ))
                        .child(txt(name, 13., TEXT).font_weight(FontWeight::SEMIBOLD));
                }
                heading.child(div().flex_1())
            };
            let mut head = provider_header(false);
            let plot_head = chart_width.map(|_| provider_header(true));
            if let Some(ts) = checked_at
                && has_no_sample
            {
                head = head.child(mono(
                    format!("{} {}", tr(Msg::UsageSubLastChecked), local_time(ts)),
                    11.,
                    SUB,
                ));
            }
            if !checking {
                head = head.child(compact_button(
                    format!("quota-check-{provider:?}"),
                    fmt(Msg::UsageSubCheckProvider, &[("name", name)]),
                    false,
                    c,
                    move |b, _, c| b.check_subscription(provider, c),
                ));
            } else {
                head = head.child(txt(tr(Msg::SettingsUpdatesCheckingEllipsis), 11., SUB));
            }
            content = content.child(line()).child(head);
            if failure.is_some() || sample.is_some() {
                if let Some(f) = failure {
                    let mut warning = strip();
                    // A retained sample has its own measurement time below.
                    if let Some(ts) = checked_at.filter(|_| sample.is_some()) {
                        warning = warning.child(mono(local_time(ts), 11., AMBER));
                    }
                    content = content.child(warning.child(txt(reason(f), 12., AMBER)));
                }
                if let Some(s) = &sample {
                    content =
                        content.child(self.subscription_data(provider, s, now, &mut pair, w, c));
                }
            } else if !checking {
                content = content.child(
                    txt(tr(Msg::UsageSubNotChecked), 11.5, SUB)
                        .px(px(14.))
                        .py(px(6.)),
                );
            }
            if provider == Provider::Claude {
                content = content.child(
                    strip()
                        .child(txt(tr(Msg::UsageSubClaudeResetsNote), 11.5, SUB))
                        .child(compact_button(
                            "claude-settings",
                            tr(Msg::UsageSubClaudeSettingsUsage),
                            false,
                            c,
                            |_, _, c| c.open_url("https://claude.ai/settings/usage"),
                        )),
                );
            }
            lists.push(content);
            if let Some(heading) = plot_head {
                let plot = pair.chart.unwrap_or_else(|| {
                    let message = if checking {
                        tr(Msg::SettingsUpdatesCheckingEllipsis)
                    } else if let Some(f) = failure {
                        reason(f)
                    } else if sample.is_none() {
                        tr(Msg::UsageSubNotChecked)
                    } else if sample.as_ref().is_some_and(|s| s.windows.is_empty()) {
                        tr(Msg::UsageSubWindowsUnavailable)
                    } else {
                        super::quota_breakdown::unmatched(self.usage.quota.window_filter)
                    };
                    txt(message, 11.5, SUB)
                        .px(px(14.))
                        .py(px(9.))
                        .whitespace_normal()
                });
                charts.push(
                    col()
                        .w_full()
                        .min_w_0()
                        .child(line())
                        .child(heading)
                        .child(plot),
                );
            }
        }
        let mut panes = row()
            .relative()
            .items_stretch()
            .gap_0()
            .flex_1()
            .min_h_0()
            .min_w_0();
        if lists.is_empty() {
            lists.push(txt(tr(Msg::UsageTableNoMatchingRows), 12., SUB).p(px(14.)));
        }
        if untouched {
            charts.clear();
            charts.push(
                col()
                    .p(px(16.))
                    .gap(px(8.))
                    .child(title(crate::charts::copy::trajectory_title()))
                    .child(
                        txt(crate::charts::copy::trajectory_empty(), 12., SUB).whitespace_normal(),
                    ),
            );
        }
        if let Some(chart) = chart_width {
            panes = panes
                .child(
                    div()
                        .id("quota-charts")
                        .debug_selector(|| "quota-charts".into())
                        .w(px(chart))
                        .flex_none()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.usage.chart_scroll)
                        .children(charts),
                )
                .child(div().flex_none().w(px(1.)).bg(rgb(LINE)));
        }
        panes = panes.child(
            div()
                .id("usage-subscriptions")
                .debug_selector(|| "quota-lists".into())
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_y_scroll()
                .track_scroll(&self.usage.sub_scroll)
                .children(lists),
        );
        if let Some(chart) = chart_width {
            panes = self.usage.split.finish_panes(panes, chart, w, c);
        }
        col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(BG))
            .child(self.usage_header(false, c))
            .child(self.quota_controls(c))
            .child(line())
            .child(panes)
    }

    fn subscription_data(
        &mut self,
        p: Provider,
        s: &Sample,
        now: i64,
        pair: &mut Pair,
        w: &Window,
        c: &Context<Self>,
    ) -> Div {
        let expanded = self.usage.quota.card(p).expanded;
        let account = s
            .account
            .as_ref()
            .map(|a| {
                format!(
                    "{} {}",
                    tr(Msg::UsageSubAccount),
                    a.chars().take(6).collect::<String>()
                )
            })
            .unwrap_or_else(|| tr(Msg::UsageSubCurrentAccount).into());
        let stale = s.stale || now.saturating_sub(s.checked_at) > 300;
        let mut meta = strip()
            .child(txt(account, 12., TEXT))
            .children(s.plan.as_ref().map(|v| tag(v.clone(), SUB)))
            .child(txt(
                format!(
                    "{} · {}",
                    if stale {
                        tr(Msg::UsageSubStaleResult)
                    } else {
                        tr(Msg::UsageSubLastChecked)
                    },
                    local_time(s.checked_at)
                ),
                11.,
                if stale { AMBER } else { SUB },
            ));

        // Keep banked resets and `Details (N)` on the summary line so they remain
        // immediately visible above the breakdown table even at 820x540 compact height.
        let count = s
            .banked
            .map(|v| v.to_string())
            .unwrap_or_else(|| "—".into());
        meta = meta
            .child(div().w(px(1.)).h(px(12.)).mx(px(2.)).bg(rgb(LINE)))
            .child(txt(tr(Msg::UsageSubBankedResets), 11.5, SUB))
            .child(mono(count, 12., TEXT));
        if let Some(credits) = &s.credits {
            if let Some(ts) = credits
                .iter()
                .filter_map(|v| v.expires_at)
                .filter(|ts| *ts > now)
                .min()
            {
                meta = meta.child(txt(
                    format!("{} · {}", tr(Msg::UsageSubNextExpiry), local_time(ts)),
                    11.,
                    SUB,
                ));
            }
            if !credits.is_empty() {
                meta = meta.child(compact_button(
                    format!("quota-credits-{p:?}"),
                    format!("{} ({})", tr(Msg::CommonDetails), credits.len()),
                    expanded,
                    c,
                    move |b, _, _| b.usage.quota.card_mut(p).expanded ^= true,
                ));
            } else {
                meta = meta.child(txt(tr(Msg::UsageSubNoDetailsReturned), 11., SUB));
            }
        } else if s.banked.is_some() {
            meta = meta.child(txt(tr(Msg::UsageSubExpiryDetailsUnavailable), 11., SUB));
        }
        if let Some(ec) = &s.extra_credits {
            let val = if ec.unlimited {
                tr(Msg::UsageSubCreditsUnlimited).to_owned()
            } else if let Some(bal) = ec.balance {
                fmt_credits_balance(bal)
            } else {
                tr(Msg::UsageSubCreditsAvailable).to_owned()
            };
            meta = meta.child(
                row()
                    .flex_none()
                    .gap(px(5.))
                    .px(px(7.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .bg(rgb(SURFACE_DIM))
                    .border_1()
                    .border_color(rgb(BORDER_CARD))
                    .debug_selector(move || format!("quota-extra-credits-{p:?}"))
                    .child(txt(tr(Msg::UsageSubExtraCredits), 11., SUB))
                    .child(mono(val, 11.5, TEXT).font_weight(FontWeight::SEMIBOLD)),
            );
        }

        let mut out = col().w_full().min_w_0().child(meta);
        if expanded && let Some(credits) = &s.credits {
            for credit in credits {
                let expiry = credit
                    .expires_at
                    .map(|ts| {
                        format!(
                            "{} · {}",
                            local_time(ts),
                            if credit.expired || ts <= now {
                                tr(Msg::UsageSubExpired)
                            } else {
                                tr(Msg::UsageSubExpires)
                            }
                        )
                    })
                    .unwrap_or_else(|| {
                        if credit.expired {
                            tr(Msg::UsageSubExpired)
                        } else {
                            tr(Msg::UsageSubExpiryUnavailable)
                        }
                        .into()
                    });
                out = out.child(
                    strip()
                        .bg(rgb(SURFACE_DIM))
                        .child(txt(
                            credit.kind.clone().unwrap_or_else(|| "—".into()),
                            11.5,
                            TEXT,
                        ))
                        .child(mono(expiry, 11.5, SUB)),
                );
            }
        }
        if s.windows.is_empty() {
            out = out.child(
                txt(tr(Msg::UsageSubWindowsUnavailable), 12., SUB)
                    .px(px(14.))
                    .py(px(6.)),
            );
        } else {
            if pair.chart_width.is_none()
                && f32::from(w.viewport_size().height) <= 620.
                && !expanded
            {
                pair.compact_meta = Some(out);
                return self.quota_windows_and_breakdown(p, s, now, pair, w, c);
            }
            out = out.child(self.quota_windows_and_breakdown(p, s, now, pair, w, c));
        }
        out
    }
}
