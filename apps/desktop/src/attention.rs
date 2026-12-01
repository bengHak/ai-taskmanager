use super::*;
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
        format!("⌃⌥⌘A를 등록하지 못했습니다. 다른 앱의 단축키를 확인해 주세요. ({status})")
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
        return Err(format!("단축키 설정을 저장하지 못했습니다. {error}"));
    }
    if !enabled {
        stop();
    }
    Ok(())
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
    let rows = waiting(feed.read(c)).len().clamp(2, 5) as f32;
    let bounds = Bounds::centered(None, size(px(548.), px(106. + 54. * rows)), c);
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

fn waiting(feed: &Feed) -> Vec<&Session> {
    let mut sessions = Vec::new();
    if feed.status.is_none() {
        sessions.extend(feed.data.sessions.iter().filter(|s| {
            s.connected() && !feed.data.paused.contains(&s.source) && monitor::category(s) == 0
        }));
        monitor::sort_sessions(&mut sessions);
    }
    sessions
}

enum Destination {
    Browser(Key),
    Terminal(aitm::ProcessKey),
    Details,
}

impl Destination {
    fn for_session(s: &Session) -> Self {
        if s.browser_site().is_some() {
            return Self::Browser(key(s));
        }
        let live_process = s
            .local
            .as_ref()
            .and_then(|local| local.process)
            .filter(|_| s.observers.get("local-discovery") == Some(&true));
        s.process
            .or(live_process)
            .map_or(Self::Details, Self::Terminal)
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Browser(_) => "Chrome 탭 열기",
            Self::Terminal(_) => "터미널 열기",
            Self::Details => "상세 열기",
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
    pending: bool,
    error: Option<String>,
    focus: FocusHandle,
    scroll: ScrollHandle,
    _watch: [Subscription; 2],
}

impl Attention {
    fn new(feed: Entity<Feed>, w: &mut Window, c: &mut Context<Self>) -> Self {
        w.set_window_title("확인 필요");
        let selected = waiting(feed.read(c)).first().map(|s| key(s));
        let focus = c.focus_handle();
        focus.focus(w, c);
        let watch = c.observe(&feed, |this, feed, c| {
            let sessions = waiting(feed.read(c));
            if !this
                .selected
                .as_ref()
                .is_some_and(|key| sessions.iter().any(|s| matches_key(s, key)))
            {
                this.selected = sessions.first().map(|s| key(s));
                this.error = None;
            }
            c.notify();
        });
        let activation = c.observe_window_activation(w, |this, w, c| {
            if w.is_window_active() {
                this.focus.focus(w, c);
            }
        });
        Self {
            feed,
            selected,
            pending: false,
            error: None,
            focus,
            scroll: ScrollHandle::new(),
            _watch: [watch, activation],
        }
    }

    fn select_nearby(&mut self, forward: bool, c: &mut Context<Self>) {
        let sessions = waiting(self.feed.read(c));
        let current = self
            .selected
            .as_ref()
            .and_then(|key| sessions.iter().position(|s| matches_key(s, key)));
        let next = current.map_or(0, |index| {
            if forward {
                index + 1
            } else {
                index.saturating_sub(1)
            }
        });
        if let Some(s) = sessions.get(next) {
            self.selected = Some(key(s));
            self.error = None;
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
        let sessions = waiting(self.feed.read(c));
        let Some(s) = sessions.into_iter().find(|s| matches_key(s, &id)) else {
            return;
        };
        let destination = Destination::for_session(s);
        if matches!(destination, Destination::Details) {
            Self::open_details(id, w, c);
            return;
        }
        self.selected = Some(id.clone());
        self.error = None;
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
        let sessions = waiting(feed);
        let mut list = col()
            .id("attention-list")
            .p(px(8.))
            .gap(px(2.))
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scroll);
        let at = now();
        for s in &sessions {
            let id = key(s);
            let active = self.selected.as_ref() == Some(&id);
            let name = session_label(s);
            let branch = s.local.as_ref().and_then(|local| local.branch.as_deref());
            let phase = s.phase();
            let state = phase.label();
            let since = s
                .current()
                .filter(|run| run.phase == phase)
                .map_or(s.agent_state_at, |run| run.at);
            let meta = branch.map_or_else(
                || s.source.clone(),
                |branch| format!("{} · {branch}", s.source),
            );
            let parent = parent_caption(&feed.data, s);
            let action = Destination::for_session(s).label();
            let badge = if since > 0 && since <= at {
                format!("{state} · {}", elapsed(at - since))
            } else {
                state.into()
            };
            let click = id.clone();
            let accessible = id.clone();
            let view = c.weak_entity();
            let item = row()
                .id(SharedString::from(format!("attention:{}:{}", id.0, id.1)))
                .role(Role::Button)
                .aria_label(format!(
                    "{name}, {meta}, {badge}, {action}{}",
                    parent
                        .as_ref()
                        .map_or_else(String::new, |parent| format!(", {parent}")),
                ))
                .when_some(parent.as_ref(), |item, parent| {
                    item.tooltip(tip(parent.clone()))
                })
                .aria_selected(active)
                .h(px(52.))
                .flex_none()
                .px(px(11.))
                .gap(px(11.))
                .rounded(px(7.))
                .border_1()
                .border_color(rgb(if active { 0x52538a } else { SURFACE }))
                .bg(rgb(if active { RAISED } else { SURFACE }))
                .hover(|s| s.bg(rgb(RAISED)))
                .cursor_pointer()
                .on_click(c.listener(move |this, _, w, c| this.open_session(click.clone(), w, c)))
                .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                    let _ = view.update(c, |this, c| this.open_session(accessible.clone(), w, c));
                })
                .child(dot(AMBER))
                .child(
                    col()
                        .flex_1()
                        .gap(px(2.))
                        .child(
                            txt(name, 13., TEXT)
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate(),
                        )
                        .child(txt(parent.unwrap_or(meta), 11., SUB).truncate()),
                )
                .child(txt(badge, 11., AMBER).flex_shrink_0());
            list = list.child(item);
        }

        let primary = self
            .selected
            .as_ref()
            .and_then(|key| sessions.iter().find(|s| matches_key(s, key)))
            .map(|s| Destination::for_session(s).label());
        let footer = self.error.as_deref().unwrap_or({
            if self.pending {
                "원본 세션을 찾는 중…"
            } else {
                "↑↓ 선택   ·   Esc 닫기"
            }
        });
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
                    .child(glyph("circle-alert", AMBER, 16.))
                    .child(txt("확인 필요", 15., TEXT).font_weight(FontWeight::SEMIBOLD))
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
                            "수집기에 연결하는 중입니다"
                        } else {
                            "확인이 필요한 작업이 없습니다"
                        },
                        14.,
                        TEXT,
                    ))
                    .child(txt(
                        if feed.status.is_some() {
                            "연결되면 대기 중인 세션을 표시합니다."
                        } else {
                            "승인이나 입력을 기다리는 세션이 여기에 표시됩니다."
                        },
                        12.,
                        SUB,
                    ))
                    .into_any_element()
            } else {
                list.into_any_element()
            })
            .child(
                row()
                    .min_h(px(41.))
                    .flex_none()
                    .px(px(18.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(
                        txt(
                            footer.to_owned(),
                            12.,
                            if self.error.is_some() { AMBER } else { SUB },
                        )
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal(),
                    )
                    .when_some(
                        self.error.as_ref().and(self.selected.clone()),
                        |row, key| {
                            let view = c.weak_entity();
                            let accessible = key.clone();
                            row.child(
                                div()
                                    .id("attention-details")
                                    .role(Role::Button)
                                    .cursor_pointer()
                                    .aria_label("상세 열기")
                                    .flex_shrink_0()
                                    .text_color(rgb(VIOLET))
                                    .text_size(px(12.))
                                    .on_click(c.listener(move |_, _, w, c| {
                                        Self::open_details(key.clone(), w, c)
                                    }))
                                    .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                                        let _ = view.update(c, |_, c| {
                                            Self::open_details(accessible.clone(), w, c)
                                        });
                                    })
                                    .child("⇧↵ 상세 열기"),
                            )
                        },
                    )
                    .when(self.error.is_none() && !self.pending, |row| {
                        row.children(primary.map(|label| txt(format!("↵ {label}"), 12., VIOLET)))
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Feed, waiting};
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
        let data = Rc::new(Snapshot {
            paused: vec!["paused".into()],
            sessions: vec![
                session("approval", AgentState::Blocked, true),
                session("idle", AgentState::Waiting, true),
                session("running", AgentState::Working, true),
                session("disconnected", AgentState::Blocked, false),
                session("paused", AgentState::Blocked, true),
            ],
            ..Default::default()
        });
        let mut feed = Feed {
            data,
            status: None,
            received: None,
        };
        assert_eq!(
            waiting(&feed)
                .iter()
                .map(|s| s.source.as_str())
                .collect::<Vec<_>>(),
            ["approval"]
        );
        feed.status = Some("수집기 연결 중".into());
        assert!(waiting(&feed).is_empty());
    }
}
