//! A separate projection keeps the project timeline's selection and camera intact.
use super::*;
use aitm::bot_activity::{self as activity, Bot, Collector, Kind, Platform, State, Task};
use std::sync::Arc;

const NOW: u32 = 0x639bff;
const COLORS: [u32; 12] = [
    0x69dfc0, 0xffad76, 0xb39aff, 0x69b6ff, 0xf58ab7, 0xb4da73, 0xf3c460, 0x73d4ec, 0xff8888,
    0x89a7ff, 0xc990e5, 0x75d995,
];
const ROW: f32 = 46.;
fn color(b: &Bot) -> u32 {
    COLORS[b
        .key
        .bytes()
        .fold(0usize, |a, x| a.wrapping_mul(31).wrapping_add(x as usize))
        % COLORS.len()]
}
fn state(s: State) -> (&'static str, u32) {
    let (m, col) = match s {
        State::Running => (Msg::CommonRunning, GREEN),
        State::NeedsYou => (Msg::BotsReview, AMBER),
        State::Waiting => (Msg::BotsExternal, VIOLET),
        State::Done => (Msg::CommonCompleted, ACCENT),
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
    lane: usize,
    local_root: bool,
    pinned: bool,
    terminal: bool,
    rails: [Option<u32>; 6],
}
impl Event {
    fn task(key: Ref, at: i64) -> Self {
        Self {
            key,
            at,
            worker: None,
            lane: 0,
            local_root: false,
            pinned: false,
            terminal: false,
            rails: [None; 6],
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
#[derive(Default)]
pub(super) struct View {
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
        self.scroll.set_offset(Point::default());
        self.failed = false;
    }
    fn select(&mut self, e: Event) {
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
    fn rebuild(&mut self, query: &str, selected: Option<(String, String)>) {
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
                    let (running, ask, _) = index.stats[b].tasks[t];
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
                    if !running && !self.history {
                        continue;
                    }
                    rows.push(Event::task(key, task.at));
                }
            }
        }
        rows.sort_by_key(|e| std::cmp::Reverse(e.at));
        asks.sort_by_key(|e| e.at);
        // Allocate live roots right to left, releasing a lane only after its
        // whole family. The two rightmost columns are reserved for local
        // groups and branches. No branch ever crosses another group's rail.
        let mut live = [None; 6];
        let mut lanes = vec![None; rows.len()];
        let mut free = 5usize;
        for (i, e) in rows.iter().enumerate() {
            let index = self.index(e.key.p);
            if free > 0 && index.snapshot.online && index.stats[e.key.b].tasks[e.key.t].0 {
                free -= 1;
                lanes[i] = Some(free);
                live[free] = Some(color(self.get(e.key).0));
            }
        }
        let mut grouped = Vec::with_capacity(rows.len());
        for (mut root, lane) in rows.into_iter().zip(lanes) {
            let key = root.key;
            let (bot, task) = self.get(key);
            root.lane = lane.unwrap_or(5);
            root.rails = live;
            root.local_root = lane.is_none();
            let branch_ink = if self.index(key.p).snapshot.online {
                color(bot)
            } else {
                MUTED
            };
            let first = grouped.len();
            grouped.push(root);
            if task.kind == Kind::Item && self.bot.as_ref().is_none_or(|k| k == &bot.key) {
                for (i, r) in task.runs.iter().enumerate() {
                    if !self.history && !matches!(r.state, State::Running | State::NeedsYou) {
                        continue;
                    }
                    if !worker_ids.insert((key.p, key.b, &r.id)) {
                        continue;
                    }
                    let mut child = root;
                    child.worker = Some(i);
                    child.at = r.end.unwrap_or(r.start);
                    if lane.is_none() {
                        child.rails[5] = Some(branch_ink);
                    }
                    grouped.push(child);
                }
            }
            if grouped.len() > first + 1 && lane.is_none() {
                grouped[first].rails[5] = Some(branch_ink);
            }
            grouped.last_mut().unwrap().terminal = true;
            if let Some(slot) = lane {
                live[slot] = None;
            }
        }
        if let Some(id) = &self.selected_worker
            && !found.is_some_and(|key| self.get(key).1.runs.iter().any(|r| &r.id == id))
        {
            self.selected_worker = None;
        }
        self.selection = found;
        self.cards = cards;
        self.rows = grouped;
        self.asks = asks;
        self.offset = self.offset.min(self.cards.len().saturating_sub(1));
    }
}
impl Board {
    pub(super) fn show_bots(&mut self, c: &mut Context<Self>) {
        self.detail = false;
        self.range_menu = false;
        self.display = false;
        self.bots.active = true;
        self.bots.generation += 1;
        let generation = self.bots.generation;
        self.refresh_bot_filter(c);
        for (p, provider) in [Platform::Orca, Platform::Hermes].into_iter().enumerate() {
            c.spawn(async move |this, c| {
                let mut collector = c
                    .background_executor()
                    .spawn(async move { Collector::local(provider) })
                    .await;
                let Some(mut collector) = collector.take() else {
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
                loop {
                    let enabled = this
                        .update(c, |b, _| {
                            (
                                b.bots.active && b.bots.generation == generation,
                                !b.data.paused_set.contains(provider.name()),
                            )
                        })
                        .unwrap_or_default();
                    if !enabled.0 {
                        break;
                    }
                    if enabled.1 {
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
                    c.background_executor()
                        .timer(Duration::from_secs(if p == 0 { 10 } else { 5 }))
                        .await;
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
        self.bots.sources[p] = Some(index);
        let q = self.query(c);
        self.bots.rebuild(&q, selected);
        c.notify();
    }
    pub(super) fn refresh_bot_filter(&mut self, c: &Context<Self>) {
        let q = self.query(c);
        self.bots.reset();
        self.bots.rebuild(&q, None);
    }
    pub(super) fn bot_escape(&mut self) {
        if self.bots.selection.take().is_none() {
            self.bots.active = false;
        }
    }
    fn bot_toolbar(&self, c: &Context<Self>) -> Div {
        let v = &self.bots;
        let mut bar = row()
            .flex_none()
            .p(px(10.))
            .gap(px(5.))
            .bg(rgb(SURFACE_DIM))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(button(
                "bots-projects",
                tr(Msg::BotsProjects),
                false,
                c,
                |b, _, _| b.bots.active = false,
            ))
            .child(button(
                "bots-mode",
                tr(Msg::BotsActivity),
                true,
                c,
                |_, _, _| {},
            ))
            .child(div().w(px(8.)));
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
        bar = bar.child(div().flex_1());
        for (i, m) in [Msg::CommonRunning, Msg::BotsHistory]
            .into_iter()
            .enumerate()
        {
            let history = i == 1;
            bar = bar.child(
                button(
                    format!("bots-history-{i}"),
                    tr(m),
                    history == v.history,
                    c,
                    move |b, _, c| {
                        b.bots.history = history;
                        b.refresh_bot_filter(c);
                    },
                )
                .debug_selector(|| format!("bot-view-{i}"))
                .aria_selected(history == v.history),
            );
        }
        bar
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
                    move |b, _, c| {
                        b.bots.bot = if on { None } else { Some(key.clone()) };
                        b.refresh_bot_filter(c);
                    },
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

fn rail(e: Event, ink: u32, worker: bool) -> Div {
    let ask = e.pinned;
    let x = |i: usize| 9. + i as f32 * 16.;
    let center = if ask {
        x(4)
    } else {
        x(e.lane + usize::from(e.worker.is_some()))
    };
    let graph = canvas(
        |_, _, _| (),
        move |bounds, _, w, _| {
            let pt = |x, y| bounds.origin + point(px(x), px(y));
            let mid = ROW / 2.;
            if ask {
                // Review requests have self-contained dashed leaders. They
                // never touch the time divider or the scrolling live rails.
                let mut line = PathBuilder::stroke(px(1.6)).dash_array(&[px(4.), px(3.)]);
                line.move_to(pt(center, mid));
                line.line_to(pt(113., mid));
                if let Ok(path) = line.build() {
                    w.paint_path(path, rgb(ink));
                }
                return;
            }
            for (i, rail) in e.rails.iter().enumerate() {
                if let Some(c) = rail {
                    let mut line = PathBuilder::stroke(px(1.55));
                    let local = e.local_root && i == e.lane && e.worker.is_none();
                    line.move_to(pt(x(i), if local { mid } else { 0. }));
                    if i == e.lane && e.worker.is_some() {
                        line.line_to(pt(x(i), mid - 10.));
                        line.curve_to(pt(center, mid), pt(x(i), mid));
                    }
                    if i != e.lane || !e.terminal || e.worker.is_none() {
                        line.move_to(pt(x(i), if local { mid } else { 0. }));
                        line.line_to(pt(x(i), if e.terminal && i == e.lane { mid } else { ROW }));
                    }
                    if let Ok(path) = line.build() {
                        w.paint_path(path, tint(*c, 0.85));
                    }
                }
            }
        },
    )
    .size_full();
    div()
        .relative()
        .w(px(117.))
        .flex_none()
        .h(px(ROW))
        .child(graph)
        .child(
            div()
                .absolute()
                .left(px(center - 5.))
                .top(px(ROW / 2. - 5.))
                .size(px(10.))
                .when(!worker, |x| x.rounded_full())
                .border_2()
                .border_color(rgb(ink))
                .bg(rgb(if ask || worker { BG } else { ink })),
        )
}
impl Board {
    fn bot_row(&self, i: usize, e: Event, ask: bool, c: &Context<Self>) -> Control {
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
        if !ask
            && r.is_none()
            && v.index(e.key.p).stats[e.key.b].tasks[e.key.t].1
            && v.bot.as_ref().is_none_or(|k| k == &b.key)
        {
            subtitle.push_str(&format!("  ·  {}", tr(Msg::BotsPinned)));
        }
        let n = v.index(e.key.p).stats[e.key.b].tasks[e.key.t].2;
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
            move |b, _, _| b.bots.select(e),
        )
        .debug_selector(|| format!("bot-event-{ask}-{i}"))
        .aria_selected(active)
        .w_full()
        .h(px(ROW))
        .px(px(14.))
        .gap(px(9.))
        .rounded_none()
        .border_0()
        .bg(if active {
            tint(ink, 0.18)
        } else if group {
            tint(ink, 0.045)
        } else if ask {
            tint(AMBER, 0.035)
        } else {
            rgb(BG)
        })
        .hover(|s| s.bg(rgb(HOVER)))
        .child(
            col()
                .w(px(87.))
                .flex_none()
                .gap(px(2.))
                .child(txt(when, 10., MUTED).truncate())
                .child(mono(
                    date(at),
                    10.5,
                    if ask && online { AMBER_SOFT } else { SUB },
                )),
        )
        .child(rail(e, ink, r.is_some() || t.kind == Kind::Worker))
        .when(r.is_some(), |x| x.child(div().w(px(10.)).flex_none()))
        .child(avatar(b, 25.))
        .child(
            col()
                .flex_1()
                .gap(px(2.))
                .child(truncate(label, 13., TEXT).font_weight(FontWeight::SEMIBOLD))
                .child(truncate(subtitle, 11.5, ink)),
        )
        .when(
            n > 0
                && r.is_none()
                && t.kind == Kind::Item
                && v.bot.as_ref().is_none_or(|k| k == &b.key),
            |x| x.child(tag(count(Msg::BotsWorkers, n), ink)),
        )
        .when(active, |x| x.child(glyph("check", TEXT, 14.)))
        .child(status_pill(
            status,
            if online { shade } else { MUTED },
            online,
        ))
        .child(glyph("chevron-right", MUTED, 13.))
    }
    pub(super) fn bot_board(&self, w: &Window, c: &Context<Self>) -> Div {
        let width = f32::from(w.viewport_size().width);
        let v = &self.bots;
        let detail = v.selection.is_some();
        let narrow = width < COMPACT_BREAKPOINT;
        let mut center = row().items_stretch().gap_0().flex_1().min_w_0().min_h_0();
        if !detail || !narrow {
            let mut timeline = panel().flex_1();
            if !v.cards.is_empty() {
                timeline = timeline.child(self.bot_cards(board_available_width(width, detail), c));
            }
            let stale = v
                .asks
                .iter()
                .filter(|e| {
                    !v.index(e.key.p).snapshot.online
                        || self.data.is_paused(v.get(e.key).0.platform.name())
                })
                .count();
            let mut head = row()
                .px(px(14.))
                .h(px(36.))
                .flex_none()
                .gap(px(7.))
                .border_t_1()
                .border_color(rgb(LINE))
                .child(glyph("inbox", AMBER, 14.))
                .child(
                    txt(count(Msg::BotsRequests, v.asks.len() - stale), 12., TEXT)
                        .font_weight(FontWeight::SEMIBOLD),
                );
            if stale > 0 {
                head = head.child(tag(
                    format!(
                        "{} · {}",
                        tr(Msg::BotsLastKnown),
                        count(Msg::BotsRequests, stale)
                    ),
                    MUTED,
                ));
            }
            head = head.child(div().flex_1());
            for (p, provider) in [Platform::Orca, Platform::Hermes].iter().enumerate() {
                if v.platform.is_some_and(|x| x != p) {
                    continue;
                }
                let source = v.sources[p].as_ref().map(|s| &s.snapshot);
                let (caption, ink) = if self.data.paused_set.contains(provider.name()) {
                    (
                        format!(
                            "{} · {} {}",
                            tr(Msg::BotsPaused),
                            tr(Msg::BotsLast),
                            date(source.map_or(0, |s| s.checked))
                        ),
                        MUTED,
                    )
                } else {
                    match source {
                        None => (tr(Msg::BotsLoading).to_owned(), MUTED),
                        Some(s) if s.online => (clock(s.checked), GREEN),
                        Some(s) => (
                            format!(
                                "{} · {} {}",
                                tr(Msg::BotsOffline),
                                tr(Msg::BotsLast),
                                date(s.checked)
                            ),
                            AMBER,
                        ),
                    }
                };
                head = head.child(dot(ink)).child(txt(
                    format!("{}  {caption}", provider.name()),
                    10.5,
                    MUTED,
                ));
            }
            timeline = timeline.child(head);
            if v.asks.is_empty() {
                timeline =
                    timeline.child(txt(tr(Msg::BotsClear), 12., MUTED).px(px(15.)).py(px(7.)));
            } else {
                let height = (ROW * v.asks.len() as f32)
                    .min((f32::from(w.viewport_size().height) * 0.24).max(ROW));
                timeline = timeline.child(
                    col()
                        .id("bots-asks")
                        .h(px(height))
                        .flex_none()
                        .overflow_y_scroll()
                        .child(virtual_rows::rows(
                            c,
                            0..v.asks.len(),
                            |i| i as f32 * ROW,
                            |b, range, c| {
                                col().w_full().children(range.filter_map(|i| {
                                    b.bots.asks.get(i).map(|e| b.bot_row(i, *e, true, c))
                                }))
                            },
                        )),
                );
            }
            timeline = timeline.child(
                row()
                    .relative()
                    .flex_none()
                    .h(px(30.))
                    .gap_0()
                    .px(px(12.))
                    .child(
                        row()
                            .gap(px(5.))
                            .rounded(px(5.))
                            .bg(tint(NOW, 0.18))
                            .px(px(7.))
                            .py(px(3.))
                            .child(txt(tr(Msg::MonitorNow), 11., NOW))
                            .child(mono(clock(now()), 11., 0x9dbdff)),
                    )
                    .child(div().h(px(1.7)).bg(rgb(NOW)).flex_1())
                    .child(dot(NOW)),
            );
            if v.rows.is_empty() {
                timeline = timeline.child(
                    col()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap(px(12.))
                        .child(glyph("activity", MUTED, 23.))
                        .child(txt(
                            tr(if v.sources.iter().all(Option::is_none) {
                                Msg::BotsLoading
                            } else {
                                Msg::BotsEmpty
                            }),
                            13.,
                            SUB,
                        ))
                        .when(!v.history, |x| {
                            x.child(button(
                                "bots-empty-history",
                                tr(Msg::BotsHistory),
                                false,
                                c,
                                |b, _, c| {
                                    b.bots.history = true;
                                    b.refresh_bot_filter(c);
                                },
                            ))
                        }),
                );
            } else {
                timeline = timeline.child(
                    col()
                        .flex_1()
                        .id("bots-feed")
                        .track_scroll(&v.scroll)
                        .overflow_y_scroll()
                        .child(virtual_rows::rows(
                            c,
                            0..v.rows.len(),
                            |i| i as f32 * ROW,
                            |b, range, c| {
                                col().w_full().children(range.filter_map(|i| {
                                    b.bots.rows.get(i).map(|e| b.bot_row(i, *e, false, c))
                                }))
                            },
                        )),
                );
            }
            center = center.child(timeline);
        }
        if let Some(key) = v.selection {
            center = center.child(
                self.bot_detail(key, c)
                    .w(px(detail_sidebar_width(width)))
                    .flex_none(),
            );
        }
        panel().flex_1().child(self.bot_toolbar(c)).child(center)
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
                move |b, _, _| b.select(target.clone()),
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
        let ask = v.index(key.p).stats[key.b].tasks[key.t].1;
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
                        c.spawn(async move |this, c| {
                            let failed = c
                                .background_executor()
                                .spawn(async move { activity::open_chat(&id, &chat).is_err() })
                                .await;
                            let _ = this.update(c, |b, c| {
                                if b.bots.identity() == selected {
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
                        |b, _, _| b.bots.selection = None,
                    )),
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
    fn branch_columns_are_disjoint_even_for_overflow_and_stale_sources() {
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
            assert!(v.asks.iter().all(|e| e.rails.iter().all(Option::is_none)));
            for family in v.rows.as_chunks::<3>().0 {
                assert_eq!(family[0].worker, None);
                assert!(family[2].terminal);
                assert!(!family[0].terminal && !family[1].terminal);
                for e in family {
                    assert_eq!(e.key, family[0].key);
                    assert!(e.rails[e.lane + 1..].iter().all(Option::is_none));
                    if !online {
                        assert!(e.local_root);
                    }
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
                        b.timeline = true;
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
                        "bot-view-0",
                        "bot-view-1",
                        "bot-card-0",
                        "bot-event-true-0",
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
                    for id in [
                        "bot-view-0",
                        "bot-view-1",
                        "bot-clear-filter",
                        "bot-copy-destination",
                        "bot-open-original",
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
}
