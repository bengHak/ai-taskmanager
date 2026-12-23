//! Only typed, public messages in the most recent native turn. No generic
//! JSON traversal, titles, compression notes, reasoning, commands or tool results.
use super::{Issue, Scope};
use crate::{telemetry, tool_calls};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
};

#[derive(PartialEq, Eq)]
pub(super) struct Evidence {
    pub model: String,
    pub owner: Option<String>,
    pub turn: String,
    pub data: String,
    request: String,
}
impl Evidence {
    pub fn read(scope: &Scope) -> Result<Self, Issue> {
        let home = &scope.profile.home;
        let codex = scope.profile.codex;
        let id = &scope.id;
        let mut owner = None;
        let (path, root) = if codex {
            let db =
                telemetry::read_db(&home.join("state_5.sqlite")).map_err(|_| Issue::Profile)?;
            let (path,model)=db.query_row(
                "SELECT rollout_path,model FROM threads WHERE id=? AND model_provider='openai' AND archived=0",
                [id], |r| Ok((r.get::<_,String>(0)?,r.get::<_,Option<String>>(1)?)),
            ).map_err(|_|Issue::Profile)?;
            let columns:i64=db.query_row(
                "SELECT count(*) FROM pragma_table_info('threads') WHERE name IN ('creator_user_id','creator_account_id')",
                [],|r|r.get(0)).map_err(|_|Issue::Profile)?;
            if columns != 0 {
                let (user, account) = db
                    .query_row(
                        "SELECT creator_user_id,creator_account_id FROM threads WHERE id=?",
                        [id],
                        |r| {
                            Ok((
                                r.get::<_, Option<String>>(0)?,
                                r.get::<_, Option<String>>(1)?,
                            ))
                        },
                    )
                    .map_err(|_| Issue::Profile)?;
                match (user, account) {
                    (Some(u), Some(a)) if !u.trim().is_empty() && !a.trim().is_empty() => {
                        owner = super::identity(&[Some(&u), Some(&a)])
                    }
                    (None, None) => {}
                    _ => return Err(Issue::Profile),
                }
            }
            if scope.owner_required && owner.is_none() {
                return Err(Issue::Profile);
            }
            if model.is_none() || model != scope.model {
                return Err(Issue::Model);
            }
            (PathBuf::from(path), home.join("sessions"))
        } else {
            (
                telemetry::resolve_claude_transcript(home, scope.project.as_deref(), id)
                    .ok_or(Issue::Profile)?,
                home.join("projects"),
            )
        };
        let path = path.canonicalize().map_err(|_| Issue::Profile)?;
        if !path.starts_with(root.canonicalize().map_err(|_| Issue::Profile)?)
            || !path
                .file_name()
                .and_then(|v| v.to_str())
                .is_some_and(|v| v.ends_with(&format!("{id}.jsonl")))
        {
            return Err(Issue::Profile);
        }
        let mut file = File::open(path).map_err(|_| Issue::Profile)?;
        let size = file.metadata().map_err(|_| Issue::Profile)?.len();
        const LIMIT: u64 = 1024 * 1024;
        let start = size.saturating_sub(LIMIT);
        file.seek(SeekFrom::Start(start))
            .map_err(|_| Issue::Empty)?;
        let mut bytes = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Issue::Empty)?;
        if bytes.len() as u64 != size - start {
            return Err(Issue::Changed);
        }
        let mut lines = bytes.split(|b| *b == b'\n');
        if start != 0 {
            lines.next();
        }
        let mut model = None;
        let mut context_seen = false;
        let mut native_turn = None;
        let mut event_request = false;
        let mut request = None;
        let mut progress = None;
        let mut action = None;
        for line in lines.filter(|l| !l.is_empty()) {
            let v: Value = serde_json::from_slice(line).map_err(|_| Issue::Empty)?;
            if codex {
                let p = &v["payload"];
                match (v["type"].as_str(), p["type"].as_str()) {
                    (Some("session_meta"), _)
                        if p["id"] != *id || p["model_provider"] != "openai" =>
                    {
                        return Err(Issue::Profile);
                    }
                    (Some("event_msg"), Some("task_started")) => {
                        native_turn = p["turn_id"].as_str().map(str::to_owned);
                        event_request = false;
                        request = None;
                        progress = None;
                        action = None;
                        model = None;
                        context_seen = false;
                    }
                    (Some("turn_context"), _) => {
                        if let Some(turn) = p["turn_id"].as_str() {
                            if native_turn.as_deref().is_some_and(|t| t != turn) {
                                request = None;
                                progress = None;
                                action = None;
                                event_request = false;
                            }
                            native_turn = Some(turn.into());
                        }
                        model = p["model"].as_str().map(str::to_owned);
                        context_seen = true;
                    }
                    (Some("event_msg"), Some("user_message")) => {
                        if !context_seen {
                            model = None;
                        }
                        context_seen = false;
                        event_request = true;
                        request =
                            telemetry::codex_prompt_from_line(line).and_then(|p| clean(&p.text));
                        progress = None;
                        action = None;
                    }
                    (Some("response_item"), Some("message"))
                        if p["role"] == "user" && !event_request =>
                    {
                        if let Some(preview) = telemetry::codex_prompt_from_line(line) {
                            if request.is_some() {
                                model = None;
                            }
                            request = clean(&preview.text);
                            progress = None;
                            action = None;
                        }
                    }
                    (Some("response_item"), Some("message"))
                        if p["role"] == "assistant"
                            && matches!(
                                p["phase"].as_str(),
                                Some("commentary" | "final_answer")
                            ) =>
                    {
                        progress = p["content"]
                            .as_array()
                            .and_then(|parts| {
                                parts.iter().find(|part| part["type"] == "output_text")
                            })
                            .and_then(|part| part["text"].as_str())
                            .and_then(clean);
                    }
                    (Some("event_msg"), Some("agent_message")) => {
                        progress = p["message"].as_str().and_then(clean)
                    }
                    (Some("response_item"), Some("function_call" | "custom_tool_call")) => {
                        action = operation(&p["name"])
                    }
                    _ => {}
                }
            } else if matches!(v["type"].as_str(), Some("user" | "assistant")) {
                if v["sessionId"] != *id || v["isSidechain"] == true {
                    return Err(Issue::Profile);
                }
                if v["isMeta"] == true {
                    continue;
                }
                let m = &v["message"];
                if v["type"] == "user" {
                    if m["content"]
                        .as_array()
                        .is_some_and(|blocks| blocks.iter().any(|b| b["type"] == "tool_result"))
                    {
                        continue;
                    }
                    native_turn = v["uuid"].as_str().map(str::to_owned);
                    request = telemetry::claude_prompt_from_line(line).and_then(|p| clean(&p.text));
                    progress = None;
                    model = None;
                    action = None;
                } else if m["role"] == "assistant" {
                    model = m["model"].as_str().map(str::to_owned);
                    if let Some(blocks) = m["content"].as_array() {
                        for block in blocks {
                            match block["type"].as_str() {
                                Some("text") => progress = block["text"].as_str().and_then(clean),
                                Some("tool_use") => action = operation(&block["name"]),
                                _ => {}
                            }
                        }
                    }
                }
            }
        }
        let request = request.ok_or(Issue::Empty)?;
        let model = model
            .filter(|m| {
                m.starts_with(if codex { "gpt-" } else { "claude-" })
                    && m.chars().any(|c| c.is_ascii_digit())
                    && m.len() <= 80
                    && m.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
            })
            .ok_or(Issue::Model)?;
        if scope.model.as_ref().is_some_and(|m| m != &model) {
            return Err(Issue::Model);
        }
        let data=json!({"language":scope.locale.code(),"request":request,"public_update":progress,"operation":action}).to_string();
        let turn = super::identity(&[
            native_turn.as_deref(),
            Some(&request),
            Some(&model),
            owner.as_deref(),
        ])
        .ok_or(Issue::Empty)?;
        Ok(Self {
            turn,
            owner,
            data,
            model,
            request,
        })
    }
}

fn operation(v: &Value) -> Option<&'static str> {
    match v.as_str()? {
        "Read" | "read_file" => Some("inspect"),
        "Grep" | "Glob" | "search" => Some("search"),
        "Edit" | "Write" | "apply_patch" => Some("edit"),
        "Bash" | "exec_command" => Some("run"),
        _ => None,
    }
}

fn clean(raw: &str) -> Option<String> {
    // Discard suspect messages completely, including continuation lines.
    if raw.len() > 4096 {
        return None;
    }
    let s = raw.trim();
    let lower = s.to_lowercase();
    if [
        "secret",
        "password",
        "passphrase",
        "passwd",
        "credential",
        "auth",
        "token",
        "api key",
        "api_key",
        "api-key",
        "apikey",
        "bearer",
        "cookie",
        "private key",
        "비밀번호",
        "암호",
        "인증",
        "토큰",
        "密钥",
        "密码",
        "パスワード",
        "sk-",
        "ghp_",
        "github_pat_",
        "akia",
        "eyj",
        "xox",
        "-----",
        "redacted",
        "/users/",
        "/home/",
        "c:\\",
        "http:",
        "https:",
        "aitm_summary",
        "<",
        ">",
        "key:",
        "ssh-",
        "://",
        "sessionid",
        "access key",
        "api키",
        "passcode",
        "`",
        "=",
        "@",
        "{",
        "}",
        "$",
        "\\",
        "|",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
    {
        return None;
    }
    if s.chars().any(|c| c.is_control() && c != '\n')
        || s.split_whitespace().any(|w| {
            w.len() >= 28 && w.is_ascii() || w.chars().filter(char::is_ascii_digit).count() >= 7
        })
    {
        return None;
    }
    let line = s.lines().next()?.trim();
    if tool_calls::redact_summary(line, 4096)?.contains("[REDACTED]") {
        return None;
    }
    let text = crate::prompt::sanitize(line)?.text;
    (text.chars().count() >= 4).then(|| text.chars().take(220).collect())
}

pub(super) fn validate(raw: &str, input: &Evidence) -> Result<String, Issue> {
    let s = raw.trim();
    if s.eq_ignore_ascii_case("NONE")
        || [". ", "! ", "? ", "。", "！", "？"].iter().any(|sep| {
            s.split_once(sep)
                .is_some_and(|(_, tail)| !tail.trim().is_empty())
        })
        || s.starts_with(['/', '-', '+', '!', ':'])
        || s.split_whitespace().any(|w| {
            matches!(
                w,
                "sudo" | "curl" | "bash" | "powershell" | "sh" | "rm" | "chmod"
            )
        })
        || s.chars().count() > 140
        || s.contains(['\n', '\r', '[', ']', '*', '#', ';', '>'])
        || s.eq_ignore_ascii_case(&input.request)
        || clean(s).as_deref() != Some(s)
    {
        return Err(Issue::Invalid);
    }
    Ok(s.into())
}
