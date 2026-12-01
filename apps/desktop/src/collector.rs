use super::*;
fn collector_path() -> std::io::Result<std::path::PathBuf> {
    Ok(std::env::current_exe()?
        .with_file_name(format!("aitm-daemon{}", std::env::consts::EXE_SUFFIX)))
}

fn start_collector() -> std::io::Result<()> {
    use std::process::{Command, Stdio};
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

#[cfg(target_os = "macos")]
fn version(value: &str) -> Option<[u32; 3]> {
    let mut parts = value.split('.');
    let out = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    parts.next().is_none().then_some(out)
}

#[cfg(target_os = "macos")]
fn replace_outdated_collector(
    stream: &interprocess::local_socket::Stream,
    reply: &aitm::ipc::Reply,
) -> anyhow::Result<bool> {
    use anyhow::ensure;
    use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, Signal, System, UpdateKind};

    // 0.1.0 did not include its version in snapshot responses.
    let installed = version(reply.collector_version.as_deref().unwrap_or("0.1.0"));
    if !installed
        .zip(version(env!("CARGO_PKG_VERSION")))
        .is_some_and(|(current, bundled)| current < bundled)
    {
        return Ok(false);
    }
    let bundled = collector_path()?;
    ensure!(bundled.is_file(), "새 수집기 실행 파일을 찾을 수 없습니다.");
    let pid = Pid::from_u32(aitm::ipc::collector_peer_pid(stream)?);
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
        "기존 수집기 프로세스를 확인할 수 없습니다."
    );
    if std::env::var_os("AITM_HOME").is_none()
        && let Err(error) = aitm::setup::refresh_staged_chrome_host(&bundled.with_file_name("aitm"))
    {
        eprintln!(
            "Chrome 브리지를 업데이트할 수 없습니다. 연결 설정에서 다시 등록해 주세요. {error:#}"
        );
    }
    // The old daemon holds the collector lock until it exits. SQLite rolls back
    // an interrupted transaction before the new daemon reopens the database.
    ensure!(
        process.kill_with(Signal::Term) == Some(true),
        "기존 수집기를 종료할 수 없습니다."
    );
    Ok(true)
}

fn changes(after: Option<aitm::Cursor>) -> anyhow::Result<Option<aitm::ipc::Reply>> {
    let request = Request::Changes { after };
    #[cfg(target_os = "macos")]
    {
        let stream = aitm::ipc::connect(request)?;
        let reply = aitm::ipc::read_reply(&stream)?;
        if replace_outdated_collector(&stream, &reply)
            .map_err(|e| anyhow::anyhow!("수집기를 업데이트하지 못했습니다. {e:#}"))?
        {
            return Ok(None);
        }
        Ok(Some(reply))
    }
    #[cfg(not(target_os = "macos"))]
    send(request).map(Some)
}

pub fn subscribe() -> mpsc::Receiver<Result<Snapshot, String>> {
    let (tx, recv) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut cursor = None;
        let mut next_launch = std::time::Instant::now();
        loop {
            let mut response = changes(cursor.clone());
            if matches!(response, Ok(None)) {
                next_launch = std::time::Instant::now();
                cursor = None;
            }
            if let Err(error) = &response
                && error.downcast_ref::<std::io::Error>().is_some_and(|err| {
                    matches!(
                        err.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused
                    )
                })
                && std::time::Instant::now() >= next_launch
            {
                next_launch = std::time::Instant::now() + Duration::from_secs(30);
                if let Err(err) = start_collector() {
                    response = Err(err.into());
                }
            }
            let r = response
                .and_then(|r| match r {
                    Some(reply) => reply
                        .snapshot
                        .ok_or_else(|| anyhow::anyhow!("missing snapshot")),
                    None => Err(anyhow::anyhow!("수집기를 업데이트하는 중입니다.")),
                })
                .map_err(|e| format!("{e:#}"));
            if let Ok(s) = &r {
                cursor = s.sync.as_ref().map(|sync| sync.cursor.clone());
            }
            if tx.send(r).is_err() {
                break;
            }

            thread::sleep(Duration::from_secs(1));
        }
    });
    recv
}
