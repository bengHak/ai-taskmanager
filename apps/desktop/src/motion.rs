//! Time-camera coordinates stay in f64 until converted to local screen pixels.
#[derive(Default)]
pub struct TimeCamera {
    center: f64,
    span: f64,
    initialized: bool,
}
impl TimeCamera {
    pub fn frame(&mut self, focus: i64, span: i64, dt: f32, direct: bool) -> (i64, i64, bool) {
        let target = focus as f64;
        let width = span as f64;
        let blend = if direct || !self.initialized {
            1.
        } else {
            1. - (-f64::from(dt.clamp(0., 0.1)) / 0.060).exp()
        };
        self.center += (target - self.center) * blend;
        self.span += (width - self.span) * blend;
        self.initialized = true;
        let moving = (target - self.center).abs() > width / 2000.
            || (width - self.span).abs() > width / 2000.;
        (
            (self.center + self.span * 0.14).round() as i64,
            self.span.round() as i64,
            moving,
        )
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pan_and_zoom_move_together_without_overshoot() {
        let mut c = TimeCamera::default();
        let origin = 1_795_000_000_000;
        let (a, _, _) = c.frame(origin, 900000, 0.016, false);
        let (b, w, m) = c.frame(origin - 450000, 300000, 0.016, false);
        assert!(b < a && b > origin - 450000 + 42000 && w > 300000 && m);
        for _ in 0..120 {
            c.frame(origin - 450000, 300000, 0.016, false);
        }
        assert_eq!(
            c.frame(origin - 450000, 300000, 0.016, false),
            (origin - 450000 + 42000, 300000, false)
        );
    }
}
