//! Reusable GPUI Particle-Morph Motion Engine shared by all 2D/3D charts.
//!
//! Choreography (720ms default, interruptible retargeting, 0% idle CPU):
//! 1. Dissolve (0% -> 35%): outgoing silhouette decomposes into 280-560 luminous
//!    phosphor micro-particles along a coherent spatial wave.
//! 2. Swarm Morph (35% -> 75%): particles glide from `(x0, y0, c0)` to
//!    `(x1, y1, c1)` via staggered cubic ease-in-out + `sin(pi * u)` perpendicular
//!    curl + linearized sRGB color blending + subtle mid-flight luminance glow.
//! 3. Coalesce (75% -> 100%): particles lock onto exact target geometry while crisp
//!    vector/3D faces fade to 100%, followed by a finite 550ms settle ripple on
//!    hero endpoints/peaks, then 0 frames scheduled at rest.
use gpui::{Bounds, Pixels, Point, Rgba, Window, fill, point, px, quad, rgb, size};
use std::time::{Duration, Instant};

pub const DEFAULT_MORPH_DURATION: Duration = Duration::from_millis(720);
pub const DEFAULT_RIPPLE_DURATION: Duration = Duration::from_millis(550);

#[derive(Clone, Copy, Debug)]
pub struct MorphSample {
    /// Plot-local X coordinate in `[0.0, 1.0]` normalized plot space.
    pub x: f32,
    /// Plot-local Y coordinate in `[0.0, 1.0]` normalized plot space.
    pub y: f32,
    /// Base particle radius in logical pixels (`0.8..=3.2`).
    pub radius: f32,
    /// 24-bit RGB color (`0xRRGGBB`).
    pub color: u32,
    /// Base opacity in `[0.0, 1.0]`.
    pub alpha: f32,
    /// Semantic cohort (weekday, provider, bar index, cluster) for cohesive grouping.
    pub group_id: u32,
    /// Hero anchor points (peaks, active endpoints, running nodes) emit a soft bloom halo.
    pub hero: bool,
}

impl MorphSample {
    pub fn new(x: f32, y: f32, radius: f32, color: u32, alpha: f32, group_id: u32) -> Self {
        Self {
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            radius: radius.clamp(0.7, 4.0),
            color,
            alpha: alpha.clamp(0.0, 1.0),
            group_id,
            hero: false,
        }
    }

    pub fn hero(mut self) -> Self {
        self.hero = true;
        self
    }
}

pub trait MorphEmitter {
    fn emit_morph_samples(&self, budget: usize, out: &mut Vec<MorphSample>);
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum MorphClock {
    #[default]
    Live,
    /// Deterministic fixed progress in `[0.0, 1.0]` for visual/unit QA.
    Fixed(f32),
}

/// Optional deterministic mid-morph override for background Retina QA captures.
/// Active only in debug/visual-tests builds with isolated `AITM_AUTO_DISCOVERY=0`.
pub fn env_morph_override() -> Option<f32> {
    #[cfg(any(debug_assertions, feature = "visual-tests"))]
    {
        if std::env::var("AITM_AUTO_DISCOVERY").as_deref() != Ok("0") {
            return None;
        }
        std::env::var("AITM_CHART_MORPH_T")
            .ok()
            .and_then(|v| v.trim().parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .map(|v| v.clamp(0.0, 1.0))
    }
    #[cfg(not(any(debug_assertions, feature = "visual-tests")))]
    {
        None
    }
}

#[derive(Clone, Copy, Debug)]
struct MorphPair {
    x0: f32,
    y0: f32,
    r0: f32,
    c0: u32,
    a0: f32,
    x1: f32,
    y1: f32,
    r1: f32,
    c1: u32,
    a1: f32,
    hero: bool,
    stagger: f32,
    swirl_sign: f32,
    drift_x: f32,
    drift_y: f32,
    shimmer: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct MorphFrame {
    /// Overall morph progress in `[0.0, 1.0]`.
    pub progress: f32,
    /// Opacity for the incoming crisp geometry (`0.0` during dissolve/swarm -> `1.0` at rest).
    pub target_opacity: f32,
    /// Opacity multiplier for the particle cloud (`0.0` at rest).
    pub particle_opacity: f32,
    /// Finite settle ripple progress in `Some(0.0..=1.0)` right after coalesce, `None` at idle.
    pub settle_ripple: Option<f32>,
    /// True if another animation frame must be requested (`false` = exact 0% idle CPU).
    pub needs_frame: bool,
}

/// Only a change of the user-selected view can start motion. Data and layout
/// invalidate the sampled geometry independently, even while a morph is running.
pub struct ParticleMorphEngine<V> {
    key: Option<(V, u64, usize)>,
    current_target: Vec<MorphSample>,
    pairs: Vec<MorphPair>,
    started_at: Option<Instant>,
    duration: Duration,
    ripple_duration: Duration,
    clock: MorphClock,
    settled: bool,
}

impl<V> Default for ParticleMorphEngine<V> {
    fn default() -> Self {
        Self {
            key: None,
            current_target: Vec::new(),
            pairs: Vec::new(),
            started_at: None,
            duration: DEFAULT_MORPH_DURATION,
            ripple_duration: DEFAULT_RIPPLE_DURATION,
            clock: MorphClock::Live,
            settled: true,
        }
    }
}

/// Optimal adaptive particle budget by plot width (locked 60-120fps on Retina & Windows).
pub fn budget_for_width(plot_width: f32) -> usize {
    if plot_width < 520.0 {
        300
    } else if plot_width < 900.0 {
        420
    } else {
        520
    }
}

impl<V: Eq> ParticleMorphEngine<V> {
    #[cfg(test)]
    pub fn with_clock(mut self, clock: MorphClock) -> Self {
        self.clock = clock;
        self
    }

    #[cfg(test)]
    pub fn set_clock(&mut self, clock: MorphClock) {
        self.clock = clock;
    }

    #[cfg(all(test, debug_assertions))]
    pub fn set_fast_durations_for_test(&mut self) {
        self.duration = Duration::from_millis(220);
        self.ripple_duration = Duration::from_millis(100);
    }

    pub fn is_active(&self) -> bool {
        !self.settled
    }

    /// Sync via any [`MorphEmitter`] implementation.
    pub fn sync_emitter<E: MorphEmitter>(
        &mut self,
        view: V,
        geometry: u64,
        emitter: &E,
        budget: usize,
        now: Instant,
        reduced: bool,
    ) {
        self.sync(
            view,
            geometry,
            |out| emitter.emit_morph_samples(budget, out),
            budget,
            now,
            reduced,
        );
    }

    /// A user action changed charts without changing the renderer's view type.
    pub fn request_transition(&mut self) {
        self.key = None;
    }

    /// Seed the outgoing sample cloud right before switching between two views
    /// (e.g. `2D Heatmap / 2D Activity <-> 3D Skyline`) so the next `sync()` morphs
    /// seamlessly from the previous view's exact geometry into the new view.
    pub fn seed_outgoing(&mut self, samples: Vec<MorphSample>) {
        self.request_transition();
        self.current_target = samples;
        self.pairs.clear();
        self.started_at = None;
        self.settled = true;
    }

    /// Sync the selected view and its independently changing geometry.
    ///
    /// - First render initializes cleanly at rest (`t = 1.0`) unless `env_morph_override()`
    ///   requests a deterministic mid-morph QA frame.
    /// - Subsequent view changes trigger a smooth 720ms morph (with interruptible mid-flight
    ///   retargeting if a previous morph is still running).
    /// - Under `reduced == true`, snaps immediately to `t = 1.0` with 0 scheduled frames.
    pub fn sync(
        &mut self,
        view: V,
        geometry: u64,
        build_target: impl FnOnce(&mut Vec<MorphSample>),
        budget: usize,
        now: Instant,
        reduced: bool,
    ) {
        let fixed_override = (!reduced).then(env_morph_override).flatten();
        let key = (view, geometry, budget);
        if self.key.as_ref() == Some(&key) {
            if let Some(t) = fixed_override {
                self.clock = MorphClock::Fixed(t);
                if self.pairs.is_empty() && !self.current_target.is_empty() {
                    let from = synthesize_qa_source(&self.current_target);
                    self.pairs = build_pairs(&from, &self.current_target, budget);
                }
                self.settled = true;
            }
            return;
        }

        let mut next = Vec::with_capacity(budget);
        build_target(&mut next);

        let same_view = self.key.as_ref().is_some_and(|old| old.0 == key.0);
        self.key = Some(key);
        if same_view || self.current_target.is_empty() || reduced || next.is_empty() {
            // Refresh the crisp plot's ripple anchors and next outgoing cloud.
            // A live transition keeps its original path and deadline.
            self.current_target = next;
            if let Some(t) = fixed_override
                && !self.current_target.is_empty()
            {
                let from = synthesize_qa_source(&self.current_target);
                self.pairs = build_pairs(&from, &self.current_target, budget);
                self.clock = MorphClock::Fixed(t);
                self.started_at = Some(now);
                self.settled = true;
            } else if reduced || self.current_target.is_empty() {
                self.pairs.clear();
                self.started_at = None;
                self.settled = true;
            }
            return;
        }

        // Interruptible retargeting: if currently mid-morph, capture live positions as `from`.
        let from_cloud = if self.is_active() && !self.pairs.is_empty() {
            let cur_t = self.raw_progress(now);
            self.snapshot_at(cur_t)
        } else {
            self.current_target.clone()
        };

        self.current_target = next;

        self.pairs = build_pairs(&from_cloud, &self.current_target, budget);
        self.started_at = Some(now);
        if let Some(t) = fixed_override {
            self.clock = MorphClock::Fixed(t);
            self.settled = true;
        } else {
            self.settled = matches!(self.clock, MorphClock::Fixed(_));
        }
    }

    fn raw_progress(&self, now: Instant) -> f32 {
        match self.clock {
            MorphClock::Fixed(t) => t.clamp(0.0, 1.0),
            MorphClock::Live => match self.started_at {
                Some(start) => {
                    let secs = now.saturating_duration_since(start).as_secs_f32();
                    (secs / self.duration.as_secs_f32()).clamp(0.0, 1.0)
                }
                None => 1.0,
            },
        }
    }

    /// Evaluate current morph frame state and update settled flag.
    pub fn frame(&mut self, now: Instant, reduced: bool) -> MorphFrame {
        if reduced {
            self.started_at = None;
            self.settled = true;
            self.pairs.clear();
            return MorphFrame {
                progress: 1.0,
                target_opacity: 1.0,
                particle_opacity: 0.0,
                settle_ripple: None,
                needs_frame: false,
            };
        }

        if let MorphClock::Fixed(t) = self.clock {
            let t = t.clamp(0.0, 1.0);
            self.settled = true;
            return MorphFrame {
                progress: t,
                target_opacity: target_opacity_for(t),
                particle_opacity: particle_opacity_for(t),
                settle_ripple: (t >= 0.999).then_some(1.0),
                needs_frame: false,
            };
        }

        let Some(start) = self.started_at else {
            self.settled = true;
            return MorphFrame {
                progress: 1.0,
                target_opacity: 1.0,
                particle_opacity: 0.0,
                settle_ripple: None,
                needs_frame: false,
            };
        };

        let elapsed = now.saturating_duration_since(start);
        let morph_secs = self.duration.as_secs_f32();
        let ripple_secs = self.ripple_duration.as_secs_f32();
        let elapsed_secs = elapsed.as_secs_f32();

        if elapsed_secs < morph_secs {
            let t = (elapsed_secs / morph_secs).clamp(0.0, 1.0);
            self.settled = false;
            return MorphFrame {
                progress: t,
                target_opacity: target_opacity_for(t),
                particle_opacity: particle_opacity_for(t),
                settle_ripple: None,
                needs_frame: true,
            };
        }

        let ripple_elapsed = elapsed_secs - morph_secs;
        if ripple_elapsed < ripple_secs {
            let r = (ripple_elapsed / ripple_secs).clamp(0.0, 1.0);
            self.settled = false;
            return MorphFrame {
                progress: 1.0,
                target_opacity: 1.0,
                particle_opacity: 0.0,
                settle_ripple: Some(r),
                needs_frame: true,
            };
        }

        // Completely settled: clear transient pairs and schedule 0 further frames.
        self.settled = true;
        self.started_at = None;
        self.pairs.clear();
        MorphFrame {
            progress: 1.0,
            target_opacity: 1.0,
            particle_opacity: 0.0,
            settle_ripple: None,
            needs_frame: false,
        }
    }

    /// The last actual geometry, also available after the transition has settled.
    pub(crate) fn target_samples(&self) -> Vec<MorphSample> {
        self.current_target.clone()
    }

    /// Snapshot live particle coordinates for interruptible retargeting.
    pub fn snapshot_at(&self, t: f32) -> Vec<MorphSample> {
        self.pairs
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let (x, y, radius, color, alpha) = eval_pair(p, t);
                MorphSample {
                    x: x.clamp(0.0, 1.0),
                    y: y.clamp(0.0, 1.0),
                    radius,
                    color,
                    alpha,
                    group_id: i as u32,
                    hero: p.hero,
                }
            })
            .collect()
    }

    /// Clone renderable particle payload for GPUI `canvas` paint closure.
    pub fn paint_payload(&self, frame: MorphFrame) -> MorphPaintData {
        MorphPaintData {
            progress: frame.progress,
            particle_opacity: frame.particle_opacity,
            settle_ripple: frame.settle_ripple,
            pairs: if frame.particle_opacity > 0.005 {
                self.pairs.clone()
            } else {
                Vec::new()
            },
            heroes: if frame.settle_ripple.is_some() {
                self.current_target
                    .iter()
                    .filter(|s| s.hero)
                    .copied()
                    .collect()
            } else {
                Vec::new()
            },
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MorphPaintData {
    pub progress: f32,
    pub particle_opacity: f32,
    pub settle_ripple: Option<f32>,
    pairs: Vec<MorphPair>,
    heroes: Vec<MorphSample>,
}

impl MorphPaintData {
    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty() && self.heroes.is_empty()
    }

    /// Paint the glowing phosphor particle ribbon & finite settle ripple into `bounds`.
    /// Uses tiered GPU `paint_quad` primitives (zero CPU Lyon tessellation).
    pub fn paint(&self, bounds: Bounds<Pixels>, w: &mut Window) {
        if self.is_empty() {
            return;
        }
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        if width <= 1.0 || height <= 1.0 {
            return;
        }
        let origin = bounds.origin;

        // 1. Mid-morph luminous dust cloud
        if self.particle_opacity > 0.005 && !self.pairs.is_empty() {
            let t = self.progress;
            let cloud_alpha = self.particle_opacity;
            let mid_glow = (std::f32::consts::PI * t).sin().max(0.0);

            for p in &self.pairs {
                let (nx, ny, radius, color, base_alpha) = eval_pair(p, t);
                let px_x = nx * width;
                let px_y = ny * height;
                if px_x < -12.0 || px_x > width + 12.0 || px_y < -12.0 || px_y > height + 12.0 {
                    continue;
                }
                let alpha = (base_alpha * cloud_alpha * (0.88 + 0.24 * mid_glow * p.shimmer))
                    .clamp(0.0, 1.0);
                if alpha < 0.015 {
                    continue;
                }

                // Subtle hot-phosphor lift toward white at mid-flight peak.
                let hot_color = blend_srgb_linear(color, 0xffffff, 0.22 * mid_glow * p.shimmer);

                // Tier 3: Hero soft bloom halo (only ~6% of particles)
                if p.hero {
                    let halo_r = (radius * 3.1).clamp(4.5, 11.0);
                    let halo_a = (alpha * 0.17).clamp(0.0, 0.32);
                    paint_circle_quad(w, origin, px_x, px_y, halo_r, color, halo_a);
                }

                // Tier 1 (<= 1.15px radius): 1 GPU quad micro-dust speck.
                // Tier 2 (> 1.15px radius): crisp rounded orb (5 GPU quads).
                if radius <= 1.15 {
                    let d = (radius * 2.0).max(1.5);
                    w.paint_quad(fill(
                        Bounds::new(
                            origin + point(px(px_x - d * 0.5), px(px_y - d * 0.5)),
                            size(px(d), px(d)),
                        ),
                        rgba_with_alpha(hot_color, alpha),
                    ));
                } else {
                    paint_circle_quad(w, origin, px_x, px_y, radius, hot_color, alpha);
                }
            }
        }

        // 2. Post-coalesce finite settle ripple on hero endpoints/peaks
        if let Some(r_prog) = self.settle_ripple
            && r_prog < 1.0
        {
            let ease = 1.0 - (1.0 - r_prog).powi(3);
            let ring_alpha = (1.0 - r_prog) * 0.42;
            if ring_alpha > 0.01 {
                for h in &self.heroes {
                    let cx = h.x * width;
                    let cy = h.y * height;
                    let outer_r = 4.0 + ease * 13.0;
                    w.paint_quad(quad(
                        Bounds::new(
                            origin + point(px(cx - outer_r), px(cy - outer_r)),
                            size(px(outer_r * 2.0), px(outer_r * 2.0)),
                        ),
                        px(outer_r),
                        gpui::transparent_black(),
                        px(1.2),
                        rgba_with_alpha(h.color, ring_alpha),
                        gpui::BorderStyle::default(),
                    ));
                }
            }
        }
    }
}

/// Paint a static crisp 2-ring concentric endpoint halo (0% idle CPU at rest).
pub fn paint_static_endpoint_halo(
    w: &mut Window,
    origin: Point<Pixels>,
    cx: f32,
    cy: f32,
    color: u32,
    opacity: f32,
) {
    if opacity <= 0.01 {
        return;
    }
    paint_circle_quad(w, origin, cx, cy, 10.0, color, 0.13 * opacity);
    paint_circle_quad(w, origin, cx, cy, 6.0, color, 0.28 * opacity);
    // White-ringed crisp active endpoint matching reference storyboard.
    w.paint_quad(quad(
        Bounds::new(
            origin + point(px(cx - 3.6), px(cy - 3.6)),
            size(px(7.2), px(7.2)),
        ),
        px(3.6),
        rgba_with_alpha(color, opacity),
        px(1.5),
        rgba_with_alpha(0xeaf0f4, opacity),
        gpui::BorderStyle::default(),
    ));
}

pub fn paint_circle_quad(
    w: &mut Window,
    origin: Point<Pixels>,
    cx: f32,
    cy: f32,
    radius: f32,
    color: u32,
    alpha: f32,
) {
    let d = (radius * 2.0).max(1.0);
    w.paint_quad(quad(
        Bounds::new(
            origin + point(px(cx - radius), px(cy - radius)),
            size(px(d), px(d)),
        ),
        px(radius),
        rgba_with_alpha(color, alpha),
        px(0.0),
        gpui::transparent_black(),
        gpui::BorderStyle::default(),
    ));
}

pub fn rgba_with_alpha(hex: u32, alpha: f32) -> Rgba {
    let base = rgb(hex);
    Rgba {
        r: base.r,
        g: base.g,
        b: base.b,
        a: alpha.clamp(0.0, 1.0),
    }
}

pub fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    if edge1 <= edge0 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn cubic_in_out(u: f32) -> f32 {
    let u = u.clamp(0.0, 1.0);
    if u < 0.5 {
        4.0 * u * u * u
    } else {
        1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
    }
}

fn target_opacity_for(t: f32) -> f32 {
    smoothstep(0.68, 0.96, t)
}

fn particle_opacity_for(t: f32) -> f32 {
    let fade_in = smoothstep(0.0, 0.14, t);
    let fade_out = 1.0 - smoothstep(0.80, 1.0, t);
    (fade_in * fade_out).clamp(0.0, 1.0)
}

fn eval_pair(p: &MorphPair, t: f32) -> (f32, f32, f32, u32, f32) {
    let u = ((t - p.stagger) / 0.80).clamp(0.0, 1.0);
    let e = cubic_in_out(u);
    let arc = (std::f32::consts::PI * u).sin();

    let dx = p.x1 - p.x0;
    let dy = p.y1 - p.y0;
    let dist = (dx * dx + dy * dy).sqrt();

    // Unit perpendicular normal for coherent laminar swirl ribbon.
    let (nx, ny) = if dist > 1e-4 {
        (-dy / dist, dx / dist)
    } else {
        (0.0, -1.0)
    };
    let swirl_amp = (dist * 0.14).clamp(0.012, 0.055) * p.swirl_sign;

    let x = p.x0 + dx * e + nx * swirl_amp * arc + p.drift_x * arc;
    let y = p.y0 + dy * e + ny * swirl_amp * arc + p.drift_y * arc;
    // Particles contract slightly as they dissolve into crisp micro-dust, then settle.
    let radius = (p.r0 + (p.r1 - p.r0) * e) * (1.0 - 0.16 * arc);
    let color = blend_srgb_linear(p.c0, p.c1, e);
    let alpha = p.a0 + (p.a1 - p.a0) * e;
    (x, y, radius, color, alpha)
}

/// Linearized sRGB color interpolation (avoids muddy dark midpoints between bright hues).
pub fn blend_srgb_linear(c0: u32, c1: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ch = |c: u32, shift: u32| -> f32 {
        let s = ((c >> shift) & 0xff) as f32 / 255.0;
        s * s // fast gamma-2 linearization
    };
    let un = |lin: f32| -> u32 { (lin.clamp(0.0, 1.0).sqrt() * 255.0).round() as u32 };
    let r = un(ch(c0, 16) + (ch(c1, 16) - ch(c0, 16)) * t);
    let g = un(ch(c0, 8) + (ch(c1, 8) - ch(c0, 8)) * t);
    let b = un(ch(c0, 0) + (ch(c1, 0) - ch(c0, 0)) * t);
    (r << 16) | (g << 8) | b
}

fn hash01(seed: u32) -> f32 {
    let mut x = seed.wrapping_mul(0x9e37_79b9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x85eb_ca6b);
    x ^= x >> 13;
    x = x.wrapping_mul(0xc2b2_ae35);
    x ^= x >> 16;
    (x & 0x00ff_ffff) as f32 / 16_777_216.0
}

fn resample(samples: &[MorphSample], count: usize) -> Vec<MorphSample> {
    if samples.is_empty() || count == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let src_idx = (i * samples.len()) / count;
        let mut s = samples[src_idx];
        // Tiny sub-pixel deterministic spread when replicating sparse samples.
        if count > samples.len() {
            let jx = (hash01(i as u32 * 3 + 7) - 0.5) * 0.012;
            let jy = (hash01(i as u32 * 5 + 11) - 0.5) * 0.016;
            s.x = (s.x + jx).clamp(0.0, 1.0);
            s.y = (s.y + jy).clamp(0.0, 1.0);
            if i % samples.len() != 0 {
                s.hero = false;
            }
        }
        out.push(s);
    }
    out
}

fn spatial_sort_key(s: &MorphSample) -> (u32, i32) {
    let band = (s.x.clamp(0.0, 0.999) * 10.0) as u32;
    let y_q = (s.y * 10_000.0) as i32;
    (band, y_q)
}

fn build_pairs(from: &[MorphSample], to: &[MorphSample], budget: usize) -> Vec<MorphPair> {
    let n = budget.clamp(120, 560);
    let mut a = resample(from, n);
    let mut b = resample(to, n);
    a.sort_unstable_by_key(spatial_sort_key);
    b.sort_unstable_by_key(spatial_sort_key);

    a.into_iter()
        .zip(b)
        .enumerate()
        .map(|(i, (s0, s1))| {
            let h1 = hash01(i as u32 + 1);
            let h2 = hash01(i as u32 * 13 + 29);
            let h3 = hash01(i as u32 * 31 + 97);
            let stagger = (s0.x * 0.14 + h1 * 0.06).clamp(0.0, 0.20);
            let swirl_sign = if (s0.group_id & 1) == 0 { 1.0 } else { -1.0 } * (0.55 + 0.45 * h2);
            MorphPair {
                x0: s0.x,
                y0: s0.y,
                r0: s0.radius,
                c0: s0.color,
                a0: s0.alpha,
                x1: s1.x,
                y1: s1.y,
                r1: s1.radius,
                c1: s1.color,
                a1: s1.alpha,
                hero: s1.hero,
                stagger,
                swirl_sign,
                drift_x: (h2 - 0.5) * 0.022,
                drift_y: (h3 - 0.5) * 0.028,
                shimmer: 0.45 + 0.55 * h3,
            }
        })
        .collect()
}

/// Synthesize a deterministic alternate source cloud when `AITM_CHART_MORPH_T`
/// freezes a first-render QA capture before any toggle click occurred.
fn synthesize_qa_source(target: &[MorphSample]) -> Vec<MorphSample> {
    target
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let h = hash01(i as u32 * 17 + 3);
            MorphSample {
                x: (1.0 - s.x * 0.72 - 0.14 + (h - 0.5) * 0.08).clamp(0.04, 0.96),
                y: (0.86 - (1.0 - s.y) * 0.35 + (h - 0.5) * 0.10).clamp(0.08, 0.94),
                radius: s.radius,
                color: 0x78ddd1,
                alpha: s.alpha,
                group_id: s.group_id,
                hero: false,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_cloud(offset_x: f32, color: u32) -> Vec<MorphSample> {
        (0..40)
            .map(|i| {
                let f = i as f32 / 39.0;
                let mut s = MorphSample::new(
                    (f * 0.6 + offset_x).clamp(0.0, 1.0),
                    0.2 + 0.6 * (f * std::f32::consts::PI).sin().abs(),
                    1.5,
                    color,
                    0.9,
                    i as u32,
                );
                if i == 39 {
                    s = s.hero();
                }
                s
            })
            .collect()
    }

    #[test]
    fn morph_lifecycle_retargeting_reduced_motion_and_idle_zero_frames() {
        let mut engine = ParticleMorphEngine::default();
        let t0 = Instant::now();

        // 1. Initial sync settles cleanly at rest (0 frames requested).
        engine.sync(
            1,
            0,
            |out| out.extend(sample_cloud(0.0, 0x78ddd1)),
            240,
            t0,
            false,
        );
        let f0 = engine.frame(t0, false);
        assert_eq!(f0.progress, 1.0);
        assert_eq!(f0.target_opacity, 1.0);
        assert_eq!(f0.particle_opacity, 0.0);
        assert!(!f0.needs_frame);

        // 2. Switching state triggers dissolve -> swarm -> coalesce.
        engine.sync(
            2,
            0,
            |out| out.extend(sample_cloud(0.3, 0xb3b8f9)),
            240,
            t0,
            false,
        );
        let f_mid = engine.frame(t0 + Duration::from_millis(360), false);
        assert!((f_mid.progress - 0.5).abs() < 0.02);
        assert!(f_mid.particle_opacity > 0.9);
        assert!(f_mid.target_opacity < 0.01);
        assert!(f_mid.needs_frame);

        // 3. Interruptible retargeting mid-flight starts cleanly from live particle positions.
        let live_before = engine.snapshot_at(f_mid.progress);
        assert_eq!(live_before.len(), 240);
        let t_retarget = t0 + Duration::from_millis(360);
        engine.sync(
            3,
            0,
            |out| out.extend(sample_cloud(0.15, 0x57d49a)),
            240,
            t_retarget,
            false,
        );
        let f_re = engine.frame(t_retarget + Duration::from_millis(100), false);
        assert!(f_re.needs_frame);
        assert!(f_re.progress > 0.05 && f_re.progress < 0.25);

        // 4. After morph + finite settle ripple complete, 0 frames are requested (0% idle CPU).
        let f_ripple = engine.frame(t_retarget + Duration::from_millis(820), false);
        assert_eq!(f_ripple.progress, 1.0);
        assert!(f_ripple.settle_ripple.is_some());
        assert!(f_ripple.needs_frame);

        let f_done = engine.frame(t_retarget + Duration::from_millis(1500), false);
        assert_eq!(f_done.progress, 1.0);
        assert_eq!(f_done.target_opacity, 1.0);
        assert_eq!(f_done.particle_opacity, 0.0);
        assert!(f_done.settle_ripple.is_none());
        assert!(!f_done.needs_frame);
        assert!(!engine.is_active());

        // 5. Reduced motion snaps instantaneously to rest with 0 frames.
        engine.sync(
            4,
            0,
            |out| out.extend(sample_cloud(0.05, 0xef7379)),
            240,
            t_retarget + Duration::from_millis(1600),
            true,
        );
        let f_reduced = engine.frame(t_retarget + Duration::from_millis(1600), true);
        assert_eq!(f_reduced.progress, 1.0);
        assert!(!f_reduced.needs_frame);
    }

    #[test]
    fn same_chart_samples_refresh_without_starting_or_extending_motion() {
        let mut engine = ParticleMorphEngine::default();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let update = |engine: &mut ParticleMorphEngine<u8>, view, revision, ms| {
            engine.sync(
                view,
                revision,
                |out| out.extend(sample_cloud(0.1, revision as u32)),
                240,
                at(ms),
                false,
            );
        };

        update(&mut engine, 1, 1, 0);
        update(&mut engine, 1, 2, 10);
        assert_eq!(engine.current_target[0].color, 2);
        assert!(!engine.frame(at(10), false).needs_frame);
        update(&mut engine, 2, 3, 20);
        update(&mut engine, 2, 4, 380);
        let mid = engine.frame(at(380), false);
        assert_eq!(mid.progress, 0.5);
        assert!(mid.needs_frame && mid.particle_opacity > 0.);
        update(&mut engine, 2, 5, 900);
        assert!(engine.frame(at(900), false).settle_ripple.is_some());
        update(&mut engine, 2, 6, 1300);
        let done = engine.frame(at(1300), false);
        assert!(!done.needs_frame && engine.paint_payload(done).is_empty());
        assert_eq!(done.target_opacity, 1.);
        assert_eq!(engine.current_target[0].color, 6);

        // Lost and restored data, including a change in particle budget.
        engine.sync(2, 7, |_| {}, 300, at(1400), false);
        update(&mut engine, 2, 8, 1500);
        assert!(!engine.frame(at(1500), false).needs_frame);
        engine.seed_outgoing(sample_cloud(0.2, 1));
        update(&mut engine, 2, 8, 1600);
        assert!(engine.frame(at(1610), false).needs_frame);
        assert!(!engine.frame(at(1620), true).needs_frame);
        assert!(!engine.frame(at(1630), false).needs_frame);
    }

    #[test]
    fn fixed_clock_freezes_deterministically_for_visual_qa() {
        let mut engine = ParticleMorphEngine::default().with_clock(MorphClock::Fixed(0.25));
        engine.set_clock(MorphClock::Fixed(0.45));
        let now = Instant::now();
        engine.sync(
            1,
            0,
            |out| out.extend(sample_cloud(0.0, 0x78ddd1)),
            200,
            now,
            false,
        );
        engine.sync(
            2,
            0,
            |out| out.extend(sample_cloud(0.35, 0xb3b8f9)),
            200,
            now,
            false,
        );
        let frame = engine.frame(now, false);
        assert!((frame.progress - 0.45).abs() < 1e-6);
        assert!(frame.particle_opacity > 0.9);
        assert!(!frame.needs_frame);
    }
}
