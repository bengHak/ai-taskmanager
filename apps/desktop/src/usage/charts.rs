use super::toolbar::{compact_button, group_name, label, strip};
use super::*;
use std::collections::BTreeMap;

pub(super) fn amount(n: Option<i64>) -> String {
    n.map(|n| tokens(n.max(0) as u64))
        .unwrap_or_else(|| "—".into())
}
pub(super) fn cost(v: &Metrics) -> String {
    let Some(n) = v.cost_usd else {
        return "—".into();
    };
    let value = if n == 0. || n >= 0.01 {
        format!("${n:.2}")
    } else {
        format!("${n:.5}")
    };
    if v.unpriced + v.partial > 0 {
        format!("{value} · {}", t("일부", "partial"))
    } else if v.stale > 0 {
        format!("{value} · {}", t("캐시", "cached"))
    } else {
        value
    }
}
pub(super) fn measures(v: &Metrics) -> Div {
    let mut bar = strip().bg(rgb(SURFACE)).gap(px(24.)).py(px(9.));
    let sessions = if v.sessions == 0 && (v.unidentified_session || v.requests.is_some()) {
        "—".into()
    } else if v.unidentified_session {
        format!("{}+", v.sessions)
    } else {
        v.sessions.to_string()
    };
    for (name, value) in [
        (t("총 토큰", "Total tokens"), amount(v.tokens)),
        (t("추정 비용 (USD)", "Estimated cost (USD)"), cost(v)),
        (t("관측 세션", "Observed sessions"), sessions),
    ] {
        bar = bar.child(
            row()
                .gap(px(9.))
                .child(txt(name, 11.5, SUB))
                .child(mono(value, 17., TEXT).font_weight(FontWeight::SEMIBOLD)),
        );
    }
    if v.unpriced > 0 || v.partial > 0 {
        bar = bar.child(txt(
            format!(
                "{} {} · {} {}",
                v.estimated + v.reported + v.stale,
                t("가격 확인", "priced"),
                v.unpriced + v.partial,
                t("산정 불가 또는 일부", "unpriced or partial")
            ),
            11.,
            AMBER,
        ));
    }
    if v.unidentified_session {
        bar = bar.child(txt(
            t("일부 기록에 세션 ID 없음", "Some records lack a session ID"),
            11.,
            SUB,
        ));
    }
    bar
}

impl Board {
    pub(super) fn usage_body(&self, r: &Results, width: f32, c: &Context<Self>) -> Vec<Div> {
        let screen = r.key.screen;
        let mut body = col()
            .w_full()
            .child(measures(&r.main.summary))
            .child(line());
        let choices: &[Group] = match screen {
            Screen::Overview => &[Group::Hour, Group::Day, Group::Month],
            Screen::Time => &[Group::Hour, Group::Profile, Group::Day, Group::Month],
            Screen::Models => &[Group::Model, Group::Provider, Group::ClientModel],
            Screen::Projects => &[Group::Project, Group::Session],
            _ => &[],
        };
        let compare = r
            .comparison
            .as_ref()
            .is_some_and(|state| state.report().is_some());
        let mut heading = strip().py(px(8.)).gap(px(8.)).child(title(screen.name()));
        if !compare {
            if let Some((a, b)) = r.key.query.period.dates(r.key.today) {
                heading = heading.child(mono(format!("{a} – {b}"), 11., SUB));
            } else {
                heading = heading.child(txt(t("전체 기간", "All time"), 11., SUB));
            }
        }
        heading = heading.child(div().flex_1());
        for g in choices.iter().copied() {
            heading = heading.child(compact_button(
                format!("usage-group-{g:?}"),
                group_name(g),
                r.key.query.group == g,
                c,
                move |b, _, _| b.set_usage_group(g),
            ));
        }
        body = body.child(heading);
        if let Some(comparison) = &r.comparison {
            body = body.child(comparison.banner(&r.key));
        }
        let show_chart = matches!(screen, Screen::Overview | Screen::Time | Screen::Models)
            && !r.timeline.is_empty();
        if screen == Screen::Activity {
            body = body.child(self.usage_activity(r, c));
        } else if show_chart && !compare {
            body = body.child(self.usage_chart(r, width, c));
        }
        if screen == Screen::Overview {
            let a =
                self.usage_ranking(&r.main.models, t("상위 모델", "Top models"), "models", r, c);
            let b = self.usage_ranking(
                &r.main.agents,
                t("상위 에이전트", "Top agents"),
                "agents",
                r,
                c,
            );
            body = body.child(if width >= 740. {
                row()
                    .items_start()
                    .gap(px(16.))
                    .px(px(14.))
                    .child(a)
                    .child(b)
            } else {
                col().px(px(14.)).child(a).child(b)
            });
        }
        if r.main.unknown_date.tokens.is_some() || r.main.unknown_date.requests.is_some() {
            body = body.child(
                txt(
                    format!(
                        "{}  {} · {} · {} {}",
                        t("날짜 미상", "Unknown date"),
                        amount(r.main.unknown_date.tokens),
                        cost(&r.main.unknown_date),
                        r.main.unknown_date.requests.unwrap_or(0),
                        t("요청", "requests")
                    ),
                    11.5,
                    AMBER,
                )
                .px(px(14.)),
            );
        }
        let mut items = vec![body];
        items.extend(self.usage_table(r, width, c));
        if show_chart && compare {
            items.push(self.usage_chart(r, width, c));
        }
        items.push(txt(t("Tokscale 4.23.1 · 로컬 기록 및 캐시 가격 · — 미제공 · 재구성된 일별 추정 제외",
            "Tokscale 4.23.1 · local records and cached prices · — unavailable · reconstructed daily estimates excluded"),11.,MUTED).px(px(14.)).py(px(8.)));
        items
    }
    fn usage_ranking(
        &self,
        rows: &[Row],
        name: &str,
        id: &str,
        r: &Results,
        c: &Context<Self>,
    ) -> Div {
        let mut list = col().flex_1().min_w_0().child(section(name.to_owned()));
        for (i, item) in rows.iter().take(4).enumerate() {
            let key = item.key.clone();
            let title = label(&key);
            let frac = item.values.tokens.unwrap_or(0) as f32
                / r.main.summary.tokens.unwrap_or(1).max(1) as f32;
            list = list.child(
                raw_control(
                    format!("rank-{id}-{i}"),
                    title.clone(),
                    false,
                    c,
                    move |b, w, c| b.open_usage_bucket(key.clone(), w, c),
                )
                .bg(rgb(SURFACE))
                .border_color(rgb(BORDER_SUBTLE))
                .rounded(px(0.))
                .h(px(29.))
                .gap(px(8.))
                .px(px(8.))
                .child(super::table::icon(&item.key))
                .child(txt(title, 12., TEXT).flex_1().min_w_0().truncate())
                .child(
                    div().w(px(55.)).h(px(4.)).bg(rgb(RAISED)).child(
                        div()
                            .w(relative(frac.clamp(0., 1.)))
                            .h_full()
                            .bg(rgb(ACCENT)),
                    ),
                )
                .child(
                    mono(amount(item.values.tokens), 11.5, SUB)
                        .w(px(54.))
                        .text_right(),
                ),
            );
        }
        list
    }
    fn usage_chart(&self, r: &Results, width: f32, c: &Context<Self>) -> Div {
        let costs = self.usage.location.cost_chart;
        let mut rows: Vec<_> = r
            .timeline
            .iter()
            .map(|v| {
                (
                    v.key.clone(),
                    if costs {
                        v.values.cost_usd
                    } else {
                        v.values.tokens.map(|n| n as f64)
                    },
                )
            })
            .collect();
        // Explicit empty local days keep gaps visible on short calendar ranges.
        if rows
            .first()
            .is_some_and(|(k, _)| matches!(k, Bucket::Day(_)))
            && let Some((a, b)) = r.key.query.period.dates(r.key.today)
            && (b - a).num_days() <= 90
        {
            let mut values: BTreeMap<_, _> = rows.into_iter().collect();
            for day in a.iter_days().take_while(|d| *d <= b) {
                values.entry(Bucket::Day(day)).or_insert(None);
            }
            rows = values.into_iter().collect();
        }
        let max_bars = if width >= 900. { 48 } else { 24 };
        let pages = rows.len().div_ceil(max_bars);
        let page = self.usage.location.chart_page.min(pages.saturating_sub(1));
        let bars = &rows[page * max_bars..((page + 1) * max_bars).min(rows.len())];
        let max = rows.iter().filter_map(|(_, n)| *n).fold(0f64, f64::max);
        let name = if r.key.screen == Screen::Models {
            t("모델 추이", "Model trend")
        } else if rows
            .first()
            .is_some_and(|(k, _)| matches!(k, Bucket::Week(_)))
        {
            t("주별 추이", "Weekly trend")
        } else {
            group_name(r.key.query.group)
        };
        let mut head = row()
            .gap(px(7.))
            .child(txt(name, 12., TEXT).font_weight(FontWeight::SEMIBOLD))
            .child(div().flex_1());
        if pages > 1 {
            head = head
                .child(compact_button(
                    "chart-previous",
                    t("이전 구간", "Previous range"),
                    false,
                    c,
                    move |b, _, _| b.usage.location.chart_page = page.saturating_sub(1),
                ))
                .child(mono(format!("{} / {pages}", page + 1), 10.5, SUB))
                .child(compact_button(
                    "chart-next",
                    t("다음 구간", "Next range"),
                    false,
                    c,
                    move |b, _, _| b.usage.location.chart_page = (page + 1).min(pages - 1),
                ));
        }
        for (on, title) in [
            (false, t("토큰", "Tokens")),
            (true, t("비용 (USD)", "Cost (USD)")),
        ] {
            head = head.child(compact_button(
                format!("usage-chart-{on}"),
                title,
                costs == on,
                c,
                move |b, _, _| b.usage.location.cost_chart = on,
            ));
        }
        let mut plot = row().items_end().gap(px(3.)).h(px(105.)).w_full();
        let labeled = bars.len() < 12;
        for (i, (key, value)) in bars.iter().enumerate() {
            let key = key.clone();
            let height = value
                .filter(|_| max > 0.)
                .map_or(0., |v| (v / max * if labeled { 69. } else { 89. }) as f32);
            let display = match value {
                Some(v) if costs => format!("${v:.4}"),
                Some(v) => exact_tokens(*v as u64),
                None => "—".into(),
            };
            let tick = match &key {
                Bucket::Day(day) | Bucket::Week(day) => day.format("%m-%d").to_string(),
                Bucket::Hour(_, h, _) => format!("{h:02}:00"),
                _ => label(&key),
            };
            let tooltip = format!("{} · {display}", label(&key));
            let color = if costs { VIOLET } else { ACCENT };
            let mut cell = raw_control(
                format!("usage-chart-bar-{i}"),
                tooltip.clone(),
                false,
                c,
                move |b, w, c| b.open_usage_bucket(key.clone(), w, c),
            )
            .track_focus(&self.usage_bucket_focus(c))
            .tooltip(tip(tooltip))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex_col()
            .justify_end()
            .items_center()
            .bg(rgb(SURFACE))
            .rounded(px(0.))
            .border_color(rgb(BORDER_SUBTLE))
            .hover(|s| s.bg(rgb(HOVER)));
            if labeled {
                cell = cell.child(mono(display, 10., SUB).truncate());
            }
            cell = cell.child(
                div()
                    .w(relative(0.70))
                    .max_w(px(92.))
                    .h(px(height.max(1.)))
                    .bg(rgb(if value.is_some() { color } else { LINE })),
            );
            if labeled {
                cell = cell.child(mono(tick, 10., SUB).truncate());
            }
            plot = plot.child(cell);
        }
        let end = |n: Option<&(Bucket, Option<f64>)>| n.map(|(k, _)| label(k)).unwrap_or_default();
        col()
            .mx(px(14.))
            .mb(px(6.))
            .p(px(9.))
            .gap(px(5.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(head)
            .child(plot)
            .child(
                row()
                    .child(mono(end(bars.first()), 10.5, SUB))
                    .child(div().flex_1())
                    .child(mono(end(bars.last()), 10.5, SUB)),
            )
    }
    fn usage_activity(&self, r: &Results, c: &Context<Self>) -> Div {
        let (start, end) = Period::Year.dates(r.key.today).unwrap();
        let days: BTreeMap<_, _> = r
            .timeline
            .iter()
            .filter_map(|row| {
                if let Bucket::Day(d) = row.key {
                    Some((d, &row.values))
                } else {
                    None
                }
            })
            .collect();
        let max = days
            .values()
            .filter_map(|v| v.tokens)
            .max()
            .unwrap_or(1)
            .max(1) as f64;
        let mut date = start - Days::new(u64::from(start.weekday().num_days_from_monday()));
        let mut grid = row().gap(px(2.)).items_start();
        while date <= end {
            let mut week = col().flex_1().gap(px(2.));
            for _ in 0..7 {
                let d = date;
                date = date.succ_opt().unwrap();
                if d < start || d > end {
                    week = week.child(div().h(px(11.)));
                    continue;
                }
                let value = days.get(&d);
                let n = value.and_then(|v| v.tokens);
                let color = if n.unwrap_or(0) > 0 || value.and_then(|v| v.messages).unwrap_or(0) > 0
                {
                    [0x244746, 0x32736c, 0x469c90, ACCENT]
                        [((n.unwrap_or(0) as f64 / max).sqrt() * 3.).round().min(3.) as usize]
                } else {
                    RAISED
                };
                let hint = format!("{d} · {}", amount(n));
                week = week.child(
                    raw_control(
                        format!("usage-day-{d}"),
                        hint.clone(),
                        false,
                        c,
                        move |b, w, c| b.open_usage_bucket(Bucket::Day(d), w, c),
                    )
                    .h(px(11.))
                    .w_full()
                    .rounded(px(2.))
                    .bg(rgb(color))
                    .border_color(rgb(BORDER_SUBTLE))
                    .track_focus(&self.usage_bucket_focus(c))
                    .tooltip(tip(hint)),
                );
            }
            grid = grid.child(week);
        }
        let mut stats = row().gap(px(15.)).flex_wrap();
        for (name, val) in [
            (t("활동일", "Active days"), r.main.active_days.to_string()),
            (
                t("현재 연속", "Current streak"),
                r.main.current_streak.to_string(),
            ),
            (
                t("최장 연속", "Longest streak"),
                r.main.longest_streak.to_string(),
            ),
            (
                t("상위 모델", "Top model"),
                r.main
                    .models
                    .first()
                    .map(|r| label(&r.key))
                    .unwrap_or_else(|| "—".into()),
            ),
        ] {
            stats = stats.child(
                row()
                    .gap(px(5.))
                    .child(txt(name, 11., SUB))
                    .child(mono(val, 12., TEXT)),
            );
        }
        col()
            .mx(px(14.))
            .gap(px(8.))
            .child(stats)
            .child(grid)
            .child(
                row()
                    .child(mono(start.to_string(), 11., SUB))
                    .child(div().flex_1())
                    .child(txt(
                        t(
                            "빈 칸 · 관측 기록 없음",
                            "Empty cell · no observed activity",
                        ),
                        11.,
                        SUB,
                    ))
                    .child(div().flex_1())
                    .child(mono(end.to_string(), 11., SUB)),
            )
    }
}
