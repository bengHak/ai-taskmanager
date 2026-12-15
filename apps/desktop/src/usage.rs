use super::*;
use aitm::usage::{
    Status,
    dashboard::{self, Group, Index, Key as Bucket, Metrics, Period, Query, Report, Row, Sort},
    events,
};
use chrono::{Datelike, Days, NaiveDate};
use std::sync::Arc;

mod charts;
mod comparison;
mod legacy;
mod subscriptions;
mod table;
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
            Self::Overview => t("개요", "Overview"),
            Self::Time => t("시간·일·월", "Hourly / Daily / Monthly"),
            Self::Models => t("모델", "Models"),
            Self::Agents => t("에이전트", "Agents"),
            Self::Projects => t("프로젝트·세션", "Projects & Sessions"),
            Self::Subscriptions => t("구독", "Subscriptions"),
            Self::Activity => t("활동", "Activity"),
        }
    }
    fn group(self) -> Group {
        match self {
            Self::Models => Group::Model,
            Self::Agents => Group::Agent,
            Self::Projects => Group::Project,
            Self::Time => Group::Hour,
            _ => Group::Day,
        }
    }
}
#[derive(Default, Clone)]
struct Location {
    screen: Screen,
    query: Query,
    selected: Option<usize>,
    page: usize,
    chart_zoom: Option<usize>,
    cost_chart: bool,
    breakdown: bool,
    compare: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct QueryKey {
    query: Query,
    detail: Option<Bucket>,
    revision: i64,
    today: NaiveDate,
    screen: Screen,
    compare: bool,
}

struct Results {
    key: QueryKey,
    main: Report,
    detail: Option<Report>,
    timeline: Vec<Arc<Row>>,
    chart: Option<timeline::Timeline>,
    projects: Vec<Arc<Row>>,
    comparison: Option<comparison::State>,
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
    history: Vec<(Location, Point<Pixels>, Option<FocusHandle>)>,
    detail: Option<Bucket>,
    return_focus: Option<FocusHandle>,
    scroll: ScrollHandle,
    table_focus: Option<FocusHandle>,
    chart_focus: std::cell::RefCell<Vec<FocusHandle>>,
    chart_count: std::cell::Cell<usize>,
    chart_hover: Option<Bucket>,
    menu: Option<toolbar::Menu>,
    hint: String,
    status: Option<Status>,
    refresh: bool,
    polled: Option<Instant>,
    scan: Option<Task<()>>,
    index: Option<(i64, Arc<Index>)>,
    results: Option<Arc<Results>>,
    calculation: Option<Task<()>>,
}

impl View {
    pub(super) fn on_collector_reconnected(&mut self) {
        self.polled = None;
        self.status = None;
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
        self.usage.location.query.search = value;
        self.usage.legacy.page = 0;
        self.usage.location.page = 0;
        self.usage.location.selected = None;
    }
    fn poll_dashboard(&mut self, c: &mut Context<Self>) {
        if self.status.is_some() {
            return;
        }
        let v = &mut self.usage;
        let interval = if v.status == Some(Status::Scanning) {
            1
        } else {
            15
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
        let known = v.index.as_ref().map(|(r, i)| (*r, i.timezone));
        let local = v.local.clone();
        v.scan = Some(c.spawn(async move |this, c| {
            let res = c
                .background_executor()
                .spawn(async move {
                    let zone = dashboard::system_zone()
                        .ok_or_else(|| anyhow::anyhow!("unavailable time zone"))?;
                    let known = known.filter(|(_, z)| *z == zone).map(|(r, _)| r);
                    let (page, fallback) = events::read_snapshot(known, force, &local)?;
                    let index = page
                        .revision
                        .filter(|revision| Some(*revision) != known)
                        .map(|r| (r, Arc::new(Index::new(page.rows, zone))));
                    Ok::<_, anyhow::Error>((page.status, fallback, index))
                })
                .await;
            let _ = this.update(c, |b, c| {
                b.usage.scan = None;
                match res {
                    Ok((status, fallback, new)) => {
                        b.usage.status = Some(status);
                        b.usage.fallback = fallback;
                        if let Some(index) = new {
                            b.usage.index = Some(index);
                            b.usage.results = None;
                        }
                    }
                    Err(_) if b.status.is_none() => b.usage.status = Some(Status::Failed),
                    Err(_) => {}
                }
                c.notify();
            });
        }));
    }

    fn usage_query_key(&self, c: &Context<Self>) -> Option<QueryKey> {
        let (revision, index) = self.usage.index.as_ref()?;
        let today = chrono::Utc::now()
            .with_timezone(&index.timezone)
            .date_naive();
        let mut query = self.usage.location.query.clone();
        if self.usage.location.screen == Screen::Activity {
            let (year_start, end) = Period::Year.dates(today)?;
            let (start, last) = query.period.dates(today).unwrap_or((year_start, end));
            query.period = Period::Custom(start.max(year_start), last.min(end));
        }
        query.search = self.usage_search.read(c).value().trim().to_owned();
        Some(QueryKey {
            query,
            detail: self.usage.detail.clone(),
            revision: *revision,
            today,
            screen: self.usage.location.screen,
            compare: self.usage.location.screen == Screen::Models && self.usage.location.compare,
        })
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
                r.key.revision == key.revision
                    && r.key.screen == key.screen
                    && r.key.today == key.today
                    && r.key.query == key.query
                    && r.key.compare == key.compare
            })
            .cloned();
        if self.usage.calculation.is_none() {
            let index = self.usage.index.as_ref()?.1.clone();
            self.usage.calculation = Some(c.spawn(async move |this, c| {
                let results = c
                    .background_executor()
                    .spawn(async move {
                        let main = index.report(&key.query, key.today);
                        let comparison = key
                            .compare
                            .then(|| comparison::State::calculate(&index, &key, &main));
                        let mut trend = key.query.clone();
                        trend.search.clear();
                        if key.screen == Screen::Models {
                            trend.group = Group::Day;
                        }
                        if key.screen == Screen::Overview && trend.group == Group::Day {
                            let wide = trend
                                .period
                                .dates(key.today)
                                .is_some_and(|(a, b)| (b - a).num_days() > 90)
                                || (trend.period == Period::All
                                    && main
                                        .first_day
                                        .zip(main.last_day)
                                        .is_some_and(|(a, b)| (b - a).num_days() >= 90));
                            if wide {
                                trend.group = Group::Week;
                            }
                        }
                        let timeline = if matches!(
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
                        let chart =
                            matches!(key.screen, Screen::Overview | Screen::Time | Screen::Models)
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
                                q.group = Group::Project;
                                index.report(&q, key.today).rows.to_vec()
                            })
                            .unwrap_or_default();
                        Arc::new(Results {
                            key,
                            main,
                            detail,
                            timeline,
                            chart,
                            projects,
                            comparison,
                        })
                    })
                    .await;
                let _ = this.update(c, |b, c| {
                    b.usage.calculation = None;
                    b.usage.results = Some(results);
                    c.notify();
                });
            }));
        }
        prior
    }

    fn save_usage_location(&mut self, w: &Window, c: &Context<Self>) {
        self.usage.location.query.search = self.usage_search.read(c).value().to_string();
        self.usage.history.push((
            self.usage.location.clone(),
            self.usage.scroll.offset(),
            w.focused(c),
        ));
    }
    fn set_usage_group(&mut self, group: Group) {
        let v = &mut self.usage.location;
        v.query.group = group;
        v.query.sort = if group.time() {
            Sort::Name
        } else {
            Sort::Tokens
        };
        v.query.ascending = group == Group::Profile;
        v.page = 0;
        v.selected = None;
        v.chart_zoom = None;
        self.usage.chart_hover = None;
        self.usage.scroll.set_offset(Point::default());
    }
    fn usage_screen(&mut self, screen: Screen, w: &mut Window, c: &mut Context<Self>) {
        if self.usage.location.screen == Screen::Subscriptions {
            self.stop_usage_subscriptions();
        }
        self.save_usage_location(w, c);
        self.usage.location.screen = screen;
        if screen == Screen::Activity {
            self.usage.location.query.period = Period::Year;
        }
        self.set_usage_group(screen.group());
        self.usage.menu = None;
        self.usage.detail = None;
        self.usage_search.update(c, |s, c| s.set_value("", w, c));
    }
    fn open_usage_bucket(&mut self, key: Bucket, w: &mut Window, c: &mut Context<Self>) {
        self.usage.menu = None;
        if matches!(key, Bucket::Session(..) | Bucket::Account(..)) {
            self.usage.return_focus = w.focused(c);
            self.usage.detail = Some(key);
            self.root.focus(w, c);
            return;
        }
        self.save_usage_location(w, c);
        let (screen, group) = match &key {
            Bucket::Week(_) | Bucket::Month(_) => (Screen::Time, Group::Day),
            Bucket::Day(_) => (Screen::Time, Group::Hour),
            Bucket::Hour(..) | Bucket::Profile(_) => (Screen::Models, Group::ClientModel),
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
                .dates(chrono::Local::now().date_naive())
                .unwrap_or((d, last));
            self.usage.location.query.period = Period::Custom(d.max(start), last.min(end));
        }
        self.usage.location.query.scope.push(key);
        self.usage.location.screen = screen;
        self.set_usage_group(group);
        self.usage_search.update(c, |s, c| s.set_value("", w, c));
        self.root.focus(w, c);
    }
    fn back_usage(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.usage.location.screen == Screen::Subscriptions {
            self.stop_usage_subscriptions();
        }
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
        } else if let Some((loc, offset, focus)) = self.usage.history.pop() {
            self.usage_search
                .update(c, |s, c| s.set_value(loc.query.search.clone(), w, c));
            self.usage.location = loc;
            self.usage.scroll.set_offset(offset);
            focus.unwrap_or_else(|| self.root.clone()).focus(w, c);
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
        if trend {
            self.save_usage_location(w, c);
            self.usage.location.query.scope.push(key);
            self.usage.location.screen = Screen::Time;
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
                    | Bucket::Month(_)
                    | Bucket::UnknownDate
            )
        });
        self.usage.location.page = 0;
        self.usage.location.chart_zoom = None;
        self.usage.chart_hover = None;
        self.usage.scroll.set_offset(Point::default());
        self.usage.location.selected = None;
        self.usage.menu = None;
        self.usage.detail = None;
        self.usage.hint.clear();
    }

    fn toggle_usage_comparison(&mut self) {
        self.usage.location.compare ^= true;
        self.usage.location.page = 0;
        self.usage.location.selected = None;
        self.usage.scroll.set_offset(Point::default());
    }

    pub(super) fn usage_key(
        &mut self,
        e: &KeyDownEvent,
        search: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> bool {
        if self.usage.location.screen == Screen::Subscriptions
            && e.keystroke.key == "escape"
            && !search
        {
            self.back_usage(w, c);
            return true;
        }
        if self.usage.show_legacy || self.usage.location.screen == Screen::Subscriptions {
            return false;
        }
        let k = e.keystroke.key.as_str();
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
        if count == 0 {
            return false;
        }
        let loc = &mut self.usage.location;
        if k == "enter" {
            // Let focused chart/header controls receive their own Enter activation.
            if !self.root.is_focused(w) {
                return false;
            }
            let Some(i) = loc.selected else {
                return false;
            };
            if let Some((row, period)) = results.table_rows().nth(i) {
                self.open_usage_table_row(row.key.clone(), period, false, w, c);
            }
        } else {
            let max = count - 1;
            let idx = loc.selected.map_or(0, |i| {
                if k == "down" {
                    i.saturating_add(1).min(max)
                } else {
                    i.saturating_sub(1)
                }
            });
            loc.selected = Some(idx);
            loc.page = idx / table::PAGE;
            self.root.focus(w, c);
            self.usage.scroll.scroll_to_item(2 + idx % table::PAGE);
        }
        true
    }

    pub(super) fn usage_page(
        &mut self,
        width: f32,
        compact: bool,
        w: &Window,
        c: &mut Context<Self>,
    ) -> Div {
        self.usage.chart_count.set(0);
        if self.usage.show_legacy {
            let body = self.legacy_usage_page(width, compact, c);
            return col()
                .flex_1()
                .child(button(
                    "usage-modern",
                    t("대시보드로 돌아가기", "Back to dashboard"),
                    false,
                    c,
                    |b, _, _| b.usage.show_legacy = false,
                ))
                .child(body);
        }
        if self.usage.location.screen == Screen::Subscriptions {
            return self.subscriptions(c);
        }
        self.poll_dashboard(c);
        let results = self.update_usage_report(c);
        let detail = self.usage.detail.is_some();
        let mut layout = row().items_stretch().flex_1().min_w_0().min_h_0();
        if !detail || !compact {
            let remaining = width
                - if detail {
                    detail_sidebar_width(width)
                } else {
                    0.
                };
            let mut panel = col()
                .flex_1()
                .min_h_0()
                .bg(rgb(BG))
                .child(self.usage_header(c))
                .child(self.usage_controls(c))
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
                            self.usage.fallback || self.usage.status == Some(Status::Unavailable),
                            |r| {
                                r.child(button(
                                    "usage-legacy",
                                    t("기존 보고서", "Legacy report"),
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
                let body = self.usage_body(results, remaining, w, c);
                panel = panel.child(
                    div()
                        .id("usage-content")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .track_scroll(&self.usage.scroll)
                        .children(body),
                );
            } else if self.usage.calculation.is_some() {
                panel = panel.child(
                    txt(t("사용량 계산 중…", "Calculating usage…"), 12., SUB)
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
                if self.usage.index.is_some() {
                    t(
                        "마지막 수집 결과입니다. 연결을 기다리거나 수집기 재시작을 선택하세요.",
                        "Showing the last report. Wait for reconnection or select Restart collector.",
                    )
                } else {
                    t(
                        "아직 수집 결과가 없습니다. 연결을 기다리거나 수집기 재시작을 선택하세요.",
                        "No report yet. Wait for reconnection or select Restart collector.",
                    )
                },
                AMBER,
            ));
        }
        Some(match self.usage.status {
            Some(Status::Disabled) => (
                t(
                    "로컬 사용량 수집이 꺼져 있습니다",
                    "Local usage collection is disabled",
                ),
                SUB,
            ),
            Some(Status::Unavailable) => (
                t(
                    "배포 번들의 사용량 헬퍼를 설치하세요",
                    "Install the usage helper from the release bundle",
                ),
                AMBER,
            ),
            Some(Status::Failed) => (
                t(
                    "수집 실패 · 새로 수집으로 다시 시도하세요",
                    "Collection failed · select Recollect to retry",
                ),
                AMBER,
            ),
            Some(Status::Scanning) | None => (
                t(
                    "로컬 사용 기록을 읽고 있습니다…",
                    "Reading local usage history…",
                ),
                SUB,
            ),
            Some(Status::Ready) if self.usage.fallback => (
                t(
                    "이전 데몬 · 로컬 사용량 헬퍼 사용 중",
                    "Older daemon · using local usage helper",
                ),
                SUB,
            ),
            _ => return None,
        })
    }
}
