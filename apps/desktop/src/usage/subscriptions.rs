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

fn quota_now() -> i64 {
    #[cfg(all(target_os = "macos", feature = "visual-tests"))]
    if let Some(at) = qa_clock() {
        // A separate clock lets a passive fixture advance a subscription cycle.
        return aitm::ipc::dir()
            .ok()
            .and_then(|dir| std::fs::read_to_string(dir.join("qa-quota-sec")).ok())
            .and_then(|v| v.trim().parse().ok())
            .unwrap_or(at / 1000);
    }
    chrono::Utc::now().timestamp()
}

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

/// A viewport hint never changes the user's provider, selected window or focus.
/// ScrollHandle stores child bounds before applying the current scroll offset.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Viewport {
    only: Option<usize>,
    clipped: Option<usize>,
}

impl Viewport {
    fn read(scroll: &ScrollHandle) -> Self {
        let view = scroll.bounds();
        // Wheel deltas can overshoot the content before GPUI clamps them in prepaint.
        let offset = scroll.offset().y.clamp(-scroll.max_offset().y, px(0.));
        let mut visible = (0..Provider::ALL.len()).filter_map(|i| {
            let bounds = scroll.bounds_for_item(i)?;
            let top = bounds.top() + offset;
            (top < view.bottom() && bounds.bottom() + offset > view.top()).then_some((i, top))
        });
        let Some((first, top)) = visible.next() else {
            return Self::default();
        };
        Self {
            only: visible.next().is_none().then_some(first),
            clipped: (top < view.top() - px(1.)).then_some(first),
        }
    }

    // GPUI applies jumps and clamps scroll offsets during prepaint, after render.
    // Repaint once when layout changed which provider is visible.
    fn watch(self, scroll: ScrollHandle) -> Div {
        div().on_children_prepainted(move |_, w, _| {
            if Self::read(&scroll) != self {
                w.request_animation_frame();
            }
        })
    }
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

// Current account only. Historical rollouts have no independently verified
// account identity and can draw the curve but never raise an alert.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Risk {
    Reached,
    BeforeReset(i64),
    High,
    Insufficient,
    Measured,
}

fn assessment(
    provider: Provider,
    sample: &Sample,
    win: &api::Window,
    history: &[QuotaSnapshot],
    now: i64,
) -> Option<(Risk, Option<quota_history::QuotaProjection>)> {
    use quota_history::ProjectionKind;
    let (duration, reset) = win.duration_minutes.zip(win.resets_at)?;
    let start = reset.checked_sub(duration.checked_mul(60)?)?;
    let pct = win.used_percent.filter(|v| v.is_finite() && *v >= 0.)?;
    if duration <= 0
        || sample.stale
        || !(start..reset).contains(&sample.checked_at)
        || sample.checked_at > now
        || now >= reset
        || now.saturating_sub(sample.checked_at) > 300
        || sample
            .windows
            .iter()
            .filter(|other| {
                quota_attribution::window_key(other) == quota_attribution::window_key(win)
            })
            .count()
            != 1
    {
        return None;
    }
    if pct >= 100. {
        return Some((Risk::Reached, None));
    }
    let fallback = if pct >= 80. {
        Risk::High
    } else {
        Risk::Insufficient
    };
    let Some(key) = sample.account_key.as_deref().filter(|s| !s.is_empty()) else {
        return Some((fallback, None));
    };
    let scope = normalize_scope(win.scope.as_deref());
    let mut points: Vec<_> = history
        .iter()
        .filter(|p| {
            p.provider == provider_key(provider)
                && p.account_key == key
                && p.scope == scope
                && p.duration_minutes == duration
                && p.resets_at_sec == reset
                && !p.stale
                && p.provenance == QuotaProvenance::ProviderRpc
                && (start..=sample.checked_at).contains(&p.observed_at_sec)
        })
        .cloned()
        .collect();
    points.push(QuotaSnapshot {
        provider: provider_key(provider).into(),
        account_key: key.into(),
        scope,
        duration_minutes: duration,
        resets_at_sec: reset,
        observed_at_sec: sample.checked_at,
        used_percent: pct,
        stale: false,
        provenance: QuotaProvenance::ProviderRpc,
    });
    points.sort_unstable_by_key(|p| p.observed_at_sec);
    if points
        .iter()
        .any(|p| !p.used_percent.is_finite() || !(0.0..=100.0).contains(&p.used_percent))
        || points.windows(2).any(|w| {
            w[0].used_percent > w[1].used_percent
                || w[0].observed_at_sec == w[1].observed_at_sec
                    && w[0].used_percent != w[1].used_percent
        })
        || sample.checked_at.saturating_sub(points[0].observed_at_sec) < 300
    {
        return Some((fallback, None));
    }
    let projection = build_trajectory(duration, reset, now, &points)?.projection;
    if !matches!(
        projection.kind,
        ProjectionKind::RecentBurnRate | ProjectionKind::FlatNoRecentBurn
    ) {
        return Some((fallback, None));
    }
    let risk = match projection.projected_exhaustion_sec {
        Some(t) if t <= now => return Some((fallback, None)),
        Some(t) if t < reset => Risk::BeforeReset(t),
        _ if pct >= 80. => Risk::High,
        _ => Risk::Measured,
    };
    Some((risk, Some(projection)))
}

struct Priority {
    provider: Provider,
    index: usize,
    clear_search: bool,
    identity: (Option<String>, Option<String>),
    checked: i64,
    window: api::Window,
    risk: Risk,
}
impl Priority {
    fn render(self, c: &Context<Board>) -> Div {
        let Self {
            provider,
            index,
            clear_search,
            identity,
            checked,
            window,
            risk,
        } = self;
        let name = quota_attribution::provider_label(provider);
        let pct = window.used_percent.unwrap_or_default();
        let reset = window.resets_at.unwrap_or_default();
        let display = identity
            .1
            .as_ref()
            .map(|v| v.chars().take(6).collect::<String>())
            .unwrap_or_else(|| tr(Msg::UsageSubCurrentAccount).into());
        let scope = window
            .scope
            .as_deref()
            .filter(|v| !v.eq_ignore_ascii_case(provider_key(provider)))
            .unwrap_or("");
        let window_name = super::quota_breakdown::duration_badge(window.duration_minutes);
        let (title, color) = match risk {
            Risk::Reached => (Msg::QuotaReached, RED),
            Risk::BeforeReset(_) => (Msg::QuotaExpected, AMBER),
            Risk::High => (Msg::QuotaHigh, AMBER),
            Risk::Insufficient => (Msg::QuotaInsufficient, SUB),
            Risk::Measured => (Msg::QuotaMeasured, SUB),
        };
        let window_name = format!("{scope} {window_name}");
        let label = format!(
            "{name} · {} · {}%",
            window_name.trim(),
            crate::charts::quota_trajectory::percent_value(pct)
        );
        let mut details = fmt(Msg::UsageQuotaResetAtLine, &[("ts", &brief_time(reset))]);
        if let Risk::BeforeReset(ts) = risk {
            details = format!("{} · {details}", brief_time(ts));
        }
        let action = tr(Msg::QuotaView);
        let checked_label = format!("{} {}", tr(Msg::UsageSubLastChecked), local_time(checked));
        let ax = format!(
            "{} · {label} · {display} · {details} · {checked_label} · {} · {action}",
            tr(title),
            tr(Msg::QuotaAllProviders)
        );
        let identity_visible = identity.1.is_some();
        let tip_text = ax.clone();
        let btn = raw_control("quota-priority", ax, false, c, move |b, w, c| {
            let card = b.usage.quota.card(provider);
            if !card.last.as_ref().is_some_and(|o| {
                o.failure.is_none()
                    && o.sample.as_ref().is_some_and(|s| {
                        account(s) == identity
                            && s.checked_at == checked
                            && s.windows.contains(&window)
                            && assessment(provider, s, &window, &[], quota_now()).is_some()
                    })
            }) {
                return;
            }
            if clear_search {
                b.usage_search.update(c, |s, c| s.set_value("", w, c));
            }
            if !b.usage.quota.window_filter.matches(window.duration_minutes) {
                b.usage.quota.window_filter = WindowFilter::All;
            }
            let key = quota_attribution::window_key(&window);
            b.usage.quota.window_focus(provider, &key, c).focus(w, c);
            b.usage.quota.set_selected_window(provider, key);
            b.usage.location.quota_provider = Some(provider);
            b.usage.quota_chart_mut(provider).hovered_point = None;
            b.usage.sub_scroll.scroll_to_top_of_item(index);
            b.usage.chart_scroll.scroll_to_top_of_item(index);
        })
        .debug_selector(|| "quota-priority".into())
        .w_full()
        .h_auto()
        .px(px(10.))
        .py(px(5.))
        .gap(px(8.))
        .tooltip(tip(tip_text))
        .bg(tint(color, 0.09))
        .border_color(tint(color, 0.40))
        .child(
            row()
                .flex_1()
                .min_w_0()
                .gap(px(8.))
                .flex_wrap()
                .child(txt(tr(Msg::QuotaAllProviders), 11., SUB))
                .child(tag(tr(title), color))
                .child(
                    txt(label, 12., TEXT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_normal()
                        .max_w_full(),
                )
                .when(identity_visible, |r| r.child(txt(display, 11., SUB)))
                .child(
                    txt(details, 11.5, TEXT_SOFT)
                        .whitespace_normal()
                        .max_w_full(),
                ),
        )
        .child(
            txt(action, 11.5, ACCENT)
                .flex_none()
                .font_weight(FontWeight::SEMIBOLD),
        );
        col().w_full().flex_none().px(px(12.)).pt(px(5.)).child(btn)
    }
}

type Overlay = (i64, i64, i64, Vec<(f32, f32)>);

#[derive(Default)]
struct Card {
    window_focus: std::cell::RefCell<BTreeMap<String, FocusHandle>>,
    activity_details: bool,
    session_focus: std::cell::RefCell<BTreeMap<Key, FocusHandle>>,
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
    // Schedule only a redraw. Provider checks remain opt-in at the existing cadence.
    boundary: Option<(i64, Task<()>)>,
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

    pub(super) fn window_focus(&self, p: Provider, key: &str, c: &Context<Board>) -> FocusHandle {
        self.card(p)
            .window_focus
            .borrow_mut()
            .entry(key.to_owned())
            .or_insert_with(|| c.focus_handle().tab_stop(true))
            .clone()
    }
    pub(super) fn activity_details(&self, p: Provider) -> bool {
        self.card(p).activity_details
    }
    pub(super) fn toggle_activity_details(&mut self, p: Provider) {
        self.card_mut(p).activity_details ^= true;
    }

    pub(super) fn session_focus(
        &self,
        p: Provider,
        session: &Key,
        c: &Context<Board>,
    ) -> FocusHandle {
        self.card(p)
            .session_focus
            .borrow_mut()
            .entry(session.clone())
            .or_insert_with(|| c.focus_handle().tab_stop(true))
            .clone()
    }
    pub(super) fn has_period(&self, p: Provider, filter: WindowFilter) -> bool {
        self.card(p)
            .last
            .as_ref()
            .and_then(|o| o.sample.as_ref())
            .is_some_and(|s| s.windows.iter().any(|w| filter.matches(w.duration_minutes)))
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
fn brief_time(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|v| {
            v.with_timezone(&chrono::Local)
                .format("%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}
pub(super) fn local_time(ts: i64) -> String {
    chrono::DateTime::from_timestamp(ts, 0)
        .map(|v| {
            v.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M %:z")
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
                    let checked_at = quota_now();
                    #[cfg(all(target_os = "macos", feature = "visual-tests"))]
                    let out = {
                        let mut out = out;
                        if qa_clock().is_some()
                            && out.failure.is_none()
                            && let Some(s) = &mut out.sample
                            && !s.stale
                        {
                            s.checked_at = checked_at;
                        }
                        out
                    };
                    if identity.is_some() && identity != out.sample.as_ref().map(account)
                        || out.failure == Some(Failure::AccountChanged)
                    {
                        rollout_since = Some(quota_now());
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
                    card.session_focus.get_mut().clear();
                    card.window_focus.get_mut().clear();
                    card.activity_details = false;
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
        reading: crate::charts::quota_trajectory::Reading,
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
        let mut traj = active_win
            .duration_minutes
            .zip(active_win.resets_at)
            .and_then(|(dur, resets)| build_trajectory(dur, resets, now, snaps));
        if let Some(t) = &mut traj {
            let projection = self
                .usage
                .quota
                .card(provider)
                .last
                .as_ref()
                .filter(|o| o.failure.is_none())
                .and_then(|o| o.sample.as_ref())
                .and_then(|s| assessment(provider, s, active_win, snaps, now))
                .and_then(|v| v.1);
            t.projection = projection.unwrap_or(quota_history::QuotaProjection {
                kind: quota_history::ProjectionKind::TooEarly,
                slope_pct_per_hour: None,
                projected_exhaustion_sec: None,
                projected_end_percent: None,
                sample_count: 0,
            });
        }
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
        let checked = self
            .usage
            .quota
            .card(provider)
            .last
            .as_ref()
            .and_then(|o| o.sample.as_ref())
            .map_or(now, |s| s.checked_at);
        let chart = self.usage.quota_chart_mut(provider);
        if chart.choice != choice && chart.selected_window.as_ref() != Some(&active_key) {
            chart.morph.request_transition();
        }
        chart.choice = choice;
        chart.selected_window = Some(active_key.clone());
        crate::charts::quota_trajectory::render_quota_trajectory(
            provider,
            chart,
            checked,
            active_window_label,
            &active_key,
            reading,
            traj.as_ref(),
            &local_bins,
            width,
            reduced,
            w,
            c,
        )
    }

    pub(super) fn subscriptions(&mut self, width: f32, w: &Window, c: &mut Context<Self>) -> Div {
        let now = quota_now();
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
        let mut best: Option<Priority> = None;
        let mut boundaries = Vec::new();
        for (all_index, provider) in Provider::ALL.into_iter().enumerate() {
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
            // Rank the full inventory independently of the visible period, search and selection.
            if let Some(s) = &sample {
                boundaries.push(s.checked_at.saturating_add(301));
                for win in &s.windows {
                    boundaries.extend(win.resets_at);
                    if failure.is_some() {
                        continue;
                    }
                    let key = history_window_key(win.scope.as_deref(), win.duration_minutes);
                    let history = self
                        .usage
                        .quota
                        .card(provider)
                        .history
                        .get(&key)
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    let Some((risk, _)) = assessment(provider, s, win, history, now) else {
                        continue;
                    };
                    if let Risk::BeforeReset(at) = risk {
                        boundaries.push(at);
                    }
                    if best.as_ref().is_none_or(|prior| {
                        risk < prior.risk
                            || risk == prior.risk && win.used_percent > prior.window.used_percent
                    }) {
                        best = Some(Priority {
                            provider,
                            index: if matches_filter {
                                visible.len()
                            } else {
                                all_index
                            },
                            clear_search: !matches_filter,
                            identity: account(s),
                            checked: s.checked_at,
                            window: win.clone(),
                            risk,
                        });
                    }
                }
            }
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
        let deadline = boundaries.into_iter().filter(|t| *t > now).min();
        if self.usage.quota.boundary.as_ref().map(|v| v.0) != deadline {
            self.usage.quota.boundary = deadline.map(|at| {
                (
                    at,
                    c.spawn(async move |this, c| {
                        c.background_executor()
                            .timer(Duration::from_secs(at.saturating_sub(now).min(86400) as u64))
                            .await;
                        let _ = this.update(c, |board, c| {
                            board.usage.quota.boundary = None;
                            if board.page == Page::Usage
                                && board.usage.location.screen == Screen::Subscriptions
                            {
                                c.notify();
                            }
                        });
                    }),
                )
            });
        }
        let list_view = Viewport::read(&self.usage.sub_scroll);
        let chart_view = Viewport::read(&self.usage.chart_scroll);
        let providers: Vec<_> = visible.iter().map(|v| v.0).collect();
        let mut context = row().gap(px(12.)).min_w_0().flex_1();
        for (pane, view) in [("chart", chart_view), ("list", list_view)] {
            let plot = pane == "chart";
            if plot && chart_width.is_none() {
                continue;
            }
            let Some(&provider) = view.clipped.and_then(|index| providers.get(index)) else {
                continue;
            };
            let section = if chart_width.is_none() {
                String::new()
            } else {
                format!(
                    "{} ",
                    tr(if plot {
                        Msg::UsageQuotaTrajectory
                    } else {
                        Msg::UsageQuotaLimits
                    })
                )
            };
            let name = quota_attribution::provider_label(provider);
            let text = format!("{section}{} · {name}", tr(Msg::QuotaTop));
            let id = format!("quota-top-{pane}-{provider:?}");
            context = context.child(
                txt(text.clone(), 11.5, TEXT_SOFT)
                    .min_w_0()
                    .flex_shrink_1()
                    .truncate()
                    .id(id.clone())
                    .accessibility_id(id.clone())
                    .role(Role::Label)
                    .aria_label(text)
                    .debug_selector(move || id.clone()),
            );
        }
        let controls = self.quota_controls(&providers, context, c);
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
        // Anchored above both scroll views so expanding a provider cannot move the switcher.
        let switcher = (width < 1120. && visible.len() > 1).then(|| {
            let mut tabs = row()
                .w_full()
                .flex_none()
                .px(px(12.))
                .py(px(4.))
                .gap(px(4.))
                .bg(rgb(SURFACE_DIM))
                .child(txt(tr(Msg::QuotaJump), 11.5, SUB).flex_none());
            for (i, (provider, name, ..)) in visible.iter().enumerate() {
                let provider = *provider;
                // Jump targets are not tabs. Multiple visible providers or
                // independently scrolled panes have no single current target.
                let active = chart_width.is_none() && list_view.only == Some(i);
                tabs = tabs.child(
                    control(
                        format!("quota-switch-{provider:?}"),
                        *name,
                        active,
                        c,
                        move |b, _, _| {
                            b.usage.location.quota_provider = Some(provider);
                            b.usage.sub_scroll.scroll_to_top_of_item(i);
                            b.usage.chart_scroll.scroll_to_top_of_item(i);
                        },
                    )
                    .debug_selector(move || format!("quota-switch-{provider:?}"))
                    .when(active, |button| {
                        button.child(
                            div()
                                .size(px(5.))
                                .rounded_full()
                                .bg(rgb(ACCENT))
                                .debug_selector(move || format!("quota-visible-{provider:?}")),
                        )
                    })
                    .flex_1()
                    .min_w_0()
                    .justify_center()
                    .gap(px(5.))
                    .tooltip(tip(*name))
                    .child(provider_icon::icon_svg(
                        provider_icon::resolve(name, None),
                        14.,
                    ))
                    .child(
                        txt(*name, 11.5, if active { ACCENT } else { SUB })
                            .min_w_0()
                            .flex_shrink_1()
                            .truncate(),
                    ),
                );
            }
            tabs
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
                    .bg(rgb(if active && !untouched {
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
                        .child(txt(
                            tr(if plot {
                                Msg::UsageQuotaTrajectory
                            } else {
                                Msg::UsageQuotaLimits
                            }),
                            11.,
                            SUB,
                        ))
                        .when(active && plot, |r| {
                            r.child(txt(tr(Msg::QuotaSelected), 11., ACCENT))
                        }),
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
                    fmt(
                        Msg::UsageSubCheckProvider,
                        &[(
                            "name",
                            if provider == Provider::Codex {
                                "Codex"
                            } else {
                                name
                            },
                        )],
                    ),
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
                    let mut display = s.clone();
                    display.stale |= failure.is_some()
                        || s.checked_at > now
                        || now.saturating_sub(s.checked_at) > 300;
                    if display.stale {
                        let text = format!(
                            "{} · {} {}",
                            tr(Msg::UsageCurrentUnknown),
                            tr(Msg::UsageLastSample),
                            local_time(s.checked_at)
                        );
                        content = content.child(
                            txt(text.clone(), 12., AMBER)
                                .id(format!("quota-unverified-{provider:?}"))
                                .role(Role::Label)
                                .aria_label(text)
                                .px(px(14.))
                                .py(px(4.))
                                .whitespace_normal(),
                        );
                    }
                    content = content
                        .child(self.subscription_data(provider, &display, now, &mut pair, w, c));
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
                        .when_some(failure.filter(|_| sample.is_some()), |d, f| {
                            d.child(txt(reason(f), 11.5, AMBER).px(px(14.)).whitespace_normal())
                        })
                        .child(plot),
                );
            }
        }
        // Key events bubble from the focused control to its own scroll pane.
        let scroll_keys = |handle: ScrollHandle| {
            move |e: &KeyDownEvent, w: &mut Window, c: &mut App| {
                if !e.keystroke.modifiers.modified()
                    && crate::virtual_rows::scroll_key(&handle, &e.keystroke.key)
                {
                    c.stop_propagation();
                    w.refresh();
                }
            }
        };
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
                    chart_view
                        .watch(self.usage.chart_scroll.clone())
                        .id("quota-charts")
                        .debug_selector(|| "quota-charts".into())
                        .w(px(chart))
                        .flex_none()
                        .min_h_0()
                        .overflow_y_scroll()
                        .on_key_down(scroll_keys(self.usage.chart_scroll.clone()))
                        .track_scroll(&self.usage.chart_scroll)
                        .children(charts),
                )
                .child(div().flex_none().w(px(1.)).bg(rgb(LINE)));
        }
        panes = panes.child(
            list_view
                .watch(self.usage.sub_scroll.clone())
                .id("usage-subscriptions")
                .debug_selector(|| "quota-lists".into())
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_y_scroll()
                .on_key_down(scroll_keys(self.usage.sub_scroll.clone()))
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
            .children(
                best.filter(|p| {
                    matches!(p.risk, Risk::Reached | Risk::BeforeReset(_) | Risk::High)
                })
                .map(|v| v.render(c)),
            )
            .child(controls)
            .children(switcher)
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
        let stale = s.stale || s.checked_at > now || now.saturating_sub(s.checked_at) > 300;
        let mut meta = strip()
            .child(txt(account, 12., TEXT))
            .children(s.plan.as_ref().map(|v| tag(v.clone(), SUB)))
            .when(!stale, |row| {
                row.child(
                    txt(
                        format!(
                            "{} · {}",
                            tr(Msg::UsageSubLastChecked),
                            local_time(s.checked_at)
                        ),
                        11.,
                        SUB,
                    )
                    .whitespace_normal()
                    .max_w_full(),
                )
            });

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

#[cfg(test)]
mod priority_tests {
    use super::*;
    const NOW: i64 = 1_800_000_000;

    fn report(duration: i64, used: f64, reset: i64) -> Sample {
        Sample {
            account: None,
            account_key: Some("team".into()),
            plan: None,
            checked_at: NOW,
            stale: false,
            windows: vec![api::Window {
                scope: Some("base".into()),
                duration_minutes: Some(duration),
                used_percent: Some(used),
                resets_at: Some(reset),
            }],
            banked: Some(3),
            credits: None,
            extra_credits: Some(api::ExtraCredits {
                has_credits: true,
                unlimited: false,
                balance: Some(50.),
            }),
        }
    }
    fn prior(provider: Provider, s: &Sample, used: f64) -> QuotaSnapshot {
        QuotaSnapshot {
            provider: provider_key(provider).into(),
            account_key: "team".into(),
            scope: "base".into(),
            duration_minutes: s.windows[0].duration_minutes.unwrap(),
            resets_at_sec: s.windows[0].resets_at.unwrap(),
            observed_at_sec: NOW - 1800,
            used_percent: used,
            stale: false,
            provenance: QuotaProvenance::ProviderRpc,
        }
    }
    fn risk(p: Provider, s: &Sample, h: &[QuotaSnapshot]) -> Option<Risk> {
        assessment(p, s, &s.windows[0], h, NOW).map(|v| v.0)
    }
    #[core::prelude::v1::test]
    fn fresh_confirmed_then_earliest_depletion_then_high_usage_across_providers() {
        let short = report(300, 90., NOW + 300);
        let weekly = report(10080, 60., NOW + 86400);
        for p in Provider::ALL {
            let high = risk(p, &short, &[prior(p, &short, 89.)]).unwrap();
            let early = risk(p, &weekly, &[prior(p, &weekly, 40.)]).unwrap();
            assert_eq!(high, Risk::High);
            assert_eq!(early, Risk::BeforeReset(NOW + 3600));
            assert!(Risk::Reached < early && early < Risk::BeforeReset(NOW + 7200) && early < high);
            for pct in [100., 127.] {
                assert_eq!(
                    risk(p, &report(300, pct, NOW + 1), &[]),
                    Some(Risk::Reached)
                );
            }
            assert_eq!(
                risk(p, &report(300, 0., NOW + 1), &[]),
                Some(Risk::Insufficient)
            );
        }
    }
    #[core::prelude::v1::test]
    fn quota_weekly_forecast_uses_only_two_checks_among_432_logs() {
        let p = Provider::Codex;
        let s = report(10080, 53., NOW + 604800 - 35160);
        let mut first = prior(p, &s, 6.);
        first.observed_at_sec = NOW - 27360;
        let mut points: Vec<_> = (0..432)
            .map(|i| QuotaSnapshot {
                provenance: QuotaProvenance::CodexRollout,
                observed_at_sec: NOW - 34600 + i * 79,
                used_percent: 52.5 * i as f64 / 432.,
                ..first.clone()
            })
            .collect();
        assert_eq!(risk(p, &s, &points), Some(Risk::Insufficient));
        points.push(first);
        let (r, projection) = assessment(p, &s, &s.windows[0], &points, NOW).unwrap();
        assert_eq!(r, Risk::BeforeReset(NOW + 27360));
        assert_eq!(projection.unwrap().sample_count, 2);
    }

    #[core::prelude::v1::test]
    fn priority_expires_between_manual_and_background_checks() {
        let sample = report(10080, 100., NOW + 86400);
        for age in [0, 300, 301, 899, 900] {
            let result = assessment(
                Provider::Claude,
                &sample,
                &sample.windows[0],
                &[],
                NOW + age,
            );
            assert_eq!(result.is_some(), age <= 300);
        }
    }
    #[core::prelude::v1::test]
    fn missing_mixed_declining_stale_and_reset_samples_do_not_predict() {
        let p = Provider::Codex;
        let s = report(10080, 60., NOW + 86400);
        for i in 0..10 {
            let mut point = prior(p, &s, 40.);
            match i {
                0 => point.provider = "claude".into(),
                1 => point.account_key = "other".into(),
                2 => point.scope = "model".into(),
                3 => point.resets_at_sec -= 1,
                4 => point.observed_at_sec = NOW - 299,
                5 => point.observed_at_sec = NOW + 1,
                6 => point.stale = true,
                7 => point.provenance = QuotaProvenance::CodexRollout,
                8 => point.used_percent = 80.,
                _ => point.duration_minutes = 300,
            }
            assert_eq!(risk(p, &s, &[point]), Some(Risk::Insufficient), "{i}");
        }
        for i in 0..7 {
            let mut changed = s.clone();
            match i {
                0 => changed.stale = true,
                1 => changed.checked_at = NOW - 301,
                2 => changed.checked_at += 1,
                3 => changed.windows[0].used_percent = None,
                4 => changed.windows[0].resets_at = Some(NOW),
                5 => changed.windows[0].resets_at = None,
                _ => changed.windows.push(s.windows[0].clone()),
            }
            assert_eq!(risk(p, &changed, &[]), None);
        }
    }
}
