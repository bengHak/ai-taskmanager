"""Exercise subscription text and JSON with a synthetic provider and the running test collector."""
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time


def provider():
    if "TEST_SUBSCRIPTION" in os.environ:
        response = json.loads(os.environ["TEST_SUBSCRIPTION"])
    else:
        response = json.loads(Path(os.environ["TEST_SUBSCRIPTION_FILE"]).read_text(encoding="ascii"))
    if sys.argv[1:] == ["--version"]:
        print("tokscale 4.23.1")
        return
    if sys.argv[1:] == ["usage", "--json"]:
        print(json.dumps([response]))
        return
    assert sys.argv[-1] == "app-server"
    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "initialized":
            continue
        if method == "initialize":
            result = {}
        elif method == "account/read":
            assert request["params"] == {"refreshToken": False}
            switched = request["id"] == 4 and response.get("switch")
            result = dict(account=dict(type="chatgpt", planType="pro"),
                          userId="fixture-second" if switched else "fixture-first")
            if "identity" in response:
                result = response["identity"]
                if request["id"] == 4:
                    result = response.get("identity_after", result)
            if "--signed-out" in sys.argv:
                result = dict(account=None)
        else:
            assert method == "account/rateLimits/read"
            if response.get("request_error"):
                print(json.dumps(dict(id=request["id"], error=dict(code=-32000))), flush=True)
                return
            result = response
        print(json.dumps(dict(id=request["id"], result=result)), flush=True)
        if request["id"] == 4:
            return


def install_provider(directory, *, signed_out=False):
    windows = os.name == "nt"
    stub = Path(directory) / ("codex.cmd" if windows else "codex")
    command = f'"{sys.executable}" -u "{Path(__file__).resolve()}"'
    if signed_out:
        command += " --signed-out"
    stub.write_text(f"@{command} %*\n" if windows else f'#!/bin/sh\nexec {command} "$@"\n')
    stub.chmod(0o755)
    return stub


def codex_installations(directory, env):
    stub = install_provider(directory)
    secondary = Path(directory) / "other"
    secondary.mkdir()
    install_provider(secondary, signed_out=True)
    env.update(PATH=os.pathsep.join([str(directory), str(secondary), env["PATH"]]), CODEX_HOME=str(directory))
    return stub


def exercise_next_banked_expiry(run):
    now = int(time.time())
    tomorrow = now + 86400
    local = datetime.fromtimestamp(tomorrow, timezone(timedelta(hours=9)))
    stamp = f"{local:%Y-%m-%d %H:%M:%S} +09:00"
    bank = dict(availableCount=3, credits=[
        dict(status="available", resetType="normal", expiresAt=now + 7 * 86400),
        dict(status="available", resetType="special", expiresAt=tomorrow, id="fixture-private"),
        dict(status="available", resetType="normal", expiresAt=now - 1),
        dict(status="available", resetType="normal", expiresAt=tomorrow),
    ])
    limits = dict(primary=dict(windowDurationMins=300, usedPercent=30, resetsAt=tomorrow + 100),
                  secondary=dict(windowDurationMins=10080, usedPercent=70, resetsAt=tomorrow + 5000),
                  credits=dict(balance="12.34"))
    response = dict(rateLimits=limits, rateLimitResetCredits=bank)
    label = "next banked reset expiry: "

    def check(numbers, *args):
        text = run(response, *args)
        count = len(numbers)
        refs = ", ".join(f"#{n}" for n in numbers)
        expected = f"{label}{stamp} · {count} ({refs})"
        assert [line.strip() for line in text.splitlines() if label in line] == [expected], text
        assert "banked resets: 3 (provider count)" in text and "extra credits: 12.34" in text
        assert text.count("scheduled reset:") == (1 if args else 2)
        assert text.count("banked resets expiring before reset: 2 (") == (1 if args else 2)
        doc = json.loads(run(response, *args, "--json"))
        report = doc["providers"][0]["reported"]
        assert doc["version"] == 1 and report["banked_resets"] == 3
        assert report["next_banked_expiry"] == dict(status="upcoming", expires_at=tomorrow,
                                                     count=count, credit_numbers=numbers), report
        for n in numbers:
            kind = bank["credits"][n - 1]["resetType"]
            assert f"#{n} · type: {kind} · expiry: {stamp} (upcoming)" in text
            assert report["credits"][n - 1] == dict(kind=kind, expires_at=tomorrow, expired=False)
        print(f"Codex {args[-1] if args else 'all'} text and JSON, provider count 3, {expected}.", flush=True)

    check([2, 4])
    bank["credits"].reverse()
    check([1, 3], "--window", "5h")
    check([1, 3], "--window", "weekly")
    bank["credits"][0]["expiresAt"] += 1
    check([3])
    for incomplete in [None, dict(availableCount=1), dict(availableCount=2, credits=bank["credits"]),
                       dict(availableCount=3, credits=bank["credits"][:3] + [dict(status="available")])]:
        response["rateLimitResetCredits"] = incomplete
        assert label + "unavailable" in run(response)
        report = json.loads(run(response, "--json"))["providers"][0]["reported"]
        assert report["next_banked_expiry"] == dict(status="unavailable")
        assert report["banked_resets_expiring_next_24h"] is None


def exercise_banked_day(cli, env):
    """Keep the nearest expiry, balance and quota resets fixed across the 24-hour boundary."""
    now = int(time.time())
    hour = 3600
    limits = dict(primary=dict(windowDurationMins=300, usedPercent=30, resetsAt=now + 2 * hour),
                  secondary=dict(windowDurationMins=10080, usedPercent=70, resetsAt=now + 48 * hour),
                  credits=dict(balance="12.34"))
    bank = dict(availableCount=3, credits=[
        dict(status="available", resetType=kind, expiresAt=now + offset * hour, id=f"fixture-{offset}")
        for kind, offset in [("normal", -1), ("normal", 1), ("special", 23), ("normal", 25)]
    ])
    response = dict(rateLimits=limits, rateLimitResetCredits=bank)
    label = "banked resets expiring in the next 24 hours: "
    zone = timezone(timedelta(hours=9))
    nearest = datetime.fromtimestamp(now + hour, zone)
    stamp = f"{nearest:%Y-%m-%d %H:%M:%S} +09:00"

    def run(*args):
        isolated = dict(env, TEST_SUBSCRIPTION=json.dumps(response), TZ="Asia/Seoul")
        result = subprocess.run([cli, "usage", "subscriptions", "--provider", "codex", *args],
                                env=isolated, stdin=subprocess.DEVNULL, capture_output=True,
                                check=True, timeout=25)
        assert b"fixture-" not in result.stdout + result.stderr
        return result.stdout.decode()

    for offset, count in [(23, 2), (26, 1)]:
        bank["credits"][2]["expiresAt"] = now + offset * hour
        for window, hours in [("all", [2, 48]), ("5h", [2]), ("weekly", [48])]:
            args = [] if window == "all" else ["--window", window]
            text = run(*args)
            assert [line.strip() for line in text.splitlines() if label in line] == [label + str(count)], text
            assert f"next banked reset expiry: {stamp} · 1 (#2)" in text
            assert "banked resets: 3 (provider count)" in text and "extra credits: 12.34" in text
            assert "#3 · type: special" in text and text.count("scheduled reset:") == len(hours)
            doc = json.loads(run(*args, "--json"))
            section, = doc["providers"]
            report = section["reported"]
            assert doc["version"] == 1 and report["banked_resets_expiring_next_24h"] == count, report
            assert report["next_banked_expiry"] == dict(status="upcoming", expires_at=now + hour,
                                                         count=1, credit_numbers=[2])
            assert [w["resets_at"] for w in report["windows"]] == [now + n * hour for n in hours]
        print(f"Codex text and JSON (all, 5h, weekly): expired, +1h, +{offset}h, +25h. "
              f"Nearest {stamp} (#2), provider count 3, {label}{count}.", flush=True)

    response["freshness"] = dict(stale=True)
    assert label + "unavailable (stale)" in run()
    stale = json.loads(run("--json"))["providers"][0]["reported"]
    assert stale["stale"] and stale["next_banked_expiry"] == dict(status="stale")
    assert stale["banked_resets_expiring_next_24h"] is None
    del response["freshness"]
    print("Stale Codex reading: unavailable and JSON null despite complete credit dates.", flush=True)

    # A different account has one future credit outside the interval. Missing
    # its expiry must never return that same measured zero.
    response["identity"] = dict(userId="fixture-other", account=dict(type="chatgpt", planType="plus"))
    bank.update(availableCount=1, credits=bank["credits"][-1:])
    for expected in [0, None]:
        if expected is None:
            del bank["credits"][0]["expiresAt"]
        assert label + ("0" if expected == 0 else "unavailable") in run()
        report = json.loads(run("--json"))["providers"][0]["reported"]
        assert report["plan"] == "plus" and report["banked_resets_expiring_next_24h"] == expected
    print("Second Codex account: +25h only gives 0, missing expiry gives unavailable and JSON null.", flush=True)


def exercise_subscription_resets(cli, env):
    assert env["AITM_AUTO_DISCOVERY"] == "0"
    with tempfile.TemporaryDirectory(prefix="aitm-resets-") as temp:
        # Use the same isolated executable for Codex RPC and a cached Grok sample.
        env = env.copy()
        stub = codex_installations(temp, env)

        def run(response, *args, provider="codex", zone="Asia/Seoul"):
            isolated = dict(env, AITM_TOKSCALE_BIN=str(stub), TEST_SUBSCRIPTION=json.dumps(response), TZ=zone)
            done = subprocess.run([cli, "usage", "subscriptions", "--provider", provider, *args],
                                  env=isolated, stdin=subprocess.DEVNULL, capture_output=True,
                                  check=True, timeout=25)
            assert b"fixture-" not in done.stdout + done.stderr
            return done.stdout.decode().replace("\r\n", "\n")

        from subscription_changes import exercise_subscription_changes
        exercise_subscription_changes(cli, env)
        exercise_next_banked_expiry(run)
        exercise_banked_day(cli, env)

        primary = dict(windowDurationMins=300, usedPercent=40, resetsAt=1797433500)
        weekly = dict(windowDurationMins=10080, usedPercent=65, resetsAt=1797811200)
        bank = dict(availableCount=1, credits=[dict(status="available", resetType="normal", expiresAt=1797432900)])
        response = dict(rateLimits=dict(primary=primary, secondary=weekly, credits=dict(balance="12.34")),
                        rateLimitResetCredits=bank)
        text = run(response)
        assert "== OpenAI · Codex ==" in text and "plan: pro" in text
        assert re.search(r"account: [0-9a-f]{6} \(this report only\)", text)
        assert re.search(r"last checked: \d{4}-\d\d-\d\d \d\d:\d\d:\d\d \+09:00", text)
        assert "extra credits: 12.34" in text and "banked resets: 1 (provider count)" in text
        assert "type: normal · expiry: 2026-12-16 23:55:00 +09:00" in text
        assert "[Account · 5h] reported: 40.0% used (60.0% remaining)" in text
        assert "scheduled reset: 2026-12-17 00:05:00 +09:00" in text
        assert "[Account · weekly] reported: 65.0% used (35.0% remaining)" in text
        assert "scheduled reset: 2026-12-21 09:00:00 +09:00" in text
        assert text.count("local activity:") == 2
        print("Codex pro, Seoul: normal expiry Dec 16 23:55, 5h 40/60 reset Dec 17 00:05, "
              "weekly 65/35 reset Dec 21 09:00, reported count 1, extra credits 12.34.", flush=True)

        doc = json.loads(run(response, "--json"))
        section, = doc["providers"]
        reported = section["reported"]
        assert doc["version"] == 1 and section["provider"] == "codex"
        assert doc["status"] == "disabled" and doc["collected_at_ms"] is None
        assert text.count("local collection: disabled") == 2 and "AITM_TOKSCALE=1" in text
        for activity in section["local_window_activity"]:
            assert activity["status"] == "collection_unavailable"
            assert activity["collection"] == dict(status="disabled", snapshot="unavailable", collected_at_ms=None)
            assert activity["local_totals"] is None and not activity["repos"] and not activity["folders"]
        assert reported["banked_resets"] == 1 and reported["extra_credits"]["balance"] == 12.34
        assert [w["resets_at"] for w in reported["windows"]] == [1797433500, 1797811200]
        assert reported["credits"][0]["expires_at"] == 1797432900 and reported["checked_at"] > 0
        filtered = run(response, "--window", "weekly", zone="America/New_York")
        assert "2026-12-20 19:00:00 -05:00" in filtered and "2026-12-16 09:55:00 -05:00" in filtered
        assert "5h" not in filtered and filtered.count("scheduled reset:") == 1
        assert run(dict(response, switch=True)).splitlines() == ["== OpenAI · Codex ==", "  status: account_changed"]

        # A second installation is signed out. Its login must never replace the
        # authenticated account's rate-limit error, even across a quota reset.
        now = int(time.time())
        primary.update(usedPercent=63, resetsAt=now + 4)
        weekly.update(usedPercent=41, resetsAt=now + 172800)
        bank["credits"][0].update(expiresAt=now + 2)
        before = json.loads(run(response, "--json"))["providers"][0]
        assert "request_failed_at" not in before and before["reported"]["plan"] == "pro"
        first, control = before["reported"]["windows"]
        assert (first["used_percent"], first["remaining_percent"], first["status"]) == (63, 37, "measured")
        assert (control["used_percent"], control["remaining_percent"]) == (41, 59)
        assert before["reported"]["banked_resets"] == 1
        assert before["reported"]["credits"] == [dict(kind="normal", expires_at=now + 2, expired=False)]
        time.sleep(max(0, first["resets_at"] - time.time()))
        error = dict(request_error=True)
        failed = json.loads(run(error, "--json"))["providers"][0]
        assert failed["failure"] == "request" and failed["reported"] is None, failed
        assert first["resets_at"] <= failed["request_failed_at"] <= int(time.time())
        assert failed["local_window_activity"] is None
        retry = run(error)
        assert re.search(r"status: request\n  provider request failed at .* \+09:00\. Check again\.", retry), retry
        assert "%" not in retry and "banked resets" not in retry
        primary.update(usedPercent=0, resetsAt=now + 18004)
        bank.update(availableCount=0)
        recovered = json.loads(run(response, "--json"))["providers"][0]
        assert recovered["failure"] is None and "request_failed_at" not in recovered
        fresh = recovered["reported"]
        assert not fresh["stale"] and fresh["checked_at"] >= failed["request_failed_at"]
        reset = datetime.fromtimestamp(now + 18004, timezone(timedelta(hours=9)))
        gap = dict(status="unavailable", seconds=None, banked_resets_expiring_by_estimate=None,
                   resets_at_local=f"{reset:%Y-%m-%d %H:%M:%S} +09:00")
        empty = dict(before_reset=[], at_reset=[])
        assert first["scheduled_reset_expiries"] == control["scheduled_reset_expiries"] == dict(before_reset=[1], at_reset=[])
        assert fresh["windows"] == [
            dict(first, used_percent=0, remaining_percent=100, resets_at=now + 18004, reset_gap=gap, scheduled_reset_expiries=empty),
            dict(control, scheduled_reset_expiries=empty)
        ]
        assert fresh["banked_resets"] == 0 and fresh["credits"][0]["expired"]
        assert fresh["next_banked_expiry"] == dict(status="none")
        assert fresh["banked_resets_expiring_next_24h"] == 0
        print("Codex pro with signed-out fallback: 5h 63/37, request failed after reset (no quota), "
              "then measured 0/100. Weekly 41/59 unchanged. One normal credit expired before reset, "
              "then provider count zero. Retry time +09:00.", flush=True)

        now = int(time.time())
        primary.update(usedPercent=0, resetsAt=now + 7200)
        comparison = "banked resets expiring before reset: "
        bank.update(availableCount=2, credits=[
            dict(status="available", resetType="normal", expiresAt=now + 7200),
            dict(status="available", resetType="special", expiresAt=now + 7199),
        ])
        exact = run(response)
        assert [line.strip() for line in exact.splitlines() if comparison in line] == [
            comparison + "1 (#2)", comparison + "2 (#1, #2)"]
        assert "#2 · type: special" in exact
        bank["credits"].append(bank["credits"][1].copy())
        assert run(response).count(comparison + "unavailable") == 2
        bank["credits"].pop()
        del bank["credits"][1]["expiresAt"]
        assert run(response).count(comparison + "unavailable") == 2
        bank.update(availableCount=0, credits=[dict(status="available", resetType="normal", expiresAt=now - 60)])
        rolled = run(response, "--window", "5h")
        assert "0.0% used (100.0% remaining) (measured)" in rolled and "weekly" not in rolled
        assert "banked resets: 0 (provider count)" in rolled and "(expired)" in rolled
        assert comparison + "0" in rolled
        assert "next banked reset expiry: none" in rolled
        next_reset = datetime.fromtimestamp(now + 7200, timezone(timedelta(hours=9)))
        assert f"scheduled reset: {next_reset:%Y-%m-%d %H:%M:%S} +09:00" in rolled
        bank.update(availableCount=1, credits=[])
        assert "expiry details: unavailable" in run(response)
        del bank["availableCount"]
        bank["credits"] = [dict(status="available", resetType="normal", expiresAt=now + 3600),
                           dict(status="expired", resetType="special"), dict(status="available")]
        primary.pop("resetsAt")
        primary.pop("usedPercent")
        partial = run(response, "--window", "5h")
        assert "banked resets: unavailable" in partial and "(upcoming)" in partial
        assert "type: special · expiry: unknown date (expired)" in partial
        assert "type: unknown · expiry: unknown" in partial
        assert "reported: unavailable" in partial and "scheduled reset: unavailable" in partial
        assert comparison + "unavailable" in partial
        assert "next banked reset expiry: unavailable" in partial
        assert "chatgpt.com/codex/settings/usage" in partial
        assert json.loads(run(response, "--json"))["providers"][0]["reported"]["banked_resets"] is None

        stale = run(dict(provider="Grok", freshness=dict(stale=True, fetched_at=1797432900),
                         metrics=[dict(label="Session", used_percent=7, resets_at=now + 7200)],
                         reset_credits=dict(available_count=1, credits=[dict(status="expired", expires_at=now + 3600)])),
                    provider="grok")
        assert "last checked: 2026-12-16 23:55:00 +09:00 (stale)" in stale
        assert "banked resets: 1 (provider count) (stale)" in stale and "(expired)" in stale
        assert comparison + "unavailable" in stale
        assert "7.0% used (93.0% remaining) (stale)" in stale and ": available" not in stale
        assert "next banked reset expiry:" not in stale and "in the next 24 hours" not in stale
        assert "estimated gap" not in stale
        assert "Codex" not in stale and "account:" not in stale and "12.34" not in stale
        print("Subscription checks passed for offsets, rollover, expired and unknown dates, zero and "
              "missing counts, stale results, account change, window filters and JSON.", flush=True)


if __name__ == "__main__":
    provider()
