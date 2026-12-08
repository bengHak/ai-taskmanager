use super::*;
use gpui::component::scroll::{Scrollbar, ScrollbarMode};

#[derive(Clone, PartialEq, Eq)]
pub(crate) enum StepId {
    Mark(usize, i64),
    Span(String, String),
}

pub(super) struct Step<'a> {
    pub id: StepId,
    pub name: &'a str,
    pub phase: Phase,
    pub start: i64,
    pub end: Option<i64>,
    pub run: &'a str,
    pub call: &'a str,
    pub evidence: &'a str,
    pub parents: &'a [String],
}

impl Step<'_> {
    pub(super) fn timing(&self) -> String {
        match (self.start, self.end) {
            (at, _) if at <= 0 => t("시각 미제공", "Time unavailable").into(),
            (at, Some(end)) => short_elapsed(end - at),
            (at, None) => clock(at),
        }
    }

    pub(super) fn inspection(&self, origin: i64) -> String {
        let timing = if self.start > 0 {
            let from = short_elapsed(self.start - origin);
            self.end.map_or_else(
                || format!("+{from} · {}", clock(self.start)),
                |end| {
                    format!(
                        "+{from} – +{} · {}",
                        short_elapsed(end - origin),
                        self.timing()
                    )
                },
            )
        } else {
            self.timing()
        };
        if self.name == self.phase.label() {
            format!("{} · {timing}", self.name)
        } else {
            format!("{} · {} · {timing}", self.name, self.phase.label())
        }
    }
}

// Use the retained observation IDs. A span without an end stays a point.
pub(super) fn steps(s: &Session) -> Vec<Step<'_>> {
    let mut marks = s.activity_marks().peekable();
    let mut steps = Vec::new();
    while let Some((index, m)) = marks.next() {
        let end = marks
            .peek()
            .map(|(_, m)| *m)
            .filter(|next| observed_transition(m, next))
            .map(|next| next.at);
        steps.push(Step {
            id: StepId::Mark(index, m.at),
            name: if m.call.is_empty() {
                m.phase.label()
            } else {
                &m.call
            },
            phase: m.phase,
            start: m.at,
            end,
            run: &m.run,
            call: &m.call,
            evidence: &m.evidence,
            parents: &[],
        });
    }
    for (run_id, run) in &s.runs {
        for (call_id, span) in &run.spans {
            steps.push(Step {
                id: StepId::Span(run_id.clone(), call_id.clone()),
                name: if span.name.is_empty() {
                    call_id
                } else {
                    &span.name
                },
                phase: span.phase,
                start: span.start,
                end: span.end.filter(|end| span.start > 0 && *end >= span.start),
                run: run_id,
                call: call_id,
                evidence: "",
                parents: &span.parents,
            });
        }
    }
    steps.sort_by_key(|s| s.start);
    steps
}

fn short_elapsed(ms: i64) -> String {
    if ms > 0 && ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 && ms % 1000 != 0 {
        format!("{:.1}{}", ms as f64 / 1000., t("초", "s"))
    } else {
        elapsed(ms)
    }
}

fn track(phase: Phase) -> (&'static str, u32) {
    match phase {
        Phase::Tool => (t("도구", "Tools"), 0xb39ae9),
        Phase::Generating => (t("모델", "Model"), 0x82adf5),
        Phase::Waiting | Phase::AgentWaiting | Phase::Blocked => (t("대기", "Waiting"), 0xeab16e),
        Phase::Completed | Phase::Ready => (t("결과", "Results"), 0x70cfb2),
        Phase::Failed | Phase::Interrupted | Phase::Gap => (t("관측 문제", "Issues"), 0xed8d9b),
        _ => (t("세션", "Session"), 0xb0b8c5),
    }
}

pub(super) fn step_color(phase: Phase) -> u32 {
    track(phase).1
}

pub(super) struct Chart<'a> {
    steps: Vec<&'a Step<'a>>,
    origin: i64,
    first: i64,
    last: i64,
    plot: f32,
    viewport: f32,
}

struct Lane<'a> {
    name: &'static str,
    right: f32,
    bars: Vec<(&'a Step<'a>, f32, f32)>,
}

const LABEL: f32 = 82.;
const TRAILING: f32 = 52.;

impl<'a> Chart<'a> {
    pub(super) fn new(all: &'a [Step<'a>], selected: Option<&StepId>, viewport: f32) -> Self {
        // Bound the interactive chart on long histories, keeping an inspected older step in view.
        let timed = &all[all.partition_point(|step| step.start <= 0)..];
        let last_index = selected
            .and_then(|id| timed.iter().position(|s| &s.id == id))
            .map_or(timed.len(), |index| {
                (index + 40).min(timed.len()).max(80.min(timed.len()))
            });
        let steps = &timed[last_index.saturating_sub(80)..last_index];
        let origin = timed.first().map_or(0, |s| s.start);
        let last = steps
            .iter()
            .map(|s| s.end.unwrap_or(s.start))
            .max()
            .unwrap_or(origin);
        Self {
            steps: steps.iter().collect(),
            origin,
            first: steps.first().map_or(origin, |s| s.start),
            last,
            viewport,
            plot: (viewport.max(540.) - LABEL - TRAILING).max(1.),
        }
    }

    fn x(&self, at: i64) -> f32 {
        self.plot * ((at - self.first) as f64 / (self.last - self.first).max(1) as f64) as f32
    }

    pub(super) fn reveal(&self, at: i64) -> f32 {
        (self.x(at) - (self.viewport - LABEL) / 2.)
            .clamp(0., (LABEL + self.plot + TRAILING - self.viewport).max(0.))
    }

    pub(super) fn render(&self, board: &Board, w: &mut Window, c: &mut Context<Board>) -> Div {
        let mut key = row().flex_wrap().gap(px(10.));
        if self.viewport >= 680. {
            let mut colors = Vec::new();
            for step in &self.steps {
                let (label, color) = track(step.phase);
                if !colors.contains(&color) {
                    colors.push(color);
                    key = key.child(legend(label, color, true));
                }
            }
        } else {
            key = key.child(legend(t("관측 구간", "Span"), 0x82adf5, true));
        }
        let mut card = card().gap(px(12.)).child(
            row()
                .flex_wrap()
                .justify_between()
                .child(
                    row()
                        .flex_wrap()
                        .child(heading(t("실행 타임라인", "Execution timeline")))
                        .when(!self.steps.is_empty(), |r| {
                            r.child(mono(
                                format!("{} – {}", clock(self.first), clock(self.last)),
                                10.5,
                                MUTED,
                            ))
                        }),
                )
                .child(key.child(legend(t("이벤트", "Event"), 0xb0b8c5, false))),
        );
        if self.steps.is_empty() {
            return card.child(txt(
                t("기록된 시각이 없습니다.", "No recorded timestamps."),
                12.,
                MUTED,
            ));
        }
        let mut lanes: Vec<Lane<'_>> = Vec::new();
        for &step in &self.steps {
            let name = match &step.id {
                StepId::Mark(_, _) if step.run.is_empty() => t("관측", "Observation"),
                StepId::Mark(_, _) => t("실행", "Run"),
                StepId::Span(_, _) if matches!(step.phase, Phase::Tool | Phase::Generating) => {
                    track(step.phase).0
                }
                StepId::Span(_, _) => t("호출", "Calls"),
            };
            let x = self.x(step.start);
            let width = step.end.map_or(0., |end| self.x(end) - x);
            let lane = lanes
                .iter()
                .position(|lane| lane.name == name && lane.right <= x + 0.01);
            let index = lane.unwrap_or_else(|| {
                lanes.push(Lane {
                    name,
                    right: 0.,
                    bars: Vec::new(),
                });
                lanes.len() - 1
            });
            lanes[index].right = x + if width == 0. { 12. } else { width };
            lanes[index].bars.push((step, x, width));
        }
        // Keep parallel tracks adjacent while preserving the order in which kinds first appear.
        let mut order = Vec::new();
        for lane in &lanes {
            if !order.contains(&lane.name) {
                order.push(lane.name);
            }
        }
        lanes.sort_by_key(|lane| order.iter().position(|n| *n == lane.name));
        let lane_height = 31.;
        let height = lane_height * lanes.len() as f32;
        let mut labels = div()
            .relative()
            .w(px(LABEL))
            .h(px(height + 28.))
            .flex_none();
        let mut grid = div()
            .relative()
            .w(px(self.plot + TRAILING))
            .h(px(height + 28.))
            .flex_none();
        let ticks = if self.last > self.first { 4 } else { 0 };
        for tick in 0..=ticks {
            let delta = (((self.last - self.first) as i128 * tick) / 4) as i64;
            let x = self.x(self.first + delta);
            grid = grid
                .child(
                    div()
                        .absolute()
                        .left(px(x))
                        .top_0()
                        .h(px(height))
                        .w(px(1.))
                        .bg(rgb(GRID)),
                )
                .child(
                    mono(short_elapsed(self.first - self.origin + delta), 10.5, MUTED)
                        .absolute()
                        .left(px((x - 2.).max(0.)))
                        .top(px(height + 5.)),
                );
        }
        if let Some(active) = self
            .steps
            .iter()
            .find(|s| board.inspected_step.as_ref() == Some(&s.id))
        {
            grid = grid.child(
                div()
                    .absolute()
                    .left(px(self.x(active.start)))
                    .top_0()
                    .h(px(height))
                    .w(px(1.))
                    .bg(tint(ACCENT, 0.7)),
            );
        }
        let mut focused_step = None;
        for (lane, Lane { name, bars, .. }) in lanes.into_iter().enumerate() {
            let top = lane as f32 * lane_height;
            labels = labels.child(txt(name, 11.5, SUB).absolute().left_0().top(px(top + 7.)));
            grid = grid.child(
                div()
                    .absolute()
                    .left_0()
                    .right(px(TRAILING))
                    .top(px(top + lane_height - 1.))
                    .h(px(1.))
                    .bg(rgb(GRID)),
            );
            for (idx, (step, x, width)) in bars.iter().enumerate() {
                let active = board.inspected_step.as_ref() == Some(&step.id);
                let id = step.id.clone();
                let description = step.inspection(self.origin);
                let focus = w
                    .use_keyed_state(("detail-timeline-focus", lane * 100 + idx), c, |_, c| {
                        c.focus_handle()
                    })
                    .read(c)
                    .clone();
                if w.last_input_was_keyboard() && focus.is_focused(w) {
                    focused_step = Some(description.clone());
                    board
                        .detail_chart_scroll
                        .set_offset(point(px(-self.reveal(step.start)), px(0.)));
                }
                let color = step_color(step.phase);
                let point = step.end.is_none_or(|end| end == step.start);
                let bar = raw_control(
                    format!("timeline-{lane}-{idx}"),
                    description.clone(),
                    active,
                    c,
                    move |b, _, _| {
                        b.inspected_step = Some(id.clone());
                        b.detail_messages = false;
                    },
                )
                .track_focus(&focus)
                .absolute()
                .left(px(*x))
                .top(px(top + if point { 10. } else { 5. }))
                .w(px(if point { 10. } else { width.max(1.) }))
                .h(px(if point { 10. } else { 20. }))
                .gap_0()
                .justify_start()
                .overflow_hidden()
                .rounded(px(if point { 5. } else { 4. }))
                .bg(rgb(color))
                .border_1()
                .border_color(rgb(if active { TEXT } else { color }))
                .hover(|p| p.border_color(rgb(TEXT)))
                .aria_selected(active)
                .tooltip(tip(description));
                grid = grid.child(if *width >= 34. {
                    bar.px(px(5.)).child(
                        txt(step.name.to_owned(), 11.5, 0x15161a)
                            .min_w_0()
                            .flex_1()
                            .font_weight(FontWeight::MEDIUM)
                            .truncate(),
                    )
                } else {
                    bar
                });
                if point {
                    let right = bars
                        .get(idx + 1)
                        .map_or(self.plot + TRAILING - 4., |(_, next, _)| *next);
                    let after = right - x - 14.;
                    let before = x
                        - bars
                            .get(idx.wrapping_sub(1))
                            .map_or(0., |(_, start, width)| start + width + 6.)
                        - 5.;
                    let left_side = after < 72. && before > after;
                    let room = if left_side { before } else { after };
                    if room > 22. {
                        grid = grid.child(
                            txt(step.name.to_owned(), 11., color)
                                .absolute()
                                .left(px(if left_side { x - room - 4. } else { x + 14. }))
                                .top(px(top + 7.))
                                .w(px(room))
                                .when(left_side, |p| p.text_right())
                                .truncate(),
                        );
                    }
                }
                if active {
                    grid = grid.child(
                        div()
                            .absolute()
                            .left(px(*x))
                            .top(px(top + lane_height - 3.))
                            .w(px(width.max(10.)))
                            .h(px(2.))
                            .bg(rgb(ACCENT)),
                    );
                }
            }
        }
        let overflow = self.viewport < LABEL + self.plot + TRAILING - 1.;
        let plot = div()
            .relative()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .id("detail-chart-scroll")
                    .overflow_x_scroll()
                    .w_full()
                    .min_w_0()
                    .track_scroll(&board.detail_chart_scroll)
                    .child(grid)
                    .when(overflow, |p| p.pb(px(9.))),
            )
            .when(overflow, |p| {
                p.child(
                    Scrollbar::horizontal(&board.detail_chart_scroll)
                        .id("detail-time-scrollbar")
                        .mode(ScrollbarMode::Always),
                )
            });
        card = card.child(
            row()
                .w_full()
                .items_start()
                .gap_0()
                .child(labels)
                .child(plot),
        );
        card.when_some(focused_step, |p, text| {
            p.child(txt(text, 11.5, SUB).whitespace_normal())
        })
    }
}

fn legend(label: &'static str, color: u32, span: bool) -> Div {
    row()
        .gap(px(5.))
        .child(
            div()
                .w(px(if span { 13. } else { 6. }))
                .h(px(6.))
                .rounded(px(if span { 2. } else { 3. }))
                .bg(rgb(color)),
        )
        .child(txt(label, 11., MUTED))
}

#[cfg(test)]
mod tests {
    use super::{Chart, Phase, Session, steps};

    fn mark(at: i64, run: &str, call: &str, phase: Phase) -> aitm::Mark {
        aitm::Mark {
            at,
            run: run.into(),
            call: call.into(),
            phase,
            evidence: String::new(),
        }
    }

    #[test]
    fn uncorrelated_marks_and_open_spans_have_no_duration() {
        let mut session = Session {
            marks: vec![
                mark(1000, "a", "first", Phase::Tool),
                mark(2000, "a", "other", Phase::Tool),
                mark(3000, "b", "", Phase::Waiting),
                mark(4000, "", "", Phase::Gap),
            ],
            ..Default::default()
        };
        session.runs.entry("a".into()).or_default().spans.insert(
            "open".into(),
            aitm::Span {
                name: "Open tool".into(),
                start: 500,
                end: None,
                parents: Vec::new(),
                phase: Phase::Tool,
            },
        );
        let steps = steps(&session);
        assert_eq!(
            steps.iter().map(|s| s.end).collect::<Vec<_>>(),
            [None, None, None, Some(4000), None]
        );
    }

    #[test]
    fn missing_times_stay_in_history_but_do_not_shift_the_elapsed_axis() {
        let session = Session {
            marks: vec![
                mark(0, "a", "", Phase::Generating),
                mark(12000, "a", "", Phase::Completed),
            ],
            ..Default::default()
        };
        let all = steps(&session);
        let chart = Chart::new(&all, None, 320.);
        assert_eq!(all.len(), 2);
        assert_eq!(chart.steps.len(), 1);
        assert_eq!((chart.origin, chart.last), (12000, 12000));
        assert_eq!(chart.reveal(12000), 0.);
    }
}
