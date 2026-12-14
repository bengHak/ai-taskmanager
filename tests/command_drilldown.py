"""Seed the desktop drill-down scenario and run it against the hosted Windows ZIP."""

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


def seed(profile, cli):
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
    rows = [
        # session, ID, elapsed, age, status, saved label, legacy preview, model
        (0, "failed", 2400, 30, "failed", "git status", "git status --short qa-failure", "command-model"),
        (0, "legacy", 180, 60, "completed", None, "git status --porcelain qa-legacy", "command-model"),
        (0, "argument", 910, 10, "failed", "echo", "echo git status argument-only", "command-model"),
        (1, "model", 300, 20, "completed", "git status", "git status qa-other-model", "other-model"),
        (2, "client", 450, 40, "completed", "git status", "git status qa-other-client", "command-model"),
        (0, "prior", 700, 5400, "completed", "git diff", "git diff qa-prior", "command-model"),
        (0, "older", 900, 5430, "failed", "git status", "git status qa-older", "command-model"),
    ]
    with closing(sqlite3.connect(profile / "events.sqlite3")) as db, db:
        for source, sid, title in sessions:
            updated = db.execute(
                "UPDATE sessions SET body=json_set(body,'$.title',?) WHERE source=? AND id=?",
                (title, source, sid),
            )
            assert updated.rowcount == 1, sid
        for seq, (session, uid, elapsed, age, status, label, preview, model) in enumerate(rows, 1):
            source, sid, _ = sessions[session]
            started = now_ms - age * 1000
            failed = status == "failed" if label else None
            db.execute(
                """INSERT INTO tool_calls
                   (source,session_id,call_uid,seq,tool_name,canonical_name,category,target_summary,
                    status,started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                   VALUES (?,?,?,?,?,'shell','shell',?,?,?,?,?,?,'transcript',?,?,?)""",
                (source, sid, uid, seq, "exec_command" if session < 2 else "Bash", preview,
                 status, started, started + elapsed, elapsed, model, now_ms, label, failed),
            )


def windows_package(archive):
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
                seed(profile, cli)
                with subprocess.Popen([package / "aitm-desktop.exe"], env=env) as desktop:
                    try:
                        subprocess.run(
                            ["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                             "-File", root / "extension/test/windows-package.ps1",
                             "-Action", "CommandDrilldown", "-Package", package],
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
        print(f"Hosted Windows command drill-down passed on {cli('--version').strip()}, ZIP SHA-256 {digest}.")


if __name__ == "__main__":
    windows_package(Path(sys.argv[1]).resolve())
