//! Chart 2-1: Interactive 3D Usage Skyline (Date × Local Hour × Tokens/Cost/Messages)
//! with pure-Rust isometric/perspective projection, drag orbit, scroll zoom,
//! exact O(N) quadrant painter's order, front-to-back polygon picking,
//! multi-provider tooltip disclosure, and shared 2D ↔ 3D Particle-Morph.
mod category;
mod grid;
use super::{
    KeyHasher,
    axes3d::Axes3D,
    chart_pill, copy,
    kpi_tween::NumberTween,
    morph::{MorphSample, ParticleMorphEngine, paint_static_endpoint_halo, rgba_with_alpha},
    projection3d::{Camera3D, CameraPreset, ProjectionMode, Vec3, point_in_convex_quad, shade_rgb},
};
use crate::i18n::{Msg, tr};
use crate::{Board, provider_icon, style::*};
use aitm::usage::dashboard::{Interval, Metrics, SkylineCell, SkylineGrid, SkylineHorizon};
pub(crate) use category::{lane_color, render_categories};
use chrono::{Timelike, Utc};
use gpui::{prelude::*, *};
use grid::Grid;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    time::Instant,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SkylineMetric {
    #[default]
    Tokens,
    Cost,
    Messages,
}

impl SkylineMetric {
    pub const ALL: [Self; 3] = [Self::Tokens, Self::Cost, Self::Messages];

    pub fn label(self) -> &'static str {
        match self {
            Self::Tokens => copy::metric_tokens(),
            Self::Cost => copy::metric_cost(),
            Self::Messages => copy::metric_messages(),
        }
    }

    pub fn value(self, cell: &SkylineCell) -> Option<f64> {
        self.read(&cell.values)
    }

    fn read(self, values: &Metrics) -> Option<f64> {
        match self {
            Self::Tokens => values.tokens.map(|n| n as f64),
            Self::Cost => values.cost_usd,
            Self::Messages => values.messages.map(|n| n as f64),
        }
        .filter(|v| v.is_finite() && *v >= 0.0)
    }

    pub fn max_in(self, grid: &SkylineGrid) -> f64 {
        match self {
            Self::Tokens => grid.max_tokens as f64,
            Self::Cost => grid.max_cost_usd,
            Self::Messages => grid.max_messages as f64,
        }
    }

    pub fn format_value(self, v: f64) -> String {
        match self {
            Self::Tokens => tokens(v.max(0.0).round() as u64),
            Self::Cost => usd(v),
            Self::Messages => exact_tokens(v.max(0.0).round() as u64),
        }
    }
}

#[derive(Clone, Copy)]
pub struct SkylineHit {
    pub cell_index: usize,
    pub faces: [[(f32, f32); 4]; 3],
}

#[derive(PartialEq, Eq)]
pub(crate) enum SkylineView {
    Hours(SkylineMetric, SkylineHorizon),
    Categories(SkylineMetric, aitm::usage::dashboard::Group),
}

pub struct SkylineState {
    pub horizon: SkylineHorizon,
    pub metric: SkylineMetric,
    pub camera_options: bool,
    pub camera: Camera3D,
    pub last_frame: Instant,
    clock_tick: Option<Task<()>>,
    pub dragging: Option<Point<Pixels>>,
    pub drag_moved: bool,
    drag_origin: Option<Point<Pixels>>,
    scene_key: Option<u64>,
    pub hovered: Option<usize>,
    pub hits: Rc<RefCell<Vec<SkylineHit>>>,
    pub canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub morph: ParticleMorphEngine<SkylineView>,
    pub peak_tween: NumberTween,
    pub total_tween: NumberTween,
}

impl Default for SkylineState {
    fn default() -> Self {
        let mut camera = Camera3D {
            center: Vec3::new(0.0, MAX_BAR_HEIGHT / 2., 0.0),
            distance: 4.1,
            ..Camera3D::default()
        };
        grid::preset(&mut camera, CameraPreset::Iso, false, true);
        Self {
            horizon: SkylineHorizon::Days30,
            metric: SkylineMetric::Tokens,
            camera_options: false,
            camera,
            clock_tick: None,
            last_frame: Instant::now(),
            dragging: None,
            drag_moved: false,
            drag_origin: None,
            scene_key: None,
            hovered: None,
            hits: Rc::new(RefCell::new(Vec::new())),
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            morph: ParticleMorphEngine::default(),
            peak_tween: NumberTween::default(),
            total_tween: NumberTween::default(),
        }
    }
}

pub fn provider_bar_color(provider: Option<&str>) -> u32 {
    provider
        .and_then(|p| {
            provider_icon::resolve_with_provider("", Some(p), None)
                .color()
                .into()
        })
        .unwrap_or(ACCENT)
}

const MAX_BAR_HEIGHT: f32 = 0.94;

fn skyline_axes(
    grid: &SkylineGrid,
    layout: Grid,
    metric: SkylineMetric,
    has_values: bool,
) -> Axes3D {
    let range = if has_values {
        format!(
            "{} – {}",
            metric.format_value(0.),
            metric.format_value(metric.max_in(grid))
        )
    } else {
        "—".into()
    };
    Axes3D {
        min: Vec3::new(-layout.x, 0., -layout.z),
        max: Vec3::new(layout.x, MAX_BAR_HEIGHT, layout.z),
        labels: [
            (
                copy::skyline_date_axis(),
                format!(
                    "{} → {}",
                    (grid.start + chrono::Days::new(((layout.day + 1) % layout.days).into()))
                        .format("%m-%d"),
                    layout.front_date(grid.start).format("%m-%d")
                ),
            ),
            (metric.label(), range),
            (copy::skyline_hour_axis(), layout.hour_labels()),
        ],
    }
}

fn bar_height(val: f64, max_val: f64) -> f32 {
    if max_val <= 0.0 || val <= 0.0 {
        return 0.0;
    }
    ((val / max_val).powf(0.76).clamp(0.02, 1.0) as f32) * MAX_BAR_HEIGHT
}

/// Emit glowing micro-particle samples from the projected 3D summits of skyline columns.
pub fn emit_skyline_samples(
    grid: &SkylineGrid,
    metric: SkylineMetric,
    camera: &Camera3D,
    stage_size: (f32, f32),
    budget: usize,
    out: &mut Vec<MorphSample>,
) {
    let max_val = metric.max_in(grid);
    if max_val <= 0.0 || grid.cells.is_empty() {
        return;
    }
    let layout = Grid::new(grid, Utc::now());
    let ref_w = stage_size.0.max(200.0);
    let ref_h = stage_size.1.max(160.0);
    let camera = layout.fitted(camera, ref_w, ref_h);
    let mut peak_idx = None;
    let mut peak_v = 0.0_f64;

    for (i, cell) in grid.cells.iter().enumerate() {
        let v = metric.value(cell).unwrap_or(0.0);
        if v > peak_v {
            peak_v = v;
            peak_idx = Some(i);
        }
    }

    let step = (grid.cells.len() / budget.max(1)).max(1);
    for (i, cell) in grid.cells.iter().enumerate().step_by(step) {
        let Some(v) = metric.value(cell).filter(|&v| v > 0.0) else {
            continue;
        };
        let (wx, wz) = layout.center(cell.day_index, cell.hour);
        let h = bar_height(v, max_val);
        let color = provider_bar_color(cell.dominant_provider.as_deref());
        let is_peak = peak_idx == Some(i);

        // Emit summit + mid-shaft phosphor particle so tall towers feel volumetric during morph.
        let layers: &[f32] = if h > 0.45 { &[h, h * 0.55] } else { &[h] };
        for (l_idx, &wy) in layers.iter().enumerate() {
            let ((sx, sy), _) = camera.project_local(Vec3::new(wx, wy, wz), ref_w, ref_h);
            let mut s = MorphSample::new(
                sx / ref_w,
                sy / ref_h,
                if is_peak && l_idx == 0 {
                    2.6
                } else if l_idx == 0 {
                    1.6
                } else {
                    1.0
                },
                color,
                if l_idx == 0 { 0.96 } else { 0.65 },
                u32::from(cell.day_index) * 24 + u32::from(cell.hour),
            );
            if is_peak && l_idx == 0 {
                s = s.hero();
            }
            out.push(s);
        }
    }
}

/// Exact front-to-back occluded picking against cached 3D column face quads.
pub fn pick_skyline_hit(hits: &[SkylineHit], local_pt: (f32, f32)) -> Option<usize> {
    for hit in hits.iter().rev() {
        for face in &hit.faces {
            if point_in_convex_quad(local_pt, *face) {
                return Some(hit.cell_index);
            }
        }
    }
    None
}

fn skyline_hash(grid: &SkylineGrid, layout: Grid, metric: SkylineMetric, revision: i64) -> u64 {
    let mut h = KeyHasher::default();
    h.push_u64(revision as u64);
    h.push_u64(layout.day.into());
    h.push_u64(layout.hour.into());
    h.push_u64(u64::from(grid.horizon_days));
    h.push_u64(metric as u64);
    h.push_str(&grid.start.to_string());
    h.push_str(&grid.end.to_string());
    h.push_u64(grid.cells.len() as u64);
    for cell in &grid.cells {
        h.push_u64(u64::from(cell.day_index) * 24 + u64::from(cell.hour));
        h.push_u64(metric.value(cell).map_or(u64::MAX, f64::to_bits));
    }
    h.finish()
}

fn format_skyline_reading(cell: &SkylineCell, tz: &str) -> String {
    let tok = cell
        .values
        .tokens
        .map_or_else(|| "—".into(), |n| exact_tokens(n.max(0) as u64));
    let cost = cell
        .values
        .cost_usd
        .map_or_else(|| copy::cell_metric_unavailable().into(), usd);
    let msg = cell
        .values
        .messages
        .map_or_else(|| "—".into(), |n| n.to_string());
    let total_tok: i64 = cell.providers.iter().map(|p| p.tokens.max(0)).sum();
    let prov_shares: Vec<String> = cell
        .providers
        .iter()
        .take(3)
        .map(|p| {
            let pct = if total_tok > 0 {
                (p.tokens.max(0) as f64 / total_tok as f64) * 100.0
            } else {
                100.0 / cell.providers.len().max(1) as f64
            };
            format!("{} {:.0}%", p.provider, pct)
        })
        .collect();
    let prov_str = if prov_shares.is_empty() {
        "—".into()
    } else {
        prov_shares.join(" · ")
    };
    let dst = if cell.has_dst_repeat {
        format!(" · {}", copy::cell_dst_repeated())
    } else {
        String::new()
    };
    format!(
        "{} {:02}:00 ({tz}) · {} {tok} · {} {cost} · {} {msg} · [{prov_str}]{dst}",
        cell.date,
        cell.hour,
        copy::metric_tokens(),
        copy::metric_cost(),
        copy::metric_messages(),
    )
}

// The front slot has a solid elbow leader and a square endpoint. The peak
// retains its circular halo. Keep both out of the input and picking paths.
fn paint_slot_label(
    layout: Grid,
    camera: &Camera3D,
    bounds: Bounds<Pixels>,
    label: &str,
    w: &mut Window,
    c: &mut App,
) -> Option<Bounds<f32>> {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    let (x, z) = layout.center(layout.day, layout.hour);
    let side = layout.half_side();
    let ((x, y), _) = camera.project_local(Vec3::new(x + side, 0., z + side), width, height);
    if x < 4. || y < 4. || x > width - 4. || y > height - 4. {
        return None;
    }

    let mut run = w.text_style().to_run(label.len());
    run.font.weight = FontWeight::SEMIBOLD;
    run.color = rgb(ACCENT).into();
    let text = w
        .text_system()
        .shape_line(label.to_owned().into(), px(11.5), &[run], None);
    let len = f32::from(text.width()).ceil();
    let right = x < width * 0.5;
    let start = if right { x + 24. } else { x - 24. - len };
    let start = start.clamp(6., (width - len - 6.).max(6.));
    let base = [-layout.x, layout.x]
        .into_iter()
        .flat_map(|u| {
            [-layout.z, layout.z]
                .into_iter()
                .map(move |v| camera.project_local(Vec3::new(u, 0., v), width, height).0.1)
        })
        .fold(y, f32::max);
    let mid = (base + 13.).min(height - 12.);
    let end = if right { start - 5. } else { start + len + 5. };
    let screen = |u, v| bounds.origin + point(px(u), px(v));
    let mut leader = PathBuilder::stroke(px(1.25));
    leader.move_to(screen(x, y));
    leader.line_to(screen(x + if right { 10. } else { -10. }, mid));
    leader.line_to(screen(end, mid));
    if let Ok(path) = leader.build() {
        w.paint_path(path, rgb(ACCENT));
    }
    w.paint_quad(fill(
        Bounds::new(screen(x - 3.5, y - 3.5), size(px(7.), px(7.))),
        rgb(BG),
    ));
    w.paint_quad(fill(
        Bounds::new(screen(x - 2.5, y - 2.5), size(px(5.), px(5.))),
        rgb(ACCENT),
    ));
    let origin = screen(start, mid - 8.);
    w.paint_quad(fill(
        Bounds::new(origin, size(px(len), px(16.))).dilate(px(2.)),
        rgba_with_alpha(BG, 0.94),
    ));
    let _ = text.paint(origin, px(16.), TextAlign::Left, None, w, c);
    Some(Bounds::new(point(start, mid - 8.), size(len, 16.)).dilate(5.))
}

pub fn render_skyline3d(
    state: &mut SkylineState,
    grid: &SkylineGrid,
    revision: i64,
    width: f32,
    reduced: bool,
    w: &Window,
    c: &Context<Board>,
) -> Div {
    let now = Instant::now();
    let instant = crate::style::usage_now();
    state.tick(
        instant,
        grid.timezone_name.parse().unwrap_or(chrono_tz::UTC),
        now,
        reduced,
        w,
        c,
    );
    let metric = state.metric;
    let max_val = metric.max_in(grid);
    let budget = crate::charts::morph::budget_for_width(width);
    let stage_h = 286.;
    let prev_bounds = state.canvas_bounds.get();
    let stage_size =
        if f32::from(prev_bounds.size.width) > 20.0 && f32::from(prev_bounds.size.height) > 20.0 {
            (
                f32::from(prev_bounds.size.width),
                f32::from(prev_bounds.size.height),
            )
        } else {
            ((width - 48.0).max(260.0), stage_h)
        };
    let layout = Grid::new(grid, instant);
    let key = skyline_hash(grid, layout, metric, revision);
    state.change_scene(key);
    let cam_snapshot = state.camera.clone();
    state.morph.sync(
        SkylineView::Hours(metric, state.horizon),
        key,
        |out| emit_skyline_samples(grid, metric, &cam_snapshot, stage_size, budget, out),
        budget,
        now,
        reduced,
    );
    let mframe = state.morph.frame(now, reduced);

    let mut total_val = (metric != SkylineMetric::Cost && !grid.cells.is_empty()).then_some(0.);
    let mut peak_cell: Option<&SkylineCell> = None;
    let mut peak_val = 0.0_f64;
    let mut provider_totals: BTreeMap<String, i64> = BTreeMap::new();

    for cell in &grid.cells {
        if let Some(v) = metric.value(cell) {
            *total_val.get_or_insert(0.) += v;
            if v > peak_val {
                peak_val = v;
                peak_cell = Some(cell);
            }
        }
        if let Some(p) = &cell.dominant_provider {
            *provider_totals.entry(p.clone()).or_default() +=
                cell.values.tokens.unwrap_or(1).max(1);
        }
    }

    let (total_anim, total_moving) = state.total_tween.sample(total_val, now, reduced);
    let (peak_anim, peak_moving) =
        state
            .peak_tween
            .sample(peak_cell.map(|_| peak_val), now, reduced);

    if mframe.needs_frame || total_moving || peak_moving {
        w.request_animation_frame();
    }

    let mut top_bar =
        row()
            .flex_none()
            .gap(px(4.))
            .flex_wrap()
            .child(txt(tr(Msg::UsageSkylineLimit), 11., SUB));
    for h in SkylineHorizon::ALL {
        let active = state.horizon == h;
        top_bar = top_bar.child(chart_pill(
            format!("skyline-horizon-{}", h.label()),
            copy::skyline_horizon(h),
            active,
            c,
            move |b, _, _| {
                b.usage.skyline.horizon = h;
                b.usage_plot_page(0);
                b.usage.skyline.hovered = None;
            },
        ));
    }
    top_bar = top_bar.child(div().flex_1());
    let compact = width < 610.;
    let metrics = metric_controls(row().gap(px(4.)).flex_wrap().flex_none(), state, c);
    let mut metrics = Some(metrics);
    if !compact {
        top_bar = top_bar.children(metrics.take());
    }
    let mut providers_sorted: Vec<(String, i64)> = provider_totals.into_iter().collect();
    providers_sorted.sort_by_key(|a| std::cmp::Reverse(a.1));

    let mut stats = row()
        .flex_none()
        .gap(px(6.))
        .flex_wrap()
        .child(
            row()
                .gap(px(5.))
                .child(txt(metric.label(), 10.5, SUB))
                .child(
                    mono(
                        total_anim.map_or_else(|| "—".into(), |v| metric.format_value(v)),
                        12.,
                        TEXT,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                ),
        )
        .child(
            row()
                .gap(px(5.))
                .child(txt(copy::peak_slot_label(), 10.5, SUB))
                .child(mono(
                    match (peak_cell, peak_anim) {
                        (Some(cell), Some(v)) => {
                            format!(
                                "{} {:02}:00 · {}",
                                cell.date.format("%m-%d"),
                                cell.hour,
                                metric.format_value(v)
                            )
                        }
                        _ => "—".into(),
                    },
                    11.5,
                    ACCENT,
                )),
        );
    for (prov, _) in providers_sorted.iter().take(4) {
        let col_hex = provider_bar_color(Some(prov));
        stats = stats.child(row().gap(px(4.)).child(dot(col_hex)).child(txt(
            prov.clone(),
            10.5,
            SUB,
        )));
    }
    if providers_sorted.len() > 4 {
        stats = stats.child(txt(format!("+{}", providers_sorted.len() - 4), 10.5, SUB));
    }
    if grid.excluded_aggregate_records > 0 || grid.excluded_undated_records > 0 {
        stats = stats.child(
            txt(
                format!(
                    "{} {}",
                    tr(Msg::ChartsSeriesUnplaced),
                    grid.excluded_aggregate_records + grid.excluded_undated_records
                ),
                10.5,
                AMBER,
            )
            .whitespace_normal(),
        );
    }
    if metric == SkylineMetric::Cost
        && total_val.is_some()
        && grid
            .cells
            .iter()
            .any(|cell| cell.values.unpriced + cell.values.partial > 0)
    {
        stats = stats.child(txt(tr(Msg::UsageChartsPartial), 10.5, AMBER));
    }
    let cam_bar = camera_controls(state, layout, copy::cam_side(), c);
    let cam_bar = if let Some(group) = metrics {
        row()
            .flex_wrap()
            .flex_none()
            .gap(px(6.))
            .child(group)
            .child(div().flex_1())
            .child(cam_bar)
    } else {
        cam_bar
    };
    let peak_pos = peak_cell.map(|c| (c.day_index, c.hour));
    let mut bar_lookup: BTreeMap<(u16, u8), DrawBar> = BTreeMap::new();
    for (idx, cell) in grid.cells.iter().enumerate() {
        let Some(v) = metric.value(cell) else {
            continue;
        };
        let h = bar_height(v, max_val);
        if h <= 0.0 {
            continue;
        }
        bar_lookup.insert(
            layout.slot(cell.day_index, cell.hour),
            DrawBar {
                cell_index: idx,
                day_index: cell.day_index,
                hour: cell.hour,
                height: h,
                color: provider_bar_color(cell.dominant_provider.as_deref()),
                mixed: cell.dominant_share < 0.985,
                is_peak: peak_pos == Some((cell.day_index, cell.hour)),
            },
        );
    }

    let guides = skyline_axes(grid, layout, metric, total_val.is_some());
    let mut front = if layout.current {
        format!("{} {:02}:00", tr(Msg::UsageToolbarToday), layout.hour)
    } else {
        format!("{} {:02}:00", layout.front_date(grid.start), layout.hour)
    };
    if !grid
        .cells
        .iter()
        .any(|cell| cell.day_index == layout.day && cell.hour == layout.hour)
    {
        front.push_str(" · ");
        front.push_str(tr(Msg::UsageTrendNoRecords));
    }
    let targets = grid
        .cells
        .iter()
        .map(|cell| Target::Hour(cell.date, cell.hour, cell.first_offset, cell.has_dst_repeat))
        .collect();
    let empty = if grid.cells.is_empty() {
        Some(copy::skyline_empty())
    } else if total_val.is_none() {
        Some(copy::cell_metric_unavailable())
    } else if max_val == 0. {
        Some(tr(Msg::UsageTrendObservedZero))
    } else {
        None
    };
    let stage = Scene {
        layout,
        bar_lookup,
        targets,
        guides,
        front,
        timezone: grid.timezone_name.clone(),
        title: copy::skyline_title(),
        empty,
    }
    .render(state, mframe, c);

    // Bottom reading strip or hint
    let reading_bar = if let Some(idx) = state.hovered
        && let Some(cell) = grid.cells.get(idx)
    {
        row()
            .id("usage-skyline-reading")
            .debug_selector(|| "usage-skyline-reading".into())
            .gap(px(8.))
            .flex_wrap()
            .child(
                txt(format_skyline_reading(cell, &grid.timezone_name), 11., TEXT)
                    .whitespace_normal(),
            )
            .child(div().flex_1())
            .child(txt(copy::click_to_drilldown(), 10.5, ACCENT))
            .into_any_element()
    } else {
        row()
            .gap(px(10.))
            .flex_wrap()
            .child(
                txt(copy::skyline_hint(), 10.5, SUB)
                    .whitespace_normal()
                    .max_w_full(),
            )
            .child(div().flex_1())
            .child(
                txt(copy::skyline_color_note(), 10.5, MUTED)
                    .whitespace_normal()
                    .max_w_full(),
            )
            .into_any_element()
    };

    let mut card = col()
        .flex_grow_1()
        .flex_shrink_0()
        .px(px(14.))
        .py(px(if w.viewport_size().height < px(650.) {
            4.
        } else {
            9.
        }))
        .gap(px(if w.viewport_size().height < px(650.) {
            4.
        } else {
            8.
        }))
        .child(top_bar);
    if let Some(days) = grid.truncated_from_days {
        let page = grid.page;
        let pages = (days as usize).div_ceil(usize::from(state.horizon.days()));
        let mut paging = row().flex_none().gap(px(6.)).flex_wrap();
        if page + 1 < pages {
            paging = paging.child(chart_pill(
                "skyline-older",
                tr(Msg::UsageTrendOlderRange),
                false,
                c,
                move |b, _, _| b.usage_plot_page(page + 1),
            ));
        }
        paging = paging.child(mono(
            format!("{} – {}   ·   {} / {pages}", grid.start, grid.end, page + 1),
            11.,
            SUB,
        ));
        if page > 0 {
            paging = paging.child(chart_pill(
                "skyline-newer",
                tr(Msg::UsageTrendNewerRange),
                false,
                c,
                move |b, _, _| b.usage_plot_page(page - 1),
            ));
        } else {
            paging = paging.child(
                txt(
                    copy::skyline_truncated(grid.horizon_days, days),
                    10.5,
                    AMBER,
                )
                .whitespace_normal(),
            );
        }
        card = card.child(paging);
    }
    if w.viewport_size().height < px(650.) {
        card = card.child(cam_bar).child(stage).child(stats);
    } else {
        card = card.child(cam_bar).child(stats).child(stage);
    }
    card = card.child(reading_bar);
    card
}

impl SkylineState {
    fn change_scene(&mut self, key: u64) {
        if self.scene_key != Some(key) {
            self.scene_key = Some(key);
            self.hovered = None;
            self.dragging = None;
            self.hits.borrow_mut().clear();
        }
    }
    fn tick(
        &mut self,
        instant: chrono::DateTime<Utc>,
        zone: chrono_tz::Tz,
        now: Instant,
        reduced: bool,
        w: &Window,
        c: &Context<Board>,
    ) {
        let state = self;

        let dt = now
            .saturating_duration_since(state.last_frame)
            .as_secs_f32();
        state.last_frame = now;
        let cam_moving = state.camera.step(dt, reduced);

        if cam_moving {
            w.request_animation_frame();
        }
        if state.clock_tick.is_none() && !cfg!(test) {
            let local = instant.with_timezone(&zone);
            let seconds = 3600 - local.minute() * 60 - local.second();
            state.clock_tick = Some(c.spawn(async move |this, c| {
                c.background_executor()
                    .timer(std::time::Duration::from_secs(seconds.into()))
                    .await;
                let _ = this.update(c, |b, c| {
                    b.usage.skyline.clock_tick = None;
                    c.notify();
                });
            }));
        }
    }
}
fn metric_controls(mut top_bar: Div, state: &SkylineState, c: &Context<Board>) -> Div {
    for m in SkylineMetric::ALL {
        let active = state.metric == m;
        top_bar = top_bar.child(chart_pill(
            format!("skyline-metric-{m:?}"),
            m.label(),
            active,
            c,
            move |b, _, _| {
                b.usage.skyline.metric = m;
            },
        ));
    }
    top_bar
}
fn camera_controls(
    state: &SkylineState,
    layout: Grid,
    side: &'static str,
    c: &Context<Board>,
) -> Div {
    let long_z = layout.days < u16::from(layout.rows);
    let mut cam_bar = row().flex_none().flex_wrap().gap(px(4.));

    cam_bar = cam_bar.child(
        chart_pill(
            "skyline-camera-options",
            tr(Msg::ChartsCamera),
            state.camera_options,
            c,
            |b, _, _| b.usage.skyline.camera_options ^= true,
        )
        .aria_expanded(state.camera_options),
    );
    if state.camera_options {
        for (mode, label) in [
            (ProjectionMode::Isometric, copy::projection_iso()),
            (ProjectionMode::Perspective, copy::projection_persp()),
        ] {
            let on = state.camera.mode == mode;
            cam_bar = cam_bar.child(chart_pill(
                format!("skyline-proj-{mode:?}"),
                label,
                on,
                c,
                move |b, _, _| {
                    b.usage.skyline.camera.set_mode(mode, b.reduced);
                },
            ));
        }
        cam_bar = cam_bar.child(div().h(px(14.)).w(px(1.)).mx(px(4.)).bg(rgb(LINE)));
        for (preset, label) in [
            (CameraPreset::Iso, copy::cam_iso()),
            (CameraPreset::Top, copy::cam_top()),
            (CameraPreset::Front, copy::cam_front()),
            (CameraPreset::Side, side),
        ] {
            let mut target = state.camera.clone();
            grid::preset(&mut target, preset, long_z, false);
            let selected = target.target_yaw == state.camera.target_yaw
                && target.target_pitch == state.camera.target_pitch;
            cam_bar = cam_bar.child(chart_pill(
                format!("skyline-cam-{preset:?}"),
                label,
                selected,
                c,
                move |b, _, _| {
                    grid::preset(&mut b.usage.skyline.camera, preset, long_z, b.reduced);
                },
            ));
        }
    }
    cam_bar = cam_bar.child(chart_pill(
        "skyline-cam-reset",
        copy::cam_reset(),
        false,
        c,
        |b, _, _| {
            b.usage
                .skyline
                .camera
                .set_mode(ProjectionMode::Isometric, b.reduced);
            grid::preset(
                &mut b.usage.skyline.camera,
                CameraPreset::Iso,
                false,
                b.reduced,
            );
        },
    ));

    cam_bar
}
#[derive(Clone)]
struct DrawBar {
    cell_index: usize,
    day_index: u16,
    hour: u8,
    height: f32,
    color: u32,
    mixed: bool,
    is_peak: bool,
}

#[derive(Clone, Copy)]
enum Target {
    Hour(chrono::NaiveDate, u8, i32, bool),
    Category(usize, Interval),
}

/// Shared square-column mesh, camera fit, painter order, hover and picking.
/// Only axis labels, slot identities and actions depend on the source report.
struct Scene {
    layout: Grid,
    bar_lookup: BTreeMap<(u16, u8), DrawBar>,
    targets: Vec<Target>,
    guides: Axes3D,
    front: String,
    timezone: String,
    title: &'static str,
    empty: Option<&'static str>,
}
impl Scene {
    fn render(
        self,
        state: &SkylineState,
        mframe: super::morph::MorphFrame,
        c: &Context<Board>,
    ) -> Stateful<Div> {
        let Self {
            layout,
            bar_lookup,
            targets,
            guides,
            front,
            timezone,
            title,
            empty,
        } = self;
        let axes_description = format!("{} · {timezone} · {front}", guides.description());
        let horizon_days = layout.days;
        let camera = state.camera.clone();
        let hovered_idx = state.hovered;
        let target_opacity = mframe.target_opacity;
        let morph_payload = state.morph.paint_payload(mframe);
        let hits_paint = state.hits.clone();
        let bounds_paint = state.canvas_bounds.clone();
        let bounds_move = state.canvas_bounds.clone();
        let bounds_up = state.canvas_bounds.clone();
        let hits_move = state.hits.clone();
        let hits_click = state.hits.clone();

        let stage_canvas = canvas(
            move |bounds, _, _| {
                bounds_paint.set(bounds);
            },
            move |bounds, _, w, c| {
                let bw = f32::from(bounds.size.width);
                let bh = f32::from(bounds.size.height);
                if bw <= 8.0 || bh <= 8.0 {
                    return;
                }
                let cam = layout.fitted(&camera, bw, bh);
                let origin = bounds.origin;
                let mut hit_buf = hits_paint.borrow_mut();
                hit_buf.clear();

                // 1. Floor grid & bounding axes (single batched PathBuilder::stroke for crisp speed)
                if target_opacity > 0.02 {
                    let mut floor = PathBuilder::stroke(px(0.8));
                    for i in 0..=layout.days {
                        let fx = f32::from(i) * layout.pitch - layout.x;
                        let (a, _) = cam.project_px(Vec3::new(fx, 0., -layout.z), origin, bw, bh);
                        let (b, _) = cam.project_px(Vec3::new(fx, 0., layout.z), origin, bw, bh);
                        floor.move_to(a);
                        floor.line_to(b);
                    }
                    for i in 0..=layout.rows {
                        let fz = i as f32 * layout.pitch - layout.z;
                        let (a, _) = cam.project_px(Vec3::new(-layout.x, 0., fz), origin, bw, bh);
                        let (b, _) = cam.project_px(Vec3::new(layout.x, 0., fz), origin, bw, bh);
                        floor.move_to(a);
                        floor.line_to(b);
                    }
                    if let Ok(path) = floor.build() {
                        w.paint_path(path, rgba_with_alpha(BORDER_SUBTLE, 0.85 * target_opacity));
                    }

                    guides.paint_lines(&cam, bounds, target_opacity, w);

                    // 2. Exact O(N) Quadrant Painter's Order (no Z-fighting in any yaw quadrant!)
                    let (rev_x, rev_z) = cam.grid_painter_order();
                    let (sx_sign, sz_sign) = cam.visible_face_signs();
                    let hx = layout.half_side();
                    let hz = hx;
                    // Outline the nearest time slot even when there is no observation.
                    // This is a floor annotation, never a bar or a pick target.
                    let mut outline = PathBuilder::stroke(px(1.6));
                    let (cx, cz) = layout.center(layout.day, layout.hour);
                    let corners = [(-hx, -hz), (hx, -hz), (hx, hz), (-hx, hz)].map(|(dx, dz)| {
                        cam.project_px(Vec3::new(cx + dx, 0., cz + dz), origin, bw, bh)
                            .0
                    });
                    outline.add_polygon(&corners, true);
                    if let Ok(path) = outline.build() {
                        w.paint_path(path, rgba_with_alpha(ACCENT, target_opacity));
                    }

                    let days_iter: Vec<u16> = if rev_x {
                        (0..horizon_days).rev().collect()
                    } else {
                        (0..horizon_days).collect()
                    };
                    let hours_iter: Vec<u8> = if rev_z {
                        (0..layout.rows).rev().collect()
                    } else {
                        (0..layout.rows).collect()
                    };

                    let mut peak_screen: Option<(f32, f32, u32)> = None;

                    for &d in &days_iter {
                        for &hr in &hours_iter {
                            let Some(bar) = bar_lookup.get(&(d, hr)) else {
                                continue;
                            };
                            let (wx, wz) = layout.center(bar.day_index, bar.hour);
                            let h = bar.height;
                            let hovered = hovered_idx == Some(bar.cell_index);

                            let proj = |x: f32, y: f32, z: f32| -> (Point<Pixels>, (f32, f32)) {
                                let ((lx, ly), _) = cam.project_local(Vec3::new(x, y, z), bw, bh);
                                (origin + point(px(lx), px(ly)), (lx, ly))
                            };

                            // 8 corners needed for the 3 visible faces
                            let x_face = wx + sx_sign * hx;
                            let z_face = wz + sz_sign * hz;

                            // Top face (+Y)
                            let t0 = proj(wx - hx, h, wz - hz);
                            let t1 = proj(wx + hx, h, wz - hz);
                            let t2 = proj(wx + hx, h, wz + hz);
                            let t3 = proj(wx - hx, h, wz + hz);

                            // Visible X side face
                            let xf0 = proj(x_face, 0.0, wz - hz);
                            let xf1 = proj(x_face, 0.0, wz + hz);
                            let xf2 = proj(x_face, h, wz + hz);
                            let xf3 = proj(x_face, h, wz - hz);

                            // Visible Z side face
                            let zf0 = proj(wx - hx, 0.0, z_face);
                            let zf1 = proj(wx + hx, 0.0, z_face);
                            let zf2 = proj(wx + hx, h, z_face);
                            let zf3 = proj(wx - hx, h, z_face);

                            let boost = if hovered { 1.24 } else { 1.0 };
                            let col_z = shade_rgb(bar.color, 0.56 * boost);
                            let col_x = shade_rgb(bar.color, 0.78 * boost);
                            let col_top = shade_rgb(bar.color, 1.12 * boost);

                            for (pts, face_col) in [
                                ([zf0.0, zf1.0, zf2.0, zf3.0], col_z),
                                ([xf0.0, xf1.0, xf2.0, xf3.0], col_x),
                                ([t0.0, t1.0, t2.0, t3.0], col_top),
                            ] {
                                let mut poly = PathBuilder::fill();
                                poly.add_polygon(&pts, true);
                                if let Ok(path) = poly.build() {
                                    w.paint_path(path, rgba_with_alpha(face_col, target_opacity));
                                }
                            }

                            // Subtle rim highlight on hovered bar or mixed-provider cap indicator
                            let is_front = bar.day_index == layout.day && bar.hour == layout.hour;
                            if hovered || bar.mixed || is_front {
                                let mut rim = PathBuilder::stroke(px(if hovered || is_front {
                                    1.6
                                } else {
                                    0.7
                                }));
                                rim.move_to(t0.0);
                                rim.line_to(t1.0);
                                rim.line_to(t2.0);
                                rim.line_to(t3.0);
                                rim.close();
                                if let Ok(path) = rim.build() {
                                    w.paint_path(
                                        path,
                                        rgba_with_alpha(
                                            if is_front || hovered { TEXT } else { TEXT_SOFT },
                                            if hovered || is_front {
                                                0.95 * target_opacity
                                            } else {
                                                0.32 * target_opacity
                                            },
                                        ),
                                    );
                                }
                            }

                            if bar.is_peak {
                                let ((px_c, py_c), _) =
                                    cam.project_local(Vec3::new(wx, h, wz), bw, bh);
                                peak_screen = Some((px_c, py_c, bar.color));
                            }

                            hit_buf.push(SkylineHit {
                                cell_index: bar.cell_index,
                                faces: [
                                    [zf0.1, zf1.1, zf2.1, zf3.1],
                                    [xf0.1, xf1.1, xf2.1, xf3.1],
                                    [t0.1, t1.1, t2.1, t3.1],
                                ],
                            });
                        }
                    }

                    if let Some((px_c, py_c, col_hex)) = peak_screen {
                        paint_static_endpoint_halo(
                            w,
                            origin,
                            px_c,
                            py_c,
                            col_hex,
                            0.90 * target_opacity,
                        );
                    }
                }

                // 3. Particle-Morph swarm & settle ripple overlay
                morph_payload.paint(bounds, w);
                let marks = hit_buf.iter().map(|hit| {
                    let (x, y) = hit.faces[0][0];
                    let mut area = Bounds::new(point(x, y), size(0., 0.));
                    for &(x, y) in hit.faces.iter().flatten() {
                        area = area.union(&Bounds::new(point(x, y), size(0., 0.)));
                    }
                    area
                });
                let caption = paint_slot_label(layout, &cam, bounds, &front, w, c);
                guides.paint_labels(&cam, bounds, marks.chain(caption), w, c);
            },
        )
        .absolute()
        .inset_0()
        .size_full();

        div()
            .id("usage-skyline-3d")
            .accessibility_id("usage-skyline-3d")
            .role(Role::Image)
            .aria_label(title)
            .aria_description(axes_description)
            .debug_selector(|| "usage-skyline-3d".into())
            .relative()
            .w_full()
            .flex_1()
            .min_h(px(204.))
            .rounded(px(6.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .overflow_hidden()
            .cursor_grab()
            .on_mouse_down(
                MouseButton::Left,
                c.listener(|b, e: &MouseDownEvent, _, _| {
                    b.usage.skyline.dragging = Some(e.position);
                    b.usage.skyline.drag_origin = Some(e.position);
                    b.usage.skyline.drag_moved = false;
                }),
            )
            .on_mouse_move(c.listener(move |b, e: &MouseMoveEvent, _, c| {
                if let Some(prev) = b.usage.skyline.dragging {
                    let dx = f32::from(e.position.x - prev.x);
                    let dy = f32::from(e.position.y - prev.y);
                    if b.usage.skyline.drag_origin.is_some_and(|p| {
                        (e.position.x - p.x).abs() + (e.position.y - p.y).abs() > px(3.)
                    }) {
                        b.usage.skyline.drag_moved = true;
                    }
                    b.usage.skyline.camera.orbit_drag(dx, dy, b.reduced);
                    b.usage.skyline.dragging = Some(e.position);
                    c.notify();
                } else {
                    let bounds = bounds_move.get();
                    let local = (
                        f32::from(e.position.x - bounds.origin.x),
                        f32::from(e.position.y - bounds.origin.y),
                    );
                    let picked = pick_skyline_hit(&hits_move.borrow(), local);
                    if b.usage.skyline.hovered != picked {
                        b.usage.skyline.hovered = picked;
                        c.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                c.listener(move |b, e: &MouseUpEvent, w, c| {
                    let was_click =
                        b.usage.skyline.dragging.take().is_some() && !b.usage.skyline.drag_moved;
                    if was_click {
                        let bounds = bounds_up.get();
                        let local = (
                            f32::from(e.position.x - bounds.origin.x),
                            f32::from(e.position.y - bounds.origin.y),
                        );
                        if let Some(idx) = pick_skyline_hit(&hits_click.borrow(), local)
                            && let Some(&target) = targets.get(idx)
                        {
                            match target {
                                Target::Hour(day, hour, offset, repeat) => {
                                    b.open_skyline_hour(day, hour, offset, repeat, w, c)
                                }
                                Target::Category(row, interval) => {
                                    b.open_category_interval(row, interval, w, c)
                                }
                            }
                            c.notify();
                        }
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                c.listener(|b, _, _, _| {
                    b.usage.skyline.dragging = None;
                }),
            )
            .on_hover(c.listener(|b, hovered: &bool, _, c| {
                if !*hovered && b.usage.skyline.hovered.is_some() {
                    b.usage.skyline.hovered = None;
                    c.notify();
                }
            }))
            .on_scroll(c.listener(|b, e: &ScrollEvent, _, c| {
                let dy = match e.delta {
                    ScrollDelta::Lines(p) => p.y * 0.08,
                    ScrollDelta::Pixels(p) => f32::from(p.y) * 0.0025,
                };
                if dy.abs() > 1e-4 {
                    b.usage.skyline.camera.zoom_by(dy, b.reduced);
                    c.stop_propagation();
                    c.notify();
                }
            }))
            .child(stage_canvas)
            .when_some(empty, |d, message| {
                d.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(txt(message, 12., SUB)),
                )
            })
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn skyline_axis_names_follow_the_grid_and_selected_height_metric() {
        use aitm::usage::dashboard::{Index, Query};
        let day = chrono::NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let grid = Index::new(vec![], chrono_tz::Asia::Seoul).skyline(
            &Query::default(),
            day,
            SkylineHorizon::Days14,
        );
        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                for (metric, name) in [
                    (SkylineMetric::Tokens, copy::metric_tokens()),
                    (SkylineMetric::Cost, copy::metric_cost()),
                    (SkylineMetric::Messages, copy::metric_messages()),
                ] {
                    let layout = Grid::new(&grid, Utc::now());
                    let axes = skyline_axes(&grid, layout, metric, false);
                    assert_eq!(axes.labels[1].1, "—");
                    assert_eq!(
                        axes.labels.each_ref().map(|l| l.0),
                        [copy::skyline_date_axis(), name, copy::skyline_hour_axis()]
                    );
                    assert!(axes.description().contains(&layout.hour_labels()));
                }
            });
        }
    }

    #[core::prelude::v1::test]
    fn pick_skyline_hit_selects_frontmost_bar_when_quads_overlap() {
        // Back bar painted first (index 0), front bar painted later (index 1).
        let back = SkylineHit {
            cell_index: 0,
            faces: [
                [
                    (100.0, 100.0),
                    (160.0, 100.0),
                    (160.0, 160.0),
                    (100.0, 160.0),
                ],
                [
                    (100.0, 160.0),
                    (160.0, 160.0),
                    (160.0, 210.0),
                    (100.0, 210.0),
                ],
                [
                    (160.0, 100.0),
                    (180.0, 110.0),
                    (180.0, 200.0),
                    (160.0, 210.0),
                ],
            ],
        };
        let front = SkylineHit {
            cell_index: 1,
            faces: [
                [
                    (130.0, 120.0),
                    (190.0, 120.0),
                    (190.0, 180.0),
                    (130.0, 180.0),
                ],
                [
                    (130.0, 180.0),
                    (190.0, 180.0),
                    (190.0, 230.0),
                    (130.0, 230.0),
                ],
                [
                    (190.0, 120.0),
                    (210.0, 130.0),
                    (210.0, 220.0),
                    (190.0, 230.0),
                ],
            ],
        };
        let hits = [back, front];

        // Inside overlapping region -> frontmost bar (1) must win over occluded bar (0).
        assert_eq!(pick_skyline_hit(&hits, (145.0, 145.0)), Some(1));
        // Inside back bar's non-occluded upper-left corner -> back bar (0) wins.
        assert_eq!(pick_skyline_hit(&hits, (110.0, 110.0)), Some(0));
        // Inside front bar's side face -> front bar (1) wins.
        assert_eq!(pick_skyline_hit(&hits, (150.0, 205.0)), Some(1));
        // Outside both bars -> None.
        assert_eq!(pick_skyline_hit(&hits, (20.0, 20.0)), None);
    }
}
