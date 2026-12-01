"""Exercise the actual CLI, daemon, native-messaging framing and a fresh SQLite database."""
import datetime as dt
from contextlib import closing
import json
import os
from pathlib import Path
import sqlite3
import struct
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/debug"
CLI = BIN / ("aitm.exe" if os.name == "nt" else "aitm")
DAEMON = BIN / ("aitm-daemon.exe" if os.name == "nt" else "aitm-daemon")


def exercise(home):
    env = {**os.environ, "AITM_HOME": home, "AITM_AUTO_DISCOVERY":"0"}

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

    daemon = start()
    try:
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
        cli("ollama", "test-ollama", stdin=b'{"done":true,"eval_count":42,"eval_duration":1000000000,"total_duration":2000000000,"prompt_eval_count":91}\n')
        run = next(iter(find("test-ollama")["runs"].values()))
        assert run["rates"]["model"] == {"engine":42, "completed":21}
        assert run["context"] == 91 and run["limit"] is None
        cli("codex", stdin=b'{"type":"thread.started","thread_id":"test-codex"}\n{"type":"turn.started"}\n{"type":"turn.failed"}\n')
        assert next(iter(find("test-codex")["runs"].values()))["phase"] == "Failed"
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
        with closing(sqlite3.connect(Path(home)/"events.sqlite3")) as db, db:
            assert all("NEVER_PERSIST_TEST_TEXT" not in row[0] for row in db.execute("select body from events"))
            db.execute("CREATE TRIGGER fail_write BEFORE UPDATE ON sessions BEGIN SELECT RAISE(ABORT,'disk fault'); END")
            db.execute("CREATE TRIGGER fail_insert BEFORE INSERT ON sessions BEGIN SELECT RAISE(ABORT,'disk fault'); END")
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
        cli("undo", e["source_id"], "test-web", "answer")
        assert find("test-web")["results"] == {"answer": False}
    finally:
        daemon.terminate()
        daemon.wait(timeout=8)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="aitm-test-") as home:
        data_dir=Path(home)
        if os.name!="nt":
            data_dir=data_dir/("long-workspace-path-"*6)
            data_dir.mkdir()
        exercise(str(data_dir))
    print("Passed: native bridge, CLI hooks, stream metrics, duplicate delivery, rollback, retry, restart and undo")
