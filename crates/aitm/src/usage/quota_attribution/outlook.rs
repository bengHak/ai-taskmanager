//! Compare only the selected, verified Codex RPC windows for this account and plan.
use super::{
    ReportedSampleSummary, format_interval, format_window_name, local_time, upcoming_credits,
};
use crate::usage::quota_history::exhaustion_time;
use chrono_tz::Tz;
use serde::Serialize;

#[derive(Serialize)]
pub(super) struct LimitOutlook {
    #[serde(flatten)]
    status: Status,
    assessed_windows: usize,
    selected_windows: usize,
    timezone: &'static str,
    checked_at_local: Option<String>,
    banked_resets_expiring_by_estimate: Option<usize>,
    windows: Vec<LimitWindow>,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum Status {
    Unavailable,
    NoCrossingBeforeReset,
    Reached,
    Estimated {
        basis: &'static str,
        estimated_at: i64,
        estimated_at_local: String,
        seconds_from_check: i64,
    },
}

#[derive(Serialize)]
struct LimitWindow {
    window_key: String,
    scope: Option<String>,
    duration_minutes: i64,
    resets_at: i64,
    resets_at_local: String,
}

impl LimitOutlook {
    pub(super) fn new(
        sample: &ReportedSampleSummary,
        verified: &[usize],
        now: i64,
        zone: Tz,
    ) -> Self {
        let checked = sample.checked_at;
        let mut result = Self {
            status: Status::Unavailable,
            assessed_windows: 0,
            selected_windows: sample.windows.len(),
            timezone: zone.name(),
            checked_at_local: local_time(Some(checked), zone),
            banked_resets_expiring_by_estimate: None,
            windows: vec![],
        };
        // Other providers may have delayed rendering since verification.
        if sample.stale || !(0..=300).contains(&now.saturating_sub(checked)) {
            return result;
        }
        let mut earliest = None;
        for &index in verified {
            let window = &sample.windows[index];
            let (Some(duration_minutes), Some(reset), Some(used)) = (
                window.duration_minutes,
                window.resets_at,
                window.used_percent,
            ) else {
                continue;
            };
            if reset <= now {
                continue;
            }
            // A reached limit is a fact at check time, not a reconstructed crossing.
            let at = if used == 100.0 {
                checked
            } else {
                let Some(rate) = window
                    .observed_change
                    .as_ref()
                    .and_then(|c| c.percentage_points_per_hour)
                else {
                    continue;
                };
                if !rate.is_finite() || rate < 0.0 {
                    continue;
                }
                let Some(at) = exhaustion_time(checked, used, rate / 3600.0) else {
                    // A measured flat interval has no crossing at this pace.
                    if rate == 0.0 {
                        result.assessed_windows += 1;
                    }
                    continue;
                };
                if at <= now {
                    continue;
                }
                at
            };
            result.assessed_windows += 1;
            if at >= reset || earliest.is_some_and(|first| at > first) {
                continue;
            }
            if earliest != Some(at) {
                result.windows.clear();
                earliest = Some(at);
            }
            result.windows.push(LimitWindow {
                window_key: window.window_key.clone(),
                scope: window.scope.clone(),
                duration_minutes,
                resets_at: reset,
                resets_at_local: local_time(Some(reset), zone).expect("verified reset"),
            });
        }
        result.status = match earliest {
            Some(at) if at == checked => Status::Reached,
            Some(at) => Status::Estimated {
                basis: "observed_pace",
                estimated_at: at,
                estimated_at_local: local_time(Some(at), zone).expect("between check and reset"),
                seconds_from_check: at - checked,
            },
            None if result.assessed_windows > 0
                && result.assessed_windows == result.selected_windows =>
            {
                Status::NoCrossingBeforeReset
            }
            None => Status::Unavailable,
        };
        // Compare once per account, even for tied windows. Use the same
        // absolute second as the outlook, independent of display rounding.
        if let Status::Estimated { estimated_at, .. } = result.status {
            result.banked_resets_expiring_by_estimate =
                upcoming_credits(sample, now).map(|credits| {
                    credits
                        .iter()
                        .filter(|(_, expiry)| *expiry <= estimated_at)
                        .count()
                });
        }
        result
    }

    pub(super) fn print(&self) {
        println!(
            "  limit outlook: {} of {} selected windows assessed",
            self.assessed_windows, self.selected_windows
        );
        let description = match &self.status {
            Status::Unavailable => "unavailable".into(),
            Status::NoCrossingBeforeReset => "no crossing before reset at the observed pace".into(),
            Status::Reached => "already at 100% when checked".into(),
            Status::Estimated {
                estimated_at_local,
                seconds_from_check,
                ..
            } => {
                let interval = if seconds_from_check % 3600 == 0 {
                    format!("{} h", seconds_from_check / 3600)
                } else {
                    format_interval(*seconds_from_check)
                };
                format!(
                    "earliest estimate if the observed pace continues: 100% at {estimated_at_local}\n    (+{interval} from provider check)"
                )
            }
        };
        println!("    {description}");
        if matches!(self.status, Status::Estimated { .. }) {
            let count = self
                .banked_resets_expiring_by_estimate
                .map_or_else(|| "unavailable".into(), |n| n.to_string());
            println!("    banked resets expiring by that estimate: {count}");
        }
        for w in &self.windows {
            let scope = w.scope.as_deref().unwrap_or("Account");
            let name = format_window_name(Some(w.duration_minutes));
            println!("    [{scope} · {name}] resets {}", w.resets_at_local);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::quota_attribution::{
        ObservedChange, ReportedWindowStatus, ReportedWindowSummary,
    };

    const CHECKED: i64 = 1_800_000_000;

    fn sample(used: f64, points: f64, left: i64) -> ReportedSampleSummary {
        ReportedSampleSummary {
            account_short: None,
            plan: Some("pro".into()),
            checked_at: CHECKED,
            stale: false,
            windows: vec![ReportedWindowSummary {
                window_key: "codex:300".into(),
                scope: Some("codex".into()),
                duration_minutes: Some(300),
                used_percent: Some(used),
                remaining_percent: Some(100. - used),
                status: ReportedWindowStatus::Measured,
                resets_at: Some(CHECKED + left),
                observed_change: Some(ObservedChange {
                    previous_checked_at: CHECKED - 1800,
                    previous_used_percent: used - points,
                    elapsed_seconds: 1800,
                    percentage_points: points,
                    percentage_points_per_hour: Some(points * 2.),
                }),
                even_budget: None,
            }],
            banked_resets: None,
            credits: None,
            extra_credits: None,
        }
    }

    #[test]
    fn crossing_must_be_strictly_future_and_before_reset_at_display() {
        let status = |s: &ReportedSampleSummary, delay| {
            LimitOutlook::new(s, &[0], CHECKED + delay, chrono_tz::UTC).status
        };
        for left in [7199, 7200] {
            assert!(matches!(
                status(&sample(60., 10., left), 0),
                Status::NoCrossingBeforeReset
            ));
        }
        let valid = sample(60., 10., 7201);
        assert!(matches!(
            status(&valid, 300),
            Status::Estimated {
                seconds_from_check: 7200,
                ..
            }
        ));
        for delay in [-1, 301] {
            assert!(matches!(status(&valid, delay), Status::Unavailable));
        }
        // A display rounded to one decimal place would incorrectly suggest 100%.
        let close = sample(99.99, 0.18, 120);
        assert!(matches!(
            status(&close, 99),
            Status::Estimated {
                seconds_from_check: 100,
                ..
            }
        ));
        assert!(matches!(status(&close, 100), Status::Unavailable));
        let reached = sample(100., 0., 120);
        assert!(matches!(status(&reached, 119), Status::Reached));
        assert!(matches!(status(&reached, 120), Status::Unavailable));
    }

    #[test]
    fn count_only_live_credits_through_the_first_estimated_second() {
        use super::super::ReportedCreditSummary;
        let mut current = sample(60., 10., 15600);
        let credit = |offset| ReportedCreditSummary {
            kind: None,
            expires_at: Some(CHECKED + offset),
            expired: false,
        };
        current.banked_resets = Some(4);
        current.credits = Some(vec![
            credit(-1),
            credit(1),
            credit(2),
            credit(7199),
            credit(7200),
            credit(7201),
            ReportedCreditSummary {
                expired: true,
                ..credit(7200)
            },
        ]);
        let count = |s: &ReportedSampleSummary, delay| {
            LimitOutlook::new(s, &[0], CHECKED + delay, chrono_tz::UTC)
                .banked_resets_expiring_by_estimate
        };
        // Rendering one second after the check excludes the credit expiring now.
        assert_eq!(count(&current, 1), Some(3));
        assert_eq!(count(&current, 2), None); // balance no longer matches
        assert_eq!(count(&current, 301), None);
        current.windows[0]
            .observed_change
            .as_mut()
            .unwrap()
            .percentage_points_per_hour = Some(20.004);
        assert_eq!(count(&current, 1), Some(2)); // +7199s despite the similar displayed pace
        current.stale = true;
        assert_eq!(count(&current, 1), None);
    }

    #[test]
    fn rank_before_display_rounding_and_never_clear_an_unassessed_window() {
        let mut current = sample(60., 10., 15600);
        let mut other = sample(60., 10.002, 86400).windows.remove(0);
        other.duration_minutes = Some(10080);
        other.window_key = "codex:10080".into();
        current.windows.push(other);
        let assess = |s: &ReportedSampleSummary, verified: &[usize]| {
            LimitOutlook::new(s, verified, CHECKED, chrono_tz::UTC)
        };
        let result = assess(&current, &[0, 1]);
        assert_eq!(result.windows.len(), 1);
        assert_eq!(result.windows[0].duration_minutes, 10080);
        assert!(matches!(
            result.status,
            Status::Estimated {
                seconds_from_check: 7199,
                ..
            }
        ));
        current.windows[0].resets_at = Some(CHECKED + 7200);
        let partial = assess(&current, &[0]);
        assert_eq!(partial.assessed_windows, 1);
        assert!(matches!(partial.status, Status::Unavailable));
        current.stale = true;
        assert!(matches!(
            assess(&current, &[0, 1]).status,
            Status::Unavailable
        ));
    }
}
