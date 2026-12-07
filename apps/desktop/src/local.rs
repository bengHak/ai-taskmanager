use super::*;
pub fn summary(s: &Session, c: &Context<Board>) -> Div {
    let mut p = col().gap(px(3.));
    let Some(d) = &s.local else {
        return p;
    };
    let live = s.observers.get("local-discovery") == Some(&true);
    p = p.child(section(if live {
        t("로컬 세션 추적", "Local session tracking")
    } else {
        t("마지막 로컬 관측", "Last local observation")
    }));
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
            12.,
            MUTED,
        ));
    }
    if live && s.phase() == Phase::Discovered {
        p = p.child(txt(
            t(
                "세션 연결을 확인했습니다. 현재 작업 상태는 아직 확인되지 않았습니다.",
                "Session connection verified. Active work status is not yet confirmed.",
            ),
            12.,
            SUB,
        ));
    }
    if let Some(project) = &d.project {
        let dir = std::path::PathBuf::from(project);
        p = p.child(pair(t("프로젝트", "Project"), project.clone()));
        if dir.is_absolute() {
            p = p.child(row().pt(px(2.)).child(button(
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
            )));
        }
    }
    if let Some(model) = &d.model {
        p = p.child(pair(t("모델", "Model"), model.clone()));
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
        p = p.child(pair(
            if live {
                "PID"
            } else {
                t("마지막 관측 PID", "Last seen PID")
            },
            proc.pid.to_string(),
        ));
        if live {
            let id = format!("children-{}-{}", s.source, s.id);
            p = p.child(row().pt(px(2.)).child(button(
                "children",
                if locale().is_en() {
                    if d.child_count == 1 {
                        "1 child process".into()
                    } else {
                        format!("{} child processes", d.child_count)
                    }
                } else {
                    format!("자식 프로세스 {}개", d.child_count)
                },
                false,
                c,
                move |b, _, _| {
                    if !b.expanded.remove(&id) {
                        b.expanded.insert(id.clone());
                    }
                },
            )));
            if let Some(ports) = &d.ports {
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
    let d = s.local.as_ref();
    let used = s
        .current()
        .and_then(|r| r.context)
        .or_else(|| d.and_then(|d| d.context));
    let limit = s
        .current()
        .and_then(|r| r.limit)
        .or_else(|| d.and_then(|d| d.limit));
    (used, limit)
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
            11.5,
            if q.used >= 80. { AMBER } else { SUB },
        ));
    }
    rows
}

pub fn usage(s: &Session) -> Option<Div> {
    let mut p = col().gap(px(4.));
    let d = s.local.as_ref();
    let counters = token_counters(s);
    let mut measured = !counters.is_empty();
    if measured {
        p = p.child(section(t("누적 토큰", "Cumulative tokens")));
        for (label, n) in counters {
            p = p.child(
                pair(label, tokens(n))
                    .id(format!("tokens-{label}"))
                    .tooltip(tip(exact_tokens(n))),
            );
        }
    }
    let (used, limit) = context_tokens(s);
    if let Some(n) = used {
        measured = true;
        p = p.child(pair(
            t("최근 컨텍스트", "Recent context"),
            limit.map_or_else(
                || format!("{} tok · {}", tokens(n), t("한도 미제공", "limit N/A")),
                |limit| {
                    format!(
                        "{} / {} · {}",
                        tokens(n),
                        tokens(limit),
                        monitor::context(s)
                    )
                },
            ),
        ));
        if let Some(pct) = monitor::percent(s) {
            p = p.child(
                div()
                    .w_full()
                    .h(px(7.))
                    .bg(rgb(TRACK))
                    .rounded(px(4.))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .rounded(px(4.))
                            .w(relative((pct / 100.).clamp(0., 1.) as f32))
                            .bg(rgb(if pct >= 80. { AMBER } else { ACCENT })),
                    ),
            );
        }
    } else if d.is_some() && measured {
        p = p.child(txt(
            t(
                "이 소스는 컨텍스트 한도 미제공",
                "Context limit unavailable for this source",
            ),
            12.,
            MUTED,
        ));
    }
    for row in quota_rows(s) {
        measured = true;
        p = p.child(row);
    }
    measured.then_some(p)
}
