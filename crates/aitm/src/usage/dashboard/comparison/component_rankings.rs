//! Compare each component independently so a gap in one cannot hide the other.
use super::{
    Change, Identity, Index, NaiveDate, Period, Query, Serialize, model_counts, session_counts,
};

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    identity: Identity,
    #[serde(flatten)]
    tokens: Change,
    largest_increase: bool,
}

#[derive(Default, Serialize)]
struct Ranking {
    rows: Vec<Row>,
    unavailable: Vec<Row>,
}

impl Ranking {
    fn add(&mut self, identity: Identity, previous: Option<i128>, current: Option<i128>) {
        let delta = previous.zip(current).map(|(a, b)| b - a);
        let row = Row {
            identity,
            tokens: Change {
                previous,
                current,
                delta,
            },
            largest_increase: false,
        };
        if delta.is_some() {
            self.rows.push(row);
        } else {
            self.unavailable.push(row);
        }
    }

    fn rank(&mut self) {
        self.rows.sort_unstable_by(|a, b| {
            b.tokens
                .delta
                .cmp(&a.tokens.delta)
                .then_with(|| a.key().cmp(&b.key()))
        });
        self.unavailable
            .sort_unstable_by(|a, b| a.key().cmp(&b.key()));
        if let Some(max) = self
            .rows
            .first()
            .and_then(|r| r.tokens.delta)
            .filter(|&n| n > 0)
        {
            for row in self
                .rows
                .iter_mut()
                .take_while(|r| r.tokens.delta == Some(max))
            {
                row.largest_increase = true;
            }
        }
    }

    fn print(&self, label: &str, models: bool) {
        let groups = if models { "models" } else { "sessions" };
        println!("\n{label} tokens");
        if self.rows.is_empty() {
            println!("No comparable {groups}.");
        } else if !self.rows[0].largest_increase {
            println!("No increase among comparable {groups}.");
        }
        if self.rows.is_empty() && self.unavailable.is_empty() {
            return;
        }
        println!(
            "{:>12} {:>12} {:>12}  {}",
            "Previous",
            "Current",
            "Change",
            if models {
                "Model / provider"
            } else {
                "Session / client"
            }
        );
        for row in &self.rows {
            row.print();
        }
        if !self.unavailable.is_empty() {
            println!("Unavailable (unranked):");
            for row in &self.unavailable {
                row.print();
            }
        }
    }
}

impl Row {
    fn key(&self) -> (&str, &str) {
        match &self.identity {
            Identity::Model { provider, model } => (provider, model),
            Identity::Session {
                client,
                session_ref,
            } => (session_ref, client),
        }
    }

    fn print(&self) {
        let marker = if self.largest_increase {
            "  Largest increase"
        } else {
            ""
        };
        let label = match &self.identity {
            Identity::Model { provider, model } => format!("{model:?} / {provider:?}"),
            Identity::Session {
                client,
                session_ref,
            } => format!("ref={session_ref} / {client}"),
        };
        println!("{}  {label}{marker}", self.tokens.columns());
    }
}

#[derive(Serialize)]
pub(super) struct Comparison {
    unit: &'static str,
    fresh_input: Ranking,
    output: Ranking,
    previous_unattributed_records: usize,
    current_unattributed_records: usize,
}

pub(super) fn compare(
    index: &Index,
    q: &Query,
    today: NaiveDate,
    previous: Period,
    models: bool,
) -> Comparison {
    let mut fresh_input = Ranking::default();
    let mut output = Ranking::default();
    let mut add = |identity: Identity, [old, new]: [super::components::Counts; 2]| {
        let [old_input, old_output] = old.complete_components();
        let [new_input, new_output] = new.complete_components();
        fresh_input.add(identity.clone(), old_input, new_input);
        output.add(identity, old_output, new_output);
    };
    let [previous_unattributed_records, current_unattributed_records] = if models {
        model_counts(index, q, today, previous, false, add)
    } else {
        session_counts(index, q, today, previous, |client, session_ref, counts| {
            add(
                Identity::Session {
                    client: client.into(),
                    session_ref,
                },
                counts,
            )
        })
    };
    fresh_input.rank();
    output.rank();
    Comparison {
        unit: "tokens",
        fresh_input,
        output,
        previous_unattributed_records,
        current_unattributed_records,
    }
}

impl Comparison {
    pub(super) fn print(&self, models: bool) {
        println!(
            "Fresh input excludes cache reads and writes. Output excludes separately counted reasoning."
        );
        self.fresh_input.print("Fresh input", models);
        self.output.print("Output", models);
        println!(
            "Unattributed records excluded (previous → current): {} → {}",
            self.previous_unattributed_records, self.current_unattributed_records
        );
        println!(
            "— = missing or incomplete coverage. Each component needs both periods. Verified zeros count."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{dashboard::Group, events::Record};

    #[test]
    fn model_totals_merge_clients_but_keep_providers_and_coverage_separate() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let q = Query {
            group: Group::Model,
            period: Period::Today,
            ..Default::default()
        };
        let mut records = Vec::new();
        for day in [today.pred_opt().unwrap(), today] {
            let record = |provider: &str, client: &str| Record {
                provider: provider.into(),
                model: "shared".into(),
                client: client.into(),
                input: 10,
                output: if day == today { 30 } else { 20 },
                at: Some(
                    day.and_hms_opt(0, 0, 0)
                        .unwrap()
                        .and_utc()
                        .timestamp_millis(),
                ),
                ..Default::default()
            };
            records.extend([
                record("one", "claude"),
                record("one", "codex"),
                record("two", "claude"),
                record("unknown", "claude"),
                Record {
                    aggregate: true,
                    ..record("two", "claude")
                },
            ]);
        }
        let result = compare(
            &Index::new(records, chrono_tz::UTC),
            &q,
            today,
            q.period.preceding(today).unwrap(),
            true,
        );
        assert_eq!(result.current_unattributed_records, 1);
        assert_eq!(result.fresh_input.rows.len(), 1);
        assert_eq!(result.fresh_input.rows[0].key(), ("two", "shared"));
        assert_eq!(result.fresh_input.rows[0].tokens.current, Some(10));
        assert_eq!(result.fresh_input.unavailable[0].key(), ("one", "shared"));
        assert_eq!(result.output.rows.len(), 2);
        assert_eq!(result.output.rows[0].tokens.delta, Some(20));
        assert_eq!(result.output.rows[1].tokens.delta, Some(10));
    }

    #[test]
    fn client_scoped_totals_require_independent_coverage_on_both_sides() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let q = Query {
            group: Group::Session,
            period: Period::Today,
            models: [("openai".into(), "shared".into())].into(),
            ..Default::default()
        };
        let record = |client: &str, day: NaiveDate, input, output| Record {
            client: client.into(),
            provider: "openai".into(),
            model: "shared".into(),
            session: Some("private-session".into()),
            at: Some(
                day.and_hms_opt(0, 0, 0)
                    .unwrap()
                    .and_utc()
                    .timestamp_millis(),
            ),
            input,
            output,
            ..Default::default()
        };
        let yesterday = today.pred_opt().unwrap();
        let records = vec![
            record("claude", yesterday, 10, 20),
            record("claude", today, i64::MAX, 5),
            record("claude", today, i64::MAX, 0),
            record("codex", yesterday, 10, 5),
            record("codex", today, 1000, 10),
            record("unsplit", yesterday, 10, 1),
            record("unsplit", today, 5000, 6),
            Record {
                aggregate: true,
                ..record("claude", today, 100, 100)
            },
            Record {
                session: None,
                ..record("claude", today, 100, 100)
            },
        ];
        let result = compare(
            &Index::new(records, chrono_tz::UTC),
            &q,
            today,
            q.period.preceding(today).unwrap(),
            false,
        );
        assert_eq!(result.current_unattributed_records, 1);
        let fresh = &result.fresh_input;
        assert_eq!(fresh.rows.len(), 1);
        assert!(
            matches!(&fresh.rows[0].identity, Identity::Session {client,..} if client=="claude")
        );
        assert_eq!(
            fresh.rows[0].tokens.delta,
            Some(2 * i128::from(i64::MAX) - 10)
        );
        assert!(fresh.rows[0].largest_increase);
        assert_eq!(fresh.unavailable.len(), 2);
        let output = &result.output;
        assert_eq!(output.rows.len(), 2);
        assert!(
            output
                .rows
                .iter()
                .all(|r| r.largest_increase && r.tokens.delta == Some(5))
        );
        assert!(output.rows[0].key() < output.rows[1].key());
        assert!(output.unavailable[0].identity == fresh.rows[0].identity);
        assert_eq!(output.unavailable[0].tokens.current, None);
        assert!(
            !serde_json::to_string(&result)
                .unwrap()
                .contains("private-session")
        );
    }
}
