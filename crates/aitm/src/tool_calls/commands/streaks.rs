use super::Command;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailureStreaks {
    pub runs: u64,
    pub calls: u64,
    pub timed: u64,
    pub total_elapsed_ms: Option<i64>,
}

impl FailureStreaks {
    fn add_call(&mut self, elapsed: Option<i64>) {
        self.calls += 1;
        if let Some(ms) = elapsed {
            self.timed += 1;
            self.total_elapsed_ms = Some(self.total_elapsed_ms.unwrap_or(0).saturating_add(ms));
        }
    }
}

type Failure = (Command, Option<i64>);

/// One ordered pass, retaining only the current session and per-label totals.
#[derive(Default)]
pub(crate) struct StreakTracker {
    source: String,
    session: String,
    last_start: Option<i64>,
    busy_until: i64,
    pending: Option<Failure>,
    previous: Option<Failure>,
    in_run: bool,
    summary: FailureStreaks,
    groups: BTreeMap<Command, FailureStreaks>,
}

impl StreakTracker {
    /// Every in-period tool call advances the timeline, including search misses.
    /// Only matching, classified, known failures supply a command.
    pub(crate) fn observe(
        &mut self,
        source: &str,
        session: &str,
        start: Option<i64>,
        elapsed: Option<i64>,
        failure: Option<Command>,
    ) {
        if source != self.source || session != self.session {
            self.confirm_pending();
            self.previous = None;
            self.in_run = false;
            self.last_start = None;
            self.busy_until = 0;
            source.clone_into(&mut self.source);
            session.clone_into(&mut self.session);
        }
        // Undated calls have no position in start order. Empty identities cannot
        // establish a shared session. Both still contribute to ordinary totals.
        let Some(start) = start else { return };
        if source.trim().is_empty() || session.trim().is_empty() {
            return;
        }
        // Defer one call so a later tie or overlap excludes both participants,
        // even when the first would have completed a streak. Keep the furthest
        // observed end across nested overlaps. Touching spans are consecutive.
        let ambiguous = self.last_start == Some(start) || start < self.busy_until;
        self.last_start = Some(start);
        self.busy_until = self.busy_until.max(start + elapsed.unwrap_or(0));
        if ambiguous {
            self.pending = None;
        }
        self.confirm_pending();
        if !ambiguous {
            self.pending = failure.map(|command| (command, elapsed));
        }
    }

    fn confirm_pending(&mut self) {
        let current = self.pending.take();
        if let Some((command, elapsed)) = current
            && let Some((previous, first_elapsed)) = self.previous
            && previous == command
        {
            for totals in [&mut self.summary, self.groups.entry(command).or_default()] {
                if !self.in_run {
                    totals.runs += 1;
                    totals.add_call(first_elapsed);
                }
                totals.add_call(elapsed);
            }
            self.in_run = true;
        } else {
            self.in_run = false;
        }
        self.previous = current;
    }

    pub(crate) fn finish(mut self) -> (FailureStreaks, BTreeMap<Command, FailureStreaks>) {
        self.confirm_pending();
        (self.summary, self.groups)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool_calls::commands::parse_label;

    #[test]
    fn counts_maximal_runs_and_only_observed_durations() {
        let cargo = parse_label("cargo test");
        let git = parse_label("git status");
        let mut tracker = StreakTracker::default();
        for (index, (command, elapsed)) in [
            (cargo, Some(10)),
            (cargo, None),
            (cargo, Some(0)),
            (None, Some(1)),
            (cargo, None),
            (cargo, None),
            (git, Some(0)),
            (git, None),
        ]
        .into_iter()
        .enumerate()
        {
            tracker.observe(
                "source",
                "session",
                Some(10 * (index as i64 + 1)),
                elapsed,
                command,
            );
        }
        let (summary, groups) = tracker.finish();
        assert_eq!(
            summary,
            FailureStreaks {
                runs: 3,
                calls: 7,
                timed: 3,
                total_elapsed_ms: Some(10)
            }
        );
        assert_eq!(
            groups[&cargo.unwrap()],
            FailureStreaks {
                runs: 2,
                calls: 5,
                timed: 2,
                total_elapsed_ms: Some(10)
            }
        );
        assert_eq!(groups[&git.unwrap()].total_elapsed_ms, Some(0));
    }

    #[test]
    fn excludes_both_sides_of_ties_and_nested_overlaps() {
        let mut tracker = StreakTracker::default();
        // Neither neighbor of the tie can pair with a tied call. The long
        // overlap also excludes the call at 80 even after the inner one ends.
        for (start, elapsed) in [
            (10, 1),
            (20, 1),
            (20, 0),
            (30, 1),
            (40, 60),
            (50, 1),
            (80, 1),
            (100, 1),
        ] {
            tracker.observe(
                "source",
                "session",
                Some(start),
                Some(elapsed),
                parse_label("cargo test"),
            );
        }
        assert_eq!(tracker.finish().0, FailureStreaks::default());
    }

    #[test]
    fn keeps_sessions_and_sources_separate_even_at_the_end_of_a_run() {
        let mut tracker = StreakTracker::default();
        for (source, session, start) in [
            ("a", "", Some(1)),
            ("a", "", Some(2)),
            ("a", "1", None),
            ("a", "1", Some(1)),
            ("a", "2", Some(2)),
            ("b", "2", Some(3)),
            ("b", "2", Some(4)),
            ("c", "2", Some(5)),
        ] {
            tracker.observe(source, session, start, None, parse_label("git status"));
        }
        assert_eq!(
            tracker.finish().0,
            FailureStreaks {
                runs: 1,
                calls: 2,
                timed: 0,
                total_elapsed_ms: None
            }
        );
    }
}
