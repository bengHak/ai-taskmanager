use super::toolbar::{compact_button, strip};
use super::*;
use aitm::usage::{
    quota_attribution::{AttributionBasis, BreakdownGroup, WindowFilter},
    subscriptions::{self as api, Cancel, Failure, Outcome, Provider, Sample},
};

#[derive(Default)]
struct Card {
    last: Option<Outcome>,
    task: Option<Task<()>>,
    cancel: Cancel,
    expanded: bool,
    checked_at: Option<i64>,
    selected_window: Option<String>,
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
        }
    }
    fn card_mut(&mut self, p: Provider) -> &mut Card {
        match p {
            Provider::Codex => &mut self.codex,
            Provider::Claude => &mut self.claude,
            Provider::Antigravity => &mut self.antigravity,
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
        for card in [&mut self.codex, &mut self.claude, &mut self.antigravity] {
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

impl Board {
    pub(crate) fn stop_usage_subscriptions(&mut self) {
        // Cancel any in-flight provider checks, but preserve already-fetched
        // quota cards and view toggles across tab navigation and drilldowns.
        self.usage.quota.cancel_pending();
    }
    pub(super) fn check_subscription(&mut self, p: Provider, c: &mut Context<Self>) {
        let card = self.usage.quota.card_mut(p);
        if card.task.is_some() {
            return;
        }
        let prior = card.last.as_ref().and_then(|r| r.sample.clone());
        let cancel = Cancel::default();
        card.cancel = cancel.clone();
        card.task = Some(c.spawn(async move |this, c| {
            let out = c
                .background_executor()
                .spawn(async move { api::read(p, prior, cancel) })
                .await;
            let _ = this.update(c, |b, c| {
                let card = b.usage.quota.card_mut(p);
                card.task = None;
                card.last = Some(out);
                card.checked_at = Some(chrono::Utc::now().timestamp());
                c.notify();
            });
        }));
    }
    pub(super) fn subscriptions(&self, width: f32, c: &Context<Self>) -> Div {
        let mut content = col().w_full().min_w_0().child(
            strip()
                .py(px(8.))
                .child(title(tr(Msg::UsageSubTitle)))
                .child(txt(tr(Msg::UsageQuotaSubtitle), 11.5, SUB)),
        );
        let now = chrono::Utc::now().timestamp();
        for (provider, name) in [
            (Provider::Codex, "OpenAI · Codex"),
            (Provider::Claude, "Claude"),
            (Provider::Antigravity, "Antigravity"),
        ] {
            let card = self.usage.quota.card(provider);
            let needle = self.usage_search.read(c).value().trim().to_lowercase();
            if !needle.is_empty()
                && !name.to_lowercase().contains(&needle)
                && !card
                    .last
                    .as_ref()
                    .and_then(|r| r.sample.as_ref())
                    .is_some_and(|s| {
                        s.windows
                            .iter()
                            .filter_map(|w| w.scope.as_ref())
                            .any(|name| name.to_lowercase().contains(&needle))
                    })
            {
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
            if let Some(ts) = card.checked_at
                && card.last.as_ref().is_some_and(|r| r.sample.is_none())
            {
                head = head.child(mono(
                    format!("{} {}", tr(Msg::UsageSubLastChecked), local_time(ts)),
                    11.,
                    SUB,
                ));
            }
            if card.task.is_none() {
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
            if let Some(last) = &card.last {
                if let Some(f) = last.failure {
                    content = content.child(txt(reason(f), 12., AMBER).px(px(14.)).py(px(4.)));
                }
                if let Some(s) = &last.sample {
                    content = content.child(self.subscription_data(provider, s, now, width, c));
                }
            } else if card.task.is_none() {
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
            .child(self.usage_header(c))
            .child(self.quota_controls(c))
            .child(line())
            .child(scroll("usage-subscriptions", content))
    }
    fn subscription_data(
        &self,
        p: Provider,
        s: &Sample,
        now: i64,
        width: f32,
        c: &Context<Self>,
    ) -> Div {
        let card = self.usage.quota.card(p);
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
                    card.expanded,
                    c,
                    move |b, _, _| b.usage.quota.card_mut(p).expanded ^= true,
                ));
            } else {
                meta = meta.child(txt(tr(Msg::UsageSubNoDetailsReturned), 11., SUB));
            }
        } else if s.banked.is_some() {
            meta = meta.child(txt(tr(Msg::UsageSubExpiryDetailsUnavailable), 11., SUB));
        }

        let mut out = col().w_full().min_w_0().child(meta);
        if card.expanded
            && let Some(credits) = &s.credits
        {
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
            out = out.child(self.quota_windows_and_breakdown(p, s, now, width, c));
        }
        out
    }
}
