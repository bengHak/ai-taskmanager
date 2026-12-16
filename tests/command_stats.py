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

    assert b"--by-command" in run("--help").stdout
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
        expected = [data["summary"], *data["by_command"]]
        assert len(lines) == len(expected) + 1
        for line, row in zip(lines[1:], expected):
            def value(key, unit=""):
                return "unavailable" if row[key] is None else f"{row[key]}{unit}"

            assert " ".join(line.split()) == (
                f"{row.get('command', 'All commands')} calls={row['calls']} known={row['known_outcomes']} "
                f"failed={value('failed')} timed={row['timed']} total={value('total_elapsed_ms', 'ms')} "
                f"mean={value('mean_elapsed_ms', 'ms')}"), line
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
