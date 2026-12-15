use super::*;

impl Board {
    pub(super) fn steps_card(
        &self,
        s: &Session,
        steps: &[Step<'_>],
        prompt: Option<Div>,
        c: &Context<Self>,
    ) -> Div {
        let messages = self.detail_messages && prompt.is_some();
        let title = if self.show_all_events {
            tr(Msg::DetailStepsAllEvents)
        } else {
            tr(Msg::DetailStepsRecentSteps)
        };
        let mut top = row().flex_wrap().justify_between().child(heading(title));
        if prompt.is_some() {
            let mut tabs = row().gap_0().p(px(2.)).bg(rgb(GRID)).rounded(px(7.));
            for (message_tab, label) in [
                (false, tr(Msg::DetailStepsSteps)),
                (true, tr(Msg::DetailStepsMessages)),
            ] {
                let on = messages == message_tab;
                tabs = tabs.child(
                    button(
                        format!("detail-tab-{message_tab}"),
                        label,
                        on,
                        c,
                        move |b, _, _| b.detail_messages = message_tab,
                    )
                    .aria_selected(on)
                    .h(px(23.))
                    .px(px(9.))
                    .border_color(rgb(if on { OUTLINE } else { GRID }))
                    .bg(rgb(if on { OUTLINE } else { GRID }))
                    .text_color(rgb(if on { TEXT } else { SUB })),
                );
            }
            top = top.child(tabs);
        }
        let mut card = card().child(top);
        if messages {
            return card.children(prompt);
        }
        if steps.is_empty() {
            return card.child(txt(tr(Msg::DetailNoEventsRecorded), 12., MUTED));
        }
        let limit = if self.show_all_events {
            self.event_limit
        } else {
            EVENT_PREVIEW_SIZE
        };
        let mut recent: Vec<_> = steps.iter().enumerate().rev().take(limit).collect();
        if let Some(id) = &self.inspected_step
            && !recent.iter().any(|(_, st)| &st.id == id)
            && let Some(selected) = steps.iter().enumerate().find(|(_, st)| &st.id == id)
        {
            recent.push(selected);
        }
        let mut rows = col().w_full();
        for (i, step) in recent {
            let selected = self.inspected_step.as_ref() == Some(&step.id);
            let id = step.id.clone();
            let timing = if step.start <= 0 {
                step.timing()
            } else if let StepId::Mark(index, _) = &step.id {
                let recovered = index
                    .checked_sub(1)
                    .and_then(|i| s.marks.get(i))
                    .is_some_and(|m| m.phase == Phase::Gap && m.at <= step.start);
                event_timing(&s.marks[*index], s.marks.get(index + 1), recovered)
            } else {
                step.timing()
            };
            let label = if step.name == step.phase.label() {
                format!("{} · {timing}", step.name)
            } else {
                format!("{} · {} · {timing}", step.name, step.phase.label())
            };
            rows = rows.child(
                raw_control(
                    format!("detail-step-{i}"),
                    label.clone(),
                    selected,
                    c,
                    move |b, _, _| {
                        b.inspected_step =
                            (b.inspected_step.as_ref() != Some(&id)).then(|| id.clone());
                    },
                )
                .w_full()
                .min_w_0()
                .h(px(34.))
                .gap(px(7.))
                .rounded(px(4.))
                .bg(rgb(if selected { GRID } else { CARD }))
                .border_color(rgb(if selected { OUTLINE } else { CARD }))
                .hover(|r| r.bg(rgb(GRID)))
                .aria_expanded(selected)
                .px(px(4.))
                .child(dot(timeline::step_color(step.phase)))
                .child(
                    txt(step.name.to_owned(), 12.5, TEXT)
                        .flex_1()
                        .min_w_0()
                        .truncate(),
                )
                .child(mono(timing, 11., SUB))
                .child(glyph(
                    if selected {
                        "chevron-down"
                    } else {
                        "chevron-right"
                    },
                    MUTED,
                    12.,
                ))
                .tooltip(tip(label)),
            );
            if selected {
                let mut evidence = col()
                    .gap(px(4.))
                    .p(px(9.))
                    .bg(rgb(CANVAS))
                    .rounded(px(6.))
                    .child(
                        txt(step.phase.label(), 12.5, timeline::step_color(step.phase))
                            .whitespace_normal(),
                    )
                    .child(
                        txt(
                            step.inspection(
                                steps
                                    .iter()
                                    .find(|st| st.start > 0)
                                    .map_or(step.start, |st| st.start),
                            ),
                            11.5,
                            SUB,
                        )
                        .whitespace_normal(),
                    );
                let detail = display_evidence(step.evidence);
                if !detail.is_empty() {
                    evidence =
                        evidence.child(txt(detail.into_owned(), 11.5, SUB).whitespace_normal());
                }
                for (name, value) in [
                    (tr(Msg::DetailStepsRun), step.run),
                    (tr(Msg::DetailStepsCall), step.call),
                ] {
                    if !value.is_empty() {
                        evidence = evidence.child(
                            txt(format!("{name} · {value}"), 11., MUTED).whitespace_normal(),
                        );
                    }
                }
                if let Some(run) = s.runs.get(step.run) {
                    if !run.request.is_empty() {
                        evidence = evidence.child(
                            txt(
                                format!("{} · {}", tr(Msg::DetailStepsRequest), run.request),
                                11.,
                                MUTED,
                            )
                            .whitespace_normal(),
                        );
                    }
                    for parent in step.parents {
                        if let Some(span) = run.spans.get(parent) {
                            evidence = evidence.child(
                                txt(
                                    format!("{} · {}", tr(Msg::DetailStepsParentStep), span.name),
                                    11.,
                                    SUB,
                                )
                                .whitespace_normal(),
                            );
                        }
                    }
                }
                rows = rows.child(evidence);
            }
            rows = rows.child(div().h(px(1.)).bg(rgb(GRID)));
        }
        card = card
            .child(rows)
            .child(row().flex_wrap().child(self.events_button(steps.len(), c)));
        if self.show_all_events && steps.len() > limit {
            card = card.child(button(
                "events-more",
                tr(Msg::DetailStepsLoadOlder),
                false,
                c,
                |b, _, _| b.event_limit += EVENT_PAGE_SIZE,
            ));
        }
        card
    }
}
