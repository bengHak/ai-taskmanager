use super::*;
pub fn summary(s: &Session, online: bool, c: &Context<Board>) -> Div {
    let mut p = col().gap(px(1.));
    let Some(d) = &s.local else {
        return p;
    };
    let live = online
        && s.has_live_observer_at(now())
        && s.observers.get("local-discovery") == Some(&true);
    let key_width = style::key_width(locale());
    p = p.child(
        section(if live {
            tr(Msg::LocalSessionTracking)
        } else {
            tr(Msg::LocalLastLocalObs)
        })
        .mt_0(),
    );
    if d.project.is_none()
        && d.model.is_none()
        && d.last_operation.is_none()
        && d.process.is_none()
        && d.activity_at.is_none()
    {
        p = p.child(txt(tr(Msg::LocalDetailsUnavailable), 11.5, MUTED));
    }
    if live && s.phase() == Phase::Discovered {
        p = p.child(txt(tr(Msg::LocalConnectionVerifiedUnconfirmed), 11.5, SUB));
    }
    if let Some(project) = &d.project {
        let dir = std::path::PathBuf::from(project);
        let open_btn = dir.is_absolute().then(|| {
            control(
                "open-project",
                tr(Msg::LocalOpenProjectFolder),
                false,
                c,
                move |b, _, _| {
                    b.notice = if dir.is_dir() {
                        open::that(&dir)
                            .err()
                            .map_or(String::new(), |e| e.to_string())
                    } else {
                        tr(Msg::LocalProjectNotFound).into()
                    };
                },
            )
            .h(px(20.))
            .px(px(6.))
            .gap(px(4.))
            .text_size(px(10.5))
            .tooltip(tip(tr(Msg::LocalOpenProjectFolder)))
            .child(glyph("folder-open", SUB, 11.5))
        });
        p = p.child(
            row()
                .flex_none()
                .py(px(density::PAIR_PY))
                .gap(px(6.))
                .items_center()
                .child(
                    txt(tr(Msg::LocalProject), 11.5, MUTED)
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
        p = p.child(pair(tr(Msg::LocalGitBranch), branch.clone()));
    }
    if let Some(operation) = &d.last_operation {
        p = p.child(pair(
            tr(Msg::DetailLastAction),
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
            tr(Msg::LocalLastActivity),
            fmt(Msg::LocalLastActivityTsAgo, &[("ts", &ts), ("span", &span)]),
        ));
    }
    if let (Some(a), Some(m)) = (d.git_added, d.git_modified) {
        let a_s = a.to_string();
        let m_s = m.to_string();
        p = p.child(pair(
            tr(Msg::LocalWorkingTree),
            fmt(
                Msg::LocalWorkingTreeCounts,
                &[("added", &a_s), ("modified", &m_s)],
            ),
        ));
    }
    if let Some(n) = d.turns {
        p = p.child(pair(tr(Msg::LocalObservedTurns), n.to_string()));
    }
    if let Some(n) = d.subagents {
        p = p.child(pair(tr(Msg::LocalSubagents), n.to_string()));
    }
    if let Some(proc) = &d.process {
        let children_btn = live.then(|| {
            let id = format!("children-{}-{}", s.source, s.id);
            button(
                "children",
                plural(
                    Msg::LocalChildCountOne,
                    Msg::LocalChildCountOther,
                    d.child_count,
                ),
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
                            tr(Msg::LocalLastSeenPid)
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
                tr(Msg::LocalTcpPorts),
                if ports.is_empty() {
                    tr(Msg::CommonNone).into()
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
            tr(Msg::CommonInput),
            d.and_then(|d| d.input).or_else(|| sum(true)),
        ),
        (
            tr(Msg::CommonOutput),
            d.and_then(|d| d.output).or_else(|| sum(false)),
        ),
        (tr(Msg::CommonCacheRead), d.and_then(|d| d.cached)),
        (tr(Msg::CommonTotal), d.and_then(|d| d.total)),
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
            format!("{}{}", q.minutes / 1440, tr(Msg::LocalUnitDay))
        } else if q.minutes.is_multiple_of(60) {
            format!("{}{}", q.minutes / 60, tr(Msg::LocalUnitHour))
        } else {
            format!("{}{}", q.minutes, tr(Msg::LocalUnitMin))
        };
        let reset = q
            .resets_at
            .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
            .map_or(String::new(), |t_val| {
                let formatted = t_val
                    .with_timezone(&chrono::Local)
                    .format("%m-%d %H:%M")
                    .to_string();
                fmt(Msg::LocalQuotaResets, &[("time", &formatted)])
            });
        let pct = format!("{:.0}", q.used);
        rows.push(mono(
            fmt(
                Msg::LocalAccountLimit,
                &[("span", &span), ("pct", &pct), ("reset", &reset)],
            ),
            11.,
            if q.used >= 80. { AMBER } else { SUB },
        ));
    }
    rows
}
