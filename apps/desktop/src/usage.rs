use super::*;
use aitm::{
    session_clusters::{SessionToolRollupsReply, SessionUsageMetrics, usage_session_map},
    usage::{
        Status,
        dashboard::{
            self, Group, Index, Key as Bucket, Metrics, Period, Query, Report, Row, SkylineGrid,
            SkylineHorizon, Sort, WeekdayHourGrid,
        },
        events,
    },
};
use chrono::{Datelike, Days, NaiveDate};
use std::{collections::HashMap, sync::Arc};

mod charts;
mod comparison;
mod legacy;
mod quota_breakdown;
pub(crate) mod split;
mod subscriptions;
mod table;
#[cfg(all(test, debug_assertions))]
mod tests;
mod timeline;
mod toolbar;
mod trend;

#[derive(Copy, Clone, Default, Eq, PartialEq, Debug)]
enum Screen {
    #[default]
    Overview,
    Time,
    Models,
    Agents,
    Projects,
    Activity,
    Subscriptions,
}
impl Screen {
    fn name(self) -> &'static str {
        match self {
            Self::Overview => tr(Msg::UsageScreenOverview),
            Self::Time => tr(Msg::UsageScreenHourlyDailyMonthly),
            Self::Models => tr(Msg::UsageScreenModels),
            Self::Agents => tr(Msg::UsageScreenAgents),
            Self::Projects => tr(Msg::UsageScreenProjectsSessions),
            Self::Subscriptions => tr(Msg::UsageScreenSubscriptions),
            Self::Activity => tr(Msg::UsageScreenActivity),
        }
    }
    fn group(self) -> Group {
        match self {
            Self::Models => Group::Model,
            Self::Agents => Group::Agent,
            Self::Projects => Group::Repo,
            Self::Time => Group::Hour,
            _ => Group::Day,
        }
    }
}
#[derive(Copy, Clone, Default, Eq, PartialEq, Debug)]
pub(super) enum TimeView {
    #[default]
    Trend,
    Heatmap,
    Skyline,
}

#[derive(Default, Clone)]
struct Location {
    screen: Screen,
    query: Query,
    // The offset is a navigation cache. Only the bucket and period identify a row.
    selected: Option<usize>,
    target: Option<(Bucket, Option<Period>)>,
    focus: std::cell::RefCell<BTreeMap<(bool, Bucket), FocusHandle>>,
    page: usize,
    chart_zoom: Option<usize>,
    cost_chart: bool,
    breakdown: bool,
    compare: bool,
    time_view: TimeView,
    report_3d: bool,
    activity_3d: bool,
    projects_3d: bool,
    compact_table: bool,
    table_only: bool,
    series_page: usize,
    quota_provider: Option<aitm::usage::subscriptions::Provider>,
}

impl Location {
    fn clear_target(&mut self) {
        self.selected = None;
        self.target = None;
    }
    fn pin(&mut self, key: Bucket, prior: Option<Period>, index: Option<usize>) {
        self.target = Some((key, prior));
        self.selected = index;
    }
    fn resolve(&mut self, results: &Results) {
        if let Some((key, prior)) = &self.target {
            self.selected = results
                .table_rows()
                .position(|(row, p)| row.key == *key && p == *prior);
            if let Some(i) = self.selected {
                self.page = i / table::PAGE;
            }
        }
    }
    fn focus_for(&self, chart: bool, key: &Bucket, c: &Context<Board>) -> FocusHandle {
        self.focus
            .borrow_mut()
            .entry((chart, key.clone()))
            .or_insert_with(|| c.focus_handle().tab_stop(true))
            .clone()
    }
    fn linked(&self, hover: Option<&Bucket>, w: &Window) -> Option<(Bucket, Option<Period>)> {
        let focused = self
            .focus
            .borrow()
            .iter()
            .find_map(|((_, key), f)| f.is_focused(w).then(|| key.clone()));
        if w.last_input_was_keyboard()
            && let Some(key) = focused.as_ref()
        {
            return Some((key.clone(), None));
        }
        hover
            .cloned()
            .or(focused)
            .map(|k| (k, None))
            .or_else(|| self.target.clone())
    }
}

struct HistoryEntry {
    location: Location,
    detail: Option<Bucket>,
    focus: Option<FocusHandle>,
    return_focus: Option<FocusHandle>,
    rows: Point<Pixels>,
    chart: Point<Pixels>,
    subscriptions: Point<Pixels>,
    quota_selection: Option<subscriptions::Selection>,
    heatmap_metric: crate::charts::heatmap::HeatmapMetric,
    skyline_metric: crate::charts::skyline3d::SkylineMetric,
    horizon: SkylineHorizon,
    camera: crate::charts::projection3d::Camera3D,
    tab_switch: bool,
    reveal_row: Option<usize>,
}

impl HistoryEntry {
    fn target(&self) -> &'static str {
        if self.detail.is_some() {
            tr(Msg::UsageTableSessionDetailLower)
        } else {
            match self.location.screen {
                Screen::Time => match self.location.time_view {
                    TimeView::Trend => toolbar::group_name(self.location.query.group),
                    TimeView::Skyline => crate::charts::copy::view_skyline(),
                    TimeView::Heatmap => crate::charts::copy::view_heatmap(),
                },
                Screen::Projects if !self.location.projects_3d => {
                    toolbar::group_name(self.location.query.group)
                }
                screen => screen.name(),
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct QueryKey {
    query: Query,
    detail: Option<Bucket>,
    revision: i64,
    workspace_revision: u64,
    today: NaiveDate,
    screen: Screen,
    compare: bool,
    time_view: TimeView,
    report_3d: bool,
    activity_3d: bool,
    projects_3d: bool,
    skyline_horizon: SkylineHorizon,
    horizon_page: usize,
}

impl QueryKey {
    fn trend_group(&self, report: &Report) -> Option<Group> {
        if self.report_3d {
            return None;
        }
        match self.screen {
            Screen::Models => Some(Group::Day),
            Screen::Overview if self.query.group == Group::Day => {
                let wide = self
                    .query
                    .period
                    .dates(self.today)
                    .is_some_and(|(a, b)| (b - a).num_days() > 90)
                    || (self.query.period == Period::All
                        && report
                            .first_day
                            .zip(report.last_day)
                            .is_some_and(|(a, b)| (b - a).num_days() >= 90));
                Some(if wide { Group::Week } else { Group::Day })
            }
            Screen::Overview => Some(self.query.group),
            Screen::Time if self.time_view == TimeView::Trend => Some(self.query.group),
            _ => None,
        }
    }

    // A new table query can share the last complete time series. Never carry
    // a plot across different data filters or a date or drill-down boundary.
    fn shares_trend(&self, next: &Self, report: &Report) -> bool {
        let (a, b) = (&self.query, &next.query);
        self.trend_group(report)
            .is_some_and(|group| Some(group) == next.trend_group(report))
            && self.today == next.today
            && self.detail == next.detail
            && a.period == b.period
            && a.scope == b.scope
            && a.models == b.models
            && a.providers == b.providers
            && a.clients == b.clients
    }
}

struct Results {
    key: QueryKey,
    main: Report,
    detail: Option<Report>,
    timeline: Vec<Arc<Row>>,
    chart: Option<timeline::Timeline>,
    projects: Vec<Arc<Row>>,
    comparison: Option<comparison::State>,
    heatmap: Option<WeekdayHourGrid>,
    skyline: Option<SkylineGrid>,
    categories: Option<dashboard::CategoryGrid>,
    usage_sessions: Arc<HashMap<(String, String), SessionUsageMetrics>>,
}

impl Results {
    fn table_rows(&self) -> impl Iterator<Item = (&Row, Option<Period>)> + '_ {
        self.main.rows.iter().map(|row| (row.as_ref(), None)).chain(
            self.comparison
                .as_ref()
                .and_then(comparison::State::report)
                .into_iter()
                .flat_map(|report| {
                    report
                        .prior_only
                        .iter()
                        .map(|row| (row.as_ref(), Some(report.period)))
                }),
        )
    }

    fn table_len(&self) -> usize {
        self.main.rows.len()
            + self
                .comparison
                .as_ref()
                .and_then(comparison::State::report)
                .map_or(0, |report| report.prior_only.len())
    }
}

#[derive(Default)]
pub(super) struct View {
    legacy: legacy::View,
    quota: subscriptions::State,
    show_legacy: bool,
    local: events::Collector,
    fallback: bool,
    location: Location,
    history: Vec<HistoryEntry>,
    pub(crate) detail: Option<Bucket>,
    return_focus: Option<FocusHandle>,
    scroll: ScrollHandle,
    chart_scroll: ScrollHandle,
    pub(crate) split: split::Split,
    sub_scroll: ScrollHandle,
    table_focus: Option<FocusHandle>,
    pending_focus: Option<FocusHandle>,
    pub(super) session_origin: Option<FocusHandle>,
    session_present: std::cell::Cell<bool>,
    chart_focus: std::cell::RefCell<Vec<FocusHandle>>,
    chart_count: std::cell::Cell<usize>,
    chart_hover: Option<Bucket>,
    menu: Option<toolbar::Menu>,
    hint: String,
    status: Option<Status>,
    failure: Option<events::Failure>,
    refresh: bool,
    polled: Option<Instant>,
    scan: Option<Task<()>>,
    workspace_revision: Option<u64>,
    workspace_lookup: Arc<aitm::workspace::WorkspaceLookup>,
    workspace_polled: Option<Instant>,
    workspace_task: Option<Task<()>>,
    index: Option<(i64, Arc<Index>)>,
    // Only the unfiltered 2D week can use this while the full index loads.
    saved_week: Option<(i64, chrono_tz::Tz, NaiveDate, Report)>,
    // A successful check advances the displayed collection time even if
    // the immutable index and every cached report remain valid.
    content_revision: Option<i64>,
    results: Option<Arc<Results>>,
    calculation: Option<Task<()>>,
    pub(crate) heatmap: crate::charts::heatmap::HeatmapState,
    pub(crate) skyline: crate::charts::skyline3d::SkylineState,
    pub(crate) scatter: crate::charts::session_scatter3d::SessionScatterState,
    trend_morph: crate::charts::morph::ParticleMorphEngine<(Group, timeline::Metric)>,
    pub(crate) quota_charts: [crate::charts::quota_trajectory::QuotaChartState; 5],
    tool_rollups: Option<Arc<SessionToolRollupsReply>>,
    tool_rollups_rev: Option<u64>,
    tool_rollups_polled: Option<Instant>,
    tool_rollups_task: Option<Task<()>>,
}

impl View {
    pub(super) fn cancel_resize(&mut self) -> bool {
        self.split.cancel()
    }

    pub(super) fn on_collector_reconnected(&mut self) {
        // Dropping the GPUI tasks prevents replies from the previous daemon
        // from replacing this connection's snapshot or workspace lookup.
        self.scan = None;
        self.workspace_task = None;
        self.tool_rollups_task = None;
        self.polled = None;
        self.workspace_polled = None;
        self.status = None;
        self.failure = None;
        self.tool_rollups_polled = None;
    }

    pub(crate) fn quota_chart_mut(
        &mut self,
        provider: aitm::usage::subscriptions::Provider,
    ) -> &mut crate::charts::quota_trajectory::QuotaChartState {
        match provider {
            aitm::usage::subscriptions::Provider::Codex => &mut self.quota_charts[0],
            aitm::usage::subscriptions::Provider::Claude => &mut self.quota_charts[1],
            aitm::usage::subscriptions::Provider::Antigravity => &mut self.quota_charts[2],
            aitm::usage::subscriptions::Provider::Grok => &mut self.quota_charts[3],
            aitm::usage::subscriptions::Provider::Copilot => &mut self.quota_charts[4],
        }
    }
}

impl Board {
    fn usage_bucket_focus(&self, c: &Context<Self>) -> FocusHandle {
        let i = self.usage.chart_count.get();
        self.usage.chart_count.set(i + 1);
        let mut handles = self.usage.chart_focus.borrow_mut();
        if handles.len() == i {
            handles.push(c.focus_handle().tab_stop(true));
        }
        handles[i].clone()
    }
    pub(super) fn usage_search_changed(&mut self, value: String) {
        if self.usage.location.query.search == value {
            return;
        }
        self.dismiss_usage_dates();
        if !value.trim().is_empty() {
            self.usage.location.compact_table = true;
        }
        if self.usage.location.screen == Screen::Subscriptions {
            self.usage.sub_scroll.set_offset(Point::default());
            self.usage.chart_scroll.set_offset(Point::default());
        }
        self.usage.location.query.search = value;
        self.usage.legacy.page = 0;
        self.usage.scroll.set_offset(Point::default());
        self.usage.location.page = 0;
        self.usage.location.series_page = 0;
        self.usage.location.clear_target();
    }
    fn can_recollect(&self) -> bool {
        self.status.is_none()
            && !self.usage.refresh
            && self.usage.scan.is_none()
            && self.usage.status != Some(Status::Scanning)
    }

    fn poll_dashboard(&mut self, c: &mut Context<Self>) {
        if self.status.is_some() {
            return;
        }
        let v = &mut self.usage;
        let interval = match (v.status, v.failure) {
            (Some(Status::Scanning), _) => 1,
            (_, Some(events::Failure::Connection)) => 3,
            _ => 15,
        };
        if v.scan.is_some()
            || (!v.refresh
                && v.polled
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(interval)))
        {
            return;
        }
        v.polled = Some(Instant::now());
        let force = std::mem::take(&mut v.refresh);
        let known = v
            .index
            .as_ref()
            .map(|(r, i)| (v.content_revision.unwrap_or(*r), i.timezone));
        let want_week = v.index.is_none()
            && v.saved_week.is_none()
            && !force
            && v.location.screen == Screen::Overview
            && !v.location.report_3d
            && v.location.query == Query::default()
            && v.detail.is_none();
        let local = v.local.clone();
        let lookup = v.workspace_lookup.clone();
        v.scan = Some(c.spawn(async move |this, c| {
            let res = c
                .background_executor()
                .spawn(async move {
                    let zone = dashboard::system_zone()
                        .ok_or_else(|| anyhow::anyhow!(tr(Msg::UsageErrorUnavailableTimezone)))?;
                    let known = known.filter(|(_, z)| *z == zone).map(|(r, _)| r);
                    let day = usage_now().with_timezone(&zone).date_naive();
                    let (page, fallback, saved) = events::read_snapshot(
                        known,
                        force,
                        &local,
                        want_week.then_some((zone, day)),
                    )?;
                    let saved = page
                        .revision
                        .zip(saved)
                        .map(|(rev, report)| (rev, zone, day, report));
                    let content = page.content_revision.or(page.revision);
                    let index = content
                        .filter(|revision| saved.is_none() && Some(*revision) != known)
                        .map(|_| Arc::new(Index::with_workspaces(page.rows, zone, lookup)));
                    Ok::<_, anyhow::Error>((
                        page.status,
                        page.failure,
                        page.cleared,
                        fallback,
                        page.revision,
                        content,
                        index,
                        saved,
                    ))
                })
                .await;
            let _ = this.update(c, |b, c| {
                b.usage.scan = None;
                match res {
                    Ok((status, failure, cleared, fallback, revision, content, new, saved)) => {
                        let old = b
                            .usage
                            .index
                            .as_ref()
                            .map(|v| v.0)
                            .or_else(|| b.usage.saved_week.as_ref().map(|v| v.0));
                        if revision.zip(old).is_some_and(|(rev, old)| rev < old) {
                            return;
                        }
                        b.usage.status = Some(status);
                        b.usage.failure = failure;
                        b.usage.fallback = fallback;
                        if let Some(saved) = saved {
                            b.usage.saved_week = Some(saved);
                            b.usage.polled = None;
                            c.notify();
                            return;
                        }
                        if cleared || status == Status::Disabled {
                            b.usage.saved_week = None;
                            b.usage.calculation = None;
                            b.usage.results = None;
                        }
                        if status == Status::Disabled {
                            b.usage.index = None;
                            b.usage.content_revision = None;
                        } else if let Some(rev) = revision {
                            if let Some(index) = new {
                                b.usage.saved_week = None;
                                // Catalog changes can arrive while pages are in flight.
                                let lookup = &b.usage.workspace_lookup;
                                let bound = if Arc::ptr_eq(index.workspaces(), lookup) {
                                    index
                                } else {
                                    Arc::new(index.with_workspace_lookup(lookup.clone()))
                                };
                                b.usage.index = Some((rev, bound));
                                b.usage.content_revision = content;
                                b.usage.workspace_polled = None;
                            } else if let Some((at, _)) = &mut b.usage.index {
                                *at = rev;
                            }
                        }
                    }
                    Err(_) if b.status.is_none() => {
                        b.usage.status = Some(Status::Failed);
                        b.usage.failure = Some(events::Failure::Connection);
                    }
                    Err(_) => {}
                }
                c.notify();
            });
        }));
    }

    fn poll_workspace_catalog(&mut self, c: &mut Context<Self>) {
        if self.status.is_some() {
            return;
        }
        let v = &mut self.usage;
        if v.workspace_task.is_some()
            || v.workspace_polled
                .is_some_and(|t| t.elapsed() < Duration::from_secs(15))
        {
            return;
        }
        v.workspace_polled = Some(Instant::now());
        v.workspace_task = Some(c.spawn(async move |this, c| {
            let res = c
                .background_executor()
                .spawn(async move {
                    let reply = send(Request::WorkspaceCatalog)?;
                    Ok::<_, anyhow::Error>(reply.workspace_catalog)
                })
                .await;
            let _ = this.update(c, |b, c| {
                b.usage.workspace_task = None;
                if let Ok(Some(catalog)) = res
                    && b.usage.workspace_revision != Some(catalog.revision)
                {
                    let rev = catalog.revision;
                    let lookup = Arc::new(aitm::workspace::WorkspaceLookup::from_catalog(&catalog));
                    b.usage.workspace_revision = Some(rev);
                    b.usage.workspace_lookup = lookup.clone();
                    if let Some((idx_rev, idx)) = &b.usage.index {
                        b.usage.index =
                            Some((*idx_rev, Arc::new(idx.with_workspace_lookup(lookup))));
                        // The lookup revision already invalidates the report key.
                    }
                    c.notify();
                }
            });
        }));
    }

    fn usage_query_key(&self, c: &Context<Self>) -> Option<QueryKey> {
        let mut query = self.usage.location.query.clone();
        query.search = self.usage_search.read(c).value().trim().to_owned();
        let (revision, today) = if let Some((revision, index)) = &self.usage.index {
            (
                revision,
                usage_now().with_timezone(&index.timezone).date_naive(),
            )
        } else {
            let (revision, zone, day, _) = self.usage.saved_week.as_ref()?;
            if self.usage.location.screen != Screen::Overview
                || self.usage.location.report_3d
                || self.usage.detail.is_some()
                || query != Query::default()
                || *day != usage_now().with_timezone(zone).date_naive()
            {
                return None;
            }
            (revision, *day)
        };
        if self.usage.location.screen == Screen::Activity {
            let (year_start, end) = Period::Year.dates(today)?;
            let (start, last) = query.period.dates(today).unwrap_or((year_start, end));
            query.period = Period::Custom(start.max(year_start), last.min(end));
        }
        Some(QueryKey {
            query,
            detail: self.usage.detail.clone(),
            revision: self.usage.content_revision.unwrap_or(*revision),
            workspace_revision: self.usage.workspace_revision.unwrap_or(0),
            today,
            screen: self.usage.location.screen,
            compare: self.usage.location.screen == Screen::Models && self.usage.location.compare,
            time_view: self.usage.location.time_view,
            activity_3d: self.usage.location.activity_3d,
            report_3d: self.usage.location.report_3d,
            projects_3d: self.usage.location.projects_3d,
            skyline_horizon: self.usage.skyline.horizon,
            horizon_page: if matches!(
                self.usage.location.screen,
                Screen::Overview | Screen::Time | Screen::Activity
            ) {
                self.usage.location.series_page
            } else {
                0
            },
        })
    }

    fn poll_session_tool_rollups(&mut self, c: &mut Context<Self>) {
        if self.status.is_some() || self.usage.tool_rollups_task.is_some() {
            return;
        }
        let rev_matches = self.tool_calls_revision.is_some()
            && self.usage.tool_rollups_rev == self.tool_calls_revision;
        let recently_polled = self
            .usage
            .tool_rollups_polled
            .is_some_and(|t| t.elapsed() < Duration::from_secs(15));
        if rev_matches || (self.usage.tool_rollups.is_some() && recently_polled) {
            return;
        }
        self.usage.tool_rollups_polled = Some(Instant::now());
        self.usage.tool_rollups_task = Some(c.spawn(async move |this, c| {
            let res = c
                .background_executor()
                .spawn(async move {
                    send(Request::SessionToolRollups).map(|reply| reply.session_tool_rollups)
                })
                .await;
            let _ = this.update(c, |b, c| {
                b.usage.tool_rollups_task = None;
                if let Ok(Some(rollups)) = res {
                    b.usage.tool_rollups_rev = Some(rollups.revision);
                    b.usage.tool_rollups = Some(Arc::new(rollups));
                    c.notify();
                }
            });
        }));
    }
    fn update_usage_report(&mut self, c: &mut Context<Self>) -> Option<Arc<Results>> {
        let key = self.usage_query_key(c)?;
        if let Some(r) = &self.usage.results
            && r.key == key
        {
            return Some(r.clone());
        }
        let prior = self
            .usage
            .results
            .as_ref()
            .filter(|r| {
                (r.chart.is_some() && r.key.shares_trend(&key, &r.main))
                    || r.key.revision == key.revision
                        && r.key.screen == key.screen
                        && r.key.today == key.today
                        && r.key.query == key.query
                        && r.key.compare == key.compare
                        && r.key.time_view == key.time_view
                        && r.key.activity_3d == key.activity_3d
                        && r.key.report_3d == key.report_3d
                        && r.key.projects_3d == key.projects_3d
                        && r.key.skyline_horizon == key.skyline_horizon
                        && r.key.horizon_page == key.horizon_page
            })
            .cloned();
        if self.usage.calculation.is_none() {
            let (index, saved) = match &self.usage.index {
                Some((_, index)) => (index.clone(), None),
                None => {
                    let (_, zone, _, report) = self.usage.saved_week.as_ref()?;
                    (Arc::new(Index::new(vec![], *zone)), Some(report.clone()))
                }
            };
            self.usage.calculation = Some(c.spawn(async move |this, c| {
                let results = c
                    .background_executor()
                    .spawn(async move {
                        let main = saved.unwrap_or_else(|| index.report(&key.query, key.today));
                        let comparison = key
                            .compare
                            .then(|| comparison::State::calculate(&index, &key, &main));
                        let mut trend = key.query.clone();
                        trend.search.clear();
                        if let Some(group) = key.trend_group(&main) {
                            trend.group = group;
                        }
                        let timeline = if !key.report_3d
                            && matches!(
                                key.screen,
                                Screen::Overview | Screen::Time | Screen::Activity | Screen::Models
                            ) {
                            let mut rows = if trend == key.query {
                                main.rows.to_vec()
                            } else {
                                index.report(&trend, key.today).rows.to_vec()
                            };
                            rows.retain(|r| {
                                matches!(
                                    r.key,
                                    Bucket::Day(_)
                                        | Bucket::Month(_)
                                        | Bucket::Week(_)
                                        | Bucket::Hour(..)
                                        | Bucket::Profile(_)
                                )
                            });
                            rows.sort_unstable_by(|a, b| a.key.display_order(&b.key));
                            rows
                        } else {
                            vec![]
                        };
                        let chart = (!key.report_3d
                            && matches!(
                                key.screen,
                                Screen::Overview | Screen::Time | Screen::Models
                            ))
                        .then(|| {
                            timeline::Timeline::new(
                                &timeline,
                                trend.group,
                                trend.period.dates(key.today).or_else(|| {
                                    (trend.group == Group::Week)
                                        .then(|| main.first_day.zip(main.last_day))
                                        .flatten()
                                }),
                                index.timezone,
                            )
                        })
                        .flatten();
                        let detail = key.detail.as_ref().map(|session| {
                            let mut q = key.query.clone();
                            q.search.clear();
                            q.scope.push(session.clone());
                            q.group = Group::ClientModel;
                            index.report(&q, key.today)
                        });
                        let projects = key
                            .detail
                            .as_ref()
                            .map(|session| {
                                let mut q = key.query.clone();
                                q.search.clear();
                                q.scope.push(session.clone());
                                q.group = Group::Folder;
                                index.report(&q, key.today).rows.to_vec()
                            })
                            .unwrap_or_default();
                        let heatmap = (key.screen == Screen::Time
                            && key.time_view == TimeView::Heatmap)
                            .then(|| index.weekday_hour_matrix(&key.query, key.today));
                        let skyline = ((key.screen == Screen::Time
                            && key.time_view == TimeView::Skyline)
                            || (key.screen == Screen::Activity && key.activity_3d)
                            || (key.screen == Screen::Overview && key.report_3d))
                            .then(|| {
                                index.skyline_page(
                                    &key.query,
                                    key.today,
                                    key.skyline_horizon,
                                    key.horizon_page,
                                )
                            });
                        let categories = (key.screen == Screen::Agents
                            || key.report_3d && key.screen == Screen::Models)
                            .then(|| index.category_grid(&key.query, key.today, &main));
                        let usage_sessions = if key.screen == Screen::Projects && key.projects_3d {
                            Arc::new(usage_session_map(&index, &key.query, key.today))
                        } else {
                            Arc::new(HashMap::new())
                        };
                        Arc::new(Results {
                            key,
                            main,
                            detail,
                            timeline,
                            chart,
                            projects,
                            comparison,
                            heatmap,
                            skyline,
                            categories,
                            usage_sessions,
                        })
                    })
                    .await;
                let _ = this.update(c, |b, c| {
                    b.usage.calculation = None;
                    if b.usage_query_key(c).as_ref() == Some(&results.key) {
                        b.usage.location.resolve(&results);
                        b.usage.results = Some(results);
                    }
                    c.notify();
                });
            }));
        }
        prior
    }

    fn save_usage_location(&mut self, tab_switch: bool, w: &Window, c: &Context<Self>) {
        self.usage.location.query.search = self.usage_search.read(c).value().to_string();
        let v = &mut self.usage;
        v.history.push(HistoryEntry {
            location: v.location.clone(),
            detail: v.detail.take(),
            return_focus: v.return_focus.take(),
            focus: w.focused(c),
            rows: v.scroll.offset(),
            chart: v.chart_scroll.offset(),
            subscriptions: v.sub_scroll.offset(),
            quota_selection: (v.location.screen == Screen::Subscriptions)
                .then(|| v.quota.selection()),
            heatmap_metric: v.heatmap.metric,
            skyline_metric: v.skyline.metric,
            horizon: v.skyline.horizon,
            camera: v.skyline.camera.clone(),
            tab_switch,
            reveal_row: None,
        });
    }

    fn restore_usage_location(
        &mut self,
        entry: HistoryEntry,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let v = &mut self.usage;
        v.location = entry.location;
        v.detail = entry.detail;
        v.return_focus = entry.return_focus;
        v.scroll.set_offset(entry.rows);
        if let Some(index) = entry.reveal_row {
            v.scroll.scroll_to_item(index % table::PAGE);
        }
        v.chart_scroll.set_offset(entry.chart);
        v.sub_scroll.set_offset(entry.subscriptions);
        if let Some(saved) = entry.quota_selection {
            v.quota.restore(saved);
        }
        v.heatmap.metric = entry.heatmap_metric;
        v.skyline.metric = entry.skyline_metric;
        v.skyline.horizon = entry.horizon;
        v.skyline.camera = entry.camera;
        v.skyline.hovered = None;
        v.heatmap.hovered = None;
        v.chart_hover = None;
        self.usage_search
            .update(c, |s, c| s.set_value(v.location.query.search.clone(), w, c));
        // A report change temporarily unmounts its rows while the query runs.
        // Keep Esc routed to the board, then return to the same data point.
        v.pending_focus = None;
        self.root.focus(w, c);
        if let Some(handle) = entry.focus {
            if v.location.focus.borrow().values().any(|h| h == &handle) {
                v.pending_focus = Some(handle);
            } else {
                self.restore_usage_control(handle, w);
            }
        }
    }

    pub(super) fn restore_usage_control(&self, handle: FocusHandle, w: &mut Window) {
        let root = self.root.clone();
        w.on_next_frame(move |w, c| {
            if root.is_focused(w) && handle.is_rendered(w) {
                handle.focus(w, c);
            }
        });
    }

    fn set_usage_group(&mut self, group: Group) {
        let v = &mut self.usage.location;
        v.table_only = false;
        v.query.group = group;
        v.query.sort = if group.time() {
            Sort::Name
        } else {
            Sort::Tokens
        };
        v.query.ascending = group == Group::Profile;
        v.page = 0;
        v.series_page = 0;
        v.clear_target();
        v.focus.get_mut().clear();
        v.chart_zoom = None;
        self.usage.chart_hover = None;
        self.usage.chart_scroll.set_offset(Point::default());
        self.usage.scroll.set_offset(Point::default());
    }
    fn usage_screen(&mut self, screen: Screen, w: &mut Window, c: &mut Context<Self>) {
        self.usage.menu = None;
        if screen == self.usage.location.screen {
            return;
        }
        if self.usage.location.screen == Screen::Subscriptions {
            self.stop_usage_subscriptions();
        }
        // Retracing tabs restores the original page instead of making A → B → A
        // into a loop. Never skip across an actual drill-down.
        if let Some(index) = self
            .usage
            .history
            .iter()
            .enumerate()
            .rev()
            .take_while(|(_, entry)| entry.tab_switch)
            .find_map(|(i, entry)| (entry.location.screen == screen).then_some(i))
        {
            self.usage.history.truncate(index + 1);
            let entry = self.usage.history.pop().unwrap();
            self.restore_usage_location(entry, w, c);
            return;
        }
        self.save_usage_location(true, w, c);
        self.usage.location.screen = screen;
        self.usage.location.report_3d = false;
        self.usage.location.compact_table = false;
        if screen == Screen::Activity {
            self.usage.location.query.period = Period::Year;
        }
        self.set_usage_group(screen.group());
        self.usage_search.update(c, |s, c| s.set_value("", w, c));
    }
    pub(crate) fn open_usage_bucket(&mut self, key: Bucket, w: &mut Window, c: &mut Context<Self>) {
        self.usage.menu = None;
        if matches!(key, Bucket::Session(..) | Bucket::Account(..)) {
            self.detail = false;
            self.usage.return_focus = w.focused(c);
            self.usage.detail = Some(key);
            self.root.focus(w, c);
            return;
        }
        self.save_usage_location(false, w, c);
        let (screen, group) = match &key {
            Bucket::Week(_) | Bucket::Month(_) => (Screen::Time, Group::Day),
            Bucket::Day(_) => (Screen::Time, Group::Hour),
            Bucket::Hour(..) | Bucket::Profile(_) | Bucket::WeekdayHour(..) => {
                (Screen::Models, Group::ClientModel)
            }
            Bucket::Repo(Some((id, _)))
                if id != aitm::usage::quota_attribution::NON_GIT_REPO_ID =>
            {
                (Screen::Projects, Group::Worktree)
            }
            Bucket::Repo(Some(_)) => (Screen::Projects, Group::Folder),
            _ => (Screen::Projects, Group::Session),
        };
        if let Bucket::Day(d) = key {
            self.usage.location.query.period = Period::Custom(d, d);
        }
        if let Bucket::Week(d) = key {
            let last = d + Days::new(6);
            let (start, end) = self
                .usage
                .location
                .query
                .period
                .dates(usage_now().with_timezone(&chrono::Local).date_naive())
                .unwrap_or((d, last));
            self.usage.location.query.period = Period::Custom(d.max(start), last.min(end));
        }
        self.usage.location.query.scope.push(key);
        self.usage.location.screen = screen;
        self.usage.location.report_3d = false;
        self.usage.location.compact_table = true;
        self.usage.location.projects_3d = false;
        self.set_usage_group(group);
        self.usage_search.update(c, |s, c| s.set_value("", w, c));
        self.root.focus(w, c);
    }
    pub(crate) fn open_skyline_hour(
        &mut self,
        day: NaiveDate,
        hour: u8,
        offset: i32,
        repeated: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        // The plot merges repeated fall-back hours. Never drop the second
        // offset when opening the combined cell.
        if repeated {
            self.open_usage_bucket(Bucket::Profile(hour), w, c);
            self.usage.location.query.period = Period::Custom(day, day);
        } else {
            self.open_usage_bucket(Bucket::Hour(day, hour, offset), w, c);
        }
    }

    pub(crate) fn usage_plot_page(&mut self, page: usize) {
        self.usage.location.series_page = page;
        self.usage.skyline.hovered = None;
    }

    pub(crate) fn reveal_category(&mut self, index: usize, w: &mut Window, c: &mut Context<Self>) {
        self.usage.location.page = index / table::PAGE;
        if let Some(row) = self
            .usage
            .results
            .as_ref()
            .and_then(|r| r.main.rows.get(index))
        {
            self.usage.location.pin(row.key.clone(), None, Some(index));
        }
        self.usage.location.compact_table = true;
        self.usage.scroll.scroll_to_item(index % table::PAGE);
        self.usage
            .table_focus
            .as_ref()
            .unwrap_or(&self.root)
            .focus(w, c);
    }

    pub(crate) fn open_category_interval(
        &mut self,
        row: usize,
        interval: dashboard::Interval,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let Some(key) = self
            .usage
            .results
            .as_ref()
            .and_then(|r| r.main.rows.get(row))
            .map(|r| r.key.clone())
        else {
            return;
        };
        self.usage.location.pin(key.clone(), None, Some(row));
        self.usage.location.page = row / table::PAGE;
        self.open_usage_bucket(key, w, c);
        if let Some(entry) = self.usage.history.last_mut() {
            entry.reveal_row = Some(row);
        }
        let q = &mut self.usage.location.query;
        q.period = Period::Custom(interval.start, interval.end);
        if let Some(hour) = interval.hour {
            q.scope.push(Bucket::Profile(hour));
        }
    }

    fn back_usage(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.usage.menu.take().is_some() {
            self.root.focus(w, c);
            return;
        }
        if self.usage.detail.take().is_some() {
            self.usage
                .return_focus
                .take()
                .unwrap_or_else(|| self.root.clone())
                .focus(w, c);
        } else if let Some(entry) = self.usage.history.pop() {
            if self.usage.location.screen == Screen::Subscriptions {
                self.stop_usage_subscriptions();
            }
            self.restore_usage_location(entry, w, c);
        }
    }
    fn open_usage_table_row(
        &mut self,
        key: Bucket,
        period: Option<Period>,
        trend: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let index = self.usage.results.as_ref().and_then(|r| {
            r.table_rows()
                .position(|(item, p)| item.key == key && p == period)
        });
        self.usage.location.pin(key.clone(), period, index);
        if trend {
            self.save_usage_location(false, w, c);
            self.usage.location.query.scope.push(key);
            self.usage.location.screen = Screen::Time;
            self.usage.location.report_3d = false;
            self.usage.location.time_view = TimeView::Trend;
            self.usage.location.compact_table = false;
            self.set_usage_group(Group::Day);
            self.usage_search.update(c, |s, c| s.set_value("", w, c));
        } else {
            self.open_usage_bucket(key, w, c);
        }
        if let Some(period) = period {
            self.usage.location.query.period = period;
        }
    }
    pub(super) fn dismiss_usage_dates(&mut self) {
        if matches!(self.usage.menu, Some(toolbar::Menu::Dates(_))) {
            self.usage.menu = None;
        }
    }
    fn usage_period(&mut self, period: Period) {
        self.usage.location.query.period = period;
        self.usage.location.query.scope.retain(|key| {
            !matches!(
                key,
                Bucket::Day(_)
                    | Bucket::Week(_)
                    | Bucket::Hour(..)
                    | Bucket::Profile(_)
                    | Bucket::WeekdayHour(..)
                    | Bucket::Month(_)
                    | Bucket::UnknownDate
            )
        });
        self.usage.location.page = 0;
        self.usage.location.series_page = 0;
        self.usage.location.chart_zoom = None;
        self.usage.chart_hover = None;
        self.usage.chart_scroll.set_offset(Point::default());
        self.usage.scroll.set_offset(Point::default());
        self.usage.location.clear_target();
        self.usage.menu = None;
        self.usage.detail = None;
        self.usage.hint.clear();
    }

    fn toggle_usage_comparison(&mut self) {
        self.usage.location.compare ^= true;
        self.usage.location.compact_table = self.usage.location.compare;
        self.usage.location.page = 0;
        self.usage.location.series_page = 0;
        self.usage.location.clear_target();
        self.usage.scroll.set_offset(Point::default());
    }

    pub(super) fn usage_key(
        &mut self,
        e: &KeyDownEvent,
        search: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> bool {
        // Close the session inspector before consuming subscription history.
        if self.usage.show_legacy || (self.detail && e.keystroke.key == "escape") {
            return false;
        }
        let k = e.keystroke.key.as_str();
        if !search
            && !e.keystroke.modifiers.platform
            && !e.keystroke.modifiers.alt
            && !e.keystroke.modifiers.control
            && self.usage.split.key(k, w)
        {
            c.stop_propagation();
            return true;
        }
        if self.usage.location.screen == Screen::Subscriptions {
            if e.keystroke.key == "escape" && !search {
                self.back_usage(w, c);
                return true;
            }
            if e.keystroke.key == "tab"
                && !e.keystroke.modifiers.platform
                && !e.keystroke.modifiers.control
                && !e.keystroke.modifiers.alt
            {
                if e.keystroke.modifiers.shift {
                    w.focus_prev(c);
                } else {
                    w.focus_next(c);
                }
                c.stop_propagation();
                return true;
            }
            return false;
        }
        let editing_dates = matches!(self.usage.menu, Some(toolbar::Menu::Dates(_)));
        if k == "escape" && (!search || editing_dates || self.usage.detail.is_some()) {
            self.back_usage(w, c);
            return true;
        }
        if e.keystroke.modifiers.platform
            || e.keystroke.modifiers.control
            || e.keystroke.modifiers.alt
        {
            return false;
        }
        if k == "tab" && !editing_dates {
            if e.keystroke.modifiers.shift {
                w.focus_prev(c);
            } else {
                w.focus_next(c);
            }
            c.stop_propagation();
            return true;
        }
        if editing_dates {
            return false;
        }
        if !search && k == "t" {
            self.usage_period(Period::Today);
            return true;
        }
        if self.usage.detail.is_some() || self.usage.menu.is_some() {
            return false;
        }
        if self.usage.location.screen == Screen::Models
            && !search
            && k == "c"
            && !e.keystroke.modifiers.shift
        {
            if !e.is_held {
                self.toggle_usage_comparison();
            }
            return true;
        }
        if !search && matches!(k, "left" | "right" | "up" | "down") {
            let handles = self.usage.chart_focus.borrow();
            let n = self.usage.chart_count.get();
            if let Some(i) = handles[..n].iter().position(|h| h.is_focused(w)) {
                let step = if self.usage.location.screen == Screen::Activity
                    && matches!(k, "left" | "right")
                {
                    7
                } else {
                    1
                };
                let next = if matches!(k, "left" | "up") {
                    i.saturating_sub(step)
                } else {
                    (i + step).min(n - 1)
                };
                handles[next].focus(w, c);
                return true;
            }
        }
        if !matches!(k, "down" | "up" | "enter") || (search && k != "down") {
            return false;
        }
        let Some(results) = self
            .usage
            .results
            .clone()
            .filter(|r| Some(&r.key) == self.usage_query_key(c).as_ref())
        else {
            return false;
        };
        let count = results.table_len();
        if count == 0 || (results.key.screen == Screen::Projects && results.key.projects_3d) {
            return false;
        }
        let loc = &mut self.usage.location;
        if k == "enter" {
            if results.paired()
                && !results.split(w.viewport_size().width.into())
                && !loc.compact_table
            {
                return false;
            }
            // A row can have focus without being selected (e.g. after Tab).
            // Resolve its key instead of drilling into a stale visual index.
            let focused_row = loc
                .focus
                .borrow()
                .iter()
                .find_map(|((chart, key), handle)| {
                    (!chart && handle.is_focused(w)).then(|| key.clone())
                });
            let target = if let Some(key) = focused_row {
                results.table_rows().position(|(row, _)| row.key == key)
            } else if self.root.is_focused(w) {
                loc.selected
            } else {
                return false;
            };
            let Some(i) = target else {
                return false;
            };
            if let Some((row, period)) = results.table_rows().nth(i) {
                self.open_usage_table_row(row.key.clone(), period, false, w, c);
            }
        } else {
            let max = count - 1;
            let page_start = loc.page.min(max / table::PAGE) * table::PAGE;
            let focused = loc
                .focus
                .borrow()
                .iter()
                .find_map(|((chart, key), handle)| {
                    (!chart && handle.is_focused(w))
                        .then(|| results.table_rows().position(|(row, _)| row.key == *key))
                        .flatten()
                });
            let idx = focused.or(loc.selected).map_or(page_start, |i| {
                if k == "down" {
                    i.saturating_add(1).min(max)
                } else {
                    i.saturating_sub(1)
                }
            });
            loc.compact_table = true;
            if let Some((row, prior)) = results.table_rows().nth(idx) {
                loc.pin(row.key.clone(), prior, Some(idx));
            }
            loc.page = idx / table::PAGE;
            if let Some((key, _)) = loc.target.as_ref() {
                loc.focus_for(false, key, c).focus(w, c);
            }
            self.usage.scroll.scroll_to_item(idx % table::PAGE);
        }
        true
    }

    pub(super) fn usage_page(
        &mut self,
        width: f32,
        compact: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Div {
        self.usage.chart_count.set(0);
        if self.usage.show_legacy || self.usage.detail.is_some() && compact {
            self.usage.split.hide();
        }
        if self.usage.show_legacy {
            let body = self.legacy_usage_page(width, compact, c);
            return col()
                .flex_1()
                .child(button(
                    "usage-modern",
                    tr(Msg::UsageBackToDashboard),
                    false,
                    c,
                    |b, _, _| b.usage.show_legacy = false,
                ))
                .child(body);
        }
        self.poll_dashboard(c);
        self.poll_workspace_catalog(c);
        if self.usage.location.screen == Screen::Subscriptions {
            self.usage.session_present.set(false);
            let pane = self.subscriptions(width, w, c);
            // Compact mode unmounts the list until this frame. Only focus a
            // session still linked to this provider, account and window.
            if !self.detail
                && let Some(origin) = self.usage.session_origin.take()
                && self.usage.session_present.get()
                && self.root.is_focused(w)
            {
                origin.focus(w, c);
            }
            return pane;
        }
        if self.usage.location.screen == Screen::Projects && self.usage.location.projects_3d {
            self.poll_session_tool_rollups(c);
        }
        let results = self.update_usage_report(c);
        let detail = self.usage.detail.is_some();
        let mut layout = row().gap_0().items_stretch().flex_1().min_w_0().min_h_0();
        if !detail || !compact {
            let remaining = width
                - if detail {
                    detail_sidebar_width(width)
                } else {
                    0.
                };
            let split = results.as_ref().is_some_and(|r| r.split(remaining))
                && !(remaining < split::MIN_WIDTH && self.usage.location.table_only);
            if !split {
                self.usage.split.hide();
            }
            let mut panel = col()
                .flex_1()
                .min_h_0()
                .bg(rgb(BG))
                .child(self.usage_header(split, c))
                .child(self.usage_controls(split, c))
                .child(line());
            if let Some((message, color)) = self.usage_status() {
                panel = panel.child(
                    row()
                        .px(px(14.))
                        .py(px(5.))
                        .gap(px(12.))
                        .child(
                            txt(message, 12., color)
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal(),
                        )
                        .when(
                            self.usage.status == Some(Status::Failed) && self.can_recollect(),
                            |r| {
                                r.child(toolbar::compact_button(
                                    "usage-retry",
                                    tr(Msg::CommonRetry),
                                    false,
                                    c,
                                    |b, _, _| {
                                        if b.can_recollect() {
                                            b.usage.refresh = true;
                                        }
                                    },
                                ))
                            },
                        )
                        .when(
                            (self.usage.fallback || self.usage.status == Some(Status::Unavailable))
                                && aitm::usage::legacy_helper_available(),
                            |r| {
                                r.child(button(
                                    "usage-legacy",
                                    tr(Msg::UsageLegacyReport),
                                    false,
                                    c,
                                    |b, _, _| {
                                        b.dismiss_usage_dates();
                                        b.usage.show_legacy = true;
                                    },
                                ))
                            },
                        ),
                );
            }
            if let Some(results) = &results {
                self.usage
                    .table_focus
                    .get_or_insert_with(|| c.focus_handle().tab_stop(true));
                panel = panel.child(self.usage_body(results, remaining, w, c));
                if self.usage.calculation.is_none()
                    && let Some(handle) = self.usage.pending_focus.take()
                    && self.root.is_focused(w)
                    && let Some(index) = self.usage.location.selected
                {
                    // Resolve the stable bucket against the fresh sort before scrolling.
                    // GPUI's nearest strategy leaves already visible rows in place.
                    self.usage.scroll.scroll_to_item(index % table::PAGE);
                    handle.focus(w, c);
                }
            } else if self.usage.location.screen == Screen::Projects
                && self.usage.location.projects_3d
            {
                // Render Session 3D Cluster immediately from live SQLite sessions + tool_calls
                // even before the offline Tokscale usage scan finishes!
                let body = self.usage_scatter_only(remaining, w, c);
                panel = panel.child(
                    div()
                        .id("usage-content")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.usage.scroll)
                        .child(body),
                );
            } else if self.usage.calculation.is_some() {
                panel = panel.child(
                    txt(tr(Msg::UsageCalculating), 12., SUB)
                        .px(px(14.))
                        .py(px(9.)),
                );
            }
            layout = layout.child(panel);
        }
        if let Some(key) = self.usage.detail.as_ref() {
            let detail = self.usage_detail_view(
                key,
                results
                    .as_deref()
                    .filter(|r| r.key.detail.as_ref() == Some(key)),
                c,
            );
            layout = layout.child(if compact {
                detail.flex_1()
            } else {
                detail
                    .w(px(detail_sidebar_width(width)))
                    .flex_none()
                    .border_l_1()
                    .border_color(rgb(LINE))
            });
        }
        layout
    }

    fn usage_status(&self) -> Option<(&'static str, u32)> {
        if self.status.is_some() {
            return Some((
                if self.usage.index.is_some() || self.usage.saved_week.is_some() {
                    tr(Msg::UsageShowingLastReport)
                } else {
                    tr(Msg::UsageNoReportYet)
                },
                AMBER,
            ));
        }
        Some(match self.usage.status {
            Some(Status::Disabled) => (tr(Msg::UsageLocalDisabled), SUB),
            Some(Status::Unavailable) => (tr(Msg::UsageInstallHelper), AMBER),
            Some(Status::Failed) => {
                use events::Failure;
                (
                    tr(match self.usage.failure {
                        Some(Failure::Limit) => Msg::UsageScanLimit,
                        Some(Failure::Timeout) => Msg::UsageScanTimeout,
                        Some(Failure::Storage) => Msg::UsageScanStorage,
                        Some(Failure::Invalid) => Msg::UsageScanInvalid,
                        Some(Failure::Empty) => Msg::UsageScanEmpty,
                        Some(Failure::Connection) => Msg::UsageScanConnection,
                        Some(Failure::Helper) | None => Msg::UsageCollectionFailed,
                    }),
                    AMBER,
                )
            }
            _ if self.usage.saved_week.is_some() => (tr(Msg::UsageScanUpdating), SUB),
            Some(Status::Scanning) | None if self.usage.index.is_some() => {
                (tr(Msg::UsageScanUpdating), SUB)
            }
            Some(Status::Scanning) | None => (tr(Msg::UsageReadingHistory), SUB),
            Some(Status::Ready) if self.usage.fallback => (tr(Msg::UsageOlderDaemonHelper), SUB),
            _ => return None,
        })
    }
}
