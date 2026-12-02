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
            "세션·모델 검색"
        } else {
            "클라이언트 검색"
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
                    "모든 클라이언트",
                    false,
                    c,
                    |b, w, c| b.usage_client(None, w, c),
                ))
                .child(glyph("chevron-right", MUTED, 14.))
                .child(title(label));
        } else {
            header = header
                .child(glyph("database", VIOLET, 18.))
                .child(title("토큰 사용량"));
        }
        let caption = report.map_or_else(
            || "전체 기간".into(),
            |r| {
                if query.client.is_some() {
                    "전체 기간 · 추정 비용 포함".into()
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
                "새로 수집",
                false,
                c,
                |b, _, _| b.usage.force = true,
            ));
        } else if scanning {
            header = header.child(txt("수집 중", 12., SUB));
        }

        let mut body = col().flex_1().min_h_0();
        let status = if self.usage.error {
            Some(("사용량 수집기에 연결할 수 없습니다", AMBER))
        } else {
            match report.map(|r| r.status) {
                Some(Status::Disabled) => Some(("로컬 사용량 수집이 꺼져 있습니다", MUTED)),
                Some(Status::Unavailable) => Some((
                    "로컬 사용량 수집기를 찾을 수 없습니다. 배포 패키지에 포함된 AITM을 실행해 주세요.",
                    AMBER,
                )),
                Some(Status::Failed) => Some((
                    "로컬 사용량을 수집하지 못했습니다. 새로 수집을 눌러 다시 시도하세요.",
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
                        "로컬 사용 기록을 읽고 있습니다"
                    } else {
                        "사용량을 불러오는 중"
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

const COLUMNS: [(&str, f32); 6] = [
    ("총 토큰", 94.),
    ("입력", 71.),
    ("출력", 71.),
    ("캐시", 78.),
    ("추론", 70.),
    ("비용 (USD)", 94.),
];

fn metric(values: [String; 6], color: u32, compact: bool) -> Div {
    row().flex_none().children(
        COLUMNS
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
                    "모델 / 세션"
                } else {
                    "클라이언트"
                },
                12.,
                SUB,
            )
            .min_w_0()
            .flex_1(),
        )
        .child(metric(
            COLUMNS.map(|(label, _)| label.to_owned()),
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
        .child(txt("전체 기간 합계", 12., TEXT).min_w_0().flex_1())
        .child(metric(values(report.summary), TEXT, compact))
        .child(div().w(px(14.)).flex_none());
    let mut list = col().w_full();
    if report.clients.is_empty() && report.entries.is_empty() {
        let message = if !query.search.is_empty() {
            "검색에 일치하는 사용 기록이 없습니다"
        } else if detail {
            "이 클라이언트의 로컬 사용 기록이 없습니다"
        } else {
            "로컬 사용 기록이 없습니다. 사용 기록을 남긴 뒤 새로 수집해 주세요."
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
            .child(
                txt(client.label.clone(), 13., TEXT)
                    .min_w_0()
                    .flex_1()
                    .truncate(),
            )
            .child(metric(values(client.amounts), SUB, compact))
            .tooltip(tip(format!(
                "캐시 읽기 {} · 쓰기 {}\n추론 {} 토큰",
                client.amounts.cache_read, client.amounts.cache_write, client.amounts.reasoning,
            )))
            .child(glyph("chevron-right", MUTED, 14.)),
        );
    }
    for (i, entry) in report.entries.iter().enumerate() {
        let id = entry.session_id.as_deref().unwrap_or("집계 기록");
        let aggregate = entry.client == "warp" && entry.model == "aggregate-requests";
        let model = if aggregate {
            "요청 집계".into()
        } else {
            entry.model.clone()
        };
        let detail = if aggregate {
            format!("요청 {}건", entry.amounts.message_count)
        } else if entry.provider.is_empty() {
            id.to_owned()
        } else {
            format!("{} · {id}", entry.provider)
        };
        list = list.child(
            row()
                .id(format!("usage-entry-{i}"))
                .h(px(47.))
                .gap(px(12.))
                .px(px(18.))
                .flex_none()
                .border_b_1()
                .border_color(rgb(LINE))
                .tooltip(tip(format!(
                    "{}\n{}\n입력 {} · 출력 {} · 추론 {}\n캐시 읽기 {} · 쓰기 {}",
                    model,
                    detail,
                    entry.amounts.input,
                    entry.amounts.output,
                    entry.amounts.reasoning,
                    entry.amounts.cache_read,
                    entry.amounts.cache_write
                )))
                .child(
                    col()
                        .min_w_0()
                        .flex_1()
                        .gap(px(2.))
                        .child(txt(model, 13., TEXT).truncate())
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
            format!(
                "{} 수집 · {}개 클라이언트 지원 · 비용은 추정치 포함",
                clock(report.updated_at.unwrap_or_default()),
                report.supported,
            ),
            11.,
            MUTED,
        ))
        .child(div().flex_1());
    if report.pages > 1 {
        let page = report.page;
        if page > 0 {
            footer = footer.child(button("usage-prev", "이전", false, c, move |b, _, _| {
                b.usage.page = page - 1
            }));
        }
        footer = footer.child(txt(format!("{} / {}", page + 1, report.pages), 12., SUB));
        if page + 1 < report.pages {
            footer = footer.child(button("usage-next", "다음", false, c, move |b, _, _| {
                b.usage.page = page + 1
            }));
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
