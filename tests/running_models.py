"""Check running and waiting summaries with debug and bundled binaries."""
from contextlib import closing
from datetime import datetime, timezone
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

        def run(*args, check=True, stdin=b""):
            result = subprocess.run([cli, *args], env=env, input=stdin,
                                    capture_output=True, check=check, timeout=15)
            if "--running-models" in args or "--waiting-models" in args:
                assert b"PRIVATE" not in result.stdout + result.stderr
                assert b"\x1b" not in result.stdout + result.stderr
            return result

        def unavailable():
            for flag in ("--running-models", "--waiting-models"):
                for options in ((), ("--json",)):
                    result = run("snapshot", flag, *options, check=False)
                    assert result.returncode and not result.stdout and b"unavailable" in result.stderr

        for args in (("--help",), ("snapshot", "--help")):
            help_text = run(*args).stdout
            assert b"--running-models" in help_text and b"--waiting-models" in help_text
        for flag, other in (("--running-models", "--waiting-models"), ("--waiting-models", "--running-models")):
            for options in ((other,), (flag,), ("--PRIVATE",), ("--json", "--json")):
                invalid = run("snapshot", flag, *options, check=False)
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
    print("Running and waiting controls passed: provider/model grouping, concurrent runs, missing model, "
          "unknown and absent reasons, observer freshness, paused and idle states, private data, "
          "offline and error handling, incompatible flags and full snapshot compatibility.", flush=True)


def expect_waiting(run, *rows):
    keys = ("approval", "input", "other", "unreported")
    totals = dict.fromkeys(keys, 0)
    groups = []

    def labels(reasons):
        return " ".join(f"{key}={count}" for key, count in reasons.items())

    lines = []
    for provider, model, *counts in rows:
        reasons = dict(zip(keys, counts, strict=True))
        for key, count in reasons.items():
            totals[key] += count
        groups.append(dict(provider=provider, model=model, sessions=sum(counts), reasons=reasons))
        name = json.dumps(model) if model is not None else "unreported"
        lines.append(f"  {sum(counts)}  {provider}  model={name}  {labels(reasons)}")
    total = sum(totals.values())
    expected = dict(scope="now", waiting_sessions=total, reasons=totals, groups=groups)
    data = run("snapshot", "--waiting-models", "--json").stdout
    assert json.loads(data) == expected, data
    assert run("snapshot", "--json", "--waiting-models").stdout == data
    output = run("snapshot", "--waiting-models").stdout.decode().splitlines()
    assert output == [f"Waiting sessions now: {total}  {labels(totals)}", *lines], output
    return json.loads(data)


def check_waiting_replay(run, expect_running):
    providers = ("Claude Code", "Codex", "OpenClaw")

    def emit(provider, seq, kind, **payload):
        event = dict(schema_version=1, source_id=provider, session_id=f"PRIVATE_{provider}",
                     observer_id=f"PRIVATE_observer_{provider}", epoch=1, seq=seq,
                     event_id=f"PRIVATE_{provider}_{seq}", request_id="PRIVATE_request", run_id="PRIVATE_run",
                     observed_at=datetime.now(timezone.utc).isoformat(), evidence="PRIVATE_event", kind=kind)
        if payload:
            event["payload"] = payload
        run("replay", stdin=(json.dumps(event) + "\n").encode())

    for provider in providers:
        emit(provider, 1, "request.submitted")
        emit(provider, 2, "generation.started")
    emit("Claude Code", 3, "input.required", reason="approval")
    emit("Codex", 3, "input.required", reason="input")
    for stage in range(3):
        if stage == 1:
            emit("Claude Code", 4, "generation.started")
        if stage == 2:
            emit("Codex", 4, "run.ended", outcome="completed")
        expected = {
            "Claude Code": ("Waiting", "approval") if stage == 0 else ("Generating", None),
            "Codex": ("Waiting", "input") if stage < 2 else ("Completed", None),
            "OpenClaw": ("Generating", None),
        }
        for options in ((), ("--json",)):
            sessions = json.loads(run("snapshot", *options).stdout)["sessions"]
            assert len(sessions) == 3
            states = {}
            for session in sessions:
                current, = session["runs"].values()
                states[session["source"]] = (current["phase"], current.get("waiting_reason"))
            assert states == expected, states
        waiting = [(p, None, int(r == "approval"), int(r == "input"), 0, 0)
                   for p, (phase, r) in states.items() if phase == "Waiting"]
        running = [(p, None, 1) for p, (phase, _) in states.items() if phase == "Generating"]
        report = expect_waiting(run, *sorted(waiting))
        active = expect_running(*sorted(running))
        print(f"Replay {stage + 1} (text, JSON and full state): waiting={report['waiting_sessions']} "
              f"approval={report['reasons']['approval']} input={report['reasons']['input']} "
              f"running={active['running_sessions']}", flush=True)
    return [(p, f"PRIVATE_{p}") for p in providers]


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
        return data

    expect()
    expect_waiting(run)
    replayed = check_waiting_replay(run, expect)
    # Reset the three synthetic projections before the independent storage fixtures.
    with db:
        db.executemany("DELETE FROM sessions WHERE source=? AND id=?", replayed)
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

    def waiting(source, name, model, reason, **fields):
        row = session(source, name, model, "Waiting", **fields)
        row["runs"]["PRIVATE_RUN_0"]["waiting_reason"] = reason
        return row

    # Waiting outranks a newer generating run and unread results. Among waits,
    # only the most recent one's reason counts. A blocked agent has no reason.
    concurrent = session("Codex", "waiting", " shared ", "Waiting", "Waiting", "Generating",
                         results={"PRIVATE": False})
    concurrent["runs"]["PRIVATE_RUN_0"]["waiting_reason"] = "approval"
    concurrent["runs"]["PRIVATE_RUN_1"]["waiting_reason"] = "user_input"
    blocked = session("Codex", "blocked", None, "Completed", agent_state="blocked", agent_state_at=now)
    blocked["runs"]["PRIVATE_RUN_0"]["waiting_reason"] = "approval"
    save(
        concurrent, blocked,
        waiting("Codex", "ask", "shared", " approval "),
        waiting("Claude Code", "ask", "shared", "input"),
        waiting("Codex", "custom", "shared", "PRIVATE approval requested\n\x1b[2J /PRIVATE/path"),
        waiting("Codex", "unknown-value", "shared", "confirm"),
        waiting("Codex", "empty", "   ", " "),
        session("Codex", "missing-reason", "unreported", "Waiting"),
        waiting("ChatGPT · a1b2c3d4", "await", None, "input", local=None),
        waiting("Ollama", "unsafe-wait", "/PRIVATE/path", "approval"),
        waiting("PRIVATE\x1b[2J", "unsafe-source", "safe", "input"),
        session("Codex", "agent-idle", "PRIVATE", agent_state="waiting"),
        session("Codex", "future-state", "PRIVATE", agent_state="future_value"),
        waiting("Hermes", "paused-wait", "PRIVATE", "input"),
        waiting("Codex", "lost-wait", "PRIVATE", "approval", observers={"local-discovery": False}),
        waiting("Codex", "missing-time", "PRIVATE", "approval", observed={}),
        waiting("Codex", "expired", "PRIVATE", "input", observed={"local-discovery": now - 90000}),
        waiting("Codex", "future", "PRIVATE", "input", observed={"local-discovery": now + 90000}),
        waiting("Claude Code", "quiet-wait", "quiet", "approval",
                observers={"hook-PRIVATE": True}, observed={"hook-PRIVATE": now - 90000}),
    )
    fixed = [("ChatGPT", None, 0, 1, 0, 0), ("Claude Code", "quiet", 1, 0, 0, 0),
             ("Claude Code", "shared", 0, 1, 0, 0), ("Codex", None, 0, 0, 0, 2)]
    tail = [("Codex", "unreported", 0, 0, 0, 1), ("Ollama", None, 1, 0, 0, 0),
            ("Other", "safe", 0, 1, 0, 0)]
    expect_waiting(run, *fixed, ("Codex", "shared", 1, 1, 2, 0), *tail)
    concurrent["local"]["model"] = "next"
    save(concurrent)
    expect_waiting(run, *fixed, ("Codex", "next", 0, 1, 0, 0), ("Codex", "shared", 1, 0, 2, 0), *tail)
