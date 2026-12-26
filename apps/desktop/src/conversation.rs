use super::*;
use aitm::conversation::{Content, Cursor, Entry, Error, Operation, Page as Batch, Query, Source};
use std::{
    ops::Range,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

const SETTING: &str = "show-local-conversations";
const CACHE: usize = 480;
const HEADER: f32 = 36.;
const DATE: f32 = 27.;

fn original_session_hint(s: &Session) -> Msg {
    // The title may already contain the project, so a missing prefix alone
    // does not mean the inspector omits the project.
    if session_folder(s).is_some_and(|folder| folder != s.name()) {
        Msg::ChatFindOriginal
    } else {
        Msg::ChatFindOriginalByTitle
    }
}

type Id = (u64, usize);
fn key(item: &Entry) -> Id {
    (item.start, item.part)
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fetch {
    Latest,
    Older,
    Newer,
    Poll,
}
struct Job {
    cancel: Arc<AtomicBool>,
    kind: Fetch,
    _task: Task<()>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
struct Row {
    range: Range<usize>,
    date: Option<chrono::NaiveDate>,
}
struct Log {
    source: Source,
    list: ListState,
    entries: Vec<Entry>,
    rows: Vec<Row>,
    results: BTreeMap<String, bool>,
    expanded: BTreeSet<Id>,
    copied: Option<(Id, usize)>,
    before: Option<Cursor>,
    after: Option<Cursor>,
    live: Option<Cursor>,
    behind: bool,
    new: usize,
    job: Option<Job>,
    failed: Option<Fetch>,
    next: Instant,
    queued: bool,
}
pub(super) struct State {
    pub enabled: bool,
    pub activity: bool,
    #[cfg(test)]
    reads: usize,
    log: Option<Log>,
    parked: std::collections::VecDeque<(Key, Log)>,
}
impl State {
    pub fn load() -> Self {
        Self {
            enabled: aitm::ipc::dir().is_ok_and(|d| d.join(SETTING).is_file()),
            activity: false,
            #[cfg(test)]
            reads: 0,
            log: None,
            parked: Default::default(),
        }
    }
    pub fn clear(&mut self) {
        self.log = None;
        self.parked.clear();
    }
    pub(super) fn park(&mut self, key: Key) {
        if let Some(mut log) = self.log.take() {
            // Cancels the read and invalidates the completion ticket.
            log.job = None;
            log.queued = false;
            log.copied = None;
            self.parked.retain(|(k, _)| k != &key);
            self.parked.push_front((key, log));
            self.parked.truncate(8);
        }
    }
}
impl Log {
    fn new(source: Source, c: &Context<Board>) -> Self {
        let list = ListState::new(1, ListAlignment::Bottom, px(200.));
        list.set_follow_mode(FollowMode::Tail);
        let view = c.weak_entity();
        list.set_scroll_handler(move |_, w, _| {
            let view = view.clone();
            w.on_next_frame(move |_, c| {
                let _ = view.update(c, |b, c| b.chat_scroll(c));
            });
        });
        Self {
            source,
            list,
            entries: vec![],
            rows: vec![],
            results: BTreeMap::new(),
            expanded: BTreeSet::new(),
            copied: None,
            before: None,
            after: None,
            live: None,
            behind: false,
            new: 0,
            job: None,
            failed: None,
            next: Instant::now(),
            queued: false,
        }
    }
    fn earlier(&self) -> bool {
        self.before.as_ref().is_some_and(|p| p.offset != 0)
    }
    fn following(&self) -> bool {
        !self.behind && self.list.is_following_tail()
    }
    fn query(&self, kind: Fetch) -> Option<Query> {
        Some(match kind {
            Fetch::Latest => Query::Latest,
            Fetch::Older => Query::Before(self.before.clone()?),
            Fetch::Newer => Query::After(self.after.clone()?),
            Fetch::Poll => Query::After(self.live.clone()?),
        })
    }
    fn apply(&mut self, kind: Fetch, page: Batch) {
        let Batch {
            mut entries,
            before,
            after,
            more_newer,
        } = page;
        let following = self.following();
        let top = self.list.logical_scroll_top();
        let anchor = self
            .rows
            .get(top.item_ix.saturating_sub(1))
            .map(|r| (key(&self.entries[r.range.start]), r.date.is_some()));
        if kind == Fetch::Latest {
            self.entries.clear();
            self.expanded.clear();
            self.behind = false;
            self.new = 0;
            self.before = Some(before.clone());
            self.live = Some(after.clone());
        }
        if kind == Fetch::Poll {
            self.live = Some(after.clone());
            if let (Some(old), Some(first)) = (self.entries.last(), entries.first())
                && old.mirror(first)
            {
                entries.remove(0);
            }
            if !following {
                self.new += entries.iter().filter(|e| e.speech()).count();
            }
            if self.behind {
                return;
            }
            if entries.is_empty() {
                self.after = Some(after);
                return;
            }
        }
        if kind == Fetch::Older {
            self.before = Some(before);
            entries.append(&mut self.entries);
            self.entries = entries;
        } else {
            self.after = Some(after.clone());
            if kind == Fetch::Newer {
                self.behind = more_newer;
                if !self.behind {
                    self.live = Some(after);
                }
            }
            self.entries.extend(entries);
        }
        // Retain a bounded window around the reader. When the opposite end is
        // evicted, use its file boundary to page back without a full rescan.
        if self.entries.len() > CACHE {
            let trim_tail =
                kind == Fetch::Older || (kind == Fetch::Poll && !following && top.item_ix < 50);
            if trim_tail {
                let mut n = CACHE;
                while self.entries[n - 1].start == self.entries[n].start {
                    n -= 1;
                }
                self.entries.truncate(n);
                self.after = Some(self.after.as_ref().unwrap().at(self.entries[n - 1].end));
                self.behind = true;
                self.list.set_follow_mode(FollowMode::Normal);
            } else {
                let mut n = self.entries.len() - CACHE;
                while self.entries[n - 1].start == self.entries[n].start {
                    n += 1;
                }
                self.entries.drain(..n);
                self.before = Some(self.before.as_ref().unwrap().at(self.entries[0].start));
            }
        }
        self.rebuild();
        self.list.reset(self.rows.len() + 1);
        if kind == Fetch::Latest || (following && kind != Fetch::Older) {
            self.list.set_follow_mode(FollowMode::Tail);
        } else if let Some((id, had_date)) = anchor
            && let Some(i) = self
                .rows
                .iter()
                .position(|r| r.range.clone().any(|j| key(&self.entries[j]) == id))
        {
            let mut offset = top.offset_in_item;
            if top.item_ix == 0 {
                offset -= px(HEADER);
            }
            if had_date && self.rows[i].date.is_none() {
                offset -= px(DATE);
            }
            self.list.scroll_to(ListOffset {
                item_ix: i + 1,
                offset_in_item: offset,
            });
        }
    }
    fn rebuild(&mut self) {
        self.results.clear();
        self.rows.clear();
        let mut previous = None;
        let mut in_tools = false;
        for (i, e) in self.entries.iter().enumerate() {
            if let Content::Result { id, failed } = &e.content {
                self.results.insert(id.clone(), *failed);
                continue;
            }
            let date = e
                .time
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|d| d.with_timezone(&chrono::Local).date_naive());
            let divider = date.filter(|_| date != previous);
            if date.is_some() {
                previous = date;
            }
            if in_tools && !e.speech() && divider.is_none() {
                self.rows.last_mut().unwrap().range.end = i + 1;
            } else {
                self.rows.push(Row {
                    range: i..i + 1,
                    date: divider,
                });
            }
            in_tools = !e.speech();
        }
        self.expanded
            .retain(|id| self.entries.iter().any(|e| key(e) == *id));
    }
}

impl Board {
    pub(super) fn set_conversation(&mut self, on: bool) {
        if settings::save_toggle(SETTING, on).is_ok() {
            self.chat.enabled = on;
            if !on {
                self.chat.clear();
            }
        } else {
            self.notice = tr(Msg::ChatError).into();
        }
    }
    fn can_read(&self, s: &Session) -> bool {
        self.show_prompts
            && self.status.is_none()
            && s.connected()
            && self.confidence(s) == monitor::Confidence::Known
            && !self.data.is_paused(&s.source)
    }
    pub(super) fn sync_chat(&mut self, c: &mut Context<Self>) {
        if !self.chat.enabled || !self.show_prompts || self.status.is_some() {
            self.chat.clear();
            return;
        }
        let data = &self.data;
        self.chat.parked.retain(|((src, id), log)| {
            data.get_session(src, id).is_some_and(|s| {
                s.connected()
                    && monitor::Confidence::at(s, false, data.is_paused(src), now())
                        == monitor::Confidence::Known
                    && Source::new(s).as_ref() == Some(&log.source)
            })
        });
        if !self.detail {
            if let Some(key) = self.tool_calls.session.key.clone() {
                self.chat.park(key);
            }
            return;
        }
        let source = self
            .chosen()
            .filter(|s| self.chat.enabled && self.can_read(s))
            .and_then(Source::new);
        let Some(source) = source else {
            self.chat.log = None;
            return;
        };
        if self.chat.log.as_ref().is_none_or(|l| l.source != source) {
            self.chat.log = self
                .chat
                .parked
                .iter()
                .position(|(k, l)| Some(k) == self.selected.as_ref() && l.source == source)
                .and_then(|i| self.chat.parked.remove(i))
                .map(|(_, l)| l)
                .or_else(|| Some(Log::new(source, c)));
        }
        if self.chat.activity {
            return;
        }
        let l = self.chat.log.as_ref().unwrap();
        if l.failed.is_none() && l.job.is_none() && l.next <= Instant::now() {
            self.fetch_chat(
                if l.before.is_none() {
                    Fetch::Latest
                } else {
                    Fetch::Poll
                },
                c,
            );
        }
    }
    fn fetch_chat(&mut self, kind: Fetch, c: &mut Context<Self>) {
        let Some(l) = self.chat.log.as_mut() else {
            return;
        };
        if let Some(job) = &l.job {
            if kind == Fetch::Older && job.kind != Fetch::Older {
                l.queued = true;
            }
            return;
        }
        let Some(query) = l.query(kind) else {
            return;
        };
        l.failed = None;
        let source = l.source.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let ticket = cancel.clone();
        #[cfg(test)]
        {
            self.chat.reads += 1;
        }
        let task = c.spawn(async move |this, c| {
            let token = ticket.clone();
            let result = c
                .background_executor()
                .spawn(async move { source.page(query, &token) })
                .await;
            let _ = this.update(c, |b, c| {
                let Some(l) = b.chat.log.as_mut() else {
                    return;
                };
                if !l
                    .job
                    .as_ref()
                    .is_some_and(|j| Arc::ptr_eq(&ticket, &j.cancel))
                {
                    return;
                }
                l.job = None;
                l.next = Instant::now() + Duration::from_millis(800);
                match result {
                    Ok(page) => {
                        let quiet = kind == Fetch::Poll && page.entries.is_empty() && !l.queued;
                        if page.more_newer && kind == Fetch::Poll {
                            l.next = Instant::now();
                        }
                        l.apply(kind, page);
                        if quiet {
                            return;
                        }
                    }
                    Err(Error::Changed | Error::Unavailable) => {
                        *l = Log::new(l.source.clone(), c);
                        l.failed = Some(Fetch::Latest);
                    }
                    Err(_) => l.failed = Some(kind),
                }
                if std::mem::take(&mut l.queued) && l.earlier() && l.failed.is_none() {
                    b.fetch_chat(Fetch::Older, c);
                }
                c.notify();
            });
        });
        l.job = Some(Job {
            kind,
            cancel,
            _task: task,
        });
    }
    fn chat_scroll(&mut self, c: &mut Context<Self>) {
        if self.chat.activity {
            return;
        }
        let Some(l) = self.chat.log.as_mut() else {
            return;
        };
        let top = l.list.logical_scroll_top();
        let y = -l.list.scroll_px_offset_for_scrollbar().y;
        let distance = l.list.max_offset_for_scrollbar().y - y;
        if l.behind && distance <= px(48.) && l.failed.is_none() {
            self.fetch_chat(Fetch::Newer, c);
        } else if top.item_ix <= 2 && y <= px(80.) && l.earlier() && l.failed.is_none() {
            self.fetch_chat(Fetch::Older, c);
        } else if distance <= px(1.) && !l.behind {
            l.new = 0;
            if !l.list.is_following_tail() {
                l.list.set_follow_mode(FollowMode::Tail);
            }
        }
        c.notify();
    }
    pub(super) fn chat_key(&mut self, key: &str, c: &mut Context<Self>) -> bool {
        if !self.detail || self.chat.activity {
            return false;
        }
        let Some(log) = self.chat.log.as_mut() else {
            return false;
        };
        let list = &log.list;
        let page = (list.viewport_bounds().size.height - px(32.)).max(px(32.));
        match key {
            "home" => list.scroll_to(ListOffset::default()),
            "end" => {
                self.chat_latest(c);
                return true;
            }
            "pageup" if list.is_following_tail() => {
                let y = (list.max_offset_for_scrollbar().y - page).max(px(0.));
                list.set_offset_from_scrollbar(point(px(0.), -y));
            }
            "pageup" => list.scroll_by(-page),
            "pagedown" => list.scroll_by(page),
            _ => return false,
        }
        self.chat_scroll(c);
        true
    }
    fn chat_latest(&mut self, c: &mut Context<Self>) {
        let Some(l) = self.chat.log.as_mut() else {
            return;
        };
        if l.behind {
            l.job = None;
            self.fetch_chat(Fetch::Latest, c);
        } else {
            l.list.set_follow_mode(FollowMode::Tail);
            l.new = 0;
        }
    }
    fn toggle_row(&mut self, id: Id) {
        let Some(l) = self.chat.log.as_mut() else {
            return;
        };
        if !l.expanded.remove(&id) {
            l.expanded.insert(id);
        }
        if let Some(i) = l
            .rows
            .iter()
            .position(|r| key(&l.entries[r.range.start]) == id)
        {
            l.list.remeasure_items(i + 1..i + 2);
        }
    }
}

impl Board {
    pub(super) fn chat_tabs(&self, c: &Context<Self>) -> Div {
        let mut tabs = row()
            .w_full()
            .gap(px(20.))
            .border_b_1()
            .border_color(rgb(LINE));
        for (activity, label, id) in [
            (false, Msg::ChatTab, "chat-tab"),
            (true, Msg::ChatActivity, "chat-activity"),
        ] {
            let selected = self.chat.activity == activity;
            tabs = tabs.child(
                control(id, tr(label), selected, c, move |b, _, _| {
                    b.chat.activity = activity
                })
                .h(px(33.))
                .gap(px(5.))
                .rounded_none()
                .border_0()
                .border_b_2()
                .border_color(if selected {
                    Hsla::from(rgb(0x69d8c9))
                } else {
                    transparent_black()
                })
                .bg(transparent_black())
                .text_color(rgb(if selected { TEXT } else { SUB }))
                .aria_selected(selected)
                .when(!activity, |t| {
                    t.child(glyph(
                        "message-square",
                        if selected { 0x8dded2 } else { SUB },
                        13.,
                    ))
                })
                .child(tr(label)),
            );
        }
        tabs
    }
    pub(super) fn conversation_panel(
        &self,
        s: &Session,
        w: &mut Window,
        c: &mut Context<Self>,
    ) -> Div {
        let panel = col()
            .flex_1()
            .min_h_0()
            .w_full()
            .max_w(px(900.))
            .mx_auto()
            .px(px(14.))
            .overflow_hidden();
        let info = col().w_full().py(px(18.)).gap(px(12.)).items_start();
        let message = |m| {
            txt(tr(m), 13., SUB)
                .w_full()
                .whitespace_normal()
                .line_height(px(20.))
        };
        let activity = button(
            "chat-show-activity",
            tr(Msg::ChatActivity),
            false,
            c,
            |b, _, _| b.chat.activity = true,
        );
        if !self.can_read(s) {
            return panel.child(
                info.child(message(Msg::ChatHidden))
                    .child(activity.accessibility_id("chat-hidden")),
            );
        }
        // The source and title are already visible in the inspector. No transcript,
        // preview, command arguments or private identifiers are needed to find it.
        let info = info.when(
            s.phase() == Phase::Waiting
                && s.current().is_some_and(|run| {
                    matches!(
                        run.waiting_reason.as_deref(),
                        Some("approval" | "user_input")
                    )
                }),
            |info| {
                let hint = fmt(original_session_hint(s), &[("source", source_label(s))]);
                info.child(
                    txt(hint.clone(), 12.5, TEXT_SOFT)
                        .w_full()
                        .whitespace_normal()
                        .id("chat-find-original")
                        .accessibility_id("chat-find-original")
                        .role(Role::Label)
                        .aria_label(hint),
                )
            },
        );
        if Source::new(s).is_none() {
            return panel.child(
                info.child(message(Msg::ChatUnsupported))
                    .child(activity.accessibility_id("chat-unsupported")),
            );
        }
        if !self.chat.enabled {
            return panel.child(info.child(message(Msg::ChatPrivacy)).child(primary_cta(
                "chat-enable",
                tr(Msg::ChatEnable),
                None,
                c,
                |b, _, _| b.set_conversation(true),
            )));
        }
        let Some(l) = self.chat.log.as_ref() else {
            return panel;
        };
        if l.failed == Some(Fetch::Latest) {
            return panel.child(info.child(message(Msg::ChatError)).child(button(
                "chat-retry",
                tr(Msg::CommonRetry),
                false,
                c,
                |b, _, c| b.fetch_chat(Fetch::Latest, c),
            )));
        }
        if l.before.is_none() {
            return panel.child(info.child(message(Msg::CommonLoading)));
        }
        if l.rows.is_empty() && !l.earlier() && l.failed.is_none() {
            return panel.child(
                info.child(
                    message(Msg::ChatEmpty)
                        .id("chat-empty")
                        .role(Role::Label)
                        .accessibility_id("chat-empty")
                        .aria_label(tr(Msg::ChatEmpty)),
                ),
            );
        }
        // A header or date may have scrolled out as older rows were inserted.
        // Measure just the preceding rows to turn the saved screen coordinate
        // into a real item offset, so the newly revealed strip also paints.
        let mut anchor = l.list.logical_scroll_top();
        if anchor.offset_in_item < px(0.) && anchor.item_ix > 0 {
            let width = l.list.viewport_bounds().size.width;
            while anchor.offset_in_item < px(0.) && anchor.item_ix > 0 {
                anchor.item_ix -= 1;
                let mut row = self.chat_row(anchor.item_ix, c).into_any_element();
                anchor.offset_in_item += row
                    .layout_as_root(
                        size(AvailableSpace::Definite(width), AvailableSpace::MinContent),
                        w,
                        c,
                    )
                    .height;
            }
            l.list.scroll_to(anchor);
        }
        let view = c.entity();
        let mut panel = panel.child(
            list(l.list.clone(), move |i, _, c| {
                view.update(c, |b, c| b.chat_row(i, c).into_any_element())
            })
            .flex_1()
            .w_full()
            .min_h_0(),
        );
        if let Some(failed @ (Fetch::Poll | Fetch::Newer)) = l.failed {
            panel = panel.child(
                button(
                    "chat-refresh",
                    format!("{} · {}", tr(Msg::ChatError), tr(Msg::CommonRetry)),
                    false,
                    c,
                    move |b, _, c| b.fetch_chat(failed, c),
                )
                .mx_auto(),
            );
        }
        if !l.following() || l.new > 0 {
            let label = if l.new == 0 {
                tr(Msg::ChatLatest).to_owned()
            } else {
                format!("{} {} · {}", tr(Msg::ChatNew), l.new, tr(Msg::ChatLatest))
            };
            panel = panel.child(
                row()
                    .flex_none()
                    .py(px(7.))
                    .justify_center()
                    .w_full()
                    .child(
                        control("chat-latest", label.clone(), true, c, |b, _, c| {
                            b.chat_latest(c)
                        })
                        .rounded_full()
                        .h(px(30.))
                        .gap(px(6.))
                        .px(px(13.))
                        .bg(rgb(0x233e40))
                        .border_color(rgb(0x406662))
                        .text_color(rgb(0xacede5))
                        .child(glyph("arrow-down", 0xacede5, 13.))
                        .child(label),
                    ),
            );
        }
        panel
    }
    fn chat_row(&self, i: usize, c: &Context<Self>) -> Div {
        let Some(l) = self.chat.log.as_ref() else {
            return div();
        };
        if i == 0 {
            let bar = row().w_full().h(px(HEADER)).justify_center();
            if !l.earlier() {
                let label = tr(Msg::ChatStart);
                return bar.child(
                    txt(label, 11.5, MUTED)
                        .id("chat-start")
                        .role(Role::Label)
                        .accessibility_id("chat-start")
                        .aria_label(label),
                );
            }
            if l.job.as_ref().is_some_and(|j| j.kind == Fetch::Older) {
                return bar.child(txt(tr(Msg::CommonLoading), 12., SUB));
            }
            let label = if l.failed == Some(Fetch::Older) {
                tr(Msg::CommonRetry)
            } else {
                tr(Msg::ChatEarlier)
            };
            return bar.child(
                control("chat-earlier", label, false, c, |b, _, c| {
                    b.fetch_chat(Fetch::Older, c)
                })
                .px(px(8.))
                .gap(px(5.))
                .bg(transparent_black())
                .border_0()
                .text_color(rgb(0x91dcd0))
                .child(glyph("arrow-up", 0x91dcd0, 12.))
                .child(label),
            );
        }
        let Some(r) = l.rows.get(i - 1) else {
            return div();
        };
        let item = &l.entries[r.range.start];
        let id = key(item);
        let expanded = l.expanded.contains(&id);
        let mut group = col().w_full().min_w_0().pb(px(14.)).gap(px(5.));
        if let Some(date) = r.date {
            let date = if date == chrono::Local::now().date_naive() {
                tr(Msg::ChatToday).into()
            } else {
                date.to_string()
            };
            group = group.child(
                row()
                    .w_full()
                    .h(px(DATE - 5.))
                    .gap(px(9.))
                    .pb(px(5.))
                    .child(line().flex_1())
                    .child(txt(date, 11., MUTED))
                    .child(line().flex_1()),
            );
        }
        match &item.content {
            Content::Text {
                user,
                body,
                truncated,
            } => {
                let name = if *user {
                    tr(Msg::ChatMe)
                } else if l.source.is_codex() {
                    "Codex"
                } else {
                    "Claude Code"
                };
                let when = item
                    .time
                    .map(|ms| clock(ms).chars().take(5).collect::<String>())
                    .unwrap_or_default();
                group = group.child(
                    row()
                        .w_full()
                        .gap(px(6.))
                        .when(*user, |r| r.justify_end())
                        .when(!*user, |r| r.child(glyph("terminal", 0x89d9ce, 14.)))
                        .child(txt(name, 12., TEXT_SOFT).font_weight(FontWeight::SEMIBOLD))
                        .child(mono(when, 10.5, MUTED)),
                );
                let mut text = col()
                    .min_w_0()
                    .gap(px(6.))
                    .when(*user, |d| {
                        d.ml_auto()
                            .max_w(relative(0.88))
                            .px(px(11.))
                            .py(px(8.))
                            .bg(rgb(0x23393b))
                            .border_1()
                            .border_color(rgb(0x305051))
                            .rounded(px(11.))
                            .rounded_tr(px(3.))
                    })
                    .when(!*user, |d| d.w_full());
                let cut = body
                    .char_indices()
                    .nth(480)
                    .map_or(body.len(), |(n, _)| n)
                    .min(
                        body.match_indices('\n')
                            .nth(11)
                            .map_or(body.len(), |(n, _)| n),
                    );
                let shown = if expanded {
                    body.as_str()
                } else {
                    &body[..cut]
                };
                for (n, part) in shown.split("```").enumerate() {
                    if n % 2 == 0 {
                        if !part.trim().is_empty() {
                            text = text.child(
                                txt(
                                    part.trim().to_owned(),
                                    13.,
                                    if *user { 0xe2f6f3 } else { 0xdfe3e9 },
                                )
                                .max_w_full()
                                .whitespace_normal()
                                .line_height(px(20.)),
                            );
                        }
                    } else {
                        let (lang, code) = part.split_once('\n').unwrap_or(("", part));
                        let code = code.trim_end_matches('\n').to_owned();
                        let copy = code.clone();
                        let label = tr(if l.copied == Some((id, n)) {
                            Msg::ChatCopied
                        } else {
                            Msg::CommonCopy
                        });
                        text = text.child(
                            col()
                                .w_full()
                                .min_w_0()
                                .p(px(7.))
                                .bg(rgb(0x10151b))
                                .rounded(px(6.))
                                .gap(px(4.))
                                .child(
                                    row()
                                        .w_full()
                                        .justify_between()
                                        .child(mono(
                                            lang.chars().take(16).collect::<String>(),
                                            11.,
                                            SUB,
                                        ))
                                        .child(
                                            button(
                                                format!("chat-copy-{}-{}-{n}", id.0, id.1),
                                                label,
                                                false,
                                                c,
                                                move |b, _, c| {
                                                    c.write_to_clipboard(
                                                        ClipboardItem::new_string(copy.clone()),
                                                    );
                                                    if let Some(l) = b.chat.log.as_mut() {
                                                        l.copied = Some((id, n));
                                                    }
                                                },
                                            )
                                            .debug_selector(|| "conversation-copy".into())
                                            .h(px(21.)),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(("chat-code", i * 512 + n))
                                        .w_full()
                                        .overflow_x_scroll()
                                        .child(highlight(&code)),
                                ),
                        );
                    }
                }
                if cut < body.len() {
                    text = text.child(
                        button(
                            format!("chat-fold-{}-{}", id.0, id.1),
                            tr(if expanded {
                                Msg::ChatFold
                            } else {
                                Msg::ChatExpand
                            }),
                            false,
                            c,
                            move |b, _, _| b.toggle_row(id),
                        )
                        .self_start()
                        .h(px(23.)),
                    );
                }
                if *truncated && expanded {
                    text = text.child(txt(tr(Msg::ChatLimit), 11., SUB));
                }
                group.child(text)
            }
            _ => {
                let calls = l.entries[r.range.clone()]
                    .iter()
                    .filter_map(|e| match &e.content {
                        Content::Call { id, operation } => {
                            Some((*operation, l.results.get(id).copied()))
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                let failed = calls
                    .iter()
                    .filter(|(_, status)| *status == Some(true))
                    .count();
                let mut title = format!("{} {}", tr(Msg::ChatTools), calls.len());
                if failed > 0 {
                    title.push_str(&format!(" · {} {failed}", tr(Msg::CommonFailed)));
                }
                let details = [
                    Operation::Search,
                    Operation::Read,
                    Operation::Edit,
                    Operation::Run,
                    Operation::Other,
                ]
                .iter()
                .filter_map(|op| {
                    let count = calls.iter().filter(|(k, _)| k == op).count();
                    (count > 0).then(|| format!("{} {count}", operation(*op)))
                })
                .collect::<Vec<_>>()
                .join(" · ");
                group = group.child(
                    control(
                        format!("chat-tools-{}", id.0),
                        title.clone(),
                        false,
                        c,
                        move |b, _, _| b.toggle_row(id),
                    )
                    .aria_expanded(expanded)
                    .self_start()
                    .max_w_full()
                    .min_w_0()
                    .gap(px(6.))
                    .px(px(8.))
                    .h(px(29.))
                    .bg(rgb(0x1e232a))
                    .child(glyph(
                        if expanded {
                            "chevron-down"
                        } else {
                            "chevron-right"
                        },
                        SUB,
                        12.,
                    ))
                    .child(txt(
                        title,
                        11.5,
                        if failed > 0 { AMBER_SOFT } else { TEXT_SOFT },
                    ))
                    .child(
                        txt(details.clone(), 11.5, SUB)
                            .flex_shrink(1.)
                            .min_w_0()
                            .truncate()
                            .id(("tools-details", i))
                            .role(Role::Label)
                            .aria_label(details)
                            .accessibility_id(if expanded {
                                "chat-tools-expanded"
                            } else {
                                "chat-tools-collapsed"
                            }),
                    ),
                );
                if expanded {
                    for (op, status) in calls {
                        group = group.child(
                            row()
                                .gap(px(7.))
                                .pl(px(15.))
                                .child(glyph(
                                    match status {
                                        Some(true) => "circle-alert",
                                        Some(false) => "check",
                                        None => "minus",
                                    },
                                    if status == Some(true) {
                                        AMBER_SOFT
                                    } else {
                                        SUB
                                    },
                                    12.,
                                ))
                                .child(txt(operation(op), 12., SUB))
                                .when(status == Some(true), |r| {
                                    r.child(txt(tr(Msg::CommonFailed), 11.5, AMBER_SOFT))
                                }),
                        );
                    }
                }
                group
            }
        }
    }
}
fn operation(op: Operation) -> &'static str {
    tr(match op {
        Operation::Read => Msg::ChatRead,
        Operation::Run => Msg::ChatRun,
        Operation::Edit => Msg::ChatEdit,
        Operation::Search => Msg::ChatSearch,
        Operation::Other => Msg::ChatOther,
    })
}
fn highlight(code: &str) -> Div {
    let keywords = [
        "fn", "let", "const", "var", "def", "function", "if", "else", "return", "async", "await",
        "true", "false", "null", "import", "from", "class", "pub", "for", "in", "match", "use",
    ];
    let mut offset = 0;
    let spans = code
        .split_inclusive(|c: char| !c.is_alphanumeric() && c != '_')
        .filter_map(|chunk| {
            let word = chunk.trim_end_matches(|c: char| !c.is_alphanumeric() && c != '_');
            let start = offset;
            offset += chunk.len();
            keywords.contains(&word).then(|| {
                (
                    start..start + word.len(),
                    HighlightStyle {
                        color: Some(rgb(0xc9a8fa).into()),
                        ..Default::default()
                    },
                )
            })
        })
        .collect::<Vec<_>>();
    div()
        .font_family(mono_font())
        .text_size(px(12.))
        .line_height(px(18.))
        .whitespace_nowrap()
        .text_color(rgb(0xb8e3df))
        .child(StyledText::new(code.to_owned()).with_highlights(spans))
}

// Exercise the list without posting keyboard or mouse events to the operating system.
#[cfg(all(target_os = "macos", feature = "visual-tests"))]
impl Board {
    pub(super) fn chat_capture(&mut self, dir: &std::path::Path, c: &mut Context<Self>) {
        if !background_qa() {
            return;
        }
        let Some(l) = self.chat.log.as_mut() else {
            return;
        };
        if std::fs::remove_file(dir.join("history-top.request")).is_ok() {
            l.list.scroll_to(ListOffset::default());
            c.notify();
        } else if std::fs::remove_file(dir.join("history-up.request")).is_ok() {
            let y = l.list.max_offset_for_scrollbar().y;
            l.list.set_offset_from_scrollbar(point(px(0.), px(14.) - y));
            self.chat_scroll(c);
        } else if std::fs::remove_file(dir.join("history-auto.request")).is_ok() {
            l.list.scroll_to(ListOffset {
                item_ix: 1,
                offset_in_item: px(20.),
            });
            self.chat_scroll(c);
        }
    }
}

impl Board {
    pub(super) fn start_conversation_timer(c: &mut Context<Self>) {
        c.spawn(async move |this, c| {
            loop {
                c.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
                if this
                    .update(c, |b, c| {
                        if b.detail && !b.chat.activity && b.chat.log.is_some() {
                            #[cfg(all(target_os = "macos", feature = "visual-tests"))]
                            if background_qa()
                                && std::env::var_os("AITM_QA_CAPTURE").is_some()
                                && let Ok(dir) = aitm::ipc::dir()
                            {
                                b.chat_capture(&dir, c);
                            }
                            b.sync_chat(c);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{fs, io::Write};

    #[core::prelude::v1::test]
    fn original_session_hint_matches_the_visible_heading() {
        let mut s = Session {
            id: "attention-wait".into(),
            ..Default::default()
        };
        assert_eq!(original_session_hint(&s), Msg::ChatFindOriginalByTitle);
        for (folder, title, heading, expected) in [
            ("/", "Review", "Review", Msg::ChatFindOriginalByTitle),
            ("/demo", "demo", "demo", Msg::ChatFindOriginalByTitle),
            ("/demo", "Review", "demo / Review", Msg::ChatFindOriginal),
            (
                "/demo",
                "demo · Review",
                "demo · Review",
                Msg::ChatFindOriginal,
            ),
        ] {
            s.title = Some(title.into());
            s.local = Some(aitm::telemetry::LocalDetails {
                project: Some(folder.into()),
                ..Default::default()
            });
            assert_eq!(session_label(&s), heading);
            assert_eq!(original_session_hint(&s), expected);
        }
        for loc in Locale::ALL {
            let title = tr_for(loc, Msg::ChatFindOriginalByTitle);
            assert_eq!(title.matches("{source}").count(), 1);
            assert_ne!(title, tr_for(loc, Msg::ChatFindOriginal));
        }
    }

    struct Fixture(std::path::PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[core::prelude::v1::test]
    fn real_list_keeps_the_first_message_and_isolates_session_changes() {
        let home = Fixture(std::env::temp_dir().join(uuid::Uuid::new_v4().to_string()));
        let id = uuid::Uuid::new_v4().to_string();
        let folder = home.0.join("projects/example");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join(format!("{id}.jsonl"));
        let mut file = fs::File::create(&path).unwrap();
        let mut append = |n: usize| {
            let text = if n == 609 {
                "Code\n```rs\nlet answer = 42;\n```".to_owned()
            } else {
                format!("Order {n} {}", "확인 ".repeat(n % 15))
            };
            writeln!(file,"{}",json!({"sessionId":id,"type":"user","timestamp":"2026-09-01T12:35:00Z","message":{"role":"user","content":text}})).unwrap()
        };
        for n in 0..610 {
            append(n);
        }
        let session = Session {
            id: id.clone(),
            source: "Claude Code".into(),
            agent_state: Some(aitm::AgentState::Working),
            observed: BTreeMap::from([("local-discovery".into(), now())]),
            observers: BTreeMap::from([("local-discovery".into(), true)]),
            local: Some(aitm::telemetry::LocalDetails {
                conversation_profile: Some(home.0.clone()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let source = Source::new(&session).unwrap();
        let read = |q| source.page(q, &AtomicBool::new(false)).unwrap();
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(1060.), px(760.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut board = Board::new(w, c, &feed, &updater);
            board.data = Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![session.clone()],
                ..Default::default()
            }));
            board.status = None;
            board.page = Page::Monitor;
            board.select((session.source.clone(), id.clone()));
            board.show_prompts = true;
            board.chat.enabled = false;
            board.sync_chat(c);
            assert_eq!(board.chat.reads, 0);
            assert!(board.chat.log.is_none());
            board.chat.enabled = true;
            board.sync_chat(c);
            assert_eq!(board.chat.reads, 1);
            board
        });
        let board = window.root(&mut app).unwrap();
        app.run_until_parked();
        board.update(&mut app, |b, _| {
            let log = b.chat.log.as_mut().unwrap();
            assert_eq!(log.entries.len(), 30);
            log.next = Instant::now() + Duration::from_secs(100);
        });
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let list = app.read(|c| board.read(c).chat.log.as_ref().unwrap().list.clone());
        cx.update(|w, c| w.draw(c).clear(c));
        assert!(list.is_following_tail());
        assert_eq!(list.item_count(), 31);
        #[cfg(debug_assertions)]
        {
            // The test platform stores clipboard items in its own in-memory slot.
            let copy = cx.debug_bounds("conversation-copy").unwrap();
            cx.simulate_click(copy.center(), Modifiers::default());
            assert_eq!(
                app.read(|c| c.read_from_clipboard().and_then(|v| v.text()))
                    .as_deref(),
                Some("let answer = 42;")
            );
        }
        cx.simulate_keystrokes("pageup");
        cx.update(|w, c| w.draw(c).clear(c));
        assert!(!list.is_following_tail());
        let up = list.logical_scroll_top();
        cx.simulate_keystrokes("pagedown");
        cx.update(|w, c| w.draw(c).clear(c));
        assert_ne!(list.logical_scroll_top(), up);
        cx.simulate_keystrokes("end");
        cx.update(|w, c| w.draw(c).clear(c));
        assert!(list.is_following_tail());
        list.scroll_to(ListOffset::default());
        cx.update(|w, c| {
            w.refresh();
            w.draw(c).clear(c);
        });
        let initial = list.bounds_for_item(1).unwrap().top() + px(DATE);
        let outer = app.read(|c| board.read(c).monitor_scroll(c).offset());
        cx.update(|w, c| {
            board.update(c, |b, c| {
                let log = b.chat.log.as_mut().unwrap();
                let older = read(log.query(Fetch::Older).unwrap());
                append(610);
                log.apply(Fetch::Older, older);
                c.notify();
            });
            w.refresh();
            w.draw(c).clear(c);
        });
        let after = list.bounds_for_item(31).unwrap().top();
        eprintln!("Measured message anchor before {initial:?}, after {after:?}");
        assert!(f32::from(initial - after).abs() <= 2.);
        cx.update(|w, c| {
            board.update(c, |b, c| {
                let log = b.chat.log.as_mut().unwrap();
                log.apply(Fetch::Poll, read(log.query(Fetch::Poll).unwrap()));
                assert_eq!(log.new, 1);
                c.notify();
            });
            w.refresh();
            w.draw(c).clear(c);
        });
        assert_eq!(list.bounds_for_item(31).unwrap().top(), after);
        assert_eq!(
            outer,
            app.read(|c| board.read(c).monitor_scroll(c).offset())
        );
        cx.simulate_keystrokes("end");
        cx.update(|w, c| w.draw(c).clear(c));
        assert_eq!(
            app.read(|c| board.read(c).chat.log.as_ref().unwrap().new),
            0
        );
        let reads = app.read(|c| board.read(c).chat.reads);
        cx.simulate_keystrokes("home");
        app.run_until_parked();
        assert_eq!(app.read(|c| board.read(c).chat.reads), reads + 1);
        assert_eq!(list.item_count(), 92);
        board.update(&mut app, |b, c| {
            let log = b.chat.log.as_mut().unwrap();
            while log.earlier() {
                let query = log.query(Fetch::Older).unwrap();
                log.apply(Fetch::Older, read(query));
                assert!(log.entries.len() <= CACHE);
            }
            assert!(log.behind);
            while log.behind {
                let query = log.query(Fetch::Newer).unwrap();
                log.apply(Fetch::Newer, read(query));
            }
            let last = &log.entries.last().unwrap().content;
            assert!(matches!(last, Content::Text{body,..} if body.starts_with("Order 610")));
            log.list.scroll_to(ListOffset {
                item_ix: 1,
                offset_in_item: px(20.),
            });
            b.chat_scroll(c);
            let job = || {
                b.chat
                    .log
                    .as_ref()
                    .unwrap()
                    .job
                    .as_ref()
                    .unwrap()
                    .cancel
                    .clone()
            };
            let ticket = job();
            let reads = b.chat.reads;
            b.fetch_chat(Fetch::Older, c);
            assert_eq!(reads, b.chat.reads);
            let current = b.chat.log.as_ref().unwrap().job.as_ref().unwrap();
            assert!(Arc::ptr_eq(&ticket, &current.cancel));
            b.select(("Codex".into(), "different".into()));
            assert!(ticket.load(Ordering::Relaxed) && b.chat.log.is_none());
            assert_eq!(b.chat.parked.len(), 1);
            b.select((session.source.clone(), id.clone()));
            b.sync_chat(c);
            assert_eq!(
                b.chat.log.as_ref().unwrap().list.logical_scroll_top(),
                list.logical_scroll_top()
            );
            // Reopening may poll once if the refresh deadline passed while parked.
            let reads = b.chat.reads;
            b.show_prompts = false;
            b.sync_chat(c);
            assert_eq!(reads, b.chat.reads);
            assert!(b.chat.parked.is_empty());
            assert!(b.chat.log.is_none());
            b.show_prompts = true;
            b.chat.enabled = false;
            b.sync_chat(c);
            assert!(b.chat.log.is_none());
            assert_eq!(reads, b.chat.reads);
        });
    }
}
