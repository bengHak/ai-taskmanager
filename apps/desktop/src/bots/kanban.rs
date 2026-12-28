//! A task belongs to one lane. A dispatch belongs to its task's disclosure,
//! never to the lane count or page size.
use super::*;

pub(super) const REVIEW: usize = 0;
pub(super) const RUNNING: usize = 1;
const WAITING: usize = 2;
const CLOSED: usize = 3;
const UNVERIFIED: usize = 4;
const PAGE_SIZE: usize = 10;
const CARD: f32 = 96.;
const DENSE_CARD: f32 = 68.;
const EXTRA: f32 = 21.;
const TOGGLE: f32 = 29.;
const WORKER: f32 = 35.;
const GAP: f32 = 8.;
pub(super) type EventId = (String, String, Option<String>);
type Anchor = Option<(EventId, f32)>;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Mode {
    #[default]
    All,
    Running,
    Review,
}
impl Mode {
    fn lane(self) -> Option<usize> {
        match self {
            Self::All => None,
            Self::Running => Some(RUNNING),
            Self::Review => Some(REVIEW),
        }
    }
}

#[derive(Default)]
pub(super) struct Lane {
    // The complete sorted projection is lightweight. Only the requested
    // prefix gets row offsets and inline worker rows.
    keys: Vec<Ref>,
    limit: usize,
    revision: u64,
    pub(super) rows: Vec<Event>,
    tops: Rc<Vec<f32>>,
    pub(super) scroll: ScrollHandle,
}

impl Lane {
    pub(super) fn count(&self) -> usize {
        self.keys.len()
    }
    fn shown(&self) -> usize {
        self.limit.min(self.count())
    }
    fn has_more(&self) -> bool {
        self.limit < self.count()
    }
}

fn worker_total(n: usize) -> String {
    plural(Msg::BotsWorkersTotalOne, Msg::BotsWorkersTotalOther, n)
}

#[cfg(test)]
#[core::prelude::v1::test]
fn worker_totals_are_not_worker_numbers() {
    for loc in Locale::ALL {
        aitm::locale::with_thread_locale(loc, || {
            for n in [1, 2, 12] {
                let total = worker_total(n);
                let ordinal = format!("{} {n}", tr(Msg::BotsWorker));
                assert_ne!(total, ordinal, "{loc:?}");
                assert!(total.contains(&n.to_string()));
                match loc {
                    Locale::De => {
                        assert_eq!(total, format!("{n} Worker"));
                        assert_eq!(ordinal, format!("Worker {n}"));
                    }
                    Locale::En => assert_eq!(
                        total,
                        format!("{n} {}", if n == 1 { "worker" } else { "workers" })
                    ),
                    Locale::Es => assert_eq!(
                        total,
                        format!("{n} {}", if n == 1 { "ejecutor" } else { "ejecutores" })
                    ),
                    Locale::Fr => assert_eq!(
                        total,
                        format!("{n} {}", if n == 1 { "agent" } else { "agents" })
                    ),
                    Locale::Ko => assert_eq!(total, format!("워커 {n}개")),
                    Locale::Ja => assert_eq!(total, format!("ワーカー {n} 件")),
                    Locale::ZhCn => assert_eq!(total, format!("工作线程 {n} 个")),
                    Locale::ZhTw => assert_eq!(total, format!("工作執行緒 {n} 個")),
                }
            }
        });
    }
}

fn meta(i: usize) -> (&'static str, u32) {
    match i {
        REVIEW => (tr(Msg::BotsReview), AMBER),
        RUNNING => (tr(Msg::CommonRunning), ACCENT),
        WAITING => (tr(Msg::BotsQueue), VIOLET),
        CLOSED => (tr(Msg::BotsClosed), GREEN),
        _ => (tr(Msg::DetailStatusUnverified), MUTED),
    }
}
impl View {
    pub(super) fn bot_label(&self, bot: &Bot) -> String {
        match bot.assignment {
            Assignment::Unassigned => return tr(Msg::BotsUnassigned).into(),
            Assignment::Unresolved => return tr(Msg::BotsUnresolved).into(),
            _ => {}
        }
        if bot.name.trim().is_empty() {
            return bot.id.clone();
        }
        if self
            .sources
            .iter()
            .flatten()
            .flat_map(|s| &s.snapshot.bots)
            .any(|other| {
                other.key != bot.key && other.name == bot.name && other.platform == bot.platform
            })
        {
            format!("{} · {}", bot.name, bot.id)
        } else {
            bot.name.clone()
        }
    }
    fn online(&self, p: usize) -> bool {
        self.index(p).snapshot.online && !self.paused[p]
    }
    pub(super) fn lane_for(&self, key: Ref) -> usize {
        let (running, ask, _) = self.task_stats(key);
        let state = self.get(key).1.state;
        if !self.online(key.p)
            && (running || ask || matches!(state, State::Waiting | State::Planned))
        {
            UNVERIFIED
        } else if ask {
            REVIEW
        } else if running {
            RUNNING
        } else {
            match state {
                State::Planned | State::Waiting => WAITING,
                State::Failed | State::Done | State::Stopped | State::Ended => CLOSED,
                _ => UNVERIFIED,
            }
        }
    }
    pub(crate) fn narrow(&self, width: f32) -> bool {
        width < 260. * self.lane_count() as f32
    }
    pub(crate) fn total_label(&self) -> Div {
        let label = count(Msg::BotsTotal, self.lanes.iter().map(Lane::count).sum());
        row().flex_1().min_w_0().pl(px(8.)).child(
            txt(label.clone(), 12., SUB)
                .min_w_0()
                .truncate()
                .id("bots-total")
                .debug_selector(|| "bots-total".into())
                .accessibility_id("bots-total")
                .role(Role::Label)
                .aria_label(label),
        )
    }
    fn card_height(&self) -> f32 {
        if self.dense { DENSE_CARD } else { CARD }
    }
    fn lane_count(&self) -> usize {
        4 + usize::from(self.lanes[UNVERIFIED].count() > 0)
    }
    pub(super) fn current_lane(&self) -> usize {
        self.mode
            .lane()
            .or(self.focused_lane.filter(|&i| i < self.lane_count()))
            .or_else(|| self.lanes.iter().position(|l| l.count() > 0))
            .unwrap_or(REVIEW)
    }
    fn focused_more(&self, w: &Window) -> Option<usize> {
        self.layers
            .as_ref()?
            .more
            .iter()
            .position(|f| f.is_focused(w))
    }

    fn task_id(&self, key: Ref) -> Key {
        let (b, t) = self.get(key);
        (b.key.clone(), t.id.clone())
    }
    fn extra(&self, key: Ref) -> Option<String> {
        let (_, t) = self.get(key);
        self.delegation(key).or_else(|| {
            t.parent
                .as_ref()
                .map(|id| format!("{} · {id}", tr(Msg::AttentionParent)))
        })
    }

    pub(super) fn rebuild(&mut self, query: &str, selected: Option<Key>) {
        if query != self.last_query {
            self.reset_pages();
            self.last_query = query.into();
        }
        self.outside = 0;
        let mut tasks: [Vec<Ref>; 5] = Default::default();
        let mut cards = vec![];
        let mut related = BTreeMap::new();
        let mut children = BTreeMap::new();
        let mut found = None;
        let min = self.minutes.map(|m| now() - m * 60000);
        let mut seen = BTreeSet::new();
        for (p, index) in self.sources.iter().enumerate() {
            if self.platform.is_some_and(|x| x != p) {
                continue;
            }
            let Some(index) = index else { continue };
            for (b, bot) in index.snapshot.bots.iter().enumerate() {
                cards.push((p, b));
                let bot_match = query.is_empty()
                    || self.bot_label(bot).to_lowercase().contains(query)
                    || bot.id.to_lowercase().contains(query);
                for (t, task) in bot.tasks.iter().enumerate() {
                    let key = Ref { p, b, t };
                    if !seen.insert((&bot.key, &task.id)) {
                        continue;
                    }
                    let sender = self.sender(key);
                    let matches = |s: &str| !query.is_empty() && s.to_lowercase().contains(query);
                    let workers = || {
                        task.runs.iter().enumerate().filter(|(_, r)| {
                            self.matches_session(r.provider.as_ref(), r.session.as_ref())
                        })
                    };
                    if !self.matches_session(task.provider.as_ref(), task.session.as_ref())
                        && workers().next().is_none()
                    {
                        continue;
                    }
                    if !bot_match
                        && !sender.is_some_and(|s| matches(&s.name) || matches(&s.id))
                        && !matches(&task.title)
                        && !matches(&task.id)
                        && !task.number.is_some_and(|n| matches(&format!("#{n}")))
                        && !task.session.as_deref().is_some_and(matches)
                        && !workers().any(|(_, r)| {
                            matches(&r.id) || r.session.as_deref().is_some_and(matches)
                        })
                    {
                        continue;
                    }
                    let lane = self.lane_for(key);
                    let related_bot = self
                        .bot
                        .as_ref()
                        .is_none_or(|id| id == &bot.key || sender.is_some_and(|s| id == &s.key));
                    if min.is_some_and(|min| {
                        task.at < min && !workers().any(|(_, r)| r.end.unwrap_or(r.start) >= min)
                    }) {
                        self.outside += usize::from(related_bot && lane == REVIEW);
                        continue;
                    }
                    if self.mode.lane().is_none_or(|i| i == lane) {
                        *related.entry(bot.key.clone()).or_default() += 1;
                        if let Some(from) = sender {
                            *related.entry(from.key.clone()).or_default() += 1;
                        }
                    }
                    if !related_bot {
                        continue;
                    }
                    if selected
                        .as_ref()
                        .is_some_and(|(k, id)| k == &bot.key && id == &task.id)
                    {
                        found = Some(key);
                    }
                    if task.kind == Kind::Item {
                        let mut ids = BTreeSet::new();
                        let runs: Vec<_> = workers()
                            .filter_map(|(i, r)| ids.insert(&r.id).then_some(i))
                            .collect();
                        if !runs.is_empty() {
                            children.insert(key, runs);
                        }
                    }
                    tasks[lane].push(key);
                }
            }
        }
        if let Some(id) = &self.selected_worker
            && !found.is_some_and(|key| self.get(key).1.runs.iter().any(|r| &r.id == id))
        {
            self.selected_worker = None;
            found = None;
        }
        self.selection = found;
        self.cards = cards;
        self.related = related;
        self.children = children;
        self.offset = self.offset.min(self.cards.len().saturating_sub(1));
        for (lane, mut keys) in tasks.into_iter().enumerate() {
            keys.sort_by(|&a, &b| {
                let (ba, ta) = self.get(a);
                let (bb, tb) = self.get(b);
                let order = if lane == REVIEW {
                    ta.at.cmp(&tb.at)
                } else {
                    tb.at.cmp(&ta.at)
                };
                (lane == CLOSED && ta.state != State::Failed)
                    .cmp(&(lane == CLOSED && tb.state != State::Failed))
                    .then(order)
                    .then(ba.key.cmp(&bb.key))
                    .then(ta.id.cmp(&tb.id))
            });
            let list = &mut self.lanes[lane];
            list.keys = keys;
            list.rows.clear();
            list.tops = Rc::new(vec![0.]);
            let limit = list.limit.max(PAGE_SIZE);
            self.extend_lane(lane, 0, limit);
        }
        if let Some(key) = self.selection {
            self.focused_lane = Some(self.lane_for(key));
            if let Some(id) = &self.selected_worker
                && let Some(i) = self.get(key).1.runs.iter().position(|r| &r.id == id)
            {
                self.run_start = i / 24 * 24;
                if i >= self.run_start + self.runs {
                    self.runs = 24;
                }
            }
        }
    }
    pub(super) fn reset_pages(&mut self) {
        for lane in &mut self.lanes {
            lane.limit = PAGE_SIZE;
            lane.scroll.set_offset(Point::default());
        }
    }

    fn extend_lane(&mut self, lane: usize, start: usize, limit: usize) {
        self.lanes[lane].limit = limit;
        self.lanes[lane].revision += 1;
        for index in start..self.lanes[lane].shown() {
            let key = self.lanes[lane].keys[index];
            let height = self.card_height() + if self.extra(key).is_some() { EXTRA } else { 0. };
            let workers = self.children.get(&key);
            let expanded = workers.is_some() && self.expanded.contains(&self.task_id(key));
            let list = &mut self.lanes[lane];
            let tops = Rc::make_mut(&mut list.tops);
            let mut top = tops[list.rows.len()] + height;
            list.rows.push(Event::task(key));
            if let Some(workers) = workers {
                top += TOGGLE;
                if expanded {
                    for &i in workers {
                        tops.push(top);
                        list.rows.push(Event {
                            key,
                            worker: Some(i),
                        });
                        top += WORKER;
                    }
                }
            }
            tops.push(top + GAP);
        }
    }

    fn show_more(&mut self, lane: usize, revision: u64) -> bool {
        let list = &self.lanes[lane];
        if list.revision != revision || !list.has_more() {
            return false;
        }
        self.extend_lane(lane, list.shown(), list.limit + PAGE_SIZE);
        true
    }

    // A live re-sort can move the focused task beyond the loaded prefix.
    // Only explicit navigation or returning from detail should reveal it.
    pub(super) fn restore_hidden_cursor(&mut self) {
        let Some(id) = &self.cursor else { return };
        if self.position(id).is_some() {
            return;
        }
        for (lane, list) in self.lanes.iter().enumerate() {
            if let Some(index) = list.keys.iter().position(|&key| {
                let (bot, task) = self.get(key);
                bot.key == id.0 && task.id == id.1
            }) {
                if index >= list.shown() {
                    self.extend_lane(lane, list.shown(), (index + 1).next_multiple_of(PAGE_SIZE));
                    self.reveal_cursor();
                }
                break;
            }
        }
    }

    // Scroll handles survive layout changes. Rebase offsets on the visible
    // task when a resize or status filter switches to two-line cards.
    fn reflow(&mut self, dense: bool) {
        if self.dense == dense {
            return;
        }
        let anchors = self.anchors();
        let delta = if dense {
            DENSE_CARD - CARD
        } else {
            CARD - DENSE_CARD
        };
        self.dense = dense;
        for lane in &mut self.lanes {
            let mut adjustment = 0.;
            let tops = Rc::make_mut(&mut lane.tops);
            for (row, top) in lane.rows.iter().zip(tops.iter_mut().skip(1)) {
                if row.worker.is_none() {
                    adjustment += delta;
                }
                *top += adjustment;
            }
        }
        self.restore_anchors(anchors);
        self.reveal_cursor();
    }
    pub(super) fn reveal_cursor(&self) {
        if let Some((lane, i)) = self.cursor.as_ref().and_then(|id| self.position(id)) {
            self.reveal(lane, i);
        }
    }
    pub(super) fn change_mode(&mut self, mode: Mode, query: &str) {
        self.reset_pages();
        self.mode = mode;
        if let Some(lane) = mode.lane() {
            self.focused_lane = Some(lane);
            if self
                .cursor
                .as_ref()
                .and_then(|id| self.position(id))
                .is_some_and(|(i, _)| i != lane)
            {
                self.cursor = None;
            }
            if self.selection.is_some_and(|key| self.lane_for(key) != lane) {
                self.selection = None;
                self.selected_worker = None;
            }
        }
        self.rebuild(query, self.identity());
        // A still-selected task remains a valid keyboard return target.
        self.restore_hidden_cursor();
    }
    pub(super) fn toggle_period(&mut self, query: &str) {
        if let Some((m, mode, lane)) = self.restore_period.take() {
            self.minutes = Some(m);
            self.mode = mode;
            self.focused_lane = lane;
        } else if let Some(m) = self.minutes.take() {
            self.restore_period = Some((m, self.mode, self.focused_lane));
            self.mode = Mode::Review;
            self.focused_lane = Some(REVIEW);
        } else {
            return;
        }
        self.cursor = None;
        self.selected_worker = None;
        self.reset_pages();
        self.rebuild(query, None);
    }

    pub(super) fn anchors(&self) -> [Anchor; 5] {
        std::array::from_fn(|i| {
            let l = &self.lanes[i];
            let y = -f32::from(l.scroll.offset().y);
            let row = l.tops.partition_point(|&top| top <= y).saturating_sub(1);
            l.rows
                .get(row)
                .filter(|_| y > 0.)
                .map(|&e| (self.event_id(e), y - l.tops[row]))
        })
    }
    pub(super) fn restore_anchors(&self, anchors: [Anchor; 5]) {
        for (l, anchor) in self.lanes.iter().zip(anchors) {
            if let Some((id, inset)) = anchor
                && let Some(i) = l.rows.iter().position(|&e| self.event_id(e) == id)
            {
                l.scroll.set_offset(point(px(0.), px(-l.tops[i] - inset)));
            }
        }
    }
    pub(super) fn position(&self, id: &EventId) -> Option<(usize, usize)> {
        self.lanes.iter().enumerate().find_map(|(i, l)| {
            l.rows
                .iter()
                .position(|e| {
                    let (bot, task) = self.get(e.key);
                    bot.key == id.0
                        && task.id == id.1
                        && e.worker.map(|j| &task.runs[j].id) == id.2.as_ref()
                })
                .map(|j| (i, j))
        })
    }
    fn reveal(&self, lane: usize, i: usize) {
        let list = &self.lanes[lane];
        let y = -f32::from(list.scroll.offset().y);
        let h = f32::from(list.scroll.bounds().size.height);
        let next = y
            .min(list.tops[i])
            .max(list.tops[i + 1] - h.max(self.card_height() + GAP))
            .max(0.);
        list.scroll.set_offset(point(px(0.), px(-next)));
    }
    pub(super) fn toggle_workers(&mut self, id: &EventId) {
        let Some((lane, i)) = self.position(id) else {
            return;
        };
        let e = self.lanes[lane].rows[i];
        let task = self.task_id(e.key);
        if !self.expanded.remove(&task) {
            self.expanded.insert(task);
        }
        self.cursor = Some(id.clone());
        self.focused_lane = Some(lane);
        self.rebuild(&self.last_query.clone(), self.identity());
    }
}
impl Board {
    pub(super) fn sync_more_focus(&self, w: &mut Window, c: &mut Context<Self>) {
        let v = &self.bots;
        if let Some(i) = v.focused_more(w) {
            let lane = &v.lanes[i];
            let single = v.narrow(w.viewport_size().width.into()) || v.mode != Mode::All;
            if !lane.has_more() || (single && i != v.current_lane()) {
                self.root.focus(w, c);
            } else if w.last_input_was_keyboard() {
                // Tab can reach the button even when the list is scrolled to the top.
                lane.scroll
                    .set_offset(point(px(0.), -lane.scroll.max_offset().y));
            }
        }
    }

    pub(super) fn sync_bot_pause(&mut self) -> bool {
        let paused = ["Orca", "Hermes"].map(|p| self.data.is_paused(p));
        let changed = self.bots.paused != paused;
        self.bots.paused = paused;
        changed
    }
    pub(crate) fn bot_key(
        &mut self,
        key: &str,
        search: bool,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> bool {
        if self.display || self.range_menu {
            return false;
        }
        if key == "escape" && !search {
            self.close_bot_detail();
            self.root.focus(w, c);
            return true;
        }
        if !search && self.bot_drawer_focused(w, c) {
            return virtual_rows::scroll_key(&self.bots.detail_scroll, key);
        }
        let v = &mut self.bots;
        if search && key != "down" {
            return false;
        }
        let footer = v.focused_more(w);
        if !search
            && footer.is_none()
            && self.root.is_focused(w)
            && matches!(key, "enter" | "up" | "down" | "j" | "k" | "space")
        {
            v.restore_hidden_cursor();
        }
        let current = footer
            .map(|lane| (lane, v.lanes[lane].rows.len()))
            .or_else(|| v.cursor.as_ref().and_then(|id| v.position(id)))
            .filter(|(lane, _)| v.mode.lane().is_none_or(|i| i == *lane));
        if !search
            && self.root.is_focused(w)
            && let Some((i, j)) = current
        {
            let e = v.lanes[i].rows[j];
            if key == "enter" {
                self.open_bot_event(e, w, c);
                return true;
            }
            if key == "space" && e.worker.is_none() && v.children.contains_key(&e.key) {
                v.toggle_workers(&v.event_id(e));
                return true;
            }
        }
        if !matches!(
            key,
            "j" | "k" | "up" | "down" | "left" | "right" | "home" | "end" | "pageup" | "pagedown"
        ) {
            return false;
        }
        let (mut lane, mut i) = current.unwrap_or((v.current_lane(), 0));
        let list = &v.lanes[lane];
        let page = (f32::from(list.scroll.bounds().size.height) / (v.card_height() + GAP)).max(1.)
            as usize;
        if search {
            lane = v.current_lane();
            i = 0;
        } else if matches!(key, "left" | "right") {
            if v.mode != Mode::All {
                return false;
            }
            let next = if key == "left" {
                (0..lane).rev().find(|&l| v.lanes[l].count() > 0)
            } else {
                (lane + 1..v.lane_count()).find(|&l| v.lanes[l].count() > 0)
            };
            let Some(next) = next else { return true };
            lane = next;
        } else if current.is_some() || key == "end" {
            i = match key {
                "up" | "k" => i.saturating_sub(1),
                "pageup" => i.saturating_sub(page),
                "home" => 0,
                "end" => usize::MAX,
                "pagedown" => i + page,
                _ => i + 1,
            };
        }
        let l = &v.lanes[lane];
        if key == "end" && l.has_more() {
            // End is an explicit jump to the last task, even on a long board.
            v.extend_lane(lane, l.shown(), l.count().next_multiple_of(PAGE_SIZE));
        } else if i >= l.rows.len() && l.has_more() && matches!(key, "down" | "j" | "pagedown") {
            if let Some(layers) = &v.layers {
                layers.more[lane].focus(w, c);
            }
            return true;
        }
        let l = &v.lanes[lane];
        if !l.rows.is_empty() {
            i = i.min(l.rows.len() - 1);
            v.focused_lane = Some(lane);
            v.cursor = Some(v.event_id(l.rows[i]));
            v.reveal(lane, i);
            self.root.focus(w, c);
        }
        true
    }
}

impl Board {
    pub(crate) fn bot_range_button(&self, c: &Context<Self>) -> Div {
        let label = self.bots.minutes.map_or_else(
            || tr(Msg::BotsAllTime).to_owned(),
            |m| fmt(Msg::MonitorMinutes, &[("n", &m.to_string())]),
        );
        let label = format!("{} · {label}", tr(Msg::BotsRecent));
        row().flex_none().child(
            control(
                "time-range",
                label.clone(),
                self.range_menu,
                c,
                |b, _, _| {
                    b.range_menu = !b.range_menu;
                    b.display = false;
                },
            )
            .debug_selector(|| "time-range".into())
            .aria_expanded(self.range_menu)
            .px(px(7.))
            .gap(px(4.))
            .text_size(px(11.5))
            .child(label)
            .child(glyph("chevron-down", MUTED, 12.)),
        )
    }
    pub(crate) fn bot_range_options(&self, c: &Context<Self>) -> Div {
        row()
            .flex_wrap()
            .justify_end()
            .px(px(12.))
            .py(px(6.))
            .child(txt(tr(Msg::LocalLastActivity), 11.5, SUB))
            .children([0, 1, 5, 15, 30, 60].map(|m| {
                let val = (m != 0).then_some(m);
                let label = if m == 0 {
                    tr(Msg::BotsAllTime).to_string()
                } else {
                    fmt(Msg::MonitorMinutes, &[("n", &m.to_string())])
                };
                let on = self.bots.minutes == val;
                button(format!("range-{m}"), label, on, c, move |b, _, c| {
                    b.bots.restore_period = None;
                    b.bots.minutes = val;
                    b.range_menu = false;
                    b.refresh_bot_filter(c);
                })
                .aria_selected(on)
            }))
    }
    fn clear_bot_filters(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.bots.bot = None;
        self.bots.platform = None;
        self.bots.minutes = None;
        self.bots.restore_period = None;
        self.bots.mode = Mode::All;
        self.bots.focused_lane = None;
        self.source = None;
        self.model = None;
        self.search.update(c, |s, c| s.set_value("", w, c));
        self.refresh_bot_filter(c);
        self.save_grouping();
        self.root.focus(w, c);
    }
    fn lane_header(
        &self,
        i: usize,
        tabs: bool,
        edge: &drawer::PanelEdge,
        c: &Context<Self>,
    ) -> Div {
        let (name, ink) = meta(i);
        let n = self.bots.lanes[i].count().to_string();
        let on = self.bots.current_lane() == i;
        let tight = tabs && self.bots.lane_count() > 4;
        let label = row()
            .min_w_0()
            .flex_1()
            .gap(px(if tight { 5. } else { 7. }))
            .when(!tight, |d| d.child(dot(ink)))
            .child(
                txt(
                    name,
                    if tight { 11.5 } else { 13. },
                    if !tabs || on { TEXT } else { SUB },
                )
                .flex_shrink_1()
                .font_weight(FontWeight::SEMIBOLD)
                .min_w_0()
                .truncate(),
            )
            .child(drawer::CountBadge(
                txt(n.clone(), 12., ink)
                    .font_weight(FontWeight::SEMIBOLD)
                    .px(px(if tight { 4. } else { 6. }))
                    .py(px(1.))
                    .bg(tint(ink, 0.10))
                    .rounded(px(5.))
                    .flex_none()
                    .id(format!("bot-count-{i}"))
                    .debug_selector(|| format!("bot-count-{i}"))
                    .into_any_element(),
                edge.clone(),
            ));
        let header = row().min_w_0().flex_1().h(px(38.)).gap_0();
        if !tabs {
            return header.px(px(5.)).child(label);
        }
        header.child(
            control(
                format!("bots-lane-{i}"),
                format!("{name} · {n}"),
                on,
                c,
                move |b, w, c| {
                    if b.bots.current_lane() == i {
                        return;
                    }
                    b.bots.mode = match (b.bots.mode, i) {
                        (Mode::All, _) => Mode::All,
                        (_, REVIEW) => Mode::Review,
                        (_, RUNNING) => Mode::Running,
                        _ => Mode::All,
                    };
                    b.bots.focused_lane = Some(i);
                    b.bots.cursor = None;
                    b.close_bot_detail();
                    b.bots.rebuild(&b.query(c), None);
                    b.save_grouping();
                    b.root.focus(w, c);
                },
            )
            .min_w_0()
            .w_full()
            .h(px(33.))
            .debug_selector(|| format!("bots-lane-{i}"))
            .tooltip(tip(format!("{name} · {n}")))
            .px(px(if tight { 5. } else { 8. }))
            .aria_selected(on)
            .bg(if on {
                tint(ink, 0.09)
            } else {
                rgb(SURFACE_DIM)
            })
            .border_color(if on {
                tint(ink, 0.6)
            } else {
                rgb(BORDER_SUBTLE)
            })
            .child(label),
        )
    }
    pub(super) fn kanban_content(
        &mut self,
        w: &Window,
        edge: &drawer::PanelEdge,
        c: &Context<Self>,
    ) -> Div {
        let width = w.viewport_size().width.into();
        let narrow = self.bots.narrow(width);
        let single = narrow || self.bots.mode != Mode::All;
        self.bots.reflow(single);
        let v = &self.bots;
        let count = v.lane_count();
        let active = v.current_lane();
        let filtered = v.filtered()
            || !v.last_query.is_empty()
            || self.source.is_some()
            || self.model.is_some()
            || v.mode != Mode::All;
        let mut bar = row()
            .flex_none()
            .h(px(40.))
            .px(px(16.))
            .gap(px(10.))
            .child(
                control(
                    "bots-filter",
                    tr(Msg::BotsFilter),
                    self.display,
                    c,
                    |b, _, _| {
                        b.range_menu = false;
                        b.display = !b.display;
                    },
                )
                .aria_expanded(self.display)
                .px(px(8.))
                .gap(px(5.))
                .h(px(25.))
                .child(glyph("users", SUB, 13.))
                .child(tr(Msg::BotsFilter))
                .child(glyph("chevron-down", MUTED, 12.)),
            )
            .child(self.bot_heading(c))
            .child(div().flex_1());
        if v.outside > 0 || v.restore_period.is_some() {
            let label = if let Some((m, _, _)) = v.restore_period {
                super::count(Msg::BotsRestorePeriod, m as usize)
            } else {
                super::count(Msg::BotsOutside, v.outside)
            };
            bar = bar.child(
                control("bots-period-review", label.clone(), false, c, |b, w, c| {
                    b.bots.toggle_period(&b.query(c));
                    b.root.focus(w, c);
                })
                .h(px(25.))
                .px(px(8.))
                .min_w_0()
                .flex_shrink_1()
                .border_color(tint(AMBER, 0.45))
                .bg(tint(AMBER, 0.08))
                .tooltip(tip(label.clone()))
                .child(txt(label, 11.5, AMBER).min_w_0().flex_shrink_1().truncate()),
            );
        }
        if filtered {
            bar = bar.child(
                button(
                    "clear-filter",
                    tr(Msg::CommonClearFilters),
                    false,
                    c,
                    |b, w, c| b.clear_bot_filters(w, c),
                )
                .h(px(24.))
                .text_size(px(11.5)),
            );
        }
        let mut pane = col().flex_1().px(px(14.)).pb(px(5.)).gap(px(5.));
        let mut grid = row()
            .items_stretch()
            .min_h_0()
            .flex_1()
            .gap(px(12.))
            .id("bot-board")
            .debug_selector(|| "bot-board".into());
        if narrow {
            pane = pane.child(
                row()
                    .flex_none()
                    .gap(px(6.))
                    .children((0..count).map(|i| self.lane_header(i, true, edge, c))),
            );
        }
        for i in 0..count {
            if single && i != active {
                continue;
            }
            let lane = &v.lanes[i];
            let mut list = col()
                .id(format!("bot-list-{i}"))
                .debug_selector(|| format!("bot-list-{i}"))
                .flex_1()
                .overflow_y_scroll()
                .track_scroll(&lane.scroll);
            if lane.rows.is_empty() {
                let loading =
                    v.sources.iter().enumerate().any(|(p, s)| {
                        s.is_none() && v.platform.is_none_or(|x| x == p) && !v.paused[p]
                    });
                let empty = if loading {
                    Msg::BotsLoading
                } else if i == REVIEW && v.outside == 0 {
                    Msg::BotsClear
                } else if filtered {
                    Msg::BotsEmpty
                } else {
                    Msg::BotsNoTasks
                };
                list = list.child(
                    col()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .py(px(22.))
                        .px(px(8.))
                        .rounded(px(7.))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .child(txt(tr(empty), 12., MUTED).whitespace_normal())
                        .when(single && !loading && v.lanes[REVIEW].count() > 0, |d| {
                            d.child(button(
                                "bots-empty-review",
                                tr(Msg::BotsReview),
                                false,
                                c,
                                |b, _, c| b.set_bot_status(Some(REVIEW), c),
                            ))
                        })
                        .when(single && !loading && v.mode != Mode::All, |d| {
                            d.child(button(
                                "bots-empty-history",
                                tr(Msg::CommonAll),
                                false,
                                c,
                                |b, _, c| b.set_bot_status(None, c),
                            ))
                        }),
                );
            } else {
                list = list.child(self.painted_lane_rows(i, lane.tops[lane.rows.len()], w, c));
                if lane.has_more() {
                    list = list.child(self.more_button(i, c));
                }
            }
            grid = grid.child(
                col()
                    .flex_1()
                    .overflow_hidden()
                    .when(!narrow, |d| {
                        d.child(self.lane_header(i, false, edge, c).flex_none().w_full())
                    })
                    .child(list),
            );
        }
        col().size_full().child(bar).child(pane.child(grid))
    }
    fn more_button(&self, i: usize, c: &Context<Self>) -> Control {
        let v = &self.bots;
        let lane = &v.lanes[i];
        let revision = lane.revision;
        let more = tr(Msg::BotsMore);
        let progress = format!("{} / {}", lane.shown(), lane.count());
        control(
            format!("bots-load-more-{i}"),
            format!("{} · {more} · {progress}", meta(i).0),
            false,
            c,
            move |b, w, c| {
                let v = &mut b.bots;
                let first = v.lanes[i].rows.len();
                if !v.show_more(i, revision) {
                    return;
                }
                v.action_revision += 1;
                if w.last_input_was_keyboard() {
                    v.focused_lane = Some(i);
                    v.cursor = Some(v.event_id(v.lanes[i].rows[first]));
                    v.reveal(i, first);
                }
                b.root.focus(w, c);
            },
        )
        .track_focus(&v.layers.as_ref().unwrap().more[i])
        .debug_selector(|| format!("bots-load-more-{i}"))
        .h(px(32.))
        .w_full()
        .justify_center()
        .gap(px(6.))
        .child(glyph("chevron-down", SUB, 13.))
        .child(more)
        .child(txt(progress, 11.5, SUB))
    }

    pub(super) fn lane_rows(&self, i: usize, c: &Context<Self>) -> AnyElement {
        let lane = &self.bots.lanes[i];
        let tops = lane.tops.clone();
        virtual_rows::rows(
            c,
            0..lane.rows.len(),
            move |j| tops[j],
            move |b, range, c| {
                col()
                    .w_full()
                    .gap_0()
                    .children(range.map(|j| b.kanban_row(i, j, c)))
            },
        )
        .into_any_element()
    }
    fn task_observation(&self, key: Ref, run: Option<usize>) -> (Option<&'static str>, bool) {
        let v = &self.bots;
        let (bot, t) = v.get(key);
        let mut unread = false;
        let mut reason = None;
        let mut observe = |source: Option<&str>, id: Option<&str>, ask: bool| {
            let Some(s) = source
                .zip(id)
                .and_then(|(src, id)| self.data.get_session(src, id))
            else {
                return;
            };
            unread |= s.unread();
            if ask && self.status.is_none() && s.connected() && s.phase() == Phase::Waiting {
                match s.current().and_then(|r| r.waiting_reason.as_deref()) {
                    Some("approval") => reason = Some(tr(Msg::MonitorApprovalNeeded)),
                    Some("user_input") if reason.is_none() => {
                        reason = Some(tr(Msg::MonitorInputNeeded))
                    }
                    _ => {}
                }
            }
        };
        if run.is_none() {
            let verified_hermes = bot.platform == Platform::Hermes
                && bot.id == "default"
                && v.index(key.p)
                    .snapshot
                    .bots
                    .iter()
                    .filter(|b| b.assignment == Assignment::Assigned)
                    .count()
                    == 1;
            let source = t
                .provider
                .as_deref()
                .or(verified_hermes.then_some("Hermes"));
            observe(
                source,
                t.session.as_deref(),
                t.state == State::NeedsYou || verified_hermes && v.task_stats(key).1,
            );
        }
        for (i, r) in t.runs.iter().enumerate() {
            if run.is_none_or(|n| n == i)
                && v.matches_session(r.provider.as_ref(), r.session.as_ref())
            {
                observe(
                    r.provider.as_deref(),
                    r.session.as_deref(),
                    r.state == State::NeedsYou,
                );
            }
        }
        (reason, unread)
    }

    fn kanban_row(&self, lane: usize, i: usize, c: &Context<Self>) -> Div {
        let v = &self.bots;
        let list = &v.lanes[lane];
        let e = list.rows[i];
        let height = list.tops[i + 1] - list.tops[i];
        let (bot, t) = v.get(e.key);
        let id = v.event_id(e);
        let focused = v.cursor.as_ref() == Some(&id);
        let active = !v.closing && v.selection == Some(e.key) && v.selected_worker == id.2;
        let online = v.online(e.key.p);
        let (reason, unread) = self.task_observation(e.key, e.worker);
        let (running, ask, _) = v.task_stats(e.key);
        let owner = v.bot_label(bot);
        let title = name(t);
        let extra = v.extra(e.key);
        let task_state = e.worker.map_or(t.state, |j| t.runs[j].state);
        let (raw, mut tone) = state(task_state);
        let mut status = raw.to_owned();
        if let Some(reason) = reason {
            status = if task_state == State::NeedsYou {
                reason.into()
            } else {
                format!("{reason} · {raw}")
            };
            tone = AMBER;
        } else if e.worker.is_none() && ask && task_state != State::NeedsYou {
            status = format!("{} · {raw}", tr(Msg::BotsReview));
            tone = AMBER;
        } else if e.worker.is_none() && running && task_state != State::Running {
            status = format!(
                "{} · {} · {raw}",
                tr(Msg::BotsWorker),
                tr(Msg::CommonRunning)
            );
            tone = ACCENT;
        }
        if !online {
            status = format!("{} · {status}", tr(Msg::BotsLastKnown));
            tone = MUTED;
        }
        let when = if !online {
            date(v.index(e.key.p).snapshot.checked)
        } else if let Some(j) = e.worker {
            let r = &t.runs[j];
            date(r.end.unwrap_or(r.start))
        } else if t.kind == Kind::Worker && lane == CLOSED {
            // A standalone dispatch has no child row. Its start is never a finish time.
            date(t.end.unwrap_or_default())
        } else if let Some(next) = t.next.filter(|_| t.state == State::Planned) {
            format!("{} {}", tr(Msg::BotsNext), date(next))
        } else if t.start > 0
            && t.start <= now()
            && (t.state == State::Running || t.end.is_some_and(|end| end >= t.start))
        {
            elapsed(t.end.unwrap_or_else(now) - t.start)
        } else {
            date(t.at)
        };
        let label = if let Some(j) = e.worker {
            format!("{} {} · {title}", tr(Msg::BotsWorker), j + 1)
        } else {
            title.clone()
        };
        let label = format!(
            "{} / {owner} · {label} · {status} · {when} {} {}",
            bot.platform.name(),
            extra.as_deref().unwrap_or_default(),
            if unread {
                tr(Msg::MonitorUnreadResultsLower)
            } else {
                ""
            }
        );
        let target = id.clone();
        let click = raw_control(
            format!("bots-row-{lane}-{i}"),
            label.clone(),
            active,
            c,
            move |b, w, c| {
                if let Some((l, j)) = b.bots.position(&target) {
                    b.open_bot_event(b.bots.lanes[l].rows[j], w, c);
                }
            },
        )
        .debug_selector(|| format!("bot-event-{lane}-{i}"))
        .aria_selected(active)
        .when(!self.bot_detail_open(), |d| d.tooltip(tip(label)))
        .w_full()
        .min_w_0()
        .px(px(12.))
        .border_color(rgb(if active || focused {
            ACCENT
        } else {
            BORDER_CARD
        }))
        .bg(rgb(if active {
            SELECTED
        } else if focused {
            FOCUS
        } else {
            SURFACE
        }))
        .hover(|s| s.bg(rgb(HEADER_ELEVATED)).border_color(rgb(MUTED)));
        let outer = col().h(px(height)).w_full().flex_none();
        if let Some(j) = e.worker {
            return outer.pl(px(14.)).child(
                click
                    .h(px(WORKER - 3.))
                    .gap(px(6.))
                    .child(glyph("corner-down-right", MUTED, 12.))
                    .child(txt(format!("{} {}", tr(Msg::BotsWorker), j + 1), 11.5, SUB))
                    .child(truncate(status, 11.5, tone))
                    .child(txt(when, 11., MUTED)),
            );
        }
        let h = v.card_height() + if extra.is_some() { EXTRA } else { 0. };
        let owner_line = row()
            .min_w_0()
            .gap(px(7.))
            .child(avatar(bot, 23.))
            .child(truncate(owner, 13., TEXT_SOFT).font_weight(FontWeight::SEMIBOLD))
            .children(provider_icon::source_icon_opt(bot.platform.name(), 13.))
            .child(txt(bot.platform.name(), 11., MUTED).flex_none());
        let status_line = row()
            .min_w_0()
            .gap(px(6.))
            .child(dot(tone))
            .child(truncate(status, 11.5, tone))
            .when(unread, |d| {
                d.child(
                    txt(tr(Msg::MonitorUnreadResultsLower), 11., GREEN)
                        .min_w_0()
                        .truncate(),
                )
            })
            .child(txt(when, 11., MUTED).flex_none());
        let body = col()
            .w_full()
            .gap(px(6.))
            .child(
                row()
                    .min_w_0()
                    .gap(px(7.))
                    .child(truncate(title, 14., TEXT).font_weight(FontWeight::SEMIBOLD))
                    .when_some(t.number, |r, n| {
                        r.child(mono(format!("#{n}"), 11., MUTED).flex_none())
                    }),
            )
            .child(if v.dense {
                row()
                    .gap(px(16.))
                    .min_w_0()
                    .child(owner_line.flex_1())
                    .child(status_line.flex_1())
            } else {
                col().gap(px(6.)).child(owner_line).child(status_line)
            })
            .when_some(extra, |d, text| {
                d.child(txt(text, 11.5, BLUE).min_w_0().truncate())
            });
        let row_shell = outer.child(click.h(px(h)).child(body));
        let Some(children) = v.children.get(&e.key) else {
            return row_shell;
        };
        let open = v.expanded.contains(&v.task_id(e.key));
        let mut caption = worker_total(children.len());
        let needs = children.iter().any(|&i| t.runs[i].state == State::NeedsYou);
        if needs {
            caption.push_str(&format!(" · {}", reason.unwrap_or(tr(Msg::BotsReview))));
        }
        row_shell.child(
            control(
                format!("bots-workers-{lane}-{i}"),
                caption.clone(),
                false,
                c,
                move |b, w, c| {
                    b.bots.toggle_workers(&id);
                    b.root.focus(w, c);
                },
            )
            .aria_expanded(open)
            .h(px(TOGGLE - 1.))
            .w_full()
            .px(px(10.))
            .gap(px(6.))
            .border_0()
            .bg(rgb(SURFACE_DIM))
            .child(glyph(
                if open {
                    "chevron-down"
                } else {
                    "chevron-right"
                },
                SUB,
                13.,
            ))
            .child(truncate(
                caption,
                11.5,
                if needs && online { AMBER } else { SUB },
            )),
        )
    }
}

#[cfg(all(test, debug_assertions))]
mod paging_tests;
