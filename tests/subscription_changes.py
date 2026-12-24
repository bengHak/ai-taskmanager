"""Verify Codex CLI baselines using the same provider and store as the running collector."""
from contextlib import closing
from datetime import datetime
import json
from pathlib import Path
import re
import sqlite3
import subprocess
import time


def exercise_subscription_changes(cli, env):
    now = int(time.time())
    identity = dict(userId="fixture-user", account=dict(type="chatgpt", planType="pro",
                    workspaceName="fixture-workspace"), workspaceRouting=dict(chatgptAccountId="fixture-route"))
    short = dict(windowDurationMins=300, resetsAt=now + 7200, usedPercent=45)
    week = dict(windowDurationMins=10080, resetsAt=now + 86400, usedPercent=60)
    bucket = dict(limitId="fixture-limit", limitName="Shared", primary=short, secondary=week,
                  credits=dict(balance="12.34"))
    response = dict(identity=identity, rateLimits=bucket, rateLimitResetCredits=dict(availableCount=0, credits=[]))
    command = [cli, "usage", "subscriptions", "--provider", "codex"]
    assert b"first check sets a baseline" in subprocess.check_output([*command, "--help"], env=env, timeout=10)

    def run(*args, **overrides):
        settings = dict(env, TEST_SUBSCRIPTION=json.dumps(dict(response, **overrides)), TZ="Asia/Seoul")
        result = subprocess.run([*command, *args], env=settings, capture_output=True, check=True, timeout=20)
        raw = (result.stdout + result.stderr).decode()
        assert all(secret not in raw for secret in ["fixture-", "account_key", env["AITM_HOME"], *keys])
        return result.stdout.decode()

    def report(*args, **overrides):
        doc = json.loads(run("--json", *args, **overrides))
        section, = doc["providers"]
        assert doc["version"] == 1 and section["provider"] == "codex" and not section["failure"]
        return section["reported"]

    def unavailable(*args, **overrides):
        windows = report(*args, **overrides)["windows"]
        assert windows and all(w["observed_change"] is None for w in windows), windows

    keys = []
    with closing(sqlite3.connect(Path(env["AITM_HOME"]) / "events.sqlite3", isolation_level=None)) as db:
        def rows():
            return dict(db.execute("SELECT account_key, duration_minutes FROM quota_snapshots "
                                   "WHERE provider='codex' AND scope='cli:codex:v1'"))

        before = rows()
        unavailable()
        keys = list(rows().keys() - before.keys())
        assert len(keys) == 2 and all(re.fullmatch("[0-9a-f]{64}", k) for k in keys)
        assert sorted(rows()[k] for k in keys) == [300, 10080]
        assert "fixture-" not in str(db.execute("SELECT * FROM quota_snapshots").fetchall())
        print("Codex CLI first check: 5h 45%, weekly 60%, both changes unavailable, two opaque baselines.", flush=True)

        def age():
            # Only move the synthetic checks in time. The CLI wrote both values and identities.
            at = int(time.time()) - 1800
            db.execute("UPDATE quota_snapshots SET observed_at_sec=? WHERE account_key IN (?,?)", (at, *keys))
            return at

        at = age()
        short["usedPercent"] = 60
        text = run()
        assert text.count("60.0% used (40.0% remaining) (measured)") == 2
        assert "banked resets: 0" in text and "extra credits: 12.34" in text
        assert text.count("scheduled reset:") == 2 and text.count("+09:00") >= 3
        checked = re.search(r"provider last checked: (.*? \+09:00)", text)[1]
        elapsed = int(datetime.strptime(checked, "%Y-%m-%d %H:%M:%S %z").timestamp()) - at
        assert 1800 <= elapsed < 1820
        interval = "30 min" + (f" {elapsed - 1800} s" if elapsed > 1800 else "")
        changes = [line.strip() for line in text.splitlines() if "observed change:" in line]
        assert changes == [f"observed change: +15 pp over {interval} (from 45% used)",
                           f"observed change: 0 pp over {interval} (from 60% used)"], changes
        print(f"Codex CLI at 60/40 each: 5h {changes[0]}, weekly {changes[1]}.", flush=True)

        at = age()
        short["usedPercent"] = 65
        # A failed write must roll back the whole check. The next successful
        # check should still compare against 60%, including after filtering.
        db.execute("CREATE TRIGGER refuse_baseline BEFORE INSERT ON quota_snapshots "
                   "BEGIN SELECT RAISE(ABORT, 'unavailable'); END")
        try:
            failed = run()
            assert failed.count("observed change: unavailable") == 2
            assert "65.0% used (35.0% remaining)" in failed and "extra credits: 12.34" in failed
        finally:
            db.execute("DROP TRIGGER refuse_baseline")
        for window, duration, points in [("5h", 300, 5), ("weekly", 10080, 0)]:
            current = report("--window", window)
            w, = current["windows"]
            assert w["duration_minutes"] == duration
            assert w["observed_change"] == dict(previous_checked_at=at, previous_used_percent=60,
                                                elapsed_seconds=current["checked_at"] - at,
                                                percentage_points=points), w

        age()
        only_short = ("--window", "5h")
        for changed in [dict(identity, userId="fixture-other"),
                        dict(identity, workspaceRouting=dict(chatgptAccountId="fixture-new-route")),
                        dict(identity, account=dict(identity["account"], workspaceName="fixture-other")),
                        dict(identity, account=dict(identity["account"], planType="plus")),
                        dict(identity, account=dict(identity["account"], planType=None)),
                        dict(identity, userId=None)]:
            unavailable(*only_short, identity=changed)
        unavailable(*only_short, identity_after=dict(identity, account=dict(identity["account"], planType="plus")))
        for different in [dict(bucket, limitId="fixture-new-limit"), dict(bucket, limitId=None),
                          dict(bucket, secondary=short), dict(bucket, primary=dict(short, stale=True)),
                          dict(bucket, primary=dict(short, resetsAt=None)), dict(bucket, planType="plus")]:
            unavailable(*only_short, rateLimits=different)
        unavailable(*only_short, rateLimitsByLimitId={"fixture-limit": dict(bucket, primary=dict(short, usedPercent=12))})
        # A one-second drift, even inside the desktop rounding tolerance, starts a new baseline.
        unavailable(*only_short, rateLimits=dict(bucket, primary=dict(short, resetsAt=short["resetsAt"] + 1)))
        print("Codex CLI verified JSON, window filter isolation, account, routing, workspace, plan, raw limit, "
              "duplicate, stale, missing, failed-write and exact-reset boundaries without exposing identifiers.", flush=True)
