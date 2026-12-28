//! Keep per-record coverage until each session's two input totals are known.
use super::{
    BTreeMap, Index, Key, NaiveDate, Period, Query, Serialize, attributed_session,
    components::{Counts, InputSummary},
    session_reference,
};

#[derive(Serialize)]
struct Row {
    client: String,
    session_ref: String,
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
    let prior = Query {
        period: previous,
        ..q.clone()
    };
    // Match on the full, client-scoped identity. Public references are for display only.
    let mut sessions = BTreeMap::<(&str, Option<&str>), [Counts; 2]>::new();
    for (side, query) in [&prior, q].into_iter().enumerate() {
        for (v, _) in index.matching(query, today) {
            if !v.aggregate {
                sessions
                    .entry((&v.client, v.session.as_deref()))
                    .or_default()[side]
                    .add(v);
            }
        }
    }

    let needle = q.search.trim().to_lowercase();
    let mut report = Comparison::default();
    for ((client, id), [old, new]) in sessions {
        if !needle.is_empty()
            && !Key::Session(client.into(), id.map(String::from))
                .label()
                .to_lowercase()
                .contains(&needle)
        {
            continue;
        }
        let previous = old.input_summary();
        let current = new.input_summary();
        let Some(id) = id.filter(|id| attributed_session(client, id)) else {
            report.previous_unattributed_records += previous.records;
            report.current_unattributed_records += current.records;
            continue;
        };
        let delta_percentage_points = previous
            .cache_read_percent
            .zip(current.cache_read_percent)
            .map(|(a, b)| b - a);
        let row = Row {
            client: client.into(),
            session_ref: session_reference(client, id),
            previous,
            current,
            delta_percentage_points,
        };
        if delta_percentage_points.is_some() {
            report.rows.push(row);
        } else {
            report.unavailable.push(row);
        }
    }
    report.rows.sort_unstable_by(|a, b| {
        a.delta_percentage_points
            .unwrap()
            .total_cmp(&b.delta_percentage_points.unwrap())
            .then_with(|| a.session_ref.cmp(&b.session_ref))
    });
    report
        .unavailable
        .sort_unstable_by(|a, b| a.session_ref.cmp(&b.session_ref));
    report
}

impl Comparison {
    pub(super) fn print(&self) {
        println!(
            "Share = cache reads / eligible input (fresh input + cache reads). Change in percentage points (pp)."
        );
        println!(
            "Previous  Current     Change   Fresh input   Cache reads   Eligible input   Session / client"
        );
        println!("                               Previous → current tokens in each column");
        if self.rows.is_empty() {
            println!("No comparable sessions.");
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
            "{:>8} {:>8} {:>10}   {:<13} {:<13} {:<16} ref={} / {}",
            percent(self.previous.cache_read_percent),
            percent(self.current.cache_read_percent),
            delta,
            pair(|v| v.fresh_input),
            pair(|v| v.cache_read),
            pair(|v| v.eligible_input_tokens),
            self.session_ref,
            self.client
        );
    }
}

#[cfg(test)]
mod tests {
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
        assert!(rows[2].session_ref < rows[3].session_ref);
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
        assert_eq!(row.session_ref, session_reference("codex", "decline"));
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
            if row.client != "codex" {
                assert!(row.previous.cache_read_percent.is_none());
                assert!(row.current.cache_read_percent.is_none());
            } else if row.session_ref == session_reference("codex", "new") {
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
