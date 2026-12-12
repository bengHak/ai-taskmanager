//! Control only the sibling collector, retaining platform-specific peer verification.
use crate::ipc::Request;
#[cfg(not(target_os = "macos"))]
use crate::ipc::send;
#[cfg(target_os = "macos")]
use crate::locale::t;
use std::thread;
fn collector_path() -> std::io::Result<std::path::PathBuf> {
    Ok(std::env::current_exe()?
        .with_file_name(format!("aitm-daemon{}", std::env::consts::EXE_SUFFIX)))
}

pub fn start_collector() -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    // The Windows package preview manages its own collector, including after a failure.
    if cfg!(windows) && std::env::var_os("AITM_PREVIEW_MANAGES_COLLECTOR").is_some() {
        return Err(std::io::Error::other("The preview collector stopped"));
    }
    let mut command = Command::new(collector_path()?);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    let mut child = command.spawn()?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

fn version(value: &str) -> Option<[u32; 3]> {
    let mut parts = value.split('.');
    let out = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    parts.next().is_none().then_some(out)
}

pub fn should_replace_collector(
    running_version: Option<&str>,
    running_build: Option<&str>,
    bundled_version: &str,
    bundled_build: &str,
) -> bool {
    // 0.1.0 did not include its version in snapshot responses.
    let Some(installed) = version(running_version.unwrap_or("0.1.0")) else {
        return false;
    };
    let Some(bundled) = version(bundled_version) else {
        return false;
    };
    if installed < bundled {
        return true;
    }
    if installed > bundled {
        return false;
    }
    // Same semver: replace legacy daemons without a build ID or daemons built
    // from a different `aitm` source fingerprint.
    running_build != Some(bundled_build)
}

#[cfg(target_os = "macos")]
fn replace_outdated_collector(
    peer_pid: std::io::Result<u32>,
    reply: &crate::ipc::Reply,
    allow_replace: bool,
) -> anyhow::Result<bool> {
    use anyhow::ensure;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System, UpdateKind};

    if !allow_replace
        || !should_replace_collector(
            reply.collector_version.as_deref(),
            reply.collector_build.as_deref(),
            env!("CARGO_PKG_VERSION"),
            crate::COLLECTOR_BUILD_ID,
        )
    {
        return Ok(false);
    }
    let bundled = collector_path()?;
    ensure!(
        bundled.is_file(),
        t(
            "새 수집기 실행 파일을 찾을 수 없습니다.",
            "Could not find the bundled collector binary."
        )
    );
    let pid = Pid::from_u32(peer_pid?);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::Always),
    );
    let Some(process) = system.process(pid) else {
        return Ok(true);
    };
    ensure!(
        process.exe().and_then(|p| p.file_name()) == bundled.file_name(),
        t(
            "기존 수집기 프로세스를 확인할 수 없습니다.",
            "Could not verify the existing collector process."
        )
    );
    if std::env::var_os("AITM_HOME").is_none()
        && let Err(error) =
            crate::setup::refresh_staged_chrome_host(&bundled.with_file_name("aitm"))
    {
        eprintln!(
            "{} {error:#}",
            t(
                "Chrome 브리지를 업데이트할 수 없습니다. 연결 설정에서 다시 등록해 주세요.",
                "Could not update Chrome bridge. Re-register in Settings → Connections."
            )
        );
    }
    // The old daemon holds the collector lock until it exits. SQLite rolls back
    // an interrupted transaction before the new daemon reopens the database.
    ensure!(
        process.kill_with(Signal::Term) == Some(true),
        t(
            "기존 수집기를 종료할 수 없습니다.",
            "Could not terminate the existing collector."
        )
    );
    Ok(true)
}

pub fn changes(
    after: Option<crate::Cursor>,
    allow_replace: bool,
) -> anyhow::Result<Option<crate::ipc::Reply>> {
    let request = Request::Changes { after };
    #[cfg(target_os = "macos")]
    {
        let (reply, peer_pid) = crate::ipc::send_with_collector_pid(request)?;
        if replace_outdated_collector(peer_pid, &reply, allow_replace).map_err(|e| {
            anyhow::anyhow!(
                "{} {e:#}",
                t(
                    "수집기를 업데이트하지 못했습니다.",
                    "Could not update the collector."
                )
            )
        })? {
            return Ok(None);
        }
        Ok(Some(reply))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = allow_replace;
        send(request).map(Some)
    }
}
