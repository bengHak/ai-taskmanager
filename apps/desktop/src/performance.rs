use super::*;

enum Plot {
    Bars,
    Line { gap_ms: i64 },
}

pub fn rate_chart(values: &[(i64, f64)], color: u32) -> Div {
    chart(values, color, "tok/s", Plot::Bars)
}

fn paint_bars(values: &[(i64, f64)], bounds: Bounds<Pixels>, max: f64, color: u32, w: &mut Window) {
    let width = f32::from(bounds.size.width);
    if width <= 0. || max <= 0. {
        return;
    }
    let columns = ((width / 5.).floor() as usize).clamp(1, 256);
    let column_width = width / columns as f32;
    let bar_width = px((column_width - 1.5).max(column_width * 0.7));
    let start = values[0].0;
    let span = values[values.len() - 1].0 - start;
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
        return txt("측정값 없음", 12., MUTED);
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
                paint_bars(&values, bounds, max, color, w);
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
        .p(px(10.))
        .bg(rgb(BG))
        .rounded(px(8.))
        .child(
            row()
                .child(txt(
                    format!(
                        "{}{last:.1} {unit}",
                        if color == MUTED { "마지막 " } else { "" }
                    ),
                    14.,
                    color,
                ))
                .child(div().flex_1())
                .child(txt(format!("최대 {max:.1}"), 11., SUB)),
        )
        .child(
            row()
                .flex_none()
                .child(
                    col()
                        .w(px(40.))
                        .h(px(65.))
                        .justify_between()
                        .children([max, max / 2., 0.].map(|n| txt(format!("{n:.1}"), 10., MUTED))),
                )
                .child(div().flex_1().min_w_0().child(drawing)),
        )
        .child(
            row()
                .child(txt(clock(start), 10., MUTED))
                .child(div().flex_1())
                .child(txt(clock(end), 10., MUTED)),
        )
}
pub fn resource_charts(r: &Resource) -> Div {
    col()
        .gap(px(7.))
        .child(section(format!("CPU · {}", r.name)))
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
impl Board {
    pub(super) fn performance(&self, compact: bool, c: &Context<Self>) -> Div {
        let mut p = panel()
            .flex_1()
            .child(
                row()
                    .h(px(51.))
                    .px(px(18.))
                    .child(glyph("activity", GREEN, 18.))
                    .child(title("소스와 세션 성능")),
            )
            .child(line());
        let res = self
            .resource
            .as_ref()
            .and_then(|id| self.data.resources.iter().find(|r| r.name == *id));
        let sources: BTreeSet<_> = self
            .data
            .sessions
            .iter()
            .map(|s| &s.source)
            .chain(self.data.resources.iter().map(|r| &r.name))
            .collect();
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
                    format!(
                        "컨텍스트 주의 {}개",
                        self.data
                            .sessions
                            .iter()
                            .filter(|s| s.connected()
                                && !s.phase().ended()
                                && monitor::percent(s).is_some_and(|v| v >= 80.))
                            .count()
                    ),
                    12.,
                    AMBER,
                )),
        );
        let numeric =
            |value: String, color| txt(value, 12., color).w(px(85.)).text_right().flex_none();
        list = list.child(
            row()
                .px(px(8.))
                .h(px(30.))
                .flex_none()
                .child(txt("소스 / 세션", 12., MUTED).flex_1())
                .children(["CPU", "RAM", "세션 TPS", "컨텍스트"].map(|s| numeric(s.into(), MUTED))),
        );
        for src in sources {
            let ss: Vec<_> = self
                .data
                .sessions
                .iter()
                .filter(|s| s.source == *src)
                .collect();
            let usage = self.data.resources.iter().find(|r| r.name == *src);
            let src = src.clone();
            let expanded = self.expanded.contains(&src);
            let toggle = src.clone();
            let show = src.clone();
            let mut r = row()
                .h(px(40.))
                .flex_none()
                .px(px(6.))
                .rounded(px(7.))
                .bg(rgb(RAISED));
            if ss.is_empty() {
                r = r.child(div().w(px(24.)).flex_none());
            } else {
                r = r.child(
                    control(
                        format!("expand-{src}"),
                        format!("{src} 펼치기"),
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
                    src.clone(),
                    false,
                    c,
                    move |b, _, _| {
                        if b.data.resources.iter().any(|r| r.name == show) {
                            b.resource = Some(show.clone());
                        } else if !b.expanded.remove(&show) {
                            b.expanded.insert(show.clone());
                        }
                    },
                )
                .border_0()
                .bg(rgb(RAISED))
                .flex_1()
                .child(txt(format!("{src}  ·  {}", ss.len()), 13., TEXT).truncate())
                .when(usage.is_some(), |r| {
                    r.child(glyph("chart-no-axes-combined", MUTED, 13.))
                }),
            );
            let max = ss
                .iter()
                .filter(|s| s.connected() && !s.phase().ended())
                .filter_map(|s| monitor::percent(s))
                .reduce(f64::max);
            list = list.child(
                r.child(numeric(
                    usage
                        .and_then(|r| r.cpu)
                        .map_or("—".into(), |v| format!("{v:.1}%")),
                    SUB,
                ))
                .child(numeric(
                    usage.map_or("—".into(), |r| format!("{} MiB", r.memory / 1048576)),
                    SUB,
                ))
                .child(numeric("—".into(), MUTED))
                .child(numeric(
                    max.map_or("—".into(), |v| {
                        format!("{} {v:.0}%", if v >= 80. { "!" } else { "최대" })
                    }),
                    if max.is_some_and(|v| v >= 80.) {
                        AMBER
                    } else {
                        SUB
                    },
                )),
            );
            if expanded {
                for s in ss {
                    let k = (s.source.clone(), s.id.clone());
                    let u = self.data.dedicated(s);
                    list = list.child(
                        control(
                            format!("perf-{}-{}", s.source, s.id),
                            s.name().to_owned(),
                            false,
                            c,
                            move |b, _, _| b.select(k.clone()),
                        )
                        .rounded_none()
                        .border_0()
                        .border_b_1()
                        .h(px(36.))
                        .px(px(8.))
                        .child(
                            txt(s.name().to_owned(), 13., TEXT)
                                .pl(px(23.))
                                .flex_1()
                                .truncate(),
                        )
                        .child(numeric(
                            u.and_then(|r| r.cpu)
                                .map_or("—".into(), |v| format!("{v:.1}%")),
                            SUB,
                        ))
                        .child(numeric(
                            u.map_or("—".into(), |r| format!("{} MiB", r.memory / 1048576)),
                            SUB,
                        ))
                        .child(numeric(
                            monitor::speed(s),
                            if monitor::speed(s) == "—" || !s.connected() {
                                MUTED
                            } else {
                                GREEN
                            },
                        ))
                        .child(numeric(
                            if monitor::percent(s).is_some_and(|n| n >= 80.) {
                                format!("! {}", monitor::context(s))
                            } else {
                                monitor::context(s)
                            },
                            if monitor::percent(s).is_some_and(|n| n >= 80.) {
                                AMBER
                            } else {
                                SUB
                            },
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
                        "TPS는 세션별 측정 · 공유 프로세스는 소스에서 한 번 집계",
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
                    .child(row().child(title(r.name.clone()).flex_1()).child(button(
                        "close-resource",
                        "닫기",
                        false,
                        c,
                        |b, _, _| b.resource = None,
                    )))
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
