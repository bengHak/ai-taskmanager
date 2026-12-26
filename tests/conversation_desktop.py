"""Run a passive visual-tests desktop against local, synthetic conversations."""

import argparse
import ctypes
import datetime
import json
import mmap
import shutil
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time
import uuid
from contextlib import closing
from pathlib import Path

from macos_background import ForegroundCheck
from summary_desktop import wait


def test(binary, output, size, baseline):
    with (
        (binary / "aitm-desktop").open("rb") as exe,
        mmap.mmap(exe.fileno(), 0, access=mmap.ACCESS_READ) as data,
    ):
        if data.find(b"AITM_QA_BACKGROUND") < 0 or data.find(b"AITM_QA_CAPTURE") < 0:
            raise RuntimeError("A passive visual-tests build is required")
    with tempfile.TemporaryDirectory(prefix="conversation-", dir="/tmp") as tmp, ForegroundCheck() as fg:
        home = Path(tmp)
        data = home / "data"
        profile = home / "profile"
        data.mkdir()
        (profile / "sessions").mkdir(parents=True)
        env = {
            "PATH": "/usr/bin:/bin",
            "HOME": tmp,
            "AITM_HOME": str(data),
            "AITM_SKIP_ONBOARDING": "1",
            "AITM_LOCALE": "ko",
            "AITM_QA_WINDOW": size,
            "AITM_QA_BACKGROUND": "1",
            "AITM_QA_CAPTURE": "1",
            "AITM_AUTO_DISCOVERY": "0",
            "AITM_DISABLE_UPDATE_CHECK": "1",
            "CODEX_HOME": str(profile),
            "CLAUDE_CONFIG_DIR": str(home / "claude"),
        }
        children = []
        stop = threading.Event()
        sid = str(uuid.UUID(int=201))
        path = profile / "sessions" / f"{sid}.jsonl"
        epoch = int(time.time() * 1000)
        with closing(sqlite3.connect(profile / "state_5.sqlite")) as db, db:
            db.execute(
                "CREATE TABLE threads(id TEXT PRIMARY KEY, rollout_path TEXT, model_provider TEXT, archived INTEGER)"
            )
            db.execute("INSERT INTO threads VALUES (?,?,'openai',0)", (sid, str(path)))

        def append(kind, **payload):
            stamp = datetime.datetime.now().astimezone().replace(hour=14, minute=append.minute)
            with path.open("a") as stream:
                stream.write(
                    json.dumps({"type": kind, "timestamp": stamp.isoformat(), "payload": payload}) + "\n"
                )

        def say(text, user=False):
            append(
                "response_item",
                type="message",
                role="user" if user else "assistant",
                phase=None if user else "final_answer",
                content=[{"type": "input_text" if user else "output_text", "text": text}],
            )

        append.minute = 0
        append("session_meta", id=sid, model_provider="openai")
        for n in range(9996):
            say(
                f"주문 요청 {n + 1}번의 처리 결과를 확인해 줘."
                if n % 2 == 0
                else f"{n}번 요청은 정상 처리됐어요.",
                n % 2 == 0,
            )
        append.minute = 2
        say("결제 버튼을 두 번 누르면 주문도 두 건 생기는지 확인해 줘.", True)
        append.minute = 3
        say("주문 요청을 보내는 코드와 서버의 중복 처리 방식을 확인할게요.")
        for i, name in enumerate(("Grep", "Grep", "Read")):
            append(
                "response_item",
                type="function_call",
                name=name,
                call_id=f"check-{i}",
                arguments="DO_NOT_RENDER",
            )
            append(
                "response_item",
                type="function_call_output",
                call_id=f"check-{i}",
                is_error=i == 1,
                output="DO_NOT_RENDER",
            )
        append.minute = 4
        say("응답을 기다리는 동안에도 결제 버튼을 누를 수 있어요. 두 번째 요청이 서버까지 전달됩니다.")
        append.minute = 5
        say("서버가 같은 주문을 다시 저장하는지도 확인하고 있어요.")

        def launch(name):
            # Allow the collector's local Unix socket, deny outbound IP connections.
            sandbox = "(version 1)(allow default)(deny network-outbound (remote ip))"
            p = subprocess.Popen(
                ["/usr/bin/sandbox-exec", "-p", sandbox, binary / name], env=env, stdin=subprocess.DEVNULL
            )
            children.append(p)
            fg.track(p.pid)
            return p

        inventories = {}

        def seed(source, rows):
            inventories[source] = rows
            report = {
                "source": source,
                "observer": "local-discovery",
                "service": source + " · Auto-discovered",
                "evidence": "fixture",
                "epoch": epoch,
                "complete": True,
                "rows": rows,
            }
            send(op="inventory", report=report)

        def send(**request):
            with socket.socket(socket.AF_UNIX) as sock:
                sock.settimeout(5)
                sock.connect(str(data / "aitm.sock"))
                key = (data / "ipc.key").read_text()
                sock.sendall(json.dumps({"key": key, "request": request}).encode() + b"\n")
                result = json.loads(sock.makefile("rb").readline())
                assert not result.get("error"), result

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
                            yield from visit(ax.cf.CFArrayGetValueAtIndex(children, i))

            app = ax.ax.AXUIElementCreateApplication(desktop.pid)
            try:
                yield from visit(app)
            finally:
                ax.cf.CFRelease(app)

        def identifiers():
            return [k for k, _ in fg.accessibility.elements(desktop.pid)]

        def press(prefix):
            if prefix.startswith(("session-Codex-", "session-Claude Code-", "session-OpenCode-")):
                source = prefix.split("-")[1]
                title = next((r["label"] for r in rows if prefix.endswith(r["id"])), "결제 검토")
                wait(
                    lambda: any(title in name and source in name for name, _ in buttons(fg.accessibility)), 15
                )
                with closing(buttons(fg.accessibility)) as items:
                    for name, element in items:
                        if title in name and source in name:
                            fg.accessibility.press(element)
                            time.sleep(0.6)
                            fg.check()
                            return
                raise AssertionError([name for name, _ in buttons(fg.accessibility)][:40])
            wait(lambda: any(k.startswith(prefix) for k in identifiers()), 10)
            with closing(fg.accessibility.elements(desktop.pid)) as items:
                for k, element in items:
                    if k.startswith(prefix):
                        fg.accessibility.press(element)
                        break
            time.sleep(0.5)
            fg.check()

        def capture(name):
            expected = {
                "consent": "chat-enable",
                "unsupported": "chat-unsupported",
                "error": "chat-retry",
                "retried": "chat-start",
                "start": "chat-start",
                "empty": "chat-empty",
                "earlier": "chat-earlier",
                "new": "chat-latest",
                "activity": "session-tool-calls-toggle",
            }
            if name in expected:
                wait(lambda: expected[name] in identifiers(), 12)
            if name == "consent":
                assert not (data / "show-local-conversations").exists()
                assert not any("주문 요청 9995" in title for title, _ in buttons(fg.accessibility))
            if name == "activity":
                wait(lambda: any("툴콜 3" in title for title, _ in buttons(fg.accessibility)), 12)
            shot = data / "capture.png"
            shot.unlink(missing_ok=True)
            (data / "capture.request").touch()
            wait(shot.is_file, 12)
            shutil.copyfile(shot, output / f"{size}-{name}.png")
            assert "chat-hidden" not in identifiers(), name
            if name in expected:
                assert expected[name] in identifiers(), name
            print(size, name, flush=True)
            fg.check()

        def scroll(action):
            request = data / f"history-{action}.request"
            request.touch()
            wait(lambda: not request.exists(), 10)
            time.sleep(0.4)

        try:
            launch("aitm-daemon")
            wait((data / "aitm.sock").is_socket)
            rows = []
            for i, title in enumerate(["중복 결제 원인 조사", "빈 기록", "파일 오류"]):
                identity = str(uuid.UUID(int=201 + i))
                if i == 1:
                    blank = profile / "sessions" / f"{identity}.jsonl"
                    blank.touch()
                    with closing(sqlite3.connect(profile / "state_5.sqlite")) as db, db:
                        db.execute("INSERT INTO threads VALUES (?,?,'openai',0)", (identity, str(blank)))
                details = {
                    "model": "gpt-5.3-codex",
                    "project": "/checkout",
                    "conversation_profile": str(profile),
                    "codex_home": str(profile),
                }
                rows.append({"id": identity, "state": "working", "label": title, "details": details})
            seed("Codex", rows)
            # Discovery is disabled, so supply the same three calls to the collector.
            send(
                op="record_tool_calls",
                records=[
                    {
                        "source": "Codex",
                        "session_id": sid,
                        "call_uid": f"check-{i}",
                        "provider_call_id": f"check-{i}",
                        "tool_name": name,
                        "canonical_name": name.lower(),
                        "category": "read" if i == 2 else "search",
                        "origin": "transcript",
                        "status": "failed" if i == 1 else "completed",
                        "started_at": epoch - 1000 + i * 100,
                        "ended_at": epoch - 950 + i * 100,
                        "duration_ms": 50,
                    }
                    for i, name in enumerate(("Grep", "Grep", "Read"))
                ],
            )
            other = str(uuid.UUID(int=404))
            folder = home / "claude/projects/demo"
            folder.mkdir(parents=True)
            (folder / f"{other}.jsonl").write_text(
                "".join(
                    json.dumps(
                        {
                            "sessionId": other,
                            "type": role,
                            "message": {"role": role, "content": text},
                            "timestamp": datetime.datetime.now().astimezone().isoformat(),
                        }
                    )
                    + "\n"
                    for role, text in (
                        ("user", "결제 요청이 한 번만 전송되는지 확인해 줘."),
                        ("assistant", "중복 요청 테스트를 확인했어요."),
                    )
                )
            )
            seed(
                "Claude Code",
                [
                    {
                        "id": other,
                        "state": "working",
                        "label": "결제 검토",
                        "details": {
                            "model": "claude-sonnet-4-20250514",
                            "project": "/demo",
                            "conversation_profile": str(home / "claude"),
                        },
                    }
                ],
            )
            seed(
                "OpenCode",
                [{"id": "other", "state": "working", "label": "결제 검토", "details": {"model": "sample"}}],
            )

            def heartbeat():
                while not stop.wait(7):
                    for source, records in list(inventories.items()):
                        seed(source, records)

            threading.Thread(target=heartbeat, daemon=True).start()
            desktop = launch("aitm-desktop")
            time.sleep(2)
            press("session-Codex-" + sid)
            if baseline:
                capture("before")
                return
            capture("consent")
            press("chat-enable")
            time.sleep(0.5)
            capture("latest")
            if size == "compact" and not any(i.startswith("chat-tools-") for i in identifiers()):
                scroll("up")
            press("chat-tools-")
            capture("tools")
            press("chat-activity")
            capture("activity")
            if size != "compact":
                # Both disclosures belong to the active session, even while
                # an unrelated input request temporarily replaces its inspector.
                press("session-tool-calls-toggle")
                wait(lambda: "session-tc-row-0" in identifiers())
                capture("activity-open")
                send(op="ingest", event=dict(
                    schema_version=1, source_id="Claude Code", session_id="attention-wait",
                    observer_id="fixture", event_id="waiting", epoch=1, seq=1,
                    request_id="question", run_id="fixture", evidence="fixture",
                    observed_at=datetime.datetime.now(datetime.timezone.utc).isoformat(),
                    kind="input.required", payload=dict(reason="user_input"),
                ))
                press("attention-open")
                press("attention:Claude Code:attention-wait")
                wait(lambda: "chat-find-original" in identifiers())
                capture("temporary-input")
                assert "session-tc-row-0" not in identifiers()
                press("dismiss")
                wait(lambda: "session-tc-row-0" in identifiers())
                capture("activity-return")
            press("chat-tab")
            capture("restored")
            if size != "compact":
                wait(lambda: "chat-tools-expanded" in identifiers())
            scroll("up")
            capture("up")
            scroll("top")
            capture("earlier")
            press("chat-earlier")
            capture("inserted")
            press("chat-activity")
            press("chat-tab")
            capture("reading-restored")
            append.minute = 6
            say("같은 주문 번호로 요청이 두 번 도착했어요.")
            say("서버에서도 주문 번호의 중복을 검사해야 합니다.")
            time.sleep(1.8)
            capture("new")
            press("chat-latest")
            capture("jump")
            say(
                "다음과 같이 처리할 수 있어요.\n```js\nconst pending = true;\nif (pending) return;\n```\n"
                + "중복 요청을 검사합니다.\n" * 18
            )
            time.sleep(1.8)
            capture("code")
            press("chat-fold-")
            capture("expanded")
            scroll("auto")
            wait(lambda: "chat-earlier" not in identifiers() and "chat-latest" in identifiers(), 8)
            capture("automatic")
            if size != "compact":
                press("session-Codex-" + rows[1]["id"])
                capture("empty")
                press("session-Codex-" + rows[2]["id"])
                capture("error")
                repaired = rows[2]["id"]
                transcript = profile / "sessions" / f"{repaired}.jsonl"
                transcript.write_text(
                    json.dumps(
                        {"type": "session_meta", "payload": {"id": repaired, "model_provider": "openai"}}
                    )
                    + "\n"
                    + json.dumps(
                        {
                            "type": "event_msg",
                            "payload": {"type": "user_message", "message": "이전 주문을 확인해 줘."},
                        }
                    )
                    + "\n"
                )
                with closing(sqlite3.connect(profile / "state_5.sqlite")) as db, db:
                    db.execute("INSERT INTO threads VALUES (?,?,'openai',0)", (repaired, str(transcript)))
                press("chat-retry")
                capture("retried")
                press("session-OpenCode-")
                capture("unsupported")
                press("session-Claude Code-" + other)
                capture("start")
            files = list(data.glob("events.sqlite3*"))
            assert files
            for file in files:
                content = file.read_bytes()
                for text in (
                    "같은 주문 번호로",
                    "서버가 같은 주문을",
                    "DO_NOT_RENDER",
                    "이전 주문을 확인해 줘.",
                ):
                    assert text.encode() not in content
            print("Verified collector database and sidecars", flush=True)
        except Exception:
            if "desktop" in locals():
                print(identifiers()[:100])
            raise
        finally:
            stop.set()
            for child in reversed(children):
                child.terminate()
                child.wait(timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--captures", type=Path, required=True)
    parser.add_argument("--size", default="default")
    parser.add_argument("--baseline", action="store_true")
    args = parser.parse_args()
    args.captures.mkdir(parents=True, exist_ok=True)
    test(args.bin_dir.resolve(), args.captures, args.size, args.baseline)
