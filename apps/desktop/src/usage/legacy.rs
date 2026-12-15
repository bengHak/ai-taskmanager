use crate::*;
use aitm::usage::{Amounts, Page as ReportPage, Query, Status};

#[derive(Default)]
pub(crate) struct View {
    local: aitm::usage::Collector,
    client: Option<String>,
    pub page: usize,
    force: bool,
    requested: Option<(Query, Instant)>,
    report: Option<(Query, ReportPage)>,
    error: bool,
    task: Option<Task<()>>,
}

impl Board {
    fn fetch_usage(&mut self, query: &Query, c: &mut Context<Self>) {
        let view = &mut self.usage.legacy;
        if view.task.is_some() {
            return;
        }
        let interval = if view
            .report
            .as_ref()
            .is_some_and(|(_, page)| page.status == Status::Scanning)
        {
            Duration::from_secs(1)
        } else {
            Duration::from_secs(15)
        };
        if !view.force
            && view
                .requested
                .as_ref()
                .is_some_and(|(prior, at)| prior == query && at.elapsed() < interval)
        {
            return;
        }
        view.requested = Some((query.clone(), Instant::now()));
        let request = Query {
            refresh: std::mem::take(&mut view.force),
            ..query.clone()
        };
        let local = view.local.clone();
        let query = query.clone();
        view.task = Some(c.spawn(async move |this, c| {
            let result = c
                .background_executor()
                .spawn(async move {
                    match send(Request::Usage {
                        query: request.clone(),
                    }) {
                        Ok(reply) => reply.usage,
                        // A collector from an older app can still own the user's socket.
                        Err(error) if error.to_string().contains("unknown variant `usage`") => {
                            Some(local.page(request))
                        }
                        Err(_) => None,
                    }
                })
                .await;
            let _ = this.update(c, |b, c| {
                b.usage.legacy.task = None;
                b.usage.legacy.error = result.is_none();
                if let Some(result) = result {
                    b.usage.legacy.report = Some((query, result));
                }
                c.notify();
            });
        }));
    }

    fn usage_client(&mut self, client: Option<String>, w: &mut Window, c: &mut Context<Self>) {
        self.usage.legacy.client = client;
        self.usage.legacy.page = 0;
        let placeholder = if self.usage.legacy.client.is_some() {
            tr(Msg::UsageLegacySearchSessionsModels)
        } else {
            tr(Msg::UsageLegacySearchClients)
        };
        self.usage_search.update(c, |search, c| {
            search.set_value("", w, c);
            search.set_placeholder(placeholder, w, c);
        });
    }

    pub(crate) fn legacy_usage_page(
        &mut self,
        viewport_width: f32,
        compact: bool,
        c: &mut Context<Self>,
    ) -> Div {
        let query = Query {
            client: self.usage.legacy.client.clone(),
            page: self.usage.legacy.page,
            search: self.usage_search.read(c).value().trim().to_string(),
            refresh: false,
        };
        self.fetch_usage(&query, c);
        let report = self.usage.legacy.report.as_ref().map(|(_, report)| report);
        let current = self
            .usage
            .legacy
            .report
            .as_ref()
            .filter(|(prior, _)| prior == &query)
            .map(|(_, report)| report);
        let fetching = self.usage.legacy.task.is_some() || self.usage.legacy.force;
        let scanning = report.is_some_and(|r| r.status == Status::Scanning);
        let can_refresh = !fetching
            && !scanning
            && report.is_none_or(|r| !matches!(r.status, Status::Disabled | Status::Unavailable));
        let board_w = board_available_width(viewport_width, self.detail);
        let show_wide = !compact && board_w >= 1120.;
        let pad_x = if compact {
            density::PAGE_PAD_X_COMPACT
        } else {
            density::PAGE_PAD_X
        };
        let detail_label = current
            .and_then(|r| r.client_label.clone())
            .or(query.client.clone());
        let mut header = row()
            .gap(px(8.))
            .px(px(pad_x))
            .h(px(density::SUBHEADER_H))
            .bg(rgb(SURFACE_DIM))
            .flex_none();
        if let Some(label) = detail_label {
            header = header
                .child(button(
                    "usage-all",
                    tr(Msg::UsageLegacyAllClients),
                    false,
                    c,
                    |b, w, c| b.usage_client(None, w, c),
                ))
                .child(glyph("chevron-right", MUTED, 13.))
                .child(title(label));
        } else {
            header = header
                .child(icon_badge(
                    "database",
                    VIOLET,
                    density::ICON_BADGE_ROW,
                    density::ICON_GLYPH_ROW,
                ))
                .child(title(tr(Msg::UsageLegacyTokenUsage)));
        }
        let caption = report.map_or_else(
            || tr(Msg::UsageChartsAllTime).into(),
            |r| {
                if query.client.is_some() {
                    tr(Msg::UsageLegacyAllTimeEst).into()
                } else {
                    let count_s = r.clients.len().to_string();
                    fmt(Msg::UsageLegacyAllTimeClients, &[("count", &count_s)])
                }
            },
        );
        let collected_meta = current.filter(|r| r.updated_at.is_some()).map(|r| {
            let time_s = clock(r.updated_at.unwrap_or_default());
            let sup_s = r.supported.to_string();
            fmt(
                Msg::UsageLegacyCollectedMeta,
                &[("time", &time_s), ("supported", &sup_s)],
            )
        });
        header = header
            .child(txt(caption, 11.5, SUB).truncate())
            .child(div().flex_1())
            .when(!compact, |h| {
                h.children(collected_meta.map(|meta| mono(meta, 11., MUTED).truncate()))
            });
        if can_refresh {
            header = header.child(button(
                "usage-refresh",
                tr(Msg::UsageLegacyRecollect),
                false,
                c,
                |b, _, _| b.usage.legacy.force = true,
            ));
        } else if scanning {
            header = header.child(txt(tr(Msg::UsageLegacyCollecting), 11.5, SUB));
        }

        let mut body = col().flex_1().min_h_0();
        let status = if self.usage.legacy.error {
            Some((tr(Msg::UsageLegacyConnectFailed), AMBER))
        } else {
            match report.map(|r| r.status) {
                Some(Status::Disabled) => Some((tr(Msg::UsageLocalDisabled), MUTED)),
                Some(Status::Unavailable) => Some((tr(Msg::UsageLegacyBinaryMissing), AMBER)),
                Some(Status::Failed) => Some((tr(Msg::UsageLegacyCollectFailed), AMBER)),
                _ => None,
            }
        };
        if let Some((message, color)) = status {
            body = body.child(txt(message, 12., color).px(px(pad_x)).py(px(8.)));
        }
        if let Some(report) = current.filter(|r| r.updated_at.is_some()) {
            body = body.child(report_body(report, &query, compact, show_wide, pad_x, c));
        } else if status.is_none() {
            body = body.child(
                txt(
                    if scanning {
                        tr(Msg::UsageReadingHistoryNoDots)
                    } else {
                        tr(Msg::UsageLegacyLoading)
                    },
                    12.5,
                    SUB,
                )
                .px(px(pad_x))
                .py(px(12.)),
            );
        }
        panel()
            .flex_1()
            .min_w_0()
            .child(header)
            .child(line())
            .child(body)
    }
}

const SHARE_COL_W: f32 = 156.;
const MSGS_COL_W: f32 = 64.;

fn columns() -> [(&'static str, f32); 6] {
    [
        (tr(Msg::UsageLegacyTotalTokensCol), 88.),
        (tr(Msg::CommonInput), 68.),
        (tr(Msg::CommonOutput), 68.),
        (tr(Msg::UsageLegacyCache), 74.),
        (tr(Msg::CommonReasoning), 74.),
        (tr(Msg::CommonCostUsd), 88.),
    ]
}

fn metric(values: [String; 6], color: u32, compact: bool, header: bool) -> Div {
    row().flex_none().gap(px(8.)).children(
        columns()
            .into_iter()
            .zip(values)
            .enumerate()
            .filter(|(i, _)| !compact || !matches!(i, 3 | 4))
            .map(|(_, ((_, width), value))| {
                let cell = if header {
                    txt(value, 11., color).font_weight(FontWeight::SEMIBOLD)
                } else {
                    mono(value, 11.5, color)
                };
                cell.w(px(width)).flex_none().text_right().truncate()
            }),
    )
}

fn share_cell(row_total: i64, grand_total: i64, color: u32) -> Div {
    let pct = if grand_total > 0 && row_total > 0 {
        (row_total as f64 / grand_total as f64 * 100.).clamp(0., 100.)
    } else {
        0.
    };
    let ratio = (pct / 100.).clamp(0., 1.) as f32;
    let label = if grand_total > 0 && row_total > 0 {
        format!("{pct:.1}%")
    } else {
        "—".into()
    };
    row()
        .w(px(SHARE_COL_W))
        .flex_none()
        .gap(px(8.))
        .child(
            div()
                .flex_1()
                .h(px(5.))
                .rounded_full()
                .overflow_hidden()
                .bg(rgb(TRACK))
                .when(ratio > 0., |bar| {
                    bar.child(
                        div()
                            .h_full()
                            .rounded_full()
                            .w(relative(ratio.max(0.02)))
                            .bg(rgb(color)),
                    )
                }),
        )
        .child(mono(label, 11., SUB).w(px(42.)).text_right())
}

fn msgs_cell(count: i64, color: u32) -> Div {
    let text = if count > 0 {
        exact_tokens(count.unsigned_abs())
    } else {
        "—".into()
    };
    mono(text, 11., color)
        .w(px(MSGS_COL_W))
        .flex_none()
        .text_right()
        .truncate()
}

fn values(amounts: Amounts) -> [String; 6] {
    let format = |n: i64| {
        if n < 0 {
            format!("−{}", tokens(n.unsigned_abs()))
        } else {
            tokens(n.unsigned_abs())
        }
    };
    let has_tokens = amounts.total() != 0;
    let [total, input, output, cache, reasoning] = [
        amounts.total(),
        amounts.input,
        amounts.output,
        amounts.cache_read.saturating_add(amounts.cache_write),
        amounts.reasoning,
    ]
    .map(|n| {
        if has_tokens || n != 0 {
            format(n)
        } else {
            "—".into()
        }
    });
    let cost = if amounts.cost == 0. {
        "—".into()
    } else if amounts.cost.abs() < 0.01 {
        format!("${:.4}", amounts.cost)
    } else {
        format!("${:.2}", amounts.cost)
    };
    [total, input, output, cache, reasoning, cost]
}

fn report_body(
    report: &ReportPage,
    query: &Query,
    compact: bool,
    show_wide: bool,
    pad_x: f32,
    c: &Context<Board>,
) -> Div {
    let detail = query.client.is_some();
    let grand_total = report.summary.total();
    let mut header = table_heading()
        .gap(px(10.))
        .px(px(pad_x))
        .flex_none()
        .child(
            txt(
                if detail {
                    tr(Msg::UsageLegacyModelSession)
                } else {
                    tr(Msg::UsageLegacyClient)
                },
                11.,
                MUTED,
            )
            .font_weight(FontWeight::SEMIBOLD)
            .min_w_0()
            .flex_1(),
        );
    if show_wide {
        header = header
            .child(
                txt(tr(Msg::ToolCallsShare), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(SHARE_COL_W))
                    .flex_none()
                    .text_right(),
            )
            .child(
                txt(tr(Msg::UsageLegacyMsgs), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(MSGS_COL_W))
                    .flex_none()
                    .text_right(),
            );
    }
    header = header
        .child(metric(
            columns().map(|(label, _)| label.to_owned()),
            MUTED,
            compact,
            true,
        ))
        .child(div().w(px(14.)).flex_none());

    let mut total = row()
        .gap(px(10.))
        .px(px(pad_x))
        .h(px(density::USAGE_TOTAL_H))
        .flex_none()
        .bg(rgb(SURFACE))
        .border_b_1()
        .border_color(rgb(LINE))
        .child(
            txt(tr(Msg::UsageLegacyAllTimeTotal), 12., TEXT)
                .font_weight(FontWeight::SEMIBOLD)
                .min_w_0()
                .flex_1(),
        );
    if show_wide {
        total = total
            .child(
                mono(if grand_total > 0 { "100%" } else { "—" }, 11., TEXT_SOFT)
                    .w(px(SHARE_COL_W))
                    .flex_none()
                    .text_right(),
            )
            .child(msgs_cell(report.summary.message_count, TEXT_SOFT));
    }
    total = total
        .child(metric(values(report.summary), TEXT, compact, false))
        .child(div().w(px(14.)).flex_none());

    let mut list = col().w_full().gap_0();
    if report.clients.is_empty() && report.entries.is_empty() {
        let message = if !query.search.is_empty() {
            tr(Msg::UsageLegacyNoRecordsSearch)
        } else if detail {
            tr(Msg::UsageLegacyNoRecordsClient)
        } else {
            tr(Msg::UsageLegacyNoHistory)
        };
        list = list.child(txt(message, 12.5, SUB).px(px(pad_x)).py(px(16.)));
    }
    for client in &report.clients {
        let id = client.id.clone();
        let mut r = raw_control(
            format!("usage-client-{id}"),
            client.label.clone(),
            false,
            c,
            move |b, w, c| b.usage_client(Some(id.clone()), w, c),
        )
        .h(px(density::USAGE_CLIENT_H))
        .rounded_none()
        .border_0()
        .border_b_1()
        .border_color(rgb(BORDER_SUBTLE))
        .bg(rgb(BG))
        .hover(|s| s.bg(rgb(HOVER)))
        .gap(px(10.))
        .px(px(pad_x))
        .child(provider_icon::icon_svg(
            provider_icon::resolve(&client.id, None),
            13.,
        ))
        .child(
            txt(client.label.clone(), 12.5, TEXT)
                .font_weight(FontWeight::MEDIUM)
                .min_w_0()
                .flex_1()
                .truncate(),
        );
        if show_wide {
            r = r
                .child(share_cell(client.amounts.total(), grand_total, ACCENT))
                .child(msgs_cell(client.amounts.message_count, MUTED));
        }
        list = list.child(
            r.child(metric(values(client.amounts), SUB, compact, false))
                .tooltip(tip({
                    let read_s = client.amounts.cache_read.to_string();
                    let write_s = client.amounts.cache_write.to_string();
                    let reason_s = client.amounts.reasoning.to_string();
                    fmt(
                        Msg::UsageLegacyClientTooltip,
                        &[
                            ("read", &read_s),
                            ("write", &write_s),
                            ("reasoning", &reason_s),
                        ],
                    )
                }))
                .child(glyph("chevron-right", MUTED, 13.)),
        );
    }
    for (i, entry) in report.entries.iter().enumerate() {
        let id = entry
            .session_id
            .as_deref()
            .unwrap_or_else(|| tr(Msg::UsageLegacyAggregated));
        let aggregate = entry.client == "warp" && entry.model == "aggregate-requests";
        let model = if aggregate {
            tr(Msg::UsageLegacyAggregateRequests).into()
        } else {
            entry.model.clone()
        };
        let detail = if aggregate {
            let count_s = entry.amounts.message_count.to_string();
            fmt(Msg::UsageLegacyEntryRequests, &[("count", &count_s)])
        } else if entry.provider.is_empty() {
            id.to_owned()
        } else {
            format!("{} · {id}", entry.provider)
        };
        let entry_icon = provider_icon::resolve_with_provider(
            &entry.client,
            (!entry.provider.is_empty()).then_some(entry.provider.as_str()),
            (!aggregate).then_some(entry.model.as_str()),
        );
        let mut r = row()
            .id(format!("usage-entry-{i}"))
            .h(px(density::USAGE_ENTRY_H))
            .gap(px(10.))
            .px(px(pad_x))
            .flex_none()
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE))
            .hover(|s| s.bg(rgb(SURFACE)))
            .tooltip(tip({
                let input_s = entry.amounts.input.to_string();
                let output_s = entry.amounts.output.to_string();
                let reason_s = entry.amounts.reasoning.to_string();
                let read_s = entry.amounts.cache_read.to_string();
                let write_s = entry.amounts.cache_write.to_string();
                fmt(
                    Msg::UsageLegacyEntryTooltip,
                    &[
                        ("model", &model),
                        ("detail", &detail),
                        ("input", &input_s),
                        ("output", &output_s),
                        ("reasoning", &reason_s),
                        ("read", &read_s),
                        ("write", &write_s),
                    ],
                )
            }))
            .child(
                col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(1.))
                    .child(
                        row()
                            .min_w_0()
                            .gap(px(5.))
                            .child(provider_icon::icon_svg(entry_icon, 12.5))
                            .child(txt(model, 12.5, TEXT).min_w_0().flex_1().truncate()),
                    )
                    .child(txt(detail, 10.5, SUB).truncate()),
            );
        if show_wide {
            r = r
                .child(share_cell(entry.amounts.total(), grand_total, VIOLET))
                .child(msgs_cell(entry.amounts.message_count, MUTED));
        }
        list = list.child(
            r.child(metric(values(entry.amounts), SUB, compact, false))
                .child(div().w(px(14.)).flex_none()),
        );
    }
    let pagination = (report.pages > 1).then(|| {
        let page = report.page;
        let mut footer = row()
            .border_t_1()
            .border_color(rgb(BORDER_SUBTLE))
            .bg(rgb(SURFACE_DIM))
            .h(px(28.))
            .gap(px(8.))
            .px(px(pad_x))
            .flex_none()
            .child(div().flex_1());
        if page > 0 {
            footer = footer.child(
                button(
                    "usage-prev",
                    tr(Msg::CommonPrev),
                    false,
                    c,
                    move |b, _, _| b.usage.legacy.page = page - 1,
                )
                .h(px(22.))
                .px(px(8.))
                .text_size(px(11.)),
            );
        }
        footer = footer.child(mono(format!("{} / {}", page + 1, report.pages), 11., SUB));
        if page + 1 < report.pages {
            footer = footer.child(
                button(
                    "usage-next",
                    tr(Msg::CommonNext),
                    false,
                    c,
                    move |b, _, _| b.usage.legacy.page = page + 1,
                )
                .h(px(22.))
                .px(px(8.))
                .text_size(px(11.)),
            );
        }
        footer
    });
    col()
        .flex_1()
        .min_h_0()
        .child(header)
        .child(total)
        .child(scroll(
            if detail {
                "usage-models"
            } else {
                "usage-clients"
            },
            list,
        ))
        .children(pagination)
}
