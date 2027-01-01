//! Compare two filtered reports from one immutable dashboard snapshot.
use super::{Index, Key, NaiveDate, Period, Query, Serialize};
use crate::{
    tool_calls::{redact_summary, session_reference},
    usage::Status,
};
use anyhow::{Context, Result, ensure};
use std::collections::BTreeMap;

mod cache;
mod component_rankings;
mod components;
mod session_averages;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Models,
    ModelCache,
    ModelComponents,
    Sessions,
    SessionCache,
    SessionComponents,
    SessionAverages,
    Components,
}

pub(super) fn validate(q: &Query, mode: Mode) -> Result<()> {
    ensure!(
        q.period != Period::All,
        "comparison requires a finite period"
    );
    ensure!(
        !q.scope.iter().any(|k| matches!(
            k,
            Key::UnknownDate | Key::Day(_) | Key::Week(_) | Key::Month(_) | Key::Hour(..)
        )),
        "remove date-specific scope filters before comparing periods"
    );
    if matches!(mode, Mode::ModelCache | Mode::ModelComponents) {
        ensure!(
            q.providers.iter().chain(&q.clients).all(|p| safe_label(p))
                && q.models.iter().all(|(p, m)| safe_label(p)
                    && !m.contains(":/")
                    && m.split('/').all(safe_label)),
            "use valid provider/model filters"
        );
    } else if mode != Mode::Models {
        let flag = match mode {
            Mode::Sessions => "--compare-sessions",
            Mode::SessionCache => "--compare-session-cache",
            Mode::SessionComponents => "--compare-session-components",
            Mode::SessionAverages => "--compare-session-averages",
            _ => "--compare-components",
        };
        ensure!(
            q.models.len() == 1,
            "{flag} requires exactly one provider/model pair in the query models filter"
        );
        let (provider, model) = q.models.first().unwrap();
        ensure!(
            known(provider)
                && known(model)
                && safe_label(provider)
                && !model.contains(":/")
                && model.split('/').all(safe_label)
                && q.clients.iter().chain(&q.providers).all(|s| safe_label(s)),
            "use a known provider/model and valid dashboard filter labels"
        );
    }
    Ok(())
}

fn known(s: &str) -> bool {
    !s.trim().is_empty() && !s.trim().eq_ignore_ascii_case("unknown")
}

// Query labels, unlike collected metadata, have not passed through the events helper.
fn safe_label(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    !s.is_empty()
        && s.len() <= 200
        && !s.starts_with('.')
        && !s.contains("..")
        && s.chars()
            .all(|c| c.is_alphanumeric() || "-_.:@".contains(c))
        && s.split_once('@')
            .is_none_or(|(_, v)| v.len() == 8 && v.bytes().all(|b| b.is_ascii_digit()))
        && ![
            "sk-",
            "sk_",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
            "xox",
            "bearer",
            "akia",
            "aiza",
            "glpat-",
            "xai-",
            "eyj",
        ]
        .iter()
        .any(|p| lower.starts_with(p))
        && redact_summary(s, 200).as_deref() == Some(s)
}

#[derive(Serialize, Default)]
struct Change<T = i128> {
    previous: Option<T>,
    current: Option<T>,
    delta: Option<T>,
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

#[derive(Clone, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(untagged)]
enum Identity {
    Model { provider: String, model: String },
    Session { client: String, session_ref: String },
}

#[derive(Serialize)]
struct Row {
    #[serde(flatten)]
    identity: Identity,
    #[serde(flatten)]
    tokens: Change,
}

#[derive(Serialize)]
struct Comparison {
    total: Change,
    #[serde(skip_serializing_if = "Option::is_none")]
    unattributed: Option<Change>,
    rows: Vec<Row>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Report {
    Ranked(Comparison),
    Cache(cache::Comparison),
    ComponentRankings(component_rankings::Comparison),
    Components(components::Comparison),
    SessionAverages(Box<session_averages::Comparison>),
}

fn attributed_session(client: &str, id: &str) -> bool {
    known(client) && safe_label(client) && known(id)
}

// Keep the session ID private and match on the full client-scoped identity
// before computing a display reference. Return excluded record counts by period.
fn session_counts(
    index: &Index,
    q: &Query,
    today: NaiveDate,
    previous: Period,
    mut visit: impl FnMut(&str, String, [components::Counts; 2]),
) -> [usize; 2] {
    let prior = Query {
        period: previous,
        ..q.clone()
    };
    let mut sessions = BTreeMap::<(&str, Option<&str>), [components::Counts; 2]>::new();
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
    let mut excluded = [0, 0];
    for ((client, id), [old, new]) in sessions {
        if !needle.is_empty()
            && !Key::Session(client.into(), id.map(String::from))
                .label()
                .to_lowercase()
                .contains(&needle)
        {
            continue;
        }
        if let Some(id) = id.filter(|id| attributed_session(client, id)) {
            visit(client, session_reference(client, id), [old, new]);
        } else {
            excluded[0] += old.records;
            excluded[1] += new.records;
        }
    }
    excluded
}

fn model_counts(
    index: &Index,
    q: &Query,
    today: NaiveDate,
    previous: Period,
    codex_only: bool,
    mut visit: impl FnMut(Identity, [components::Counts; 2]),
) -> [usize; 2] {
    let prior = Query {
        period: previous,
        ..q.clone()
    };
    let mut pairs = BTreeMap::<(&str, &str), [components::Counts; 2]>::new();
    for (side, query) in [&prior, q].into_iter().enumerate() {
        for (v, _) in index.matching(query, today) {
            if (!codex_only || v.client == "codex") && !v.aggregate {
                pairs.entry((&v.provider, &v.model)).or_default()[side].add(v);
            }
        }
    }
    let needle = q.search.trim().to_lowercase();
    let mut excluded = [0, 0];
    for ((provider, model), [old, new]) in pairs {
        if !needle.is_empty()
            && !Key::Model(provider.into(), model.into())
                .label()
                .to_lowercase()
                .contains(&needle)
        {
            continue;
        }
        if known(provider) && known(model) {
            visit(
                Identity::Model {
                    provider: provider.into(),
                    model: model.into(),
                },
                [old, new],
            );
        } else {
            excluded[0] += old.records;
            excluded[1] += new.records;
        }
    }
    excluded
}

fn compare(index: &Index, q: &Query, today: NaiveDate, previous: Period) -> Comparison {
    let mut total = Change::default();
    let mut unattributed = None;
    let mut pairs = BTreeMap::<Identity, Change>::new();
    let prior = Query {
        period: previous,
        ..q.clone()
    };
    for (is_previous, query) in [(true, &prior), (false, q)] {
        // Only searched rows contribute. Account aggregates have no measured tokens.
        for row in index.report(query, today).rows.iter() {
            let Some(tokens) = row.values.tokens else {
                continue;
            };
            let change = match &row.key {
                Key::Model(provider, model) => pairs
                    .entry(Identity::Model {
                        provider: provider.clone(),
                        model: model.clone(),
                    })
                    .or_default(),
                Key::Session(client, Some(id)) if attributed_session(client, id) => pairs
                    .entry(Identity::Session {
                        client: client.clone(),
                        session_ref: session_reference(client, id),
                    })
                    .or_default(),
                Key::Session(..) => unattributed.get_or_insert_with(Change::default),
                _ => continue,
            };
            change.observe(is_previous, tokens);
            total.observe(is_previous, tokens);
        }
    }
    let mut rows: Vec<_> = pairs
        .into_iter()
        .map(|(identity, tokens)| Row { identity, tokens })
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.tokens.delta));
    Comparison {
        total,
        unattributed,
        rows,
    }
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
        mode: Mode,
        json: bool,
    ) -> Result<()> {
        let previous = q
            .period
            .preceding(today)
            .context("no representable preceding date range")?;
        let current_dates = q.period.dates(today).unwrap();
        let previous_dates = previous.dates(today).unwrap();
        let report = index.map(|index| match mode {
            Mode::SessionComponents | Mode::ModelComponents => {
                Report::ComponentRankings(component_rankings::compare(
                    index,
                    q,
                    today,
                    previous,
                    mode == Mode::ModelComponents,
                ))
            }
            Mode::ModelCache => Report::Cache(cache::models(index, q, today, previous)),
            Mode::SessionCache => Report::Cache(cache::compare(index, q, today, previous)),
            Mode::SessionAverages => Report::SessionAverages(Box::new(session_averages::compare(
                index, q, today, previous,
            ))),
            Mode::Components => Report::Components(components::compare(index, q, today, previous)),
            _ => Report::Ranked(compare(index, q, today, previous)),
        });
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
        let sessions = mode == Mode::Sessions;
        if json {
            #[derive(Serialize)]
            struct Document<'a> {
                version: u8,
                #[serde(skip_serializing_if = "Option::is_none")]
                comparison: Option<&'static str>,
                #[serde(flatten)]
                snapshot: &'a Snapshot,
                previous_dates: (NaiveDate, NaiveDate),
                current_dates: (NaiveDate, NaiveDate),
                filters: serde_json::Value,
                report: Option<Report>,
            }
            let filters = serde_json::json!({"clients":q.clients,"providers":q.providers,"models":q.models,
                "scope":scope,"search_applied":search});
            println!(
                "{}",
                serde_json::to_string(&Document {
                    version: 1,
                    comparison: match mode {
                        Mode::Models => None,
                        Mode::ModelComponents => Some("model_components"),
                        Mode::ModelCache => Some("model_cache"),
                        Mode::Sessions => Some("sessions"),
                        Mode::SessionComponents => Some("session_components"),
                        Mode::SessionCache => Some("session_cache"),
                        Mode::SessionAverages => Some("session_averages"),
                        Mode::Components => Some("components"),
                    },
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
            "{} ({}, {:?}{})",
            match mode {
                Mode::Models => "Observed tokens by model",
                Mode::ModelComponents => "Fresh input and output tokens by model",
                Mode::ModelCache => "Codex cache read share by model",
                Mode::Sessions => "Observed tokens by session",
                Mode::SessionComponents => "Fresh input and output tokens by session",
                Mode::SessionCache => "Cache read share by session",
                Mode::SessionAverages => "Observed session counts and token distribution",
                Mode::Components => "Observed tokens by component",
            },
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
        if let Some(Report::SessionAverages(report)) = report {
            report.print();
        } else if let Some(Report::ComponentRankings(report)) = report {
            report.print(mode == Mode::ModelComponents);
        } else if let Some(Report::Cache(report)) = report {
            report.print(mode == Mode::ModelCache);
        } else if let Some(Report::Components(report)) = report {
            report.print();
        } else if let Some(Report::Ranked(report)) = report {
            println!(
                "{:>12} {:>12} {:>12}  {}",
                "Previous",
                "Current",
                "Change",
                if sessions {
                    "Session reference / client"
                } else {
                    "Model / provider"
                }
            );
            println!("{}  Total", report.total.columns());
            for row in report.rows {
                let counts = row.tokens.columns();
                match row.identity {
                    Identity::Model { provider, model } => {
                        println!("{counts}  {model:?} / {provider:?}")
                    }
                    Identity::Session {
                        client,
                        session_ref,
                    } => println!("{counts}  ref={session_ref} / {client:?}"),
                }
            }
            if let Some(tokens) = report.unattributed {
                println!(
                    "{}  Unattributed (included in total, excluded from ranking)",
                    tokens.columns()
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
    fn sessions_are_client_scoped_and_unattributed_usage_is_not_ranked() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let query = Query {
            group: Group::Session,
            period: Period::Today,
            models: [("openai".into(), "shared".into())].into(),
            ..Default::default()
        };
        let previous = query.period.preceding(today).unwrap();
        let record = |client: &str, id: Option<&str>, day: NaiveDate, input| Record {
            provider: "openai".into(),
            model: "shared".into(),
            client: client.into(),
            session: id.map(String::from),
            at: Some(
                day.and_hms_opt(0, 0, 0)
                    .unwrap()
                    .and_utc()
                    .timestamp_millis(),
            ),
            input,
            ..Default::default()
        };
        let yesterday = today.pred_opt().unwrap();
        let private = Some("/private/secret-session");
        let mut records = vec![
            record("codex", private, yesterday, 5),
            record("codex", private, today, 0),
            record("claude", private, today, 7),
            record("codex", Some("gone"), yesterday, 3),
            record("codex", None, yesterday, 0),
            record("codex", Some(" "), today, 40),
            record("unknown", Some("ambiguous"), today, 60),
            record("codex", Some("unknown"), today, 20),
        ];
        records.push(Record {
            aggregate: true,
            ..records[0].clone()
        });
        records.push(Record {
            provider: "other".into(),
            ..records[0].clone()
        });
        records.push(Record {
            at: None,
            ..records[0].clone()
        });
        let index = Index::new(records, chrono_tz::UTC);
        let report = compare(&index, &query, today, previous);
        let doc = serde_json::to_value(&report).unwrap();
        assert_eq!(
            doc["total"],
            serde_json::json!({"previous":8,"current":127,"delta":119})
        );
        assert_eq!(
            doc["unattributed"],
            serde_json::json!({"previous":0,"current":120,"delta":120})
        );
        assert_eq!(report.rows.len(), 3);
        let rows = &doc["rows"];
        assert_eq!(rows[0]["client"], "claude");
        assert_ne!(rows[0]["session_ref"], rows[2]["session_ref"]);
        assert!(rows[0]["previous"].is_null());
        assert_eq!(rows[0]["delta"], 7);
        assert!(rows[1]["current"].is_null());
        assert_eq!(rows[1]["delta"], -3);
        assert_eq!(rows[2]["current"], 0);
        assert_eq!(rows[2]["delta"], -5);
        assert!(!doc.to_string().contains("secret-session"));
    }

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
        assert!(matches!(&first.identity, Identity::Model { provider, .. } if provider == "b"));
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
        assert!(
            matches!(&report.rows[0].identity, Identity::Model { model, .. } if model == "model-0")
        );
        assert_eq!(report.total.previous, None);
        assert_eq!(report.total.delta, Some(i128::from(i64::MAX) * 7));
        assert!(
            serde_json::to_string(&report)
                .unwrap()
                .contains("64563604257983430649")
        );
    }
}
