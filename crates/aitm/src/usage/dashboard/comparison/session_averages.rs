//! Compare session breadth and mean usage without exposing individual session keys.
use super::{Change, Index, Key, NaiveDate, Period, Query, Serialize, attributed_session};

#[derive(Default)]
struct Counts {
    sessions: i128,
    attributed: i128,
    unattributed: i128,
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
    let collect = |query: &Query| {
        let mut observed = None;
        // The filtered Session report groups by (client, original ID) within
        // this period, even when the same session spans days or projects.
        for row in index.report(query, today).rows.iter() {
            let (Key::Session(client, id), Some(tokens)) = (&row.key, row.values.tokens) else {
                continue;
            };
            let counts = observed.get_or_insert_with(Counts::default);
            if id.as_ref().is_some_and(|id| attributed_session(client, id)) {
                counts.sessions += 1;
                counts.attributed += i128::from(tokens);
            } else {
                counts.unattributed += i128::from(tokens);
            }
        }
        observed
    };
    let a = collect(&Query {
        period: previous,
        ..q.clone()
    });
    let b = collect(q);
    let counts = |get: fn(&Counts) -> i128| change(a.as_ref().map(get), b.as_ref().map(get));
    Comparison {
        sessions: counts(|v| v.sessions),
        attributed_tokens: counts(|v| v.attributed),
        tokens_per_session: change(
            a.as_ref().and_then(Counts::mean),
            b.as_ref().and_then(Counts::mean),
        ),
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
        let mean = &self.tokens_per_session;
        let number = |v: Option<f64>| v.map_or_else(|| "—".into(), |n| format!("{n:.2}"));
        println!(
            "{:>12} {:>12} {:>12}  Tokens per attributed session",
            number(mean.previous),
            number(mean.current),
            mean.delta
                .map_or_else(|| "—".into(), |n| format!("{n:+.2}"))
        );
        println!(
            "{}  Unattributed tokens (excluded)",
            self.unattributed_tokens.columns()
        );
        println!("— = no observation or undefined average. Changes require both values.");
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
                "unattributed_tokens":{"previous":71,"current":90,"delta":19}
            })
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
            result["attributed_tokens"],
            json!({"previous":0,"current":0,"delta":0})
        );
    }
}
