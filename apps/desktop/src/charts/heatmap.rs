//! Chart 1-2: Weekday × Local Hour (7×24) Heatmap with Particle-Morph transitions,
//! DST-honest cell states, zero-jitter reading bar, and click-to-drill-down.
use super::{
    ChartAction, KeyHasher, chart_pill, copy,
    kpi_tween::{NumberTween, SegmentedPillGlider},
    morph::{
        MorphEmitter, MorphSample, ParticleMorphEngine, paint_circle_quad,
        paint_static_endpoint_halo, rgba_with_alpha,
    },
};
use crate::{Board, style::*};
use aitm::usage::dashboard::{
    Key as Bucket, WeekdayHourCell, WeekdayHourCellState, WeekdayHourGrid,
};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc, time::Instant};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HeatmapMetric {
    #[default]
    Tokens,
    Cost,
    Messages,
    Sessions,
}

impl HeatmapMetric {
    pub const ALL: [Self; 4] = [Self::Tokens, Self::Cost, Self::Messages, Self::Sessions];

    pub fn index(self) -> usize {
        match self {
            Self::Tokens => 0,
            Self::Cost => 1,
            Self::Messages => 2,
            Self::Sessions => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tokens => copy::metric_tokens(),
            Self::Cost => copy::metric_cost(),
            Self::Messages => copy::metric_messages(),
            Self::Sessions => copy::metric_sessions(),
        }
    }

    pub const fn accent(self) -> u32 {
        match self {
            Self::Tokens => ACCENT,
            Self::Cost => VIOLET,
            Self::Messages => BLUE,
            Self::Sessions => GREEN,
        }
    }

    /// Five-stop calibrated obsidian-to-accent ramp tuned for AITM's dark surface.
    pub const fn ramp(self) -> [u32; 5] {
        match self {
            Self::Tokens => [0x1a3034, 0x244e52, 0x337777, 0x50b2a9, ACCENT],
            Self::Cost => [0x22233c, 0x353766, 0x55589e, 0x8286d6, VIOLET],
            Self::Messages => [0x182b3a, 0x224966, 0x3174a0, 0x45a3d4, BLUE],
            Self::Sessions => [0x183028, 0x204d3c, 0x2f795b, 0x42a87c, GREEN],
        }
    }

    pub fn value(self, cell: &WeekdayHourCell) -> Option<f64> {
        let v = &cell.values;
        match self {
            Self::Tokens => v.tokens.map(|n| n as f64),
            Self::Cost => v.cost_usd,
            Self::Messages => v.messages.map(|n| n as f64),
            Self::Sessions => v.observed_sessions().map(|n| n as f64),
        }
        .filter(|n| n.is_finite() && *n >= 0.0)
    }

    pub fn format_compact(self, val: f64) -> String {
        match self {
            Self::Tokens => tokens(val.max(0.0).round() as u64),
            Self::Cost => usd(val),
            Self::Messages | Self::Sessions => exact_tokens(val.max(0.0).round() as u64),
        }
    }
}

pub struct HeatmapState {
    pub metric: HeatmapMetric,
    pub hovered: Option<(u8, u8)>,
    pub morph: ParticleMorphEngine,
    pub peak_tween: NumberTween,
    pub active_tween: NumberTween,
    pub pill_glider: SegmentedPillGlider,
    pub grid_bounds: Rc<Cell<Bounds<Pixels>>>,
}

impl Default for HeatmapState {
    fn default() -> Self {
        Self {
            metric: HeatmapMetric::Tokens,
            hovered: None,
            morph: ParticleMorphEngine::default(),
            peak_tween: NumberTween::default(),
            active_tween: NumberTween::default(),
            pill_glider: SegmentedPillGlider::default(),
            grid_bounds: Rc::new(Cell::new(Bounds::default())),
        }
    }
}

/// Emit glowing micro-particle samples along observed 7×24 heatmap cells.
pub fn emit_heatmap_samples(
    grid: &WeekdayHourGrid,
    metric: HeatmapMetric,
    budget: usize,
    out: &mut Vec<MorphSample>,
) {
    let max_val = grid
        .cells
        .iter()
        .filter_map(|c| metric.value(c))
        .fold(0.0_f64, f64::max);
    let ramp = metric.ramp();

    let mut weighted: Vec<(&WeekdayHourCell, f32, u32, bool)> = Vec::new();
    let mut peak_idx = None;
    let mut peak_v = -1.0_f64;

    for (idx, cell) in grid.cells.iter().enumerate() {
        if cell.state != WeekdayHourCellState::Observed {
            continue;
        }
        let val = metric.value(cell).unwrap_or(0.0);
        if val > peak_v {
            peak_v = val;
            peak_idx = Some(idx);
        }
        let ratio = if max_val > 0.0 {
            (val / max_val).sqrt().clamp(0.0, 1.0) as f32
        } else {
            0.15
        };
        let stop = ((ratio * 4.0).round() as usize).min(4);
        let color = if val > 0.0 {
            ramp[stop]
        } else {
            metric.accent()
        };
        weighted.push((cell, (0.35 + ratio * 2.4), color, false));
    }

    if let Some(p_idx) = peak_idx
        && let Some(slot) = weighted
            .iter_mut()
            .find(|(c, _, _, _)| usize::from(c.weekday) * 24 + usize::from(c.hour) == p_idx)
    {
        slot.3 = true;
    }

    if weighted.is_empty() {
        return;
    }
    let total_w: f32 = weighted.iter().map(|(_, w, _, _)| *w).sum::<f32>().max(1.0);
    let target_count = budget.clamp(160, 480);

    for (i, (cell, weight, color, is_peak)) in weighted.into_iter().enumerate() {
        let count = (((weight / total_w) * target_count as f32).round() as usize).clamp(1, 14);
        let cx = (f32::from(cell.hour) + 0.5) / 24.0;
        let cy = (f32::from(cell.weekday) + 0.5) / 7.0;
        for k in 0..count {
            let phase = (i as u32).wrapping_mul(37).wrapping_add(k as u32 * 13);
            let jx = (((phase % 19) as f32 / 18.0) - 0.5) * (0.72 / 24.0);
            let jy = ((((phase / 19) % 17) as f32 / 16.0) - 0.5) * (0.68 / 7.0);
            let mut s = MorphSample::new(
                cx + jx,
                cy + jy,
                if is_peak && k == 0 {
                    2.6
                } else if k == 0 {
                    1.7
                } else {
                    1.05
                },
                color,
                if k == 0 { 0.95 } else { 0.72 },
                u32::from(cell.weekday) * 24 + u32::from(cell.hour),
            );
            if is_peak && k == 0 {
                s = s.hero();
            }
            out.push(s);
        }
    }
}

fn state_hash(grid: &WeekdayHourGrid, metric: HeatmapMetric, revision: i64) -> u64 {
    let mut h = KeyHasher::default();
    h.push_u64(revision as u64);
    h.push_u64(metric.index() as u64);
    h.push_str(&grid.timezone_name);
    if let Some(s) = grid.start {
        h.push_u64(s.to_string().len() as u64);
        h.push_str(&s.to_string());
    }
    if let Some(e) = grid.end {
        h.push_str(&e.to_string());
    }
    let active: u64 = grid
        .cells
        .iter()
        .filter(|c| c.state == WeekdayHourCellState::Observed)
        .map(|c| c.record_count as u64)
        .sum();
    h.push_u64(active);
    h.finish()
}

fn format_cell_reading(cell: &WeekdayHourCell, tz: &str, metric: HeatmapMetric) -> String {
    let slot = format!(
        "{} · {:02}:00–{:02}:59 ({tz})",
        copy::weekday_name(cell.weekday),
        cell.hour,
        cell.hour
    );
    match cell.state {
        WeekdayHourCellState::OutOfPeriod => format!("{slot} · {}", copy::cell_out_of_period()),
        WeekdayHourCellState::DstSkipped => format!("{slot} · {}", copy::cell_dst_skipped()),
        WeekdayHourCellState::NoRecords => {
            format!(
                "{slot} · {} · {} {}",
                copy::cell_no_records(),
                cell.calendar_occurrences,
                copy::occurrences_unit()
            )
        }
        WeekdayHourCellState::Observed => {
            let v = &cell.values;
            let tok_str = v
                .tokens
                .map_or_else(|| "—".into(), |n| exact_tokens(n.max(0) as u64));
            let cost_str = v.cost_usd.map_or_else(
                || copy::cell_metric_unavailable().into(),
                |c| {
                    let base = usd(c);
                    if v.unpriced + v.partial > 0 {
                        format!("{base} ({})", copy::scatter_cost_partial())
                    } else {
                        base
                    }
                },
            );
            let msg_str = v.messages.map_or_else(|| "—".into(), |n| n.to_string());
            let sess_str = v.observed_sessions().map_or_else(
                || "—".into(),
                |n| {
                    if v.unidentified_session {
                        format!("{n}+")
                    } else {
                        n.to_string()
                    }
                },
            );
            let dst = if cell.has_dst_repeat {
                format!(" · {}", copy::cell_dst_repeated())
            } else {
                String::new()
            };
            let metric_missing = if metric.value(cell).is_none() {
                format!(" · {}", copy::cell_metric_unavailable())
            } else {
                String::new()
            };
            format!(
                "{slot} · {} {tok_str} · {} {cost_str} · {} {msg_str} · {} {sess_str} · {} {}{dst}{metric_missing}",
                copy::metric_tokens(),
                copy::metric_cost(),
                copy::metric_messages(),
                copy::metric_sessions(),
                cell.calendar_occurrences,
                copy::occurrences_unit(),
            )
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_heatmap(
    state: &mut HeatmapState,
    grid: &WeekdayHourGrid,
    revision: i64,
    width: f32,
    reduced: bool,
    w: &Window,
    c: &Context<Board>,
    on_switch_skyline: Option<ChartAction>,
) -> Div {
    let now = Instant::now();
    let metric = state.metric;
    let accent = metric.accent();
    let ramp = metric.ramp();
    let budget = ParticleMorphEngine::budget_for_width(width);

    let key = state_hash(grid, metric, revision);
    struct HeatmapEmitter<'a> {
        grid: &'a WeekdayHourGrid,
        metric: HeatmapMetric,
    }
    impl MorphEmitter for HeatmapEmitter<'_> {
        fn emit_morph_samples(&self, budget: usize, out: &mut Vec<MorphSample>) {
            emit_heatmap_samples(self.grid, self.metric, budget, out);
        }
    }
    state
        .morph
        .sync_emitter(key, &HeatmapEmitter { grid, metric }, budget, now, reduced);
    let mframe = state.morph.frame(now, reduced);

    // Peak and active slot KPIs with tabular NumberTween.
    let mut max_val = 0.0_f64;
    let mut peak_cell: Option<&WeekdayHourCell> = None;
    let mut active_cells = 0usize;
    let mut in_period_cells = 0usize;
    let mut has_unavailable = false;

    for cell in &grid.cells {
        if cell.state != WeekdayHourCellState::OutOfPeriod
            && cell.state != WeekdayHourCellState::DstSkipped
        {
            in_period_cells += 1;
        }
        if cell.state == WeekdayHourCellState::Observed {
            active_cells += 1;
            match metric.value(cell) {
                Some(v) => {
                    if v > max_val || (peak_cell.is_none() && v >= 0.0) {
                        max_val = v;
                        peak_cell = Some(cell);
                    }
                }
                None => has_unavailable = true,
            }
        }
    }

    let (peak_anim, peak_moving) =
        state
            .peak_tween
            .sample(peak_cell.and_then(|cell| metric.value(cell)), now, reduced);
    let (active_anim, active_moving) =
        state
            .active_tween
            .sample(Some(active_cells as f64), now, reduced);
    let (pill_left, pill_w, pill_moving) =
        state
            .pill_glider
            .sample(metric.index(), HeatmapMetric::ALL.len(), now, reduced);

    if mframe.needs_frame || peak_moving || active_moving || pill_moving {
        w.request_animation_frame();
    }

    // Header row: title + timezone + metric segmented switcher + optional 3D toggle.
    let switcher_w = if width < 960.0 { 384.0 } else { 420.0 };
    let mut switcher = row()
        .relative()
        .w(px(switcher_w))
        .max_w_full()
        .gap(px(0.))
        .p(px(2.))
        .rounded(px(6.))
        .bg(rgb(BG))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE));
    // Sliding pill highlight behind active metric button (exact 1/N equal-width slots).
    switcher = switcher.child(
        div()
            .absolute()
            .top(px(2.))
            .bottom(px(2.))
            .left(relative(pill_left))
            .w(relative(pill_w))
            .rounded(px(4.))
            .bg(tint(accent, 0.20))
            .border_1()
            .border_color(tint(accent, 0.55)),
    );
    for option in HeatmapMetric::ALL {
        let on = option == metric;
        switcher = switcher.child(
            chart_pill(
                format!("heatmap-metric-{option:?}"),
                option.label(),
                on,
                c,
                move |b, _, _| {
                    b.usage.heatmap.metric = option;
                },
            )
            .flex_1()
            .min_w_0()
            .px(px(4.))
            .justify_center()
            .bg(transparent_black())
            .border_color(transparent_black())
            .text_color(rgb(if on { option.accent() } else { SUB })),
        );
    }

    let mut header = row()
        .gap(px(8.))
        .flex_wrap()
        .child(txt(copy::heatmap_title(), 12.5, TEXT).font_weight(FontWeight::SEMIBOLD))
        .child(mono(grid.timezone_name.clone(), 10.5, MUTED))
        .child(div().flex_1())
        .child(switcher);

    if let Some(switch_fn) = on_switch_skyline {
        header = header.child(chart_pill(
            "heatmap-to-skyline",
            copy::view_skyline(),
            false,
            c,
            move |b, w, c| switch_fn(b, w, c),
        ));
    }

    // KPI strip
    let peak_text = match (peak_cell, peak_anim) {
        (Some(cell), Some(val)) => format!(
            "{} {:02}:00 · {}",
            copy::weekday_name(cell.weekday),
            cell.hour,
            metric.format_compact(val)
        ),
        _ => "—".into(),
    };
    let active_text = format!(
        "{} / {}",
        active_anim.unwrap_or(active_cells as f64).round() as usize,
        in_period_cells.max(1)
    );

    let kpi_bar = row()
        .gap(px(16.))
        .flex_wrap()
        .child(
            row()
                .gap(px(6.))
                .child(txt(copy::peak_slot_label(), 11., SUB))
                .child(mono(peak_text, 12., accent).font_weight(FontWeight::SEMIBOLD)),
        )
        .child(
            row()
                .gap(px(6.))
                .child(txt(copy::active_cells_label(), 11., SUB))
                .child(mono(active_text, 12., TEXT).font_weight(FontWeight::SEMIBOLD)),
        )
        .child(div().flex_1())
        .child(txt(copy::heatmap_subtitle(), 10.5, MUTED));

    // Prepare immutable draw payload for GPU canvas.
    #[derive(Clone, Copy)]
    struct DrawCell {
        weekday: u8,
        hour: u8,
        state: WeekdayHourCellState,
        value: Option<f64>,
        is_peak: bool,
    }
    let peak_coords = peak_cell.map(|c| (c.weekday, c.hour));
    let draw_cells: Vec<DrawCell> = grid
        .cells
        .iter()
        .map(|cell| DrawCell {
            weekday: cell.weekday,
            hour: cell.hour,
            state: cell.state,
            value: metric.value(cell),
            is_peak: peak_coords == Some((cell.weekday, cell.hour)) && max_val > 0.0,
        })
        .collect();
    let hovered = state.hovered;
    let target_opacity = mframe.target_opacity;
    let morph_payload = state.morph.paint_payload(mframe);
    let bounds_cell = state.grid_bounds.clone();
    let bounds_move = state.grid_bounds.clone();
    let bounds_click = state.grid_bounds.clone();

    let plot_h = if width < 900.0 { 154.0 } else { 176.0 };

    let matrix_canvas = canvas(
        move |bounds, _, _| {
            bounds_cell.set(bounds);
        },
        move |bounds, _, w, _| {
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);
            if bw <= 4.0 || bh <= 4.0 {
                return;
            }
            let gap = 2.5_f32;
            let cw = ((bw - gap * 23.0) / 24.0).max(2.0);
            let ch = ((bh - gap * 6.0) / 7.0).max(2.0);

            if target_opacity > 0.01 {
                for cell in &draw_cells {
                    let x = f32::from(cell.hour) * (cw + gap);
                    let y = f32::from(cell.weekday) * (ch + gap);
                    let cell_bounds =
                        Bounds::new(bounds.origin + point(px(x), px(y)), size(px(cw), px(ch)));
                    let is_hovered = hovered == Some((cell.weekday, cell.hour));

                    match cell.state {
                        WeekdayHourCellState::OutOfPeriod => {
                            w.paint_quad(quad(
                                cell_bounds,
                                px(3.0),
                                rgba_with_alpha(BG, 0.55 * target_opacity),
                                px(0.5),
                                rgba_with_alpha(BORDER_SUBTLE, 0.30 * target_opacity),
                                BorderStyle::default(),
                            ));
                        }
                        WeekdayHourCellState::DstSkipped => {
                            w.paint_quad(quad(
                                cell_bounds,
                                px(3.0),
                                rgba_with_alpha(BG, 0.70 * target_opacity),
                                px(0.8),
                                rgba_with_alpha(MUTED, 0.40 * target_opacity),
                                BorderStyle::default(),
                            ));
                            let mut diag = PathBuilder::stroke(px(0.9));
                            diag.move_to(bounds.origin + point(px(x + 2.0), px(y + ch - 2.0)));
                            diag.line_to(bounds.origin + point(px(x + cw - 2.0), px(y + 2.0)));
                            if let Ok(path) = diag.build() {
                                w.paint_path(path, rgba_with_alpha(MUTED, 0.45 * target_opacity));
                            }
                        }
                        WeekdayHourCellState::NoRecords => {
                            w.paint_quad(quad(
                                cell_bounds,
                                px(3.0),
                                rgba_with_alpha(SURFACE_DIM, target_opacity),
                                px(if is_hovered { 1.2 } else { 0.7 }),
                                rgba_with_alpha(
                                    if is_hovered { TEXT_SOFT } else { BORDER_SUBTLE },
                                    target_opacity,
                                ),
                                BorderStyle::default(),
                            ));
                        }
                        WeekdayHourCellState::Observed => match cell.value {
                            None => {
                                // Metric unavailable (e.g., Cost on unpriced records)
                                w.paint_quad(quad(
                                    cell_bounds,
                                    px(3.0),
                                    rgba_with_alpha(RAISED, 0.85 * target_opacity),
                                    px(if is_hovered { 1.3 } else { 0.8 }),
                                    rgba_with_alpha(
                                        if is_hovered { TEXT } else { CONTROL_BORDER },
                                        target_opacity,
                                    ),
                                    BorderStyle::default(),
                                ));
                                let cx = x + cw * 0.5;
                                let cy = y + ch * 0.5;
                                let r = (cw.min(ch) * 0.22).clamp(2.0, 4.0);
                                let mut cross = PathBuilder::stroke(px(1.0));
                                cross.move_to(bounds.origin + point(px(cx - r), px(cy - r)));
                                cross.line_to(bounds.origin + point(px(cx + r), px(cy + r)));
                                cross.move_to(bounds.origin + point(px(cx + r), px(cy - r)));
                                cross.line_to(bounds.origin + point(px(cx - r), px(cy + r)));
                                if let Ok(path) = cross.build() {
                                    w.paint_path(path, rgba_with_alpha(SUB, 0.85 * target_opacity));
                                }
                            }
                            Some(v) if v <= 0.0 => {
                                // Observed zero: hollow ring inside tile
                                w.paint_quad(quad(
                                    cell_bounds,
                                    px(3.0),
                                    rgba_with_alpha(SURFACE_DIM, target_opacity),
                                    px(if is_hovered { 1.3 } else { 0.8 }),
                                    rgba_with_alpha(
                                        if is_hovered { TEXT } else { BORDER_SUBTLE },
                                        target_opacity,
                                    ),
                                    BorderStyle::default(),
                                ));
                                let r = (cw.min(ch) * 0.24).clamp(2.2, 4.2);
                                let cx = x + cw * 0.5;
                                let cy = y + ch * 0.5;
                                w.paint_quad(quad(
                                    Bounds::new(
                                        bounds.origin + point(px(cx - r), px(cy - r)),
                                        size(px(r * 2.0), px(r * 2.0)),
                                    ),
                                    px(r),
                                    transparent_black(),
                                    px(1.1),
                                    rgba_with_alpha(accent, target_opacity),
                                    BorderStyle::default(),
                                ));
                            }
                            Some(v) => {
                                let ratio = if max_val > 0.0 {
                                    (v / max_val).sqrt().clamp(0.0, 1.0) as f32
                                } else {
                                    1.0
                                };
                                let stop = ((ratio * 4.0).round() as usize).min(4);
                                let fill_hex = ramp[stop];
                                w.paint_quad(quad(
                                    cell_bounds,
                                    px(3.0),
                                    rgba_with_alpha(fill_hex, target_opacity),
                                    px(if is_hovered {
                                        1.6
                                    } else if cell.is_peak {
                                        1.2
                                    } else {
                                        0.6
                                    }),
                                    rgba_with_alpha(
                                        if is_hovered {
                                            TEXT
                                        } else if cell.is_peak {
                                            0xeaf0f4
                                        } else {
                                            BORDER_SUBTLE
                                        },
                                        if is_hovered || cell.is_peak {
                                            0.92 * target_opacity
                                        } else {
                                            0.55 * target_opacity
                                        },
                                    ),
                                    BorderStyle::default(),
                                ));
                                if cell.is_peak && !is_hovered {
                                    paint_static_endpoint_halo(
                                        w,
                                        bounds.origin,
                                        x + cw * 0.5,
                                        y + ch * 0.5,
                                        accent,
                                        0.85 * target_opacity,
                                    );
                                } else if is_hovered {
                                    paint_circle_quad(
                                        w,
                                        bounds.origin,
                                        x + cw * 0.5,
                                        y + ch * 0.5,
                                        2.8,
                                        TEXT,
                                        0.9 * target_opacity,
                                    );
                                }
                            }
                        },
                    }
                }
            }

            // Particle-Morph swarm & finite settle ripple overlay.
            morph_payload.paint(bounds, w);
        },
    )
    .size_full();

    let cell_at = |pos: Point<Pixels>, bounds: Bounds<Pixels>| -> Option<(u8, u8)> {
        let bw = f32::from(bounds.size.width);
        let bh = f32::from(bounds.size.height);
        if bw <= 1.0 || bh <= 1.0 {
            return None;
        }
        let lx = f32::from(pos.x - bounds.origin.x);
        let ly = f32::from(pos.y - bounds.origin.y);
        if lx < 0.0 || ly < 0.0 || lx > bw || ly > bh {
            return None;
        }
        let col = ((lx / bw) * 24.0).floor().clamp(0.0, 23.0) as u8;
        let row = ((ly / bh) * 7.0).floor().clamp(0.0, 6.0) as u8;
        Some((row, col))
    };

    let interactive_plot = div()
        .id("usage-heatmap-grid")
        .accessibility_id("usage-heatmap-grid")
        .debug_selector(|| "usage-heatmap-grid".into())
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(plot_h))
        .cursor_pointer()
        .on_mouse_move(c.listener(move |b, e: &MouseMoveEvent, _, c| {
            let next = cell_at(e.position, bounds_move.get());
            if b.usage.heatmap.hovered != next {
                b.usage.heatmap.hovered = next;
                c.notify();
            }
        }))
        .on_hover(c.listener(|b, hovered: &bool, _, c| {
            if !*hovered && b.usage.heatmap.hovered.is_some() {
                b.usage.heatmap.hovered = None;
                c.notify();
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            c.listener(move |b, e: &MouseDownEvent, w, c| {
                if let Some((wd, h)) = cell_at(e.position, bounds_click.get()) {
                    b.open_usage_bucket(Bucket::WeekdayHour(wd, h), w, c);
                    c.notify();
                }
            }),
        )
        .child(matrix_canvas);

    // Hour axis header (aligned to 24 columns)
    let mut hour_ticks = div().relative().flex_1().min_w_0().h(px(15.));
    for h in [0u8, 3, 6, 9, 12, 15, 18, 21] {
        let frac = (f32::from(h) + 0.5) / 24.0;
        hour_ticks = hour_ticks.child(
            mono(format!("{h:02}"), 10., MUTED)
                .absolute()
                .left(relative(frac))
                .ml(px(-7.))
                .top_0(),
        );
    }

    // Weekday Y-axis column
    let mut weekday_col = col()
        .w(px(36.))
        .h(px(plot_h))
        .flex_none()
        .justify_around()
        .pr(px(5.));
    for wd in 0..7u8 {
        weekday_col =
            weekday_col.child(txt(copy::weekday_name(wd), 10.5, SUB).w_full().text_right());
    }

    // Bottom zero-jitter reading bar OR legend
    let reading_or_legend = if let Some((wd, h)) = state.hovered
        && let Some(cell) = grid.cell(wd, h)
    {
        let text = format_cell_reading(cell, &grid.timezone_name, metric);
        let clickable = cell.state == WeekdayHourCellState::Observed;
        row()
            .id("usage-heatmap-reading")
            .debug_selector(|| "usage-heatmap-reading".into())
            .gap(px(8.))
            .flex_wrap()
            .child(txt(text, 11., TEXT).whitespace_normal())
            .when(clickable, |r| {
                r.child(div().flex_1())
                    .child(txt(copy::click_to_drilldown(), 10.5, accent))
            })
            .into_any_element()
    } else {
        let mut swatches = row().gap(px(3.)).items_center();
        for hex in ramp {
            swatches = swatches.child(div().size(px(9.)).rounded(px(2.)).bg(rgb(hex)));
        }
        row()
            .gap(px(10.))
            .flex_wrap()
            .items_center()
            .child(txt(copy::legend_sqrt_scale(), 10.5, MUTED))
            .child(swatches)
            .child(mono(
                if metric == HeatmapMetric::Cost && peak_cell.is_none() {
                    "—".into()
                } else if max_val > 0.0 {
                    format!(
                        "{} – {}",
                        metric.format_compact(0.),
                        metric.format_compact(max_val)
                    )
                } else {
                    metric.format_compact(0.)
                },
                10.5,
                SUB,
            ))
            .child(div().flex_1())
            .child(txt(copy::legend_observed_zero(), 10.5, SUB))
            .child(txt(copy::legend_no_records(), 10.5, SUB))
            .when(has_unavailable, |r| {
                r.child(txt(copy::legend_unavailable(), 10.5, SUB))
            })
            .into_any_element()
    };

    let mut card = col()
        .mx(px(14.))
        .mb(px(6.))
        .p(px(10.))
        .gap(px(7.))
        .rounded(px(8.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .child(header)
        .child(kpi_bar)
        .child(
            row()
                .gap_0()
                .child(div().w(px(36.)).flex_none())
                .child(hour_ticks),
        )
        .child(
            row()
                .gap_0()
                .items_start()
                .child(weekday_col)
                .child(interactive_plot),
        )
        .child(reading_or_legend);

    // Explicit exclusion footnote for undated & account-aggregate records.
    if grid.excluded_undated_records > 0 || grid.excluded_aggregate_records > 0 {
        let mut parts = Vec::new();
        if grid.excluded_undated_records > 0 {
            parts.push(format!(
                "{}: {} ({})",
                copy::excluded_undated_label(),
                grid.excluded_undated_records,
                grid.excluded_undated
                    .tokens
                    .map_or_else(|| "—".into(), |n| tokens(n.max(0) as u64))
            ));
        }
        if grid.excluded_aggregate_records > 0 {
            parts.push(format!(
                "{}: {}",
                copy::excluded_aggregate_label(),
                grid.excluded_aggregate_records
            ));
        }
        card = card.child(txt(parts.join("  ·  "), 10.5, AMBER).whitespace_normal());
    }

    card
}
