//! Return to a verified, existing Terminal.app tab or tmux pane.
use crate::{
    ProcessKey,
    ipc::{IpcError, IpcErrorCode},
};
use anyhow::{Result, bail};
use std::{os::unix::fs::FileTypeExt, path::Path, process::Command};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const TERMINAL: &str = "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal";
const LOGIN: &str = "/usr/bin/login";

const FOCUS_TAB: &str = r#"
on run argv
    set targetTTY to item 1 of argv
    with timeout of 5 seconds
        tell application id "com.apple.Terminal"
            repeat with terminalWindow in windows
                repeat with terminalTab in tabs of terminalWindow
                    if tty of terminalTab is targetTTY then
                        set windowID to id of terminalWindow
                        set selected of terminalTab to true
                        set miniaturized of window id windowID to false
                        set frontmost of window id windowID to true
                        activate
                        return tty of selected tab of window id windowID is targetTTY
                    end if
                end repeat
            end repeat
        end tell
    end timeout
    return false
end run
"#;

fn output(command: &mut Command) -> Result<String> {
    let output = command.output()?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn refresh(system: &mut System, pid: Pid) {
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_exe(UpdateKind::OnlyIfNotSet),
    );
}

fn ancestry(system: &mut System, mut pid: Pid) -> Vec<Pid> {
    let mut ancestry = Vec::new();
    for _ in 0..32 {
        refresh(system, pid);
        let Some(process) = system.process(pid) else {
            break;
        };
        ancestry.push(pid);
        let parent = process.parent().or_else(|| {
            // Terminal starts shells through setuid login. On macOS, sysinfo
            // can read its executable while its BSD process info is denied.
            if process.exe() != Some(Path::new(LOGIN)) {
                return None;
            }
            output(Command::new("/bin/ps").args(["-o", "ppid=", "-p", &pid.to_string()]))
                .ok()?
                .parse::<u32>()
                .ok()
                .map(Pid::from_u32)
        });
        let Some(parent) = parent.filter(|parent| parent.as_u32() > 1) else {
            break;
        };
        pid = parent;
    }
    ancestry
}

fn includes_terminal(system: &System, ancestors: &[Pid]) -> bool {
    ancestors
        .iter()
        .any(|&pid| system.process(pid).and_then(|p| p.exe()) == Some(Path::new(TERMINAL)))
}

fn number(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit())
}

fn id(value: &str, prefix: char) -> bool {
    value.strip_prefix(prefix).is_some_and(number)
}

fn valid_tty(tty: &str) -> bool {
    tty.strip_prefix("/dev/ttys").is_some_and(number)
}

fn focus_tab(tty: &str) -> Result<()> {
    if !valid_tty(tty) {
        return Err(IpcError::new(IpcErrorCode::TerminalNoTab).into());
    }
    let result = output(Command::new("/usr/bin/osascript").args(["-e", FOCUS_TAB, tty]));
    let found = result.map_err(|error| {
        if error.to_string().contains("-1743") {
            anyhow::Error::new(IpcError::new(IpcErrorCode::TerminalAutomationDenied))
        } else {
            anyhow::Error::new(IpcError::with_detail(
                IpcErrorCode::TerminalOpenTabFailed,
                error.to_string(),
            ))
        }
    })?;
    if found != "true" {
        return Err(IpcError::new(IpcErrorCode::TerminalNoTab).into());
    }
    Ok(())
}

/// Best-effort read-only description of a verified terminal/tmux origin.
pub fn describe(key: ProcessKey) -> Option<String> {
    let pid = Pid::from_u32(key.pid);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_environ(UpdateKind::OnlyIfNotSet),
    );
    let ancestors = ancestry(&mut system, pid);
    let process = system.process(pid)?;
    if process.start_time() != key.start {
        return None;
    }
    let env = |name: &str| {
        process
            .environ()
            .iter()
            .filter_map(|entry| entry.to_str())
            .find_map(|entry| entry.strip_prefix(name))
    };
    if let Some((address, pane)) = env("TMUX=").zip(env("TMUX_PANE="))
        && let Some((socket, server)) = tmux_address(address)
        && id(pane, '%')
        && ancestors.contains(&server)
        && socket.metadata().is_ok_and(|m| m.file_type().is_socket())
    {
        return Some(format!("Terminal.app · tmux {pane}"));
    }
    includes_terminal(&system, &ancestors).then(|| "Terminal.app".into())
}

pub fn focus(key: ProcessKey) -> Result<()> {
    let pid = Pid::from_u32(key.pid);
    let mut system = System::new();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing().with_environ(UpdateKind::OnlyIfNotSet),
    );
    let ancestors = ancestry(&mut system, pid);
    let process = system
        .process(pid)
        .ok_or_else(|| IpcError::new(IpcErrorCode::TerminalSessionEnded))?;
    if process.start_time() != key.start {
        return Err(IpcError::new(IpcErrorCode::TerminalSessionEnded).into());
    }
    let env = |name: &str| {
        process
            .environ()
            .iter()
            .filter_map(|entry| entry.to_str())
            .find_map(|entry| entry.strip_prefix(name))
    };
    if let Some((address, pane)) = env("TMUX=").zip(env("TMUX_PANE=")) {
        let (address, pane) = (address.to_owned(), pane.to_owned());
        return focus_tmux(&mut system, &ancestors, &address, &pane);
    }
    if !includes_terminal(&system, &ancestors) {
        return Err(IpcError::new(IpcErrorCode::TerminalUnsupported).into());
    }
    let tty = output(Command::new("/bin/ps").args(["-o", "tty=", "-p", &key.pid.to_string()]))?;
    refresh(&mut system, pid);
    if !system
        .process(pid)
        .is_some_and(|p| p.start_time() == key.start)
    {
        return Err(IpcError::new(IpcErrorCode::TerminalSessionEnded).into());
    }
    focus_tab(&format!("/dev/{tty}"))
}

fn tmux_address(address: &str) -> Option<(&Path, Pid)> {
    let (server, session) = address.rsplit_once(',')?;
    let (socket, pid) = server.rsplit_once(',')?;
    let socket = Path::new(socket);
    let pid: u32 = pid.parse().ok()?;
    (socket.is_absolute() && pid > 1 && number(session)).then(|| (socket, Pid::from_u32(pid)))
}

fn focus_tmux(system: &mut System, ancestors: &[Pid], address: &str, pane: &str) -> Result<()> {
    let (socket, server) = tmux_address(address)
        .ok_or_else(|| IpcError::new(IpcErrorCode::TerminalTmuxAddressInvalid))?;
    if !(id(pane, '%')
        && ancestors.contains(&server)
        && socket.metadata().is_ok_and(|m| m.file_type().is_socket()))
    {
        return Err(IpcError::new(IpcErrorCode::TerminalTmuxPaneUnverified).into());
    }
    let tmux = system
        .process(server)
        .and_then(|p| p.exe())
        .filter(|exe| exe.file_name().is_some_and(|name| name == "tmux"))
        .ok_or_else(|| IpcError::new(IpcErrorCode::TerminalTmuxBinaryMissing))?
        .to_owned();
    let run = |args: &[&str]| {
        output(Command::new(&tmux).arg("-S").arg(socket).args(args)).map_err(|error| {
            anyhow::Error::new(IpcError::with_detail(
                IpcErrorCode::TerminalTmuxOpenFailed,
                error.to_string(),
            ))
        })
    };
    let location = run(&[
        "display-message",
        "-p",
        "-t",
        pane,
        "#{pid}\t#{pane_id}\t#{pane_pid}\t#{session_id}\t#{window_id}",
    ])?;
    let fields: Vec<_> = location.split('\t').collect();
    let [server_id, pane_id, pane_pid, session, window] = fields.as_slice() else {
        return Err(IpcError::new(IpcErrorCode::TerminalTmuxPaneMissing).into());
    };
    if !(server_id.parse::<u32>() == Ok(server.as_u32())
        && *pane_id == pane
        && id(session, '$')
        && id(window, '@')
        && pane_pid
            .parse::<u32>()
            .is_ok_and(|pid| ancestors.contains(&Pid::from_u32(pid))))
    {
        return Err(IpcError::new(IpcErrorCode::TerminalTmuxPaneChanged).into());
    }
    let clients = run(&[
        "list-clients",
        "-F",
        "#{client_pid}\t#{client_tty}\t#{session_id}",
    ])?;
    let mut local = vec![];
    for client in clients.lines() {
        let mut parts = client.split('\t');
        let (Some(pid), Some(tty), Some(attached)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if let Ok(pid) = pid.parse::<u32>()
            && valid_tty(tty)
        {
            let ancestors = ancestry(system, Pid::from_u32(pid));
            if includes_terminal(system, &ancestors) {
                local.push((tty, attached));
            }
        }
    }
    let mut attached = local.iter().filter(|(_, attached)| attached == session);
    let tty = match (attached.next(), attached.next(), local.as_slice()) {
        (Some((tty, _)), None, _) | (None, None, [(tty, _)]) => *tty,
        _ => return Err(IpcError::new(IpcErrorCode::TerminalTmuxTabAmbiguous).into()),
    };
    focus_tab(tty)?;
    let target = format!("{session}:{window}");
    run(&[
        "switch-client",
        "-c",
        tty,
        "-t",
        session,
        ";",
        "select-window",
        "-t",
        &target,
        ";",
        "select-pane",
        "-t",
        pane,
    ])?;
    let active = run(&["display-message", "-p", "-c", tty, "#{pane_id}"])?;
    if active != pane {
        return Err(IpcError::new(IpcErrorCode::TerminalTmuxPaneNotActivated).into());
    }
    Ok(())
}
