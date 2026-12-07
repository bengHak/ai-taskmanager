pub use aitm::locale::{Locale, current as locale, t};

pub fn elapsed(ms: i64) -> String {
    elapsed_for(ms, locale())
}

pub fn elapsed_for(ms: i64, loc: Locale) -> String {
    let sec = ms.max(0) / 1000;
    match loc {
        Locale::Ko => {
            if sec >= 3600 {
                format!("{}시간 {}분", sec / 3600, sec % 3600 / 60)
            } else if sec >= 60 {
                format!("{}분 {}초", sec / 60, sec % 60)
            } else {
                format!("{sec}초")
            }
        }
        Locale::En => {
            if sec >= 3600 {
                let h = sec / 3600;
                let m = sec % 3600 / 60;
                if m == 0 {
                    format!("{h}h")
                } else {
                    format!("{h}h {m}m")
                }
            } else if sec >= 60 {
                let m = sec / 60;
                let s = sec % 60;
                if s == 0 {
                    format!("{m}m")
                } else {
                    format!("{m}m {s}s")
                }
            } else {
                format!("{sec}s")
            }
        }
    }
}

pub fn display_resource_name(name: &str) -> std::borrow::Cow<'_, str> {
    display_resource_name_for(name, locale())
}

pub fn display_resource_name_for(name: &str, loc: Locale) -> std::borrow::Cow<'_, str> {
    if loc.is_en() && name == "Chrome 전체" {
        std::borrow::Cow::Borrowed("Chrome (all)")
    } else {
        std::borrow::Cow::Borrowed(name)
    }
}

pub fn display_service_name(name: &str) -> std::borrow::Cow<'_, str> {
    display_service_name_for(name, locale())
}

pub fn display_service_name_for(name: &str, loc: Locale) -> std::borrow::Cow<'_, str> {
    if loc.is_en() {
        if let Some(prefix) = name.strip_suffix(" · 자동 감지") {
            return std::borrow::Cow::Owned(format!("{prefix} · Auto-discovered"));
        }
        if let Some(prefix) = name.strip_suffix(" · 예시") {
            return std::borrow::Cow::Owned(format!("{prefix} · Demo"));
        }
    }
    std::borrow::Cow::Borrowed(name)
}

fn translate_ko_phase_label(ko: &str) -> Option<&'static str> {
    Some(match ko {
        "실행 중" => "Running",
        "활성 실행 없음" => "No active run",
        "에이전트 대기" => "Agent waiting",
        "진행 차단" => "Blocked",
        "관측됨" => "Observed",
        "요청 제출" => "Submitted",
        "응답 생성" => "Generating",
        "도구 실행" => "Running tool",
        "확인 대기" => "Waiting",
        "결과 준비" => "Result ready",
        "완료" => "Completed",
        "실패" => "Failed",
        "중단" => "Interrupted",
        "관측 공백" => "Observation gap",
        _ => return None,
    })
}

pub fn display_evidence(text: &str) -> std::borrow::Cow<'_, str> {
    display_evidence_for(text, locale())
}

pub fn display_evidence_for(text: &str, loc: Locale) -> std::borrow::Cow<'_, str> {
    if !loc.is_en() {
        return std::borrow::Cow::Borrowed(text);
    }
    let translated = match text {
        "예시 데이터" => Some("Sample data"),
        "수집기 재시작" => Some("Collector restarted"),
        "브라우저 관측 신호 만료" => Some("Browser observer signal expired"),
        "사용자 관측 중지" => Some("Observation paused by user"),
        "관측기 신호 만료" => Some("Observer signal expired"),
        "자동 감지 신호 만료" => Some("Auto-discovery signal expired"),
        "화면 관측 · 재연결 시 발견" => Some("DOM observation · found on reconnect"),
        "화면 관측" => Some("DOM observation"),
        "구조화 이벤트" => Some("Structured event"),
        "관측 세대 변경 또는 이벤트 누락" => {
            Some("Observer epoch changed or events missed")
        }
        "로컬 세션 자동 감지" => Some("Local session auto-discovery"),
        "로컬 세션 자동 감지 · 보조 수집기" => {
            Some("Local session auto-discovery · helper")
        }
        "로컬 세션 자동 감지 · Gateway / Orca" => {
            Some("Local session auto-discovery · Gateway / Orca")
        }
        "로컬 세션 자동 감지 · Codex / Orca" => {
            Some("Local session auto-discovery · Codex / Orca")
        }
        "로컬 세션 자동 감지 · Antigravity / Orca" => {
            Some("Local session auto-discovery · Antigravity / Orca")
        }
        "Orca 상태 목록에서 완료 확인" => Some("Confirmed completed in Orca status list"),
        _ => None,
    };
    if let Some(en) = translated {
        return std::borrow::Cow::Borrowed(en);
    }
    for (prefix, en_source) in [
        ("Codex 로컬 기록에서 턴 ", "Codex local log"),
        ("Antigravity 로컬 기록에서 턴 ", "Antigravity local log"),
        ("Orca 세션 기록에서 턴 ", "Orca session log"),
    ] {
        if let Some(rest) = text.strip_prefix(prefix)
            && let Some(phase_ko) = rest.strip_suffix(" 확인")
            && let Some(phase_en) = translate_ko_phase_label(phase_ko)
        {
            return std::borrow::Cow::Owned(format!(
                "Turn {} confirmed in {en_source}",
                phase_en.to_lowercase()
            ));
        }
    }
    std::borrow::Cow::Borrowed(text)
}

pub fn display_operation(text: &str) -> std::borrow::Cow<'_, str> {
    display_operation_for(text, locale())
}

pub fn display_operation_for(text: &str, loc: Locale) -> std::borrow::Cow<'_, str> {
    if !loc.is_en() {
        return std::borrow::Cow::Borrowed(text);
    }
    if let Some(tool) = text.strip_prefix("도구 호출 · ") {
        return std::borrow::Cow::Owned(format!("Tool call · {tool}"));
    }
    match text {
        "턴 시작" => return std::borrow::Cow::Borrowed("Turn started"),
        "턴 완료" => return std::borrow::Cow::Borrowed("Turn completed"),
        "턴 중단" => return std::borrow::Cow::Borrowed("Turn aborted"),
        "Orca 완료 확인" => return std::borrow::Cow::Borrowed("Orca completion verified"),
        _ => {}
    }
    if let Some(phase_ko) = text.strip_prefix("턴 ")
        && let Some(phase_en) = translate_ko_phase_label(phase_ko)
    {
        return std::borrow::Cow::Owned(format!("Turn {}", phase_en.to_lowercase()));
    }
    std::borrow::Cow::Borrowed(text)
}
pub fn tokens(n: u64) -> String {
    if n < 1000 {
        return n.to_string();
    }
    let (div, unit) = if n >= 1_000_000 {
        (1_000_000., "M")
    } else {
        (1000., "k")
    };
    let rounded = format!("{:.1}", n as f64 / div);
    format!("{}{unit}", rounded.trim_end_matches(".0"))
}
pub fn exact_tokens(n: u64) -> String {
    let digits = n.to_string();
    digits
        .chars()
        .enumerate()
        .fold(String::new(), |mut out, (i, c)| {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push(',');
            }
            out.push(c);
            out
        })
}
pub fn clock(t: i64) -> String {
    chrono::DateTime::from_timestamp_millis(t)
        .map(|d| {
            d.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}
use super::*;
pub const BG: u32 = 0x10141a;
pub const SURFACE_DIM: u32 = 0x12171e;
pub const SURFACE: u32 = 0x141920;
#[cfg(target_os = "macos")]
pub const ELEVATED: u32 = 0x181f28;
#[cfg(target_os = "macos")]
pub const HEADER_ELEVATED: u32 = 0x182029;
pub const RAISED: u32 = 0x1b222b;
pub const KBD_BG: u32 = 0x1c242e;
pub const TRACK: u32 = 0x202934;
pub const HOVER: u32 = 0x202a33;
pub const SELECTED: u32 = 0x1c3439;
pub const BORDER_SUBTLE: u32 = 0x242e39;
pub const LINE: u32 = 0x26303c;
pub const BORDER_CARD: u32 = 0x28323f;
pub const BORDER_NODE: u32 = 0x2d3845;
pub const CONTROL_BORDER: u32 = 0x354352;
pub const EDGE_IDLE: u32 = 0x4c5c6e;
pub const ACCENT: u32 = 0x78ddd1;
#[cfg(target_os = "macos")]
pub const ACCENT_INK: u32 = 0x0d1419;
pub const TEXT: u32 = 0xeaf0f4;
pub const TEXT_SOFT: u32 = 0xdce6ee;
pub const SUB: u32 = 0xc2cfd9;
pub const PROMPT: u32 = 0x97a8b6;
pub const MUTED: u32 = 0x8697a7;
pub const DIM: u32 = 0x738494;
pub const GREEN: u32 = 0x57d49a;
pub const GREEN_SOFT: u32 = 0x85e8ba;
pub const BLUE: u32 = 0x57d3f5;
pub const VIOLET: u32 = 0xb3b8f9;
pub const VIOLET_SOFT: u32 = 0xced2fc;
pub const AMBER: u32 = 0xf0b24a;
pub const AMBER_SOFT: u32 = 0xf7cc7d;
pub const RED: u32 = 0xef7379;
pub const RED_SOFT: u32 = 0xf9a8ac;

pub fn session_folder_prefix(s: &Session) -> Option<&str> {
    let project = s.local.as_ref()?.project.as_deref()?;
    let folder = std::path::Path::new(project.trim())
        .file_name()?
        .to_str()?
        .trim();
    if folder.is_empty() || folder.chars().any(char::is_control) {
        return None;
    }
    let already_prefixed = s
        .name()
        .strip_prefix(folder)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(" · ") || rest.starts_with(" / "));
    (!already_prefixed).then_some(folder)
}

pub fn session_label(s: &Session) -> String {
    match session_folder_prefix(s) {
        Some(folder) => format!("{folder} / {}", s.name()),
        None => s.name().to_owned(),
    }
}

pub fn parent_session<'a>(data: &'a feed::FeedSnapshot, session: &Session) -> Option<&'a Session> {
    let parent = session.parent_id()?;
    data.get_session(&session.source, parent)
}

pub fn parent_caption(data: &feed::FeedSnapshot, session: &Session) -> Option<String> {
    parent_caption_for(data, session, locale())
}

pub fn parent_caption_for(
    data: &feed::FeedSnapshot,
    session: &Session,
    loc: Locale,
) -> Option<String> {
    let id = session.parent_id()?;
    let name = parent_session(data, session).map_or_else(
        || {
            let short = id.get(..12).unwrap_or(id);
            let suffix = if short.len() < id.len() { "…" } else { "" };
            format!("{short}{suffix} · {}", loc.pick("미관측", "unobserved"))
        },
        session_label,
    );
    Some(format!("{} · {name}", loc.pick("상위 세션", "Parent")))
}

pub fn unread_count(session: &Session) -> usize {
    session
        .results
        .values()
        .filter(|&&checked| !checked)
        .count()
}

pub fn source_label(s: &Session) -> &str {
    s.browser_site().unwrap_or(&s.source)
}

pub fn branch_label(s: &Session) -> Option<&str> {
    s.local
        .as_ref()?
        .branch
        .as_deref()
        .filter(|branch| !branch.trim().is_empty())
}

pub fn tone(p: Phase) -> u32 {
    match p {
        Phase::Active | Phase::Generating | Phase::Submitted => GREEN,
        Phase::Waiting | Phase::Blocked | Phase::AgentWaiting => AMBER,
        Phase::Tool => VIOLET,
        Phase::Completed | Phase::Ready => BLUE,
        Phase::Gap | Phase::Failed | Phase::Interrupted => RED,
        _ => MUTED,
    }
}
pub fn soft_color(c: u32) -> u32 {
    match c {
        GREEN => GREEN_SOFT,
        VIOLET => VIOLET_SOFT,
        AMBER => AMBER_SOFT,
        RED => RED_SOFT,
        BLUE => BLUE,
        _ => SUB,
    }
}
pub fn soft_tone(p: Phase) -> u32 {
    soft_color(tone(p))
}
pub fn tint(c: u32, alpha: f32) -> Rgba {
    let base = rgb(c);
    Rgba {
        r: base.r,
        g: base.g,
        b: base.b,
        a: alpha,
    }
}
pub fn wash(c: u32) -> Rgba {
    let c = rgb(c);
    Rgba {
        r: c.r * 0.13 + 0.08,
        g: c.g * 0.13 + 0.10,
        b: c.b * 0.13 + 0.13,
        a: 1.,
    }
}
pub fn mono_font() -> &'static str {
    if cfg!(target_os = "windows") {
        "Consolas"
    } else {
        "Menlo"
    }
}
pub fn tabular() -> FontFeatures {
    static TABULAR: std::sync::LazyLock<FontFeatures> =
        std::sync::LazyLock::new(|| FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])));
    TABULAR.clone()
}
pub fn row() -> Div {
    div().flex().flex_row().items_center().gap(px(8.))
}
pub fn col() -> Div {
    div().flex().flex_col().min_w_0().min_h_0()
}
// Repeated labels in an event list need distinct AccessKit nodes. Key them by
// render site and occurrence so changing a metric updates its existing node.
thread_local! {
    static TEXT_SITES: std::cell::RefCell<std::collections::HashMap<&'static std::panic::Location<'static>, (SharedString, u64)>> = std::cell::RefCell::new(std::collections::HashMap::new());
    static ICON_PATHS: std::cell::RefCell<std::collections::HashMap<&'static str, SharedString>> = std::cell::RefCell::new(std::collections::HashMap::new());
}
pub fn begin_text_frame() {
    TEXT_SITES.with_borrow_mut(|sites| {
        for (_, count) in sites.values_mut() {
            *count = 0;
        }
    });
}
#[track_caller]
pub fn txt(t: impl Into<SharedString>, sz: f32, c: u32) -> Div {
    let site = std::panic::Location::caller();
    let (key, n) = TEXT_SITES.with_borrow_mut(|sites| {
        let entry = sites.entry(site).or_insert_with(|| {
            (
                SharedString::from(format!("{}:{}:{}", site.file(), site.line(), site.column())),
                0,
            )
        });
        entry.1 += 1;
        (entry.0.clone(), entry.1)
    });
    let id = ElementId::NamedInteger(key, n);
    div()
        .flex_none()
        .text_size(px(sz))
        .text_color(rgb(c))
        .child(Text::new(id, t.into()))
}
#[track_caller]
pub fn mono(t: impl Into<SharedString>, sz: f32, c: u32) -> Div {
    txt(t, sz, c)
        .font_family(mono_font())
        .font_features(tabular())
}
pub fn title(t: impl Into<SharedString>) -> Div {
    txt(t, 18., TEXT).font_weight(FontWeight::SEMIBOLD)
}
pub fn dot(c: u32) -> Div {
    div().flex_none().size(px(7.)).rounded_full().bg(rgb(c))
}
pub fn line() -> Div {
    div().h(px(1.)).w_full().flex_none().bg(rgb(LINE))
}
pub fn kbd(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .min_w(px(22.))
        .h(px(22.))
        .px(px(6.))
        .rounded(px(5.))
        .bg(rgb(KBD_BG))
        .border_1()
        .border_color(rgb(CONTROL_BORDER))
        .child(mono(text, 11., SUB).font_weight(FontWeight::SEMIBOLD))
}
fn aitm_logo_image() -> std::sync::Arc<Image> {
    static LOGO: std::sync::LazyLock<std::sync::Arc<Image>> = std::sync::LazyLock::new(|| {
        std::sync::Arc::new(Image::from_bytes(
            ImageFormat::Png,
            include_bytes!("../assets/icon/preview.png").to_vec(),
        ))
    });
    LOGO.clone()
}
pub fn aitm_logo(size: f32) -> Div {
    // preview.png carries ~10% macOS Dock icon padding around the squircle;
    // scaling 1.24x inside an overflow-clipped square renders it edge-to-edge.
    div()
        .size(px(size))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px((size * 0.25).round()))
        .overflow_hidden()
        .child(
            img(ImageSource::Image(aitm_logo_image()))
                .size(px(size * 1.24))
                .flex_none(),
        )
}
pub fn icon_badge(icon: &'static str, color: u32, box_size: f32, icon_size: f32) -> Div {
    div()
        .size(px(box_size))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .bg(tint(color, 0.14))
        .child(glyph(icon, color, icon_size))
}
pub fn phase_icon(phase: Phase, lost: bool, unread: bool, s: &Session) -> &'static str {
    if lost || matches!(phase, Phase::Gap | Phase::Failed | Phase::Interrupted) {
        "unplug"
    } else if matches!(phase, Phase::Waiting | Phase::Blocked) {
        "circle-alert"
    } else if unread {
        "inbox"
    } else if phase == Phase::Tool {
        "cpu"
    } else if matches!(phase, Phase::Active | Phase::Generating | Phase::Submitted) {
        "activity"
    } else if s.browser_site().is_some() {
        "globe"
    } else {
        "terminal"
    }
}
pub fn status_pill(label: impl Into<SharedString>, color: u32, with_dot: bool) -> Div {
    row()
        .flex_none()
        .px(px(10.))
        .py(px(4.))
        .gap(px(6.))
        .rounded_full()
        .bg(tint(color, 0.16))
        .border_1()
        .border_color(tint(color, 0.40))
        .when(with_dot, |pill| pill.child(dot(color)))
        .child(txt(label, 12., color).font_weight(FontWeight::SEMIBOLD))
}
pub fn source_badge(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(7.))
        .bg(rgb(HEADER_ELEVATED))
        .border_1()
        .border_color(rgb(CONTROL_BORDER))
        .child(mono(text, 12., SUB).font_weight(FontWeight::SEMIBOLD))
}
pub fn origin_pill(icon: &'static str, icon_color: u32, text: impl Into<SharedString>) -> Div {
    row()
        .flex_none()
        .h(px(26.))
        .px(px(9.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(rgb(BG))
        .border_1()
        .border_color(rgb(CONTROL_BORDER))
        .child(glyph(icon, icon_color, 13.))
        .child(mono(text, 11.5, SUB).max_w(px(260.)).truncate())
}
pub fn verified_browser_origin(s: &Session) -> Option<String> {
    let url = aitm::navigation::verified_conversation_url(s)?;
    let host = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?
        .split('/')
        .next()?;
    Some(format!("Chrome · {host}"))
}
pub fn table_heading() -> Div {
    row()
        .flex_none()
        .h(px(34.))
        .bg(rgb(SURFACE_DIM))
        .border_b_1()
        .border_color(rgb(BORDER_SUBTLE))
}

pub fn tag(text: impl Into<SharedString>, color: u32) -> Div {
    txt(text, 11., color)
        .px(px(6.))
        .py(px(2.))
        .rounded(px(5.))
        .bg(tint(color, 0.14))
}
pub fn pair(k: impl Into<SharedString>, v: impl Into<SharedString>) -> Div {
    let key_width = if locale().is_en() { 108. } else { 92. };
    row()
        .flex_none()
        .py(px(3.))
        .items_start()
        .child(txt(k, 12., MUTED).w(px(key_width)).flex_none())
        .child(txt(v, 13., TEXT).flex_1().min_w_0())
}
pub fn section(t: impl Into<SharedString>) -> Div {
    txt(t, 13., TEXT)
        .flex_none()
        .font_weight(FontWeight::SEMIBOLD)
        .mt(px(12.))
        .mb(px(4.))
}
pub fn tip(t: impl Into<SharedString>) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let t = t.into();
    move |w, c| gpui::component::tooltip::Tooltip::new(t.clone()).build(w, c)
}
pub fn glyph(name: &'static str, c: u32, s: f32) -> Svg {
    let path = ICON_PATHS.with_borrow_mut(|paths| {
        paths
            .entry(name)
            .or_insert_with(|| SharedString::from(format!("icons/{name}.svg")))
            .clone()
    });
    svg().path(path).size(px(s)).flex_none().text_color(rgb(c))
}
pub type Control = Stateful<Div>;
pub fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
    c: &Context<Board>,
    f: impl Fn(&mut Board, &mut Window, &mut Context<Board>) + 'static,
) -> Control {
    let label = label.into();
    control(id, label.clone(), on, c, f)
        .px(px(11.))
        .child(label)
}
pub fn primary_cta(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    icon: Option<&'static str>,
    c: &Context<Board>,
    f: impl Fn(&mut Board, &mut Window, &mut Context<Board>) + 'static,
) -> Control {
    let label = label.into();
    raw_control(id, label.clone(), true, c, f)
        .h(px(34.))
        .px(px(13.))
        .gap(px(7.))
        .rounded(px(9.))
        .bg(rgb(SELECTED))
        .border_1()
        .border_color(rgb(ACCENT))
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(ACCENT))
        .hover(|s| s.bg(tint(ACCENT, 0.24)).text_color(rgb(ACCENT)))
        .when_some(icon, |btn, name| btn.child(glyph(name, ACCENT, 14.)))
        .child(label)
}
pub fn raw_control(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
    c: &Context<Board>,
    f: impl Fn(&mut Board, &mut Window, &mut Context<Board>) + 'static,
) -> Control {
    let id = id.into();
    let handler = std::rc::Rc::new(f);
    let accessible = handler.clone();
    let entity = c.weak_entity();
    row()
        .id(id.clone())
        .accessibility_id(id)
        .role(Role::Button)
        .aria_label(label)
        .focusable()
        .tab_stop(true)
        .focus_visible(|s| s.border_color(rgb(ACCENT)))
        .h(px(30.))
        .flex_none()
        .rounded(px(8.))
        .border_1()
        .border_color(if on {
            tint(ACCENT, 0.55)
        } else {
            rgb(CONTROL_BORDER)
        })
        .bg(rgb(if on { SELECTED } else { RAISED }))
        .text_size(px(12.))
        .font_weight(if on {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(rgb(if on { ACCENT } else { TEXT_SOFT }))
        .cursor_pointer()
        .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
            let _ = entity.update(c, |b, c| {
                accessible(b, w, c);
                c.notify();
            });
        })
        .on_click(c.listener(move |b, _, w, c| {
            handler(b, w, c);
            c.notify();
        }))
}
pub fn control(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on: bool,
    c: &Context<Board>,
    f: impl Fn(&mut Board, &mut Window, &mut Context<Board>) + 'static,
) -> Control {
    raw_control(id, label, on, c, f).hover(move |s| {
        if on {
            s.bg(tint(ACCENT, 0.22)).text_color(rgb(ACCENT))
        } else {
            s.bg(rgb(HOVER)).text_color(rgb(TEXT))
        }
    })
}
pub fn scroll_content() -> Div {
    col().w_full().gap(px(5.)).px(px(18.)).py(px(12.))
}
pub fn scroll(id: &'static str, content: Div) -> Stateful<Div> {
    // Block layout lets the content measure its full height inside the viewport.
    div()
        .id(id)
        .min_h_0()
        .min_w_0()
        .flex_1()
        .overflow_y_scroll()
        .child(content)
}
pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

#[cfg(test)]
mod tests {
    use super::{
        Locale, display_evidence_for, display_operation_for, display_resource_name_for,
        display_service_name_for, elapsed_for,
    };

    #[test]
    fn elapsed_for_formats_korean_and_english_cleanly() {
        assert_eq!(elapsed_for(5_000, Locale::Ko), "5초");
        assert_eq!(elapsed_for(5_000, Locale::En), "5s");
        assert_eq!(elapsed_for(120_000, Locale::En), "2m");
        assert_eq!(elapsed_for(170_000, Locale::En), "2m 50s");
        assert_eq!(elapsed_for(170_000, Locale::Ko), "2분 50초");
        assert_eq!(elapsed_for(3_600_000, Locale::En), "1h");
        assert_eq!(elapsed_for(3_900_000, Locale::En), "1h 5m");
    }

    #[test]
    fn display_helpers_translate_internal_strings_only_in_english() {
        assert_eq!(
            display_resource_name_for("Chrome 전체", Locale::Ko),
            "Chrome 전체"
        );
        assert_eq!(
            display_resource_name_for("Chrome 전체", Locale::En),
            "Chrome (all)"
        );
        assert_eq!(
            display_service_name_for("Codex · 자동 감지", Locale::En),
            "Codex · Auto-discovered"
        );
        assert_eq!(
            display_service_name_for("ChatGPT · 예시", Locale::En),
            "ChatGPT · Demo"
        );
        assert_eq!(
            display_evidence_for("브라우저 관측 신호 만료", Locale::En),
            "Browser observer signal expired"
        );
        assert_eq!(
            display_evidence_for("Codex 로컬 기록에서 턴 완료 확인", Locale::En),
            "Turn completed confirmed in Codex local log"
        );
        assert_eq!(
            display_operation_for("도구 호출 · read_file", Locale::En),
            "Tool call · read_file"
        );
        assert_eq!(
            display_operation_for("턴 실행 중", Locale::En),
            "Turn running"
        );
        assert_eq!(
            display_operation_for("도구 호출 · read_file", Locale::Ko),
            "도구 호출 · read_file"
        );
    }
}
