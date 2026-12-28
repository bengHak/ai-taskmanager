//! Tokscale normalizes missing and explicit zero cache reads alike. Only
//! annotate its existing rows, never emit usage or derive cumulative deltas.
use super::*;
use std::{
    cell::OnceCell,
    fs::Metadata,
    time::{Duration, UNIX_EPOCH},
};
use tokscale_core::sessions::codex::CodexEntry;

type Stamp = (Duration, u64);
type Counts = (i64, i64, i64);

#[derive(Default)]
pub(super) struct Sources(HashMap<String, Option<Source>>);

struct Source {
    path: PathBuf,
    stamp: Stamp,
    zeros: OnceCell<HashMap<i64, Counts>>,
}

fn stamp(metadata: &Metadata) -> Option<Stamp> {
    Some((
        metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?,
        metadata.len(),
    ))
}

impl Sources {
    pub(super) fn register(&mut self, path: &Path, metadata: Option<&Metadata>) {
        // The parser strips both extensions from .jsonl.zst. A second
        // rollout with the same stem makes the originating file uncertain.
        let plain = path.extension().is_some_and(|ext| ext == "jsonl");
        let Some(mut stem) = path.file_stem().and_then(|s| s.to_str()) else {
            return;
        };
        if path.extension().is_some_and(|ext| ext == "zst") {
            stem = stem.strip_suffix(".jsonl").unwrap_or(stem);
        }
        let source = metadata.filter(|m| plain && m.is_file()).and_then(|m| {
            Some(Source {
                path: path.to_owned(),
                stamp: stamp(m)?,
                zeros: OnceCell::new(),
            })
        });
        self.0
            .entry(stem.to_owned())
            .and_modify(|v| *v = None)
            .or_insert(source);
    }

    fn candidate(&self, m: &UnifiedMessage) -> Option<&Source> {
        if m.client.as_str() != "codex"
            || m.tokens.input <= 0
            || m.tokens.cache_read != 0
            || !m.dedup_key.as_deref().is_some_and(|key| {
                key.starts_with("codex:token_count:") || key.starts_with("codex:token_count-total:")
            })
        {
            return None;
        }
        self.0.get(m.session_id.as_str())?.as_ref()
    }

    pub(super) fn stamp(&self, m: &UnifiedMessage) -> Option<Stamp> {
        self.candidate(m).map(|source| source.stamp)
    }

    pub(super) fn confirmed(&self, m: &UnifiedMessage) -> bool {
        let Some(source) = self.candidate(m) else {
            return false;
        };
        // Codex rows are anchored at the start of the request. The source
        // token_count timestamp is at its end.
        let Some(end) = m.timestamp.checked_add(m.duration_ms.unwrap_or_default()) else {
            return false;
        };
        let zeros = source
            .zeros
            .get_or_init(|| source.read().unwrap_or_default());
        zeros.get(&end) == Some(&(m.tokens.input, m.tokens.output, m.tokens.reasoning))
    }
}

impl Source {
    fn read(&self) -> Option<HashMap<i64, Counts>> {
        let file = File::open(&self.path).ok()?;
        let mut reader = BufReader::new(file);
        let mut zeros = HashMap::new();
        let mut previous = None;
        let mut line = Vec::new();
        loop {
            line.clear();
            // Match the pinned parser's record bound.
            const LIMIT: u64 = 16 * 1024 * 1024;
            let n = (&mut reader)
                .take(LIMIT + 1)
                .read_until(b'\n', &mut line)
                .ok()?;
            if n == 0 {
                break;
            }
            if n as u64 > LIMIT {
                return None;
            }
            if !std::str::from_utf8(&line).ok()?.contains("token_count") {
                continue;
            }
            let Ok(entry) = serde_json::from_slice::<CodexEntry>(&line) else {
                continue;
            };
            let Some(payload) = entry.payload else {
                continue;
            };
            if entry.entry_type != "event_msg"
                || payload.payload_type.as_deref() != Some("token_count")
            {
                continue;
            }
            let at = chrono::DateTime::parse_from_rfc3339(entry.timestamp.as_deref()?)
                .ok()?
                .timestamp_millis();
            // A backwards clock can make the parser reuse a previous start
            // time with no duration. Never assign that event another row's zero.
            if let Some(last) = previous.replace(at) {
                if at < last {
                    return None;
                }
                if at == last {
                    zeros.remove(&at);
                    continue;
                }
            }
            let Some(u) = payload.info.and_then(|info| info.last_token_usage) else {
                continue;
            };
            if !matches!(
                (u.cached_input_tokens, u.cache_read_input_tokens),
                (Some(0), None | Some(0)) | (None, Some(0))
            ) {
                continue;
            }
            let output = u.output_tokens.unwrap_or_default();
            let reasoning = u.reasoning_output_tokens.unwrap_or_default();
            if let Some(input) = u.input_tokens.filter(|n| *n > 0)
                && (0..=output).contains(&reasoning)
            {
                zeros.insert(at, (input, output - reasoning, reasoning));
            }
        }
        (stamp(&self.path.metadata().ok()?)? == self.stamp).then_some(zeros)
    }
}
