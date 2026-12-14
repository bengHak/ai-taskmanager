"""Synthetic provider metadata and production stream input for Doctor tests."""
import datetime as dt
import json
from contextlib import closing
import sqlite3
import subprocess
import time
import uuid


def utc_now():
    return dt.datetime.now(dt.timezone.utc)


def stream_start(session):
    return json.dumps({"type": "thread.started", "thread_id": session}) + '\n{"type":"turn.started"}\n'


def rollout_event(path, kind, turn, when=None):
    with path.open("a", encoding="utf-8") as log:
        log.write(json.dumps({
            "type": "event_msg", "timestamp": (when or utc_now()).isoformat(),
            "payload": {"type": kind, "turn_id": turn},
        }) + "\n")


def start_rollout(home, session, when=None):
    when = when or utc_now()
    rollout = home / "sessions" / f"{session}.jsonl"
    rollout.parent.mkdir(parents=True, exist_ok=True)
    rollout.write_text(json.dumps({
        "type": "session_meta", "timestamp": when.isoformat(),
        "payload": {"id": session, "source": "exec", "timestamp": when.isoformat()},
    }) + "\n", encoding="utf-8")
    turn = str(uuid.uuid4())
    rollout_event(rollout, "task_started", turn, when)
    with closing(sqlite3.connect(home / "state_5.sqlite")) as db, db:
        db.execute("""
            CREATE TABLE IF NOT EXISTS threads
            (id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER)
        """)
        db.execute("INSERT INTO threads VALUES (?, ?, '/project', NULL, NULL, 0)", (session, str(rollout)))
    return rollout, turn


def exercise_repair(cli, find, home, data_dir, binary, env):
    def ingest_loss(session):
        result = cli("codex", stdin=stream_start(session).encode(), check=False)
        assert result.returncode == 1 and b"stream ended without a terminal event" in result.stderr

    def doctor(session, *args):
        output = cli("doctor", "--source", "Codex", "--session", session, "--json", *args, check=False)
        assert output.returncode in (0, 2), (
            f"Doctor {args} exited {output.returncode} "
            f"(stdout: {len(output.stdout)} bytes, stderr: {len(output.stderr)} bytes)"
        )
        assert session.encode() not in output.stdout
        return output.returncode, json.loads(output.stdout)

    def persisted():
        with closing(sqlite3.connect(data_dir / "events.sqlite3")) as db, db:
            return tuple(db.execute(f"SELECT * FROM {table} ORDER BY rowid").fetchall()
                         for table in ("events", "sessions", "observation_settings", "issue_acknowledgements"))

    def assert_unavailable(session, case):
        before = find(session)
        assert "fix" not in doctor(session)[1]["actions"], case
        rc, report = doctor(session, "--fix")
        assert rc == 2 and report["repair"] == "not_applicable" and find(session) == before, case

    cases = {}
    for case in ("same turn", "missing", "stale", "old start", "different turn",
                 "multiple turns", "multiple runs", "failed", "paused"):
        session = str(uuid.uuid4())
        cases[case] = session
        if case != "missing":
            age = {"stale": 1, "old start": 60}.get(case)
            when = utc_now() - dt.timedelta(seconds=age) if age else None
            rollout, turn = start_rollout(home, session, when)
        if case == "failed":
            cli("codex", stdin=(stream_start(session) + '{"type":"turn.failed"}\n').encode())
        else:
            ingest_loss(session)
        if case == "multiple runs":
            ingest_loss(session)
        if case != "missing":
            # Keep the source terminal timestamp strictly after the persisted gap.
            time.sleep(.025)
            rollout_event(rollout, "task_complete",
                          str(uuid.uuid4()) if case == "different turn" else turn,
                          when + dt.timedelta(milliseconds=10) if case == "stale" else None)
            if case == "multiple turns":
                later_turn = str(uuid.uuid4())
                rollout_event(rollout, "task_started", later_turn)
                time.sleep(.025)
                rollout_event(rollout, "task_complete", later_turn)
        if case in ("same turn", "paused"):
            continue
        assert_unavailable(session, case)

    active = str(uuid.uuid4())
    rollout, turn = start_rollout(home, active)
    with subprocess.Popen([binary, "codex"], env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as stream:
        try:
            stream.stdin.write(stream_start(active).encode())
            stream.stdin.flush()
            for _ in range(100):
                try:
                    observed = find(active)
                except StopIteration:
                    assert stream.poll() is None
                    time.sleep(.05)
                    continue
                assert any(observed["observers"].values())
                break
            else:
                raise AssertionError("The active stream did not reach the collector")
            rollout_event(rollout, "task_complete", turn)
            assert_unavailable(active, "active stream")
        finally:
            try:
                stream.communicate(timeout=8)
            except subprocess.TimeoutExpired:
                stream.kill()
                raise

    idle = str(uuid.uuid4())
    for seq, event in enumerate((
        {"kind": "agent.state", "payload": {"state": "done"}}, {"kind": "observer.lost"}
    ), 1):
        row = dict(schema_version=1, source_id="Codex", session_id=idle,
                   event_id=f"idle-control-{seq}", observer_id="local-discovery",
                   epoch=2, seq=seq, observed_at=utc_now().isoformat(), evidence="Idle fixture", **event)
        cli("replay", stdin=json.dumps(row).encode())
    assert_unavailable(idle, "ordinary idle")
    idle_checks = {r["finding"] for r in doctor(idle)[1]["checks"]}
    assert "session_idle" in idle_checks and "disconnected" not in idle_checks

    session = cases["same turn"]
    before = find(session)
    run_id, run = next(iter(before["runs"].items()))
    assert run["phase"] == "Generating" and [m["phase"] for m in before["marks"]] == ["Generating", "Gap"]
    db_before = persisted()
    rc, diagnosis = doctor(session)
    assert rc == 0 and "fix" in diagnosis["actions"]
    assert ("Provider record", "completed") in {(r["component"], r["finding"]) for r in diagnosis["checks"]}
    assert persisted() == db_before

    rc, rescanned = doctor(session, "--repair", "rescan")
    after_rescan = find(session)
    changed_fields = sorted(key for key in before.keys() | after_rescan.keys()
                            if key not in before or key not in after_rescan or before[key] != after_rescan[key])
    rescan_status = (f"Doctor rescan returned exit={rc}, repair={rescanned['repair']}, "
                     f"changed session fields={changed_fields}")
    assert rc == 2, rescan_status
    assert rescanned["repair"] == "no_change", rescan_status
    assert after_rescan == before, rescan_status
    other = {case: find(sid) for case, sid in cases.items() if sid != session}
    rc, fixed = doctor(session, "--fix")
    assert rc == 0 and fixed["repair"] == "confirmed_end", fixed
    assert "wait_for_event" not in fixed["guidance"]
    after = find(session)
    assert list(after["runs"]) == [run_id] and after["runs"][run_id]["phase"] == "Completed"
    assert after["observers"] == before["observers"] and after["results"] == before["results"]
    assert after["marks"][:-1] == before["marks"] and after["marks"][-1]["run"] == run_id
    assert after["marks"][-1]["phase"] == "Completed" and after["marks"][-1]["at"] > before["last"]
    assert all(find(cases[case]) == saved for case, saved in other.items())
    assert doctor(session, "--fix")[1]["repair"] == "not_applicable" and find(session) == after

    session = cases["paused"]
    cli("unobserve", "Codex")
    before = find(session)
    db_before = persisted()
    assert "fix" not in doctor(session)[1]["actions"]
    assert doctor(session, "--fix")[1]["repair"] == "not_applicable"
    assert "Codex" in json.loads(cli("snapshot").stdout)["paused"] and find(session) == before
    assert persisted() == db_before
    cli("observe", "Codex")
    assert doctor(session, "--fix")[1]["repair"] == "not_applicable"
    assert find(session)["runs"] == before["runs"]
    print("Passed Doctor Codex stream repair, read-only diagnosis, and missing, stale, different-turn, ambiguous, active, failed, paused and ordinary idle controls.")
