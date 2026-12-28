//! Private helper protocol. The caller supplies only fingerprints from its
//! committed history. A failed scan never advances that checkpoint.
use super::*;
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub(super) struct Manifest {
    #[serde(default)]
    pub(super) stream: bool,
    known: HashMap<String, String>,
    pub(super) paused: HashSet<String>,
}

fn digest(value: impl Serialize) -> String {
    let mut hash = Sha256::new();
    serde_json::to_writer(&mut hash, &value).expect("serializable usage key");
    format!("{:x}", hash.finalize())
}

// Some clients replay a response in multiple files. Keep those together
// even if a different file wins Tokscale's cross-file deduplication later.
fn group(m: &UnifiedMessage) -> (&str, &str) {
    let client = m.client.as_str();
    let session = match client {
        "antigravity" | "antigravity-cli" | "antigravity-extension" => "",
        _ => normalized_session_id(m).unwrap_or(""),
    };
    (client, session)
}

fn identity(m: &UnifiedMessage, r: &Record<'_>) -> String {
    // Older Codex token_count keys embed counters, so a correction at
    // the same timestamp must update the observation rather than add it.
    if m.client.as_str() == "codex"
        && r.at.is_some()
        && m.dedup_key
            .as_deref()
            .is_none_or(|id| id.starts_with("codex:token_count:"))
    {
        return digest((r.session, r.at));
    }
    if let Some(key) = &m.dedup_key {
        return digest(key);
    }
    digest((r.session, r.at, r.provider, r.model, &r.project))
}

pub(super) fn write(
    manifest: &Manifest,
    messages: &[UnifiedMessage],
    guard: &UndatedFileGuard,
    out: &mut impl Write,
) -> io::Result<()> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let mut keys = HashMap::new();
    for m in messages {
        if m.client.as_str() != "warp"
            && !tokscale_core::recovery::is_daily(m)
            && !manifest.paused.contains(m.client.as_str())
        {
            let key = keys
                .entry((m.client.as_str(), m.session_id.as_str()))
                .or_insert_with(|| group(m));
            groups.entry(*key).or_default().push(m);
        }
    }
    let version = if manifest.stream { 3 } else { 2 };
    writeln!(out, "AITM usage events {version} / Tokscale 4.23.1")?;
    let mut unchanged = 0;
    let mut buf = Vec::new();
    for (key, group) in groups {
        let id = digest(key);
        let mut hash = Sha256::new();
        for m in &group {
            // Include pricing and attribution, not only the source file size.
            buf.clear();
            serde_json::to_writer(
                &mut buf,
                &(
                    m.model_id.as_str(),
                    m.provider_id.as_str(),
                    m.session_id.as_str(),
                    m.workspace_key.as_deref(),
                    m.timestamp,
                    m.date.is_empty(),
                    m.tokens.input,
                    m.tokens.output,
                    m.tokens.cache_read,
                    m.tokens.cache_write,
                    m.tokens.reasoning,
                    m.message_count,
                    m.cost.to_bits(),
                    m.estimate_status,
                    &m.dedup_key,
                    tokscale_core::claude_desktop::is_undated_balance(m),
                ),
            )?;
            hash.update(&buf);
        }
        let known = manifest.known.get(&id);
        // Keep unchanged pre-marker batches as they were. For new batches,
        // track source edits even when zero and omission normalize identically.
        let mut fingerprint = format!("{:x}", hash.clone().finalize());
        if key.0 == "codex" && known != Some(&fingerprint) {
            for m in &group {
                if let Some(stamp) = guard.codex.stamp(m) {
                    serde_json::to_writer(&mut hash, &(stamp, m.duration_ms))?;
                }
            }
            fingerprint = format!("{:x}", hash.finalize());
        }
        if known == Some(&fingerprint) {
            unchanged += 1;
            continue;
        }
        if manifest.stream {
            // Frame individual observations, even for a single very long session.
            writeln!(out, "batch {id} {fingerprint} {}", group.len())?;
            for m in group {
                let r = record(m, guard);
                serde_json::to_writer(&mut *out, &(identity(m, &r), r))?;
                writeln!(out)?;
            }
            continue;
        }
        let rows = group
            .into_iter()
            .map(|m| {
                let r = record(m, guard);
                (identity(m, &r), r)
            })
            .collect::<Vec<_>>();
        serde_json::to_writer(&mut *out, &(id, fingerprint, rows))?;
        writeln!(out)?;
    }
    // Distinguish an unchanged scan from an empty or interrupted one.
    writeln!(out, "unchanged {unchanged}")
}
