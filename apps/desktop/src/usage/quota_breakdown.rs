//! Provider-reported quota window selector + strictly separate per-repository,
//! per-worktree (surviving deletion), and per-folder local window activity UI
//! for `Usage → Subscriptions`.
//!
//! Strictly separates:
//! - Section A: Provider-reported subscription consumption (used %, remaining %,
//!   reset timestamp, last updated, banked resets, and measured / unavailable /
//!   stale / elapsed states).
//! - Section B: Observed local activity share during the selected window
//!   (never deriving or multiplying subscription quota % from token/cost totals).
//!
//! Localized across all 8 supported desktop languages via `crate::i18n::{Msg, tr, fmt, plural}`.
use super::{
    charts::{amount, exact_amount},
    subscriptions::local_time as fmt_local_timestamp,
    toolbar::{compact_button, strip},
    *,
};
use aitm::usage::{
    quota_attribution::{
        self, AttributionBasis, BasisFallbackReason, BreakdownGroup, FolderBreakdown,
        LocalActivityStatus, NON_GIT_REPO_ID, RepoBreakdown, RepoBucketKind, ReportedWindowStatus,
        ScopeMatchStatus, UNKNOWN_FOLDER_REPO_ID, WindowFilter, WindowLocalActivity,
        WorktreeBreakdown,
    },
    subscriptions::{Provider, Sample, Window as QuotaWindow},
};

mod copy {
    use super::*;

    pub(super) fn filter_all() -> &'static str {
        tr(Msg::UsageQuotaFilterAll)
    }
    pub(super) fn filter_5h() -> &'static str {
        tr(Msg::UsageSubWindow5h)
    }
    pub(super) fn filter_weekly() -> &'static str {
        tr(Msg::UsageSubWindowWeekly)
    }
    pub(super) fn by_repo() -> &'static str {
        tr(Msg::UsageQuotaByRepo)
    }
    pub(super) fn by_folder() -> &'static str {
        tr(Msg::UsageQuotaByFolder)
    }
    pub(super) fn basis_cost() -> &'static str {
        tr(Msg::UsageQuotaBasisCost)
    }
    pub(super) fn basis_tokens() -> &'static str {
        tr(Msg::UsageTableTokens)
    }
    pub(super) fn check_all() -> &'static str {
        tr(Msg::UsageQuotaCheckAll)
    }
    pub(super) fn checking() -> &'static str {
        tr(Msg::SettingsUpdatesCheckingEllipsis)
    }
    pub(super) fn pct_used(pct: f64) -> String {
        let pct_s = crate::charts::quota_trajectory::percent_value(pct);
        fmt(Msg::UsageSubPctUsed, &[("pct", &pct_s)])
    }
    pub(super) fn pct_left(pct: f64) -> String {
        let pct_s = crate::charts::quota_trajectory::percent_value(pct);
        fmt(Msg::UsageQuotaPctLeft, &[("pct", &pct_s)])
    }
    pub(super) fn status_unavailable() -> &'static str {
        tr(Msg::UsageTrendUnavailable)
    }
    pub(super) fn status_stale() -> &'static str {
        tr(Msg::UsageQuotaStatusStale)
    }
    pub(super) fn status_elapsed() -> &'static str {
        tr(Msg::UsageQuotaStatusElapsed)
    }
    pub(super) fn resets_in(span: &str) -> String {
        fmt(Msg::UsageQuotaResetsIn, &[("span", span)])
    }
    pub(super) fn reset_time_line(ts_str: &str) -> String {
        fmt(Msg::UsageQuotaResetAtLine, &[("ts", ts_str)])
    }
    pub(super) fn reset_elapsed_line(ts_str: &str) -> String {
        fmt(Msg::UsageQuotaResetElapsedLine, &[("ts", ts_str)])
    }
    pub(super) fn reset_time_unavailable() -> &'static str {
        tr(Msg::UsageQuotaResetTimeUnavailable)
    }
    pub(super) fn rolling_fallback() -> &'static str {
        tr(Msg::UsageQuotaRollingFallback)
    }
    pub(super) fn fallback_unpriced(count: usize) -> String {
        let c = count.to_string();
        fmt(Msg::UsageQuotaFallbackUnpriced, &[("count", &c)])
    }
    pub(super) fn fallback_zero_cost() -> &'static str {
        tr(Msg::UsageQuotaFallbackZeroCost)
    }
    pub(super) fn local_section_heading() -> &'static str {
        tr(Msg::UsageQuotaLocalHeading)
    }
    pub(super) fn basis_badge(effective: AttributionBasis) -> &'static str {
        match effective {
            AttributionBasis::EstimatedCost => tr(Msg::UsageQuotaBasisBadgeCost),
            AttributionBasis::Tokens => tr(Msg::UsageQuotaBasisBadgeTokens),
        }
    }
    pub(super) fn undated_excluded(count: usize) -> String {
        let c = count.to_string();
        fmt(Msg::UsageQuotaUndatedExcluded, &[("count", &c)])
    }
    pub(super) fn non_native_excluded(count: usize) -> String {
        let c = count.to_string();
        fmt(Msg::UsageQuotaNonNativeExcluded, &[("count", &c)])
    }
    pub(super) fn provenance_tooltip(
        provider: Provider,
        act: &WindowLocalActivity,
        range_label: &str,
    ) -> String {
        let client_desc = match provider {
            Provider::Codex => "codex (openai)",
            Provider::Claude => "claude (anthropic)",
            Provider::Antigravity => "antigravity / antigravity-cli / antigravity-extension",
            Provider::Grok => "grok / hermes (xai_oauth)",
            Provider::Copilot => "copilot",
        };
        let basis_desc = match act.basis.effective {
            AttributionBasis::EstimatedCost => tr(Msg::UsageQuotaBasisDescCost),
            AttributionBasis::Tokens => tr(Msg::UsageQuotaBasisDescTokens),
        };
        let scope_desc = match &act.scope_status {
            ScopeMatchStatus::AccountWide => tr(Msg::UsageQuotaScopeAccountWide).to_owned(),
            ScopeMatchStatus::ModelScoped { scope_label } => {
                fmt(Msg::UsageQuotaScopeModel, &[("scope", scope_label)])
            }
            ScopeMatchStatus::UnmappableScope { scope_label } => {
                fmt(Msg::UsageQuotaScopeUnmappable, &[("scope", scope_label)])
            }
        };
        fmt(
            Msg::UsageQuotaProvenanceTooltip,
            &[
                ("range", range_label),
                ("client", client_desc),
                ("scope", &scope_desc),
                ("basis", basis_desc),
            ],
        )
    }
    pub(super) fn no_matching_window(filter: WindowFilter) -> &'static str {
        match filter {
            WindowFilter::FiveHour => tr(Msg::UsageQuotaNoWindow5h),
            WindowFilter::Weekly => tr(Msg::UsageQuotaNoWindowWeekly),
            WindowFilter::Monthly => tr(Msg::UsageQuotaNoWindowMonthly),
            WindowFilter::All => tr(Msg::UsageQuotaNoWindowAll),
        }
    }
    pub(super) fn show_all_windows() -> &'static str {
        tr(Msg::UsageQuotaShowAll)
    }
    pub(super) fn loading_local() -> &'static str {
        tr(Msg::UsageQuotaLoadingLocal)
    }
    pub(super) fn status_duration_unavailable() -> &'static str {
        tr(Msg::UsageQuotaDurationUnavailableSlice)
    }
    pub(super) fn status_scope_unmappable(scope: &str) -> String {
        fmt(Msg::UsageQuotaScopeUnmappableNotice, &[("scope", scope)])
    }
    pub(super) fn status_no_local_external() -> &'static str {
        tr(Msg::UsageQuotaNoLocalExternal)
    }
    pub(super) fn status_no_local_plain() -> &'static str {
        tr(Msg::UsageQuotaNoLocalPlain)
    }
    pub(super) fn note_zero_reported_with_activity() -> &'static str {
        tr(Msg::UsageQuotaNoteZeroReported)
    }
    pub(super) fn col_repo() -> &'static str {
        tr(Msg::UsageQuotaColRepo)
    }
    pub(super) fn col_folder() -> &'static str {
        tr(Msg::UsageQuotaColFolder)
    }
    pub(super) fn col_tokens() -> &'static str {
        tr(Msg::UsageTableTokens)
    }
    pub(super) fn col_cost() -> &'static str {
        tr(Msg::UsageQuotaColCost)
    }
    pub(super) fn non_git_folders() -> &'static str {
        tr(Msg::UsageQuotaNonGitFolders)
    }
    pub(super) fn unknown_folder() -> &'static str {
        tr(Msg::UsageQuotaUnknownFolder)
    }
    pub(super) fn badge_main() -> &'static str {
        tr(Msg::UsageQuotaBadgeMain)
    }
    pub(super) fn badge_deleted() -> &'static str {
        tr(Msg::UsageQuotaBadgeDeleted)
    }
    pub(super) fn tip_repo(name: &str) -> String {
        fmt(Msg::UsageQuotaTipRepo, &[("name", name)])
    }
    pub(super) fn tip_branch(name: &str) -> String {
        fmt(Msg::UsageQuotaTipBranch, &[("name", name)])
    }
    pub(super) fn worktree_summary(total: usize, deleted: usize) -> String {
        let total_s = total.to_string();
        if deleted > 0 {
            let del_s = deleted.to_string();
            fmt(
                Msg::UsageQuotaWtCountDeleted,
                &[("total", &total_s), ("deleted", &del_s)],
            )
        } else {
            fmt(Msg::UsageQuotaWtCount, &[("total", &total_s)])
        }
    }
    pub(super) fn folder_count(total: usize) -> String {
        plural(
            Msg::UsageQuotaDirCountOne,
            Msg::UsageQuotaDirCountOther,
            total,
        )
    }
    pub(super) fn expand_label(expanded: bool, name: &str) -> String {
        if expanded {
            fmt(Msg::UsageQuotaCollapseRepo, &[("name", name)])
        } else {
            fmt(Msg::UsageQuotaExpandRepo, &[("name", name)])
        }
    }
    pub(super) fn window_duration_badge(minutes: Option<i64>) -> String {
        match minutes {
            Some(300) => tr(Msg::UsageQuotaBadge5h).into(),
            Some(10080) => tr(Msg::UsageQuotaBadgeWeekly).into(),
            Some(40_320..=44_640) => tr(Msg::UsageQuotaBadgeMonthly).into(),
            Some(n) if n > 0 && n % 60 == 0 => {
                let h = (n / 60).to_string();
                fmt(Msg::UsageQuotaBadgeHours, &[("n", &h)])
            }
            Some(n) => {
                let m = n.to_string();
                fmt(Msg::UsageQuotaBadgeMinutes, &[("n", &m)])
            }
            None => tr(Msg::CommonUnknown).into(),
        }
    }
    pub(super) fn countdown(ts: i64, now: i64) -> String {
        let left = ts.saturating_sub(now);
        if left <= 0 {
            return tr(Msg::UsageSubElapsed).into();
        }
        let m = left.saturating_add(59) / 60;
        if m >= 1440 {
            let d_s = (m / 1440).to_string();
            let h_s = (m % 1440 / 60).to_string();
            fmt(Msg::UsageSubCountdownDh, &[("d", &d_s), ("h", &h_s)])
        } else if m >= 60 {
            let h_s = (m / 60).to_string();
            let m_s = (m % 60).to_string();
            fmt(Msg::UsageSubCountdownHm, &[("h", &h_s), ("m", &m_s)])
        } else {
            let m_s = m.to_string();
            fmt(Msg::UsageSubCountdownM, &[("m", &m_s)])
        }
    }
}

pub(super) fn duration_badge(duration: Option<i64>) -> String {
    copy::window_duration_badge(duration)
}
fn bar_color(status: ReportedWindowStatus, used_percent: Option<f64>) -> u32 {
    match status {
        ReportedWindowStatus::Unavailable => MUTED,
        ReportedWindowStatus::Stale | ReportedWindowStatus::Elapsed => AMBER,
        ReportedWindowStatus::Measured => used_percent
            .map(crate::charts::quota_trajectory::measured_tone)
            .unwrap_or(MUTED),
    }
}

fn session_amount(tokens: i64, total: Option<i64>, expanded: bool) -> String {
    let value = if expanded {
        exact_amount(Some(tokens))
    } else {
        amount(Some(tokens))
    };
    let mut label = format!("{value} {}", tr(Msg::UsageTableTokensLower));
    if let Some(denominator) = total.filter(|v| *v > 0) {
        label.push_str(&format!(
            " · {}",
            fmt_share(tokens as f64 * 100. / denominator as f64)
        ));
    }
    label
}

fn fmt_share(share: f64) -> String {
    format!("{}%", crate::charts::quota_trajectory::percent_value(share))
}

fn fmt_cost_opt(cost: Option<f64>) -> String {
    cost.map_or_else(|| "—".into(), usd)
}

fn pill_header_parts(
    scope: Option<&str>,
    duration_minutes: Option<i64>,
) -> (Option<String>, String) {
    let dur_badge = copy::window_duration_badge(duration_minutes);
    let distinct_scope = scope
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| {
            let redundant = s.eq_ignore_ascii_case(&dur_badge)
                || (s.eq_ignore_ascii_case("weekly") && duration_minutes == Some(10080))
                || (s.eq_ignore_ascii_case("monthly")
                    && duration_minutes.is_some_and(|m| (40_320..=44_640).contains(&m)))
                || ((s.eq_ignore_ascii_case("5h") || s.eq_ignore_ascii_case("5 hours"))
                    && duration_minutes == Some(300));
            if redundant { None } else { Some(s.to_owned()) }
        });
    (distinct_scope, dur_badge)
}

fn format_pill_reset_lines(
    rem_text: Option<&str>,
    resets_at: Option<i64>,
    now: i64,
) -> (String, String) {
    match resets_at {
        Some(ts) => {
            let local_ts = fmt_local_timestamp(ts);
            if ts <= now {
                let sub = rem_text.map(str::to_owned).unwrap_or_else(|| "—".into());
                (sub, copy::reset_elapsed_line(&local_ts))
            } else {
                let countdown = copy::resets_in(&copy::countdown(ts, now));
                let sub = match rem_text {
                    Some(rem) => format!("{rem} · {countdown}"),
                    None => countdown,
                };
                (sub, copy::reset_time_line(&local_ts))
            }
        }
        None => {
            let sub = rem_text.map(str::to_owned).unwrap_or_else(|| "—".into());
            (sub, copy::reset_time_unavailable().into())
        }
    }
}

fn fmt_range(start_ms: i64, end_ms: i64, zone: chrono_tz::Tz) -> String {
    let start = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(start_ms)
        .map(|dt| dt.with_timezone(&zone));
    let end = chrono::DateTime::<chrono::Utc>::from_timestamp_millis(end_ms)
        .map(|dt| dt.with_timezone(&zone));
    match (start, end) {
        (Some(s), Some(e)) if s.year() != e.year() || s.offset() != e.offset() => {
            format!(
                "{} – {}",
                s.format("%Y-%m-%d %H:%M %:z"),
                e.format("%Y-%m-%d %H:%M %:z")
            )
        }
        (Some(s), Some(e)) if s.date_naive() == e.date_naive() => {
            format!("{} – {}", s.format("%m-%d %H:%M"), e.format("%H:%M"))
        }
        (Some(s), Some(e)) => {
            format!("{} – {}", s.format("%m-%d %H:%M"), e.format("%m-%d %H:%M"))
        }
        _ => "—".into(),
    }
}

fn repo_expand_key(provider: Provider, window_key: &str, repo_id: &str) -> String {
    format!("{provider:?}:{window_key}:{repo_id}")
}

fn is_repo_expanded(
    toggled: &BTreeSet<String>,
    provider: Provider,
    window_key: &str,
    repo: &RepoBreakdown,
) -> bool {
    if repo.kind == RepoBucketKind::UnknownFolder || repo.worktrees.is_empty() {
        return false;
    }
    let default_open = repo.kind == RepoBucketKind::Repository && repo.worktrees.len() > 1;
    let key = repo_expand_key(provider, window_key, &repo.repo_id);
    if toggled.contains(&key) {
        !default_open
    } else {
        default_open
    }
}

fn repo_display_label(repo: &RepoBreakdown) -> String {
    match repo.kind {
        RepoBucketKind::Repository => repo.repo_name.clone(),
        RepoBucketKind::NonGitFolders => copy::non_git_folders().into(),
        RepoBucketKind::UnknownFolder => copy::unknown_folder().into(),
    }
}

fn folder_display_label(folder: &FolderBreakdown) -> String {
    if folder.cwd_hash.is_none() {
        copy::unknown_folder().into()
    } else {
        folder.folder_label.clone()
    }
}

pub(super) fn unmatched(filter: WindowFilter) -> &'static str {
    copy::no_matching_window(filter)
}

impl Board {
    pub(super) fn quota_controls(
        &self,
        visible: &[Provider],
        context: Div,
        c: &Context<Self>,
    ) -> Div {
        let q = &self.usage.quota;
        let checking_all = Provider::ALL.into_iter().all(|p| q.is_checking(p));
        let mut bar = strip().bg(rgb(SURFACE_DIM)).gap(px(5.));

        for (id, filter, label) in [
            ("quota-filter-all", WindowFilter::All, copy::filter_all()),
            ("quota-filter-5h", WindowFilter::FiveHour, copy::filter_5h()),
            (
                "quota-filter-weekly",
                WindowFilter::Weekly,
                copy::filter_weekly(),
            ),
            (
                "quota-filter-monthly",
                WindowFilter::Monthly,
                tr(Msg::UsageQuotaBadgeMonthly),
            ),
        ] {
            let target = visible
                .iter()
                .copied()
                .enumerate()
                .find(|(_, p)| q.has_period(*p, filter));
            bar = bar.child(
                compact_button(id, label, q.window_filter == filter, c, move |b, _, _| {
                    b.usage.quota.window_filter = filter;
                    let index = if let Some((index, p)) = target {
                        b.usage.location.quota_provider = Some(p);
                        index
                    } else {
                        0
                    };
                    b.usage.chart_scroll.scroll_to_top_of_item(index);
                    b.usage.sub_scroll.scroll_to_top_of_item(index);
                })
                .aria_selected(q.window_filter == filter),
            );
        }

        bar = bar.child(context.pl(px(8.)));
        if checking_all {
            return bar.child(
                txt(copy::checking(), 11.5, SUB)
                    .h(px(24.))
                    .line_height(px(24.)),
            );
        }
        bar = bar.child(compact_button(
            "quota-check-all",
            copy::check_all(),
            false,
            c,
            |b, _, c| {
                for p in Provider::ALL {
                    b.check_subscription(p, c);
                }
            },
        ));
        bar
    }

    fn activity_controls(
        &self,
        provider: Provider,
        act: &WindowLocalActivity,
        c: &Context<Self>,
    ) -> Div {
        let q = &self.usage.quota;
        let mut bar = strip().bg(rgb(SURFACE_DIM));
        let control_id = |id: &str| {
            if provider == Provider::Codex {
                id.to_owned()
            } else {
                format!("{id}-{provider:?}")
            }
        };
        for (id, group, label) in [
            ("quota-group-repo", BreakdownGroup::Repo, copy::by_repo()),
            (
                "quota-group-folder",
                BreakdownGroup::Folder,
                copy::by_folder(),
            ),
        ] {
            bar = bar.child(
                compact_button(
                    control_id(id),
                    label,
                    q.breakdown_group == group,
                    c,
                    move |b, _, _| {
                        b.usage.quota.breakdown_group = group;
                    },
                )
                .aria_selected(q.breakdown_group == group),
            );
        }

        bar = bar.child(div().w(px(1.)).h(px(16.)).mx(px(3.)).bg(rgb(LINE)));

        for (id, basis, label) in [
            (
                "quota-basis-cost",
                AttributionBasis::EstimatedCost,
                copy::basis_cost(),
            ),
            (
                "quota-basis-tokens",
                AttributionBasis::Tokens,
                copy::basis_tokens(),
            ),
        ] {
            bar = bar.child(
                compact_button(
                    control_id(id),
                    label,
                    q.basis == basis,
                    c,
                    move |b, _, _| {
                        b.usage.quota.basis = basis;
                    },
                )
                .aria_selected(q.basis == basis),
            );
        }

        if let Some(reason) = &act.basis.fallback_reason {
            let text = match reason {
                BasisFallbackReason::UnpricedRecords { count } => copy::fallback_unpriced(*count),
                BasisFallbackReason::ZeroTotalCost => copy::fallback_zero_cost().into(),
            };
            bar = bar.child(tag(text, AMBER).whitespace_normal().max_w_full());
        }
        let total = match act.basis.effective {
            AttributionBasis::EstimatedCost => fmt_cost_opt(act.local_totals.cost_usd),
            AttributionBasis::Tokens => amount(Some(act.local_totals.tokens)),
        };
        bar.child(div().flex_1())
            .child(txt(fmt(Msg::QuotaTotal, &[("value", &total)]), 11., SUB))
    }

    pub(super) fn quota_windows_and_breakdown(
        &mut self,
        provider: Provider,
        sample: &Sample,
        now: i64,
        pair: &mut subscriptions::Pair,
        w: &Window,
        c: &Context<Self>,
    ) -> Div {
        let window_filter = self.usage.quota.window_filter;
        let width = pair.list_width;
        let pair_index = pair.index;
        let split = pair.chart_width.is_some();
        let matching: Vec<(usize, &QuotaWindow)> = sample
            .windows
            .iter()
            .enumerate()
            .filter(|(_, w)| window_filter.matches(w.duration_minutes))
            .collect();

        let mut out = col().w_full().min_w_0();

        if matching.is_empty() {
            out = out.children(pair.compact_meta.take());
            if !sample.windows.is_empty() {
                out = out.child(
                    strip()
                        .py(px(6.))
                        .child(txt(copy::no_matching_window(window_filter), 11.5, SUB))
                        .child(compact_button(
                            format!("quota-show-all-{provider:?}"),
                            copy::show_all_windows(),
                            false,
                            c,
                            |b, _, _| b.usage.quota.window_filter = WindowFilter::All,
                        )),
                );
            }
            return out;
        }

        // Resolve active window key (honoring user selection if it matches current filter).
        let stored_key = self.usage.quota.selected_window(provider);
        let active_pair = stored_key
            .and_then(|key| {
                matching
                    .iter()
                    .copied()
                    .find(|(_, w)| quota_attribution::window_key(w) == key)
            })
            .unwrap_or(matching[0]);

        let active_win = active_pair.1.clone();
        let active_reported = quota_attribution::summarize_reported_window(
            &active_win,
            sample.checked_at,
            sample.stale,
            now,
        );
        let scope_for =
            |scope: &&str| !scope.eq_ignore_ascii_case(quota_attribution::provider_id(provider));
        let (active_scope, active_dur_badge) = pill_header_parts(
            active_win.scope.as_deref().filter(scope_for),
            active_win.duration_minutes,
        );
        let active_window_label = match active_scope {
            Some(scope) => format!("{scope} · {active_dur_badge}"),
            None => active_dur_badge,
        };

        let account = sample
            .account
            .as_deref()
            .map(|s| {
                format!(
                    "{} {}",
                    tr(Msg::UsageSubAccount),
                    s.chars().take(6).collect::<String>()
                )
            })
            .unwrap_or_else(|| tr(Msg::UsageSubCurrentAccount).to_owned());
        let provider_name = quota_attribution::provider_label(provider);
        let active_window_label =
            format!("{provider_name}  ·  {active_window_label}  ·  {account}");

        // ── Section A: Provider-reported quota window cards ──
        let avail = width - density::PAGE_PAD_X * 2.;
        let pill_w = if matching.len() == 1 || (width < 600. && provider != Provider::Codex) {
            avail
        } else {
            ((avail - 8.) / 2.).min(376.)
        };
        let mut pills = row()
            .w_full()
            .flex_wrap()
            .gap(px(8.))
            .px(px(density::PAGE_PAD_X))
            .py(px(6.))
            .bg(rgb(SURFACE));

        for (orig_idx, win) in &matching {
            let summary = quota_attribution::summarize_reported_window(
                win,
                sample.checked_at,
                sample.stale,
                now,
            );
            let selected = *orig_idx == active_pair.0;
            let (distinct_scope, dur_badge) =
                pill_header_parts(win.scope.as_deref().filter(scope_for), win.duration_minutes);
            let header_summary = match &distinct_scope {
                Some(scope) => format!("{scope} · {dur_badge}"),
                None => dur_badge.clone(),
            };
            let accent = bar_color(summary.status, summary.used_percent);
            let used_text = match summary.used_percent {
                Some(v) => copy::pct_used(v),
                None => copy::status_unavailable().into(),
            };
            let frac = summary
                .used_percent
                .map(|v| (v / 100.0).clamp(0.0, 1.0) as f32)
                .unwrap_or(0.0);
            let rem_text = match summary.status {
                ReportedWindowStatus::Stale | ReportedWindowStatus::Elapsed => None,
                _ => summary.remaining_percent.map(copy::pct_left),
            };
            let (sub_line, reset_time_line) =
                format_pill_reset_lines(rem_text.as_deref(), win.resets_at, now);
            let status_badge = match summary.status {
                ReportedWindowStatus::Stale => Some(copy::status_stale()),
                ReportedWindowStatus::Elapsed => Some(copy::status_elapsed()),
                ReportedWindowStatus::Unavailable | ReportedWindowStatus::Measured => None,
            };
            let reached = summary.status == ReportedWindowStatus::Measured
                && summary.used_percent.is_some_and(|v| v >= 100.);
            let status_badge = if reached {
                Some(tr(Msg::QuotaReached))
            } else {
                status_badge
            };
            let mut tip_lines = vec![format!("{header_summary} · {used_text}")];
            if let Some(rem) = &rem_text {
                tip_lines.push(rem.clone());
            }
            tip_lines.push(reset_time_line.clone());
            if let Some(badge) = status_badge {
                tip_lines.push(badge.into());
            }
            let accessible = format!(
                "{provider_name} · {header_summary} {used_text} {sub_line} {reset_time_line}{}",
                status_badge.map(|b| format!(" {b}")).unwrap_or_default()
            );
            let select_key = summary.window_key.clone();
            let win_id = format!("quota-win-{provider:?}-{orig_idx}");
            let win_dbg = win_id.clone();
            let dur_dbg = format!("quota-win-dur-{provider:?}-{orig_idx}");
            let reset_dbg = format!("quota-win-reset-{provider:?}-{orig_idx}");

            let mut left_group = row().flex_1().min_w_0().overflow_hidden().gap(px(5.));
            if let Some(scope) = distinct_scope {
                left_group = left_group
                    .child(
                        txt(scope, 11.5, if selected { TEXT } else { TEXT_SOFT })
                            .font_weight(FontWeight::SEMIBOLD)
                            .min_w_0()
                            .flex_shrink(1.)
                            .truncate(),
                    )
                    .child(
                        tag(dur_badge, if selected { ACCENT } else { SUB })
                            .font_weight(FontWeight::MEDIUM)
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .debug_selector(move || dur_dbg.clone()),
                    );
            } else {
                left_group = left_group.child(
                    txt(dur_badge, 11.5, if selected { TEXT } else { TEXT_SOFT })
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .debug_selector(move || dur_dbg.clone()),
                );
            }

            let is_warn = matches!(
                summary.status,
                ReportedWindowStatus::Elapsed | ReportedWindowStatus::Stale
            );
            let reset_color = if is_warn {
                AMBER
            } else if win.resets_at.is_none() {
                MUTED
            } else {
                SUB
            };

            pills = pills.child(
                raw_control(win_id, accessible, selected, c, move |b, _, _| {
                    b.usage
                        .quota
                        .set_selected_window(provider, select_key.clone());
                    b.usage.location.quota_provider = Some(provider);
                    b.usage.quota_chart_mut(provider).hovered_point = None;
                    if split {
                        b.usage.chart_scroll.scroll_to_top_of_item(pair_index);
                    }
                })
                .track_focus(
                    &self
                        .usage
                        .quota
                        .window_focus(provider, &summary.window_key, c),
                )
                .aria_selected(selected)
                .debug_selector(move || win_dbg.clone())
                .min_h(px(76.))
                .h_auto()
                .w(px(pill_w))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(7.))
                .bg(rgb(if selected { SELECTED } else { SURFACE_DIM }))
                .border_color(if selected {
                    rgb(ACCENT)
                } else {
                    rgb(BORDER_CARD)
                })
                .tooltip(tip(tip_lines.join("\n")))
                .child(
                    col()
                        .w_full()
                        .min_w_0()
                        .gap(px(3.))
                        .child(
                            row()
                                .w_full()
                                .min_w_0()
                                .gap(px(5.))
                                .child(left_group)
                                .when_some(status_badge, |r, badge| {
                                    r.child(
                                        tag(badge, if reached { RED } else { AMBER })
                                            .flex_shrink_0()
                                            .whitespace_nowrap(),
                                    )
                                })
                                .child(
                                    mono(used_text, 11.5, accent)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .flex_shrink_0()
                                        .whitespace_nowrap(),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(4.))
                                .rounded(px(2.))
                                .bg(rgb(TRACK))
                                .when(summary.used_percent.is_some(), |track| {
                                    track.child(
                                        div()
                                            .w(relative(frac))
                                            .h_full()
                                            .rounded(px(2.))
                                            .bg(rgb(accent)),
                                    )
                                }),
                        )
                        .child(
                            col()
                                .w_full()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    mono(sub_line, 11.5, if is_warn { AMBER } else { SUB })
                                        .whitespace_normal()
                                        .max_w_full(),
                                )
                                .child(
                                    txt(reset_time_line, 11., reset_color)
                                        .whitespace_normal()
                                        .max_w_full()
                                        .debug_selector(move || reset_dbg.clone()),
                                ),
                        ),
                ),
            );
        }
        out = out.child(pills);

        let chart = self.quota_trajectory_section(
            provider,
            &active_win,
            &active_window_label,
            crate::charts::quota_trajectory::Reading::new(&active_reported, sample.checked_at, now),
            now,
            pair.chart_width.unwrap_or(width),
            w,
            c,
        );
        if split {
            pair.chart = Some(chart);
        } else {
            out = out.child(chart).children(pair.compact_meta.take());
        }

        // ── Section B: Strictly separated local activity during this window ──
        let Some(act) = self.quota_activity(provider, sample, &active_win, now) else {
            if matches!(self.usage.status, Some(Status::Scanning) | None) {
                out = out.child(
                    txt(copy::loading_local(), 11.5, SUB)
                        .px(px(density::PAGE_PAD_X))
                        .py(px(6.)),
                );
            }
            return out;
        };

        let zone = self.usage.index.as_ref().unwrap().1.timezone;
        let range_label = act
            .bounds
            .as_ref()
            .map(|b| fmt_range(b.start_ms, b.end_ms, zone))
            .unwrap_or_else(|| "—".into());

        // Clear heading + provenance strip explicitly separating local activity from provider quota.
        // The same evidence is available via keyboard and pointer.
        let mut prov_items = row()
            .flex_1()
            .min_w_0()
            .flex_wrap()
            .gap(px(6.))
            .child(
                txt(
                    format!("{provider_name} · {}", copy::local_section_heading()),
                    11.5,
                    TEXT_SOFT,
                )
                .font_weight(FontWeight::SEMIBOLD),
            )
            .child(
                txt(tr(Msg::QuotaScopeNote), 11.5, TEXT_SOFT)
                    .whitespace_normal()
                    .max_w_full(),
            )
            .child(
                mono(range_label.clone(), 11., SUB)
                    .whitespace_normal()
                    .max_w_full(),
            );

        if let Some(bounds) = &act.bounds {
            if bounds.used_rolling_fallback {
                prov_items = prov_items.child(tag(copy::rolling_fallback(), AMBER));
            }
            if bounds.elapsed {
                prov_items = prov_items.child(tag(copy::status_elapsed(), AMBER));
            }
        }
        if active_reported.status == ReportedWindowStatus::Stale {
            prov_items = prov_items.child(tag(copy::status_stale(), AMBER));
        }
        if act.undated_excluded_records > 0 {
            prov_items = prov_items.child(txt(
                copy::undated_excluded(act.undated_excluded_records),
                10.5,
                MUTED,
            ));
        }
        if act.excluded_non_native_records > 0 {
            prov_items = prov_items.child(txt(
                copy::non_native_excluded(act.excluded_non_native_records),
                10.5,
                MUTED,
            ));
        }
        let expanded = self.usage.quota.activity_details(provider);
        let help_tip = copy::provenance_tooltip(provider, &act, &format!("{range_label} ({zone})"));
        let info = format!(
            "{} · {}",
            copy::local_section_heading(),
            tr(Msg::CommonDetails)
        );
        let prov = row()
            .w_full()
            .flex_none()
            .items_start()
            .gap(px(6.))
            .px(px(density::PAGE_PAD_X))
            .py(px(5.))
            .bg(rgb(BG))
            .child(prov_items)
            .child(
                compact_button(
                    format!("quota-help-{provider:?}"),
                    tr(Msg::CommonDetails),
                    expanded,
                    c,
                    move |b, _, _| b.usage.quota.toggle_activity_details(provider),
                )
                .aria_expanded(expanded)
                .aria_label(info)
                .tooltip(tip(help_tip.clone())),
            );
        out = out.child(line()).child(prov);
        if expanded {
            let details = format!("{}\n{}", help_tip, tr(Msg::QuotaRounding));
            out = out.child(
                txt(details.clone(), 11.5, SUB)
                    .px(px(density::PAGE_PAD_X))
                    .py(px(5.))
                    .w_full()
                    .whitespace_normal()
                    .id(format!("quota-source-{provider:?}"))
                    .role(Role::Label)
                    .aria_label(details),
            );
        }

        match act.status {
            LocalActivityStatus::DurationUnavailable => {
                return out.child(
                    txt(copy::status_duration_unavailable(), 11.5, AMBER)
                        .px(px(density::PAGE_PAD_X))
                        .py(px(8.)),
                );
            }
            LocalActivityStatus::ScopeUnmappable => {
                let scope = match &act.scope_status {
                    ScopeMatchStatus::UnmappableScope { scope_label } => scope_label.as_str(),
                    _ => "—",
                };
                return out.child(
                    txt(copy::status_scope_unmappable(scope), 11.5, AMBER)
                        .px(px(density::PAGE_PAD_X))
                        .py(px(8.)),
                );
            }
            LocalActivityStatus::NoLocalActivity => {
                let msg = if active_reported.used_percent.is_some_and(|p| p > 0.0) {
                    copy::status_no_local_external()
                } else {
                    copy::status_no_local_plain()
                };
                let color = if active_reported.used_percent.is_some_and(|p| p > 0.0) {
                    AMBER
                } else {
                    SUB
                };
                return out.child(txt(msg, 11.5, color).px(px(density::PAGE_PAD_X)).py(px(8.)));
            }
            LocalActivityStatus::Observed => {
                if active_reported.used_percent == Some(0.0) {
                    out = out.child(
                        txt(copy::note_zero_reported_with_activity(), 11., SUB)
                            .px(px(density::PAGE_PAD_X))
                            .py(px(4.)),
                    );
                }
            }
        }

        if act.bounds.as_ref().is_some_and(|b| {
            !b.used_rolling_fallback && !b.elapsed && b.start_ms <= now.saturating_mul(1000)
        }) && active_reported.status == ReportedWindowStatus::Measured
            && sample.checked_at <= now
        {
            out = out.child(self.quota_sessions(provider, &act, c));
        }
        out.child(self.activity_controls(provider, &act, c))
            .child(self.quota_breakdown_table(provider, &act, width, c))
    }

    fn quota_sessions(
        &self,
        provider: Provider,
        act: &WindowLocalActivity,
        c: &Context<Self>,
    ) -> Div {
        let expanded = self.usage.quota.activity_details(provider);
        let units = |n| {
            if expanded {
                exact_amount(Some(n))
            } else {
                amount(Some(n))
            }
        };
        let totals = &act.local_sessions;
        let denominator = act.local_totals.tokens;
        let complete =
            self.usage.status == Some(Status::Ready) && !totals.partial && self.status.is_none();
        let mut out = col()
            .w_full()
            .min_w_0()
            .gap(px(4.))
            .px(px(density::PAGE_PAD_X))
            .py(px(7.))
            .bg(rgb(SURFACE_DIM));
        let mut header = row()
            .flex_wrap()
            .gap(px(7.))
            .child(txt(tr(Msg::QuotaSessions), 12., TEXT).font_weight(FontWeight::SEMIBOLD))
            .child(mono(
                format!("{} {}", units(denominator), tr(Msg::UsageTableTokensLower)),
                11.,
                SUB,
            ));
        if !complete {
            header = header.child(tag(tr(Msg::QuotaPartial), AMBER));
        }
        out = out.child(header);
        let amount =
            |tokens: i64| session_amount(tokens, complete.then_some(denominator), expanded);
        let mut rest = denominator;
        for (idx, item) in totals.rows.iter().enumerate() {
            let Some(source) = aitm::monitor_clients::source(&item.client) else {
                continue;
            };
            if self.data.is_paused(source) {
                continue;
            }
            rest = rest.saturating_sub(item.tokens);
            let linked = self
                .data
                .get_session(source, &item.id)
                .filter(|s| item.matches(s));
            let id = format!("quota-session-{provider:?}-{idx}");
            let numbers = amount(item.tokens);
            let short_id = item.id.chars().take(8).collect::<String>();
            let label = linked.map_or_else(
                || format!("{source} · {short_id}"),
                |s| {
                    if s.name() == s.id {
                        format!("{source} · {short_id}")
                    } else {
                        session_label(s)
                    }
                },
            );
            if let Some(session) = linked {
                let key = (session.source.clone(), session.id.clone());
                let expected = item.clone();
                let focus = self.usage.quota.session_focus(provider, &key, c);
                if self.usage.session_origin.as_ref() == Some(&focus) {
                    self.usage.session_present.set(true);
                }
                let origin = focus.clone();
                let ax = format!(
                    "{} · {source} · {label} · {numbers} · {} {}",
                    tr(Msg::DetailSessionDetail),
                    exact_amount(Some(item.tokens)),
                    tr(Msg::UsageTableTokensLower)
                );
                out = out.child(
                    raw_control(id.clone(), ax.clone(), false, c, move |b, w, c| {
                        if !b.data.is_paused(&key.0)
                            && b.data
                                .get_session(&key.0, &key.1)
                                .is_some_and(|s| expected.matches(s))
                        {
                            b.usage.session_origin = Some(origin.clone());
                            b.open_session_detail_from_usage(key.clone());
                            b.root.focus(w, c);
                        }
                    })
                    .track_focus(&focus)
                    .debug_selector(move || id.clone())
                    .tooltip(tip(ax))
                    .w_full()
                    .px(px(6.))
                    .gap(px(6.))
                    .child(txt(label, 11.5, TEXT).flex_1().min_w_0().truncate())
                    .child(
                        mono(numbers, 11.5, ACCENT)
                            .debug_selector(move || format!("quota-unit-{provider:?}-{idx}")),
                    )
                    .child(glyph("chevron-right", ACCENT, 12.)),
                );
            } else {
                out = out.child(
                    row()
                        .w_full()
                        .px(px(6.))
                        .gap(px(6.))
                        .child(txt(label, 11.5, SUB).flex_1().min_w_0().truncate())
                        .child(
                            mono(numbers, 11.5, TEXT_SOFT)
                                .debug_selector(move || format!("quota-unit-{provider:?}-{idx}")),
                        ),
                );
            }
        }
        if rest > 0 {
            out = out.child(
                row()
                    .w_full()
                    .px(px(6.))
                    .justify_between()
                    .flex_wrap()
                    .child(
                        txt(tr(Msg::QuotaOther), 11., SUB)
                            .whitespace_normal()
                            .max_w_full(),
                    )
                    .child(mono(amount(rest), 11., SUB)),
            );
        }
        if expanded
            && complete
            && let Some([input, read, output]) = totals.components
        {
            out = out.child(
                row()
                    .w_full()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        txt(tr(Msg::QuotaComponents), 11., SUB)
                            .whitespace_normal()
                            .max_w_full(),
                    )
                    .child(mono(
                        format!(
                            "{} / {} / {}",
                            exact_amount(Some(input)),
                            exact_amount(Some(read)),
                            exact_amount(Some(output))
                        ),
                        11.,
                        TEXT_SOFT,
                    )),
            );
        }
        out
    }

    fn quota_breakdown_table(
        &self,
        provider: Provider,
        act: &WindowLocalActivity,
        width: f32,
        c: &Context<Self>,
    ) -> Div {
        let by_folder = self.usage.quota.breakdown_group == BreakdownGroup::Folder;
        let show_bar = width >= 740.;
        let show_tokens = width >= 520.;
        let show_branch = width >= 960.;
        let bar_w = if width >= 980. { 72. } else { 52. };
        let share_w = 116.;
        let tok_w = if self.usage.quota.activity_details(provider) {
            106.
        } else {
            72.
        };
        let cost_w = if width >= 940. { 84. } else { 76. };

        let mut header = row()
            .w_full()
            .h(px(density::TABLE_HEADER_H))
            .px(px(density::PAGE_PAD_X))
            .gap(px(8.))
            .bg(rgb(SURFACE_DIM))
            .child(
                txt(
                    if by_folder {
                        copy::col_folder()
                    } else {
                        copy::col_repo()
                    },
                    11.,
                    SUB,
                )
                .flex_1()
                .min_w_0()
                .truncate(),
            );
        if show_bar {
            header = header.child(div().w(px(bar_w)).flex_none());
        }
        header = header.child(
            txt(copy::basis_badge(act.basis.effective), 11., VIOLET)
                .w(px(share_w))
                .flex_none()
                .text_right()
                .whitespace_nowrap()
                .truncate(),
        );
        if show_tokens {
            header = header.child(
                txt(copy::col_tokens(), 11., SUB)
                    .w(px(tok_w))
                    .flex_none()
                    .text_right()
                    .whitespace_nowrap()
                    .truncate(),
            );
        }
        header = header.child(
            txt(copy::col_cost(), 11., SUB)
                .w(px(cost_w))
                .flex_none()
                .text_right()
                .whitespace_nowrap()
                .truncate(),
        );

        let mut table = col()
            .w_full()
            .min_w_0()
            .child(line())
            .child(header)
            .child(line());
        let bounds = act.bounds.clone();
        let share_title = copy::basis_badge(act.basis.effective);

        if by_folder {
            for (idx, folder) in act.folders.iter().enumerate() {
                table = table.child(self.quota_folder_row(
                    provider,
                    idx,
                    folder,
                    share_title,
                    bounds.clone(),
                    (show_bar, show_tokens, bar_w, share_w, tok_w, cost_w),
                    c,
                ));
            }
        } else {
            for (r_idx, repo) in act.repos.iter().enumerate() {
                let expanded = is_repo_expanded(
                    &self.usage.quota.toggled_repos,
                    provider,
                    &act.window_key,
                    repo,
                );
                table = table.child(self.quota_repo_row(
                    provider,
                    &act.window_key,
                    r_idx,
                    repo,
                    expanded,
                    share_title,
                    bounds.clone(),
                    (show_bar, show_tokens, bar_w, share_w, tok_w, cost_w),
                    c,
                ));
                if expanded {
                    for (wt_idx, wt) in repo.worktrees.iter().enumerate() {
                        table = table.child(self.quota_worktree_row(
                            provider,
                            r_idx,
                            wt_idx,
                            repo.kind == RepoBucketKind::Repository,
                            wt,
                            share_title,
                            bounds.clone(),
                            (
                                show_bar,
                                show_tokens,
                                show_branch,
                                bar_w,
                                share_w,
                                tok_w,
                                cost_w,
                            ),
                            c,
                        ));
                    }
                }
            }
        }
        table
    }

    #[allow(clippy::too_many_arguments)]
    fn quota_repo_row(
        &self,
        provider: Provider,
        window_key: &str,
        r_idx: usize,
        repo: &RepoBreakdown,
        expanded: bool,
        share_title: &'static str,
        bounds: Option<quota_attribution::WindowBounds>,
        cols: (bool, bool, f32, f32, f32, f32),
        c: &Context<Self>,
    ) -> Div {
        let (show_bar, show_tokens, bar_w, share_w, tok_w, cost_w) = cols;
        let name = repo_display_label(repo);
        let can_expand = repo.kind != RepoBucketKind::UnknownFolder && !repo.worktrees.is_empty();
        let expand_key = repo_expand_key(provider, window_key, &repo.repo_id);

        let icon = match repo.kind {
            RepoBucketKind::Repository => glyph("git-branch", VIOLET, 13.),
            RepoBucketKind::NonGitFolders => glyph("folder", SUB, 13.),
            RepoBucketKind::UnknownFolder => glyph("circle-alert", MUTED, 13.),
        };

        let target = match repo.kind {
            RepoBucketKind::UnknownFolder => Bucket::Repo(None),
            RepoBucketKind::NonGitFolders => {
                Bucket::Repo(Some((NON_GIT_REPO_ID.into(), "Non-git folders".into())))
            }
            RepoBucketKind::Repository => {
                Bucket::Repo(Some((repo.repo_id.clone(), repo.repo_name.clone())))
            }
        };
        let next_group = match repo.kind {
            RepoBucketKind::Repository => Group::Worktree,
            RepoBucketKind::NonGitFolders => Group::Folder,
            RepoBucketKind::UnknownFolder => Group::Session,
        };

        let share_str = fmt_share(repo.local_share_percent);
        let tok_str = if self.usage.quota.activity_details(provider) {
            exact_amount(Some(repo.tokens))
        } else {
            amount(Some(repo.tokens))
        };
        let cost_str = fmt_cost_opt(repo.cost_usd);
        let mut tooltip_lines = vec![format!(
            "{name} · {} {share_str} · {} {} · {}",
            share_title,
            exact_amount(Some(repo.tokens)),
            copy::col_tokens(),
            cost_str
        )];
        if let Some(root) = &repo.repo_root {
            tooltip_lines.push(root.clone());
        }
        let tip_text = tooltip_lines.join("\n");

        let mut name_row = row()
            .flex_1()
            .min_w_0()
            .gap(px(6.))
            .overflow_hidden()
            .child(icon)
            .child(
                txt(name.clone(), 12., TEXT)
                    .font_weight(FontWeight::MEDIUM)
                    .min_w_0()
                    .truncate(),
            );
        if repo.kind == RepoBucketKind::Repository
            && (repo.worktrees.len() > 1 || repo.deleted_worktrees > 0)
        {
            name_row = name_row.child(tag(
                copy::worktree_summary(repo.worktrees.len(), repo.deleted_worktrees),
                if repo.deleted_worktrees > 0 {
                    MUTED
                } else {
                    SUB
                },
            ));
        } else if repo.kind == RepoBucketKind::NonGitFolders && !repo.worktrees.is_empty() {
            name_row = name_row.child(tag(copy::folder_count(repo.worktrees.len()), SUB));
        }

        let frac = (repo.local_share_percent / 100.0).clamp(0.0, 1.0) as f32;
        let repo_id_str = format!("quota-repo-{provider:?}-{r_idx}");
        let repo_dbg = repo_id_str.clone();
        let mut click_row = raw_control(
            repo_id_str,
            format!("{name} {share_str} {}", share_title),
            false,
            c,
            move |b, w, c| {
                b.drilldown_from_quota(provider, bounds.as_ref(), target.clone(), next_group, w, c);
            },
        )
        .debug_selector(move || repo_dbg.clone())
        .flex_1()
        .min_w_0()
        .h(px(28.))
        .px(px(4.))
        .gap(px(8.))
        .rounded(px(0.))
        .bg(rgb(SURFACE))
        .border_color(rgb(SURFACE))
        .hover(|s| s.bg(rgb(HOVER)))
        .child(name_row)
        .tooltip(tip(tip_text));

        if show_bar {
            click_row = click_row.child(
                div()
                    .w(px(bar_w))
                    .h(px(5.))
                    .flex_none()
                    .rounded(px(2.))
                    .bg(rgb(TRACK))
                    .child(
                        div()
                            .w(relative(frac))
                            .h_full()
                            .rounded(px(2.))
                            .bg(rgb(VIOLET)),
                    ),
            );
        }
        click_row = click_row.child(
            mono(share_str, 11.5, TEXT)
                .font_weight(FontWeight::MEDIUM)
                .w(px(share_w))
                .flex_none()
                .text_right()
                .truncate(),
        );
        if show_tokens {
            click_row = click_row.child(
                mono(tok_str, 11.5, SUB)
                    .w(px(tok_w))
                    .flex_none()
                    .text_right()
                    .truncate(),
            );
        }
        click_row = click_row.child(
            mono(cost_str, 11.5, SUB)
                .w(px(cost_w))
                .flex_none()
                .text_right()
                .truncate(),
        );

        let chevron = if can_expand {
            let exp_id = format!("quota-expand-{provider:?}-{r_idx}");
            let exp_dbg = exp_id.clone();
            raw_control(
                exp_id,
                copy::expand_label(expanded, &name),
                false,
                c,
                move |b, _, _| {
                    let set = &mut b.usage.quota.toggled_repos;
                    if !set.remove(&expand_key) {
                        set.insert(expand_key.clone());
                    }
                },
            )
            .debug_selector(move || exp_dbg.clone())
            .size(px(20.))
            .justify_center()
            .bg(rgb(SURFACE))
            .border_color(rgb(SURFACE))
            .hover(|s| s.bg(rgb(HOVER)))
            .child(glyph(
                if expanded {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                SUB,
                11.,
            ))
            .into_any_element()
        } else {
            div().w(px(20.)).flex_none().into_any_element()
        };

        col()
            .w_full()
            .min_w_0()
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .bg(rgb(SURFACE))
                    .px(px(density::PAGE_PAD_X))
                    .gap(px(2.))
                    .child(chevron)
                    .child(click_row),
            )
            .child(line())
    }

    #[allow(clippy::too_many_arguments)]
    fn quota_worktree_row(
        &self,
        provider: Provider,
        r_idx: usize,
        wt_idx: usize,
        is_git_repo: bool,
        wt: &WorktreeBreakdown,
        share_title: &'static str,
        bounds: Option<quota_attribution::WindowBounds>,
        cols: (bool, bool, bool, f32, f32, f32, f32),
        c: &Context<Self>,
    ) -> Div {
        let (show_bar, show_tokens, show_branch, bar_w, share_w, tok_w, cost_w) = cols;
        let icon = if is_git_repo {
            glyph("git-branch", if wt.deleted { MUTED } else { BLUE }, 12.)
        } else {
            glyph("folder", if wt.deleted { MUTED } else { BLUE }, 12.)
        };

        let target = if is_git_repo {
            Bucket::Worktree(wt.worktree_id.clone(), wt.worktree_name.clone(), wt.deleted)
        } else {
            Bucket::Folder(
                Some((wt.worktree_id.clone(), wt.worktree_name.clone())),
                wt.deleted,
            )
        };

        let share_str = fmt_share(wt.local_share_percent);
        let tok_str = if self.usage.quota.activity_details(provider) {
            exact_amount(Some(wt.tokens))
        } else {
            amount(Some(wt.tokens))
        };
        let cost_str = fmt_cost_opt(wt.cost_usd);

        let mut tip_parts = vec![format!(
            "{} · {} {share_str} · {} {} · {}",
            wt.worktree_name,
            share_title,
            exact_amount(Some(wt.tokens)),
            copy::col_tokens(),
            cost_str
        )];
        if let Some(branch) = &wt.last_branch {
            tip_parts.push(copy::tip_branch(branch));
        }
        if wt.deleted {
            tip_parts.push(copy::badge_deleted().into());
        }
        if let Some(root) = &wt.worktree_root {
            tip_parts.push(root.clone());
        }

        let mut name_row = row()
            .flex_1()
            .min_w_0()
            .gap(px(5.))
            .overflow_hidden()
            .child(icon)
            .child(
                txt(
                    wt.worktree_name.clone(),
                    11.5,
                    if wt.deleted { SUB } else { TEXT_SOFT },
                )
                .min_w_0()
                .truncate(),
            );
        if wt.is_main_worktree == Some(true) {
            name_row = name_row.child(tag(copy::badge_main(), ACCENT));
        }
        if wt.deleted {
            name_row = name_row.child(tag(copy::badge_deleted(), MUTED));
        }
        if show_branch && let Some(branch) = &wt.last_branch {
            name_row = name_row.child(mono(branch.clone(), 10., MUTED).max_w(px(140.)).truncate());
        }

        let frac = (wt.local_share_percent / 100.0).clamp(0.0, 1.0) as f32;
        let wt_id_str = format!("quota-wt-{provider:?}-{r_idx}-{wt_idx}");
        let wt_dbg = wt_id_str.clone();
        let mut click_row = raw_control(
            wt_id_str,
            format!("{} {share_str} {}", wt.worktree_name, share_title),
            false,
            c,
            move |b, w, c| {
                b.drilldown_from_quota(
                    provider,
                    bounds.as_ref(),
                    target.clone(),
                    Group::Session,
                    w,
                    c,
                );
            },
        )
        .debug_selector(move || wt_dbg.clone())
        .flex_1()
        .min_w_0()
        .h(px(26.))
        .pl(px(10.))
        .pr(px(4.))
        .gap(px(8.))
        .rounded(px(0.))
        .bg(rgb(SURFACE_DIM))
        .border_color(rgb(SURFACE_DIM))
        .hover(|s| s.bg(rgb(HOVER)))
        .child(name_row)
        .tooltip(tip(tip_parts.join("\n")));

        if show_bar {
            click_row = click_row.child(
                div()
                    .w(px(bar_w))
                    .h(px(4.))
                    .flex_none()
                    .rounded(px(2.))
                    .bg(rgb(TRACK))
                    .child(
                        div()
                            .w(relative(frac))
                            .h_full()
                            .rounded(px(2.))
                            .bg(rgb(if wt.deleted { MUTED } else { BLUE })),
                    ),
            );
        }
        click_row = click_row.child(
            mono(share_str, 11., if wt.deleted { SUB } else { TEXT_SOFT })
                .w(px(share_w))
                .flex_none()
                .text_right()
                .truncate(),
        );
        if show_tokens {
            click_row = click_row.child(
                mono(tok_str, 11., MUTED)
                    .w(px(tok_w))
                    .flex_none()
                    .text_right()
                    .truncate(),
            );
        }
        click_row = click_row.child(
            mono(cost_str, 11., MUTED)
                .w(px(cost_w))
                .flex_none()
                .text_right()
                .truncate(),
        );

        col()
            .w_full()
            .min_w_0()
            .child(
                row()
                    .w_full()
                    .min_w_0()
                    .bg(rgb(SURFACE_DIM))
                    .pl(px(density::PAGE_PAD_X + 18.))
                    .pr(px(density::PAGE_PAD_X))
                    .gap(px(0.))
                    .child(
                        div()
                            .w(px(1.))
                            .h(px(26.))
                            .bg(rgb(BORDER_SUBTLE))
                            .flex_none(),
                    )
                    .child(click_row),
            )
            .child(line())
    }

    #[allow(clippy::too_many_arguments)]
    fn quota_folder_row(
        &self,
        provider: Provider,
        idx: usize,
        folder: &FolderBreakdown,
        share_title: &'static str,
        bounds: Option<quota_attribution::WindowBounds>,
        cols: (bool, bool, f32, f32, f32, f32),
        c: &Context<Self>,
    ) -> Div {
        let (show_bar, show_tokens, bar_w, share_w, tok_w, cost_w) = cols;
        let name = folder_display_label(folder);
        let icon = if folder.cwd_hash.is_none() {
            glyph("circle-alert", MUTED, 13.)
        } else {
            glyph("folder", if folder.deleted { MUTED } else { VIOLET }, 13.)
        };

        let target = match &folder.cwd_hash {
            Some(hash) => Bucket::Folder(
                Some((hash.clone(), folder.folder_label.clone())),
                folder.deleted,
            ),
            None => Bucket::Folder(None, false),
        };

        let share_str = fmt_share(folder.local_share_percent);
        let tok_str = if self.usage.quota.activity_details(provider) {
            exact_amount(Some(folder.tokens))
        } else {
            amount(Some(folder.tokens))
        };
        let cost_str = fmt_cost_opt(folder.cost_usd);

        let mut tip_parts = vec![format!(
            "{name} · {} {share_str} · {} {} · {}",
            share_title,
            exact_amount(Some(folder.tokens)),
            copy::col_tokens(),
            cost_str
        )];
        if let Some(repo_name) = &folder.repo_name {
            tip_parts.push(copy::tip_repo(repo_name));
        }
        if let Some(branch) = &folder.last_branch {
            tip_parts.push(copy::tip_branch(branch));
        }
        if folder.deleted {
            tip_parts.push(copy::badge_deleted().into());
        }
        if let Some(cwd) = &folder.cwd {
            tip_parts.push(cwd.clone());
        }

        let mut name_row = row()
            .flex_1()
            .min_w_0()
            .gap(px(6.))
            .overflow_hidden()
            .child(icon)
            .child(
                txt(name.clone(), 12., if folder.deleted { SUB } else { TEXT })
                    .min_w_0()
                    .truncate(),
            );
        if let Some(repo_name) = &folder.repo_name {
            name_row = name_row.child(tag(repo_name.clone(), SUB));
        }
        if folder.deleted {
            name_row = name_row.child(tag(copy::badge_deleted(), MUTED));
        }

        let frac = (folder.local_share_percent / 100.0).clamp(0.0, 1.0) as f32;
        let folder_id_str = format!("quota-folder-{provider:?}-{idx}");
        let folder_dbg = folder_id_str.clone();
        let mut click_row = raw_control(
            folder_id_str,
            format!("{name} {share_str} {}", share_title),
            false,
            c,
            move |b, w, c| {
                b.drilldown_from_quota(
                    provider,
                    bounds.as_ref(),
                    target.clone(),
                    Group::Session,
                    w,
                    c,
                );
            },
        )
        .debug_selector(move || folder_dbg.clone())
        .w_full()
        .min_w_0()
        .h(px(28.))
        .px(px(density::PAGE_PAD_X))
        .gap(px(8.))
        .rounded(px(0.))
        .bg(rgb(SURFACE))
        .border_color(rgb(SURFACE))
        .hover(|s| s.bg(rgb(HOVER)))
        .child(name_row)
        .tooltip(tip(tip_parts.join("\n")));

        if show_bar {
            click_row = click_row.child(
                div()
                    .w(px(bar_w))
                    .h(px(5.))
                    .flex_none()
                    .rounded(px(2.))
                    .bg(rgb(TRACK))
                    .child(
                        div()
                            .w(relative(frac))
                            .h_full()
                            .rounded(px(2.))
                            .bg(rgb(if folder.deleted { MUTED } else { VIOLET })),
                    ),
            );
        }
        click_row = click_row.child(
            mono(share_str, 11.5, TEXT)
                .font_weight(FontWeight::MEDIUM)
                .w(px(share_w))
                .flex_none()
                .text_right()
                .truncate(),
        );
        if show_tokens {
            click_row = click_row.child(
                mono(tok_str, 11.5, SUB)
                    .w(px(tok_w))
                    .flex_none()
                    .text_right()
                    .truncate(),
            );
        }
        click_row = click_row.child(
            mono(cost_str, 11.5, SUB)
                .w(px(cost_w))
                .flex_none()
                .text_right()
                .truncate(),
        );

        col().w_full().min_w_0().child(click_row).child(line())
    }

    pub(super) fn drilldown_from_quota(
        &mut self,
        provider: Provider,
        bounds: Option<&quota_attribution::WindowBounds>,
        target: Bucket,
        next_group: Group,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        self.save_usage_location(false, w, c);
        let mut query = Query {
            group: next_group,
            sort: Sort::Tokens,
            ..Query::default()
        };
        if provider == Provider::Grok {
            for prov in ["xai_oauth", "xai", "x-ai"] {
                query.providers.insert(prov.to_owned());
            }
        } else {
            for cid in quota_attribution::provider_client_ids(provider) {
                query.clients.insert((*cid).to_owned());
            }
        }
        if let Some(bounds) = bounds {
            let zone = self
                .usage
                .index
                .as_ref()
                .map(|(_, idx)| idx.timezone)
                .or_else(dashboard::system_zone)
                .unwrap_or(chrono_tz::UTC);
            if let (Some(start), Some(end)) = (
                chrono::DateTime::<chrono::Utc>::from_timestamp_millis(bounds.start_ms),
                chrono::DateTime::<chrono::Utc>::from_timestamp_millis(bounds.end_ms),
            ) {
                let s = start.with_timezone(&zone).date_naive();
                let e = end.with_timezone(&zone).date_naive();
                query.period = Period::Custom(s.min(e), s.max(e));
            }
        } else {
            query.period = Period::All;
        }
        query.scope.push(target);
        self.usage.location.screen = Screen::Projects;
        self.usage.location.report_3d = false;
        self.usage.location.projects_3d = false;
        self.usage.location.query = query;
        self.usage.location.page = 0;
        self.usage.location.clear_target();
        self.usage.location.focus.get_mut().clear();
        self.usage.location.chart_zoom = None;
        self.usage.menu = None;
        self.usage.detail = None;
        self.usage.scroll.set_offset(Point::default());
        self.usage_search.update(c, |s, c| s.set_value("", w, c));
        self.root.focus(w, c);
    }
}

pub(super) fn label_for_unknown_or_non_git(id: &str) -> Option<&'static str> {
    if id == NON_GIT_REPO_ID {
        Some(copy::non_git_folders())
    } else if id == UNKNOWN_FOLDER_REPO_ID {
        Some(copy::unknown_folder())
    } else {
        None
    }
}

pub(super) fn deleted_badge_text() -> &'static str {
    copy::badge_deleted()
}

pub(super) fn main_badge_text() -> &'static str {
    copy::badge_main()
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use aitm::usage::subscriptions::{Outcome, Sample, Window as QuotaWindow};
    use aitm::workspace::{WorkspaceCatalog, WorkspaceEntry, WorkspaceLookup};

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|w, c| w.draw(c).clear(c));
    }

    const MAIN_CWD: &str = "/Users/dev/code/repo-a";
    fn seed_board(b: &mut Board) {
        let now = chrono::Utc::now().timestamp();
        let main_cwd = MAIN_CWD;
        let wt_cwd = "/Users/dev/orca/workspaces/repo-a/deleted-wt";
        let nongit_cwd = "/Users/dev/scratch/notes";
        let main_hash = aitm::workspace::cwd_hash(main_cwd);
        let wt_hash = aitm::workspace::cwd_hash(wt_cwd);
        let nongit_hash = aitm::workspace::cwd_hash(nongit_cwd);
        let repo_id = aitm::workspace::sha256_hex("git:/Users/dev/code/repo-a/.git");
        let wt_main_id = aitm::workspace::sha256_hex(&format!("wt:{main_cwd}"));
        let wt_del_id = aitm::workspace::sha256_hex(&format!("wt:{wt_cwd}"));

        let catalog = WorkspaceCatalog {
            revision: 1,
            entries: vec![
                WorkspaceEntry {
                    cwd_hash: main_hash.clone(),
                    claude_slug_hash: None,
                    cwd: main_cwd.into(),
                    folder_label: "repo-a".into(),
                    repo_id: Some(repo_id.clone()),
                    repo_name: Some("repo-a".into()),
                    repo_root: Some(main_cwd.into()),
                    git_common_dir: Some(format!("{main_cwd}/.git")),
                    remote_url_norm: Some("github.com/org/repo-a".into()),
                    worktree_id: Some(wt_main_id),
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
                    folder_label: "deleted-wt".into(),
                    repo_id: Some(repo_id),
                    repo_name: Some("repo-a".into()),
                    repo_root: Some(main_cwd.into()),
                    git_common_dir: Some(format!("{main_cwd}/.git")),
                    remote_url_norm: Some("github.com/org/repo-a".into()),
                    worktree_id: Some(wt_del_id),
                    worktree_root: Some(wt_cwd.into()),
                    worktree_name: Some("deleted-wt".into()),
                    is_main_worktree: Some(false),
                    last_branch: Some("feat/old".into()),
                    resolution_source: "git_fs".into(),
                    deleted: true,
                },
                WorkspaceEntry {
                    cwd_hash: nongit_hash.clone(),
                    claude_slug_hash: None,
                    cwd: nongit_cwd.into(),
                    folder_label: "notes".into(),
                    repo_id: None,
                    repo_name: None,
                    repo_root: None,
                    git_common_dir: None,
                    remote_url_norm: None,
                    worktree_id: None,
                    worktree_root: None,
                    worktree_name: None,
                    is_main_worktree: None,
                    last_branch: None,
                    resolution_source: "non_git".into(),
                    deleted: false,
                },
            ],
            sessions: vec![],
        };
        let lookup = Arc::new(WorkspaceLookup::from_catalog(&catalog));

        // Repo A = $7.50 ($5.00 main + $2.50 deleted-wt) = 75.0% of local $10.00.
        // Notes = $2.50 = 25.0% of local $10.00.
        // Provider reports 40.0% used (60.0% left) -> MUST NEVER compute or display 30.0%!
        let records = vec![
            events::Record {
                at: Some((now - 1800) * 1000),
                client: "codex".into(),
                provider: "openai".into(),
                model: "gpt-5".into(),
                session: Some("s-main".into()),
                project: Some((main_hash.clone(), "repo-a".into())),
                input: 400_000,
                output: 100_000,
                messages: 10,
                cost: Some(5.0),
                price: "estimated".into(),
                ..Default::default()
            },
            events::Record {
                at: Some((now - 3600) * 1000),
                client: "codex".into(),
                provider: "openai".into(),
                model: "gpt-5".into(),
                session: Some("s-del".into()),
                project: Some((wt_hash, "deleted-wt".into())),
                input: 200_000,
                output: 50_000,
                messages: 5,
                cost: Some(2.5),
                price: "estimated".into(),
                ..Default::default()
            },
            events::Record {
                at: Some((now - 5400) * 1000),
                client: "codex".into(),
                provider: "openai".into(),
                model: "gpt-5".into(),
                session: Some("s-notes".into()),
                project: Some((nongit_hash, "notes".into())),
                input: 200_000,
                output: 50_000,
                messages: 3,
                cost: Some(2.5),
                price: "estimated".into(),
                ..Default::default()
            },
            events::Record {
                at: Some((now - 900) * 1000),
                client: "antigravity-cli".into(),
                provider: "google".into(),
                model: "gemini-3-pro".into(),
                session: Some("agy-1".into()),
                project: Some((main_hash.clone(), "repo-a".into())),
                input: 150_000,
                output: 40_000,
                messages: 4,
                cost: Some(1.8),
                price: "estimated".into(),
                ..Default::default()
            },
            events::Record {
                at: Some((now - 1200) * 1000),
                client: "hermes".into(),
                provider: "xai_oauth".into(),
                model: "grok-4.20".into(),
                session: Some("grok-1".into()),
                project: Some((main_hash, "repo-a".into())),
                input: 80_000,
                output: 20_000,
                messages: 3,
                cost: Some(0.9),
                price: "estimated".into(),
                ..Default::default()
            },
        ];

        b.page = Page::Usage;
        b.usage.location.screen = Screen::Subscriptions;
        b.usage.polled = Some(Instant::now());
        b.usage.workspace_polled = Some(Instant::now());
        b.usage.workspace_revision = Some(1);
        b.usage.workspace_lookup = lookup.clone();
        b.usage.status = Some(Status::Ready);
        b.usage.index = Some((
            1,
            Arc::new(Index::with_workspaces(
                records,
                chrono_tz::Asia::Seoul,
                lookup,
            )),
        ));
        b.usage.quota.seed_sample_for_test(
            Provider::Codex,
            Outcome {
                sample: Some(Sample {
                    account: Some("abcdef123456".into()),
                    account_key: None,
                    plan: Some("plus".into()),
                    checked_at: now,
                    stale: false,
                    windows: vec![
                        QuotaWindow {
                            scope: Some("Codex".into()),
                            duration_minutes: Some(300),
                            used_percent: Some(40.0),
                            resets_at: Some(now + 7200),
                        },
                        QuotaWindow {
                            scope: Some("Codex".into()),
                            duration_minutes: Some(10080),
                            used_percent: Some(0.0),
                            resets_at: Some(now + 172_800),
                        },
                    ],
                    banked: Some(2),
                    credits: None,
                    extra_credits: Some(aitm::usage::subscriptions::ExtraCredits {
                        has_credits: true,
                        unlimited: false,
                        balance: Some(58_980.14),
                    }),
                }),
                failure: None,
            },
            now,
        );
        b.usage.quota.seed_sample_for_test(
            Provider::Claude,
            Outcome {
                sample: Some(Sample {
                    account: Some("41a850deadbeef".into()),
                    account_key: None,
                    plan: Some("Max".into()),
                    checked_at: now,
                    stale: false,
                    windows: vec![
                        QuotaWindow {
                            scope: Some("Session".into()),
                            duration_minutes: Some(300),
                            used_percent: Some(18.0),
                            resets_at: Some(now + 14_400),
                        },
                        QuotaWindow {
                            scope: Some("Weekly".into()),
                            duration_minutes: Some(10080),
                            used_percent: Some(44.0),
                            resets_at: Some(now + 432_000),
                        },
                        QuotaWindow {
                            scope: Some("Unavailable".into()),
                            duration_minutes: Some(300),
                            used_percent: None,
                            resets_at: None,
                        },
                    ],
                    banked: None,
                    credits: None,
                    extra_credits: None,
                }),
                failure: None,
            },
            now,
        );
        b.usage.quota.seed_sample_for_test(
            Provider::Antigravity,
            Outcome {
                sample: Some(Sample {
                    account: None,
                    account_key: None,
                    plan: None,
                    checked_at: now,
                    stale: false,
                    windows: vec![
                        QuotaWindow {
                            scope: Some("Gemini Models".into()),
                            duration_minutes: Some(300),
                            used_percent: Some(15.0),
                            resets_at: Some(now + 5400),
                        },
                        QuotaWindow {
                            scope: Some("Gemini Models".into()),
                            duration_minutes: Some(10080),
                            used_percent: Some(34.0),
                            resets_at: Some(now + 345_600),
                        },
                        QuotaWindow {
                            scope: Some("Claude / GPT Models".into()),
                            duration_minutes: Some(10080),
                            used_percent: Some(55.0),
                            resets_at: Some(now - 120), // elapsed
                        },
                    ],
                    banked: None,
                    credits: None,
                    extra_credits: None,
                }),
                failure: None,
            },
            now,
        );
        b.usage.quota.seed_sample_for_test(
            Provider::Grok,
            Outcome {
                sample: Some(Sample {
                    account: Some("grokacct1234".into()),
                    account_key: None,
                    plan: Some("SuperGrok".into()),
                    checked_at: now,
                    stale: false,
                    windows: vec![QuotaWindow {
                        scope: Some("Weekly".into()),
                        duration_minutes: Some(10080),
                        used_percent: Some(13.0),
                        resets_at: Some(now + 86_400),
                    }],
                    banked: None,
                    credits: None,
                    extra_credits: None,
                }),
                failure: None,
            },
            now,
        );
        b.usage.quota.seed_sample_for_test(
            Provider::Copilot,
            Outcome {
                sample: Some(Sample {
                    account: None,
                    account_key: None,
                    plan: Some("Individual".into()),
                    checked_at: now,
                    stale: false,
                    windows: vec![
                        QuotaWindow {
                            scope: Some("Chat".into()),
                            duration_minutes: Some(44_640),
                            used_percent: Some(0.0),
                            resets_at: Some(now + 15 * 86_400),
                        },
                        QuotaWindow {
                            scope: Some("Completions".into()),
                            duration_minutes: Some(44_640),
                            used_percent: Some(0.0),
                            resets_at: Some(now + 15 * 86_400),
                        },
                        QuotaWindow {
                            scope: Some("Premium".into()),
                            duration_minutes: Some(44_640),
                            used_percent: Some(100.0),
                            resets_at: Some(now + 15 * 86_400),
                        },
                    ],
                    banked: None,
                    credits: None,
                    extra_credits: None,
                }),
                failure: None,
            },
            now,
        );
    }

    fn verify_window(width: f32, height: f32) {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(width), px(height)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            seed_board(&mut b);
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        draw(&mut cx);
        draw(&mut cx);

        // Verify 40% provider window + 75% repo local share strictly never computes 30.0%.
        let codex_act = app.read(|c| {
            let u = &board.read(c).usage;
            let idx = &u.index.as_ref().unwrap().1;
            let win = QuotaWindow {
                scope: Some("Codex".into()),
                duration_minutes: Some(300),
                used_percent: Some(40.0),
                resets_at: Some(chrono::Utc::now().timestamp() + 7200),
            };
            quota_attribution::analyze_window_local_activity(
                idx.records(),
                &u.workspace_lookup,
                Provider::Codex,
                &win,
                chrono::Utc::now().timestamp(),
                false,
                AttributionBasis::EstimatedCost,
                chrono::Utc::now().timestamp(),
            )
        });
        assert!(!codex_act.direct_quota_attribution);
        assert!((codex_act.repos[0].local_share_percent - 75.0).abs() < 1e-6);

        // Window pills, duration badges, local reset timestamps, repo row, and auto-expanded
        // main + deleted worktrees render within width with zero clipping or overlap.
        type PillSelectors = (&'static str, &'static str, &'static str);
        let provider_pills: &[(&str, &[PillSelectors])] = &[
            (
                "Codex",
                &[
                    (
                        "quota-win-Codex-0",
                        "quota-win-dur-Codex-0",
                        "quota-win-reset-Codex-0",
                    ),
                    (
                        "quota-win-Codex-1",
                        "quota-win-dur-Codex-1",
                        "quota-win-reset-Codex-1",
                    ),
                ],
            ),
            (
                "Claude",
                &[
                    (
                        "quota-win-Claude-0",
                        "quota-win-dur-Claude-0",
                        "quota-win-reset-Claude-0",
                    ),
                    (
                        "quota-win-Claude-1",
                        "quota-win-dur-Claude-1",
                        "quota-win-reset-Claude-1",
                    ),
                    (
                        "quota-win-Claude-2",
                        "quota-win-dur-Claude-2",
                        "quota-win-reset-Claude-2",
                    ),
                ],
            ),
            (
                "Antigravity",
                &[
                    (
                        "quota-win-Antigravity-0",
                        "quota-win-dur-Antigravity-0",
                        "quota-win-reset-Antigravity-0",
                    ),
                    (
                        "quota-win-Antigravity-1",
                        "quota-win-dur-Antigravity-1",
                        "quota-win-reset-Antigravity-1",
                    ),
                    (
                        "quota-win-Antigravity-2",
                        "quota-win-dur-Antigravity-2",
                        "quota-win-reset-Antigravity-2",
                    ),
                ],
            ),
            (
                "Grok",
                &[(
                    "quota-win-Grok-0",
                    "quota-win-dur-Grok-0",
                    "quota-win-reset-Grok-0",
                )],
            ),
            (
                "Copilot",
                &[
                    (
                        "quota-win-Copilot-0",
                        "quota-win-dur-Copilot-0",
                        "quota-win-reset-Copilot-0",
                    ),
                    (
                        "quota-win-Copilot-1",
                        "quota-win-dur-Copilot-1",
                        "quota-win-reset-Copilot-1",
                    ),
                    (
                        "quota-win-Copilot-2",
                        "quota-win-dur-Copilot-2",
                        "quota-win-reset-Copilot-2",
                    ),
                ],
            ),
        ];
        for (provider, triplets) in provider_pills {
            let mut pill_bounds = Vec::new();
            for (win_id, dur_id, reset_id) in *triplets {
                let pb = cx
                    .debug_bounds(win_id)
                    .unwrap_or_else(|| panic!("missing {win_id} at {width}x{height}"));
                assert!(
                    pb.right() <= px(width + 1.),
                    "{win_id} overflowed right edge ({:?} > {width})",
                    pb.right()
                );

                let db = cx
                    .debug_bounds(dur_id)
                    .unwrap_or_else(|| panic!("missing {dur_id} at {width}x{height}"));
                assert!(
                    db.left() >= pb.left() && db.right() <= pb.right() + px(0.5),
                    "{dur_id} horizontally clipped outside {win_id}: {db:?} vs {pb:?}"
                );
                assert!(
                    db.top() >= pb.top() && db.bottom() <= pb.bottom() + px(0.5),
                    "{dur_id} vertically clipped outside {win_id}: {db:?} vs {pb:?}"
                );
                assert!(
                    db.size.width >= px(12.),
                    "{dur_id} crushed/collapsed at {width}x{height}: width={:?}",
                    db.size.width
                );

                let rb = cx
                    .debug_bounds(reset_id)
                    .unwrap_or_else(|| panic!("missing {reset_id} at {width}x{height}"));
                assert!(
                    rb.left() >= pb.left() && rb.right() <= pb.right() + px(0.5),
                    "{reset_id} horizontally clipped outside {win_id}: {rb:?} vs {pb:?}"
                );
                assert!(
                    rb.top() >= pb.top() && rb.bottom() <= pb.bottom() + px(0.5),
                    "{reset_id} vertically clipped outside {win_id}: {rb:?} vs {pb:?}"
                );
                assert!(
                    rb.size.height >= px(10.),
                    "{reset_id} vertically collapsed at {width}x{height}: {rb:?}"
                );
                pill_bounds.push(pb);
            }

            // Pills 0 and 1 sit side-by-side without horizontal overlap.
            if pill_bounds.len() >= 2 {
                assert!(
                    pill_bounds[1].left() >= pill_bounds[0].right()
                        || pill_bounds[1].top() >= pill_bounds[0].bottom(),
                    "{provider} pills 0 and 1 overlapped at {width}x{height}: {:?} vs {:?}",
                    pill_bounds[0],
                    pill_bounds[1]
                );
            }
            if pill_bounds.len() >= 3 {
                assert!(
                    pill_bounds[2].top() >= pill_bounds[0].bottom(),
                    "{provider} third limit should wrap within the list pane"
                );
                assert!(
                    pill_bounds[2].left() >= pill_bounds[1].right()
                        || pill_bounds[2].top() >= pill_bounds[1].bottom()
                );
            }
        }

        // Long scope ("Claude / GPT Models") + Elapsed badge must NOT shrink the Weekly badge
        // compared to the shorter "Gemini Models" Weekly badge.
        let agy_dur_1 = cx.debug_bounds("quota-win-dur-Antigravity-1").unwrap();
        let agy_dur_2 = cx.debug_bounds("quota-win-dur-Antigravity-2").unwrap();
        assert!(
            (agy_dur_2.size.width - agy_dur_1.size.width).abs() < px(0.5),
            "Antigravity Weekly duration badge shrank under long scope + Elapsed at {width}x{height}: {:?} vs {:?}",
            agy_dur_2.size.width,
            agy_dur_1.size.width
        );

        // Codex Extra credits badge stays within window width.
        let extra_b = cx
            .debug_bounds("quota-extra-credits-Codex")
            .unwrap_or_else(|| panic!("missing quota-extra-credits-Codex at {width}x{height}"));
        assert!(
            extra_b.right() <= px(width + 1.),
            "quota-extra-credits-Codex overflowed right edge ({:?} > {width})",
            extra_b.right()
        );

        for id in [
            "quota-repo-Codex-0",
            "quota-wt-Codex-0-0",
            "quota-wt-Codex-0-1",
            "quota-repo-Grok-0",
        ] {
            let bounds = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id} at {width}x{height}"));
            assert!(
                bounds.right() <= px(width + 1.),
                "{id} overflowed right edge ({:?} > {width})",
                bounds.right()
            );
        }

        let click_in_sub = |cx: &mut VisualTestContext,
                            app: &mut TestAppContext,
                            board: &Entity<Board>,
                            id: &'static str| {
            let mut target = cx
                .debug_bounds(id)
                .unwrap_or_else(|| panic!("missing {id} at {width}x{height}"));
            if target.bottom() > px(height - 4.) || target.top() < px(110.) {
                let desired_y = (height * 0.55).max(160.);
                let cur_offset = f32::from(app.read(|c| board.read(c).usage.sub_scroll.offset().y));
                let delta = f32::from(target.center().y) - desired_y;
                let next_y = (cur_offset - delta).min(0.);
                cx.update(|_, c| {
                    board.update(c, |b, c| {
                        b.usage.sub_scroll.set_offset(point(px(0.), px(next_y)));
                        c.notify();
                    });
                });
                draw(cx);
                target = cx
                    .debug_bounds(id)
                    .unwrap_or_else(|| panic!("missing {id} after scroll at {width}x{height}"));
            }
            cx.simulate_click(target.center(), Modifiers::default());
            draw(cx);
        };

        // Collapse repo 0 and confirm child worktree disappears, then re-expand.
        click_in_sub(&mut cx, &mut app, &board, "quota-expand-Codex-0");
        assert!(cx.debug_bounds("quota-wt-Codex-0-0").is_none());
        click_in_sub(&mut cx, &mut app, &board, "quota-expand-Codex-0");
        assert!(cx.debug_bounds("quota-wt-Codex-0-1").is_some());

        // Switch window pill to Weekly.
        click_in_sub(&mut cx, &mut app, &board, "quota-win-Codex-1");
        assert_eq!(
            app.read(|c| {
                board
                    .read(c)
                    .usage
                    .quota
                    .selected_window(Provider::Codex)
                    .map(str::to_owned)
            }),
            Some("Codex:10080".to_owned())
        );

        // Toggle By Folder and verify flat folder rows appear within width.
        click_in_sub(&mut cx, &mut app, &board, "quota-group-folder");
        draw(&mut cx);
        let folder0 = cx.debug_bounds("quota-folder-Codex-0").unwrap();
        assert!(folder0.right() <= px(width + 1.));

        // Toggle Tokens basis and switch back to By Repo.
        click_in_sub(&mut cx, &mut app, &board, "quota-basis-tokens");
        draw(&mut cx);
        assert_eq!(
            app.read(|c| board.read(c).usage.quota.basis),
            AttributionBasis::Tokens
        );
        click_in_sub(&mut cx, &mut app, &board, "quota-group-repo");
        draw(&mut cx);

        // Click Repo row to drill down into Projects & Sessions (Worktrees view),
        // then press Escape to return to Subscriptions with fetched cards preserved!
        click_in_sub(&mut cx, &mut app, &board, "quota-repo-Codex-0");
        draw(&mut cx);
        app.read(|c| {
            let u = &board.read(c).usage;
            assert_eq!(u.location.screen, Screen::Projects);
            assert_eq!(u.location.query.group, Group::Worktree);
            assert!(u.location.query.clients.contains("codex"));
        });
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        app.read(|c| {
            let u = &board.read(c).usage;
            assert_eq!(u.location.screen, Screen::Subscriptions);
            assert!(
                u.quota.has_sample(Provider::Codex),
                "returning to Subscriptions must preserve Codex sample"
            );
            assert!(
                u.quota.has_sample(Provider::Antigravity),
                "returning to Subscriptions must preserve Antigravity sample"
            );
            assert!(
                u.quota.has_sample(Provider::Grok),
                "returning to Subscriptions must preserve Grok sample"
            );
            assert!(
                u.quota.has_sample(Provider::Copilot),
                "returning to Subscriptions must preserve Copilot sample"
            );
        });
    }

    #[core::prelude::v1::test]
    fn quota_months_and_local_offsets_are_explicit() {
        for days in 28..=31 {
            assert!(WindowFilter::Monthly.matches(Some(days * 1440)));
        }
        for mins in [
            None,
            Some(300),
            Some(10080),
            Some(27 * 1440),
            Some(32 * 1440),
        ] {
            assert!(!WindowFilter::Monthly.matches(mins));
        }
        let ms = |s: &str| {
            chrono::DateTime::parse_from_rfc3339(s)
                .unwrap()
                .timestamp_millis()
        };
        let range = fmt_range(
            ms("2026-12-31T14:00:00Z"),
            ms("2026-12-31T16:00:00Z"),
            chrono_tz::Asia::Seoul,
        );
        assert_eq!(range, "2026-12-31 23:00 +09:00 – 2027-01-01 01:00 +09:00");
        let dst = fmt_range(
            ms("2026-11-01T05:30:00Z"),
            ms("2026-11-01T06:30:00Z"),
            chrono_tz::America::New_York,
        );
        assert!(dst.contains("-04:00") && dst.contains("-05:00"));
    }

    #[core::prelude::v1::test]
    fn pill_header_and_reset_lines_format_all_states_honestly() {
        let now = 1_765_813_200i64; // 2025-12-15 15:40:00 UTC

        // Scope + non-redundant duration separation.
        let (scope, dur) = pill_header_parts(Some("Gemini Models"), Some(300));
        assert_eq!(scope.as_deref(), Some("Gemini Models"));
        assert_eq!(dur, tr(Msg::UsageQuotaBadge5h));

        let (scope, dur) = pill_header_parts(Some("Claude / GPT Models"), Some(10080));
        assert_eq!(scope.as_deref(), Some("Claude / GPT Models"));
        assert_eq!(dur, tr(Msg::UsageQuotaBadgeWeekly));

        // Redundant Weekly / Monthly scope collapses into the non-shrinking duration label.
        let (scope, dur) = pill_header_parts(Some("Weekly"), Some(10080));
        assert_eq!(scope, None);
        assert_eq!(dur, tr(Msg::UsageQuotaBadgeWeekly));

        let (scope, dur) = pill_header_parts(Some("Monthly"), Some(44_640));
        assert_eq!(scope, None);
        assert_eq!(dur, tr(Msg::UsageQuotaBadgeMonthly));

        let (scope, dur) = pill_header_parts(Some("Premium"), Some(44_640));
        assert_eq!(scope.as_deref(), Some("Premium"));
        assert_eq!(dur, tr(Msg::UsageQuotaBadgeMonthly));

        // Active future reset includes both countdown and local YYYY-MM-DD HH:MM ±HH:MM timestamp.
        let future = now + 7200;
        let expected_future_ts = fmt_local_timestamp(future);
        let expected_span = copy::countdown(future, now);
        let (sub, reset) = format_pill_reset_lines(Some("60.0% left"), Some(future), now);
        assert!(
            sub.contains("60.0% left") && sub.contains(&expected_span),
            "{sub} (expected span {expected_span})"
        );
        assert!(
            reset.contains(&expected_future_ts),
            "missing local reset timestamp {expected_future_ts} in {reset}"
        );
        assert!(
            expected_future_ts.contains('+') || expected_future_ts.contains('-'),
            "expected timezone offset in {expected_future_ts}"
        );

        // Elapsed reset includes elapsed status AND local reset timestamp.
        let past = now - 120;
        let expected_past_ts = fmt_local_timestamp(past);
        let (sub_e, reset_e) = format_pill_reset_lines(Some("45.0% left"), Some(past), now);
        assert_eq!(sub_e, "45.0% left");
        assert!(
            reset_e.contains(&expected_past_ts)
                && reset_e.contains(tr(Msg::UsageQuotaStatusElapsed)),
            "expected elapsed + local timestamp in {reset_e}"
        );

        // Missing reset timestamp renders explicit unavailable text, never fabricated timestamp.
        let (sub_u, reset_u) = format_pill_reset_lines(None, None, now);
        assert_eq!(sub_u, "—");
        assert_eq!(reset_u, tr(Msg::UsageQuotaResetTimeUnavailable));

        // Verify all 8 locales have valid non-empty quota translations and never emit "≈".
        for loc in Locale::ALL {
            let b5 = crate::i18n::tr_for(loc, Msg::UsageQuotaBadge5h);
            let bw = crate::i18n::tr_for(loc, Msg::UsageQuotaBadgeWeekly);
            let bm = crate::i18n::tr_for(loc, Msg::UsageQuotaBadgeMonthly);
            let ec = crate::i18n::tr_for(loc, Msg::UsageSubExtraCredits);
            let ecu = crate::i18n::tr_for(loc, Msg::UsageSubCreditsUnlimited);
            let eca = crate::i18n::tr_for(loc, Msg::UsageSubCreditsAvailable);
            let heading = crate::i18n::tr_for(loc, Msg::UsageQuotaLocalHeading);
            let caveat = crate::i18n::tr_for(loc, Msg::UsageQuotaLocalCaveat);
            let share = crate::i18n::tr_for(loc, Msg::UsageQuotaColLocalShare);
            let reset_line = crate::i18n::fmt_for(
                loc,
                Msg::UsageQuotaResetAtLine,
                &[("ts", "2026-12-16 04:00 +09:00")],
            );
            for s in [
                b5,
                bw,
                bm,
                ec,
                ecu,
                eca,
                heading,
                caveat,
                share,
                reset_line.as_str(),
            ] {
                assert!(!s.trim().is_empty(), "empty quota string for {loc:?}");
                assert!(
                    !s.contains('≈'),
                    "derived quota marker '≈' must never appear in {loc:?}: {s}"
                );
            }
            assert!(
                reset_line.contains("2026-12-16 04:00 +09:00"),
                "reset timestamp missing in {loc:?}: {reset_line}"
            );
        }
    }

    #[core::prelude::v1::test]
    fn same_chart_quota_refresh_stays_still_and_only_a_new_window_morphs() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let now = chrono::Utc::now().timestamp();
        let window = app.open_window(size(px(1280.), px(800.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            seed_board(&mut b);
            b.usage.quota.seed_codex_for_test(now);
            b.reduced = false;
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        draw(&mut cx);
        let active = || app.read(|c| board.read(c).usage.quota_charts[0].morph.is_active());
        for offset in [0, 1, 2] {
            cx.update(|_, c| {
                board.update(c, |b, c| {
                    b.usage.quota.seed_codex_for_test(now + offset);
                    c.notify();
                })
            });
            draw(&mut cx);
            assert!(!active(), "refresh {offset}");
        }
        for (button, moving) in [("quota-win-Codex-0", false), ("quota-win-Codex-1", true)] {
            let pos = cx.debug_bounds(button).unwrap().center();
            cx.simulate_click(pos, Modifiers::default());
            draw(&mut cx);
            assert_eq!(active(), moving);
            app.read(|c| {
                let charts = &board.read(c).usage.quota_charts;
                assert!(!charts[1].morph.target_samples().is_empty());
                assert!(charts[1..].iter().all(|chart| !chart.morph.is_active()));
            });
        }
    }

    #[core::prelude::v1::test]
    fn quota_window_values_switch_on_the_first_frame_while_the_curve_morphs() {
        use crate::charts::morph::MorphClock;
        for (width, height) in [(820., 540.), (1280., 800.)] {
            for reduced in [false, true] {
                let mut app = TestAppContext::single();
                app.update(gpui::init);
                let window = app.open_window(size(px(width), px(height)), |w, c| {
                    let feed = c.new(|_| Feed::new());
                    let updater = c.new(|_| update::Updater::new());
                    let mut b = Board::new(w, c, &feed, &updater);
                    seed_board(&mut b);
                    b.usage
                        .quota
                        .seed_codex_for_test(chrono::Utc::now().timestamp());
                    b.reduced = reduced;
                    b
                });
                let board = window.root(&mut app).unwrap();
                let mut cx = VisualTestContext::from_window(window.into(), &app);
                draw(&mut cx);
                const FIVE: &str = "quota-kpis-Codex-codex:300-74.0%-70.0%";
                const WEEK: &str = "quota-kpis-Codex-codex:10080-58.0%-71.4%";
                assert!(cx.debug_bounds(FIVE).is_some());
                for (button, expected) in [("quota-win-Codex-1", WEEK), ("quota-win-Codex-0", FIVE)]
                {
                    let pos = cx.debug_bounds(button).unwrap().center();
                    cx.update(|_, c| {
                        board.update(c, |b, _| {
                            b.usage
                                .quota_chart_mut(Provider::Codex)
                                .morph
                                .set_clock(MorphClock::Fixed(0.));
                        })
                    });
                    cx.simulate_click(pos, Modifiers::default());
                    for progress in [0., 0.5, 1.] {
                        let frame = cx.update(|w, c| {
                            board.update(c, |b, c| {
                                b.usage
                                    .quota_chart_mut(Provider::Codex)
                                    .morph
                                    .set_clock(MorphClock::Fixed(progress));
                                c.notify();
                            });
                            w.draw(c).clear(c);
                            board.update(c, |b, _| {
                                b.usage
                                    .quota_chart_mut(Provider::Codex)
                                    .morph
                                    .frame(Instant::now(), reduced)
                            })
                        });
                        assert!(
                            cx.debug_bounds(expected).is_some(),
                            "{width}px, reduced={reduced}, t={progress}, expected {expected}"
                        );
                        assert_eq!(frame.progress, if reduced { 1. } else { progress });
                        assert_eq!(frame.particle_opacity > 0., !reduced && progress == 0.5);
                    }
                }
            }
        }
    }

    #[core::prelude::v1::test]
    fn escape_from_a_local_session_preserves_the_selected_subscription() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(820.), px(540.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            seed_board(&mut b);
            b.data = Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![Session {
                    source: "Codex".into(),
                    id: "s-main".into(),
                    local: Some(aitm::telemetry::LocalDetails {
                        project: Some(MAIN_CWD.into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                }],
                ..Default::default()
            }));
            b.usage
                .quota
                .set_selected_window(Provider::Codex, "Codex:10080".into());
            let key = ("Codex".into(), "s-main".into());
            b.usage.session_origin = Some(b.usage.quota.session_focus(Provider::Codex, &key, c));
            b.open_session_detail_from_usage(key);
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        draw(&mut cx);
        let origin = app.read(|c| board.read(c).usage.session_origin.clone().unwrap());
        assert!(app.read(|c| board.read(c).detail));
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        draw(&mut cx);
        cx.update(|w, _| assert!(origin.is_focused(w)));
        app.read(|c| {
            let b = board.read(c);
            assert!(
                !b.detail
                    && b.page == Page::Usage
                    && b.usage.location.screen == Screen::Subscriptions
            );
            assert_eq!(
                b.usage.quota.selected_window(Provider::Codex),
                Some("Codex:10080")
            );
        });
    }

    #[core::prelude::v1::test]
    fn quota_alert_crosses_search_and_period_without_stealing_the_selection() {
        for (width, height) in [(820., 540.), (1020., 700.), (1060., 760.), (1440., 900.)] {
            let mut app = TestAppContext::single();
            app.update(gpui::init);
            let window = app.open_window(size(px(width), px(height)), |w, c| {
                let feed = c.new(|_| Feed::new());
                let updater = c.new(|_| update::Updater::new());
                let mut b = Board::new(w, c, &feed, &updater);
                seed_board(&mut b);
                b.usage.quota.window_filter = WindowFilter::Weekly;
                b.usage
                    .quota
                    .set_selected_window(Provider::Codex, "Codex:10080".into());
                b.usage.location.quota_provider = Some(Provider::Codex);
                b.usage_search.update(c, |s, c| s.set_value("codex", w, c));
                b.reduced = true;
                b
            });
            let board = window.root(&mut app).unwrap();
            let mut cx = VisualTestContext::from_window(window.into(), &app);
            draw(&mut cx);
            draw(&mut cx);
            assert!(cx.debug_bounds("quota-win-Copilot-2").is_none());
            let alert = cx.debug_bounds("quota-priority").unwrap();
            let weekly = cx.debug_bounds("quota-filter-weekly").unwrap();
            assert!(alert.bottom() <= weekly.top() && alert.right() <= px(width));
            cx.simulate_click(weekly.center(), Modifiers::default());
            draw(&mut cx);
            cx.simulate_keystrokes("shift-tab shift-tab shift-tab");
            draw(&mut cx);
            app.read(|c| {
                let u = &board.read(c).usage;
                assert_eq!(u.location.quota_provider, Some(Provider::Codex));
                assert_eq!(u.quota.window_filter, WindowFilter::Weekly);
            });
            cx.simulate_keystrokes("enter");
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse_with_os("enter", app.read(|c| c.platform_info().os))
                    .unwrap(),
            });
            draw(&mut cx);
            draw(&mut cx);
            cx.update(|w, c| {
                board.update(c, |b, c| {
                    assert_eq!(b.usage.location.quota_provider, Some(Provider::Copilot));
                    assert_eq!(b.usage.quota.window_filter, WindowFilter::All);
                    assert!(b.usage_search.read(c).value().is_empty());
                    assert_eq!(
                        b.usage.quota.selected_window(Provider::Codex),
                        Some("Codex:10080")
                    );
                    assert_eq!(
                        b.usage.quota.selected_window(Provider::Copilot),
                        Some("Premium:44640")
                    );
                    assert!(
                        b.usage
                            .quota
                            .window_focus(Provider::Copilot, "Premium:44640", c)
                            .is_focused(w)
                    );
                })
            });
            let target = cx.debug_bounds("quota-win-Copilot-2").unwrap();
            let list = cx.debug_bounds("quota-lists").unwrap();
            println!(
                "quota {width}x{height} alert={alert:?}, weekly={weekly:?}, target={target:?}, list={list:?}"
            );
            assert!(target.top() >= list.top() && target.bottom() <= list.bottom());
            assert!(cx.debug_bounds("quota-condensed-Copilot").is_some());
            assert!(cx.debug_bounds("quota-traj-plot-Copilot").is_none());
            let before = app.read(|c| board.read(c).usage.chart_scroll.offset());
            cx.simulate_keystrokes("home");
            draw(&mut cx);
            app.read(|c| {
                let usage = &board.read(c).usage;
                assert_eq!(usage.sub_scroll.offset().y, px(0.));
                assert_eq!(usage.chart_scroll.offset(), before);
            });
            let monthly = cx.debug_bounds("quota-filter-monthly").unwrap();
            cx.simulate_click(monthly.center(), Modifiers::default());
            draw(&mut cx);
            draw(&mut cx);
            assert!(cx.debug_bounds("quota-win-Codex-1").is_none());
            let target = cx.debug_bounds("quota-win-Copilot-2").unwrap();
            assert!(list.contains(&target.center()));
        }
    }

    #[core::prelude::v1::test]
    fn quota_session_units_survive_partial_records_and_narrow_splits() {
        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                let unit = tr(Msg::UsageTableTokensLower);
                assert_eq!(
                    session_amount(382_600_000, Some(2_250_000_000), false),
                    format!("382.6M {unit} · 17.0%")
                );
                assert_eq!(
                    session_amount(382_600_000, None, false),
                    format!("382.6M {unit}")
                );
                assert_eq!(
                    session_amount(382_600_000, Some(0), true),
                    format!("382,600,000 {unit}")
                );
                let mut app = TestAppContext::single();
                app.update(gpui::init);
                let window = app.open_window(size(px(1020.), px(700.)), |w, c| {
                    let feed = c.new(|_| Feed::new());
                    let updater = c.new(|_| update::Updater::new());
                    let mut b = Board::new(w, c, &feed, &updater);
                    seed_board(&mut b);
                    b
                });
                let mut cx = VisualTestContext::from_window(window.into(), &app);
                for width in [1020., 820.] {
                    cx.simulate_resize(size(px(width), px(540.)));
                    draw(&mut cx);
                    draw(&mut cx);
                    let list = cx.debug_bounds("quota-lists").unwrap();
                    let value = cx.debug_bounds("quota-unit-Codex-0").unwrap();
                    assert!(
                        value.left() > list.left() + px(120.)
                            && value.right() <= list.right()
                            && value.size.height < px(24.)
                    );
                    println!("token row {loc:?} {width} {value:?} list={list:?}");
                }
            });
        }
    }

    #[core::prelude::v1::test]
    fn quota_scroll_context_tracks_geometry_without_changing_selection_or_focus() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(820.), px(540.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            seed_board(&mut b);
            b.usage.location.quota_provider = Some(Provider::Codex);
            b.usage
                .quota
                .set_selected_window(Provider::Codex, "Codex:10080".into());
            b.reduced = true;
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let paint = |cx: &mut VisualTestContext| {
            draw(cx);
            draw(cx);
        };
        paint(&mut cx);
        let focus = cx.update(|w, c| {
            board.update(c, |b, c| {
                let focus = b
                    .usage
                    .quota
                    .window_focus(Provider::Codex, "Codex:10080", c);
                focus.focus(w, c);
                focus
            })
        });
        paint(&mut cx);
        let handle = app.read(|c| board.read(c).usage.sub_scroll.clone());
        let mid = handle.bounds_for_item(2).unwrap().top() - handle.bounds().top() + px(55.);
        let mixed = handle.bounds_for_item(4).unwrap().top() - handle.bounds().top() - px(90.);
        let end = handle.max_offset().y;
        for (y, top, only) in [
            (px(0.), None, Some("Codex")),
            (mid, Some("Antigravity"), Some("Antigravity")),
            (mixed, Some("Grok"), None),
            (end + px(1500.), Some("Copilot"), Some("Copilot")),
            (px(-300.), None, Some("Codex")),
        ] {
            cx.simulate_event(ScrollEvent {
                position: handle.bounds().center(),
                delta: ScrollDelta::Pixels(point(px(0.), -y - handle.offset().y)),
                ..Default::default()
            });
            paint(&mut cx);
            let actual = handle.offset().y;
            println!(
                "viewport y={actual:?} first={:?} last={:?} expected top={top:?} sole={only:?}",
                handle.top_item(),
                handle.bottom_item()
            );
            assert_eq!(actual, (-y).clamp(-end, px(0.)));
            for (name, id, marker) in [
                ("Codex", "quota-top-list-Codex", "quota-visible-Codex"),
                ("Claude", "quota-top-list-Claude", "quota-visible-Claude"),
                (
                    "Antigravity",
                    "quota-top-list-Antigravity",
                    "quota-visible-Antigravity",
                ),
                ("Grok", "quota-top-list-Grok", "quota-visible-Grok"),
                ("Copilot", "quota-top-list-Copilot", "quota-visible-Copilot"),
            ] {
                let indicator = cx.debug_bounds(id);
                assert_eq!(indicator.is_some(), Some(name) == top, "{name} {actual:?}");
                if let Some(rect) = indicator {
                    assert!(rect.bottom() <= handle.bounds().top() && rect.size.width > px(50.));
                }
                let visible = cx.debug_bounds(marker).is_some();
                assert_eq!(visible, Some(name) == only, "{name} {actual:?}");
            }
            cx.update(|w, c| {
                assert!(focus.is_focused(w));
                let v = &board.read(c).usage;
                assert_eq!(v.location.quota_provider, Some(Provider::Codex));
                assert_eq!(
                    v.quota.selected_window(Provider::Codex),
                    Some("Codex:10080")
                );
                assert_eq!(v.quota.selected_window(Provider::Copilot), None);
            });
        }
        // A taller window can hold every condensed chart. Force actual overflow
        // here, then scroll the panes to two different providers independently.
        cx.simulate_resize(size(px(1060.), px(540.)));
        paint(&mut cx);
        let charts = app.read(|c| board.read(c).usage.chart_scroll.clone());
        let left = charts.bounds();
        let right = handle.bounds();
        assert!(charts.max_offset().y > px(35.));
        cx.simulate_event(ScrollEvent {
            position: left.center(),
            delta: ScrollDelta::Pixels(point(px(0.), -px(35.))),
            ..Default::default()
        });
        paint(&mut cx);
        assert!(cx.debug_bounds("quota-top-chart-Codex").is_some());
        assert!(cx.debug_bounds("quota-top-list-Codex").is_none());
        cx.simulate_event(ScrollEvent {
            position: right.center(),
            delta: ScrollDelta::Pixels(point(px(0.), -handle.max_offset().y)),
            ..Default::default()
        });
        paint(&mut cx);
        let left_context = cx.debug_bounds("quota-top-chart-Codex").unwrap();
        let right_context = cx.debug_bounds("quota-top-list-Copilot").unwrap();
        assert!(left_context.right() <= right_context.left());
        assert_eq!(charts.offset().y, -px(35.));
        assert!(cx.debug_bounds("quota-visible-Codex").is_none());
        assert!(cx.debug_bounds("quota-visible-Copilot").is_none());
        println!("split top left Codex {left_context:?}, right Copilot {right_context:?}");
    }

    #[core::prelude::v1::test]
    fn subscription_split_routes_input_and_restores_both_panes() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(1280.), px(800.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            seed_board(&mut b);
            b.reduced = true;
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let paint = |cx: &mut VisualTestContext| {
            draw(cx);
            draw(cx);
        };
        paint(&mut cx);
        let click = |cx: &mut VisualTestContext, id: &'static str| {
            let p = cx.debug_bounds(id).unwrap().center();
            cx.simulate_click(p, Modifiers::default());
            paint(cx);
        };
        let offsets = || {
            app.read(|c| {
                let v = &board.read(c).usage;
                (v.chart_scroll.offset().y, v.sub_scroll.offset().y)
            })
        };
        let left = cx.debug_bounds("quota-charts").unwrap();
        let right = cx.debug_bounds("quota-lists").unwrap();
        assert!(left.right() < right.left());
        assert!(cx.debug_bounds("quota-win-Codex-0").unwrap().left() > right.left());
        let wheel = |cx: &mut VisualTestContext, position| {
            cx.simulate_event(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(0.), px(-122.))),
                ..Default::default()
            });
            paint(cx);
        };
        wheel(&mut cx, left.center());
        let (chart, list) = offsets();
        assert!(chart < px(0.) && list == px(0.));
        wheel(&mut cx, right.center());
        assert_eq!(offsets().0, chart);
        assert!(offsets().1 < px(0.));
        click(&mut cx, "quota-filter-5h");
        assert_eq!(offsets(), (px(0.), px(0.)));
        assert!(cx.debug_bounds("quota-win-Codex-1").is_none());
        click(&mut cx, "quota-filter-all");
        click(&mut cx, "quota-win-Codex-1");
        assert_eq!(
            app.read(|c| board.read(c).usage.location.quota_provider),
            Some(Provider::Codex)
        );
        let handle =
            |cx: &mut VisualTestContext| cx.debug_bounds("usage-divider").unwrap().center();
        let initial = handle(&mut cx);
        click(&mut cx, "usage-divider");
        cx.simulate_keystrokes("home");
        paint(&mut cx);
        assert_eq!(
            cx.debug_bounds("quota-charts").unwrap().size.width,
            px(484.)
        );
        cx.simulate_keystrokes("end");
        paint(&mut cx);
        assert_eq!(cx.debug_bounds("quota-lists").unwrap().size.width, px(520.));
        cx.simulate_keystrokes("enter");
        paint(&mut cx);
        assert_eq!(handle(&mut cx), initial);
        let to = point(px(52.), px(271.));
        cx.simulate_mouse_down(initial, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
        paint(&mut cx);
        assert_eq!(
            cx.debug_bounds("quota-charts").unwrap().size.width,
            px(484.)
        );
        cx.simulate_keystrokes("escape");
        paint(&mut cx);
        cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
        paint(&mut cx);
        assert_eq!(handle(&mut cx), initial);
        wheel(&mut cx, left.center());
        wheel(&mut cx, right.center());
        let before = offsets();
        let target = cx.debug_bounds("quota-repo-Codex-0").unwrap().center();
        assert!(right.contains(&target));
        click(&mut cx, "quota-repo-Codex-0");
        assert_eq!(
            app.read(|c| board.read(c).usage.location.screen),
            Screen::Projects
        );
        // Simulate a second visit while Projects is on the stack.
        cx.update(|_, c| {
            board.update(c, |b, _| {
                b.usage.quota.window_filter = WindowFilter::FiveHour;
                b.usage
                    .quota
                    .set_selected_window(Provider::Codex, "Codex:300".into());
            })
        });
        click(&mut cx, "usage-back");
        assert_eq!(offsets(), before);
        app.read(|c| {
            let v = &board.read(c).usage;
            assert_eq!(v.location.screen, Screen::Subscriptions);
            assert_eq!(
                v.quota.selected_window(Provider::Codex),
                Some("Codex:10080")
            );
        });
        cx.simulate_resize(size(px(820.), px(540.)));
        paint(&mut cx);
        assert!(cx.debug_bounds("usage-divider").is_none());
        assert!(cx.debug_bounds("quota-charts").is_none());
        assert_eq!(cx.debug_bounds("quota-lists").unwrap().size.width, px(820.));
    }

    #[core::prelude::v1::test]
    fn quota_breakdown_renders_and_drills_down_at_compact_820x540() {
        verify_window(820., 540.);
    }

    #[core::prelude::v1::test]
    fn quota_breakdown_renders_and_drills_down_at_wide_1440x900() {
        verify_window(1440., 900.);
    }

    #[core::prelude::v1::test]
    fn quota_pills_and_breakdown_fit_across_all_eight_locales() {
        type PillSelectors = (&'static str, &'static str, &'static str);
        let agy_pills: &[PillSelectors] = &[
            (
                "quota-win-Antigravity-0",
                "quota-win-dur-Antigravity-0",
                "quota-win-reset-Antigravity-0",
            ),
            (
                "quota-win-Antigravity-1",
                "quota-win-dur-Antigravity-1",
                "quota-win-reset-Antigravity-1",
            ),
            (
                "quota-win-Antigravity-2",
                "quota-win-dur-Antigravity-2",
                "quota-win-reset-Antigravity-2",
            ),
        ];

        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                let (width, height) = (820., 540.);
                let mut app = TestAppContext::single();
                app.update(gpui::init);
                let window = app.open_window(size(px(width), px(height)), |w, c| {
                    let feed = c.new(|_| Feed::new());
                    let updater = c.new(|_| update::Updater::new());
                    let mut b = Board::new(w, c, &feed, &updater);
                    seed_board(&mut b);
                    b
                });
                let mut cx = VisualTestContext::from_window(window.into(), &app);
                draw(&mut cx);
                draw(&mut cx);

                let mut pills = Vec::new();
                for (win_id, dur_id, reset_id) in agy_pills {
                    let pb = cx
                        .debug_bounds(win_id)
                        .unwrap_or_else(|| panic!("missing {win_id} for {loc:?}"));
                    let db = cx
                        .debug_bounds(dur_id)
                        .unwrap_or_else(|| panic!("missing {dur_id} for {loc:?}"));
                    let rb = cx
                        .debug_bounds(reset_id)
                        .unwrap_or_else(|| panic!("missing {reset_id} for {loc:?}"));
                    assert!(
                        pb.right() <= px(width + 1.),
                        "{win_id} overflowed for {loc:?}: {pb:?}"
                    );
                    assert!(
                        db.left() >= pb.left() && db.right() <= pb.right() + px(0.5),
                        "{dur_id} clipped horizontally for {loc:?}: {db:?} vs {pb:?}"
                    );
                    assert!(
                        rb.left() >= pb.left()
                            && rb.right() <= pb.right() + px(0.5)
                            && rb.bottom() <= pb.bottom() + px(0.5)
                            && rb.size.height >= px(10.),
                        "{reset_id} clipped for {loc:?}: {rb:?} vs {pb:?}"
                    );
                    pills.push((pb, db));
                }

                // Pills 0 & 1 side-by-side; pill 2 wraps cleanly to row 2 at 820px.
                assert!(pills[1].0.left() >= pills[0].0.right(), "{loc:?}");
                assert!(pills[2].0.top() >= pills[0].0.bottom(), "{loc:?}");
                // Weekly badge on long-scope Elapsed pill 2 must not shrink vs pill 1.
                assert!(
                    (pills[2].1.size.width - pills[1].1.size.width).abs() < px(0.5),
                    "Weekly badge shrank for {loc:?}: {:?} vs {:?}",
                    pills[2].1.size.width,
                    pills[1].1.size.width
                );

                // Codex extra credits + repo/worktree + Grok + Copilot stay inside 820px width.
                for id in [
                    "quota-extra-credits-Codex",
                    "quota-repo-Codex-0",
                    "quota-wt-Codex-0-0",
                    "quota-wt-Codex-0-1",
                    "quota-win-Grok-0",
                    "quota-repo-Grok-0",
                    "quota-win-Copilot-0",
                    "quota-win-Copilot-1",
                    "quota-win-Copilot-2",
                ] {
                    let b = cx
                        .debug_bounds(id)
                        .unwrap_or_else(|| panic!("missing {id} for {loc:?}"));
                    assert!(
                        b.right() <= px(width + 1.),
                        "{id} overflowed for {loc:?}: {b:?}"
                    );
                }
            });
        }
    }
}
