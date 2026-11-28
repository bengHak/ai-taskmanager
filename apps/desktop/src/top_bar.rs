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
            Self::Off => "끔",
            Self::Auto => "자동",
            Self::Capsule => "플로팅 캡슐",
            Self::Menu => "메뉴 막대",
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
    last: Option<Value>,
}

enum Action {
    Open(Route),
    Quit,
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
    preference_path("top-bar-hover")
        .and_then(std::fs::read_to_string)
        .is_ok_and(|value| value.trim() == "on")
}

pub(super) fn set_hover(enabled: bool, c: &App) -> std::io::Result<()> {
    write_preference("top-bar-hover", if enabled { "on" } else { "off" })?;
    refresh(c.global::<Desktop>().feed.read(c));
    Ok(())
}

pub(super) fn refresh(feed: &Feed) {
    BAR.with_borrow_mut(|bar| {
        if !bar.mode.enabled() {
            unsafe { aitm_top_bar_close() };
            return;
        }
        let next = summarize(feed);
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
const GROUPS: [(usize, &str, &str, &str); 4] = [
    (0, "waiting", "확인 필요", "exclamationmark.bubble"),
    (3, "lost", "관측 문제", "bolt.slash"),
    (2, "result", "새 결과", "tray.full"),
    (1, "running", "실행 중", "waveform"),
];

fn summarize(feed: &Feed) -> Value {
    let mut groups: [Vec<&Session>; 5] = Default::default();
    if feed.status.is_none() {
        for s in &feed.data.sessions {
            if !feed.data.paused.contains(&s.source) {
                groups[monitor::category(s)].push(s);
            }
        }
    }
    let groups_info: Vec<_> = GROUPS
        .iter()
        .map(|(index, kind, label, icon)| {
            json!({"kind": kind, "label": label, "icon": icon, "count": groups[*index].len()})
        })
        .collect();
    let mut rows = Vec::with_capacity(12);
    for (index, kind, label, icon) in GROUPS {
        let group = &mut groups[index];
        monitor::sort_sessions(group);
        for s in group.iter().take(3) {
            rows.push(json!({
                "kind": kind,
                "icon": icon,
                "title": s.name().chars().take(120).collect::<String>(),
                "sourceLabel": s.source.split(" · ").next().unwrap_or(&s.source),
                "source": s.source,
                "session": s.id,
                "status": if s.observation_lost() || index == 2 { label } else { s.phase().label() },
            }));
        }
    }
    let lead = if feed.status.is_some() {
        if feed.received.is_none() {
            json!({"kind": "idle", "label": "수집기 연결 중", "compactLabel": "연결 중", "icon": "waveform", "count": 0})
        } else {
            json!({"kind": "lost", "label": "수집기 연결 끊김", "compactLabel": "연결 끊김", "icon": "bolt.slash", "count": 0})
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
            .all(|service| feed.data.paused.contains(&service.name))
    {
        json!({"kind": "idle", "label": "관측 일시 정지", "compactLabel": "일시 정지", "icon": "pause.circle", "count": 0})
    } else {
        json!({"kind": "idle", "label": "진행 중인 작업 없음", "compactLabel": "작업 없음", "icon": "waveform", "count": 0, "empty": true})
    };
    json!({"lead": lead, "groups": groups_info, "rows": rows, "hover": hover_enabled(),
        "reduced": std::env::var_os("AITM_REDUCED_MOTION").is_some()
            || aitm::ipc::dir().is_ok_and(|path| path.join("reduce-motion").is_file())})
}

pub(super) fn stop() {
    unsafe { aitm_top_bar_close() };
}

#[cfg(test)]
mod tests {
    use super::{Feed, Session, Snapshot, summarize};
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
            data: Rc::new(Snapshot {
                sessions: vec![
                    session("paused", AgentState::Working, true),
                    session("active", AgentState::Working, true),
                    result,
                    session("lost", AgentState::Working, false),
                    session("blocked", AgentState::Blocked, true),
                ],
                paused: vec!["paused".into()],
                ..Snapshot::default()
            }),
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
            data: Rc::new(Snapshot {
                sessions: vec![session("cached", AgentState::Working, true)],
                ..Snapshot::default()
            }),
            status: Some("transport failure".into()),
            received: Some(1),
        };
        let data = summarize(&feed);
        assert_eq!(data["lead"]["kind"], "lost");
        assert_eq!(data["lead"]["label"], "수집기 연결 끊김");
        assert_eq!(data["rows"], json!([]));
    }
}
