//! Tabular monospace KPI rolling-number tween and segmented pill glider.
//!
//! Strictly refuses to interpolate across `None` (`—`) <-> `Some(v)` so missing
//! data is never visually presented as animating from or toward `0`.
use std::time::{Duration, Instant};

const KPI_TWEEN_DURATION: Duration = Duration::from_millis(480);
const PILL_GLIDE_DURATION: Duration = Duration::from_millis(220);

#[derive(Clone, Debug, Default)]
pub struct NumberTween {
    initialized: bool,
    from: Option<f64>,
    to: Option<f64>,
    started_at: Option<Instant>,
}

impl NumberTween {
    /// Update target value and evaluate current animated value plus `needs_frame`.
    pub fn sample(
        &mut self,
        target: Option<f64>,
        now: Instant,
        reduced: bool,
    ) -> (Option<f64>, bool) {
        let target = target.filter(|v| v.is_finite());
        if !self.initialized {
            self.initialized = true;
            self.from = target;
            self.to = target;
            self.started_at = None;
            return (target, false);
        }

        let changed = match (self.to, target) {
            (Some(a), Some(b)) => (a - b).abs() > 1e-9,
            (None, None) => false,
            _ => true,
        };
        if changed {
            let current = self.eval_value(now);
            match (current, target) {
                (Some(cur), Some(next)) if !reduced => {
                    self.from = Some(cur);
                    self.to = Some(next);
                    self.started_at = Some(now);
                }
                _ => {
                    // Never animate across `None` (`—`) <-> `Some(v)`, or under reduced motion.
                    self.from = target;
                    self.to = target;
                    self.started_at = None;
                }
            }
        }

        if reduced {
            self.from = self.to;
            self.started_at = None;
            return (self.to, false);
        }

        let Some(start) = self.started_at else {
            return (self.to, false);
        };
        let elapsed = now.saturating_duration_since(start).as_secs_f32();
        let dur = KPI_TWEEN_DURATION.as_secs_f32();
        if elapsed >= dur {
            self.from = self.to;
            self.started_at = None;
            return (self.to, false);
        }
        (self.eval_value(now), true)
    }

    fn eval_value(&self, now: Instant) -> Option<f64> {
        let (Some(a), Some(b)) = (self.from, self.to) else {
            return self.to;
        };
        let Some(start) = self.started_at else {
            return Some(b);
        };
        let t = (now.saturating_duration_since(start).as_secs_f32()
            / KPI_TWEEN_DURATION.as_secs_f32())
        .clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        Some(a + (b - a) * f64::from(ease))
    }
}

/// Smooth horizontal segmented-control indicator position (`0.0..=1.0` normalized slot).
#[derive(Clone, Debug, Default)]
pub struct SegmentedPillGlider {
    initialized: bool,
    from: f32,
    to: f32,
    started_at: Option<Instant>,
}

impl SegmentedPillGlider {
    pub fn sample(
        &mut self,
        active_index: usize,
        count: usize,
        now: Instant,
        reduced: bool,
    ) -> (f32, f32, bool) {
        let count = count.max(1);
        let width = 1.0 / count as f32;
        let target = (active_index.min(count - 1) as f32) * width;
        if !self.initialized || reduced {
            self.initialized = true;
            self.from = target;
            self.to = target;
            self.started_at = None;
            return (target, width, false);
        }
        if (self.to - target).abs() > 1e-4 {
            let cur = self.eval_pos(now);
            self.from = cur;
            self.to = target;
            self.started_at = Some(now);
        }
        let Some(start) = self.started_at else {
            return (self.to, width, false);
        };
        let elapsed = now.saturating_duration_since(start).as_secs_f32();
        if elapsed >= PILL_GLIDE_DURATION.as_secs_f32() {
            self.from = self.to;
            self.started_at = None;
            return (self.to, width, false);
        }
        (self.eval_pos(now), width, true)
    }

    fn eval_pos(&self, now: Instant) -> f32 {
        let Some(start) = self.started_at else {
            return self.to;
        };
        let t = (now.saturating_duration_since(start).as_secs_f32()
            / PILL_GLIDE_DURATION.as_secs_f32())
        .clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - t).powi(3);
        self.from + (self.to - self.from) * ease
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kpi_tween_never_interpolates_across_none_and_settles_to_zero_frames() {
        let mut tw = NumberTween::default();
        let t0 = Instant::now();
        assert_eq!(tw.sample(None, t0, false), (None, false));
        // None -> Some snaps immediately without animating from 0.
        assert_eq!(tw.sample(Some(100.0), t0, false), (Some(100.0), false));
        // Some(100) -> Some(200) animates cleanly.
        let (mid, moving) = tw.sample(Some(200.0), t0, false);
        assert!(moving);
        assert!((mid.unwrap() - 100.0).abs() < 1e-4);
        let (mid2, moving2) = tw.sample(Some(200.0), t0 + Duration::from_millis(240), false);
        assert!(moving2);
        assert!(mid2.unwrap() > 150.0 && mid2.unwrap() < 200.0);
        // Settles cleanly.
        assert_eq!(
            tw.sample(Some(200.0), t0 + Duration::from_millis(600), false),
            (Some(200.0), false)
        );
        // Some -> None snaps cleanly.
        assert_eq!(
            tw.sample(None, t0 + Duration::from_millis(650), false),
            (None, false)
        );
    }
}
