use super::*;
use gpui::component::scroll::{Scrollbar, ScrollbarMode};
use std::cell::{Cell, RefCell};

const DISABLED_SETTING: &str = "disable-attention-hotkey";

thread_local! {
    static HOTKEY: Cell<bool> = const { Cell::new(false) };
    static PRESSED: Cell<bool> = const { Cell::new(false) };
    static ERROR: RefCell<Option<String>> = const { RefCell::new(None) };
    static WINDOW: Cell<Option<AnyWindowHandle>> = const { Cell::new(None) };
}

unsafe extern "C" {
    fn aitm_attention_register(action: extern "C" fn()) -> i32;
    fn aitm_attention_unregister();
}

extern "C" fn pressed() {
    PRESSED.set(true);
}

fn register() -> Result<(), String> {
    let status = unsafe { aitm_attention_register(pressed) };
    HOTKEY.set(status == 0);
    let error = (status != 0).then(|| {
        if locale().is_en() {
            format!("Could not register ⌃⌥⌘A. Check conflicting app shortcuts. ({status})")
        } else {
            format!("⌃⌥⌘A를 등록하지 못했습니다. 다른 앱의 단축키를 확인해 주세요. ({status})")
        }
    });
    ERROR.set(error.clone());
    error.map_or(Ok(()), Err)
}

pub(super) fn registered() -> bool {
    HOTKEY.get()
}

pub(super) fn registration_error() -> Option<String> {
    ERROR.with_borrow(Clone::clone)
}

pub(super) fn start() {
    if !aitm::ipc::dir().is_ok_and(|dir| dir.join(DISABLED_SETTING).is_file()) {
        let _ = register();
    }
}

pub(super) fn stop() {
    unsafe { aitm_attention_unregister() };
    HOTKEY.set(false);
    PRESSED.set(false);
}

pub(super) fn set_enabled(enabled: bool) -> Result<(), String> {
    if enabled {
        register()?;
    }
    if let Err(error) = settings::save_toggle(DISABLED_SETTING, !enabled) {
        if enabled {
            stop();
        }
        return Err(if locale().is_en() {
            format!("Could not save shortcut setting. {error}")
        } else {
            format!("단축키 설정을 저장하지 못했습니다. {error}")
        });
    }
    if !enabled {
        stop();
    }
    Ok(())
}

pub(super) fn has_pending_press() -> bool {
    PRESSED.get()
}

pub(super) fn dispatch(c: &mut App) {
    if !PRESSED.replace(false) || !registered() {
        return;
    }
    if let Some(window) = WINDOW.get()
        && window
            .update(c, |_, w, _| {
                if w.is_window_active() {
                    w.remove_window();
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false)
    {
        WINDOW.set(None);
        return;
    }
    show(c);
}

pub(super) fn show(c: &mut App) {
    if let Some(window) = WINDOW.get()
        && window.update(c, |_, w, _| w.activate_window()).is_ok()
    {
        c.activate(true);
        return;
    }
    let feed = c.global::<Desktop>().feed.clone();
    let items = entries(feed.read(c));
    let rows = items.len().clamp(2, 6) as f32;
    let bounds = Bounds::centered(
        None,
        size(
            px(density::ATTENTION_W),
            px((96. + 66. * rows).clamp(230., 512.)),
        ),
        c,
    );
    c.activate(true);
    let window = gpui::open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        c,
        |w, c| c.new(|c| Attention::new(feed, w, c)),
    );
    if let Ok((window, view)) = window {
        WINDOW.set(Some(window));
        let _ = window.update(c, |_, w, c| {
            w.activate_window();
            view.update(c, |view, c| view.focus.focus(w, c));
        });
    }
}

fn key(s: &Session) -> Key {
    (s.source.clone(), s.id.clone())
}

fn matches_key(s: &Session, key: &Key) -> bool {
    s.source == key.0 && s.id == key.1
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Response,
    Recovery,
    Result,
}

impl Group {
    #[cfg(test)]
    fn label(self) -> &'static str {
        self.label_for(locale())
    }

    #[cfg(test)]
    fn label_for(self, loc: Locale) -> &'static str {
        match self {
            Self::Response => loc.pick("응답 필요", "Needs Response"),
            Self::Recovery => loc.pick("관측 문제", "Observation Issues"),
            Self::Result => loc.pick("미확인 결과", "Unread Results"),
        }
    }

    fn badge_label(self) -> &'static str {
        match self {
            Self::Response => t("응답 필요", "Needs Response"),
            Self::Recovery => t("관측 문제", "Observation Issue"),
            Self::Result => t("미확인 결과", "Unread Result"),
        }
    }
}

fn latest_unread(s: &Session) -> Option<(&str, i64)> {
    s.results
        .iter()
        .filter(|(_, ack)| !**ack)
        .map(|(id, _)| {
            (
                id.as_str(),
                s.result_observations.get(id).map_or(0, |r| r.at),
            )
        })
        .max_by_key(|(_, at)| *at)
}

fn entries(feed: &Feed) -> Vec<(Group, &Session)> {
    if feed.status.is_some() {
        return Vec::new();
    }
    let (mut responses, mut recovery, mut results) = (Vec::new(), Vec::new(), Vec::new());
    for s in feed.data.sessions.iter() {
        if feed.data.is_paused(&s.source) {
            continue;
        }
        let s = s.as_ref();
        if s.connected() && monitor::category(s) == 0 {
            responses.push(s);
        } else if monitor::category(s) == 3 {
            recovery.push(s);
        } else if let Some((_, at)) = latest_unread(s) {
            results.push((at, s));
        }
    }
    monitor::sort_sessions(&mut responses);
    monitor::sort_sessions(&mut recovery);
    results.sort_by(|(a, sa), (b, sb)| b.cmp(a).then_with(|| sa.name().cmp(sb.name())));
    responses
        .into_iter()
        .map(|s| (Group::Response, s))
        .chain(recovery.into_iter().map(|s| (Group::Recovery, s)))
        .chain(results.into_iter().map(|(_, s)| (Group::Result, s)))
        .collect()
}

fn selected_entry<'a>(feed: &'a Feed, id: &Key) -> Option<(usize, (Group, &'a Session))> {
    entries(feed)
        .into_iter()
        .enumerate()
        .find(|(_, (_, s))| matches_key(s, id))
}

fn selection_after_refresh(
    sessions: &[(Group, &Session)],
    selected: Option<&Key>,
    previous_index: Option<usize>,
) -> Option<usize> {
    let last = sessions.len().checked_sub(1)?;
    selected
        .and_then(|id| sessions.iter().position(|(_, s)| matches_key(s, id)))
        .or(Some(previous_index.unwrap_or(0).min(last)))
}

enum Destination {
    Browser(Key),
    Terminal(aitm::ProcessKey),
    Details,
}

impl Destination {
    fn for_session(s: &Session) -> Self {
        if monitor::category(s) == 3 {
            return Self::Details;
        }
        if s.browser_site().is_some() {
            return Self::Browser(key(s));
        }
        Board::terminal_target(s).map_or(Self::Details, Self::Terminal)
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Browser(_) => t("Chrome 탭 열기", "Open Chrome tab"),
            Self::Terminal(_) => t("터미널 열기", "Open Terminal"),
            Self::Details => t("상세 열기", "Open detail"),
        }
    }

    fn open(self) -> Result<(), String> {
        match self {
            Self::Browser((source, session)) => {
                send(Request::Focus { source, session }).map(|_| ())
            }
            Self::Terminal(process) => aitm::process::terminal::focus(process),
            Self::Details => unreachable!("handled in the panel"),
        }
        .map_err(|error| error.to_string())
    }
}

struct Attention {
    feed: Entity<Feed>,
    selected: Option<Key>,
    selected_item: Option<usize>,
    pending: bool,
    error: Option<String>,
    feedback: Option<String>,
    #[cfg(target_os = "macos")]
    terminal_origins: BTreeMap<aitm::ProcessKey, Option<String>>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _watch: [Subscription; 2],
}

impl Attention {
    fn new(feed: Entity<Feed>, w: &mut Window, c: &mut Context<Self>) -> Self {
        w.set_window_title(t("확인 필요", "Needs Attention"));
        let selected = entries(feed.read(c)).first().map(|(_, s)| key(s));
        let focus = c.focus_handle();
        focus.focus(w, c);
        let watch = c.observe(&feed, |this, feed, c| {
            let sessions = entries(feed.read(c));
            let index =
                selection_after_refresh(&sessions, this.selected.as_ref(), this.selected_item);
            let selected = index.map(|i| key(sessions[i].1));
            let selection_changed = selected != this.selected;
            if selection_changed {
                this.selected = selected;
                this.error = None;
            }
            if let Some(i) = index
                && (selection_changed || index != this.selected_item)
            {
                this.scroll.scroll_to_item(i);
            }
            this.selected_item = index;
            c.notify();
        });
        let activation = c.observe_window_activation(w, |this, w, c| {
            if w.is_window_active() {
                this.focus.focus(w, c);
            }
        });
        Self {
            feed,
            selected_item: selected.as_ref().map(|_| 0),
            selected,
            pending: false,
            error: None,
            feedback: None,
            #[cfg(target_os = "macos")]
            terminal_origins: BTreeMap::new(),
            focus,
            scroll: ScrollHandle::new(),
            _watch: [watch, activation],
        }
    }

    #[cfg(target_os = "macos")]
    fn ensure_terminal_origin(&mut self, key: aitm::ProcessKey, c: &mut Context<Self>) {
        if self.terminal_origins.contains_key(&key) {
            return;
        }
        self.terminal_origins.insert(key, None);
        let task = c
            .background_executor()
            .spawn(async move { aitm::process::terminal::describe(key) });
        c.spawn(async move |view, c| {
            let label = task.await;
            let _ = view.update(c, |view, c| {
                view.terminal_origins.insert(key, label);
                c.notify();
            });
        })
        .detach();
    }

    fn origin_badge(
        &mut self,
        s: &Session,
        c: &mut Context<Self>,
    ) -> Option<(&'static str, String)> {
        if let Some(origin) = verified_browser_origin(s) {
            return Some(("globe", origin));
        }
        #[cfg(target_os = "macos")]
        if let Some(target) = Board::terminal_target(s) {
            self.ensure_terminal_origin(target, c);
            if let Some(Some(label)) = self.terminal_origins.get(&target) {
                return Some(("terminal", label.clone()));
            }
        }
        #[cfg(not(target_os = "macos"))]
        let _ = c;
        None
    }

    fn select_nearby(&mut self, forward: bool, c: &mut Context<Self>) {
        let sessions = entries(self.feed.read(c));
        let current = self
            .selected
            .as_ref()
            .and_then(|key| sessions.iter().position(|(_, s)| matches_key(s, key)));
        let next = current.map_or(0, |index| {
            if forward {
                index + 1
            } else {
                index.saturating_sub(1)
            }
        });
        if let Some((_, s)) = sessions.get(next) {
            self.selected = Some(key(s));
            self.error = None;
            self.feedback = None;
            self.selected_item = Some(next);
            self.scroll.scroll_to_item(next);
            c.notify();
        }
    }

    fn open_details(key: Key, w: &mut Window, c: &mut Context<Self>) {
        w.remove_window();
        c.defer(move |c| open_board(c, Some(Route::Session(key))));
    }

    fn open_session(&mut self, id: Key, w: &mut Window, c: &mut Context<Self>) {
        if self.pending {
            return;
        }
        let Some((index, (_, s))) = selected_entry(self.feed.read(c), &id) else {
            return;
        };
        let destination = Destination::for_session(s);
        self.selected = Some(id.clone());
        self.selected_item = Some(index);
        if matches!(destination, Destination::Details) {
            Self::open_details(id, w, c);
            return;
        }
        self.error = None;
        self.feedback = None;
        self.pending = true;
        c.notify();
        let window = w.window_handle();
        c.spawn(async move |this, c| {
            let task = c
                .background_executor()
                .spawn(async move { destination.open() });
            let result = task.await;
            let _ = this.update(c, |this, c| {
                this.pending = false;
                if let Err(error) = result {
                    if this.selected.as_ref() == Some(&id) {
                        this.error = Some(error);
                        c.defer(move |c| {
                            if window.update(c, |_, w, _| w.activate_window()).is_ok() {
                                c.activate(true);
                            }
                        });
                    }
                    c.notify();
                } else {
                    c.defer(move |c| {
                        let _ = window.update(c, |_, w, _| w.remove_window());
                    });
                }
            });
        })
        .detach();
    }

    fn confirm_result(&mut self, c: &mut Context<Self>) {
        if let Some(id) = self.selected.clone() {
            self.confirm_result_for(id, c);
        }
    }

    fn confirm_result_for(&mut self, id: Key, c: &mut Context<Self>) {
        let Some((index, (Group::Result, s))) = selected_entry(self.feed.read(c), &id) else {
            return;
        };
        let Some((result, _)) = latest_unread(s) else {
            return;
        };
        let session_name = s.name().to_owned();
        let result = result.to_owned();
        if self.pending {
            return;
        }
        self.selected = Some(id.clone());
        self.selected_item = Some(index);
        self.pending = true;
        self.error = None;
        self.feedback = None;
        let source = id.0.clone();
        let session = id.1.clone();
        let result_id = result.clone();
        c.notify();
        let task = c.background_executor().spawn(async move {
            send(Request::Ack {
                source: id.0,
                session: id.1,
                result,
                value: true,
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
        });
        c.spawn(async move |view, c| {
            let reply = task.await;
            let _ = view.update(c, |view, c| {
                view.pending = false;
                match reply {
                    Ok(()) => {
                        let remaining = view.feed.update(c, |feed, c| {
                            let mut remaining = 0;
                            feed.data = Rc::new(feed.data.edit_session(&source, &session, |s| {
                                if let Some(checked) = s.results.get_mut(&result_id) {
                                    *checked = true;
                                }
                                remaining = unread_count(s);
                            }));
                            c.notify();
                            remaining
                        });
                        top_bar::refresh(view.feed.read(c));
                        view.feedback = Some(monitor::result_ack_notice(
                            Some(&session_name),
                            true,
                            remaining,
                        ));
                    }
                    Err(err) => {
                        view.error = Some(if locale().is_en() {
                            format!("Could not acknowledge result. {err}")
                        } else {
                            format!("결과를 확인 처리하지 못했습니다. {err}")
                        });
                    }
                }
                c.notify();
            });
        })
        .detach();
    }

    fn confirm_selected(&mut self, c: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        match selected_entry(self.feed.read(c), &id).map(|(_, (group, _))| group) {
            Some(Group::Result) => self.confirm_result(c),
            Some(Group::Recovery) => self.confirm_issue(c),
            _ => {}
        }
    }

    fn confirm_issue(&mut self, c: &mut Context<Self>) {
        if let Some(id) = self.selected.clone() {
            self.confirm_issue_for(id, c);
        }
    }

    fn confirm_issue_for(&mut self, id: Key, c: &mut Context<Self>) {
        let Some((index, (Group::Recovery, s))) = selected_entry(self.feed.read(c), &id) else {
            return;
        };
        let session_name = s.name().to_owned();
        if self.pending {
            return;
        }
        self.selected = Some(id.clone());
        self.selected_item = Some(index);
        self.pending = true;
        self.error = None;
        self.feedback = None;
        let source = id.0.clone();
        let session = id.1.clone();
        c.notify();
        let task = c.background_executor().spawn(async move {
            send(Request::AckIssue {
                source: id.0,
                session: id.1,
                acknowledged: true,
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
        });
        c.spawn(async move |view, c| {
            let reply = task.await;
            let _ = view.update(c, |view, c| {
                view.pending = false;
                match reply {
                    Ok(()) => {
                        view.feed.update(c, |feed, c| {
                            feed.data = Rc::new(feed.data.edit_session(&source, &session, |s| {
                                s.acknowledged_issue = s.current_issue();
                            }));
                            c.notify();
                        });
                        c.global::<Desktop>().collector.poll_now();
                        top_bar::refresh(view.feed.read(c));
                        view.feedback = Some(monitor::issue_ack_notice(Some(&session_name), true));
                    }
                    Err(err) => {
                        view.error = Some(if locale().is_en() {
                            format!("Could not acknowledge observation issue. {err}")
                        } else {
                            format!("관측 문제를 확인 처리하지 못했습니다. {err}")
                        });
                    }
                }
                c.notify();
            });
        })
        .detach();
    }

    fn confirm_all_issues(&mut self, keys: Vec<Key>, c: &mut Context<Self>) {
        if self.pending || keys.is_empty() {
            return;
        }
        let count = keys.len();
        self.pending = true;
        self.error = None;
        self.feedback = None;
        c.notify();
        let request_keys = keys.clone();
        let task = c.background_executor().spawn(async move {
            send(Request::AckAllIssues {
                sessions: Some(request_keys),
            })
            .map(|_| ())
            .map_err(|e| e.to_string())
        });
        c.spawn(async move |view, c| {
            let reply = task.await;
            let _ = view.update(c, |view, c| {
                view.pending = false;
                match reply {
                    Ok(()) => {
                        view.feed.update(c, |feed, c| {
                            feed.data = Rc::new(feed.data.edit_sessions(&keys, |s| {
                                if s.has_unacknowledged_issue() {
                                    s.acknowledged_issue = s.current_issue();
                                }
                            }));
                            c.notify();
                        });
                        c.global::<Desktop>().collector.poll_now();
                        top_bar::refresh(view.feed.read(c));
                        view.feedback = Some(monitor::bulk_issue_ack_notice(count));
                    }
                    Err(err) => {
                        view.error = Some(if locale().is_en() {
                            format!("Could not acknowledge all observation issues. {err}")
                        } else {
                            format!("관측 문제를 모두 확인 처리하지 못했습니다. {err}")
                        });
                    }
                }
                c.notify();
            });
        })
        .detach();
    }

    fn on_key(&mut self, e: &KeyDownEvent, w: &mut Window, c: &mut Context<Self>) {
        let k = &e.keystroke;
        if k.key == "escape" {
            w.remove_window();
        } else if !self.pending && k.key == "enter" && k.modifiers.shift && !e.is_held {
            if let Some(key) = self.selected.clone() {
                Self::open_details(key, w, c);
            }
        } else if !self.pending && !k.modifiers.modified() {
            match k.key.as_str() {
                "j" | "down" => self.select_nearby(true, c),
                "k" | "up" => self.select_nearby(false, c),
                "r" if !e.is_held => self.confirm_selected(c),
                "enter" if !e.is_held => {
                    if let Some(key) = self.selected.clone() {
                        self.open_session(key, w, c);
                    }
                }
                _ => return,
            }
        } else {
            return;
        }
        c.stop_propagation();
    }
}

impl Render for Attention {
    fn render(&mut self, _: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        begin_text_frame();
        let (feed_data, feed_status, entry_keys) = {
            let feed = self.feed.read(c);
            let keys: Vec<(Group, Key)> = entries(feed)
                .into_iter()
                .map(|(g, s)| (g, key(s)))
                .collect();
            (feed.data.clone(), feed.status.clone(), keys)
        };
        let mut list = col()
            .id("attention-list")
            .pl(px(10.))
            .pr(px(14.))
            .py(px(8.))
            .gap(px(5.))
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        let recovery_keys: Vec<Key> = entry_keys
            .iter()
            .filter(|(group, id)| {
                *group == Group::Recovery
                    && feed_data
                        .sessions
                        .iter()
                        .find(|s| matches_key(s, id))
                        .is_some_and(|s| s.has_unacknowledged_issue())
            })
            .map(|(_, id)| id.clone())
            .collect();
        let at = now();
        for (group, id) in &entry_keys {
            let Some(s) = feed_data.sessions.iter().find(|s| matches_key(s, id)) else {
                continue;
            };
            let group = *group;
            let color = match group {
                Group::Response => AMBER,
                Group::Recovery => RED,
                Group::Result => BLUE,
            };
            let active = self.selected.as_ref() == Some(id);
            let name = s.name().to_owned();
            let source = source_label(s);
            let branch = branch_label(s);
            let phase = s.phase();
            let state = match group {
                Group::Result => {
                    let count = unread_count(s);
                    if locale().is_en() {
                        format!("{count} unread")
                    } else {
                        format!("미확인 {count}건")
                    }
                }
                Group::Recovery if s.observation_lost() => {
                    t("관측 연결 끊김", "Observation lost").into()
                }
                Group::Recovery => phase.label().into(),
                Group::Response => monitor::waiting_reason(s)
                    .unwrap_or(phase.label())
                    .to_owned(),
            };
            let since = if group == Group::Result {
                latest_unread(s).map_or(0, |(_, at)| at)
            } else {
                s.current()
                    .filter(|run| run.phase == phase)
                    .map_or(s.agent_state_at, |run| run.at)
            };
            let meta = branch.map_or_else(
                || source.to_owned(),
                |branch| format!("{source} · {branch}"),
            );
            let parent = parent_caption(&feed_data, s);
            let context = parent
                .as_ref()
                .map_or_else(|| meta.clone(), |p| format!("{meta}\n{p}"));
            let parent = parent_session(&feed_data, s)
                .map(|p| format!("{} · {}", t("상위", "Parent"), p.name()))
                .or(parent);
            let dest = Destination::for_session(s);
            let action = dest.label();
            let age = (since > 0 && since <= at).then(|| elapsed(at - since));
            let origin = if group != Group::Recovery {
                self.origin_badge(s, c)
            } else {
                None
            };
            let detail_line = match group {
                Group::Recovery => {
                    if s.observation_lost() {
                        if let Some(ref age) = age {
                            format!(
                                "{} ({age}) · {}",
                                t("관측 공백", "Observation gap"),
                                t("다시 연결하거나 기록 확인", "Reconnect or inspect history")
                            )
                        } else {
                            t(
                                "관측 연결 끊김 · 다시 연결하거나 기록 확인",
                                "Observation lost · Reconnect or inspect history",
                            )
                            .into()
                        }
                    } else if let Some(ref age) = age {
                        format!("{state} ({age}) · {}", t("기록 확인", "Inspect history"))
                    } else {
                        state.clone()
                    }
                }
                Group::Response => {
                    let mut parts = vec![state.clone()];
                    if let Some(pct) = monitor::percent(s) {
                        parts.push(if locale().is_en() {
                            format!("{pct:.0}% ctx")
                        } else {
                            format!("컨텍스트 {pct:.0}%")
                        });
                    }
                    if let Some(ref age) = age {
                        parts.push(age.clone());
                    }
                    parts.join(" · ")
                }
                Group::Result => {
                    let mut parts = Vec::new();
                    if let Some(ref age) = age {
                        if locale().is_en() {
                            parts.push(format!("Completed {age} ago"));
                        } else {
                            parts.push(format!("{age} 전 완료"));
                        }
                    }
                    if unread_count(s) > 1 || parts.is_empty() {
                        parts.push(state.clone());
                    }
                    if origin.is_none()
                        && let Some(branch) = branch
                    {
                        parts.push(branch.to_owned());
                    }
                    parts.join(" · ")
                }
            };
            let click = id.clone();
            let accessible = id.clone();
            let view = c.weak_entity();
            let row_border: gpui::Hsla = if active {
                tint(ACCENT, 0.65).into()
            } else {
                rgb(BORDER_NODE).into()
            };
            let row_bg: gpui::Hsla = rgb(if active { SELECTED } else { ELEVATED }).into();

            let mut right_actions = row().gap(px(6.)).flex_shrink_0();
            if group == Group::Result && !self.pending {
                let ack_id = id.clone();
                let ax_ack_id = id.clone();
                let ack_view = c.weak_entity();
                right_actions = right_actions.child(
                    row()
                        .id(SharedString::from(format!("att-ack:{}:{}", id.0, id.1)))
                        .role(Role::Button)
                        .aria_label(t("최근 결과 확인함", "Acknowledge result"))
                        .h(px(density::CONTROL_H))
                        .px(px(9.))
                        .gap(px(5.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(CONTROL_BORDER))
                        .bg(rgb(SURFACE_DIM))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(HOVER)).border_color(rgb(EDGE_IDLE)))
                        .on_click(c.listener(move |this, _, _, c| {
                            c.stop_propagation();
                            this.confirm_result_for(ack_id.clone(), c);
                        }))
                        .on_a11y_action(AccessibleAction::Click, move |_, _, c| {
                            let _ = ack_view
                                .update(c, |this, c| this.confirm_result_for(ax_ack_id.clone(), c));
                        })
                        .child(
                            txt(t("확인함", "Acknowledge"), 11.5, TEXT)
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .child(kbd("R")),
                );
            } else if group == Group::Recovery && active && !self.pending {
                let ack_id = id.clone();
                let ax_ack_id = id.clone();
                let ack_view = c.weak_entity();
                right_actions = right_actions.child(
                    row()
                        .id(SharedString::from(format!(
                            "att-ack-issue:{}:{}",
                            id.0, id.1
                        )))
                        .role(Role::Button)
                        .aria_label(t("문제 확인함", "Acknowledge issue"))
                        .h(px(density::CONTROL_H))
                        .px(px(9.))
                        .gap(px(5.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(tint(RED, 0.35))
                        .bg(tint(RED, 0.10))
                        .cursor_pointer()
                        .hover(|s| s.bg(tint(RED, 0.18)))
                        .on_click(c.listener(move |this, _, _, c| {
                            c.stop_propagation();
                            this.confirm_issue_for(ack_id.clone(), c);
                        }))
                        .on_a11y_action(AccessibleAction::Click, move |_, _, c| {
                            let _ = ack_view
                                .update(c, |this, c| this.confirm_issue_for(ax_ack_id.clone(), c));
                        })
                        .child(
                            txt(t("확인함", "Ack"), 11.5, RED_SOFT).font_weight(FontWeight::MEDIUM),
                        )
                        .child(kbd("R")),
                );
            }

            if active {
                let go_id = id.clone();
                let ax_go_id = id.clone();
                let go_view = c.weak_entity();
                let cta_label = if group == Group::Recovery {
                    t("상세 보기 ↵", "Inspect ↵").to_owned()
                } else {
                    format!("{action} ↵")
                };
                right_actions = right_actions.child(
                    row()
                        .id("attention-return")
                        .role(Role::Button)
                        .aria_label(action)
                        .h(px(density::PRIMARY_CTA_H))
                        .px(px(11.))
                        .rounded(px(7.))
                        .bg(rgb(ACCENT))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0x9ff0df)))
                        .on_click(c.listener(move |this, _, w, c| {
                            c.stop_propagation();
                            this.open_session(go_id.clone(), w, c);
                        }))
                        .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                            let _ = go_view.update(c, |this, c| {
                                this.open_session(ax_go_id.clone(), w, c);
                            });
                        })
                        .child(txt(cta_label, 12., ACCENT_INK).font_weight(FontWeight::BOLD)),
                );
            } else if group == Group::Recovery {
                let insp_id = id.clone();
                let ax_insp_id = id.clone();
                let insp_view = c.weak_entity();
                right_actions = right_actions.child(
                    row()
                        .id(SharedString::from(format!("att-inspect:{}:{}", id.0, id.1)))
                        .role(Role::Button)
                        .aria_label(t("상세 보기", "Inspect"))
                        .h(px(density::CONTROL_H))
                        .px(px(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(CONTROL_BORDER))
                        .bg(rgb(SURFACE_DIM))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(HOVER)).border_color(rgb(EDGE_IDLE)))
                        .on_click(c.listener(move |_, _, w, c| {
                            c.stop_propagation();
                            Self::open_details(insp_id.clone(), w, c);
                        }))
                        .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                            let _ = insp_view.update(c, |_, c| {
                                Self::open_details(ax_insp_id.clone(), w, c);
                            });
                        })
                        .child(
                            txt(t("확인", "Inspect"), 11.5, TEXT).font_weight(FontWeight::MEDIUM),
                        ),
                );
            } else if group == Group::Response {
                let open_id = id.clone();
                let ax_open_id = id.clone();
                let open_view = c.weak_entity();
                right_actions = right_actions.child(
                    row()
                        .id(SharedString::from(format!("att-open:{}:{}", id.0, id.1)))
                        .role(Role::Button)
                        .aria_label(action)
                        .h(px(density::CONTROL_H))
                        .px(px(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(rgb(CONTROL_BORDER))
                        .bg(rgb(SURFACE_DIM))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(HOVER)).border_color(rgb(EDGE_IDLE)))
                        .on_click(c.listener(move |this, _, w, c| {
                            c.stop_propagation();
                            this.open_session(open_id.clone(), w, c);
                        }))
                        .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                            let _ = open_view.update(c, |this, c| {
                                this.open_session(ax_open_id.clone(), w, c);
                            });
                        })
                        .child(txt(action, 11.5, TEXT).font_weight(FontWeight::MEDIUM)),
                );
            }

            let source_display = if s.browser_site().is_some() && group == Group::Recovery {
                format!("{source} · Chrome")
            } else {
                source.to_owned()
            };

            let item = row()
                .id(SharedString::from(format!("attention:{}:{}", id.0, id.1)))
                .role(Role::Button)
                .aria_label(format!("{name}, {context}, {state}, {action}"))
                .tooltip(tip(context))
                .aria_selected(active)
                .min_h(px(density::ATTENTION_CARD_MIN_H))
                .flex_none()
                .px(px(12.))
                .py(px(7.))
                .gap(px(10.))
                .rounded(px(8.))
                .border_1()
                .border_color(row_border)
                .bg(row_bg)
                .when(!active, |s| {
                    s.hover(|h| h.bg(rgb(HOVER)).border_color(rgb(CONTROL_BORDER)))
                })
                .cursor_pointer()
                .on_click(c.listener(move |this, _, w, c| this.open_session(click.clone(), w, c)))
                .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                    let _ = view.update(c, |this, c| this.open_session(accessible.clone(), w, c));
                })
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(3.))
                        .child(
                            row()
                                .gap(px(7.))
                                .min_w_0()
                                .child(
                                    row()
                                        .h(px(19.))
                                        .px(px(6.))
                                        .rounded(px(5.))
                                        .bg(tint(color, 0.16))
                                        .border_1()
                                        .border_color(tint(color, 0.28))
                                        .flex_shrink_0()
                                        .child(
                                            txt(group.badge_label(), 11., color)
                                                .font_weight(FontWeight::SEMIBOLD),
                                        ),
                                )
                                .child(
                                    txt(name, 13.5, TEXT)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .min_w_0()
                                        .truncate(),
                                )
                                .child(provider_icon::attention_source_caption(
                                    s,
                                    source_display,
                                    active,
                                )),
                        )
                        .child(
                            row()
                                .gap(px(7.))
                                .min_w_0()
                                .when_some(origin, |line, (icon, label)| {
                                    line.child(origin_pill(
                                        icon,
                                        if icon == "globe" { BLUE } else { SUB },
                                        label,
                                    ))
                                })
                                .child(
                                    txt(
                                        detail_line,
                                        11.5,
                                        if group == Group::Recovery {
                                            RED_SOFT
                                        } else {
                                            SUB
                                        },
                                    )
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                                ),
                        )
                        .when_some(parent, |identity, parent| {
                            identity.child(
                                row()
                                    .gap(px(4.))
                                    .min_w_0()
                                    .child(glyph("git-branch", MUTED, 10.5))
                                    .child(txt(parent, 10.5, MUTED).truncate()),
                            )
                        }),
                )
                .child(right_actions);
            list = list.child(item);
        }

        let footer_msg = self.error.as_deref().or(self.feedback.as_deref());
        let item_count_label = if locale().is_en() {
            if entry_keys.len() == 1 {
                "1 item".into()
            } else {
                format!("{} items", entry_keys.len())
            }
        } else {
            format!("{}건", entry_keys.len())
        };
        let key_hint = |k: &'static str, label: &'static str| {
            row()
                .gap(px(4.))
                .child(txt(k, 11., TEXT).font_weight(FontWeight::BOLD))
                .child(txt(label, 11., SUB))
        };

        col()
            .size_full()
            .bg(rgb(SURFACE))
            .font_family(".SystemUIFont")
            .border_1()
            .border_color(rgb(BORDER_NODE))
            .track_focus(&self.focus)
            .capture_key_down(c.listener(|this, e, w, c| this.on_key(e, w, c)))
            .child(
                row()
                    .h(px(density::ATTENTION_HEADER_H))
                    .flex_none()
                    .px(px(14.))
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(rgb(BORDER_CARD))
                    .bg(rgb(HEADER_ELEVATED))
                    .child(aitm_logo(20.))
                    .child(
                        txt(t("확인 필요", "Needs Attention"), 14., TEXT)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .when(!entry_keys.is_empty(), |header| {
                        header.child(
                            row()
                                .h(px(20.))
                                .px(px(7.))
                                .rounded(px(99.))
                                .bg(tint(AMBER, 0.14))
                                .border_1()
                                .border_color(tint(AMBER, 0.28))
                                .child(
                                    txt(item_count_label, 11., AMBER)
                                        .font_weight(FontWeight::SEMIBOLD),
                                ),
                        )
                    })
                    .child(div().flex_1())
                    .when(recovery_keys.len() > 1, |header| {
                        let click_keys = recovery_keys.clone();
                        let ax_keys = recovery_keys.clone();
                        let view = c.weak_entity();
                        header.child(
                            div()
                                .id("attention-ack-all-issues")
                                .role(Role::Button)
                                .aria_label(t("모두 확인함", "Acknowledge all"))
                                .px(px(7.))
                                .py(px(2.))
                                .rounded(px(5.))
                                .border_1()
                                .border_color(tint(RED, 0.35))
                                .bg(tint(RED, 0.10))
                                .text_size(px(11.))
                                .text_color(rgb(RED_SOFT))
                                .cursor_pointer()
                                .hover(|s| s.bg(tint(RED, 0.18)).text_color(rgb(TEXT)))
                                .on_click(c.listener(move |this, _, _, c| {
                                    this.confirm_all_issues(click_keys.clone(), c);
                                }))
                                .on_a11y_action(AccessibleAction::Click, move |_, _, c| {
                                    let _ = view.update(c, |this, c| {
                                        this.confirm_all_issues(ax_keys.clone(), c);
                                    });
                                })
                                .child(t("모두 확인함", "Acknowledge all")),
                        )
                    })
                    .child(
                        row()
                            .gap(px(3.))
                            .child(kbd("⌃"))
                            .child(kbd("⌥"))
                            .child(kbd("⌘"))
                            .child(kbd("A"))
                            .child(txt(t("전역 단축키", "Global Shortcut"), 11., MUTED).ml(px(3.))),
                    ),
            )
            .child(if entry_keys.is_empty() {
                col()
                    .flex_1()
                    .justify_center()
                    .items_center()
                    .gap(px(6.))
                    .child(txt(
                        if feed_status.is_some() {
                            t("수집기에 연결하는 중입니다", "Connecting to collector")
                        } else {
                            t("확인이 필요한 작업이 없습니다", "Nothing needs attention")
                        },
                        15.,
                        TEXT,
                    ))
                    .child(txt(
                        if feed_status.is_some() {
                            t(
                                "연결되면 대기 중인 세션을 표시합니다.",
                                "Waiting sessions will appear once connected.",
                            )
                        } else {
                            t(
                                "응답이 필요한 세션과 미확인 결과가 여기에 표시됩니다.",
                                "Sessions waiting for a response and unread results appear here.",
                            )
                        },
                        12.5,
                        SUB,
                    ))
                    .when(feed_status.is_some(), |empty| {
                        let view = c.weak_entity();
                        empty.child(
                            div()
                                .id("attention-restart-collector")
                                .role(Role::Button)
                                .aria_label(t("수집기 재시작", "Restart collector"))
                                .mt(px(8.))
                                .px(px(12.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .border_1()
                                .border_color(tint(ACCENT, 0.45))
                                .bg(rgb(SELECTED))
                                .text_size(px(12.5))
                                .text_color(rgb(ACCENT))
                                .cursor_pointer()
                                .on_click(c.listener(|this, _, _, c| {
                                    this.error = None;
                                    this.feedback = Some(
                                        t(
                                            "수집기를 재시작하고 다시 연결하는 중입니다…",
                                            "Restarting and reconnecting to collector…",
                                        )
                                        .into(),
                                    );
                                    c.global::<Desktop>().collector.restart();
                                    c.notify();
                                }))
                                .on_a11y_action(AccessibleAction::Click, move |_, _, c| {
                                    let _ = view.update(c, |this, c| {
                                        this.error = None;
                                        this.feedback = Some(
                                            t(
                                                "수집기를 재시작하고 다시 연결하는 중입니다…",
                                                "Restarting and reconnecting to collector…",
                                            )
                                            .into(),
                                        );
                                        c.global::<Desktop>().collector.restart();
                                        c.notify();
                                    });
                                })
                                .child(t("수집기 재시작", "Restart collector")),
                        )
                    })
                    .into_any_element()
            } else {
                col()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .child(list)
                    .child(
                        Scrollbar::vertical(&self.scroll)
                            .id("attention-scrollbar")
                            .mode(ScrollbarMode::Always)
                            .styles(|styles| styles.thumb(|style| style.bg(rgb(CONTROL_BORDER)))),
                    )
                    .into_any_element()
            })
            .child(
                row()
                    .h(px(density::ATTENTION_FOOTER_H))
                    .flex_none()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(5.))
                    .border_t_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .bg(rgb(SURFACE_DIM))
                    .child(key_hint("↑↓", t("선택", "Navigate")))
                    .child(key_hint("↵", t("열기", "Open Original")))
                    .child(key_hint("R", t("확인", "Acknowledge")))
                    .child(key_hint("⇧↵", t("상세", "Detail")))
                    .child(key_hint("Esc", t("닫기", "Close")))
                    .child(div().flex_1())
                    .child(if self.pending {
                        txt(t("처리 중…", "Working…"), 11., ACCENT)
                    } else if let Some(msg) = footer_msg {
                        txt(
                            msg.to_owned(),
                            11.,
                            if self.error.is_some() { AMBER } else { ACCENT },
                        )
                        .max_w(px(220.))
                        .truncate()
                    } else {
                        txt(
                            t(
                                "모니터가 닫혀 있어도 동작합니다",
                                "Works even when Monitor is closed",
                            ),
                            11.,
                            ACCENT,
                        )
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Feed, entries, feed::FeedSnapshot, latest_unread};
    use aitm::{AgentState, Session, Snapshot};
    use std::{collections::BTreeMap, rc::Rc};

    #[test]
    fn refreshing_the_queue_keeps_identity_then_uses_the_nearest_row() {
        use super::{Group, key, selection_after_refresh};
        let session = |source: &str| Session {
            source: source.into(),
            id: "same-id-across-sources".into(),
            ..Default::default()
        };
        let a = session("a");
        let b = session("b");
        let c = session("c");
        let rows = [(Group::Response, &a), (Group::Result, &c)];
        let a_key = key(&a);
        let b_key = key(&b);
        let select = |id, index| selection_after_refresh(&rows, id, index);
        assert_eq!(select(Some(&a_key), Some(1)), Some(0)); // Reordered.
        assert_eq!(select(Some(&b_key), Some(1)), Some(1)); // Removed middle row.
        assert_eq!(select(Some(&b_key), Some(2)), Some(1)); // Removed tail.
        assert_eq!(select(None, None), Some(0));
        assert_eq!(selection_after_refresh(&[], Some(&a_key), Some(0)), None);
    }

    #[test]
    fn lists_only_live_observed_sessions_that_require_attention() {
        let session = |source: &str, state, connected| Session {
            source: source.into(),
            agent_state: Some(state),
            observers: BTreeMap::from([("local-discovery".into(), connected)]),
            ..Default::default()
        };
        let data = Rc::new(FeedSnapshot::from_snapshot(Snapshot {
            paused: vec!["paused".into()],
            sessions: vec![
                session("approval", AgentState::Blocked, true),
                session("idle", AgentState::Waiting, true),
                session("running", AgentState::Working, true),
                session("disconnected", AgentState::Blocked, false),
                Session {
                    results: BTreeMap::from([("result".into(), false)]),
                    ..session("browser", AgentState::Done, false)
                },
                Session {
                    results: BTreeMap::from([("read".into(), true)]),
                    ..session("read", AgentState::Done, true)
                },
                Session {
                    results: BTreeMap::from([("paused".into(), false)]),
                    ..session("paused", AgentState::Blocked, true)
                },
            ],
            ..Default::default()
        }));
        let mut feed = Feed {
            data,
            prompts: Rc::default(),
            tool_calls_revision: None,
            status: None,
            received: None,
        };
        assert_eq!(
            entries(&feed)
                .iter()
                .map(|(group, s)| (group.label(), s.source.as_str()))
                .collect::<Vec<_>>(),
            [
                ("응답 필요", "approval"),
                ("관측 문제", "disconnected"),
                ("미확인 결과", "browser")
            ]
        );
        assert_eq!(latest_unread(&feed.data.sessions[4]), Some(("result", 0)));
        feed.status = Some("수집기 연결 중".into());
        assert!(entries(&feed).is_empty());
    }

    #[test]
    fn acknowledged_issues_leave_attention_and_new_issues_resurface() {
        use aitm::{Mark, Phase, Run};

        let mut acked_gap = Session {
            source: "Codex".into(),
            id: "acked-gap".into(),
            agent_state: Some(AgentState::Working),
            observers: BTreeMap::from([("local-discovery".into(), false)]),
            marks: vec![Mark {
                at: 1000,
                phase: Phase::Gap,
                run: String::new(),
                call: String::new(),
                evidence: "lost".into(),
            }],
            ..Default::default()
        };
        acked_gap.acknowledged_issue = acked_gap.current_issue();

        let mut acked_gap_with_unread = acked_gap.clone();
        acked_gap_with_unread.id = "acked-unread".into();
        acked_gap_with_unread.results.insert("r1".into(), false);

        let mut resurfaced_fail = Session {
            source: "Codex".into(),
            id: "resurfaced-fail".into(),
            observers: BTreeMap::from([("stream".into(), true)]),
            runs: BTreeMap::from([(
                "r1".into(),
                Run {
                    request: "q1".into(),
                    phase: Phase::Failed,
                    at: 1000,
                    ..Run::default()
                },
            )]),
            marks: vec![Mark {
                at: 1000,
                phase: Phase::Failed,
                run: "r1".into(),
                call: String::new(),
                evidence: "stream".into(),
            }],
            ..Default::default()
        };
        resurfaced_fail.acknowledged_issue = resurfaced_fail.current_issue();
        // A newer failed run must resurface under "관측 문제".
        resurfaced_fail.runs.insert(
            "r2".into(),
            Run {
                request: "q2".into(),
                phase: Phase::Failed,
                at: 2000,
                ..Run::default()
            },
        );
        resurfaced_fail.marks.push(Mark {
            at: 2000,
            phase: Phase::Failed,
            run: "r2".into(),
            call: String::new(),
            evidence: "stream".into(),
        });

        let feed = Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![acked_gap, acked_gap_with_unread, resurfaced_fail],
                ..Default::default()
            })),
            prompts: Rc::default(),
            tool_calls_revision: None,
            status: None,
            received: Some(1),
        };
        assert_eq!(
            entries(&feed)
                .iter()
                .map(|(group, s)| (group.label(), s.id.as_str()))
                .collect::<Vec<_>>(),
            [
                ("관측 문제", "resurfaced-fail"),
                ("미확인 결과", "acked-unread"),
            ]
        );
    }
}
