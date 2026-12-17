"""Exercise command statistics through the debug and packaged CLI/collector pairs."""
from contextlib import closing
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


def exercise_command_stats(cli, env):
    assert env["AITM_AUTO_DISCOVERY"] == "0"
    seed(Path(env["AITM_HOME"]), int(time.time() * 1000))

    def run(*args, check=True):
        result = subprocess.run([cli, "tool-calls", *args], env=env, capture_output=True,
                                stdin=subprocess.DEVNULL, check=check, timeout=15)
        if "--by-command" in args:
            assert b"PRIVATE" not in result.stdout + result.stderr
        return result

    help_text = run("--help").stdout
    assert b"--by-command" in help_text and b"--failure-streaks" in help_text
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

    def report(*args):
        args = ("--by-command", "--stats", *args)
        data = json.loads(run(*args, "--json").stdout)
        lines = run(*args).stdout.decode().splitlines()
        scope = data["scope"]
        assert lines[0] == (f"By command | Source: {scope['source']} | Session: {scope['session']} | "
                            f"Search: {scope['search']} | Period: {data['period']}")
        streaks = "--failure-streaks" in args
        if streaks:
            assert "2+ consecutive known failures" in data["streak_definition"]
            assert data["order"] == "Streak calls descending, then calls descending, then command name"
            assert lines.pop(1) == f"{data['streak_definition']}. {data['order']}."
        expected = [data["summary"], *data["by_command"]]
        assert len(lines) == len(expected) + 1
        for line, row in zip(lines[1:], expected):
            def value(key, unit=""):
                return "unavailable" if row[key] is None else f"{row[key]}{unit}"

            expected_line = (
                f"{row.get('command', 'All commands')} calls={row['calls']} known={row['known_outcomes']} "
                f"failed={value('failed')} timed={row['timed']} total={value('total_elapsed_ms', 'ms')} "
                f"mean={value('mean_elapsed_ms', 'ms')}")
            if streaks:
                s = row["failure_streaks"]
                total = "unavailable" if s["total_elapsed_ms"] is None else f"{s['total_elapsed_ms']}ms"
                expected_line += (f" | runs={s['runs']} streak_calls={s['calls']} "
                                  f"streak_timed={s['timed']} streak_total={total}")
            assert " ".join(line.split()) == expected_line, line
        return data

    def metrics(calls, known, failed, timed, total, mean):
        return dict(calls=calls, known_outcomes=known, failed=failed, timed=timed,
                    total_elapsed_ms=total, mean_elapsed_ms=mean)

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
    exercise_streaks(Path(env["AITM_HOME"]), run, report, metrics)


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
    assert summary("PRIVATE_EMPTY")["failure_streaks"] == streaks()
    data = report(flag, "--session", "PRIVATE_RUNS")
    assert [row["command"] for row in data["by_command"]] == ["cargo test", "git status", "npm test", "rg"]
    assert [row["failure_streaks"] for row in data["by_command"]] == [
        streaks(1, 3, 2, 9000), streaks(1, 2), streaks(1, 2, 2, 0), streaks()]
    assert data["summary"]["failure_streaks"] == streaks(3, 7, 4, 9000)
    print("Passed streak boundaries, scope, maximal runs, ordering, zero vs missing timing, privacy "
          "and incompatible options in text and JSON.", flush=True)
