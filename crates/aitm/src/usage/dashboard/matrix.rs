//! Matrix and 3D skyline aggregations over immutable local usage observations.
//!
//! Keeps observed zero distinct from unobserved/no-record slots, preserves DST
//! repeated/skipped wall-clock hour accounting, and explicitly reports excluded
//! undated (`UnknownDate`) and account-aggregate (`warp`) records.
use super::{Accumulator, Index, Metrics, Query, matches_scope};
use chrono::{Datelike, Days, LocalResult, NaiveDate, TimeZone};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeekdayHourCellState {
    OutOfPeriod,
    DstSkipped,
    NoRecords,
    Observed,
}

#[derive(Clone, Debug, Serialize)]
pub struct WeekdayHourCell {
    /// Monday = 0 .. Sunday = 6.
    pub weekday: u8,
    /// Local wall-clock hour 0..23 in the display time zone.
    pub hour: u8,
    pub state: WeekdayHourCellState,
    pub values: Metrics,
    /// Actual elapsed local wall-clock occurrences of `(weekday, hour)` inside
    /// the selected date range (accounts for spring-forward skips and fall-back repeats).
    pub calendar_occurrences: u16,
    /// Number of distinct `(date, hour, offset)` slots with at least one record.
    pub distinct_hour_slots: u16,
    /// True when at least one DST fall-back repeated hour occurred in this cell.
    pub has_dst_repeat: bool,
    pub record_count: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct WeekdayHourGrid {
    pub start: Option<NaiveDate>,
    pub end: Option<NaiveDate>,
    pub timezone_name: String,
    /// Dense 7 * 24 = 168 cells in row-major `(weekday * 24 + hour)` order.
    pub cells: Vec<WeekdayHourCell>,
    pub excluded_undated: Metrics,
    pub excluded_undated_records: usize,
    pub excluded_aggregate: Metrics,
    pub excluded_aggregate_records: usize,
}

impl WeekdayHourGrid {
    pub fn cell(&self, weekday: u8, hour: u8) -> Option<&WeekdayHourCell> {
        if weekday < 7 && hour < 24 {
            self.cells
                .get(usize::from(weekday) * 24 + usize::from(hour))
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SkylineHorizon {
    Days14,
    #[default]
    Days30,
    Days60,
    Days90,
}

impl SkylineHorizon {
    pub const ALL: [Self; 4] = [Self::Days14, Self::Days30, Self::Days60, Self::Days90];

    pub const fn days(self) -> u16 {
        match self {
            Self::Days14 => 14,
            Self::Days30 => 30,
            Self::Days60 => 60,
            Self::Days90 => 90,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Days14 => "14d",
            Self::Days30 => "30d",
            Self::Days60 => "60d",
            Self::Days90 => "90d",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ProviderSlice {
    pub provider: String,
    pub tokens: i64,
    pub cost_usd: Option<f64>,
    pub messages: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct SkylineCell {
    pub date: NaiveDate,
    /// Offset from `SkylineGrid::start` (`0..horizon_days`).
    pub day_index: u16,
    /// Local wall-clock hour `0..23`.
    pub hour: u8,
    pub values: Metrics,
    /// Provider contributing the largest token volume (or cost/messages tie-break) in this slot.
    pub dominant_provider: Option<String>,
    /// Share of the dominant provider in `[0.0, 1.0]` by tokens (or messages when tokens are 0).
    pub dominant_share: f32,
    /// Top provider breakdown sorted descending so tooltips stay honest on mixed buckets.
    pub providers: Vec<ProviderSlice>,
    pub has_dst_repeat: bool,
    pub first_offset: i32,
}

#[derive(Clone, Debug, Serialize)]
pub struct SkylineGrid {
    pub start: NaiveDate,
    pub end: NaiveDate,
    pub horizon_days: u16,
    pub timezone_name: String,
    /// Sparse non-empty cells sorted by `(day_index, hour)`.
    pub cells: Vec<SkylineCell>,
    pub max_tokens: i64,
    pub max_cost_usd: f64,
    pub max_messages: i64,
    pub excluded_undated_records: usize,
    pub excluded_aggregate_records: usize,
    pub truncated_from_days: Option<i64>,
}

fn hour_occurrences_on_date(zone: Tz, date: NaiveDate, hour: u8) -> (u16, bool) {
    let Some(start) = date.and_hms_opt(u32::from(hour), 0, 0) else {
        return (0, false);
    };
    match zone.from_local_datetime(&start) {
        LocalResult::Single(_) => (1, false),
        LocalResult::Ambiguous(_, _) => (2, true),
        LocalResult::None => {
            // Sub-hour DST transitions (e.g. Australia/Lord_Howe 02:00 -> 02:30) skip :00
            // while still possessing a valid wall-clock hour later in the same hour.
            let Some(end) = date.and_hms_opt(u32::from(hour), 59, 59) else {
                return (0, false);
            };
            match zone.from_local_datetime(&end) {
                LocalResult::Single(_) => (1, false),
                LocalResult::Ambiguous(_, _) => (2, true),
                LocalResult::None => (0, false),
            }
        }
    }
}

fn compute_calendar_occurrences(
    zone: Tz,
    start: NaiveDate,
    end: NaiveDate,
) -> ([u16; 168], [bool; 168]) {
    let mut occ = [0u16; 168];
    let mut dst_repeat = [false; 168];
    if end < start {
        return (occ, dst_repeat);
    }
    let total_days = (end - start).num_days() + 1;
    // Exact DST calendar scan up to ~10 years; beyond that, fast-path uniform weekday counts
    // to keep huge synthetic spans O(1) while preserving exactness on real histories.
    if total_days > 4000 {
        let full_weeks = (total_days / 7).min(i64::from(u16::MAX)) as u16;
        let rem = (total_days % 7) as u64;
        for wd in 0..7u8 {
            for h in 0..24u8 {
                occ[usize::from(wd) * 24 + usize::from(h)] = full_weeks;
            }
        }
        for offset in 0..rem {
            if let Some(d) = start.checked_add_days(Days::new(offset)) {
                let wd = d.weekday().num_days_from_monday() as usize;
                for h in 0..24 {
                    occ[wd * 24 + h] = occ[wd * 24 + h].saturating_add(1);
                }
            }
        }
        return (occ, dst_repeat);
    }

    let mut day = start;
    loop {
        let wd = day.weekday().num_days_from_monday() as usize;
        for h in 0..24u8 {
            let idx = wd * 24 + usize::from(h);
            let (count, repeated) = hour_occurrences_on_date(zone, day, h);
            occ[idx] = occ[idx].saturating_add(count);
            dst_repeat[idx] |= repeated;
        }
        if day >= end {
            break;
        }
        let Some(next) = day.succ_opt() else {
            break;
        };
        day = next;
    }
    (occ, dst_repeat)
}

fn record_total_tokens(v: &super::Record) -> i64 {
    [
        v.input,
        v.output,
        v.cache_read,
        v.cache_write,
        v.reasoning.unwrap_or(0),
    ]
    .into_iter()
    .fold(0i64, i64::saturating_add)
}

impl Index {
    /// Build a truthful 7×24 (Weekday × Local Hour) matrix honoring all `Query` filters.
    pub fn weekday_hour_matrix(&self, q: &Query, today: NaiveDate) -> WeekdayHourGrid {
        let dates = q.period.dates(today);
        let model_filter: HashSet<_> = q
            .models
            .iter()
            .map(|(p, m)| (p.as_str(), m.as_str()))
            .collect();

        let mut accs: Vec<Accumulator<'_>> = (0..168).map(|_| Accumulator::default()).collect();
        let mut record_counts = [0usize; 168];
        let mut distinct_slots: Vec<HashSet<(NaiveDate, i32)>> =
            (0..168).map(|_| HashSet::new()).collect();
        let mut seen_offsets: Vec<HashMap<NaiveDate, i32>> =
            (0..168).map(|_| HashMap::new()).collect();
        let mut observed_dst_repeat = [false; 168];

        let mut excluded_undated = Accumulator::default();
        let mut excluded_undated_records = 0usize;
        let mut excluded_aggregate = Accumulator::default();
        let mut excluded_aggregate_records = 0usize;

        let mut first_day: Option<NaiveDate> = None;
        let mut last_day: Option<NaiveDate> = None;

        for (v, b) in self.records.iter().zip(self.buckets.iter()) {
            if dates.is_some_and(|(s, e)| b.is_none_or(|b| b.day < s || b.day > e))
                || (!q.clients.is_empty() && !q.clients.contains(&v.client))
                || (!q.providers.is_empty() && !q.providers.contains(&v.provider))
                || (!model_filter.is_empty()
                    && !model_filter.contains(&(v.provider.as_str(), v.model.as_str())))
                || !q
                    .scope
                    .iter()
                    .all(|k| matches_scope(k, v, *b, &self.workspaces))
            {
                continue;
            }
            if v.aggregate {
                excluded_aggregate.add(v);
                excluded_aggregate_records += 1;
                continue;
            }
            let Some(b) = *b else {
                excluded_undated.add(v);
                excluded_undated_records += 1;
                continue;
            };
            first_day = Some(first_day.map_or(b.day, |cur| cur.min(b.day)));
            last_day = Some(last_day.map_or(b.day, |cur| cur.max(b.day)));

            let wd = b.day.weekday().num_days_from_monday() as usize;
            let idx = wd * 24 + usize::from(b.hour);
            accs[idx].add(v);
            record_counts[idx] += 1;
            distinct_slots[idx].insert((b.day, b.offset));
            if let Some(&prev_offset) = seen_offsets[idx].get(&b.day) {
                if prev_offset != b.offset {
                    observed_dst_repeat[idx] = true;
                }
            } else {
                seen_offsets[idx].insert(b.day, b.offset);
            }
        }

        let effective_dates = dates.or_else(|| first_day.zip(last_day));
        let (calendar_occ, calendar_dst_repeat) = effective_dates
            .map(|(s, e)| compute_calendar_occurrences(self.timezone, s, e))
            .unwrap_or(([0; 168], [false; 168]));

        // Determine which weekdays exist in the bounded period so a single-day
        // period dims out-of-period weekdays rather than mislabeling them as DST skips.
        let mut weekday_in_period = [false; 7];
        if let Some((s, e)) = effective_dates {
            let span = (e - s).num_days() + 1;
            if span >= 7 {
                weekday_in_period = [true; 7];
            } else if span > 0 {
                for offset in 0..(span as u64) {
                    if let Some(d) = s.checked_add_days(Days::new(offset)) {
                        weekday_in_period[d.weekday().num_days_from_monday() as usize] = true;
                    }
                }
            }
        }

        let cells = accs
            .into_iter()
            .enumerate()
            .map(|(idx, acc)| {
                let wd = (idx / 24) as u8;
                let hour = (idx % 24) as u8;
                let count = record_counts[idx];
                let occ = calendar_occ[idx];
                let state = if count > 0 {
                    WeekdayHourCellState::Observed
                } else if effective_dates.is_some() && !weekday_in_period[usize::from(wd)] {
                    WeekdayHourCellState::OutOfPeriod
                } else if effective_dates.is_some() && occ == 0 {
                    WeekdayHourCellState::DstSkipped
                } else {
                    WeekdayHourCellState::NoRecords
                };
                WeekdayHourCell {
                    weekday: wd,
                    hour,
                    state,
                    values: acc.finish(),
                    calendar_occurrences: occ,
                    distinct_hour_slots: distinct_slots[idx].len().min(usize::from(u16::MAX))
                        as u16,
                    has_dst_repeat: observed_dst_repeat[idx] || calendar_dst_repeat[idx],
                    record_count: count,
                }
            })
            .collect();

        WeekdayHourGrid {
            start: effective_dates.map(|(s, _)| s),
            end: effective_dates.map(|(_, e)| e),
            timezone_name: self.timezone.name().to_owned(),
            cells,
            excluded_undated: excluded_undated.finish(),
            excluded_undated_records,
            excluded_aggregate: excluded_aggregate.finish(),
            excluded_aggregate_records,
        }
    }

    /// Build a Date × Local Hour 3D skyline grid over a selectable horizon (`14d | 30d | 60d | 90d`).
    pub fn skyline(&self, q: &Query, today: NaiveDate, horizon: SkylineHorizon) -> SkylineGrid {
        let model_filter: HashSet<_> = q
            .models
            .iter()
            .map(|(p, m)| (p.as_str(), m.as_str()))
            .collect();

        let requested = q.period.dates(today);
        let max_days = i64::from(horizon.days());
        let (start, end, truncated_from_days) = match requested {
            Some((s, e)) => {
                let span = (e - s).num_days() + 1;
                if span > max_days {
                    let clamped_start = e
                        .checked_sub_days(Days::new(u64::from(horizon.days() - 1)))
                        .unwrap_or(s);
                    (clamped_start, e, Some(span))
                } else {
                    (s, e, None)
                }
            }
            None => {
                // `Period::All`: anchor to the latest observed day (or `today`) and show the latest `horizon` days.
                let mut first_obs: Option<NaiveDate> = None;
                let mut last_obs: Option<NaiveDate> = None;
                for (v, b) in self.records.iter().zip(self.buckets.iter()) {
                    if v.aggregate {
                        continue;
                    }
                    let Some(b) = *b else { continue };
                    if (!q.clients.is_empty() && !q.clients.contains(&v.client))
                        || (!q.providers.is_empty() && !q.providers.contains(&v.provider))
                        || (!model_filter.is_empty()
                            && !model_filter.contains(&(v.provider.as_str(), v.model.as_str())))
                        || !q
                            .scope
                            .iter()
                            .all(|k| matches_scope(k, v, Some(b), &self.workspaces))
                    {
                        continue;
                    }
                    first_obs = Some(first_obs.map_or(b.day, |cur| cur.min(b.day)));
                    last_obs = Some(last_obs.map_or(b.day, |cur| cur.max(b.day)));
                }
                let e = last_obs.unwrap_or(today);
                let ideal_start = e
                    .checked_sub_days(Days::new(u64::from(horizon.days() - 1)))
                    .unwrap_or(e);
                let truncated = first_obs.and_then(|f| {
                    let span = (e - f).num_days() + 1;
                    (span > max_days).then_some(span)
                });
                (ideal_start, e, truncated)
            }
        };

        let horizon_days = ((end - start).num_days() + 1).clamp(1, i64::from(u16::MAX)) as u16;

        struct SlotAcc<'a> {
            acc: Accumulator<'a>,
            providers: HashMap<&'a str, (i64, Option<f64>, i64)>,
            first_offset: i32,
            has_dst_repeat: bool,
        }

        let mut slots: BTreeMap<(u16, u8), SlotAcc<'_>> = BTreeMap::new();
        let mut excluded_undated_records = 0usize;
        let mut excluded_aggregate_records = 0usize;

        for (v, b) in self.records.iter().zip(self.buckets.iter()) {
            if (!q.clients.is_empty() && !q.clients.contains(&v.client))
                || (!q.providers.is_empty() && !q.providers.contains(&v.provider))
                || (!model_filter.is_empty()
                    && !model_filter.contains(&(v.provider.as_str(), v.model.as_str())))
                || !q
                    .scope
                    .iter()
                    .all(|k| matches_scope(k, v, *b, &self.workspaces))
            {
                continue;
            }
            if v.aggregate {
                excluded_aggregate_records += 1;
                continue;
            }
            let Some(b) = *b else {
                excluded_undated_records += 1;
                continue;
            };
            if b.day < start || b.day > end {
                continue;
            }
            let day_index = (b.day - start).num_days() as u16;
            let entry = slots.entry((day_index, b.hour)).or_insert_with(|| SlotAcc {
                acc: Accumulator::default(),
                providers: HashMap::new(),
                first_offset: b.offset,
                has_dst_repeat: false,
            });
            if entry.first_offset != b.offset {
                entry.has_dst_repeat = true;
            }
            entry.acc.add(v);
            let prov = entry
                .providers
                .entry(v.provider.as_str())
                .or_insert((0, None, 0));
            prov.0 = prov.0.saturating_add(record_total_tokens(v));
            if let Some(c) = v.cost {
                *prov.1.get_or_insert(0.0) += c;
            }
            prov.2 = prov.2.saturating_add(v.messages);
        }

        let mut max_tokens = 0i64;
        let mut max_cost_usd = 0.0f64;
        let mut max_messages = 0i64;

        let cells = slots
            .into_iter()
            .filter_map(|((day_index, hour), slot)| {
                let date = start.checked_add_days(Days::new(u64::from(day_index)))?;
                let values = slot.acc.finish();
                if let Some(t) = values.tokens {
                    max_tokens = max_tokens.max(t);
                }
                if let Some(c) = values.cost_usd {
                    max_cost_usd = max_cost_usd.max(c);
                }
                if let Some(m) = values.messages {
                    max_messages = max_messages.max(m);
                }

                let mut providers: Vec<ProviderSlice> = slot
                    .providers
                    .into_iter()
                    .map(|(name, (tokens, cost_usd, messages))| ProviderSlice {
                        provider: name.to_owned(),
                        tokens,
                        cost_usd,
                        messages,
                    })
                    .collect();
                providers.sort_by(|a, b| {
                    b.tokens
                        .cmp(&a.tokens)
                        .then_with(|| b.messages.cmp(&a.messages))
                        .then_with(|| a.provider.cmp(&b.provider))
                });

                let total_tok: i64 = providers.iter().map(|p| p.tokens.max(0)).sum();
                let total_msg: i64 = providers.iter().map(|p| p.messages.max(0)).sum();
                let (dominant_provider, dominant_share) = if let Some(top) = providers.first() {
                    let share = if total_tok > 0 {
                        (top.tokens.max(0) as f64 / total_tok as f64) as f32
                    } else if total_msg > 0 {
                        (top.messages.max(0) as f64 / total_msg as f64) as f32
                    } else {
                        1.0
                    };
                    (Some(top.provider.clone()), share.clamp(0.0, 1.0))
                } else {
                    (None, 0.0)
                };

                Some(SkylineCell {
                    date,
                    day_index,
                    hour,
                    values,
                    dominant_provider,
                    dominant_share,
                    providers,
                    has_dst_repeat: slot.has_dst_repeat,
                    first_offset: slot.first_offset,
                })
            })
            .collect();

        SkylineGrid {
            start,
            end,
            horizon_days,
            timezone_name: self.timezone.name().to_owned(),
            cells,
            max_tokens,
            max_cost_usd,
            max_messages,
            excluded_undated_records,
            excluded_aggregate_records,
            truncated_from_days,
        }
    }
}

pub fn weekday_short_label(weekday: u8) -> &'static str {
    match weekday {
        0 => "Mon",
        1 => "Tue",
        2 => "Wed",
        3 => "Thu",
        4 => "Fri",
        5 => "Sat",
        6 => "Sun",
        _ => "?",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{
        dashboard::{Key, Period},
        events::Record,
    };
    use chrono::DateTime;
    use chrono_tz::{America::New_York, Asia::Seoul};

    fn make_rec(
        client: &str,
        provider: &str,
        stamp: &str,
        input: i64,
        cost: Option<f64>,
    ) -> Record {
        Record {
            client: client.into(),
            provider: provider.into(),
            model: "synthetic-model".into(),
            session: Some("sess-1".into()),
            at: Some(
                DateTime::parse_from_rfc3339(stamp)
                    .unwrap()
                    .timestamp_millis(),
            ),
            input,
            output: 0,
            messages: 1,
            cost,
            price: if cost.is_some() {
                "estimated".into()
            } else {
                "unpriced".into()
            },
            ..Default::default()
        }
    }

    #[test]
    fn matrix_handles_dst_fall_back_repeat_spring_skip_and_exclusions() {
        // America/New_York DST:
        // - Spring forward: 2026-03-08 (Sunday) skips 02:00 local time.
        // - Fall back: 2026-11-01 (Sunday) repeats 01:00 local time (-04:00 and -05:00).
        let spring = NaiveDate::from_ymd_opt(2026, 3, 8).unwrap();
        let spring_index = Index::new(
            vec![
                make_rec("codex", "openai", "2026-03-08T06:30:00Z", 500, Some(0.05)), // 01:30 EST
                make_rec("codex", "openai", "2026-03-08T07:30:00Z", 0, Some(0.0)), // 03:30 EDT (observed zero)
                make_rec("codex", "openai", "2026-03-08T08:30:00Z", 250, None), // 04:30 EDT (unpriced)
            ],
            New_York,
        );
        let q = Query {
            period: Period::Custom(spring, spring),
            ..Default::default()
        };
        let grid = spring_index.weekday_hour_matrix(&q, spring);
        // Sunday = weekday 6
        let skipped = grid.cell(6, 2).unwrap();
        assert_eq!(skipped.state, WeekdayHourCellState::DstSkipped);
        assert_eq!(skipped.calendar_occurrences, 0);

        let observed_zero = grid.cell(6, 3).unwrap();
        assert_eq!(observed_zero.state, WeekdayHourCellState::Observed);
        assert_eq!(observed_zero.values.tokens, Some(0));
        assert_eq!(observed_zero.values.cost_usd, Some(0.0));

        let unpriced = grid.cell(6, 4).unwrap();
        assert_eq!(unpriced.state, WeekdayHourCellState::Observed);
        assert_eq!(unpriced.values.tokens, Some(250));
        assert_eq!(unpriced.values.cost_usd, None);

        let no_records = grid.cell(6, 5).unwrap();
        assert_eq!(no_records.state, WeekdayHourCellState::NoRecords);
        assert_eq!(no_records.values.tokens, None);

        // Monday is outside a Sunday-only custom period.
        let out_of_period = grid.cell(0, 10).unwrap();
        assert_eq!(out_of_period.state, WeekdayHourCellState::OutOfPeriod);

        // Fall-back repeated hour + undated + aggregate exclusions.
        let fall = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        let fall_index = Index::new(
            vec![
                make_rec("codex", "openai", "2026-11-01T05:15:00Z", 100, Some(0.1)), // 01:15 EDT (-04)
                make_rec("codex", "openai", "2026-11-01T06:15:00Z", 200, Some(0.2)), // 01:15 EST (-05)
                Record {
                    client: "pi".into(),
                    provider: "openai".into(),
                    model: "undated".into(),
                    input: 999,
                    messages: 2,
                    price: "unpriced".into(),
                    ..Default::default()
                },
                Record {
                    client: "warp".into(),
                    provider: "warp".into(),
                    model: "account".into(),
                    aggregate: true,
                    messages: 7,
                    cost: Some(1.5),
                    price: "reported".into(),
                    ..Default::default()
                },
            ],
            New_York,
        );
        let q_all = Query {
            period: Period::All,
            ..Default::default()
        };
        let fall_grid = fall_index.weekday_hour_matrix(&q_all, fall);
        let repeated = fall_grid.cell(6, 1).unwrap();
        assert_eq!(repeated.state, WeekdayHourCellState::Observed);
        assert_eq!(repeated.values.tokens, Some(300));
        assert_eq!(repeated.calendar_occurrences, 2);
        assert_eq!(repeated.distinct_hour_slots, 2);
        assert!(repeated.has_dst_repeat);
        assert_eq!(fall_grid.excluded_undated_records, 1);
        assert_eq!(fall_grid.excluded_undated.tokens, Some(999));
        assert_eq!(fall_grid.excluded_aggregate_records, 1);
        assert_eq!(fall_grid.excluded_aggregate.requests, Some(7));
    }

    #[test]
    fn weekday_hour_scope_filters_report_precisely() {
        let day = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap(); // Tuesday (weekday 1)
        let index = Index::new(
            vec![
                make_rec("codex", "openai", "2026-12-15T05:10:00Z", 400, Some(0.4)), // 14:10 KST
                make_rec(
                    "claude",
                    "anthropic",
                    "2026-12-15T06:10:00Z",
                    900,
                    Some(0.9),
                ), // 15:10 KST
            ],
            Seoul,
        );
        let q = Query {
            period: Period::Custom(day, day),
            scope: vec![Key::WeekdayHour(1, 14)],
            ..Default::default()
        };
        let report = index.report(&q, day);
        assert_eq!(report.summary.tokens, Some(400));
    }

    #[test]
    fn skyline_computes_dominant_provider_breakdown_and_horizon_truncation() {
        let end = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let start = end - Days::new(40);
        let index = Index::new(
            vec![
                // Same (date, hour) in Seoul (14:xx KST): 70% openai, 30% google
                make_rec("codex", "openai", "2026-12-15T05:05:00Z", 700, Some(0.7)),
                make_rec(
                    "antigravity",
                    "google",
                    "2026-12-15T05:45:00Z",
                    300,
                    Some(0.3),
                ),
                // Older day outside 14d horizon
                make_rec("codex", "openai", "2026-11-10T05:05:00Z", 5000, Some(5.0)),
            ],
            Seoul,
        );
        let q = Query {
            period: Period::Custom(start, end),
            ..Default::default()
        };
        let sky = index.skyline(&q, end, SkylineHorizon::Days14);
        assert_eq!(sky.horizon_days, 14);
        assert_eq!(sky.truncated_from_days, Some(41));
        assert_eq!(sky.cells.len(), 1);
        let cell = &sky.cells[0];
        assert_eq!(cell.date, end);
        assert_eq!(cell.hour, 14);
        assert_eq!(cell.values.tokens, Some(1000));
        assert_eq!(cell.dominant_provider.as_deref(), Some("openai"));
        assert!((cell.dominant_share - 0.7).abs() < 1e-5);
        assert_eq!(cell.providers.len(), 2);
        assert_eq!(cell.providers[0].provider, "openai");
        assert_eq!(cell.providers[1].provider, "google");
    }
}
