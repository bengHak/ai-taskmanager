//! Session 3D cluster dataset joins across `sessions`, `tool_calls`, and `usage_events`.
//!
//! Real-data truthfulness rules:
//! - Never fabricate `0` when an axis is missing (`None`); return exact
//!   `MissingAxisCounts` denominators so the UI shows `"Plotted X of Y sessions"`.
//! - Never mix a run's context numerator with a limit from a different observation.
//! - Normalize Tokscale client IDs (`antigravity-cli`, `antigravity-extension`) to
//!   AITM's persisted session source (`Antigravity`) and honor `discovery_aliases`.
//! - Fall back from `LocalDetails.total` to `input + output` when a provider
//!   (such as Antigravity) reports `input`/`output` without populating `total`.
use crate::{
    Session,
    usage::dashboard::{Group, Index, Key, Query},
};
use anyhow::Result;
use chrono::NaiveDate;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionToolRollup {
    pub source: String,
    pub session_id: String,
    pub call_count: u64,
    pub failed_count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionAlias {
    pub source: String,
    pub host_id: String,
    pub native_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionToolRollupsReply {
    pub rollups: Vec<SessionToolRollup>,
    pub aliases: Vec<SessionAlias>,
    pub revision: u64,
}

/// Fast read-only aggregate of per-session tool call counts + discovery aliases.
pub fn load_session_tool_rollups(
    db: &Connection,
    revision: u64,
) -> Result<SessionToolRollupsReply> {
    let mut stmt = db.prepare_cached(
        "SELECT source, session_id, COUNT(*),
                SUM(CASE WHEN status='failed' THEN 1 ELSE 0 END)
         FROM tool_calls
         GROUP BY source, session_id",
    )?;
    let rollups = stmt
        .query_map([], |r| {
            Ok(SessionToolRollup {
                source: r.get(0)?,
                session_id: r.get(1)?,
                call_count: r.get::<_, i64>(2)?.max(0) as u64,
                failed_count: r.get::<_, Option<i64>>(3)?.unwrap_or(0).max(0) as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut alias_stmt =
        db.prepare_cached("SELECT source, host_id, native_id FROM discovery_aliases")?;
    let aliases = alias_stmt
        .query_map([], |r| {
            Ok(SessionAlias {
                source: r.get(0)?,
                host_id: r.get(1)?,
                native_id: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok(SessionToolRollupsReply {
        rollups,
        aliases,
        revision,
    })
}

/// Map a Tokscale `usage_events` client identifier to the canonical AITM
/// persisted `Session.source` key.
pub fn canonical_session_source(client: &str) -> Option<&'static str> {
    match client {
        "antigravity" | "antigravity-cli" | "antigravity-extension" => Some("Antigravity"),
        other => crate::monitor_clients::source(other),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClusterAxis {
    ContextPct,
    ToolCalls,
    FailedCalls,
    TotalTokens,
    EstimatedCostUsd,
    ObservedTurns,
}

impl ClusterAxis {
    pub const ALL: [Self; 6] = [
        Self::ContextPct,
        Self::ToolCalls,
        Self::FailedCalls,
        Self::TotalTokens,
        Self::EstimatedCostUsd,
        Self::ObservedTurns,
    ];

    /// Heavy-tailed count/spend axes default to `log10(1 + v)`; occupancy % stays linear.
    pub const fn prefers_log(self) -> bool {
        !matches!(self, Self::ContextPct)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClusterPreset {
    #[default]
    ContextToolsTokens,
    ContextToolsCost,
    TokensToolsCost,
    ContextToolsFailures,
}

impl ClusterPreset {
    pub const ALL: [Self; 4] = [
        Self::ContextToolsTokens,
        Self::ContextToolsCost,
        Self::TokensToolsCost,
        Self::ContextToolsFailures,
    ];

    pub const fn axes(self) -> [ClusterAxis; 3] {
        match self {
            Self::ContextToolsTokens => [
                ClusterAxis::ContextPct,
                ClusterAxis::ToolCalls,
                ClusterAxis::TotalTokens,
            ],
            Self::ContextToolsCost => [
                ClusterAxis::ContextPct,
                ClusterAxis::ToolCalls,
                ClusterAxis::EstimatedCostUsd,
            ],
            Self::TokensToolsCost => [
                ClusterAxis::TotalTokens,
                ClusterAxis::ToolCalls,
                ClusterAxis::EstimatedCostUsd,
            ],
            Self::ContextToolsFailures => [
                ClusterAxis::ContextPct,
                ClusterAxis::ToolCalls,
                ClusterAxis::FailedCalls,
            ],
        }
    }
}

#[derive(Clone, Debug)]
pub struct SessionUsageMetrics {
    pub tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub unpriced: usize,
    pub partial: usize,
}

#[derive(Clone, Debug)]
pub struct SessionClusterPoint {
    pub source: String,
    pub session_id: String,
    pub label: String,
    pub model: Option<String>,
    pub running: bool,
    pub context_pct: Option<f64>,
    pub context_tokens: Option<u64>,
    pub context_limit: Option<u64>,
    pub tool_calls: Option<u64>,
    pub failed_calls: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_partial: bool,
    pub turns: Option<u32>,
    pub last_at: i64,
}

impl SessionClusterPoint {
    pub fn axis_value(&self, axis: ClusterAxis) -> Option<f64> {
        match axis {
            ClusterAxis::ContextPct => self.context_pct,
            ClusterAxis::ToolCalls => self.tool_calls.map(|v| v as f64),
            ClusterAxis::FailedCalls => self.failed_calls.map(|v| v as f64),
            ClusterAxis::TotalTokens => self.total_tokens.map(|v| v as f64),
            ClusterAxis::EstimatedCostUsd => self.cost_usd,
            ClusterAxis::ObservedTurns => self.turns.map(f64::from),
        }
        .filter(|v| v.is_finite() && *v >= 0.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MissingAxisCounts {
    pub total_sessions: usize,
    pub plotted: usize,
    pub missing_x: usize,
    pub missing_y: usize,
    pub missing_z: usize,
}

#[derive(Clone, Debug, Default)]
pub struct SessionClusterDataset {
    pub points: Vec<SessionClusterPoint>,
    pub coverage: MissingAxisCounts,
    pub x_axis: Option<ClusterAxis>,
    pub y_axis: Option<ClusterAxis>,
    pub z_axis: Option<ClusterAxis>,
}

/// Strictly same-observation context occupancy `(used, limit)` matching desktop `local::context_tokens`.
pub fn session_context_tokens(s: &Session) -> (Option<u64>, Option<u64>) {
    s.current()
        .filter(|r| r.context.is_some() || r.limit.is_some())
        .map(|r| (r.context, r.limit))
        .unwrap_or_else(|| {
            s.local
                .as_ref()
                .map_or((None, None), |d| (d.context, d.limit))
        })
}

/// Local session token count: prefers `local.total`, falling back cleanly to `input + output`
/// when a provider (e.g., Antigravity) reports `input`/`output` without populating `total`.
pub fn local_session_tokens(s: &Session) -> Option<u64> {
    if let Some(d) = s.local.as_ref() {
        if let Some(total) = d.total {
            return Some(total);
        }
        if d.input.is_some() || d.output.is_some() {
            return Some(d.input.unwrap_or(0).saturating_add(d.output.unwrap_or(0)));
        }
    }
    let mut any = false;
    let mut sum = 0u64;
    for r in s.runs.values() {
        if r.input.is_some() || r.output.is_some() {
            any = true;
            sum = sum
                .saturating_add(r.input.unwrap_or(0))
                .saturating_add(r.output.unwrap_or(0));
        }
    }
    any.then_some(sum)
}

/// Aggregate per-session usage metrics from `usage::Index`, keyed by canonical `(source, session_id)`.
pub fn usage_session_map(
    index: &Index,
    query: &Query,
    today: NaiveDate,
) -> HashMap<(String, String), SessionUsageMetrics> {
    let mut q = query.clone();
    q.group = Group::Session;
    q.search.clear();
    let report = index.report(&q, today);
    let mut map: HashMap<(String, String), SessionUsageMetrics> = HashMap::new();
    for row in report.rows.iter() {
        let Key::Session(client, Some(session_id)) = &row.key else {
            continue;
        };
        let Some(source) = canonical_session_source(client) else {
            continue;
        };
        let key = (source.to_owned(), session_id.clone());
        let entry = map.entry(key).or_insert(SessionUsageMetrics {
            tokens: None,
            cost_usd: None,
            unpriced: 0,
            partial: 0,
        });
        if let Some(tok) = row.values.tokens.and_then(|v| u64::try_from(v).ok()) {
            *entry.tokens.get_or_insert(0) = entry.tokens.unwrap_or(0).saturating_add(tok);
        }
        if let Some(cost) = row.values.cost_usd.filter(|v| v.is_finite() && *v >= 0.0) {
            *entry.cost_usd.get_or_insert(0.0) += cost;
        }
        entry.unpriced += row.values.unpriced;
        entry.partial += row.values.partial;
    }
    map
}

/// Join live/persisted `Session`s with `tool_calls` rollups and optional `usage_events` rollups.
pub fn build_cluster_dataset<'a>(
    sessions: impl IntoIterator<Item = &'a Session>,
    rollups: Option<&SessionToolRollupsReply>,
    usage_by_session: &HashMap<(String, String), SessionUsageMetrics>,
    axes: [ClusterAxis; 3],
    search_lowercase: &str,
) -> SessionClusterDataset {
    let mut tc_map: HashMap<(&str, &str), (u64, u64)> = HashMap::new();
    let mut host_to_native: HashMap<(&str, &str), &str> = HashMap::new();
    let mut native_to_hosts: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
    if let Some(r) = rollups {
        for item in &r.rollups {
            tc_map.insert(
                (item.source.as_str(), item.session_id.as_str()),
                (item.call_count, item.failed_count),
            );
        }
        for alias in &r.aliases {
            host_to_native.insert(
                (alias.source.as_str(), alias.host_id.as_str()),
                alias.native_id.as_str(),
            );
            native_to_hosts
                .entry((alias.source.as_str(), alias.native_id.as_str()))
                .or_default()
                .push(alias.host_id.as_str());
        }
    }

    let mut coverage = MissingAxisCounts::default();
    let mut points = Vec::new();

    for s in sessions {
        if !search_lowercase.is_empty() && !s.matches_search(search_lowercase) {
            continue;
        }
        coverage.total_sessions += 1;

        let (ctx_used, ctx_limit) = session_context_tokens(s);
        let ctx_limit = ctx_limit.filter(|&l| l > 0);
        let context_pct = ctx_used
            .zip(ctx_limit)
            .map(|(u, l)| (u as f64 / l as f64) * 100.0);

        let tc = tc_map
            .get(&(s.source.as_str(), s.id.as_str()))
            .copied()
            .or_else(|| {
                let native = host_to_native.get(&(s.source.as_str(), s.id.as_str()))?;
                tc_map.get(&(s.source.as_str(), *native)).copied()
            });
        let (tool_calls, failed_calls) = match tc {
            Some((calls, failed)) => (Some(calls), Some(failed)),
            None => (None, None),
        };

        let usage = usage_by_session
            .get(&(s.source.clone(), s.id.clone()))
            .or_else(|| {
                let native = host_to_native.get(&(s.source.as_str(), s.id.as_str()))?;
                usage_by_session.get(&(s.source.clone(), (*native).to_owned()))
            })
            .or_else(|| {
                let hosts = native_to_hosts.get(&(s.source.as_str(), s.id.as_str()))?;
                hosts
                    .iter()
                    .find_map(|h| usage_by_session.get(&(s.source.clone(), (*h).to_owned())))
            });

        let total_tokens = local_session_tokens(s).or_else(|| usage.and_then(|u| u.tokens));
        let cost_usd = usage.and_then(|u| u.cost_usd);
        let cost_partial = usage.is_some_and(|u| u.unpriced + u.partial > 0);
        let turns = s.local.as_ref().and_then(|d| d.turns);
        let model = s.local.as_ref().and_then(|d| d.model.clone());
        let running = s.connected() && !s.phase().ended();

        let pt = SessionClusterPoint {
            source: s.source.clone(),
            session_id: s.id.clone(),
            label: s.name().to_owned(),
            model,
            running,
            context_pct,
            context_tokens: ctx_used,
            context_limit: ctx_limit,
            tool_calls,
            failed_calls,
            total_tokens,
            cost_usd,
            cost_partial,
            turns,
            last_at: s.last,
        };

        let has_x = pt.axis_value(axes[0]).is_some();
        let has_y = pt.axis_value(axes[1]).is_some();
        let has_z = pt.axis_value(axes[2]).is_some();
        if !has_x {
            coverage.missing_x += 1;
        }
        if !has_y {
            coverage.missing_y += 1;
        }
        if !has_z {
            coverage.missing_z += 1;
        }
        if has_x && has_y && has_z {
            coverage.plotted += 1;
            points.push(pt);
        }
    }

    SessionClusterDataset {
        points,
        coverage,
        x_axis: Some(axes[0]),
        y_axis: Some(axes[1]),
        z_axis: Some(axes[2]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        telemetry::LocalDetails,
        usage::{dashboard::Period, events::Record},
    };
    use chrono::DateTime;
    use chrono_tz::UTC;

    #[test]
    fn antigravity_alias_io_fallback_overflow_ctx_and_missing_axis_denominator() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        // Antigravity session with no `total`, `input+output` populated, ctx > 100%,
        // and usage event emitted under `antigravity-cli` matching via native alias!
        let agy_session = Session {
            source: "Antigravity".into(),
            id: "host-agy-1".into(),
            local: Some(LocalDetails {
                input: Some(400_000),
                output: Some(120_000),
                total: None,
                context: Some(150_000),
                limit: Some(128_000), // 117.2% > 100%
                model: Some("gemini-4-neon".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        // Session missing tool calls (must NOT be plotted as 0 tool calls)
        let missing_tc = Session {
            source: "Codex".into(),
            id: "codex-no-tc".into(),
            local: Some(LocalDetails {
                total: Some(50_000),
                context: Some(20_000),
                limit: Some(128_000),
                ..Default::default()
            }),
            ..Default::default()
        };

        let rollups = SessionToolRollupsReply {
            rollups: vec![SessionToolRollup {
                source: "Antigravity".into(),
                session_id: "native-agy-1".into(),
                call_count: 42,
                failed_count: 3,
            }],
            aliases: vec![SessionAlias {
                source: "Antigravity".into(),
                host_id: "host-agy-1".into(),
                native_id: "native-agy-1".into(),
            }],
            revision: 1,
        };

        let index = Index::new(
            vec![Record {
                client: "antigravity-cli".into(),
                provider: "google".into(),
                model: "gemini-4-neon".into(),
                session: Some("native-agy-1".into()),
                at: Some(
                    DateTime::parse_from_rfc3339("2026-12-15T10:00:00Z")
                        .unwrap()
                        .timestamp_millis(),
                ),
                input: 400_000,
                output: 120_000,
                messages: 5,
                cost: Some(1.75),
                price: "estimated".into(),
                ..Default::default()
            }],
            UTC,
        );
        let usage = usage_session_map(
            &index,
            &Query {
                period: Period::All,
                ..Default::default()
            },
            day,
        );
        assert_eq!(
            canonical_session_source("antigravity-cli"),
            Some("Antigravity")
        );
        assert!(usage.contains_key(&("Antigravity".into(), "native-agy-1".into())));

        let ds = build_cluster_dataset(
            [&agy_session, &missing_tc],
            Some(&rollups),
            &usage,
            ClusterPreset::ContextToolsCost.axes(),
            "",
        );
        assert_eq!(ds.coverage.total_sessions, 2);
        assert_eq!(ds.coverage.plotted, 1);
        assert_eq!(ds.coverage.missing_y, 1); // missing tool calls on codex-no-tc
        assert_eq!(ds.coverage.missing_z, 1); // missing cost on codex-no-tc
        assert_eq!(ds.points.len(), 1);

        let pt = &ds.points[0];
        assert_eq!(pt.total_tokens, Some(520_000)); // input + output fallback
        assert_eq!(pt.tool_calls, Some(42));
        assert_eq!(pt.failed_calls, Some(3));
        assert_eq!(pt.cost_usd, Some(1.75));
        assert!(pt.context_pct.unwrap() > 117.0); // > 100% preserved
    }
}
