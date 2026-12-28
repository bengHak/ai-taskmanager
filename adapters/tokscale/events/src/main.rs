//! Offline, allowlisted projection of Tokscale 4.23.1's per-message parser.
mod codex_cache;
mod delta;
mod warp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
};
use tokscale_core::{
    LocalParseOptions, PathRoot, ScannerSettings, UnifiedMessage, sessions::EstimateStatus,
};

#[derive(Deserialize, Default)]
#[serde(default)]
struct Settings {
    scanner: ScannerSettings,
}

// IDs are provider data. Exclude credentials, paths, control characters and free text.
fn permitted(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    ![
        "sk-",
        "sk_",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "xox",
        "bearer",
        "akia",
        "aiza",
        "glpat-",
        "xai-",
        "eyj",
    ]
    .iter()
    .any(|prefix| lower.starts_with(prefix))
}
fn identifier(value: &str, allow_namespace: bool) -> Option<&str> {
    let value = value.trim();
    // Keep versioned model names such as Claude's @YYYYMMDD, never email addresses.
    if let Some((_, version)) = value.split_once('@')
        && !(allow_namespace && version.len() == 8 && version.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    (!value.is_empty()
        && value.len() <= 200
        && !value.starts_with(['/', '~', '.'])
        && value.split('/').all(permitted)
        && value
            .chars()
            .all(|c| c.is_alphanumeric() || "-_.:@".contains(c) || (allow_namespace && c == '/'))
        && !value.contains(":/")
        && !value.contains(".."))
    .then_some(value)
}

#[derive(Serialize)]
struct Record<'a> {
    client: &'a str,
    model: &'a str,
    provider: &'a str,
    session: Option<&'a str>,
    project: Option<(String, &'a str)>,
    at: Option<i64>,
    input: i64,
    output: i64,
    cache_read: i64,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    measured_zero_cache_read: bool,
    cache_write: i64,
    reasoning: Option<i64>,
    messages: i64,
    cost: Option<f64>,
    price: &'static str,
    aggregate: bool,
    unknown_requests: bool,
}

fn record<'a>(m: &'a UnifiedMessage, undated_guard: &UndatedFileGuard) -> Record<'a> {
    let aggregate = m.client.as_str() == "warp";
    let price = match m.estimate_status {
        EstimateStatus::Authoritative => "reported",
        EstimateStatus::CurrentEstimate => "estimated",
        EstimateStatus::PartialEstimate => "partial",
        EstimateStatus::StaleEstimate if m.cost > 0.0 => "stale",
        EstimateStatus::StaleEstimate => "unpriced",
        EstimateStatus::Unpriced => "unpriced",
    };
    let undated = tokscale_core::claude_desktop::is_undated_balance(m);
    let session = identifier(&m.session_id, false)
        .filter(|id| *id != "unknown")
        .map(|id| {
            // The full rollout filename is Tokscale's Codex session key. Its
            // documented timestamp/UUID form also identifies the native AITM thread.
            if m.client.as_str() == "codex"
                && let Some(stem) = id.strip_prefix("rollout-")
                && stem.len() == 56
                && stem.as_bytes()[19] == b'-'
                && let Some(uuid) = stem.get(20..)
                && uuid.bytes().enumerate().all(|(i, b)| {
                    if matches!(i, 8 | 13 | 18 | 23) {
                        b == b'-'
                    } else {
                        b.is_ascii_hexdigit()
                    }
                })
            {
                uuid
            } else {
                id
            }
        });
    let project = m.workspace_key.as_deref().and_then(|key| {
        // Basename only, including Windows-style keys on a Unix host.
        let leaf = key
            .trim_end_matches(['/', '\\'])
            .rsplit(['/', '\\'])
            .next()?;
        let leaf = if leaf.starts_with('-') {
            leaf.rsplit('-').next()?
        } else {
            leaf
        };
        let label = identifier(leaf, false).or_else(|| {
            (permitted(leaf)
                && leaf.len() <= 80
                && !leaf.is_empty()
                && leaf
                    .chars()
                    .all(|c| c.is_alphanumeric() || " ._-".contains(c)))
            .then_some(leaf)
        })?;
        Some((format!("{:x}", Sha256::digest(key.as_bytes())), label))
    });
    Record {
        client: identifier(&m.client, false).unwrap_or("unknown"),
        model: identifier(&m.model_id, true).unwrap_or("unknown"),
        provider: identifier(&m.provider_id, false).unwrap_or("unknown"),
        session: if aggregate || undated { None } else { session },
        project,
        at: (!aggregate
            && !undated
            && m.timestamp > 0
            && !m.date.is_empty()
            && !undated_guard.is_substituted_mtime(m))
        .then_some(m.timestamp),
        input: m.tokens.input,
        output: m.tokens.output,
        cache_read: m.tokens.cache_read,
        measured_zero_cache_read: undated_guard.codex.confirmed(m),
        cache_write: m.tokens.cache_write,
        // The normalized schema collapses a missing reasoning counter to zero.
        reasoning: (m.tokens.reasoning > 0).then_some(m.tokens.reasoning),
        messages: i64::from(m.message_count),
        cost: (price != "unpriced" && m.cost.is_finite() && m.cost >= 0.0).then_some(m.cost),
        price,
        aggregate,
        unknown_requests: false,
    }
}

fn orca_data_dirs(home: &str, use_env_roots: bool) -> Vec<PathBuf> {
    if use_env_roots
        && let Some(dir) = std::env::var_os("ORCA_DATA_DIR").filter(|dir| !dir.is_empty())
    {
        return vec![PathBuf::from(dir)];
    }
    // Follow Tokscale's profile isolation, including an explicit AITM_TOKSCALE_HOME.
    vec![
        PathBuf::from(PathRoot::AppData.resolve_with_env_strategy(home, use_env_roots))
            .join("orca"),
        #[cfg(windows)]
        PathBuf::from(home).join("AppData/Local/orca"),
        #[cfg(not(any(windows, target_os = "macos")))]
        PathBuf::from(PathRoot::XdgData.resolve_with_env_strategy(home, use_env_roots))
            .join("orca"),
    ]
}

fn push_unique_scan_path(options: &mut LocalParseOptions, client: &str, path: PathBuf) {
    if !path.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    let entry = options
        .scanner_settings
        .extra_scan_paths
        .entry(client.to_owned())
        .or_default();
    if !entry.contains(&path) {
        entry.push(path);
    }
}

fn add_claude_swap_sessions(sessions_root: &Path, options: &mut LocalParseOptions) {
    let Ok(sessions) = sessions_root.read_dir() else {
        return;
    };
    for session in sessions.flatten() {
        if !session.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        push_unique_scan_path(options, "claude", session.path().join("projects"));
    }
}

fn add_extra_provider_paths(home: &str, options: &mut LocalParseOptions) {
    let home_path = PathBuf::from(home);

    // XDG / alternate Claude Code project roots (mirrors CodexBar discovery).
    push_unique_scan_path(options, "claude", home_path.join(".config/claude/projects"));
    if options.use_env_roots
        && let Some(xdg_cfg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty())
    {
        push_unique_scan_path(
            options,
            "claude",
            PathBuf::from(xdg_cfg).join("claude/projects"),
        );
    }

    // claude-swap backup and XDG data session roots.
    add_claude_swap_sessions(&home_path.join(".claude-swap-backup/sessions"), options);
    let xdg_data =
        PathBuf::from(PathRoot::XdgData.resolve_with_env_strategy(home, options.use_env_roots));
    add_claude_swap_sessions(&xdg_data.join("claude-swap/sessions"), options);

    // Antigravity ACP conversation DBs under GEMINI_CLI_HOME (or ~/.gemini).
    let gemini_home = if options.use_env_roots
        && let Some(dir) = std::env::var_os("GEMINI_CLI_HOME").filter(|v| !v.is_empty())
    {
        PathBuf::from(dir)
    } else {
        home_path.join(".gemini")
    };
    push_unique_scan_path(
        options,
        "antigravity-cli",
        gemini_home.join("antigravity-acp/conversations"),
    );
}

// Orca gives each Antigravity CLI session its own app-data directory. Include
// historical sessions in the same scan as the standard CLI and IDE stores so
// Tokscale applies its usual file and response ID deduplication and pricing.
fn add_orca_conversations(home: &str, options: &mut LocalParseOptions) {
    for dir in orca_data_dirs(home, options.use_env_roots) {
        let Ok(sessions) = dir.join("agy-sessions").read_dir() else {
            continue;
        };
        for session in sessions.flatten() {
            if !session.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            push_unique_scan_path(
                options,
                "antigravity-cli",
                session.path().join("conversations"),
            );
        }
    }
}

/// Guards against Tokscale substituting a file's `mtime` when a Codex or Claude
/// JSONL usage line has no `"timestamp"` field, without nulling genuine JSONL
/// timestamps that happen to match the file's `mtime` to the millisecond.
#[derive(Default)]
struct UndatedFileGuard {
    by_mtime: HashMap<i64, Vec<(Option<String>, PathBuf)>>,
    claude_files: Vec<PathBuf>,
    codex: codex_cache::Sources,
    has_undated_cache: RefCell<HashMap<PathBuf, bool>>,
}

impl UndatedFileGuard {
    fn from_scan(home: &str, options: &LocalParseOptions) -> Self {
        let clients: Vec<String> = ["codex", "claude"]
            .into_iter()
            .filter(|client| {
                options
                    .clients
                    .as_ref()
                    .is_none_or(|ids| ids.iter().any(|id| id == client))
            })
            .map(str::to_owned)
            .collect();
        if clients.is_empty() {
            return Self::default();
        }
        let scan = tokscale_core::scan_all_clients_with_scanner_settings(
            home,
            &clients,
            options.use_env_roots,
            &options.scanner_settings,
        );
        let claude_files = scan.get(tokscale_core::ClientId::Claude).clone();
        let mut by_mtime: HashMap<i64, Vec<(Option<String>, PathBuf)>> = HashMap::new();
        let mut codex = codex_cache::Sources::default();
        for (client, file) in scan
            .files
            .into_iter()
            .enumerate()
            .flat_map(|(client, files)| files.into_iter().map(move |file| (client, file)))
        {
            let metadata = file.metadata();
            if client == tokscale_core::ClientId::Codex as usize {
                codex.register(&file, metadata.as_ref().ok());
            }
            let Ok(modified) = metadata.and_then(|m| m.modified()).and_then(|t| {
                t.duration_since(std::time::UNIX_EPOCH)
                    .map_err(io::Error::other)
            }) else {
                continue;
            };
            let Ok(ms) = i64::try_from(modified.as_millis()) else {
                continue;
            };
            let stem = file.file_stem().and_then(|s| s.to_str()).map(str::to_owned);
            by_mtime.entry(ms).or_default().push((stem, file));
        }
        Self {
            by_mtime,
            claude_files,
            codex,
            has_undated_cache: RefCell::new(HashMap::new()),
        }
    }

    fn is_substituted_mtime(&self, m: &UnifiedMessage) -> bool {
        if !matches!(m.client.as_str(), "codex" | "claude") {
            return false;
        }
        let Some(candidates) = self.by_mtime.get(&m.timestamp) else {
            return false;
        };
        let exact_stem: Vec<&PathBuf> = candidates
            .iter()
            .filter(|(stem, _)| stem.as_deref() == Some(m.session_id.as_str()))
            .map(|(_, p)| p)
            .collect();
        let to_check: Vec<&PathBuf> = if !exact_stem.is_empty() {
            exact_stem
        } else {
            candidates.iter().map(|(_, p)| p).collect()
        };
        to_check.into_iter().any(|path| self.file_has_undated(path))
    }

    fn file_has_undated(&self, path: &Path) -> bool {
        if let Some(&cached) = self.has_undated_cache.borrow().get(path) {
            return cached;
        }
        let result = inspect_file_for_undated_usage(path);
        self.has_undated_cache
            .borrow_mut()
            .insert(path.to_path_buf(), result);
        result
    }
}

fn json_has_timestamp(v: &serde_json::Value) -> bool {
    let check = |field: Option<&serde_json::Value>| match field {
        Some(serde_json::Value::String(s)) => !s.trim().is_empty(),
        Some(serde_json::Value::Number(n)) => {
            n.as_i64().is_some_and(|t| t > 0) || n.as_f64().is_some_and(|t| t > 0.0)
        }
        _ => false,
    };
    check(v.get("timestamp"))
        || check(v.pointer("/message/timestamp"))
        || check(v.pointer("/payload/timestamp"))
}

fn is_usage_jsonl_entry(v: &serde_json::Value) -> bool {
    // Codex token_count event
    if v.get("type").and_then(serde_json::Value::as_str) == Some("event_msg")
        && v.pointer("/payload/type")
            .and_then(serde_json::Value::as_str)
            == Some("token_count")
    {
        return true;
    }
    if v.pointer("/payload/info/last_token_usage")
        .is_some_and(serde_json::Value::is_object)
        || v.pointer("/payload/info/total_token_usage")
            .is_some_and(serde_json::Value::is_object)
    {
        return true;
    }
    // Claude assistant usage entry
    v.pointer("/message/usage")
        .or_else(|| v.get("usage"))
        .and_then(serde_json::Value::as_object)
        .is_some_and(|u| {
            u.contains_key("input_tokens")
                || u.contains_key("output_tokens")
                || u.contains_key("cache_read_input_tokens")
        })
}

fn inspect_file_for_undated_usage(path: &Path) -> bool {
    if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
        return false;
    }
    let Ok(file) = File::open(path) else {
        return false;
    };
    let reader = BufReader::new(file);
    for line in reader.lines().map_while(Result::ok) {
        if !line.contains("token_count")
            && !line.contains("token_usage")
            && !line.contains("\"usage\"")
        {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        if is_usage_jsonl_entry(&v) && !json_has_timestamp(&v) {
            return true;
        }
    }
    false
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    tokscale_core::network::go_offline();
    let home_dir = std::env::var("AITM_TOKSCALE_HOME").ok();
    let manifest = std::env::var_os("AITM_USAGE_MANIFEST")
        .map(
            |path| -> Result<delta::Manifest, Box<dyn std::error::Error>> {
                Ok(serde_json::from_reader(File::open(path)?)?)
            },
        )
        .transpose()?;
    let sidecar_path = std::env::var_os("AITM_WORKSPACE_SIDECAR");
    let settings =
        std::fs::File::open(tokscale_core::paths::get_config_dir().join("settings.json"))
            .ok()
            .and_then(|file| serde_json::from_reader::<_, Settings>(file).ok())
            .unwrap_or_default();
    let mut options = LocalParseOptions {
        use_env_roots: home_dir.is_none(),
        home_dir,
        scanner_settings: settings.scanner,
        ..Default::default()
    };
    // Codex and Claude can substitute a file's modification time when an
    // observation has no timestamp. Never assign those ambiguous instants to
    // a local day or hour, even if a genuine event coincides with the mtime.
    let home = tokscale_core::get_home_dir_string(&options.home_dir)?;
    add_extra_provider_paths(&home, &mut options);
    add_orca_conversations(&home, &mut options);
    if let Some(manifest) = &manifest
        && !manifest.paused.is_empty()
    {
        options.clients = Some(
            tokscale_core::ClientId::iter()
                .filter(|c| c.parse_local())
                .map(|c| c.as_str().to_owned())
                .chain(std::iter::once("synthetic".to_owned()))
                .filter(|id| !manifest.paused.contains(id))
                .collect(),
        );
    }
    let undated_guard = UndatedFileGuard::from_scan(&home, &options);
    let (rows, pending) = tokio::runtime::Runtime::new()?.block_on(
        tokscale_core::parse_local_unified_messages_deferred(options.clone()),
    )?;
    // The parser cache is disposable. Overlap its independent shard writes
    // with projection, but always join it before declaring the scan complete.
    let save = std::thread::spawn(move || pending.persist());
    if let Some(sidecar) = sidecar_path {
        write_workspace_sidecar(Path::new(&sidecar), &undated_guard.claude_files, &rows)?;
    }
    let mut output = io::BufWriter::new(io::stdout().lock());
    if let Some(manifest) = &manifest {
        delta::write(manifest, &rows, &undated_guard, &mut output)?;
    } else {
        writeln!(output, "AITM usage events 1 / Tokscale 4.23.1")?;
        for row in rows
            .iter()
            .filter(|row| row.client.as_str() != "warp" && !tokscale_core::recovery::is_daily(row))
        {
            serde_json::to_writer(&mut output, &record(row, &undated_guard))?;
            writeln!(output)?;
        }
    }
    if !manifest.as_ref().is_some_and(|m| m.paused.contains("warp")) {
        warp::write(
            &tokscale_core::paths::get_config_dir().join("warp-cache/usage.json"),
            &mut output,
        )?;
    }
    save.join().map_err(|_| "usage cache worker stopped")?;
    if manifest.as_ref().is_some_and(|m| m.stream) {
        writeln!(output, "complete")?;
    }
    output.flush()?;
    Ok(())
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum SidecarLine<'a> {
    Workspace {
        key_hash: String,
        raw_key: &'a str,
    },
    Session {
        client: &'a str,
        session_id: &'a str,
        raw_cwd: &'a str,
        git_branch: Option<&'a str>,
        slug_hash: Option<String>,
    },
}

/// Write daemon-private workspace & Claude real-`cwd` mappings to the caller-supplied
/// sidecar path. Never touches stdout or exported reports.
fn write_workspace_sidecar(
    path: &Path,
    claude_files: &[PathBuf],
    rows: &[UnifiedMessage],
) -> Result<(), Box<dyn std::error::Error>> {
    let file = File::create(path)?;
    let mut out = io::BufWriter::new(file);
    let mut seen_keys = HashSet::<&str>::new();
    let mut seen_sessions = HashSet::<(&str, &str)>::new();

    for m in rows {
        if m.client.as_str() == "warp" {
            continue;
        }
        let Some(raw_key) = m.workspace_key.as_deref() else {
            continue;
        };
        if seen_keys.insert(raw_key) {
            let key_hash = format!("{:x}", Sha256::digest(raw_key.as_bytes()));
            serde_json::to_writer(&mut out, &SidecarLine::Workspace { key_hash, raw_key })?;
            writeln!(out)?;
        }
        let client = identifier(&m.client, false).unwrap_or("unknown");
        if client != "claude"
            && let Some(session_id) = normalized_session_id(m)
            && seen_sessions.insert((client, session_id))
        {
            serde_json::to_writer(
                &mut out,
                &SidecarLine::Session {
                    client,
                    session_id,
                    raw_cwd: raw_key,
                    git_branch: None,
                    slug_hash: None,
                },
            )?;
            writeln!(out)?;
        }
    }

    // Claude Code stores raw `cwd` and `gitBranch` inside each session JSONL,
    // whereas `tokscale-core` puts the lossy project directory slug in `workspace_key`.
    // Scan only the first 64 KiB of each Claude JSONL to capture exact `cwd` + `gitBranch`.
    {
        let mut seen_claude_sessions =
            HashMap::<String, (String, Option<String>, Option<String>)>::new();
        for file_path in claude_files {
            if let Some((session_id, cwd, branch, slug_hash)) =
                read_claude_jsonl_workspace(file_path)
            {
                seen_claude_sessions
                    .entry(session_id)
                    .or_insert((cwd, branch, slug_hash));
            }
        }
        for (session_id, (cwd, branch, slug_hash)) in &seen_claude_sessions {
            serde_json::to_writer(
                &mut out,
                &SidecarLine::Session {
                    client: "claude",
                    session_id,
                    raw_cwd: cwd,
                    git_branch: branch.as_deref(),
                    slug_hash: slug_hash.clone(),
                },
            )?;
            writeln!(out)?;
        }
    }

    out.flush()?;
    Ok(())
}

fn normalized_session_id(m: &UnifiedMessage) -> Option<&str> {
    let id = identifier(&m.session_id, false).filter(|id| *id != "unknown")?;
    if m.client.as_str() == "codex"
        && let Some(stem) = id.strip_prefix("rollout-")
        && stem.len() == 56
        && stem.as_bytes()[19] == b'-'
        && let Some(uuid) = stem.get(20..)
        && uuid.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
    {
        Some(uuid)
    } else {
        Some(id)
    }
}

#[derive(Deserialize)]
struct ClaudeHeaderEntry {
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    cwd: Option<String>,
    #[serde(rename = "gitBranch")]
    git_branch: Option<String>,
}

fn read_claude_jsonl_workspace(
    path: &Path,
) -> Option<(String, String, Option<String>, Option<String>)> {
    const MAX_PREFIX_BYTES: u64 = 64 * 1024;
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file.take(MAX_PREFIX_BYTES));
    let slug_hash =
        claude_slug_from_path(path).map(|slug| format!("{:x}", Sha256::digest(slug.as_bytes())));
    let file_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .and_then(|s| identifier(s, false))
        .map(str::to_owned);

    let mut found_session = None;
    let mut found_cwd = None;
    let mut found_branch = None;

    for line in reader.lines().take(32).map_while(Result::ok) {
        if !line.contains("\"cwd\"") && !line.contains("\"gitBranch\"") {
            continue;
        }
        let Ok(entry) = serde_json::from_str::<ClaudeHeaderEntry>(&line) else {
            continue;
        };
        if found_session.is_none() {
            found_session = entry
                .session_id
                .as_deref()
                .and_then(|id| identifier(id, false))
                .map(str::to_owned);
        }
        if found_cwd.is_none() {
            found_cwd = entry
                .cwd
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty());
        }
        if found_branch.is_none() {
            found_branch = entry
                .git_branch
                .map(|b| b.trim().to_owned())
                .filter(|b| !b.is_empty());
        }
        if found_cwd.is_some() && found_branch.is_some() && found_session.is_some() {
            break;
        }
    }

    let cwd = found_cwd?;
    let session_id = found_session.or(file_stem)?;
    Some((session_id, cwd, found_branch, slug_hash))
}

fn claude_slug_from_path(path: &Path) -> Option<String> {
    let parts: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    for win in parts.windows(2).rev() {
        if win[0] == "projects" && !win[1].is_empty() {
            return Some(win[1].clone());
        }
    }
    None
}

fn main() {
    if run().is_err() {
        // Parser diagnostics may contain source paths and must stay out of IPC.
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn identifiers_exclude_emails_paths_and_namespaced_secrets() {
        for value in [
            "owner@example.test",
            "file:///private/profile",
            r"C:\private\profile",
            "provider/ghs_fixture",
            "xai-fixture",
        ] {
            assert_eq!(identifier(value, false), None);
            assert_eq!(identifier(value, true), None);
        }
        let model = "anthropic/claude-sonnet@20241022";
        assert_eq!(identifier(model, true), Some(model));
    }

    fn varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn ld_field(field_num: u64, bytes: &[u8], out: &mut Vec<u8>) {
        varint((field_num << 3) | 2, out);
        varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    fn varint_field(field_num: u64, val: u64, out: &mut Vec<u8>) {
        varint(field_num << 3, out);
        varint(val, out);
    }

    fn create_agy_db(
        path: &Path,
        workspace_uri: &str,
        created_sec: u64,
        model: &str,
        response_id: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // trajectory_metadata_blob: #1.{#1: workspace_uri}, #2.{#1: created_sec}
        let mut folder = Vec::new();
        ld_field(1, workspace_uri.as_bytes(), &mut folder);
        let mut ts = Vec::new();
        varint_field(1, created_sec, &mut ts);
        let mut traj = Vec::new();
        ld_field(1, &folder, &mut traj);
        ld_field(2, &ts, &mut traj);

        // gen_metadata: #1 (chatModel) -> #4 (usage: #2 input, #3 output, #10 resp_out, #11 response_id), #9 (#4 timestamp), #19 model
        let mut usage = Vec::new();
        varint_field(2, input_tokens, &mut usage);
        varint_field(3, output_tokens, &mut usage);
        varint_field(10, output_tokens, &mut usage);
        ld_field(11, response_id.as_bytes(), &mut usage);

        let mut gen_time = Vec::new();
        ld_field(4, &ts, &mut gen_time);

        let mut chat = Vec::new();
        ld_field(4, &usage, &mut chat);
        ld_field(9, &gen_time, &mut chat);
        ld_field(19, model.as_bytes(), &mut chat);

        let mut gen_blob = Vec::new();
        ld_field(1, &chat, &mut gen_blob);

        let hex = |b: &[u8]| -> String { b.iter().map(|byte| format!("{byte:02x}")).collect() };
        let sql = format!(
            "CREATE TABLE trajectory_metadata_blob (data BLOB); \
             CREATE TABLE gen_metadata (idx INTEGER, data BLOB); \
             CREATE TABLE steps (step_type INTEGER, metadata BLOB); \
             INSERT INTO trajectory_metadata_blob VALUES (X'{}'); \
             INSERT INTO gen_metadata VALUES (0, X'{}');",
            hex(&traj),
            hex(&gen_blob),
        );
        let status = Command::new("sqlite3")
            .arg(path)
            .arg(&sql)
            .status()
            .or_else(|_| {
                let py = if cfg!(windows) { "python" } else { "python3" };
                Command::new(py)
                    .args([
                        "-c",
                        "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); c.executescript(sys.argv[2]); c.close()",
                    ])
                    .arg(path)
                    .arg(&sql)
                    .status()
            })
            .expect("sqlite3 or python available");
        assert!(status.success(), "sqlite fixture build failed");
    }

    #[test]
    fn scans_orca_agy_sessions_extracts_workspace_and_deduplicates() {
        tokscale_core::network::go_offline();
        let dir = std::env::temp_dir().join(format!(
            "aitm-orca-agy-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.to_string_lossy().into_owned();
        let std_db = dir.join(".gemini/antigravity-cli/conversations/conv-shared.db");
        let orca_app_data =
            PathBuf::from(PathRoot::AppData.resolve_with_env_strategy(&home, false))
                .join("orca/agy-sessions");
        let orca_dup_db = orca_app_data.join("sess-a/conversations/conv-shared.db");
        let orca_only_db = orca_app_data.join("sess-b/conversations/conv-orca-only.db");

        create_agy_db(
            &std_db,
            "file:///Users/dev/code/ai-taskmanager",
            1_765_800_000,
            "gemini-4-neon",
            "resp-shared-1",
            1000,
            200,
        );
        // Same response_id copied in an Orca session home must be deduplicated by Tokscale!
        create_agy_db(
            &orca_dup_db,
            "file:///Users/dev/code/ai-taskmanager",
            1_765_800_000,
            "gemini-4-neon",
            "resp-shared-1",
            1000,
            200,
        );
        // Distinct Orca-only Antigravity conversation must be picked up with workspace URI.
        create_agy_db(
            &orca_only_db,
            "file:///Users/dev/orca/workspaces/ai-taskmanager/feat-agy",
            1_765_800_300,
            "claude-sonnet-4-6",
            "resp-orca-2",
            500,
            150,
        );

        let mut options = LocalParseOptions {
            use_env_roots: false,
            home_dir: Some(home.clone()),
            ..Default::default()
        };
        add_orca_conversations(&home, &mut options);
        let all = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tokscale_core::parse_local_unified_messages(options.clone()))
            .unwrap();
        let agy_rows: Vec<&UnifiedMessage> = all
            .iter()
            .filter(|m| m.client.as_str() == "antigravity-cli")
            .collect();
        assert_eq!(
            agy_rows.len(),
            2,
            "shared response_id must deduplicate while Orca-only db is included: {agy_rows:?}"
        );
        assert!(agy_rows.iter().any(|m| {
            m.session_id.as_str() == "conv-shared"
                && m.model_id.as_str() == "gemini-4-neon"
                && m.workspace_key.as_deref() == Some("/Users/dev/code/ai-taskmanager")
        }));
        assert!(agy_rows.iter().any(|m| {
            m.session_id.as_str() == "conv-orca-only"
                && m.model_id.as_str() == "claude-sonnet-4-6"
                && m.workspace_key.as_deref()
                    == Some("/Users/dev/orca/workspaces/ai-taskmanager/feat-agy")
        }));

        // Verify sidecar records raw workspaces while Record projection strips absolute paths!
        let sidecar = dir.join("sidecar.jsonl");
        write_workspace_sidecar(&sidecar, &[], &all).unwrap();
        let sidecar_text = std::fs::read_to_string(&sidecar).unwrap();
        assert!(sidecar_text.contains("/Users/dev/code/ai-taskmanager"));
        assert!(sidecar_text.contains("/Users/dev/orca/workspaces/ai-taskmanager/feat-agy"));
        assert!(sidecar_text.contains("conv-orca-only"));

        let empty_guard = UndatedFileGuard::default();
        for m in &all {
            let rec = serde_json::to_string(&record(m, &empty_guard)).unwrap();
            assert!(!rec.contains("/Users/dev"), "path leaked to stdout: {rec}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scans_xdg_claude_claude_swap_and_antigravity_acp_without_path_leaks() {
        tokscale_core::network::go_offline();
        let dir = std::env::temp_dir().join(format!(
            "aitm-extra-paths-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.to_string_lossy().into_owned();

        let xdg_claude = dir.join(".config/claude/projects/-Users-dev-xdg/sess-xdg.jsonl");
        std::fs::create_dir_all(xdg_claude.parent().unwrap()).unwrap();
        std::fs::write(
            &xdg_claude,
            concat!(
                "{\"type\":\"assistant\",\"sessionId\":\"sess-xdg\",\"cwd\":\"/Users/dev/xdg\",",
                "\"timestamp\":\"2026-12-15T10:00:00.000Z\",\"message\":{\"id\":\"m-xdg\",",
                "\"model\":\"claude-sonnet-4-6\",\"usage\":{\"input_tokens\":100,\"output_tokens\":25}}}\n"
            ),
        )
        .unwrap();

        let swap_claude = dir
            .join(".claude-swap-backup/sessions/slot-1/projects/-Users-dev-swap/sess-swap.jsonl");
        std::fs::create_dir_all(swap_claude.parent().unwrap()).unwrap();
        std::fs::write(
            &swap_claude,
            concat!(
                "{\"type\":\"assistant\",\"sessionId\":\"sess-swap\",\"cwd\":\"/Users/dev/swap\",",
                "\"timestamp\":\"2026-12-15T11:00:00.000Z\",\"message\":{\"id\":\"m-swap\",",
                "\"model\":\"claude-opus-4-6\",\"usage\":{\"input_tokens\":200,\"output_tokens\":50}}}\n"
            ),
        )
        .unwrap();

        let acp_db = dir.join(".gemini/antigravity-acp/conversations/conv-acp.db");
        create_agy_db(
            &acp_db,
            "file:///Users/dev/acp-repo",
            1_765_800_600,
            "gemini-4-carbon",
            "resp-acp-1",
            300,
            75,
        );

        let mut options = LocalParseOptions {
            use_env_roots: false,
            home_dir: Some(home.clone()),
            ..Default::default()
        };
        add_extra_provider_paths(&home, &mut options);
        let all = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tokscale_core::parse_local_unified_messages(options.clone()))
            .unwrap();
        let guard = UndatedFileGuard::from_scan(&home, &options);

        assert!(
            all.iter()
                .any(|m| m.client.as_str() == "claude" && m.session_id.as_str() == "sess-xdg"),
            "missing ~/.config/claude/projects session: {all:?}"
        );
        assert!(
            all.iter()
                .any(|m| m.client.as_str() == "claude" && m.session_id.as_str() == "sess-swap"),
            "missing ~/.claude-swap-backup session: {all:?}"
        );
        assert!(
            all.iter()
                .any(|m| m.client.as_str() == "antigravity-cli"
                    && m.session_id.as_str() == "conv-acp"),
            "missing ~/.gemini/antigravity-acp session: {all:?}"
        );

        for m in &all {
            let rec = serde_json::to_string(&record(m, &guard)).unwrap();
            assert!(!rec.contains("/Users/dev"), "path leaked to stdout: {rec}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undated_guard_preserves_genuine_timestamps_matching_mtime_and_nulls_undated_files() {
        tokscale_core::network::go_offline();
        let dir = std::env::temp_dir().join(format!(
            "aitm-mtime-guard-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.to_string_lossy().into_owned();
        let sessions = dir.join(".codex/sessions");
        std::fs::create_dir_all(&sessions).unwrap();

        // 1. Dated Codex file whose explicit JSONL timestamp matches its file mtime to the ms.
        let dated = sessions.join("dated-matching-mtime.jsonl");
        let ts_sec = 1_765_800_000i64;
        std::fs::write(
            &dated,
            concat!(
                "{\"type\":\"turn_context\",\"timestamp\":\"2025-12-15T12:00:00.000Z\",\"payload\":{\"model\":\"gpt-5\"}}\n",
                "{\"type\":\"event_msg\",\"timestamp\":\"2025-12-15T12:00:00.000Z\",\"payload\":{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"input_tokens\":50,\"output_tokens\":10}}}}\n"
            ),
        )
        .unwrap();
        let mtime = std::time::UNIX_EPOCH + std::time::Duration::from_secs(ts_sec as u64);
        let file_dated = std::fs::OpenOptions::new()
            .write(true)
            .open(&dated)
            .unwrap();
        file_dated.set_modified(mtime).unwrap();

        // 2. Undated Codex file with no timestamp field (tokscale substitutes file mtime).
        let undated = sessions.join("no-event-date.jsonl");
        std::fs::write(
            &undated,
            concat!(
                "{\"type\":\"turn_context\",\"payload\":{\"model\":\"gpt-5\"}}\n",
                "{\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"last_token_usage\":{\"input_tokens\":17,\"output_tokens\":5}}}}\n"
            ),
        )
        .unwrap();
        let file_undated = std::fs::OpenOptions::new()
            .write(true)
            .open(&undated)
            .unwrap();
        file_undated.set_modified(mtime).unwrap();

        let options = LocalParseOptions {
            use_env_roots: false,
            home_dir: Some(home.clone()),
            ..Default::default()
        };
        let guard = UndatedFileGuard::from_scan(&home, &options);
        let all = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(tokscale_core::parse_local_unified_messages(options))
            .unwrap();

        let dated_msg = all
            .iter()
            .find(|m| m.session_id.as_str() == "dated-matching-mtime")
            .expect("dated message parsed");
        let undated_msg = all
            .iter()
            .find(|m| m.session_id.as_str() == "no-event-date")
            .expect("undated message parsed");

        // Ensure mtime really matched the dated event timestamp!
        assert_eq!(dated_msg.timestamp, ts_sec * 1000);
        assert_eq!(undated_msg.timestamp, ts_sec * 1000);

        let dated_rec = record(dated_msg, &guard);
        let undated_rec = record(undated_msg, &guard);
        assert_eq!(
            dated_rec.at,
            Some(ts_sec * 1000),
            "genuine timestamp equal to mtime must NOT be dropped"
        );
        assert_eq!(
            undated_rec.at, None,
            "undated file substituted from mtime must stay None"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
