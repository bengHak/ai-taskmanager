//! Read abtop's versioned CLI snapshot as an additional local observer.
//! Fields containing chat text, summaries and child command lines are skipped by serde.
use super::*;
#[derive(Deserialize)]
struct Report {
    sessions: Vec<Entry>,
    #[serde(default)]
    rate_limits: Vec<Limit>,
}
#[derive(Deserialize)]
struct Limit {
    source: String,
    five_hour_pct: Option<f64>,
    five_hour_resets_at: Option<i64>,
    five_hour_window_minutes: Option<u64>,
    seven_day_pct: Option<f64>,
    seven_day_resets_at: Option<i64>,
    seven_day_window_minutes: Option<u64>,
}
#[derive(Deserialize)]
struct Entry {
    agent_cli: String,
    session_id: String,
    pid: u32,
    status: Option<String>,
    project_name: Option<String>,
    cwd: Option<String>,
    model: Option<String>,
    git_branch: Option<String>,
    context_percent: Option<f64>,
    context_window: Option<u64>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
    cache_read_tokens: Option<u64>,
    #[serde(default)]
    tool_calls: Vec<Tool>,
    #[serde(default)]
    children: Vec<ChildPort>,
    git_added: Option<u32>,
    git_modified: Option<u32>,
    turn_count: Option<u32>,
    #[serde(default)]
    subagents: Vec<serde::de::IgnoredAny>,
}
#[derive(Deserialize)]
struct Tool {
    name: String,
}
#[derive(Deserialize)]
struct ChildPort {
    pid: u32,
    port: Option<u16>,
}
fn executable() -> Option<PathBuf> {
    let name = format!("abtop{}", std::env::consts::EXE_SUFFIX);
    std::env::current_exe()
        .ok()
        .map(|e| e.with_file_name(&name))
        .into_iter()
        .chain(base_home().map(|h| h.join(".cargo/bin").join(&name)))
        .chain(std::env::var_os("PATH").into_iter().flat_map(|p| {
            std::env::split_paths(&p)
                .map(|d| d.join(&name))
                .collect::<Vec<_>>()
        }))
        .find(|p| p.is_absolute() && p.is_file())
}
fn source(name: &str) -> Option<&'static str> {
    match name {
        "codex" => Some("Codex"),
        "claude" => Some("Claude Code"),
        "opencode" => Some("OpenCode"),
        _ => None,
    }
}
pub(super) fn supplement(
    candidates: &[Candidate],
    out: &mut BTreeMap<&'static str, ProviderRows>,
    cache: &mut Cache,
) -> Result<()> {
    if !candidates
        .iter()
        .any(|p| matches!(p.source, "Claude Code" | "Codex" | "OpenCode"))
    {
        return Ok(());
    }
    let Some(path) = executable() else {
        return Ok(());
    };
    let bytes = output(Command::new(path).arg("--json"))?;
    let report: Report = serde_json::from_slice(&bytes)?;
    let mut counts = BTreeMap::<u32, usize>::new();
    for entry in &report.sessions {
        *counts.entry(entry.pid).or_default() += 1;
    }
    for entry in report.sessions {
        let Some(source) = source(&entry.agent_cli) else {
            continue;
        };
        let Some(p) = candidates
            .iter()
            .find(|p| p.pid == entry.pid && p.source == source)
        else {
            continue;
        };
        if !valid_id(&entry.session_id) {
            continue;
        }
        let group = out.entry(source).or_default();
        group.present = true;
        group.abtop = true;
        let id = entry.session_id;
        let status = match entry.status.as_deref() {
            Some("Executing" | "Thinking") => AgentState::Working,
            Some("Waiting") => AgentState::Waiting,
            Some("RateLimited") => AgentState::Blocked,
            Some("Done") => AgentState::Done,
            _ => AgentState::Unknown,
        };
        let r = group.rows.entry(id.clone()).or_insert_with(|| {
            row(
                id.clone(),
                Some(status),
                label(entry.project_name.as_deref(), &id),
            )
        });
        if counts.get(&p.pid) == Some(&1) && p.managed.is_some() {
            r.orca_id = p.managed.clone();
        }
        if r.state.is_none() || r.state == Some(AgentState::Unknown) {
            r.state = Some(status);
        }
        let d = r.details.get_or_insert_with(Default::default);
        d.project = d.project.take().or(entry.cwd);
        if let Some(home) = &p.home {
            match source {
                "Codex" if d.codex_home.is_none() => {
                    d.codex_home = Some(home.clone());
                    d.parent_session_id = cache.codex_parent(home, &id);
                }
                "OpenCode" => {
                    if d.parent_session_id.is_none() || d.last_prompt.is_none() {
                        let (parent, prompt) = cache.opencode(home, &id);
                        if d.parent_session_id.is_none() {
                            d.parent_session_id = parent;
                        }
                        if d.last_prompt.is_none() {
                            d.last_prompt = prompt;
                        }
                    }
                }
                "Claude Code" if d.last_prompt.is_none() => {
                    d.last_prompt = cache.claude_code_prompt(home, d.project.as_deref(), &id);
                }
                _ => {}
            }
        }
        p.bind_conversation(d, &id, cache);
        d.model = d.model.take().or(entry.model.filter(|s| !s.is_empty()));
        d.branch = d
            .branch
            .take()
            .or(entry.git_branch.filter(|s| !s.is_empty()));
        d.input = d.input.or(entry.input_tokens);
        d.output = d.output.or(entry.output_tokens);
        d.total = d.total.or(entry.total_tokens);
        d.cached = d.cached.or(entry.cache_read_tokens);
        d.limit = d.limit.or(entry.context_window.filter(|n| *n > 0));
        if d.context.is_none()
            && let (Some(n), Some(pct)) = (d.limit, entry.context_percent)
        {
            d.context = Some((n as f64 * pct.clamp(0., 100.) / 100.).round() as u64);
        }
        d.git_added = entry.git_added;
        d.git_modified = entry.git_modified;
        d.turns = entry.turn_count;
        d.subagents = Some(entry.subagents.len());
        if d.last_operation.is_none()
            && let Some(tool) = entry.tool_calls.last()
        {
            d.last_operation = Some(format!(
                "{}{}",
                super::TOOL_CALL_OP_PREFIX,
                tool.name
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .take(80)
                    .collect::<String>()
            ));
        }
        if counts.get(&p.pid) == Some(&1) {
            d.process = Some(ProcessKey {
                pid: p.pid,
                start: p.start,
            });
            d.child_count = p.children.len();
            d.children = p.children.iter().take(80).cloned().collect();
            if d.ports.is_none() {
                d.ports = Some(
                    entry
                        .children
                        .iter()
                        .filter(|c| p.children.iter().any(|known| known.pid == c.pid))
                        .filter_map(|c| c.port)
                        .collect::<BTreeSet<_>>()
                        .into_iter()
                        .collect(),
                );
            }
        }
        if d.quotas.is_empty()
            && let Some(l) = report
                .rate_limits
                .iter()
                .find(|l| l.source == entry.agent_cli)
        {
            for (pct, min, reset) in [
                (
                    l.five_hour_pct,
                    l.five_hour_window_minutes.unwrap_or(300),
                    l.five_hour_resets_at,
                ),
                (
                    l.seven_day_pct,
                    l.seven_day_window_minutes.unwrap_or(10080),
                    l.seven_day_resets_at,
                ),
            ] {
                if let Some(used) = pct {
                    d.quotas.push(crate::telemetry::Quota {
                        minutes: min,
                        used,
                        resets_at: reset,
                    });
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_abtop_session_fields_with_private_content_omitted() {
        let report: Report = serde_json::from_value(serde_json::json!({
            "sessions": [{
                "agent_cli": "claude", "session_id": "fixture", "pid": 231,
                "status": "Waiting", "turn_count": 7, "context_window": 1000,
                "input_tokens": 310, "output_tokens": 21,
                "summary": {"any": "discarded"}, "chat_messages": "discarded",
                "tool_calls": [{"name": "Read", "arg": {"any": "discarded"}}],
                "children": [{"pid": 245, "port": 4141, "command": ["discarded"]}],
                "subagents": [{"name": "discarded"}]
            }],
            "rate_limits": [{"source": "claude", "five_hour_pct": 12.5}]
        }))
        .unwrap();
        let entry = &report.sessions[0];
        assert_eq!(source(&entry.agent_cli), Some("Claude Code"));
        assert_eq!(entry.output_tokens, Some(21));
        assert_eq!(entry.tool_calls[0].name, "Read");
        assert_eq!(entry.children[0].port, Some(4141));
        assert_eq!(report.rate_limits[0].five_hour_pct, Some(12.5));
    }
}
