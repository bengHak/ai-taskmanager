use super::*;
use super::{
    charts::{amount, cost, exact_amount, sessions},
    toolbar::{compact_button, group_name, label, strip},
};

pub(super) const PAGE: usize = 40;

pub(super) fn icon(key: &Bucket) -> AnyElement {
    let (source, p, m) = match key {
        Bucket::Model(p, m) => ("", Some(p.as_str()), Some(m.as_str())),
        Bucket::ClientModel(c, p, m) => (c.as_str(), Some(p.as_str()), Some(m.as_str())),
        Bucket::Provider(p) => ("", Some(p.as_str()), None),
        Bucket::Agent(c) | Bucket::Session(c, _) | Bucket::Account(c, _) => {
            (c.as_str(), None, None)
        }
        Bucket::Project(_) => return glyph("folder", VIOLET, 13.).into_any_element(),
        Bucket::Repo(Some((id, _))) if id != aitm::usage::quota_attribution::NON_GIT_REPO_ID => {
            return glyph("git-branch", ACCENT, 13.).into_any_element();
        }
        Bucket::Repo(_) => return glyph("folder", SUB, 13.).into_any_element(),
        Bucket::Worktree(_, _, deleted) => {
            return glyph("git-branch", if *deleted { MUTED } else { VIOLET }, 13.)
                .into_any_element();
        }
        Bucket::Folder(_, deleted) => {
            return glyph("folder", if *deleted { MUTED } else { VIOLET }, 13.).into_any_element();
        }
        _ => return glyph("clock", SUB, 13.).into_any_element(),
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

// The 2D Agents view keeps its table. Miniatures use the same time bins
// and one shared token scale as 3D, with gaps for absent observations.
fn agent_trend(grid: &dashboard::CategoryGrid, key: &Bucket, width: f32) -> Div {
    let mut strip = div().relative().w(px(width)).h(px(23.)).flex_none();
    let Ok(index) = grid
        .series
        .binary_search_by(|s| s.row.key.display_order(key))
    else {
        return strip;
    };
    let step = width / grid.intervals.len().max(1) as f32;
    let bar = (step * 0.72).clamp(1., 12.);
    for cell in &grid.series[index].cells {
        if let Some(value) = cell.values.tokens {
            let x = (f32::from(cell.column) + 0.5) * step;
            let h = (23. * value as f64 / grid.maxima[0].max(1.)) as f32;
            let mark = div().absolute().bottom_0();
            strip = strip.child(if value > 0 {
                mark.left(px(x - bar / 2.))
                    .w(px(bar))
                    .h(px(h.max(1.)))
                    .bg(rgb(ACCENT))
            } else {
                mark.left(px(x - 1.5))
                    .size(px(3.))
                    .rounded_full()
                    .border_1()
                    .border_color(rgb(SUB))
            });
        }
    }
    strip
}

impl Board {
    fn usage_page_to(&mut self, page: usize) {
        self.usage.location.page = page;
        self.usage.location.clear_target();
        self.usage.scroll.set_offset(Point::default());
    }

    pub(super) fn usage_table(
        &self,
        r: &Results,
        width: f32,
        w: &Window,
        c: &Context<Self>,
    ) -> Div {
        let loc = &self.usage.location;
        let q = &r.key.query;
        let count = r.table_len();
        let comparison = r.comparison.as_ref().and_then(comparison::State::report);
        let page = loc.page.min(count.saturating_sub(1) / PAGE);
        let mut out = col().w_full().bg(rgb(SURFACE_DIM));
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
            .py(px(8.))
            .px(px(12.))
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
        if f32::from(w.viewport_size().width) < split::MIN_WIDTH && r.paired() && !loc.table_only {
            head = head.child(compact_button(
                "usage-show-table",
                crate::charts::copy::view_table(),
                false,
                c,
                |b, _, _| {
                    b.usage.location.table_only = true;
                    b.usage.location.compact_table = true;
                },
            ));
        }
        if count > PAGE {
            head = head
                .child(compact_button(
                    "usage-prev",
                    tr(Msg::CommonPrev),
                    false,
                    c,
                    move |b, _, _| b.usage_page_to(page.saturating_sub(1)),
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
                    move |b, _, _| b.usage_page_to((page + 1).min((count - 1) / PAGE)),
                ));
        }
        out = out.child(head);
        let trend_col = r.key.screen == Screen::Models;
        let copy_width = if width >= 600. { 36. } else { 24. };
        let actions = copy_width + if trend_col { 30. } else { 0. };
        let mut style = w.text_style();
        style.font_weight = FontWeight::SEMIBOLD;
        let measure = |text: &str| {
            let line =
                w.text_system()
                    .layout_line(text, px(11.5), &[style.to_run(text.len())], None);
            f32::from(line.width).ceil() + 5.
        };
        let mut columns = vec![
            (Sort::Tokens, tr(Msg::UsageTableTokensCol), 62.0_f32),
            (
                Sort::Messages,
                if r.main.summary.requests.is_none() {
                    tr(Msg::DetailStepsMessages)
                } else {
                    tr(Msg::UsageTableRecords)
                },
                54.,
            ),
            (Sort::Cost, tr(Msg::CommonCostUsd), 80.),
            (Sort::Sessions, tr(Msg::CommonSessions), 46.),
        ];
        if trend_col || loc.breakdown {
            columns.push((Sort::CacheHit, tr(Msg::UsageTableCacheHit), 54.));
        }
        // Reserve the sort arrow even when inactive, so a sort never shifts
        // the neighbouring columns. Use the same grid for headings and rows.
        for (_, name, width) in &mut columns {
            *width = width.max(measure(&format!("{name} ↓")));
        }
        let mut change_width = measure(tr(Msg::UsageTableTokenChange)).max(86.);
        let unobserved = Metrics::default();
        let visible = r
            .table_rows()
            .enumerate()
            .skip(page * PAGE)
            .take(PAGE)
            .map(|(idx, (item, prior))| {
                let v = if prior.is_some() {
                    &unobserved
                } else {
                    &item.values
                };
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
                for ((_, _, width), val) in columns.iter_mut().zip(&vals) {
                    *width = width
                        .max(measure(val))
                        .max(7.0 * val.chars().count() as f32 + 3.);
                }
                let change = comparison.map(|report| report.change(&item.key, v.tokens));
                if let Some(delta) = &change {
                    change_width = change_width.max(delta.len() as f32 * 7. + 4.);
                }
                (idx, item, prior, v, vals, change)
            })
            .collect::<Vec<_>>();
        const GAP: f32 = 6.;
        let numeric_width = columns.iter().map(|(_, _, w)| w + GAP).sum::<f32>();
        let available = width - 26. - actions - GAP;
        let wrap_numbers = numeric_width > available;
        let stacked = available
            - numeric_width
            - if comparison.is_some() {
                change_width + GAP
            } else {
                0.
            }
            < if q.group == Group::Hour { 182. } else { 144. };
        let sparkline = q.group == Group::Agent && !r.key.report_3d && width >= 800.;
        let spark_width = (width * 0.17).min(208.);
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
                if v.target.is_none() {
                    b.usage_page_to(0);
                }
            })
            .bg(rgb(BG))
            .border_color(rgb(BG))
            .px(px(0.))
            .min_w_0()
            .overflow_hidden()
            .tooltip(tip(text))
        };
        let mut labels = row()
            .gap(px(GAP))
            .min_w_0()
            .child(heading(Sort::Name, tr(Msg::UsageTableNameInterval)).flex_1());
        if sparkline {
            labels = labels.child(
                txt(
                    format!(
                        "{} · {}",
                        tr(Msg::UsageTableTrend),
                        tr(Msg::UsageTableTokens)
                    ),
                    11.,
                    SUB,
                )
                .w(px(spark_width))
                .truncate(),
            );
        }
        let mut numbers = row()
            .flex_none()
            .gap(px(GAP))
            .justify_end()
            .when(wrap_numbers, |row| row.w_full().flex_wrap());
        for &(sort, name, width) in &columns {
            numbers = numbers.child(heading(sort, name).w(px(width)).justify_end());
        }
        if !stacked {
            labels = labels.child(numbers);
            numbers = row();
        }
        if comparison.is_some() {
            labels = labels.child(
                txt(tr(Msg::UsageTableTokenChange), 11.5, SUB)
                    .w(px(change_width))
                    .text_right(),
            );
        }
        let mut header = col()
            .flex_none()
            .bg(rgb(BG))
            .pl(px(13.))
            .pr(px(13. + actions + GAP))
            .py(px(2.))
            .child(labels)
            .relative()
            .when(copy_width > 24., |h| {
                h.child(
                    txt("JSON", 11., SUB)
                        .absolute()
                        .right(px(12.))
                        .top(px(5.))
                        .w(px(copy_width))
                        .text_center(),
                )
            });
        if stacked {
            header = header.child(numbers);
        }
        out = out.child(header).child(line());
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
            return out.child(strip().py(px(13.)).child(txt(message, 12., SUB)).child(
                compact_button("usage-empty-action", action, false, c, move |b, w, c| {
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
                }),
            ));
        }
        if q.group == Group::Agent {
            out = out.child(
                txt(tr(Msg::UsageTableAgentShareNote), 11., SUB)
                    .px(px(14.))
                    .py(px(4.)),
            );
        }
        let mut rows = div()
            .id("usage-rows")
            .debug_selector(|| "usage-rows".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.usage.scroll);
        let linked_key = loc.linked(self.usage.chart_hover.as_ref(), w);
        for (idx, item, prior, v, vals, change) in visible {
            let key = item.key.clone();
            let name = label(&key);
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
                cost(v),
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
                        .flex_shrink_1()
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
            let selected = linked_key
                .as_ref()
                .is_some_and(|(k, period)| k == &key && *period == prior);
            let focus = loc.focus_for(false, &key, c);
            let hover_key = key.clone();
            let mut label_line = row()
                .gap(px(GAP))
                .min_w_0()
                .map(|line| {
                    if r.key.report_3d
                        && let Some((series_id, color)) = r.categories.as_ref().and_then(|grid| {
                            crate::charts::skyline3d::lane_color(grid, loc.series_page, idx)
                        })
                    {
                        line.child(
                            mono(format!("#{series_id}"), 11., color)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                    } else {
                        line.child(icon(&item.key))
                    }
                })
                .child(name_cell);
            if sparkline && let Some(grid) = &r.categories {
                label_line = label_line.child(agent_trend(grid, &item.key, spark_width));
            }
            let mut numbers = row()
                .flex_none()
                .gap(px(GAP))
                .justify_end()
                .when(wrap_numbers, |row| row.w_full().flex_wrap());
            for ((sort, _, width), val) in columns.iter().zip(vals) {
                numbers = numbers.child(
                    mono(
                        val,
                        11.5,
                        if *sort == Sort::Cost && v.unpriced + v.partial > 0 {
                            AMBER
                        } else {
                            TEXT_SOFT
                        },
                    )
                    .w(px(*width))
                    .text_right(),
                );
            }
            if !stacked {
                label_line = label_line.child(numbers);
                numbers = row();
            }
            if let Some(change) = change {
                label_line =
                    label_line.child(mono(change, 11.5, TEXT).w(px(change_width)).text_right());
            }
            let item_button = raw_control(
                format!("usage-row-{idx}"),
                accessible_name,
                selected,
                c,
                move |b, w, c| {
                    b.usage.location.focus_for(false, &key, c).focus(w, c);
                    b.open_usage_table_row(key.clone(), prior, false, w, c);
                },
            )
            .track_focus(&focus)
            .when(q.group.time() && prior.is_none(), |d| {
                d.on_hover(c.listener(move |b, on: &bool, _, c| {
                    if *on {
                        b.usage.chart_hover = Some(hover_key.clone());
                    } else if b.usage.chart_hover.as_ref() == Some(&hover_key) {
                        b.usage.chart_hover = None;
                    }
                    c.notify();
                }))
            })
            .flex_1()
            .min_w_0()
            .bg(rgb(if selected { SELECTED } else { SURFACE }))
            .border_color(rgb(if selected { ACCENT } else { SURFACE }))
            .rounded(px(0.))
            .aria_selected(selected)
            .debug_selector(move || format!("usage-row-{idx}"))
            .h(px(if q.group == Group::Agent
                || count <= 10 && width < 800. && w.viewport_size().height >= px(760.)
            {
                40.
            } else {
                32.
            } + if wrap_numbers {
                44.
            } else if stacked {
                18.
            } else {
                0.
            }))
            .when(!selected, |d| d.hover(|s| s.bg(rgb(HOVER))))
            .focus_visible(|s| s.border_color(rgb(TEXT)).bg(rgb(FOCUS)))
            .child(
                col()
                    .flex_1()
                    .child(label_line)
                    .when(stacked, |col| col.child(numbers)),
            )
            .when(q.group.time(), |b| b.aria_label(detail.clone()))
            .when(!q.group.time(), |b| b.aria_description(detail.clone()))
            .tooltip(tip(detail));
            let trend_key = item.key.clone();
            let copy = serde_json::to_string(item).unwrap_or_default();
            let mut table_row = col().child(
                row()
                    .w_full()
                    .bg(rgb(if selected { SELECTED } else { SURFACE }))
                    .px(px(12.))
                    .gap(px(GAP))
                    .child(item_button)
                    .when(trend_col, |row| {
                        row.child(
                            control(
                                format!("model-trend-{idx}"),
                                tr(Msg::UsageTableTrend),
                                false,
                                c,
                                move |b, w, c| {
                                    b.open_usage_table_row(trend_key.clone(), prior, true, w, c);
                                },
                            )
                            .size(px(24.))
                            .justify_center()
                            .bg(transparent_black())
                            .border_color(transparent_black())
                            .child(glyph("chart-no-axes-combined", SUB, 14.))
                            .tooltip(tip(tr(Msg::UsageTableTrend))),
                        )
                    })
                    .child(
                        control(
                            format!("copy-usage-{idx}"),
                            tr(Msg::UsageTableCopyRow),
                            false,
                            c,
                            move |_, _, c| {
                                c.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                            },
                        )
                        .debug_selector(move || format!("copy-usage-{idx}"))
                        .w(px(copy_width))
                        .h(px(24.))
                        .justify_center()
                        .bg(transparent_black())
                        .border_color(transparent_black())
                        .child(glyph("copy", SUB, 13.))
                        .tooltip(tip(tr(Msg::UsageTableCopyRow))),
                    ),
            );
            if loc.breakdown {
                table_row = table_row.child(
                    txt(breakdown(v), 11., SUB)
                        .whitespace_normal()
                        .px(px(16.))
                        .py(px(4.)),
                );
            }
            rows = rows.child(table_row.child(line()));
        }
        out.child(
            rows.child(
                txt(tr(Msg::UsageChartsTokscaleFooter), 11., MUTED)
                    .whitespace_normal()
                    .px(px(12.))
                    .py(px(8.)),
            ),
        )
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
                            b.open_monitor_session(link.clone(), w, c);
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
