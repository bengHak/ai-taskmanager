#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
extern crate gpui_kit as gpui;
#[cfg(all(target_os = "macos", feature = "visual-tests"))]
use gpui_macos as _;
mod collector;
mod connections;
mod detail;
mod graph;
mod local;
mod monitor;
mod motion;
mod performance;
mod settings;
mod style;

use aitm::{
    Phase, Resource, Run, Session, Snapshot,
    ipc::{Request, send},
};
use gpui::component::{
    Sizable, Theme, ThemeMode,
    input::{Input, InputEvent, InputState},
};
use gpui::{prelude::*, *};
use settings::SettingsSection;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use style::*;
type Key = (String, String);
#[derive(Copy, Clone, PartialEq, Eq)]
enum Page {
    Monitor,
    Flow,
    Performance,
    Settings,
    History,
}
impl Page {
    fn name(self) -> &'static str {
        match self {
            Self::Monitor => "모니터",
            Self::Flow => "실행 흐름",
            Self::Performance => "성능",
            Self::Settings => "설정",
            Self::History => "기록",
        }
    }
}
struct Board {
    data: Snapshot,
    status: Option<String>,
    received: Option<i64>,
    page: Page,
    back: (Page, bool),
    selected: Option<Key>,
    detail: bool,
    search: Entity<InputState>,
    rename: Entity<InputState>,
    extension: Entity<InputState>,
    editing: bool,
    root: FocusHandle,
    row_focus: BTreeMap<Key, FocusHandle>,
    board_scroll: ScrollHandle,
    groups: [bool; 5],
    collapsed: BTreeSet<usize>,
    source: Option<String>,
    display: bool,
    timeline: bool,
    span: i64,
    end: Option<i64>,
    camera: motion::TimeCamera,
    frame: Instant,
    reduced: bool,
    tab: usize,
    pinned: Option<(String, String)>,
    hovered: Option<(String, String)>,
    expanded: BTreeSet<String>,
    resource: Option<String>,
    settings_section: SettingsSection,
    connection_source: Option<String>,
    setup: Option<connections::SetupFiles>,
    notice: String,
    fallback: bool,
    chrome_prompt: Option<detail::ChromePrompt>,
    _watch: Vec<Subscription>,
}
impl Board {
    fn new(w: &mut Window, c: &mut Context<Self>) -> Self {
        let search = c.new(|c| {
            InputState::new(w, c).placeholder(if cfg!(target_os = "macos") {
                "세션 검색    ⌘K"
            } else {
                "세션 검색    Ctrl+K"
            })
        });
        let rename = c.new(|c| InputState::new(w, c).placeholder("세션 이름"));
        let extension = c.new(|c| InputState::new(w, c).placeholder("Chrome 확장 ID (32자)"));
        let watches = vec![
            c.subscribe(&search, |b, _, e: &InputEvent, c| {
                if matches!(e, InputEvent::Change) {
                    b.detail = false;
                    if b.page != Page::History {
                        b.page = Page::Monitor;
                    }
                    b.board_scroll.scroll_to_top_of_item(0);
                    c.notify();
                }
            }),
            c.subscribe_in(&rename, w, |b, _, e: &InputEvent, w, c| {
                if matches!(e, InputEvent::PressEnter { .. }) {
                    b.save_title(w, c);
                }
            }),
            c.subscribe(&extension, |_, _, _: &InputEvent, c| c.notify()),
        ];
        let window = w.window_handle();
        #[cfg(all(target_os = "macos", feature = "visual-tests"))]
        let capture_dir = std::env::var_os("AITM_QA_CAPTURE")
            .filter(|_| {
                std::env::var_os("AITM_AUTO_DISCOVERY").as_deref()
                    == Some(std::ffi::OsStr::new("0"))
            })
            .and_then(|_| std::env::var_os("AITM_HOME"))
            .map(std::path::PathBuf::from);
        let rx = collector::subscribe();
        c.spawn(async move |this, c| {
            loop {
                c.background_executor()
                    .timer(Duration::from_millis(150))
                    .await;
                let Ok(update) = rx.try_recv() else {
                    if this.upgrade().is_none() {
                        break;
                    }
                    continue;
                };
                let mut attention = false;
                if this
                    .update(c, |b, c| {
                        match update {
                            Ok(data) => {
                                attention = b.status.is_none()
                                    && data.sessions.iter().any(|next| {
                                        let previous =
                                            b.data.sessions.iter().find(|s| {
                                                s.source == next.source && s.id == next.id
                                            });
                                        next.results.iter().any(|(id, ack)| {
                                            !*ack
                                                && previous
                                                    .is_none_or(|s| !s.results.contains_key(id))
                                        })
                                    });
                                b.data.merge(data);
                                b.received = Some(now());
                                b.status = None;
                            }
                            Err(e) => b.status = Some(e),
                        }
                        c.notify();
                    })
                    .is_err()
                {
                    break;
                }
                // AppKit suspends the display link when another window covers the
                // board. Keep the accessibility tree current for background clients.
                let _ = window.update(c, |_, w, c| {
                    if attention {
                        w.request_attention();
                    }
                    #[cfg(all(target_os = "macos", feature = "visual-tests"))]
                    if let Some(dir) = &capture_dir
                        && std::fs::remove_file(dir.join("capture.request")).is_ok()
                    {
                        w.refresh();
                        w.draw(c).clear(c);
                        if let Ok(img) = w.render_to_image() {
                            let tmp = dir.join("capture.tmp.png");
                            if img.save(&tmp).is_ok() {
                                let _ = std::fs::rename(tmp, dir.join("capture.png"));
                            }
                        }
                        return;
                    }
                    if !w.is_visible() && w.is_a11y_active() {
                        w.refresh();
                        w.draw(c).clear(c);
                    }
                });
            }
        })
        .detach();
        let root = c.focus_handle();
        root.focus(w, c);
        Self {
            data: Snapshot::default(),
            status: Some("수집기 연결 중".into()),
            received: None,
            page: Page::Monitor,
            back: (Page::Monitor, false),
            selected: None,
            detail: false,
            search,
            rename,
            extension,
            editing: false,
            root,
            row_focus: BTreeMap::new(),
            board_scroll: ScrollHandle::new(),
            groups: [false; 5],
            collapsed: BTreeSet::new(),
            source: None,
            display: false,
            timeline: true,
            span: 900000,
            end: None,
            camera: Default::default(),
            frame: Instant::now(),
            reduced: std::env::var_os("AITM_REDUCED_MOTION").is_some()
                || aitm::ipc::dir().is_ok_and(|d| d.join("reduce-motion").is_file()),
            tab: 1,
            pinned: None,
            hovered: None,
            expanded: BTreeSet::new(),
            resource: None,
            settings_section: SettingsSection::General,
            connection_source: None,
            setup: connections::SetupFiles::locate(),
            notice: String::new(),
            fallback: false,
            chrome_prompt: None,
            _watch: watches,
        }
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
        self.tab = if self.chosen().is_some_and(|s| s.runs.is_empty()) {
            0
        } else {
            1
        };
        self.pinned = None;
        self.hovered = None;
    }
    fn leave(&mut self) {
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
    fn ack(&mut self, s: &Session, id: String, value: bool) {
        if self.cmd(
            Request::Ack {
                source: s.source.clone(),
                session: s.id.clone(),
                result: id.clone(),
                value,
            },
            if value {
                "결과를 확인했습니다."
            } else {
                "미확인으로 되돌렸습니다."
            },
        ) && let Some(s) = self
            .data
            .sessions
            .iter_mut()
            .find(|a| a.id == s.id && a.source == s.source)
        {
            s.results.insert(id, value);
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
        if !matches!(self.page, Page::Monitor | Page::History) {
            self.go(Page::Monitor);
        }
        if f32::from(w.viewport_size().width) < 1020. {
            self.detail = false;
        }
        self.search.update(c, |s, c| s.focus(w, c));
    }
    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, c: &mut Context<Self>) {
        let k = &e.keystroke;
        let key = k.key.as_str();
        let search = self.search.focus_handle(c).is_focused(w);
        if (k.modifiers.platform || k.modifiers.control) && key == "k" {
            self.focus_search(w, c);
        } else if key == "escape" {
            if search {
                self.root.focus(w, c);
            } else {
                self.leave();
            }
        } else if self.editing || self.extension.focus_handle(c).is_focused(w) {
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
                    0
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
        } else if !search && self.page == Page::Monitor && matches!(key, "n" | "+" | "=" | "-") {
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
            .h(px(52.))
            .px(px(16.))
            .gap(px(6.))
            .flex_none()
            .child(glyph("activity", GREEN, 20.))
            .child(
                txt("AITM", 17., TEXT)
                    .font_weight(FontWeight::BOLD)
                    .mr(px(if compact { 5. } else { 15. })),
            );
        for (page, name) in [
            (Page::Monitor, "panels-top-left"),
            (Page::Performance, "chart-no-axes-combined"),
            (Page::History, "clock-3"),
            (Page::Settings, "settings"),
        ] {
            let active = self.page == page || (self.page == Page::Flow && self.back.0 == page);
            bar = bar.child(
                control(page.name(), page.name(), active, c, move |b, _, _| {
                    b.go(page)
                })
                .px(px(9.))
                .child(glyph(name, if active { TEXT } else { MUTED }, 14.))
                .child(page.name()),
            );
        }
        bar.child(div().flex_1())
            .child(
                div().w(px(if compact { 148. } else { 225. })).child(
                    Input::new(&self.search)
                        .small()
                        .aria_label("세션 검색")
                        .cleanable(true),
                ),
            )
            .child(
                row()
                    .ml(px(8.))
                    .child(dot(if self.status.is_none() { GREEN } else { AMBER }))
                    .child(txt(
                        if self.status.is_none() {
                            "로컬 연결 정상"
                        } else {
                            "수집기 연결 대기"
                        },
                        12.,
                        SUB,
                    )),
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
                Page::Monitor => self.monitor(compact, w, c),
                Page::Flow => self.flow_page(c),
                Page::History => self.history(c),
                Page::Performance => self.performance(compact, c),
                Page::Settings => self.settings(compact, c),
            };
            center = center.child(content);
        }
        if self.detail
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
            .child(self.top(compact, c));
        if let Some(e) = &self.status {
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
        .rounded(px(14.))
        .overflow_hidden()
}
fn main() {
    gpui::application()
        .with_assets(gpui::assets::AllAssets)
        .run(|c| {
            gpui::init(c);
            Theme::change(ThemeMode::Dark, None, c);
            c.set_window_appearance(Some(WindowAppearance::Dark));
            c.on_window_closed(|c, _| {
                if c.windows().is_empty() {
                    c.quit();
                }
            })
            .detach();
            let bounds = Bounds::centered(None, size(px(1440.), px(900.)), c);
            gpui::open_window(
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
                |w, c| c.new(|c| Board::new(w, c)),
            )
            .expect("AITM window");
            c.activate(true);
        });
}
