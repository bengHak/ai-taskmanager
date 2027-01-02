"""Exercise command statistics through the debug and packaged CLI/collector pairs."""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
import subprocess
import time


SESSION = "PRIVATE_SESSION"
SCOPE = ("--source", "Codex", "--session", SESSION, "--since", "1h")


def seed(profile, now):
    rows = []

    def add(label, elapsed, failed, *, session=SESSION, source="Codex", status=None,
            preview=None, age=120, tool="exec_command", model="PRIVATE_MODEL"):
        start = now - age * 1000 if age is not None else None
        end = start + elapsed if start is not None and elapsed is not None else None
        status = status or ("failed" if failed else "completed")
        rows.append((source, session, f"command-{len(rows)}", tool, preview or "PRIVATE_PAYLOAD",
                     status, start, end, elapsed, model, now, label, failed))

    add("git status", 2000, False, preview="/PRIVATE_PATH/git status -- PRIVATE_100%")
    add(None, 0, False, preview="git status -- PRIVATE_ZERO")  # Legacy preview
    add("cargo test", 9000, True, preview="cargo test PRIVATE_ARG")
    add("npm test", None, None, status="unknown", model="PRIVATE_OTHER")
    add("cargo test", 36000, True, source="Claude Code")
    add("git status", 60000, True, session="other-session")
    add("git diff", 10000, True, age=5400)
    add("git diff", 10000, True, age=-3600, model="PRIVATE_FUTURE")
    add("git log", None, None, age=None)
    add("rg", 350, None, status="failed", session="PRIVATE_LEGACY")
    add("rg", 450, None, status="failed", session="PRIVATE_LEGACY", source="Claude Code")

    def edge(label, elapsed, failed=None, **kwargs):
        add(label, elapsed, failed, session="edges", **kwargs)

    edge("git status PRIVATE_SPOOF", 0, False, preview="git status PRIVATE_PROMPT")
    edge("", 50, True)
    edge("rg", 100, status="interrupted")
    edge("rg", 200, status="failed")  # No explicit Codex command outcome
    edge("rg", 0, status="running")
    edge("rg", 100, status="waiting_approval")
    edge("rg", -1, True)
    edge("rg", 600000, False)  # Future end
    edge("rg", 250, True, tool="write_stdin")
    for index in range(211):
        add("cargo check", index, index == 210, session="many")

    def failure(session, age, elapsed=100, label="cargo test", **kwargs):
        add(label, elapsed, True, session=session, age=age, **kwargs)

    failure("PRIVATE_SPLIT", 90)
    failure("PRIVATE_SPLIT", 75, source="Claude Code")
    failure("PRIVATE_OTHER_SESSION", 60, model="PRIVATE_SESSION_PAIR")
    failure("PRIVATE_ANOTHER_SESSION", 45, model="PRIVATE_SESSION_PAIR")
    failure("PRIVATE_RANGE", 3700)
    failure("PRIVATE_RANGE", 3500)
    failure("PRIVATE_RANGE", -3600)
    for age in (120, 90):
        failure("PRIVATE_SEARCH", age, model="PRIVATE_MATCH%")
    add("cargo test", 500, False, age=105, session="PRIVATE_SEARCH")
    for age, name in [(150, "gpt-5.3-codex"), (135, None), (120, "gpt-5.3-codex"),
                      (105, "claude-sonnet-4"), (90, "gpt-5.3-codex"), (75, "gpt-5.3-codex")]:
        failure("PRIVATE_MODELS", age, model=name)
    for age, elapsed in ((150, 9000), (135, None), (120, 0)):
        failure("PRIVATE_RUNS", age, elapsed)
    add("cargo test", 2000, False, age=105, session="PRIVATE_RUNS")
    for age in (90, 75):
        failure("PRIVATE_RUNS", age, elapsed=None, label="git status")
        failure("PRIVATE_RUNS", age - 30, elapsed=0, label="npm test")
    for age in (240, 225, 210, 195, 180):
        add("rg", 100, False, age=age, session="PRIVATE_RUNS")
    for index, label in enumerate(("cargo test", "git diff", "cargo test", "", "PRIVATE_SPOOF", "cargo test")):
        failure("PRIVATE_BREAKS", 120 - index * 15, label=label)
    failure("PRIVATE_BREAKS", 30, tool="write_stdin")
    failure("PRIVATE_BREAKS", 15)
    for age, elapsed in ((150, 100), (135, 100), (135, 0), (120, 100), (105, 20000), (90, 100), (75, 100)):
        failure("PRIVATE_OVERLAP", age, elapsed)

    with closing(sqlite3.connect(profile / "events.sqlite3")) as db, db:
        db.executemany(
            """INSERT INTO tool_calls
               (source,session_id,call_uid,tool_name,canonical_name,category,target_summary,status,
                started_at,ended_at,duration_ms,model,origin,error_summary,updated_at,command_label,command_failed)
               VALUES (?,?,?,?,'shell','shell',?,?,?,?,?,?,'transcript','PRIVATE_OUTPUT',?,?,?)""",
            rows,
        )


def command_checks(cli, env):
    assert env["AITM_AUTO_DISCOVERY"] == "0"

    def run(*args, check=True):
        result = subprocess.run([cli, "tool-calls", *args], env=env, capture_output=True,
                                stdin=subprocess.DEVNULL, check=check, timeout=15)
        if "--by-command" in args:
            assert b"PRIVATE" not in result.stdout + result.stderr
        return result

    def report(*args):
        args = ("--by-command", "--stats", *args)
        data = json.loads(run(*args, "--json").stdout)
        lines = run(*args).stdout.decode().splitlines()
        scope = data["scope"]
        model = " | Model: filtered" if "--model" in args else ""
        assert scope.get("model") == ("filtered" if model else None)
        assert lines[0] == (f"By command | Source: {scope['source']} | Session: {scope['session']}{model} | "
                            f"Search: {scope['search']} | Period: {data['period']}")
        streaks = "--failure-streaks" in args
        if streaks:
            assert "2+ consecutive known failures" in data["streak_definition"]
            assert data["order"] == "Streak calls descending, then calls descending, then command name"
            assert lines.pop(1) == f"{data['streak_definition']}. {data['order']}."
        if "--rank-failed-time" in args:
            order = "Failed slow time descending, unavailable last, then calls descending, then command name"
            assert data["order"] == order
            assert lines.pop(1) == f"{order}. Showing {len(data['by_command'])} of {data['command_count']} commands."
        expected = [data["summary"]]
        for command in data["by_command"]:
            assert ("by_model" in command) == ("--by-model" in args)
            assert ("by_session" in command) == ("--by-session" in args)
            expected.extend([command, *command.get("by_model", []), *command.get("by_session", [])])
        outcomes = "--outcomes" in args
        assert len(lines) == len(expected) * (4 if outcomes else 1) + 1
        lines = iter(lines[1:])
        for row in expected:
            line = next(lines)

            def value(key, unit=""):
                return "unavailable" if row[key] is None else f"{row[key]}{unit}"

            label = row.get("command", "All commands")
            if "provider" in row:
                if "session_ref" in row:
                    detail = f'ref={row["session_ref"]}'
                else:
                    key = "session_id" if "--by-session" in args else "model"
                    value_text = json.dumps(row[key]) if row[key] is not None else "unreported"
                    detail = f'{key.removesuffix("_id")}={value_text}'
                label = f'provider="{row["provider"]}" {detail}'
                assert line.startswith("  provider=")
            expected_line = (
                f"{label} calls={row['calls']} known={row['known_outcomes']} "
                f"failed={value('failed')} timed={row['timed']} total={value('total_elapsed_ms', 'ms')} "
                f"mean={value('mean_elapsed_ms', 'ms')}")
            if "--latency" in args and ("command" in row or "provider" in row):
                expected_line += f" p50={value('p50_elapsed_ms', 'ms')} p95={value('p95_elapsed_ms', 'ms')}"
            assert ("threshold" in row) == ("--at-least-ms" in args)
            if "threshold" in row:
                ms = int(args[args.index("--at-least-ms") + 1])
                assert row["threshold"]["at_least_ms"] == ms
                count = row["threshold"]["calls"]
                assert (count is None) == (row["timed"] == 0)
                ratio = "unavailable" if count is None else f"{count}/{row['timed']}"
                total = row["threshold"]["total_elapsed_ms"]
                assert (total is None) == (row["timed"] == 0)
                display = "unavailable" if total is None else f"{total}ms"
                expected_line += f" slow(>={ms}ms)={ratio} slow_total={display}"
                assert ("outcomes" in row["threshold"]) == outcomes
                if outcomes:
                    slow = row["threshold"]["outcomes"]
                    known, failed, unknown = slow["known_outcomes"], slow["failed"], slow["unknown_calls"]
                    assert known + unknown == (count or 0)
                    assert (failed is None) == (known == 0)
                    ratio = "unavailable" if failed is None else f"{failed}/{known}"
                    elapsed = slow["failed_elapsed_ms"]
                    assert (elapsed is None) == (known == 0)
                    display = "unavailable" if elapsed is None else f"{elapsed}ms"
                    expected_line += f" slow_failed={ratio} slow_unknown={unknown} slow_failed_total={display}"
            if streaks:
                s = row["failure_streaks"]
                total = "unavailable" if s["total_elapsed_ms"] is None else f"{s['total_elapsed_ms']}ms"
                expected_line += (f" | runs={s['runs']} streak_calls={s['calls']} "
                                  f"streak_timed={s['timed']} streak_total={total}")
            assert " ".join(line.split()) == expected_line, line
            if outcomes:
                detail = row["outcomes"]
                for name in ("succeeded", "failed"):
                    bucket = detail[name]
                    total = bucket["total_elapsed_ms"]
                    display = "unavailable" if total is None else f"{total}ms"
                    assert " ".join(next(lines).split()) == (
                        f"{name} calls={bucket['calls']} timed={bucket['timed']} total={display}")
                assert " ".join(next(lines).split()) == f"unknown calls={detail['unknown_calls']}"
        return data

    def metrics(calls, known, failed, timed, total, mean):
        return dict(calls=calls, known_outcomes=known, failed=failed, timed=timed,
                    total_elapsed_ms=total, mean_elapsed_ms=mean)

    return run, report, metrics


def exercise_command_stats(cli, env):
    run, report, metrics = command_checks(cli, env)
    seed(Path(env["AITM_HOME"]), int(time.time() * 1000))
    help_text = run("--help").stdout
    assert b"--by-command" in help_text and b"--failure-streaks" in help_text
    assert b"--outcomes" in help_text
    assert b"--latency" in help_text and b"ceil(p*n/100)" in help_text
    for args, diagnostic in [
        ((), "requires --stats"),
        (("--stats", "--canonical"), "cannot be combined with --canonical"),
        (("--ingest", "--stats"), "cannot be combined with --ingest"),
        (("--limit", "1", "--stats"), "list-only options: --limit"),
    ]:
        rejected = run(*args, "--by-command", "--json", check=False)
        assert rejected.returncode and not rejected.stdout and diagnostic.encode() in rejected.stderr

    # Plain and canonical stats remain one tool row for the three measured calls.
    for options, name in [((), "exec_command"), (("--canonical",), "shell")]:
        args = ("--stats", *SCOPE, "--search", "PRIVATE_MODEL", *options)
        stats = json.loads(run(*args, "--json").stdout)
        assert "commands" not in stats and "by_command" not in stats
        row, = stats["by_tool"]
        assert (row["name"], row["call_count"], row["error_count"], row["total_duration_ms"]) == (
            name, 3, 1, 11000), row
        text = run(*args).stdout.decode()
        assert "Total: 3 | Unique: 1" in text and name in text and "By command" not in text

    data = report(*SCOPE)
    assert data == dict(
        scope=dict(source="Codex", session="filtered", search="all"), period="1h",
        summary=metrics(4, 3, 1, 3, 11000, 3666),
        by_command=[dict(command="git status", **metrics(2, 2, 0, 2, 2000, 1000)),
                    dict(command="cargo test", **metrics(1, 1, 1, 1, 9000, 9000)),
                    dict(command="npm test", **metrics(1, 0, None, 0, None, None))],
    ), data
    assert report(*SCOPE) == data
    assert report(*SCOPE, "--search", " PRIVATE_model ")["by_command"] == data["by_command"][:2]
    assert report(*SCOPE, "--search", "PRIVATE_100%")["summary"] == metrics(1, 1, 0, 1, 2000, 2000)
    assert report(*SCOPE, "--search", "PRIVATE_ZERO")["summary"] == metrics(1, 1, 0, 1, 0, 0)
    empty = report(*SCOPE, "--search", "PRIVATE_NO_MATCH")
    assert empty["by_command"] == [] and empty["summary"] == metrics(0, 0, None, 0, None, None)
    assert empty["scope"]["search"] == "filtered"
    assert report("--session", SESSION, "--since", "1h")["summary"] == metrics(5, 4, 2, 4, 47000, 11750)
    assert report("--source", "Codex", "--session", SESSION)["summary"]["calls"] == 6
    assert report("--source", "Codex", "--session", SESSION, "--since", "24h")["summary"]["calls"] == 5
    assert report("--session", "edges")["by_command"] == [
        dict(command="rg", **metrics(6, 2, 1, 2, 300, 150)),
        dict(command="Unclassified", **metrics(2, 2, 1, 2, 50, 25)),
    ]
    assert report("--session", "many")["summary"] == metrics(211, 211, 1, 211, 22155, 105)
    print("Passed command stats in text and JSON: git status 2 calls, 0/2 failed, 2000/1000 ms total/mean; "
          "cargo test 1/1 failed, 9000/9000 ms; npm test unavailable. Verified filters, 36000 ms control, "
          "privacy, invalid combinations, unclassified calls, timing edges and 211-call aggregation.", flush=True)
    exercise_outcomes(run, report)
    exercise_latency(Path(env["AITM_HOME"]), run, report, metrics)
    exercise_streaks(Path(env["AITM_HOME"]), run, report, metrics)


def outcomes(succeeded=(0, 0, None), failed=(0, 0, None), unknown=0):
    def bucket(calls, timed, total):
        return dict(calls=calls, timed=timed, total_elapsed_ms=total)

    return dict(succeeded=bucket(*succeeded), failed=bucket(*failed), unknown_calls=unknown)


def exercise_slow_outcomes(cli, env):
    """Keep even the elapsed totals by result fixed while moving failures across the threshold."""
    run, report, metrics = command_checks(cli, env)
    database = Path(env["AITM_HOME"]) / "events.sqlite3"
    session = "PRIVATE_SESSION_A"
    period = ("--since", "1h")
    slow = ("--latency", "--at-least-ms", "1000")
    modes = ((), ("--by-model",), ("--by-session",))
    now = int(time.time() * 1000)
    for failures, expected in [((3, 13), 2), ((23, 33), 1)]:
        rows = []
        for i in range(200):
            ms = {3: 1100, 13: 1100, 23: 2100}.get(i, 100)
            start = now - 3000000 + i * 10000
            rows.append((session, f"PRIVATE_CALL_{i}", i, "failed" if i in failures else "completed",
                         start, start + ms, ms, now, i in failures))
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany("""INSERT INTO tool_calls
                (source,session_id,call_uid,seq,tool_name,canonical_name,category,target_summary,status,
                 started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                VALUES ('Codex',?,?,?,'exec_command','shell','shell','PRIVATE_ARG',
                        ?,?,?,?,'gpt-5.3-codex','transcript',?,'cargo test',?)""", rows)
        calls = json.loads(run(*period, "--oldest", "--limit", "200", "--json").stdout)["items"]
        assert [(r["seq"], r["status"], r["duration_ms"]) for r in calls] == [(r[2], r[3], r[6]) for r in rows]
        assert sum(r["status"] == "failed" and r["duration_ms"] >= 1000 for r in calls) == expected

        # Reports without a threshold from the public v0.1.152 Mac CLI + collector.
        raw = [run("--stats", "--by-command", *mode, *options, *period, *fmt).stdout.replace(b"\r\n", b"\n")
               for mode in modes for options in ((), ("--latency",), ("--outcomes",))
               for fmt in ((), ("--json",))]
        assert hashlib.sha256(b"".join(raw)).hexdigest() == "9af351f4c00b49eaabaa2d6531e8e47d4005d54d512615caf0ce30e7944c24ee"
        summary = dict(**metrics(200, 200, 2, 200, 24000, 120),
                       outcomes=outcomes((198, 198, 21800), (2, 2, 2200)),
                       threshold=dict(at_least_ms=1000, calls=3, total_elapsed_ms=4300,
                                      outcomes=dict(known_outcomes=3, failed=expected, unknown_calls=0, failed_elapsed_ms=2200 if expected == 2 else 2100)))
        for mode in modes:
            data = report(*mode, *slow, "--outcomes", *period)
            assert data["summary"] == summary
            command, = data["by_command"]
            if mode:
                group, = command.pop("by_model" if mode == ("--by-model",) else "by_session")
                assert group.pop("provider") == "Codex"
                if mode == ("--by-model",):
                    assert group.pop("model") == "gpt-5.3-codex"
                else:
                    assert group.pop("session_ref")
                assert group == dict(**summary, p50_elapsed_ms=100, p95_elapsed_ms=100)
            assert command == dict(command="cargo test", **summary, p50_elapsed_ms=100, p95_elapsed_ms=100)
        filtered = report(*period, "--outcomes", "--by-session", *slow, "--source", "Codex",
                          "--session", session, "--model", "gpt-5.3-codex", "--search", "PRIVATE_ARG")
        assert filtered["summary"] == summary
        assert not report(*period, *slow, "--outcomes", "--model", "absent")["by_command"]
        print(f"Slow outcomes text + JSON, command/model/session, Codex cargo test 1h: "
              f"slow_failed={expected}/3 slow_unknown=0, slow=3/200, failed=2/200 (2200 ms), "
              "mean 120 ms, P95 100 ms. Matched 18 v0.1.152 outputs without a threshold.", flush=True)
        with closing(sqlite3.connect(database)) as db, db:
            db.execute("DELETE FROM tool_calls WHERE session_id=?", (session,))

    # Faster failures offset the slow failure so even all-failure totals stay fixed.
    for first, second in [("A", "B"), ("B", "A")]:
        rows = []
        for model in (first, second):
            for i, ms in enumerate([1000, 5000] + [900] * 5 + [100] * 5):
                failed = ms in ((1000, 900) if model == first else (5000, 100))
                start = now - 60000 + i
                rows.append((session, f"PRIVATE_{model}_{i}", "failed" if failed else "completed",
                             start, start + ms, ms, model, now, failed))
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany("""INSERT INTO tool_calls
                (source,session_id,call_uid,tool_name,canonical_name,category,target_summary,status,
                 started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                VALUES ('Codex',?,?,'exec_command','shell','shell','PRIVATE_ARG',
                        ?,?,?,?,?, 'transcript',?,'cargo test',?)""", rows)
        data = report(*period, *slow, "--outcomes", "--by-model")
        command, = data["by_command"]
        assert command["threshold"] == data["summary"]["threshold"]
        assert command["threshold"]["outcomes"]["failed_elapsed_ms"] == 6000
        totals = {}
        for group in command["by_model"]:
            assert group["outcomes"]["failed"]["total_elapsed_ms"] == 5500
            threshold = group["threshold"]
            assert threshold["calls"] == 2 and threshold["total_elapsed_ms"] == 6000
            assert threshold["outcomes"]["failed"] == 1
            totals[group["model"]] = threshold["outcomes"]["failed_elapsed_ms"]
        assert totals == {first: 1000, second: 5000}
        print(f"Slow failures text + JSON, Codex cargo test 1h: {totals} ms at >=1000ms. "
              "Each model: 1/2 slow failures, 6000ms slow, 5500ms all failures.", flush=True)
        with closing(sqlite3.connect(database)) as db, db:
            db.execute("DELETE FROM tool_calls WHERE session_id=?", (session,))

    exercise_slow_session_order(report, database, now)
    exercise_slow_command_order(run, report, database, now)


def exercise_slow_command_order(run, report, database, now):
    scope = ("--source", "Codex", "--session", "rank", "--model", "orbit", "--since", "1h")
    slow = ("--latency", "--at-least-ms", "1000", "--outcomes")
    rank = "--rank-failed-time"
    for args in [(rank,), (*slow, "--limit", "1"), (*slow, rank, "--limit", "0"),
                 (*slow, rank, "--offset", "1"), (*slow[:-1], rank)]:
        bad = run("--stats", "--by-command", *args, "--json", check=False)
        assert bad.returncode and not bad.stdout and b"--" in bad.stderr

    for first, second in [("git status", "cargo test"), ("cargo test", "git status")]:
        rows = []

        def add(label, ms, failed, model="orbit"):
            start = now - 60000
            rows.append((f"command-rank-{len(rows)}", "failed" if failed else "completed",
                         start, None if ms is None else start + ms, ms, model, now, label, failed))

        for label in (first, second):
            add(label, 1000, label == second)
            add(label, 5000, label == first)
        add("git diff", 1000, False)
        add("npm test", 1000, False)
        add("rg", 1000, False)
        add("rg", 999, True)
        add("git log", None, True)
        add("git log", 20000, True, model="other")
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany("""INSERT INTO tool_calls
                (source,session_id,call_uid,tool_name,canonical_name,category,target_summary,status,
                 started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                VALUES ('Codex','rank',?,'exec_command','shell','shell','PRIVATE_ARG',
                        ?,?,?,?,?, 'transcript',?,?,?)""", rows)
        default = report(*scope, *slow)
        assert "order" not in default and default["by_command"][0]["command"] == "cargo test"
        full = report(*scope, *slow, rank)
        ranked = full["by_command"]
        totals = [(r["command"], r["threshold"]["outcomes"]["failed_elapsed_ms"]) for r in ranked]
        assert totals == [(first, 5000), (second, 1000), ("rg", 0), ("git diff", 0),
                          ("npm test", 0), ("git log", None)], totals
        assert all(r["threshold"]["total_elapsed_ms"] == 6000 and
                   r["threshold"]["outcomes"]["failed"] == 1 for r in ranked[:2])
        top = report(*scope, *slow, rank, "--limit", "1")
        assert top["by_command"] == ranked[:1] and top["command_count"] == len(ranked)
        assert top["summary"] == full["summary"] == default["summary"]
        assert top["summary"]["threshold"]["outcomes"]["failed_elapsed_ms"] == 6000
        assert not report(*scope, *slow, rank, "--search", "absent")["by_command"]
        print(f"Failed slow command order text + JSON, Codex orbit 1h >=1000ms: {totals}. "
              f"Limit 1: {first}, 1/2 failures and 6000ms each, 6000ms failed overall.", flush=True)
        with closing(sqlite3.connect(database)) as db, db:
            db.execute("DELETE FROM tool_calls WHERE session_id='rank'")


def exercise_slow_session_order(report, database, now):
    """Swap failures while keeping counts, total time and latency identical."""
    scope = ("--source", "Codex", "--model", "orbit", "--since", "1h")
    slow = ("--latency", "--at-least-ms", "1000")
    start = now - 60000
    for first, second in [("sample-B", "sample-A"), ("sample-A", "sample-B")]:
        rows = []

        def add(session, ms, failed):
            rows.append((session, f"rank-{len(rows)}", "failed" if failed else "completed",
                         start, None if ms is None else start + ms, ms, now, failed))

        for session in (first, second):
            add(session, 1000, session == second)
            add(session, 5000, session == first)
        add("sample-zero", 1000, False)
        add("sample-missing", None, True)
        add("sample-missing", 999, True)
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany("""INSERT INTO tool_calls
                (source,session_id,call_uid,tool_name,canonical_name,category,target_summary,status,
                 started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                VALUES ('Codex',?,?,'exec_command','shell','shell','PRIVATE_ARG',
                        ?,?,?,?,'orbit','transcript',?,'cargo test',?)""", rows)

        def sessions(*args):
            command, = report(*scope, "--by-session", *args)["by_command"]
            return command["by_session"]

        ranked = sessions(*slow, "--outcomes")
        totals = [(r["session_id"], r["threshold"]["outcomes"]["failed_elapsed_ms"]) for r in ranked]
        assert totals == [(first, 5000), (second, 1000), ("sample-zero", 0), ("sample-missing", None)], totals
        assert all(r["failed"] == 1 and r["total_elapsed_ms"] == 6000 for r in ranked[:2])
        model, = report(*scope, "--by-model", *slow, "--outcomes")["by_command"][0]["by_model"]
        assert model["threshold"]["outcomes"]["failed_elapsed_ms"] == 6000
        assert sessions(*slow, "--outcomes", "--session", second) == ranked[1:2]
        assert not report(*scope, "--by-session", *slow, "--outcomes", "--search", "absent")["by_command"]
        for mode in (slow, ("--outcomes",)):
            assert [r["session_id"] for r in sessions(*mode)] == [
                "sample-missing", "sample-A", "sample-B", "sample-zero"]
        print(f"Slow failure session order text + JSON, Codex orbit cargo test >=1000ms: {totals}. "
              "Overlapping failures sum to 6000ms.", flush=True)
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany("DELETE FROM tool_calls WHERE session_id=? AND call_uid=?",
                           [row[:2] for row in rows])


def exercise_model_breakdown(cli, env):
    """Two histories with identical command totals and different failing models."""
    run, report, metrics = command_checks(cli, env)
    database = Path(env["AITM_HOME"]) / "events.sqlite3"
    session = "PRIVATE_PAIR"
    scope = ("--session", session, "--since", "1h")
    mode = ("--stats", "--by-command")
    assert b"--by-model" in run("--help").stdout
    for args in [(), ("--stats",), ("--by-command",), (*mode, "--latency", "--outcomes"),
                 (*mode, "--latency", "--by-session"), (*mode, "--failure-streaks"),
                 (*mode, "--canonical"), (*mode, "--ingest"), (*mode, "--limit", "1")]:
        bad = run("--by-model", *args, "--json", check=False)
        assert bad.returncode and not bad.stdout and b"--" in bad.stderr

    assert b"--at-least-ms" in run("--help").stdout
    flag = "--at-least-ms"
    for args in [(flag, "1000"), ("--latency", flag), ("--latency", flag, "-1"),
                 ("--latency", flag, "1.5"), ("--latency", flag, "9223372036854775808"),
                 ("--latency", flag, "1", flag, "2")]:
        bad = run(*mode, *args, check=False)
        assert bad.returncode and not bad.stdout and b"--at-least-ms" in bad.stderr

    exercise_model_latency(database, run, report, metrics)

    def expected(calls, split):
        def bucket(items):
            times = [c["ended_at"] - c["started_at"] for c in items if c.get("ended_at") is not None]
            return len(items), len(times), sum(times) if times else None

        success, failed = [bucket([c for c in calls if c["status"] == status])
                           for status in ("completed", "failed")]
        count, timed, total = bucket(calls)
        known = success[0] + failed[0]
        result = metrics(count, known, failed[0] if known else None, timed, total, total // timed if timed else None)
        if split:
            result["outcomes"] = outcomes(success, failed, count - known)
        return result

    ordinary = None
    now = int(time.time() * 1000)
    for swap in (False, True):
        rows = []

        def add(model, ms, failed, source="Codex", label="cargo test", age=180):
            i = len(rows)
            start = now - age * 1000 + i
            status = "unknown" if failed is None else "failed" if failed else "completed"
            rows.append((source, session, f"PRIVATE_UID_{i}", i, status, start,
                         None if ms is None else start + ms, ms, model, now, label, failed))

        a, b = ("orbit-lite", "orbit") if swap else ("orbit", "orbit-lite")
        add(a, 8300, True)
        add(b, 400, False)
        for _ in range(200):
            add("orbit", 20, False)
        add("orbit", 0, True, "Claude Code")
        add("Orbit", None, True)
        add(None, None, None)
        add("", 0, False)
        add("orbit", 500, False, label="git status")
        add("orbit-lite", 2200, True, label="git status")
        add("orbit", 7700, True, age=4200)
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany("""INSERT OR REPLACE INTO tool_calls
                (source,session_id,call_uid,seq,tool_name,canonical_name,category,target_summary,
                 status,started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                VALUES (?,?,?,?,'exec_command','shell','shell','PRIVATE_PREVIEW',?,?,?,?,?,'transcript',?,?,?)""", rows)

        pages = [json.loads(run(*scope, "--json", "--limit", "200", "--offset", offset).stdout)["items"]
                 for offset in ("0", "200")]
        assert list(map(len, pages)) == [200, 8]
        calls = pages[0] + pages[1]
        assert sorted(c["seq"] for c in calls) == list(range(208))
        groups = {}
        for call in calls:
            row = rows[call["seq"]]
            assert (call["source"], call.get("model"), call["status"], call.get("duration_ms")) == (
                row[0], row[8], row[4], row[7])
            groups.setdefault((row[10], call["source"], call.get("model") or None), []).append(call)

        slow = report(*scope, "--by-model", "--latency", "--at-least-ms", "400")
        assert slow["summary"]["threshold"] == dict(at_least_ms=400, calls=4, total_elapsed_ms=11400)
        assert slow["summary"]["timed"] == 206
        for command in slow["by_command"]:
            assert command["threshold"]["calls"] == 2
            for group in command["by_model"]:
                items = groups[command["command"], group["provider"], group["model"]]
                durations = [c["duration_ms"] for c in items if c.get("duration_ms") is not None]
                assert group["timed"] == len(durations)
                qualifying = [ms for ms in durations if ms >= 400]
                assert group["threshold"] == dict(at_least_ms=400, calls=len(qualifying) if durations else None,
                                                  total_elapsed_ms=sum(qualifying) if durations else None)
        raw = [run(*mode, *scope, *opts, *fmt).stdout for opts in ((), ("--outcomes",)) for fmt in ((), ("--json",))]
        assert ordinary is None or ordinary == raw
        ordinary = raw
        for opts in ((), ("--outcomes",)):
            data = report(*scope, "--by-model", *opts)
            assert data["period"] == "1h" and data["summary"] == expected(calls, bool(opts))
            for command in data["by_command"]:
                children = command.pop("by_model")
                assert children == [dict(provider=provider, model=model, **expected(items, bool(opts)))
                                    for (label, provider, model), items in sorted(
                                        groups.items(), key=lambda pair: tuple(x or "" for x in pair[0]))
                                    if label == command["command"]], children
            assert data == json.loads(raw[3 if opts else 1])
        scoped = report(*scope, "--by-model", "--source", "Codex", "--model", "orbit", "--search", "cargo test")
        command, = scoped["by_command"]
        assert command["by_model"] == [dict(provider="Codex", model="orbit", **scoped["summary"])]
        assert scoped["summary"]["calls"] == 201 and scoped["summary"]["failed"] == int(not swap)
        assert report(*scope, "--by-model", "--model", "PRIVATE_ABSENT")["by_command"] == []
        print(f"Command models text + JSON with and without outcomes, 1h, 200+8 calls, 4 failed, 206 timed, "
              f"15400 ms. Codex cargo test failure: {a} 8300 ms. All 7 groups match raw calls.", flush=True)

    with closing(sqlite3.connect(database)) as db, db:
        for i, model in enumerate(("/PRIVATE/path", "PRIVATE\x1b[2J", "vendor/sk-proj-PRIVATE-token",
                                   "vendor/orbit:1", "PRIVATE\u202e", "PRIVATE ARG")):
            db.execute("UPDATE tool_calls SET model=?,source=? WHERE session_id=? AND seq=?",
                       (model, f"PRIVATE_SOURCE_{i % 2}", session, i))
    hidden = report(*scope, "--by-model", "--latency", "--search", "PRIVATE_PREVIEW")["by_command"][0]["by_model"]
    timing = {(r["provider"], r["model"]): (r["calls"], r["timed"], r["p50_elapsed_ms"], r["p95_elapsed_ms"])
              for r in hidden}
    assert timing["Claude Code", "orbit"] == (1, 1, 0, 0)
    assert timing["Codex", "orbit"] == (196, 196, 20, 20)
    assert timing["Codex", "Orbit"] == (1, 0, None, None)
    assert timing["Codex", None] == (2, 1, 0, 0)
    assert len({r["provider"] for r in hidden if r["provider"].startswith("Other #")}) == 2
    assert len({r["model"] for r in hidden if (r["model"] or "").startswith("Hidden #")}) == 5
    assert any(r["model"] == "vendor/orbit:1" for r in hidden)
    with closing(sqlite3.connect(database)) as db, db:
        db.execute("DELETE FROM tool_calls WHERE session_id=?", (session,))


def exercise_model_latency(database, run, report, metrics):
    """Swap the slow calls without changing either mean or the aggregate percentiles."""
    now = int(time.time() * 1000)
    args = ("--by-model", "--latency", "--since", "1h")

    def seed_samples(samples):
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany("""INSERT OR REPLACE INTO tool_calls
                (source,session_id,call_uid,tool_name,canonical_name,category,target_summary,status,
                 started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                VALUES ('Codex','PRIVATE_TAIL',?,'exec_command','shell','shell','PRIVATE_ARG','completed',
                        ?,?,?,?,'transcript',?,'cargo test',0)""",
                [(f"PRIVATE_{i}", now-60000+i, now-60000+i+ms, ms, model, now)
                 for i, (model, ms) in enumerate(samples)])

    # Overlapping calls with equal totals, slow counts and P95. Include the exact boundary.
    for first, second in [("A", "B"), ("B", "A")]:
        seed_samples([(first, ms) for ms in [500] * 4 + [1000, 1000, 3000]] +
                     [(second, ms) for ms in [250] * 4 + [1000, 2000, 3000]])
        calls = json.loads(run("--since", "1h", "--json").stdout)["items"]
        assert len(calls) == 14
        data = report(*args, "--at-least-ms", "1000")
        command, = data["by_command"]
        assert command["command"] == "cargo test"
        assert command["threshold"] == data["summary"]["threshold"] == dict(
            at_least_ms=1000, calls=6, total_elapsed_ms=11000)
        assert command["total_elapsed_ms"] == data["summary"]["total_elapsed_ms"] == 14000
        totals = {}
        for group in command["by_model"]:
            model = group["model"]
            times = [c["duration_ms"] for c in calls if c["model"] == model]
            assert group["timed"] == len(times) == 7
            assert group["total_elapsed_ms"] == sum(times) == 7000
            assert group["p95_elapsed_ms"] == 3000
            totals[model] = sum(ms for ms in times if ms >= 1000)
            assert group["threshold"] == dict(at_least_ms=1000, calls=3, total_elapsed_ms=totals[model])
        assert totals == {first: 5000, second: 6000}
        print(f"Slow totals text + JSON, Codex cargo test 1h, >=1000ms: {first} 5000ms, {second} 6000ms. "
              "Each 3/7 slow, 7000ms total, P95 3000ms. Combined 6/14 slow, 11000ms of 14000ms.", flush=True)

    for steady, variable in [("A", "B"), ("B", "A")]:
        seed_samples([(steady, 100)] * 100 + [(variable, 50)] * 90 + [(variable, 550)] * 10)
        data = report(*args)
        assert data["summary"] == metrics(200, 200, 0, 200, 20000, 100)
        command, = data["by_command"]
        groups = command.pop("by_model")
        assert command == dict(command="cargo test", **data["summary"], p50_elapsed_ms=100, p95_elapsed_ms=100)
        assert data == report("--latency", "--since", "1h")
        assert groups == [dict(provider="Codex", model=m, **metrics(100, 100, 0, 100, 10000, 100),
                               p50_elapsed_ms=100 if m == steady else 50, p95_elapsed_ms=100 if m == steady else 550)
                          for m in ("A", "B")], groups
        filtered = report(*args, "--source", "Codex", "--session", "PRIVATE_TAIL",
                          "--model", variable, "--search", "PRIVATE_ARG")
        assert filtered["by_command"][0]["by_model"] == [r for r in groups if r["model"] == variable]
        assert report(*args, "--model", "a")["by_command"] == []
        print(f"Command model latency text + JSON, cargo test 1h, 200 timed, mean/P50/P95 100/100/100 ms. "
              f"100 timed per model, {steady} 100/100/100 ms, {variable} 100/50/550 ms.", flush=True)

        # Same mean and percentiles for both models, different slow counts.
        seed_samples([(steady, 100)] * 98 + [(steady, 1100)] * 2 + [(variable, 100)] * 99 + [(variable, 2100)])
        plain = report(*args)
        options = (*args, "--at-least-ms", "1000")
        data = report(*options)
        command, = data["by_command"]
        assert data["summary"].pop("threshold") == command.pop("threshold") == dict(
            at_least_ms=1000, calls=3, total_elapsed_ms=4300)
        assert data["summary"] == metrics(200, 200, 0, 200, 24000, 120)
        assert [g["model"] for g in command["by_model"]] == ["A", "B"]
        for group in command["by_model"]:
            count, total = (2, 2200) if group["model"] == steady else (1, 2100)
            assert group.pop("threshold") == dict(at_least_ms=1000, calls=count, total_elapsed_ms=total)
            assert (group["timed"], group["mean_elapsed_ms"], group["p95_elapsed_ms"]) == (100, 120, 100)
        assert data == plain
        selected = report(*options, "--source", "Codex", "--session", "PRIVATE_TAIL",
                          "--model", steady, "--search", "PRIVATE_ARG")
        assert selected["summary"]["threshold"]["calls"] == 2 and selected["summary"]["timed"] == 100
        assert report(*options, "--model", "absent")["summary"]["threshold"]["calls"] is None
        print(f"Command threshold text + JSON, Codex cargo test 1h, mean 120 ms, P95 100 ms, "
              f">=1000ms: {steady} 2/100, {variable} 1/100, combined 3/200.", flush=True)
    with closing(sqlite3.connect(database)) as db, db:
        db.execute("DELETE FROM tool_calls WHERE session_id='PRIVATE_TAIL'")


def exercise_model_filter(cli, env):
    """Reproduce the v0.1.94 model swap on the debug and both packaged collectors."""
    run, report, metrics = command_checks(cli, env)
    database = Path(env["AITM_HOME"]) / "events.sqlite3"
    model = "PRIVATE_orbit"
    sibling = model + "-lite"
    session = "PRIVATE_SWITCH"
    scope = ("--source", "Codex", "--since", "1h")
    exact = (*scope, "--model", model)
    assert b"--model" in run("--help").stdout
    for args in [(), ("",), ("  ",), ("--stats",), (model, "--model", sibling), (model, "--ingest")]:
        bad = run("--model", *args, check=False)
        assert bad.returncode and not bad.stdout and b"--model" in bad.stderr and b"PRIVATE" not in bad.stderr

    def read(*args):
        return json.loads(run(*args, "--json").stdout)

    unfiltered = None
    now = int(time.time() * 1000)
    for swap, total, failure, failed_ms in [(False, 13280, "cargo test", 8200), (True, 6520, "git status", 1200)]:
        rows = []

        def add(label, name, ms, failed=False, *, preview="PRIVATE_PAYLOAD", source="Codex", age=None):
            i = len(rows)
            start = now - (age or 3000 - 12 * i) * 1000
            rows.append((source, session, f"PRIVATE_CALL_{i}", i, preview, "failed" if failed else "completed",
                         start, start + ms if ms is not None else None, ms, name, now, label, failed))

        a, b = (sibling, model) if swap else (model, sibling)
        add("cargo test", a, 8200, True)
        add("git status", b, 1200, True)
        add("git status", a, 80)
        add("cargo test", b, 320)
        add("npm test", model, 0)
        add("git diff", model, None)
        add("rg", None, 1900, preview=model)
        add("rg", "other", 2300, preview=model)
        add("rg", model.upper(), 3100)
        add("rg", "", 3700, preview=model)
        for _ in range(200):
            add("cargo check", model, 25)
        add("rg", model, 6400, True, source="Claude Code")
        add("rg", model, 8900, True, age=4500)
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany(
                """INSERT INTO tool_calls
                   (source,session_id,call_uid,seq,tool_name,canonical_name,category,target_summary,
                    status,started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                   VALUES (?,?,?,?,'exec_command','shell','shell',?,?,?,?,?,?,'transcript',?,?,?)""", rows)

        expected = [r for r in rows if r[0] == "Codex" and r[6] >= now - 3600000 and r[9] == model]
        reports = [run(*scope, "--stats", *mode, *fmt).stdout
                   for mode in [(), ("--by-command",), ("--by-command", "--outcomes")] for fmt in [(), ("--json",)]]
        assert unfiltered is None or unfiltered == reports
        unfiltered = reports
        pages = [read(*exact, "--oldest", "--limit", "200", "--offset", offset) for offset in ("0", "200")]
        assert [(p["total"], len(p["items"]), p["has_more"]) for p in pages] == [(204, 200, True), (204, 4, False)]
        assert [(c["call_uid"], c["model"], c.get("duration_ms")) for p in pages for c in p["items"]] == [
            (r[2], model, r[8]) for r in expected]
        assert b"Showing 1 of 204" in run(*exact, "--offset", "203", "--limit", "2").stdout
        one, = read(*exact, "--session", session, "--status", "failed", "--tool", "shell",
                    "--canonical", "--search", failure)["items"]
        assert one["duration_ms"] == failed_ms
        for mode, tool in [((), "exec_command"), (("--canonical",), "shell")]:
            args = (*exact, "--stats", *mode)
            data = read(*args)
            row, = data["by_tool"]
            assert (row["name"], row["call_count"], row["timed_count"], row["error_count"],
                    row["total_duration_ms"]) == (tool, 204, 203, 1, total)
            assert [m["model"] for m in data["by_model"]] == [model]
            assert "Total: 204 | Unique: 1" in run(*args).stdout.decode()
        assert report(*scope, "--search", model)["summary"] == metrics(210, 210, 2, 209, 25800, 123)
        assert report(*exact)["summary"] == metrics(204, 204, 1, 203, total, total // 203)
        data = report(*exact, "--outcomes")
        assert data["summary"]["outcomes"] == outcomes((203, 202, total - failed_ms), (1, 1, failed_ms))
        assert [(r["command"], r["total_elapsed_ms"]) for r in data["by_command"] if r["failed"]] == [
            (failure, failed_ms)]
        latency = {r["command"]: r["p95_elapsed_ms"] for r in report(*exact, "--latency")["by_command"]}
        assert latency[failure] == failed_ms and latency["npm test"] == 0 and latency["git diff"] is None
        assert report("--model", model, "--since", "1h")["summary"]["total_elapsed_ms"] == total + 6400
        assert report("--model", model, "--source", "Codex")["summary"]["total_elapsed_ms"] == total + 8900
        assert report(*scope, "--model", sibling)["summary"]["calls"] == 2
        assert report(*exact, "--session", session, "--search", failure)["summary"] == metrics(
            1, 1, 1, 1, failed_ms, failed_ms)
        assert read(*exact, "--stats", "--search", failure)["summary"]["total_duration_ms"] == failed_ms
        missing = (*scope, "--model", "PRIVATE_orbit%")
        assert read(*missing)["total"] == read(*missing, "--stats")["summary"]["total_calls"] == 0
        assert report(*missing, "--outcomes")["summary"]["outcomes"] == outcomes()
        print(f"Exact model text + JSON, Codex 1h, pages 200+4, {failure} failed {failed_ms} ms, "
              f"203 timed, {total} cumulative ms, substring 210 calls / 25800 ms.", flush=True)
        with closing(sqlite3.connect(database)) as db, db:
            db.execute("DELETE FROM tool_calls WHERE session_id=?", (session,))


def exercise_outcome_pages(cli, env):
    """Compare two synthetic histories before any other Codex calls are seeded."""
    run, report, metrics = command_checks(cli, env)
    mode = ("--stats", "--by-command")
    scope = ("--source", "Codex", "--since", "1h")
    session = "PRIVATE_OUTCOMES"
    database = Path(env["AITM_HOME"]) / "events.sqlite3"
    # v0.1.92 packaged text and JSON, including final newlines.
    digests = [
        ((), "678ed7a57278e817db447daa13bdc787465b62ac8bceeef32184114f95ec54bd",
         "c32039c041c144da37077c17fbb1c919520c22c36a81901408158fe8cb8a1b79"),
        (("--latency",), "198b1b0d8da6d785414832daeaa1e798d7627cc14ffdcdcbd790521fdc1a63dc",
         "f44a0f4803abdabecf8947f73ed99c941e318fed350c037ebd6f2d13908fc7b8"),
        (("--failure-streaks",), "33ba5fe971a9ca0c2ec4f4d472f9eeb04e81a5a2bc2db4c01144cef5f2c06dc3",
         "c2400024495e059f3f91101f38a14c4bbe9dff02aea38cbbc309b421dc9ac794"),
    ]
    now = int(time.time() * 1000)
    for extra, failed_ms, succeeded_ms in [((100, 200), 18200, 19600), ((102, 202), 200, 37600)]:
        rows = []
        for i in range(204):
            failed = None if i in (1, 2) else i in (3, 8, *extra)
            status = "unknown" if failed is None else "failed" if failed else "completed"
            ms = {0: None, 1: 700, 2: None, 3: 0, 4: 0, 8: None, 100: 9100, 200: 9100}.get(i, 100)
            start = now - 2_000_000 + i * 8000
            rows.append((session, f"PRIVATE_OUTCOME_{i}", i, status, start,
                         start + ms if ms is not None else None, ms, now, "cargo test", failed))
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany(
                """INSERT INTO tool_calls
                   (source,session_id,call_uid,seq,tool_name,canonical_name,category,target_summary,
                    status,started_at,ended_at,duration_ms,origin,updated_at,command_label,command_failed)
                   VALUES ('Codex',?,?,?,'exec_command','shell','shell','cargo test PRIVATE_ARG',
                           ?,?,?,?,'transcript',?,?,?)""", reversed(rows))
            # Check the two internal fields omitted by list mode, in the same order as both pages.
            assert db.execute(
                """SELECT command_label,command_failed FROM tool_calls WHERE source='Codex'
                   AND session_id=? ORDER BY started_at""", (session,)
            ).fetchall() == [row[8:] for row in rows]
        pages = [json.loads(run(*scope, "--oldest", "--offset", offset, "--limit", "200", "--json").stdout)
                 for offset in ("0", "200")]
        assert [len(page["items"]) for page in pages] == [200, 4]
        keys = ("session_id", "call_uid", "seq", "status", "started_at", "ended_at", "duration_ms")
        assert [tuple(item.get(k) for k in keys) for page in pages for item in page["items"]] == [
            row[:7] for row in rows]
        for options, text_hash, json_hash in digests:
            for fmt, digest in [((), text_hash), (("--json",), json_hash)]:
                raw = run(*mode, *options, *scope, *fmt).stdout.replace(b"\r\n", b"\n")
                assert hashlib.sha256(raw).hexdigest() == digest, raw
        data = report("--outcomes", *scope)
        expected = dict(**metrics(204, 202, 4, 200, 37800, 189),
                        outcomes=outcomes((198, 197, succeeded_ms), (4, 3, failed_ms), 2))
        assert data == dict(scope=dict(source="Codex", session="all", search="all"), period="1h",
                            summary=expected, by_command=[dict(command="cargo test", **expected)]), data
        print(f"Command outcomes text + JSON, failures 3/8/{extra[0]}/{extra[1]}, verified 200+4 rows "
              f"and six v0.1.92 SHA-256 matches: {json.dumps(data)}", flush=True)
        with closing(sqlite3.connect(database)) as db, db:
            db.execute("DELETE FROM tool_calls WHERE source='Codex' AND session_id=?", (session,))


def exercise_outcomes(run, report):
    mode = ("--stats", "--by-command")
    for options in [(), ("--stats",), ("--by-command",), (*mode, "--latency"), (*mode, "--failure-streaks"),
                    (*mode, "--ingest"), (*mode, "--canonical"), (*mode, "--status", "failed"),
                    (*mode, "--tool", "PRIVATE_TOOL"), (*mode, "--limit", "1"), (*mode, "--offset", "0"),
                    (*mode, "--oldest")]:
        rejected = run("--outcomes", *options, "--json", check=False)
        diagnostic = options[2] if len(options) > 2 else "--outcomes requires --stats --by-command"
        assert rejected.returncode and not rejected.stdout and diagnostic.encode() in rejected.stderr

    def check(*args):
        return report("--outcomes", *args)

    data = check(*SCOPE)
    assert data["scope"] == dict(source="Codex", session="filtered", search="all")
    assert data["summary"]["outcomes"] == outcomes((2, 2, 2000), (1, 1, 9000), 1)
    assert [(r["command"], r["outcomes"]) for r in data["by_command"]] == [
        ("git status", outcomes((2, 2, 2000))),
        ("cargo test", outcomes(failed=(1, 1, 9000))),
        ("npm test", outcomes(unknown=1))]
    assert check(*SCOPE, "--search", "PRIVATE_ZERO")["summary"]["outcomes"] == outcomes((1, 1, 0))
    assert check(*SCOPE, "--search", "PRIVATE_OTHER")["summary"]["outcomes"] == outcomes(unknown=1)
    assert check(*SCOPE, "--search", "PRIVATE_100%")["summary"]["outcomes"] == outcomes((1, 1, 2000))
    day = check("--source", "Codex", "--session", SESSION, "--since", "24h")
    assert day["summary"]["outcomes"] == outcomes((2, 2, 2000), (2, 2, 19000), 1)
    # Only the legacy Claude Code transcript establishes the command result.
    legacy = check("--session", "PRIVATE_LEGACY")["summary"]
    assert legacy["total_elapsed_ms"] == 800 and legacy["outcomes"] == outcomes(failed=(1, 1, 450), unknown=1)
    unknown = check("--source", "Codex", "--session", "PRIVATE_LEGACY")["summary"]
    assert unknown["failed"] is None and unknown["outcomes"] == outcomes(unknown=1)
    empty = check("--source", "PRIVATE_SOURCE", "--search", "PRIVATE_SEARCH")
    assert empty["summary"]["outcomes"] == outcomes() and empty["by_command"] == []
    assert empty["scope"] == dict(source="filtered", session="all", search="filtered")
    edges = check("--session", "edges")
    assert edges["summary"]["total_elapsed_ms"] == 350
    assert [(r["command"], r["outcomes"]) for r in edges["by_command"]] == [
        ("rg", outcomes((1, 0, None), (1, 0, None), 4)),
        ("Unclassified", outcomes((1, 1, 0), (1, 1, 50)))]
    runs = {r["command"]: r["outcomes"] for r in check("--session", "PRIVATE_RUNS")["by_command"]}
    assert runs["git status"] == outcomes(failed=(2, 0, None))
    assert runs["npm test"] == outcomes(failed=(2, 2, 0))
    assert check("--session", "PRIVATE_OVERLAP")["summary"]["outcomes"] == outcomes(failed=(7, 7, 20500))
    print("Passed outcome filters, privacy, multiple labels, unclassified calls, overlapping spans, "
          "unknown results, measured zero, untimed groups, empty scope and invalid options.", flush=True)


def exercise_latency(profile, run, report, metrics):
    mode = ("--stats", "--by-command")
    for options in [(), ("--stats",), ("--by-command",), (*mode, "--failure-streaks"), (*mode, "--ingest"),
                    (*mode, "--canonical"), (*mode, "--status", "failed"), (*mode, "--tool", "PRIVATE_TOOL"),
                    (*mode, "--limit", "1"), (*mode, "--offset", "200"), (*mode, "--oldest")]:
        rejected = run("--latency", *options, "--json", check=False)
        diagnostic = options[2] if len(options) > 2 else "--latency requires --stats --by-command"
        assert rejected.returncode and not rejected.stdout and diagnostic.encode() in rejected.stderr

    # Reproduce the v0.1.90 package comparison with two interleaved sessions.
    scope = ("--source", "codex", "--since", "1h")
    sessions = ("PRIVATE_LATENCY_A", "PRIVATE_LATENCY_B")
    commands = ("cargo test", "git status")
    durations = ([0] + [100] * 186 + [200] + [15100] * 12 + [None],
                 [0] + [1000] * 198 + [2000, None])
    now = int(time.time() * 1000)
    rows = []
    for i, pair in enumerate(zip(*durations)):
        for j, ms in enumerate(pair):
            start = now - 3_400_000 + i * 16_000 + j * 500
            end = start + ms if ms is not None else None
            rows.append((sessions[j], f"PRIVATE_LATENCY_{j}_{i}", i, "completed" if ms is not None else "running",
                         start, end, ms, now, commands[j], False if ms is not None else None))
    with closing(sqlite3.connect(profile / "events.sqlite3")) as db, db:
        db.executemany(
            """INSERT INTO tool_calls
               (source,session_id,call_uid,seq,tool_name,canonical_name,category,target_summary,
                status,started_at,ended_at,duration_ms,origin,updated_at,command_label,command_failed)
               VALUES ('codex',?,?,?,'exec_command','shell','shell','PRIVATE_PAYLOAD',
                       ?,?,?,?,'transcript',?,?,?)""", reversed(rows))
        # List mode intentionally omits the two internal command fields.
        assert db.execute(
            "SELECT command_label,command_failed FROM tool_calls WHERE source='codex' ORDER BY started_at"
        ).fetchall() == [row[8:] for row in rows]
    pages = [json.loads(run(*scope, "--oldest", "--offset", offset, "--limit", "200", "--json").stdout)
             for offset in ("0", "200", "400")]
    assert [len(p["items"]) for p in pages] == [200, 200, 2]
    keys = ("session_id", "call_uid", "seq", "status", "started_at", "ended_at", "duration_ms")
    assert [tuple(item.get(k) for k in keys) for p in pages for item in p["items"]] == [row[:7] for row in rows]

    # Digests of the original v0.1.90 text and pretty-printed JSON, including the final newline.
    for fmt, digest in [((), "bab0fb84c5ed24c0ac06ad99434a058008cfce9525d209c1f22e336e3c494a78"),
                        (("--json",), "c520bd189c306385920e80409ae9a25fedbdd5b5a18214e52fb53ef6b5e01171")]:
        raw = run(*mode, *scope, *fmt).stdout.replace(b"\r\n", b"\n")
        assert hashlib.sha256(raw).hexdigest() == digest, raw
        print(f"Command stats match v0.1.90 {'JSON' if fmt else 'text'} SHA-256 {digest}", flush=True)

    def latency(*args):
        return report("--latency", *args)

    data = latency(*scope)
    assert data == dict(
        scope=dict(source="filtered", session="all", search="all"), period="1h",
        summary=metrics(402, 400, 0, 400, 400000, 1000),
        by_command=[dict(command=name, **metrics(201, 200, 0, 200, 200000, 1000),
                         p50_elapsed_ms=p50, p95_elapsed_ms=p95)
                    for name, p50, p95 in [("cargo test", 100, 15100), ("git status", 1000, 1000)]])
    print(f"Command latency text + JSON, codex 1h, pages 200+200+2: {json.dumps(data)}", flush=True)
    assert latency(*scope, "--session", sessions[0])["by_command"] == data["by_command"][:1]
    assert latency(*scope, "--search", "GIT STATUS")["by_command"] == data["by_command"][1:]
    with closing(sqlite3.connect(profile / "events.sqlite3")) as db, db:
        db.execute("DELETE FROM tool_calls WHERE source='codex' AND session_id IN (?,?)", sessions)

    def values(*args):
        return [(r["command"], r["calls"], r["timed"], r["p50_elapsed_ms"], r["p95_elapsed_ms"])
                for r in latency(*args)["by_command"]]

    assert values(*SCOPE) == [("git status", 2, 2, 0, 2000), ("cargo test", 1, 1, 9000, 9000),
                              ("npm test", 1, 0, None, None)]
    assert values(*SCOPE, "--search", "PRIVATE_ZERO") == [("git status", 1, 1, 0, 0)]
    assert values(*SCOPE, "--search", "PRIVATE_OTHER") == [("npm test", 1, 0, None, None)]
    assert values(*SCOPE, "--search", "PRIVATE_NO_MATCH") == []
    assert values("--session", "edges") == [("rg", 6, 2, 100, 200), ("Unclassified", 2, 2, 0, 50)]
    assert values("--session", "many") == [("cargo check", 211, 211, 105, 200)]
    zero = latency(*SCOPE, "--at-least-ms", "0")
    assert [row["threshold"]["calls"] for row in zero["by_command"]] == [2, 1, None]
    assert zero["summary"]["threshold"]["calls"] == zero["summary"]["timed"] == 3
    session = latency("--session", "many", "--by-session", "--at-least-ms", "200")
    assert session["by_command"][0]["by_session"][0]["threshold"] == dict(
        at_least_ms=200, calls=11, total_elapsed_ms=2255)

    def slow_outcomes(ms, *args):
        return latency("--outcomes", "--at-least-ms", str(ms), *args)["summary"]["threshold"]

    assert slow_outcomes(200, "--session", "many", "--by-session") == dict(
        at_least_ms=200, calls=11, total_elapsed_ms=2255, outcomes=dict(known_outcomes=11, failed=1, unknown_calls=0, failed_elapsed_ms=210))
    measured = slow_outcomes(0, *SCOPE, "--search", "PRIVATE_ZERO")
    assert measured == dict(at_least_ms=0, calls=1, total_elapsed_ms=0,
                            outcomes=dict(known_outcomes=1, failed=0, unknown_calls=0, failed_elapsed_ms=0))
    below = slow_outcomes(1, *SCOPE, "--search", "PRIVATE_ZERO")
    assert below["calls"] == below["total_elapsed_ms"] == 0
    missing = slow_outcomes(0, *SCOPE, "--search", "PRIVATE_OTHER")
    assert missing["calls"] is None and missing["total_elapsed_ms"] is None
    assert slow_outcomes(350, "--session", "PRIVATE_LEGACY")["outcomes"] == dict(
        known_outcomes=1, failed=1, unknown_calls=1, failed_elapsed_ms=450)
    assert slow_outcomes(350, "--session", "PRIVATE_LEGACY", "--source", "Codex")["outcomes"] == dict(
        known_outcomes=0, failed=None, unknown_calls=1, failed_elapsed_ms=None)
    print("Passed command latency filters, zero, missing, empty, single, ties, fractional ranks, "
          "unclassified and excluded calls, privacy and incompatible options.", flush=True)


def exercise_streaks(profile, run, report, metrics):
    flag = "--failure-streaks"
    mode = ("--stats", "--by-command")
    for options in [(), ("--stats",), ("--by-command",), (*mode, "--canonical"), (*mode, "--ingest"),
                    (*mode, "--status", "failed"), (*mode, "--tool", "PRIVATE_TOOL"),
                    (*mode, "--limit", "1"), (*mode, "--offset", "200"), (*mode, "--oldest")]:
        rejected = run(flag, *options, "--json", check=False)
        assert rejected.returncode and not rejected.stdout and b"--" in rejected.stderr

    def streaks(runs=0, calls=0, timed=0, total=None):
        return dict(runs=runs, calls=calls, timed=timed, total_elapsed_ms=total)

    # The same two failures are adjacent or separated by an unknown at the
    # 200-call page boundary. The two ordinary reports must be byte identical.
    scope = ("--source", "codex", "--since", "all")
    ordinary = None
    now = int(time.time() * 1000)
    for second, expected in [(201, streaks(1, 2, 2, 18000)), (202, streaks())]:
        rows = []
        for i in range(1, 401):
            failed = True if i in (200, second) else None if i in (201, 202) else False
            status = "running" if failed is None else "failed" if failed else "completed"
            elapsed = None if failed is None else 9000 if failed else 100
            start = now - (410 - i) * 15000
            rows.append((f"PRIVATE_CALL_{i}", i, status, start, start + elapsed if elapsed is not None else None,
                         elapsed, now, failed))
        with closing(sqlite3.connect(profile / "events.sqlite3")) as db, db:
            db.executemany(
                """INSERT OR REPLACE INTO tool_calls
                   (source,session_id,call_uid,seq,tool_name,canonical_name,category,target_summary,
                    status,started_at,ended_at,duration_ms,origin,updated_at,command_label,command_failed)
                   VALUES ('codex','PRIVATE_PAGE',?,?,'exec_command','shell','shell','cargo test PRIVATE_ARG',
                           ?,?,?,?,'transcript',?,'cargo test',?)""", reversed(rows))
        pages = [json.loads(run(*scope, "--oldest", "--offset", offset, "--limit", "200", "--json").stdout)
                 for offset in ("0", "200")]
        assert [len(p["items"]) for p in pages] == [200, 200]
        boundary = [pages[0]["items"][-1], *pages[1]["items"][:2]]
        assert [item["seq"] for item in boundary] == [200, 201, 202]
        assert [item["status"] for item in boundary] == [r[2] for r in rows[199:202]]
        raw = [run(*mode, *scope, *fmt).stdout for fmt in [(), ("--json",)]]
        assert ordinary is None or ordinary == raw
        ordinary = raw
        totals = metrics(400, 399, 2, 399, 57700, 144)
        plain = report(*scope)
        assert plain["summary"] == totals and plain["by_command"] == [dict(command="cargo test", **totals)]
        data = report(*scope, flag)
        assert data["scope"] == plain["scope"] and data["period"] == "all"
        assert data["summary"] == dict(**totals, failure_streaks=expected)
        assert data["by_command"] == [dict(command="cargo test", **data["summary"])]
        observed = json.dumps(data["summary"]["failure_streaks"], sort_keys=True)
        print(f"Failure streaks text + JSON, cargo test, pages 200+200, failures 200/{second}: "
              f"400 calls, 399 known, 2 failed, 399 timed, 57700 ms total, 144 ms mean. {observed}", flush=True)

    def summary(session, *options):
        return report(flag, "--session", session, *options)["summary"]

    for session in ("PRIVATE_SPLIT", "PRIVATE_OVERLAP", "PRIVATE_BREAKS", "PRIVATE_SEARCH"):
        control = summary(session)
        assert control["failed"] >= 2 and control["failure_streaks"] == streaks()
    sessions = report(flag, "--source", "Codex", "--search", "PRIVATE_SESSION_PAIR")["summary"]
    assert sessions["failed"] == 2 and sessions["failure_streaks"] == streaks()
    assert summary("PRIVATE_RANGE")["failure_streaks"] == streaks(1, 2, 2, 200)
    assert summary("PRIVATE_RANGE", "--since", "1h") == dict(
        **metrics(1, 1, 1, 1, 100, 100), failure_streaks=streaks())
    search = summary("PRIVATE_SEARCH", "--since", "1h", "--source", "Codex", "--search", " private_match% ")
    assert search == dict(**metrics(2, 2, 2, 2, 200, 100), failure_streaks=streaks())
    assert summary("PRIVATE_SEARCH", "--model", "PRIVATE_MATCH%") == search
    # A missing or different model breaks the run even when the command and outcome match.
    selected = summary("PRIVATE_MODELS", "--source", "Codex", "--since", "1h",
                       "--search", "cargo test", "--model", "gpt-5.3-codex")
    assert selected == dict(**metrics(4, 4, 4, 4, 400, 100), failure_streaks=streaks(1, 2, 2, 200))
    assert summary("PRIVATE_EMPTY")["failure_streaks"] == streaks()
    data = report(flag, "--session", "PRIVATE_RUNS")
    assert [row["command"] for row in data["by_command"]] == ["cargo test", "git status", "npm test", "rg"]
    assert [row["failure_streaks"] for row in data["by_command"]] == [
        streaks(1, 3, 2, 9000), streaks(1, 2), streaks(1, 2, 2, 0), streaks()]
    assert data["summary"]["failure_streaks"] == streaks(3, 7, 4, 9000)
    print("Passed streak boundaries, scope, maximal runs, ordering, zero vs missing timing, privacy "
          "and incompatible options in text and JSON.", flush=True)
