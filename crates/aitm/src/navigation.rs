//! Route tab actions and on-demand prompt previews to the matching Chrome profile.
use crate::ipc::{read_json, write_json};
use anyhow::{Context, Result, bail, ensure};
use interprocess::local_socket::Stream;
#[cfg(unix)]
use interprocess::local_socket::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BrowserCommand {
    Ping {
        #[serde(skip_serializing_if = "Option::is_none")]
        target: Option<(String, String)>,
    },
    Focus {
        source: String,
        session: String,
        expires_at: i64,
    },
    FocusTab {
        source: String,
        session: String,
        tab: u32,
        expires_at: i64,
    },
    Prompt {
        source: String,
        session: String,
        request: String,
        expires_at: i64,
    },
    Refresh {
        source: String,
        session: String,
        expires_at: i64,
    },
    Reopen {
        source: String,
        session: String,
        url: String,
        expires_at: i64,
    },
}

pub fn verified_conversation_url(session: &crate::Session) -> Option<String> {
    verified_browser_url(session.browser_site()?, &session.id)
}

pub fn verified_browser_url(site: &str, session_id: &str) -> Option<String> {
    if session_id.is_empty() || session_id.len() > 128 {
        return None;
    }
    let (base, allow_underscore) = match site {
        "ChatGPT" => ("https://chatgpt.com/c/", false),
        "Claude" => ("https://claude.ai/chat/", false),
        "Gemini" => ("https://gemini.google.com/app/", true),
        "Grok" => ("https://grok.com/c/", false),
        _ => return None,
    };
    let valid = session_id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || (allow_underscore && c == '_'));
    valid.then(|| format!("{base}{session_id}"))
}

pub fn is_verified_browser_url(site: &str, session_id: &str, url: &str) -> bool {
    verified_browser_url(site, session_id).as_deref() == Some(url)
}
#[derive(Serialize, Deserialize)]
pub struct BrowserAck {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab: Option<TabCoverage>,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<BrowserPrompt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_issue: Option<FocusIssue>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusIssue {
    TabMissing,
    TabDiscarded,
    ConversationChanged,
    WindowUnavailable,
    #[serde(other)]
    Unknown,
}
#[derive(Serialize, Deserialize)]
pub struct BrowserPrompt {
    pub text: String,
    pub truncated: bool,
}
struct Pending {
    command: BrowserCommand,
    deadline: Instant,
    done: mpsc::Sender<BrowserAck>,
}
#[derive(Default)]
pub struct Browsers {
    profiles: Mutex<HashMap<String, (Uuid, mpsc::SyncSender<Pending>)>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TabCoverage {
    Matching,
    Missing,
    Discarded,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "profile")]
pub enum BrowserCoverage {
    NoListener,
    Unresponsive,
    Unsupported,
    Responding { tab: Option<TabCoverage> },
}

impl Browsers {
    pub fn coverage(
        &self,
        tracked_profile: Option<String>,
        source: Option<String>,
        session: Option<String>,
    ) -> BrowserCoverage {
        let prefix = source
            .as_deref()
            .and_then(|s| s.split_once(" · "))
            .map(|(_, p)| p);
        let profile = {
            let profiles = self.profiles.lock().unwrap();
            if let Some(profile) = tracked_profile {
                if !profiles.contains_key(&profile) {
                    return BrowserCoverage::NoListener;
                }
                profile
            } else {
                let mut candidates = profiles
                    .keys()
                    .filter(|id| prefix.is_none_or(|p| id.starts_with(p)));
                let Some(first) = candidates.next() else {
                    return BrowserCoverage::NoListener;
                };
                if prefix.is_some() && candidates.next().is_some() {
                    return BrowserCoverage::Unsupported;
                }
                first.clone()
            }
        };
        let target = source.zip(session);
        match self.command(&profile, |_| BrowserCommand::Ping { target }) {
            Ok(ack) if ack.ok => BrowserCoverage::Responding { tab: ack.tab },
            _ => BrowserCoverage::Unresponsive,
        }
    }

    pub fn focus(&self, profile: &str, tab: u32, source: String, session: String) -> Result<()> {
        let ack = self.command(profile, |expires_at| BrowserCommand::FocusTab {
            source,
            session,
            tab,
            expires_at,
        })?;
        ensure!(
            ack.ok,
            "{}",
            match ack.focus_issue {
                Some(FocusIssue::TabMissing) =>
                    "관측한 Chrome 탭이 닫혔습니다. 해당 대화를 다시 열어 주세요.",
                Some(FocusIssue::TabDiscarded) =>
                    "Chrome 탭이 절전(비활성) 상태입니다. 대화 다시 열기로 탭을 깨워 주세요.",
                Some(FocusIssue::ConversationChanged) =>
                    "관측한 탭이 다른 대화로 바뀌었습니다. 원래 대화를 열어 주세요.",
                Some(FocusIssue::WindowUnavailable) =>
                    "Chrome 창을 활성화하지 못했습니다. 창을 열어 둔 상태에서 다시 시도해 주세요.",
                Some(FocusIssue::Unknown) | None =>
                    "Chrome 탭을 열지 못했습니다. AITM 확장을 새로고침하고 다시 시도해 주세요.",
            }
        );
        Ok(())
    }

    pub fn refresh(&self, profile: &str, source: String, session: String) -> Result<()> {
        let ack = self.command(profile, |expires_at| BrowserCommand::Refresh {
            source,
            session,
            expires_at,
        })?;
        ensure!(
            ack.ok,
            "{}",
            match ack.focus_issue {
                Some(FocusIssue::TabMissing) =>
                    "열려 있는 Chrome 대화 탭을 찾지 못했습니다. 대화 다시 열기로 탭을 복구해 주세요.",
                Some(FocusIssue::TabDiscarded) =>
                    "Chrome 탭이 절전(비활성) 상태입니다. 대화 다시 열기로 탭을 깨워 주세요.",
                Some(FocusIssue::ConversationChanged) =>
                    "관측한 탭이 다른 대화로 바뀌었습니다. 대화 다시 열기로 원래 대화를 열어 주세요.",
                Some(FocusIssue::WindowUnavailable) =>
                    "Chrome 창과 통신하지 못했습니다. 확장 상태를 확인해 주세요.",
                Some(FocusIssue::Unknown) | None =>
                    "Chrome 스냅샷을 다시 받지 못했습니다. 확장 프로그램을 새로고침하거나 대화를 다시 열어 주세요.",
            }
        );
        Ok(())
    }

    pub fn reopen(
        &self,
        profile: &str,
        site: &str,
        source: String,
        session: String,
        url: String,
    ) -> Result<()> {
        ensure!(
            is_verified_browser_url(site, &session, &url),
            "등록된 웹 소스의 검증된 대화 주소만 열 수 있습니다."
        );
        let ack = self.command(profile, |expires_at| BrowserCommand::Reopen {
            source,
            session,
            url,
            expires_at,
        })?;
        ensure!(
            ack.ok,
            "{}",
            match ack.focus_issue {
                Some(FocusIssue::WindowUnavailable) =>
                    "Chrome 창을 활성화하지 못했습니다. 창을 열어 둔 상태에서 다시 시도해 주세요.",
                _ => "Chrome에서 대화를 다시 열지 못했습니다. 기본 브라우저로 열어 주세요.",
            }
        );
        Ok(())
    }

    pub fn prompt(
        &self,
        profile: &str,
        source: String,
        session: String,
        request: String,
    ) -> Result<BrowserPrompt> {
        let ack = self.command(profile, |expires_at| BrowserCommand::Prompt {
            source,
            session,
            request,
            expires_at,
        })?;
        ack.prompt
            .filter(|p| ack.ok && !p.text.trim().is_empty() && p.text.len() <= 2048)
            .context("Chrome 탭에서 해당 요청의 프롬프트를 읽을 수 없습니다")
    }

    fn command(
        &self,
        profile: &str,
        command: impl FnOnce(i64) -> BrowserCommand,
    ) -> Result<BrowserAck> {
        let sender = self
            .profiles
            .lock()
            .unwrap()
            .get(profile)
            .map(|(_, s)| s.clone())
            .context("원래 Chrome 프로필의 관측기와 연결되지 않았습니다. 해당 프로필에서 AITM 확장과 대화 탭을 확인해 주세요.")?;
        let (done, ack) = mpsc::channel();
        let timeout = Duration::from_millis(2500);
        sender
            .try_send(Pending {
                command: command(chrono::Utc::now().timestamp_millis() + 2500),
                deadline: Instant::now() + timeout,
                done,
            })
            .map_err(|_| anyhow::anyhow!("Chrome 관측기가 응답할 수 없습니다"))?;
        ack.recv_timeout(timeout)
            .context("Chrome 응답이 끊겼습니다. 확장 프로그램을 새로고침하고 다시 시도해 주세요.")
    }
    pub fn listen(&self, profile: String, stream: &mut Stream) -> Result<()> {
        Uuid::parse_str(&profile)?;
        let (ticket, (sender, commands)) = (Uuid::new_v4(), mpsc::sync_channel::<Pending>(2));
        self.profiles
            .lock()
            .unwrap()
            .insert(profile.clone(), (ticket, sender));
        #[cfg(unix)]
        stream.set_recv_timeout(Some(Duration::from_secs(3)))?;
        let result = (|| -> Result<()> {
            loop {
                let pending = match commands.recv_timeout(Duration::from_secs(10)) {
                    Ok(p) if Instant::now() >= p.deadline => {
                        let _ = p.done.send(BrowserAck {
                            ok: false,
                            tab: None,
                            prompt: None,
                            focus_issue: None,
                        });
                        continue;
                    }
                    Ok(p) => Some(p),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(()),
                };
                let command = pending
                    .as_ref()
                    .map_or(&BrowserCommand::Ping { target: None }, |p| &p.command);
                write_json(stream, command)?;
                let ack: BrowserAck = read_json(&mut *stream, 8192)?;
                if let Some(p) = pending {
                    let _ = p.done.send(ack);
                } else if !ack.ok {
                    bail!("browser disconnected")
                }
            }
        })();
        let mut profiles = self.profiles.lock().unwrap();
        if profiles.get(&profile).is_some_and(|(id, _)| *id == ticket) {
            profiles.remove(&profile);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn browser_session(source: &str, id: &str) -> crate::Session {
        crate::Session {
            source: source.into(),
            id: id.into(),
            ..Default::default()
        }
    }

    #[test]
    fn verified_browser_url_restricts_to_registered_origins_and_valid_ids() {
        assert_eq!(
            verified_conversation_url(&browser_session("ChatGPT · 1234abcd", "conv-123"))
                .as_deref(),
            Some("https://chatgpt.com/c/conv-123")
        );
        assert_eq!(
            verified_conversation_url(&browser_session("Claude · deadbeef", "chat-9")).as_deref(),
            Some("https://claude.ai/chat/chat-9")
        );
        assert_eq!(
            verified_conversation_url(&browser_session("Gemini · 01234567", "gem_id-1")).as_deref(),
            Some("https://gemini.google.com/app/gem_id-1")
        );
        assert_eq!(
            verified_conversation_url(&browser_session("Grok · abcdef01", "grok-42")).as_deref(),
            Some("https://grok.com/c/grok-42")
        );

        // Reject demo/non-browser sources, path traversal, queries, fragments, and invalid characters.
        assert_eq!(
            verified_conversation_url(&browser_session("ChatGPT · 예시", "conv-1")),
            None
        );
        assert_eq!(
            verified_conversation_url(&browser_session("Codex", "conv-1")),
            None
        );
        assert_eq!(
            verified_conversation_url(&browser_session("ChatGPT · 1234abcd", "")),
            None
        );
        assert_eq!(
            verified_conversation_url(&browser_session("ChatGPT · 1234abcd", "../admin")),
            None
        );
        assert_eq!(
            verified_conversation_url(&browser_session("ChatGPT · 1234abcd", "abc?redirect=evil")),
            None
        );
        assert_eq!(
            verified_conversation_url(&browser_session("ChatGPT · 1234abcd", "abc#frag")),
            None
        );
        assert_eq!(
            verified_conversation_url(&browser_session("ChatGPT · 1234abcd", "bad_underscore")),
            None
        );
        assert_eq!(
            verified_conversation_url(&browser_session("ChatGPT · 1234abcd", &"a".repeat(129))),
            None
        );

        assert!(is_verified_browser_url(
            "ChatGPT",
            "conv-1",
            "https://chatgpt.com/c/conv-1"
        ));
        assert!(!is_verified_browser_url(
            "ChatGPT",
            "conv-1",
            "http://chatgpt.com/c/conv-1"
        ));
        assert!(!is_verified_browser_url(
            "ChatGPT",
            "conv-1",
            "https://evil.example/c/conv-1"
        ));
        assert!(!is_verified_browser_url(
            "ChatGPT",
            "conv-1",
            "https://chatgpt.com/c/other"
        ));
    }
}
