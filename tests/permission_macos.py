"""Offline, passive macOS AX journey through the installed hook, daemon and desktop.

The native fixture only writes synthetic hook input and reads stdout. No tool executes.
"""

import argparse
import ctypes
import json
import os
import shutil
import socket
import subprocess
import tempfile
import time
from pathlib import Path

from macos_background import ForegroundCheck

ROOT = Path(__file__).resolve().parents[1]
SESSION = "f267a450-d0d7-4b93-a176-fa15aac14f02"
PROJECT = "/private/tmp/Atlas"
DRIVER = r"""
#include <stdio.h>
#include <stdlib.h>
#include <unistd.h>
#include <sys/wait.h>
int main(void) {
    char line[24000];
    while (fgets(line,sizeof line,stdin)) {
        int fd[2];
        if(pipe(fd)) return 2;
        pid_t child=fork();
        if(child==0) {
            close(fd[1]); dup2(fd[0],STDIN_FILENO); close(fd[0]);
            if(line[0]=='O') execl(getenv("CLI"),"aitm","hook",NULL);
            else execl(getenv("CLI"),"aitm",getenv("HOOK"),NULL);
            _exit(1);
        }
        close(fd[0]); dprintf(fd[1],"%s",line+1); close(fd[1]);
        int status; waitpid(child,&status,0);
        if(status) return 3;
        puts("END"); fflush(stdout);
    }
    return 0;
}
"""


class Journey:
    def __init__(self, root, bins, fg, lang, size, captures):
        self.root, self.bins, self.fg = root, bins, fg
        self.home = root / "data"
        self.home.mkdir()
        self.profile = self.home / "claude-permissions.json"
        self.captures = captures
        self.loc = json.loads((ROOT / f"apps/desktop/locales/{lang}.json").read_text())
        for name, value in [
            ("onboarding", "done"),
            ("top-bar", "off"),
            ("locale", lang),
        ]:
            (self.home / name).write_text(value)
        self.env = dict(
            os.environ,
            HOME=str(root),
            AITM_HOME=str(self.home),
            AITM_QA_BACKGROUND="1",
            AITM_LOCALE=lang,
            AITM_QA_WINDOW=size,
            AITM_DISABLE_UPDATE_CHECK="1",
            AITM_AUTO_DISCOVERY="0",
            AITM_TOKSCALE="0",
            ORCA_DATA_DIR=str(root / "orca"),
            GEMINI_CLI_HOME=str(root / "gemini"),
            CODEX_HOME=str(root / "codex"),
            CLAUDE_CONFIG_DIR=str(root / "claude-config"),
        )
        if captures:
            captures.mkdir(parents=True, exist_ok=True)
            self.env["AITM_QA_CAPTURE"] = "1"
        self.procs = []

    def start(self, *args):
        p = subprocess.Popen(
            args, env=self.env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True
        )
        self.procs.append(p)
        self.fg.track(p.pid)
        return p

    def ipc(self, **request):
        with socket.socket(socket.AF_UNIX) as s:
            s.settimeout(5)
            s.connect(str(self.home / "aitm.sock"))
            s.sendall(
                json.dumps(
                    {"key": (self.home / "ipc.key").read_text(), "request": request}
                ).encode()
                + b"\n"
            )
            return json.loads(s.makefile("rb").readline())

    def launch(self):
        self.daemon = self.start(self.bins / "aitm-daemon")
        for _ in range(300):
            assert self.daemon.poll() is None, self.daemon.returncode
            if (self.home / "ipc.key").exists() and (self.home / "aitm.sock").exists():
                break
            time.sleep(0.05)
        assert not self.ipc(op="snapshot").get("error")
        self.app = self.start(self.bins / "aitm-desktop")

    def find(self, prefix, click=False, timeout=8, label=False):
        ax = self.fg.accessibility

        def attr(el, key):
            with ax.attribute(el, key) as value:
                if value:
                    buf = ctypes.create_string_buffer(4096)
                    if ax.cf.CFStringGetCString(value, buf, len(buf), 0x08000100):
                        return buf.value.decode()
            return ""

        def visit(el):
            name = attr(el, "AXIdentifier")
            if label and attr(el, "AXRole") == "AXButton":
                name = attr(el, "AXTitle") or attr(el, "AXDescription")
            if name:
                seen.append(name)
                if name.startswith(prefix):
                    if click:
                        self.fg.check()
                        ax.press(el)
                        self.fg.check()
                    return name
            with ax.attribute(el, "AXChildren") as items:
                if items:
                    for i in range(ax.cf.CFArrayGetCount(items)):
                        result = visit(ax.cf.CFArrayGetValueAtIndex(items, i))
                        if result:
                            return result
            return None

        end = time.monotonic() + timeout
        while True:
            seen = []
            app = ax.ax.AXUIElementCreateApplication(self.app.pid)
            try:
                result = visit(app)
            finally:
                ax.cf.CFRelease(app)
            if result:
                if click:
                    print("AXPress", result, flush=True)
                    time.sleep(0.18)
                return result
            if not timeout:
                return None
            if time.monotonic() >= end:
                raise AssertionError((prefix, seen))
            time.sleep(0.12)

    def click(self, name):
        return self.find(name, True)

    def absent(self, prefix):
        for _ in range(40):
            if not self.find(prefix, timeout=0):
                return
            time.sleep(0.12)
        raise AssertionError(f"Still present: {prefix}")

    def shot(self, name):
        if self.captures:
            time.sleep(0.25)
            request = self.home / "capture.request"
            image = self.home / "capture.png"
            image.unlink(missing_ok=True)
            request.touch()
            for attempt in range(60):
                if image.exists():
                    shutil.move(image, self.captures / (name + ".png"))
                    return
                # Covered Metal windows can temporarily have no drawable.
                if attempt and attempt % 10 == 0 and not request.exists():
                    request.touch()
                time.sleep(0.4)
            raise AssertionError("Build with --features visual-tests for captures")

    def stop(self):
        for p in reversed(self.procs):
            if p.poll() is None:
                p.terminate()
                p.wait(timeout=8)

    def driver(self, session):
        # The parent has the exact --settings argument of the opt-in launch.
        self.env["CLI"] = str(self.bins / "aitm")
        self.env["HOOK"] = "permission-claude"
        if self.profile.exists():
            config = json.loads(self.profile.read_text())
            assert list(config["hooks"]) == ["PermissionRequest"]
            (group,) = config["hooks"]["PermissionRequest"]
            (hook,) = group["hooks"]
            assert hook == {
                "type": "command",
                "command": self.env["CLI"],
                "args": ["permission-claude"],
                "timeout": 25,
            }
            self.env["HOOK"] = hook["args"][0]
        driver = self.start(self.root / "claude", "--settings", self.profile)
        driver.session = session
        for event in ["UserPromptSubmit", "PermissionRequest"]:
            self.emit(driver, True, hook_event_name=event)
            assert self.result(driver) is None
        return driver

    def emit(self, p, observe=False, **changes):
        payload = {
            "session_id": p.session,
            "cwd": PROJECT,
            "permission_mode": "default",
            "hook_event_name": "PermissionRequest",
            "tool_name": "Bash",
            "tool_input": {"command": "git status --short"},
        }
        payload.update(changes)
        if observe:
            payload.pop("tool_input")
        p.stdin.write(("O" if observe else "P") + json.dumps(payload) + "\n")
        p.stdin.flush()

    @staticmethod
    def result(p):
        line = p.stdout.readline()
        if line == "END\n":
            return None
        assert line and p.stdout.readline() == "END\n"
        wrapper = json.loads(line)
        behavior = wrapper["hookSpecificOutput"]["decision"]["behavior"]
        assert wrapper == {
            "hookSpecificOutput": {
                "hookEventName": "PermissionRequest",
                "decision": {"behavior": behavior},
            }
        }
        print("Hook stdout", behavior, flush=True)
        return behavior

    def run(self, baseline, full):
        source = self.root / "driver.c"
        source.write_text(DRIVER)
        subprocess.run(["cc", source, "-o", self.root / "claude"], check=True)
        self.launch()
        self.click(self.loc["nav.settings"])
        self.shot("01-settings")
        if not baseline:
            assert not self.profile.exists()
            self.click("permission-enable")
            self.find("permission-copy")
            assert self.profile.exists()
            self.shot("02-connected")
        a = self.driver(SESSION)
        self.click(self.loc["nav.monitor"])
        # The default running filter excludes this explicit permission wait.
        self.click("filter-all")
        self.find(SESSION, True, label=True)
        self.shot("03-observation")
        assert not self.find("permission-allow-", timeout=0)
        if baseline:
            return
        # Even with matching arguments, a real observed session, a live marker
        # and the correct IPC key, an unsigned same-name parent has no authority.
        register = Path(self.env["CLAUDE_CONFIG_DIR"]) / "sessions"
        register.mkdir(parents=True, exist_ok=True)
        now = int(time.time() * 1000)
        (register / f"{a.pid}.json").write_text(
            json.dumps(
                dict(
                    pid=a.pid,
                    sessionId=a.session,
                    cwd=PROJECT,
                    kind="interactive",
                    entrypoint="cli",
                    startedAt=now - 1000,
                    promptedAt=now - 100,
                    status="waiting",
                    statusUpdatedAt=now,
                    waitingFor="permission prompt",
                )
            )
        )
        self.emit(a)
        assert self.result(a) is None
        assert not self.find("permission-allow-", timeout=0)
        print("Unsigned same-name parent rejected")
        if full:
            self.negatives(a)
        self.click(self.loc["nav.settings"])
        self.click("permission-enable")
        assert not self.profile.exists()
        self.emit(a)
        assert self.result(a) is None
        self.shot("09-disconnected")

    def negatives(self, a):
        for kwargs in [
            {"hook_event_name": "PreToolUse"},
            {"hook_event_name": "Notification"},
            {"tool_input": {"command": "git status\npwd"}},
            {"tool_name": "AskUserQuestion"},
            {
                "tool_input": {
                    "command": "git status",
                    "dangerouslyDisableSandbox": True,
                }
            },
            {"tool_input": {"command": "DO_NOT_PERSIST_880"}},
            {"permission_mode": "plan"},
        ]:
            self.emit(a, **kwargs)
            assert self.result(a) is None
        # Neither an edited (e.g. asynchronous) handler nor hidden details may review.
        original = self.profile.read_bytes()
        self.profile.write_bytes(original.replace(b'"timeout": 25', b'"async": true'))
        self.emit(a)
        assert self.result(a) is None and self.profile.read_bytes() != original
        self.profile.write_bytes(original)
        for name in ["hide-tool-targets", "hide-prompt-preview"]:
            (self.home / name).touch()
            self.emit(a)
            assert self.result(a) is None
            (self.home / name).unlink()
        assert self.ipc(op="permission_answer", choice="Allow").get("error")
        for path in self.home.iterdir():
            if path.is_file():
                assert b"DO_NOT_PERSIST_880" not in path.read_bytes()
        print("Edited overlay, hidden input and collector IPC returned no decision.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--full", action="store_true")
    parser.add_argument("--lang", default="en")
    parser.add_argument("--size", default="wide")
    parser.add_argument("--captures", type=Path)
    args = parser.parse_args()
    with (
        tempfile.TemporaryDirectory(dir="/private/tmp", prefix="p880-") as tmp,
        ForegroundCheck() as fg,
    ):
        j = Journey(
            Path(tmp), args.bins.resolve(), fg, args.lang, args.size, args.captures
        )
        try:
            j.run(args.baseline, args.full)
        finally:
            j.stop()


if __name__ == "__main__":
    main()
