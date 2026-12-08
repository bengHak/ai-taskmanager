use super::*;
pub fn summary(s: &Session, c: &Context<Board>) -> Div {
    let mut p = col().gap(px(1.));
    let Some(d) = &s.local else {
        return p;
    };
    let live = s.observers.get("local-discovery") == Some(&true);
    let key_width = if locale().is_en() { 96. } else { 80. };
    p = p.child(
        section(if live {
            t("로컬 세션 추적", "Local session tracking")
        } else {
            t("마지막 로컬 관측", "Last local observation")
        })
        .mt_0(),
    );
    if d.project.is_none()
        && d.model.is_none()
        && d.last_operation.is_none()
        && d.process.is_none()
        && d.activity_at.is_none()
    {
        p = p.child(txt(
            t(
                "프로젝트·프로세스 상세 정보 미제공",
                "Project and process details unavailable",
            ),
            11.5,
            MUTED,
        ));
    }
    if live && s.phase() == Phase::Discovered {
        p = p.child(txt(
            t(
                "세션 연결을 확인했습니다. 현재 작업 상태는 아직 확인되지 않았습니다.",
                "Session connection verified. Active work status is not yet confirmed.",
            ),
            11.5,
            SUB,
        ));
    }
    if let Some(project) = &d.project {
        let dir = std::path::PathBuf::from(project);
        let open_btn = dir.is_absolute().then(|| {
            control(
                "open-project",
                t("프로젝트 폴더 열기", "Open project folder"),
                false,
                c,
                move |b, _, _| {
                    b.notice = if dir.is_dir() {
                        open::that(&dir)
                            .err()
                            .map_or(String::new(), |e| e.to_string())
                    } else {
                        t(
                            "프로젝트 폴더를 찾을 수 없습니다.",
                            "Project folder not found.",
                        )
                        .into()
                    };
                },
            )
            .h(px(20.))
            .px(px(6.))
            .gap(px(4.))
            .text_size(px(10.5))
            .tooltip(tip(t("프로젝트 폴더 열기", "Open project folder")))
            .child(glyph("folder-open", SUB, 11.5))
        });
        p = p.child(
            row()
                .flex_none()
                .py(px(density::PAIR_PY))
                .gap(px(6.))
                .items_center()
                .child(
                    txt(t("프로젝트", "Project"), 11.5, MUTED)
                        .w(px(key_width))
                        .flex_none(),
                )
                .child(
                    txt(project.clone(), 12., TEXT)
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .id("local-project-path")
                        .tooltip(tip(project.clone())),
                )
                .children(open_btn),
        );
    }
    if let Some(model) = &d.model {
        p = p.child(provider_icon::model_pair(s, model));
    }
    if let Some(branch) = &d.branch {
        p = p.child(pair(t("Git 브랜치", "Git branch"), branch.clone()));
    }
    if let Some(operation) = &d.last_operation {
        p = p.child(pair(
            t("마지막 동작", "Last action"),
            display_operation(operation).into_owned(),
        ));
    }
    if let Some(t_val) = d.activity_at {
        let ts = chrono::DateTime::from_timestamp_millis(t_val).map_or(String::new(), |v| {
            v.with_timezone(&chrono::Local)
                .format("%m-%d %T")
                .to_string()
        });
        let span = elapsed(now() - t_val);
        p = p.child(pair(
            t("마지막 활동", "Last activity"),
            if locale().is_en() {
                format!("{ts} · {span} ago")
            } else {
                format!("{ts} · {span} 전")
            },
        ));
    }
    if let (Some(a), Some(m)) = (d.git_added, d.git_modified) {
        p = p.child(pair(
            t("작업 트리", "Working tree"),
            if locale().is_en() {
                format!("Added {a} · Modified {m}")
            } else {
                format!("추가 {a} · 변경 {m}")
            },
        ));
    }
    if let Some(n) = d.turns {
        p = p.child(pair(t("관측된 턴", "Observed turns"), n.to_string()));
    }
    if let Some(n) = d.subagents {
        p = p.child(pair(t("하위 에이전트", "Subagents"), n.to_string()));
    }
    if let Some(proc) = &d.process {
        let children_btn = live.then(|| {
            let id = format!("children-{}-{}", s.source, s.id);
            button(
                "children",
                if locale().is_en() {
                    if d.child_count == 1 {
                        "1 child".into()
                    } else {
                        format!("{} children", d.child_count)
                    }
                } else {
                    format!("자식 {}개", d.child_count)
                },
                false,
                c,
                move |b, _, _| {
                    if !b.expanded.remove(&id) {
                        b.expanded.insert(id.clone());
                    }
                },
            )
            .h(px(20.))
            .px(px(6.))
            .text_size(px(10.5))
        });
        p = p.child(
            row()
                .flex_none()
                .py(px(density::PAIR_PY))
                .gap(px(6.))
                .items_center()
                .child(
                    txt(
                        if live {
                            "PID"
                        } else {
                            t("마지막 관측 PID", "Last seen PID")
                        },
                        11.5,
                        MUTED,
                    )
                    .w(px(key_width))
                    .flex_none(),
                )
                .child(mono(proc.pid.to_string(), 12., TEXT))
                .children(children_btn),
        );
        if live && let Some(ports) = &d.ports {
            p = p.child(pair(
                t("TCP 수신 포트", "TCP ports"),
                if ports.is_empty() {
                    t("없음", "None").into()
                } else {
                    ports
                        .iter()
                        .map(u16::to_string)
                        .collect::<Vec<_>>()
                        .join(", ")
                },
            ));
        }
    }
    p
}
pub fn token_counters(s: &Session) -> Vec<(&'static str, u64)> {
    let d = s.local.as_ref();
    let sum = |input: bool| {
        s.runs
            .values()
            .filter_map(|r| if input { r.input } else { r.output })
            .reduce(u64::saturating_add)
    };
    [
        (
            t("입력", "Input"),
            d.and_then(|d| d.input).or_else(|| sum(true)),
        ),
        (
            t("출력", "Output"),
            d.and_then(|d| d.output).or_else(|| sum(false)),
        ),
        (t("캐시 읽기", "Cache read"), d.and_then(|d| d.cached)),
        (t("합계", "Total"), d.and_then(|d| d.total)),
    ]
    .into_iter()
    .filter_map(|(label, n)| n.map(|v| (label, v)))
    .collect()
}

pub fn context_tokens(s: &Session) -> (Option<u64>, Option<u64>) {
    // Never combine a run's numerator with a limit from a different observation.
    s.current()
        .filter(|r| r.context.is_some() || r.limit.is_some())
        .map(|r| (r.context, r.limit))
        .unwrap_or_else(|| {
            s.local
                .as_ref()
                .map_or((None, None), |d| (d.context, d.limit))
        })
}

pub fn quota_rows(s: &Session) -> Vec<Div> {
    let Some(d) = s.local.as_ref() else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for q in &d.quotas {
        if q.minutes == 0 || q.resets_at.is_some_and(|t| t <= now() / 1000) {
            continue;
        }
        let span = if q.minutes.is_multiple_of(1440) {
            format!("{}{}", q.minutes / 1440, t("일", "d"))
        } else if q.minutes.is_multiple_of(60) {
            format!("{}{}", q.minutes / 60, t("시간", "h"))
        } else {
            format!("{}{}", q.minutes, t("분", "m"))
        };
        let reset = q
            .resets_at
            .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
            .map_or(String::new(), |t_val| {
                let formatted = t_val.with_timezone(&chrono::Local).format("%m-%d %H:%M");
                if locale().is_en() {
                    format!(" · resets {formatted}")
                } else {
                    format!(" · {formatted} 초기화")
                }
            });
        rows.push(mono(
            if locale().is_en() {
                format!("Account limit · {span} used {:.0}%{reset}", q.used)
            } else {
                format!("계정 한도 · {span} 사용 {:.0}%{reset}", q.used)
            },
            11.,
            if q.used >= 80. { AMBER } else { SUB },
        ));
    }
    rows
}
