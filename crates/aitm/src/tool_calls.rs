//! Normalized tool-call records, canonical classification, allowlist target extraction,
//! secret redaction, and query/statistics contracts.
pub mod commands;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_TARGET_SUMMARY_CHARS: usize = 160;
pub const MAX_ERROR_SUMMARY_CHARS: usize = 200;
pub const MAX_TOOL_NAME_CHARS: usize = 120;
pub const DEFAULT_LIST_LIMIT: usize = 100;
pub const MAX_LIST_LIMIT: usize = 200;

/// A complete searchable ID, an absent ID, or a stable source-scoped private reference.
#[derive(Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum SessionIdentifier {
    SessionId(Option<String>),
    SessionRef(String),
}

pub fn session_identifier(source: &str, id: &str, source_visible: bool) -> SessionIdentifier {
    // Only print complete, searchable IDs. Collapsed browser profiles and
    // hidden sources can share the same provider and ID.
    let slug = id.len() <= 32
        && id
            .split('-')
            .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric()));
    let uuid = id.len() == 36 && uuid::Uuid::try_parse(id).is_ok();
    if source_visible && (slug || uuid) && redact_summary(id, 36).as_deref() == Some(id) {
        return SessionIdentifier::SessionId(Some(id.to_owned()));
    }
    SessionIdentifier::SessionRef(session_reference(source, id))
}

pub(crate) fn session_reference(source: &str, id: &str) -> String {
    let pair = serde_json::to_string(&(source, id)).expect("string pair serializes");
    crate::workspace::sha256_hex(&pair)[..24].to_owned()
}

impl std::fmt::Display for SessionIdentifier {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SessionId(Some(id)) => write!(f, "session={id:?}"),
            Self::SessionId(None) => f.write_str("session=unreported"),
            Self::SessionRef(hash) => write!(f, "ref={hash}"),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallStatus {
    Running,
    WaitingApproval,
    Completed,
    Failed,
    Interrupted,
    #[default]
    Unknown,
}

impl ToolCallStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::WaitingApproval => "waiting_approval",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Interrupted => "interrupted",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "running" | "pending" | "in_progress" => Some(Self::Running),
            "waiting_approval" | "waiting" | "approval" => Some(Self::WaitingApproval),
            "completed" | "success" | "ok" | "done" => Some(Self::Completed),
            "failed" | "error" => Some(Self::Failed),
            "interrupted" | "cancelled" | "canceled" | "aborted" => Some(Self::Interrupted),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Interrupted)
    }

    pub const fn precedence(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Running => 1,
            Self::WaitingApproval => 2,
            Self::Completed => 3,
            Self::Interrupted => 4,
            Self::Failed => 5,
        }
    }

    pub const fn merge(existing: Self, incoming: Self) -> Self {
        if incoming.precedence() >= existing.precedence() {
            incoming
        } else {
            existing
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    Shell,
    Read,
    Edit,
    Search,
    Web,
    Agent,
    Mcp,
    #[default]
    Other,
}

impl ToolCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Shell => "shell",
            Self::Read => "read",
            Self::Edit => "edit",
            Self::Search => "search",
            Self::Web => "web",
            Self::Agent => "agent",
            Self::Mcp => "mcp",
            Self::Other => "other",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "shell" => Some(Self::Shell),
            "read" => Some(Self::Read),
            "edit" => Some(Self::Edit),
            "search" => Some(Self::Search),
            "web" => Some(Self::Web),
            "agent" => Some(Self::Agent),
            "mcp" => Some(Self::Mcp),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCallOrigin {
    Hook,
    Stream,
    #[default]
    Transcript,
    Sqlite,
    Observer,
    Abtop,
    Demo,
}

impl ToolCallOrigin {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hook => "hook",
            Self::Stream => "stream",
            Self::Transcript => "transcript",
            Self::Sqlite => "sqlite",
            Self::Observer => "observer",
            Self::Abtop => "abtop",
            Self::Demo => "demo",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "hook" => Some(Self::Hook),
            "stream" => Some(Self::Stream),
            "transcript" => Some(Self::Transcript),
            "sqlite" => Some(Self::Sqlite),
            "observer" => Some(Self::Observer),
            "abtop" => Some(Self::Abtop),
            "demo" => Some(Self::Demo),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub source: String,
    pub session_id: String,
    pub call_uid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_call_id: Option<String>,
    #[serde(default)]
    pub seq: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub tool_name: String,
    pub canonical_name: String,
    pub category: ToolCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_summary: Option<String>,
    /// An empty label records inspected input with no recognized command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_failed: Option<bool>,
    pub status: ToolCallStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default)]
    pub subagent: bool,
    pub origin: ToolCallOrigin,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_name: Option<String>,
}

impl ToolCallRecord {
    pub fn new(
        source: impl Into<String>,
        session_id: impl Into<String>,
        call_uid: impl Into<String>,
        raw_tool_name: &str,
        origin: ToolCallOrigin,
    ) -> Option<Self> {
        let tool_name = sanitize_tool_name(raw_tool_name)?;
        let (canonical_name, category) = classify(&tool_name);
        Some(Self {
            source: source.into(),
            session_id: session_id.into(),
            call_uid: call_uid.into(),
            provider_call_id: None,
            seq: 0,
            run_id: None,
            tool_name,
            canonical_name,
            category,
            target_summary: None,
            command_label: None,
            command_failed: None,
            status: ToolCallStatus::Unknown,
            started_at: None,
            ended_at: None,
            duration_ms: None,
            model: None,
            subagent: false,
            origin,
            error_summary: None,
            session_name: None,
        })
    }

    pub(crate) fn capture_input(&mut self, input: &Value, project: Option<&str>) {
        self.capture_command_input(input);
        self.target_summary =
            extract_target_summary(&self.tool_name, self.category, input, project);
    }

    pub(crate) fn capture_command_input(&mut self, input: &Value) {
        if commands::captures_command(&self.source, &self.tool_name, self.category)
            && !input.is_null()
        {
            self.command_label = Some(commands::from_input(input));
        }
    }

    pub(crate) fn capture_command(&mut self, command: &Value) {
        if commands::captures_command(&self.source, &self.tool_name, self.category)
            && !command.is_null()
        {
            self.command_label = Some(commands::capture(command));
        }
    }

    pub(crate) fn capture_json_input(&mut self, input: &str, project: Option<&str>) {
        if commands::captures_command(&self.source, &self.tool_name, self.category) {
            if let Ok(value) = serde_json::from_str(input) {
                self.capture_input(&value, project);
            } else {
                self.command_label = Some(String::new());
            }
        } else {
            self.target_summary =
                extract_target_from_json_str(&self.tool_name, self.category, input, project);
        }
    }

    pub(crate) fn capture_value_input(&mut self, input: &Value, project: Option<&str>) {
        if let Some(json) = input.as_str() {
            self.capture_json_input(json, project);
        } else {
            self.capture_input(input, project);
        }
    }

    pub fn compute_duration(&mut self) {
        if let (Some(start), Some(end)) = (self.started_at, self.ended_at)
            && end >= start
        {
            self.duration_ms = Some(end - start);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexState {
    pub source: String,
    pub session_id: String,
    pub artifact_path: String,
    pub inode: Option<i64>,
    pub byte_offset: i64,
    pub file_len: i64,
    pub mtime_ns: i64,
    pub watermark_int: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TimeWindow {
    Hour1,
    Hours24,
    Days7,
    Days30,
    #[default]
    All,
}

impl TimeWindow {
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "1h" | "hour1" | "hour" => Some(Self::Hour1),
            "24h" | "1d" | "hours24" | "day" => Some(Self::Hours24),
            "7d" | "days7" | "week" => Some(Self::Days7),
            "30d" | "days30" | "month" => Some(Self::Days30),
            "all" | "" => Some(Self::All),
            _ => None,
        }
    }

    pub const fn cutoff_ms(self, now_ms: i64) -> Option<i64> {
        let delta = match self {
            Self::Hour1 => 3_600_000,
            Self::Hours24 => 86_400_000,
            Self::Days7 => 7 * 86_400_000,
            Self::Days30 => 30 * 86_400_000,
            Self::All => return None,
        };
        Some(now_ms.saturating_sub(delta))
    }

    pub(crate) const fn previous_start_ms(cutoff_ms: i64, now_ms: i64) -> i64 {
        cutoff_ms.saturating_sub(now_ms.saturating_sub(cutoff_ms))
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    #[default]
    NewestFirst,
    OldestFirst,
    SlowestFirst,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListQuery {
    pub source: Option<String>,
    pub session_id: Option<String>,
    pub tool_name: Option<String>,
    pub canonical_name: Option<String>,
    pub category: Option<ToolCategory>,
    pub status: Option<ToolCallStatus>,
    pub model: Option<String>,
    pub search: String,
    pub window: TimeWindow,
    pub order: SortOrder,
    pub offset: usize,
    pub limit: usize,
}

impl ListQuery {
    pub fn effective_limit(&self) -> usize {
        if self.limit == 0 {
            DEFAULT_LIST_LIMIT
        } else {
            self.limit.clamp(1, MAX_LIST_LIMIT)
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListPage {
    pub items: Vec<ToolCallRecord>,
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    pub has_more: bool,
    pub revision: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StatsQuery {
    pub source: Option<String>,
    pub session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub window: TimeWindow,
    pub group_by_canonical: bool,
    pub search: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub include_commands: bool,
    /// The desktop can narrow just its command comparison while keeping other tabs unfiltered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_model: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolBreakdownRow {
    pub name: String,
    pub canonical_name: String,
    pub category: ToolCategory,
    #[serde(default)]
    pub raw_aliases: Vec<String>,
    pub call_count: u64,
    pub share_pct: f64,
    pub session_count: u64,
    pub error_count: u64,
    pub waiting_count: u64,
    pub outcome_known_count: u64,
    pub timed_count: u64,
    pub avg_duration_ms: Option<i64>,
    pub p95_duration_ms: Option<i64>,
    pub total_duration_ms: Option<i64>,
    pub last_used_at: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourceToolRow {
    pub source: String,
    pub call_count: u64,
    pub unique_tools: u64,
    pub session_count: u64,
    pub error_count: u64,
    pub outcome_known_count: u64,
    pub top_tools: Vec<(String, u64)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ModelToolRow {
    pub model: String,
    pub source: String,
    pub call_count: u64,
    pub unique_tools: u64,
    pub error_count: u64,
    pub top_tools: Vec<(String, u64)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatsSummary {
    pub total_calls: u64,
    pub unique_tools: u64,
    pub session_count: u64,
    pub running_count: u64,
    pub waiting_count: u64,
    pub failed_count: u64,
    pub outcome_known_count: u64,
    pub error_rate_pct: Option<f64>,
    pub timed_count: u64,
    pub avg_duration_ms: Option<i64>,
    pub p95_duration_ms: Option<i64>,
    pub total_duration_ms: Option<i64>,
    pub calls_per_minute: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatsResponse {
    pub summary: StatsSummary,
    pub by_tool: Vec<ToolBreakdownRow>,
    pub by_source: Vec<SourceToolRow>,
    pub by_model: Vec<ModelToolRow>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commands: Option<commands::CommandStats>,
    pub revision: u64,
}

/// Sanitize a raw tool name: strip control/bidi characters, trim, and bound length.
pub fn sanitize_tool_name(raw: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(raw.len().min(MAX_TOOL_NAME_CHARS));
    for ch in raw.trim().chars() {
        if is_disruptive_char(ch) || ch == '\n' || ch == '\r' || ch == '\t' {
            continue;
        }
        cleaned.push(ch);
        if cleaned.chars().count() >= MAX_TOOL_NAME_CHARS {
            break;
        }
    }
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Deterministic canonical classifier mapping provider-specific tool names to a
/// canonical name and high-level `ToolCategory`.
pub fn classify(raw_name: &str) -> (String, ToolCategory) {
    let trimmed = raw_name.trim();
    let lower = trimmed.to_ascii_lowercase();

    if let Some(rest) = lower.strip_prefix("mcp__") {
        let mut parts = rest.splitn(2, "__");
        let server = parts.next().unwrap_or_default();
        let tool = parts.next().unwrap_or_default();
        let canonical = if !server.is_empty() && !tool.is_empty() {
            format!("mcp:{server}/{tool}")
        } else if !server.is_empty() {
            format!("mcp:{server}")
        } else {
            "mcp".into()
        };
        return (canonical, ToolCategory::Mcp);
    }
    if lower.starts_with("mcp:") || lower.starts_with("mcp.") || lower.starts_with("mcp/") {
        let rest = &lower[4..];
        let canonical = if rest.is_empty() {
            "mcp".into()
        } else {
            format!("mcp:{rest}")
        };
        return (canonical, ToolCategory::Mcp);
    }

    match lower.as_str() {
        "call_mcp_tool" | "mcp_tool_call" | "mcp" => ("mcp".into(), ToolCategory::Mcp),
        "bash" | "exec_command" | "run_command" | "local_shell_call" | "command_execution"
        | "shell" | "execute_command" | "write_stdin" | "terminal" | "run_terminal_cmd"
        | "command_status" | "send_command_input" => ("shell".into(), ToolCategory::Shell),
        "read" | "read_file" | "view_file" | "view_file_outline" | "view_code_item"
        | "list_dir" | "ls" | "notebookread" | "notebook_read" | "read_resource"
        | "list_resources" | "file_read" => ("read".into(), ToolCategory::Read),
        "edit"
        | "write"
        | "multiedit"
        | "multi_edit"
        | "notebookedit"
        | "notebook_edit"
        | "apply_patch"
        | "edit_file"
        | "write_file"
        | "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "file_change"
        | "str_replace_editor"
        | "create_file"
        | "delete_file"
        | "patch"
        | "file_edit"
        | "file_write" => ("edit".into(), ToolCategory::Edit),
        "grep" | "glob" | "grep_search" | "find_by_name" | "ripgrep" | "codebase_search"
        | "search_files" | "find_files" | "file_search" => ("search".into(), ToolCategory::Search),
        "webfetch" | "web_fetch" | "websearch" | "web_search" | "web_search_call"
        | "search_web" | "read_url_content" | "browser_subagent" | "fetch_url" | "open_url" => {
            ("web".into(), ToolCategory::Web)
        }
        "agent" | "task" | "invoke_subagent" | "spawn_agent" | "send_message" | "swarm"
        | "wait" | "close_agent" | "delegate_task" | "define_subagent" | "manage_subagents"
        | "subagent" => ("agent".into(), ToolCategory::Agent),
        _ => (lower, ToolCategory::Other),
    }
}

/// Extract a strictly allowlisted, secret-redacted 1-line target summary from tool arguments.
/// Never extracts file bodies, patch hunks, stdout, or full prompts.
pub fn extract_target_summary(
    raw_name: &str,
    category: ToolCategory,
    input: &Value,
    project_root: Option<&str>,
) -> Option<String> {
    let lower = raw_name.trim().to_ascii_lowercase();
    if lower == "apply_patch"
        && let Some(patch_str) = input
            .as_str()
            .or_else(|| first_str(input, &["patch", "input", "diff"]))
    {
        return extract_apply_patch_summary(patch_str, project_root);
    }

    let obj = input.as_object()?;
    match category {
        ToolCategory::Read | ToolCategory::Edit => {
            let path = first_str_obj(
                obj,
                &[
                    "file_path",
                    "path",
                    "Path",
                    "target_file",
                    "TargetFile",
                    "AbsolutePath",
                    "DirectoryPath",
                    "notebook_path",
                    "file",
                ],
            )?;
            let short = shorten_path(path, project_root);
            redact_summary(&short, MAX_TARGET_SUMMARY_CHARS)
        }
        ToolCategory::Search => {
            let pattern = first_str_obj(obj, &["pattern", "Pattern", "query", "Query", "regex"]);
            let path = first_str_obj(
                obj,
                &["path", "Path", "SearchPath", "SearchDirectory", "dir"],
            )
            .map(|p| shorten_path(p, project_root));
            let combined = match (pattern, path) {
                (Some(pat), Some(dir)) => format!("{pat} in {dir}"),
                (Some(pat), None) => pat.to_owned(),
                (None, Some(dir)) => dir,
                (None, None) => return None,
            };
            redact_summary(&combined, MAX_TARGET_SUMMARY_CHARS)
        }
        ToolCategory::Shell => {
            let cmd =
                first_str_obj(obj, &["command", "cmd", "CommandLine", "script"]).or_else(|| {
                    obj.get("cmd")
                        .or_else(|| obj.get("command"))
                        .and_then(Value::as_array)
                        .and_then(|arr| {
                            let parts: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                            (!parts.is_empty()).then_some(parts[0])
                        })
                })?;
            let first_line = first_non_empty_line(cmd)?;
            redact_summary(first_line, MAX_TARGET_SUMMARY_CHARS)
        }
        ToolCategory::Web => {
            if let Some(url) = first_str_obj(obj, &["url", "Url", "uri", "Uri"]) {
                let sanitized = sanitize_url_target(url)?;
                return redact_summary(&sanitized, MAX_TARGET_SUMMARY_CHARS);
            }
            let query = first_str_obj(obj, &["query", "Query", "q"])?;
            redact_summary(query, MAX_TARGET_SUMMARY_CHARS)
        }
        ToolCategory::Agent => {
            let role = first_str_obj(
                obj,
                &[
                    "subagent_type",
                    "role",
                    "Role",
                    "agent_type",
                    "agent",
                    "TypeName",
                    "name",
                ],
            );
            let desc = first_str_obj(obj, &["description", "Description", "title", "subject"]);
            let combined = match (role, desc) {
                (Some(r), Some(d)) => format!("{r}: {d}"),
                (Some(r), None) => r.to_owned(),
                (None, Some(d)) => d.to_owned(),
                (None, None) => return None,
            };
            redact_summary(&combined, MAX_TARGET_SUMMARY_CHARS)
        }
        ToolCategory::Mcp => {
            let server = first_str_obj(obj, &["ServerName", "server", "server_name"]);
            let tool = first_str_obj(obj, &["ToolName", "tool", "tool_name"]);
            let prefix = match (server, tool) {
                (Some(s), Some(t)) => Some(format!("{s}/{t}")),
                (Some(s), None) => Some(s.to_owned()),
                (None, Some(t)) => Some(t.to_owned()),
                (None, None) => None,
            };
            let arg_obj = obj
                .get("Arguments")
                .or_else(|| obj.get("arguments"))
                .and_then(Value::as_object)
                .unwrap_or(obj);
            let detail = if let Some(url) = first_str_obj(arg_obj, &["url", "Url"]) {
                sanitize_url_target(url)
            } else if let Some(path) = first_str_obj(arg_obj, &["path", "file_path", "Path"]) {
                Some(shorten_path(path, project_root))
            } else {
                first_str_obj(arg_obj, &["query", "name", "id", "title", "repo"]).map(str::to_owned)
            };
            let combined = match (prefix, detail) {
                (Some(p), Some(d)) => format!("{p} · {d}"),
                (Some(p), None) => p,
                (None, Some(d)) => d,
                (None, None) => return None,
            };
            redact_summary(&combined, MAX_TARGET_SUMMARY_CHARS)
        }
        ToolCategory::Other => None,
    }
}

/// Extract a target summary when provider stores arguments as a JSON-encoded string
/// (e.g., Codex `function_call.arguments` or Hermes `function.arguments`).
pub fn extract_target_from_json_str(
    raw_name: &str,
    category: ToolCategory,
    arguments_json: &str,
    project_root: Option<&str>,
) -> Option<String> {
    let trimmed = arguments_json.trim();
    if trimmed.is_empty() {
        return None;
    }
    if raw_name.trim().eq_ignore_ascii_case("apply_patch") && !trimmed.starts_with('{') {
        return extract_apply_patch_summary(trimmed, project_root);
    }
    if let Ok(value) = serde_json::from_str::<Value>(trimmed) {
        return extract_target_summary(raw_name, category, &value, project_root);
    }
    None
}

/// Extract only file paths from `apply_patch` input, discarding all code hunks.
pub fn extract_apply_patch_summary(patch_text: &str, project_root: Option<&str>) -> Option<String> {
    let mut paths = Vec::new();
    for line in patch_text.lines().take(512) {
        let rest = line
            .strip_prefix("*** Update File: ")
            .or_else(|| line.strip_prefix("*** Add File: "))
            .or_else(|| line.strip_prefix("*** Delete File: "))
            .or_else(|| line.strip_prefix("+++ b/"))
            .or_else(|| line.strip_prefix("+++ "));
        if let Some(path) = rest {
            let path = path.trim();
            if !path.is_empty() && path != "/dev/null" {
                let short = shorten_path(path, project_root);
                if !paths.contains(&short) {
                    paths.push(short);
                    if paths.len() >= 4 {
                        break;
                    }
                }
            }
        }
    }
    if paths.is_empty() {
        return None;
    }
    let summary = if paths.len() > 3 {
        format!("{}, +more", paths[..3].join(", "))
    } else {
        paths.join(", ")
    };
    redact_summary(&summary, MAX_TARGET_SUMMARY_CHARS)
}

/// Redact and bound an error string (exit code or first redacted line).
pub fn redact_error_summary(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    for line in trimmed.lines().take(12) {
        let l = line.trim();
        let lower = l.to_ascii_lowercase();
        if lower.contains("exit code")
            || lower.contains("exited with")
            || lower.starts_with("error:")
            || lower.starts_with("fatal:")
            || lower.contains("permission denied")
            || lower.contains("enoent")
        {
            return redact_summary(l, MAX_ERROR_SUMMARY_CHARS);
        }
    }
    let first = first_non_empty_line(trimmed)?;
    redact_summary(first, MAX_ERROR_SUMMARY_CHARS)
}

/// Mandatory secret redactor & single-line normalizer applied to every persisted
/// `target_summary` and `error_summary`.
pub fn redact_summary(raw: &str, max_chars: usize) -> Option<String> {
    if max_chars == 0 {
        return None;
    }
    // 1. Strip control / bidi characters and collapse whitespace into single spaces.
    let mut normalized = String::with_capacity(raw.len().min(max_chars * 4));
    let mut prev_space = true;
    for ch in raw.chars() {
        if is_disruptive_char(ch) {
            continue;
        }
        if ch.is_whitespace() {
            if !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            normalized.push(ch);
            prev_space = false;
        }
        if normalized.len() >= 4096 {
            break;
        }
    }
    let normalized = normalized.trim();
    if normalized.is_empty() {
        return None;
    }

    // 2. Mask PEM private key headers/blocks immediately.
    if contains_ascii_case_insensitive(normalized, "-----BEGIN")
        && contains_ascii_case_insensitive(normalized, "PRIVATE KEY-----")
    {
        return Some("[REDACTED]".into());
    }

    // 3. Token-by-token redaction for flags, Bearer/Basic auth, ENV assignments,
    //    URL userinfo credentials, and known API key / JWT prefixes.
    let tokens: Vec<&str> = normalized.split(' ').collect();
    let mut out_tokens: Vec<String> = Vec::with_capacity(tokens.len());
    let mut redact_next = false;
    let mut redact_next_header = false;

    for token in tokens {
        if redact_next {
            out_tokens.push("[REDACTED]".into());
            redact_next = false;
            continue;
        }
        if redact_next_header {
            redact_next_header = false;
            if let Some((hdr, _)) = token.split_once(':') {
                let hdr_lower = hdr
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_ascii_lowercase();
                if matches!(
                    hdr_lower.as_str(),
                    "authorization" | "proxy-authorization" | "x-api-key" | "api-key" | "cookie"
                ) {
                    out_tokens.push(format!("{hdr}:[REDACTED]"));
                    continue;
                }
            }
        }

        let stripped_quotes = token.trim_matches(|c| c == '"' || c == '\'' || c == ',' || c == ';');
        let lower = stripped_quotes.to_ascii_lowercase();

        // Authorization scheme words (`Bearer <secret>`, `Basic <secret>`)
        if matches!(lower.as_str(), "bearer" | "basic") {
            out_tokens.push(token.to_owned());
            redact_next = true;
            continue;
        }

        // HTTP header flags (`-H`, `--header`)
        if matches!(lower.as_str(), "-h" | "--header") {
            out_tokens.push(token.to_owned());
            redact_next_header = true;
            continue;
        }

        // Secret CLI flags with separate next argument (`--token <val>`)
        if is_secret_flag_name(&lower) {
            out_tokens.push(token.to_owned());
            redact_next = true;
            continue;
        }

        // Inline `--flag=value` or `KEY=value`
        if let Some((lhs, rhs)) = token.split_once('=') {
            let lhs_clean = lhs.trim_matches(|c| c == '"' || c == '\'');
            let lhs_lower = lhs_clean.to_ascii_lowercase();
            if is_secret_flag_name(&lhs_lower)
                || is_secret_env_name(&lhs_lower)
                || looks_like_secret_token(rhs.trim_matches(|c| c == '"' || c == '\''))
            {
                out_tokens.push(format!("{lhs}=[REDACTED]"));
                continue;
            }
            if let Some(masked_url) = mask_url_credentials(rhs) {
                out_tokens.push(format!("{lhs}={masked_url}"));
                continue;
            }
        }

        // Inline `Header:value` without space (e.g., `Authorization:Bearer...`)
        if let Some((lhs, rhs)) = token.split_once(':') {
            let lhs_lower = lhs
                .trim_matches(|c| c == '"' || c == '\'')
                .to_ascii_lowercase();
            if matches!(
                lhs_lower.as_str(),
                "authorization" | "proxy-authorization" | "x-api-key" | "api-key" | "cookie"
            ) {
                if rhs.is_empty() {
                    out_tokens.push(token.to_owned());
                    redact_next = true;
                } else {
                    out_tokens.push(format!("{lhs}:[REDACTED]"));
                }
                continue;
            }
        }

        // URL with embedded credentials (`https://user:pass@host/...`)
        if let Some(masked) = mask_url_credentials(token) {
            out_tokens.push(masked);
            continue;
        }

        // Standalone secret token prefix or JWT
        if looks_like_secret_token(stripped_quotes) {
            out_tokens.push("[REDACTED]".into());
            continue;
        }

        out_tokens.push(token.to_owned());
    }

    let joined = out_tokens.join(" ");
    truncate_graphemes(&joined, max_chars)
}

fn truncate_graphemes(text: &str, max_chars: usize) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len().min(max_chars * 4));
    let mut count = 0usize;
    let mut clipped = false;
    for g in trimmed.graphemes(true) {
        if count >= max_chars {
            clipped = true;
            break;
        }
        out.push_str(g);
        count += 1;
    }
    if clipped {
        // Reserve room for ellipsis
        if let Some((idx, _)) = out.grapheme_indices(true).next_back()
            && count >= max_chars
        {
            out.truncate(idx);
        }
        let clean = out.trim_end();
        let mut final_str = clean.to_owned();
        final_str.push('…');
        Some(final_str)
    } else {
        Some(out)
    }
}

fn is_disruptive_char(ch: char) -> bool {
    if ch == '\n' || ch == '\t' || ch == '\r' {
        return false;
    }
    ch.is_control()
        || matches!(
            ch,
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || n.len() > h.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn is_secret_flag_name(flag_lower: &str) -> bool {
    matches!(
        flag_lower,
        "--token"
            | "--api-key"
            | "--apikey"
            | "--password"
            | "--passwd"
            | "--secret"
            | "--auth"
            | "--auth-token"
            | "--access-token"
            | "--refresh-token"
            | "--private-key"
            | "--client-secret"
            | "--bearer"
    )
}

fn is_secret_env_name(name_lower: &str) -> bool {
    if name_lower.is_empty()
        || !name_lower
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return false;
    }
    const NEEDLES: [&str; 9] = [
        "secret",
        "token",
        "password",
        "passwd",
        "api_key",
        "apikey",
        "private_key",
        "credential",
        "access_key",
    ];
    NEEDLES.iter().any(|k| name_lower.contains(k))
}

fn looks_like_secret_token(s: &str) -> bool {
    if s.len() < 12 {
        return false;
    }
    const PREFIXES: [&str; 16] = [
        "sk-ant-",
        "sk-proj-",
        "sk-",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxr-",
        "xoxs-",
        "AIza",
        "AKIA",
    ];
    const EXTRA_PREFIXES: [&str; 4] = ["ASIA", "glpat-", "hf_", "npm_"];
    if PREFIXES
        .iter()
        .chain(EXTRA_PREFIXES.iter())
        .any(|p| s.starts_with(p))
    {
        return true;
    }
    // JWT shape: eyJ... . ... . ...
    if s.starts_with("eyJ") && s.matches('.').count() == 2 && s.len() >= 30 {
        return true;
    }
    false
}

fn mask_url_credentials(token: &str) -> Option<String> {
    let scheme_end = token.find("://")?;
    let after_scheme = &token[scheme_end + 3..];
    let authority_end = after_scheme.find('/').unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    let at_pos = authority.rfind('@')?;
    let prefix = &token[..scheme_end + 3];
    let rest = &after_scheme[at_pos + 1..];
    Some(format!("{prefix}[REDACTED]@{rest}"))
}

fn sanitize_url_target(raw: &str) -> Option<String> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    let host = parsed.host_str()?;
    let path = parsed.path();
    if path.is_empty() || path == "/" {
        Some(host.to_owned())
    } else {
        Some(format!("{host}{path}"))
    }
}

fn shorten_path(raw: &str, project_root: Option<&str>) -> String {
    let trimmed = raw.trim();
    if let Some(root) = project_root {
        let root = root.trim_end_matches(['/', '\\']);
        if !root.is_empty()
            && let Some(rel) = trimmed
                .strip_prefix(root)
                .and_then(|r| r.strip_prefix('/').or_else(|| r.strip_prefix('\\')))
            && !rel.is_empty()
        {
            return rel.to_owned();
        }
    }
    let path = Path::new(trimmed);
    let components: Vec<_> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .filter(|s| !s.is_empty() && *s != "/" && *s != "\\")
        .collect();
    if components.len() > 4 {
        format!("…/{}", components[components.len() - 3..].join("/"))
    } else {
        trimmed.to_owned()
    }
}

fn first_str<'a>(val: &'a Value, keys: &[&str]) -> Option<&'a str> {
    let obj = val.as_object()?;
    first_str_obj(obj, keys)
}

fn first_str_obj<'a>(obj: &'a serde_json::Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    for key in keys {
        if let Some(s) = obj.get(*key).and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

fn first_non_empty_line(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|line| !line.is_empty())
}

fn nearest_rank_index(n: usize, p: u8) -> Option<usize> {
    debug_assert!((1..=100).contains(&p));
    // Widen before multiplying. Rank zero means there are no samples.
    let rank = (u128::from(p) * n as u128).div_ceil(100) as usize;
    rank.checked_sub(1)
}

/// Compute nearest-rank p95 from a sorted slice of non-negative durations (ms).
pub fn percentile_95(sorted_durations: &[i64]) -> Option<i64> {
    let index = nearest_rank_index(sorted_durations.len(), 95)?;
    Some(sorted_durations[index])
}

/// Compute exact nearest-rank p95 in O(n) average time by partially partitioning in place.
pub fn percentile_95_mut(durations: &mut [i64]) -> Option<i64> {
    percentile_mut(durations, 95)
}

fn percentile_mut(durations: &mut [i64], p: u8) -> Option<i64> {
    let index = nearest_rank_index(durations.len(), p)?;
    let (_, value, _) = durations.select_nth_unstable(index);
    Some(*value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classify_maps_provider_aliases_deterministically() {
        assert_eq!(classify("Bash"), ("shell".into(), ToolCategory::Shell));
        assert_eq!(
            classify("exec_command"),
            ("shell".into(), ToolCategory::Shell)
        );
        assert_eq!(
            classify("run_command"),
            ("shell".into(), ToolCategory::Shell)
        );
        assert_eq!(classify("Read"), ("read".into(), ToolCategory::Read));
        assert_eq!(classify("view_file"), ("read".into(), ToolCategory::Read));
        assert_eq!(classify("apply_patch"), ("edit".into(), ToolCategory::Edit));
        assert_eq!(
            classify("replace_file_content"),
            ("edit".into(), ToolCategory::Edit)
        );
        assert_eq!(
            classify("grep_search"),
            ("search".into(), ToolCategory::Search)
        );
        assert_eq!(classify("WebFetch"), ("web".into(), ToolCategory::Web));
        assert_eq!(
            classify("invoke_subagent"),
            ("agent".into(), ToolCategory::Agent)
        );
        assert_eq!(
            classify("mcp__github__list_issues"),
            ("mcp:github/list_issues".into(), ToolCategory::Mcp)
        );
        assert_eq!(
            classify("TodoWrite"),
            ("todowrite".into(), ToolCategory::Other)
        );
    }

    #[test]
    fn allowlist_target_extraction_never_leaks_file_contents_or_prompts() {
        let edit_input = json!({
            "file_path": "/Users/dev/repo/crates/aitm/src/store.rs",
            "old_string": "SUPER_SECRET_CODE_BODY",
            "new_string": "ANOTHER_SECRET_BODY"
        });
        let summary = extract_target_summary(
            "Edit",
            ToolCategory::Edit,
            &edit_input,
            Some("/Users/dev/repo"),
        )
        .unwrap();
        assert_eq!(summary, "crates/aitm/src/store.rs");
        assert!(!summary.contains("SUPER_SECRET"));

        let agent_input = json!({
            "subagent_type": "Explore",
            "description": "Audit collectors",
            "prompt": "PRIVATE_FULL_PROMPT_TEXT_MUST_NEVER_APPEAR"
        });
        let agent_summary =
            extract_target_summary("Agent", ToolCategory::Agent, &agent_input, None).unwrap();
        assert_eq!(agent_summary, "Explore: Audit collectors");
        assert!(!agent_summary.contains("PRIVATE_FULL_PROMPT"));

        let fake_key = format!("{}{}", "sk-", "1234567890abcdef");
        let web_input = json!({
            "url": format!("https://{}:{}@api.example.com/v1/items?api_key={fake_key}", "alice", "pw123")
        });
        let web_summary =
            extract_target_summary("WebFetch", ToolCategory::Web, &web_input, None).unwrap();
        assert_eq!(web_summary, "api.example.com/v1/items");
        assert!(!web_summary.contains("pw123"));
        assert!(!web_summary.contains(&fake_key));

        let unknown_input = json!({"anything": "PRIVATE_UNKNOWN_ARG"});
        assert_eq!(
            extract_target_summary("CustomUnknown", ToolCategory::Other, &unknown_input, None),
            None
        );

        let patch = "*** Begin Patch\n*** Update File: /Users/dev/repo/src/main.rs\n@@\n-SECRET_LINE\n+NEW_SECRET\n*** End Patch";
        let patch_summary = extract_apply_patch_summary(patch, Some("/Users/dev/repo")).unwrap();
        assert_eq!(patch_summary, "src/main.rs");
        assert!(!patch_summary.contains("SECRET_LINE"));
    }

    #[test]
    fn secret_redactor_masks_keys_headers_flags_envs_urls_and_pem() {
        // Construct synthetic test fixtures dynamically so static secret scanners do not false-positive.
        let tok_ant = format!("{}{}", "sk-ant-", "testfixture1234567890");
        let tok_proj = format!("{}{}", "sk-proj-", "testfixture1234567890");
        let tok_gh = format!("{}{}", "ghp_", "0123456789abcdef012345");
        let tok_google = format!("{}{}", "AIza", "SyAbCdEfGhIjKlMnOpQrStUvWxYz");
        let tok_aws = format!("{}{}", "DUMMYAWS", "SECRETVALUE1234567890");
        let fake_pem = format!(
            "{}RSA {}{}\n{}",
            "-----BEGIN ", "PRIVATE ", "KEY-----", "FAKEKEYBODY123456"
        );
        let fake_jwt = format!(
            "{}.{}.{}",
            "eyJtestheader000001", "eyJtestpayload00002", "testsigvalue00003"
        );
        let fake_url_pw = "demoPass999";

        let cases: Vec<(String, Vec<&str>)> = vec![
            (
                format!("curl -H \"Authorization: Bearer {tok_ant}\" https://api.example.com"),
                vec![tok_ant.as_str()],
            ),
            (
                format!("OPENAI_API_KEY={tok_proj} cargo test"),
                vec![tok_proj.as_str()],
            ),
            (
                format!("git clone https://alice:{fake_url_pw}@github.com/org/repo.git"),
                vec![fake_url_pw],
            ),
            (
                format!("gh auth login --token {tok_gh}"),
                vec![tok_gh.as_str()],
            ),
            (
                format!("cli --api-key={tok_google}"),
                vec![tok_google.as_str()],
            ),
            (
                format!("AWS_SECRET_ACCESS_KEY={tok_aws} aws s3 ls"),
                vec![tok_aws.as_str()],
            ),
            (fake_pem, vec!["FAKEKEYBODY123456", "RSA PRIVATE"]),
            (
                format!("curl --header Authorization:{fake_jwt}"),
                vec!["eyJtestheader000001", "testsigvalue00003"],
            ),
        ];

        for (raw, forbidden) in &cases {
            let redacted = redact_summary(raw, MAX_TARGET_SUMMARY_CHARS).unwrap();
            assert!(
                redacted.contains("[REDACTED]"),
                "expected [REDACTED] in `{redacted}` for `{raw}`"
            );
            for secret in forbidden {
                assert!(
                    !redacted.contains(secret),
                    "secret `{secret}` leaked in `{redacted}`"
                );
            }
        }
    }

    #[test]
    fn status_precedence_and_percentile_95_work_accurately() {
        assert_eq!(
            ToolCallStatus::merge(ToolCallStatus::Running, ToolCallStatus::WaitingApproval),
            ToolCallStatus::WaitingApproval
        );
        assert_eq!(
            ToolCallStatus::merge(ToolCallStatus::Completed, ToolCallStatus::Running),
            ToolCallStatus::Completed
        );
        assert_eq!(
            ToolCallStatus::merge(ToolCallStatus::Completed, ToolCallStatus::Failed),
            ToolCallStatus::Failed
        );
        assert_eq!(percentile_95(&[]), None);
        assert_eq!(percentile_95(&[100]), Some(100));
        let vals: Vec<i64> = (1..=100).map(|n| n * 10).collect();
        assert_eq!(percentile_95(&vals), Some(950));
        let n = usize::MAX;
        assert_eq!(nearest_rank_index(n, 95), Some(n - n / 20 - 1));
        assert_eq!(nearest_rank_index(n, 50), Some(n / 2));
    }
}
