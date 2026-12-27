#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
extern crate gpui_kit as gpui;
#[cfg(all(target_os = "macos", feature = "visual-tests"))]
use gpui_macos as _;
#[cfg(target_os = "macos")]
mod attention;
mod bots;
mod charts;
mod collector;
mod connections;
mod conversation;
mod detail;
mod doctor;
mod explorer;
mod feed;
mod i18n;
mod local;
mod monitor;
mod motion;
mod onboarding;
mod performance;
#[cfg(target_os = "macos")]
mod permission;
mod provider_icon;
mod settings;
mod style;
mod summary;
mod tool_calls;
#[cfg(target_os = "macos")]
mod top_bar;
mod update;
mod usage;
mod virtual_rows;

use aitm::{
    Phase, Resource, Session, Snapshot,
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
    Performance,
    Usage,
    ToolCalls,
    Settings,
    History,
}
impl Page {
    fn name(self) -> &'static str {
        self.name_for(locale())
    }

    fn name_for(self, loc: Locale) -> &'static str {
        tr_for(
            loc,
            match self {
                Self::Onboarding => Msg::NavOnboarding,
                Self::Monitor => Msg::NavMonitor,
                Self::Performance => Msg::NavPerformance,
                Self::Usage => Msg::NavUsage,
                Self::ToolCalls => Msg::NavToolCalls,
                Self::Settings => Msg::NavSettings,
                Self::History => Msg::NavHistory,
            },
        )
    }
}
struct Board {
    bots: bots::View,
    data: Rc<feed::FeedSnapshot>,
    prompts: Rc<feed::PromptMap>,
    tool_calls_revision: Option<u64>,
    reconciled_sessions_rev: u64,
    status: Option<String>,
    received: Option<i64>,
    link: feed::Link,
    page: Page,
    selected: Option<Key>,
    detail: bool,
    detail_expanded: bool,
    detail_messages: bool,
    chat: conversation::State,
    inspected_step: Option<detail::StepId>,
    search: Entity<InputState>,
    usage_search: Entity<InputState>,
    tool_calls_search: Entity<InputState>,
    session_tool_calls_search: Entity<InputState>,
    usage: usage::View,
    tool_calls: tool_calls::View,
    rename: Entity<InputState>,
    extension: Entity<InputState>,
    editing: bool,
    root: FocusHandle,
    row_focus: BTreeMap<Key, FocusHandle>,
    filter_focus: [FocusHandle; 4],
    inspector_scroll: ScrollHandle,
    reading: BTreeMap<Key, detail::Reading>,
    visit: Option<monitor::Visit>,
    restored_query: Option<String>,
    group_filters: monitor::MonitorGroupFilters,
    collapsed_projects: BTreeSet<String>,
    range_menu: bool,
    timeline_scroll: [ScrollHandle; 8],
    filtered_scroll: ScrollHandle,
    collapsed_parents: BTreeSet<Key>,
    source: Option<String>,
    model: Option<String>,
    inspector_split: usage::split::Split,
    display: bool,
    show_prompts: bool,
    #[cfg(target_os = "macos")]
    permissions: permission::State,
    summaries: summary::State,
    show_tool_targets: bool,
    span: i64,
    end: Option<i64>,
    camera: motion::TimeCamera,
    frame: Instant,
    reduced: bool,
    show_all_events: bool,
    event_limit: usize,
    history_filter: Option<detail::HistoryFilter>,
    history: detail::History,
    expanded: BTreeSet<String>,
    resource: Option<String>,
    perf_running_only: bool,
    settings_section: SettingsSection,
    observation_search: Entity<InputState>,
    connection_source: Option<String>,
    doctor: doctor::Doctor,
    setup: Option<connections::SetupFiles>,
    host_review: Option<(uuid::Uuid, aitm::setup::ChromeHostStatus)>,
    chrome_host: aitm::setup::ChromeHostStatus,
    chrome_check: connections::ChromeCheck,
    onboarding: onboarding::State,
    notice: String,
    result_undo: monitor::ResultBatch,
    result_batch_error: bool,
    collector_notice_active: bool,
    short_search: bool,
    return_generation: u64,
    return_notice: Option<(Key, String)>,
    fallback: bool,
    rescanning: bool,
    browser_syncing: Option<Key>,
    chrome_prompt: Option<detail::ChromePrompt>,
    update_status: update::Status,
    auto_update_check: bool,
    dismissed_update_version: Option<String>,
    #[cfg(target_os = "macos")]
    terminal_origins: BTreeMap<aitm::ProcessKey, Option<String>>,
    _watch: Vec<Subscription>,
}
impl Board {
    fn new(
        w: &mut Window,
        c: &mut Context<Self>,
        feed: &Entity<Feed>,
        updater: &Entity<update::Updater>,
    ) -> Self {
        let search = c.new(|c| InputState::new(w, c).placeholder(tr(Msg::NavSearchSessions)));
        let rename =
            c.new(|c| InputState::new(w, c).placeholder(tr(Msg::MainPlaceholderSessionName)));
        let usage_search = c.new(|c| InputState::new(w, c).placeholder(tr(Msg::NavSearchUsage)));
        let tool_calls_search =
            c.new(|c| InputState::new(w, c).placeholder(tr(Msg::NavSearchToolCalls)));
        let session_tool_calls_search =
            c.new(|c| InputState::new(w, c).placeholder(tr(Msg::MainPlaceholderFilterToolTarget)));
        let extension =
            c.new(|c| InputState::new(w, c).placeholder(tr(Msg::MainPlaceholderChromeExtId)));
        let observation_search =
            c.new(|c| InputState::new(w, c).placeholder(tr(Msg::ConnectionsSearchSources)));
        let watches = vec![
            c.on_focus_lost(w, |b, w, c| {
                // Drilling into a command or scrolling a focused row out of
                // the viewport removes its key dispatch path. Restore only
                // the surviving board ancestor, never a still-focused input.
                if b.page == Page::ToolCalls
                    && w.focus_lost_restore_target(c).as_ref() == Some(&b.root)
                {
                    b.root.focus(w, c);
                }
            }),
            c.observe_window_activation(w, |b, w, c| {
                if !w.is_window_active() && (b.usage.cancel_resize() | b.inspector_split.cancel()) {
                    c.notify();
                }
            }),
            c.observe_in(feed, w, |b, feed, w, c| {
                let feed = feed.read(c);
                let reconnected = b.status.is_some() && feed.status.is_none();
                let changed = b.data.sessions_rev != feed.data.sessions_rev;
                let anchor = changed.then(|| b.explorer_anchor(c)).flatten();
                let prior = if changed && b.page == Page::Monitor && !b.bots.active {
                    b.selected
                        .as_ref()
                        .filter(|k| feed.data.get_session(&k.0, &k.1).is_none())
                        .and_then(|k| b.visible_keys(c).iter().position(|id| id == k))
                } else {
                    None
                };
                b.data = feed.data.clone();
                b.prompts = feed.prompts.clone();
                b.tool_calls_revision = feed.tool_calls_revision;
                b.status = feed.status.clone();
                b.received = feed.received;
                b.link = feed.link;
                if changed {
                    b.sync_bot_models(c);
                    b.reading
                        .retain(|(src, id), _| b.data.get_session(src, id).is_some());
                    if let Some(anchor) = anchor {
                        b.restore_anchor(anchor, w, c);
                    }
                }
                if b.page == Page::Monitor && b.selected.is_some() && b.chosen().is_none() {
                    b.selected = None;
                    b.detail = false;
                    b.bots.project_detail = None;
                    b.chat.clear();
                    if !b.restore_visit(w, c)
                        && let Some(i) = prior
                    {
                        let keys = b.visible_keys(c);
                        b.selected = keys.get(i.min(keys.len().saturating_sub(1))).cloned();
                        b.sync_selected_row(w, c);
                    }
                    b.notice = tr(Msg::MainNoticeSessionNoLongerObserved).into();
                }
                #[cfg(target_os = "macos")]
                b.project_permissions();
                if b.status.is_some() {
                    b.summaries.disconnect();
                } else {
                    b.summaries.retain(&b.data, locale());
                }
                if reconnected {
                    b.tool_calls.on_collector_reconnected();
                    b.usage.on_collector_reconnected();
                    if b.page == Page::Settings
                        && b.settings_section == SettingsSection::Observation
                        && !b.doctor.in_review()
                    {
                        b.check_doctor(c);
                    }
                }
                if reconnected && b.collector_notice_active {
                    b.collector_notice_active = false;
                    b.notice = tr(Msg::MainNoticeReconnected).into();
                }
                c.notify();
            }),
            c.observe_in(updater, w, |b, updater, _, c| {
                b.update_status = updater.read(c).status.clone();
                c.notify();
            }),
            c.subscribe(&search, |b, _, e: &InputEvent, c| {
                if matches!(e, InputEvent::Change) {
                    if b.restored_query
                        .take()
                        .is_some_and(|query| query == b.search.read(c).value().as_str())
                    {
                        return;
                    }
                    b.visit = None;
                    b.clear_return_notice();
                    b.detail = false;
                    if !matches!(b.page, Page::History | Page::Performance) {
                        b.page = Page::Monitor;
                    }
                    if b.bots.active {
                        b.bots.project_detail = None;
                        b.refresh_bot_filter(c);
                    } else if !b.search.read(c).value().is_empty() {
                        b.monitor_scroll(c).scroll_to_top_of_item(0);
                    }
                    c.notify();
                }
            }),
            c.subscribe(&usage_search, |b, input, e: &InputEvent, c| {
                if matches!(e, InputEvent::Change) {
                    b.usage_search_changed(input.read(c).value().to_string());
                    c.notify();
                }
            }),
            c.subscribe(&tool_calls_search, |b, _, e: &InputEvent, c| {
                if matches!(e, InputEvent::Change) {
                    b.tool_calls.search_changed(false);
                    c.notify();
                }
            }),
            c.subscribe(&session_tool_calls_search, |b, _, e: &InputEvent, c| {
                if matches!(e, InputEvent::Change) {
                    b.tool_calls.search_changed(true);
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
        Self::start_summary_queue(c);
        Self::start_conversation_timer(c);
        #[cfg(target_os = "macos")]
        Self::start_permission_queue(c);
        root.focus(w, c);
        let feed = feed.read(c);
        let update_status = updater.read(c).status.clone();
        let initial_page = if onboarding::should_show_on_launch() {
            Page::Onboarding
        } else {
            Page::Monitor
        };
        Self {
            bots: bots::View::default(),
            data: feed.data.clone(),
            prompts: feed.prompts.clone(),
            tool_calls_revision: feed.tool_calls_revision,
            reconciled_sessions_rev: 0,
            status: feed.status.clone(),
            received: feed.received,
            link: feed.link,
            page: initial_page,
            selected: None,
            detail: false,
            detail_expanded: false,
            detail_messages: false,
            chat: conversation::State::load(),
            inspected_step: None,
            search,
            usage_search,
            tool_calls_search,
            session_tool_calls_search,
            usage: usage::View::default(),
            tool_calls: tool_calls::View::default(),
            rename,
            extension,
            editing: false,
            root,
            row_focus: BTreeMap::new(),
            filter_focus: std::array::from_fn(|_| c.focus_handle().tab_stop(true)),
            inspector_scroll: ScrollHandle::new(),
            reading: Default::default(),
            visit: None,
            restored_query: None,
            group_filters: monitor::MonitorGroupFilters::default(),
            collapsed_projects: BTreeSet::new(),
            range_menu: false,
            timeline_scroll: Default::default(),
            filtered_scroll: ScrollHandle::new(),
            collapsed_parents: BTreeSet::new(),
            source: None,
            model: None,
            inspector_split: usage::split::Split::inspector(),
            display: false,
            show_prompts: settings::prompts_enabled(),
            #[cfg(target_os = "macos")]
            permissions: permission::State::load(),
            summaries: summary::State::load(),
            show_tool_targets: settings::tool_targets_enabled(),
            span: 900000,
            end: None,
            camera: Default::default(),
            frame: Instant::now(),
            reduced: std::env::var_os("AITM_REDUCED_MOTION").is_some()
                || aitm::ipc::dir().is_ok_and(|d| d.join("reduce-motion").is_file()),
            show_all_events: false,
            event_limit: detail::EVENT_PAGE_SIZE,
            history_filter: None,
            history: Default::default(),
            expanded: BTreeSet::new(),
            resource: None,
            perf_running_only: performance::DEFAULT_RUNNING_ONLY,
            settings_section: SettingsSection::General,
            observation_search,
            connection_source: None,
            doctor: Default::default(),
            setup: connections::SetupFiles::locate(),
            host_review: None,
            chrome_host: aitm::setup::chrome_host_status(),
            chrome_check: connections::ChromeCheck::default(),
            onboarding: onboarding::State::new(),
            notice: String::new(),
            result_undo: Vec::new(),
            result_batch_error: false,
            collector_notice_active: false,
            short_search: false,
            return_generation: 0,
            return_notice: None,
            fallback: false,
            rescanning: false,
            browser_syncing: None,
            chrome_prompt: None,
            update_status,
            auto_update_check: update::auto_update_check_enabled(),
            dismissed_update_version: update::load_dismissed_banner_version(),
            #[cfg(target_os = "macos")]
            terminal_origins: BTreeMap::new(),
            _watch: watches,
        }
    }
    #[cfg(target_os = "macos")]
    fn ensure_terminal_origin(&mut self, c: &mut Context<Self>) {
        let Some(process) = self.chosen().and_then(Self::terminal_target) else {
            return;
        };
        if self.terminal_origins.contains_key(&process) {
            return;
        }
        // Keep the cache bounded so long-lived desktop runs don't grow unbounded.
        if self.terminal_origins.len() >= 128 {
            self.terminal_origins.clear();
        }
        self.terminal_origins.insert(process, None);
        c.spawn(async move |this, c| {
            let label = c
                .background_executor()
                .spawn(async move { aitm::process::terminal::describe(process) })
                .await;
            let _ = this.update(c, |b, c| {
                if let Some(slot) = b.terminal_origins.get_mut(&process) {
                    *slot = label;
                    c.notify();
                }
            });
        })
        .detach();
    }
    fn origin_badge(&self, s: &Session) -> Option<(&'static str, u32, String)> {
        if let Some(browser) = verified_browser_origin(s) {
            return Some(("globe", BLUE, browser));
        }
        #[cfg(target_os = "macos")]
        if let Some(process) = Self::terminal_target(s) {
            let label = self
                .terminal_origins
                .get(&process)
                .and_then(|v| v.clone())
                .unwrap_or_else(|| {
                    let pid = process.pid.to_string();
                    fmt(Msg::MainOriginTerminalPid, &[("pid", &pid)])
                });
            return Some(("terminal", ACCENT, label));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = self;
        None
    }
    fn check_for_updates(&mut self, c: &mut Context<Self>) {
        let updater = c.global::<Desktop>().updater.clone();
        update::Updater::check_now(updater, c);
    }
    fn start_self_update(&mut self, c: &mut Context<Self>) {
        if let Some(installable) = self.update_status.installable_update()
            && update::is_version_dismissed(
                &installable.tag_name,
                self.dismissed_update_version.as_deref(),
            )
        {
            self.dismissed_update_version = None;
            let _ = update::save_dismissed_banner_version(None);
        }
        let updater = c.global::<Desktop>().updater.clone();
        update::Updater::install_now(updater, c);
    }
    fn dismiss_update_banner(&mut self, tag_name: String) {
        self.dismissed_update_version = Some(tag_name.clone());
        let _ = update::save_dismissed_banner_version(Some(&tag_name));
    }
    fn home_update_banner(&self, compact: bool, c: &Context<Self>) -> Option<Div> {
        let model = update::home_banner_model(
            &self.update_status,
            self.dismissed_update_version.as_deref(),
        )?;
        let (accent, border) = match model.tone {
            update::BannerTone::Accent => (ACCENT, CONTROL_BORDER),
            update::BannerTone::Progress => (BLUE, CONTROL_BORDER),
            update::BannerTone::Success => (GREEN, GREEN),
            update::BannerTone::Warning => (AMBER, AMBER),
        };
        let headline_color = if model.tone == update::BannerTone::Warning {
            AMBER
        } else {
            TEXT
        };
        let has_detail = model.detail.is_some();
        let mut content = row().flex_1().min_w_0().gap(px(8.)).child(
            txt(model.headline, 12., headline_color)
                .font_weight(FontWeight::SEMIBOLD)
                .when(!has_detail, |label| {
                    label.flex_shrink_1().min_w_0().truncate()
                }),
        );
        if let Some(pct) = model.progress_pct {
            let ratio = (f32::from(pct) / 100.0).clamp(0.02, 1.0);
            content = content.child(
                div()
                    .w(px(if compact { 72. } else { 116. }))
                    .h(px(5.))
                    .flex_none()
                    .rounded_full()
                    .bg(rgb(BG))
                    .overflow_hidden()
                    .child(div().h_full().w(relative(ratio)).bg(rgb(ACCENT))),
            );
        } else if let Some(detail) = model.detail {
            let tooltip_text = detail.clone();
            content = content.child(
                txt(detail, 12., SUB)
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .id("home-update-banner-detail")
                    .tooltip(tip(tooltip_text)),
            );
        }

        let mut actions = row().flex_none().gap(px(5.));
        if let Some(action) = model.primary_action {
            let cta = update::banner_primary_cta(&action);
            actions = actions.child(match action {
                update::BannerPrimaryAction::Install
                | update::BannerPrimaryAction::InstallToApplications => {
                    button("update-banner-install", cta, true, c, |b, _, c| {
                        b.start_self_update(c)
                    })
                    .h(px(22.))
                    .px(px(8.))
                    .text_size(px(11.5))
                    .border_color(rgb(ACCENT))
                    .bg(wash(ACCENT))
                    .text_color(rgb(TEXT))
                }
                update::BannerPrimaryAction::OpenRelease(url) => {
                    button("update-banner-release", cta, true, c, move |b, _, _| {
                        b.open_release_page(url.clone())
                    })
                    .h(px(22.))
                    .px(px(8.))
                    .text_size(px(11.5))
                    .border_color(rgb(ACCENT))
                    .bg(wash(ACCENT))
                    .text_color(rgb(TEXT))
                }
            });
        }
        actions = actions.child(
            control(
                "update-banner-details",
                tr(Msg::MainBannerViewUpdateDetails),
                false,
                c,
                |b, _, _| b.open_settings(SettingsSection::General),
            )
            .h(px(22.))
            .px(px(8.))
            .text_size(px(11.5))
            .child(tr(Msg::CommonDetailsMore)),
        );
        if model.can_dismiss {
            let dismiss_tag = model.tag_name;
            actions = actions.child(
                control(
                    "update-banner-dismiss",
                    tr(Msg::MainBannerDismissUpdate),
                    false,
                    c,
                    move |b, _, _| b.dismiss_update_banner(dismiss_tag.clone()),
                )
                .h(px(22.))
                .px(px(8.))
                .text_size(px(11.5))
                .child(tr(Msg::CommonDismiss)),
            );
        }

        Some(
            row()
                .h(px(32.))
                .flex_none()
                .mx(px(12.))
                .mb(px(2.))
                .px(px(10.))
                .gap(px(7.))
                .rounded(px(7.))
                .bg(rgb(RAISED))
                .border_1()
                .border_color(rgb(border))
                .child(
                    div()
                        .w(px(3.))
                        .h(px(14.))
                        .flex_none()
                        .rounded_full()
                        .bg(rgb(accent)),
                )
                .child(glyph(model.icon, accent, 13.))
                .child(content)
                .child(actions),
        )
    }
    fn open_release_page(&mut self, url: String) {
        let validated = update::configured_api_endpoint()
            .ok()
            .and_then(|(_, policy)| policy.validate_release_page_url(&url))
            .unwrap_or_else(|| update::RELEASES_FALLBACK_URL.to_owned());
        self.open_release_url(&validated);
    }
    fn open_release_url(&mut self, url: &str) {
        match open::that(url) {
            Ok(()) => self.notice = tr(Msg::MainNoticeOpenedReleasePage).into(),
            Err(err) => {
                let err_s = err.to_string();
                self.notice = fmt(Msg::MainNoticeOpenReleaseFailed, &[("err", &err_s)]);
            }
        }
    }
    fn set_auto_update_check(&mut self, on: bool) {
        match update::save_auto_update_check(on) {
            Ok(()) => {
                self.auto_update_check = on;
                self.notice.clear();
            }
            Err(err) => {
                let err_s = err.to_string();
                self.notice = fmt(Msg::MainNoticeSaveAutoUpdateFailed, &[("err", &err_s)]);
            }
        }
    }
    fn refresh_localized_placeholders(&mut self, w: &mut Window, c: &mut Context<Self>) {
        let placeholder = |full| {
            tr(if self.short_search {
                Msg::ToolCallsSearch
            } else {
                full
            })
        };
        self.search.update(c, |input, c| {
            input.set_placeholder(placeholder(Msg::NavSearchSessions), w, c);
        });
        self.rename.update(c, |input, c| {
            input.set_placeholder(tr(Msg::MainPlaceholderSessionName), w, c);
        });
        self.usage_search.update(c, |input, c| {
            input.set_placeholder(placeholder(Msg::NavSearchUsage), w, c);
        });
        self.tool_calls_search.update(c, |input, c| {
            input.set_placeholder(placeholder(Msg::NavSearchToolCalls), w, c);
        });
        self.session_tool_calls_search.update(c, |input, c| {
            input.set_placeholder(tr(Msg::MainPlaceholderFilterToolTarget), w, c);
        });
        self.extension.update(c, |input, c| {
            input.set_placeholder(tr(Msg::MainPlaceholderChromeExtId), w, c);
        });
        self.observation_search.update(c, |input, c| {
            input.set_placeholder(tr(Msg::ConnectionsSearchSources), w, c);
        });
    }
    fn set_locale_preference(
        &mut self,
        next: LocalePreference,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        match aitm::locale::save_and_apply_preference(next) {
            Ok(_) => {
                self.notice.clear();
                self.collector_notice_active = false;
                self.summaries.retain(&self.data, locale());
                self.refresh_localized_placeholders(w, c);
                #[cfg(target_os = "macos")]
                {
                    if c.has_global::<Desktop>() {
                        let feed = c.global::<Desktop>().feed.clone();
                        top_bar::refresh(feed.read(c));
                    }
                    attention::refresh_locale(c);
                }
                c.notify();
            }
            Err(err) => {
                let err_s = err.to_string();
                self.notice = fmt(Msg::MainNoticeSaveLanguageFailed, &[("err", &err_s)]);
            }
        }
    }
    fn refresh_chrome_host(&mut self) {
        self.chrome_host = aitm::setup::chrome_host_status();
    }
    fn aitm_binary_path(&self) -> Option<std::path::PathBuf> {
        if let Some(files) = &self.setup {
            return Some(files.binary_path().to_path_buf());
        }
        let candidate = std::env::current_exe()
            .ok()?
            .with_file_name(format!("aitm{}", std::env::consts::EXE_SUFFIX));
        candidate.is_file().then_some(candidate)
    }
    fn poll_collector(&self, c: &App) {
        c.global::<Desktop>().collector.poll_now();
    }
    fn restart_collector(&mut self, c: &mut Context<Self>) {
        self.notice = tr(Msg::CommonRestartingCollector).into();
        self.collector_notice_active = true;
        c.global::<Desktop>().collector.restart();
        c.notify();
    }
    fn resume_observation(&mut self, source: String, c: &mut Context<Self>) {
        if self.cmd(
            Request::Observe {
                source: source.clone(),
                enabled: true,
            },
            tr(Msg::ConnectionsNoticeResumed),
        ) {
            self.set_feed_paused(c, &source, false);
            self.notice = format!("{} · {}", display_service_name(&source), self.notice);
            self.poll_collector(c);
        }
    }
    fn rescan_local(&mut self, c: &mut Context<Self>) {
        if self.rescanning {
            return;
        }
        self.rescanning = true;
        self.notice = tr(Msg::MainNoticeRescanningLocal).into();
        c.notify();
        c.spawn(async move |this, c| {
            let result = c
                .background_executor()
                .spawn(async move {
                    send(Request::Rescan)
                        .map(|_| ())
                        .map_err(|e| aitm::ipc::localize_error(&e, locale()))
                })
                .await;
            let _ = this.update(c, |b, c| {
                b.rescanning = false;
                match result {
                    Ok(()) => {
                        b.notice = tr(Msg::MainNoticeRescannedLocal).into();
                        b.poll_collector(c);
                    }
                    Err(err) => {
                        b.notice = fmt(Msg::MainNoticeRescanLocalFailed, &[("err", &err)]);
                    }
                }
                c.notify();
            });
        })
        .detach();
    }
    fn resync_browser(&mut self, key: Key, c: &mut Context<Self>) {
        if self.browser_syncing.is_some() {
            return;
        }
        self.browser_syncing = Some(key.clone());
        self.clear_return_notice();
        self.notice = tr(Msg::MainNoticeRequestingChromeSnapshot).into();
        c.notify();
        let request_key = key.clone();
        c.spawn(async move |this, c| {
            let result = c
                .background_executor()
                .spawn(async move {
                    send(Request::RefreshBrowser {
                        source: request_key.0,
                        session: request_key.1,
                    })
                    .map(|_| ())
                    .map_err(|e| aitm::ipc::localize_error(&e, locale()))
                })
                .await;
            let _ = this.update(c, |b, c| {
                b.browser_syncing = None;
                b.refresh_chrome_host();
                match result {
                    Ok(()) => {
                        b.notice = tr(Msg::MainNoticeRequestedChromeSnapshot).into();
                        b.poll_collector(c);
                    }
                    Err(err) => {
                        b.fallback = true;
                        b.notice = err;
                    }
                }
                c.notify();
            });
        })
        .detach();
    }
    fn reopen_browser(&mut self, key: Key, c: &mut Context<Self>) {
        let Some(session) = self.data.get_session(&key.0, &key.1) else {
            self.notice = tr(Msg::MainNoticeSessionNotFound).into();
            return;
        };
        let Some(url) = aitm::navigation::verified_conversation_url(session) else {
            self.notice = tr(Msg::MainNoticeUnverifiedWebUrl).into();
            return;
        };
        if self.browser_syncing.is_some() {
            return;
        }
        self.browser_syncing = Some(key.clone());
        self.notice = tr(Msg::MainNoticeReopeningChromeChat).into();
        c.notify();
        let request_key = key.clone();
        c.spawn(async move |this, c| {
            let result = c
                .background_executor()
                .spawn(async move {
                    match send(Request::ReopenBrowser {
                        source: request_key.0,
                        session: request_key.1,
                    }) {
                        Ok(_) => Ok(tr(Msg::MainNoticeReopenedChromeChat)),
                        Err(_) => open::that(&url)
                            .map(|_| tr(Msg::MainNoticeOpenedUrlDefaultBrowser))
                            .map_err(|e| {
                                let err_s = e.to_string();
                                fmt(Msg::MainNoticeOpenChatFailed, &[("err", &err_s)])
                            }),
                    }
                })
                .await;
            let _ = this.update(c, |b, c| {
                b.browser_syncing = None;
                match result {
                    Ok(msg) => {
                        b.notice = msg.into();
                        b.poll_collector(c);
                    }
                    Err(err) => {
                        b.notice = err;
                    }
                }
                c.notify();
            });
        })
        .detach();
    }
    fn review_chrome_host(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.refresh_chrome_host();
        if self.chrome_host.extension_id().is_some() && !self.chrome_host.is_ready() {
            self.host_review = Some((uuid::Uuid::new_v4(), self.chrome_host.clone()));
            self.root.focus(w, c);
        }
    }
    fn confirm_chrome_host(&mut self, review: uuid::Uuid) {
        if self
            .host_review
            .as_ref()
            .is_none_or(|(id, _)| *id != review)
        {
            return;
        }
        let Some((_, host)) = self.host_review.take() else {
            return;
        };
        self.refresh_chrome_host();
        if self.chrome_host != host {
            self.notice = tr(Msg::ConnectionsCheckChromeBridge).into();
            return;
        }

        let Some(binary) = self.aitm_binary_path() else {
            self.notice = tr(Msg::MainNoticeBinaryNotFound).into();
            return;
        };
        if let Some(ext_id) = self.chrome_host.extension_id().map(str::to_owned) {
            match aitm::setup::register_chrome_host(&binary, &ext_id) {
                Ok(_) => {
                    self.refresh_chrome_host();
                    self.notice = tr(Msg::MainNoticeChromeBridgeReregistered).into();
                }
                Err(err) => {
                    let err_s = err.to_string();
                    self.notice = fmt(
                        Msg::MainNoticeChromeBridgeReregisterFailed,
                        &[("err", &err_s)],
                    );
                }
            }
        } else {
            self.open_settings(SettingsSection::Connections);
            self.expanded.insert("chrome".into());
            self.notice = tr(Msg::MainNoticeEnterExtId).into();
        }
    }
    fn query(&self, c: &App) -> String {
        self.search.read(c).value().trim().to_lowercase()
    }
    fn chosen(&self) -> Option<&Session> {
        let k = self.selected.as_ref()?;
        self.data.get_session(&k.0, &k.1)
    }
    fn live_permission_label(&self, _session: &Session) -> Option<&'static str> {
        #[cfg(target_os = "macos")]
        if self.has_permission(_session) {
            return Some(tr(Msg::PermissionLive));
        }
        None
    }
    fn chosen_rc(&self) -> Option<Rc<Session>> {
        let k = self.selected.as_ref()?;
        self.data.get_session_rc(&k.0, &k.1)
    }
    fn session_prompt(&self, s: &Session) -> Option<&aitm::prompt::PromptPreview> {
        if !self.show_prompts || self.data.is_paused(&s.source) {
            return None;
        }
        self.prompts.get(&s.source)?.get(&s.id)
    }
    fn clear_return_notice(&mut self) {
        self.return_generation += 1;
        self.return_notice = None;
        self.fallback = false;
    }
    fn open_monitor_session(&mut self, key: Key, w: &mut Window, c: &mut Context<Self>) {
        if self.data.get_session(&key.0, &key.1).is_some() {
            self.ensure_session_visible(&key, w, c);
            self.select(key);
            self.reveal_selected_row(c);
        } else {
            self.notice = tr(Msg::MainNoticeSessionNoLongerObserved).into();
        }
    }
    fn select(&mut self, key: Key) {
        self.bots.active = false;
        self.bots.overview = false;
        self.range_menu = false;
        self.host_review = None;
        self.clear_return_notice();
        if self.page == Page::Usage {
            self.usage.detail = None;
        }
        // Moving the list cursor changes selected before Enter opens the inspector.
        // Use the bound detail key when parking per-session reading state.
        if self.tool_calls.session.key.as_ref() != Some(&key) {
            self.chrome_prompt = None;
            self.remember_detail();
            self.resume_detail(&key);
        }
        if !self.detail {
            self.detail_expanded = false;
        }
        self.selected = Some(key);
        if self.chosen().is_some_and(|s| s.browser_site().is_some()) {
            self.refresh_chrome_host();
        }
        self.detail = true;
        self.editing = false;
        self.notice.clear();
    }
    pub(crate) fn open_session_detail_from_usage(&mut self, key: Key) {
        if self.data.get_session(&key.0, &key.1).is_some() {
            self.usage.detail = None;
            self.select(key);
        }
    }
    fn go(&mut self, page: Page) {
        self.visit = None;
        self.bots.active = false;
        self.bots.overview = false;
        self.host_review = None;
        self.clear_return_notice();
        if self.page == Page::Usage && page != Page::Usage {
            self.usage.session_origin = None;
            self.usage.cancel_resize();
            self.dismiss_usage_dates();
            self.stop_usage_subscriptions();
        }
        self.page = page;
        self.range_menu = false;
        self.detail = false;
        self.display = false;
        self.resource = None;
        self.editing = false;
        self.connection_source = None;
        self.clear_doctor();
        self.notice.clear();
    }
    fn close_detail(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.clear_return_notice();
        self.detail = false;
        self.editing = false;
        if self.restore_visit(w, c) {
            return;
        }
        if self.restore_jump(w, c) {
            return;
        }
        if matches!(self.page, Page::History | Page::ToolCalls | Page::Usage) {
            // The focused row may have been virtualized out of the tree.
            self.root.focus(w, c);
        } else {
            self.sync_selected_row(w, c);
        }
    }
    fn leave(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.page == Page::Onboarding {
            self.skip_onboarding();
            return;
        }
        if self.editing {
            self.editing = false;
            self.notice.clear();
        } else if self.display {
            self.display = false;
            self.notice.clear();
        } else if self.connection_source.is_some() {
            self.back_from_doctor(w, c);
        } else if self.resource.take().is_some() {
            self.notice.clear();
        } else if self.detail {
            self.close_detail(w, c);
        } else {
            self.notice.clear();
        }
    }
    fn cmd(&mut self, request: Request, ok: &str) -> bool {
        self.collector_notice_active = false;
        match send(request) {
            Ok(_) => {
                self.notice = ok.into();
                true
            }
            Err(e) => {
                self.notice = aitm::ipc::localize_error(&e, locale());
                false
            }
        }
    }
    fn edit_feed_session(
        &mut self,
        c: &mut Context<Self>,
        source: &str,
        id: &str,
        edit: impl FnOnce(&mut Session),
    ) {
        let feed = c.global::<Desktop>().feed.clone();
        feed.update(c, |feed, c| {
            feed.data = Rc::new(feed.data.edit_session(source, id, edit));
            self.data = feed.data.clone();
            c.notify();
        });
        #[cfg(target_os = "macos")]
        top_bar::refresh(feed.read(c));
    }

    fn edit_feed_sessions(
        &mut self,
        c: &mut Context<Self>,
        keys: &[Key],
        edit: impl Fn(&mut Session),
    ) {
        let feed = c.global::<Desktop>().feed.clone();
        feed.update(c, |feed, c| {
            feed.data = Rc::new(feed.data.edit_sessions(keys, edit));
            self.data = feed.data.clone();
            c.notify();
        });
        #[cfg(target_os = "macos")]
        top_bar::refresh(feed.read(c));
    }

    fn set_feed_paused(&mut self, c: &mut Context<Self>, source: &str, paused: bool) {
        let feed = c.global::<Desktop>().feed.clone();
        feed.update(c, |feed, c| {
            feed.data = Rc::new(feed.data.set_paused(source, paused));
            self.summaries.retain(&feed.data, locale());
            self.data = feed.data.clone();
            c.notify();
        });
        #[cfg(target_os = "macos")]
        top_bar::refresh(feed.read(c));
    }

    fn ack(&mut self, key: &Key, id: String, value: bool, c: &mut Context<Self>) {
        let name = self
            .data
            .get_session(&key.0, &key.1)
            .map(|s| s.name().to_owned());
        let ok = monitor::result_ack_notice(name.as_deref(), value, 0);
        if self.cmd(
            Request::Ack {
                source: key.0.clone(),
                session: key.1.clone(),
                result: id.clone(),
                value,
            },
            &ok,
        ) {
            if self
                .result_undo
                .iter()
                .any(|(src, sid, ids)| src == &key.0 && sid == &key.1 && ids.contains(&id))
            {
                self.result_undo.clear();
            }
            let mut remaining = 0;
            self.edit_feed_session(c, &key.0, &key.1, |s| {
                s.results.insert(id, value);
                remaining = unread_count(s);
            });
            if value && remaining > 0 {
                self.notice = monitor::result_ack_notice(name.as_deref(), true, remaining);
            }
            if self.selected.as_ref() == Some(key) {
                self.reveal_selected_row(c);
            }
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
                tr(Msg::MainNoticeSavedName),
            ) {
                self.editing = false;
                self.root.focus(w, c);
            }
            c.notify();
        }
    }
    fn available_width(&self, viewport: f32, open: bool) -> f32 {
        if open && viewport >= COMPACT_BREAKPOINT {
            self.inspector_split
                .current()
                .unwrap_or_else(|| board_available_width(viewport, true))
        } else {
            viewport.max(0.)
        }
    }
    fn clear(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.group_filters.clear();
        self.save_grouping();
        self.source = None;
        self.model = None;
        self.search.update(c, |s, c| s.set_value("", w, c));
    }
    fn focus_search(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if !matches!(
            self.page,
            Page::Monitor | Page::History | Page::Usage | Page::ToolCalls | Page::Performance
        ) {
            self.go(Page::Monitor);
        }
        if self.detail_expanded || f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
            self.clear_return_notice();
            self.detail = false;
        }
        if self.bots.active && f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
            self.close_bot_detail();
        }
        self.active_search().update(c, |s, c| s.focus(w, c));
    }
    fn active_search(&self) -> &Entity<InputState> {
        match self.page {
            Page::Usage => &self.usage_search,
            Page::ToolCalls => &self.tool_calls_search,
            _ => &self.search,
        }
    }
    fn key(&mut self, e: &KeyDownEvent, w: &mut Window, c: &mut Context<Self>) {
        let k = &e.keystroke;
        let key = k.key.as_str();
        if !k.modifiers.modified() && self.inspector_split.key(key, w) {
            c.stop_propagation();
            c.notify();
            return;
        }
        if self.page == Page::Monitor
            && !k.modifiers.platform
            && !k.modifiers.control
            && !k.modifiers.alt
            && !self.editing
            && self.host_review.is_none()
        {
            if key == "tab" && !self.search.focus_handle(c).is_focused(w) {
                if k.modifiers.shift {
                    w.focus_prev(c);
                } else {
                    w.focus_next(c);
                }
                c.stop_propagation();
                c.notify();
                return;
            }
            if matches!(key, "enter" | "space")
                && !k.modifiers.shift
                && let Some(index) = self.filter_focus.iter().position(|h| h.is_focused(w))
            {
                if !e.is_held {
                    self.toggle_timeline_filter(
                        [None, Some(monitor::RUNNING_GROUP), Some(0), Some(2)][index],
                        c,
                    );
                }
                c.stop_propagation();
                c.notify();
                return;
            }
        }
        if self.bots.active
            && self.page == Page::Monitor
            && !k.modifiers.platform
            && !k.modifiers.control
            && self.bot_key(key, self.search.focus_handle(c).is_focused(w), w, c)
        {
            c.stop_propagation();
            c.notify();
            return;
        }
        if self.host_review.is_some() {
            if key == "escape" {
                self.host_review = None;
                self.root.focus(w, c);
                c.stop_propagation();
                c.notify();
            }
            return;
        }
        if key == "escape" && self.doctor.cancel_review() {
            self.root.focus(w, c);
            c.stop_propagation();
            c.notify();
            return;
        }
        let source_search = self.page == Page::Settings
            && self.settings_section == SettingsSection::Observation
            && self.connection_source.is_none()
            && self.observation_search.focus_handle(c).is_focused(w);
        let session_tool_search =
            self.detail && self.session_tool_calls_search.focus_handle(c).is_focused(w);
        let search = self.active_search().focus_handle(c).is_focused(w);
        let extension_focused = self.extension.focus_handle(c).is_focused(w);
        let compact = f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT;
        let list_visible = !self.monitor_detail_open() || (!compact && !self.detail_expanded);
        if (k.modifiers.platform || k.modifiers.control)
            && key == "k"
            && self.page != Page::Onboarding
        {
            self.focus_search(w, c);
        } else if self.page == Page::Usage && self.usage_key(e, search, w, c) {
            // Handled by the dashboard.
        } else if self.page == Page::ToolCalls
            && !self.detail
            && !search
            && ((k.modifiers.alt && key == "left") || (k.modifiers.platform && key == "["))
            && self.tool_calls.global.back_from_command()
        {
            self.root.focus(w, c);
        } else if key == "escape" {
            if self.range_menu {
                self.range_menu = false;
            } else if search || source_search || session_tool_search || extension_focused {
                self.root.focus(w, c);
            } else {
                self.leave(w, c);
            }
        } else if self.editing
            || extension_focused
            || session_tool_search
            || self.page == Page::Onboarding
        {
            return;
        } else if !search
            && !k.modifiers.platform
            && !k.modifiers.control
            && (self.chat_key(key, c)
                || self.detail && self.chat.activity && self.tool_calls.session.scroll_key(key, w)
                || list_visible
                    && match self.page {
                        Page::History => self.history.key(key),
                        Page::ToolCalls => self.tool_calls.global.scroll_key(
                            key,
                            self.available_width(f32::from(w.viewport_size().width), self.detail)
                                < COMPACT_BREAKPOINT,
                            w,
                        ),
                        _ => false,
                    })
        {
            // Keep receiving keys when a focused virtual row leaves the viewport.
            self.root.focus(w, c);
        } else if self.page == Page::Monitor
            && !self.bots.active
            && list_visible
            && ((search && key == "down") || (!search && matches!(key, "down" | "up" | "j" | "k")))
        {
            self.ensure_row_focus(c);
            let keys = self.visible_keys(c);
            let focused = keys
                .iter()
                .find(|k| self.row_focus.get(*k).is_some_and(|f| f.is_focused(w)));
            let first_match = search.then(|| self.first_timeline_match(c)).flatten();
            if let Some(i) = monitor::next_list_selection(
                &keys,
                focused,
                self.selected.as_ref(),
                search,
                first_match.as_ref(),
                matches!(key, "up" | "k"),
            ) {
                let target = &keys[i];
                if let Some(f) = self.row_focus.get(target) {
                    f.focus(w, c);
                }
                if !self.detail {
                    self.selected = Some(target.clone());
                }
                if let Some(index) = self.visible_row_index(target, c) {
                    self.monitor_scroll(c).scroll_to_item(index);
                }
            }
        } else if !search
            && self.page == Page::Monitor
            && list_visible
            && key == "enter"
            && !self.bots.active
            && let Some(id) = self
                .row_focus
                .iter()
                .find(|(_, f)| f.is_focused(w))
                .map(|(id, _)| id.clone())
        {
            self.select(id);
            if compact && self.detail {
                self.root.focus(w, c);
            }
        } else if !search
            && self.page == Page::Monitor
            && list_visible
            && !self.bots.active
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
        self.span = monitor::zoom_span(self.span, inside);
    }
    fn top(&self, width: f32, c: &Context<Self>) -> Div {
        let compact = width < 1260.;
        let narrow = width < COMPACT_BREAKPOINT;
        let mut bar = row()
            .h(px(density::TOP_BAR_H))
            .px(px(if compact {
                density::PAGE_PAD_X_COMPACT
            } else {
                density::PAGE_PAD_X
            }))
            .gap(px(if compact { 3. } else { 5. }))
            .flex_none()
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(aitm_logo(if compact { 20. } else { 22. }))
            .when(!narrow, |bar| {
                bar.child(
                    txt("AITM", if compact { 14.5 } else { 15.5 }, TEXT)
                        .font_weight(FontWeight::BOLD)
                        .mr(px(if compact { 4. } else { 10. })),
                )
            });
        for (page, name, debug_id) in [
            (Page::Monitor, "activity", "nav-tab-monitor"),
            (Page::Performance, "gauge", "nav-tab-performance"),
            (Page::Usage, "database", "nav-tab-usage"),
            (Page::ToolCalls, "wrench", "nav-tab-tool-calls"),
            (Page::History, "clock-3", "nav-tab-history"),
            (Page::Settings, "sliders-vertical", "nav-tab-settings"),
        ] {
            let active = self.page == page;
            let show_update_dot =
                page == Page::Settings && self.update_status.has_available_update();
            bar = bar.child(
                raw_control(page.name(), page.name(), active, c, move |b, _, c| {
                    b.go(page);
                    if page == Page::Monitor && b.bots.preferred {
                        b.bots.project_detail = None;
                        b.show_bots(c);
                    }
                    if page == Page::Settings && b.settings_section == SettingsSection::Observation
                    {
                        b.check_doctor(c);
                    }
                })
                .debug_selector(move || debug_id.into())
                .aria_selected(active)
                .h(px(28.))
                .rounded(px(7.))
                .px(px(if narrow {
                    4.
                } else if compact {
                    6.
                } else {
                    10.
                }))
                .gap(px(if compact { 4. } else { 6. }))
                .bg(if active {
                    rgb(SELECTED)
                } else {
                    gpui::transparent_black().into()
                })
                .border_color(if active {
                    tint(ACCENT, 0.30)
                } else {
                    gpui::transparent_black().into()
                })
                .text_size(px(if compact { 11.5 } else { 12.5 }))
                .text_color(rgb(if active { ACCENT } else { MUTED }))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .hover(move |s| {
                    if active {
                        s.bg(tint(ACCENT, 0.22)).text_color(rgb(ACCENT))
                    } else {
                        s.bg(rgb(RAISED)).text_color(rgb(TEXT))
                    }
                })
                .when(!compact || (!narrow && page == Page::Monitor), |tab| {
                    tab.child(glyph(name, if active { ACCENT } else { MUTED }, 13.5))
                })
                .child(if page == Page::Monitor {
                    tr(Msg::NavMonitorTab)
                } else {
                    page.name()
                })
                .when(show_update_dot, |tab| tab.child(dot(ACCENT))),
            );
        }
        let search_empty = self.active_search().read(c).value().is_empty();
        // Search stays last so Cmd/Ctrl+K followed by Tab reaches the first page control.
        bar.child(div().flex_1())
            .child(self.doctor_status_button(compact, c))
            .when(
                matches!(
                    self.page,
                    Page::Monitor
                        | Page::History
                        | Page::Usage
                        | Page::ToolCalls
                        | Page::Performance
                ),
                |bar| {
                    let search_w = if narrow { 144. } else { 214. };
                    let mut input = Input::new(self.active_search())
                        .small()
                        .appearance(false)
                        .bordered(false)
                        .aria_label(match self.page {
                            Page::Usage => tr(Msg::NavSearchUsage),
                            Page::ToolCalls => tr(Msg::NavSearchToolCalls),
                            _ => tr(Msg::NavSearchSessions),
                        })
                        .prefix(glyph("search", MUTED, 13.))
                        .cleanable(true);
                    if self.page == Page::ToolCalls {
                        input = input.accessibility_id("tc-search");
                    }
                    if !compact && search_empty {
                        input = input.suffix(kbd(if cfg!(target_os = "macos") {
                            "⌘K"
                        } else {
                            "Ctrl+K"
                        }));
                    }
                    bar.child(
                        row()
                            .id("nav-search-box")
                            .debug_selector(|| "nav-search-box".into())
                            .h(px(28.))
                            .w(px(search_w))
                            .flex_none()
                            .px(px(7.))
                            .rounded(px(7.))
                            .bg(rgb(BG))
                            .border_1()
                            .border_color(rgb(BORDER_NODE))
                            .child(div().flex_1().min_w_0().child(input)),
                    )
                },
            )
    }
}
impl Render for Board {
    fn render(&mut self, w: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        begin_text_frame();
        self.sync_chat(c);
        self.update_chrome_prompt(c);
        if self.detail && self.page != Page::Onboarding {
            self.sync_session_tool_calls(w, c);
        }
        #[cfg(target_os = "macos")]
        if self.detail {
            self.ensure_terminal_origin(c);
        }
        if let Some((id, host)) = &self.host_review {
            let id = *id;
            return with_font_fallbacks(
                col()
                    .size_full()
                    .bg(rgb(BG))
                    .font_family(".SystemUIFont")
                    .items_center()
                    .justify_center(),
                locale(),
            )
            .track_focus(&self.root)
            .capture_key_down(c.listener(|b, e, w, c| b.key(e, w, c)))
            .child(
                col()
                    .w_full()
                    .max_w(px(510.))
                    .p(px(20.))
                    .gap(px(12.))
                    .bg(rgb(SURFACE))
                    .rounded(px(10.))
                    .child(title(tr(Msg::DoctorReview)))
                    .child(txt(tr(Msg::DoctorHostImpact), 13., SUB).whitespace_normal())
                    .child(mono(
                        format!(
                            "{} · {}",
                            tr(Msg::ConnectionsExtId),
                            host.extension_id().unwrap_or_default()
                        ),
                        12.,
                        TEXT,
                    ))
                    .child(
                        row()
                            .justify_end()
                            .child(button(
                                "chrome-cancel",
                                tr(Msg::CommonCancel),
                                false,
                                c,
                                |b, w, c| {
                                    b.host_review = None;
                                    b.root.focus(w, c);
                                },
                            ))
                            .child(button(
                                "chrome-confirm",
                                tr(Msg::DoctorConfirm),
                                true,
                                c,
                                move |b, w, c| {
                                    b.confirm_chrome_host(id);
                                    b.root.focus(w, c);
                                },
                            )),
                    ),
            );
        }
        let viewport_width = f32::from(w.viewport_size().width);
        let viewport_height = f32::from(w.viewport_size().height);
        let compact = viewport_width < COMPACT_BREAKPOINT;
        if self.short_search != compact {
            self.short_search = compact;
            self.refresh_localized_placeholders(w, c);
        }
        let full_detail = (self.detail && (compact || self.detail_expanded))
            || (compact && self.bot_detail_open());
        if full_detail && self.row_focus.values().any(|f| f.is_focused(w)) {
            self.root.focus(w, c);
        }
        let split = !full_detail
            && self.page != Page::Onboarding
            && (self.detail
                || (self.page == Page::Monitor
                    && (self.bot_detail_open() || self.bots.overview && !compact)));
        let left = if split {
            self.inspector_split.left_width(viewport_width)
        } else {
            self.inspector_split.hide();
            viewport_width
        };
        let mut center = row()
            .relative()
            .items_stretch()
            .gap_0()
            .flex_1()
            .min_h_0()
            .min_w_0();
        if !full_detail {
            let content = match self.page {
                Page::Onboarding => self.onboarding_page(compact, c),
                Page::Monitor => self.monitor(compact, w, c),
                Page::History => self.history(compact, c),
                Page::Performance => self.performance(viewport_width, compact, c),
                Page::Usage => self.usage_page(left, compact, w, c),
                Page::ToolCalls => {
                    self.tool_calls_page(viewport_width, viewport_height, compact, c)
                }
                Page::Settings => self.settings(compact, c),
            };
            center = center.child(content);
        }
        if self.page == Page::Monitor
            && (self.bot_detail_open() || (self.bots.overview && !compact))
        {
            center = center.child(
                self.monitor_side_panel(c)
                    .w(px(if compact {
                        viewport_width
                    } else {
                        viewport_width - left
                    }))
                    .flex_none(),
            );
        }
        if self.detail
            && !(self.page == Page::Usage && self.usage.detail.is_some())
            && self.page != Page::Onboarding
            && let Some(s) = self.chosen_rc()
        {
            center = center.child(if full_detail {
                self.inspector(&s, viewport_width, compact, w, c).flex_1()
            } else {
                let width = viewport_width - left;
                self.inspector(&s, width - 1., compact, w, c)
                    .w(px(width))
                    .flex_none()
                    .border_l_1()
                    .border_color(rgb(LINE))
            });
        }
        if split {
            center = self.inspector_split.finish_panes(center, left, w, c);
        }
        let mut root = with_font_fallbacks(
            col()
                .size_full()
                .bg(rgb(BG))
                .text_color(rgb(TEXT))
                .text_size(px(13.))
                .font_family(".SystemUIFont"),
            locale(),
        )
        .track_focus(&self.root)
        .capture_key_down(c.listener(|b, e, w, c| b.key(e, w, c)))
        .child(if self.page == Page::Onboarding {
            self.onboarding_top(compact, c)
        } else {
            self.top(viewport_width, c)
        });
        if !matches!(self.page, Page::Settings | Page::Onboarding)
            && self.status.is_some()
            && let Some(message) = self.link.banner(self.received, locale())
        {
            root = root.child(
                row()
                    .px(px(density::PAGE_PAD_X))
                    .py(px(4.))
                    .gap(px(8.))
                    .bg(rgb(SURFACE_DIM))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(
                        txt(message, 11.5, AMBER)
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                    ),
            );
        }
        if self.page == Page::Monitor
            && !full_detail
            && let Some(banner) = self.home_update_banner(compact, c)
        {
            root = root.child(banner.mt(px(4.)));
        }
        let session_count = {
            let n = self.data.sessions.len();
            if self.page == Page::Monitor && self.bots.active {
                fmt(Msg::BotsProjectSessions, &[("n", &n.to_string())])
            } else if self.page == Page::Usage {
                let n_s = n.to_string();
                fmt(Msg::MainFooterMonitorSessions, &[("count", &n_s)])
            } else {
                plural(Msg::CommonSessionCountOne, Msg::CommonSessionCountOther, n)
            }
        };
        let focused = (self.page == Page::Monitor
            && !self.bots.active
            && !full_detail
            && w.last_input_was_keyboard())
        .then(|| {
            let ((source, id), _) = self
                .row_focus
                .iter()
                .find(|(_, handle)| handle.is_focused(w))?;
            let s = self.data.get_session(source, id)?;
            let mut info = format!("{} · {}", s.name(), monitor::project_key(s));
            if let Some(branch) = branch_label(s) {
                info.push_str(&format!(" · {branch}"));
            }
            Some(info)
        })
        .flatten();
        let focused = self.focused_filter(w).map(str::to_owned).or(focused);
        let mut footer = row()
            .h(px(density::FOOTER_H))
            .flex_none()
            .px(px(if compact {
                density::PAGE_PAD_X_COMPACT
            } else {
                density::PAGE_PAD_X
            }))
            .gap(px(if compact { 8. } else { 12. }))
            .bg(rgb(SURFACE_DIM))
            .border_t_1()
            .border_color(rgb(BORDER_SUBTLE));
        footer = footer
            .child(dot(DIM))
            .child(mono(
                format!(
                    "CPU {:.0}% · RAM {:.1} / {:.1} GiB",
                    self.data.cpu,
                    self.data.memory as f64 / 1073741824.,
                    self.data.total as f64 / 1073741824.
                ),
                11.,
                DIM,
            ))
            .child(div().flex_1().min_w_0().when_some(focused, |d, info| {
                d.child(
                    txt(info.clone(), 11.5, SUB)
                        .truncate()
                        .id("focused-session")
                        .tooltip(tip(info)),
                )
            }))
            .child(mono(session_count, 11., SUB));
        root.child(center).child(footer)
    }
}
pub(crate) const COMPACT_BREAKPOINT: f32 = 1020.;
const SIDEBAR_MIN_WIDTH: f32 = 352.;
const SIDEBAR_MAX_WIDTH: f32 = 380.;

pub(crate) fn detail_sidebar_width(viewport_width: f32) -> f32 {
    if viewport_width < COMPACT_BREAKPOINT {
        viewport_width.max(0.)
    } else {
        (viewport_width * 0.28).clamp(SIDEBAR_MIN_WIDTH, SIDEBAR_MAX_WIDTH)
    }
}

pub(crate) fn board_available_width(viewport_width: f32, detail_open: bool) -> f32 {
    if !detail_open || viewport_width < COMPACT_BREAKPOINT {
        viewport_width.max(0.)
    } else {
        (viewport_width - detail_sidebar_width(viewport_width)).max(0.)
    }
}

fn panel() -> Div {
    col().bg(rgb(BG)).min_w_0().overflow_hidden()
}
struct Desktop {
    feed: Entity<Feed>,
    updater: Entity<update::Updater>,
    collector: collector::Handle,
    board: Option<(AnyWindowHandle, Entity<Board>)>,
}

impl Global for Desktop {}

enum Route {
    Monitor,
    #[cfg(target_os = "macos")]
    TopBarSettings,
    #[cfg(target_os = "macos")]
    Doctor,
    #[cfg(target_os = "macos")]
    Session(Key),
    #[cfg(target_os = "macos")]
    Attention(Key),
}

impl Route {
    fn apply(
        self,
        board: &mut Board,
        #[cfg_attr(not(target_os = "macos"), allow(unused_variables))] w: &mut Window,
        #[cfg_attr(not(target_os = "macos"), allow(unused_variables))] c: &mut Context<Board>,
    ) {
        #[cfg(target_os = "macos")]
        if let Self::Attention(key) = self {
            board.visit_attention(key, w, c);
            return;
        }
        board.go(Page::Monitor);
        match self {
            #[cfg(target_os = "macos")]
            Self::Attention(_) => unreachable!(),
            Self::Monitor => {
                if board.bots.preferred {
                    board.show_bots(c);
                }
            }
            #[cfg(target_os = "macos")]
            Self::TopBarSettings => board.open_settings(SettingsSection::TopBar),
            #[cfg(target_os = "macos")]
            Self::Doctor => board.open_global_doctor(c),
            #[cfg(target_os = "macos")]
            Self::Session(key) => board.open_monitor_session(key, w, c),
        }
    }
}

fn background_qa() -> bool {
    cfg!(target_os = "macos")
        && std::env::var("AITM_QA_BACKGROUND").as_deref() == Ok("1")
        && std::env::var("AITM_AUTO_DISCOVERY").as_deref() == Ok("0")
        && std::env::var_os("AITM_HOME").is_some_and(|home| !home.is_empty())
}

#[cfg(target_os = "macos")]
fn show_passive_window(w: &mut Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    unsafe extern "C" {
        fn aitm_show_passive_window(view: *mut std::ffi::c_void) -> bool;
    }
    let handle = HasWindowHandle::window_handle(w).expect("QA window handle");
    let RawWindowHandle::AppKit(view) = handle.as_raw() else {
        panic!("Expected an AppKit QA window");
    };
    // The borrowed GPUI view is live on AppKit's main thread.
    assert!(
        unsafe { aitm_show_passive_window(view.ns_view.as_ptr()) },
        "Cannot guarantee a passive QA window"
    );
}

fn open_board(c: &mut App, route: Option<Route>) {
    let desktop = c.global::<Desktop>();
    if let Some((window, board)) = desktop.board.clone() {
        let mut route = route;
        let opened = window.update(c, |_, w, c| {
            if let Some(route) = route.take() {
                board.update(c, |board, c| {
                    route.apply(board, w, c);
                    board.root.focus(w, c);
                    c.notify();
                });
            }
            if !background_qa() {
                w.activate_window();
            }
        });
        if opened.is_ok() {
            if !background_qa() {
                c.activate(true);
            }
            return;
        }
        open_new_board(c, route);
    } else {
        open_new_board(c, route);
    }
}

fn open_new_board(c: &mut App, route: Option<Route>) {
    let desktop = c.global::<Desktop>();
    let feed = desktop.feed.clone();
    let updater = desktop.updater.clone();
    let dimensions = size(px(1440.), px(900.));
    #[cfg(all(target_os = "macos", feature = "visual-tests"))]
    let dimensions = if std::env::var_os("AITM_QA_CAPTURE").is_some()
        && std::env::var("AITM_AUTO_DISCOVERY").as_deref() == Ok("0")
    {
        match std::env::var("AITM_QA_WINDOW").as_deref() {
            Ok("compact") => size(px(820.), px(540.)),
            Ok("medium") => size(px(1280.), px(800.)),
            Ok("narrow") => size(px(1060.), px(760.)),
            _ => dimensions,
        }
    } else {
        dimensions
    };
    let bounds = Bounds::centered(None, dimensions, c);
    let passive = background_qa();
    let board = gpui::open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(820.), px(540.))),
            focus: !passive,
            show: !passive,
            titlebar: Some(TitlebarOptions {
                title: Some("AITM".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        c,
        |w, c| {
            #[cfg(target_os = "macos")]
            if passive {
                show_passive_window(w);
            }
            c.new(|c| {
                let mut board = Board::new(w, c, &feed, &updater);
                if route.is_none() || matches!(route, Some(Route::Monitor)) {
                    board.restore_grouping();
                }
                if let Some(route) = route {
                    route.apply(&mut board, w, c);
                } else if board.page == Page::Monitor && board.bots.preferred {
                    board.show_bots(c);
                }
                board
            })
        },
    )
    .expect("AITM window");
    c.global_mut::<Desktop>().board = Some(board);
    if !background_qa() {
        c.activate(true);
    }
}

fn main() {
    let application = if background_qa() {
        let platform = gpui::platform::current_platform(false);
        platform.set_activation_policy(ActivationPolicy::Accessory);
        gpui::Application::with_platform(platform)
    } else {
        gpui::application()
    }
    .with_assets(provider_icon::AppAssets);
    application.on_reopen(|c| {
        if c.has_global::<Desktop>() {
            open_board(c, None);
        }
    });
    application.run(|c| {
        #[cfg(target_os = "macos")]
        if !background_qa() {
            unsafe extern "C" {
                fn aitm_set_unbundled_dock_icon(bytes: *const u8, len: usize);
            }
            let icon = include_bytes!("../assets/icon/preview.png");
            // GPUI runs this callback on the AppKit main thread.
            unsafe { aitm_set_unbundled_dock_icon(icon.as_ptr(), icon.len()) };
        }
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
        let updater = c.new(|_| update::Updater::new());
        let (rx, collector) = collector::subscribe();
        c.set_global(Desktop {
            feed: feed.clone(),
            updater: updater.clone(),
            collector,
            board: None,
        });
        update::Updater::start_auto_check_if_enabled(updater, c);
        #[cfg(target_os = "macos")]
        top_bar::refresh(feed.read(c));
        #[cfg(target_os = "macos")]
        c.on_app_quit(|_| async {
            attention::stop();
            top_bar::stop();
        })
        .detach();
        #[cfg(target_os = "macos")]
        if !background_qa() {
            attention::start();
        }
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
        feed::subscribe(c, feed, rx);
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

#[cfg(test)]
mod perf_bench {
    use super::*;
    use aitm::{AgentState, Mark, telemetry::LocalDetails};

    fn bench<F: FnMut()>(name: &str, iters: usize, mut f: F) {
        f();
        let start = Instant::now();
        for _ in 0..iters {
            f();
        }
        let total = start.elapsed();
        println!(
            "{name:<50} | {iters:>5} iters | total {:>8.2} ms | per-iter {:>9.2} us",
            total.as_secs_f64() * 1e3,
            total.as_secs_f64() * 1e6 / iters as f64
        );
    }

    fn make_sessions(n: usize, marks_per: usize) -> Vec<Session> {
        let base = 1_700_000_000_000i64;
        (0..n)
            .map(|i| {
                let source = ["Codex", "Antigravity", "Claude Code", "Hermes"][i % 4];
                let active = i < n / 4;
                let marks = (0..marks_per)
                    .map(|m| Mark {
                        at: base + (m as i64) * 500,
                        phase: if m.is_multiple_of(2) {
                            Phase::Active
                        } else {
                            Phase::Tool
                        },
                        run: format!("run-{}", m / 5),
                        call: format!("tool-{}", m % 4),
                        evidence: "bench".into(),
                    })
                    .collect();
                let parent_session_id =
                    (!i.is_multiple_of(4) && i >= 4).then(|| format!("sess-{}", i - (i % 4)));
                Session {
                    source: source.into(),
                    id: format!("sess-{i}"),
                    discovered_name: Some(format!("workspace-{i} · sess-{i}")),
                    agent_state: Some(if active {
                        AgentState::Working
                    } else {
                        AgentState::Done
                    }),
                    agent_state_at: base + 50_000,
                    observers: BTreeMap::from([("local-discovery".into(), active)]),
                    observed: BTreeMap::from([("local-discovery".into(), base + 50_000)]),
                    marks,
                    last: base + 50_000,
                    progress: base + 50_000 + i as i64,
                    since: base,
                    local: Some(LocalDetails {
                        project: Some(format!("/Users/dev/projects/workspace-{i}")),
                        branch: Some(format!("feat/branch-{i}")),
                        model: Some("gpt-5.3-codex".into()),
                        parent_session_id,
                        context: Some(64_000),
                        limit: Some(128_000),
                        ..Default::default()
                    }),
                    ..Default::default()
                }
            })
            .collect()
    }

    #[core::prelude::v1::test]
    #[ignore]
    fn desktop_hot_paths() {
        println!("\n=== 6. Desktop Render-Prep Hot Paths (200 sessions x 200 marks) ===");
        let sessions = make_sessions(200, 200);
        let snap = Snapshot {
            sessions: sessions.clone(),
            ..Default::default()
        };
        let feed_snap = Rc::new(feed::FeedSnapshot::from_snapshot(snap.clone()));
        let feed = Feed {
            data: feed_snap.clone(),
            prompts: Rc::default(),
            tool_calls_revision: None,
            link: crate::feed::Link::Online,
            status: None,
            received: Some(1_700_000_060_000),
        };
        let collapsed = BTreeSet::new();

        // Simulate Feed::receive with two Rc holders (Feed + Board) on an empty delta
        let empty_delta = Snapshot {
            sync: Some(aitm::SessionSync {
                cursor: aitm::Cursor {
                    instance: "bench".into(),
                    revision: 1,
                },
                full: false,
                removed: vec![],
            }),
            ..Default::default()
        };
        let single_delta = Snapshot {
            sessions: vec![sessions[0].clone()],
            sync: Some(aitm::SessionSync {
                cursor: aitm::Cursor {
                    instance: "bench".into(),
                    revision: 2,
                },
                full: false,
                removed: vec![],
            }),
            ..Default::default()
        };
        bench(
            "desktop: FeedSnapshot::merge_delta(empty, 2 Rcs)",
            5000,
            || {
                let (merged, changed) = feed.data.merge_delta(empty_delta.clone());
                assert!(!changed);
                assert_eq!(merged.sessions.len(), 200);
            },
        );
        bench(
            "desktop: FeedSnapshot::merge_delta(1 sess, 2 Rcs)",
            2000,
            || {
                let (merged, changed) = feed.data.merge_delta(single_delta.clone());
                assert!(changed);
                assert_eq!(merged.sessions.len(), 200);
            },
        );

        bench("desktop: parent_caption x 200 sessions", 500, || {
            let mut found = 0usize;
            for s in feed.data.sessions.iter() {
                if parent_caption(&feed.data, s).is_some() {
                    found += 1;
                }
            }
            assert!(found > 0);
        });

        bench(
            "desktop: monitor groups + outline_indexed (200)",
            500,
            || {
                let mut groups: [Vec<&Session>; 5] = Default::default();
                for s in feed.data.sessions.iter() {
                    if s.matches_search("") {
                        groups[monitor::category(s)].push(s.as_ref());
                    }
                }
                for g in &mut groups {
                    monitor::sort_sessions(g);
                }
                let rows = explorer::outline_indexed(
                    &feed.data,
                    monitor::GROUP_ORDER
                        .into_iter()
                        .flat_map(|g| groups[g].iter().copied()),
                    &collapsed,
                    false,
                    |s| matches!(monitor::category(s), 0 | 2),
                );
                assert_eq!(rows.len(), 200);
            },
        );

        #[cfg(target_os = "macos")]
        bench("desktop: top_bar::summarize (200 sessions)", 500, || {
            let v = top_bar::summarize(&feed);
            assert!(v["rows"].is_array());
            assert!(v["runningCount"].is_u64());
        });

        bench("desktop: style::txt x 2000 elements/frame", 500, || {
            begin_text_frame();
            for _ in 0..2000 {
                let _ = txt("label", 12., TEXT);
            }
        });
    }

    #[core::prelude::v1::test]
    fn detail_sidebar_and_board_widths_stay_responsive_and_non_overlapping() {
        // Wide screen (1440px): capped sidebar leaves >= 1060px for the timeline.
        assert_eq!(detail_sidebar_width(1440.), 380.);
        assert_eq!(board_available_width(1440., true), 1060.);
        assert_eq!(board_available_width(1440., false), 1440.);

        // Medium screen (1280px): proportional sidebar (28%) within [352, 380].
        let side_1280 = detail_sidebar_width(1280.);
        assert!((352.0..=380.0).contains(&side_1280));
        assert!((board_available_width(1280., true) + side_1280 - 1280.).abs() < 1e-3);

        // Narrow non-compact screens (1060px and exact 1020px threshold): clamped min width 352px,
        // leaving >= 668px for Explorer so timeline rows remain usable without crushing.
        assert_eq!(detail_sidebar_width(1060.), 352.);
        assert_eq!(board_available_width(1060., true), 708.);
        assert_eq!(detail_sidebar_width(COMPACT_BREAKPOINT), 352.);
        assert_eq!(board_available_width(COMPACT_BREAKPOINT, true), 668.);

        // Compact viewport (< 1020px): detail fills the central pane; board keeps full width when closed.
        assert_eq!(detail_sidebar_width(820.), 820.);
        assert_eq!(board_available_width(820., true), 820.);
        assert_eq!(board_available_width(820., false), 820.);
        assert_eq!(detail_sidebar_width(-10.), 0.);
        assert_eq!(board_available_width(-10., true), 0.);
    }
}
