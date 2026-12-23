use super::*;
use aitm::doctor::{Action, DesktopPlan, Finding, RepairStatus, Report, Scope, Target};

#[derive(Default)]
pub(super) struct Doctor {
    pub(super) target: Target,
    pub(super) scroll: ScrollHandle,
    return_to_list: bool,
    generation: u64,
    busy: bool,
    plans: Vec<DesktopPlan>,
    review: Option<Action>,
    repairing: bool,
    details: bool,
    older_gaps: usize,
    report: Option<Report>,
    status: Option<Msg>,
}

impl Doctor {
    pub(super) fn in_review(&self) -> bool {
        self.review.is_some()
    }

    fn begin_review(&mut self, generation: u64, action: Action) {
        if self.busy
            || self.repairing
            || self.generation != generation
            || !self
                .plans
                .iter()
                .any(|p| p.target == self.target && p.action == action)
        {
            return;
        }
        self.generation += 1;
        self.review = Some(action);
        self.scroll.set_offset(Point::default());
    }

    pub(super) fn cancel_review(&mut self) -> bool {
        if self.review.take().is_none() {
            return false;
        }
        self.generation += 1;
        true
    }

    fn take_review(&mut self, generation: u64) -> Option<DesktopPlan> {
        if self.busy || self.repairing || self.generation != generation {
            return None;
        }
        let action = self.review.take()?;
        let plan = self
            .plans
            .iter()
            .find(|p| p.action == action && p.target == self.target)?
            .clone();
        self.repairing = true;
        Some(plan)
    }
}

fn check_tone(finding: Finding) -> u32 {
    match finding {
        Finding::Paused => SUB,
        Finding::Responsive
        | Finding::Compatible
        | Finding::FileReadable
        | Finding::Registered
        | Finding::Bridge
        | Finding::MatchingTab
        | Finding::Idle
        | Finding::Observing
        | Finding::Inventory
        | Finding::Completed
        | Finding::SessionIdle
        | Finding::NoIssues
        | Finding::NewSignal
        | Finding::RestoredIdle
        | Finding::ConfirmedEnd
        | Finding::Resumed
        | Finding::FreshCollector
        | Finding::Repaired => GREEN,
        Finding::Offline
        | Finding::Unresponsive
        | Finding::Mismatch
        | Finding::Permission
        | Finding::Unreadable
        | Finding::InvalidHost
        | Finding::NoProfile
        | Finding::NoBridge
        | Finding::MissingTab
        | Finding::AdapterError
        | Finding::Disconnected
        | Finding::Failed
        | Finding::ActionFailed
        | Finding::IssuesDetected => RED,
        _ => AMBER,
    }
}

fn optional_chrome_setup(checks: &[aitm::doctor::Check], expected: bool) -> bool {
    !expected
        && checks
            .iter()
            .any(|c| c.component == "Chrome host" && c.finding == Finding::Missing)
        && checks
            .iter()
            .any(|c| c.component == "Chrome bridge" && c.finding == Finding::NoProfile)
        && !checks.iter().any(|c| {
            c.component == "Chrome tab"
                || (c.component == "Chrome bridge" && c.finding != Finding::NoProfile)
        })
}

fn component_label(component: &'static str, loc: Locale) -> &'static str {
    match component {
        "Build" => tr_for(loc, Msg::DoctorComponentBuild),
        "History" => tr_for(loc, Msg::DoctorComponentHistory),
        "Run" => tr_for(loc, Msg::DoctorComponentRun),
        "Session" => tr_for(loc, Msg::DoctorComponentSession),
        "Sessions" => tr_for(loc, Msg::DoctorComponentSessions),
        "Chrome host" => tr_for(loc, Msg::DoctorComponentChromeHost),
        "Chrome bridge" => tr_for(loc, Msg::DoctorComponentChromeBridge),
        "Provider record" => tr_for(loc, Msg::DoctorComponentProviderRecord),
        "Chrome tab" => tr_for(loc, Msg::DoctorComponentChromeTab),
        "Source" => tr_for(loc, Msg::CommonSource),
        s => s,
    }
}

impl Board {
    pub(super) fn open_global_doctor(&mut self, c: &mut Context<Self>) {
        self.open_settings(SettingsSection::Observation);
        self.run_doctor(None, c);
    }

    pub(super) fn open_row_doctor(&mut self, key: &Key, c: &mut Context<Self>) {
        self.open_doctor(key.0.clone(), Some(key.1.clone()), c);
        self.doctor.return_to_list = true;
    }

    pub(super) fn back_from_doctor(&mut self, w: &mut Window, c: &mut Context<Self>) {
        let session = self
            .doctor
            .target
            .source
            .clone()
            .zip(self.doctor.target.session.clone());
        let return_to_list = self.doctor.return_to_list;
        self.go(Page::Monitor);
        if return_to_list {
            let focus = session
                .as_ref()
                .and_then(|key| self.row_focus.get(key))
                .unwrap_or(&self.root);
            focus.focus(w, c);
            return;
        }
        if let Some(key) = session
            && self.data.get_session(&key.0, &key.1).is_some()
        {
            if self.selected.as_ref() == Some(&key) {
                self.detail = true;
            } else {
                self.select(key);
            }
        }
    }

    pub(super) fn open_doctor(
        &mut self,
        source: String,
        session: Option<String>,
        c: &mut Context<Self>,
    ) {
        self.open_settings(SettingsSection::Observation);
        self.connection_source = Some(source.clone());
        self.doctor.older_gaps = 0;
        self.doctor.target = Target {
            source: Some(source),
            session,
        };
        self.run_doctor(None, c);
    }

    pub(super) fn doctor_status_button(&self, compact: bool, c: &Context<Self>) -> Control {
        let loc = locale();

        let status_label = if self.status.is_none() {
            tr_for(loc, Msg::NavStatusConnected)
        } else {
            tr_for(loc, Msg::NavStatusWaiting)
        };
        let tooltip_text = if compact {
            format!("{status_label} · {}", tr_for(loc, Msg::DoctorHeaderTooltip))
        } else {
            tr_for(loc, Msg::DoctorHeaderTooltip).to_owned()
        };
        let mut ctrl = raw_control(
            "top-open-doctor",
            format!("{status_label} · Doctor"),
            false,
            c,
            |b, _, c| b.open_global_doctor(c),
        )
        .debug_selector(|| "nav-doctor-status".into())
        .mr(px(if compact { 4. } else { 6. }))
        .h(px(26.))
        .px(px(if compact { 6. } else { 7. }))
        .gap(px(if compact { 5. } else { 6. }))
        .bg(gpui::transparent_black())
        .border_color(gpui::transparent_black())
        .hover(|s| s.bg(rgb(RAISED)).border_color(rgb(LINE)))
        .tooltip(tip(tooltip_text))
        .child(
            div()
                .flex_none()
                .size(px(7.))
                .rounded_full()
                .bg(rgb(if self.status.is_none() { GREEN } else { AMBER })),
        );
        if !compact && self.status.is_none() {
            ctrl = ctrl.child(
                txt(status_label, if compact { 11. } else { 12. }, SUB)
                    .font_weight(FontWeight::MEDIUM),
            );
        }
        ctrl.child(txt("Doctor", if compact { 11. } else { 12. }, ACCENT))
    }

    pub(super) fn check_doctor(&mut self, c: &mut Context<Self>) {
        self.doctor.cancel_review();
        self.run_doctor(None, c);
    }

    fn run_doctor(&mut self, plan: Option<DesktopPlan>, c: &mut Context<Self>) {
        let action = plan.as_ref().map(|p| p.action);
        if self.doctor.busy {
            return;
        }
        self.doctor.scroll.set_offset(Point::default());
        self.doctor.busy = true;
        self.doctor.generation += 1;
        let generation = self.doctor.generation;
        self.doctor.status = Some(match action {
            Some(Action::Fix) => Msg::DoctorStatusRunningFix,
            Some(_) => Msg::DoctorStatusRunningRepair,
            None => Msg::DoctorStatusChecking,
        });
        let target = self.doctor.target.clone();
        c.notify();
        c.spawn(async move |this, c| {
            let result = c
                .background_executor()
                .spawn(async move {
                    if let Some(plan) = plan {
                        aitm::doctor::desktop_repair(plan)
                    } else {
                        aitm::doctor::desktop_diagnose(target)
                    }
                })
                .await;
            let _ = this.update(c, |b, c| {
                if action.is_some() {
                    b.doctor.repairing = false;
                    b.poll_collector(c);
                    b.refresh_chrome_host();
                }
                if generation != b.doctor.generation {
                    if action.is_some()
                        && b.page == Page::Settings
                        && b.settings_section == SettingsSection::Observation
                    {
                        b.check_doctor(c);
                    }
                    return;
                }
                b.doctor.busy = false;
                b.doctor.status = None;
                match result {
                    Ok((r, plans)) => {
                        b.doctor.report = Some(r);
                        b.doctor.plans = plans;
                    }
                    Err(_) => {
                        b.doctor.plans.clear();
                        b.doctor.report = None;
                        b.doctor.status = Some(Msg::DoctorStatusUnavailable);
                    }
                }
                c.notify();
            });
        })
        .detach();
    }

    pub(super) fn clear_doctor(&mut self) {
        self.doctor = Doctor {
            generation: self.doctor.generation + 1,
            repairing: self.doctor.repairing,
            ..Default::default()
        };
    }

    pub(super) fn doctor_panel(&self, c: &Context<Self>) -> Div {
        let d = &self.doctor;
        let loc = locale();
        let scope = d
            .report
            .as_ref()
            .and_then(|r| r.summary.as_ref().map(|s| s.scope))
            .unwrap_or_else(|| {
                if d.target.session.is_some() {
                    Scope::Session
                } else if d.target.source.is_some() {
                    Scope::Source
                } else {
                    Scope::Global
                }
            });
        let has_fix = d
            .report
            .as_ref()
            .is_some_and(|r| r.actions.contains(&Action::Fix));
        let expected_chrome = d.target.source.as_deref() == Some("Chrome")
            || self
                .data
                .sessions
                .iter()
                .any(|s| s.browser_site().is_some())
            || self.data.services.iter().any(|service| {
                matches!(
                    service.source_name().split(" · ").next(),
                    Some("Chrome" | "ChatGPT" | "Grok" | "Claude" | "Gemini")
                )
            });
        let optional_chrome = d
            .report
            .as_ref()
            .is_some_and(|r| optional_chrome_setup(&r.checks, expected_chrome));
        let optional_check = |check: &aitm::doctor::Check| {
            optional_chrome
                && matches!(check.component, "Chrome host" | "Chrome bridge")
                && matches!(check.finding, Finding::Missing | Finding::NoProfile)
        };
        let badge_color = match d.report.as_ref() {
            None => ACCENT,
            Some(r) if r.actions.contains(&Action::Fix) => ACCENT,
            Some(r)
                if r.summary.as_ref().is_some_and(|s| s.issue_sessions > 0)
                    || r.checks
                        .iter()
                        .any(|chk| !optional_check(chk) && check_tone(chk.finding) == RED) =>
            {
                AMBER
            }
            Some(_) => GREEN,
        };

        let mut panel = col()
            .debug_selector(|| "doctor-panel".into())
            .gap(px(8.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER_CARD))
            .rounded(px(density::CARD_RADIUS))
            .p(px(12.));

        let mut title_group = row()
            .flex_1()
            .min_w_0()
            .gap(px(7.))
            .flex_wrap()
            .child(icon_badge("shield-check", badge_color, 24., 13.))
            .child(txt(tr_for(loc, Msg::DoctorTitle), 14., TEXT).font_weight(FontWeight::SEMIBOLD));
        if let Some(session) = d
            .target
            .source
            .as_deref()
            .zip(d.target.session.as_deref())
            .and_then(|(s, id)| self.data.get_session(s, id))
        {
            title_group = title_group.child(
                tag(
                    format!(
                        "{} · {} · {}",
                        tr(Msg::CommonSession),
                        display_service_name(source_label(session)),
                        session.name()
                    ),
                    VIOLET,
                )
                .max_w_full()
                .truncate(),
            );
        } else if let Some(source) = &d.target.source {
            title_group = title_group.child(
                tag(
                    format!(
                        "{} · {}",
                        tr(Msg::CommonSource),
                        display_service_name_for(source, loc)
                    ),
                    BLUE,
                )
                .max_w_full()
                .truncate(),
            );
        } else {
            title_group = title_group.child(tag(tr_for(loc, Msg::DoctorScopeAllSources), SUB));
        }

        let generation = d.generation;
        let mut top_actions = row().flex_none().gap(px(6.)).flex_wrap();
        if !d.busy && !d.repairing && d.review.is_none() {
            if has_fix {
                top_actions = top_actions.child(primary_cta(
                    "doctor-fix",
                    Action::Fix.label_for_scope(scope, loc),
                    Some("check"),
                    c,
                    move |b, _, _| b.doctor.begin_review(generation, Action::Fix),
                ));
            }
            top_actions = top_actions.child(button(
                "doctor-check",
                tr_for(loc, Msg::DoctorActionRun),
                !has_fix,
                c,
                |b, _, c| b.run_doctor(None, c),
            ));
            if d.report.is_some() {
                top_actions = top_actions.child(button(
                    "doctor-copy",
                    tr_for(loc, Msg::DoctorActionCopyReport),
                    false,
                    c,
                    |b, _, c| {
                        if let Some(r) = &b.doctor.report
                            && let Ok(text) = serde_json::to_string_pretty(r)
                        {
                            c.write_to_clipboard(ClipboardItem::new_string(text));
                            b.notice = tr(Msg::DoctorNoticeCopied).into();
                        }
                    },
                ));
            }
        }
        panel = panel.child(
            row()
                .gap(px(8.))
                .flex_wrap()
                .child(title_group)
                .child(top_actions),
        );

        if let Some(action) = d.review
            && let Some(plan) = d
                .plans
                .iter()
                .find(|p| p.action == action && p.target == d.target)
        {
            let web = plan.web_count();
            let local = plan.sessions().count() - web;
            let impact = match action {
                Action::Restart => tr(Msg::DoctorRestartImpact).into(),
                Action::Resume => tr(Msg::DoctorResumeImpact).into(),
                Action::Rescan => tr(Msg::DoctorRescanImpact).into(),
                Action::RegisterHost => tr(Msg::DoctorHostImpact).into(),
                Action::Fix if web == 0 => {
                    fmt(Msg::DoctorLocalImpact, &[("count", &local.to_string())])
                }
                Action::Fix | Action::Resync if local == 0 => {
                    fmt(Msg::DoctorWebImpact, &[("count", &web.to_string())])
                }
                Action::Fix | Action::Resync => fmt(
                    Msg::DoctorSessionImpact,
                    &[("local", &local.to_string()), ("web", &web.to_string())],
                ),
            };
            let scope_label = match action {
                Action::Rescan | Action::Restart => tr(Msg::DoctorScopeAllSources).to_owned(),
                Action::RegisterHost => tr(Msg::DoctorComponentChromeHost).to_owned(),
                _ => match (&plan.target.source, &plan.target.session) {
                    (Some(source), Some(id)) => {
                        format!("{} · {source} · {id}", tr(Msg::CommonSession))
                    }
                    (Some(source), None) => format!("{} · {source}", tr(Msg::CommonSource)),
                    _ => tr(Msg::DoctorScopeAllSources).to_owned(),
                },
            };
            let mut review = col()
                .w_full()
                .gap(px(7.))
                .p(px(10.))
                .bg(tint(AMBER, 0.07))
                .rounded(px(7.))
                .child(
                    txt(
                        format!(
                            "{} · {}",
                            tr(Msg::DoctorReview),
                            action.label_for_scope(scope, loc)
                        ),
                        13.,
                        AMBER_SOFT,
                    )
                    .whitespace_normal(),
                )
                .child(txt(scope_label, 12., TEXT).w_full().whitespace_normal())
                .child(txt(impact, 12., SUB).w_full().whitespace_normal());
            for (source, id) in plan.sessions().filter(|_| plan.target.session.is_none()) {
                let name = self
                    .data
                    .get_session(source, id)
                    .map(session_label)
                    .unwrap_or_default();
                review = review.child(
                    txt(
                        if name.is_empty() || name == id {
                            format!("{source} · {id}")
                        } else {
                            format!("{source} · {name} · {id}")
                        },
                        11.5,
                        SUB,
                    )
                    .w_full()
                    .whitespace_normal(),
                );
            }
            return panel.child(
                review.child(
                    row()
                        .flex_wrap()
                        .child(button(
                            "doctor-cancel",
                            tr(Msg::CommonCancel),
                            false,
                            c,
                            move |b, w, c| {
                                if b.doctor.generation == generation {
                                    b.doctor.cancel_review();
                                    b.root.focus(w, c);
                                }
                            },
                        ))
                        .child(primary_cta(
                            "doctor-confirm",
                            tr(Msg::DoctorConfirm),
                            Some("check"),
                            c,
                            move |b, w, c| {
                                if let Some(plan) = b.doctor.take_review(generation) {
                                    b.root.focus(w, c);
                                    b.run_doctor(Some(plan), c);
                                }
                            },
                        )),
                ),
            );
        }
        if let Some(status) = d.status {
            panel = panel.child(row().gap(px(6.)).child(dot(ACCENT)).child(txt(
                tr_for(loc, status),
                12.,
                SUB,
            )));
        }

        if let Some(error) = &self.status {
            panel = panel.child(txt(error.clone(), 11.5, SUB).whitespace_normal());
        }
        if scope == Scope::Session {
            panel = self.connection_history(panel, c);
        }
        let Some(r) = &d.report else {
            return panel;
        };

        if let Some(f) = r.repair {
            let ok = f.is_verified_repair();
            let color = if ok && f != Finding::PartiallyRepaired {
                GREEN
            } else {
                AMBER
            };
            let mut banner = col()
                .gap(px(5.))
                .px(px(10.))
                .py(px(8.))
                .rounded(px(7.))
                .bg(tint(color, 0.10))
                .border_1()
                .border_color(tint(color, 0.32))
                .child(
                    row()
                        .gap(px(6.))
                        .child(glyph(
                            if ok { "circle-check" } else { "circle-alert" },
                            color,
                            14.,
                        ))
                        .child(
                            txt(f.label(loc), 12.5, if ok { TEXT } else { AMBER_SOFT })
                                .font_weight(FontWeight::SEMIBOLD)
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal(),
                        ),
                );
            if let Some(rs) = &r.repair_summary {
                let mut parts = Vec::new();
                let fixed_s = rs.fixed.to_string();
                let attempted_s = rs.attempted.to_string();
                parts.push(fmt_for(
                    loc,
                    if loc.is_singular(rs.fixed) {
                        Msg::DoctorRepairFixedOfOne
                    } else {
                        Msg::DoctorRepairFixedOfOther
                    },
                    &[("fixed", &fixed_s), ("attempted", &attempted_s)],
                ));
                if rs.unchanged > 0 {
                    parts.push(plural_for(
                        loc,
                        Msg::DoctorRepairUnchangedOne,
                        Msg::DoctorRepairUnchangedOther,
                        rs.unchanged,
                    ));
                }
                if rs.failed > 0 {
                    parts.push(plural_for(
                        loc,
                        Msg::DoctorRepairFailedOne,
                        Msg::DoctorRepairFailedOther,
                        rs.failed,
                    ));
                }
                parts.push(plural_for(
                    loc,
                    Msg::DoctorRepairRemainingOne,
                    Msg::DoctorRepairRemainingOther,
                    rs.remaining_issues,
                ));
                banner = banner.child(txt(parts.join(" · "), 11.5, SUB).whitespace_normal());
                for item in &rs.items {
                    let item_color = match item.status {
                        RepairStatus::Fixed => GREEN,
                        RepairStatus::Unchanged => AMBER,
                        RepairStatus::Failed => RED,
                    };
                    let count_s = item.count.to_string();
                    let detail = fmt_for(
                        loc,
                        Msg::DoctorRepairItemDetail,
                        &[
                            ("component", component_label(item.component, loc)),
                            ("status", item.status.label(loc)),
                            ("finding", item.finding.label(loc)),
                            ("count", &count_s),
                        ],
                    );
                    banner = banner.child(
                        row().gap(px(6.)).child(dot(item_color)).child(
                            txt(detail, 11.5, TEXT_SOFT)
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal(),
                        ),
                    );
                }
            }
            panel = panel.child(banner);
        }

        if let Some(summary) = &r.summary
            && summary.scope != Scope::Session
        {
            let mut pills = row().gap(px(6.)).flex_wrap();
            if summary.issue_sessions == 0
                && summary.fixable_total == 0
                && summary.paused_sessions == 0
            {
                pills = pills.child(status_pill(
                    tr_for(loc, Msg::DoctorSummaryNoIssues),
                    GREEN,
                    true,
                ));
            } else {
                if summary.issue_sessions > 0 {
                    let label = plural_for(
                        loc,
                        Msg::DoctorSummaryIssuesOne,
                        Msg::DoctorSummaryIssuesOther,
                        summary.issue_sessions,
                    );
                    pills = pills.child(status_pill(label, RED, true));
                }
                if summary.fixable_total > 0 {
                    let label = plural_for(
                        loc,
                        Msg::DoctorSummaryFixableOne,
                        Msg::DoctorSummaryFixableOther,
                        summary.fixable_total,
                    );
                    pills = pills.child(status_pill(label, ACCENT, true));
                }
                if summary.manual_sessions > 0 {
                    let label = plural_for(
                        loc,
                        Msg::DoctorSummaryManualOne,
                        Msg::DoctorSummaryManualOther,
                        summary.manual_sessions,
                    );
                    pills = pills.child(status_pill(label, AMBER, false));
                }
                if summary.paused_sessions > 0 {
                    let count_s = summary.paused_sessions.to_string();
                    let label = fmt_for(loc, Msg::DoctorSummaryPaused, &[("count", &count_s)]);
                    pills = pills.child(status_pill(label, SUB, false));
                }
                if summary.failed_sessions > 0 {
                    let label = plural_for(
                        loc,
                        Msg::DoctorSummaryFailedOne,
                        Msg::DoctorSummaryFailedOther,
                        summary.failed_sessions,
                    );
                    pills = pills.child(status_pill(label, RED, false));
                }
            }
            panel = panel.child(pills);

            if !summary.items.is_empty() {
                let mut breakdown = col()
                    .gap(px(4.))
                    .bg(rgb(BG))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded(px(6.))
                    .px(px(9.))
                    .py(px(7.));
                for item in &summary.items {
                    let name = display_service_name_for(
                        item.display_source
                            .as_deref()
                            .unwrap_or_else(|| component_label(item.component, loc)),
                        loc,
                    );
                    let count_s = item.count.to_string();
                    let mut line_row = row()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(dot(check_tone(item.finding)))
                        .child(
                            txt(
                                fmt_for(
                                    loc,
                                    Msg::DoctorBreakdownItem,
                                    &[
                                        ("component", name.as_ref()),
                                        ("finding", item.finding.label(loc)),
                                        ("count", &count_s),
                                    ],
                                ),
                                12.,
                                TEXT_SOFT,
                            )
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                        );
                    if item.fixable > 0 {
                        line_row = line_row.child(tag(tr_for(loc, Msg::DoctorTagFixable), ACCENT));
                    } else {
                        line_row = line_row.child(tag(
                            if item.finding == Finding::Paused {
                                tr_for(loc, Msg::DoctorTagPaused)
                            } else if item.finding == Finding::Failed {
                                tr_for(loc, Msg::DoctorTagFailed)
                            } else {
                                tr_for(loc, Msg::DoctorTagManual)
                            },
                            MUTED,
                        ));
                    }
                    breakdown = breakdown.child(line_row);
                }
                panel = panel.child(breakdown);
            }

            let scoped_issues: Vec<&Session> = self
                .data
                .sessions
                .iter()
                .map(Rc::as_ref)
                .filter(|s| {
                    s.has_unacknowledged_issue()
                        && !(self.data.is_paused(&s.source) && aitm::doctor::pause_only(s))
                        && match d.target.source.as_deref() {
                            None => true,
                            Some("Chrome") => s.browser_site().is_some(),
                            Some(src) => s.source == src,
                        }
                })
                .collect();
            if !scoped_issues.is_empty() {
                let mut sessions_box = col()
                    .gap(px(4.))
                    .bg(rgb(BG))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded(px(6.))
                    .px(px(9.))
                    .py(px(7.))
                    .child(
                        txt(tr_for(loc, Msg::DoctorSessionsHeading), 11.5, SUB)
                            .font_weight(FontWeight::SEMIBOLD),
                    );
                for s in scoped_issues.iter().take(6) {
                    let paused = self.data.is_paused(&s.source);
                    let (state_label, state_color) = if s.phase() == Phase::Failed {
                        (tr_for(loc, Msg::DoctorTagFailed), RED)
                    } else if paused {
                        (tr_for(loc, Msg::DoctorTagPaused), SUB)
                    } else {
                        (tr_for(loc, Msg::DoctorSessionsDisconnected), RED_SOFT)
                    };
                    let src = s.source.clone();
                    let sid = s.id.clone();
                    sessions_box = sessions_box.child(
                        row()
                            .gap(px(6.))
                            .child(dot(state_color))
                            .child(
                                txt(session_label(s), 12., TEXT)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                            .when(scope == Scope::Global, |row| {
                                let source = s.source.clone();
                                row.child(
                                    button(
                                        format!("doctor-source-{}-{}", s.source, s.id),
                                        format!(
                                            "{} · {}",
                                            display_service_name_for(&s.source, loc),
                                            tr(Msg::ConnectionsInspectSource)
                                        ),
                                        false,
                                        c,
                                        move |b, _, c| b.open_doctor(source.clone(), None, c),
                                    )
                                    .h(px(22.))
                                    .px(px(7.))
                                    .text_size(px(11.))
                                    .max_w(px(205.))
                                    .truncate(),
                                )
                            })
                            .when(paused && s.phase() == Phase::Failed, |r| {
                                r.child(tag(tr(Msg::DoctorTagPaused), SUB))
                            })
                            .child(tag(state_label, state_color))
                            .child(
                                button(
                                    format!("doctor-inspect-{}-{}", s.source, s.id),
                                    tr_for(loc, Msg::DoctorSessionsInspect),
                                    false,
                                    c,
                                    move |b, _, c| b.open_doctor(src.clone(), Some(sid.clone()), c),
                                )
                                .h(px(22.))
                                .px(px(7.))
                                .text_size(px(11.)),
                            ),
                    );
                }
                if scoped_issues.len() > 6 {
                    let extra = scoped_issues.len() - 6;
                    sessions_box = sessions_box.child(txt(
                        plural_for(
                            loc,
                            Msg::DoctorSessionsMoreOne,
                            Msg::DoctorSessionsMoreOther,
                            extra,
                        ),
                        11.,
                        MUTED,
                    ));
                }
                panel = panel.child(sessions_box);
            }
        }

        let fmt = |at| {
            chrono::DateTime::from_timestamp_millis(at)
                .map(|d| {
                    d.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S")
                        .to_string()
                })
                .unwrap_or_default()
        };
        let meta = format!(
            "{} · AITM {} / {} · {} {} / {}",
            fmt(r.checked_at),
            r.app_version,
            &r.app_build[..8],
            tr_for(loc, Msg::DoctorMetaCollector),
            r.collector_version.as_deref().unwrap_or("—"),
            r.collector_build.as_deref().map_or("—", |v| &v[..8])
        );
        if optional_chrome {
            panel = panel.child(txt(tr(Msg::DoctorOptionalChrome), 12., SUB));
        }
        if r.guidance.contains(&Finding::SetupChrome) {
            panel = panel.child(row().child(button(
                "doctor-chrome-settings",
                tr(Msg::SettingsViewConnGuide),
                false,
                c,
                |b, _, _| {
                    b.open_settings(SettingsSection::Connections);
                    b.expanded.insert("chrome".into());
                },
            )));
        }

        let mut checks_col = col().gap(px(3.));
        let no_sources = scope == Scope::Global
            && self.data.sessions.is_empty()
            && self.data.services.is_empty()
            && self.data.paused.is_empty();
        let mut hidden_missing = false;
        for check in &r.checks {
            if scope == Scope::Session
                && check.component == "History"
                && matches!(check.finding, Finding::GapUnknown | Finding::Paused)
            {
                // The interval and its uncertainty are already in the history block.
                continue;
            }
            let selected = (check.component == "Session")
                .then(|| d.target.source.as_ref().zip(d.target.session.as_ref()))
                .flatten()
                .and_then(|(source, id)| self.data.get_session(source, id));
            let current = selected.map(|s| {
                aitm::doctor::session_check(
                    s,
                    self.status.is_none(),
                    self.data.is_paused(&s.source),
                    now(),
                )
            });
            let check = current.as_ref().unwrap_or(check);

            if !d.details
                && no_sources
                && check.finding == Finding::Missing
                && !matches!(check.component, "History" | "Chrome host")
            {
                hidden_missing = true;
                continue;
            }
            if optional_check(check)
                || (!d.details
                    && matches!(check.component, "Build" | "IPC")
                    && check_tone(check.finding) == GREEN)
            {
                continue;
            }
            let label = if check.component == "Source" {
                check
                    .display_source
                    .as_deref()
                    .or(d.target.source.as_deref())
                    .unwrap_or_else(|| component_label(check.component, loc))
            } else {
                component_label(check.component, loc)
            };
            let value = format!(
                "{} · {}{}",
                display_service_name_for(label, loc),
                selected
                    .filter(|s| check.finding == Finding::Observing
                        && !matches!(s.phase(), Phase::Gap | Phase::Discovered))
                    .map_or_else(
                        || check.label(loc),
                        |s| monitor::phase_label(s.phase(), loc)
                    ),
                check
                    .at
                    .map(|at| format!(" · {}", fmt(at)))
                    .unwrap_or_default()
            );
            checks_col = checks_col.child(
                row()
                    .gap(px(6.))
                    .child(dot(check_tone(check.finding)))
                    .child(txt(value, 12., TEXT).flex_1().min_w_0().whitespace_normal()),
            );
        }
        panel = panel
            .child(checks_col)
            .child(
                row().child(
                    button(
                        "doctor-details",
                        tr(Msg::CommonDetails),
                        d.details,
                        c,
                        |b, _, _| b.doctor.details = !b.doctor.details,
                    )
                    .aria_expanded(d.details),
                ),
            )
            .when(d.details, |panel| {
                panel.child(txt(meta, 11., MUTED).whitespace_normal())
            });

        for hint in &r.guidance {
            if *hint != Finding::SetupChrome
                && !(*hint == Finding::CheckAccess
                    && hidden_missing
                    && !r
                        .checks
                        .iter()
                        .any(|c| check_tone(c.finding) == RED && !optional_check(c)))
            {
                panel = panel.child(txt(hint.label(loc), 12., SUB).whitespace_normal());
            }
        }

        if !d.busy && !d.repairing && d.review.is_none() {
            let secondary: Vec<Action> = r
                .actions
                .iter()
                .copied()
                .filter(|a| *a != Action::Fix)
                .collect();
            if !secondary.is_empty() {
                // Accessibility may request a repair control while its row is
                // clipped. Reveal only the requested button, without pressing it.
                let bounds = Rc::new(std::cell::RefCell::new(Vec::new()));
                let measured = bounds.clone();
                let mut actions =
                    row()
                        .gap(px(6.))
                        .flex_wrap()
                        .on_children_prepainted(move |children, _, _| {
                            *measured.borrow_mut() = children;
                        });
                for (index, a) in secondary.into_iter().enumerate() {
                    let scroll = d.scroll.clone();
                    let bounds = bounds.clone();
                    actions = actions.child(
                        button(
                            format!("doctor-{}", a.flag()),
                            a.label_for_scope(scope, loc),
                            false,
                            c,
                            move |b, _, _| b.doctor.begin_review(generation, a),
                        )
                        .on_a11y_action(
                            AccessibleAction::ScrollIntoView,
                            move |_, w, _| {
                                if let Some(item) = bounds.borrow().get(index) {
                                    let viewport = scroll.bounds();
                                    let mut offset = scroll.offset();
                                    let margin = px(8.);
                                    offset.y += (viewport.top() + margin - item.top()).max(px(0.))
                                        + (viewport.bottom() - margin - item.bottom()).min(px(0.));
                                    scroll.set_offset(offset);
                                    w.refresh();
                                }
                            },
                        ),
                    );
                }
                panel = panel.child(actions);
            }
        }
        if scope != Scope::Session {
            panel = self.connection_history(panel, c);
        }
        panel
    }

    fn connection_history(&self, mut panel: Div, c: &Context<Self>) -> Div {
        let target = &self.doctor.target;
        let mut gaps = Vec::new();
        for s in self.data.sessions.iter().filter(|s| in_scope(s, target)) {
            if target.session.is_some()
                && s.browser_site().is_some()
                && s.observation_lost()
                && self.status.is_none()
                && !self.data.is_paused(&s.source)
            {
                let key = (s.source.clone(), s.id.clone());
                let sync_key = key.clone();
                panel = panel.child(
                    row()
                        .flex_wrap()
                        .gap(px(5.))
                        .child(button(
                            "doctor-resync-browser",
                            if self.browser_syncing.as_ref() == Some(&key) {
                                tr(Msg::DetailRequestingSnapshot)
                            } else {
                                tr(Msg::DetailResyncSnapshot)
                            },
                            false,
                            c,
                            move |b, _, c| b.resync_browser(sync_key.clone(), c),
                        ))
                        .when(Self::original(s).is_some(), |r| {
                            r.child(button(
                                "doctor-reopen-browser",
                                tr(Msg::DetailReopenChat),
                                false,
                                c,
                                move |b, _, c| b.reopen_browser(key.clone(), c),
                            ))
                        }),
                );
            }
            for (index, gap) in s
                .marks
                .iter()
                .enumerate()
                .filter(|(_, m)| m.phase == Phase::Gap)
            {
                gaps.push((s.as_ref(), index, gap));
            }
        }
        if gaps.is_empty() {
            return panel;
        }
        gaps.sort_by_key(|(_, _, gap)| std::cmp::Reverse(gap.at));
        let limit = 4 + self.doctor.older_gaps;
        let more = gaps.len() > limit;
        let mut history = col().gap(px(5.)).child(section(tr(Msg::DoctorGaps)));
        for (s, index, gap) in gaps.into_iter().take(limit) {
            let label = format!(
                "{} · {} · {}",
                display_service_name(&s.source),
                session_label(s),
                gap_stamp(gap.at)
            );
            let paused = self.data.is_paused(&s.source) && index + 1 == s.marks.len();
            let cause = display_evidence(&gap.evidence);
            let description = if paused && gap.evidence == "사용자 관측 중지" {
                cause.into_owned()
            } else {
                let recovery = if paused {
                    tr(Msg::CommonPaused).to_owned()
                } else {
                    gap_recovery(s, index, locale())
                };
                format!("{cause} · {recovery}")
            };
            let mut entry = col()
                .gap(px(2.))
                .child(txt(label, 12., TEXT).whitespace_normal())
                .child(txt(description, 11.5, SUB).whitespace_normal());
            if target.session.is_some() && gap.evidence != "사용자 관측 중지" {
                entry = entry.child(txt(tr(Msg::DoctorGapUnknown), 11.5, SUB).whitespace_normal());
            }
            if target.session.is_some()
                && index + 1 == s.marks.len()
                && s.observation_lost()
                && !self.data.is_paused(&s.source)
            {
                entry = entry.child(txt(tr(Msg::DoctorGapHint), 11.5, SUB).whitespace_normal());
            }
            history = history.child(entry);
        }
        if more {
            history = history.child(row().child(button(
                "doctor-older-gaps",
                tr(Msg::DetailStepsLoadOlder),
                false,
                c,
                |b, _, _| b.doctor.older_gaps += 20,
            )));
        }
        panel.child(history)
    }
}

fn in_scope(s: &Session, target: &Target) -> bool {
    target.session.as_ref().is_none_or(|id| id == &s.id)
        && match target.source.as_deref() {
            None => true,
            Some("Chrome") => s.browser_site().is_some(),
            Some(source) => source == s.source,
        }
}

fn gap_stamp(stamp: i64) -> String {
    chrono::DateTime::from_timestamp_millis(stamp)
        .filter(|_| stamp > 0)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "—".to_owned())
}

fn gap_recovery(s: &Session, index: usize, loc: Locale) -> String {
    let gap = &s.marks[index];
    if let Some(next) = s
        .marks
        .get(index + 1..)
        .unwrap_or_default()
        .iter()
        .take_while(|m| m.phase != Phase::Gap)
        .find(|m| m.phase != Phase::Discovered && m.at > 0 && m.at > gap.at && m.at <= now())
    {
        fmt_for(
            loc,
            Msg::DoctorRecovered,
            &[
                ("time", &gap_stamp(next.at)),
                ("state", monitor::phase_label(next.phase, loc)),
            ],
        )
    } else {
        tr_for(loc, Msg::DoctorNoRecovery).to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::{Doctor, component_label};
    use crate::i18n::{Locale, Msg, tr_for};

    #[test]
    fn scoped_gap_history_keeps_the_cause_and_requires_a_later_confirmed_mark() {
        use aitm::{Mark, Phase, Session, doctor::Target};
        let mark = |at, phase| Mark {
            at,
            phase,
            run: "run".into(),
            call: String::new(),
            evidence: "fixture".into(),
        };
        let mut s = Session {
            source: "Codex".into(),
            id: "same".into(),
            marks: vec![mark(100, Phase::Gap), mark(200, Phase::Discovered)],
            ..Default::default()
        };
        assert!(!super::in_scope(
            &s,
            &Target {
                source: Some("Other".into()),
                session: Some("same".into())
            }
        ));
        assert!(super::in_scope(
            &s,
            &Target {
                source: Some("Codex".into()),
                session: Some("same".into())
            }
        ));
        assert_eq!(
            super::gap_recovery(&s, 0, Locale::En),
            "No later confirmation"
        );
        s.marks.push(mark(100, Phase::Active));
        s.marks.push(mark(i64::MAX, Phase::Active));
        assert_eq!(
            super::gap_recovery(&s, 0, Locale::En),
            "No later confirmation"
        );
        s.marks.truncate(2);
        s.marks.push(mark(300, Phase::Completed));
        for loc in Locale::ALL {
            let line = super::gap_recovery(&s, 0, loc);
            assert!(line.contains(Phase::Completed.label_for(loc)));
            assert!(line.contains(&super::gap_stamp(300)));
        }
        s.marks.insert(2, mark(250, Phase::Gap));
        assert_eq!(
            super::gap_recovery(&s, 0, Locale::En),
            "No later confirmation"
        );
        assert_eq!(s.marks[0].evidence, "fixture");
    }

    #[test]
    fn doctor_components_and_status_localize_live_across_all_eight_locales() {
        let has_hangul = |s: &str| s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c));
        let components = [
            "Build",
            "History",
            "Run",
            "Session",
            "Sessions",
            "Chrome host",
            "Chrome bridge",
            "Provider record",
            "Chrome tab",
            "Source",
        ];
        for loc in Locale::ALL {
            for comp in components {
                let label = component_label(comp, loc);
                assert!(!label.trim().is_empty(), "empty {comp} in {loc:?}");
                if loc != Locale::Ko {
                    assert!(
                        !has_hangul(label),
                        "Hangul leaked in {comp} for {loc:?}: {label:?}"
                    );
                }
            }
        }

        // Doctor.status stores a Msg key so switching locale refreshes rendered text immediately.
        let doctor = Doctor {
            status: Some(Msg::DoctorStatusChecking),
            ..Default::default()
        };
        let key = doctor.status.unwrap();
        let ko = aitm::locale::with_thread_locale(Locale::Ko, || tr_for(Locale::Ko, key));
        let de = aitm::locale::with_thread_locale(Locale::De, || tr_for(Locale::De, key));
        let ja = aitm::locale::with_thread_locale(Locale::Ja, || tr_for(Locale::Ja, key));
        let fr = aitm::locale::with_thread_locale(Locale::Fr, || tr_for(Locale::Fr, key));
        assert_ne!(ko, de);
        assert_ne!(de, ja);
        assert_ne!(ja, fr);
        assert!(!has_hangul(de) && !has_hangul(ja) && !has_hangul(fr));
    }

    #[test]
    fn only_unused_chrome_with_no_listener_is_optional() {
        use super::optional_chrome_setup;
        use aitm::doctor::{Check, Finding};
        let checks = |host, bridge| {
            [
                Check::new("Chrome host", host, None),
                Check::new("Chrome bridge", bridge, None),
            ]
        };
        let unconfigured = checks(Finding::Missing, Finding::NoProfile);
        assert!(optional_chrome_setup(&unconfigured, false));
        assert!(!optional_chrome_setup(&unconfigured, true));
        for (host, bridge) in [
            (Finding::Missing, Finding::NoBridge),
            (Finding::Registered, Finding::NoProfile),
            (Finding::Missing, Finding::Bridge),
        ] {
            assert!(!optional_chrome_setup(&checks(host, bridge), false));
        }
    }

    #[test]
    fn preflight_cancel_escape_stale_target_and_single_dispatch() {
        use aitm::doctor::{Action, Target};
        // Run the read-only offline probe in a child with an empty home and
        // an isolated IPC namespace. Never submit the resulting restart plan.
        const CHILD: &str = "AITM_TEST_OFFLINE_REVIEW";
        if std::env::var_os(CHILD).is_none() {
            let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
            std::fs::create_dir(&dir).unwrap();
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg("doctor::tests::preflight_cancel_escape_stale_target_and_single_dispatch")
                .env(CHILD, "1")
                .env("HOME", &dir)
                .env("USERPROFILE", &dir)
                .env("AITM_HOME", &dir)
                .env("AITM_AUTO_DISCOVERY", "0")
                .env("AITM_DISABLE_UPDATE_CHECK", "1")
                .env("GEMINI_CLI_HOME", &dir)
                .env("CODEX_HOME", &dir)
                .env("ORCA_DATA_DIR", &dir)
                .status()
                .unwrap();
            std::fs::remove_dir_all(dir).unwrap();
            assert!(status.success());
            return;
        }
        let (report, plans) = aitm::doctor::desktop_diagnose(Target::default()).unwrap();
        let mut doctor = Doctor {
            report: Some(report),
            plans,
            ..Default::default()
        };
        doctor.begin_review(0, Action::Restart);
        assert!(doctor.cancel_review());
        assert!(doctor.take_review(1).is_none());
        doctor.begin_review(2, Action::Restart);
        doctor.target.source = Some("changed".into());
        assert!(doctor.take_review(3).is_none());
        doctor.target = Target::default();
        doctor.begin_review(3, Action::Restart);
        assert!(doctor.take_review(1).is_none());
        assert!(doctor.take_review(4).is_some());
        assert!(doctor.take_review(4).is_none());
        doctor.repairing = false;
        doctor.begin_review(4, Action::Restart);
        use crate::{Board, feed::Feed, settings::SettingsSection, update};
        use gpui::{AppContext as _, TestAppContext, VisualTestContext, px, size};
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(820.), px(540.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut board = Board::new(w, c, &feed, &updater);
            board.open_settings(SettingsSection::Observation);
            board.doctor = doctor;
            board.root.focus(w, c);
            board
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        cx.update(|w, c| w.draw(c).clear(c));
        cx.simulate_keystrokes("escape");
        app.read(|c| {
            let d = &board.read(c).doctor;
            assert!(d.review.is_none() && !d.busy && !d.repairing);
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn observation_doctor_panel_fits_without_overflow_across_all_eight_locales() {
        use crate::{Board, feed::Feed, settings::SettingsSection, update};
        use aitm::doctor::{
            Action, Check, Finding, IssueGroup, RepairItem, RepairStatus, RepairSummary, Report,
            Scope, Summary,
        };
        use gpui::{AppContext as _, TestAppContext, VisualTestContext, px, size};

        let sample_report = Report {
            checked_at: 1_700_000_000_000,
            app_version: env!("CARGO_PKG_VERSION"),
            app_build: aitm::COLLECTOR_BUILD_ID,
            collector_version: Some(env!("CARGO_PKG_VERSION").into()),
            collector_build: Some(aitm::COLLECTOR_BUILD_ID.into()),
            checks: vec![
                Check::new("IPC", Finding::Responsive, Some(1_700_000_000_000)),
                Check::new("Sessions", Finding::IssuesDetected, None),
            ],
            actions: vec![Action::Fix, Action::Rescan],
            guidance: vec![Finding::CheckAccess],
            repair: Some(Finding::PartiallyRepaired),
            summary: Some(Summary {
                scope: Scope::Global,
                issue_sessions: 3,
                fixable_sessions: 2,
                fixable_system: 0,
                fixable_total: 2,
                paused_sessions: 0,
                failed_sessions: 0,
                manual_sessions: 1,
                items: vec![
                    IssueGroup {
                        display_source: None,
                        component: "Codex",
                        finding: Finding::Completed,
                        count: 1,
                        fixable: 1,
                    },
                    IssueGroup {
                        display_source: None,
                        component: "Antigravity",
                        finding: Finding::SessionIdle,
                        count: 1,
                        fixable: 1,
                    },
                    IssueGroup {
                        display_source: None,
                        component: "Codex",
                        finding: Finding::Disconnected,
                        count: 1,
                        fixable: 0,
                    },
                ],
            }),
            repair_summary: Some(RepairSummary {
                attempted: 2,
                fixed: 2,
                unchanged: 0,
                failed: 0,
                remaining_issues: 1,
                items: vec![RepairItem {
                    component: "Codex",
                    status: RepairStatus::Fixed,
                    finding: Finding::ConfirmedEnd,
                    count: 1,
                }],
            }),
        };

        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                for (vw, vh) in [(1440., 900.), (820., 540.)] {
                    let mut app = TestAppContext::single();
                    app.update(gpui::init);
                    let report = sample_report.clone();
                    let window = app.open_window(size(px(vw), px(vh)), |w, c| {
                        let feed = c.new(|_| Feed::new());
                        let updater = c.new(|_| update::Updater::new());
                        let mut board = Board::new(w, c, &feed, &updater);
                        board.open_settings(SettingsSection::Observation);
                        board.doctor.report = Some(report);
                        board.doctor.status = Some(Msg::DoctorStatusChecking);
                        board
                    });
                    let mut cx = VisualTestContext::from_window(window.into(), &app);
                    cx.update(|w, c| w.draw(c).clear(c));

                    let bounds = cx
                        .debug_bounds("doctor-panel")
                        .unwrap_or_else(|| panic!("missing doctor-panel for {loc:?} at {vw}x{vh}"));
                    assert!(
                        bounds.size.width > px(0.) && bounds.size.height > px(0.),
                        "collapsed doctor-panel for {loc:?} at {vw}x{vh}: {bounds:?}"
                    );
                    assert!(
                        bounds.left() >= px(0.) && bounds.right() <= px(vw + 0.5),
                        "doctor-panel overflowed {vw}px for {loc:?}: {bounds:?}"
                    );
                }
            });
        }
    }
}
