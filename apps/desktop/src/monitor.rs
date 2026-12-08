use super::*;
pub fn percent(s: &Session) -> Option<f64> {
    let current = s.current().and_then(|r| Some((r.context?, r.limit?)));
    let (n, limit) = current.or_else(|| {
        let d = s.local.as_ref()?;
        Some((d.context?, d.limit?))
    })?;
    (limit > 0).then(|| n as f64 * 100. / limit as f64)
}
pub fn context(s: &Session) -> String {
    percent(s)
        .map(|n| format!("{n:.0}%"))
        .or_else(|| {
            s.current()
                .and_then(|r| r.context)
                .or_else(|| s.local.as_ref()?.context)
                .map(|n| format!("{} tok", tokens(n)))
        })
        .unwrap_or_else(|| "—".into())
}
pub fn local_rate(s: &Session, now: i64) -> Option<(f64, i64)> {
    if s.phase().ended() {
        return None;
    }
    let last = *s.observed.get("local-discovery")?;
    if s.observers.get("local-discovery") != Some(&true) || now - last > 20000 {
        return None;
    }
    let d = s.local.as_ref()?;
    Some((d.output_rate?, d.interval_ms?))
}
pub fn speed(s: &Session) -> String {
    if !s.connected() {
        return s
            .speeds
            .last()
            .map_or("—".into(), |(_, v)| format!("{v:.1}"));
    }
    live_speed(s, now()).map_or("—".into(), format_speed)
}
pub fn live_speed(s: &Session, at: i64) -> Option<(f64, bool)> {
    s.tps(at)
        .or_else(|| local_rate(s, at).map(|(rate, _)| (rate, true)))
}
pub fn format_speed((rate, estimated): (f64, bool)) -> String {
    format!("{}{rate:.1}", if estimated { "≈" } else { "" })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum RowTps {
    Live(f64, bool),
    Previous(f64),
}

impl RowTps {
    pub(super) fn read(s: &Session, at: i64, online: bool) -> Option<Self> {
        if online && s.connected() {
            live_speed(s, at).map(|(rate, estimated)| Self::Live(rate, estimated))
        } else {
            s.speeds.last().map(|(_, rate)| Self::Previous(*rate))
        }
    }

    pub(super) fn description(self) -> String {
        match self {
            Self::Live(rate, estimated) => format!("{} tok/s", format_speed((rate, estimated))),
            Self::Previous(rate) => format!("{rate:.1} tok/s · {}", t("이전", "prev")),
        }
    }

    pub(super) fn compact_text(self) -> (String, bool) {
        let (rate, estimated, live) = match self {
            Self::Live(rate, estimated) => (rate, estimated, true),
            Self::Previous(rate) => (rate, false, false),
        };
        let digits = if rate >= 1_000_000. {
            format!("{:.1e}", rate)
        } else if rate >= 10_000. {
            format!("{:.1}k", rate / 1000.)
        } else {
            format!("{rate:.1}")
        };
        let value = if estimated {
            format!("≈{digits} tok/s")
        } else {
            format!("{digits} tok/s")
        };
        (value, live)
    }
}
pub fn observation_time(s: &Session) -> String {
    if let Some(t_val) = s
        .local
        .as_ref()
        .and_then(|d| d.activity_at)
        .and_then(chrono::DateTime::from_timestamp_millis)
    {
        format!(
            "{} {}",
            t("마지막 활동", "Last active"),
            t_val.with_timezone(&chrono::Local).format("%m-%d %H:%M")
        )
    } else {
        format!("{} {}", t("관측", "Observed"), clock(s.last))
    }
}

pub(super) fn waiting_reason(s: &Session) -> Option<&str> {
    waiting_reason_for(s, locale())
}

pub(super) fn waiting_reason_for(s: &Session, loc: Locale) -> Option<&str> {
    let reason = s.current()?.waiting_reason.as_deref()?.trim();
    match (s.phase(), reason) {
        (Phase::Waiting, "approval") => Some(loc.pick("승인 필요", "Approval needed")),
        (Phase::Waiting, "user_input") => Some(loc.pick("사용자 입력 필요", "Input needed")),
        (Phase::Waiting, reason) if !reason.is_empty() => Some(reason),
        _ => None,
    }
}

pub(super) fn last_signal(s: &Session, at: i64) -> Option<String> {
    last_signal_for(s, at, locale())
}

pub(super) fn last_signal_for(s: &Session, at: i64, loc: Locale) -> Option<String> {
    (s.last > 0).then(|| {
        let span = elapsed_for(at - s.last, loc);
        match loc {
            Locale::Ko => format!("{span} 전"),
            Locale::En => format!("{span} ago"),
        }
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum IssueCause {
    CollectorOffline,
    Paused,
    BrowserLost,
    LocalLost,
    Failed,
}

pub(super) fn issue_cause_for(s: &Session, offline: bool, paused: bool) -> Option<IssueCause> {
    if offline && s.has_unsettled_work() {
        Some(IssueCause::CollectorOffline)
    } else if paused && s.observation_lost() {
        Some(IssueCause::Paused)
    } else if s.observation_lost() {
        if s.browser_site().is_some() {
            Some(IssueCause::BrowserLost)
        } else {
            Some(IssueCause::LocalLost)
        }
    } else if s.phase() == Phase::Failed {
        Some(IssueCause::Failed)
    } else {
        None
    }
}

pub(super) fn acknowledged_issue_label(s: &Session) -> &'static str {
    if s.observation_lost() {
        t("관측 끊김 · 확인됨", "Disconnected · Acked")
    } else {
        t("실패 · 확인됨", "Failed · Acked")
    }
}

pub(super) fn category(s: &Session) -> usize {
    if s.has_unacknowledged_issue() {
        3
    } else if s.connected() && matches!(s.phase(), Phase::Waiting | Phase::Blocked) {
        0
    } else if s.unread() {
        2
    } else if s.connected()
        && matches!(
            s.phase(),
            Phase::Active | Phase::Submitted | Phase::Generating | Phase::Tool
        )
    {
        1
    } else {
        4
    }
}

/// Canonical definition of a live Running ("실행 중") session across AITM:
/// collector is online, the session's source is not paused, and its monitor
/// category is `1` (connected & active/submitted/generating/tool, with no
/// unacknowledged issue, not waiting/blocked, and no unread result).
pub(super) fn is_running_session(s: &Session, data: &feed::FeedSnapshot, offline: bool) -> bool {
    !offline && !data.is_paused(&s.source) && category(s) == 1
}

pub(super) fn sort_sessions(sessions: &mut [&Session]) {
    sessions.sort_by(|a, b| {
        b.progress
            .cmp(&a.progress)
            .then_with(|| a.name().cmp(b.name()))
            .then_with(|| a.id.cmp(&b.id))
    });
}
pub(super) fn group_meta(index: usize, loc: Locale) -> (&'static str, &'static str, u32) {
    match index {
        0 => (
            loc.pick("응답 필요", "Needs Response"),
            "circle-alert",
            AMBER,
        ),
        1 => (loc.pick("실행 중", "Running"), "activity", GREEN),
        2 => (loc.pick("미확인 결과", "Unread Results"), "inbox", BLUE),
        3 => (loc.pick("관측 문제", "Observation Issues"), "unplug", RED),
        _ => (loc.pick("대기·유휴·기타", "Idle & Other"), "moon", SUB),
    }
}
pub(super) const GROUP_ORDER: [usize; 5] = [0, 2, 3, 1, 4];
pub(super) const GROUP_HEADER_HEIGHT: f32 = 34.;

pub(super) fn timeline_group_header_shell(has_bulk_action: bool) -> Div {
    let container = row().h(px(GROUP_HEADER_HEIGHT)).w_full().flex_none();
    if has_bulk_action {
        container.pr(px(12.))
    } else {
        container.gap_0()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SegmentGeometry {
    pub left: f32,
    pub width: f32,
    pub ended: bool,
}

pub(super) fn segment_geometry(
    mark_at: i64,
    until: i64,
    ended: bool,
    start: i64,
    end: i64,
) -> Option<SegmentGeometry> {
    if end <= start || mark_at >= end {
        return None;
    }
    let span = (end - start) as f64;
    if ended {
        if mark_at < start {
            return None;
        }
        let left = ((mark_at - start) as f64 / span).clamp(0., 1.) as f32;
        return left.is_finite().then_some(SegmentGeometry {
            left,
            width: 0.,
            ended: true,
        });
    }
    if until <= start || until <= mark_at {
        return None;
    }
    let left = ((mark_at - start) as f64 / span).clamp(0., 1.) as f32;
    let right = ((until - start) as f64 / span).clamp(0., 1.) as f32;
    let width = (right - left).max(0.);
    (left.is_finite() && width.is_finite() && width > 0.).then_some(SegmentGeometry {
        left,
        width,
        ended: false,
    })
}

pub(super) fn estimated_segment_label_width(text: &str) -> f32 {
    let text_w: f32 = text
        .chars()
        .map(|ch| {
            if ch == ' ' || ch == '·' {
                3.8
            } else if ch.is_ascii() {
                6.6
            } else {
                10.5
            }
        })
        .sum();
    // 16px horizontal padding (`px(8.) * 2`) + 4px breathing room.
    text_w + 20.
}

pub(super) fn segment_label_text(
    label: &str,
    duration_ms: i64,
    pixel_width: f32,
    loc: Locale,
) -> Option<String> {
    if !pixel_width.is_finite() || pixel_width <= 0. || label.is_empty() {
        return None;
    }
    let full = format!("{label} · {}", elapsed_for(duration_ms, loc));
    if pixel_width >= estimated_segment_label_width(&full) {
        Some(full)
    } else if pixel_width >= estimated_segment_label_width(label) {
        Some(label.to_owned())
    } else {
        None
    }
}
fn action_width(compact: bool) -> f32 {
    if compact {
        if locale().is_en() { 96. } else { 84. }
    } else if locale().is_en() {
        112.
    } else {
        94.
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RowLayout {
    pub height: f32,
    pub bar_top: f32,
    pub bar_height: f32,
    pub dot_top: f32,
    pub dot_height: f32,
    pub accent_top: f32,
}

impl RowLayout {
    pub(super) fn for_lines(has_prompt: bool, has_parent: bool) -> Self {
        let height: f32 = match (has_prompt, has_parent) {
            (false, false) => 60.,
            (true, false) | (false, true) => 74.,
            (true, true) => 86.,
        };
        let bar_height: f32 = 28.;
        let dot_height: f32 = 16.;
        let bar_top = ((height - bar_height) / 2.).round();
        let dot_top = ((height - dot_height) / 2.).round();
        let accent_top = bar_top + bar_height - 3.;
        Self {
            height,
            bar_top,
            bar_height,
            dot_top,
            dot_height,
            accent_top,
        }
    }
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AttentionEntryCopy {
    pub label: &'static str,
    pub shortcut: Option<&'static str>,
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn attention_entry_copy(compact: bool, hotkey_registered: bool) -> AttentionEntryCopy {
    attention_entry_copy_for(compact, hotkey_registered, locale())
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn attention_entry_copy_for(
    compact: bool,
    hotkey_registered: bool,
    loc: Locale,
) -> AttentionEntryCopy {
    AttentionEntryCopy {
        label: loc.pick("확인 목록", "Attention"),
        shortcut: (hotkey_registered && !compact).then_some("⌃⌥⌘A"),
    }
}

pub(super) fn result_ack_notice(
    session_name: Option<&str>,
    acknowledged: bool,
    remaining_unread: usize,
) -> String {
    result_ack_notice_for(session_name, acknowledged, remaining_unread, locale())
}

pub(super) fn result_ack_notice_for(
    session_name: Option<&str>,
    acknowledged: bool,
    remaining_unread: usize,
    loc: Locale,
) -> String {
    let name = session_name.map(str::trim).filter(|name| !name.is_empty());
    match loc {
        Locale::Ko => {
            let base = match (name, acknowledged) {
                (Some(name), true) => format!("{name}의 결과를 확인했습니다."),
                (Some(name), false) => format!("{name}의 결과를 미확인으로 되돌렸습니다."),
                (None, true) => "결과를 확인했습니다.".into(),
                (None, false) => "미확인으로 되돌렸습니다.".into(),
            };
            if acknowledged && remaining_unread > 0 {
                format!("{base} · {remaining_unread}건 남음")
            } else {
                base
            }
        }
        Locale::En => {
            let base = match (name, acknowledged) {
                (Some(name), true) => format!("Acknowledged result for {name}."),
                (Some(name), false) => format!("Marked result for {name} as unread."),
                (None, true) => "Result acknowledged.".into(),
                (None, false) => "Marked result as unread.".into(),
            };
            if acknowledged && remaining_unread > 0 {
                format!("{base} · {remaining_unread} remaining")
            } else {
                base
            }
        }
    }
}

pub(super) fn issue_ack_notice(session_name: Option<&str>, acknowledged: bool) -> String {
    issue_ack_notice_for(session_name, acknowledged, locale())
}

pub(super) fn issue_ack_notice_for(
    session_name: Option<&str>,
    acknowledged: bool,
    loc: Locale,
) -> String {
    let name = session_name.map(str::trim).filter(|name| !name.is_empty());
    match loc {
        Locale::Ko => match (name, acknowledged) {
            (Some(name), true) => format!("{name}의 관측 문제를 확인 처리했습니다."),
            (Some(name), false) => format!("{name}의 관측 문제 확인을 되돌렸습니다."),
            (None, true) => "관측 문제를 확인 처리했습니다.".into(),
            (None, false) => "관측 문제 확인을 되돌렸습니다.".into(),
        },
        Locale::En => match (name, acknowledged) {
            (Some(name), true) => format!("Acknowledged observation issue for {name}."),
            (Some(name), false) => format!("Restored observation issue for {name}."),
            (None, true) => "Observation issue acknowledged.".into(),
            (None, false) => "Observation issue restored.".into(),
        },
    }
}

pub(super) fn bulk_issue_ack_notice(count: usize) -> String {
    bulk_issue_ack_notice_for(count, locale())
}

pub(super) fn bulk_issue_ack_notice_for(count: usize, loc: Locale) -> String {
    match loc {
        Locale::Ko => match count {
            0 => "확인할 관측 문제가 없습니다.".into(),
            1 => "관측 문제 1건을 확인 처리했습니다.".into(),
            n => format!("관측 문제 {n}건을 모두 확인 처리했습니다."),
        },
        Locale::En => match count {
            0 => "No observation issues to acknowledge.".into(),
            1 => "Acknowledged 1 observation issue.".into(),
            n => format!("Acknowledged all {n} observation issues."),
        },
    }
}

pub(super) fn next_list_selection(
    keys: &[Key],
    focused: Option<&Key>,
    selected: Option<&Key>,
    from_search: bool,
    first_match: Option<&Key>,
    backward: bool,
) -> Option<usize> {
    if keys.is_empty() {
        return None;
    }
    if from_search {
        return Some(
            first_match
                .and_then(|key| keys.iter().position(|candidate| candidate == key))
                .unwrap_or(0),
        );
    }
    let current = focused
        .and_then(|key| keys.iter().position(|candidate| candidate == key))
        .or_else(|| selected.and_then(|key| keys.iter().position(|candidate| candidate == key)));
    Some(if backward {
        current.unwrap_or(1).saturating_sub(1)
    } else {
        current.map_or(0, |i| (i + 1).min(keys.len() - 1))
    })
}

pub(super) fn row_prompt_text(preview: Option<&aitm::prompt::PromptPreview>) -> Option<String> {
    let text = aitm::prompt::single_line_preview(preview?);
    (!text.is_empty()).then_some(text)
}
fn rail_line(at: f32) -> Div {
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(relative(at))
        .w(px(1.5))
        .bg(rgba(0xeaf0f452))
}
fn segment(x: f32, w: f32, color: u32, gap: bool) -> Div {
    div()
        .absolute()
        .flex()
        .items_center()
        .left(relative(x))
        .w(relative(w))
        .min_w(px(3.))
        .rounded(px(4.))
        .bg(if gap {
            rgba(0xef737917)
        } else {
            tint(color, 0.15)
        })
}
impl Board {
    pub(super) fn collector_lost(&self, s: &Session) -> bool {
        self.status.is_some() && s.has_unsettled_work() && !s.issue_acknowledged()
    }

    pub(super) fn observation_lost(&self, s: &Session) -> bool {
        self.collector_lost(s) || (s.observation_lost() && !s.issue_acknowledged())
    }

    pub(super) fn has_active_issue(&self, s: &Session) -> bool {
        self.collector_lost(s) || s.has_unacknowledged_issue()
    }

    pub(super) fn ackable_issue_keys(&self, groups: &[Vec<&Session>; 5]) -> Vec<Key> {
        if self.status.is_some() {
            return Vec::new();
        }
        groups[3]
            .iter()
            .filter(|s| s.has_unacknowledged_issue())
            .map(|s| (s.source.clone(), s.id.clone()))
            .collect()
    }

    pub(super) fn issue_cause(&self, s: &Session) -> Option<IssueCause> {
        issue_cause_for(s, self.status.is_some(), self.data.is_paused(&s.source))
    }

    pub(super) fn observation_issue(&self, s: &Session) -> &'static str {
        if self.status.is_some() {
            t("수집기 연결 끊김", "Collector offline")
        } else if self.data.is_paused(&s.source) {
            t("관측 일시 정지", "Observation paused")
        } else {
            t("관측 연결 끊김", "Observation lost")
        }
    }

    pub(super) fn groups_for<'a>(
        &self,
        data: &'a feed::FeedSnapshot,
        query: &str,
    ) -> [Vec<&'a Session>; 5] {
        let mut groups: [Vec<&'a Session>; 5] = Default::default();
        for s in data.sessions.iter() {
            if self
                .source
                .as_ref()
                .is_none_or(|source| *source == s.source)
                && s.matches_search(query)
            {
                let group = if self.collector_lost(s) {
                    3
                } else {
                    category(s)
                };
                groups[group].push(s.as_ref());
            }
        }
        for group in &mut groups {
            sort_sessions(group);
        }
        groups
    }

    pub(super) fn groups_of(&self, c: &App) -> [Vec<&Session>; 5] {
        let query = self.query(c);
        self.groups_for(&self.data, &query)
    }
    pub(super) fn enabled(&self, i: usize) -> bool {
        !self.groups.contains(&true) || self.groups[i]
    }
    pub(super) fn visible_keys(&self, c: &App) -> Vec<Key> {
        if !self.timeline {
            return self.explorer_rows(c).into_iter().map(|r| r.key()).collect();
        }
        let groups = self.groups_of(c);
        GROUP_ORDER
            .into_iter()
            .filter(|i| self.enabled(*i) && !self.collapsed.contains(i))
            .flat_map(|i| groups[i].iter().map(|s| (s.source.clone(), s.id.clone())))
            .collect()
    }
    pub(super) fn visible_row_index(&self, key: &Key, c: &App) -> Option<usize> {
        if !self.timeline {
            return self
                .explorer_rows(c)
                .iter()
                .position(|r| r.matches_key(key));
        }
        let mut n = 0;
        let groups = self.groups_of(c);
        for i in GROUP_ORDER {
            let ss = &groups[i];
            if ss.is_empty() || !self.enabled(i) {
                continue;
            }
            n += 1;
            if self.collapsed.contains(&i) {
                continue;
            }
            for s in ss {
                if key.0 == s.source && key.1 == s.id {
                    return Some(n);
                }
                n += 1;
            }
        }
        None
    }

    pub(super) fn ensure_row_focus(&mut self, c: &mut Context<Self>) {
        if self.reconciled_sessions_rev != self.data.sessions_rev {
            self.reconciled_sessions_rev = self.data.sessions_rev;
            let data = &self.data;
            self.row_focus
                .retain(|(src, id), _| data.get_session(src, id).is_some());
            self.collapsed_parents
                .retain(|(src, id)| data.get_session(src, id).is_some());
            for s in data.sessions.iter() {
                let key = (s.source.clone(), s.id.clone());
                self.row_focus
                    .entry(key)
                    .or_insert_with(|| c.focus_handle().tab_stop(true));
            }
        }
    }

    pub(super) fn reveal_selected_row(&mut self, c: &App) {
        if self.page != Page::Monitor {
            return;
        }
        if let Some(key) = self.selected.as_ref()
            && let Some(index) = self.visible_row_index(key, c)
        {
            self.board_scroll.scroll_to_item(index);
        }
    }

    pub(super) fn sync_selected_row(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if self.page != Page::Monitor {
            return;
        }
        self.ensure_row_focus(c);
        if let Some(key) = self.selected.clone()
            && let Some(index) = self.visible_row_index(&key, c)
        {
            if let Some(focus) = self.row_focus.get(&key) {
                focus.focus(w, c);
            }
            self.board_scroll.scroll_to_item(index);
            return;
        }
        self.root.focus(w, c);
    }

    pub(super) fn monitor(&mut self, compact: bool, w: &mut Window, c: &mut Context<Self>) -> Div {
        self.ensure_row_focus(c);
        let data = self.data.clone();
        let query = self.query(c);
        let groups = self.groups_for(&data, &query);
        let mut top = row()
            .flex_wrap()
            .flex_none()
            .gap(px(6.))
            .px(px(if compact { 12. } else { 20. }))
            .py(px(10.))
            .bg(rgb(SURFACE_DIM))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE));
        for i in GROUP_ORDER {
            let (label, icon, color) = group_meta(i, locale());
            let n = groups[i].len();
            if i == 4 && n == 0 && !self.groups[i] {
                continue;
            }
            let active = self.groups[i];
            let chip_color = if active || n > 0 { color } else { DIM };
            let chip_bg = if active {
                tint(color, 0.24)
            } else if n > 0 {
                tint(color, 0.13)
            } else {
                rgb(SURFACE)
            };
            let chip_border = if active {
                tint(color, 0.72)
            } else if n > 0 {
                tint(color, 0.34)
            } else {
                rgb(BORDER_SUBTLE)
            };
            top =
                top.child(
                    raw_control(
                        format!("filter-{i}"),
                        format!("{label}   {n}"),
                        active,
                        c,
                        move |b, _, c| {
                            b.groups[i] = !b.groups[i];
                            b.reveal_selected_row(c);
                        },
                    )
                    .aria_selected(active)
                    .h(px(30.))
                    .px(px(10.))
                    .gap(px(6.))
                    .rounded(px(8.))
                    .bg(chip_bg)
                    .border_color(chip_border)
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(chip_color))
                    .hover(move |s| {
                        s.bg(if active || n > 0 {
                            tint(color, 0.24)
                        } else {
                            rgb(HOVER)
                        })
                        .border_color(if active || n > 0 {
                            tint(color, 0.60)
                        } else {
                            rgb(CONTROL_BORDER)
                        })
                        .text_color(rgb(if active || n > 0 { color } else { TEXT }))
                    })
                    .child(glyph(icon, chip_color, 13.5))
                    .child(label)
                    .child(mono(n.to_string(), 12.5, chip_color).font_weight(FontWeight::SEMIBOLD)),
                );
        }
        top = top.child(div().flex_1());
        #[cfg(target_os = "macos")]
        {
            let entry = attention_entry_copy(compact, attention::registered());
            top = top.child(
                control(
                    "attention-open",
                    t("확인 필요 목록 열기", "Open Needs Attention list"),
                    false,
                    c,
                    |_, _, c| attention::show(c),
                )
                .h(px(30.))
                .px(px(9.))
                .gap(px(6.))
                .rounded(px(8.))
                .child(glyph("inbox", ACCENT, 13.5))
                .child(entry.label)
                .when_some(entry.shortcut, |btn, shortcut| {
                    btn.child(kbd(shortcut).h(px(20.)).px(px(5.)))
                }),
            );
        }
        let view_switch = row()
            .flex_none()
            .h(px(30.))
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(8.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(BORDER_NODE))
            .child(
                control(
                    "view-tree",
                    t("트리 목록", "Tree List"),
                    !self.timeline,
                    c,
                    |b, _, _| b.set_timeline(false),
                )
                .aria_selected(!self.timeline)
                .h(px(24.))
                .px(px(9.))
                .rounded(px(6.))
                .border_color(if !self.timeline {
                    tint(ACCENT, 0.35)
                } else {
                    gpui::transparent_black().into()
                })
                .bg(if !self.timeline {
                    rgb(SELECTED)
                } else {
                    gpui::transparent_black().into()
                })
                .text_size(px(11.5))
                .text_color(rgb(if !self.timeline { ACCENT } else { MUTED }))
                .child(t("트리 목록", "Tree List")),
            )
            .child(
                control(
                    "view-timeline",
                    t("타임라인", "Timeline"),
                    self.timeline,
                    c,
                    |b, _, _| b.set_timeline(true),
                )
                .aria_selected(self.timeline)
                .h(px(24.))
                .px(px(9.))
                .rounded(px(6.))
                .border_color(if self.timeline {
                    tint(ACCENT, 0.35)
                } else {
                    gpui::transparent_black().into()
                })
                .bg(if self.timeline {
                    rgb(SELECTED)
                } else {
                    gpui::transparent_black().into()
                })
                .text_size(px(11.5))
                .text_color(rgb(if self.timeline { ACCENT } else { MUTED }))
                .child(t("타임라인", "Timeline")),
            );
        top = top.child(view_switch);
        top = top.child(button(
            "display",
            if self.source.is_some() {
                t("표시 설정 · 적용 중", "Display · Filtered")
            } else {
                t("표시 설정", "Display")
            },
            self.display,
            c,
            |b, _, _| b.display = !b.display,
        ));
        if self.timeline && (!self.detail || compact) {
            top = top
                .child(button("zoom-out", "−", false, c, |b, _, _| b.zoom(false)).px(px(9.)))
                .child(button("zoom-in", "+", false, c, |b, _, _| b.zoom(true)).px(px(9.)))
                .child(button(
                    "present",
                    t("지금", "Now"),
                    self.end.is_none(),
                    c,
                    |b, _, _| b.end = None,
                ));
        }
        let mut board = panel().flex_1().child(top);
        if self.display {
            let mut display = row()
                .flex_wrap()
                .px(px(if compact { 12. } else { 20. }))
                .py(px(8.))
                .bg(rgb(SURFACE_DIM))
                .border_b_1()
                .border_color(rgb(BORDER_SUBTLE))
                .child(button(
                    "display-prompts",
                    t("프롬프트 표시", "Show prompts"),
                    self.show_prompts,
                    c,
                    |b, _, _| b.set_show_prompts(!b.show_prompts),
                ))
                .child(div().h(px(18.)).w(px(1.)).bg(rgb(LINE)))
                .child(button(
                    "all-sources",
                    t("모든 소스", "All sources"),
                    self.source.is_none(),
                    c,
                    |b, _, _| b.source = None,
                ));
            for src in self
                .data
                .sessions
                .iter()
                .map(|s| s.source.clone())
                .collect::<BTreeSet<_>>()
            {
                let v = src.clone();
                display = display.child(button(
                    format!("src-{src}"),
                    src.clone(),
                    self.source.as_ref() == Some(&src),
                    c,
                    move |b, _, _| b.source = Some(v.clone()),
                ));
            }
            board = board.child(display);
        }
        board = board.when(!self.detail && !self.notice.is_empty(), |b| {
            b.child(
                row()
                    .px(px(if compact { 12. } else { 20. }))
                    .py(px(7.))
                    .bg(rgb(SURFACE_DIM))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(txt(self.notice.clone(), 12., ACCENT).whitespace_normal()),
            )
        });
        // On wide screens with Detail open, switch to the video's split workspace:
        // [Left Compact Active Sessions Rail | Right Rich Session Detail Workspace]
        // while keeping the Monitor filter bar live across the top.
        if !compact
            && self.detail
            && let Some(selected_session) = self.chosen_rc()
        {
            return board.child(
                row()
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .gap_0()
                    .child(self.compact_session_rail(&groups, c))
                    .child(self.detail_workspace(&selected_session, false, c)),
            );
        }
        let width = f32::from(w.viewport_size().width);
        let has_rows = groups
            .iter()
            .enumerate()
            .any(|(i, ss)| self.enabled(i) && !ss.is_empty());
        if !self.timeline && has_rows {
            return self.explorer(board, &data, &groups, &query, width, w, c);
        }
        let list_pad = if compact { 8. } else { 16. };
        let action_w = action_width(compact);
        let left_w = if compact {
            (width * 0.44).clamp(284., 348.)
        } else {
            (width * 0.41).clamp(368., 512.)
        };
        let status_w = if compact { 114. } else { 154. };
        let right = (width - list_pad * 2. - 26. - left_w - action_w).max(0.);
        let now = now();
        let (end, span) = if self.timeline {
            let dt = self.frame.elapsed().as_secs_f32();
            self.frame = Instant::now();
            let (end, span, moving) =
                self.camera
                    .frame(self.end.unwrap_or(now), self.span, dt, self.reduced);
            if moving {
                w.request_animation_frame();
            }
            (end, span)
        } else {
            (now, self.span)
        };
        let start = end - span;
        let fraction = ((now - start) as f64 / span as f64) as f32;
        let mut axis = div()
            .relative()
            .h_full()
            .flex_1()
            .min_w_0()
            .overflow_hidden();
        if self.timeline {
            let step = match span {
                ..=240000 => 30000,
                240001..=600000 => 60000,
                600001..=1200000 => 180000,
                1200001..=2400000 => 300000,
                _ => 600000,
            };
            for t in ((start.div_euclid(step) + 1) * step..end).step_by(step as usize) {
                let x = (t - start) as f32 / span as f32;
                let dx = (x - fraction) * right;
                if (dx < -68. || dx > 34.) && x < 0.93 {
                    axis = axis.child(
                        mono(clock(t)[..5].to_string(), 11.5, DIM)
                            .absolute()
                            .left(relative(x))
                            .top(px(12.)),
                    );
                }
            }
            if (0.0..1.).contains(&fraction) {
                axis = axis.child(
                    div()
                        .absolute()
                        .left(relative(fraction))
                        .ml(px(-24.))
                        .top(px(7.))
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .bg(rgb(TEXT))
                        .child(
                            mono(clock(now)[..5].to_string(), 12., BG)
                                .font_weight(FontWeight::BOLD),
                        ),
                );
            }
        } else {
            axis = axis.child(
                txt(
                    t("마지막 활동 / 관측", "Last activity / observed"),
                    12.,
                    MUTED,
                )
                .mt(px(11.)),
            );
        }
        let pan = row()
            .gap(px(4.))
            .child(
                button("pan-left", "‹", false, c, |b, _, _| {
                    b.end = Some(b.end.unwrap_or_else(style::now) - b.span / 2)
                })
                .h(px(24.))
                .px(px(7.)),
            )
            .child(mono(elapsed(self.span), 11.5, SUB))
            .child(
                button("pan-right", "›", false, c, |b, _, _| {
                    if let Some(t) = b.end {
                        let next = t + b.span / 2;
                        b.end = (next < style::now()).then_some(next);
                    }
                })
                .h(px(24.))
                .px(px(7.)),
            );
        let timeline_heading = row()
            .flex_none()
            .h(px(38.))
            .px(px(list_pad + 12.))
            .gap_0()
            .bg(rgb(SURFACE_DIM))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                row()
                    .w(px(left_w))
                    .flex_none()
                    .pr(px(14.))
                    .child(
                        txt(t("세션", "Session"), 11.5, MUTED)
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_1(),
                    )
                    .when(self.timeline, |r| r.child(pan)),
            )
            .child(axis)
            .child(
                row()
                    .w(px(action_w))
                    .flex_none()
                    .justify_end()
                    .id("tps-heading")
                    .tooltip(tip(t(
                        "초당 출력 토큰 · 최근 5초 수신 또는 로컬 출력 증가율\n≈ 추정 · 이전은 마지막 측정값",
                        "Output tokens/sec · last 5s receive or local output delta\n≈ estimated · prev is last reading",
                    )))
                    .child(txt(t("작업", "Action"), 11., DIM)),
            );
        board = if self.timeline {
            board.child(timeline_heading)
        } else {
            board.child(explorer::explorer_heading(width))
        };
        let mut list = col()
            .id("board-rows")
            .flex_1()
            .px(px(list_pad))
            .py(px(6.))
            .gap(px(3.))
            .overflow_y_scroll()
            .track_scroll(&self.board_scroll);
        if !has_rows {
            let empty = self.data.sessions.is_empty();
            let mut empty_view = col()
                .items_center()
                .mt(px(if empty { 48. } else { 92. }))
                .px(px(20.))
                .pb(px(28.))
                .gap(px(13.))
                .child(icon_badge("radio-tower", MUTED, 48., 24.))
                .child(title(if empty {
                    t("관측된 세션이 없습니다", "No observed sessions")
                } else {
                    t("일치하는 세션이 없습니다", "No matching sessions")
                }))
                .child(txt(
                    if empty {
                        t(
                            "사용 중인 터미널 도구에서 작업을 열거나 Chrome을 연결하세요.",
                            "Open a session in your terminal tool or connect Chrome.",
                        )
                    } else {
                        t(
                            "검색어나 상태 필터를 조정하세요.",
                            "Adjust your search query or status filters.",
                        )
                    },
                    13.,
                    PROMPT,
                ));
            if empty {
                empty_view = empty_view.child(
                    row()
                        .flex_wrap()
                        .justify_center()
                        .gap(px(8.))
                        .child(button(
                            "connect-first",
                            t("연결 상태 보기", "View connections"),
                            true,
                            c,
                            |b, _, _| b.open_settings(SettingsSection::Connections),
                        ))
                        .child(button(
                            "empty-usage",
                            t("토큰 사용량 보기", "View token usage"),
                            false,
                            c,
                            |b, _, _| b.go(Page::Usage),
                        ))
                        .child(button(
                            "empty-onboarding",
                            t("시작 가이드 다시 보기", "Reopen guide"),
                            false,
                            c,
                            |b, _, _| b.open_onboarding(true),
                        )),
                );
            } else {
                empty_view = empty_view.child(button(
                    "clear-filter",
                    t("필터 해제", "Clear filters"),
                    false,
                    c,
                    |b, w, c| b.clear(w, c),
                ));
            }
            list = list.child(empty_view);
        }
        for i in GROUP_ORDER {
            let ss = &groups[i];
            if ss.is_empty() || !self.enabled(i) {
                continue;
            }
            let (name, icon, color) = group_meta(i, locale());
            let closed = self.collapsed.contains(&i);
            let issue_keys = if i == 3 {
                self.ackable_issue_keys(&groups)
            } else {
                Vec::new()
            };
            let heading = raw_control(
                format!("group-{i}"),
                if locale().is_en() {
                    format!("{name} group · {}", ss.len())
                } else {
                    format!("{name} 그룹 · {}개", ss.len())
                },
                false,
                c,
                move |b, _, _| {
                    if !b.collapsed.remove(&i) {
                        b.collapsed.insert(i);
                    }
                },
            )
            .aria_expanded(!closed)
            .rounded(px(8.))
            .border_0()
            .bg(gpui::transparent_black())
            .hover(|s| s.bg(rgb(SURFACE)))
            .h(px(GROUP_HEADER_HEIGHT))
            .flex_1()
            .min_w_0()
            .px(px(12.))
            .gap(px(8.))
            .child(icon_badge(icon, color, 22., 12.5))
            .child(txt(name, 12.5, SUB).font_weight(FontWeight::SEMIBOLD))
            .child(mono(ss.len().to_string(), 11.5, DIM))
            .child(glyph(
                if closed {
                    "chevron-right"
                } else {
                    "chevron-down"
                },
                DIM,
                12.5,
            ));
            let header = if issue_keys.is_empty() {
                timeline_group_header_shell(false).child(heading)
            } else {
                let count = issue_keys.len();
                timeline_group_header_shell(true).child(heading).child(
                    button(
                        "timeline-ack-all-issues",
                        t("모두 확인함", "Acknowledge all"),
                        false,
                        c,
                        move |b, _, c| b.ack_all_issues(issue_keys.clone(), c),
                    )
                    .h(px(26.))
                    .tooltip(tip(if locale().is_en() {
                        format!(
                            "Acknowledge all {count} observation issues.\nGap and failure history is preserved; new issues will resurface."
                        )
                    } else {
                        format!(
                            "관측 문제 {count}건을 모두 확인 처리합니다.\n공백·실패 이력은 보존되며 새 문제가 생기면 다시 표시됩니다."
                        )
                    })),
                )
            };
            list = list.child(header);
            if closed {
                continue;
            }
            for s in ss {
                list = list.child(self.session_row(
                    s, compact, left_w, status_w, action_w, right, start, end, now, c,
                ));
            }
        }
        if self.timeline {
            list = list.on_scroll(c.listener(|b, e: &ScrollEvent, _, c| {
                let d = e.delta.pixel_delta(px(24.));
                if e.modifiers.platform || e.modifiers.control {
                    b.zoom(d.y > px(0.));
                } else if d.x.abs() > d.y.abs() || e.modifiers.shift {
                    let dx = if e.modifiers.shift { d.y } else { d.x };
                    let t = b.end.unwrap_or_else(style::now)
                        + (f32::from(dx) * b.span as f32 / 800.) as i64;
                    b.end = (t < style::now()).then_some(t);
                } else {
                    return;
                }
                c.stop_propagation();
                c.notify();
            }));
        }
        let mut viewport = col().relative().flex_1().overflow_hidden().child(list);
        if self.timeline && has_rows && (0.0..=1.0).contains(&fraction) {
            viewport = viewport.child(
                div()
                    .absolute()
                    .left(px(list_pad + 12. + left_w))
                    .right(px(list_pad + 12. + action_w))
                    .top_0()
                    .bottom_0()
                    .child(rail_line(fraction)),
            );
        }
        board.child(viewport)
    }

    fn compact_session_rail(&self, groups: &[Vec<&Session>; 5], c: &Context<Self>) -> Div {
        let visible: Vec<&Session> = GROUP_ORDER
            .into_iter()
            .filter(|&i| self.enabled(i))
            .flat_map(|i| groups[i].iter().copied())
            .collect();
        let at = now();
        let mut list = col()
            .id("detail-rail-rows")
            .flex_1()
            .min_h_0()
            .px(px(12.))
            .pb(px(12.))
            .gap(px(6.))
            .overflow_y_scroll()
            .track_scroll(&self.board_scroll);
        for s in &visible {
            let key = (s.source.clone(), s.id.clone());
            let picked = self.selected.as_ref() == Some(&key);
            let lost = self.observation_lost(s);
            let acked_issue = !self.collector_lost(s) && s.issue_acknowledged();
            let paused = self.data.is_paused(&s.source);
            let phase = s.phase();
            let color = if acked_issue {
                SUB
            } else if self.status.is_none() && paused && lost {
                AMBER
            } else if lost {
                RED
            } else if s.unread() && category(s) == 2 {
                BLUE
            } else {
                tone(phase)
            };
            let tps = RowTps::read(s, at, self.status.is_none() && !paused);
            let badge_text = if lost {
                t("끊김", "Gap").to_owned()
            } else if matches!(phase, Phase::Waiting | Phase::Blocked) {
                t("대기", "Approval").to_owned()
            } else if s.unread() && category(s) == 2 {
                t("미확인", "Unread").to_owned()
            } else if let Some(tps_val) = tps
                && matches!(tps_val, RowTps::Live(..))
            {
                tps_val.compact_text().0
            } else if phase == Phase::Tool {
                t("도구", "Tool").to_owned()
            } else {
                phase.label().to_owned()
            };
            let prompt = row_prompt_text(self.session_prompt(s));
            let source = s.browser_site().unwrap_or(&s.source);
            let mut meta = branch_label(s)
                .map_or_else(|| source.to_owned(), |b| format!("{} · {b}", s.source));
            if let Some(pct) = percent(s) {
                meta.push_str(&format!(" · {pct:.0}%"));
            }
            let click_key = key.clone();
            let ax_key = key.clone();
            let entity = c.weak_entity();
            let focus_handle = self.row_focus.get(&key).cloned();
            let mut card = col()
                .id(format!("rail-{}-{}", s.source, s.id))
                .role(Role::Button)
                .aria_label(format!("{} · {source} · {badge_text}", session_label(s)))
                .aria_selected(picked)
                .w_full()
                .flex_none()
                .px(px(12.))
                .py(px(8.))
                .gap(px(3.))
                .rounded(px(10.))
                .border_1()
                .border_color(if picked {
                    tint(ACCENT, 0.58)
                } else {
                    rgb(BORDER_SUBTLE)
                })
                .bg(rgb(if picked { SELECTED } else { SURFACE }))
                .cursor_pointer()
                .hover(move |r| {
                    if picked {
                        r.bg(rgb(SELECTED))
                    } else {
                        r.bg(rgb(HOVER)).border_color(rgb(BORDER_NODE))
                    }
                })
                .on_click(c.listener(move |b, _, w, c| {
                    b.select(click_key.clone());
                    if let Some(focus) = b.row_focus.get(&click_key) {
                        focus.focus(w, c);
                    }
                    c.notify();
                }))
                .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                    let _ = entity.update(c, |b, c| {
                        b.select(ax_key.clone());
                        if let Some(focus) = b.row_focus.get(&ax_key) {
                            focus.focus(w, c);
                        }
                        c.notify();
                    });
                })
                .child(
                    row()
                        .w_full()
                        .gap(px(8.))
                        .justify_between()
                        .child(
                            txt(
                                session_label(s),
                                13.5,
                                if picked { TEXT } else { TEXT_SOFT },
                            )
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                        )
                        .child(mono(badge_text, 11.5, color).font_weight(FontWeight::SEMIBOLD)),
                )
                .when_some(prompt, |card, text| {
                    card.child(
                        txt(text, 11.5, if picked { SUB } else { PROMPT })
                            .min_w_0()
                            .w_full()
                            .truncate(),
                    )
                })
                .child(
                    mono(meta, 11., if picked { ACCENT } else { DIM })
                        .min_w_0()
                        .w_full()
                        .truncate(),
                );
            if let Some(focus) = focus_handle {
                card = card.track_focus(&focus).tab_stop(true);
            }
            list = list.child(card);
        }
        col()
            .w(px(316.))
            .flex_none()
            .min_h_0()
            .bg(rgb(SURFACE_DIM))
            .border_r_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                row().px(px(16.)).pt(px(14.)).pb(px(10.)).flex_none().child(
                    txt(
                        format!("{} · {}", t("활성 세션", "ACTIVE SESSIONS"), visible.len()),
                        11.5,
                        MUTED,
                    )
                    .font_weight(FontWeight::SEMIBOLD),
                ),
            )
            .child(list)
            .child(
                row()
                    .h(px(34.))
                    .px(px(16.))
                    .flex_none()
                    .border_t_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(mono(t("로컬 SQLite", "Local SQLite"), 11., DIM))
                    .child(div().flex_1())
                    .child(mono(t("관측 모델 호출 0", "0 model calls"), 11., DIM)),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn session_row(
        &self,
        s: &Session,
        compact: bool,
        left_w: f32,
        status_w: f32,
        action_w: f32,
        right: f32,
        start: i64,
        end: i64,
        at: i64,
        c: &Context<Self>,
    ) -> Stateful<Div> {
        let key = (s.source.clone(), s.id.clone());
        let picked = self.selected.as_ref() == Some(&key) && self.detail;
        let k = key.clone();
        let display_name = session_label(s);
        let lost = self.observation_lost(s);
        let acked_issue = !self.collector_lost(s) && s.issue_acknowledged();
        let phase = s.phase();
        let issue = lost.then(|| self.observation_issue(s));
        let paused = self.data.is_paused(&s.source);
        let unread_primary = s.unread() && category(s) == 2;
        let color = if acked_issue {
            SUB
        } else if self.status.is_none() && paused && lost {
            AMBER
        } else if unread_primary {
            BLUE
        } else {
            tone(if lost { Phase::Gap } else { phase })
        };
        let reason = waiting_reason(s);
        let last = last_signal(s, at);
        let mut observation = match issue {
            Some(issue) => format!(
                "{issue} · {} {}",
                t("마지막 확인", "Last seen"),
                phase.label()
            ),
            None if acked_issue => {
                format!(
                    "{} · {} {}",
                    acknowledged_issue_label(s),
                    t("마지막 확인", "Last seen"),
                    phase.label()
                )
            }
            None => phase.label().into(),
        };
        if lost && let Some(last) = &last {
            observation.push_str(&format!(" · {} {last}", t("마지막 수신", "Last signal")));
        }
        if let Some(reason) = reason {
            observation.push_str(&format!(" · {reason}"));
        }
        let source = s.browser_site().unwrap_or(&s.source);
        let parent = parent_caption(&self.data, s);
        let tps = RowTps::read(s, at, self.status.is_none() && !paused);
        let tps_label = tps.map_or_else(|| t("미측정", "Unmeasured").into(), RowTps::description);
        let ctx = context(s);
        let mut label = format!(
            "{} · {} · {} · {} {} · {} · TPS {}",
            display_name,
            source,
            observation,
            t("컨텍스트", "Context"),
            ctx,
            if s.unread() {
                t("미확인 결과", "Unread results")
            } else {
                t("새 결과 없음", "No new results")
            },
            tps_label,
        );
        if let Some(parent) = &parent {
            label.push_str(" · ");
            label.push_str(parent);
        }
        let ax_key = key.clone();
        let entity = c.weak_entity();
        let primary = row()
            .id(format!("session-{}-{}", s.source, s.id))
            .role(Role::Button)
            .aria_label(label)
            .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                let _ = entity.update(c, |b, c| {
                    b.select(ax_key.clone());
                    if f32::from(w.viewport_size().width) < 1020. {
                        b.root.focus(w, c);
                    } else if let Some(focus) = b.row_focus.get(&ax_key) {
                        focus.focus(w, c);
                    }
                    c.notify();
                });
            })
            .aria_selected(picked)
            .track_focus(&self.row_focus[&key])
            .tab_stop(true)
            .h_full()
            .flex_none()
            .w(px(left_w))
            .pr(px(14.))
            .gap(px(12.))
            .rounded(px(8.))
            .tooltip(tip(format!(
                "{} · {}{}\n{}\n{}",
                display_name,
                source,
                parent
                    .as_ref()
                    .map_or_else(String::new, |parent| format!("\n{parent}")),
                observation,
                if lost {
                    format!(
                        "{} {} · TPS {}",
                        t("마지막 수신", "Last signal"),
                        clock(s.last),
                        tps_label
                    )
                } else {
                    format!(
                        "{} · TPS {} · {} {}",
                        observation_time(s),
                        tps_label,
                        t("컨텍스트", "Context"),
                        ctx
                    )
                }
            )))
            .cursor_pointer()
            .focus_visible(|s| s.border_1().border_color(rgb(ACCENT)))
            .on_click(c.listener(move |b, _, w, c| {
                b.select(k.clone());
                if f32::from(w.viewport_size().width) < 1020. {
                    b.root.focus(w, c);
                } else if let Some(focus) = b.row_focus.get(&k) {
                    focus.focus(w, c);
                }
                c.notify();
            }));
        let prompt = row_prompt_text(self.session_prompt(s));
        let layout = RowLayout::for_lines(prompt.is_some(), parent.is_some());
        let compact_gap = prompt.is_some() || parent.is_some();
        let metadata = s
            .local
            .as_ref()
            .and_then(|d| d.branch.as_deref())
            .map(|b| format!("{} · {b}", s.source))
            .unwrap_or_else(|| source.to_owned());
        let identity = col()
            .flex_1()
            .min_w_0()
            .gap(px(if compact_gap { 2. } else { 3. }))
            .child(
                row()
                    .min_w_0()
                    .gap(px(4.))
                    .when_some(session_folder_prefix(s), |r, folder| {
                        r.child(
                            txt(folder.to_owned(), 12.5, MUTED)
                                .max_w(relative(0.42))
                                .truncate(),
                        )
                        .child(txt("/", 12.5, DIM))
                    })
                    .child(
                        txt(s.name().to_owned(), if compact { 13.5 } else { 14.5 }, TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    ),
            )
            .when_some(prompt, |col, text| {
                col.child(
                    txt(text, if compact { 11. } else { 12. }, PROMPT)
                        .min_w_0()
                        .w_full()
                        .truncate(),
                )
            })
            .children(parent.map(|p| txt(p, 10.5, MUTED).min_w_0().truncate()))
            .child(mono(metadata, 11., DIM).min_w_0().truncate());
        let warning = percent(s).is_some_and(|n| n >= 80.);
        let (status, secondary, secondary_color) = if let Some(issue) = issue {
            (
                issue.to_owned(),
                last.unwrap_or_else(|| phase.label().to_owned()),
                if paused { AMBER } else { RED },
            )
        } else if acked_issue {
            (
                acknowledged_issue_label(s).into(),
                phase.label().to_owned(),
                MUTED,
            )
        } else if unread_primary {
            let unread = unread_count(s);
            let headline = if locale().is_en() {
                if unread > 1 {
                    format!("{unread} Unread")
                } else {
                    "Unread Result".into()
                }
            } else if unread > 1 {
                format!("미확인 {unread}건")
            } else {
                "미확인 결과".into()
            };
            let metric = last.unwrap_or_else(|| ctx.clone());
            (headline, metric, PROMPT)
        } else if let Some(reason) = reason {
            let metric = if ctx != "—" {
                if warning {
                    format!("! {ctx}")
                } else {
                    format!("{ctx} ctx")
                }
            } else {
                reason.to_owned()
            };
            (
                phase.label().into(),
                metric,
                if warning { AMBER } else { PROMPT },
            )
        } else {
            let metric = match (tps, ctx.as_str()) {
                (Some(tps_val), "—") => tps_val.compact_text().0,
                (Some(tps_val), c_str) => {
                    let (rate_s, live) = tps_val.compact_text();
                    if live {
                        if warning {
                            format!("{rate_s} · ! {c_str}")
                        } else {
                            format!("{rate_s} · {c_str}")
                        }
                    } else if warning {
                        format!("! {c_str}")
                    } else {
                        format!("{c_str} ctx")
                    }
                }
                (None, "—") => "—".into(),
                (None, c_str) => {
                    if warning {
                        format!("! {c_str}")
                    } else {
                        format!("{c_str} ctx")
                    }
                }
            };
            let metric_color = if warning {
                AMBER
            } else if tps.is_some_and(|v| matches!(v, RowTps::Live(..))) {
                SUB
            } else {
                PROMPT
            };
            (phase.label().into(), metric, metric_color)
        };
        let badge_icon = phase_icon(phase, lost, unread_primary, s);
        let row_bg = if picked { SELECTED } else { BG };
        let mut r = row()
            .id(format!("row-{}-{}", s.source, s.id))
            .px(px(12.))
            .h(px(layout.height))
            .w_full()
            .flex_none()
            .gap_0()
            .rounded(px(10.))
            .border_1()
            .border_color(if picked {
                tint(ACCENT, 0.55)
            } else {
                gpui::transparent_black().into()
            })
            .bg(rgb(row_bg))
            .hover(move |r| {
                if picked {
                    r.bg(rgb(SELECTED)).border_color(tint(ACCENT, 0.65))
                } else if lost {
                    r.bg(tint(RED, 0.085)).border_color(tint(RED, 0.48))
                } else {
                    r.bg(rgb(SURFACE)).border_color(rgb(BORDER_SUBTLE))
                }
            })
            .child(
                primary
                    .child(icon_badge(
                        badge_icon,
                        color,
                        if compact { 26. } else { 30. },
                        if compact { 14. } else { 16. },
                    ))
                    .child(identity)
                    .child(
                        col()
                            .w(px(status_w))
                            .flex_none()
                            .items_end()
                            .gap(px(2.))
                            .child(
                                txt(status, if compact { 12. } else { 13. }, color)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .max_w(px(status_w))
                                    .truncate(),
                            )
                            .child(
                                mono(secondary, if compact { 11. } else { 11.5 }, secondary_color)
                                    .max_w(px(status_w))
                                    .truncate(),
                            ),
                    ),
            );
        if self.timeline {
            let mut track = div()
                .relative()
                .h_full()
                .min_w_0()
                .flex_1()
                .overflow_hidden();
            let mut marks = s.activity_marks().peekable();
            let horizon = if self.status.is_some() {
                self.received.unwrap_or(s.last).min(at)
            } else {
                at
            };
            // Recessed timeline track well across full row width (video `.tl-track`).
            track = track.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(layout.bar_top))
                    .h(px(layout.bar_height))
                    .rounded(px(7.))
                    .bg(rgb(SURFACE)),
            );
            while let Some((n, m)) = marks.next() {
                let ended = m.phase.settled();
                let until = if ended {
                    m.at
                } else {
                    marks.peek().map_or(horizon, |(_, v)| v.at).min(horizon)
                };
                let Some(geom) = segment_geometry(m.at, until, ended, start, end) else {
                    continue;
                };
                let left = geom.left;
                let frac = geom.width;
                let color = tone(m.phase);
                let k = key.clone();
                let label = m.phase.label();
                let is_gap = m.phase == Phase::Gap;
                let mut pill = segment(left, frac, color, is_gap)
                    .top(px(layout.bar_top))
                    .h(px(layout.bar_height))
                    .overflow_hidden()
                    .id(format!("bar-{}-{}-{n}", s.source, s.id))
                    .role(Role::Button)
                    .aria_label(format!("{label} · {}", elapsed(until - m.at)))
                    .cursor_pointer()
                    .hover(move |s| s.border_1().border_color(rgb(color)))
                    .tooltip(tip(if geom.ended {
                        format!(
                            "{} · {label}\n{}",
                            clock(m.at),
                            display_evidence(&m.evidence)
                        )
                    } else {
                        format!(
                            "{} – {} · {}\n{label} · {}",
                            clock(m.at),
                            clock(until),
                            elapsed(until - m.at),
                            display_evidence(&m.evidence)
                        )
                    }))
                    .on_click(c.listener(move |b, _, _, c| {
                        c.stop_propagation();
                        let restore = b.detail;
                        b.select(k.clone());
                        b.detail = restore;
                        b.flow();
                        c.notify();
                    }));
                if geom.ended {
                    pill = pill
                        .w(px(8.))
                        .h(px(layout.dot_height))
                        .top(px(layout.dot_top))
                        .rounded(px(4.))
                        .bg(rgb(color))
                        .aria_label(format!("{label} · {}", clock(m.at)));
                } else {
                    if is_gap {
                        pill = pill.child(
                            canvas(
                                |_, _, _| (),
                                |bounds, _, w, _| {
                                    let mut path = PathBuilder::stroke(px(4.5));
                                    let width = f32::from(bounds.size.width);
                                    let height = f32::from(bounds.size.height);
                                    let mut x0 = -height;
                                    while x0 < width {
                                        let x_start = x0.max(0.);
                                        let y_start = height - (x_start - x0);
                                        let x_end = (x0 + height).min(width);
                                        let y_end = height - (x_end - x0);
                                        if x_end > x_start {
                                            path.move_to(point(
                                                bounds.left() + px(x_start),
                                                bounds.top() + px(y_start),
                                            ));
                                            path.line_to(point(
                                                bounds.left() + px(x_end),
                                                bounds.top() + px(y_end),
                                            ));
                                        }
                                        x0 += 11.;
                                    }
                                    if let Ok(path) = path.build() {
                                        w.paint_path(path, rgba(0xef73794d));
                                    }
                                },
                            )
                            .absolute()
                            .size_full(),
                        );
                    }
                    // Flush 3px solid bottom semantic accent strip on every timed segment.
                    pill = pill.child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(3.))
                            .bg(rgb(color)),
                    );
                }
                if !geom.ended
                    && let Some(caption) =
                        segment_label_text(label, until - m.at, frac * right, locale())
                {
                    pill = pill.child(
                        txt(caption, 11.5, soft_tone(m.phase))
                            .font_weight(FontWeight::MEDIUM)
                            .min_w_0()
                            .flex_shrink_1()
                            .px(px(8.))
                            .pb(px(2.))
                            .truncate(),
                    );
                }
                track = track.child(pill);
            }
            r = r.child(track);
        } else {
            r = r.child(txt(observation_time(s), 12., SUB).flex_1());
        }
        let kind = category(s);
        let cause = self.issue_cause(s);
        let browser = Self::original(s).is_some();
        let action = if lost {
            match cause {
                Some(IssueCause::CollectorOffline) => Some(t("수집기 재시작", "Restart")),
                Some(IssueCause::Paused) => Some(t("관측 재개", "Resume")),
                _ => Some(t("연결 확인", "Check link")),
            }
        } else if kind == 2 {
            Some(t("결과 보기", "View result"))
        } else if kind == 0 && browser {
            Some(t("원본 열기 ↗", "Open tab ↗"))
        } else if kind == 0 {
            Some(t("대기 확인", "Review wait"))
        } else if kind == 3 {
            Some(t("문제 확인함", "Ack issue"))
        } else if browser && !self.detail {
            Some(t("원본 열기 ↗", "Open tab ↗"))
        } else {
            None
        };
        let mut actions = row().justify_end().w(px(action_w)).flex_none();
        if let Some(label) = action {
            let id = format!("action-{}-{}", s.source, s.id);
            actions = actions.child(
                button(id, label, false, c, move |b, w, c| {
                    if lost {
                        match cause {
                            Some(IssueCause::CollectorOffline) => {
                                b.select(key.clone());
                                if f32::from(w.viewport_size().width) < 1020. {
                                    b.root.focus(w, c);
                                }
                                b.restart_collector(c);
                            }
                            Some(IssueCause::Paused) => {
                                b.resume_observation(key.0.clone(), c);
                            }
                            _ => {
                                b.select(key.clone());
                                b.recovery(key.0.clone());
                            }
                        }
                    } else if kind == 3 {
                        b.ack_issue(&key, true, c);
                    } else {
                        b.select(key.clone());
                        if f32::from(w.viewport_size().width) < 1020. {
                            b.root.focus(w, c);
                        }
                        if browser && matches!(kind, 0 | 1 | 4) {
                            b.open_original(key.clone(), c);
                        }
                    }
                })
                .aria_label(format!("{label} · {display_name}")),
            );
        }
        r.child(actions)
    }
}

#[cfg(test)]
mod tests {
    use super::{RowLayout, RowTps, Session, row_prompt_text};
    use aitm::{Phase, Run, Sample, prompt::PromptPreview};

    #[test]
    fn tps_column_distinguishes_live_stale_and_previous_readings() {
        let mut s = Session {
            since: 1000,
            observers: [("stream".into(), true)].into(),
            runs: [(
                "turn".into(),
                Run {
                    phase: Phase::Generating,
                    samples: vec![Sample {
                        at: 5000,
                        tokens: 210,
                        estimated: false,
                        call: String::new(),
                    }],
                    ..Run::default()
                },
            )]
            .into(),
            speeds: vec![(5000, 32.)],
            ..Session::default()
        };
        assert_eq!(RowTps::read(&s, 6000, true), Some(RowTps::Live(42., false)));
        assert_eq!(RowTps::read(&s, 10_000, true), None);
        assert_eq!(RowTps::read(&s, 6000, false), Some(RowTps::Previous(32.)));
        s.observers.insert("stream".into(), false);
        assert_eq!(RowTps::read(&s, 6000, true), Some(RowTps::Previous(32.)));
    }

    #[test]
    fn category_and_issue_causes_respect_acknowledged_issues() {
        use super::{IssueCause, category, issue_cause_for};
        use aitm::{AgentState, Mark};

        let mut lost_generating = Session {
            source: "ChatGPT · 1234abcd".into(),
            id: "conv-1".into(),
            observers: [("profile-1".into(), false)].into(),
            runs: [(
                "r1".into(),
                Run {
                    request: "q1".into(),
                    phase: Phase::Generating,
                    at: 1000,
                    ..Run::default()
                },
            )]
            .into(),
            marks: vec![Mark {
                at: 1200,
                phase: Phase::Gap,
                run: String::new(),
                call: String::new(),
                evidence: "브라우저 관측 신호 만료".into(),
            }],
            last: 1200,
            progress: 1000,
            since: 900,
            ..Session::default()
        };
        assert_eq!(category(&lost_generating), 3);
        assert_eq!(
            issue_cause_for(&lost_generating, false, false),
            Some(IssueCause::BrowserLost)
        );
        assert_eq!(
            issue_cause_for(&lost_generating, false, true),
            Some(IssueCause::Paused)
        );
        assert_eq!(
            issue_cause_for(&lost_generating, true, true),
            Some(IssueCause::CollectorOffline)
        );

        // Once acknowledged, a disconnected Generating session leaves group 3 and
        // goes to group 4 (not group 1 "실행 중") unless it has unread results.
        lost_generating.acknowledged_issue = lost_generating.current_issue();
        assert_eq!(category(&lost_generating), 4);
        lost_generating.results.insert("res-1".into(), false);
        assert_eq!(category(&lost_generating), 2);

        // A disconnected Waiting session that is acknowledged does NOT enter group 0 ("응답 필요").
        let mut lost_waiting = Session {
            source: "Codex".into(),
            id: "codex-1".into(),
            agent_state: Some(AgentState::Blocked),
            observers: [("local-discovery".into(), false)].into(),
            ..Session::default()
        };
        assert_eq!(category(&lost_waiting), 3);
        assert_eq!(
            issue_cause_for(&lost_waiting, false, false),
            Some(IssueCause::LocalLost)
        );
        lost_waiting.acknowledged_issue = lost_waiting.current_issue();
        assert_eq!(category(&lost_waiting), 4);

        // A Failed session leaves group 3 once acknowledged, then resurfaces on a new failed run.
        let mut failed = Session {
            source: "Codex".into(),
            id: "codex-fail".into(),
            observers: [("stream".into(), true)].into(),
            runs: [(
                "r1".into(),
                Run {
                    request: "q1".into(),
                    phase: Phase::Failed,
                    at: 2000,
                    ..Run::default()
                },
            )]
            .into(),
            marks: vec![Mark {
                at: 2000,
                phase: Phase::Failed,
                run: "r1".into(),
                call: String::new(),
                evidence: "stream".into(),
            }],
            ..Session::default()
        };
        assert_eq!(category(&failed), 3);
        assert_eq!(
            issue_cause_for(&failed, false, false),
            Some(IssueCause::Failed)
        );
        failed.acknowledged_issue = failed.current_issue();
        assert_eq!(category(&failed), 4);

        failed.runs.insert(
            "r2".into(),
            Run {
                request: "q2".into(),
                phase: Phase::Failed,
                at: 3000,
                ..Run::default()
            },
        );
        failed.marks.push(Mark {
            at: 3000,
            phase: Phase::Failed,
            run: "r2".into(),
            call: String::new(),
            evidence: "stream".into(),
        });
        assert_eq!(category(&failed), 3);
    }

    #[test]
    fn row_layout_keeps_timeline_elements_synchronized_with_session_row_heights() {
        let base = RowLayout::for_lines(false, false);
        assert_eq!(base.height, 60.);
        assert_eq!(base.bar_height, 28.);
        assert_eq!(base.bar_top, 16.);
        assert_eq!(base.dot_top, 22.);
        assert_eq!(base.accent_top, 41.);

        let with_prompt = RowLayout::for_lines(true, false);
        assert_eq!(with_prompt.height, 74.);
        assert_eq!(with_prompt, RowLayout::for_lines(false, true));
        assert!(with_prompt.bar_top > base.bar_top);
        assert_eq!(
            with_prompt.accent_top + 3.,
            with_prompt.bar_top + with_prompt.bar_height
        );
        assert_eq!(
            with_prompt.dot_top + with_prompt.dot_height / 2.,
            with_prompt.bar_top + with_prompt.bar_height / 2.
        );

        let with_both = RowLayout::for_lines(true, true);
        assert_eq!(with_both.height, 86.);
        assert!(with_both.bar_top > with_prompt.bar_top);
        assert!(with_both.accent_top + 3. < with_both.height);
    }

    #[test]
    fn row_prompt_text_normalizes_multiline_and_handles_empty() {
        assert_eq!(row_prompt_text(None), None);
        assert_eq!(
            row_prompt_text(Some(&PromptPreview {
                text: "   \n\t ".into(),
                truncated: false,
            })),
            None
        );
        assert_eq!(
            row_prompt_text(Some(&PromptPreview {
                text: "첫 줄 프롬프트\n  둘째 줄   정리".into(),
                truncated: false,
            }))
            .as_deref(),
            Some("첫 줄 프롬프트 둘째 줄 정리")
        );
        assert_eq!(
            row_prompt_text(Some(&PromptPreview {
                text: "잘린 프롬프트".into(),
                truncated: true,
            }))
            .as_deref(),
            Some("잘린 프롬프트…")
        );
    }

    #[test]
    fn attention_entry_copy_always_shows_label_and_wide_shortcut_when_registered() {
        use super::{AttentionEntryCopy, attention_entry_copy};

        assert_eq!(
            attention_entry_copy(false, true),
            AttentionEntryCopy {
                label: "확인 목록",
                shortcut: Some("⌃⌥⌘A"),
            }
        );
        assert_eq!(
            attention_entry_copy(false, false),
            AttentionEntryCopy {
                label: "확인 목록",
                shortcut: None,
            }
        );
        assert_eq!(
            attention_entry_copy(true, true),
            AttentionEntryCopy {
                label: "확인 목록",
                shortcut: None,
            }
        );
        assert_eq!(
            attention_entry_copy(true, false),
            AttentionEntryCopy {
                label: "확인 목록",
                shortcut: None,
            }
        );
    }

    #[test]
    fn ack_notices_capture_acted_session_name_and_remaining_unread_count() {
        use super::{issue_ack_notice, result_ack_notice};

        assert_eq!(
            result_ack_notice(Some("코드 리뷰"), true, 0),
            "코드 리뷰의 결과를 확인했습니다."
        );
        assert_eq!(
            result_ack_notice(Some("코드 리뷰"), true, 2),
            "코드 리뷰의 결과를 확인했습니다. · 2건 남음"
        );
        assert_eq!(
            result_ack_notice(Some("코드 리뷰"), false, 0),
            "코드 리뷰의 결과를 미확인으로 되돌렸습니다."
        );
        assert_eq!(
            result_ack_notice(Some("코드 리뷰"), false, 1),
            "코드 리뷰의 결과를 미확인으로 되돌렸습니다."
        );
        assert_eq!(
            result_ack_notice(Some("   "), true, 0),
            "결과를 확인했습니다."
        );
        assert_eq!(
            result_ack_notice(None, false, 0),
            "미확인으로 되돌렸습니다."
        );

        assert_eq!(
            issue_ack_notice(Some("경쟁 제품 조사"), true),
            "경쟁 제품 조사의 관측 문제를 확인 처리했습니다."
        );
        assert_eq!(
            issue_ack_notice(Some("경쟁 제품 조사"), false),
            "경쟁 제품 조사의 관측 문제 확인을 되돌렸습니다."
        );
        assert_eq!(
            issue_ack_notice(None, true),
            "관측 문제를 확인 처리했습니다."
        );
        assert_eq!(
            issue_ack_notice(None, false),
            "관측 문제 확인을 되돌렸습니다."
        );
        assert_eq!(
            super::bulk_issue_ack_notice(0),
            "확인할 관측 문제가 없습니다."
        );
        assert_eq!(
            super::bulk_issue_ack_notice(1),
            "관측 문제 1건을 확인 처리했습니다."
        );
        assert_eq!(
            super::bulk_issue_ack_notice(5),
            "관측 문제 5건을 모두 확인 처리했습니다."
        );
    }

    #[test]
    fn next_list_selection_continues_from_selected_session_id_across_resorts_and_filters() {
        use super::{GROUP_ORDER, Key, category, next_list_selection, sort_sessions};
        use crate::explorer::outline;
        use aitm::AgentState;
        use std::collections::{BTreeMap, BTreeSet};

        let make =
            |source: &str, id: &str, state: AgentState, connected: bool, progress: i64| Session {
                source: source.into(),
                id: id.into(),
                title: Some(id.into()),
                agent_state: Some(state),
                observers: BTreeMap::from([("demo".into(), connected)]),
                progress,
                ..Session::default()
            };
        let mut sessions = vec![
            make(
                "OpenClaw · 예시",
                "뉴스 요약 봇",
                AgentState::Blocked,
                true,
                900,
            ),
            make(
                "Claude Code · 예시",
                "로그인 오류 수정",
                AgentState::Blocked,
                true,
                890,
            ),
            Session {
                results: BTreeMap::from([("r-doc".into(), false)]),
                ..make("Gemini · 예시", "문서 초안", AgentState::Done, true, 880)
            },
            Session {
                results: BTreeMap::from([("r-review".into(), false)]),
                ..make("Claude · 예시", "코드 리뷰", AgentState::Done, true, 870)
            },
            make(
                "Grok · 예시",
                "경쟁 제품 조사",
                AgentState::Working,
                false,
                860,
            ),
            make(
                "Codex · 예시",
                "마이그레이션 검토",
                AgentState::Working,
                true,
                850,
            ),
            make(
                "Codex · 예시",
                "테스트 보강",
                AgentState::Working,
                true,
                840,
            ),
            make("Hermes · 예시", "자료 수집", AgentState::Working, true, 830),
            make(
                "ChatGPT · 예시",
                "시장 조사",
                AgentState::Working,
                true,
                820,
            ),
        ];

        let order = |sessions: &[Session], only_group: Option<usize>| -> Vec<Key> {
            let mut groups: [Vec<&Session>; 5] = Default::default();
            for s in sessions {
                groups[category(s)].push(s);
            }
            for g in &mut groups {
                sort_sessions(g);
            }
            let rows = outline(
                sessions,
                GROUP_ORDER
                    .into_iter()
                    .filter(|&g| only_group.is_none_or(|only| only == g))
                    .flat_map(|g| groups[g].iter().copied()),
                &BTreeSet::new(),
                only_group.is_some(),
                |s| s.has_unacknowledged_issue() || matches!(category(s), 0 | 2 | 3),
            );
            rows.into_iter().map(|r| r.key()).collect()
        };

        let review_key: Key = ("Claude · 예시".into(), "코드 리뷰".into());
        let doc_key: Key = ("Gemini · 예시".into(), "문서 초안".into());
        let before = order(&sessions, None);
        assert_eq!(before.iter().position(|k| k == &review_key), Some(3));

        // Acknowledge both unread results so '코드 리뷰' re-sorts into Completed at position 8 (9th row).
        sessions[2].results.insert("r-doc".into(), true);
        sessions[3].results.insert("r-review".into(), true);
        let after_ack = order(&sessions, None);
        assert_eq!(after_ack.len(), 9);
        assert_eq!(after_ack.iter().position(|k| k == &doc_key), Some(7));
        assert_eq!(after_ack.iter().position(|k| k == &review_key), Some(8));

        // Even before row focus is explicitly set, Up/Down starts from selected session ID ('코드 리뷰').
        assert_eq!(
            next_list_selection(&after_ack, None, Some(&review_key), false, None, true),
            Some(7)
        );
        assert_eq!(
            next_list_selection(&after_ack, None, Some(&review_key), false, None, false),
            Some(8)
        );

        // When filtered to '응답 필요', '코드 리뷰' is absent so arrow keys fall back to the first visible row.
        let waiting_only = order(&sessions, Some(0));
        assert_eq!(waiting_only.len(), 2);
        assert_eq!(
            next_list_selection(&waiting_only, None, Some(&review_key), false, None, false),
            Some(0)
        );
        assert_eq!(
            next_list_selection(&waiting_only, None, Some(&review_key), false, None, true),
            Some(0)
        );

        // Undoing '코드 리뷰' moves it back to unread results (index 2), and Up/Down continues from index 2.
        sessions[3].results.insert("r-review".into(), false);
        let after_undo = order(&sessions, None);
        assert_eq!(after_undo.iter().position(|k| k == &review_key), Some(2));
        assert_eq!(
            next_list_selection(&after_undo, None, Some(&review_key), false, None, true),
            Some(1)
        );
        assert_eq!(
            next_list_selection(&after_undo, None, Some(&review_key), false, None, false),
            Some(3)
        );

        // Explicit focused row wins over selected row (split-pane list navigation), and search jumps to first match.
        let focused = &after_undo[5];
        assert_eq!(
            next_list_selection(
                &after_undo,
                Some(focused),
                Some(&review_key),
                false,
                None,
                true
            ),
            Some(4)
        );
        assert_eq!(
            next_list_selection(
                &after_undo,
                Some(focused),
                Some(&review_key),
                true,
                Some(&after_undo[1]),
                false
            ),
            Some(1)
        );
        assert_eq!(
            next_list_selection(&[], None, Some(&review_key), false, None, false),
            None
        );
    }

    #[test]
    fn english_locale_copy_matches_expected_labels_without_hangul() {
        use super::{
            Locale, attention_entry_copy_for, bulk_issue_ack_notice_for, group_meta,
            issue_ack_notice_for, result_ack_notice_for,
        };
        let labels: Vec<&str> = (0..5).map(|i| group_meta(i, Locale::En).0).collect();
        assert_eq!(
            labels,
            vec![
                "Needs Response",
                "Running",
                "Unread Results",
                "Observation Issues",
                "Idle & Other"
            ]
        );
        let wide_copy = attention_entry_copy_for(false, true, Locale::En);
        assert_eq!(wide_copy.label, "Attention");
        assert_eq!(wide_copy.shortcut, Some("⌃⌥⌘A"));
        let compact_copy = attention_entry_copy_for(true, true, Locale::En);
        assert_eq!(compact_copy.label, "Attention");
        assert_eq!(compact_copy.shortcut, None);
        assert_eq!(
            result_ack_notice_for(Some("Code review"), true, 1, Locale::En),
            "Acknowledged result for Code review. · 1 remaining"
        );
        assert_eq!(
            issue_ack_notice_for(Some("Competitor analysis"), true, Locale::En),
            "Acknowledged observation issue for Competitor analysis."
        );
        assert_eq!(
            bulk_issue_ack_notice_for(2, Locale::En),
            "Acknowledged all 2 observation issues."
        );
        for text in [
            result_ack_notice_for(Some("Fix"), false, 0, Locale::En),
            issue_ack_notice_for(Some("Fix"), false, Locale::En),
            bulk_issue_ack_notice_for(1, Locale::En),
        ] {
            assert!(
                !text.chars().any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c)),
                "unexpected hangul in English copy: {text}"
            );
        }
    }

    #[test]
    fn timeline_group_headers_never_flex_grow_or_collapse_in_vertical_list() {
        use super::{GROUP_HEADER_HEIGHT, timeline_group_header_shell};
        use gpui::{DefiniteLength, Length, Styled, px, relative};

        for has_bulk_action in [false, true] {
            let mut shell = timeline_group_header_shell(has_bulk_action);
            let style = shell.style();
            assert_eq!(
                style.flex_grow,
                Some(0.0),
                "group header (bulk={has_bulk_action}) must not grow proportionally in vertical list"
            );
            assert_eq!(
                style.flex_shrink,
                Some(0.0),
                "group header (bulk={has_bulk_action}) must not shrink when timeline list scrolls"
            );
            assert_eq!(
                style.size.height,
                Some(Length::Definite(DefiniteLength::Absolute(
                    px(GROUP_HEADER_HEIGHT).into()
                ))),
                "group header height must be uniform across all groups"
            );
            assert_eq!(
                style.size.width,
                Some(Length::Definite(relative(1.0))),
                "group header must span full list width"
            );
        }
    }

    #[test]
    fn segment_geometry_handles_bounds_tiny_slices_and_single_state_invariants() {
        use super::{SegmentGeometry, segment_geometry};

        let start = 1_000_000;
        let span = 900_000; // 15 minutes
        let end = start + span;

        // Invalid / degenerate window spans or out-of-window marks produce None.
        assert_eq!(segment_geometry(start, end, false, start, start), None);
        assert_eq!(segment_geometry(start, end, false, end, start), None);
        assert_eq!(segment_geometry(end, end + 1000, false, start, end), None);
        // Timed segment ending right at the left edge must NOT emit a 0-width phantom sliver.
        assert_eq!(
            segment_geometry(start - 60_000, start, false, start, end),
            None
        );
        assert_eq!(
            segment_geometry(start - 60_000, start - 1, false, start, end),
            None
        );
        // Zero-duration or out-of-order timed intervals produce None.
        assert_eq!(
            segment_geometry(start + 10_000, start + 10_000, false, start, end),
            None
        );
        assert_eq!(
            segment_geometry(start + 20_000, start + 10_000, false, start, end),
            None
        );

        // 0.1% tiny Running slice + 99.9% Waiting/Idle/Gap slice tile [0, 1] without overflow.
        let split = start + 900; // 0.9s = 0.1% of 900s
        let tiny = segment_geometry(start, split, false, start, end).expect("tiny slice visible");
        let rest = segment_geometry(split, end, false, start, end).expect("rest slice visible");
        assert_eq!(tiny.left, 0.0);
        assert!((tiny.width - 0.001).abs() < 1e-6);
        assert!((rest.left - 0.001).abs() < 1e-6);
        assert!((rest.width - 0.999).abs() < 1e-6);
        assert!((tiny.width + rest.width - 1.0).abs() < 1e-6);
        assert!(tiny.left + tiny.width <= 1.0 + 1e-6);
        assert!(rest.left + rest.width <= 1.0 + 1e-6);

        // 100% single-state spanning before start and after end clamps cleanly to [0, 1].
        let full = segment_geometry(start - 300_000, end + 300_000, false, start, end)
            .expect("full-window segment");
        assert_eq!(
            full,
            SegmentGeometry {
                left: 0.0,
                width: 1.0,
                ended: false,
            }
        );

        // Mixed chronological sequence with Observation Gap stays within [0, 1].
        let points = [start, start + 30_000, start + 180_000, start + 450_000, end];
        let mut total_w = 0.0_f32;
        for pair in points.windows(2) {
            let g = segment_geometry(pair[0], pair[1], false, start, end).expect("segment");
            assert!(g.left >= 0.0 && g.width > 0.0 && g.left + g.width <= 1.0 + 1e-6);
            total_w += g.width;
        }
        assert!((total_w - 1.0).abs() < 1e-5);

        // Settled (ended) dot markers respect window bounds.
        assert_eq!(
            segment_geometry(start - 1, start - 1, true, start, end),
            None
        );
        assert_eq!(segment_geometry(end, end, true, start, end), None);
        assert_eq!(
            segment_geometry(start, start, true, start, end),
            Some(SegmentGeometry {
                left: 0.0,
                width: 0.0,
                ended: true,
            })
        );
        let mid = segment_geometry(start + span / 2, start + span / 2, true, start, end)
            .expect("mid dot");
        assert!(mid.ended);
        assert!((mid.left - 0.5).abs() < 1e-6);
        assert_eq!(mid.width, 0.0);
    }

    #[test]
    fn segment_label_text_fits_korean_and_english_without_clipping_narrow_slices() {
        use super::{Locale, segment_label_text};

        // Zero, negative, NaN, infinite, and tiny sliver widths never emit a label.
        for bad_w in [0.0, -10.0, f32::NAN, f32::INFINITY, 3.0, 24.0] {
            assert_eq!(
                segment_label_text("실행 중", 5_000, bad_w, Locale::Ko),
                None
            );
            assert_eq!(
                segment_label_text("Running", 5_000, bad_w, Locale::En),
                None
            );
        }

        // Empty label never renders.
        assert_eq!(segment_label_text("", 5_000, 300.0, Locale::Ko), None);

        // Longer Korean labels like "에이전트 대기" must stay hidden at 55px (avoids hard clip),
        // appear as short label around 90px, and include duration when wide enough.
        assert_eq!(
            segment_label_text("에이전트 대기", 620_000, 55.0, Locale::Ko),
            None
        );
        assert_eq!(
            segment_label_text("에이전트 대기", 620_000, 95.0, Locale::Ko).as_deref(),
            Some("에이전트 대기")
        );
        assert_eq!(
            segment_label_text("에이전트 대기", 620_000, 170.0, Locale::Ko).as_deref(),
            Some("에이전트 대기 · 10분 20초")
        );

        // English Observation Gap hides when narrow, shows short label mid-width, full when wide.
        assert_eq!(
            segment_label_text("Observation gap", 182_000, 70.0, Locale::En),
            None
        );
        assert_eq!(
            segment_label_text("Observation gap", 182_000, 125.0, Locale::En).as_deref(),
            Some("Observation gap")
        );
        assert_eq!(
            segment_label_text("Observation gap", 182_000, 190.0, Locale::En).as_deref(),
            Some("Observation gap · 3m 2s")
        );
    }
}
