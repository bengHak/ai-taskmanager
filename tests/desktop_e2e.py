"""Exercise the native macOS window with Orca Computer Use and a private collector."""
import argparse
import ctypes
from contextlib import closing
import json
import mmap
import os
from pathlib import Path
import re
import shutil
import socket
import sqlite3
import datetime as dt
import time
import subprocess
import sys
import tempfile
import uuid

from codex_doctor import rollout_event, start_rollout, stream_start
from command_drilldown import seed as seed_command_drilldown
from macos_background import ForegroundCheck

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/debug")
    parser.add_argument("--timeline-only", action="store_true", help="Exercise project groups, time range, filters and keyboard detail navigation")
    parser.add_argument("--doctor-only", action="store_true", help="Exercise scoped Doctor and verified idle reconciliation")
    parser.add_argument("--codex-doctor", action="store_true", help="Exercise Codex stream repair in the selected locale")
    parser.add_argument("--doctor-fix-gui", action="store_true", help="Exercise global/source/session Doctor Fix and GUI discoverability")
    parser.add_argument("--local-only", action="store_true", help="Exercise local discovery using synthetic metadata")
    parser.add_argument("--onboarding-only", action="store_true", help="Exercise onboarding flow and empty monitor only")
    parser.add_argument("--chrome-transport", action="store_true", help="Exercise Chrome host transport repair")
    parser.add_argument("--command-drilldown", action="store_true", help="Exercise By Command with synthetic calls")
    parser.add_argument("--command-triage", action="store_true", help="Exercise By Command failure triage")
    parser.add_argument("--command-mean", action="store_true", help="Exercise By Command mean elapsed ranking")
    parser.add_argument("--slowest-tool-calls", action="store_true", help="Exercise the global Log's Slowest-first order")
    parser.add_argument("--session-tool-calls", action="store_true", help="Exercise Session Detail tool call disclosure")
    parser.add_argument("--virtual-scroll", action="store_true", help="Verify History and Tool Calls automatic paging")
    parser.add_argument("--captures", type=Path, help="Save screenshots of the native window")
    args = parser.parse_args()
    binaries = args.bin_dir.resolve()
    with (binaries / "aitm-desktop").open("rb") as executable:
        with mmap.mmap(executable.fileno(), 0, access=mmap.ACCESS_READ) as image:
            if image.find(b"AITM_QA_BACKGROUND") < 0:
                raise RuntimeError("Build aitm-desktop with background QA support before running this test")
    if args.captures:
        args.captures.mkdir(parents=True, exist_ok=True)

    with tempfile.TemporaryDirectory(prefix="aitm-ux-") as directory, ForegroundCheck() as foreground:
        foreground.track(os.getpid())
        home = Path(directory) / "isolated home" if args.chrome_transport else Path(directory)
        home.mkdir(exist_ok=True)
        env = dict(os.environ, AITM_AUTO_DISCOVERY="0", AITM_HOME=str(Path(directory) / "data"),
                   HOME=str(home), AITM_QA_BACKGROUND="1", AITM_DISABLE_UPDATE_CHECK="1",
                   CODEX_HOME=str(Path(directory) / "codex-home"),
                   ORCA_DATA_DIR=str(Path(directory) / "orca-data"),
                   GEMINI_CLI_HOME=str(Path(directory) / "gemini-home"))
        children = []
        background_actions = 0

        def start(name, *args, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL):
            foreground.check()
            proc = subprocess.Popen([binaries / name, *args], env=env, stdin=stdin, stdout=stdout,
                                    text=True)
            children.append(proc)
            foreground.track(proc.pid)
            return proc

        def ui(action, *options):
            nonlocal background_actions
            command = [os.environ.get("ORCA_CLI_COMMAND") or "orca", "computer", action,
                       "--app", f"pid:{desktop.pid}", *options, "--json"]
            deadline = time.monotonic()+60
            while True:
                foreground.check()
                try:
                    with subprocess.Popen(command, stdout=subprocess.PIPE) as helper:
                        try:
                            foreground.track(helper.pid)
                            output, _ = helper.communicate(timeout=35)
                        finally:
                            if helper.poll() is None:
                                helper.kill()
                except subprocess.TimeoutExpired:
                    if desktop.poll() is not None or time.monotonic() >= deadline:
                        raise
                    time.sleep(.2)
                    continue
                data = json.loads(output)
                if data.get("ok"):
                    result = data["result"]
                    if action not in {"wait", "get-app-state"}:
                        assert result.get("action", {}).get("delivery") == "background", result
                        background_actions += 1
                    foreground.check()
                    return result
                error = data.get("error", {})
                if (action not in {"wait", "get-app-state"} or desktop.poll() is not None
                        or error.get("code") not in {"app_not_found", "window_not_found", "action_timeout", "wait_timeout"}
                        or time.monotonic()>=deadline):
                    raise RuntimeError(error)
                time.sleep(.2)

        def tree(*options):
            return ui("get-app-state", "--no-screenshot", *options)["snapshot"]["treeText"]

        def wait(label):
            ui("wait", "--text", label)

        def absent(label):
            deadline = time.monotonic()+5
            while label in tree():
                if time.monotonic()>=deadline:
                    raise AssertionError(f"{label!r} remained visible")
                time.sleep(.1)

        def click(pattern):
            deadline = time.monotonic() + 20
            while True:
                current = tree()
                match = re.search(r"^\s*(\d+) " + pattern, current, re.M)
                if match:
                    try:
                        ui("click", "--element-index", match[1], "--no-screenshot")
                        return
                    except RuntimeError as err:
                        if (
                            isinstance(err.args[0], dict)
                            and err.args[0].get("code") == "element_not_found"
                            and time.monotonic() < deadline
                        ):
                            time.sleep(.15)
                            continue
                        raise
                if time.monotonic() >= deadline:
                    raise AssertionError(f"Control {pattern!r} missing\n{current}")
                time.sleep(.1)

        def button(label):
            click("button " + re.escape(label))

        def press(identifier):
            nonlocal background_actions
            ax = foreground.accessibility
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                with closing(ax.elements(desktop.pid)) as elements:
                    for element_id, element in elements:
                        if element_id == identifier:
                            foreground.check()
                            ax.press(element)
                            background_actions += 1
                            foreground.check()
                            return
                time.sleep(.15)
            raise AssertionError(f"Missing AXIdentifier {identifier!r}\n{tree()}")

        def key(value):
            ui("press-key", "--key", value, "--no-screenshot")

        def hotkey(value):
            ui("hotkey", "--key", value, "--no-screenshot")

        def set_field(field, value):
            wait(field)
            pat = r"^\s*(\d+) text field [^\n]*" + re.escape(field) + r"[^\n]*$"
            current = tree()
            match = re.search(pat, current, re.M)
            assert match, field
            try:
                ui("set-value", "--element-index", match[1], "--value", value, "--no-screenshot")
            except RuntimeError as err:
                if not (isinstance(err.args[0], dict) and err.args[0].get("code") == "verification_failed"):
                    raise
                # An occluded GPUI window publishes the updated AXValue on the next sample frame.
                deadline = time.monotonic() + 2
                while time.monotonic() < deadline:
                    line = re.search(pat, tree(), re.M)
                    if line:
                        text = line.group(0)
                        if (not value and "Value:" not in text) or (value and value in text):
                            return
                    time.sleep(0.1)
                current = tree()
                match = re.search(pat, current, re.M)
                assert match, field
                ui("click", "--element-index", match[1], "--no-screenshot")
                hotkey("cmd+a")
                if value:
                    ui("type-text", "--text", value, "--no-screenshot")
                else:
                    key("BackSpace")

        def type_text(value):
            # Target the native input directly so insertion also works when the
            # test window is covered by the user's foreground application.
            field = "세션 이름" if "button 이름 저장" in tree() else "세션 검색"
            set_field(field, value)

        def focus_session():
            hotkey("cmd+k")
            key("Down")

        def capture(name):
            if args.captures:
                if env.get("AITM_QA_CAPTURE"):
                    data = Path(env["AITM_HOME"])
                    shot = data/"capture.png"
                    shot.unlink(missing_ok=True)
                    (data/"capture.request").touch()
                    deadline = time.monotonic()+12
                    while not shot.exists() and time.monotonic()<deadline:
                        time.sleep(.1)
                    assert shot.exists(), "Build aitm-desktop with --features visual-tests for Metal captures"
                else:
                    retina = args.command_drilldown or args.command_triage or args.command_mean or args.slowest_tool_calls
                    options = [] if retina else ["--screenshot-scale", "1"]
                    shot = ui("get-app-state", *options)["screenshot"]["path"]
                shutil.copy2(shot, args.captures / (name + ".png"))

        def cli(*cmd, input=None, stdout=subprocess.PIPE):
            stdin = subprocess.DEVNULL if input is None else subprocess.PIPE
            with start("aitm", *cmd, stdin=stdin, stdout=stdout) as proc:
                output, _ = proc.communicate(input)
                if proc.returncode:
                    raise subprocess.CalledProcessError(proc.returncode, proc.args)
                return output

        def chrome_transport():
            def tr(ko, en):
                return en if env.get("AITM_LOCALE") == "en" else ko

            def doctor(finding):
                report = json.loads(cli("doctor", "--source", "Chrome", "--json"))
                host, = (row for row in report["checks"] if row["component"] == "Chrome host")
                assert host["finding"] == finding, report
                assert ("register-host" in report["actions"]) == (finding == "invalid_host"), report

            registered = tr("Chrome 네이티브 브리지 등록됨", "Chrome native bridge registered")
            invalid = tr("Chrome 브리지를 다시 등록하세요", "Re-register the Chrome bridge")
            repair = tr("바로 재등록", "Re-register now")
            check_status = tr("상태 확인", "Check status")
            chrome_guide = tr("Chrome 연결 방법", "How to Connect Chrome")
            extension_id = "abcdefghijklmnopabcdefghijklmnop"
            with subprocess.Popen(
                [sys.executable, ROOT / "scripts/configure.py", "chrome", "--register",
                 "--binary", binaries / "aitm", "--extension-id", extension_id],
                env=env, stdout=subprocess.PIPE, text=True,
            ) as configure:
                foreground.track(configure.pid)
                output, _ = configure.communicate(timeout=10)
                assert configure.returncode == 0
            manifest = Path(output.strip())
            healthy = json.loads(manifest.read_text())
            assert manifest.is_relative_to(home) and healthy["type"] == "stdio"
            assert os.access(healthy["path"], os.X_OK)

            def connections():
                button(tr("연결", "Connections"))
                if "button " + check_status not in tree():
                    button(chrome_guide)

            def guide():
                button(tr("일반", "General"))
                button(tr("시작 가이드 열기", "Open guide"))
                button(tr("다음", "Next"))
                wait(tr("실시간 환경 감지", "Live environment scan"))
                wait(tr("text 재등록 필요", "text Re-register"))
                button(tr("다음", "Next"))
                button(tr("Chrome 연결 안내 표시", "Toggle Chrome guide"))

            def assert_repaired():
                wait(registered)
                absent("button " + repair)
                repaired = json.loads(manifest.read_text())
                assert repaired["type"] == "stdio"
                assert repaired["allowed_origins"] == [f"chrome-extension://{extension_id}/"]
                assert os.access(repaired["path"], os.X_OK)
                doctor("registered")

            button(tr("설정", "Settings"))
            connections()
            button(check_status)
            assert_repaired()
            capture("chrome-connections-healthy")

            manifest.write_text(json.dumps(dict(healthy, type="invalid-transport")))
            doctor("invalid_host")
            button(check_status)
            wait(invalid)
            wait("button " + repair)
            absent(registered)
            capture("chrome-connections-invalid")

            guide()
            wait(invalid)
            wait("button " + repair)
            absent(registered)
            capture("chrome-getting-started-invalid")
            button(repair)
            wait(tr("변경 내용 확인", "Review changes"))
            button(tr("변경 적용", "Apply changes"))
            assert_repaired()
            capture("chrome-getting-started-repaired")
            button(tr("가이드 닫기", "Close guide"))
            connections()
            wait(registered)

            del healthy["type"]
            manifest.write_text(json.dumps(healthy))
            doctor("invalid_host")
            button(check_status)
            wait(invalid)
            absent(registered)
            button(repair)
            wait(tr("변경 내용 확인", "Review changes"))
            button(tr("변경 적용", "Apply changes"))
            assert_repaired()
            capture("chrome-connections-repaired")
            print("Passed Chrome host transport controls, Doctor, and re-registration from both desktop surfaces.")

        def local_journey():
            data = Path(env["AITM_HOME"])
            epoch = int(time.time() * 1000)
            project = data.parent / "payments-demo"
            project.mkdir()
            codex_label = f"{project.name} / Example Codex"
            antigravity_label = f"{project.name} · Example Antigravity"

            def inventory(source, rows):
                report = dict(source=source, observer="local-discovery", service=source+" · 자동 감지",
                              evidence="E2E fixture", epoch=epoch, complete=True, rows=rows)
                message = dict(key=(data/"ipc.key").read_text(), request=dict(op="inventory", report=report))
                with socket.socket(socket.AF_UNIX) as sock:
                    sock.settimeout(5)
                    sock.connect(str(data/"aitm.sock"))
                    sock.sendall(json.dumps(message).encode()+b"\n")
                    reply = json.loads(sock.makefile("rb").readline())
                    assert not reply.get("error"), reply.get("error")

            for source, state in [("Codex", "working"), ("Antigravity", "done"), ("Hermes", "unknown")]:
                metrics = dict(model="fixture-model", input=12000, output=4200, activity_at=epoch-86400000)
                label = "Example " + source
                if source == "Codex":
                    metrics.update(context=84000, limit=100000, project=f"{project}/",
                                   quotas=[dict(minutes=300, used=82, resets_at=None)])
                elif source == "Antigravity":
                    metrics["project"] = str(project)
                    label = antigravity_label
                inventory(source, [dict(id="fixture-"+source, state=state, label=label, details=metrics)])
            wait("실행 중   1")
            wait(f"button {codex_label}")
            assert f"button {project.name} / {antigravity_label}" not in tree()
            absent("대기·유휴·기타   2")
            wait(f"button {codex_label}")
            absent("button Example Hermes")
            absent(f"button {antigravity_label}")
            button("실행 중   1")
            wait("button Example Hermes")
            button(codex_label)
            wait("세션 상세")
            press("chat-activity")
            # Right-side sidebar coexists with the timeline and hides the redundant bottom preview bar.
            inspector = tree()
            for label in [
                "세션 상세",
                "세션 성능",
                "로컬 세션 추적",
                "fixture-model",
                "84%",
                "계정 한도",
                "마지막 활동",
                f"text {codex_label}",
            ]:
                if label not in inspector:
                    wait(label)
                    inspector = tree()
                assert label in inspector, f"Missing {label!r} in inspector:\n{inspector}"
            assert "button 시간 범위" in inspector
            assert "button 상세 열기" not in inspector
            assert "button 실행 흐름 열기" not in inspector
            assert inspector.index("세션 성능") < inspector.index("로컬 세션 추적")
            assert "툴콜 0" in inspector and "관측된 툴콜이 없습니다" not in inspector
            press("session-tool-calls-toggle")
            wait("관측된 툴콜이 없습니다")
            capture("local-inspector")
            button("이름 편집")
            wait("세션 이름")
            edit = next(line for line in tree().splitlines() if "text field " in line and "세션 이름" in line)
            assert "Example Codex" in edit and project.name not in edit, edit
            button("취소")
            assert "자식 프로세스 보기" not in tree()
            # Keep synthetic Codex lease alive under heavy host load before closing sidebar.
            inventory("Codex", [dict(id="fixture-Codex", state="working", label="Example Codex")])
            button("닫기")
            wait("button 시간 범위")
            inventory("Antigravity", [])
            wait("유휴")
            press("session-Antigravity-fixture-Antigravity")
            wait("text 유휴")
            wait("text 확인 ")
            assert re.search(r"text 확인 \d{2}:\d{2}:\d{2}", tree())
            assert "관측 연결 끊김" not in tree()
            assert "관측 공백" not in tree()
            button("닫기")
            button("Example Hermes")
            wait("상태 확인 불가")
            inventory("Hermes", None)
            wait("상태 확인 불가")
            assert "관측 연결 끊김" not in tree()
            inventory("Hermes", [dict(id="fixture-Hermes", state="working", label="Example Hermes")])
            wait("실행 중   2")
            inventory("Hermes", None)
            wait("실행 중   1")
            wait("상태 확인 불가")
            wait("마지막 확인")
            button("닫기")
            before_diagnosis = json.loads(cli("snapshot"))["sessions"]
            press("explorer-doctor-Hermes-fixture-Hermes")
            wait("수집 공백 이력")
            wait("Hermes · 자동 감지")
            wait("진단 실행")
            assert json.loads(cli("snapshot"))["sessions"] == before_diagnosis
            press("back-monitor")
            wait("button Example Hermes")
            absent("button Doctor 진단")
            button("Example Hermes")
            wait("세션 상세")
            press("detail-doctor")
            wait("수집 공백 이력")
            wait("Hermes · 자동 감지")
            assert "Chrome 연결 방법" not in tree()
            scoped = tree()
            assert "연결 끊김" in scoped and "text 연결됨" not in scoped
            button("Hermes 수집 일시 정지")
            wait("수집을 일시 정지했습니다")
            absent("연결 끊김")
            wait("수집 공백 이력")
            wait("button Hermes 수집 재개")
            capture("local-paused")
            button("Hermes 수집 재개")
            wait("수집을 재개했습니다")
            button("모든 소스 보기")
            set_field("소스 검색", "codex")
            wait("Codex 진단")
            absent("Hermes 진단")
            # Keep synthetic Codex running lease fresh under slow/loaded CI before Performance checks.
            inventory("Codex", [dict(id="fixture-Codex", state="working", label="Example Codex")])
            # Performance tab defaults to Running-only, toggles to All, and handles 0-running empty state & reset.
            button("성능")
            wait("소스와 세션 성능")
            wait("전체 3")
            wait("실행 중 1")
            wait("실행 중 1 / 전체 3")
            wait("button Codex")
            absent("button Antigravity")
            absent("button Hermes")
            button("전체 3")
            absent("실행 중 1 / 전체 3")
            wait("button Antigravity")
            wait("button Hermes")
            button("실행 중 1")
            wait("실행 중 1 / 전체 3")
            absent("button Antigravity")
            inventory("Codex", [dict(id="fixture-Codex", state="done", label="Example Codex")])
            wait("실행 중 0")
            wait("실행 중인 세션이 없습니다")
            wait("전체 세션 3개 중 현재 실행 중인 세션이 없습니다.")
            button("전체 세션 보기")
            absent("실행 중인 세션이 없습니다")
            wait("button Codex")
            wait("button Antigravity")
            # The saved All filter survives switching pages. Running has a reset action.
            button("세션 탐색기")
            wait("button 시간 범위")
            wait("Example Codex")
            wait(antigravity_label)
            press("filter-1")
            wait("button 시간 범위")
            wait("실행 중인 세션이 없습니다")
            wait("전체 세션 3개 중 현재 실행 중인 세션이 없습니다.")
            button("전체 세션 보기")
            absent("실행 중인 세션이 없습니다")
            wait("Example Codex")
            wait(antigravity_label)
            # Live tool-call ingest updates revision and surfaces cleanly in the Tool Calls tab.
            ingest_payload = (
                json.dumps(
                    {
                        "source": "Codex",
                        "session_id": "fixture-Codex",
                        "call_uid": "local-e2e-1",
                        "tool_name": "exec_command",
                        "target_summary": "cargo test --workspace",
                        "status": "completed",
                        "started_at": epoch - 2000,
                        "ended_at": epoch - 1400,
                        "duration_ms": 600,
                        "model": "fixture-model",
                        "origin": "observer",
                    }
                )
                + "\n"
            )
            cli(
                "tool-calls", "--ingest",
                input=ingest_payload,
                stdout=subprocess.DEVNULL,
            )
            button("툴콜")
            wait("전체 툴콜 로그 (1건)")
            wait("exec_command")
            wait("cargo test --workspace")
            print("Passed native local discovery filters, metrics, unknown state, paused service diagnostics, tool calls ingest, and timeline/performance running-only empty states.")

        def compact_window():
            return env.get("AITM_QA_WINDOW") == "compact"

        def unavailable_rows(count):
            """Count the affected session buttons, independently of toolbar text."""
            label = "Status unavailable" if env["AITM_LOCALE"] == "en" else "상태 확인 불가"
            deadline = time.monotonic() + 12
            while True:
                view = tree()
                rows = [line for line in view.splitlines() if "button " in line and label in line and " · " in line]
                if len(rows) == count and "filter-1" in dict(foreground.accessibility.elements(desktop.pid)):
                    break
                assert time.monotonic() < deadline, (count, rows, view)
                time.sleep(.1)
            controls = dict(foreground.accessibility.elements(desktop.pid))
            filters = {"filter-0", "filter-1", "filter-2"}
            if "time-range" in controls:
                filters.add("filter-all")
            assert {k for k in controls if k.startswith("filter-")} == filters
            assert "top-open-doctor" in controls
            assert not any("ack-issue" in k or "ack-all-issues" in k for k in controls)
            assert "Observation Issues" not in view and "관측 문제" not in view

        def codex_doctor():
            def tr(ko, en):
                return en if env.get("AITM_LOCALE") == "en" else ko


            english_connected = "Collector connected"
            wait(tr("수집기 연결됨", english_connected))
            target, other = str(uuid.uuid4()), str(uuid.uuid4())
            rollout, turn = start_rollout(Path(env["CODEX_HOME"]), target)
            for session in (target, other):
                with start("aitm", "codex", stdin=subprocess.PIPE, stdout=subprocess.PIPE) as stream:
                    stream.communicate(stream_start(session), timeout=8)
                    assert stream.returncode == 1
            rollout_event(rollout, "task_complete", turn)
            before = {s["id"]: s for s in json.loads(cli("snapshot"))["sessions"]}
            unavailable_rows(2)
            click(r"button .*" + target[:8])
            wait(tr("세션 상세", "Session Detail"))
            wait("text " + target)
            wait(tr("마지막 확인", "Last confirmed"))
            assert "text " + other not in tree()
            capture("codex-disconnected-detail")
            press("detail-doctor")
            wait(tr("연결 진단 · Doctor", "Connection Doctor"))
            wait(tr("수집 공백 이력", "Collection gaps"))
            wait(tr("원본 기록 · 완료 근거 확인", "Provider record · Completion recorded"))
            wait(tr("이 세션 복구", "Repair this session"))
            assert {s["id"]: s for s in json.loads(cli("snapshot"))["sessions"]} == before
            capture("codex-doctor-ready")
            button(tr("이 세션 복구", "Repair this session"))
            wait(tr("변경 내용 확인", "Review changes"))
            button(tr("변경 적용", "Apply changes"))
            wait(tr("세션 종료 상태 확인", "Verified terminal state for this session"))
            capture("codex-doctor-repaired")
            after = {s["id"]: s for s in json.loads(cli("snapshot"))["sessions"]}
            assert after[other] == before[other]
            assert list(after[target]["runs"]) == list(before[target]["runs"])
            assert [m["phase"] for m in after[target]["marks"]] == ["Generating", "Gap", "Completed"]
            button(tr("‹  세션 탐색기", "‹  Session Explorer"))
            if env.get("AITM_QA_WINDOW") == "compact":
                wait("text " + target)
                absent(tr("관측 공백", "Observation gap"))
                wait(tr("완료", "Completed"))
                button(tr("닫기", "Close"))
            unavailable_rows(1)
            wait("button " + other[:8])
            wait("button " + target[:8])
            capture("codex-recovered-list")
            click(r"button .*" + target[:8] + r".*" + tr("완료", "Completed"))
            wait("text " + target)
            wait(tr("세션 상세", "Session Detail"))
            wait("button " + tr("Doctor 진단", "Doctor"))
            assert any(target[:8] in line and tr("완료", "Completed") in line
                       for line in tree().splitlines() if "button " in line) or compact_window()
            capture("codex-completed-detail")
            print(f"Passed desktop Codex Doctor in {env.get('AITM_LOCALE', 'ko')} "
                  f"at {env.get('AITM_QA_WINDOW', 'default')} with scoped diagnosis and detail refresh.")

        def doctor_fix_gui():
            def tr(ko, en):
                return en if env.get("AITM_LOCALE") == "en" else ko


            loc_tag = env.get("AITM_LOCALE", "ko")
            agy_dir = Path(env["GEMINI_CLI_HOME"]) / "antigravity-cli"
            agy_dir.mkdir(parents=True, exist_ok=True)

            english_connected = "Collector connected"
            wait(tr("수집기 연결됨", english_connected))

            # 1. Direct Settings -> Observation open auto-runs read-only Doctor immediately.
            button(tr("설정", "Settings"))
            press("settings-Doctor")
            wait(tr("연결 진단 · Doctor", "Connection Doctor"))
            wait(tr("진단 실행", "Run Doctor"))
            wait(tr("점검 대상 없음", "No sessions to review"))

            # 2. Seed 3 observation issues: 1 fixable Codex stream, 1 fixable Antigravity idle, 1 unfixable Codex stream.
            codex_ok = str(uuid.uuid4())
            codex_unfixable = str(uuid.uuid4())
            agy_ok = str(uuid.uuid4())
            rollout, turn = start_rollout(Path(env["CODEX_HOME"]), codex_ok)
            for sid in (codex_ok, codex_unfixable):
                with start("aitm", "codex", stdin=subprocess.PIPE, stdout=subprocess.PIPE) as stream:
                    stream.communicate(stream_start(sid), timeout=8)
                    assert stream.returncode == 1
            time.sleep(0.025)
            rollout_event(rollout, "task_complete", turn)

            def seed_idle(session, epoch):
                started = dt.datetime.now(dt.timezone.utc) - dt.timedelta(seconds=30)
                for seq, kind in enumerate(("agent.state", "observer.lost"), 1):
                    event = dict(
                        schema_version=1, event_id=f"dfg-agy-{epoch}-{seq}",
                        source_id="Antigravity", session_id=session, epoch=epoch, seq=seq,
                        observer_id="local-discovery",
                        observed_at=(started + dt.timedelta(seconds=seq)).isoformat(),
                        evidence="doctor-fix-gui fixture", kind=kind,
                    )
                    if seq == 1:
                        event["payload"] = {"state": "working"}
                    cli("replay", input=json.dumps(event) + "\n", stdout=None)
                with closing(sqlite3.connect(agy_dir / "conversation_summaries.db")) as db, db:
                    db.execute(
                        "CREATE TABLE IF NOT EXISTS conversation_summaries "
                        "(conversation_id TEXT PRIMARY KEY, status TEXT, killed INTEGER, last_modified_time TEXT)"
                    )
                    db.execute(
                        "INSERT INTO conversation_summaries VALUES (?, 'CASCADE_RUN_STATUS_IDLE', 0, ?)",
                        (session, dt.datetime.now(dt.timezone.utc).isoformat()),
                    )

            seed_idle(agy_ok, 1)
            before = {s["id"]: s for s in json.loads(cli("snapshot"))["sessions"]}

            # Source outages are visible in All. The header opens the global diagnosis.
            button(tr("세션 탐색기", "Session Explorer"))
            press("filter-all")
            unavailable_rows(3)
            wait(tr("실행 중   0", "Running   0"))
            capture(f"doctor-monitor-sessions-{loc_tag}")
            press("top-open-doctor")
            wait(tr("연결 진단 · Doctor", "Connection Doctor"))
            wait(tr("점검 대상 3건", "3 sessions to review"))
            wait(tr("자동 복구 가능 2건", "2 fixable"))
            wait(tr("수동 확인 1건", "1 manual"))
            wait("button " + tr("자동 복구 (Doctor Fix)", "Doctor Fix"))
            assert {s["id"]: s for s in json.loads(cli("snapshot"))["sessions"]} == before
            capture(f"doctor-before-fix-{loc_tag}")

            # 5. Execute global Doctor Fix from GUI and verify UI + persisted DB state.
            button(tr("자동 복구 (Doctor Fix)", "Doctor Fix"))
            wait(tr("변경 내용 확인", "Review changes"))
            button(tr("취소", "Cancel"))
            assert {s["id"]: s for s in json.loads(cli("snapshot"))["sessions"]} == before
            button(tr("자동 복구 (Doctor Fix)", "Doctor Fix"))
            wait(tr("변경 내용 확인", "Review changes"))
            button(tr("변경 적용", "Apply changes"))
            wait(tr("일부 항목 자동 복구 확인", "Verified partial repairs"))
            wait(tr("복구 2/2건", "Fixed 2 of 2"))
            wait(tr("남은 항목 1건", "1 remaining"))
            absent("button " + tr("자동 복구 (Doctor Fix)", "Doctor Fix"))
            capture(f"doctor-after-fix-{loc_tag}")

            after = {s["id"]: s for s in json.loads(cli("snapshot"))["sessions"]}
            assert [m["phase"] for m in after[codex_ok]["marks"]] == ["Generating", "Gap", "Completed"]
            assert after[agy_ok]["agent_state"] == "done"
            assert after[agy_ok]["marks"][-1]["phase"] == "Inactive"
            assert any(m["phase"] == "Gap" for m in after[agy_ok]["marks"])
            assert not after[agy_ok].get("acknowledged_issue")
            assert after[codex_unfixable] == before[codex_unfixable]

            # Two confirmed outcomes now appear alongside the one unresolved session.
            button(tr("세션 탐색기", "Session Explorer"))
            unavailable_rows(1)
            wait(tr("유휴", "Idle"))
            click(r"button .*" + codex_ok[:8] + r".*" + tr("완료", "Completed"))
            wait(tr("세션 상세", "Session Detail"))
            wait("button " + tr("Doctor 진단", "Doctor"))
            button(tr("Doctor 진단", "Doctor"))
            wait(tr("연결 진단 · Doctor", "Connection Doctor"))
            wait(tr("완료 근거 확인", "Completion recorded"))

            # 7. Single-session Doctor Fix flow from GUI.
            agy_single = str(uuid.uuid4())
            seed_idle(agy_single, 2)
            button(tr("세션 탐색기", "Session Explorer"))
            unavailable_rows(2)
            click(r"button .*" + agy_single[:8])
            wait(tr("마지막 확인", "Last confirmed"))
            press("detail-doctor")
            wait(tr("이 세션 복구 (Doctor Fix)", "Repair this session (Doctor Fix)"))
            button(tr("이 세션 복구 (Doctor Fix)", "Repair this session (Doctor Fix)"))
            wait(tr("변경 내용 확인", "Review changes"))
            button(tr("변경 적용", "Apply changes"))
            wait(tr("유휴 상태 복원 확인", "Verified idle state and cleared observation issue"))
            single_saved = next(
                s for s in json.loads(cli("snapshot"))["sessions"] if s["id"] == agy_single
            )
            assert single_saved["agent_state"] == "done" and single_saved["marks"][-1]["phase"] == "Inactive"
            assert not single_saved.get("acknowledged_issue")

            # Source inspection from the timeline and quick session list must
            # exclude the unrelated Codex issue throughout the repair.
            agy_scoped = str(uuid.uuid4())
            seed_idle(agy_scoped, 3)
            button(tr("세션 탐색기", "Session Explorer"))
            unavailable_rows(2)
            press("filter-all")
            wait(tr("실행 중   0", "Running   0"))
            unavailable_rows(2)
            capture(f"doctor-timeline-sessions-{loc_tag}")
            press("top-open-doctor")
            wait(tr("점검 대상 2건", "2 sessions to review"))
            button(tr("Antigravity · 소스 진단", "Antigravity · Inspect source"))
            wait(tr("점검 대상 1건", "1 session to review"))
            wait(tr("자동 복구 가능 1건", "1 fixable"))
            # The previous report can still expose a Fix button while AXPress
            # is queued. Require a newer read-only report before starting review.
            press("doctor-details")
            stamp = re.compile(r"(\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}) · AITM ")
            wait(" · AITM ")
            previous = stamp.search(tree())[1]
            deadline = time.monotonic() + 15
            while dt.datetime.now().strftime("%Y-%m-%d %H:%M:%S") <= previous:
                assert time.monotonic() < deadline, previous
                time.sleep(.05)
            press("doctor-check")
            while True:
                observed = stamp.search(tree())
                if observed and observed[1] > previous:
                    print("Doctor refreshed", previous, "→", observed[1], flush=True)
                    break
                assert time.monotonic() < deadline, (previous, tree())
                time.sleep(.1)
            wait("button " + tr("자동 복구 (Doctor Fix)", "Doctor Fix"))
            wait(tr("자동 복구 가능 1건", "1 fixable"))
            press("doctor-details")
            absent(" · AITM ")
            capture(f"doctor-source-before-{loc_tag}")
            press("doctor-fix")
            wait(tr("변경 내용 확인", "Review changes"))
            button(tr("변경 적용", "Apply changes"))
            wait(tr("복구 1/1건", "Fixed 1 of 1"))
            wait(tr("남은 항목 0건", "0 remaining"))
            capture(f"doctor-source-after-{loc_tag}")
            saved = {s["id"]: s for s in json.loads(cli("snapshot"))["sessions"]}
            assert saved[agy_scoped]["marks"][-1]["phase"] == "Inactive"
            assert saved[codex_unfixable] == before[codex_unfixable]
            button(tr("모든 소스 보기", "Show all sources"))
            wait(tr("수동 확인 1건", "1 manual"))
            button(tr("세션 탐색기", "Session Explorer"))
            button(tr("설정", "Settings"))
            wait(tr("수동 확인 1건", "1 manual"))
            button(tr("세션 탐색기", "Session Explorer"))
            button(tr("수집기 연결됨", english_connected) + " · Doctor")
            wait(tr("전체 소스", "All sources"))
            wait(tr("수동 확인 1건", "1 manual"))
            button(tr("세션 진단", "Inspect session"))
            wait(tr("세션 · 진행 중 작업의 관측 연결 끊김", "Session · Observer disconnected"))
            button(tr("‹  세션 탐색기", "‹  Session Explorer"))
            wait(tr("세션 상세", "Session Detail"))
            wait("text " + codex_unfixable)
            print(f"Passed desktop Doctor Fix GUI in {loc_tag} with auto-diagnosis, Explorer and Timeline, "
                  "global, source and single-session fixes, and healthy session Doctor.")

        def verify_command_origin(tr):
            # The log can still be visible beside the inspector. Match the
            # inspector heading itself, not the session name on a log button.
            wait(tr("세션 상세", "Session Detail"))
            wait(tr("이름 편집", "Edit name"))
            ax = foreground.accessibility
            expected = {"session-detail": tr("세션 상세", "Session Detail"),
                        "detail-title": "QA Command Session"}
            with closing(ax.elements(desktop.pid)) as elements:
                for identifier, element in elements:
                    if identifier in expected:
                        with ax.attribute(element, "AXTitle") as raw:
                            buf = ctypes.create_string_buffer(512)
                            assert raw and ax.cf.CFStringGetCString(raw, buf, len(buf), 0x08000100)
                            assert buf.value.decode() == expected.pop(identifier), identifier
            assert not expected, f"Missing inspector elements: {expected}"

        def command_drilldown():
            def tr(ko, en):
                return en if env.get("AITM_LOCALE") == "en" else ko

            def log(count):
                wait(tr(f"text 툴콜 로그 ({count}건)", f"Tool Call Log ({count})"))

            stats = tr("통계", "Stats")
            command_tab = tr("명령어별", "By Command")
            command_pill = tr("명령어", "Command")
            search = tr("툴콜 검색", "Search tool calls")
            button(tr("툴콜", "Tool Calls"))
            button(tr("1시간", "1h"))
            button(stats)
            button(tr("소스: 전체 ▾", "Source: All ▾"))
            click(r"button Codex$")
            click(r"button " + tr("모델별", "By Model") + r" \(\d+\)")
            button("command-model · 3")
            button(stats)
            button(command_tab)
            set_field(search, "exec")
            wait("button git status")
            capture("01-command-stats")
            button("git status")
            wait(f"{command_pill}: git status ✕")
            log(2)
            absent(tr("총 호출", "Total calls"))
            wait("qa-failure")
            wait("qa-legacy")
            for target in ("argument-only", "qa-other-client", "qa-other-model", "qa-older"):
                absent(target)
            capture("02-command-log")
            # The English "Failed commands" toggle also starts with "Failed".
            press("tc-log-status-failed")
            log(1)
            absent("qa-legacy")
            button("exec_command · git status --short qa-failure")
            wait("2.40s (2400ms)")
            capture("03-failed-call")
            button(tr("세션 열기", "Open session") + " · QA Command Session")
            verify_command_origin(tr)
            capture("04-originating-session")
            button(tr("닫기", "Close"))
            button(f"{command_pill}: git status ✕")
            log(2)
            wait("argument-only")
            absent("qa-older")
            wait("Value: exec")
            button(tr("초기화", "Reset"))
            log(5)
            button(stats)
            wait("button git diff")
            button("git diff")
            wait(f"{command_pill}: git diff · " + tr("직전 기간", "Prior period") + " ✕")
            log(1)
            wait("qa-prior")
            print("Passed exact command drill-down, combined filters, failure duration, source session, clearing and prior period.")

        def command_order(expected, names):
            command_ids = {f"tc-command-{name}": name for name in names}
            deadline = time.monotonic() + 15
            actual = []
            while time.monotonic() < deadline:
                with closing(foreground.accessibility.elements(desktop.pid)) as elements:
                    actual = [command_ids[key] for key, _ in elements if key in command_ids]
                if actual == expected:
                    return
                time.sleep(.15)
            raise AssertionError(f"Expected command order {expected}, got {actual}\n{tree()}")

        def command_mean():
            def tr(ko, en):
                return en if env.get("AITM_LOCALE") == "en" else ko

            calls = ["cargo check", "git status", "cargo build", "cargo clippy", "echo", "npm run", "git diff"]
            total = ["cargo check", "git status", "cargo build", "cargo clippy", "npm run", "git diff", "echo"]
            mean = ["git status", "cargo check", "cargo build", "cargo clippy", "npm run", "git diff", "echo"]
            lifetime = ["git diff", "git status", "cargo build", "cargo clippy", "cargo check", "npm run", "echo"]
            failures = ["git status", "cargo build", "git diff"]

            def order(expected):
                command_order(expected, calls)

            def metrics(current, name):
                row = re.split(r"^\s*\d+ button ", current, flags=re.M)
                values = next(part for part in row if part.startswith(name + "\n"))
                return re.findall(r"^\s*\d+ text (.+)$", values, flags=re.M)

            search = tr("툴콜 검색", "Search tool calls")
            mean_selected = tr("평균 경과 ↓", "Mean elapsed ↓")
            press(tr("툴콜", "Tool Calls"))
            press("tc-win-1h")
            press("tc-layout-stats")
            press("tc-source-toggle")
            press("tc-source-opt-Codex")
            press("tc-stats-tab-model")
            button("command-model · 14")
            press("tc-layout-stats")
            press("tc-stats-tab-command")
            wait(tr("호출 ↓", "Calls ↓"))
            order(calls)
            press("tc-command-sort-total")
            wait(tr("총 경과 ↓", "Total elapsed ↓"))
            order(total)
            press("tc-command-sort-mean")
            wait(mean_selected)
            order(mean)
            compared = tree()
            expected = {
                "git status": ["9.0s", "—", "9.0s", "—", "1/2", "—"],
                "cargo check": ["16.0s", "6.0s", "2.0s", "6.0s", "8/8", "1/1"],
                "npm run": ["0ms", "—", "0ms", "—", "1/1", "—"],
                "git diff": ["—", "31.0s", "—", "31.0s", "—", "1/1"],
                "echo": ["—", "—", "—", "—", "0/1", "—"],
            }
            for name, values in expected.items():
                assert metrics(compared, name)[3:9] == values, compared
            print(f"1h Calls {calls}; Total {total}; Mean {mean}.")
            print(f"Current/prior total, mean and timed cells verified for {', '.join(expected)}.")
            capture("01-mean-comparison")

            press("tc-win-all")
            order(lifetime)
            wait(mean_selected)
            all_time = tree()
            assert metrics(all_time, "cargo check")[:5] == ["9", "22.0s", "2.4s", "9/9", "0/9"], all_time
            print(f"Lifetime Mean {lifetime}. cargo check displayed 22.0s total, 2.4s mean and 9/9 timed.")
            absent(tr("호출 증감", "Call change"))
            capture("02-lifetime-mean")
            press("tc-win-1h")
            order(mean)
            press("tc-command-sort-total")
            order(total)
            press("tc-command-sort-calls")
            order(calls)
            press("tc-command-sort-mean")
            set_field(search, "cargo")
            order(["cargo check", "cargo build", "cargo clippy"])
            press("tc-command-failures-only")
            order(["cargo build"])
            press("tc-command-sort-total")
            order(["cargo build"])
            wait("Value: cargo")
            press("tc-command-sort-mean")
            set_field(search, "exec")
            order(failures)

            press("tc-command-git status")
            wait(tr("명령어: git status ✕", "Command: git status ✕"))
            wait(tr("소스: Codex ▾", "Source: Codex ▾"))
            wait("command-model ✕")
            wait(tr("툴콜 로그 (1건)", "Tool Call Log (1)"))
            wait("git status qa-timed")
            absent("qa-untimed")
            press("tc-command-outcome")
            wait(tr("툴콜 로그 (2건)", "Tool Call Log (2)"))
            wait("git status qa-untimed")
            wait("git status qa-timed")
            wait("Value: exec")
            for target in ("qa-other-model", "qa-other-client", "qa-argument-only"):
                absent(target)
            button("exec_command · git status qa-timed")
            wait("9.00s (9000ms)")
            button(tr("세션 열기", "Open session") + " · QA Command Session")
            verify_command_origin(tr)
            button(tr("닫기", "Close"))
            press("tc-log-pill-command")
            press("tc-layout-stats")
            wait(mean_selected)
            order(failures)
            press("tc-command-git diff")
            wait(tr("명령어: git diff · 직전 기간 ✕", "Command: git diff · Prior period ✕"))
            wait(tr("툴콜 로그 (1건)", "Tool Call Log (1)"))
            wait("git diff qa-prior-only")
            print("Passed mean elapsed ranking against Calls and Total, timed coverage, both tie breaks, lifetime mean, "
                  "source/model/search/failure retention, and exact current/prior Log and originating session.")

        def command_triage():
            english = env.get("AITM_LOCALE") == "en"

            def tr(ko, en):
                return en if english else ko

            ranked = ["git status", "npm run", "cargo build", "cargo check", "git diff"]
            unfiltered = ranked + ["cargo test", "echo"]
            names = unfiltered + ["pytest", "git show", "git log"]

            def order(expected):
                command_order(expected, names)

            search = tr("툴콜 검색", "Search tool calls")
            press(tr("툴콜", "Tool Calls"))
            press("tc-win-1h")
            press("tc-layout-stats")
            press("tc-source-toggle")
            press("tc-source-opt-Codex")
            press("tc-stats-tab-model")
            button("command-model · 14")
            press("tc-layout-stats")
            press("tc-stats-tab-command")
            set_field(search, "exec")
            order(["cargo test", "git status", "npm run", "cargo build", "cargo check", "echo", "git diff"])
            press("tc-command-sort-failed")
            wait(tr("실패 ↓", "Failed ↓"))
            order(unfiltered)
            wait("0/8")
            capture("01-failed-sort")
            press("tc-command-failures-only")
            order(ranked)
            capture("02-failures-only")

            press("tc-win-all")
            order(["pytest", "npm run", "git status", "cargo build", "cargo check", "git diff"])
            absent(tr("호출 증감", "Call change"))
            capture("03-lifetime")
            press("tc-win-1h")
            order(ranked)
            set_field(search, "cargo test")
            wait(tr("선택한 범위에서 실패가 관측된 명령어가 없습니다.",
                    "No commands with observed failures match the selected scope."))
            absent(tr("실패 ↓", "Failed ↓"))
            capture("04-no-matches")
            press("tc-command-failures-only")
            order(["cargo test"])
            set_field(search, "exec")
            order(unfiltered)
            press("tc-command-failures-only")
            order(ranked)

            press("tc-command-git diff")
            wait(tr("명령어: git diff · 직전 기간 ✕", "Command: git diff · Prior period ✕"))
            wait(tr("text 툴콜 로그 (1건)", "Tool Call Log (1)"))
            wait("git diff qa-prior-failure · QA Command Session · " + tr("중단", "Interrupted"))
            capture("05-prior-only-log")
            press("tc-log-status-failed")
            wait(tr("현재 필터와 일치하는 툴콜이 없습니다.", "No tool calls match the active filters."))
            press("tc-log-status-interrupted")
            wait(tr("text 툴콜 로그 (1건)", "Tool Call Log (1)"))
            wait("git diff qa-prior-failure · QA Command Session · " + tr("중단", "Interrupted"))
            press("tc-log-status-unknown")
            wait(tr("현재 필터와 일치하는 툴콜이 없습니다.", "No tool calls match the active filters."))
            press("tc-log-reset")
            press("tc-layout-stats")
            order(["git status", "npm run", "cargo build", "cargo check", "git log", "git show", "git diff",
                   "cargo test", "echo"])
            print("Passed one-click failure ranking, prior and name tie breaks, observed failures only, lifetime totals, "
                  "combined source/model/search, empty state, restoring rows, global reset and prior-only drill-down "
                  "under the existing Log status rules.")

        def seed_scroll_fixture():
            now = dt.datetime.now(dt.timezone.utc)
            event = dict(schema_version=1, event_id="qa-scroll-start", source_id="Codex",
                         session_id="qa-scroll", observer_id="fixture", epoch=1, seq=1,
                         observed_at=now.isoformat(), evidence="fixture", kind="agent.state",
                         payload={"state": "working"})
            # Keep the log session's steps short enough that its nested viewport
            # is on-screen when opened. History has its own long session.
            other = dict(event, event_id="qa-calls-start", session_id="qa-calls", seq=2)
            cli("replay", input=json.dumps(event) + "\n" + json.dumps(other) + "\n")
            ms = int(now.timestamp() * 1000)
            marks = [dict(at=ms - i * 1700000, phase="Completed", run="fixture", call="",
                          evidence=f"history-{i:05}") for i in range(283)]
            with closing(sqlite3.connect(Path(env["AITM_HOME"]) / "events.sqlite3")) as db, db:
                updated = db.execute(
                    "UPDATE sessions SET body=json_set(body,'$.title',?,'$.marks',json(?)) "
                    "WHERE source='Codex' AND id='qa-scroll'", ("Scroll fixture", json.dumps(marks)))
                assert updated.rowcount == 1
                updated = db.execute(
                    "UPDATE sessions SET body=json_set(body,'$.title','Calls fixture','$.marks',json('[]')) "
                    "WHERE source='Codex' AND id='qa-calls'")
                assert updated.rowcount == 1
                db.executemany(
                    """INSERT INTO tool_calls
                       (source,session_id,call_uid,seq,tool_name,canonical_name,category,target_summary,
                        status,started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                       VALUES ('Codex','qa-calls',?,?,'exec_command','shell','shell',?,
                               'completed',?,?,125,'qa-model','transcript',?,'git status',0)""",
                    ((f"call-{i:05}", 10037-i, f"git status log-{i:05}", ms-i//3*1000-125,
                      ms-i//3*1000, ms) for i in range(10037)))

        def virtual_scroll():
            # Check the actual accessibility rows. Consecutive pages must overlap,
            # never skipping a record or mounting the entire result set.
            def visible(prefix, until):
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    current = tree("--max-elements", "550")
                    rows = [int(n) for n in re.findall(
                        r"^\s*\d+ button [^\n]*?" + prefix + r"-(\d{5})\b", current, re.M)]
                    if rows and until(rows):
                        assert rows == list(range(rows[0], rows[-1]+1)) and len(rows) < 50, rows
                        return rows
                    time.sleep(.1)
                raise AssertionError(f"{prefix} did not reach expected range, saw {rows}")

            def traverse(prefix, target):
                rows = visible(prefix, lambda rows: rows[0] == 0)
                seen = set(rows)
                while rows[-1] < target:
                    last = rows[-1]
                    key("PageDown")
                    rows = visible(prefix, lambda rows: rows[-1] > last)
                    assert rows[0] <= last + 1, (last, rows)
                    seen.update(rows)
                assert seen == set(range(rows[-1]+1))
                print(f"{prefix} reached rows 0..{rows[-1]} with no gaps. {len(rows)} mounted.", flush=True)
                return rows

            press("History")
            rows = traverse("history", 260)
            key("End")
            last = visible("history", lambda rows: rows[-1] == 282)
            key("PageUp")
            retained = visible("history", lambda rows: rows[0] < last[0])
            press(f"event-Codex-qa-scroll-{retained[5]}")
            wait("Session Detail")
            absent("git status log-")
            button("Close")
            assert visible("history", lambda rows: retained[5] in rows) == retained
            key("Home")
            visible("history", lambda rows: rows[0] == 0)
            press("Tool Calls")
            press("tc-layout-log")
            wait("Tool Call Log (10,037)")
            rows = traverse("log", 210)
            key("End")
            last = visible("log", lambda rows: rows[-1] == 10036)
            key("PageUp")
            retained = visible("log", lambda rows: rows[0] < last[0])
            index = retained[5]
            press(f"tc-log-row-{index}")
            wait(f"call-{index:05}")
            press(f"tc-log-row-{index}")
            absent(f"call-{index:05}")
            press(f"tc-log-session-{index}")
            wait("Session Detail")
            press("chat-activity")
            press("session-tool-calls-toggle")
            press("session-tc-row-0")
            wait("call-00000")
            press("session-tc-row-0")
            button("Close")
            assert visible("log", lambda rows: index in rows) == retained
            press("History")
            key("End")
            visible("history", lambda rows: rows[-1] == 282)
            press("Tool Calls")
            assert visible("log", lambda rows: index in rows) == retained
            key("Home")
            visible("log", lambda rows: rows[0] == 0)
            print("Passed reverse, End, deep row and session actions, detail return, and keyboard navigation across tabs.")

        def slowest_tool_calls():
            english = env.get("AITM_LOCALE") == "en"

            def tr(ko, en):
                return en if english else ko

            def log(count, filtered=True):
                title = "툴콜 로그" if filtered else "전체 툴콜 로그"
                wait(tr(f"text {title} ({count}건)", f"Tool Call Log ({count})"))

            def top(*markers):
                deadline = time.monotonic() + 15
                while time.monotonic() < deadline:
                    current = tree("--max-elements", "100")
                    rows = re.findall(r"^\s*\d+ button (?:exec_command|Bash) · ([^\n]+)", current, re.M)
                    if len(rows) >= len(markers) and all(marker in row for marker, row in zip(markers, rows)):
                        return
                    time.sleep(.1)
                raise AssertionError((markers, rows[:len(markers)]))

            press(tr("툴콜", "Tool Calls"))
            press("tc-win-1h")
            press("tc-layout-log")
            log(214)
            top("qa-control")
            press("tc-log-sort-slowest")
            top("qa-other-client", "qa-other-model", "qa-control", "qa-rank-slowest")
            search = tr("툴콜 검색", "Search tool calls")
            set_field(search, "qa-rank-tie")
            log(2)
            top("qa-rank-tie-new", "qa-rank-tie-old")
            set_field(search, "")
            log(214)
            press("tc-log-sort-newest")
            top("qa-control")
            press("tc-layout-stats")
            press("tc-source-toggle")
            press("tc-source-opt-Codex")
            press("tc-stats-tab-model")
            button("command-model ·")
            press("tc-layout-stats")
            press("tc-stats-tab-command")
            press("tc-command-git status")
            log(211)
            top("qa-rank-untimed")
            assert "qa-rank-slowest" not in tree("--max-elements", "600")
            press("tc-log-sort-oldest")
            top("qa-rank-210")
            assert "qa-rank-slowest" not in tree("--max-elements", "600")
            press("tc-log-sort-slowest")
            top("qa-rank-slowest", "qa-rank-tie-new", "qa-rank-tie-old")
            press("tc-log-row-0")
            wait("1m 2s (62000ms)")
            capture("01-slowest-first")
            press("tc-log-row-0")
            set_field(search, "qa-rank-tie")
            log(0)
            wait(tr("현재 필터와 일치하는 툴콜이 없습니다.", "No tool calls match the active filters."))
            set_field(search, "exec")
            log(211)
            press("tc-log-status-failed")
            log(6)
            top("qa-rank-slowest", "qa-rank-tie-new", "qa-rank-tie-old",
                "qa-rank-zero", "qa-rank-untimed", "qa-rank-invalid")
            capture("02-failed-calls")
            press("tc-log-row-3")
            wait("text 0ms")
            press("tc-log-status-all")
            log(211)
            key("Escape")  # Leave the search field before navigating the log.
            absent(tr("이전 툴콜 더 보기", "Load more"))
            assert "qa-rank-097" not in tree("--max-elements", "600")
            # Cross the original 100-row page boundary using the viewport.
            for _ in range(40):
                key("PageDown")
                if "qa-rank-097" in tree("--max-elements", "600"):
                    break
            wait("qa-rank-097")
            key("End")
            wait("qa-rank-invalid")
            absent("qa-rank-slowest")
            update = Path(env["AITM_HOME"]) / "slowest-update.jsonl"
            cli("tool-calls", "--ingest", input=update.read_text(encoding="utf-8"))
            log(212)
            wait("qa-rank-invalid")
            key("Home")
            top("qa-rank-slowest", "qa-rank-promoted", "qa-rank-added")
            key("End")
            wait("qa-rank-invalid")
            key("Home")
            top("qa-rank-slowest", "qa-rank-promoted", "qa-rank-added")
            absent(tr("이전 툴콜 더 보기", "Load more"))
            press("tc-log-session-0")
            verify_command_origin(tr)
            press("chat-activity")
            press("session-tool-calls-toggle")
            press("session-tool-calls-open-global")
            log(216)
            top("qa-control", "qa-prior-status", "qa-prior-slow", "qa-rank-slowest", "qa-rank-promoted")
            press("tc-log-reset")
            log(218, filtered=False)
            top("qa-control")
            press("tc-win-1h")
            press("tc-layout-stats")
            press("tc-stats-tab-command")
            press("tc-command-git diff")
            wait(tr("명령어: git diff · 직전 기간 ✕", "Command: git diff · Prior period ✕"))
            log(2)
            top("qa-prior-new", "qa-prior-slow")
            press("tc-log-sort-slowest")
            top("qa-prior-slow", "qa-prior-new")
            press("tc-win-24h")
            wait(tr("명령어: git diff ✕", "Command: git diff ✕"))
            log(2)
            top("qa-prior-slow", "qa-prior-new")
            print("Passed direct and exact command duration order, 62-second call, ties, zero and unknowns, "
                  "pagination and live reranking, search/status/source/model/session filters, reset and both periods.")

        def timeline_journey():
            wait("button 시간 범위")
            absent("도구 / 브랜치")
            # Running is the initial filter. Groups now represent projects.
            wait("실행 중   4")
            wait("마이그레이션 검토")
            absent("실행 중 그룹")
            absent("button 문서 초안 ·")
            absent("button 로그인 오류 수정 ·")
            press("pan-left")
            wait("button 지금")
            press("pan-right")
            if "present" in dict(foreground.accessibility.elements(desktop.pid)):
                press("present")
            press("time-range")
            press("range-5")
            wait("최근 5분")
            press("time-range")
            press("range-15")
            wait("최근 15분")
            press("project-0")
            absent("button 마이그레이션 검토 ·")
            press("project-0")
            wait("마이그레이션 검토")
            press("filter-0")
            wait("button 로그인 오류 수정 ·")
            wait("마이그레이션 검토")
            absent("button 문서 초안 ·")
            press("filter-0")
            absent("button 로그인 오류 수정 ·")
            press("filter-all")
            wait("button 문서 초안 ·")
            wait("button 로그인 오류 수정 ·")
            unavailable_rows(1)
            absent("관측 문제 그룹")
            absent("관측 공백")
            absent("미확인 결과 그룹")
            capture("03-monitor")
            rows = re.findall(r"^\s*\d+ button (.+?) · [^\n]+ · 컨텍스트 ", tree(), re.M)
            assert len(rows) >= 2
            focus_session()
            capture("13-keyboard")
            key("Down")
            key("Return")
            wait("이름 편집")
            tl_sidebar = tree()
            assert re.search(r"^\s*\d+ text "+re.escape(rows[1])+r"$", tl_sidebar, re.M)
            # Timeline stays visible on the left alongside the right-side detail sidebar.
            assert "button 시간 범위" in tl_sidebar
            assert "button 실행 흐름 열기" not in tl_sidebar
            button("상세 확장")
            wait("button 상세 축소")
            press("chat-activity")
            wait("실행 타임라인")
            absent("button 시간 범위")
            button("상세 축소")
            wait("button 시간 범위")
            assert re.search(r"^\s*\d+ text "+re.escape(rows[1])+r"$", tree(), re.M)
            button("닫기")
            absent("button 이름 편집")
            focus_session()
            key("Down")
            key("Up")
            key("Return")
            wait("이름 편집")
            assert re.search(r"^\s*\d+ text "+re.escape(rows[0])+r"$", tree(), re.M)
            button("닫기")
            # Opening a result leaves the queue intact, and acknowledgement is reversible.
            click(r"button .* · 결과 보기")
            press("chat-activity")
            wait("결과")
            wait("미확인")
            wait("미확인 결과   2")
            button("결과 확인함")
            wait("미확인 결과   1")
            wait("확인 되돌리기")
            button("확인 되돌리기")
            wait("미확인 결과   2")
            button("닫기")

            # Searching a non-running session while Timeline Running filter is active offers 1-click Show all sessions.
            button("실행 중   4")
            absent("button 로그인 오류 수정 ·")
            hotkey("cmd+k")
            type_text("로그인")
            wait("검색과 일치하는 실행 중인 세션이 없습니다")
            capture("timeline-no-running-match")
            wait("다른 상태의 일치하는 세션 1개가 있습니다.")
            button("전체 세션 보기")
            wait("로그인 오류 수정")
            hotkey("cmd+k")
            hotkey("cmd+a")
            type_text("")
            wait("문서 초안")

        def session_tool_calls():
            english = env.get("AITM_LOCALE") == "en"

            def tr(ko, en):
                return en if english else ko

            def heading(count):
                return tr("툴콜", "Tool Calls") + f" {count}"

            def ingest(uid, target):
                call = dict(source="Codex", session_id="qa-command-main", call_uid=uid,
                            tool_name="exec_command", target_summary=target, status="completed",
                            started_at=int(time.time() * 1000) - 1000, origin="observer")
                cli("tool-calls", "--ingest", input=json.dumps(call) + "\n")

            close = tr("닫기", "Close")
            open_log = tr("전체 보기 ↗", "Open in Tool Calls ↗")
            compact = env.get("AITM_QA_WINDOW") == "compact"
            button("QA Command Session")
            press("chat-activity")
            wait("button " + heading(5))
            wait("button " + open_log)
            absent("qa-failure")
            capture("01-default-collapsed")
            button(heading(5))
            wait("qa-failure")
            capture("02-expanded")
            ingest("qa-open-update", "qa-visible-refresh")
            wait("button " + heading(6))
            wait("qa-visible-refresh")
            if not compact:
                button(tr("상세 확장", "Expand detail"))
                wait("qa-visible-refresh")
                capture("03-expanded-detail")
            button(heading(6))
            absent("qa-visible-refresh")
            ingest("qa-closed-update", "qa-hidden-refresh")
            wait("button " + heading(7))
            absent("qa-hidden-refresh")
            button(heading(7))
            wait("qa-hidden-refresh")
            if compact:
                button(close)
            else:
                button(tr("상세 축소", "Collapse detail"))
                wait("qa-hidden-refresh")
            button("QA Other Model")
            press("chat-activity")
            wait("button " + heading(1))
            absent("qa-other-model")
            button(heading(1))
            wait("qa-other-model")
            button(close)
            button("QA Other Model")
            press("chat-activity")
            wait("button " + heading(1))
            absent("qa-other-model")
            button(open_log)
            wait(tr("툴콜 로그 (1건)", "Tool Call Log (1)"))
            wait("qa-other-model")
            print("Passed session Tool Calls default, toggle, live refresh, session switch, reopen, and full log.")

        try:
            if (args.timeline_only or args.virtual_scroll or args.local_only or args.doctor_only or args.codex_doctor or args.doctor_fix_gui
                    or args.chrome_transport or args.command_drilldown or args.command_triage
                    or args.command_mean or args.session_tool_calls or args.slowest_tool_calls):
                env["AITM_SKIP_ONBOARDING"] = "1"
            if args.virtual_scroll:
                env["AITM_LOCALE"] = "en"
            elif args.doctor_only:
                env.setdefault("AITM_LOCALE", "en")
                env.update(GEMINI_CLI_HOME=directory, ORCA_DATA_DIR=directory)
                provider = Path(directory) / "antigravity-cli"
                provider.mkdir()
            elif (args.codex_doctor or args.doctor_fix_gui or args.chrome_transport
                    or args.command_drilldown or args.command_triage or args.command_mean
                    or args.session_tool_calls or args.slowest_tool_calls):
                env.setdefault("AITM_LOCALE", "ko")
            else:
                env["AITM_LOCALE"] = "ko"
            collector = start("aitm-daemon")
            key_path = Path(env["AITM_HOME"]) / "ipc.key"
            deadline = time.monotonic() + 10
            while not key_path.exists() and collector.poll() is None and time.monotonic() < deadline:
                time.sleep(.05)
            if not key_path.exists():
                raise RuntimeError("The isolated collector did not start")
            if (args.command_drilldown or args.command_triage or args.command_mean
                    or args.session_tool_calls or args.slowest_tool_calls):
                seed_command_drilldown(Path(env["AITM_HOME"]), cli, triage=args.command_triage,
                                       slowest=args.slowest_tool_calls, mean=args.command_mean)
            if args.virtual_scroll:
                seed_scroll_fixture()
            desktop = start("aitm-desktop")
            tree()
            if args.doctor_only or args.codex_doctor or args.session_tool_calls:
                press("filter-all")
            if args.timeline_only:
                wait("표시할 세션이 없습니다")
                wait("button 시간 범위")
                capture("timeline-empty")
                cli("demo")
                wait("9개 세션")
                timeline_journey()
                print("Passed native timeline filters, projects, range, keyboard navigation, result undo and search.")
                return
            if args.virtual_scroll:
                virtual_scroll()
                return
            if args.command_triage:
                command_triage()
                return
            if args.command_mean:
                command_mean()
                return
            if args.command_drilldown:
                command_drilldown()
                return
            if args.slowest_tool_calls:
                slowest_tool_calls()
                return
            if args.session_tool_calls:
                session_tool_calls()
                return
            if args.chrome_transport:
                chrome_transport()
                return
            if args.codex_doctor:
                codex_doctor()
                return
            if args.doctor_fix_gui:
                doctor_fix_gui()
                return
            if args.doctor_only:
                def tr(ko, en):
                    return en if env["AITM_LOCALE"] == "en" else ko

                compact = env.get("AITM_QA_WINDOW") == "compact"
                wait(tr("수집기 연결됨", "Collector connected"))

                repair = tr("이 세션 복구 (Doctor Fix)", "Repair this session (Doctor Fix)")
                sid = "1567b53e-591b-43bd-9949-46e42b549867"
                when = dt.datetime.now(dt.timezone.utc) - dt.timedelta(minutes=1)
                for seq, kind in enumerate(["agent.state", "observer.lost"], 1):
                    event = dict(schema_version=1, event_id=f"doctor-{seq}", source_id="Antigravity",
                                 session_id=sid, epoch=1, seq=seq, observer_id="local-discovery",
                                 observed_at=(when+dt.timedelta(seconds=seq)).isoformat(), evidence="fixture", kind=kind)
                    if seq == 1:
                        event["payload"] = {"state":"working"}
                    cli("replay", input=json.dumps(event)+"\n", stdout=None)
                unavailable_rows(1)
                click(r"button .*" + sid[:8])
                wait(tr("마지막 확인", "Last confirmed"))
                press("detail-doctor")
                wait(tr("연결 진단 · Doctor", "Connection Doctor"))
                wait(tr("수집 공백 이력", "Collection gaps"))
                wait(repair)
                capture("idle-doctor-ready")
                with sqlite3.connect(provider/"conversation_summaries.db") as db:
                    db.execute("CREATE TABLE conversation_summaries (conversation_id TEXT, status TEXT, killed INTEGER, last_modified_time TEXT)")
                    db.execute("INSERT INTO conversation_summaries VALUES (?, 'CASCADE_RUN_STATUS_IDLE', 0, ?)", (sid,dt.datetime.now(dt.timezone.utc).isoformat()))
                button(repair)
                wait(tr("변경 내용 확인", "Review changes"))
                button(tr("변경 적용", "Apply changes"))
                wait(tr("유휴 상태 복원 확인", "Verified idle state and cleared observation issue"))
                capture("idle-doctor-repaired")
                saved = json.loads(cli("snapshot"))["sessions"][0]
                assert saved["agent_state"]=="done" and saved["marks"][-1]["phase"]=="Inactive"
                assert any(m["phase"]=="Gap" for m in saved["marks"]) and not saved.get("acknowledged_issue")
                button(tr("‹  세션 탐색기", "‹  Session Explorer"))
                if compact:
                    wait("text " + sid)
                    button(tr("닫기", "Close"))
                wait(tr("유휴", "Idle"))
                unavailable_rows(0)
                print("Passed desktop Doctor entry, scoped idle repair and retained history.")
                return
            wait("수집기 연결됨")
            if args.local_only:
                wait("표시할 세션이 없습니다")
                local_journey()
                return
            wait("실행 중인 AI 작업을 한눈에 관리하세요")
            button("실행 중 미리보기")
            wait("실시간 출력 속도")
            capture("00-onboarding-1-welcome")
            button("다음")
            wait("실시간 환경 감지")
            click(r"checkbox .*Chrome 웹 대화 연결 선택")
            click(r"checkbox .*Claude Code 상세 Hook 및 CLI 봇 연결 선택")
            capture("00-onboarding-2-sources")
            button("다음")
            wait("Chrome 웹 대화 연결")
            wait("Claude Code / CLI · 봇 연결")
            capture("00-onboarding-3-connect")
            button("다음")
            wait("표시 방식을 정하고 시작하세요")
            wait("핵심 단축키")
            button("자동 (권장)")
            wait("마우스 호버로 펼치기")
            capture("00-onboarding-4-finish")
            button("끔")
            button("세션 탐색기 열기")
            assert (Path(env["AITM_HOME"]) / "onboarding").is_file()
            wait("표시할 세션이 없습니다")
            wait("button 연결 상태 보기")
            absent("도구 / 브랜치")
            wait("button 시간 범위")
            capture("00-empty-monitor")
            if args.onboarding_only:
                print("Passed native onboarding journey.")
                return
            button("설정")
            wait("움직임 줄이기")
            press("settings-Doctor")
            wait("아직 감지된 소스가 없습니다")
            button("연결 설정 열기")
            wait("Chrome 연결 방법")
            button("세션 탐색기")
            button("연결 상태 보기")
            button("Chrome 연결 방법")
            wait("등록하려면 확장 ID 32자를 입력하세요.")
            wait("바로 등록")
            assert "button 등록 명령 복사" not in tree()
            set_field("Chrome 확장 ID", "invalid")
            wait("소문자 32자")
            set_field("Chrome 확장 ID", "a" * 32)
            wait("button 등록 명령 복사")
            capture("01-connect")

            button("기록")
            wait("아직 기록된 이벤트가 없습니다")
            capture("02-empty-history")
            cli("demo")
            button("세션 탐색기")
            wait("9개 세션")
            for label in ["응답 필요   2", "실행 중   4", "미확인 결과   2"]:
                wait(label)
            press("filter-all")
            unavailable_rows(1)
            press("read-results")
            wait("미확인 결과   0")
            press("undo-results")
            wait("미확인 결과   2")
            button("응답 필요   2")
            button("미확인 결과   2")
            wait("문서 초안 ·")
            assert "button 시장 조사 ·" not in tree() and "로그인 오류 수정 ·" in tree()
            absent("button 경쟁 제품 조사 ·")
            button("응답 필요   2")
            button("미확인 결과   2")
            wait("경쟁 제품 조사 ·")
            wait("button 시간 범위")
            capture("03-all-sessions")
            press("filter-1")
            timeline_journey()
            button("성능")
            hotkey("cmd+k")
            type_text("NoSuchSession")
            wait("검색과 일치하는 실행 중인 세션이 없습니다")
            button("세션 탐색기")
            wait("일치하는 세션이 없습니다")
            button("필터 해제")
            wait("문서 초안")
            wait("button 시간 범위")
            button("문서 초안")
            button("이름 편집")
            hotkey("cmd+a")
            type_text("Draft E2E")
            key("Return")
            press("chat-activity")
            wait("이름을 저장했습니다")
            wait("Draft E2E")
            button("결과 확인함")
            wait("확인 되돌리기")
            wait("Draft E2E의 결과를 확인했습니다.")
            button("닫기")
            wait("Draft E2E의 결과를 확인했습니다.")
            # Switching filters keeps identifying the actually acknowledged session in the notice.
            button("응답 필요   2")
            wait("Draft E2E의 결과를 확인했습니다.")
            assert "button Draft E2E ·" not in tree()
            button("응답 필요   2")
            wait("button Draft E2E · Gemini · 예시 · 완료")
            # A Latin initial sorts before the Korean names in this checkout.
            # Move away from the renamed session and return to its stable ID.
            key("Down")
            key("Up")
            key("Return")
            press("chat-activity")
            wait("확인 되돌리기")
            button("확인 되돌리기")
            wait("Draft E2E의 결과를 미확인으로 되돌렸습니다.")
            wait("결과 확인함")
            key("Escape")
            wait("Draft E2E의 결과를 미확인으로 되돌렸습니다.")
            wait("미확인 결과   2")
            key("Return")
            press("chat-activity")
            wait("결과 확인함")
            wait("최근 단계")
            assert "button 시간 범위" in tree()
            assert "세션 성능" not in tree()
            # Web sessions (Gemini/ChatGPT) honestly report unavailable tool calls without fake zeros.
            wait("이 소스는 개별 툴콜 기록을 제공하지 않습니다")
            button("전체 이벤트 보기")
            wait("text 전체 이벤트")
            wait("button 최근만 보기")
            wait("결과 준비")
            button("최근만 보기")
            wait("최근 단계")
            wait("결과 확인함")
            capture("04-result")
            hotkey("cmd+k")
            key("Escape")
            wait("button 이름 편집")
            hotkey("cmd+k")
            type_text("Draft E2E")
            wait("Draft E2E · Gemini")
            assert "button 테스트 보강 ·" not in tree()
            assert "button 이름 편집" not in tree()
            hotkey("cmd+k")
            hotkey("cmd+a")
            type_text("")

            button("성능")
            # Performance tab defaults to Running-only: filters strictly to Running, persists across tab switch, and toggles cleanly to All.
            wait("전체 9")
            wait("실행 중 4")
            wait("실행 중 4 / 전체 9")
            wait("button Codex · 예시")
            wait("button Hermes · 예시")
            wait("button ChatGPT · 예시")
            absent("button Claude Code · 예시")
            absent("button Gemini · 예시")
            absent("button Grok · 예시")
            button("Codex · 예시 펼치기")
            button("테스트 보강")
            wait("세션 상세")
            wait("button 이름 편집")
            assert "button 실행 흐름 열기" not in tree()
            button("닫기")
            capture("06-performance")
            button("기록")
            button("성능")
            wait("실행 중 4 / 전체 9")
            absent("button Claude Code · 예시")
            hotkey("cmd+k")
            type_text("로그인")
            wait("검색과 일치하는 실행 중인 세션이 없습니다")
            button("전체 세션 보기")
            wait("button Claude Code · 예시")
            hotkey("cmd+k")
            hotkey("cmd+a")
            type_text("")
            wait("전체 9")
            absent("실행 중 4 / 전체 9")
            wait("button Claude Code · 예시")
            button("기록")
            button("성능")
            absent("실행 중 4 / 전체 9")
            wait("button Claude Code · 예시")
            button("실행 중 4")
            wait("실행 중 4 / 전체 9")
            absent("button Claude Code · 예시")
            button("전체 9")
            absent("실행 중 4 / 전체 9")
            wait("button Claude Code · 예시")

            button("기록")
            capture("09-history")
            hotkey("cmd+k")
            type_text("NoSuchEvent")
            wait("검색과 일치하는 이벤트가 없습니다")
            capture("10-no-results")
            button("전체 기록 보기")
            button("Draft E2E")
            wait("세션 상세")
            wait("button 이름 편집")
            button("닫기")

            # Tool Calls: per-session reusable component in Detail sidebar + global Tool Calls tab (51 demo calls).
            button("세션 탐색기")
            wait("button 시간 범위")
            button("테스트 보강")
            press("chat-activity")
            wait("툴콜 18")
            wait("실패 1")
            wait("전체 보기 ↗")
            absent("cargo test -p aitm --test lifecycle")
            button("툴콜 18")
            # Filter inside per-session Tool Calls section via top-tool chip.
            click(r"button exec_command \d+")
            # The six recent steps can place the entire nested list below the
            # inspector's fold. Scroll its parent before looking up a virtual row.
            current = tree()
            if "cargo test -p aitm --test lifecycle" not in current:
                recent = re.search(r"^\s*(\d+) text 최근 단계", current, re.M)
                assert recent, current
                ui("scroll", "--element-index", recent[1], "--direction", "down",
                   "--pages", "1", "--no-screenshot")
            wait("cargo test -p aitm --test lifecycle")
            # Expand the failed tool-call row inline to inspect call ID, model, and error summary.
            click(r"button exec_command · cargo test -p aitm --test lifecycle · 실패")
            wait("exit code 101")
            wait("호출 ID")
            click(r"button exec_command \d+")
            # Jump straight to the filtered full log with the section collapsed.
            button("툴콜 18")
            absent("cargo test -p aitm --test lifecycle")
            button("전체 보기 ↗")
            wait("툴콜 로그 (18건)")
            click(r"button 세션: [^\n]+ ✕")
            wait("전체 툴콜 로그 (51건)")
            wait("총 호출")
            # Time window pills (1시간 / 24시간 / 7일 / 전체) all work cleanly.
            button("1시간")
            wait("툴콜 로그 (51건)")
            button("24시간")
            button("7일")
            button("전체")
            # Raw vs Canonical grouping toggle merges exec_command + Bash into shell (13).
            wait("button exec_command · 9")
            button("표준 그룹")
            wait("button shell · 13")
            button("표준 그룹")
            wait("button Bash · 4")
            # Click a tool row in By Tool stats to cross-filter the log below immediately.
            click(r"button Bash · 4")
            wait("도구: Bash ✕")
            wait("툴콜 로그 (4건)")
            wait("cargo test oauth_callback")
            # Check By Source and By Model stats tabs.
            click(r"button 소스별 \(\d+\)")
            wait("Claude Code · 예시")
            wait("Codex · 예시")
            wait("Hermes · 예시")
            click(r"button 모델별 \(\d+\)")
            wait("gpt-5.3-codex")
            click(r"button 도구별 \(\d+\)")
            button("초기화")
            wait("전체 툴콜 로그 (51건)")
            # Cmd+K / search on Tool Calls tab filters matching calls (4 oauth_callback calls: Read, Edit, 2x Bash).
            hotkey("cmd+k")
            set_field("툴콜 검색", "oauth_callback")
            wait("툴콜 로그 (4건)")
            wait("cargo test oauth_callback")
            set_field("툴콜 검색", "")
            wait("전체 툴콜 로그 (51건)")
            capture("14-tool-calls")
            # Keep the target in the virtual viewport so its absence tests privacy.
            set_field("툴콜 검색", "oauth_callback")
            wait("툴콜 로그 (4건)")
            wait("cargo test oauth_callback")
            # Settings privacy toggle hides tool argument summaries across Tool Calls tab & Detail sidebar.
            button("설정")
            button("일반")
            click(r"checkbox .*도구 인자 요약 표시")
            assert (Path(env["AITM_HOME"]) / "hide-tool-targets").is_file()
            button("툴콜")
            wait("툴콜 로그 (4건)")
            wait("Bash")
            absent("cargo test oauth_callback")
            set_field("툴콜 검색", "")
            wait("전체 툴콜 로그 (51건)")
            wait("exec_command")
            absent("cargo test oauth_callback")
            set_field("툴콜 검색", "oauth_callback")
            wait("툴콜 로그 (4건)")
            button("설정")
            button("일반")
            click(r"checkbox .*도구 인자 요약 표시")
            assert not (Path(env["AITM_HOME"]) / "hide-tool-targets").exists()
            button("툴콜")
            wait("cargo test oauth_callback")

            set_field("툴콜 검색", "")
            wait("전체 툴콜 로그 (51건)")

            button("세션 탐색기")
            button("경쟁 제품 조사")
            wait("상태 확인 불가")
            wait("마지막 확인")
            assert re.search(r"마지막 확인 [0-9:]+ · 응답 생성", tree())
            absent("관측 문제")
            capture("11-loss-inspector")
            press("detail-doctor")
            wait("수집 공백 이력")
            wait("Grok · 예시")
            button("연결 방법 보기")
            wait("Chrome 확장 ID")
            press("settings-Doctor")
            button("Grok · 예시 수집 일시 정지")
            wait("수집을 일시 정지했습니다")
            capture("12-paused")
            assert any("Grok" in s for s in json.loads(cli("snapshot"))["paused"])
            button("Grok · 예시 수집 재개")
            wait("수집을 재개했습니다")
            button("일반")
            absent("표시 위치")
            absent("관측 문제 인디케이터 표시")
            click(r"checkbox .*움직임 줄이기")
            assert "show-timeline" not in dict(foreground.accessibility.elements(desktop.pid))
            capture("07-recovery")
            button("상단 바")
            wait("상단 바 미리보기")
            wait("표시 위치")
            absent("관측 문제")
            wait("최대 실행 중 세션 표시 수")
            wait("실시간 속도·컨텍스트 표시")
            wait("마우스 호버로 펼치기")
            button("자동")
            wait("실행 중 (4)")
            button("6")
            wait("최대 6개 표시")
            click(r"checkbox .*실시간 속도·컨텍스트 표시")
            click(r"checkbox .*마우스 호버로 펼치기")
            assert (Path(env["AITM_HOME"]) / "top-bar-hover").read_text() == "off"
            click(r"checkbox .*마우스 호버로 펼치기")
            assert (Path(env["AITM_HOME"]) / "top-bar-hover").read_text() == "on"
            capture("08-top-bar-settings")
            absent("관측 문제")
            assert "top-bar-issue-indicator" not in dict(foreground.accessibility.elements(desktop.pid))
            prefs = json.loads((Path(env["AITM_HOME"]) / "top-bar-prefs.json").read_text())
            assert prefs["mode"] == "auto", prefs
            assert "show_issue_indicator" not in prefs, prefs
            assert prefs["row_limit"] == 6, prefs
            assert prefs["show_metrics"] is False, prefs
            assert prefs["hover_expand"] is True, prefs
            absent("캡슐 위치")
            press("top-bar-Capsule")
            wait("캡슐 위치 · 가운데 위")
            old_prefs = Path(env["AITM_HOME"]) / "top-bar-prefs.json"
            assert json.loads(old_prefs.read_text())["capsule_position"] == "top_center"
            press("capsule-position-8")
            deadline = time.monotonic() + 5
            while json.loads(old_prefs.read_text())["capsule_position"] != "bottom_right":
                assert time.monotonic() < deadline, "Capsule position did not update"
                time.sleep(.1)
            capture("08-capsule-position")
            button("끔")
            absent("캡슐 위치")
            old_prefs.write_text(json.dumps({**json.loads(old_prefs.read_text()), "show_issue_indicator": True}))
            desktop.terminate()
            desktop.wait(timeout=10)
            desktop = start("aitm-desktop")
            tree()
            wait("9개 세션")
            wait("button 시간 범위")
            # The explicit All filter survives restart alongside the renamed session.
            wait("마이그레이션 검토")
            absent("응답 필요 그룹")
            absent("미확인 결과 그룹")
            wait("button Draft E2E ·")
            button("설정")
            assert re.search(r"움직임 줄이기, Value: 1", tree())
            assert "show-timeline" not in dict(foreground.accessibility.elements(desktop.pid))
            button("상단 바")
            wait("상단 바 미리보기")
            wait("상단 바를 켜면 아래에 저장된 설정을 변경할 수 있습니다.")
            for label in ["관측 문제 인디케이터 표시", "실시간 속도·컨텍스트 표시", "마우스 호버로 펼치기"]:
                assert not re.search(r"checkbox .*" + re.escape(label), tree())
            absent("캡슐 위치")
            press("top-bar-Capsule")
            wait("캡슐 위치 · 오른쪽 아래")
            assert json.loads(old_prefs.read_text())["capsule_position"] == "bottom_right"
            button("자동")
            absent("캡슐 위치")
            wait("최대 6개 표시")
            top_bar_tree = tree()
            assert "관측 문제" not in top_bar_tree, top_bar_tree
            assert "show_issue_indicator" not in json.loads(old_prefs.read_text())
            assert re.search(r"실시간 속도·컨텍스트 표시, Value: 0", top_bar_tree), top_bar_tree
            assert re.search(r"마우스 호버로 펼치기, Value: 1", top_bar_tree), top_bar_tree
            button("끔")
            button("일반")
            assert "show-timeline" not in dict(foreground.accessibility.elements(desktop.pid))
            button("세션 탐색기")
            wait("button 시간 범위")
            button("설정")
            button("시작 가이드 열기")
            wait("실행 중인 AI 작업을 한눈에 관리하세요")
            button("가이드 닫기")
            wait("움직임 줄이기")
            assert any(s.get("title") == "Draft E2E" for s in json.loads(cli("snapshot"))["sessions"])
            print("Passed native GUI journeys including onboarding, setup, search, rename, result undo, navigation, observation pause and restart.")
        finally:
            for proc in reversed(children):
                if proc.poll() is None:
                    proc.terminate()
                    proc.wait(timeout=10)
            print(f"Background actions: {background_actions}/{background_actions}.", flush=True)


if __name__ == "__main__":
    main()
