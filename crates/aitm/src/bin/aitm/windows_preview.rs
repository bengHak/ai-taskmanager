//! Supervise the Windows ZIP preview using only the bundled executables.
use aitm::Snapshot;
use anyhow::{Context, Result, ensure};
use std::{
    env, fs,
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering::Relaxed},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{
    Console::{
        CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT, GetConsoleCP, SetConsoleCtrlHandler,
    },
    Threading::CREATE_NO_WINDOW,
};

const POLL: Duration = Duration::from_millis(100);
static CANCELLED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn console_control(event: u32) -> i32 {
    match event {
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT => {
            CANCELLED.store(true, Relaxed);
            if event == CTRL_CLOSE_EVENT {
                // Windows terminates this process when the close handler returns.
                // Keep it alive briefly so the main thread can stop its children.
                thread::sleep(Duration::from_secs(4));
            }
            1
        }
        _ => 0,
    }
}

struct OwnedChild(Child);

impl OwnedChild {
    fn start(command: &mut Command, name: &str) -> Result<Self> {
        ensure!(!CANCELLED.load(Relaxed), "Preview cancelled");
        Ok(Self(
            command
                .spawn()
                .with_context(|| format!("Could not start {name}"))?,
        ))
    }

    fn check(&mut self, name: &str) -> Result<()> {
        if let Some(status) = self.0.try_wait()? {
            anyhow::bail!("{name} exited during the preview ({status})");
        }
        Ok(())
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

pub(super) fn run(session_count: usize) -> Result<()> {
    // The callback only touches a static flag. Child and profile ownership stay here.
    // A caller can also run the launcher without an attached console.
    if unsafe { GetConsoleCP() != 0 && SetConsoleCtrlHandler(Some(console_control), 1) == 0 } {
        return Err(std::io::Error::last_os_error()).context("Could not register preview cleanup");
    }
    let profile = tempfile::Builder::new()
        .prefix("aitm-preview-")
        .tempdir()
        .context("Could not create a temporary preview profile")?;
    let result = open(profile.path(), session_count);
    if result.is_err() && !CANCELLED.load(Relaxed) {
        for name in ["collector.log", "feed.log"] {
            if let Ok(log) = fs::read_to_string(profile.path().join(name)) {
                eprint!("{log}");
            }
        }
    }
    let cleanup = profile
        .close()
        .context("Could not remove the preview profile");
    if !CANCELLED.load(Relaxed) {
        result?;
    }
    cleanup
}

fn open(profile: &Path, session_count: usize) -> Result<()> {
    let exe = env::current_exe()?;
    let command = |name: &str| {
        let mut command = Command::new(exe.with_file_name(name));
        command
            .creation_flags(CREATE_NO_WINDOW)
            .env("AITM_HOME", profile)
            .env("AITM_AUTO_DISCOVERY", "0")
            .env("AITM_DISABLE_UPDATE_CHECK", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
    };
    fs::write(profile.join("onboarding"), "done\n")?;
    let snapshot_path = profile.join("preview-snapshot.json");
    let mut collector = OwnedChild::start(
        command("aitm-daemon.exe").stderr(fs::File::create(profile.join("collector.log"))?),
        "the preview collector",
    )?;
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut feed = None;
    loop {
        check_startup(deadline, &mut collector, feed.as_mut())?;
        let mut probe = OwnedChild::start(
            command("aitm.exe")
                .arg("snapshot")
                .stdout(fs::File::create(&snapshot_path)?),
            "the preview readiness check",
        )?;
        let status = loop {
            if let Some(status) = probe.0.try_wait()? {
                break status;
            }
            check_startup(deadline, &mut collector, feed.as_mut())?;
            thread::sleep(POLL);
        };
        if status.success() {
            let snapshot: Snapshot = serde_json::from_reader(fs::File::open(&snapshot_path)?)?;
            if feed.is_none() {
                feed = Some(OwnedChild::start(
                    command("aitm.exe")
                        .args(["demo", "--live"])
                        .stderr(fs::File::create(profile.join("feed.log"))?),
                    "the sample feed",
                )?);
            } else if snapshot.sessions.len() == session_count {
                break;
            }
        }
        thread::sleep(POLL);
    }
    let mut desktop = OwnedChild::start(
        command("aitm-desktop.exe").env("AITM_PREVIEW_MANAGES_COLLECTOR", "1"),
        "the preview desktop",
    )?;
    while !CANCELLED.load(Relaxed) {
        if let Some(status) = desktop.0.try_wait()? {
            ensure!(status.success(), "The preview desktop exited ({status})");
            break;
        }
        collector.check("The preview collector")?;
        if let Some(feed) = &mut feed {
            feed.check("The sample feed")?;
        }
        thread::sleep(POLL);
    }
    Ok(())
}

fn check_startup(
    deadline: Instant,
    collector: &mut OwnedChild,
    feed: Option<&mut OwnedChild>,
) -> Result<()> {
    ensure!(!CANCELLED.load(Relaxed), "Preview cancelled");
    ensure!(
        Instant::now() < deadline,
        "Timed out waiting for the sample sessions"
    );
    collector.check("The preview collector")?;
    if let Some(feed) = feed {
        feed.check("The sample feed")?;
    }
    Ok(())
}
