use super::*;

enum Plot {
    Bars,
    Line { gap_ms: i64 },
}

pub fn rate_chart(values: &[(i64, f64)], color: u32) -> Div {
    chart(values, color, "tok/s", Plot::Bars)
}

pub fn sparkline_chart(values: &[(i64, f64)], color: u32) -> Div {
    let Some(&(start, _)) = values.first() else {
        return div().h(px(16.));
    };
    let (end, _) = *values.last().unwrap();
    let max = values.iter().map(|(_, v)| *v).fold(0., f64::max).max(0.001);
    let values = values.to_vec();
    let gap_ms: i64 = 5_000;
    div().w_full().h(px(58.)).child(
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

fn chart(values: &[(i64, f64)], color: u32, unit: &str, plot: Plot) -> Div {
    let Some(&(start, _)) = values.first() else {
        return txt(t("측정값 없음", "No readings"), 12., MUTED);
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
            let Plot::Line { gap_ms } = plot else {
                paint_bars(&values, (start, end), bounds, max, color, w);
                return;
            };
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
                        format!(
                            "{}{last:.1} {unit}",
                            if color == MUTED {
                                t("마지막 ", "Last ")
                            } else {
                                ""
                            }
                        ),
                        14.,
                        color,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                )
                .child(div().flex_1())
                .child(mono(format!("{} {max:.1}", t("최대", "Peak")), 11., MUTED)),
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
        .child(chart(
            &r.history
                .iter()
                .map(|(t, v, _)| (*t, *v as f64))
                .collect::<Vec<_>>(),
            GREEN,
            "%",
            Plot::Line { gap_ms: 5000 },
        ))
        .child(section("RAM"))
        .child(chart(
            &r.history
                .iter()
                .map(|(t, _, v)| (*t, *v as f64 / 1048576.))
                .collect::<Vec<_>>(),
            VIOLET,
            "MiB",
            Plot::Line { gap_ms: 5000 },
        ))
}

fn metric_label(value: impl Into<SharedString>, color: u32) -> Div {
    txt(value, 12., color).w_full().text_right().truncate()
}

fn metric_cell(width: Pixels, value: String, color: u32, chart: Option<Div>) -> Div {
    col()
        .w(width)
        .flex_none()
        .gap(px(2.))
        .child(metric_label(value, color))
        .child(div().w_full().h(px(19.)).children(chart))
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
    column: Pixels,
    at: i64,
) -> [Div; 2] {
    let history = usage.into_iter().flat_map(|r| &r.history);
    [
        metric_cell(
            column,
            cpu,
            SUB,
            trend(
                history.clone().map(|&(t, cpu, _)| (t, f64::from(cpu))),
                at,
                GREEN,
            ),
        ),
        metric_cell(
            column,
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
                .h(px(5.))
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

impl Board {
    pub(super) fn performance(&self, compact: bool, c: &Context<Self>) -> Div {
        let mut p = panel().flex_1().child(
            row()
                .h(px(54.))
                .px(px(20.))
                .gap(px(10.))
                .bg(rgb(SURFACE_DIM))
                .border_b_1()
                .border_color(rgb(BORDER_SUBTLE))
                .child(icon_badge("gauge", ACCENT, 28., 15.))
                .child(title(t("소스와 세션 성능", "Source & Session Performance"))),
        );
        let resource_map: std::collections::HashMap<&str, &Resource> = self
            .data
            .resources
            .iter()
            .map(|r| (r.name.as_str(), r))
            .collect();
        let res = self
            .resource
            .as_deref()
            .and_then(|id| resource_map.get(id).copied());
        let query = self.query(c);
        let mut by_source: BTreeMap<&str, Vec<&Session>> = BTreeMap::new();
        for r in &self.data.resources {
            by_source.entry(r.name.as_str()).or_default();
        }
        for s in self.data.sessions.iter() {
            by_source
                .entry(s.source.as_str())
                .or_default()
                .push(s.as_ref());
        }
        let mut sources: Vec<_> = by_source
            .into_iter()
            .filter_map(|(src, mut sessions)| {
                let display_src = display_resource_name(src);
                let source_matches = aitm::contains_lowercase(src, &query)
                    || aitm::contains_lowercase(&display_src, &query);
                if !source_matches {
                    sessions.retain(|s| s.matches_search(&query));
                }
                (source_matches || !sessions.is_empty()).then_some((src, sessions))
            })
            .collect();
        sources.sort_by_cached_key(|(src, sessions)| {
            (
                !sessions.iter().any(|s| {
                    s.connected()
                        && !s.phase().ended()
                        && monitor::percent(s).is_some_and(|v| v >= 80.)
                }),
                !sessions.iter().any(|s| s.connected() && !s.phase().ended()),
                sessions.is_empty(),
                *src,
            )
        });
        let mut list = scroll_content().child(
            row()
                .flex_wrap()
                .py(px(6.))
                .child(txt(
                    format!(
                        "CPU {:.1}%   ·   RAM {:.1} / {:.1} GiB   ·",
                        self.data.cpu,
                        self.data.memory as f64 / 1073741824.,
                        self.data.total as f64 / 1073741824.
                    ),
                    14.,
                    TEXT,
                ))
                .child(txt(
                    {
                        let warn_count = self
                            .data
                            .sessions
                            .iter()
                            .filter(|s| {
                                s.connected()
                                    && !s.phase().ended()
                                    && monitor::percent(s).is_some_and(|v| v >= 80.)
                            })
                            .count();
                        if locale().is_en() {
                            format!("Context warning: {warn_count}")
                        } else {
                            format!("컨텍스트 주의 {warn_count}개")
                        }
                    },
                    12.,
                    AMBER,
                )),
        );
        let at = now();
        let column = px(if compact || self.detail || res.is_some() {
            100.
        } else {
            132.
        });
        list = list.child(
            table_heading()
                .px(px(8.))
                .h(px(30.))
                .flex_none()
                .child(txt(t("소스 / 세션", "Source / Session"), 12., MUTED).flex_1())
                .children(
                    [
                        "CPU",
                        "RAM",
                        t("세션 TPS", "Session TPS"),
                        t("컨텍스트", "Context"),
                    ]
                    .map(|s| metric_label(s, MUTED).w(column).flex_none()),
                ),
        );
        if sources.is_empty() {
            list = list.child(
                txt(
                    if query.is_empty() {
                        t(
                            "관측된 성능 데이터가 없습니다",
                            "No performance data observed",
                        )
                    } else {
                        t(
                            "검색과 일치하는 소스나 세션이 없습니다",
                            "No sources or sessions match your search",
                        )
                    },
                    13.,
                    SUB,
                )
                .px(px(8.))
                .py(px(12.)),
            );
        }
        for (src, ss) in sources {
            let usage = resource_map.get(src).copied();
            let display_src = display_resource_name(src).into_owned();
            let src = src.to_owned();
            let expanded = self.expanded.contains(&src);
            let toggle = src.clone();
            let show = src.clone();
            let mut r = row()
                .h(px(50.))
                .flex_none()
                .px(px(8.))
                .border_b_1()
                .border_color(rgb(LINE))
                .bg(rgb(if expanded { SELECTED } else { SURFACE }));
            if ss.is_empty() {
                r = r.child(div().w(px(24.)).flex_none());
            } else {
                r = r.child(
                    control(
                        format!("expand-{src}"),
                        if locale().is_en() {
                            format!("Expand {display_src}")
                        } else {
                            format!("{src} 펼치기")
                        },
                        false,
                        c,
                        move |b, _, _| {
                            if !b.expanded.remove(&toggle) {
                                b.expanded.insert(toggle.clone());
                            }
                        },
                    )
                    .aria_expanded(expanded)
                    .w(px(24.))
                    .justify_center()
                    .child(glyph(
                        if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        SUB,
                        13.,
                    )),
                );
            }
            r = r.child(
                control(
                    format!("usage-{src}"),
                    display_src.clone(),
                    false,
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
                .border_0()
                .bg(gpui::transparent_black())
                .px(px(6.))
                .flex_1()
                .child(txt(format!("{display_src}  ·  {}", ss.len()), 13., TEXT).truncate())
                .when(usage.is_some(), |r| {
                    r.child(glyph("chart-no-axes-combined", MUTED, 13.))
                }),
            );
            let max = ss
                .iter()
                .filter(|s| s.connected() && !s.phase().ended())
                .filter_map(|s| monitor::percent(s))
                .reduce(f64::max);
            let peak = ss
                .iter()
                .filter_map(|s| monitor::live_speed(s, at))
                .max_by(|a, b| a.0.total_cmp(&b.0));
            list = list.child(
                r.children(resource_cells(usage, resource_labels(usage), column, at))
                    .child(metric_cell(
                        column,
                        peak.map_or("—".into(), |rate| {
                            format!("{} {}", t("최대", "Peak"), monitor::format_speed(rate))
                        }),
                        if peak.is_some() { GREEN } else { MUTED },
                        trend(
                            ss.iter().flat_map(|s| s.speeds.iter().copied()),
                            at,
                            if peak.is_some() { GREEN } else { MUTED },
                        ),
                    ))
                    .child(context_cell(
                        column,
                        max.map_or("—".into(), |v| format!("{} {v:.0}%", t("최대", "Peak"))),
                        max,
                    )),
            );
            if expanded {
                for s in ss {
                    let k = (s.source.clone(), s.id.clone());
                    let u = self.data.dedicated(s);
                    let live = monitor::live_speed(s, at);
                    let rate = live.map_or_else(
                        || {
                            s.speeds.last().map_or("—".into(), |(_, v)| {
                                format!("{v:.1} · {}", t("이전", "prev"))
                            })
                        },
                        monitor::format_speed,
                    );
                    let rate_color = if live.is_some() { GREEN } else { MUTED };
                    let context = monitor::context(s);
                    let [cpu, ram] = resource_labels(u);
                    let name = session_label(s);
                    list = list.child(
                        control(
                            format!("perf-{}-{}", s.source, s.id),
                            format!(
                                "{name} · CPU {cpu} · RAM {ram} · {} {rate} · {} {context}",
                                t("세션 TPS", "Session TPS"),
                                t("컨텍스트", "Context"),
                            ),
                            false,
                            c,
                            move |b, _, _| {
                                b.resource = None;
                                b.select(k.clone());
                            },
                        )
                        .rounded_none()
                        .border_0()
                        .border_b_1()
                        .h(px(46.))
                        .px(px(8.))
                        .child(txt(name, 13., TEXT).pl(px(23.)).flex_1().truncate())
                        .children(resource_cells(u, [cpu, ram], column, at))
                        .child(metric_cell(
                            column,
                            rate,
                            rate_color,
                            trend(s.speeds.iter().copied(), at, rate_color),
                        ))
                        .child(context_cell(
                            column,
                            context,
                            monitor::percent(s),
                        )),
                    );
                }
            }
        }
        let mut layout = row().items_stretch().flex_1().min_h_0();
        if !compact || res.is_none() {
            layout = layout.child(scroll(
                "resource-list",
                list.child(
                    txt(
                        t(
                            "최근 5분 · 소스 TPS는 세션 최고값 · 공유 프로세스는 소스에서 한 번 집계",
                            "Last 5m · Source TPS shows session peak · Shared processes counted once per source",
                        ),
                        12.,
                        MUTED,
                    )
                    .mt(px(12.))
                    .pb(px(12.))
                    .flex_none(),
                ),
            ));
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
                                t("닫기", "Close"),
                                false,
                                c,
                                |b, _, _| b.resource = None,
                            )),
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
