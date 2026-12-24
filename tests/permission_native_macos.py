"""Native macOS Claude Code smoke test. Only synthetic messages over loopback.

Pass a signed standalone Claude 2.1.357 executable and installed AITM bin
directory outside /Users. No provider credentials or personal profile required.
The synthetic gateway can request only pwd, ls or a synthetic README in a temporary project.
"""

import argparse
import fcntl
import http.server
import json
import os
import pty
import re
import select
import shlex
import struct
import subprocess
import tempfile
import termios
import threading
import time
from pathlib import Path

from permission_macos import ForegroundCheck, Journey


class Gateway(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        msg = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        hist = msg.get("messages", [])
        results = [
            x
            for m in hist
            if isinstance(m.get("content"), list)
            for x in m["content"]
            if x.get("type") == "tool_result"
        ]
        if results:
            self.server.results = results
        if "count_tokens" in self.path:
            self.send_response(200)
            self.end_headers()
            self.wfile.write(b'{"input_tokens":20}')
            return
        step = len(results)
        done = not msg.get("tools") or step >= len(self.server.commands)
        uid = f"toolu_{step + 1:02}"
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()

        def emit(t, **obj):
            self.wfile.write(
                (
                    "event: "
                    + t
                    + "\ndata: "
                    + json.dumps(dict(type=t, **obj))
                    + "\n\n"
                ).encode()
            )
            self.wfile.flush()

        emit(
            "message_start",
            message=dict(
                type="message",
                id="msg_01",
                role="assistant",
                model=msg["model"],
                content=[],
                usage=dict(input_tokens=12, output_tokens=0),
            ),
        )
        if not done:
            emit(
                "content_block_start",
                index=0,
                content_block=dict(
                    type="tool_use",
                    id=uid,
                    name="Read" if self.server.commands[step] == "read" else "Bash",
                    input={},
                ),
            )
            emit(
                "content_block_delta",
                index=0,
                delta=dict(
                    type="input_json_delta",
                    partial_json=json.dumps(
                        dict(file_path=str(self.server.file))
                        if self.server.commands[step] == "read"
                        else dict(
                            command=self.server.commands[step],
                            description="Check project directory",
                        )
                    ),
                ),
            )
        else:
            emit(
                "content_block_start", index=0, content_block=dict(type="text", text="")
            )
            emit(
                "content_block_delta",
                index=0,
                delta=dict(type="text_delta", text="Done."),
            )
        emit("content_block_stop", index=0)
        emit(
            "message_delta",
            delta=dict(
                stop_reason="end_turn" if done else "tool_use", stop_sequence=None
            ),
            usage=dict(output_tokens=12),
        )
        emit("message_stop")

    def log_message(self, *a):
        pass


def run(root, command, env, claude, commands):
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Gateway)
    server.results = []
    server.commands = commands
    threading.Thread(target=server.serve_forever, daemon=True).start()
    work = root / "Atlas"
    work.mkdir()
    server.file = work / "README.md"
    server.file.write_text("AITM_SYNTHETIC_REVIEW")
    config = root / "claude-config"
    config.mkdir(exist_ok=True)
    (config / ".claude.json").write_text(
        json.dumps(
            dict(
                hasCompletedOnboarding=True,
                lastOnboardingVersion="2.1.357",
                theme="dark",
                projects={str(work): dict(hasTrustDialogAccepted=True)},
            )
        )
    )
    (config / "settings.json").write_text(
        json.dumps(
            dict(
                permissions={
                    "defaultMode": "default",
                    "ask": ["Bash(pwd)", "Bash(ls)", "Read"],
                },
                autoUpdatesChannel="stable",
            )
        )
    )
    (root / "bin").mkdir()
    (root / "bin/claude").symlink_to(claude)
    port = server.server_port
    policy = f'''(version 1)(allow default)
 (deny network*)(allow network-outbound (remote ip "localhost:{port}"))
 (allow network* (local unix-socket)(remote unix-socket))
 (deny file-read* (subpath "/Users") (subpath "/Library/Keychains"))
 (deny file-write*)(allow file-write* (subpath "{root}") (subpath "/dev"))
 (deny mach-lookup (global-name "com.apple.securityd") (global-name "com.apple.securityd.xpc") (global-name "com.apple.security.agent") (global-name "com.apple.security.Keychain-Circle-Notification"))
 (deny process-exec (literal "/usr/bin/security"))'''
    child = dict(
        CLAUDE_CODE_TMPDIR=str(root),
        HOME=str(root),
        CLAUDE_CONFIG_DIR=str(config),
        TMPDIR=str(root) + "/",
        PATH=str(root / "bin") + ":/usr/bin:/bin:/usr/sbin:/sbin",
        TERM="xterm-256color",
        LANG="en_US.UTF-8",
        SHELL="/bin/bash",
        USER="fixture",
        ANTHROPIC_BASE_URL=f"http://127.0.0.1:{port}",
        ANTHROPIC_AUTH_TOKEN="fixture-only",
        DISABLE_AUTOUPDATER="1",
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
        CLAUDE_CODE_DISABLE_AUTO_MEMORY="1",
        DISABLE_TELEMETRY="1",
        DISABLE_ERROR_REPORTING="1",
        **env,
    )
    m, s = pty.openpty()
    fcntl.ioctl(s, termios.TIOCSWINSZ, struct.pack("HHHH", 44, 120, 0, 0))

    def session():
        os.setsid()
        fcntl.ioctl(s, termios.TIOCSCTTY, 0)

    p = subprocess.Popen(
        [
            "/usr/bin/sandbox-exec",
            "-p",
            policy,
            "/bin/sh",
            "-c",
            "exec " + command,
        ],
        cwd=work,
        stdin=s,
        stdout=s,
        stderr=s,
        env=child,
        preexec_fn=session,
    )
    os.close(s)
    return p, m, server


def read(m, secs):
    t = time.time() + secs
    data = b""
    while time.time() < t:
        if select.select([m], [], [], 0.05)[0]:
            try:
                b = os.read(m, 65536)
            except OSError:
                break
            if not b:
                break
            data += b
    return re.sub(
        r"\x1b(?:\[[0-9;?<>:]*[ -/]*[@-~]|\][^\x07]*\x07|.)",
        "",
        data.decode(errors="replace"),
    )


def exercise(j, claude, mode):
    j.launch()
    j.click(j.loc["nav.settings"])
    if mode in ("original", "roundtrip"):
        j.shot("01-settings")
    j.click("permission-enable")
    j.find("permission-copy")
    assert json.loads(j.profile.read_text())["hooks"]["PermissionRequest"][0]["hooks"][
        0
    ]["command"] == str(j.bins / "aitm")
    prefix = j.loc["common.copy"] + " · "
    command = j.find(prefix + "claude --settings ", label=True).removeprefix(prefix)
    assert shlex.split(command) == ["claude", "--settings", str(j.profile)]
    if mode in ("original", "roundtrip"):
        j.shot("02-connected")
    j.click(j.loc["nav.monitor"])
    commands = (
        ["pwd", "ls"]
        if mode == "roundtrip"
        else (["read"] if mode == "read" else ["pwd"])
    )
    p, m, server = run(
        j.root,
        command,
        {"AITM_HOME": str(j.home), "AITM_AUTO_DISCOVERY": "0"},
        claude,
        commands,
    )
    try:
        j.fg.track(p.pid)
        out = read(m, 2.5)
        if "Make auto mode" in out:
            # Decline mode migration inside this disposable PTY. No OS input events.
            os.write(m, b"\x1b")
            read(m, 0.8)
        reg = j.root / "claude-config/sessions" / f"{p.pid}.json"
        sid = json.loads(reg.read_text())["sessionId"]
        os.write(m, b"Check the current working directory")
        time.sleep(0.25)
        os.write(m, b"\r")
        read(m, 1.3)
        j.find("Atlas / " + sid, True, label=True)
        old = j.find("permission-allow-")
        ax = j.find(j.loc["permission.allow"] + " · Claude Code", label=True)
        target = " · Read · " + str(server.file) if mode == "read" else " · Bash · pwd"
        assert sid in ax and str(j.root / "Atlas") in ax and ax.endswith(target), ax
        assert not j.ipc(op="snapshot")["snapshot"]["sessions"]
        assert j.ipc(op="permission_answer", choice="Allow").get("error")
        j.shot("04-review")
        if mode == "read":
            j.click(old)
            j.absent(old)
            read(m, 2)
            assert server.results and "AITM_SYNTHETIC_REVIEW" in str(
                server.results[0]["content"]
            ), server.results
            print("Official Claude read only the expected synthetic README.")
        elif mode == "roundtrip":
            j.click(old)
            j.absent(old)
            read(m, 1.4)
            assert (
                server.results
                and not server.results[0].get("is_error")
                and server.results[0]["content"] == str(j.root / "Atlas")
            ), server.results
            print(
                "Official Claude returned the exact isolated project path after Allow once."
            )
            assert j.find("permission-allow-") != old
            assert j.find(
                j.loc["permission.deny"] + " · Claude Code", label=True
            ).endswith(" · Bash · ls")
            assert j.find(old, timeout=0) is None and len(server.results) == 1
            j.shot("05-changed")
            j.click("permission-deny-")
            j.absent("permission-allow-")
            read(m, 1.5)
            assert (
                len(server.results) == 2
                and server.results[-1].get("is_error")
                and "denied by hook" in server.results[-1]["content"]
            ), server.results
            j.shot("06-written")
            print(
                "Fresh request ID and changed command. Official Claude reported permission denied by hook."
            )
        else:
            if mode == "original":
                j.click("permission-original-")
            elif mode == "expired":
                read(m, 18.5)
            elif mode == "cancel":
                os.write(m, b"\x1b")
                read(m, 1)
            elif mode == "pause":
                assert not j.ipc(op="observe", source="Claude Code", enabled=False).get(
                    "error"
                )
            elif mode == "disconnect":
                j.click(j.loc["nav.settings"])
                j.click("permission-enable")
                assert not j.profile.exists()
            elif mode == "close":
                j.app.terminate()
                j.app.wait(timeout=8)
            elif mode == "rotation":
                (j.home / "ipc.key").write_text("rotated-test-key")
                j.click(old)
            else:
                raise ValueError(mode)
            if mode != "close":
                j.absent(old)
            read(m, 0.9)
            assert not server.results, server.results
            if mode in (
                "original",
                "expired",
                "disconnect",
                "close",
                "pause",
                "rotation",
            ):
                current = json.loads(reg.read_text())
                assert (
                    current.get("waitingFor") == "permission prompt"
                    and current["status"] == "waiting"
                ), current["status"]
            if mode in ("original", "expired", "disconnect"):
                j.shot("07-" + mode)
            print(mode, "returned no tool decision")
    finally:
        os.close(m)
        if p.poll() is None:
            p.terminate()
        server.shutdown()
        server.server_close()
        try:
            p.wait(timeout=3)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait(timeout=3)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("claude", type=Path)
    parser.add_argument("--mode", default="roundtrip")
    parser.add_argument("--lang", default="en")
    parser.add_argument("--size", default="wide")
    parser.add_argument("--captures", type=Path)
    args = parser.parse_args()
    subprocess.run(
        [
            "/usr/bin/codesign",
            "-v",
            '-R=anchor apple generic and identifier "com.anthropic.claude-code" and certificate leaf[subject.OU] = "Q6L2SF6YDW"',
            args.claude.resolve(),
        ],
        check=True,
    )
    with (
        tempfile.TemporaryDirectory(dir="/private/tmp", prefix="live-") as tmp,
        ForegroundCheck() as fg,
    ):
        root = Path(tmp)
        j = Journey(root, args.bins.resolve(), fg, args.lang, args.size, args.captures)
        new = root / "Team's Studio"
        j.home.rename(new)
        j.home = new
        j.env["AITM_HOME"] = str(new)
        j.profile = new / "claude-permissions.json"
        try:
            exercise(j, args.claude.resolve(), args.mode)
        finally:
            j.stop()


if __name__ == "__main__":
    main()
