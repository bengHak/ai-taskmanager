"""Verify Codex CLI baselines using the same provider and store as the running collector."""
from contextlib import closing
from datetime import datetime
import json
import math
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
    help_text = subprocess.check_output([*command, "--help"], env=env, timeout=10)
    assert b"first check sets a baseline" in help_text and b"30 minutes" in help_text and b"pp/h" in help_text
    assert b"even budget" in help_text and b"provider limit" in help_text and b"forecast" in help_text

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
        assert windows and all(w["observed_change"] is None and w["even_budget"] is None for w in windows), windows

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

        def age(seconds=1800):
            # Only move the synthetic checks in time. The CLI wrote both values and identities.
            at = int(time.time()) - seconds
            db.execute("UPDATE quota_snapshots SET observed_at_sec=? WHERE account_key IN (?,?)", (at, *keys))
            return at

        def check_change(current, window, at, previous, points):
            elapsed = current["checked_at"] - at
            change = window["observed_change"].copy()
            rate = change.pop("percentage_points_per_hour")
            assert change == dict(previous_checked_at=at, previous_used_percent=previous,
                                  elapsed_seconds=elapsed, percentage_points=points), change
            if elapsed < 1800:
                assert rate is None and window["even_budget"] is None
            else:
                assert math.isclose(rate, points * 3600 / elapsed), rate
                left = window["resets_at"] - current["checked_at"]
                budget = window["remaining_percent"] * 3600 / left
                relation = "below" if rate < budget else "above" if rate > budget else "equal"
                comparison = window["even_budget"]
                assert comparison["seconds_until_reset"] == left and comparison["observed_vs_budget"] == relation
                assert math.isclose(comparison["percentage_points_per_hour"], budget), comparison
            return rate

        def baseline(minutes, reset_seconds):
            # Recreate the same two synthetic RPC readings for each format and interval.
            db.execute("DELETE FROM quota_snapshots WHERE account_key IN (?,?)", keys)
            short.update(usedPercent=45, resetsAt=int(time.time()) + reset_seconds)
            unavailable()
            at = age(minutes * 60)
            short["usedPercent"] = 60
            return at

        for minutes, hours, relation in [(30, 2, "above"), (60, 2, "below"), (60, 4, "above"), (90, 2, "below")]:
            at = baseline(minutes, hours * 3600)
            text = run()
            assert text.count("60.0% used (40.0% remaining) (measured)") == 2
            assert "banked resets: 0" in text and "extra credits: 12.34" in text
            assert text.count("scheduled reset:") == 2 and text.count("+09:00") >= 3
            checked = re.search(r"provider last checked: (.*? \+09:00)", text)[1]
            elapsed = int(datetime.strptime(checked, "%Y-%m-%d %H:%M:%S %z").timestamp()) - at
            assert minutes * 60 <= elapsed < minutes * 60 + 20
            interval = f"{minutes} min" + (f" {elapsed % 60} s" if elapsed % 60 else "")
            average = f"{15 * 3600 / elapsed:.2f}".rstrip("0").rstrip(".")
            changes = [line.strip() for line in text.splitlines() if "observed change:" in line]
            assert changes == [
                f"observed change: +15 pp over {interval} (from 45% used), interval average: {average} pp/h",
                f"observed change: 0 pp over {interval} (from 60% used), interval average: 0 pp/h",
            ], changes
            budgets = [line.strip() for line in text.splitlines() if "even budget:" in line]
            assert text.count("neither a provider limit nor a forecast") == 1
            left = short["resetsAt"] - (at + elapsed)
            expected = f"{40 * 3600 / left:.2f}".rstrip("0").rstrip(".")
            assert len(budgets) == 2 and budgets[0].startswith(f"even budget: {expected} pp/h (40 pp over ")
            assert budgets[0].endswith(f"observed average is {relation} budget"), budgets
            assert budgets[1].endswith("observed average is below budget"), budgets
            print(f"Codex CLI at 60/40 each: 5h {changes[0]}, {budgets[0]}. Weekly {changes[1]}, {budgets[1]}.", flush=True)

            at = baseline(minutes, hours * 3600)
            current = report()
            five, weekly = current["windows"]
            assert all(w["remaining_percent"] == 40 for w in (five, weekly))
            rate = check_change(current, five, at, 45, 15)
            assert check_change(current, weekly, at, 60, 0) == 0
            assert five["even_budget"]["observed_vs_budget"] == relation
            print(f"Codex CLI JSON: 45% to 60% in {current['checked_at'] - at}s, "
                  f"5h {rate:g} pp/h {relation} {five['even_budget']['percentage_points_per_hour']:g} pp/h, "
                  "weekly 0 pp/h.", flush=True)

        at = age()
        short["usedPercent"] = 65
        # A failed write must roll back the whole check. The next successful
        # check should still compare against 60%, including after filtering.
        db.execute("CREATE TRIGGER refuse_baseline BEFORE INSERT ON quota_snapshots "
                   "BEGIN SELECT RAISE(ABORT, 'unavailable'); END")
        try:
            failed = run()
            assert failed.count("observed change: unavailable") == 2
            assert failed.count("even budget: unavailable") == 2
            assert "65.0% used (35.0% remaining)" in failed and "extra credits: 12.34" in failed
        finally:
            db.execute("DROP TRIGGER refuse_baseline")
        for window, duration, points in [("5h", 300, 5), ("weekly", 10080, 0)]:
            current = report("--window", window)
            w, = current["windows"]
            assert w["duration_minutes"] == duration
            check_change(current, w, at, 60, points)

        only_short = ("--window", "5h")
        at = age(60)
        short["usedPercent"] = 66
        current = report(*only_short)
        assert check_change(current, current["windows"][0], at, 65, 1) is None
        age(60)
        text = run(*only_short)
        assert "0 pp over 1 min" in text and "interval average: unavailable (minimum 30 min)" in text
        assert "even budget: unavailable" in text
        age(-60)
        unavailable(*only_short)
        age()
        unavailable(rateLimits=dict(bucket, primary=dict(short, windowDurationMins=360), secondary=None))
        unavailable(*only_short, rateLimits=dict(bucket, primary=None, secondary=short))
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
                          dict(bucket, primary=dict(short, usedPercent=None)),
                          dict(bucket, primary=dict(short, resetsAt=now - 1)),
                          dict(bucket, primary=dict(short, resetsAt=None)), dict(bucket, planType="plus")]:
            unavailable(*only_short, rateLimits=different)
        unavailable(*only_short, rateLimitsByLimitId={"fixture-limit": dict(bucket, primary=dict(short, usedPercent=12))})
        # A one-second drift, even inside the desktop rounding tolerance, starts a new baseline.
        unavailable(*only_short, rateLimits=dict(bucket, primary=dict(short, resetsAt=short["resetsAt"] + 1)))
        week["usedPercent"] = 100
        at = baseline(60, 50)
        current = report()
        five, weekly = current["windows"]
        check_change(current, five, at, 45, 15)
        assert 0 < five["even_budget"]["seconds_until_reset"] <= 50
        check_change(current, weekly, at, 100, 0)
        assert weekly["even_budget"]["observed_vs_budget"] == "equal"
        assert weekly["even_budget"]["percentage_points_per_hour"] == 0
        baseline(60, 50)
        text = run()
        assert "even budget: 0 pp/h (0 pp over " in text and "observed average is equal to budget" in text
        assert re.search(r"40 pp over \d+ s to reset", text)
        print("Codex CLI verified sub-minute reset and weekly zero observed equal to zero budget.", flush=True)
        print("Codex CLI verified JSON, window filter isolation, account, routing, workspace, plan, raw limit, "
              "short and reversed intervals, duplicate, stale, missing, failed-write and exact-reset boundaries "
              "without exposing identifiers.", flush=True)
