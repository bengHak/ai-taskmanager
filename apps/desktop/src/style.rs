pub use crate::i18n::{
    Locale, LocalePreference, Msg, current_preference, fmt, fmt_for, locale, plural, plural_for,
    plural_with, tr, tr_for,
};

pub fn with_font_fallbacks<E: Styled>(mut el: E, loc: Locale) -> E {
    if let Some(fb) = font_fallbacks_for(loc) {
        el.text_style().font_fallbacks = Some(fb);
    }
    el
}

pub fn font_fallbacks_for(loc: Locale) -> Option<FontFallbacks> {
    #[cfg(target_os = "macos")]
    let names: &[&str] = match loc {
        Locale::Ja => &["Hiragino Sans", "PingFang SC"],
        Locale::ZhCn => &["PingFang SC", "Hiragino Sans"],
        Locale::ZhTw => &["PingFang TC", "Hiragino Sans"],
        Locale::Ko => &["Apple SD Gothic Neo", "PingFang SC"],
        Locale::En | Locale::Es | Locale::De | Locale::Fr => return None,
    };
    #[cfg(target_os = "windows")]
    let names: &[&str] = match loc {
        Locale::Ja => &["Yu Gothic UI", "Meiryo UI", "Meiryo"],
        Locale::ZhCn => &["Microsoft YaHei UI", "Microsoft YaHei"],
        Locale::ZhTw => &["Microsoft JhengHei UI", "Microsoft JhengHei"],
        Locale::Ko => &["Malgun Gothic"],
        Locale::En | Locale::Es | Locale::De | Locale::Fr => return None,
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let names: &[&str] = match loc {
        Locale::Ja => &["Noto Sans CJK JP", "Noto Sans JP"],
        Locale::ZhCn => &["Noto Sans CJK SC", "Noto Sans SC"],
        Locale::ZhTw => &["Noto Sans CJK TC", "Noto Sans TC"],
        Locale::Ko => &["Noto Sans CJK KR", "Noto Sans KR"],
        Locale::En | Locale::Es | Locale::De | Locale::Fr => return None,
    };
    Some(FontFallbacks::from_fonts(
        names.iter().map(|s| (*s).to_owned()).collect(),
    ))
}

pub fn key_width(loc: Locale) -> f32 {
    if loc.is_cjk() {
        80.
    } else if loc == Locale::En {
        96.
    } else {
        118.
    }
}

pub fn elapsed(ms: i64) -> String {
    elapsed_for(ms, locale())
}

pub fn elapsed_for(ms: i64, loc: Locale) -> String {
    let sec = ms.max(0) / 1000;
    if sec >= 3600 {
        let h = (sec / 3600).to_string();
        let m = sec % 3600 / 60;
        if m == 0 && loc != Locale::Ko {
            fmt_for(loc, Msg::StyleElapsedH, &[("h", &h)])
        } else {
            let m_str = m.to_string();
            fmt_for(loc, Msg::StyleElapsedHm, &[("h", &h), ("m", &m_str)])
        }
    } else if sec >= 60 {
        let m = (sec / 60).to_string();
        let s = sec % 60;
        if s == 0 && loc != Locale::Ko {
            fmt_for(loc, Msg::StyleElapsedM, &[("m", &m)])
        } else {
            let s_str = s.to_string();
            fmt_for(loc, Msg::StyleElapsedMs, &[("m", &m), ("s", &s_str)])
        }
    } else {
        let s = sec.to_string();
        fmt_for(loc, Msg::StyleElapsedS, &[("s", &s)])
    }
}

pub fn display_resource_name(name: &str) -> std::borrow::Cow<'_, str> {
    display_resource_name_for(name, locale())
}

pub fn display_resource_name_for(name: &str, loc: Locale) -> std::borrow::Cow<'_, str> {
    if name == "Chrome 전체" {
        std::borrow::Cow::Borrowed(tr_for(loc, Msg::StyleResourceChromeAll))
    } else {
        std::borrow::Cow::Borrowed(name)
    }
}

pub fn display_service_name(name: &str) -> std::borrow::Cow<'_, str> {
    display_service_name_for(name, locale())
}

pub fn display_service_name_for(name: &str, loc: Locale) -> std::borrow::Cow<'_, str> {
    if let Some(prefix) = name.strip_suffix(aitm::discovery::AUTO_DISCOVERED_SERVICE_SUFFIX) {
        if loc == Locale::Ko {
            return std::borrow::Cow::Borrowed(name);
        }
        return std::borrow::Cow::Owned(fmt_for(
            loc,
            Msg::StyleServiceAutoDiscovered,
            &[("prefix", prefix)],
        ));
    }
    if let Some(prefix) = name.strip_suffix(" · 예시") {
        if loc == Locale::Ko {
            return std::borrow::Cow::Borrowed(name);
        }
        return std::borrow::Cow::Owned(fmt_for(loc, Msg::StyleServiceDemo, &[("prefix", prefix)]));
    }
    std::borrow::Cow::Borrowed(name)
}

fn parse_ko_phase(ko: &str) -> Option<Phase> {
    Some(match ko {
        "실행 중" => Phase::Active,
        "활성 실행 없음" => Phase::Inactive,
        "에이전트 대기" => Phase::AgentWaiting,
        "진행 차단" => Phase::Blocked,
        "관측됨" => Phase::Discovered,
        "요청 제출" => Phase::Submitted,
        "응답 생성" => Phase::Generating,
        "도구 실행" => Phase::Tool,
        "확인 대기" => Phase::Waiting,
        "결과 준비" => Phase::Ready,
        "완료" => Phase::Completed,
        "실패" => Phase::Failed,
        "중단" => Phase::Interrupted,
        "관측 공백" => Phase::Gap,
        _ => return None,
    })
}

fn phase_in_sentence(phase: Phase, loc: Locale) -> String {
    let label = phase.label_for(loc);
    if loc == Locale::En {
        label.to_lowercase()
    } else {
        label.to_owned()
    }
}

pub fn display_evidence(text: &str) -> std::borrow::Cow<'_, str> {
    display_evidence_for(text, locale())
}

pub fn display_evidence_for(text: &str, loc: Locale) -> std::borrow::Cow<'_, str> {
    let msg = match text {
        "사용자 관측 중지" => Msg::StyleEvidencePausedByUser,
        "rate_limit_exceeded" => Msg::DetailFailureRateLimitExceeded,
        "insufficient_quota" => Msg::DetailFailureInsufficientQuota,
        "context_length_exceeded" => Msg::DetailFailureContextLengthExceeded,
        "invalid_api_key" => Msg::DetailFailureInvalidApiKey,
        "model_not_found" => Msg::DetailFailureModelNotFound,
        "server_error" => Msg::DetailFailureServerError,
        _ => return display_source_evidence(text, loc),
    };
    std::borrow::Cow::Borrowed(tr_for(loc, msg))
}
fn display_source_evidence(text: &str, loc: Locale) -> std::borrow::Cow<'_, str> {
    if loc == Locale::Ko {
        return std::borrow::Cow::Borrowed(text);
    }
    let msg = match text {
        "예시 데이터" => Some(Msg::StyleEvidenceSampleData),
        "수집기 재시작" => Some(Msg::StyleEvidenceCollectorRestarted),
        "브라우저 관측 신호 만료" => Some(Msg::StyleEvidenceBrowserSignalExpired),
        "관측기 신호 만료" => Some(Msg::StyleEvidenceObserverSignalExpired),
        "자동 감지 신호 만료" => Some(Msg::StyleEvidenceAutoDiscoveryExpired),
        "화면 관측 · 재연결 시 발견" => Some(Msg::StyleEvidenceDomReconnect),
        "화면 관측" => Some(Msg::StyleEvidenceDom),
        "구조화 이벤트" => Some(Msg::StyleEvidenceStructuredEvent),
        "관측 세대 변경 또는 이벤트 누락" => Some(Msg::StyleEvidenceEpochChanged),
        aitm::discovery::EVIDENCE_LOCAL_AUTO => Some(Msg::StyleEvidenceLocalAuto),
        aitm::discovery::EVIDENCE_LOCAL_AUTO_HELPER => Some(Msg::StyleEvidenceLocalAutoHelper),
        aitm::discovery::EVIDENCE_LOCAL_AUTO_GATEWAY_ORCA => {
            Some(Msg::StyleEvidenceLocalAutoGatewayOrca)
        }
        aitm::discovery::EVIDENCE_LOCAL_AUTO_CODEX_ORCA => {
            Some(Msg::StyleEvidenceLocalAutoCodexOrca)
        }
        aitm::discovery::EVIDENCE_LOCAL_AUTO_ANTIGRAVITY_ORCA => {
            Some(Msg::StyleEvidenceLocalAutoAntigravityOrca)
        }
        "Orca 상태 목록에서 완료 확인" => Some(Msg::StyleEvidenceOrcaCompleted),
        _ => None,
    };
    if let Some(msg) = msg {
        return std::borrow::Cow::Borrowed(tr_for(loc, msg));
    }
    for (prefix, msg) in [
        ("Codex 로컬 기록에서 턴 ", Msg::StyleEvidenceTurnLogCodex),
        (
            "Antigravity 로컬 기록에서 턴 ",
            Msg::StyleEvidenceTurnLogAntigravity,
        ),
        ("Orca 세션 기록에서 턴 ", Msg::StyleEvidenceTurnLogOrca),
    ] {
        if let Some(rest) = text.strip_prefix(prefix)
            && let Some(phase_ko) = rest.strip_suffix(" 확인")
            && let Some(phase) = parse_ko_phase(phase_ko)
        {
            let phase_str = phase_in_sentence(phase, loc);
            return std::borrow::Cow::Owned(fmt_for(loc, msg, &[("phase", &phase_str)]));
        }
    }
    std::borrow::Cow::Borrowed(text)
}

pub fn display_operation(text: &str) -> std::borrow::Cow<'_, str> {
    display_operation_for(text, locale())
}

pub fn display_operation_for(text: &str, loc: Locale) -> std::borrow::Cow<'_, str> {
    if loc == Locale::Ko {
        return std::borrow::Cow::Borrowed(text);
    }
    if let Some(tool) = text.strip_prefix(aitm::discovery::TOOL_CALL_OP_PREFIX) {
        return std::borrow::Cow::Owned(fmt_for(loc, Msg::StyleOpToolCall, &[("tool", tool)]));
    }
    match text {
        "턴 시작" => return std::borrow::Cow::Borrowed(tr_for(loc, Msg::StyleOpTurnStarted)),
        "턴 완료" => return std::borrow::Cow::Borrowed(tr_for(loc, Msg::StyleOpTurnCompleted)),
        "턴 중단" => return std::borrow::Cow::Borrowed(tr_for(loc, Msg::StyleOpTurnAborted)),
        "Orca 완료 확인" => {
            return std::borrow::Cow::Borrowed(tr_for(loc, Msg::StyleOpOrcaVerified));
        }
        _ => {}
    }
    if let Some(phase_ko) = text.strip_prefix("턴 ")
        && let Some(phase) = parse_ko_phase(phase_ko)
    {
        let phase_str = phase_in_sentence(phase, loc);
        return std::borrow::Cow::Owned(fmt_for(
            loc,
            Msg::StyleOpTurnPhase,
            &[("phase", &phase_str)],
        ));
    }
    std::borrow::Cow::Borrowed(text)
}
/// Round only at the display boundary. Keep the sign on credits except at zero.
pub fn usd(value: f64) -> String {
    if !value.is_finite() {
        return "—".into();
    }
    let amount = format!("${value:.2}");
    if amount == "$-0.00" {
        "$0.00".into()
    } else {
        amount
    }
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
pub const BG: u32 = 0x101722;
pub const SURFACE_DIM: u32 = 0x141f2f;
pub const SURFACE: u32 = 0x172436;
pub const ELEVATED: u32 = 0x1b2a3e;
pub const HEADER_ELEVATED: u32 = 0x1e3046;
pub const RAISED: u32 = 0x203047;
pub const KBD_BG: u32 = 0x19283d;
pub const TRACK: u32 = 0x26364b;
pub const FOCUS: u32 = 0x275366;
pub const HOVER: u32 = 0x253951;
pub const SELECTED: u32 = 0x1c414a;
pub const BORDER_SUBTLE: u32 = 0x233247;
pub const LINE: u32 = 0x2b3c53;
pub const BORDER_CARD: u32 = 0x30415a;
pub const BORDER_NODE: u32 = 0x334860;
pub const CONTROL_BORDER: u32 = 0x3c5068;
#[cfg(target_os = "macos")]
pub const EDGE_IDLE: u32 = 0x4c5c6e;
pub const ACCENT: u32 = 0x71ded0;
#[cfg(target_os = "macos")]
pub const ACCENT_INK: u32 = 0x0d1419;
pub const TEXT: u32 = 0xeef4fc;
pub const TEXT_SOFT: u32 = 0xdce6ee;
pub const SUB: u32 = 0xc7d5e5;
pub const PROMPT: u32 = 0xb0c1d4;
pub const MUTED: u32 = 0xa3b6cc;
pub const DIM: u32 = 0x99aec6;
pub const GREEN: u32 = 0x79ddac;
pub const GREEN_SOFT: u32 = 0x85e8ba;
pub const BLUE: u32 = 0x57d3f5;
pub const VIOLET: u32 = 0xb3b8f9;
pub const VIOLET_SOFT: u32 = 0xced2fc;
pub const AMBER: u32 = 0xffc57e;
pub const AMBER_SOFT: u32 = 0xf7cc7d;
pub const RED: u32 = 0xef7379;
pub const RED_SOFT: u32 = 0xf9a8ac;

/// Centralized desktop layout & typography density metrics (App-Wide High-Density Default).
/// All heights are verified CJK-safe on macOS `.SystemUIFont` (~1.38x glyph box).
pub mod density {
    pub const TOP_BAR_H: f32 = 44.;
    pub const TOOLBAR_H: f32 = 38.;
    pub const SUBHEADER_H: f32 = 40.;
    pub const TABLE_HEADER_H: f32 = 28.;
    pub const FOOTER_H: f32 = 26.;
    pub const CONTROL_H: f32 = 26.;
    pub const PRIMARY_CTA_H: f32 = 28.;
    pub const KBD_SIZE: f32 = 18.;
    pub const ICON_BADGE_ROW: f32 = 22.;
    pub const ICON_GLYPH_ROW: f32 = 13.;
    pub const STATUS_PILL_PX: f32 = 7.;
    pub const STATUS_PILL_PY: f32 = 2.;
    pub const STATUS_PILL_TEXT: f32 = 11.5;
    pub const CARD_PAD: f32 = 10.;
    pub const CARD_RADIUS: f32 = 7.;
    pub const CARD_GAP: f32 = 8.;
    pub const PAGE_PAD_X: f32 = 14.;
    pub const PAGE_PAD_X_COMPACT: f32 = 10.;
    pub const PAIR_PY: f32 = 2.;
    pub const SECTION_MT: f32 = 8.;
    pub const SECTION_MB: f32 = 2.;

    pub const TIMELINE_GROUP_H: f32 = 28.;
    pub const TIMELINE_RULER_H: f32 = 32.;
    pub const TIMELINE_ROW_BASE: f32 = 36.;
    pub const TIMELINE_ROW_SUMMARY: f32 = 46.;
    pub const TIMELINE_GROUP_GAP: f32 = 4.;
    pub const TIMELINE_BAR_H: f32 = 5.;

    pub const PERF_ROW_H: f32 = 38.;
    pub const PERF_SPARKLINE_H: f32 = 14.;
    pub const DETAIL_SPARKLINE_H: f32 = 40.;

    pub const USAGE_TOTAL_H: f32 = 30.;
    pub const USAGE_CLIENT_H: f32 = 32.;
    pub const USAGE_ENTRY_H: f32 = 40.;

    pub const HISTORY_DATE_H: f32 = 26.;
    pub const HISTORY_ROW_H: f32 = 30.;

    pub const SETTINGS_NAV_W: f32 = 184.;
    pub const SETTINGS_NAV_ITEM_H: f32 = 32.;
    pub const SETTINGS_ACCORDION_H: f32 = 46.;
    pub const SETTINGS_OBS_ROW_MIN_H: f32 = 44.;

    #[cfg(target_os = "macos")]
    pub const ATTENTION_W: f32 = 680.;
    #[cfg(target_os = "macos")]
    pub const ATTENTION_HEADER_H: f32 = 42.;
    #[cfg(target_os = "macos")]
    pub const ATTENTION_CARD_MIN_H: f32 = 54.;
    #[cfg(target_os = "macos")]
    pub const ATTENTION_FOOTER_H: f32 = 32.;
}

pub fn session_folder(s: &Session) -> Option<&str> {
    let project = s.local.as_ref()?.project.as_deref()?;
    let folder = std::path::Path::new(project.trim())
        .file_name()?
        .to_str()?
        .trim();
    if folder.is_empty() || folder.chars().any(char::is_control) {
        return None;
    }
    Some(folder)
}

pub fn session_folder_prefix(s: &Session) -> Option<&str> {
    let folder = session_folder(s)?;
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
            format!("{short}{suffix} · {}", tr_for(loc, Msg::StyleUnobserved))
        },
        session_label,
    );
    Some(fmt_for(loc, Msg::StyleParentCaption, &[("name", &name)]))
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
        Phase::Active | Phase::Generating | Phase::Submitted => ACCENT,
        Phase::Waiting | Phase::Blocked | Phase::AgentWaiting => AMBER,
        Phase::Tool => VIOLET,
        Phase::Completed => GREEN,
        Phase::Ready => BLUE,
        Phase::Gap | Phase::Failed | Phase::Interrupted => RED,
        _ => MUTED,
    }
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
        .font_features(tabular())
        .text_color(rgb(c))
        .child(Text::new(id, t.into()))
}
#[track_caller]
pub fn mono(t: impl Into<SharedString>, sz: f32, c: u32) -> Div {
    with_font_fallbacks(
        txt(t, sz, c)
            .font_family(mono_font())
            .font_features(tabular()),
        locale(),
    )
}
pub fn title(t: impl Into<SharedString>) -> Div {
    txt(t, 15.5, TEXT).font_weight(FontWeight::SEMIBOLD)
}
pub fn waiting_count(n: usize) -> Div {
    row()
        .flex_none()
        .gap(px(4.))
        .child(glyph("circle-alert", AMBER, 12.))
        .child(txt(
            format!("{} {n}", tr(Msg::CommonNeedsResponse)),
            11.5,
            AMBER,
        ))
}
pub fn dot(c: u32) -> Div {
    div().flex_none().size(px(6.)).rounded_full().bg(rgb(c))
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
        .min_w(px(density::KBD_SIZE))
        .h(px(density::KBD_SIZE))
        .px(px(4.))
        .rounded(px(4.))
        .bg(rgb(KBD_BG))
        .border_1()
        .border_color(rgb(CONTROL_BORDER))
        .child(mono(text, 10., SUB).font_weight(FontWeight::SEMIBOLD))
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
        .rounded(px((box_size * 0.27).clamp(5., 8.).round()))
        .bg(tint(color, 0.14))
        .child(glyph(icon, color, icon_size))
}
pub fn status_pill(label: impl Into<SharedString>, color: u32, with_dot: bool) -> Div {
    row()
        .flex_none()
        .px(px(density::STATUS_PILL_PX))
        .py(px(density::STATUS_PILL_PY))
        .gap(px(5.))
        .rounded_full()
        .bg(tint(color, 0.16))
        .border_1()
        .border_color(tint(color, 0.40))
        .when(with_dot, |pill| pill.child(dot(color)))
        .child(txt(label, density::STATUS_PILL_TEXT, color).font_weight(FontWeight::SEMIBOLD))
}
pub fn origin_pill(icon: &'static str, icon_color: u32, text: impl Into<SharedString>) -> Div {
    row()
        .flex_none()
        .h(px(21.))
        .px(px(6.))
        .gap(px(5.))
        .rounded(px(6.))
        .bg(rgb(BG))
        .border_1()
        .border_color(rgb(CONTROL_BORDER))
        .child(glyph(icon, icon_color, 11.5))
        .child(mono(text, 11., SUB).max_w(px(240.)).truncate())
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
/// One interaction vocabulary for keyboard, pointer and retained selection.
/// Keep strokes inside the existing cell to avoid moving virtual rows.
pub fn data_row(row: Control, index: usize, selected: bool) -> Control {
    row.aria_selected(selected)
        .rounded_none()
        .border_0()
        .border_b_1()
        .border_color(rgb(if selected { ACCENT } else { BORDER_SUBTLE }))
        .bg(rgb(if selected {
            SELECTED
        } else if index % 2 == 1 {
            SURFACE_DIM
        } else {
            BG
        }))
        .when(!selected, |row| row.hover(|s| s.bg(rgb(HOVER))))
        .focus_visible(|s| s.border_color(rgb(TEXT)).bg(rgb(FOCUS)))
}
pub fn table_heading() -> Div {
    row()
        .flex_none()
        .h(px(density::TABLE_HEADER_H))
        .bg(rgb(HEADER_ELEVATED))
        .border_b_1()
        .border_color(rgb(BORDER_SUBTLE))
}

pub fn tag(text: impl Into<SharedString>, color: u32) -> Div {
    txt(text, 10.5, color)
        .px(px(5.))
        .py(px(1.))
        .rounded(px(4.))
        .bg(tint(color, 0.14))
}
pub fn pair(k: impl Into<SharedString>, v: impl Into<SharedString>) -> Div {
    let kw = key_width(locale());
    row()
        .flex_none()
        .py(px(density::PAIR_PY))
        .gap(px(6.))
        .items_start()
        .child(txt(k, 11.5, MUTED).w(px(kw)).flex_none())
        .child(txt(v, 12., TEXT).flex_1().min_w_0())
}
pub fn section(t: impl Into<SharedString>) -> Div {
    txt(t, 12., TEXT)
        .flex_none()
        .font_weight(FontWeight::SEMIBOLD)
        .mt(px(density::SECTION_MT))
        .mb(px(density::SECTION_MB))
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
    control(id, label.clone(), on, c, f).px(px(9.)).child(label)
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
        .h(px(density::PRIMARY_CTA_H))
        .px(px(11.))
        .gap(px(6.))
        .rounded(px(7.))
        .bg(rgb(SELECTED))
        .border_1()
        .border_color(rgb(ACCENT))
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(ACCENT))
        .hover(|s| s.bg(tint(ACCENT, 0.24)).text_color(rgb(ACCENT)))
        .when_some(icon, |btn, name| btn.child(glyph(name, ACCENT, 13.)))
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
        .focus_visible(|s| s.border_color(rgb(TEXT)).bg(rgb(SELECTED)))
        .h(px(density::CONTROL_H))
        .flex_none()
        .rounded(px(6.))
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
    col()
        .w_full()
        .gap(px(4.))
        .px(px(density::PAGE_PAD_X))
        .py(px(8.))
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
pub fn qa_clock() -> Option<i64> {
    #[cfg(all(target_os = "macos", feature = "visual-tests"))]
    {
        static CLOCK: std::sync::LazyLock<Option<i64>> = std::sync::LazyLock::new(|| {
            if background_qa() && std::env::var_os("AITM_QA_CAPTURE").is_some() {
                std::env::var("AITM_QA_CLOCK_MS").ok()?.parse().ok()
            } else {
                None
            }
        });
        *CLOCK
    }
    #[cfg(not(all(target_os = "macos", feature = "visual-tests")))]
    None
}

pub fn now() -> i64 {
    qa_clock().unwrap_or_else(|| chrono::Utc::now().timestamp_millis())
}

pub fn usage_now() -> chrono::DateTime<chrono::Utc> {
    qa_clock()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .unwrap_or_else(chrono::Utc::now)
}

#[cfg(test)]
mod tests {
    use super::{
        Locale, display_evidence_for, display_operation_for, display_resource_name_for,
        display_service_name_for, elapsed_for,
    };

    #[test]
    fn saved_pause_evidence_names_tracking_even_in_the_original_language() {
        for loc in Locale::ALL {
            assert_eq!(
                display_evidence_for("사용자 관측 중지", loc),
                super::tr_for(loc, super::Msg::StyleEvidencePausedByUser)
            );
        }
        assert_eq!(
            display_evidence_for("사용자 관측 중지", Locale::Ko),
            "사용자가 수집을 일시 정지함"
        );
    }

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

    #[test]
    fn all_eight_locales_translate_display_helpers_elapsed_and_font_fallbacks() {
        use super::font_fallbacks_for;
        let has_hangul = |s: &str| s.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c));

        for loc in Locale::ALL {
            let samples = [
                elapsed_for(5_000, loc),
                elapsed_for(170_000, loc),
                elapsed_for(3_900_000, loc),
                display_resource_name_for("Chrome 전체", loc).into_owned(),
                display_service_name_for("Codex · 자동 감지", loc).into_owned(),
                display_service_name_for("ChatGPT · 예시", loc).into_owned(),
                display_evidence_for("브라우저 관측 신호 만료", loc).into_owned(),
                display_evidence_for("Codex 로컬 기록에서 턴 완료 확인", loc).into_owned(),
                display_operation_for("도구 호출 · read_file", loc).into_owned(),
                display_operation_for("턴 실행 중", loc).into_owned(),
            ];
            for &token in aitm::discovery::CANONICAL_EVIDENCE_TOKENS {
                let translated = display_evidence_for(token, loc);
                assert!(
                    !translated.trim().is_empty(),
                    "empty discovery evidence for {loc:?}: {token:?}"
                );
                if loc != Locale::Ko {
                    assert!(
                        !has_hangul(&translated),
                        "Hangul leaked in discovery evidence for {loc:?}: {token:?} -> {translated:?}"
                    );
                }
            }
            for s in &samples {
                assert!(!s.trim().is_empty(), "empty helper text for {loc:?}");
                if loc != Locale::Ko {
                    assert!(!has_hangul(s), "unexpected Hangul for {loc:?}: {s:?}");
                }
            }
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            assert_eq!(
                font_fallbacks_for(loc).is_some(),
                loc.is_cjk(),
                "font_fallbacks_for mismatch for {loc:?}"
            );
        }
        assert_ne!(
            display_service_name_for("Codex · 자동 감지", Locale::ZhCn),
            display_service_name_for("Codex · 자동 감지", Locale::ZhTw)
        );
    }

    #[test]
    fn high_density_tokens_satisfy_cjk_safe_and_900p_budget_invariants() {
        use super::density;

        // Global chrome stays compact and well below the legacy 92px top+footer budget.
        let global_chrome = density::TOP_BAR_H + density::FOOTER_H;
        assert_eq!(global_chrome, 70.);

        // Clickable controls remain comfortably clickable (>= 26px).
        const { assert!(density::CONTROL_H >= 26.) };
        const { assert!(density::PRIMARY_CTA_H >= density::CONTROL_H) };

        // CJK-safe minimum row heights on macOS .SystemUIFont (~1.38x glyph box).
        const { assert!(density::HISTORY_ROW_H >= 30.) };
        const { assert!(density::USAGE_CLIENT_H >= 32.) };
        const { assert!(density::PERF_ROW_H >= 38.) };
        const { assert!(density::TIMELINE_ROW_BASE >= 36.) };
        const { assert!(density::TIMELINE_ROW_SUMMARY >= 44.) };

        let timeline_chrome = global_chrome
            + density::TOOLBAR_H
            + density::TIMELINE_RULER_H
            + 8.
            + 4. * density::TIMELINE_GROUP_H
            + 3. * density::TIMELINE_GROUP_GAP;
        assert!(timeline_chrome + 5. + 12. * density::TIMELINE_ROW_SUMMARY <= 900.);
        let nine_demo_rows = 7. * density::TIMELINE_ROW_BASE + 2. * density::TIMELINE_ROW_SUMMARY;
        assert!(
            timeline_chrome + nine_demo_rows < 800.,
            "9 demo timeline rows ({}) must fit inside 800px height",
            timeline_chrome + nine_demo_rows
        );
    }
}
