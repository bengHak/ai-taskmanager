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
        Bucket::Repo(Some((id, _))) if id != aitm::usage::quota_attribution::NON_GIT_REPO_ID => {
            return glyph("git-branch", ACCENT, 13.);
        }
        Bucket::Repo(_) => return glyph("folder", SUB, 13.),
        Bucket::Worktree(_, _, deleted) => {
            return glyph("git-branch", if *deleted { MUTED } else { VIOLET }, 13.);
        }
        Bucket::Folder(_, deleted) => {
            return glyph("folder", if *deleted { MUTED } else { VIOLET }, 13.);
        }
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
        (tr(Msg::CommonInput), v.input),
        (tr(Msg::CommonOutput), v.output),
        (tr(Msg::CommonCacheRead), v.cache_read),
        (tr(Msg::CommonCacheWrite), v.cache_write),
        (tr(Msg::CommonReasoning), v.reasoning),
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
            tr(Msg::UsageTableRows)
        } else {
            tr(Msg::UsageTableSearchResults)
        };
        let meta = if q.search.is_empty() {
            format!("{count} {search}")
        } else {
            format!(
                "{count} {search}  ·  {}",
                tr(Msg::UsageTableSummaryPeriodTotals)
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
                    tr(Msg::UsageTableTokenBreakdown),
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
                    tr(Msg::CommonPrev),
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
                    tr(Msg::CommonNext),
                    false,
                    c,
                    move |b, _, _| b.usage.location.page = (page + 1).min((count - 1) / PAGE),
                ));
        }
        out = out.child(head);
        let columns = [
            (Sort::Tokens, tr(Msg::UsageTableTokensCol), 82.),
            (
                Sort::Messages,
                if r.main.summary.requests.is_none() {
                    tr(Msg::DetailStepsMessages)
                } else {
                    tr(Msg::UsageTableRecords)
                },
                76.,
            ),
            (Sort::Cost, tr(Msg::CommonCostUsd), 132.),
            (Sort::Sessions, tr(Msg::CommonSessions), 68.),
            (Sort::CacheHit, tr(Msg::UsageTableCacheHit), 86.),
        ];
        let show_col = |sort: Sort| match sort {
            Sort::CacheHit => r.key.screen == Screen::Models || loc.breakdown,
            Sort::Sessions => width >= if comparison.is_some() { 940. } else { 740. },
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
            .overflow_hidden()
            .tooltip(tip(text))
        };
        let mut header = row()
            .h(px(density::TABLE_HEADER_H))
            .px(px(14.))
            .gap(px(8.))
            .bg(rgb(SURFACE_DIM))
            .child(heading(Sort::Name, tr(Msg::UsageTableNameInterval)).flex_1());
        for &(sort, name, width) in &columns {
            if show_col(sort) {
                header = header.child(heading(sort, name).w(px(width)).justify_end());
            }
        }
        let change_width = px(102.);
        if comparison.is_some() {
            header = header.child(
                txt(tr(Msg::UsageTableTokenChange), 11.5, SUB)
                    .w(change_width)
                    .text_right()
                    .truncate()
                    .id("usage-hdr-token-change")
                    .tooltip(tip(tr(Msg::UsageTableTokenChange))),
            );
        }
        let trend_col = r.key.screen == Screen::Models;
        let trend_btn_w = if locale().is_cjk() { 47. } else { 66. };
        let copy_btn_w = if locale().is_cjk() { 42. } else { 58. };
        out = out
            .child(header.child(div().w(px(if trend_col {
                trend_btn_w + copy_btn_w + 8.
            } else {
                copy_btn_w
            }))))
            .child(line());

        if count == 0 {
            let filters = !q.scope.is_empty()
                || !q.models.is_empty()
                || !q.clients.is_empty()
                || !q.providers.is_empty();
            let (message, action) = if !q.search.is_empty() {
                (
                    tr(Msg::UsageTableNoMatchingRows),
                    tr(Msg::CommonClearSearch),
                )
            } else if filters {
                (
                    tr(Msg::UsageTableNoRecordsFilters),
                    tr(Msg::CommonResetFilters),
                )
            } else {
                (
                    tr(Msg::UsageTableNoUsagePeriod),
                    tr(Msg::UsageTableViewAllTime),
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
                txt(tr(Msg::UsageTableAgentShareNote), 11., SUB)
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
                    name.push_str(tr(Msg::UsageTablePrevOnlySuffix));
                }
                if change == "—" {
                    name.push_str(tr(Msg::UsageTableTokenChangeUnavail));
                } else {
                    name.push_str(tr(Msg::UsageTableTokenChangePrefix));
                    name.push_str(change);
                }
                name
            } else {
                name.clone()
            };
            let mut detail = format!(
                "{accessible_name} · {} {} · {} {} · {} {}",
                tr(Msg::UsageTableTokens),
                exact_amount(v.tokens),
                tr(Msg::CommonCostUsd),
                detailed_cost(v),
                tr(Msg::CommonSessions),
                sessions(v),
            );
            let local_path = match &item.key {
                Bucket::Repo(Some((id, _))) => self.usage.workspace_lookup.path_for_repo(id),
                Bucket::Worktree(id, _, _) => self.usage.workspace_lookup.path_for_worktree(id),
                Bucket::Folder(Some((id, _)), _) => self.usage.workspace_lookup.path_for_folder(id),
                _ => None,
            };
            if let Some(path) = local_path {
                detail.push('\n');
                detail.push_str(path);
            }
            let (display_name, badge_main, badge_deleted, parent_repo) = match &item.key {
                Bucket::Worktree(id, raw_name, deleted)
                    if super::quota_breakdown::label_for_unknown_or_non_git(id).is_none() =>
                {
                    let is_main = self
                        .usage
                        .workspace_lookup
                        .worktree_meta(id)
                        .and_then(|(m, _)| m)
                        == Some(true);
                    (raw_name.clone(), is_main, *deleted, None)
                }
                Bucket::Folder(Some((id, raw_name)), deleted) => {
                    let repo = self
                        .usage
                        .workspace_lookup
                        .folder_parent_repo(id)
                        .map(str::to_owned);
                    (raw_name.clone(), false, *deleted, repo)
                }
                _ => (name.clone(), false, false, None),
            };
            let title_row = row()
                .min_w_0()
                .gap(px(5.))
                .overflow_hidden()
                .child(
                    txt(display_name, 12., if badge_deleted { SUB } else { TEXT })
                        .min_w_0()
                        .truncate(),
                )
                .when(badge_main, |r| {
                    r.child(tag(super::quota_breakdown::main_badge_text(), ACCENT))
                })
                .when_some(parent_repo, |r, repo| r.child(tag(repo, SUB)))
                .when(badge_deleted, |r| {
                    r.child(tag(super::quota_breakdown::deleted_badge_text(), MUTED))
                });
            let mut name_cell = col().flex_1().min_w_0().child(title_row);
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
                (None, Some(n)) => format!("{n} {}", tr(Msg::UsageTableReqShort)),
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
                                tr(Msg::UsageTableTrend),
                                false,
                                c,
                                move |b, w, c| {
                                    b.open_usage_table_row(trend_key.clone(), prior, true, w, c);
                                },
                            )
                            .w(px(trend_btn_w))
                            .px(px(4.))
                            .overflow_hidden()
                            .tooltip(tip(tr(Msg::UsageTableTrend))),
                        )
                    })
                    .child(
                        compact_button(
                            format!("copy-usage-{idx}"),
                            tr(Msg::CommonCopy),
                            false,
                            c,
                            move |_, _, c| {
                                c.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                            },
                        )
                        .w(px(copy_btn_w))
                        .px(px(4.))
                        .overflow_hidden()
                        .tooltip(tip(tr(Msg::CommonCopy))),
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
            .child(title(tr(Msg::UsageTableSessionDetailLower)))
            .child(div().flex_1());
        head = head.child(compact_button(
            "usage-close-detail",
            tr(Msg::CommonClose),
            false,
            c,
            |b, w, c| b.back_usage(w, c),
        ));
        let mut body = col().gap(px(6.)).px(px(12.)).py(px(9.));
        if let Bucket::Session(client_id, Some(id)) = key {
            let id = id.clone();
            body = body
                .child(section(tr(Msg::UsageTableSessionId)))
                .child(mono(id.clone(), 12., TEXT))
                .child(row().gap(px(5.)).child(compact_button(
                    "copy-session-id",
                    tr(Msg::UsageTableCopyId),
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
                    tr(Msg::UsageTableOpenInExplorer),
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
                body = body.child(txt(tr(Msg::UsageTableNoMatchingSession), 11.5, SUB));
            }
        } else {
            let explanation = if matches!(key, Bucket::Account(..)) {
                tr(Msg::UsageTableAccountTotalsNote)
            } else {
                tr(Msg::UsageTableNoSessionIdFromSource)
            };
            body = body.child(txt(explanation, 12., SUB));
        }
        if let Some(r) = r
            && let Some(d) = &r.detail
        {
            body = body
                .child(line())
                .child(section(tr(Msg::UsageTableSelectedPeriodTotals)))
                .child(mono(
                    format!(
                        "{} {}   ·   {}",
                        amount(d.summary.tokens),
                        tr(Msg::UsageTableTokensLower),
                        cost(&d.summary)
                    ),
                    15.,
                    TEXT,
                ))
                .child(txt(breakdown(&d.summary), 11., SUB))
                .child(txt(
                    format!(
                        "{}  {}    ·    {}  {}",
                        tr(Msg::UsageTableRecords),
                        d.summary.messages.or(d.summary.requests).unwrap_or(0),
                        tr(Msg::UsageTableCacheHit),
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
            body = body.child(section(tr(Msg::UsageTableModelProvider)));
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
                            tr(Msg::UsageTableTokensLower),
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
