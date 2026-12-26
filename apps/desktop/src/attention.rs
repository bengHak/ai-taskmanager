use super::*;
use gpui::component::scroll::{Scrollbar, ScrollbarMode};
use std::cell::{Cell, RefCell};

const DISABLED_SETTING: &str = "disable-attention-hotkey";

thread_local! {
    // The panel can be closed and recreated while the shared feed keeps polling.
    static CLEARED: RefCell<BTreeMap<Key, Cleared>> = const { RefCell::new(BTreeMap::new()) };
    static HOTKEY: Cell<bool> = const { Cell::new(false) };
    static PRESSED: Cell<bool> = const { Cell::new(false) };
    static ERROR_CODE: Cell<Option<i32>> = const { Cell::new(None) };
    static WINDOW: Cell<Option<AnyWindowHandle>> = const { Cell::new(None) };
}

unsafe extern "C" {
    fn aitm_attention_register(action: extern "C" fn()) -> i32;
    fn aitm_attention_unregister();
}

extern "C" fn pressed() {
    PRESSED.set(true);
}

fn format_register_error(status: i32, loc: Locale) -> String {
    let status_s = status.to_string();
    fmt_for(
        loc,
        Msg::AttentionHotkeyRegisterFailed,
        &[("status", &status_s)],
    )
}

fn register() -> Result<(), String> {
    let status = unsafe { aitm_attention_register(pressed) };
    HOTKEY.set(status == 0);
    let code = (status != 0).then_some(status);
    ERROR_CODE.set(code);
    code.map_or(Ok(()), |s| Err(format_register_error(s, locale())))
}

pub(super) fn registered() -> bool {
    HOTKEY.get()
}

pub(super) fn registration_error() -> Option<String> {
    ERROR_CODE
        .get()
        .map(|code| format_register_error(code, locale()))
}

pub(super) fn refresh_passive(c: &mut App) {
    // AppKit can suspend the display link for a window ordered behind Monitor.
    if let Some(window) = WINDOW.get() {
        let _ = window.update(c, |_, w, c| {
            w.refresh();
            w.draw(c).clear(c);
            #[cfg(feature = "visual-tests")]
            if std::env::var_os("AITM_QA_CAPTURE").is_some()
                && let Ok(dir) = aitm::ipc::dir()
                && std::fs::remove_file(dir.join("attention.request")).is_ok()
                && let Ok(image) = w.render_to_image()
                && image.save(dir.join("attention.tmp.png")).is_ok()
            {
                let _ = std::fs::rename(dir.join("attention.tmp.png"), dir.join("attention.png"));
            }
        });
    }
}

pub(super) fn refresh_locale(c: &mut App) {
    if let Some(window) = WINDOW.get() {
        let _ = window.update(c, |_, w, _| {
            w.set_window_title(tr(Msg::AttentionTitle));
            w.refresh();
        });
    }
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
        let err_s = error.to_string();
        return Err(fmt(Msg::AttentionSaveShortcutFailed, &[("err", &err_s)]));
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
    let passive = background_qa();
    if let Some(window) = WINDOW.get()
        && window
            .update(c, |_, w, _| {
                if !passive {
                    w.activate_window()
                }
            })
            .is_ok()
    {
        if !passive {
            c.activate(true);
        }
        return;
    }
    let feed = c.global::<Desktop>().feed.clone();
    let items = entries(feed.read(c));
    let rows = items.len().clamp(2, 6) as f32;
    let bounds = Bounds::centered(
        None,
        size(
            px(density::ATTENTION_W),
            px((138. + 66. * rows).clamp(240., 552.)),
        ),
        c,
    );
    if !passive {
        c.activate(true);
    }
    let window = gpui::open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: None,
            focus: !passive,
            show: !passive,
            is_resizable: false,
            is_minimizable: false,
            ..Default::default()
        },
        c,
        |w, c| {
            if passive {
                show_passive_window(w);
            }
            c.new(|c| Attention::new(feed, w, c))
        },
    );
    if let Ok((window, view)) = window {
        WINDOW.set(Some(window));
        let _ = window.update(c, |_, w, c| {
            if !passive {
                w.activate_window();
            }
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
    Web,
    Result,
}

impl Group {
    fn label(self) -> &'static str {
        self.label_for(locale())
    }

    fn label_for(self, loc: Locale) -> &'static str {
        match self {
            Self::Response => tr_for(loc, Msg::CommonNeedsResponse),
            Self::Web => tr_for(loc, Msg::AttentionUnvisitedWeb),
            Self::Result => tr_for(loc, Msg::CommonUnreadResults),
        }
    }

    fn badge_label(self) -> &'static str {
        match self {
            Self::Response => tr(Msg::CommonNeedsResponse),
            Self::Web => tr(Msg::AttentionUnvisited),
            Self::Result => tr(Msg::CommonUnreadResult),
        }
    }
}

// Clear only the events represented by the rendered rows. Feed timestamps
// advance on heartbeats, so identify waits by their transition and results by ID.
#[derive(Default)]
struct Cleared {
    wait: Option<(Phase, i64, String)>,
    results: BTreeSet<String>,
}

fn wait_key(s: &Session) -> (Phase, i64, String) {
    let phase = s.phase();
    let run = s.current().filter(|run| run.phase == phase);
    (
        phase,
        run.map_or(s.progress, |run| run.at),
        run.map_or_else(String::new, |run| run.request.clone()),
    )
}

fn clear_rows(rows: &[(Group, Rc<Session>)]) {
    CLEARED.with_borrow_mut(|cleared| {
        for (group, s) in rows {
            let entry = cleared.entry(key(s)).or_default();
            if *group == Group::Response {
                // This row did not represent any older result on the same session.
                entry.wait = Some(wait_key(s));
            } else {
                entry
                    .results
                    .extend(s.results.iter().filter_map(|(id, read)| {
                        let listed = match s.result_observations.get(id).and_then(|r| r.web_visited)
                        {
                            Some(visited) => *group == Group::Web && !visited,
                            None => *group == Group::Result && !read,
                        };
                        listed.then(|| id.clone())
                    }));
            }
        }
    });
}

fn listed_results(s: &Session, web: bool) -> (Option<(&str, i64)>, usize) {
    CLEARED.with_borrow(|cleared| {
        let hidden = cleared.get(&key(s));
        s.results
            .iter()
            .filter_map(|(id, ack)| {
                if hidden.is_some_and(|h| h.results.contains(id)) {
                    return None;
                }
                let result = s.result_observations.get(id);
                let include = match result.and_then(|r| r.web_visited) {
                    Some(visited) => web && !visited,
                    None => !web && !ack,
                };
                include.then(|| (id.as_str(), result.map_or(0, |r| r.at)))
            })
            .fold((None, 0), |(latest, count), item| {
                let newest = latest.filter(|(_, at)| *at > item.1).or(Some(item));
                (newest, count + 1)
            })
    })
}

fn latest_result(s: &Session, web: bool) -> Option<(&str, i64)> {
    listed_results(s, web).0
}

fn latest_unread(s: &Session) -> Option<(&str, i64)> {
    latest_result(s, false)
}

fn entries(feed: &Feed) -> Vec<(Group, &Session)> {
    if feed.status.is_some() {
        return Vec::new();
    }
    let (mut responses, mut web, mut results) = (Vec::new(), Vec::new(), Vec::new());
    for s in feed.data.sessions.iter() {
        if feed.data.is_paused(&s.source) {
            continue;
        }
        let s = s.as_ref();
        if s.connected()
            && monitor::category(s) == 0
            && !CLEARED.with_borrow(|map| {
                map.get(&key(s))
                    .is_some_and(|h| h.wait.as_ref() == Some(&wait_key(s)))
            })
        {
            responses.push(s);
        } else if let Some((_, at)) = latest_result(s, true) {
            web.push((at, s));
        } else if let Some((_, at)) = latest_unread(s) {
            results.push((at, s));
        }
    }
    monitor::sort_sessions(&mut responses);
    for group in [&mut web, &mut results] {
        group.sort_by(|(a, sa), (b, sb)| b.cmp(a).then_with(|| sa.name().cmp(sb.name())));
    }
    responses
        .into_iter()
        .map(|s| (Group::Response, s))
        .chain(web.into_iter().map(|(_, s)| (Group::Web, s)))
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
        if !s.has_live_observer_at(now()) || s.phase() == Phase::Failed {
            return Self::Details;
        }
        if s.browser_site().is_some() {
            return Self::Browser(key(s));
        }
        Board::terminal_target(s).map_or(Self::Details, Self::Terminal)
    }

    fn label(&self) -> &'static str {
        match self {
            Self::Browser(_) => tr(Msg::AttentionOpenChromeTab),
            Self::Terminal(_) => tr(Msg::AttentionOpenTerminal),
            Self::Details => tr(Msg::CommonOpenDetail),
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
        .map_err(|error| aitm::ipc::localize_error(&error, locale()))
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
        w.set_window_title(tr(Msg::AttentionTitle));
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
        c.defer(move |c| open_board(c, Some(Route::Attention(key))));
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
                            if !background_qa()
                                && window.update(c, |_, w, _| w.activate_window()).is_ok()
                            {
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

    fn clear_all(&mut self, rows: &[(Group, Rc<Session>)], c: &mut Context<Self>) {
        if self.pending {
            return;
        }
        clear_rows(rows);
        self.error = None;
        self.feedback = None;
        self.selected = entries(self.feed.read(c)).first().map(|(_, s)| key(s));
        self.selected_item = self.selected.as_ref().map(|_| 0);
        c.notify();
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
            .map_err(|e| aitm::ipc::localize_error(&e, locale()))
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
                                remaining = listed_results(s, false).1;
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
                        view.error = Some(fmt(Msg::AttentionAckResultFailed, &[("err", &err)]));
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
        if let Some((_, (Group::Result, _))) = selected_entry(self.feed.read(c), &id) {
            self.confirm_result(c);
        }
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
        let at = now();
        let mut previous_group = None;
        let mut displayed = Vec::with_capacity(entry_keys.len());
        for (group, id) in &entry_keys {
            let Some(session) = feed_data.get_session_rc(&id.0, &id.1) else {
                continue;
            };
            displayed.push((*group, session.clone()));
            let s = session.as_ref();
            let group = *group;
            let color = match group {
                Group::Response => AMBER,
                Group::Web => ACCENT,
                Group::Result => GREEN,
            };
            let active = self.selected.as_ref() == Some(id);
            let name = s.name().to_owned();
            let source = source_label(s);
            let branch = branch_label(s);
            let phase = s.phase();
            let (latest, count) = listed_results(s, group == Group::Web);
            let state = match group {
                Group::Web => tr(Msg::AttentionUnvisited).to_owned(),
                Group::Result => plural(
                    Msg::CommonUnreadCountOne,
                    Msg::CommonUnreadCountOther,
                    count,
                ),
                Group::Response => monitor::waiting_reason(s)
                    .unwrap_or(phase.label())
                    .to_owned(),
            };
            let since = if group != Group::Response {
                latest.map_or(0, |(_, at)| at)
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
                .map(|p| format!("{} · {}", tr(Msg::AttentionParent), p.name()))
                .or(parent);
            let dest = Destination::for_session(s);
            let action = dest.label();
            let age = (since > 0 && since <= at).then(|| elapsed(at - since));
            let origin = self.origin_badge(s, c);
            let detail_line = match group {
                Group::Response => {
                    let mut parts = vec![state.clone()];
                    if let Some(pct) = monitor::percent(s) {
                        let pct_s = format!("{pct:.0}");
                        parts.push(fmt(Msg::AttentionCtxPct, &[("pct", &pct_s)]));
                    }
                    if let Some(ref age) = age {
                        parts.push(age.clone());
                    }
                    parts.join(" · ")
                }
                Group::Result | Group::Web => {
                    let mut parts = Vec::new();
                    if let Some(ref age) = age {
                        parts.push(fmt(Msg::AttentionCompletedAgo, &[("age", age)]));
                    }
                    if (group == Group::Result && count > 1) || parts.is_empty() {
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
                        .aria_label(tr(Msg::AttentionAcknowledgeResult))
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
                            txt(tr(Msg::AttentionAcknowledge), 11.5, TEXT)
                                .font_weight(FontWeight::MEDIUM),
                        )
                        .child(kbd("R")),
                );
            }

            if active {
                let go_id = id.clone();
                let ax_go_id = id.clone();
                let go_view = c.weak_entity();
                let cta_label = format!("{action} ↵");
                right_actions = right_actions.child(
                    row()
                        .id("attention-return")
                        .accessibility_id("attention-return")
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
            } else if group != Group::Result {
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

            let source_display = source.to_owned();

            let item = row()
                .id(SharedString::from(format!("attention:{}:{}", id.0, id.1)))
                .accessibility_id(SharedString::from(format!("attention:{}:{}", id.0, id.1)))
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
                                .child(txt(detail_line, 11.5, SUB).flex_1().min_w_0().truncate()),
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
            if previous_group != Some(group) {
                // The header and its first row share one keyboard scroll index.
                let count = entry_keys.iter().filter(|(g, _)| *g == group).count();
                let label = format!("{} · {count}", group.label());
                let id = match group {
                    Group::Web => "attention-web-count",
                    Group::Response => "attention-response-count",
                    Group::Result => "attention-result-count",
                };
                list = list.child(
                    col()
                        .flex_none()
                        .gap(px(5.))
                        .child(
                            row()
                                .w_full()
                                .gap(px(8.))
                                .child(
                                    txt(label.clone(), 12., color)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .id(id)
                                        .role(Role::Heading)
                                        .accessibility_id(id)
                                        .aria_label(label),
                                )
                                .when(group == Group::Result, |r| {
                                    r.child(
                                        txt(tr(Msg::AttentionExplicitRead), 11.5, SUB)
                                            .flex_1()
                                            .min_w_0()
                                            .whitespace_normal(),
                                    )
                                }),
                        )
                        .child(item),
                );
            } else {
                list = list.child(item);
            }
            previous_group = Some(group);
        }

        let clear_view = c.weak_entity();
        let clear_rows_ax = displayed.clone();
        let footer_msg = self.feedback.as_deref();
        let item_count_label = plural(
            Msg::AttentionItemCountOne,
            Msg::AttentionItemCountOther,
            entry_keys.len(),
        );
        let key_hint = |k: &'static str, label: &'static str| {
            row()
                .gap(px(4.))
                .child(txt(k, 11., TEXT).font_weight(FontWeight::BOLD))
                .child(txt(label, 11., SUB))
        };

        with_font_fallbacks(
            col()
                .size_full()
                .bg(rgb(SURFACE))
                .font_family(".SystemUIFont"),
            locale(),
        )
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
                .child(txt(tr(Msg::AttentionTitle), 14., TEXT).font_weight(FontWeight::SEMIBOLD))
                .when(!entry_keys.is_empty(), |header| {
                    header.child(
                        row()
                            .id("attention-count")
                            .role(Role::Label)
                            .accessibility_id("attention-count")
                            .aria_label(item_count_label.clone())
                            .h(px(20.))
                            .px(px(7.))
                            .rounded(px(99.))
                            .bg(tint(AMBER, 0.14))
                            .border_1()
                            .border_color(tint(AMBER, 0.28))
                            .child(
                                txt(item_count_label, 11., AMBER).font_weight(FontWeight::SEMIBOLD),
                            ),
                    )
                })
                .child(div().flex_1())
                .when(registered(), |header| {
                    header.child(
                        row()
                            .gap(px(3.))
                            .id("attention-shortcut")
                            .child(kbd("⌃"))
                            .child(kbd("⌥"))
                            .child(kbd("⌘"))
                            .child(kbd("A"))
                            .tooltip(tip(tr(Msg::AttentionGlobalShortcut))),
                    )
                })
                .when(!entry_keys.is_empty() && !self.pending, |header| {
                    header.child(
                        row()
                            .id("attention-clear-all")
                            .accessibility_id("attention-clear-all")
                            .role(Role::Button)
                            .aria_label(tr(Msg::AttentionClearAll))
                            .aria_description(tr(Msg::AttentionHideHint))
                            .tooltip(tip(tr(Msg::AttentionHideHint)))
                            .h(px(density::CONTROL_H))
                            .px(px(9.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(CONTROL_BORDER))
                            .cursor_pointer()
                            .hover(|s| s.bg(rgb(HOVER)))
                            .on_click(
                                c.listener(move |this, _, _, c| this.clear_all(&displayed, c)),
                            )
                            .on_a11y_action(AccessibleAction::Click, move |_, _, c| {
                                let _ = clear_view
                                    .update(c, |this, c| this.clear_all(&clear_rows_ax, c));
                            })
                            .child(txt(tr(Msg::AttentionClearAll), 12., TEXT)),
                    )
                })
                .child(
                    row()
                        .id("attention-close")
                        .accessibility_id("attention-close")
                        .role(Role::Button)
                        .aria_label(tr(Msg::CommonClose))
                        .tooltip(tip(tr(Msg::CommonClose)))
                        .size(px(28.))
                        .justify_center()
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(HOVER)))
                        .on_click(|_, w, _| w.remove_window())
                        .on_a11y_action(AccessibleAction::Click, |_, w, _| w.remove_window())
                        .child(glyph("x", TEXT, 15.)),
                ),
        )
        .child(if entry_keys.is_empty() {
            col()
                .flex_1()
                .justify_center()
                .items_center()
                .gap(px(6.))
                .child(txt(
                    if let Some(status) = feed_status.as_deref() {
                        status.to_owned()
                    } else {
                        tr(Msg::AttentionNothingNeedsAttention).to_owned()
                    },
                    15.,
                    TEXT,
                ))
                .child(txt(
                    if feed_status.is_some() {
                        tr(Msg::AttentionWaitingSessionsOnceConnected)
                    } else {
                        tr(Msg::AttentionEmptySubtitle)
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
                            .aria_label(tr(Msg::CommonRestartCollector))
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
                                this.feedback = Some(tr(Msg::CommonRestartingCollector).into());
                                c.global::<Desktop>().collector.restart();
                                c.notify();
                            }))
                            .on_a11y_action(AccessibleAction::Click, move |_, _, c| {
                                let _ = view.update(c, |this, c| {
                                    this.error = None;
                                    this.feedback = Some(tr(Msg::CommonRestartingCollector).into());
                                    c.global::<Desktop>().collector.restart();
                                    c.notify();
                                });
                            })
                            .child(tr(Msg::CommonRestartCollector)),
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
        .when_some(self.error.clone(), |panel, error| {
            let view = c.weak_entity();
            panel.child(
                row()
                    .flex_none()
                    .gap(px(8.))
                    .px(px(14.))
                    .py(px(6.))
                    .bg(rgb(SURFACE_DIM))
                    .child(
                        txt(error, 12., AMBER)
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                    )
                    .when_some(self.selected.clone(), |r, key| {
                        let ax_key = key.clone();
                        r.child(
                            row()
                                .id("attention-fallback")
                                .accessibility_id("attention-fallback")
                                .role(Role::Button)
                                .aria_label(tr(Msg::CommonDetail))
                                .rounded(px(6.))
                                .bg(rgb(SELECTED))
                                .cursor_pointer()
                                .px(px(8.))
                                .py(px(5.))
                                .gap(px(4.))
                                .on_click(c.listener(move |_, _, w, c| {
                                    Self::open_details(key.clone(), w, c)
                                }))
                                .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                                    let _ = view
                                        .update(c, |_, c| Self::open_details(ax_key.clone(), w, c));
                                })
                                .child(txt(tr(Msg::CommonDetail), 12., ACCENT))
                                .child(kbd("⇧↵")),
                        )
                    }),
            )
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
                .child(key_hint("↑↓", tr(Msg::AttentionNavigate)))
                .child(key_hint("↵", tr(Msg::AttentionOpenOriginal)))
                .child(key_hint("R", tr(Msg::AttentionAcknowledgeHint)))
                .child(key_hint("⇧↵", tr(Msg::CommonDetail)))
                .child(key_hint("Esc", tr(Msg::CommonClose)))
                .child(div().flex_1())
                .child(if self.pending {
                    txt(tr(Msg::CommonWorking), 11., ACCENT)
                } else if let Some(msg) = footer_msg {
                    txt(msg.to_owned(), 11., ACCENT).max_w(px(220.)).truncate()
                } else {
                    txt(tr(Msg::AttentionWorksWhenClosed), 11., ACCENT)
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
    fn visits_and_clear_are_scoped_to_the_displayed_events() {
        use super::{Group, clear_rows};
        use aitm::ResultObservation;
        let at = super::now();
        let make = |source: &str, visited: Option<bool>| Session {
            source: source.into(),
            id: "same".into(),
            results: [("first".into(), false), ("second".into(), false)].into(),
            result_observations: ["first", "second"]
                .into_iter()
                .map(|id| {
                    (
                        id.into(),
                        ResultObservation {
                            at,
                            evidence: String::new(),
                            web_visited: visited,
                        },
                    )
                })
                .collect(),
            ..Default::default()
        };
        let mut sessions = vec![
            make("Gemini · 1234abcd", Some(false)),
            make("Grok · 1234abcd", Some(false)),
            make("ChatGPT · 1234abcd", Some(true)),
            make("Claude · 1234abcd", None),
            Session {
                source: "Waiting".into(),
                id: "same".into(),
                agent_state: Some(AgentState::Blocked),
                agent_state_at: at,
                observers: [("hook".into(), true)].into(),
                observed: [("hook".into(), at)].into(),
                ..Default::default()
            },
        ];
        let feed_for = |sessions: Vec<Session>| {
            let mut feed = Feed::new();
            feed.status = None;
            feed.data = Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                sessions,
                ..Default::default()
            }));
            feed
        };
        let feed = feed_for(sessions.clone());
        let rows = entries(&feed);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows.iter().filter(|(g, _)| *g == Group::Web).count(), 2);
        let visible = rows
            .iter()
            .map(|(g, s)| (*g, feed.data.get_session_rc(&s.source, &s.id).unwrap()))
            .collect::<Vec<_>>();
        let mut mixed = sessions[4].clone();
        mixed.results.insert("not-shown".into(), false);
        clear_rows(&[(Group::Response, Rc::new(mixed.clone()))]);
        assert!(latest_unread(&mixed).is_some());
        super::CLEARED.with_borrow_mut(|hidden| hidden.clear());
        clear_rows(&visible);
        assert!(entries(&feed).is_empty());
        assert!(feed.data.sessions[0].unread());
        assert_eq!(feed.data.sessions[4].agent_state, Some(AgentState::Blocked));
        for s in &mut sessions {
            s.last += 100;
            s.agent_state_at += 100;
        }
        assert!(entries(&feed_for(sessions.clone())).is_empty());
        let web = &mut sessions[0];
        web.results.insert("fresh".into(), false);
        web.result_observations.insert(
            "fresh".into(),
            ResultObservation {
                at: at + 1,
                evidence: String::new(),
                web_visited: Some(false),
            },
        );
        sessions[3].results.insert("fresh".into(), false);
        sessions[4].progress += 1;
        let next = feed_for(sessions);
        let rows = entries(&next);
        assert_eq!(rows.len(), 3);
        assert!(
            rows[0].0 == Group::Response && rows[1].0 == Group::Web && rows[2].0 == Group::Result
        );
        super::CLEARED.with_borrow_mut(|hidden| hidden.clear());
    }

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
            observed: BTreeMap::from([("local-discovery".into(), super::now())]),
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
            link: crate::feed::Link::Online,
            status: None,
            received: None,
        };
        aitm::locale::with_thread_locale(aitm::locale::Locale::Ko, || {
            assert_eq!(
                entries(&feed)
                    .iter()
                    .map(|(group, s)| (group.label(), s.source.as_str()))
                    .collect::<Vec<_>>(),
                [("응답 필요", "approval"), ("미확인 결과", "browser")]
            );
        });
        assert_eq!(latest_unread(&feed.data.sessions[4]), Some(("result", 0)));
        feed.status = Some("수집기 연결 중".into());
        assert!(entries(&feed).is_empty());
    }

    #[test]
    fn gaps_do_not_enter_the_queue_or_hide_results_and_failures_stay_in_details() {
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
        // A later failure remains inspectable even after a legacy acknowledgement.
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
            link: crate::feed::Link::Online,
            status: None,
            received: Some(1),
        };
        aitm::locale::with_thread_locale(aitm::locale::Locale::Ko, || {
            assert_eq!(
                entries(&feed)
                    .iter()
                    .map(|(group, s)| (group.label(), s.id.as_str()))
                    .collect::<Vec<_>>(),
                [("미확인 결과", "acked-unread"),]
            );
            assert_eq!(super::monitor::category(&feed.data.sessions[2]), 3);
            assert!(matches!(
                super::Destination::for_session(&feed.data.sessions[2]),
                super::Destination::Details
            ));
        });
    }
}
