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
    let rows = items.len().clamp(2, 5) as f32;
    let headings = 1 + items
        .windows(2)
        .filter(|pair| pair[0].0 != pair[1].0)
        .count();
    let bounds = Bounds::centered(
        None,
        size(px(548.), px(106. + 66. * rows + 25. * headings as f32)),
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
    fn label(self) -> &'static str {
        self.label_for(locale())
    }

    fn label_for(self, loc: Locale) -> &'static str {
        match self {
            Self::Response => loc.pick("응답 필요", "Needs Response"),
            Self::Recovery => loc.pick("관측 문제", "Observation Issues"),
            Self::Result => loc.pick("미확인 결과", "Unread Results"),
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

fn selected_entry<'a>(feed: &'a Feed, id: &Key) -> Option<(Group, &'a Session)> {
    entries(feed).into_iter().find(|(_, s)| matches_key(s, id))
}

fn item_index(sessions: &[(Group, &Session)], row: usize) -> usize {
    row + 1
        + sessions[..=row]
            .windows(2)
            .filter(|pair| pair[0].0 != pair[1].0)
            .count()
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
            let row = this
                .selected
                .as_ref()
                .and_then(|key| sessions.iter().position(|(_, s)| matches_key(s, key)));
            if row.is_none() {
                this.selected = sessions.first().map(|(_, s)| key(s));
                this.error = None;
            }
            let item = this
                .selected
                .as_ref()
                .map(|_| item_index(&sessions, row.unwrap_or(0)));
            if let Some(index) = item.filter(|_| item != this.selected_item) {
                this.scroll.scroll_to_item(index);
            }
            this.selected_item = item;
            c.notify();
        });
        let activation = c.observe_window_activation(w, |this, w, c| {
            if w.is_window_active() {
                this.focus.focus(w, c);
            }
        });
        Self {
            feed,
            selected_item: selected.as_ref().map(|_| 1),
            selected,
            pending: false,
            error: None,
            feedback: None,
            focus,
            scroll: ScrollHandle::new(),
            _watch: [watch, activation],
        }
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
            let item = item_index(&sessions, next);
            self.selected_item = Some(item);
            self.scroll.scroll_to_item(item);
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
        let Some((_, s)) = selected_entry(self.feed.read(c), &id) else {
            return;
        };
        let destination = Destination::for_session(s);
        self.selected = Some(id.clone());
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
        let Some(id) = self.selected.clone() else {
            return;
        };
        let Some((Group::Result, s)) = selected_entry(self.feed.read(c), &id) else {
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
                        if let Some(item) = view.selected_item {
                            view.scroll.scroll_to_item(item);
                        }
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
        match selected_entry(self.feed.read(c), &id).map(|(group, _)| group) {
            Some(Group::Result) => self.confirm_result(c),
            Some(Group::Recovery) => self.confirm_issue(c),
            _ => {}
        }
    }

    fn confirm_issue(&mut self, c: &mut Context<Self>) {
        let Some(id) = self.selected.clone() else {
            return;
        };
        let Some((Group::Recovery, s)) = selected_entry(self.feed.read(c), &id) else {
            return;
        };
        let session_name = s.name().to_owned();
        if self.pending {
            return;
        }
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
                        if let Some(item) = view.selected_item {
                            view.scroll.scroll_to_item(item);
                        }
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
                        if let Some(item) = view.selected_item {
                            view.scroll.scroll_to_item(item);
                        }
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
        let feed = self.feed.read(c);
        let sessions = entries(feed);
        let mut list = col()
            .id("attention-list")
            .p(px(8.))
            .gap(px(2.))
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        let recovery_keys: Vec<Key> = sessions
            .iter()
            .filter(|(group, s)| *group == Group::Recovery && s.has_unacknowledged_issue())
            .map(|(_, s)| key(s))
            .collect();
        let at = now();
        let mut last_group = None;
        for &(group, s) in &sessions {
            let color = match group {
                Group::Response => AMBER,
                Group::Recovery => RED,
                Group::Result => BLUE,
            };
            if last_group != Some(group) {
                let mut group_header = row()
                    .h(px(23.))
                    .flex_none()
                    .px(px(11.))
                    .child(txt(group.label(), 12., SUB).font_weight(FontWeight::SEMIBOLD));
                if group == Group::Recovery && !recovery_keys.is_empty() {
                    let click_keys = recovery_keys.clone();
                    let ax_keys = recovery_keys.clone();
                    let view = c.weak_entity();
                    group_header = group_header.child(div().flex_1()).child(
                        div()
                            .id("attention-ack-all-issues")
                            .role(Role::Button)
                            .aria_label(t("모두 확인함", "Acknowledge all"))
                            .px(px(7.))
                            .py(px(1.))
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(CONTROL_BORDER))
                            .bg(rgb(SURFACE))
                            .text_size(px(11.))
                            .text_color(rgb(SUB))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(TEXT)))
                            .on_click(c.listener(move |this, _, _, c| {
                                this.confirm_all_issues(click_keys.clone(), c);
                            }))
                            .on_a11y_action(AccessibleAction::Click, move |_, _, c| {
                                let _ = view.update(c, |this, c| {
                                    this.confirm_all_issues(ax_keys.clone(), c);
                                });
                            })
                            .child(t("모두 확인함", "Acknowledge all")),
                    );
                }
                list = list.child(group_header);
                last_group = Some(group);
            }
            let id = key(s);
            let active = self.selected.as_ref() == Some(&id);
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
            let parent = parent_caption(&feed.data, s);
            let context = parent
                .as_ref()
                .map_or_else(|| meta.clone(), |p| format!("{meta}\n{p}"));
            let parent = parent_session(&feed.data, s)
                .map(|p| format!("{} · {}", t("상위", "Parent"), p.name()))
                .or(parent);
            let action = Destination::for_session(s).label();
            let age = (since > 0 && since <= at).then(|| elapsed(at - since));
            let click = id.clone();
            let accessible = id.clone();
            let view = c.weak_entity();
            let item = row()
                .id(SharedString::from(format!("attention:{}:{}", id.0, id.1)))
                .role(Role::Button)
                .aria_label(format!("{name}, {context}, {state}, {action}"))
                .tooltip(tip(context.clone()))
                .aria_selected(active)
                .h(px(if parent.is_some() { 64. } else { 53. }))
                .flex_none()
                .px(px(11.))
                .gap(px(11.))
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(if active { CONTROL_BORDER } else { SURFACE }))
                .bg(rgb(if active { SELECTED } else { SURFACE }))
                .hover(|s| s.bg(rgb(HOVER)))
                .cursor_pointer()
                .on_click(c.listener(move |this, _, w, c| this.open_session(click.clone(), w, c)))
                .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                    let _ = view.update(c, |this, c| this.open_session(accessible.clone(), w, c));
                })
                .child(dot(color))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            row()
                                .gap(px(8.))
                                .min_w_0()
                                .child(
                                    txt(name, 13., TEXT)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .flex_1()
                                        .min_w_0()
                                        .truncate(),
                                )
                                .child(txt(state, 12., color).max_w(px(152.)).truncate()),
                        )
                        .when_some(parent, |identity, parent| {
                            identity.child(
                                row()
                                    .gap(px(5.))
                                    .min_w_0()
                                    .child(glyph("git-branch", MUTED, 11.))
                                    .child(txt(parent, 11., SUB).truncate()),
                            )
                        })
                        .child(
                            row()
                                .gap(px(8.))
                                .min_w_0()
                                .child(txt(meta, 11., MUTED).flex_1().min_w_0().truncate())
                                .when_some(age, |line, age| line.child(txt(age, 11., MUTED))),
                        ),
                );
            list = list.child(item);
        }

        let selected = self
            .selected
            .as_ref()
            .and_then(|key| sessions.iter().find(|(_, s)| matches_key(s, key)));
        let primary = selected.map(|(_, s)| {
            let dest = Destination::for_session(s);
            (key(s), dest.label(), matches!(dest, Destination::Details))
        });
        let footer = self.error.as_deref().or(self.feedback.as_deref());
        col()
            .size_full()
            .bg(rgb(SURFACE))
            .font_family(".SystemUIFont")
            .border_1()
            .border_color(rgb(LINE))
            .track_focus(&self.focus)
            .capture_key_down(c.listener(|this, e, w, c| this.on_key(e, w, c)))
            .child(
                row()
                    .h(px(47.))
                    .flex_none()
                    .px(px(18.))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(RAISED))
                    .child(glyph("circle-alert", AMBER, 16.))
                    .child(
                        txt(t("확인 필요", "Needs Attention"), 15., TEXT)
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(txt(sessions.len().to_string(), 12., SUB))
                    .child(div().flex_1())
                    .child(txt("⌃⌥⌘A", 12., SUB)),
            )
            .child(if sessions.is_empty() {
                col()
                    .flex_1()
                    .justify_center()
                    .items_center()
                    .gap(px(5.))
                    .child(txt(
                        if feed.status.is_some() {
                            t("수집기에 연결하는 중입니다", "Connecting to collector")
                        } else {
                            t("확인이 필요한 작업이 없습니다", "Nothing needs attention")
                        },
                        14.,
                        TEXT,
                    ))
                    .child(txt(
                        if feed.status.is_some() {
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
                        12.,
                        SUB,
                    ))
                    .when(feed.status.is_some(), |empty| {
                        let view = c.weak_entity();
                        empty.child(
                            div()
                                .id("attention-restart-collector")
                                .role(Role::Button)
                                .aria_label(t("수집기 재시작", "Restart collector"))
                                .mt(px(8.))
                                .px(px(10.))
                                .py(px(5.))
                                .rounded(px(6.))
                                .border_1()
                                .border_color(rgb(CONTROL_BORDER))
                                .bg(rgb(SELECTED))
                                .text_size(px(12.))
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
            .when_some(footer, |surface, footer| {
                surface.child(
                    txt(
                        footer.to_owned(),
                        12.,
                        if self.error.is_some() { AMBER } else { ACCENT },
                    )
                    .px(px(18.))
                    .py(px(4.))
                    .whitespace_normal(),
                )
            })
            .child(
                row()
                    .min_h(px(41.))
                    .flex_none()
                    .gap(px(10.))
                    .px(px(18.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .bg(rgb(RAISED))
                    .child(
                        txt(
                            if self.pending {
                                t("처리 중…", "Working…")
                            } else {
                                t("↑↓ 선택   Esc 닫기", "↑↓ Select   Esc Close")
                            },
                            12.,
                            SUB,
                        )
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal(),
                    )
                    .when_some(
                        (!self.pending
                            && primary
                                .as_ref()
                                .is_some_and(|(_, _, is_details)| !*is_details))
                        .then(|| self.selected.clone())
                        .flatten(),
                        |row, key| {
                            let view = c.weak_entity();
                            let accessible = key.clone();
                            row.child(
                                div()
                                    .id("attention-details")
                                    .role(Role::Button)
                                    .cursor_pointer()
                                    .aria_label(t("상세 열기", "Open detail"))
                                    .flex_shrink_0()
                                    .text_color(rgb(SUB))
                                    .text_size(px(12.))
                                    .on_click(c.listener(move |_, _, w, c| {
                                        Self::open_details(key.clone(), w, c)
                                    }))
                                    .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                                        let _ = view.update(c, |_, c| {
                                            Self::open_details(accessible.clone(), w, c)
                                        });
                                    })
                                    .child(t("⇧↵ 상세 열기", "⇧↵ Detail")),
                            )
                        },
                    )
                    .when(self.error.is_none() && !self.pending, |row| {
                        row.when(selected.is_some_and(|(g, _)| *g == Group::Result), |row| {
                            let view = c.weak_entity();
                            row.child(
                                div()
                                    .id("attention-confirm-result")
                                    .role(Role::Button)
                                    .aria_label(t("최근 결과 확인함", "Ack latest result"))
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .text_color(rgb(BLUE))
                                    .text_size(px(12.))
                                    .on_click(c.listener(|view, _, _, c| view.confirm_result(c)))
                                    .on_a11y_action(AccessibleAction::Click, move |_, _, c| {
                                        let _ = view.update(c, |view, c| view.confirm_result(c));
                                    })
                                    .child(t("R 최근 결과 확인함", "R Ack result")),
                            )
                        })
                        .when(
                            selected.is_some_and(|(g, _)| *g == Group::Recovery),
                            |row| {
                                let view = c.weak_entity();
                                row.child(
                                    div()
                                        .id("attention-confirm-issue")
                                        .role(Role::Button)
                                        .aria_label(t("문제 확인함", "Ack issue"))
                                        .cursor_pointer()
                                        .flex_shrink_0()
                                        .text_color(rgb(RED))
                                        .text_size(px(12.))
                                        .on_click(c.listener(|view, _, _, c| view.confirm_issue(c)))
                                        .on_a11y_action(AccessibleAction::Click, move |_, _, c| {
                                            let _ = view.update(c, |view, c| view.confirm_issue(c));
                                        })
                                        .child(t("R 문제 확인함", "R Ack issue")),
                                )
                            },
                        )
                        .when_some(primary, |row, (key, label, _)| {
                            let accessible = key.clone();
                            let view = c.weak_entity();
                            row.child(
                                div()
                                    .id("attention-return")
                                    .role(Role::Button)
                                    .aria_label(label)
                                    .px(px(8.))
                                    .py(px(4.))
                                    .rounded(px(5.))
                                    .bg(rgb(SELECTED))
                                    .text_size(px(12.))
                                    .text_color(rgb(ACCENT))
                                    .cursor_pointer()
                                    .on_click(c.listener(move |view, _, w, c| {
                                        view.open_session(key.clone(), w, c)
                                    }))
                                    .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                                        let _ = view.update(c, |view, c| {
                                            view.open_session(accessible.clone(), w, c)
                                        });
                                    })
                                    .child(format!("↵ {label}")),
                            )
                        })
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
