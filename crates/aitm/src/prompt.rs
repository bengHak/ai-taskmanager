//! In-memory user prompt sanitization, extraction, and bounded caching.
//! Prompts are never persisted to SQLite or included in ordinary session snapshots.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use unicode_segmentation::UnicodeSegmentation;

pub const MAX_GRAPHEMES: usize = 512;
pub const MAX_BYTES: usize = 2048;
const MAX_STORE_ENTRIES: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptPreview {
    pub text: String,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPrompt {
    pub source: String,
    pub session: String,
    pub text: String,
    pub truncated: bool,
}

impl SessionPrompt {
    pub fn preview(&self) -> PromptPreview {
        PromptPreview {
            text: self.text.clone(),
            truncated: self.truncated,
        }
    }
}

pub(crate) fn is_disruptive_char(ch: char) -> bool {
    if ch == '\n' || ch == '\t' {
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

/// Sanitize raw user prompt text: normalize line endings, strip disruptive control/bidi
/// characters, trim outer whitespace, and truncate safely on Unicode grapheme boundaries
/// within `MAX_GRAPHEMES` clusters and `MAX_BYTES` UTF-8 bytes.
pub fn sanitize(raw: &str) -> Option<PromptPreview> {
    const BUFFER_CAP: usize = MAX_BYTES + 256;
    let mut cleaned = String::with_capacity(raw.len().min(BUFFER_CAP));
    let mut started = false;
    let mut prev_cr = false;
    let mut has_more_non_ws = false;

    for ch in raw.chars() {
        let ch = if ch == '\r' {
            prev_cr = true;
            '\n'
        } else if prev_cr && ch == '\n' {
            prev_cr = false;
            continue;
        } else {
            prev_cr = false;
            ch
        };
        if is_disruptive_char(ch) {
            continue;
        }
        if !started {
            if ch.is_whitespace() {
                continue;
            }
            started = true;
        }
        if cleaned.len() < BUFFER_CAP {
            cleaned.push(ch);
        } else if !ch.is_whitespace() {
            has_more_non_ws = true;
            break;
        }
    }

    if cleaned.is_empty() {
        return None;
    }
    let trimmed = if has_more_non_ws {
        cleaned.as_str()
    } else {
        cleaned.trim_end()
    };
    if trimmed.is_empty() {
        return None;
    }

    let mut preview = String::with_capacity(trimmed.len().min(MAX_BYTES));
    let mut clipped = false;
    for (graphemes, cluster) in trimmed.graphemes(true).enumerate() {
        if graphemes >= MAX_GRAPHEMES || preview.len() + cluster.len() > MAX_BYTES {
            clipped = true;
            break;
        }
        preview.push_str(cluster);
    }
    let final_text = preview.trim_end().to_owned();
    if final_text.is_empty() {
        return None;
    }
    Some(PromptPreview {
        truncated: clipped || has_more_non_ws || final_text.len() < trimmed.len(),
        text: final_text,
    })
}

/// Normalize a prompt preview into a compact single-line string for session list rows.
pub fn single_line_preview(preview: &PromptPreview) -> String {
    let mut out = String::with_capacity(preview.text.len().min(256));
    for word in preview.text.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if preview.truncated && !out.is_empty() && !out.ends_with('…') {
        out.push('…');
    }
    out
}

const SYSTEM_TAG_BLOCKS: [(&str, &str); 14] = [
    ("<environment_context>", "</environment_context>"),
    ("<orca_context>", "</orca_context>"),
    ("<permissions instructions>", "</permissions instructions>"),
    ("<instructions>", "</instructions>"),
    ("<user_instructions>", "</user_instructions>"),
    ("<system-reminder>", "</system-reminder>"),
    ("<turn_aborted>", "</turn_aborted>"),
    ("<collaboration_mode>", "</collaboration_mode>"),
    ("<subagent_notification>", "</subagent_notification>"),
    ("<skill>", "</skill>"),
    ("<command-message>", "</command-message>"),
    ("<command-name>", "</command-name>"),
    ("<command-args>", "</command-args>"),
    ("<local-command-stdout>", "</local-command-stdout>"),
];

fn starts_with_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .get(..needle.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(needle))
}

fn find_ignore_ascii_case(haystack: &str, needle: &str) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    let needle_bytes = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle_bytes.len())
        .position(|w| w.eq_ignore_ascii_case(needle_bytes))
}

fn strip_leading_image_tag(text: &str) -> Option<&str> {
    if starts_with_ignore_ascii_case(text, "</image>") {
        return Some(&text["</image>".len()..]);
    }
    if starts_with_ignore_ascii_case(text, "<image ")
        || starts_with_ignore_ascii_case(text, "<image>")
    {
        if let Some(close) = find_ignore_ascii_case(text, "</image>") {
            return Some(&text[close + "</image>".len()..]);
        }
        if let Some(end) = text.find('>') {
            return Some(&text[end + 1..]);
        }
        return Some("");
    }
    None
}

/// Strip known harness/runtime injected context blocks (e.g., Codex `<environment_context>`,
/// `# AGENTS.md`, `<orca_context>`, image wrapper tags, Orca worker preambles) while preserving
/// the actual user prompt text.
pub fn strip_injected_context(raw: &str) -> &str {
    let mut rest = raw.trim_start();
    loop {
        if rest.is_empty() {
            return "";
        }
        if rest.starts_with("# AGENTS.md") {
            return "";
        }
        if let Some(after_image) = strip_leading_image_tag(rest) {
            rest = after_image.trim_start();
            continue;
        }
        let mut matched_tag = false;
        for (open, close) in SYSTEM_TAG_BLOCKS {
            if starts_with_ignore_ascii_case(rest, open) {
                matched_tag = true;
                if let Some(end) = find_ignore_ascii_case(&rest[open.len()..], close) {
                    rest = rest[open.len() + end + close.len()..].trim_start();
                } else {
                    return "";
                }
                break;
            }
        }
        if matched_tag {
            continue;
        }
        if rest.starts_with("You are working inside Orca,") {
            if let Some(pos) = rest.find("\n=== TASK ===\n") {
                rest = rest[pos + "\n=== TASK ===\n".len()..].trim_start();
                continue;
            }
            if let Some(pos) = rest.find("\r\n=== TASK ===\r\n") {
                rest = rest[pos + "\r\n=== TASK ===\r\n".len()..].trim_start();
                continue;
            }
        }
        if (rest.starts_with("[Orca:") || rest.starts_with("[Orca rules update:"))
            && let Some(end) = rest.find(']')
        {
            rest = rest[end + 1..].trim_start();
            continue;
        }
        break;
    }
    rest.trim_end()
}

/// Strip known injected context wrappers and sanitize the remaining user prompt.
pub fn extract_user_prompt(raw: &str) -> Option<PromptPreview> {
    let stripped = strip_injected_context(raw);
    sanitize(stripped)
}

#[derive(Clone, Debug)]
struct StoredPrompt {
    preview: PromptPreview,
    request_id: Option<String>,
    updated_at: i64,
}

#[derive(Default, Debug)]
pub struct PromptStore {
    entries: BTreeMap<String, BTreeMap<String, StoredPrompt>>,
    count: usize,
    revision: u64,
}

impl PromptStore {
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn set(
        &mut self,
        source: impl Into<String>,
        session: impl Into<String>,
        request_id: Option<String>,
        raw: &str,
        now_ms: i64,
    ) -> bool {
        let Some(preview) = extract_user_prompt(raw) else {
            return false;
        };
        self.insert_sanitized(source.into(), session.into(), request_id, preview, now_ms)
    }

    pub fn set_preview(
        &mut self,
        source: impl Into<String>,
        session: impl Into<String>,
        request_id: Option<String>,
        preview: PromptPreview,
        now_ms: i64,
    ) -> bool {
        let Some(mut sanitized) = sanitize(&preview.text) else {
            return false;
        };
        sanitized.truncated |= preview.truncated;
        self.insert_sanitized(source.into(), session.into(), request_id, sanitized, now_ms)
    }

    fn insert_sanitized(
        &mut self,
        source: String,
        session: String,
        request_id: Option<String>,
        sanitized: PromptPreview,
        now_ms: i64,
    ) -> bool {
        let request_id = request_id.filter(|id| !id.is_empty());
        if let Some(existing) = self
            .entries
            .get_mut(&source)
            .and_then(|by_session| by_session.get_mut(&session))
        {
            existing.updated_at = now_ms;
            if existing.preview != sanitized || existing.request_id != request_id {
                existing.preview = sanitized;
                existing.request_id = request_id;
                self.revision = self.revision.wrapping_add(1);
            }
            return true;
        }
        if self.count >= MAX_STORE_ENTRIES {
            self.evict_oldest();
        }
        self.entries.entry(source).or_default().insert(
            session,
            StoredPrompt {
                preview: sanitized,
                request_id,
                updated_at: now_ms,
            },
        );
        self.count += 1;
        self.revision = self.revision.wrapping_add(1);
        true
    }

    pub fn get(&self, source: &str, session: &str) -> Option<PromptPreview> {
        self.entries
            .get(source)
            .and_then(|by_session| by_session.get(session))
            .map(|entry| entry.preview.clone())
    }

    pub fn request_id(&self, source: &str, session: &str) -> Option<&str> {
        self.entries
            .get(source)
            .and_then(|by_session| by_session.get(session))
            .and_then(|entry| entry.request_id.as_deref())
    }

    pub fn remove(&mut self, source: &str, session: &str) {
        let removed = if let Some(by_session) = self.entries.get_mut(source) {
            let removed = by_session.remove(session).is_some();
            if by_session.is_empty() {
                self.entries.remove(source);
            }
            removed
        } else {
            false
        };
        if removed {
            self.count -= 1;
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn clear_source(&mut self, source: &str) {
        if let Some(removed) = self.entries.remove(source)
            && !removed.is_empty()
        {
            self.count -= removed.len();
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn migrate(&mut self, source: &str, from_session: &str, to_session: &str) {
        if from_session == to_session {
            return;
        }
        let Some(by_session) = self.entries.get_mut(source) else {
            return;
        };
        if let Some(entry) = by_session.remove(from_session) {
            self.count -= 1;
            match by_session.get(to_session) {
                Some(existing) if existing.updated_at >= entry.updated_at => {}
                Some(_) => {
                    by_session.insert(to_session.to_owned(), entry);
                }
                None => {
                    by_session.insert(to_session.to_owned(), entry);
                    self.count += 1;
                }
            }
            self.revision = self.revision.wrapping_add(1);
        }
    }

    pub fn query(
        &self,
        sessions: &[(String, String)],
        paused: &BTreeSet<String>,
    ) -> Vec<SessionPrompt> {
        let mut out = Vec::with_capacity(sessions.len().min(self.count));
        for (source, session) in sessions {
            if paused.contains(source.as_str()) {
                continue;
            }
            if let Some(entry) = self
                .entries
                .get(source.as_str())
                .and_then(|by_session| by_session.get(session.as_str()))
            {
                out.push(SessionPrompt {
                    source: source.clone(),
                    session: session.clone(),
                    text: entry.preview.text.clone(),
                    truncated: entry.preview.truncated,
                });
            }
        }
        out
    }

    fn evict_oldest(&mut self) {
        if let Some((source, session)) = self
            .entries
            .iter()
            .flat_map(|(src, by_session)| {
                by_session
                    .iter()
                    .map(move |(sess, entry)| (entry.updated_at, src, sess))
            })
            .min_by_key(|(updated_at, _, _)| *updated_at)
            .map(|(_, src, sess)| (src.clone(), sess.clone()))
            && let Some(by_session) = self.entries.get_mut(&source)
        {
            if by_session.remove(&session).is_some() {
                self.count -= 1;
            }
            if by_session.is_empty() {
                self.entries.remove(&source);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_controls_and_preserves_newlines() {
        let raw = "  \u{0007}\u{202E}첫 줄\r\n둘째\t줄\u{0000}\u{FEFF}  ";
        let preview = sanitize(raw).unwrap();
        assert_eq!(preview.text, "첫 줄\n둘째\t줄");
        assert!(!preview.truncated);
        assert_eq!(single_line_preview(&preview), "첫 줄 둘째 줄");
    }

    #[test]
    fn sanitize_truncates_on_korean_and_emoji_grapheme_boundaries() {
        // 520 Hangul syllables (3 UTF-8 bytes each = 1560 bytes <= 2048, hits 512 grapheme cap).
        let hangul = "가".repeat(520);
        let preview = sanitize(&hangul).unwrap();
        assert!(preview.truncated);
        assert_eq!(preview.text.graphemes(true).count(), MAX_GRAPHEMES);
        assert_eq!(preview.text, "가".repeat(MAX_GRAPHEMES));

        // Multi-codepoint family ZWJ emoji (25 UTF-8 bytes each): 100 clusters = 2500 bytes > 2048.
        let family = "👨‍👩‍👧‍👦";
        let emojis = family.repeat(100);
        let preview = sanitize(&emojis).unwrap();
        assert!(preview.truncated);
        assert!(preview.text.len() <= MAX_BYTES);
        assert_eq!(preview.text.len() % family.len(), 0);
        assert_eq!(
            preview.text.graphemes(true).count(),
            MAX_BYTES / family.len()
        );
        assert!(single_line_preview(&preview).ends_with('…'));

        // NFD Hangul Jamo sequence must stay intact as a single grapheme cluster.
        let nfd_han = "\u{1112}\u{1161}\u{11AB}";
        let nfd = nfd_han.repeat(260); // 260 * 9 = 2340 bytes > 2048
        let preview = sanitize(&nfd).unwrap();
        assert!(preview.truncated);
        assert!(preview.text.len() <= MAX_BYTES);
        assert_eq!(preview.text.len() % nfd_han.len(), 0);
    }

    #[test]
    fn strip_injected_context_removes_wrappers_and_keeps_user_prompt() {
        assert_eq!(
            extract_user_prompt("<environment_context>\n<cwd>/tmp</cwd>\n</environment_context>"),
            None
        );
        assert_eq!(
            extract_user_prompt(
                "# AGENTS.md instructions for /repo\n\n<INSTRUCTIONS>x</INSTRUCTIONS>"
            ),
            None
        );
        assert_eq!(
            extract_user_prompt("<orca_context>meta</orca_context>\n\n실패한 결제 테스트를 고쳐줘")
                .unwrap()
                .text,
            "실패한 결제 테스트를 고쳐줘"
        );
        assert_eq!(
            extract_user_prompt(
                "You are working inside Orca, a multi-agent IDE.\n---\n\n=== TASK ===\n각 세션별로 마지막 프롬프트를 표시해줘."
            )
            .unwrap()
            .text,
            "각 세션별로 마지막 프롬프트를 표시해줘."
        );
        assert_eq!(
            extract_user_prompt(
                "[Orca: if you asked your owner a question...]\n\n배포 상태 확인해줘"
            )
            .unwrap()
            .text,
            "배포 상태 확인해줘"
        );
        assert_eq!(
            extract_user_prompt(
                "<image name=[Image #1] path=\"/tmp/a.png\"></image>\n스크린샷 구역 수정해줘"
            )
            .unwrap()
            .text,
            "스크린샷 구역 수정해줘"
        );
    }

    #[test]
    fn store_retains_latest_prompt_respects_pause_and_migrates_aliases() {
        let mut store = PromptStore::default();
        assert!(store.set("Antigravity", "host-1", None, "첫 프롬프트", 100));
        store.migrate("Antigravity", "host-1", "native-1");
        assert_eq!(store.get("Antigravity", "host-1"), None);
        assert_eq!(
            store.get("Antigravity", "native-1").unwrap().text,
            "첫 프롬프트"
        );

        assert!(store.set("Antigravity", "native-1", None, "두 번째 프롬프트", 200));
        // Empty/system-only input must not overwrite the retained prompt.
        assert!(!store.set(
            "Antigravity",
            "native-1",
            None,
            "<environment_context>only</environment_context>",
            300
        ));
        assert_eq!(
            store.get("Antigravity", "native-1").unwrap().text,
            "두 번째 프롬프트"
        );

        let paused = BTreeSet::from(["Antigravity".to_owned()]);
        assert!(
            store
                .query(&[("Antigravity".into(), "native-1".into())], &paused)
                .is_empty()
        );
        store.clear_source("Antigravity");
        assert_eq!(store.get("Antigravity", "native-1"), None);
    }

    #[test]
    fn store_bounds_entries_by_evicting_oldest() {
        let mut store = PromptStore::default();
        for i in 0..=MAX_STORE_ENTRIES {
            assert!(store.set("Antigravity", format!("s-{i}"), None, "프롬프트", i as i64));
        }
        assert_eq!(store.get("Antigravity", "s-0"), None);
        assert_eq!(
            store
                .get("Antigravity", &format!("s-{MAX_STORE_ENTRIES}"))
                .unwrap()
                .text,
            "프롬프트"
        );
    }

    #[test]
    fn sanitize_single_pass_handles_huge_and_disruptive_edge_cases() {
        // Leading/trailing whitespace interspersed with bidi/control chars.
        let tricky = "\u{200E} \t\u{FEFF}\r\n  실제 본문\r\n둘째 줄  \u{202E}\u{0000}\n\t ";
        let p = sanitize(tricky).unwrap();
        assert_eq!(p.text, "실제 본문\n둘째 줄");
        assert!(!p.truncated);

        // Only disruptive chars and whitespace -> None.
        assert_eq!(sanitize(" \t\r\n\u{FEFF}\u{200E}\u{0007}\u{202E} "), None);

        // Trailing spaces after the 512th grapheme must not count as truncation.
        let exact = format!("{}   \r\n\t", "a".repeat(MAX_GRAPHEMES));
        let p = sanitize(&exact).unwrap();
        assert_eq!(p.text.len(), MAX_GRAPHEMES);
        assert!(!p.truncated);

        // Huge 120 KiB input truncates cleanly at MAX_GRAPHEMES without extra trailing spaces.
        let huge = format!("  {}   tail", "한글 ab ".repeat(10_000));
        let p = sanitize(&huge).unwrap();
        assert!(p.truncated);
        assert!(p.text.len() <= MAX_BYTES);
        assert!(p.text.graphemes(true).count() <= MAX_GRAPHEMES);
        assert!(!p.text.ends_with(char::is_whitespace));
    }

    #[test]
    fn store_revision_tracks_real_changes_only() {
        let mut store = PromptStore::default();
        let r0 = store.revision();

        assert!(store.set("Codex", "s1", Some("req-1".into()), "hello", 10));
        let r1 = store.revision();
        assert!(r1 > r0);

        // Identical text + request_id updates timestamp without bumping revision.
        assert!(store.set("Codex", "s1", Some("req-1".into()), "hello", 20));
        assert_eq!(store.revision(), r1);

        // Changed text bumps revision.
        assert!(store.set("Codex", "s1", Some("req-2".into()), "world", 30));
        let r2 = store.revision();
        assert!(r2 > r1);

        // Removing a missing session does not bump revision.
        store.remove("Codex", "missing");
        assert_eq!(store.revision(), r2);

        // Migrating an existing prompt bumps revision and keeps count consistent.
        store.migrate("Codex", "s1", "s2");
        let r3 = store.revision();
        assert!(r3 > r2);
        assert_eq!(store.get("Codex", "s2").unwrap().text, "world");

        // Clearing a populated source bumps revision; clearing again is a no-op.
        store.clear_source("Codex");
        let r4 = store.revision();
        assert!(r4 > r3);
        store.clear_source("Codex");
        assert_eq!(store.revision(), r4);
    }
}
