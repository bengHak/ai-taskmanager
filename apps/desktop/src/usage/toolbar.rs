use super::*;

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub(super) enum Filter {
    Clients,
    Models,
    Providers,
}

pub(super) enum Menu {
    Export,
    Filter(Filter),
    Dates(DateEditor),
}

pub(super) struct DateEditor {
    start: Entity<InputState>,
    end: Entity<InputState>,
    error: Option<DateError>,
}

#[derive(Debug, PartialEq, Eq)]
enum DateError {
    InvalidDate,
    ReversedRange,
}

impl DateError {
    fn message(&self) -> &'static str {
        match self {
            Self::InvalidDate => tr(Msg::UsageToolbarInvalidDates),
            Self::ReversedRange => tr(Msg::UsageToolbarStartBeforeEnd),
        }
    }
}

fn custom_period(start: &str, end: &str) -> Result<Period, DateError> {
    let start = start.parse().map_err(|_| DateError::InvalidDate)?;
    let end = end.parse().map_err(|_| DateError::InvalidDate)?;
    if start > end {
        return Err(DateError::ReversedRange);
    }
    Ok(Period::Custom(start, end))
}

pub(super) fn group_name(g: Group) -> &'static str {
    match g {
        Group::Hour => tr(Msg::UsageToolbarHourly),
        Group::Day => tr(Msg::UsageToolbarDaily),
        Group::Month => tr(Msg::UsageToolbarMonthly),
        Group::Week => tr(Msg::UsageToolbarWeekly),
        Group::Profile => tr(Msg::UsageToolbarProfile24h),
        Group::Model => tr(Msg::CommonModel),
        Group::Provider => tr(Msg::UsageToolbarProvider),
        Group::ClientModel => tr(Msg::UsageToolbarAgentModel),
        Group::Project => tr(Msg::UsageToolbarProjects),
        Group::Repo => tr(Msg::UsageToolbarRepos),
        Group::Worktree => tr(Msg::UsageToolbarWorktrees),
        Group::Folder => tr(Msg::UsageToolbarFolders),
        Group::Session => tr(Msg::CommonSessions),
        Group::Agent => tr(Msg::UsageScreenAgents),
    }
}
pub(super) fn label(key: &Bucket) -> String {
    match key {
        Bucket::Project(None) => tr(Msg::UsageToolbarUnknownProject).into(),
        Bucket::Repo(Some((id, name))) => super::quota_breakdown::label_for_unknown_or_non_git(id)
            .map(str::to_owned)
            .unwrap_or_else(|| name.clone()),
        Bucket::Repo(None) => tr(Msg::UsageQuotaUnknownFolder).into(),
        Bucket::Worktree(id, name, deleted) => {
            if let Some(special) = super::quota_breakdown::label_for_unknown_or_non_git(id) {
                special.into()
            } else if *deleted {
                format!("{name} · {}", super::quota_breakdown::deleted_badge_text())
            } else {
                name.clone()
            }
        }
        Bucket::Folder(Some((_, name)), true) => {
            format!("{name} · {}", super::quota_breakdown::deleted_badge_text())
        }
        Bucket::Folder(Some((_, name)), false) => name.clone(),
        Bucket::Folder(None, _) => tr(Msg::UsageQuotaUnknownFolder).into(),
        Bucket::UnknownDate => tr(Msg::UsageChartsUnknownDate).into(),
        Bucket::Session(c, None) => format!(
            "{} · {}",
            tr(Msg::UsageToolbarUnidentifiedSession),
            client(c)
        ),
        Bucket::Agent(c) => client(c).into(),
        Bucket::Account(c, p) => format!(
            "{} · {}",
            client(c),
            p.as_ref()
                .map_or(tr(Msg::UsageToolbarAccountAggregate), |(_, name)| name
                    .as_str())
        ),
        Bucket::WeekdayHour(wd, h) => {
            format!("{} {h:02}:00", crate::charts::copy::weekday_name(*wd))
        }
        _ => key.label(),
    }
}
pub(super) fn client(id: &str) -> &str {
    aitm::monitor_clients::source(id).unwrap_or(id)
}
fn toggle<T: Ord + Clone>(set: &mut BTreeSet<T>, item: &T) {
    if !set.remove(item) {
        set.insert(item.clone());
    }
}

pub(super) fn strip() -> Div {
    row()
        .w_full()
        .flex_none()
        .flex_wrap()
        .gap(px(5.))
        .px(px(density::PAGE_PAD_X))
        .py(px(5.))
}
pub(super) fn compact_button(
    id: impl Into<SharedString>,
    name: impl Into<SharedString>,
    active: bool,
    c: &Context<Board>,
    f: impl Fn(&mut Board, &mut Window, &mut Context<Board>) + 'static,
) -> Control {
    let id = id.into();
    let dbg = id.clone();
    button(id, name, active, c, f)
        .debug_selector(move || dbg.to_string())
        .h(px(24.))
        .px(px(8.))
        .text_size(px(11.5))
}

impl Board {
    pub(super) fn usage_modes(&self, mut heading: Div, table_only: bool, c: &Context<Self>) -> Div {
        let screen = self.usage.location.screen;
        if matches!(screen, Screen::Overview | Screen::Models | Screen::Agents) {
            for (three, label) in [(false, "2D"), (true, "3D")] {
                let active = self.usage.location.report_3d == three && !table_only;
                let view = if three {
                    crate::charts::copy::view_skyline()
                } else if screen == Screen::Agents {
                    crate::charts::copy::view_table()
                } else {
                    crate::charts::copy::view_trend()
                };
                heading = heading.child(
                    compact_button(
                        format!("usage-mode-{label}"),
                        label,
                        active,
                        c,
                        move |b, _, _| b.switch_report_3d(three),
                    )
                    .aria_description(view)
                    .aria_toggled(if active {
                        Toggled::True
                    } else {
                        Toggled::False
                    })
                    .tooltip(tip(format!("{label} · {view}"))),
                );
            }
        } else if screen == Screen::Time {
            let cur_view = self.usage.location.time_view;
            for (view, label) in [
                (TimeView::Trend, crate::charts::copy::view_trend()),
                (TimeView::Heatmap, crate::charts::copy::view_heatmap()),
                (TimeView::Skyline, crate::charts::copy::view_skyline()),
            ] {
                heading = heading.child(compact_button(
                    format!("usage-time-view-{view:?}"),
                    label,
                    cur_view == view && !table_only,
                    c,
                    move |b, _, _| b.switch_time_view(view),
                ));
            }
        } else if screen == Screen::Activity {
            let is_3d = self.usage.location.activity_3d;
            heading = heading
                .child(compact_button(
                    "usage-activity-2d",
                    crate::charts::copy::view_activity_2d(),
                    !is_3d && !table_only,
                    c,
                    |b, _, _| b.switch_activity_3d(false),
                ))
                .child(compact_button(
                    "usage-activity-3d",
                    crate::charts::copy::view_skyline(),
                    is_3d && !table_only,
                    c,
                    |b, _, _| b.switch_activity_3d(true),
                ));
        } else if screen == Screen::Projects {
            let is_3d = self.usage.location.projects_3d;
            heading = heading
                .child(compact_button(
                    "usage-projects-table",
                    crate::charts::copy::view_table(),
                    !is_3d,
                    c,
                    |b, _, _| b.usage.location.projects_3d = false,
                ))
                .child(compact_button(
                    "usage-projects-3d",
                    crate::charts::copy::view_cluster_3d(),
                    is_3d,
                    c,
                    |b, _, _| b.usage.location.projects_3d = true,
                ));
        }
        heading
    }

    pub(super) fn usage_groups(&self, mut heading: Div, c: &Context<Self>) -> Div {
        let screen = self.usage.location.screen;
        let scoped_repo = self
            .usage
            .location
            .query
            .scope
            .iter()
            .any(|k| matches!(k, Bucket::Repo(_)));
        let choices: &[Group] = match screen {
            Screen::Overview => &[Group::Hour, Group::Day, Group::Month],
            Screen::Time => &[Group::Hour, Group::Profile, Group::Day, Group::Month],
            Screen::Models => &[Group::Model, Group::Provider, Group::ClientModel],
            Screen::Projects if scoped_repo => &[Group::Worktree, Group::Folder, Group::Session],
            Screen::Projects => &[Group::Repo, Group::Folder, Group::Session],
            _ => &[],
        };
        heading = heading.child(div().flex_1());
        if !choices.is_empty() {
            heading = heading.child(txt(tr(Msg::UsageToolbarGroup), 11., MUTED));
        }
        for g in choices.iter().copied() {
            heading = heading.child(
                compact_button(
                    format!("usage-group-{g:?}"),
                    group_name(g),
                    self.usage.location.query.group == g,
                    c,
                    move |b, _, _| b.set_usage_group(g),
                )
                .aria_label(format!(
                    "{} · {}",
                    tr(Msg::UsageToolbarGroup),
                    group_name(g)
                )),
            );
        }
        if screen == Screen::Models
            && self.usage.location.query.scope.iter().any(|k| {
                matches!(
                    k,
                    Bucket::Hour(..) | Bucket::Profile(_) | Bucket::WeekdayHour(..)
                )
            })
        {
            heading = heading.child(compact_button(
                "usage-hour-sessions",
                tr(Msg::CommonSessions),
                false,
                c,
                |b, w, c| {
                    b.save_usage_location(false, w, c);
                    b.usage.location.screen = Screen::Projects;
                    b.usage.location.report_3d = false;
                    b.usage.location.projects_3d = false;
                    b.set_usage_group(Group::Session);
                    b.usage_search.update(c, |s, c| s.set_value("", w, c));
                    b.root.focus(w, c);
                },
            ));
        }
        heading
    }

    pub(super) fn usage_header(&self, split: bool, c: &Context<Self>) -> Div {
        let v = &self.usage;
        let mut header = strip().bg(rgb(SURFACE_DIM)).gap(px(8.));
        if let Some(entry) = v.history.last().filter(|_| v.detail.is_none()) {
            let back = tr(Msg::CommonBackAlt);
            let target = entry.target();
            header = header
                .child(
                    control("usage-back", back, false, c, |b, w, c| {
                        b.usage.menu = None;
                        b.back_usage(w, c);
                    })
                    .debug_selector(|| "usage-back".into())
                    .aria_description(target)
                    .aria_keyshortcuts("Escape")
                    .tooltip(tip(format!("{back} · {target}  (Esc)")))
                    .h(px(24.))
                    .px(px(6.))
                    .gap(px(5.))
                    .bg(rgb(SURFACE_DIM))
                    .border_color(rgb(SURFACE_DIM))
                    .child(glyph("arrow-left", TEXT, 15.))
                    .child(target),
                )
                .child(div().w(px(1.)).h(px(16.)).bg(rgb(LINE)));
        }
        header = header
            .child(icon_badge(
                "database",
                VIOLET,
                density::ICON_BADGE_ROW,
                density::ICON_GLYPH_ROW,
            ))
            .child(title(tr(if v.location.screen == Screen::Subscriptions {
                Msg::UsageSubTitle
            } else {
                Msg::UsageToolbarLocalUsage
            })));
        if v.location.screen == Screen::Subscriptions {
            header = header.child(
                txt(tr(Msg::UsageQuotaSubtitle), 11.5, SUB)
                    .flex_1()
                    .min_w_0()
                    .whitespace_normal(),
            );
        } else {
            if let Some((revision, zone)) = v
                .index
                .as_ref()
                .map(|(rev, index)| (rev, index.timezone))
                .or_else(|| v.saved_week.as_ref().map(|(rev, zone, _, _)| (rev, *zone)))
            {
                header = header.child(mono(
                    format!("{}  ·  {}", clock(qa_clock().unwrap_or(*revision)), zone),
                    11.,
                    SUB,
                ));
            }
            header = header.child(div().flex_1());
            if split {
                header = header.child(
                    control(
                        "usage-jump-table",
                        tr(Msg::UsageChartsJumpToTable),
                        false,
                        c,
                        |b, w, c| {
                            b.usage.table_focus.as_ref().unwrap_or(&b.root).focus(w, c);
                        },
                    )
                    .debug_selector(|| "usage-jump-table".into())
                    .h(px(24.))
                    .px(px(7.))
                    .gap(px(5.))
                    .justify_center()
                    .tooltip(tip(tr(Msg::UsageChartsJumpToTable)))
                    .child(glyph("table", SUB, 14.))
                    .child(tr(Msg::UsageChartsJumpToTable)),
                );
            }

            if self
                .usage_query_key(c)
                .is_some_and(|key| v.results.as_ref().is_some_and(|r| r.key == key))
            {
                let exporting = matches!(v.menu, Some(Menu::Export));
                header = header.child(
                    compact_button(
                        "usage-export",
                        tr(Msg::UsageToolbarExport),
                        exporting,
                        c,
                        move |b, _, _| {
                            b.usage.menu = (!exporting).then_some(Menu::Export);
                        },
                    )
                    .aria_expanded(exporting),
                );
            }
            let recollect = tr(Msg::UsageLegacyRecollect);
            header = header.child(
                gpui::base::Button::new("usage-refresh")
                    .accessibility_id("usage-refresh")
                    .accessibility_label(recollect)
                    .disabled(!self.can_recollect())
                    .h(px(24.))
                    .px(px(8.))
                    .flex_none()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(CONTROL_BORDER))
                    .bg(rgb(RAISED))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(TEXT_SOFT))
                    .when(self.can_recollect(), |button| button.cursor_pointer())
                    .focus_visible(|s| s.border_color(rgb(ACCENT)))
                    .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(TEXT)))
                    .styles(|s| s.disabled(|s| s.bg(rgb(SURFACE_DIM)).text_color(rgb(MUTED))))
                    .child(recollect)
                    .on_click(c.listener(|b, _, _, c| {
                        if b.can_recollect() {
                            b.usage.refresh = true;
                            c.notify();
                        }
                    })),
            );
        }
        let mut nav = strip().bg(rgb(SURFACE)).gap(px(5.));
        for screen in [
            Screen::Overview,
            Screen::Time,
            Screen::Models,
            Screen::Agents,
            Screen::Projects,
            Screen::Activity,
            Screen::Subscriptions,
        ] {
            nav = nav.child(
                compact_button(
                    format!("usage-{screen:?}"),
                    screen.name(),
                    v.location.screen == screen,
                    c,
                    move |b, w, c| b.usage_screen(screen, w, c),
                )
                .when(v.location.screen != screen, |button| {
                    button
                        .bg(rgb(SURFACE))
                        .border_color(rgb(SURFACE))
                        .text_color(rgb(SUB))
                }),
            );
        }
        if split || v.location.screen == Screen::Agents && !v.location.report_3d {
            nav = self.usage_modes(nav.child(div().flex_1()), false, c);
        }
        col().flex_none().child(header).child(line()).child(nav)
    }

    pub(super) fn usage_controls(&self, split: bool, c: &Context<Self>) -> Div {
        let q = &self.usage.location.query;
        let mut bar = strip().bg(rgb(SURFACE_DIM));
        for (p, name) in [
            (Period::Today, tr(Msg::UsageToolbarToday)),
            (Period::Week, tr(Msg::ToolCallsWindow7d)),
            (Period::ThirtyDays, tr(Msg::ToolCallsWindow30d)),
            (Period::Month, tr(Msg::UsageToolbarThisMonth)),
            (Period::All, tr(Msg::CommonAll)),
        ] {
            bar = bar.child(compact_button(
                format!("usage-period-{p:?}"),
                name,
                q.period == p,
                c,
                move |b, _, _| b.usage_period(p),
            ));
        }
        bar = bar
            .child(compact_button(
                "usage-date",
                tr(Msg::UsageToolbarCustom),
                matches!(q.period, Period::Custom(..)),
                c,
                |b, w, c| b.usage_dates(w, c),
            ))
            .child(div().w(px(1.)).h(px(16.)).mx(px(3.)).bg(rgb(LINE)));
        if self.usage.location.screen == Screen::Activity {
            bar = bar.child(compact_button(
                "usage-year",
                tr(Msg::UsageToolbarYear),
                q.period == Period::Year,
                c,
                |b, _, _| b.usage_period(Period::Year),
            ));
        }
        bar = bar.child(txt(tr(Msg::UsageToolbarFilter), 11., MUTED));
        for (menu, name, count) in [
            (Filter::Clients, tr(Msg::UsageLegacyClient), q.clients.len()),
            (Filter::Models, tr(Msg::CommonModel), q.models.len()),
            (
                Filter::Providers,
                tr(Msg::UsageToolbarProvider),
                q.providers.len(),
            ),
        ] {
            let name = if count > 0 {
                format!("{name} · {count}")
            } else {
                name.to_owned()
            };
            bar = bar.child(
                compact_button(
                    format!("usage-filter-{menu:?}"),
                    name.clone(),
                    count > 0 || matches!(&self.usage.menu, Some(Menu::Filter(f)) if *f == menu),
                    c,
                    move |b, _, _| {
                        b.usage.menu = if matches!(&b.usage.menu, Some(Menu::Filter(f)) if *f == menu) {
                            None
                        } else {
                            Some(Menu::Filter(menu))
                        };
                    },
                )
                .aria_label(format!("{} · {name}",tr(Msg::UsageToolbarFilter)))
                .gap(px(5.))
                .child(glyph("chevron-down", SUB, 10.)),
            );
        }
        if self.usage.location.screen == Screen::Models {
            let compare = self.usage.location.compare;
            bar = bar.child(
                compact_button(
                    "usage-compare",
                    if compare {
                        tr(Msg::UsageToolbarHideComparison)
                    } else {
                        tr(Msg::UsageToolbarComparePrevious)
                    },
                    compare,
                    c,
                    |b, _, _| b.toggle_usage_comparison(),
                )
                .aria_keyshortcuts("C")
                .tooltip(tip(tr(Msg::UsageToolbarShortcutC))),
            );
        }
        if split {
            bar = self.usage_groups(bar, c);
        }
        let mut result = col().flex_none().child(bar);
        if let Some(menu) = &self.usage.menu {
            result = result.child(self.usage_menu(menu, c));
        }
        let mut chips = strip();
        for (i, k) in q.scope.iter().enumerate() {
            chips = chips.child(compact_button(
                format!("scope-{i}"),
                format!("{}  ×", label(k)),
                true,
                c,
                move |b, _, _| {
                    b.dismiss_usage_dates();
                    b.usage.location.query.scope.remove(i);
                    b.usage.scroll.set_offset(Point::default());
                    b.usage.location.page = 0;
                    b.usage.location.series_page = 0;
                    b.usage.location.chart_zoom = None;
                    b.usage.location.clear_target();
                },
            ));
        }
        for k in q
            .clients
            .iter()
            .map(|c| Bucket::Agent(c.clone()))
            .chain(
                q.models
                    .iter()
                    .map(|(p, m)| Bucket::Model(p.clone(), m.clone())),
            )
            .chain(q.providers.iter().cloned().map(Bucket::Provider))
        {
            chips = chips.child(compact_button(
                format!("applied-{k:?}"),
                format!("{}  ×", label(&k)),
                true,
                c,
                move |b, _, _| {
                    b.dismiss_usage_dates();
                    b.toggle_usage_filter(&k);
                },
            ));
        }
        if !q.scope.is_empty()
            || !q.clients.is_empty()
            || !q.models.is_empty()
            || !q.providers.is_empty()
        {
            result = result.child(
                div()
                    .id("usage-applied-filters")
                    .max_h(px(68.))
                    .overflow_y_scroll()
                    .child(chips),
            );
        }
        if !self.usage.hint.is_empty() {
            result = result.child(txt(self.usage.hint.clone(), 11.5, AMBER).px(px(14.)));
        }
        result
    }

    fn toggle_usage_filter(&mut self, key: &Bucket) {
        let q = &mut self.usage.location.query;
        match key {
            Bucket::Agent(c) => toggle(&mut q.clients, c),
            Bucket::Model(p, m) => toggle(&mut q.models, &(p.clone(), m.clone())),
            Bucket::Provider(p) => toggle(&mut q.providers, p),
            _ => return,
        }
        self.usage.scroll.set_offset(Point::default());
        self.usage.location.page = 0;
        self.usage.location.series_page = 0;
        self.usage.location.chart_zoom = None;
        self.usage.location.clear_target();
    }
    fn usage_menu(&self, menu: &Menu, c: &Context<Self>) -> Div {
        let mut bar = strip();
        if let Menu::Dates(editor) = menu {
            for (input, name) in [
                (&editor.start, tr(Msg::UsageToolbarStartDate)),
                (&editor.end, tr(Msg::UsageToolbarEndDate)),
            ] {
                bar = bar.child(
                    row()
                        .flex_none()
                        .gap(px(5.))
                        .child(txt(name, 11., SUB))
                        .child(
                            div()
                                .w(px(130.))
                                .child(Input::new(input).small().aria_label(name)),
                        ),
                );
            }
            bar = bar.child(compact_button(
                "apply-period",
                tr(Msg::CommonApply),
                true,
                c,
                |b, w, c| {
                    let Some(Menu::Dates(editor)) = b.usage.menu.as_mut() else {
                        return;
                    };
                    match custom_period(&editor.start.read(c).value(), &editor.end.read(c).value())
                    {
                        Ok(period) => {
                            b.usage_period(period);
                            b.root.focus(w, c);
                        }
                        Err(error) => editor.error = Some(error),
                    }
                },
            ));
        } else if matches!(menu, Menu::Export) {
            bar = bar.child(txt(tr(Msg::UsageExportScope), 11.5, SUB));
            for (id, csv) in [("CSV", true), ("JSON", false)] {
                bar = bar.child(compact_button(
                    format!("usage-export-{id}"),
                    id,
                    false,
                    c,
                    move |b, _, c| {
                        b.usage.menu = None;
                        b.export_usage(csv, c);
                    },
                ));
            }
        } else if let Menu::Filter(filter) = menu
            && let Some((_, idx)) = &self.usage.index
        {
            let q = &self.usage.location.query;
            let values: Vec<(Bucket, bool)> = match filter {
                Filter::Clients => idx
                    .choices
                    .clients
                    .iter()
                    .map(|v| (Bucket::Agent(v.clone()), q.clients.contains(v)))
                    .collect(),
                Filter::Models => idx
                    .choices
                    .models
                    .iter()
                    .map(|v| {
                        (
                            Bucket::Model(v.0.clone(), v.1.clone()),
                            q.models.contains(v),
                        )
                    })
                    .collect(),
                Filter::Providers => idx
                    .choices
                    .providers
                    .iter()
                    .map(|v| (Bucket::Provider(v.clone()), q.providers.contains(v)))
                    .collect(),
            };
            for (i, (key, active)) in values.into_iter().enumerate() {
                bar = bar.child(compact_button(
                    format!("usage-choice-{i}"),
                    label(&key),
                    active,
                    c,
                    move |b, _, _| b.toggle_usage_filter(&key),
                ));
            }
        }
        bar = bar.child(compact_button(
            "usage-menu-done",
            tr(Msg::CommonDone),
            false,
            c,
            |b, w, c| {
                b.usage.menu = None;
                // Done removes the focused button. Keep keyboard shortcuts routed to the board.
                b.root.focus(w, c);
            },
        ));
        let mut content = col().bg(rgb(RAISED)).child(bar);
        if let Menu::Dates(DateEditor {
            error: Some(error), ..
        }) = menu
        {
            content = content.child(
                txt(error.message(), 11.5, AMBER)
                    .px(px(density::PAGE_PAD_X))
                    .pb(px(5.)),
            );
        }
        div().max_h(px(160.)).child(
            div()
                .id("usage-menu-scroll")
                .max_h(px(160.))
                .overflow_y_scroll()
                .child(content),
        )
    }
    fn usage_dates(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if matches!(self.usage.menu, Some(Menu::Dates(_))) {
            return;
        }
        let today = usage_now().with_timezone(&chrono::Local).date_naive();
        let (a, b) = self
            .usage
            .location
            .query
            .period
            .dates(today)
            .unwrap_or((today, today));
        let start = c.new(|c| {
            let mut input = InputState::new(w, c);
            input.set_value(a.to_string(), w, c);
            input
        });
        let end = c.new(|c| {
            let mut input = InputState::new(w, c);
            input.set_value(b.to_string(), w, c);
            input
        });
        self.usage.menu = Some(Menu::Dates(DateEditor {
            start,
            end,
            error: None,
        }));
    }
    fn export_usage(&mut self, csv: bool, c: &mut Context<Self>) {
        let Some(report) = self
            .usage
            .results
            .clone()
            .filter(|r| Some(&r.key) == self.usage_query_key(c).as_ref())
        else {
            return;
        };
        let Some((rev, index)) = &self.usage.index else {
            return;
        };
        let rev = *rev;
        let zone = index.timezone.to_string();
        let name = format!(
            "aitm-usage-{}.{}",
            report.key.today,
            if csv { "csv" } else { "json" }
        );
        let pick = c.prompt_for_new_path(std::path::Path::new("."), Some(&name));
        c.spawn(async move |this, c| {
            let Ok(Ok(Some(path))) = pick.await else {
                return;
            };
            let saved = c
                .background_executor()
                .spawn(async move {
                    dashboard::Export {
                        rows: &report.main.rows,
                        query: &report.key.query,
                        timezone: &zone,
                        collected: rev,
                        today: report.key.today,
                    }
                    .save(&path, csv)
                    .is_ok()
                })
                .await;
            let _ = this.update(c, |b, c| {
                b.usage.hint = if saved {
                    tr(Msg::UsageToolbarExportSaved)
                } else {
                    tr(Msg::UsageToolbarSaveFileFailed)
                }
                .into();
                c.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{DateError, Period, custom_period};
    use chrono::NaiveDate;

    #[test]
    fn custom_dates_distinguish_invalid_dates_and_reversed_ranges() {
        assert_eq!(
            custom_period("invalid", "2026-12-10"),
            Err(DateError::InvalidDate)
        );
        assert_eq!(
            custom_period("2026-12-09", "2026-02-30"),
            Err(DateError::InvalidDate)
        );
        assert_eq!(
            custom_period("2026-12-11", "2026-12-10"),
            Err(DateError::ReversedRange)
        );
        let start = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        assert_eq!(
            custom_period("2026-12-09", "2026-12-10"),
            Ok(Period::Custom(start, end))
        );
        assert_eq!(
            custom_period("2026-12-10", "2026-12-10"),
            Ok(Period::Custom(end, end))
        );
    }
}
