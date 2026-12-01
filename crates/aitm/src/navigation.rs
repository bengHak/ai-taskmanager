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
    Ping,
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
}
#[derive(Serialize, Deserialize)]
pub struct BrowserAck {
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
    ConversationChanged,
    WindowUnavailable,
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

impl Browsers {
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
                Some(FocusIssue::ConversationChanged) =>
                    "관측한 탭이 다른 대화로 바뀌었습니다. 원래 대화를 열어 주세요.",
                Some(FocusIssue::WindowUnavailable) =>
                    "Chrome 창을 활성화하지 못했습니다. 창을 열어 둔 상태에서 다시 시도해 주세요.",
                None => "Chrome 탭을 열지 못했습니다. AITM 확장을 새로고침하고 다시 시도해 주세요.",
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
                    .map_or(&BrowserCommand::Ping, |p| &p.command);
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
