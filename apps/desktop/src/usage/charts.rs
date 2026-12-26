use super::toolbar::{compact_button, label, strip};
use super::*;
use std::collections::BTreeMap;

pub(super) fn amount(n: Option<i64>) -> String {
    n.map(|n| tokens(n.max(0) as u64))
        .unwrap_or_else(|| "—".into())
}
pub(super) fn exact_amount(n: Option<i64>) -> String {
    n.map_or_else(|| "—".into(), |n| exact_tokens(n.max(0) as u64))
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
    let Some(n) = v.cost_usd else {
        return "—".into();
    };
    let value = usd(n);
    if v.unpriced + v.partial > 0 {
        format!("{value} · {}", tr(Msg::UsageChartsPartial))
    } else if v.stale > 0 {
        format!("{value} · {}", tr(Msg::UsageChartsCached))
    } else {
        value
    }
}
pub(super) fn measures(v: &Metrics) -> Div {
    let mut bar = strip()
        .bg(rgb(SURFACE))
        .gap_x(px(14.))
        .gap_y(px(4.))
        .py(px(7.));
    for (name, value) in [
        (tr(Msg::UsageChartsTotalTokens), exact_amount(v.tokens)),
        (tr(Msg::UsageChartsEstimatedCost), cost(v)),
        (tr(Msg::UsageChartsObservedSessionsPeriod), sessions(v)),
    ] {
        bar = bar.child(
            row()
                .gap(px(9.))
                .child(txt(name, 11.5, SUB))
                .child(mono(value, 15., TEXT).font_weight(FontWeight::SEMIBOLD)),
        );
    }
    if v.unpriced > 0 || v.partial > 0 {
        bar = bar.child(txt(
            fmt(
                Msg::UsagePriceRecords,
                &[
                    ("full", &(v.estimated + v.reported + v.stale).to_string()),
                    ("partial", &v.partial.to_string()),
                    ("missing", &v.unpriced.to_string()),
                ],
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

impl Results {
    pub(super) fn paired(&self) -> bool {
        self.key.screen == Screen::Activity
            || self.heatmap.is_some()
            || self.skyline.is_some()
            || self.key.report_3d && self.categories.is_some()
            || self.chart.is_some()
    }

    pub(super) fn split(&self, width: f32) -> bool {
        self.paired()
            && (width >= split::MIN_WIDTH
                || (width >= 820. && (self.chart.is_some() || self.skyline.is_some())))
    }
}

const WEEKS_PER_BAND: i64 = 27;

impl Board {
    pub(super) fn usage_scatter_only(&mut self, width: f32, w: &Window, c: &Context<Self>) -> Div {
        let search = self.usage_search.read(c).value().trim().to_lowercase();
        let axes = self.usage.scatter.axes;
        let empty_usage = std::collections::HashMap::new();
        let dataset = aitm::session_clusters::build_cluster_dataset(
            self.data.sessions.iter().map(Rc::as_ref),
            self.usage.tool_rollups.as_deref(),
            &empty_usage,
            axes,
            &search,
        );
        let rev = self.data.sessions_rev ^ self.usage.tool_rollups_rev.unwrap_or(0).rotate_left(17);
        let selected = self.selected.clone();
        let reduced = self.reduced;
        let heading = strip()
            .py(px(8.))
            .gap(px(8.))
            .child(title(Screen::Projects.name()))
            .child(div().flex_1())
            .child(compact_button(
                "usage-projects-table",
                crate::charts::copy::view_table(),
                false,
                c,
                |b, _, _| b.usage.location.projects_3d = false,
            ))
            .child(compact_button(
                "usage-projects-3d",
                crate::charts::copy::view_cluster_3d(),
                true,
                c,
                |b, _, _| b.usage.location.projects_3d = true,
            ));
        col().w_full().child(heading).child(
            crate::charts::session_scatter3d::render_session_scatter3d(
                &mut self.usage.scatter,
                &dataset,
                selected.as_ref(),
                rev,
                width,
                reduced,
                w,
                c,
            ),
        )
    }

    pub(super) fn usage_body(
        &mut self,
        r: &Results,
        width: f32,
        w: &Window,
        c: &Context<Self>,
    ) -> Div {
        let screen = self.usage.location.screen;
        let pending = self
            .usage_query_key(c)
            .is_some_and(|k| k != r.key && r.key.shares_trend(&k, &r.main));
        let scatter = screen == Screen::Projects && r.key.projects_3d;
        let paired = r.paired();
        let split = r.split(width) && !(width < split::MIN_WIDTH && self.usage.location.table_only);
        let table_only =
            !split && (self.usage.location.compact_table || self.usage.location.table_only);
        let (chart_width, table_width) = if split {
            let chart = self.usage.split.chart_width(width);
            (chart, width - 1. - chart)
        } else {
            (width, width)
        };
        let mut summary = measures(&r.main.summary);
        if r.comparison
            .as_ref()
            .and_then(comparison::State::report)
            .is_none()
        {
            summary = summary.child(div().flex_1()).child(
                if let Some((a, b)) = r.key.query.period.dates(r.key.today) {
                    mono(format!("{a} – {b}"), 11., SUB)
                } else {
                    txt(tr(Msg::UsageChartsAllTime), 11., SUB)
                },
            );
        }
        let mut body = col().w_full().flex_1().child(summary).child(line());
        if !self.usage_search.read(c).value().trim().is_empty() {
            body = body.child(
                txt(tr(Msg::UsageSearchHint), 11.5, SUB)
                    .px(px(14.))
                    .py(px(3.))
                    .whitespace_normal(),
            );
        }
        if !split && (screen != Screen::Agents || r.key.report_3d) {
            let mut heading = self.usage_modes(strip(), table_only, c);
            if paired {
                heading = heading.child(compact_button(
                    "usage-show-table",
                    crate::charts::copy::view_table(),
                    table_only,
                    c,
                    |b, _, _| b.usage.location.compact_table = true,
                ));
            }
            body = body.child(self.usage_groups(heading, c)).child(line());
        }
        if !pending && let Some(comparison) = &r.comparison {
            body = body.child(comparison.banner(&r.key).flex_none());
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

        let mut panes = row()
            .relative()
            .items_stretch()
            .gap_0()
            .flex_1()
            .min_h_0()
            .min_w_0();
        if scatter || paired && !table_only {
            let chart = if pending && let Some(chart) = &r.chart {
                col().w_full().min_h_full().child(self.usage_chart(
                    chart,
                    screen,
                    chart_width,
                    w,
                    c,
                ))
            } else {
                self.usage_plot(r, chart_width, w, c)
            };
            panes = panes.child(
                div()
                    .id("usage-plot-pane")
                    .debug_selector(|| "usage-plot-pane".into())
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.usage.chart_scroll)
                    .child(chart),
            );
        }
        if split {
            panes = panes.child(div().flex_none().w(px(1.)).bg(rgb(LINE)));
        }
        if !scatter && (!paired || split || table_only) {
            // Keep the current grid mounted during an in-place sort or refresh.
            let table = if pending
                && self.usage_query_key(c).is_some_and(|k| {
                    k.query.search != r.key.query.search || k.query.group != r.key.query.group
                }) {
                col()
                    .p(px(12.))
                    .child(txt(tr(Msg::UsageCalculating), 12., SUB))
            } else {
                self.usage_table(r, table_width, w, c)
            };
            panes = panes.child(table.w(px(table_width)).flex_none());
        }
        if split {
            panes = self.usage.split.finish_panes(panes, chart_width, w, c);
        }
        body.child(panes)
    }

    fn usage_plot(&mut self, r: &Results, width: f32, w: &Window, c: &Context<Self>) -> Div {
        let screen = r.key.screen;
        let mut body = col().w_full().min_h_full();
        let reduced = self.reduced;
        if let Some(grid) = &r.categories {
            body = body.child(crate::charts::skyline3d::render_categories(
                &mut self.usage.skyline,
                grid,
                self.usage.location.series_page,
                r.key.revision,
                width,
                reduced,
                w,
                c,
            ));
        } else if let Some(sky) = &r.skyline {
            body = body.child(crate::charts::skyline3d::render_skyline3d(
                &mut self.usage.skyline,
                sky,
                r.key.revision,
                width,
                reduced,
                w,
                c,
            ));
        } else if screen == Screen::Activity {
            body = body.child(self.usage_activity(r, c));
        } else if screen == Screen::Time && r.key.time_view == TimeView::Heatmap {
            if let Some(grid) = &r.heatmap {
                body = body.child(crate::charts::heatmap::render_heatmap(
                    &mut self.usage.heatmap,
                    grid,
                    r.key.revision,
                    width,
                    reduced,
                    w,
                    c,
                ));
            }
        } else if screen == Screen::Projects && r.key.projects_3d {
            let search = self.usage_search.read(c).value().trim().to_lowercase();
            let axes = self.usage.scatter.axes;
            let dataset = aitm::session_clusters::build_cluster_dataset(
                self.data.sessions.iter().map(Rc::as_ref),
                self.usage.tool_rollups.as_deref(),
                &r.usage_sessions,
                axes,
                &search,
            );
            let rev = (r.key.revision as u64)
                ^ self.data.sessions_rev.rotate_left(7)
                ^ self.usage.tool_rollups_rev.unwrap_or(0).rotate_left(19);
            let selected = self.selected.clone();
            body = body.child(crate::charts::session_scatter3d::render_session_scatter3d(
                &mut self.usage.scatter,
                &dataset,
                selected.as_ref(),
                rev,
                width,
                reduced,
                w,
                c,
            ));
        } else if let Some(chart) = &r.chart {
            body = body.child(self.usage_chart(chart, screen, width, w, c));
        }
        if screen == Screen::Overview && !(r.main.models.is_empty() && r.main.agents.is_empty()) {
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
            body = body.child(
                row()
                    .flex_none()
                    .items_start()
                    .gap(px(16.))
                    .px(px(14.))
                    .pb(px(12.))
                    .child(a)
                    .child(b),
            );
        }
        body
    }

    pub(super) fn switch_report_3d(&mut self, three: bool) {
        use crate::charts::skyline3d::SkylineMetric;
        let v = &mut self.usage;
        v.location.table_only = false;
        v.location.compact_table = false;
        v.chart_scroll.set_offset(Point::default());
        if v.location.report_3d == three {
            return;
        }
        v.location.report_3d = three;
        v.skyline.hovered = None;
        v.chart_hover = None;
        if v.location.screen != Screen::Agents {
            if three {
                v.skyline.metric = if v.location.cost_chart {
                    SkylineMetric::Cost
                } else {
                    SkylineMetric::Tokens
                };
                v.skyline
                    .morph
                    .seed_outgoing(v.trend_morph.target_samples());
            } else {
                v.location.cost_chart = v.skyline.metric == SkylineMetric::Cost;
                v.trend_morph
                    .seed_outgoing(v.skyline.morph.target_samples());
            }
        }
    }

    pub(super) fn switch_time_view(&mut self, next: TimeView) {
        self.usage.location.table_only = false;
        self.usage.location.compact_table = false;
        self.usage.chart_scroll.set_offset(Point::default());
        let prev = self.usage.location.time_view;
        if prev == next {
            return;
        }
        // Seed cross-view 2D <-> 3D Particle-Morph from the exact outgoing geometry!
        if let Some(res) = self.usage.results.clone() {
            match (prev, next) {
                (TimeView::Heatmap, TimeView::Skyline) => {
                    if let Some(grid) = &res.heatmap {
                        let mut samples = Vec::new();
                        crate::charts::heatmap::emit_heatmap_samples(
                            grid,
                            self.usage.heatmap.metric,
                            420,
                            &mut samples,
                        );
                        self.usage.skyline.morph.seed_outgoing(samples);
                    }
                }
                (TimeView::Skyline, TimeView::Heatmap) => {
                    if let Some(sky) = &res.skyline {
                        let mut samples = Vec::new();
                        let b = self.usage.skyline.canvas_bounds.get();
                        let sz = if f32::from(b.size.width) > 20.0 {
                            (f32::from(b.size.width), f32::from(b.size.height))
                        } else {
                            (1100.0, 286.0)
                        };
                        crate::charts::skyline3d::emit_skyline_samples(
                            sky,
                            self.usage.skyline.metric,
                            &self.usage.skyline.camera,
                            sz,
                            420,
                            &mut samples,
                        );
                        self.usage.heatmap.morph.seed_outgoing(samples);
                    }
                }
                _ => {}
            }
        }
        self.usage.location.time_view = next;
    }

    pub(super) fn switch_activity_3d(&mut self, to_3d: bool) {
        self.usage.location.table_only = false;
        self.usage.location.compact_table = false;
        self.usage.chart_scroll.set_offset(Point::default());
        if self.usage.location.activity_3d == to_3d {
            return;
        }
        if to_3d && let Some(res) = self.usage.results.clone() {
            // Emit 2D Activity calendar cells as outgoing cloud for 2D -> 3D Skyline morph!
            let mut samples = Vec::new();
            let (start, end) = Period::Year
                .dates(res.key.today)
                .unwrap_or((res.key.today, res.key.today));
            let monday = start - Days::new(u64::from(start.weekday().num_days_from_monday()));
            let total_weeks = (end - monday).num_days() / 7 + 1;
            let max_tok = res
                .timeline
                .iter()
                .filter_map(|row| row.values.tokens)
                .max()
                .unwrap_or(1)
                .max(1) as f64;
            for (i, row) in res.timeline.iter().enumerate() {
                if let Bucket::Day(d) = row.key
                    && d >= start
                    && d <= end
                    && row.values.tokens.unwrap_or(0) > 0
                {
                    let week = (d - monday).num_days() / 7;
                    let band = week / WEEKS_PER_BAND;
                    let columns = if band == 0 {
                        WEEKS_PER_BAND
                    } else {
                        total_weeks - WEEKS_PER_BAND
                    };
                    let fx = ((week % WEEKS_PER_BAND) as f32 + 0.5) / columns as f32;
                    let fy =
                        (band as f32 * 7. + d.weekday().num_days_from_monday() as f32 + 0.5) / 14.;
                    let ratio = (row.values.tokens.unwrap_or(0) as f64 / max_tok).sqrt();
                    let col = [0x244746, 0x32736c, 0x469c90, ACCENT]
                        [(ratio * 3.0).round().min(3.0) as usize];
                    samples.push(crate::charts::morph::MorphSample::new(
                        fx, fy, 1.6, col, 0.9, i as u32,
                    ));
                }
            }
            self.usage.skyline.morph.seed_outgoing(samples);
        }
        self.usage.location.activity_3d = to_3d;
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
                .tooltip(tip(title.clone()))
                .bg(rgb(BG))
                .border_color(rgb(BG))
                .hover(|s| s.bg(rgb(HOVER)))
                .rounded(px(4.))
                .h(px(27.))
                .gap(px(8.))
                .px(px(3.))
                .child(super::table::icon(&item.key))
                .child(txt(title, 12., TEXT).flex_1().min_w_0().truncate())
                .child(
                    div().w(relative(0.14)).h(px(4.)).bg(rgb(RAISED)).child(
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
        // Two bands keep the calendar readable in a half-width plot. Keep
        // buckets in chronological order so left/right still move by a week.
        let mut calendar = col().flex_1().min_h(px(246.)).gap(px(8.));
        let mut grid = row().gap(px(2.)).items_stretch().flex_1().min_h_0();
        let mut band_start = start;
        let mut weeks = 0;
        while date <= end {
            let mut week = col().flex_1().gap(px(2.));
            for _ in 0..7 {
                let d = date;
                date = date.succ_opt().unwrap();
                if d < start || d > end {
                    week = week.child(div().flex_1());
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
                    .flex_1()
                    .w_full()
                    .rounded(px(2.))
                    .bg(rgb(color))
                    .border_color(rgb(BORDER_SUBTLE))
                    .track_focus(&self.usage_bucket_focus(c))
                    .tooltip(tip(hint)),
                );
            }
            grid = grid.child(week);
            weeks += 1;
            if weeks == WEEKS_PER_BAND || date > end {
                let last = end.min(date.pred_opt().unwrap());
                calendar = calendar
                    .child(
                        row()
                            .justify_between()
                            .child(mono(band_start.to_string(), 11., SUB))
                            .child(mono(last.to_string(), 11., SUB)),
                    )
                    .child(grid);
                grid = row().gap(px(2.)).items_stretch().flex_1().min_h_0();
                band_start = date;
            }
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
            .flex_1()
            .min_h(px(328.))
            .p(px(14.))
            .gap(px(8.))
            .child(stats)
            .child(calendar)
            .child(txt(tr(Msg::UsageChartsEmptyCell), 11., SUB))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn desktop_costs_show_cents_without_changing_the_metrics() {
        use crate::charts::{
            heatmap::HeatmapMetric, session_scatter3d::format_axis_val, skyline3d::SkylineMetric,
        };
        use aitm::session_clusters::ClusterAxis;
        assert_eq!(cost(&Metrics::default()), "—");
        for (value, expected) in [
            (0., "$0.00"),
            (0.000002, "$0.00"),
            (0.0049, "$0.00"),
            (0.005, "$0.01"),
            (9., "$9.00"),
            (535.024872299998, "$535.02"),
            (123_456_789.999, "$123456790.00"),
            (-0., "$0.00"),
            (-0.004, "$0.00"),
            (-12.346, "$-12.35"),
        ] {
            let metrics = Metrics {
                cost_usd: Some(value),
                ..Metrics::default()
            };
            assert_eq!(cost(&metrics), expected);
            assert_eq!(HeatmapMetric::Cost.format_compact(value), expected);
            assert_eq!(SkylineMetric::Cost.format_value(value), expected);
            assert_eq!(
                format_axis_val(ClusterAxis::EstimatedCostUsd, value),
                expected
            );
            assert_eq!(metrics.cost_usd, Some(value));
        }
        assert_eq!(usd(f64::NAN), "—");
        assert_eq!(usd(f64::INFINITY), "—");
        for (partial, stale, suffix) in [
            (1, 0, Msg::UsageChartsPartial),
            (0, 1, Msg::UsageChartsCached),
        ] {
            let metrics = Metrics {
                cost_usd: Some(9.),
                partial,
                stale,
                ..Metrics::default()
            };
            assert_eq!(cost(&metrics), format!("$9.00 · {}", tr(suffix)));
        }
    }

    #[cfg(debug_assertions)]
    fn draw_virtual(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|w, c| w.draw(c).clear(c));
    }

    #[cfg(debug_assertions)]
    fn sample_events(first: NaiveDate) -> Vec<events::Record> {
        let mut out = Vec::new();
        for d in 0..7u64 {
            for (h, client, provider, input, cost) in [
                (9u32, "codex", "openai", 42_000i64, Some(0.18)),
                (14u32, "claude-code", "anthropic", 65_000i64, Some(0.42)),
                (21u32, "antigravity-cli", "google", 18_000i64, None),
            ] {
                let dt = (first + Days::new(d))
                    .and_hms_opt(h, 15, 0)
                    .unwrap()
                    .and_utc();
                out.push(events::Record {
                    at: Some(dt.timestamp_millis()),
                    client: client.into(),
                    provider: provider.into(),
                    model: format!("{provider}-model"),
                    session: Some(format!("sess-{client}-{d}")),
                    input,
                    output: input / 4,
                    messages: 2,
                    cost,
                    price: if cost.is_some() {
                        "estimated".into()
                    } else {
                        "unpriced".into()
                    },
                    ..Default::default()
                });
            }
        }
        out
    }

    #[cfg(debug_assertions)]
    #[core::prelude::v1::test]
    fn particle_morph_idle_zero_frames_and_reduced_motion_in_virtual_window() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let first = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let last = first + Days::new(6);
        let window = app.open_window(size(px(1200.), px(780.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.reduced = false;
            b.page = Page::Usage;
            b.usage.location.screen = Screen::Time;
            b.usage.location.time_view = TimeView::Heatmap;
            b.usage.location.query.period = Period::Custom(first, last);
            b.usage.polled = Some(Instant::now());
            b.usage.status = Some(Status::Ready);
            b.usage.heatmap.morph.set_fast_durations_for_test();
            b.usage.index = Some((
                1,
                Arc::new(Index::new(sample_events(first), chrono_tz::Asia::Seoul)),
            ));
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);

        // Initial render settles at rest with 0 animation frames scheduled.
        draw_virtual(&mut cx);
        draw_virtual(&mut cx);
        let idle_before = cx.update(|w, c| w.simulate_next_frame(c));
        assert_eq!(idle_before, 0, "expected 0 idle frames at initial rest");

        // Switch metric -> live Particle-Morph activates and schedules frames.
        cx.update(|_, c| {
            board.update(c, |b, c| {
                b.usage.heatmap.metric = crate::charts::heatmap::HeatmapMetric::Cost;
                c.notify();
            });
        });
        draw_virtual(&mut cx);
        assert!(app.read(|c| board.read(c).usage.heatmap.morph.is_active()));
        let active_frames = cx.update(|w, c| w.simulate_next_frame(c));
        assert!(
            active_frames > 0,
            "expected active morph to schedule at least one animation frame"
        );

        // Wait past fast morph (25ms + 15ms ripple) and KPI tween (480ms).
        // Deliver any frame queued during the active phase, render the settled state,
        // and verify ZERO further animation frames are scheduled (0% idle CPU).
        std::thread::sleep(Duration::from_millis(560));
        let _ = cx.update(|w, c| w.simulate_next_frame(c));
        draw_virtual(&mut cx);
        assert!(
            !app.read(|c| board.read(c).usage.heatmap.morph.is_active()),
            "morph should be settled after fast duration"
        );
        let idle_after = cx.update(|w, c| w.simulate_next_frame(c));
        assert_eq!(
            idle_after, 0,
            "expected 0 idle frames after morph & settle ripple finish (0% idle CPU)"
        );

        // Reduced motion snaps immediately with 0 animation frames scheduled.
        cx.update(|_, c| {
            board.update(c, |b, c| {
                b.reduced = true;
                b.usage.heatmap.metric = crate::charts::heatmap::HeatmapMetric::Messages;
                c.notify();
            });
        });
        draw_virtual(&mut cx);
        assert!(!app.read(|c| board.read(c).usage.heatmap.morph.is_active()));
        assert_eq!(
            cx.update(|w, c| w.simulate_next_frame(c)),
            0,
            "reduced motion must schedule 0 frames"
        );
    }

    #[cfg(debug_assertions)]
    #[core::prelude::v1::test]
    fn heatmap_skyline_2d_3d_morph_and_weekday_hour_drilldown_in_virtual_window() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let first = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let last = first + Days::new(6);
        let window = app.open_window(size(px(1200.), px(780.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.reduced = false;
            b.page = Page::Usage;
            b.usage.location.screen = Screen::Time;
            b.usage.location.time_view = TimeView::Heatmap;
            b.usage.location.query.period = Period::Custom(first, last);
            b.usage.polled = Some(Instant::now());
            b.usage.status = Some(Status::Ready);
            b.usage.index = Some((
                1,
                Arc::new(Index::new(sample_events(first), chrono_tz::Asia::Seoul)),
            ));
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        draw_virtual(&mut cx);
        draw_virtual(&mut cx);

        // Switch 2D Heatmap -> 3D Skyline: seeds Skyline morph from outgoing 2D heatmap cloud.
        cx.update(|_, c| {
            board.update(c, |b, c| {
                b.switch_time_view(TimeView::Skyline);
                c.notify();
            });
        });
        draw_virtual(&mut cx);
        draw_virtual(&mut cx);
        assert_eq!(
            app.read(|c| board.read(c).usage.location.time_view),
            TimeView::Skyline
        );
        assert!(
            app.read(|c| board.read(c).usage.skyline.morph.is_active()),
            "switching 2D Heatmap -> 3D Skyline should trigger seeded Particle-Morph"
        );

        // Drill into a WeekdayHour bucket and verify scope drill-down + Esc returns cleanly.
        cx.update(|w, c| {
            board.update(c, |b, c| {
                b.open_usage_bucket(Bucket::WeekdayHour(2, 18), w, c);
            });
        });
        draw_virtual(&mut cx);
        app.read(|c| {
            let loc = &board.read(c).usage.location;
            assert_eq!(loc.screen, Screen::Models);
            assert!(loc.query.scope.contains(&Bucket::WeekdayHour(2, 18)));
        });
        cx.simulate_keystrokes("escape");
        draw_virtual(&mut cx);
        app.read(|c| {
            let loc = &board.read(c).usage.location;
            assert_eq!(loc.screen, Screen::Time);
            assert_eq!(loc.time_view, TimeView::Skyline);
            assert!(loc.query.scope.is_empty());
        });
    }

    #[cfg(debug_assertions)]
    fn cluster_board(w: &mut Window, c: &mut Context<Board>) -> Board {
        let first = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let last = first + Days::new(6);
        let feed = c.new(|_| Feed::new());
        let updater = c.new(|_| update::Updater::new());
        let mut b = Board::new(w, c, &feed, &updater);
        b.reduced = true;
        b.page = Page::Usage;
        b.usage.location.screen = Screen::Projects;
        b.usage.location.projects_3d = true;
        b.usage.location.query.period = Period::Custom(first, last);
        b.usage.polled = Some(Instant::now());
        b.usage.status = Some(Status::Ready);
        b.usage.index = Some((
            1,
            Arc::new(Index::new(sample_events(first), chrono_tz::Asia::Seoul)),
        ));
        let s = aitm::Session {
            source: "Codex".into(),
            id: "sess-codex-0".into(),
            local: Some(aitm::telemetry::LocalDetails {
                total: Some(52_500),
                context: Some(48_000),
                limit: Some(128_000),
                turns: Some(11),
                model: Some("openai-model".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut snap = (*b.data).clone();
        let mut idx_map = std::collections::HashMap::new();
        let mut by_id = std::collections::HashMap::new();
        by_id.insert(s.id.clone(), 0usize);
        idx_map.insert(s.source.clone(), by_id);
        snap.sessions = Rc::new(vec![Rc::new(s)]);
        snap.session_index = Rc::new(idx_map);
        snap.sessions_rev = 1;
        b.data = Rc::new(snap);
        b.usage.tool_rollups = Some(Arc::new(aitm::session_clusters::SessionToolRollupsReply {
            rollups: vec![aitm::session_clusters::SessionToolRollup {
                source: "Codex".into(),
                session_id: "sess-codex-0".into(),
                call_count: 14,
                failed_count: 1,
            }],
            aliases: Vec::new(),
            revision: 1,
        }));
        b.usage.tool_rollups_rev = Some(1);
        b
    }

    #[cfg(debug_assertions)]
    #[core::prelude::v1::test]
    fn same_chart_live_scatter_and_loading_keep_the_camera_and_hits() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(1280.), px(900.)), cluster_board);
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        draw_virtual(&mut cx);
        draw_virtual(&mut cx);
        let saved = app.read(|c| board.read(c).usage.index.clone());
        let stage = cx.debug_bounds("usage-scatter-3d").unwrap().center();
        cx.simulate_event(ScrollEvent {
            position: stage,
            delta: ScrollDelta::Lines(point(0., 1.)),
            ..Default::default()
        });
        draw_virtual(&mut cx);
        for step in 0..4 {
            cx.update(|_, c| {
                board.update(c, |b, c| {
                    b.reduced = false;
                    match step {
                        0 => Rc::make_mut(&mut b.data).sessions_rev += 1,
                        1 => b.usage.tool_rollups_rev = Some(2),
                        2 => {
                            b.usage.index = None;
                            b.usage.results = None;
                        }
                        _ => b.usage.index = saved.clone(),
                    }
                    c.notify();
                })
            });
            draw_virtual(&mut cx);
            draw_virtual(&mut cx);
            app.read(|c| {
                let scatter = &board.read(c).usage.scatter;
                assert!(!scatter.morph.is_active(), "step {step}");
                assert_eq!(scatter.camera.zoom, 1.08);
                assert_eq!(scatter.hits.borrow().len(), 1);
            });
        }
    }

    #[cfg(debug_assertions)]
    #[core::prelude::v1::test]
    fn drag_moves_front_marks_with_pointer_in_both_3d_charts() {
        for (screen, stage) in [
            (Screen::Activity, "usage-skyline-3d"),
            (Screen::Projects, "usage-scatter-3d"),
        ] {
            let mut app = TestAppContext::single();
            app.update(gpui::init);
            let window = app.open_window(size(px(1280.), px(900.)), |w, c| {
                let mut b = cluster_board(w, c);
                b.usage.location.screen = screen;
                b.usage.location.activity_3d = true;
                b
            });
            let board = window.root(&mut app).unwrap();
            let mut cx = VisualTestContext::from_window(window.into(), &app);
            draw_virtual(&mut cx);
            draw_virtual(&mut cx);
            // The first day at 18:00 Seoul and the high-token session are both
            // on the near side in the initial view. Follow the same painted mark.
            let mark = |c: &App| {
                let usage = &board.read(c).usage;
                if screen == Screen::Activity {
                    let hits = usage.skyline.hits.borrow();
                    let bar = hits.iter().find(|h| h.cell_index == 0).unwrap();
                    bar.faces[2][0]
                } else {
                    let dot = usage.scatter.hits.borrow()[0];
                    (dot.sx, dot.sy)
                }
            };
            let start = cx.debug_bounds(stage).unwrap().center();
            for (dx, dy) in [
                (16., 0.),
                (-16., 0.),
                (0., 12.),
                (0., -12.),
                (16., 12.),
                (-16., -12.),
            ] {
                let before = app.read(mark);
                let end = start + point(px(dx), px(dy));
                cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
                cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
                cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
                draw_virtual(&mut cx);
                let after = app.read(mark);
                let movement = (after.0 - before.0, after.1 - before.1);
                eprintln!("{stage} drag ({dx}, {dy}) px -> projected motion {movement:?} px");
                assert!(
                    dx == 0. || dx * movement.0 > 0.,
                    "{stage} x motion: {movement:?}"
                );
                assert!(
                    dy == 0. || dy * movement.1 > 0.,
                    "{stage} y motion: {movement:?}"
                );
            }
            cx.simulate_event(ScrollEvent {
                position: start,
                delta: ScrollDelta::Lines(point(0., 1.)),
                ..Default::default()
            });
            draw_virtual(&mut cx);
            let target = app.read(|c| {
                let b = board.read(c);
                assert_eq!(b.usage.location.screen, screen);
                assert!(!b.detail);
                let (camera, bounds, pos) = if screen == Screen::Activity {
                    let sky = &b.usage.skyline;
                    let top = sky.hits.borrow().last().unwrap().faces[2];
                    let pos = ((top[0].0 + top[2].0) / 2., (top[0].1 + top[2].1) / 2.);
                    (&sky.camera, sky.canvas_bounds.get(), pos)
                } else {
                    let scatter = &b.usage.scatter;
                    (&scatter.camera, scatter.canvas_bounds.get(), mark(c))
                };
                assert_eq!(camera.zoom, 1.08);
                bounds.origin + point(px(pos.0), px(pos.1))
            });
            cx.simulate_mouse_move(target, None, Modifiers::default());
            draw_virtual(&mut cx);
            assert!(app.read(|c| {
                let usage = &board.read(c).usage;
                usage.skyline.hovered.is_some() || usage.scatter.hovered.is_some()
            }));
            cx.simulate_click(target, Modifiers::default());
            draw_virtual(&mut cx);
            app.read(|c| {
                let b = board.read(c);
                if screen == Screen::Activity {
                    assert!(matches!(
                        b.usage.location.query.scope.last(),
                        Some(Bucket::Hour(..))
                    ));
                } else {
                    assert!(b.detail);
                    assert_eq!(b.selected.as_ref().unwrap().1, "sess-codex-0");
                }
            });
        }
    }

    #[cfg(debug_assertions)]
    #[core::prelude::v1::test]
    fn dual_sidebar_mutual_exclusion_and_scatter_cluster_in_virtual_window() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(1280.), px(800.)), cluster_board);
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        draw_virtual(&mut cx);
        draw_virtual(&mut cx);

        // 1. Open Usage session detail sidebar first.
        cx.update(|w, c| {
            board.update(c, |b, c| {
                b.open_usage_bucket(
                    Bucket::Session("codex".into(), Some("sess-codex-0".into())),
                    w,
                    c,
                );
            });
        });
        draw_virtual(&mut cx);
        app.read(|c| {
            let b = board.read(c);
            assert!(b.usage.detail.is_some());
            assert!(!b.detail);
        });

        // 2. Click a 3D scatter point -> opens native Session Detail AND closes Usage detail.
        cx.update(|_, c| {
            board.update(c, |b, c| {
                b.open_session_detail_from_usage(("Codex".into(), "sess-codex-0".into()));
                c.notify();
            });
        });
        draw_virtual(&mut cx);
        app.read(|c| {
            let b = board.read(c);
            assert!(b.detail, "native Session Detail sidebar must be open");
            assert!(
                b.usage.detail.is_none(),
                "usage detail sidebar must close to prevent dual right sidebars"
            );
            assert_eq!(
                b.selected.as_ref().map(|k| (k.0.as_str(), k.1.as_str())),
                Some(("Codex", "sess-codex-0"))
            );
        });

        // 3. Re-opening Usage session detail closes native Session Detail (reverse mutual exclusion).
        cx.update(|w, c| {
            board.update(c, |b, c| {
                b.open_usage_bucket(
                    Bucket::Session("codex".into(), Some("sess-codex-0".into())),
                    w,
                    c,
                );
            });
        });
        draw_virtual(&mut cx);
        app.read(|c| {
            let b = board.read(c);
            assert!(b.usage.detail.is_some());
            assert!(
                !b.detail,
                "native Session Detail must close when usage detail opens"
            );
        });

        // 4. Opening the session in Monitor ("Open in Session Explorer") must show
        // Session Detail on Monitor while preserving `usage.detail` when returning to Usage.
        cx.update(|_, c| {
            board.update(c, |b, c| {
                b.go(Page::Monitor);
                b.select(("Codex".into(), "sess-codex-0".into()));
                c.notify();
            });
        });
        draw_virtual(&mut cx);
        app.read(|c| {
            let b = board.read(c);
            assert!(b.page == Page::Monitor);
            assert!(b.detail, "Session Detail must open on Monitor");
            assert!(
                b.usage.detail.is_some(),
                "Usage detail state must be preserved while visiting Monitor"
            );
        });
        cx.update(|_, c| {
            board.update(c, |b, c| {
                b.go(Page::Usage);
                c.notify();
            });
        });
        draw_virtual(&mut cx);
        app.read(|c| {
            let b = board.read(c);
            assert!(b.page == Page::Usage);
            assert!(!b.detail);
            assert!(
                b.usage.detail.is_some(),
                "Returning to Usage must restore preserved usage detail"
            );
        });
    }

    #[cfg(debug_assertions)]
    #[core::prelude::v1::test]
    fn charts_2d_3d_fit_without_clipping_or_overlap_across_all_eight_locales() {
        let overlaps_2d = |a: Bounds<Pixels>, b: Bounds<Pixels>| {
            a.left() + px(0.5) < b.right()
                && b.left() + px(0.5) < a.right()
                && a.top() + px(0.5) < b.bottom()
                && b.top() + px(0.5) < a.bottom()
        };

        let check_controls = |cx: &mut VisualTestContext,
                              ids: &[&'static str],
                              vw: f32,
                              loc: aitm::locale::Locale,
                              ctx: &str| {
            let mut boxes = Vec::with_capacity(ids.len());
            for &id in ids {
                let b = cx.debug_bounds(id).unwrap_or_else(|| {
                    panic!("missing control {id:?} in {ctx} for {loc:?} at width {vw}")
                });
                assert!(
                    b.size.width > px(0.) && b.size.height > px(0.),
                    "collapsed control {id:?} in {ctx} for {loc:?} at width {vw}: {b:?}"
                );
                assert!(
                    b.left() >= px(0.) && b.right() <= px(vw + 0.5),
                    "control {id:?} overflowed {vw}px in {ctx} for {loc:?}: {b:?}"
                );
                boxes.push((id, b));
            }
            for i in 0..boxes.len() {
                for j in (i + 1)..boxes.len() {
                    assert!(
                        !overlaps_2d(boxes[i].1, boxes[j].1),
                        "controls {:?} and {:?} overlapped in {ctx} for {loc:?} at width {vw}: {:?} vs {:?}",
                        boxes[i].0,
                        boxes[j].0,
                        boxes[i].1,
                        boxes[j].1
                    );
                }
            }
        };

        let first = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let last = first + Days::new(6);
        let now_sec = chrono::Utc::now().timestamp();

        for loc in aitm::locale::Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                for (vw, vh) in [(1440., 900.), (820., 540.)] {
                    let mut app = TestAppContext::single();
                    app.update(gpui::init);
                    let window = app.open_window(size(px(vw), px(vh)), |w, c| {
                        let feed = c.new(|_| Feed::new());
                        let updater = c.new(|_| update::Updater::new());
                        let mut b = Board::new(w, c, &feed, &updater);
                        b.reduced = true;
                        b.page = Page::Usage;
                        b.usage.location.screen = Screen::Time;
                        b.usage.location.time_view = TimeView::Heatmap;
                        b.usage.location.query.period = Period::Custom(first, last);
                        b.usage.polled = Some(Instant::now());
                        b.usage.status = Some(Status::Ready);
                        b.usage.index = Some((
                            1,
                            Arc::new(Index::new(sample_events(first), chrono_tz::Asia::Seoul)),
                        ));
                        b.usage.quota.seed_codex_for_test(now_sec);
                        let s = aitm::Session {
                            source: "Codex".into(),
                            id: "sess-codex-0".into(),
                            local: Some(aitm::telemetry::LocalDetails {
                                total: Some(52_500),
                                context: Some(48_000),
                                limit: Some(128_000),
                                turns: Some(11),
                                model: Some("openai-model".into()),
                                ..Default::default()
                            }),
                            ..Default::default()
                        };
                        let mut snap = (*b.data).clone();
                        let mut idx_map = std::collections::HashMap::new();
                        let mut by_id = std::collections::HashMap::new();
                        by_id.insert(s.id.clone(), 0usize);
                        idx_map.insert(s.source.clone(), by_id);
                        snap.sessions = Rc::new(vec![Rc::new(s)]);
                        snap.session_index = Rc::new(idx_map);
                        snap.sessions_rev = 1;
                        b.data = Rc::new(snap);
                        b.usage.tool_rollups =
                            Some(Arc::new(aitm::session_clusters::SessionToolRollupsReply {
                                rollups: vec![aitm::session_clusters::SessionToolRollup {
                                    source: "Codex".into(),
                                    session_id: "sess-codex-0".into(),
                                    call_count: 14,
                                    failed_count: 1,
                                }],
                                aliases: Vec::new(),
                                revision: 1,
                            }));
                        b.usage.tool_rollups_rev = Some(1);
                        b
                    });
                    let board = window.root(&mut app).unwrap();
                    let mut cx = VisualTestContext::from_window(window.into(), &app);

                    // 1. Chart 1-2: 7x24 Heatmap
                    draw_virtual(&mut cx);
                    draw_virtual(&mut cx);
                    check_controls(
                        &mut cx,
                        &[
                            "heatmap-metric-Tokens",
                            "heatmap-metric-Cost",
                            "heatmap-metric-Messages",
                            "heatmap-metric-Sessions",
                            "usage-time-view-Skyline",
                        ],
                        vw,
                        loc,
                        "heatmap",
                    );
                    let hm_grid = cx.debug_bounds("usage-heatmap-grid").unwrap();
                    assert!(
                        hm_grid.size.height >= px(120.) && hm_grid.right() <= px(vw + 0.5),
                        "heatmap grid crushed or overflowed for {loc:?} at {vw}x{vh}: {hm_grid:?}"
                    );

                    // 2. Chart 2-1: 3D Usage Skyline
                    cx.update(|_, c| {
                        board.update(c, |b, c| {
                            b.usage.location.time_view = TimeView::Skyline;
                            c.notify();
                        });
                    });
                    draw_virtual(&mut cx);
                    draw_virtual(&mut cx);
                    let options = cx.debug_bounds("skyline-camera-options").unwrap();
                    assert!(cx.debug_bounds("skyline-cam-Front").is_none());
                    assert!(cx.debug_bounds("skyline-cam-reset").is_some());
                    cx.simulate_click(options.center(), Modifiers::default());
                    draw_virtual(&mut cx);
                    check_controls(
                        &mut cx,
                        &[
                            "skyline-horizon-14d",
                            "skyline-horizon-30d",
                            "skyline-horizon-60d",
                            "skyline-horizon-90d",
                            "skyline-metric-Tokens",
                            "skyline-metric-Cost",
                            "skyline-metric-Messages",
                            "usage-time-view-Heatmap",
                            "skyline-proj-Isometric",
                            "skyline-proj-Perspective",
                            "skyline-cam-Iso",
                            "skyline-cam-Top",
                            "skyline-cam-Front",
                            "skyline-cam-Side",
                            "skyline-cam-reset",
                        ],
                        vw,
                        loc,
                        "skyline3d",
                    );
                    let sky_stage = cx.debug_bounds("usage-skyline-3d").unwrap();
                    assert!(
                        sky_stage.size.height >= px(200.) && sky_stage.right() <= px(vw + 0.5),
                        "skyline stage crushed or overflowed for {loc:?} at {vw}x{vh}: {sky_stage:?}"
                    );

                    // 3. Chart 1-3: Subscription Quota 2D Trajectory
                    cx.update(|_, c| {
                        board.update(c, |b, c| {
                            b.usage.location.screen = Screen::Subscriptions;
                            c.notify();
                        });
                    });
                    draw_virtual(&mut cx);
                    draw_virtual(&mut cx);
                    assert!(cx.debug_bounds("quota-bg-track-Codex").is_none());
                    let options = cx.debug_bounds("quota-options-Codex").unwrap();
                    cx.simulate_click(options.center(), Modifiers::default());
                    draw_virtual(&mut cx);
                    check_controls(
                        &mut cx,
                        &[
                            "quota-win-Codex-0",
                            "quota-win-Codex-1",
                            "quota-local-overlay-Codex",
                            "quota-bg-track-Codex",
                        ],
                        vw,
                        loc,
                        "quota_trajectory",
                    );
                    let traj_plot = cx.debug_bounds("quota-traj-plot-Codex").unwrap();
                    assert!(
                        traj_plot.size.height >= px(110.) && traj_plot.right() <= px(vw + 0.5),
                        "quota trajectory crushed or overflowed for {loc:?} at {vw}x{vh}: {traj_plot:?}"
                    );
                    // Allow 8 pt above and 6 pt below, then center on the 1 pt gridline.
                    let span = f32::from(traj_plot.size.height) - 14.;
                    let grid_y =
                        |pct: u8| traj_plot.top() + px(8.5 + span * f32::from(100 - pct) / 100.);
                    for (pct, id) in [
                        (100, "quota-traj-tick-Codex-100"),
                        (80, "quota-traj-tick-Codex-80"),
                        (50, "quota-traj-tick-Codex-50"),
                        (0, "quota-traj-tick-Codex-0"),
                    ] {
                        let tick = cx.debug_bounds(id).unwrap();
                        assert!(
                            tick.top() >= traj_plot.top() && tick.bottom() <= traj_plot.bottom(),
                            "{pct}% label outside plot for {loc:?} at {vw}x{vh}: {tick:?}"
                        );
                        assert!(
                            (tick.center().y - grid_y(pct)).abs() <= px(0.5),
                            "{pct}% label misaligned for {loc:?} at {vw}x{vh}: {tick:?} vs {traj_plot:?}"
                        );
                        if pct == 50 {
                            assert!(
                                grid_y(40) > tick.bottom(),
                                "40% must be below the 50% label"
                            );
                        }
                    }

                    // 4. Chart 2-2: Session 3D Cluster Scatter
                    cx.update(|_, c| {
                        board.update(c, |b, c| {
                            b.usage.location.screen = Screen::Projects;
                            b.usage.location.projects_3d = true;
                            c.notify();
                        });
                    });
                    draw_virtual(&mut cx);
                    draw_virtual(&mut cx);
                    check_controls(
                        &mut cx,
                        &[
                            "usage-projects-table",
                            "usage-projects-3d",
                            "usage-group-Repo",
                            "usage-group-Folder",
                            "usage-group-Session",
                        ],
                        vw,
                        loc,
                        "projects_header",
                    );
                    let options = cx.debug_bounds("scatter-camera-options").unwrap();
                    assert!(cx.debug_bounds("scatter-cam-Front").is_none());
                    assert!(cx.debug_bounds("scatter-cam-reset").is_some());
                    cx.simulate_click(options.center(), Modifiers::default());
                    draw_virtual(&mut cx);
                    check_controls(
                        &mut cx,
                        &[
                            "scatter-preset-ContextToolsTokens",
                            "scatter-preset-ContextToolsCost",
                            "scatter-preset-TokensToolsCost",
                            "scatter-preset-ContextToolsFailures",
                            "scatter-axis-0",
                            "scatter-axis-1",
                            "scatter-axis-2",
                            "scatter-scale-log",
                            "scatter-scale-linear",
                            "scatter-color-mode",
                            "scatter-proj-Isometric",
                            "scatter-proj-Perspective",
                            "scatter-cam-Iso",
                            "scatter-cam-Top",
                            "scatter-cam-Front",
                            "scatter-cam-Side",
                            "scatter-cam-reset",
                        ],
                        vw,
                        loc,
                        "session_scatter3d",
                    );
                    let sc_stage = cx.debug_bounds("usage-scatter-3d").unwrap();
                    assert!(
                        sc_stage.size.height >= px(220.) && sc_stage.right() <= px(vw + 0.5),
                        "scatter stage crushed or overflowed for {loc:?} at {vw}x{vh}: {sc_stage:?}"
                    );
                }
            });
        }
    }
}
