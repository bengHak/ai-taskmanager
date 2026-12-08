use super::*;
use aitm::usage::{Amounts, Page as ReportPage, Query, Status};

#[derive(Default)]
pub(super) struct View {
    local: aitm::usage::Collector,
    client: Option<String>,
    pub page: usize,
    force: bool,
    requested: Option<(Query, Instant)>,
    report: Option<(Query, ReportPage)>,
    error: bool,
    task: Option<Task<()>>,
}

impl View {
    pub(super) fn has_client(&self) -> bool {
        self.client.is_some()
    }
}

impl Board {
    fn fetch_usage(&mut self, query: &Query, c: &mut Context<Self>) {
        let view = &mut self.usage;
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
                b.usage.task = None;
                b.usage.error = result.is_none();
                if let Some(result) = result {
                    b.usage.report = Some((query, result));
                }
                c.notify();
            });
        }));
    }

    fn usage_client(&mut self, client: Option<String>, w: &mut Window, c: &mut Context<Self>) {
        self.usage.client = client;
        self.usage.page = 0;
        let placeholder = if self.usage.client.is_some() {
            t("세션·모델 검색", "Search sessions & models")
        } else {
            t("클라이언트 검색", "Search clients")
        };
        self.usage_search.update(c, |search, c| {
            search.set_value("", w, c);
            search.set_placeholder(placeholder, w, c);
        });
    }

    pub(super) fn usage_page(&mut self, compact: bool, c: &mut Context<Self>) -> Div {
        let query = Query {
            client: self.usage.client.clone(),
            page: self.usage.page,
            search: self.usage_search.read(c).value().trim().to_string(),
            refresh: false,
        };
        self.fetch_usage(&query, c);
        let report = self.usage.report.as_ref().map(|(_, report)| report);
        let current = self
            .usage
            .report
            .as_ref()
            .filter(|(prior, _)| prior == &query)
            .map(|(_, report)| report);
        let fetching = self.usage.task.is_some() || self.usage.force;
        let scanning = report.is_some_and(|r| r.status == Status::Scanning);
        let can_refresh = !fetching
            && !scanning
            && report.is_none_or(|r| !matches!(r.status, Status::Disabled | Status::Unavailable));
        let detail_label = current
            .and_then(|r| r.client_label.clone())
            .or(query.client.clone());
        let mut header = row().gap(px(10.)).px(px(18.)).h(px(52.)).flex_none();
        if let Some(label) = detail_label {
            header = header
                .child(button(
                    "usage-all",
                    t("모든 클라이언트", "All clients"),
                    false,
                    c,
                    |b, w, c| b.usage_client(None, w, c),
                ))
                .child(glyph("chevron-right", MUTED, 14.))
                .child(title(label));
        } else {
            header = header
                .child(glyph("database", VIOLET, 18.))
                .child(title(t("토큰 사용량", "Token Usage")));
        }
        let caption = report.map_or_else(
            || t("전체 기간", "All time").into(),
            |r| {
                if query.client.is_some() {
                    t(
                        "전체 기간 · 추정 비용 포함",
                        "All time · includes estimated cost",
                    )
                    .into()
                } else if locale().is_en() {
                    format!("All time · {} clients shown", r.clients.len())
                } else {
                    format!("전체 기간 · 표시된 클라이언트 {}개", r.clients.len())
                }
            },
        );
        header = header
            .child(txt(caption, 12., SUB).truncate())
            .child(div().flex_1());
        if can_refresh {
            header = header.child(button(
                "usage-refresh",
                t("새로 수집", "Recollect"),
                false,
                c,
                |b, _, _| b.usage.force = true,
            ));
        } else if scanning {
            header = header.child(txt(t("수집 중", "Collecting…"), 12., SUB));
        }

        let mut body = col().flex_1().min_h_0();
        let status = if self.usage.error {
            Some((
                t(
                    "사용량 수집기에 연결할 수 없습니다",
                    "Could not connect to usage collector",
                ),
                AMBER,
            ))
        } else {
            match report.map(|r| r.status) {
                Some(Status::Disabled) => Some((
                    t(
                        "로컬 사용량 수집이 꺼져 있습니다",
                        "Local usage collection is disabled",
                    ),
                    MUTED,
                )),
                Some(Status::Unavailable) => Some((
                    t(
                        "로컬 사용량 수집기를 찾을 수 없습니다. 배포 패키지에 포함된 AITM을 실행해 주세요.",
                        "Usage collector binary not found. Run AITM from a release bundle or install the usage helper.",
                    ),
                    AMBER,
                )),
                Some(Status::Failed) => Some((
                    t(
                        "로컬 사용량을 수집하지 못했습니다. 새로 수집을 눌러 다시 시도하세요.",
                        "Could not collect local usage. Click Recollect to try again.",
                    ),
                    AMBER,
                )),
                _ => None,
            }
        };
        if let Some((message, color)) = status {
            body = body.child(txt(message, 12., color).px(px(18.)).py(px(9.)));
        }
        if let Some(report) = current.filter(|r| r.updated_at.is_some()) {
            body = body.child(report_body(report, &query, compact, c));
        } else if status.is_none() {
            body = body.child(
                txt(
                    if scanning {
                        t(
                            "로컬 사용 기록을 읽고 있습니다",
                            "Reading local usage history…",
                        )
                    } else {
                        t("사용량을 불러오는 중", "Loading usage…")
                    },
                    13.,
                    SUB,
                )
                .px(px(18.))
                .py(px(14.)),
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

fn columns() -> [(&'static str, f32); 6] {
    [
        (t("총 토큰", "Total"), 94.),
        (t("입력", "Input"), 71.),
        (t("출력", "Output"), 71.),
        (t("캐시", "Cache"), 78.),
        (t("추론", "Reasoning"), 78.),
        (t("비용 (USD)", "Cost (USD)"), 94.),
    ]
}

fn metric(values: [String; 6], color: u32, compact: bool) -> Div {
    row().flex_none().children(
        columns()
            .into_iter()
            .zip(values)
            .enumerate()
            .filter(|(i, _)| !compact || !matches!(i, 3 | 4))
            .map(|(_, ((_, width), value))| {
                txt(value, 12., color)
                    .w(px(width))
                    .flex_none()
                    .text_right()
                    .truncate()
            }),
    )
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

fn report_body(report: &ReportPage, query: &Query, compact: bool, c: &Context<Board>) -> Div {
    let detail = query.client.is_some();
    let header = table_heading()
        .gap(px(12.))
        .px(px(18.))
        .h(px(35.))
        .flex_none()
        .bg(rgb(RAISED))
        .child(
            txt(
                if detail {
                    t("모델 / 세션", "Model / Session")
                } else {
                    t("클라이언트", "Client")
                },
                12.,
                SUB,
            )
            .min_w_0()
            .flex_1(),
        )
        .child(metric(
            columns().map(|(label, _)| label.to_owned()),
            SUB,
            compact,
        ))
        .child(div().w(px(14.)).flex_none());
    let total = row()
        .gap(px(12.))
        .px(px(18.))
        .h(px(35.))
        .flex_none()
        .border_b_1()
        .border_color(rgb(LINE))
        .child(
            txt(t("전체 기간 합계", "All-time total"), 12., TEXT)
                .min_w_0()
                .flex_1(),
        )
        .child(metric(values(report.summary), TEXT, compact))
        .child(div().w(px(14.)).flex_none());
    let mut list = col().w_full();
    if report.clients.is_empty() && report.entries.is_empty() {
        let message = if !query.search.is_empty() {
            t(
                "검색에 일치하는 사용 기록이 없습니다",
                "No usage records match your search",
            )
        } else if detail {
            t(
                "이 클라이언트의 로컬 사용 기록이 없습니다",
                "No local usage records for this client",
            )
        } else {
            t(
                "로컬 사용 기록이 없습니다. 사용 기록을 남긴 뒤 새로 수집해 주세요.",
                "No local usage history found. Click Recollect after using supported clients.",
            )
        };
        list = list.child(txt(message, 13., SUB).px(px(18.)).py(px(20.)));
    }
    for client in &report.clients {
        let id = client.id.clone();
        list = list.child(
            control(
                format!("usage-client-{id}"),
                client.label.clone(),
                false,
                c,
                move |b, w, c| b.usage_client(Some(id.clone()), w, c),
            )
            .h(px(44.))
            .rounded_none()
            .border_0()
            .border_b_1()
            .gap(px(12.))
            .px(px(18.))
            .child(provider_icon::icon_svg(
                provider_icon::resolve(&client.id, None),
                13.5,
            ))
            .child(
                txt(client.label.clone(), 13., TEXT)
                    .min_w_0()
                    .flex_1()
                    .truncate(),
            )
            .child(metric(values(client.amounts), SUB, compact))
            .tooltip(tip(if locale().is_en() {
                format!(
                    "Cache read {} · write {}\nReasoning {} tokens",
                    client.amounts.cache_read, client.amounts.cache_write, client.amounts.reasoning,
                )
            } else {
                format!(
                    "캐시 읽기 {} · 쓰기 {}\n추론 {} 토큰",
                    client.amounts.cache_read, client.amounts.cache_write, client.amounts.reasoning,
                )
            }))
            .child(glyph("chevron-right", MUTED, 14.)),
        );
    }
    for (i, entry) in report.entries.iter().enumerate() {
        let id = entry
            .session_id
            .as_deref()
            .unwrap_or_else(|| t("집계 기록", "Aggregated"));
        let aggregate = entry.client == "warp" && entry.model == "aggregate-requests";
        let model = if aggregate {
            t("요청 집계", "Aggregate requests").into()
        } else {
            entry.model.clone()
        };
        let detail = if aggregate {
            if locale().is_en() {
                format!("{} requests", entry.amounts.message_count)
            } else {
                format!("요청 {}건", entry.amounts.message_count)
            }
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
        list = list.child(
            row()
                .id(format!("usage-entry-{i}"))
                .h(px(47.))
                .gap(px(12.))
                .px(px(18.))
                .flex_none()
                .border_b_1()
                .border_color(rgb(LINE))
                .tooltip(tip(if locale().is_en() {
                    format!(
                        "{}\n{}\nInput {} · Output {} · Reasoning {}\nCache read {} · write {}",
                        model,
                        detail,
                        entry.amounts.input,
                        entry.amounts.output,
                        entry.amounts.reasoning,
                        entry.amounts.cache_read,
                        entry.amounts.cache_write
                    )
                } else {
                    format!(
                        "{}\n{}\n입력 {} · 출력 {} · 추론 {}\n캐시 읽기 {} · 쓰기 {}",
                        model,
                        detail,
                        entry.amounts.input,
                        entry.amounts.output,
                        entry.amounts.reasoning,
                        entry.amounts.cache_read,
                        entry.amounts.cache_write
                    )
                }))
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(2.))
                        .child(
                            row()
                                .min_w_0()
                                .gap(px(6.))
                                .child(provider_icon::icon_svg(entry_icon, 13.))
                                .child(txt(model, 13., TEXT).min_w_0().flex_1().truncate()),
                        )
                        .child(txt(detail, 11., SUB).truncate()),
                )
                .child(metric(values(entry.amounts), SUB, compact))
                .child(div().w(px(14.)).flex_none()),
        );
    }
    let mut footer = row()
        .border_t_1()
        .border_color(rgb(LINE))
        .h(px(39.))
        .gap(px(9.))
        .px(px(18.))
        .flex_none()
        .child(txt(
            if locale().is_en() {
                format!(
                    "Collected {} · {} clients supported · costs include estimates",
                    clock(report.updated_at.unwrap_or_default()),
                    report.supported,
                )
            } else {
                format!(
                    "{} 수집 · {}개 클라이언트 지원 · 비용은 추정치 포함",
                    clock(report.updated_at.unwrap_or_default()),
                    report.supported,
                )
            },
            11.,
            MUTED,
        ))
        .child(div().flex_1());
    if report.pages > 1 {
        let page = report.page;
        if page > 0 {
            footer = footer.child(button(
                "usage-prev",
                t("이전", "Prev"),
                false,
                c,
                move |b, _, _| b.usage.page = page - 1,
            ));
        }
        footer = footer.child(txt(format!("{} / {}", page + 1, report.pages), 12., SUB));
        if page + 1 < report.pages {
            footer = footer.child(button(
                "usage-next",
                t("다음", "Next"),
                false,
                c,
                move |b, _, _| b.usage.page = page + 1,
            ));
        }
    }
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
        .child(footer)
}
