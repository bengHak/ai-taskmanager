use super::*;
use monitor::{
    GROUP_ORDER, IssueCause, RowTps, acknowledged_issue_label, category, context, observation_time,
    waiting_reason,
};

pub(super) struct ExplorerRow<'a> {
    session: &'a Session,
    depth: usize,
    last_sibling: bool,
    child_count: usize,
    total_children: usize,
    open: bool,
    context_only: bool,
    hidden_attention: usize,
}

impl ExplorerRow<'_> {
    pub(super) fn key(&self) -> Key {
        (self.session.source.clone(), self.session.id.clone())
    }

    pub(super) fn matches_key(&self, key: &Key) -> bool {
        self.session.source == key.0 && self.session.id == key.1
    }
}

fn outline_core<'a, T: std::borrow::Borrow<Session>>(
    sessions: &'a [T],
    lookup: impl Fn(&str, &str) -> Option<usize>,
    matching: impl IntoIterator<Item = &'a Session>,
    collapsed: &BTreeSet<Key>,
    reveal: bool,
    attention: impl Fn(&Session) -> bool,
) -> Vec<ExplorerRow<'a>> {
    let mut parents: Vec<_> = sessions
        .iter()
        .map(|s| {
            let s = s.borrow();
            s.parent_id().and_then(|id| lookup(&s.source, id))
        })
        .collect();
    let mut roots = vec![None; sessions.len()];
    let mut visiting = vec![false; sessions.len()];
    for first in 0..sessions.len() {
        let mut path = Vec::new();
        let mut i = first;
        let root = loop {
            if let Some(root) = roots[i] {
                break root;
            }
            visiting[i] = true;
            path.push(i);
            match parents[i] {
                Some(parent) if !visiting[parent] => i = parent,
                _ => {
                    // An incomplete or cyclic observation has a visible root.
                    parents[i] = None;
                    break i;
                }
            }
        };
        for i in path {
            roots[i] = Some(root);
            visiting[i] = false;
        }
    }

    let mut included = vec![false; sessions.len()];
    let mut matches = vec![false; sessions.len()];
    let mut included_roots = vec![false; sessions.len()];
    let mut order = Vec::new();
    let mut root_order = Vec::new();
    for s in matching {
        let Some(i) = lookup(&s.source, &s.id) else {
            continue;
        };
        matches[i] = true;
        order.push(i);
        if let Some(root) = roots[i]
            && !std::mem::replace(&mut included_roots[root], true)
        {
            root_order.push(root);
        }
        let mut ancestor = Some(i);
        while let Some(j) = ancestor {
            if std::mem::replace(&mut included[j], true) {
                break;
            }
            ancestor = parents[j];
        }
    }
    order.extend((0..sessions.len()).filter(|&i| included[i] && !matches[i]));
    let mut children = vec![Vec::new(); sessions.len()];
    let mut total_children = vec![0; sessions.len()];
    for &parent in parents.iter().flatten() {
        total_children[parent] += 1;
    }
    for i in order {
        if let Some(parent) = parents[i] {
            children[parent].push(i);
        }
    }

    // Traverse every included node once so collapsed parents can report pending descendants.
    let mut all = Vec::with_capacity(sessions.len());
    let mut stack: Vec<_> = root_order
        .into_iter()
        .rev()
        .map(|i| (i, 0, false))
        .collect();
    while let Some((i, depth, last)) = stack.pop() {
        all.push((i, depth, last));
        stack.extend(
            children[i]
                .iter()
                .enumerate()
                .rev()
                .map(|(position, &child)| (child, depth + 1, position + 1 == children[i].len())),
        );
    }
    let mut pending = vec![0; sessions.len()];
    for &(i, _, _) in all.iter().rev() {
        if let Some(parent) = parents[i] {
            pending[parent] +=
                pending[i] + usize::from(matches[i] && attention(sessions[i].borrow()));
        }
    }
    let mut hidden_below = None;
    all.into_iter()
        .filter_map(|(i, depth, last_sibling)| {
            if hidden_below.is_some_and(|parent_depth| depth > parent_depth) {
                return None;
            }
            let s = sessions[i].borrow();
            let open = reveal
                || collapsed.is_empty()
                || children[i].is_empty()
                || !collapsed.contains(&(s.source.clone(), s.id.clone()));
            hidden_below = (!open).then_some(depth);
            Some(ExplorerRow {
                session: s,
                depth,
                last_sibling,
                child_count: children[i].len(),
                total_children: total_children[i],
                open,
                context_only: !matches[i],
                hidden_attention: if open { 0 } else { pending[i] },
            })
        })
        .collect()
}

pub(super) fn outline_indexed<'a>(
    data: &'a feed::FeedSnapshot,
    matching: impl IntoIterator<Item = &'a Session>,
    collapsed: &BTreeSet<Key>,
    reveal: bool,
    attention: impl Fn(&Session) -> bool,
) -> Vec<ExplorerRow<'a>> {
    outline_core(
        data.sessions.as_slice(),
        |source, id| {
            data.session_index
                .get(source)
                .and_then(|m| m.get(id))
                .copied()
        },
        matching,
        collapsed,
        reveal,
        attention,
    )
}

#[cfg(test)]
pub(super) fn outline<'a>(
    sessions: &'a [Session],
    matching: impl IntoIterator<Item = &'a Session>,
    collapsed: &BTreeSet<Key>,
    reveal: bool,
    attention: impl Fn(&Session) -> bool,
) -> Vec<ExplorerRow<'a>> {
    let index: std::collections::HashMap<(&str, &str), usize> = sessions
        .iter()
        .enumerate()
        .map(|(i, s)| ((s.source.as_str(), s.id.as_str()), i))
        .collect();
    outline_core(
        sessions,
        |source, id| index.get(&(source, id)).copied(),
        matching,
        collapsed,
        reveal,
        attention,
    )
}

pub(super) struct Columns {
    #[cfg(test)]
    pub(super) dense: bool,
    pub(super) show_metrics: bool,
    pub(super) show_action: bool,
    pub(super) pad_x: f32,
    pub(super) lead_x: f32,
    pub(super) gap: f32,
    pub(super) source: f32,
    pub(super) state: f32,
    pub(super) metrics: f32,
    pub(super) activity: f32,
    pub(super) action: f32,
}

impl Columns {
    pub(super) fn for_width(width: f32, detail_open: bool, loc: Locale) -> Self {
        let width = width.max(0.);
        let dense = width < 820.;
        let show_metrics = width >= 960.;
        let show_action = !detail_open && width >= 760.;
        Self {
            #[cfg(test)]
            dense,
            show_metrics,
            show_action,
            pad_x: if dense {
                density::PAGE_PAD_X_COMPACT
            } else {
                density::PAGE_PAD_X
            },
            lead_x: if dense { 8. } else { 12. },
            gap: if dense { 8. } else { 10. },
            source: if dense {
                (width * 0.21).clamp(116., 180.)
            } else {
                (width * 0.17).clamp(138., 224.)
            },
            state: if dense {
                (width * 0.17).clamp(96., 136.)
            } else {
                (width * 0.13).clamp(112., 156.)
            },
            metrics: if show_metrics { 124. } else { 0. },
            activity: if dense {
                if loc == Locale::Fr {
                    92.
                } else if loc.is_cjk() {
                    74.
                } else {
                    86.
                }
            } else if loc == Locale::Fr {
                104.
            } else if loc.is_cjk() {
                90.
            } else {
                96.
            },
            action: if show_action {
                if loc.is_cjk() { 84. } else { 96. }
            } else {
                0.
            },
        }
    }

    fn heading(&self) -> Div {
        let mut h = table_heading()
            .px(px(self.pad_x))
            .gap(px(self.gap))
            .child(
                txt(tr(Msg::CommonSession), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_1(),
            )
            .child(
                txt(tr(Msg::ExplorerToolBranchCol), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(self.source)),
            )
            .child(
                txt(tr(Msg::CommonStatus), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(self.state)),
            );
        if self.show_metrics {
            h = h.child(
                txt(tr(Msg::ExplorerTpsContextCol), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(self.metrics))
                    .text_right(),
            );
        }
        h = h.child(
            txt(tr(Msg::ExplorerLastActivityCol), 11., MUTED)
                .font_weight(FontWeight::SEMIBOLD)
                .w(px(self.activity))
                .text_right(),
        );
        if self.show_action {
            h = h.child(
                txt(tr(Msg::MonitorAction), 11., DIM)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(self.action))
                    .text_right(),
            );
        }
        h
    }
}

pub(super) fn explorer_heading(width: f32, detail_open: bool) -> Div {
    Columns::for_width(width, detail_open, locale()).heading()
}

impl Board {
    fn reveal_parents_for(&self, has_query: bool) -> bool {
        self.has_active_group_filter() || has_query || self.source.is_some()
    }

    fn explorer_rows_from<'a>(
        &self,
        data: &'a feed::FeedSnapshot,
        groups: &[Vec<&'a Session>; 5],
        reveal: bool,
    ) -> Vec<ExplorerRow<'a>> {
        outline_indexed(
            data,
            GROUP_ORDER
                .into_iter()
                .filter(|&group| self.enabled(group))
                .flat_map(|group| groups[group].iter().copied()),
            &self.collapsed_parents,
            reveal,
            |s| self.has_active_issue(s) || matches!(category(s), 0 | 2 | 3),
        )
    }

    pub(super) fn explorer_rows(&self, c: &App) -> Vec<ExplorerRow<'_>> {
        let query = self.query(c);
        let groups = self.groups_for(&self.data, &query);
        self.explorer_rows_from(
            &self.data,
            &groups,
            self.reveal_parents_for(!query.is_empty()),
        )
    }

    pub(super) fn first_explorer_match(&self, c: &App) -> Option<Key> {
        self.explorer_rows(c)
            .into_iter()
            .find(|r| !r.context_only)
            .map(|r| r.key())
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn explorer(
        &self,
        board: Div,
        data: &feed::FeedSnapshot,
        groups: &[Vec<&Session>; 5],
        query: &str,
        width: f32,
        w: &Window,
        c: &Context<Self>,
    ) -> Div {
        let reveal = self.reveal_parents_for(!query.is_empty());
        let rows = self.explorer_rows_from(data, groups, reveal);
        let current = rows
            .iter()
            .find(|r| {
                self.row_focus
                    .get(&r.key())
                    .is_some_and(|f| f.is_focused(w))
            })
            .or_else(|| {
                self.selected
                    .as_ref()
                    .and_then(|k| rows.iter().find(|r| r.matches_key(k)))
            })
            .or_else(|| {
                rows.iter().find(|r| {
                    !r.context_only
                        && (self.has_active_issue(r.session)
                            || matches!(category(r.session), 0 | 2 | 3))
                })
            })
            .or_else(|| rows.first());
        let selected = current.map(ExplorerRow::key);
        let columns = Columns::for_width(width, self.detail, locale());
        let at = now();
        let list = col()
            .id("board-rows")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.board_scroll)
            .children(rows.iter().map(|r| {
                self.explorer_row(
                    r,
                    &columns,
                    at,
                    selected.as_ref().is_some_and(|k| r.matches_key(k)),
                    reveal,
                    c,
                )
            }));
        let issue_bar = (self.enabled(3) && !groups[3].is_empty()).then(|| {
            let issue_keys = self.ackable_issue_keys(groups);
            let count = groups[3].len();
            row()
                .h(px(density::ISSUE_STRIP_H))
                .flex_none()
                .px(px(columns.pad_x))
                .gap(px(6.))
                .bg(tint(RED, 0.08))
                .border_b_1()
                .border_color(tint(RED, 0.24))
                .child(glyph("unplug", RED, 13.))
                .child(
                    txt(
                        plural(
                            Msg::ExplorerIssueCountOne,
                            Msg::ExplorerIssueCountOther,
                            count,
                        ),
                        11.5,
                        RED_SOFT,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                )
                .child(div().flex_1())
                .child(self.issue_doctor_button("explorer-open-doctor", c))
                .when(!issue_keys.is_empty(), |bar| {
                    bar.child(
                        button(
                            "explorer-ack-all-issues",
                            fmt(
                                Msg::MonitorAckIssues,
                                &[("count", &issue_keys.len().to_string())],
                            ),
                            false,
                            c,
                            move |b, _, c| b.ack_all_issues(issue_keys.clone(), c),
                        )
                        .h(px(20.))
                        .px(px(7.))
                        .text_size(px(11.))
                        .tooltip(tip({
                            let count_s = count.to_string();
                            fmt(Msg::MonitorAckAllIssuesTooltip, &[("count", &count_s)])
                        })),
                    )
                })
        });
        board
            .children(issue_bar)
            .child(columns.heading())
            .child(list)
    }

    fn explorer_row(
        &self,
        node: &ExplorerRow<'_>,
        columns: &Columns,
        at: i64,
        selected: bool,
        reveal: bool,
        c: &Context<Self>,
    ) -> Div {
        let s = node.session;
        let key = node.key();
        let name = s.name();
        let source = source_label(s);
        let branch = branch_label(s);
        let lost = self.observation_lost(s);
        let acked_issue = !self.collector_lost(s) && s.issue_acknowledged();
        let paused = self.data.is_paused(&s.source);
        let unread = unread_count(s);
        let reason = waiting_reason(s);
        let (status, color) = if lost {
            (
                self.observation_issue(s).to_owned(),
                if self.status.is_none() && paused {
                    AMBER
                } else {
                    RED
                },
            )
        } else if acked_issue {
            (acknowledged_issue_label(s).to_owned(), SUB)
        } else if let Some(reason) = reason {
            (reason.to_owned(), AMBER)
        } else if unread > 0 && category(s) == 2 {
            (
                plural(
                    Msg::CommonUnreadCountOne,
                    Msg::CommonUnreadCountOther,
                    unread,
                ),
                BLUE,
            )
        } else {
            (s.phase().label().to_owned(), tone(s.phase()))
        };
        let parent = parent_caption(&self.data, s);
        let unmeasured = tr(Msg::CommonUnmeasured);
        let row_tps = RowTps::read(s, at, self.status.is_none() && !paused);
        let tps = row_tps.map_or_else(|| unmeasured.into(), RowTps::description);
        let ctx = context(s);
        let ctx_pct = monitor::percent(s);
        let ctx_warn = ctx_pct.is_some_and(|n| n >= 80.);
        let activity_at = s
            .local
            .as_ref()
            .and_then(|d| d.activity_at)
            .unwrap_or(s.progress);
        let time = if activity_at <= 0 {
            "—".into()
        } else if at - activity_at < 60_000 {
            tr(Msg::CommonJustNow).into()
        } else {
            let span = elapsed(at - activity_at);
            fmt(Msg::CommonAgo, &[("span", &span)])
        };
        let display_name = session_label(s);
        let mut row_label = format!(
            "{display_name} · {source} · {status}{}{}{} · {} {ctx} · TPS {tps}",
            branch.map_or_else(String::new, |branch| format!(" · {branch}")),
            parent
                .as_ref()
                .map_or_else(String::new, |p| format!(" · {p}")),
            if node.context_only {
                tr(Msg::ExplorerParentContextSuffix)
            } else {
                ""
            },
            tr(Msg::CommonContext),
        );
        let color = if node.context_only { MUTED } else { color };

        let root_hint = (node.depth == 0)
            .then(|| parent.as_deref().or_else(|| session_folder_prefix(s)))
            .flatten();
        let prompt = (!node.context_only)
            .then(|| monitor::row_prompt_text(self.session_prompt(s)))
            .flatten();
        let has_meta = root_hint.is_some() || node.total_children > 0 || node.context_only;
        let summary = (!node.context_only).then(|| self.summary_line(s)).flatten();
        let (mut row_height, mut connector_top) = explorer_row_height(prompt.is_some(), has_meta);
        if let Some(text) = &summary {
            row_label.push_str(&format!(" · {}", text.text));
            if !text.inline {
                row_height += 16.;
                connector_top += 8.;
            }
        }
        let label = col()
            .flex_1()
            .min_w_0()
            .gap(px(if prompt.is_some() && has_meta {
                1.
            } else {
                1.5
            }))
            .child(
                row()
                    .min_w_0()
                    .gap(px(6.))
                    .child(
                        txt(
                            name.to_owned(),
                            13.,
                            if node.context_only { SUB } else { TEXT },
                        )
                        .font_weight(FontWeight::SEMIBOLD)
                        .min_w_0()
                        .flex_shrink_1()
                        .truncate(),
                    )
                    .when_some(summary.as_ref().filter(|s| s.inline), |r, line| {
                        r.child(
                            txt(line.text.clone(), 10.5, line.color)
                                .max_w(relative(0.48))
                                .truncate(),
                        )
                    }),
            )
            .when_some(prompt, |label, text| {
                label.child(txt(text, 11.5, PROMPT).min_w_0().w_full().truncate())
            })
            .when(has_meta, |label| {
                label.child(
                    row()
                        .gap(px(4.))
                        .min_w_0()
                        .when(node.context_only, |r| {
                            r.child(tag(tr(Msg::ExplorerParentContext), MUTED))
                        })
                        .when_some(root_hint.filter(|_| !node.context_only), |r, hint| {
                            r.child(mono(hint.to_owned(), 10.5, DIM).flex_shrink_1().truncate())
                        })
                        .when(node.total_children > 0, |r| {
                            let prefix = tr(Msg::ExplorerSub);
                            let count = if node.child_count < node.total_children {
                                format!("{prefix} {}/{}", node.child_count, node.total_children)
                            } else {
                                format!("{prefix} {}", node.total_children)
                            };
                            r.child(tag(count, MUTED))
                        })
                        .when(node.hidden_attention > 0, |r| {
                            r.child(tag(
                                format!(
                                    "{} {}",
                                    tr(Msg::ExplorerAttentionCol),
                                    node.hidden_attention
                                ),
                                AMBER,
                            ))
                        }),
                )
            });
        let branch = branch.map(|branch| {
            row()
                .gap(px(4.))
                .min_w_0()
                .child(glyph("git-branch", DIM, 10.5))
                .child(
                    mono(branch.to_owned(), 10.5, DIM)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
        });
        let ax_key = key.clone();
        let click_key = key.clone();
        let entity = c.weak_entity();
        let mut primary = row()
            .id(format!("session-{}-{}", s.source, s.id))
            .when_some(summary.as_ref().filter(|s| !s.inline), |r, line| {
                r.relative().pb(px(16.)).child(
                    txt(line.text.clone(), 11.5, line.color)
                        .absolute()
                        .bottom(px(3.))
                        .left_0()
                        .right_0()
                        .truncate(),
                )
            })
            .role(Role::Button)
            .aria_label(row_label.clone())
            .tooltip(tip(format!("{row_label}\n{}", observation_time(s))))
            .aria_selected(selected)
            .track_focus(&self.row_focus[&key])
            .tab_stop(true)
            .h_full()
            .flex_1()
            .min_w_0()
            .gap(px(columns.gap))
            .cursor_pointer()
            .focus_visible(|r| r.border_color(rgb(ACCENT)))
            .border_1()
            .border_color(gpui::transparent_black())
            .on_click(c.listener(move |b, _, w, c| {
                b.select(click_key.clone());
                if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                    b.root.focus(w, c);
                } else if let Some(focus) = b.row_focus.get(&click_key) {
                    focus.focus(w, c);
                }
                c.notify();
            }))
            .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                let _ = entity.update(c, |b, c| {
                    b.select(ax_key.clone());
                    if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                        b.root.focus(w, c);
                    } else if let Some(focus) = b.row_focus.get(&ax_key) {
                        focus.focus(w, c);
                    }
                    c.notify();
                });
            })
            .child(label)
            .child(
                col()
                    .gap(px(1.5))
                    .w(px(columns.source))
                    .flex_none()
                    .child(provider_icon::session_meta_row(
                        s, 12., 12., TEXT_SOFT, false, false, None,
                    ))
                    .children(branch),
            )
            .child(
                col()
                    .gap(px(2.))
                    .w(px(columns.state))
                    .flex_none()
                    .child(
                        row().min_w_0().child(
                            row()
                                .gap(px(5.))
                                .px(px(6.))
                                .py(px(2.))
                                .rounded(px(5.))
                                .bg(tint(color, 0.14))
                                .border_1()
                                .border_color(tint(color, 0.30))
                                .min_w_0()
                                .child(dot(color))
                                .child(
                                    txt(status, 11., soft_color(color))
                                        .font_weight(FontWeight::MEDIUM)
                                        .flex_shrink_1()
                                        .min_w_0()
                                        .truncate(),
                                ),
                        ),
                    )
                    .when(!columns.show_metrics && ctx_warn, |p| {
                        p.child(
                            mono(
                                format!(
                                    "! {}",
                                    fmt(
                                        Msg::AttentionCtxPct,
                                        &[("pct", ctx.trim_end_matches('%'))]
                                    )
                                ),
                                11.,
                                AMBER_SOFT,
                            )
                            .font_weight(FontWeight::SEMIBOLD)
                            .whitespace_nowrap()
                            .pl(px(3.)),
                        )
                    }),
            );
        if columns.show_metrics {
            let (tps_text, tps_color) = match row_tps {
                Some(v) => {
                    let (text, live) = v.compact_text();
                    (text, if live { GREEN } else { DIM })
                }
                None => ("—".into(), DIM),
            };
            let mut metrics_cell = col()
                .w(px(columns.metrics))
                .flex_none()
                .gap(px(2.))
                .items_end()
                .child(mono(tps_text, 11., tps_color).truncate());
            if let Some(pct) = ctx_pct {
                let pct_text = if ctx_warn {
                    format!("! {pct:.0}%")
                } else {
                    format!("{pct:.0}%")
                };
                metrics_cell = metrics_cell.child(
                    row()
                        .w_full()
                        .gap(px(5.))
                        .justify_end()
                        .child(
                            div()
                                .flex_1()
                                .h(px(4.))
                                .rounded_full()
                                .overflow_hidden()
                                .bg(rgb(TRACK))
                                .child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .w(relative((pct / 100.).clamp(0., 1.) as f32))
                                        .bg(rgb(if ctx_warn { AMBER } else { ACCENT })),
                                ),
                        )
                        .child(mono(pct_text, 10.5, if ctx_warn { AMBER } else { SUB })),
                );
            } else if ctx != "—" {
                metrics_cell = metrics_cell.child(mono(ctx.clone(), 10.5, MUTED).truncate());
            }
            primary = primary.child(metrics_cell);
        }
        primary = primary.child(
            col()
                .gap(px(1.5))
                .w(px(columns.activity))
                .flex_none()
                .items_end()
                .child(mono(time, 11.5, SUB).whitespace_nowrap())
                .when(!columns.show_metrics && tps != unmeasured, |p| {
                    p.child(mono(tps, 10.5, DIM).truncate())
                }),
        );

        let indent = (node.depth.min(5) as f32) * 14.;
        let icon = if node.total_children > 0 && !lost && !(unread > 0 && category(s) == 2) {
            "git-branch"
        } else {
            phase_icon(s.phase(), lost, unread > 0 && category(s) == 2, s)
        };
        let action = key.clone();
        let disclose = if node.child_count == 0 || reveal {
            div()
                .w(px(18.))
                .flex_none()
                .when(node.child_count > 0, |r| {
                    r.child(glyph("chevron-down", MUTED, 12.))
                })
                .into_any_element()
        } else {
            control(
                format!("tree-{}-{}", s.source, s.id),
                fmt(
                    if node.open {
                        Msg::ExplorerCollapseSubsessions
                    } else {
                        Msg::ExplorerExpandSubsessions
                    },
                    &[("name", &display_name)],
                ),
                false,
                c,
                move |b, _, _| {
                    if !b.collapsed_parents.remove(&action) {
                        b.collapsed_parents.insert(action.clone());
                    }
                },
            )
            .aria_expanded(node.open)
            .h(px(22.))
            .w(px(18.))
            .justify_center()
            .bg(gpui::transparent_black())
            .border_color(gpui::transparent_black())
            .child(glyph(
                if node.open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                SUB,
                12.,
            ))
            .into_any_element()
        };
        let pad_x = columns.pad_x;
        let lead_x = columns.lead_x;
        let mut r = row()
            .relative()
            .w_full()
            .h(px(row_height))
            .flex_none()
            .pl(px(lead_x + indent))
            .pr(px(pad_x))
            .gap(px(6.))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE))
            .bg(rgb(if selected { SELECTED } else { BG }))
            .hover(move |r| {
                if selected {
                    r.bg(rgb(SELECTED))
                } else if lost {
                    r.bg(tint(RED, 0.085))
                } else {
                    r.bg(rgb(SURFACE))
                }
            })
            .when(selected, |r| {
                r.child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(px(3.))
                        .bg(rgb(ACCENT)),
                )
            })
            .when(node.depth > 0, |r| {
                r.child(
                    div()
                        .absolute()
                        .left(px(lead_x + indent))
                        .top_0()
                        .h(relative(if node.last_sibling { 0.5 } else { 1. }))
                        .w(px(1.))
                        .bg(rgb(BORDER_NODE)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(lead_x + indent))
                        .top(px(connector_top))
                        .w(px(12.))
                        .h(px(1.))
                        .bg(rgb(BORDER_NODE)),
                )
            })
            .child(disclose)
            .child(icon_badge(
                icon,
                color,
                density::ICON_BADGE_ROW,
                density::ICON_GLYPH_ROW,
            ))
            .child(primary);
        if columns.show_action {
            let kind = category(s);
            let cause = self.issue_cause(s);
            let browser = Self::original(s).is_some();
            let quick = if lost {
                match cause {
                    Some(IssueCause::CollectorOffline) => Some(tr(Msg::CommonRestartShort)),
                    Some(IssueCause::Paused) => Some(tr(Msg::CommonResume)),
                    _ => Some(tr(Msg::CommonCheckLink)),
                }
            } else if kind == 2 {
                Some(tr(Msg::CommonViewResult))
            } else if kind == 3 {
                Some(tr(Msg::CommonAckIssue))
            } else if selected {
                Some(tr(Msg::CommonOpenDetail))
            } else if browser {
                Some(tr(Msg::CommonOpenTabArrow))
            } else {
                None
            };
            let mut action_slot = row()
                .justify_end()
                .ml(px((columns.gap - 6.).max(0.)))
                .w(px(columns.action))
                .flex_none();
            if let Some(btn_label) = quick {
                let id = format!("explorer-action-{}-{}", s.source, s.id);
                let action_key = key.clone();
                let open_detail_only = !lost && kind != 2 && kind != 3 && selected;
                action_slot = action_slot.child(
                    button(
                        id,
                        btn_label,
                        selected && open_detail_only,
                        c,
                        move |b, w, c| {
                            if lost {
                                match cause {
                                    Some(IssueCause::CollectorOffline) => {
                                        b.select(action_key.clone());
                                        if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                                            b.root.focus(w, c);
                                        }
                                        b.restart_collector(c);
                                    }
                                    Some(IssueCause::Paused) => {
                                        b.resume_observation(action_key.0.clone(), c);
                                    }
                                    _ => {
                                        b.select(action_key.clone());
                                        b.open_doctor(
                                            action_key.0.clone(),
                                            Some(action_key.1.clone()),
                                            c,
                                        );
                                    }
                                }
                            } else if kind == 3 {
                                b.ack_issue(&action_key, true, c);
                            } else if !open_detail_only && browser && kind != 2 {
                                b.select(action_key.clone());
                                b.open_original(action_key.clone(), c);
                            } else {
                                b.select(action_key.clone());
                                if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                                    b.root.focus(w, c);
                                }
                            }
                        },
                    )
                    .h(px(22.))
                    .px(px(7.))
                    .text_size(px(11.))
                    .aria_label(format!("{btn_label} · {display_name}")),
                );
            }
            r = r.child(action_slot);
        }
        r
    }
}

fn explorer_row_height(has_prompt: bool, has_meta: bool) -> (f32, f32) {
    match (has_prompt, has_meta) {
        (true, true) => (density::TREE_ROW_3, density::TREE_ROW_3 / 2.),
        (true, false) | (false, true) => (density::TREE_ROW_2, density::TREE_ROW_2 / 2.),
        (false, false) => (density::TREE_ROW_BASE, density::TREE_ROW_BASE / 2.),
    }
}

#[cfg(test)]
mod tests {
    use super::outline;
    use aitm::Session;
    use std::collections::BTreeSet;

    fn session(source: &str, id: &str, parent: Option<&str>) -> Session {
        Session {
            source: source.into(),
            id: id.into(),
            local: parent.map(|id| aitm::telemetry::LocalDetails {
                parent_session_id: Some(id.into()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn filtered_child_keeps_its_parent_and_reveals_collapsed_matches() {
        let sessions = [
            session("Codex", "root", None),
            session("Codex", "child", Some("root")),
            session("Other", "child", Some("root")),
            session("Codex", "other-child", Some("root")),
        ];
        let collapsed = BTreeSet::from([("Codex".into(), "root".into())]);
        let rows = outline(
            &sessions,
            [&sessions[1], &sessions[2]],
            &collapsed,
            true,
            |_| true,
        );
        assert_eq!(rows.iter().map(|r| r.depth).collect::<Vec<_>>(), [0, 1, 0]);
        assert!(rows[0].context_only);
        assert_eq!((rows[0].child_count, rows[0].total_children), (1, 2));
        assert!(!rows[2].context_only);
        let rows = outline(&sessions, &sessions, &collapsed, false, |_| true);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].hidden_attention, 2);
    }

    #[test]
    fn cyclic_parent_metadata_keeps_each_session_visible_once() {
        let sessions = [
            session("Codex", "first", Some("second")),
            session("Codex", "second", Some("first")),
            session("Codex", "third", Some("missing")),
        ];
        let rows = outline(&sessions, &sessions, &BTreeSet::new(), false, |_| false);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.iter().map(|r| r.depth).collect::<Vec<_>>(), [0, 1, 0]);
    }

    #[test]
    fn explorer_row_height_expands_only_when_prompt_and_meta_coexist() {
        assert_eq!(super::explorer_row_height(false, false), (40., 20.));
        assert_eq!(super::explorer_row_height(true, false), (48., 24.));
        assert_eq!(super::explorer_row_height(false, true), (48., 24.));
        assert_eq!(super::explorer_row_height(true, true), (58., 29.));
    }

    #[test]
    fn tree_columns_leave_usable_session_column_with_right_sidebar_open() {
        use super::Columns;
        use crate::{COMPACT_BREAKPOINT, Locale, board_available_width};

        for loc in Locale::ALL {
            for (
                viewport,
                detail_open,
                expect_dense,
                expect_metrics,
                expect_action,
                min_session_w,
            ) in [
                (1440., false, false, true, true, 480.),
                (1440., true, false, true, false, 360.),
                (1280., true, false, false, false, 380.),
                (1060., true, true, false, false, 240.),
                (COMPACT_BREAKPOINT, true, true, false, false, 215.),
                (820., false, false, false, true, 240.),
            ] {
                let board_w = board_available_width(viewport, detail_open);
                let cols = Columns::for_width(board_w, detail_open, loc);
                assert_eq!(cols.dense, expect_dense, "viewport={viewport}");
                assert_eq!(cols.show_metrics, expect_metrics, "viewport={viewport}");
                assert_eq!(cols.show_action, expect_action, "viewport={viewport}");
                let fixed = cols.source
                    + cols.state
                    + cols.metrics
                    + cols.activity
                    + cols.action
                    + cols.lead_x
                    + cols.pad_x
                    + 18.
                    + 22.
                    + cols.gap * 6.;
                let session_w = board_w - fixed;
                assert!(
                    session_w >= min_session_w,
                    "viewport={viewport} detail={detail_open} loc={loc:?}: session column {session_w} < {min_session_w}"
                );
            }
        }
    }
}
