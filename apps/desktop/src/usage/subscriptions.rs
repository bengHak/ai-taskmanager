use super::toolbar::{compact_button, strip};
use super::*;
use aitm::usage::subscriptions::{self as api, Cancel, Failure, Outcome, Provider, Sample};

#[derive(Default)]
struct Card {
    last: Option<Outcome>,
    task: Option<Task<()>>,
    cancel: Cancel,
    expanded: bool,
    checked_at: Option<i64>,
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
}
impl State {
    fn card(&self, p: Provider) -> &Card {
        match p {
            Provider::Codex => &self.codex,
            Provider::Claude => &self.claude,
        }
    }
    fn card_mut(&mut self, p: Provider) -> &mut Card {
        match p {
            Provider::Codex => &mut self.codex,
            Provider::Claude => &mut self.claude,
        }
    }
}
fn reason(f: Failure) -> &'static str {
    match f {
        Failure::MissingCli => tr(Msg::UsageSubErrMissingCli),
        Failure::Unsupported => tr(Msg::UsageSubErrUnsupported),
        Failure::NoAccount => tr(Msg::UsageSubErrNoAccount),
        Failure::NoSubscription => tr(Msg::UsageSubErrNoSubscription),
        Failure::Unavailable => tr(Msg::UsageSubErrUnavailable),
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
fn countdown(ts: i64, now: i64) -> String {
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
fn window_name(minutes: Option<i64>) -> String {
    match minutes {
        Some(300) => tr(Msg::UsageSubWindow5h).into(),
        Some(10080) => tr(Msg::UsageSubWindowWeekly).into(),
        Some(n) if n > 0 && n % 60 == 0 => plural(
            Msg::UsageSubWindowHoursOne,
            Msg::UsageSubWindowHoursOther,
            (n / 60) as usize,
        ),
        Some(n) if n >= 0 => plural(
            Msg::UsageSubWindowMinutesOne,
            Msg::UsageSubWindowMinutesOther,
            n as usize,
        ),
        Some(n) => {
            let s = n.to_string();
            fmt(Msg::UsageSubWindowMinutesOther, &[("count", &s)])
        }
        None => tr(Msg::UsageSubDurationUnavailable).into(),
    }
}
impl Board {
    pub(crate) fn stop_usage_subscriptions(&mut self) {
        self.usage.quota = State::default();
    }
    fn check_subscription(&mut self, p: Provider, c: &mut Context<Self>) {
        let card = self.usage.quota.card_mut(p);
        if card.task.is_some() {
            return;
        }
        let prior = card.last.take().and_then(|r| r.sample);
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
    pub(super) fn subscriptions(&self, c: &Context<Self>) -> Div {
        let mut content = col().w_full().child(
            strip()
                .py(px(10.))
                .child(title(tr(Msg::UsageSubTitle)))
                .child(txt(tr(Msg::UsageSubSubtitle), 11.5, SUB)),
        );
        let now = chrono::Utc::now().timestamp();
        for (provider, name) in [
            (Provider::Codex, "OpenAI · Codex"),
            (Provider::Claude, "Claude"),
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
                    content = content.child(self.subscription_data(provider, s, now, c));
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
            .child(self.usage_header(c))
            .child(scroll("usage-subscriptions", content))
    }
    fn subscription_data(&self, p: Provider, s: &Sample, now: i64, c: &Context<Self>) -> Div {
        let card = self.usage.quota.card(p);
        let account = s
            .account
            .as_ref()
            .map(|a| format!("{} {}", tr(Msg::UsageSubAccount), &a[..6]))
            .unwrap_or_else(|| tr(Msg::UsageSubCurrentAccount).into());
        let stale = s.stale || now.saturating_sub(s.checked_at) > 300;
        let mut out = col().w_full().child(
            strip()
                .child(txt(account, 12., TEXT))
                .children(s.plan.as_ref().map(|v| txt(v.clone(), 11.5, SUB)))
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
                )),
        );
        if s.windows.is_empty() {
            out = out.child(txt(tr(Msg::UsageSubWindowsUnavailable), 12., SUB).px(px(14.)));
        }
        for w in &s.windows {
            let percent = w
                .used_percent
                .map(|v| {
                    let pct_s = format!("{v:.1}");
                    fmt(Msg::UsageSubPctUsed, &[("pct", &pct_s)])
                })
                .unwrap_or_else(|| "—".into());
            let reset = w
                .resets_at
                .map(|ts| format!("{} · {}", local_time(ts), countdown(ts, now)))
                .unwrap_or_else(|| "—".into());
            out = out.child(
                strip()
                    .gap(px(12.))
                    .bg(rgb(SURFACE))
                    .child(
                        txt(w.scope.as_deref().unwrap_or("—").to_string(), 12., TEXT)
                            .min_w(px(90.)),
                    )
                    .child(
                        txt(window_name(w.duration_minutes), 12., SUB)
                            .w(px(144.))
                            .truncate(),
                    )
                    .child(mono(percent, 12., ACCENT).w(px(116.)).truncate())
                    .child(txt(tr(Msg::UsageSubNextReset), 11., MUTED))
                    .child(mono(reset, 11.5, SUB)),
            );
        }
        let count = s
            .banked
            .map(|v| v.to_string())
            .unwrap_or_else(|| "—".into());
        let mut bank = strip()
            .child(txt(tr(Msg::UsageSubBankedResets), 12., TEXT))
            .child(mono(count, 13., TEXT));
        if let Some(credits) = &s.credits {
            if let Some(ts) = credits
                .iter()
                .filter_map(|v| v.expires_at)
                .filter(|ts| *ts > now)
                .min()
            {
                bank = bank.child(txt(
                    format!("{} · {}", tr(Msg::UsageSubNextExpiry), local_time(ts)),
                    11.,
                    SUB,
                ));
            }
            if !credits.is_empty() {
                bank = bank.child(compact_button(
                    format!("quota-credits-{p:?}"),
                    format!("{} ({})", tr(Msg::CommonDetails), credits.len()),
                    card.expanded,
                    c,
                    move |b, _, _| b.usage.quota.card_mut(p).expanded ^= true,
                ));
            } else {
                bank = bank.child(txt(tr(Msg::UsageSubNoDetailsReturned), 11., SUB));
            }
        } else if s.banked.is_some() {
            bank = bank.child(txt(tr(Msg::UsageSubExpiryDetailsUnavailable), 11., SUB));
        }
        out = out.child(bank);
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
                        .child(txt(
                            credit.kind.clone().unwrap_or_else(|| "—".into()),
                            11.5,
                            TEXT,
                        ))
                        .child(mono(expiry, 11.5, SUB)),
                );
            }
        }
        out
    }
}
