use super::*;
use aitm::tool_calls::commands::CommandFilter;
use aitm::tool_calls::{
    DEFAULT_LIST_LIMIT, ListPage, ListQuery, MAX_LIST_LIMIT, ModelToolRow, SortOrder,
    SourceToolRow, StatsQuery, StatsResponse, TimeWindow, ToolBreakdownRow, ToolCallRecord,
    ToolCallStatus, ToolCategory,
};
use std::{cmp::Ordering, collections::HashSet};

mod commands;
#[cfg(test)]
mod scroll_tests;

const FALLBACK_RETRY_COOLDOWN: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LayoutMode {
    #[default]
    Split,
    Stats,
    Log,
}

impl LayoutMode {
    const ALL_WIDE: [Self; 3] = [Self::Split, Self::Stats, Self::Log];
    const ALL_COMPACT: [Self; 2] = [Self::Stats, Self::Log];

    pub(super) fn effective(self, compact: bool) -> Self {
        if compact && self == Self::Split {
            Self::Stats
        } else {
            self
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Split => "tc-layout-split",
            Self::Stats => "tc-layout-stats",
            Self::Log => "tc-layout-log",
        }
    }

    fn label_for(self, loc: Locale) -> &'static str {
        match self {
            Self::Split => tr_for(loc, Msg::ToolCallsSplit),
            Self::Stats => tr_for(loc, Msg::ToolCallsStats),
            Self::Log => tr_for(loc, Msg::ToolCallsLog),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum StatsTab {
    #[default]
    Tool,
    Command,
    Source,
    Model,
}

impl StatsTab {
    const ALL: [Self; 4] = [Self::Tool, Self::Command, Self::Source, Self::Model];

    fn id(self) -> &'static str {
        match self {
            Self::Tool => "tc-stats-tab-tool",
            Self::Command => "tc-stats-tab-command",
            Self::Source => "tc-stats-tab-source",
            Self::Model => "tc-stats-tab-model",
        }
    }

    fn label_for(self, loc: Locale) -> &'static str {
        match self {
            Self::Tool => tr_for(loc, Msg::ToolCallsByTool),
            Self::Command => tr_for(loc, Msg::ToolCallsByCommand),
            Self::Source => tr_for(loc, Msg::ToolCallsBySource),
            Self::Model => tr_for(loc, Msg::ToolCallsByModel),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum StatusFilter {
    #[default]
    All,
    Running,
    WaitingApproval,
    Failed,
    Interrupted,
    Unknown,
}

impl StatusFilter {
    const ALL_GLOBAL: [Self; 6] = [
        Self::All,
        Self::Running,
        Self::WaitingApproval,
        Self::Failed,
        Self::Interrupted,
        Self::Unknown,
    ];
    const ALL_SESSION: [Self; 6] = Self::ALL_GLOBAL;

    fn as_status(self) -> Option<ToolCallStatus> {
        match self {
            Self::All => None,
            Self::Running => Some(ToolCallStatus::Running),
            Self::WaitingApproval => Some(ToolCallStatus::WaitingApproval),
            Self::Interrupted => Some(ToolCallStatus::Interrupted),
            Self::Unknown => Some(ToolCallStatus::Unknown),
            Self::Failed => Some(ToolCallStatus::Failed),
        }
    }

    fn id_suffix(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Running => "running",
            Self::WaitingApproval => "waiting",
            Self::Interrupted => "interrupted",
            Self::Unknown => "unknown",
            Self::Failed => "failed",
        }
    }

    fn label_for(self, loc: Locale) -> &'static str {
        match self {
            Self::All => tr_for(loc, Msg::CommonAll),
            Self::Running => tr_for(loc, Msg::CommonRunningShort),
            Self::WaitingApproval => tr_for(loc, Msg::CommonWaiting),
            Self::Interrupted => tr_for(loc, Msg::CommonInterrupted),
            Self::Unknown => tr_for(loc, Msg::CommonUnknown),
            Self::Failed => tr_for(loc, Msg::CommonFailedErr),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ListScope {
    source: Option<String>,
    session_id: Option<String>,
    tool_name: Option<String>,
    canonical_name: Option<String>,
    command_failures: bool,
    command: Option<CommandFilter>,
    status: Option<ToolCallStatus>,
    model: Option<String>,
    search: String,
    window: TimeWindow,
    order: SortOrder,
}

impl ListScope {
    fn to_query(&self, offset: usize, limit: usize) -> ListQuery {
        ListQuery {
            source: self.source.clone(),
            session_id: self.session_id.clone(),
            tool_name: self.tool_name.clone(),
            canonical_name: self.canonical_name.clone(),
            category: None,
            status: self.status,
            model: self.model.clone(),
            search: self.search.clone(),
            window: self.window,
            order: self.order,
            offset,
            limit,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FetchError {
    UnsupportedDaemon,
    Transport(String),
}

fn classify_ipc_error(err: &anyhow::Error) -> FetchError {
    let raw = err.to_string();
    if is_unsupported_daemon_error(&raw) {
        FetchError::UnsupportedDaemon
    } else {
        FetchError::Transport(aitm::ipc::localize_error(err, locale()))
    }
}

pub(super) fn is_unsupported_daemon_error(msg: &str) -> bool {
    msg.contains("unknown variant `tool_calls`")
        || msg.contains("unknown variant `command_tool_calls`")
        || msg.contains("unknown variant `failed_command_calls`")
        || msg.contains("unknown variant `tool_call_stats`")
        || msg.contains("missing tool_calls")
        || msg.contains("missing tool_call_stats")
}

#[derive(Default)]
struct PagedListCache {
    scope: Option<ListScope>,
    items: Vec<ToolCallRecord>,
    start: usize,
    total: usize,
    has_more: bool,
    revision: u64,
    scroll: ScrollHandle,
    last: Option<(ListScope, Option<u64>, Instant)>,
    task: Option<Task<()>>,
    error: Option<FetchError>,
    drawer: Option<(usize, ToolCallRecord)>,
}

const CACHE_LIMIT: usize = MAX_LIST_LIMIT * 3;
const PREFETCH: usize = 32;

fn identity(rec: &ToolCallRecord) -> (&str, &str, &str) {
    (&rec.source, &rec.session_id, &rec.call_uid)
}

#[derive(Clone, Copy)]
struct LogColumns {
    pad_x: f32,
    compact: bool,
    loc: Locale,
}

impl LogColumns {
    fn widths(self) -> (f32, f32, f32, f32, f32) {
        let status = if self.loc.is_cjk() {
            78.
        } else if self.compact {
            88.
        } else {
            96.
        };
        let session = if self.compact { 120. } else { 156. };
        (8., status, session, 144., 60.)
    }
}

#[derive(Clone, Copy)]
enum Log {
    Global,
    Session,
}

impl Log {
    fn height(self) -> f32 {
        match self {
            Self::Global => 32.,
            Self::Session => 30.,
        }
    }

    fn state(self, board: &Board) -> &PagedListCache {
        match self {
            Self::Global => &board.tool_calls.global.list,
            Self::Session => &board.tool_calls.session.list,
        }
    }

    fn state_mut(self, board: &mut Board) -> &mut PagedListCache {
        match self {
            Self::Global => &mut board.tool_calls.global.list,
            Self::Session => &mut board.tool_calls.session.list,
        }
    }

    fn scope(self, b: &Board, c: &App) -> Option<ListScope> {
        match self {
            Self::Global => Some(
                b.tool_calls
                    .global
                    .list_scope(&b.tool_calls_search.read(c).value()),
            ),
            Self::Session => {
                let state = &b.tool_calls.session;
                Some(state.list_scope(
                    state.key.as_ref()?,
                    &b.session_tool_calls_search.read(c).value(),
                ))
            }
        }
    }
}

struct LoadedPrefix {
    count: usize,
    total: usize,
    revision: u64,
    last: ToolCallRecord,
}

impl LoadedPrefix {
    fn can_extend(&self, page: &ListPage) -> bool {
        page.offset == self.count && page.total == self.total && page.revision == self.revision
    }

    fn end_in(&self, items: &[ToolCallRecord], order: SortOrder) -> Option<usize> {
        if order == SortOrder::SlowestFirst {
            // Duration can change as a call finishes. Find the old position in the ordering
            // even if the same call now appears earlier with a longer or newly known duration.
            return items.iter().enumerate().find_map(|(index, item)| {
                match compare_slowest(item, &self.last) {
                    Ordering::Less => None,
                    Ordering::Equal => Some(index + 1),
                    Ordering::Greater => Some(index),
                }
            });
        }

        items.iter().enumerate().find_map(|(index, item)| {
            if item.call_uid == self.last.call_uid
                && item.source == self.last.source
                && item.session_id == self.last.session_id
            {
                return Some(index + 1);
            }
            let position = (item.started_at, item.seq);
            let last = (self.last.started_at, self.last.seq);
            let beyond = if order == SortOrder::OldestFirst {
                position > last
            } else {
                position < last
            };
            beyond.then_some(index)
        })
    }
}

// Matches the Slowest-first ORDER BY in Store, including SQLite's NULL ordering.
fn compare_slowest(a: &ToolCallRecord, b: &ToolCallRecord) -> Ordering {
    let duration = |call: &ToolCallRecord| call.duration_ms.filter(|ms| *ms >= 0);
    duration(b)
        .cmp(&duration(a))
        .then_with(|| (b.started_at, b.seq).cmp(&(a.started_at, a.seq)))
        .then_with(|| {
            (&a.source, &a.session_id, &a.call_uid).cmp(&(&b.source, &b.session_id, &b.call_uid))
        })
}

impl PagedListCache {
    fn clear(&mut self) {
        *self = Self::default();
    }

    fn end(&self) -> usize {
        self.start + self.items.len()
    }

    fn at(&self, index: usize) -> Option<&ToolCallRecord> {
        self.items.get(index.checked_sub(self.start)?)
    }

    fn drawer_height(&self, log: Log) -> f32 {
        (f32::from(self.scroll.max_offset().y + self.scroll.bounds().size.height)
            - self.total.max(self.end()) as f32 * log.height())
        .max(0.)
    }

    fn first_visible(&self, log: Log) -> usize {
        let height = log.height();
        let mut y = -f32::from(self.scroll.offset().y);
        if let Some((index, _)) = &self.drawer {
            let base = (*index + 1) as f32 * height;
            if y >= base {
                y = (y - self.drawer_height(log)).max(base - height);
            }
        }
        (y / height) as usize
    }

    fn apply_page(&mut self, scope: ListScope, mut page: ListPage, append: bool) {
        let same = self.scope.as_ref() == Some(&scope)
            && self.revision == page.revision
            && self.total == page.total;
        if same && append && page.offset == self.end() {
            // Compare borrowed identities in the bounded window, never copy
            // strings for every record the user has ever scrolled past.
            let seen: HashSet<_> = self.items.iter().map(identity).collect();
            page.items.retain(|r| !seen.contains(&identity(r)));
            self.items.append(&mut page.items);
            let discard = self.items.len().saturating_sub(CACHE_LIMIT);
            self.items.drain(..discard);
            self.start += discard;
        } else if same && page.offset + page.items.len() == self.start && page.offset < self.start {
            self.start = page.offset;
            page.items.append(&mut self.items);
            page.items.truncate(CACHE_LIMIT);
            self.items = page.items;
        } else {
            self.scope = Some(scope);
            self.start = page.offset;
            self.items = page.items;
        }
        self.total = page.total.max(self.end());
        self.has_more = self.end() < self.total;
        self.revision = page.revision;
    }

    fn apply_window(&mut self, log: Log, scope: ListScope, page: ListPage) {
        let old = self.first_visible(log);
        let anchor = self.at(old).filter(|_| self.scroll.offset().y < px(0.));
        let changed = self.revision != page.revision || self.total != page.total;
        if changed
            && let Some(anchor) = anchor
            && let Some(i) = page
                .items
                .iter()
                .position(|r| identity(r) == identity(anchor))
        {
            let delta = (page.offset + i) as f32 - old as f32;
            self.scroll
                .set_offset(self.scroll.offset() - point(px(0.), px(delta * log.height())));
        }
        let drawer_height = self.drawer_height(log);
        if let Some((idx, record)) = &mut self.drawer {
            if let Some(i) = page
                .items
                .iter()
                .position(|r| identity(r) == identity(record))
            {
                *idx = page.offset + i;
                *record = page.items[i].clone();
            } else if changed {
                // An evicted drawer above this viewport must not pull the
                // anchored row up when a fresh collector revision replaces it.
                if *idx < old {
                    self.scroll
                        .set_offset(self.scroll.offset() + point(px(0.), px(drawer_height)));
                }
                self.drawer = None;
            }
        }
        let append = page.offset == self.end();
        self.apply_page(scope, page, append);
        self.error = None;
    }

    #[cfg(test)]
    fn remaining(&self) -> usize {
        self.total.saturating_sub(self.end())
    }

    fn loaded_prefix(&self, scope: &ListScope) -> Option<LoadedPrefix> {
        if self.start != 0 || self.scope.as_ref() != Some(scope) {
            return None;
        }
        Some(LoadedPrefix {
            count: self.items.len(),
            total: self.total,
            revision: self.revision,
            last: self.items.last()?.clone(),
        })
    }

    fn request(&self, log: Log, scope: &ListScope, refresh: bool) -> Option<ReadWindow> {
        let first = self.first_visible(log).min(self.total.saturating_sub(1));
        let visible =
            ((f32::from(self.scroll.bounds().size.height) / log.height()).ceil() as usize).max(1);
        let end = first + visible + PREFETCH;
        let skip = first >= self.end() || first + visible <= self.start;
        let forward = self.has_more && end >= self.end();
        let backward = self.start > 0 && first < self.start + PREFETCH;
        if !(refresh || forward || backward || skip && self.total > 0) {
            return None;
        }

        let (offset, limit) = if refresh || skip {
            (first.saturating_sub(PREFETCH), MAX_LIST_LIMIT)
        } else if backward {
            let count = self.start.min(MAX_LIST_LIMIT);
            (self.start - count, count)
        } else {
            (self.end(), MAX_LIST_LIMIT)
        };
        Some(ReadWindow {
            first,
            offset,
            limit,
            total: self.total,
            revision: self.revision,
            anchor: self
                .at(first)
                .filter(|_| first > 0)
                .map(|r| (r.source.clone(), r.session_id.clone(), r.call_uid.clone())),
            // Preserve the collector's prefix-boundary semantics for a short
            // list. Deep seeks and live refreshes never replay the entire log.
            prefix: (self.end() <= MAX_LIST_LIMIT && !skip && !backward)
                .then(|| self.loaded_prefix(scope))
                .flatten(),
            extend: !refresh,
        })
    }
}

struct ReadWindow {
    first: usize,
    offset: usize,
    limit: usize,
    total: usize,
    revision: u64,
    anchor: Option<(String, String, String)>,
    prefix: Option<LoadedPrefix>,
    extend: bool,
}

impl ReadWindow {
    fn fetch(
        self,
        scope: &ListScope,
        mut fetch: impl FnMut(ListQuery) -> Result<ListPage, FetchError>,
    ) -> Result<Option<ListPage>, FetchError> {
        let mut page = if self.total == 0 || self.prefix.is_some() {
            let Some(page) = fetch_global_list(scope, self.prefix, self.extend, false, &mut fetch)?
            else {
                return Ok(None);
            };
            page
        } else {
            fetch(scope.to_query(self.offset, self.limit))?
        };
        if page.total == 0 {
            page.offset = 0;
        } else if page.total != self.total || page.revision != self.revision {
            // A revision can invalidate a forward or reverse prefetch. Try
            // the current position, then the other end of a burst of inserts.
            let has_anchor = |page: &ListPage| {
                self.anchor.as_ref().is_some_and(|(source, session, uid)| {
                    page.items
                        .iter()
                        .any(|r| identity(r) == (source.as_str(), session.as_str(), uid.as_str()))
                })
            };
            let first = self.first.min(page.total - 1);
            if !has_anchor(&page)
                && (first < page.offset || first >= page.offset + page.items.len())
            {
                page = fetch(scope.to_query(first.saturating_sub(PREFETCH), MAX_LIST_LIMIT))?;
            }
            if self.anchor.is_some() && !has_anchor(&page) && page.total > self.total {
                let shifted = first.saturating_add(page.total - self.total);
                if shifted >= page.offset + page.items.len() {
                    let alternate =
                        fetch(scope.to_query(shifted.saturating_sub(PREFETCH), MAX_LIST_LIMIT))?;
                    if has_anchor(&alternate) {
                        page = alternate;
                    }
                }
            }
        }
        Ok(Some(page))
    }
}

fn fetch_global_list(
    scope: &ListScope,
    prefix: Option<LoadedPrefix>,
    load_more: bool,
    force_refresh: bool,
    mut fetch: impl FnMut(ListQuery) -> Result<ListPage, FetchError>,
) -> Result<Option<ListPage>, FetchError> {
    if load_more
        && !force_refresh
        && let Some(prefix) = &prefix
    {
        let page = fetch(scope.to_query(prefix.count, DEFAULT_LIST_LIMIT))?;
        if prefix.can_extend(&page) {
            return Ok(Some(page));
        }
    }

    // Rebuild from offset zero through the previous boundary in the ordering, which can
    // shift as calls arrive or change. Each IPC response still has a bounded size.
    let extra = if load_more { DEFAULT_LIST_LIMIT } else { 0 };
    let mut depth = prefix.as_ref().map_or(DEFAULT_LIST_LIMIT, |prefix| {
        prefix.count.saturating_add(extra).max(DEFAULT_LIST_LIMIT)
    });
    let mut page = fetch(scope.to_query(0, depth.min(MAX_LIST_LIMIT)))?;
    if let Some(prefix) = &prefix
        && prefix.count == prefix.total
    {
        // Keep a small number of new calls visible even when they sort after an exhausted list.
        let added = page
            .total
            .saturating_sub(prefix.total)
            .min(DEFAULT_LIST_LIMIT);
        depth = depth.max(prefix.count.saturating_add(added));
    }
    let mut boundary = prefix.as_ref();
    let mut offset = 0;
    loop {
        if let Some(prefix) = boundary
            && let Some(end) = prefix.end_in(&page.items[offset..], scope.order)
        {
            depth = depth.max((offset + end).saturating_add(extra));
            boundary = None;
        }
        offset = page.items.len();
        if !page.has_more || offset >= CACHE_LIMIT || (boundary.is_none() && offset >= depth) {
            if boundary.is_none() {
                page.items.truncate(depth);
            }
            page.has_more = page.items.len() < page.total;
            return Ok(Some(page));
        }
        let remaining = if offset < depth {
            (depth - offset).min(MAX_LIST_LIMIT)
        } else {
            DEFAULT_LIST_LIMIT
        };
        let next = fetch(scope.to_query(offset, remaining.min(CACHE_LIMIT - offset)))?;
        if next.items.is_empty()
            || next.revision != page.revision
            || next.total != page.total
            || next.offset != offset
        {
            // The collector changed while rebuilding. Leave the visible cache intact and retry.
            return Ok(None);
        }
        page.items.extend(next.items);
        page.has_more = next.has_more;
    }
}

#[derive(Default)]
pub(super) struct GlobalState {
    pub window: TimeWindow,
    pub source_filter: Option<String>,
    pub source_picker_open: bool,
    pub group_by_canonical: bool,
    pub layout: LayoutMode,
    pub stats_tab: StatsTab,
    command_sort: commands::Sort,
    command_rows: Vec<usize>,
    stats_scroll: [ScrollHandle; 4],
    command_return: Option<(LayoutMode, StatusFilter)>,
    log_command_failures: bool,
    command_failures_only: bool,
    show_command_coverage: bool,
    loaded_command_query: Option<StatsQuery>,
    window_refresh_task: Option<Task<()>>,
    pub selected_tool: Option<String>,
    pub selected_canonical: Option<String>,
    selected_command: Option<CommandFilter>,
    pub selected_source_cross: Option<String>,
    pub selected_model: Option<String>,
    pub session_filter: Option<(Key, String)>,
    pub status_filter: StatusFilter,
    pub order: SortOrder,
    force_refresh: bool,
    last_stats_key: Option<(StatsQuery, Option<u64>, Instant)>,
    stats: Option<StatsResponse>,
    list: PagedListCache,
    error: Option<FetchError>,
    stats_task: Option<Task<()>>,
}

impl GlobalState {
    pub(super) fn scroll_key(&self, key: &str, compact: bool, w: &Window) -> bool {
        let stats = &self.stats_scroll[self.stats_tab as usize];
        let scroll = match self.layout.effective(compact) {
            LayoutMode::Stats => stats,
            LayoutMode::Split if stats.bounds().contains(&w.mouse_position()) => stats,
            _ => &self.list.scroll,
        };
        virtual_rows::scroll_key(scroll, key)
    }

    pub(super) fn has_active_filters(&self, search: &str) -> bool {
        self.source_filter.is_some()
            || self.selected_tool.is_some()
            || self.selected_canonical.is_some()
            || self.selected_command.is_some()
            || self.selected_source_cross.is_some()
            || self.selected_model.is_some()
            || self.session_filter.is_some()
            || self.status_filter != StatusFilter::All
            || !search.trim().is_empty()
    }

    pub(super) fn reset_filters(&mut self) {
        self.source_filter = None;
        self.source_picker_open = false;
        self.selected_tool = None;
        self.selected_canonical = None;
        self.selected_command = None;
        self.command_return = None;
        self.log_command_failures = false;
        self.command_failures_only = false;
        self.index_commands();
        self.selected_source_cross = None;
        self.selected_model = None;
        self.session_filter = None;
        self.status_filter = StatusFilter::All;
        self.list.drawer = None;
    }

    fn jump_to_session(&mut self, key: Key, label: String, compact: bool) {
        self.reset_filters();
        self.session_filter = Some((key, label));
        self.window = TimeWindow::All;
        self.force_refresh = true;
        if self.layout.effective(compact) == LayoutMode::Stats {
            self.layout = LayoutMode::Log;
        }
    }

    pub(super) fn toggle_canonical(&mut self) {
        self.group_by_canonical = !self.group_by_canonical;
        if self.group_by_canonical {
            if let Some(raw) = self.selected_tool.take() {
                let (canonical, _) = aitm::tool_calls::classify(&raw);
                self.selected_canonical = Some(canonical);
            }
        } else {
            self.selected_canonical = None;
        }
    }

    pub(super) fn click_tool_row(&mut self, name: &str, canonical: &str, compact: bool) {
        self.clear_command();
        let switched_on = if self.group_by_canonical {
            if self.selected_canonical.as_deref() == Some(canonical) {
                self.selected_canonical = None;
                false
            } else {
                self.selected_canonical = Some(canonical.to_owned());
                self.selected_tool = None;
                true
            }
        } else if self.selected_tool.as_deref() == Some(name) {
            self.selected_tool = None;
            false
        } else {
            self.selected_tool = Some(name.to_owned());
            self.selected_canonical = None;
            true
        };
        if switched_on && (compact || self.layout == LayoutMode::Stats) {
            self.layout = LayoutMode::Log;
        }
    }

    fn select_command(&mut self, name: &str, previous: bool) {
        self.selected_tool = None;
        self.selected_canonical = None;
        self.command_return = Some((self.layout, self.status_filter));
        self.log_command_failures = self.command_failures_only;
        self.status_filter = StatusFilter::All;
        self.selected_command = Some(CommandFilter {
            name: name.to_owned(),
            previous,
        });
        self.list.drawer = None;
        self.layout = LayoutMode::Log;
    }

    pub(super) fn back_from_command(&mut self) -> bool {
        if self.layout != LayoutMode::Log || self.selected_command.is_none() {
            return false;
        }
        let Some((layout, status)) = self.command_return.take() else {
            return false;
        };
        self.clear_command();
        self.layout = layout;
        self.stats_tab = StatsTab::Command;
        self.status_filter = status;
        true
    }

    fn clear_command(&mut self) {
        self.command_return = None;
        self.log_command_failures = false;
        if self.selected_command.take().is_some() {
            self.list.drawer = None;
        }
    }

    pub(super) fn click_source_row(&mut self, source: &str, compact: bool) {
        let switched_on = if self.selected_source_cross.as_deref() == Some(source) {
            self.selected_source_cross = None;
            false
        } else {
            self.selected_source_cross = Some(source.to_owned());
            true
        };
        if switched_on && (compact || self.layout == LayoutMode::Stats) {
            self.layout = LayoutMode::Log;
        }
    }

    fn select_source_filter(&mut self, source: Option<String>) {
        if self
            .session_source()
            .is_some_and(|session_source| source.as_deref() != Some(session_source))
        {
            self.session_filter = None;
        }
        self.source_filter = source;
        self.selected_source_cross = None;
        self.source_picker_open = false;
    }

    pub(super) fn click_model_row(&mut self, model: &str, compact: bool) {
        let switched_on = if self.selected_model.as_deref() == Some(model) {
            self.selected_model = None;
            false
        } else {
            self.selected_model = Some(model.to_owned());
            true
        };
        if switched_on && (compact || self.layout == LayoutMode::Stats) {
            self.layout = LayoutMode::Log;
        }
    }

    fn session_source(&self) -> Option<&str> {
        self.session_filter
            .as_ref()
            .map(|((source, _), _)| source.as_str())
    }

    fn effective_stats_source(&self) -> Option<&str> {
        self.session_source().or(self.source_filter.as_deref())
    }

    fn effective_list_source(&self) -> Option<&str> {
        self.session_source()
            .or(self.selected_source_cross.as_deref())
            .or(self.source_filter.as_deref())
    }

    fn stats_query(&self, search: &str) -> StatsQuery {
        let include_commands =
            self.stats_tab == StatsTab::Command && self.layout != LayoutMode::Log;
        let source = if include_commands {
            self.effective_list_source()
        } else {
            self.effective_stats_source()
        };
        StatsQuery {
            source: source.map(str::to_owned),
            session_id: self.session_filter.as_ref().map(|((_, id), _)| id.clone()),
            model: None,
            window: self.window,
            group_by_canonical: self.group_by_canonical,
            search: search.trim().to_owned(),
            include_commands,
            command_model: self.selected_model.clone().filter(|_| include_commands),
        }
    }

    fn list_scope(&self, search: &str) -> ListScope {
        ListScope {
            source: self.effective_list_source().map(str::to_owned),
            session_id: self.session_filter.as_ref().map(|((_, id), _)| id.clone()),
            tool_name: self.selected_tool.clone(),
            canonical_name: self.selected_canonical.clone(),
            command_failures: self.log_command_failures,
            command: self.selected_command.clone(),
            status: self.status_filter.as_status(),
            model: self.selected_model.clone(),
            search: search.trim().to_owned(),
            window: self.window,
            order: self.order,
        }
    }
}

#[derive(Default)]
pub(super) struct SessionState {
    pub key: Option<Key>,
    section_expanded: bool,
    clear_search: bool,
    pub tool_filter: Option<String>,
    pub status_filter: StatusFilter,
    pub order: SortOrder,
    force_refresh: bool,
    last_stats_key: Option<(StatsQuery, Option<u64>, Instant)>,
    stats: Option<StatsResponse>,
    list: PagedListCache,
    error: Option<FetchError>,
    stats_task: Option<Task<()>>,
}

impl SessionState {
    pub(super) fn scroll_key(&self, key: &str, w: &Window) -> bool {
        self.section_expanded
            && self.list.scroll.bounds().contains(&w.mouse_position())
            && virtual_rows::scroll_key(&self.list.scroll, key)
    }

    pub(super) fn reset_for_session(&mut self, key: Option<Key>) {
        if self.key != key {
            *self = Self {
                key,
                clear_search: true,
                ..Default::default()
            };
        }
    }

    fn has_active_filters(&self, search: &str) -> bool {
        self.tool_filter.is_some()
            || self.status_filter != StatusFilter::All
            || !search.trim().is_empty()
    }

    fn stats_query(&self, key: &Key) -> StatsQuery {
        StatsQuery {
            source: Some(key.0.clone()),
            session_id: Some(key.1.clone()),
            model: None,
            window: TimeWindow::All,
            group_by_canonical: false,
            search: String::new(),
            include_commands: false,
            command_model: None,
        }
    }

    fn list_scope(&self, key: &Key, search: &str) -> ListScope {
        ListScope {
            source: Some(key.0.clone()),
            session_id: Some(key.1.clone()),
            tool_name: self.tool_filter.clone(),
            canonical_name: None,
            command_failures: false,
            command: None,
            status: self.status_filter.as_status(),
            model: None,
            search: search.trim().to_owned(),
            window: TimeWindow::All,
            order: self.order,
        }
    }
}

#[derive(Default)]
pub(super) struct View {
    pub global: GlobalState,
    pub session: SessionState,
}

impl View {
    pub(super) fn search_changed(&mut self, session: bool) {
        if session {
            self.session.list.drawer = None;
        } else {
            self.global.list.drawer = None;
        }
    }

    pub(super) fn on_session_selected(&mut self, key: Option<Key>) {
        self.session.reset_for_session(key);
        self.session.section_expanded = false;
    }

    pub(super) fn on_collector_reconnected(&mut self) {
        self.global.error = None;
        self.global.list.error = None;
        self.global.force_refresh = true;
        self.session.error = None;
        self.session.list.error = None;
        self.session.list.last = None;
        self.session.force_refresh = true;
    }
}

fn should_refetch<Q: PartialEq>(
    last: Option<&(Q, Option<u64>, Instant)>,
    query: &Q,
    revision: Option<u64>,
    force: bool,
    had_error: bool,
) -> bool {
    if force {
        return true;
    }
    let Some((prev_query, prev_rev, at)) = last else {
        return true;
    };
    if prev_query != query {
        return true;
    }
    if had_error {
        return at.elapsed() >= FALLBACK_RETRY_COOLDOWN;
    }
    match (prev_rev, revision) {
        (Some(a), Some(b)) => *a != b,
        (None, Some(_)) => true,
        (Some(_), None) => true,
        (None, None) => at.elapsed() >= FALLBACK_RETRY_COOLDOWN,
    }
}

pub(super) fn is_unsupported_source(s: &Session) -> bool {
    s.browser_site().is_some()
        || matches!(
            s.source.split(" · ").next(),
            Some("ChatGPT" | "Claude" | "Gemini" | "Grok")
        )
}

pub(super) fn category_color(category: ToolCategory) -> u32 {
    match category {
        ToolCategory::Shell => AMBER,
        ToolCategory::Read => BLUE,
        ToolCategory::Edit => GREEN,
        ToolCategory::Search => ACCENT,
        ToolCategory::Web => VIOLET,
        ToolCategory::Agent => VIOLET_SOFT,
        ToolCategory::Mcp => BLUE,
        ToolCategory::Other => MUTED,
    }
}

pub(super) fn category_label_for(category: ToolCategory, loc: Locale) -> &'static str {
    match category {
        ToolCategory::Shell => tr_for(loc, Msg::ToolCallsShell),
        ToolCategory::Read => tr_for(loc, Msg::ToolCallsRead),
        ToolCategory::Edit => tr_for(loc, Msg::ToolCallsEdit),
        ToolCategory::Search => tr_for(loc, Msg::ToolCallsSearch),
        ToolCategory::Web => tr_for(loc, Msg::ToolCallsWeb),
        ToolCategory::Agent => tr_for(loc, Msg::ToolCallsAgent),
        ToolCategory::Mcp => "MCP",
        ToolCategory::Other => tr_for(loc, Msg::ToolCallsOther),
    }
}

pub(super) fn status_color(status: ToolCallStatus) -> u32 {
    match status {
        ToolCallStatus::Running => VIOLET,
        ToolCallStatus::WaitingApproval => AMBER,
        ToolCallStatus::Completed => GREEN,
        ToolCallStatus::Failed | ToolCallStatus::Interrupted => RED,
        ToolCallStatus::Unknown => MUTED,
    }
}

pub(super) fn status_label_for(status: ToolCallStatus, loc: Locale) -> &'static str {
    match status {
        ToolCallStatus::Running => tr_for(loc, Msg::CommonRunning),
        ToolCallStatus::WaitingApproval => tr_for(loc, Msg::ToolCallsWaitingApproval),
        ToolCallStatus::Completed => tr_for(loc, Msg::CommonCompleted),
        ToolCallStatus::Failed => tr_for(loc, Msg::CommonFailed),
        ToolCallStatus::Interrupted => tr_for(loc, Msg::CommonInterrupted),
        ToolCallStatus::Unknown => tr_for(loc, Msg::CommonUnknown),
    }
}

pub(super) fn window_label_for(window: TimeWindow, loc: Locale) -> &'static str {
    tr_for(
        loc,
        match window {
            TimeWindow::Hour1 => Msg::ToolCallsWindow1h,
            TimeWindow::Hours24 => Msg::ToolCallsWindow24h,
            TimeWindow::Days7 => Msg::ToolCallsWindow7d,
            TimeWindow::Days30 => Msg::ToolCallsWindow30d,
            TimeWindow::All => Msg::CommonAll,
        },
    )
}

fn window_id(window: TimeWindow) -> &'static str {
    match window {
        TimeWindow::Hour1 => "tc-win-1h",
        TimeWindow::Hours24 => "tc-win-24h",
        TimeWindow::Days7 => "tc-win-7d",
        TimeWindow::Days30 => "tc-win-30d",
        TimeWindow::All => "tc-win-all",
    }
}

pub(super) fn format_duration_ms(ms: Option<i64>) -> String {
    let Some(ms) = ms.filter(|&v| v >= 0) else {
        return "—".into();
    };
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else if ms < 3_600_000 {
        let mins = ms / 60_000;
        let secs = (ms % 60_000) / 1_000;
        if secs == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m {secs}s")
        }
    } else {
        let hours = ms / 3_600_000;
        let mins = (ms % 3_600_000) / 60_000;
        if mins == 0 {
            format!("{hours}h")
        } else {
            format!("{hours}h {mins}m")
        }
    }
}

pub(super) fn format_duration_exact(ms: Option<i64>) -> String {
    let Some(ms) = ms.filter(|&v| v >= 0) else {
        return "—".into();
    };
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.2}s ({ms}ms)", ms as f64 / 1000.0)
    } else {
        format!("{} ({ms}ms)", format_duration_ms(Some(ms)))
    }
}

pub(super) fn format_error_rate(
    error_rate_pct: Option<f64>,
    failed: u64,
    outcome_known: u64,
) -> String {
    if outcome_known == 0 {
        return "—".into();
    }
    let pct = error_rate_pct.unwrap_or(0.0);
    format!("{pct:.1}% ({failed}/{outcome_known})")
}

pub(super) fn visible_target(rec: &ToolCallRecord, show_tool_targets: bool) -> Option<&str> {
    if !show_tool_targets {
        return None;
    }
    rec.target_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn record_clock(rec: &ToolCallRecord) -> String {
    rec.started_at
        .or(rec.ended_at)
        .filter(|&ts| ts > 0)
        .map(clock)
        .unwrap_or_else(|| "—".into())
}

fn record_session_label(data: &feed::FeedSnapshot, rec: &ToolCallRecord) -> String {
    if let Some(session) = data.get_session(&rec.source, &rec.session_id) {
        return session_label(session);
    }
    rec.session_name
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let short = rec.session_id.get(..12).unwrap_or(&rec.session_id);
            short.to_owned()
        })
}

#[cfg(test)]
fn load_more_label_for(remaining: usize, loc: Locale) -> String {
    let count_s = remaining.to_string();
    fmt_for(loc, Msg::ToolCallsLoadMore, &[("count", &count_s)])
}

fn daemon_unsupported_notice(loc: Locale) -> &'static str {
    tr_for(loc, Msg::ToolCallsDaemonUnsupported)
}

fn timed_coverage_tooltip(timed: u64, total: u64, loc: Locale) -> String {
    let timed_s = timed.to_string();
    let total_s = total.to_string();
    fmt_for(
        loc,
        Msg::ToolCallsTimedCoverage,
        &[("timed", &timed_s), ("total", &total_s)],
    )
}

fn outcome_coverage_tooltip(known: u64, total: u64, loc: Locale) -> String {
    let known_s = known.to_string();
    let total_s = total.to_string();
    fmt_for(
        loc,
        Msg::ToolCallsOutcomeCoverage,
        &[("known", &known_s), ("total", &total_s)],
    )
}

fn call_detail_drawer(rec: &ToolCallRecord, show_tool_targets: bool, loc: Locale) -> Div {
    let accent = category_color(rec.category);
    let status_text = status_label_for(rec.status, loc);
    let category_text = category_label_for(rec.category, loc);
    let mut drawer = col()
        .w_full()
        .min_w_0()
        .ml(px(10.))
        .pl(px(9.))
        .pr(px(8.))
        .py(px(6.))
        .gap(px(3.))
        .rounded_r(px(6.))
        .bg(rgb(BG))
        .border_l_2()
        .border_color(tint(accent, 0.55))
        .child(
            row()
                .flex_wrap()
                .gap(px(10.))
                .child(
                    row()
                        .gap(px(4.))
                        .child(txt(tr_for(loc, Msg::CommonStatus), 10.5, MUTED))
                        .child(
                            txt(status_text, 11., status_color(rec.status))
                                .font_weight(FontWeight::SEMIBOLD),
                        ),
                )
                .child(
                    row()
                        .gap(px(4.))
                        .child(txt(tr_for(loc, Msg::ToolCallsGroup), 10.5, MUTED))
                        .child(mono(
                            format!("{} · {}", category_text, rec.canonical_name),
                            10.5,
                            SUB,
                        )),
                )
                .when_some(rec.model.as_deref(), |r, model| {
                    r.child(
                        row()
                            .gap(px(4.))
                            .child(txt(tr_for(loc, Msg::CommonModel), 10.5, MUTED))
                            .child(mono(model.to_owned(), 10.5, TEXT_SOFT)),
                    )
                })
                .when(rec.subagent, |r| {
                    r.child(tag(tr_for(loc, Msg::ToolCallsSubagent), VIOLET_SOFT))
                }),
        );

    if let Some(err) = rec
        .error_summary
        .as_deref()
        .filter(|e| !e.trim().is_empty())
    {
        drawer = drawer.child(
            row()
                .items_start()
                .gap(px(6.))
                .child(txt(tr_for(loc, Msg::ToolCallsError), 10.5, RED).flex_none())
                .child(
                    mono(err.to_owned(), 10.5, RED_SOFT)
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal(),
                ),
        );
    }

    if let Some(target) = visible_target(rec, show_tool_targets) {
        drawer = drawer.child(
            row()
                .items_start()
                .gap(px(6.))
                .child(txt(tr_for(loc, Msg::ToolCallsTarget), 10.5, MUTED).flex_none())
                .child(
                    mono(target.to_owned(), 10.5, TEXT_SOFT)
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal(),
                ),
        );
    }

    drawer.child(
        row()
            .flex_wrap()
            .gap(px(10.))
            .child(
                row()
                    .gap(px(4.))
                    .child(txt(tr_for(loc, Msg::ToolCallsCallId), 10.5, MUTED))
                    .child(mono(rec.call_uid.clone(), 10.5, DIM)),
            )
            .child(
                row()
                    .gap(px(4.))
                    .child(txt(tr_for(loc, Msg::ToolCallsDuration), 10.5, MUTED))
                    .child(mono(format_duration_exact(rec.duration_ms), 10.5, SUB)),
            )
            .when_some(rec.started_at.filter(|&ts| ts > 0), |r, ts| {
                r.child(
                    row()
                        .gap(px(4.))
                        .child(txt(tr_for(loc, Msg::ToolCallsStarted), 10.5, MUTED))
                        .child(mono(clock(ts), 10.5, DIM)),
                )
            }),
    )
}

fn isolate_tool_call_scroll(viewport: Stateful<Div>) -> Stateful<Div> {
    // GPUI handles the viewport's own scroll before this bubble listener. Stop
    // the event here even if the content fits or the offset is at either edge.
    viewport.on_scroll(|_, _, c| c.stop_propagation())
}

fn tool_calls_scroll(id: &'static str, content: Div) -> Stateful<Div> {
    isolate_tool_call_scroll(scroll(id, content))
}

impl Board {
    pub(super) fn open_tool_calls_for_session(
        &mut self,
        key: Key,
        label: String,
        w: &mut Window,
        c: &mut Context<Self>,
    ) {
        let status = self.tool_calls.session.status_filter;
        let tool = self.tool_calls.session.tool_filter.clone();
        let search = self.session_tool_calls_search.read(c).value().to_string();
        self.go(Page::ToolCalls);
        let compact = f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT;
        self.tool_calls.global.jump_to_session(key, label, compact);
        self.tool_calls.global.status_filter = status;
        self.tool_calls.global.selected_tool = tool;
        self.tool_calls_search
            .update(c, |input, c| input.set_value(search, w, c));
        c.notify();
    }

    fn open_session_from_tool_call(
        &mut self,
        source: String,
        session_id: String,
        session_name: String,
        c: &mut Context<Self>,
    ) {
        let key = (source, session_id);
        if self.data.get_session(&key.0, &key.1).is_some() {
            self.select(key);
        } else {
            self.tool_calls.global.session_filter = Some((key, session_name));
            self.tool_calls.global.force_refresh = true;
            self.notice = tr(Msg::ToolCallsSessionNotInSnapshot).into();
        }
        c.notify();
    }

    pub(super) fn sync_session_tool_calls(&mut self, w: &mut Window, c: &mut Context<Self>) {
        let Some(s) = self.chosen() else {
            return;
        };
        let key = (s.source.clone(), s.id.clone());
        let unsupported = is_unsupported_source(s);
        if self.tool_calls.session.key.as_ref() != Some(&key) {
            self.tool_calls.session.reset_for_session(Some(key.clone()));
        }
        if std::mem::take(&mut self.tool_calls.session.clear_search)
            && !self.session_tool_calls_search.read(c).value().is_empty()
        {
            self.session_tool_calls_search
                .update(c, |input, c| input.set_value("", w, c));
        }
        if unsupported {
            return;
        }
        if self.status.is_some() {
            if self.tool_calls.session.section_expanded {
                self.sync_log(Log::Session, false, c);
            }
            return;
        }
        let rev = self.tool_calls_revision;
        let stats_query = self.tool_calls.session.stats_query(&key);
        let force = std::mem::take(&mut self.tool_calls.session.force_refresh);
        let had_error = self.tool_calls.session.error.is_some();

        if self.tool_calls.session.stats_task.is_none()
            && should_refetch(
                self.tool_calls.session.last_stats_key.as_ref(),
                &stats_query,
                rev,
                force,
                had_error,
            )
        {
            self.tool_calls.session.last_stats_key =
                Some((stats_query.clone(), rev, Instant::now()));
            let req_query = stats_query.clone();
            let req_key = key.clone();
            self.tool_calls.session.stats_task = Some(c.spawn(async move |this, c| {
                let result = c
                    .background_executor()
                    .spawn(async move {
                        send(Request::ToolCallStats { query: req_query })
                            .map_err(|e| classify_ipc_error(&e))
                            .and_then(|reply| {
                                reply.tool_call_stats.ok_or(FetchError::UnsupportedDaemon)
                            })
                    })
                    .await;
                let _ = this.update(c, |b, c| {
                    b.tool_calls.session.stats_task = None;
                    if b.tool_calls.session.key.as_ref() != Some(&req_key) {
                        return;
                    }
                    match result {
                        Ok(stats) => {
                            b.tool_calls.session.stats = Some(stats);
                            b.tool_calls.session.error = None;
                        }
                        Err(err) => {
                            b.tool_calls.session.error = Some(err);
                        }
                    }
                    c.notify();
                });
            }));
        }

        if self.tool_calls.session.section_expanded {
            self.sync_log(Log::Session, force, c);
        }
    }

    fn refresh_tool_window(&mut self, c: &mut Context<Self>) {
        let state = &mut self.tool_calls.global;
        if state.window == TimeWindow::All {
            state.window_refresh_task = None;
        } else if state.window_refresh_task.is_none() {
            state.window_refresh_task = Some(c.spawn(async move |this, c| {
                c.background_executor().timer(Duration::from_secs(30)).await;
                let _ = this.update(c, |b, c| {
                    let state = &mut b.tool_calls.global;
                    state.window_refresh_task = None;
                    if b.page == Page::ToolCalls {
                        state.last_stats_key = None;
                        state.list.last = None;
                        c.notify();
                    }
                });
            }));
        }
    }

    fn sync_global_tool_calls(&mut self, show_log: bool, c: &mut Context<Self>) {
        let rev = self.tool_calls_revision;
        let search = self.tool_calls_search.read(c).value().to_string();
        let stats_query = self.tool_calls.global.stats_query(&search);
        let state = &mut self.tool_calls.global;
        let force = std::mem::take(&mut state.force_refresh);
        if state
            .last_stats_key
            .as_ref()
            .is_some_and(|(q, _, _)| q != &stats_query)
        {
            state.stats_task = None;
            state.last_stats_key = None;
            state.stats = None;
            state.loaded_command_query = None;
            state.error = None;
            state.stats_scroll = Default::default();
        }
        if self.status.is_some() {
            self.sync_log(Log::Global, false, c);
            return;
        }
        let had_error = self.tool_calls.global.error.is_some();

        if self.tool_calls.global.stats_task.is_none()
            && should_refetch(
                self.tool_calls.global.last_stats_key.as_ref(),
                &stats_query,
                rev,
                force,
                had_error,
            )
        {
            self.tool_calls.global.last_stats_key =
                Some((stats_query.clone(), rev, Instant::now()));
            let req_query = stats_query.clone();
            self.tool_calls.global.stats_task = Some(c.spawn(async move |this, c| {
                let result = c
                    .background_executor()
                    .spawn(async move {
                        send(Request::ToolCallStats { query: req_query })
                            .map_err(|e| classify_ipc_error(&e))
                            .and_then(|reply| {
                                reply.tool_call_stats.ok_or(FetchError::UnsupportedDaemon)
                            })
                    })
                    .await;
                let _ = this.update(c, |b, c| {
                    b.tool_calls.global.stats_task = None;
                    let search = b.tool_calls_search.read(c).value();
                    if b.tool_calls.global.stats_query(&search) != stats_query {
                        b.tool_calls.global.last_stats_key = None;
                        c.notify();
                        return;
                    }
                    match result {
                        Ok(stats) => {
                            b.tool_calls.global.loaded_command_query =
                                stats_query.include_commands.then_some(stats_query);
                            b.tool_calls.global.stats = Some(stats);
                            b.tool_calls.global.index_commands();
                            b.tool_calls.global.error = None;
                        }
                        Err(err) => {
                            b.tool_calls.global.error = Some(err);
                        }
                    }
                    c.notify();
                });
            }));
        }

        if show_log {
            self.sync_log(Log::Global, force, c);
        } else if force {
            self.tool_calls.global.list.last = None;
        }
    }

    fn sync_log(&mut self, log: Log, force: bool, c: &mut Context<Self>) {
        self.sync_log_with(log, force, c, |request| {
            send(request)
                .map_err(|e| classify_ipc_error(&e))?
                .tool_calls
                .ok_or(FetchError::UnsupportedDaemon)
        });
    }

    fn sync_log_with(
        &mut self,
        log: Log,
        force: bool,
        c: &mut Context<Self>,
        mut fetch: impl FnMut(Request) -> Result<ListPage, FetchError> + Send + 'static,
    ) {
        let Some(scope) = log.scope(self, c) else {
            return;
        };
        let rev = self.tool_calls_revision;
        let offline = self.status.is_some();
        let cache = log.state_mut(self);
        if cache.last.as_ref().is_some_and(|(key, _, _)| key != &scope)
            || cache.scope.as_ref().is_some_and(|key| key != &scope)
        {
            cache.clear();
        }
        if offline || cache.task.is_some() {
            return;
        }
        let refresh = should_refetch(
            cache.last.as_ref(),
            &scope,
            rev,
            force,
            cache.error.is_some(),
        );
        if !refresh && cache.error.is_some() {
            return;
        }
        let Some(request) = cache.request(log, &scope, refresh) else {
            return;
        };
        cache.last = Some((scope.clone(), rev, Instant::now()));
        let key = scope.clone();
        cache.task = Some(c.spawn(async move |this, c| {
            let result = c
                .background_executor()
                .spawn(async move {
                    request.fetch(&key, |query| {
                        let request = match &key.command {
                            Some(command) if key.command_failures => Request::FailedCommandCalls {
                                query,
                                command: command.clone(),
                            },
                            Some(command) => Request::CommandToolCalls {
                                query,
                                command: command.clone(),
                            },
                            None => Request::ToolCalls { query },
                        };
                        let page = fetch(request)?;
                        if page.items.is_empty() && page.has_more {
                            return Err(FetchError::Transport(
                                tr(Msg::ToolCallsLoadLogFailed).into(),
                            ));
                        }
                        Ok(page)
                    })
                })
                .await;

            let _ = this.update(c, |b, c| {
                let current = log.scope(b, c);
                let revision = b.tool_calls_revision;
                let cache = log.state_mut(b);
                cache.task = None;
                if current.as_ref() != Some(&scope) {
                    cache.clear();
                } else {
                    match result {
                        Ok(Some(page)) if revision == rev || revision == Some(page.revision) => {
                            cache.last = Some((scope.clone(), revision, Instant::now()));
                            cache.apply_window(log, scope, page);
                        }
                        Ok(_) => cache.last = None,
                        Err(error) => cache.error = Some(error),
                    }
                }
                c.notify();
            });
        }));
    }

    /// Per-session Tool Calls section shared by all Session Detail layouts.
    pub(super) fn session_tool_calls_section(&self, s: &Session, c: &Context<Self>) -> Div {
        let loc = locale();
        if is_unsupported_source(s) {
            return row()
                .w_full()
                .min_w_0()
                .px(px(density::CARD_PAD))
                .py(px(8.))
                .gap(px(6.))
                .rounded(px(density::CARD_RADIUS))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER_CARD))
                .child(glyph("wrench", MUTED, 12.5))
                .child(
                    txt(tr_for(loc, Msg::NavToolCalls), 12., TEXT)
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(mono("—", 11., MUTED))
                .child(
                    txt(tr_for(loc, Msg::ToolCallsUnavailableForSource), 11., MUTED)
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal(),
                );
        }

        let state = &self.tool_calls.session;
        let summary = state.stats.as_ref().map(|r| &r.summary);
        let total_calls = summary
            .map(|sum| sum.total_calls)
            .unwrap_or(state.list.total as u64);
        let failed_calls = summary.map(|sum| sum.failed_count).unwrap_or(0);
        let avg_ms = summary.and_then(|sum| sum.avg_duration_ms);
        let timed_count = summary.map(|sum| sum.timed_count).unwrap_or(0);

        let open_key = (s.source.clone(), s.id.clone());
        let open_label = session_label(s);
        let expanded = state.section_expanded;
        // A phase event can arrive without any per-call details, or before
        // the collector has indexed them. Zero is only a known empty count.
        let known_count = summary.is_some() && state.error.is_none() && self.status.is_none();
        let missing_details = total_calls == 0
            && known_count
            && s.phase() == Phase::Tool
            && self.confidence(s) == monitor::Confidence::Known;
        let title = if missing_details {
            format!(
                "{} · {}",
                tr_for(loc, Msg::NavToolCalls),
                tr_for(loc, Msg::ToolCallsNoDetailsRecorded)
            )
        } else if total_calls == 0 && !known_count {
            format!("{} —", tr_for(loc, Msg::NavToolCalls))
        } else {
            format!(
                "{} {}",
                tr_for(loc, Msg::NavToolCalls),
                exact_tokens(total_calls)
            )
        };
        let toggle = raw_control(
            "session-tool-calls-toggle",
            title.clone(),
            false,
            c,
            |b, _, _| {
                b.tool_calls.session.section_expanded = !b.tool_calls.session.section_expanded
            },
        )
        .debug_selector(|| "session-tool-calls-toggle".into())
        .aria_expanded(expanded)
        .h(px(28.))
        .gap(px(5.))
        .px(px(4.))
        .bg(gpui::transparent_black())
        .border_color(gpui::transparent_black())
        .hover(|r| r.bg(rgb(HOVER)))
        .child(glyph(
            if expanded {
                "chevron-down"
            } else {
                "chevron-right"
            },
            SUB,
            12.,
        ))
        .child(txt(title, 12., TEXT).font_weight(FontWeight::SEMIBOLD))
        .tooltip(tip(if expanded {
            tr_for(loc, Msg::ToolCallsCollapse)
        } else {
            tr_for(loc, Msg::ToolCallsExpand)
        }));
        let header = row()
            .min_h(px(28.))
            .flex_wrap()
            .gap(px(5.))
            .child(toggle)
            .when(
                self.chat.enabled && aitm::conversation::Source::new(s).is_some(),
                |r| r.child(txt(tr_for(loc, Msg::DoctorMetaCollector), 10.5, SUB)),
            )
            .when(failed_calls > 0, |r| {
                r.child(tag(
                    format!("{} {}", tr_for(loc, Msg::CommonFailed), failed_calls),
                    RED,
                ))
            })
            .when(total_calls > 0, |r| {
                r.child(
                    mono(
                        format!(
                            "{} {}",
                            tr_for(loc, Msg::ToolCallsAvg),
                            format_duration_ms(avg_ms)
                        ),
                        10.5,
                        MUTED,
                    )
                    .id("session-tc-avg")
                    .tooltip(tip(timed_coverage_tooltip(
                        timed_count,
                        total_calls,
                        loc,
                    ))),
                )
            })
            .child(div().flex_1())
            .child(
                button(
                    "session-tool-calls-open-global",
                    tr_for(loc, Msg::ToolCallsOpenInToolCalls),
                    false,
                    c,
                    move |b, w, c| {
                        b.open_tool_calls_for_session(open_key.clone(), open_label.clone(), w, c);
                    },
                )
                .h(px(22.))
                .px(px(7.))
                .text_size(px(11.)),
            );

        let mut card = col()
            .w_full()
            .min_w_0()
            .p(px(density::CARD_PAD))
            .gap(px(6.))
            .rounded(px(density::CARD_RADIUS))
            .bg(rgb(SURFACE))
            .border_1()
            .border_color(rgb(BORDER_CARD))
            .child(header);

        if !expanded {
            return card;
        }

        if let Some(FetchError::UnsupportedDaemon) =
            state.list.error.as_ref().or(state.error.as_ref())
        {
            return card.child(
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(
                        txt(daemon_unsupported_notice(loc), 11.5, AMBER)
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                    )
                    .child(button(
                        "session-tc-restart-collector",
                        tr_for(loc, Msg::CommonRestartCollector),
                        true,
                        c,
                        |b, _, c| b.restart_collector(c),
                    )),
            );
        }

        if self.status.is_none()
            && let Some(FetchError::Transport(error)) =
                state.list.error.as_ref().or(state.error.as_ref())
        {
            card = card.child(
                row()
                    .child(
                        txt(
                            fmt_for(loc, Msg::ToolCallsQueryFailed, &[("err", error)]),
                            11.5,
                            AMBER,
                        )
                        .flex_1()
                        .min_w_0()
                        .whitespace_normal(),
                    )
                    .child(button(
                        "session-tc-retry",
                        tr_for(loc, Msg::CommonRetry),
                        false,
                        c,
                        |b, _, _| b.tool_calls.session.force_refresh = true,
                    )),
            );
        }

        // Top 4 clickable tool mini-bar chips
        if let Some(stats) = &state.stats
            && !stats.by_tool.is_empty()
        {
            let max_count = stats
                .by_tool
                .first()
                .map(|r| r.call_count.max(1))
                .unwrap_or(1);
            let mut chips = row().flex_wrap().gap(px(4.));
            for (idx, tool_row) in stats.by_tool.iter().take(4).enumerate() {
                let active = state.tool_filter.as_deref() == Some(tool_row.name.as_str());
                let name = tool_row.name.clone();
                let color = category_color(tool_row.category);
                let ratio = (tool_row.call_count as f32 / max_count as f32).clamp(0.12, 1.0);
                chips = chips.child(
                    raw_control(
                        format!("session-tc-chip-{idx}"),
                        format!("{} {}", tool_row.name, tool_row.call_count),
                        active,
                        c,
                        move |b, _, _| {
                            if b.tool_calls.session.tool_filter.as_deref() == Some(name.as_str()) {
                                b.tool_calls.session.tool_filter = None;
                            } else {
                                b.tool_calls.session.tool_filter = Some(name.clone());
                            }
                            b.tool_calls.session.list.drawer = None;
                        },
                    )
                    .aria_selected(active)
                    .h(px(24.))
                    .px(px(6.))
                    .py(px(2.))
                    .bg(if active { tint(color, 0.20) } else { rgb(BG) })
                    .border_color(if active {
                        tint(color, 0.65)
                    } else {
                        rgb(BORDER_NODE)
                    })
                    .hover(move |s| {
                        s.bg(tint(color, if active { 0.26 } else { 0.14 }))
                            .border_color(tint(color, 0.55))
                    })
                    .child(
                        col()
                            .gap(px(2.))
                            .child(
                                row()
                                    .gap(px(4.))
                                    .child(
                                        mono(
                                            tool_row.name.clone(),
                                            10.5,
                                            if active { TEXT } else { color },
                                        )
                                        .font_weight(FontWeight::SEMIBOLD),
                                    )
                                    .child(mono(
                                        tool_row.call_count.to_string(),
                                        10.,
                                        if active { ACCENT } else { MUTED },
                                    )),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(2.))
                                    .rounded_full()
                                    .bg(rgb(TRACK))
                                    .overflow_hidden()
                                    .child(div().h_full().w(relative(ratio)).bg(rgb(color))),
                            ),
                    ),
                );
            }
            if stats.by_tool.len() > 4 {
                chips = chips.child(
                    mono(format!("+{}", stats.by_tool.len() - 4), 10., MUTED)
                        .px(px(5.))
                        .py(px(2.))
                        .rounded(px(5.))
                        .bg(rgb(BG))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE)),
                );
            }
            card = card.child(chips);
        }

        // Compact filter / search toolbar (shown when tool calls exist or a local filter is active)
        let search_val = self.session_tool_calls_search.read(c).value().to_string();
        let has_filters = state.has_active_filters(&search_val);
        if total_calls > 0 || has_filters || !state.list.items.is_empty() {
            let search_input = Input::new(&self.session_tool_calls_search)
                .small()
                .appearance(false)
                .bordered(false)
                .aria_label(tr_for(loc, Msg::ToolCallsFilterSessionCalls))
                .prefix(glyph("search", MUTED, 11.5))
                .cleanable(true);

            let mut toolbar = row().flex_wrap().gap(px(4.)).items_center().child(
                row()
                    .h(px(24.))
                    .flex_1()
                    .min_w(px(80.))
                    .px(px(5.))
                    .rounded(px(6.))
                    .bg(rgb(BG))
                    .border_1()
                    .border_color(rgb(BORDER_NODE))
                    .child(div().flex_1().min_w_0().child(search_input)),
            );
            for status_f in StatusFilter::ALL_SESSION {
                let active = state.status_filter == status_f;
                toolbar = toolbar.child(
                    button(
                        format!("session-tc-status-{}", status_f.id_suffix()),
                        status_f.label_for(loc),
                        active,
                        c,
                        move |b, _, _| {
                            b.tool_calls.session.status_filter = status_f;
                            b.tool_calls.session.list.drawer = None;
                        },
                    )
                    .aria_selected(active)
                    .h(px(24.))
                    .px(px(6.))
                    .text_size(px(11.)),
                );
            }
            let sort_label = if state.order == SortOrder::OldestFirst {
                tr_for(loc, Msg::ToolCallsSortOld)
            } else {
                tr_for(loc, Msg::ToolCallsSortNew)
            };
            toolbar = toolbar.child(
                button(
                    "session-tc-sort",
                    sort_label,
                    state.order == SortOrder::OldestFirst,
                    c,
                    |b, _, _| {
                        b.tool_calls.session.order =
                            if b.tool_calls.session.order == SortOrder::OldestFirst {
                                SortOrder::NewestFirst
                            } else {
                                SortOrder::OldestFirst
                            };
                    },
                )
                .h(px(24.))
                .px(px(6.))
                .text_size(px(11.)),
            );
            card = card.child(toolbar).when(has_filters, |card| {
                card.child(txt(
                    fmt_for(
                        loc,
                        Msg::ToolCallsLogTitleFiltered,
                        &[("count", &exact_tokens(state.list.total as u64))],
                    ),
                    11.,
                    SUB,
                ))
            });
        }

        let list = isolate_tool_call_scroll(
            div()
                .id("session-tool-calls-list")
                .debug_selector(|| "session-tool-calls-list".into())
                .w_full()
                .max_h(px(340.))
                .overflow_y_scroll()
                .track_scroll(&state.list.scroll),
        );

        // Full paginated list
        if state.list.items.is_empty() {
            let loading = state.list.task.is_some() || state.stats_task.is_some();
            let message = if loading {
                div().child(txt(tr_for(loc, Msg::ToolCallsLoadingCalls), 11.5, MUTED))
            } else if has_filters {
                row()
                    .flex_wrap()
                    .gap(px(6.))
                    .child(txt(
                        tr_for(loc, Msg::ToolCallsNoMatchCurrentFilter),
                        11.5,
                        MUTED,
                    ))
                    .child(
                        button(
                            "session-tc-clear-filters",
                            tr_for(loc, Msg::CommonClearFiltersReset),
                            false,
                            c,
                            |b, w, c| {
                                b.tool_calls.session.tool_filter = None;
                                b.tool_calls.session.status_filter = StatusFilter::All;
                                b.session_tool_calls_search
                                    .update(c, |input, c| input.set_value("", w, c));
                            },
                        )
                        .h(px(22.))
                        .px(px(7.))
                        .text_size(px(11.)),
                    )
            } else {
                div().child(txt(tr_for(loc, Msg::ToolCallsNoCallsYet), 11.5, MUTED))
            };
            return card.child(list.child(message));
        }

        card.child(
            list.child(
                self.log_rows(Log::Session, 6., true, loc, c)
                    .debug_selector(|| "session-tool-call-rows".into()),
            ),
        )
    }

    fn session_log_row(
        &self,
        idx: usize,
        rec: &ToolCallRecord,
        expanded: bool,
        loc: Locale,
        c: &Context<Self>,
    ) -> Div {
        let cat_color = category_color(rec.category);
        let st_color = status_color(rec.status);
        let target = visible_target(rec, self.show_tool_targets);
        let aria = match target {
            Some(t_str) => format!(
                "{} · {} · {}",
                rec.tool_name,
                t_str,
                status_label_for(rec.status, loc)
            ),
            None => format!("{} · {}", rec.tool_name, status_label_for(rec.status, loc)),
        };
        let mut item_row = raw_control(
            format!("session-tc-row-{idx}"),
            aria,
            expanded,
            c,
            move |b, _, _| b.toggle_call(Log::Session, idx),
        )
        .debug_selector(|| format!("session-tc-row-{idx}"))
        .w_full()
        .min_w_0()
        .h(px(28.))
        .px(px(6.))
        .gap(px(5.))
        .bg(if expanded {
            rgb(SELECTED)
        } else {
            gpui::transparent_black().into()
        })
        .border_color(if expanded {
            tint(ACCENT, 0.35)
        } else {
            gpui::transparent_black().into()
        })
        .hover(move |s| {
            if expanded {
                s.bg(tint(ACCENT, 0.20))
            } else {
                s.bg(rgb(RAISED))
            }
        })
        .child(dot(st_color))
        .child(
            mono(rec.tool_name.clone(), 11., cat_color)
                .font_weight(FontWeight::SEMIBOLD)
                .max_w(px(110.))
                .truncate(),
        );

        if let Some(target_text) = target {
            item_row = item_row.child(
                mono(target_text.to_owned(), 10.5, SUB)
                    .flex_1()
                    .min_w_0()
                    .truncate(),
            );
        } else {
            item_row = item_row.child(div().flex_1());
        }

        item_row = item_row
            .child(mono(format_duration_ms(rec.duration_ms), 10.5, TEXT_SOFT))
            .child(mono(record_clock(rec), 10., DIM));

        div().w_full().h(px(Log::Session.height())).child(item_row)
    }

    fn toggle_call(&mut self, log: Log, idx: usize) {
        let cache = log.state_mut(self);
        let Some(record) = cache.at(idx).cloned() else {
            return;
        };
        let close = cache
            .drawer
            .as_ref()
            .is_some_and(|(old, r)| *old == idx && identity(r) == identity(&record));
        if cache
            .drawer
            .as_ref()
            .is_some_and(|(old, _)| *old < cache.first_visible(log))
        {
            cache
                .scroll
                .set_offset(cache.scroll.offset() + point(px(0.), px(cache.drawer_height(log))));
        }
        cache.drawer = (!close).then_some((idx, record));
    }

    fn log_rows(&self, log: Log, pad_x: f32, compact: bool, loc: Locale, c: &Context<Self>) -> Div {
        let cache = log.state(self);
        let count = cache.total.max(cache.end());
        let drawer = cache.drawer.as_ref().filter(|(idx, _)| *idx < count);
        let run = |range| {
            virtual_rows::rows(
                c,
                range,
                move |i| i as f32 * log.height(),
                move |b, range, c| {
                    let list = log.state(b);
                    let mut body = col().w_full();
                    let mut pending = false;
                    for idx in range {
                        let Some(rec) = list.at(idx) else {
                            let message = if list.error.is_some() {
                                Msg::ToolCallsLoadLogFailed
                            } else {
                                Msg::ToolCallsLoadingCalls
                            };
                            body = body.child(
                                row().h(px(log.height())).px(px(pad_x)).when(!pending, |r| {
                                    r.child(txt(tr_for(loc, message), 11., MUTED))
                                }),
                            );
                            pending = true;
                            continue;
                        };
                        let selected = list
                            .drawer
                            .as_ref()
                            .is_some_and(|(i, r)| *i == idx && identity(r) == identity(rec));
                        body = match log {
                            Log::Session => {
                                body.child(b.session_log_row(idx, rec, selected, loc, c))
                            }
                            Log::Global => body.child(b.global_log_row(
                                idx,
                                rec,
                                selected,
                                LogColumns {
                                    pad_x,
                                    compact,
                                    loc,
                                },
                                c,
                            )),
                        };
                    }
                    body
                },
            )
        };
        // A single expanded drawer is a normal auto-height sibling between
        // two virtual runs. Wrapping, resize and long errors need no estimates.
        if let Some((index, record)) = drawer {
            let drawer = call_detail_drawer(record, self.show_tool_targets, loc);
            let drawer = match log {
                Log::Session => div().pb(px(2.)).child(drawer),
                Log::Global => div()
                    .w_full()
                    .px(px(pad_x))
                    .py(px(4.))
                    .bg(rgb(SURFACE_DIM))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(drawer),
            };
            col()
                .w_full()
                .child(run(0..index + 1))
                .child(drawer)
                .child(run(index + 1..count))
        } else {
            col().w_full().child(run(0..count))
        }
    }

    /// Top-level Tool Calls page with a KPI strip and tool/command/source/model
    /// stats table + synchronized cross-filtered full log; collapses to Stats | Log below 1020px.
    pub(super) fn tool_calls_page(
        &mut self,
        viewport_width: f32,
        viewport_height: f32,
        compact: bool,
        c: &mut Context<Self>,
    ) -> Div {
        let loc = locale();
        let pad_x = if compact {
            density::PAGE_PAD_X_COMPACT
        } else {
            density::PAGE_PAD_X
        };
        let board_w = board_available_width(viewport_width, self.detail);
        let narrow_pane = compact || board_w < COMPACT_BREAKPOINT;
        let effective_layout = self.tool_calls.global.layout.effective(narrow_pane);
        self.sync_global_tool_calls(effective_layout != LayoutMode::Stats, c);
        self.refresh_tool_window(c);
        let showing_commands = effective_layout != LayoutMode::Log
            && self.tool_calls.global.stats_tab == StatsTab::Command;
        let command_log = effective_layout == LayoutMode::Log
            && self.tool_calls.global.selected_command.is_some();
        let search_val = self.tool_calls_search.read(c).value().to_string();

        // 1. Subheader (38px)
        let mut subheader = row()
            .h(px(density::TOOLBAR_H))
            .flex_none()
            .px(px(pad_x))
            .gap(px(if narrow_pane { 4. } else { 6. }))
            .bg(rgb(SURFACE_DIM))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE));

        if !narrow_pane {
            subheader = subheader
                .child(icon_badge(
                    "wrench",
                    VIOLET,
                    density::ICON_BADGE_ROW,
                    density::ICON_GLYPH_ROW,
                ))
                .child(title(tr_for(loc, Msg::NavToolCalls)).mr(px(4.)));
        }

        // Time-window pills: 1h / 24h / 7d / All
        for win in [
            TimeWindow::Hour1,
            TimeWindow::Hours24,
            TimeWindow::Days7,
            TimeWindow::All,
        ] {
            let active = self.tool_calls.global.window == win;
            subheader = subheader.child(
                button(
                    window_id(win),
                    window_label_for(win, loc),
                    active,
                    c,
                    move |b, _, _| {
                        if b.tool_calls.global.window != win
                            && let Some(command) = &mut b.tool_calls.global.selected_command
                        {
                            command.previous = false;
                        }
                        b.tool_calls.global.window = win;
                        b.tool_calls.global.list.drawer = None;
                    },
                )
                .aria_selected(active)
                .h(px(24.))
                .px(px(if narrow_pane { 6. } else { 8. }))
                .text_size(px(11.5)),
            );
        }

        // Source filter selector
        let active_source = if showing_commands || command_log {
            self.tool_calls.global.effective_list_source()
        } else {
            self.tool_calls.global.effective_stats_source()
        };
        let source_label_text = match active_source {
            Some(src) => format!(
                "{}: {} ▾",
                tr_for(loc, Msg::CommonSource),
                display_service_name(src)
            ),
            None => format!(
                "{}: {} ▾",
                tr_for(loc, Msg::CommonSource),
                tr_for(loc, Msg::CommonAll)
            ),
        };
        subheader = subheader.child(
            button(
                "tc-source-toggle",
                source_label_text,
                active_source.is_some() || self.tool_calls.global.source_picker_open,
                c,
                |b, _, _| {
                    b.tool_calls.global.source_picker_open =
                        !b.tool_calls.global.source_picker_open;
                },
            )
            .h(px(24.))
            .px(px(if narrow_pane { 6. } else { 8. }))
            .text_size(px(11.5)),
        );

        if command_log && self.tool_calls.global.command_return.is_some() {
            subheader = subheader.child(
                button(
                    "tc-command-back",
                    tr_for(loc, Msg::CommonBackAlt),
                    false,
                    c,
                    |b, w, c| {
                        if b.tool_calls.global.back_from_command() {
                            b.root.focus(w, c);
                        }
                    },
                )
                .h(px(24.))
                .text_size(px(11.5)),
            );
        }

        if !showing_commands && !command_log {
            // Canonical groups toggle
            let canonical_on = self.tool_calls.global.group_by_canonical;
            subheader = subheader.child(
                button(
                    "tc-canonical-toggle",
                    tr_for(loc, Msg::ToolCallsCanonicalGroups),
                    canonical_on,
                    c,
                    |b, _, _| b.tool_calls.global.toggle_canonical(),
                )
                .aria_selected(canonical_on)
                .h(px(24.))
                .px(px(if narrow_pane { 6. } else { 8. }))
                .text_size(px(11.5)),
            );
        }

        subheader = subheader.child(div().flex_1());

        // Layout mode segmented toggle: [Split | Stats | Log] on wide, [Stats | Log] on compact
        let modes: &[LayoutMode] = if narrow_pane {
            &LayoutMode::ALL_COMPACT
        } else {
            &LayoutMode::ALL_WIDE
        };
        let mut mode_group = row()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(7.))
            .bg(rgb(BG))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE));
        for &mode in modes {
            let active = effective_layout == mode;
            mode_group = mode_group.child(
                raw_control(mode.id(), mode.label_for(loc), active, c, move |b, _, _| {
                    b.tool_calls.global.layout = mode;
                })
                .aria_selected(active)
                .h(px(22.))
                .px(px(if narrow_pane { 7. } else { 9. }))
                .rounded(px(5.))
                .border_0()
                .bg(if active {
                    rgb(SELECTED)
                } else {
                    gpui::transparent_black().into()
                })
                .text_size(px(11.5))
                .text_color(rgb(if active { ACCENT } else { MUTED }))
                .child(mode.label_for(loc)),
            );
        }
        subheader = subheader.child(mode_group);

        let mut page = panel().flex_1().child(subheader);

        // Optional Source picker bar
        if self.tool_calls.global.source_picker_open {
            let mut sources: BTreeSet<String> = self
                .data
                .session_index
                .iter()
                .filter(|(_, ids)| {
                    ids.values()
                        .next()
                        .is_some_and(|&i| !is_unsupported_source(&self.data.sessions[i]))
                })
                .map(|(source, _)| source.clone())
                .collect();
            if let Some(stats) = &self.tool_calls.global.stats {
                for row_src in &stats.by_source {
                    sources.insert(row_src.source.clone());
                }
            }
            if let Some(active_src) = active_source {
                sources.insert(active_src.to_owned());
            }
            let mut bar = row()
                .flex_none()
                .flex_wrap()
                .px(px(pad_x))
                .py(px(5.))
                .gap(px(5.))
                .bg(rgb(SURFACE))
                .border_b_1()
                .border_color(rgb(BORDER_SUBTLE))
                .child(
                    button(
                        "tc-source-all",
                        tr_for(loc, Msg::CommonAllSources),
                        active_source.is_none(),
                        c,
                        |b, _, _| b.tool_calls.global.select_source_filter(None),
                    )
                    .h(px(22.))
                    .px(px(7.))
                    .text_size(px(11.)),
                );
            for src in sources {
                let active = active_source == Some(src.as_str());
                let label = display_service_name(&src).into_owned();
                let target_src = src.clone();
                bar = bar.child(
                    control(
                        format!("tc-source-opt-{src}"),
                        label.clone(),
                        active,
                        c,
                        move |b, _, _| {
                            b.tool_calls
                                .global
                                .select_source_filter(Some(target_src.clone()));
                        },
                    )
                    .h(px(22.))
                    .px(px(7.))
                    .gap(px(4.))
                    .text_size(px(11.))
                    .children(provider_icon::source_icon_opt(&src, 11.5))
                    .child(label),
                );
            }
            page = page.child(bar);
        }

        // Daemon unsupported or transport error banner
        let state = &self.tool_calls.global;
        let list_error = state
            .list
            .error
            .as_ref()
            .filter(|_| effective_layout != LayoutMode::Stats);
        if self.status.is_none()
            && let Some(err) = list_error.or(state.error.as_ref())
        {
            let (msg, show_restart) = match err {
                FetchError::UnsupportedDaemon
                    if list_error.is_some() && state.selected_command.is_some() =>
                {
                    (
                        tr_for(loc, Msg::ToolCallsUpgradeForCommandFilter).to_owned(),
                        true,
                    )
                }
                FetchError::UnsupportedDaemon => (daemon_unsupported_notice(loc).to_owned(), true),
                FetchError::Transport(e) => (
                    fmt_for(loc, Msg::ToolCallsQueryFailed, &[("err", e)]),
                    false,
                ),
            };
            page = page.child(
                row()
                    .flex_none()
                    .px(px(pad_x))
                    .py(px(6.))
                    .gap(px(8.))
                    .bg(rgb(SURFACE_DIM))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(txt(msg, 11.5, AMBER).flex_1().min_w_0().whitespace_normal())
                    .when(!show_restart, |r| {
                        r.child(button(
                            "tc-log-retry",
                            tr_for(loc, Msg::CommonRetry),
                            false,
                            c,
                            |b, _, _| b.tool_calls.global.force_refresh = true,
                        ))
                    })
                    .when(show_restart, |r| {
                        r.child(button(
                            "tc-restart-collector",
                            tr_for(loc, Msg::CommonRestartCollector),
                            true,
                            c,
                            |b, _, c| b.restart_collector(c),
                        ))
                    }),
            );
        }

        // Only simplify a confirmed, unfiltered, all-time empty database.
        if state.window == TimeWindow::All
            && !state.has_active_filters(&search_val)
            && state.error.is_none()
            && list_error.is_none()
            && self.status.is_none()
            && state.stats_task.is_none()
            && state
                .stats
                .as_ref()
                .is_some_and(|s| s.summary.total_calls == 0)
            && state.list.items.is_empty()
            && state.list.task.is_none()
            && !showing_commands
            && !state.source_picker_open
        {
            return page.child(
                col()
                    .mt(px(44.))
                    .gap(px(12.))
                    .items_center()
                    .child(icon_badge("wrench", MUTED, 42., 22.))
                    .child(title(tr(Msg::ToolCallsNoCallsYet)))
                    .child(txt(tr(Msg::MonitorOpenTerminalOrChrome), 12., SUB))
                    .child(button(
                        "tool-calls-connections",
                        tr(Msg::MonitorViewConnections),
                        true,
                        c,
                        |b, _, _| b.open_settings(SettingsSection::Connections),
                    )),
            );
        }

        if !showing_commands && !command_log {
            page = page.child(self.tool_calls_kpi_strip(pad_x, narrow_pane, loc));
        }

        // 3. Main panes according to effective_layout
        match effective_layout {
            LayoutMode::Split => {
                let stats_h = ((viewport_height - 142.) * 0.40).clamp(210., 300.);
                page = page
                    .child(
                        self.tool_calls_stats_pane(pad_x, narrow_pane, false, loc, c)
                            .flex_none()
                            .h(px(stats_h))
                            .border_b_1()
                            .border_color(rgb(LINE)),
                    )
                    .child(
                        self.tool_calls_log_pane(pad_x, narrow_pane, &search_val, loc, c)
                            .flex_1()
                            .min_h_0(),
                    );
            }
            LayoutMode::Stats => {
                page = page.child(
                    self.tool_calls_stats_pane(pad_x, narrow_pane, true, loc, c)
                        .flex_1()
                        .min_h_0(),
                );
            }
            LayoutMode::Log => {
                page = page.child(
                    self.tool_calls_log_pane(pad_x, narrow_pane, &search_val, loc, c)
                        .flex_1()
                        .min_h_0(),
                );
            }
        }

        page
    }

    fn tool_calls_kpi_strip(&self, pad_x: f32, compact: bool, loc: Locale) -> Div {
        let summary = self
            .tool_calls
            .global
            .stats
            .as_ref()
            .map(|r| &r.summary)
            .cloned()
            .unwrap_or_default();
        let error_text = format_error_rate(
            summary.error_rate_pct,
            summary.failed_count,
            summary.outcome_known_count,
        );
        let error_color = if summary.failed_count > 0 {
            RED_SOFT
        } else if summary.outcome_known_count > 0 {
            SUB
        } else {
            MUTED
        };
        let avg_text = format_duration_ms(summary.avg_duration_ms);
        let p95_text = format_duration_ms(summary.p95_duration_ms);
        let timed_tip = timed_coverage_tooltip(summary.timed_count, summary.total_calls, loc);
        let outcome_tip =
            outcome_coverage_tooltip(summary.outcome_known_count, summary.total_calls, loc);

        let kpi = |label: &'static str, value: String, value_color: u32| {
            row()
                .flex_none()
                .gap(px(5.))
                .child(txt(label, 11., MUTED))
                .child(mono(value, 12., value_color).font_weight(FontWeight::SEMIBOLD))
        };
        let sep = || {
            div()
                .w(px(1.))
                .h(px(14.))
                .flex_none()
                .bg(rgb(BORDER_SUBTLE))
        };

        let mut strip = row()
            .h(px(34.))
            .flex_none()
            .px(px(pad_x))
            .gap(px(if compact { 8. } else { 12. }))
            .bg(rgb(SURFACE))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(kpi(
                tr_for(loc, Msg::ToolCallsTotalCalls),
                exact_tokens(summary.total_calls),
                TEXT,
            ))
            .child(sep())
            .child(kpi(
                tr_for(loc, Msg::ToolCallsUniqueTools),
                exact_tokens(summary.unique_tools),
                TEXT_SOFT,
            ))
            .child(sep())
            .child(kpi(
                tr_for(loc, Msg::CommonSessions),
                exact_tokens(summary.session_count),
                TEXT_SOFT,
            ))
            .child(sep())
            .child(
                kpi(
                    tr_for(loc, Msg::ToolCallsErrorRate),
                    error_text,
                    error_color,
                )
                .id("tc-kpi-error")
                .tooltip(tip(outcome_tip)),
            )
            .child(sep())
            .child(
                row()
                    .id("tc-kpi-latency")
                    .tooltip(tip(timed_tip))
                    .flex_none()
                    .gap(px(6.))
                    .child(txt(tr_for(loc, Msg::ToolCallsAvg), 11., MUTED))
                    .child(mono(avg_text, 12., TEXT_SOFT).font_weight(FontWeight::SEMIBOLD))
                    .child(txt("·", 11., DIM))
                    .child(txt("P95", 11., MUTED))
                    .child(mono(p95_text, 12., TEXT_SOFT).font_weight(FontWeight::SEMIBOLD)),
            );

        if !compact && let Some(cpm) = summary.calls_per_minute {
            strip = strip.child(sep()).child(kpi(
                tr_for(loc, Msg::ToolCallsCallsPerMin),
                format!("{cpm:.1}"),
                ACCENT,
            ));
        }

        strip
    }

    fn active_filter_pills(
        &self,
        prefix: &'static str,
        loc: Locale,
        c: &Context<Self>,
    ) -> Vec<Control> {
        let mut pills = Vec::new();
        if let Some(tool) = &self.tool_calls.global.selected_tool {
            let label = format!("{}: {tool} ✕", tr_for(loc, Msg::CommonTool));
            pills.push(
                button(
                    format!("tc-{prefix}-pill-tool"),
                    label,
                    true,
                    c,
                    |b, _, _| {
                        b.tool_calls.global.selected_tool = None;
                    },
                )
                .h(px(22.))
                .px(px(7.))
                .text_size(px(11.)),
            );
        }
        if let Some(canon) = &self.tool_calls.global.selected_canonical {
            let label = format!("{}: {canon} ✕", tr_for(loc, Msg::ToolCallsGroup));
            pills.push(
                button(
                    format!("tc-{prefix}-pill-canonical"),
                    label,
                    true,
                    c,
                    |b, _, _| {
                        b.tool_calls.global.selected_canonical = None;
                    },
                )
                .h(px(22.))
                .px(px(7.))
                .text_size(px(11.)),
            );
        }
        if let Some(src) = &self.tool_calls.global.selected_source_cross {
            let label = format!(
                "{}: {} ✕",
                tr_for(loc, Msg::CommonSource),
                display_service_name(src)
            );
            pills.push(
                button(
                    format!("tc-{prefix}-pill-source"),
                    label,
                    true,
                    c,
                    |b, _, _| {
                        b.tool_calls.global.selected_source_cross = None;
                    },
                )
                .h(px(22.))
                .px(px(7.))
                .text_size(px(11.)),
            );
        }
        if let Some(model) = &self.tool_calls.global.selected_model {
            let label = format!("{}: {model} ✕", tr_for(loc, Msg::CommonModel));
            pills.push(
                button(
                    format!("tc-{prefix}-pill-model"),
                    label,
                    true,
                    c,
                    |b, _, _| {
                        b.tool_calls.global.selected_model = None;
                    },
                )
                .h(px(22.))
                .px(px(7.))
                .text_size(px(11.)),
            );
        }
        if let Some((_, sess_label)) = &self.tool_calls.global.session_filter {
            let label = format!("{}: {sess_label} ✕", tr_for(loc, Msg::CommonSession));
            pills.push(
                button(
                    format!("tc-{prefix}-pill-session"),
                    label,
                    true,
                    c,
                    |b, _, _| {
                        b.tool_calls.global.session_filter = None;
                    },
                )
                .h(px(22.))
                .px(px(7.))
                .text_size(px(11.)),
            );
        }
        pills
    }

    fn tool_calls_stats_pane(
        &self,
        pad_x: f32,
        compact: bool,
        switch_to_log_on_click: bool,
        loc: Locale,
        c: &Context<Self>,
    ) -> Div {
        let stats = self.tool_calls.global.stats.as_ref();
        let tool_count = stats.map(|s| s.by_tool.len()).unwrap_or(0);
        let source_count = stats.map(|s| s.by_source.len()).unwrap_or(0);
        let model_count = stats.map(|s| s.by_model.len()).unwrap_or(0);

        // Stats tab bar (30px)
        let mut tab_bar = row()
            .h(px(30.))
            .flex_none()
            .px(px(pad_x))
            .gap(px(5.))
            .bg(rgb(SURFACE_DIM))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE));
        for tab in StatsTab::ALL {
            let count = match tab {
                StatsTab::Tool => Some(tool_count),
                StatsTab::Command => None,
                StatsTab::Source => Some(source_count),
                StatsTab::Model => Some(model_count),
            };
            let active = self.tool_calls.global.stats_tab == tab;
            let name = tab.label_for(loc);
            let label = count.map_or_else(|| name.to_owned(), |count| format!("{name} ({count})"));
            tab_bar = tab_bar.child(
                button(tab.id(), label, active, c, move |b, _, _| {
                    b.tool_calls.global.stats_tab = tab;
                })
                .aria_selected(active)
                .h(px(22.))
                .px(px(8.))
                .text_size(px(11.5)),
            );
        }
        tab_bar = tab_bar.child(div().flex_1());
        if switch_to_log_on_click {
            for pill in self.active_filter_pills("stats", loc, c) {
                tab_bar = tab_bar.child(pill);
            }
        }

        if self.tool_calls.global.stats_tab == StatsTab::Command {
            return col()
                .min_w_0()
                .child(tab_bar)
                .child(self.command_stats_pane(pad_x, loc, c));
        }

        let Some(stats) = stats else {
            let msg = if self.tool_calls.global.stats_task.is_some() {
                tr_for(loc, Msg::ToolCallsLoadingStats)
            } else {
                tr_for(loc, Msg::ToolCallsNoCallsYet)
            };
            return col().min_w_0().child(tab_bar).child(tool_calls_scroll(
                "tool-calls-stats-scroll",
                div().px(px(pad_x)).py(px(12.)).child(txt(msg, 12., MUTED)),
            ));
        };

        let (header, rows) = match self.tool_calls.global.stats_tab {
            StatsTab::Tool => self.stats_by_tool_table(
                &stats.by_tool,
                pad_x,
                compact,
                switch_to_log_on_click,
                loc,
                c,
            ),
            StatsTab::Command => unreachable!("handled by the command statistics pane"),
            StatsTab::Source => self.stats_by_source_table(
                &stats.by_source,
                pad_x,
                compact,
                switch_to_log_on_click,
                loc,
                c,
            ),
            StatsTab::Model => self.stats_by_model_table(
                &stats.by_model,
                pad_x,
                compact,
                switch_to_log_on_click,
                loc,
                c,
            ),
        };

        col().min_w_0().child(tab_bar).child(header).child(
            tool_calls_scroll("tool-calls-stats-scroll", rows).track_scroll(
                &self.tool_calls.global.stats_scroll[self.tool_calls.global.stats_tab as usize],
            ),
        )
    }

    fn stats_by_tool_table(
        &self,
        rows: &[ToolBreakdownRow],
        pad_x: f32,
        compact: bool,
        switch_to_log: bool,
        loc: Locale,
        c: &Context<Self>,
    ) -> (Div, Div) {
        let header = table_heading()
            .px(px(pad_x))
            .gap(px(8.))
            .child(
                txt(tr_for(loc, Msg::ToolCallsToolCol), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(if compact { 140. } else { 190. }))
                    .flex_none(),
            )
            .child(
                txt(tr_for(loc, Msg::ToolCallsCalls), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(64.))
                    .flex_none()
                    .truncate()
                    .id("tc-hdr-tool-calls")
                    .debug_selector(|| "tc-hdr-tool-calls".into())
                    .tooltip(tip(tr_for(loc, Msg::ToolCallsCalls))),
            )
            .child(
                txt(tr_for(loc, Msg::ToolCallsShare), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_1()
                    .min_w(px(90.))
                    .truncate(),
            )
            .when(!compact, |h| {
                h.child(
                    txt(tr_for(loc, Msg::CommonSessions), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(64.))
                        .flex_none()
                        .truncate()
                        .id("tc-hdr-tool-sessions")
                        .debug_selector(|| "tc-hdr-tool-sessions".into())
                        .tooltip(tip(tr_for(loc, Msg::CommonSessions))),
                )
            })
            .child(
                txt(tr_for(loc, Msg::ToolCallsAvg), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(60.))
                    .flex_none()
                    .truncate(),
            )
            .child(
                txt("P95", 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(60.))
                    .flex_none(),
            )
            .when(!compact, |h| {
                h.child(
                    txt(tr_for(loc, Msg::ToolCallsTotalTime), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(68.))
                        .flex_none()
                        .truncate()
                        .id("tc-hdr-tool-total")
                        .debug_selector(|| "tc-hdr-tool-total".into())
                        .tooltip(tip(tr_for(loc, Msg::ToolCallsTotalTime))),
                )
            })
            .child(
                txt(tr_for(loc, Msg::ToolCallsErrors), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(56.))
                    .flex_none()
                    .truncate()
                    .id("tc-hdr-tool-errors")
                    .debug_selector(|| "tc-hdr-tool-errors".into())
                    .tooltip(tip(tr_for(loc, Msg::ToolCallsErrors))),
            )
            .when(!compact, |h| {
                h.child(
                    txt(tr_for(loc, Msg::ToolCallsLastUsed), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(74.))
                        .flex_none()
                        .truncate()
                        .id("tc-hdr-tool-last-used")
                        .debug_selector(|| "tc-hdr-tool-last-used".into())
                        .tooltip(tip(tr_for(loc, Msg::ToolCallsLastUsed))),
                )
            });

        if rows.is_empty() {
            return (
                header,
                col().w_full().px(px(pad_x)).py(px(12.)).child(txt(
                    tr_for(loc, Msg::ToolCallsNoToolStats),
                    12.,
                    MUTED,
                )),
            );
        }

        let canonical_mode = self.tool_calls.global.group_by_canonical;
        let body = col().w_full().child(virtual_rows::rows(
            c,
            0..rows.len(),
            |i| i as f32 * 30.,
            move |b, range, c| {
                let mut body = col().w_full();
                let Some(stats) = &b.tool_calls.global.stats else {
                    return body;
                };
                for idx in range {
                    let item = &stats.by_tool[idx];
                    let selected = if canonical_mode {
                        b.tool_calls.global.selected_canonical.as_deref()
                            == Some(item.canonical_name.as_str())
                    } else {
                        b.tool_calls.global.selected_tool.as_deref() == Some(item.name.as_str())
                    };
                    let cat_color = category_color(item.category);
                    let bar_ratio = (item.share_pct as f32 / 100.0).clamp(0.02, 1.0);
                    let name_for_click = item.name.clone();
                    let canonical_for_click = item.canonical_name.clone();
                    let aria = format!(
                        "{} · {} ({:.1}%)",
                        item.name,
                        exact_tokens(item.call_count),
                        item.share_pct
                    );
                    let name_cell = row()
                        .w(px(if compact { 140. } else { 190. }))
                        .flex_none()
                        .gap(px(5.))
                        .child(
                            txt(if selected { "▸" } else { " " }, 11., ACCENT)
                                .w(px(8.))
                                .flex_none(),
                        )
                        .child(dot(cat_color))
                        .child(
                            mono(item.name.clone(), 12., if selected { ACCENT } else { TEXT })
                                .font_weight(FontWeight::SEMIBOLD)
                                .flex_1()
                                .min_w_0()
                                .truncate(),
                        )
                        .when(canonical_mode && item.raw_aliases.len() > 1, |r| {
                            r.child(
                                mono(format!("+{}", item.raw_aliases.len()), 10., MUTED)
                                    .id(format!("tc-tool-aliases-{idx}"))
                                    .tooltip(tip(item.raw_aliases.join(", "))),
                            )
                        });

                    let share_cell = row()
                        .flex_1()
                        .min_w(px(90.))
                        .gap(px(6.))
                        .child(
                            mono(format!("{:>4.1}%", item.share_pct), 11., SUB)
                                .w(px(40.))
                                .flex_none(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .h(px(6.))
                                .rounded(px(3.))
                                .bg(rgb(TRACK))
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .rounded(px(3.))
                                        .w(relative(bar_ratio))
                                        .bg(rgb(cat_color)),
                                ),
                        );

                    let last_used = item
                        .last_used_at
                        .filter(|&ts| ts > 0)
                        .map(clock)
                        .unwrap_or_else(|| "—".into());

                    let row_el = raw_control(
                        format!("tc-stat-tool-{idx}"),
                        aria,
                        selected,
                        c,
                        move |b, _, _| {
                            b.tool_calls.global.click_tool_row(
                                &name_for_click,
                                &canonical_for_click,
                                switch_to_log,
                            );
                        },
                    )
                    .aria_selected(selected)
                    .w_full()
                    .h(px(30.))
                    .px(px(pad_x))
                    .gap(px(8.))
                    .rounded_none()
                    .border_0()
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .bg(rgb(if selected {
                        SELECTED
                    } else if idx % 2 == 1 {
                        SURFACE_DIM
                    } else {
                        BG
                    }))
                    .hover(move |s| {
                        s.bg(if selected {
                            tint(ACCENT, 0.22)
                        } else {
                            rgb(HOVER)
                        })
                    })
                    .child(name_cell)
                    .child(
                        mono(exact_tokens(item.call_count), 11.5, TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .w(px(64.))
                            .flex_none(),
                    )
                    .child(share_cell)
                    .when(!compact, |r| {
                        r.child(
                            mono(item.session_count.to_string(), 11., SUB)
                                .w(px(64.))
                                .flex_none(),
                        )
                    })
                    .child(
                        mono(format_duration_ms(item.avg_duration_ms), 11., SUB)
                            .w(px(60.))
                            .flex_none(),
                    )
                    .child(
                        mono(format_duration_ms(item.p95_duration_ms), 11., SUB)
                            .w(px(60.))
                            .flex_none(),
                    )
                    .when(!compact, |r| {
                        r.child(
                            mono(format_duration_ms(item.total_duration_ms), 11., MUTED)
                                .w(px(68.))
                                .flex_none(),
                        )
                    })
                    .child(
                        mono(
                            item.error_count.to_string(),
                            11.,
                            if item.error_count > 0 { RED_SOFT } else { DIM },
                        )
                        .font_weight(if item.error_count > 0 {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .w(px(56.))
                        .flex_none(),
                    )
                    .when(!compact, |r| {
                        r.child(mono(last_used, 10.5, MUTED).w(px(74.)).flex_none())
                    });

                    body = body.child(row_el);
                }
                body
            },
        ));
        (header, body)
    }

    fn stats_by_source_table(
        &self,
        rows: &[SourceToolRow],
        pad_x: f32,
        compact: bool,
        switch_to_log: bool,
        loc: Locale,
        c: &Context<Self>,
    ) -> (Div, Div) {
        let header = table_heading()
            .px(px(pad_x))
            .gap(px(8.))
            .child(
                txt(tr_for(loc, Msg::CommonSource), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(if compact { 145. } else { 190. }))
                    .flex_none(),
            )
            .child(
                txt(tr_for(loc, Msg::ToolCallsCalls), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(66.))
                    .flex_none()
                    .truncate()
                    .id("tc-hdr-src-calls")
                    .tooltip(tip(tr_for(loc, Msg::ToolCallsCalls))),
            )
            .child(
                txt(tr_for(loc, Msg::ToolCallsUniqueToolsCol), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(68.))
                    .flex_none()
                    .truncate()
                    .id("tc-hdr-src-tools")
                    .tooltip(tip(tr_for(loc, Msg::ToolCallsUniqueToolsCol))),
            )
            .child(
                txt(tr_for(loc, Msg::CommonSessions), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(66.))
                    .flex_none()
                    .truncate()
                    .id("tc-hdr-src-sessions")
                    .tooltip(tip(tr_for(loc, Msg::CommonSessions))),
            )
            .child(
                txt(tr_for(loc, Msg::ToolCallsErrors), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(58.))
                    .flex_none()
                    .truncate()
                    .id("tc-hdr-src-errors")
                    .tooltip(tip(tr_for(loc, Msg::ToolCallsErrors))),
            )
            .child(
                txt(tr_for(loc, Msg::ToolCallsTopTools), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_1()
                    .min_w(px(120.)),
            );

        if rows.is_empty() {
            return (
                header,
                col().w_full().px(px(pad_x)).py(px(12.)).child(txt(
                    tr_for(loc, Msg::ToolCallsNoSourceStats),
                    12.,
                    MUTED,
                )),
            );
        }

        let body = col().w_full().child(virtual_rows::rows(
            c,
            0..rows.len(),
            |i| i as f32 * 30.,
            move |b, range, c| {
                let mut body = col().w_full();
                let Some(stats) = &b.tool_calls.global.stats else {
                    return body;
                };
                for idx in range {
                    let item = &stats.by_source[idx];
                    let selected = b.tool_calls.global.selected_source_cross.as_deref()
                        == Some(item.source.as_str());
                    let src_click = item.source.clone();
                    let label = display_service_name(&item.source).into_owned();
                    let top_text = item
                        .top_tools
                        .iter()
                        .take(4)
                        .map(|(tool, count)| format!("{tool} ({count})"))
                        .collect::<Vec<_>>()
                        .join(" · ");

                    let row_el = raw_control(
                        format!("tc-stat-source-{idx}"),
                        format!("{label} · {}", exact_tokens(item.call_count)),
                        selected,
                        c,
                        move |b, _, _| {
                            b.tool_calls
                                .global
                                .click_source_row(&src_click, switch_to_log);
                        },
                    )
                    .aria_selected(selected)
                    .w_full()
                    .h(px(30.))
                    .px(px(pad_x))
                    .gap(px(8.))
                    .rounded_none()
                    .border_0()
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .bg(rgb(if selected {
                        SELECTED
                    } else if idx % 2 == 1 {
                        SURFACE_DIM
                    } else {
                        BG
                    }))
                    .hover(move |s| {
                        s.bg(if selected {
                            tint(ACCENT, 0.22)
                        } else {
                            rgb(HOVER)
                        })
                    })
                    .child(
                        row()
                            .w(px(if compact { 145. } else { 190. }))
                            .flex_none()
                            .gap(px(5.))
                            .child(
                                txt(if selected { "▸" } else { " " }, 11., ACCENT)
                                    .w(px(8.))
                                    .flex_none(),
                            )
                            .children(provider_icon::source_icon_opt(&item.source, 13.))
                            .child(
                                txt(label, 12., if selected { ACCENT } else { TEXT })
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .flex_1()
                                    .min_w_0()
                                    .truncate(),
                            ),
                    )
                    .child(
                        mono(exact_tokens(item.call_count), 11.5, TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .w(px(66.))
                            .flex_none(),
                    )
                    .child(
                        mono(item.unique_tools.to_string(), 11., SUB)
                            .w(px(68.))
                            .flex_none(),
                    )
                    .child(
                        mono(item.session_count.to_string(), 11., SUB)
                            .w(px(66.))
                            .flex_none(),
                    )
                    .child(
                        mono(
                            item.error_count.to_string(),
                            11.,
                            if item.error_count > 0 { RED_SOFT } else { DIM },
                        )
                        .w(px(58.))
                        .flex_none(),
                    )
                    .child(mono(top_text, 11., SUB).flex_1().min_w(px(120.)).truncate());

                    body = body.child(row_el);
                }
                body
            },
        ));
        (header, body)
    }

    fn stats_by_model_table(
        &self,
        rows: &[ModelToolRow],
        pad_x: f32,
        compact: bool,
        switch_to_log: bool,
        loc: Locale,
        c: &Context<Self>,
    ) -> (Div, Div) {
        let header = table_heading()
            .px(px(pad_x))
            .gap(px(8.))
            .child(
                txt(tr_for(loc, Msg::CommonModel), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(if compact { 145. } else { 200. }))
                    .flex_none(),
            )
            .when(!compact, |h| {
                h.child(
                    txt(tr_for(loc, Msg::CommonSource), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(130.))
                        .flex_none(),
                )
            })
            .child(
                txt(tr_for(loc, Msg::ToolCallsCalls), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(66.))
                    .flex_none()
                    .truncate()
                    .id("tc-hdr-model-calls")
                    .tooltip(tip(tr_for(loc, Msg::ToolCallsCalls))),
            )
            .child(
                txt(tr_for(loc, Msg::ToolCallsUniqueToolsCol), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(68.))
                    .flex_none()
                    .truncate()
                    .id("tc-hdr-model-tools")
                    .tooltip(tip(tr_for(loc, Msg::ToolCallsUniqueToolsCol))),
            )
            .child(
                txt(tr_for(loc, Msg::ToolCallsErrors), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(58.))
                    .flex_none()
                    .truncate()
                    .id("tc-hdr-model-errors")
                    .tooltip(tip(tr_for(loc, Msg::ToolCallsErrors))),
            )
            .child(
                txt(tr_for(loc, Msg::ToolCallsTopTools), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .flex_1()
                    .min_w(px(120.)),
            );

        if rows.is_empty() {
            return (
                header,
                col().w_full().px(px(pad_x)).py(px(12.)).child(txt(
                    tr_for(loc, Msg::ToolCallsNoModelStats),
                    12.,
                    MUTED,
                )),
            );
        }

        let body = col().w_full().child(virtual_rows::rows(
            c,
            0..rows.len(),
            |i| i as f32 * 30.,
            move |b, range, c| {
                let mut body = col().w_full();
                let Some(stats) = &b.tool_calls.global.stats else {
                    return body;
                };
                for idx in range {
                    let item = &stats.by_model[idx];
                    let selected =
                        b.tool_calls.global.selected_model.as_deref() == Some(item.model.as_str());
                    let model_click = item.model.clone();
                    let top_text = item
                        .top_tools
                        .iter()
                        .take(4)
                        .map(|(tool, count)| format!("{tool} ({count})"))
                        .collect::<Vec<_>>()
                        .join(" · ");

                    let row_el = raw_control(
                        format!("tc-stat-model-{idx}"),
                        format!("{} · {}", item.model, exact_tokens(item.call_count)),
                        selected,
                        c,
                        move |b, _, _| {
                            b.tool_calls
                                .global
                                .click_model_row(&model_click, switch_to_log);
                        },
                    )
                    .aria_selected(selected)
                    .w_full()
                    .h(px(30.))
                    .px(px(pad_x))
                    .gap(px(8.))
                    .rounded_none()
                    .border_0()
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .bg(rgb(if selected {
                        SELECTED
                    } else if idx % 2 == 1 {
                        SURFACE_DIM
                    } else {
                        BG
                    }))
                    .hover(move |s| {
                        s.bg(if selected {
                            tint(ACCENT, 0.22)
                        } else {
                            rgb(HOVER)
                        })
                    })
                    .child(
                        row()
                            .w(px(if compact { 145. } else { 200. }))
                            .flex_none()
                            .gap(px(5.))
                            .child(
                                txt(if selected { "▸" } else { " " }, 11., ACCENT)
                                    .w(px(8.))
                                    .flex_none(),
                            )
                            .child(
                                mono(
                                    item.model.clone(),
                                    11.5,
                                    if selected { ACCENT } else { TEXT },
                                )
                                .font_weight(FontWeight::SEMIBOLD)
                                .flex_1()
                                .min_w_0()
                                .truncate(),
                            ),
                    )
                    .when(!compact, |r| {
                        r.child(
                            txt(display_service_name(&item.source).into_owned(), 11.5, SUB)
                                .w(px(130.))
                                .flex_none()
                                .truncate(),
                        )
                    })
                    .child(
                        mono(exact_tokens(item.call_count), 11.5, TEXT)
                            .font_weight(FontWeight::SEMIBOLD)
                            .w(px(66.))
                            .flex_none(),
                    )
                    .child(
                        mono(item.unique_tools.to_string(), 11., SUB)
                            .w(px(68.))
                            .flex_none(),
                    )
                    .child(
                        mono(
                            item.error_count.to_string(),
                            11.,
                            if item.error_count > 0 { RED_SOFT } else { DIM },
                        )
                        .w(px(58.))
                        .flex_none(),
                    )
                    .child(mono(top_text, 11., SUB).flex_1().min_w(px(120.)).truncate());

                    body = body.child(row_el);
                }
                body
            },
        ));
        (header, body)
    }

    fn tool_calls_log_pane(
        &self,
        pad_x: f32,
        compact: bool,
        search_val: &str,
        loc: Locale,
        c: &Context<Self>,
    ) -> Div {
        let state = &self.tool_calls.global;
        let list = &state.list;
        let has_filters = state.has_active_filters(search_val);
        let count = exact_tokens(list.total as u64);
        let log_title = fmt_for(
            loc,
            if has_filters || state.window != TimeWindow::All {
                Msg::ToolCallsLogTitleFiltered
            } else {
                Msg::ToolCallsLogTitleAll
            },
            &[("count", &count)],
        );

        // Dense 32px log toolbar
        let mut toolbar = row()
            .min_h(px(32.))
            .flex_none()
            .flex_wrap()
            .px(px(pad_x))
            .py(px(4.))
            .gap(px(5.))
            .bg(rgb(SURFACE_DIM))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(txt(log_title, 12., TEXT).font_weight(FontWeight::SEMIBOLD));

        for pill in self.active_filter_pills("log", loc, c) {
            toolbar = toolbar.child(pill);
        }
        if let Some(command) = &self.tool_calls.global.selected_command {
            let label = tr_for(loc, Msg::ToolCallsCommand);
            let name = &command.name;
            let period = if command.previous {
                tr_for(loc, Msg::ToolCallsPriorPeriodSuffix)
            } else {
                ""
            };
            toolbar = toolbar.child(
                button(
                    "tc-log-pill-command",
                    format!("{label}: {name}{period} ✕"),
                    true,
                    c,
                    |b, _, _| b.tool_calls.global.clear_command(),
                )
                .h(px(22.))
                .px(px(7.))
                .text_size(px(11.)),
            );
        }

        toolbar = toolbar.child(div().flex_1());

        if state.selected_command.is_some() {
            toolbar = toolbar
                .child(
                    button(
                        "tc-command-outcome",
                        tr(Msg::ToolCallsCommandFailures),
                        state.log_command_failures,
                        c,
                        |b, _, _| {
                            let g = &mut b.tool_calls.global;
                            g.log_command_failures = !g.log_command_failures;
                            g.list.drawer = None;
                        },
                    )
                    .aria_selected(state.log_command_failures)
                    .h(px(22.))
                    .px(px(7.))
                    .text_size(px(11.)),
                )
                .child(
                    div()
                        .w(px(1.))
                        .h(px(16.))
                        .mx(px(3.))
                        .bg(rgb(CONTROL_BORDER)),
                )
                .child(txt(tr(Msg::CommonStatus), 11., SUB));
        }
        for status_f in StatusFilter::ALL_GLOBAL {
            let active = self.tool_calls.global.status_filter == status_f;
            toolbar = toolbar.child(
                button(
                    format!("tc-log-status-{}", status_f.id_suffix()),
                    status_f.label_for(loc),
                    active,
                    c,
                    move |b, _, _| {
                        b.tool_calls.global.status_filter = status_f;
                        b.tool_calls.global.list.drawer = None;
                    },
                )
                .aria_selected(active)
                .h(px(22.))
                .px(px(7.))
                .text_size(px(11.)),
            );
        }

        let mut sort = row().flex_none().gap(px(2.));
        for (order, id, label) in [
            (
                SortOrder::NewestFirst,
                "tc-log-sort-newest",
                tr_for(loc, Msg::ToolCallsNewest),
            ),
            (
                SortOrder::OldestFirst,
                "tc-log-sort-oldest",
                tr_for(loc, Msg::ToolCallsOldest),
            ),
            (
                SortOrder::SlowestFirst,
                "tc-log-sort-slowest",
                tr_for(loc, Msg::ToolCallsSlowest),
            ),
        ] {
            let active = state.order == order;
            sort = sort.child(
                button(id, label, active, c, move |b, _, _| {
                    if b.tool_calls.global.order != order {
                        b.tool_calls.global.order = order;
                        b.tool_calls.global.list.drawer = None;
                    }
                })
                .aria_selected(active)
                .h(px(22.))
                .px(px(7.))
                .text_size(px(11.)),
            );
        }
        toolbar = toolbar.child(sort);
        if has_filters || state.command_failures_only || state.order != SortOrder::NewestFirst {
            toolbar = toolbar.child(
                button(
                    "tc-log-reset",
                    tr_for(loc, Msg::CommonReset),
                    false,
                    c,
                    |b, w, c| b.reset_global_tool_calls(w, c),
                )
                .aria_description(tr(Msg::ToolCallsResetScope))
                .tooltip(tip(tr(Msg::ToolCallsResetScope)))
                .h(px(22.))
                .px(px(7.))
                .text_size(px(11.)),
            );
        }

        if state.selected_command.is_some() {
            toolbar = toolbar.child(
                txt(tr(Msg::ToolCallsCommandOutcomeNote), 11.5, SUB)
                    .w_full()
                    .whitespace_normal(),
            );
        }

        let (column_gap, status_width, session_width, source_width, duration_width) = LogColumns {
            pad_x,
            compact,
            loc,
        }
        .widths();
        // Sticky table header (28px)
        let header = table_heading()
            .px(px(pad_x))
            .gap(px(column_gap))
            .child(
                txt(tr_for(loc, Msg::CommonTime), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(64.))
                    .flex_none(),
            )
            .child(
                txt(tr_for(loc, Msg::CommonStatus), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(status_width))
                    .flex_none(),
            )
            .child(
                txt(tr_for(loc, Msg::CommonTool), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(if compact { 116. } else { 144. }))
                    .flex_none(),
            )
            .when(self.show_tool_targets, |h| {
                h.child(
                    txt(tr_for(loc, Msg::ToolCallsTargetSummary), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_1()
                        .min_w(px(120.)),
                )
            })
            .when(!self.show_tool_targets, |h| h.child(div().flex_1()))
            .child(
                txt(tr_for(loc, Msg::CommonSession), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(session_width))
                    .flex_none(),
            )
            .when(!compact, |h| {
                h.child(
                    txt(tr_for(loc, Msg::CommonSource), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(source_width))
                        .flex_none(),
                )
            })
            .child(
                txt(tr_for(loc, Msg::ToolCallsDuration), 11., MUTED)
                    .font_weight(FontWeight::SEMIBOLD)
                    .w(px(duration_width))
                    .flex_none(),
            );

        if list.items.is_empty() {
            let empty_msg = if self.tool_calls.global.list.error.is_some() {
                tr_for(loc, Msg::ToolCallsLoadLogFailed)
            } else if self.tool_calls.global.list.task.is_some() {
                tr_for(loc, Msg::ToolCallsLoadingLog)
            } else if has_filters {
                tr_for(loc, Msg::ToolCallsNoMatchActiveFilters)
            } else {
                tr_for(loc, Msg::ToolCallsNoCallsYetPeriod)
            };
            return col()
                .min_w_0()
                .child(toolbar)
                .when(has_filters, |r| r.child(header))
                .child(tool_calls_scroll(
                    "tool-calls-log-scroll",
                    row()
                        .px(px(pad_x))
                        .py(px(14.))
                        .gap(px(8.))
                        .child(txt(empty_msg, 12., MUTED))
                        .when(has_filters, |r| {
                            r.child(button(
                                "tc-log-empty-reset",
                                tr_for(loc, Msg::CommonResetFilters),
                                false,
                                c,
                                |b, w, c| b.reset_global_tool_calls(w, c),
                            ))
                        }),
                ));
        }

        col().min_w_0().child(toolbar).child(header).child(
            tool_calls_scroll(
                "tool-calls-log-scroll",
                self.log_rows(Log::Global, pad_x, compact, loc, c),
            )
            .track_scroll(&list.scroll),
        )
    }

    fn global_log_row(
        &self,
        idx: usize,
        rec: &ToolCallRecord,
        expanded: bool,
        columns: LogColumns,
        c: &Context<Self>,
    ) -> Div {
        let LogColumns {
            pad_x,
            compact,
            loc,
        } = columns;
        let (column_gap, status_width, session_width, source_width, duration_width) =
            columns.widths();
        let cat_color = category_color(rec.category);
        let st_color = status_color(rec.status);
        let sess_label = record_session_label(&self.data, rec);
        let sess_source = rec.source.clone();
        let sess_id = rec.session_id.clone();
        let sess_name_for_click = sess_label.clone();
        let target = visible_target(rec, self.show_tool_targets);
        let row_aria = match target {
            Some(t_str) => format!(
                "{} · {} · {} · {}",
                rec.tool_name,
                t_str,
                sess_label,
                status_label_for(rec.status, loc)
            ),
            None => format!(
                "{} · {} · {}",
                rec.tool_name,
                sess_label,
                status_label_for(rec.status, loc)
            ),
        };

        let session_control = raw_control(
            format!("tc-log-session-{idx}"),
            format!("{} · {sess_label}", tr_for(loc, Msg::ToolCallsOpenSession)),
            false,
            c,
            move |b, _, c| {
                b.open_session_from_tool_call(
                    sess_source.clone(),
                    sess_id.clone(),
                    sess_name_for_click.clone(),
                    c,
                );
            },
        )
        .w(px(session_width))
        .flex_none()
        .overflow_hidden()
        .h(px(22.))
        .px(px(4.))
        .rounded(px(4.))
        .border_color(gpui::transparent_black())
        .bg(gpui::transparent_black())
        .hover(|s| s.bg(rgb(RAISED)))
        .tooltip(tip(sess_label.clone()))
        .child(
            txt(sess_label, 11.5, TEXT_SOFT)
                .flex_1()
                .min_w_0()
                .truncate()
                .text_ellipsis_middle(),
        );

        let row_el = raw_control(
            format!("tc-log-row-{idx}"),
            row_aria,
            expanded,
            c,
            move |b, _, _| b.toggle_call(Log::Global, idx),
        )
        .debug_selector(|| format!("tc-log-row-{idx}"))
        .aria_selected(expanded)
        .w_full()
        .h(px(32.))
        .px(px(pad_x))
        .gap(px(column_gap))
        .rounded_none()
        .border_0()
        .border_b_1()
        .border_color(rgb(BORDER_SUBTLE))
        .bg(rgb(if expanded {
            SELECTED
        } else if idx % 2 == 1 {
            SURFACE_DIM
        } else {
            BG
        }))
        .hover(move |s| {
            s.bg(if expanded {
                tint(ACCENT, 0.22)
            } else {
                rgb(HOVER)
            })
        })
        .child(mono(record_clock(rec), 11., MUTED).w(px(64.)).flex_none())
        .child(
            row()
                .w(px(status_width))
                .flex_none()
                .overflow_hidden()
                .gap(px(5.))
                .child(dot(st_color))
                .child(
                    txt(status_label_for(rec.status, loc), 11., st_color)
                        .font_weight(FontWeight::MEDIUM)
                        .min_w_0()
                        .truncate(),
                ),
        )
        .child(
            mono(rec.tool_name.clone(), 11.5, cat_color)
                .font_weight(FontWeight::SEMIBOLD)
                .w(px(if compact { 116. } else { 144. }))
                .flex_none()
                .truncate(),
        )
        .when(self.show_tool_targets, |r| {
            r.child(
                mono(target.unwrap_or("—").to_owned(), 11., SUB)
                    .flex_1()
                    .min_w(px(120.))
                    .truncate(),
            )
        })
        .when(!self.show_tool_targets, |r| r.child(div().flex_1()))
        .child(div().w(px(session_width)).flex_none())
        .when(!compact, |r| {
            r.child(
                row()
                    .w(px(source_width))
                    .flex_none()
                    .overflow_hidden()
                    .gap(px(5.))
                    .children(provider_icon::source_icon_opt(&rec.source, 12.))
                    .child(
                        txt(display_service_name(&rec.source).into_owned(), 11., MUTED)
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    ),
            )
        })
        .child(
            mono(format_duration_ms(rec.duration_ms), 11., TEXT_SOFT)
                .w(px(duration_width))
                .flex_none(),
        );

        // Keep the session action separate from the row button in the accessibility tree.
        let session_right = pad_x
            + duration_width
            + column_gap
            + if compact {
                0.
            } else {
                source_width + column_gap
            };
        div()
            .w_full()
            .h(px(Log::Global.height()))
            .relative()
            .child(row_el)
            .child(
                div()
                    .absolute()
                    .top(px(4.5))
                    .right(px(session_right))
                    .child(session_control),
            )
    }

    pub(super) fn open_failed_calls(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.go(Page::ToolCalls);
        self.reset_global_tool_calls(w, c);
        let state = &mut self.tool_calls.global;
        state.window = TimeWindow::All;
        state.layout = LayoutMode::Log;
        state.status_filter = StatusFilter::Failed;
        state.force_refresh = true;
    }

    fn reset_global_tool_calls(&mut self, w: &mut Window, c: &mut Context<Self>) {
        self.tool_calls.global.reset_filters();
        self.tool_calls.global.order = SortOrder::NewestFirst;
        self.tool_calls_search
            .update(c, |input, c| input.set_value("", w, c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aitm::tool_calls::ToolCallOrigin;

    fn has_hangul(text: &str) -> bool {
        text.chars().any(|ch| {
            ('\u{AC00}'..='\u{D7A3}').contains(&ch)
                || ('\u{1100}'..='\u{11FF}').contains(&ch)
                || ('\u{3130}'..='\u{318F}').contains(&ch)
        })
    }

    fn make_record(uid: &str, tool: &str, target: Option<&str>) -> ToolCallRecord {
        let mut rec = ToolCallRecord::new("Codex", "sess-1", uid, tool, ToolCallOrigin::Demo)
            .expect("valid record");
        rec.target_summary = target.map(str::to_owned);
        rec.status = ToolCallStatus::Completed;
        rec.started_at = Some(1_750_000_000_000);
        rec.duration_ms = Some(125);
        rec
    }

    #[cfg(debug_assertions)]
    fn open_session_fixture(app: &mut TestAppContext) -> WindowHandle<Board> {
        app.update(gpui::init);
        app.open_window(size(px(820.), px(540.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut board = Board::new(w, c, &feed, &updater);
            let session = Session {
                source: "Codex".into(),
                id: "sess-1".into(),
                title: Some("Tool call scroll fixture".into()),
                ..Default::default()
            };
            let other = Session {
                id: "sess-2".into(),
                title: Some("Another session".into()),
                ..session.clone()
            };
            board.data = Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![session, other],
                ..Default::default()
            }));
            board.page = Page::Monitor;
            let key = ("Codex".into(), "sess-1".into());
            board.select(key);
            board.chat.activity = true;
            board.status = Some("Fixture collector is disconnected".into());
            board.tool_calls.session.list.items = (0..30)
                .map(|i| make_record(&format!("call-{i}"), "exec_command", Some("git status")))
                .collect();
            board
        })
    }

    #[cfg(debug_assertions)]
    fn draw(cx: &mut VisualTestContext) {
        cx.update(|w, c| w.draw(c).clear(c));
    }

    #[cfg(debug_assertions)]
    fn toggle_section(cx: &mut VisualTestContext, outer: &ScrollHandle) {
        let toggle = cx.debug_bounds("session-tool-calls-toggle").unwrap();
        // Leave room for the first virtual row below the fixed inspector tabs.
        if !outer.bounds().contains(&toggle.center())
            || outer.bounds().bottom() - toggle.bottom() < px(120.)
        {
            let offset = outer.offset().y + outer.bounds().center().y - toggle.center().y;
            outer.set_offset(point(px(0.), offset.clamp(-outer.max_offset().y, px(0.))));
            draw(cx);
        }
        let toggle = cx.debug_bounds("session-tool-calls-toggle").unwrap();
        assert!(outer.bounds().contains(&toggle.center()));
        cx.simulate_click(toggle.center(), Modifiers::default());
        draw(cx);
    }

    #[cfg(debug_assertions)]
    #[core::prelude::v1::test]
    fn session_tool_calls_disclosure_follows_the_open_detail() {
        let mut app = TestAppContext::single();
        let window = open_session_fixture(&mut app);
        let board = window.root(&mut app).unwrap();
        let outer = app.read(|c| board.read(c).inspector_scroll.clone());
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let list = "session-tool-calls-list";
        draw(&mut cx);
        assert!(cx.debug_bounds(list).is_none());
        let collapsed_scroll = outer.max_offset().y;
        toggle_section(&mut cx, &outer);
        assert!(cx.debug_bounds("session-tc-row-0").is_some());
        assert!(outer.max_offset().y > collapsed_scroll);

        // A revision refresh redraws this same detail with the choice intact.
        cx.update(|_, c| {
            board.update(c, |b, c| {
                b.tool_calls_revision = Some(1);
                b.tool_calls.on_collector_reconnected();
                c.notify();
            });
        });
        draw(&mut cx);
        assert!(cx.debug_bounds("session-tc-row-0").is_some());
        toggle_section(&mut cx, &outer);
        assert!(cx.debug_bounds(list).is_none());
        assert_eq!(outer.max_offset().y, collapsed_scroll);

        toggle_section(&mut cx, &outer);
        cx.update(|_, c| {
            board.update(c, |b, c| {
                b.select(("Codex".into(), "sess-2".into()));
                b.chat.activity = true;
                c.notify();
            });
        });
        draw(&mut cx);
        assert!(cx.debug_bounds(list).is_none());
        toggle_section(&mut cx, &outer);
        assert!(cx.debug_bounds(list).is_some());
        cx.update(|w, c| {
            board.update(c, |b, c| {
                b.close_detail(w, c);
                b.select(("Codex".into(), "sess-2".into()));
                b.chat.activity = true;
                c.notify();
            });
        });
        draw(&mut cx);
        assert!(cx.debug_bounds(list).is_none());
    }

    #[cfg(debug_assertions)]
    #[core::prelude::v1::test]
    fn session_tool_calls_scroll_without_moving_the_inspector() {
        let mut app = TestAppContext::single();
        let window = open_session_fixture(&mut app);
        let board = window.root(&mut app).unwrap();
        let outer = app.read(|c| board.read(c).inspector_scroll.clone());
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        draw(&mut cx);
        toggle_section(&mut cx, &outer);
        outer.set_offset(Point::default());
        draw(&mut cx);
        let list = cx.debug_bounds("session-tool-calls-list").unwrap();
        let show_list = outer.bounds().top() + px(80.) - list.top();
        assert!(show_list < px(-20.) && show_list > -outer.max_offset().y + px(20.));
        outer.set_offset(point(px(0.), show_list));
        draw(&mut cx);

        let first = cx.debug_bounds("session-tc-row-0").unwrap();
        cx.simulate_click(first.center(), Modifiers::default());
        draw(&mut cx);
        assert_eq!(
            app.read(|c| board
                .read(c)
                .tool_calls
                .session
                .list
                .drawer
                .as_ref()
                .map(|(_, call)| call.call_uid.clone())),
            Some("call-0".into())
        );

        let wheel = |cx: &mut VisualTestContext, position, delta, touch_phase| {
            cx.update(|w, c| {
                w.dispatch_event(
                    PlatformInput::Scroll(ScrollEvent {
                        position,
                        delta,
                        touch_phase,
                        ..Default::default()
                    }),
                    c,
                );
                w.draw(c).clear(c);
            });
        };
        let offsets = |cx: &mut VisualTestContext| {
            let list = cx.debug_bounds("session-tool-calls-list").unwrap();
            let rows = cx.debug_bounds("session-tool-call-rows").unwrap();
            (rows.top() - list.top(), outer.offset().y)
        };
        let (top, inspector) = offsets(&mut cx);
        assert_eq!(top, px(0.));
        wheel(
            &mut cx,
            first.center(),
            ScrollDelta::Lines(point(0., 1.)),
            TouchPhase::Moved,
        );
        assert_eq!(offsets(&mut cx), (top, inspector));

        // A notch over the expanded drawer scrolls its list in place.
        let position = point(first.center().x, first.bottom() + px(10.));
        wheel(
            &mut cx,
            position,
            ScrollDelta::Lines(point(0., -1.)),
            TouchPhase::Moved,
        );
        let (interior, outer_after) = offsets(&mut cx);
        assert!(interior < top, "the Tool Calls list must scroll down");
        assert_eq!(
            outer_after, inspector,
            "the inspector moved while scrolling Tool Calls"
        );

        // Precise trackpad deltas also stay in the list during and after a gesture.
        let precise = |dy| ScrollDelta::Pixels(point(px(0.), px(dy)));
        wheel(&mut cx, position, precise(8.), TouchPhase::Started);
        assert_eq!(offsets(&mut cx), (interior + px(8.), inspector));
        wheel(&mut cx, position, precise(4000.), TouchPhase::Moved);
        assert_eq!(offsets(&mut cx), (top, inspector));
        wheel(&mut cx, position, precise(64.), TouchPhase::Ended);
        assert_eq!(offsets(&mut cx), (top, inspector));

        wheel(&mut cx, position, precise(-4000.), TouchPhase::Started);
        let (bottom, outer_after) = offsets(&mut cx);
        assert!(bottom < interior, "the list must reach its bottom edge");
        assert_eq!(outer_after, inspector);
        wheel(&mut cx, position, precise(-64.), TouchPhase::Moved);
        assert_eq!(offsets(&mut cx), (bottom, inspector));

        // The inspector's gutter is outside the Tool Calls scroll region.
        let gutter = point(outer.bounds().left() + px(2.), position.y);
        wheel(&mut cx, gutter, precise(-12.), TouchPhase::Moved);
        assert_eq!(offsets(&mut cx), (bottom, inspector - px(12.)));

        for count in [1, 0] {
            cx.update(|_, c| {
                board.update(c, |b, c| {
                    b.tool_calls.session.list.items.truncate(count);
                    b.tool_calls.session.list.drawer = None;
                    c.notify();
                });
            });
            draw(&mut cx);
            let list = cx.debug_bounds("session-tool-calls-list").unwrap();
            let position = list.intersect(&outer.bounds()).center();
            assert!(list.contains(&position) && outer.bounds().contains(&position));
            let inspector = outer.offset().y;
            assert!(inspector < px(-20.), "the inspector can scroll back up");
            wheel(&mut cx, position, precise(12.), TouchPhase::Moved);
            assert_eq!(outer.offset().y, inspector, "list of length {count}");
            if count == 1 {
                assert_eq!(offsets(&mut cx), (top, inspector));
            }
            wheel(&mut cx, gutter, precise(12.), TouchPhase::Moved);
            assert_eq!(outer.offset().y, inspector + px(12.));
        }
    }

    #[core::prelude::v1::test]
    fn english_labels_contain_zero_hangul_and_korean_labels_are_localized() {
        let en_strings = vec![
            LayoutMode::Split.label_for(Locale::En).to_owned(),
            LayoutMode::Stats.label_for(Locale::En).to_owned(),
            LayoutMode::Log.label_for(Locale::En).to_owned(),
            StatsTab::Tool.label_for(Locale::En).to_owned(),
            StatsTab::Command.label_for(Locale::En).to_owned(),
            StatsTab::Source.label_for(Locale::En).to_owned(),
            StatsTab::Model.label_for(Locale::En).to_owned(),
            StatusFilter::All.label_for(Locale::En).to_owned(),
            StatusFilter::Running.label_for(Locale::En).to_owned(),
            StatusFilter::WaitingApproval
                .label_for(Locale::En)
                .to_owned(),
            StatusFilter::Failed.label_for(Locale::En).to_owned(),
            window_label_for(TimeWindow::Hour1, Locale::En).to_owned(),
            window_label_for(TimeWindow::Hours24, Locale::En).to_owned(),
            window_label_for(TimeWindow::Days7, Locale::En).to_owned(),
            window_label_for(TimeWindow::All, Locale::En).to_owned(),
            category_label_for(ToolCategory::Shell, Locale::En).to_owned(),
            category_label_for(ToolCategory::Read, Locale::En).to_owned(),
            category_label_for(ToolCategory::Edit, Locale::En).to_owned(),
            category_label_for(ToolCategory::Search, Locale::En).to_owned(),
            category_label_for(ToolCategory::Web, Locale::En).to_owned(),
            category_label_for(ToolCategory::Agent, Locale::En).to_owned(),
            category_label_for(ToolCategory::Mcp, Locale::En).to_owned(),
            category_label_for(ToolCategory::Other, Locale::En).to_owned(),
            status_label_for(ToolCallStatus::Running, Locale::En).to_owned(),
            status_label_for(ToolCallStatus::WaitingApproval, Locale::En).to_owned(),
            status_label_for(ToolCallStatus::Completed, Locale::En).to_owned(),
            status_label_for(ToolCallStatus::Failed, Locale::En).to_owned(),
            status_label_for(ToolCallStatus::Interrupted, Locale::En).to_owned(),
            status_label_for(ToolCallStatus::Unknown, Locale::En).to_owned(),
            load_more_label_for(25, Locale::En),
            daemon_unsupported_notice(Locale::En).to_owned(),
            timed_coverage_tooltip(40, 51, Locale::En),
            outcome_coverage_tooltip(50, 51, Locale::En),
            Page::ToolCalls.name_for(Locale::En).to_owned(),
        ];
        for s in &en_strings {
            assert!(!has_hangul(s), "unexpected Hangul in EN label: {s}");
            assert!(!s.trim().is_empty());
        }
        assert_eq!(Page::ToolCalls.name_for(Locale::Ko), "툴콜");
        assert_eq!(Page::ToolCalls.name_for(Locale::En), "Tool Calls");
        assert_eq!(
            load_more_label_for(12, Locale::Ko),
            "이전 툴콜 더 보기 (12개 남음)"
        );
        assert_eq!(
            load_more_label_for(12, Locale::En),
            "Load more (12 remaining)"
        );
    }

    #[core::prelude::v1::test]
    fn all_eight_locales_localize_tool_calls_labels_without_hangul() {
        for loc in Locale::ALL {
            let labels = [
                Page::ToolCalls.name_for(loc).to_owned(),
                load_more_label_for(12, loc),
                daemon_unsupported_notice(loc).to_owned(),
                timed_coverage_tooltip(40, 51, loc),
                outcome_coverage_tooltip(50, 51, loc),
                window_label_for(TimeWindow::All, loc).to_owned(),
                window_label_for(TimeWindow::Days7, loc).to_owned(),
                status_label_for(ToolCallStatus::Completed, loc).to_owned(),
                status_label_for(ToolCallStatus::Failed, loc).to_owned(),
            ];
            for text in &labels {
                assert!(
                    !text.trim().is_empty(),
                    "empty tool_calls label for {loc:?}"
                );
                if loc != Locale::Ko {
                    assert!(
                        !has_hangul(text),
                        "unexpected Hangul in tool_calls label for {loc:?}: {text}"
                    );
                }
            }
        }
    }

    #[cfg(debug_assertions)]
    #[core::prelude::v1::test]
    fn tool_calls_stats_headers_fit_without_overlap_across_all_eight_locales() {
        use aitm::tool_calls::{StatsResponse, ToolBreakdownRow, ToolCategory};

        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                for (vw, vh, compact) in [(1440., 900., false), (820., 540., true)] {
                    let mut app = TestAppContext::single();
                    app.update(gpui::init);
                    let window = app.open_window(size(px(vw), px(vh)), |w, c| {
                        let feed = c.new(|_| Feed::new());
                        let updater = c.new(|_| update::Updater::new());
                        let mut board = Board::new(w, c, &feed, &updater);
                        board.page = Page::ToolCalls;
                        board.tool_calls.global.layout = if compact {
                            LayoutMode::Stats
                        } else {
                            LayoutMode::Split
                        };
                        board.tool_calls.global.stats_tab = StatsTab::Tool;
                        board.tool_calls.global.stats = Some(StatsResponse {
                            by_tool: vec![ToolBreakdownRow {
                                name: "exec_command".into(),
                                canonical_name: "shell".into(),
                                category: ToolCategory::Shell,
                                call_count: 42,
                                share_pct: 100.0,
                                session_count: 3,
                                error_count: 1,
                                outcome_known_count: 42,
                                timed_count: 42,
                                avg_duration_ms: Some(120),
                                p95_duration_ms: Some(450),
                                total_duration_ms: Some(5040),
                                last_used_at: Some(1_750_000_000_000),
                                ..Default::default()
                            }],
                            ..Default::default()
                        });
                        board
                    });
                    let mut cx = VisualTestContext::from_window(window.into(), &app);
                    draw(&mut cx);

                    let ids: &[&str] = if compact {
                        &["tc-hdr-tool-calls", "tc-hdr-tool-errors"]
                    } else {
                        &[
                            "tc-hdr-tool-calls",
                            "tc-hdr-tool-sessions",
                            "tc-hdr-tool-total",
                            "tc-hdr-tool-errors",
                            "tc-hdr-tool-last-used",
                        ]
                    };
                    let mut prev_right: Option<gpui::Pixels> = None;
                    for id in ids {
                        let b = cx.debug_bounds(id).unwrap_or_else(|| {
                            panic!("missing {id} bounds for {loc:?} at {vw}x{vh}")
                        });
                        assert!(
                            b.size.width > px(0.) && b.size.height > px(0.),
                            "{id} collapsed for {loc:?} at {vw}x{vh}: {b:?}"
                        );
                        assert!(
                            b.left() >= px(0.) && b.right() <= px(vw + 0.5),
                            "{id} overflowed viewport {vw} for {loc:?}: {b:?}"
                        );
                        if let Some(pr) = prev_right {
                            assert!(
                                pr <= b.left() + px(0.5),
                                "{id} overlapped previous header for {loc:?} at {vw}x{vh}: prev_right={pr:?}, cur={b:?}"
                            );
                        }
                        prev_right = Some(b.right());
                    }
                }
            });
        }
    }

    #[core::prelude::v1::test]
    fn compact_vs_wide_layout_and_cross_filtering_behave_cleanly() {
        assert_eq!(LayoutMode::Split.effective(false), LayoutMode::Split);
        assert_eq!(LayoutMode::Split.effective(true), LayoutMode::Stats);
        assert_eq!(LayoutMode::Log.effective(true), LayoutMode::Log);

        let mut g = GlobalState::default();
        // Wide Split: clicking tool toggles filter while staying in Split mode.
        g.click_tool_row("Bash", "shell", false);
        assert_eq!(g.selected_tool.as_deref(), Some("Bash"));
        assert_eq!(g.layout, LayoutMode::Split);
        // Switching to canonical converts raw selection to canonical group.
        g.toggle_canonical();
        assert!(g.group_by_canonical);
        assert_eq!(g.selected_tool, None);
        assert_eq!(g.selected_canonical.as_deref(), Some("shell"));
        // Clicking again clears canonical selection.
        g.click_tool_row("shell", "shell", false);
        assert_eq!(g.selected_canonical, None);

        // Compact mode: clicking a tool row filters AND switches layout to Log.
        g.toggle_canonical(); // back to raw
        g.click_tool_row("exec_command", "shell", true);
        assert_eq!(g.selected_tool.as_deref(), Some("exec_command"));
        assert_eq!(g.layout, LayoutMode::Log);

        // Source & model cross-filters toggle cleanly and reset clears all.
        g.click_source_row("Codex", false);
        g.click_model_row("gpt-5.3-codex", false);
        assert!(g.has_active_filters(""));
        assert_eq!(g.effective_list_source(), Some("Codex"));
        g.reset_filters();
        assert!(!g.has_active_filters(""));
        assert_eq!(g.selected_tool, None);
        assert_eq!(g.selected_source_cross, None);
        assert_eq!(g.selected_model, None);
    }

    #[core::prelude::v1::test]
    fn command_outcome_period_and_call_status_are_independent_and_resettable() {
        let mut g = GlobalState {
            window: TimeWindow::Hour1,
            command_failures_only: true,
            status_filter: StatusFilter::Running,
            ..Default::default()
        };
        g.select_command("git diff", true);
        let scope = g.list_scope("exec");
        assert!(scope.command_failures && scope.command.unwrap().previous);
        assert_eq!(scope.status, None);
        for filter in StatusFilter::ALL_SESSION {
            g.status_filter = filter;
            assert_eq!(g.list_scope("exec").status, filter.as_status());
            assert!(g.list_scope("exec").command_failures);
        }
        assert!(g.back_from_command());
        assert_eq!(g.status_filter, StatusFilter::Running);
        assert!(!g.back_from_command());
        assert!(!g.list_scope("exec").command_failures);
        g.reset_filters();
        assert!(!g.has_active_filters("") && !g.command_failures_only);
        assert_eq!(g.window, TimeWindow::Hour1);
    }

    #[core::prelude::v1::test]
    fn source_picker_replaces_source_drilldown_and_preserves_status_filter() {
        let mut state = GlobalState {
            layout: LayoutMode::Stats,
            status_filter: StatusFilter::Failed,
            ..Default::default()
        };
        state.click_source_row("Codex", true);
        assert_eq!(state.layout, LayoutMode::Log);
        assert_eq!(state.list_scope("").source.as_deref(), Some("Codex"));

        state.source_picker_open = true;
        state.select_source_filter(Some("Claude Code".into()));
        assert!(!state.source_picker_open);
        assert_eq!(state.selected_source_cross, None);
        assert_eq!(state.list_scope("").source.as_deref(), Some("Claude Code"));
        assert_eq!(state.list_scope("").status, Some(ToolCallStatus::Failed));

        state.select_source_filter(None);
        assert_eq!(state.list_scope("").source, None);

        state.click_source_row("Codex", true);
        state.source_picker_open = true;
        state.select_source_filter(None);
        assert!(!state.source_picker_open);
        assert_eq!(state.selected_source_cross, None);
        assert_eq!(state.list_scope("").source, None);
        assert_eq!(state.list_scope("").status, Some(ToolCallStatus::Failed));
    }

    #[core::prelude::v1::test]
    fn session_jump_shows_provider_scoped_log_and_allows_broadening() {
        let native_id = "shared-session";
        for (source, other_source) in [("Codex", "Claude Code"), ("Claude Code", "Codex")] {
            for (layout, compact, expected_layout) in [
                (LayoutMode::Split, false, LayoutMode::Split),
                (LayoutMode::Stats, false, LayoutMode::Log),
                (LayoutMode::Split, true, LayoutMode::Log),
                (LayoutMode::Stats, true, LayoutMode::Log),
                (LayoutMode::Log, true, LayoutMode::Log),
            ] {
                let mut state = GlobalState {
                    layout,
                    source_filter: Some(other_source.into()),
                    ..Default::default()
                };
                let key = (source.into(), native_id.into());
                state.jump_to_session(key, source.into(), compact);
                assert_eq!(state.layout, expected_layout);
                assert_eq!(state.source_filter, None);
                assert_eq!(state.effective_stats_source(), Some(source));
                let scoped_list = state.list_scope("");
                let scoped_stats = state.stats_query("");
                assert_eq!(scoped_list.source.as_deref(), Some(source));
                assert_eq!(scoped_stats.source.as_deref(), Some(source));
                assert_eq!(scoped_list.session_id.as_deref(), Some(native_id));
                assert_eq!(scoped_stats.session_id.as_deref(), Some(native_id));

                state.session_filter = None;
                assert_eq!(state.list_scope("").source, None);
                assert_eq!(state.list_scope("").session_id, None);
                assert_eq!(state.stats_query("").source, None);
                assert_eq!(state.stats_query("").session_id, None);

                state.jump_to_session((source.into(), native_id.into()), source.into(), compact);
                state.status_filter = StatusFilter::Failed;
                state.window = TimeWindow::Days7;
                state.order = SortOrder::OldestFirst;
                state.selected_tool = Some("test-tool".into());
                state.selected_model = Some("test-model".into());
                let scoped_list = state.list_scope("test search");
                let scoped_stats = state.stats_query("test search");
                state.select_source_filter(Some(source.into()));
                assert_eq!(state.list_scope("test search"), scoped_list);
                assert_eq!(state.stats_query("test search"), scoped_stats);

                state.select_source_filter(Some(other_source.into()));
                assert_eq!(
                    state.list_scope("test search"),
                    ListScope {
                        source: Some(other_source.into()),
                        session_id: None,
                        ..scoped_list
                    }
                );
                assert_eq!(
                    state.stats_query("test search"),
                    StatsQuery {
                        source: Some(other_source.into()),
                        session_id: None,
                        ..scoped_stats
                    }
                );

                state.jump_to_session((source.into(), native_id.into()), source.into(), compact);
                state.select_source_filter(None);
                assert_eq!(state.session_filter, None);
                assert_eq!(state.list_scope("").source, None);
                assert_eq!(state.stats_query("").source, None);
            }
        }
    }

    #[core::prelude::v1::test]
    fn pagination_appends_and_deduplicates_without_truncating() {
        let mut cache = PagedListCache::default();
        let scope = ListScope {
            source: Some("Codex".into()),
            ..Default::default()
        };
        let page1 = ListPage {
            items: vec![
                make_record("c1", "exec_command", Some("cargo test")),
                make_record("c2", "read_file", Some("src/lib.rs")),
            ],
            total: 4,
            offset: 0,
            limit: 2,
            has_more: true,
            revision: 1,
        };
        cache.apply_page(scope.clone(), page1, false);
        assert_eq!(cache.items.len(), 2);
        assert_eq!(cache.remaining(), 2);
        assert!(cache.has_more);

        // Append page 2 with one overlapping item (c2) and two new items (c3, c4).
        let page2 = ListPage {
            items: vec![
                make_record("c2", "read_file", Some("src/lib.rs")),
                make_record("c3", "apply_patch", Some("src/store.rs")),
                make_record("c4", "grep_search", Some("tool_calls")),
            ],
            total: 4,
            offset: 2,
            limit: 2,
            has_more: false,
            revision: 1,
        };
        cache.apply_page(scope, page2, true);
        assert_eq!(cache.items.len(), 4);
        assert_eq!(cache.remaining(), 0);
        assert!(!cache.has_more);
    }

    #[core::prelude::v1::test]
    fn global_pagination_rebuilds_a_consistent_prefix_through_collector_changes() {
        let now = 1_750_000_000_000;
        for order in [SortOrder::NewestFirst, SortOrder::OldestFirst] {
            let mut store = aitm::store::Store::open(std::path::Path::new(":memory:")).unwrap();
            let record = |uid: &str, started_at| {
                let mut item = make_record(uid, "exec_command", Some("pagination fixture"));
                item.started_at = Some(started_at);
                item.seq = 7;
                item.status = ToolCallStatus::Failed;
                item
            };
            let rows: Vec<_> = (0..349)
                .map(|index| record(&format!("call-{index:03}"), now))
                .collect();
            let mut excluded = record("excluded", now);
            excluded.status = ToolCallStatus::Completed;
            store.upsert_tool_calls(&rows).unwrap();
            store.upsert_tool_calls(&[excluded]).unwrap();
            let scope = ListScope {
                source: Some("Codex".into()),
                session_id: Some("sess-1".into()),
                status: Some(ToolCallStatus::Failed),
                search: "pagination".into(),
                order,
                ..Default::default()
            };
            let mut cache = PagedListCache::default();
            let apply = |cache: &mut PagedListCache, page: ListPage| {
                let append = page.offset > 0;
                cache.apply_page(scope.clone(), page, append);
            };
            let query = |store: &aitm::store::Store, query: ListQuery| {
                assert!(query.limit <= MAX_LIST_LIMIT);
                Ok(store.list_tool_calls(&query, now).unwrap())
            };
            for load_more in [false, true] {
                let page =
                    fetch_global_list(&scope, cache.loaded_prefix(&scope), load_more, false, |q| {
                        query(&store, q)
                    })
                    .unwrap()
                    .unwrap();
                apply(&mut cache, page);
            }
            assert_eq!(cache.items.len(), 200);
            let preceding = if order == SortOrder::NewestFirst {
                now + 1
            } else {
                now - 1
            };
            let mut corrected = rows[0].clone();
            corrected.target_summary = Some("pagination fixture updated".into());
            let mut offsets = Vec::new();
            let mixed = fetch_global_list(&scope, cache.loaded_prefix(&scope), true, false, |q| {
                offsets.push(q.offset);
                match offsets.len() {
                    1 => store
                        .upsert_tool_calls(std::slice::from_ref(&corrected))
                        .unwrap(),
                    3 => store
                        .upsert_tool_calls(&[record("ahead-2", preceding)])
                        .unwrap(),
                    _ => 0,
                };
                query(&store, q)
            })
            .unwrap();
            assert_eq!(offsets, [200, 0, 200]);
            assert!(mixed.is_none());
            assert_eq!(cache.items.len(), 200);
            assert_eq!(cache.remaining(), 149);

            store
                .upsert_tool_calls(&[record("ahead-1", preceding)])
                .unwrap();
            let rebuilt =
                fetch_global_list(&scope, cache.loaded_prefix(&scope), true, false, |q| {
                    query(&store, q)
                })
                .unwrap()
                .unwrap();
            assert_eq!(rebuilt.offset, 0);
            apply(&mut cache, rebuilt);
            assert_eq!(cache.items.len(), 302);
            assert_eq!(cache.remaining(), 49);
            assert!(cache.has_more);

            let old_boundary = cache.items.last().unwrap().call_uid.clone();
            store
                .upsert_tool_calls(&[record("ahead-3", preceding)])
                .unwrap();
            for (load_more, expected) in [(false, 303), (true, 352)] {
                let page =
                    fetch_global_list(&scope, cache.loaded_prefix(&scope), load_more, false, |q| {
                        query(&store, q)
                    })
                    .unwrap()
                    .unwrap();
                apply(&mut cache, page);
                assert_eq!(cache.items.len(), expected);
                assert_eq!(cache.items[302].call_uid, old_boundary);
                assert_eq!(cache.remaining(), 352 - expected);
                assert_eq!(cache.has_more, expected < 352);
            }
            let ids: HashSet<_> = cache
                .items
                .iter()
                .map(|row| row.call_uid.as_str())
                .collect();
            assert_eq!(ids.len(), 352);
            assert!(rows.iter().all(|row| ids.contains(row.call_uid.as_str())));
            assert!(
                ["ahead-1", "ahead-2", "ahead-3"]
                    .iter()
                    .all(|id| ids.contains(id))
            );
            assert!(
                cache
                    .loaded_prefix(&ListScope {
                        search: "other".into(),
                        ..scope.clone()
                    })
                    .is_none()
            );
        }
    }

    #[core::prelude::v1::test]
    fn slowest_pagination_keeps_its_boundary_when_the_last_call_gets_a_duration_update() {
        for timed in [150, 330] {
            let now = 1_750_000_000_000;
            let mut store = aitm::store::Store::open(std::path::Path::new(":memory:")).unwrap();
            let mut rows: Vec<_> = (0..330)
                .map(|index| {
                    let mut call =
                        make_record(&format!("call-{index:03}"), "Bash", Some("git status"));
                    call.started_at = Some(now);
                    call.ended_at = (index < timed).then_some(now + 10);
                    call.duration_ms = (index < timed).then_some(10);
                    call.seq = 1;
                    call
                })
                .collect();
            rows.reverse();
            store.upsert_tool_calls(&rows).unwrap();
            let scope = ListScope {
                order: SortOrder::SlowestFirst,
                ..Default::default()
            };
            let mut cache = PagedListCache::default();
            for load_more in [false, true] {
                let page =
                    fetch_global_list(&scope, cache.loaded_prefix(&scope), load_more, false, |q| {
                        Ok(store.list_tool_calls(&q, now).unwrap())
                    })
                    .unwrap()
                    .unwrap();
                let append = page.offset > 0;
                cache.apply_page(scope.clone(), page, append);
            }
            assert_eq!(cache.items.len(), 200);
            assert_eq!(cache.items[199].call_uid, "call-199");
            let mut promoted = cache.items[199].clone();
            promoted.ended_at = Some(now + 200);
            let mut new_call = promoted.clone();
            new_call.call_uid = "new-call".into();
            new_call.ended_at = Some(now + 150);
            new_call.duration_ms = Some(150);
            store.upsert_tool_calls(&[promoted, new_call]).unwrap();

            for (load_more, depth) in [(false, 201), (true, 301), (true, 331)] {
                let page =
                    fetch_global_list(&scope, cache.loaded_prefix(&scope), load_more, false, |q| {
                        Ok(store.list_tool_calls(&q, now).unwrap())
                    })
                    .unwrap()
                    .unwrap();
                let append = page.offset > 0;
                cache.apply_page(scope.clone(), page, append);
                assert_eq!(cache.remaining(), 331 - depth);
                assert_eq!(cache.has_more, depth < 331);
                assert_eq!(cache.items[0].call_uid, "call-199");
                assert_eq!(cache.items[0].duration_ms, Some(200));
                assert_eq!(cache.items[1].call_uid, "new-call");
                let expected: Vec<_> = (0..depth)
                    .step_by(MAX_LIST_LIMIT)
                    .flat_map(|offset| {
                        let query = scope.to_query(offset, depth - offset);
                        store.list_tool_calls(&query, now).unwrap().items
                    })
                    .collect();
                assert_eq!(cache.items, expected);
            }
        }
    }

    #[core::prelude::v1::test]
    fn settings_names_only_mode_hides_targets_and_persists_toggle() {
        let rec = make_record("c1", "Bash", Some("cargo test --workspace"));
        assert_eq!(visible_target(&rec, true), Some("cargo test --workspace"));
        assert_eq!(visible_target(&rec, false), None);

        let dir =
            std::env::temp_dir().join(format!("aitm-tool-target-setting-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Default is ON (true).
        assert!(settings::tool_targets_enabled_in(&dir));
        // Turning OFF persists hide-tool-targets marker file.
        settings::save_tool_targets_in(&dir, false).unwrap();
        assert!(!settings::tool_targets_enabled_in(&dir));
        // Turning ON removes marker file cleanly.
        settings::save_tool_targets_in(&dir, true).unwrap();
        assert!(settings::tool_targets_enabled_in(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[core::prelude::v1::test]
    fn stale_daemon_fallback_and_honest_dash_formatting() {
        assert!(is_unsupported_daemon_error(
            "unknown variant `tool_calls`, expected one of `snapshot`"
        ));
        assert!(is_unsupported_daemon_error(
            "unknown variant `tool_call_stats`, expected one of `snapshot`"
        ));
        assert!(is_unsupported_daemon_error(
            "unknown variant `command_tool_calls`, expected one of `tool_calls`, `tool_call_stats`"
        ));
        assert!(!is_unsupported_daemon_error("connection refused"));

        assert_eq!(format_duration_ms(None), "—");
        assert_eq!(format_duration_ms(Some(45)), "45ms");
        assert_eq!(format_duration_ms(Some(2_410)), "2.4s");
        assert_eq!(format_duration_ms(Some(125_000)), "2m 5s");
        assert_eq!(format_error_rate(None, 0, 0), "—");
        assert_eq!(format_error_rate(Some(4.0), 2, 50), "4.0% (2/50)");

        // Web sources (live Chrome profile and demo web sessions) are unsupported; local sources are supported.
        let web_live = Session {
            source: "ChatGPT · a1b2c3d4".into(),
            id: "web-1".into(),
            ..Default::default()
        };
        assert!(is_unsupported_source(&web_live));
        let web_demo = Session {
            source: "ChatGPT · 예시".into(),
            id: "web-demo".into(),
            ..Default::default()
        };
        assert!(is_unsupported_source(&web_demo));

        let claude_code = Session {
            source: "Claude Code · 예시".into(),
            id: "cc-1".into(),
            ..Default::default()
        };
        assert!(!is_unsupported_source(&claude_code));
        let local = Session {
            source: "Codex".into(),
            id: "codex-1".into(),
            ..Default::default()
        };
        assert!(!is_unsupported_source(&local));

        // Revision change detection skips identical steady-state polls.
        let query = StatsQuery::default();
        let last = (query.clone(), Some(7), Instant::now());
        assert!(!should_refetch(Some(&last), &query, Some(7), false, false));
        assert!(should_refetch(Some(&last), &query, Some(8), false, false));
        assert!(should_refetch(Some(&last), &query, Some(7), true, false));
    }
}
