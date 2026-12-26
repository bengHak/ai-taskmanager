"""Compare the session breakdown with raw calls and the v0.1.98 CLI."""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import sqlite3
import time

from command_stats import command_checks, outcomes


# Text and JSON pairs from the published v0.1.98 CLI for ordinary, model,
# and model + outcomes reports. Normalize only the Windows line endings.
BASELINE = [
    "1bd54f74b3dc1112ba15855316744cf2804bfe8a2cc12bf28d3e8e30ddf595d8",
    "08301a43f5ee86254f9325e9a3b3104c75ca8e58621f39f83d1a48f889ba09e4",
    "039f10bca7ff8eb68f307dc5adadef2b47be8b9cfda821fd2b9a41e725282ba3",
    "c2dfc0111e8def3e715e09a165e3fb25a8010412d424999c7e6e88e486ec9ade",
    "3a8b3f456ba9f8ad2b5fe56f66bd0ffb73034bb58d3d02d3dd31efb1d2f77a3d",
    "e2dee7d0a7d6b840c3344d2690bead36b82097ff2776e920c84228bde65fd0f5",
]


def exercise_command_sessions(cli, env, baseline=False):
    run, report, metrics = command_checks(cli, env)
    dbpath = Path(env["AITM_HOME"]) / "events.sqlite3"
    scope = ("--source", "Codex", "--model", "orbit", "--since", "1h")
    mode = ("--stats", "--by-command")
    flag = "--by-session"
    assert (flag.encode() in run("--help").stdout) != baseline
    now = int(time.time() * 1000)
    for swap in (False, True):
        rows = []
        for i in range(204):
            sid = ("sample-A", "sample-B")[(i % 2) ^ swap]
            ms = 20 if i < 200 else [8300, 400, None, 0][i - 200]
            failed = i in (200, 202)
            start = now - 180000 + i  # Spans overlap. The wall clock covers only 8500 ms.
            rows.append((sid, f"PRIVATE_CALL_{i}", i, "failed" if failed else "completed", start,
                         start + ms if ms is not None else None, ms, now, failed))
        with closing(sqlite3.connect(dbpath)) as db, db:
            db.executemany("""INSERT INTO tool_calls
                (source,session_id,call_uid,seq,tool_name,canonical_name,category,target_summary,status,
                 started_at,ended_at,duration_ms,model,origin,error_summary,updated_at,command_label,command_failed)
                VALUES ('Codex',?,?,?,'exec_command','shell','shell','PRIVATE_PAYLOAD',?,?,?,?,'orbit',
                        'transcript','PRIVATE_OUTPUT',?,'cargo test',?)""", rows)
        pages = [json.loads(run(*scope, "--oldest", "--limit", "200", "--offset", offset, "--json").stdout)["items"]
                 for offset in ("0", "200")]
        assert list(map(len, pages)) == [200, 4]
        keys = ("session_id", "call_uid", "seq", "status", "started_at", "ended_at", "duration_ms")
        assert [tuple(c.get(k) for k in keys) for p in pages for c in p] == [r[:7] for r in rows]
        raw = [run(*mode, *scope, *opts, *fmt).stdout.replace(b"\r\n", b"\n")
               for opts in ((), ("--by-model",), ("--by-model", "--outcomes")) for fmt in ((), ("--json",))]
        assert [hashlib.sha256(r).hexdigest() for r in raw] == BASELINE, raw
        total = metrics(204, 204, 2, 203, 12700, 62)
        assert json.loads(raw[3])["summary"] == total
        a, b = rows[200][0], rows[201][0]
        if baseline:
            rejected = run(*mode, flag, *scope, check=False)
            assert rejected.returncode and not rejected.stdout and b"unknown tool-calls option" in rejected.stderr
        else:
            slow = dict(provider="Codex", session_id=a, **metrics(102, 102, 2, 101, 10300, 101))
            fast = dict(provider="Codex", session_id=b, **metrics(102, 102, 0, 102, 2400, 23))
            timed = report(*scope, flag, "--latency")["by_command"][0]["by_session"]
            assert timed == [dict(row, p50_elapsed_ms=20, p95_elapsed_ms=20) for row in (slow, fast)]
            for opts in ((), ("--outcomes",)):
                if opts:
                    slow["outcomes"] = outcomes((100, 100, 2000), (2, 1, 8300))
                    fast["outcomes"] = outcomes((102, 102, 2400))
                    total["outcomes"] = outcomes((202, 202, 4400), (2, 1, 8300))
                data = report(*scope, flag, *opts)
                assert data["summary"] == total and data["period"] == "1h"
                assert data["by_command"] == [dict(command="cargo test", by_session=[slow, fast], **total)], data
            filtered = report(*scope, flag, "--session", a, "--search", "CARGO TEST", "--outcomes")
            assert filtered["by_command"][0]["by_session"] == [slow]
        print(f"Command sessions {'v0.1.98 baseline' if baseline else 'text + JSON with and without outcomes'}, "
              f"1h Codex orbit cargo test 200+4, 2 failed, 203 timed, 12700 ms cumulative, 62 ms mean. "
              f"Fixture {a} 2 failed/10300 ms, {b} 0 failed/2400 ms. Six v0.1.98 digests matched.", flush=True)
        with closing(sqlite3.connect(dbpath)) as db, db:
            db.execute("DELETE FROM tool_calls WHERE source='Codex' AND model='orbit' AND session_id IN "
                       "('sample-A','sample-B')")

    if baseline:
        return
    exercise_session_latency(dbpath, report, metrics)
    for args in [(), ("--stats",), ("--by-command",), (*mode, "--latency", "--outcomes"), (*mode, "--failure-streaks"),
                 (*mode, "--by-model"), (*mode, "--canonical"), (*mode, "--ingest"), (*mode, "--limit", "1")]:
        bad = run(flag, *args, "--json", check=False)
        assert bad.returncode and not bad.stdout and b"--" in bad.stderr

    def reference(source, sid):
        pair = json.dumps([source, sid], ensure_ascii=False, separators=(",", ":")).encode()
        return hashlib.sha256(pair).hexdigest()[:24]

    uuid = "63248c75-3f21-4d81-a010-6800c6c036c9"
    private = ["/PRIVATE/path", "PRIVATE\x1b[2J", "sk-proj-PRIVATE-token", "PRIVATE\u202e", "PRIVATE ARG",
               "a" * 32 + "PRIVATE-1", "a" * 32 + "PRIVATE-2"]
    extra = [("Codex", sid, "orbit", "rg", 0) for sid in private + ["", "  ", "unreported", uuid]]
    extra += [("Codex", uuid, "Orbit", "rg", 32), ("Claude Code", uuid, "orbit", "rg", 50),
              ("Codex", private[0], "orbit", "", None), ("PRIVATE_SOURCE", "sample-A", "orbit", "rg", None),
              ("Other #1", "sample-A", "orbit", "rg", None)]  # A source matching its alias stays private.
    with closing(sqlite3.connect(dbpath)) as db, db:
        db.executemany("""INSERT INTO tool_calls
            (source,session_id,call_uid,tool_name,canonical_name,category,target_summary,status,started_at,ended_at,
             duration_ms,model,origin,updated_at,command_label)
            VALUES (?,?,?,'exec_command','shell','shell','PRIVATE_EDGE','interrupted',?,?,9999,?,'transcript',?,?)""",
            [(source, sid, f"PRIVATE_EDGE_{i}", now-60000, None if ms is None else now-60000+ms, model, now, label)
             for i, (source, sid, model, label, ms) in enumerate(extra)])
    edge = (flag, "--search", "PRIVATE_EDGE", "--since", "1h")
    groups, other = report(*edge)["by_command"]
    assert groups["command"] == "rg" and other["command"] == "Unclassified"
    rows = groups["by_session"]
    assert rows[:2] == [dict(provider="Claude Code", session_id=uuid, **metrics(1, 0, None, 1, 50, 50)),
                        dict(provider="Codex", session_id=uuid, **metrics(2, 0, None, 2, 32, 16))]
    assert rows[2:4] == [dict(provider="Codex", session_id=None, **metrics(2, 0, None, 2, 0, 0)),
                         dict(provider="Codex", session_id="unreported", **metrics(1, 0, None, 1, 0, 0))]
    assert [r["session_ref"] for r in rows[4:-2]] == sorted(reference("Codex", sid) for sid in private)
    assert rows[-2:] == [dict(provider=f"Other #{i}", session_ref=reference(source, "sample-A"),
                             **metrics(1, 0, None, 0, None, None))
                        for i, source in enumerate(("Other #1", "PRIVATE_SOURCE"), 1)]
    assert other["by_session"] == [dict(provider="Codex", session_ref=reference("Codex", private[0]),
                                        **metrics(1, 0, None, 0, None, None))]
    timed, untimed = report(*edge, "--latency")["by_command"]
    for row, original in zip(timed["by_session"] + untimed["by_session"], rows + other["by_session"], strict=True):
        # Every measured span is zero except the two UUID groups. Stored durations are stale.
        p50 = 50 if original["provider"] == "Claude Code" else 0
        p95 = 32 if original["timed"] == 2 and original.get("session_id") == uuid else p50
        assert row == dict(original, p50_elapsed_ms=p50 if original["timed"] else None,
                           p95_elapsed_ms=p95 if original["timed"] else None), row
    assert report(*edge, "--source", "Codex", "--model", "Orbit")["summary"] == metrics(1, 0, None, 1, 32, 32)
    assert report(*edge, "--model", "ORBIT")["by_command"] == []
    with closing(sqlite3.connect(dbpath)) as db, db:
        db.execute("UPDATE tool_calls SET started_at=? WHERE target_summary='PRIVATE_EDGE' AND model='Orbit'",
                   (now - 3700000,))
    assert report(*edge, "--model", "Orbit")["by_command"] == []
    assert report(flag, "--since", "24h", "--model", "Orbit")["summary"]["calls"] == 1
    with closing(sqlite3.connect(dbpath)) as db, db:
        db.execute("DELETE FROM tool_calls WHERE target_summary='PRIVATE_EDGE'")
    print("Session grouping passed source collisions, model changes, missing and private IDs, exact filters, "
          "overlap, zero vs unavailable timing, ignored stored duration, and invalid options.", flush=True)


def exercise_session_latency(database, report, metrics):
    """Move the long waits between sessions while preserving the model distribution."""
    now = int(time.time() * 1000)
    args = ("--by-session", "--latency", "--since", "1h")
    for steady, variable in [("sample-A", "sample-B"), ("sample-B", "sample-A")]:
        samples = [(steady, 200)] * 20 + [(variable, 100)] * 18 + [(variable, 1100)] * 2
        with closing(sqlite3.connect(database)) as db, db:
            db.executemany("""INSERT INTO tool_calls
                (source,session_id,call_uid,tool_name,canonical_name,category,target_summary,status,
                 started_at,ended_at,duration_ms,model,origin,updated_at,command_label,command_failed)
                VALUES ('Codex',?,?,'exec_command','shell','shell','PRIVATE_ARG','completed',
                        ?,?,?,'orbit','transcript',?,'cargo test',0)""",
                [(sid, f"PRIVATE_{i}", now-60000+i, now-60000+i+ms, ms, now)
                 for i, (sid, ms) in enumerate(samples)])

        data = report(*args)
        assert data["period"] == "1h" and data["summary"] == metrics(40, 40, 0, 40, 8000, 200)
        command, = data["by_command"]
        groups = command.pop("by_session")
        aggregate = dict(**data["summary"], p50_elapsed_ms=200, p95_elapsed_ms=200)
        assert command == dict(command="cargo test", **aggregate)
        model = report("--by-model", "--latency", "--since", "1h")
        assert model["by_command"][0].pop("by_model") == [dict(provider="Codex", model="orbit", **aggregate)]
        assert model == data
        assert groups == [dict(provider="Codex", session_id=sid, **metrics(20, 20, 0, 20, 4000, 200),
                               p50_elapsed_ms=200 if sid == steady else 100,
                               p95_elapsed_ms=200 if sid == steady else 1100)
                          for sid in ("sample-A", "sample-B")], groups
        filtered = report(*args, "--source", "Codex", "--model", "orbit", "--session", variable,
                          "--search", "CARGO TEST")
        assert filtered["by_command"][0]["by_session"] == [r for r in groups if r["session_id"] == variable]
        assert report(*args, "--model", "Orbit")["by_command"] == []
        print(f"Command session latency text + JSON, cargo test 1h, orbit 40 timed, mean/P50/P95 200/200/200 ms. "
              f"20 timed per session, {steady} 200/200/200 ms, {variable} 200/100/1100 ms.", flush=True)
        with closing(sqlite3.connect(database)) as db, db:
            db.execute("DELETE FROM tool_calls WHERE source='Codex' AND model='orbit' AND session_id IN "
                       "('sample-A','sample-B')")
