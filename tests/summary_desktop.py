"""Passive macOS visual test with real collector, desktop and isolated CLI doubles."""
import argparse
import ctypes
from contextlib import closing
import json
import mmap
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time
import threading
import uuid

from macos_background import ForegroundCheck


def wait(predicate, timeout=15):
    deadline = time.monotonic()+timeout
    while not predicate():
        assert time.monotonic() < deadline, predicate
        time.sleep(.1)


def test(bin_dir, captures, loc, size, baseline, extended, native_codex=None):
    with (bin_dir/"aitm-desktop").open("rb") as executable, mmap.mmap(executable.fileno(), 0, access=mmap.ACCESS_READ) as binary:
        if binary.find(b"AITM_QA_BACKGROUND") < 0 or binary.find(b"AITM_QA_CAPTURE") < 0:
            raise RuntimeError("Requires an isolated debug build with visual-tests")
    if extended and (baseline or loc != "en" or size != "default"):
        raise ValueError("The extended interaction check uses the English default candidate window")
    with tempfile.TemporaryDirectory(prefix="summary-", dir="/tmp") as tmp, ForegroundCheck() as fg:
        home = Path(tmp)
        data = home / "data"
        data.mkdir()
        for name in ("codex", "claude"):
            cli = home / name
            cli.write_text(f"#!{sys.executable}\n" + Path(__file__).with_name("summary_provider.py").read_text())
            cli.chmod(0o700)
        env = dict(PATH=f"{home}:/usr/bin:/bin", HOME=tmp, AITM_HOME=str(data), AITM_SKIP_ONBOARDING="1",
                   AITM_LOCALE=loc, AITM_QA_WINDOW=size, AITM_QA_BACKGROUND="1", AITM_QA_CAPTURE="1",
                   AITM_AUTO_DISCOVERY="0", AITM_DISABLE_UPDATE_CHECK="1", ORCA_DATA_DIR=str(home/"orca"),
                   CODEX_HOME=str(home/".codex"), CLAUDE_CONFIG_DIR=str(home/".claude"))
        if not baseline and not extended:
            for name in ("show-work-summaries", "auto-work-summaries"):
                (data / name).write_text("1")
        children = []
        native = None
        if native_codex:
            from summary_native import sandboxed_provider
            native = sandboxed_provider(home, native_codex, env)

        def launch(name):
            p = subprocess.Popen([bin_dir / name], env=env, stdin=-3)
            children.append(p)
            fg.track(p.pid)
            return p

        def capture(label):
            fg.check()
            shot = data / "capture.png"
            shot.unlink(missing_ok=True)
            (data / "capture.request").touch()
            wait(shot.is_file)
            shutil.copyfile(shot, captures / f"{loc}-{size}-{'before' if baseline else 'after'}-{label}.png")

        def buttons(ax):
            def visit(element):
                for key in ("AXDescription", "AXTitle"):
                    with ax.attribute(element, key) as raw:
                        if raw:
                            text = ctypes.create_string_buffer(4096)
                            if ax.cf.CFStringGetCString(raw, text, len(text), 0x08000100):
                                yield text.value.decode(), element
                with ax.attribute(element, "AXChildren") as children:
                    if children:
                        for i in range(ax.cf.CFArrayGetCount(children)):
                            yield from visit(ax.cf.CFArrayGetValueAtIndex(children,i))
            app = ax.ax.AXUIElementCreateApplication(desktop.pid)
            try:
                yield from visit(app)
            finally:
                ax.cf.CFRelease(app)

        def press(identifier):
            ax = fg.accessibility
            if not identifier.startswith("session-"):
                wait(lambda: identifier in [name for name, _ in ax.elements(desktop.pid)])
            with closing(ax.elements(desktop.pid)) as items:
                for name, element in items:
                    if name == identifier:
                        ax.press(element)
                        time.sleep(.45)
                        fg.check()
                        return
            if not identifier.startswith("session-"):
                raise AssertionError(f"Missing {identifier}, found {[name for name, _ in ax.elements(desktop.pid)][:60]}")
            target = "Checkout" if identifier.endswith(ids[0]) else "Usage"
            with closing(buttons(ax)) as items:
                for name, element in items:
                    if target in name and "Codex" in name:
                        ax.press(element)
                        time.sleep(.5)
                        fg.check()
                        return
            raise AssertionError(f"Missing {identifier}, found {[name for name, _ in buttons(ax)][:60]}")

        epoch = int(time.time()*1000)
        inventories = {}
        stop = threading.Event()

        def seed(source, rows):
            inventories[source] = rows
            report = dict(source=source, observer="local-discovery", service=source+" · Auto-discovered",
                          evidence="fixture", epoch=epoch, complete=True, rows=rows)
            with socket.socket(socket.AF_UNIX) as sock:
                sock.settimeout(5)
                sock.connect(str(data/"aitm.sock"))
                sock.sendall(json.dumps(dict(key=(data/"ipc.key").read_text(), request=dict(op="inventory", report=report))).encode()+b"\n")
                result = json.loads(sock.makefile("rb").readline())
                assert not result.get("error"), result

        def calls():
            return [json.loads(line) for path in home.glob(".*/calls") for line in path.read_text().splitlines()]

        try:
            launch("aitm-daemon")
            wait((data/"ipc.key").is_file)
            ids = [str(uuid.UUID(int=i+1)) for i in range(4)]
            originals = {}
            expected = 3 if native else 4
            for source, indices in [("Codex", [0, 3] if native else [0, 2, 3]), ("Claude Code", [1])]:
                rows = []
                codex = source == "Codex"
                profile = home / (".codex" if codex else ".claude")
                folder = profile / ("sessions" if codex else "projects/demo")
                folder.mkdir(parents=True, exist_ok=True)
                (profile/"fixture").touch()
                for i in indices:
                    sid = ids[i]
                    request = ["Add a duplicate charge test for payment retry", "Check search sorting", "Review quota limits", "Check monthly invoice export"][i]
                    model = "gpt-5.3-codex" if codex else "claude-sonnet-4-20250514"
                    path = folder / f"{sid}.jsonl"
                    if codex:
                        with closing(sqlite3.connect(profile/"state_5.sqlite")) as db, db:
                            db.execute("""CREATE TABLE IF NOT EXISTS threads(id TEXT PRIMARY KEY, rollout_path TEXT, model TEXT,
                                model_provider TEXT, archived INTEGER, creator_user_id TEXT, creator_account_id TEXT,
                                created_at INTEGER, updated_at INTEGER, source TEXT, cwd TEXT, title TEXT, sandbox_policy TEXT,
                                approval_mode TEXT, originator TEXT)""")
                            db.execute("""INSERT INTO threads(id,rollout_path,model,model_provider,archived,creator_user_id,creator_account_id,
                                created_at,updated_at,source,cwd,title,sandbox_policy,approval_mode,originator)
                                VALUES(?,?,?,'openai',0,'fixture-user','fixture',?,?,'vscode','/demo','PRIVATE','read-only','never','Orca')""",
                                (sid, str(path), model, epoch//1000, epoch//1000))
                        wrapped = "<environment_context>PRIVATE</environment_context>\n<orca_context>PRIVATE</orca_context>\n" + request
                        turn = str(uuid.UUID(int=100+i))
                        records = [dict(type="session_meta", payload=dict(id=sid, model_provider="openai", originator="Orca", source="vscode", cwd="/demo")),
                                   dict(type="event_msg", payload=dict(type="task_started", turn_id=turn)),
                                   dict(type="turn_context", payload=dict(turn_id=turn, model=model, cwd="/demo", developer_instructions="PRIVATE")),
                                   dict(type="response_item", payload=dict(type="message", role="user", content=[dict(type="input_text", text=wrapped)])),
                                   dict(type="event_msg", payload=dict(type="user_message", message=wrapped)),
                                   dict(type="response_item", payload=dict(type="reasoning", text="PRIVATE")),
                                   dict(type="response_item", payload=dict(type="function_call", name="apply_patch", arguments="PRIVATE")),
                                   dict(type="event_msg", payload=dict(type="agent_message", message="I am reviewing test cases"))]
                    else:
                        records = [dict(type="user", sessionId=sid, message=dict(role="user", content=request)),
                                   dict(type="assistant", sessionId=sid, message=dict(role="assistant", model=model, content=[
                                       dict(type="thinking", thinking="PRIVATE"), dict(type="text", text="Comparing sort keys")]))]
                    path.write_text("".join(json.dumps(r)+"\n" for r in records))
                    originals[path] = path.read_bytes()
                    details = dict(model=model, project="/demo", summary_profile=str(profile))
                    if codex:
                        details["codex_home"] = str(profile)
                        details["summary_owner_required"] = True
                    rows.append(dict(id=sid, state="working", label=["Checkout", "Search", "Usage", "Invoices"][i], details=details))
                seed(source, rows)
            seed("OpenCode", [dict(id="other", state="working", label="Account", details=dict(model="gpt-5.3-codex"))])
            def heartbeat():
                while not stop.wait(6):
                    for source, rows in list(inventories.items()):
                        seed(source, rows)
            threading.Thread(target=heartbeat, daemon=True).start()
            desktop = launch("aitm-desktop")
            time.sleep(2)
            if extended:
                time.sleep(4)
                assert not calls()
                press("display")
                capture("display")
                press("display-summary-settings")
                wait(lambda: "summary-show" in [name for name, _ in fg.accessibility.elements(desktop.pid)])
                assert not (data/"show-work-summaries").exists() and not calls()
                press("summary-show")
                capture("settings")
                press("Session Explorer")
                press("session-Codex-"+ids[0])
                press("chat-activity")
                capture("manual")
                assert not calls()
                press("Settings")
                press("summary-auto")
                capture("auto")
                press("Session Explorer")
                capture("monitor")
            if not baseline:
                wait(lambda: len(calls()) >= 1)
                time.sleep(.6)
                capture("pending")
                wait(lambda: len(calls()) == expected, 85 if native else 45)
                time.sleep(3)
                labels = [name for name, _ in buttons(fg.accessibility)]
                for text in (["결제 재시도", "월별 청구서"] if loc == "ko" else ["Adding tests", "Checking CSV"]):
                    assert any(text in name and "Codex" in name for name in labels), (text, labels[:32])
                assert all("PRIVATE" not in name for name in labels)
                if native:
                    assert len(native.requests) == 2
                    assert {r["request"] for r in native.requests} == {"Add a duplicate charge test for payment retry", "Check monthly invoice export"}
                    print("Real Codex, verified model and owner, tools empty, isolated inputs, independent replies", flush=True)
            capture("list")
            press("session-Codex-"+ids[0])
            if not baseline:
                press("chat-activity")
            capture("detail")
            if native:
                assert len(calls()) == expected
                assert all(path.read_bytes() == original for path, original in originals.items())
                return
            if not baseline:
                if size == "compact":
                    press("dismiss")
                press("session-Codex-"+ids[2])
                press("chat-activity")
                capture("quota")
                if size == "compact":
                    press("dismiss")
                press("session-Codex-"+ids[0])
                assert len(calls()) == expected
                assert {d["request"] for model,d in calls()} == {"Review quota limits", "Check search sorting", "Add a duplicate charge test for payment retry", "Check monthly invoice export"}
                assert all(d["language"] == loc for _,d in calls())
                press("chat-activity")
                press("summary-refresh")
                wait(lambda: len(calls()) == expected+1)
                time.sleep(.6)
                capture("refresh")
                assert sum(d["request"].endswith("retry") for _, d in calls()) == 2
                time.sleep(2)
                if size == "compact":
                    press("dismiss")
                press("view-timeline")
                capture("timeline")
                press("view-tree")
                if not extended:
                    press("Settings" if loc == "en" else "설정")
                    capture("settings")
                if extended:
                    path = next(p for p in originals if ids[1] in p.name)
                    with path.open("a") as f:
                        for update in ("Inspecting ordering", "Checking the newest sort key"):
                            print(json.dumps(dict(type="assistant", sessionId=ids[1], message=dict(
                                role="assistant", model="claude-sonnet-4-20250514",
                                content=[dict(type="text", text=update)]))), file=f)
                    originals[path] = path.read_bytes()
                    time.sleep(25)
                    assert len(calls()) == expected+1
                    wait(lambda: len(calls()) == expected+2, 100)
                    updates = [d["public_update"] for model, d in calls() if model.startswith("claude-")]
                    assert updates == ["Comparing sort keys", "Checking the newest sort key"], updates
                    capture("coalesced")
                    press("Settings")
                    capture("privacy-settings")
                    press("show-prompts")
                    wait((data/"hide-prompt-preview").is_file)
                    press("Session Explorer")
                    capture("private")
                    time.sleep(6)
                    assert len(calls()) == expected+2
                    assert not any("AI ·" in text for text, _ in buttons(fg.accessibility))
                    print("Verified opt-in, tree/timeline, cooldown, coalesced activity and privacy", flush=True)
            else:
                if size == "compact":
                    press("dismiss")
                press("view-timeline")
                capture("timeline")
                press("Settings" if loc == "en" else "설정")
                capture("settings")
                assert not calls()
            assert all(path.read_bytes() == original for path, original in originals.items())
            print("Passed", loc, size, "baseline" if baseline else "candidate", len(calls()), flush=True)
        finally:
            stop.set()
            if native:
                native.shutdown()
                native.server_close()
            for p in reversed(children):
                p.terminate()
                p.wait(timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--captures", type=Path, required=True)
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--extended", action="store_true")
    parser.add_argument("--native-codex", type=Path, help="Absolute CLI path, synthetic ChatGPT profile and loopback only")
    parser.add_argument("--locale", default="en")
    parser.add_argument("--size", default="default")
    args = parser.parse_args()
    args.captures.mkdir(parents=True, exist_ok=True)
    test(args.bin_dir.resolve(), args.captures, args.locale, args.size, args.baseline, args.extended, args.native_codex)
