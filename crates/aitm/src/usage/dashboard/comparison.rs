//! Compare two filtered model reports from one immutable dashboard snapshot.
use super::{Index, Key, NaiveDate, Period, Query, Serialize};
use crate::usage::Status;
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

pub(super) fn validate(q: &Query) -> Result<()> {
    ensure!(
        q.period != Period::All,
        "--compare-models requires a finite period"
    );
    ensure!(
        !q.scope.iter().any(|k| matches!(
            k,
            Key::UnknownDate | Key::Day(_) | Key::Week(_) | Key::Month(_) | Key::Hour(..)
        )),
        "remove date-specific scope filters before comparing models"
    );
    Ok(())
}

#[derive(Serialize, Default)]
struct Change {
    previous: Option<i128>,
    current: Option<i128>,
    delta: Option<i128>,
}

impl Change {
    fn observe(&mut self, previous: bool, tokens: i64) {
        let side = if previous {
            &mut self.previous
        } else {
            &mut self.current
        };
        *side.get_or_insert(0) += i128::from(tokens);
        // Missing observations contribute nothing, but remain distinct from measured zero.
        self.delta = Some(self.current.unwrap_or_default() - self.previous.unwrap_or_default());
    }

    fn columns(&self) -> String {
        let count = |n: Option<i128>| n.map_or_else(|| "—".into(), |v| v.to_string());
        let delta = self.delta.map_or_else(|| "—".into(), |v| format!("{v:+}"));
        format!(
            "{:>12} {:>12} {:>12}",
            count(self.previous),
            count(self.current),
            delta
        )
    }
}

#[derive(Serialize)]
struct Model {
    provider: String,
    model: String,
    #[serde(flatten)]
    tokens: Change,
}

#[derive(Serialize)]
struct Comparison {
    total: Change,
    rows: Vec<Model>,
}

fn compare(index: &Index, q: &Query, today: NaiveDate, previous: Period) -> Comparison {
    let mut total = Change::default();
    let mut pairs = BTreeMap::new();
    let prior = Query {
        period: previous,
        ..q.clone()
    };
    for (is_previous, query) in [(true, &prior), (false, q)] {
        // Use every searched row, not the unsearched summary or its top five models.
        for row in index.report(query, today).rows.iter() {
            if let (Key::Model(provider, model), Some(tokens)) = (&row.key, row.values.tokens) {
                let change = pairs
                    .entry((provider.clone(), model.clone()))
                    .or_insert_with(Change::default);
                change.observe(is_previous, tokens);
                total.observe(is_previous, tokens);
            }
        }
    }
    let mut rows: Vec<_> = pairs
        .into_iter()
        .map(|((provider, model), tokens)| Model {
            provider,
            model,
            tokens,
        })
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.tokens.delta));
    Comparison { total, rows }
}

#[derive(Serialize)]
pub(super) struct Snapshot {
    pub status: Status,
    pub collected_at_ms: Option<i64>,
    pub local_fallback: bool,
    pub timezone: &'static str,
}

impl Snapshot {
    pub(super) fn print(
        &self,
        q: &Query,
        index: Option<&Index>,
        today: NaiveDate,
        json: bool,
    ) -> Result<()> {
        let previous = q
            .period
            .preceding(today)
            .context("no representable preceding date range")?;
        let current_dates = q.period.dates(today).unwrap();
        let previous_dates = previous.dates(today).unwrap();
        let report = index.map(|index| compare(index, q, today, previous));
        // Never echo free text, session identifiers or workspace labels.
        let scope: Vec<_> = q
            .scope
            .iter()
            .map(|key| match key {
                Key::Session(..) => "Session",
                Key::Account(..) => "Account",
                Key::Project(..) => "Project",
                Key::Folder(..) => "Folder",
                Key::Repo(..) => "Repo",
                Key::Worktree(..) => "Worktree",
                Key::Agent(..) => "Agent",
                Key::Model(..) => "Model",
                Key::ClientModel(..) => "ClientModel",
                Key::Provider(..) => "Provider",
                Key::Profile(..) => "Profile",
                Key::WeekdayHour(..) => "WeekdayHour",
                _ => unreachable!("date scopes rejected before collection"),
            })
            .collect();
        let search = !q.search.trim().is_empty();
        if json {
            #[derive(Serialize)]
            struct Document<'a> {
                version: u8,
                #[serde(flatten)]
                snapshot: &'a Snapshot,
                previous_dates: (NaiveDate, NaiveDate),
                current_dates: (NaiveDate, NaiveDate),
                filters: serde_json::Value,
                report: Option<Comparison>,
            }
            let filters = serde_json::json!({"clients":q.clients,"providers":q.providers,"models":q.models,
                "scope":scope,"search_applied":search});
            println!(
                "{}",
                serde_json::to_string(&Document {
                    version: 1,
                    snapshot: self,
                    previous_dates,
                    current_dates,
                    filters,
                    report,
                })?
            );
            return Ok(());
        }
        println!(
            "Observed tokens by model ({}, {:?}{})",
            self.timezone,
            self.status,
            if self.local_fallback {
                ", local fallback"
            } else {
                ""
            }
        );
        println!(
            "Previous: {} to {}   Current: {} to {}",
            previous_dates.0, previous_dates.1, current_dates.0, current_dates.1
        );
        println!(
            "Clients: {:?}  Providers: {:?}  Models: {:?}  Scope: {:?}  Search applied: {search}  (empty = all)",
            q.clients, q.providers, q.models, scope
        );
        if let Some(report) = report {
            println!(
                "{:>12} {:>12} {:>12}  Model / provider",
                "Previous", "Current", "Change"
            );
            println!("{}  Total", report.total.columns());
            for row in report.rows {
                println!(
                    "{}  {:?} / {:?}",
                    row.tokens.columns(),
                    row.model,
                    row.provider
                );
            }
            println!("— = no observation. Missing counts contribute zero to observed change.");
        } else {
            println!("No snapshot available. Try --refresh --wait 30.");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{dashboard::Group, events::Record};
    use chrono::DateTime;

    #[test]
    fn zero_is_observed_and_models_with_identical_names_stay_separate() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let query = Query {
            group: Group::Model,
            period: Period::Today,
            ..Default::default()
        };
        let previous = query.period.preceding(today).unwrap();
        let record = |provider: &str, stamp: &str, input| Record {
            provider: provider.into(),
            model: "shared".into(),
            input,
            at: Some(
                DateTime::parse_from_rfc3339(stamp)
                    .unwrap()
                    .timestamp_millis(),
            ),
            ..Default::default()
        };
        let mut records = vec![
            record("a", "2026-11-01T03:59:59Z", 10),
            record("a", "2026-11-01T04:00:00Z", 0),
            record("b", "2026-11-02T04:59:59Z", 0), // 25-hour local day
            record("b", "2026-11-02T05:00:00Z", 100),
        ];
        records.push(Record {
            input: 200,
            ..Default::default()
        }); // undated
        records.push(Record {
            aggregate: true,
            ..records[1].clone()
        });
        let index = Index::new(records, chrono_tz::America::New_York);
        let result = compare(&index, &query, today, previous);
        assert_eq!(result.rows.len(), 2);
        let first = &result.rows[0];
        assert_eq!(first.provider, "b");
        assert_eq!(first.tokens.previous, None);
        assert_eq!(first.tokens.current, Some(0));
        assert_eq!(first.tokens.delta, Some(0));
        assert_eq!(result.total.previous, Some(10));
        assert_eq!(result.total.current, Some(0));
        assert_eq!(result.total.delta, Some(-10));
        let filtered = Query {
            models: [("a".into(), "shared".into())].into(),
            ..query
        };
        let report = compare(&index, &filtered, today, previous);
        assert_eq!(report.rows.len(), 1);
        assert_eq!(report.rows[0].tokens.delta, Some(-10));
    }

    #[test]
    fn totals_include_more_than_five_models_and_allow_wide_sums() {
        let today = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let query = Query {
            group: Group::Model,
            period: Period::Today,
            ..Default::default()
        };
        let records = (0..7)
            .map(|i| Record {
                model: format!("model-{i}"),
                input: i64::MAX,
                at: Some(
                    today
                        .and_hms_opt(0, 0, 0)
                        .unwrap()
                        .and_utc()
                        .timestamp_millis(),
                ),
                ..Default::default()
            })
            .collect();
        let index = Index::new(records, chrono_tz::UTC);
        let report = compare(
            &index,
            &query,
            today,
            query.period.preceding(today).unwrap(),
        );
        assert_eq!(report.rows.len(), 7);
        assert_eq!(report.rows[0].model, "model-0");
        assert_eq!(report.total.previous, None);
        assert_eq!(report.total.delta, Some(i128::from(i64::MAX) * 7));
        assert!(
            serde_json::to_string(&report)
                .unwrap()
                .contains("64563604257983430649")
        );
    }
}
