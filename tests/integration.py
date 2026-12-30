"""Exercise the actual CLI, daemon, native-messaging framing and a fresh SQLite database."""
import datetime as dt
from contextlib import closing
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import sqlite3
import struct
import subprocess
import sys
import tempfile
import threading
import time

from codex_doctor import exercise_repair, exercise_scoped_and_global_fix
from command_sessions import exercise_command_sessions
from command_stats import (exercise_command_stats, exercise_model_breakdown, exercise_model_filter,
                           exercise_outcome_pages, exercise_slow_outcomes)
from running_models import exercise_running_models
from subscription_resets import exercise_subscription_resets

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/debug"
CLI = BIN / ("aitm.exe" if os.name == "nt" else "aitm")
DAEMON = BIN / ("aitm-daemon.exe" if os.name == "nt" else "aitm-daemon")


def exercise(home):
    codex_home = Path(home) / "codex-home"
    (codex_home / "sessions").mkdir(parents=True, exist_ok=True)
    gemini_home = Path(home) / "gemini-home"
    (gemini_home / "antigravity-cli").mkdir(parents=True, exist_ok=True)
    orca_data = Path(home) / "orca-data"
    orca_data.mkdir(parents=True, exist_ok=True)
    env = {
        **os.environ,
        "HOME": home,
        "AITM_HOME": home,
        "AITM_AUTO_DISCOVERY": "0",
        "CODEX_HOME": str(codex_home),
        "GEMINI_CLI_HOME": str(gemini_home),
        "ORCA_DATA_DIR": str(orca_data),
    }

    def cli(*args, stdin=None, check=True):
        return subprocess.run([CLI, *args], env=env, input=stdin, capture_output=True,
                              timeout=10, check=check)

    def snap():
        return json.loads(cli("snapshot").stdout)["sessions"]

    def find(id):
        return next(s for s in snap() if s["id"] == id)

    def start():
        p = subprocess.Popen([DAEMON], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
        for _ in range(100):
            if p.poll() is not None:
                raise RuntimeError(p.stderr.read().decode())
            if cli("snapshot", check=False).returncode == 0:
                return p
            time.sleep(.05)
        p.kill()
        raise RuntimeError("startup timeout")

    def hook(name):
        cli("hook", stdin=json.dumps({"session_id": "test-cli", "hook_event_name": name,
                                      "prompt": "NEVER_PERSIST_TEST_TEXT"}).encode())

    def native(e):
        body = json.dumps(e).encode()
        out = cli("chrome-extension://" + "a" * 32 + "/", stdin=struct.pack("=I", len(body)) + body).stdout
        assert len(out) == 4 + struct.unpack("=I", out[:4])[0]
        return json.loads(out[4:])["ok"]

    offline = json.loads(cli("doctor", "--source", "Orca", "--json").stdout)
    assert {"offline", "missing"} <= {row["finding"] for row in offline["checks"]}
    assert not (Path(home) / "events.sqlite3").exists() and not (Path(home) / "ipc.key").exists()
    exercise_running_models(CLI, DAEMON, env)

    # These must fail with a usage error even before a collector is available.
    list_options = [("--tool", "Bash"), ("--status", "failed"), ("--limit", "100"),
                    ("--offset", "0"), ("--oldest",)]
    for option in list_options:
        for args in [("--stats", *option), (*option, "--stats")]:
            rejected = cli("tool-calls", *args, "--json", check=False)
            expected = f"--stats cannot be combined with list-only options: {option[0]}".encode()
            assert rejected.returncode != 0 and not rejected.stdout, rejected
            assert expected in rejected.stderr, rejected.stderr
    combined = cli("tool-calls", "--status", "failed", "--stats", "--tool", "Bash", check=False)
    assert combined.returncode != 0 and not combined.stdout, combined
    assert b"--stats cannot be combined with list-only options: --tool, --status" in combined.stderr

    daemon = start()
    try:
        exercise_command_sessions(CLI, env)
        exercise_model_breakdown(CLI, env)
        exercise_slow_outcomes(CLI, env)
        exercise_model_filter(CLI, env)
        exercise_outcome_pages(CLI, env)
        exercise_subscription_resets(CLI, env)
        e = dict(schema_version=1, event_id="ready", source_id="ChatGPT · fixture", session_id="test-web",
                 observer_id="tab", epoch=1, seq=1, observed_at=dt.datetime.now(dt.timezone.utc).isoformat(),
                 request_id="q", run_id="r", kind="response.ready", evidence="DOM",
                 payload={"result_id": "answer", "historical": False})
        assert native(e) and native(e)
        assert find("test-web")["results"] == {"answer": False}
        cli("ack", e["source_id"], "test-web", "answer")
        for name in ("SessionStart", "UserPromptSubmit", "PreToolUse", "PermissionRequest"):
            hook(name)
        assert list(find("test-cli")["runs"].values())[0]["phase"] == "Waiting"
        hook("PostToolUse")
        hook("Stop")
        hook("UserPromptSubmit")
        assert len(find("test-cli")["runs"]) == 2
        # Claude Code Stop directly from PreToolUse settles cleanly before SessionEnd.
        for name in ("SessionStart", "UserPromptSubmit", "PreToolUse", "Stop", "SessionEnd"):
            cli("hook", stdin=json.dumps({"session_id": "test-cli-tool-stop", "hook_event_name": name}).encode())
        tool_stop = find("test-cli-tool-stop")
        assert next(iter(tool_stop["runs"].values()))["phase"] == "Completed"
        assert not any(tool_stop["observers"].values())
        assert not any(m["phase"] == "Gap" for m in tool_stop["marks"])
        cli("ollama", "test-ollama", stdin=b'{"done":true,"eval_count":42,"eval_duration":1000000000,"total_duration":2000000000,"prompt_eval_count":91}\n')
        run = next(iter(find("test-ollama")["runs"].values()))
        assert run["rates"]["model"] == {"engine":42, "completed":21}
        assert run["context"] == 91 and run["limit"] is None
        cli("codex", stdin=b'{"type":"thread.started","thread_id":"test-codex"}\n{"type":"turn.started"}\n{"type":"turn.failed"}\n')
        assert next(iter(find("test-codex")["runs"].values()))["phase"] == "Failed"
        # A failed tool can be retried inside a successful turn. A terminal
        # provider failure may expose an allowlisted category, never raw text.
        def codex_turn(sid, events):
            rows = [{"type": "thread.started", "thread_id": sid}, {"type": "turn.started"}, *events]
            cli("codex", stdin="".join(json.dumps(row) + "\n" for row in rows).encode())
            return find(sid)

        item = dict(type="command_execution", id="failed-tool", command="false", exit_code=1, status="failed")
        retried = codex_turn("retry-turn", [{"type": "item.completed", "item": item},
                                           {"type": "turn.completed", "usage": {}}])
        assert next(iter(retried["runs"].values()))["phase"] == "Completed"
        assert all(m["phase"] != "Failed" for m in retried["marks"])
        failed = codex_turn("failed-turn", [{"type": "turn.failed", "error": {
            "code": "context_length_exceeded", "message": "PRIVATE_FAILURE_TEXT"}}])
        assert failed["marks"][-1]["phase"] == "Failed"
        assert failed["marks"][-1]["evidence"] == "context_length_exceeded"
        assert "PRIVATE_FAILURE_TEXT" not in json.dumps(failed)
        cli("ack-issue", "Codex", "test-codex")
        acked_codex = find("test-codex")
        assert acked_codex["acknowledged_issue"]["kind"] == "failed"
        assert any(m["phase"] == "Failed" for m in acked_codex["marks"])
        # Verify Request::Rescan triggers immediate Codex rollout recovery across IPC.
        codex_id = "01a2228c-e6df-7c11-a505-d43547f5dae5"
        rollout = codex_home / "sessions" / "rollout.jsonl"
        now = dt.datetime.now(dt.timezone.utc)
        started = now - dt.timedelta(seconds=30)
        finished = now - dt.timedelta(seconds=5)
        with closing(sqlite3.connect(codex_home / "state_5.sqlite")) as cdb, cdb:
            cdb.execute(
                "CREATE TABLE threads (id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER)"
            )
            cdb.execute(
                "INSERT INTO threads VALUES (?, ?, '/project', NULL, NULL, NULL)",
                (codex_id, str(rollout)),
            )
        rollout.write_text(
            json.dumps({"timestamp": started.isoformat(), "type": "event_msg", "payload": {"type": "task_started"}})
            + "\n"
            + json.dumps({"timestamp": finished.isoformat(), "type": "event_msg", "payload": {"type": "task_complete"}})
            + "\n",
            encoding="utf-8",
        )
        for seq, kind, payload, observed_at in [
            (1, "agent.state", {"state": "working"}, started),
            (2, "observer.lost", None, started + dt.timedelta(seconds=5)),
        ]:
            ev = dict(
                schema_version=1,
                event_id=f"codex-rescan-{seq}",
                source_id="Codex",
                session_id=codex_id,
                observer_id="local-discovery",
                epoch=1,
                seq=seq,
                observed_at=observed_at.isoformat(),
                request_id="",
                run_id="",
                kind=kind,
                evidence="fixture",
            )
            if payload is not None:
                ev["payload"] = payload
            cli("replay", stdin=(json.dumps(ev) + "\n").encode())
        before_rescan = find(codex_id)
        assert before_rescan["agent_state"] == "working"
        assert not before_rescan["observers"]["local-discovery"]
        # Seed Antigravity summary & Orca domain DB recovery scenarios too.
        agy_id = "31bfba91-7355-4116-a543-c48daaf23d3f"
        with closing(sqlite3.connect(gemini_home / "antigravity-cli" / "conversation_summaries.db")) as adb, adb:
            adb.execute(
                "CREATE TABLE conversation_summaries (conversation_id TEXT PRIMARY KEY, status TEXT NOT NULL, killed NUMERIC NOT NULL DEFAULT 0, last_modified_time DATETIME NOT NULL)"
            )
            adb.execute(
                "INSERT INTO conversation_summaries VALUES (?, 'CASCADE_RUN_STATUS_IDLE', 0, ?)",
                (agy_id, finished.strftime("%Y-%m-%d %H:%M:%S.%f+00:00")),
            )
        orca_closed_id = "58d862c6-a94a-4b29-9ed7-102000d3b6a6"
        with closing(sqlite3.connect(orca_data / "agent-session-domain.db")) as odb, odb:
            odb.execute(
                "CREATE TABLE agent_session_records (session_id TEXT PRIMARY KEY, record_json TEXT NOT NULL)"
            )
            odb.execute(
                "INSERT INTO agent_session_records VALUES (?, ?)",
                (
                    orca_closed_id,
                    json.dumps({
                        "provider": "antigravity",
                        "lastTurn": {
                            "state": "settled",
                            "outcome": "success",
                            "at": int(finished.timestamp() * 1000),
                        },
                    }),
                ),
            )
        for base_seq, prefix, sid in [(1, "agy-rescan", agy_id), (3, "orca-rescan", orca_closed_id)]:
            for offset, kind, payload, observed_at in [
                (0, "agent.state", {"state": "working"}, started),
                (1, "observer.lost", None, started + dt.timedelta(seconds=5)),
            ]:
                seq = base_seq + offset
                ev = dict(
                    schema_version=1,
                    event_id=f"{prefix}-{seq}",
                    source_id="Antigravity",
                    session_id=sid,
                    observer_id="local-discovery",
                    epoch=1,
                    seq=seq,
                    observed_at=observed_at.isoformat(),
                    request_id="",
                    run_id="",
                    kind=kind,
                    evidence="fixture",
                )
                if payload is not None:
                    ev["payload"] = payload
                cli("replay", stdin=(json.dumps(ev) + "\n").encode())
        args = ("doctor", "--source", "Antigravity", "--session", agy_id, "--json")
        before_fix = find(agy_id)
        diagnosis = cli(*args)
        assert "fix" in json.loads(diagnosis.stdout)["actions"]
        assert agy_id.encode() not in diagnosis.stdout and find(agy_id) == before_fix
        fixed = json.loads(cli(*args, "--fix").stdout)
        assert fixed["repair"] == "restored_idle"
        assert {"gap_unknown", "session_idle"} <= {r["finding"] for r in fixed["checks"]}
        assert not find(agy_id).get("acknowledged_issue")
        assert find(codex_id)["agent_state"] == "working"  # scoped fix left the other issue alone
        assert cli(*args, "--fix", check=False).returncode == 2
        # Standalone Orca inventory uses the host ID directly. Its domain's
        # settled turn outranks a generic idle state.
        for seq, kind in enumerate(["agent.state", "observer.lost"], 1):
            event = dict(schema_version=1, event_id=f"direct-orca-{seq}", source_id="Orca",
                         session_id=orca_closed_id, observer_id="agent-list", epoch=1,
                         seq=seq, observed_at=(started+dt.timedelta(seconds=seq)).isoformat(),
                         evidence="direct fixture", kind=kind)
            if seq == 1:
                event["payload"] = {"state":"working"}
            cli("replay", stdin=(json.dumps(event)+"\n").encode())
        direct = json.loads(cli("doctor", "--source", "Orca", "--session", orca_closed_id,
                                "--fix", "--json").stdout)
        assert direct["repair"] == "confirmed_end", direct
        cli("rescan")
        after_rescan = find(codex_id)
        assert after_rescan["recovered_outcome"] == "completed"
        assert any(m["phase"] == "Gap" for m in after_rescan["marks"])
        assert any(m["phase"] == "Completed" for m in after_rescan["marks"])
        after_agy = find(agy_id)
        assert after_agy.get("recovered_outcome") is None and after_agy["agent_state"] == "done"
        assert any(m["phase"] == "Gap" for m in after_agy["marks"])
        assert any(m["phase"] == "Inactive" for m in after_agy["marks"])
        after_orca = next(s for s in snap() if s["source"] == "Antigravity" and s["id"] == orca_closed_id)
        assert after_orca["recovered_outcome"] == "completed"
        assert any(m["phase"] == "Gap" for m in after_orca["marks"])
        assert any(m["phase"] == "Completed" for m in after_orca["marks"])
        clients = json.loads(cli("monitor-clients").stdout)
        assert set(clients) == set(json.loads((ROOT / "adapters/tokscale/clients.json").read_text()))
        assert len(set(clients.values())) == len(clients) == 64
        assert cli("replay", "--client", "invalid-client", stdin=b"", check=False).returncode != 0
        for client in clients:
            event = dict(schema_version=1, event_id=f"client-{client}", session_id=f"client-{client}",
                         observer_id="fixture", epoch=1, seq=1, observed_at=e["observed_at"],
                         request_id="job", run_id="job", kind="run.active", evidence="client signal")
            cli("replay", "--client", client, stdin=json.dumps(event).encode())
        monitored = {s["id"]: s for s in snap() if s["id"].startswith("client-")}
        for client, label in clients.items():
            session = monitored[f"client-{client}"]
            assert session["source"] == label and session["runs"]["job"]["phase"] == "Active"
        assert not native({**e, "schema_version":99})
        assert b"NEVER_PERSIST_TEST_TEXT" not in cli("snapshot").stdout
        with closing(sqlite3.connect(Path(home)/"events.sqlite3")) as db, db:
            assert all("NEVER_PERSIST_TEST_TEXT" not in row[0] for row in db.execute("select body from events"))
            assert all("NEVER_PERSIST_TEST_TEXT" not in row[0] for row in db.execute("select body from sessions"))
            db.execute("CREATE TRIGGER fail_write BEFORE UPDATE ON sessions BEGIN SELECT RAISE(ABORT,'disk fault'); END")
            db.execute("CREATE TRIGGER fail_insert BEFORE INSERT ON sessions BEGIN SELECT RAISE(ABORT,'disk fault'); END")
        for name in ("events.sqlite3", "events.sqlite3-wal"):
            path = Path(home) / name
            if path.is_file():
                assert b"NEVER_PERSIST_TEST_TEXT" not in path.read_bytes()
        retry = {**e, "event_id":"retry", "seq":2, "kind":"observer.lost"}
        retry.pop("payload")
        assert not native(retry)
        with closing(sqlite3.connect(Path(home)/"events.sqlite3")) as db, db:
            assert db.execute("select count(*) from events where id='retry'").fetchone()[0] == 0
            db.execute("DROP TRIGGER fail_write")
            db.execute("DROP TRIGGER fail_insert")
        assert native(retry)
        daemon.terminate()
        daemon.wait(timeout=8)
        daemon=start()
        assert find("test-web")["results"] == {"answer": True}
        assert not any(find("test-cli")["observers"].values())
        assert find("test-codex")["acknowledged_issue"]["kind"] == "failed"
        cli("ack-issue", "Claude Code", "test-cli")
        acked_cli = find("test-cli")
        assert acked_cli["acknowledged_issue"]["kind"] == "observation_lost"
        assert any(m["phase"] == "Gap" for m in acked_cli["marks"])
        cli("undo-issue", "Claude Code", "test-cli")
        assert "acknowledged_issue" not in find("test-cli")
        cli("ack-all-issues")
        assert find("test-cli")["acknowledged_issue"]["kind"] == "observation_lost"
        assert find("test-codex")["acknowledged_issue"]["kind"] == "failed"
        cli("undo-issue", "Claude Code", "test-cli")
        assert "acknowledged_issue" not in find("test-cli")
        cli("undo", e["source_id"], "test-web", "answer")
        assert find("test-web")["results"] == {"answer": False}

        # Verify tool-call hooks (redaction + failure + duration), Codex stream/rollout, and CLI stats.
        fake_secret = "sk-" + "ant-" + "testfixture123456"
        for payload in [
            {
                "session_id": "test-tc-claude",
                "hook_event_name": "SessionStart",
            },
            {
                "session_id": "test-tc-claude",
                "hook_event_name": "UserPromptSubmit",
                "turn_id": "turn-tc-1",
            },
            {
                "session_id": "test-tc-claude",
                "hook_event_name": "PreToolUse",
                "turn_id": "turn-tc-1",
                "tool_use_id": "toolu_int_1",
                "tool_name": "Bash",
                "tool_input": {
                    "command": f'curl -H "Authorization: Bearer {fake_secret}" https://api.example.com'
                },
            },
            {
                "session_id": "test-tc-claude",
                "hook_event_name": "PermissionRequest",
                "turn_id": "turn-tc-1",
                "tool_use_id": "toolu_int_1",
                "tool_name": "Bash",
            },
            {
                "session_id": "test-tc-claude",
                "hook_event_name": "PostToolUseFailure",
                "turn_id": "turn-tc-1",
                "tool_use_id": "toolu_int_1",
                "tool_name": "Bash",
                "error": "Command failed with exit code 101",
            },
            {
                "session_id": "test-tc-claude",
                "hook_event_name": "Stop",
                "turn_id": "turn-tc-1",
            },
        ]:
            cli("hook", stdin=json.dumps(payload).encode())

        # Codex structured stream with command_execution + mcp_tool_call
        codex_stream = "\n".join([
            json.dumps({"type": "thread.started", "thread_id": "test-tc-codex-stream"}),
            json.dumps({"type": "item.started", "item": {"id": "cmd-1", "type": "command_execution", "command": "cargo test --workspace"}}),
            json.dumps({"type": "item.completed", "item": {"id": "cmd-1", "type": "command_execution", "exit_code": 0}}),
            json.dumps({"type": "item.started", "item": {"id": "mcp-1", "type": "mcp_tool_call", "server": "github", "tool": "list_issues"}}),
            json.dumps({"type": "item.completed", "item": {"id": "mcp-1", "type": "mcp_tool_call", "status": "completed"}}),
            json.dumps({"type": "turn.completed", "usage": {"input_tokens": 100, "output_tokens": 20}}),
        ]) + "\n"
        cli("codex", stdin=codex_stream.encode())

        # Append a function_call + output into the Codex rollout and verify `aitm rescan` indexes it.
        with rollout.open("a", encoding="utf-8") as rf:
            rf.write(
                json.dumps({
                    "timestamp": (started + dt.timedelta(seconds=2)).isoformat(),
                    "type": "response_item",
                    "payload": {
                        "type": "function_call",
                        "call_id": "rollout-call-1",
                        "name": "read_file",
                        "arguments": json.dumps({"path": "/project/src/main.rs"}),
                    },
                })
                + "\n"
                + json.dumps({
                    "timestamp": (started + dt.timedelta(seconds=3)).isoformat(),
                    "type": "response_item",
                    "payload": {
                        "type": "function_call_output",
                        "call_id": "rollout-call-1",
                        "output": "ok",
                    },
                })
                + "\n"
            )
            rf.write(json.dumps({
                "timestamp": (started + dt.timedelta(seconds=3, milliseconds=750)).isoformat(),
                "type": "response_item",
                "payload": {
                    "type": "custom_tool_call",
                    "call_id": "call_fixture_shell",
                    "name": "exec",
                    "input": 'text(await tools.exec_command({cmd:"git diff -- PRIVATE_FIXTURE_PATH",login:false,yield_time_ms:15000}))',
                },
            }) + "\n")
            rf.write(json.dumps({
                "timestamp": (started + dt.timedelta(seconds=5)).isoformat(),
                "type": "event_msg",
                "payload": {
                    "type": "item_completed",
                    "started_at_ms": int((started + dt.timedelta(seconds=4)).timestamp() * 1000),
                    "completed_at_ms": int((started + dt.timedelta(seconds=5)).timestamp() * 1000),
                    "item": {
                        "type": "CommandExecution",
                        "id": "exec-00000000-0000-4000-8000-000000000001",
                        "source": "unified_exec_startup",
                        "status": "completed",
                        "command": ["/bin/zsh", "-c", "git diff -- PRIVATE_FIXTURE_PATH"],
                        "aggregated_output": "PRIVATE_COMMAND_OUTPUT",
                        "exit_code": 0,
                    },
                },
            }) + "\n")
            rf.write(json.dumps({
                "timestamp": (started + dt.timedelta(seconds=5, milliseconds=25)).isoformat(),
                "type": "response_item",
                "payload": {
                    "type": "custom_tool_call_output",
                    "call_id": "call_fixture_shell",
                    "output": [
                        {"type": "input_text", "text": "Script completed\nWall time 1.2 seconds\nOutput:\n"},
                        {"type": "input_text", "text": json.dumps({
                            "chunk_id": "a1b2c3", "wall_time_seconds": 1.0,
                            "exit_code": 0, "output": "PRIVATE_COMMAND_OUTPUT",
                        })},
                    ],
                },
            }) + "\n")
        cli("rescan")

        tc_scope = ("--source", "Claude Code", "--session", "test-tc-claude",
                    "--since", "1h", "--search", "Bash", "--json")
        tc_list = json.loads(cli("tool-calls", *tc_scope, "--tool", "Bash", "--status", "failed",
                                 "--limit", "1", "--offset", "0", "--oldest").stdout)
        assert tc_list["total"] == 1
        rec = tc_list["items"][0]
        assert rec["tool_name"] == "Bash"
        assert rec["status"] == "failed"
        assert rec["error_summary"] == "Command failed with exit code 101"
        assert "[REDACTED]" in rec["target_summary"]
        assert fake_secret not in rec["target_summary"]
        assert rec["duration_ms"] is not None and rec["duration_ms"] >= 0

        # Ensure secret never hit SQLite anywhere
        raw_sqlite = (Path(home) / "events.sqlite3").read_bytes()
        assert fake_secret.encode() not in raw_sqlite

        with closing(sqlite3.connect(Path(home) / "events.sqlite3")) as db:
            command_rows = db.execute(
                "SELECT source, command_label, command_failed FROM tool_calls "
                "WHERE call_uid IN ('toolu_int_1', 'cmd-1', 'exec-00000000-0000-4000-8000-000000000001') "
                "ORDER BY source, call_uid"
            ).fetchall()
        assert command_rows == [
            ("Claude Code", "curl", 1), ("Codex", "cargo test", 0), ("Codex", "git diff", 0)
        ]

        # Verify stats & canonical grouping across Claude Code + Codex stream + Codex rollout
        tc_stats_raw = json.loads(cli("tool-calls", "--stats", "--json").stdout)
        assert tc_stats_raw["summary"]["total_calls"] >= 4
        assert tc_stats_raw["summary"]["failed_count"] >= 1
        assert tc_stats_raw["summary"]["avg_duration_ms"] is not None
        assert tc_stats_raw["summary"]["p95_duration_ms"] is not None

        tc_stats_canon = json.loads(cli("tool-calls", "--stats", "--canonical", "--json").stdout)
        shell_row = next(r for r in tc_stats_canon["by_tool"] if r["name"] == "shell")
        assert "Bash" in shell_row["raw_aliases"]
        assert "command_execution" in shell_row["raw_aliases"]

        tc_stats_filtered = json.loads(cli("tool-calls", *tc_scope, "--stats", "--canonical").stdout)
        assert tc_stats_filtered["summary"]["total_calls"] == 1
        assert tc_stats_filtered["summary"]["failed_count"] == 1
        assert [row["name"] for row in tc_stats_filtered["by_tool"]] == ["shell"]

        rollout_calls = json.loads(
            cli("tool-calls", "--source", "Codex", "--session", codex_id, "--json").stdout
        )
        assert rollout_calls["total"] == 2, [row["tool_name"] for row in rollout_calls["items"]]
        structured, read = rollout_calls["items"]
        assert structured["tool_name"] == "command_execution"
        assert structured["status"] == "completed"
        assert structured.get("target_summary") is None and structured["duration_ms"] == 1000
        assert read["tool_name"] == "read_file"
        assert read["target_summary"] == "src/main.rs" and read["duration_ms"] == 1000

        # Verify `aitm update --check --json` and dev-path guard offline against a local mock HTTP server.
        payload = json.dumps({
            "tag_name": "v9.9.9",
            "name": "AITM v9.9.9",
            "body": "## 변경 사항\n- 오프라인 통합 검증",
            "html_url": "https://github.com/bengHak/ai-taskmanager/releases/tag/v9.9.9",
            "draft": False,
            "prerelease": False,
            "assets": [],
        }).encode("utf-8")

        class ReleaseHandler(BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

            def log_message(self, format, *args):
                pass

        httpd = HTTPServer(("127.0.0.1", 0), ReleaseHandler)
        thread = threading.Thread(target=httpd.serve_forever, daemon=True)
        thread.start()
        try:
            mock_env = {
                **env,
                "AITM_UPDATE_API_URL": f"http://127.0.0.1:{httpd.server_port}/releases/latest",
                "AITM_UPDATE_APPLICATIONS_DIR": "",
            }
            upd_check = subprocess.run([CLI, "update", "--check", "--json"], env=mock_env,
                                       capture_output=True, timeout=10, check=True)
            check_data = json.loads(upd_check.stdout)
            assert check_data["status"] == "update_available"
            assert check_data["latest_version"] == "9.9.9"
            assert check_data["install_target"]["reason"] == "development_build"
            assert "오프라인 통합 검증" in check_data["notes"]

            upd_apply = subprocess.run([CLI, "update", "--json"], env=mock_env,
                                       capture_output=True, timeout=10, check=True)
            apply_data = json.loads(upd_apply.stdout)
            assert apply_data["status"] == "manual_update_required"
            assert apply_data["applied"] is False
            assert apply_data["release_url"] == "https://github.com/bengHak/ai-taskmanager/releases/tag/v9.9.9"

            if sys.platform == "darwin":
                mock_apps = Path(home) / "MockApplications"
                apps_env = {**mock_env, "AITM_UPDATE_APPLICATIONS_DIR": str(mock_apps)}
                apps_check = subprocess.run([CLI, "update", "--check", "--json"], env=apps_env,
                                            capture_output=True, timeout=10, check=True)
                apps_data = json.loads(apps_check.stdout)
                assert apps_data["install_target"]["kind"] == "macos_applications_install"
                assert apps_data["install_target"]["path"] == str(mock_apps / "AITM.app")
        finally:
            httpd.shutdown()
            httpd.server_close()
        exercise_repair(cli, find, codex_home, Path(home), CLI, env)

        # The collector, Doctor and Explorer must use the original signal time.
        # These quiet event streams deliberately exceed the inventory lease.
        # Codex was just manually resumed above and rejects events before that boundary.
        confirmed = dt.datetime.now(dt.timezone.utc).replace(microsecond=0) - dt.timedelta(minutes=5)
        confirmed_ms = int(confirmed.timestamp() * 1000)
        def session_check(sid):
            report = json.loads(cli("doctor", "--source", "Ollama", "--session", sid, "--json").stdout)
            return {c["component"]: (c["finding"], c.get("at")) for c in report["checks"]}

        for sid in ("check-recovered", "check-still-lost"):
            for seq, kind in enumerate(("run.active", "observer.lost", "run.active"), 1):
                if sid == "check-still-lost" and seq == 3:
                    break
                when = confirmed - dt.timedelta(minutes=3-seq)
                event = dict(schema_version=1, event_id=f"{sid}-{seq}", source_id="Ollama",
                             observer_id=sid, session_id=sid, epoch=1, seq=seq, observed_at=when.isoformat(),
                             request_id="task", run_id="turn", kind=kind, evidence="fixture")
                cli("replay", stdin=(json.dumps(event)+"\n").encode())
                if seq == 2:
                    assert session_check(sid)["Session"] == ("disconnected", confirmed_ms - 60_000)
        for _ in range(2):
            recovered = session_check("check-recovered")
            assert recovered["Session"] == ("observing", confirmed_ms)
            assert recovered["History"] == ("gap_unknown", confirmed_ms - 60_000)
            assert session_check("check-still-lost")["Session"] == ("disconnected", confirmed_ms - 60_000)
    finally:
        daemon.terminate()
        daemon.wait(timeout=8)
    assert session_check("check-recovered")["Session"] == ("history_only", confirmed_ms)
    offline = cli("doctor", "--source", "Antigravity", "--session", agy_id, "--json")
    assert {"cached", "gap_unknown", "session_idle"} <= {row["finding"] for row in json.loads(offline.stdout)["checks"]}
    assert agy_id.encode() not in offline.stdout and str(home).encode() not in offline.stdout

    # Reopen a profile in the state left by older releases: both rows exist and
    # both the live and structured-history cursors are already at the indexed end.
    with closing(sqlite3.connect(Path(home) / "events.sqlite3")) as db, db:
        cursors = {path: (offset, watermark) for path, offset, watermark in db.execute(
            "SELECT artifact_path, byte_offset, watermark_int FROM tool_call_index_state "
            "WHERE source='Codex' AND session_id=?",
            (codex_id,),
        )}
        assert cursors[str(rollout)][0] == rollout.stat().st_size
        assert cursors[f"codex-command-history:{rollout}"][1] == -1
        db.execute("DELETE FROM tool_call_index_state WHERE source='Codex' AND session_id=? AND artifact_path=?",
                   (codex_id, f"codex-code-mode-repair:{rollout}"))
        db.execute(
            """INSERT INTO tool_calls(source,session_id,call_uid,provider_call_id,seq,
                   tool_name,canonical_name,category,status,started_at,ended_at,duration_ms,origin,updated_at)
               SELECT source,session_id,'call_fixture_shell','call_fixture_shell',2,
                   'exec','exec','other','completed',started_at-250,ended_at+25,duration_ms+275,origin,updated_at
               FROM tool_calls WHERE source='Codex' AND session_id=? AND tool_name='command_execution'""",
            (codex_id,),
        )

    def upgraded_calls():
        return json.loads(cli("tool-calls", "--source", "Codex", "--session", codex_id, "--json").stdout)["items"]

    hidden_rollout = rollout.with_suffix(".missing")
    rollout.rename(hidden_rollout)
    daemon = start()
    try:
        # Starting a new daemon alone cannot reconfirm work or advance its time.
        assert session_check("check-recovered")["Session"] == ("disconnected", confirmed_ms)
        assert find("check-recovered")["last_confirmed_at"] == confirmed_ms
        assert session_check("check-still-lost")["Session"] == ("disconnected", confirmed_ms - 60_000)
        print("Scoped Doctor matched a quiet recovery, a disconnected sibling, offline history and restart.")
        old_rows = upgraded_calls()
        assert {row["tool_name"] for row in old_rows} == {"exec", "command_execution", "read_file"}
        cli("rescan")
        assert upgraded_calls() == old_rows
        hidden_rollout.rename(rollout)
        cli("unobserve", "Codex")
        cli("rescan")
        assert upgraded_calls() == old_rows
        cli("observe", "Codex")
        cli("rescan")
        repaired = upgraded_calls()
        shell_count = sum(row["tool_name"] in {"exec", "command_execution"} for row in repaired)
        assert shell_count == 1, f"ordinary upgrade rescan left {shell_count} shell rows"
        assert repaired == [structured, read]
        stats = json.loads(cli("tool-calls", "--source", "Codex", "--session", codex_id,
                               "--stats", "--canonical", "--json").stdout)
        assert stats["summary"]["total_calls"] == 2
        assert stats["summary"]["avg_duration_ms"] == 1000
        shell = next(row for row in stats["by_tool"] if row["name"] == "shell")
        assert shell["call_count"] == 1 and shell["total_duration_ms"] == 1000
        cli("rescan")
        assert upgraded_calls() == repaired
        exercise_command_stats(CLI, env)
    finally:
        daemon.terminate()
        daemon.wait(timeout=8)


def exercise_legacy_v017_migration(home):
    """Verify opening a v0.1.7 events.sqlite3 preserves sessions and adds tool_calls tables."""
    db_path = Path(home) / "events.sqlite3"
    legacy_session = json.dumps({
        "source": "Codex",
        "id": "legacy-v017-sess",
        "discovered_name": "legacy-project · legacy-v",
        "runs": {},
        "results": {},
        "observers": {"local-discovery": False},
        "observed": {"local-discovery": 1700000000000},
        "speeds": [],
        "last": 1700000000000,
        "progress": 1700000000000,
        "marks": [],
        "since": 1700000000000,
    })
    with closing(sqlite3.connect(db_path)) as db, db:
        db.executescript(
            """
            CREATE TABLE events(cursor INTEGER PRIMARY KEY,id TEXT NOT NULL UNIQUE,source TEXT NOT NULL,observer TEXT NOT NULL,epoch INTEGER NOT NULL,seq INTEGER NOT NULL,body TEXT NOT NULL,UNIQUE(source,observer,epoch,seq));
            CREATE TABLE observation_settings(source TEXT PRIMARY KEY,enabled INTEGER NOT NULL,since INTEGER NOT NULL);
            CREATE TABLE inventory_watches(service TEXT PRIMARY KEY,source TEXT NOT NULL,observer TEXT NOT NULL,epoch INTEGER NOT NULL);
            CREATE TABLE discovery_aliases(source TEXT NOT NULL,host_id TEXT NOT NULL,native_id TEXT NOT NULL,PRIMARY KEY(source,host_id));
            CREATE TABLE services(name TEXT PRIMARY KEY, body TEXT NOT NULL);
            CREATE TABLE sessions(source TEXT,id TEXT,body TEXT NOT NULL,PRIMARY KEY(source,id));
            CREATE TABLE issue_acknowledgements(source TEXT NOT NULL,id TEXT NOT NULL,kind TEXT NOT NULL,mark_count INTEGER NOT NULL,at INTEGER NOT NULL,run_id TEXT NOT NULL,last_observed INTEGER NOT NULL,acknowledged_at INTEGER NOT NULL,PRIMARY KEY(source,id));
            CREATE TABLE session_revisions(revision INTEGER PRIMARY KEY AUTOINCREMENT,source TEXT NOT NULL,id TEXT NOT NULL,UNIQUE(source,id));
            """
        )
        db.execute("INSERT INTO sessions VALUES('Codex', 'legacy-v017-sess', ?)", (legacy_session,))

    env = {**os.environ, "AITM_HOME": str(home), "AITM_AUTO_DISCOVERY": "0"}
    daemon = subprocess.Popen([DAEMON], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    try:
        for _ in range(100):
            if daemon.poll() is not None:
                raise RuntimeError(daemon.stderr.read().decode())
            if subprocess.run([CLI, "snapshot"], env=env, capture_output=True).returncode == 0:
                break
            time.sleep(.05)
        snap = json.loads(subprocess.check_output([CLI, "snapshot"], env=env, text=True))
        assert any(s["id"] == "legacy-v017-sess" for s in snap["sessions"])
        stats = json.loads(subprocess.check_output([CLI, "tool-calls", "--stats", "--json"], env=env, text=True))
        assert stats["summary"]["total_calls"] == 0
        # Demo fixture populates realistic tool calls and leaves web sessions at 0.
        subprocess.run([CLI, "demo"], env=env, check=True, timeout=15)
        demo_stats = json.loads(subprocess.check_output([CLI, "tool-calls", "--stats", "--json"], env=env, text=True))
        assert demo_stats["summary"]["total_calls"] == 51
        assert demo_stats["summary"]["failed_count"] >= 2
        assert demo_stats["summary"]["waiting_count"] >= 1
        assert demo_stats["summary"]["running_count"] >= 1
        assert not any(row["source"].startswith("ChatGPT") for row in demo_stats["by_source"])
    finally:
        daemon.terminate()
        daemon.wait(timeout=8)


if __name__ == "__main__":
    if sys.platform == "darwin":
        with tempfile.TemporaryDirectory(prefix="aitm-capsule-") as build:
            test = Path(build) / "capsule-placement"
            subprocess.run([
                "xcrun", "clang", "-fobjc-arc", ROOT / "tests/capsule_placement.m",
                "-framework", "AppKit", "-framework", "ApplicationServices",
                "-framework", "CoreGraphics", "-framework", "QuartzCore", "-o", test,
            ], check=True)
            subprocess.run([test], check=True)
    with tempfile.TemporaryDirectory(prefix="aitm-test-") as home:
        data_dir=Path(home)
        if os.name!="nt":
            data_dir=data_dir/("long-workspace-path-"*6)
            data_dir.mkdir()
        exercise(str(data_dir))
    with tempfile.TemporaryDirectory(prefix="aitm-v017-migrate-") as home:
        exercise_legacy_v017_migration(home)
    exercise_scoped_and_global_fix(CLI, DAEMON)
    print("Passed: native bridge, CLI hooks, stream metrics, tool-calls, v0.1.7 migration, Doctor Fix, duplicate delivery, rollback, retry, restart and undo")
