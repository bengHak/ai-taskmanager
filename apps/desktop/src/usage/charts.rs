use super::toolbar::{compact_button, group_name, label, strip};
use super::*;
use std::collections::BTreeMap;

pub(super) fn amount(n: Option<i64>) -> String {
    n.map(|n| tokens(n.max(0) as u64))
        .unwrap_or_else(|| "—".into())
}
pub(super) fn exact_amount(n: Option<i64>) -> String {
    n.map_or_else(|| "—".into(), |n| exact_tokens(n.max(0) as u64))
}
pub(super) fn exact_cost(n: f64) -> String {
    // Report decimal precision without the f64 accumulation tail.
    if n == 0. {
        return "$0.00".into();
    }
    if n.abs() < 1e-12 || n.abs() >= 1e15 {
        let scientific = format!("{n:.14e}");
        let (mantissa, power) = scientific.split_once('e').unwrap_or((&scientific, "0"));
        return format!(
            "${}e{power}",
            mantissa.trim_end_matches('0').trim_end_matches('.')
        );
    }
    let precision = (14. - n.abs().log10().floor()).max(2.) as usize;
    let mut decimal = format!("{n:.precision$}");
    let point = decimal.find('.').unwrap_or(decimal.len());
    while decimal.ends_with('0') && decimal.len() > point + 3 {
        decimal.pop();
    }
    format!("${decimal}")
}
pub(super) fn sessions(v: &Metrics) -> String {
    v.observed_sessions().map_or_else(
        || "—".into(),
        |n| {
            if v.unidentified_session {
                format!("{n}+")
            } else {
                n.to_string()
            }
        },
    )
}
pub(super) fn cost(v: &Metrics) -> String {
    format_cost(v, false)
}
pub(super) fn detailed_cost(v: &Metrics) -> String {
    format_cost(v, true)
}
fn format_cost(v: &Metrics, exact: bool) -> String {
    let Some(n) = v.cost_usd else {
        return "—".into();
    };
    let value = if exact {
        exact_cost(n)
    } else if n > 0. && n < 0.00001 {
        "<$0.00001".into()
    } else if n == 0. || n >= 0.01 {
        format!("${n:.2}")
    } else {
        format!("${n:.5}")
    };
    if v.unpriced + v.partial > 0 {
        format!("{value} · {}", tr(Msg::UsageChartsPartial))
    } else if v.stale > 0 {
        format!("{value} · {}", tr(Msg::UsageChartsCached))
    } else {
        value
    }
}
pub(super) fn measures(v: &Metrics) -> Div {
    let mut bar = strip().bg(rgb(SURFACE)).gap(px(24.)).py(px(9.));
    for (name, value) in [
        (tr(Msg::UsageChartsTotalTokens), exact_amount(v.tokens)),
        (tr(Msg::UsageChartsEstimatedCost), detailed_cost(v)),
        (tr(Msg::UsageChartsObservedSessionsPeriod), sessions(v)),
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
                tr(Msg::UsageChartsPriced),
                v.unpriced + v.partial,
                tr(Msg::UsageChartsUnpricedOrPartial)
            ),
            11.,
            AMBER,
        ));
    }
    if v.unidentified_session {
        bar = bar.child(txt(tr(Msg::UsageChartsSomeLackSessionId), 11., SUB));
    }
    bar
}

impl Board {
    pub(super) fn usage_body(
        &self,
        r: &Results,
        width: f32,
        w: &Window,
        c: &Context<Self>,
    ) -> Vec<Div> {
        let screen = r.key.screen;
        let mut body = col()
            .w_full()
            .child(measures(&r.main.summary))
            .child(line());
        let scoped_repo = r
            .key
            .query
            .scope
            .iter()
            .any(|k| matches!(k, Bucket::Repo(_)));
        let choices: &[Group] = match screen {
            Screen::Overview => &[Group::Hour, Group::Day, Group::Month],
            Screen::Time => &[Group::Hour, Group::Profile, Group::Day, Group::Month],
            Screen::Models => &[Group::Model, Group::Provider, Group::ClientModel],
            Screen::Projects if scoped_repo => &[Group::Worktree, Group::Folder, Group::Session],
            Screen::Projects => &[Group::Repo, Group::Folder, Group::Session],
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
                heading = heading.child(txt(tr(Msg::UsageChartsAllTime), 11., SUB));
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
        heading = heading.child(compact_button(
            "usage-jump-table",
            tr(Msg::UsageChartsJumpToTable),
            false,
            c,
            |b, w, c| {
                b.usage.scroll.scroll_to_top_of_item(1);
                b.usage.table_focus.as_ref().unwrap_or(&b.root).focus(w, c);
            },
        ));
        body = body.child(heading);
        if let Some(comparison) = &r.comparison {
            body = body.child(comparison.banner(&r.key));
        }
        if screen == Screen::Activity {
            body = body.child(self.usage_activity(r, c));
        } else if let Some(chart) = &r.chart
            && !compare
        {
            body = body.child(self.usage_chart(chart, screen, width, w, c));
        }
        if screen == Screen::Overview {
            let a = self.usage_ranking(
                &r.main.models,
                tr(Msg::UsageChartsTopModels),
                "models",
                r,
                c,
            );
            let b = self.usage_ranking(
                &r.main.agents,
                tr(Msg::UsageChartsTopAgents),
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
                        tr(Msg::UsageChartsUnknownDate),
                        amount(r.main.unknown_date.tokens),
                        cost(&r.main.unknown_date),
                        r.main.unknown_date.requests.unwrap_or(0),
                        tr(Msg::UsageChartsRequests)
                    ),
                    11.5,
                    AMBER,
                )
                .px(px(14.)),
            );
        }
        let mut items = vec![body];
        items.extend(self.usage_table(r, width, c));
        if let Some(chart) = &r.chart
            && compare
        {
            items.push(self.usage_chart(chart, screen, width, w, c));
        }
        items.push(
            txt(tr(Msg::UsageChartsTokscaleFooter), 11., MUTED)
                .px(px(14.))
                .py(px(8.)),
        );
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
            (
                tr(Msg::UsageChartsActiveDays),
                r.main.active_days.to_string(),
            ),
            (
                tr(Msg::UsageChartsCurrentStreak),
                r.main.current_streak.to_string(),
            ),
            (
                tr(Msg::UsageChartsLongestStreak),
                r.main.longest_streak.to_string(),
            ),
            (
                tr(Msg::UsageChartsTopModel),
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
                    .child(txt(tr(Msg::UsageChartsEmptyCell), 11., SUB))
                    .child(div().flex_1())
                    .child(mono(end.to_string(), 11., SUB)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn currency_preserves_positive_micropayments_in_compact_and_exact_views() {
        let price = |cost_usd| Metrics {
            cost_usd,
            ..Metrics::default()
        };
        assert_eq!(cost(&price(None)), "—");
        assert_eq!(cost(&price(Some(0.))), "$0.00");
        assert_eq!(cost(&price(Some(0.000002))), "<$0.00001");
        assert_eq!(detailed_cost(&price(Some(0.000002))), "$0.000002");
        assert_eq!(
            detailed_cost(&price(Some(0.020201999999999998))),
            "$0.020202"
        );
        assert_eq!(detailed_cost(&price(Some(10_100. * 0.000002))), "$0.0202");
        assert_eq!(detailed_cost(&price(Some(0.000000000000000001))), "$1e-18");
    }
}
