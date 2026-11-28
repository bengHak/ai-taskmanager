use super::*;
pub fn summary(s: &Session, c: &Context<Board>) -> Div {
    let mut p = col().gap(px(3.));
    let Some(d) = &s.local else {
        return p;
    };
    let live = s.observers.get("local-discovery") == Some(&true);
    p = p.child(section(if live {
        "로컬 세션 추적"
    } else {
        "마지막 로컬 관측"
    }));
    if d.project.is_none()
        && d.model.is_none()
        && d.last_operation.is_none()
        && d.process.is_none()
        && d.activity_at.is_none()
    {
        p = p.child(txt("프로젝트·프로세스 상세 정보 미제공", 12., MUTED));
    }
    if live && s.phase() == Phase::Discovered {
        p = p.child(txt(
            "세션 연결을 확인했습니다. 현재 작업 상태는 아직 확인되지 않았습니다.",
            12.,
            SUB,
        ));
    }
    if let Some(project) = &d.project {
        let dir = std::path::PathBuf::from(project);
        p = p.child(pair("프로젝트", project.clone()));
        if dir.is_absolute() {
            p = p.child(button(
                "open-project",
                "프로젝트 폴더 열기",
                false,
                c,
                move |b, _, _| {
                    b.notice = if dir.is_dir() {
                        open::that(&dir)
                            .err()
                            .map_or(String::new(), |e| e.to_string())
                    } else {
                        "프로젝트 폴더를 찾을 수 없습니다.".into()
                    };
                },
            ));
        }
    }
    for (label, value) in [
        ("모델", &d.model),
        ("Git 브랜치", &d.branch),
        ("마지막 동작", &d.last_operation),
    ] {
        if let Some(value) = value {
            p = p.child(pair(label, value.clone()));
        }
    }
    if let Some(t) = d.activity_at {
        p = p.child(pair(
            "마지막 활동",
            format!(
                "{} · {} 전",
                chrono::DateTime::from_timestamp_millis(t).map_or(String::new(), |v| v
                    .with_timezone(&chrono::Local)
                    .format("%m-%d %T")
                    .to_string()),
                elapsed(now() - t)
            ),
        ));
    }
    if let (Some(a), Some(m)) = (d.git_added, d.git_modified) {
        p = p.child(pair("작업 트리", format!("추가 {a} · 변경 {m}")));
    }
    if let Some(n) = d.turns {
        p = p.child(pair("관측된 턴", n.to_string()));
    }
    if let Some(n) = d.subagents {
        p = p.child(pair("하위 에이전트", n.to_string()));
    }
    if let Some(proc) = &d.process {
        p = p.child(pair(
            if live { "PID" } else { "마지막 관측 PID" },
            proc.pid.to_string(),
        ));
        if live {
            let id = format!("children-{}-{}", s.source, s.id);
            p = p.child(button(
                "children",
                format!("자식 프로세스 {}개", d.child_count),
                false,
                c,
                move |b, _, _| {
                    if !b.expanded.remove(&id) {
                        b.expanded.insert(id.clone());
                    }
                },
            ));
            if let Some(ports) = &d.ports {
                p = p.child(pair(
                    "TCP 수신 포트",
                    if ports.is_empty() {
                        "없음".into()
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
pub fn usage(s: &Session) -> Option<Div> {
    let mut p = col().gap(px(2.));
    let d = s.local.as_ref();
    let sum = |input: bool| {
        s.runs
            .values()
            .filter_map(|r| if input { r.input } else { r.output })
            .reduce(u64::saturating_add)
    };
    let counters = [
        ("입력", d.and_then(|d| d.input).or_else(|| sum(true))),
        ("출력", d.and_then(|d| d.output).or_else(|| sum(false))),
        ("캐시 읽기", d.and_then(|d| d.cached)),
        ("합계", d.and_then(|d| d.total)),
    ];
    let mut measured = counters.iter().any(|(_, n)| n.is_some());
    if measured {
        p = p.child(section("누적 토큰"));
        for (label, n) in counters {
            if let Some(n) = n {
                p = p.child(
                    pair(label, tokens(n))
                        .id(format!("tokens-{label}"))
                        .tooltip(tip(exact_tokens(n))),
                );
            }
        }
    }
    let used = s.current().and_then(|r| r.context).or_else(|| d?.context);
    let limit = s.current().and_then(|r| r.limit).or_else(|| d?.limit);
    if let Some(n) = used {
        measured = true;
        p = p.child(pair(
            "최근 컨텍스트",
            limit.map_or_else(
                || format!("{} tok · 한도 미제공", tokens(n)),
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
                div().w_full().h(px(4.)).bg(rgb(LINE)).rounded_full().child(
                    div()
                        .h_full()
                        .rounded_full()
                        .w(relative((pct / 100.).clamp(0., 1.) as f32))
                        .bg(rgb(if pct >= 80. { AMBER } else { VIOLET })),
                ),
            );
        }
    } else if d.is_some() && measured {
        p = p.child(txt("이 소스는 컨텍스트 한도 미제공", 12., MUTED));
    }
    if let Some(d) = d {
        for q in &d.quotas {
            if q.minutes == 0 || q.resets_at.is_some_and(|t| t <= now() / 1000) {
                continue;
            }
            measured = true;
            let span = if q.minutes.is_multiple_of(1440) {
                format!("{}일", q.minutes / 1440)
            } else if q.minutes.is_multiple_of(60) {
                format!("{}시간", q.minutes / 60)
            } else {
                format!("{}분", q.minutes)
            };
            p = p.child(txt(
                format!(
                    "계정 한도   {span} 사용 {:.0}%{}",
                    q.used,
                    q.resets_at
                        .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
                        .map_or(String::new(), |t| format!(
                            " · {} 초기화",
                            t.with_timezone(&chrono::Local).format("%m-%d %H:%M")
                        ))
                ),
                12.,
                if q.used >= 80. { AMBER } else { SUB },
            ));
        }
    }
    measured.then_some(p)
}
