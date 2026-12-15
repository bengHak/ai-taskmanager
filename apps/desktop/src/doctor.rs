use super::*;
use aitm::doctor::{Action, Finding, RepairStatus, Report, Scope, Target};

#[derive(Default)]
pub(super) struct Doctor {
    pub(super) target: Target,
    pub(super) scroll: ScrollHandle,
    generation: u64,
    busy: bool,
    report: Option<Report>,
    status: Option<&'static str>,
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

fn component_label(component: &'static str) -> &'static str {
    match component {
        "Build" => t("빌드", "Build"),
        "History" => t("기록", "History"),
        "Run" => t("실행", "Run"),
        "Session" => t("세션", "Session"),
        "Sessions" => t("세션 상태", "Sessions"),
        "Chrome host" => t("Chrome 호스트", "Chrome host"),
        "Chrome bridge" => t("Chrome 브리지", "Chrome bridge"),
        "Provider record" => t("원본 기록", "Provider record"),
        "Chrome tab" => t("Chrome 탭", "Chrome tab"),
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
        let status_label = if self.status.is_none() {
            if compact {
                t("로컬 연결 정상", "Connected")
            } else {
                t("로컬 연결 정상", "Local connected")
            }
        } else if compact {
            t("수집기 연결 대기", "Connecting")
        } else {
            t("수집기 연결 대기", "Waiting for collector")
        };
        raw_control(
            "top-open-doctor",
            format!("{status_label} · Doctor"),
            false,
            c,
            |b, _, c| b.open_global_doctor(c),
        )
        .mr(px(if compact { 4. } else { 6. }))
        .h(px(26.))
        .px(px(7.))
        .gap(px(6.))
        .bg(gpui::transparent_black())
        .border_color(gpui::transparent_black())
        .hover(|s| s.bg(rgb(RAISED)).border_color(rgb(LINE)))
        .tooltip(tip(t("관측 진단 · Doctor 열기", "Open Observation Doctor")))
        .child(
            div()
                .flex_none()
                .size(px(7.))
                .rounded_full()
                .bg(rgb(if self.status.is_none() { GREEN } else { AMBER })),
        )
        .child(
            txt(status_label, if compact { 11. } else { 12. }, SUB).font_weight(FontWeight::MEDIUM),
        )
        .child(txt("Doctor", if compact { 11. } else { 12. }, ACCENT))
    }

    pub(super) fn issue_doctor_button(&self, id: &'static str, c: &Context<Self>) -> Control {
        let source = self.source.clone();
        button(
            id,
            t("진단 실행 · Doctor", "Run Doctor"),
            true,
            c,
            move |b, _, c| {
                if let Some(source) = &source {
                    b.open_doctor(source.clone(), None, c);
                } else {
                    b.open_global_doctor(c);
                }
            },
        )
        .h(px(22.))
        .px(px(7.))
        .text_size(px(11.))
        .tooltip(tip(t(
            "관측 문제를 진단하고 자동 복구 가능한 항목을 확인합니다.",
            "Check observation issues and see what Doctor Fix can repair.",
        )))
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
            Some(Action::Fix) => t("자동 복구(Doctor Fix) 실행 중…", "Running Doctor Fix…"),
            Some(_) => t("복구 요청 중…", "Running selected repair…"),
            None => t("관측 근거 확인 중…", "Checking observation evidence…"),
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
                        b.doctor.status = Some(t(
                            "진단 근거를 읽을 수 없습니다.",
                            "Diagnostic evidence unavailable.",
                        ));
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
            .child(
                txt(t("관측 진단 · Doctor", "Observation Doctor"), 14., TEXT)
                    .font_weight(FontWeight::SEMIBOLD),
            );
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
            title_group = title_group.child(tag(source.clone(), BLUE).max_w_full().truncate());
        } else {
            title_group = title_group.child(tag(t("전체 소스", "All sources"), SUB));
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
                t("진단 실행", "Run Doctor"),
                !has_fix,
                c,
                |b, _, c| b.run_doctor(None, c),
            ));
            if d.report.is_some() {
                top_actions = top_actions.child(button(
                    "doctor-copy",
                    t("진단 복사", "Copy report"),
                    false,
                    c,
                    |b, _, c| {
                        if let Some(r) = &b.doctor.report
                            && let Ok(text) = serde_json::to_string_pretty(r)
                        {
                            c.write_to_clipboard(ClipboardItem::new_string(text));
                            b.notice = t(
                                "진단 리포트를 클립보드에 복사했습니다.",
                                "Copied Doctor report to clipboard.",
                            )
                            .into();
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
            panel = panel.child(
                row()
                    .gap(px(6.))
                    .child(dot(ACCENT))
                    .child(txt(status, 12., SUB)),
            );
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
                if loc.is_en() {
                    parts.push(format!("Fixed {} of {}", rs.fixed, rs.attempted));
                    if rs.unchanged > 0 {
                        parts.push(format!("{} unchanged", rs.unchanged));
                    }
                    if rs.failed > 0 {
                        parts.push(format!("{} failed", rs.failed));
                    }
                    parts.push(format!("{} remaining", rs.remaining_issues));
                } else {
                    parts.push(format!("복구 {}/{}건", rs.fixed, rs.attempted));
                    if rs.unchanged > 0 {
                        parts.push(format!("변경 없음 {}건", rs.unchanged));
                    }
                    if rs.failed > 0 {
                        parts.push(format!("복구 불가 {}건", rs.failed));
                    }
                    parts.push(format!("남은 관측 문제 {}건", rs.remaining_issues));
                }
                banner = banner.child(txt(parts.join(" · "), 11.5, SUB).whitespace_normal());
                for item in &rs.items {
                    let item_color = match item.status {
                        RepairStatus::Fixed => GREEN,
                        RepairStatus::Unchanged => AMBER,
                        RepairStatus::Failed => RED,
                    };
                    let detail = if loc.is_en() {
                        format!(
                            "{} · {} · {} ({})",
                            component_label(item.component),
                            item.status.label(loc),
                            item.finding.label(loc),
                            item.count
                        )
                    } else {
                        format!(
                            "{} · {} · {} ({}건)",
                            component_label(item.component),
                            item.status.label(loc),
                            item.finding.label(loc),
                            item.count
                        )
                    };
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
                    t("관측 문제 없음", "No observation issues"),
                    GREEN,
                    true,
                ));
            } else {
                if summary.issue_sessions > 0 {
                    let label = if loc.is_en() {
                        if summary.issue_sessions == 1 {
                            "1 observation issue".to_owned()
                        } else {
                            format!("{} observation issues", summary.issue_sessions)
                        }
                    } else {
                        format!("관측 문제 {}건", summary.issue_sessions)
                    };
                    pills = pills.child(status_pill(label, RED, true));
                }
                if summary.fixable_total > 0 {
                    let label = if loc.is_en() {
                        format!("{} fixable", summary.fixable_total)
                    } else {
                        format!("자동 복구 가능 {}건", summary.fixable_total)
                    };
                    pills = pills.child(status_pill(label, ACCENT, true));
                }
                if summary.manual_sessions > 0 {
                    let label = if loc.is_en() {
                        format!("{} manual", summary.manual_sessions)
                    } else {
                        format!("수동 확인 {}건", summary.manual_sessions)
                    };
                    pills = pills.child(status_pill(label, AMBER, false));
                }
                if summary.paused_sessions > 0 {
                    let label = if loc.is_en() {
                        format!("{} paused", summary.paused_sessions)
                    } else {
                        format!("일시 정지 {}건", summary.paused_sessions)
                    };
                    pills = pills.child(status_pill(label, SUB, false));
                }
                if summary.failed_sessions > 0 {
                    let label = if loc.is_en() {
                        format!("{} failed", summary.failed_sessions)
                    } else {
                        format!("실행 실패 {}건", summary.failed_sessions)
                    };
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
                    let count_str = if loc.is_en() {
                        format!("{}", item.count)
                    } else {
                        format!("{}건", item.count)
                    };
                    let mut line_row = row()
                        .gap(px(6.))
                        .flex_wrap()
                        .child(dot(check_tone(item.finding)))
                        .child(
                            txt(
                                format!(
                                    "{} · {} · {count_str}",
                                    component_label(item.component),
                                    item.finding.label(loc)
                                ),
                                12.,
                                TEXT_SOFT,
                            )
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                        );
                    if item.fixable > 0 {
                        line_row = line_row.child(tag(
                            if loc.is_en() {
                                "Fixable"
                            } else {
                                "자동 복구 가능"
                            },
                            ACCENT,
                        ));
                    } else {
                        line_row = line_row.child(tag(
                            if item.finding == Finding::Paused {
                                t("일시 정지", "Paused")
                            } else if item.finding == Finding::Failed {
                                t("실행 실패", "Failed")
                            } else {
                                t("수동 확인", "Manual")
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
                        txt(
                            t("관측 문제 세션 빠른 점검", "Inspect issue sessions"),
                            11.5,
                            SUB,
                        )
                        .font_weight(FontWeight::SEMIBOLD),
                    );
                for s in scoped_issues.iter().take(6) {
                    let paused = self.data.is_paused(&s.source);
                    let (state_label, state_color) = if paused {
                        (t("일시 정지", "Paused"), AMBER)
                    } else if s.phase() == Phase::Failed {
                        (t("실행 실패", "Failed"), RED)
                    } else {
                        (t("관측 연결 끊김", "Disconnected"), RED_SOFT)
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
                                        format!("{} · Doctor", display_service_name(&s.source)),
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
                                    t("세션 진단", "Inspect"),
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
                        if loc.is_en() {
                            format!("+{extra} more issue sessions")
                        } else {
                            format!("외 {extra}개 문제 세션")
                        },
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
            t("수집기", "Collector"),
            r.collector_version.as_deref().unwrap_or("—"),
            r.collector_build.as_deref().map_or("—", |v| &v[..8])
        );
        panel = panel.child(txt(meta, 11., MUTED).whitespace_normal());

        let mut checks_col = col().gap(px(3.));
        for check in &r.checks {
            let label = component_label(check.component);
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
