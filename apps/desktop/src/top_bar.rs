use super::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    ffi::CStr,
    os::raw::c_char,
    path::{Path, PathBuf},
};

pub(super) const DEFAULT_ROW_LIMIT: usize = 4;
pub(super) const ROW_LIMIT_OPTIONS: [usize; 4] = [3, 4, 6, 8];

const PREFS_FILE: &str = "top-bar-prefs.json";
const LEGACY_MODE_FILE: &str = "top-bar";
const LEGACY_HOVER_FILE: &str = "top-bar-hover";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[repr(u8)]
pub(super) enum Mode {
    #[default]
    Off = 0,
    Auto = 1,
    Capsule = 2,
    Menu = 3,
}

impl Mode {
    pub const ALL: [Self; 4] = [Self::Auto, Self::Capsule, Self::Menu, Self::Off];

    pub fn label(self) -> &'static str {
        self.label_for(locale())
    }

    pub fn label_for(self, loc: Locale) -> &'static str {
        match self {
            Self::Off => tr_for(loc, Msg::CommonOff),
            Self::Auto => tr_for(loc, Msg::TopBarModeAuto),
            Self::Capsule => tr_for(loc, Msg::TopBarModeCapsule),
            Self::Menu => tr_for(loc, Msg::TopBarModeMenu),
        }
    }

    fn value(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Auto => "auto",
            Self::Capsule => "capsule",
            Self::Menu => "menu",
        }
    }

    fn from_value(raw: &str) -> Option<Self> {
        match raw.trim() {
            "off" => Some(Self::Off),
            "auto" => Some(Self::Auto),
            "capsule" => Some(Self::Capsule),
            "menu" => Some(Self::Menu),
            _ => None,
        }
    }

    pub fn enabled(self) -> bool {
        self != Self::Off
    }
}

// AppKit receives the zero-based grid index. Persist stable names on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub(super) enum CapsulePosition {
    TopLeft,
    #[default]
    TopCenter,
    TopRight,
    MiddleLeft,
    Center,
    MiddleRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

impl CapsulePosition {
    pub const GRID: [[Self; 3]; 3] = [
        [Self::TopLeft, Self::TopCenter, Self::TopRight],
        [Self::MiddleLeft, Self::Center, Self::MiddleRight],
        [Self::BottomLeft, Self::BottomCenter, Self::BottomRight],
    ];

    pub fn label_for(self, loc: Locale) -> &'static str {
        tr_for(
            loc,
            match self {
                Self::TopLeft => Msg::SettingsCapsuleTopLeft,
                Self::TopCenter => Msg::SettingsCapsuleTopCenter,
                Self::TopRight => Msg::SettingsCapsuleTopRight,
                Self::MiddleLeft => Msg::SettingsCapsuleMiddleLeft,
                Self::Center => Msg::SettingsCapsuleCenter,
                Self::MiddleRight => Msg::SettingsCapsuleMiddleRight,
                Self::BottomLeft => Msg::SettingsCapsuleBottomLeft,
                Self::BottomCenter => Msg::SettingsCapsuleBottomCenter,
                Self::BottomRight => Msg::SettingsCapsuleBottomRight,
            },
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub mode: Mode,
    pub capsule_position: CapsulePosition,
    pub row_limit: usize,
    pub show_metrics: bool,
    pub hover_expand: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            mode: Mode::Off,
            capsule_position: CapsulePosition::default(),
            row_limit: DEFAULT_ROW_LIMIT,
            show_metrics: true,
            hover_expand: true,
        }
    }
}

#[derive(Default, Deserialize)]
struct StoredPreferences {
    mode: Option<Mode>,
    // Treat unknown or malformed positions independently of other preferences.
    capsule_position: Option<Value>,
    row_limit: Option<usize>,
    show_metrics: Option<bool>,
    hover_expand: Option<bool>,
}

fn normalize_row_limit(limit: usize) -> usize {
    if limit == 0 {
        DEFAULT_ROW_LIMIT
    } else {
        limit.clamp(1, 8)
    }
}

fn preferences_dir() -> std::io::Result<PathBuf> {
    aitm::ipc::dir().map_err(std::io::Error::other)
}

fn load_preferences_in(dir: &Path) -> Preferences {
    let mut prefs = Preferences::default();
    if let Ok(raw) = std::fs::read_to_string(dir.join(LEGACY_MODE_FILE))
        && let Some(mode) = Mode::from_value(&raw)
    {
        prefs.mode = mode;
    }
    if let Ok(raw) = std::fs::read_to_string(dir.join(LEGACY_HOVER_FILE)) {
        match raw.trim() {
            "on" => prefs.hover_expand = true,
            "off" => prefs.hover_expand = false,
            _ => {}
        }
    }
    if let Ok(raw) = std::fs::read_to_string(dir.join(PREFS_FILE))
        && let Ok(stored) = serde_json::from_str::<StoredPreferences>(&raw)
    {
        if let Some(mode) = stored.mode {
            prefs.mode = mode;
        }
        if let Some(position @ Value::String(_)) = stored.capsule_position {
            prefs.capsule_position = serde_json::from_value(position).unwrap_or_default();
        }
        if let Some(row_limit) = stored.row_limit {
            prefs.row_limit = normalize_row_limit(row_limit);
        }
        if let Some(show_metrics) = stored.show_metrics {
            prefs.show_metrics = show_metrics;
        }
        if let Some(hover_expand) = stored.hover_expand {
            prefs.hover_expand = hover_expand;
        }
    }
    prefs.row_limit = normalize_row_limit(prefs.row_limit);
    prefs
}

fn save_preferences_in(dir: &Path, mut prefs: Preferences) -> std::io::Result<()> {
    prefs.row_limit = normalize_row_limit(prefs.row_limit);
    std::fs::create_dir_all(dir)?;
    let encoded = serde_json::to_string_pretty(&prefs).map_err(std::io::Error::other)?;
    std::fs::write(dir.join(PREFS_FILE), encoded)?;
    // Keep legacy preference files synchronized for backward compatibility.
    std::fs::write(dir.join(LEGACY_MODE_FILE), prefs.mode.value())?;
    std::fs::write(
        dir.join(LEGACY_HOVER_FILE),
        if prefs.hover_expand { "on" } else { "off" },
    )?;
    Ok(())
}

thread_local! {
    static BAR: RefCell<Bar> = RefCell::new(Bar::new());
    static ACTIONS: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
}

struct Bar {
    prefs: Preferences,
    reduced: bool,
    closed: bool,
    last: Option<Value>,
}

enum Action {
    Open(Route),
    Quit,
}

fn read_reduced_preference() -> bool {
    std::env::var_os("AITM_REDUCED_MOTION").is_some()
        || aitm::ipc::dir().is_ok_and(|path| path.join("reduce-motion").is_file())
}

impl Bar {
    fn new() -> Self {
        let prefs = preferences_dir()
            .map(|dir| load_preferences_in(&dir))
            .unwrap_or_default();
        Self {
            prefs,
            reduced: read_reduced_preference(),
            closed: false,
            last: None,
        }
    }
}

unsafe extern "C" {
    fn aitm_top_bar_update(
        mode: u8,
        bytes: *const u8,
        len: usize,
        action: extern "C" fn(u8, *const c_char, *const c_char),
    );
    fn aitm_top_bar_close();
}

extern "C" fn action(kind: u8, source: *const c_char, session: *const c_char) {
    let action = match kind {
        0 => Action::Open(Route::Monitor),
        1 => Action::Open(Route::TopBarSettings),
        2 => Action::Quit,
        3 if !source.is_null() && !session.is_null() => {
            // AppKit owns the two NUL-terminated strings through this callback.
            let source = unsafe { CStr::from_ptr(source) }.to_string_lossy();
            let session = unsafe { CStr::from_ptr(session) }.to_string_lossy();
            Action::Open(Route::Session((source.into_owned(), session.into_owned())))
        }
        4 => Action::Open(Route::Doctor),
        _ => return,
    };
    ACTIONS.with_borrow_mut(|queue| queue.push(action));
}

// Exercise the AppKit notification callback without showing or clicking the
// system menu bar. The passive QA window is isolated from live discovery.
#[cfg(feature = "visual-tests")]
pub(super) fn qa_session_action(dir: &Path) {
    let file = dir.join("qa-open-session.json");
    if let Ok(bytes) = std::fs::read(&file)
        && let Ok((source, id)) = serde_json::from_slice::<Key>(&bytes)
        && let (Ok(source), Ok(id)) = (std::ffi::CString::new(source), std::ffi::CString::new(id))
        && std::fs::remove_file(file).is_ok()
    {
        action(3, source.as_ptr(), id.as_ptr());
    }
}

pub(super) fn has_pending_actions() -> bool {
    ACTIONS.with_borrow(|queue| !queue.is_empty())
}

pub(super) fn needs_periodic_refresh() -> bool {
    BAR.with_borrow(|bar| bar.prefs.mode.enabled())
}

pub(super) fn dispatch(c: &mut App) {
    for action in ACTIONS.with_borrow_mut(std::mem::take) {
        match action {
            Action::Open(route) => open_board(c, Some(route)),
            Action::Quit => {
                unsafe { aitm_top_bar_close() };
                c.quit();
                break;
            }
        }
    }
}

pub(super) fn preferences() -> Preferences {
    BAR.with_borrow(|bar| bar.prefs)
}

pub(super) fn mode() -> Mode {
    BAR.with_borrow(|bar| bar.prefs.mode)
}

pub(super) fn hover_enabled() -> bool {
    BAR.with_borrow(|bar| bar.prefs.hover_expand)
}

fn update_preferences(
    c: &App,
    edit: impl FnOnce(&mut Preferences),
) -> std::io::Result<Preferences> {
    let mut next = BAR.with_borrow(|bar| bar.prefs);
    edit(&mut next);
    next.row_limit = normalize_row_limit(next.row_limit);
    let dir = preferences_dir()?;
    save_preferences_in(&dir, next)?;
    BAR.with_borrow_mut(|bar| {
        bar.prefs = next;
        bar.last = None;
    });
    refresh(c.global::<Desktop>().feed.read(c));
    Ok(next)
}

pub(super) fn set_mode(mode: Mode, c: &App) -> std::io::Result<()> {
    update_preferences(c, |prefs| prefs.mode = mode)?;
    Ok(())
}

pub(super) fn set_capsule_position(position: CapsulePosition, c: &App) -> std::io::Result<()> {
    update_preferences(c, |prefs| prefs.capsule_position = position)?;
    Ok(())
}

pub(super) fn set_row_limit(limit: usize, c: &App) -> std::io::Result<()> {
    update_preferences(c, |prefs| prefs.row_limit = normalize_row_limit(limit))?;
    Ok(())
}

pub(super) fn set_show_metrics(enabled: bool, c: &App) -> std::io::Result<()> {
    update_preferences(c, |prefs| prefs.show_metrics = enabled)?;
    Ok(())
}

pub(super) fn set_hover(enabled: bool, c: &App) -> std::io::Result<()> {
    update_preferences(c, |prefs| prefs.hover_expand = enabled)?;
    Ok(())
}

pub(super) fn set_reduced(enabled: bool, c: &App) {
    let reduced = enabled || std::env::var_os("AITM_REDUCED_MOTION").is_some();
    BAR.with_borrow_mut(|bar| {
        bar.reduced = reduced;
        bar.last = None;
    });
    refresh(c.global::<Desktop>().feed.read(c));
}

pub(super) fn refresh(feed: &Feed) {
    // Background QA exercises the in-app preview and preference persistence.
    if background_qa() {
        return;
    }
    BAR.with_borrow_mut(|bar| {
        if !bar.prefs.mode.enabled() {
            if !bar.closed {
                unsafe { aitm_top_bar_close() };
                bar.closed = true;
            }
            return;
        }
        bar.closed = false;
        let next = summarize_with_prefs(feed, bar.prefs, bar.reduced, locale());
        if bar.last.as_ref() == Some(&next) {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&next) else {
            return;
        };
        unsafe { aitm_top_bar_update(bar.prefs.mode as u8, bytes.as_ptr(), bytes.len(), action) };
        bar.last = Some(next);
    });
}

pub(super) fn live_count(data: &feed::FeedSnapshot, offline: bool) -> usize {
    data.sessions
        .iter()
        .filter(|s| monitor::is_running_session(s, data, offline))
        .count()
}

fn row_metric(s: &Session, at: i64, loc: Locale) -> (Option<String>, bool) {
    let context = monitor::percent(s);
    if let Some(value) = context.filter(|value| *value >= 80.) {
        return (Some(format!("! {value:.0}%")), true);
    }
    if monitor::category(s) == 1
        && let Some(rate) = monitor::live_speed(s, at)
    {
        return (
            Some(format!("{} tok/s", monitor::format_speed(rate))),
            false,
        );
    }
    if let Some(value) = context {
        return (Some(format!("{value:.0}%")), false);
    }
    let activity = s
        .local
        .as_ref()
        .and_then(|local| local.activity_at)
        .unwrap_or(s.progress);
    (
        (activity > 0 && activity <= at).then(|| {
            let age = at - activity;
            if age < 60_000 {
                tr_for(loc, Msg::CommonJustNow).into()
            } else {
                let span = elapsed_for(age, loc);
                fmt_for(loc, Msg::CommonAgo, &[("span", &span)])
            }
        }),
        false,
    )
}

#[cfg(test)]
pub(super) fn summarize(feed: &Feed) -> Value {
    let (prefs, reduced) = BAR.with_borrow(|bar| (bar.prefs, bar.reduced));
    summarize_with_prefs(feed, prefs, reduced, locale())
}

fn summarize_with_prefs(feed: &Feed, prefs: Preferences, reduced: bool, loc: Locale) -> Value {
    let at = now();
    let row_limit = normalize_row_limit(prefs.row_limit);
    let mut running: Vec<&Session> = feed
        .data
        .sessions
        .iter()
        .map(Rc::as_ref)
        .filter(|s| monitor::is_running_session(s, &feed.data, feed.status.is_some()))
        .collect();

    monitor::sort_sessions(&mut running);
    let running_count = running.len();
    let mut rows = Vec::with_capacity(running_count.min(row_limit));
    for s in running.iter().take(row_limit) {
        let source = s.source.split(" · ").next().unwrap_or(&s.source);
        let mut meta = source.to_owned();
        if let Some(local) = &s.local {
            for detail in [local.branch.as_deref(), local.model.as_deref()]
                .into_iter()
                .flatten()
                .filter(|detail| !detail.trim().is_empty())
            {
                meta.push_str(" · ");
                meta.push_str(detail);
            }
        }
        if let Some(parent) = parent_caption_for(&feed.data, s, loc) {
            meta.push_str(" · ");
            meta.push_str(&parent);
        }
        let (metric, warn) = if prefs.show_metrics {
            row_metric(s, at, loc)
        } else {
            (None, false)
        };
        let title = session_label(s);
        let status = s.phase().label_for(loc);
        let mut a11y = format!("{title} · {meta} · {status}");
        if let Some(m) = &metric
            && !m.is_empty()
        {
            a11y.push_str(" · ");
            a11y.push_str(m);
        }
        a11y.push_str(" · ");
        a11y.push_str(tr_for(loc, Msg::TopBarA11yOpenSession));
        rows.push(json!({
            "kind": "running",
            "icon": "waveform",
            "title": title,
            "meta": meta,
            "source": s.source,
            "session": s.id,
            "status": status,
            "metric": metric,
            "warn": warn,
            "a11y": a11y,
        }));
    }

    let offline = feed.status.is_some();
    let (lead_label, lead_count, lead) = if offline {
        let label = tr_for(loc, Msg::DetailStatusUnverified);
        (
            label,
            0,
            json!({"kind":"offline","icon":"waveform","label":label,"empty":true,"count":0}),
        )
    } else if running_count > 0 {
        let label = tr_for(loc, Msg::CommonRunning);
        (
            label,
            running_count,
            json!({
                "kind": "running",
                "label": label,
                "icon": "waveform",
                "count": running_count,
            }),
        )
    } else {
        let label = tr_for(loc, Msg::TopBarLeadNoRunningTasks);
        let mut idle = json!({
            "kind": "idle",
            "label": label,
            "icon": "waveform",
            "count": 0,
        });
        idle["empty"] = json!(true);
        (label, 0usize, idle)
    };

    let mut summary_a11y = if lead_count > 0 {
        let count_s = lead_count.to_string();
        fmt_for(
            loc,
            Msg::TopBarA11ySummaryCount,
            &[("label", lead_label), ("count", &count_s)],
        )
    } else {
        lead_label.to_owned()
    };
    summary_a11y.push_str(" · ");
    summary_a11y.push_str(tr_for(loc, Msg::TopBarA11yExpandSuffix));

    let menu_tooltip = if running_count > 0 {
        format!("AITM · {lead_label} {running_count}")
    } else {
        format!("AITM · {lead_label}")
    };
    let running_s = monitor::count_text(monitor::RUNNING_GROUP, running_count, offline);
    let header_count = if offline {
        lead_label.to_owned()
    } else if running_count > 0 {
        fmt_for(loc, Msg::TopBarHeaderRunningCount, &[("count", &running_s)])
    } else {
        tr_for(loc, Msg::TopBarHeaderIdle).to_owned()
    };
    let section_title = fmt_for(loc, Msg::TopBarSectionRunning, &[("count", &running_s)]);
    let overflow = running_count.saturating_sub(rows.len());
    let more_title = (overflow > 0).then(|| {
        let overflow_s = overflow.to_string();
        fmt_for(loc, Msg::TopBarMoreRunning, &[("count", &overflow_s)])
    });

    json!({
        "locale": loc.code(),
        "lead": lead,
        "runningCount": running_count,
        "rows": rows,
        "rowLimit": row_limit,
        "capsulePosition": prefs.capsule_position as u8,
        "showMetrics": prefs.show_metrics,
        "hover": prefs.hover_expand,
        "reduced": reduced,
        "strings": {
            "panelTitle": tr_for(loc, Msg::TopBarPanelTitle),
            "notchPanelTitle": tr_for(loc, Msg::TopBarNotchPanelTitle),
            "menuA11y": tr_for(loc, Msg::TopBarPanelTitle),
            "summaryA11y": summary_a11y,
            "menuTooltip": menu_tooltip,
            "emptyMessage": tr_for(loc, if offline {Msg::MonitorCollectorOfflineRunningUnverified} else {Msg::TopBarNoRunningSessions}),
            "headerCount": header_count,
            "sectionTitle": section_title,
            "moreTitle": more_title,
            "collapseStatus": tr_for(loc, Msg::TopBarCollapseStatus),
            "topBarSettings": tr_for(loc, Msg::TopBarSettings),
            "explorerLabel": tr_for(loc, Msg::NavMonitor),
            "openExplorer": tr_for(loc, Msg::TopBarOpenExplorer),
            "quitAitm": tr_for(loc, Msg::TopBarQuitAitm),
        },
    })
}

pub(super) fn stop() {
    BAR.with_borrow_mut(|bar| {
        bar.closed = true;
        bar.last = None;
    });
    unsafe { aitm_top_bar_close() };
}

#[cfg(test)]
mod tests {
    use super::{
        CapsulePosition, Feed, Locale, Mode, Preferences, Session, Snapshot, feed::FeedSnapshot,
        load_preferences_in, save_preferences_in, summarize_with_prefs,
    };
    use aitm::AgentState;
    use serde_json::json;
    use std::{collections::BTreeMap, rc::Rc};

    #[test]
    fn old_indicator_action_opens_doctor_without_applying_a_filter() {
        super::action(4, std::ptr::null(), std::ptr::null());
        super::ACTIONS.with_borrow_mut(|actions| {
            assert!(matches!(
                actions.pop(),
                Some(super::Action::Open(super::Route::Doctor))
            ));
        });
    }

    fn session(id: &str, state: AgentState, connected: bool) -> Session {
        Session {
            source: id.into(),
            id: id.into(),
            agent_state: Some(state),
            observers: BTreeMap::from([("fixture".into(), connected)]),
            observed: BTreeMap::from([("fixture".into(), 1)]),
            ..Session::default()
        }
    }

    fn feed_with(sessions: Vec<Session>, paused: Vec<String>) -> Feed {
        Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                sessions,
                paused,
                ..Snapshot::default()
            })),
            prompts: Rc::default(),
            tool_calls_revision: None,
            link: crate::feed::Link::Online,
            status: None,
            received: Some(1),
        }
    }

    #[test]
    fn only_verified_running_sessions_appear_in_the_panel() {
        let mut result = session("result", AgentState::Done, true);
        result.results.insert("reply".into(), false);
        let feed = feed_with(
            vec![
                session("paused", AgentState::Working, true),
                session("active", AgentState::Working, true),
                result,
                session("lost", AgentState::Working, false),
                session("blocked", AgentState::Blocked, true),
            ],
            vec!["paused".into()],
        );
        let data = summarize_with_prefs(&feed, Preferences::default(), false, Locale::Ko);
        assert_eq!(data["lead"]["kind"], "running");
        assert_eq!(data["lead"]["label"], "실행 중");
        assert_eq!(data["lead"]["count"], 1);
        assert_eq!(data["runningCount"], 1);
        assert!(data.get("issueLabel").is_none());
        assert!(!data.to_string().contains("관측 문제"));
        let rows = data["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["session"], "active");
        assert_eq!(rows[0]["kind"], "running");
    }

    #[test]
    fn non_running_sessions_never_override_lead_or_fill_rows() {
        let mut result = session("result", AgentState::Done, true);
        result.results.insert("reply".into(), false);
        let feed = feed_with(
            vec![
                session("blocked", AgentState::Blocked, true),
                result,
                session("lost", AgentState::Working, false),
            ],
            vec![],
        );
        let data = summarize_with_prefs(&feed, Preferences::default(), false, Locale::Ko);
        assert_eq!(data["lead"]["kind"], "idle");
        assert_eq!(data["lead"]["label"], "실행 중인 작업 없음");
        assert_eq!(data["lead"]["count"], 0);
        assert_eq!(data["lead"]["empty"], true);
        assert_eq!(data["runningCount"], 0);
        assert!(data.get("issueCount").is_none());
        assert_eq!(data["rows"], json!([]));

        assert!(data.get("showIssueIndicator").is_none());
        assert!(data["strings"].get("issueTooltip").is_none());
        assert!(data["strings"].get("issueA11y").is_none());
        assert_eq!(super::live_count(&feed.data, false), 0);
    }

    #[test]
    fn disconnected_collector_does_not_report_cached_work_as_live() {
        let feed = Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![
                    session("cached", AgentState::Working, true),
                    session("lost", AgentState::Working, false),
                ],
                ..Snapshot::default()
            })),
            prompts: Rc::default(),
            tool_calls_revision: None,
            link: crate::feed::Link::Retrying,
            status: Some("transport failure".into()),
            received: Some(1),
        };
        let data = summarize_with_prefs(&feed, Preferences::default(), false, Locale::Ko);
        assert_eq!(data["lead"]["kind"], "offline");
        assert_eq!(data["lead"]["label"], "상태 확인 불가");
        assert!(
            data["strings"]["sectionTitle"]
                .as_str()
                .unwrap()
                .contains('—')
        );
        assert!(
            !data["strings"]["headerCount"]
                .as_str()
                .unwrap()
                .contains('0')
        );
        assert_eq!(data["lead"]["empty"], true);
        assert_eq!(data["runningCount"], 0);
        assert!(data.get("issueCount").is_none());
        assert_eq!(data["rows"], json!([]));
    }

    #[test]
    fn honors_row_limit_and_show_metrics_preferences() {
        let sessions: Vec<_> = (0..6)
            .map(|index| {
                let mut s = session(&format!("Codex · {index}"), AgentState::Working, true);
                s.title = Some(format!("세션 {index}"));
                s.local = Some(aitm::telemetry::LocalDetails {
                    project: Some("/workspace/project".into()),
                    branch: Some("main".into()),
                    context: Some(84),
                    limit: Some(100),
                    ..Default::default()
                });
                s
            })
            .collect();
        let feed = feed_with(sessions, vec![]);

        let default_data = summarize_with_prefs(&feed, Preferences::default(), false, Locale::Ko);
        assert_eq!(default_data["runningCount"], 6);
        assert_eq!(default_data["rowLimit"], 4);
        let rows = default_data["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["title"], "project / 세션 0");
        assert_eq!(rows[0]["meta"], "Codex · main");
        assert_eq!(rows[0]["metric"], "! 84%");
        assert_eq!(rows[0]["warn"], true);

        let expanded_no_metrics = summarize_with_prefs(
            &feed,
            Preferences {
                row_limit: 6,
                show_metrics: false,
                hover_expand: false,
                ..Preferences::default()
            },
            false,
            Locale::Ko,
        );
        assert_eq!(expanded_no_metrics["runningCount"], 6);
        assert_eq!(expanded_no_metrics["rowLimit"], 6);
        assert_eq!(expanded_no_metrics["showMetrics"], false);
        assert_eq!(expanded_no_metrics["hover"], false);
        let rows = expanded_no_metrics["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 6);
        assert!(rows[0]["metric"].is_null());
        assert_eq!(rows[0]["warn"], false);
    }

    #[test]
    fn paused_sources_have_no_top_bar_alert() {
        let feed = Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                services: vec![aitm::Service {
                    discovery: None,
                    source: None,
                    name: "Codex · 자동 감지".into(),
                    connected: false,
                    sessions: 0,
                    at: 0,
                }],
                paused: vec!["Codex".into()],
                ..Snapshot::default()
            })),
            prompts: Rc::default(),
            tool_calls_revision: None,
            link: crate::feed::Link::Online,
            status: None,
            received: Some(1),
        };
        let data = summarize_with_prefs(&feed, Preferences::default(), false, Locale::Ko);
        assert_eq!(data["lead"]["label"], "실행 중인 작업 없음");
        assert_eq!(data["lead"]["empty"], true);
        assert_eq!(data["rows"], json!([]));
        assert!(data.get("issueCount").is_none());
    }

    #[test]
    fn passes_full_title_branch_and_model_to_the_notch() {
        let title = format!("{} 마지막 제목", "긴 세션 제목 ".repeat(25));
        let branch = "feature/".to_owned() + &"long-token".repeat(18);
        let mut s = session("Codex", AgentState::Working, true);
        s.title = Some(title.clone());
        s.local = Some(aitm::telemetry::LocalDetails {
            branch: Some(branch.clone()),
            model: Some("gpt-6.2".into()),
            ..Default::default()
        });
        let feed = feed_with(vec![s], vec![]);
        let data = summarize_with_prefs(&feed, Preferences::default(), false, Locale::Ko);
        assert_eq!(data["rows"][0]["title"], title);
        assert_eq!(
            data["rows"][0]["meta"],
            format!("Codex · {branch} · gpt-6.2")
        );
    }

    #[test]
    fn old_acknowledgements_and_paused_sessions_never_create_rows() {
        let mut acked_lost = session("acked-lost", AgentState::Working, false);
        acked_lost.acknowledged_issue = acked_lost.current_issue();

        let mut acked_with_result = session("acked-result", AgentState::Working, false);
        acked_with_result.acknowledged_issue = acked_with_result.current_issue();
        acked_with_result.results.insert("ans".into(), false);

        let paused_lost = session("paused-lost", AgentState::Working, false);
        let live_lost = session("live-lost", AgentState::Working, false);

        let feed = feed_with(
            vec![acked_lost, acked_with_result, paused_lost, live_lost],
            vec!["paused-lost".into()],
        );
        let data = summarize_with_prefs(&feed, Preferences::default(), false, Locale::Ko);
        assert_eq!(data["runningCount"], 0);
        assert!(data.get("issueCount").is_none());
        assert_eq!(data["lead"]["kind"], "idle");
        assert_eq!(data["rows"], json!([]));
    }

    #[test]
    fn english_summary_and_accessibility_only_report_running_work() {
        let mut running = session("s-run", AgentState::Working, true);
        running.title = Some("Build release".into());
        let lost_a = session("s-lost-a", AgentState::Working, false);
        let lost_b = session("s-lost-b", AgentState::Working, false);
        let feed = feed_with(vec![running, lost_a, lost_b], vec![]);

        let data = summarize_with_prefs(&feed, Preferences::default(), false, Locale::En);
        assert_eq!(data["locale"], "en");
        assert_eq!(data["lead"]["kind"], "running");
        assert_eq!(data["lead"]["label"], "Running");
        assert_eq!(data["lead"]["count"], 1);
        assert!(!data.to_string().to_lowercase().contains("issue"));
        assert_eq!(data["strings"]["menuTooltip"], "AITM · Running 1");
        assert_eq!(data["rows"][0]["status"], "Running");

        let single_issue = feed_with(vec![session("s-lost", AgentState::Working, false)], vec![]);
        let single_data =
            summarize_with_prefs(&single_issue, Preferences::default(), false, Locale::En);
        assert_eq!(single_data["lead"]["label"], "No running tasks");
        assert_eq!(single_data["lead"]["empty"], true);
        assert_eq!(single_data["rows"], json!([]));
    }

    #[test]
    fn preferences_round_trip_and_read_legacy_top_bar_files() {
        let dir = std::env::temp_dir().join(format!(
            "aitm-top-bar-prefs-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        // Empty directory yields defaults.
        assert_eq!(load_preferences_in(&dir), Preferences::default());

        // Legacy `top-bar` and `top-bar-hover` files remain backward-compatible.
        std::fs::write(dir.join("top-bar"), "capsule\n").unwrap();
        std::fs::write(dir.join("top-bar-hover"), "off\n").unwrap();
        let legacy = load_preferences_in(&dir);
        assert_eq!(legacy.mode, Mode::Capsule);
        assert_eq!(legacy.capsule_position, CapsulePosition::TopCenter);
        assert!(!legacy.hover_expand);
        assert!(
            serde_json::to_value(legacy)
                .unwrap()
                .get("show_issue_indicator")
                .is_none()
        );
        assert_eq!(legacy.row_limit, 4);
        assert!(legacy.show_metrics);

        // Structured preferences round-trip cleanly and sync legacy files.
        let custom = Preferences {
            mode: Mode::Auto,
            capsule_position: CapsulePosition::BottomRight,
            row_limit: 8,
            show_metrics: false,
            hover_expand: true,
        };
        save_preferences_in(&dir, custom).unwrap();
        assert_eq!(load_preferences_in(&dir), custom);
        assert_eq!(
            std::fs::read_to_string(dir.join("top-bar")).unwrap(),
            "auto"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("top-bar-hover")).unwrap(),
            "on"
        );

        let feed = feed_with(vec![], vec![]);
        for (index, position) in CapsulePosition::GRID.into_iter().flatten().enumerate() {
            let prefs = Preferences {
                mode: Mode::Capsule,
                capsule_position: position,
                ..custom
            };
            save_preferences_in(&dir, prefs).unwrap();
            let restored = load_preferences_in(&dir);
            assert_eq!(restored, prefs);
            let data = summarize_with_prefs(&feed, restored, false, Locale::En);
            assert_eq!(data["capsulePosition"], index);
        }
        for invalid in [
            json!("unknown"),
            json!(7),
            json!(null),
            json!({"bottom_left": null}),
            json!(false),
        ] {
            let raw = json!({"capsule_position": invalid, "mode": "auto", "row_limit": 8,
                             "show_metrics": false, "hover_expand": true});
            std::fs::write(dir.join(super::PREFS_FILE), raw.to_string()).unwrap();
            assert_eq!(
                load_preferences_in(&dir),
                Preferences {
                    capsule_position: CapsulePosition::TopCenter,
                    ..custom
                }
            );
        }

        // Out-of-bounds row_limit in JSON is normalized safely.
        std::fs::write(dir.join("top-bar-prefs.json"), r#"{"row_limit": 0}"#).unwrap();
        assert_eq!(load_preferences_in(&dir).row_limit, 4);

        // Partial JSON inherits legacy files for omitted keys, and invalid JSON falls back safely.
        std::fs::write(dir.join("top-bar"), "menu\n").unwrap();
        std::fs::write(dir.join("top-bar-hover"), "off\n").unwrap();
        std::fs::write(
            dir.join("top-bar-prefs.json"),
            r#"{"show_issue_indicator": false, "row_limit": 6}"#,
        )
        .unwrap();
        let partial = load_preferences_in(&dir);
        assert_eq!(partial.mode, Mode::Menu);
        assert!(!partial.hover_expand);
        assert!(
            serde_json::to_value(partial)
                .unwrap()
                .get("show_issue_indicator")
                .is_none()
        );
        assert_eq!(partial.row_limit, 6);
        assert!(partial.show_metrics);

        std::fs::write(dir.join("top-bar-prefs.json"), "not valid json").unwrap();
        let fallback = load_preferences_in(&dir);
        assert_eq!(fallback.mode, Mode::Menu);
        assert!(!fallback.hover_expand);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn capsule_grid_has_nine_distinct_accessible_names_in_each_locale() {
        for loc in Locale::ALL {
            let mut names = std::collections::BTreeSet::new();
            for position in CapsulePosition::GRID.into_iter().flatten() {
                let name = position.label_for(loc);
                assert!(!name.trim().is_empty() && names.insert(name));
            }
        }
    }

    #[test]
    fn live_count_and_running_order_match_summary_contract() {
        use super::live_count;
        use aitm::{Phase, Run};

        let mut older = session("run-old", AgentState::Working, true);
        older.progress = 100;
        let mut newer = session("run-new", AgentState::Working, true);
        newer.progress = 300;
        let mut middle = session("run-mid", AgentState::Working, true);
        middle.progress = 200;

        let mut failed = Session {
            source: "failed-run".into(),
            id: "failed-run".into(),
            observers: BTreeMap::from([("fixture".into(), true)]),
            ..Session::default()
        };
        failed.runs.insert(
            "r1".into(),
            Run {
                request: "q1".into(),
                phase: Phase::Failed,
                at: 2000,
                ..Run::default()
            },
        );

        let paused_running = session("paused-run", AgentState::Working, true);
        let feed = feed_with(
            vec![older, newer, middle, failed, paused_running],
            vec!["paused-run".into()],
        );

        assert_eq!(live_count(&feed.data, false), 3);
        assert_eq!(live_count(&feed.data, true), 0);

        let data = summarize_with_prefs(
            &feed,
            Preferences {
                row_limit: 3,
                ..Preferences::default()
            },
            false,
            Locale::En,
        );
        assert_eq!(data["runningCount"], 3);
        assert!(data.get("issueCount").is_none());
        let rows = data["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["session"], "run-new");
        assert_eq!(rows[1]["session"], "run-mid");
        assert_eq!(rows[2]["session"], "run-old");
    }

    #[test]
    fn all_eight_locales_emit_complete_strings_and_zero_hangul_outside_korean() {
        let has_hangul = |s: &str| s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c));
        let mut sessions = Vec::new();
        for idx in 0..6 {
            let mut active = session(&format!("Codex-{idx}"), AgentState::Working, true);
            active.title = Some(format!("Build pipeline {idx}"));
            active.local = Some(aitm::telemetry::LocalDetails {
                project: Some("/workspace/app".into()),
                branch: Some("main".into()),
                context: Some(84),
                limit: Some(100),
                ..Default::default()
            });
            sessions.push(active);
        }
        sessions.push(session("Claude", AgentState::Working, false));
        let feed = feed_with(sessions, vec![]);

        let required_string_keys = [
            "panelTitle",
            "notchPanelTitle",
            "menuA11y",
            "summaryA11y",
            "menuTooltip",
            "emptyMessage",
            "headerCount",
            "sectionTitle",
            "moreTitle",
            "collapseStatus",
            "topBarSettings",
            "explorerLabel",
            "openExplorer",
            "quitAitm",
        ];

        for loc in Locale::ALL {
            let data = summarize_with_prefs(&feed, Preferences::default(), false, loc);
            assert_eq!(data["locale"], loc.code());
            assert!(data["strings"].get("issueTooltip").is_none());
            assert!(data["strings"].get("issueA11y").is_none());
            let strings = data["strings"]
                .as_object()
                .expect("top_bar payload must include strings object");
            for key in required_string_keys {
                let val = strings
                    .get(key)
                    .and_then(|v| v.as_str())
                    .unwrap_or_else(|| panic!("missing strings.{key} for {loc:?}"));
                assert!(!val.trim().is_empty(), "empty strings.{key} for {loc:?}");
            }
            let rows = data["rows"].as_array().unwrap();
            assert_eq!(rows.len(), 4);
            assert!(
                rows[0]["a11y"]
                    .as_str()
                    .is_some_and(|a| !a.trim().is_empty()),
                "missing row a11y for {loc:?}"
            );
            let serialized = data.to_string();
            if loc != Locale::Ko {
                assert!(
                    !has_hangul(&serialized),
                    "unexpected Hangul in top_bar JSON for {loc:?}: {serialized}"
                );
            }
        }
    }
}
