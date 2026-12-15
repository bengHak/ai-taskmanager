"""Synthetic provider metadata and production stream input for Doctor tests."""
import datetime as dt
import json
from contextlib import closing
import os
from pathlib import Path
import shlex
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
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


def exercise_scoped_and_global_fix(cli_bin, daemon_bin):
    """Exercise global and source-scoped Doctor diagnosis and --fix in an isolated profile."""
    with tempfile.TemporaryDirectory(prefix="aitm-doctor-fix-") as root:
        root_path = Path(root)
        codex_home = root_path / "codex-home"
        (codex_home / "sessions").mkdir(parents=True)
        gemini_home = root_path / "gemini-home"
        agy_home = gemini_home / "antigravity-cli"
        agy_home.mkdir(parents=True)
        orca_data = root_path / "orca-data"
        orca_data.mkdir(parents=True)
        env = {
            **os.environ,
            "HOME": root,
            "AITM_HOME": root,
            "AITM_AUTO_DISCOVERY": "0",
            "CODEX_HOME": str(codex_home),
            "GEMINI_CLI_HOME": str(gemini_home),
            "ORCA_DATA_DIR": str(orca_data),
            "LOCALAPPDATA": root,
        }
        if os.name == "posix":
            # Keep the optional agent-list fallback inside this fixture.
            orca_cli = root_path / "orca"
            orca_cli.write_text(
                '#!/bin/sh\necho \'{"result":{"agents":[],"truncated":false}}\'\n',
                encoding="utf-8",
            )
            orca_cli.chmod(0o700)
            env["ORCA_CLI_COMMAND"] = str(orca_cli)

        def cli(*args, stdin=None, check=True):
            return subprocess.run(
                [cli_bin, *args],
                env=env,
                input=stdin,
                capture_output=True,
                timeout=15,
                check=check,
            )

        def snap():
            return json.loads(cli("snapshot").stdout)

        def find(session_id, source=None):
            return next(
                s
                for s in snap()["sessions"]
                if s["id"] == session_id and (source is None or s["source"] == source)
            )

        def run_doctor(*args, secret_ids=()):
            res = cli("doctor", *args, "--json", check=False)
            assert res.returncode in (0, 2), (
                f"doctor {args} exited {res.returncode}: stderr={res.stderr.decode(errors='replace')}"
            )
            assert root.encode() not in res.stdout, "leaked temp path in Doctor JSON"
            for sid in secret_ids:
                assert sid.encode() not in res.stdout, f"leaked session id {sid} in Doctor JSON"
            report = json.loads(res.stdout)
            for key in (
                "checked_at",
                "app_version",
                "app_build",
                "collector_version",
                "collector_build",
                "checks",
                "actions",
                "guidance",
            ):
                assert key in report, f"missing legacy key {key}"
            return res.returncode, report

        def replay_local_loss(source, session_id, observer="local-discovery", started=None, epoch=1):
            started = started or (utc_now() - dt.timedelta(seconds=30))
            for seq, (kind, payload, at) in enumerate(
                [
                    ("agent.state", {"state": "working"}, started),
                    ("observer.lost", None, started + dt.timedelta(seconds=3)),
                ],
                1,
            ):
                ev = dict(
                    schema_version=1,
                    event_id=f"{source}-{session_id}-{seq}",
                    source_id=source,
                    session_id=session_id,
                    observer_id=observer,
                    epoch=epoch,
                    seq=seq,
                    observed_at=at.isoformat(),
                    request_id="",
                    run_id="",
                    kind=kind,
                    evidence="doctor-fix fixture",
                )
                if payload is not None:
                    ev["payload"] = payload
                cli("replay", stdin=(json.dumps(ev) + "\n").encode())

        daemon = subprocess.Popen(
            [daemon_bin], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE
        )
        try:
            for _ in range(100):
                if daemon.poll() is not None:
                    raise RuntimeError(daemon.stderr.read().decode())
                if cli("snapshot", check=False).returncode == 0:
                    break
                time.sleep(0.05)
            else:
                raise RuntimeError("isolated doctor-fix daemon startup timeout")

            # Clean system: zero issues, --fix must exit 2 (not_applicable).
            rc, clean = run_doctor()
            assert rc == 0 and "fix" not in clean["actions"], clean
            assert clean["summary"]["scope"] == "global"
            assert clean["summary"]["issue_sessions"] == 0
            assert clean["summary"]["fixable_total"] == 0
            assert ("Sessions", "no_issues") in {
                (c["component"], c["finding"]) for c in clean["checks"]
            }
            rc, clean_fix = run_doctor("--fix")
            assert rc == 2 and clean_fix["repair"] == "not_applicable", clean_fix
            assert clean_fix["repair_summary"]["attempted"] == clean_fix["repair_summary"]["fixed"] == 0

            if os.name == "posix":
                chrome = ("Library/Application Support/Google/Chrome"
                          if sys.platform == "darwin" else ".config/google-chrome")
                manifest = root_path / chrome / "NativeMessagingHosts/org.aitm.bridge.json"
                manifest.parent.mkdir(parents=True)
                origin = "chrome-extension://" + "a" * 32 + "/"
                manifest.write_text(json.dumps({
                    "name": "org.aitm.bridge", "allowed_origins": [origin],
                    "path": str(root_path / "missing-bridge"), "type": "stdio",
                }), encoding="utf-8")
                rc, host = run_doctor("--source", "Chrome", secret_ids=(origin,))
                assert rc == 0 and host["summary"]["fixable_system"] == 1
                assert {"fix", "register-host"} <= set(host["actions"])
                rc, registered = run_doctor("--fix", secret_ids=(origin,))
                assert rc == 0 and registered["repair"] == "registered", registered
                assert registered["repair_summary"]["fixed"] == 1
                assert "fix" not in registered["actions"]
                saved = json.loads(manifest.read_text(encoding="utf-8"))
                assert saved["allowed_origins"] == [origin] and os.access(saved["path"], os.X_OK)

            now = utc_now()
            started = now - dt.timedelta(seconds=35)
            finished = now - dt.timedelta(seconds=4)

            # 1. Codex fixable interrupted stream
            codex_stream_ok = str(uuid.uuid4())
            rollout_ok, turn_ok = start_rollout(codex_home, codex_stream_ok)
            lost_res = cli("codex", stdin=stream_start(codex_stream_ok).encode(), check=False)
            assert lost_res.returncode == 1
            time.sleep(0.025)
            rollout_event(rollout_ok, "task_complete", turn_ok)

            # 2. Codex fixable local-discovery session
            codex_local_ok = str(uuid.uuid4())
            rollout_local = codex_home / "sessions" / f"{codex_local_ok}.jsonl"
            rollout_local.write_text(
                json.dumps({
                    "timestamp": started.isoformat(),
                    "type": "event_msg",
                    "payload": {"type": "task_started"},
                })
                + "\n"
                + json.dumps({
                    "timestamp": finished.isoformat(),
                    "type": "event_msg",
                    "payload": {"type": "task_complete"},
                })
                + "\n",
                encoding="utf-8",
            )
            with closing(sqlite3.connect(codex_home / "state_5.sqlite")) as cdb, cdb:
                cdb.execute(
                    "CREATE TABLE IF NOT EXISTS threads "
                    "(id TEXT PRIMARY KEY, rollout_path TEXT, cwd TEXT, model TEXT, git_branch TEXT, tokens_used INTEGER)"
                )
                cdb.execute(
                    "INSERT INTO threads VALUES (?, ?, '/project', NULL, NULL, 0)",
                    (codex_local_ok, str(rollout_local)),
                )
            replay_local_loss("Codex", codex_local_ok, started=started)

            # 3. Codex unfixable interrupted stream (missing rollout)
            codex_unfixable = str(uuid.uuid4())
            lost_res = cli("codex", stdin=stream_start(codex_unfixable).encode(), check=False)
            assert lost_res.returncode == 1

            # 4. Codex failed run (must NEVER be cleared by --fix)
            codex_failed = str(uuid.uuid4())
            cli("codex", stdin=(stream_start(codex_failed) + '{"type":"turn.failed"}\n').encode())

            # 5. Antigravity fixable local-discovery session (IDLE summary)
            agy_ok = str(uuid.uuid4())
            with closing(sqlite3.connect(agy_home / "conversation_summaries.db")) as adb, adb:
                adb.execute(
                    "CREATE TABLE conversation_summaries "
                    "(conversation_id TEXT PRIMARY KEY, status TEXT NOT NULL, killed NUMERIC NOT NULL DEFAULT 0, last_modified_time DATETIME NOT NULL)"
                )
                adb.execute(
                    "INSERT INTO conversation_summaries VALUES (?, 'CASCADE_RUN_STATUS_IDLE', 0, ?)",
                    (agy_ok, finished.strftime("%Y-%m-%d %H:%M:%S.%f+00:00")),
                )
            replay_local_loss("Antigravity", agy_ok, started=started)

            # 6. Orca session with fresh settled domain record, paused by user
            orca_paused_id = str(uuid.uuid4())
            with closing(sqlite3.connect(orca_data / "agent-session-domain.db")) as odb, odb:
                odb.execute(
                    "CREATE TABLE agent_session_records (session_id TEXT PRIMARY KEY, record_json TEXT NOT NULL)"
                )
                odb.execute(
                    "INSERT INTO agent_session_records VALUES (?, ?)",
                    (
                        orca_paused_id,
                        json.dumps({
                            "provider": "codex",
                            "lastTurn": {
                                "state": "settled",
                                "outcome": "success",
                                "at": int(finished.timestamp() * 1000),
                            },
                        }),
                    ),
                )
            replay_local_loss("Orca", orca_paused_id, observer="agent-list", started=started)
            cli("unobserve", "Orca")

            all_ids = (
                codex_stream_ok,
                codex_local_ok,
                codex_unfixable,
                codex_failed,
                agy_ok,
                orca_paused_id,
            )

            # A. Source-scoped diagnosis + --fix on Codex only.
            agy_before = find(agy_ok, "Antigravity")
            orca_before = find(orca_paused_id, "Orca")
            failed_before = find(codex_failed, "Codex")
            unfixable_before = find(codex_unfixable, "Codex")

            rc, codex_diag = run_doctor("--source", "Codex", secret_ids=all_ids)
            assert rc == 0 and "fix" in codex_diag["actions"], codex_diag
            assert codex_diag["summary"]["scope"] == "source"
            assert codex_diag["summary"]["issue_sessions"] == 4, codex_diag["summary"]
            assert codex_diag["summary"]["fixable_sessions"] == 2, codex_diag["summary"]
            assert codex_diag["summary"]["failed_sessions"] == 1, codex_diag["summary"]
            assert codex_diag["summary"]["manual_sessions"] == 1, codex_diag["summary"]

            rc, codex_fixed = run_doctor("--source", "Codex", "--fix", secret_ids=all_ids)
            assert rc == 0 and codex_fixed["repair"] == "partially_repaired", codex_fixed
            rs = codex_fixed["repair_summary"]
            assert rs["attempted"] == 2 and rs["fixed"] == 2 and rs["unchanged"] == 0 and rs["failed"] == 0, rs
            assert rs["remaining_issues"] == 2, rs
            assert "fix" not in codex_fixed["actions"], codex_fixed

            # Verified both Codex fixables recovered, while unfixable/failed/other-source untouched.
            stream_after = find(codex_stream_ok, "Codex")
            assert next(iter(stream_after["runs"].values()))["phase"] == "Completed"
            assert [m["phase"] for m in stream_after["marks"]] == ["Generating", "Gap", "Completed"]
            local_after = find(codex_local_ok, "Codex")
            assert local_after["recovered_outcome"] == "completed"
            assert any(m["phase"] == "Gap" for m in local_after["marks"])
            assert find(codex_unfixable, "Codex") == unfixable_before
            assert find(codex_failed, "Codex") == failed_before
            assert find(agy_ok, "Antigravity") == agy_before
            assert find(orca_paused_id, "Orca") == orca_before

            # Re-running source-scoped --fix on Codex has zero eligible repairs -> exit 2.
            rc, codex_retry = run_doctor("--source", "Codex", "--fix", secret_ids=all_ids)
            assert rc == 2 and codex_retry["repair"] == "not_applicable", codex_retry

            # B. Global diagnosis + --fix: fixes Antigravity, never unpauses Orca, never clears failed Codex.
            rc, global_diag = run_doctor(secret_ids=all_ids)
            assert rc == 0 and "fix" in global_diag["actions"], global_diag
            assert global_diag["summary"]["scope"] == "global"
            assert global_diag["summary"]["issue_sessions"] == 4, global_diag["summary"]
            assert global_diag["summary"]["fixable_sessions"] == 1, global_diag["summary"]
            assert global_diag["summary"]["paused_sessions"] == 1, global_diag["summary"]
            assert global_diag["summary"]["failed_sessions"] == 1, global_diag["summary"]
            assert global_diag["summary"]["manual_sessions"] == 1, global_diag["summary"]

            # Human-readable output prints cleanly without leaking session IDs or paths.
            human = cli("doctor")
            assert human.returncode == 0
            assert b"Observation Doctor" in human.stdout
            assert b"Summary" in human.stdout
            assert b"--fix" in human.stdout
            for sid in all_ids:
                assert sid.encode() not in human.stdout

            rc, global_fixed = run_doctor("--fix", secret_ids=all_ids)
            assert rc == 0 and global_fixed["repair"] == "partially_repaired", global_fixed
            grs = global_fixed["repair_summary"]
            assert grs["attempted"] == 1 and grs["fixed"] == 1 and grs["remaining_issues"] == 3, grs
            agy_after = find(agy_ok, "Antigravity")
            assert agy_after["agent_state"] == "done" and agy_after["marks"][-1]["phase"] == "Inactive"
            assert any(m["phase"] == "Gap" for m in agy_after["marks"])
            assert not agy_after.get("acknowledged_issue")
            assert "Orca" in snap()["paused"]
            assert find(orca_paused_id, "Orca") == orca_before
            assert find(codex_failed, "Codex") == failed_before

            # Paused source --fix must exit 2 without unpausing.
            rc, paused_diag = run_doctor("--source", "Orca", secret_ids=all_ids)
            assert rc == 0 and "resume" in paused_diag["actions"] and "fix" not in paused_diag["actions"], paused_diag
            rc, paused_fix = run_doctor("--source", "Orca", "--fix", secret_ids=all_ids)
            assert rc == 2 and paused_fix["repair"] == "not_applicable", paused_fix
            assert "Orca" in snap()["paused"]

            # Explicit resume enables Orca, then source-scoped --fix reconciles Orca session cleanly.
            rc, resumed = run_doctor("--source", "Orca", "--repair", "resume", secret_ids=all_ids)
            assert rc == 0 and resumed["repair"] == "resumed", resumed
            assert "Orca" not in snap()["paused"]

            # A turn recorded before the explicit resume cannot establish recovery.
            rc, stale = run_doctor("--source", "Orca", "--fix", secret_ids=all_ids)
            assert rc == 2 and stale["repair"] in ("no_change", "not_applicable"), stale
            assert find(orca_paused_id, "Orca") == orca_before
            with closing(sqlite3.connect(orca_data / "agent-session-domain.db")) as odb, odb:
                odb.execute(
                    "UPDATE agent_session_records SET record_json=? WHERE session_id=?",
                    (json.dumps({"provider": "codex", "lastTurn": {
                        "state": "settled", "outcome": "success", "at": int(utc_now().timestamp() * 1000),
                    }}), orca_paused_id),
                )
            rc, orca_fixed = run_doctor("--source", "Orca", "--fix", secret_ids=all_ids)
            assert rc == 0 and orca_fixed["repair"] == "confirmed_end", orca_fixed
            assert orca_fixed["repair_summary"]["fixed"] == 1
            assert orca_fixed["repair_summary"]["remaining_issues"] == 0
            assert find(orca_paused_id, "Orca")["recovered_outcome"] == "completed"

            # Global --fix now has zero eligible repairs (only manual unfixable + failed remain) -> exit 2.
            rc, exhausted = run_doctor("--fix", secret_ids=all_ids)
            assert rc == 2 and exhausted["repair"] == "not_applicable", exhausted
            assert find(codex_failed, "Codex") == failed_before
            assert find(codex_unfixable, "Codex") == unfixable_before

            # C. Unfixable single-session local-discovery session -> --fix returns no_change (exit 2).
            agy_empty = str(uuid.uuid4())
            replay_local_loss("Antigravity", agy_empty, started=started, epoch=2)
            rc, no_change = run_doctor(
                "--source", "Antigravity", "--session", agy_empty, "--fix", secret_ids=(agy_empty,)
            )
            assert rc == 2 and no_change["repair"] == "no_change", no_change
            cli("ack-issue", "Antigravity", agy_empty)
            rc, acknowledged = run_doctor("--source", "Antigravity")
            assert rc == 0 and acknowledged["summary"]["issue_sessions"] == 0
            cli("unobserve", "Antigravity")

            print("Passed global and source-scoped Doctor diagnosis, --fix batch verification, paused/failed boundaries, exit codes, and redaction.")
        finally:
            daemon.terminate()
            daemon.wait(timeout=8)

        if os.name == "posix":
            # Record the PID of only this isolated sibling collector so that it
            # can be cleaned up even if an assertion fails after startup.
            private_cli = root_path / "aitm"
            shutil.copy2(cli_bin, private_cli)
            pid_file = root_path / "doctor-collector.pid"
            launcher = root_path / "aitm-daemon"
            launcher.write_text(
                f'#!/bin/sh\necho $$ > {shlex.quote(str(pid_file))}\n'
                f'exec {shlex.quote(str(daemon_bin))}\n',
                encoding="utf-8",
            )
            launcher.chmod(0o700)
            cli_bin = private_cli
            try:
                rc, offline = run_doctor("--source", "Orca")
                assert rc == 0 and offline["summary"]["fixable_system"] == 1
                assert "fix" in offline["actions"] and not pid_file.exists()
                rc, started = run_doctor("--source", "Orca", "--fix")
                assert rc == 0 and started["repair"] == "fresh_collector", started
                assert started["repair_summary"]["fixed"] == 1
                assert started["app_build"] == started["collector_build"]
                # Restart marks live observers disconnected. Its run and
                # outcome must still be the original failure.
                failed_after = find(codex_failed, "Codex")
                assert failed_after["runs"] == failed_before["runs"]
                assert failed_after["marks"] == failed_before["marks"]
                assert not any(failed_after["observers"].values())
                assert "Antigravity" in snap()["paused"]
                assert find(codex_unfixable, "Codex") == unfixable_before
                print("Passed isolated offline collector diagnosis, restart and compatible snapshot verification.")
            finally:
                if pid_file.exists():
                    os.kill(int(pid_file.read_text()), signal.SIGTERM)
