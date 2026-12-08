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
    pub(super) dense: bool,
    pub(super) source: f32,
    pub(super) state: f32,
    pub(super) activity: f32,
}

impl Columns {
    pub(super) fn for_width(width: f32) -> Self {
        let width = width.max(0.);
        let dense = width < 820.;
        Self {
            dense,
            source: (width * if dense { 0.23 } else { 0.25 }).clamp(124., 352.),
            state: (width * if dense { 0.18 } else { 0.19 }).clamp(104., 232.),
            activity: (width * 0.13).clamp(78., 165.),
        }
    }

    fn heading(&self) -> Div {
        let pad = if self.dense { 12. } else { 20. };
        let gap = if self.dense { 10. } else { 14. };
        table_heading()
            .px(px(pad))
            .gap(px(gap))
            .child(
                txt(t("세션", "Session"), 11.5, MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_1(),
            )
            .child(
                txt(t("도구 / 브랜치", "Tool / Branch"), 11.5, MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(self.source)),
            )
            .child(
                txt(t("상태", "Status"), 11.5, MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(self.state)),
            )
            .child(
                txt(t("최근 활동", "Last Activity"), 11.5, MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(self.activity)),
            )
    }
}

pub(super) fn explorer_heading(width: f32) -> Div {
    Columns::for_width(width).heading()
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
        let columns = Columns::for_width(width);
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
        let issue_keys = if self.enabled(3) {
            self.ackable_issue_keys(groups)
        } else {
            Vec::new()
        };
        let issue_bar = (!issue_keys.is_empty()).then(|| {
            let count = issue_keys.len();
            row()
                .h(px(38.))
                .flex_none()
                .px(px(20.))
                .gap(px(8.))
                .bg(tint(RED, 0.08))
                .border_b_1()
                .border_color(tint(RED, 0.24))
                .child(glyph("unplug", RED, 14.))
                .child(
                    txt(
                        if locale().is_en() {
                            if count == 1 {
                                "1 observation issue".into()
                            } else {
                                format!("{count} observation issues")
                            }
                        } else {
                            format!("관측 문제 {count}건")
                        },
                        12.,
                        RED_SOFT,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                )
                .child(div().flex_1())
                .child(
                    button(
                        "explorer-ack-all-issues",
                        t("모두 확인함", "Acknowledge all"),
                        false,
                        c,
                        move |b, _, c| b.ack_all_issues(issue_keys.clone(), c),
                    )
                    .h(px(26.))
                    .tooltip(tip(if locale().is_en() {
                        format!(
                            "Acknowledge all {count} observation issues.\nGap and failure history is preserved; new issues will resurface."
                        )
                    } else {
                        format!(
                            "관측 문제 {count}건을 모두 확인 처리합니다.\n공백·실패 이력은 보존되며 새 문제가 생기면 다시 표시됩니다."
                        )
                    })),
                )
        });
        board
            .children(issue_bar)
            .child(columns.heading())
            .child(list)
            .children(
                (!self.detail)
                    .then(|| current.map(|r| self.explorer_actions(r, c)))
                    .flatten(),
            )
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
                if locale().is_en() {
                    format!("{unread} unread")
                } else {
                    format!("미확인 {unread}건")
                },
                BLUE,
            )
        } else {
            (s.phase().label().to_owned(), tone(s.phase()))
        };
        let parent = parent_caption(&self.data, s);
        let unmeasured = t("미측정", "Unmeasured");
        let tps = RowTps::read(s, at, self.status.is_none() && !paused)
            .map_or_else(|| unmeasured.into(), RowTps::description);
        let ctx = context(s);
        let activity_at = s
            .local
            .as_ref()
            .and_then(|d| d.activity_at)
            .unwrap_or(s.progress);
        let time = if activity_at <= 0 {
            "—".into()
        } else if at - activity_at < 60_000 {
            t("방금", "Just now").into()
        } else if locale().is_en() {
            format!("{} ago", elapsed(at - activity_at))
        } else {
            format!("{} 전", elapsed(at - activity_at))
        };
        let row_label = format!(
            "{} · {source} · {status}{}{}{} · {} {ctx} · TPS {tps}",
            session_label(s),
            branch.map_or_else(String::new, |branch| format!(" · {branch}")),
            parent
                .as_ref()
                .map_or_else(String::new, |p| format!(" · {p}")),
            if node.context_only {
                t(" · 상위 맥락", " · Parent context")
            } else {
                ""
            },
            t("컨텍스트", "Context"),
        );
        let color = if node.context_only { MUTED } else { color };

        let root_hint = (node.depth == 0)
            .then(|| parent.as_deref().or_else(|| session_folder_prefix(s)))
            .flatten();
        let prompt = (!node.context_only)
            .then(|| monitor::row_prompt_text(self.session_prompt(s)))
            .flatten();
        let has_meta = root_hint.is_some() || node.total_children > 0 || node.context_only;
        let (row_height, connector_top) = explorer_row_height(prompt.is_some(), has_meta);
        let label = col()
            .flex_1()
            .min_w_0()
            .gap(px(if prompt.is_some() && has_meta { 2. } else { 3. }))
            .child(
                txt(
                    name.to_owned(),
                    14.,
                    if node.context_only { SUB } else { TEXT },
                )
                .font_weight(FontWeight::SEMIBOLD)
                .min_w_0()
                .truncate(),
            )
            .when_some(prompt, |label, text| {
                label.child(txt(text, 12., PROMPT).min_w_0().w_full().truncate())
            })
            .when(has_meta, |label| {
                label.child(
                    row()
                        .gap(px(5.))
                        .min_w_0()
                        .when(node.context_only, |r| {
                            r.child(tag(t("상위 맥락", "Parent context"), MUTED))
                        })
                        .when_some(root_hint.filter(|_| !node.context_only), |r, hint| {
                            r.child(mono(hint.to_owned(), 11., DIM).flex_shrink_1().truncate())
                        })
                        .when(node.total_children > 0, |r| {
                            let prefix = t("하위", "Sub");
                            let count = if node.child_count < node.total_children {
                                format!("{prefix} {}/{}", node.child_count, node.total_children)
                            } else {
                                format!("{prefix} {}", node.total_children)
                            };
                            r.child(tag(count, MUTED))
                        })
                        .when(node.hidden_attention > 0, |r| {
                            r.child(tag(
                                format!("{} {}", t("확인", "Attention"), node.hidden_attention),
                                AMBER,
                            ))
                        }),
                )
            });
        let branch = branch.map(|branch| {
            row()
                .gap(px(5.))
                .min_w_0()
                .child(glyph("git-branch", DIM, 11.))
                .child(
                    mono(branch.to_owned(), 11., DIM)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
        });
        let ax_key = key.clone();
        let click_key = key.clone();
        let entity = c.weak_entity();
        let primary = row()
            .id(format!("session-{}-{}", s.source, s.id))
            .role(Role::Button)
            .aria_label(row_label.clone())
            .tooltip(tip(format!("{row_label}\n{}", observation_time(s))))
            .aria_selected(selected)
            .track_focus(&self.row_focus[&key])
            .tab_stop(true)
            .h_full()
            .flex_1()
            .min_w_0()
            .gap(px(if columns.dense { 10. } else { 14. }))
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
                    .gap(px(3.))
                    .w(px(columns.source))
                    .flex_none()
                    .child(provider_icon::session_meta_row(
                        s, 13., 12.5, TEXT_SOFT, false, false, None,
                    ))
                    .children(branch),
            )
            .child(
                col()
                    .gap(px(3.))
                    .w(px(columns.state))
                    .flex_none()
                    .child(
                        row().min_w_0().child(
                            row()
                                .gap(px(6.))
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(6.))
                                .bg(tint(color, 0.14))
                                .border_1()
                                .border_color(tint(color, 0.30))
                                .min_w_0()
                                .child(dot(color))
                                .child(
                                    txt(status, 11.5, soft_color(color))
                                        .font_weight(FontWeight::MEDIUM)
                                        .flex_shrink_1()
                                        .min_w_0()
                                        .truncate(),
                                ),
                        ),
                    )
                    .when(monitor::percent(s).is_some_and(|n| n >= 80.), |p| {
                        p.child(
                            mono(format!("{} {ctx}", t("컨텍스트", "Context")), 11., AMBER)
                                .pl(px(4.)),
                        )
                    }),
            )
            .child(
                col()
                    .gap(px(3.))
                    .w(px(columns.activity))
                    .flex_none()
                    .child(mono(time, 12., SUB))
                    .when(tps != unmeasured, |p| {
                        p.child(mono(tps, 11., DIM).truncate())
                    }),
            );

        let indent = (node.depth.min(5) as f32) * 15.;
        let icon = if node.total_children > 0 && !lost && !(unread > 0 && category(s) == 2) {
            "git-branch"
        } else {
            phase_icon(s.phase(), lost, unread > 0 && category(s) == 2, s)
        };
        let action = key.clone();
        let disclose = if node.child_count == 0 || reveal {
            div()
                .w(px(23.))
                .flex_none()
                .when(node.child_count > 0, |r| {
                    r.child(glyph("chevron-down", MUTED, 13.))
                })
                .into_any_element()
        } else {
            control(
                format!("tree-{}-{}", s.source, s.id),
                if locale().is_en() {
                    format!(
                        "{} {} sub-sessions",
                        if node.open { "Collapse" } else { "Expand" },
                        session_label(s)
                    )
                } else {
                    format!(
                        "{} 하위 세션 {}",
                        session_label(s),
                        if node.open { "접기" } else { "펼치기" }
                    )
                },
                false,
                c,
                move |b, _, _| {
                    if !b.collapsed_parents.remove(&action) {
                        b.collapsed_parents.insert(action.clone());
                    }
                },
            )
            .aria_expanded(node.open)
            .w(px(23.))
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
                13.,
            ))
            .into_any_element()
        };
        let pad_x = if columns.dense { 12. } else { 20. };
        let lead_x = if columns.dense { 10. } else { 18. };
        row()
            .relative()
            .w_full()
            .h(px(row_height))
            .flex_none()
            .pl(px(lead_x + indent))
            .pr(px(pad_x))
            .gap(px(8.))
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
                        .w(px(14.))
                        .h(px(1.))
                        .bg(rgb(BORDER_NODE)),
                )
            })
            .child(disclose)
            .child(icon_badge(icon, color, 28., 15.))
            .child(primary)
    }

    fn explorer_actions(&self, node: &ExplorerRow<'_>, c: &Context<Self>) -> Div {
        let s = node.session;
        let key = node.key();
        let lost = self.observation_lost(s);
        let active_issue = self.has_active_issue(s);
        let acked_issue = !self.collector_lost(s) && s.issue_acknowledged();
        let cause = self.issue_cause(s);
        let show_fallback = self.selected.as_ref() == Some(&key);
        let detail = key.clone();
        let recover = key.0.clone();
        let source_action = (!lost)
            .then(|| self.return_button(s, "explorer-return", !active_issue && !acked_issue, c))
            .flatten();
        let metadata = branch_label(s).map_or_else(
            || source_label(s).to_owned(),
            |branch| format!("{} · {branch}", source_label(s)),
        );
        let mut bar = row()
            .min_h(px(48.))
            .flex_none()
            .flex_wrap()
            .px(px(20.))
            .py(px(8.))
            .gap(px(10.))
            .bg(rgb(SURFACE_DIM))
            .border_t_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(icon_badge(
                session_glyph(s, node.total_children > 0),
                ACCENT,
                26.,
                14.,
            ))
            .child(
                txt(s.name().to_owned(), 13., TEXT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            )
            .child(provider_icon::session_source_badge(s, metadata, 13.))
            .child(button(
                "explorer-details",
                t("상세 열기", "Open detail"),
                !active_issue && !acked_issue && source_action.is_none(),
                c,
                move |b, w, c| {
                    b.select(detail.clone());
                    if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                        b.root.focus(w, c);
                    }
                },
            ));
        if active_issue {
            match cause {
                Some(IssueCause::CollectorOffline) => {
                    bar = bar.child(button(
                        "explorer-restart-collector",
                        t("수집기 재시작", "Restart collector"),
                        true,
                        c,
                        |b, _, c| b.restart_collector(c),
                    ));
                }
                Some(IssueCause::Paused) => {
                    let resume_source = key.0.clone();
                    let ack_key = key.clone();
                    let recovery_key = key.clone();
                    bar = bar
                        .child(button(
                            "explorer-resume-observe",
                            t("관측 재개", "Resume"),
                            true,
                            c,
                            move |b, _, c| b.resume_observation(resume_source.clone(), c),
                        ))
                        .child(button(
                            "explorer-ack-issue",
                            t("문제 확인함", "Ack issue"),
                            false,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, true, c),
                        ))
                        .child(button(
                            "explorer-recovery",
                            t("연결 확인", "Check connection"),
                            false,
                            c,
                            move |b, _, _| {
                                b.select(recovery_key.clone());
                                b.recovery(recover.clone());
                            },
                        ));
                }
                Some(IssueCause::BrowserLost) => {
                    let sync_key = key.clone();
                    let reopen_key = key.clone();
                    let ack_key = key.clone();
                    let recovery_key = key.clone();
                    let has_url = Self::original(s).is_some();
                    bar = bar
                        .child(button(
                            "explorer-resync-browser",
                            if self.browser_syncing.as_ref() == Some(&key) {
                                t("스냅샷 요청 중…", "Requesting snapshot…")
                            } else {
                                t("스냅샷 다시 받기", "Resync snapshot")
                            },
                            true,
                            c,
                            move |b, _, c| {
                                b.select(sync_key.clone());
                                b.resync_browser(sync_key.clone(), c);
                            },
                        ))
                        .when(has_url, |bar| {
                            bar.child(button(
                                "explorer-reopen-browser",
                                t("대화 다시 열기", "Reopen chat"),
                                false,
                                c,
                                move |b, _, c| {
                                    b.select(reopen_key.clone());
                                    b.reopen_browser(reopen_key.clone(), c);
                                },
                            ))
                        })
                        .child(button(
                            "explorer-ack-issue",
                            t("문제 확인함", "Ack issue"),
                            false,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, true, c),
                        ))
                        .child(button(
                            "explorer-recovery",
                            t("연결 확인", "Check connection"),
                            false,
                            c,
                            move |b, _, _| {
                                b.select(recovery_key.clone());
                                b.recovery(recover.clone());
                            },
                        ));
                }
                Some(IssueCause::LocalLost) => {
                    let ack_key = key.clone();
                    let recovery_key = key.clone();
                    bar = bar
                        .child(button(
                            "explorer-rescan-local",
                            if self.rescanning {
                                t("다시 스캔 중…", "Rescanning…")
                            } else {
                                t("다시 스캔", "Rescan")
                            },
                            true,
                            c,
                            |b, _, c| b.rescan_local(c),
                        ))
                        .child(button(
                            "explorer-ack-issue",
                            t("문제 확인함", "Ack issue"),
                            false,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, true, c),
                        ))
                        .child(button(
                            "explorer-recovery",
                            t("연결 확인", "Check connection"),
                            false,
                            c,
                            move |b, _, _| {
                                b.select(recovery_key.clone());
                                b.recovery(recover.clone());
                            },
                        ));
                }
                Some(IssueCause::Failed) => {
                    let ack_key = key.clone();
                    bar = bar
                        .child(button(
                            "explorer-ack-issue",
                            t("문제 확인함", "Ack issue"),
                            true,
                            c,
                            move |b, _, c| b.ack_issue(&ack_key, true, c),
                        ))
                        .children(source_action);
                }
                None => {}
            }
        } else if acked_issue {
            let undo_key = key.clone();
            bar = bar
                .child(button(
                    "explorer-undo-issue",
                    t("문제 확인 되돌리기", "Undo issue ack"),
                    false,
                    c,
                    move |b, _, c| b.ack_issue(&undo_key, false, c),
                ))
                .children(source_action);
        } else {
            bar = bar.children(source_action).when(show_fallback, |bar| {
                bar.children(self.browser_fallback(s, c))
            });
        }
        bar
    }
}

fn explorer_row_height(has_prompt: bool, has_meta: bool) -> (f32, f32) {
    match (has_prompt, has_meta) {
        (true, true) => (76., 38.),
        (true, false) | (false, true) => (66., 33.),
        (false, false) => (60., 30.),
    }
}

fn session_glyph(s: &Session, has_children: bool) -> &'static str {
    if has_children {
        "git-branch"
    } else if s.browser_site().is_some() {
        "globe"
    } else {
        "terminal"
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
        assert_eq!(super::explorer_row_height(false, false), (60., 30.));
        assert_eq!(super::explorer_row_height(true, false), (66., 33.));
        assert_eq!(super::explorer_row_height(false, true), (66., 33.));
        assert_eq!(super::explorer_row_height(true, true), (76., 38.));
    }

    #[test]
    fn tree_columns_leave_usable_session_column_with_right_sidebar_open() {
        use super::Columns;
        use crate::{COMPACT_BREAKPOINT, board_available_width};

        for (viewport, detail_open, expect_dense, min_session_w) in [
            (1440., false, false, 400.),
            (1440., true, false, 300.),
            (1280., true, false, 240.),
            (1060., true, true, 190.),
            (COMPACT_BREAKPOINT, true, true, 175.),
        ] {
            let board_w = board_available_width(viewport, detail_open);
            let cols = Columns::for_width(board_w);
            assert_eq!(cols.dense, expect_dense, "viewport={viewport}");
            let fixed =
                cols.source + cols.state + cols.activity + if cols.dense { 105. } else { 130. };
            let session_w = board_w - fixed;
            assert!(
                session_w >= min_session_w,
                "viewport={viewport} detail={detail_open}: session column {session_w} < {min_session_w}"
            );
        }
    }
}
