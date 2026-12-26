use super::{
    charts::{cost, exact_amount, sessions},
    timeline::{Metric, Point as Sample, Scale, Timeline},
    toolbar::compact_button,
    *,
};
use std::ops::Range;

const AXIS_WIDTH: f32 = 70.;
const MARKER_GUTTER: f32 = 9.;

fn reading(chart: &Timeline, sample: &Sample) -> String {
    let date = chart.point_label(sample);
    let Some(v) = sample.metrics() else {
        return format!("{date} · {}", tr(Msg::UsageTrendNoRecords));
    };
    let unavailable = tr(Msg::UsageTrendUnavailable);
    let costs = v.cost_usd.map_or_else(|| unavailable.into(), |_| cost(v));
    let tokens = v
        .tokens
        .map_or_else(|| unavailable.into(), |n| exact_amount(Some(n)));
    format!(
        "{date} · {} {tokens} · {} {costs} · {} {}",
        tr(Msg::UsageTableTokens),
        tr(Msg::CommonCostUsd),
        tr(Msg::CommonSessions),
        sessions(v),
    )
}

fn value_label(sample: &Sample, metric: Metric) -> String {
    let Some(values) = sample.metrics() else {
        return "—".into();
    };
    match metric {
        Metric::Tokens => values
            .tokens
            .map_or_else(|| "?".into(), |n| exact_amount(Some(n))),
        Metric::Cost => values.cost_usd.map_or_else(|| "?".into(), usd),
    }
}

fn navigation(
    id: &'static str,
    name: &'static str,
    segment: Option<usize>,
    c: &Context<Board>,
) -> Control {
    if let Some(segment) = segment {
        return compact_button(id, name, false, c, move |b, _, _| {
            b.usage.location.chart_zoom = Some(segment);
        });
    }
    row()
        .id(id)
        .accessibility_id(id)
        .role(Role::Button)
        .aria_label(name)
        .a11y_synthetic_children(|builder| builder.parent_node().set_disabled())
        .h(px(24.))
        .px(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .text_size(px(11.5))
        .text_color(rgb(MUTED))
        .child(name)
}

#[derive(Clone, Copy)]
enum Mark {
    NoRecords,
    Unavailable,
    Zero,
    Value(f32),
}

impl Mark {
    fn new(sample: &Sample, metric: Metric, scale: &Scale) -> Self {
        let Some(values) = sample.metrics() else {
            return Self::NoRecords;
        };
        match metric.value(values) {
            None => Self::Unavailable,
            Some(0.) => Self::Zero,
            Some(n) => Self::Value(scale.ratio(n)),
        }
    }
}

#[derive(Clone, Copy)]
struct Position {
    x: f32,
    mark: Mark,
}

fn rect(origin: Point<Pixels>, x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
    Bounds::new(origin + point(px(x), px(y)), size(px(width), px(height)))
}

#[cfg(all(test, debug_assertions))]
thread_local! {
    pub(super) static PAINTED_BARS: std::cell::RefCell<Vec<Bounds<Pixels>>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

fn paint_mark(
    w: &mut Window,
    origin: Point<Pixels>,
    x: f32,
    base: f32,
    bar: f32,
    mark: Mark,
    color: u32,
) {
    let marker = bar.clamp(2., 6.);

    match mark {
        Mark::NoRecords => {
            w.paint_quad(fill(
                rect(origin, x - marker / 2., base + 4., marker, 1.),
                rgb(MUTED),
            ));
        }
        Mark::Unavailable => {
            let mut path = PathBuilder::stroke(px(1.));
            let r = marker / 2.;
            path.move_to(origin + point(px(x - r), px(base + 2.)));
            path.line_to(origin + point(px(x + r), px(base + 2. + marker)));
            path.move_to(origin + point(px(x + r), px(base + 2.)));
            path.line_to(origin + point(px(x - r), px(base + 2. + marker)));
            if let Ok(path) = path.build() {
                w.paint_path(path, rgb(SUB));
            }
        }
        Mark::Zero => {
            w.paint_quad(quad(
                rect(origin, x - marker / 2., base - marker / 2., marker, marker),
                px(marker / 2.),
                rgb(SURFACE),
                px(1.),
                rgb(color),
                BorderStyle::default(),
            ));
        }
        Mark::Value(ratio) => {
            let h = ratio * base;
            if h > 0. {
                let bounds = rect(origin, x - bar / 2., base - h, bar, h);
                w.paint_quad(fill(bounds, rgb(color)));
                #[cfg(all(test, debug_assertions))]
                PAINTED_BARS.with_borrow_mut(|bars| bars.push(bounds));
            }
            if h < 1. {
                // The separate marker stays below zero. The bar above zero
                // keeps its proportional height, even at subpixel values.
                let mut path = PathBuilder::fill();
                path.move_to(origin + point(px(x), px(base + 2.)));
                path.line_to(origin + point(px(x + marker / 2.), px(base + 7.)));
                path.line_to(origin + point(px(x - marker / 2.), px(base + 7.)));
                path.close();
                if let Ok(path) = path.build() {
                    w.paint_path(path, rgb(color));
                }
            }
        }
    }
}

fn tick_label(value: f64, metric: Metric) -> String {
    match metric {
        Metric::Tokens if value >= 1_000. => tokens(value as u64),
        Metric::Tokens => exact_tokens(value as u64),
        Metric::Cost => usd(value),
    }
}

fn axis_label(text: String, x: f32, width: f32, top: f32, offset: f32, color: u32) -> Div {
    // Anchor short labels to their tick and avoid clipping them at either edge.
    let (left, right) = timeline::label_span(&text, x, width);
    mono(text, 10.5, color)
        .absolute()
        .left(relative(left / width))
        .top(relative(top))
        .mt(px(offset))
        .w(px(right - left))
        .text_center()
        .truncate()
}

fn bar_width(unit: f32, budget: usize, width: f32, compressed: bool) -> f32 {
    let spacing = if compressed {
        (width / budget as f32).min(5.)
    } else {
        width * unit
    };
    (spacing * 0.64).clamp(1.25, 48.)
}

impl Board {
    pub(super) fn usage_chart(
        &mut self,
        chart: &Timeline,
        screen: Screen,
        width: f32,
        w: &Window,
        c: &Context<Self>,
    ) -> Div {
        let metric = if self.usage.location.cost_chart {
            Metric::Cost
        } else {
            Metric::Tokens
        };
        let color = if metric == Metric::Cost {
            VIOLET
        } else {
            ACCENT
        };
        let unit_name = if metric == Metric::Cost {
            "USD"
        } else {
            tr(Msg::UsageTableTokens)
        };
        let name = if screen == Screen::Models {
            tr(Msg::UsageTrendModelTrend)
        } else if chart.group == Group::Week {
            tr(Msg::UsageTrendWeeklyTrend)
        } else {
            tr(Msg::UsageTableTrend)
        };
        let peak = chart.peak(metric);
        let max = peak
            .and_then(Sample::metrics)
            .and_then(|v| metric.value(v))
            .unwrap_or_default();
        let scale = Scale::new(max, metric);
        let segments = chart.segments();
        let zoom = self
            .usage
            .location
            .chart_zoom
            .filter(|_| segments > 1)
            .map(|idx| idx.min(segments - 1));
        let shown = zoom.map_or_else(|| chart.range.clone(), |n| chart.segment(n));
        let axis_width = if metric == Metric::Cost {
            AXIS_WIDTH
        } else {
            58.
        };
        // Outer margins, chart padding and border are outside the plotting area.
        let plot_width = (width - 52. - axis_width).max(180.);
        let budget = ((plot_width / 8.).floor() as usize).max(72);
        let compressed = chart.compressed(&shown, budget);
        let samples = chart.marks(&shown, budget, metric);
        let positions: Vec<_> = samples
            .iter()
            .map(|sample| Position {
                x: chart.center(&shown, sample.at),
                mark: Mark::new(sample, metric, &scale),
            })
            .collect();
        let has_unavailable = positions
            .iter()
            .any(|p| matches!(p.mark, Mark::Unavailable));
        let ticks = chart.ticks(&shown, plot_width);
        let midnight: Vec<_> = ticks
            .iter()
            .filter(|tick| tick.midnight)
            .map(|tick| tick.x)
            .collect();
        let cadence = chart.unit() as f32 / (shown.end - shown.start) as f32;
        let divisions = scale.divisions;
        let bars = positions.clone();

        // Phase 4: Reusable Particle-Morph transitions on Tokens <-> Cost & Daily/Hourly/Monthly switches.
        let now_morph = Instant::now();
        let morph_budget = crate::charts::morph::budget_for_width(plot_width);
        let mut morph_key = crate::charts::KeyHasher::default();
        let peak_x = peak.map(|p| chart.center(&shown, p.at));
        // A non-peak bucket can change without moving the range or maximum.
        for p in &positions {
            if let Mark::Value(ratio) = p.mark {
                morph_key.push_u64(u64::from(p.x.to_bits()));
                morph_key.push_u64(u64::from(ratio.to_bits()));
            }
        }
        morph_key.push_u64(u64::from(peak_x.unwrap_or(-1.).to_bits()));
        // Overview may aggregate a longer history into weeks automatically.
        // Only the requested time grouping is a chart choice.
        let group = if screen == Screen::Models {
            Group::Day
        } else {
            self.usage.location.query.group
        };
        self.usage.trend_morph.sync(
            (group, metric),
            morph_key.finish(),
            |out| {
                for (i, p) in positions.iter().enumerate() {
                    if let Mark::Value(ratio) = p.mark {
                        let y_top = (1.0 - ratio).clamp(0.02, 0.96);
                        let is_peak = peak_x.is_some_and(|px_x| (px_x - p.x).abs() < 0.01);
                        let layers: &[f32] = if ratio > 0.35 {
                            &[y_top, y_top + (1.0 - y_top) * 0.45, 0.92]
                        } else {
                            &[y_top]
                        };
                        for (l, &y) in layers.iter().enumerate() {
                            let mut s = crate::charts::morph::MorphSample::new(
                                p.x,
                                y,
                                if is_peak && l == 0 {
                                    2.5
                                } else if l == 0 {
                                    1.6
                                } else {
                                    1.05
                                },
                                color,
                                if l == 0 { 0.96 } else { 0.65 },
                                i as u32,
                            );
                            if is_peak && l == 0 {
                                s = s.hero();
                            }
                            out.push(s);
                        }
                    }
                }
            },
            morph_budget,
            now_morph,
            self.reduced,
        );
        let mframe = self.usage.trend_morph.frame(now_morph, self.reduced);
        if mframe.needs_frame {
            w.request_animation_frame();
        }
        // Paint data and labels atomically, even on the first frame. The
        // particle overlay has its own envelope and never erases the plot.
        let morph_payload = self.usage.trend_morph.paint_payload(mframe);

        let graph = canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                let width = f32::from(bounds.size.width);
                let height = f32::from(bounds.size.height);
                for x in &midnight {
                    w.paint_quad(fill(
                        rect(bounds.origin, x * width, 0., 1., height + 4.),
                        rgb(LINE),
                    ));
                }
                for idx in 0..=divisions {
                    let y = height * (1. - idx as f32 / divisions as f32);
                    w.paint_quad(fill(
                        rect(bounds.origin, 0., y, width, 1.),
                        rgb(if idx == 0 {
                            CONTROL_BORDER
                        } else {
                            BORDER_SUBTLE
                        }),
                    ));
                }
                let bar = bar_width(cadence, budget, width, compressed);
                #[cfg(all(test, debug_assertions))]
                PAINTED_BARS.with_borrow_mut(Vec::clear);
                for (i, p) in bars.iter().enumerate() {
                    let x = p.x * width;
                    let previous = bars
                        .get(i.wrapping_sub(1))
                        .map_or(f32::NEG_INFINITY, |p| p.x);
                    let next = bars.get(i + 1).map_or(f32::INFINITY, |p| p.x);
                    let gap = (p.x - previous).min(next - p.x) * width;
                    paint_mark(
                        w,
                        bounds.origin,
                        x,
                        height,
                        bar.min(gap * 0.8),
                        p.mark,
                        color,
                    );
                }
                morph_payload.paint(bounds, w);
            },
        )
        .absolute()
        .left_0()
        .top_0()
        .size_full();

        let mut plot = div()
            .relative()
            .flex_1()
            .min_w_0()
            .debug_selector(|| "usage-trend-plot".into())
            .child(graph);
        for tick in ticks {
            plot = plot.child(axis_label(
                tick.label,
                tick.x,
                plot_width,
                1.,
                MARKER_GUTTER + 2.,
                SUB,
            ));
        }
        let mut y_axis = div().relative().w(px(axis_width)).flex_none();
        let mut previous_tick = None;
        for idx in 0..=divisions {
            let label = tick_label(idx as f64 * scale.step, metric);
            // Multiple sub-cent ticks can round to the same label. Keep the grid and scale.
            if metric == Metric::Cost && previous_tick.as_ref() == Some(&label) {
                continue;
            }
            previous_tick = Some(label.clone());
            let y = 1. - idx as f32 / divisions as f32;
            y_axis = y_axis.child(
                mono(label, 10.5, SUB)
                    .absolute()
                    .top(relative(y))
                    .mt(px(-6.))
                    .right(px(8.))
                    .text_right(),
            );
        }
        let linked_key = self
            .usage
            .location
            .linked(self.usage.chart_hover.as_ref(), w);
        let mut focused = None;
        let mut hovered = None;
        for (i, (sample, p)) in samples.iter().zip(&positions).enumerate() {
            let focus = self.usage.location.focus_for(true, &sample.key, c);
            let slot = self.usage.chart_count.get();
            self.usage.chart_count.set(slot + 1);
            let mut handles = self.usage.chart_focus.borrow_mut();
            if slot == handles.len() {
                handles.push(focus.clone());
            } else {
                handles[slot] = focus.clone();
            }
            drop(handles);
            let linked = linked_key
                .as_ref()
                .is_some_and(|(k, p)| k == &sample.key && p.is_none());
            let exact = reading(chart, sample);
            if focus.is_focused(w) {
                focused = Some(exact.clone());
            }
            if self.usage.chart_hover.as_ref() == Some(&sample.key) {
                hovered = Some(exact.clone());
            }
            let key = sample.key.clone();
            let hover_key = key.clone();
            let x = p.x;
            // Midpoints keep adjacent hours independently clickable even
            // when their hit areas would otherwise overlap.
            let half_hit = (cadence / 2.).min(50. / plot_width).max(6. / plot_width);
            let left = positions
                .get(i.wrapping_sub(1))
                .map_or(0., |p| (p.x + x) / 2.);
            let right = positions.get(i + 1).map_or(1., |p| (p.x + x) / 2.);
            let left = left.max(x - half_hit);
            let right = right.min(x + half_hit);
            let accessible = format!(
                "{} · {} {}",
                exact,
                tr(Msg::UsageTrendChartMetric),
                unit_name
            );
            plot = plot.child(
                raw_control(
                    format!("usage-chart-bar-{i}"),
                    accessible,
                    false,
                    c,
                    move |b, w, c| {
                        let index = b.usage.results.as_ref().and_then(|r| {
                            r.table_rows()
                                .position(|(row, p)| row.key == key && p.is_none())
                        });
                        b.usage.location.pin(key.clone(), None, index);
                        b.usage.location.focus_for(true, &key, c).focus(w, c);
                        b.open_usage_bucket(key.clone(), w, c);
                    },
                )
                .track_focus(&focus)
                .aria_selected(linked)
                .debug_selector(move || format!("usage-chart-bar-{i}"))
                .absolute()
                .left(relative(left))
                .top_0()
                .w(relative(right - left))
                .bottom(px(-MARKER_GUTTER))
                .h_auto()
                .rounded(px(0.))
                .bg(transparent_black())
                .border_color(transparent_black())
                .when(linked, |r| {
                    r.bg(tint(color, 0.15)).border_color(tint(color, 0.8))
                })
                .hover(|s| s.bg(tint(color, 0.14)))
                .on_hover(c.listener(move |b, hovered: &bool, _, c| {
                    if *hovered {
                        b.usage.chart_hover = Some(hover_key.clone());
                    } else if b.usage.chart_hover.as_ref() == Some(&hover_key) {
                        b.usage.chart_hover = None;
                    }
                    c.notify();
                }))
                .focus(|s| s.bg(tint(color, 0.15)))
                .focus_visible(|s| s.border_color(rgb(color)))
                .tooltip(tip(exact)),
            );
            if chart.group != Group::Hour && samples.len() <= 8 {
                let value = value_label(sample, metric);
                let (left, right) = timeline::label_span(&value, x, plot_width);
                if right - left + 4. > cadence * plot_width {
                    continue;
                }
                let top = match p.mark {
                    Mark::Value(ratio) => 1. - ratio,
                    _ => 1.,
                };
                plot = plot.child(axis_label(value, x, plot_width, top, -17., color));
            }
        }

        let mut heading = row()
            .gap(px(7.))
            .flex_wrap()
            .child(txt(name, 12., TEXT).font_weight(FontWeight::SEMIBOLD))
            .child(div().flex_1());
        if zoom.is_some() {
            heading = heading.child(compact_button(
                "usage-chart-overview",
                tr(Msg::UsageTrendFullTrend),
                false,
                c,
                |b, _, _| b.usage.location.chart_zoom = None,
            ));
        } else if segments > 1 {
            heading = heading.child(compact_button(
                "usage-chart-zoom",
                tr(Msg::UsageTrendZoomRecent),
                false,
                c,
                |b, _, _| b.usage.location.chart_zoom = Some(0),
            ));
        }
        for (option, name, id) in [
            (
                Metric::Tokens,
                tr(Msg::UsageTableTokens),
                "usage-chart-false",
            ),
            (Metric::Cost, tr(Msg::CommonCostUsd), "usage-chart-true"),
        ] {
            let active = option == metric;
            heading = heading.child(
                compact_button(id, name, active, c, move |b, _, _| {
                    b.usage.location.cost_chart = option == Metric::Cost;
                })
                .aria_toggled(if active {
                    Toggled::True
                } else {
                    Toggled::False
                }),
            );
        }
        let mut out = col()
            .flex_grow_1()
            .flex_shrink_0()
            .px(px(14.))
            .py(px(8.))
            .gap(px(6.))
            .child(heading);
        let range = |title, range| {
            row().gap(px(6.)).child(txt(title, 11., SUB)).child(mono(
                chart.range_label(range),
                10.5,
                TEXT,
            ))
        };
        if let Some(idx) = zoom {
            out = out
                .child(range(tr(Msg::UsageTrendFullRange), &chart.range))
                .child(self.usage_chart_navigator(
                    chart,
                    &shown,
                    &scale,
                    (metric, color),
                    budget,
                    c,
                ))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(range(tr(Msg::UsageTrendZoomedRange), &shown))
                        .child(div().flex_1())
                        .child(navigation(
                            "chart-previous",
                            tr(Msg::UsageTrendOlderRange),
                            (idx + 1 < segments).then_some(idx + 1),
                            c,
                        ))
                        .child(navigation(
                            "chart-next",
                            tr(Msg::UsageTrendNewerRange),
                            idx.checked_sub(1),
                            c,
                        )),
                );
        } else if segments > 1 {
            out = out.child(range(tr(Msg::UsageTrendFullRange), &shown));
        }
        out = out.child(
            row()
                .mt(px(16.))
                .mb(px(MARKER_GUTTER + 18.))
                .flex_1()
                .min_h(px(104.))
                .items_stretch()
                .gap_0()
                .child(y_axis)
                .child(plot),
        );
        let legend = row()
            .gap(px(11.))
            .flex_wrap()
            .child(txt(tr(Msg::UsageTrendObservedZero), 10.5, SUB))
            .child(txt(tr(Msg::UsageTrendPositiveBelow1px), 10.5, SUB))
            .child(txt(tr(Msg::UsageTrendBlankNoRecords), 10.5, SUB))
            .when(has_unavailable, |r| {
                r.child(txt(tr(Msg::UsageTrendMetricUnavail), 10.5, SUB))
            });
        // Keep the focused reading in the visible legend row even in a
        // short window. Moving between marks must not move the baseline.
        let detail = focused.or(hovered);
        let mut notes = if let Some(detail) = detail.as_ref() {
            row().flex_wrap().child(
                div()
                    .id("usage-chart-reading")
                    .role(Role::Tooltip)
                    .debug_selector(|| "usage-chart-reading".into())
                    .child(txt(detail.clone(), 11., TEXT).whitespace_normal()),
            )
        } else {
            legend
        }
        .child(div().flex_1());
        if let Some(peak) = peak.filter(|_| max > 0. && detail.is_none()) {
            let peak_label = format!(
                "{}  {} · {}",
                tr(Msg::UsageTrendOverallPeak),
                chart.point_label(peak),
                value_label(peak, metric),
            );
            notes = notes.child(txt(peak_label, 11., color));
        }
        out = out.child(notes);
        if compressed {
            out = out.child(txt(tr(Msg::UsageTrendHighestObsNote), 10.5, SUB));
        }
        out
    }

    fn usage_chart_navigator(
        &self,
        chart: &Timeline,
        shown: &Range<i64>,
        scale: &Scale,
        (metric, color): (Metric, u32),
        budget: usize,
        c: &Context<Self>,
    ) -> Div {
        let start = Timeline::fraction(&chart.range, shown.start);
        let end = Timeline::fraction(&chart.range, shown.end);
        let overview: Vec<_> = chart
            .marks(&chart.range, budget, metric)
            .iter()
            .filter_map(|p| {
                let Mark::Value(ratio) = Mark::new(p, metric, scale) else {
                    return None;
                };
                Some((chart.center(&chart.range, p.at), ratio))
            })
            .collect();
        let graph = canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                let width = f32::from(bounds.size.width);
                w.paint_quad(fill(
                    rect(bounds.origin, start * width, 0., (end - start) * width, 19.),
                    tint(color, 0.2),
                ));
                w.paint_quad(fill(
                    rect(bounds.origin, 0., 18., width, 1.),
                    rgb(CONTROL_BORDER),
                ));
                for (x, ratio) in &overview {
                    let height = 17. * ratio;
                    w.paint_quad(fill(
                        rect(bounds.origin, x * width, 18. - height, 1.5, height),
                        rgb(color),
                    ));
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        let count = chart.segments().min(18);
        let mut navigator = row()
            .relative()
            .gap_0()
            .h(px(19.))
            .bg(rgb(SURFACE_DIM))
            .child(graph);
        for i in 0..count {
            let idx = chart.seek_segment(i, count);
            let description = format!(
                "{} · {}",
                tr(Msg::UsageTrendZoomThis),
                chart.range_label(&chart.segment(idx))
            );
            navigator = navigator.child(
                raw_control(
                    format!("chart-seek-{i}"),
                    description.clone(),
                    false,
                    c,
                    move |b, _, _| {
                        b.usage.location.chart_zoom = Some(idx);
                    },
                )
                .flex_1()
                .h_full()
                .min_w_0()
                .rounded(px(0.))
                .bg(transparent_black())
                .border_color(transparent_black())
                .hover(|s| s.bg(tint(color, 0.15)))
                .tooltip(tip(description)),
            );
        }
        div().child(navigator)
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn cost_ticks_show_cents_even_when_the_grid_step_is_sub_cent_or_large() {
        assert_eq!(tick_label(0.000002, Metric::Cost), "$0.00");
        assert_eq!(tick_label(535.024872299998, Metric::Cost), "$535.02");
        assert_eq!(tick_label(100_000., Metric::Cost), "$100000.00");
        assert_eq!(tick_label(50_000., Metric::Tokens), "50k");
        assert_eq!(tick_label(100_000., Metric::Tokens), "100k");
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|w, c| w.draw(c).clear(c));
    }

    #[core::prelude::v1::test]
    fn chart_hover_keyboard_drilldown_and_back_in_a_virtual_window() {
        // TestAppContext dispatches only to an in-memory GPUI platform.
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let first = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let last = first + Days::new(6);
        let window = app.open_window(size(px(820.), px(540.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.page = Page::Usage;
            b.usage.location.query.period = Period::Custom(first, last);
            b.usage.polled = Some(Instant::now());
            b.usage.status = Some(Status::Ready);
            let events = [(0, 100), (2, 0), (3, 1), (4, 100), (5, 10_100), (6, 100)]
                .into_iter()
                .map(|(days, input)| events::Record {
                    at: Some(
                        (first + Days::new(days))
                            .and_hms_opt(3, 0, 0)
                            .unwrap()
                            .and_utc()
                            .timestamp_millis(),
                    ),
                    client: "codex".into(),
                    session: Some("synthetic".into()),
                    input,
                    messages: 1,
                    cost: Some(input as f64 * 0.000002),
                    price: "estimated".into(),
                    ..Default::default()
                })
                .collect();
            b.usage.index = Some((1, Arc::new(Index::new(events, chrono_tz::Asia::Seoul))));
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        draw(&mut cx);
        draw(&mut cx);
        let mark = cx.debug_bounds("usage-chart-bar-3").unwrap();
        cx.simulate_mouse_move(mark.center(), None, Modifiers::default());
        draw(&mut cx);
        assert!(cx.debug_bounds("usage-chart-reading").is_some());
        let day = first + Days::new(3);
        assert_eq!(
            app.read(|c| board.read(c).usage.chart_hover.clone()),
            Some(Bucket::Day(day))
        );
        cx.simulate_mouse_move(point(px(1.), px(1.)), None, Modifiers::default());
        draw(&mut cx);
        assert!(cx.debug_bounds("usage-chart-reading").is_none());
        let handles = app.read(|c| board.read(c).usage.chart_focus.borrow().clone());
        assert_eq!(handles.len(), 7);
        for _ in 0..50 {
            if cx.update(|w, _| handles[0].is_focused(w)) {
                break;
            }
            cx.simulate_keystrokes("tab");
            draw(&mut cx);
        }
        cx.update(|w, _| assert!(handles[0].is_focused(w)));
        cx.simulate_keystrokes("tab");
        draw(&mut cx);
        cx.update(|w, _| assert!(handles[1].is_focused(w)));
        let detail = cx.debug_bounds("usage-chart-reading").unwrap();
        assert!(detail.bottom() <= px(540.));
        assert_eq!(cx.debug_bounds("usage-chart-bar-3").unwrap(), mark);
        cx.simulate_keystrokes("right right");
        draw(&mut cx);
        cx.update(|w, _| assert!(handles[3].is_focused(w)));
        cx.simulate_keystrokes("enter");
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse_with_os("enter", app.read(|c| c.platform_info().os))
                .unwrap(),
        });
        draw(&mut cx);
        app.read(|c| {
            let query = &board.read(c).usage.location.query;
            assert_eq!(query.group, Group::Hour);
            assert_eq!(query.period, Period::Custom(day, day));
        });
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        draw(&mut cx);
        cx.update(|w, _| assert!(handles[3].is_focused(w)));
        let missing = cx.debug_bounds("usage-chart-bar-1").unwrap();
        cx.simulate_click(missing.center(), Modifiers::default());
        draw(&mut cx);
        let gap = first + Days::new(1);
        app.read(|c| {
            let usage = &board.read(c).usage;
            assert_eq!(usage.location.query.period, Period::Custom(gap, gap));
            assert!(usage.results.as_ref().unwrap().main.rows.is_empty());
        });
    }
}
