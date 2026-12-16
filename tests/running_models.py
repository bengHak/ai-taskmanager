"""Check the same isolated running-model fixtures with debug and bundled binaries."""
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time


def exercise_running_models(cli, daemon, env):
    assert env["AITM_AUTO_DISCOVERY"] == "0"
    with tempfile.TemporaryDirectory(prefix="aitm-models-") as profile:
        env = dict(env, AITM_HOME=profile)

        def run(*args, check=True):
            result = subprocess.run([cli, *args], env=env, stdin=subprocess.DEVNULL,
                                    capture_output=True, check=check, timeout=15)
            if "--running-models" in args:
                assert b"PRIVATE" not in result.stdout + result.stderr
                assert b"\x1b" not in result.stdout + result.stderr
            return result

        def unavailable():
            for options in ((), ("--json",)):
                result = run("snapshot", "--running-models", *options, check=False)
                assert result.returncode and not result.stdout and b"unavailable" in result.stderr

        assert b"--running-models" in run("--help").stdout
        assert b"--running-models" in run("snapshot", "--help").stdout
        invalid = run("snapshot", "--running-models", "--PRIVATE", check=False)
        assert invalid.returncode and not invalid.stdout and b"Usage:" in invalid.stderr
        unavailable()
        with subprocess.Popen([daemon], env=env, stdin=subprocess.DEVNULL) as collector:
            try:
                deadline = time.monotonic() + 15
                while run("snapshot", check=False).returncode:
                    assert collector.poll() is None and time.monotonic() < deadline, "collector startup"
                    time.sleep(.05)
                with closing(sqlite3.connect(Path(profile) / "events.sqlite3")) as db:
                    check_snapshots(run, db)
                    # A malformed stored projection must not become a successful zero.
                    with db:
                        db.execute("INSERT INTO sessions VALUES ('Codex','bad','{}')")
                    unavailable()
            finally:
                collector.terminate()
                collector.wait(timeout=10)
    print("Running-model controls passed: provider/model grouping, concurrent runs, missing model, "
          "observer freshness, paused and non-running states, private data, offline and error handling, "
          "and full snapshot compatibility.", flush=True)


def check_snapshots(run, db):
    now = int(time.time() * 1000)

    def session(source, name, model, *phases, **fields):
        runs = {f"PRIVATE_RUN_{i}": dict(request="PRIVATE_REQUEST", phase=phase, at=now - len(phases) + i,
                                         calls={}, samples=[], rates={}) for i, phase in enumerate(phases)}
        data = dict(source=source, id=f"PRIVATE_{name}", title="PRIVATE_PROMPT", runs=runs, results={},
                    local=dict(model=model, project="/PRIVATE_PATH", branch="PRIVATE_BRANCH"),
                    observers={"local-discovery": True}, observed={"local-discovery": now},
                    last=now, progress=now, since=now, marks=[])
        data.update(fields)
        return data

    def save(*rows):
        with db:
            db.executemany("INSERT OR REPLACE INTO sessions VALUES (?,?,?)",
                           [(s["source"], s["id"], json.dumps(s)) for s in rows])

    def expect(*rows):
        total = sum(count for _, _, count in rows)
        groups = [dict(provider=p, model=m, sessions=n) for p, m, n in rows]
        data = json.loads(run("snapshot", "--running-models", "--json").stdout)
        assert data == dict(scope="now", running_sessions=total, groups=groups), data
        lines = run("snapshot", "--running-models").stdout.decode().splitlines()
        expected = [f"Running sessions now: {total}"]
        for provider, model, count in rows:
            label = json.dumps(model) if model is not None else "unreported"
            expected.append(f"  {count}  {provider}  model={label}")
        assert lines == expected, lines

    expect()
    codex = session("Codex", "shared", "alpha", "Generating")
    claude = session("Claude Code", "shared", "beta", "Tool")
    save(codex, claude, session("Codex", "done", "PRIVATE_OLD", "Completed"),
         session("Codex", "unknown", "PRIVATE_UNKNOWN", agent_state="unknown"))
    expect(("Claude Code", "beta", 1), ("Codex", "alpha", 1))
    codex["local"]["model"] = "alpha-next"
    save(codex)
    expect(("Claude Code", "beta", 1), ("Codex", "alpha-next", 1))
    claude["runs"]["PRIVATE_RUN_0"]["phase"] = "Completed"
    save(claude)
    expect(("Codex", "alpha-next", 1))
    codex["runs"]["PRIVATE_RUN_0"]["phase"] = "Completed"
    save(codex)
    expect()
    for args in ((), ("--json",)):
        full = json.loads(run("snapshot", *args).stdout)
        assert set(full) == {"sessions", "paused", "services", "resources", "processes", "memory", "cpu", "total"}
        assert len(full["sessions"]) == 4
        row, = (s for s in full["sessions"] if s["source"] == "Claude Code")
        assert row["id"] == claude["id"] and row["local"]["model"] == "beta"
        assert row["runs"]["PRIVATE_RUN_0"]["phase"] == "Completed"
    print("Running models (text and JSON): Codex alpha + Claude Code beta -> Codex alpha-next + "
          "Claude Code beta -> Codex alpha-next -> none (2 -> 2 -> 1 -> 0).", flush=True)

    run("unobserve", "Hermes")
    save(
        session("Codex", "first", " shared ", "Completed", "Generating", "Tool"),
        session("Codex", "second", "shared", "Submitted"),
        session("Claude Code", "first", "shared", "Active"),
        session("Codex", "absent", None, agent_state="working"),
        session("Codex", "blank", "   ", "Active"),
        session("Codex", "literal", "unreported", "Active"),
        session("ChatGPT · a1b2c3d4", "tab", None, "Generating", local=None),
        session("Codex", "waiting", "PRIVATE", "Generating", "Waiting"),
        session("Codex", "blocked", "PRIVATE", agent_state="blocked"),
        session("Codex", "idle", "PRIVATE", "Inactive"),
        session("Codex", "failed", "PRIVATE", "Failed"),
        session("Codex", "unread", "PRIVATE", "Generating", results={"PRIVATE": False}),
        session("Codex", "lost", "PRIVATE", "Active", observers={"local-discovery": False}),
        session("Codex", "missing", "PRIVATE", "Active", observers={}),
        session("Codex", "no-time", "PRIVATE", "Active", observed={}),
        session("Codex", "stale", "PRIVATE", "Active", observed={"local-discovery": now - 90000}),
        session("Gemini · 1234abcd", "web", "PRIVATE", "Active",
                observers={"tab": True}, observed={"tab": now - 90000}),
        session("Hermes", "paused", "PRIVATE", "Active"),
        session("Ollama", "unsafe", "/PRIVATE/path", "Active"),
        session("Ollama", "escape", "PRIVATE\x1b[2J\nmodel", "Active"),
        session("PRIVATE\x1b[2J", "source", "safe", "Active"),
        session("Claude Code", "quiet", "quiet", "Generating",
                observers={"hook-PRIVATE_quiet": True}, observed={"hook-PRIVATE_quiet": now - 90000}),
    )
    expect(("ChatGPT", None, 1), ("Claude Code", "quiet", 1), ("Claude Code", "shared", 1),
           ("Codex", None, 2), ("Codex", "shared", 2), ("Codex", "unreported", 1),
           ("Ollama", None, 2), ("Other", "safe", 1))
