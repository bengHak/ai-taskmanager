use super::*;
use aitm::doctor::{Action, Finding, Report, Target};

#[derive(Default)]
pub(super) struct Doctor {
    pub(super) target: Target,
    generation: u64,
    busy: bool,
    report: Option<Report>,
    status: Option<&'static str>,
}

impl Board {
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

    pub(super) fn run_doctor(&mut self, action: Option<Action>, c: &mut Context<Self>) {
        if self.doctor.busy {
            return;
        }
        self.doctor.busy = true;
        self.doctor.generation += 1;
        let generation = self.doctor.generation;
        self.doctor.status = Some(if action.is_some() {
            t("복구 요청 중…", "Running selected repair…")
        } else {
            t("관측 근거 확인 중…", "Checking observation evidence…")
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
        let mut panel = col()
            .gap(px(5.))
            .border_1()
            .border_color(rgb(LINE))
            .rounded(px(8.))
            .p(px(10.));
        let mut heading = row().gap(px(8.)).flex_wrap().child(
            txt(t("관측 진단", "Observation Doctor"), 14., TEXT).font_weight(FontWeight::SEMIBOLD),
        );
        if let Some(session) = d
            .target
            .source
            .as_deref()
            .zip(d.target.session.as_deref())
            .and_then(|(s, id)| self.data.get_session(s, id))
        {
            heading = heading.child(txt(session.name().to_owned(), 12., SUB));
        }
        if !d.busy {
            heading = heading.child(button(
                "doctor-check",
                t("진단 실행", "Run Doctor"),
                false,
                c,
                |b, _, c| b.run_doctor(None, c),
            ));
        }
        panel = panel.child(heading);
        if let Some(status) = d.status {
            panel = panel.child(txt(status, 12., SUB));
        }
        let Some(r) = &d.report else {
            return panel;
        };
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
        panel = panel.child(txt(meta, 11., SUB).whitespace_normal());
        for check in &r.checks {
            let label = match check.component {
                "Build" => t("빌드", "Build"),
                "History" => t("기록", "History"),
                "Run" => t("실행", "Run"),
                "Session" => t("세션", "Session"),
                "Chrome host" => t("Chrome 호스트", "Chrome host"),
                "Chrome bridge" => t("Chrome 브리지", "Chrome bridge"),
                "Provider record" => t("원본 기록", "Provider record"),
                "Chrome tab" => t("Chrome 탭", "Chrome tab"),
                s => s,
            };
            let value = format!(
                "{label} · {}{}",
                check.finding.label(loc),
                check
                    .at
                    .map(|at| format!(" · {}", fmt(at)))
                    .unwrap_or_default()
            );
            panel = panel.child(txt(value, 12., TEXT).whitespace_normal());
        }
        for hint in &r.guidance {
            panel = panel.child(txt(hint.label(loc), 12., SUB).whitespace_normal());
        }
        if let Some(f) = r.repair {
            panel = panel.child(
                txt(
                    f.label(loc),
                    13.,
                    if matches!(
                        f,
                        Finding::ActionFailed
                            | Finding::NoChange
                            | Finding::Failed
                            | Finding::NotApplicable
                    ) {
                        AMBER
                    } else {
                        TEXT
                    },
                )
                .whitespace_normal(),
            );
        }
        if !d.busy {
            let mut actions = row().gap(px(5.)).flex_wrap();
            for &a in &r.actions {
                actions = actions.child(button(
                    format!("doctor-{}", a.flag()),
                    a.label(loc),
                    a == Action::Fix,
                    c,
                    move |b, _, c| b.run_doctor(Some(a), c),
                ));
            }
            actions = actions.child(button(
                "doctor-copy",
                t("진단 복사", "Copy report"),
                false,
                c,
                |b, _, c| {
                    if let Some(r) = &b.doctor.report
                        && let Ok(text) = serde_json::to_string_pretty(r)
                    {
                        c.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                },
            ));
            panel = panel.child(actions);
        }
        panel
    }
}
