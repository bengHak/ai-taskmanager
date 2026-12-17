use super::toolbar::{compact_button, strip};
use super::*;
use aitm::usage::{
    quota_attribution::{AttributionBasis, BreakdownGroup, WindowFilter},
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

fn history_window_key(scope: Option<&str>, duration_minutes: Option<i64>) -> String {
    format!(
        "{}:{}",
        normalize_scope(scope),
        duration_minutes.unwrap_or(0)
    )
}

#[derive(Default)]
struct Card {
    last: Option<Outcome>,
    task: Option<Task<()>>,
    cancel: Cancel,
    expanded: bool,
    checked_at: Option<i64>,
    selected_window: Option<String>,
    ever_checked: bool,
    history: BTreeMap<String, Vec<QuotaSnapshot>>,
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
fn local_time(ts: i64) -> String {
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
        let cancel = Cancel::default();
        card.cancel = cancel.clone();
        card.task = Some(c.spawn(async move |this, c| {
            let (out, history) = c
                .background_executor()
                .spawn(async move {
                    let out = api::read(p, prior, cancel);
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
                                    && let Some(codex_home) = quota_history::default_codex_home()
                                {
                                    let backfill = scan_codex_rollout_quotas(
                                        &codex_home,
                                        &acct_key,
                                        &scope,
                                        dur,
                                        resets,
                                    );
                                    to_record.extend(backfill);
                                }
                            }
                        }
                        if !to_record.is_empty() {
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
                            let snaps = send(Request::QuotaHistory { query })
                                .ok()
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
                    (out, history_map)
                })
                .await;
            let _ = this.update(c, |b, c| {
                let card = b.usage.quota.card_mut(p);
                card.task = None;
                card.last = Some(out);
                card.checked_at = Some(chrono::Utc::now().timestamp());
                if !history.is_empty() {
                    card.history = history;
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

    /// Chart 1-3: Subscription Quota 2D Trajectory rendered directly below Section A's
    /// selected window pills and above Section B's local repo/worktree/folder breakdown,
    /// synced 1-to-1 with the active window pill (no duplicate window switcher).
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
            .cloned()
            .unwrap_or_default();
        let traj = active_win
            .duration_minutes
            .zip(active_win.resets_at)
            .and_then(|(dur, resets)| build_trajectory(dur, resets, now, &snaps));
        let local_bins = if self.usage.quota_chart_mut(provider).show_local_overlay {
            traj.as_ref()
                .map(|tr| {
                    self.local_activity_timing_bins(
                        provider,
                        tr.window_start_sec,
                        tr.window_end_sec,
                    )
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let reduced = self.reduced;
        crate::charts::quota_trajectory::render_quota_trajectory(
            provider,
            self.usage.quota_chart_mut(provider),
            &[],
            Some(active_window_label),
            &active_key,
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

        let mut content = col().w_full().min_w_0().child(
            strip()
                .py(px(8.))
                .child(title(tr(Msg::UsageSubTitle)))
                .child(txt(tr(Msg::UsageQuotaSubtitle), 11.5, SUB)),
        );
        let needle = self.usage_search.read(c).value().trim().to_lowercase();
        for (provider, name) in [
            (Provider::Codex, "OpenAI · Codex"),
            (Provider::Claude, "Claude"),
            (Provider::Antigravity, "Antigravity"),
            (Provider::Grok, "Grok"),
            (Provider::Copilot, "GitHub Copilot"),
        ] {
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
            let mut head = strip()
                .bg(rgb(SURFACE_DIM))
                .py(px(6.))
                .child(provider_icon::icon_svg(
                    provider_icon::resolve(name, None),
                    15.,
                ))
                .child(txt(name, 13., TEXT).font_weight(FontWeight::SEMIBOLD))
                .child(div().flex_1());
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
                    content = content.child(txt(reason(f), 12., AMBER).px(px(14.)).py(px(4.)));
                }
                if let Some(s) = &sample {
                    content = content.child(self.subscription_data(provider, s, now, width, w, c));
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
        }
        col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(rgb(BG))
            .child(self.usage_header(false, c))
            .child(self.quota_controls(c))
            .child(line())
            .child(scroll("usage-subscriptions", content).track_scroll(&self.usage.sub_scroll))
    }

    fn subscription_data(
        &mut self,
        p: Provider,
        s: &Sample,
        now: i64,
        width: f32,
        w: &Window,
        c: &Context<Self>,
    ) -> Div {
        let expanded = self.usage.quota.card(p).expanded;
        let account = s
            .account
            .as_ref()
            .map(|a| format!("{} {}", tr(Msg::UsageSubAccount), &a[..6.min(a.len())]))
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
            out = out.child(self.quota_windows_and_breakdown(p, s, now, width, w, c));
        }
        out
    }
}
