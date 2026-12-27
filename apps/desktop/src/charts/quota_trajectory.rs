//! Chart 1-3: Subscription Quota 2D Consumption Trajectory.
//!
//! Visually faithful to the reference video:
//! - Crisp vertical `linear_gradient` area fade under the verified provider curve.
//! - Dashed diagonal ideal-pace reference line & dashed projected-exhaustion ray.
//! - Glowing white-ringed active endpoint halo (`0%` idle CPU at rest + finite settle ripple).
//! - Particle-Morph transition when switching quota windows (`5h ↔ Weekly ↔ Model`)
//!   on explicit selection. Numeric labels always show the selected reading.
//! - Strict Product Goal #4 compliance: optional local-activity timing overlay is
//!   OFF by default, sits in a separate bottom strip, and never maps onto quota %.
use super::{
    KeyHasher, chart_pill, copy,
    morph::{
        MorphSample, ParticleMorphEngine, paint_circle_quad, paint_static_endpoint_halo,
        rgba_with_alpha,
    },
};
use crate::{Board, style::*};
use aitm::usage::{
    quota_attribution::{ReportedWindowStatus, ReportedWindowSummary},
    quota_history::{ProjectionKind, QuotaProvenance, QuotaTrajectory, QuotaTrajectoryPoint},
    subscriptions::Provider,
};
use gpui::{prelude::*, *};
use std::{cell::Cell, rc::Rc, time::Instant};

#[derive(Default)]
pub struct QuotaChartState {
    pub selected_window: Option<String>,
    pub choice: (aitm::usage::quota_attribution::WindowFilter, Option<String>),
    pub options_open: bool,
    pub show_local_overlay: bool,
    pub bg_auto_track: bool,
    pub hovered_point: Option<usize>,
    pub morph: ParticleMorphEngine<()>,
    pub plot_bounds: Rc<Cell<Bounds<Pixels>>>,
}

/// The active provider sample is the only source of a current percentage.
/// Historical points may come from a different observation channel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Reading {
    Current(f64),
    Previous(f64, i64),
    Unknown,
}
impl Reading {
    pub(crate) fn new(summary: &ReportedWindowSummary, checked: i64, now: i64) -> Self {
        let Some(value) = summary
            .used_percent
            .filter(|v| v.is_finite() && (0.0..=100.0).contains(v))
        else {
            return Self::Unknown;
        };
        if checked > now || checked <= 0 {
            return Self::Unknown;
        }
        match summary.status {
            ReportedWindowStatus::Measured => Self::Current(value),
            ReportedWindowStatus::Stale | ReportedWindowStatus::Elapsed => {
                Self::Previous(value, checked)
            }
            ReportedWindowStatus::Unavailable => Self::Unknown,
        }
    }

    fn notice(self) -> Option<String> {
        match self {
            Self::Current(_) => None,
            Self::Unknown => Some(tr(Msg::UsageCurrentUnknown).into()),
            Self::Previous(pct, ts) => {
                let at = chrono::DateTime::from_timestamp(ts, 0)
                    .map(|v| {
                        v.with_timezone(&chrono::Local)
                            .format("%Y-%m-%d %H:%M:%S %:z")
                            .to_string()
                    })
                    .unwrap_or_else(|| "—".into());
                Some(format!(
                    "{}  ·  ○ {} {pct:.1}%  ·  {at}",
                    tr(Msg::UsageCurrentUnknown),
                    tr(Msg::QuotaLastVerified)
                ))
            }
        }
    }
}

/// Never round a positive reading to zero or a near-limit reading to exhaustion.
pub(crate) fn percent_value(v: f64) -> String {
    let rounded = format!("{v:.1}");
    match rounded.as_str() {
        "0.0" if v > 0. => "<0.1".into(),
        "100.0" if v < 100. => ">99.9".into(),
        _ => rounded,
    }
}

/// Provider readings use the same scale in both panes. A forecast has its own tone.
pub(crate) fn measured_tone(pct: f64) -> u32 {
    if pct >= 100. {
        RED
    } else if pct >= 80. {
        AMBER
    } else {
        ACCENT
    }
}

const PLOT_TOP: f32 = 8.;
const PLOT_BOTTOM: f32 = 6.;
const GRIDLINE_HEIGHT: f32 = 1.;

fn quota_y(height: f32, percent: f32) -> f32 {
    let span = (height - PLOT_TOP - PLOT_BOTTOM).max(1.);
    PLOT_TOP + span * (1. - (percent / 100.).clamp(0., 1.))
}

fn format_clock_short(ts_sec: i64, span_minutes: i64) -> String {
    chrono::DateTime::from_timestamp(ts_sec, 0)
        .map(|dt| {
            let local = dt.with_timezone(&chrono::Local);
            if span_minutes <= 1440 {
                local.format("%H:%M").to_string()
            } else {
                local.format("%m-%d %H:%M").to_string()
            }
        })
        .unwrap_or_else(|| "—".into())
}

/// Keep each annotation over its own time coordinate. Near an edge, shift the
/// text inside the plot. Use a second lane only if the two labels would collide.
fn annotation_positions(width: f32, now: f32, end: Option<f32>) -> (f32, Option<(f32, bool)>) {
    let anchor =
        |x: f32, span: f32| (x.clamp(0., 1.) * width - span / 2.).clamp(0., (width - span).max(0.));
    let current = anchor(now, 100.);
    (
        current,
        end.map(|f| {
            let x = anchor(f, 110.);
            (x, x < current + 104.)
        }),
    )
}

/// Emit glowing phosphor micro-particles along the verified trajectory curve and gradient ribbon.
pub fn emit_trajectory_samples(
    traj: &QuotaTrajectory,
    color: u32,
    budget: usize,
    out: &mut Vec<MorphSample>,
) {
    let fresh: Vec<&QuotaTrajectoryPoint> = traj.points.iter().filter(|p| !p.stale).collect();
    if fresh.is_empty() {
        // Sample faint particles along the ideal pace diagonal when empty.
        for i in 0..budget.min(120) {
            let f = i as f32 / 119.0;
            out.push(MorphSample::new(f, 1.0 - f, 1.0, MUTED, 0.45, i as u32));
        }
        return;
    }

    if fresh.len() == 1 {
        let pt = fresh[0];
        let px = pt.elapsed_fraction as f32;
        let py = (1.0 - pt.used_percent as f32 / 100.0).clamp(0.02, 0.98);
        let n = budget.clamp(160, 320);
        for i in 0..n {
            let f = i as f32 / (n - 1).max(1) as f32;
            // Subtle particle stream from origin up to the single verified point + halo cluster.
            let x = px * f;
            let y = 1.0 - (1.0 - py) * f;
            let is_end = i + 1 == n;
            let mut s = MorphSample::new(
                x,
                y,
                if is_end { 2.8 } else { 1.15 },
                color,
                if is_end { 1.0 } else { 0.45 + 0.45 * f },
                i as u32,
            );
            if is_end {
                s = s.hero();
            }
            out.push(s);
        }
        return;
    }

    // Multi-point curve: densely sample along segments + luminous mist directly beneath curve.
    let curve_budget = (budget * 2) / 3;
    let segs = fresh.len() - 1;
    let per_seg = (curve_budget / segs.max(1)).max(8);

    for (seg_idx, pair) in fresh.windows(2).enumerate() {
        let x0 = pair[0].elapsed_fraction as f32;
        let y0 = (1.0 - pair[0].used_percent as f32 / 100.0).clamp(0.02, 0.98);
        let x1 = pair[1].elapsed_fraction as f32;
        let y1 = (1.0 - pair[1].used_percent as f32 / 100.0).clamp(0.02, 0.98);
        for k in 0..per_seg {
            let f = k as f32 / per_seg as f32;
            let x = x0 + (x1 - x0) * f;
            let y = y0 + (y1 - y0) * f;
            let is_last = seg_idx + 1 == segs && k + 1 == per_seg;
            let mut s = MorphSample::new(
                x,
                y,
                if is_last {
                    2.9
                } else if k == 0 {
                    2.0
                } else {
                    1.3
                },
                color,
                if is_last { 1.0 } else { 0.9 },
                (seg_idx as u32) * 100 + k as u32,
            );
            if is_last || k == 0 {
                s = s.hero();
            }
            out.push(s);
            // Area mist below curve (matches the video's soft gradient sand cloud)
            if k % 2 == 0 {
                let depth = ((k * 7 + seg_idx * 13) % 11) as f32 / 10.0;
                let ay = (y + (1.0 - y) * depth * 0.65).clamp(0.02, 0.99);
                out.push(MorphSample::new(
                    x,
                    ay,
                    0.95,
                    color,
                    (0.50 * (1.0 - depth * 0.7)).clamp(0.12, 0.55),
                    (seg_idx as u32) * 100 + k as u32,
                ));
            }
        }
    }
}

fn traj_hash(provider: Provider, window_key: &str, traj: &QuotaTrajectory) -> u64 {
    let mut h = KeyHasher::default();
    h.push_u64(match provider {
        Provider::Codex => 1,
        Provider::Claude => 2,
        Provider::Antigravity => 3,
        Provider::Grok => 4,
        Provider::Copilot => 5,
    });
    h.push_str(window_key);
    h.push_u64(traj.window_start_sec as u64);
    h.push_u64(traj.window_end_sec as u64);
    h.push_u64(traj.points.len() as u64);
    if let Some(last) = traj.points.last() {
        h.push_u64(last.observed_at_sec as u64);
        h.push_u64((last.used_percent * 10.0).round() as u64);
    }
    h.finish()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn render_quota_trajectory(
    provider: Provider,
    state: &mut QuotaChartState,
    checked: i64,
    active_window_badge: &str,
    active_key: &str,
    reading: Reading,
    trajectory: Option<&QuotaTrajectory>,
    local_bins: &[(f32, f32)], // optional normalized (x_frac, height_frac) timing bars
    width: f32,
    reduced: bool,
    w: &Window,
    c: &Context<Board>,
) -> Div {
    let now = Instant::now();

    let mut header = row()
        .gap(px(7.))
        .flex_wrap()
        .child(
            txt(active_window_badge.to_owned(), 12.5, TEXT)
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_normal()
                .max_w_full(),
        )
        .child(div().flex_1());
    let overlay_on = state.show_local_overlay;
    let active_options = overlay_on || state.bg_auto_track;
    let options_label = format!(
        "{} · {}",
        aitm::usage::quota_attribution::provider_label(provider),
        tr(Msg::CommonDetails)
    );
    header = header.child(
        chart_pill(
            format!("quota-options-{provider:?}"),
            tr(Msg::CommonDetails),
            state.options_open || active_options,
            c,
            move |b, _, _| b.usage.quota_chart_mut(provider).options_open ^= true,
        )
        .aria_expanded(state.options_open)
        .aria_label(options_label),
    );
    if state.options_open {
        header = header.child(chart_pill(
            format!("quota-local-overlay-{provider:?}"),
            copy::trajectory_local_overlay(),
            overlay_on,
            c,
            move |b, _, _| {
                b.usage.quota_chart_mut(provider).show_local_overlay ^= true;
            },
        ));

        let bg_on = state.bg_auto_track;
        header = header.child(chart_pill(
            format!("quota-bg-track-{provider:?}"),
            if bg_on {
                copy::trajectory_bg_refresh_on()
            } else {
                copy::trajectory_bg_refresh_off()
            },
            bg_on,
            c,
            move |b, _, _| {
                b.usage.quota_chart_mut(provider).bg_auto_track ^= true;
            },
        ));
    } else if state.bg_auto_track {
        header = header.child(tag(copy::trajectory_bg_refresh_on(), ACCENT));
    }
    let verified = matches!(reading, Reading::Current(_));
    let notice = reading.notice().map(|label| {
        txt(label.clone(), 12., AMBER)
            .font_weight(FontWeight::SEMIBOLD)
            .whitespace_normal()
            .w_full()
            .flex_none()
            .id(format!("quota-history-{provider:?}"))
            .role(Role::Label)
            .accessibility_id(format!("quota-history-{provider:?}"))
            .aria_label(label)
    });
    let Some(traj) = trajectory else {
        state.morph = ParticleMorphEngine::default();
        return col()
            .mx(px(14.))
            .my(px(6.))
            .p(px(10.))
            .gap(px(6.))
            .rounded(px(8.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(header)
            .children(notice)
            .when_some(
                match reading {
                    Reading::Current(v) => Some(v),
                    _ => None,
                },
                |d, v| {
                    d.child(txt(
                        format!(
                            "{} · {}",
                            fmt(Msg::UsageSubPctUsed, &[("pct", &percent_value(v))]),
                            fmt(Msg::UsageQuotaPctLeft, &[("pct", &percent_value(100. - v))])
                        ),
                        12.,
                        measured_tone(v),
                    ))
                },
            )
            .child(
                txt(copy::trajectory_bounds_unavailable(), 11.5, SUB)
                    .whitespace_normal()
                    .max_w_full(),
            );
    };

    let line_color = match reading {
        Reading::Current(v) => measured_tone(v),
        _ => MUTED,
    };
    let budget = crate::charts::morph::budget_for_width(width);
    let key = traj_hash(provider, active_key, traj);
    state.morph.sync(
        (),
        key,
        |out| emit_trajectory_samples(traj, line_color, budget, out),
        budget,
        now,
        reduced,
    );
    let mframe = state.morph.frame(now, reduced);

    if mframe.needs_frame {
        w.request_animation_frame();
    }

    // Keep the state of the forecast separate from the observed percentage.
    let (proj_label, proj_color) = match traj.projection.kind {
        ProjectionKind::Unavailable => (copy::trajectory_empty().to_owned(), SUB),
        ProjectionKind::TooEarly => (tr(Msg::QuotaInsufficient).to_owned(), SUB),
        ProjectionKind::FlatNoRecentBurn => (copy::trajectory_flat_burn().to_owned(), GREEN),
        ProjectionKind::SingleSampleWindowAvg | ProjectionKind::RecentBurnRate => {
            if let Some(ex_sec) = traj.projection.projected_exhaustion_sec
                && ex_sec < traj.window_end_sec
            {
                let at_str = format_clock_short(ex_sec, i64::MAX);
                (format!("{} · {at_str}", tr(Msg::QuotaExpected)), AMBER)
            } else if let Some(end_pct) = traj.projection.projected_end_percent {
                (copy::trajectory_projected_reset(end_pct), GREEN)
            } else {
                (copy::trajectory_too_early().to_owned(), SUB)
            }
        }
    };

    let reached = matches!(reading, Reading::Current(v) if v >= 100.);
    let (proj_label, proj_color) = if reached {
        (tr(Msg::QuotaReached).to_owned(), RED)
    } else {
        (proj_label, proj_color)
    };
    let evidence = fmt(
        Msg::QuotaEvidence,
        &[
            ("rpc", &traj.rpc_count.to_string()),
            ("logs", &traj.rollout_count.to_string()),
        ],
    );
    let elapsed = format!("{:.1}%", traj.elapsed_fraction * 100.);
    let mut summary = col().gap(px(4.));
    if let Reading::Current(v) = reading {
        let used = format!("{}%", percent_value(v));
        let remaining = fmt(
            Msg::UsageQuotaPctLeft,
            &[("pct", &percent_value((100. - v).max(0.)))],
        );
        let reset = fmt(
            Msg::UsageQuotaResetAtLine,
            &[("ts", &format_clock_short(traj.window_end_sec, i64::MAX))],
        );
        summary = summary.child(
            row()
                .debug_selector(|| format!("quota-kpis-{provider:?}-{active_key}-{used}-{elapsed}"))
                .gap(px(12.))
                .flex_wrap()
                .child(
                    row()
                        .gap(px(5.))
                        .child(txt(copy::trajectory_used_label(), 11.5, SUB))
                        .child(mono(used, 16., line_color).font_weight(FontWeight::SEMIBOLD)),
                )
                .child(txt(remaining, 12., TEXT_SOFT))
                .child(
                    txt(proj_label, 12., proj_color)
                        .font_weight(FontWeight::SEMIBOLD)
                        .max_w_full()
                        .whitespace_normal(),
                )
                .child(txt(reset, 11.5, TEXT_SOFT)),
        );
    }
    if state.options_open {
        let mut details = format!(
            "{evidence} · {} {}",
            tr(Msg::UsageSubLastChecked),
            chrono::DateTime::from_timestamp(checked, 0)
                .map(|at| at
                    .with_timezone(&chrono::Local)
                    .format("%Y-%m-%d %H:%M %:z")
                    .to_string())
                .unwrap_or_else(|| "—".into())
        );
        if verified && !reached {
            let method = if traj.projection.sample_count >= 2 {
                fmt(
                    Msg::QuotaMethod,
                    &[("n", &traj.projection.sample_count.to_string())],
                )
            } else {
                tr(Msg::QuotaRequirements).to_owned()
            };
            details.push_str(&format!("\n{method}"));
            if let Some(ex) = traj
                .projection
                .projected_exhaustion_sec
                .filter(|ex| *ex < traj.window_end_sec)
            {
                details.push_str(&format!(
                    " · {}",
                    fmt(
                        Msg::UsageEarly,
                        &[("gap", &copy::countdown_short(traj.window_end_sec - ex))]
                    )
                ));
            }
        }
        summary = summary.child(
            txt(details.clone(), 11.5, SUB)
                .whitespace_normal()
                .w_full()
                .id(format!("quota-evidence-{provider:?}"))
                .role(Role::Label)
                .aria_label(details),
        );
    }
    let collapsed = traj.points.len() < 2 && !state.options_open && !overlay_on;
    if collapsed {
        return col()
            .mx(px(14.))
            .my(px(5.))
            .px(px(10.))
            .py(px(6.))
            .gap(px(3.))
            .rounded(px(7.))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .debug_selector(move || format!("quota-condensed-{provider:?}"))
            .child(header)
            .children(notice)
            .child(summary);
    }

    // Immutable canvas payload (compact height on <960px keeps layout crisp without crushing plot)
    let short = f32::from(w.viewport_size().height) <= 620.;
    let plot_h = if short {
        110.0_f32
    } else if width < 960. {
        118.0
    } else {
        152.0
    };
    let points_draw = traj.points.clone();
    let points_hover = traj.points.clone();
    let elapsed_frac = traj.elapsed_fraction as f32;
    let proj_ex = traj.projection.projected_exhaustion_sec;
    let proj_end = traj.projection.projected_end_percent;
    let proj_kind = if verified {
        traj.projection.kind
    } else {
        ProjectionKind::Unavailable
    };
    let clock_sec = traj.now_sec;
    let w_start = traj.window_start_sec;
    let w_end = traj.window_end_sec;
    let target_opacity = mframe.target_opacity;
    let morph_payload = state.morph.paint_payload(mframe);
    let local_bars: Vec<(f32, f32)> = if overlay_on {
        local_bins.to_vec()
    } else {
        Vec::new()
    };
    let hovered_pt = state.hovered_point;
    let bounds_cell = state.plot_bounds.clone();
    let bounds_move = state.plot_bounds.clone();

    let graph = canvas(
        move |bounds, _, _| {
            bounds_cell.set(bounds);
        },
        move |bounds, _, w, _| {
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);
            if bw <= 6.0 || bh <= 6.0 {
                return;
            }
            let origin = bounds.origin;
            let ph = quota_y(bh, 0.) - PLOT_TOP;
            let xy = |frac_x: f32, pct_y: f32| -> Point<Pixels> {
                let x = frac_x.clamp(0.0, 1.0) * bw;
                origin + point(px(x), px(quota_y(bh, pct_y)))
            };
            let base_y = xy(0., 0.).y;

            // 1. Horizontal grid hairlines (0%, 50%, 80% warning, 100%)
            for (pct, col_hex, alpha) in [
                (0.0_f32, CONTROL_BORDER, 0.9),
                (50.0, BORDER_SUBTLE, 0.7),
                (80.0, AMBER, 0.28),
                (100.0, BORDER_SUBTLE, 0.8),
            ] {
                w.paint_quad(fill(
                    Bounds::new(xy(0., pct), size(px(bw), px(GRIDLINE_HEIGHT))),
                    rgba_with_alpha(col_hex, alpha),
                ));
            }

            // 2. Dashed Ideal Even-Pace Diagonal (0%, 0%) -> (100%, 100%)
            let mut pace = PathBuilder::stroke(px(1.1)).dash_array(&[px(4.0), px(4.0)]);
            pace.move_to(xy(0.0, 0.0));
            pace.line_to(xy(1.0, 100.0));
            if let Ok(path) = pace.build() {
                w.paint_path(path, rgba_with_alpha(MUTED, 0.55));
            }

            // 3. Vertical "Now" indicator hairline
            let now_x = elapsed_frac.clamp(0.0, 1.0) * bw;
            if (w_start..w_end).contains(&clock_sec) {
                let mut guide = PathBuilder::stroke(px(1.)).dash_array(&[px(4.), px(3.)]);
                guide.move_to(origin + point(px(now_x), px(PLOT_TOP)));
                guide.line_to(origin + point(px(now_x), px(PLOT_TOP + ph)));
                if let Ok(path) = guide.build() {
                    w.paint_path(path, rgba_with_alpha(TEXT_SOFT, 0.72));
                }
            }

            // 4. Optional Local-Activity Timing Overlay (strictly bottom 18% independent band)
            if !local_bars.is_empty() && target_opacity > 0.02 {
                let strip_h = ph * 0.18;
                let bar_w = (bw / (local_bars.len().max(12) as f32) * 0.62).clamp(2.0, 10.0);
                for &(fx, h_frac) in &local_bars {
                    let h = (h_frac.clamp(0.0, 1.0) * strip_h).max(1.0);
                    let lx = fx.clamp(0.0, 1.0) * bw - bar_w * 0.5;
                    w.paint_quad(fill(
                        Bounds::new(
                            point(origin.x + px(lx), base_y - px(h)),
                            size(px(bar_w), px(h)),
                        ),
                        rgba_with_alpha(VIOLET, 0.28 * target_opacity),
                    ));
                }
            }

            // 5. Crisp Observed Trajectory Curve + Vertical Linear Gradient Fill
            if target_opacity > 0.01 {
                let fresh: Vec<(usize, &QuotaTrajectoryPoint)> = points_draw
                    .iter()
                    .enumerate()
                    .filter(|(_, p)| !p.stale)
                    .collect();

                if fresh.len() >= 2 {
                    // Vertical linear gradient fill under observed segment (reference video signature!)
                    let mut area = PathBuilder::fill();
                    let first = xy(
                        fresh[0].1.elapsed_fraction as f32,
                        fresh[0].1.used_percent as f32,
                    );
                    area.move_to(point(first.x, base_y));
                    area.line_to(first);
                    for (_, pt) in &fresh[1..] {
                        area.line_to(xy(pt.elapsed_fraction as f32, pt.used_percent as f32));
                    }
                    let last = xy(
                        fresh[fresh.len() - 1].1.elapsed_fraction as f32,
                        fresh[fresh.len() - 1].1.used_percent as f32,
                    );
                    area.line_to(point(last.x, base_y));
                    area.close();
                    if let Ok(path) = area.build() {
                        let grad = linear_gradient(
                            180.0,
                            linear_color_stop(
                                rgba_with_alpha(line_color, 0.28 * target_opacity),
                                0.0,
                            ),
                            linear_color_stop(rgba_with_alpha(line_color, 0.0), 1.0),
                        );
                        w.paint_path(path, grad);
                    }

                    // Crisp solid glowing trajectory stroke
                    let mut stroke = PathBuilder::stroke(px(2.2));
                    stroke.move_to(first);
                    for (_, pt) in &fresh[1..] {
                        stroke.line_to(xy(pt.elapsed_fraction as f32, pt.used_percent as f32));
                    }
                    if let Ok(path) = stroke.build() {
                        w.paint_path(path, rgba_with_alpha(line_color, target_opacity));
                    }
                }

                // Dashed projected exhaustion ray
                if matches!(
                    proj_kind,
                    ProjectionKind::SingleSampleWindowAvg | ProjectionKind::RecentBurnRate
                ) && let Reading::Current(value) = reading
                {
                    // The forecast uses the current RPC reading even if a rollout is newer.
                    let start_p = xy(
                        (checked - w_start) as f32 / (w_end - w_start) as f32,
                        value as f32,
                    );
                    let end_p = if let Some(ex) = proj_ex
                        && ex < w_end
                        && w_end > w_start
                    {
                        let fx = ((ex - w_start) as f64 / (w_end - w_start) as f64) as f32;
                        Some(xy(fx, 100.0))
                    } else {
                        proj_end.map(|pct| xy(1.0, pct as f32))
                    };
                    if let Some(end_p) = end_p {
                        let mut ray = PathBuilder::stroke(px(1.5)).dash_array(&[px(5.0), px(4.0)]);
                        if proj_ex.is_some_and(|ex| ex < w_end) {
                            paint_circle_quad(
                                w,
                                origin,
                                f32::from(end_p.x - origin.x),
                                PLOT_TOP,
                                3.,
                                proj_color,
                                target_opacity,
                            );
                        }
                        ray.move_to(start_p);
                        ray.line_to(end_p);
                        if let Ok(path) = ray.build() {
                            w.paint_path(path, rgba_with_alpha(proj_color, 0.85 * target_opacity));
                        }
                    }
                }

                // Individual observed markers (distinguishing RPC vs Codex rollout vs Stale)
                let last_fresh_idx = fresh.last().map(|(i, _)| *i);
                for (i, pt) in points_draw.iter().enumerate() {
                    let cx = pt.elapsed_fraction as f32 * bw;
                    let cy = quota_y(bh, pt.used_percent as f32);
                    let is_hov = hovered_pt == Some(i);
                    if pt.stale || (!verified && last_fresh_idx == Some(i)) {
                        w.paint_quad(quad(
                            Bounds::new(
                                origin + point(px(cx - 3.5), px(cy - 3.5)),
                                size(px(7.0), px(7.0)),
                            ),
                            px(3.5),
                            rgba_with_alpha(BG, target_opacity),
                            px(1.4),
                            rgba_with_alpha(AMBER, target_opacity),
                            BorderStyle::default(),
                        ));
                    } else if last_fresh_idx == Some(i) {
                        paint_static_endpoint_halo(w, origin, cx, cy, line_color, target_opacity);
                    } else {
                        let dot_col = match pt.provenance {
                            QuotaProvenance::ProviderRpc => line_color,
                            QuotaProvenance::CodexRollout => BLUE,
                        };
                        let r = if is_hov { 4.2 } else { 2.8 };
                        paint_circle_quad(w, origin, cx, cy, r, dot_col, target_opacity);
                    }
                    if is_hov {
                        // Crisp vertical hover guide
                        w.paint_quad(fill(
                            Bounds::new(
                                origin + point(px(cx), px(PLOT_TOP)),
                                size(px(1.0), px(ph)),
                            ),
                            rgba_with_alpha(TEXT_SOFT, 0.35 * target_opacity),
                        ));
                    }
                }
            }

            // 6. Particle-Morph swarm & finite settle ripple
            morph_payload.paint(bounds, w);
        },
    )
    .size_full();

    let plot_interactive = div()
        .id(format!("quota-traj-plot-{provider:?}"))
        .debug_selector(move || format!("quota-traj-plot-{provider:?}"))
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(plot_h))
        .on_mouse_move(c.listener(move |b, e: &MouseMoveEvent, _, c| {
            let bounds = bounds_move.get();
            let bw = f32::from(bounds.size.width);
            if bw <= 1.0 || points_hover.is_empty() {
                return;
            }
            let mx = ((f32::from(e.position.x - bounds.origin.x)) / bw).clamp(0.0, 1.0);
            let nearest = points_hover
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b_pt)| {
                    (a.elapsed_fraction as f32 - mx)
                        .abs()
                        .total_cmp(&(b_pt.elapsed_fraction as f32 - mx).abs())
                })
                .filter(|(_, p)| ((p.elapsed_fraction as f32 - mx).abs() * bw) <= 28.0)
                .map(|(i, _)| i);
            let chart = b.usage.quota_chart_mut(provider);
            if chart.hovered_point != nearest {
                chart.hovered_point = nearest;
                c.notify();
            }
        }))
        .on_hover(c.listener(move |b, hovered: &bool, _, c| {
            if !*hovered {
                let chart = b.usage.quota_chart_mut(provider);
                if chart.hovered_point.is_some() {
                    chart.hovered_point = None;
                    c.notify();
                }
            }
        }))
        .child(graph);

    // The 80% warning tick makes the intervals unequal. Center each label on its gridline.
    let tick_height = 11.;
    let y_axis = col()
        .relative()
        .w(px(36.))
        .h(px(plot_h))
        .flex_none()
        .children([100, 80, 50, 0].map(|pct| {
            mono(
                format!("{pct}%"),
                10.,
                if pct == 80 { AMBER } else { MUTED },
            )
            .debug_selector(move || format!("quota-traj-tick-{provider:?}-{pct}"))
            .absolute()
            .left_0()
            .right(px(5.))
            .top(px(
                quota_y(plot_h, pct as f32) + (GRIDLINE_HEIGHT - tick_height) / 2.
            ))
            .h(px(tick_height))
            .line_height(px(tick_height))
            .text_right()
        }));

    let x_axis = row()
        .pl(px(36.))
        .justify_between()
        .child(mono(
            format_clock_short(w_start, traj.duration_minutes),
            10.5,
            SUB,
        ))
        .child(mono(
            format_clock_short(w_end, traj.duration_minutes),
            10.5,
            SUB,
        ));
    let current = (w_start..w_end).contains(&clock_sec);
    let projected = proj_ex
        .filter(|&t| verified && t > clock_sec && t < w_end)
        .map(|t| (t - w_start) as f32 / (w_end - w_start) as f32);
    let axis_width = width - 28. - 2. - if short { 12. } else { 20. } - 36.;
    let (at, forecast) = annotation_positions(axis_width, elapsed_frac, projected);
    let stack = forecast.is_some_and(|(_, overlap)| overlap);
    let annotations = div()
        .relative()
        .ml(px(36.))
        .h(px(if stack { 30. } else { 15. }))
        .flex_none()
        .child(
            txt(
                format!(
                    "{} {}",
                    copy::trajectory_now(),
                    format_clock_short(clock_sec, 1)
                ),
                11.,
                TEXT_SOFT,
            )
            .debug_selector(move || format!("quota-now-{provider:?}"))
            .absolute()
            .bottom_0()
            .left(px(at))
            .w(px(100.))
            .text_center()
            .whitespace_nowrap(),
        )
        .when_some(forecast, |d, (x, _)| {
            d.child(
                txt(tr(Msg::QuotaForecast), 11., proj_color)
                    .debug_selector(move || format!("quota-end-{provider:?}"))
                    .absolute()
                    .top_0()
                    .left(px(x))
                    .w(px(110.))
                    .text_center()
                    .whitespace_nowrap(),
            )
        });
    // Bottom reading strip or legend
    let footer = if let Some(idx) = state.hovered_point
        && let Some(pt) = traj.points.get(idx)
    {
        let prov_txt = if pt.stale {
            copy::trajectory_stale_point()
        } else {
            match pt.provenance {
                QuotaProvenance::ProviderRpc => copy::trajectory_verified_rpc(),
                QuotaProvenance::CodexRollout => copy::trajectory_codex_rollout(),
            }
        };
        row()
            .id(format!("quota-traj-reading-{provider:?}"))
            .gap(px(8.))
            .flex_wrap()
            .child(mono(
                format!(
                    "{} · {:.1}% {} · {:.0}% {} · {prov_txt}",
                    format_clock_short(pt.observed_at_sec, traj.duration_minutes),
                    pt.used_percent,
                    copy::trajectory_used_label(),
                    pt.elapsed_fraction * 100.0,
                    copy::trajectory_elapsed_label(),
                ),
                11.,
                TEXT,
            ))
            .into_any_element()
    } else if verified && traj.points.len() == 1 {
        row()
            .gap(px(8.))
            .flex_wrap()
            .child(txt(copy::trajectory_cold_start_one(), 10.5, SUB).whitespace_normal())
            .into_any_element()
    } else {
        row()
            .gap(px(10.))
            .flex_wrap()
            .items_center()
            .child(txt(
                format!("{} {elapsed}", copy::trajectory_elapsed_label()),
                11.,
                TEXT_SOFT,
            ))
            .when(
                proj_end.is_some() && matches!(proj_kind, ProjectionKind::RecentBurnRate),
                |r| {
                    r.child(txt(
                        format!("– – {}", tr(Msg::QuotaProjection)),
                        10.5,
                        proj_color,
                    ))
                },
            )
            .child(txt(
                format!("--- {}", copy::trajectory_even_pace()),
                10.5,
                MUTED,
            ))
            .child(row().gap(px(4.)).child(dot(line_color)).child(txt(
                copy::trajectory_verified_rpc(),
                10.5,
                SUB,
            )))
            .when(traj.rollout_count > 0, |r| {
                r.child(row().gap(px(4.)).child(dot(BLUE)).child(txt(
                    copy::trajectory_codex_rollout(),
                    10.5,
                    SUB,
                )))
            })
            .when(traj.points.iter().any(|p| p.stale), |r| {
                r.child(txt(
                    format!("○ {}", copy::trajectory_stale_point()),
                    10.5,
                    AMBER,
                ))
            })
            .into_any_element()
    };

    let mut card = col()
        .mx(px(14.))
        .my(px(6.))
        .p(px(if short { 6. } else { 10. }))
        .gap(px(if short { 4. } else { 7. }))
        .rounded(px(8.))
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(BORDER_SUBTLE))
        .child(header)
        .children(notice)
        .child(summary)
        .when(current, |d| d.child(annotations))
        .child(
            row()
                .gap_0()
                .items_start()
                .child(y_axis)
                .child(plot_interactive),
        )
        .child(x_axis)
        .child(footer);

    if overlay_on {
        card =
            card.child(txt(copy::trajectory_local_disclaimer(), 10.5, VIOLET).whitespace_normal());
    }

    card
}

#[cfg(test)]
mod tests {
    use super::{Msg, Reading, quota_y, tr};
    use aitm::usage::{quota_attribution::summarize_reported_window, subscriptions::Window};

    #[test]
    fn quota_endpoints_are_never_implied_by_rounding() {
        for (value, label) in [
            (0., "0.0"),
            (0.01, "<0.1"),
            (53., "53.0"),
            (99.99, ">99.9"),
            (100., "100.0"),
        ] {
            assert_eq!(super::percent_value(value), label);
        }
    }

    #[test]
    fn quota_annotations_fit_at_cycle_edges_and_rapid_exhaustion() {
        for width in [398., 454., 705.] {
            for (now, end) in [
                (0., 0.0001),
                (0.058, 0.103),
                (0.2, 0.86),
                (0.96, 0.9999),
                (0.999, 1.),
            ] {
                let (x, forecast) = super::annotation_positions(width, now, Some(end));
                let (y, stacked) = forecast.unwrap();
                assert!(x >= 0. && x + 100. <= width && y >= 0. && y + 110. <= width);
                assert!(stacked || x + 104. <= y);
                assert!((x..=x + 100.).contains(&(now * width)));
                assert!((y..=y + 110.).contains(&(end * width)));
                println!(
                    "plot {width} current {now} -> {x}, forecast {end} -> {y}, two rows {stacked}"
                );
            }
            assert!(super::annotation_positions(width, 0.5, None).1.is_none());
        }
    }

    #[test]
    fn current_previous_missing_and_reset_are_distinct_in_every_locale() {
        let checked = 1_798_261_200;
        for locale in aitm::locale::Locale::ALL {
            aitm::locale::with_thread_locale(locale, || {
                let reading = |used, stale, at| {
                    let win = Window {
                        scope: None,
                        used_percent: used,
                        duration_minutes: Some(300),
                        resets_at: Some(checked + 600),
                    };
                    Reading::new(
                        &summarize_reported_window(&win, checked, stale, at),
                        checked,
                        at,
                    )
                };
                assert_eq!(reading(Some(0.), false, checked), Reading::Current(0.));
                assert_eq!(
                    reading(Some(61.), false, checked + 300),
                    Reading::Current(61.)
                );
                for (failed, at) in [
                    (true, checked + 1),
                    (false, checked + 301),
                    (false, checked + 600),
                ] {
                    let r = reading(Some(61.), failed, at);
                    assert_eq!(r, Reading::Previous(61., checked));
                    let text = r.notice().unwrap();
                    let clock = chrono::DateTime::from_timestamp(checked, 0)
                        .unwrap()
                        .with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M:%S %:z")
                        .to_string();
                    for part in [
                        tr(Msg::UsageCurrentUnknown),
                        tr(Msg::QuotaLastVerified),
                        "61.0%",
                        &clock,
                    ] {
                        assert!(text.contains(part));
                    }
                    assert!(!text.contains(tr(Msg::QuotaInsufficient)));
                }
                for missing in [
                    reading(None, false, checked),
                    reading(Some(61.), false, checked - 1),
                    reading(Some(f64::NAN), false, checked),
                ] {
                    assert_eq!(missing, Reading::Unknown);
                    assert!(!missing.notice().unwrap().contains('%'));
                }
            });
        }
    }

    #[test]
    fn quota_grid_and_observed_values_share_the_padded_scale() {
        for (height, expected) in [
            (152., [8., 35.6, 77., 90.8, 146.]),
            (118., [8., 28.8, 60., 70.4, 112.]),
        ] {
            for (pct, y) in [100., 80., 50., 40., 0.].into_iter().zip(expected) {
                assert!(
                    (quota_y(height, pct) - y).abs() < 0.001,
                    "{pct}% at {height}pt"
                );
            }
        }
    }
}
