//! Project bounded, disjoint pages of a filtered category report. The time axis
//! spans the entire report and every page uses the same vertical scale.
use super::*;
use aitm::usage::dashboard::{CategoryGrid, Group, Key};
use chrono::DateTime;

const COLORS: [u32; 6] = [ACCENT, 0xf1ac72, 0xafa1fe, 0x72bbff, 0xee8eac, 0xb4d879];

pub(crate) fn lane_color(grid: &CategoryGrid, page: usize, row: usize) -> Option<(usize, u32)> {
    let page = page.min(grid.series.len().saturating_sub(1) / COLORS.len());
    let start = page * COLORS.len();
    grid.series[start..]
        .iter()
        .take(COLORS.len())
        .position(|item| item.row_index == row)
        .map(|i| (start + i + 1, COLORS[i]))
}

fn axis_name(group: Group) -> &'static str {
    match group {
        Group::Agent => tr(Msg::UsageScreenAgents),
        Group::Provider => tr(Msg::UsageToolbarProvider),
        Group::ClientModel => tr(Msg::UsageToolbarAgentModel),
        _ => tr(Msg::CommonModel),
    }
}

fn name(key: &Key) -> String {
    if let Key::Agent(client) = key
        && let Some(label) = aitm::monitor_clients::source(client)
    {
        return if label.eq_ignore_ascii_case(client) {
            label.to_owned()
        } else {
            format!("{label} · {client}")
        };
    }
    key.label()
}

// Keep both the family and the distinguishing version/provider suffix.
// The original, complete identity remains the hover text and accessible name.
fn short_name(name: &str, width: f32, w: &Window) -> String {
    let fits = |s: &str| {
        let style = w.text_style();
        let measured = w
            .text_system()
            .layout_line(s, px(11.5), &[style.to_run(s.len())], None);
        measured.width <= px(width)
    };
    if fits(name) {
        return name.to_owned();
    }
    let chars: Vec<_> = name.chars().collect();
    let shortened = |count: usize| {
        let left = count * 2 / 5;
        let right = count - left;
        chars[..left]
            .iter()
            .chain([&'…'])
            .chain(chars[chars.len() - right..].iter())
            .collect::<String>()
    };
    let (mut lo, mut hi) = (0, chars.len());
    while lo + 1 < hi {
        let mid = (lo + hi) / 2;
        if fits(&shortened(mid)) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    shortened(lo)
}

fn interval_label(interval: Interval, short: bool) -> String {
    let date = |d: chrono::NaiveDate| {
        d.format(if short { "%m-%d" } else { "%Y-%m-%d" })
            .to_string()
    };
    if let Some(h) = interval.hour {
        if short {
            format!("{h:02}:00")
        } else {
            format!("{} {h:02}:00", date(interval.start))
        }
    } else if interval.start != interval.end {
        format!("{} – {}", date(interval.start), date(interval.end))
    } else {
        date(interval.start)
    }
}

fn layout(
    grid: &CategoryGrid,
    page: &[aitm::usage::dashboard::CategorySeries],
    instant: DateTime<Utc>,
) -> Grid {
    let local = instant.with_timezone(&grid.timezone);
    let today = local.date_naive();
    let current = grid.intervals.iter().position(|i| {
        (i.start..=i.end).contains(&today) && i.hour.is_none_or(|h| u32::from(h) == local.hour())
    });
    let columns = grid.intervals.len().max(1) as u16;
    let rows = page.len().max(1) as u8;
    let front = current
        .map(|i| i as u16)
        .or_else(|| {
            page.iter()
                .filter_map(|s| s.cells.last().map(|cell| cell.column))
                .max()
        })
        .unwrap_or(columns - 1);
    Grid::for_axes(columns, rows, front, rows - 1, current.is_some())
}

fn reading(metric: SkylineMetric, values: &Metrics) -> String {
    let Some(v) = metric.read(values) else {
        return "—".into();
    };
    let mut value = if metric == SkylineMetric::Tokens {
        exact_tokens(v as u64)
    } else {
        metric.format_value(v)
    };
    if metric == SkylineMetric::Cost {
        if values.unpriced + values.partial > 0 {
            value.push_str(&format!(" · {}", tr(Msg::UsageChartsPartial)));
        } else if values.stale > 0 {
            value.push_str(&format!(" · {}", tr(Msg::UsageChartsCached)));
        }
    }
    value
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_categories(
    state: &mut SkylineState,
    grid: &CategoryGrid,
    page: usize,
    revision: i64,
    width: f32,
    reduced: bool,
    w: &Window,
    c: &Context<Board>,
) -> Div {
    let now = Instant::now();
    let instant = Utc::now();
    state.tick(instant, grid.timezone, now, reduced, w, c);
    let metric = state.metric;
    let n = grid.series.len();
    let page = page.min(n.saturating_sub(1) / COLORS.len());
    let start = page * COLORS.len();
    let end = (start + COLORS.len()).min(n);
    let series = &grid.series[start..end];
    let layout = layout(grid, series, instant);
    let peak = grid.maxima[metric as usize];
    let mut hash = KeyHasher::default();
    hash.push_u64(revision as u64);
    hash.push_u64(grid.group as u64);
    hash.push_u64(metric as u64);
    hash.push_u64(start as u64);
    hash.push_u64(layout.day.into());
    hash.push_u64(peak.to_bits());
    let mut targets = Vec::new();
    let mut bars = BTreeMap::new();
    let mut values = Vec::new();
    let mut shown: Option<f64> = None;
    let mut unplaced: Option<f64> = None;
    let mut omitted = 0;
    let mut partial = false;
    let mut unavailable = 0;
    let mut observed = 0;
    let mut zero = 0;
    for (i, item) in series.iter().enumerate() {
        hash.push_str(&item.row.key.label());
        omitted += item.unplaced_records;
        if let Some(value) = metric.read(&item.unplaced) {
            *unplaced.get_or_insert(0.) += value;
        }
        for cell in &item.cells {
            observed += 1;
            hash.push_u64(cell.column.into());
            let Some(value) = metric.read(&cell.values) else {
                unavailable += 1;
                continue;
            };
            hash.push_u64(value.to_bits());
            *shown.get_or_insert(0.) += value;
            partial |=
                metric == SkylineMetric::Cost && cell.values.unpriced + cell.values.partial > 0;
            if value == 0. {
                zero += 1;
                continue;
            }
            let index = targets.len();
            targets.push(Target::Category(
                item.row_index,
                grid.intervals[cell.column as usize],
            ));
            values.push((i, cell));
            let lane = layout.rows - 1 - i as u8;
            bars.insert(
                layout.slot(cell.column, lane),
                DrawBar {
                    cell_index: index,
                    day_index: cell.column,
                    hour: lane,
                    height: bar_height(value, peak),
                    color: COLORS[i],
                    mixed: false,
                    is_peak: value == peak,
                },
            );
        }
    }
    let key = hash.finish();
    state.change_scene(key);
    let budget = crate::charts::morph::budget_for_width(width);
    let bounds = state.canvas_bounds.get();
    let sw = f32::from(bounds.size.width).max(360.);
    let sh = f32::from(bounds.size.height).max(220.);
    state.morph.sync(
        SkylineView::Categories(metric, grid.group),
        key,
        |out| {
            let camera = layout.fitted(&state.camera, sw, sh);
            for bar in bars.values() {
                let (x, z) = layout.center(bar.day_index, bar.hour);
                let ((sx, sy), _) = camera.project_local(Vec3::new(x, bar.height, z), sw, sh);
                out.push(MorphSample::new(
                    sx / sw,
                    sy / sh,
                    1.8,
                    bar.color,
                    0.94,
                    bar.cell_index as u32,
                ));
            }
        },
        budget,
        now,
        reduced,
    );
    let frame = state.morph.frame(now, reduced);
    if frame.needs_frame {
        w.request_animation_frame();
    }
    let heading = axis_name(grid.group);
    let mut top = row()
        .gap(px(6.))
        .flex_none()
        .flex_wrap()
        .child(txt(heading, 12., TEXT).font_weight(FontWeight::SEMIBOLD))
        .child(txt(tr(Msg::ChartsSeriesKey), 11., SUB))
        .child(mono(
            if n == 0 {
                "0".into()
            } else {
                format!("{}–{end} / {n}", start + 1)
            },
            11.,
            SUB,
        ));
    if page > 0 {
        top = top.child(chart_pill(
            "series-previous",
            tr(Msg::CommonPrevious),
            false,
            c,
            move |b, _, _| b.usage_plot_page(page - 1),
        ));
    }
    if end < n {
        top = top.child(chart_pill(
            "series-next",
            tr(Msg::CommonNext),
            false,
            c,
            move |b, _, _| b.usage_plot_page(page + 1),
        ));
    }
    let compact = w.viewport_size().height < px(650.) && width >= 760.;
    let camera = || camera_controls(state, layout, tr(Msg::ChartsSeriesSide), c);
    if compact {
        top = top.child(div().flex_1()).child(camera());
    }
    top = metric_controls(top.child(div().flex_1()), state, c);
    let hourly = grid.intervals.first().is_some_and(|i| i.hour.is_some());
    let front_interval = grid.intervals.get(layout.day as usize).copied();
    let front = front_interval.map_or_else(|| "—".into(), |i| interval_label(i, true));
    let range = front_interval.map_or_else(
        || "—".into(),
        |end| {
            let first = grid.intervals[((layout.day + 1) % layout.days) as usize];
            if hourly {
                Grid::hour_range(end.hour.unwrap())
            } else {
                format!(
                    "{} → {}",
                    first.start.format("%m-%d"),
                    end.end.format("%m-%d")
                )
            }
        },
    );
    let guides = Axes3D {
        min: Vec3::new(-layout.x, 0., -layout.z),
        max: Vec3::new(layout.x, MAX_BAR_HEIGHT, layout.z),
        labels: [
            (
                if hourly {
                    copy::skyline_hour_axis()
                } else {
                    copy::skyline_date_axis()
                },
                range,
            ),
            (
                metric.label(),
                if shown.is_some() {
                    format!(
                        "{} – {}",
                        metric.format_value(0.),
                        metric.format_value(peak)
                    )
                } else {
                    "—".into()
                },
            ),
            (
                heading,
                if n == 0 {
                    "—".into()
                } else {
                    format!("#{end} → #{}", start + 1)
                },
            ),
        ],
    };
    let empty = if observed == 0 {
        Some(tr(Msg::UsageTrendNoRecords))
    } else if shown.is_none() {
        Some(copy::cell_metric_unavailable())
    } else if bars.is_empty() {
        Some(tr(Msg::UsageTrendObservedZero))
    } else {
        None
    };
    let stage = Scene {
        layout,
        bar_lookup: bars,
        targets,
        guides,
        front,
        timezone: grid.timezone.name().into(),
        title: heading,
        empty,
    }
    .render(state, frame, c);
    let mut caption = if let Some(&(idx, cell)) = state.hovered.and_then(|i| values.get(i)) {
        format!(
            "#{}  {}  ·  {}  ·  {} {}  ·  {}",
            start + idx + 1,
            name(&series[idx].row.key),
            interval_label(grid.intervals[cell.column as usize], false),
            metric.label(),
            reading(metric, &cell.values),
            copy::click_to_drilldown()
        )
    } else {
        let mut label = format!(
            "{}  {} {}",
            tr(Msg::ChartsSeriesVisible),
            metric.label(),
            shown.map_or_else(
                || "—".into(),
                |v| if metric == SkylineMetric::Tokens {
                    exact_tokens(v as u64)
                } else {
                    metric.format_value(v)
                }
            )
        );
        if partial {
            label.push_str(&format!(" · {}", tr(Msg::UsageChartsPartial)));
        }
        if zero > 0 {
            label.push_str(&format!(" · {} {zero}", tr(Msg::UsageTrendObservedZero)));
        }
        if unavailable > 0 {
            label.push_str(&format!(
                " · {} {unavailable}",
                copy::cell_metric_unavailable()
            ));
        }
        label
    };
    if omitted > 0 {
        caption.push_str(&format!(
            "  ·  {} {omitted} ({})",
            tr(Msg::ChartsSeriesUnplaced),
            unplaced.map_or_else(|| "—".into(), |v| metric.format_value(v))
        ));
    }
    let columns = if compact { 1 } else { 2 };
    let mut legend = col().flex_none().gap(px(4.));
    for (line, chunk) in series.chunks(columns).enumerate() {
        let mut entry = row().w_full().gap(px(6.));
        for (col, item) in chunk.iter().enumerate() {
            let i = line * columns + col;
            let series_id = start + i + 1;
            let title = name(&item.row.key);
            let total = reading(metric, &item.row.values);
            let key_width = if compact {
                (width * 0.39).min(340.)
            } else {
                (width - 34.) / chunk.len() as f32
            };
            let display = short_name(
                &title,
                key_width - 68. - 7.2 * total.chars().count() as f32,
                w,
            );
            let tip_text = format!(
                "#{series_id} · {title} · {} {total} · {}",
                metric.label(),
                tr(Msg::UsageChartsJumpToTable)
            );
            let row_index = item.row_index;
            let highlighted = state
                .hovered
                .and_then(|idx| values.get(idx))
                .is_some_and(|v| v.0 == i);
            entry = entry.child(
                control(
                    format!("series-key-{i}"),
                    tip_text.clone(),
                    highlighted,
                    c,
                    move |b, w, c| b.reveal_category(row_index, w, c),
                )
                .debug_selector(move || format!("series-key-{i}"))
                .tooltip(tip(tip_text))
                .flex_1()
                .min_w_0()
                .px(px(7.))
                .h(px(25.))
                .gap(px(6.))
                .child(dot(COLORS[i]))
                .child(mono(format!("#{series_id}"), 10.5, COLORS[i]))
                .child(txt(display, 11.5, TEXT).flex_1().min_w_0().truncate())
                .child(mono(total, 11., SUB)),
            );
        }
        legend = legend.child(entry);
    }
    if let Some(first) = grid.intervals.first()
        && first.start != first.end
    {
        let count = ((first.end - first.start).num_days() + 1).to_string();
        caption.push_str("  ·  ");
        caption.push_str(&crate::i18n::fmt(
            Msg::ChartsSeriesBins,
            &[("count", &count)],
        ));
    }
    let caption = txt(caption, 11.5, TEXT)
        .whitespace_normal()
        .min_w_0()
        .min_h(px(32.));
    let hint = txt(tr(Msg::ChartsSeriesHint), 10.5, SUB).whitespace_normal();

    let card = col()
        .flex_grow_1()
        .flex_shrink_0()
        .px(px(14.))
        .py(px(9.))
        .gap(px(7.))
        .child(top);
    if compact {
        let key = col()
            .flex_none()
            .w(px((width * 0.39).min(340.)))
            .gap(px(5.))
            .child(caption)
            .child(legend)
            .child(hint);
        return card.child(
            row()
                .items_stretch()
                .gap(px(10.))
                .flex_1()
                .child(col().flex_1().min_w_0().child(stage))
                .child(key),
        );
    }
    card.child(camera())
        .child(stage)
        .child(caption)
        .child(legend)
        .child(hint)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aitm::usage::{
        dashboard::{Index, Period, Query},
        events::Record,
    };
    use chrono::Days;

    #[core::prelude::v1::test]
    fn nearest_category_interval_tracks_local_midnight_or_latest_observation() {
        let instant = DateTime::parse_from_rfc3339("2026-10-31T15:07:00Z")
            .unwrap()
            .to_utc();
        let today = instant.with_timezone(&chrono_tz::Asia::Seoul).date_naive();
        let index = Index::new(
            (0..6)
                .map(|i| Record {
                    at: Some(instant.timestamp_millis()),
                    model: format!("m{i}"),
                    provider: "shared".into(),
                    client: "codex".into(),
                    input: 1,
                    ..Default::default()
                })
                .collect(),
            chrono_tz::Asia::Seoul,
        );
        for (period, now, front) in [
            (Period::Today, instant, 0),
            (Period::Today, instant + chrono::Duration::hours(23), 23),
            (Period::Week, instant, 6),
            (
                Period::Custom(today - Days::new(2), today + Days::new(2)),
                instant + chrono::Duration::days(10),
                2,
            ),
        ] {
            let q = Query {
                period,
                group: Group::Model,
                ..Default::default()
            };
            let data = index.category_grid(&q, today, &index.report(&q, today));
            let grid = layout(&data, &data.series, now);
            assert_eq!(grid.day, front);
            assert_eq!(grid.slot(front, 5), (grid.days - 1, 5));
            let pose = SkylineState::default().camera;
            let depth = |col, lane| {
                let (x, z) = grid.center(col, lane);
                pose.project_local(Vec3::new(x, 0., z), 600., 320.).1
            };
            let near = depth(front, 5);
            for col in 0..grid.days {
                for lane in 0..grid.rows {
                    if (col, lane) != (front, 5) {
                        assert!(depth(col, lane) > near);
                    }
                }
            }
            assert!(
                (2. * grid.x / f32::from(grid.days) - 2. * grid.z / f32::from(grid.rows)).abs()
                    < 1e-6
            );
        }
    }
}
