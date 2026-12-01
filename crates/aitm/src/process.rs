//! Attribute only a verified native Claude ancestor to the session that invoked its hook.
use crate::ProcessKey;
use sysinfo::{Pid, ProcessesToUpdate, System};

#[cfg(target_os = "macos")]
pub mod terminal;

pub fn claude_ancestor() -> Option<ProcessKey> {
    let mut sys = System::new();
    let mut pid = Pid::from_u32(std::process::id());
    for _ in 0..8 {
        sys.refresh_processes(ProcessesToUpdate::Some(&[pid]), true);
        let p = sys.process(pid)?;
        if p.exe()?.file_name()?.to_str().is_some_and(|n| {
            n.eq_ignore_ascii_case("claude") || n.eq_ignore_ascii_case("claude.exe")
        }) {
            return Some(ProcessKey {
                pid: pid.as_u32(),
                start: p.start_time(),
            });
        }
        pid = p.parent()?;
    }
    None
}
