"""Verify Codex CLI baselines using the same provider and store as the running collector."""
from contextlib import closing
from datetime import datetime, timedelta, timezone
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

    assert b"limit outlook" in help_text and b"observed pace" in help_text
    assert b"estimated gap from 100% to scheduled reset" in help_text
    gap_label = "estimated gap from 100% to reset: "

    def run(*args, **overrides):
        settings = dict(env, TEST_SUBSCRIPTION=json.dumps(dict(response, **overrides)), TZ="Asia/Seoul")
        result = subprocess.run([*command, *args], env=settings, capture_output=True, check=True, timeout=20)
        raw = (result.stdout + result.stderr).decode()
        assert all(secret not in raw for secret in ["fixture-", "account_key", env["AITM_HOME"], *keys])
        return result.stdout.decode()

    count_key = "banked_resets_expiring_by_estimate"
    window_label = "banked resets expiring by estimated 100%: "
    count_label = "banked resets expiring by that estimate: "

    def report(*args, **overrides):
        doc = json.loads(run("--json", *args, **overrides))
        section, = doc["providers"]
        assert doc["version"] == 1 and section["provider"] == "codex" and not section["failure"]
        outlook = section["reported"]["limit_outlook"]
        if outlook["status"] != "estimated":
            assert outlook[count_key] is None, outlook
        for w in section["reported"]["windows"]:
            gap = w["reset_gap"]
            if gap["status"] == "estimated":
                assert gap["seconds"] == w["resets_at"] - gap["estimated_at"] > 0
            else:
                assert gap[count_key] is None, gap
                assert "estimated_at" not in gap
                assert gap["seconds"] == (0 if gap["status"] == "no_crossing_before_reset" else None)
        return section["reported"]

    def unavailable(*args, **overrides):
        current = report(*args, **overrides)
        windows = current["windows"]
        if not any(w["used_percent"] == 100 for w in windows):
            assert current["limit_outlook"]["status"] == "unavailable", current
        for w in windows:
            gap = w["reset_gap"]
            assert gap["seconds"] is None and "estimated_at" not in gap
            assert gap["status"] == ("reached" if w["used_percent"] == 100 else "unavailable"), gap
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
            assert failed.count(gap_label + "unavailable") == 2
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
        assert current["limit_outlook"]["status"] == "reached"
        baseline(60, 50)
        text = run()
        assert "even budget: 0 pp/h (0 pp over " in text and "observed average is equal to budget" in text
        assert re.search(r"40 pp over \d+ s to reset", text)
        print("Codex CLI verified sub-minute reset and weekly zero observed equal to zero budget.", flush=True)
        print("Codex CLI verified JSON, window filter isolation, account, routing, workspace, plan, raw limit, "
              "short and reversed intervals, duplicate, stale, missing, failed-write and exact-reset boundaries "
              "without exposing identifiers.", flush=True)

        def seed_pair(a, b, *, seconds=1800, short_left=15600, week_left=86400):
            db.execute("DELETE FROM quota_snapshots WHERE account_key IN (?,?)", keys)
            stamp = int(time.time())
            short.update(usedPercent=a, resetsAt=stamp + short_left)
            week.update(usedPercent=b, resetsAt=stamp + week_left)
            first = report()["limit_outlook"]
            assert first["status"] == "unavailable" and first["assessed_windows"] == 0, first
            short["usedPercent"] = week["usedPercent"] = 60
            return age(seconds)

        def local(at):
            stamp = datetime.fromtimestamp(at, timezone(timedelta(hours=9)))
            return f"{stamp:%Y-%m-%d %H:%M:%S} +09:00"

        # The packaged CLI uses a real clock. Prefer exact whole hours, but
        # validate elapsed seconds even if a slow runner crosses a second.
        for hours in [(3, 4), (4, 3)]:
            for mode in ("text", "JSON"):
                for _ in range(3):
                    at = seed_pair(50, 50, short_left=hours[0]*3600, week_left=hours[1]*3600)
                    if mode == "text":
                        text = run()
                        stamp = re.search(r"provider last checked: (.*? [+]09:00)", text)[1]
                        checked = int(datetime.strptime(stamp, "%Y-%m-%d %H:%M:%S %z").timestamp())
                    else:
                        current = report()
                        checked = current["checked_at"]
                    if checked == at + 1800 == short["resetsAt"] - hours[0]*3600:
                        break
                estimate = checked + 4*(checked-at)
                gaps = [w["resetsAt"] - estimate for w in (short, week)]
                assert 7200 <= estimate - checked < 7280
                assert all(0 <= (h-2)*3600 - gap < 120 for h, gap in zip(hours, gaps))
                if mode == "text":
                    assert text.count("40.0% remaining") == 2
                    for label, gap, w in zip(("5h", "weekly"), gaps, (short, week)):
                        block = text.split(f"[Shared · {label}] reported: ")[1].split("    local collection:")[0]
                        h, rest = divmod(gap, 3600)
                        mins, secs = divmod(rest, 60)
                        length = " ".join(f"{n} {unit}" for n, unit in [(h, "h"), (mins, "min"), (secs, "s")] if n)
                        assert gap_label + f"{length} if the observed pace continues (100% at {local(estimate)})" in block, block
                        assert f"scheduled reset: {local(w['resetsAt'])}" in block
                else:
                    outlook = current["limit_outlook"]
                    assert len(outlook["windows"]) == 2 and outlook["estimated_at"] == estimate
                    assert outlook["timezone"] == "Asia/Seoul" and outlook[count_key] == 0
                    for w, minutes, gap in zip(current["windows"], (300, 10080), gaps):
                        assert w["duration_minutes"] == minutes and w["remaining_percent"] == 40
                        check_change(current, w, at, 50, 10)
                        assert w["reset_gap"] == dict(status="estimated", basis="observed_pace",
                            banked_resets_expiring_by_estimate=0, estimated_at=estimate,
                            estimated_at_local=local(estimate), seconds_from_check=estimate-checked,
                            seconds=gap, resets_at_local=local(w["resets_at"])), w
                print(f"Codex reset gaps {mode}, 5h/weekly, 40% remaining, {36000/(checked-at):g} pp/h, "
                      f"resets +{hours[0]}h/+{hours[1]}h, both estimates +{estimate-checked}s, gaps {gaps} s.", flush=True)

        # Hold the provider balance, nearest expiry, daily count and both
        # scheduled comparisons fixed while crossing the first estimate.
        start = int(time.time())

        def credit(minutes):
            return dict(status="available", resetType="normal", id=f"fixture-{minutes}",
                        expiresAt=start + minutes * 60 if minutes is not None else None)

        def check_expiries(minutes, expected, counts, *, window=None, tied=False, stale=False, missing=False):
            bank = dict(availableCount=2, credits=[credit(-1), *(credit(m) for m in minutes)])
            if stale:
                bank["freshness"] = dict(stale=True)
            if missing:
                bank = None
            args = ["--window", window] if window else []
            prior = 50 if tied else 55
            seed_pair(50, prior)
            text = run(*args, rateLimitResetCredits=bank)
            value = str(expected) if expected is not None else "unavailable"
            line = count_label + value
            assert [row.strip() for row in text.splitlines() if count_label in row] == [line], text
            assert "if the observed pace continues" in text
            assert text.count("] resets ") == (2 if tied else 1)
            seed_pair(50, prior)
            current = report(*args, rateLimitResetCredits=bank)
            outlook = current["limit_outlook"]
            assert outlook["status"] == "estimated" and outlook[count_key] == expected, outlook
            assert [w["reset_gap"][count_key] for w in current["windows"]] == counts, current
            for w, count in zip(current["windows"], counts):
                label = "5h" if w["duration_minutes"] == 300 else "weekly"
                block = text.split(f"[Shared · {label}] reported: ")[1].split("    local collection:")[0]
                value = str(count) if count is not None else "unavailable"
                assert [row.strip() for row in block.splitlines() if window_label in row] == [window_label + value], block
                horizon = 7200 if tied or label == "5h" else 14400
                assert horizon <= w["reset_gap"]["seconds_from_check"] < horizon + 160
            seconds = 14400 if window == "weekly" else 7200
            assert seconds <= outlook["seconds_from_check"] < seconds + 160, outlook
            assert len(outlook["windows"]) == (2 if tied else 1)
            if expected is not None:
                assert current["banked_resets"] == current["banked_resets_expiring_next_24h"] == 2
                assert current["next_banked_expiry"]["expires_at"] == start + minutes[0] * 60
                assert f"next banked reset expiry: {local(start + minutes[0]*60)} · 1 (#2)" in text
                assert "banked resets expiring in the next 24 hours: 2" in text
                if minutes == (60, 300):
                    assert "banked resets expiring before reset: 1 (#2)" in text
                    assert "banked resets expiring before reset: 2 (#2, #3)" in text
                else:
                    assert text.count("banked resets expiring before reset: 2 (#2, #3)") == (1 if window else 2)
            print(f"Codex {window or 'all'} {minutes} min, tied={tied}, stale={stale}, "
                  f"estimate +{outlook['seconds_from_check']}s, text {line}, "
                  f"JSON {json.dumps({count_key: outlook[count_key]})}, window counts (text and JSON) {counts}", flush=True)

        check_expiries((60, 180), 1, [1, 2])
        check_expiries((60, 300), 1, [1, 1])
        check_expiries((60, 90), 2, [2, 2])
        check_expiries((60, 180), 1, [1, 1], tied=True)
        check_expiries((60, 180), 1, [1], window="5h")
        check_expiries((60, 180), 2, [2], window="weekly")
        check_expiries((180, 240), 0, [0, 2])
        check_expiries((60, None), None, [None, None])
        check_expiries((60, 180), None, [None, None], stale=True)
        check_expiries((60, 180), None, [None, None], missing=True)

        for a, b, expected in [(50, 55, [300]), (55, 50, [10080]), (50, 50, [300, 10080])]:
            at = seed_pair(a, b)
            current = report()
            checked = current["checked_at"]
            estimate = checked + 4 * (checked - at)
            assert 7200 <= estimate - checked < 7280
            outlook = current["limit_outlook"]
            assert outlook["status"] == "estimated" and outlook["timezone"] == "Asia/Seoul", outlook
            assert outlook["basis"] == "observed_pace" and outlook[count_key] == 0
            assert outlook["assessed_windows"] == outlook["selected_windows"] == 2
            assert outlook["checked_at_local"] == local(checked)
            assert outlook["estimated_at"] == estimate and outlook["estimated_at_local"] == local(estimate)
            assert outlook["seconds_from_check"] == estimate - checked
            assert [w["duration_minutes"] for w in outlook["windows"]] == expected, outlook
            for w in outlook["windows"]:
                reset = (short if w["duration_minutes"] == 300 else week)["resetsAt"]
                assert w["resets_at"] == reset and w["resets_at_local"] == local(reset)
                assert w["window_key"] == f'Shared:{w["duration_minutes"]}'
            for w, prior in zip(current["windows"], (a, b)):
                gap = w["reset_gap"]
                crossing = checked + (checked-at) * (40 // (60-prior))
                assert gap["estimated_at"] == crossing and gap["seconds"] == w["resets_at"] - crossing
            print(f"Codex outlook JSON: {a}/{b} to 60/60, {outlook}", flush=True)

            at = seed_pair(a, b)
            text = run()
            checked = int(datetime.strptime(re.search(r"provider last checked: (.*? \+09:00)", text)[1],
                                            "%Y-%m-%d %H:%M:%S %z").timestamp())
            header = text[text.index("limit outlook:"):text.index("extra credits:")].strip()
            assert f"earliest estimate if the observed pace continues: 100% at {local(checked + 4*(checked-at))}" in header
            assert "from provider check" in header and "2 of 2 selected windows assessed" in header
            assert header.count("] resets ") == len(expected)
            for duration in expected:
                win, label = (short, "5h") if duration == 300 else (week, "weekly")
                assert f'[Shared · {label}] resets {local(win["resetsAt"])}' in header
            print(f"Codex outlook text: {a}/{b} to 60/60, {header}", flush=True)

        seed_pair(50, 55)
        partial = report(rateLimits=dict(bucket, secondary=dict(week, usedPercent=None)))["limit_outlook"]
        assert partial["status"] == "estimated" and partial["assessed_windows"] == 1
        assert partial["selected_windows"] == 2 and partial["windows"][0]["duration_minutes"] == 300
        seed_pair(50, 55)
        text = run(rateLimits=dict(bucket, secondary=dict(week, stale=True)))
        assert text.count(gap_label + "unavailable") == 1
        assert "1 of 2 selected windows assessed" in text and "[Shared · 5h] resets" in text
        seed_pair(50, 55)
        filtered = report("--window", "weekly")["limit_outlook"]
        assert filtered["status"] == "estimated" and filtered["selected_windows"] == 1
        assert filtered["windows"][0]["duration_minutes"] == 10080 and 14400 <= filtered["seconds_from_check"] < 14560

        for a, b in [(60, 60), (59, 60)]:
            seed_pair(a, b, short_left=3600)
            current = report()
            outlook = current["limit_outlook"]
            for w in current["windows"]:
                assert w["reset_gap"]["status"] == "no_crossing_before_reset" and w["reset_gap"]["seconds"] == 0
            seed_pair(a, b, short_left=3600)
            assert run().count(gap_label + "none at the observed pace") == 2
            assert outlook["status"] == "no_crossing_before_reset" and outlook["windows"] == [], outlook
        seed_pair(0, 0)
        week["usedPercent"] = 0
        current = report()
        assert current["windows"][1]["observed_change"]["percentage_points_per_hour"] == 0
        assert current["limit_outlook"]["status"] == "estimated"
        assert current["limit_outlook"]["windows"][0]["duration_minutes"] == 300
        for changed in [dict(identity, userId="fixture-switched"),
                        dict(identity, account=dict(identity["account"], planType="team"))]:
            seed_pair(50, 55)
            assert report(identity=changed)["limit_outlook"]["status"] == "unavailable"
        seed_pair(50, 55)
        assert report(*only_short, rateLimits=dict(bucket, primary=dict(short, resetsAt=short["resetsAt"] + 1)))[
            "limit_outlook"]["status"] == "unavailable"
        seed_pair(50, 55, seconds=60)
        assert report()["limit_outlook"]["status"] == "unavailable"
        seed_pair(50, 55)
        week["usedPercent"] = 100
        current = report()
        reached = current["limit_outlook"]
        five, weekly = [w["reset_gap"] for w in current["windows"]]
        assert five["status"] == "estimated" and five["seconds"] > 0
        assert weekly["status"] == "reached" and weekly["seconds"] is None and "estimated_at" not in weekly
        assert reached["status"] == "reached" and "estimated_at" not in reached
        assert [w["duration_minutes"] for w in reached["windows"]] == [10080]
        short["usedPercent"] = 100
        db.execute("DELETE FROM quota_snapshots WHERE account_key IN (?,?)", keys)
        text = run()
        assert "already at 100% when checked" in text and text.count("] resets ") == 2
        assert text.count(gap_label + "unknown (already at 100% when checked)") == 2
        assert "if the observed pace continues" not in text and count_label not in text
        for invalid in [dict(short, stale=True), dict(short, resetsAt=int(time.time()) - 1),
                        dict(short, resetsAt=None), dict(short, resetsAt=int(time.time()) + 18060)]:
            assert report(*only_short, rateLimits=dict(bucket, primary=invalid))["limit_outlook"]["status"] == "unavailable"
        assert report(*only_short, identity=dict(identity, userId=None))["limit_outlook"]["status"] == "unavailable"
        assert report(*only_short, rateLimits=dict(bucket, secondary=short))["limit_outlook"]["status"] == "unavailable"
        print("Codex outlook passed ties, filters, partial coverage, flat and zero readings, reset bounds, "
              "missing and stale readings, duplicate windows and reached limits.", flush=True)

        # A scheduled reset is known even when there is no pace estimate.
        stamp = int(time.time())
        short.update(usedPercent=40, resetsAt=stamp + 7200)
        week.update(usedPercent=60, resetsAt=stamp + 14400)
        bank = dict(availableCount=2, credits=[
            dict(status="available", resetType="normal", expiresAt=stamp + 3600),
            dict(status="available", resetType="special"),
        ])
        field = "scheduled_reset_expiries"
        for hours, weekly_rows, ties in [(3, [1, 2], []), (5, [1], []), (2, [1, 2], [2])]:
            bank["credits"][1]["expiresAt"] = stamp + hours * 3600
            current = report(rateLimitResetCredits=bank)
            assert current["limit_outlook"]["status"] == "unavailable"
            five, weekly = current["windows"]
            assert five[field] == dict(before_reset=[1], at_reset=ties)
            assert weekly[field] == dict(before_reset=weekly_rows, at_reset=[])
            assert five["reset_gap"]["resets_at_local"] == local(stamp + 7200)
            text = run(rateLimitResetCredits=bank)
            label = "banked resets expiring before reset: "
            assert [line.strip() for line in text.splitlines() if label in line] == [
                label + "1 (#1)", label + ("1 (#1)" if hours == 5 else "2 (#1, #2)")]
            assert ("banked resets expiring exactly at reset: 1 (#2)" in text) == bool(ties)
            print(f"Scheduled resets 2h/4h, expiries 1h/{hours}h: before 1/{len(weekly_rows)}, "
                  f"at reset {ties}/[], text and JSON without a forecast.", flush=True)
        assert report(*only_short, rateLimitResetCredits=bank)["windows"][0][field] == five[field]
        for partial in [None, dict(bank, availableCount=3), dict(availableCount=1, credits=[dict(status="available")])]:
            assert all(w[field] is None for w in report(rateLimitResetCredits=partial)["windows"])
        assert all(w[field] == dict(before_reset=[], at_reset=[]) for w in
                   report(rateLimitResetCredits=dict(availableCount=0, credits=[]))["windows"])
