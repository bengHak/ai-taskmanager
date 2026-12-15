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
    format!(
        "{count} {}",
        loc.pick("셸 호출 식별", "shell calls identified")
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
                loc.pick(
                    "명령어 통계를 불러오지 못했습니다.",
                    "Could not load command statistics.",
                )
            } else if current_scope {
                loc.pick(
                    "명령어 통계를 보려면 수집기를 업데이트하거나 재시작하세요.",
                    "Update or restart the collector to show command statistics.",
                )
            } else {
                loc.pick("명령어 통계를 불러오는 중…", "Loading command statistics…")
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
                        loc.pick("현재 기간 위", "Current period on top"),
                        loc.pick("직전 기간", "Prior period"),
                        fraction(prior.identified_calls, prior.shell_calls),
                    )
                } else {
                    loc.pick(
                        "기간을 선택하면 직전 기간과 비교합니다.",
                        "Select a period to compare with the preceding period.",
                    )
                    .to_owned()
                },
                11.,
                SUB,
            ))
            .child(div().flex_1())
            .child(
                button(
                    "tc-command-failures-only",
                    loc.pick("실패만", "Failures only"),
                    failures_only,
                    c,
                    |b, _, _| {
                        b.tool_calls.global.command_failures_only =
                            !b.tool_calls.global.command_failures_only;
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
                    loc.pick("수집 범위", "Coverage"),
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
                    .child(detail(loc.pick(
                        "셸 호출마다 첫 명령어를 집계합니다. 안전하게 식별할 수 있는 실행 파일과 하위 명령어만 표시합니다. 다른 도구의 이름은 도구별 탭에서 볼 수 있습니다.",
                        "Each shell call contributes its leading command when the executable can be identified. See By Tool for other tool names.",
                    )))
                    .child(detail(loc.pick(
                        "명령어를 제공하는 기록은 Claude Code 훅·로그, Codex 스트림·로그, OpenCode·Hermes DB, Copilot CLI·Cursor IDE·OpenClaw 로그, Antigravity CLI·IDE DB·로그입니다. Codex의 과거 명령 실행 이벤트는 순차적으로 반영됩니다. 다른 이전 기록은 저장된 요약에 명령어가 있을 때 집계합니다.",
                        "Command inputs can come from Claude Code hooks and logs, Codex streams and logs, OpenCode and Hermes databases, Copilot CLI, Cursor IDE and OpenClaw logs, and Antigravity CLI and IDE databases and logs. Codex command events from earlier logs are indexed in batches. Other earlier calls contribute when their saved command previews are usable.",
                    )))
                    .child(detail(loc.pick(
                        "경과 시간은 툴콜 시작부터 결과까지 관측한 시간입니다. 대기 시간이 포함될 수 있습니다. 측정은 전체 호출 중 시간 표본 수, 실패는 결과를 아는 표본 중 실패 수를 표시합니다.",
                        "Elapsed time covers observed call start to result and can include waiting. Timed shows samples out of calls. Failed shows failures out of known outcomes.",
                    ))),
            );
        }
        let excluded = [
            (
                stats.undated_calls,
                if comparing {
                    loc.pick("시작 시각 없는 호출 제외", "Undated calls excluded")
                } else {
                    loc.pick("시작 시각 없는 호출 포함", "Undated calls included")
                },
            ),
            (
                stats.future_calls,
                loc.pick("미래 호출 제외", "Future-dated calls excluded"),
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
        let mut rows: Vec<_> = stats
            .rows
            .iter()
            .filter(|row| {
                !failures_only || row.current.failed > 0 || (comparing && row.previous.failed > 0)
            })
            .collect();
        if rows.is_empty() {
            let message = if failures_only {
                loc.pick(
                    "선택한 범위에서 실패가 관측된 명령어가 없습니다.",
                    "No commands with observed failures match the selected scope.",
                )
            } else if stats.current.shell_calls
                + stats.previous.as_ref().map_or(0, |prior| prior.shell_calls)
                == 0
            {
                loc.pick(
                    "선택한 범위에 셸 호출 기록이 없습니다.",
                    "No shell calls match the selected scope.",
                )
            } else {
                loc.pick(
                    "이 셸 호출 기록에서 명령어를 식별할 수 없습니다. 도구 이름은 도구별 탭에서 볼 수 있습니다.",
                    "Command details are unavailable for these shell calls. See By Tool for their tool names.",
                )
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
            })
            .aria_selected(active)
            .h(px(21.))
            .w(px(width))
            .flex_none()
            .px(px(4.))
            .text_size(px(11.))
            .justify_start()
        };
        let header = table_heading()
            .px(px(pad_x))
            .gap(px(7.))
            .child(
                txt(loc.pick("명령어", "Command"), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_1()
                    .min_w_0(),
            )
            .child(sort_heading(
                "tc-command-sort-calls",
                loc.pick("호출", "Calls"),
                CALLS_W,
                Sort::Calls,
            ))
            .when(comparing, |header| {
                header.child(sort_heading(
                    "tc-command-sort-change",
                    loc.pick("호출 증감", "Call change"),
                    CHANGE_W,
                    Sort::Change,
                ))
            })
            .child(sort_heading(
                "tc-command-sort-total",
                loc.pick("총 경과", "Total elapsed"),
                TOTAL_W,
                Sort::Elapsed,
            ))
            .child(sort_heading(
                "tc-command-sort-mean",
                loc.pick("평균 경과", "Mean elapsed"),
                MEAN_W,
                Sort::MeanElapsed,
            ))
            .child(heading_cell(loc.pick("측정", "Timed"), TIMED_W))
            .child(sort_heading(
                "tc-command-sort-failed",
                loc.pick("실패", "Failed"),
                FAILED_W,
                Sort::Failed,
            ));

        rows.sort_by(|a, b| sort.compare(a, b));
        for cmd in rows {
            let name = cmd.name.clone();
            let previous = cmd.current.calls == 0;
            body = body.child(
                row()
                    .px(px(pad_x))
                    .py(px(4.))
                    .gap(px(7.))
                    .min_h(px(26.))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(
                        raw_control(
                            format!("tc-command-{name}"),
                            name.clone(),
                            false,
                            c,
                            move |b, _, _| b.tool_calls.global.select_command(&name, previous),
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
        col()
            .min_h_0()
            .flex_1()
            .child(coverage)
            .child(header)
            .child(tool_calls_scroll("tool-calls-command-scroll", body))
    }
}
