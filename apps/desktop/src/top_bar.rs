use super::*;
use serde_json::{Value, json};
use std::{cell::RefCell, ffi::CStr, os::raw::c_char, path::PathBuf};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[repr(u8)]
pub(super) enum Mode {
    #[default]
    Off,
    Auto,
    Capsule,
    Menu,
}

impl Mode {
    pub const ALL: [Self; 4] = [Self::Off, Self::Auto, Self::Capsule, Self::Menu];

    pub fn label(self) -> &'static str {
        match self {
            Self::Off => t("끔", "Off"),
            Self::Auto => t("자동", "Auto"),
            Self::Capsule => t("플로팅 캡슐", "Capsule"),
            Self::Menu => t("메뉴 막대", "Menu bar"),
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

    pub fn enabled(self) -> bool {
        self != Self::Off
    }
}

fn preference_path(name: &str) -> std::io::Result<PathBuf> {
    Ok(aitm::ipc::dir().map_err(std::io::Error::other)?.join(name))
}

thread_local! {
    static BAR: RefCell<Bar> = RefCell::new(Bar::new());
    static ACTIONS: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
}

struct Bar {
    mode: Mode,
    hover: bool,
    reduced: bool,
    closed: bool,
    last: Option<Value>,
}

enum Action {
    Open(Route),
    Quit,
}

fn read_hover_preference() -> bool {
    preference_path("top-bar-hover")
        .and_then(std::fs::read_to_string)
        .is_ok_and(|value| value.trim() == "on")
}

fn read_reduced_preference() -> bool {
    std::env::var_os("AITM_REDUCED_MOTION").is_some()
        || aitm::ipc::dir().is_ok_and(|path| path.join("reduce-motion").is_file())
}

impl Bar {
    fn new() -> Self {
        let value = preference_path("top-bar")
            .and_then(std::fs::read_to_string)
            .unwrap_or_default();
        Self {
            mode: Mode::ALL
                .into_iter()
                .find(|mode| mode.value() == value.trim())
                .unwrap_or_default(),
            hover: read_hover_preference(),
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
        1 => Action::Open(Route::Settings),
        2 => Action::Quit,
        3 if !source.is_null() && !session.is_null() => {
            // AppKit owns the two NUL-terminated strings through this callback.
            let source = unsafe { CStr::from_ptr(source) }.to_string_lossy();
            let session = unsafe { CStr::from_ptr(session) }.to_string_lossy();
            Action::Open(Route::Session((source.into_owned(), session.into_owned())))
        }
        _ => return,
    };
    ACTIONS.with_borrow_mut(|queue| queue.push(action));
}

pub(super) fn has_pending_actions() -> bool {
    ACTIONS.with_borrow(|queue| !queue.is_empty())
}

pub(super) fn needs_periodic_refresh() -> bool {
    BAR.with_borrow(|bar| bar.mode.enabled())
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

pub(super) fn mode() -> Mode {
    BAR.with_borrow(|bar| bar.mode)
}

pub(super) fn set_mode(mode: Mode, c: &App) -> std::io::Result<()> {
    write_preference("top-bar", mode.value())?;
    BAR.with_borrow_mut(|bar| {
        bar.mode = mode;
        bar.last = None;
    });
    refresh(c.global::<Desktop>().feed.read(c));
    Ok(())
}

fn write_preference(name: &str, value: &str) -> std::io::Result<()> {
    let path = preference_path(name)?;
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    std::fs::write(path, value)
}

pub(super) fn hover_enabled() -> bool {
    BAR.with_borrow(|bar| bar.hover)
}

pub(super) fn set_hover(enabled: bool, c: &App) -> std::io::Result<()> {
    write_preference("top-bar-hover", if enabled { "on" } else { "off" })?;
    BAR.with_borrow_mut(|bar| {
        bar.hover = enabled;
        bar.last = None;
    });
    refresh(c.global::<Desktop>().feed.read(c));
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
    BAR.with_borrow_mut(|bar| {
        if !bar.mode.enabled() {
            if !bar.closed {
                unsafe { aitm_top_bar_close() };
                bar.closed = true;
            }
            return;
        }
        bar.closed = false;
        let next = summarize_with(feed, bar.hover, bar.reduced);
        if bar.last.as_ref() == Some(&next) {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(&next) else {
            return;
        };
        unsafe { aitm_top_bar_update(bar.mode as u8, bytes.as_ptr(), bytes.len(), action) };
        bar.last = Some(next);
    });
}

// Keep the monitor's classification and sort order. Compact display uses a different
// presentation order so an action or a broken connection surfaces before routine work.
const ROW_LIMIT: usize = 4;
fn top_bar_groups(loc: Locale) -> [(usize, &'static str, &'static str, &'static str); 4] {
    [
        (
            0,
            "waiting",
            loc.pick("응답 필요", "Needs Response"),
            "exclamationmark.bubble",
        ),
        (
            3,
            "lost",
            loc.pick("관측 문제", "Observation Issues"),
            "bolt.slash",
        ),
        (
            2,
            "result",
            loc.pick("미확인 결과", "Unread Results"),
            "tray.full",
        ),
        (1, "running", loc.pick("실행 중", "Running"), "waveform"),
    ]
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
                loc.pick("방금", "Just now").into()
            } else {
                let span = elapsed_for(age, loc);
                if loc.is_en() {
                    format!("{span} ago")
                } else {
                    format!("{span} 전")
                }
            }
        }),
        false,
    )
}

#[cfg(test)]
pub(super) fn summarize(feed: &Feed) -> Value {
    let (hover, reduced) = BAR.with_borrow(|bar| (bar.hover, bar.reduced));
    summarize_with_locale(feed, hover, reduced, locale())
}

fn summarize_with(feed: &Feed, hover: bool, reduced: bool) -> Value {
    summarize_with_locale(feed, hover, reduced, locale())
}

fn summarize_with_locale(feed: &Feed, hover: bool, reduced: bool, loc: Locale) -> Value {
    let at = now();
    let mut groups: [Vec<&Session>; 5] = Default::default();
    if feed.status.is_none() {
        for s in feed.data.sessions.iter() {
            if !feed.data.is_paused(&s.source) {
                groups[monitor::category(s)].push(s.as_ref());
            }
        }
    }
    let group_defs = top_bar_groups(loc);
    let groups_info: Vec<_> = group_defs
        .iter()
        .map(|(index, kind, label, icon)| {
            json!({"kind": kind, "label": label, "icon": icon, "count": groups[*index].len()})
        })
        .collect();
    let mut rows = Vec::with_capacity(group_defs.len() * ROW_LIMIT);
    for (index, kind, _, icon) in group_defs {
        let group = &mut groups[index];
        monitor::sort_sessions(group);
        for s in group.iter().take(ROW_LIMIT) {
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
            let (metric, warn) = row_metric(s, at, loc);
            let status_text = if index == 2 {
                let count = unread_count(s);
                if loc.is_en() {
                    format!("{count} unread")
                } else {
                    format!("미확인 {count}건")
                }
            } else if s.observation_lost() {
                loc.pick("관측 끊김", "Disconnected").into()
            } else {
                monitor::waiting_reason_for(s, loc)
                    .unwrap_or(s.phase().label_for(loc))
                    .into()
            };
            rows.push(json!({
                "kind": kind,
                "icon": icon,
                "title": session_label(s),
                "meta": meta,
                "source": s.source,
                "session": s.id,
                "status": status_text,
                "metric": metric,
                "warn": warn,
            }));
        }
    }
    let lead = if feed.status.is_some() {
        if feed.received.is_none() {
            json!({"kind": "idle", "label": loc.pick("수집기 연결 중", "Connecting to collector"), "icon": "waveform", "count": 0})
        } else {
            json!({"kind": "lost", "label": loc.pick("수집기 연결 끊김", "Collector offline"), "icon": "bolt.slash", "count": 0})
        }
    } else if let Some(group) = groups_info
        .iter()
        .find(|g| g["count"].as_u64().unwrap_or(0) > 0)
    {
        group.clone()
    } else if !feed.data.paused.is_empty()
        && feed
            .data
            .services
            .iter()
            .all(|service| feed.data.is_paused(service.source_name()))
    {
        json!({"kind": "idle", "label": loc.pick("관측 일시 정지", "Observation paused"), "icon": "pause.circle", "count": 0})
    } else {
        json!({"kind": "idle", "label": loc.pick("진행 중인 작업 없음", "No active tasks"), "icon": "waveform", "count": 0, "empty": true})
    };
    json!({"locale": loc.code(), "lead": lead, "groups": groups_info, "rows": rows, "rowLimit": ROW_LIMIT, "hover": hover, "reduced": reduced})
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
    use super::{Feed, Session, Snapshot, feed::FeedSnapshot, summarize};
    use aitm::AgentState;
    use serde_json::json;
    use std::{collections::BTreeMap, rc::Rc};

    fn session(id: &str, state: AgentState, connected: bool) -> Session {
        Session {
            source: id.into(),
            id: id.into(),
            agent_state: Some(state),
            observers: BTreeMap::from([("fixture".into(), connected)]),
            ..Session::default()
        }
    }

    #[test]
    fn chooses_attention_and_keeps_each_group_available() {
        let mut result = session("result", AgentState::Done, true);
        result.results.insert("reply".into(), false);
        let feed = Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![
                    session("paused", AgentState::Working, true),
                    session("active", AgentState::Working, true),
                    result,
                    session("lost", AgentState::Working, false),
                    session("blocked", AgentState::Blocked, true),
                ],
                paused: vec!["paused".into()],
                ..Snapshot::default()
            })),
            prompts: Rc::default(),
            status: None,
            received: Some(1),
        };
        let data = summarize(&feed);
        assert_eq!(data["lead"]["kind"], "waiting");
        assert_eq!(data["groups"][3]["count"], 1);
        let rows = data["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["session"], "blocked");
        assert_eq!(rows[1]["session"], "lost");
        assert_eq!(rows[2]["session"], "result");
        assert_eq!(rows[3]["session"], "active");
    }

    #[test]
    fn disconnected_collector_does_not_report_cached_work_as_live() {
        let feed = Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![session("cached", AgentState::Working, true)],
                ..Snapshot::default()
            })),
            prompts: Rc::default(),
            status: Some("transport failure".into()),
            received: Some(1),
        };
        let data = summarize(&feed);
        assert_eq!(data["lead"]["kind"], "lost");
        assert_eq!(data["lead"]["label"], "수집기 연결 끊김");
        assert_eq!(data["rows"], json!([]));
    }

    #[test]
    fn summarizes_context_and_keeps_overflow_in_group_totals() {
        let sessions = (0..6)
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
        let feed = Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                sessions,
                ..Snapshot::default()
            })),
            prompts: Rc::default(),
            status: None,
            received: Some(1),
        };
        let data = summarize(&feed);
        assert_eq!(data["groups"][3]["count"], 6);
        let rows = data["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0]["title"], "project / 세션 0");
        assert_eq!(rows[0]["meta"], "Codex · main");
        assert_eq!(rows[0]["metric"], "! 84%");
        assert_eq!(rows[0]["warn"], true);
    }

    #[test]
    fn paused_uses_the_service_source() {
        let feed = Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                services: vec![aitm::Service {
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
            status: None,
            received: Some(1),
        };
        assert_eq!(summarize(&feed)["lead"]["label"], "관측 일시 정지");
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
        let feed = Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![s],
                ..Snapshot::default()
            })),
            prompts: Rc::default(),
            status: None,
            received: Some(1),
        };
        let data = summarize(&feed);
        assert_eq!(data["rows"][0]["title"], title);
        assert_eq!(
            data["rows"][0]["meta"],
            format!("Codex · {branch} · gpt-6.2")
        );
    }

    #[test]
    fn acknowledged_issues_leave_top_bar_lost_group_and_preserve_unread_results() {
        let mut acked_lost = session("acked-lost", AgentState::Working, false);
        acked_lost.acknowledged_issue = acked_lost.current_issue();

        let mut acked_with_result = session("acked-result", AgentState::Working, false);
        acked_with_result.acknowledged_issue = acked_with_result.current_issue();
        acked_with_result.results.insert("ans".into(), false);

        let feed = Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![acked_lost, acked_with_result],
                ..Snapshot::default()
            })),
            prompts: Rc::default(),
            status: None,
            received: Some(1),
        };
        let data = summarize(&feed);
        // GROUPS order in top_bar is: 0=waiting, 1=lost, 2=result, 3=running.
        assert_eq!(data["groups"][1]["kind"], "lost");
        assert_eq!(data["groups"][1]["count"], 0);
        assert_eq!(data["groups"][2]["kind"], "result");
        assert_eq!(data["groups"][2]["count"], 1);
        assert_eq!(data["lead"]["kind"], "result");
        let rows = data["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["session"], "acked-result");
        assert_eq!(rows[0]["status"], "미확인 1건");
    }

    #[test]
    fn english_locale_summary_emits_locale_and_english_labels() {
        use super::{Locale, summarize_with_locale};
        let mut waiting = session("s-wait", AgentState::Blocked, true);
        waiting.title = Some("Fix login error".into());
        let feed = Feed {
            data: Rc::new(FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![waiting],
                ..Snapshot::default()
            })),
            prompts: Rc::default(),
            status: None,
            received: Some(1),
        };
        let data = summarize_with_locale(&feed, false, false, Locale::En);
        assert_eq!(data["locale"], "en");
        assert_eq!(data["lead"]["label"], "Needs Response");
        assert_eq!(data["groups"][0]["label"], "Needs Response");
        assert_eq!(data["rows"][0]["status"], "Blocked");
    }
}
