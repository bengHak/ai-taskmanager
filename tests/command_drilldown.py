"""Verify Tool Call Log ordering and By Command workflows from release ZIPs."""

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


def mean_rows():
    rows = []

    def call(name, elapsed, age=30, failed=False, session=0, marker="current"):
        uid = f"mean-{len(rows)}"
        model = "other-model" if session == 1 else "command-model"
        rows.append((session, uid, elapsed, age, "failed" if failed else "completed",
                     name, f"{name} qa-{marker}", model, failed))

    for index in range(8):
        call("cargo check", 2000, age=40 + index)
    call("git status", 9000, failed=True, marker="timed")
    call("git status", None, age=31, marker="untimed")
    call("npm run", 0)
    call("echo", None, marker="argument-only git status")
    call("cargo build", 2000, failed=True)
    call("cargo clippy", 2000)
    # Equal current means, then equal prior means to exercise both tie breaks.
    call("cargo check", 6000, age=5400, marker="prior")
    call("cargo build", 3000, age=5400, marker="prior")
    call("cargo clippy", 3000, age=5400, marker="prior")
    call("git diff", 31000, age=5400, failed=True, marker="prior-only")
    call("git status", 60000, session=1, marker="other-model")
    call("git status", 65000, session=2, marker="other-client")
    return rows


def slowest_rows(profile, now_ms):
    special = {
        0: ("untimed", None),
        1: ("invalid", -1),
        2: ("zero", 0),
        3: ("tie-new", 2400),
        4: ("tie-old", 2400),
        100: ("promoted", 2),
        105: ("slowest", 62000),
    }
    rows = []
    for index in range(211):
        fallback = (f"{index:03}", 1 if 190 <= index < 198 else 40 + index % 13 * 137)
        marker, elapsed = special.get(index, fallback)
        failed = index in special and index != 100
        rows.append((0, f"qa-rank-{marker}", elapsed, 300 + index * 3,
                     "failed" if failed else "completed", "git status",
                     f"git status qa-rank-{marker}", "command-model", failed))
    rows.extend([
        (0, "argument", 65000, 100, "failed", "echo", "echo git status qa-control", "command-model", True),
        (1, "model", 66000, 120, "completed", "git status", "git status qa-other-model", "other-model", False),
        (2, "client", 67000, 140, "completed", "git status", "git status qa-other-client", "command-model", False),
        (0, "prior-status", 64000, 5400, "failed", "git status", "git status qa-prior-status", "command-model", True),
        (0, "prior-new", 120, 5400, "completed", "git diff", "git diff qa-prior-new", "command-model", False),
        (0, "prior-slow", 63000, 5460, "failed", "git diff", "git diff qa-prior-slow", "command-model", True),
    ])

    update = []
    for uid, elapsed, age in [("qa-rank-promoted", 60000, 600), ("qa-rank-added", 3500, 200)]:
        start = now_ms - age * 1000
        update.append(dict(source="Codex", session_id="qa-command-main", call_uid=uid,
                           tool_name="exec_command", status="completed", origin="transcript",
                           started_at=start, ended_at=start + elapsed, duration_ms=elapsed,
                           model="command-model", target_summary=f"git status {uid}"))
    (profile / "slowest-update.jsonl").write_text(
        "".join(json.dumps(record) + "\n" for record in update), encoding="utf-8")
    return rows


def seed(profile, cli, *, triage=False, slowest=False, mean=False):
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
    if slowest:
        rows = slowest_rows(profile, now_ms)
    elif mean:
        rows = mean_rows()
    elif triage:
        rows = triage_rows()
    else:
        rows = [(*row, row[4] == "failed" if row[5] else None) for row in drilldown_rows]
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
                 status, started, started + elapsed if elapsed is not None and elapsed >= 0 else None,
                 elapsed, model, now_ms, label, failed),
            )


def windows_package(archive, *, triage=False, slowest=False, mean=False):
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
                seed(profile, cli, triage=triage, slowest=slowest, mean=mean)
                if slowest:
                    action, scenario = "SlowestToolCalls", "Slowest-first Log"
                elif mean:
                    action, scenario = "CommandMean", "mean elapsed ranking"
                elif triage:
                    action, scenario = "CommandTriage", "failure triage"
                else:
                    action, scenario = "CommandDrilldown", "drill-down"
                with subprocess.Popen([package / "aitm-desktop.exe"], env=env) as desktop:
                    try:
                        subprocess.run(
                            ["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                             "-File", root / "extension/test/windows-package.ps1",
                             "-Action", action, "-Package", package],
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
        print(f"Hosted Windows command {scenario} passed on {cli('--version').strip()}, ZIP SHA-256 {digest}.")


def macos_package(archive, captures, scenarios):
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
        for scenario in scenarios:
            command = [sys.executable, "-u", root / "tests/desktop_e2e.py", "--bin-dir", binaries, f"--{scenario}"]
            if captures:
                command.extend(["--captures", captures / scenario])
            subprocess.run(command, env=env, check=True)
        manifest = json.loads((package / "extension/manifest.json").read_text())
        with archive.open("rb") as contents:
            digest = hashlib.file_digest(contents, "sha256").hexdigest()
        print(f"Strict signature and {', '.join(scenarios)} passed on macOS AITM {manifest['version']}, "
              f"ZIP SHA-256 {digest}.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--captures", type=Path, help="Save macOS Retina screenshots")
    scenarios = parser.add_mutually_exclusive_group()
    scenarios.add_argument("--slowest", action="store_true", help="Run only the Slowest-first Log scenario")
    scenarios.add_argument("--mean", action="store_true", help="Run only the By Command mean elapsed scenario")
    args = parser.parse_args()
    archive = args.archive.resolve()
    if sys.platform == "darwin":
        if args.slowest:
            scenarios = ("slowest-tool-calls",)
        elif args.mean:
            scenarios = ("command-mean",)
        else:
            scenarios = ("command-drilldown", "command-triage")
        macos_package(archive, args.captures, scenarios)
    elif args.slowest:
        windows_package(archive, slowest=True)
    elif args.mean:
        windows_package(archive, mean=True)
    else:
        windows_package(archive)
        for _ in range(3):
            windows_package(archive, triage=True)
        print("Passed Windows packaged failure triage in three fresh profiles.")
