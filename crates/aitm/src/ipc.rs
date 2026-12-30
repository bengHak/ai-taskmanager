use crate::{
    Event, Snapshot,
    hooks::Hook,
    locale::{CoreMsg, Locale, core_fmt_for, core_tr_for},
};
use anyhow::{Context, Result, ensure};
use directories::ProjectDirs;
use interprocess::local_socket::{Name, Stream, prelude::*};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
};
#[derive(Clone, Copy, Default, Serialize, Deserialize)]
pub struct CommandOptions {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub failure_streaks: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub latency: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_least_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub outcomes: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_model: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub by_session: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Snapshot,
    Usage {
        query: crate::usage::Query,
    },
    ClearUsageHistory,
    UsageEvents {
        offset: usize,
        known_revision: Option<i64>,
        refresh: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        report: Option<Box<crate::usage::events::ReportRequest>>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        content_only: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        prefer_saved: bool,
    },
    WorkspaceCatalog,
    ToolCalls {
        query: crate::tool_calls::ListQuery,
    },
    // A separate operation makes older collectors reject the filter explicitly.
    CommandToolCalls {
        query: crate::tool_calls::ListQuery,
        command: crate::tool_calls::commands::CommandFilter,
    },
    FailedCommandCalls {
        query: crate::tool_calls::ListQuery,
        command: crate::tool_calls::commands::CommandFilter,
    },
    ToolCallStats {
        query: crate::tool_calls::StatsQuery,
    },
    // Older collectors must reject this mode instead of returning ordinary tool stats.
    CommandStats {
        query: crate::tool_calls::StatsQuery,
        #[serde(flatten)]
        options: CommandOptions,
    },
    RecordToolCalls {
        records: Vec<crate::tool_calls::ToolCallRecord>,
    },
    BrowserCoverage {
        source: Option<String>,
        session: Option<String>,
    },
    ListenBrowser {
        profile: String,
    },
    Rename {
        source: String,
        session: String,
        title: String,
    },
    Focus {
        source: String,
        session: String,
    },
    Prompt {
        source: String,
        session: String,
        request: String,
    },
    Prompts {
        sessions: Vec<(String, String)>,
    },
    UpdatePrompt {
        source: String,
        session: String,
        #[serde(default)]
        request: Option<String>,
        text: String,
    },
    Changes {
        after: Option<crate::Cursor>,
    },
    Inventory {
        report: Box<crate::inventory::Inventory>,
    },
    Observe {
        source: String,
        enabled: bool,
    },
    Service {
        status: crate::Service,
    },
    Ingest {
        event: Box<Event>,
    },
    Hook {
        hook: Hook,
    },
    Ack {
        source: String,
        session: String,
        result: String,
        value: bool,
    },
    AckResults {
        targets: Vec<(String, String, Vec<String>)>,
        value: bool,
    },
    AckIssue {
        source: String,
        session: String,
        acknowledged: bool,
    },
    AckAllIssues {
        #[serde(default)]
        sessions: Option<Vec<(String, String)>>,
    },
    ReconcileSession {
        source: String,
        session: String,
    },
    Rescan,
    RefreshBrowser {
        source: String,
        session: String,
    },
    ReopenBrowser {
        source: String,
        session: String,
    },
    RecordQuotaSnapshots {
        snapshots: Vec<crate::usage::quota_history::QuotaSnapshot>,
    },
    QuotaHistory {
        query: crate::usage::quota_history::QuotaHistoryQuery,
    },
    SessionToolRollups,
}
#[derive(Serialize, Deserialize)]
pub struct Envelope {
    pub key: String,
    pub request: Request,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IpcErrorCode {
    NotChromeConversation,
    UnverifiedWebUrl,
    BrowserRequestUnavailable,
    BrowserRequestChanged,
    NoObservedChromeTab,
    ChromeTabClosed,
    ChromeTabDiscarded,
    ChromeTabChangedFocus,
    ChromeWindowUnavailable,
    ChromeTabOpenFailed,
    ChromeTabMissingRefresh,
    ChromeTabChangedRefresh,
    ChromeWindowCommFailed,
    ChromeSnapshotFailed,
    ChromeReopenFailed,
    ChromePromptReadFailed,
    ChromeProfileDisconnected,
    ChromeObserverBusy,
    ChromeResponseLost,
    RenameInvalid,
    NoIssueToAck,
    TerminalNoTab,
    TerminalAutomationDenied,
    TerminalOpenTabFailed,
    TerminalSessionEnded,
    TerminalUnsupported,
    TerminalTmuxAddressInvalid,
    TerminalTmuxPaneUnverified,
    TerminalTmuxBinaryMissing,
    TerminalTmuxOpenFailed,
    TerminalTmuxPaneMissing,
    TerminalTmuxPaneChanged,
    TerminalTmuxTabAmbiguous,
    TerminalTmuxPaneNotActivated,
}

impl IpcErrorCode {
    pub const fn core_msg(self) -> CoreMsg {
        match self {
            Self::NotChromeConversation => CoreMsg::IpcNotChromeConversation,
            Self::UnverifiedWebUrl => CoreMsg::IpcUnverifiedWebUrl,
            Self::BrowserRequestUnavailable => CoreMsg::IpcBrowserRequestUnavailable,
            Self::BrowserRequestChanged => CoreMsg::IpcBrowserRequestChanged,
            Self::NoObservedChromeTab => CoreMsg::IpcNoObservedChromeTab,
            Self::ChromeTabClosed => CoreMsg::IpcChromeTabClosed,
            Self::ChromeTabDiscarded => CoreMsg::IpcChromeTabDiscarded,
            Self::ChromeTabChangedFocus => CoreMsg::IpcChromeTabChangedFocus,
            Self::ChromeWindowUnavailable => CoreMsg::IpcChromeWindowUnavailable,
            Self::ChromeTabOpenFailed => CoreMsg::IpcChromeTabOpenFailed,
            Self::ChromeTabMissingRefresh => CoreMsg::IpcChromeTabMissingRefresh,
            Self::ChromeTabChangedRefresh => CoreMsg::IpcChromeTabChangedRefresh,
            Self::ChromeWindowCommFailed => CoreMsg::IpcChromeWindowCommFailed,
            Self::ChromeSnapshotFailed => CoreMsg::IpcChromeSnapshotFailed,
            Self::ChromeReopenFailed => CoreMsg::IpcChromeReopenFailed,
            Self::ChromePromptReadFailed => CoreMsg::IpcChromePromptReadFailed,
            Self::ChromeProfileDisconnected => CoreMsg::IpcChromeProfileDisconnected,
            Self::ChromeObserverBusy => CoreMsg::IpcChromeObserverBusy,
            Self::ChromeResponseLost => CoreMsg::IpcChromeResponseLost,
            Self::RenameInvalid => CoreMsg::IpcRenameInvalid,
            Self::NoIssueToAck => CoreMsg::IpcNoIssueToAck,
            Self::TerminalNoTab => CoreMsg::TerminalNoTab,
            Self::TerminalAutomationDenied => CoreMsg::TerminalAutomationDenied,
            Self::TerminalOpenTabFailed => CoreMsg::TerminalOpenTabFailed,
            Self::TerminalSessionEnded => CoreMsg::TerminalSessionEnded,
            Self::TerminalUnsupported => CoreMsg::TerminalUnsupportedTerminal,
            Self::TerminalTmuxAddressInvalid => CoreMsg::TerminalTmuxAddressInvalid,
            Self::TerminalTmuxPaneUnverified => CoreMsg::TerminalTmuxPaneUnverified,
            Self::TerminalTmuxBinaryMissing => CoreMsg::TerminalTmuxBinaryMissing,
            Self::TerminalTmuxOpenFailed => CoreMsg::TerminalTmuxOpenFailed,
            Self::TerminalTmuxPaneMissing => CoreMsg::TerminalTmuxPaneMissing,
            Self::TerminalTmuxPaneChanged => CoreMsg::TerminalTmuxPaneChanged,
            Self::TerminalTmuxTabAmbiguous => CoreMsg::TerminalTmuxTabAmbiguous,
            Self::TerminalTmuxPaneNotActivated => CoreMsg::TerminalTmuxPaneNotActivated,
        }
    }

    pub fn message_for(self, loc: Locale, detail: Option<&str>) -> String {
        match self {
            Self::TerminalOpenTabFailed | Self::TerminalTmuxOpenFailed => {
                core_fmt_for(loc, self.core_msg(), &[("error", detail.unwrap_or(""))])
            }
            _ => core_tr_for(loc, self.core_msg()).to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IpcError {
    pub code: IpcErrorCode,
    pub detail: Option<String>,
}

impl IpcError {
    pub const fn new(code: IpcErrorCode) -> Self {
        Self { code, detail: None }
    }

    pub fn with_detail(code: IpcErrorCode, detail: impl Into<String>) -> Self {
        Self {
            code,
            detail: Some(detail.into()),
        }
    }

    pub fn message_for(&self, loc: Locale) -> String {
        self.code.message_for(loc, self.detail.as_deref())
    }
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message_for(Locale::En))
    }
}

impl std::error::Error for IpcError {}

pub fn localize_error(error: &anyhow::Error, loc: Locale) -> String {
    if let Some(ipc) = error.downcast_ref::<IpcError>() {
        return ipc.message_for(loc);
    }
    if let Some(host) = error.downcast_ref::<crate::setup::ChromeHostError>() {
        return host.message_for(loc).to_owned();
    }
    error.to_string()
}

#[derive(Default, Serialize, Deserialize)]
pub struct Reply {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_coverage: Option<crate::navigation::BrowserCoverage>,
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<IpcErrorCode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_detail: Option<String>,
    pub snapshot: Option<Snapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<crate::usage::Page>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_events: Option<crate::usage::events::Page>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_catalog: Option<crate::workspace::WorkspaceCatalog>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<crate::tool_calls::ListPage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_stats: Option<crate::tool_calls::StatsResponse>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_stats: Option<crate::tool_calls::commands::CommandReport>,
    // Older collectors can ignore unknown query fields. Confirm filtering on this very reply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tool_model_filtered: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<crate::navigation::BrowserPrompt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompts: Option<Vec<crate::prompt::SessionPrompt>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collector_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collector_build: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_history: Option<Vec<crate::usage::quota_history::QuotaSnapshot>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_tool_rollups: Option<crate::session_clusters::SessionToolRollupsReply>,
}
pub fn dir() -> Result<PathBuf> {
    let path = if let Some(s) = std::env::var_os("AITM_HOME") {
        PathBuf::from(s)
    } else {
        ProjectDirs::from("org", "AITM", "AITM")
            .context("missing app data directory")?
            .data_local_dir()
            .into()
    };
    Ok(path)
}
pub fn name() -> Result<Name<'static>> {
    #[cfg(unix)]
    {
        use interprocess::local_socket::GenericFilePath;
        use std::os::unix::{
            ffi::OsStrExt,
            fs::{DirBuilderExt, MetadataExt},
        };
        let data = dir()?;
        let mut socket = data.join("aitm.sock");
        if socket.as_os_str().as_bytes().len() > 100 {
            // Darwin sockaddr_un has only 104 bytes for the pathname. Keep
            // the database in the selected directory and shorten just the IPC path.
            let data_meta = fs::metadata(&data)?;
            let runtime = PathBuf::from("/tmp").join(format!("aitm-{}", data_meta.uid()));
            match fs::DirBuilder::new().mode(0o700).create(&runtime) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
            let meta = fs::symlink_metadata(&runtime)?;
            ensure!(
                meta.is_dir() && meta.uid() == data_meta.uid() && meta.mode() & 0o077 == 0,
                "insecure IPC directory"
            );
            socket = runtime.join(format!("{:x}-{:x}.sock", data_meta.dev(), data_meta.ino()));
        }
        Ok(socket.to_fs_name::<GenericFilePath>()?)
    }
    #[cfg(windows)]
    {
        use interprocess::local_socket::GenericNamespaced;
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        dir()?.hash(&mut hash);
        Ok(format!("aitm-{:016x}", hash.finish()).to_ns_name::<GenericNamespaced>()?)
    }
}
pub fn read_json<T: DeserializeOwned>(rd: impl Read, limit: u64) -> Result<T> {
    let cap = (limit.min(64 * 1024) as usize).max(8 * 1024);
    let mut buf = Vec::new();
    BufReader::with_capacity(cap, rd.take(limit + 1)).read_until(b'\n', &mut buf)?;
    ensure!(
        buf.len() as u64 <= limit && buf.last() == Some(&b'\n'),
        "invalid frame"
    );
    Ok(serde_json::from_slice(&buf)?)
}
pub fn write_json(w: &mut impl Write, v: &impl Serialize) -> Result<()> {
    let mut buf = Vec::with_capacity(512);
    serde_json::to_writer(&mut buf, v)?;
    buf.push(b'\n');
    w.write_all(&buf)?;
    w.flush()?;
    Ok(())
}
fn open_stream() -> Result<(Stream, String)> {
    let key = fs::read_to_string(dir()?.join("ipc.key")).context("start aitm-daemon first")?;
    let stream = Stream::connect(name()?).context("collector offline")?;
    #[cfg(unix)]
    stream.set_recv_timeout(Some(std::time::Duration::from_secs(4)))?;
    Ok((stream, key))
}
pub fn connect(request: Request) -> Result<Stream> {
    let (mut stream, key) = open_stream()?;
    write_json(&mut stream, &Envelope { key, request })?;
    Ok(stream)
}
pub fn send(request: Request) -> Result<Reply> {
    let stream = connect(request)?;
    read_reply(&stream)
}

fn read_reply(stream: &Stream) -> Result<Reply> {
    let reply: Reply = read_json(stream, 64 * 1024 * 1024)?;
    if let Some(code) = reply.error_code {
        return Err(anyhow::Error::new(IpcError {
            code,
            detail: reply.error_detail,
        }));
    }
    if let Some(s) = reply.error {
        anyhow::bail!("{s}")
    }
    Ok(reply)
}

#[cfg(target_os = "macos")]
pub fn send_with_collector_pid(request: Request) -> Result<(Reply, std::io::Result<u32>)> {
    let (mut stream, key) = open_stream()?;
    // The daemon may close its end as soon as it writes the reply.
    let pid = collector_peer_pid(&stream);
    write_json(&mut stream, &Envelope { key, request })?;
    Ok((read_reply(&stream)?, pid))
}

#[cfg(target_os = "macos")]
fn collector_peer_pid(stream: &Stream) -> std::io::Result<u32> {
    use std::{
        mem::size_of_val,
        os::fd::{AsFd, AsRawFd},
    };

    let Stream::UdSocket(socket) = stream;
    let mut pid: libc::pid_t = 0;
    let mut len = size_of_val(&pid) as libc::socklen_t;
    // LOCAL_PEERPID identifies the daemon of this connection, even after an app move.
    let status = unsafe {
        libc::getsockopt(
            socket.as_fd().as_raw_fd(),
            libc::SOL_LOCAL,
            libc::LOCAL_PEERPID,
            (&mut pid as *mut libc::pid_t).cast(),
            &mut len,
        )
    };
    if status != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if pid <= 1 || len as usize != size_of_val(&pid) {
        return Err(std::io::Error::other("invalid collector peer"));
    }
    Ok(pid as u32)
}
