#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
extern crate gpui_kit as gpui;
#[cfg(all(target_os = "macos", feature = "visual-tests"))]
use gpui_macos as _;
#[cfg(target_os = "macos")]
mod attention;
mod collector;
mod connections;
mod detail;
mod explorer;
mod feed;
mod graph;
mod local;
mod monitor;
mod motion;
mod onboarding;
mod performance;
mod settings;
mod style;
#[cfg(target_os = "macos")]
mod top_bar;
mod usage;

use aitm::{
    Phase, Resource, Run, Session, Snapshot,
    ipc::{Request, send},
};
use feed::Feed;
use gpui::component::{
    Sizable, Theme, ThemeMode,
    input::{Input, InputEvent, InputState},
};
use gpui::{prelude::*, *};
use settings::SettingsSection;
use std::{
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use style::*;
type Key = (String, String);
#[derive(Copy, Clone, PartialEq, Eq)]
enum Page {
    Onboarding,
    Monitor,
    Flow,
    Performance,
    Usage,
    Settings,
    History,
}
impl Page {
    fn name(self) -> &'static str {
        match self {
            Self::Onboarding => "시작 가이드",
            Self::Monitor => "모니터",
            Self::Flow => "실행 흐름",
            Self::Performance => "성능",
            Self::Usage => "사용량",
            Self::Settings => "설정",
            Self::History => "기록",
        }
    }
}
struct Board {
    data: Rc<Snapshot>,
    status: Option<String>,
    received: Option<i64>,
    page: Page,
    back: (Page, bool),
    selected: Option<Key>,
    detail: bool,
    search: Entity<InputState>,
    usage_search: Entity<InputState>,
    usage: usage::View,
    rename: Entity<InputState>,
    extension: Entity<InputState>,
    editing: bool,
    root: FocusHandle,
    row_focus: BTreeMap<Key, FocusHandle>,
    board_scroll: ScrollHandle,
    inspector_scroll: ScrollHandle,
    flow_scroll: ScrollHandle,
    groups: [bool; 5],
    collapsed: BTreeSet<usize>,
    collapsed_parents: BTreeSet<Key>,
    source: Option<String>,
    display: bool,
    timeline: bool,
    span: i64,
    end: Option<i64>,
    camera: motion::TimeCamera,
    frame: Instant,
    reduced: bool,
    tab: usize,
    event_limit: usize,
    history_filter: Option<detail::HistoryFilter>,
    pinned: Option<(String, String)>,
    hovered: Option<(String, String)>,
    expanded: BTreeSet<String>,
    resource: Option<String>,
    settings_section: SettingsSection,
    observation_search: Entity<InputState>,
    connection_source: Option<String>,
    setup: Option<connections::SetupFiles>,
    chrome_host: aitm::setup::ChromeHostStatus,
    chrome_check: connections::ChromeCheck,
    onboarding: onboarding::State,
    notice: String,
    fallback: bool,
    chrome_prompt: Option<detail::ChromePrompt>,
    _watch: Vec<Subscription>,
}
impl Board {
    fn new(w: &mut Window, c: &mut Context<Self>, feed: &Entity<Feed>) -> Self {
        let search = c.new(|c| {
            InputState::new(w, c).placeholder(if cfg!(target_os = "macos") {
                "세션 검색    ⌘K"
            } else {
                "세션 검색    Ctrl+K"
            })
        });
        let rename = c.new(|c| InputState::new(w, c).placeholder("세션 이름"));
        let usage_search = c.new(|c| InputState::new(w, c).placeholder("클라이언트 검색"));
        let extension = c.new(|c| InputState::new(w, c).placeholder("Chrome 확장 ID (32자)"));
        let observation_search = c.new(|c| InputState::new(w, c).placeholder("소스 검색"));
        let watches = vec![
            c.observe_in(feed, w, |b, feed, _, c| {
                let feed = feed.read(c);
                b.data = feed.data.clone();
                b.status = feed.status.clone();
                b.received = feed.received;
                c.notify();
            }),
            c.subscribe(&search, |b, _, e: &InputEvent, c| {
                if matches!(e, InputEvent::Change) {
                    b.detail = false;
                    if !matches!(b.page, Page::History | Page::Performance) {
                        b.page = Page::Monitor;
                    }
                    b.board_scroll.scroll_to_top_of_item(0);
                    c.notify();
                }
            }),
            c.subscribe(&usage_search, |b, _, e: &InputEvent, c| {
                if matches!(e, InputEvent::Change) {
                    b.usage.page = 0;
                    c.notify();
                }
            }),
            c.subscribe_in(&rename, w, |b, _, e: &InputEvent, w, c| {
                if matches!(e, InputEvent::PressEnter { .. }) {
                    b.save_title(w, c);
                }
            }),
            c.subscribe(&extension, |_, _, _: &InputEvent, c| c.notify()),
            c.subscribe(&observation_search, |_, _, _: &InputEvent, c| c.notify()),
        ];
        let root = c.focus_handle();
        root.focus(w, c);
        let feed = feed.read(c);
        let initial_page = if onboarding::should_show_on_launch() {
            Page::Onboarding
        } else {
            Page::Monitor
        };
        Self {
            data: feed.data.clone(),
            status: feed.status.clone(),
            received: feed.received,
            page: initial_page,
            back: (Page::Monitor, false),
            selected: None,
            detail: false,
            search,
            usage_search,
            usage: usage::View::default(),
            rename,
            extension,
            editing: false,
            root,
            row_focus: BTreeMap::new(),
            board_scroll: ScrollHandle::new(),
            inspector_scroll: ScrollHandle::new(),
            flow_scroll: ScrollHandle::new(),
            groups: [false; 5],
            collapsed: BTreeSet::new(),
            collapsed_parents: BTreeSet::new(),
            source: None,
            display: false,
            timeline: settings::timeline_enabled(),
            span: 900000,
            end: None,
            camera: Default::default(),
            frame: Instant::now(),
            reduced: std::env::var_os("AITM_REDUCED_MOTION").is_some()
                || aitm::ipc::dir().is_ok_and(|d| d.join("reduce-motion").is_file()),
            tab: 1,
            event_limit: detail::EVENT_PAGE_SIZE,
            history_filter: None,
            pinned: None,
            hovered: None,
            expanded: BTreeSet::new(),
            resource: None,
            settings_section: SettingsSection::General,
            observation_search,
            connection_source: None,
            setup: connections::SetupFiles::locate(),
            chrome_host: aitm::setup::chrome_host_status(),
            chrome_check: connections::ChromeCheck::default(),
            onboarding: onboarding::State::new(),
            notice: String::new(),
            fallback: false,
            chrome_prompt: None,
            _watch: watches,
        }
    }
    fn refresh_chrome_host(&mut self) {
        self.chrome_host = aitm::setup::chrome_host_status();
    }
    fn query(&self, c: &App) -> String {
        self.search.read(c).value().trim().to_lowercase()
    }
    fn chosen(&self) -> Option<&Session> {
        let k = self.selected.as_ref()?;
        self.data
            .sessions
            .iter()
            .find(|s| s.source == k.0 && s.id == k.1)
    }
    fn select(&mut self, key: Key) {
        if self.selected.as_ref() != Some(&key) {
            self.chrome_prompt = None;
        }
        self.selected = Some(key);
        self.detail = true;
        self.inspector_scroll.set_offset(Point::default());
        self.editing = false;
        self.notice.clear();
        self.fallback = false;
        self.pinned = None;
        self.hovered = None;
    }
    fn go(&mut self, page: Page) {
        self.page = page;
        self.detail = false;
        self.display = false;
        self.resource = None;
        self.editing = false;
        self.connection_source = None;
        self.notice.clear();
    }
    fn flow(&mut self) {
        self.back = (self.page, self.detail);
        self.page = Page::Flow;
        self.detail = false;
        let tab = if self.chosen().is_some_and(|s| s.runs.is_empty()) {
            0
        } else {
            1
        };
        self.open_flow_tab(tab);
        self.pinned = None;
        self.hovered = None;
    }
    fn leave(&mut self) {
        if self.page == Page::Onboarding {
            self.skip_onboarding();
            return;
        }
        if self.editing {
            self.editing = false;
        } else if self.display {
            self.display = false;
        } else if self.pinned.take().is_some() {
        } else if self.page == Page::Flow {
            (self.page, self.detail) = self.back;
        } else if self.connection_source.take().is_some() {
            self.page = Page::Monitor;
            self.detail = true;
        } else if self.resource.take().is_none() {
            self.detail = false;
        }
        self.notice.clear();
    }
    fn cmd(&mut self, request: Request, ok: &str) -> bool {
        match send(request) {
            Ok(_) => {
                self.notice = ok.into();
                true
            }
            Err(e) => {
                self.notice = e.to_string();
                false
            }
        }
    }
    fn edit_feed(&mut self, c: &mut Context<Self>, edit: impl FnOnce(&mut Snapshot)) {
        let feed = c.global::<Desktop>().feed.clone();
        feed.update(c, |feed, c| {
            edit(Rc::make_mut(&mut feed.data));
            self.data = feed.data.clone();
            c.notify();
        });
        #[cfg(target_os = "macos")]
        top_bar::refresh(feed.read(c));
    }

    fn ack(&mut self, key: &Key, id: String, value: bool, c: &mut Context<Self>) {
        if self.cmd(
            Request::Ack {
                source: key.0.clone(),
                session: key.1.clone(),
                result: id.clone(),
                value,
            },
            if value {
                "결과를 확인했습니다."
            } else {
                "미확인으로 되돌렸습니다."
            },
        ) {
            self.edit_feed(c, |data| {
                if let Some(s) = data
                    .sessions
                    .iter_mut()
                    .find(|s| s.source == key.0 && s.id == key.1)
                {
                    s.results.insert(id, value);
                }
            });
        }
    }
    fn save_title(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if let Some((source, session)) = self.selected.clone() {
            let title = self.rename.read(c).value().to_string();
            if self.cmd(
                Request::Rename {
                    source,
                    session,
                    title,
                },
                "이름을 저장했습니다.",
            ) {
                self.editing = false;
                self.root.focus(w, c);
            }
            c.notify();
        }
    }
    fn clear(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.groups = [false; 5];
        self.source = None;
        self.search.update(c, |s, c| s.set_value("", w, c));
    }
    fn focus_search(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if !matches!(
            self.page,
            Page::Monitor | Page::History | Page::Usage | Page::Performance
        ) {
            self.go(Page::Monitor);
        }
        if f32::from(w.viewport_size().width) < 1020. {
            self.detail = false;
        }
        self.active_search().update(c, |s, c| s.focus(w, c));
    }
    fn active_search(&self) -> &Entity<InputState> {
        if self.page == Page::Usage {
            &self.usage_search
        } else {
            &self.search
        }
    }
    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, c: &mut Context<Self>) {
        let k = &e.keystroke;
        let key = k.key.as_str();
        let source_search = self.page == Page::Settings
            && self.settings_section == SettingsSection::Observation
            && self.connection_source.is_none()
            && self.observation_search.focus_handle(c).is_focused(w);
        let search = self.active_search().focus_handle(c).is_focused(w);
        let extension_focused = self.extension.focus_handle(c).is_focused(w);
        if (k.modifiers.platform || k.modifiers.control)
            && key == "k"
            && self.page != Page::Onboarding
        {
            self.focus_search(w, c);
        } else if key == "escape" {
            if search || source_search || extension_focused {
                self.root.focus(w, c);
            } else {
                self.leave();
            }
        } else if self.editing || extension_focused || self.page == Page::Onboarding {
            return;
        } else if self.page == Page::Monitor
            && ((search && key == "down") || (!search && matches!(key, "down" | "up" | "j" | "k")))
        {
            let keys = self.visible_keys(c);
            if !keys.is_empty() {
                let current = keys
                    .iter()
                    .position(|k| self.row_focus.get(k).is_some_and(|f| f.is_focused(w)));
                let i = if search {
                    self.first_explorer_match(c)
                        .filter(|_| !self.timeline)
                        .and_then(|key| keys.iter().position(|candidate| *candidate == key))
                        .unwrap_or(0)
                } else if matches!(key, "up" | "k") {
                    current.unwrap_or(1).saturating_sub(1)
                } else {
                    current.map_or(0, |i| (i + 1).min(keys.len() - 1))
                };
                if let Some(f) = self.row_focus.get(&keys[i]) {
                    f.focus(w, c);
                }
                self.board_scroll
                    .scroll_to_item(self.row_index(&keys[i], c));
            }
        } else if !search
            && self.page == Page::Monitor
            && key == "enter"
            && let Some((id, _)) = self.row_focus.iter().find(|(_, f)| f.is_focused(w))
        {
            let restore = self.detail;
            self.select(id.clone());
            if k.modifiers.shift {
                self.detail = restore;
                self.flow();
            }
        } else if !search
            && self.page == Page::Monitor
            && self.timeline
            && matches!(key, "n" | "+" | "=" | "-")
        {
            if key == "n" {
                self.end = None;
            } else {
                self.zoom(key != "-");
            }
        } else {
            return;
        }
        c.stop_propagation();
        c.notify();
    }
    fn zoom(&mut self, inside: bool) {
        self.span = if inside { self.span / 2 } else { self.span * 2 }.clamp(60_000, 3_600_000);
    }
    fn top(&self, compact: bool, c: &Context<Self>) -> Div {
        let mut bar = row()
            .h(px(54.))
            .px(px(16.))
            .gap(px(5.))
            .flex_none()
            .child(glyph("activity", GREEN, 20.))
            .child(
                txt("AITM", 17., TEXT)
                    .font_weight(FontWeight::BOLD)
                    .mr(px(if compact { 4. } else { 10. })),
            )
            .child(div().h(px(21.)).w(px(1.)).bg(rgb(LINE)).mr(px(4.)));
        for (page, name) in [
            (Page::Monitor, "panels-top-left"),
            (Page::Performance, "chart-no-axes-combined"),
            (Page::Usage, "database"),
            (Page::History, "clock-3"),
            (Page::Settings, "settings"),
        ] {
            let active = self.page == page || (self.page == Page::Flow && self.back.0 == page);
            bar = bar.child(
                control(page.name(), page.name(), active, c, move |b, _, _| {
                    b.go(page)
                })
                .aria_selected(active)
                .px(px(if compact { 7. } else { 10. }))
                .when(!compact || page == Page::Monitor, |tab| {
                    tab.child(glyph(name, if active { ACCENT } else { MUTED }, 14.))
                })
                .child(if page == Page::Monitor {
                    "세션 탐색기"
                } else {
                    page.name()
                }),
            );
        }
        bar.child(div().flex_1())
            .when(
                matches!(
                    self.page,
                    Page::Monitor | Page::History | Page::Usage | Page::Performance
                ),
                |bar| {
                    bar.child(
                        div().w(px(if compact { 148. } else { 225. })).child(
                            Input::new(self.active_search())
                                .small()
                                .aria_label(if self.page == Page::Usage {
                                    "사용량 검색"
                                } else {
                                    "세션 검색"
                                })
                                .cleanable(true),
                        ),
                    )
                },
            )
            .child(
                row()
                    .ml(px(5.))
                    .child(dot(if self.status.is_none() { GREEN } else { AMBER }))
                    .child(
                        txt(
                            if self.status.is_none() {
                                "로컬 연결 정상"
                            } else {
                                "수집기 연결 대기"
                            },
                            12.,
                            SUB,
                        )
                        .when(compact, |label| label.text_size(px(11.))),
                    ),
            )
    }
}
impl Render for Board {
    fn render(&mut self, w: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        begin_text_frame();
        self.update_chrome_prompt(c);
        let compact = f32::from(w.viewport_size().width) < 1020.;
        let mut center = row().items_stretch().gap(px(8.)).flex_1().min_h_0();
        if !compact || !self.detail {
            let content = match self.page {
                Page::Onboarding => self.onboarding_page(compact, c),
                Page::Monitor => self.monitor(compact, w, c),
                Page::Flow => self.flow_page(c),
                Page::History => self.history(c),
                Page::Performance => self.performance(compact, c),
                Page::Usage => self.usage_page(compact, c),
                Page::Settings => self.settings(compact, c),
            };
            center = center.child(content);
        }
        if self.detail
            && self.page != Page::Onboarding
            && let Some(s) = self.chosen().cloned()
        {
            let side = self.inspector(&s, c);
            center = center.child(if compact {
                side.flex_1()
            } else {
                side.w(px(346.)).flex_none()
            });
        }
        let mut root = col()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(TEXT))
            .text_size(px(14.))
            .font_family(".SystemUIFont")
            .track_focus(&self.root)
            .capture_key_down(c.listener(|b, e, w, c| b.key(e, w, c)))
            .child(if self.page == Page::Onboarding {
                self.onboarding_top(compact, c)
            } else {
                self.top(compact, c)
            });
        if let Some(e) = &self.status
            && !matches!(self.page, Page::Settings | Page::Onboarding)
        {
            root = root.child(txt(e.clone(), 12., AMBER).px(px(18.)));
        }
        root.child(center.mx(px(12.))).child(
            row()
                .h(px(29.))
                .px(px(18.))
                .child(dot(MUTED))
                .child(txt(
                    format!(
                        "CPU {:.0}%   ·   RAM {:.1} / {:.1} GiB",
                        self.data.cpu,
                        self.data.memory as f64 / 1073741824.,
                        self.data.total as f64 / 1073741824.
                    ),
                    11.,
                    MUTED,
                ))
                .child(div().flex_1())
                .child(txt(
                    format!("{}개 세션", self.data.sessions.len()),
                    11.,
                    SUB,
                )),
        )
    }
}
fn panel() -> Div {
    col()
        .bg(rgb(SURFACE))
        .border_1()
        .border_color(rgb(LINE))
        .rounded(px(8.))
        .overflow_hidden()
}
struct Desktop {
    feed: Entity<Feed>,
    board: Option<(AnyWindowHandle, Entity<Board>)>,
}

impl Global for Desktop {}

enum Route {
    Monitor,
    #[cfg(target_os = "macos")]
    Settings,
    #[cfg(target_os = "macos")]
    Session(Key),
}

impl Route {
    fn apply(self, board: &mut Board) {
        board.go(Page::Monitor);
        match self {
            Self::Monitor => {}
            #[cfg(target_os = "macos")]
            Self::Settings => board.open_settings(SettingsSection::General),
            #[cfg(target_os = "macos")]
            Self::Session(key) => {
                if board
                    .data
                    .sessions
                    .iter()
                    .any(|s| s.source == key.0 && s.id == key.1)
                {
                    board.select(key);
                } else {
                    board.notice = "세션을 더 이상 관측할 수 없습니다.".into();
                }
            }
        }
    }
}

fn open_board(c: &mut App, route: Option<Route>) {
    let desktop = c.global::<Desktop>();
    if let Some((window, board)) = desktop.board.clone() {
        let mut route = route;
        let opened = window.update(c, |_, w, c| {
            if let Some(route) = route.take() {
                board.update(c, |board, c| {
                    route.apply(board);
                    board.root.focus(w, c);
                    c.notify();
                });
            }
            w.activate_window();
        });
        if opened.is_ok() {
            c.activate(true);
            return;
        }
        open_new_board(c, route);
    } else {
        open_new_board(c, route);
    }
}

fn open_new_board(c: &mut App, route: Option<Route>) {
    let feed = c.global::<Desktop>().feed.clone();
    let dimensions = size(px(1440.), px(900.));
    #[cfg(all(target_os = "macos", feature = "visual-tests"))]
    let dimensions = if std::env::var_os("AITM_QA_CAPTURE").is_some()
        && std::env::var("AITM_AUTO_DISCOVERY").as_deref() == Ok("0")
        && std::env::var("AITM_QA_WINDOW").as_deref() == Ok("compact")
    {
        size(px(820.), px(540.))
    } else {
        dimensions
    };
    let bounds = Bounds::centered(None, dimensions, c);
    let board = gpui::open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(820.), px(540.))),
            titlebar: Some(TitlebarOptions {
                title: Some("AITM".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        c,
        |w, c| {
            c.new(|c| {
                let mut board = Board::new(w, c, &feed);
                if let Some(route) = route {
                    route.apply(&mut board);
                }
                board
            })
        },
    )
    .expect("AITM window");
    c.global_mut::<Desktop>().board = Some(board);
    c.activate(true);
}

fn main() {
    let application = gpui::application().with_assets(gpui::assets::AllAssets);
    application.on_reopen(|c| {
        if c.has_global::<Desktop>() {
            open_board(c, None);
        }
    });
    application.run(|c| {
        gpui::init(c);
        Theme::change(ThemeMode::Dark, None, c);
        let theme = Theme::global_mut(c);
        theme.colors.background = rgb(SURFACE).into();
        theme.colors.foreground = rgb(TEXT).into();
        theme.colors.border = rgb(LINE).into();
        theme.colors.input = rgb(CONTROL_BORDER).into();
        theme.colors.muted = rgb(RAISED).into();
        theme.colors.muted_foreground = rgb(MUTED).into();
        theme.colors.primary = rgb(ACCENT).into();
        theme.colors.primary_foreground = rgb(BG).into();
        theme.colors.ring = rgb(ACCENT).into();
        theme.colors.selection = rgb(SELECTED).into();
        c.set_window_appearance(Some(WindowAppearance::Dark));
        let feed = c.new(|_| Feed::new());
        c.set_global(Desktop {
            feed: feed.clone(),
            board: None,
        });
        #[cfg(target_os = "macos")]
        top_bar::refresh(feed.read(c));
        #[cfg(target_os = "macos")]
        c.on_app_quit(|_| async {
            attention::stop();
            top_bar::stop();
        })
        .detach();
        #[cfg(target_os = "macos")]
        attention::start();
        c.on_window_closed(|c, _| {
            if c.windows().is_empty() {
                c.global_mut::<Desktop>().board = None;
                #[cfg(target_os = "macos")]
                if top_bar::mode().enabled() || attention::registered() {
                    return;
                }
                c.quit();
            }
        })
        .detach();
        feed::subscribe(c, feed);
        open_board(
            c,
            if onboarding::should_show_on_launch() {
                None
            } else {
                Some(Route::Monitor)
            },
        );
    });
}
