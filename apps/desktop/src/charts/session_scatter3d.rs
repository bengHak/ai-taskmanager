//! Chart 2-2: Session 3D Cluster Scatter Plot.
//!
//! Default axes: `Context % (X) × Tool Calls [log] (Y) × Total Tokens [log] (Z)`
//! with 1-click `Cost (USD)` Z-axis pill, presets (`Turns`, `Failed Calls`),
//! custom axis cyclers, `Log | Linear` Particle-Morph toggle, explicit missing-data
//! coverage denominator, orthogonal hover drop-lines, and click-to-open native
//! right-side Session Detail sidebar.
use super::{
    KeyHasher,
    axes3d::Axes3D,
    chart_pill, copy,
    kpi_tween::NumberTween,
    morph::{
        MorphSample, ParticleMorphEngine, paint_circle_quad, paint_static_endpoint_halo,
        rgba_with_alpha,
    },
    projection3d::{Camera3D, CameraPreset, ProjectionMode, Vec3},
};
use crate::{Board, provider_icon, style::*};
use aitm::session_clusters::{
    ClusterAxis, ClusterPreset, SessionClusterDataset, SessionClusterPoint,
};
use gpui::{prelude::*, *};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Instant,
};

#[derive(Clone, Copy)]
pub struct ScatterHit {
    pub point_idx: usize,
    pub sx: f32,
    pub sy: f32,
    pub radius: f32,
}

pub struct SessionScatterState {
    pub preset: ClusterPreset,
    pub axes: [ClusterAxis; 3],
    pub log_scale: bool,
    pub color_by_status: bool,
    pub camera_options: bool,
    pub camera: Camera3D,
    pub last_frame: Instant,
    pub dragging: Option<Point<Pixels>>,
    pub drag_moved: bool,
    pub hovered: Option<usize>,
    pub hits: Rc<RefCell<Vec<ScatterHit>>>,
    pub canvas_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub morph: ParticleMorphEngine<([ClusterAxis; 3], bool, bool)>,
    pub plotted_tween: NumberTween,
}

impl Default for SessionScatterState {
    fn default() -> Self {
        let camera = Camera3D {
            center: Vec3::new(0.0, 0.0, 0.0),
            distance: 3.9,
            ..Camera3D::default()
        };
        Self {
            preset: ClusterPreset::ContextToolsTokens,
            axes: ClusterPreset::ContextToolsTokens.axes(),
            log_scale: true,
            color_by_status: false,
            camera_options: false,
            camera,
            last_frame: Instant::now(),
            dragging: None,
            drag_moved: false,
            hovered: None,
            hits: Rc::new(RefCell::new(Vec::new())),
            canvas_bounds: Rc::new(Cell::new(Bounds::default())),
            morph: ParticleMorphEngine::default(),
            plotted_tween: NumberTween::default(),
        }
    }
}

impl SessionScatterState {
    pub fn apply_preset(&mut self, preset: ClusterPreset) {
        self.preset = preset;
        self.axes = preset.axes();
        self.hovered = None;
    }

    pub fn cycle_axis(&mut self, slot: usize) {
        let all = ClusterAxis::ALL;
        let cur = self.axes[slot];
        let pos = all.iter().position(|&a| a == cur).unwrap_or(0);
        self.axes[slot] = all[(pos + 1) % all.len()];
        self.hovered = None;
    }
}

pub fn axis_label(axis: ClusterAxis) -> &'static str {
    match axis {
        ClusterAxis::ContextPct => copy::metric_context_pct(),
        ClusterAxis::ToolCalls => copy::metric_tool_calls(),
        ClusterAxis::FailedCalls => copy::metric_failed_calls(),
        ClusterAxis::TotalTokens => copy::metric_tokens(),
        ClusterAxis::EstimatedCostUsd => copy::metric_cost(),
        ClusterAxis::ObservedTurns => copy::metric_turns(),
    }
}

pub fn preset_label(preset: ClusterPreset) -> &'static str {
    match preset {
        ClusterPreset::ContextToolsTokens => copy::preset_ctx_tools_tokens(),
        ClusterPreset::ContextToolsCost => copy::preset_ctx_tools_cost(),
        ClusterPreset::TokensToolsCost => copy::preset_tokens_tools_cost(),
        ClusterPreset::ContextToolsFailures => copy::preset_ctx_tools_fail(),
    }
}

pub fn format_axis_val(axis: ClusterAxis, val: f64) -> String {
    match axis {
        ClusterAxis::ContextPct => format!("{val:.1}%"),
        ClusterAxis::ToolCalls | ClusterAxis::FailedCalls | ClusterAxis::ObservedTurns => {
            exact_tokens(val.max(0.0).round() as u64)
        }
        ClusterAxis::TotalTokens => tokens(val.max(0.0).round() as u64),
        ClusterAxis::EstimatedCostUsd => usd(val),
    }
}

fn scatter_axes(axes: [ClusterAxis; 3], maxes: Option<[f64; 3]>, log_scale: bool) -> Axes3D {
    Axes3D {
        min: Vec3::new(-0.95, -0.75, -0.95),
        max: Vec3::new(0.95, 0.75, 0.95),
        labels: std::array::from_fn(|i| {
            let axis = axes[i];
            let range = if axis == ClusterAxis::ContextPct {
                // Context is normalized against 100%, even when no session reached it.
                "0 – 100%".into()
            } else if let Some(maxes) = maxes {
                let scale = if log_scale && axis.prefers_log() {
                    copy::scale_log()
                } else {
                    copy::scale_linear()
                };
                let zero = format_axis_val(axis, 0.);
                let max = format_axis_val(axis, maxes[i]);
                format!("{zero} – {max} · {scale}")
            } else {
                "—".into()
            };
            (axis_label(axis), range)
        }),
    }
}

fn normalize_axis(axis: ClusterAxis, val: f64, max_val: f64, log_scale: bool) -> (f32, bool) {
    if axis == ClusterAxis::ContextPct {
        let overflow = val > 100.0;
        let norm = (val / 100.0).clamp(0.0, 1.0) as f32;
        return (norm, overflow);
    }
    if max_val <= 0.0 {
        return (0.0, false);
    }
    let norm = if log_scale && axis.prefers_log() {
        let denom = (1.0 + max_val).ln().max(1e-6);
        ((1.0 + val.max(0.0)).ln() / denom).clamp(0.0, 1.0) as f32
    } else {
        (val / max_val).clamp(0.0, 1.0) as f32
    };
    (norm, false)
}

fn point_color(pt: &SessionClusterPoint, color_by_status: bool) -> u32 {
    if color_by_status {
        if pt.running {
            GREEN
        } else if pt.failed_calls.unwrap_or(0) > 0 {
            AMBER
        } else if pt.context_pct.is_some_and(|p| p >= 80.0) {
            RED
        } else {
            BLUE
        }
    } else {
        provider_icon::resolve(&pt.source, pt.model.as_deref()).color()
    }
}

fn point_world(
    pt: &SessionClusterPoint,
    axes: [ClusterAxis; 3],
    maxes: [f64; 3],
    log_scale: bool,
) -> (Vec3, bool) {
    let (nx, ox) = normalize_axis(
        axes[0],
        pt.axis_value(axes[0]).unwrap_or(0.0),
        maxes[0],
        log_scale,
    );
    let (ny, oy) = normalize_axis(
        axes[1],
        pt.axis_value(axes[1]).unwrap_or(0.0),
        maxes[1],
        log_scale,
    );
    let (nz, oz) = normalize_axis(
        axes[2],
        pt.axis_value(axes[2]).unwrap_or(0.0),
        maxes[2],
        log_scale,
    );
    // Map normalized [0..1]^3 into centered [-0.95..+0.95] world cube.
    let w = Vec3::new(nx * 1.9 - 0.95, ny * 1.5 - 0.75, nz * 1.9 - 0.95);
    (w, ox || oy || oz)
}

pub fn pick_scatter_hit(hits: &[ScatterHit], local: (f32, f32)) -> Option<usize> {
    let mut best: Option<(usize, f32)> = None;
    for hit in hits.iter().rev() {
        let dx = local.0 - hit.sx;
        let dy = local.1 - hit.sy;
        let dist = (dx * dx + dy * dy).sqrt();
        let hit_r = (hit.radius + 5.0).max(9.0);
        if dist <= hit_r && best.is_none_or(|(_, d)| dist < d) {
            best = Some((hit.point_idx, dist));
        }
    }
    best.map(|(idx, _)| idx)
}

#[allow(clippy::too_many_arguments)]
fn emit_scatter_samples(
    ds: &SessionClusterDataset,
    axes: [ClusterAxis; 3],
    maxes: [f64; 3],
    log_scale: bool,
    color_by_status: bool,
    cam: &Camera3D,
    stage_size: (f32, f32),
    budget: usize,
    out: &mut Vec<MorphSample>,
) {
    if ds.points.is_empty() {
        return;
    }
    let ref_w = stage_size.0.max(200.0);
    let ref_h = stage_size.1.max(160.0);
    let step = (ds.points.len() / budget.max(1)).max(1);
    for (i, pt) in ds.points.iter().enumerate().step_by(step) {
        let (world, _) = point_world(pt, axes, maxes, log_scale);
        let ((sx, sy), _) = cam.project_local(world, ref_w, ref_h);
        let col = point_color(pt, color_by_status);
        let mut s = MorphSample::new(
            sx / ref_w,
            sy / ref_h,
            if pt.running { 2.5 } else { 1.6 },
            col,
            if pt.running { 1.0 } else { 0.85 },
            i as u32,
        );
        if pt.running {
            s = s.hero();
        }
        out.push(s);
    }
}

fn scatter_hash(
    axes: [ClusterAxis; 3],
    log_scale: bool,
    color_by_status: bool,
    plotted: usize,
    revision: u64,
) -> u64 {
    let mut h = KeyHasher::default();
    h.push_u64(revision);
    for a in axes {
        h.push_u64(a as u64);
    }
    h.push_u64(u64::from(log_scale));
    h.push_u64(u64::from(color_by_status));
    h.push_u64(plotted as u64);
    h.finish()
}

#[allow(clippy::too_many_arguments)]
pub fn render_session_scatter3d(
    state: &mut SessionScatterState,
    dataset: &SessionClusterDataset,
    selected_session: Option<&(String, String)>,
    revision: u64,
    width: f32,
    reduced: bool,
    w: &Window,
    c: &Context<Board>,
) -> Div {
    let now = Instant::now();
    let dt = now
        .saturating_duration_since(state.last_frame)
        .as_secs_f32();
    state.last_frame = now;
    let cam_moving = state.camera.step(dt, reduced);

    let axes = state.axes;
    let mut maxes = [0.0_f64; 3];
    let mut has_overflow = false;
    for pt in &dataset.points {
        for (slot, &axis) in axes.iter().enumerate() {
            if let Some(v) = pt.axis_value(axis) {
                if v > maxes[slot] {
                    maxes[slot] = v;
                }
                if axis == ClusterAxis::ContextPct && v > 100.0 {
                    has_overflow = true;
                }
            }
        }
    }

    let budget = crate::charts::morph::budget_for_width(width);
    let stage_h = if width < 900.0 { 264.0 } else { 368.0 };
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
    let key = scatter_hash(
        axes,
        state.log_scale,
        state.color_by_status,
        dataset.points.len(),
        revision,
    );
    let cam_snap = state.camera.clone();
    let log_scale = state.log_scale;
    let color_by_status = state.color_by_status;
    state.morph.sync(
        (axes, log_scale, color_by_status),
        key,
        |out| {
            emit_scatter_samples(
                dataset,
                axes,
                maxes,
                log_scale,
                color_by_status,
                &cam_snap,
                stage_size,
                budget,
                out,
            )
        },
        budget,
        now,
        reduced,
    );
    let mframe = state.morph.frame(now, reduced);

    let cov = dataset.coverage;
    let plotted_target = (cov.plotted > 0 || cov.total_sessions == 0).then_some(cov.plotted as f64);
    let (plotted_anim, plotted_moving) = state.plotted_tween.sample(plotted_target, now, reduced);

    if cam_moving || mframe.needs_frame || plotted_moving {
        w.request_animation_frame();
    }

    // Coverage badge with explicit missing-axis breakdown tooltip.
    let cov_label = format!(
        "{} {} / {}",
        copy::scatter_plotted_prefix(),
        plotted_anim.map_or(cov.plotted, |v| v.round() as usize),
        cov.total_sessions
    );
    let cov_tip = format!(
        "{} — X ({}): {} · Y ({}): {} · Z ({}): {}",
        copy::scatter_excluded_missing(),
        axis_label(axes[0]),
        cov.missing_x,
        axis_label(axes[1]),
        cov.missing_y,
        axis_label(axes[2]),
        cov.missing_z,
    );

    // Header row 1: Title + Presets + 1-click Cost Z-axis pill + Coverage badge
    let mut header1 = row()
        .gap(px(6.))
        .flex_wrap()
        .child(txt(copy::scatter_title(), 12.5, TEXT).font_weight(FontWeight::SEMIBOLD))
        .child(
            div()
                .id("scatter-coverage-badge")
                .tooltip(tip(cov_tip))
                .child(status_pill(
                    cov_label,
                    if cov.plotted > 0 { ACCENT } else { AMBER },
                    true,
                )),
        )
        .child(div().flex_1());

    for preset in ClusterPreset::ALL {
        let on = state.axes == preset.axes();
        header1 = header1.child(chart_pill(
            format!("scatter-preset-{preset:?}"),
            preset_label(preset),
            on,
            c,
            move |b, _, _| {
                b.usage.scatter.apply_preset(preset);
            },
        ));
    }

    // Header row 2: Custom axis cyclers + Log/Linear + Color mode + Projection + Camera presets
    let mut header2 = row().gap(px(5.)).flex_wrap();
    for (slot, prefix) in [(0, "X"), (1, "Y"), (2, "Z")] {
        header2 = header2.child(chart_pill(
            format!("scatter-axis-{slot}"),
            format!("{prefix}: {}", axis_label(axes[slot])),
            false,
            c,
            move |b, _, _| {
                b.usage.scatter.cycle_axis(slot);
            },
        ));
    }
    header2 = header2
        .child(div().w(px(1.)).h(px(14.)).bg(rgb(LINE)))
        .child(chart_pill(
            "scatter-scale-log",
            copy::scale_log(),
            state.log_scale,
            c,
            |b, _, _| b.usage.scatter.log_scale = true,
        ))
        .child(chart_pill(
            "scatter-scale-linear",
            copy::scale_linear(),
            !state.log_scale,
            c,
            |b, _, _| b.usage.scatter.log_scale = false,
        ))
        .child(chart_pill(
            "scatter-color-mode",
            if state.color_by_status {
                copy::color_by_status()
            } else {
                copy::color_by_provider()
            },
            state.color_by_status,
            c,
            |b, _, _| b.usage.scatter.color_by_status ^= true,
        ))
        .child(div().flex_1());

    header2 = header2.child(
        chart_pill(
            "scatter-camera-options",
            tr(Msg::ChartsCamera),
            state.camera_options,
            c,
            |b, _, _| b.usage.scatter.camera_options ^= true,
        )
        .aria_expanded(state.camera_options),
    );
    if state.camera_options {
        for (mode, label) in [
            (ProjectionMode::Isometric, copy::projection_iso()),
            (ProjectionMode::Perspective, copy::projection_persp()),
        ] {
            header2 = header2.child(chart_pill(
                format!("scatter-proj-{mode:?}"),
                label,
                state.camera.mode == mode,
                c,
                move |b, _, _| b.usage.scatter.camera.set_mode(mode, b.reduced),
            ));
        }
        header2 = header2.child(div().w(px(1.)).h(px(14.)).bg(rgb(LINE)));
        for (preset, label) in [
            (CameraPreset::Iso, copy::cam_iso()),
            (CameraPreset::Top, copy::cam_top()),
            (CameraPreset::Front, copy::cam_front()),
            (CameraPreset::Side, copy::cam_side()),
        ] {
            header2 = header2.child(chart_pill(
                format!("scatter-cam-{preset:?}"),
                label,
                false,
                c,
                move |b, _, _| b.usage.scatter.camera.apply_preset(preset, b.reduced),
            ));
        }
    }
    header2 = header2.child(chart_pill(
        "scatter-cam-reset",
        copy::cam_reset(),
        false,
        c,
        |b, _, _| {
            b.usage
                .scatter
                .camera
                .set_mode(ProjectionMode::Isometric, b.reduced);
            b.usage
                .scatter
                .camera
                .apply_preset(CameraPreset::Iso, b.reduced);
        },
    ));

    // Prepare draw points
    #[derive(Clone, Copy)]
    struct DrawPt {
        idx: usize,
        world: Vec3,
        color: u32,
        radius: f32,
        running: bool,
        selected: bool,
        overflow: bool,
    }
    let draw_pts: Vec<DrawPt> = dataset
        .points
        .iter()
        .enumerate()
        .map(|(idx, pt)| {
            let (world, overflow) = point_world(pt, axes, maxes, log_scale);
            let is_selected =
                selected_session.is_some_and(|(src, id)| *src == pt.source && *id == pt.session_id);
            let fail_boost = (pt.failed_calls.unwrap_or(0) as f32).ln_1p() * 0.45;
            let radius = (4.0 + fail_boost + if pt.running { 1.2 } else { 0.0 }).clamp(3.8, 7.6);
            DrawPt {
                idx,
                world,
                color: point_color(pt, color_by_status),
                radius,
                running: pt.running,
                selected: is_selected,
                overflow,
            }
        })
        .collect();

    let cam = state.camera.clone();
    let hovered_idx = state.hovered;
    let target_opacity = mframe.target_opacity;
    let morph_payload = state.morph.paint_payload(mframe);
    let show_ctx_warn_plane = axes[0] == ClusterAxis::ContextPct;
    let hits_paint = state.hits.clone();
    let bounds_paint = state.canvas_bounds.clone();
    let bounds_move = state.canvas_bounds.clone();
    let bounds_up = state.canvas_bounds.clone();
    let hits_move = state.hits.clone();
    let hits_click = state.hits.clone();
    let session_keys: Rc<Vec<(String, String)>> = Rc::new(
        dataset
            .points
            .iter()
            .map(|p| (p.source.clone(), p.session_id.clone()))
            .collect(),
    );

    // Precompute accessible hit targets for keyboard, VoiceOver, and background QA clicks.
    struct AccessiblePoint {
        idx: usize,
        sx: f32,
        sy: f32,
        label: String,
        key: (String, String),
    }
    let accessible_targets: Vec<AccessiblePoint> = draw_pts
        .iter()
        .take(40)
        .filter_map(|pt| {
            let p = dataset.points.get(pt.idx)?;
            let ((sx, sy), _) = cam.project_local(pt.world, stage_size.0, stage_size.1);
            if sx < 0.0 || sx > stage_size.0 || sy < 0.0 || sy > stage_size.1 {
                return None;
            }
            Some(AccessiblePoint {
                idx: pt.idx,
                sx,
                sy,
                label: format!("{} · {}", p.label, p.source),
                key: (p.source.clone(), p.session_id.clone()),
            })
        })
        .collect();

    let guides = scatter_axes(
        axes,
        (!dataset.points.is_empty()).then_some(maxes),
        log_scale,
    );
    let axes_description = guides.description();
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
            let origin = bounds.origin;
            let mut hit_buf = hits_paint.borrow_mut();
            hit_buf.clear();

            if target_opacity > 0.02 {
                // 1. 3D bounding cube floor + back-wall grid lines
                let mut grid_path = PathBuilder::stroke(px(0.75));
                for step in 0..=4 {
                    let f = step as f32 / 4.0;
                    let gx = f * 1.9 - 0.95;
                    let gz = f * 1.9 - 0.95;
                    let gy = f * 1.5 - 0.75;
                    // XZ floor
                    let (a, _) = cam.project_px(Vec3::new(gx, -0.75, -0.95), origin, bw, bh);
                    let (b, _) = cam.project_px(Vec3::new(gx, -0.75, 0.95), origin, bw, bh);
                    grid_path.move_to(a);
                    grid_path.line_to(b);
                    let (c_pt, _) = cam.project_px(Vec3::new(-0.95, -0.75, gz), origin, bw, bh);
                    let (d_pt, _) = cam.project_px(Vec3::new(0.95, -0.75, gz), origin, bw, bh);
                    grid_path.move_to(c_pt);
                    grid_path.line_to(d_pt);
                    // Back XY wall (z = -0.95)
                    let (e_pt, _) = cam.project_px(Vec3::new(-0.95, gy, -0.95), origin, bw, bh);
                    let (f_pt, _) = cam.project_px(Vec3::new(0.95, gy, -0.95), origin, bw, bh);
                    grid_path.move_to(e_pt);
                    grid_path.line_to(f_pt);
                    // Side YZ wall (x = -0.95)
                    let (g_pt, _) = cam.project_px(Vec3::new(-0.95, gy, -0.95), origin, bw, bh);
                    let (h_pt, _) = cam.project_px(Vec3::new(-0.95, gy, 0.95), origin, bw, bh);
                    grid_path.move_to(g_pt);
                    grid_path.line_to(h_pt);
                }
                if let Ok(path) = grid_path.build() {
                    w.paint_path(path, rgba_with_alpha(BORDER_SUBTLE, 0.72 * target_opacity));
                }

                guides.paint_lines(&cam, bounds, target_opacity, w);

                // Subtle 80% context warning guide line on floor when X = Context %
                if show_ctx_warn_plane {
                    let wx = 0.80 * 1.9 - 0.95;
                    let mut warn = PathBuilder::stroke(px(1.0)).dash_array(&[px(4.0), px(4.0)]);
                    let (a, _) = cam.project_px(Vec3::new(wx, -0.75, -0.95), origin, bw, bh);
                    let (b, _) = cam.project_px(Vec3::new(wx, -0.75, 0.95), origin, bw, bh);
                    warn.move_to(a);
                    warn.line_to(b);
                    if let Ok(path) = warn.build() {
                        w.paint_path(path, rgba_with_alpha(AMBER, 0.35 * target_opacity));
                    }
                }

                // 2. Depth-sort all plotted spheres back-to-front
                let mut projected: Vec<(DrawPt, (f32, f32), f32)> = draw_pts
                    .iter()
                    .map(|&pt| {
                        let (loc, depth) = cam.project_local(pt.world, bw, bh);
                        (pt, loc, depth)
                    })
                    .collect();
                projected.sort_by(|a, b| b.2.total_cmp(&a.2));

                let mut hovered_world: Option<(DrawPt, (f32, f32))> = None;

                for (pt, (sx, sy), depth) in projected {
                    let depth_scale = (3.9 / depth.max(1.2)).clamp(0.76, 1.25);
                    let r = pt.radius * depth_scale;
                    let is_hov = hovered_idx == Some(pt.idx);

                    if pt.running || pt.selected {
                        paint_circle_quad(
                            w,
                            origin,
                            sx,
                            sy,
                            r * 2.1,
                            pt.color,
                            0.18 * target_opacity,
                        );
                    }
                    // Dark crisp rim + glowing core sphere
                    paint_circle_quad(w, origin, sx, sy, r + 1.0, BG, 0.78 * target_opacity);
                    paint_circle_quad(
                        w,
                        origin,
                        sx,
                        sy,
                        r,
                        pt.color,
                        if is_hov || pt.selected || pt.running {
                            0.98 * target_opacity
                        } else {
                            0.84 * target_opacity
                        },
                    );
                    if pt.overflow {
                        w.paint_quad(quad(
                            Bounds::new(
                                origin + point(px(sx - r - 1.2), px(sy - r - 1.2)),
                                size(px((r + 1.2) * 2.0), px((r + 1.2) * 2.0)),
                            ),
                            px(r + 1.2),
                            transparent_black(),
                            px(1.1),
                            rgba_with_alpha(AMBER, 0.85 * target_opacity),
                            BorderStyle::default(),
                        ));
                    }
                    if pt.selected {
                        paint_static_endpoint_halo(w, origin, sx, sy, ACCENT, target_opacity);
                    }

                    if is_hov || (pt.selected && hovered_idx.is_none()) {
                        hovered_world = Some((pt, (sx, sy)));
                    }

                    hit_buf.push(ScatterHit {
                        point_idx: pt.idx,
                        sx,
                        sy,
                        radius: r,
                    });
                }

                // 3. Orthogonal 3D drop-lines for hovered session so coordinates read cleanly!
                if let Some((pt, (sx, sy))) = hovered_world {
                    let mut drops = PathBuilder::stroke(px(1.1)).dash_array(&[px(3.0), px(3.0)]);
                    let p_px = origin + point(px(sx), px(sy));
                    let (floor_pt, _) =
                        cam.project_px(Vec3::new(pt.world.x, -0.75, pt.world.z), origin, bw, bh);
                    let (xy_pt, _) =
                        cam.project_px(Vec3::new(pt.world.x, pt.world.y, -0.95), origin, bw, bh);
                    let (yz_pt, _) =
                        cam.project_px(Vec3::new(-0.95, pt.world.y, pt.world.z), origin, bw, bh);
                    for target in [floor_pt, xy_pt, yz_pt] {
                        drops.move_to(p_px);
                        drops.line_to(target);
                    }
                    if let Ok(path) = drops.build() {
                        w.paint_path(path, rgba_with_alpha(TEXT_SOFT, 0.52 * target_opacity));
                    }
                    paint_static_endpoint_halo(w, origin, sx, sy, pt.color, target_opacity);
                }
            }

            // 4. Particle-Morph swarm & settle ripple overlay
            morph_payload.paint(bounds, w);
            let marks = hit_buf.iter().map(|hit| {
                Bounds::new(point(hit.sx, hit.sy), size(0., 0.)).dilate(hit.radius + 2.)
            });
            guides.paint_labels(&cam, bounds, marks, w, c);
        },
    )
    .size_full();

    let mut stage = div()
        .id("usage-scatter-3d")
        .accessibility_id("usage-scatter-3d")
        .aria_description(axes_description)
        .debug_selector(|| "usage-scatter-3d".into())
        .relative()
        .w_full()
        .h(px(stage_h))
        .rounded(px(6.))
        .bg(rgb(BG))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .overflow_hidden()
        .cursor_grab()
        .on_mouse_down(
            MouseButton::Left,
            c.listener(|b, e: &MouseDownEvent, _, _| {
                b.usage.scatter.dragging = Some(e.position);
                b.usage.scatter.drag_moved = false;
            }),
        )
        .on_mouse_move(c.listener(move |b, e: &MouseMoveEvent, _, c| {
            if let Some(prev) = b.usage.scatter.dragging {
                let dx = f32::from(e.position.x - prev.x);
                let dy = f32::from(e.position.y - prev.y);
                if dx.abs() + dy.abs() > 1.5 {
                    b.usage.scatter.drag_moved = true;
                }
                b.usage.scatter.camera.orbit_drag(dx, dy, b.reduced);
                b.usage.scatter.dragging = Some(e.position);
                c.notify();
            } else {
                let bounds = bounds_move.get();
                let local = (
                    f32::from(e.position.x - bounds.origin.x),
                    f32::from(e.position.y - bounds.origin.y),
                );
                let picked = pick_scatter_hit(&hits_move.borrow(), local);
                if b.usage.scatter.hovered != picked {
                    b.usage.scatter.hovered = picked;
                    c.notify();
                }
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            c.listener(move |b, e: &MouseUpEvent, _, c| {
                let was_click =
                    b.usage.scatter.dragging.take().is_some() && !b.usage.scatter.drag_moved;
                if was_click {
                    let bounds = bounds_up.get();
                    let local = (
                        f32::from(e.position.x - bounds.origin.x),
                        f32::from(e.position.y - bounds.origin.y),
                    );
                    if let Some(idx) = pick_scatter_hit(&hits_click.borrow(), local)
                        && let Some(key) = session_keys.get(idx).cloned()
                    {
                        b.open_session_detail_from_usage(key);
                        c.notify();
                    }
                }
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            c.listener(|b, _, _, _| {
                b.usage.scatter.dragging = None;
            }),
        )
        .on_hover(c.listener(|b, hovered: &bool, _, c| {
            if !*hovered && b.usage.scatter.hovered.is_some() {
                b.usage.scatter.hovered = None;
                c.notify();
            }
        }))
        .on_scroll(c.listener(|b, e: &ScrollEvent, _, c| {
            let dy = match e.delta {
                ScrollDelta::Lines(p) => p.y * 0.08,
                ScrollDelta::Pixels(p) => f32::from(p.y) * 0.0025,
            };
            if dy.abs() > 1e-4 {
                b.usage.scatter.camera.zoom_by(dy, b.reduced);
                c.stop_propagation();
                c.notify();
            }
        }))
        .child(stage_canvas);

    for AccessiblePoint {
        idx,
        sx,
        sy,
        label: accessible_name,
        key,
    } in accessible_targets
    {
        stage = stage.child(
            raw_control(
                format!("scatter-pt-{idx}"),
                accessible_name,
                false,
                c,
                move |b, _, c| {
                    b.usage.scatter.hovered = Some(idx);
                    b.open_session_detail_from_usage(key.clone());
                    c.notify();
                },
            )
            .absolute()
            .left(px(sx - 8.0))
            .top(px(sy - 8.0))
            .size(px(16.0))
            .rounded_full()
            .bg(transparent_black())
            .border_color(transparent_black())
            .on_hover(c.listener(move |b, hovered: &bool, _, c| {
                if *hovered {
                    b.usage.scatter.hovered = Some(idx);
                    c.notify();
                } else if b.usage.scatter.hovered == Some(idx) {
                    b.usage.scatter.hovered = None;
                    c.notify();
                }
            })),
        );
    }

    let stage = stage.when(dataset.points.is_empty(), |d| {
        d.child(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .px(px(20.))
                .child(txt(copy::scatter_empty(), 12., SUB).whitespace_normal()),
        )
    });

    // Bottom hovered (or selected) session reading bar OR legend
    let active_idx = state.hovered.or_else(|| {
        selected_session.and_then(|(src, id)| {
            dataset
                .points
                .iter()
                .position(|p| p.source == *src && p.session_id == *id)
        })
    });
    let reading_bar = if let Some(idx) = active_idx
        && let Some(pt) = dataset.points.get(idx)
    {
        let x_str = pt
            .axis_value(axes[0])
            .map_or_else(|| "—".into(), |v| format_axis_val(axes[0], v));
        let y_str = pt
            .axis_value(axes[1])
            .map_or_else(|| "—".into(), |v| format_axis_val(axes[1], v));
        let z_str = pt
            .axis_value(axes[2])
            .map_or_else(|| "—".into(), |v| format_axis_val(axes[2], v));
        let model_tag = pt.model.as_deref().unwrap_or(&pt.source);
        row()
            .id("usage-scatter-reading")
            .debug_selector(|| "usage-scatter-reading".into())
            .gap(px(8.))
            .flex_wrap()
            .child(dot(point_color(pt, color_by_status)))
            .child(txt(pt.label.clone(), 11.5, TEXT).font_weight(FontWeight::SEMIBOLD))
            .child(mono(format!("{} · {model_tag}", pt.source), 10.5, SUB))
            .when(pt.running, |r| {
                r.child(tag(copy::scatter_running_badge(), GREEN))
            })
            .child(mono(
                format!(
                    "{}: {x_str} · {}: {y_str} · {}: {z_str}",
                    axis_label(axes[0]),
                    axis_label(axes[1]),
                    axis_label(axes[2]),
                ),
                11.,
                ACCENT,
            ))
            .child(div().flex_1())
            .child(txt(copy::scatter_click_detail(), 10.5, SUB))
            .into_any_element()
    } else {
        row()
            .gap(px(10.))
            .flex_wrap()
            .child(txt(copy::scatter_hint(), 10.5, SUB))
            .child(div().flex_1())
            .when(has_overflow, |r| {
                r.child(txt(copy::scatter_overflow_note(), 10.5, AMBER))
            })
            .into_any_element()
    };

    col()
        .mx(px(14.))
        .mb(px(6.))
        .p(px(10.))
        .gap(px(7.))
        .rounded(px(8.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .child(header1)
        .child(header2)
        .child(stage)
        .child(reading_bar)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn scatter_axis_labels_follow_presets_cyclers_and_scale() {
        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                let mut state = SessionScatterState::default();
                let maxes = Some([83., 12., 535.024872299998]);
                let initial = scatter_axes(state.axes, maxes, true);
                assert_eq!(
                    initial.labels.each_ref().map(|l| l.0),
                    [
                        copy::metric_context_pct(),
                        copy::metric_tool_calls(),
                        copy::metric_tokens()
                    ]
                );
                assert_eq!(initial.labels[0].1, "0 – 100%");
                assert!(initial.labels[1].1.ends_with(copy::scale_log()));
                state.apply_preset(ClusterPreset::TokensToolsCost);
                let cost = scatter_axes(state.axes, maxes, false);
                assert_eq!(cost.labels[0].0, copy::metric_tokens());
                assert_eq!(cost.labels[2].0, copy::metric_cost());
                assert!(cost.labels[2].1.contains("$535.02"));
                assert!(cost.labels[2].1.ends_with(copy::scale_linear()));
                assert_eq!(scatter_axes(state.axes, None, false).labels[2].1, "—");
                state.cycle_axis(1);
                state.cycle_axis(2);
                let custom = scatter_axes(state.axes, maxes, true);
                assert_eq!(custom.labels[1].0, copy::metric_failed_calls());
                assert_eq!(custom.labels[2].0, copy::metric_turns());
            });
        }
    }
}
