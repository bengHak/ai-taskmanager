pub fn elapsed(ms: i64) -> String {
    let sec = ms.max(0) / 1000;
    if sec >= 3600 {
        format!("{}시간 {}분", sec / 3600, sec % 3600 / 60)
    } else if sec >= 60 {
        format!("{}분 {}초", sec / 60, sec % 60)
    } else {
        format!("{sec}초")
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
pub const BG: u32 = 0x08080a;
pub const SURFACE: u32 = 0x101013;
pub const RAISED: u32 = 0x1d1d22;
pub const LINE: u32 = 0x29292f;
pub const TEXT: u32 = 0xededf0;
pub const SUB: u32 = 0xa7a7b1;
pub const MUTED: u32 = 0x888894;
pub const GREEN: u32 = 0x52cf91;
pub const BLUE: u32 = 0x47c9ff;
pub const VIOLET: u32 = 0xa2a8ff;
pub const AMBER: u32 = 0xf0b24a;
pub const RED: u32 = 0xef7379;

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

pub fn parent_session<'a>(data: &'a Snapshot, session: &Session) -> Option<&'a Session> {
    let parent = session.parent_id()?;
    data.sessions
        .iter()
        .find(|candidate| candidate.source == session.source && candidate.id == parent)
}

pub fn parent_caption(data: &Snapshot, session: &Session) -> Option<String> {
    let id = session.parent_id()?;
    let name = parent_session(data, session).map_or_else(
        || {
            let short = id.get(..12).unwrap_or(id);
            let suffix = if short.len() < id.len() { "…" } else { "" };
            format!("{short}{suffix} · 미관측")
        },
        session_label,
    );
    Some(format!("상위 세션 · {name}"))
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
pub fn wash(c: u32) -> Rgba {
    let c = rgb(c);
    Rgba {
        r: c.r * 0.16 + 0.08,
        g: c.g * 0.16 + 0.08,
        b: c.b * 0.16 + 0.09,
        a: 1.,
    }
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
    static TEXT_SITES: std::cell::RefCell<BTreeMap<&'static std::panic::Location<'static>,u64>> = const { std::cell::RefCell::new(BTreeMap::new()) };
}
pub fn begin_text_frame() {
    TEXT_SITES.with_borrow_mut(|sites| sites.clear());
}
#[track_caller]
pub fn txt(t: impl Into<SharedString>, sz: f32, c: u32) -> Div {
    let site = std::panic::Location::caller();
    let n = TEXT_SITES.with_borrow_mut(|sites| {
        let n = sites.entry(site).or_default();
        *n += 1;
        *n
    });
    let id = ElementId::NamedInteger(
        format!("{}:{}:{}", site.file(), site.line(), site.column()).into(),
        n,
    );
    div()
        .flex_none()
        .text_size(px(sz))
        .text_color(rgb(c))
        .child(Text::new(id, t.into()))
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
pub fn pair(k: impl Into<SharedString>, v: impl Into<SharedString>) -> Div {
    row()
        .flex_none()
        .py(px(3.))
        .items_start()
        .child(txt(k, 12., MUTED).w(px(92.)).flex_none())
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
    svg()
        .path(format!("icons/{name}.svg"))
        .size(px(s))
        .flex_none()
        .text_color(rgb(c))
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
pub fn control(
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
        .focus_visible(|s| s.border_color(rgb(VIOLET)))
        .h(px(28.))
        .flex_none()
        .rounded(px(7.))
        .border_1()
        .border_color(rgb(if on { 0x474752 } else { LINE }))
        .bg(rgb(if on { 0x292930 } else { SURFACE }))
        .text_size(px(12.))
        .text_color(rgb(if on { TEXT } else { SUB }))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(RAISED)).text_color(rgb(TEXT)))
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
