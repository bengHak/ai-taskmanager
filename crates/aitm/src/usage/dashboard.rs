//! Filter and group immutable local observations. Dates always belong to the
//! requested display zone, while repeated hours keep their original UTC offset.
use super::{
    events::Record,
    quota_attribution::{NON_GIT_REPO_ID, UNKNOWN_FOLDER_REPO_ID},
};
use crate::workspace::WorkspaceLookup;
use chrono::{Datelike, Days, Months, NaiveDate, Offset, Timelike, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Debug, Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
pub enum Period {
    Today,
    #[default]
    Week,
    ThirtyDays,
    Month,
    All,
    Year,
    Custom(NaiveDate, NaiveDate),
}
impl Period {
    pub fn dates(self, today: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
        let start = match self {
            Self::All => return None,
            Self::Today => today,
            Self::Week => today - Days::new(6),
            Self::ThirtyDays => today - Days::new(29),
            Self::Month => today.with_day(1)?,
            Self::Year => today.checked_sub_months(Months::new(12))? + Days::new(1),
            Self::Custom(first, last) => return Some((first, last)),
        };
        Some((start, today))
    }

    pub fn preceding(self, today: NaiveDate) -> Option<Self> {
        let (start, end) = self.dates(today)?;
        let length = u64::try_from((end - start).num_days() + 1).ok()?;
        if length == 0 {
            return None;
        }
        Some(Self::Custom(
            start.checked_sub_days(Days::new(length))?,
            start.pred_opt()?,
        ))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Key {
    #[default]
    UnknownDate,
    Day(NaiveDate),
    Week(NaiveDate),
    Month(NaiveDate),
    Hour(NaiveDate, u8, i32),
    Profile(u8),
    WeekdayHour(u8, u8),
    Model(String, String),
    Provider(String),
    ClientModel(String, String, String),
    Agent(String),
    Project(Option<(String, String)>),
    Repo(Option<(String, String)>),
    Worktree(String, String, bool),
    Folder(Option<(String, String)>, bool),
    Session(String, Option<String>),
    Account(String, Option<(String, String)>),
}
impl Key {
    pub fn display_order(&self, other: &Self) -> Ordering {
        match (self, other) {
            (Self::Hour(a, h, off), Self::Hour(b, k, zone)) => {
                (a, h).cmp(&(b, k)).then_with(|| zone.cmp(off))
            }
            (Self::Model(p, m), Self::Model(other_p, other_m)) => (m, p).cmp(&(other_m, other_p)),
            (Self::Session(c, id), Self::Session(other_c, other_id)) => {
                (id, c).cmp(&(other_id, other_c))
            }
            (Self::Project(Some((id, n))), Self::Project(Some((other_id, other_n)))) => {
                (n, id).cmp(&(other_n, other_id))
            }
            (Self::Repo(Some((id, n))), Self::Repo(Some((other_id, other_n)))) => {
                let a_non_git = id == NON_GIT_REPO_ID;
                let b_non_git = other_id == NON_GIT_REPO_ID;
                a_non_git
                    .cmp(&b_non_git)
                    .then_with(|| (n, id).cmp(&(other_n, other_id)))
            }
            (Self::Repo(Some(_)), Self::Repo(None)) => Ordering::Less,
            (Self::Repo(None), Self::Repo(Some(_))) => Ordering::Greater,
            (Self::Worktree(id, n, _), Self::Worktree(other_id, other_n, _)) => {
                let a_unk = id == UNKNOWN_FOLDER_REPO_ID;
                let b_unk = other_id == UNKNOWN_FOLDER_REPO_ID;
                a_unk
                    .cmp(&b_unk)
                    .then_with(|| (n, id).cmp(&(other_n, other_id)))
            }
            (Self::Folder(Some((id, n)), _), Self::Folder(Some((other_id, other_n)), _)) => {
                (n, id).cmp(&(other_n, other_id))
            }
            (Self::Folder(Some(_), _), Self::Folder(None, _)) => Ordering::Less,
            (Self::Folder(None, _), Self::Folder(Some(_), _)) => Ordering::Greater,
            (Self::ClientModel(c, p, m), Self::ClientModel(other_c, other_p, other_m)) => {
                (m, p, c).cmp(&(other_m, other_p, other_c))
            }
            _ => self.cmp(other),
        }
    }
    pub fn label(&self) -> String {
        match self {
            Self::UnknownDate => "Unknown date".into(),
            Self::Day(d) | Self::Week(d) => d.to_string(),
            Self::Month(d) => d.format("%Y-%m").to_string(),
            Self::Hour(d, h, offset) => format!(
                "{d} {h:02}:00 {sign}{:02}:{:02}",
                offset.unsigned_abs() / 3600,
                offset.unsigned_abs() / 60 % 60,
                sign = if *offset < 0 { "−" } else { "+" }
            ),
            Self::Profile(h) => format!("{h:02}:00"),
            Self::WeekdayHour(wd, h) => format!("{} {h:02}:00", matrix::weekday_short_label(*wd)),
            Self::Model(p, m) => format!("{m} · {p}"),
            Self::ClientModel(c, p, m) => format!("{m} · {p} · {c}"),
            Self::Provider(p) | Self::Agent(p) => p.clone(),
            Self::Project(Some((id, p))) => format!("{p} · {}", id.get(..6).unwrap_or(id)),
            Self::Project(None) => "Unknown project".into(),
            Self::Repo(Some((id, _))) if id == NON_GIT_REPO_ID => "Non-git folders".into(),
            Self::Repo(Some((_, name))) => name.clone(),
            Self::Repo(None) => "Unknown folder".into(),
            Self::Worktree(id, _, _) if id == UNKNOWN_FOLDER_REPO_ID => "Unknown folder".into(),
            Self::Worktree(_, name, true) => format!("{name} (deleted)"),
            Self::Worktree(_, name, false) => name.clone(),
            Self::Folder(Some((_, name)), true) => format!("{name} (deleted)"),
            Self::Folder(Some((_, name)), false) => name.clone(),
            Self::Folder(None, _) => "Unknown folder".into(),
            Self::Session(c, id) => {
                format!("{} · {c}", id.as_deref().unwrap_or("Unidentified session"))
            }
            Self::Account(c, p) => format!(
                "{c} · {}",
                p.as_ref().map_or("Account aggregate", |(_, name)| name)
            ),
        }
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Group {
    Hour,
    Profile,
    #[default]
    Day,
    Week,
    Month,
    Model,
    Provider,
    ClientModel,
    Agent,
    Project,
    Repo,
    Worktree,
    Folder,
    Session,
}
impl Group {
    pub fn time(self) -> bool {
        matches!(
            self,
            Self::Hour | Self::Profile | Self::Day | Self::Week | Self::Month
        )
    }
}

#[derive(Debug, Default, Clone, Copy, Eq, PartialEq, Serialize, Deserialize)]
pub enum Sort {
    Name,
    #[default]
    Tokens,
    Cost,
    Messages,
    Sessions,
    CacheHit,
}

#[derive(Default, Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Query {
    pub period: Period,
    pub clients: BTreeSet<String>,
    pub providers: BTreeSet<String>,
    pub models: BTreeSet<(String, String)>,
    pub scope: Vec<Key>,
    pub group: Group,
    pub search: String,
    pub sort: Sort,
    pub ascending: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Metrics {
    pub tokens: Option<i64>,
    pub input: Option<i64>,
    pub output: Option<i64>,
    pub cache_read: Option<i64>,
    pub cache_write: Option<i64>,
    pub reasoning: Option<i64>,
    pub messages: Option<i64>,
    pub requests: Option<i64>,
    pub sessions: usize,
    pub unidentified_session: bool,
    pub cost_usd: Option<f64>,
    pub unpriced: usize,
    pub partial: usize,
    pub stale: usize,
    pub estimated: usize,
    pub reported: usize,
    pub cache_hit_rate: Option<f64>,
    pub unknown_cache_records: usize,
}
pub(super) fn has_cache_split(v: &Record) -> bool {
    matches!(v.client.as_str(), "codex" | "claude" | "pi" | "gemini")
        || (v.cache_read > 0 && v.cache_write > 0)
}

impl Metrics {
    pub fn observed_sessions(&self) -> Option<usize> {
        (self.sessions > 0 || (!self.unidentified_session && self.requests.is_none()))
            .then_some(self.sessions)
    }
    pub fn coverage(&self) -> &'static str {
        if self.cost_usd.is_none() {
            "unpriced"
        } else if self.unpriced + self.partial > 0 {
            "partial"
        } else if self.stale > 0 {
            "cached estimate"
        } else if self.estimated > 0 {
            "estimated"
        } else {
            "reported"
        }
    }
    fn add(&mut self, v: &Record) {
        fn add(dst: &mut Option<i64>, n: i64) {
            *dst = Some(dst.unwrap_or(0).saturating_add(n));
        }
        if v.aggregate {
            self.unidentified_session = true;
            if !v.unknown_requests {
                add(&mut self.requests, v.messages);
            }
        } else {
            add(&mut self.messages, v.messages);
            for (dst, n) in [
                (&mut self.input, v.input),
                (&mut self.output, v.output),
                (&mut self.cache_read, v.cache_read),
                (&mut self.cache_write, v.cache_write),
            ] {
                if n > 0 {
                    add(dst, n);
                }
            }
            if let Some(n) = v.reasoning {
                add(&mut self.reasoning, n);
            }
            add(
                &mut self.tokens,
                [
                    v.input,
                    v.output,
                    v.cache_read,
                    v.cache_write,
                    v.reasoning.unwrap_or_default(),
                ]
                .into_iter()
                .fold(0i64, i64::saturating_add),
            );
            self.unidentified_session |= v.session.is_none();
            let denom = self.input.unwrap_or(0) as f64
                + self.cache_read.unwrap_or(0) as f64
                + self.cache_write.unwrap_or(0) as f64;
            if !has_cache_split(v) {
                self.unknown_cache_records += 1;
            }
            self.cache_hit_rate = (denom > 0. && self.unknown_cache_records == 0)
                .then(|| self.cache_read.unwrap_or(0) as f64 / denom);
        }
        match v.price.as_str() {
            "partial" => self.partial += 1,
            "stale" => self.stale += 1,
            "estimated" => self.estimated += 1,
            "reported" => self.reported += 1,
            _ => self.unpriced += 1,
        }
        if let Some(cost) = v.cost {
            *self.cost_usd.get_or_insert(0.) += cost;
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Row {
    pub key: Key,
    #[serde(flatten)]
    pub values: Metrics,
    pub top_model: Option<String>,
    pub period_token_share: Option<f64>,
}
fn serialize_rows<S: serde::Serializer>(
    rows: &[Arc<Row>],
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.collect_seq(rows.iter().map(Arc::as_ref))
}

fn deserialize_rows<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Arc<[Arc<Row>]>, D::Error> {
    Ok(Vec::<Row>::deserialize(deserializer)?
        .into_iter()
        .map(Arc::new)
        .collect())
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Report {
    pub summary: Metrics,
    #[serde(
        serialize_with = "serialize_rows",
        deserialize_with = "deserialize_rows"
    )]
    pub rows: Arc<[Arc<Row>]>,
    pub models: Vec<Row>,
    pub agents: Vec<Row>,
    pub active_days: usize,
    pub first_day: Option<NaiveDate>,
    pub last_day: Option<NaiveDate>,
    pub longest_streak: usize,
    pub current_streak: usize,
    pub unknown_date: Metrics,
}

#[derive(Clone, Default)]
pub struct Choices {
    pub clients: BTreeSet<String>,
    pub providers: BTreeSet<String>,
    pub models: BTreeSet<(String, String)>,
}
#[derive(Clone, Copy)]
struct Bucket {
    day: NaiveDate,
    hour: u8,
    offset: i32,
}
pub struct Index {
    pub timezone: Tz,
    pub choices: Choices,
    records: Arc<[Record]>,
    buckets: Arc<[Option<Bucket>]>,
    workspaces: Arc<WorkspaceLookup>,
    grouped: Mutex<VecDeque<cache::GroupReport>>,
}
pub fn system_zone() -> Option<Tz> {
    std::env::var("TZ")
        .ok()
        .and_then(|s| s.parse().ok())
        .or_else(|| iana_time_zone::get_timezone().ok()?.parse().ok())
}
impl Index {
    pub fn new(records: Vec<Record>, timezone: Tz) -> Self {
        Self::with_workspaces(records, timezone, Arc::new(WorkspaceLookup::default()))
    }

    pub fn with_workspaces(
        records: Vec<Record>,
        timezone: Tz,
        workspaces: Arc<WorkspaceLookup>,
    ) -> Self {
        Self::shared(records.into(), timezone, workspaces)
    }

    pub(super) fn uses(&self, rows: &Arc<[Record]>) -> bool {
        Arc::ptr_eq(&self.records, rows)
    }

    pub(super) fn shared(
        records: Arc<[Record]>,
        timezone: Tz,
        workspaces: Arc<WorkspaceLookup>,
    ) -> Self {
        let mut choices = Choices::default();
        let mut buckets = Vec::with_capacity(records.len());
        for e in records.iter() {
            choices.clients.insert(e.client.clone());
            choices.providers.insert(e.provider.clone());
            choices.models.insert((e.provider.clone(), e.model.clone()));
            let bucket =
                e.at.and_then(chrono::DateTime::<Utc>::from_timestamp_millis)
                    .map(|instant| {
                        let local = instant.with_timezone(&timezone);
                        Bucket {
                            day: local.date_naive(),
                            hour: local.hour() as u8,
                            offset: local.offset().fix().local_minus_utc(),
                        }
                    });
            buckets.push(bucket);
        }
        Self {
            timezone,
            choices,
            records,
            buckets: buckets.into(),
            workspaces,
            grouped: Mutex::default(),
        }
    }

    /// Cheaply re-bind this index to an updated `WorkspaceLookup` without recloning records.
    pub fn with_workspace_lookup(&self, workspaces: Arc<WorkspaceLookup>) -> Self {
        Self {
            timezone: self.timezone,
            choices: self.choices.clone(),
            records: self.records.clone(),
            buckets: self.buckets.clone(),
            workspaces,
            grouped: Mutex::default(),
        }
    }

    pub fn records(&self) -> &[Record] {
        &self.records
    }

    pub fn workspaces(&self) -> &Arc<WorkspaceLookup> {
        &self.workspaces
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    // One scope predicate for the list and its time/category projection.
    fn matching<'a>(
        &'a self,
        q: &'a Query,
        today: NaiveDate,
    ) -> impl Iterator<Item = (&'a Record, Option<Bucket>)> {
        let dates = q.period.dates(today);
        let model_filter: HashSet<_> = q
            .models
            .iter()
            .map(|(p, m)| (p.as_str(), m.as_str()))
            .collect();
        self.records
            .iter()
            .zip(self.buckets.iter().copied())
            .filter(move |&(v, b)| {
                !(dates.is_some_and(|(s, e)| b.is_none_or(|b| b.day < s || b.day > e))
                    || (!q.clients.is_empty() && !q.clients.contains(&v.client))
                    || (!q.providers.is_empty() && !q.providers.contains(&v.provider))
                    || (!model_filter.is_empty()
                        && !model_filter.contains(&(v.provider.as_str(), v.model.as_str())))
                    || !q
                        .scope
                        .iter()
                        .all(|k| matches_scope(k, v, b, &self.workspaces)))
            })
    }

    fn group(&self, q: &Query, today: NaiveDate) -> Report {
        let mut all = Accumulator::default();
        let mut groups = HashMap::<Key, Accumulator>::new();
        let mut models = HashMap::<(&str, &str), Accumulator>::new();
        let mut agents = HashMap::<&str, Accumulator>::new();
        let mut agent_models = HashMap::<(&str, &str), i64>::new();
        let mut days = BTreeSet::new();
        let mut unknown = Accumulator::default();
        for (v, b) in self.matching(q, today) {
            all.add(v);
            let key = group_key(q.group, v, b, &self.workspaces);
            groups.entry(key).or_default().add(v);
            models.entry((&v.provider, &v.model)).or_default().add(v);
            agents.entry(&v.client).or_default().add(v);
            if let Some(b) = b {
                if v.messages > 0
                    || v.input > 0
                    || v.output > 0
                    || v.cache_read > 0
                    || v.cache_write > 0
                    || v.reasoning.unwrap_or(0) > 0
                {
                    days.insert(b.day);
                }
            } else {
                unknown.add(v);
            }
            if q.group == Group::Agent {
                let total = agent_models.entry((&v.client, &v.model)).or_default();
                *total = total.saturating_add(
                    v.input
                        .saturating_add(v.output)
                        .saturating_add(v.cache_read)
                        .saturating_add(v.cache_write)
                        .saturating_add(v.reasoning.unwrap_or(0)),
                );
            }
        }
        if q.group == Group::Profile && groups.keys().any(|k| matches!(k, Key::Profile(_))) {
            for hour in 0..24 {
                groups.entry(Key::Profile(hour)).or_default();
            }
        }
        let mut tops = HashMap::<&str, (&str, i64)>::new();
        for ((c, m), n) in agent_models {
            let top = tops.entry(c).or_insert((m, n));
            if n > top.1 || (n == top.1 && m < top.0) {
                *top = (m, n);
            }
        }
        let total = all.values.tokens;
        fn share(value: Option<i64>, total: Option<i64>) -> Option<f64> {
            value
                .zip(total)
                .filter(|(_, d)| *d > 0)
                .map(|(n, d)| n as f64 / d as f64)
        }
        let mut rows: Vec<_> = groups
            .into_iter()
            .map(|(key, a)| {
                let top_model = if let Key::Agent(c) = &key {
                    tops.get(c.as_str()).map(|v| v.0.to_owned())
                } else {
                    None
                };
                Arc::new(Row {
                    key,
                    period_token_share: share(a.values.tokens, total),
                    values: a.finish(),
                    top_model,
                })
            })
            .collect();
        // This canonical order also supplies the tie-break rank for numeric sorts.
        rows.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        fn rank(total: Option<i64>, items: impl Iterator<Item = (Key, Metrics)>) -> Vec<Row> {
            let mut rows: Vec<_> = items
                .map(|(key, values)| Row {
                    key,
                    period_token_share: share(values.tokens, total),
                    values,
                    top_model: None,
                })
                .collect();
            rows.sort_unstable_by(|a, b| compare_rows(a, b, Sort::Tokens, false));
            rows.truncate(5);
            rows
        }
        let mut longest = 0;
        let mut run = 0;
        let mut previous = None;
        for d in &days {
            run = if previous == d.pred_opt() { run + 1 } else { 1 };
            longest = longest.max(run);
            previous = Some(*d);
        }
        let current = if previous == Some(today) || previous == today.pred_opt() {
            run
        } else {
            0
        };
        Report {
            summary: all.finish(),
            rows: rows.into(),
            models: rank(
                total,
                models
                    .into_iter()
                    .map(|((p, m), v)| (Key::Model(p.into(), m.into()), v.finish())),
            ),
            agents: rank(
                total,
                agents
                    .into_iter()
                    .map(|(c, v)| (Key::Agent(c.into()), v.finish())),
            ),
            active_days: days.len(),
            first_day: days.first().copied(),
            last_day: days.last().copied(),
            longest_streak: longest,
            current_streak: current,
            unknown_date: unknown.finish(),
        }
    }
}

#[derive(Default)]
struct Accumulator<'a> {
    values: Metrics,
    cost_correction: f64,
    // A session row almost always has a single key. Allocate only when needed.
    first: Option<(&'a str, &'a str)>,
    more: HashSet<(&'a str, &'a str)>,
}
impl<'a> Accumulator<'a> {
    fn add(&mut self, v: &'a Record) {
        // Session batches may arrive in a different order after recovery.
        let before = self.values.cost_usd.unwrap_or_default();
        self.values.add(v);
        if let Some(cost) = v.cost {
            let after = self.values.cost_usd.unwrap_or_default();
            self.cost_correction += if before.abs() >= cost.abs() {
                (before - after) + cost
            } else {
                (cost - after) + before
            };
        }
        if let Some(s) = v.session.as_deref() {
            let key = (v.client.as_str(), s);
            if *self.first.get_or_insert(key) != key {
                self.more.insert(key);
            }
        }
    }
    fn finish(mut self) -> Metrics {
        if let Some(cost) = &mut self.values.cost_usd {
            *cost += self.cost_correction;
        }
        self.values.sessions = self.more.len() + usize::from(self.first.is_some());
        self.values
    }
}

fn record_repo_key(v: &Record, lookup: &WorkspaceLookup) -> Key {
    if let Some((entry, _)) = lookup.resolve_record(v) {
        if let Some(repo_id) = entry.repo_id.as_deref() {
            let name = lookup
                .repo_display_name(repo_id)
                .or(entry.repo_name.as_deref())
                .unwrap_or(&entry.folder_label)
                .to_owned();
            return Key::Repo(Some((repo_id.to_owned(), name)));
        }
        return Key::Repo(Some((
            NON_GIT_REPO_ID.to_owned(),
            "Non-git folders".to_owned(),
        )));
    }
    if v.project.is_some() {
        return Key::Repo(Some((
            NON_GIT_REPO_ID.to_owned(),
            "Non-git folders".to_owned(),
        )));
    }
    Key::Repo(None)
}

fn record_worktree_key(v: &Record, lookup: &WorkspaceLookup) -> Key {
    if let Some((entry, _)) = lookup.resolve_record(v) {
        if entry.repo_id.is_some() {
            let wt_id = entry
                .worktree_id
                .clone()
                .unwrap_or_else(|| entry.cwd_hash.clone());
            let wt_name = entry
                .worktree_name
                .clone()
                .unwrap_or_else(|| entry.folder_label.clone());
            return Key::Worktree(wt_id, wt_name, entry.deleted);
        }
        return Key::Worktree(
            entry.cwd_hash.clone(),
            entry.folder_label.clone(),
            entry.deleted,
        );
    }
    if let Some((hash, label)) = v.project.as_ref() {
        return Key::Worktree(hash.clone(), label.clone(), false);
    }
    Key::Worktree(
        UNKNOWN_FOLDER_REPO_ID.to_owned(),
        "Unknown folder".to_owned(),
        false,
    )
}

fn record_folder_key(v: &Record, lookup: &WorkspaceLookup) -> Key {
    if let Some((entry, _)) = lookup.resolve_record(v) {
        return Key::Folder(
            Some((entry.cwd_hash.clone(), entry.folder_label.clone())),
            entry.deleted,
        );
    }
    if let Some((hash, label)) = v.project.as_ref() {
        return Key::Folder(Some((hash.clone(), label.clone())), false);
    }
    Key::Folder(None, false)
}

fn matches_scope(k: &Key, v: &Record, b: Option<Bucket>, lookup: &WorkspaceLookup) -> bool {
    match k {
        Key::UnknownDate => b.is_none(),
        Key::Day(d) => b.is_some_and(|x| x.day == *d),
        Key::Week(d) => b.is_some_and(|x| x.day >= *d && x.day < *d + Days::new(7)),
        Key::Month(d) => b.is_some_and(|x| x.day.year() == d.year() && x.day.month() == d.month()),
        Key::Hour(d, h, o) => b.is_some_and(|x| x.day == *d && x.hour == *h && x.offset == *o),
        Key::Profile(h) => b.is_some_and(|x| x.hour == *h),
        Key::WeekdayHour(wd, h) => {
            b.is_some_and(|x| x.day.weekday().num_days_from_monday() as u8 == *wd && x.hour == *h)
        }
        Key::Model(p, m) => v.provider == *p && v.model == *m,
        Key::ClientModel(c, p, m) => v.client == *c && v.provider == *p && v.model == *m,
        Key::Provider(p) => v.provider == *p,
        Key::Agent(c) => v.client == *c,
        Key::Project(p) => &v.project == p,
        Key::Repo(target) => {
            if v.aggregate {
                return false;
            }
            match (record_repo_key(v, lookup), target) {
                (Key::Repo(Some((got, _))), Some((want, _))) => got == *want,
                (Key::Repo(None), None) => true,
                _ => false,
            }
        }
        Key::Worktree(target_id, _, _) => {
            if v.aggregate {
                return false;
            }
            matches!(record_worktree_key(v, lookup), Key::Worktree(id, _, _) if id == *target_id)
        }
        Key::Folder(target, _) => {
            if v.aggregate {
                return false;
            }
            match (record_folder_key(v, lookup), target) {
                (Key::Folder(Some((got, _)), _), Some((want, _))) => got == *want,
                (Key::Folder(None, _), None) => true,
                _ => false,
            }
        }
        Key::Session(c, s) => v.client == *c && &v.session == s && !v.aggregate,
        Key::Account(c, p) => v.aggregate && v.client == *c && v.project == *p,
    }
}

fn group_key(group: Group, v: &Record, b: Option<Bucket>, lookup: &WorkspaceLookup) -> Key {
    if v.aggregate
        && (group.time()
            || matches!(
                group,
                Group::Session | Group::Project | Group::Repo | Group::Worktree | Group::Folder
            ))
    {
        return Key::Account(v.client.clone(), v.project.clone());
    }
    match group {
        Group::Agent => Key::Agent(v.client.clone()),
        Group::Provider => Key::Provider(v.provider.clone()),
        Group::Model => Key::Model(v.provider.clone(), v.model.clone()),
        Group::ClientModel => {
            Key::ClientModel(v.client.clone(), v.provider.clone(), v.model.clone())
        }
        Group::Session => Key::Session(v.client.clone(), v.session.clone()),
        Group::Project => Key::Project(v.project.clone()),
        Group::Repo => record_repo_key(v, lookup),
        Group::Worktree => record_worktree_key(v, lookup),
        Group::Folder => record_folder_key(v, lookup),
        _ => match b {
            None => Key::UnknownDate,
            Some(b) => match group {
                Group::Day => Key::Day(b.day),
                Group::Hour => Key::Hour(b.day, b.hour, b.offset),
                Group::Profile => Key::Profile(b.hour),
                Group::Month => Key::Month(b.day.with_day(1).unwrap()),
                Group::Week => {
                    Key::Week(b.day - Days::new(b.day.weekday().num_days_from_monday().into()))
                }
                _ => unreachable!(),
            },
        },
    }
}

fn compare_rows(a: &Row, b: &Row, sort: Sort, asc: bool) -> Ordering {
    fn compare<T: PartialOrd>(a: Option<T>, b: Option<T>, asc: bool) -> Ordering {
        match (a, b) {
            (Some(a), Some(b)) => {
                let cmp = a.partial_cmp(&b).unwrap_or(Ordering::Equal);
                if asc { cmp } else { cmp.reverse() }
            }
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            _ => Ordering::Equal,
        }
    }
    let x = &a.values;
    let y = &b.values;
    match sort {
        Sort::Name => {
            if asc {
                a.key.display_order(&b.key)
            } else {
                b.key.display_order(&a.key)
            }
        }
        Sort::Tokens => compare(x.tokens, y.tokens, asc),
        Sort::Cost => compare(x.cost_usd, y.cost_usd, asc),
        Sort::Messages => compare(x.messages.or(x.requests), y.messages.or(y.requests), asc),
        Sort::Sessions => compare(x.observed_sessions(), y.observed_sessions(), asc),
        Sort::CacheHit => compare(x.cache_hit_rate, y.cache_hit_rate, asc),
    }
    .then_with(|| a.key.cmp(&b.key))
}

mod cache;
mod comparison;
mod export;
mod matrix;
mod series;
pub use export::Export;
pub use matrix::{
    ProviderSlice, SkylineCell, SkylineGrid, SkylineHorizon, WeekdayHourCell, WeekdayHourCellState,
    WeekdayHourGrid, weekday_short_label,
};
pub use series::{CategoryGrid, CategorySeries, Interval, SeriesCell};

/// Scriptable consumer of the same immutable observations as the desktop.
pub fn print_report(mut args: impl Iterator<Item = String>) -> anyhow::Result<()> {
    use anyhow::{Context, bail, ensure};
    use comparison::Mode;
    const HELP: &str = "usage: aitm usage dashboard [--query JSON] [--all] [--refresh [--wait SECONDS]] [--compare-models | --compare-model-components | --compare-model-cache | --compare-sessions | --compare-session-components | --compare-session-cache | --compare-session-averages | --compare-components] [--json]
aitm usage dashboard --clear-history --yes clears this profile's retained Usage dashboard data.
--compare-models ranks provider/model pairs by signed token change.
--compare-sessions ranks sessions for one pair, e.g. --query '{\"models\":[[\"openai\",\"gpt-5\"]]}'.
--compare-session-components ranks fresh input and output token increases separately by session for one pair.
--compare-model-components ranks fresh input and output token increases separately by provider/model.
--compare-model-cache ranks Codex provider/model pairs by change in cache read share.
--compare-session-cache ranks Codex sessions for one pair by change in cache reads / (fresh input + cache reads).
Largest declines first. Measured zeros count. Missing or unverified cache reads leave the share unavailable.
--compare-session-averages compares session counts, mean and median tokens, and largest session share for one pair.
--compare-components compares fresh input and output for one pair with cache and reasoning separate.
Shows the cache read share of input and its percentage-point change for complete Codex records.
Each compares the preceding equal number of local dates. Use a finite period (default:
Week) without a date scope. Filters apply to both periods. Add --json for comparison JSON.";
    let mut args = args.by_ref().peekable();
    if args.peek().is_some_and(|s| s == "--clear-history") {
        args.next();
        ensure!(
            args.next().as_deref() == Some("--yes") && args.next().is_none(),
            "usage: aitm usage dashboard --clear-history --yes"
        );
        crate::ipc::send(crate::ipc::Request::ClearUsageHistory)?;
        println!("Usage history cleared. Recollect to import available local logs again.");
        return Ok(());
    }
    let mut compare = None;
    let mut json = false;
    let mut all = false;
    let mut query = Query::default();
    let mut refresh = false;
    let mut wait = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--query" => {
                query = serde_json::from_str(&args.next().context("missing dashboard query JSON")?)?
            }
            "--all" => {
                all = true;
                query.period = Period::All;
            }
            "--compare-models"
            | "--compare-model-components"
            | "--compare-model-cache"
            | "--compare-sessions"
            | "--compare-session-components"
            | "--compare-session-cache"
            | "--compare-session-averages"
            | "--compare-components" => {
                ensure!(compare.is_none(), "choose only one comparison");
                compare = Some(match arg.as_str() {
                    "--compare-models" => Mode::Models,
                    "--compare-model-components" => Mode::ModelComponents,
                    "--compare-model-cache" => Mode::ModelCache,
                    "--compare-sessions" => Mode::Sessions,
                    "--compare-session-components" => Mode::SessionComponents,
                    "--compare-session-cache" => Mode::SessionCache,
                    "--compare-session-averages" => Mode::SessionAverages,
                    _ => Mode::Components,
                });
            }
            "--json" => json = true,
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            "--refresh" => refresh = true,
            "--wait" => {
                ensure!(wait.is_none(), "--wait can only be specified once");
                let seconds = args
                    .next()
                    .and_then(|value| value.parse::<u64>().ok())
                    .filter(|seconds| (1..=240).contains(seconds))
                    .context("--wait requires a whole number of seconds from 1 to 240")?;
                wait = Some(Duration::from_secs(seconds));
            }
            _ => bail!("{HELP}"),
        }
    }
    ensure!(wait.is_none() || refresh, "--wait requires --refresh");
    if let Period::Custom(start, end) = query.period
        && end < start
    {
        bail!("Custom date range end ({end}) must be on or after start ({start})");
    }
    ensure!(
        !json || compare.is_some(),
        "--json requires --compare-models, --compare-model-components, --compare-model-cache, --compare-sessions, --compare-session-components, --compare-session-cache, --compare-session-averages or --compare-components (ordinary dashboard output is already JSON)"
    );
    if let Some(mode) = compare {
        query.group = match mode {
            Mode::Sessions
            | Mode::SessionComponents
            | Mode::SessionCache
            | Mode::SessionAverages => Group::Session,
            Mode::ModelCache => {
                ensure!(
                    query.clients.is_empty() || query.clients.contains("codex"),
                    "--compare-model-cache requires Codex"
                );
                query.clients = ["codex".into()].into();
                Group::Model
            }
            Mode::Models | Mode::ModelComponents | Mode::Components => Group::Model,
        };
        ensure!(!all, "comparison requires a finite period");
        comparison::validate(&query, mode)?;
    }
    let zone = system_zone().context("local time zone unavailable")?;
    let needs_workspaces = matches!(query.group, Group::Repo | Group::Worktree | Group::Folder)
        || query
            .scope
            .iter()
            .any(|k| matches!(k, Key::Repo(_) | Key::Worktree(..) | Key::Folder(..)));
    // Older collectors ignore the request extension and return ordinary pages.
    let request = (compare.is_none()
        && !needs_workspaces
        && matches!(
            query.group,
            Group::Agent
                | Group::Model
                | Group::Day
                | Group::Hour
                | Group::Week
                | Group::Month
                | Group::Profile
        ))
    .then(|| super::events::ReportRequest {
        query: query.clone(),
        timezone: zone.name().to_owned(),
    });
    let (page, fallback) = match wait {
        Some(wait) => super::events::cli_wait_snapshot(wait, request)?,
        None => super::events::cli_snapshot(refresh, request)?,
    };
    let workspaces = if !fallback && needs_workspaces {
        crate::ipc::send(crate::ipc::Request::WorkspaceCatalog)
            .ok()
            .and_then(|reply| reply.workspace_catalog)
            .map(|catalog| Arc::new(WorkspaceLookup::from_catalog(&catalog)))
            .unwrap_or_default()
    } else {
        Arc::new(WorkspaceLookup::default())
    };
    let today = Utc::now().with_timezone(&zone).date_naive();
    let index = page
        .revision
        .filter(|_| page.report.is_none())
        .map(|_| Index::with_workspaces(page.rows, zone, workspaces));
    if let Some(mode) = compare {
        return comparison::Snapshot {
            status: page.status,
            collected_at_ms: page.revision,
            local_fallback: fallback,
            timezone: zone.name(),
        }
        .print(&query, index.as_ref(), today, mode, json);
    }
    let report = page
        .report
        .or_else(|| index.map(|index| serde_json::json!(index.report(&query, today))));
    println!(
        "{}",
        serde_json::to_string(
            &serde_json::json!({"version":1,"status":page.status,"local_fallback":fallback,"collected_at_ms":page.revision,"timezone":zone.name(),"report":report})
        )?
    );
    Ok(())
}

#[cfg(test)]
mod tests;
