//! Project rows share a time window. Status describes the current observation,
//! while the rail only describes events inside the chosen window.
use super::*;

const RANGES: [i64; 5] = [1, 5, 15, 30, 60];
const MINUTE: i64 = 60_000;
const RESULT: u32 = GREEN;
const PRIOR: u32 = 0x719794;

pub(crate) fn zoom_span(span: i64, inside: bool) -> i64 {
    let mut spans = RANGES.into_iter().map(|m| m * MINUTE);
    if inside {
        spans.rfind(|v| *v < span).unwrap_or(MINUTE)
    } else {
        spans.find(|v| *v > span).unwrap_or(60 * MINUTE)
    }
}

pub(crate) fn project_key(s: &Session) -> &str {
    let path = s
        .local
        .as_ref()
        .and_then(|d| d.project.as_deref())
        .unwrap_or("")
        .trim();
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() { path } else { trimmed }
}

fn basename(path: &str) -> &str {
    path.rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(path)
}

fn short_title<'a>(name: &'a str, project: &str) -> &'a str {
    for prefix in [project, basename(project)] {
        if !prefix.is_empty()
            && let Some(rest) = name.strip_prefix(prefix)
            && let Some(title) = rest
                .strip_prefix(" · ")
                .or_else(|| rest.strip_prefix(" / "))
            && !title.trim().is_empty()
        {
            return title;
        }
    }
    name
}

struct Project<'a, T = &'a Session> {
    count: usize,
    path: &'a str,
    label: &'a str,
    rows: Vec<T>,
}

// Use the full observed directory for identity. Two checkouts with the same
// basename must remain distinct, even if their branches happen to match.
fn projects<'a>(
    groups: &[Vec<&'a Session>; 5],
    filters: &MonitorGroupFilters,
    sessions: impl Iterator<Item = &'a Session>,
) -> Vec<Project<'a>> {
    let mut grouped = BTreeMap::<_, Vec<_>>::new();
    for (i, rows) in groups.iter().enumerate() {
        if filters.enabled(i) {
            for &s in rows {
                grouped.entry(project_key(s)).or_default().push(s);
            }
        }
    }
    let mut seen = BTreeSet::new();
    let mut duplicates = BTreeSet::new();
    // A search or status filter must not change a checkout's identity.
    let mut dirs = BTreeSet::new();
    for path in sessions.map(project_key) {
        if dirs.insert(path) && !seen.insert(basename(path)) {
            duplicates.insert(basename(path));
        }
    }
    grouped
        .into_iter()
        .map(|(path, mut rows)| {
            rows.sort_unstable_by(|a, b| {
                (a.name(), &a.source, &a.id).cmp(&(b.name(), &b.source, &b.id))
            });
            let label = if path.is_empty() {
                tr(Msg::UsageToolbarUnknownProject)
            } else if duplicates.contains(basename(path)) {
                path
            } else {
                basename(path)
            };
            Project {
                path,
                label,
                count: rows.len(),
                rows,
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
pub(crate) struct TimelineLayout {
    pub pad: f32,
    pub left: f32,
}
impl TimelineLayout {
    pub(super) fn compute(width: f32) -> Self {
        Self {
            pad: if width < 900. { 12. } else { 20. },
            left: (width * 0.46).clamp(280., 412.),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct WindowRange {
    pub start: i64,
    pub end: i64,
    pub at: i64,
    pub following: bool,
}

fn range_label(minutes: i64, following: bool) -> String {
    fmt(
        if following {
            Msg::MonitorLastMinutes
        } else {
            Msg::MonitorMinutes
        },
        &[("n", &minutes.to_string())],
    )
}

fn tick(time: i64, span: i64) -> String {
    let mut label = clock(time);
    if span >= 15 * MINUTE {
        label.truncate(5);
    }
    label
}

impl Board {
    fn project_rows<'a>(
        &'a self,
        groups: &[Vec<&'a Session>; 5],
        c: &App,
    ) -> Vec<Project<'a, explorer::ExplorerRow<'a>>> {
        let projects = projects(
            groups,
            &self.group_filters,
            self.data.sessions.iter().map(Rc::as_ref),
        );
        let nodes = explorer::outline_indexed(
            &self.data,
            projects.iter().flat_map(|p| p.rows.iter().copied()),
            &self.collapsed_parents,
            !self.query(c).is_empty(),
            |s| self.session_group(s) == 0,
        );
        let mut by_path = BTreeMap::<_, Vec<_>>::new();
        for node in nodes {
            by_path
                .entry(project_key(node.session))
                .or_default()
                .push(node);
        }
        projects
            .into_iter()
            .map(|p| Project {
                path: p.path,
                label: p.label,
                count: p.count,
                rows: by_path.remove(p.path).unwrap_or_default(),
            })
            .collect()
    }

    pub(crate) fn first_timeline_match(&self, c: &App) -> Option<Key> {
        self.project_rows(&self.groups_of(c), c)
            .into_iter()
            .filter(|p| !self.collapsed_projects.contains(p.path))
            .flat_map(|p| p.rows)
            .find(|node| !node.context_only)
            .map(|node| node.key())
    }

    pub(crate) fn timeline_keys(&self, c: &App) -> impl Iterator<Item = (usize, Key)> {
        let mut keys = Vec::new();
        let mut index = 0;
        for project in self.project_rows(&self.groups_of(c), c) {
            index += 1;
            if !self.collapsed_projects.contains(project.path) {
                for node in project.rows {
                    keys.push((index, node.key()));
                    index += 1;
                }
            }
        }
        keys.into_iter()
    }

    // Stay within the current source/search scope. Only known, actionable
    // sessions can temporarily expand a checkout or change the status filter.
    pub(super) fn action_shortcuts(
        &self,
        groups: &[Vec<&Session>; 5],
        c: &Context<Self>,
    ) -> Option<Div> {
        let mut actions = row().min_w_0().gap(px(4.));
        if self.group_filters.return_to.is_some() {
            return Some(
                actions.child(
                    control(
                        "return-filter",
                        tr(Msg::CommonBackAlt),
                        false,
                        c,
                        |b, w, c| {
                            b.restore_jump(w, c);
                        },
                    )
                    .debug_selector(|| "return-filter".into())
                    .h(px(23.))
                    .px(px(6.))
                    .gap(px(4.))
                    .child(glyph("chevron-left", SUB, 13.))
                    .child(tr(Msg::CommonBackAlt)),
                ),
            );
        }
        let mut any = false;
        for (failure, id, color) in [(false, "jump-response", AMBER), (true, "jump-failed", RED)] {
            let target = groups
                .iter()
                .enumerate()
                .flat_map(|(i, ss)| ss.iter().map(move |s| (i, *s)))
                .find(|(i, s)| {
                    let relevant = if failure {
                        s.phase() == Phase::Failed && s.has_unacknowledged_issue()
                    } else {
                        matches!(s.phase(), Phase::Waiting | Phase::Blocked)
                    };
                    relevant
                        && (!self.enabled(*i) || self.collapsed_projects.contains(project_key(s)))
                        && self.confidence(s) == Confidence::Known
                });
            let Some((_, s)) = target else { continue };
            let key = (s.source.clone(), s.id.clone());
            let Some((_, label, _)) =
                status_hint(s, Confidence::Known, self.live_permission_label(s), now())
            else {
                continue;
            };
            let description = format!("{label} · {} · {}", s.name(), project_key(s));
            any = true;
            actions = actions.child(
                control(id, description.clone(), false, c, move |b, w, c| {
                    let Some(_) = b.data.get_session(&key.0, &key.1) else {
                        return;
                    };
                    let saved = TimelineReturn {
                        filters: b.group_filters.timeline,
                        offset: b.monitor_scroll(c).offset(),
                        selection: b.selected.clone(),
                        projects: b.collapsed_projects.clone(),
                        parents: b.collapsed_parents.clone(),
                        span: b.span,
                        end: b.end,
                        detail: b.detail,
                        target: key.clone(),
                    };
                    b.unfold_session(&key);
                    b.group_filters.timeline = [false; 5];
                    b.group_filters.return_to = Some(saved);
                    if b.detail {
                        b.select(key.clone())
                    } else {
                        b.selected = Some(key.clone());
                    }
                    b.sync_selected_row(w, c);
                    b.reveal_selected_row(c);
                })
                .debug_selector(|| id.into())
                .tooltip(tip(description))
                .h(px(23.))
                .px(px(4.))
                .min_w_0()
                .flex_shrink_1()
                .gap(px(3.))
                .border_0()
                .bg(gpui::transparent_black())
                .focus_visible(|r| r.bg(rgb(SELECTED)))
                .child(txt(label, 11.5, color).min_w_0().truncate())
                .child(glyph("chevron-right", color, 12.)),
            );
        }
        any.then_some(actions)
    }

    pub(crate) fn toggle_timeline_filter(&mut self, id: Option<usize>, c: &Context<Self>) {
        if self.bots.active {
            self.set_bot_status(id, c);
        } else {
            if let Some(i) = id {
                self.group_filters.toggle(i);
            } else {
                self.group_filters.clear();
            }
            self.share_project_status(c);
        }
    }

    pub(super) fn timeline_filters(
        &self,
        mut top: Div,
        groups: &[Vec<&Session>; 5],
        width: f32,
        c: &Context<Self>,
    ) -> Div {
        for (slot_index, id) in [None, Some(RUNNING_GROUP), Some(0), Some(2)]
            .into_iter()
            .enumerate()
        {
            let (name, color, count, active, key) = if self.bots.active {
                let Some(filter) = self.bots.filter(id) else {
                    continue;
                };
                filter
            } else if let Some(i) = id {
                let (name, _, color) = group_meta(i, locale());
                (
                    name,
                    match i {
                        RUNNING_GROUP => ACCENT,
                        2 => RESULT,
                        _ => color,
                    },
                    count_text(i, groups[i].len(), self.status.is_some()),
                    self.active_groups()[i],
                    format!("filter-{i}"),
                )
            } else {
                (
                    tr(Msg::CommonAll),
                    SUB,
                    groups.iter().map(Vec::len).sum::<usize>().to_string(),
                    !self.has_active_group_filter(),
                    "filter-all".into(),
                )
            };
            let icon = id.map_or(if self.bots.active { "clock" } else { "layers" }, |i| {
                group_meta(i, locale()).1
            });
            // Both groupings use the same slots, even as counts grow and the
            // range button gains a localized Now action while browsing history.
            let compact = width < if locale().is_cjk() { 810. } else { 1130. };
            let slot = if compact {
                if width < 780. { 53. } else { 62. }
            } else if locale().is_cjk() {
                match id {
                    None => 74.,
                    Some(1) => 80.,
                    Some(0) => 98.,
                    _ => 119.,
                }
            } else {
                match id {
                    None => 106.,
                    Some(1) => 103.,
                    Some(0) => 145.,
                    _ => 171.,
                }
            };
            top = top.child(
                raw_control(
                    key.clone(),
                    format!("{name}   {count}"),
                    active,
                    c,
                    move |b, _, c| b.toggle_timeline_filter(id, c),
                )
                .debug_selector(|| key)
                .track_focus(&self.filter_focus[slot_index])
                .w(px(slot))
                .justify_center()
                .aria_selected(active)
                .border_0()
                .rounded_none()
                .bg(gpui::transparent_black())
                .px(px(3.))
                .gap(px(5.))
                .relative()
                .text_color(rgb(if active { TEXT } else { MUTED }))
                .hover(|s| s.bg(rgb(HOVER)))
                .focus_visible(|s| s.bg(rgb(FOCUS)).border_1().border_color(rgb(TEXT)))
                .tooltip(tip(format!("{name} · {count}")))
                .when(compact, |el| {
                    el.child(glyph(icon, if active { color } else { MUTED }, 14.))
                })
                .when(!compact, |el| {
                    el.child(
                        txt(name, 12., if active { TEXT } else { MUTED })
                            .min_w_0()
                            .flex_shrink_1()
                            .truncate(),
                    )
                })
                .child(
                    txt(
                        if count.len() > 4 && count.bytes().all(|b| b.is_ascii_digit()) {
                            "999+".into()
                        } else {
                            count
                        },
                        12.,
                        color,
                    )
                    .flex_none()
                    .font_weight(FontWeight::SEMIBOLD),
                )
                .when(active, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left(px(5.))
                            .right(px(5.))
                            .bottom(px(-5.))
                            .h(px(2.))
                            .bg(rgb(ACCENT)),
                    )
                }),
            );
        }
        top
    }

    pub(super) fn range_button(&self, c: &Context<Self>) -> Div {
        let label = range_label(self.span / MINUTE, self.end.is_none());
        row()
            .flex_none()
            .gap(px(4.))
            .child(
                control(
                    "time-range",
                    format!("{} · {label}", tr(Msg::MonitorTimeRange)),
                    self.range_menu,
                    c,
                    |b, _, _| {
                        b.range_menu = !b.range_menu;
                        b.display = false;
                    },
                )
                .debug_selector(|| "time-range".into())
                .aria_expanded(self.range_menu)
                .gap(px(4.))
                .px(px(7.))
                .text_size(px(11.5))
                .child(label)
                .child(glyph("chevron-down", MUTED, 12.)),
            )
            .when(self.end.is_some(), |r| {
                r.child(
                    button("present", tr(Msg::MonitorNow), true, c, |b, _, _| {
                        b.end = None;
                        b.range_menu = false;
                    })
                    .tooltip(tip(tr(Msg::MonitorJumpNow)))
                    .px(px(7.)),
                )
            })
    }

    pub(super) fn range_options(&self, c: &Context<Self>) -> Div {
        row()
            .flex_none()
            .justify_end()
            .px(px(12.))
            .py(px(5.))
            .bg(rgb(SURFACE_DIM))
            .child(txt(tr(Msg::MonitorTimeRange), 11.5, MUTED))
            .children(RANGES.map(|m| {
                let on = self.span == m * MINUTE;
                button(
                    format!("range-{m}"),
                    range_label(m, false),
                    on,
                    c,
                    move |b, _, _| {
                        b.span = m * MINUTE;
                        b.range_menu = false;
                    },
                )
                .aria_selected(on)
            }))
    }

    fn timeline_heading(
        &self,
        tl: TimelineLayout,
        time: WindowRange,
        c: &Context<Self>,
        batch: Option<ResultBatch>,
        shortcuts: Option<Div>,
    ) -> Div {
        // Keep the action separate from the pan buttons and leave room for
        // actionable shortcuts on the left when the toolbar is constrained.
        let verbose_read = shortcuts.is_none() && tl.left >= 410.;
        let pan = |back| {
            let label = tr(if back {
                Msg::MonitorEarlier
            } else {
                Msg::MonitorLater
            });
            control(
                if back { "pan-left" } else { "pan-right" },
                label,
                false,
                c,
                move |b, _, _| {
                    let now = now();
                    let t = b.end.unwrap_or(now) + if back { -b.span / 2 } else { b.span / 2 };
                    b.end = (t < now).then_some(t);
                },
            )
            .debug_selector(|| {
                if back {
                    "pan-left".into()
                } else {
                    "pan-right".into()
                }
            })
            .tooltip(tip(label))
            .size(px(24.))
            .justify_center()
            .border_0()
            .bg(gpui::transparent_black())
            .focus_visible(|s| s.bg(rgb(SELECTED)))
            .child(glyph(
                if back {
                    "chevron-left"
                } else {
                    "chevron-right"
                },
                MUTED,
                14.,
            ))
        };
        let span = time.end - time.start;
        let mut axis = div()
            .id("timeline-axis")
            .debug_selector(|| "timeline-axis".into())
            .relative()
            .flex_1()
            .min_w_0()
            .h_full();
        for i in 0..=3 {
            let current = i == 3 && time.following;
            let text = if current {
                tr(Msg::MonitorNow).to_owned()
            } else {
                tick(time.start + span * i / 3, span)
            };
            axis = axis.child(
                mono(text, 11., if current { ACCENT } else { MUTED })
                    .absolute()
                    .top(px(8.))
                    .when(i == 3, |d| d.right_0())
                    .when(i != 3, |d| d.left(relative(i as f32 / 3.)))
                    .when(i == 1 || i == 2, |d| {
                        d.ml(px(if span < 15 * MINUTE { -26. } else { -16. }))
                    }),
            );
        }
        row()
            .flex_none()
            .h(px(density::TIMELINE_RULER_H))
            .px(px(tl.pad))
            .gap_0()
            .child(
                row()
                    .w(px(tl.left))
                    .flex_none()
                    .pr(px(12.))
                    .gap(px(2.))
                    .child(
                        shortcuts
                            .unwrap_or_else(|| {
                                txt(
                                    format!(
                                        "{} / {}",
                                        tr(Msg::LocalProject),
                                        tr(Msg::CommonSession)
                                    ),
                                    11.,
                                    MUTED,
                                )
                                .truncate()
                            })
                            .min_w_0()
                            .flex_1(),
                    )
                    .when_some(batch, |r, targets| {
                        let count = targets.iter().map(|t| t.2.len()).sum::<usize>().to_string();
                        let folded = targets.iter().any(|(source, id, _)| {
                            self.data
                                .get_session(source, id)
                                .is_some_and(|s| self.collapsed_projects.contains(project_key(s)))
                        });
                        let mut label = fmt(Msg::MonitorReadBatch, &[("count", &count)]);
                        let visible = if verbose_read {
                            label.clone()
                        } else {
                            fmt(Msg::MonitorReadShort, &[("count", &count)])
                        };
                        if folded {
                            label.push_str(&format!(" · {}", tr(Msg::MonitorIncludesCollapsed)));
                        }
                        r.child(
                            control("read-results", label.clone(), false, c, move |b, _, c| {
                                b.mark_results(&targets, true, c)
                            })
                            .debug_selector(|| "read-results".into())
                            .tooltip(tip(label.clone()))
                            .gap(px(4.))
                            .h(px(23.))
                            .px(px(5.))
                            .max_w(px(tl.left * if verbose_read { 0.72 } else { 0.51 }))
                            .border_0()
                            .bg(gpui::transparent_black())
                            .focus_visible(|r| r.bg(rgb(SELECTED)))
                            .child(glyph("check-check", RESULT, 13.))
                            .child(
                                txt(visible, 11., RESULT)
                                    .flex_shrink_1()
                                    .min_w_0()
                                    .truncate(),
                            ),
                        )
                    })
                    .child(
                        div()
                            .mx(px(6.))
                            .w(px(1.))
                            .h(px(14.))
                            .bg(rgb(CONTROL_BORDER)),
                    )
                    .child(pan(true))
                    .when(!time.following, |r| r.child(pan(false))),
            )
            .child(axis)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn timeline(
        &mut self,
        board: Div,
        mut list: Stateful<Div>,
        tl: TimelineLayout,
        groups: &[Vec<&Session>; 5],
        w: &mut Window,
        c: &Context<Self>,
        batch: Option<ResultBatch>,
    ) -> Div {
        let at = now();
        let dt = self.frame.elapsed().as_secs_f32();
        self.frame = Instant::now();
        let (end, span, moving) = self
            .camera
            .window(self.end, at, self.span, dt, self.reduced);
        if moving {
            w.request_animation_frame();
        }
        let time = WindowRange {
            start: end - span,
            end,
            at,
            following: self.end.is_none(),
        };
        let mut guides = div()
            .id("timeline-guides")
            .debug_selector(|| "timeline-guides".into())
            .absolute()
            .left(px(tl.left + tl.pad))
            .right(px(tl.pad))
            .top_0()
            .bottom_0();
        for i in 0..=3 {
            guides = guides.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(relative(i as f32 / 3.))
                    .w(px(1.))
                    .bg(if i == 3 && time.following {
                        tint(ACCENT, 0.34)
                    } else {
                        rgb(TRACK)
                    }),
            );
        }
        if self.bots.active {
            list = self.bot_rows(list, tl, time, c);
        } else {
            let mut pending = BTreeMap::new();
            for session in &groups[0] {
                *pending.entry(project_key(session)).or_insert(0usize) += 1;
            }
            for (i, project) in self.project_rows(groups, c).into_iter().enumerate() {
                let closed = self.collapsed_projects.contains(project.path);
                let path = project.path.to_owned();
                let title = if path.is_empty() {
                    project.label.to_owned()
                } else {
                    path.clone()
                };
                let count = project.count;
                let waiting = pending.get(project.path).copied().unwrap_or(0);
                let label = fmt(
                    Msg::MonitorGroupHeading,
                    &[("name", project.label), ("count", &count.to_string())],
                );
                let label = if closed && waiting > 0 {
                    format!("{label} · {} {waiting}", tr(Msg::CommonNeedsResponse))
                } else {
                    label
                };
                let header =
                    raw_control(format!("project-{i}"), label, false, c, move |b, _, _| {
                        if !b.collapsed_projects.remove(&path) {
                            b.collapsed_projects.insert(path.clone());
                        }
                    })
                    .debug_selector(|| format!("project-{i}"))
                    .aria_expanded(!closed)
                    .tooltip(tip(title))
                    .border_0()
                    .bg(gpui::transparent_black())
                    .hover(|s| s.bg(rgb(HOVER)))
                    .focus_visible(|s| s.bg(rgb(SELECTED)))
                    .gap(px(7.))
                    .h_full()
                    .max_w(px(tl.left - 10.))
                    .pr(px(8.))
                    .child(glyph(
                        if closed {
                            "chevron-right"
                        } else {
                            "chevron-down"
                        },
                        SUB,
                        15.,
                    ))
                    .child(
                        txt(project.label.to_owned(), 14., TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_shrink_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(mono(count.to_string(), 11., MUTED))
                    .when(closed && waiting > 0, |h| h.child(waiting_count(waiting)));
                list = list.child(
                    timeline_group_header_shell()
                        .when(i != 0, |r| r.mt(px(density::TIMELINE_GROUP_GAP)))
                        .child(header),
                );
                if !closed {
                    let n = project.rows.len();
                    for (j, node) in project.rows.into_iter().enumerate() {
                        list = list.child(self.timeline_row(node, tl, time, j + 1 == n, c));
                    }
                }
            }
        }
        list = list.on_scroll(c.listener(move |b, e: &ScrollEvent, _, c| {
            let d = e.delta.pixel_delta(px(24.));
            if e.modifiers.platform || e.modifiers.control {
                b.zoom(d.y > px(0.));
            } else if d.x.abs() > d.y.abs() || e.modifiers.shift {
                let dx = if e.modifiers.shift { d.y } else { d.x };
                let now = now();
                let width =
                    (f32::from(b.monitor_scroll(c).bounds().size.width) - tl.left - 2. * tl.pad)
                        .max(1.);
                let t = b.end.unwrap_or(now) + (f32::from(dx) * b.span as f32 / width) as i64;
                b.end = (t < now).then_some(t);
            } else {
                return;
            }
            c.stop_propagation();
            c.notify();
        }));
        let context = if self.bots.active {
            Some(self.bot_heading(c))
        } else {
            self.action_shortcuts(groups, c)
        };
        board
            .child(self.timeline_heading(tl, time, c, batch, context))
            .child(
                col()
                    .relative()
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px(tl.left + tl.pad))
                            .bg(rgb(SURFACE_DIM)),
                    )
                    .child(guides)
                    .child(list),
            )
    }

    fn timeline_row(
        &self,
        node: explorer::ExplorerRow<'_>,
        tl: TimelineLayout,
        time: WindowRange,
        last: bool,
        c: &Context<Self>,
    ) -> Stateful<Div> {
        let s = node.session;
        let key = node.key();
        let focus = &self.row_focus[&key];
        let picked = self.selected.as_ref() == Some(&key)
            && (self.detail
                || self
                    .group_filters
                    .return_to
                    .as_ref()
                    .is_some_and(|saved| saved.target == key));
        let confidence = Confidence::at(
            s,
            self.status.is_some(),
            self.data.is_paused(&s.source),
            time.at,
        );
        let summary_state = (!node.context_only).then(|| self.summary_line(s)).flatten();
        let preview = if confidence == Confidence::Known && !node.context_only {
            row_prompt_text(self.session_prompt(s))
        } else {
            None
        };
        let summary = (!node.context_only)
            .then(|| self.timeline_summary(s))
            .flatten()
            .or_else(|| {
                summary_state
                    .as_ref()
                    .filter(|v| !v.inline)
                    .map(|v| v.text.clone())
            })
            .or_else(|| preview.clone());
        let speed = RowTps::read(s, time.at, confidence == Confidence::Known);
        let height = if summary.is_some() {
            density::TIMELINE_ROW_SUMMARY
        } else {
            density::TIMELINE_ROW_BASE
        };
        let source = display_service_name(source_label(s));
        let mut metadata = source.into_owned();
        for extra in [s.current_model(), branch_label(s)].into_iter().flatten() {
            metadata.push_str(" · ");
            metadata.push_str(extra);
        }
        if let Some(line) = summary_state.as_ref().filter(|v| v.inline) {
            metadata.push_str(&format!(" · {}", line.text));
        }
        if node.context_only {
            metadata.push_str(tr(Msg::ExplorerParentContextSuffix));
        }
        let project = project_key(s);
        let parent = parent_caption(&self.data, s);
        let status =
            status_hint(s, confidence, self.live_permission_label(s), time.at).or_else(|| {
                (confidence == Confidence::Known && working(s.phase()) && !node.context_only)
                    .then(|| ("activity", tr(Msg::CommonRunning).to_owned(), ACCENT))
            });
        let phase = confidence.label(s);
        let action = status.as_ref().map(|(_, text, _)| text.as_str());
        let observation = if confidence == Confidence::Known && s.phase() == Phase::Tool {
            action.unwrap_or(phase)
        } else {
            action.filter(|text| text.contains(phase)).unwrap_or(phase)
        };
        let mut label = format!(
            "{} · {metadata} · {observation} · {} {}",
            session_label(s),
            tr(Msg::CommonContext),
            context(s)
        );
        if let Some(text) = action
            && text != observation
        {
            label.push_str(&format!(" · {text}"));
        }
        if let Some(parent) = &parent {
            label.push_str(&format!(" · {parent}"));
        }
        if let Some(text) = &summary {
            label.push_str(&format!(" · {text}"));
        }
        let (activity, inspection) = track(s, confidence, status, time, height);
        if let Some(info) = inspection {
            label.push_str(&format!(" · {info}"));
        }
        if !project.is_empty() {
            label.push_str(&format!(" · {project}"));
        }
        if node.hidden_attention > 0 {
            label.push_str(&format!(
                " · {} {}",
                tr(Msg::MonitorOpenAttentionList),
                node.hidden_attention
            ));
        }
        if let Some(speed) = speed {
            label.push_str(&format!(" · TPS {}", speed.description()));
        }
        if let Some(preview) = preview
            && Some(&preview) != summary.as_ref()
        {
            label.push_str(&format!(" · {preview}"));
        }
        let tooltip = format!("{label}\n{} · {}", s.id, observation_time(s));
        let title = short_title(s.name(), project).to_owned();
        let indent = (node.depth.min(5) as f32) * 14.;
        let fold_key = key.clone();
        let diagnose = show_diagnosis(confidence, self.status.is_some(), s.unread());
        let browser = confidence == Confidence::Known
            && Self::original(s).is_some()
            && self.session_group(s) != 2;
        let action_key = key.clone();
        let name = row()
            .min_w_0()
            .w_full()
            .gap(px(6.))
            .when(node.child_count > 0 && self.query(c).is_empty(), |r| {
                let label = fmt(
                    if node.open {
                        Msg::ExplorerCollapseSubsessions
                    } else {
                        Msg::ExplorerExpandSubsessions
                    },
                    &[("name", s.name())],
                );
                r.child(
                    control(
                        format!("subsessions-{}-{}", s.source, s.id),
                        label.clone(),
                        false,
                        c,
                        move |b, _, c| {
                            c.stop_propagation();
                            if !b.collapsed_parents.remove(&fold_key) {
                                b.collapsed_parents.insert(fold_key.clone());
                            }
                        },
                    )
                    .tooltip(tip(label))
                    .aria_expanded(node.open)
                    .bg(gpui::transparent_black())
                    .border_0()
                    .gap(px(2.))
                    .h(px(22.))
                    .child(glyph(
                        if node.open {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        SUB,
                        12.,
                    ))
                    .child(mono(
                        node.total_children.to_string(),
                        10.5,
                        if node.hidden_attention > 0 {
                            AMBER
                        } else {
                            MUTED
                        },
                    )),
                )
            })
            .when(parent.is_some() && node.depth == 0, |r| {
                r.child(glyph("git-branch", MUTED, 12.))
            })
            .child(provider_icon::icon_svg(provider_icon::for_session(s), 16.))
            .child(
                txt(title, 13.5, TEXT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .max_w(relative(0.52))
                    .min_w_0()
                    .flex_shrink_1()
                    .truncate(),
            )
            .child(txt(metadata, 12., MUTED).min_w_0().flex_1().truncate())
            .when_some(speed.filter(|_| tl.left >= 390.), |r, tps| {
                let (rate, live) = tps.compact_text();
                r.child(mono(rate, 10., if live { ACCENT } else { MUTED }))
            })
            .when_some(percent(s).filter(|p| *p >= 80.), |r, p| {
                r.child(mono(format!("{p:.0}%"), 10.5, AMBER))
            })
            .when(diagnose || browser, |r| {
                let action = if diagnose {
                    tr(Msg::MonitorDiagnose)
                } else {
                    tr(Msg::CommonOpenTabArrow)
                };
                let id = if diagnose {
                    format!("explorer-doctor-{}-{}", s.source, s.id)
                } else {
                    format!("explorer-action-{}-{}", s.source, s.id)
                };
                r.child(
                    control(
                        id,
                        format!("{action} · {} · {}", s.name(), s.source),
                        false,
                        c,
                        move |b, _, c| {
                            c.stop_propagation();
                            if diagnose {
                                b.open_row_doctor(&action_key, c);
                            } else {
                                b.select(action_key.clone());
                                b.open_original(action_key.clone(), c);
                            }
                        },
                    )
                    .tooltip(tip(action))
                    .h(px(22.))
                    .px(px(5.))
                    .text_size(px(11.))
                    .child(action),
                )
            });
        let identity = col()
            .w(px(tl.left))
            .flex_none()
            .pl(px(21. + indent))
            .pr(px(10.))
            .gap(px(2.))
            .child(name)
            .when_some(summary, |d, text| {
                d.child(
                    txt(text, 12., PROMPT)
                        .pl(px(if parent.is_some() && node.depth == 0 {
                            40.
                        } else {
                            22.
                        }))
                        .w_full()
                        .min_w_0()
                        .truncate(),
                )
            });
        let id = format!("session-{}-{}", s.source, s.id);
        let select = move |b: &mut Board, w: &mut Window, c: &mut Context<Board>| {
            b.select(key.clone());
            if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                b.root.focus(w, c);
            } else if let Some(handle) = b.row_focus.get(&key) {
                handle.focus(w, c);
            }
            c.notify();
        };
        let click = select.clone();
        let entity = c.weak_entity();
        let joint = if height == density::TIMELINE_ROW_BASE {
            height / 2.
        } else {
            height / 2. - 9.
        };
        row()
            .id(id.clone())
            .debug_selector(|| id.clone())
            .accessibility_id(id)
            .role(Role::Button)
            .aria_label(label)
            .aria_selected(picked)
            .track_focus(focus)
            .tab_stop(true)
            .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                let _ = entity.update(c, |b, c| select(b, w, c));
            })
            .on_click(c.listener(move |b, _, w, c| click(b, w, c)))
            .cursor_pointer()
            .relative()
            .w_full()
            .h(px(height))
            .flex_none()
            .gap_0()
            .rounded(px(5.))
            .when(picked, |r| {
                r.bg(rgb(SELECTED)).child(
                    div()
                        .id("selection")
                        .debug_selector(|| "selection".into())
                        .absolute()
                        .left_0()
                        .top(px(4.))
                        .bottom(px(4.))
                        .w(px(2.))
                        .rounded_full()
                        .bg(rgb(ACCENT)),
                )
            })
            .when(!picked, |r| r.hover(|r| r.bg(tint(ACCENT, 0.08))))
            .focus_visible(|r| r.bg(rgb(FOCUS)))
            .tooltip(tip(tooltip))
            .child(connector(
                indent,
                joint,
                if node.depth > 0 {
                    node.last_sibling
                } else {
                    last
                },
            ))
            .child(identity)
            .child(activity)
    }
}

pub(crate) fn connector(indent: f32, joint: f32, last: bool) -> Div {
    div()
        .absolute()
        .left(px(7. + indent))
        .top_0()
        .bottom_0()
        .w(px(13.))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h(px(joint))
                .w_full()
                .border_l_1()
                .border_b_1()
                .border_color(rgb(CONTROL_BORDER))
                .rounded_bl(px(7.)),
        )
        .when(!last, |r| {
            r.child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(joint - 7.))
                    .bottom_0()
                    .w(px(1.))
                    .bg(rgb(CONTROL_BORDER)),
            )
        })
}

type Hint = (&'static str, String, u32);
fn status_hint(
    s: &Session,
    confidence: Confidence,
    permission: Option<&str>,
    at: i64,
) -> Option<Hint> {
    let phase = s.phase();
    if confidence != Confidence::Known {
        let mut label = confidence.label(s).to_owned();
        if let Some(last) = last_confirmed(s, at, locale()) {
            label.push_str(&format!(" · {last}"));
        }
        if s.unread() {
            label = format!("{} · {label}", tr(Msg::CommonViewResult));
        }
        return Some((
            if confidence == Confidence::Paused {
                "pause"
            } else {
                "clock"
            },
            label,
            if s.unread() { RESULT } else { MUTED },
        ));
    }
    if matches!(phase, Phase::Waiting | Phase::Blocked) {
        let reason = match s
            .current()
            .and_then(|r| r.waiting_reason.as_deref())
            .map(str::trim)
        {
            Some("approval") => tr(Msg::MonitorApprovalNeeded),
            Some("user_input") => tr(Msg::MonitorInputNeeded),
            _ => permission.unwrap_or_else(|| tr(Msg::CommonNeedsResponse)),
        };
        return Some(("circle-alert", reason.to_owned(), AMBER));
    }
    if phase == Phase::Tool {
        let mut label = tr(Msg::SettingsPreviewRunningTool).to_owned();
        if s.unread() {
            label.push_str(&format!(" · {}", tr(Msg::CommonViewResult)));
        }
        return Some((
            "wrench",
            label,
            if s.unread() { RESULT } else { VIOLET_SOFT },
        ));
    }
    if phase == Phase::Failed {
        let mut label = phase.label().to_owned();
        if s.unread() {
            label.push_str(&format!(" · {}", tr(Msg::CommonViewResult)));
        }
        return Some(("circle-alert", label, RED));
    }
    if s.unread() {
        return Some(("inbox", tr(Msg::CommonViewResult).to_owned(), RESULT));
    }
    let icon = match phase {
        Phase::Completed => "check",
        Phase::Inactive => "moon",
        Phase::Interrupted => "circle-alert",
        Phase::Ready => "inbox",
        Phase::AgentWaiting => "clock",
        _ => return None,
    };
    Some((
        icon,
        phase_label(phase, locale()).to_owned(),
        if phase == Phase::Completed {
            GREEN
        } else {
            MUTED
        },
    ))
}

fn working(phase: Phase) -> bool {
    matches!(
        phase,
        Phase::Active | Phase::Generating | Phase::Submitted | Phase::Tool
    )
}

// A local source listing can repeat "working" in the middle of a structured
// turn. It neither starts a new run nor ends that turn. Keep the structured
// boundaries together, even after the turn has ended. Gaps reset correlation.
fn rail_marks(s: &Session) -> impl Iterator<Item = &aitm::Mark> {
    let mut in_turn = false;
    s.activity_marks().filter_map(move |(_, m)| {
        if in_turn && m.run.is_empty() && m.phase == Phase::Active {
            return None;
        }
        in_turn = !m.run.is_empty() && !m.phase.settled() && m.phase != Phase::Gap;
        Some(m)
    })
}

fn activity_end(
    mark: &aitm::Mark,
    next: Option<&aitm::Mark>,
    horizon: i64,
    active: bool,
) -> Option<i64> {
    if !working(mark.phase) || mark.at <= 0 {
        return None;
    }
    // A tool.started mark is a timestamp, not proof of a duration. Only
    // span.observed has the actual start/end of the call. A later generation
    // or a heartbeat cannot establish the tool's completion time.
    if mark.phase == Phase::Tool {
        return None;
    }
    let end = match next {
        Some(n) if n.phase == Phase::Gap || (n.run == mark.run && n.call == mark.call) => n.at,
        Some(_) => return None,
        None if active => horizon,
        None => return None,
    }
    .min(horizon);
    (end > mark.at).then_some(end)
}

fn track(
    s: &Session,
    confidence: Confidence,
    status: Option<Hint>,
    time: WindowRange,
    height: f32,
) -> (Div, Option<String>) {
    let mut track = div().relative().flex_1().min_w_0().h_full();
    let active = working(s.phase());
    let live = confidence == Confidence::Known && active;
    let horizon = if confidence == Confidence::Known {
        time.at
    } else {
        s.confirmed_at().unwrap_or(0).min(time.at)
    };
    let middle = height / 2.;
    let mut marks = rail_marks(s).peekable();
    let mut pieces = Vec::new();
    while let Some(m) = marks.next() {
        if m.phase == Phase::Gap || m.phase == Phase::Discovered || m.at <= 0 || m.at > time.at {
            continue;
        }
        // A matching explicit span owns this exact boundary. Avoid painting
        // a second, point-only marker on top of a known interval.
        if m.phase == Phase::Tool
            && s.runs.get(&m.run).is_some_and(|run| {
                run.spans.iter().any(|(id, span)| {
                    span.phase == Phase::Tool
                        && span.start == m.at
                        && (m.call.is_empty() || id == &m.call)
                })
            })
        {
            continue;
        }
        let next = marks.peek().copied();
        let end = activity_end(m, next, horizon, active);
        let name = if m.phase == Phase::Tool {
            tr(Msg::CommonTool)
        } else {
            m.phase.label()
        };
        pieces.push((m.at, end, m.phase, false, name));
    }
    // A heartbeat may split an ongoing interval. Color the whole connected
    // stretch, stopping at the first gap, point, or waiting state.
    if live && time.following {
        let mut tail = time.at;
        for (start, end, phase, current, _) in pieces.iter_mut().rev() {
            if *end != Some(tail) || !working(*phase) {
                break;
            }
            *current = true;
            tail = *start;
        }
    }
    // Explicit spans are independent of adjacent state marks. An open span
    // contributes its timestamp only, never a guessed duration.
    for span in s.runs.values().flat_map(|r| r.spans.values()) {
        if span.phase == Phase::Tool && span.start > 0 && span.start <= time.at {
            pieces.push((
                span.start,
                span.end.filter(|e| *e > span.start && *e <= time.at),
                span.phase,
                false,
                span.name.as_str(),
            ));
        }
    }
    let mut latest = 0_f32;
    let mut inspection = None;
    let mut last_tool = None;
    for (i, (start, end, phase, current, name)) in pieces.into_iter().enumerate() {
        let Some(geom) = segment_geometry(
            start,
            end.unwrap_or(start),
            end.is_none(),
            time.start,
            time.end,
        ) else {
            continue;
        };
        latest = latest.max(geom.left + geom.width);
        let color = match phase {
            Phase::Waiting | Phase::Blocked => AMBER,
            Phase::Failed => RED,
            Phase::Ready | Phase::Completed => RESULT,
            _ if current => ACCENT,
            Phase::Tool => VIOLET,
            _ => PRIOR,
        };
        let text = match end {
            Some(_)
                if current || end == Some(horizon) && working(phase) && phase != Phase::Tool =>
            {
                format!("{} {} · {name}", tr(Msg::MonitorObserved), clock(start))
            }
            Some(end) => format!(
                "{} – {} · {name} · {} {}",
                clock(start),
                clock(end),
                tr(Msg::ToolCallsDuration),
                elapsed(end - start)
            ),
            None => format!("{} {} · {name}", tr(Msg::MonitorObserved), clock(start)),
        };
        if phase == Phase::Tool && last_tool.as_ref().is_none_or(|(at, _)| *at <= start) {
            last_tool = Some((start, text.clone()));
        }
        inspection = Some(text.clone());
        let bar = div()
            .id(format!("mark-{i}"))
            .tooltip(tip(text))
            .absolute()
            .left(relative(geom.left))
            .top(px(middle - density::TIMELINE_BAR_H / 2.))
            .h(px(density::TIMELINE_BAR_H))
            .rounded_full()
            .bg(rgb(color))
            .when(geom.ended, |d| d.size(px(6.)).mt(px(-1.)).ml(px(-3.)))
            .when(geom.ended && phase == Phase::Tool, |d| {
                d.size(px(8.))
                    .ml(px(-4.))
                    .mt(px(-2.))
                    .bg(rgb(BG))
                    .border_2()
                    .border_color(rgb(VIOLET))
            })
            .when(!geom.ended, |d| d.w(relative(geom.width)).min_w(px(1.)));
        track = track.child(bar);
        if phase == Phase::Tool && !geom.ended {
            // End caps are evidence too. A clipped boundary must not be
            // drawn as the beginning or end of a call at the viewport edge.
            for boundary in [Some(start), end].into_iter().flatten() {
                if !(time.start..=time.end).contains(&boundary) {
                    continue;
                }
                let x = (boundary - time.start) as f32 / (time.end - time.start) as f32;
                track = track.child(
                    div()
                        .absolute()
                        .left(relative(x))
                        .ml(px(-1.))
                        .top(px(middle - 5.))
                        .w(px(2.))
                        .h(px(10.))
                        .bg(rgb(VIOLET)),
                );
            }
        }
    }
    if live && time.following {
        track = track.child(
            div()
                .absolute()
                .right(px(-5.))
                .top(px(middle - 5.))
                .size(px(10.))
                .rounded_full()
                .bg(rgb(BG))
                .border_2()
                .border_color(rgb(ACCENT)),
        );
    }
    if !time.following && inspection.is_none() {
        let empty = tr(Msg::UsageTrendNoRecords);
        inspection = Some(empty.to_owned());
        track = track.child(
            txt(empty, 11., MUTED)
                .absolute()
                .left(px(6.))
                .top(px(middle - 8.)),
        );
    }
    if let Some((icon, label, color)) = status {
        // If recent activity occupies the end of the rail, move the caption
        // above it instead of painting an opaque label across an observation.
        let label = if time.following {
            label
        } else {
            format!("{} · {label}", tr(Msg::MonitorNow))
        };
        let crowded = !time.following
            || latest > 0.58
            || confidence != Confidence::Known
            || label.chars().count() > 18;
        track = track.child(
            row()
                .absolute()
                .right(px(if live && time.following { 13. } else { 7. }))
                .max_w(relative(0.97))
                .min_w_0()
                .top(px(if crowded {
                    (middle - 21.).max(0.)
                } else {
                    middle - 9.
                }))
                .gap(px(4.))
                .child(glyph(icon, color, 13.))
                .child(
                    txt(label, 11.5, color)
                        .font_weight(FontWeight::MEDIUM)
                        .flex_shrink_1()
                        .min_w_0()
                        .truncate(),
                ),
        );
    }
    (track, last_tool.map(|(_, info)| info).or(inspection))
}

#[cfg(test)]
mod tests {
    use super::*;
    use aitm::{Mark, Run, telemetry::LocalDetails};

    fn session(id: &str, path: &str, phase: Phase) -> Session {
        Session {
            source: "Codex".into(),
            id: id.into(),
            title: Some(format!(
                "Dashboard {id} — a deliberately long title to test truncation"
            )),
            local: Some(LocalDetails {
                project: Some(path.into()),
                model: Some("gpt-5.3-codex".into()),
                ..Default::default()
            }),
            runs: [(
                "turn".into(),
                Run {
                    phase,
                    at: now() - 30_000,
                    ..Default::default()
                },
            )]
            .into(),
            observers: [("hook".into(), true)].into(),
            observed: [("hook".into(), now() - 30_000)].into(),
            marks: vec![mark(phase, now() - 30_000)],
            ..Default::default()
        }
    }
    fn mark(phase: Phase, at: i64) -> Mark {
        Mark {
            at,
            phase,
            run: "turn".into(),
            call: String::new(),
            evidence: "fixture".into(),
        }
    }

    #[core::prelude::v1::test]
    fn group_by_observed_checkout_and_only_remove_the_matching_prefix() {
        let a = session("a", "/repo/dev/", Phase::Active);
        let b = session("b", "/repo/dev", Phase::Active);
        let c = session("c", "/other/dev", Phase::Waiting);
        let mut groups: [Vec<&Session>; 5] = Default::default();
        groups[1] = vec![&b, &a];
        groups[0] = vec![&c];
        let mut filters = MonitorGroupFilters::default();
        let rows = projects(&groups, &filters, [&a, &b, &c].into_iter());
        assert_eq!(
            (rows.len(), rows[0].label, rows[0].rows.len()),
            (1, "/repo/dev", 2)
        );
        assert_eq!(rows[0].rows[0].id, "a");
        filters.clear();
        let rows = projects(&groups, &filters, [&a, &b, &c].into_iter());
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].label, rows[1].label);
        assert_eq!(short_title("dev / Invoice", "/repo/dev"), "Invoice");
        assert_eq!(short_title("/repo/dev · Notes", "/repo/dev"), "Notes");
        assert_eq!(short_title("developer", "/repo/dev"), "developer");
        assert_eq!(short_title("dev", "/repo/dev"), "dev");
    }

    #[core::prelude::v1::test]
    fn gaps_tool_boundaries_and_unrelated_calls_have_no_invented_tail() {
        let generating = mark(Phase::Generating, 100);
        let tool = mark(Phase::Tool, 120);
        let gap = mark(Phase::Gap, 135);
        let resumed = mark(Phase::Active, 180);
        assert_eq!(activity_end(&generating, Some(&tool), 200, true), Some(120));
        assert_eq!(activity_end(&tool, Some(&gap), 200, true), None);
        assert_eq!(activity_end(&tool, Some(&resumed), 200, true), None);
        assert_eq!(activity_end(&tool, None, 200, true), None);
        assert_eq!(activity_end(&gap, Some(&resumed), 200, true), None);
        assert_eq!(activity_end(&resumed, None, 190, true), Some(190));
        assert_eq!(activity_end(&resumed, None, 180, true), None);
        let mut unrelated = tool.clone();
        unrelated.run = "another-run".into();
        assert_eq!(activity_end(&generating, Some(&unrelated), 200, true), None);
        assert_eq!(
            activity_end(&mark(Phase::Waiting, 120), None, 200, true),
            None
        );
        assert_eq!(segment_geometry(180, 190, false, 140, 160), None);
        assert_eq!(segment_geometry(120, 135, false, 140, 160), None);
    }

    #[core::prelude::v1::test]
    fn listing_does_not_erase_the_observed_interval_on_failure_or_bridge_a_gap() {
        let mut s = session("a", "/repo", Phase::Failed);
        let mut listing = mark(Phase::Active, 150);
        listing.run.clear();
        s.marks = vec![
            mark(Phase::Generating, 100),
            listing.clone(),
            mark(Phase::Failed, 200),
        ];
        let marks: Vec<_> = rail_marks(&s).collect();
        assert_eq!(marks.len(), 2);
        assert_eq!(
            activity_end(marks[0], Some(marks[1]), 300, false),
            Some(200)
        );
        s.marks.insert(1, mark(Phase::Gap, 130));
        assert_eq!(
            rail_marks(&s).map(|m| m.at).collect::<Vec<_>>(),
            [100, 130, 150, 200]
        );
        s.marks = vec![listing];
        assert_eq!(rail_marks(&s).count(), 1);
    }

    #[core::prelude::v1::test]
    fn distinguish_actions_and_only_confirm_a_real_completion() {
        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                for (phase, icon) in [
                    (Phase::Tool, "wrench"),
                    (Phase::Failed, "circle-alert"),
                    (Phase::Inactive, "moon"),
                    (Phase::Completed, "check"),
                    (Phase::Interrupted, "circle-alert"),
                    (Phase::Ready, "inbox"),
                ] {
                    let s = session("test", "/repo", phase);
                    let hint = status_hint(&s, Confidence::Known, None, now()).unwrap();
                    assert_eq!(hint.0, icon);
                    assert_eq!(hint.2 == RED, phase == Phase::Failed);
                }
                let mut s = session("test", "/repo", Phase::Waiting);
                for (reason, msg) in [
                    ("user_input", Msg::MonitorInputNeeded),
                    ("approval", Msg::MonitorApprovalNeeded),
                ] {
                    s.runs.get_mut("turn").unwrap().waiting_reason = Some(reason.into());
                    let hint = status_hint(&s, Confidence::Known, None, now()).unwrap();
                    assert_eq!((hint.1.as_str(), hint.2), (tr(msg), AMBER));
                }
                s.runs.get_mut("turn").unwrap().phase = Phase::Generating;
                assert!(status_hint(&s, Confidence::Known, None, now()).is_none());
                for (conf, icon) in [
                    (Confidence::Unknown, "clock"),
                    (Confidence::Paused, "pause"),
                ] {
                    let hint = status_hint(&s, conf, None, now()).unwrap();
                    assert_eq!(hint.0, icon);
                    assert!(hint.1.contains(Phase::Generating.label()));
                }
                s.results.insert("unread".into(), false);
                let hint = status_hint(&s, Confidence::Known, None, now()).unwrap();
                assert_eq!((hint.0, hint.2), ("inbox", RESULT));
            });
        }
    }

    // Uses actual GPUI input and layout without hardware display-link or AX
    // polling delays. Run under --release for representative timings.
    #[core::prelude::v1::test]
    #[ignore = "manual release timing for 100 sessions with dense activity"]
    fn dense_history_scroll_and_jump() {
        aitm::locale::with_thread_locale(Locale::En, || {
            let mut app = TestAppContext::single();
            app.update(gpui::init);
            let at = now();
            let sessions = (0..100)
                .map(|i| {
                    let mut s = session(
                        &format!("{i:03}"),
                        &format!("/work/branch-{}/services", i / 10),
                        if i == 99 {
                            Phase::Failed
                        } else {
                            Phase::Generating
                        },
                    );
                    s.marks = (0..41)
                        .map(|j| {
                            mark(
                                if j % 2 == 0 {
                                    Phase::Generating
                                } else {
                                    Phase::Tool
                                },
                                at - 810_000 + j * 18_000,
                            )
                        })
                        .collect();
                    if i == 99 {
                        s.marks.push(mark(Phase::Failed, at - 55_000));
                    }
                    s
                })
                .collect();
            let window = app.open_window(size(px(820.), px(540.)), |w, c| {
                let feed = c.new(|_| Feed::new());
                let updater = c.new(|_| update::Updater::new());
                let mut b = Board::new(w, c, &feed, &updater);
                b.data = Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                    sessions,
                    ..Default::default()
                }));
                b.page = Page::Monitor;

                b.status = None;
                b
            });
            let board = window.root(&mut app).unwrap();
            let mut cx = VisualTestContext::from_window(window.into(), &app);
            let draw = |cx: &mut VisualTestContext| cx.update(|w, c| w.draw(c).clear(c));
            draw(&mut cx);
            let bounds = app.read(|c| board.read(c).monitor_scroll(c).bounds());
            let action = point(
                bounds.left() + px(33.),
                bounds.top() - px(density::TIMELINE_RULER_H / 2.),
            );
            for _ in 0..3 {
                for delta in [-10000., 10000.] {
                    let start = Instant::now();
                    cx.simulate_event(ScrollEvent {
                        position: bounds.center(),
                        delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
                        ..Default::default()
                    });
                    draw(&mut cx);
                    let elapsed = start.elapsed();
                    app.read(|c| {
                        let scroll = board.read(c).monitor_scroll(c);
                        println!(
                            "scroll {delta} {:?}, top {}, bottom {}",
                            elapsed,
                            scroll.top_item(),
                            scroll.bottom_item()
                        );
                        if delta < 0. {
                            assert_eq!(scroll.bottom_item(), 108);
                        } else {
                            assert_eq!(scroll.top_item(), 0);
                        }
                    });
                }
                for jumping in [true, false] {
                    let start = Instant::now();
                    cx.simulate_click(action, Modifiers::default());
                    draw(&mut cx);
                    let elapsed = start.elapsed();
                    app.read(|c| {
                        let b = board.read(c);
                        let scroll = b.monitor_scroll(c);
                        println!(
                            "jump {jumping} {:?}, top {}, bottom {}",
                            elapsed,
                            scroll.top_item(),
                            scroll.bottom_item()
                        );
                        assert_eq!(b.group_filters.return_to.is_some(), jumping);
                        if jumping {
                            assert_eq!(scroll.bottom_item(), 109);
                            assert_eq!(b.selected.as_ref().unwrap().1, "099");
                        } else {
                            assert_eq!(scroll.top_item(), 0);
                        }
                    });
                }
            }
        });
    }

    #[cfg(debug_assertions)]
    #[core::prelude::v1::test]
    fn render_all_locales_and_keep_keyboard_order_scroll_and_time_independent() {
        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                for (n, width, height) in [(5, 820., 540.), (20, 1440., 900.), (100, 820., 540.)] {
                    let mut app = TestAppContext::single();
                    app.update(gpui::init);
                    let sessions = (0..n)
                        .map(|i| {
                            session(
                                &format!("{i:03}"),
                                &format!("/workspace/p{:02}", i / 5),
                                Phase::Generating,
                            )
                        })
                        .collect();
                    let window = app.open_window(size(px(width), px(height)), |w, c| {
                        let feed = c.new(|_| Feed::new());
                        let updater = c.new(|_| update::Updater::new());
                        let mut b = Board::new(w, c, &feed, &updater);
                        b.data = Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                            sessions,
                            ..Default::default()
                        }));
                        b.page = Page::Monitor;

                        b.status = None;
                        b.reduced = true;
                        b
                    });
                    let board = window.root(&mut app).unwrap();
                    let mut cx = VisualTestContext::from_window(window.into(), &app);
                    let draw = |cx: &mut VisualTestContext| cx.update(|w, c| w.draw(c).clear(c));
                    let start = Instant::now();
                    draw(&mut cx);
                    println!(
                        "timeline {loc:?} {width}x{height} n={n} first virtual draw {:?}",
                        start.elapsed()
                    );
                    for id in [
                        "filter-all",
                        "filter-1",
                        "filter-0",
                        "filter-2",
                        "time-range",
                        "project-0",
                        "session-Codex-000",
                    ] {
                        let rect = cx
                            .debug_bounds(id)
                            .unwrap_or_else(|| panic!("{loc:?}: {id}"));
                        assert!(
                            rect.left() >= px(0.)
                                && rect.right() <= px(width + 0.5)
                                && rect.size.width > px(0.),
                            "{loc:?} {id} {rect:?}"
                        );
                    }
                    if n == 5 {
                        cx.update(|w, c| board.read(c).filter_focus[1].clone().focus(w, c));
                        cx.simulate_keystrokes("tab");
                        draw(&mut cx);
                        cx.update(|w, c| {
                            let b = board.read(c);
                            assert!(b.filter_focus[2].is_focused(w), "{loc:?}");
                            assert_eq!(b.focused_filter(w), Some(group_meta(0, loc).0));
                        });
                    }
                    let row = cx.debug_bounds("session-Codex-000").unwrap();
                    assert_eq!(row.size.height, px(density::TIMELINE_ROW_BASE));
                    assert!(row.right() > px(width - 30.));
                    if n == 20 && loc == Locale::En {
                        cx.simulate_click(row.center(), Modifiers::default());
                        draw(&mut cx);
                        let picked = cx.debug_bounds("selection").unwrap();
                        assert_eq!(picked.size.width, px(2.));
                        let other = cx.debug_bounds("session-Codex-001").unwrap();
                        cx.simulate_mouse_move(other.center(), None, Modifiers::default());
                        draw(&mut cx);
                        assert_eq!(cx.debug_bounds("selection"), Some(picked));
                        cx.simulate_keystrokes("down");
                        draw(&mut cx);
                        assert_eq!(cx.debug_bounds("selection"), Some(picked));
                        cx.update(|w, c| {
                            let b = board.read(c);
                            assert_eq!(b.chosen().unwrap().id, "000");
                            assert!(
                                b.row_focus[&("Codex".to_string(), "001".to_string())]
                                    .is_focused(w)
                            );
                        });
                        cx.simulate_keystrokes("enter");
                        draw(&mut cx);
                        assert_eq!(
                            app.read(|c| board.read(c).chosen().unwrap().id.clone()),
                            "001"
                        );
                        assert_eq!(
                            cx.debug_bounds("selection").unwrap().top(),
                            other.top() + px(4.)
                        );
                        println!(
                            "hover and keyboard focus left detail on 000 until Enter selected 001"
                        );
                    }
                    if n != 100 || loc != Locale::En {
                        continue;
                    }
                    let viewport = cx.debug_bounds("board-rows").unwrap();
                    for delta in [-10000., 10000.] {
                        cx.simulate_event(ScrollEvent {
                            position: viewport.center(),
                            delta: ScrollDelta::Pixels(point(px(0.), px(delta))),
                            ..Default::default()
                        });
                        draw(&mut cx);
                        let scroll = app.read(|c| board.read(c).monitor_scroll(c).clone());
                        if delta < 0. {
                            assert_eq!(scroll.bottom_item(), 119);
                            assert!(
                                cx.debug_bounds("session-Codex-099").unwrap().bottom()
                                    <= viewport.bottom()
                            );
                        } else {
                            assert_eq!(scroll.top_item(), 0);
                            assert_eq!(scroll.offset().y, px(0.));
                        }
                        println!(
                            "100 sessions. Scroll delta {delta}, top {}, bottom {}, offset {:?}",
                            scroll.top_item(),
                            scroll.bottom_item(),
                            scroll.offset()
                        );
                    }
                    let header = cx.debug_bounds("project-0").unwrap().center();
                    cx.simulate_click(header, Modifiers::default());
                    draw(&mut cx);
                    assert!(cx.debug_bounds("session-Codex-000").is_none());
                    cx.update(|w, c| {
                        board.update(c, |b, c| {
                            assert_eq!(b.visible_keys(c).len(), 95);
                            assert_eq!(
                                b.visible_row_index(&("Codex".into(), "005".into()), c),
                                Some(2)
                            );
                            b.root.focus(w, c);
                        })
                    });
                    cx.simulate_keystrokes("down down enter");
                    draw(&mut cx);
                    app.read(|c| {
                        let b = board.read(c);
                        assert!(b.detail);
                        assert_eq!(b.selected.as_ref().unwrap().1, "006");
                    });
                    cx.simulate_keystrokes("escape");
                    draw(&mut cx);
                    let rows = cx.debug_bounds("board-rows").unwrap();
                    cx.simulate_event(ScrollEvent {
                        position: rows.center(),
                        delta: ScrollDelta::Pixels(point(px(0.), px(-260.))),
                        ..Default::default()
                    });
                    draw(&mut cx);
                    let offset = app.read(|c| board.read(c).monitor_scroll(c).offset());
                    assert!(offset.y < px(0.));
                    let all = cx.debug_bounds("filter-all").unwrap().center();
                    cx.simulate_click(all, Modifiers::default());
                    draw(&mut cx);
                    let running = cx.debug_bounds("filter-1").unwrap().center();
                    cx.simulate_click(running, Modifiers::default());
                    draw(&mut cx);
                    assert_eq!(
                        app.read(|c| board.read(c).monitor_scroll(c).offset()),
                        offset
                    );
                    let back = cx.debug_bounds("pan-left").unwrap().center();
                    cx.simulate_click(back, Modifiers::default());
                    draw(&mut cx);
                    let pinned = app.read(|c| board.read(c).end.unwrap());
                    cx.simulate_keystrokes("-");
                    draw(&mut cx);
                    app.read(|c| {
                        let b = board.read(c);
                        assert_eq!(b.end, Some(pinned));
                        assert_eq!(b.monitor_scroll(c).offset(), offset);
                        assert!(b.collapsed_projects.contains("/workspace/p00"));
                        assert_eq!(b.selected.as_ref().unwrap().1, "006");
                    });
                }
            });
        }
    }
}
