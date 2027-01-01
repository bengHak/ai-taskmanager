//! Keep per-record coverage until each group's two input totals are known.
use super::{
    Identity, Index, Key, NaiveDate, Period, Query, Serialize, components::Counts,
    components::InputSummary, session_counts,
};

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    identity: Identity,
    previous: InputSummary,
    current: InputSummary,
    delta_percentage_points: Option<f64>,
}

#[derive(Serialize, Default)]
pub(super) struct Comparison {
    rows: Vec<Row>,
    unavailable: Vec<Row>,
    previous_unattributed_records: usize,
    current_unattributed_records: usize,
}

pub(super) fn compare(index: &Index, q: &Query, today: NaiveDate, previous: Period) -> Comparison {
    let mut report = Comparison::default();
    [
        report.previous_unattributed_records,
        report.current_unattributed_records,
    ] = session_counts(
        index,
        q,
        today,
        previous,
        |client, session_ref, [old, new]| {
            report.add(
                Identity::Session {
                    client: client.into(),
                    session_ref,
                },
                [old, new],
            );
        },
    );
    report.ranked()
}

pub(super) fn models(index: &Index, q: &Query, today: NaiveDate, previous: Period) -> Comparison {
    let prior = Query {
        period: previous,
        ..q.clone()
    };
    let mut pairs = std::collections::BTreeMap::<(&str, &str), [Counts; 2]>::new();
    for (side, query) in [&prior, q].into_iter().enumerate() {
        for (v, _) in index.matching(query, today) {
            if v.client == "codex" && !v.aggregate {
                pairs.entry((&v.provider, &v.model)).or_default()[side].add(v);
            }
        }
    }
    let needle = q.search.trim().to_lowercase();
    let mut report = Comparison::default();
    for ((provider, model), [old, new]) in pairs {
        if !needle.is_empty()
            && !Key::Model(provider.into(), model.into())
                .label()
                .to_lowercase()
                .contains(&needle)
        {
            continue;
        }
        if super::known(provider) && super::known(model) {
            report.add(
                Identity::Model {
                    provider: provider.into(),
                    model: model.into(),
                },
                [old, new],
            );
        } else {
            report.previous_unattributed_records += old.records;
            report.current_unattributed_records += new.records;
        }
    }
    report.ranked()
}

impl Comparison {
    fn add(&mut self, identity: Identity, [old, new]: [Counts; 2]) {
        let previous = old.input_summary();
        let current = new.input_summary();
        let delta_percentage_points = previous
            .cache_read_percent
            .zip(current.cache_read_percent)
            .map(|(a, b)| b - a);
        let row = Row {
            identity,
            previous,
            current,
            delta_percentage_points,
        };
        if delta_percentage_points.is_some() {
            self.rows.push(row);
        } else {
            self.unavailable.push(row);
        }
    }

    fn ranked(mut self) -> Self {
        self.rows.sort_unstable_by(|a, b| {
            a.delta_percentage_points
                .unwrap()
                .total_cmp(&b.delta_percentage_points.unwrap())
                .then_with(|| a.key().cmp(&b.key()))
        });
        self.unavailable
            .sort_unstable_by(|a, b| a.key().cmp(&b.key()));
        self
    }

    pub(super) fn print(&self, models: bool) {
        println!(
            "Share = cache reads / eligible input (fresh input + cache reads). Change in percentage points (pp)."
        );
        println!(
            "Previous  Current     Change   Fresh input   Cache reads   Eligible input   {}",
            if models {
                "Model / provider"
            } else {
                "Session / client"
            }
        );
        println!("                               Previous → current tokens in each column");
        if self.rows.is_empty() {
            println!(
                "No comparable {}.",
                if models { "models" } else { "sessions" }
            );
        }
        for row in &self.rows {
            row.print();
        }
        if !self.unavailable.is_empty() {
            println!("Unavailable (unranked):");
            for row in &self.unavailable {
                row.print();
            }
        }
        println!(
            "Unattributed records excluded (previous → current): {} → {}",
            self.previous_unattributed_records, self.current_unattributed_records
        );
        println!(
            "— = unavailable. Both periods need complete Codex input. Measured zeros count. Missing or unverified cache reads leave the share unavailable."
        );
    }
}

impl Row {
    fn key(&self) -> (&str, &str) {
        match &self.identity {
            Identity::Model { provider, model } => (model, provider),
            Identity::Session {
                client,
                session_ref,
            } => (session_ref, client),
        }
    }

    fn print(&self) {
        let percent = |n: Option<f64>| n.map_or_else(|| "—".into(), |v| format!("{v:.2}%"));
        let delta = self
            .delta_percentage_points
            .map_or_else(|| "—".into(), |v| format!("{v:+.2} pp"));
        let pair = |get: fn(&InputSummary) -> Option<i128>| {
            let count = |n: Option<i128>| n.map_or_else(|| "—".into(), |v| v.to_string());
            format!(
                "{} → {}",
                count(get(&self.previous)),
                count(get(&self.current))
            )
        };
        println!(
            "{:>8} {:>8} {:>10}   {:<13} {:<13} {:<16} {}",
            percent(self.previous.cache_read_percent),
            percent(self.current.cache_read_percent),
            delta,
            pair(|v| v.fresh_input),
            pair(|v| v.cache_read),
            pair(|v| v.eligible_input_tokens),
            match &self.identity {
                Identity::Model { provider, model } => format!("{model:?} / {provider:?}"),
                Identity::Session {
                    client,
                    session_ref,
                } => format!("ref={session_ref} / {client}"),
            }
        );
    }
}

#[cfg(test)]
mod tests {
    use super::super::session_reference;
    use super::*;
    use crate::usage::{dashboard::Group, events::Record};

    fn record(id: &str, day: u32, input: i64, cache_read: i64) -> Record {
        Record {
            client: "codex".into(),
            provider: "openai".into(),
            model: "shared".into(),
            session: Some(id.into()),
            at: Some(
                NaiveDate::from_ymd_opt(2026, 12, day)
                    .unwrap()
                    .and_hms_opt(0, 0, 0)
                    .unwrap()
                    .and_utc()
                    .timestamp_millis(),
            ),
            input,
            cache_read,
            ..Default::default()
        }
    }

    fn report(records: Vec<Record>) -> Comparison {
        let q = Query {
            group: Group::Session,
            period: Period::Today,
            models: [("openai".into(), "shared".into())].into(),
            ..Default::default()
        };
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        compare(
            &Index::new(records, chrono_tz::UTC),
            &q,
            today,
            q.period.preceding(today).unwrap(),
        )
    }

    #[test]
    fn model_shares_use_sums_and_require_both_complete_periods() {
        let make = |name: &str, day, input, cached| {
            let mut v = record("same-session", day, input, cached);
            v.model = name.into();
            v
        };
        let mut zero = make("zero", 10, 1000, 0);
        zero.measured_zero_cache_read = true;
        let mut other = make("weighted", 10, 1, 900);
        other.client = "claude".into();
        let mut aggregate = make("weighted", 9, 1000, 1);
        aggregate.aggregate = true;
        let mut records = vec![
            make("weighted", 9, 0, 50),
            make("weighted", 9, 200, 750),
            make("weighted", 10, 800, 200),
            other,
            aggregate,
            zero,
            make("missing", 10, 1000, 0),
            make("partial", 10, 800, 200),
            make("partial", 10, 1000, 0),
            make("empty", 10, 0, 0),
            make("unknown", 10, 100, 900),
            make("new", 10, 500, 500),
        ];
        for name in ["zero", "missing", "partial", "empty"] {
            records.push(make(name, 9, 200, 800));
        }
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let index = Index::new(records, chrono_tz::UTC);
        let q = Query {
            period: Period::Today,
            ..Default::default()
        };
        let previous = q.period.preceding(today).unwrap();
        let result = models(&index, &q, today, previous);
        assert_eq!(result.current_unattributed_records, 1);
        assert_eq!(result.rows.len(), 2);
        assert_eq!(result.rows[0].key(), ("zero", "openai"));
        assert_eq!(result.rows[0].delta_percentage_points, Some(-80.0));
        assert_eq!(result.rows[1].previous.eligible_input_tokens, Some(1000));
        assert_eq!(result.rows[1].delta_percentage_points, Some(-60.0));
        assert_eq!(result.unavailable.len(), 4);
        for row in result.unavailable {
            assert!(row.delta_percentage_points.is_none());
            if row.key().0 == "new" {
                assert_eq!(row.previous.records, 0);
            } else {
                assert!(row.current.cache_read_percent.is_none());
            }
        }
    }

    #[test]
    fn ranks_unrounded_changes_of_weighted_shares_with_stable_ties() {
        let mut records = vec![
            record("large", 9, 0, 50),
            record("large", 9, 200, 750),
            record("large", 10, 800, 200),
            record("small", 9, 1, 1),
            record("small", 10, 50001, 49999),
            record("rise", 9, 1, 1),
            record("rise", 10, 0, 1),
        ];
        for id in ["tie-1", "tie-2"] {
            records.extend([record(id, 9, 2, 1), record(id, 10, 4, 2)]);
        }
        let result = report(records);
        let rows = result.rows;
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].previous.eligible_input_tokens, Some(1000));
        assert_eq!(rows[0].delta_percentage_points, Some(-60.0));
        assert_eq!(rows[1].delta_percentage_points, Some(49.999 - 50.0));
        assert_eq!(rows[2].delta_percentage_points, Some(0.0));
        assert_eq!(rows[3].delta_percentage_points, Some(0.0));
        assert!(rows[2].key() < rows[3].key());
        assert_eq!(rows[4].current.fresh_input, Some(0));
        assert_eq!(rows[4].delta_percentage_points, Some(50.0));
    }

    #[test]
    fn measured_zero_survives_serialization_without_upgrading_legacy_zeros() {
        let mut measured = record("decline", 10, 1000, 0);
        measured.measured_zero_cache_read = true;
        let legacy = record("legacy", 10, 1000, 0);
        let bytes = serde_json::to_vec(&legacy).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("measured_zero_cache_read"));
        let mut mixed = measured.clone();
        mixed.session = Some("mixed".into());
        let records = vec![
            record("decline", 9, 200, 800),
            measured,
            record("legacy", 9, 200, 800),
            legacy,
            record("mixed", 9, 200, 800),
            mixed,
            record("mixed", 10, 1000, 0),
        ];
        let result =
            report(serde_json::from_slice(&serde_json::to_vec(&records).unwrap()).unwrap());
        assert_eq!(result.rows.len(), 1);
        let row = &result.rows[0];
        assert_eq!(row.key().0, session_reference("codex", "decline"));
        assert_eq!(row.current.cache_read, Some(0));
        assert_eq!(row.current.eligible_input_tokens, Some(1000));
        assert_eq!(row.delta_percentage_points, Some(-80.0));
        assert_eq!(result.unavailable.len(), 2);
        assert!(
            result
                .unavailable
                .iter()
                .all(|r| r.current.cache_read_percent.is_none())
        );
    }

    #[test]
    fn unusable_records_only_affect_their_own_session_and_period() {
        let mut records = vec![
            record("same", 9, 1, 2),
            record("same", 10, 1, 2),
            Record {
                client: "other".into(),
                ..record("same", 9, 1, 2)
            },
            Record {
                client: "other".into(),
                ..record("same", 10, 1, 2)
            },
            Record {
                session: None,
                ..record("hidden", 9, 1, 2)
            },
            record("unknown", 10, 1, 2),
            Record {
                aggregate: true,
                ..record("same", 10, 9, 9)
            },
            record("new", 10, 1, 1),
            record("gone", 9, 1, 1),
        ];
        for invalid in [
            record("partial", 10, 10, 0),
            record("empty", 10, 0, 0),
            Record {
                cache_write: 1,
                ..record("write", 10, 1, 1)
            },
            record("negative", 10, -1, 9),
        ] {
            let id = invalid.session.as_deref().unwrap();
            records.push(record(id, 9, 1, 1));
            if id == "partial" {
                records.push(record(id, 10, 1, 1));
            }
            records.push(invalid);
        }
        let result = report(records);
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].delta_percentage_points, Some(0.0));
        assert_eq!(result.previous_unattributed_records, 1);
        assert_eq!(result.current_unattributed_records, 1);
        assert_eq!(result.unavailable.len(), 7);
        for row in result.unavailable {
            assert!(row.delta_percentage_points.is_none());
            if row.key().1 != "codex" {
                assert!(row.previous.cache_read_percent.is_none());
                assert!(row.current.cache_read_percent.is_none());
            } else if row.key().0 == session_reference("codex", "new") {
                assert!(row.previous.eligible_input_tokens.is_none());
                assert_eq!(row.current.cache_read_percent, Some(50.0));
            } else {
                assert_eq!(row.previous.cache_read_percent, Some(50.0));
                assert!(row.current.eligible_input_tokens.is_none());
                assert!(row.current.cache_read_percent.is_none());
            }
        }
    }
}
