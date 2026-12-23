//! Preserve observation coverage before dashboard grouping discards zero buckets.
use super::{Change, Index, Key, NaiveDate, Period, Query, Serialize};
use crate::usage::{dashboard::has_cache_split, events::Record};

#[derive(Default)]
struct Counter {
    tokens: i128,
    observed: usize,
}

impl Counter {
    fn add(&mut self, n: i64) {
        self.tokens += i128::from(n);
        self.observed += 1;
    }

    fn value(&self) -> Option<i128> {
        (self.observed > 0).then_some(self.tokens)
    }

    fn coverage(&self, records: usize) -> &'static str {
        match self.observed {
            0 => "missing",
            n if n == records => "complete",
            _ => "partial",
        }
    }
}

#[derive(Default)]
struct Counts {
    records: usize,
    total: i128,
    fresh_input: Counter,
    output: Counter,
    cache_read: Counter,
    cache_write: Counter,
    reasoning: Counter,
}

impl Counts {
    fn add(&mut self, v: &Record) {
        if v.aggregate {
            return;
        }
        self.records += 1;
        // These are disjoint Tokscale buckets. Codex has already had cached
        // reads removed from input and reasoning removed from output.
        self.total += [
            v.input,
            v.output,
            v.cache_read,
            v.cache_write,
            v.reasoning.unwrap_or_default(),
        ]
        .into_iter()
        .map(i128::from)
        .sum::<i128>();

        // A normalized zero may mean an omitted source field. Codex clamps
        // each nested counter to its parent, so a positive nested count also
        // establishes the parent and can prove a zero remainder.
        let codex = v.client == "codex";
        if has_cache_split(v) && (v.input > 0 || (codex && v.cache_read > 0)) {
            self.fresh_input.add(v.input);
        }
        if v.output > 0 || (codex && v.reasoning.is_some_and(|n| n > 0)) {
            self.output.add(v.output);
        }
        if v.cache_read > 0 {
            self.cache_read.add(v.cache_read);
        }
        if v.cache_write > 0 {
            self.cache_write.add(v.cache_write);
        }
        if let Some(n) = v.reasoning {
            self.reasoning.add(n);
        }
    }
}

#[derive(Serialize)]
struct Row {
    component: &'static str,
    #[serde(flatten)]
    tokens: Change,
    previous_coverage: &'static str,
    current_coverage: &'static str,
}

#[derive(Serialize)]
pub(super) struct Comparison {
    total: Change,
    previous_records: usize,
    current_records: usize,
    rows: Vec<Row>,
}

pub(super) fn compare(index: &Index, q: &Query, today: NaiveDate, previous: Period) -> Comparison {
    // The model filter is a singleton. Apply the same model-label search as
    // Index::report once, then retain individual records for coverage.
    let (provider, model) = q.models.first().unwrap();
    let selected = Key::Model(provider.clone(), model.clone())
        .label()
        .to_lowercase()
        .contains(&q.search.trim().to_lowercase());
    let collect = |query: &Query| {
        let mut counts = Counts::default();
        if selected {
            for (v, _) in index.matching(query, today) {
                counts.add(v);
            }
        }
        counts
    };
    let a = collect(&Query {
        period: previous,
        ..q.clone()
    });
    let b = collect(q);
    let row = |component, old: &Counter, new: &Counter| {
        let previous_coverage = old.coverage(a.records);
        let current_coverage = new.coverage(b.records);
        Row {
            component,
            tokens: Change {
                previous: old.value(),
                current: new.value(),
                delta: (previous_coverage == "complete" && current_coverage == "complete")
                    .then(|| new.tokens - old.tokens),
            },
            previous_coverage,
            current_coverage,
        }
    };
    let mut rows = vec![
        row("fresh_input", &a.fresh_input, &b.fresh_input),
        row("output", &a.output, &b.output),
        row("cache_read", &a.cache_read, &b.cache_read),
        row("cache_write", &a.cache_write, &b.cache_write),
        row("reasoning", &a.reasoning, &b.reasoning),
    ];
    if let (Some(input), Some(output)) = (rows[0].tokens.delta, rows[1].tokens.delta)
        && output > input
    {
        rows.swap(0, 1);
    }
    Comparison {
        total: Change {
            previous: (a.records > 0).then_some(a.total),
            current: (b.records > 0).then_some(b.total),
            delta: (a.records > 0 && b.records > 0).then(|| b.total - a.total),
        },
        previous_records: a.records,
        current_records: b.records,
        rows,
    }
}

impl Comparison {
    pub(super) fn print(&self) {
        println!(
            "{:>12} {:>12} {:>12}  Component     Coverage (previous / current)",
            "Previous", "Current", "Change"
        );
        println!(
            "{}  Total         {} / {} records",
            self.total.columns(),
            self.previous_records,
            self.current_records
        );
        for row in &self.rows {
            let label = match row.component {
                "fresh_input" => "Fresh input",
                "output" => "Output",
                "cache_read" => "Cache reads",
                "cache_write" => "Cache writes",
                _ => "Reasoning",
            };
            println!(
                "{}  {label:<12}  {} / {}",
                row.tokens.columns(),
                row.previous_coverage,
                row.current_coverage
            );
        }
        println!(
            "Fresh input excludes cache reads and writes. Output excludes separately counted reasoning."
        );
        println!(
            "Coverage counts normalized records. Partial sums omit unknowns. — = missing or insufficient coverage for change."
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(mut records: Vec<Record>) -> Comparison {
        let today = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let query = Query {
            period: Period::Today,
            models: [("openai".into(), "same".into())].into(),
            ..Default::default()
        };
        for record in &mut records {
            record.provider = "openai".into();
            record.model = "same".into();
        }
        compare(
            &Index::new(records, chrono_tz::America::New_York),
            &query,
            today,
            query.period.preceding(today).unwrap(),
        )
    }

    fn record(at: &str, input: i64, output: i64) -> Record {
        Record {
            client: "codex".into(),
            at: Some(
                chrono::DateTime::parse_from_rfc3339(at)
                    .unwrap()
                    .timestamp_millis(),
            ),
            input,
            output,
            cache_read: 5,
            reasoning: Some(1),
            ..Default::default()
        }
    }

    #[test]
    fn repeated_hour_and_adjacent_dates_count_each_record_once() {
        let result = report(vec![
            record("2026-10-31T03:59:59Z", 500, 500),
            record("2026-10-31T04:00:00Z", 40, 15),
            record("2026-11-01T03:59:59Z", 40, 10),
            record("2026-11-01T04:00:00Z", 10, 5),
            record("2026-11-01T05:30:00Z", 10, 5),
            record("2026-11-01T06:30:00Z", 10, 5),
            record("2026-11-02T04:59:59Z", 10, 5),
            record("2026-11-02T05:00:00Z", 500, 500),
            Record {
                aggregate: true,
                ..record("2026-11-01T08:00:00Z", 1000, 1000)
            },
            Record {
                input: 1000,
                ..Default::default()
            },
        ]);
        assert_eq!((result.previous_records, result.current_records), (2, 4));
        assert_eq!(result.total.delta, Some(-33));
        assert_eq!(result.rows[0].component, "output");
        assert_eq!(result.rows[0].tokens.delta, Some(-5));
        assert_eq!(result.rows[1].tokens.delta, Some(-40));
    }

    #[test]
    fn unknown_cache_split_limits_fresh_input_only() {
        let old = record("2026-10-31T12:00:00Z", 50, 4);
        let new = record("2026-11-01T12:00:00Z", 10, 6);
        let unsplit = Record {
            client: "other".into(),
            ..new.clone()
        };
        let result = report(vec![old, new, unsplit]);
        assert_eq!(result.total.current, Some(44));
        let fresh = &result.rows[0];
        assert_eq!(fresh.current_coverage, "partial");
        assert_eq!(fresh.tokens.current, Some(10));
        assert_eq!(fresh.tokens.delta, None);
        assert_eq!(result.rows[1].tokens.delta, Some(8));
    }

    #[test]
    fn missing_period_is_not_a_zero_and_cache_writes_stay_separate() {
        let row = Record {
            client: "claude".into(),
            cache_write: 11,
            reasoning: None,
            ..record("2026-11-01T12:00:00Z", i64::MAX, 2)
        };
        let result = report(vec![row]);
        assert_eq!(result.total.previous, None);
        assert_eq!(result.total.current, Some(i128::from(i64::MAX) + 18));
        assert_eq!(result.total.delta, None);
        assert_eq!(result.rows[0].tokens.current, Some(i128::from(i64::MAX)));
        assert_eq!(result.rows[3].tokens.current, Some(11));
        assert!(result.rows.iter().all(|r| r.tokens.delta.is_none()));
    }
}
