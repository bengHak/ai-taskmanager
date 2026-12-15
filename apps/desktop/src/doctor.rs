use super::*;
use aitm::doctor::{Action, Finding, RepairStatus, Report, Scope, Target};

#[derive(Default)]
pub(super) struct Doctor {
    pub(super) target: Target,
    pub(super) scroll: ScrollHandle,
    generation: u64,
    busy: bool,
    report: Option<Report>,
    status: Option<Msg>,
}

fn check_tone(finding: Finding) -> u32 {
    match finding {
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

    pub(super) fn back_from_doctor(&mut self) {
        let session = self
            .doctor
            .target
            .source
            .clone()
            .zip(self.doctor.target.session.clone());
        self.go(Page::Monitor);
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
        self.doctor.target = Target {
            source: Some(source),
            session,
        };
        self.run_doctor(None, c);
    }

    pub(super) fn doctor_status_button(&self, compact: bool, c: &Context<Self>) -> Control {
        let loc = locale();
        let compact_latin_euro = compact && matches!(loc, Locale::Es | Locale::De | Locale::Fr);
        let status_label = if self.status.is_none() {
            if compact {
                tr_for(loc, Msg::NavStatusConnectedCompact)
            } else {
                tr_for(loc, Msg::NavStatusConnected)
            }
        } else if compact {
            tr_for(loc, Msg::NavStatusWaitingCompact)
        } else {
            tr_for(loc, Msg::NavStatusWaiting)
        };
        let tooltip_text = if compact_latin_euro {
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
        .px(px(if compact_latin_euro { 6. } else { 7. }))
        .gap(px(if compact_latin_euro { 5. } else { 6. }))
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
        if !compact_latin_euro {
            ctrl = ctrl.child(
                txt(status_label, if compact { 11. } else { 12. }, SUB)
                    .font_weight(FontWeight::MEDIUM),
            );
        }
        ctrl.child(txt("Doctor", if compact { 11. } else { 12. }, ACCENT))
    }

    pub(super) fn issue_doctor_button(&self, id: &'static str, c: &Context<Self>) -> Control {
        let source = self.source.clone();
        button(id, tr(Msg::DoctorIssueCta), true, c, move |b, _, c| {
            if let Some(source) = &source {
                b.open_doctor(source.clone(), None, c);
            } else {
                b.open_global_doctor(c);
            }
        })
        .h(px(22.))
        .px(px(7.))
        .text_size(px(11.))
        .tooltip(tip(tr(Msg::DoctorIssueCtaTooltip)))
    }

    pub(super) fn run_doctor(&mut self, action: Option<Action>, c: &mut Context<Self>) {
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
                    if let Some(a) = action {
                        aitm::doctor::repair(target, a)
                    } else {
                        aitm::doctor::diagnose(target)
                    }
                })
                .await;
            let _ = this.update(c, |b, c| {
                if action.is_some() {
                    b.poll_collector(c);
                    b.refresh_chrome_host();
                }
                if generation != b.doctor.generation {
                    return;
                }
                b.doctor.busy = false;
                b.doctor.status = None;
                match result {
                    Ok(r) => b.doctor.report = Some(r),
                    Err(_) => {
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
        let badge_color = match d.report.as_ref() {
            None => ACCENT,
            Some(r) if r.actions.contains(&Action::Fix) => ACCENT,
            Some(r)
                if r.summary.as_ref().is_some_and(|s| s.issue_sessions > 0)
                    || r.checks.iter().any(|chk| check_tone(chk.finding) == RED) =>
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
                tag(session.name().to_owned(), VIOLET)
                    .max_w_full()
                    .truncate(),
            );
        } else if let Some(source) = &d.target.source {
            title_group = title_group.child(
                tag(display_service_name_for(source, loc).into_owned(), BLUE)
                    .max_w_full()
                    .truncate(),
            );
        } else {
            title_group = title_group.child(tag(tr_for(loc, Msg::DoctorScopeAllSources), SUB));
        }

        let mut top_actions = row().flex_none().gap(px(6.)).flex_wrap();
        if !d.busy {
            if has_fix {
                top_actions = top_actions.child(primary_cta(
                    "doctor-fix",
                    Action::Fix.label_for_scope(scope, loc),
                    Some("check"),
                    c,
                    |b, _, c| b.run_doctor(Some(Action::Fix), c),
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

        if let Some(status) = d.status {
            panel = panel.child(row().gap(px(6.)).child(dot(ACCENT)).child(txt(
                tr_for(loc, status),
                12.,
                SUB,
            )));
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
            if summary.issue_sessions == 0 && summary.fixable_total == 0 {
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
                                        ("component", component_label(item.component, loc)),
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
                    let (state_label, state_color) = if paused {
                        (tr_for(loc, Msg::DoctorTagPaused), AMBER)
                    } else if s.phase() == Phase::Failed {
                        (tr_for(loc, Msg::DoctorTagFailed), RED)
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
                                            "{} · Doctor",
                                            display_service_name_for(&s.source, loc)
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
        panel = panel.child(txt(meta, 11., MUTED).whitespace_normal());

        let mut checks_col = col().gap(px(3.));
        for check in &r.checks {
            let label = component_label(check.component, loc);
            let value = format!(
                "{label} · {}{}",
                check.label(loc),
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
        panel = panel.child(checks_col);

        for hint in &r.guidance {
            panel = panel.child(txt(hint.label(loc), 12., SUB).whitespace_normal());
        }

        if !d.busy {
            let secondary: Vec<Action> = r
                .actions
                .iter()
                .copied()
                .filter(|a| *a != Action::Fix)
                .collect();
            if !secondary.is_empty() {
                let mut actions = row().gap(px(6.)).flex_wrap();
                for a in secondary {
                    actions = actions.child(button(
                        format!("doctor-{}", a.flag()),
                        a.label_for_scope(scope, loc),
                        false,
                        c,
                        move |b, _, c| b.run_doctor(Some(a), c),
                    ));
                }
                panel = panel.child(actions);
            }
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::{Doctor, component_label};
    use crate::i18n::{Locale, Msg, tr_for};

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
                        component: "Codex",
                        finding: Finding::Completed,
                        count: 1,
                        fixable: 1,
                    },
                    IssueGroup {
                        component: "Antigravity",
                        finding: Finding::SessionIdle,
                        count: 1,
                        fixable: 1,
                    },
                    IssueGroup {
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
