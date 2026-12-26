"""Time CLI-to-daemon usage refreshes on isolated, reproducible local logs."""
import json
import os
from pathlib import Path
import statistics
import subprocess
import sys
import tempfile
import time

from usage_dashboard import EXE, logs


def bench(bins, count=100, size=500):
    with tempfile.TemporaryDirectory(prefix="usage-bench-") as root:
        home = Path(root) / "profile"
        conf = logs(home)
        (conf / "warp-cache/usage.json").unlink()
        for path in home.rglob("*.jsonl"):
            path.unlink()
        env = {k: os.environ[k] for k in ("PATH", "SystemRoot", "WINDIR") if k in os.environ}
        env.update(HOME=str(home), USERPROFILE=str(home), APPDATA=str(home / "AppData/Roaming"),
                   LOCALAPPDATA=str(home / "AppData/Local"), TZ="Asia/Seoul",
                   AITM_HOME=str(Path(root) / "data"), AITM_AUTO_DISCOVERY="0",
                   AITM_TOKSCALE="1", AITM_TOKSCALE_HOME=str(home), TOKSCALE_CONFIG_DIR=str(conf))
        cli = bins / ("aitm" + EXE)

        def stamp(i):
            return f"2026-12-10T{j//6:02}:{(j%6)*10 + i // 60:02}:{i % 60:02}Z"

        def event(i):
            return dict(type="event_msg", timestamp=stamp(i), payload=dict(type="token_count",
                        info=dict(last_token_usage=dict(input_tokens=100 + i%2, output_tokens=30 - i%2))))

        def write(path, rows, mode="w"):
            with path.open(mode, encoding="utf-8") as f:
                f.writelines(json.dumps(r) + "\n" for r in rows)

        for j in range(count):
            session = f"bench-{j}"
            codex = home / f".codex/sessions/{session}.jsonl"
            write(codex, [dict(type="turn_context", timestamp=stamp(0), payload=dict(model="gpt-5"))] +
                  [event(i) for i in range(size)])
            write(home / f".claude/projects/-private-synthetic-team-b-console/{session}.jsonl",
                  (dict(type="assistant", sessionId=session, uuid=f"uuid-{j}-{i}",
                        requestId=f"request-{j}-{i}", timestamp=stamp(i),
                        message=dict(role="assistant", id=f"msg-{j}-{i}", model="claude-sonnet-4-6",
                                     usage=dict(input_tokens=32, output_tokens=19), content=[]))
                   for i in range(size)))

        def run(*args):
            return subprocess.check_output([cli, *args], env=env, timeout=110, stderr=subprocess.PIPE)

        def read(added, refresh, restart=False):
            start = time.perf_counter()
            while True:
                data = json.loads(run("usage", "dashboard", "--query", '{"period":"All","group":"Agent"}',
                                      *(["--refresh", "--wait", "100"] if refresh else [])))
                if not restart or data["report"] is not None:
                    break
                assert time.perf_counter() - start < 100 and data["status"] == "scanning"
                time.sleep(.015)
            elapsed = (time.perf_counter() - start) * 1000
            report = data["report"]
            assert not data["local_fallback"] and (restart or data["status"] == "ready"), data
            assert {r["key"]["Agent"]: r["tokens"] for r in report["rows"]} == {
                "codex": (count*size + added)*130, "claude": count*size*51}, report
            assert report["summary"]["tokens"] == count*size*181 + added*130
            assert report["summary"]["messages"] == count*size*2 + added
            return round(elapsed, 1)

        def start():
            daemon = subprocess.Popen([bins / ("aitm-daemon" + EXE)], env=env, stderr=subprocess.DEVNULL)
            try:
                for _ in range(200):
                    try:
                        run("snapshot")
                        return daemon
                    except subprocess.CalledProcessError:
                        time.sleep(.025)
                raise AssertionError("collector did not start")
            except BaseException:
                daemon.terminate()
                daemon.wait()
                raise

        with start() as daemon:
            try:
                first = read(0, True)
                repeat = [read(0, False) for _ in range(5)]
                warm = read(0, True)
                write(codex, [event(i) for i in range(size, size + 10)], "a")
                append = read(10, True)
            finally:
                daemon.terminate()
        with start() as daemon:
            try:
                restart = read(10, False, restart=True)
                # Let the background scan finish outside the measured interval.
                deadline = time.monotonic() + 100
                while json.loads(run("usage", "dashboard", "--all"))["status"] == "scanning":
                    assert time.monotonic() < deadline
                    time.sleep(.1)
                print(dict(events=count*size*2, first=first, repeated=repeat, restart=restart,
                           median=statistics.median(repeat), unchanged=warm, append=append), flush=True)
            finally:
                daemon.terminate()


if __name__ == "__main__":
    bench(Path(sys.argv[1]).resolve())
