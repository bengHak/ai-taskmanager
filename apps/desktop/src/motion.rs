//! Pan and zoom interpolate from the last rendered window over 180ms.
//! Ordinary updates of the live clock follow the right edge immediately.
#[derive(Default)]
pub struct TimeCamera {
    current: (i64, i64),
    from: (i64, i64),
    target: (i64, i64),
    elapsed: f32,
    pinned: bool,
}
impl TimeCamera {
    // Never show "Now" on a historical grid, including the first frame
    // after pressing N while a previous pan or zoom is still in flight.
    pub fn window(
        &mut self,
        pinned: Option<i64>,
        now: i64,
        span: i64,
        dt: f32,
        direct: bool,
    ) -> (i64, i64, bool) {
        let returning = self.pinned && pinned.is_none();
        self.pinned = pinned.is_some();
        self.frame(pinned.unwrap_or(now), span, dt, direct || returning)
    }

    fn frame(&mut self, end: i64, span: i64, dt: f32, direct: bool) -> (i64, i64, bool) {
        const DURATION: f32 = 0.18;
        if direct || self.current.1 == 0 {
            self.elapsed = DURATION;
        } else if self.target.1 != span || self.target.0.abs_diff(end) > 2_000 {
            self.from = self.current;
            self.elapsed = 0.;
        } else {
            self.elapsed += dt.max(0.);
        }
        self.target = (end, span);
        if self.elapsed >= DURATION {
            self.current = self.target;
            return (end, span, false);
        }
        let progress = 1. - (1. - f64::from(self.elapsed / DURATION)).powi(3);
        let blend = |a: i64, b: i64| a + ((b - a) as f64 * progress).round() as i64;
        self.current = (blend(self.from.0, end), blend(self.from.1, span));
        (self.current.0, self.current.1, true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn live_edge_pan_zoom_and_reduced_motion() {
        let mut c = TimeCamera::default();
        let origin = 1_795_000_000_000;
        assert_eq!(
            c.frame(origin, 900000, 0.016, false),
            (origin, 900000, false)
        );
        assert_eq!(
            c.frame(origin + 500, 900000, 0.016, false),
            (origin + 500, 900000, false)
        );
        let target = origin - 450000;
        assert!(c.window(Some(target), origin, 60000, 0.01, false).2);
        assert_eq!(
            c.window(None, origin, 60000, 0.0, false),
            (origin, 60000, false)
        );
        c.frame(origin, 900000, 0., true);
        assert!(c.frame(target, 300000, 1., false).2);
        let (b, w, m) = c.frame(target, 300000, 0.09, false);
        assert!(b < origin && b > target && w > 300000 && m);
        assert_eq!(c.frame(target, 300000, 0.1, false), (target, 300000, false));
        assert_eq!(c.frame(origin, 900000, 0., true), (origin, 900000, false));
    }
}
