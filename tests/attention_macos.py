"""Passive AX regression for Needs Attention with synthetic collector events."""
from datetime import datetime, timezone
from pathlib import Path
import ctypes
import os
from contextlib import closing
import sys
import tempfile
import time

from macos_background import ForegroundCheck
from permission_macos import Journey, ROOT


def exercise(ui):
    def count(identifier, expected):
        ax = ui.fg.accessibility
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline:
            with closing(ax.elements(ui.app.pid)) as elements:
                for name, element in elements:
                    if name != identifier:
                        continue
                    for attr in ("AXTitle", "AXDescription", "AXValue"):
                        with ax.attribute(element, attr) as value:
                            if value:
                                buf = ctypes.create_string_buffer(512)
                                if ax.cf.CFStringGetCString(value, buf, len(buf), 0x08000100):
                                    if buf.value.decode() == expected:
                                        return
            time.sleep(0.15)
        raise AssertionError((identifier, expected))

    def emit(site, seq, result, viewed=False):
        waiting = site == "Claude Code"
        source = site if waiting else site + " · 1234abcd"
        event = dict(schema_version=1, source_id=source, session_id="same-id",
                     observer_id="fixture", event_id=f"{site}-{seq}", epoch=1, seq=seq,
                     request_id=result, run_id=result, evidence="fixture",
                     observed_at=datetime.now(timezone.utc).isoformat(),
                     kind="input.required" if waiting else "observer.turn_snapshot",
                     payload=dict(reason="approval") if waiting else
                     dict(state="ready", historical=False, result_id=result,
                          title=f"{site} fixture", viewed=viewed))
        reply = ui.ipc(op="ingest", event=event)
        assert not reply.get("error"), reply
        return "attention:" + source + ":same-id"

    ui.launch()
    sites = ("Gemini", "ChatGPT", "Grok", "Claude Code")
    names = [emit(site, 1, "first") for site in sites]
    ui.click("attention-open")
    for row in names:
        ui.find(row)
    count("attention-web-count", "방문하지 않은 웹 세션 · 3")
    count("attention-count", "4건")
    ui.click("attention-close")
    ui.absent("attention-close")
    ui.click("attention-open")
    for row in names:
        ui.find(row)
    emit("Gemini", 2, "first", True)
    ui.absent(names[0])
    count("attention-web-count", "방문하지 않은 웹 세션 · 2")
    count("attention-count", "3건")
    ui.find(names[1])
    emit("Gemini", 3, "second")
    ui.find(names[0])
    ui.click("attention-clear-all")
    ui.absent("attention-count")
    ui.absent("attention-clear-all")
    ui.find("attention-close")
    ui.click("attention-close")
    emit("Gemini", 4, "second")
    ui.click("attention-open")
    time.sleep(0.8)
    ui.absent("attention-clear-all")
    for name in names:
        ui.absent(name)
    emit("ChatGPT", 2, "second")
    ui.find(names[1])
    count("attention-web-count", "방문하지 않은 웹 세션 · 1")
    count("attention-count", "1건")
    ui.absent(names[2])
    ui.absent(names[3])
    rows = ui.ipc(op="snapshot")["snapshot"]["sessions"]
    assert len(rows) == 4
    for row in rows:
        if row["source"] == "Claude Code":
            assert row["runs"]["first"]["phase"] == "Waiting"
        else:
            assert not any(row["results"].values())
    ui.click("attention-close")


def connected(source, session):
    # Called only from the isolated headless Chrome fixture. Use its existing
    # collector and confirm that the desktop row returns to that exact tab.
    home = Path(os.environ["AITM_HOME"])
    assert home.name == "collector" and home.parent.name.startswith("aitm-browser-")
    assert os.environ["AITM_AUTO_DISCOVERY"] == "0"
    with tempfile.TemporaryDirectory(prefix="aitm-panel-", dir="/tmp") as root, ForegroundCheck() as fg:
        ui = Journey(Path(root), ROOT / "target/debug", fg, "en", "default", None)
        ui.home = home
        ui.env["AITM_HOME"] = str(home)
        (home / "onboarding").write_text("done")
        (home / "top-bar").write_text("off")
        try:
            ui.app = ui.start(ui.bins / "aitm-desktop")
            ui.click("filter-all")
            ui.find(f"session-{source}-{session}")
            ui.click("attention-open")
            ui.find("attention-web-count")
            ui.click(f"attention:{source}:{session}")
            ui.absent("attention-close")
        finally:
            ui.stop()


if __name__ == "__main__" and len(sys.argv) == 3:
    connected(*sys.argv[1:])
elif __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="aitm-attention-", dir="/tmp") as home, ForegroundCheck() as fg:
        ui = Journey(Path(home), ROOT / "target/debug", fg, "ko", "default", None)
        try:
            exercise(ui)
        finally:
            ui.stop()
    print("Passed background web visit, close, clear, refresh and new-event checks.")
