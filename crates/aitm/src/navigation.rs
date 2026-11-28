//! Route an explicit panel action to a live browser profile. Acknowledgement is
//! returned only after the worker checks the current URL and activates the tab.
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
}
#[derive(Serialize, Deserialize)]
pub struct BrowserAck {
    pub ok: bool,
}
struct Pending {
    command: BrowserCommand,
    deadline: Instant,
    done: mpsc::Sender<bool>,
}
#[derive(Default)]
pub struct Browsers {
    profiles: Mutex<HashMap<String, (Uuid, mpsc::SyncSender<Pending>)>>,
}

impl Browsers {
    pub fn focus(&self, profile: &str, source: String, session: String) -> Result<()> {
        let sender = self
            .profiles
            .lock()
            .unwrap()
            .get(profile)
            .map(|(_, s)| s.clone())
            .context("Chrome 관측기와 연결되지 않았습니다")?;
        let (done, ack) = mpsc::channel();
        let timeout = Duration::from_millis(2500);
        let command = BrowserCommand::Focus {
            source,
            session,
            expires_at: chrono::Utc::now().timestamp_millis() + 2500,
        };
        sender
            .try_send(Pending {
                command,
                deadline: Instant::now() + timeout,
                done,
            })
            .map_err(|_| anyhow::anyhow!("Chrome 관측기가 응답할 수 없습니다"))?;
        ensure!(
            ack.recv_timeout(timeout)
                .context("Chrome 응답 대기 시간 초과")?,
            "해당 대화의 열린 탭을 찾을 수 없습니다"
        );
        Ok(())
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
                        let _ = p.done.send(false);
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
                let ack: BrowserAck = read_json(&mut *stream, 1024)?;
                if let Some(p) = pending {
                    let _ = p.done.send(ack.ok);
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
