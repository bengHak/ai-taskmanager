use super::*;

const INPUT_COLOR: u32 = 0x81adf5;
const OUTPUT_COLOR: u32 = 0xbaabec;
const FREE: u32 = 0x36383d;

fn metric(label: &'static str, value: String) -> Div {
    col()
        .flex_1()
        .min_w(px(85.))
        .gap(px(3.))
        .child(txt(label, 11.5, SUB))
        .child(mono(value, 17., TEXT).font_weight(FontWeight::MEDIUM))
}

impl Board {
    pub(super) fn performance_card(&self, s: &Session) -> Div {
        let online = self.status.is_none()
            && self.confidence(s) == monitor::Confidence::Known
            && s.connected();
        let at = now();
        let rate = online
            .then(|| {
                s.tps(at)
                    .map(|(v, est)| (v, est, tr(Msg::DetailTelemetryReceiveWindow5s).to_owned()))
                    .or_else(|| {
                        monitor::local_rate(s, at).map(|(v, ms)| {
                            (
                                v,
                                true,
                                format!(
                                    "{} · {}",
                                    tr(Msg::DetailTelemetryOutputWindow),
                                    elapsed(ms)
                                ),
                            )
                        })
                    })
            })
            .flatten();
        let observed = rate.or_else(|| {
            s.speeds.last().map(|(stamp, v)| {
                (
                    *v,
                    false,
                    format!("{} {}", tr(Msg::DetailTelemetryLastRecorded), clock(*stamp)),
                )
            })
        });
        let counters = local::token_counters(s);
        let model = provider_icon::session_model(s).unwrap_or_else(|| source_label(s));
        let quotas = local::quota_rows(s);
        let has_metrics = observed.is_some()
            || !counters.is_empty()
            || monitor::percent(s).is_some()
            || s.runs.values().any(|r| {
                r.rates
                    .values()
                    .any(|v| v.engine.is_some() || v.completed.is_some())
            })
            || !quotas.is_empty();
        let mut card = card().child(
            row()
                .flex_wrap()
                .justify_between()
                .child(
                    row()
                        .min_w_0()
                        .child(provider_icon::icon_svg(provider_icon::for_session(s), 18.))
                        .child(heading(model.to_owned()).min_w_0().whitespace_normal()),
                )
                .when(has_metrics, |r| {
                    r.child(txt(tr(Msg::DetailTelemetrySessionPerf), 11., MUTED))
                }),
        );
        let mut metrics = row().gap(px(10.)).flex_wrap();
        if let Some((v, est, caption)) = observed.as_ref() {
            metrics = metrics.child(
                metric(
                    tr(Msg::DetailTelemetrySpeed),
                    format!("{}{v:.1} tok/s", if *est { "≈" } else { "" }),
                )
                .id("session-rate")
                .tooltip(tip(caption.clone())),
            );
        }
        let output = counters
            .iter()
            .find(|(label, _)| *label == tr(Msg::CommonOutput))
            .map(|(_, n)| *n);
        if let Some(n) = output {
            metrics = metrics.child(
                metric(tr(Msg::CommonOutput), tokens(n))
                    .id("session-output")
                    .tooltip(tip(exact_tokens(n))),
            );
        }
        if let Some((_, n)) = counters
            .iter()
            .find(|(label, _)| *label == tr(Msg::CommonTotal))
        {
            metrics = metrics.child(metric(tr(Msg::CommonTotal), tokens(*n)));
        }
        if observed.is_some() || !counters.is_empty() {
            card = card.child(metrics);
        }
        // Only divide a strip between counters from the same measurement. Cache reads
        // can be a subset of input, so they never form an additional segment.
        if let Some((input, output)) = allocation(s) {
            let share = input as f64 / (input as f64 + output as f64);
            card = card.child(
                row()
                    .gap_0()
                    .h(px(6.))
                    .rounded(px(3.))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(share as f32))
                            .bg(rgb(INPUT_COLOR)),
                    )
                    .child(div().h_full().flex_1().bg(rgb(OUTPUT_COLOR))),
            );
        }
        if !counters.is_empty() {
            card = card.child(
                row().flex_wrap().gap(px(10.)).children(
                    counters
                        .iter()
                        .filter(|(label, _)| *label != tr(Msg::CommonTotal))
                        .map(|(label, n)| {
                            row()
                                .gap(px(4.))
                                .id(format!("tokens-{label}"))
                                .tooltip(tip(exact_tokens(*n)))
                                .child(dot(if *label == tr(Msg::CommonInput) {
                                    INPUT_COLOR
                                } else if *label == tr(Msg::CommonOutput) {
                                    OUTPUT_COLOR
                                } else {
                                    MUTED
                                }))
                                .child(txt(format!("{label} {}", tokens(*n)), 11., SUB))
                        }),
                ),
            );
        }
        if let Some((_, _, caption)) = observed {
            let peak = s.speeds.iter().map(|(_, v)| *v).reduce(f64::max);
            card = card.child(
                row()
                    .flex_wrap()
                    .justify_between()
                    .child(txt(caption, 11., MUTED))
                    .when_some(peak, |r, v| {
                        r.child(mono(
                            format!("{} {v:.1} tok/s", tr(Msg::CommonPeak)),
                            11.,
                            MUTED,
                        ))
                    }),
            );
        }
        if s.speeds.len() > 1 {
            card = card.child(performance::sparkline_chart(&s.speeds, INPUT_COLOR));
        }
        if online {
            for ((run, call), rate) in s.call_rates(at) {
                card = card.child(pair(
                    format!("{} {call}", tr(Msg::DetailStepsCall)),
                    format!("{rate:.1} tok/s · {run}"),
                ));
            }
        }
        for r in s.runs.values() {
            for (call, rate) in &r.rates {
                for (name, val) in [
                    (tr(Msg::DetailTelemetryEngineAvg), rate.engine),
                    (tr(Msg::DetailTelemetryResponseAvg), rate.completed),
                ] {
                    if let Some(v) = val {
                        card = card.child(pair(name, format!("{v:.1} tok/s · {call}")));
                    }
                }
            }
        }
        if !has_metrics {
            card = card.child(txt(tr(Msg::DetailTelemetryUnavailable), 12., MUTED));
        }
        card.children(quotas)
    }
}

fn allocation(s: &Session) -> Option<(u64, u64)> {
    let pair = match &s.local {
        Some(d) if d.input.is_some() || d.output.is_some() => (d.input?, d.output?),
        _ => s
            .runs
            .values()
            .filter(|r| r.input.is_some() || r.output.is_some())
            .try_fold((0u64, 0u64), |(i, o), r| {
                Some((i.checked_add(r.input?)?, o.checked_add(r.output?)?))
            })?,
    };
    (pair != (0, 0)).then_some(pair)
}

pub(super) fn context_card(s: &Session) -> Div {
    let (used, limit) = local::context_tokens(s);
    let limit = limit.filter(|n| *n > 0);
    let mut card = card().child(
        row()
            .flex_wrap()
            .justify_between()
            .child(heading(tr(Msg::DetailTelemetryCtxWindow)))
            .when_some(used.zip(limit), |r, (u, l)| {
                r.child(
                    mono(format!("{} / {}", tokens(u), tokens(l)), 12., SUB)
                        .id("context-counts")
                        .tooltip(tip(format!("{} / {}", exact_tokens(u), exact_tokens(l)))),
                )
            }),
    );
    if let Some((u, l)) = used.zip(limit) {
        let pct = u as f64 / l as f64 * 100.;
        let filled = ((2. * pct).round() as usize).min(200);
        let mut grid = col().flex_1().max_w(px(330.)).gap(px(3.));
        for y in 0..10 {
            grid = grid.child(row().gap(px(3.)).children((0..20).map(|x| {
                div()
                    .flex_1()
                    .h(px(10.))
                    .rounded(px(2.))
                    .bg(rgb(if y * 20 + x < filled {
                        INPUT_COLOR
                    } else {
                        FREE
                    }))
            })));
        }
        card = card.child(
            row().gap(px(15.)).child(grid).child(
                col()
                    .gap(px(6.))
                    .child(
                        row()
                            .gap(px(5.))
                            .child(dot(INPUT_COLOR))
                            .child(txt(tr(Msg::DetailTelemetryUsed), 11., SUB))
                            .child(mono(format!("{pct:.0}%"), 11., TEXT)),
                    )
                    .child(
                        row()
                            .gap(px(5.))
                            .child(dot(FREE))
                            .child(txt(tr(Msg::DetailTelemetryFree), 11., SUB))
                            .child(mono(tokens(l.saturating_sub(u)), 11., TEXT)),
                    ),
            ),
        );
    } else {
        let caption = match (used, limit) {
            (Some(u), _) => format!(
                "{} tok · {}",
                tokens(u),
                tr(Msg::DetailTelemetryLimitUnavailable)
            ),
            (_, Some(l)) => format!(
                "{} {} tok · {}",
                tr(Msg::DetailTelemetryLimit),
                tokens(l),
                tr(Msg::DetailTelemetryUsageUnavailable)
            ),
            _ => tr(Msg::DetailTelemetryCtxUnavailable).into(),
        };
        card = card.child(txt(caption, 12., MUTED));
    }
    card
}

#[cfg(test)]
mod tests {
    use super::{Session, allocation, local};

    #[test]
    fn partial_counters_do_not_produce_an_allocation_or_cross_source_occupancy() {
        let mut s = Session {
            local: Some(aitm::telemetry::LocalDetails {
                limit: Some(2000),
                output: Some(70),
                ..Default::default()
            }),
            ..Default::default()
        };
        let run = s.runs.entry("a".into()).or_default();
        run.context = Some(500);
        run.input = Some(200);
        assert_eq!(local::context_tokens(&s), (Some(500), None));
        assert_eq!(allocation(&s), None);
        s.local = None;
        assert_eq!(allocation(&s), None);
        s.runs.get_mut("a").unwrap().output = Some(50);
        assert_eq!(allocation(&s), Some((200, 50)));
    }
}
