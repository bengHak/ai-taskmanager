//! Offline, allowlisted projection of Tokscale 4.23.1's per-message parser.
mod warp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Write};
use std::path::PathBuf;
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
    ![
        "sk-",
        "sk_",
        "ghp_",
        "gho_",
        "github_pat_",
        "xoxb-",
        "bearer",
        "akia",
    ]
    .iter()
    .any(|prefix| value.to_ascii_lowercase().starts_with(prefix))
}
fn identifier(value: &str, allow_namespace: bool) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()
        && value.len() <= 200
        && !value.starts_with(['/', '~', '.'])
        && permitted(value)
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
    cache_write: i64,
    reasoning: Option<i64>,
    messages: i64,
    cost: Option<f64>,
    price: &'static str,
    aggregate: bool,
    unknown_requests: bool,
}

fn record<'a>(m: &'a UnifiedMessage, file_times: &std::collections::HashSet<i64>) -> Record<'a> {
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
            && !(matches!(m.client.as_str(), "codex" | "claude")
                && file_times.contains(&m.timestamp)))
        .then_some(m.timestamp),
        input: m.tokens.input,
        output: m.tokens.output,
        cache_read: m.tokens.cache_read,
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
            let path = session.path().join("conversations");
            if path.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                options
                    .scanner_settings
                    .extra_scan_paths
                    .entry("antigravity-cli".into())
                    .or_default()
                    .push(path);
            }
        }
    }
}

fn filesystem_timestamps(
    home: &str,
    options: &LocalParseOptions,
) -> std::collections::HashSet<i64> {
    let clients = vec!["codex".into(), "claude".into()];
    let scan = tokscale_core::scan_all_clients_with_scanner_settings(
        home,
        &clients,
        options.use_env_roots,
        &options.scanner_settings,
    );
    scan.files
        .iter()
        .flatten()
        .filter_map(|file| {
            let modified = file
                .metadata()
                .ok()?
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?;
            i64::try_from(modified.as_millis()).ok()
        })
        .collect()
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    tokscale_core::network::go_offline();
    let home_dir = std::env::var("AITM_TOKSCALE_HOME").ok();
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
    let timestamps = filesystem_timestamps(&home, &options);
    add_orca_conversations(&home, &mut options);
    let rows = tokio::runtime::Runtime::new()?
        .block_on(tokscale_core::parse_local_unified_messages(options))?;
    let mut output = io::BufWriter::new(io::stdout().lock());
    writeln!(output, "AITM usage events 1 / Tokscale 4.23.1")?;
    for row in rows
        .iter()
        .filter(|row| row.client.as_str() != "warp" && !tokscale_core::recovery::is_daily(row))
    {
        serde_json::to_writer(&mut output, &record(row, &timestamps))?;
        writeln!(output)?;
    }
    warp::write(
        &tokscale_core::paths::get_config_dir().join("warp-cache/usage.json"),
        &mut output,
    )?;
    output.flush()?;
    Ok(())
}

fn main() {
    if run().is_err() {
        // Parser diagnostics may contain source paths and must stay out of IPC.
        std::process::exit(1);
    }
}
