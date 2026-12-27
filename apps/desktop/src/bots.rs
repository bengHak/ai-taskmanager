//! Bot task groups for the shared Explorer clock and inspector.
use super::*;
use aitm::bot_activity::{self as activity, Bot, Collector, Kind, Platform, State, Task};
use std::sync::Arc;

use monitor::timeline::{TimelineLayout, WindowRange};
const COLORS: [u32; 12] = [
    0x69dfc0, 0xffad76, 0xb39aff, 0x69b6ff, 0xf58ab7, 0xb4da73, 0xf3c460, 0x73d4ec, 0xff8888,
    0x89a7ff, 0xc990e5, 0x75d995,
];
const ROW: f32 = density::TIMELINE_ROW_BASE;
fn color(b: &Bot) -> u32 {
    COLORS[b
        .key
        .bytes()
        .fold(0usize, |a, x| a.wrapping_mul(31).wrapping_add(x as usize))
        % COLORS.len()]
}
fn state(s: State) -> (&'static str, u32) {
    let (m, col) = match s {
        State::Running => (Msg::CommonRunning, ACCENT),
        State::NeedsYou => (Msg::BotsReview, AMBER),
        State::Waiting => (Msg::BotsExternal, VIOLET),
        State::Done => (Msg::CommonCompleted, GREEN),
        State::Failed => (Msg::CommonFailed, RED),
        State::Stopped => (Msg::BotsStopped, SUB),
        State::Unknown => (Msg::BotsUnverified, MUTED),
        State::Ended => (Msg::BotsEnded, SUB),
        State::Planned => (Msg::BotsPlanned, BLUE),
    };
    (tr(m), col)
}
fn kind(k: Kind) -> &'static str {
    tr(match k {
        Kind::Item => Msg::BotsTask,
        Kind::Worker => Msg::BotsWorker,
        Kind::Session => Msg::BotsSession,
        Kind::Delegation => Msg::BotsDelegation,
        Kind::Cron => Msg::BotsCron,
        Kind::Kanban => Msg::BotsTask,
    })
}
fn name(t: &Task) -> String {
    if !t.title.is_empty() {
        return t.title.clone();
    }
    if let Some(n) = t.number {
        return format!("{} #{n}", kind(t.kind));
    }
    format!(
        "{} · {}",
        kind(t.kind),
        t.id.split_once('/').map_or(t.id.as_str(), |(_, s)| s)
    )
}
fn date(ms: i64) -> String {
    if ms <= 0 {
        return "—".into();
    }
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format(match locale() {
                    Locale::De => "%d.%m. %H:%M",
                    Locale::Fr | Locale::Es => "%d/%m %H:%M",
                    Locale::Ko => "%m.%d. %H:%M",
                    Locale::Ja | Locale::ZhCn | Locale::ZhTw | Locale::En => "%m/%d %H:%M",
                })
                .to_string()
        })
        .unwrap_or_default()
}
fn count(m: Msg, n: usize) -> String {
    fmt(m, &[("n", &n.to_string())])
}
fn cron_summary(t: &Task) -> String {
    let (ledger, unmatched) = t.cron_counts();
    match (ledger, unmatched) {
        (0, 0) => tr(Msg::BotsUnknownRuns).to_owned(),
        (0, n) => format!(
            "{} · {}",
            count(Msg::BotsScheduled, n),
            tr(Msg::BotsUnknownRuns)
        ),
        (n, 0) => count(Msg::BotsLedgerRuns, n),
        (n, m) => format!(
            "{} · {}",
            count(Msg::BotsLedgerRuns, n),
            count(Msg::BotsUnlinked, m)
        ),
    }
}
fn truncate(s: impl Into<SharedString>, size: f32, ink: u32) -> Div {
    txt(s, size, ink).flex_1().min_w_0().truncate()
}
fn avatar(b: &Bot, size: f32) -> Div {
    let ink = color(b);
    row()
        .size(px(size))
        .justify_center()
        .flex_none()
        .rounded_full()
        .border_1()
        .border_color(tint(ink, 0.65))
        .bg(tint(ink, 0.13))
        .child(
            txt(
                b.name
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string(),
                size * 0.48,
                ink,
            )
            .font_weight(FontWeight::BOLD),
        )
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Ref {
    p: usize,
    b: usize,
    t: usize,
}
#[derive(Clone, Copy)]
struct Event {
    key: Ref,
    at: i64,
    worker: Option<usize>,
    depth: usize,
    pinned: bool,
}
impl Event {
    fn task(key: Ref, at: i64) -> Self {
        Self {
            key,
            at,
            worker: None,
            depth: 0,
            pinned: false,
        }
    }
}
#[derive(Default)]
struct Index {
    snapshot: Arc<activity::Snapshot>,
    stats: Vec<Stats>,
}
#[derive(Default)]
struct Stats {
    pending: Option<usize>,
    active: usize,
    first: Option<usize>,
    tasks: Vec<(bool, bool, usize)>,
}
impl Index {
    fn new(snapshot: Arc<activity::Snapshot>) -> Self {
        let stats = snapshot
            .bots
            .iter()
            .map(|b| {
                let mut s = Stats::default();
                for (i, t) in b.tasks.iter().enumerate() {
                    let running = t.running();
                    let ask = t.needs_you();
                    if ask {
                        s.pending.get_or_insert(i);
                    }
                    if running && t.kind != Kind::Worker {
                        s.active += 1;
                        s.first.get_or_insert(i);
                    }
                    s.tasks.push((
                        running,
                        ask,
                        t.runs.iter().filter(|r| r.state == State::Running).count(),
                    ));
                }
                s
            })
            .collect();
        Self { snapshot, stats }
    }
}
// Previous releases stored only the presence of show-timeline. Both legacy
// states migrate to project/running, leaving the old file intact for rollback.
// No query, project path, provider account or task identifier is persisted.
const PREFERENCES: &str = "explorer-v1.json";
#[derive(serde::Serialize, serde::Deserialize)]
struct Preferences {
    by_bot: bool,
    filters: [bool; 5],
    platform: Option<usize>,
    history: bool,
    review: bool,
}
impl Preferences {
    fn load(dir: &std::path::Path) -> Option<Self> {
        let prefs: Self =
            serde_json::from_slice(&std::fs::read(dir.join(PREFERENCES)).ok()?).ok()?;
        if prefs.platform.is_some_and(|p| p > 1)
            || prefs.history && prefs.review
            || prefs.filters[3]
            || prefs.filters[4]
        {
            return None;
        }
        Some(prefs)
    }
}

#[derive(Clone, Copy)]
enum Line {
    Header(Ref, usize),
    Event(usize),
}

#[derive(Default)]
pub(super) struct View {
    pub project_detail: Option<(Key, [bool; 5])>,
    project_focus: Option<Key>,
    project_anchor: Option<(Key, String, [bool; 5])>,
    pub overview: bool,
    pub preferred: bool,
    review: bool,
    total: usize,
    running: usize,
    lines: Vec<Line>,
    tops: Rc<Vec<f32>>,
    collapsed: BTreeSet<String>,
    cursor: Option<(String, String, Option<String>)>,
    last_query: String,
    provider: Option<String>,
    model: Option<String>,
    matching_sessions: BTreeSet<Key>,
    started: bool,
    action_revision: u64,

    pub active: bool,
    generation: u64,
    sources: [Option<Index>; 2],
    platform: Option<usize>,
    bot: Option<String>,
    history: bool,
    cards: Vec<(usize, usize)>,
    offset: usize,
    rows: Vec<Event>,
    asks: Vec<Event>,
    selection: Option<Ref>,
    selected_worker: Option<String>,
    selected_pin: bool,
    technical: bool,
    runs: usize,
    run_start: usize,
    scroll: ScrollHandle,
    detail_scroll: ScrollHandle,
    failed: bool,
}
impl View {
    pub(super) fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }
    pub(super) fn filtered(&self) -> bool {
        self.bot.is_some() || self.platform.is_some()
    }
    pub(super) fn filter(
        &self,
        id: Option<usize>,
    ) -> Option<(&'static str, u32, String, bool, String)> {
        let (msg, ink, n, on, id) = match id {
            None => (
                Msg::BotsHistory,
                SUB,
                self.total,
                self.history,
                "bots-history-1",
            ),
            Some(1) => (
                Msg::CommonRunning,
                ACCENT,
                self.running,
                !self.history && !self.review,
                "bots-history-0",
            ),
            Some(0) => (
                Msg::BotsReview,
                AMBER,
                self.asks.len(),
                self.review,
                "bots-review",
            ),
            _ => return None,
        };
        Some((tr(msg), ink, n.to_string(), on, id.into()))
    }
    fn event_id(&self, e: Event) -> (String, String, Option<String>) {
        let (bot, t) = self.get(e.key);
        (
            bot.key.clone(),
            t.id.clone(),
            e.worker.map(|i| t.runs[i].id.clone()),
        )
    }
    fn index(&self, p: usize) -> &Index {
        self.sources[p].as_ref().unwrap()
    }
    fn bot_at(&self, p: usize, b: usize) -> &Bot {
        &self.index(p).snapshot.bots[b]
    }
    fn get(&self, key: Ref) -> (&Bot, &Task) {
        let bot = self.bot_at(key.p, key.b);
        (bot, &bot.tasks[key.t])
    }
    fn identity(&self) -> Option<(String, String)> {
        let (b, t) = self.get(self.selection?);
        Some((b.key.clone(), t.id.clone()))
    }
    fn reset(&mut self) {
        self.selection = None;
        self.selected_worker = None;
        self.cursor = None;
        self.scroll.set_offset(Point::default());
        self.failed = false;
    }
    fn select(&mut self, e: Event) {
        self.cursor = Some(self.event_id(e));
        self.action_revision += 1;
        self.overview = false;
        self.selection = Some(e.key);
        self.selected_pin = e.pinned;
        self.selected_worker = e.worker.map(|i| self.get(e.key).1.runs[i].id.clone());
        self.technical = false;
        self.runs = if e.worker.is_some_and(|i| i >= 8) {
            24
        } else {
            8
        };
        self.run_start = e.worker.unwrap_or(0) / 24 * 24;
        self.detail_scroll.set_offset(Point::default());
        self.failed = false;
    }
    fn sender(&self, key: Ref) -> Option<&Bot> {
        let (recipient, task) = self.get(key);
        let from = task.from_bot.as_deref()?;
        self.index(key.p)
            .snapshot
            .bots
            .iter()
            .find(|b| b.id == from && b.id != recipient.id)
    }
    fn delegation(&self, key: Ref) -> Option<String> {
        let (recipient, task) = self.get(key);
        let from = task.from_bot.as_ref().filter(|id| **id != recipient.id)?;
        let sender = self.sender(key);
        let label = if sender.is_some_and(|bot| self.bot.as_ref() == Some(&bot.key)) {
            Msg::BotsSent
        } else if self.bot.as_ref() == Some(&recipient.key) {
            Msg::BotsReceived
        } else {
            Msg::BotsDelegation
        };
        Some(format!(
            "{} → {}  ·  {}",
            sender.map_or(from, |bot| &bot.name),
            recipient.name,
            tr(label)
        ))
    }
    fn matches_session(&self, provider: Option<&String>, id: Option<&String>) -> bool {
        self.provider.as_ref().is_none_or(|p| Some(p) == provider)
            && (self.model.is_none()
                || provider.zip(id).is_some_and(|(source, id)| {
                    self.matching_sessions
                        .contains(&(source.clone(), id.clone()))
                }))
    }

    fn task_stats(&self, key: Ref) -> (bool, bool, usize) {
        let stats = self.index(key.p).stats[key.b].tasks[key.t];
        let task = self.get(key).1;
        if task.kind != Kind::Item || (self.provider.is_none() && self.model.is_none()) {
            return stats;
        }
        // Only a worker that passes the session filter can pull an item into
        // Running or contribute to its active-worker badge.
        let matches = self.matches_session(task.provider.as_ref(), task.session.as_ref());
        let mut running = 0;
        let mut ask = matches && task.state == State::NeedsYou;
        for r in &task.runs {
            if self.matches_session(r.provider.as_ref(), r.session.as_ref()) {
                running += usize::from(r.state == State::Running);
                ask |= r.state == State::NeedsYou;
            }
        }
        (
            matches && task.state == State::Running || running > 0,
            ask,
            running,
        )
    }

    fn rebuild(&mut self, query: &str, selected: Option<(String, String)>) {
        self.last_query = query.into();
        self.total = 0;
        self.running = 0;
        let mut rows = vec![];
        let mut asks = vec![];
        let mut cards = vec![];
        let mut found = None;
        let mut worker_ids = BTreeSet::new();
        for p in 0..2 {
            if self.platform.is_some_and(|x| x != p) {
                continue;
            }
            let Some(index) = self.sources[p].as_ref() else {
                continue;
            };
            for (b, bot) in index.snapshot.bots.iter().enumerate() {
                cards.push((p, b));
                let own = self.bot.as_ref().is_none_or(|s| s == &bot.key);
                let bot_match = query.is_empty() || bot.name.to_lowercase().contains(query);
                for (t, task) in bot.tasks.iter().enumerate() {
                    if !self.matches_session(task.provider.as_ref(), task.session.as_ref())
                        && !task.runs.iter().any(|run| {
                            self.matches_session(run.provider.as_ref(), run.session.as_ref())
                        })
                    {
                        continue;
                    }
                    let key = Ref { p, b, t };
                    let sender = self.sender(key);
                    if !own && !sender.is_some_and(|s| self.bot.as_ref() == Some(&s.key)) {
                        continue;
                    }
                    if !bot_match
                        && !sender.is_some_and(|s| s.name.to_lowercase().contains(query))
                        && !task.title.to_lowercase().contains(query)
                        && !task.id.to_lowercase().contains(query)
                    {
                        continue;
                    }
                    let (running, ask, _) = self.task_stats(key);
                    if selected
                        .as_ref()
                        .is_some_and(|(k, id)| k == &bot.key && id == &task.id)
                    {
                        found = Some(key);
                    }
                    if ask && own {
                        asks.push(Event {
                            pinned: true,
                            ..Event::task(key, task.at)
                        });
                    }
                    self.total += 1;
                    self.running += usize::from(running);
                    if self.review || !running && !self.history {
                        continue;
                    }
                    rows.push(Event::task(key, task.at));
                }
            }
        }
        asks.sort_by_key(|e| e.at);
        if self.review {
            rows.clone_from(&asks);
        }
        rows.sort_by_key(|e| (e.key.p, e.key.b, std::cmp::Reverse(e.at)));
        // Only an explicit session parent within this profile establishes a branch.
        let mut by_session = BTreeMap::new();
        for e in &rows {
            if let Some(id) = self.get(e.key).1.session.as_deref() {
                by_session.insert((e.key.p, e.key.b, id), e.key.t);
            }
        }
        let mut children = BTreeMap::<_, Vec<_>>::new();
        let mut roots = vec![];
        for &e in &rows {
            let k = e.key;
            let parent = self
                .get(k)
                .1
                .parent
                .as_deref()
                .and_then(|id| by_session.get(&(k.p, k.b, id)))
                .copied();
            if let Some(t) = parent.filter(|&t| t != k.t) {
                children.entry((k.p, k.b, t)).or_default().push(e);
            } else {
                roots.push(e);
            }
        }
        let mut seen = BTreeSet::new();
        let mut grouped = Vec::with_capacity(rows.len());
        for root in roots.into_iter().chain(rows) {
            let mut stack = vec![root];
            while let Some(e) = stack.pop() {
                let key = e.key;
                if !seen.insert((key.p, key.b, key.t)) {
                    continue;
                }
                let (bot, task) = self.get(key);
                grouped.push(e);
                if let Some(nodes) = children.get(&(key.p, key.b, key.t)) {
                    stack.extend(nodes.iter().rev().map(|child| Event {
                        depth: e.depth + 1,
                        ..*child
                    }));
                }
                if task.kind == Kind::Item && self.bot.as_ref().is_none_or(|k| k == &bot.key) {
                    for (i, r) in task.runs.iter().enumerate() {
                        if !self.history && !matches!(r.state, State::Running | State::NeedsYou) {
                            continue;
                        }
                        if !self.matches_session(r.provider.as_ref(), r.session.as_ref()) {
                            continue;
                        }
                        if !worker_ids.insert((key.p, key.b, &r.id)) {
                            continue;
                        }
                        grouped.push(Event {
                            worker: Some(i),
                            at: r.end.unwrap_or(r.start),
                            depth: e.depth + 1,
                            ..e
                        });
                    }
                }
            }
        }
        grouped.sort_by_key(|e| (e.key.p, e.key.b));
        if let Some(id) = &self.selected_worker
            && !found.is_some_and(|key| self.get(key).1.runs.iter().any(|r| &r.id == id))
        {
            self.selected_worker = None;
            found = None;
        }
        self.selection = found;
        self.cards = cards;
        self.rows = grouped;
        self.layout_rows();
        self.asks = asks;
        self.offset = self.offset.min(self.cards.len().saturating_sub(1));
    }

    fn layout_rows(&mut self) {
        let mut lines = vec![];
        let mut tops = vec![0.];
        let mut first = 0;
        while first < self.rows.len() {
            let key = self.rows[first].key;
            let count = self.rows[first..]
                .iter()
                .take_while(|e| (e.key.p, e.key.b) == (key.p, key.b))
                .count();
            let height = density::TIMELINE_GROUP_H
                + if first == 0 {
                    0.
                } else {
                    density::TIMELINE_GROUP_GAP
                };
            // Use the same unit as the filter totals. Inline workers already
            // contribute to their item's status and have a separate badge.
            let tasks = self.rows[first..first + count]
                .iter()
                .filter(|e| e.worker.is_none())
                .count();
            lines.push(Line::Header(key, tasks));
            tops.push(tops.last().unwrap() + height);
            if !self.collapsed.contains(&self.get(key).0.key) {
                for i in first..first + count {
                    lines.push(Line::Event(i));
                    tops.push(tops.last().unwrap() + ROW);
                }
            }
            first += count;
        }
        self.lines = lines;
        self.tops = Rc::new(tops);
    }
    fn line_id(&self, line: Line) -> (String, String, Option<String>) {
        match line {
            Line::Header(key, _) => (self.get(key).0.key.clone(), String::new(), None),
            Line::Event(i) => self.event_id(self.rows[i]),
        }
    }
}
impl Board {
    pub(super) fn restore_grouping(&mut self) {
        let Some(prefs) = aitm::ipc::dir().ok().and_then(|d| Preferences::load(&d)) else {
            return;
        };
        self.group_filters.timeline = prefs.filters;
        self.bots.preferred = prefs.by_bot;
        self.bots.platform = prefs.platform;
        self.bots.history = prefs.history;
        self.bots.review = prefs.review;
    }
    pub(super) fn save_grouping(&self) {
        if cfg!(test) {
            return;
        }
        if let Ok(dir) = aitm::ipc::dir() {
            let prefs = Preferences {
                by_bot: self.bots.preferred,
                filters: self.group_filters.saved_filters(),
                history: self.bots.history,
                review: self.bots.review,
                platform: self.bots.platform,
            };
            if let Ok(bytes) = serde_json::to_vec(&prefs) {
                let _ = std::fs::write(dir.join(PREFERENCES), bytes);
            }
        }
    }
    pub(super) fn share_project_status(&mut self, c: &Context<Self>) {
        if !self.bots.review
            && (self.group_filters.is_running_only() || !self.group_filters.has_active())
        {
            let history = !self.group_filters.has_active();
            if self.bots.history != history {
                self.bots.history = history;
                self.refresh_bot_filter(c);
            }
        }
        self.save_grouping();
    }
    pub(super) fn show_bots(&mut self, c: &mut Context<Self>) {
        self.bots.active = true;
        self.bots.generation += 1;
        if self.query(c) != self.bots.last_query
            || self.source != self.bots.provider
            || self.model != self.bots.model
        {
            self.refresh_bot_filter(c);
        }
        if self.bots.started {
            return;
        }
        self.bots.started = true;
        let generation = self.bots.generation;
        for (p, provider) in [Platform::Orca, Platform::Hermes].into_iter().enumerate() {
            c.spawn(async move |this, c| {
                let mut collector = c
                    .background_executor()
                    .spawn(async move { Collector::local(provider) })
                    .await;
                let Some(mut collector) = collector.take() else {
                    let _ = this.update(c, |b, c| {
                        if b.bots.sources[p].is_none() {
                            b.bots.sources[p] = Some(Index::default());
                            c.notify();
                        }
                    });
                    return;
                };
                let cached = collector.cached();
                if cached.checked > 0
                    && this
                        .update(c, |b, _| !b.data.is_paused(provider.name()))
                        .unwrap_or(false)
                {
                    let view = c
                        .background_executor()
                        .spawn(async move { Index::new(cached) })
                        .await;
                    let _ = this.update(c, |b, c| b.receive_bots(generation, p, view, c));
                }
                while let Ok((active, revision, enabled)) = this.update(c, |b, _| {
                    (
                        b.bots.active,
                        b.bots.generation,
                        !b.data.paused_set.contains(provider.name()),
                    )
                }) {
                    if active && enabled {
                        let generation = revision;
                        let (next, view) = c
                            .background_executor()
                            .spawn(async move {
                                let page = collector.refresh();
                                (collector, Index::new(page))
                            })
                            .await;
                        collector = next;
                        if this
                            .update(c, |b, c| b.receive_bots(generation, p, view, c))
                            .is_err()
                        {
                            break;
                        }
                    }
                    for _ in 0..if p == 0 { 10 } else { 5 } {
                        c.background_executor().timer(Duration::from_secs(1)).await;
                        if this
                            .update(c, |b, _| b.bots.generation != revision)
                            .unwrap_or(true)
                        {
                            break;
                        }
                    }
                }
            })
            .detach();
        }
    }
    fn receive_bots(&mut self, generation: u64, p: usize, mut index: Index, c: &mut Context<Self>) {
        if self.bots.generation != generation || !self.bots.active {
            return;
        }
        // v1 Hermes hooks lack profile IDs. Accept only a single default home
        // and an explicit, connected input request with matching observer proof.
        if p == 1
            && self.status.is_none()
            && index.snapshot.online
            && index.snapshot.bots.len() == 1
            && index.snapshot.bots[0].id == "default"
        {
            for (i, t) in index.snapshot.bots[0].tasks.iter().enumerate() {
                if t.end.is_none()
                    && let Some(id) = &t.session
                    && let Some(s) = self.data.get_session("Hermes", id)
                    && s.connected()
                    && let Some(run) = s.current()
                    && run.phase == Phase::Waiting
                    && matches!(
                        run.waiting_reason.as_deref(),
                        Some("approval" | "user_input")
                    )
                    && s.marks.iter().rev().any(|m| {
                        m.at == run.at
                            && m.phase == Phase::Waiting
                            && m.evidence == "Hermes observer"
                    })
                {
                    index.stats[0].tasks[i].1 = true;
                    index.stats[0].pending.get_or_insert(i);
                }
            }
        }
        let selected = self.bots.identity();
        let v = &self.bots;
        let y = -f32::from(v.scroll.offset().y);
        let line = v.tops.partition_point(|&top| top <= y).saturating_sub(1);
        let anchor = v
            .lines
            .get(line)
            .filter(|_| y > 0.)
            .map(|&l| (v.line_id(l), y - v.tops[line]));
        if v.sources[p]
            .as_ref()
            .is_some_and(|old| old.snapshot.checked > index.snapshot.checked)
        {
            return;
        }
        self.bots.sources[p] = Some(index);
        let q = self.query(c);
        self.bots.rebuild(&q, selected);
        let v = &self.bots;
        if let Some((id, inset)) = anchor
            && let Some(i) = v.lines.iter().position(|&l| v.line_id(l) == id)
        {
            v.scroll.set_offset(point(px(0.), px(-v.tops[i] - inset)));
        }
        c.notify();
    }
    // A provider is required to join a bot execution to a monitored model.
    // IDs alone can be reused by other clients.
    pub(super) fn sync_bot_models(&mut self, c: &Context<Self>) {
        if !self.bots.active || self.model.is_none() {
            return;
        }
        let matches = self.matching_bot_sessions();
        if self.bots.matching_sessions != matches {
            self.bots.matching_sessions = matches;
            self.bots.rebuild(&self.query(c), self.bots.identity());
        }
    }

    fn matching_bot_sessions(&self) -> BTreeSet<Key> {
        let Some(model) = self.model.as_deref() else {
            return BTreeSet::new();
        };
        self.data
            .sessions
            .iter()
            .filter(|s| s.current_model() == Some(model))
            .map(|s| (s.source.clone(), s.id.clone()))
            .collect()
    }

    pub(super) fn refresh_bot_filter(&mut self, c: &Context<Self>) {
        self.bots.provider.clone_from(&self.source);
        self.bots.model.clone_from(&self.model);
        self.bots.matching_sessions = self.matching_bot_sessions();
        let q = self.query(c);
        self.bots.reset();
        self.bots.rebuild(&q, None);
    }
    pub(super) fn set_bot_status(&mut self, id: Option<usize>, c: &Context<Self>) {
        if (self.bots.history, self.bots.review) == (id.is_none(), id == Some(0)) {
            return;
        }
        self.bots.history = id.is_none();
        self.bots.review = id == Some(0);
        if self.group_filters.is_running_only() || !self.group_filters.has_active() {
            if id.is_none() {
                self.group_filters.clear();
            }
            if id == Some(1) {
                self.group_filters.timeline = monitor::DEFAULT_TIMELINE_GROUPS;
            }
        }
        self.refresh_bot_filter(c);
        self.save_grouping();
    }

    pub(super) fn bot_options(&self, width: f32, c: &Context<Self>) -> Div {
        let v = &self.bots;
        let mut bar = row().px(px(12.)).py(px(6.)).gap(px(6.)).flex_none();
        for (i, label) in [tr(Msg::CommonAll), "Orca", "Hermes"]
            .into_iter()
            .enumerate()
        {
            let p = i.checked_sub(1);
            let on = p == v.platform;
            bar = bar.child(
                control(
                    format!("bots-platform-{i}"),
                    label,
                    on,
                    c,
                    move |b, _, c| {
                        b.bots.platform = p;
                        b.save_grouping();
                        b.bots.bot = None;
                        b.bots.offset = 0;
                        b.refresh_bot_filter(c);
                    },
                )
                .aria_selected(on)
                .px(px(8.))
                .gap(px(5.))
                .when_some(provider_icon::source_icon_opt(label, 14.), |x, icon| {
                    x.child(icon)
                })
                .child(label),
            );
        }
        if let Some(bot) = v
            .cards
            .iter()
            .map(|&(p, b)| v.bot_at(p, b))
            .find(|b| Some(&b.key) == v.bot.as_ref())
        {
            bar = bar.child(
                control(
                    "bots-clear",
                    format!("{} · {}", bot.name, tr(Msg::BotsClearFilter)),
                    true,
                    c,
                    |b, _, c| {
                        b.bots.bot = None;
                        b.refresh_bot_filter(c);
                    },
                )
                .debug_selector(|| "bot-clear-filter".into())
                .min_w_0()
                .flex_shrink(1.)
                .max_w(px(180.))
                .px(px(7.))
                .gap(px(4.))
                .child(truncate(bot.name.clone(), 12., TEXT))
                .child(glyph("x", SUB, 12.)),
            );
        }
        col()
            .child(bar)
            .when(!v.cards.is_empty(), |p| p.child(self.bot_cards(width, c)))
    }
    fn activate_bot_card(&mut self, index: usize, expected: &str, c: &Context<Self>) {
        // A delayed activation must never select the replacement at that slot.
        let Some(&(p, b)) = self.bots.cards.get(index) else {
            return;
        };
        if self.bots.bot_at(p, b).key != expected {
            return;
        }
        self.bots.bot = (self.bots.bot.as_deref() != Some(expected)).then(|| expected.to_owned());
        self.refresh_bot_filter(c);
    }

    fn bot_cards(&self, width: f32, c: &Context<Self>) -> Div {
        let v = &self.bots;
        let page = (((width - 96.) / 218.) as usize).clamp(2, 7);
        let start = v.offset.min(v.cards.len().saturating_sub(page));
        let mut strip = row()
            .flex_none()
            .px(px(12.))
            .py(px(9.))
            .gap(px(7.))
            .bg(rgb(SURFACE));
        let dir = |forward: bool| {
            let next = if forward {
                (start + page).min(v.cards.len().saturating_sub(page))
            } else {
                start.saturating_sub(page)
            };
            control(
                if forward { "bots-next" } else { "bots-prev" },
                tr(if forward {
                    Msg::CommonNext
                } else {
                    Msg::CommonPrevious
                }),
                false,
                c,
                move |b, _, _| b.bots.offset = next,
            )
            .px(px(6.))
            .h(px(54.))
            .child(glyph(
                if forward {
                    "chevron-right"
                } else {
                    "chevron-left"
                },
                if next == start { DIM } else { TEXT },
                13.,
            ))
        };
        if v.cards.len() > page {
            strip = strip.child(dir(false));
        }
        for (i, &(p, b)) in v.cards.iter().enumerate().skip(start).take(page) {
            let bot = v.bot_at(p, b);
            let stats = &v.index(p).stats[b];
            let ink = color(bot);
            let key = bot.key.clone();
            let on = v.bot.as_ref() == Some(&key);
            let live = v.index(p).snapshot.online && !self.data.is_paused(bot.platform.name());
            let caption = if !live {
                tr(Msg::BotsLastKnown).to_string()
            } else if bot.paused {
                tr(Msg::BotsPaused).to_owned()
            } else if let Some(t) = stats.first {
                name(&bot.tasks[t])
            } else if let Some(t) = stats.pending {
                format!("{} · {}", tr(Msg::BotsReview), name(&bot.tasks[t]))
            } else {
                tr(Msg::BotsNoActive).to_owned()
            };
            strip = strip.child(
                raw_control(
                    format!("bots-card-{i}"),
                    format!(
                        "{} / {} · {} · {}",
                        bot.platform.name(),
                        bot.name,
                        if live {
                            count(Msg::BotsAssigned, stats.active)
                        } else {
                            tr(Msg::BotsLastKnown).to_string()
                        },
                        caption
                    ),
                    on,
                    c,
                    move |b, _, c| b.activate_bot_card(i, &key, c),
                )
                .debug_selector(|| format!("bot-card-{i}"))
                .aria_selected(on)
                .flex_1()
                .min_w_0()
                .h(px(58.))
                .px(px(10.))
                .gap(px(8.))
                .bg(if on {
                    tint(ink, 0.14)
                } else {
                    rgb(HEADER_ELEVATED)
                })
                .border_color(if on { rgb(ink) } else { rgb(BORDER_CARD) })
                .hover(move |s| s.border_color(rgb(ink)))
                .child(avatar(bot, 28.))
                .child(
                    col()
                        .flex_1()
                        .gap(px(4.))
                        .child(
                            row()
                                .gap(px(5.))
                                .child(
                                    truncate(bot.name.clone(), 13., TEXT)
                                        .font_weight(FontWeight::SEMIBOLD),
                                )
                                .when_some(
                                    provider_icon::source_icon_opt(bot.platform.name(), 13.),
                                    |x, icon| x.child(icon),
                                )
                                .child(
                                    txt(
                                        if live {
                                            count(Msg::BotsAssigned, stats.active)
                                        } else {
                                            "—".into()
                                        },
                                        10.5,
                                        SUB,
                                    )
                                    .font_weight(FontWeight::BOLD),
                                ),
                        )
                        .child(truncate(caption, 11., MUTED)),
                ),
            );
        }
        if v.cards.len() > page {
            strip = strip.child(dir(true));
        }
        strip
    }
}

impl Board {
    fn bot_row(
        &self,
        i: usize,
        e: Event,
        tl: TimelineLayout,
        time: WindowRange,
        c: &Context<Self>,
    ) -> Control {
        let ask = e.pinned;
        let v = &self.bots;
        let (b, t) = v.get(e.key);
        let r = e.worker.map(|i| &t.runs[i]);
        let online = v.index(e.key.p).snapshot.online && !self.data.is_paused(b.platform.name());
        let ink = if online { color(b) } else { MUTED };
        let group = v.selection == Some(e.key);
        let active = group
            && v.selected_pin == ask
            && v.selected_worker.as_deref() == r.map(|r| r.id.as_str());
        let (badge, shade) = state(if ask {
            State::NeedsYou
        } else {
            r.map_or(t.state, |r| r.state)
        });
        let role = if r.is_some() {
            tr(Msg::BotsWorker)
        } else {
            kind(t.kind)
        };
        let mut subtitle = if r.is_none()
            && let Some(link) = v.delegation(e.key)
        {
            link
        } else {
            format!("{}   ·   {}", b.name, role)
        };
        if t.kind == Kind::Cron {
            subtitle = format!("{}  ·  {}", b.name, cron_summary(t));
        }
        let (_, needs_you, n) = v.task_stats(e.key);
        if !ask && r.is_none() && needs_you && v.bot.as_ref().is_none_or(|k| k == &b.key) {
            subtitle.push_str(&format!("  ·  {}", tr(Msg::BotsReview)));
        }
        let (provider, session) = r.map_or((t.provider.as_deref(), t.session.as_deref()), |run| {
            (run.provider.as_deref(), run.session.as_deref())
        });
        if let Some(source) = provider {
            let mut context = source.to_string();
            if let Some(model) = session
                .and_then(|id| self.data.get_session(source, id))
                .and_then(|s| s.current_model())
            {
                context.push_str(&format!(" · {model}"));
            }
            subtitle = format!("{context}  ·  {subtitle}");
        }
        let label = if let Some(i) = e.worker {
            format!("{} {}  ·  {}", tr(Msg::BotsWorker), i + 1, name(t))
        } else {
            name(t)
        };
        let when = if ask {
            tr(Msg::BotsReview)
        } else if r.is_some() {
            if r.is_some_and(|r| r.end.is_some()) {
                tr(Msg::BotsEndTime)
            } else {
                tr(Msg::BotsStarted)
            }
        } else if t.end.is_some() && t.state == State::Done {
            tr(Msg::BotsFinished)
        } else {
            tr(Msg::LocalLastActivity)
        };
        let at = if r.is_none() && !ask && t.state == State::Done {
            t.end.unwrap_or(e.at)
        } else {
            e.at
        };
        let status = if online {
            badge.to_string()
        } else {
            format!("{} · {badge}", tr(Msg::BotsLastKnown))
        };
        let (start, end, live) = if let Some(run) = r {
            (run.start, run.end, run.state == State::Running)
        } else {
            (
                if t.kind == Kind::Cron { 0 } else { t.start },
                t.end,
                t.state == State::Running,
            )
        };
        let mut activity = bot_track(
            time,
            start,
            end,
            e.at,
            live && online,
            (&status, if online { shade } else { MUTED }),
        );
        // A scheduled task is a sequence of runs, not one continuous
        // interval between the earliest and most recent execution.
        if t.kind == Kind::Cron {
            for run in &t.runs {
                let end = run
                    .end
                    .or_else(|| (online && run.state == State::Running).then_some(time.at))
                    .filter(|&end| end > run.start && end <= time.at);
                if run.start > 0
                    && run.start <= time.at
                    && let Some(g) = monitor::segment_geometry(
                        run.start,
                        end.unwrap_or(run.start),
                        end.is_none(),
                        time.start,
                        time.end,
                    )
                {
                    let color = if online { state(run.state).1 } else { MUTED };
                    activity = activity.child(
                        div()
                            .absolute()
                            .left(relative(g.left))
                            .top(px(ROW / 2. - 2.))
                            .h(px(4.))
                            .rounded_full()
                            .bg(rgb(color))
                            .when(g.ended, |d| d.size(px(6.)).ml(px(-3.)).mt(px(-1.)))
                            .when(!g.ended, |d| d.w(relative(g.width)).min_w(px(1.))),
                    );
                }
            }
        }
        let node_id = v.event_id(e);
        let focused = v.cursor.as_ref() == Some(&node_id);
        let tooltip = format!("{label} · {subtitle} · {status} · {when} {}", date(at));
        let indent = (e.depth.min(5) as f32) * 14.;
        raw_control(
            format!("bots-{}-{i}", if ask { "ask" } else { "row" }),
            format!(
                "{} / {} · {role} · {label} · {subtitle} · {status} · {when} {}",
                b.platform.name(),
                b.name,
                date(at)
            ),
            active,
            c,
            move |b, w, c| {
                if let Some(event) = b
                    .bots
                    .rows
                    .iter()
                    .copied()
                    .find(|&row| b.bots.event_id(row) == node_id)
                {
                    b.bots.select(event);
                    b.root.focus(w, c);
                }
            },
        )
        .debug_selector(|| format!("bot-event-{ask}-{i}"))
        .aria_selected(active)
        .tooltip(tip(tooltip))
        .relative()
        .w_full()
        .h(px(ROW))
        .gap_0()
        .rounded(px(5.))
        .border_0()
        .bg(if active {
            rgb(SELECTED)
        } else if focused {
            rgb(FOCUS)
        } else if group {
            tint(ink, 0.045)
        } else {
            gpui::transparent_black().into()
        })
        .when(!active, |r| r.hover(|s| s.bg(tint(ACCENT, 0.07))))
        .focus_visible(|s| s.bg(rgb(FOCUS)))
        .child(monitor::timeline::connector(
            indent,
            ROW / 2.,
            v.rows.get(i + 1).is_none_or(|next| {
                next.key.b != e.key.b || next.key.p != e.key.p || next.depth < e.depth
            }),
        ))
        .child(
            row()
                .w(px(tl.left))
                .flex_none()
                .pl(px(27. + indent))
                .pr(px(18.))
                .gap(px(6.))
                .children(provider_icon::source_icon_opt(b.platform.name(), 16.))
                .child(
                    txt(label, 13., TEXT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .min_w_0()
                        .flex_shrink_1()
                        .max_w(relative(0.62))
                        .truncate(),
                )
                .child(truncate(
                    if n > 0 && r.is_none() && t.kind == Kind::Item {
                        count(Msg::BotsWorkers, n)
                    } else {
                        subtitle
                    },
                    11.,
                    if t.from_bot.is_some() { ink } else { MUTED },
                )),
        )
        .child(activity)
    }
    pub(super) fn bot_heading(&self, c: &Context<Self>) -> Div {
        let v = &self.bots;
        let mut head = row().gap(px(8.)).min_w_0();
        if let Some(bot) = v
            .cards
            .iter()
            .map(|&(p, b)| v.bot_at(p, b))
            .find(|bot| v.bot.as_ref() == Some(&bot.key))
        {
            return head.child(
                control(
                    "bots-clear-heading",
                    format!("{} · {}", bot.name, tr(Msg::BotsClearFilter)),
                    true,
                    c,
                    |b, _, c| {
                        b.bots.bot = None;
                        b.refresh_bot_filter(c)
                    },
                )
                .min_w_0()
                .flex_shrink_1()
                .gap(px(5.))
                .px(px(6.))
                .child(truncate(bot.name.clone(), 11.5, TEXT))
                .child(glyph("x", SUB, 12.)),
            );
        }
        for (p, provider) in [Platform::Orca, Platform::Hermes].iter().enumerate() {
            if v.platform.is_some_and(|x| x != p) {
                continue;
            }
            let (label, ink) = if self.data.is_paused(provider.name()) {
                (tr(Msg::BotsPaused).into(), MUTED)
            } else {
                match &v.sources[p] {
                    None => (tr(Msg::BotsLoading).into(), MUTED),
                    Some(s) if s.snapshot.online => (clock(s.snapshot.checked), GREEN),
                    Some(s) => (
                        format!("{} · {}", tr(Msg::BotsOffline), date(s.snapshot.checked)),
                        AMBER,
                    ),
                }
            };
            let text = format!("{}  {label}", provider.name());
            head = head.child(
                row()
                    .id(format!("bot-connection-{p}"))
                    .min_w_0()
                    .gap(px(4.))
                    .tooltip(tip(text.clone()))
                    .child(dot(ink))
                    .child(txt(text, 11., MUTED).min_w_0().truncate()),
            );
        }
        head
    }
    pub(super) fn bot_rows(
        &self,
        list: Stateful<Div>,
        tl: TimelineLayout,
        time: WindowRange,
        c: &Context<Self>,
    ) -> Stateful<Div> {
        let v = &self.bots;
        if v.lines.is_empty() {
            let loading = v.sources.iter().enumerate().any(|(p, s)| {
                s.is_none()
                    && v.platform.is_none_or(|x| x == p)
                    && !self.data.is_paused(if p == 0 { "Orca" } else { "Hermes" })
            });
            return list.child(
                col()
                    .items_center()
                    .mt(px(54.))
                    .gap(px(10.))
                    .child(glyph("activity", MUTED, 23.))
                    .child(txt(
                        tr(if loading {
                            Msg::BotsLoading
                        } else if v.review {
                            Msg::BotsClear
                        } else {
                            Msg::BotsEmpty
                        }),
                        13.,
                        SUB,
                    ))
                    .when(!v.history, |d| {
                        d.child(button(
                            "bots-empty-history",
                            tr(Msg::BotsHistory),
                            false,
                            c,
                            |b, _, c| b.set_bot_status(None, c),
                        ))
                    })
                    .when(v.filtered() || !v.last_query.is_empty(), |d| {
                        d.child(button(
                            "clear-filter",
                            tr(Msg::CommonClearFilters),
                            false,
                            c,
                            |b, w, c| {
                                b.bots.bot = None;
                                b.bots.platform = None;
                                b.save_grouping();
                                b.search.update(c, |s, c| s.set_value("", w, c));
                                b.refresh_bot_filter(c);
                            },
                        ))
                    }),
            );
        }
        let tops = v.tops.clone();
        list.child(virtual_rows::rows(
            c,
            0..v.lines.len(),
            move |i| tops[i],
            move |b, range, c| {
                let v = &b.bots;
                col()
                    .w_full()
                    .gap_0()
                    .children(range.map(|line| match v.lines[line] {
                        Line::Event(i) => b.bot_row(i, v.rows[i], tl, time, c).into_any_element(),
                        Line::Header(key, n) => {
                            let bot = v.get(key).0;
                            let id = bot.key.clone();
                            let closed = v.collapsed.contains(&id);
                            let waiting = v
                                .asks
                                .iter()
                                .filter(|e| e.key.p == key.p && e.key.b == key.b && e.pinned)
                                .count();
                            let name = bot.name.clone();
                            let label = fmt(
                                Msg::MonitorGroupHeading,
                                &[("name", &name), ("count", &n.to_string())],
                            );
                            let label = if closed && waiting > 0 {
                                format!("{label} · {} {waiting}", tr(Msg::CommonNeedsResponse))
                            } else {
                                label
                            };
                            let header = raw_control(
                                format!("bot-group-{}-{}", key.p, key.b),
                                label,
                                false,
                                c,
                                move |b, _, _| {
                                    if !b.bots.collapsed.remove(&id) {
                                        b.bots.collapsed.insert(id.clone());
                                    }
                                    b.bots.layout_rows();
                                },
                            )
                            .aria_expanded(!closed)
                            .tooltip(tip(format!("{} · {}", bot.platform.name(), name)))
                            .bg(gpui::transparent_black())
                            .border_0()
                            .h_full()
                            .gap(px(7.))
                            .max_w(px(tl.left - 10.))
                            .pr(px(8.))
                            .hover(|s| s.bg(rgb(HOVER)))
                            .focus_visible(|s| s.bg(rgb(SELECTED)))
                            .child(glyph(
                                if closed {
                                    "chevron-right"
                                } else {
                                    "chevron-down"
                                },
                                SUB,
                                15.,
                            ))
                            .child(dot(color(bot)))
                            .child(
                                txt(name, 14., TEXT)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .flex_shrink_1()
                                    .min_w_0()
                                    .truncate(),
                            )
                            .child(mono(n.to_string(), 11., MUTED))
                            .when(closed && waiting > 0, |h| h.child(waiting_count(waiting)));
                            monitor::timeline_group_header_shell()
                                .when(line != 0, |d| d.mt(px(density::TIMELINE_GROUP_GAP)))
                                .child(header)
                                .into_any_element()
                        }
                    }))
            },
        ))
    }

    pub(super) fn monitor_detail_open(&self) -> bool {
        self.detail
            || (self.page == Page::Monitor
                && (self.bots.overview || self.bots.active && self.bots.selection.is_some()))
    }
    pub(super) fn bot_detail_open(&self) -> bool {
        self.bots.active && self.bots.selection.is_some()
    }
    pub(super) fn close_bot_detail(&mut self) {
        self.bots.selection = None;
        self.bots.overview = false;
    }
    pub(super) fn monitor_side_panel(&self, c: &Context<Self>) -> Div {
        if self.bots.active
            && let Some(key) = self.bots.selection
        {
            return self.bot_detail(key, c);
        }
        // An open inspector keeps its width when the other grouping has no selection.
        // Offer real destinations in the new scope, without guessing which item to open.
        let mut content = col().gap(px(5.)).p(px(12.));
        if self.bots.active {
            let v = &self.bots;
            for (i, &(p, b)) in v.cards.iter().enumerate() {
                let bot = v.bot_at(p, b);
                let id = bot.key.clone();
                let label = count(Msg::BotsAssigned, v.index(p).stats[b].active);
                content = content.child(
                    control(
                        format!("profile-{i}"),
                        format!("{} · {label}", bot.name),
                        v.bot.as_ref() == Some(&id),
                        c,
                        move |b, _, c| {
                            b.bots.bot = if b.bots.bot.as_ref() == Some(&id) {
                                None
                            } else {
                                Some(id.clone())
                            };
                            b.refresh_bot_filter(c);
                        },
                    )
                    .h(px(36.))
                    .px(px(8.))
                    .gap(px(7.))
                    .child(avatar(bot, 21.))
                    .child(truncate(bot.name.clone(), 12., TEXT))
                    .child(txt(label, 11., SUB)),
                );
            }
            if v.cards.is_empty() {
                content = content.child(self.bot_heading(c));
            }
        } else {
            content = content.child(button(
                "overview-all",
                tr(Msg::MonitorShowAllSessions),
                !self.has_active_group_filter(),
                c,
                |b, w, c| b.clear(w, c),
            ));
            for (i, group) in self.groups_of(c).into_iter().enumerate().take(3) {
                let (name, icon, ink) = monitor::group_meta(i, locale());
                if group.is_empty() {
                    continue;
                }
                content = content.child(
                    control(
                        format!("overview-{i}"),
                        name,
                        self.active_groups()[i],
                        c,
                        move |b, _, c| {
                            b.group_filters.select_only(i);
                            b.share_project_status(c);
                        },
                    )
                    .h(px(36.))
                    .px(px(8.))
                    .gap(px(7.))
                    .child(glyph(icon, ink, 14.))
                    .child(truncate(name, 12., TEXT))
                    .child(mono(group.len().to_string(), 11., SUB)),
                );
            }
        }
        col()
            .bg(rgb(SURFACE))
            .border_l_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .p(px(14.))
                    .flex_none()
                    .child(truncate(
                        tr(if self.bots.active {
                            Msg::BotsActivity
                        } else {
                            Msg::BotsProjects
                        }),
                        14.,
                        TEXT,
                    ))
                    .child(button(
                        "overview-close",
                        tr(Msg::CommonClose),
                        false,
                        c,
                        |b, w, c| {
                            b.bots.overview = false;
                            b.root.focus(w, c);
                        },
                    )),
            )
            .child(scroll("overview-content", content))
    }
    fn project_anchor(&self, c: &App) -> Option<(Key, String, [bool; 5])> {
        let scroll = self.monitor_scroll(c);
        if scroll.offset().y >= px(0.) {
            return None;
        }
        let top = scroll.top_item();
        let (_, key) = self.timeline_keys(c).find(|(index, _)| *index == top)?;
        Some((key, self.query(c), self.group_filters.timeline))
    }

    pub(super) fn switch_grouping(&mut self, by_bot: bool, w: &mut Window, c: &mut Context<Self>) {
        if self.bots.active == by_bot {
            return;
        }
        let open =
            self.monitor_detail_open() && f32::from(w.viewport_size().width) >= COMPACT_BREAKPOINT;
        self.display = false;
        self.range_menu = false;
        self.clear_return_notice();
        self.bots.preferred = by_bot;
        self.bots.action_revision += 1;
        self.bots.overview = false;
        if by_bot {
            self.bots.project_focus = self
                .row_focus
                .iter()
                .find(|(_, f)| f.is_focused(w))
                .map(|(k, _)| k.clone());
            self.bots.project_anchor = self.project_anchor(c);
            self.bots.project_detail = self
                .selected
                .clone()
                .filter(|_| self.detail)
                .map(|key| (key, self.group_filters.timeline));
            self.detail = false;
            self.editing = false;
            self.show_bots(c);
        } else {
            self.bots.active = false;
            // A turn can finish while the user is inspecting bots. Keep the
            // exact open session, even if it just left the Running group.
            self.detail = self
                .bots
                .project_detail
                .take()
                .is_some_and(|(key, filters)| {
                    self.selected.as_ref() == Some(&key)
                        && self.chosen().is_some_and(|s| {
                            s.matches_search(&self.query(c))
                                && (filters == self.group_filters.timeline
                                    || self.enabled(self.session_group(s)))
                        })
                });
            if let Some((key, query, filters)) = self.bots.project_anchor.take()
                && query == self.query(c)
                && filters == self.group_filters.timeline
                && let Some(index) = self.visible_row_index(&key, c)
            {
                let scroll = self.monitor_scroll(c);
                if index != scroll.top_item() {
                    scroll.scroll_to_top_of_item(index);
                }
            }
        }
        self.bots.overview = open && !self.monitor_detail_open();
        self.save_grouping();
        if !self.search.focus_handle(c).is_focused(w) {
            if by_bot {
                self.root.focus(w, c);
            } else {
                if let Some(key) = self.bots.project_focus.take()
                    && self.visible_row_index(&key, c).is_some()
                    && let Some(handle) = self.row_focus.get(&key)
                {
                    handle.focus(w, c);
                } else {
                    self.sync_selected_row(w, c);
                }
            }
        }
    }
    pub(super) fn bot_key(
        &mut self,
        key: &str,
        search: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> bool {
        let v = &mut self.bots;
        if key == "escape" && !search && !self.display && !self.range_menu {
            self.close_bot_detail();
            self.root.focus(w, c);
            return true;
        }
        if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT && v.selection.is_some() {
            return false;
        }
        if search && key != "down" {
            return false;
        }
        let current = v
            .cursor
            .as_ref()
            .and_then(|id| v.lines.iter().position(|&line| v.line_id(line) == *id));
        if key == "enter"
            && self.root.is_focused(w)
            && let Some(i) = current
            && let Line::Event(row) = v.lines[i]
        {
            v.select(v.rows[row]);
            self.root.focus(w, c);
            return true;
        }
        if !matches!(key, "j" | "k" | "up" | "down") {
            return false;
        }
        let mut positions = v
            .lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| matches!(l, Line::Event(_)).then_some(i));
        let next = if search {
            positions.next()
        } else if matches!(key, "up" | "k") {
            current.map_or_else(
                || positions.next(),
                |i| (0..i).rev().find(|&j| matches!(v.lines[j], Line::Event(_))),
            )
        } else {
            positions.find(|&i| current.is_none_or(|j| i > j))
        };
        if let Some(i) = next {
            v.cursor = Some(v.line_id(v.lines[i]));
            let y = -f32::from(v.scroll.offset().y);
            let h = f32::from(v.scroll.bounds().size.height);
            let next = y.min(v.tops[i]).max(v.tops[i + 1] + 8. - h);
            v.scroll.set_offset(point(px(0.), px(-next)));
            self.root.focus(w, c);
        }
        true
    }

    fn session_link(&self, key: &str, source: Option<&str>, id: &str, c: &Context<Self>) -> Div {
        let mut part =
            col()
                .flex_none()
                .gap(px(5.))
                .child(copy_id(key, tr(Msg::BotsSession), id, c));
        if let Some(source) = source
            && let Some(s) = self.data.get_session(source, id)
        {
            let target = (source.to_string(), id.to_string());
            let tokens = aitm::session_clusters::local_session_tokens(s)
                .map(|n| format!(" · {n} {}", tr(Msg::UsageTableTokens)))
                .unwrap_or_default();
            part = part.child(button(
                format!("bots-session-{key}"),
                format!("{source}{tokens}  ›"),
                false,
                c,
                move |b, w, c| b.open_monitor_session(target.clone(), w, c),
            ));
        }
        part
    }
    fn bot_detail(&self, key: Ref, c: &Context<Self>) -> Div {
        let v = &self.bots;
        let (bot, t) = v.get(key);
        let ink = color(bot);
        let snapshot = &v.index(key.p).snapshot;
        let online = snapshot.online && !self.data.is_paused(bot.platform.name());
        let ask = v.task_stats(key).1;
        let start = v.run_start.min(t.runs.len().saturating_sub(1) / 24 * 24);
        let selected = t
            .runs
            .iter()
            .position(|r| Some(&r.id) == v.selected_worker.as_ref());
        let task_id = t.id.split_once('/').map_or(t.id.as_str(), |(_, id)| id);
        let (badge, shade) = state(t.state);
        let next_page = |b: &mut Board| {
            if b.bots.runs >= 24 {
                b.bots.run_start += 24;
                b.bots.detail_scroll.set_offset(Point::default());
            } else {
                b.bots.runs += 16;
            }
        };
        let mut content = col()
            .id("bot-detail-scroll")
            .track_scroll(&v.detail_scroll)
            .overflow_y_scroll()
            .flex_1()
            .p(px(14.))
            .gap(px(8.))
            .child(
                txt(name(t), 16., TEXT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate(),
            )
            .child(
                row()
                    .flex_none()
                    .child(status_pill(
                        if online {
                            badge.into()
                        } else {
                            format!("{} · {badge}", tr(Msg::BotsLastKnown))
                        },
                        if online { shade } else { MUTED },
                        online,
                    ))
                    .child(truncate(kind(t.kind), 12., SUB))
                    .when(ask && t.state != State::NeedsYou, |x| {
                        x.child(tag(tr(Msg::BotsReview), if online { AMBER } else { MUTED }))
                    }),
            )
            .when_some(v.delegation(key), |x, label| {
                x.child(txt(label, 12., TEXT_SOFT).whitespace_normal())
            })
            .when(!online, |x| {
                x.child(pair(tr(Msg::BotsLast), date(snapshot.checked)))
            })
            .child(copy_id(
                "destination",
                if t.chat.is_some() {
                    "chatId"
                } else {
                    kind(t.kind)
                },
                t.chat.as_deref().unwrap_or(task_id),
                c,
            ));
        if let Some(chat) = &t.chat
            && online
            && bot.platform == Platform::Orca
        {
            let id = bot.id.clone();
            let chat = chat.clone();
            content = content.child(
                primary_cta(
                    "bots-open",
                    tr(if ask {
                        Msg::BotsConfirmChat
                    } else {
                        Msg::BotsOpenChat
                    }),
                    None,
                    c,
                    move |b, _, c| {
                        let (id, chat) = (id.clone(), chat.clone());
                        let selected = b.bots.identity();
                        b.bots.action_revision += 1;
                        let revision = b.bots.action_revision;
                        c.spawn(async move |this, c| {
                            let failed = c
                                .background_executor()
                                .spawn(async move { activity::open_chat(&id, &chat).is_err() })
                                .await;
                            let _ = this.update(c, |b, c| {
                                if b.bots.active
                                    && b.bots.action_revision == revision
                                    && b.bots.identity() == selected
                                {
                                    b.bots.failed = failed;
                                    c.notify()
                                }
                            });
                        })
                        .detach();
                    },
                )
                .debug_selector(|| "bot-open-original".into())
                .justify_center(),
            );
        } else {
            content = content.child(
                txt(
                    tr(if online {
                        Msg::BotsNoChat
                    } else {
                        Msg::BotsOfflineChat
                    }),
                    11.5,
                    SUB,
                )
                .whitespace_normal(),
            );
        }
        if v.failed {
            content = content.child(txt(tr(Msg::BotsOpenFailed), 12., AMBER).whitespace_normal());
        }
        if let Some(i) = selected {
            content = content.child(
                txt(
                    format!(
                        "{} · {} {} · {}",
                        tr(Msg::BotsSelected),
                        tr(Msg::BotsWorker),
                        i + 1,
                        t.runs[i].id
                    ),
                    12.,
                    TEXT,
                )
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_normal(),
            );
        }
        if t.kind == Kind::Cron {
            content = content.child(
                txt(cron_summary(t), 12.5, TEXT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_normal(),
            );
        }
        content = content
            .when(t.at > 0, |x| {
                x.child(pair(tr(Msg::LocalLastActivity), date(t.at)))
            })
            .when_some(t.next, |x, n| x.child(pair(tr(Msg::BotsNext), date(n))))
            .when_some(t.end, |x, n| {
                x.child(pair(
                    tr(if t.state == State::Done {
                        Msg::BotsFinished
                    } else {
                        Msg::BotsEndTime
                    }),
                    date(n),
                ))
            })
            .child(
                button(
                    "bots-technical",
                    format!(
                        "{}  {}",
                        if v.technical { "−" } else { "+" },
                        tr(Msg::BotsTechnical)
                    ),
                    v.technical,
                    c,
                    |b, _, _| b.bots.technical = !b.bots.technical,
                )
                .h(px(23.)),
            );
        if v.technical {
            content = content
                .child(txt(name(t), 12., SUB).whitespace_normal())
                .when(t.start > 0, |x| {
                    x.child(pair(tr(Msg::BotsStarted), date(t.start)))
                })
                .when(online, |x| {
                    x.child(pair(tr(Msg::BotsLast), date(snapshot.checked)))
                })
                .when(t.chat.is_some(), |x| {
                    x.child(copy_id("task", kind(t.kind), task_id, c))
                })
                .when_some(t.revision, |x, n| {
                    x.child(pair(tr(Msg::BotsRevision), format!("v{n}")))
                });
            if let Some(parent) = &t.parent {
                content = content.child(copy_id("parent", tr(Msg::AttentionParent), parent, c));
            }
            if let Some(from) = &t.from_bot {
                content = content
                    .child(copy_id("from", tr(Msg::BotsSent), from, c))
                    .child(copy_id("to", tr(Msg::BotsReceived), &bot.id, c));
            }
            if let Some(id) = &t.session {
                content = content.child(self.session_link("session", t.provider.as_deref(), id, c));
            }
            if t.changes.len() > 1 {
                content = content.child(heading(tr(Msg::BotsHistory)));
                for &(time, s) in t.changes.iter().rev() {
                    let (caption, _) = state(s);
                    content = content.child(pair(caption, date(time)));
                }
            }
        }
        if !t.runs.is_empty() {
            content = content.child(
                row()
                    .flex_none()
                    .child(heading(format!(
                        "{}   {}–{} / {}",
                        tr(Msg::BotsRecords),
                        start + 1,
                        (start + v.runs).min(t.runs.len()),
                        t.runs.len()
                    )))
                    .child(div().flex_1())
                    .when(start > 0, |x| {
                        x.child(
                            button("bots-earlier", "‹", false, c, |b, _, _| {
                                b.bots.run_start = b.bots.run_start.saturating_sub(24);
                                b.bots.detail_scroll.set_offset(Point::default());
                            })
                            .aria_label(tr(Msg::CommonPrevious)),
                        )
                    })
                    .when(t.runs.len() > start + v.runs, |x| {
                        x.child(button(
                            "bots-more",
                            tr(if v.runs >= 24 {
                                Msg::CommonNext
                            } else {
                                Msg::BotsMore
                            }),
                            false,
                            c,
                            move |b, _, _| next_page(b),
                        ))
                    }),
            );
        }
        for (i, r) in t.runs.iter().enumerate().skip(start).take(v.runs) {
            let source = match t.kind {
                Kind::Cron if !r.is_ledger_execution() => tr(Msg::BotsSessionOnly).to_string(),
                Kind::Cron if r.session.is_some() => {
                    format!("{} + {}", tr(Msg::BotsLedger), tr(Msg::BotsSession))
                }
                Kind::Cron => tr(Msg::BotsLedger).to_owned(),
                Kind::Item | Kind::Worker => format!("{} {}", tr(Msg::BotsWorker), i + 1),
                _ => kind(t.kind).to_owned(),
            };
            let chosen = selected == Some(i);
            let tone = if online { state(r.state).1 } else { MUTED };
            let mut entry = col()
                .flex_none()
                .gap(px(5.))
                .py(px(8.))
                .border_t_1()
                .border_color(rgb(LINE))
                .when(chosen, |x| x.bg(tint(ink, 0.1)).px(px(7.)))
                .child(
                    row()
                        .flex_none()
                        .when(chosen, |x| x.child(glyph("check", TEXT, 13.)))
                        .child(
                            txt(source, 11.5, TEXT)
                                .flex_1()
                                .min_w_0()
                                .whitespace_normal(),
                        )
                        .child(txt(state(r.state).0, 11.5, tone)),
                )
                .child(pair(tr(Msg::BotsStarted), date(r.start)));
            if let Some(end) = r.end {
                entry = entry.child(pair(
                    tr(if r.state == State::Done {
                        Msg::BotsFinished
                    } else {
                        Msg::BotsEndTime
                    }),
                    date(end),
                ));
            }
            if v.technical {
                entry = entry.child(copy_id(
                    &format!("run-{i}"),
                    "ID",
                    r.id.strip_prefix("execution/")
                        .or_else(|| r.id.strip_prefix("session/"))
                        .unwrap_or(&r.id),
                    c,
                ));
                if let Some(id) = &r.task_id {
                    entry = entry.child(copy_id(&format!("tid-{i}"), "taskId", id, c));
                }
                if let Some(id) = &r.run_id
                    && t.kind != Kind::Cron
                {
                    entry = entry.child(copy_id(&format!("rid-{i}"), "runId", id, c));
                }
                if let Some(id) = &r.session
                    && t.session.as_ref() != Some(id)
                    && !r.id.starts_with("session/")
                {
                    entry = entry.child(self.session_link(
                        &format!("sid-{i}"),
                        r.provider.as_deref(),
                        id,
                        c,
                    ));
                }
                for (j, id) in r.additional_sessions.iter().enumerate() {
                    entry = entry.child(self.session_link(&format!("sid-{i}-{j}"), None, id, c));
                }
            }
            if let Some(tokens) = r.usage.tokens {
                entry = entry.child(pair(tr(Msg::UsageTableTokens), tokens.to_string()));
            }
            let (m, cost) = if let Some(n) = r.usage.actual {
                (Msg::BotsCost, format!("${n:.4}"))
            } else if let Some(n) = r.usage.estimate {
                (Msg::BotsEstimated, format!("≈ ${n:.4}"))
            } else {
                (Msg::CommonCostUsd, tr(Msg::BotsUnavailable).to_owned())
            };
            if v.technical || r.usage.actual.is_some() || r.usage.estimate.is_some() {
                entry = entry.child(pair(tr(m), cost));
            }
            content = content.child(entry);
        }
        if t.runs.len() > start + v.runs {
            content = content.child(button(
                "bots-more-bottom",
                tr(if v.runs >= 24 {
                    Msg::CommonNext
                } else {
                    Msg::BotsMore
                }),
                false,
                c,
                move |b, _, _| next_page(b),
            ));
        }
        col()
            .bg(rgb(SURFACE))
            .border_l_1()
            .border_color(rgb(LINE))
            .child(
                row()
                    .flex_none()
                    .p(px(14.))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .child(avatar(bot, 27.))
                    .child(truncate(
                        format!("{}   /   {}", bot.platform.name(), bot.name),
                        13.,
                        ink,
                    ))
                    .child(button(
                        "bots-close",
                        tr(Msg::CommonClose),
                        false,
                        c,
                        |b, w, c| {
                            b.bots.selection = None;
                            b.root.focus(w, c);
                        },
                    )),
            )
            .child(content)
    }
}
fn track_end(start: i64, end: Option<i64>, live: bool, now: i64) -> Option<i64> {
    end.or_else(|| live.then_some(now))
        .filter(|&t| t > start && t <= now)
}

// Observed intervals use exactly the same clipped domain as session marks.
fn bot_track(
    time: WindowRange,
    start: i64,
    end: Option<i64>,
    at: i64,
    live: bool,
    (status, ink): (&str, u32),
) -> Div {
    let mut track = div().relative().flex_1().min_w_0().h_full();
    let until = track_end(start, end, live, time.at);
    let mark = if start > 0 { start } else { at };
    let mut visible = false;
    if mark > 0
        && mark <= time.at
        && let Some(g) = monitor::segment_geometry(
            mark,
            until.unwrap_or(mark),
            until.is_none() || start <= 0,
            time.start,
            time.end,
        )
    {
        visible = true;
        track = track.child(
            div()
                .absolute()
                .left(relative(g.left))
                .top(px(ROW / 2. - 2.))
                .h(px(4.))
                .rounded_full()
                .bg(rgb(if live && time.following { ACCENT } else { ink }))
                .when(g.ended, |d| d.size(px(6.)).ml(px(-3.)).mt(px(-1.)))
                .when(!g.ended, |d| d.w(relative(g.width)).min_w(px(1.))),
        );
    }
    if at != mark
        && at > 0
        && at <= time.at
        && let Some(g) = monitor::segment_geometry(at, at, true, time.start, time.end)
    {
        visible = true;
        track = track.child(
            div()
                .absolute()
                .left(relative(g.left))
                .ml(px(-3.))
                .top(px(ROW / 2. - 3.))
                .size(px(6.))
                .rounded_full()
                .bg(rgb(ink)),
        );
    }
    if live && time.following {
        track = track.child(
            div()
                .absolute()
                .right(px(-5.))
                .top(px(ROW / 2. - 5.))
                .size(px(10.))
                .rounded_full()
                .bg(rgb(BG))
                .border_2()
                .border_color(rgb(ACCENT)),
        );
    } else {
        let label = if time.following {
            status.into()
        } else {
            format!("{} · {status}", tr(Msg::MonitorNow))
        };
        track = track.child(
            txt(label, 11.5, ink)
                .absolute()
                .right(px(7.))
                .top(px(if visible { 0. } else { 9. }))
                .max_w(relative(0.94))
                .truncate(),
        );
    }
    track
}
fn pair(label: &'static str, value: String) -> Div {
    row()
        .flex_none()
        .justify_between()
        .child(txt(label, 11.5, MUTED))
        .child(mono(value, 11.5, TEXT_SOFT))
}
fn heading(s: impl Into<SharedString>) -> Div {
    txt(s, 12., TEXT)
        .mt(px(6.))
        .font_weight(FontWeight::SEMIBOLD)
}
fn copy_id(key: &str, label: &'static str, id: &str, c: &Context<Board>) -> Div {
    let value = id.to_string();
    row()
        .flex_none()
        .gap(px(6.))
        .child(txt(label, 11., MUTED))
        .child(mono(value.clone(), 11., SUB).min_w_0().flex_1().truncate())
        .child(
            button(
                format!("bots-copy-{key}"),
                tr(Msg::UsageTableCopyId),
                false,
                c,
                move |_, _, c| c.write_to_clipboard(ClipboardItem::new_string(value.clone())),
            )
            .debug_selector(move || format!("bot-copy-{key}"))
            .h(px(22.))
            .px(px(6.))
            .text_size(px(10.5)),
        )
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    fn projection() -> Index {
        let bots = (0..16)
            .map(|i| Bot {
                key: format!("scope:{i}"),
                name: format!("Example {i}"),
                id: i.to_string(),
                platform: Platform::Orca,
                paused: false,
                chats: 1,
                tasks: (0..100)
                    .map(|j| Task {
                        id: format!("item/{j}"),
                        title: "Test item".repeat(10),
                        at: 1000 + j,
                        state: match j {
                            0 => State::NeedsYou,
                            1 => State::Running,
                            2 => State::Waiting,
                            _ => State::Done,
                        },
                        ..Default::default()
                    })
                    .collect(),
            })
            .collect();
        Index::new(Arc::new(activity::Snapshot {
            bots,
            online: true,
            checked: 1,
        }))
    }
    #[core::prelude::v1::test]
    fn filters_do_not_join_equal_ids_or_turn_external_wait_into_review() {
        let mut v = View::default();
        v.sources[0] = Some(projection());
        v.rebuild("", None);
        assert_eq!((v.rows.len(), v.asks.len()), (16, 16));
        v.select(v.rows[0]);
        let identity = v.identity();
        v.history = true;
        v.rebuild("", identity.clone());
        assert_eq!(v.identity(), identity);
        assert_eq!(v.rows.len(), 1600);
        v.bot = Some("scope:1".into());
        v.rebuild("", identity);
        assert!(v.selection.is_none());
        assert_eq!(v.rows.len(), 100);
        v.rebuild("missing", None);
        assert!(v.rows.is_empty() && v.asks.is_empty());
    }
    #[core::prelude::v1::test]
    fn delayed_card_action_does_not_target_a_reordered_or_replaced_bot() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        app.open_window(size(px(1060.), px(760.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.bots.sources[0] = Some(projection());
            b.refresh_bot_filter(c);
            let old = b.bots.bot_at(0, 0).key.clone();
            let mut refreshed = (*b.bots.index(0).snapshot).clone();
            refreshed.bots.swap(0, 1);
            b.bots.sources[0] = Some(Index::new(Arc::new(refreshed.clone())));
            b.refresh_bot_filter(c);
            b.activate_bot_card(0, &old, c);
            assert!(b.bots.bot.is_none());
            refreshed.bots.truncate(1);
            b.bots.sources[0] = Some(Index::new(Arc::new(refreshed)));
            b.refresh_bot_filter(c);
            b.activate_bot_card(0, &old, c);
            assert!(b.bots.bot.is_none());
            b.activate_bot_card(0, "scope:1", c);
            assert_eq!(b.bots.bot.as_deref(), Some("scope:1"));
            b
        });
    }

    #[core::prelude::v1::test]
    fn model_filters_only_match_the_qualified_session() {
        let mut snap = (*projection().snapshot).clone();
        snap.bots.truncate(1);
        let tasks = &mut snap.bots[0].tasks;
        for (i, source) in ["Codex", "Claude Code"].into_iter().enumerate() {
            tasks[i].provider = Some(source.into());
            tasks[i].session = Some("shared".into());
        }
        let mut v = View {
            history: true,
            model: Some("model".into()),
            matching_sessions: [("Codex".into(), "shared".into())].into(),
            sources: [Some(Index::new(Arc::new(snap))), None],
            ..Default::default()
        };
        v.rebuild("", None);
        assert_eq!((v.rows.len(), v.asks.len()), (1, 1));
        v.provider = Some("Claude Code".into());
        v.rebuild("", None);
        assert!(v.rows.is_empty() && v.asks.is_empty());
    }

    #[core::prelude::v1::test]
    fn delegation_has_one_receiver_and_two_filtered_perspectives() {
        let mut snap = (*projection().snapshot).clone();
        snap.bots.truncate(2);
        snap.bots[0].name = "Atlas".into();
        snap.bots[1].name = "Orbit".into();
        let task = &mut snap.bots[1].tasks[1];
        task.from_bot = Some("0".into());
        task.title = "Verify".into();
        task.runs.push(activity::Run {
            id: "dispatch".into(),
            state: State::Running,
            ..Default::default()
        });
        let mut v = View::default();
        v.sources[0] = Some(Index::new(Arc::new(snap)));
        for (filter, role, children) in [
            (Some("scope:0"), Msg::BotsSent, 0),
            (Some("scope:1"), Msg::BotsReceived, 1),
            (None, Msg::BotsDelegation, 1),
        ] {
            v.bot = filter.map(String::from);
            v.rebuild("verify", None);
            assert_eq!(v.rows.len(), 1 + children);
            let key = v.rows[0].key;
            assert_eq!(v.get(key).0.name, "Orbit");
            assert_eq!(
                v.delegation(key).unwrap(),
                format!("Atlas → Orbit  ·  {}", tr(role))
            );
            assert_eq!(
                (v.index(0).stats[0].active, v.index(0).stats[1].active),
                (1, 1)
            );
            assert_eq!(v.rows.iter().filter(|e| e.worker.is_none()).count(), 1);
        }
    }
    #[core::prelude::v1::test]
    fn running_counts_items_once_and_only_live_workers_extend_to_now() {
        let mut snap = (*projection().snapshot).clone();
        snap.bots.truncate(1);
        let tasks = &mut snap.bots[0].tasks;
        tasks.truncate(3);
        for (i, state) in [State::Done, State::Unknown, State::Running]
            .into_iter()
            .enumerate()
        {
            let t = &mut tasks[i];
            t.state = State::Done;
            t.end = Some(80);
            t.provider = Some("Codex".into());
            t.runs = vec![activity::Run {
                id: format!("dispatch-{i}"),
                provider: Some("Claude Code".into()),
                state,
                start: if state == State::Unknown { 0 } else { 10 },
                end: (state == State::Done).then_some(50),
                ..Default::default()
            }];
        }
        let mut v = View::default();
        v.sources[0] = Some(Index::new(Arc::new(snap)));
        v.rebuild("", None);
        assert_eq!((v.total, v.running, v.rows.len()), (3, 1, 2));
        assert!(matches!(v.lines[0], Line::Header(_, 1)));
        assert_eq!(v.task_stats(v.rows[0].key), (true, false, 1));
        assert_eq!(v.rows[1].worker, Some(0));
        v.provider = Some("Codex".into());
        v.rebuild("", None);
        assert_eq!((v.total, v.running, v.rows.len()), (3, 0, 0));
        v.provider = None;
        v.history = true;
        v.rebuild("", None);
        assert_eq!((v.running, v.rows.len()), (1, 6));
        assert!(matches!(v.lines[0], Line::Header(_, 3)));
        let intervals = v.index(0).snapshot.bots[0]
            .tasks
            .iter()
            .map(|t| {
                let r = &t.runs[0];
                track_end(r.start, r.end, r.state == State::Running, 100)
            })
            .collect::<Vec<_>>();
        assert_eq!(intervals, [Some(50), None, Some(100)]);
        assert!(monitor::segment_geometry(10, 50, false, 85, 100).is_none());
        assert_eq!(
            monitor::segment_geometry(10, 100, false, 85, 100)
                .unwrap()
                .width,
            1.
        );
    }
    #[core::prelude::v1::test]
    fn worker_families_stay_together_across_refresh_and_offline_sources() {
        let mut snap = (*projection().snapshot).clone();
        for b in &mut snap.bots {
            b.tasks[1].runs = (0..2)
                .map(|i| activity::Run {
                    id: format!("run-{i}"),
                    state: State::Running,
                    ..Default::default()
                })
                .collect();
        }
        let mut v = View::default();
        for online in [true, false] {
            snap.online = online;
            v.sources[0] = Some(Index::new(Arc::new(snap.clone())));
            v.rebuild("", None);
            assert_eq!(v.rows.len(), 48);
            assert!(v.asks.iter().all(|e| e.depth == 0));
            for family in v.rows.as_chunks::<3>().0 {
                assert_eq!(family[0].worker, None);
                assert_eq!(family.each_ref().map(|e| e.depth), [0, 1, 1]);
                for e in family {
                    assert_eq!(e.key, family[0].key);
                }
            }
            v.select(v.rows[2]);
            v.rebuild("", v.identity());
            assert_eq!(v.selected_worker.as_deref(), Some("run-1"));
        }
    }
    #[core::prelude::v1::test]
    fn localized_virtual_timeline_fits_compact_and_wide() {
        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                for (width, height) in [(820., 540.), (1280., 800.)] {
                    let mut app = TestAppContext::single();
                    app.update(gpui::init);
                    let window = app.open_window(size(px(width), px(height)), |w, c| {
                        let feed = c.new(|_| Feed::new());
                        let updater = c.new(|_| update::Updater::new());
                        let mut b = Board::new(w, c, &feed, &updater);
                        b.page = Page::Monitor;

                        b.reduced = true;
                        b.status = None;
                        b.bots.active = true;
                        b.bots.history = true;
                        b.bots.sources[0] = Some(projection());
                        b.bots.rebuild("", None);
                        b
                    });
                    let mut cx = VisualTestContext::from_window(window.into(), &app);
                    virtual_rows::GENERATED.with(|x| x.set(0));
                    cx.update(|w, c| w.draw(c).clear(c));
                    for id in [
                        "view-projects",
                        "view-bots",
                        "timeline-axis",
                        "bot-event-false-0",
                    ] {
                        let r = cx
                            .debug_bounds(id)
                            .unwrap_or_else(|| panic!("{loc:?} {id}"));
                        assert!(
                            r.left() >= px(0.)
                                && r.right() <= px(width + 1.)
                                && r.top() < px(height),
                            "{loc:?} {id} {r:?}"
                        );
                    }
                    assert!(virtual_rows::GENERATED.with(|x| x.get()) < 100);
                    window
                        .update(&mut app, |b, _, c| {
                            let mut snap = (*b.bots.index(0).snapshot).clone();
                            snap.bots[0].name = "A very long selected bot name".repeat(4);
                            snap.bots[0].tasks[0].chat = Some("opaque".repeat(40));
                            b.bots.sources[0] = Some(Index::new(Arc::new(snap)));
                            b.bots.bot = Some("scope:0".into());
                            b.bots.rebuild("", None);
                            b.bots.select(b.bots.asks[0]);
                            c.notify();
                        })
                        .unwrap();
                    cx.update(|w, c| w.draw(c).clear(c));
                    for id in ["bot-copy-destination", "bot-open-original"] {
                        let r = cx
                            .debug_bounds(id)
                            .unwrap_or_else(|| panic!("{loc:?} {id}"));
                        assert!(
                            r.left() >= px(0.)
                                && r.right() <= px(width + 1.)
                                && r.top() >= px(0.)
                                && r.bottom() <= px(height - 22.)
                                && r.size.width > px(20.),
                            "{loc:?} {id} {r:?}"
                        );
                    }
                }
            });
        }
    }
    #[core::prelude::v1::test]
    fn group_switch_keeps_clock_controls_scroll_focus_and_inspector_geometry() {
        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                for (width, height) in [(820., 540.), (1020., 640.), (1440., 900.)] {
                    let mut app = TestAppContext::single();
                    app.update(gpui::init);
                    let window = app.open_window(size(px(width), px(height)), |w, c| {
                        let feed = c.new(|_| Feed::new());
                        let updater = c.new(|_| update::Updater::new());
                        let mut b = Board::new(w, c, &feed, &updater);
                        b.page = Page::Monitor;
                        b.status = None;
                        b.reduced = true;
                        b.end = Some(now() - 600_000);
                        b.bots.started = true;
                        b.bots.sources[0] = Some(projection());
                        b.bots.rebuild("", None);
                        b.group_filters.clear();
                        let sessions = (0..120)
                            .map(|i| Session {
                                source: "Codex".into(),
                                id: format!("qa-{i:03}"),
                                title: Some(format!(
                                    "{i:03} · {}",
                                    "Workspace with long names ".repeat(8)
                                )),
                                local: Some(aitm::telemetry::LocalDetails {
                                    project: Some(format!("/sample/project-{:02}", i / 6)),
                                    ..Default::default()
                                }),
                                ..Default::default()
                            })
                            .collect();
                        b.data = Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                            sessions,
                            ..Default::default()
                        }));
                        b
                    });
                    let mut cx = VisualTestContext::from_window(window.into(), &app);
                    let draw = |cx: &mut VisualTestContext| cx.update(|w, c| w.draw(c).clear(c));
                    let frame = |cx: &mut VisualTestContext| {
                        [
                            "view-projects",
                            "view-bots",
                            "pan-left",
                            "time-range",
                            "timeline-axis",
                            "timeline-guides",
                            "board-rows",
                        ]
                        .map(|id| {
                            cx.debug_bounds(id)
                                .unwrap_or_else(|| panic!("{id} {loc:?} {width}"))
                        })
                    };
                    draw(&mut cx);
                    let original = frame(&mut cx);
                    let viewport = original[6];
                    cx.simulate_event(ScrollEvent {
                        position: viewport.center(),
                        delta: ScrollDelta::Pixels(point(px(0.), px(-330.))),
                        ..Default::default()
                    });
                    draw(&mut cx);
                    let (pinned, offset) = window
                        .update(&mut app, |b, w, c| {
                            let k = ("Codex".into(), "qa-010".into());
                            b.selected = Some(k.clone());
                            b.row_focus[&k].focus(w, c);
                            b.collapsed_projects.insert("/sample/project-19".into());
                            (b.end, b.monitor_scroll(c).offset())
                        })
                        .unwrap();
                    assert!(offset.y < px(0.));
                    for bots in [true, false, true, false] {
                        window
                            .update(&mut app, |b, w, c| {
                                b.switch_grouping(bots, w, c);
                                c.notify();
                            })
                            .unwrap();
                        draw(&mut cx);
                        assert_eq!(frame(&mut cx), original, "{loc:?} {width} bots={bots}");
                        window
                            .update(&mut app, |b, w, c| {
                                assert_eq!(b.end, pinned);
                                if !bots {
                                    assert_eq!(b.monitor_scroll(c).offset(), offset);
                                    assert!(b.collapsed_projects.contains("/sample/project-19"));
                                    assert!(
                                        b.row_focus[b.selected.as_ref().unwrap()].is_focused(w)
                                    );
                                }
                            })
                            .unwrap();
                    }
                    println!(
                        "frame {loc:?} {width}x{height} grouping={:?} range={:?} axis={:?} viewport={viewport:?} restored_y={:?}",
                        original[0], original[3], original[4], offset.y
                    );
                    if width < COMPACT_BREAKPOINT {
                        continue;
                    }
                    window
                        .update(&mut app, |b, _, c| {
                            b.select(b.selected.clone().unwrap());
                            c.notify();
                        })
                        .unwrap();
                    draw(&mut cx);
                    let inspector = frame(&mut cx);
                    assert_eq!(
                        inspector[6].right(),
                        px(width - detail_sidebar_width(width))
                    );
                    for bots in [true, false] {
                        window
                            .update(&mut app, |b, w, c| {
                                b.switch_grouping(bots, w, c);
                                if bots {
                                    assert!(
                                        b.bots.overview && !b.detail && b.bots.selection.is_none()
                                    );
                                    b.bots.select(b.bots.rows[0]);
                                } else {
                                    assert!(b.detail);
                                    assert_eq!(b.chosen().unwrap().id, "qa-010");
                                }
                                c.notify();
                            })
                            .unwrap();
                        draw(&mut cx);
                        assert_eq!(frame(&mut cx), inspector, "detail {loc:?} {width}");
                    }
                    println!(
                        "detail {loc:?} {width}x{height} axis={:?} viewport={:?}",
                        inspector[4], inspector[6]
                    );
                }
            });
        }
    }

    #[core::prelude::v1::test]
    fn status_change_while_away_does_not_drop_or_retarget_the_inspector() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(1440.), px(900.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.page = Page::Monitor;
            b.status = None;
            b.bots.started = true;
            b
        });
        window
            .update(&mut app, |b, w, c| {
                let snapshot = |state| {
                    Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                        sessions: vec![
                            Session {
                                source: "Codex".into(),
                                id: "same".into(),
                                observers: [("fixture".into(), true)].into(),
                                observed: [("fixture".into(), now())].into(),
                                agent_state: Some(state),
                                agent_state_at: now(),
                                ..Default::default()
                            },
                            Session {
                                source: "Hermes".into(),
                                id: "same".into(),
                                ..Default::default()
                            },
                        ],
                        ..Default::default()
                    }))
                };
                let key = ("Codex".into(), "same".into());
                b.data = snapshot(aitm::AgentState::Working);
                b.select(key.clone());
                assert!(b.visible_row_index(&key, c).is_some());
                b.switch_grouping(true, w, c);
                b.data = snapshot(aitm::AgentState::Done);
                b.switch_grouping(false, w, c);
                assert!(b.visible_row_index(&key, c).is_none());
                assert!(b.detail && !b.bots.overview);
                assert_eq!(b.chosen().unwrap().source, "Codex");
                b.switch_grouping(true, w, c);
                b.selected = Some(("Hermes".into(), "same".into()));
                b.switch_grouping(false, w, c);
                assert!(!b.detail);
            })
            .unwrap();
    }

    #[core::prelude::v1::test]
    fn malformed_preferences_and_legacy_toggle_are_non_destructive() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = dir.join("show-timeline");
        assert!(Preferences::load(&dir).is_none());
        std::fs::write(&legacy, b"1").unwrap();
        assert!(Preferences::load(&dir).is_none());
        let path = dir.join(PREFERENCES);
        std::fs::write(&path, b"{").unwrap();
        assert!(Preferences::load(&dir).is_none());
        let mut prefs = Preferences {
            by_bot: true,
            history: true,
            review: false,
            platform: Some(1),
            filters: [false; 5],
        };
        std::fs::write(&path, serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert!(Preferences::load(&dir).unwrap().by_bot);
        prefs.platform = Some(8);
        std::fs::write(&path, serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert!(Preferences::load(&dir).is_none());
        assert_eq!(std::fs::read(&legacy).unwrap(), b"1");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
