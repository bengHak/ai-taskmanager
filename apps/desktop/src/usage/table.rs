use super::*;
use super::{
    charts::{amount, cost, detailed_cost, exact_amount, sessions},
    toolbar::{compact_button, group_name, label, strip},
};

pub(super) const PAGE: usize = 40;

pub(super) fn icon(key: &Bucket) -> Svg {
    let (source, p, m) = match key {
        Bucket::Model(p, m) => ("", Some(p.as_str()), Some(m.as_str())),
        Bucket::ClientModel(c, p, m) => (c.as_str(), Some(p.as_str()), Some(m.as_str())),
        Bucket::Provider(p) => ("", Some(p.as_str()), None),
        Bucket::Agent(c) | Bucket::Session(c, _) | Bucket::Account(c, _) => {
            (c.as_str(), None, None)
        }
        Bucket::Project(_) => return glyph("folder", VIOLET, 13.),
        _ => return glyph("clock", SUB, 13.),
    };
    provider_icon::icon_svg(provider_icon::resolve_with_provider(source, p, m), 13.)
}

fn rate(v: Option<f64>) -> String {
    v.map(|n| format!("{:.1}%", n * 100.))
        .unwrap_or_else(|| "—".into())
}
fn breakdown(v: &Metrics) -> String {
    [
        (t("입력", "Input"), v.input),
        (t("출력", "Output"), v.output),
        (t("캐시 읽기", "Cache read"), v.cache_read),
        (t("캐시 쓰기", "Cache write"), v.cache_write),
        (t("추론", "Reasoning"), v.reasoning),
    ]
    .into_iter()
    .map(|(k, n)| format!("{k} {}", amount(n)))
    .collect::<Vec<_>>()
    .join("   ·   ")
}

impl Board {
    pub(super) fn usage_table(&self, r: &Results, width: f32, c: &Context<Self>) -> Vec<Div> {
        let loc = &self.usage.location;
        let q = &r.key.query;
        let count = r.table_len();
        let comparison = r.comparison.as_ref().and_then(comparison::State::report);
        let page = loc.page.min(count.saturating_sub(1) / PAGE);
        let mut out = col().w_full();
        let search = if q.search.is_empty() {
            t("행", "rows")
        } else {
            t("검색 결과", "search results")
        };
        let meta = if q.search.is_empty() {
            format!("{count} {search}")
        } else {
            format!(
                "{count} {search}  ·  {}",
                t("요약은 선택 기간 합계", "Summary shows period totals")
            )
        };
        let mut head = strip()
            .py(px(7.))
            .child(txt(group_name(q.group), 13., TEXT).font_weight(FontWeight::SEMIBOLD))
            .child(txt(meta, 11., SUB))
            .child(div().flex_1())
            .child(
                compact_button(
                    "usage-breakdown",
                    t("토큰 내역", "Token breakdown"),
                    loc.breakdown,
                    c,
                    |b, _, _| b.usage.location.breakdown ^= true,
                )
                .track_focus(self.usage.table_focus.as_ref().unwrap()),
            );
        if count > PAGE {
            head = head
                .child(compact_button(
                    "usage-prev",
                    t("이전", "Prev"),
                    false,
                    c,
                    move |b, _, _| b.usage.location.page = page.saturating_sub(1),
                ))
                .child(mono(
                    format!("{} / {}", page + 1, count.div_ceil(PAGE)),
                    11.,
                    SUB,
                ))
                .child(compact_button(
                    "usage-next",
                    t("다음", "Next"),
                    false,
                    c,
                    move |b, _, _| b.usage.location.page = (page + 1).min((count - 1) / PAGE),
                ));
        }
        out = out.child(head);
        let columns = [
            (Sort::Tokens, t("총 토큰", "Tokens"), 78.),
            (
                Sort::Messages,
                if r.main.summary.requests.is_none() {
                    t("메시지", "Messages")
                } else {
                    t("기록 수", "Records")
                },
                65.,
            ),
            (Sort::Cost, t("비용 (USD)", "Cost (USD)"), 132.),
            (Sort::Sessions, t("세션", "Sessions"), 62.),
            (Sort::CacheHit, t("캐시 적중률", "Cache hit"), 74.),
        ];
        let show_col = |sort: Sort| match sort {
            Sort::CacheHit => r.key.screen == Screen::Models || loc.breakdown,
            Sort::Sessions => width >= if comparison.is_some() { 900. } else { 700. },
            _ => true,
        };
        let heading = |sort: Sort, text: &'static str| {
            let on = q.sort == sort;
            let name = if on {
                format!("{text} {}", if q.ascending { "↑" } else { "↓" })
            } else {
                text.into()
            };
            compact_button(format!("sort-{sort:?}"), name, on, c, move |b, _, _| {
                let v = &mut b.usage.location;
                v.query.ascending = v.query.sort == sort && !v.query.ascending;
                v.query.sort = sort;
                v.page = 0;
                v.selected = None;
            })
            .bg(rgb(SURFACE_DIM))
            .border_color(rgb(SURFACE_DIM))
            .px(px(0.))
            .min_w_0()
        };
        let mut header = row()
            .h(px(density::TABLE_HEADER_H))
            .px(px(14.))
            .gap(px(8.))
            .bg(rgb(SURFACE_DIM))
            .child(heading(Sort::Name, t("이름 / 구간", "Name / interval")).flex_1());
        for &(sort, name, width) in &columns {
            if show_col(sort) {
                header = header.child(heading(sort, name).w(px(width)).justify_end());
            }
        }
        let change_width = px(94.);
        if comparison.is_some() {
            header = header.child(
                txt(t("토큰 증감", "Token change"), 11.5, SUB)
                    .w(change_width)
                    .text_right(),
            );
        }
        let trend_col = r.key.screen == Screen::Models;
        out = out
            .child(header.child(div().w(px(if trend_col { 97. } else { 42. }))))
            .child(line());

        if count == 0 {
            let filters = !q.scope.is_empty()
                || !q.models.is_empty()
                || !q.clients.is_empty()
                || !q.providers.is_empty();
            let (message, action) = if !q.search.is_empty() {
                (
                    t("일치하는 검색 결과가 없습니다", "No matching rows"),
                    t("검색 지우기", "Clear search"),
                )
            } else if filters {
                (
                    t(
                        "이 필터에 해당하는 기록이 없습니다",
                        "No records match these filters",
                    ),
                    t("필터 초기화", "Reset filters"),
                )
            } else {
                (
                    t(
                        "이 기간에 관측된 기록이 없습니다",
                        "No usage observed in this period",
                    ),
                    t("전체 기간 보기", "View all time"),
                )
            };
            return vec![
                out.child(
                    strip()
                        .py(px(13.))
                        .child(txt(message, 12., SUB))
                        .child(compact_button(
                            "usage-empty-action",
                            action,
                            false,
                            c,
                            move |b, w, c| {
                                if !b.usage_search.read(c).value().is_empty() {
                                    b.usage_search.update(c, |s, c| s.set_value("", w, c));
                                } else if filters {
                                    let q = &mut b.usage.location.query;
                                    q.scope.clear();
                                    q.models.clear();
                                    q.clients.clear();
                                    q.providers.clear();
                                    b.usage.location.chart_zoom = None;
                                } else {
                                    b.usage_period(Period::All);
                                }
                            },
                        )),
                ),
            ];
        }
        if q.group == Group::Agent {
            out = out.child(
                txt(
                    t(
                        "점유율 · 선택 기간 및 필터의 관측 토큰 기준",
                        "Share of observed tokens in this period and filters",
                    ),
                    11.,
                    SUB,
                )
                .px(px(14.))
                .py(px(4.)),
            );
        }
        let mut rows = vec![out];
        let unobserved = Metrics::default();
        for (idx, (item, prior)) in r.table_rows().enumerate().skip(page * PAGE).take(PAGE) {
            let key = item.key.clone();
            let name = label(&key);
            let v = if prior.is_some() {
                &unobserved
            } else {
                &item.values
            };
            let change = comparison.map(|report| report.change(&key, v.tokens));
            let accessible_name = if let Some(change) = &change {
                let mut name = name.clone();
                if prior.is_some() {
                    name.push_str(t(" · 이전 기간에만 있음", " · Previous only"));
                }
                if change == "—" {
                    name.push_str(t(" · 토큰 증감 미제공", " · Token change unavailable"));
                } else {
                    name.push_str(t(" · 토큰 증감 ", " · Token change "));
                    name.push_str(change);
                }
                name
            } else {
                name.clone()
            };
            let detail = format!(
                "{accessible_name} · {} {} · {} {} · {} {}",
                t("토큰", "Tokens"),
                exact_amount(v.tokens),
                t("비용 (USD)", "Cost (USD)"),
                detailed_cost(v),
                t("세션", "Sessions"),
                sessions(v),
            );
            let mut name_cell = col()
                .flex_1()
                .min_w_0()
                .child(txt(name.clone(), 12., TEXT).truncate());
            if q.group == Group::Agent {
                let share = item.period_token_share;
                name_cell = name_cell.child(
                    txt(
                        format!(
                            "{} · {}",
                            rate(share),
                            item.top_model.as_deref().unwrap_or("—")
                        ),
                        10.5,
                        SUB,
                    )
                    .truncate(),
                );
            }
            let selected = loc.selected == Some(idx);
            let mut item_button = raw_control(
                format!("usage-row-{idx}"),
                accessible_name,
                selected,
                c,
                move |b, w, c| {
                    b.usage.location.selected = Some(idx);
                    b.open_usage_table_row(key.clone(), prior, false, w, c);
                },
            )
            .flex_1()
            .min_w_0()
            .bg(rgb(if selected { SELECTED } else { SURFACE }))
            .border_color(rgb(if selected { ACCENT } else { SURFACE }))
            .rounded(px(0.))
            .h(px(if q.group == Group::Agent { 36. } else { 28. }))
            .gap(px(8.))
            .child(icon(&item.key))
            .child(name_cell)
            .when(q.group.time(), |b| b.aria_label(detail.clone()))
            .when(!q.group.time(), |b| b.aria_description(detail.clone()))
            .tooltip(tip(detail));
            let records = match (v.messages, v.requests) {
                (Some(n), Some(a)) => format!("{n} + {a}r"),
                (Some(n), None) => n.to_string(),
                (None, Some(n)) => format!("{n} {}", t("요청", "req")),
                _ => "—".into(),
            };
            let vals = [
                amount(v.tokens),
                records,
                cost(v),
                if v.tokens.is_none() || v.sessions == 0 && v.unidentified_session {
                    "—".into()
                } else {
                    v.sessions.to_string()
                },
                rate(v.cache_hit_rate),
            ];
            for ((s, _, width), val) in columns.iter().zip(vals) {
                if show_col(*s) {
                    item_button = item_button.child(
                        mono(
                            val,
                            11.5,
                            if *s == Sort::Cost && v.unpriced + v.partial > 0 {
                                AMBER
                            } else {
                                SUB
                            },
                        )
                        .w(px(*width))
                        .text_right()
                        .truncate(),
                    );
                }
            }
            if let Some(change) = change {
                item_button = item_button.child(
                    mono(change, 11.5, TEXT)
                        .w(change_width)
                        .text_right()
                        .truncate(),
                );
            }
            let trend_key = item.key.clone();
            let copy = serde_json::to_string(item).unwrap_or_default();
            let mut table_row = col().child(
                row()
                    .w_full()
                    .bg(rgb(SURFACE))
                    .px(px(14.))
                    .gap(px(8.))
                    .child(item_button)
                    .when(trend_col, |row| {
                        row.child(
                            compact_button(
                                format!("model-trend-{idx}"),
                                t("추이", "Trend"),
                                false,
                                c,
                                move |b, w, c| {
                                    b.open_usage_table_row(trend_key.clone(), prior, true, w, c);
                                },
                            )
                            .w(px(47.))
                            .px(px(4.)),
                        )
                    })
                    .child(
                        compact_button(
                            format!("copy-usage-{idx}"),
                            t("복사", "Copy"),
                            false,
                            c,
                            move |_, _, c| {
                                c.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                            },
                        )
                        .w(px(42.))
                        .px(px(4.)),
                    ),
            );
            if loc.breakdown {
                table_row = table_row.child(txt(breakdown(v), 11., SUB).px(px(35.)).py(px(3.)));
            }
            rows.push(table_row.child(line()));
        }
        rows
    }

    pub(super) fn usage_detail_view(
        &self,
        key: &Bucket,
        r: Option<&Results>,
        c: &Context<Self>,
    ) -> Div {
        let mut head = strip()
            .child(icon_badge("database", VIOLET, 20., 13.))
            .child(title(t("세션 상세", "Session detail")))
            .child(div().flex_1());
        head = head.child(compact_button(
            "usage-close-detail",
            t("닫기", "Close"),
            false,
            c,
            |b, w, c| b.back_usage(w, c),
        ));
        let mut body = col().gap(px(6.)).px(px(12.)).py(px(9.));
        if let Bucket::Session(client_id, Some(id)) = key {
            let id = id.clone();
            body = body
                .child(section(t("세션 ID", "Session ID")))
                .child(mono(id.clone(), 12., TEXT))
                .child(row().gap(px(5.)).child(compact_button(
                    "copy-session-id",
                    t("ID 복사", "Copy ID"),
                    false,
                    c,
                    move |_, _, c| c.write_to_clipboard(ClipboardItem::new_string(id.clone())),
                )));
            let linked = aitm::monitor_clients::source(client_id).and_then(|source| {
                let Bucket::Session(_, Some(id)) = key else {
                    return None;
                };
                self.data
                    .get_session(source, id)
                    .map(|s| (s.source.clone(), s.id.clone()))
            });
            if let Some(link) = linked {
                body = body.child(compact_button(
                    "usage-open-explorer",
                    t("세션 탐색기에서 열기", "Open in Session Explorer"),
                    true,
                    c,
                    move |b, w, c| {
                        if b.data.get_session(&link.0, &link.1).is_some() {
                            b.go(Page::Monitor);
                            b.timeline = false;
                            b.ensure_session_visible(&link, w, c);
                            b.select(link.clone());
                            b.reveal_selected_row(c);
                        }
                    },
                ));
            } else {
                body = body.child(txt(
                    t(
                        "AITM에서 일치하는 세션을 확인할 수 없습니다.",
                        "No matching session was observed in AITM.",
                    ),
                    11.5,
                    SUB,
                ));
            }
        } else {
            let explanation = if matches!(key, Bucket::Account(..)) {
                t(
                    "계정 집계입니다. 소스에서 시간·세션별 내역을 제공하지 않습니다.",
                    "This source reports account totals. Hour and session detail are unavailable.",
                )
            } else {
                t(
                    "소스에서 세션 ID를 제공하지 않습니다.",
                    "The source did not provide a session ID.",
                )
            };
            body = body.child(txt(explanation, 12., SUB));
        }
        if let Some(r) = r
            && let Some(d) = &r.detail
        {
            body = body
                .child(line())
                .child(section(t("선택 기간 합계", "Selected period totals")))
                .child(mono(
                    format!(
                        "{} {}   ·   {}",
                        amount(d.summary.tokens),
                        t("토큰", "tokens"),
                        cost(&d.summary)
                    ),
                    15.,
                    TEXT,
                ))
                .child(txt(breakdown(&d.summary), 11., SUB))
                .child(txt(
                    format!(
                        "{}  {}    ·    {}  {}",
                        t("기록 수", "Records"),
                        d.summary.messages.or(d.summary.requests).unwrap_or(0),
                        t("캐시 적중률", "Cache hit"),
                        rate(d.summary.cache_hit_rate)
                    ),
                    11.,
                    SUB,
                ));
            for p in &r.projects {
                let key = p.key.clone();
                body = body.child(compact_button(
                    format!("detail-project-{key:?}"),
                    label(&key),
                    false,
                    c,
                    move |b, w, c| {
                        b.usage.detail = None;
                        b.open_usage_bucket(key.clone(), w, c);
                    },
                ));
            }
            body = body.child(section(t("모델 / 공급자", "Model / provider")));
            for item in d.rows.iter() {
                body = body
                    .child(
                        row()
                            .gap(px(6.))
                            .child(icon(&item.key))
                            .child(txt(label(&item.key), 12., TEXT).flex_1().truncate()),
                    )
                    .child(mono(
                        format!(
                            "{} {}   ·   {}",
                            amount(item.values.tokens),
                            t("토큰", "tokens"),
                            cost(&item.values)
                        ),
                        11.5,
                        SUB,
                    ))
                    .child(line());
            }
        }
        col()
            .bg(rgb(SURFACE_DIM))
            .child(head)
            .child(line())
            .child(scroll("usage-detail", body))
    }
}
