//! Isolated 2D/3D interactive statistics charts and reusable Particle-Morph motion engine.
pub mod copy;
pub mod heatmap;
pub mod kpi_tween;
pub mod morph;
pub mod projection3d;
pub mod quota_trajectory;
pub mod session_scatter3d;
pub mod skyline3d;

use crate::style::*;
use gpui::{prelude::*, *};

/// Shared callback type for chart view switches.
pub(crate) type ChartAction =
    Box<dyn Fn(&mut crate::Board, &mut Window, &mut Context<crate::Board>) + 'static>;

/// Compact chart-toolbar pill button matching AITM's high-density Usage controls.
pub(crate) fn chart_pill(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    c: &Context<crate::Board>,
    f: impl Fn(&mut crate::Board, &mut Window, &mut Context<crate::Board>) + 'static,
) -> Control {
    let id_str: SharedString = id.into();
    let sel = id_str.to_string();
    button(id_str, label, active, c, f)
        .debug_selector(move || sel.clone())
        .h(px(22.))
        .px(px(7.))
        .rounded(px(5.))
        .text_size(px(11.))
}

/// Format compact USD for chart axes and KPI badges without f64 accumulation noise.
pub(crate) fn format_compact_usd(v: f64) -> String {
    if !v.is_finite() || v < 0.0 {
        return "—".into();
    }
    if v == 0.0 {
        return "$0.00".into();
    }
    if v < 0.0001 {
        return "<$0.0001".into();
    }
    if v < 0.01 {
        return format!("${v:.4}");
    }
    if v < 1000.0 {
        return format!("${v:.2}");
    }
    format!("${}", tokens(v.round() as u64))
}

/// Simple deterministic FNV-1a 64-bit hash helper for morph state keys.
pub(crate) struct KeyHasher(u64);

impl Default for KeyHasher {
    fn default() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }
}

impl KeyHasher {
    pub(crate) fn push_u64(&mut self, v: u64) {
        self.0 ^= v;
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }

    pub(crate) fn push_str(&mut self, s: &str) {
        for b in s.as_bytes() {
            self.push_u64(u64::from(*b));
        }
        self.push_u64(0xff);
    }

    pub(crate) fn finish(self) -> u64 {
        self.0
    }
}
