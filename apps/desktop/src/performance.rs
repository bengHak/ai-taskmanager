use super::*;

pub fn sparkline_chart(values: &[(i64, f64)], color: u32) -> Div {
    let Some(&(start, _)) = values.first() else {
        return div().h(px(16.));
    };
    let (end, _) = *values.last().unwrap();
    let max = values.iter().map(|(_, v)| *v).fold(0., f64::max).max(0.001);
    let values = values.to_vec();
    let gap_ms: i64 = 5_000;
    div().w_full().h(px(density::DETAIL_SPARKLINE_H)).child(
        canvas(
            |_, _, _| (),
            move |bounds, _, w, _| {
                let bottom = bounds.bottom() - px(2.);
                let top = bounds.top() + px(4.);
                let plot_h = (bottom - top).max(px(1.));
                // Subtle baseline + reference hairlines
                for level in [0.0_f32, 0.35, 0.7] {
                    let y = bottom - plot_h * level;
                    w.paint_quad(fill(
                        Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(1.))),
                        if level == 0.0 {
                            rgb(BORDER_SUBTLE)
                        } else {
                            tint(BORDER_SUBTLE, 0.55)
                        },
                    ));
                }
                let xy = |t: i64, v: f64| {
                    let x_frac = if end > start {
                        ((t - start) as f64 / (end - start) as f64).clamp(0., 1.) as f32
                    } else {
                        0.5
                    };
                    let y_frac = (v / max).clamp(0., 1.) as f32;
                    point(
                        bounds.left() + bounds.size.width * x_frac,
                        bottom - plot_h * y_frac,
                    )
                };
                // Split into contiguous runs so unobserved gaps (>5s) never interpolate falsely.
                let mut runs: Vec<Vec<(i64, f64)>> = Vec::new();
                for &(t, v) in &values {
                    if let Some(last_run) = runs.last_mut()
                        && let Some(&(prev_t, _)) = last_run.last()
                        && t - prev_t <= gap_ms
                    {
                        last_run.push((t, v));
                    } else {
                        runs.push(vec![(t, v)]);
                    }
                }
                for run in runs {
                    if run.len() >= 2 {
                        let mut area = PathBuilder::fill();
                        let first = xy(run[0].0, run[0].1);
                        area.move_to(point(first.x, bottom));
                        area.line_to(first);
                        for &(t, v) in &run[1..] {
                            area.line_to(xy(t, v));
                        }
                        let last = xy(run[run.len() - 1].0, run[run.len() - 1].1);
                        area.line_to(point(last.x, bottom));
                        area.close();
                        if let Ok(path) = area.build() {
                            w.paint_path(path, tint(color, 0.14));
                        }
                        let mut stroke = PathBuilder::stroke(px(2.2));
                        stroke.move_to(first);
                        for &(t, v) in &run[1..] {
                            stroke.line_to(xy(t, v));
                        }
                        if let Ok(path) = stroke.build() {
                            w.paint_path(path, rgb(color));
                        }
                    } else if let Some(&(t, v)) = run.first() {
                        let pt = xy(t, v);
                        w.paint_quad(fill(
                            Bounds::new(point(pt.x - px(2.), pt.y - px(2.)), size(px(4.), px(4.))),
                            rgb(color),
                        ));
                    }
                }
            },
        )
        .size_full(),
    )
}

fn paint_bars(
    values: &[(i64, f64)],
    (start, end): (i64, i64),
    bounds: Bounds<Pixels>,
    max: f64,
    color: u32,
    w: &mut Window,
) {
    let width = f32::from(bounds.size.width);
    if width <= 0. || max <= 0. {
        return;
    }
    let columns = ((width / 5.).floor() as usize).clamp(1, 256);
    let column_width = width / columns as f32;
    let bar_width = px((column_width - 1.5).max(column_width * 0.7));
    let span = end - start;
    // Where several samples share a column, preserve the peak. Unobserved
    // columns stay empty, so missing data does not look like activity.
    let mut peaks = vec![0.; columns];
    for &(time, value) in values {
        let column = if span > 0 {
            let fraction = (time - start) as f64 / span as f64;
            ((fraction * columns as f64) as usize).min(columns - 1)
        } else {
            columns / 2
        };
        peaks[column] = f64::max(peaks[column], value);
    }
    let bottom = bounds.bottom() - px(2.);
    for (column, peak) in peaks.into_iter().enumerate().filter(|(_, peak)| *peak > 0.) {
        let height = ((bounds.size.height - px(4.)) * (peak / max) as f32).max(px(0.8));
        let x = bounds.left() + px((column as f32 + 0.5) * column_width) - bar_width / 2.;
        w.paint_quad(fill(
            Bounds::new(point(x, bottom - height), size(bar_width, height)),
            rgb(color),
        ));
    }
}

fn line_chart(values: &[(i64, f64)], color: u32, unit: &str, gap_ms: i64) -> Div {
    let Some(&(start, _)) = values.first() else {
        return txt(tr(Msg::PerfNoReadings), 12., MUTED);
    };
    let (end, last) = *values.last().unwrap();
    let max = values.iter().map(|(_, v)| *v).fold(0., f64::max);
    let values = values.to_vec();
    let drawing = canvas(
        |_, _, _| (),
        move |bounds, _, w, _| {
            let mut grid = PathBuilder::stroke(px(0.7));
            for level in [0.0, 0.5, 1.0] {
                let y = bounds.bottom() - px(2.) - (bounds.size.height - px(4.)) * level;
                grid.move_to(point(bounds.left(), y));
                grid.line_to(point(bounds.right(), y));
            }
            if let Ok(p) = grid.build() {
                w.paint_path(p, rgb(LINE));
            }
            let xy = |t: i64, v: f64| {
                point(
                    bounds.left()
                        + bounds.size.width
                            * ((t - start) as f64 / (end - start).max(1) as f64) as f32,
                    bounds.bottom()
                        - px(2.)
                        - (bounds.size.height - px(4.)) * (v / max.max(0.001)) as f32,
                )
            };
            let mut path = PathBuilder::stroke(px(1.7));
            let mut prev = None;
            for (t, v) in &values {
                let pt = xy(*t, *v);
                if prev.is_some_and(|p| *t - p <= gap_ms) {
                    path.line_to(pt);
                } else {
                    path.move_to(pt);
                    path.line_to(point(pt.x + px(1.), pt.y));
                }
                prev = Some(*t);
            }
            if let Ok(p) = path.build() {
                w.paint_path(p, rgb(color));
            }
        },
    )
    .w_full()
    .h(px(65.));
    col()
        .gap(px(5.))
        .p(px(12.))
        .bg(rgb(BG))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .rounded(px(10.))
        .child(
            row()
                .child(
                    mono(
                        if color == MUTED {
                            let val = format!("{last:.1}");
                            fmt(Msg::PerfLastReading, &[("value", &val), ("unit", unit)])
                        } else {
                            format!("{last:.1} {unit}")
                        },
                        14.,
                        color,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                )
                .child(div().flex_1())
                .child(mono(
                    format!("{} {max:.1}", tr(Msg::CommonPeak)),
                    11.,
                    MUTED,
                )),
        )
        .child(
            row()
                .flex_none()
                .child(
                    col()
                        .w(px(42.))
                        .h(px(65.))
                        .justify_between()
                        .children([max, max / 2., 0.].map(|n| mono(format!("{n:.1}"), 10., DIM))),
                )
                .child(div().flex_1().min_w_0().child(drawing)),
        )
        .child(
            row()
                .child(mono(clock(start), 10., DIM))
                .child(div().flex_1())
                .child(mono(clock(end), 10., DIM)),
        )
}
pub fn resource_charts(r: &Resource) -> Div {
    col()
        .gap(px(7.))
        .child(section(format!("CPU · {}", display_resource_name(&r.name))))
        .child(line_chart(
            &r.history
                .iter()
                .map(|(t, v, _)| (*t, *v as f64))
                .collect::<Vec<_>>(),
            GREEN,
            "%",
            5000,
        ))
        .child(section("RAM"))
        .child(line_chart(
            &r.history
                .iter()
                .map(|(t, _, v)| (*t, *v as f64 / 1048576.))
                .collect::<Vec<_>>(),
            VIOLET,
            "MiB",
            5000,
        ))
}

fn metric_label(value: impl Into<SharedString>, color: u32) -> Div {
    mono(value, 11.5, color).w_full().text_right().truncate()
}

fn metric_heading(value: impl Into<SharedString>, width: Pixels) -> Div {
    txt(value, 11., MUTED)
        .font_weight(FontWeight::SEMIBOLD)
        .w(width)
        .flex_none()
        .text_right()
        .truncate()
}

fn peak_speed(sessions: &[&Session], at: i64) -> Option<(f64, bool)> {
    sessions
        .iter()
        .filter(|s| s.has_live_observer_at(at))
        .filter_map(|s| monitor::live_speed(s, at))
        .max_by(|a, b| a.0.total_cmp(&b.0))
}

fn metric_cell(width: Pixels, value: String, color: u32, chart: Option<Div>) -> Div {
    col()
        .w(width)
        .flex_none()
        .gap(px(1.))
        .child(metric_label(value, color))
        .child(
            div()
                .w_full()
                .h(px(density::PERF_SPARKLINE_H))
                .children(chart),
        )
}

fn trend(values: impl Iterator<Item = (i64, f64)>, end: i64, color: u32) -> Option<Div> {
    let start = end - 300_000;
    let values: Vec<_> = values
        .filter(|(at, v)| (start..=end).contains(at) && v.is_finite() && *v >= 0.)
        .collect();
    if values.is_empty() {
        return None;
    }
    let max = values.iter().map(|(_, v)| *v).fold(0., f64::max);
    Some(
        div().size_full().child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, _| {
                    let y = bounds.bottom() - px(2.);
                    w.paint_quad(fill(
                        Bounds::new(point(bounds.left(), y), size(bounds.size.width, px(1.))),
                        rgb(BORDER_SUBTLE),
                    ));
                    paint_bars(&values, (start, end), bounds, max, color, w);
                },
            )
            .size_full(),
        ),
    )
}

fn resource_labels(usage: Option<&Resource>) -> [String; 2] {
    [
        usage
            .and_then(|r| r.cpu)
            .map_or("—".into(), |v| format!("{v:.1}%")),
        usage.map_or("—".into(), |r| format!("{} MiB", r.memory / 1048576)),
    ]
}

fn resource_cells(
    usage: Option<&Resource>,
    [cpu, ram]: [String; 2],
    [cpu_w, ram_w]: [Pixels; 2],
    at: i64,
) -> [Div; 2] {
    let history = usage.into_iter().flat_map(|r| &r.history);
    [
        metric_cell(
            cpu_w,
            cpu,
            SUB,
            trend(
                history.clone().map(|&(t, cpu, _)| (t, f64::from(cpu))),
                at,
                GREEN,
            ),
        ),
        metric_cell(
            ram_w,
            ram,
            SUB,
            trend(history.map(|&(t, _, ram)| (t, ram as f64)), at, VIOLET),
        ),
    ]
}

fn context_cell(column: Pixels, value: String, percent: Option<f64>) -> Div {
    let warning = percent.is_some_and(|v| v >= 80.);
    let chart = percent.map(|v| {
        col().h_full().justify_center().child(
            div()
                .h(px(4.))
                .w_full()
                .rounded_full()
                .overflow_hidden()
                .bg(rgb(TRACK))
                .child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(relative((v / 100.).clamp(0., 1.) as f32))
                        .bg(rgb(if warning { AMBER } else { ACCENT })),
                ),
        )
    });
    let value = if warning { format!("! {value}") } else { value };
    metric_cell(column, value, if warning { AMBER } else { SUB }, chart)
}

pub(super) const DEFAULT_RUNNING_ONLY: bool = true;

pub(super) struct SourceGroup<'a> {
    pub source: &'a str,
    pub sessions: Vec<&'a Session>,
    pub total_in_source: usize,
}

pub(super) struct FilteredPerformance<'a> {
    pub sources: Vec<SourceGroup<'a>>,
    pub total_sessions: usize,
    pub running_sessions: usize,
    pub shown_sessions: usize,
    pub context_warnings: usize,
}

pub(super) fn filter_performance<'a>(
    data: &'a feed::FeedSnapshot,
    query: &str,
    running_only: bool,
    offline: bool,
    loc: Locale,
) -> FilteredPerformance<'a> {
    let total_sessions = data.sessions.len();
    let mut running_sessions = 0usize;
    let mut context_warnings = 0usize;
    let mut total_by_source: BTreeMap<&'a str, usize> = BTreeMap::new();
    let mut by_source: BTreeMap<&'a str, Vec<&'a Session>> = BTreeMap::new();

    if !running_only {
        for r in &data.resources {
            by_source.entry(r.name.as_str()).or_default();
        }
    }

    for s in data.sessions.iter() {
        *total_by_source.entry(s.source.as_str()).or_default() += 1;
        let running = monitor::is_running_session(s, data, offline);
        if running {
            running_sessions += 1;
        }
        let warn_eligible = if running_only {
            running
        } else {
            !offline
                && !data.is_paused(&s.source)
                && s.has_live_observer_at(now())
                && !s.phase().ended()
        };
        if warn_eligible && monitor::percent(s).is_some_and(|v| v >= 80.) {
            context_warnings += 1;
        }
        if !running_only || running {
            by_source
                .entry(s.source.as_str())
                .or_default()
                .push(s.as_ref());
        }
    }

    let mut sources: Vec<SourceGroup<'a>> = by_source
        .into_iter()
        .filter_map(|(src, mut sessions)| {
            let display_src = display_resource_name_for(src, loc);
            let source_matches = aitm::contains_lowercase(src, query)
                || aitm::contains_lowercase(&display_src, query);
            if !source_matches {
                sessions.retain(|s| s.matches_search(query));
            }
            let keep = if running_only {
                !sessions.is_empty()
            } else {
                source_matches || !sessions.is_empty()
            };
            keep.then(|| SourceGroup {
                source: src,
                total_in_source: total_by_source.get(src).copied().unwrap_or(0),
                sessions,
            })
        })
        .collect();

    sources.sort_by_cached_key(|group| {
        (
            !group.sessions.iter().any(|s| {
                !offline
                    && !data.is_paused(&s.source)
                    && s.has_live_observer_at(now())
                    && !s.phase().ended()
                    && monitor::percent(s).is_some_and(|v| v >= 80.)
            }),
            !group.sessions.iter().any(|s| {
                !offline
                    && !data.is_paused(&s.source)
                    && s.has_live_observer_at(now())
                    && !s.phase().ended()
            }),
            group.sessions.is_empty(),
            group.source,
        )
    });

    let shown_sessions = sources.iter().map(|group| group.sessions.len()).sum();

    FilteredPerformance {
        sources,
        total_sessions,
        running_sessions,
        shown_sessions,
        context_warnings,
    }
}

pub(super) fn should_keep_resource(resource: Option<&str>, sources: &[SourceGroup<'_>]) -> bool {
    resource.is_some_and(|id| sources.iter().any(|group| group.source == id))
}

pub(super) fn should_keep_selected_session(
    selected: Option<&Session>,
    data: &feed::FeedSnapshot,
    running_only: bool,
    offline: bool,
) -> bool {
    !running_only || selected.is_some_and(|s| monitor::is_running_session(s, data, offline))
}

pub(super) fn filtered_scope_label(
    running_only: bool,
    shown: usize,
    running: usize,
    total: usize,
    has_query: bool,
    loc: Locale,
) -> Option<String> {
    if !running_only {
        return None;
    }
    let running_s = running.to_string();
    let total_s = total.to_string();
    Some(if has_query {
        let shown_s = shown.to_string();
        fmt_for(
            loc,
            Msg::PerfScopeRunningFiltered,
            &[
                ("shown", &shown_s),
                ("running", &running_s),
                ("total", &total_s),
            ],
        )
    } else {
        fmt_for(
            loc,
            Msg::PerfScopeRunning,
            &[("running", &running_s), ("total", &total_s)],
        )
    })
}

pub(super) fn source_count_label(
    display_src: &str,
    shown: usize,
    total_in_source: usize,
    running_only: bool,
) -> String {
    if running_only && shown < total_in_source {
        format!("{display_src}  ·  {shown} / {total_in_source}")
    } else {
        format!("{display_src}  ·  {shown}")
    }
}

impl Board {
    pub(super) fn set_perf_running_only(&mut self, running_only: bool, c: &App) {
        if self.perf_running_only == running_only {
            return;
        }
        self.perf_running_only = running_only;
        if running_only {
            let offline = self.status.is_some();
            if self.detail
                && !should_keep_selected_session(self.chosen(), &self.data, true, offline)
            {
                self.detail = false;
                self.editing = false;
                self.selected = None;
            }
            if let Some(res_name) = self.resource.as_deref() {
                let query = self.query(c);
                let filtered = filter_performance(&self.data, &query, true, offline, locale());
                if !should_keep_resource(Some(res_name), &filtered.sources) {
                    self.resource = None;
                }
            }
        }
    }

    pub(super) fn performance(&self, viewport_width: f32, compact: bool, c: &Context<Self>) -> Div {
        let loc = locale();
        let offline = self.status.is_some();
        let query = self.query(c);
        let running_only = self.perf_running_only && !self.data.sessions.is_empty();
        let filtered = filter_performance(&self.data, &query, running_only, offline, loc);
        let resource_map: std::collections::HashMap<&str, &Resource> = self
            .data
            .resources
            .iter()
            .map(|r| (r.name.as_str(), r))
            .collect();
        let res = self
            .resource
            .as_deref()
            .filter(|id| should_keep_resource(Some(id), &filtered.sources))
            .and_then(|id| resource_map.get(id).copied());

        let board_w = board_available_width(viewport_width, self.detail)
            - if res.is_some() && !compact { 320. } else { 0. };
        let show_status_col = !compact && res.is_none() && board_w >= 1120.;
        let status_col_w = px(216.);
        let [cpu_w, ram_w, tps_w, ctx_w] = if show_status_col {
            [px(124.), px(132.), px(142.), px(146.)]
        } else if !compact && !self.detail && res.is_none() {
            [px(110.), px(118.), px(128.), px(132.)]
        } else {
            [px(86.), px(94.), px(102.), px(102.)]
        };
        let pad_x = if compact {
            density::PAGE_PAD_X_COMPACT
        } else {
            density::PAGE_PAD_X
        };

        let has_running = filtered.running_sessions > 0;
        let all_label = format!("{} {}", tr(Msg::CommonAll), filtered.total_sessions);
        let count = monitor::count_text(monitor::RUNNING_GROUP, filtered.running_sessions, offline);
        let running_label = format!("{} {}", tr(Msg::CommonRunning), count);
        let running_icon_color = if running_only || has_running {
            GREEN
        } else {
            DIM
        };
        let running_count_color = if running_only {
            GREEN
        } else if has_running {
            GREEN_SOFT
        } else {
            DIM
        };

        let filter_control = row()
            .flex_none()
            .h(px(density::CONTROL_H))
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(6.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(BORDER_NODE))
            .child(
                raw_control("perf-filter-all", all_label, !running_only, c, |b, _, c| {
                    b.set_perf_running_only(false, c)
                })
                .aria_selected(!running_only)
                .tooltip(tip(tr(Msg::PerfShowAllTooltip)))
                .h(px(20.))
                .px(px(8.))
                .gap(px(5.))
                .rounded(px(4.))
                .border_color(if !running_only {
                    tint(ACCENT, 0.35)
                } else {
                    gpui::transparent_black().into()
                })
                .bg(if !running_only {
                    rgb(SELECTED)
                } else {
                    gpui::transparent_black().into()
                })
                .text_size(px(11.5))
                .font_weight(if !running_only {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(rgb(if !running_only { ACCENT } else { MUTED }))
                .hover(move |s| {
                    if !running_only {
                        s.bg(tint(ACCENT, 0.22)).text_color(rgb(ACCENT))
                    } else {
                        s.bg(rgb(RAISED)).text_color(rgb(TEXT))
                    }
                })
                .child(tr(Msg::CommonAll))
                .child(
                    mono(
                        filtered.total_sessions.to_string(),
                        11.,
                        if !running_only { ACCENT } else { DIM },
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                ),
            )
            .child(
                raw_control(
                    "perf-filter-running",
                    running_label,
                    running_only,
                    c,
                    |b, _, c| b.set_perf_running_only(true, c),
                )
                .aria_selected(running_only)
                .tooltip(tip(tr(Msg::PerfShowRunningTooltip)))
                .h(px(20.))
                .px(px(8.))
                .gap(px(5.))
                .rounded(px(4.))
                .border_color(if running_only {
                    tint(GREEN, 0.55)
                } else {
                    gpui::transparent_black().into()
                })
                .bg(if running_only {
                    tint(GREEN, 0.18)
                } else {
                    gpui::transparent_black().into()
                })
                .text_size(px(11.5))
                .font_weight(if running_only {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(rgb(if running_only {
                    GREEN
                } else if has_running {
                    SUB
                } else {
                    MUTED
                }))
                .hover(move |s| {
                    if running_only {
                        s.bg(tint(GREEN, 0.25))
                            .border_color(tint(GREEN, 0.72))
                            .text_color(rgb(GREEN))
                    } else if has_running {
                        s.bg(tint(GREEN, 0.12))
                            .border_color(tint(GREEN, 0.34))
                            .text_color(rgb(GREEN_SOFT))
                    } else {
                        s.bg(rgb(RAISED)).text_color(rgb(TEXT))
                    }
                })
                .child(glyph("activity", running_icon_color, 12.))
                .child(tr(Msg::CommonRunning))
                .child(mono(count, 11., running_count_color).font_weight(FontWeight::SEMIBOLD)),
            );

        let sys_metrics = format!(
            "CPU {:.1}% · RAM {:.1}/{:.1} GiB",
            self.data.cpu,
            self.data.memory as f64 / 1073741824.,
            self.data.total as f64 / 1073741824.
        );
        let warn_s = filtered.context_warnings.to_string();
        let warn_text = fmt_for(loc, Msg::PerfContextWarning, &[("count", &warn_s)]);
        let scope_badge = filtered_scope_label(
            running_only && !offline,
            filtered.shown_sessions,
            filtered.running_sessions,
            filtered.total_sessions,
            !query.is_empty(),
            loc,
        )
        .map(|scope_label| {
            let badge_color = if filtered.shown_sessions > 0 {
                GREEN
            } else {
                MUTED
            };
            let badge_text = if filtered.shown_sessions > 0 {
                GREEN_SOFT
            } else {
                SUB
            };
            row()
                .flex_none()
                .px(px(7.))
                .py(px(2.))
                .gap(px(5.))
                .rounded_full()
                .bg(tint(badge_color, 0.14))
                .border_1()
                .border_color(tint(badge_color, 0.34))
                .child(dot(badge_color))
                .child(mono(scope_label, 11., badge_text).font_weight(FontWeight::MEDIUM))
        });

        let inline_summary = board_w >= 980.;
        let mut toolbar = row()
            .h(px(density::SUBHEADER_H))
            .flex_none()
            .px(px(pad_x))
            .gap(px(8.))
            .bg(rgb(SURFACE_DIM))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(icon_badge(
                "gauge",
                ACCENT,
                density::ICON_BADGE_ROW,
                density::ICON_GLYPH_ROW,
            ))
            .child(title(tr(Msg::PerfTitle)).truncate());
        if inline_summary {
            toolbar = toolbar
                .child(div().h(px(14.)).w(px(1.)).flex_none().bg(rgb(LINE)))
                .child(mono(sys_metrics.clone(), 11.5, SUB).truncate())
                .child(txt("·", 11.5, DIM))
                .child(
                    txt(
                        warn_text.clone(),
                        11.5,
                        if filtered.context_warnings > 0 {
                            AMBER
                        } else {
                            MUTED
                        },
                    )
                    .truncate(),
                );
        }
        toolbar = toolbar
            .child(div().flex_1())
            .children(scope_badge)
            .when(filtered.total_sessions > 0, |t| t.child(filter_control));

        let mut p = panel().flex_1().child(toolbar);
        let attention = self
            .data
            .sessions
            .iter()
            .filter(|s| matches!(self.session_group(s), 0 | 2))
            .count();
        if running_only && attention > 0 {
            p = p.child(
                row().px(px(pad_x)).py(px(4.)).child(
                    button(
                        "perf-attention",
                        fmt(
                            Msg::MonitorHiddenAttention,
                            &[("count", &attention.to_string())],
                        ),
                        false,
                        c,
                        |b, _, c| b.set_perf_running_only(false, c),
                    )
                    .text_color(rgb(AMBER_SOFT)),
                ),
            );
        }
        if !inline_summary {
            p = p.child(
                row()
                    .h(px(26.))
                    .flex_none()
                    .px(px(pad_x))
                    .gap(px(6.))
                    .bg(rgb(SURFACE_DIM))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(mono(sys_metrics, 11., SUB).truncate())
                    .child(txt("·", 11., DIM))
                    .child(txt(
                        warn_text,
                        11.,
                        if filtered.context_warnings > 0 {
                            AMBER
                        } else {
                            MUTED
                        },
                    )),
            );
        }

        let mut heading = table_heading().px(px(pad_x)).gap(px(8.)).child(
            txt(tr(Msg::PerfColSourceSession), 11., MUTED)
                .font_weight(FontWeight::SEMIBOLD)
                .flex_1(),
        );
        if show_status_col {
            heading = heading.child(
                txt(tr(Msg::PerfColStatusModel), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(status_col_w)
                    .flex_none(),
            );
        }
        heading = heading
            .child(metric_heading("CPU", cpu_w))
            .child(metric_heading("RAM", ram_w))
            .child(metric_heading(tr(Msg::PerfSessionTps), tps_w))
            .child(metric_heading(tr(Msg::CommonContext), ctx_w));

        let mut list = col().w_full().gap_0();
        let at = now();
        if filtered.sources.is_empty() {
            if filtered.total_sessions == 0 && self.data.resources.is_empty() {
                list = list.child(
                    col()
                        .items_center()
                        .gap(px(12.))
                        .mt(px(42.))
                        .child(title(tr(Msg::MonitorNoObservedSessions)))
                        .child(txt(tr(Msg::MonitorOpenTerminalOrChrome), 12., SUB))
                        .child(button(
                            "perf-connections",
                            tr(Msg::MonitorViewConnections),
                            true,
                            c,
                            |b, _, _| b.open_settings(SettingsSection::Connections),
                        )),
                );
            } else if running_only {
                let (icon_name, heading, detail_copy) = if offline {
                    (
                        "activity",
                        tr(Msg::DetailStatusUnverified),
                        tr(Msg::MonitorCollectorOfflineRunningUnverified).to_owned(),
                    )
                } else if query.is_empty() {
                    let subtitle = if filtered.total_sessions > 0 {
                        plural_for(
                            loc,
                            Msg::MonitorObservedNotRunningOne,
                            Msg::MonitorObservedNotRunningOther,
                            filtered.total_sessions,
                        )
                    } else {
                        tr(Msg::MonitorNoSessionsCurrentlyObserved).to_owned()
                    };
                    ("activity", tr(Msg::MonitorNoRunningSessions), subtitle)
                } else {
                    let subtitle = if filtered.running_sessions > 0 {
                        plural_for(
                            loc,
                            Msg::MonitorRunningNoneMatchOne,
                            Msg::MonitorRunningNoneMatchOther,
                            filtered.running_sessions,
                        )
                    } else {
                        tr(Msg::MonitorNoSessionsRunningSwitchAll).to_owned()
                    };
                    ("search", tr(Msg::MonitorNoRunningSessionsMatch), subtitle)
                };

                let mut actions = row().gap(px(8.)).mt(px(4.)).child(
                    button(
                        "perf-show-all-sessions",
                        tr(Msg::MonitorShowAllSessions),
                        true,
                        c,
                        |b, _, c| b.set_perf_running_only(false, c),
                    )
                    .h(px(32.))
                    .px(px(12.)),
                );
                if !query.is_empty() {
                    actions = actions.child(
                        button(
                            "perf-clear-search",
                            tr(Msg::CommonClearSearch),
                            false,
                            c,
                            |b, w, c| {
                                b.search.update(c, |s, c| s.set_value("", w, c));
                            },
                        )
                        .h(px(32.))
                        .px(px(12.)),
                    );
                }

                list = list.child(
                    col()
                        .mt(px(24.))
                        .mx(px(pad_x))
                        .py(px(24.))
                        .px(px(20.))
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(density::CARD_RADIUS))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .child(icon_badge(icon_name, MUTED, 32., 16.))
                        .child(txt(heading, 14., TEXT).font_weight(FontWeight::SEMIBOLD))
                        .child(txt(detail_copy, 12., SUB).text_center().whitespace_normal())
                        .child(actions),
                );
            } else {
                list = list.child(
                    txt(
                        if query.is_empty() {
                            tr(Msg::PerfNoData)
                        } else {
                            tr(Msg::PerfNoMatch)
                        },
                        12.5,
                        SUB,
                    )
                    .px(px(pad_x))
                    .py(px(12.)),
                );
            }
        }
        for group in filtered.sources {
            let src = group.source;
            let ss = group.sessions;
            let usage = resource_map.get(src).copied();
            let display_src = display_resource_name(src).into_owned();
            let row_title =
                source_count_label(&display_src, ss.len(), group.total_in_source, running_only);
            let src = src.to_owned();
            let expanded = self.expanded.contains(&src);
            let selected = self.resource.as_deref() == Some(src.as_str());
            let toggle = src.clone();
            let show = src.clone();
            let mut r = row()
                .h(px(density::PERF_ROW_H))
                .flex_none()
                .px(px(pad_x))
                .gap(px(8.))
                .border_b_1()
                .border_color(rgb(BORDER_SUBTLE))
                .bg(rgb(if selected { SELECTED } else { SURFACE }));
            if ss.is_empty() {
                r = r.child(div().w(px(20.)).flex_none());
            } else {
                r = r.child(
                    control(
                        format!("expand-{src}"),
                        fmt_for(loc, Msg::PerfExpandSource, &[("source", &display_src)]),
                        false,
                        c,
                        move |b, _, _| {
                            if !b.expanded.remove(&toggle) {
                                b.expanded.insert(toggle.clone());
                            }
                        },
                    )
                    .aria_expanded(expanded)
                    .h(px(22.))
                    .w(px(20.))
                    .justify_center()
                    .bg(gpui::transparent_black())
                    .border_color(gpui::transparent_black())
                    .child(glyph(
                        if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        SUB,
                        12.5,
                    )),
                );
            }
            r = r.child(
                control(
                    format!("usage-{src}"),
                    display_src.clone(),
                    selected,
                    c,
                    move |b, _, _| {
                        if b.data.resources.iter().any(|r| r.name == show) {
                            b.resource = Some(show.clone());
                            b.detail = false;
                            b.editing = false;
                        } else if !b.expanded.remove(&show) {
                            b.expanded.insert(show.clone());
                        }
                    },
                )
                .aria_selected(selected)
                .border_0()
                .bg(gpui::transparent_black())
                .px(px(4.))
                .flex_1()
                .min_w_0()
                .children(provider_icon::source_icon_opt(&src, 13.))
                .child(
                    txt(row_title, 12.5, TEXT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .truncate(),
                )
                .when(usage.is_some(), |r| {
                    r.child(glyph("chart-no-axes-combined", MUTED, 12.5))
                }),
            );
            if show_status_col {
                let live_count = ss
                    .iter()
                    .filter(|s| monitor::is_running_session(s, &self.data, offline))
                    .count();
                let top_model = ss
                    .iter()
                    .find_map(|s| provider_icon::session_model(s))
                    .map(str::to_owned);
                let state_text = if live_count > 0 {
                    let live_s = live_count.to_string();
                    fmt_for(loc, Msg::PerfLiveRunningCount, &[("count", &live_s)])
                } else if ss.is_empty() {
                    tr(Msg::PerfSharedProcess).to_owned()
                } else if ss
                    .iter()
                    .all(|s| self.confidence(s) == monitor::Confidence::Paused)
                {
                    tr(Msg::CommonPaused).to_owned()
                } else if ss
                    .iter()
                    .any(|s| self.confidence(s) == monitor::Confidence::Unknown)
                {
                    tr(Msg::DetailStatusUnverified).to_owned()
                } else if let Some(s) = ss
                    .iter()
                    .find(|s| matches!(s.phase(), Phase::Waiting | Phase::Blocked | Phase::Failed))
                {
                    self.confidence(s).label(s).to_owned()
                } else {
                    tr(Msg::PerfIdleDone).to_owned()
                };
                let state_color = if live_count > 0 { GREEN } else { MUTED };
                r = r.child(
                    row()
                        .w(status_col_w)
                        .flex_none()
                        .gap(px(6.))
                        .min_w_0()
                        .child(dot(state_color))
                        .child(txt(state_text, 11.5, state_color).flex_none())
                        .when_some(top_model, |cell, model| {
                            cell.child(mono(model, 10.5, DIM).flex_1().min_w_0().truncate())
                        }),
                );
            }
            let max = ss
                .iter()
                .filter(|s| {
                    self.confidence(s) == monitor::Confidence::Known
                        && !s.phase().ended()
                        && !offline
                })
                .filter_map(|s| monitor::percent(s))
                .reduce(f64::max);
            let peak = (!offline).then(|| peak_speed(&ss, at)).flatten();
            list = list.child(
                r.children(resource_cells(
                    usage,
                    resource_labels(usage),
                    [cpu_w, ram_w],
                    at,
                ))
                .child(metric_cell(
                    tps_w,
                    peak.map_or("—".into(), |rate| {
                        format!("{} {}", tr(Msg::CommonPeak), monitor::format_speed(rate))
                    }),
                    if peak.is_some() { GREEN } else { MUTED },
                    trend(
                        ss.iter().flat_map(|s| s.speeds.iter().copied()),
                        at,
                        if peak.is_some() { GREEN } else { MUTED },
                    ),
                ))
                .child(context_cell(
                    ctx_w,
                    max.map_or("—".into(), |v| format!("{} {v:.0}%", tr(Msg::CommonPeak))),
                    max,
                )),
            );
            if expanded {
                for s in ss {
                    let k = (s.source.clone(), s.id.clone());
                    let is_selected = self.detail && self.selected.as_ref() == Some(&k);
                    let u = self.data.dedicated(s);
                    let confidence = self.confidence(s);
                    let live = (!offline && confidence == monitor::Confidence::Known)
                        .then(|| monitor::live_speed(s, at))
                        .flatten();
                    let rate = live.map_or_else(
                        || {
                            s.speeds.last().map_or("—".into(), |(_, v)| {
                                format!("{v:.1} · {}", tr(Msg::CommonPrevShort))
                            })
                        },
                        monitor::format_speed,
                    );
                    let rate_color = if live.is_some() { GREEN } else { MUTED };
                    let context = monitor::context(s);
                    let [cpu, ram] = resource_labels(u);
                    let name = session_label(s);
                    let mut child_row = raw_control(
                        format!("perf-{}-{}", s.source, s.id),
                        format!(
                            "{name} · {display_src} · {} · CPU {cpu} · RAM {ram} · {} {rate} · {} {context}",
                            confidence.label(s),tr(Msg::PerfSessionTps),
                            tr(Msg::CommonContext),
                        ),
                        is_selected,
                        c,
                        move |b, _, _| {
                            b.resource = None;
                            b.select(k.clone());
                        },
                    )
                    .aria_selected(is_selected)
                    .rounded_none()
                    .border_0()
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .bg(rgb(if is_selected { SELECTED } else { BG }))
                    .hover(move |r| r.bg(rgb(if is_selected { SELECTED } else { HOVER })))
                    .h(px(density::PERF_ROW_H))
                    .px(px(pad_x))
                    .gap(px(8.))
                    .child(provider_icon::performance_session_cell(s, name));
                    if show_status_col {
                        let phase = s.phase();
                        let p_color = if confidence == monitor::Confidence::Known {
                            tone(phase)
                        } else {
                            SUB
                        };
                        let model = provider_icon::session_model(s).map(str::to_owned);
                        child_row = child_row.child(
                            row()
                                .w(status_col_w)
                                .flex_none()
                                .gap(px(6.))
                                .min_w_0()
                                .child(dot(p_color))
                                .child(txt(confidence.label(s), 11.5, p_color).min_w_0().truncate())
                                .when_some(model, |cell, m| {
                                    cell.child(mono(m, 10.5, DIM).flex_1().min_w_0().truncate())
                                }),
                        );
                    }
                    list = list.child(
                        child_row
                            .children(resource_cells(u, [cpu, ram], [cpu_w, ram_w], at))
                            .child(metric_cell(
                                tps_w,
                                rate,
                                rate_color,
                                trend(s.speeds.iter().copied(), at, rate_color),
                            ))
                            .child(context_cell(ctx_w, context, monitor::percent(s))),
                    );
                }
            }
        }
        let mut layout = row().items_stretch().gap_0().flex_1().min_h_0();
        if !compact || res.is_none() {
            layout = layout.child(
                col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(heading)
                    .child(scroll(
                        "resource-list",
                        list.child(
                            txt(tr(Msg::PerfSubtitle), 11., MUTED)
                                .px(px(pad_x))
                                .mt(px(8.))
                                .pb(px(10.))
                                .flex_none(),
                        ),
                    )),
            );
        }
        if let Some(r) = res {
            let side = scroll(
                "resource-chart",
                scroll_content()
                    .child(
                        row()
                            .child(title(display_resource_name(&r.name).into_owned()).flex_1())
                            .child(button(
                                "close-resource",
                                tr(Msg::CommonClose),
                                false,
                                c,
                                |b, _, _| b.resource = None,
                            )),
                    )
                    .child(
                        txt(tr(Msg::PerfMetricScope), 11.5, SUB)
                            .w_full()
                            .whitespace_normal(),
                    )
                    .child(resource_charts(r)),
            );
            layout = layout.child(if compact {
                side
            } else {
                side.max_w(px(320.)).border_l_1().border_color(rgb(LINE))
            });
        }
        p = p.child(layout);
        p
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_RUNNING_ONLY, Locale, filter_performance, filtered_scope_label,
        should_keep_resource, should_keep_selected_session, source_count_label,
    };
    use crate::feed::FeedSnapshot;
    use aitm::{AgentState, Phase, Resource, Run, Session, Snapshot};
    use std::collections::BTreeMap;

    fn run_session(source: &str, id: &str, title: &str, phase: Phase, connected: bool) -> Session {
        let mut runs = BTreeMap::new();
        runs.insert(
            "r1".into(),
            Run {
                request: "req-1".into(),
                phase,
                at: 1_000,
                ..Run::default()
            },
        );
        Session {
            source: source.into(),
            id: id.into(),
            title: Some(title.into()),
            runs,
            observers: BTreeMap::from([("fixture".into(), connected)]),
            observed: BTreeMap::from([("fixture".into(), 1)]),
            ..Session::default()
        }
    }

    #[test]
    fn parent_speed_only_includes_fresh_live_samples() {
        let mut s = run_session("Codex", "one", "Sample", Phase::Generating, true);
        s.since = 1_000;
        s.runs.get_mut("r1").unwrap().samples.push(aitm::Sample {
            at: 10_000,
            tokens: 86,
            estimated: true,
            call: "c".into(),
        });
        let rows = [&s];
        assert_eq!(super::peak_speed(&rows, 9_999), None);
        assert_eq!(super::peak_speed(&rows, 10_000), Some((17.2, true)));
        assert_eq!(super::peak_speed(&rows, 14_999), Some((17.2, true)));
        assert_eq!(super::peak_speed(&rows, 15_000), None);
    }

    fn state_session(
        source: &str,
        id: &str,
        title: &str,
        state: AgentState,
        connected: bool,
    ) -> Session {
        Session {
            source: source.into(),
            id: id.into(),
            title: Some(title.into()),
            agent_state: Some(state),
            observers: BTreeMap::from([("fixture".into(), connected)]),
            observed: BTreeMap::from([("fixture".into(), 1)]),
            ..Session::default()
        }
    }

    fn resource(name: &str) -> Resource {
        Resource {
            name: name.into(),
            count: 1,
            cpu: Some(4.2),
            memory: 256 * 1048576,
            history: vec![],
        }
    }

    fn snapshot_with(
        sessions: Vec<Session>,
        resources: Vec<Resource>,
        paused: Vec<String>,
    ) -> FeedSnapshot {
        FeedSnapshot::from_snapshot(Snapshot {
            sessions,
            resources,
            paused,
            ..Snapshot::default()
        })
    }

    #[test]
    fn filter_off_returns_all_sources_and_sessions_in_expected_order() {
        let mut high_ctx = run_session("Hermes", "h1", "Gather docs", Phase::Tool, true);
        high_ctx.runs.get_mut("r1").unwrap().context = Some(84);
        high_ctx.runs.get_mut("r1").unwrap().limit = Some(100);

        let codex_run = run_session("Codex", "c1", "Test hardening", Phase::Generating, true);
        let codex_done = state_session("Codex", "c2", "Old audit", AgentState::Done, true);
        let waiting = run_session("Claude Code", "w1", "Fix login", Phase::Waiting, true);
        let mut unread = run_session("Gemini", "u1", "Draft doc", Phase::Ready, true);
        unread.results.insert("res-1".into(), false);
        let lost = run_session("Grok", "l1", "Competitor scan", Phase::Generating, false);

        let data = snapshot_with(
            vec![codex_run, codex_done, high_ctx, waiting, unread, lost],
            vec![resource("Chrome 전체"), resource("Codex")],
            vec![],
        );

        let result = filter_performance(&data, "", false, false, Locale::Ko);
        assert_eq!(result.total_sessions, 6);
        assert_eq!(result.running_sessions, 2);
        assert_eq!(result.shown_sessions, 6);
        assert_eq!(result.context_warnings, 1);
        let names: Vec<&str> = result.sources.iter().map(|g| g.source).collect();
        assert_eq!(
            names,
            vec![
                "Hermes",
                "Claude Code",
                "Codex",
                "Gemini",
                "Grok",
                "Chrome 전체"
            ]
        );
        let codex = result.sources.iter().find(|g| g.source == "Codex").unwrap();
        let codex_ids: Vec<&str> = codex.sessions.iter().map(|s| s.id.as_str()).collect();
        assert_eq!(codex_ids, vec!["c1", "c2"]);
        assert_eq!(codex.total_in_source, 2);
    }

    #[test]
    fn filter_on_keeps_strictly_running_sessions_and_excludes_all_other_categories() {
        let active = run_session("Alpha", "a1", "Active task", Phase::Active, true);
        let submitted = run_session("Alpha", "a2", "Submitted task", Phase::Submitted, true);
        let generating = run_session("Codex", "c1", "Generating task", Phase::Generating, true);
        let tool = run_session("Hermes", "h1", "Running tool", Phase::Tool, true);

        // Non-running categories:
        let waiting = run_session("Codex", "c2", "Waiting approval", Phase::Waiting, true);
        let blocked = state_session("Codex", "c3", "Blocked work", AgentState::Blocked, true);
        let mut unread_ready = run_session("Gemini", "g1", "Unread result", Phase::Ready, true);
        unread_ready.results.insert("reply".into(), false);
        let mut unread_running =
            run_session("Codex", "c4", "Unread overrides", Phase::Generating, true);
        unread_running.results.insert("reply".into(), false);
        let issue_lost = run_session("Grok", "k1", "Lost connection", Phase::Generating, false);
        let issue_failed = run_session("Grok", "k2", "Failed run", Phase::Failed, true);
        let idle_done = state_session("Claude", "cl1", "Completed work", AgentState::Done, true);
        let idle_inactive = run_session("Claude", "cl2", "Inactive", Phase::Inactive, true);
        let paused_running =
            run_session("PausedSrc", "p1", "Paused active", Phase::Generating, true);

        let data = snapshot_with(
            vec![
                active,
                submitted,
                generating,
                tool,
                waiting,
                blocked,
                unread_ready,
                unread_running,
                issue_lost,
                issue_failed,
                idle_done,
                idle_inactive,
                paused_running,
            ],
            vec![
                resource("Chrome 전체"),
                resource("Codex"),
                resource("PausedSrc"),
            ],
            vec!["PausedSrc".into()],
        );

        let result = filter_performance(&data, "", true, false, Locale::Ko);
        assert_eq!(result.total_sessions, 13);
        assert_eq!(result.running_sessions, 4);
        assert_eq!(result.shown_sessions, 4);

        let source_names: Vec<&str> = result.sources.iter().map(|g| g.source).collect();
        assert_eq!(source_names, vec!["Alpha", "Codex", "Hermes"]);

        let codex = result.sources.iter().find(|g| g.source == "Codex").unwrap();
        assert_eq!(codex.total_in_source, 4);
        assert_eq!(
            codex
                .sessions
                .iter()
                .map(|s| s.id.as_str())
                .collect::<Vec<_>>(),
            vec!["c1"]
        );

        #[cfg(target_os = "macos")]
        {
            let top_bar_running = crate::top_bar::live_count(&data, false);
            assert_eq!(result.running_sessions, top_bar_running);
        }
    }

    #[test]
    fn zero_running_sessions_returns_empty_list_and_preserves_total_count() {
        let waiting = run_session("Claude Code", "w1", "Needs input", Phase::Waiting, true);
        let done = state_session("Codex", "d1", "Finished", AgentState::Done, true);
        let data = snapshot_with(
            vec![waiting, done],
            vec![resource("Chrome 전체"), resource("Antigravity")],
            vec![],
        );

        let filtered = filter_performance(&data, "", true, false, Locale::En);
        assert!(filtered.sources.is_empty());
        assert_eq!(filtered.total_sessions, 2);
        assert_eq!(filtered.running_sessions, 0);
        assert_eq!(filtered.shown_sessions, 0);
        assert_eq!(filtered.context_warnings, 0);
    }

    #[test]
    fn offline_collector_treats_zero_sessions_as_running() {
        let running = run_session("Codex", "c1", "Cached active", Phase::Generating, true);
        let data = snapshot_with(vec![running], vec![resource("Codex")], vec![]);

        let filtered = filter_performance(&data, "", true, true, Locale::Ko);
        assert!(filtered.sources.is_empty());
        assert_eq!(filtered.total_sessions, 1);
        assert_eq!(filtered.running_sessions, 0);
        assert_eq!(filtered.shown_sessions, 0);
    }

    #[test]
    fn search_and_context_warnings_interact_cleanly_with_running_filter() {
        let mut waiting_warn = run_session("Claude Code", "w1", "OAuth fix", Phase::Waiting, true);
        waiting_warn.runs.get_mut("r1").unwrap().context = Some(90);
        waiting_warn.runs.get_mut("r1").unwrap().limit = Some(100);

        let codex_a = run_session("Codex", "c1", "Migration review", Phase::Generating, true);
        let codex_b = run_session("Codex", "c2", "Test hardening", Phase::Tool, true);
        let codex_idle = state_session("Codex", "c3", "Migration legacy", AgentState::Done, true);

        let data = snapshot_with(
            vec![waiting_warn, codex_a, codex_b, codex_idle],
            vec![resource("Codex"), resource("Chrome 전체")],
            vec![],
        );

        // Waiting session triggers context warning when filter is OFF, but not when ON.
        let all = filter_performance(&data, "", false, false, Locale::En);
        assert_eq!(all.context_warnings, 1);

        let running_all = filter_performance(&data, "", true, false, Locale::En);
        assert_eq!(running_all.context_warnings, 0);
        assert_eq!(running_all.running_sessions, 2);

        // Searching "migration" under Running-only matches only the running Migration session.
        let by_session = filter_performance(&data, "migration", true, false, Locale::En);
        assert_eq!(by_session.sources.len(), 1);
        assert_eq!(by_session.shown_sessions, 1);
        assert_eq!(by_session.sources[0].sessions[0].id, "c1");

        // Searching "oauth" (a waiting session) under Running-only yields empty results.
        let by_waiting = filter_performance(&data, "oauth", true, false, Locale::En);
        assert!(by_waiting.sources.is_empty());
        assert_eq!(by_waiting.running_sessions, 2);
        assert_eq!(by_waiting.shown_sessions, 0);

        // Searching "codex" under Running-only returns Codex with strictly its 2 running sessions.
        let by_source = filter_performance(&data, "codex", true, false, Locale::En);
        assert_eq!(by_source.sources.len(), 1);
        assert_eq!(by_source.sources[0].sessions.len(), 2);
        assert_eq!(by_source.sources[0].total_in_source, 3);
    }

    #[test]
    fn selection_reconciliation_clears_filtered_out_resources_and_sessions() {
        let running = run_session("Codex", "c1", "Active work", Phase::Generating, true);
        let waiting = run_session("Claude Code", "w1", "Waiting work", Phase::Waiting, true);
        let data = snapshot_with(
            vec![running, waiting],
            vec![resource("Codex"), resource("Chrome 전체")],
            vec![],
        );

        let filtered = filter_performance(&data, "", true, false, Locale::Ko);
        assert!(should_keep_resource(Some("Codex"), &filtered.sources));
        assert!(!should_keep_resource(
            Some("Chrome 전체"),
            &filtered.sources
        ));
        assert!(!should_keep_resource(None, &filtered.sources));

        let codex_sess = data.get_session("Codex", "c1");
        let waiting_sess = data.get_session("Claude Code", "w1");
        assert!(should_keep_selected_session(codex_sess, &data, true, false));
        assert!(!should_keep_selected_session(
            waiting_sess,
            &data,
            true,
            false
        ));
        assert!(should_keep_selected_session(
            waiting_sess,
            &data,
            false,
            false
        ));
        assert!(!should_keep_selected_session(codex_sess, &data, true, true));
    }

    #[test]
    fn bilingual_scope_and_source_count_labels_format_cleanly() {
        assert_eq!(
            filtered_scope_label(false, 9, 4, 9, false, Locale::Ko),
            None
        );
        assert_eq!(
            filtered_scope_label(true, 4, 4, 9, false, Locale::Ko).as_deref(),
            Some("실행 중 4 / 전체 9")
        );
        assert_eq!(
            filtered_scope_label(true, 2, 4, 9, true, Locale::Ko).as_deref(),
            Some("표시 2 · 실행 중 4 / 전체 9")
        );
        assert_eq!(
            filtered_scope_label(true, 4, 4, 9, false, Locale::En).as_deref(),
            Some("4 running of 9")
        );
        assert_eq!(
            filtered_scope_label(true, 2, 4, 9, true, Locale::En).as_deref(),
            Some("Showing 2 · 4 running of 9")
        );

        assert_eq!(source_count_label("Codex", 2, 2, true), "Codex  ·  2");
        assert_eq!(source_count_label("Codex", 1, 3, true), "Codex  ·  1 / 3");
        assert_eq!(source_count_label("Codex", 1, 3, false), "Codex  ·  1");
    }

    #[test]
    fn default_filter_starts_on_running_and_toggles_cleanly_to_all() {
        const { assert!(DEFAULT_RUNNING_ONLY) };

        let running = run_session("Codex", "c1", "Active task", Phase::Generating, true);
        let waiting = run_session("Claude Code", "w1", "Waiting task", Phase::Waiting, true);
        let done = state_session("Gemini", "g1", "Done task", AgentState::Done, true);
        let data = snapshot_with(
            vec![running, waiting, done],
            vec![resource("Codex"), resource("Chrome 전체")],
            vec![],
        );

        let default_view = filter_performance(&data, "", DEFAULT_RUNNING_ONLY, false, Locale::En);
        assert_eq!(default_view.total_sessions, 3);
        assert_eq!(default_view.running_sessions, 1);
        assert_eq!(default_view.shown_sessions, 1);
        assert_eq!(
            default_view
                .sources
                .iter()
                .map(|g| g.source)
                .collect::<Vec<_>>(),
            vec!["Codex"]
        );

        let all_view = filter_performance(&data, "", false, false, Locale::En);
        assert_eq!(all_view.total_sessions, 3);
        assert_eq!(all_view.running_sessions, 1);
        assert_eq!(all_view.shown_sessions, 3);
        assert_eq!(all_view.sources.len(), 4);
    }
}
