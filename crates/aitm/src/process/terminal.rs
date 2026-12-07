//! Return to a verified, existing Terminal.app tab or tmux pane.
use crate::ProcessKey;
use anyhow::{Context, Result, bail, ensure};
use std::{os::unix::fs::FileTypeExt, path::Path, process::Command};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const TERMINAL: &str = "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal";
const LOGIN: &str = "/usr/bin/login";
const NO_TAB: &str =
    "원본 Terminal 탭을 찾을 수 없습니다. 실행 중인 탭 또는 세션 상세를 확인해 주세요.";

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
    ensure!(valid_tty(tty), "{NO_TAB}");
    let result = output(Command::new("/usr/bin/osascript").args(["-e", FOCUS_TAB, tty]));
    let found = result.map_err(|error| {
        if error.to_string().contains("-1743") {
            anyhow::anyhow!("macOS 시스템 설정 → 개인정보 보호 및 보안 → 자동화에서 Terminal 제어를 허용해 주세요.")
        } else {
            anyhow::anyhow!("Terminal 탭을 열 수 없습니다. {error}")
        }
    })?;
    ensure!(found == "true", "{NO_TAB}");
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
    let process = system.process(pid).context("원본 세션이 종료되었습니다.")?;
    ensure!(
        process.start_time() == key.start,
        "원본 세션이 종료되었습니다."
    );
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
    ensure!(
        includes_terminal(&system, &ancestors),
        "이 터미널은 원본 이동을 지원하지 않습니다. 현재는 Terminal.app과 그 안의 tmux를 지원합니다."
    );
    let tty = output(Command::new("/bin/ps").args(["-o", "tty=", "-p", &key.pid.to_string()]))?;
    refresh(&mut system, pid);
    ensure!(
        system
            .process(pid)
            .is_some_and(|p| p.start_time() == key.start),
        "원본 세션이 종료되었습니다."
    );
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
    let (socket, server) = tmux_address(address).context("tmux 연결 정보를 확인할 수 없습니다.")?;
    ensure!(
        id(pane, '%')
            && ancestors.contains(&server)
            && socket.metadata().is_ok_and(|m| m.file_type().is_socket()),
        "원본 tmux pane을 확인할 수 없습니다."
    );
    let tmux = system
        .process(server)
        .and_then(|p| p.exe())
        .filter(|exe| exe.file_name().is_some_and(|name| name == "tmux"))
        .context("tmux 실행 파일을 확인할 수 없습니다.")?
        .to_owned();
    let run = |args: &[&str]| {
        output(Command::new(&tmux).arg("-S").arg(socket).args(args))
            .map_err(|error| anyhow::anyhow!("tmux pane을 열 수 없습니다. {error}"))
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
        bail!("원본 tmux pane을 찾을 수 없습니다.");
    };
    ensure!(
        server_id.parse::<u32>() == Ok(server.as_u32())
            && *pane_id == pane
            && id(session, '$')
            && id(window, '@')
            && pane_pid
                .parse::<u32>()
                .is_ok_and(|pid| ancestors.contains(&Pid::from_u32(pid))),
        "원본 tmux pane이 바뀌었습니다."
    );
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
        _ => bail!(
            "원본 tmux pane을 열 Terminal.app 탭을 하나로 확인할 수 없습니다. 연결된 탭을 확인해 주세요."
        ),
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
    ensure!(
        active == pane,
        "원본 tmux pane이 활성화되지 않았습니다. 연결된 창을 확인해 주세요."
    );
    Ok(())
}
