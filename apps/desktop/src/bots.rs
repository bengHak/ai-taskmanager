//! Read-only task board and session explorer inspector.
mod drawer;
mod kanban;
use super::*;
use aitm::bot_activity::{
    self as activity, Assignment, Bot, Collector, Kind, Platform, State, Task,
};
use kanban::*;
use std::sync::Arc;

const COLORS: [u32; 12] = [
    0x69dfc0, 0xffad76, 0xb39aff, 0x69b6ff, 0xf58ab7, 0xb4da73, 0xf3c460, 0x73d4ec, 0xff8888,
    0x89a7ff, 0xc990e5, 0x75d995,
];

fn color(b: &Bot) -> u32 {
    if b.assignment != Assignment::Assigned {
        return MUTED;
    }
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
fn detail_title(t: &Task) -> String {
    if t.title.is_empty() {
        kind(t.kind).to_owned()
    } else {
        t.title.clone()
    }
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
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Ref {
    p: usize,
    b: usize,
    t: usize,
}
#[derive(Clone, Copy, Debug)]
struct Event {
    key: Ref,
    worker: Option<usize>,
}
impl Event {
    fn task(key: Ref) -> Self {
        Self { key, worker: None }
    }
}
#[derive(Default)]
struct Index {
    snapshot: Arc<activity::Snapshot>,
    stats: Vec<Stats>,
}
#[derive(Default)]
struct Stats {
    tasks: Vec<(bool, bool, usize)>,
}
impl Index {
    fn new(snapshot: Arc<activity::Snapshot>) -> Self {
        let stats = snapshot
            .bots
            .iter()
            .map(|b| {
                let mut s = Stats::default();
                for t in &b.tasks {
                    let running = t.running();
                    let ask = t.needs_you();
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
    #[serde(default)]
    kanban: bool,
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

#[derive(Default)]
pub(super) struct View {
    pub project_detail: Option<(Key, [bool; 5])>,
    project_focus: Option<Key>,
    project_anchor: Option<(Key, String, [bool; 5])>,
    pub overview: bool,
    pub preferred: bool,
    mode: Mode,
    dense: bool,
    outside: usize,
    restore_period: Option<(i64, Mode, Option<usize>)>,
    lanes: [Lane; 5],
    focused_lane: Option<usize>,
    expanded: BTreeSet<Key>,
    children: BTreeMap<Ref, Vec<usize>>,
    related: BTreeMap<String, usize>,
    paused: [bool; 2],
    minutes: Option<i64>,
    cursor: Option<EventId>,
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
    cards: Vec<(usize, usize)>,
    offset: usize,
    selection: Option<Ref>,
    selected_worker: Option<String>,

    technical: bool,
    runs: usize,
    run_start: usize,

    layers: Option<drawer::Layers>,
    closing: bool,
    detail_scroll: ScrollHandle,
    failed: bool,
}
impl View {
    pub(super) fn scroll(&self) -> &ScrollHandle {
        &self.lanes[self.current_lane()].scroll
    }
    pub(super) fn filtered(&self) -> bool {
        self.bot.is_some() || self.platform.is_some() || self.minutes.is_some()
    }
    pub(super) fn filter(
        &self,
        id: Option<usize>,
    ) -> Option<(&'static str, u32, String, bool, String)> {
        let (msg, ink, n, on, id) = match id {
            None => (
                Msg::CommonAll,
                SUB,
                self.lanes.iter().map(Lane::count).sum::<usize>(),
                self.mode == Mode::All,
                "bots-history-1",
            ),
            Some(1) => (
                Msg::CommonRunning,
                ACCENT,
                self.lanes[RUNNING].count(),
                self.mode == Mode::Running,
                "bots-history-0",
            ),
            Some(0) => (
                Msg::BotsReview,
                AMBER,
                self.lanes[REVIEW].count(),
                self.mode == Mode::Review,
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
        self.closing = false;
        self.selection = None;
        self.selected_worker = None;
        self.cursor = None;
        self.focused_lane = None;
        self.reset_pages();
        self.failed = false;
    }
    fn select(&mut self, e: Event) {
        self.closing = false;
        self.cursor = Some(self.event_id(e));
        self.action_revision += 1;
        self.overview = false;
        self.selection = Some(e.key);
        self.focused_lane = Some(self.lane_for(e.key));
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
            sender.map_or_else(|| from.clone(), |bot| self.bot_label(bot)),
            self.bot_label(recipient),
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
}
impl Board {
    pub(super) fn restore_grouping(&mut self) {
        let Some(prefs) = aitm::ipc::dir().ok().and_then(|d| Preferences::load(&d)) else {
            return;
        };
        self.group_filters.timeline = prefs.filters;
        self.bots.preferred = prefs.by_bot;
        self.bots.platform = prefs.platform;
        self.bots.mode = if prefs.review {
            Mode::Review
        } else if prefs.kanban && !prefs.history {
            Mode::Running
        } else {
            Mode::All
        };
    }
    pub(super) fn save_grouping(&self) {
        if cfg!(test) {
            return;
        }
        if let Ok(dir) = aitm::ipc::dir() {
            // A temporary visit to out-of-range requests must not replace
            // the status the user selected for the next launch.
            let saved_mode = self
                .bots
                .restore_period
                .map_or(self.bots.mode, |(_, mode, _)| mode);
            let prefs = Preferences {
                by_bot: self.bots.preferred,
                filters: self.group_filters.saved_filters(),
                kanban: true,
                history: saved_mode == Mode::All,
                review: saved_mode == Mode::Review,
                platform: self.bots.platform,
            };
            if let Ok(bytes) = serde_json::to_vec(&prefs) {
                let _ = std::fs::write(dir.join(PREFERENCES), bytes);
            }
        }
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
            && index
                .snapshot
                .bots
                .iter()
                .filter(|b| b.assignment == Assignment::Assigned)
                .count()
                == 1
            && let Some(profile) = index.snapshot.bots.iter().position(|b| b.id == "default")
        {
            for (i, t) in index.snapshot.bots[profile].tasks.iter().enumerate() {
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
                    index.stats[profile].tasks[i].1 = true;
                }
            }
        }
        let selected = self.bots.identity();
        let v = &self.bots;
        let anchors = v.anchors();
        if v.sources[p]
            .as_ref()
            .is_some_and(|old| old.snapshot.checked > index.snapshot.checked)
        {
            return;
        }
        self.bots.sources[p] = Some(index);
        self.sync_bot_pause();
        let q = self.query(c);
        self.bots.rebuild(&q, selected);
        self.bots.restore_anchors(anchors);
        c.notify();
    }
    // A provider is required to join a bot execution to a monitored model.
    // IDs alone can be reused by other clients.
    pub(super) fn sync_bot_models(&mut self, c: &Context<Self>) {
        if !self.bots.active {
            return;
        }
        let matches = self.matching_bot_sessions();
        if self.sync_bot_pause() || self.bots.matching_sessions != matches {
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
        self.sync_bot_pause();
        self.bots.provider.clone_from(&self.source);
        self.bots.model.clone_from(&self.model);
        self.bots.matching_sessions = self.matching_bot_sessions();
        let q = self.query(c);
        self.bots.reset();
        self.bots.rebuild(&q, None);
    }
    pub(super) fn set_bot_status(&mut self, id: Option<usize>, c: &Context<Self>) {
        let mode = match id {
            Some(0) => Mode::Review,
            Some(1) => Mode::Running,
            _ => Mode::All,
        };
        if self.bots.mode == mode {
            return;
        }
        self.bots.change_mode(mode, &self.query(c));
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
                    format!("{} · {}", v.bot_label(bot), tr(Msg::BotsClearFilter)),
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
                .child(truncate(v.bot_label(bot), 12., TEXT))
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
            let label = v.bot_label(bot);
            let n = v.related.get(&bot.key).copied().unwrap_or(0);
            let ink = color(bot);
            let key = bot.key.clone();
            let on = v.bot.as_ref() == Some(&key);
            let live = v.index(p).snapshot.online && !self.data.is_paused(bot.platform.name());
            let caption = if !live {
                tr(Msg::BotsLastKnown)
            } else if bot.paused {
                tr(Msg::BotsPaused)
            } else {
                bot.platform.name()
            };
            strip = strip.child(
                raw_control(
                    format!("bots-card-{i}"),
                    format!(
                        "{} / {} · {} · {}",
                        bot.platform.name(),
                        label,
                        count(Msg::BotsRelated, n),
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
                                .child(truncate(label, 13., TEXT).font_weight(FontWeight::SEMIBOLD))
                                .when_some(
                                    provider_icon::source_icon_opt(bot.platform.name(), 13.),
                                    |x, icon| x.child(icon),
                                )
                                .child(txt(n.to_string(), 10.5, SUB).font_weight(FontWeight::BOLD)),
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
                    format!("{} · {}", v.bot_label(bot), tr(Msg::BotsClearFilter)),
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
                .child(truncate(v.bot_label(bot), 11.5, TEXT))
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
    pub(super) fn monitor_detail_open(&self) -> bool {
        self.detail
            || (self.page == Page::Monitor && (self.bots.overview || self.bot_detail_open()))
    }
    pub(super) fn bot_detail_open(&self) -> bool {
        self.bots.active && self.bots.selection.is_some() && !self.bots.closing
    }
    pub(super) fn close_bot_detail(&mut self) {
        // Retain the live (identity-checked) selection until the last exit frame.
        // Revealing a partially visible card here would move the board.
        self.bots.closing = self.bots.selection.is_some();
        if let Some(key) = self.bots.selection
            && self
                .bots
                .cursor
                .as_ref()
                .is_some_and(|(bot, task, worker)| {
                    let (owner, item) = self.bots.get(key);
                    *bot == owner.key && *task == item.id && *worker == self.bots.selected_worker
                })
        {
            self.bots.restore_hidden_cursor();
        }
        self.bots.overview = false;
    }
    pub(super) fn monitor_side_panel(&self, c: &Context<Self>) -> Div {
        if self.bots.active
            && let Some(key) = self.bots.selection
        {
            return self.bot_detail(key, c);
        }
        // Offer real destinations when the other grouping has no selection.
        let mut content = col().gap(px(5.)).p(px(12.));
        if self.bots.active {
            let v = &self.bots;
            for (i, &(p, b)) in v.cards.iter().enumerate() {
                let bot = v.bot_at(p, b);
                let id = bot.key.clone();
                let label = count(
                    Msg::BotsRelated,
                    v.related.get(&bot.key).copied().unwrap_or(0),
                );
                content = content.child(
                    control(
                        format!("profile-{i}"),
                        format!("{} · {label}", v.bot_label(bot)),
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
                    .child(truncate(v.bot_label(bot), 12., TEXT))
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
                        move |b, _, _| {
                            b.group_filters.select_only(i);
                            b.save_grouping();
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
        let (badge, shade) = if t.state == State::Unknown {
            (tr(Msg::DetailStatusUnverified), MUTED)
        } else {
            state(t.state)
        };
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
                txt(detail_title(t), 16., TEXT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_none()
                    .w_full()
                    .whitespace_normal()
                    .id("bot-detail-title")
                    .debug_selector(|| "bot-detail-title".into()),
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
                        format!("{}   /   {}", bot.platform.name(), v.bot_label(bot)),
                        13.,
                        ink,
                    ))
                    .when_some(t.number, |header, n| {
                        header.child(
                            mono(format!("#{n}"), 12., SUB)
                                .id("bot-detail-number")
                                .debug_selector(|| "bot-detail-number".into()),
                        )
                    })
                    .child(
                        button("bots-close", tr(Msg::CommonClose), false, c, |b, w, c| {
                            b.close_bot_detail();
                            b.root.focus(w, c);
                        })
                        .debug_selector(|| "bots-close".into()),
                    ),
            )
            .child(content)
    }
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
    fn counts(v: &View) -> [usize; 5] {
        std::array::from_fn(|i| v.lanes[i].count())
    }
    fn projection() -> Index {
        let bots = (0..16)
            .map(|i| Bot {
                assignment: Assignment::Assigned,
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
        assert_eq!(counts(&v), [16, 16, 16, 1552, 0]);
        v.select(v.lanes[RUNNING].rows[0]);
        let identity = v.identity();
        v.mode = Mode::All;
        v.rebuild("", identity.clone());
        assert_eq!(v.identity(), identity);
        assert_eq!(counts(&v).iter().sum::<usize>(), 1600);
        v.bot = Some("scope:1".into());
        v.rebuild("", identity);
        assert!(v.selection.is_none());
        assert_eq!(counts(&v).iter().sum::<usize>(), 100);
        v.rebuild("missing", None);
        assert_eq!(counts(&v), [0; 5]);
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
            model: Some("model".into()),
            matching_sessions: [("Codex".into(), "shared".into())].into(),
            sources: [Some(Index::new(Arc::new(snap))), None],
            ..Default::default()
        };
        v.rebuild("", None);
        assert_eq!(counts(&v), [1, 0, 0, 0, 0]);
        v.provider = Some("Claude Code".into());
        v.rebuild("", None);
        assert_eq!(counts(&v), [0; 5]);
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
        for (filter, role) in [
            (Some("scope:0"), Msg::BotsSent),
            (Some("scope:1"), Msg::BotsReceived),
            (None, Msg::BotsDelegation),
        ] {
            v.bot = filter.map(String::from);
            v.rebuild("verify", None);
            assert_eq!(counts(&v), [0, 1, 0, 0, 0]);
            let key = v.lanes[RUNNING].rows[0].key;
            assert_eq!(v.children[&key], vec![0]);
            assert_eq!(v.get(key).0.name, "Orbit");
            assert_eq!(
                v.delegation(key).unwrap(),
                format!("Atlas → Orbit  ·  {}", tr(role))
            );
            assert_eq!((v.related["scope:0"], v.related["scope:1"]), (1, 1));
        }
    }
    #[core::prelude::v1::test]
    fn running_counts_items_once_and_only_matching_live_workers_contribute() {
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
        assert_eq!(counts(&v), [0, 1, 0, 2, 0]);
        assert_eq!(v.task_stats(v.lanes[RUNNING].rows[0].key), (true, false, 1));
        v.provider = Some("Codex".into());
        v.rebuild("", None);
        assert_eq!(counts(&v), [0, 0, 0, 3, 0]);
        assert!(v.children.is_empty());
        v.provider = Some("Claude Code".into());
        v.rebuild("", None);
        assert_eq!(counts(&v), [0, 1, 0, 2, 0]);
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
        snap.bots[0].tasks[1].runs[1].state = State::NeedsYou;
        v.sources[0] = Some(Index::new(Arc::new(snap.clone())));
        v.rebuild("run-1", None);
        assert_eq!(counts(&v), [1, 15, 0, 0, 0]);
        let child = v.lanes[REVIEW].rows[0];
        assert_eq!(v.lanes[REVIEW].rows.len(), 1);
        v.toggle_workers(&v.event_id(child));
        assert_eq!(v.lanes[REVIEW].rows.len(), 3);
        v.select(v.lanes[REVIEW].rows[2]);
        let selected = v.identity();
        let cursor = v.cursor.clone().unwrap();
        snap.bots.reverse();
        snap.bots.last_mut().unwrap().tasks[1].runs.reverse();
        for online in [false, true] {
            snap.online = online;
            v.sources[0] = Some(Index::new(Arc::new(snap.clone())));
            v.rebuild("run-1", selected.clone());
            assert_eq!(v.identity(), selected);
            assert_eq!(v.selected_worker.as_deref(), Some("run-1"));
            assert_eq!(v.position(&cursor).unwrap().0, if online { 0 } else { 4 });
            assert_eq!(
                counts(&v),
                if online {
                    [1, 15, 0, 0, 0]
                } else {
                    [0, 0, 0, 0, 16]
                }
            );
        }
        snap.bots.last_mut().unwrap().tasks[1].runs.clear();
        v.sources[0] = Some(Index::new(Arc::new(snap)));
        v.rebuild("", selected);
        assert!(v.selection.is_none());
    }
    #[core::prelude::v1::test]
    fn board_intersects_filters_disambiguates_names_and_keeps_failures_visible() {
        let mut snap = (*projection().snapshot).clone();
        snap.bots.truncate(2);
        let stamp = now();
        for b in &mut snap.bots {
            b.name = "Atlas".into();
            b.tasks.truncate(5);
            for (i, t) in b.tasks.iter_mut().enumerate() {
                t.at = stamp - 10000 * i as i64;
                t.number = Some(300 + i as u64);
                t.provider = Some("Codex".into());
                t.session = Some(format!("{}-{i}", b.id));
            }
            b.tasks[4].state = State::Failed;
            b.tasks[1].at = stamp - 600000;
        }
        let mut v = View {
            sources: [Some(Index::new(Arc::new(snap))), None],
            ..Default::default()
        };
        v.rebuild("atlas", None);
        assert_eq!(counts(&v), [2, 2, 2, 4, 0]);
        assert_ne!(v.bot_label(v.bot_at(0, 0)), v.bot_label(v.bot_at(0, 1)));
        assert_eq!(v.get(v.lanes[3].rows[0].key).1.state, State::Failed);
        v.minutes = Some(1);
        v.bot = Some("scope:0".into());
        v.rebuild("", None);
        assert_eq!(counts(&v), [1, 0, 1, 2, 0]);
        v.provider = Some("Codex".into());
        v.model = Some("fixture".into());
        v.matching_sessions.insert(("Codex".into(), "0-4".into()));
        v.rebuild("#304", None);
        assert_eq!(counts(&v), [0, 0, 0, 1, 0]);
        v.rebuild("0-3", None);
        assert_eq!(counts(&v), [0; 5]);
    }
    #[core::prelude::v1::test]
    fn outside_requests_use_only_the_time_difference_and_restore_the_previous_scope() {
        let mut snap = (*projection().snapshot).clone();
        snap.bots.truncate(2);
        let b = &mut snap.bots[1];
        b.tasks.truncate(5);
        for (i, t) in b.tasks.iter_mut().enumerate() {
            t.state = State::NeedsYou;
            t.at = now() - if i == 0 { 1000 } else { 120_000 };
            t.from_bot = Some("0".into());
            t.title = if i == 4 { "other" } else { "audit" }.into();
            t.provider = Some(if i == 3 { "Hermes" } else { "Codex" }.into());
            t.session = Some(format!("s-{i}"));
            t.runs = vec![activity::Run {
                id: format!("w{i}"),
                state: State::NeedsYou,
                ..Default::default()
            }];
        }
        b.tasks.push(b.tasks[1].clone());
        let mut v = View {
            minutes: Some(1),
            platform: Some(0),
            bot: Some("scope:0".into()),
            provider: Some("Codex".into()),
            model: Some("fixture".into()),
            matching_sessions: (0..5)
                .filter(|&i| i != 2)
                .map(|i| ("Codex".into(), format!("s-{i}")))
                .collect(),
            sources: [Some(Index::new(Arc::new(snap))), None],
            ..Default::default()
        };
        for mode in [Mode::All, Mode::Review, Mode::Running] {
            v.mode = mode;
            v.rebuild("audit", None);
            assert_eq!((v.outside, counts(&v)), (1, [1, 0, 0, 0, 0]));
            v.toggle_period("audit");
            assert_eq!(
                (v.minutes, v.outside, counts(&v)),
                (None, 0, [2, 0, 0, 0, 0])
            );
            assert_eq!(v.related["scope:0"], 2);
            assert_eq!(v.related["scope:1"], 2);
            v.toggle_period("audit");
            assert!(v.mode == mode);
            assert_eq!(
                (v.minutes, v.outside, counts(&v)),
                (Some(1), 1, [1, 0, 0, 0, 0])
            );
        }
        v.rebuild("s-1", None);
        assert_eq!((v.outside, counts(&v)), (1, [0; 5]));
        v.toggle_period("s-1");
        assert_eq!(counts(&v), [1, 0, 0, 0, 0]);
        v.toggle_period("s-1");
        v.rebuild("missing", None);
        assert_eq!((v.outside, counts(&v)), (0, [0; 5]));
    }
    #[core::prelude::v1::test]
    fn keyboard_moves_within_and_between_lanes_and_restores_the_card() {
        for (width, height) in [(820., 540.), (1440., 900.)] {
            let mut app = TestAppContext::single();
            app.update(gpui::init);
            let window = app.open_window(size(px(width), px(height)), |w, c| {
                let feed = c.new(|_| Feed::new());
                let updater = c.new(|_| update::Updater::new());
                let mut b = Board::new(w, c, &feed, &updater);
                b.page = Page::Monitor;
                b.status = None;
                b.bots.active = true;
                b.bots.started = true;
                b.bots.sources[0] = Some(projection());
                b.bots.rebuild("", None);
                b.root.focus(w, c);
                b
            });
            let mut cx = VisualTestContext::from_window(window.into(), &app);
            let draw = |cx: &mut VisualTestContext| cx.update(|w, c| w.draw(c).clear(c));
            draw(&mut cx);
            assert_eq!(cx.debug_bounds("bots-total").is_some(), width == 820.);
            assert_eq!(cx.debug_bounds("bots-history-1").is_some(), width != 820.);
            cx.simulate_keystrokes("down right");
            draw(&mut cx);
            cx.simulate_keystrokes("end");
            draw(&mut cx);
            window
                .update(&mut app, |b, w, _| {
                    assert!(b.bots.layers.as_ref().unwrap().more[RUNNING].is_focused(w));
                    assert_eq!(b.bots.lanes[RUNNING].rows.len(), 10);
                })
                .unwrap();
            cx.simulate_keystrokes("enter");
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse_with_os("enter", app.read(|c| c.platform_info().os))
                    .unwrap(),
            });
            draw(&mut cx);
            cx.simulate_keystrokes("end");
            draw(&mut cx);
            let (id, offset) = window
                .update(&mut app, |b, _, _| {
                    let v = &b.bots;
                    assert_eq!(v.current_lane(), RUNNING);
                    assert!(v.scroll().offset().y < px(0.));
                    assert_eq!(v.position(v.cursor.as_ref().unwrap()), Some((RUNNING, 15)));
                    (v.cursor.clone(), v.scroll().offset())
                })
                .unwrap();
            cx.simulate_keystrokes("enter");
            draw(&mut cx);
            window
                .update(&mut app, |b, _, _| assert!(b.bot_detail_open()))
                .unwrap();
            cx.simulate_keystrokes("escape");
            draw(&mut cx);
            window
                .update(&mut app, |b, w, _| {
                    assert!(!b.bot_detail_open());
                    assert_eq!(b.bots.cursor, id);
                    assert_eq!(b.bots.scroll().offset(), offset);
                    assert!(b.root.is_focused(w));
                })
                .unwrap();
            for mode in [Mode::Running, Mode::All] {
                window
                    .update(&mut app, |b, _, c| {
                        b.bots.change_mode(mode, "");
                        c.notify();
                    })
                    .unwrap();
                for new_width in [820., 1440., 1020., width] {
                    cx.simulate_resize(size(px(new_width), px(height)));
                    draw(&mut cx);
                    window
                        .update(&mut app, |b, _, _| {
                            assert!(b.bots.mode == mode);
                            assert_eq!(b.bots.current_lane(), RUNNING);
                            assert_eq!(b.bots.cursor, id);
                            assert!(b.bots.scroll().offset().y < px(0.));
                        })
                        .unwrap();
                    assert!(cx.debug_bounds("bot-event-1-15").is_some());
                }
            }
        }
    }
    #[core::prelude::v1::test]
    fn drawer_preserves_lanes_and_routes_pointer_keyboard_and_refresh() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(1440.), px(760.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.page = Page::Monitor;
            b.status = None;
            b.reduced = true;
            b.bots.active = true;
            b.bots.started = true;
            let mut snap = (*projection().snapshot).clone();
            for bot in &mut snap.bots {
                bot.tasks[3].state = State::Unknown;
                bot.tasks[1].runs = (0..16)
                    .map(|i| activity::Run {
                        id: format!("sample-{i}"),
                        ..Default::default()
                    })
                    .collect();
            }
            b.bots.sources[0] = Some(Index::new(Arc::new(snap)));
            b.bots.platform = Some(0);
            b.bots.expanded.insert(("scope:0".into(), "item/1".into()));
            b.bots.rebuild("", None);
            b.bots.lanes[1].scroll.set_offset(point(px(0.), px(-17.)));
            b.bots.lanes[4].scroll.set_offset(point(px(0.), px(-75.)));
            b
        });
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let draw = |cx: &mut VisualTestContext| cx.update(|w, c| w.draw(c).clear(c));
        let frame = |cx: &mut VisualTestContext| {
            [
                "bot-board",
                "bot-event-0-0",
                "bot-event-1-0",
                "bot-event-1-1",
                "bot-event-2-0",
                "bot-event-3-0",
                "bot-event-4-1",
                "bots-history-1",
                "timeline-display",
            ]
            .map(|id| {
                cx.debug_bounds(id)
                    .unwrap_or_else(|| panic!("missing {id}"))
            })
        };
        let click = |cx: &mut VisualTestContext, p| {
            cx.simulate_click(p, Modifiers::default());
            draw(cx);
        };
        draw(&mut cx);
        let initial = frame(&mut cx);
        click(&mut cx, initial[2].center());
        assert_eq!(frame(&mut cx), initial);
        let panel = cx.debug_bounds("bot-drawer").unwrap();
        assert_eq!((panel.left(), panel.right()), (px(1060.), px(1440.)));
        assert!(panel.top() >= initial[8].bottom());
        let covered = initial[6].center();
        assert!(panel.contains(&covered));
        click(&mut cx, covered);
        cx.simulate_event(ScrollEvent {
            position: covered,
            delta: ScrollDelta::Pixels(point(px(0.), px(-160.))),
            ..Default::default()
        });
        draw(&mut cx);
        window
            .update(&mut app, |b, w, c| {
                assert!(b.bot_drawer_focused(w, c));
                assert_eq!(b.bots.selection, Some(b.bots.lanes[RUNNING].rows[0].key));
                assert!(b.bots.detail_scroll.offset().y < px(0.));
                assert_eq!(b.bots.lanes[4].scroll.offset().y, px(-75.));
                println!(
                    "covered {covered:?} panel={panel:?}, detail={:?}, lane={:?}",
                    b.bots.detail_scroll.offset(),
                    b.bots.lanes[4].scroll.offset()
                );
            })
            .unwrap();
        click(&mut cx, initial[1].center());
        window
            .update(&mut app, |b, _, c| {
                assert!(b.bot_detail_open());
                assert_eq!(b.bots.selection, Some(b.bots.lanes[REVIEW].rows[0].key));
                assert_eq!(b.bots.detail_scroll.offset().y, px(0.));
                let selected = b.bots.identity();
                let mut snap = (*b.bots.index(0).snapshot).clone();
                snap.bots.reverse();
                b.receive_bots(b.bots.generation, 0, Index::new(Arc::new(snap)), c);
                assert_eq!(b.bots.identity(), selected);
            })
            .unwrap();
        draw(&mut cx);
        assert_eq!(frame(&mut cx), initial);
        click(&mut cx, point(px(4.), px(300.)));
        assert!(cx.debug_bounds("bot-drawer").is_none());
        assert_eq!(frame(&mut cx), initial);
        click(&mut cx, covered);
        window
            .update(&mut app, |b, _, _| {
                assert!(b.bot_detail_open());
                assert_eq!(b.bots.current_lane(), 4);
            })
            .unwrap();
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        assert_eq!(frame(&mut cx), initial);
        cx.simulate_keystrokes("enter");
        draw(&mut cx);
        assert_eq!(cx.debug_bounds("bot-drawer"), Some(panel));
        cx.simulate_keystrokes("tab");
        draw(&mut cx);
        window
            .update(&mut app, |b, w, c| assert!(b.bot_drawer_focused(w, c)))
            .unwrap();
        cx.simulate_keystrokes("enter");
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse_with_os("enter", app.read(|c| c.platform_info().os))
                .unwrap(),
        });
        draw(&mut cx);
        assert!(
            cx.debug_bounds("bot-drawer").is_none(),
            "Tab enters the close control"
        );
        assert_eq!(frame(&mut cx), initial);
        for width in [1300., 1299., 1260., 1259., 1020., 1019., 820., 1440.] {
            cx.simulate_resize(size(px(width), px(650.)));
            draw(&mut cx);
            let geometry = |cx: &mut VisualTestContext| {
                [
                    "bot-board",
                    "bot-list-4",
                    "bot-event-4-1",
                    "bots-total",
                    "bots-history-1",
                    "timeline-display",
                ]
                .map(|id| cx.debug_bounds(id))
            };
            let before = geometry(&mut cx);
            assert_eq!(before[3].is_some(), width < 1300.);
            assert_eq!(before[4].is_some(), width >= 1300.);
            cx.simulate_keystrokes("enter");
            draw(&mut cx);
            assert_eq!(before, geometry(&mut cx));
            let panel = cx.debug_bounds("bot-drawer").unwrap();
            assert!(panel.left() > px(0.) && panel.right() == px(width));
            cx.simulate_keystrokes("escape");
            draw(&mut cx);
            assert_eq!(before, geometry(&mut cx));
            println!("width={width} {before:?}");
        }
        window
            .update(&mut app, |b, w, _| {
                assert!(b.root.is_focused(w));
                assert_eq!(b.bots.platform, Some(0));
                assert_eq!(b.bots.expanded.len(), 1);
                assert_eq!(b.bots.lanes[1].scroll.offset().y, px(-17.));
            })
            .unwrap();
    }
    #[core::prelude::v1::test]
    fn drawer_survives_resize_and_yields_to_menu_search_and_navigation() {
        let mut app = TestAppContext::single();
        app.update(|c| {
            gpui::init(c);
            c.set_reduce_motion(true);
        });
        let window = app.open_window(size(px(1440.), px(760.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.page = Page::Monitor;
            b.status = None;
            b.reduced = false;
            b.bots.active = true;
            b.bots.started = true;
            b.bots.sources[0] = Some(projection());
            b.search.update(c, |s, c| s.set_value("test item", w, c));
            b.refresh_bot_filter(c);
            b.root.focus(w, c);
            b
        });
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let draw = |cx: &mut VisualTestContext| cx.update(|w, c| w.draw(c).clear(c));
        draw(&mut cx);
        cx.simulate_keystrokes("down enter");
        draw(&mut cx);
        for width in [1440., 1040., 1039., 820., 1440.] {
            cx.simulate_resize(size(px(width), px(540.)));
            draw(&mut cx);
            assert_eq!(cx.debug_bounds("bots-total").is_some(), width < 1040.);
            assert!(cx.debug_bounds("bot-event-0-0").is_some());
            assert_eq!(cx.debug_bounds("bot-drawer").unwrap().right(), px(width));
            assert!(cx.debug_bounds("inspector-divider").is_none());
        }
        let close = cx.debug_bounds("bots-close").unwrap().center();
        cx.simulate_click(close, Modifiers::default());
        draw(&mut cx);
        assert!(cx.debug_bounds("bot-drawer").is_none());
        cx.simulate_keystrokes("enter");
        draw(&mut cx);
        let display = cx.debug_bounds("timeline-display").unwrap().center();
        cx.simulate_click(display, Modifiers::default());
        draw(&mut cx);
        window
            .update(&mut app, |b, _, _| {
                assert!(b.display && !b.bot_detail_open())
            })
            .unwrap();
        cx.simulate_keystrokes("escape enter");
        draw(&mut cx);
        window
            .update(&mut app, |b, w, c| {
                assert!(!b.display);
                assert_eq!(b.query(c), "test item");
                b.focus_search(w, c);
                assert!(b.search.focus_handle(c).is_focused(w));
                b.go(Page::History);
                c.notify();
            })
            .unwrap();
        draw(&mut cx);
        assert!(cx.debug_bounds("bot-drawer").is_none());
        assert!(cx.debug_bounds("bot-board").is_none());
    }

    #[cfg(target_os = "macos")]
    #[core::prelude::v1::test]
    fn attention_visit_restores_the_drawer_focus_and_cached_lanes() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(1440.), px(760.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.page = Page::Monitor;
            b.status = None;
            b.reduced = true;
            b.bots.active = true;
            b.bots.started = true;
            b.bots.sources[0] = Some(projection());
            b.bots.rebuild("", None);
            b.data = Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![Session {
                    source: "Codex".into(),
                    id: "fixture".into(),
                    ..Default::default()
                }],
                ..Default::default()
            }));
            b
        });
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let draw = |cx: &mut VisualTestContext| cx.update(|w, c| w.draw(c).clear(c));
        draw(&mut cx);
        cx.simulate_keystrokes("down enter");
        draw(&mut cx);
        virtual_rows::GENERATED.set(0);
        draw(&mut cx);
        assert_eq!(
            virtual_rows::GENERATED.get(),
            0,
            "clean lane paint was not reused"
        );
        assert_eq!(
            cx.update(|w, c| w.simulate_next_frame(c)),
            0,
            "reduced motion scheduled a frame"
        );
        window
            .update(&mut app, |b, w, c| {
                assert!(b.bot_drawer_focused(w, c));
                b.visit_attention(("Codex".into(), "fixture".into()), w, c);
                c.notify();
            })
            .unwrap();
        draw(&mut cx);
        assert!(cx.debug_bounds("bot-drawer").is_none());
        window
            .update(&mut app, |b, w, c| {
                assert!(b.detail);
                assert!(b.restore_visit(w, c));
                c.notify();
            })
            .unwrap();
        draw(&mut cx);
        window
            .update(&mut app, |b, w, c| assert!(b.bot_drawer_focused(w, c)))
            .unwrap();
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        assert!(cx.debug_bounds("bot-drawer").is_none());
    }

    #[core::prelude::v1::test]
    fn a_cut_count_disappears_as_one_badge_without_reflow() {
        aitm::locale::with_thread_locale(Locale::Ko, || {
            let mut app = TestAppContext::single();
            app.update(gpui::init);
            let window = app.open_window(size(px(1020.), px(680.)), |w, c| {
                let feed = c.new(|_| Feed::new());
                let updater = c.new(|_| update::Updater::new());
                let mut b = Board::new(w, c, &feed, &updater);
                b.page = Page::Monitor;
                b.status = None;
                b.reduced = true;
                b.bots.active = true;
                b.bots.started = true;
                let mut snapshot = (*projection().snapshot).clone();
                snapshot.bots[0].tasks[3].state = State::Unknown;
                b.bots.sources[0] = Some(Index::new(Arc::new(snapshot)));
                b.bots.rebuild("", None);
                b
            });
            let mut cx = VisualTestContext::from_window(window.into(), &app);
            let draw = |cx: &mut VisualTestContext| cx.update(|w, c| w.draw(c).clear(c));
            let geometry = |cx: &mut VisualTestContext| {
                [
                    "bot-count-0",
                    "bot-count-1",
                    "bot-count-2",
                    "bot-count-3",
                    "bot-count-4",
                    "bot-event-0-0",
                    "timeline-display",
                ]
                .map(|id| cx.debug_bounds(id).unwrap())
            };
            let painted = |cx: &mut VisualTestContext, rect: Bounds<Pixels>| {
                cx.update(|w, _| {
                    w.painted_quads().iter().any(|q| {
                        q.bounds == rect.scale(w.scale_factor())
                            && !q.content_mask.bounds.is_empty()
                    })
                })
            };
            let mut saw_cut = false;
            let mut saw_clear = false;
            // The width at which the edge meets the badge depends on the font.
            for width in [1018., 1020., 1100.]
                .into_iter()
                .chain((940..1180).step_by(12).map(|width| width as f32))
            {
                cx.simulate_resize(size(px(width), px(680.)));
                draw(&mut cx);
                let initial = geometry(&mut cx);
                assert!(painted(&mut cx, initial[3]));
                cx.simulate_click(initial[5].center(), Modifiers::default());
                draw(&mut cx);
                let edge = cx.debug_bounds("bot-drawer").unwrap().left();
                let cut = initial[3].left() < edge && edge < initial[3].right();
                saw_cut |= cut;
                saw_clear |= initial[3].right() <= edge;
                assert_eq!(geometry(&mut cx), initial);
                assert_eq!(painted(&mut cx, initial[3]), !cut);
                assert!(painted(&mut cx, initial[2]));
                assert!(cx.debug_bounds("bot-detail-number").is_none());
                cx.simulate_keystrokes("escape");
                draw(&mut cx);
                assert_eq!(geometry(&mut cx), initial);
                assert!(painted(&mut cx, initial[3]));
                if saw_cut && saw_clear {
                    break;
                }
            }
            assert!(saw_cut && saw_clear);
        });
    }

    #[core::prelude::v1::test]
    fn localized_virtual_board_fits_compact_and_wide() {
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

                        b.bots.sources[0] = Some(projection());
                        b.bots.rebuild("", None);
                        b
                    });
                    let mut cx = VisualTestContext::from_window(window.into(), &app);
                    virtual_rows::GENERATED.with(|x| x.set(0));
                    cx.update(|w, c| w.draw(c).clear(c));
                    for id in ["view-projects", "view-bots", "bot-board", "bot-event-0-0"] {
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
                            snap.bots[0].tasks[0].number = Some(u64::MAX);
                            b.bots.sources[0] = Some(Index::new(Arc::new(snap)));
                            b.bots.bot = Some("scope:0".into());
                            b.bots.rebuild("", None);
                            b.bots.select(b.bots.lanes[REVIEW].rows[0]);
                            c.notify();
                        })
                        .unwrap();
                    cx.update(|w, c| w.draw(c).clear(c));
                    let number = cx.debug_bounds("bot-detail-number").unwrap();
                    let close = cx.debug_bounds("bots-close").unwrap();
                    let title = cx.debug_bounds("bot-detail-title").unwrap();
                    assert!(number.right() < close.left() && number.left() > title.left());
                    assert!(title.size.height > px(32.) && title.top() > close.bottom());
                    for id in [
                        "bot-copy-destination",
                        "bot-open-original",
                        "bots-close",
                        "bot-detail-number",
                    ] {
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
                        if bots {
                            assert!(cx.debug_bounds("timeline-axis").is_none());
                            assert!(cx.debug_bounds("bot-board").is_some());
                            assert_eq!(cx.debug_bounds("view-bots").unwrap(), original[1]);
                        } else {
                            assert_eq!(frame(&mut cx), original, "{loc:?} {width} bots={bots}");
                        }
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
                                    b.bots.select(b.bots.lanes[REVIEW].rows[0]);
                                } else {
                                    assert!(b.detail);
                                    assert_eq!(b.chosen().unwrap().id, "qa-010");
                                }
                                c.notify();
                            })
                            .unwrap();
                        draw(&mut cx);
                        if bots {
                            assert_eq!(
                                cx.debug_bounds("bot-board").unwrap().right(),
                                px(width - 14.)
                            );
                            assert_eq!(
                                cx.debug_bounds("bot-drawer").unwrap().left(),
                                inspector[6].right()
                            );
                        } else {
                            assert_eq!(frame(&mut cx), inspector, "detail {loc:?} {width}");
                        }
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
            kanban: true,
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
