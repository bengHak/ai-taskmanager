use super::*;
use std::ops::Range;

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
            (at, _) if at <= 0 => tr(Msg::DetailTimelineTimeUnavailable).into(),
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
        if m.phase == Phase::Gap {
            continue;
        }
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
            if span.phase == Phase::Gap {
                continue;
            }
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
        format!("{:.1}{}", ms as f64 / 1000., tr(Msg::DetailTimelineSecUnit))
    } else {
        elapsed(ms)
    }
}

fn track(phase: Phase) -> (&'static str, u32) {
    match phase {
        Phase::Tool => (tr(Msg::DetailTimelineTools), 0xb39ae9),
        Phase::Generating => (tr(Msg::CommonModel), 0x82adf5),
        Phase::Waiting | Phase::AgentWaiting | Phase::Blocked => (tr(Msg::CommonWaiting), 0xeab16e),
        Phase::Completed | Phase::Ready => (tr(Msg::DetailResults), 0x70cfb2),
        Phase::Failed | Phase::Interrupted => (tr(Msg::DetailTimelineIssues), 0xed8d9b),
        _ => (tr(Msg::CommonSession), 0xb0b8c5),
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
    viewport: f32,
}

struct Lane<'a> {
    name: &'static str,
    items: Vec<LaneItem<'a>>,
}

struct LaneItem<'a> {
    step: &'a Step<'a>,
    index: usize,
    bounds: Range<f32>,
    is_point: bool,
}

const LABEL: f32 = 82.;
const EDGE_PAD: f32 = 2.;
const POINT_SIZE: f32 = 10.;
const LABEL_GAP: f32 = 4.;
const POINT_TEXT_SIZE: f32 = 11.;
const AXIS_TEXT_SIZE: f32 = 10.5;

fn point_labels(
    items: &[LaneItem<'_>],
    plot_width: f32,
    measure: impl Fn(&str) -> f32,
) -> Vec<Option<Range<f32>>> {
    let mut occupied_right = EDGE_PAD - LABEL_GAP;
    items
        .iter()
        .enumerate()
        .map(|(index, item)| {
            let next_left = items
                .get(index + 1)
                .map_or(plot_width - EDGE_PAD + LABEL_GAP, |next| next.bounds.start);
            let mut label = None;
            if item.is_point && !item.step.name.is_empty() && !item.step.name.contains(['\r', '\n'])
            {
                let width = measure(item.step.name);
                let after = item.bounds.end + LABEL_GAP;
                let before = item.bounds.start - LABEL_GAP;
                // Each gap is shared by the points on either side. Reserve a
                // placed label before considering the next point's left side.
                if after + width <= next_left - LABEL_GAP {
                    label = Some(after..after + width);
                } else if before - width >= occupied_right + LABEL_GAP {
                    label = Some(before - width..before);
                }
            }
            occupied_right = label
                .as_ref()
                .map_or(item.bounds.end, |label| item.bounds.end.max(label.end));
            label
        })
        .collect()
}

fn text_width(w: &Window, style: &TextStyle, size: f32, text: &str) -> f32 {
    let line = w
        .text_system()
        .layout_line(text, px(size), &[style.to_run(text.len())], None);
    // Allow for pixel rounding at the edge of the element.
    f32::from(line.width).ceil() + 1.
}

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
        }
    }

    fn plot_width(&self) -> f32 {
        self.viewport - LABEL
    }

    fn x(&self, at: i64) -> f32 {
        let inset = EDGE_PAD + POINT_SIZE / 2.;
        let fraction = (at - self.first) as f64 / (self.last - self.first).max(1) as f64;
        inset + (self.plot_width() - inset * 2.) * fraction as f32
    }

    fn lanes(&self) -> Vec<Lane<'_>> {
        let mut lanes: Vec<Lane<'_>> = Vec::new();
        for (index, &step) in self.steps.iter().enumerate() {
            let name = match &step.id {
                StepId::Mark(_, _) if step.run.is_empty() => tr(Msg::DetailTimelineObservation),
                StepId::Mark(_, _) => tr(Msg::DetailStepsRun),
                StepId::Span(_, _) if matches!(step.phase, Phase::Tool | Phase::Generating) => {
                    track(step.phase).0
                }
                StepId::Span(_, _) => tr(Msg::DetailTimelineCalls),
            };
            let x = self.x(step.start);
            let (bounds, is_point) = match step.end {
                Some(end) if end > step.start => (x..self.x(end).max(x + 1.), false),
                _ => (x - POINT_SIZE / 2. ..x + POINT_SIZE / 2., true),
            };
            let lane = lanes.iter_mut().find(|lane| {
                lane.name == name
                    && lane.items.last().is_some_and(|last| {
                        let gap = if last.is_point || is_point { 2. } else { 0. };
                        last.bounds.end + gap <= bounds.start
                    })
            });
            let item = LaneItem {
                step,
                index,
                bounds,
                is_point,
            };
            if let Some(lane) = lane {
                lane.items.push(item);
            } else {
                lanes.push(Lane {
                    name,
                    items: vec![item],
                });
            }
        }
        // Keep parallel tracks adjacent while preserving the order in which kinds first appear.
        let mut order = Vec::new();
        for lane in &lanes {
            if !order.contains(&lane.name) {
                order.push(lane.name);
            }
        }
        lanes.sort_by_key(|lane| order.iter().position(|n| *n == lane.name));
        lanes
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
            key = key.child(legend(tr(Msg::DetailTimelineSpan), 0x82adf5, true));
        }
        let mut card = card().gap(px(12.)).child(
            row()
                .flex_wrap()
                .justify_between()
                .child(
                    row()
                        .flex_wrap()
                        .child(heading(tr(Msg::DetailTimelineExecutionTimeline)))
                        .when(!self.steps.is_empty(), |r| {
                            r.child(mono(
                                format!("{} – {}", clock(self.first), clock(self.last)),
                                10.5,
                                MUTED,
                            ))
                        }),
                )
                .child(key.child(legend(tr(Msg::DetailTimelineEvent), 0xb0b8c5, false))),
        );
        if self.steps.is_empty() {
            return card.child(txt(tr(Msg::DetailTimelineNoTimestamps), 12., MUTED));
        }
        let lanes = self.lanes();
        let lane_height = 31.;
        let height = lane_height * lanes.len() as f32;
        let mut labels = div()
            .relative()
            .w(px(LABEL))
            .h(px(height + 28.))
            .flex_none();
        let mut grid = div()
            .relative()
            .flex_1()
            .min_w_0()
            .h(px(height + 28.))
            .overflow_hidden();
        let plot_width = self.plot_width();
        let fallbacks = font_fallbacks_for(locale());
        let axis_style = TextStyle {
            font_family: mono_font().into(),
            font_features: tabular(),
            font_fallbacks: fallbacks.clone(),
            ..TextStyle::default()
        };
        let text_style = TextStyle {
            font_fallbacks: fallbacks,
            ..TextStyle::default()
        };
        let ticks = if self.last > self.first { 4 } else { 0 };
        let rightmost_label = plot_width
            - EDGE_PAD
            - text_width(
                w,
                &axis_style,
                AXIS_TEXT_SIZE,
                &short_elapsed(self.last - self.origin),
            );
        let mut previous_label_end = 0.;
        for tick in 0..=ticks {
            let delta = (((self.last - self.first) as i128 * tick) / 4) as i64;
            let x = self.x(self.first + delta);
            grid = grid.child(
                div()
                    .absolute()
                    .left(px(x))
                    .top_0()
                    .h(px(height))
                    .w(px(1.))
                    .bg(rgb(GRID)),
            );
            let text = short_elapsed(self.first - self.origin + delta);
            let width = text_width(w, &axis_style, AXIS_TEXT_SIZE, &text);
            let left = if tick == ticks && ticks > 0 {
                rightmost_label
            } else {
                (x - width / 2.).max(EDGE_PAD)
            };
            if left >= previous_label_end
                && left + width <= plot_width - EDGE_PAD
                && (tick == ticks || left + width + LABEL_GAP <= rightmost_label)
            {
                previous_label_end = left + width + LABEL_GAP;
                grid = grid.child(
                    mono(text, AXIS_TEXT_SIZE, MUTED)
                        .absolute()
                        .left(px(left))
                        .top(px(height + 5.)),
                );
            }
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
        let mut seen = std::collections::BTreeMap::new();
        for (lane, Lane { name, items }) in lanes.into_iter().enumerate() {
            // Concurrent intervals share a kind but occupy distinct tracks.
            let ordinal = seen.entry(name).or_insert(0);
            *ordinal += 1;
            let label = if *ordinal > 1 {
                format!("{name} {ordinal}")
            } else {
                name.to_owned()
            };
            let top = lane as f32 * lane_height;
            labels = labels.child(
                txt(label, 11.5, SUB)
                    .w(px(LABEL - 4.))
                    .truncate()
                    .absolute()
                    .left_0()
                    .top(px(top + 7.)),
            );
            grid = grid.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(top + lane_height - 1.))
                    .h(px(1.))
                    .bg(rgb(GRID)),
            );
            let point_labels = point_labels(&items, plot_width, |name| {
                text_width(w, &text_style, POINT_TEXT_SIZE, name)
            });
            for (item, label) in items.into_iter().zip(point_labels) {
                let LaneItem {
                    step,
                    index,
                    bounds,
                    is_point,
                } = item;
                let width = bounds.end - bounds.start;
                let active = board.inspected_step.as_ref() == Some(&step.id);
                let id = step.id.clone();
                let description = step.inspection(self.origin);
                let focus = w
                    .use_keyed_state(("detail-timeline-focus", index), c, |_, c| c.focus_handle())
                    .read(c)
                    .clone();
                if w.last_input_was_keyboard() && focus.is_focused(w) {
                    focused_step = Some(description.clone());
                }
                let color = step_color(step.phase);
                let bar = raw_control(
                    format!("timeline-{index}"),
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
                .left(px(bounds.start))
                .top(px(top + if is_point { 10. } else { 5. }))
                .w(px(width))
                .h(px(if is_point { POINT_SIZE } else { 20. }))
                .gap_0()
                .justify_start()
                .overflow_hidden()
                .rounded(px(if is_point { POINT_SIZE / 2. } else { 4. }))
                .bg(rgb(color))
                .border_1()
                .border_color(rgb(if active { TEXT } else { color }))
                .hover(|p| p.border_color(rgb(TEXT)))
                .aria_selected(active)
                .tooltip(tip(description));
                grid = grid.child(if !is_point && width >= 34. {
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
                if let Some(label) = label {
                    grid = grid.child(
                        txt(step.name.to_owned(), POINT_TEXT_SIZE, color)
                            .absolute()
                            .left(px(label.start))
                            .top(px(top + 7.))
                            .w(px(label.end - label.start))
                            .whitespace_nowrap()
                            .overflow_hidden(),
                    );
                }
                if active {
                    grid = grid.child(
                        div()
                            .absolute()
                            .left(px(bounds.start))
                            .top(px(top + lane_height - 3.))
                            .w(px(width))
                            .h(px(2.))
                            .bg(rgb(ACCENT)),
                    );
                }
            }
        }
        card = card.child(
            row()
                .w_full()
                .items_start()
                .gap_0()
                .child(labels)
                .child(grid),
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
    use super::{Chart, EDGE_PAD, LABEL_GAP, Phase, Session, point_labels, steps};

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
        assert!(steps.iter().all(|step| step.phase != Phase::Gap));
        assert_eq!(session.marks.last().unwrap().phase, Phase::Gap);
        assert_eq!(
            steps.iter().map(|s| s.end).collect::<Vec<_>>(),
            [None, None, None, None]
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
        assert_eq!(chart.x(12000), EDGE_PAD + super::POINT_SIZE / 2.);
    }

    #[test]
    fn dense_point_labels_share_space_and_sparse_labels_fit_at_both_edges() {
        const HOUR: i64 = 3_600_000;
        let session = Session {
            marks: [0, 1, 6 * HOUR, 8 * HOUR, 10 * HOUR, 20 * HOUR]
                .into_iter()
                .enumerate()
                .map(|(index, offset)| {
                    mark(
                        HOUR + offset,
                        "",
                        "",
                        if index == 2 {
                            Phase::Inactive
                        } else {
                            Phase::Active
                        },
                    )
                })
                .collect(),
            ..Default::default()
        };
        let all = steps(&session);
        for (viewport, widths, expected_visible) in [
            (323., [38., 55.], 4),
            (323., [41., 62.], 4),
            (766., [41., 72.], 6),
            (1238., [41., 72.], 6),
        ] {
            let chart = Chart::new(&all, None, viewport);
            let lanes = chart.lanes();
            assert_eq!(lanes.len(), 2);
            assert_eq!(lanes.iter().map(|lane| lane.items.len()).sum::<usize>(), 6);
            let mut visible = 0;
            for lane in lanes {
                let labels = point_labels(&lane.items, chart.plot_width(), |name| {
                    if name == Phase::Inactive.label() {
                        widths[1]
                    } else {
                        widths[0]
                    }
                });
                let mut last_label_right = EDGE_PAD - LABEL_GAP;
                for (item, label) in lane.items.iter().zip(labels) {
                    let center = (item.bounds.start + item.bounds.end) / 2.;
                    assert!((center - chart.x(item.step.start)).abs() < 0.001);
                    assert!(item.bounds.start >= EDGE_PAD);
                    assert!(item.bounds.end <= chart.plot_width() - EDGE_PAD);
                    if let Some(label) = label {
                        assert!(label.start >= last_label_right + LABEL_GAP);
                        assert!(label.end <= chart.plot_width() - EDGE_PAD);
                        for marker in &lane.items {
                            assert!(
                                label.end + LABEL_GAP <= marker.bounds.start
                                    || label.start >= marker.bounds.end + LABEL_GAP
                            );
                        }
                        last_label_right = label.end;
                        visible += 1;
                    }
                }
            }
            assert_eq!(
                visible, expected_visible,
                "viewport {viewport}, widths {widths:?}"
            );
        }
    }

    #[test]
    fn point_labels_avoid_spans_and_use_the_free_side_at_the_edge() {
        let session = Session {
            marks: vec![
                mark(1000, "a", "", Phase::Active),
                mark(7000, "a", "", Phase::Completed),
                mark(8000, "a", "", Phase::Inactive),
            ],
            ..Default::default()
        };
        let all = steps(&session);
        let chart = Chart::new(&all, None, 323.);
        let lanes = chart.lanes();
        assert_eq!(lanes.len(), 2);
        let lane = &lanes[0].items;
        assert_eq!(lane.len(), 2);
        assert!(!lane[0].is_point);
        let labels = point_labels(lane, chart.plot_width(), |_| 18.);
        let label = labels[1].as_ref().unwrap();
        assert!(label.start >= lane[0].bounds.end + LABEL_GAP);
        assert!(label.end <= lane[1].bounds.start - LABEL_GAP);
        assert_eq!(
            point_labels(lane, chart.plot_width(), |_| 30.),
            [None, None]
        );
    }
}
