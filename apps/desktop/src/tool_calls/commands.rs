use super::*;
use aitm::tool_calls::commands::{CommandCoverage, CommandMetrics, CommandRow};

const CALLS_W: f32 = 74.;
const CHANGE_W: f32 = 87.;
const TOTAL_W: f32 = 104.;
const MEAN_W: f32 = 104.;
const TIMED_W: f32 = 76.;
const FAILED_W: f32 = 74.;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Sort {
    #[default]
    Calls,
    Change,
    Elapsed,
    MeanElapsed,
    Failed,
}

impl Sort {
    fn compare(self, a: &CommandRow, b: &CommandRow) -> std::cmp::Ordering {
        match self {
            Self::Calls => {
                (b.current.calls, b.previous.calls).cmp(&(a.current.calls, a.previous.calls))
            }
            Self::Change => b
                .current
                .calls
                .abs_diff(b.previous.calls)
                .cmp(&a.current.calls.abs_diff(a.previous.calls))
                .then_with(|| b.current.calls.cmp(&a.current.calls)),
            Self::Elapsed => (b.current.total_elapsed_ms, b.previous.total_elapsed_ms)
                .cmp(&(a.current.total_elapsed_ms, a.previous.total_elapsed_ms)),
            Self::MeanElapsed => (b.current.mean_elapsed_ms, b.previous.mean_elapsed_ms)
                .cmp(&(a.current.mean_elapsed_ms, a.previous.mean_elapsed_ms)),
            Self::Failed => {
                (b.current.failed, b.previous.failed).cmp(&(a.current.failed, a.previous.failed))
            }
        }
        .then_with(|| a.name.cmp(&b.name))
    }
}

fn fraction(count: u64, total: u64) -> String {
    format!("{}/{}", exact_tokens(count), exact_tokens(total))
}

fn change_text(cmd: &CommandRow) -> String {
    let difference = exact_tokens(cmd.current.calls.abs_diff(cmd.previous.calls));
    match cmd.current.calls.cmp(&cmd.previous.calls) {
        std::cmp::Ordering::Less => format!("−{difference}"),
        std::cmp::Ordering::Equal => "0".into(),
        std::cmp::Ordering::Greater => format!("+{difference}"),
    }
}

fn coverage_text(coverage: &CommandCoverage, loc: Locale) -> String {
    let count = fraction(coverage.identified_calls, coverage.shell_calls);
    fmt_for(
        loc,
        Msg::ToolCallsCommandsIdentifiedCalls,
        &[("count", &count)],
    )
}

fn metric_cell(
    cmd: &CommandRow,
    compare: bool,
    width: f32,
    display: impl Fn(&CommandMetrics) -> String,
) -> Div {
    col()
        .w(px(width))
        .flex_none()
        .child(mono(display(&cmd.current), 11., TEXT).truncate())
        .when(compare, |cell| {
            cell.child(mono(display(&cmd.previous), 10.5, SUB).truncate())
        })
}

fn heading_cell(label: &'static str, width: f32) -> Div {
    txt(label, 11., MUTED)
        .font_weight(FontWeight::SEMIBOLD)
        .w(px(width))
        .flex_none()
        .truncate()
}

impl GlobalState {
    // Commands are an allowlist, so indexing once on response/sort/filter
    // changes is cheap. Scrolling never sorts or clones the aggregate rows.
    pub(super) fn index_commands(&mut self) {
        self.command_rows.clear();
        let Some(stats) = self.stats.as_ref().and_then(|s| s.commands.as_ref()) else {
            return;
        };
        let comparing = stats.previous.is_some();
        let sort = if !comparing && self.command_sort == Sort::Change {
            Sort::Calls
        } else {
            self.command_sort
        };
        self.command_rows.extend((0..stats.rows.len()).filter(|&i| {
            let row = &stats.rows[i];
            !self.command_failures_only
                || row.current.failed > 0
                || (comparing && row.previous.failed > 0)
        }));
        self.command_rows
            .sort_unstable_by(|&i, &j| sort.compare(&stats.rows[i], &stats.rows[j]));
    }
}

impl Board {
    pub(super) fn command_stats_pane(&self, pad_x: f32, loc: Locale, c: &Context<Self>) -> Div {
        let state = &self.tool_calls.global;
        let search = self.tool_calls_search.read(c).value().to_string();
        let query = state.stats_query(&search);
        let current_scope = state.loaded_command_query.as_ref() == Some(&query);
        let stats = state
            .stats
            .as_ref()
            .and_then(|s| s.commands.as_ref())
            .filter(|_| current_scope);

        let Some(stats) = stats else {
            let message = if state.error.is_some() {
                tr_for(loc, Msg::ToolCallsCommandsLoadFailed)
            } else if current_scope {
                tr_for(loc, Msg::ToolCallsCommandsUpgradeCollector)
            } else {
                tr_for(loc, Msg::ToolCallsCommandsLoading)
            };
            return col()
                .px(px(pad_x))
                .py(px(12.))
                .child(txt(message, 12., MUTED));
        };

        let comparing = stats.previous.is_some();
        let coverage_open = state.show_command_coverage;
        let failures_only = state.command_failures_only;
        let mut coverage = row()
            .px(px(pad_x))
            .py(px(4.))
            .min_h(px(28.))
            .flex_none()
            .flex_wrap()
            .gap(px(7.))
            .child(txt(coverage_text(&stats.current, loc), 11.5, TEXT_SOFT))
            .child(txt(
                if let Some(prior) = &stats.previous {
                    format!(
                        "{} · {} {}",
                        tr_for(loc, Msg::ToolCallsCommandsCurrentOnTop),
                        tr_for(loc, Msg::ToolCallsCommandsPriorPeriod),
                        fraction(prior.identified_calls, prior.shell_calls),
                    )
                } else {
                    tr_for(loc, Msg::ToolCallsCommandsSelectPeriodCompare).to_owned()
                },
                11.,
                SUB,
            ))
            .child(div().flex_1())
            .child(
                button(
                    "tc-command-failures-only",
                    tr_for(loc, Msg::ToolCallsCommandsFailuresOnly),
                    failures_only,
                    c,
                    |b, _, _| {
                        b.tool_calls.global.command_failures_only =
                            !b.tool_calls.global.command_failures_only;
                        b.tool_calls.global.index_commands();
                        b.tool_calls.global.stats_scroll[StatsTab::Command as usize]
                            .set_offset(Point::default());
                    },
                )
                .aria_toggled(if failures_only {
                    Toggled::True
                } else {
                    Toggled::False
                })
                .h(px(20.))
                .px(px(7.))
                .text_size(px(11.)),
            )
            .child(
                button(
                    "tc-command-coverage",
                    tr_for(loc, Msg::ToolCallsCommandsCoverage),
                    coverage_open,
                    c,
                    |b, _, _| {
                        b.tool_calls.global.show_command_coverage =
                            !b.tool_calls.global.show_command_coverage;
                    },
                )
                .aria_selected(coverage_open)
                .h(px(20.))
                .px(px(7.))
                .text_size(px(11.)),
            );

        coverage = coverage.child(
            txt(tr(Msg::ToolCallsCommandOutcomeNote), 11., SUB)
                .w_full()
                .whitespace_normal(),
        );
        let mut body = col().w_full();
        if coverage_open {
            let detail = |message: &str| txt(message.to_owned(), 11., SUB).whitespace_normal();
            body = body.child(
                col()
                    .px(px(pad_x))
                    .py(px(7.))
                    .gap(px(4.))
                    .bg(rgb(SURFACE_DIM))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(detail(tr_for(loc, Msg::ToolCallsCommandsLeadingCmdNote)))
                    .child(detail(tr_for(loc, Msg::ToolCallsCommandsSourcesNote)))
                    .child(detail(tr_for(loc, Msg::ToolCallsCommandsElapsedNote))),
            );
        }
        let excluded = [
            (
                stats.undated_calls,
                if comparing {
                    tr_for(loc, Msg::ToolCallsCommandsUndatedExcluded)
                } else {
                    tr_for(loc, Msg::ToolCallsCommandsUndatedIncluded)
                },
            ),
            (
                stats.future_calls,
                tr_for(loc, Msg::ToolCallsCommandsFutureExcluded),
            ),
        ];
        let date_notes = excluded
            .into_iter()
            .filter(|(count, _)| *count > 0)
            .map(|(count, label)| format!("{label} ({})", exact_tokens(count)))
            .collect::<Vec<_>>();
        if !date_notes.is_empty() {
            coverage = coverage.child(
                txt(date_notes.join(" · "), 11., SUB)
                    .w_full()
                    .whitespace_normal(),
            );
        }
        let rows = &state.command_rows;
        if rows.is_empty() {
            let message = if failures_only {
                tr_for(loc, Msg::ToolCallsCommandsNoFailedCmds)
            } else if stats.current.shell_calls
                + stats.previous.as_ref().map_or(0, |prior| prior.shell_calls)
                == 0
            {
                tr_for(loc, Msg::ToolCallsCommandsNoShellCalls)
            } else {
                tr_for(loc, Msg::ToolCallsCommandsDetailsUnavailable)
            };
            return col()
                .min_h_0()
                .flex_1()
                .child(coverage)
                .child(tool_calls_scroll(
                    "tool-calls-command-scroll",
                    body.child(
                        div()
                            .px(px(pad_x))
                            .py(px(12.))
                            .child(txt(message, 12., MUTED).whitespace_normal()),
                    ),
                ));
        }

        let sort = if !comparing && state.command_sort == Sort::Change {
            Sort::Calls
        } else {
            state.command_sort
        };
        let sort_heading = |id: &'static str, label: &str, width, order| {
            let active = sort == order;
            let label = if active {
                format!("{label} ↓")
            } else {
                label.to_owned()
            };
            button(id, label, active, c, move |b, _, _| {
                b.tool_calls.global.command_sort = order;
                b.tool_calls.global.index_commands();
                b.tool_calls.global.stats_scroll[StatsTab::Command as usize]
                    .set_offset(Point::default());
            })
            .aria_selected(active)
            .h(px(21.))
            .w(px(width))
            .flex_none()
            .overflow_hidden()
            .px(px(4.))
            .text_size(px(11.))
            .justify_start()
        };
        let header = table_heading()
            .px(px(pad_x))
            .gap(px(7.))
            .child(
                txt(tr_for(loc, Msg::ToolCallsCommand), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_1()
                    .min_w_0(),
            )
            .child(sort_heading(
                "tc-command-sort-calls",
                tr_for(loc, Msg::DetailTimelineCalls),
                CALLS_W,
                Sort::Calls,
            ))
            .when(comparing, |header| {
                header.child(sort_heading(
                    "tc-command-sort-change",
                    tr_for(loc, Msg::ToolCallsCommandsCallChange),
                    CHANGE_W,
                    Sort::Change,
                ))
            })
            .child(sort_heading(
                "tc-command-sort-total",
                tr_for(loc, Msg::ToolCallsCommandsTotalElapsed),
                TOTAL_W,
                Sort::Elapsed,
            ))
            .child(sort_heading(
                "tc-command-sort-mean",
                tr_for(loc, Msg::ToolCallsCommandsMeanElapsed),
                MEAN_W,
                Sort::MeanElapsed,
            ))
            .child(heading_cell(
                tr_for(loc, Msg::ToolCallsCommandsTimed),
                TIMED_W,
            ))
            .child(sort_heading(
                "tc-command-sort-failed",
                tr_for(loc, Msg::CommonFailed),
                FAILED_W,
                Sort::Failed,
            ));

        let height = if comparing { 42. } else { 31. };
        body = body.child(virtual_rows::rows(
            c,
            0..rows.len(),
            move |i| i as f32 * height,
            move |b, range, c| {
                let mut body = col().w_full();
                let state = &b.tool_calls.global;
                let Some(stats) = state.stats.as_ref().and_then(|s| s.commands.as_ref()) else {
                    return body;
                };
                for &i in &state.command_rows[range] {
                    let cmd = &stats.rows[i];
                    let name = cmd.name.clone();
                    let previous = cmd.current.calls == 0
                        || (state.command_failures_only
                            && cmd.current.failed == 0
                            && cmd.previous.failed > 0);
                    body = body.child(
                        row()
                            .px(px(pad_x))
                            .py(px(4.))
                            .gap(px(7.))
                            .h(px(height))
                            .flex_none()
                            .border_b_1()
                            .border_color(rgb(BORDER_SUBTLE))
                            .child(
                                raw_control(
                                    format!("tc-command-{name}"),
                                    name.clone(),
                                    false,
                                    c,
                                    move |b, w, c| {
                                        b.tool_calls.global.select_command(&name, previous);
                                        b.root.focus(w, c);
                                    },
                                )
                                .flex_1()
                                .min_w_0()
                                .h(px(22.))
                                .border_color(gpui::transparent_black())
                                .bg(gpui::transparent_black())
                                .hover(|s| s.bg(rgb(HOVER)))
                                .child(
                                    mono(cmd.name.clone(), 12., ACCENT)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate(),
                                ),
                            )
                            .child(metric_cell(cmd, comparing, CALLS_W, |m| {
                                exact_tokens(m.calls)
                            }))
                            .when(comparing, |line| {
                                line.child(
                                    mono(change_text(cmd), 11., TEXT_SOFT)
                                        .w(px(CHANGE_W))
                                        .flex_none()
                                        .truncate(),
                                )
                            })
                            .child(metric_cell(cmd, comparing, TOTAL_W, |m| {
                                format_duration_ms(m.total_elapsed_ms)
                            }))
                            .child(metric_cell(cmd, comparing, MEAN_W, |m| {
                                format_duration_ms(m.mean_elapsed_ms)
                            }))
                            .child(metric_cell(cmd, comparing, TIMED_W, |m| {
                                if m.calls == 0 {
                                    "—".into()
                                } else {
                                    fraction(m.timed, m.calls)
                                }
                            }))
                            .child(metric_cell(cmd, comparing, FAILED_W, |m| {
                                if m.known_outcomes == 0 {
                                    "—".into()
                                } else {
                                    fraction(m.failed, m.known_outcomes)
                                }
                            })),
                    );
                }
                body
            },
        ));
        col()
            .min_h_0()
            .flex_1()
            .child(coverage)
            .child(header)
            .child(
                tool_calls_scroll("tool-calls-command-scroll", body)
                    .track_scroll(&state.stats_scroll[StatsTab::Command as usize]),
            )
    }
}
