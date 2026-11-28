use super::*;
fn start_collector() -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let path = std::env::current_exe()?
        .with_file_name(format!("aitm-daemon{}", std::env::consts::EXE_SUFFIX));
    let mut command = Command::new(path);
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

pub fn subscribe() -> mpsc::Receiver<Result<Snapshot, String>> {
    let (tx, recv) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut cursor = None;
        let mut next_launch = std::time::Instant::now();
        loop {
            let mut response = send(Request::Changes {
                after: cursor.clone(),
            });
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
                .and_then(|r| {
                    r.snapshot
                        .ok_or_else(|| std::io::Error::other("missing snapshot").into())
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
