//! Compare session counts and token distributions without exposing session keys.
use super::{Change, Index, Key, NaiveDate, Period, Query, Serialize, attributed_session};
use crate::usage::dashboard::Sort;

#[derive(Default)]
struct Counts {
    sessions: i128,
    attributed: i128,
    unattributed: i128,
    median: Option<f64>,
    largest_share_percent: Option<f64>,
}

impl Counts {
    fn mean(&self) -> Option<f64> {
        (self.sessions > 0).then(|| self.attributed as f64 / self.sessions as f64)
    }
}

#[derive(Serialize)]
pub(super) struct Comparison {
    sessions: Change,
    attributed_tokens: Change,
    tokens_per_session: Change<f64>,
    median_tokens_per_session: Change<f64>,
    largest_session_share_percent: Change<f64>,
    unattributed_tokens: Change,
}

fn change<T: Copy + std::ops::Sub<Output = T>>(
    previous: Option<T>,
    current: Option<T>,
) -> Change<T> {
    Change {
        previous,
        current,
        delta: previous.zip(current).map(|(a, b)| b - a),
    }
}

pub(super) fn compare(index: &Index, q: &Query, today: NaiveDate, previous: Period) -> Comparison {
    let collect = |period| {
        let mut observed = None;
        // Use the full report's token order, regardless of the caller's display
        // sort. Each (client, original ID) already spans all days and projects.
        let query = Query {
            period,
            sort: Sort::Tokens,
            ascending: true,
            ..q.clone()
        };
        let mut totals = Vec::new();
        for row in index.report(&query, today).rows.iter() {
            let (Key::Session(client, id), Some(tokens)) = (&row.key, row.values.tokens) else {
                continue;
            };
            let counts = observed.get_or_insert_with(Counts::default);
            if id.as_ref().is_some_and(|id| attributed_session(client, id)) {
                totals.push(tokens);
                counts.attributed += i128::from(tokens);
            } else {
                counts.unattributed += i128::from(tokens);
            }
        }
        let mut counts = observed?;
        let n = totals.len();
        counts.sessions = n as i128;
        if let Some(&largest) = totals.last() {
            let middle = i128::from(totals[(n - 1) / 2]) + i128::from(totals[n / 2]);
            counts.median = Some(middle as f64 / 2.0);
            counts.largest_share_percent =
                (counts.attributed > 0).then(|| 100.0 * largest as f64 / counts.attributed as f64);
        }
        Some(counts)
    };
    let a = collect(previous);
    let b = collect(q.period);
    let counts = |get: fn(&Counts) -> i128| change(a.as_ref().map(get), b.as_ref().map(get));
    let metric = |get: fn(&Counts) -> Option<f64>| {
        change(a.as_ref().and_then(get), b.as_ref().and_then(get))
    };
    Comparison {
        sessions: counts(|v| v.sessions),
        attributed_tokens: counts(|v| v.attributed),
        tokens_per_session: metric(Counts::mean),
        median_tokens_per_session: metric(|v| v.median),
        largest_session_share_percent: metric(|v| v.largest_share_percent),
        unattributed_tokens: counts(|v| v.unattributed),
    }
}

impl Comparison {
    pub(super) fn print(&self) {
        println!(
            "{:>12} {:>12} {:>12}  Metric",
            "Previous", "Current", "Change"
        );
        println!("{}  Distinct attributed sessions", self.sessions.columns());
        println!("{}  Attributed tokens", self.attributed_tokens.columns());
        let decimal = |value: &Change<f64>, unit: &str, delta_unit: &str, label: &str| {
            let number = |v: Option<f64>| v.map_or_else(|| "—".into(), |n| format!("{n:.2}{unit}"));
            println!(
                "{:>12} {:>12} {:>12}  {label}",
                number(value.previous),
                number(value.current),
                value
                    .delta
                    .map_or_else(|| "—".into(), |n| format!("{n:+.2}{delta_unit}"))
            );
        };
        decimal(
            &self.tokens_per_session,
            "",
            "",
            "Tokens per attributed session",
        );
        decimal(
            &self.median_tokens_per_session,
            "",
            "",
            "Median tokens per attributed session",
        );
        decimal(
            &self.largest_session_share_percent,
            "%",
            " pp",
            "Largest session share of attributed tokens",
        );
        println!(
            "{}  Unattributed tokens (excluded)",
            self.unattributed_tokens.columns()
        );
        println!("pp = percentage points. — = missing or undefined. Changes require both values.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{dashboard::Group, events::Record};
    use serde_json::json;

    fn record(day: u32, client: &str, session: Option<&str>, input: i64) -> Record {
        Record {
            provider: "openai".into(),
            model: "example".into(),
            at: Some(
                NaiveDate::from_ymd_opt(2026, 12, day)
                    .unwrap()
                    .and_hms_opt(12, 0, 0)
                    .unwrap()
                    .and_utc()
                    .timestamp_millis(),
            ),
            client: client.into(),
            session: session.map(str::to_owned),
            input,
            messages: 17,
            ..Default::default()
        }
    }

    fn report(records: Vec<Record>) -> serde_json::Value {
        let today = NaiveDate::from_ymd_opt(2026, 12, 11).unwrap();
        let query = Query {
            group: Group::Session,
            period: Period::Custom(today.pred_opt().unwrap(), today),
            models: [("openai".into(), "example".into())].into(),
            sort: Sort::Name,
            ..Default::default()
        };
        let index = Index::new(records, chrono_tz::UTC);
        serde_json::to_value(compare(
            &index,
            &query,
            today,
            query.period.preceding(today).unwrap(),
        ))
        .unwrap()
    }

    #[test]
    fn sessions_are_distinct_per_client_and_period_across_projects_and_days() {
        let id = Some("private-session");
        let result = report(vec![
            record(8, "codex", id, 2),
            record(9, "codex", id, 1),
            record(9, "claude", id, 2),
            record(9, "unknown", id, 71),
            record(10, "codex", id, 3),
            Record {
                project: Some(("private".into(), "other".into())),
                ..record(11, "codex", id, 1)
            },
            record(11, "codex", Some("other"), 0),
            record(11, "codex", Some("unknown"), 10),
            record(11, "codex", Some(" "), 30),
            record(11, "codex", None, 50),
            Record {
                aggregate: true,
                ..record(11, "codex", id, 999)
            },
            Record {
                at: None,
                ..record(11, "codex", id, 999)
            },
            Record {
                provider: "other".into(),
                ..record(11, "codex", id, 999)
            },
        ]);
        assert_eq!(
            result,
            json!({
                "sessions":{"previous":2,"current":2,"delta":0},
                "attributed_tokens":{"previous":5,"current":4,"delta":-1},
                "tokens_per_session":{"previous":2.5,"current":2.0,"delta":-0.5},
                "median_tokens_per_session":{"previous":2.5,"current":2.0,"delta":-0.5},
                "largest_session_share_percent":{"previous":60.0,"current":100.0,"delta":40.0},
                "unattributed_tokens":{"previous":71,"current":90,"delta":19}
            })
        );
    }

    #[test]
    fn unchanged_mean_can_hide_a_larger_share_and_lower_median() {
        let mut records = Vec::new();
        for (id, tokens) in [("a", 500), ("b", 1000), ("c", 500), ("d", 500)] {
            records.push(record(8, "codex", Some(id), 625));
            records.push(record(10, "codex", Some(id), tokens - 100));
            records.push(record(11, "codex", Some(id), 100));
        }
        records.push(record(10, "codex", None, 9000));
        let result = report(records);
        assert_eq!(
            result["tokens_per_session"],
            json!({"previous":625.0,"current":625.0,"delta":0.0})
        );
        assert_eq!(
            result["median_tokens_per_session"],
            json!({"previous":625.0,"current":500.0,"delta":-125.0})
        );
        assert_eq!(
            result["largest_session_share_percent"],
            json!({"previous":25.0,"current":40.0,"delta":15.0})
        );
    }

    #[test]
    fn median_uses_all_sessions_and_handles_large_middle_values() {
        let large = 1_i64 << 62;
        let mut records = vec![
            record(8, "codex", Some("a"), large),
            record(8, "codex", Some("b"), large),
        ];
        for n in 1..=101 {
            records.push(record(11, "codex", Some(&n.to_string()), n));
        }
        let result = report(records);
        assert_eq!(
            result["median_tokens_per_session"]["previous"],
            large as f64
        );
        assert_eq!(result["median_tokens_per_session"]["current"], 51.0);
        assert_eq!(result["largest_session_share_percent"]["previous"], 50.0);
        assert_eq!(
            result["largest_session_share_percent"]["current"],
            100.0 / 51.0
        );
    }

    #[test]
    fn missing_period_unattributed_only_and_observed_zero_are_distinct() {
        let result = report(vec![record(11, "codex", None, 30)]);
        assert_eq!(
            result["sessions"],
            json!({"previous":null,"current":0,"delta":null})
        );
        assert_eq!(result["attributed_tokens"], result["sessions"]);
        assert_eq!(
            result["tokens_per_session"],
            json!({"previous":null,"current":null,"delta":null})
        );
        assert_eq!(
            result["median_tokens_per_session"],
            result["tokens_per_session"]
        );
        assert_eq!(
            result["largest_session_share_percent"],
            result["tokens_per_session"]
        );
        assert_eq!(
            result["unattributed_tokens"],
            json!({"previous":null,"current":30,"delta":null})
        );

        let result = report(vec![
            record(8, "codex", None, 0),
            record(10, "codex", Some("zero"), 0),
        ]);
        assert_eq!(
            result["sessions"],
            json!({"previous":0,"current":1,"delta":1})
        );
        assert_eq!(
            result["tokens_per_session"],
            json!({"previous":null,"current":0.0,"delta":null})
        );
        assert_eq!(
            result["median_tokens_per_session"],
            result["tokens_per_session"]
        );
        assert_eq!(
            result["largest_session_share_percent"],
            json!({"previous":null,"current":null,"delta":null})
        );
        assert_eq!(
            result["attributed_tokens"],
            json!({"previous":0,"current":0,"delta":0})
        );
    }
}
