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
        Failure::MissingCli => t(
            "지원되는 CLI를 설치한 후 다시 확인하세요.",
            "Install the provider CLI or bundled helper, then retry.",
        ),
        Failure::Unsupported => t(
            "설치된 버전 또는 프로필에서 지원하지 않습니다.",
            "Unsupported by this CLI version or profile.",
        ),
        Failure::NoAccount => t("로그인된 계정 없음", "No signed-in account"),
        Failure::NoSubscription => t(
            "구독 계정으로 로그인되지 않았습니다.",
            "This login does not identify a subscription account.",
        ),
        Failure::Unavailable => t(
            "계정 한도가 반환되지 않았습니다. 로그인 상태를 확인하세요.",
            "No account limits returned. Check the provider login.",
        ),
        Failure::Timeout => t(
            "요청 시간이 초과되었습니다.",
            "The provider request timed out.",
        ),
        Failure::Cancelled => t("요청 취소됨", "Request cancelled"),
        Failure::AccountChanged => t(
            "계정이 변경되었습니다. 다시 확인하세요.",
            "Account changed. Check again.",
        ),
        Failure::Request => t(
            "제공자 요청 실패 · 다시 확인하세요.",
            "Provider request failed. Check again.",
        ),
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
        return t("경과", "elapsed").into();
    }
    let m = left.saturating_add(59) / 60;
    if m >= 1440 {
        format!("{}d {}h", m / 1440, m % 1440 / 60)
    } else if m >= 60 {
        format!("{}h {}m", m / 60, m % 60)
    } else {
        format!("{m}m")
    }
}
fn window_name(minutes: Option<i64>) -> String {
    match minutes {
        Some(300) => t("5시간", "5 hours").into(),
        Some(10080) => t("주간", "Weekly").into(),
        Some(n) if n % 60 == 0 => format!("{} {}", n / 60, t("시간", "hours")),
        Some(n) => format!("{n} {}", t("분", "min")),
        None => t("기간 미확인", "Duration unavailable").into(),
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
                .child(title(t("구독 한도", "Subscription limits")))
                .child(txt(
                    t(
                        "계정 제공자가 보고한 사용 구간 및 리셋권",
                        "Usage windows and banked resets reported by your provider",
                    ),
                    11.5,
                    SUB,
                )),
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
                    format!("{} {}", t("확인 시각", "Last checked"), local_time(ts)),
                    11.,
                    SUB,
                ));
            }
            if card.task.is_none() {
                head = head.child(compact_button(
                    format!("quota-check-{provider:?}"),
                    format!("{} {name}", t("확인", "Check")),
                    false,
                    c,
                    move |b, _, c| b.check_subscription(provider, c),
                ));
            } else {
                head = head.child(txt(t("확인 중…", "Checking…"), 11., SUB));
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
                    txt(t("확인 전", "Not checked"), 11.5, SUB)
                        .px(px(14.))
                        .py(px(6.)),
                );
            }
            if provider == Provider::Claude {
                content=content.child(strip().child(txt(t("Claude 리셋권 수량·만료일은 헬퍼에서 제공하지 않습니다.","Claude reset counts and expiries are unavailable from this helper."),11.5,SUB))
                    .child(compact_button("claude-settings",t("Claude 설정 · 사용량","Claude Settings · Usage"),false,c,|_,_,c|c.open_url("https://claude.ai/settings/usage"))));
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
            .map(|a| format!("{} {}", t("계정", "Account"), &a[..6]))
            .unwrap_or_else(|| t("현재 계정", "Current account").into());
        let stale = s.stale || now.saturating_sub(s.checked_at) > 300;
        let mut out = col().w_full().child(
            strip()
                .child(txt(account, 12., TEXT))
                .children(s.plan.as_ref().map(|v| txt(v.clone(), 11.5, SUB)))
                .child(txt(
                    format!(
                        "{} · {}",
                        if stale {
                            t("이전 결과", "Stale result")
                        } else {
                            t("확인 시각", "Last checked")
                        },
                        local_time(s.checked_at)
                    ),
                    11.,
                    if stale { AMBER } else { SUB },
                )),
        );
        if s.windows.is_empty() {
            out = out.child(
                txt(t("사용 구간 미제공", "Usage windows unavailable"), 12., SUB).px(px(14.)),
            );
        }
        for w in &s.windows {
            let percent = w
                .used_percent
                .map(|v| format!("{v:.1}% {}", t("사용", "used")))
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
                    .child(txt(window_name(w.duration_minutes), 12., SUB).w(px(120.)))
                    .child(mono(percent, 12., ACCENT).w(px(100.)))
                    .child(txt(t("다음 초기화", "Next reset"), 11., MUTED))
                    .child(mono(reset, 11.5, SUB)),
            );
        }
        let count = s
            .banked
            .map(|v| v.to_string())
            .unwrap_or_else(|| "—".into());
        let mut bank = strip()
            .child(txt(t("보유 리셋권", "Banked resets"), 12., TEXT))
            .child(mono(count, 13., TEXT));
        if let Some(credits) = &s.credits {
            if let Some(ts) = credits
                .iter()
                .filter_map(|v| v.expires_at)
                .filter(|ts| *ts > now)
                .min()
            {
                bank = bank.child(txt(
                    format!(
                        "{} · {}",
                        t("가장 가까운 만료", "Next expiry"),
                        local_time(ts)
                    ),
                    11.,
                    SUB,
                ));
            }
            if !credits.is_empty() {
                bank = bank.child(compact_button(
                    format!("quota-credits-{p:?}"),
                    format!("{} ({})", t("상세", "Details"), credits.len()),
                    card.expanded,
                    c,
                    move |b, _, _| b.usage.quota.card_mut(p).expanded ^= true,
                ));
            } else {
                bank = bank.child(txt(t("반환된 상세 없음", "No details returned"), 11., SUB));
            }
        } else if s.banked.is_some() {
            bank = bank.child(txt(
                t("만료 내역 미제공", "Expiry details unavailable"),
                11.,
                SUB,
            ));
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
                                t("만료", "Expired")
                            } else {
                                t("만료 예정", "Expires")
                            }
                        )
                    })
                    .unwrap_or_else(|| {
                        if credit.expired {
                            t("만료", "Expired")
                        } else {
                            t("만료일 미확인", "Expiry unavailable")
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
