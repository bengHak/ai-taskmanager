use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, ChildStdout, Stdio},
    sync::mpsc,
    thread,
};

const LIMIT: u64 = 4 * 1024 * 1024;
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn start(mut cmd: Command) -> Result<(Running, ChildStdout), Failure> {
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let mut child = Running(cmd.spawn().map_err(|_| Failure::MissingCli)?);
    let stdout = child.0.stdout.take().ok_or(Failure::Request)?;
    Ok((child, stdout))
}
pub(super) fn output(cmd: Command, budget: &Budget) -> Result<(bool, Vec<u8>), Failure> {
    output_with_input(cmd, budget, &[])
}

pub(super) fn output_with_input(
    cmd: Command,
    budget: &Budget,
    input: &[u8],
) -> Result<(bool, Vec<u8>), Failure> {
    budget.check()?;
    let (mut child, stdout) = start(cmd)?;
    if let Some(mut pipe) = child.0.stdin.take() {
        pipe.write_all(input).map_err(|_| Failure::Request)?;
    }
    let read = thread::spawn(move || {
        let mut bytes = vec![];
        stdout.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() as u64 <= LIMIT).then_some(bytes)
    });
    loop {
        budget.check()?;
        if read.is_finished()
            && let Some(status) = child.0.try_wait().map_err(|_| Failure::Request)?
        {
            let bytes = read.join().ok().flatten().ok_or(Failure::Request)?;
            return Ok((status.success(), bytes));
        }
        thread::sleep(Duration::from_millis(25));
    }
}

pub(super) struct Rpc {
    child: Running,
    lines: mpsc::Receiver<Value>,
}
impl Rpc {
    pub fn open(cmd: Command) -> Result<Self, Failure> {
        let (child, stdout) = start(cmd)?;
        let (send, lines) = mpsc::sync_channel(64);
        thread::spawn(move || {
            let mut input = BufReader::new(stdout.take(LIMIT));
            let mut buf = Vec::new();
            while input.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                if let Ok(value) = serde_json::from_slice(&buf)
                    && send.send(value).is_err()
                {
                    break;
                }
                buf.clear();
            }
        });
        Ok(Self { child, lines })
    }
    #[cfg(test)]
    pub fn wait_ready(&self, timeout: Duration) -> Result<(), Failure> {
        let deadline = Instant::now() + timeout;
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Err(Failure::Timeout);
            };
            match self.lines.recv_timeout(remaining) {
                Ok(v) if v["ready"] == true => return Ok(()),
                Ok(_) => {}
                Err(mpsc::RecvTimeoutError::Timeout) => return Err(Failure::Timeout),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Failure::Request),
            }
        }
    }
    pub fn send(&mut self, msg: Value) -> Result<(), Failure> {
        let pipe = self.child.0.stdin.as_mut().ok_or(Failure::Request)?;
        writeln!(pipe, "{msg}")
            .and_then(|_| pipe.flush())
            .map_err(|_| Failure::Request)
    }
    pub(super) fn next(&self, budget: &Budget) -> Result<Value, Failure> {
        loop {
            budget.check()?;
            match self.lines.recv_timeout(Duration::from_millis(40)) {
                Ok(value) => return Ok(value),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Failure::Request),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    pub fn response(
        &self,
        id: i32,
        budget: &Budget,
        abort_on_account_switch: bool,
    ) -> Result<Value, Failure> {
        loop {
            budget.check()?;
            match self.lines.recv_timeout(Duration::from_millis(40)) {
                Ok(v) if v["id"] == id => {
                    if v["error"]["code"] == -32601 {
                        return Err(Failure::Unsupported);
                    }
                    return v.get("result").cloned().ok_or(Failure::Request);
                }
                Ok(v) if v.get("id").is_none() => {
                    // Asynchronous JSON-RPC notifications: ignore during initialize/initial
                    // account/read, and ignore startup hydration (`workspaceRoutingReady`)
                    // emitted by codex-cli 0.177+. Genuine mid-flight account switches are
                    // caught both here and by the post-read `account/read` identity check.
                    if abort_on_account_switch
                        && v["method"] == "account/updated"
                        && v["params"]["reason"].as_str() != Some("workspaceRoutingReady")
                    {
                        return Err(Failure::AccountChanged);
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(Failure::Request),
                _ => {}
            }
        }
    }
}
