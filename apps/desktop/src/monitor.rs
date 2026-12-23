use super::*;
pub(super) type ResultBatch = Vec<(String, String, Vec<String>)>;

fn unread_batch(group: &[&Session]) -> ResultBatch {
    group
        .iter()
        .filter_map(|s| {
            let ids: Vec<_> = s
                .results
                .iter()
                .filter(|(_, read)| !**read)
                .map(|(id, _)| id.clone())
                .collect();
            (!ids.is_empty()).then(|| (s.source.clone(), s.id.clone(), ids))
        })
        .collect()
}

impl Board {
    fn mark_results(&mut self, targets: &ResultBatch, read: bool, c: &mut Context<Self>) {
        if targets.is_empty() || self.status.is_some() {
            return;
        }
        self.result_batch_error = send(Request::AckResults {
            targets: targets.clone(),
            value: read,
        })
        .is_err();
        if !self.result_batch_error {
            let keys = targets
                .iter()
                .map(|(source, id, _)| (source.clone(), id.clone()))
                .collect::<Vec<_>>();
            let results: BTreeMap<_, _> = keys.iter().zip(targets.iter().map(|t| &t.2)).collect();
            self.edit_feed_sessions(c, &keys, |s| {
                for id in results[&(s.source.clone(), s.id.clone())] {
                    if let Some(v) = s.results.get_mut(id) {
                        *v = read;
                    }
                }
            });
            self.result_undo = if read { targets.clone() } else { Vec::new() };
            self.reveal_selected_row(c);
        }
        self.poll_collector(c);
    }
}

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
        if online && s.connected() && !s.phase().ended() {
            live_speed(s, at).map(|(rate, estimated)| Self::Live(rate, estimated))
        } else {
            s.speeds.last().map(|(_, rate)| Self::Previous(*rate))
        }
    }

    pub(super) fn description(self) -> String {
        match self {
            Self::Live(rate, estimated) => format!("{} tok/s", format_speed((rate, estimated))),
            Self::Previous(rate) => format!("{rate:.1} tok/s · {}", tr(Msg::CommonPrevShort)),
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
            tr(Msg::MonitorLastActive),
            t_val.with_timezone(&chrono::Local).format("%m-%d %H:%M")
        )
    } else {
        format!("{} {}", tr(Msg::MonitorObserved), clock(s.last))
    }
}

pub(super) fn waiting_reason(s: &Session) -> Option<&str> {
    waiting_reason_for(s, locale())
}

pub(super) fn waiting_reason_for(s: &Session, loc: Locale) -> Option<&str> {
    let reason = s.current()?.waiting_reason.as_deref()?.trim();
    match (s.phase(), reason) {
        (Phase::Waiting, "approval") => Some(tr_for(loc, Msg::MonitorApprovalNeeded)),
        (Phase::Waiting, "user_input") => Some(tr_for(loc, Msg::MonitorInputNeeded)),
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
        fmt_for(loc, Msg::CommonAgo, &[("span", &span)])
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
        tr(Msg::MonitorDisconnectedAcked)
    } else {
        tr(Msg::MonitorFailedAcked)
    }
}

pub(super) fn category(s: &Session) -> usize {
    match s.monitor_group() {
        aitm::MonitorGroup::NeedsResponse => 0,
        aitm::MonitorGroup::Running => RUNNING_GROUP,
        aitm::MonitorGroup::Unread => 2,
        aitm::MonitorGroup::Issue => 3,
        aitm::MonitorGroup::Idle => 4,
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
        0 => (tr_for(loc, Msg::CommonNeedsResponse), "circle-alert", AMBER),
        1 => (tr_for(loc, Msg::CommonRunning), "activity", GREEN),
        2 => (tr_for(loc, Msg::CommonUnreadResults), "inbox", BLUE),
        3 => (tr_for(loc, Msg::CommonObservationIssues), "unplug", RED),
        _ => (tr_for(loc, Msg::MonitorIdleOther), "moon", SUB),
    }
}
pub(super) const GROUP_ORDER: [usize; 5] = [0, 2, 3, 1, 4];
pub(super) const RUNNING_GROUP: usize = 1;
pub(super) const DEFAULT_TREE_GROUPS: [bool; 5] = [false; 5];
pub(super) const DEFAULT_TIMELINE_GROUPS: [bool; 5] = [false, true, false, false, false];
pub(super) const GROUP_HEADER_HEIGHT: f32 = density::TIMELINE_GROUP_H;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MonitorGroupFilters {
    pub tree: [bool; 5],
    pub timeline: [bool; 5],
}

impl Default for MonitorGroupFilters {
    fn default() -> Self {
        Self {
            tree: DEFAULT_TREE_GROUPS,
            timeline: DEFAULT_TIMELINE_GROUPS,
        }
    }
}

impl MonitorGroupFilters {
    pub(super) fn for_view(&self, timeline: bool) -> &[bool; 5] {
        if timeline { &self.timeline } else { &self.tree }
    }

    pub(super) fn for_view_mut(&mut self, timeline: bool) -> &mut [bool; 5] {
        if timeline {
            &mut self.timeline
        } else {
            &mut self.tree
        }
    }

    pub(super) fn enabled(&self, timeline: bool, group: usize) -> bool {
        let active = self.for_view(timeline);
        !active.contains(&true) || active[group]
    }

    pub(super) fn has_active(&self, timeline: bool) -> bool {
        self.for_view(timeline).contains(&true)
    }

    pub(super) fn is_running_only(&self, timeline: bool) -> bool {
        *self.for_view(timeline) == DEFAULT_TIMELINE_GROUPS
    }

    pub(super) fn toggle(&mut self, timeline: bool, group: usize) {
        let active = self.for_view_mut(timeline);
        active[group] = !active[group];
    }

    pub(super) fn clear_view(&mut self, timeline: bool) {
        *self.for_view_mut(timeline) = [false; 5];
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn select_only(&mut self, timeline: bool, group: usize) {
        let active = self.for_view_mut(timeline);
        *active = [false; 5];
        active[group] = true;
    }

    pub(super) fn ensure_group_visible(&mut self, timeline: bool, group: usize) -> bool {
        if !self.enabled(timeline, group) {
            self.clear_view(timeline);
            true
        } else {
            false
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RunningEmptyCopy {
    pub icon: &'static str,
    pub heading: &'static str,
    pub detail: String,
}

pub(super) fn running_empty_copy(
    total_sessions: usize,
    running_sessions: usize,
    other_matches: usize,
    has_query: bool,
    offline: bool,
    loc: Locale,
) -> RunningEmptyCopy {
    if !has_query {
        let detail = if offline {
            tr_for(loc, Msg::MonitorCollectorOfflineRunningUnverified).to_owned()
        } else if total_sessions > 0 {
            plural_for(
                loc,
                Msg::MonitorObservedNotRunningOne,
                Msg::MonitorObservedNotRunningOther,
                total_sessions,
            )
        } else {
            tr_for(loc, Msg::MonitorNoSessionsCurrentlyObserved).to_owned()
        };
        RunningEmptyCopy {
            icon: "activity",
            heading: tr_for(loc, Msg::MonitorNoRunningSessions),
            detail,
        }
    } else {
        let detail = if other_matches > 0 {
            plural_for(
                loc,
                Msg::MonitorOtherMatchesOne,
                Msg::MonitorOtherMatchesOther,
                other_matches,
            )
        } else if running_sessions > 0 {
            plural_for(
                loc,
                Msg::MonitorRunningNoneMatchOne,
                Msg::MonitorRunningNoneMatchOther,
                running_sessions,
            )
        } else {
            tr_for(loc, Msg::MonitorNoSessionsRunningSwitchAll).to_owned()
        };
        RunningEmptyCopy {
            icon: "search",
            heading: tr_for(loc, Msg::MonitorNoRunningSessionsMatch),
            detail,
        }
    }
}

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

fn is_east_asian_wide(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x11FF
            | 0x2E80..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE6F
            | 0xFF01..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x20000..=0x3FFFF
    )
}

pub(super) fn estimated_segment_label_width(text: &str) -> f32 {
    let text_w: f32 = text
        .chars()
        .map(|ch| {
            if ch == ' ' || ch == '·' {
                3.8
            } else if is_east_asian_wide(ch) {
                10.5
            } else {
                6.6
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
fn action_width_for(compact: bool, loc: Locale) -> f32 {
    if compact {
        if loc.is_cjk() {
            76.
        } else if loc == Locale::En {
            86.
        } else {
            90.
        }
    } else if loc.is_cjk() {
        84.
    } else if loc == Locale::En {
        96.
    } else {
        104.
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TimelineLayout {
    pub dense: bool,
    pub list_pad: f32,
    pub left_w: f32,
    pub status_w: f32,
    pub action_w: f32,
    pub track_w: f32,
}

impl TimelineLayout {
    pub(super) fn compute(board_width: f32, compact: bool, loc: Locale) -> Self {
        let board_width = board_width.max(0.);
        let dense = compact || board_width < 880.;
        let list_pad = if dense { 6. } else { 10. };
        let action_w = action_width_for(dense, loc);
        let left_w = if dense {
            (board_width * 0.38).clamp(236., 310.)
        } else {
            (board_width * 0.33).clamp(310., 410.)
        };
        let status_w = if dense { 96. } else { 124. };
        let track_w = (board_width - list_pad * 2. - 18. - left_w - action_w).max(0.);
        Self {
            dense,
            list_pad,
            left_w,
            status_w,
            action_w,
            track_w,
        }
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
            (false, false) => density::TIMELINE_ROW_BASE,
            (true, false) | (false, true) => density::TIMELINE_ROW_3,
            (true, true) => density::TIMELINE_ROW_4,
        };
        let bar_height: f32 = density::TIMELINE_BAR_H;
        let dot_height: f32 = density::TIMELINE_DOT_H;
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
        label: tr_for(loc, Msg::MonitorAttentionShort),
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
    let base = match (name, acknowledged) {
        (Some(name), true) => fmt_for(loc, Msg::MonitorNoticeResultAckNamed, &[("name", name)]),
        (Some(name), false) => fmt_for(loc, Msg::MonitorNoticeResultUnackNamed, &[("name", name)]),
        (None, true) => tr_for(loc, Msg::MonitorNoticeResultAck).to_owned(),
        (None, false) => tr_for(loc, Msg::MonitorNoticeResultUnack).to_owned(),
    };
    if acknowledged && remaining_unread > 0 {
        let count_s = remaining_unread.to_string();
        fmt_for(
            loc,
            Msg::MonitorNoticeResultRemaining,
            &[("base", &base), ("count", &count_s)],
        )
    } else {
        base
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
    match (name, acknowledged) {
        (Some(name), true) => fmt_for(loc, Msg::MonitorNoticeIssueAckNamed, &[("name", name)]),
        (Some(name), false) => fmt_for(loc, Msg::MonitorNoticeIssueUnackNamed, &[("name", name)]),
        (None, true) => tr_for(loc, Msg::MonitorNoticeIssueAck).to_owned(),
        (None, false) => tr_for(loc, Msg::MonitorNoticeIssueUnack).to_owned(),
    }
}

pub(super) fn bulk_issue_ack_notice(count: usize) -> String {
    bulk_issue_ack_notice_for(count, locale())
}

pub(super) fn bulk_issue_ack_notice_for(count: usize, loc: Locale) -> String {
    if count == 0 {
        tr_for(loc, Msg::MonitorNoticeBulkIssueZero).to_owned()
    } else if count == 1 {
        let count_s = count.to_string();
        fmt_for(loc, Msg::MonitorNoticeBulkIssueOne, &[("count", &count_s)])
    } else {
        let count_s = count.to_string();
        fmt_for(
            loc,
            Msg::MonitorNoticeBulkIssueOther,
            &[("count", &count_s)],
        )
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
            tr(Msg::CollectorOffline)
        } else if self.data.is_paused(&s.source) {
            tr(Msg::TopBarLeadObservationPaused)
        } else {
            tr(Msg::CommonObservationLost)
        }
    }

    pub(super) fn session_group(&self, s: &Session) -> usize {
        if self.collector_lost(s) {
            3
        } else {
            category(s)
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
                groups[self.session_group(s)].push(s.as_ref());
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

    pub(super) fn active_groups(&self) -> &[bool; 5] {
        self.group_filters.for_view(self.timeline)
    }

    pub(super) fn has_active_group_filter(&self) -> bool {
        self.group_filters.has_active(self.timeline)
    }

    pub(super) fn enabled(&self, i: usize) -> bool {
        self.group_filters.enabled(self.timeline, i)
    }

    pub(super) fn ensure_session_visible(
        &mut self,
        key: &Key,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let Some(session) = self.data.get_session(&key.0, &key.1) else {
            return;
        };
        let group = self.session_group(session);
        let query = self.query(c);
        let matches_query = session.matches_search(&query);
        self.group_filters
            .ensure_group_visible(self.timeline, group);
        self.collapsed.remove(&group);
        if self.source.as_ref().is_some_and(|src| src != &key.0) {
            self.source = None;
        }
        if !query.is_empty() && !matches_query {
            self.search.update(c, |s, c| s.set_value("", w, c));
        }
    }

    pub(super) fn ensure_session_group_visible(&mut self, key: &Key) {
        let Some(session) = self.data.get_session(&key.0, &key.1) else {
            return;
        };
        let group = self.session_group(session);
        self.group_filters
            .ensure_group_visible(self.timeline, group);
        self.collapsed.remove(&group);
        if self.source.as_ref().is_some_and(|src| src != &key.0) {
            self.source = None;
        }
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
            && self.visible_row_index(&key, c).is_some()
        {
            if let Some(focus) = self.row_focus.get(&key) {
                focus.focus(w, c);
            }
            // Keep the list at its last position. Arrow navigation scrolls on the next move.
            return;
        }
        self.root.focus(w, c);
    }

    pub(super) fn monitor(&mut self, compact: bool, w: &mut Window, c: &mut Context<Self>) -> Div {
        self.ensure_row_focus(c);
        let data = self.data.clone();
        let query = self.query(c);
        let groups = self.groups_for(&data, &query);
        let viewport_width = f32::from(w.viewport_size().width);
        let width = board_available_width(viewport_width, self.detail);
        let narrow_board = compact || width < 880.;
        let compact_toolbar = narrow_board || (!locale().is_cjk() && width < 1120.);
        let mut top = row()
            .flex_wrap()
            .flex_none()
            .min_h(px(density::TOOLBAR_H))
            .gap(px(5.))
            .px(px(if narrow_board {
                density::PAGE_PAD_X_COMPACT
            } else {
                density::PAGE_PAD_X
            }))
            .py(px(6.))
            .bg(rgb(SURFACE_DIM))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE));
        let any_active = self.has_active_group_filter();
        let active_groups = *self.active_groups();
        for i in GROUP_ORDER {
            let (label, icon, color) = group_meta(i, locale());
            let n = groups[i].len();
            if i == 4 && n == 0 && !active_groups[i] {
                continue;
            }
            let active = active_groups[i];
            let chip_icon = if active || n > 0 { color } else { DIM };
            let chip_text = if active {
                color
            } else if any_active {
                if n > 0 { SUB } else { DIM }
            } else if n > 0 {
                color
            } else {
                DIM
            };
            let chip_bg = if active {
                tint(color, 0.24)
            } else if any_active {
                rgb(SURFACE)
            } else if n > 0 {
                tint(color, 0.13)
            } else {
                rgb(SURFACE)
            };
            let chip_border = if active {
                tint(color, 0.78)
            } else if any_active {
                if n > 0 {
                    tint(color, 0.24)
                } else {
                    rgb(BORDER_SUBTLE)
                }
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
                            b.group_filters.toggle(b.timeline, i);
                            b.reveal_selected_row(c);
                        },
                    )
                    .aria_selected(active)
                    .h(px(density::CONTROL_H))
                    .px(px(if compact_toolbar { 7. } else { 8. }))
                    .gap(px(5.))
                    .rounded(px(6.))
                    .bg(chip_bg)
                    .border_color(chip_border)
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(chip_text))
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
                    .child(glyph(icon, chip_icon, 12.5))
                    .child(label)
                    .child(mono(n.to_string(), 11.5, chip_icon).font_weight(FontWeight::SEMIBOLD)),
                );
        }
        top = top.child(div().flex_1());
        #[cfg(target_os = "macos")]
        {
            let entry = attention_entry_copy(compact_toolbar, attention::registered());
            top = top.child(
                control(
                    "attention-open",
                    tr(Msg::MonitorOpenAttentionList),
                    false,
                    c,
                    |_, _, c| attention::show(c),
                )
                .h(px(density::CONTROL_H))
                .px(px(8.))
                .gap(px(5.))
                .rounded(px(6.))
                .text_size(px(11.5))
                .child(glyph("inbox", ACCENT, 12.5))
                .child(entry.label)
                .when_some(entry.shortcut, |btn, shortcut| btn.child(kbd(shortcut))),
            );
        }
        let view_switch = row()
            .flex_none()
            .h(px(density::CONTROL_H))
            .p(px(2.))
            .gap(px(2.))
            .rounded(px(6.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(BORDER_NODE))
            .child(
                control(
                    "view-tree",
                    tr(Msg::MonitorTreeList),
                    !self.timeline,
                    c,
                    |b, _, _| b.set_timeline(false),
                )
                .aria_selected(!self.timeline)
                .h(px(20.))
                .px(px(8.))
                .rounded(px(4.))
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
                .text_size(px(11.))
                .text_color(rgb(if !self.timeline { ACCENT } else { MUTED }))
                .child(tr(Msg::MonitorTreeList)),
            )
            .child(
                control(
                    "view-timeline",
                    tr(Msg::MonitorTimeline),
                    self.timeline,
                    c,
                    |b, _, _| b.set_timeline(true),
                )
                .aria_selected(self.timeline)
                .h(px(20.))
                .px(px(8.))
                .rounded(px(4.))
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
                .text_size(px(11.))
                .text_color(rgb(if self.timeline { ACCENT } else { MUTED }))
                .child(tr(Msg::MonitorTimeline)),
            );
        top = top.child(view_switch);
        top = top.child(
            button(
                "display",
                if self.source.is_some() {
                    tr(Msg::MonitorDisplayFiltered)
                } else {
                    tr(Msg::MonitorDisplay)
                },
                self.display,
                c,
                |b, _, _| b.display = !b.display,
            )
            .px(px(8.))
            .text_size(px(11.5)),
        );
        if self.timeline {
            top = top.child(
                row()
                    .flex_none()
                    .gap(px(3.))
                    .child(button("zoom-out", "−", false, c, |b, _, _| b.zoom(false)).px(px(7.)))
                    .child(button("zoom-in", "+", false, c, |b, _, _| b.zoom(true)).px(px(7.)))
                    .child(
                        button(
                            "present",
                            tr(Msg::MonitorNow),
                            self.end.is_none(),
                            c,
                            |b, _, _| b.end = None,
                        )
                        .px(px(8.))
                        .text_size(px(11.5)),
                    ),
            );
        }
        if width < 960. {
            let warnings = groups
                .iter()
                .enumerate()
                .filter(|(i, _)| self.enabled(*i))
                .flat_map(|(_, sessions)| sessions)
                .filter(|s| percent(s).is_some_and(|p| p >= 80.))
                .count();
            if warnings > 0 {
                top = top.child(tag(
                    fmt(Msg::PerfContextWarning, &[("count", &warnings.to_string())]),
                    AMBER_SOFT,
                ));
            }
        }
        let hidden = groups[0].len() + groups[2].len() + groups[3].len();
        if self.group_filters.is_running_only(self.timeline) && hidden > 0 {
            top = top.child(
                button(
                    "show-attention",
                    fmt(
                        Msg::MonitorHiddenAttention,
                        &[("count", &hidden.to_string())],
                    ),
                    false,
                    c,
                    |b, _, c| {
                        b.group_filters.clear_view(b.timeline);
                        b.reveal_selected_row(c);
                    },
                )
                .text_color(rgb(AMBER_SOFT)),
            );
        }
        let mut board = panel().flex_1().child(top);
        let batch = if self.enabled(2) {
            unread_batch(&groups[2])
        } else {
            Vec::new()
        };
        if self.status.is_none()
            && (!batch.is_empty() || !self.result_undo.is_empty() || self.result_batch_error)
        {
            let mut bar = row()
                .flex_none()
                .flex_wrap()
                .gap(px(6.))
                .px(px(12.))
                .py(px(4.))
                .bg(tint(BLUE, 0.06));
            for (read, targets) in [(true, batch), (false, self.result_undo.clone())] {
                if targets.is_empty() {
                    continue;
                }
                let count = targets.iter().map(|t| t.2.len()).sum::<usize>().to_string();
                let label = fmt(
                    if read {
                        Msg::MonitorReadBatch
                    } else {
                        Msg::MonitorUndoBatch
                    },
                    &[("count", &count)],
                );
                bar = bar.child(
                    button(
                        if read { "read-results" } else { "undo-results" },
                        label,
                        false,
                        c,
                        move |b, _, c| b.mark_results(&targets, read, c),
                    )
                    .text_color(rgb(BLUE))
                    .h(px(22.))
                    .text_size(px(11.5)),
                );
            }
            if self.result_batch_error {
                bar = bar
                    .child(
                        txt(tr(Msg::MonitorBatchFailed), 11.5, RED_SOFT)
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                    )
                    .child(button(
                        "results-refresh",
                        tr(Msg::CommonRefresh),
                        false,
                        c,
                        |b, _, c| {
                            b.result_batch_error = false;
                            b.poll_collector(c);
                        },
                    ));
            }
            board = board.child(bar);
        }
        if self.display {
            let mut display = row()
                .flex_wrap()
                .gap(px(6.))
                .px(px(if narrow_board {
                    density::PAGE_PAD_X_COMPACT
                } else {
                    density::PAGE_PAD_X
                }))
                .py(px(5.))
                .bg(rgb(SURFACE_DIM))
                .border_b_1()
                .border_color(rgb(BORDER_SUBTLE))
                .child(button(
                    "display-prompts",
                    tr(Msg::MonitorShowPrompts),
                    self.show_prompts,
                    c,
                    |b, _, _| b.set_show_prompts(!b.show_prompts),
                ))
                .child(button(
                    "display-summary-settings",
                    tr(Msg::SummarySettings),
                    false,
                    c,
                    |b, _, _| {
                        b.display = false;
                        b.open_settings(SettingsSection::General);
                    },
                ))
                .child(div().h(px(16.)).w(px(1.)).bg(rgb(LINE)))
                .child(button(
                    "all-sources",
                    tr(Msg::CommonAllSources),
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
                display = display.child(
                    control(
                        format!("src-{src}"),
                        src.clone(),
                        self.source.as_ref() == Some(&src),
                        c,
                        move |b, _, _| b.source = Some(v.clone()),
                    )
                    .px(px(8.))
                    .gap(px(5.))
                    .children(provider_icon::source_icon_opt(&src, 12.))
                    .child(src),
                );
            }
            board = board.child(display);
        }
        let returned = self
            .return_notice
            .as_ref()
            .filter(|(key, _)| self.selected.as_ref() == Some(key))
            .map(|(_, message)| message);
        if !self.detail {
            for message in returned
                .into_iter()
                .chain((!self.notice.is_empty()).then_some(&self.notice))
            {
                board = board.child(
                    row()
                        .px(px(if narrow_board {
                            density::PAGE_PAD_X_COMPACT
                        } else {
                            density::PAGE_PAD_X
                        }))
                        .py(px(5.))
                        .bg(rgb(SURFACE_DIM))
                        .border_b_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .child(txt(message.clone(), 11.5, ACCENT).whitespace_normal()),
                );
            }
        }
        let has_rows = groups
            .iter()
            .enumerate()
            .any(|(i, ss)| self.enabled(i) && !ss.is_empty());
        if !self.timeline && has_rows {
            return self.explorer(board, &data, &groups, &query, width, w, c);
        }
        let tl = TimelineLayout::compute(width, compact, locale());
        let list_pad = tl.list_pad;
        let action_w = tl.action_w;
        let left_w = tl.left_w;
        let status_w = tl.status_w;
        let right = tl.track_w;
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
                if (dx < -66. || dx > 42.) && x < 0.93 {
                    axis = axis.child(
                        mono(clock(t)[..5].to_string(), 11., DIM)
                            .absolute()
                            .left(relative(x))
                            .top(px(7.)),
                    );
                }
            }
            if (0.0..1.).contains(&fraction) {
                axis = axis.child(
                    div()
                        .absolute()
                        .left(relative(fraction))
                        .ml(px(-22.))
                        .top(px(4.))
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .bg(rgb(TEXT))
                        .child(
                            mono(clock(now)[..5].to_string(), 11., BG)
                                .font_weight(FontWeight::BOLD),
                        ),
                );
            }
        } else {
            axis = axis.child(txt(tr(Msg::MonitorLastActivityObserved), 11., MUTED).mt(px(7.)));
        }
        let pan = row()
            .gap(px(4.))
            .child(
                button("pan-left", "‹", false, c, |b, _, _| {
                    b.end = Some(b.end.unwrap_or_else(style::now) - b.span / 2)
                })
                .h(px(20.))
                .px(px(5.))
                .text_size(px(11.)),
            )
            .child(mono(elapsed(self.span), 11., SUB))
            .child(
                button("pan-right", "›", false, c, |b, _, _| {
                    if let Some(t) = b.end {
                        let next = t + b.span / 2;
                        b.end = (next < style::now()).then_some(next);
                    }
                })
                .h(px(20.))
                .px(px(5.))
                .text_size(px(11.)),
            );
        let timeline_heading = row()
            .flex_none()
            .h(px(density::TIMELINE_RULER_H))
            .px(px(list_pad + 8.))
            .gap_0()
            .bg(rgb(SURFACE_DIM))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                row()
                    .w(px(left_w))
                    .flex_none()
                    .pr(px(10.))
                    .child(
                        txt(tr(Msg::CommonSession), 11., MUTED)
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
                    .tooltip(tip(tr(Msg::MonitorTpsTooltip)))
                    .child(txt(tr(Msg::MonitorAction), 11., DIM)),
            );
        board = if self.data.sessions.is_empty() {
            board
        } else if self.timeline {
            board.child(timeline_heading)
        } else {
            board.child(explorer::explorer_heading(width, self.detail))
        };
        let mut list = col()
            .id("board-rows")
            .flex_1()
            .px(px(list_pad))
            .py(px(4.))
            .gap(px(2.))
            .overflow_y_scroll()
            .track_scroll(&self.board_scroll);
        if !has_rows {
            let empty = self.data.sessions.is_empty();
            if empty {
                list = list.child(
                    col()
                        .items_center()
                        .mt(px(48.))
                        .px(px(20.))
                        .pb(px(28.))
                        .gap(px(13.))
                        .child(icon_badge("radio-tower", MUTED, 48., 24.))
                        .child(title(tr(Msg::MonitorNoObservedSessions)))
                        .child(txt(tr(Msg::MonitorOpenTerminalOrChrome), 13., PROMPT))
                        .child(
                            row()
                                .flex_wrap()
                                .justify_center()
                                .gap(px(8.))
                                .child(button(
                                    "connect-first",
                                    tr(Msg::MonitorViewConnections),
                                    true,
                                    c,
                                    |b, _, _| b.open_settings(SettingsSection::Connections),
                                ))
                                .child(button(
                                    "empty-usage",
                                    tr(Msg::MonitorViewTokenUsage),
                                    false,
                                    c,
                                    |b, _, _| b.go(Page::Usage),
                                ))
                                .child(button(
                                    "empty-onboarding",
                                    tr(Msg::MonitorReopenGuide),
                                    false,
                                    c,
                                    |b, _, _| b.open_onboarding(true),
                                )),
                        ),
                );
            } else if self.group_filters.is_running_only(self.timeline) && self.source.is_none() {
                let total_sessions = self.data.sessions.len();
                let running_sessions = self
                    .data
                    .sessions
                    .iter()
                    .filter(|s| self.session_group(s) == RUNNING_GROUP)
                    .count();
                let other_matches: usize = groups
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| i != RUNNING_GROUP)
                    .map(|(_, ss)| ss.len())
                    .sum();
                let copy = running_empty_copy(
                    total_sessions,
                    running_sessions,
                    other_matches,
                    !query.is_empty(),
                    self.status.is_some(),
                    locale(),
                );
                let mut actions = row()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(8.))
                    .mt(px(4.))
                    .child(
                        button(
                            "monitor-show-all-sessions",
                            tr(Msg::MonitorShowAllSessions),
                            true,
                            c,
                            |b, _, c| {
                                b.group_filters.clear_view(b.timeline);
                                b.reveal_selected_row(c);
                            },
                        )
                        .h(px(32.))
                        .px(px(12.)),
                    );
                if !query.is_empty() {
                    actions = actions.child(
                        button(
                            "monitor-clear-search",
                            tr(Msg::CommonClearSearch),
                            false,
                            c,
                            |b, w, c| {
                                b.search.update(c, |s, c| s.set_value("", w, c));
                            },
                        )
                        .h(px(32.))
                        .px(px(12.)),
                    );
                }
                list = list.child(
                    col()
                        .mt(px(48.))
                        .mx(px(if compact { 8. } else { 20. }))
                        .py(px(28.))
                        .px(px(24.))
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(12.))
                        .bg(rgb(SURFACE))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .child(icon_badge(copy.icon, MUTED, 36., 18.))
                        .child(txt(copy.heading, 15., TEXT).font_weight(FontWeight::SEMIBOLD))
                        .child(
                            txt(copy.detail, 12.5, SUB)
                                .text_center()
                                .whitespace_normal(),
                        )
                        .child(actions),
                );
            } else {
                list = list.child(
                    col()
                        .items_center()
                        .mt(px(92.))
                        .px(px(20.))
                        .pb(px(28.))
                        .gap(px(13.))
                        .child(icon_badge("radio-tower", MUTED, 48., 24.))
                        .child(title(tr(Msg::MonitorNoMatchingSessions)))
                        .child(txt(tr(Msg::MonitorAdjustSearchOrFilters), 13., PROMPT))
                        .child(button(
                            "clear-filter",
                            tr(Msg::CommonClearFilters),
                            false,
                            c,
                            |b, w, c| b.clear(w, c),
                        )),
                );
            }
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
            let count_s = ss.len().to_string();
            let heading = raw_control(
                format!("group-{i}"),
                fmt(
                    Msg::MonitorGroupHeading,
                    &[("name", name), ("count", &count_s)],
                ),
                false,
                c,
                move |b, _, _| {
                    if !b.collapsed.remove(&i) {
                        b.collapsed.insert(i);
                    }
                },
            )
            .aria_expanded(!closed)
            .rounded(px(6.))
            .border_0()
            .bg(gpui::transparent_black())
            .hover(|s| s.bg(rgb(SURFACE)))
            .h(px(GROUP_HEADER_HEIGHT))
            .flex_1()
            .min_w_0()
            .px(px(8.))
            .gap(px(6.))
            .child(icon_badge(icon, color, 16., 11.))
            .child(txt(name, 11.5, SUB).font_weight(FontWeight::SEMIBOLD))
            .child(mono(ss.len().to_string(), 11., DIM))
            .child(glyph(
                if closed {
                    "chevron-right"
                } else {
                    "chevron-down"
                },
                DIM,
                11.5,
            ));
            // Keep Doctor in the identity column, outside the time cursor's
            // path, even when the detail sidebar narrows the timeline.
            let mut header = if i == 3 {
                timeline_group_header_shell(true)
                    .child(
                        row()
                            .flex_none()
                            .w(px(left_w))
                            .gap(px(4.))
                            .child(heading.gap(px(4.)).px(px(4.)))
                            .child(self.issue_doctor_button("timeline-open-doctor", c)),
                    )
                    .child(div().flex_1())
            } else {
                timeline_group_header_shell(false).child(heading)
            };
            if !issue_keys.is_empty() {
                let count = issue_keys.len();
                header = header.child(
                    button(
                        "timeline-ack-all-issues",
                        fmt(
                            Msg::MonitorAckIssues,
                            &[("count", &issue_keys.len().to_string())],
                        ),
                        false,
                        c,
                        move |b, _, c| b.ack_all_issues(issue_keys.clone(), c),
                    )
                    .h(px(20.))
                    .px(px(7.))
                    .text_size(px(11.))
                    .tooltip(tip({
                        let count_s = count.to_string();
                        fmt(Msg::MonitorAckAllIssuesTooltip, &[("count", &count_s)])
                    })),
                );
            }
            list = list.child(header);
            if closed {
                continue;
            }
            for s in ss {
                list = list.child(self.session_row(
                    s, tl.dense, left_w, status_w, action_w, right, start, end, now, c,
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
                    .left(px(list_pad + 9. + left_w))
                    .right(px(list_pad + 9. + action_w))
                    .top_0()
                    .bottom_0()
                    .child(rail_line(fraction)),
            );
        }
        board.child(viewport)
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
            Some(issue) => format!("{issue} · {} {}", tr(Msg::MonitorLastSeen), phase.label()),
            None if acked_issue => {
                format!(
                    "{} · {} {}",
                    acknowledged_issue_label(s),
                    tr(Msg::MonitorLastSeen),
                    phase.label()
                )
            }
            None => phase.label().into(),
        };
        if lost && let Some(last) = &last {
            observation.push_str(&format!(" · {} {last}", tr(Msg::MonitorLastSignal)));
        }
        if let Some(reason) = reason {
            observation.push_str(&format!(" · {reason}"));
        }
        let source = s.browser_site().unwrap_or(&s.source);
        let parent = parent_caption(&self.data, s);
        let tps = RowTps::read(s, at, self.status.is_none() && !paused);
        let tps_label = tps.map_or_else(|| tr(Msg::CommonUnmeasured).into(), RowTps::description);
        let ctx = context(s);
        let mut label = format!(
            "{} · {} · {} · {} {} · {} · TPS {}",
            display_name,
            source,
            observation,
            tr(Msg::CommonContext),
            ctx,
            if s.unread() {
                tr(Msg::MonitorUnreadResultsLower)
            } else {
                tr(Msg::MonitorNoNewResults)
            },
            tps_label,
        );
        if let Some(parent) = &parent {
            label.push_str(" · ");
            label.push_str(parent);
        }
        let summary = self.summary_line(s);
        if let Some(text) = &summary {
            label.push_str(&format!(" · {}", text.text));
        }
        let ax_key = key.clone();
        let entity = c.weak_entity();
        let primary = row()
            .id(format!("session-{}-{}", s.source, s.id))
            .when_some(summary.as_ref().filter(|s| !s.inline), |r, line| {
                r.relative().pb(px(16.)).child(
                    txt(line.text.clone(), 11.5, line.color)
                        .absolute()
                        .bottom(px(3.))
                        .left_0()
                        .right_0()
                        .truncate(),
                )
            })
            .role(Role::Button)
            .aria_label(label)
            .on_a11y_action(AccessibleAction::Click, move |_, w, c| {
                let _ = entity.update(c, |b, c| {
                    b.select(ax_key.clone());
                    if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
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
            .pr(px(10.))
            .gap(px(8.))
            .rounded(px(6.))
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
                        tr(Msg::MonitorLastSignal),
                        clock(s.last),
                        tps_label
                    )
                } else {
                    format!(
                        "{} · TPS {} · {} {}",
                        observation_time(s),
                        tps_label,
                        tr(Msg::CommonContext),
                        ctx
                    )
                }
            )))
            .cursor_pointer()
            .focus_visible(|s| s.border_1().border_color(rgb(ACCENT)))
            .on_click(c.listener(move |b, _, w, c| {
                b.select(k.clone());
                if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                    b.root.focus(w, c);
                } else if let Some(focus) = b.row_focus.get(&k) {
                    focus.focus(w, c);
                }
                c.notify();
            }));
        let prompt = row_prompt_text(self.session_prompt(s));
        let mut layout = RowLayout::for_lines(prompt.is_some(), parent.is_some());
        if summary.as_ref().is_some_and(|s| !s.inline) {
            layout.height += 16.;
            layout.bar_top += 8.;
            layout.dot_top += 8.;
            layout.accent_top += 8.;
        }
        let compact_gap = prompt.is_some() || parent.is_some();
        let identity = col()
            .flex_1()
            .min_w_0()
            .gap(px(if compact_gap { 1. } else { 1.5 }))
            .child(
                row()
                    .min_w_0()
                    .gap(px(4.))
                    .when_some(session_folder_prefix(s), |r, folder| {
                        r.child(
                            txt(folder.to_owned(), 11.5, MUTED)
                                .max_w(relative(0.42))
                                .truncate(),
                        )
                        .child(txt("/", 11.5, DIM))
                    })
                    .child(
                        txt(s.name().to_owned(), if compact { 12.5 } else { 13. }, TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .when_some(summary.as_ref().filter(|s| s.inline), |r, line| {
                        r.child(
                            txt(line.text.clone(), 10.5, line.color)
                                .max_w(relative(0.48))
                                .truncate(),
                        )
                    }),
            )
            .when_some(prompt, |col, text| {
                col.child(
                    txt(text, if compact { 11. } else { 11.5 }, PROMPT)
                        .min_w_0()
                        .w_full()
                        .truncate(),
                )
            })
            .children(parent.map(|p| txt(p, 10., MUTED).min_w_0().truncate()))
            .child(provider_icon::session_meta_row(
                s, 11.5, 10.5, DIM, true, true, None,
            ));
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
            let headline = if unread > 1 {
                let unread_s = unread.to_string();
                fmt(Msg::CommonUnreadCountTitle, &[("count", &unread_s)])
            } else {
                tr(Msg::CommonUnreadResult).to_owned()
            };
            let metric = last.unwrap_or_else(|| ctx.clone());
            (headline, metric, PROMPT)
        } else if let Some(reason) = reason {
            let metric = if ctx != "—" {
                if warning {
                    format!("! {ctx}")
                } else {
                    fmt(Msg::MonitorContextShort, &[("ctx", &ctx)])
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
            .px(px(8.))
            .h(px(layout.height))
            .w_full()
            .flex_none()
            .gap_0()
            .rounded(px(7.))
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
                        density::ICON_BADGE_ROW,
                        density::ICON_GLYPH_ROW,
                    ))
                    .child(identity)
                    .child(
                        col()
                            .w(px(status_w))
                            .flex_none()
                            .items_end()
                            .gap(px(1.))
                            .child(
                                txt(status, if compact { 11.5 } else { 12. }, color)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .max_w(px(status_w))
                                    .truncate(),
                            )
                            .child(
                                mono(secondary, if compact { 10.5 } else { 11. }, secondary_color)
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
                    .rounded(px(5.))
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
                    .on_click(c.listener(move |b, _, w, c| {
                        c.stop_propagation();
                        b.select(k.clone());
                        if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                            b.root.focus(w, c);
                        } else if let Some(focus) = b.row_focus.get(&k) {
                            focus.focus(w, c);
                        }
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
                        txt(caption, 11., soft_tone(m.phase))
                            .font_weight(FontWeight::MEDIUM)
                            .min_w_0()
                            .flex_shrink_1()
                            .px(px(6.))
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
                Some(IssueCause::CollectorOffline) => Some(tr(Msg::CommonRestartShort)),
                Some(IssueCause::Paused) => Some(tr(Msg::CommonResume)),
                _ => Some(tr(Msg::CommonCheckLink)),
            }
        } else if kind == 2 {
            Some(tr(Msg::CommonViewResult))
        } else if kind == 0 && browser {
            Some(tr(Msg::CommonOpenTabArrow))
        } else if kind == 0 {
            Some(tr(Msg::MonitorReviewWait))
        } else if kind == 3 {
            Some(tr(Msg::CommonAckIssue))
        } else if browser && !self.detail {
            Some(tr(Msg::CommonOpenTabArrow))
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
                                if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                                    b.root.focus(w, c);
                                }
                                b.restart_collector(c);
                            }
                            Some(IssueCause::Paused) => {
                                b.resume_observation(key.0.clone(), c);
                            }
                            _ => {
                                b.select(key.clone());
                                b.open_doctor(key.0.clone(), Some(key.1.clone()), c);
                            }
                        }
                    } else if kind == 3 {
                        b.ack_issue(&key, true, c);
                    } else {
                        b.select(key.clone());
                        if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                            b.root.focus(w, c);
                        }
                        if browser && matches!(kind, 0 | 1 | 4) {
                            b.open_original(key.clone(), c);
                        }
                    }
                })
                .h(px(24.))
                .px(px(8.))
                .text_size(px(11.5))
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
        s.runs.get_mut("turn").unwrap().phase = Phase::Completed;
        assert_eq!(RowTps::read(&s, 10_000, true), Some(RowTps::Previous(32.)));
        s.runs.get_mut("turn").unwrap().phase = Phase::Generating;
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
        assert_eq!(base.height, 44.);
        assert_eq!(base.bar_height, 22.);
        assert_eq!(base.bar_top, 11.);
        assert_eq!(base.dot_height, 12.);
        assert_eq!(base.dot_top, 16.);
        assert_eq!(base.accent_top, 30.);

        let with_prompt = RowLayout::for_lines(true, false);
        assert_eq!(with_prompt.height, 56.);
        assert_eq!(with_prompt.bar_top, 17.);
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
        assert_eq!(with_both.height, 66.);
        assert_eq!(with_both.bar_top, 22.);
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

        aitm::locale::with_thread_locale(aitm::locale::Locale::Ko, || {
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
        });
    }

    #[test]
    fn ack_notices_capture_acted_session_name_and_remaining_unread_count() {
        use super::{issue_ack_notice, result_ack_notice};

        aitm::locale::with_thread_locale(aitm::locale::Locale::Ko, || {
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
        });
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

    #[test]
    fn timeline_layout_coexists_cleanly_with_right_detail_sidebar_across_viewports() {
        use super::{Locale, TimelineLayout};
        use crate::{COMPACT_BREAKPOINT, board_available_width};

        for loc in [Locale::Ko, Locale::En] {
            for (viewport, detail_open, min_track) in [
                (1440., false, 880.),
                (1440., true, 560.),
                (1280., true, 460.),
                (1060., true, 310.),
                (COMPACT_BREAKPOINT, true, 290.),
                (820., false, 390.),
            ] {
                let compact = viewport < COMPACT_BREAKPOINT;
                let board_w = board_available_width(viewport, detail_open);
                let tl = TimelineLayout::compute(board_w, compact, loc);
                assert!(
                    tl.track_w >= min_track,
                    "viewport={viewport} detail={detail_open} loc={loc:?}: track_w {} < {min_track}",
                    tl.track_w
                );
                let used = tl.list_pad * 2. + 18. + tl.left_w + tl.action_w + tl.track_w;
                assert!(
                    (used - board_w).abs() < 1e-3,
                    "columns must partition board width without overflow (used={used}, board={board_w})"
                );
                assert!(
                    tl.status_w < tl.left_w * 0.55,
                    "identity column must keep room beside status column"
                );
            }
        }
    }

    #[test]
    fn monitor_group_filters_default_timeline_to_running_and_tree_to_all() {
        use super::{
            DEFAULT_TIMELINE_GROUPS, DEFAULT_TREE_GROUPS, MonitorGroupFilters, RUNNING_GROUP,
        };

        let mut filters = MonitorGroupFilters::default();
        assert_eq!(filters.tree, DEFAULT_TREE_GROUPS);
        assert_eq!(filters.timeline, DEFAULT_TIMELINE_GROUPS);

        // Tree List defaults to All (all 5 groups enabled, no active chip filter).
        assert!(!filters.has_active(false));
        assert!(!filters.is_running_only(false));
        for group in 0..5 {
            assert!(filters.enabled(false, group));
        }

        // Timeline defaults strictly to Running (group 1).
        assert!(filters.has_active(true));
        assert!(filters.is_running_only(true));
        for group in 0..5 {
            assert_eq!(filters.enabled(true, group), group == RUNNING_GROUP);
        }

        // Adding Needs Response (group 0) in Timeline keeps Running active and leaves Tree List untouched.
        filters.toggle(true, 0);
        assert!(!filters.is_running_only(true));
        assert!(filters.enabled(true, 0));
        assert!(filters.enabled(true, RUNNING_GROUP));
        assert!(!filters.enabled(true, 2));
        assert!(!filters.has_active(false));

        // Toggling both chips off in Timeline restores All sessions.
        filters.toggle(true, 0);
        assert!(filters.is_running_only(true));
        filters.toggle(true, RUNNING_GROUP);
        assert!(!filters.has_active(true));
        for group in 0..5 {
            assert!(filters.enabled(true, group));
        }

        // Tree List filter edits remain independent from Timeline.
        filters.toggle(false, 2);
        assert!(filters.enabled(false, 2));
        assert!(!filters.enabled(false, 0));
        assert!(!filters.has_active(true));

        // Jumping to a hidden non-running session clears only the active view's filter.
        let mut jump_filters = MonitorGroupFilters::default();
        assert!(!jump_filters.ensure_group_visible(true, RUNNING_GROUP));
        assert!(jump_filters.is_running_only(true));
        assert!(jump_filters.ensure_group_visible(true, 0));
        assert!(!jump_filters.has_active(true));
        for group in 0..5 {
            assert!(jump_filters.enabled(true, group));
        }

        // Selecting a single group (e.g., Observation Issues route) works cleanly.
        jump_filters.select_only(true, 3);
        assert!(jump_filters.enabled(true, 3));
        assert!(!jump_filters.enabled(true, RUNNING_GROUP));
        jump_filters.clear_view(true);
        assert!(!jump_filters.has_active(true));
    }

    #[test]
    fn running_empty_copy_formats_bilingual_zero_running_and_search_states() {
        use super::{Locale, running_empty_copy};

        let ko_zero = running_empty_copy(5, 0, 0, false, false, Locale::Ko);
        assert_eq!(ko_zero.icon, "activity");
        assert_eq!(ko_zero.heading, "실행 중인 세션이 없습니다");
        assert_eq!(
            ko_zero.detail,
            "관측된 전체 세션 5개 중 현재 실행 중인 세션이 없습니다."
        );

        let en_one = running_empty_copy(1, 0, 0, false, false, Locale::En);
        assert_eq!(en_one.heading, "No running sessions");
        assert_eq!(
            en_one.detail,
            "1 observed session is currently not running."
        );

        let en_many = running_empty_copy(5, 0, 0, false, false, Locale::En);
        assert_eq!(
            en_many.detail,
            "None of the 5 observed sessions are currently running."
        );

        let en_offline = running_empty_copy(3, 0, 0, false, true, Locale::En);
        assert_eq!(
            en_offline.detail,
            "Collector is offline, so live running sessions cannot be verified."
        );

        let ko_other = running_empty_copy(9, 4, 2, true, false, Locale::Ko);
        assert_eq!(ko_other.icon, "search");
        assert_eq!(
            ko_other.heading,
            "검색과 일치하는 실행 중인 세션이 없습니다"
        );
        assert_eq!(
            ko_other.detail,
            "다른 상태의 일치하는 세션 2개가 있습니다. 전체 세션으로 전환해 확인하세요."
        );

        let en_other_one = running_empty_copy(9, 4, 1, true, false, Locale::En);
        assert_eq!(
            en_other_one.heading,
            "No running sessions match your search"
        );
        assert_eq!(
            en_other_one.detail,
            "1 matching session is in another state. Switch to all sessions to view it."
        );

        let en_running_no_match = running_empty_copy(9, 4, 0, true, false, Locale::En);
        assert_eq!(
            en_running_no_match.detail,
            "4 sessions are running, but none match your search."
        );

        let en_zero_running_search = running_empty_copy(3, 0, 0, true, false, Locale::En);
        assert_eq!(
            en_zero_running_search.detail,
            "No sessions are currently running. Switch to all sessions to check matches."
        );

        for copy in [
            en_one,
            en_many,
            en_offline,
            en_other_one,
            en_running_no_match,
            en_zero_running_search,
        ] {
            assert!(
                !copy
                    .heading
                    .chars()
                    .any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c)),
                "unexpected hangul in English heading: {}",
                copy.heading
            );
            assert!(
                !copy
                    .detail
                    .chars()
                    .any(|c| ('\u{AC00}'..='\u{D7A3}').contains(&c)),
                "unexpected hangul in English detail: {}",
                copy.detail
            );
        }
    }
}
