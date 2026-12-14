"""Verify By Command drill-down and failure triage with synthetic data from release ZIPs."""

import argparse
from contextlib import closing
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import time
import zipfile


def triage_rows():
    rows = []

    def calls(name, outcome, age=30, count=1, session=0, status="failed", marker="qa-triage"):
        model = "other-model" if session == 1 else "command-model"
        for index in range(count):
            uid = f"triage-{len(rows)}"
            rows.append((session, uid, 150, age + index, status, name, f"{name} {marker}", model, outcome))

    calls("cargo test", False, count=8, status="completed")
    calls("git status", True, count=2)
    calls("npm run", True)
    calls("npm run", True, age=5400, count=3)
    calls("cargo build", True)
    calls("cargo check", True)
    calls("git diff", True, age=5400, status="interrupted", marker="qa-prior-failure")
    calls("echo", None)
    calls("pytest", True, age=10800, count=5)
    calls("git log", True, session=1)
    calls("git show", True, session=2)
    return rows


def seed(profile, cli, *, triage=False):
    now = datetime.now(timezone.utc)
    sessions = [
        ("Codex", "qa-command-main", "QA Command Session"),
        ("Codex", "qa-command-other", "QA Other Model"),
        ("Claude Code", "qa-command-claude", "QA Other Client"),
    ]
    events = [
        dict(schema_version=1, event_id=f"qa-command-{seq}", source_id=source, session_id=sid,
             observer_id="fixture", epoch=1, seq=seq, observed_at=now.isoformat(),
             evidence="desktop command QA", kind="agent.state", payload={"state": "working"})
        for seq, (source, sid, _) in enumerate(sessions, 1)
    ]
    cli("replay", input="".join(json.dumps(event) + "\n" for event in events))
    now_ms = int(now.timestamp() * 1000)
    drilldown_rows = [
        # session, ID, elapsed, age, status, saved label, legacy preview, model
        (0, "failed", 2400, 30, "failed", "git status", "git status --short qa-failure", "command-model"),
        (0, "legacy", 180, 60, "completed", None, "git status --porcelain qa-legacy", "command-model"),
        (0, "argument", 910, 10, "failed", "echo", "echo git status argument-only", "command-model"),
        (1, "model", 300, 20, "completed", "git status", "git status qa-other-model", "other-model"),
        (2, "client", 450, 40, "completed", "git status", "git status qa-other-client", "command-model"),
        (0, "prior", 700, 5400, "completed", "git diff", "git diff qa-prior", "command-model"),
        (0, "older", 900, 5430, "failed", "git status", "git status qa-older", "command-model"),
    ]
    rows = triage_rows() if triage else [
        (*row, row[4] == "failed" if row[5] else None) for row in drilldown_rows
    ]
    with closing(sqlite3.connect(profile / "events.sqlite3")) as db, db:
        for source, sid, title in sessions:
            updated = db.execute(
                "UPDATE sessions SET body=json_set(body,'$.title',?) WHERE source=? AND id=?",
                (title, source, sid),
            )
            assert updated.rowcount == 1, sid
        for seq, (session, uid, elapsed, age, status, label, preview, model, failed) in enumerate(rows, 1):
            source, sid, _ = sessions[session]
            started = now_ms - age * 1000
            db.execute(
                """INSERT INTO tool_calls
                   (source,session_id,call_uid,seq,tool_name,canonical_name,category,target_summary,
                    status,started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                   VALUES (?,?,?,?,?,'shell','shell',?,?,?,?,?,?,'transcript',?,?,?)""",
                (source, sid, uid, seq, "exec_command" if session < 2 else "Bash", preview,
                 status, started, started + elapsed, elapsed, model, now_ms, label, failed),
            )


def windows_package(archive, *, triage=False):
    root = Path(__file__).resolve().parents[1]
    with tempfile.TemporaryDirectory(prefix="AITM Command Package ") as temp:
        temp = Path(temp).resolve()
        package = temp / "Windows ZIP"
        home = temp / "User Home"
        home.mkdir()
        profile = temp / "Collector Data"
        env = dict(os.environ, HOME=str(home), USERPROFILE=str(home), AITM_HOME=str(profile),
                   APPDATA=str(home / "Roaming"), LOCALAPPDATA=str(home / "Local"),
                   AITM_AUTO_DISCOVERY="0", AITM_SKIP_ONBOARDING="1",
                   AITM_LOCALE="en", AITM_DISABLE_UPDATE_CHECK="1")
        with zipfile.ZipFile(archive) as bundle:
            bundle.extractall(package)

        def cli(*args, input=None):
            return subprocess.check_output(
                [package / "aitm.exe", *args], env=env,
                input=input, encoding="utf-8", timeout=15,
            )

        with subprocess.Popen([package / "aitm-daemon.exe"], env=env) as collector:
            try:
                deadline = time.monotonic() + 15
                while True:
                    try:
                        assert json.loads(cli("snapshot"))["sessions"] == []
                        break
                    except subprocess.CalledProcessError:
                        if collector.poll() is not None or time.monotonic() >= deadline:
                            raise
                        time.sleep(.1)
                seed(profile, cli, triage=triage)
                with subprocess.Popen([package / "aitm-desktop.exe"], env=env) as desktop:
                    try:
                        subprocess.run(
                            ["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                             "-File", root / "extension/test/windows-package.ps1",
                             "-Action", "CommandTriage" if triage else "CommandDrilldown", "-Package", package],
                            env=env, timeout=120, check=True,
                        )
                    finally:
                        desktop.terminate()
                        desktop.wait(timeout=10)
            finally:
                collector.terminate()
                collector.wait(timeout=10)
        with archive.open("rb") as contents:
            digest = hashlib.file_digest(contents, "sha256").hexdigest()
        scenario = "failure triage" if triage else "drill-down"
        print(f"Hosted Windows command {scenario} passed on {cli('--version').strip()}, ZIP SHA-256 {digest}.")


def macos_package(archive, captures):
    root = Path(__file__).resolve().parents[1]
    with tempfile.TemporaryDirectory(prefix="aitm-mac-command-", dir="/tmp") as temp:
        subprocess.run(["ditto", "-x", "-k", archive, temp], check=True)
        package = Path(temp) / "AITM"
        app = package / "AITM.app"
        subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
        env = dict(os.environ, AITM_LOCALE="en")
        for qa_only in ("AITM_QA_CAPTURE", "AITM_QA_WINDOW"):
            env.pop(qa_only, None)
        binaries = app / "Contents/MacOS"
        for scenario in ("command-drilldown", "command-triage"):
            command = [sys.executable, "-u", root / "tests/desktop_e2e.py", "--bin-dir", binaries, f"--{scenario}"]
            if captures:
                command.extend(["--captures", captures / scenario])
            subprocess.run(command, env=env, check=True)
        manifest = json.loads((package / "extension/manifest.json").read_text())
        with archive.open("rb") as contents:
            digest = hashlib.file_digest(contents, "sha256").hexdigest()
        print(f"Strict signature, drill-down and failure triage passed on macOS AITM {manifest['version']}, "
              f"ZIP SHA-256 {digest}.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--captures", type=Path, help="Save macOS Retina screenshots")
    args = parser.parse_args()
    archive = args.archive.resolve()
    if sys.platform == "darwin":
        macos_package(archive, args.captures)
    else:
        windows_package(archive)
        for _ in range(3):
            windows_package(archive, triage=True)
        print("Passed Windows packaged failure triage in three fresh profiles.")
