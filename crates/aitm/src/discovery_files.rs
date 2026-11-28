//! Identify sessions from client-owned transcripts and per-session files.
use super::{Candidate, env_path, valid_id};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use sysinfo::Process;

pub(super) fn client(process: &Process, executable: &str) -> Option<&'static str> {
    fn client_id(exe: &str) -> Option<&str> {
        Some(match exe {
            "antigravity-language-server" => "antigravity-extension",
            "auggie" => "augment",
            "copilot" => "copilot",
            "grok" | "grok-build" => "grok",
            "kimi" | "kimi-code" => "kimi",
            "kiro-cli" | "kiro-cli-chat" => "kiro",
            "omo" | "omo-ai" => "senpi",
            "open-code-review" => "opencodereview",
            "qoder" | "qodercli" => "qoder",
            "aside" | "cline" | "commandcode" | "codebuddy" | "cursor" | "droid" | "dsh" | "fx"
            | "gemini" | "gjc" | "jcode" | "junie" | "muse" | "mux" | "omp" | "pi"
            | "prime-agent" | "qwen" | "openclaw" | "proma" | "senpi" | "vibe" | "workbuddy"
            | "zcode" => exe,
            "openclaw-gateway" => "openclaw",
            _ => return None,
        })
    }
    let id = if matches!(executable, "node" | "bun") {
        let arg = Path::new(process.cmd().get(1)?);
        client_id(arg.file_name()?.to_str()?)?
    } else {
        client_id(executable)?
    };
    crate::monitor_clients::source(id)
}

pub(super) fn roots(process: &Process, source: &str, home: Option<&Path>) -> Vec<PathBuf> {
    let roots: &[(&str, &str)] = match source {
        "Cline" => &[
            ("CLINE_SESSION_DATA_DIR=", ""),
            ("CLINE_DATA_DIR=", "sessions"),
            ("CLINE_DIR=", "data/sessions"),
        ],
        "DeepSeek Harness" => &[("DSH_HOME=", "sessions")],
        "Gemini CLI" => &[("GEMINI_CLI_HOME=", "tmp")],
        "Gajae-Code" => &[
            ("GJC_CODING_AGENT_DIR=", "sessions"),
            ("GJC_CONFIG_DIR=", "sessions"),
            ("XDG_DATA_HOME=", "gjc/sessions"),
        ],
        "Grok Build" => &[("GROK_HOME=", "sessions")],
        "Jcode" => &[("JCODE_HOME=", "sessions")],
        "Kimi CLI" => &[("KIMI_CODE_HOME=", "sessions")],
        "Muse Code" => &[("XDG_DATA_HOME=", "muse/sessions")],
        "OpenClaw" => &[("OPENCLAW_STATE_DIR=", "agents")],
        "Pi" => &[("PI_CODING_AGENT_DIR=", "sessions")],
        "Prime Agent" => &[
            ("PRIME_AGENT_SESSION_DIR=", ""),
            ("PRIME_AGENT_CODING_AGENT_SESSION_DIR=", ""),
            ("PRIME_AGENT_CODING_AGENT_DIR=", "sessions"),
        ],
        "Qoder" => &[
            ("QODER_CONFIG_DIR=", "projects"),
            ("QODERCN_CONFIG_DIR=", "projects"),
        ],
        "Senpi (OmO Native)" => &[("SENPI_CODING_AGENT_DIR=", "sessions")],
        "Mistral Vibe" => &[("VIBE_HOME=", "logs/session")],
        _ => &[],
    };
    let mut paths: Vec<_> = home
        .into_iter()
        .flat_map(|home| {
            default_roots(source)
                .iter()
                .map(move |root| home.join(root))
        })
        .chain(roots.iter().filter_map(|(key, suffix)| {
            let root = PathBuf::from(env_path(process, key)?);
            root.is_absolute().then(|| root.join(suffix))
        }))
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

fn default_roots(source: &str) -> &[&str] {
    match source {
        "Antigravity IDE Extension" => &[".gemini/antigravity/conversations"],
        "Aside" => &[".aside/u"],
        "Augment Code" => &[".augment/sessions"],
        "Cline" => &[".cline/data/sessions"],
        "CodeBuddy" => &[".codebuddy/projects"],
        "Command Code" => &[".commandcode/projects"],
        "Copilot CLI" => &[".copilot/session-state"],
        "Cursor IDE" => &[".cursor/projects"],
        "DeepSeek Harness" => &[".dsh/sessions"],
        "Droid" => &[".factory/sessions"],
        "Fx" => &[".fx/sessions"],
        "Gemini CLI" => &[".gemini/tmp"],
        "Gajae-Code" => &[".gjc/agent/sessions", ".local/share/gjc/sessions"],
        "Grok Build" => &[".grok/sessions"],
        "Jcode" => &[".jcode/sessions"],
        "Junie" => &[".junie/sessions"],
        "Kimi CLI" => &[".kimi/sessions", ".kimi-code/sessions"],
        "Kiro" => &[".kiro/sessions/cli"],
        "Muse Code" => &[".local/share/muse/sessions"],
        "Mux" => &[".mux/sessions"],
        "Oh My Pi" => &[".omp/agent/sessions"],
        "OpenClaw" => &[
            ".openclaw/agents",
            ".clawdbot/agents",
            ".moltbot/agents",
            ".moldbot/agents",
        ],
        "OpenCodeReview" => &[".opencodereview/sessions"],
        "Pi" => &[".pi/agent/sessions"],
        "Prime Agent" => &[".prime/agent/sessions"],
        "Proma" => &[
            ".proma/sdk-config/sessions",
            ".proma-dev/sdk-config/sessions",
        ],
        "Qoder" => &[".qoder/projects", ".qoder-cn/projects"],
        "Qwen CLI" => &[".qwen/projects"],
        "Senpi (OmO Native)" => &[".senpi/agent/sessions", ".omo/agent/sessions"],
        "Mistral Vibe" => &[".vibe/logs/session"],
        "WorkBuddy" => &[".workbuddy/projects", ".workbuddy-ai/projects"],
        "ZCode" => &[".zcode/projects"],
        _ => &[],
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(super) fn session(candidate: &Candidate, path: &Path) -> Option<String> {
    candidate
        .session_roots
        .iter()
        .find_map(|root| session_path(candidate.source, path.strip_prefix(root).ok()?))
        .map(str::to_owned)
}

pub(super) fn recent_sessions(
    candidates: &[Candidate],
    orca_sources: &BTreeSet<&str>,
) -> BTreeMap<&'static str, BTreeMap<String, i64>> {
    const RECENT: Duration = Duration::from_secs(120);
    const ENTRIES_PER_ROOT: usize = 1500;
    const ROWS_PER_SOURCE: usize = 20;
    let now = SystemTime::now();
    let mut roots = BTreeMap::new();
    for p in candidates
        .iter()
        .filter(|p| !orca_sources.contains(p.source))
    {
        for root in &p.session_roots {
            // These stores only attribute aggregate usage. A file already held by a client
            // can identify a session, but scanning the usage store can surface cached imports.
            if matches!(p.source, "Fx" | "Mux") {
                continue;
            }
            roots
                .entry((p.source, root))
                .and_modify(|start: &mut u64| *start = (*start).min(p.start))
                .or_insert(p.start);
        }
    }
    let mut found = BTreeMap::<_, BTreeMap<String, i64>>::new();
    for ((source, root), start) in roots {
        let mut budget = ENTRIES_PER_ROOT;
        let mut dirs = vec![(root.to_path_buf(), 0)];
        while budget > 0
            && let Some((path, depth)) = dirs.pop()
        {
            let Ok(entries) = fs::read_dir(path) else {
                continue;
            };
            for entry in entries.take(budget) {
                budget -= 1;
                let Ok(entry) = entry else { continue };
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if kind.is_dir() && depth < 6 {
                    dirs.push((path, depth + 1));
                    continue;
                }
                if !kind.is_file() {
                    continue;
                }
                let Some(id) = path
                    .strip_prefix(root)
                    .ok()
                    .and_then(|path| session_path(source, path))
                else {
                    continue;
                };
                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                let Ok(modified) = metadata.modified() else {
                    continue;
                };
                let Ok(since_epoch) = modified.duration_since(UNIX_EPOCH) else {
                    continue;
                };
                if metadata.len() == 0
                    || since_epoch.as_secs() < start
                    || !now.duration_since(modified).is_ok_and(|age| age <= RECENT)
                {
                    continue;
                }
                let at = since_epoch.as_millis() as i64;
                found
                    .entry(source)
                    .or_default()
                    .entry(id.into())
                    .and_modify(|before| *before = (*before).max(at))
                    .or_insert(at);
            }
        }
    }
    for rows in found
        .values_mut()
        .filter(|rows| rows.len() > ROWS_PER_SOURCE)
    {
        let mut newest = std::mem::take(rows).into_iter().collect::<Vec<_>>();
        newest.sort_by_key(|(_, at)| std::cmp::Reverse(*at));
        rows.extend(newest.into_iter().take(ROWS_PER_SOURCE));
    }
    found
}

fn session_path<'a>(source: &str, path: &'a Path) -> Option<&'a str> {
    let file = path.file_name()?.to_str()?;
    let stem = path.file_stem()?.to_str()?;
    let ext = path.extension()?.to_str()?;
    let folder = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|n| n.to_str());
    let grandparent = path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|n| n.to_str());
    let jsonl = ext == "jsonl";
    let id = match source {
        "Antigravity IDE Extension" if ext == "db" && uuid::Uuid::parse_str(stem).is_ok() => {
            Some(stem)
        }
        "Aside" if file == "messages.jsonl" && grandparent == Some("sessions") => folder,
        "Augment Code" if ext == "json" => Some(stem),
        "Cline" => file.strip_suffix(".messages.json"),
        "CodeBuddy" if jsonl => Some(stem),
        "Command Code" if jsonl => Some(stem),
        "Copilot CLI" if file == "events.jsonl" => folder,
        "Cursor IDE"
            if jsonl
                && (folder == Some("agent-transcripts")
                    || (grandparent == Some("agent-transcripts") && folder == Some(stem)))
                && uuid::Uuid::parse_str(stem).is_ok() =>
        {
            Some(stem)
        }
        "DeepSeek Harness" => {
            let log = file.strip_suffix(".zstd").unwrap_or(file);
            (log == "session.jsonl"
                || log
                    .strip_prefix("session.v")
                    .and_then(|v| v.strip_suffix(".jsonl"))
                    .is_some_and(|version| {
                        !version.is_empty() && version.bytes().all(|byte| byte.is_ascii_digit())
                    }))
            .then_some(folder)
            .flatten()
        }
        "Droid" if jsonl => Some(stem),
        "Fx" if file == "usage-v2.json" => folder,
        "Gemini CLI"
            if ext == "json" && folder == Some("chats") && stem.starts_with("session-") =>
        {
            Some(stem)
        }
        "Gajae-Code" if jsonl => Some(session_stem(stem)),
        "Grok Build" if file == "updates.jsonl" => folder,
        "Jcode" if file.starts_with("session_") => file
            .strip_suffix(".journal.jsonl")
            .or_else(|| file.strip_suffix(".json")),
        "Junie" if file == "events.jsonl" => folder,
        "Kimi CLI" if file == "wire.jsonl" => folder,
        "Kiro" if matches!(ext, "json" | "jsonl") => Some(stem),
        "Muse Code" if file == "session.jsonl" => folder,
        "Mux" if file == "session-usage.json" => folder,
        "Oh My Pi" if jsonl => Some(session_stem(stem)),
        "OpenClaw" if jsonl && folder == Some("sessions") => Some(stem),
        "OpenCodeReview" if jsonl => Some(stem),
        "Pi" if jsonl => Some(session_stem(stem)),
        "Prime Agent" if jsonl => Some(session_stem(stem)),
        "Proma" if jsonl => Some(session_stem(stem)),
        "Qoder" if jsonl => Some(stem),
        "Qwen CLI" if jsonl && folder == Some("chats") => Some(stem),
        "Senpi (OmO Native)" if jsonl => Some(session_stem(stem)),
        "Mistral Vibe" if matches!(file, "meta.json" | "messages.jsonl") => folder,
        "WorkBuddy" if jsonl => Some(stem),
        "ZCode" if jsonl => Some(stem),
        _ => None,
    }?;
    valid_id(id).then_some(id)
}

fn session_stem(stem: &str) -> &str {
    stem.rsplit_once('_')
        .map(|(_, id)| id)
        .filter(|id| uuid::Uuid::parse_str(id).is_ok())
        .unwrap_or(stem)
}
