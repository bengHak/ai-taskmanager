//! Streaming O(1)-memory parser for oversized Codex tool-output JSONL lines
//! (`function_call_output` / `custom_tool_call_output`) and shared Codex output
//! failure classification.
use crate::tool_calls::{ToolCallOrigin, ToolCallRecord, ToolCallStatus, redact_error_summary};
use chrono::DateTime;
use serde_json::Value;

pub(super) const MAX_OVERSIZED_CODEX_LINE_BYTES: usize = 64 * 1024 * 1024;
const OVERSIZED_KEY_CAP: usize = 64;
const OVERSIZED_CALL_ID_CAP: usize = 512;
const OVERSIZED_SCALAR_CAP: usize = 64;
const OVERSIZED_ERROR_CAP: usize = 1024;
const OVERSIZED_TEXT_HEAD_CAP: usize = 16 * 1024;
const OVERSIZED_MAX_TEXT_ITEMS: usize = 64;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct CodexOutputClass {
    pub failed: bool,
    pub error_summary: Option<String>,
    pub command_failed: Option<bool>,
}

impl CodexOutputClass {
    pub(super) fn merge(&mut self, other: Self) {
        if other.failed {
            if !self.failed {
                *self = other;
            } else {
                if self.error_summary.is_none() {
                    self.error_summary = other.error_summary;
                }
                if other.command_failed == Some(true) {
                    self.command_failed = Some(true);
                }
            }
        } else if !self.failed
            && self.command_failed.is_none()
            && other.command_failed == Some(false)
        {
            self.command_failed = Some(false);
        }
    }

    pub(super) fn into_tuple(self) -> (bool, Option<String>, Option<bool>) {
        (self.failed, self.error_summary, self.command_failed)
    }
}

fn codex_exit_class(code: i64) -> CodexOutputClass {
    let failed = code != 0;
    CodexOutputClass {
        failed,
        error_summary: failed.then(|| format!("exit code {code}")),
        command_failed: Some(failed),
    }
}

fn classify_codex_output_text_envelope(trimmed: &str) -> CodexOutputClass {
    // In older text envelopes the exit line precedes the stdout marker.
    // Keep the existing log classification for older outputs without an envelope.
    let mut in_header = trimmed.starts_with("Chunk ID: ");
    for line in trimmed.lines().take(6) {
        let l = line.trim();
        if l.starts_with("Output:") || l.starts_with("Final output:") {
            in_header = false;
        }
        for prefix in ["Process exited with code ", "Exit code: ", "exit code: "] {
            if let Some(rest) = l.strip_prefix(prefix)
                && let Some(code_str) = rest.split_whitespace().next()
                && let Ok(code) = code_str.trim_end_matches(['.', ',', ';']).parse::<i64>()
            {
                let mut class = codex_exit_class(code);
                class.command_failed = class.command_failed.filter(|_| in_header);
                return class;
            }
        }
    }
    CodexOutputClass::default()
}

pub(super) fn classify_codex_output_str(raw: &str) -> CodexOutputClass {
    let trimmed = raw.trim();
    if trimmed.starts_with('{')
        && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
    {
        if let Some(code) = parsed["metadata"]["exit_code"]
            .as_i64()
            .or_else(|| parsed["exit_code"].as_i64())
        {
            return codex_exit_class(code);
        }
        if let Some(err) = parsed["error"].as_str().filter(|s| !s.is_empty()) {
            return CodexOutputClass {
                failed: true,
                error_summary: redact_error_summary(err),
                command_failed: None,
            };
        }
    }
    classify_codex_output_text_envelope(trimmed)
}

pub(super) fn classify_codex_output(output: &Value) -> (bool, Option<String>, Option<bool>) {
    if let Some(raw) = output.as_str() {
        return classify_codex_output_str(raw).into_tuple();
    }
    if let Some(arr) = output.as_array() {
        let mut combined = CodexOutputClass::default();
        for item in arr {
            let is_text = matches!(
                item["type"].as_str(),
                Some("input_text" | "output_text" | "text")
            );
            if is_text && let Some(text) = item["text"].as_str() {
                combined.merge(classify_codex_output_str(text));
            }
        }
        return combined.into_tuple();
    }
    if let Some(code) = output["metadata"]["exit_code"]
        .as_i64()
        .or_else(|| output["exit_code"].as_i64())
    {
        return codex_exit_class(code).into_tuple();
    }
    if let Some(err) = output["error"].as_str().filter(|s| !s.is_empty()) {
        return (true, redact_error_summary(err), None);
    }
    (false, None, None)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScanMode {
    RolloutLine,
    OutputJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    BeforeRoot,
    InRoot,
    AfterRoot,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjKind {
    Root,
    Payload,
    OutputObj,
    OutputMetadata,
    OutputArrayItem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ObjExpect {
    KeyOrEnd,
    Key,
    Colon,
    Value,
    CommaOrEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArrExpect {
    ValueOrEnd,
    Value,
    CommaOrEnd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrackedKey {
    RootTimestamp,
    RootType,
    RootPayload,
    PayloadType,
    PayloadCallId,
    PayloadOutput,
    OutputMetadata,
    OutputExitCode,
    OutputError,
    MetadataExitCode,
    ItemType,
    ItemText,
    Ignore,
}

#[derive(Debug, Clone, Copy)]
enum Frame {
    Object {
        kind: ObjKind,
        expect: ObjExpect,
        key: TrackedKey,
    },
    Array {
        expect: ArrExpect,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaptureTarget {
    ObjectKey(ObjKind),
    RootTimestamp,
    RootType,
    PayloadType,
    PayloadCallId,
    OutputString,
    OutputError,
    ItemType,
    ItemText,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PrimitiveTarget {
    Skip,
    RootTimestamp,
    OutputExitCode,
    MetadataExitCode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StrState {
    Normal,
    Escape,
    UnicodeHex { count: u8, value: u16 },
}

struct StringCapture {
    target: CaptureTarget,
    cap: usize,
    buf: Vec<u8>,
    truncated: bool,
    state: StrState,
    pending_high_surrogate: Option<u16>,
    awaiting_inner_start: bool,
    inner_json: Option<Box<CodexOversizedScanner>>,
    fast_skip: bool,
    skip_escaped: bool,
}

impl StringCapture {
    fn new(target: CaptureTarget, cap: usize, enable_inner_json: bool) -> Self {
        Self {
            target,
            cap,
            buf: Vec::new(),
            truncated: false,
            state: StrState::Normal,
            pending_high_surrogate: None,
            awaiting_inner_start: enable_inner_json,
            inner_json: None,
            fast_skip: false,
            skip_escaped: false,
        }
    }

    fn push_decoded_byte(&mut self, b: u8) {
        if self.buf.len() < self.cap {
            self.buf.push(b);
        } else {
            self.truncated = true;
        }
        if self.awaiting_inner_start && !is_json_ws(b) {
            self.awaiting_inner_start = false;
            if b == b'{' {
                let mut inner = CodexOversizedScanner::new_output_json();
                inner.feed_byte(b);
                self.inner_json = Some(Box::new(inner));
            }
            return;
        }
        if let Some(inner) = self.inner_json.as_mut() {
            inner.feed_byte(b);
            if inner.phase == Phase::Failed {
                self.inner_json = None;
            }
        }
    }

    fn push_decoded_char(&mut self, ch: char) {
        let mut encoded = [0u8; 4];
        let slice = ch.encode_utf8(&mut encoded);
        for &b in slice.as_bytes() {
            self.push_decoded_byte(b);
        }
    }

    fn flush_pending_surrogate(&mut self) {
        if self.pending_high_surrogate.take().is_some() {
            self.push_decoded_char('\u{FFFD}');
        }
    }

    /// Consumes a slice of bytes while inside this string.
    /// Returns `Ok((consumed, closed))` or `Err(())` on invalid JSON string syntax.
    fn feed_slice(&mut self, bytes: &[u8]) -> Result<(usize, bool), ()> {
        let mut idx = 0usize;
        while idx < bytes.len() {
            if self.fast_skip {
                while idx < bytes.len() {
                    let b = bytes[idx];
                    idx += 1;
                    if self.skip_escaped {
                        self.skip_escaped = false;
                    } else if b == b'\\' {
                        self.skip_escaped = true;
                    } else if b == b'"' {
                        return Ok((idx, true));
                    } else if b < 0x20 {
                        return Err(());
                    }
                }
                return Ok((idx, false));
            }
            let b = bytes[idx];
            idx += 1;
            if self.feed_byte(b)? {
                return Ok((idx, true));
            }
        }
        Ok((idx, false))
    }

    fn feed_byte(&mut self, b: u8) -> Result<bool, ()> {
        match self.state {
            StrState::Normal => match b {
                b'"' => {
                    self.flush_pending_surrogate();
                    return Ok(true);
                }
                b'\\' => {
                    self.state = StrState::Escape;
                }
                0x00..=0x1f => return Err(()),
                _ => {
                    self.flush_pending_surrogate();
                    self.push_decoded_byte(b);
                }
            },
            StrState::Escape => {
                if b == b'u' {
                    self.state = StrState::UnicodeHex { count: 0, value: 0 };
                    return Ok(false);
                }
                self.flush_pending_surrogate();
                let decoded = match b {
                    b'"' => b'"',
                    b'\\' => b'\\',
                    b'/' => b'/',
                    b'b' => 0x08,
                    b'f' => 0x0c,
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    _ => return Err(()),
                };
                self.push_decoded_byte(decoded);
                self.state = StrState::Normal;
            }
            StrState::UnicodeHex { count, value } => {
                let digit = match b {
                    b'0'..=b'9' => u16::from(b - b'0'),
                    b'a'..=b'f' => u16::from(b - b'a' + 10),
                    b'A'..=b'F' => u16::from(b - b'A' + 10),
                    _ => return Err(()),
                };
                let next_val = (value << 4) | digit;
                let next_count = count + 1;
                if next_count < 4 {
                    self.state = StrState::UnicodeHex {
                        count: next_count,
                        value: next_val,
                    };
                    return Ok(false);
                }
                self.state = StrState::Normal;
                if let Some(hi) = self.pending_high_surrogate.take() {
                    if (0xDC00..=0xDFFF).contains(&next_val) {
                        let cp =
                            0x10000 + (u32::from(hi - 0xD800) << 10) + u32::from(next_val - 0xDC00);
                        self.push_decoded_char(char::from_u32(cp).unwrap_or('\u{FFFD}'));
                    } else if (0xD800..=0xDBFF).contains(&next_val) {
                        self.push_decoded_char('\u{FFFD}');
                        self.pending_high_surrogate = Some(next_val);
                    } else {
                        self.push_decoded_char('\u{FFFD}');
                        self.push_decoded_char(
                            char::from_u32(u32::from(next_val)).unwrap_or('\u{FFFD}'),
                        );
                    }
                } else if (0xD800..=0xDBFF).contains(&next_val) {
                    self.pending_high_surrogate = Some(next_val);
                } else if (0xDC00..=0xDFFF).contains(&next_val) {
                    self.push_decoded_char('\u{FFFD}');
                } else {
                    self.push_decoded_char(
                        char::from_u32(u32::from(next_val)).unwrap_or('\u{FFFD}'),
                    );
                }
            }
        }
        if matches!(self.state, StrState::Normal)
            && self.pending_high_surrogate.is_none()
            && self.buf.len() >= self.cap
            && !self.awaiting_inner_start
            && self.inner_json.is_none()
        {
            self.fast_skip = true;
        }
        Ok(false)
    }

    fn text_prefix(&self) -> &str {
        match std::str::from_utf8(&self.buf) {
            Ok(s) => s,
            Err(e) => std::str::from_utf8(&self.buf[..e.valid_up_to()]).unwrap_or(""),
        }
    }

    fn classify_output(&self) -> CodexOutputClass {
        if let Some(inner) = self.inner_json.as_deref()
            && let Some(class) = inner.finish_output_json_class()
        {
            return class;
        }
        let head = self.text_prefix();
        if !self.truncated {
            classify_codex_output_str(head)
        } else {
            classify_codex_output_text_envelope(head.trim())
        }
    }
}

struct PrimitiveCapture {
    target: PrimitiveTarget,
    buf: Vec<u8>,
    overflow: bool,
}

impl PrimitiveCapture {
    fn new(target: PrimitiveTarget, first: u8) -> Self {
        let mut buf = Vec::with_capacity(16);
        buf.push(first);
        Self {
            target,
            buf,
            overflow: false,
        }
    }

    fn push(&mut self, b: u8) {
        if self.buf.len() < OVERSIZED_SCALAR_CAP {
            self.buf.push(b);
        } else {
            self.overflow = true;
        }
    }

    fn is_valid_json_primitive(&self) -> bool {
        let s = match std::str::from_utf8(&self.buf) {
            Ok(s) if !s.is_empty() => s,
            _ => return false,
        };
        if !self.overflow && matches!(s, "null" | "true" | "false") {
            return true;
        }
        let bytes = s.as_bytes();
        let starts_num = bytes[0] == b'-' || bytes[0].is_ascii_digit();
        starts_num
            && bytes
                .iter()
                .all(|&c| c.is_ascii_digit() || matches!(c, b'-' | b'+' | b'.' | b'e' | b'E'))
    }
}

enum ActiveToken {
    SkipString { escaped: bool },
    CaptureString(StringCapture),
    Primitive(PrimitiveCapture),
}

pub(super) struct CodexOversizedScanner {
    mode: ScanMode,
    phase: Phase,
    irrelevant: bool,
    frames: Vec<Frame>,
    skip_depth: usize,
    active_token: Option<ActiveToken>,
    timestamp_ms: Option<i64>,
    env_type_ok: bool,
    payload_type_ok: bool,
    call_id: Option<String>,
    metadata_exit_code: Option<i64>,
    top_exit_code: Option<i64>,
    top_error: Option<String>,
    output_class: CodexOutputClass,
    cur_item_type: Option<String>,
    cur_item_text_class: Option<CodexOutputClass>,
    text_items_seen: usize,
}

impl CodexOversizedScanner {
    pub(super) fn new() -> Self {
        Self::with_mode(ScanMode::RolloutLine)
    }

    fn new_output_json() -> Self {
        Self::with_mode(ScanMode::OutputJson)
    }

    fn with_mode(mode: ScanMode) -> Self {
        Self {
            mode,
            phase: Phase::BeforeRoot,
            irrelevant: false,
            frames: Vec::with_capacity(6),
            skip_depth: 0,
            active_token: None,
            timestamp_ms: None,
            env_type_ok: false,
            payload_type_ok: false,
            call_id: None,
            metadata_exit_code: None,
            top_exit_code: None,
            top_error: None,
            output_class: CodexOutputClass::default(),
            cur_item_type: None,
            cur_item_text_class: None,
            text_items_seen: 0,
        }
    }

    pub(super) fn should_discard(&self) -> bool {
        self.phase == Phase::Failed || self.irrelevant
    }

    pub(super) fn feed(&mut self, bytes: &[u8]) {
        if self.should_discard() {
            return;
        }
        let mut idx = 0usize;
        while idx < bytes.len() {
            if self.should_discard() {
                return;
            }
            match self.active_token.as_mut() {
                Some(ActiveToken::SkipString { escaped }) => {
                    let mut closed = false;
                    while idx < bytes.len() {
                        let b = bytes[idx];
                        idx += 1;
                        if *escaped {
                            *escaped = false;
                        } else if b == b'\\' {
                            *escaped = true;
                        } else if b == b'"' {
                            closed = true;
                            break;
                        } else if b < 0x20 {
                            self.phase = Phase::Failed;
                            return;
                        }
                    }
                    if closed {
                        self.active_token = None;
                        self.finish_value_in_parent();
                    }
                }
                Some(ActiveToken::CaptureString(capture)) => {
                    match capture.feed_slice(&bytes[idx..]) {
                        Ok((consumed, closed)) => {
                            idx += consumed;
                            if closed {
                                let Some(ActiveToken::CaptureString(done)) =
                                    self.active_token.take()
                                else {
                                    unreachable!();
                                };
                                self.finish_captured_string(done);
                            }
                        }
                        Err(()) => {
                            self.phase = Phase::Failed;
                            return;
                        }
                    }
                }
                _ => {
                    let b = bytes[idx];
                    idx += 1;
                    self.feed_byte(b);
                }
            }
        }
    }

    fn feed_byte(&mut self, b: u8) {
        if self.should_discard() {
            return;
        }
        if let Some(ActiveToken::Primitive(_)) = self.active_token {
            if is_json_delimiter(b) {
                let Some(ActiveToken::Primitive(prim)) = self.active_token.take() else {
                    unreachable!();
                };
                if !self.finish_primitive(prim) {
                    self.phase = Phase::Failed;
                    return;
                }
                // Fall through so delimiter byte `,`, `}`, `]` is processed by the container.
            } else {
                if let Some(ActiveToken::Primitive(prim)) = self.active_token.as_mut() {
                    prim.push(b);
                }
                return;
            }
        } else if let Some(ActiveToken::SkipString { escaped }) = self.active_token.as_mut() {
            if *escaped {
                *escaped = false;
            } else if b == b'\\' {
                *escaped = true;
            } else if b == b'"' {
                self.active_token = None;
                self.finish_value_in_parent();
            } else if b < 0x20 {
                self.phase = Phase::Failed;
            }
            return;
        } else if let Some(ActiveToken::CaptureString(capture)) = self.active_token.as_mut() {
            match capture.feed_byte(b) {
                Ok(true) => {
                    let Some(ActiveToken::CaptureString(done)) = self.active_token.take() else {
                        unreachable!();
                    };
                    self.finish_captured_string(done);
                }
                Ok(false) => {}
                Err(()) => self.phase = Phase::Failed,
            }
            return;
        }

        if self.skip_depth > 0 {
            match b {
                b'"' => {
                    self.active_token = Some(ActiveToken::SkipString { escaped: false });
                }
                b'{' | b'[' => {
                    self.skip_depth += 1;
                }
                b'}' | b']' => {
                    self.skip_depth -= 1;
                    if self.skip_depth == 0 {
                        self.finish_value_in_parent();
                    }
                }
                _ => {}
            }
            return;
        }

        match self.phase {
            Phase::BeforeRoot => {
                if is_json_ws(b) {
                    return;
                }
                if b == b'{' {
                    let root_kind = match self.mode {
                        ScanMode::RolloutLine => ObjKind::Root,
                        ScanMode::OutputJson => ObjKind::OutputObj,
                    };
                    self.frames.push(Frame::Object {
                        kind: root_kind,
                        expect: ObjExpect::KeyOrEnd,
                        key: TrackedKey::Ignore,
                    });
                    self.phase = Phase::InRoot;
                } else {
                    self.phase = Phase::Failed;
                }
            }
            Phase::AfterRoot => {
                if !is_json_ws(b) {
                    self.phase = Phase::Failed;
                }
            }
            Phase::Failed => {}
            Phase::InRoot => {
                if is_json_ws(b) {
                    return;
                }
                let Some(top) = self.frames.last().copied() else {
                    self.phase = Phase::Failed;
                    return;
                };
                match top {
                    Frame::Object { kind, expect, key } => match expect {
                        ObjExpect::KeyOrEnd => match b {
                            b'}' => self.close_top_frame(),
                            b'"' => {
                                self.active_token =
                                    Some(ActiveToken::CaptureString(StringCapture::new(
                                        CaptureTarget::ObjectKey(kind),
                                        OVERSIZED_KEY_CAP,
                                        false,
                                    )));
                            }
                            _ => self.phase = Phase::Failed,
                        },
                        ObjExpect::Key => match b {
                            b'"' => {
                                self.active_token =
                                    Some(ActiveToken::CaptureString(StringCapture::new(
                                        CaptureTarget::ObjectKey(kind),
                                        OVERSIZED_KEY_CAP,
                                        false,
                                    )));
                            }
                            _ => self.phase = Phase::Failed,
                        },
                        ObjExpect::Colon => {
                            if b == b':' {
                                if let Some(Frame::Object { expect, .. }) = self.frames.last_mut() {
                                    *expect = ObjExpect::Value;
                                }
                            } else {
                                self.phase = Phase::Failed;
                            }
                        }
                        ObjExpect::Value => self.start_value_for_key(key, b),
                        ObjExpect::CommaOrEnd => match b {
                            b',' => {
                                if let Some(Frame::Object { expect, .. }) = self.frames.last_mut() {
                                    *expect = ObjExpect::Key;
                                }
                            }
                            b'}' => self.close_top_frame(),
                            _ => self.phase = Phase::Failed,
                        },
                    },
                    Frame::Array { expect } => match expect {
                        ArrExpect::ValueOrEnd => match b {
                            b']' => self.close_top_frame(),
                            _ => self.start_array_item(b),
                        },
                        ArrExpect::Value => self.start_array_item(b),
                        ArrExpect::CommaOrEnd => match b {
                            b',' => {
                                if let Some(Frame::Array { expect }) = self.frames.last_mut() {
                                    *expect = ArrExpect::Value;
                                }
                            }
                            b']' => self.close_top_frame(),
                            _ => self.phase = Phase::Failed,
                        },
                    },
                }
            }
        }
    }

    fn finish_value_in_parent(&mut self) {
        if self.skip_depth > 0 {
            return;
        }
        match self.frames.last_mut() {
            Some(Frame::Object { expect, .. }) => *expect = ObjExpect::CommaOrEnd,
            Some(Frame::Array { expect }) => *expect = ArrExpect::CommaOrEnd,
            None => self.phase = Phase::AfterRoot,
        }
    }

    fn close_top_frame(&mut self) {
        let Some(closed) = self.frames.pop() else {
            self.phase = Phase::Failed;
            return;
        };
        if let Frame::Object { kind, .. } = closed {
            match kind {
                ObjKind::OutputArrayItem => {
                    if matches!(
                        self.cur_item_type.as_deref(),
                        Some("input_text" | "output_text" | "text")
                    ) && let Some(cls) = self.cur_item_text_class.take()
                    {
                        self.output_class.merge(cls);
                    }
                    self.cur_item_type = None;
                    self.cur_item_text_class = None;
                }
                ObjKind::OutputObj => {
                    if let Some(code) = self.metadata_exit_code.or(self.top_exit_code) {
                        self.output_class.merge(codex_exit_class(code));
                    } else if let Some(err) = self.top_error.as_deref().filter(|s| !s.is_empty()) {
                        self.output_class.merge(CodexOutputClass {
                            failed: true,
                            error_summary: redact_error_summary(err),
                            command_failed: None,
                        });
                    }
                }
                _ => {}
            }
        }
        self.finish_value_in_parent();
    }

    fn start_value_for_key(&mut self, key: TrackedKey, b: u8) {
        match b {
            b'}' | b']' | b',' | b':' => {
                self.phase = Phase::Failed;
                return;
            }
            _ => {}
        }
        match key {
            TrackedKey::RootPayload => match b {
                b'{' => self.frames.push(Frame::Object {
                    kind: ObjKind::Payload,
                    expect: ObjExpect::KeyOrEnd,
                    key: TrackedKey::Ignore,
                }),
                b'[' => self.skip_depth = 1,
                b'"' => self.active_token = Some(ActiveToken::SkipString { escaped: false }),
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::Skip,
                        b,
                    )));
                }
            },
            TrackedKey::PayloadOutput => match b {
                b'{' => {
                    self.metadata_exit_code = None;
                    self.top_exit_code = None;
                    self.top_error = None;
                    self.frames.push(Frame::Object {
                        kind: ObjKind::OutputObj,
                        expect: ObjExpect::KeyOrEnd,
                        key: TrackedKey::Ignore,
                    });
                }
                b'[' => self.frames.push(Frame::Array {
                    expect: ArrExpect::ValueOrEnd,
                }),
                b'"' => {
                    self.active_token = Some(ActiveToken::CaptureString(StringCapture::new(
                        CaptureTarget::OutputString,
                        OVERSIZED_TEXT_HEAD_CAP,
                        true,
                    )));
                }
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::Skip,
                        b,
                    )));
                }
            },
            TrackedKey::OutputMetadata => match b {
                b'{' => self.frames.push(Frame::Object {
                    kind: ObjKind::OutputMetadata,
                    expect: ObjExpect::KeyOrEnd,
                    key: TrackedKey::Ignore,
                }),
                b'[' => self.skip_depth = 1,
                b'"' => self.active_token = Some(ActiveToken::SkipString { escaped: false }),
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::Skip,
                        b,
                    )));
                }
            },
            TrackedKey::RootTimestamp => match b {
                b'"' => {
                    self.active_token = Some(ActiveToken::CaptureString(StringCapture::new(
                        CaptureTarget::RootTimestamp,
                        OVERSIZED_SCALAR_CAP,
                        false,
                    )));
                }
                b'{' | b'[' => self.skip_depth = 1,
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::RootTimestamp,
                        b,
                    )));
                }
            },
            TrackedKey::RootType => match b {
                b'"' => {
                    self.active_token = Some(ActiveToken::CaptureString(StringCapture::new(
                        CaptureTarget::RootType,
                        OVERSIZED_KEY_CAP,
                        false,
                    )));
                }
                b'{' | b'[' => {
                    self.irrelevant = true;
                    self.skip_depth = 1;
                }
                _ => {
                    self.irrelevant = true;
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::Skip,
                        b,
                    )));
                }
            },
            TrackedKey::PayloadType => match b {
                b'"' => {
                    self.active_token = Some(ActiveToken::CaptureString(StringCapture::new(
                        CaptureTarget::PayloadType,
                        OVERSIZED_KEY_CAP,
                        false,
                    )));
                }
                b'{' | b'[' => {
                    self.irrelevant = true;
                    self.skip_depth = 1;
                }
                _ => {
                    self.irrelevant = true;
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::Skip,
                        b,
                    )));
                }
            },
            TrackedKey::PayloadCallId => match b {
                b'"' => {
                    self.active_token = Some(ActiveToken::CaptureString(StringCapture::new(
                        CaptureTarget::PayloadCallId,
                        OVERSIZED_CALL_ID_CAP,
                        false,
                    )));
                }
                b'{' | b'[' => self.skip_depth = 1,
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::Skip,
                        b,
                    )));
                }
            },
            TrackedKey::OutputExitCode => match b {
                b'"' => self.active_token = Some(ActiveToken::SkipString { escaped: false }),
                b'{' | b'[' => self.skip_depth = 1,
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::OutputExitCode,
                        b,
                    )));
                }
            },
            TrackedKey::MetadataExitCode => match b {
                b'"' => self.active_token = Some(ActiveToken::SkipString { escaped: false }),
                b'{' | b'[' => self.skip_depth = 1,
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::MetadataExitCode,
                        b,
                    )));
                }
            },
            TrackedKey::OutputError => match b {
                b'"' => {
                    self.active_token = Some(ActiveToken::CaptureString(StringCapture::new(
                        CaptureTarget::OutputError,
                        OVERSIZED_ERROR_CAP,
                        false,
                    )));
                }
                b'{' | b'[' => self.skip_depth = 1,
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::Skip,
                        b,
                    )));
                }
            },
            TrackedKey::ItemType => match b {
                b'"' => {
                    self.active_token = Some(ActiveToken::CaptureString(StringCapture::new(
                        CaptureTarget::ItemType,
                        OVERSIZED_KEY_CAP,
                        false,
                    )));
                }
                b'{' | b'[' => self.skip_depth = 1,
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::Skip,
                        b,
                    )));
                }
            },
            TrackedKey::ItemText => match b {
                b'"' if self.text_items_seen < OVERSIZED_MAX_TEXT_ITEMS => {
                    self.text_items_seen += 1;
                    self.active_token = Some(ActiveToken::CaptureString(StringCapture::new(
                        CaptureTarget::ItemText,
                        OVERSIZED_TEXT_HEAD_CAP,
                        true,
                    )));
                }
                b'"' => self.active_token = Some(ActiveToken::SkipString { escaped: false }),
                b'{' | b'[' => self.skip_depth = 1,
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::Skip,
                        b,
                    )));
                }
            },
            TrackedKey::Ignore => match b {
                b'"' => self.active_token = Some(ActiveToken::SkipString { escaped: false }),
                b'{' | b'[' => self.skip_depth = 1,
                _ => {
                    self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                        PrimitiveTarget::Skip,
                        b,
                    )));
                }
            },
        }
    }

    fn start_array_item(&mut self, b: u8) {
        match b {
            b'{' => {
                self.cur_item_type = None;
                self.cur_item_text_class = None;
                self.frames.push(Frame::Object {
                    kind: ObjKind::OutputArrayItem,
                    expect: ObjExpect::KeyOrEnd,
                    key: TrackedKey::Ignore,
                });
            }
            b'[' => self.skip_depth = 1,
            b'"' => self.active_token = Some(ActiveToken::SkipString { escaped: false }),
            b'}' | b']' | b',' | b':' => self.phase = Phase::Failed,
            _ => {
                self.active_token = Some(ActiveToken::Primitive(PrimitiveCapture::new(
                    PrimitiveTarget::Skip,
                    b,
                )));
            }
        }
    }

    fn finish_captured_string(&mut self, capture: StringCapture) {
        match capture.target {
            CaptureTarget::ObjectKey(kind) => {
                let tracked = if capture.truncated {
                    TrackedKey::Ignore
                } else {
                    match (kind, capture.text_prefix()) {
                        (ObjKind::Root, "timestamp") => TrackedKey::RootTimestamp,
                        (ObjKind::Root, "type") => TrackedKey::RootType,
                        (ObjKind::Root, "payload") => TrackedKey::RootPayload,
                        (ObjKind::Payload, "type") => TrackedKey::PayloadType,
                        (ObjKind::Payload, "call_id") => TrackedKey::PayloadCallId,
                        (ObjKind::Payload, "output") => TrackedKey::PayloadOutput,
                        (ObjKind::OutputObj, "metadata") => TrackedKey::OutputMetadata,
                        (ObjKind::OutputObj, "exit_code") => TrackedKey::OutputExitCode,
                        (ObjKind::OutputObj, "error") => TrackedKey::OutputError,
                        (ObjKind::OutputMetadata, "exit_code") => TrackedKey::MetadataExitCode,
                        (ObjKind::OutputArrayItem, "type") => TrackedKey::ItemType,
                        (ObjKind::OutputArrayItem, "text") => TrackedKey::ItemText,
                        _ => TrackedKey::Ignore,
                    }
                };
                if let Some(Frame::Object { expect, key, .. }) = self.frames.last_mut() {
                    *key = tracked;
                    *expect = ObjExpect::Colon;
                }
                return;
            }
            CaptureTarget::RootTimestamp => {
                if !capture.truncated
                    && let Ok(dt) = DateTime::parse_from_rfc3339(capture.text_prefix().trim())
                {
                    self.timestamp_ms = Some(dt.timestamp_millis());
                }
            }
            CaptureTarget::RootType => {
                if !capture.truncated && capture.text_prefix() == "response_item" {
                    self.env_type_ok = true;
                } else {
                    self.irrelevant = true;
                }
            }
            CaptureTarget::PayloadType => {
                if !capture.truncated
                    && matches!(
                        capture.text_prefix(),
                        "function_call_output" | "custom_tool_call_output"
                    )
                {
                    self.payload_type_ok = true;
                } else {
                    self.irrelevant = true;
                }
            }
            CaptureTarget::PayloadCallId => {
                if !capture.truncated {
                    let trimmed = capture.text_prefix().trim();
                    if !trimmed.is_empty() {
                        self.call_id = Some(trimmed.to_owned());
                    }
                }
            }
            CaptureTarget::OutputString => {
                self.output_class.merge(capture.classify_output());
            }
            CaptureTarget::OutputError => {
                let s = capture.text_prefix();
                if !s.is_empty() {
                    self.top_error = Some(s.to_owned());
                }
            }
            CaptureTarget::ItemType => {
                if !capture.truncated {
                    self.cur_item_type = Some(capture.text_prefix().to_owned());
                }
            }
            CaptureTarget::ItemText => {
                self.cur_item_text_class = Some(capture.classify_output());
            }
        }
        self.finish_value_in_parent();
    }

    fn finish_primitive(&mut self, prim: PrimitiveCapture) -> bool {
        if !prim.is_valid_json_primitive() {
            return false;
        }
        if !prim.overflow
            && let Ok(s) = std::str::from_utf8(&prim.buf)
        {
            match prim.target {
                PrimitiveTarget::Skip => {}
                PrimitiveTarget::RootTimestamp => {
                    if let Ok(n) = s.parse::<i64>()
                        && n > 0
                    {
                        self.timestamp_ms = Some(if n < 100_000_000_000 { n * 1000 } else { n });
                    } else if let Ok(f) = s.parse::<f64>()
                        && f.is_finite()
                        && f > 0.0
                    {
                        let ms = if f < 100_000_000_000.0 {
                            (f * 1000.0) as i64
                        } else {
                            f as i64
                        };
                        if ms > 0 {
                            self.timestamp_ms = Some(ms);
                        }
                    }
                }
                PrimitiveTarget::OutputExitCode => {
                    if let Ok(code) = s.parse::<i64>() {
                        self.top_exit_code = Some(code);
                    }
                }
                PrimitiveTarget::MetadataExitCode => {
                    if let Ok(code) = s.parse::<i64>() {
                        self.metadata_exit_code = Some(code);
                    }
                }
            }
        }
        self.finish_value_in_parent();
        true
    }

    fn finish_output_json_class(&self) -> Option<CodexOutputClass> {
        if self.phase != Phase::AfterRoot {
            return None;
        }
        if let Some(code) = self.metadata_exit_code.or(self.top_exit_code) {
            return Some(codex_exit_class(code));
        }
        if let Some(err) = self.top_error.as_deref().filter(|s| !s.is_empty()) {
            return Some(CodexOutputClass {
                failed: true,
                error_summary: redact_error_summary(err),
                command_failed: None,
            });
        }
        None
    }

    pub(super) fn finish(self, source: &str, session_id: &str) -> Option<ToolCallRecord> {
        if self.phase != Phase::AfterRoot
            || self.irrelevant
            || !self.env_type_ok
            || !self.payload_type_ok
        {
            return None;
        }
        let call_id = self.call_id.as_deref()?.trim();
        if call_id.is_empty() {
            return None;
        }
        let mut rec = ToolCallRecord::new(
            source,
            session_id,
            call_id,
            "tool",
            ToolCallOrigin::Transcript,
        )?;
        rec.provider_call_id = Some(call_id.to_owned());
        rec.ended_at = self.timestamp_ms;
        let (failed, err_summary, command_failed) = self.output_class.into_tuple();
        rec.command_failed = command_failed;
        rec.status = if failed {
            ToolCallStatus::Failed
        } else {
            ToolCallStatus::Completed
        };
        rec.error_summary = err_summary;
        Some(rec)
    }
}

const fn is_json_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

const fn is_json_delimiter(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',' | b'}' | b']')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_scanner_handles_chunked_escapes_surrogates_reordered_keys_and_redaction() {
        let fake_tok = format!("{}{}", "sk-", "oversizedtest9876543210");
        let line = format!(
            "{{\"payload\":{{\"output\":\"{{\\\"output\\\":\\\"{} \\\\uD83D\\\\uDE80 café\\\",\\\"error\\\":\\\"Bearer {fake_tok} auth failed\\\"}}\",\"call_id\":\"call-chunked\",\"type\":\"function_call_output\"}},\"type\":\"response_item\",\"timestamp\":1765274402}}\n",
            "x".repeat(24_000)
        );
        // Feed in adversarial 7-byte chunks to split UTF-8, escapes, and surrogate pairs.
        let mut sc = CodexOversizedScanner::new();
        for chunk in line.as_bytes().chunks(7) {
            sc.feed(chunk);
            assert!(!sc.should_discard());
        }
        let rec = sc.finish("Codex", "s-chunk").unwrap();
        assert_eq!(rec.call_uid, "call-chunked");
        assert_eq!(rec.provider_call_id.as_deref(), Some("call-chunked"));
        assert_eq!(rec.status, ToolCallStatus::Failed);
        assert_eq!(rec.ended_at, Some(1_765_274_402_000));
        let err = rec.error_summary.as_deref().unwrap();
        assert!(err.contains("[REDACTED]"));
        assert!(!err.contains(&fake_tok));
    }

    #[test]
    fn streaming_scanner_discards_non_tool_and_malformed_lines_and_handles_object_and_null_error() {
        for ignored in [
            r#"{"type":"compacted","payload":{"data":"huge"}}"#,
            r#"{"type":"event_msg","payload":{"type":"item_completed"}}"#,
            r#"{"type":"response_item","payload":{"type":"message","content":"huge"}}"#,
            r#"{"type":"response_item","payload":{"type":"output","data":"huge"}}"#,
        ] {
            let mut sc = CodexOversizedScanner::new();
            sc.feed(ignored.as_bytes());
            assert!(sc.should_discard(), "expected early discard for {ignored}");
            assert!(sc.finish("Codex", "s").is_none());
        }

        // Malformed / truncated JSON never emits a record.
        let mut bad = CodexOversizedScanner::new();
        bad.feed(br#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"c1","output":"unterminated"#);
        assert!(bad.finish("Codex", "s").is_none());

        // Direct object output with null error and zero exit code -> Completed with command_failed=Some(false).
        let mut ok_obj = CodexOversizedScanner::new();
        ok_obj.feed(br#"{"timestamp":"2026-12-09T10:00:05Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c-obj","output":{"error":null,"metadata":{"exit_code":0},"body":"ok"}}}"#);
        let rec = ok_obj.finish("Codex", "s").unwrap();
        assert_eq!(rec.call_uid, "c-obj");
        assert_eq!(rec.status, ToolCallStatus::Completed);
        assert_eq!(rec.command_failed, Some(false));
        assert_eq!(rec.error_summary, None);

        // Multimodal array with "text" before "type":"input_text" still classifies failure.
        let mut reordered_item = CodexOversizedScanner::new();
        reordered_item.feed(br#"{"timestamp":"2026-12-09T10:00:06Z","type":"response_item","payload":{"type":"function_call_output","call_id":"c-arr","output":[{"text":"{\"exit_code\":137}","type":"input_text"}]}}"#);
        let rec2 = reordered_item.finish("Codex", "s").unwrap();
        assert_eq!(rec2.status, ToolCallStatus::Failed);
        assert_eq!(rec2.command_failed, Some(true));
        assert_eq!(rec2.error_summary.as_deref(), Some("exit code 137"));
    }
}
