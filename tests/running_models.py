"""Check running and waiting summaries with debug and bundled binaries."""
from contextlib import closing
from datetime import datetime, timezone
import hashlib
import json
from pathlib import Path
import re
import sqlite3
import subprocess
import sys
import tempfile
import time

REPORTS = ("--running-models", "--waiting-models", "--waiting-sessions", "--running-sessions",
           "--live-sessions", "--live-models")
SCOPE = ("--provider", "Codex", "--model", "fixture-mini")


def filetime_ms(ticks):
    # FILETIME is in 100 ns intervals since 1601. Floor just as Chrono does.
    return (ticks - 116_444_736_000_000_000) // 10_000


if sys.platform == "win32":
    import ctypes

    # Match Rust SystemTime. Python < 3.13 uses GetSystemTimeAsFileTime,
    # which can still show the previous tick after the CLI has exited.
    precise_time = ctypes.WinDLL("kernel32").GetSystemTimePreciseAsFileTime
    precise_time.argtypes = [ctypes.POINTER(ctypes.c_uint64)]
    precise_time.restype = None

    def snapshot_clock_ms():
        ticks = ctypes.c_uint64()
        precise_time(ctypes.byref(ticks))
        return filetime_ms(ticks.value)
else:
    def snapshot_clock_ms():
        return time.time_ns() // 1_000_000


def exercise_running_models(cli, daemon, env):
    # Both sides of the millisecond boundary in the Windows package regression.
    assert filetime_ms(134_428_625_488_459_999) == 1_798_388_948_845
    assert filetime_ms(134_428_625_488_460_000) == 1_798_388_948_846
    clock = "GetSystemTimePreciseAsFileTime" if sys.platform == "win32" else time.get_clock_info("time").implementation
    print(f"Snapshot clock: {clock}, Python default: {time.get_clock_info('time').implementation}", flush=True)
    assert env["AITM_AUTO_DISCOVERY"] == "0"
    with tempfile.TemporaryDirectory(prefix="aitm-models-") as profile:
        env = dict(env, AITM_HOME=profile)

        def run(*args, check=True, stdin=b""):
            result = subprocess.run([cli, *args], env=env, input=stdin,
                                    capture_output=True, check=check, timeout=15)
            if any(flag in args for flag in REPORTS):
                assert b"PRIVATE" not in result.stdout + result.stderr
                assert b"\x1b" not in result.stdout + result.stderr
            return result

        def unavailable():
            for report in [(flag,) for flag in REPORTS] + [
                ("--live-sessions", *SCOPE), ("--waiting-sessions", "--wait-age"),
                ("--waiting-sessions", *SCOPE, "--wait-reason", "approval", "--wait-age"),
                ("--waiting-models", *SCOPE, "--wait-reason", "approval", "--wait-age"),
                ("--waiting-models", "--min-wait-seconds", "300"),
                ("--waiting-sessions", "--wait-reason", "approval", "--min-wait-seconds", "300"),
                ("--waiting-sessions", "--unmeasured-wait-only"),
                ("--waiting-models", "--unmeasured-wait-only"),
                ("--live-models", "--min-wait-seconds", "300"),
            ]:
                for options in ((), ("--json",)):
                    result = run("snapshot", *report, *options, check=False)
                    assert result.returncode and not result.stdout and b"unavailable" in result.stderr

        for args in (("--help",), ("snapshot", "--help")):
            help_text = run(*args).stdout
            assert all(flag.encode() in help_text for flag in
                       (*REPORTS, "--provider", "--model", "--wait-age", "--wait-reason", "--min-wait-seconds",
                        "--unmeasured-wait-only"))
        only = "--unmeasured-wait-only"
        waiting_reports = ("--waiting-models", "--waiting-sessions")
        for report in [()] + [(flag,) for flag in REPORTS if flag not in waiting_reports]:
            invalid = run("snapshot", *report, only, "--json", check=False)
            assert invalid.returncode and not invalid.stdout and b"requires --waiting-sessions" in invalid.stderr
        for flag in waiting_reports:
            for flags in [(only, "--min-wait-seconds", "0"), ("--min-wait-seconds", "300", only), (only, only)]:
                invalid = run("snapshot", flag, *flags, check=False)
                assert invalid.returncode and not invalid.stdout and only.encode() in invalid.stderr
                if "--min-wait-seconds" in flags:
                    assert b"cannot be combined with --min-wait-seconds" in invalid.stderr
        minimum_reports = (*waiting_reports, "--live-models")
        for values in [(), ("",), ("PRIVATE",), ("--json",), ("-1",), ("+1",), ("0.5",),
                       ("9223372036854776",), ("1", "--min-wait-seconds", "2")]:
            for flag in minimum_reports:
                invalid = run("snapshot", flag, "--min-wait-seconds", *values, check=False)
                assert invalid.returncode and not invalid.stdout and b"--min-wait-seconds" in invalid.stderr
        for report in [()] + [(flag,) for flag in REPORTS if flag not in minimum_reports]:
            invalid = run("snapshot", *report, "--min-wait-seconds", "0", check=False)
            assert invalid.returncode and not invalid.stdout and b"requires --waiting-models" in invalid.stderr
        for flag in ("--provider", "--model"):
            for options in ((), ("",), ("  ",), ("--json",), ("-h",), ("PRIVATE", flag, "again")):
                invalid = run("snapshot", "--live-sessions", flag, *options, check=False)
                assert invalid.returncode and not invalid.stdout and b"Usage:" in invalid.stderr
            for report in [(), ("--running-sessions",), ("--running-models",), ("--live-models",)]:
                invalid = run("snapshot", *report, flag, "PRIVATE", check=False)
                assert invalid.returncode and not invalid.stdout and b"Usage:" in invalid.stderr
        for options in [(), ("",), ("--json",), ("PRIVATE",), ("Approval",), ("user_input",),
                        ("other",), ("unreported",), ("approval", "--wait-reason", "input")]:
            result = run("snapshot", "--waiting-sessions", "--wait-reason", *options, check=False)
            assert result.returncode and not result.stdout and b"--wait-reason" in result.stderr
        for report in [()] + [(flag,) for flag in REPORTS if flag not in ("--waiting-sessions", "--waiting-models")]:
            result = run("snapshot", *report, "--wait-reason", "input", "--json", check=False)
            assert result.returncode and not result.stdout and b"requires --waiting-sessions" in result.stderr
        for report in [(), ("--running-sessions",), ("--running-models",), ("--live-models",),
                       ("--waiting-models", "--wait-age"),
                       ("--live-sessions", "--wait-age"), ("--waiting-sessions", "--wait-age")]:
            invalid = run("snapshot", *report, "--wait-age", check=False)
            assert invalid.returncode and not invalid.stdout and b"Usage:" in invalid.stderr
        invalid_options = [(other,) for other in REPORTS] + [("--PRIVATE",), ("--json", "--json")]
        for flag in REPORTS:
            for options in invalid_options:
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
    print("Live sessions passed: one row per session, waiting first, normalized reasons, model changes, "
          "private references, inactive and paused exclusions, empty and unavailable collectors.", flush=True)
    print("Live models passed: same model across providers, model switches, overlapping runs, other and "
          "unreported waits, private labels, inactive and paused exclusions, empty and unavailable collectors.",
          flush=True)
    print("Running and waiting controls passed: provider/model grouping, concurrent runs, missing model, "
          "unknown and absent reasons, observer freshness, paused and idle states, private data, "
          "offline and error handling, incompatible flags and full snapshot compatibility.", flush=True)


def expect_waiting(run, *rows, expected_hashes=None):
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
    text = run("snapshot", "--waiting-models").stdout
    output = text.decode().splitlines()
    assert output == [f"Waiting sessions now: {total}  {labels(totals)}", *lines], output
    if expected_hashes:
        hashes = tuple(hashlib.sha256(raw).hexdigest() for raw in (text, data))
        assert hashes == expected_hashes, hashes
        print(f"Waiting models match published SHA-256: text={hashes[0]} json={hashes[1]}", flush=True)
    return json.loads(data)


def session_line(row):
    model = json.dumps(row["model"]) if row["model"] is not None else "unreported"
    label = f'session="{row["session_id"]}"' if "session_id" in row else f'ref={row["session_ref"]}'
    status = f'status={row["status"]}  ' if "status" in row else ""
    suffix = f'  reason={row["reason"]}' if "reason" in row else ""
    return f'  {status}{row["provider"]}  model={model}  {label}{suffix}'


def expect_sessions(run, *rows, running=False, options=()):
    state = "running" if running else "waiting"
    flag = f"--{state}-sessions"
    sessions = []
    for provider, model, identifier, *reasons in rows:
        row = dict(provider=provider, model=model)
        if running:
            assert not reasons
        else:
            row["reason"], = reasons
        if isinstance(identifier, tuple):
            pair = json.dumps(identifier, ensure_ascii=False, separators=(",", ":")).encode()
            row["session_ref"] = hashlib.sha256(pair).hexdigest()[:24]
        else:
            row["session_id"] = identifier
        sessions.append(row)
    sessions.sort(key=lambda s: (s["provider"], s["model"] or "", "session_ref" in s,
                                 s.get("session_id") or s.get("session_ref")))
    data = run("snapshot", flag, *options, "--json").stdout
    expected = {"scope": "now", f"{state}_sessions": len(rows), "sessions": sessions}
    assert json.loads(data) == expected, data
    assert run("snapshot", "--json", *options, flag).stdout == data
    lines = [f"{state.title()} sessions now: {len(rows)}"]
    lines.extend(map(session_line, sessions))
    output = run("snapshot", flag, *options).stdout.decode().splitlines()
    assert output == lines, output
    return sessions


def expect_live(run, waiting=(), running=(), *, options=()):
    # Both lists are independently built from fixture truth, never CLI output.
    sessions = [dict(row, status="waiting") for row in waiting]
    sessions.extend(dict(row, status="running") for row in running)
    reasons = dict.fromkeys(("approval", "input", "other", "unreported"), 0)
    for row in waiting:
        reasons[row["reason"]] += 1
    expected = dict(scope="now", running_sessions=len(running), waiting_sessions=len(waiting),
                    reasons=reasons, sessions=sessions)
    data = run("snapshot", "--live-sessions", *options, "--json").stdout
    assert json.loads(data) == expected, (options, data)
    assert run("snapshot", "--json", *options, "--live-sessions").stdout == data
    counts = " ".join(f"{key}={value}" for key, value in reasons.items())
    lines = [f"Live sessions now: {len(sessions)}  running={len(running)}  waiting={len(waiting)}  {counts}"]
    lines.extend(map(session_line, sessions))
    text = run("snapshot", "--live-sessions", *options).stdout
    assert text.decode().splitlines() == lines, (options, text)
    if not options:
        expect_live_models(run, expected, lines[0])
    return text, data


def expect_live_models(run, expected, header):
    # Derive group counts from the fixture's expected sessions, never a second CLI snapshot.
    groups = {}
    for row in expected["sessions"]:
        key = row["provider"], row["model"]
        group = groups.setdefault(key, dict(provider=key[0], model=key[1], running_sessions=0,
                                            waiting_sessions=0, reasons=dict.fromkeys(expected["reasons"], 0)))
        group[row["status"] + "_sessions"] += 1
        if "reason" in row:
            group["reasons"][row["reason"]] += 1
    ordered = sorted(groups.values(), key=lambda g: (g["provider"], g["model"] or ""))
    report = {k: v for k, v in expected.items() if k != "sessions"}
    report["groups"] = ordered
    data = run("snapshot", "--live-models", "--json").stdout
    assert json.loads(data) == report, (report, data)
    assert run("snapshot", "--json", "--live-models").stdout == data
    lines = [header]
    for group in ordered:
        model = json.dumps(group["model"]) if group["model"] is not None else "unreported"
        reasons = " ".join(f"{key}={value}" for key, value in group["reasons"].items())
        lines.append(f'  {group["provider"]}  model={model}  running={group["running_sessions"]}  '
                     f'waiting={group["waiting_sessions"]}  {reasons}')
    output = run("snapshot", "--live-models").stdout.decode().splitlines()
    assert output == lines, (lines, output)


def replay_event(run, provider, session_id, seq, kind, *, at_ms=None, **payload):
    if at_ms is None:
        observed = datetime.now(timezone.utc)
    else:
        seconds, millis = divmod(at_ms, 1000)
        observed = datetime.fromtimestamp(seconds, timezone.utc).replace(microsecond=millis * 1000)
    event = dict(schema_version=1, source_id=provider, session_id=session_id,
                 observer_id=f"PRIVATE_observer_{session_id}", epoch=1, seq=seq,
                 event_id=f"PRIVATE_{session_id}_{seq}", request_id="PRIVATE_request", run_id="PRIVATE_run",
                 observed_at=observed.isoformat(), evidence="PRIVATE_event", kind=kind)
    if payload:
        event["payload"] = payload
    run("replay", stdin=(json.dumps(event) + "\n").encode())


def check_same_model(run, expect_running):
    ids = ("sample-A", "sample-B")
    # Published aggregate bytes are identical across swaps with the same
    # (approval, input) counts. The input-only pair was captured from v0.1.116.
    hashes_by_count = {
        (1, 1): ("d949425f888198ae44b32b7fa7c76bbefaecb84095cbc9169aae550895a196ff",
                 "be20c39825a54dc18d055431a7c3b5e963e3b86103b4322c1946bcdb11a3ab51"),
        (1, 0): ("2309ac789da266deb0dfb1e293316e19b8376ed87ed16c6bd7561f584b0345a5",
                 "3197c2f51ae0cd0c53a2e0012d50fccf924cba916eaafb11ffbd316bc8564de3"),
        (0, 1): ("2ca717ca7c69803aade0fdeaf2b2c25edf70ce57a2e75cfae8678868e6baa047",
                 "3777bc051a8ee8ed9018ba87aac3984f474775aed5f554ce457ead1b2ef8e470"),
        (0, 0): ("057e04ac69942e8b91de01a55a0d2b7ec87ef2cc48de7150d9f51d08550ff0de",
                 "8df837bbc7bb31a97de6ae87f860053d25c739075ac5d0ac4f80db7e7416e85a"),
    }
    stages = [("approval", "input"), ("input", "approval"), (None, "approval"),
              ("approval", None), ("input", None), (None, None)]
    for seq, reasons in enumerate(stages, 1):
        expected = dict(zip(ids, reasons, strict=True))
        for sid, reason in expected.items():
            if reason:
                replay_event(run, "Codex", sid, seq, "input.required", reason=reason)
            else:
                replay_event(run, "Codex", sid, seq, "run.active")
        full = json.loads(run("snapshot").stdout)["sessions"]
        observed = {}
        for session in full:
            assert session["source"] == "Codex" and session["local"]["model"] == "fixture-mini"
            current, = session["runs"].values()
            observed[session["id"]] = (current["phase"], current.get("waiting_reason"))
        assert observed == {sid: ("Waiting" if r else "Active", r) for sid, r in expected.items()}, observed
        rows = [("Codex", "fixture-mini", sid, r) for sid, r in expected.items() if r]
        waiting_rows = expect_sessions(run, *rows)
        running_rows = expect_sessions(run, *(("Codex", "fixture-mini", sid)
                                              for sid, r in expected.items() if not r), running=True)
        expect_live(run, waiting_rows, running_rows)
        expect_live(run, waiting_rows, running_rows, options=SCOPE)
        counts = reasons.count("approval"), reasons.count("input")
        waiting = [("Codex", "fixture-mini", *counts, 0, 0)]
        report = expect_waiting(run, *(waiting if rows else []), expected_hashes=hashes_by_count[counts])
        assert report["waiting_sessions"] == len(rows)
        active = reasons.count(None)
        expect_running(*([("Codex", "fixture-mini", active)] if active else []))
        print(f"Live sessions: Codex fixture-mini (text, JSON, counts and full snapshot): "
              f"sample-A={reasons[0] or 'active'} sample-B={reasons[1] or 'active'} waiting={len(rows)}",
              flush=True)


def check_waiting_replay(run, expect_running):
    providers = ("Claude Code", "Codex", "OpenClaw")

    def emit(provider, seq, kind, **payload):
        replay_event(run, provider, f"PRIVATE_{provider}", seq, kind, **payload)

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
        expect_sessions(run, *((p, None, (p, f"PRIVATE_{p}"), r)
                               for p, (phase, r) in states.items() if phase == "Waiting"))
        active = expect_running(*sorted(running))
        expect_sessions(run, *((p, None, (p, f"PRIVATE_{p}"))
                               for p, (phase, _) in states.items() if phase == "Generating"), running=True)
        print(f"Replay {stage + 1} (text, JSON and full state): waiting={report['waiting_sessions']} "
              f"approval={report['reasons']['approval']} input={report['reasons']['input']} "
              f"running={active['running_sessions']}", flush=True)
    return [(p, f"PRIVATE_{p}") for p in providers]


def check_snapshots(run, db):
    now = snapshot_clock_ms()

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
    expect_sessions(run, running=True)
    expect_waiting(run)
    expect_sessions(run)
    expect_live(run)
    expect_live(run, options=SCOPE)
    # Swap the current models of four sessions without changing any global count.
    for active, pending in (("A", "B"), ("B", "A")):
        rows = [session("Codex", sid, active, "Generating", "Tool", id=sid)
                for sid in ("sample-0", "sample-1")]
        for sid, reason in (("sample-2", "approval"), ("sample-3", "user_input")):
            row = session("Codex", sid, pending, "Waiting", id=sid)
            row["runs"]["PRIVATE_RUN_0"]["waiting_reason"] = reason
            rows.append(row)
        save(*rows)
        running = [dict(provider="Codex", model=active, session_id=s["id"]) for s in rows[:2]]
        waits = [dict(provider="Codex", model=pending, session_id=s["id"], reason=r)
                 for s, r in zip(rows[2:], ("approval", "input"), strict=True)]
        expect_live(run, waits, running)
        print(f"Live models (text and JSON, running/approval/input): Codex {active}=2/0/0 "
              f"Codex {pending}=0/1/1 total=2/1/1", flush=True)
    with db:
        db.execute("DELETE FROM sessions")
    # Captured from the v0.1.99 package. All three older reports are identical
    # across this swap, even though the session to inspect changes.
    legacy = {
        "--running-models": ("7d393823e317da9a9ef788db462890a921123754e54b10908b835aab428df872",
                             "a83269e58a2c31277bb3c11859392dc68b803347bd1223d708ffb1c6c39aa1e5"),
        "--waiting-models": ("057e04ac69942e8b91de01a55a0d2b7ec87ef2cc48de7150d9f51d08550ff0de",
                             "8df837bbc7bb31a97de6ae87f860053d25c739075ac5d0ac4f80db7e7416e85a"),
        "--waiting-sessions": ("87f648c27ba67615e670226e20b25826a92353f5f9c91253c665814aa680b692",
                               "1c18169ac9f81f7c4dff75d7aa97e7a5d2197e6138d6006f26e9df50721c39af"),
    }
    for active, idle in (("sample-A", "sample-B"), ("sample-B", "sample-A")):
        save(session("Codex", active, "fixture-mini", "Generating", "Tool", id=active),
             session("Codex", idle, "fixture-mini", "Inactive", id=idle))
        full = json.loads(run("snapshot").stdout)["sessions"]
        actual = {s["id"]: sorted(r["phase"] for r in s["runs"].values()) for s in full}
        assert actual == {active: ["Generating", "Tool"], idle: ["Inactive"]}, actual
        expect(("Codex", "fixture-mini", 1))
        running = expect_sessions(run, ("Codex", "fixture-mini", active), running=True)
        expect_live(run, running=running)
        for flag, digests in legacy.items():
            for options, digest in zip(((), ("--json",)), digests, strict=True):
                assert hashlib.sha256(run("snapshot", flag, *options).stdout).hexdigest() == digest
        print(f"Running sessions (text, JSON and full snapshot): Codex fixture-mini, {active} once "
              f"across two runs, {idle} idle. Six v0.1.99 summary digests matched.", flush=True)

    save(*(session("Codex", sid, "fixture-mini", id=sid) for sid in ("sample-B", "sample-A")))
    check_same_model(run, expect)
    with db:
        db.execute("DELETE FROM sessions WHERE source='Codex' AND id IN ('sample-A', 'sample-B')")
    replayed = check_waiting_replay(run, expect)
    # Reset the three synthetic projections before the independent storage fixtures.
    with db:
        db.executemany("DELETE FROM sessions WHERE source=? AND id=?", replayed)
    codex = session("Codex", "shared", "alpha", "Generating")
    claude = session("Claude Code", "shared", "beta", "Tool")
    save(codex, claude, session("Codex", "done", "PRIVATE_OLD", "Completed"),
         session("Codex", "unknown", "PRIVATE_UNKNOWN", agent_state="unknown"))
    expect(("Claude Code", "beta", 1), ("Codex", "alpha", 1))
    expect_sessions(run, ("Claude Code", "beta", ("Claude Code", "PRIVATE_shared")),
                    ("Codex", "alpha", ("Codex", "PRIVATE_shared")), running=True)
    codex["local"]["model"] = "alpha-next"
    save(codex)
    expect(("Claude Code", "beta", 1), ("Codex", "alpha-next", 1))
    expect_sessions(run, ("Claude Code", "beta", ("Claude Code", "PRIVATE_shared")),
                    ("Codex", "alpha-next", ("Codex", "PRIVATE_shared")), running=True)
    claude["runs"]["PRIVATE_RUN_0"]["phase"] = "Completed"
    save(claude)
    expect(("Codex", "alpha-next", 1))
    codex["runs"]["PRIVATE_RUN_0"]["phase"] = "Completed"
    save(codex)
    expect()
    expect_sessions(run, running=True)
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
    now = snapshot_clock_ms()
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

    running = expect_sessions(
        run, ("ChatGPT", None, ("ChatGPT · a1b2c3d4", "PRIVATE_tab")),
        ("Claude Code", "quiet", ("Claude Code", "PRIVATE_quiet")),
        ("Claude Code", "shared", ("Claude Code", "PRIVATE_first")),
        ("Codex", None, ("Codex", "PRIVATE_absent")),
        ("Codex", None, ("Codex", "PRIVATE_blank")),
        ("Codex", "shared", ("Codex", "PRIVATE_first")),
        ("Codex", "shared", ("Codex", "PRIVATE_second")),
        ("Codex", "unreported", ("Codex", "PRIVATE_literal")),
        ("Ollama", None, ("Ollama", "PRIVATE_unsafe")),
        ("Ollama", None, ("Ollama", "PRIVATE_escape")),
        ("Other", "safe", ("PRIVATE\x1b[2J", "PRIVATE_source")), running=True)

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
        waiting("Codex", "ask", "shared", " approval ", id="ask"),
        waiting("Claude Code", "ask", "shared", "input", id="ask"),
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
    unchanged = [
        ("ChatGPT", None, ("ChatGPT · a1b2c3d4", "PRIVATE_await"), "input"),
        ("Claude Code", "quiet", ("Claude Code", "PRIVATE_quiet-wait"), "approval"),
        ("Claude Code", "shared", "ask", "input"),
        ("Codex", None, ("Codex", "PRIVATE_blocked"), "unreported"),
        ("Codex", None, ("Codex", "PRIVATE_empty"), "unreported"),
        ("Codex", "shared", "ask", "approval"),
        ("Codex", "shared", ("Codex", "PRIVATE_custom"), "other"),
        ("Codex", "shared", ("Codex", "PRIVATE_unknown-value"), "other"),
        ("Codex", "unreported", ("Codex", "PRIVATE_missing-reason"), "unreported"),
        ("Ollama", None, ("Ollama", "PRIVATE_unsafe-wait"), "approval"),
        ("Other", "safe", ("PRIVATE\x1b[2J", "PRIVATE_unsafe-source"), "input"),
    ]
    waits = expect_sessions(run, *unchanged, ("Codex", "shared", ("Codex", "PRIVATE_waiting"), "input"))
    expect_live(run, waits, running)
    shared = ("--model", "shared", "--provider", "Codex")
    # Only the current wait counts. Exclude the older concurrent approval,
    # other reasons and unrelated providers, preserving private references.
    expect_sessions(run, ("Codex", "shared", "ask", "approval"),
                    options=(*shared, "--wait-reason", "approval"))
    expect_sessions(run, ("Codex", "shared", ("Codex", "PRIVATE_waiting"), "input"),
                    options=(*shared, "--wait-reason", "input"))
    expect_sessions(run, options=("--provider", "Hermes", "--wait-reason", "input"))
    expect_sessions(run, ("Codex", "shared", "ask", "approval"),
                    options=("--provider", "Codex", "--wait-reason", "approval"))
    # The current input supersedes the same session's older approval.
    filtered = json.loads(run("snapshot", "--waiting-models", *shared, "--wait-reason", "approval",
                              "--wait-age", "--json").stdout)
    assert filtered["waiting_sessions"] == 1 and filtered["groups"][0]["wait_age"] == dict(
        oldest_wait_ms=None, measured=0, unknown=1, invalid=0), filtered
    shared_running = [r for r in running if r["provider"] == "Codex" and r["model"] == "shared"]
    shared_waits = [r for r in waits if r["provider"] == "Codex" and r["model"] == "shared"]
    expect_live(run, shared_waits, shared_running, options=shared)
    expect_live(run, [r for r in waits if r["model"] == "unreported"],
                [r for r in running if r["model"] == "unreported"], options=("--model", "unreported"))
    concurrent["local"]["model"] = "next"
    save(concurrent)
    expect_waiting(run, *fixed, ("Codex", "next", 0, 1, 0, 0), ("Codex", "shared", 1, 0, 2, 0), *tail)
    waits = expect_sessions(run, *unchanged, ("Codex", "next", ("Codex", "PRIVATE_waiting"), "input"))
    expect_live(run, waits, running)
    expect_live(run, [r for r in waits if r["provider"] == "Codex" and r["model"] == "shared"],
                shared_running, options=shared)
    expect_live(run, [r for r in waits if r["model"] == "next"], options=("--model", "next"))

    # Keep identical IDs in separate browser profiles distinct. Never shorten a
    # long ID into a misleading common prefix or print untrusted raw data.
    with db:
        db.execute("DELETE FROM sessions")
    now = snapshot_clock_ms()
    profiles = ["ChatGPT · a1b2c3d4", "ChatGPT · a1b2c3d5"]
    hidden = ["/PRIVATE/path", "echo PRIVATE", "sk-proj-PRIVATE-key", "PRIVATE\x1b[2J",
              "PRIVATE\u202e", "z" * 50 + "A", "z" * 50 + "B"]
    public = "0194d280-78f1-7068-93d9-deadbeef1234"
    save(*(waiting(p, "tab", None, "input", id="tab") for p in profiles),
         *(waiting("Codex", "hidden", None, "input", id=sid) for sid in hidden),
         waiting("Codex", "uuid", "provider/sk-proj-PRIVATE-model", "approval", id=public),
         waiting("Codex", "command", "$(echo PRIVATE)", "input", id="command"))
    waits = expect_sessions(
        run, *(("ChatGPT", None, (p, "tab"), "input") for p in profiles),
        *(("Codex", None, ("Codex", sid), "input") for sid in hidden),
        ("Codex", None, public, "approval"), ("Codex", None, "command", "input"))
    expect_live(run, waiting=waits)
    expect_live(run, [r for r in waits if r["provider"] == "ChatGPT"], options=("--provider", "ChatGPT"))
    expect_live(run, options=("--provider", profiles[0]))
    expect_live(run, options=("--model", "provider/sk-proj-PRIVATE-model"))
    hidden_groups = json.loads(run("snapshot", "--waiting-models", "--wait-age", "--json").stdout)
    assert [(g["provider"], g["model"], g["sessions"]) for g in hidden_groups["groups"]] == [
        ("ChatGPT", None, 2), ("Codex", None, len(hidden) + 2)]
    assert not json.loads(run("snapshot", "--waiting-models", "--model", "provider/sk-proj-PRIVATE-model",
                              "--json").stdout)["groups"]
    print("Waiting sessions passed: shared IDs across providers and browser profiles, concurrent waits, "
          "model changes, blocked agents, lost and expired leases, unsafe labels and stable references.", flush=True)

    save(*(session(p, "tab", None, "Active", id="tab") for p in profiles),
         *(session("Codex", "hidden", None, "Active", id=sid) for sid in hidden),
         session("Codex", "uuid", "provider/sk-proj-PRIVATE-model", "Active", id=public),
         session("Codex", "command", "$(echo PRIVATE)", "Active", id="command"),
         session("Claude Code", "command", None, "Active", id="command"))
    running = expect_sessions(
        run, *(("ChatGPT", None, (p, "tab")) for p in profiles),
        *(("Codex", None, ("Codex", sid)) for sid in hidden),
        ("Codex", None, public), ("Codex", None, "command"),
        ("Claude Code", None, "command"), running=True)
    expect_live(run, running=running)
    print("Running sessions passed: provider and model changes, unreported models, exclusions, "
          "shared browser IDs, private references and unsafe labels.", flush=True)

    with db:
        db.execute("DELETE FROM sessions")
    now = snapshot_clock_ms()
    save(session("Codex", "a", "fixture-mini", "Generating", "Tool", id="sample-A"),
         waiting("Codex", "b", "fixture-mini", "approval", id="sample-B"),
         waiting("Codex", "c", "fixture-mini-plus", "input", id="sample-C"),
         session("Claude Code", "a", "fixture-mini", "Active", id="sample-A"),
         session("Codex", "idle", "fixture-mini", "Inactive"),
         session("Codex", "ended", "fixture-mini", "Completed"),
         waiting("Codex", "lost", "fixture-mini", "input", observers={"local-discovery": False}))
    a = dict(provider="Codex", model="fixture-mini", session_id="sample-A")
    b = dict(a, session_id="sample-B", reason="approval")
    c = dict(a, session_id="sample-C", model="fixture-mini-plus", reason="input")
    other = dict(a, provider="Claude Code")
    # The unfiltered reports must match the published v0.1.117 CLI byte for byte.
    reports = expect_live(run, [b, c], [other, a])
    assert [hashlib.sha256(data).hexdigest() for data in reports] == [
        "c2d5134eb9af2c7dc2b52a5cb1b930df7a309db9e6ccda2f93d8f77e7a57ce59",
        "1be042002a435483f4ed82b579416bd9c571252339605e35f5ac85e7c5cfdd42",
    ]
    expect_live(run, [b], [a], options=SCOPE)
    expect_sessions(run, options=(*SCOPE, "--wait-reason", "input"))
    expect_sessions(run, ("Codex", "fixture-mini-plus", "sample-C", "input"),
                    options=("--wait-reason", "input"))
    expect_live(run, [b, c], [a], options=("--provider", "Codex"))
    expect_live(run, [b], [other, a], options=("--model", "fixture-mini"))
    expect_live(run, running=[other], options=("--provider", "Claude Code"))
    for flag, value in (("--provider", "Code"), ("--provider", "codex"),
                        ("--model", "fixture"), ("--model", "Fixture-mini")):
        expect_live(run, options=(flag, value))
    print("Live filters passed in text and JSON: v0.1.117 unfiltered digests matched, four rows narrowed "
          "to Codex fixture-mini sample-B waiting for approval and sample-A running. Verified exact names, "
          "state swaps, model changes, missing models, private references and exclusions.", flush=True)

    with db:
        db.execute("DELETE FROM sessions")
    now = snapshot_clock_ms()
    save(*(session("Codex", sid, "fixture-mini", id=sid, observers={}, observed={}, last=0, progress=0, since=0)
           for sid in ("sample-A", "sample-B")))
    check_wait_ages(run, save, now)
    save(session("Codex", "idle", "fixture-mini", "Inactive"),
         waiting("Hermes", "paused", "fixture-mini", "approval"),
         waiting("Codex", "stale", "fixture-mini", "input", observed={"local-discovery": now - 90_000}),
         waiting("Codex", "unknown", "fixture-mini", "input", id="unknown"),
         waiting("Codex", "future", "fixture-mini", "approval", id="future",
                 marks=[dict(run="PRIVATE_RUN_0", phase="Waiting", at=now + 600_000, call="", evidence="PRIVATE")]))
    report = json.loads(run("snapshot", "--live-sessions", "--wait-age", "--json").stdout)
    assert report["running_sessions"] == 0 and report["waiting_sessions"] == 2, report
    assert [(r["session_id"], r["wait_age_status"]) for r in report["sessions"]] == [
        ("unknown", "unknown"), ("future", "invalid")]
    assert all("wait_ms" not in r for r in report["sessions"])
    filtered = json.loads(run("snapshot", "--live-sessions", "--wait-age", "--model", "other", "--json").stdout)
    assert filtered["sessions"] == [] and filtered["waiting_sessions"] == filtered["running_sessions"] == 0
    lines = run("snapshot", "--waiting-sessions", "--wait-age").stdout.decode().splitlines()
    assert len(lines) == 3 and lines[1].endswith("wait=unknown") and lines[2].endswith("wait=invalid"), lines
    for row in report["sessions"]:
        args = ("--waiting-sessions", *SCOPE, "--wait-reason", row["reason"], "--wait-age")
        expected = {k: v for k, v in row.items() if k != "status"}
        assert json.loads(run("snapshot", *args, "--json").stdout) == dict(
            scope="now", waiting_sessions=1, sessions=[expected])
        assert run("snapshot", *args).stdout.decode().splitlines() == [
            "Waiting sessions now: 1", session_line(expected) + "  wait=" + row["wait_age_status"]]
    expect_sessions(run, options=("--model", "other", "--wait-reason", "input"))
    grouped = ("snapshot", "--waiting-models", "--wait-age")
    untimed = json.loads(run(*grouped, "--json").stdout)
    assert untimed["waiting_sessions"] == 2 and len(untimed["groups"]) == 1, untimed
    assert untimed["groups"][0]["wait_age"] == dict(oldest_wait_ms=None, measured=0, unknown=1, invalid=1)
    assert run(*grouped).stdout.rstrip().endswith(b"oldest=unavailable measured=0/2 unknown=1 invalid=1")
    # Even a zero minimum requires evidence. Neither of these waits is measured.
    args = ("snapshot", "--live-models", "--min-wait-seconds", "0")
    live = json.loads(run(*args, "--json").stdout)
    group, = live["groups"]
    assert live["running_sessions"] == 0 and live["waiting_sessions"] == 2
    assert group["wait_threshold"] == live["wait_threshold"] == dict(
        min_wait_ms=0, approval=dict(at_least=0, unknown=0, invalid=1),
        input=dict(at_least=0, unknown=1, invalid=0))
    lines = run(*args).stdout.decode().splitlines()
    assert len(lines) == 2 and all(line.endswith(
        "at least 0s: approval=0 (unknown=0 invalid=1) input=0 (unknown=1 invalid=0)") for line in lines)
    with db:
        db.execute("DELETE FROM sessions")
    now = snapshot_clock_ms()
    check_live_threshold(run, save, session, waiting, now)
    with db:
        db.execute("DELETE FROM sessions")
    check_model_ages(run, save, waiting, snapshot_clock_ms())
    check_minimum_wait(run, save, waiting, db)
    print("Wait ages passed: missing and future timestamps, paused, stale, idle and ended exclusions.", flush=True)


def check_live_threshold(run, save, session, waiting, now):
    args = ("snapshot", "--live-models", "--min-wait-seconds", "300")

    def threshold(approval, inputs):
        return dict(min_wait_ms=300_000, approval=dict(at_least=approval, unknown=0, invalid=0),
                    input=dict(at_least=inputs, unknown=0, invalid=0))

    def request(provider, model, reason, seconds):
        mark = dict(run="PRIVATE_RUN_0", phase="Waiting", at=now - seconds * 1000, call="", evidence="PRIVATE")
        return waiting(provider, model + reason, model, reason, marks=[mark])

    empty = json.loads(run(*args, "--json").stdout)
    assert not empty["groups"] and empty["wait_threshold"] == threshold(0, 0)
    save(*(session("Codex", model, model, "Generating", "Tool") for model in ("A", "B")),
         session("Codex", "done", "PRIVATE", "Completed"),
         session("Codex", "idle", "PRIVATE", "Inactive"),
         request("Hermes", "PRIVATE", "approval", 600),
         session("Codex", "unobserved", "PRIVATE", "Generating", observers={}))
    for ages, matches in [((600, 60), (1, 0)), ((60, 600), (0, 1))]:
        save(*(request("Codex", model, "approval", age) for model, age in zip("AB", ages, strict=True)))
        # v0.1.149 has identical live counts on both sides of this swap.
        for flags, digest in [((), "c02f60d8901d54c368ac9daea9fad1c96b93de9a728ae20d5e4ccd9dffc9ba66"),
                              (("--json",), "361fe3d7d63bb19d97bc85429732b6e74071c25042c1dd8a5fea87d73972b9df")]:
            raw = run("snapshot", "--live-models", *flags).stdout
            assert hashlib.sha256(raw).hexdigest() == digest
            result = run(*args, *flags).stdout
            if flags:
                expected = json.loads(raw)
                expected["wait_threshold"] = threshold(1, 0)
                for group, count in zip(expected["groups"], matches, strict=True):
                    group["wait_threshold"] = threshold(count, 0)
                assert json.loads(result) == expected, result
            else:
                assert result.decode().splitlines() == [
                    f"{line}  at least 300s: approval={count} input=0"
                    for line, count in zip(raw.decode().splitlines(), (1, *matches), strict=True)]
        print(f"Live models text and JSON: A/B running=1 each, approval=1 each, ages={ages}s, "
              f"approvals at least 300s={matches}, v0.1.149 default digests matched.", flush=True)

    row = request("Codex", "A", "user_input", 600)
    for model in ("A", "B"):
        row["local"]["model"] = model
        save(row, request("Claude Code", "A", "input", 60))
        report = json.loads(run(*args, "--json").stdout)
        assert report["wait_threshold"] == threshold(1, 1)
        assert report["running_sessions"] == 2 and report["waiting_sessions"] == 4
        assert [(g["provider"], g["model"], g["reasons"]["input"], g["wait_threshold"])
                for g in report["groups"]] == [
                    ("Claude Code", "A", 1, threshold(0, 0)),
                    ("Codex", "A", int(model == "A"), threshold(0, int(model == "A"))),
                    ("Codex", "B", int(model == "B"), threshold(1, int(model == "B")))]
        assert run(*args).stdout.decode().splitlines()[0].endswith("at least 300s: approval=1 input=1")
    print("Live model threshold passed for inputs, model changes, separate providers, unknown and invalid "
          "ages, overlapping runs, paused, idle, finished and unobserved sessions.", flush=True)


def check_wait_ages(run, save, now):
    # Give both sessions identical starts, metrics and heartbeats. Only the
    # input.required marks differ. Metrics overwrite both runs' activity clocks.
    a, b = "sample-A", "sample-B"

    def emit(sid, seq, age, kind, **payload):
        replay_event(run, "Codex", sid, 100 + seq, kind, at_ms=now - age, **payload)

    for sid, age in [(a, 90_000), (b, 900_000)]:
        emit(sid, 1, 3_600_000, "request.submitted")
        emit(sid, 2, age, "input.required", reason="approval")
        emit(sid, 3, 2_000, "metrics.received", tokens=1)
        emit(sid, 4, 1_000, "observer.heartbeat")
    rows = json.loads(run("snapshot").stdout)["sessions"]
    assert len(rows) == 2
    for row in rows:
        assert row["since"] == now - 3_600_000 and row["last"] == now - 1_000
        assert row["runs"]["PRIVATE_run"]["at"] == now - 2_000
        assert row["marks"][-1]["phase"] == "Waiting"
        assert row["marks"][-1]["at"] == now - {a: 90_000, b: 900_000}[row["id"]]

    def timed(args, expected):
        for options in [("--json",), ()]:
            before = snapshot_clock_ms()
            data = run("snapshot", "--wait-age", *args, *options).stdout
            after = snapshot_clock_ms()
            if options:
                report = json.loads(data)
                assert report["waiting_sessions"] == len(expected), report
                measured = [(r["session_id"], r["reason"], r["wait_ms"]) for r in report["sessions"]]
                assert all(r["wait_age_status"] == "measured" for r in report["sessions"]), report
            else:
                header, *lines = data.decode().splitlines()
                if "--waiting-sessions" in args:
                    assert header == f"Waiting sessions now: {len(expected)}", header
                matches = [re.fullmatch(r'.*session="([^"]+)"  reason=(\w+)  wait=(\d+)\.(\d{3})s', line)
                           for line in lines]
                assert all(matches), lines
                measured = [(m[1], m[2], int(m[3]) * 1000 + int(m[4])) for m in matches]
            assert [(sid, reason) for sid, reason, _ in measured] == [
                (sid, reason) for sid, (reason, _) in expected.items()], measured
            # Every duration must reconstruct the very same report instant.
            instant, = {now - expected[sid][1] + ms for sid, _, ms in measured}
            assert before <= instant <= after, (before, instant, after)
        print(f"Wait ages {args} text and JSON: waiting={len(measured)} {measured}, one report instant.", flush=True)

    for oldest, newest in [(b, a), (a, b)]:
        if oldest == a:
            for row in rows:
                row["marks"][-1]["at"] = now - (900_000 if row["id"] == oldest else 90_000)
            save(*rows)
        for args in [("--waiting-sessions",), ("--live-sessions", *SCOPE)]:
            timed(args, {oldest: ("approval", 900_000), newest: ("approval", 90_000)})
        # Original reports from the v0.1.128 ZIP were identical across this swap.
        assert [hashlib.sha256(run("snapshot", flag, *opt).stdout).hexdigest()
                for flag in ("--live-sessions", "--waiting-sessions") for opt in ((), ("--json",))] == [
            "7dee2db11b03bf23cfd032d71c2db08ab7b9125e271a4c9a28db25c4511609f8",
            "c2529593694382e11e4b6c3ecccd122f00b1a344c27d104edb6a5fda584db0af",
            "465b603bf820432b924a3fbe428c8e8c02a35cacd73617e108adba25ecd7650c",
            "2ea0bccb715f9da836d418a27e51c2822598a7bc3b338df8f906d9402cf0a601",
        ]

    # Hold request times fixed and swap only the reasons. The selected ID
    # must follow the reason, even when the other request is ten times older.
    for first_reason, second_reason in [("input", "approval"), ("approval", "input")]:
        expected = {a: (first_reason, 900_000), b: (second_reason, 90_000)}
        for row in rows:
            row["runs"]["PRIVATE_run"]["waiting_reason"] = expected[row["id"]][0]
        save(*rows)
        args = ("--waiting-sessions", *SCOPE)
        timed(args, expected)
        for sid, (reason, age) in expected.items():
            timed((*args, "--wait-reason", reason), {sid: (reason, age)})
            expect_sessions(run, ("Codex", "fixture-mini", sid, reason),
                            options=(*SCOPE, "--wait-reason", reason))

    emit(a, 5, 800, "generation.started")
    mixed = json.loads(run("snapshot", "--live-sessions", "--wait-age", "--json", *SCOPE).stdout)
    assert mixed["running_sessions"] == mixed["waiting_sessions"] == 1
    first, second = mixed["sessions"]
    assert first["session_id"] == b and first["wait_age_status"] == "measured"
    assert second == dict(session_id=a, provider="Codex", model="fixture-mini", status="running")
    emit(b, 5, 700, "run.ended", outcome="completed")
    emit(a, 6, 500, "input.required", reason="user_input")
    timed(("--waiting-sessions",), {a: ("input", 500)})
    timed(("--waiting-sessions", "--wait-reason", "input", *SCOPE), {a: ("input", 500)})
    expect_sessions(run, options=(*SCOPE, "--wait-reason", "approval"))
    emit(a, 7, 250, "input.required", reason="user_input")
    timed(("--live-sessions", *SCOPE), {a: ("input", 250)})
    emit(a, 8, 0, "run.ended", outcome="completed")
    assert not json.loads(run("snapshot", "--waiting-sessions", "--wait-age", "--json").stdout)["sessions"]
    assert not json.loads(run("snapshot", "--waiting-models", "--wait-age", "--json").stdout)["groups"]
    print("Wait age swap, v0.1.128 compatibility, resolution, reopening and renewed input passed.", flush=True)


def check_model_ages(run, save, waiting, now):
    # Both providers have identical starts, activity and counts. Change only
    # the request marks, keeping an even older user_input in each group.
    labels = [("Claude Code", "alpha"), ("Codex", "beta")]
    args = ("snapshot", "--waiting-models")
    approvals = ("--wait-reason", "approval")

    def timed(reason, expected, *scope):
        options = ("--wait-reason", reason) if reason else ()
        counts = {"approval": (4, 0, 2, 1, 1), "input": (0, 1, 1, 0, 0),
                  None: (4, 1, 3, 1, 1)}
        approval, inputs, measured, unknown, invalid = counts[reason]
        size = approval + inputs
        total = size * len(expected)

        def reasons(n):
            return dict(approval=n * approval, input=n * inputs, other=0, unreported=0)

        def text_counts(n):
            return " ".join(f"{k}={v}" for k, v in reasons(n).items())

        for flags in [("--json",), ()]:
            before = snapshot_clock_ms()
            data = run(*args, *scope, "--wait-age", *options, *flags).stdout
            after = snapshot_clock_ms()
            if flags:
                report = json.loads(data)
                observed = [g["wait_age"]["oldest_wait_ms"] for g in report["groups"]]
                groups = [dict(provider=p, model=m, sessions=size, reasons=reasons(1),
                               wait_age=dict(oldest_wait_ms=ms, measured=measured, unknown=unknown, invalid=invalid))
                          for ((p, m), _), ms in zip(expected, observed, strict=True)]
                assert report == dict(scope="now", waiting_sessions=total,
                                      reasons=reasons(len(groups)), groups=groups), report
            else:
                header, *lines = data.decode().splitlines()
                assert header == f"Waiting sessions now: {total}  {text_counts(len(expected))}", header
                observed = []
                for ((provider, model), _), line in zip(expected, lines, strict=True):
                    prefix = f'  {size}  {provider}  model="{model}"  {text_counts(1)}  oldest='
                    suffix = f" measured={measured}/{size} unknown={unknown} invalid={invalid}"
                    match = re.fullmatch(re.escape(prefix) + r"(\d+)\.(\d{3})s" + re.escape(suffix), line)
                    assert match, line
                    observed.append(int(match[1]) * 1000 + int(match[2]))
            if expected:
                instant, = {now - age + ms for (_, age), ms in zip(expected, observed, strict=True)}
                assert before <= instant <= after, (before, instant, after)
        print(f"Grouped waits text and JSON: {reason or 'all'} {scope}, sessions={total}, "
              f"oldest_ms={list(zip([label for label, _ in expected], observed))}, "
              f"per group measured={measured}/{size} unknown={unknown} invalid={invalid}.", flush=True)

    for ages in [(90_000, 900_000), (900_000, 90_000)]:
        for (provider, model), age in zip(labels, ages, strict=True):
            for i, span in enumerate([age, 30_000, None, -600_000, 1_800_000]):
                marks = [] if span is None else [dict(run="PRIVATE_RUN_0", phase="Waiting",
                                                      at=now - span, call="", evidence="PRIVATE")]
                row = waiting(provider, str(i), model, "user_input" if i == 4 else "approval",
                              marks=marks, since=now - 3_600_000, last=now - 1_000, progress=now - 2_000,
                              observed={"local-discovery": now - 1_000})
                row["runs"]["PRIVATE_RUN_0"]["at"] = now - 2_000
                save(row)
        expect_waiting(run, *((p, m, 4, 1, 0, 0) for p, m in labels), expected_hashes=(
            "618f2828da17720cc974c89dea9a4a5830eafa4e162eef473b1a2535469b6bcd",
            "02ea881befc3259142771709330932e53fc0d2942dc38b5fd7ef1f0151e0c87c"))
        timed("approval", sorted(zip(labels, ages), key=lambda pair: -pair[1]))
    timed("input", [(label, 1_800_000) for label in labels])
    timed(None, [(label, 1_800_000) for label in labels])
    timed("approval", [(labels[1], 90_000)], "--provider", "Codex", "--model", "beta")
    timed("approval", [], "--provider", "Codex", "--model", "alpha")
    counts = json.loads(run(*args, *approvals, "--json").stdout)
    assert counts["waiting_sessions"] == 8 and all("wait_age" not in g for g in counts["groups"])
    # An untimed group sorts after both measured groups, even within a provider.
    save(waiting("Claude Code", "missing", "aardvark", "approval"))
    ranked = json.loads(run(*args, *approvals, "--wait-age", "--json").stdout)
    assert [(g["provider"], g["model"]) for g in ranked["groups"]] == [*labels, ("Claude Code", "aardvark")]
    assert ranked["groups"][-1]["wait_age"]["oldest_wait_ms"] is None
    print("Grouped wait swap passed with identical v0.1.136 counts and activity, one instant per report, "
          "input isolation, scope, ties, unavailable ages and private data checks.", flush=True)


def check_minimum_wait(run, save, waiting, db):
    args = ("snapshot", "--waiting-models", *SCOPE, "--min-wait-seconds")
    approvals = ("--wait-reason", "approval")

    def request(name, start, reason="approval", provider="Codex", model="fixture-mini"):
        marks = [] if start is None else [dict(run="PRIVATE_RUN_0", phase="Waiting",
                                               at=start, call="", evidence="PRIVATE")]
        row = waiting(provider, name, model, reason, id=name, marks=marks, observed={"local-discovery": now})
        row["runs"]["PRIVATE_RUN_0"]["at"] = now
        return row

    # Use a fresh clock for each process. Allow a wider margin on a slow
    # runner if CLI startup itself crosses the one-second fixture boundary.
    for expected in (2, 1):
        for margin in (1000, 30_000):
            now = snapshot_clock_ms()
            ages = [300_000 - margin, 300_000 if expected == 2 else 300_000 - 2 * margin, 301_000]
            save(*(request(str(i), now - age) for i, age in enumerate(ages)),
                 request("missing", None), request("invalid", 0), request("future", now + 600_000),
                 request("input", now - 900_000, "user_input"),
                 request("outside-model", now - 800_000, model="other"),
                 request("outside-provider", now - 700_000, provider="Claude Code"))
            before = snapshot_clock_ms()
            report = json.loads(run(*args, "300", *approvals, "--wait-age", "--json").stdout)
            after = snapshot_clock_ms()
            if after - now < margin:
                break
        assert after - now < margin, (now, before, after)
        oldest = report["wait_filter"]["before"]["oldest_wait_ms"]
        instant = now - max(ages) + oldest
        assert before <= instant <= after, (before, instant, after)
        reasons = dict(approval=expected, input=0, other=0, unreported=0)
        coverage = dict(oldest_wait_ms=oldest, measured=3, unknown=1, invalid=2)
        group = dict(provider="Codex", model="fixture-mini", sessions=expected, reasons=reasons,
                     wait_age=dict(oldest_wait_ms=oldest, measured=expected, unknown=0, invalid=0))
        assert report == dict(scope="now", waiting_sessions=expected, reasons=reasons, groups=[group],
                              wait_filter=dict(min_wait_ms=300_000, before=coverage)), report
        print(f"Minimum wait 300s (Codex fixture-mini approvals): seeded_ms={ages}, "
              f"actual_ms={[age + instant - now for age in ages]}, expected={expected}, "
              f"actual={report['waiting_sessions']}, unknown=1 invalid=2, older input excluded.", flush=True)

    lines = run(*args, "300", "--wait-reason", "input").stdout.decode().splitlines()
    assert lines[0] == "Waiting sessions now (at least 300s): 1  approval=0 input=1 other=0 unreported=0"
    assert lines[1].startswith("Before minimum wait: oldest=") and lines[1].endswith(
        " measured=1/1 unknown=0 invalid=0")
    assert lines[2:] == ['  1  Codex  model="fixture-mini"  approval=0 input=1 other=0 unreported=0']
    empty = json.loads(run(*args, "3600", *approvals, "--json").stdout)
    assert empty["waiting_sessions"] == 0 and not empty["groups"]
    assert empty["wait_filter"]["before"]["measured"] == 3
    assert json.loads(run(*args, "0", "--json").stdout)["waiting_sessions"] == 4

    sessions = ("snapshot", "--waiting-sessions", *SCOPE, "--min-wait-seconds")
    empty = json.loads(run(*sessions, "3600", *approvals, "--json").stdout)
    assert empty["waiting_sessions"] == 0 and empty["sessions"] == []
    assert empty["wait_filter"]["before"]["measured"] == 3
    measured = json.loads(run(*sessions, "0", "--wait-age", "--json").stdout)
    assert [row["session_id"] for row in measured["sessions"]] == ["input", "2", "0", "1"]
    assert measured["wait_filter"]["before"] == dict(
        oldest_wait_ms=measured["sessions"][0]["wait_ms"], measured=4, unknown=1, invalid=2)

    # Swap only the two approval ages. The model count stays at one and
    # v0.1.150's reason-only listing shows both IDs in the same order.
    with db:
        db.execute("DELETE FROM sessions")
    for oldest, newest in [("sample-B", "sample-A"), ("sample-A", "sample-B")]:
        for margin in (1000, 30_000):
            now = snapshot_clock_ms()
            idle = request("idle", now - 800_000)
            idle["runs"]["PRIVATE_RUN_0"]["phase"] = "Inactive"
            save(request(oldest, now - 301_000), request(newest, now - 300_000 + margin),
                 request("input", now - 900_000, "user_input"), idle)
            group = json.loads(run(*args, "300", *approvals, "--json").stdout)
            selected = ("snapshot", "--waiting-sessions", *approvals, "--min-wait-seconds", "300")
            lines = run(*selected).stdout.decode().splitlines()
            before = snapshot_clock_ms()
            report = json.loads(run(*selected, "--wait-age", "--json").stdout)
            after = snapshot_clock_ms()
            if after - now < margin:
                break
        assert after - now < margin, (now, before, after)
        assert group["waiting_sessions"] == group["groups"][0]["sessions"] == 1
        assert lines[0] == "Waiting sessions now (at least 300s): 1"
        assert lines[1].endswith(" measured=2/2 unknown=0 invalid=0")
        assert lines[2:] == [f'  Codex  model="fixture-mini"  session="{oldest}"  reason=approval']
        age = report["wait_filter"]["before"]["oldest_wait_ms"]
        assert before <= now - 301_000 + age <= after
        assert report == dict(scope="now", waiting_sessions=1, wait_filter=dict(min_wait_ms=300_000,
                              before=dict(oldest_wait_ms=age, measured=2, unknown=0, invalid=0)),
                              sessions=[dict(provider="Codex", model="fixture-mini", session_id=oldest,
                                             reason="approval", wait_ms=age, wait_age_status="measured")]), report
        for flags, digest in [((), "465b603bf820432b924a3fbe428c8e8c02a35cacd73617e108adba25ecd7650c"),
                              (("--json",), "2ea0bccb715f9da836d418a27e51c2822598a7bc3b338df8f906d9402cf0a601")]:
            raw = run("snapshot", "--waiting-sessions", *approvals, *flags).stdout
            assert hashlib.sha256(raw).hexdigest() == digest
        print(f"Waiting sessions text and JSON: approvals {newest}={300_000 - margin}ms, {oldest}=301000ms, "
              f"at least 300s: model count=1, only {oldest}. Older input and idle excluded, "
              "v0.1.150 defaults matched.", flush=True)

    with db:
        db.execute("DELETE FROM sessions")
    now = snapshot_clock_ms()
    check_unmeasured_models(run, save, request, now)
    with db:
        db.execute("DELETE FROM sessions")
    now = snapshot_clock_ms()
    check_unmeasured_waits(run, save, request, now)


def expect_unmeasured_model(run, model=None, *, approval=0, inputs=0, unknown=0, invalid=0, options=()):
    args = ("snapshot", "--waiting-models", "--unmeasured-wait-only", *options)
    count = approval + inputs
    reasons = dict(approval=approval, input=inputs, other=0, unreported=0)
    labels = " ".join(f"{k}={v}" for k, v in reasons.items())
    groups = []
    lines = [f"Waiting sessions now: {count}  {labels}"]
    if model:
        age = dict(oldest_wait_ms=None, measured=0, unknown=unknown, invalid=invalid)
        groups.append(dict(provider="Codex", model=model, sessions=count, reasons=reasons, wait_age=age))
        lines.append(f'  {count}  Codex  model="{model}"  {labels}  oldest=unavailable '
                     f'measured=0/{count} unknown={unknown} invalid={invalid}')
    report = json.loads(run(*args, "--json").stdout)
    assert report == dict(scope="now", waiting_sessions=count, reasons=reasons, groups=groups), report
    actual = run(*args).stdout.decode().splitlines()
    assert actual == lines, actual


def check_unmeasured_models(run, save, request, now):
    expect_unmeasured_model(run)
    for reason, start in [("approval", None), ("user_input", now + 600_000)]:
        for affected, timed in [("A", "B"), ("B", "A")]:
            save(request(affected, start, reason, model=affected),
                 request(timed, now - 60_000, reason, model=timed))
            if reason == "approval":
                expect_unmeasured_model(run, affected, approval=1, unknown=1)
            else:
                expect_unmeasured_model(run, affected, inputs=1, invalid=1)
            print(f"Unmeasured models text and JSON: {reason} only {affected}, {timed}=60s excluded.", flush=True)
    save(request("B", now, "user_input", model="B"))
    expect_unmeasured_model(run)


def check_unmeasured_waits(run, save, request, now):
    args = ("snapshot", "--waiting-sessions")
    approvals = ("--wait-reason", "approval")

    def expect(*rows, options=()):
        selected = (*args, "--unmeasured-wait-only", *options)
        expected = [dict(provider="Codex", model="fixture-mini", session_id=sid,
                         reason=reason, wait_age_status=status) for sid, reason, status in rows]
        report = json.loads(run(*selected, "--json").stdout)
        assert report == dict(scope="now", waiting_sessions=len(expected), sessions=expected), report
        lines = run(*selected).stdout.decode().splitlines()
        assert lines == [f"Waiting sessions now: {len(expected)}",
                         *(session_line(row) + "  wait=" + row["wait_age_status"] for row in expected)], lines

    expect()
    for missing, timed in [("A", "B"), ("B", "A")]:
        save(request(missing, None), request(timed, now - 60_000))
        # v0.1.153 lists both approvals regardless of which one lacks a start.
        for flags, digest in [((), "b93ebf503352502e646d440abf1bca483a11b599230e27460a93769d3251ef1d"),
                              (("--json",), "fc9fe6eb2e2a7dfd7149f02b72295292b8328e9f1925ecfda578920a304ca5b1")]:
            assert hashlib.sha256(run(*args, *approvals, *flags).stdout).hexdigest() == digest
        measured = json.loads(run(*args, *approvals, "--min-wait-seconds", "0", "--json").stdout)
        assert measured["wait_filter"]["before"]["unknown"] == 1
        assert [row["session_id"] for row in measured["sessions"]] == [timed]
        expect((missing, "approval", "unknown"), options=approvals)
        print(f"Unmeasured waits text and JSON: Codex fixture-mini approvals unknown=1, only {missing}, "
              f"{timed}=60s excluded, v0.1.153 defaults matched.", flush=True)

    stale = request("stale", None)
    stale["observed"]["local-discovery"] = now - 90_000
    inactive = []
    for phase in ("Inactive", "Completed", "Generating", "Discovered"):
        row = request(phase, None)
        row["runs"]["PRIVATE_RUN_0"]["phase"] = phase
        inactive.append(row)
    save(stale, *inactive, request("paused", None, provider="Hermes"),
         request("long", now - 900_000), request("missing-input", None, "user_input"),
         request("invalid-start", 0), request("future", now + 600_000, "input"))
    approval = ("B", "approval", "unknown"), ("invalid-start", "approval", "invalid")
    inputs = ("missing-input", "input", "unknown"), ("future", "input", "invalid")
    expect(approval[0], inputs[0], inputs[1], approval[1])
    expect_unmeasured_model(run, "fixture-mini", approval=2, inputs=2, unknown=2, invalid=2)
    save(request("other", None, "custom"), request("unreported", None, None))
    expect(approval[0], inputs[0], ("other", "other", "unknown"), ("unreported", "unreported", "unknown"),
           inputs[1], approval[1])
    save(request("other-model", None, model="other"), request("other-provider", None, provider="Claude Code"))
    expect_unmeasured_model(run, "fixture-mini", approval=2, unknown=1, invalid=1,
                            options=(*SCOPE, *approvals, "--wait-age"))
    expect_unmeasured_model(run, "fixture-mini", inputs=2, unknown=1, invalid=1,
                            options=("--wait-reason", "input", *SCOPE))
    expect_unmeasured_model(run, options=("--model", "absent"))
    print("Unmeasured models passed: mixed starts, provider/model/reason scope, inactive and stale "
          "exclusions, measured-only and empty groups.", flush=True)
    expect(*approval, options=(*SCOPE, *approvals, "--wait-age"))
    expect(*inputs, options=("--wait-age", "--wait-reason", "input", *SCOPE))
    expect(options=("--provider", "Codex", "--model", "absent"))
    print("Unmeasured waits passed: missing and invalid starts, input and approval, exact provider/model, "
          "long, inactive, ended, running, stale and paused exclusions, and empty results.", flush=True)
