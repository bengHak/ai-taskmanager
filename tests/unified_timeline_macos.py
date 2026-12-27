"""Passive native regression for Explorer grouping, restoration and routed details."""
import argparse
from datetime import datetime, timezone
import json
from pathlib import Path
import tempfile
import threading
import time

from bot_activity_macos import seed
from macos_background import ForegroundCheck
from permission_macos import Journey, ROOT


def exercise(ui, root, compact, stopped):
    stamp = int(time.time() * 1000)
    ui.env.update(ORCA_CLI_COMMAND=str(seed(root, stamp)), HERMES_HOME=str(root / ".hermes"))
    legacy = ui.home / "show-timeline"
    if not compact:
        legacy.write_text("1")
    ui.launch()
    ui.find("view-projects")
    ui.find("filter-1")
    ui.find("time-range")
    ui.absent("view-tree")
    ui.absent("view-timeline")
    ui.shot("empty")
    rows = []
    for i in range(120):
        details = dict(project="/fixture/checkout-" + str(i // 10).zfill(2) + "-" + "long-name-" * 9,
                       model="fixture-model", branch="qa/" + "branch-" * 10)
        if i == 1:
            details.update(parent_session_id="qa-000")
        rows.append(dict(id=f"qa-{i:03}", label=f"Session {i:03} — " + "long label " * 12,
                         state="working", details=details))
    # Keep the synthetic discovery lease live across the native app restart.
    report = dict(source="Codex", observer="local-discovery", service="Codex",
                  evidence="fixture", epoch=stamp, complete=True, rows=rows)
    reply = ui.ipc(op="inventory", report=report)
    assert not reply.get("error"), reply

    heartbeat_errors = []

    def heartbeat():
        while not stopped.wait(6):
            # The desktop can reopen the daemon socket during the restart below.
            deadline = time.monotonic() + 6
            while True:
                try:
                    reply = ui.ipc(op="inventory", report=report)
                    if reply.get("error"):
                        heartbeat_errors.append(reply)
                    break
                except (ConnectionRefusedError, FileNotFoundError) as error:
                    if time.monotonic() >= deadline:
                        heartbeat_errors.append(error)
                        return
                    if stopped.wait(0.2):
                        return

    threading.Thread(target=heartbeat, daemon=True).start()
    ui.find("session-Codex-qa-119")
    ui.shot("many")
    ui.click("subsessions-Codex-qa-000")
    ui.absent("session-Codex-qa-001")
    ui.click("project-1")
    ui.absent("session-Codex-qa-011")
    ui.click("time-range")
    ui.click("range-5")
    ui.click("pan-left")
    ui.find("present")
    ui.shot("folded-past")
    ui.click("view-bots")
    ui.absent("present")
    ui.find("bots-row-")
    ui.click("display")
    ui.click("bots-platform-1")
    # The first card can still belong to the previous platform during a refresh.
    ui.find("Orca / Atlas", timeout=60, label=True)
    ui.click("bots-card-0")
    ui.click("display")
    if compact:
        ui.click("bots-lane-1")
    ui.shot("profile")
    ui.click("bots-row-1-0")
    ui.find("bots-close")
    if compact:
        ui.absent("view-bots")
        ui.click("bots-close")
    ui.click("view-projects")
    ui.find("present")
    ui.absent("session-Codex-qa-001")
    ui.absent("session-Codex-qa-011")
    ui.shot("restored-past")
    for _ in range(5):
        ui.click("view-bots")
        ui.find("bots-clear-heading")
        if not compact:
            ui.find("bots-close")
        ui.absent("dismiss")
        ui.click("view-projects")
        ui.absent("bots-close")
        ui.find("present")
    ui.click("view-bots")
    if compact:
        ui.find("bots-total")
        ui.absent("bots-history-1")
    else:
        ui.click("bots-history-1")
    ui.app.terminate()
    ui.app.wait(timeout=10)
    ui.app = ui.start(ui.bins / "aitm-desktop")
    ui.find("bots-total" if compact else "bots-history-1")
    ui.find("bots-row-")
    ui.find("time-range")
    prefs = json.loads((ui.home / "explorer-v1.json").read_text())
    assert prefs["by_bot"] and prefs["history"] and prefs["platform"] == 0, prefs
    assert legacy.exists() == (not compact)
    ui.shot("restored-restart")
    ui.click("view-projects")
    ui.click("filter-1")
    ui.click("project-0")
    ui.click("view-bots")
    ui.absent("pan-left")
    event = dict(schema_version=1, source_id="Claude Code", session_id="qa-001",
                 observer_id="fixture", event_id="focus", epoch=1, seq=1, request_id="id",
                 run_id="test", evidence="fixture", observed_at=datetime.now(timezone.utc).isoformat(),
                 kind="input.required", payload=dict(reason="approval"))
    assert not ui.ipc(op="ingest", event=event).get("error")
    ui.click("attention-open")
    ui.click("attention:Claude Code:qa-001")
    ui.find("dismiss")
    ui.absent("bots-close")
    ui.shot("attention")
    ui.click("dismiss")
    # The queue visit must return to the board without exposing project controls.
    ui.find("bots-row-")
    ui.absent("present")
    ui.absent("session-Claude Code-qa-001")
    ui.shot("attention-return")
    (ui.home / "qa-open-session.json").write_text(json.dumps(["Codex", "qa-001"]))
    ui.find("dismiss")
    ui.absent("bots-close")
    ui.shot("notification")
    ui.click("dismiss")
    ui.find("session-Codex-qa-001")
    assert not heartbeat_errors, heartbeat_errors
    print("Passed 120 sessions, same ID across sources, legacy settings, folds, pan, rapid switches, "
          "bot profile, restart, attention and top-bar callback.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/debug")
    parser.add_argument("--captures", type=Path, required=True)
    args = parser.parse_args()
    for size, lang in [("compact", "ko"), ("wide", "en")]:
        with tempfile.TemporaryDirectory(prefix="aitm-timeline-", dir="/tmp") as tmp, ForegroundCheck() as fg:
            ui = Journey(Path(tmp), args.bin_dir.resolve(), fg, lang, size, args.captures / size)
            stopped = threading.Event()
            try:
                exercise(ui, Path(tmp), size == "compact", stopped)
            finally:
                stopped.set()
                ui.stop()
